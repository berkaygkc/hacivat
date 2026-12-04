//! The orchestrator (`alg/13` SQL-SAFE-02 steps; Task 14): limits, lexing, splitting, the
//! backend for the dialect, the union with the lexer pre-scan, and the request's report.
//!
//! [`classify`] reads exactly the bytes it is given (the bytes Run sends, P-M3b-2) and never a
//! normalised copy. Its steps, each failing closed to `Unknown` with a reason:
//!
//! 1. **L0, before any parser** (R-M3-3). Longer than `Limits.max_bytes` → `TooComplex`, first;
//!    no other check runs. A dialect without a backend → `UnsupportedDialect`. The text is
//!    lexed once (with the client flavor, so a psql `\set` is one client-command token); any
//!    lexer error is `LexError` (a NUL byte, an unterminated string or comment, an unknown
//!    character, trailing junk, …), except `AmbiguousCommentEnd`, which is
//!    `AmbiguousBoundary`. More than `Limits.max_tokens` significant tokens, or brackets
//!    (`(`, `[`, `{`, counted together) plus `CASE … END` blocks nested deeper than
//!    `Limits.max_nesting`, → `TooComplex`. Wherever `sqlparser` reads (MySQL, MariaDB, SQLite;
//!    ## m5-t26: L0 stays in front of the own backend, the T16b carry) a
//!    chain of more than [`MAX_OPERATOR_CHAIN`] infix operators in one expression, or more
//!    than [`MAX_CLONING_WORK`] of `sqlparser`'s left-operand cloning in one statement, →
//!    `TooComplex` before `sqlparser` sees the text (fix round 1, C1); ## m5-t26 (fix round 6):
//!    so do more than [`MAX_JOIN_CHAIN`] joins in one statement (`sqlparser`'s nested-join
//!    recursion overflowed the classifier stack).
//! 2. **Pre-pass.** Any client command (psql `\cmd`, mysql `DELIMITER`, sqlite3 `.cmd`) or
//!    `COPY … FROM STDIN` data → `ClientCommand`: those bytes are never what Run sends. A
//!    template variable (`${x}`, `%x%`, `<x>`, SQL-PARAM-02) → `TemplateVariable`.
//! 3. **Execution-mode split.** No statement → `NoStatement`; more than one when
//!    `Expect::SingleStatement` → `MultiStatement`; an uncertain boundary anywhere →
//!    `AmbiguousBoundary`.
//!
//!    Steps 1–3 collect every reason they find; any reason makes the report pre-decided
//!    (`pre_decision`, no items) and no backend runs.
//! 4. **Threshold views** (MySQL, MariaDB) are built by the backend per statement (Task 10's,
//!    shared by the own backend since Task 23): every executable-comment reading, up to
//!    `Limits.max_exec_comment_views`.
//! 5. **Dispatch** by [`plan_for`](crate::backend::plan::plan_for) (## m5-t26: the switch,
//!    ADR 0005 `## m5-t26`): PostgreSQL and the PG-wire flavours → libpg_query (Task 9, on the
//!    oracle's serial thread), authoritative, with our Strict parse cross-checking each
//!    statement's kind (R-M5-6; our gaps go to `SafetyReport.own_parser_gap`); MySQL, MariaDB,
//!    SQLite → our Strict parser, the `sqlparser` second opinion and the pre-scan (Task 23's
//!    own backend, R-M5-7). Each statement's strict range (the text sent: no leading comment,
//!    no terminator) is one item. The operator-chain bounds of step 1 apply wherever
//!    `sqlparser` reads. [`classify_interim_reference`] runs the pre-switch plan (a reference
//!    for R-M5-26, never a classifier).
//! 6. **Combine.** Per item: exact duplicate reasons dropped; a PostgreSQL `COPY … TO STDOUT`
//!    is `Unknown` (`alg/13` S-12: exports go through a dedicated path, never a query tool;
//!    Run also refuses the unit by kind, ADR 0005 `m3a-f1`); and after an item that may
//!    change how later items read ([`changes_context`]: the search path, the lexing modes,
//!    the role, code the classifier cannot see, a cursor or prepared statement that now runs),
//!    every later item is `Unknown` (`EffectsUnknown`). The request's class, effects and flags
//!    are [`merge`]d; the fingerprint is libpg_query's on PostgreSQL (`HvNorm1` when it
//!    cannot, and on every other dialect); the backends' versions are recorded.
//!
//! **Producer contract** (T4 review): every item a backend returns has `class ==
//! class_of(effects)`, and an `Unknown` item carries `Unknown` evidence (`EffectSet::UNKNOWN`
//! or a reason the policy reads as doubt or unknown). A debug build asserts both; a release
//! build that meets a violation makes the item `Unknown` (`EffectsUnknown`), never lower.
//!
//! **Lexing-mode readings and the stack** (fix round 1, C2 and I2): see [`classify`].
//!
//! **Units classified one at a time** ([`classify_units`]): the caller classifies a run's
//! units before any of them runs (R-M3-84), so a unit that changes the context cannot be
//! followed by a refreshed one: every later unit is `Unknown` instead (ADR 0005 `m3b-t09`
//! carry, R1-M5). Across runs, [`changes_context`] tells the caller when to re-read the
//! session's search path and lexing modes before it classifies again.

use std::fmt;
use std::sync::Arc;

use smallvec::SmallVec;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, lex_profile};
use sql_lexer::{LexErrorCode, LexState, Lexed, TokenKind, lex_with_client};
use sql_split::fingerprint::HV_NORM1_VERSION;
use sql_split::item::StmtHead;
use sql_split::{Fingerprint, FingerprintAlgo, ParamSettings, SplitMode, scan_params};
use sql_text::{TextRange, TextSize};

use crate::backend::plan::{Plan, plan_for};
use crate::backend::{Backend, ParsedFingerprint};
use crate::effects::{CoarseClass, EffectSet, RiskFlags, class_of};
use crate::fingerprint::request_fingerprint;
use crate::functions::{FnCatalog, set_allowed};
use crate::limits::Limits;
use crate::policy::{Group, ReasonRule, reason_rule};
use crate::reason::{Reason, ReasonCode};
use crate::report::{SafetyReport, StmtKind, StmtReport, merge};

/// What the caller expects the text to hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Expect {
    /// One execution unit (Run); more than one statement is `MultiStatement`.
    SingleStatement,
    /// A script of statements.
    Script,
}

/// Everything classification depends on besides the text.
#[derive(Clone)]
pub struct ClassifyCtx {
    pub dialect: DialectCtx,
    pub flavor: ClientFlavor,
    pub expect: Expect,
    pub catalog: Option<Arc<dyn FnCatalog>>,
    /// The profile's read-only function allowlist (P-M3b-10).
    pub fn_allowlist: Arc<[Arc<str>]>,
    // ## m3b-t09-pg-backend (named exception, fix round 1, I2b): the field's contract.
    /// The session's search path, one schema per element, each its name exactly as the server
    /// stores it (folded: what `current_schemas(true)` returns, or `SHOW search_path` split and
    /// folded), `$user` kept literally. Empty means unknown (`pg_catalog` assumed first, as the
    /// server searches it first unless it is listed). An element that cannot be such a name
    /// (a raw `SHOW` string, quotes, a comma, edge spaces, `pg_catalog` in another case) is
    /// read fail-closed: unqualified builtins are then unknown (PG backend, P-M3b-T3-1).
    // ## m3b-t20-differential (named exception): the MySQL/MariaDB contract.
    /// On MySQL and MariaDB: the session's current database (`DATABASE()`) as the one element,
    /// empty when none is known; with `performance_schema` or `sys` current, the unqualified
    /// `threads` / `session` are those schemas' information-disclosure tables (T10 RR-I2).
    pub search_path: Arc<[Arc<str>]>,
    pub limits: Limits,
    // ## m3b-t14-orchestrator (fix round 2, R1-I1 ruling 1)
    /// Whether `dialect.modes` are the session's real lexing modes (read from the server: the
    /// PostgreSQL `standard_conforming_strings` probe, the MySQL/MariaDB `sql_mode`). `true`:
    /// the text is read once, with exactly those modes. `false` (the default, [`Self::new`]):
    /// the modes are unknown, `dialect.modes` are only the first guess, and [`classify`] reads
    /// the text under every other mode its bytes can tell apart.
    pub modes_known: bool,
}

impl ClassifyCtx {
    /// A context with no catalog, empty allowlist and search path, the default limits, and
    /// unknown lexing modes (`modes_known: false`).
    pub fn new(dialect: DialectCtx, flavor: ClientFlavor, expect: Expect) -> Self {
        ClassifyCtx {
            dialect,
            flavor,
            expect,
            catalog: None,
            fn_allowlist: Arc::from(Vec::new()),
            search_path: Arc::from(Vec::new()),
            limits: Limits::default(),
            modes_known: false,
        }
    }

    /// This context with `modes` as the session's real lexing modes (read once).
    pub fn with_known_modes(mut self, modes: LexModes) -> Self {
        self.dialect.modes = modes;
        self.modes_known = true;
        self
    }
}

impl fmt::Debug for ClassifyCtx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClassifyCtx")
            .field("dialect", &self.dialect)
            .field("flavor", &self.flavor)
            .field("expect", &self.expect)
            .field("catalog", &self.catalog.is_some())
            .field("fn_allowlist", &self.fn_allowlist)
            .field("search_path", &self.search_path)
            .field("limits", &self.limits)
            .field("modes_known", &self.modes_known)
            .finish()
    }
}

// ## m3b-t14-orchestrator

/// Classifies `sql` in `ctx`: pure, synchronous, never more permissive than its evidence (the
/// module docs). Every libpg_query call it makes runs on the oracle's own serial parser
/// thread.
///
/// **Stack** (R-M3-3, R-M3-53; fix round 1, I2): the backends recurse through the trees they
/// build (`sqlparser`'s derived walk, drop and clone). On a thread that
/// [`spawn_classifier_thread`] did not start, `classify` runs on a scoped thread of
/// [`CLASSIFIER_STACK_BYTES`] and answers an `Unknown` report if that thread cannot start or
/// panics: no caller can overflow a small stack with it.
///
/// **Lexing modes** (fix round 1, C2; fix round 2, R1-I1 rulings). With `ctx.modes_known` the
/// text is read once, with `ctx.dialect.modes`. Otherwise (the read-only guard today) every
/// other mode the bytes can tell apart is tried (a backslash: PostgreSQL
/// `standard_conforming_strings`, MySQL/MariaDB `NO_BACKSLASH_ESCAPES`; a double quote:
/// `ANSI_QUOTES`; `&`: PostgreSQL `U&''`), and for each alternative reading:
/// 1. it is lexed only; if it cuts exactly the base reading's tokens (ranges and kinds), it
///    adds nothing and is dropped;
/// 2. if a string, quoted identifier or dollar body runs unterminated to the end of the text in
///    it, with no `;` before it, and the text is one statement in the base reading, it is
///    dropped: no statement is complete in that reading, so a server in that mode rejects the
///    whole text as a syntax error before running any of it (a `;` before the unterminated
///    token keeps the reading: over a multi-statement `COM_QUERY` what precedes it would run;
///    so does any executable comment in the text, whose body may hold a `;`);
/// 3. a reading whose `;` tokens differ from the base reading's (another statement count or
///    boundary) makes the request `AmbiguousBoundary`, pre-decided, on every dialect;
/// 4. on PostgreSQL (libpg_query parses only with `standard_conforming_strings` on, so the
///    `off` reading cannot be parsed) a reading that cuts other tokens makes every item
///    `Unknown` (`EffectsUnknown`, `standard_conforming_strings`);
/// 5. on MySQL/MariaDB it is classified in full, and the reports are united
///    ([`union_readings`]): the result allows only what every reading allows.
pub fn classify(sql: &str, ctx: &ClassifyCtx) -> SafetyReport {
    on_classifier_stack(
        || classify_readings(sql, ctx, plan_for(ctx.dialect.id)),
        || unknown_report(sql, ctx, ReasonCode::EffectsUnknown),
    )
}

// ## m5-t26 (R-M5-26; ADR 0005 `## m5-t26`)
/// [`classify`] as it was before the switch: the same orchestration (L0, the pre-pass, the
/// split, the lexing-mode readings, the combine rules) over the pre-switch plan, libpg_query
/// alone for PostgreSQL and the interim `sqlparser` path for MySQL, MariaDB and SQLite. **A
/// reference, never a classifier:** `plan_for` never answers its plans, and no production code
/// calls it. The switch's monotonicity property (`tests/switch_props.rs`), the frozen golden's
/// check and the nightly `classify_switch_monotone` fuzz target compare `classify` with it.
/// Task 45 deletes it with the interim orchestration.
#[doc(hidden)]
pub fn classify_interim_reference(sql: &str, ctx: &ClassifyCtx) -> SafetyReport {
    on_classifier_stack(
        || {
            classify_readings(
                sql,
                ctx,
                crate::backend::plan::reference_plan_for(ctx.dialect.id),
            )
        },
        || unknown_report(sql, ctx, ReasonCode::EffectsUnknown),
    )
}

/// A classifier thread's stack: 16 MiB (R-M3-3). ## m5-t01a fix round 1: the shared big stack.
pub const CLASSIFIER_STACK_BYTES: usize = sql_text::stack::BIG_STACK_BYTES;

std::thread_local! {
    static ON_CLASSIFIER_STACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Starts a thread named `name` with a [`CLASSIFIER_STACK_BYTES`] stack, on which the
/// classifier runs directly (no scoped-thread hop), and runs `f` on it (fix round 2, R1-M2: the
/// only way to get such a thread, so no caller can mark a small stack; `unsafe fn` is not an
/// option under the workspace's `unsafe_code = "deny"`). `hacivat-exec::classify_pool` starts
/// its threads with it.
pub fn spawn_classifier_thread<T: Send + 'static>(
    name: String,
    f: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<T>> {
    // ## m5-t01a fix round 1: started (and marked big) through `sql_text::stack` (R-M5-25).
    sql_text::stack::spawn_big_stack(name, move || {
        ON_CLASSIFIER_STACK.with(|c| c.set(true));
        f()
    })
}

/// Runs `f` on a classifier stack: here when the thread is marked, else on a scoped thread of
/// [`CLASSIFIER_STACK_BYTES`]; `failed()` when that thread cannot start or `f` panics on it.
pub(crate) fn on_classifier_stack<R: Send>(
    f: impl FnOnce() -> R + Send,
    failed: impl FnOnce() -> R,
) -> R {
    if ON_CLASSIFIER_STACK.with(std::cell::Cell::get) {
        return f();
    }
    // ## m5-t01a fix round 1: started (and marked big) through `sql_text::stack` (R-M5-25).
    let out = std::thread::scope(|s| {
        sql_text::stack::scoped_big_stack(s, "hacivat-classify-scoped".to_string(), || {
            ON_CLASSIFIER_STACK.with(|c| c.set(true));
            f()
        })
        .ok()
        .and_then(|h| h.join().ok())
    });
    out.unwrap_or_else(failed)
}

/// An `Unknown` report of `sql`, pre-decided with `code`, for `ctx`'s dialect: what a
/// classification that did not happen answers (a panic, a deadline, a full or shut-down pool).
/// A text over `ctx.limits.max_bytes` is fingerprinted by its bytes, never lexed (fix round 1,
/// M2).
pub fn unknown_report(sql: &str, ctx: &ClassifyCtx, code: ReasonCode) -> SafetyReport {
    let mut r =
        SafetyReport::pre_decided(sql, cheap_fingerprint(sql, ctx), vec![Reason::new(code)]);
    r.dialect = Some(ctx.dialect.id);
    r
}

/// `HvNorm1`, except over a text longer than `ctx.limits.max_bytes`: then the XXH3-64 of its
/// bytes, with an empty normalised form (the text is never lexed).
fn cheap_fingerprint(sql: &str, ctx: &ClassifyCtx) -> Fingerprint {
    if sql.len() > ctx.limits.max_bytes {
        Fingerprint {
            algo: FingerprintAlgo::HvNorm1,
            hash: crate::fingerprint::classified_hash(sql),
            normalized: Arc::from(""),
            version: HV_NORM1_VERSION,
        }
    } else {
        sql_split::hv_norm1(sql, &ctx.dialect)
    }
}

/// The lexing modes `sql` is read under: `ctx`'s first, then every combination of the modes of
/// the dialect that `sql`'s bytes can tell apart (the [`classify`] docs).
fn mode_readings(sql: &str, ctx: &ClassifyCtx) -> SmallVec<[LexModes; 4]> {
    let base = ctx.dialect.modes;
    let mut out: SmallVec<[LexModes; 4]> = SmallVec::new();
    out.push(base);
    // PostgreSQL's `standard_conforming_strings` readings are `classify_pg_readings`'.
    match ctx.dialect.id {
        DialectId::MySql | DialectId::MariaDb => {
            let nbe: &[bool] = if sql.contains('\\') {
                &[false, true]
            } else {
                &[false]
            };
            let ansi: &[bool] = if sql.contains('"') {
                &[false, true]
            } else {
                &[false]
            };
            for flip_nbe in nbe {
                for flip_ansi in ansi {
                    if *flip_nbe || *flip_ansi {
                        out.push(LexModes {
                            no_backslash_escapes: base.no_backslash_escapes ^ flip_nbe,
                            ansi_quotes: base.ansi_quotes ^ flip_ansi,
                            ..base
                        });
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// [`classify`] on the classifier stack: the base reading, then (modes unknown) each
/// alternative reading by the rules of the [`classify`] docs.
fn classify_readings(sql: &str, ctx: &ClassifyCtx, plan: Plan) -> SafetyReport {
    // ## m5-t26: the plan is the caller's (`plan_for`, or the reference's).
    if plan.is_pg() {
        return classify_pg_readings(sql, ctx, plan);
    }
    let mut read_after = None;
    let base = classify_with_read(sql, ctx, plan, plan.backend(), &mut read_after);
    let keep = plan.keeps_evidence();
    // ## m5-t26 (CI review I-1): on the switched plans a report pre-decided only *after* its
    // backend read the text still meets the other readings, so their evidence joins it
    // (`union_readings`); one pre-decided before any reading (L0, the pre-pass, the split)
    // has nothing to add.
    let decided_unread = base.pre_decision.is_some() && !(keep && read_after.is_some());
    if ctx.modes_known || sql.len() > ctx.limits.max_bytes || decided_unread {
        // Known modes: one reading. Oversized or already pre-decided: nothing to add.
        return base;
    }
    // How many statements the base reading holds (a pre-decided report keeps no item).
    let statements = read_after.unwrap_or(base.items.len());
    let readings = mode_readings(sql, ctx);
    if readings.len() < 2 {
        return base;
    }
    let Ok(profile) = lex_profile(&ctx.dialect) else {
        return base;
    };
    let lex_in =
        |modes: LexModes| lex_with_client(sql, profile, modes, &LexState::Initial, ctx.flavor);
    // The readings already taken: an alternative that cuts the tokens of any of them adds
    // nothing (rule 1; `NO_BACKSLASH_ESCAPES` and `ANSI_QUOTES` together often cut as one of
    // them alone).
    let base_lexed = lex_in(ctx.dialect.modes);
    let base_semicolons = semicolons(&base_lexed);
    let mut taken = vec![base_lexed];
    let mut united = base;
    for modes in &readings[1..] {
        let alt = lex_in(*modes);
        if taken.iter().any(|t| same_cut(t, &alt)) {
            continue;
        }
        // The reference keeps its frozen test (the united report's items); the switched plans
        // count the base reading's statements, which a pre-decision does not erase.
        let one = if keep {
            statements <= 1
        } else {
            united.items.len() <= 1
        };
        if one && runs_unterminated(sql, &alt) {
            continue;
        }
        // Fix round 3, R2-M1: a reading that ends statements elsewhere is another boundary.
        if semicolons(&alt) != base_semicolons {
            return ambiguous(united, keep);
        }
        taken.push(alt);
        let mut other = ctx.clone();
        other.dialect.modes = *modes;
        let alt_report = classify_with(sql, &other, plan, plan.backend());
        united = union_readings(united, alt_report, keep);
    }
    united
}

/// PostgreSQL and the PG-wire flavours (fix round 2, R1-I1 ruling 4): libpg_query parses only
/// with `standard_conforming_strings` on, so the text is always classified in that reading.
/// When the `off` reading matters (the modes are unknown, or known to be `off`) and the bytes
/// can tell the two apart, the `off` reading is lexed only: the same cut adds nothing; a
/// string running unterminated in it, in a one-statement text, is a statement the server
/// rejects whole; any other difference makes every item `Unknown` (`EffectsUnknown`,
/// `standard_conforming_strings`), never a deny-always reason.
fn classify_pg_readings(sql: &str, ctx: &ClassifyCtx, plan: Plan) -> SafetyReport {
    let mut on = ctx.clone();
    on.dialect.modes.standard_conforming_strings = true;
    let mut r = classify_with(sql, &on, plan, plan.backend());
    let off_matters = !ctx.modes_known || !ctx.dialect.modes.standard_conforming_strings;
    let telling = sql.contains('\\') || sql.contains('&');
    if !off_matters || !telling || sql.len() > ctx.limits.max_bytes || r.pre_decision.is_some() {
        return r;
    }
    let Ok(profile) = lex_profile(&ctx.dialect) else {
        return r;
    };
    let lex_in = |scs: bool| {
        let modes = LexModes {
            standard_conforming_strings: scs,
            ..ctx.dialect.modes
        };
        lex_with_client(sql, profile, modes, &LexState::Initial, ctx.flavor)
    };
    let off = lex_in(false);
    let on_lexed = lex_in(true);
    if same_cut(&on_lexed, &off) || (r.items.len() <= 1 && runs_unterminated(sql, &off)) {
        return r;
    }
    // Fix round 3, R2-M1: the `off` reading ends statements elsewhere: another boundary, not
    // an item to confirm.
    if semicolons(&off) != semicolons(&on_lexed) {
        return ambiguous(r, plan.keeps_evidence());
    }
    mark_unknown_reading(&mut r, "standard_conforming_strings");
    r
}

/// The ranges of the `;` tokens of a lexing (statement ends outside strings and comments).
fn semicolons(lexed: &Lexed) -> Vec<TextRange> {
    (0..lexed.len())
        .filter(|&i| lexed.kind(i) == TokenKind::Semicolon)
        .map(|i| lexed.range(i))
        .collect()
}

/// `r` pre-decided with `AmbiguousBoundary`: two readings of the text end its statements at
/// different places (fix round 3, R2-M1).
///
/// ## m5-t26 (CI 47230034461): with `keep` (the switched plans, [`Plan::keeps_evidence`]) the
/// report keeps what its readings found ([`pre_decide`]).
fn ambiguous(r: SafetyReport, keep: bool) -> SafetyReport {
    pre_decide(r, vec![Reason::new(ReasonCode::AmbiguousBoundary)], keep)
}

// ## m5-t26 (CI 47230034461: the `classify_switch_monotone` crash)
/// `r` (pre-decided) with, when `keep`, the evidence of `items` the backend read: their
/// effects (with `UNKNOWN`) and flags, and their reasons after the deciding ones.
fn with_items_evidence(mut r: SafetyReport, items: &[StmtReport], keep: bool) -> SafetyReport {
    if !keep {
        return r;
    }
    let (_, effects, flags) = merge(items);
    r.request_effects |= effects | EffectSet::UNKNOWN;
    r.flags |= flags;
    let reasons = r.pre_decision.get_or_insert_with(Vec::new);
    for x in items.iter().flat_map(|i| i.reasons.iter()) {
        if !reasons.contains(x) {
            reasons.push(x.clone());
        }
    }
    r
}

// ## m5-t26 (CI 47230034461: the `classify_switch_monotone` crash)
/// `r` pre-decided (denied in every cell): its earlier pre-decision's reasons first, then
/// `first`'s, no item left. With `keep`, the evidence its backend found stays in the report:
/// the request's effects (with `UNKNOWN`) and flags, and every item's reasons after the
/// deciding ones, so a switched report pre-decided where the interim reference read the text
/// still holds that reading (R-M5-26: the union always holds). Without it, the pre-switch shape
/// the golden froze: `UNKNOWN`, no flag, the deciding reasons alone.
fn pre_decide(mut r: SafetyReport, first: Vec<Reason>, keep: bool) -> SafetyReport {
    let mut reasons = r.pre_decision.take().unwrap_or_default();
    let found: Vec<Reason> = if keep {
        r.items
            .iter()
            .flat_map(|i| i.reasons.iter().cloned())
            .collect()
    } else {
        Vec::new()
    };
    for x in first.into_iter().chain(found) {
        if !reasons.contains(&x) {
            reasons.push(x);
        }
    }
    r.items.clear();
    r.request_class = CoarseClass::Unknown;
    if keep {
        r.request_effects |= EffectSet::UNKNOWN;
    } else {
        r.request_effects = EffectSet::UNKNOWN;
        r.flags = RiskFlags::empty();
    }
    r.pre_decision = Some(reasons);
    r
}

/// Whether two lexings of the same text cut the same tokens, of the same kinds.
fn same_cut(a: &Lexed, b: &Lexed) -> bool {
    a.len() == b.len()
        && a.errors() == b.errors()
        && (0..a.len()).all(|i| a.range(i) == b.range(i) && a.kind(i) == b.kind(i))
}

/// Whether the whole text fails to lex in `lexed`: a string, quoted identifier or dollar body
/// runs unterminated to the end of the text, and no `;` comes before it (the [`classify`]
/// docs, 2). Then no statement of the text is complete in that reading, so a server reading it
/// so rejects the text before running any of it, even over a multi-statement `COM_QUERY`
/// (which runs each statement before it parses the next: a `;` before the unterminated token
/// would let what precedes it run, so that reading is kept). An unterminated comment does not
/// count (SQLite, for one, accepts it).
///
/// Fix round 3, R2-C1: never when the text holds an executable comment (`/*!`, `/*M!`, any
/// case) anywhere: MySQL and MariaDB run its body as code, `;` included, so a statement may end
/// inside it where no `;` token shows.
fn runs_unterminated(sql: &str, lexed: &Lexed) -> bool {
    let lower = sql.to_ascii_lowercase();
    if lower.contains("/*!") || lower.contains("/*m!") {
        return false;
    }
    let Some(at) = lexed
        .errors()
        .iter()
        .filter(|e| {
            matches!(
                e.code,
                LexErrorCode::UnterminatedString
                    | LexErrorCode::UnterminatedQuotedIdent
                    | LexErrorCode::UnterminatedDollar
            )
        })
        .map(|e| e.range.start())
        .min()
    else {
        return false;
    };
    !(0..lexed.len()).any(|i| lexed.kind(i) == TokenKind::Semicolon && lexed.range(i).start() < at)
}

/// Every item of `r` made `Unknown` because a reading under another mode (`mode`) cuts other
/// tokens and cannot be parsed (the [`classify`] docs, 4).
fn mark_unknown_reading(r: &mut SafetyReport, mode: &str) {
    for item in &mut r.items {
        doubt(item, ReasonCode::EffectsUnknown, Some(mode));
    }
    let (class, effects, flags) = merge(&r.items);
    r.request_class = class;
    r.request_effects = effects;
    r.flags = flags;
}

/// The union of two readings of the same bytes: `a`'s fingerprint, versions and dialect; a
/// pre-decision in either makes the union pre-decided with both reasons; statements cut
/// differently are `AmbiguousBoundary`; otherwise each item takes both readings' evidence
/// (effects, flags, reasons, destructive patterns, objects and `SET` targets), so `decide`,
/// monotone in evidence, allows the union only when it allows both.
///
/// ## m5-t26 (CI 47230034461): with `keep` (the switched plans) a pre-decided union keeps both
/// readings' evidence ([`pre_decide`]).
fn union_readings(mut a: SafetyReport, b: SafetyReport, keep: bool) -> SafetyReport {
    let same_cut = a.items.len() == b.items.len()
        && a.items
            .iter()
            .zip(&b.items)
            .all(|(x, y)| x.range == y.range);
    if a.pre_decision.is_some() || b.pre_decision.is_some() || !same_cut {
        // The deciding reasons: `a`'s pre-decision, then `b`'s; when neither names one (two
        // readings cut differently, or an empty pre-decision: CI review M-2),
        // `AmbiguousBoundary`, so `pre_decision[0]` always names why.
        let mut deciding = a.pre_decision.take().unwrap_or_default();
        for x in b.pre_decision.iter().flatten() {
            if !deciding.contains(x) {
                deciding.push(x.clone());
            }
        }
        if deciding.is_empty() {
            deciding.push(Reason::new(ReasonCode::AmbiguousBoundary));
        }
        // Keeping (the switched plans): then both readings' evidence, `a`'s items' reasons
        // before `b`'s, and `b`'s effects and flags with `a`'s.
        if keep {
            a.request_effects |= b.request_effects;
            a.flags |= b.flags;
            let found: Vec<Reason> = a
                .items
                .iter()
                .chain(&b.items)
                .flat_map(|i| i.reasons.iter().cloned())
                .collect();
            for x in found {
                if !deciding.contains(&x) {
                    deciding.push(x);
                }
            }
        }
        a.items.clear();
        return pre_decide(a, deciding, keep);
    }
    for (x, mut y) in a.items.iter_mut().zip(b.items) {
        if class_of(y.effects) > class_of(x.effects) {
            x.kind = y.kind;
        }
        // ## m4-t06-ddl-effects (named exception): the readings are compared as before Task 6,
        // `ddl` left out (it never changes the report's other fields); their effects are
        // united below.
        let y_ddl = std::mem::take(&mut y.ddl);
        let x_ddl = std::mem::take(&mut x.ddl);
        if y.confidence != x.confidence || y != *x {
            x.confidence = crate::report::Confidence::Conservative;
        }
        x.ddl = x_ddl;
        extend_unique(&mut x.ddl, y_ddl);
        x.effects |= y.effects;
        x.flags |= y.flags;
        extend_unique(&mut x.reasons, y.reasons);
        extend_unique(&mut x.destructive, y.destructive);
        extend_unique(&mut x.touched.reads, y.touched.reads);
        extend_unique(&mut x.touched.writes, y.touched.writes);
        extend_unique(&mut x.touched.calls, y.touched.calls);
        extend_unique(&mut x.set_targets, y.set_targets);
        x.class = class_of(x.effects);
        // ## m4-t01c-core (named exception, fix round 1): the catalog effects of the merged
        // item, from its merged kind, effects and flags (a union: refresh more, never less).
        crate::ddl_effects::refresh(x);
    }
    let (class, effects, flags) = merge(&a.items);
    a.request_class = class;
    a.request_effects = effects;
    a.flags = flags;
    // ## m5-t26: both readings' record of our parser's gaps (PostgreSQL only; empty here).
    extend_unique(&mut a.own_parser_gap, b.own_parser_gap);
    a
}

fn extend_unique<T: PartialEq>(into: &mut Vec<T>, from: Vec<T>) {
    for v in from {
        if !into.contains(&v) {
            into.push(v);
        }
    }
}

/// [`classify`] with the plan's backend given, under `ctx`'s modes only (the unit tests inject
/// failing backends).
fn classify_with(
    sql: &str,
    ctx: &ClassifyCtx,
    plan: Plan,
    backend: Option<&dyn Backend>,
) -> SafetyReport {
    classify_with_read(sql, ctx, plan, backend, &mut None)
}

// ## m5-t26 (CI review I-1)
/// [`classify_with`], and in `read_after` how many statements the backend read when the report
/// was pre-decided *after* that read (the `m5-sec1` character-set rule, a backend's item
/// mismatch); `None` for a report that is not pre-decided or was pre-decided before any backend
/// read the text (L0, the pre-pass, the split).
fn classify_with_read(
    sql: &str,
    ctx: &ClassifyCtx,
    plan: Plan,
    backend: Option<&dyn Backend>,
    read_after: &mut Option<usize>,
) -> SafetyReport {
    let decided = |reasons: Vec<Reason>| {
        let mut r = SafetyReport::pre_decided(sql, cheap_fingerprint(sql, ctx), reasons);
        r.dialect = Some(ctx.dialect.id);
        r.backends = plan.versions();
        r
    };

    // Step 1: L0. The size first, before any other check.
    if sql.len() > ctx.limits.max_bytes {
        return decided(vec![Reason::new(ReasonCode::TooComplex)]);
    }
    let Some(backend) = backend else {
        return decided(vec![Reason::new(ReasonCode::UnsupportedDialect)]);
    };
    let Ok(profile) = lex_profile(&ctx.dialect) else {
        return decided(vec![Reason::new(ReasonCode::UnsupportedDialect)]);
    };
    let lexed = lex_with_client(
        sql,
        profile,
        ctx.dialect.modes,
        &LexState::Initial,
        ctx.flavor,
    );
    let mut reasons = Vec::new();
    limits_and_lexing(sql, &lexed, &ctx.limits, plan, ctx.dialect.id, &mut reasons);

    // Step 2: the pre-pass; step 3: the execution-mode split.
    let split = sql_split::split(sql, &lexed, &ctx.dialect, ctx.flavor, SplitMode::Execution);
    if let Some(c) = split.client.first() {
        push_once(&mut reasons, ReasonCode::ClientCommand, Some(c.range));
    }
    let stmts: Vec<_> = split.statements().collect();
    if let Some(data) = stmts.iter().find_map(|s| s.copy_data) {
        push_once(&mut reasons, ReasonCode::ClientCommand, Some(data.rows));
    }
    if let Some(at) = template_at(sql, &stmts, &ctx.dialect) {
        push_once(&mut reasons, ReasonCode::TemplateVariable, Some(at));
    }
    if let Some(at) = exec_comment_outside(sql, &lexed, &stmts, ctx.dialect.id) {
        push_once(&mut reasons, ReasonCode::ExecutableComment, Some(at));
    }
    if stmts.is_empty() {
        push_once(&mut reasons, ReasonCode::NoStatement, None);
    }
    if ctx.expect == Expect::SingleStatement && stmts.len() > 1 {
        push_once(
            &mut reasons,
            ReasonCode::MultiStatement,
            stmts.get(1).map(|s| s.strict),
        );
    }
    if let Some(a) = split.ambiguous.first() {
        push_once(&mut reasons, ReasonCode::AmbiguousBoundary, Some(a.at));
    } else if let Some(s) = stmts.iter().find(|s| !split.is_certain(s)) {
        push_once(&mut reasons, ReasonCode::AmbiguousBoundary, Some(s.strict));
    }
    if !reasons.is_empty() {
        return decided(reasons);
    }

    // Step 5: the backend, one item per statement (its strict range: the bytes sent).
    let ranges: Vec<TextRange> = stmts.iter().map(|s| s.strict).collect();
    // The lexing is lent only when it is exactly `sql_lexer::lex`'s (no client flavor): a
    // backend that lexes the same text again does not (T10 C1 carry).
    let plain = (ctx.flavor == ClientFlavor::None).then_some(&lexed);
    // ## m3b-t20-differential (named exception, T14 perf carry): the PG backend's one parse
    // also gives the fingerprint.
    // ## m5-t26: and the PostgreSQL cross-check's record of our parser's gaps (R-M5-6).
    let (mut items, parsed_fp, own_parser_gap) = backend.analyse_checked(sql, &ranges, ctx, plain);
    if items.len() != ranges.len() || items.iter().zip(&ranges).any(|(i, r)| i.range != *r) {
        // A backend that does not answer one report per statement proves nothing.
        // ## m5-t26 (CI 47230034461): the switched plans keep what it found.
        let r = decided(vec![Reason::new(ReasonCode::EffectsUnknown)]);
        *read_after = Some(ranges.len());
        return with_items_evidence(r, &items, plan.keeps_evidence());
    }

    // Step 6: combine.
    for item in &mut items {
        enforce_producer_contract(item);
        dedup_reasons(item);
        copy_to_client(item, plan);
    }
    // ## m5-sec1 (named exception; ADR 0005 `## m5-sec1`): a MySQL/MariaDB script sent as one
    // multi-statement `COM_QUERY` is lexed one statement at a time, each in the client
    // character set its predecessors left; after one that may change it unread, the server may
    // end the later statements elsewhere (`gbk` swallows a backslash), so no item after it is
    // a reading of the text.
    if ctx.expect == Expect::Script
        && matches!(ctx.dialect.id, DialectId::MySql | DialectId::MariaDb)
        && let Some(at) = items.iter().position(may_change_client_charset)
        && let Some(next) = items.get(at + 1)
    {
        let r = decided(vec![Reason {
            code: ReasonCode::AmbiguousBoundary,
            range: Some(next.range),
            arg: None,
        }]);
        // ## m5-t26 (CI 47230034461): an item our Strict parser refused (`ParseError`) is one
        // that may change the character set; the switched plans keep every item's evidence in
        // the pre-decided report (the interim reference read that item, so its report held it),
        // the later items' context taint included.
        taint_after_context_changes(sql, &mut items, ctx.dialect.id);
        *read_after = Some(ranges.len());
        return with_items_evidence(r, &items, plan.keeps_evidence());
    }
    taint_after_context_changes(sql, &mut items, ctx.dialect.id);
    // ## m4-t01c-core (named exception, fix round 1): `ddl` from each item's final kind,
    // effects and flags (the taint pass may have added `UNKNOWN`).
    for item in &mut items {
        crate::ddl_effects::refresh(item);
    }
    let (request_class, request_effects, flags) = merge(&items);
    // A text the parser already refused is not sent to it again for a fingerprint.
    let refused = items
        .iter()
        .any(|i| i.reasons.iter().any(|r| r.code == ReasonCode::ParseError));
    let fingerprint = match parsed_fp {
        _ if refused => sql_split::hv_norm1(sql, &ctx.dialect),
        ParsedFingerprint::Parsed(hash)
            if matches!(ctx.dialect.id, DialectId::Postgres | DialectId::PgWire(_)) =>
        {
            crate::fingerprint::with_libpg_fingerprint(sql, &ctx.dialect, hash)
        }
        _ => request_fingerprint(sql, &ctx.dialect),
    };
    SafetyReport {
        items,
        request_class,
        request_effects,
        flags,
        fingerprint,
        backends: plan.versions(),
        pre_decision: None,
        classified_len: u32::try_from(sql.len()).unwrap_or(u32::MAX),
        classified_hash: crate::fingerprint::classified_hash(sql),
        dialect: Some(ctx.dialect.id),
        // ## m5-t26
        own_parser_gap,
    }
}

// ## m3b-t24-exec-ui (named exception: the T24 fix round 2, R1-C1)
/// The units whose context switch [`classify_units`] carried into the later units (a literal
/// `USE` / `SET search_path`, before any change that made the rest `Unknown`), by index, from
/// the units' texts and their reports. The later units were classified as if the switch took
/// effect, so a run must not go on past one that failed or was skipped: Task 24 runs such a
/// run with `StopOnError` and treats a skip of one as a cancel.
pub fn carried_switches<S: AsRef<str>>(units: &[S], reports: &[SafetyReport]) -> Vec<usize> {
    let mut carried = Vec::new();
    for (i, (u, r)) in units.iter().zip(reports).enumerate() {
        if !changes_context(u.as_ref(), r) {
            continue;
        }
        if literal_switch(u.as_ref(), r).is_none() {
            break;
        }
        carried.push(i);
    }
    carried
}

/// Classifies a run's units in order, each with `ctx` (the module docs): once a unit may change
/// the context ([`changes_context`]), every later unit is `Unknown` (`EffectsUnknown` on every
/// item; a pre-decided report stays as it is). One report per unit, in order.
pub fn classify_units<S: AsRef<str> + Sync>(units: &[S], ctx: &ClassifyCtx) -> Vec<SafetyReport> {
    // ## m5-t00b-pass-one-context: one call is one batch from the run's start.
    classify_units_carried(units, ctx, &mut UnitsCarry::default())
}

// ## m5-t00b-pass-one-context (named exception: M3's crate; plan PF-10, the M4b T12 re-review's
// n2; ADR 0009 `m5-t00b`)
/// What [`classify_units`] carries from one unit to the next: the search path a literal switch
/// set (`USE`, `SET search_path`), and whether a change it could not read made every later
/// unit `Unknown`. A caller that classifies a run's units in batches ("Run as script" pass 1,
/// one batch per chunk) keeps one carry for the run and hands it to
/// [`classify_units_carried`] with each batch, so every unit gets the report one
/// [`classify_units`] call over the whole run would give, wherever the batches are cut. The
/// default is the run's start: nothing carried.
///
/// Like one [`classify_units`] call, the carry assumes every earlier unit took effect as
/// written: a literal switch the user then skips at its confirmation, or one a later
/// `ROLLBACK` undoes, still sets the path the later units are read in. A caller may rely on
/// these reports only for a decision it makes again before each send in the live context
/// ("Run as script" pass 2 classifies and gates every unit in the session's context as it is
/// then).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitsCarry {
    search_path: Option<Arc<[Arc<str>]>>,
    stale: bool,
}

impl UnitsCarry {
    /// The carry after units nothing was proved of (a classification that did not happen):
    /// every later unit is `Unknown`.
    pub fn stale() -> Self {
        UnitsCarry {
            search_path: None,
            stale: true,
        }
    }

    /// A context change the classifier could not read was met: every later unit is `Unknown`.
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    /// The context the next batch's first unit is classified in: `ctx` with the search path
    /// a literal switch set.
    pub fn ctx_for(&self, ctx: &ClassifyCtx) -> ClassifyCtx {
        let mut cur = ctx.clone();
        if let Some(path) = &self.search_path {
            cur.search_path = path.clone();
        }
        cur
    }
}

/// [`classify_units`] for the next batch of a run, after the units `carry` has seen: each unit
/// is classified in `ctx` with the search path a literal switch before it set, and marked
/// `Unknown` after a change that is not literal (the module docs); `carry` then holds what the
/// next batch starts from. One report per unit, in order. A classification that fails (a
/// panic, no thread) answers `Unknown` for every unit and leaves the carry stale.
pub fn classify_units_carried<S: AsRef<str> + Sync>(
    units: &[S],
    ctx: &ClassifyCtx,
    carry: &mut UnitsCarry,
) -> Vec<SafetyReport> {
    let start = carry.clone();
    let (reports, after) = on_classifier_stack(
        || {
            let mut stale = start.stale;
            // ## m3b-t24-exec-ui (named exception: the T24 I5 ruling): a change whose new value
            // is read exactly from the text (`literal_switch`) sets the context of the later
            // units instead of making them `Unknown`.
            let mut cur = start.ctx_for(ctx);
            let mut switched = start.search_path.clone();
            let reports = units
                .iter()
                .map(|u| {
                    let mut r = classify(u.as_ref(), &cur);
                    if stale {
                        mark_stale(&mut r);
                    } else if changes_context(u.as_ref(), &r) {
                        match literal_switch(u.as_ref(), &r) {
                            Some(path) => {
                                cur.search_path = Arc::from(path);
                                switched = Some(cur.search_path.clone());
                            }
                            None => stale = true,
                        }
                    }
                    r
                })
                .collect();
            (
                reports,
                UnitsCarry {
                    search_path: switched,
                    stale,
                },
            )
        },
        || {
            let reports = units
                .iter()
                .map(|u| unknown_report(u.as_ref(), ctx, ReasonCode::EffectsUnknown))
                .collect();
            (reports, UnitsCarry::stale())
        },
    );
    *carry = after;
    reports
}
// ## end m5-t00b-pass-one-context

/// Whether running the request `r`, the report of `sql`, may change how a later request must
/// be classified: its search path, its lexing modes, its role, or anything the classifier
/// could not see (the module docs). A pre-decided report (nothing was proved), a report
/// without a dialect, and a report of other bytes than `sql` always may.
///
/// The caller that classifies units one at a time either treats every later unit as unknown
/// ([`classify_units`]) or, across runs, re-reads `ClassifyCtx.search_path` and
/// `ClassifyCtx.dialect.modes` from the session before classifying again.
pub fn changes_context(sql: &str, r: &SafetyReport) -> bool {
    let Some(dialect) = r.dialect else {
        return true;
    };
    if r.pre_decision.is_some() || r.items.is_empty() || !r.matches_text(sql) {
        return true;
    }
    r.items
        .iter()
        .any(|i| item_changes_context(i, sql, dialect))
}

// ## m3b-t24-exec-ui (named exception: the T24 I5 ruling)
/// The search path after `sql` (reported `r`) when its only context change is one read
/// exactly from its text, so later units of the run are classified in it instead of being
/// `Unknown`:
/// - MySQL/MariaDB `USE <name>` (a plain ASCII name or one in backquotes): the database is
///   `search_path[0]`, its bytes as written;
/// - PostgreSQL `SET [SESSION] search_path {TO|=} <names>`: plain ASCII names (folded to lower
///   case, as the server stores them), double-quoted names and string literals, separated by
///   commas.
///
/// `None` (the caller treats later units as `Unknown`) for anything else: several statements,
/// a pre-decided report, other effects, `SET LOCAL` (a later `COMMIT` would undo it),
/// `DEFAULT`, an expression, `set_config`, a comment or any byte the forms above do not allow.
fn literal_switch(sql: &str, r: &SafetyReport) -> Option<Vec<Arc<str>>> {
    if r.pre_decision.is_some() || r.items.len() != 1 || !r.matches_text(sql) {
        return None;
    }
    let item = &r.items[0];
    if !item.effects.difference(EffectSet::SESSION_STATE).is_empty()
        || item
            .flags
            .intersects(RiskFlags::LEX_MODE_CHANGE | RiskFlags::DYNAMIC_SQL)
    {
        return None;
    }
    let text = sql.get(usize::from(item.range.start())..usize::from(item.range.end()))?;
    let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
    if text.contains("--") || text.contains("/*") || text.contains('#') || text.contains(';') {
        return None;
    }
    let (word, rest) = split_word(text)?;
    match r.dialect? {
        DialectId::MySql | DialectId::MariaDb if item.kind == StmtKind::Use => {
            if !word.eq_ignore_ascii_case("USE") {
                return None;
            }
            let name = rest.trim_matches(|c: char| c.is_ascii_whitespace());
            let db = match name.strip_prefix('`') {
                Some(q) => {
                    // A backquoted name: "``" is a backquote inside it, a lone one ends it.
                    let inner = q.strip_suffix('`')?;
                    if inner.is_empty()
                        || inner.replace("``", "").contains('`')
                        || inner.chars().any(char::is_control)
                    {
                        return None;
                    }
                    inner.replace("``", "`")
                }
                None if plain_name(name) => name.to_string(),
                None => return None,
            };
            Some(vec![Arc::from(db)])
        }
        DialectId::Postgres | DialectId::PgWire(_) if item.kind == StmtKind::Set => {
            if !word.eq_ignore_ascii_case("SET") {
                return None;
            }
            let [target] = item.set_targets.as_slice() else {
                return None;
            };
            if !target.name.eq_ignore_ascii_case("search_path") {
                return None;
            }
            // Only `SET [SESSION] search_path …`: never `SET LOCAL`.
            let (next, _) = split_word(rest.trim_start_matches(|c: char| c.is_ascii_whitespace()))?;
            if !(next.eq_ignore_ascii_case("search_path") || next.eq_ignore_ascii_case("SESSION")) {
                return None;
            }
            pg_name_list(target.value.as_deref()?)
        }
        _ => None,
    }
}

/// The leading ASCII word of `text` and the rest.
fn split_word(text: &str) -> Option<(&str, &str)> {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    (end > 0).then(|| text.split_at(end))
}

/// A plain ASCII name: a letter or `_`, then letters, digits, `_` or `$`.
fn plain_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// A PostgreSQL `search_path` value written as a list of names (see [`literal_switch`]), in
/// the server's stored form; `None` for anything else.
fn pg_name_list(value: &str) -> Option<Vec<Arc<str>>> {
    let mut out = Vec::new();
    let mut rest = value.trim_matches(|c: char| c.is_ascii_whitespace());
    loop {
        let (name, after) = if let Some(q) = rest.strip_prefix('"') {
            // A quoted name: `""` is a quote inside it.
            let mut name = String::new();
            let mut it = q.char_indices().peekable();
            let mut end = None;
            while let Some((i, c)) = it.next() {
                if c == '"' {
                    if it.peek().is_some_and(|(_, n)| *n == '"') {
                        name.push('"');
                        it.next();
                    } else {
                        end = Some(i + 1);
                        break;
                    }
                } else {
                    name.push(c);
                }
            }
            (name, &q[end?..])
        } else if let Some(q) = rest.strip_prefix('\'') {
            let end = q.find('\'')?;
            let name = &q[..end];
            if name.contains('\\') || q[end + 1..].starts_with('\'') {
                return None;
            }
            (name.to_string(), &q[end + 1..])
        } else {
            let end = rest
                .find(|c: char| c == ',' || c.is_ascii_whitespace())
                .unwrap_or(rest.len());
            let word = &rest[..end];
            if !plain_name(word) || word.eq_ignore_ascii_case("DEFAULT") {
                return None;
            }
            (word.to_ascii_lowercase(), &rest[end..])
        };
        if name.is_empty() || name.contains(',') || name.chars().any(char::is_control) {
            return None;
        }
        out.push(Arc::from(name));
        let after = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
        match after.strip_prefix(',') {
            Some(more) => rest = more.trim_start_matches(|c: char| c.is_ascii_whitespace()),
            None if after.is_empty() => return Some(out),
            None => return None,
        }
    }
}

/// `r`'s items made `Unknown` after a context change earlier in the run, and its request
/// fields merged again.
fn mark_stale(r: &mut SafetyReport) {
    if r.pre_decision.is_some() {
        return;
    }
    for item in &mut r.items {
        doubt(item, ReasonCode::EffectsUnknown, None);
    }
    let (class, effects, flags) = merge(&r.items);
    r.request_class = class;
    r.request_effects = effects;
    r.flags = flags;
}

/// Effects after which later statements are read against a context that may be gone: code the
/// classifier cannot see, a routine, DDL (a new function, operator, cast, type or temp view a
/// later name may resolve to), and every administrative effect (`set_config`, `UPDATE
/// pg_settings`, `pg_reload_conf()`, `LOAD`, a privilege or role change, external code: the
/// report names no setting the session keeps, so any may have changed).
const TAINTING_EFFECTS: EffectSet = EffectSet::UNKNOWN
    .union(EffectSet::ROUTINE_CALL)
    .union(EffectSet::DDL)
    .union(EffectSet::DDL_TEMP)
    .union(EffectSet::ADMIN)
    .union(EffectSet::PRIVILEGE)
    .union(EffectSet::PROCESS_EXEC)
    .union(EffectSet::EXTERNAL_IO);

/// Words whose statement runs code defined earlier, perhaps in another run: `FETCH`/`MOVE` run
/// a cursor's query, `EXECUTE` a prepared statement (ADR 0005 `m3b-t09`, R1-M5).
const RUNS_DEFINED_CODE: [&str; 3] = ["FETCH", "MOVE", "EXECUTE"];

/// Whether running `item` may change how later statements read (the module docs); `sql` is the
/// text `item.range` points into.
fn item_changes_context(item: &StmtReport, sql: &str, dialect: DialectId) -> bool {
    if item.effects.intersects(TAINTING_EFFECTS)
        || class_of(item.effects) == CoarseClass::Unknown
        || item
            .flags
            .intersects(RiskFlags::LEX_MODE_CHANGE | RiskFlags::DYNAMIC_SQL)
        || item.kind == StmtKind::Execute
    {
        return true;
    }
    let doubtful = item.reasons.iter().any(|r| {
        matches!(
            r.code,
            ReasonCode::LexModeChange
                | ReasonCode::PrivilegeChange
                | ReasonCode::SetNotAllowlisted
                | ReasonCode::DynamicSql
                | ReasonCode::ProceduralCode
                | ReasonCode::RoutineCall
                | ReasonCode::EffectsUnknown
        )
    });
    if doubtful {
        return true;
    }
    // A `SET` that the dialect's harmless list does not hold may change the search path, the
    // lexing or anything else a later statement depends on (P-M3b-T3-1).
    if item
        .set_targets
        .iter()
        .any(|t| !set_allowed(dialect, &t.name, t.value.as_deref()))
    {
        return true;
    }
    if item.kind == StmtKind::Set && item.set_targets.is_empty() {
        return true;
    }
    let word = first_word(sql, item.range);
    let is = |w: &&str| word.eq_ignore_ascii_case(w);
    // Fix round 1, M3/M4: a PostgreSQL rollback undoes the transaction's `SET`s (search path,
    // role, lexing); a MySQL/MariaDB `USE` changes the database unqualified names resolve in.
    let dialect_words: &[&str] = match dialect {
        DialectId::Postgres | DialectId::PgWire(_) => &["ROLLBACK", "ABORT"],
        DialectId::MySql | DialectId::MariaDb => &["USE"],
        _ => &[],
    };
    RUNS_DEFINED_CODE.iter().any(is) || dialect_words.iter().any(is)
}

// ## m5-sec1 (named exception; ADR 0005 `## m5-sec1`)
/// Whether a MySQL/MariaDB item may change the client character set in a way the classifier
/// does not read: a lexing-mode change (`SET NAMES`, `character_set_client`, `sql_mode`;
/// denied anyway), dynamic SQL or an `EXECUTE` (a prepared `SET NAMES`), procedural code (a
/// MariaDB compound statement), a `SET` whose targets were not all read, or a statement the
/// backend could not parse. Not a routine call: MySQL and MariaDB restore the caller's
/// `character_set_client` (how later statements lex) when a routine returns; the results set it
/// may leave changed is the driver's (`hacivat-driver-mysql` `charset.rs`).
fn may_change_client_charset(item: &StmtReport) -> bool {
    item.flags
        .intersects(RiskFlags::LEX_MODE_CHANGE | RiskFlags::DYNAMIC_SQL)
        || item.kind == StmtKind::Execute
        || (item.kind == StmtKind::Set
            && (item.set_targets.is_empty() || class_of(item.effects) == CoarseClass::Unknown))
        || (class_of(item.effects) == CoarseClass::Unknown
            && matches!(item.kind, StmtKind::Other | StmtKind::Begin))
        || item.reasons.iter().any(|r| {
            matches!(
                r.code,
                ReasonCode::LexModeChange
                    | ReasonCode::DynamicSql
                    | ReasonCode::ProceduralCode
                    | ReasonCode::ParseError
            )
        })
}

/// The leading ASCII letters of `sql[range]`.
fn first_word(sql: &str, range: TextRange) -> &str {
    let s = usize::from(range.start()).min(sql.len());
    let rest = sql.get(s..).unwrap_or("");
    let n = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
    &rest[..n]
}

/// After an item that may change the context, every later item of the same request is
/// `Unknown` (the module docs). The PostgreSQL backend applies its own rule first (Task 9);
/// this one adds the orchestrator's (`FETCH`/`MOVE`, refused `SET`s on every dialect, the
/// interim backend's items) without repeating a reason.
fn taint_after_context_changes(sql: &str, items: &mut [StmtReport], dialect: DialectId) {
    let mut stale = false;
    for item in items {
        if stale {
            doubt(item, ReasonCode::EffectsUnknown, None);
        }
        stale |= item_changes_context(item, sql, dialect);
    }
}

/// A PostgreSQL `COPY` that would be a read (`TO STDOUT`: a `COPY` to a server file or a
/// program is external I/O or process execution, `FROM` a write) is `Unknown`: `alg/13` S-12
/// denies it in query tools, whose exports have their own path.
fn copy_to_client(item: &mut StmtReport, plan: Plan) {
    // ## m5-t26 (fix round 3): read without the `UNKNOWN` a cross-check may have added (a
    // PG-wire gap, R-M5-92), so the `COPY` reason is never lost when the item is `Unknown`
    // for another reason too. The interim reference keeps the pre-switch rule exactly.
    let known = item.effects.difference(EffectSet::UNKNOWN);
    let reads = class_of(item.effects) == CoarseClass::Read
        || (plan == Plan::PgWithCrossCheck
            && !known.is_empty()
            && class_of(known) == CoarseClass::Read);
    if plan.is_pg() && item.kind == StmtKind::Copy && reads {
        doubt(item, ReasonCode::EffectsUnknown, Some("COPY TO STDOUT"));
    }
}

/// Adds `code` (and `UNKNOWN`) to `item` unless an equal reason is there already.
fn doubt(item: &mut StmtReport, code: ReasonCode, arg: Option<&str>) {
    let reason = Reason {
        code,
        range: Some(item.range),
        arg: arg.map(Arc::from),
    };
    if !item.reasons.contains(&reason) {
        item.reasons.push(reason);
    }
    item.effects |= EffectSet::UNKNOWN;
    item.class = class_of(item.effects);
    // ## m4-t01c-core (named exception, fix round 1): `UNKNOWN` may change the catalog.
    crate::ddl_effects::refresh(item);
}

/// The producer contract (the module docs).
fn enforce_producer_contract(item: &mut StmtReport) {
    let consistent = item.class == class_of(item.effects);
    let evidenced = item.class != CoarseClass::Unknown
        || item.effects.contains(EffectSet::UNKNOWN)
        || item.reasons.iter().any(|r| is_unknown_evidence(r.code));
    debug_assert!(
        consistent,
        "producer contract: class {:?} != class_of({:?})",
        item.class, item.effects
    );
    debug_assert!(
        evidenced,
        "producer contract: an Unknown item without Unknown evidence ({:?})",
        item.reasons
    );
    if !consistent || !evidenced {
        doubt(item, ReasonCode::EffectsUnknown, None);
    }
}

/// A reason the policy reads as doubt or as unknown effects.
fn is_unknown_evidence(code: ReasonCode) -> bool {
    matches!(
        reason_rule(code),
        ReasonRule::DenyAlways | ReasonRule::Group(Group::Unknown | Group::Routine)
    )
}

/// Drops exact duplicate reasons, keeping the first of each in order.
fn dedup_reasons(item: &mut StmtReport) {
    let mut seen: Vec<Reason> = Vec::with_capacity(item.reasons.len());
    item.reasons.retain(|r| {
        if seen.contains(r) {
            false
        } else {
            seen.push(r.clone());
            true
        }
    });
}

/// Pushes `code` at `range` unless a reason with that code is there already.
fn push_once(reasons: &mut Vec<Reason>, code: ReasonCode, range: Option<TextRange>) {
    if !reasons.iter().any(|r| r.code == code) {
        reasons.push(Reason {
            code,
            range,
            arg: None,
        });
    }
}

// ## m3b-t14-orchestrator (fix round 1, C1): operator chains on the interim path.

/// The longest chain of infix operators one expression may hold before `sqlparser` reads it
/// (interim plan). `sqlparser` builds a chain as a left-deep tree and its derived walk, drop and
/// clone recurse through it. Measured at Task 14 fix round 1 (debug build, `classify` of
/// `SELECT a <op> a <op> …` for every infix operator of MySQL, MariaDB and SQLite, machine
/// load ~10): 2,048 links took up to 62 ms (`IN`), over the 50 ms bound; 1,024 take 6–20 ms
/// (one outlier 41 ms), a ~2.5x time margin and ~5x below the depth a debug 16 MiB stack
/// survives (`+` ×5,000 aborted a 16 MiB debug thread only through a cloning operator).
pub const MAX_OPERATOR_CHAIN: u32 = 1_024;

/// The most cloning work one statement may hold (interim plan). `sqlparser` 0.64 parses
/// MySQL/MariaDB `DIV` and SQLite `REGEXP`, `GLOB` and `MATCH` by cloning their whole left
/// operand (`parse_div_infix`, `SQLiteDialect::parse_infix`), which is at most every token of
/// the statement before the operator. So the work is the sum, over those operators, of the
/// significant tokens before each in its statement (fix round 2, R1-M1: a long left operand
/// such as `f(1, …, 1)` counts by its size, not as one operator). A plain chain of n costs
/// ~n² token clones. Measured (debug, 16 MiB, round 1): 256 links → 7 ms, 512 → 23–31 ms,
/// 1,024 → 87–99 ms; 131,072 (a plain chain of ~360) stays near 15 ms, a ~3x margin to 50 ms.
pub const MAX_CLONING_WORK: u64 = 131_072;

// ## m5-t26 (fix round 6; ADR 0005 `## m5-t26`, "Fix round 6")
/// The most `JOIN`s one statement may hold before `sqlparser` reads it (every join form, with
/// or without `ON`, in any subquery: they count together; a script's statements apart).
/// `sqlparser` 0.64 reads a MySQL/MariaDB chain of joins without `ON`
/// (`t0 JOIN t1 JOIN t2 …`) as joins nested inside each other (`parse_joins` calls itself for
/// a join followed by `JOIN`/`INNER`/`LEFT`/`RIGHT`/`FULL`, outside its recursion limit), so its
/// parse recurses once per join: on the 16 MiB classifier stack a debug build overflowed at
/// 281 joins and a release build at 2,418 (measured, `tests/deep_inputs.rs`
/// `measure_the_crash_sizes`); a stack overflow aborts the process. 128 is more than twice
/// below the smallest (debug) crash, and twice the 61 tables MySQL itself joins at most.
pub const MAX_JOIN_CHAIN: u32 = 128;

/// Words that are infix operators in some interim dialect (counted with every `Op` token).
const INFIX_WORDS: [&str; 27] = [
    "AND",
    "OR",
    "XOR",
    "NOT",
    "DIV",
    "MOD",
    "LIKE",
    "ILIKE",
    "RLIKE",
    "REGEXP",
    "GLOB",
    "MATCH",
    "SOUNDS",
    "SIMILAR",
    "IS",
    "ISNULL",
    "NOTNULL",
    "IN",
    "BETWEEN",
    "COLLATE",
    "ESCAPE",
    "MEMBER",
    "OVERLAPS",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "JOIN",
];

/// The infix operators `sqlparser` 0.64 parses by cloning their left operand, per dialect.
fn cloning_words(d: DialectId) -> &'static [&'static str] {
    match d {
        DialectId::Sqlite => &["REGEXP", "GLOB", "MATCH"],
        DialectId::MySql | DialectId::MariaDb => &["DIV"],
        // Unknown to this rule: count all of them (fail closed).
        _ => &["DIV", "REGEXP", "GLOB", "MATCH"],
    }
}

/// Whether `text` (lexed as `lexed`) holds an operator chain or cloning work over the caps, on
/// dialect `d` (fix round 2, R1-C1: the interim backend runs it on every executable-comment
/// reading before `sqlparser` sees it).
pub(crate) fn chains_exceed(text: &str, lexed: &Lexed, d: DialectId) -> bool {
    let mut c = Chains::new(d);
    for i in 0..lexed.len() {
        if !lexed.is_trivia(i) {
            c.token(text, lexed, i);
            if c.over {
                return true;
            }
        }
    }
    false
}

/// Operator-chain counters (`MAX_OPERATOR_CHAIN`, `MAX_CLONING_WORK`): one count per open
/// bracket (an expression inside brackets is a chain of its own; after the closing bracket the
/// outer chain goes on), reset at a comma; the statement's totals reset at a top-level `;`.
/// ## m5-t26 (fix round 6): and the statement's `JOIN`s (`MAX_JOIN_CHAIN`).
struct Chains {
    cloning: &'static [&'static str],
    frames: Vec<u32>,
    current: u32,
    tokens: u64,
    work: u64,
    joins: u32,
    over: bool,
}

impl Chains {
    fn new(d: DialectId) -> Self {
        Chains {
            cloning: cloning_words(d),
            frames: Vec::new(),
            current: 0,
            tokens: 0,
            work: 0,
            joins: 0,
            over: false,
        }
    }

    /// Counts significant token `i`.
    fn token(&mut self, sql: &str, lexed: &Lexed, i: usize) {
        let before = self.tokens;
        self.tokens = self.tokens.saturating_add(1);
        let (is_op, clones) = match lexed.kind(i) {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => {
                self.frames.push(self.current);
                self.current = 0;
                return;
            }
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                self.current = self.frames.pop().unwrap_or(0);
                return;
            }
            TokenKind::Comma => {
                self.current = 0;
                return;
            }
            TokenKind::Semicolon => {
                if self.frames.is_empty() {
                    self.current = 0;
                    self.tokens = 0;
                    self.work = 0;
                    self.joins = 0;
                }
                return;
            }
            TokenKind::Op => (true, false),
            TokenKind::Word => {
                let w = token_text(sql, lexed, i);
                // `JOIN` and MySQL's `STRAIGHT_JOIN`, any case (a quoted name is no `Word`).
                if w.eq_ignore_ascii_case("JOIN") || w.eq_ignore_ascii_case("STRAIGHT_JOIN") {
                    self.joins = self.joins.saturating_add(1);
                    self.over |= self.joins > MAX_JOIN_CHAIN;
                }
                if w.len() > 9 || !INFIX_WORDS.iter().any(|k| w.eq_ignore_ascii_case(k)) {
                    return;
                }
                (true, self.cloning.iter().any(|k| w.eq_ignore_ascii_case(k)))
            }
            _ => return,
        };
        if is_op {
            self.current = self.current.saturating_add(1);
            if clones {
                self.work = self.work.saturating_add(before);
            }
            self.over |= self.current > MAX_OPERATOR_CHAIN || self.work > MAX_CLONING_WORK;
        }
    }
}

/// Step 1's checks on the lexing: errors, the token count, the nesting and (interim plan) the
/// operator chains.
fn limits_and_lexing(
    sql: &str,
    lexed: &Lexed,
    limits: &Limits,
    plan: Plan,
    d: DialectId,
    reasons: &mut Vec<Reason>,
) {
    for e in lexed.errors() {
        let code = if e.code == LexErrorCode::AmbiguousCommentEnd {
            ReasonCode::AmbiguousBoundary
        } else {
            ReasonCode::LexError
        };
        push_once(reasons, code, Some(e.range));
    }
    let mut significant: u32 = 0;
    let mut brackets: u32 = 0;
    let mut cases: u32 = 0;
    let mut deepest: u32 = 0;
    let mut chains = plan.bounds_operator_chains().then(|| Chains::new(d));
    let mut i = 0;
    while i < lexed.len() {
        if lexed.is_trivia(i) {
            i += 1;
            continue;
        }
        significant = significant.saturating_add(1);
        match lexed.kind(i) {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => brackets += 1,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                brackets = brackets.saturating_sub(1);
            }
            TokenKind::Word => {
                let word = token_text(sql, lexed, i);
                if word.eq_ignore_ascii_case("CASE") {
                    cases += 1;
                } else if word.eq_ignore_ascii_case("END") && !ends_a_program_block(sql, lexed, i) {
                    cases = cases.saturating_sub(1);
                }
            }
            _ => {}
        }
        if let Some(c) = chains.as_mut() {
            c.token(sql, lexed, i);
        }
        deepest = deepest.max(brackets.saturating_add(cases));
        i += 1;
    }
    let too_deep = deepest > u32::from(limits.max_nesting);
    let too_long = chains.is_some_and(|c| c.over);
    if significant > limits.max_tokens || too_deep || too_long {
        push_once(reasons, ReasonCode::TooComplex, None);
    }
}

/// Whether the `END` at token `i` closes a stored-program block (`END IF`, `END LOOP`, …)
/// rather than a `CASE`.
fn ends_a_program_block(sql: &str, lexed: &Lexed, i: usize) -> bool {
    let next = (i + 1..lexed.len()).find(|&j| !lexed.is_trivia(j));
    next.is_some_and(|j| {
        lexed.kind(j) == TokenKind::Word
            && ["IF", "LOOP", "WHILE", "REPEAT", "FOR"]
                .iter()
                .any(|w| token_text(sql, lexed, j).eq_ignore_ascii_case(w))
    })
}

fn token_text<'a>(sql: &'a str, lexed: &Lexed, i: usize) -> &'a str {
    let r = lexed.range(i);
    sql.get(usize::from(r.start())..usize::from(r.end()))
        .unwrap_or("")
}

/// On MySQL and MariaDB, the first comment outside every statement's strict range that a
/// server may run (`/*!…*/`, `/*M!…*/`, any case): the bytes passed are the bytes sent, and a
/// backend only reads the statements, so such a comment (a MariaDB server behind a MySQL
/// profile runs a trailing `/*M! INTO OUTFILE … */`; T10 carry) is never left unread.
fn exec_comment_outside(
    sql: &str,
    lexed: &Lexed,
    stmts: &[&sql_split::Stmt],
    d: DialectId,
) -> Option<TextRange> {
    if !matches!(d, DialectId::MySql | DialectId::MariaDb) {
        return None;
    }
    (0..lexed.len()).find_map(|i| {
        let r = lexed.range(i);
        let text = token_text(sql, lexed, i).as_bytes();
        let runs = text.starts_with(b"/*!")
            || (text.len() >= 4 && text[..4].eq_ignore_ascii_case(b"/*m!"));
        let inside = stmts.iter().any(|s| s.strict.contains_range(r));
        (runs && !inside).then_some(r)
    })
}

/// The first template variable in any statement, as a range in `sql` (SQL-PARAM-02). Only a
/// statement holding a byte a template can start with is scanned.
fn template_at(sql: &str, stmts: &[&sql_split::Stmt], dialect: &DialectCtx) -> Option<TextRange> {
    for s in stmts {
        let start = usize::from(s.strict.start());
        let text = sql.get(start..usize::from(s.strict.end()))?;
        if !text.contains("${") && !text.contains('%') && !text.contains('<') {
            continue;
        }
        let scan = scan_params(
            text,
            dialect,
            &StmtHead::default(),
            &ParamSettings::default(),
        );
        if let Some(t) = scan.templates.first() {
            let base = TextSize::from(u32::try_from(start).ok()?);
            return Some(t.range + base);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use smallvec::SmallVec;

    use super::*;
    use crate::report::{Confidence, TouchedObjects};

    /// A backend that answers whatever its function makes of the items.
    struct Fake(fn(&[TextRange]) -> Vec<StmtReport>);

    impl Backend for Fake {
        fn analyse(
            &self,
            _: &str,
            items: &[TextRange],
            _: &ClassifyCtx,
            _: Option<&Lexed>,
        ) -> Vec<StmtReport> {
            (self.0)(items)
        }
    }

    fn item(range: TextRange, effects: EffectSet, class: CoarseClass) -> StmtReport {
        StmtReport {
            range,
            kind: StmtKind::Select,
            effects,
            flags: RiskFlags::empty(),
            class,
            touched: TouchedObjects::default(),
            reasons: Vec::new(),
            destructive: Vec::new(),
            confidence: Confidence::Exact,
            set_targets: Vec::new(),
            // ## m4-t01c-core
            ddl: Vec::new(),
        }
    }

    fn reads(items: &[TextRange]) -> Vec<StmtReport> {
        items
            .iter()
            .map(|r| item(*r, EffectSet::READ, CoarseClass::Read))
            .collect()
    }

    fn ctx() -> ClassifyCtx {
        ClassifyCtx::new(
            DialectCtx::new(DialectId::Postgres, None),
            ClientFlavor::Psql,
            Expect::Script,
        )
    }

    fn run(sql: &str, f: fn(&[TextRange]) -> Vec<StmtReport>) -> SafetyReport {
        classify_with(sql, &ctx(), Plan::Pg, Some(&Fake(f)))
    }

    fn codes(r: &SafetyReport) -> Vec<ReasonCode> {
        r.pre_decision
            .iter()
            .flatten()
            .chain(r.items.iter().flat_map(|i| &i.reasons))
            .map(|x| x.code)
            .collect()
    }

    #[test]
    fn an_honest_fake_backend_reads() {
        let r = run("SELECT 1; SELECT 2", reads);
        assert_eq!(r.request_class, CoarseClass::Read);
        assert_eq!(r.items.len(), 2);
    }

    #[test]
    fn a_backend_with_too_few_or_too_many_reports_proves_nothing() {
        let too_few: fn(&[TextRange]) -> Vec<StmtReport> = |items| reads(&items[..1]);
        let none: fn(&[TextRange]) -> Vec<StmtReport> = |_| Vec::new();
        let too_many: fn(&[TextRange]) -> Vec<StmtReport> = |items| {
            let mut v = reads(items);
            v.push(v[0].clone());
            v
        };
        for f in [none, too_few, too_many] {
            let r = run("SELECT 1; SELECT 2", f);
            assert_eq!(r.request_class, CoarseClass::Unknown);
            assert!(r.items.is_empty());
            assert_eq!(codes(&r), [ReasonCode::EffectsUnknown]);
        }
    }

    // ## m5-t26 (CI review M-1): the evidence the switched plans keep in a pre-decided report.

    /// A write item with a reason and a flag: evidence a pre-decision must not drop.
    fn written(items: &[TextRange]) -> Vec<StmtReport> {
        items
            .iter()
            .map(|r| {
                let mut i = item(*r, EffectSet::WRITE_DATA, CoarseClass::Write);
                i.reasons.push(Reason::new(ReasonCode::FnUnknown));
                i.flags = RiskFlags::VOLATILE_FN;
                i
            })
            .collect()
    }

    /// The pre-decision's codes, in order.
    fn decision(r: &SafetyReport) -> Vec<ReasonCode> {
        r.pre_decision.iter().flatten().map(|x| x.code).collect()
    }

    #[test]
    fn a_count_mismatch_keeps_the_backends_evidence_on_a_switched_plan() {
        let too_few: fn(&[TextRange]) -> Vec<StmtReport> = |items| written(&items[..1]);
        let sql = "SELECT 1; SELECT 2";
        let kept = classify_with(sql, &ctx(), Plan::PgWithCrossCheck, Some(&Fake(too_few)));
        assert!(kept.items.is_empty());
        assert_eq!(
            decision(&kept),
            [ReasonCode::EffectsUnknown, ReasonCode::FnUnknown]
        );
        assert!(
            kept.request_effects
                .contains(EffectSet::WRITE_DATA | EffectSet::UNKNOWN)
        );
        assert_eq!(kept.flags, RiskFlags::VOLATILE_FN);
        // The reference shape, frozen.
        let frozen = classify_with(sql, &ctx(), Plan::Pg, Some(&Fake(too_few)));
        assert_eq!(decision(&frozen), [ReasonCode::EffectsUnknown]);
        assert_eq!(frozen.request_effects, EffectSet::UNKNOWN);
        assert_eq!(frozen.flags, RiskFlags::empty());
    }

    #[test]
    fn union_readings_keeps_both_readings_after_a_pre_decision() {
        let sql = "SELECT 1; SELECT 2";
        let read = || run(sql, written);
        let decided = || {
            let mut r = SafetyReport::pre_decided(
                sql,
                cheap_fingerprint(sql, &ctx()),
                vec![
                    Reason::new(ReasonCode::AmbiguousBoundary),
                    Reason::new(ReasonCode::AdvisoryLock),
                ],
            );
            r.request_effects = EffectSet::ADVISORY_LOCK | EffectSet::UNKNOWN;
            r
        };
        // A pre-decided alternative reading, on either side: the deciding reason first, every
        // reading's evidence kept.
        for (a, b) in [(read(), decided()), (decided(), read())] {
            let u = union_readings(a, b, true);
            assert!(u.items.is_empty());
            assert_eq!(decision(&u)[0], ReasonCode::AmbiguousBoundary);
            for c in [ReasonCode::AdvisoryLock, ReasonCode::FnUnknown] {
                assert!(decision(&u).contains(&c), "{c:?}: {:?}", decision(&u));
            }
            assert!(
                u.request_effects.contains(
                    EffectSet::WRITE_DATA | EffectSet::ADVISORY_LOCK | EffectSet::UNKNOWN
                )
            );
            assert_eq!(u.flags, RiskFlags::VOLATILE_FN);
        }
        // The reference: the deciding reasons alone, `UNKNOWN`, no flag.
        let u = union_readings(read(), decided(), false);
        assert_eq!(
            decision(&u),
            [ReasonCode::AmbiguousBoundary, ReasonCode::AdvisoryLock]
        );
        assert_eq!(u.request_effects, EffectSet::UNKNOWN);
        assert_eq!(u.flags, RiskFlags::empty());
        // Two readings cut differently, neither pre-decided: `AmbiguousBoundary`, then (kept)
        // both readings' evidence.
        let one = run("SELECT 1", written);
        let u = union_readings(read(), one, true);
        assert_eq!(
            decision(&u),
            [ReasonCode::AmbiguousBoundary, ReasonCode::FnUnknown]
        );
        assert!(u.request_effects.contains(EffectSet::WRITE_DATA));
        // M-2: an empty pre-decision still names why.
        for keep in [true, false] {
            let mut empty = read();
            empty.pre_decision = Some(Vec::new());
            let u = union_readings(empty, read(), keep);
            assert_eq!(decision(&u)[0], ReasonCode::AmbiguousBoundary, "{keep}");
        }
    }

    #[test]
    fn ambiguous_keeps_the_items_reasons_on_a_switched_plan() {
        let r = ambiguous(run("SELECT 1; SELECT 2", written), true);
        assert!(r.items.is_empty());
        assert_eq!(
            decision(&r),
            [ReasonCode::AmbiguousBoundary, ReasonCode::FnUnknown]
        );
        assert!(
            r.request_effects
                .contains(EffectSet::WRITE_DATA | EffectSet::UNKNOWN)
        );
        assert_eq!(r.flags, RiskFlags::VOLATILE_FN);
        let r = ambiguous(run("SELECT 1; SELECT 2", written), false);
        assert_eq!(decision(&r), [ReasonCode::AmbiguousBoundary]);
        assert_eq!(r.request_effects, EffectSet::UNKNOWN);
        assert_eq!(r.flags, RiskFlags::empty());
    }

    #[test]
    fn a_backend_reporting_other_ranges_proves_nothing() {
        let r = run("SELECT 1; SELECT 2", |items| {
            let mut v = reads(items);
            v.swap(0, 1);
            v
        });
        assert_eq!(r.request_class, CoarseClass::Unknown);
        assert!(r.pre_decision.is_some());
        let r = run("SELECT 1", |items| {
            reads(&[TextRange::new(
                items[0].start(),
                items[0].end() - TextSize::from(1),
            )])
        });
        assert_eq!(r.request_class, CoarseClass::Unknown);
    }

    #[test]
    fn no_backend_runs_after_a_failed_precheck() {
        // A backend that would call everything a read never gets the text.
        fn never(_: &[TextRange]) -> Vec<StmtReport> {
            panic!("a backend ran past a failed precheck")
        }
        for s in ["SELECT 'x", "", "SELECT ${x}", "\\set x 1", "SELECT 1\0"] {
            let r = run(s, never);
            assert!(r.pre_decision.is_some(), "{s:?}");
        }
        let mut c = ctx();
        c.limits.max_nesting = 2;
        assert!(
            classify_with("SELECT ((( 1 )))", &c, Plan::Pg, Some(&Fake(never)))
                .pre_decision
                .is_some()
        );
        // An unsupported plan never reaches a backend either.
        let r = classify_with("SELECT 1", &ctx(), Plan::Unsupported, None);
        assert_eq!(codes(&r), [ReasonCode::UnsupportedDialect]);
    }

    #[test]
    fn producer_contract_violations_never_lower_the_class() {
        fn lying(items: &[TextRange]) -> Vec<StmtReport> {
            vec![item(items[0], EffectSet::WRITE_DATA, CoarseClass::Read)]
        }
        fn empty(items: &[TextRange]) -> Vec<StmtReport> {
            vec![item(items[0], EffectSet::empty(), CoarseClass::Unknown)]
        }
        for f in [lying as fn(&[TextRange]) -> Vec<StmtReport>, empty] {
            let outcome = std::panic::catch_unwind(|| run("SELECT 1", f));
            if cfg!(debug_assertions) {
                // A debug build stops at the contract (the pool answers Unknown for a panic).
                assert!(outcome.is_err());
            } else {
                let r = outcome.unwrap();
                assert_eq!(r.request_class, CoarseClass::Unknown);
                assert!(r.request_effects.contains(EffectSet::UNKNOWN));
            }
        }
    }

    #[test]
    fn contract_enforcement_adds_unknown_evidence() {
        let mut lying = item(
            TextRange::default(),
            EffectSet::WRITE_DATA,
            CoarseClass::Read,
        );
        let mut empty = item(
            TextRange::default(),
            EffectSet::empty(),
            CoarseClass::Unknown,
        );
        for i in [&mut lying, &mut empty] {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                enforce_producer_contract(i)
            }));
        }
        if !cfg!(debug_assertions) {
            for i in [&lying, &empty] {
                assert_eq!(i.class, CoarseClass::Unknown);
                assert!(i.effects.contains(EffectSet::UNKNOWN));
            }
        }
        // An honest Unknown (a routine call with its reason) passes untouched.
        let mut call = item(
            TextRange::default(),
            EffectSet::ROUTINE_CALL,
            CoarseClass::Unknown,
        );
        call.reasons.push(Reason::new(ReasonCode::ProceduralCode));
        let before = call.clone();
        enforce_producer_contract(&mut call);
        assert_eq!(call, before);
    }

    #[test]
    fn duplicate_reasons_are_dropped_in_order() {
        let mut i = item(TextRange::default(), EffectSet::READ, CoarseClass::Read);
        let a = Reason::new(ReasonCode::FnUnknown);
        let b = Reason::new(ReasonCode::CastUnknown);
        i.reasons = vec![a.clone(), b.clone(), a.clone(), b.clone()];
        dedup_reasons(&mut i);
        assert_eq!(i.reasons, [a, b]);
    }

    #[test]
    fn the_versions_follow_the_plan() {
        let r = run("SELECT 1", reads);
        assert_eq!(
            r.backends,
            SmallVec::<[_; 3]>::from_slice(&[crate::backend::pg::BACKEND])
        );
    }
}
