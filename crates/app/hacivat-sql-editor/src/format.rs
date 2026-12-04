// ## m5-t01b-seams
//! Format wiring (Task 40): `editor.reformat`, keyword case, fixes verified before they
//! apply.
// ## m5-t40-format
//!
//! The jobs behind `LanguageService::{format, keyword_case, apply_fix}`. Each runs as a point
//! read of the analysis host **on the parse pool** (R-M5-25), over the snapshot of exactly the
//! request's version, so the text, the split, the parses, the catalog view and the statement
//! context are the ones the request was made for; nothing here runs on the UI thread or a GPUI
//! executor thread, and libpg_query is reached only through `sql-fmt`'s verification at its
//! own priorities (format: `Format`; fixes: `FixVerify`, R-M5-28).
//!
//! - **Reformat** ([`format_job`]): the statements the scope selects (a caret: the statement at
//!   it; selections: every statement one intersects; the document: all), in runs of
//!   neighbours, through `sql_fmt::format_range` with the `[format]` settings' options
//!   (`format_preview::format_options`, so the preview and the command never disagree). A
//!   statement that does not verify is left verbatim and reported (`SkippedUnit`); nothing of it
//!   changes. On a dialect without the formatter's builders (SQLite, Generic) a reformat is
//!   keyword case only (NOTES surface 8).
//! - **Keyword case** ([`keyword_case_job`]): `sql_fmt::normalize_keywords` over each selected
//!   statement (FMT-03, every dialect); a statement whose re-cased text does not verify keeps
//!   its case.
//! - **Fixes** ([`fix_job`]): only a `Safe` fix of a fresh lint diagnostic (never a mapped one,
//!   ADR 0010 `## m5-t36`), with exactly one fix (an ambiguous column with several qualifiers is
//!   the user's choice, not one click), is offered ([`offers_one_click`]). Applying it reads the
//!   diagnostic's text again in the request's version and refuses when it differs (C-M5-9),
//!   then `sql_lint::apply_fixes_in` re-reads the fix as its closed form and verifies it
//!   (R-M5-77, R-M5-80: the shared `sql_fmt::verify::SplitShape`) against the catalog view and
//!   context of the diagnostic's statement. Any refusal (the oracle unavailable included)
//!   changes nothing.

use std::ops::Range;
use std::sync::Arc;

use hacivat_ui_editor::{FormatScope, Refusal, SkipKind, SkippedUnit};
use smallvec::SmallVec;
use sql_catalog::CatalogView;
use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::{
    FormatOptions, KeywordCase, ParsedStmt, SkipReason, format_range, normalize_keywords,
};
use sql_lint::{FixEnv, FixPick, FixSafety, apply_fixes_in, rule_meta};
use sql_sema::{Analysis, Cancelled, FileId};
use sql_syntax::Diag;
use sql_text::{TextRange, TextSize};

/// A format or keyword-case answer, in the request's version's offsets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FormatAnswer {
    pub edits: Vec<(Range<usize>, Arc<str>)>,
    pub formatted: u32,
    pub skipped: SmallVec<[SkippedUnit; 1]>,
    pub keyword_case_only: bool,
    // ## m5-t40-fr2
    /// Statements the scope selected (0: none, "No statement to format here").
    pub selected: u32,
}

// ## m5-t40-fr2
/// The most statements one run holds: a whole-document job is cut into runs of at most this
/// many, so a cancelled request stops between them (the host's chunk size). A gap between two
/// runs is left as written (`format_range` normalises gaps inside its range only).
pub(crate) const MAX_RUN: usize = 2_000;

/// What a fix job answers: the fixed text's edits, or why not.
pub(crate) type FixAnswer = Result<Vec<(Range<usize>, Arc<str>)>, Refusal>;

/// Whether `ctx`'s dialect has the formatter's builders (PostgreSQL and its wire flavours,
/// MySQL, MariaDB).
pub(crate) fn has_builders(ctx: &DialectCtx) -> bool {
    matches!(
        ctx.id,
        DialectId::Postgres | DialectId::PgWire(_) | DialectId::MySql | DialectId::MariaDb
    )
}

fn size(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap_or(u32::MAX))
}

fn range_of(r: TextRange) -> Range<usize> {
    usize::from(r.start())..usize::from(r.end())
}

/// The indices of the statements (strict ranges `ranges`, in order) `scope` selects.
pub(crate) fn selected(
    a: &Analysis,
    file: FileId,
    ranges: &[TextRange],
    scope: &FormatScope,
) -> Result<Vec<usize>, Cancelled> {
    Ok(match scope {
        FormatScope::Document => (0..ranges.len()).collect(),
        FormatScope::Caret(at) => a
            .statement_at(file, size(*at))?
            .map(|i| i as usize)
            .into_iter()
            .collect(),
        FormatScope::Selections(sels) => (0..ranges.len())
            .filter(|&i| {
                let r = range_of(ranges[i]);
                sels.iter().any(|s| s.start < r.end && r.start < s.end)
            })
            .collect(),
    })
}

/// Consecutive runs of `idx` (sorted), each at most [`MAX_RUN`] statements.
pub(crate) fn runs(idx: &[usize]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for &i in idx {
        match out.last_mut() {
            Some(r) if r.end == i && r.len() < MAX_RUN => r.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// Why a statement left verbatim was skipped, for the toast (`None`: the user asked for it to
/// be left alone, `-- hacivat-format: off`).
fn skip_kind(reason: SkipReason) -> Option<SkipKind> {
    match reason {
        SkipReason::ParseError => Some(SkipKind::SyntaxError),
        SkipReason::VerifyFailed
        | SkipReason::SplitChanged
        | SkipReason::CommentUnplaceable
        | SkipReason::OracleUnavailable => Some(SkipKind::Verification),
        SkipReason::FormatOff => None,
        _ => Some(SkipKind::NotImplemented),
    }
}

/// Reformats `scope` of `file` (module docs). On a big stack (a pool job).
pub(crate) fn format_job(
    a: &Analysis,
    file: FileId,
    scope: &FormatScope,
    opts: &FormatOptions,
    calls: &std::sync::atomic::AtomicUsize,
) -> Result<FormatAnswer, Cancelled> {
    debug_assert!(
        sql_text::stack::on_big_stack(),
        "a format job off the big stack"
    );
    let (Some(text), Some((ctx, _))) = (a.text(file)?, a.dialect(file)?) else {
        return Ok(FormatAnswer::default());
    };
    if !has_builders(&ctx) {
        let case = match opts.keyword_case {
            KeywordCase::Preserve => {
                let ranges = a.statement_ranges(file)?;
                let n = selected(a, file, &ranges, scope)?.len();
                return Ok(keyword_answer(Vec::new(), 0, n));
            }
            c => c,
        };
        return keyword_case_job(a, file, scope, case, calls);
    }
    let ranges = a.statement_ranges(file)?;
    let picked = selected(a, file, &ranges, scope)?;
    let mut out = FormatAnswer {
        selected: u32::try_from(picked.len()).unwrap_or(u32::MAX),
        ..FormatAnswer::default()
    };
    let mut left = 0u32;
    for (k, run) in runs(&picked).into_iter().enumerate() {
        // ## m5-t40-fr1 (I3): a cancelled request (a newer one, or its timeout) stops between
        // runs, so it frees its pool thread (salsa answers `Cancelled` once it is cancelled).
        if k > 0 {
            a.statement_count(file)?;
        }
        let mut parses = Vec::with_capacity(run.len());
        for i in run.clone() {
            let Some(p) = a.parse(file, i as u32)? else {
                return Ok(FormatAnswer::default());
            };
            parses.push(p);
        }
        let stmts: Vec<ParsedStmt<'_>> = parses
            .iter()
            .map(|p| ParsedStmt {
                range: p.range,
                parse: &p.parse,
            })
            .collect();
        let cover = TextRange::new(ranges[run.start].start(), ranges[run.end - 1].end());
        let result = format_range(&text, &stmts, cover, opts, &ctx);
        for (r, reason) in result.skipped {
            // ## m5-t40-fr1 (m4): a range no selected statement holds is index 0 ("a
            // statement"), never "statement 1".
            let index = picked
                .iter()
                .position(|&i| ranges[i] == r || ranges[i].contains_range(r))
                .map_or(0, |pos| u32::try_from(pos + 1).unwrap_or(u32::MAX));
            match skip_kind(reason) {
                Some(kind) => out.skipped.push(SkippedUnit { index, kind }),
                None => left += 1,
            }
        }
        out.edits.extend(
            result
                .edits
                .into_iter()
                .map(|e| (range_of(e.delete), Arc::<str>::from(e.insert))),
        );
    }
    out.formatted = u32::try_from(picked.len())
        .unwrap_or(u32::MAX)
        .saturating_sub(u32::try_from(out.skipped.len()).unwrap_or(u32::MAX))
        .saturating_sub(left);
    out.edits.sort_by_key(|(r, _)| (r.start, r.end));
    Ok(out)
}

fn keyword_answer(
    edits: Vec<(Range<usize>, Arc<str>)>,
    changed: u32,
    selected: usize,
) -> FormatAnswer {
    FormatAnswer {
        edits,
        formatted: changed,
        skipped: SmallVec::new(),
        keyword_case_only: true,
        selected: u32::try_from(selected).unwrap_or(u32::MAX),
    }
}

/// Re-cases the keywords of the statements `scope` selects (FMT-03); `formatted` counts the
/// statements that changed. On a big stack (a pool job).
///
/// ## m5-t40-fr1 (I3): one `normalize_keywords` per run of neighbouring statements, over the
/// run's cover (it splits the whole text once per call, so one call per statement was
/// O(statements x size)), and a cancelled request stops between runs.
pub(crate) fn keyword_case_job(
    a: &Analysis,
    file: FileId,
    scope: &FormatScope,
    case: KeywordCase,
    calls: &std::sync::atomic::AtomicUsize,
) -> Result<FormatAnswer, Cancelled> {
    debug_assert!(
        sql_text::stack::on_big_stack(),
        "a keyword-case job off the big stack"
    );
    let (Some(text), Some((ctx, _))) = (a.text(file)?, a.dialect(file)?) else {
        return Ok(FormatAnswer::default());
    };
    let ranges = a.statement_ranges(file)?;
    let picked = selected(a, file, &ranges, scope)?;
    let mut edits: Vec<(Range<usize>, Arc<str>)> = Vec::new();
    let mut changed = 0u32;
    for (k, run) in runs(&picked).into_iter().enumerate() {
        if k > 0 {
            a.statement_count(file)?;
        }
        let cover = TextRange::new(ranges[run.start].start(), ranges[run.end - 1].end());
        calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let found = normalize_keywords(&text, cover, case, &ctx);
        // The statements of the run that changed (the edits are sorted).
        let mut last: Option<usize> = None;
        for e in &found {
            let at = e.delete.start();
            let i = run.start + ranges[run.clone()].partition_point(|r| r.end() < at);
            if i < run.end && ranges[i].contains_inclusive(at) && last != Some(i) {
                changed += 1;
                last = Some(i);
            }
        }
        edits.extend(
            found
                .into_iter()
                .map(|e| (range_of(e.delete), Arc::<str>::from(e.insert))),
        );
    }
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    Ok(keyword_answer(edits, changed, picked.len()))
}

/// Whether `d` offers a one-click fix (R-M5-12): a lint diagnostic of a rule whose fixes are
/// `Safe`, with exactly one fix.
pub(crate) fn offers_one_click(d: &Diag) -> bool {
    d.fixes.len() == 1
        && d.code
            .strip_prefix("lint.")
            .and_then(rule_meta)
            .is_some_and(|m| m.fix == FixSafety::Safe)
}

/// A fix as asked: the diagnostic (fresh, at `version`) and the text its range had then.
#[derive(Debug, Clone)]
pub(crate) struct FixAsk {
    pub diag: Diag,
    pub expected: Arc<str>,
    pub sql_mode_known: bool,
}

/// Applies and verifies `ask`'s fix over `file` (module docs). On a big stack (a pool job).
pub(crate) fn fix_job(a: &Analysis, file: FileId, ask: &FixAsk) -> Result<FixAnswer, Cancelled> {
    debug_assert!(
        sql_text::stack::on_big_stack(),
        "a fix job off the big stack"
    );
    let (Some(text), Some((ctx, _))) = (a.text(file)?, a.dialect(file)?) else {
        return Ok(Err(Refusal::Stale));
    };
    // C-M5-9: the diagnostic's text is still what it was when the fix was offered.
    if text.get(range_of(ask.diag.range)) != Some(&*ask.expected) {
        return Ok(Err(Refusal::Stale));
    }
    if !offers_one_click(&ask.diag) {
        return Ok(Err(Refusal::NotVerified));
    }
    let idx = a.statement_at(file, ask.diag.range.start())?;
    let (view, context) = match idx {
        Some(i) => (a.view_before(file, i)?, a.context_before(file, i)?),
        None => (None, None),
    };
    let env = FixEnv {
        catalog: view.as_ref().map(|v| v as &dyn CatalogView),
        context: context.as_ref(),
        sql_mode_known: ask.sql_mode_known,
    };
    let diags = [ask.diag.clone()];
    match apply_fixes_in(&text, &diags, FixPick::Fix { diag: 0, fix: 0 }, &ctx, &env) {
        Ok(fixed) => Ok(Ok(diff(&text, &fixed))),
        Err(_) => Ok(Err(Refusal::NotVerified)),
    }
}

/// The one edit that turns `old` into `new` (their common prefix and suffix kept), on char
/// boundaries.
pub(crate) fn diff(old: &str, new: &str) -> Vec<(Range<usize>, Arc<str>)> {
    if old == new {
        return Vec::new();
    }
    let mut start = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let max_tail = old.len().min(new.len()) - start;
    let mut tail = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_tail)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - tail) || !new.is_char_boundary(new.len() - tail) {
        tail -= 1;
    }
    vec![(
        start..old.len() - tail,
        Arc::from(&new[start..new.len() - tail]),
    )]
}

/// Test hook: diagnostics jobs queued on libpg_query's thread (each sleeping `each`), as a
/// busy editor makes them, to check that a fix's verification overtakes them (R-M5-28). The
/// jobs still queued are dropped unrun when it goes.
#[doc(hidden)]
pub struct OracleLoad {
    current: Arc<std::sync::atomic::AtomicU64>,
    pending: Vec<sql_oracle_pg::stack::Pending<()>>,
}

impl OracleLoad {
    pub fn new(jobs: u64, each: std::time::Duration) -> OracleLoad {
        use sql_oracle_pg::stack::{CoalesceKey, VersionGate, submit_coalesced};
        let current = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let pending = (0..jobs)
            .map(|i| {
                submit_coalesced(
                    CoalesceKey {
                        document: u64::MAX - 40,
                        statement: i,
                    },
                    VersionGate::new(current.clone(), 1),
                    move || std::thread::sleep(each),
                )
            })
            .collect();
        OracleLoad { current, pending }
    }

    /// Diagnostics jobs queued on the oracle now (anyone's).
    pub fn queued() -> usize {
        sql_oracle_pg::stack::queued(sql_oracle_pg::stack::OraclePriority::Diagnostics)
    }
}

impl Drop for OracleLoad {
    fn drop(&mut self) {
        self.current.store(2, std::sync::atomic::Ordering::SeqCst);
        for p in self.pending.drain(..) {
            let _ = p.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_diff_is_one_edit_on_char_boundaries() {
        assert_eq!(diff("a = NULL", "a IS NULL"), vec![(2..3, Arc::from("IS"))]);
        assert_eq!(diff("ab", "ab"), vec![]);
        // "ğ" and "ı" share their first byte; the edit never splits them.
        let e = diff("ğa", "ıa");
        assert_eq!(e, vec![(0..2, Arc::from("ı"))]);
        let e = diff("x", "xx");
        assert_eq!(e, vec![(1..1, Arc::from("x"))]);
    }

    #[test]
    fn runs_group_neighbours() {
        assert_eq!(runs(&[0, 1, 3, 4, 5, 9]), vec![0..2, 3..6, 9..10]);
        // ## m5-t40-fr2: a long run is cut every MAX_RUN statements.
        let all: Vec<usize> = (0..MAX_RUN * 2 + 1).collect();
        assert_eq!(
            runs(&all),
            vec![
                0..MAX_RUN,
                MAX_RUN..MAX_RUN * 2,
                MAX_RUN * 2..MAX_RUN * 2 + 1
            ]
        );
        assert!(runs(&[]).is_empty());
    }
}
