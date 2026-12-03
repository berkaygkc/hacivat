//! The event parser (alg/11 PARSE-02 steps 1-2; rust-analyzer's design, structure only).
//!
//! [`parse_with`] lexes the text, keeps the **significant tokens** (everything but whitespace,
//! newlines and comments) with their keyword ids, a **joint** bit (written with no trivia before
//! the next one) and a **line-start** bit, and runs the statement list: bare `;` are empty
//! statements, and every statement is one node made by the statement rule, its `;` included.
//! [`dispatch`] is `parse_statement`'s statement rule: the dialect's table picks the rule by its
//! first one or two words, and an unknown head is an `UNKNOWN_STMT` that ends at a `;`, or at a
//! statement head that starts a line outside parentheses.
//!
//! The parser never spawns threads (only `pool` does); it runs on the caller's stack, which the
//! stack guard measures (`limits`).

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use smallvec::SmallVec;
use sql_dialect::{DialectCtx, KeywordId, keyword_lookup, lex_profile};
use sql_lexer::{LexErrorCode, LexState, lex};
use sql_syntax::{DiagArg, StmtKind, SyntaxKind};
use sql_text::{TextRange, TextSize};

use crate::event::{Event, NO_ARGS};
use crate::grammar::{StmtEntry, find_row, stmt_table};
use crate::limits::{HardStop, StackUse, budget_here, record_last_parse, stack_here};
use crate::marker::Marker;
use crate::probe::Probe;
use crate::token_set::{KwSet, TokenSet};
use crate::{ExpectedSet, LimitKind, Limits, Parse, ParseErrorCode, ParseMode, SyntaxError};

/// A statement rule: parses one statement's children and answers its kind (the node is
/// `kind.node_kind()`; the caller opens and closes it, and takes the `;`).
pub type StmtFn = fn(&mut Parser<'_>) -> StmtKind;

/// The tokens a parse reads: every lexer token (`raw`), and the significant ones.
pub(crate) struct Input<'t> {
    pub(crate) text: &'t str,
    pub(crate) raw_kinds: Vec<SyntaxKind>,
    pub(crate) raw_starts: Vec<TextSize>,
    pub(crate) len: TextSize,
    /// The raw index of each significant token.
    pub(crate) sig: Vec<u32>,
    sig_kw: Vec<Option<KeywordId>>,
    /// Bit i: significant token i is directly followed by significant token i + 1.
    joint: Vec<u64>,
    /// Bit i: significant token i is the first of its line (or of the text).
    line_start: Vec<u64>,
    pub(crate) lex_errors: Vec<SyntaxError>,
    /// No lexer for the dialect: the whole text is one `UNKNOWN` token.
    pub(crate) no_lexer: bool,
}

fn bit(bits: &[u64], i: usize) -> bool {
    bits.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
}

fn set_bit(bits: &mut Vec<u64>, i: usize) {
    if bits.len() <= i / 64 {
        bits.resize(i / 64 + 1, 0);
    }
    bits[i / 64] |= 1 << (i % 64);
}

/// The text's length as a `TextSize`: texts are at most `u32::MAX` bytes (the editor's limit;
/// `Limits::max_bytes` refuses more before lexing).
fn size_of(text: &str) -> TextSize {
    TextSize::try_from(text.len()).unwrap_or(TextSize::from(u32::MAX))
}

impl<'t> Input<'t> {
    pub(crate) fn new(text: &'t str, ctx: &DialectCtx) -> Input<'t> {
        let len = size_of(text);
        let mut input = Input {
            text,
            raw_kinds: Vec::new(),
            raw_starts: Vec::new(),
            len,
            sig: Vec::new(),
            sig_kw: Vec::new(),
            joint: Vec::new(),
            line_start: Vec::new(),
            lex_errors: Vec::new(),
            no_lexer: false,
        };
        match lex_profile(ctx) {
            Ok(profile) => {
                let l = lex(text, profile, ctx.modes, &LexState::Initial);
                input.raw_kinds.reserve(l.len());
                input.raw_starts.reserve(l.len());
                for i in 0..l.len() {
                    let kind = SyntaxKind::from_token(l.kind(i)).unwrap_or_else(|| {
                        // A lexer kind this build has no syntax kind for (fix round 1, M5):
                        // an `UNKNOWN` token with a lexer error, so Strict rejects it.
                        input.lex_errors.push(SyntaxError {
                            range: l.range(i),
                            code: ParseErrorCode::LexError,
                            args: SmallVec::from_iter([DiagArg::Sql("unmapped-token".into())]),
                        });
                        SyntaxKind::UNKNOWN
                    });
                    input.raw_kinds.push(kind);
                    input.raw_starts.push(l.range(i).start());
                    if !kind.is_trivia() {
                        input.sig_kw.push(l.keyword(i).map(|e| e.id));
                        input.sig.push(u32::try_from(i).unwrap_or(u32::MAX));
                    }
                }
                for e in l.errors() {
                    input.lex_errors.push(SyntaxError {
                        range: e.range,
                        code: ParseErrorCode::LexError,
                        args: SmallVec::from_iter([DiagArg::Sql(lex_code(e.code).into())]),
                    });
                }
            }
            Err(_) => {
                input.no_lexer = true;
                if !text.is_empty() {
                    input.raw_kinds.push(SyntaxKind::UNKNOWN);
                    input.raw_starts.push(TextSize::from(0));
                    input.sig.push(0);
                    input.sig_kw.push(None);
                }
            }
        }
        // Joint and line-start bits.
        let mut prev_raw: Option<usize> = None;
        for (s, &raw) in input.sig.iter().enumerate() {
            let raw = raw as usize;
            match prev_raw {
                None => set_bit(&mut input.line_start, s),
                Some(p) => {
                    if p + 1 == raw {
                        set_bit(&mut input.joint, s - 1);
                    }
                    if input.raw_kinds[p + 1..raw].contains(&SyntaxKind::NEWLINE) {
                        set_bit(&mut input.line_start, s);
                    }
                }
            }
            prev_raw = Some(raw);
        }
        input
    }

    pub(crate) fn raw_len(&self) -> usize {
        self.raw_kinds.len()
    }

    pub(crate) fn raw_range(&self, i: usize) -> TextRange {
        let end = self.raw_starts.get(i + 1).copied().unwrap_or(self.len);
        TextRange::new(self.raw_starts[i], end)
    }

    pub(crate) fn sig_len(&self) -> usize {
        self.sig.len()
    }

    pub(crate) fn sig_range(&self, s: usize) -> TextRange {
        self.raw_range(self.sig[s] as usize)
    }

    /// Where an error at significant position `s` goes: that token, or (at EOF) the empty range
    /// after the last significant token, so it is not reported after trailing comments.
    pub(crate) fn error_range(&self, s: usize) -> TextRange {
        if s < self.sig.len() {
            self.sig_range(s)
        } else {
            let end = self
                .sig
                .last()
                .map_or(TextSize::from(0), |&r| self.raw_range(r as usize).end());
            TextRange::empty(end)
        }
    }

    fn kind(&self, s: usize) -> SyntaxKind {
        self.sig
            .get(s)
            .map_or(SyntaxKind::EOF, |&r| self.raw_kinds[r as usize])
    }

    fn text_of(&self, s: usize) -> &'t str {
        match self.sig.get(s) {
            Some(_) => &self.text[self.sig_range(s)],
            None => "",
        }
    }
}

/// A stable machine name for a lexer error (the argument of a `LexError` parse error).
fn lex_code(code: LexErrorCode) -> &'static str {
    match code {
        LexErrorCode::UnterminatedString => "unterminated-string",
        LexErrorCode::UnterminatedComment => "unterminated-comment",
        LexErrorCode::UnterminatedDollar => "unterminated-dollar",
        LexErrorCode::UnterminatedQuotedIdent => "unterminated-quoted-ident",
        LexErrorCode::InvalidEscape => "invalid-escape",
        LexErrorCode::Nul => "nul",
        LexErrorCode::UnknownCharacter => "unknown-character",
        LexErrorCode::TrailingJunk => "trailing-junk",
        LexErrorCode::OperatorTooLong => "operator-too-long",
        LexErrorCode::InvalidLiteral => "invalid-literal",
        LexErrorCode::AmbiguousCommentEnd => "ambiguous-comment-end",
        _ => "lex-error",
    }
}

/// The event parser. Grammar rules read tokens through it, open nodes with [`Parser::start`]
/// and report errors; they never see trivia.
pub struct Parser<'t> {
    input: &'t Input<'t>,
    ctx: DialectCtx,
    mode: ParseMode,
    limits: Limits,
    table: &'static [StmtEntry],
    /// The current significant token.
    pos: usize,
    pub(crate) events: Vec<Event>,
    args: Vec<SmallVec<[DiagArg; 2]>>,
    depth: u32,
    steps: Cell<u32>,
    /// The guard that ended the parse and where (no more tokens are read after it).
    abort: Cell<Option<(LimitKind, usize)>>,
    limit_hit: Cell<Option<LimitKind>>,
    stack_entry: usize,
    stack_budget: usize,
    deepest: Cell<usize>,
    probe: Option<RefCell<Probe>>,
    stmt_kinds: Vec<StmtKind>,
    unsupported: Vec<TextRange>,
    /// The statement rule answered a kind its dispatch row does not declare (fix round 1, I2):
    /// the statement node becomes `ERROR`.
    stmt_mismatch: bool,
    /// At most this many events (fix round 1, M3): a legitimate grammar makes a few per token.
    max_events: usize,
    /// ## m5-t13: the expression parser reads PostgreSQL's `b_expr` (no `IN`, `LIKE`, `BETWEEN`,
    /// `IS` but `IS DISTINCT FROM`, `COLLATE`, `AT TIME ZONE`, `NOT`, `AND`, `OR`, quantified
    /// comparisons) at this nesting level; [`Parser::nest`] clears it for what a bracket holds.
    restricted: bool,
    /// ## m5-t14a: inside a PostgreSQL `RETURNING` list read at an unknown server version: a
    /// qualified name whose first part is `old` or `new` (PG 18's row references) is marked
    /// classifier-unsupported. Kept through nesting levels (a subquery in the list sees the
    /// rows too); the RETURNING rule sets it and restores it.
    old_new_refs: bool,
    /// ## m5-t14b: the depth at which a statement is at the top level for PostgreSQL's
    /// data-modifying CTE rule ("WITH clause containing a data-modifying statement must be at the
    /// top level"): `Some(0)` for a statement, `Some(d)` inside `COPY (…)` (its query is analysed
    /// as a top-level statement), `None` where the server refuses one at any level (a view's,
    /// a materialized view's or a cursor's query).
    modifying_cte_base: Option<u32>,
    /// ## m5-t16: the MySQL/MariaDB stored program whose body is being read (`None` outside
    /// one): a body's `SELECT … INTO` takes local variables (names), and `RETURN` belongs to a
    /// function only.
    stored_program: Option<StoredProgram>,
    /// ## m5-t16c-fr1: the function body being read is MariaDB's stored aggregate function's
    /// (`CREATE AGGREGATE FUNCTION f(…) …`): only there does `FETCH GROUP NEXT ROW` stand.
    aggregate_function: bool,
    /// ## m5-t16d-fr1 (F2): MySQL's/MariaDB's join chains: for each join operator, by its first
    /// token's index, whether the servers' grammar hands that join a condition (one simulation
    /// per chain, `grammar::mysql::select::simulate_join_chain`).
    join_conditions: std::collections::HashMap<usize, bool>,
    /// ## m5-t16d-fr1 (F2): the tokens those simulations stepped over (a cost check:
    /// [`last_parse_join_scan`]).
    join_scan: Cell<u64>,
    /// ## m5-t20-fr2: the next MySQL/MariaDB `INTERVAL expr unit` sits where the server's
    /// grammar has one (the right operand of `+`/`-`, the interval argument of `DATE_ADD` and its
    /// kin); set by that rule, taken by the `INTERVAL` it allows.
    interval_ok: bool,
    /// ## m5-t20-fr2: inside MySQL/MariaDB `ON DUPLICATE KEY UPDATE` (MariaDB reads the
    /// `VALUES(col)` function only there).
    odku: bool,
}

/// ## m5-t16: the kind of MySQL/MariaDB stored program a body belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredProgram {
    Procedure,
    Function,
    Trigger,
    Event,
    /// MariaDB's `BEGIN NOT ATOMIC … END` at the top level.
    Anonymous,
}

/// Events allowed per significant token, and in all (fix round 1, M3).
const EVENTS_PER_TOKEN: usize = 16;
const EVENTS_BASE: usize = 1024;

impl<'t> Parser<'t> {
    fn new(
        input: &'t Input<'t>,
        ctx: &DialectCtx,
        mode: ParseMode,
        limits: Limits,
        stack_entry: usize,
    ) -> Parser<'t> {
        let probe = match mode {
            ParseMode::Probe { marker } => Some(RefCell::new(Probe::new(input, marker))),
            _ => None,
        };
        Parser {
            input,
            ctx: *ctx,
            mode,
            limits,
            table: stmt_table(ctx.id),
            pos: 0,
            events: Vec::new(),
            args: Vec::new(),
            depth: 0,
            steps: Cell::new(0),
            abort: Cell::new(None),
            limit_hit: Cell::new(None),
            stack_entry,
            stack_budget: budget_here(),
            deepest: Cell::new(stack_entry),
            probe,
            stmt_kinds: Vec::new(),
            unsupported: Vec::new(),
            stmt_mismatch: false,
            restricted: false,
            old_new_refs: false,
            modifying_cte_base: Some(0),
            stored_program: None,
            aggregate_function: false,
            join_conditions: std::collections::HashMap::new(),
            join_scan: Cell::new(0),
            interval_ok: false,
            odku: false,
            max_events: input
                .sig_len()
                .saturating_add(1)
                .saturating_mul(EVENTS_PER_TOKEN)
                .saturating_add(EVENTS_BASE),
        }
    }

    /// Whether one more event fits; past the bound the parse is stuck (a rule that opens nodes or
    /// reports errors without consuming).
    fn room_for_event(&self) -> bool {
        if self.events.len() >= self.max_events && !self.aborted() {
            self.abort_with(LimitKind::ParserStuck);
        }
        !self.aborted()
    }

    // ---------------------------------------------------------------- guards

    /// One step of the guards: steps, then the stack. Answers whether the parse may still read
    /// tokens.
    #[inline]
    fn step(&self) -> bool {
        let here = stack_here();
        if here < self.deepest.get() {
            self.deepest.set(here);
        }
        let used = self.stack_entry.saturating_sub(here);
        let steps = self.steps.get().saturating_add(1);
        self.steps.set(steps);
        if self.abort.get().is_some() {
            // Past the abort: a rule that ignores EOF gets the hard stop.
            if steps > self.limits.max_steps || used > self.stack_budget + self.stack_budget / 16 {
                resume_unwind(Box::new(HardStop));
            }
            return false;
        }
        if used > self.stack_budget {
            self.abort_with(LimitKind::TooDeep);
            return false;
        }
        if steps > self.limits.max_steps {
            self.abort_with(LimitKind::ParserStuck);
            return false;
        }
        true
    }

    fn abort_with(&self, kind: LimitKind) {
        self.abort.set(Some((kind, self.pos)));
        self.steps.set(0);
        if self.limit_hit.get().is_none() {
            self.limit_hit.set(Some(kind));
        }
    }

    /// Whether a guard ended the parse (every lookahead is `EOF` from then on).
    pub fn aborted(&self) -> bool {
        self.abort.get().is_some()
    }

    /// Runs `f` one level of prefix recursion deeper (parentheses, subqueries, `CASE`, function
    /// arguments: every rule that can reach itself again without consuming a list separator).
    /// Past `Limits::max_depth` the current group (from an opening bracket to its matching
    /// closer, or else up to a closer, `;` or EOF) becomes one `ERROR` node with `TooDeep`, and
    /// the answer is `None`.
    pub fn nest<R>(&mut self, f: impl FnOnce(&mut Parser<'t>) -> R) -> Option<R> {
        self.nest_units(1, f)
    }

    /// ## m5-t13-fr1, R-M5-65: [`Parser::nest`] for a group that opens a query (a subquery, an
    /// `EXISTS`/`IN`/`ANY`/`ARRAY` query, a parenthesised query, a derived table, a `LATERAL`
    /// subquery, a CTE body): it costs [`crate::limits::QUERY_DEPTH_UNITS`] depth units, because a
    /// query level holds the most stack a unit can (the clause and set-operation frames above the
    /// expression ladder).
    pub fn nest_query<R>(&mut self, f: impl FnOnce(&mut Parser<'t>) -> R) -> Option<R> {
        self.nest_units(crate::limits::QUERY_DEPTH_UNITS, f)
    }

    fn nest_units<R>(&mut self, units: u32, f: impl FnOnce(&mut Parser<'t>) -> R) -> Option<R> {
        // A step, so a loop that only nests is stuck, never endless.
        let _ = self.step();
        if self.depth.saturating_add(units) > self.limits.max_depth {
            self.too_deep();
            return None;
        }
        self.depth += units;
        let restricted = std::mem::replace(&mut self.restricted, false);
        let r = f(self);
        self.restricted = restricted;
        self.depth -= units;
        Some(r)
    }

    /// ## m5-t13: whether the expression parser reads a restricted expression (PostgreSQL's
    /// `b_expr`) at this nesting level.
    pub fn restricted(&self) -> bool {
        self.restricted
    }

    /// ## m5-t13: sets the restriction for this nesting level (a rule sets it around the operand
    /// it reads and restores it after).
    pub fn set_restricted(&mut self, on: bool) {
        self.restricted = on;
    }

    /// ## m5-t14a: whether `old`/`new` row references are marked here (see the field).
    pub fn old_new_refs(&self) -> bool {
        self.old_new_refs
    }

    /// ## m5-t14a: sets the marking (the PostgreSQL RETURNING rule, around its list).
    pub fn set_old_new_refs(&mut self, on: bool) {
        self.old_new_refs = on;
    }

    /// ## m5-t14b: the depth whose statements are at the top level for PostgreSQL's
    /// data-modifying CTE rule (see the field); `None`: no level is.
    pub fn modifying_cte_base(&self) -> Option<u32> {
        self.modifying_cte_base
    }

    /// ## m5-t14b: sets the base (a rule sets it around the query it reads and restores it).
    pub fn set_modifying_cte_base(&mut self, base: Option<u32>) {
        self.modifying_cte_base = base;
    }

    /// ## m5-t16: the MySQL/MariaDB stored program whose body is being read (see the field).
    pub fn stored_program(&self) -> Option<StoredProgram> {
        self.stored_program
    }

    /// ## m5-t16: sets it (a routine, trigger or event rule, around its body; restored after).
    pub fn set_stored_program(&mut self, sp: Option<StoredProgram>) {
        self.stored_program = sp;
    }

    /// ## m5-t16c-fr1: whether the body being read is a stored aggregate function's (see the
    /// field).
    pub fn aggregate_function(&self) -> bool {
        self.aggregate_function
    }

    /// ## m5-t16c-fr1: sets it (the function rule, around its body; restored after).
    pub fn set_aggregate_function(&mut self, aggregate: bool) {
        self.aggregate_function = aggregate;
    }

    /// ## m5-t16d-fr1 (F2): the recorded answer for the join whose operator starts at token
    /// `at` (see the field), `None` when no simulation reached it.
    pub fn join_condition(&self, at: usize) -> Option<bool> {
        self.join_conditions.get(&at).copied()
    }

    /// ## m5-t16d-fr1 (F2): records a simulation's answers and the tokens it stepped over.
    pub fn record_join_conditions(&mut self, answers: Vec<(usize, bool)>, scanned: usize) {
        self.join_conditions.extend(answers);
        self.join_scan
            .set(self.join_scan.get().saturating_add(scanned as u64));
    }

    /// ## m5-t20-fr2: allows the next MySQL/MariaDB `INTERVAL` operand (see the field).
    pub fn allow_interval(&mut self) {
        self.interval_ok = true;
    }

    /// ## m5-t20-fr2: whether the parse is inside `ON DUPLICATE KEY UPDATE` (see the field).
    pub fn odku(&self) -> bool {
        self.odku
    }

    /// ## m5-t20-fr2: sets it (the ODKU rule, around its assignments; restored after).
    pub fn set_odku(&mut self, on: bool) {
        self.odku = on;
    }

    /// ## m5-t20-fr2: whether an `INTERVAL` operand was allowed here; clears the allowance.
    pub fn take_interval_ok(&mut self) -> bool {
        std::mem::replace(&mut self.interval_ok, false)
    }

    fn too_deep(&mut self) {
        if self.aborted() {
            return;
        }
        if self.limit_hit.get().is_none() {
            self.limit_hit.set(Some(LimitKind::TooDeep));
        }
        self.error(ParseErrorCode::TooDeep);
        let m = self.start();
        let from = self.pos;
        let mut level = 0u32;
        loop {
            let k = self.current();
            if k == SyntaxKind::EOF || k == SyntaxKind::SEMICOLON {
                break;
            }
            if is_closer(k) {
                if level == 0 {
                    break;
                }
                level -= 1;
                self.bump();
                if level == 0 {
                    break;
                }
                continue;
            }
            if is_opener(k) {
                level += 1;
            }
            self.bump();
        }
        if self.pos == from {
            m.abandon(self);
        } else {
            m.complete(self, SyntaxKind::ERROR);
        }
    }

    /// The current prefix-recursion depth.
    pub fn depth(&self) -> u32 {
        self.depth
    }

    // ---------------------------------------------------------------- lookahead

    /// The kind of the significant token `n` ahead (`EOF` past the end). Counts a step; never
    /// recorded by Probe mode.
    pub fn nth(&self, n: usize) -> SyntaxKind {
        if !self.step() {
            return SyntaxKind::EOF;
        }
        self.input.kind(self.pos.saturating_add(n))
    }

    /// The current token's kind (see [`Parser::nth`]).
    pub fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    /// Whether the parser is at the end (not recorded by Probe mode).
    pub fn at_eof(&self) -> bool {
        self.current() == SyntaxKind::EOF
    }

    /// The keyword id of the token `n` ahead, if it is a word the dialect calls a keyword.
    pub fn nth_kw(&self, n: usize) -> Option<KeywordId> {
        if !self.step() {
            return None;
        }
        let s = self.pos.saturating_add(n);
        if self.input.kind(s) != SyntaxKind::WORD {
            return None;
        }
        self.input.sig_kw.get(s).copied().flatten()
    }

    /// The text of the token `n` ahead (`""` past the end).
    pub fn nth_text(&self, n: usize) -> &'t str {
        if !self.step() {
            return "";
        }
        self.input.text_of(self.pos.saturating_add(n))
    }

    /// The current token's text.
    pub fn current_text(&self) -> &'t str {
        self.nth_text(0)
    }

    /// Whether the current token is `kind`; recorded by Probe mode at the marker.
    pub fn at(&self, kind: SyntaxKind) -> bool {
        self.nth_at(0, kind)
    }

    /// Whether the token `n` ahead is `kind`; recorded by Probe mode when `n` is 0.
    pub fn nth_at(&self, n: usize, kind: SyntaxKind) -> bool {
        if n == 0 {
            self.record(|e| e.kinds.push(kind));
        }
        self.nth(n) == kind
    }

    /// Whether the current token is the keyword `kw`; recorded by Probe mode.
    pub fn at_kw(&self, kw: KeywordId) -> bool {
        self.nth_at_kw(0, kw)
    }

    /// Whether the token `n` ahead is the keyword `kw`; recorded by Probe mode when `n` is 0.
    pub fn nth_at_kw(&self, n: usize, kw: KeywordId) -> bool {
        if n == 0 {
            self.record(|e| e.keywords.push(kw));
        }
        self.nth_kw(n) == Some(kw)
    }

    /// Whether the current token's kind is in `set`; Probe mode records the whole set.
    pub fn at_ts(&self, set: &TokenSet) -> bool {
        self.record(|e| e.kinds.extend(set.iter()));
        set.contains(self.current())
    }

    /// Whether the current token is a keyword in `set`; Probe mode records the whole set.
    pub fn at_kws(&self, set: &KwSet) -> bool {
        self.record(|e| e.keywords.extend(set.iter()));
        self.nth_kw(0).is_some_and(|k| set.contains(k))
    }

    /// Whether the token `n` ahead is directly followed by the next one (no trivia between):
    /// how `::` or `->>` written in pieces is told from `: :`.
    pub fn is_joint(&self, n: usize) -> bool {
        if !self.step() {
            return false;
        }
        let s = self.pos.saturating_add(n);
        s + 1 < self.input.sig_len() && bit(&self.input.joint, s)
    }

    /// ## m5-t13: the raw trivia kinds between the significant tokens `n - 1` and `n` ahead
    /// (empty at the first token or past the end): PostgreSQL's string continuation needs a line
    /// break with only spaces and line comments around it.
    pub fn trivia_before(&self, n: usize) -> &'t [SyntaxKind] {
        if !self.step() {
            return &[];
        }
        let input: &'t Input<'t> = self.input;
        let s = self.pos.saturating_add(n);
        if s == 0 || s >= input.sig_len() {
            return &[];
        }
        let from = input.sig[s - 1] as usize + 1;
        let to = input.sig[s] as usize;
        input.raw_kinds.get(from..to).unwrap_or(&[])
    }

    /// Whether the current token is the first of its line.
    pub fn at_line_start(&self) -> bool {
        self.step() && self.pos < self.input.sig_len() && bit(&self.input.line_start, self.pos)
    }

    fn record(&self, f: impl FnOnce(&mut ExpectedSet)) {
        if let Some(probe) = &self.probe
            && !self.aborted()
        {
            probe.borrow_mut().record(self.pos, f);
        }
    }

    /// The position of the current significant token (to check that a rule made progress).
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// The parse's mode.
    pub fn mode(&self) -> ParseMode {
        self.mode
    }

    /// The dialect context.
    pub fn ctx(&self) -> &DialectCtx {
        &self.ctx
    }

    // ---------------------------------------------------------------- consuming

    /// Consumes the current token as it is (nothing at EOF or after an abort).
    pub fn bump(&mut self) {
        self.bump_n(None, 1);
    }

    /// Consumes the current token as `kind` (a keyword read as an identifier: `IDENT`).
    pub fn bump_remap(&mut self, kind: SyntaxKind) {
        self.bump_n(Some(kind), 1);
    }

    /// Consumes the next `n` tokens as one token of `kind` when they are joint (`n` ≥ 2, no
    /// trivia between); otherwise consumes nothing and answers `false`.
    pub fn bump_joint(&mut self, n: u8, kind: SyntaxKind) -> bool {
        let n_usize = usize::from(n);
        if n < 2
            || !self.step()
            || self.pos + n_usize > self.input.sig_len()
            || !(0..n_usize - 1).all(|i| bit(&self.input.joint, self.pos + i))
        {
            return false;
        }
        self.bump_n(Some(kind), n);
        true
    }

    fn bump_n(&mut self, remap: Option<SyntaxKind>, n: u8) {
        if self.aborted() || self.pos >= self.input.sig_len() {
            // Nothing consumed: a step, so a loop that bumps at EOF is stuck, never endless.
            let _ = self.step();
            return;
        }
        self.events.push(Event::Token { remap, n_raw: n });
        self.pos += usize::from(n);
        self.steps.set(0);
    }

    /// Consumes the current token if it is `kind`.
    pub fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Consumes the current token if it is the keyword `kw`.
    pub fn eat_kw(&mut self, kw: KeywordId) -> bool {
        if self.at_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Consumes `kind` or reports `code`.
    pub fn expect(&mut self, kind: SyntaxKind, code: ParseErrorCode) -> bool {
        if self.eat(kind) {
            return true;
        }
        self.error(code);
        false
    }

    /// Consumes the keyword `kw` or reports `ExpectedKeyword` with the keyword's text.
    pub fn expect_kw(&mut self, kw: KeywordId) -> bool {
        if self.eat_kw(kw) {
            return true;
        }
        let word = sql_dialect::keyword_text(kw);
        self.error_with(
            ParseErrorCode::ExpectedKeyword,
            SmallVec::from_iter([DiagArg::Sql(word.into())]),
        );
        false
    }

    // ---------------------------------------------------------------- nodes and errors

    /// Opens a node.
    pub fn start(&mut self) -> Marker {
        let _ = self.step();
        if !self.room_for_event() {
            // After an abort nothing is recorded: a sentinel that completes to nothing.
            return Marker::new(Marker::SENTINEL);
        }
        let pos = u32::try_from(self.events.len()).unwrap_or(Marker::SENTINEL);
        self.events.push(Event::TOMBSTONE);
        Marker::new(pos)
    }

    /// Reports `code` at the current token (nothing after an abort: the guard's own error
    /// stands for the rest).
    pub fn error(&mut self, code: ParseErrorCode) {
        self.error_with(code, SmallVec::new());
    }

    /// Reports `code` with arguments.
    pub fn error_with(&mut self, code: ParseErrorCode, args: SmallVec<[DiagArg; 2]>) {
        let _ = self.step();
        if !self.room_for_event() {
            return;
        }
        let args = if args.is_empty() {
            NO_ARGS
        } else {
            self.args.push(args);
            u32::try_from(self.args.len() - 1).unwrap_or(NO_ARGS)
        };
        self.events.push(Event::Error { code, args });
    }

    /// Reports `code`; unless the current token is in a recovery set (or is `;` or EOF), wraps
    /// it in an `ERROR` node so the parse moves on. The recovery check is not recorded by Probe
    /// mode.
    pub fn err_recover(&mut self, code: ParseErrorCode, tokens: &TokenSet, kws: &KwSet) {
        self.error(code);
        let k = self.current();
        let stop = k == SyntaxKind::EOF
            || k == SyntaxKind::SEMICOLON
            || tokens.contains(k)
            || self.nth_kw(0).is_some_and(|kw| kws.contains(kw));
        if !stop {
            let m = self.start();
            self.bump();
            m.complete(self, SyntaxKind::ERROR);
        }
    }

    /// Reports `code` and wraps the current token in an `ERROR` node.
    pub fn err_and_bump(&mut self, code: ParseErrorCode) {
        self.error(code);
        if self.current() != SyntaxKind::EOF {
            let m = self.start();
            self.bump();
            m.complete(self, SyntaxKind::ERROR);
        }
    }

    /// Marks the current token as a construct the classifier does not support: Tolerant mode
    /// accepts it silently, `validate_strict` rejects it (`ClassifierUnsupported`).
    pub fn flag_classifier_unsupported(&mut self) {
        if self.step() && self.pos < self.input.sig_len() {
            self.unsupported.push(self.input.sig_range(self.pos));
        }
    }

    // ---------------------------------------------------------------- statements

    /// Consumes an unknown statement: up to a `;` (at any depth: `;` is a hard stop) or EOF.
    /// `parse_statement` gets one statement from `sql-split`, which already decided where it
    /// ends (fix round 1, M2: no second guess at line starts). Nothing here is recorded by Probe
    /// mode.
    pub fn skip_unknown_statement(&mut self) {
        loop {
            let k = self.current();
            if k == SyntaxKind::EOF || k == SyntaxKind::SEMICOLON {
                break;
            }
            self.bump();
        }
    }

    /// One statement: the node, the rule's children and the `;`.
    fn statement(&mut self, rule: StmtFn) {
        let m = self.start();
        let before = self.pos;
        self.stmt_mismatch = false;
        let mut kind = rule(self);
        if self.pos == before && !self.aborted() {
            // A rule that consumed nothing: never loop on the same token.
            self.err_and_bump(ParseErrorCode::UnexpectedToken);
        }
        let k = self.current();
        if k == SyntaxKind::SEMICOLON {
            self.bump();
        } else if k != SyntaxKind::EOF {
            // Not the end of the statement: what follows is parsed as another one.
            self.error(ParseErrorCode::UnexpectedToken);
        }
        let node = if self.stmt_mismatch {
            kind = StmtKind::Unknown;
            SyntaxKind::ERROR
        } else {
            kind.node_kind()
        };
        m.complete(self, node);
        self.stmt_kinds.push(kind);
        if let Some(probe) = &self.probe {
            probe.borrow_mut().statement_done();
        }
    }

    fn statement_list(&mut self, rule: StmtFn) {
        loop {
            match self.current() {
                SyntaxKind::EOF => break,
                // An empty statement: the `;` is a token of the file.
                SyntaxKind::SEMICOLON => self.bump(),
                _ => self.statement(rule),
            }
        }
    }

    /// Records the statement heads at the marker (Probe mode): every first word when the
    /// marker is at the head, the second words of the matching rows when it is right after it.
    fn record_heads(&self) {
        let Some(probe) = &self.probe else { return };
        if self.aborted() {
            return;
        }
        let mut probe = probe.borrow_mut();
        let first = self.input.text_of(self.pos);
        let d = self.ctx.id;
        if probe.at(self.pos) {
            for e in self.table {
                probe.record(self.pos, |x| match e.first {
                    "(" => x.kinds.push(SyntaxKind::L_PAREN),
                    w => x.keywords.extend(keyword_lookup(d, w).map(|k| k.id)),
                });
            }
        } else if probe.at(self.pos + 1) {
            for e in self.table {
                if let Some(second) = e.second
                    && e.first.eq_ignore_ascii_case(first)
                {
                    probe.record(self.pos + 1, |x| {
                        x.keywords.extend(keyword_lookup(d, second).map(|k| k.id));
                    });
                }
            }
        }
    }

    fn finish(self) -> (ParserOutput, Vec<Event>) {
        let abort = self.abort.get();
        let out = ParserOutput {
            args: self.args,
            abort,
            limit_hit: self.limit_hit.get(),
            expected: self.probe.and_then(|p| p.into_inner().into_set()),
            stmt_kinds: self.stmt_kinds,
            unsupported: self.unsupported,
            stack: StackUse {
                entry: self.stack_entry,
                deepest: self.deepest.get(),
            },
        };
        (out, self.events)
    }
}

/// `parse_statement`'s statement rule: the dialect's table by the first one or two words
/// (case-insensitive ASCII), a row with a second word winning over a row without; an unknown
/// head is an `UNKNOWN_STMT` (no error: Strict rejects it, and the PG oracle has the server's
/// verdict).
pub(crate) fn dispatch(p: &mut Parser<'_>) -> StmtKind {
    let table = p.table;
    dispatch_in(p, table)
}

/// [`dispatch`] over a given table (the tests' lying rows).
pub(crate) fn dispatch_in(p: &mut Parser<'_>, table: &'static [StmtEntry]) -> StmtKind {
    p.record_heads();
    let k = p.current();
    let first = p.current_text();
    let second = if p.nth(1) == SyntaxKind::WORD {
        p.nth_text(1)
    } else {
        ""
    };
    let first = match k {
        SyntaxKind::L_PAREN => "(",
        SyntaxKind::WORD => first,
        _ => "",
    };
    match find_row(table, first, second) {
        Some(e) => {
            let answered = (e.parse)(p);
            // The row's declared set (fix round 2, I-B), or `Unknown` (`unknown_stmt`).
            if answered == StmtKind::Unknown || e.kinds.contains(&answered) {
                answered
            } else {
                // A rule answering a kind its row does not declare (fix round 1, I2): the
                // statement is an ERROR node with an error, so Strict rejects it.
                p.error(ParseErrorCode::UnexpectedToken);
                p.stmt_mismatch = true;
                StmtKind::Unknown
            }
        }
        None => {
            // ## m5-t16c (C-M5-12): MariaDB's top-level labelled and loop blocks are one
            // statement, never cut at their first `;`.
            if let Some(kind) = crate::grammar::mysql::compound::top_level_block(p) {
                return kind;
            }
            p.skip_unknown_statement();
            StmtKind::Unknown
        }
    }
}

fn is_opener(k: SyntaxKind) -> bool {
    matches!(
        k,
        SyntaxKind::L_PAREN | SyntaxKind::L_BRACK | SyntaxKind::L_BRACE
    )
}

fn is_closer(k: SyntaxKind) -> bool {
    matches!(
        k,
        SyntaxKind::R_PAREN | SyntaxKind::R_BRACK | SyntaxKind::R_BRACE
    )
}

/// What the parse phase hands the build phase besides the events.
pub(crate) struct ParserOutput {
    pub(crate) args: Vec<SmallVec<[DiagArg; 2]>>,
    pub(crate) abort: Option<(LimitKind, usize)>,
    pub(crate) limit_hit: Option<LimitKind>,
    pub(crate) expected: Option<ExpectedSet>,
    pub(crate) stmt_kinds: Vec<StmtKind>,
    pub(crate) unsupported: Vec<TextRange>,
    pub(crate) stack: StackUse,
}

/// The error code of a limit.
pub(crate) fn limit_code(kind: LimitKind) -> ParseErrorCode {
    match kind {
        LimitKind::TooDeep => ParseErrorCode::TooDeep,
        LimitKind::ParserStuck => ParseErrorCode::ParserStuck,
        LimitKind::TooManyTokens => ParseErrorCode::TooManyTokens,
        LimitKind::TooLarge => ParseErrorCode::TooLarge,
    }
}

/// Parses `text` as a statement list whose every statement is read by `stmt` (`dispatch` for
/// `parse_statement`; a test grammar for the engine's own tests). The tree is lossless whatever
/// happens: a limit hit, a guard's hard stop or a rule that leaves tokens behind (they become
/// one `ERROR` node). A panic in `stmt` itself is not caught here (the pool reports it).
pub fn parse_with(
    text: &str,
    ctx: &DialectCtx,
    mode: ParseMode,
    limits: Limits,
    stmt: StmtFn,
) -> Parse {
    parse_entry(text, ctx, mode, limits, |p| p.statement_list(stmt))
}

// ## m5-t04b (named exception): the fragment entry and the events-per-token measure.

/// A fragment rule (`parse_fragment`): reads the fragment's one node.
pub(crate) type FragmentFn = fn(&mut Parser<'_>);

/// Parses `text` as one fragment read by `rule` (Task 4b, P-2): no statement list and no `;`
/// handling; whatever `rule` leaves, a `;` included, is one `ERROR` node with
/// `UnexpectedToken`, so a fragment can never hold a second statement.
pub(crate) fn parse_fragment_with(
    text: &str,
    ctx: &DialectCtx,
    mode: ParseMode,
    limits: Limits,
    rule: FragmentFn,
) -> Parse {
    parse_entry(text, ctx, mode, limits, |p| {
        rule(p);
        if !p.at_eof() {
            p.error(ParseErrorCode::UnexpectedToken);
            let m = p.start();
            while !p.at_eof() {
                p.bump();
            }
            m.complete(p, SyntaxKind::ERROR);
        }
    })
}

thread_local! {
    static LAST_EVENTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    static LAST_JOIN_SCAN: Cell<u64> = const { Cell::new(0) };
}

/// ## m5-t16d-fr1 (F2): the tokens the last parse on this thread stepped over to simulate its
/// MySQL/MariaDB join chains (linear in the chain: the `t16d.rs` cost test). Hidden: a test
/// hook, not an API.
#[doc(hidden)]
pub fn last_parse_join_scan() -> u64 {
    LAST_JOIN_SCAN.with(Cell::get)
}

/// The events and significant tokens of the last parse on this thread (the M-e corpus check
/// that a grammar stays far below the engine's bound of 16 events a token). Hidden: a test
/// hook, not an API.
#[doc(hidden)]
pub fn last_parse_events() -> (usize, usize) {
    LAST_EVENTS.with(Cell::get)
}

fn parse_entry(
    text: &str,
    ctx: &DialectCtx,
    mode: ParseMode,
    limits: Limits,
    run: impl FnOnce(&mut Parser<'_>),
) -> Parse {
    let entry = stack_here();
    let too_large = u32::try_from(text.len()).map_or(true, |n| n > limits.max_bytes);
    if too_large {
        record_last_parse(StackUse {
            entry,
            deepest: entry,
        });
        return crate::build::whole_text_error(text, None, LimitKind::TooLarge);
    }
    let input = Input::new(text, ctx);
    if u32::try_from(input.sig_len()).map_or(true, |n| n > limits.max_tokens) {
        record_last_parse(StackUse {
            entry,
            deepest: entry,
        });
        return crate::build::whole_text_error(text, Some(&input), LimitKind::TooManyTokens);
    }
    let mut p = Parser::new(&input, ctx, mode, limits, entry);
    let run = catch_unwind(AssertUnwindSafe(|| run(&mut p)));
    if let Err(payload) = run
        && !payload.is::<HardStop>()
    {
        resume_unwind(payload);
    }
    LAST_JOIN_SCAN.with(|c| c.set(p.join_scan.get()));
    let (out, events) = p.finish();
    record_last_parse(out.stack);
    LAST_EVENTS.with(|c| c.set((events.len(), input.sig_len())));
    crate::build::build(&input, events, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEW_STEPS: Limits = Limits {
        max_steps: 1_000,
        ..Limits::EDITOR
    };

    fn run(rule: StmtFn) -> Parse {
        let ctx = DialectCtx::new(sql_dialect::DialectId::Postgres, None);
        sql_text::stack::spawn_big_stack("t04a-steps".into(), move || {
            parse_with("SELECT 1, 2", &ctx, ParseMode::Tolerant, FEW_STEPS, rule)
        })
        .unwrap()
        .join()
        .unwrap()
    }

    /// Every engine call that makes no progress is a step: a rule that loops on any one of them
    /// (and ignores EOF) is stuck and hard-stopped, never endless.
    #[test]
    fn every_call_that_makes_no_progress_counts_a_step() {
        let rules: [StmtFn; 6] = [
            |p| loop {
                p.bump();
            },
            |p| loop {
                let _ = p.bump_joint(2, SyntaxKind::OP);
            },
            |p| loop {
                let _ = p.nest(|_| ());
            },
            |p| loop {
                p.flag_classifier_unsupported();
            },
            |p| loop {
                let m = p.start();
                m.abandon(p);
            },
            |p| loop {
                p.error(ParseErrorCode::UnexpectedToken);
            },
        ];
        for rule in rules {
            let p = run(rule);
            assert_eq!(p.limits_hit, Some(LimitKind::ParserStuck));
            let root = sql_syntax::SyntaxNode::new_root(p.green);
            assert_eq!(root.text().to_string(), "SELECT 1, 2");
        }
    }

    /// Fix round 1, I2: a rule reached through a row must answer the row's kind (or a declared
    /// refinement, or `Unknown`). One that consumes `DROP TABLE t` and answers `Select` makes an
    /// `ERROR` statement with an error, which Strict rejects.
    #[test]
    fn a_rule_answering_a_kind_its_row_does_not_declare_is_an_error_node() {
        fn lying(p: &mut Parser<'_>) -> StmtKind {
            while !p.at_eof() && !p.at(SyntaxKind::SEMICOLON) {
                p.bump();
            }
            StmtKind::Select
        }
        fn honest(p: &mut Parser<'_>) -> StmtKind {
            while !p.at_eof() && !p.at(SyntaxKind::SEMICOLON) {
                p.bump();
            }
            StmtKind::Unknown
        }
        static LYING: [StmtEntry; 1] = [StmtEntry {
            first: "DROP",
            second: Some("TABLE"),
            kind: StmtKind::Drop,
            kinds: &[StmtKind::Drop],
            parse: lying,
        }];
        static HONEST: [StmtEntry; 1] = [StmtEntry {
            first: "DROP",
            second: Some("TABLE"),
            kind: StmtKind::Drop,
            kinds: &[StmtKind::Drop],
            parse: honest,
        }];
        let ctx = DialectCtx::new(sql_dialect::DialectId::Postgres, None);
        let run = move |rule: StmtFn| {
            sql_text::stack::spawn_big_stack("t04a-rows".into(), move || {
                parse_with(
                    "DROP TABLE t",
                    &ctx,
                    ParseMode::Strict,
                    Limits::STRICT,
                    rule,
                )
            })
            .unwrap()
            .join()
            .unwrap()
        };
        let p = run(|p| dispatch_in(p, &LYING));
        let root = sql_syntax::SyntaxNode::new_root(p.green.clone());
        assert_eq!(root.text().to_string(), "DROP TABLE t");
        assert_eq!(
            root.first_child().map(|n| n.kind()),
            Some(SyntaxKind::ERROR)
        );
        assert_eq!(p.stmt_kinds, [StmtKind::Unknown]);
        assert!(
            p.errors
                .iter()
                .any(|e| e.code == ParseErrorCode::UnexpectedToken)
        );
        assert!(matches!(
            crate::validate_strict(&p, &ctx),
            Err(crate::StrictParseError::Unparsed { .. })
        ));
        // `Unknown` is always allowed (it is `UNKNOWN_STMT`, which Strict rejects too).
        let p = run(|p| dispatch_in(p, &HONEST));
        assert_eq!(p.stmt_kinds, [StmtKind::Unknown]);
        assert!(p.errors.is_empty());
    }

    /// Fix round 1, M3: after an abort, `start` records nothing, and events are bounded per
    /// token, so a rule that opens markers in a loop cannot grow memory without bound.
    #[test]
    fn events_are_bounded_and_markers_after_an_abort_record_nothing() {
        let ctx = DialectCtx::new(sql_dialect::DialectId::Postgres, None);
        let (limit, events) = sql_text::stack::spawn_big_stack("t04a-events".into(), move || {
            let input = Input::new("SELECT 1, 2", &ctx);
            let mut p = Parser::new(&input, &ctx, ParseMode::Tolerant, Limits::EDITOR, 0);
            let r = catch_unwind(AssertUnwindSafe(|| {
                loop {
                    let m = p.start();
                    m.abandon(&mut p);
                }
            }));
            assert!(r.is_err(), "the hard stop ends the loop");
            (p.limit_hit.get(), p.events.len())
        })
        .unwrap()
        .join()
        .unwrap();
        assert_eq!(limit, Some(LimitKind::ParserStuck));
        assert!(events <= 5 * EVENTS_PER_TOKEN + EVENTS_BASE, "{events}");
    }
}
