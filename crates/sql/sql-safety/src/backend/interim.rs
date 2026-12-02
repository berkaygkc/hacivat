//! The interim backend for MySQL, MariaDB and SQLite (Task 10; R-M3-54): `sqlparser`'s derived
//! `Visit`, unioned with the lexer pre-scan. Combine rule `MostDangerousOfAll { deny_if_any_fails:
//! true }` (`alg/11` :66).
//!
//! For each statement range:
//!
//! 1. **Lex** it with our lexer. A lexing error is `LexError`; an `AmbiguousCommentEnd` comment
//!    is read both ways and is `AmbiguousBoundary` (ledger 126/138).
//! 2. **Threshold views.** Each executable comment (`/*!…*/`; MariaDB also `/*M!…*/`) is read
//!    active (its markers blanked, its body code) and inactive (blanked whole) at every version
//!    threshold: with `k` distinct gate versions there are `k + 1` readings, and an unversioned
//!    comment is always active. An ambiguous end doubles the active readings (the skipped and
//!    the running end). Blanking keeps every byte offset. More than
//!    `Limits.max_exec_comment_views` (16) readings is `TooComplex`. Any executable comment
//!    sets `EXEC_COMMENT` with `ExecutableComment` (the gate's `Unknown`, D-058).
//! 3. **Each view** is lexed again and tokenized by `sqlparser`; the two must agree on which
//!    bytes are code, quoted text or trivia, and on every quoted token's extent (spans mapped
//!    from `sqlparser`'s line and character column through [`LineIndex`]), else
//!    `ParserDisagreement`. Both must count the same statements (else `ParserDisagreement`;
//!    more than one is `MultiStatement`). The pre-scan inventory runs on the view. Then the
//!    view must parse in strict mode (`MySqlDialect` for MySQL and MariaDB, `SQLiteDialect`;
//!    recursion limit 50): a failure is `ParseError` (`TooComplex` at the limit), except the
//!    narrow `SHOW`/`DESCRIBE`/`EXPLAIN` grammars (P-M3b-35) and SQLite's `PRAGMA` grammar.
//! 4. The **walk** (derived `Visit`) maps every statement, top-level or nested, through
//!    `data/<engine>/statements.toml`, and adds locking clauses, `INTO`, data-modifying CTEs,
//!    `EXPLAIN ANALYZE`, every function call (SAFE-03, `lookup_fn` then the allowlist and the
//!    catalog), touched objects and the SAFE-07 destructive patterns.
//! 5. **Union** over the views: effects, flags, reasons, destructive patterns and targets; the
//!    kind of the most critical view. Any doubt code (`reason_rule` `DenyAlways` or the
//!    `unknown` group) adds `UNKNOWN` and makes the class `Unknown`: the class field is never
//!    the only carrier of an Unknown outcome (the T4 producer contract).
//!
//! No `sqlparser` type leaves this module: the public items take and give `sql-safety` types.

use std::collections::HashSet;

use smallvec::smallvec;
use sql_dialect::{DialectId, lex_profile};
use sql_lexer::{LexState, Lexed, TokenKind, lex};
use sql_split::SplitMode;
use sql_text::{LineIndex, TextRange};
use sqlparser::ast::Visit;
use sqlparser::parser::ParserError;
use sqlparser::tokenizer::Tokenizer;

use super::Backend;
use super::prescan::{self, Acc, Describe, Toks, range_of};
use crate::classify::{ClassifyCtx, Expect};
use crate::destructive::DestructiveReason;
use crate::effects::{CoarseClass, EffectSet, class_of};
use crate::gate_class::gate_class;
use crate::policy::{Group, ReasonRule, reason_rule};
use crate::reason::{Reason, ReasonCode};
use crate::report::{BackendVersion, Confidence, SafetyReport, StmtKind, StmtReport, merge};
// ## m5-t23: the `sqlparser` reading and the threshold views, moved out of this module (C2).
pub(crate) use super::second_opinion::SQLPARSER;
use super::second_opinion::{Walk, agreement, mysql_dml_as_parsed, parse, sql_dialect_for};
use crate::views::{MAX_READING_BYTES, blank, statement_views, supported};

/// The lexer pre-scan's version (`prescan`), recorded in `SafetyReport.backends`.
pub(crate) const PRESCAN: BackendVersion = BackendVersion {
    name: "lexer-prescan",
    version: "1",
};

/// How deep a narrow `EXPLAIN` may nest before the inner statement is not classified.
const MAX_EXPLAIN_DEPTH: u8 = 2;

/// The interim backend (R-M3-54): MySQL and MariaDB through `MySqlDialect`, SQLite through
/// `SQLiteDialect`; every other dialect is `UnsupportedDialect`.
pub(crate) struct InterimBackend;

// ## m3b-t14-orchestrator (named exception, T10 C1 carry): a statement that is the whole text
// (one unit, the exec path) reads the orchestrator's lexing instead of lexing again.
impl Backend for InterimBackend {
    fn analyse(
        &self,
        sql: &str,
        items: &[TextRange],
        ctx: &ClassifyCtx,
        lexed: Option<&Lexed>,
    ) -> Vec<StmtReport> {
        let whole =
            |r: &TextRange| usize::from(r.start()) == 0 && usize::from(r.end()) == sql.len();
        // ## m3b-t20-differential (named exception): one reading budget for the request.
        let budget = std::cell::Cell::new(MAX_READING_BYTES);
        items
            .iter()
            .map(|r| analyse_stmt(sql, *r, ctx, lexed.filter(|_| whole(r)), &budget))
            .collect()
    }
}

// ---------------------------------------------------------------------------------------------
// The Task 10 harness

/// Classifies `sql` with the interim backend alone: the splitter's statements (execution mode)
/// each analysed, an uncertain boundary or more statements than `ctx.expect` allows marked
/// `Unknown`, merged as `classify` merges. Task 10's tests and corpus run through it; Task 14's
/// [`crate::classify`] is the production entry and supersedes it (it adds the limits, the
/// templates and the per-dialect plan).
// ## m3b-t14-orchestrator (named exception, fix round 1, I2): the harness runs on a classifier
// stack too (it has no L0 limits, so its trees can be deeper than `classify`'s).
pub fn classify_interim(sql: &str, ctx: &ClassifyCtx) -> SafetyReport {
    crate::classify::on_classifier_stack(
        || classify_interim_here(sql, ctx),
        || crate::classify::unknown_report(sql, ctx, ReasonCode::EffectsUnknown),
    )
}

fn classify_interim_here(sql: &str, ctx: &ClassifyCtx) -> SafetyReport {
    let fingerprint = sql_split::hv_norm1(sql, &ctx.dialect);
    let decided = |code: ReasonCode| {
        let mut r = SafetyReport::pre_decided(sql, fingerprint.clone(), vec![Reason::new(code)]);
        r.dialect = Some(ctx.dialect.id);
        r.backends = smallvec![SQLPARSER, PRESCAN];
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
    // The strict range is the text sent (no leading comments, no terminator): classification
    // sees exactly the bytes sent (`alg/13` :150).
    let ranges: Vec<TextRange> = stmts.iter().map(|s| s.strict).collect();
    let mut items = InterimBackend.analyse(sql, &ranges, ctx, None);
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
        backends: smallvec![SQLPARSER, PRESCAN],
        pre_decision: None,
        classified_len: u32::try_from(sql.len()).unwrap_or(u32::MAX),
        classified_hash: crate::fingerprint::classified_hash(sql),
        dialect: Some(ctx.dialect.id),
    }
}

fn mark_unknown(item: &mut StmtReport, code: ReasonCode) {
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
// One statement

// ## m3b-t14-orchestrator (named exception, T10 C1 carry): `pre`, when given, is `text`'s
// lexing (the statement is the whole text the orchestrator lexed).
fn analyse_stmt(
    sql: &str,
    range: TextRange,
    ctx: &ClassifyCtx,
    pre: Option<&Lexed>,
    budget: &std::cell::Cell<usize>,
) -> StmtReport {
    let start = usize::from(range.start());
    let end = usize::from(range.end()).min(sql.len());
    let text = sql.get(start..end).unwrap_or("");
    let mut base = Acc::default();
    let views = statement_views(text, ctx, &mut base, pre, budget);
    let outs: Vec<Acc> = match views {
        Some((views, lexed)) => {
            if views.len() > 1 {
                base.conservative = true;
            }
            // The one reading of a statement without executable comments is its text: its
            // lexing is reused.
            let same = views.len() == 1 && views[0] == text;
            views
                .iter()
                .map(|v| analyse_view(v, ctx, 0, same.then_some(&*lexed)))
                .collect()
        }
        None => Vec::new(),
    };
    finalize(range, text, base, outs)
}

// ---------------------------------------------------------------------------------------------
// One view

/// One reading; `pre` is its lexing when the caller has it (the reading is the statement).
fn analyse_view(view: &str, ctx: &ClassifyCtx, depth: u8, pre: Option<&Lexed>) -> Acc {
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
    if !lexed.errors().is_empty() {
        acc.doubt(ReasonCode::LexError, Some(lexed.errors()[0].range));
        return acc;
    }
    if (0..lexed.len()).any(|i| lexed.kind(i) == TokenKind::ExecutableComment) {
        // An executable comment inside a body: a reading this backend does not follow.
        acc.doubt(ReasonCode::TooComplex, whole);
        return acc;
    }
    // ## m3b-t14-orchestrator (named exception, fix round 2, R1-C1): an executable comment's
    // body is one token to the orchestrator's L0; in a reading it is code, so the operator-chain
    // caps run here, on every reading, before `sqlparser` sees it.
    if crate::classify::chains_exceed(view, lexed, d) {
        acc.doubt(ReasonCode::TooComplex, whole);
        return acc;
    }
    prescan::lexical(&t, d, &mut acc);
    let dialect = sql_dialect_for(d);
    // One tokenization serves the agreement check and the parse.
    let tokens = Tokenizer::new(dialect, view)
        .with_unescape(false)
        .tokenize_with_location();
    let agreed = match &tokens {
        Ok(tokens) => agreement(view, lexed, tokens),
        // Our lexer read the view without an error; a tokenizer that cannot disagrees.
        Err(_) => Err(ReasonCode::ParserDisagreement),
    };
    if let Err(code) = agreed {
        acc.doubt(code, whole);
    }
    prescan::inventory(&t, ctx, &mut acc);
    prescan::hints(&t, d, &mut acc);
    if d == DialectId::Sqlite && t.is(0, "PRAGMA") {
        // SQLite's `PRAGMA` grammar decides (sqlparser rejects `PRAGMA table_info(t)`).
        prescan::pragma(&t, &mut acc);
        if count_statements(&t) != 1 {
            acc.doubt(ReasonCode::MultiStatement, whole);
        }
        return acc;
    }
    if d != DialectId::Sqlite && t.is(0, "SET") {
        prescan::set_statement(&t, &mut acc);
    }
    let ours = count_statements(&t);
    // ## m3b-t26-prod-unlock (named exception, T26 carry MUST 1): MySQL/MariaDB's multi-table
    // `UPDATE a, b SET …` is read as `UPDATE a CROSS JOIN b SET …` (the same table reference to
    // the server), so it gets real targets instead of an unparsed `Unknown`; the `UPDATE` and
    // `DELETE` modifiers are never read as a table (`mysql_dml_as_parsed`).
    let mut comma_joins = Vec::new();
    let parsed = match tokens {
        Ok(tokens) => {
            let tokens = if d == DialectId::Sqlite {
                tokens
            } else {
                let (tokens, joins) = mysql_dml_as_parsed(tokens);
                comma_joins = joins;
                tokens
            };
            parse(tokens, dialect)
        }
        Err(e) => Err(ParserError::TokenizerError(e.to_string())),
    };
    match parsed {
        Ok(stmts) => {
            if stmts.len() != ours {
                acc.doubt(ReasonCode::ParserDisagreement, whole);
            }
            if stmts.len() > 1 || ours > 1 {
                acc.doubt(ReasonCode::MultiStatement, whole);
            }
            let mut walk = Walk::new(ctx, whole, &mut acc);
            walk.comma_joins = comma_joins;
            // ## m3c-p2-07 (fix round 3)
            walk.view = Some((view, LineIndex::new(view)));
            for s in &stmts {
                let _ = s.visit(&mut walk);
            }
            // ## m4-t06-ddl-effects: the catalog effects of each top-level statement, after
            // the walk (no verdict field reads them).
            for s in &stmts {
                acc.ddl
                    .extend(crate::backend::ddl_effects::interim::effects(s, d));
            }
        }
        Err(ParserError::RecursionLimitExceeded) => acc.doubt(ReasonCode::TooComplex, whole),
        Err(_) => narrow(view, &t, ctx, depth, &mut acc),
    }
    acc
}

/// The narrow read grammars (P-M3b-35) for a view `sqlparser` rejected; else `ParseError`.
fn narrow(view: &str, t: &Toks<'_>, ctx: &ClassifyCtx, depth: u8, acc: &mut Acc) {
    let whole = t.whole();
    let mysql = ctx.dialect.id != DialectId::Sqlite;
    if mysql && prescan::narrow_show(t) {
        acc.kind = Some(StmtKind::Show);
        acc.effects |= EffectSet::READ;
        return;
    }
    let inner_at = match prescan::narrow_describe(t) {
        Describe::Table if mysql => {
            acc.kind = Some(StmtKind::Show);
            acc.effects |= EffectSet::READ;
            return;
        }
        Describe::Explain(at) => Some(at),
        _ => prescan::narrow_explain(t),
    };
    // ## m3b-t28-matrix (named exception, T28 review M1 ruling): MariaDB's `ANALYZE <dml>`
    // (a data change) runs its statement (it is MariaDB's EXPLAIN ANALYZE, with no rollback). It is classified
    // as the inner statement itself, so it is gated exactly like the bare DML (never the D-062
    // wrap, never `Unknown`). `ANALYZE SELECT`, `ANALYZE FORMAT=…` and anything else stay
    // `ParseError`.
    if inner_at.is_none()
        && ctx.dialect.id == DialectId::MariaDb
        && depth < MAX_EXPLAIN_DEPTH
        && let Some(at) = mariadb_analyze_inner(t)
    {
        let mut bytes = view.as_bytes().to_vec();
        blank(&mut bytes, 0, at);
        let Ok(inner) = String::from_utf8(bytes) else {
            acc.doubt(ReasonCode::ParseError, whole);
            return;
        };
        let inner = analyse_view(&inner, ctx, depth + 1, None);
        acc.absorb(inner);
        return;
    }
    match inner_at {
        Some(at) if mysql && depth < MAX_EXPLAIN_DEPTH => {
            let mut bytes = view.as_bytes().to_vec();
            blank(&mut bytes, 0, at);
            let Ok(inner) = String::from_utf8(bytes) else {
                acc.doubt(ReasonCode::ParseError, whole);
                return;
            };
            let inner = analyse_view(&inner, ctx, depth + 1, None);
            acc.absorb(inner);
            acc.kind = Some(StmtKind::Explain { analyze: false });
            acc.effects |= EffectSet::READ;
        }
        _ => acc.doubt(ReasonCode::ParseError, whole),
    }
}

// ## m3b-t28-matrix (named exception, T28 review M1 ruling)
/// Where the data change of a MariaDB `ANALYZE <dml>` starts (`ANALYZE INSERT|UPDATE|DELETE|
/// REPLACE …`), `None` for any other `ANALYZE`. `ANALYZE SELECT` stays T10's MariaDB-only form
/// (never a read).
fn mariadb_analyze_inner(t: &Toks<'_>) -> Option<usize> {
    const INNER: [&str; 4] = ["INSERT", "UPDATE", "DELETE", "REPLACE"];
    (t.is(0, "ANALYZE") && t.is_any(1, &INNER)).then(|| t.start(1))
}

/// Statements in a view by our lexer: segments between top-level `;` holding a token.
fn count_statements(t: &Toks<'_>) -> usize {
    let mut count = 0;
    let mut open = false;
    for j in 0..t.len() {
        if t.kind(j) == Some(TokenKind::Semicolon) {
            open = false;
        } else if !open {
            open = true;
            count += 1;
        }
    }
    count
}

// ---------------------------------------------------------------------------------------------
// The statement's report

fn finalize(range: TextRange, text: &str, base: Acc, outs: Vec<Acc>) -> StmtReport {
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

#[cfg(test)]
mod tests {
    // ## m5-t23: the names the moved blocks imported.
    use sql_dialect::DialectCtx;
    use sql_ident::QualifiedName;

    use super::*;
    use crate::destructive::DestructiveKind;
    use crate::effects::RiskFlags;
    use crate::report::ObjectKind;

    // ## m3b-t28-matrix (named exception, T28 review M1 ruling)
    /// MariaDB's `ANALYZE <dml>` runs its statement: it is classified exactly as the bare
    /// statement (kind, effects, class, destructive patterns), never `Unknown` and never an
    /// `EXPLAIN ANALYZE`. On MySQL (no such statement) and for other `ANALYZE` forms
    /// (`ANALYZE SELECT`, `FORMAT=`) nothing changes: they stay `Unknown`.
    #[test]
    fn mariadb_analyze_dml_is_the_dml_itself() {
        let ctx = |d| {
            ClassifyCtx::new(
                DialectCtx::new(d, None),
                sql_dialect::ClientFlavor::None,
                crate::Expect::SingleStatement,
            )
        };
        let maria = ctx(DialectId::MariaDb);
        let shape = |r: &SafetyReport| {
            let s = &r.items[0];
            (
                s.kind,
                s.effects,
                s.class,
                r.request_class,
                s.destructive.iter().map(|d| d.kind).collect::<Vec<_>>(),
                s.flags.contains(RiskFlags::EXPLAIN_ANALYZE),
            )
        };
        for inner in [
            "DELETE FROM t WHERE a > 0",
            "DELETE FROM t",
            "UPDATE t SET a = 1 WHERE a > 0",
            "UPDATE t SET a = 1",
            "INSERT INTO t VALUES (1)",
            "REPLACE INTO t VALUES (1)",
        ] {
            let bare = classify_interim(inner, &maria);
            let analyzed = classify_interim(&format!("ANALYZE {inner}"), &maria);
            assert_eq!(shape(&analyzed), shape(&bare), "ANALYZE {inner}");
            assert_ne!(
                analyzed.request_class,
                CoarseClass::Unknown,
                "ANALYZE {inner}"
            );
            assert!(!shape(&analyzed).5, "ANALYZE {inner}: never the D-062 wrap");
        }
        let w = classify_interim("ANALYZE DELETE FROM t WHERE a > 0", &maria);
        assert!(w.items[0].effects.contains(EffectSet::WRITE_DATA));
        // Other forms stay as they were: MySQL has no `ANALYZE <dml>`, and `FORMAT=JSON` is
        // not followed.
        for (d, sql) in [
            (DialectId::MySql, "ANALYZE DELETE FROM t WHERE a > 0"),
            (
                DialectId::MariaDb,
                "ANALYZE FORMAT=JSON DELETE FROM t WHERE a > 0",
            ),
            (DialectId::MariaDb, "ANALYZE SELECT a FROM t"),
        ] {
            let r = classify_interim(sql, &ctx(d));
            assert_eq!(r.request_class, CoarseClass::Unknown, "{d:?} {sql}");
        }
    }

    // ## m3b-t28-matrix (named exception, T28 fix round 1 finding)
    /// A multi-table `DELETE` names every table it deletes from as a target of its unbounded
    /// pattern (MySQL and MariaDB, both spellings); a single-table one is unchanged.
    #[test]
    fn multi_table_delete_targets_every_table() {
        for d in [DialectId::MySql, DialectId::MariaDb] {
            let ctx = ClassifyCtx::new(
                DialectCtx::new(d, None),
                sql_dialect::ClientFlavor::None,
                crate::Expect::SingleStatement,
            );
            let targets = |sql: &str| -> Vec<String> {
                let r = classify_interim(sql, &ctx);
                r.items
                    .iter()
                    .flat_map(|s| &s.destructive)
                    .filter(|x| x.kind == DestructiveKind::NoWhere)
                    .filter_map(|x| x.target.as_ref().map(|t| format!("{:?}", t.name)))
                    .collect()
            };
            for sql in [
                "DELETE a, b FROM a JOIN b ON a.x = b.x",
                "DELETE FROM a, b USING a JOIN b ON a.x = b.x",
            ] {
                assert_eq!(targets(sql).len(), 2, "{d:?} {sql}: {:?}", targets(sql));
            }
            assert_eq!(targets("DELETE FROM a").len(), 1, "{d:?}");
            assert_eq!(
                targets("DELETE a FROM a JOIN b ON a.x = b.x").len(),
                1,
                "{d:?}"
            );
        }
    }

    // ## m3b-t26-prod-unlock (named exception, T26 carry MUST 1)
    /// The tables an `UPDATE` changes are its targets: a joined or comma `UPDATE` names the
    /// `SET` tables (an unqualified column, every listed table); the MySQL modifiers are never a
    /// table; the comma form parses (not `Unknown`) and its commas are no missing `ON`.
    #[test]
    fn update_targets_are_the_tables_that_change() {
        for d in [DialectId::MySql, DialectId::MariaDb] {
            let ctx = ClassifyCtx::new(
                DialectCtx::new(d, None),
                sql_dialect::ClientFlavor::None,
                crate::Expect::SingleStatement,
            );
            let names = |sql: &str| -> (Vec<String>, Vec<String>, Vec<DestructiveKind>) {
                let r = classify_interim(sql, &ctx);
                assert_ne!(r.request_class, CoarseClass::Unknown, "{d:?} {sql}: {r:?}");
                let text = |n: &QualifiedName| {
                    n.parts
                        .iter()
                        .map(|p| p.text.to_string())
                        .collect::<Vec<_>>()
                        .join(".")
                };
                let s = &r.items[0];
                (
                    s.destructive
                        .iter()
                        .filter(|x| x.kind == DestructiveKind::NoWhere)
                        .filter_map(|x| x.target.as_ref().map(|t| text(&t.name)))
                        .collect(),
                    s.touched.writes.iter().map(|w| text(&w.name)).collect(),
                    s.destructive.iter().map(|x| x.kind).collect(),
                )
            };
            for (sql, want) in [
                ("UPDATE a JOIN b ON a.id = b.id SET b.y = 2", &["b"][..]),
                (
                    "UPDATE a AS x JOIN b AS z ON x.id = z.id SET z.y = 2",
                    &["b"],
                ),
                (
                    "UPDATE a JOIN b ON a.id = b.id SET a.x = 1, b.y = 2",
                    &["a", "b"],
                ),
                ("UPDATE a JOIN b ON a.id = b.id SET y = 2", &["a", "b"]),
                ("UPDATE a, b SET b.y = 2", &["b"]),
                ("UPDATE a, b SET y = 2", &["a", "b"]),
                // (fix round 1: `UPDATE a, b SET q.y = 2`, a qualifier naming no table, is a doubt
                // now, `production_names_are_the_tables_that_change`.)
                ("UPDATE a x, b z SET (z.y) = 2", &["b"]),
                ("UPDATE LOW_PRIORITY orders SET a = 1", &["orders"]),
                ("UPDATE IGNORE orders SET a = 1", &["orders"]),
                (
                    "UPDATE LOW_PRIORITY IGNORE orders o SET o.a = 1",
                    &["orders"],
                ),
                ("UPDATE LOW_PRIORITY a, b SET a.y = b.y", &["a"]),
                ("DELETE LOW_PRIORITY FROM orders", &["orders"]),
                ("DELETE QUICK FROM orders", &["orders"]),
                ("DELETE IGNORE FROM orders", &["orders"]),
                ("DELETE LOW_PRIORITY QUICK IGNORE FROM orders", &["orders"]),
            ] {
                let (unbounded, writes, kinds) = names(sql);
                assert_eq!(unbounded, want, "{d:?} {sql}: the unbounded targets");
                assert_eq!(writes, want, "{d:?} {sql}: the writes");
                assert!(
                    !kinds.contains(&DestructiveKind::JoinWithoutOn),
                    "{d:?} {sql}: {kinds:?}"
                );
            }
            // A real join without `ON` is still one.
            let (_, _, kinds) = names("UPDATE a JOIN b SET b.y = 2 WHERE a.id = b.id");
            assert!(
                kinds.contains(&DestructiveKind::JoinWithoutOn),
                "{d:?}: {kinds:?}"
            );
            // A quoted modifier word is a table.
            let (unbounded, _, _) = names("UPDATE `LOW_PRIORITY` SET a = 1");
            assert_eq!(unbounded, ["LOW_PRIORITY"], "{d:?}");
        }
    }

    // ## m3b-t26-prod-unlock (fix round 1: A-C1, A-C2, B-C1, A-M1, review B always-true)
    /// The tables a production confirmation names: through nested joins, after a `WITH` clause,
    /// through a multi-table `DELETE`'s aliases (both forms); an explicit `CROSS JOIN` stays a
    /// missing `ON` beside the comma form; a `WHERE` that keeps every row is no `WHERE`; a
    /// reference that resolves to no table is a doubt (`TooComplex`, denied on production).
    #[test]
    fn production_names_are_the_tables_that_change() {
        for d in [DialectId::MySql, DialectId::MariaDb] {
            let ctx = ClassifyCtx::new(
                DialectCtx::new(d, None),
                sql_dialect::ClientFlavor::None,
                crate::Expect::SingleStatement,
            );
            let text = |n: &QualifiedName| {
                n.parts
                    .iter()
                    .map(|p| p.text.to_string())
                    .collect::<Vec<_>>()
                    .join(".")
            };
            let report = |sql: &str| classify_interim(sql, &ctx);
            // (unbounded targets, writes, destructive kinds, doubted as TooComplex)
            let read = |sql: &str| {
                let r = report(sql);
                let s = &r.items[0];
                let too_complex = s.reasons.iter().any(|x| x.code == ReasonCode::TooComplex)
                    || r.pre_decision
                        .iter()
                        .flatten()
                        .any(|x| x.code == ReasonCode::TooComplex);
                (
                    s.destructive
                        .iter()
                        .filter(|x| {
                            matches!(
                                x.kind,
                                DestructiveKind::NoWhere | DestructiveKind::AlwaysTrue
                            )
                        })
                        .filter_map(|x| x.target.as_ref().map(|t| text(&t.name)))
                        .collect::<Vec<_>>(),
                    s.touched
                        .writes
                        .iter()
                        .map(|w| text(&w.name))
                        .collect::<Vec<_>>(),
                    s.destructive.iter().map(|x| x.kind).collect::<Vec<_>>(),
                    too_complex,
                )
            };
            for (sql, want) in [
                // A-C1: nested (parenthesised) joins.
                (
                    "UPDATE a JOIN (b JOIN c ON b.id = c.id) ON a.id = b.id SET c.y = 2",
                    &["c"][..],
                ),
                (
                    "UPDATE (b JOIN c ON b.id = c.id) JOIN a ON a.id = b.id SET c.y = 2",
                    &["c"],
                ),
                ("UPDATE a, (b JOIN c ON b.id = c.id) SET c.y = 2", &["c"]),
                (
                    "UPDATE a JOIN (b JOIN c ON b.id = c.id) ON a.id = b.id SET b.y = 2, c.y = 2",
                    &["b", "c"],
                ),
                ("UPDATE (a JOIN b ON a.id = b.id) SET b.y = 2", &["b"]),
                // A-C2: the modifiers after a WITH clause.
                (
                    "WITH x AS (SELECT 1) UPDATE LOW_PRIORITY orders SET a = 1",
                    &["orders"],
                ),
                (
                    "WITH x AS (SELECT 1) UPDATE IGNORE orders SET a = 1",
                    &["orders"],
                ),
                ("WITH x AS (SELECT 1) DELETE QUICK FROM orders", &["orders"]),
                (
                    "WITH x AS (SELECT 1), y AS (SELECT 2) DELETE LOW_PRIORITY IGNORE FROM orders",
                    &["orders"],
                ),
                // B-C1: a multi-table DELETE names the table behind the alias.
                ("DELETE archive FROM orders AS archive", &["orders"]),
                ("DELETE archive FROM orders archive", &["orders"]),
                ("DELETE FROM archive USING orders AS archive", &["orders"]),
                (
                    "DELETE archive FROM shop.orders AS archive",
                    &["shop.orders"],
                ),
                (
                    "DELETE archive FROM orders AS archive JOIN x ON archive.id = x.id",
                    &["orders"],
                ),
                ("DELETE t FROM t AS u, u AS t", &["u"]),
                (
                    "DELETE a FROM (orders AS a JOIN x ON a.id = x.id)",
                    &["orders"],
                ),
                // B-C1 for UPDATE too.
                ("UPDATE orders AS archive SET archive.a = 1", &["orders"]),
                (
                    "UPDATE t AS u JOIN u AS t ON t.id = u.id SET t.a = 1",
                    &["u"],
                ),
                // Review B: a WHERE that keeps every row.
                ("DELETE FROM t WHERE id = 3 || 1", &["t"]),
                ("DELETE FROM t WHERE id = 3 OR 1", &["t"]),
                ("DELETE FROM t WHERE id <=> id", &["t"]),
                ("DELETE FROM t WHERE ISNULL(NULL)", &["t"]),
                ("DELETE FROM t WHERE 1 IN (1)", &["t"]),
                ("DELETE FROM t WHERE TRUE", &["t"]),
                ("DELETE FROM t WHERE NOT FALSE", &["t"]),
                ("DELETE FROM t WHERE COALESCE(1)", &["t"]),
                ("DELETE FROM t WHERE IFNULL(NULL, 1)", &["t"]),
                ("DELETE FROM t WHERE EXISTS (SELECT 1)", &["t"]),
                ("DELETE FROM t WHERE id IS NULL OR id IS NOT NULL", &["t"]),
                ("UPDATE t SET a = 1 WHERE 1 XOR 0", &["t"]),
                // ## m3b-t26-prod-unlock (fix round 2, A R1-m1): an expression compared with
                // itself, `X OR NOT X`, the `||` precedence under `NOT`/`IS`, and the
                // fail-closed rule (a WHERE that reads no column of the statement's tables).
                ("DELETE FROM t WHERE id = id", &["t"]),
                ("DELETE FROM t WHERE t.id = t.id", &["t"]),
                ("DELETE FROM t WHERE id >= id", &["t"]),
                ("DELETE FROM t WHERE id LIKE id", &["t"]),
                ("DELETE FROM t WHERE ISNULL(id) OR NOT ISNULL(id)", &["t"]),
                ("DELETE FROM t WHERE a > 1 OR NOT a > 1", &["t"]),
                ("DELETE FROM t WHERE id IS NULL || id IS NOT NULL", &["t"]),
                ("DELETE FROM t WHERE NOT id = 3 || 1", &["t"]),
                ("DELETE FROM t WHERE id = 3 AND 1 || 1", &["t"]),
                ("DELETE FROM t WHERE NOW()", &["t"]),
                ("DELETE FROM t WHERE IF(1, 1, 0)", &["t"]),
                ("DELETE FROM t WHERE NULLIF(1, 2)", &["t"]),
                ("DELETE FROM t WHERE GREATEST(1, 0)", &["t"]),
                ("DELETE FROM t WHERE CONCAT('1')", &["t"]),
                ("DELETE FROM t WHERE (SELECT 1)", &["t"]),
                ("DELETE FROM t WHERE EXISTS (SELECT 1 FROM DUAL)", &["t"]),
                ("DELETE FROM t WHERE EXISTS (SELECT 1 WHERE 1)", &["t"]),
                (
                    "DELETE FROM t WHERE EXISTS (SELECT 1 FROM u WHERE u.a = 1)",
                    &["t"],
                ),
                ("DELETE FROM t WHERE NOT EXISTS (SELECT 1)", &["t"]),
                ("DELETE FROM t WHERE RAND() < 0.5", &["t"]),
                ("DELETE FROM t WHERE @v = 1", &["t"]),
                ("UPDATE t SET a = 1 WHERE u.id = 3", &["t"]),
            ] {
                let (unbounded, writes, _, doubt) = read(sql);
                assert_eq!(unbounded, want, "{d:?} {sql}: the unbounded targets");
                assert_eq!(writes, want, "{d:?} {sql}: the writes");
                assert!(!doubt, "{d:?} {sql}: resolved");
            }
            // Bounded forms stay bounded.
            for sql in [
                "DELETE FROM t WHERE id = 3",
                "DELETE FROM t WHERE id <=> 3",
                "DELETE FROM t WHERE ISNULL(id)",
                "DELETE FROM t WHERE EXISTS (SELECT 1 FROM u WHERE u.id = t.id)",
                "DELETE FROM t WHERE id IN (SELECT id FROM u)",
                "DELETE FROM t AS x WHERE x.id = 3",
                "DELETE FROM t WHERE id = 1 || id = 2",
                "DELETE FROM t WHERE `id` = 3",
                "DELETE FROM t WHERE a = b",
                "DELETE FROM t WHERE NOT id = 3",
                "DELETE FROM t WHERE id > 1000000",
                "UPDATE t JOIN u ON t.id = u.id SET t.a = 1 WHERE u.b = 2",
                "DELETE t FROM t JOIN u ON t.id = u.id WHERE u.b = 2",
            ] {
                let (unbounded, _, _, _) = read(sql);
                assert!(unbounded.is_empty(), "{d:?} {sql}: {unbounded:?}");
            }
            // `sqlparser` reads no `t.*` in a delete list: unparsed, `Unknown` (denied on
            // production), never the alias.
            let r = report("DELETE archive.* FROM orders AS archive");
            assert_eq!(r.request_class, CoarseClass::Unknown, "{d:?}");
            // A reference that resolves to no table: a doubt, never a guess.
            for sql in [
                "UPDATE a, b SET q.y = 2",
                "UPDATE a JOIN b ON a.id = b.id SET q.y = 2",
                "DELETE q FROM orders AS archive",
                "DELETE orders FROM orders AS archive",
            ] {
                let (_, writes, _, doubt) = read(sql);
                assert!(doubt, "{d:?} {sql}: a doubt");
                assert!(writes.is_empty(), "{d:?} {sql}: {writes:?}");
            }
            // A-M1: an explicit CROSS JOIN beside a comma is still a missing ON.
            let (_, _, kinds, _) = read("UPDATE a CROSS JOIN b, c SET b.y = 2 WHERE a.id = 1");
            assert!(
                kinds.contains(&DestructiveKind::JoinWithoutOn),
                "{d:?}: {kinds:?}"
            );
            let (_, _, kinds, _) = read("UPDATE a, c CROSS JOIN b SET b.y = 2 WHERE a.id = 1");
            assert!(
                kinds.contains(&DestructiveKind::JoinWithoutOn),
                "{d:?}: {kinds:?}"
            );
            let (_, _, kinds, _) = read("UPDATE a, b SET b.y = 2 WHERE a.id = 1");
            assert!(
                !kinds.contains(&DestructiveKind::JoinWithoutOn),
                "{d:?}: {kinds:?}"
            );
        }
    }

    // ## m3b-t15-gate (named exception, T15 fix round 1, I3)
    #[test]
    fn drop_targets_carry_their_object_kind() {
        for d in [DialectId::MySql, DialectId::MariaDb] {
            let ctx = ClassifyCtx::new(
                DialectCtx::new(d, None),
                sql_dialect::ClientFlavor::None,
                crate::Expect::SingleStatement,
            );
            for (sql, kind) in [
                ("DROP DATABASE shop", ObjectKind::Database),
                ("DROP SCHEMA shop", ObjectKind::Database),
                ("DROP TABLE t", ObjectKind::Table),
                ("DROP VIEW v", ObjectKind::View),
            ] {
                let r = classify_interim(sql, &ctx);
                let got: Vec<ObjectKind> = r
                    .items
                    .iter()
                    .flat_map(|s| &s.destructive)
                    .filter_map(|x| x.target.as_ref().map(|t| t.kind))
                    .collect();
                // MySQL parses `SCHEMA` as a synonym of `DATABASE` (either is a typed name).
                let ok = got == [kind] || (sql.contains("SCHEMA") && got == [ObjectKind::Schema]);
                assert!(ok, "{d:?} {sql}: {got:?}");
            }
        }
    }
}
