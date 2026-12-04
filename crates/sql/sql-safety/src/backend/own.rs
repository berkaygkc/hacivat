//! The own strict backend for MySQL, MariaDB and SQLite (Task 23; SQL-SAFE-02 step 5 "from P3",
//! SQL-PARSE-01, R-M5-7): our Strict parser and its `VisitExhaustive` walk (R-M5-32), the
//! `sqlparser` second opinion and the M3 lexer pre-scan, combined `MostDangerousOfAll {
//! deny_if_any_fails: true }` (`alg/11` :66). ## m5-t26: **`plan_for`'s backend for MySQL,
//! MariaDB and SQLite** since the switch (`Plan::OwnPlusSecondOpinion`), behind `classify`'s L0
//! limits, pre-pass and lexing-mode readings; its hidden harness ([`classify_own`]) and
//! [`hooks`] stay for the tests.
//!
//! For each statement range:
//!
//! 1. **Views.** [`crate::views::statement_views`]: every executable-comment threshold view (M3's
//!    ≤ 16 views and the `AmbiguousCommentEnd` both-ways rule), exactly the interim path's.
//! 2. **Each view**, read three ways and unioned:
//!    - the **pre-scan** (`prescan::{lexical, inventory, hints}`, the MySQL/MariaDB `SET`
//!      grammar), as the interim path runs it;
//!    - our **Strict** parse (`Limits::STRICT`): anything `validate_strict` refuses is a doubt
//!      (`ParseError`; `MultiStatement`, `TooComplex`, `LexError` where they apply). An accepted
//!      tree is walked by [`OwnWalk`] (`VisitExhaustive`: one required method per node kind, each
//!      with its [`Rule`]): the statement's kind and base effects from
//!      `data/<dialect>/own_kinds.toml` (the vocabulary of `statements.toml`, read by the same
//!      loader), every nested statement's base effects, function calls (SAFE-03), locking
//!      clauses, `INTO` targets, user variable assignments, sequence advances, password changes,
//!      server-wide `SET`s, `EXPLAIN ANALYZE`, PRAGMA effects by name, and every optimizer hint's
//!      `SET_VAR` (`sql_parser::mysql_hints`; a `HintError` is a doubt);
//!    - the **second opinion** (`backend::second_opinion::read`, the moved interim reading):
//!      its kind, effects, flags, reasons, destructive patterns, touched objects and catalog
//!      effects. Where `sqlparser` rejects a MySQL/MariaDB `SHOW`, `DESCRIBE` or `EXPLAIN`, the
//!      narrow read grammars (P-M3b-35) stand in for it, and for SQLite's `PRAGMA` the
//!      pre-scan's PRAGMA grammar, as on the interim path.
//!
//!    The combiner (R-M5-7): either reading failing is a doubt (`deny_if_any_fails`); our kind
//!    and its kind differing is `ParserDisagreement`; a `token_agreement` error keeps M3's
//!    reason; class, effects, flags and reasons are the union.
//! 3. **The statement's report**: [`finalize`] over the views, as on the interim path.
//!
//! SAFE-07's destructive patterns and the touched objects come from the second opinion's walk
//! (as today); Task 27 adds the own tree's (`JoinWithoutOn` and the resolution refinements).
//! The PostgreSQL cross-check ([`pg_cross_check`], R-M5-6) is the function Task 26's PG plan
//! calls: it parses with our parser only, never with libpg_query.

use std::collections::HashSet;
use std::sync::OnceLock;

use smallvec::smallvec;
use sql_dialect::{DialectCtx, DialectId, lex_profile};
use sql_ident::{Ident, QualifiedName, parse_qualified};
use sql_lexer::{LexState, Lexed, lex};
use sql_parser::{Limits, ParseMode, StrictParseError, parse_statement, validate_strict};
use sql_split::SplitMode;
use sql_syntax::ast::{self, AstNode};
use sql_syntax::visit::{VisitExhaustive, Walk as Step, walk_exhaustive};
use sql_syntax::{NodeOrToken, StmtKind as OwnKind, SyntaxKind, SyntaxNode};
use sql_text::TextRange;

use super::Backend;
use super::prescan::{self, Acc, Describe, Toks, range_of};
use super::second_opinion::{self as sqlp, Row, SQLPARSER, Table, load_table};
use crate::classify::{ClassifyCtx, Expect};
use crate::destructive::DestructiveReason;
use crate::effects::{CoarseClass, EffectSet, RiskFlags, class_of};
use crate::gate_class::gate_class;
use crate::policy::{Group, ReasonRule, reason_rule};
use crate::reason::{Reason, ReasonCode};
use crate::report::{BackendVersion, Confidence, SafetyReport, StmtKind, StmtReport, merge};
use crate::views::{MAX_READING_BYTES, blank, statement_views, supported};

// ## m5-t26: the revision `SafetyReport.backends` records for our parser.
/// The source revision our parser was built from: the `HACIVAT_GIT_SHA` the build was given
/// (a release build sets it), else `unversioned` (a developer or test build).
const OWN_PARSER_REVISION: &str = match option_env!("HACIVAT_GIT_SHA") {
    Some(sha) => sha,
    None => "unversioned",
};

/// Our parser, as `SafetyReport.backends` records it (the harness and both switched plans).
pub(crate) const OWN_PARSER: BackendVersion = BackendVersion {
    name: "sql-parser",
    version: OWN_PARSER_REVISION,
};

/// The lexer pre-scan, as `SafetyReport.backends` records it (## m5-t26: the one constant; the
/// interim reference uses it too).
pub(crate) const PRESCAN: BackendVersion = BackendVersion {
    name: "lexer-prescan",
    version: "1",
};

/// How deep a narrow `EXPLAIN` may nest before the inner statement is not read (the interim
/// path's bound).
const MAX_EXPLAIN_DEPTH: u8 = 2;

// ---------------------------------------------------------------------------------------------
// The own kinds (`data/<dialect>/own_kinds.toml`)

const MYSQL_KINDS: &str = include_str!("../../data/mysql/own_kinds.toml");
const MARIADB_KINDS: &str = include_str!("../../data/mariadb/own_kinds.toml");
const SQLITE_KINDS: &str = include_str!("../../data/sqlite/own_kinds.toml");
const PG_KINDS: &str = include_str!("../../data/pg/own_kinds.toml");

/// The own-kinds table of `d` (the PostgreSQL one serves the PG-wire dialects); `Err` when it
/// does not load or the dialect has none (every statement is then `UNKNOWN`). Each row's
/// `variant` is a `sql_syntax::StmtKind` name; the loader is the statement tables' own.
pub(crate) fn own_table(d: DialectId) -> Result<&'static Table, &'static str> {
    static MYSQL: OnceLock<Result<Table, String>> = OnceLock::new();
    static MARIADB: OnceLock<Result<Table, String>> = OnceLock::new();
    static SQLITE: OnceLock<Result<Table, String>> = OnceLock::new();
    static PG: OnceLock<Result<Table, String>> = OnceLock::new();
    let cell = match d {
        DialectId::MySql => MYSQL.get_or_init(|| load_own(MYSQL_KINDS)),
        DialectId::MariaDb => MARIADB.get_or_init(|| load_own(MARIADB_KINDS)),
        DialectId::Sqlite => SQLITE.get_or_init(|| load_own(SQLITE_KINDS)),
        DialectId::Postgres | DialectId::PgWire(_) => PG.get_or_init(|| load_own(PG_KINDS)),
        _ => return Err("no own kinds"),
    };
    cell.as_ref().map_err(String::as_str)
}

/// [`load_table`], and every row names a `sql_syntax::StmtKind` other than `Unknown`.
pub(crate) fn load_own(src: &str) -> Result<Table, String> {
    let table = load_table(src)?;
    for (name, _) in &table {
        if !OwnKind::ALL
            .iter()
            .any(|k| k.name() == name && *k != OwnKind::Unknown)
        {
            return Err(format!("own kind {name}"));
        }
    }
    Ok(table)
}

fn row_of(table: &Table, k: OwnKind) -> Option<&Row> {
    table.iter().find(|(v, _)| v == k.name()).map(|(_, r)| r)
}

/// Whether two readings name the same statement kind (`EXPLAIN`'s `analyze` aside: the flag
/// and its reason carry it).
fn same_kind(a: StmtKind, b: StmtKind) -> bool {
    match (a, b) {
        (StmtKind::Explain { .. }, StmtKind::Explain { .. }) => true,
        _ => a == b,
    }
}

// ---------------------------------------------------------------------------------------------
// The backend

/// The own strict backend (Task 23): MySQL, MariaDB and SQLite; every other dialect is
/// `UnsupportedDialect`. ## m5-t26: `Plan::OwnPlusSecondOpinion`'s backend.
pub(crate) struct OwnBackend;

impl Backend for OwnBackend {
    fn analyse(
        &self,
        sql: &str,
        items: &[TextRange],
        ctx: &ClassifyCtx,
        lexed: Option<&Lexed>,
    ) -> Vec<StmtReport> {
        analyse_items(sql, items, ctx, lexed, None)
    }
}

fn analyse_items(
    sql: &str,
    items: &[TextRange],
    ctx: &ClassifyCtx,
    lexed: Option<&Lexed>,
    stub: Option<&hooks::OwnWalkStub>,
) -> Vec<StmtReport> {
    let whole = |r: &TextRange| usize::from(r.start()) == 0 && usize::from(r.end()) == sql.len();
    // One reading budget for the request (the interim path's `MAX_READING_BYTES`).
    let budget = std::cell::Cell::new(MAX_READING_BYTES);
    items
        .iter()
        .map(|r| analyse_stmt(sql, *r, ctx, lexed.filter(|_| whole(r)), &budget, stub))
        .collect()
}

fn analyse_stmt(
    sql: &str,
    range: TextRange,
    ctx: &ClassifyCtx,
    pre: Option<&Lexed>,
    budget: &std::cell::Cell<usize>,
    stub: Option<&hooks::OwnWalkStub>,
) -> StmtReport {
    let start = usize::from(range.start());
    let end = usize::from(range.end()).min(sql.len());
    let text = sql.get(start..end).unwrap_or("");
    let mut base = Acc::default();
    let outs: Vec<Acc> = match statement_views(text, ctx, &mut base, pre, budget) {
        Some((views, lexed)) => {
            if views.len() > 1 {
                base.conservative = true;
            }
            let same = views.len() == 1 && views[0] == text;
            views
                .iter()
                .map(|v| analyse_view(v, ctx, same.then_some(&*lexed), stub))
                .collect()
        }
        None => Vec::new(),
    };
    finalize(range, text, base, outs)
}

// ---------------------------------------------------------------------------------------------
// One view

/// One reading of a statement: the pre-scan, our Strict parse and walk, and the second
/// opinion, combined (R-M5-7). `pre` is its lexing when the caller has it.
fn analyse_view(
    view: &str,
    ctx: &ClassifyCtx,
    pre: Option<&Lexed>,
    stub: Option<&hooks::OwnWalkStub>,
) -> Acc {
    let mut acc = Acc::default();
    let d = ctx.dialect.id;
    let Ok(profile) = lex_profile(&ctx.dialect) else {
        acc.doubt(ReasonCode::UnsupportedDialect, None);
        return acc;
    };
    let owned;
    let lexed = match pre {
        Some(l) => l,
        None => {
            owned = lex(view, profile, ctx.dialect.modes, &LexState::Initial);
            &owned
        }
    };
    let t = Toks::new(view, lexed);
    let whole = t.whole();
    if t.len() == 0 {
        return acc;
    }
    if let Some(e) = lexed.errors().first() {
        acc.doubt(ReasonCode::LexError, Some(e.range));
        return acc;
    }
    if (0..lexed.len()).any(|i| lexed.kind(i) == sql_lexer::TokenKind::ExecutableComment) {
        // An executable comment inside a body: a reading neither parser follows.
        acc.doubt(ReasonCode::TooComplex, whole);
        return acc;
    }
    if crate::classify::chains_exceed(view, lexed, d) {
        acc.doubt(ReasonCode::TooComplex, whole);
        return acc;
    }
    // The M3 pre-scan, as the interim path runs it.
    prescan::lexical(&t, d, &mut acc);
    prescan::inventory(&t, ctx, &mut acc);
    prescan::hints(&t, d, &mut acc);
    if d != DialectId::Sqlite && t.is(0, "SET") {
        prescan::set_statement(&t, &mut acc);
    }
    // Our Strict parse and walk.
    let (own, own_kind) = own_reading(view, ctx, whole, stub);
    // The second opinion.
    let second = match stub {
        // ## m5-t26: the test hook's silent second opinion (`OwnWalkStub::second_silent`).
        Some(s) if s.second_silent => Second {
            acc: Acc::default(),
            kind: own_kind,
            agreement: Ok(()),
        },
        _ => second_reading(view, lexed, &t, ctx, 0),
    };
    if let Err(code) = second.agreement {
        acc.doubt(code, whole);
    }
    if let (Some(a), Some(b)) = (own_kind, second.kind)
        && !same_kind(a, b)
    {
        acc.doubt(ReasonCode::ParserDisagreement, whole);
    }
    let kind = own_kind.or(acc.kind).or(second.kind);
    // ## m5-t26: a destructive pattern both walks name (same kind, the same known target, and
    // overlapping ranges: the same place in the view) counts once, so a production
    // confirmation never asks twice for one object. A pattern without a target is never merged
    // (fix round 3: two unnamed patterns may be two objects).
    let mut own = own;
    own.destructive.retain(|d| {
        !second.acc.destructive.iter().any(|s| {
            s.kind == d.kind
                && d.target.is_some()
                && s.target == d.target
                && s.range.start() < d.range.end()
                && d.range.start() < s.range.end()
        })
    });
    acc.absorb(own);
    acc.absorb(second.acc);
    acc.kind = kind;
    acc
}

/// Our Strict parse of `view` and its walk: the evidence and the statement's kind (`None` when
/// Strict refuses it, which is a doubt).
fn own_reading(
    view: &str,
    ctx: &ClassifyCtx,
    whole: Option<TextRange>,
    stub: Option<&hooks::OwnWalkStub>,
) -> (Acc, Option<StmtKind>) {
    let mut acc = Acc::default();
    let mut kind = None;
    let p = parse_statement(view, &ctx.dialect, ParseMode::Strict, Limits::STRICT);
    match validate_strict(&p, &ctx.dialect) {
        Err(e) => acc.doubt(strict_code(&e), whole),
        Ok(top) => match own_table(ctx.dialect.id) {
            Err(_) => acc.doubt(ReasonCode::EffectsUnknown, whole),
            Ok(table) => {
                let root = SyntaxNode::new_root(p.green.clone());
                let mut walk = OwnWalk::new(ctx, table, top, &mut acc, None);
                walk_exhaustive(&mut walk, &root);
                kind = walk.kind;
                hints(&root, ctx.dialect.id, &mut acc);
            }
        },
    }
    if let Some(s) = stub {
        if let Some(k) = s.kind {
            kind = Some(k);
        }
        if let Some(e) = s.effects {
            acc.effects = e;
            acc.reasons.clear();
        }
        if let Some(f) = s.flags {
            acc.flags = f;
        }
    }
    (acc, kind)
}

/// The reason a Strict refusal gives.
fn strict_code(e: &StrictParseError) -> ReasonCode {
    match e {
        StrictParseError::NotOneStatement => ReasonCode::MultiStatement,
        StrictParseError::Limit(_) => ReasonCode::TooComplex,
        StrictParseError::LexError { .. } => ReasonCode::LexError,
        _ => ReasonCode::ParseError,
    }
}

/// Every optimizer hint's `SET_VAR` in the tree (MySQL, MariaDB), attached to its keyword or
/// not (the server's placement is not trusted; T15 carry): one `HintSetVar` reason per
/// variable; a hint body the reader cannot read is a doubt (`HintError` → unknown).
fn hints(root: &SyntaxNode, d: DialectId, acc: &mut Acc) {
    if !matches!(d, DialectId::MySql | DialectId::MariaDb) {
        return;
    }
    for h in sql_parser::mysql_hints::optimizer_hints(root) {
        let range = Some(h.token.text_range());
        match h.set_vars() {
            Ok(vars) => {
                for v in vars {
                    acc.reason(ReasonCode::HintSetVar, range, Some(v.variable.into()));
                }
            }
            Err(_) => acc.doubt(ReasonCode::EffectsUnknown, range),
        }
    }
}

/// `sqlparser`'s side of one view.
struct Second {
    acc: Acc,
    kind: Option<StmtKind>,
    agreement: Result<(), ReasonCode>,
}

/// The second opinion of `view`: `sqlparser`'s reading, with the interim path's fallbacks on
/// that side. SQLite's `PRAGMA` is the pre-scan's PRAGMA grammar (`sqlparser` has none). Where
/// `sqlparser` rejects a MySQL/MariaDB view, the narrow read grammars (P-M3b-35) may read it:
/// `SHOW …` and `DESCRIBE t` as a read; `EXPLAIN`/`DESCRIBE <statement>` and MariaDB's
/// `ANALYZE <dml>` as the second opinion of the inner statement (two levels at most).
/// Anything else stays its `ParseError`.
fn second_reading(view: &str, lexed: &Lexed, t: &Toks<'_>, ctx: &ClassifyCtx, depth: u8) -> Second {
    let d = ctx.dialect.id;
    let r = sqlp::read(view, lexed, ctx);
    let agreement = r.opinion.token_agreement;
    if d == DialectId::Sqlite && t.is(0, "PRAGMA") {
        let mut acc = Acc::default();
        prescan::pragma(t, &mut acc);
        if statements_in(t) != 1 {
            acc.doubt(ReasonCode::MultiStatement, t.whole());
        }
        return Second {
            kind: acc.kind,
            acc,
            agreement,
        };
    }
    let kind = r.opinion.kind;
    if !r.narrowable {
        return Second {
            acc: r.acc,
            kind,
            agreement,
        };
    }
    let mysql = d != DialectId::Sqlite;
    let read_as = |k: StmtKind| {
        let acc = Acc {
            kind: Some(k),
            effects: EffectSet::READ,
            ..Acc::default()
        };
        Second {
            acc,
            kind: Some(k),
            agreement,
        }
    };
    if mysql && prescan::narrow_show(t) {
        return read_as(StmtKind::Show);
    }
    let inner_at = match prescan::narrow_describe(t) {
        Describe::Table if mysql => return read_as(StmtKind::Show),
        Describe::Explain(at) => Some(at),
        _ => prescan::narrow_explain(t),
    };
    if inner_at.is_none()
        && d == DialectId::MariaDb
        && depth < MAX_EXPLAIN_DEPTH
        && t.is(0, "ANALYZE")
        && t.is_any(1, &["INSERT", "UPDATE", "DELETE", "REPLACE"])
    {
        // MariaDB's `ANALYZE <dml>` runs its statement: the inner statement's opinion.
        if let Some(inner) = inner_second(view, t.start(1), ctx, depth) {
            // ## m5-t26 (fix round 3): both token checks hold, the outer view's and the inner's.
            let agreement = agreement.and(inner.agreement);
            return Second { agreement, ..inner };
        }
    }
    match inner_at {
        Some(at) if mysql && depth < MAX_EXPLAIN_DEPTH => {
            match inner_second(view, at, ctx, depth) {
                Some(mut inner) => {
                    inner.acc.effects |= EffectSet::READ;
                    inner.acc.kind = Some(StmtKind::Explain { analyze: false });
                    Second {
                        acc: inner.acc,
                        kind: Some(StmtKind::Explain { analyze: false }),
                        agreement: agreement.and(inner.agreement),
                    }
                }
                None => Second {
                    acc: r.acc,
                    kind,
                    agreement,
                },
            }
        }
        _ => Second {
            acc: r.acc,
            kind,
            agreement,
        },
    }
}

/// The second opinion of the statement inside `view` from byte `at` (the head blanked, offsets
/// kept); `None` when the blanked text is not UTF-8 (never, blanking ASCII).
fn inner_second(view: &str, at: usize, ctx: &ClassifyCtx, depth: u8) -> Option<Second> {
    let mut bytes = view.as_bytes().to_vec();
    blank(&mut bytes, 0, at);
    let inner = String::from_utf8(bytes).ok()?;
    let profile = lex_profile(&ctx.dialect).ok()?;
    let lexed = lex(&inner, profile, ctx.dialect.modes, &LexState::Initial);
    let t = Toks::new(&inner, &lexed);
    if let Some(e) = lexed.errors().first() {
        let mut acc = Acc::default();
        acc.doubt(ReasonCode::LexError, Some(e.range));
        return Some(Second {
            acc,
            kind: None,
            agreement: Err(ReasonCode::LexError),
        });
    }
    Some(second_reading(&inner, &lexed, &t, ctx, depth + 1))
}

/// Statements in a view by our lexer: segments between top-level `;` holding a token.
fn statements_in(t: &Toks<'_>) -> usize {
    let mut count = 0;
    let mut open = false;
    for j in 0..t.len() {
        if t.kind(j) == Some(sql_lexer::TokenKind::Semicolon) {
            open = false;
        } else if !open {
            open = true;
            count += 1;
        }
    }
    count
}

// ---------------------------------------------------------------------------------------------
// The harness

/// The own backend's reading of `sql` alone (Task 23; `classify` runs it since Task 26): the
/// splitter's statements (execution mode) each analysed, an uncertain boundary or more
/// statements than `ctx.expect` allows marked `Unknown`, merged as `classify` merges. Like
/// `classify_interim`, a backend-only harness (no L0 limits, no lexing-mode readings).
pub fn classify_own(sql: &str, ctx: &ClassifyCtx) -> SafetyReport {
    classify_own_with(sql, ctx, None)
}

fn classify_own_with(
    sql: &str,
    ctx: &ClassifyCtx,
    stub: Option<&hooks::OwnWalkStub>,
) -> SafetyReport {
    crate::classify::on_classifier_stack(
        || classify_own_here(sql, ctx, stub),
        || crate::classify::unknown_report(sql, ctx, ReasonCode::EffectsUnknown),
    )
}

fn classify_own_here(
    sql: &str,
    ctx: &ClassifyCtx,
    stub: Option<&hooks::OwnWalkStub>,
) -> SafetyReport {
    let fingerprint = sql_split::hv_norm1(sql, &ctx.dialect);
    let backends = || smallvec![OWN_PARSER, SQLPARSER, PRESCAN];
    let decided = |code: ReasonCode| {
        let mut r = SafetyReport::pre_decided(sql, fingerprint.clone(), vec![Reason::new(code)]);
        r.dialect = Some(ctx.dialect.id);
        r.backends = backends();
        r
    };
    if !supported(ctx.dialect.id) {
        return decided(ReasonCode::UnsupportedDialect);
    }
    let Ok(profile) = lex_profile(&ctx.dialect) else {
        return decided(ReasonCode::UnsupportedDialect);
    };
    let lexed = lex(sql, profile, ctx.dialect.modes, &LexState::Initial);
    let split = sql_split::split(sql, &lexed, &ctx.dialect, ctx.flavor, SplitMode::Execution);
    if !split.client.is_empty() {
        return decided(ReasonCode::ClientCommand);
    }
    let stmts: Vec<_> = split.statements().collect();
    if stmts.is_empty() {
        return decided(ReasonCode::NoStatement);
    }
    let ranges: Vec<TextRange> = stmts.iter().map(|s| s.strict).collect();
    let mut items = analyse_items(sql, &ranges, ctx, None, stub);
    let any_ambiguity = !split.ambiguous.is_empty();
    let several = ctx.expect == Expect::SingleStatement && items.len() > 1;
    for (item, stmt) in items.iter_mut().zip(&stmts) {
        if any_ambiguity || !split.is_certain(stmt) {
            mark_unknown(item, ReasonCode::AmbiguousBoundary);
        }
        if several {
            mark_unknown(item, ReasonCode::MultiStatement);
        }
    }
    let (request_class, request_effects, flags) = merge(&items);
    SafetyReport {
        items,
        request_class,
        request_effects,
        flags,
        fingerprint,
        backends: backends(),
        pre_decision: None,
        classified_len: u32::try_from(sql.len()).unwrap_or(u32::MAX),
        classified_hash: crate::fingerprint::classified_hash(sql),
        dialect: Some(ctx.dialect.id),
        // ## m5-t26
        own_parser_gap: Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------------
// The PostgreSQL own-strict cross-check (R-M5-6)

/// What our Strict parse says next to libpg_query's statement kind (R-M5-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PgCheck {
    /// Both read a kind and the kinds agree.
    Agree,
    /// Both read a kind and the kinds differ: `ParserDisagreement` (`DenyAlways`).
    Disagree { own: StmtKind, libpg: StmtKind },
    /// Our parser cannot classify the statement (`UNKNOWN_STMT`, a Strict refusal, or a kind
    /// with no own-kinds row): no denial; Task 26 records `own_parser_gap`.
    OwnGap,
}

/// Our Strict parse of one PostgreSQL statement `text` against libpg_query's kind for it (the
/// PG backend's, after its refinements: `Revoke`, `Commit`, `Rollback`, `Savepoint`). Our kind
/// is read through `data/pg/own_kinds.toml` and refined as the PG backend refines libpg_query's
/// (`ROLLBACK TO` is `Savepoint`). Parses with our parser only (no libpg_query call, so no
/// C-M5-4 exposure here); the caller runs it on a big stack.
pub(crate) fn pg_cross_check(text: &str, d: &DialectCtx, libpg: StmtKind) -> PgCheck {
    let p = parse_statement(text, d, ParseMode::Strict, Limits::STRICT);
    let Ok(k) = validate_strict(&p, d) else {
        return PgCheck::OwnGap;
    };
    let Some(row) = own_table(DialectId::Postgres)
        .ok()
        .and_then(|t| row_of(t, k))
    else {
        return PgCheck::OwnGap;
    };
    let mut own = row.kind;
    if k == OwnKind::Rollback {
        let root = SyntaxNode::new_root(p.green.clone());
        let to = root
            .descendants()
            .find(|n| n.kind() == SyntaxKind::ROLLBACK_STMT)
            .is_some_and(|n| has_word(&n, &["TO"]));
        if to {
            own = StmtKind::Savepoint;
        }
    }
    // ## m5-t26: the PG backend's `SelectStmt` refinements, read the same way: `SELECT … INTO t`
    // creates a table (libpg_query's `into_clause`: `CreateTable`).
    if own == StmtKind::Select {
        let root = SyntaxNode::new_root(p.green.clone());
        if root
            .descendants()
            .any(|n| n.kind() == SyntaxKind::INTO_TABLE)
        {
            own = StmtKind::CreateTable;
        }
    }
    if pg_same_kind(own, libpg) {
        PgCheck::Agree
    } else {
        PgCheck::Disagree { own, libpg }
    }
}

// ## m5-t26
/// [`same_kind`], and a bare `VALUES` list is a query like `SELECT` (the PG backend calls a
/// top-level `SelectStmt` with `values_lists` `Values`; `VALUES … UNION VALUES …` is its
/// `Select`; both are `KindRule::Effects`, and libpg_query's report gives the effects).
fn pg_same_kind(a: StmtKind, b: StmtKind) -> bool {
    let query = |k: StmtKind| matches!(k, StmtKind::Select | StmtKind::Values);
    same_kind(a, b) || (query(a) && query(b))
}

/// Applies a cross-check to libpg_query's statement report: a disagreement is `Unknown` with
/// `ParserDisagreement` (every profile denies it); agreement and our gap change nothing.
pub(crate) fn apply_pg_check(item: &mut StmtReport, check: PgCheck) {
    if let PgCheck::Disagree { .. } = check {
        mark_unknown(item, ReasonCode::ParserDisagreement);
    }
}

// ---------------------------------------------------------------------------------------------
// Tree helpers

/// Whether a direct token child of `n` is one of `words` (ASCII case-insensitive).
fn has_word(n: &SyntaxNode, words: &[&str]) -> bool {
    n.children_with_tokens().any(|e| match e {
        NodeOrToken::Token(t) => words.iter().any(|w| t.text().eq_ignore_ascii_case(w)),
        NodeOrToken::Node(_) => false,
    })
}

/// The first significant token of `n` (its head word).
fn head_words(n: &SyntaxNode, count: usize) -> Vec<String> {
    n.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .take(count)
        .map(|t| t.text().to_string())
        .collect()
}

/// A `QUALIFIED_NAME` node as a [`QualifiedName`]: a word as written, a quoted identifier
/// unquoted (`None` for any other part).
fn qualified_of(n: &SyntaxNode, d: DialectId) -> Option<QualifiedName> {
    let mut out = QualifiedName::default();
    for part in n.children().filter(|c| c.kind() == SyntaxKind::NAME_REF) {
        let t = part
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| !t.kind().is_trivia())?;
        let ident = match t.kind() {
            SyntaxKind::IDENT => Ident {
                text: t.text().into(),
                quoted: false,
            },
            SyntaxKind::QUOTED_IDENT => {
                let q = parse_qualified(d, t.text())?;
                let [one] = q.parts.as_slice() else {
                    return None;
                };
                one.clone()
            }
            _ => return None,
        };
        out.parts.push(ident);
    }
    (!out.parts.is_empty()).then_some(out)
}

// ---------------------------------------------------------------------------------------------
// Moved from `backend/interim.rs` (Task 23): the statement report both orchestrations build.

pub(crate) fn mark_unknown(item: &mut StmtReport, code: ReasonCode) {
    item.effects |= EffectSet::UNKNOWN;
    item.class = CoarseClass::Unknown;
    let reason = Reason {
        code,
        range: Some(item.range),
        arg: None,
    };
    if !item.reasons.contains(&reason) {
        item.reasons.push(reason);
    }
    // ## m4-t06-ddl-effects: `UNKNOWN` may change what the statement names.
    crate::ddl_effects::refresh(item);
}

// ---------------------------------------------------------------------------------------------
// The statement's report

pub(crate) fn finalize(range: TextRange, text: &str, base: Acc, outs: Vec<Acc>) -> StmtReport {
    let shift = range.start();
    let mut views: Vec<Acc> = outs;
    let any = views.iter().any(|v| {
        v.kind.is_some() || v.kind_hint.is_some() || !v.effects.is_empty() || !v.reasons.is_empty()
    });
    // The kind of the most critical reading.
    let mut best: Option<(crate::gate_class::GateClass, StmtKind)> = None;
    for v in &views {
        // A reading with no statement (an inactive comment alone) names no kind.
        if v.kind.is_none() && v.kind_hint.is_none() && v.effects.is_empty() && v.reasons.is_empty()
        {
            continue;
        }
        let kind = v.kind.or(v.kind_hint).unwrap_or(StmtKind::Other);
        let probe = StmtReport {
            range,
            kind,
            effects: v.effects,
            flags: v.flags,
            class: class_of(v.effects),
            touched: Default::default(),
            reasons: v.reasons.clone(),
            destructive: v.destructive.clone(),
            confidence: Confidence::Exact,
            set_targets: Vec::new(),
            // ## m4-t01c-core: a probe for `gate_class`, which never reads `ddl`.
            ddl: Vec::new(),
        };
        let g = gate_class(&probe);
        if best.is_none_or(|(bg, _)| g > bg) {
            best = Some((g, kind));
        }
    }
    let mut acc = base;
    let kind = best.map(|(_, k)| k).unwrap_or(StmtKind::Other);
    for v in views.drain(..) {
        acc.absorb(v);
    }
    let whole = Some(range_of(0, text.len()));
    if !any && !acc.effects.contains(EffectSet::UNKNOWN) {
        acc.doubt(ReasonCode::NoStatement, whole);
    }
    if acc.effects.is_empty() {
        acc.doubt(ReasonCode::EffectsUnknown, whole);
    }
    let doubt = acc.reasons.iter().any(|r| {
        matches!(
            reason_rule(r.code),
            ReasonRule::DenyAlways | ReasonRule::Group(Group::Unknown)
        )
    });
    if doubt {
        acc.effects |= EffectSet::UNKNOWN;
    }
    let mut class = class_of(acc.effects);
    if doubt || acc.effects.contains(EffectSet::UNKNOWN) {
        class = CoarseClass::Unknown;
    }
    let move_range = |r: TextRange| TextRange::new(r.start() + shift, r.end() + shift);
    let mut reasons: Vec<Reason> = Vec::new();
    for mut r in acc.reasons {
        r.range = r.range.map(move_range);
        // One reason per code, argument and range; the pre-scan's call reason (at the name)
        // and the walk's (at the statement) for the same name are one.
        let nested = |a: Option<TextRange>, b: Option<TextRange>| match (a, b) {
            (Some(a), Some(b)) => a.contains_range(b) || b.contains_range(a),
            (a, b) => a == b,
        };
        let dup = reasons.iter().any(|x| {
            x.code == r.code
                && x.arg == r.arg
                && (x.range == r.range || (r.arg.is_some() && nested(x.range, r.range)))
        });
        if !dup {
            reasons.push(r);
        }
    }
    let mut destructive: Vec<DestructiveReason> = Vec::new();
    for mut d in acc.destructive {
        d.range = move_range(d.range);
        if !destructive.contains(&d) {
            destructive.push(d);
        }
    }
    // One target per name range (each reading names the same bytes); readings that disagree on
    // the value leave it unknown (`None`, never more permissive). Each target has exactly one
    // `SessionState` reason at its range, so the two lists match (the T4 contract).
    let mut by_range: Vec<(TextRange, crate::report::SetTarget)> = Vec::new();
    for (t, r) in acc.set_targets {
        match by_range.iter_mut().find(|(x, _)| *x == r) {
            Some((_, seen)) if seen.value != t.value => seen.value = None,
            Some(_) => {}
            None => by_range.push((r, t)),
        }
    }
    let set_targets: Vec<crate::report::SetTarget> = by_range.into_iter().map(|(_, t)| t).collect();
    let mut touched = acc.touched;
    for list in [&mut touched.reads, &mut touched.writes, &mut touched.calls] {
        let mut seen = HashSet::new();
        list.retain(|o| seen.insert(o.clone()));
    }
    let mut report = StmtReport {
        range,
        kind,
        effects: acc.effects,
        flags: acc.flags,
        class,
        touched,
        reasons,
        destructive,
        confidence: if acc.conservative {
            Confidence::Conservative
        } else {
            Confidence::Exact
        },
        set_targets,
        // ## m4-t01c-core / ## m4-t06-ddl-effects: what every reading's parse named, then the
        // opaque rule (`refresh`).
        ddl: acc.ddl,
    };
    crate::ddl_effects::refresh(&mut report);
    report
}

// ---------------------------------------------------------------------------------------------
// The own-tree walk (R-M5-32)

/// What the walk does at a node kind. Every node kind has exactly one, written next to its
/// `VisitExhaustive` method below (a new kind does not compile until it is placed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Rule {
    /// Structure with no effect of its own: names, clauses, expressions, literals, types,
    /// column and table options. Its children are read.
    Structure,
    /// A statement: its kind's base effects (`own_kinds.toml`; the exact kind at the top, every
    /// kind sharing the node when nested), and what the tree shows beyond the kind.
    Statement,
    /// A stored program's control flow (`IF`, loops, `DECLARE`, handlers, `SIGNAL`, labels):
    /// only inside a routine, trigger, event or compound body, else a doubt.
    Procedural,
    /// A function call (SAFE-03: the deny lists, the allowlist and the catalog).
    Call,
    /// A locking clause (`FOR UPDATE|SHARE`, `LOCK IN SHARE MODE`): row locks.
    Lock,
    /// `INTO t` (a new table): DDL and a data write.
    IntoTable,
    /// `INTO OUTFILE|DUMPFILE`: writes a server file.
    IntoFile,
    /// `INTO @v, …`: sets session variables.
    IntoVars,
    /// A binary operator run: `:=` assigns a user variable.
    Operators,
    /// `NEXT|PREVIOUS VALUE FOR s`: advances a sequence.
    Sequence,
    // ## m5-t26 (the T23 review's carry: the walk flags `.nextval` itself, not only the
    // pre-scan)
    /// A column reference: on MySQL and MariaDB a qualified `….nextval` (any case, quoted or
    /// not) is MariaDB's sequence pseudo-column, which advances the sequence.
    ColumnRef,
    // ## m5-t26 (T16c hostile review)
    /// A MySQL/MariaDB `ALTER TABLE` subcommand that names no column: `TRUNCATE PARTITION`,
    /// `DROP PARTITION` and `DISCARD [PARTITION …] TABLESPACE` destroy the table's data;
    /// `EXCHANGE PARTITION p WITH TABLE u` replaces `u`'s rows (a write of `u`); (fix round 3)
    /// `IMPORT … TABLESPACE` reads a server file into `t`, MariaDB `CONVERT TABLE u TO
    /// PARTITION` drops `u`, `CONVERT PARTITION p TO TABLE u` writes `t` and `u`.
    AlterTableCmd,
    /// `SET PASSWORD …`: changes an account.
    Password,
    /// One `SET` assignment: a `GLOBAL`/`PERSIST` scope (or `@@global.`) changes the server.
    SetScope,
    /// Nothing the walk can vouch for (`UNKNOWN_STMT`, a placeholder, a fragment root): a doubt.
    /// Strict never accepts a tree holding one; the rule is the walk's own line of defence.
    Unknown,
}

/// Statement kinds whose bodies hold stored-program control flow.
const BODY_HOLDERS: [SyntaxKind; 6] = [
    SyntaxKind::CREATE_FUNCTION_STMT,
    SyntaxKind::CREATE_PROCEDURE_STMT,
    SyntaxKind::CREATE_TRIGGER_STMT,
    SyntaxKind::CREATE_EVENT_STMT,
    SyntaxKind::ALTER_STMT,
    SyntaxKind::COMPOUND_STMT,
];

/// The classifier's walk of one accepted own tree (`VisitExhaustive`, R-M5-32).
pub(crate) struct OwnWalk<'c, 'a> {
    ctx: &'c ClassifyCtx,
    table: &'static Table,
    /// `validate_strict`'s kind of the top statement.
    top: OwnKind,
    acc: &'a mut Acc,
    /// The top statement's kind as this crate reads it (from its row, refined by the tree).
    kind: Option<StmtKind>,
    /// The statement nodes entered and not yet left (innermost last).
    open: Vec<SyntaxNode>,
    /// Every node entered and its rule (the coverage hook), when asked for.
    record: Option<&'a mut Vec<(SyntaxKind, Rule)>>,
}

impl<'c, 'a> OwnWalk<'c, 'a> {
    fn new(
        ctx: &'c ClassifyCtx,
        table: &'static Table,
        top: OwnKind,
        acc: &'a mut Acc,
        record: Option<&'a mut Vec<(SyntaxKind, Rule)>>,
    ) -> Self {
        OwnWalk {
            ctx,
            table,
            top,
            acc,
            kind: None,
            open: Vec::new(),
            record,
        }
    }

    fn enter(&mut self, node: &SyntaxNode, rule: Rule) -> Step {
        if let Some(r) = self.record.as_mut() {
            r.push((node.kind(), rule));
        }
        let range = Some(node.text_range());
        match rule {
            Rule::Structure => {}
            Rule::Statement => self.statement(node),
            Rule::Procedural => {
                let in_body = node
                    .ancestors()
                    .skip(1)
                    .any(|a| BODY_HOLDERS.contains(&a.kind()));
                if !in_body {
                    self.acc.doubt(ReasonCode::ProceduralCode, range);
                }
            }
            Rule::Call => self.call(node),
            Rule::Lock => self
                .acc
                .add(EffectSet::LOCK_ROW, ReasonCode::LockingClause, range),
            Rule::IntoTable => {
                self.acc.add(
                    EffectSet::DDL | EffectSet::WRITE_DATA,
                    ReasonCode::SchemaChange,
                    range,
                );
            }
            Rule::IntoFile => self
                .acc
                .add(EffectSet::EXTERNAL_IO, ReasonCode::ExternalFile, range),
            Rule::IntoVars => {
                self.acc
                    .add(EffectSet::SESSION_STATE, ReasonCode::SessionState, range)
            }
            Rule::Operators => {
                // `SET @a := 1` is the `SET` grammar's (its targets carry the reasons).
                let assigns = node
                    .children()
                    .any(|c| c.kind() == SyntaxKind::BIN_OP && c.text() == ":=");
                if assigns && self.top != OwnKind::Set {
                    self.acc
                        .add(EffectSet::SESSION_STATE, ReasonCode::SessionState, range);
                }
            }
            Rule::Sequence => self
                .acc
                .add(EffectSet::SEQUENCE, ReasonCode::SequenceAdvance, range),
            Rule::ColumnRef => {
                if matches!(self.ctx.dialect.id, DialectId::MySql | DialectId::MariaDb)
                    && advances_a_sequence(node)
                {
                    self.acc
                        .add(EffectSet::SEQUENCE, ReasonCode::SequenceAdvance, range);
                }
            }
            Rule::AlterTableCmd => self.alter_table_cmd(node),
            Rule::Password => self
                .acc
                .add(EffectSet::PRIVILEGE, ReasonCode::PrivilegeGrant, range),
            Rule::SetScope => {
                let words = head_words(node, 1);
                let scoped = words.first().is_some_and(|w| {
                    ["GLOBAL", "PERSIST", "PERSIST_ONLY"]
                        .iter()
                        .any(|s| w.eq_ignore_ascii_case(s))
                });
                let at_global = node.descendants().any(|n| {
                    n.kind() == SyntaxKind::VAR_EXPR && server_scoped_var(&n.text().to_string())
                });
                if scoped || at_global {
                    self.acc
                        .add(EffectSet::ADMIN, ReasonCode::AdminControl, range);
                }
            }
            Rule::Unknown => self.acc.doubt(ReasonCode::EffectsUnknown, range),
        }
        Step::Children
    }

    /// A function call: SAFE-03 on its name, unless it is the routine a `CALL` names (the
    /// statement reads that one as a procedure).
    fn call(&mut self, node: &SyntaxNode) {
        if node
            .parent()
            .is_some_and(|p| p.kind() == SyntaxKind::CALL_STMT)
        {
            return;
        }
        let d = self.ctx.dialect.id;
        let Some(name_node) = node
            .children()
            .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
        else {
            self.acc
                .doubt(ReasonCode::FnUnknown, Some(node.text_range()));
            return;
        };
        let range = Some(name_node.text_range());
        let Some(name) = qualified_of(&name_node, d) else {
            // A computed name: nothing is known.
            self.acc.doubt(ReasonCode::FnUnknown, range);
            return;
        };
        let arity = node
            .children()
            .find(|c| c.kind() == SyntaxKind::ARG_LIST)
            .map(|a| a.children().filter(|c| c.kind() == SyntaxKind::ARG).count())
            .and_then(|n| u16::try_from(n).ok());
        prescan::assess_call(&name, range, arity, self.ctx, false, self.acc);
        // MariaDB's sequence functions are plain calls (T15 carry): they advance or read a
        // sequence whatever the catalog says.
        if matches!(d, DialectId::MySql | DialectId::MariaDb)
            && let Some(last) = name.parts.last()
            && ["NEXTVAL", "SETVAL", "LASTVAL"]
                .iter()
                .any(|f| last.text.eq_ignore_ascii_case(f))
        {
            self.acc
                .add(EffectSet::SEQUENCE, ReasonCode::SequenceAdvance, range);
        }
    }

    /// A statement node: base effects of its kind and what the tree shows beyond the kind.
    fn statement(&mut self, node: &SyntaxNode) {
        let range = Some(node.text_range());
        let top = node
            .parent()
            .is_none_or(|p| p.kind() == SyntaxKind::SOURCE_FILE);
        let nested_in = self.open.last().map(SyntaxNode::kind);
        self.open.push(node.clone());
        // A compound block inside a routine, trigger or event is that program's body: its
        // statements are nodes of their own (read below); at the top it is opaque procedural
        // code (its row).
        if !top && node.kind() == SyntaxKind::COMPOUND_STMT {
            return;
        }
        let kinds: Vec<OwnKind> = if top {
            vec![self.top]
        } else {
            OwnKind::ALL
                .iter()
                .copied()
                .filter(|k| *k != OwnKind::Unknown && k.node_kind() == node.kind())
                .collect()
        };
        let mut effects = EffectSet::empty();
        let mut flags = RiskFlags::empty();
        let mut reasons: Vec<ReasonCode> = Vec::new();
        let mut report_kind = None;
        for k in &kinds {
            match row_of(self.table, *k) {
                Some(row) => {
                    effects |= row.effects;
                    flags |= row.flags;
                    reasons.extend(row.reasons.iter().copied());
                    report_kind = report_kind.or(Some(row.kind));
                }
                None => {
                    effects |= EffectSet::UNKNOWN;
                    reasons.push(ReasonCode::EffectsUnknown);
                }
            }
        }
        if kinds.is_empty() {
            effects |= EffectSet::UNKNOWN;
            reasons.push(ReasonCode::EffectsUnknown);
        }
        match node.kind() {
            SyntaxKind::CREATE_TABLE_STMT => {
                let temporary = has_word(node, &["TEMPORARY", "TEMP"]);
                let query = node
                    .children()
                    .any(|c| c.kind() == SyntaxKind::CREATE_TABLE_AS);
                if temporary {
                    effects = EffectSet::DDL_TEMP | EffectSet::WRITE_TEMP;
                }
                if query {
                    effects |= if temporary {
                        EffectSet::WRITE_TEMP
                    } else {
                        EffectSet::WRITE_DATA
                    };
                }
            }
            SyntaxKind::DROP_STMT => {
                let account = node
                    .children()
                    .filter(|c| c.kind() == SyntaxKind::OBJECT_KIND)
                    .any(|c| has_word(&c, &["USER", "ROLE"]));
                if account {
                    effects |= EffectSet::PRIVILEGE;
                }
            }
            SyntaxKind::ALTER_STMT | SyntaxKind::RENAME_STMT => {
                let words = head_words(node, 2);
                let account = words.get(1).is_some_and(|w| {
                    w.eq_ignore_ascii_case("USER") || w.eq_ignore_ascii_case("ROLE")
                });
                if account {
                    effects |= EffectSet::PRIVILEGE;
                    reasons.push(ReasonCode::PrivilegeGrant);
                    report_kind = Some(StmtKind::Grant);
                }
            }
            SyntaxKind::EXPLAIN_STMT => {
                if explain_analyze(node) {
                    flags |= RiskFlags::EXPLAIN_ANALYZE;
                    reasons.push(ReasonCode::ExplainAnalyze);
                    if matches!(report_kind, Some(StmtKind::Explain { .. })) {
                        report_kind = Some(StmtKind::Explain { analyze: true });
                    }
                }
            }
            SyntaxKind::VACUUM_STMT => {
                if has_word(node, &["INTO"]) {
                    effects |= EffectSet::EXTERNAL_IO;
                    reasons.push(ReasonCode::ExternalFile);
                }
            }
            SyntaxKind::PRAGMA_STMT => {
                let (read, name) = pragma_reads(node, self.ctx.dialect.id);
                effects.remove(EffectSet::READ);
                if read {
                    effects |= EffectSet::READ;
                } else {
                    effects |= EffectSet::ADMIN;
                    self.acc
                        .reason(ReasonCode::AdminControl, range, name.map(Into::into));
                }
            }
            // ## m5-t26 (T16c hostile review): MySQL's/MariaDB's loadable function, `CREATE
            // [OR REPLACE] [AGGREGATE] FUNCTION f RETURNS … SONAME 'lib'`, loads a shared
            // library into the server (as `INSTALL PLUGIN` does): process execution, whatever
            // else the statement is.
            SyntaxKind::CREATE_FUNCTION_STMT if has_word(node, &["SONAME"]) => {
                effects |= EffectSet::PROCESS_EXEC;
                reasons.push(ReasonCode::ProcessExec);
            }
            SyntaxKind::CALL_STMT => self.procedure(node),
            SyntaxKind::ADMIN_STMT => {
                let words = head_words(node, 1);
                if words.first().is_some_and(|w| {
                    w.eq_ignore_ascii_case("INSTALL") || w.eq_ignore_ascii_case("UNINSTALL")
                }) {
                    effects |= EffectSet::PROCESS_EXEC;
                    reasons.push(ReasonCode::ProcessExec);
                }
            }
            _ => {}
        }
        // A data change nested in a query (a data-modifying CTE body) under a top `SELECT`.
        let dml = matches!(
            node.kind(),
            SyntaxKind::INSERT_STMT
                | SyntaxKind::UPDATE_STMT
                | SyntaxKind::DELETE_STMT
                | SyntaxKind::MERGE_STMT
        );
        if !top && dml && nested_in.is_some() && self.top == OwnKind::Select {
            self.acc.reason(ReasonCode::DataModifyingCte, range, None);
        }
        self.acc.effects |= effects;
        self.acc.flags |= flags;
        for code in reasons {
            if effects.contains(EffectSet::UNKNOWN) {
                self.acc.doubt(code, range);
            } else {
                self.acc.reason(code, range, None);
            }
        }
        if top {
            self.kind = report_kind;
        }
    }

    // ## m5-t26 (T16c hostile review)
    /// An `ALTER TABLE` subcommand (`Rule::AlterTableCmd`), read by its first words: the
    /// partition and tablespace forms that destroy data are destructive (`Truncate`, `Drop`) on
    /// the altered table; `EXCHANGE PARTITION p WITH TABLE u` writes `u` (a data write, `u` among
    /// the touched writes) and is destructive for `u` (its rows are replaced).
    fn alter_table_cmd(&mut self, node: &SyntaxNode) {
        use crate::destructive::DestructiveKind as D;
        use crate::report::{ObjectKind, ObjectRef};
        let d = self.ctx.dialect.id;
        if !matches!(d, DialectId::MySql | DialectId::MariaDb) {
            return;
        }
        let range = node.text_range();
        let words = head_words(node, 2);
        let is = |i: usize, w: &str| words.get(i).is_some_and(|x| x.eq_ignore_ascii_case(w));
        let table = |n: &SyntaxNode| {
            n.children()
                .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                .and_then(|q| qualified_of(&q, d))
                .map(|name| ObjectRef {
                    name,
                    kind: ObjectKind::Table,
                })
        };
        let altered = node
            .ancestors()
            .find(|a| a.kind() == SyntaxKind::ALTER_TABLE_STMT)
            .and_then(|a| table(&a));
        let kind = if is(0, "TRUNCATE") && is(1, "PARTITION") {
            D::Truncate
        } else if is(0, "DROP") && is(1, "PARTITION") {
            D::Drop { cascade: false }
        } else if is(0, "DISCARD") && has_word(node, &["TABLESPACE"]) {
            D::Truncate
        } else if is(0, "EXCHANGE") && is(1, "PARTITION") {
            let other = table(node);
            if let Some(o) = &other {
                self.acc.touched.writes.push(o.clone());
            }
            if let Some(t) = &altered {
                self.acc.touched.writes.push(t.clone());
            }
            self.acc
                .add(EffectSet::WRITE_DATA, ReasonCode::WriteData, Some(range));
            self.acc.destructive.push(DestructiveReason {
                kind: D::Truncate,
                range,
                target: other,
            });
            return;
        } else if is(0, "IMPORT") && has_word(node, &["TABLESPACE"]) {
            // ## m5-t26 (fix round 3): MySQL reads the table's data back from a file the server
            // holds: external I/O and a write of `t`.
            if let Some(t) = &altered {
                self.acc.touched.writes.push(t.clone());
            }
            self.acc.add(
                EffectSet::EXTERNAL_IO,
                ReasonCode::ExternalFile,
                Some(range),
            );
            self.acc
                .add(EffectSet::WRITE_DATA, ReasonCode::WriteData, Some(range));
            return;
        } else if is(0, "CONVERT") && is(1, "TABLE") {
            // ## m5-t26 (fix round 3): MariaDB `CONVERT TABLE u TO PARTITION p …` moves `u`
            // into `t` and drops the table `u`.
            let other = table(node);
            if let Some(o) = &other {
                self.acc.touched.writes.push(o.clone());
            }
            if let Some(t) = &altered {
                self.acc.touched.writes.push(t.clone());
            }
            self.acc
                .add(EffectSet::WRITE_DATA, ReasonCode::WriteData, Some(range));
            self.acc.destructive.push(DestructiveReason {
                kind: D::Drop { cascade: false },
                range,
                target: other,
            });
            return;
        } else if is(0, "CONVERT") && is(1, "PARTITION") {
            // ## m5-t26 (fix round 3): MariaDB `CONVERT PARTITION p TO TABLE u` moves the
            // partition's rows out of `t` into a new table `u`: a write of both.
            for o in [table(node), altered.clone()].into_iter().flatten() {
                self.acc.touched.writes.push(o);
            }
            self.acc
                .add(EffectSet::WRITE_DATA, ReasonCode::WriteData, Some(range));
            return;
        } else {
            return;
        };
        self.acc.destructive.push(DestructiveReason {
            kind,
            range,
            target: altered,
        });
    }

    /// The routine a `CALL` runs: never a builtin function (its denial from the deny list),
    /// its body always unknown (the interim walk's reading).
    fn procedure(&mut self, node: &SyntaxNode) {
        let d = self.ctx.dialect.id;
        let range = Some(node.text_range());
        let name_node = node
            .children()
            .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
            .or_else(|| {
                node.children()
                    .find(|c| c.kind() == SyntaxKind::CALL_EXPR)
                    .and_then(|c| {
                        c.children()
                            .find(|n| n.kind() == SyntaxKind::QUALIFIED_NAME)
                    })
            });
        match name_node.and_then(|n| qualified_of(&n, d)) {
            Some(q) => {
                prescan::assess_call(&q, range, None, self.ctx, true, self.acc);
                self.acc.doubt(ReasonCode::FnUnknown, range);
                if let Some(r) = self.acc.reasons.last_mut() {
                    r.arg = Some(prescan::shown(&q));
                }
            }
            None => self.acc.doubt(ReasonCode::FnUnknown, range),
        }
    }
}

// ## m5-t26
/// Whether a `COLUMN_REF` is a qualified name whose last part is `nextval` (any case; a quoted
/// part with its quotes removed): MariaDB's `seq.nextval` pseudo-column (the pre-scan's rule, on
/// the tree).
fn advances_a_sequence(node: &SyntaxNode) -> bool {
    let parts: Vec<SyntaxNode> = node
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::NAME_REF)
        .collect();
    parts.len() >= 2
        && parts.last().is_some_and(|last| {
            last.descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .filter(|t| !t.kind().is_trivia())
                .any(|t| {
                    t.text()
                        .trim_matches(['`', '"', '[', ']'])
                        .eq_ignore_ascii_case("NEXTVAL")
                })
        })
}

/// Whether a system variable reference names the server's scope (`@@global.x`, `@@persist.x`).
fn server_scoped_var(text: &str) -> bool {
    let t = text.trim_start();
    ["@@global.", "@@persist.", "@@persist_only."]
        .iter()
        .any(|p| {
            t.get(..p.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(p))
        })
}

/// Whether an `EXPLAIN` runs its statement: an `ANALYZE`/`ANALYSE` flag, or an option of that
/// name whatever its value (fail closed: the value is not read).
fn explain_analyze(node: &SyntaxNode) -> bool {
    node.children()
        .filter(|c| c.kind() == SyntaxKind::EXPLAIN_OPTIONS)
        .flat_map(|o| o.descendants())
        .any(|n| match n.kind() {
            SyntaxKind::EXPLAIN_FLAG => has_word(&n, &["ANALYZE", "ANALYSE"]),
            SyntaxKind::EXPLAIN_OPTION => head_words(&n, 1).first().is_some_and(|w| {
                let w = w.trim_matches(['"', '`']);
                w.eq_ignore_ascii_case("ANALYZE") || w.eq_ignore_ascii_case("ANALYSE")
            }),
            _ => false,
        })
}

/// Whether a SQLite `PRAGMA` reads (the pre-scan's rule, on the tree): a `sqlite_read_pragmas()`
/// name without an argument, or an introspection pragma with one name argument in the call
/// form; any assignment or other pragma acts. The pragma's name for the reason.
fn pragma_reads(node: &SyntaxNode, d: DialectId) -> (bool, Option<String>) {
    let name = node
        .children()
        .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
        .and_then(|n| qualified_of(&n, d))
        .and_then(|q| q.parts.last().map(|p| p.text.to_string()));
    let Some(name) = name else {
        return (false, None);
    };
    let assign = node
        .children()
        .find(|c| c.kind() == SyntaxKind::PRAGMA_ASSIGN);
    let read = match assign {
        None => crate::pragmas::pragma_read_without_arg(&name),
        Some(a) => {
            let call_form = a
                .children_with_tokens()
                .filter_map(|e| e.into_token())
                .any(|t| t.kind() == SyntaxKind::L_PAREN);
            let name_arg = a
                .children()
                .find(|c| c.kind() == SyntaxKind::PRAGMA_VALUE)
                .is_some_and(|v| {
                    v.children_with_tokens()
                        .filter_map(|e| e.into_token())
                        .filter(|t| !t.kind().is_trivia())
                        .all(|t| {
                            matches!(
                                t.kind(),
                                SyntaxKind::IDENT | SyntaxKind::QUOTED_IDENT | SyntaxKind::STRING
                            )
                        })
                });
            call_form && name_arg && crate::pragmas::pragma_read_with_name_arg(&name)
        }
    };
    (read, Some(name))
}

/// One `VisitExhaustive` method per node kind, each entering the node with its [`Rule`].
macro_rules! own_walk_rules {
    ($($method:ident($ty:ident) => $rule:ident;)*) => {
        impl VisitExhaustive for OwnWalk<'_, '_> {
            fn leave(&mut self, node: &SyntaxNode) {
                if self.open.last() == Some(node) {
                    self.open.pop();
                }
            }

            fn visit_error(&mut self, node: &SyntaxNode) -> Step {
                if let Some(r) = self.record.as_mut() {
                    r.push((node.kind(), Rule::Unknown));
                }
                self.acc.doubt(ReasonCode::ParseError, Some(node.text_range()));
                Step::Children
            }

            $(
                fn $method(&mut self, node: &ast::$ty) -> Step {
                    self.enter(node.syntax(), Rule::$rule)
                }
            )*
        }
    };
}

own_walk_rules! {
    visit_source_file(SourceFile) => Structure;
    visit_unknown_stmt(UnknownStmt) => Unknown;
    visit_name(Name) => Structure;
    visit_name_ref(NameRef) => Structure;
    visit_qualified_name(QualifiedName) => Structure;
    visit_alias(Alias) => Structure;
    visit_column_alias_list(ColumnAliasList) => Structure;
    visit_column_list(ColumnList) => Structure;
    visit_select_stmt(SelectStmt) => Statement;
    visit_paren_query(ParenQuery) => Structure;
    visit_set_operation(SetOperation) => Structure;
    visit_select_core(SelectCore) => Structure;
    visit_select_modifiers(SelectModifiers) => Structure;
    visit_distinct_clause(DistinctClause) => Structure;
    visit_distinct_on(DistinctOn) => Structure;
    visit_target_list(TargetList) => Structure;
    visit_target(Target) => Structure;
    visit_star(Star) => Structure;
    visit_into_clause(IntoClause) => Structure;
    visit_into_table(IntoTable) => IntoTable;
    visit_into_outfile(IntoOutfile) => IntoFile;
    visit_into_dumpfile(IntoDumpfile) => IntoFile;
    visit_into_vars(IntoVars) => IntoVars;
    visit_character_set_clause(CharacterSetClause) => Structure;
    visit_export_options(ExportOptions) => Structure;
    visit_export_option(ExportOption) => Structure;
    visit_from_clause(FromClause) => Structure;
    visit_paren_from_item(ParenFromItem) => Structure;
    visit_table_ref(TableRef) => Structure;
    visit_partition_list(PartitionList) => Structure;
    visit_system_time_clause(SystemTimeClause) => Structure;
    visit_index_hint(IndexHint) => Structure;
    visit_indexed_by(IndexedBy) => Structure;
    visit_table_sample(TableSample) => Structure;
    visit_subquery_ref(SubqueryRef) => Structure;
    visit_function_ref(FunctionRef) => Structure;
    visit_join_expr(JoinExpr) => Structure;
    visit_join_type(JoinType) => Structure;
    visit_on_constraint(OnConstraint) => Structure;
    visit_using_constraint(UsingConstraint) => Structure;
    visit_where_clause(WhereClause) => Structure;
    visit_where_current_of(WhereCurrentOf) => Structure;
    visit_group_by_clause(GroupByClause) => Structure;
    visit_grouping_sets(GroupingSets) => Structure;
    visit_empty_grouping_set(EmptyGroupingSet) => Structure;
    visit_having_clause(HavingClause) => Structure;
    visit_window_clause(WindowClause) => Structure;
    visit_named_window(NamedWindow) => Structure;
    visit_window_spec(WindowSpec) => Structure;
    visit_partition_by_clause(PartitionByClause) => Structure;
    visit_frame_clause(FrameClause) => Structure;
    visit_frame_bound(FrameBound) => Structure;
    visit_frame_exclusion(FrameExclusion) => Structure;
    visit_order_by_clause(OrderByClause) => Structure;
    visit_sort_item(SortItem) => Structure;
    visit_limit_clause(LimitClause) => Structure;
    visit_offset_clause(OffsetClause) => Structure;
    visit_fetch_clause(FetchClause) => Structure;
    visit_locking_clause(LockingClause) => Lock;
    visit_lock_strength(LockStrength) => Structure;
    visit_with_clause(WithClause) => Structure;
    visit_common_table_expr(CommonTableExpr) => Structure;
    visit_materialized(Materialized) => Structure;
    visit_search_clause(SearchClause) => Structure;
    visit_cycle_clause(CycleClause) => Structure;
    visit_values_stmt(ValuesStmt) => Statement;
    visit_values_row(ValuesRow) => Structure;
    visit_table_stmt(TableStmt) => Statement;
    visit_insert_stmt(InsertStmt) => Statement;
    visit_insert_priority(InsertPriority) => Structure;
    visit_conflict_resolution(ConflictResolution) => Structure;
    visit_overriding_clause(OverridingClause) => Structure;
    visit_default_values(DefaultValues) => Structure;
    visit_insert_set_list(InsertSetList) => Structure;
    visit_row_alias(RowAlias) => Structure;
    visit_on_conflict_clause(OnConflictClause) => Structure;
    visit_conflict_target(ConflictTarget) => Structure;
    visit_conflict_action(ConflictAction) => Structure;
    visit_on_duplicate_key_clause(OnDuplicateKeyClause) => Structure;
    visit_set_item(SetItem) => Structure;
    visit_returning_clause(ReturningClause) => Structure;
    visit_returning_with(ReturningWith) => Structure;
    visit_update_stmt(UpdateStmt) => Statement;
    visit_delete_stmt(DeleteStmt) => Statement;
    visit_delete_targets(DeleteTargets) => Structure;
    visit_delete_using(DeleteUsing) => Structure;
    visit_merge_stmt(MergeStmt) => Statement;
    visit_merge_when(MergeWhen) => Structure;
    visit_merge_action(MergeAction) => Structure;
    visit_missing_expr(MissingExpr) => Unknown;
    visit_literal(Literal) => Structure;
    visit_introducer(Introducer) => Structure;
    visit_column_ref(ColumnRef) => ColumnRef;
    visit_param_expr(ParamExpr) => Structure;
    visit_var_expr(VarExpr) => Structure;
    visit_bin_expr(BinExpr) => Operators;
    visit_bin_op(BinOp) => Structure;
    visit_operator_name(OperatorName) => Structure;
    visit_prefix_expr(PrefixExpr) => Structure;
    visit_postfix_expr(PostfixExpr) => Structure;
    visit_paren_expr(ParenExpr) => Structure;
    visit_row_expr(RowExpr) => Structure;
    visit_call_expr(CallExpr) => Call;
    visit_arg_list(ArgList) => Structure;
    visit_arg(Arg) => Structure;
    visit_separator_clause(SeparatorClause) => Structure;
    visit_within_group_clause(WithinGroupClause) => Structure;
    visit_filter_clause(FilterClause) => Structure;
    visit_over_clause(OverClause) => Structure;
    visit_special_form_call(SpecialFormCall) => Structure;
    visit_special_form_arg(SpecialFormArg) => Structure;
    visit_cast_expr(CastExpr) => Structure;
    visit_case_expr(CaseExpr) => Structure;
    visit_case_when(CaseWhen) => Structure;
    visit_case_else(CaseElse) => Structure;
    visit_exists_expr(ExistsExpr) => Structure;
    visit_subquery_expr(SubqueryExpr) => Structure;
    visit_in_expr(InExpr) => Structure;
    visit_between_expr(BetweenExpr) => Structure;
    visit_like_expr(LikeExpr) => Structure;
    visit_is_expr(IsExpr) => Structure;
    visit_quantified_expr(QuantifiedExpr) => Structure;
    visit_array_expr(ArrayExpr) => Structure;
    visit_index_expr(IndexExpr) => Structure;
    visit_field_expr(FieldExpr) => Structure;
    visit_collate_expr(CollateExpr) => Structure;
    visit_at_time_zone_expr(AtTimeZoneExpr) => Structure;
    visit_interval_expr(IntervalExpr) => Structure;
    visit_interval_unit(IntervalUnit) => Structure;
    visit_typed_literal(TypedLiteral) => Structure;
    visit_default_expr(DefaultExpr) => Structure;
    visit_next_value_expr(NextValueExpr) => Sequence;
    visit_type_ref(TypeRef) => Structure;
    visit_type_modifiers(TypeModifiers) => Structure;
    visit_array_bounds(ArrayBounds) => Structure;
    visit_create_table_stmt(CreateTableStmt) => Statement;
    visit_or_replace(OrReplace) => Structure;
    visit_if_not_exists(IfNotExists) => Structure;
    visit_if_exists(IfExists) => Structure;
    visit_partition_of(PartitionOf) => Structure;
    visit_partition_bound(PartitionBound) => Structure;
    visit_table_element_list(TableElementList) => Structure;
    visit_like_table(LikeTable) => Structure;
    visit_like_option(LikeOption) => Structure;
    visit_inherits_clause(InheritsClause) => Structure;
    visit_table_options(TableOptions) => Structure;
    visit_table_option(TableOption) => Structure;
    visit_on_commit_clause(OnCommitClause) => Structure;
    visit_tablespace_clause(TablespaceClause) => Structure;
    visit_create_table_as(CreateTableAs) => Structure;
    visit_column_def(ColumnDef) => Structure;
    visit_column_constraint(ColumnConstraint) => Structure;
    visit_not_null_constraint(NotNullConstraint) => Structure;
    visit_null_constraint(NullConstraint) => Structure;
    visit_default_constraint(DefaultConstraint) => Structure;
    visit_primary_key_constraint(PrimaryKeyConstraint) => Structure;
    visit_unique_constraint(UniqueConstraint) => Structure;
    visit_check_constraint(CheckConstraint) => Structure;
    visit_references_constraint(ReferencesConstraint) => Structure;
    visit_generated_constraint(GeneratedConstraint) => Structure;
    visit_identity_options(IdentityOptions) => Structure;
    visit_auto_increment(AutoIncrement) => Structure;
    visit_on_update_constraint(OnUpdateConstraint) => Structure;
    visit_collate_constraint(CollateConstraint) => Structure;
    visit_comment_constraint(CommentConstraint) => Structure;
    visit_visibility_constraint(VisibilityConstraint) => Structure;
    visit_sqlite_conflict_clause(SqliteConflictClause) => Structure;
    visit_table_constraint(TableConstraint) => Structure;
    visit_table_primary_key(TablePrimaryKey) => Structure;
    visit_table_unique(TableUnique) => Structure;
    visit_table_check(TableCheck) => Structure;
    visit_table_foreign_key(TableForeignKey) => Structure;
    visit_table_index(TableIndex) => Structure;
    visit_table_exclude(TableExclude) => Structure;
    visit_foreign_key_clause(ForeignKeyClause) => Structure;
    visit_referential_action(ReferentialAction) => Structure;
    visit_deferrable(Deferrable) => Structure;
    visit_index_column_list(IndexColumnList) => Structure;
    visit_index_column(IndexColumn) => Structure;
    visit_index_parameters(IndexParameters) => Structure;
    visit_include_clause(IncludeClause) => Structure;
    visit_create_view_stmt(CreateViewStmt) => Statement;
    visit_view_algorithm(ViewAlgorithm) => Structure;
    visit_definer_clause(DefinerClause) => Structure;
    visit_sql_security(SqlSecurity) => Structure;
    visit_check_option(CheckOption) => Structure;
    visit_create_index_stmt(CreateIndexStmt) => Statement;
    visit_index_option(IndexOption) => Structure;
    visit_create_schema_stmt(CreateSchemaStmt) => Statement;
    visit_create_function_stmt(CreateFunctionStmt) => Statement;
    visit_create_procedure_stmt(CreateProcedureStmt) => Statement;
    visit_param_list(ParamList) => Structure;
    visit_param(Param) => Structure;
    visit_param_default(ParamDefault) => Structure;
    visit_returns_clause(ReturnsClause) => Structure;
    visit_routine_option(RoutineOption) => Structure;
    visit_routine_body(RoutineBody) => Structure;
    visit_create_trigger_stmt(CreateTriggerStmt) => Statement;
    visit_trigger_timing(TriggerTiming) => Structure;
    visit_trigger_event(TriggerEvent) => Structure;
    visit_referencing_clause(ReferencingClause) => Structure;
    visit_trigger_order(TriggerOrder) => Structure;
    visit_trigger_action(TriggerAction) => Structure;
    visit_trigger_body(TriggerBody) => Structure;
    visit_alter_table_stmt(AlterTableStmt) => Statement;
    visit_add_column(AddColumn) => Structure;
    visit_drop_column(DropColumn) => Structure;
    visit_alter_column(AlterColumn) => Structure;
    visit_alter_column_action(AlterColumnAction) => Structure;
    visit_modify_column(ModifyColumn) => Structure;
    visit_change_column(ChangeColumn) => Structure;
    visit_column_position(ColumnPosition) => Structure;
    visit_add_constraint(AddConstraint) => Structure;
    visit_drop_constraint(DropConstraint) => Structure;
    visit_rename_table(RenameTable) => Structure;
    visit_rename_column(RenameColumn) => Structure;
    visit_set_schema(SetSchema) => Structure;
    visit_owner_to(OwnerTo) => Structure;
    visit_unknown_alter_action(UnknownAlterAction) => Unknown;
    // ## m5-t14c (ADR 0010 `m5-t14c`): PostgreSQL's DDL nodes are structure (their statement's
    // kind carries the effect; every expression and query in them is a child the walk reads);
    // the SQL/JSON and XML function call has no qualified name the deny lists could judge: `Call`
    // (an unknown function, a doubt: fail closed until Task 26 reads them).
    visit_of_type(OfType) => Structure;
    visit_constraint_attribute(ConstraintAttribute) => Structure;
    visit_table_not_null(TableNotNull) => Structure;
    visit_exclude_elem(ExcludeElem) => Structure;
    // ## m5-t26 (T16c hostile review): the partition and tablespace subcommands.
    visit_alter_table_cmd(AlterTableCmd) => AlterTableCmd;
    visit_alter_column_cmd(AlterColumnCmd) => Structure;
    visit_identity_alter_option(IdentityAlterOption) => Structure;
    visit_generic_options(GenericOptions) => Structure;
    visit_rel_options(RelOptions) => Structure;
    visit_object_signature(ObjectSignature) => Structure;
    visit_pg_func_call(PgFuncCall) => Call;
    visit_json_format(JsonFormat) => Structure;
    visit_json_returning(JsonReturning) => Structure;
    visit_json_key_value(JsonKeyValue) => Structure;
    visit_json_behavior(JsonBehavior) => Structure;
    visit_json_argument(JsonArgument) => Structure;
    visit_xml_attribute_list(XmlAttributeList) => Structure;
    visit_xml_attribute(XmlAttribute) => Structure;
    // ## m5-t16b: MySQL/MariaDB `JSON_TABLE(doc, 'path' COLUMNS (…)) AS jt` reads these
    // nodes too, and no table of its own: what it reads is its document, an expression whose
    // calls, subqueries and `:=` the walk enters (each with its own rule:
    // `JSON_TABLE(GET_LOCK('a', 1), …)` is `Call`'s). Its paths and `DEFAULT` values are
    // string literals whenever Strict accepts.
    visit_json_table(JsonTable) => Structure;
    visit_json_table_columns(JsonTableColumns) => Structure;
    visit_json_table_column(JsonTableColumn) => Structure;
    visit_xml_table(XmlTable) => Structure;
    visit_xml_namespaces(XmlNamespaces) => Structure;
    visit_xml_namespace(XmlNamespace) => Structure;
    visit_xml_table_column(XmlTableColumn) => Structure;
    visit_overlaps_expr(OverlapsExpr) => Structure;
    visit_column_target(ColumnTarget) => Structure;
    visit_rows_from(RowsFrom) => Structure;
    visit_rows_from_item(RowsFromItem) => Structure;
    visit_drop_stmt(DropStmt) => Statement;
    visit_object_kind(ObjectKind) => Structure;
    visit_drop_target(DropTarget) => Structure;
    visit_truncate_stmt(TruncateStmt) => Statement;
    visit_begin_stmt(BeginStmt) => Statement;
    visit_transaction_mode(TransactionMode) => Structure;
    visit_commit_stmt(CommitStmt) => Statement;
    visit_rollback_stmt(RollbackStmt) => Statement;
    visit_savepoint_stmt(SavepointStmt) => Statement;
    visit_release_stmt(ReleaseStmt) => Statement;
    visit_set_stmt(SetStmt) => Statement;
    visit_set_assignment(SetAssignment) => SetScope;
    visit_set_value(SetValue) => Structure;
    visit_show_stmt(ShowStmt) => Statement;
    // ## m5-t16b: the `COUNT(*)` of `SHOW COUNT(*) WARNINGS | ERRORS` (the statement reads two
    // session counters: the `Show` row's `READ`).
    visit_show_count(ShowCount) => Structure;
    visit_explain_stmt(ExplainStmt) => Statement;
    visit_explain_options(ExplainOptions) => Structure;
    visit_explain_flag(ExplainFlag) => Structure;
    visit_explain_option(ExplainOption) => Structure;
    visit_grant_stmt(GrantStmt) => Statement;
    visit_revoke_stmt(RevokeStmt) => Statement;
    visit_privilege_list(PrivilegeList) => Structure;
    visit_privilege(Privilege) => Structure;
    visit_grantee(Grantee) => Structure;
    visit_create_sequence_stmt(CreateSequenceStmt) => Statement;
    visit_alter_sequence_stmt(AlterSequenceStmt) => Statement;
    visit_create_type_stmt(CreateTypeStmt) => Statement;
    visit_create_domain_stmt(CreateDomainStmt) => Statement;
    visit_create_extension_stmt(CreateExtensionStmt) => Statement;
    visit_create_policy_stmt(CreatePolicyStmt) => Statement;
    visit_create_event_stmt(CreateEventStmt) => Statement;
    visit_create_virtual_table_stmt(CreateVirtualTableStmt) => Statement;
    visit_create_user_stmt(CreateUserStmt) => Statement;
    visit_create_role_stmt(CreateRoleStmt) => Statement;
    visit_alter_stmt(AlterStmt) => Statement;
    visit_rename_stmt(RenameStmt) => Statement;
    visit_comment_stmt(CommentStmt) => Statement;
    visit_reset_stmt(ResetStmt) => Statement;
    visit_use_stmt(UseStmt) => Statement;
    visit_xa_stmt(XaStmt) => Statement;
    visit_copy_stmt(CopyStmt) => Statement;
    visit_load_data_stmt(LoadDataStmt) => Statement;
    visit_call_stmt(CallStmt) => Statement;
    visit_do_stmt(DoStmt) => Statement;
    visit_lock_stmt(LockStmt) => Statement;
    visit_unlock_stmt(UnlockStmt) => Statement;
    visit_vacuum_stmt(VacuumStmt) => Statement;
    visit_analyze_stmt(AnalyzeStmt) => Statement;
    visit_reindex_stmt(ReindexStmt) => Statement;
    visit_pragma_stmt(PragmaStmt) => Statement;
    visit_attach_stmt(AttachStmt) => Statement;
    visit_detach_stmt(DetachStmt) => Statement;
    visit_prepare_stmt(PrepareStmt) => Statement;
    visit_execute_stmt(ExecuteStmt) => Statement;
    visit_deallocate_stmt(DeallocateStmt) => Statement;
    visit_declare_cursor_stmt(DeclareCursorStmt) => Statement;
    visit_fetch_stmt(FetchStmt) => Statement;
    visit_close_stmt(CloseStmt) => Statement;
    visit_listen_stmt(ListenStmt) => Statement;
    visit_unlisten_stmt(UnlistenStmt) => Statement;
    visit_notify_stmt(NotifyStmt) => Statement;
    visit_discard_stmt(DiscardStmt) => Statement;
    visit_refresh_matview_stmt(RefreshMatviewStmt) => Statement;
    // ## m5-t26 (R-M5-92): PG `DROP OWNED BY` (its row: `DropOwned`).
    visit_drop_owned_stmt(DropOwnedStmt) => Statement;
    visit_handler_stmt(HandlerStmt) => Statement;
    visit_admin_stmt(AdminStmt) => Statement;
    visit_compound_stmt(CompoundStmt) => Statement;
    visit_checkpoint_stmt(CheckpointStmt) => Statement;
    visit_expr_fragment(ExprFragment) => Unknown;
    visit_sort_list_fragment(SortListFragment) => Unknown;
    visit_match_expr(MatchExpr) => Structure;
    visit_dual_table(DualTable) => Structure;
    visit_search_modifier(SearchModifier) => Structure;
    visit_user_name(UserName) => Structure;
    visit_secret_value(SecretValue) => Structure;
    visit_auth_option(AuthOption) => Structure;
    visit_user_spec(UserSpec) => Structure;
    visit_user_option(UserOption) => Structure;
    visit_tls_option(TlsOption) => Structure;
    visit_resource_option(ResourceOption) => Structure;
    visit_set_password(SetPassword) => Password;
    visit_priv_level(PrivLevel) => Structure;
    visit_partition_options(PartitionOptions) => Structure;
    visit_show_from(ShowFrom) => Structure;
    visit_event_schedule(EventSchedule) => Structure;
    visit_event_option(EventOption) => Structure;
    visit_xa_id(XaId) => Structure;
    visit_load_ignore_rows(LoadIgnoreRows) => Structure;
    visit_load_column_list(LoadColumnList) => Structure;
    visit_load_set_list(LoadSetList) => Structure;
    visit_handler_read(HandlerRead) => Structure;
    visit_block_label(BlockLabel) => Procedural;
    visit_if_stmt(IfStmt) => Procedural;
    visit_else_if_branch(ElseIfBranch) => Procedural;
    visit_else_branch(ElseBranch) => Procedural;
    visit_case_stmt(CaseStmt) => Procedural;
    visit_case_stmt_when(CaseStmtWhen) => Procedural;
    visit_loop_stmt(LoopStmt) => Procedural;
    visit_while_stmt(WhileStmt) => Procedural;
    visit_repeat_stmt(RepeatStmt) => Procedural;
    visit_leave_stmt(LeaveStmt) => Procedural;
    visit_iterate_stmt(IterateStmt) => Procedural;
    visit_return_stmt(ReturnStmt) => Procedural;
    visit_declare_stmt(DeclareStmt) => Procedural;
    visit_declare_handler_stmt(DeclareHandlerStmt) => Procedural;
    visit_condition_value(ConditionValue) => Procedural;
    visit_open_stmt(OpenStmt) => Procedural;
    visit_fetch_cursor_stmt(FetchCursorStmt) => Procedural;
    visit_close_cursor_stmt(CloseCursorStmt) => Procedural;
    visit_signal_stmt(SignalStmt) => Procedural;
    visit_signal_item(SignalItem) => Procedural;
    visit_get_diagnostics_stmt(GetDiagnosticsStmt) => Procedural;
    visit_diagnostics_item(DiagnosticsItem) => Procedural;
    visit_rename_pair(RenamePair) => Structure;
    visit_lock_tables_item(LockTablesItem) => Structure;
    visit_sequence_option(SequenceOption) => Structure;
    visit_signed_number(SignedNumber) => Structure;
    visit_enum_value_list(EnumValueList) => Structure;
    visit_extension_option(ExtensionOption) => Structure;
    visit_policy_using(PolicyUsing) => Structure;
    visit_policy_check(PolicyCheck) => Structure;
    visit_copy_options(CopyOptions) => Structure;
    visit_copy_option(CopyOption) => Structure;
    visit_lock_mode(LockMode) => Structure;
    visit_fetch_direction(FetchDirection) => Structure;
    visit_partition_spec(PartitionSpec) => Structure;
    visit_partition_elem(PartitionElem) => Structure;
    visit_vacuum_target(VacuumTarget) => Structure;
    visit_pragma_assign(PragmaAssign) => Structure;
    visit_pragma_value(PragmaValue) => Structure;
    visit_module_arg_list(ModuleArgList) => Structure;
    visit_module_arg(ModuleArg) => Structure;
    visit_raise_expr(RaiseExpr) => Structure;
}

// ---------------------------------------------------------------------------------------------
// Test hooks

/// The own backend's hooks for `tests/{own_backend,own_coverage,second_opinion}.rs`
/// (re-exported, hidden, from the crate root as `own_backend_hooks`). They take and give this
/// crate's types and `sql_syntax`'s; no `sqlparser` type crosses them.
pub mod hooks {
    use sql_dialect::DialectCtx;
    use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
    use sql_syntax::SyntaxNode;
    use sql_syntax::visit::walk_exhaustive;

    use super::{OwnWalk, PgCheck, Rule, own_table};
    use crate::backend::prescan::Acc;
    use crate::classify::ClassifyCtx;
    use crate::effects::{EffectSet, RiskFlags};
    use crate::report::{SafetyReport, StmtKind, StmtReport};

    /// A stand-in for the own walk's answer on every view (the combiner's tests: "our visitor
    /// misses an effect", "our kind differs"). `None` keeps the walk's own value; `effects`
    /// replaces the walk's effects and drops its reasons.
    #[derive(Debug, Clone, Default)]
    pub struct OwnWalkStub {
        pub kind: Option<StmtKind>,
        pub effects: Option<EffectSet>,
        pub flags: Option<RiskFlags>,
        /// ## m5-t26: the second opinion stands aside (sqlparser parses the view, agrees on
        /// its tokens and kind, and reads nothing of its own): what our walk alone gives once
        /// sqlparser stops failing on a form (the T16c review's probes).
        pub second_silent: bool,
    }

    /// [`super::classify_own`] with the own walk's answer replaced by `stub`.
    pub fn classify_own_stubbed(sql: &str, ctx: &ClassifyCtx, stub: &OwnWalkStub) -> SafetyReport {
        super::classify_own_with(sql, ctx, Some(stub))
    }

    /// The node kinds the own walk entered for one statement `text` that Strict accepts, each
    /// with its rule's name (`None` when Strict refuses it). Run on a big stack.
    pub fn own_walk_record(text: &str, ctx: &ClassifyCtx) -> Option<Vec<(String, String)>> {
        let p = parse_statement(text, &ctx.dialect, ParseMode::Strict, Limits::STRICT);
        let top = validate_strict(&p, &ctx.dialect).ok()?;
        let table = own_table(ctx.dialect.id).ok()?;
        let root = SyntaxNode::new_root(p.green.clone());
        let mut acc = Acc::default();
        let mut record: Vec<(sql_syntax::SyntaxKind, Rule)> = Vec::new();
        let mut walk = OwnWalk::new(ctx, table, top, &mut acc, Some(&mut record));
        walk_exhaustive(&mut walk, &root);
        Some(
            record
                .into_iter()
                .map(|(k, r)| (format!("{k:?}"), format!("{r:?}")))
                .collect(),
        )
    }

    // ## m5-t26
    /// What our walk alone reads in one statement `text` that Strict accepts (no pre-scan, no
    /// second opinion): its effects and reason codes (`None` when Strict refuses it), on a
    /// classifier stack.
    pub fn own_walk_effects(
        text: &str,
        ctx: &ClassifyCtx,
    ) -> Option<(EffectSet, Vec<crate::reason::ReasonCode>)> {
        crate::classify::on_classifier_stack(
            || {
                let p = parse_statement(text, &ctx.dialect, ParseMode::Strict, Limits::STRICT);
                let top = validate_strict(&p, &ctx.dialect).ok()?;
                let table = own_table(ctx.dialect.id).ok()?;
                let root = SyntaxNode::new_root(p.green.clone());
                let mut acc = Acc::default();
                let mut walk = OwnWalk::new(ctx, table, top, &mut acc, None);
                walk_exhaustive(&mut walk, &root);
                Some((acc.effects, acc.reasons.iter().map(|r| r.code).collect()))
            },
            || None,
        )
    }

    /// The own kinds table's row for a `sql_syntax::StmtKind` on a dialect: this crate's kind
    /// and the base effects (`None`: no row, so the statement is `UNKNOWN`).
    pub fn own_kind_row(
        d: sql_dialect::DialectId,
        k: sql_syntax::StmtKind,
    ) -> Option<(StmtKind, EffectSet)> {
        let t = own_table(d).ok()?;
        super::row_of(t, k).map(|r| (r.kind, r.effects))
    }

    /// The PostgreSQL cross-check's answer (R-M5-6).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PgCrossCheck {
        Agree,
        ParserDisagreement { own: StmtKind, libpg: StmtKind },
        OwnParserGap,
    }

    /// [`super::pg_cross_check`] of one statement, on a big stack.
    pub fn pg_cross_check(text: &str, d: &DialectCtx, libpg: StmtKind) -> PgCrossCheck {
        let text = text.to_string();
        let d = *d;
        let check = crate::classify::on_classifier_stack(
            move || super::pg_cross_check(&text, &d, libpg),
            || PgCheck::OwnGap,
        );
        match check {
            PgCheck::Agree => PgCrossCheck::Agree,
            PgCheck::Disagree { own, libpg } => PgCrossCheck::ParserDisagreement { own, libpg },
            PgCheck::OwnGap => PgCrossCheck::OwnParserGap,
        }
    }

    /// Applies a cross-check to libpg_query's statement report (R-M5-6).
    pub fn apply_pg_cross_check(item: &mut StmtReport, check: PgCrossCheck) {
        let check = match check {
            PgCrossCheck::Agree => PgCheck::Agree,
            PgCrossCheck::ParserDisagreement { own, libpg } => PgCheck::Disagree { own, libpg },
            PgCrossCheck::OwnParserGap => PgCheck::OwnGap,
        };
        super::apply_pg_check(item, check);
    }
}
