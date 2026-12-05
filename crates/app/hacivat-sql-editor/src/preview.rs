//! The Run preview (UI-EDIT-21; R-M3-8, R-M3-24; Task 24): what Run would send, drawn before
//! it is pressed, from the analysis at exactly the editor's version.
//!
//! **The rule.** The preview asks `exec_range::resolve` the question Run asks, in execution
//! mode, with Run's policy for the action and the console's remembered chooser kind:
//! - Run runs units → `Units` with exactly those ranges;
//! - Run opens the chooser → `AskPreselected` with the ranges of the candidate it opens on;
//! - nothing at the caret → `Nothing`, no range;
//! - Run refuses (an uncertain boundary, an unsupported client command, a script spanning
//!   one), or would hand M3a a unit it does not send (`COPY … FROM STDIN`, a verbatim
//!   selection) → `Uncertain`. Only then is editor mode asked, for the ranges to draw neutral:
//!   its units or preselected candidate, the uncertain boundaries, or the command.
//!
//! So a range is drawn as runnable only when it is the range Run sends, by construction, and
//! the common case costs one resolve. Task 13 makes editor mode answer the same wherever Run
//! runs or asks (`preview_truth.rs` checks it through this adapter).
//! - Disconnected → `NoConnection` with the same ranges (drawn neutral; Run connects first).
//!
//! **Where it runs.** A caret's preview resolves on the UI thread (no lexing: p95 0.45 ms on
//! 50,000 lines; ## m5-t46 fix round 1: its reach's closing quotes are read from the
//! snapshot's lexing by binary search, so a caret at the end of a 17 MB statement costs the
//! same, `budget.rs`). A selection's lexes and splits the selected text, so selections longer than
//! [`SYNC_SELECTION_LIMIT`] in total are answered by the document's preview worker: the service
//! answers `None` (no band) until the worker's answer for exactly that version, context
//! generation, place, action and remembered kind lands, then serves it from a cache and
//! notifies the editor (review I1).
//!
//! What this cannot know: the PostgreSQL parser oracle (R-M3-24), which Task 23 may use to run
//! an `Ambiguous` region. The preview never calls it (a blocking parse is not UI-thread work),
//! so such a region previews `Uncertain` even when Run would resolve it.
//!
//! ## m5-t28 (R-M5-27, R-M5-34): the subquery oracle. Run (D-011's `Ask`, and "smallest subquery
//! or statement") offers the innermost runnable subquery at the caret, so the preview asks with
//! the same oracle ([`preview_with_oracle`], a `sql_resolve::subquery::MapOracle`): over the
//! worker's precomputed map, never a parse here. A caret outside every parenthesised query of its
//! statement needs no map; inside one, a statement the map lacks makes the preview not answer
//! (`None`: the band keeps its carried answer until the worker's map lands). A caret answer then
//! names where it holds inside its statement (`CaretReach::zone`), so the band never carries it
//! to a caret whose innermost subquery differs. An unknown SQL context (several readings) asks
//! without the oracle, as Run does.

use std::ops::Range;

use hacivat_ui_editor::{
    CLOSING_QUOTE_WINDOW, CaretReach, ExecAction, ExecAt, ExecPreview, PreviewState, ReachEnd,
};
use smallvec::SmallVec;
use sql_lexer::{TokenFlags, TokenKind};
use sql_split::exec_range::{
    CandidateKind, CaretOrSelection, ExecPolicy, RangeResolution, StatementEnd, TextRange,
    TextSize, UnitKind, UnitSpan, caret_statement, resolve,
};
// ## m3b-t24-exec-ui (named exception)
use sql_split::exec_range::{InsidePolicy, SelectionPolicy};
use sql_split::{DocSnapshot, SplitMode};
// ## m5-t28
use hacivat_ui_editor::ReachZone;
use sql_resolve::subquery::MapOracle;
use sql_split::exec_range::SubqueryOracle;

type Ranges = SmallVec<[Range<usize>; 2]>;

/// The longest total selection the preview resolves on the UI thread (review I1). Resolving a
/// selection lexes and splits the selected text (about 20 ms per MB in release: 64 KiB took
/// 1.3 ms), so a longer one is answered by the document's worker. 32 KiB keeps the UI-thread
/// work under the 1 ms rule (§5.4), not only under the 2 ms resolve budget.
pub const SYNC_SELECTION_LIMIT: usize = 32 * 1024;

/// Whether the preview at `at` is resolved off the UI thread.
pub(crate) fn off_thread(at: &ExecAt) -> bool {
    match at {
        ExecAt::Carets(_) => false,
        ExecAt::Selections(s) => {
            s.iter()
                .map(|r| r.end.abs_diff(r.start))
                .fold(0usize, usize::saturating_add)
                > SYNC_SELECTION_LIMIT
        }
    }
}

/// What a worker-computed preview answers: the analysis (version and context generation) and
/// the question (place, action, remembered chooser kind). An answer is served only for an
/// equal key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PreviewKey {
    pub version: u64,
    pub generation: u64,
    pub at: ExecAt,
    pub action: ExecAction,
    pub remembered: Option<CandidateKind>,
    // ## m3b-t24-exec-ui (named exception)
    pub policy: RunPolicy,
}

/// Run's policy for `action` (the same table as `hacivat_exec::policy_for`): Run is D-011's
/// default (ask), Run 2 the largest statement, Run 3 the whole script.
pub(crate) fn policy_for(action: ExecAction) -> ExecPolicy {
    match action {
        ExecAction::Execute1 => ExecPolicy::default(),
        ExecAction::Execute2 => ExecPolicy::largest(),
        ExecAction::Execute3 => ExecPolicy::whole_script(),
    }
}

// ## m3b-t24-exec-ui (named exception: CHOOSE-06 and R-M3-60)
/// What a caret inside a statement runs with Run (CHOOSE-06's "Customize…": the console's
/// choice, kept until it closes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum InsideChoice {
    /// D-011: offer the candidates (one runs directly).
    #[default]
    Ask,
    Smallest,
    Largest,
    Whole,
}

/// A console's run policy (CHOOSE-06): what a caret inside a statement runs with Run, and how
/// a selection runs with any Run. The default is M3a's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RunPolicy {
    pub inside: InsideChoice,
    /// A selection runs as one unit (R-M3-60), else as separate statements.
    pub selection_as_one: bool,
}

/// The one policy table Run and its preview share: Run 2 and Run 3 keep their own carets
/// (largest, whole script); Run takes the console's inside choice; every Run takes the
/// console's selection choice. With the default `custom` this is [`policy_for`].
pub fn run_policy(action: ExecAction, custom: &RunPolicy) -> ExecPolicy {
    let mut p = policy_for(action);
    if action == ExecAction::Execute1 {
        p.inside = match custom.inside {
            InsideChoice::Ask => InsidePolicy::Ask,
            InsideChoice::Smallest => InsidePolicy::SmallestStatement,
            InsideChoice::Largest => InsidePolicy::LargestStatement,
            InsideChoice::Whole => InsidePolicy::WholeScript,
        };
    }
    if custom.selection_as_one {
        p.selection = SelectionPolicy::AsOne;
    }
    p
}

fn size(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The editor's carets or selections as `exec_range`'s points (Run converts with this too).
pub fn points(at: &ExecAt) -> Vec<CaretOrSelection> {
    match at {
        ExecAt::Carets(c) => c
            .iter()
            .map(|&p| CaretOrSelection::Caret(size(p)))
            .collect(),
        ExecAt::Selections(s) => s
            .iter()
            .map(|r| {
                let (a, b) = (r.start.min(r.end), r.start.max(r.end));
                CaretOrSelection::Selection(TextRange::new(size(a), size(b)))
            })
            .collect(),
    }
}

fn to_range(r: TextRange) -> Range<usize> {
    usize::from(r.start())..usize::from(r.end())
}

fn ranges(units: &[UnitSpan]) -> Ranges {
    units.iter().map(|u| to_range(u.range)).collect()
}

/// Units M3a sends as they are: not `COPY … FROM STDIN` (its data is not sent; Task 23 logs
/// `exec-copy-unsupported`), not a verbatim selection (M3b).
// ## m3a-f1-followups (named exception, follow-up F1-a; it replaces T33's text-based
// `copy_stream`): nor any other `COPY` that streams (`COPY … TO STDOUT`, a selection of
// `COPY t FROM STDIN;` without its rows). Which unit is such a `COPY` is the splitter's
// answer (`UnitKind::CopyStream`), the one Run refuses by (`hacivat_exec::units`), so the
// preview and Run read one analysis and never disagree on a `COPY`.
// ## m3b-t24-exec-ui (named exception: R-M3-60): `sent(units)` became `sent_as(units, as_one)`.
/// Under a policy whose selection runs as one, a verbatim selection (the one unit
/// `SelectionPolicy::AsOne` resolves to) is then sent as one unit, exactly as Run sends it
/// (`hacivat_exec::units`: a `Verbatim` unit runs as one). `COPY` streams never are.
fn sent_as(units: &[UnitSpan], as_one: bool) -> bool {
    units.iter().all(|u| match u.kind {
        UnitKind::CopyIn { .. } | UnitKind::CopyStream => false,
        UnitKind::Verbatim => as_one,
        UnitKind::Statement | UnitKind::Subquery | UnitKind::Batch => true,
    })
}

/// What to draw for a resolution Run refuses.
fn drawn(r: &RangeResolution) -> Ranges {
    match r {
        RangeResolution::Units(u) => ranges(u),
        RangeResolution::Ask {
            candidates,
            preselect,
        } => candidates
            .get(*preselect)
            .map(|c| ranges(&c.units))
            .unwrap_or_default(),
        RangeResolution::Ambiguous(b) => {
            let mut out: Ranges = b.iter().map(|a| to_range(a.at)).collect();
            out.sort_by_key(|r| (r.start, r.end));
            out.dedup();
            out
        }
        RangeResolution::UnsupportedClientCommand { at } => [to_range(*at)].into_iter().collect(),
        RangeResolution::NothingToRun => Ranges::new(),
    }
}

/// Every point is a non-empty selection (an empty one resolves as a caret).
fn only_selections(points: &[CaretOrSelection]) -> bool {
    points
        .iter()
        .all(|p| matches!(p, CaretOrSelection::Selection(r) if !r.is_empty()))
}

/// The preview of Run `action` at `at` over `doc` (module docs). Pure; the caller passes an
/// analysis at exactly the editor's version.
pub fn preview_of(
    doc: &DocSnapshot,
    at: &ExecAt,
    action: ExecAction,
    connected: bool,
    remembered: Option<CandidateKind>,
) -> ExecPreview {
    preview_with(
        doc,
        at,
        action,
        connected,
        remembered,
        &RunPolicy::default(),
    )
}

// ## m3b-t24-exec-ui (named exception: CHOOSE-06, R-M3-60)
/// [`preview_of`] under the console's run policy `custom` ([`run_policy`], the table Run uses):
/// with a selection run as one, the verbatim selection previews as one runnable unit.
pub fn preview_with(
    doc: &DocSnapshot,
    at: &ExecAt,
    action: ExecAction,
    connected: bool,
    remembered: Option<CandidateKind>,
    custom: &RunPolicy,
) -> ExecPreview {
    preview_and_run(doc, at, action, connected, remembered, custom, None).0
}

// ## m5-t28 (R-M5-27, R-M5-34)
/// [`preview_with`] with the subquery oracle `subq` on, as Run asks (module docs): `None` when
/// the oracle could not answer here (it lacks a statement's subqueries and does not parse), so
/// the caller does not answer either.
pub fn preview_with_oracle(
    doc: &DocSnapshot,
    at: &ExecAt,
    action: ExecAction,
    connected: bool,
    remembered: Option<CandidateKind>,
    custom: &RunPolicy,
    subq: &MapOracle<'_>,
) -> Option<ExecPreview> {
    let p = preview_and_run(doc, at, action, connected, remembered, custom, Some(subq)).0;
    if !subq.missed() {
        return Some(p);
    }
    // ## m5-t28-fr1 (I1 c): the map lacks the caret's statement. Only a remembered subquery
    // draws it (R-M5-79), so otherwise the answer without the oracle draws the same ranges in
    // the same state; only the chooser's count may lack the subquery: the hint is left out
    // (neutral) until the map lands. Its zone is the lexical one (no map needed).
    if remembered == Some(CandidateKind::Subquery) {
        return None;
    }
    let (mut p, _) = preview_and_run(doc, at, action, connected, remembered, custom, None);
    p.choices = 0;
    if p.state != PreviewState::Nothing {
        let policy = run_policy(action, custom);
        p.reach = reach_of(doc, at, &policy, Some(subq), false);
    }
    Some(p)
}

// ## m5-t28-fr1 (minor: one decision for the band and Run)
/// Whether Run and its band ask with the subquery oracle: only for a known SQL context (no
/// other reading of its lexing modes, `other_readings` = 0). An unknown context's readings have
/// no subquery map, and Run sends only what every reading resolves alike.
pub fn subquery_oracle_on(other_readings: usize) -> bool {
    other_readings == 0
}

// ## m5-t00a fix round 1 (m): [`preview_with`] with Run's own resolution, which
// [`preview_alike`] compares across the readings (resolved once).
// ## m5-t28: `subq`, the subquery oracle (`None`: asked without one).
fn preview_and_run(
    doc: &DocSnapshot,
    at: &ExecAt,
    action: ExecAction,
    connected: bool,
    remembered: Option<CandidateKind>,
    custom: &RunPolicy,
    subq: Option<&MapOracle<'_>>,
) -> (ExecPreview, RangeResolution) {
    let oracle = subq.map(|o| o as &dyn SubqueryOracle);
    let points = points(at);
    let policy = run_policy(action, custom);
    let as_one = policy.selection == SelectionPolicy::AsOne;
    let sent = |units: &[UnitSpan]| sent_as(units, as_one);
    let run = resolve(
        doc,
        &points,
        &policy,
        SplitMode::Execution,
        oracle,
        remembered,
    );
    let (state, ranges) = match &run {
        RangeResolution::Units(u) if sent(u) => (PreviewState::Units, ranges(u)),
        RangeResolution::Ask {
            candidates,
            preselect,
        } if candidates.get(*preselect).is_some_and(|c| sent(&c.units)) => (
            PreviewState::AskPreselected,
            ranges(&candidates[*preselect].units),
        ),
        RangeResolution::NothingToRun => (PreviewState::Nothing, Ranges::new()),
        // Run would hand over a unit M3a does not send: drawn as the units, neutral.
        RangeResolution::Units(_) | RangeResolution::Ask { .. } => {
            (PreviewState::Uncertain, drawn(&run))
        }
        // Non-empty selections resolve the same in both modes (`exec_range`: "a selection has
        // one answer for both modes"), so they are not lexed a second time.
        RangeResolution::Ambiguous(_) | RangeResolution::UnsupportedClientCommand { .. }
            if only_selections(&points) =>
        {
            (PreviewState::Uncertain, drawn(&run))
        }
        RangeResolution::Ambiguous(_) | RangeResolution::UnsupportedClientCommand { .. } => {
            // ## m5-t28-fr1 (I1 b): Run refuses here, whatever the oracle says: the neutral
            // ranges are drawn without it (a miss never withholds them).
            let editor = resolve(doc, &points, &policy, SplitMode::Editor, None, remembered);
            (PreviewState::Uncertain, drawn(&editor))
        }
    };
    // ## m3a-t33-exec-ui (named exception): how many candidates Run's chooser offers, the
    // ones it would not leave out (the same `sent` rule as `hacivat_exec`'s chooser).
    let choices = match (&run, state) {
        (RangeResolution::Ask { candidates, .. }, PreviewState::AskPreselected) if connected => {
            let n = candidates.iter().filter(|c| sent(&c.units)).count();
            u32::try_from(n).unwrap_or(u32::MAX)
        }
        _ => 0,
    };
    // ## m3c-t34-editor (named exception; NOTES surface 9): a selection sent as one unit says
    // how many statements it holds ("as one · 2 statements"): the units the same selection
    // would run as one by one.
    let as_one = match (&run, state) {
        (RangeResolution::Units(u), PreviewState::Units)
            if as_one && u.len() == 1 && u[0].kind == UnitKind::Verbatim =>
        {
            let mut separate = policy;
            separate.selection = SelectionPolicy::AsSeparate;
            match resolve(
                doc,
                &points,
                &separate,
                SplitMode::Execution,
                None,
                remembered,
            ) {
                RangeResolution::Units(s) => u32::try_from(s.len()).unwrap_or(u32::MAX),
                _ => 0,
            }
        }
        _ => 0,
    };
    // ## m4b-demofix-6 (F13): the statement a lone caret means, by the rule `resolve` decides
    // by (`caret_statement`): the band carries this answer to every caret that means it too.
    // That holds because the answer depends on the caret only through its statement: the
    // preview resolves with no subquery oracle (fix round 1, M3), and a policy that would ask
    // one for the caret's subquery names no reach. ## m5-t28: with the oracle on, the reach
    // names the zone of the statement where the caret's innermost subquery is the same.
    let reach = if state == PreviewState::Nothing {
        None
    } else {
        // ## m5-t28-fr1 (C1): whether the band draws a subquery (not its whole statement).
        let narrowed = match &run {
            RangeResolution::Units(u) => u.iter().any(|u| u.kind == UnitKind::Subquery),
            RangeResolution::Ask {
                candidates,
                preselect,
            } => candidates
                .get(*preselect)
                .is_some_and(|c| c.kind == CandidateKind::Subquery),
            _ => false,
        };
        reach_of(doc, at, &policy, subq, narrowed)
    };
    (
        ExecPreview {
            ranges,
            state: if connected {
                state
            } else {
                PreviewState::NoConnection
            },
            choices,
            as_one,
            reach,
        },
        run,
    )
}

/// The statement a lone caret at `at` means over `doc`, by the rule `resolve` decides by
/// (`caret_statement`); `None` for selections, several carets, or a policy that would ask the
/// subquery oracle for the caret's subquery (its answer then does not depend on the statement
/// alone) when it is asked without one. ## m5-t28: with the oracle `subq`, under a policy that
/// asks it, the reach names its zone (`MapOracle::zone`): the carets of the statement whose
/// innermost runnable subquery is the caret's.
fn reach_of(
    doc: &DocSnapshot,
    at: &ExecAt,
    policy: &ExecPolicy,
    subq: Option<&MapOracle<'_>>,
    narrowed: bool,
) -> Option<CaretReach> {
    let asks = matches!(
        policy.inside,
        InsidePolicy::SmallestSubqueryOrStatement | InsidePolicy::Ask
    );
    if policy.inside == InsidePolicy::SmallestSubqueryOrStatement && subq.is_none() {
        return None;
    }
    let ExecAt::Carets(c) = at else {
        return None;
    };
    let [one] = c.as_slice() else {
        return None;
    };
    let s = caret_statement(doc, size(*one))?;
    let zone = match subq.filter(|_| asks) {
        Some(o) => {
            let stmt = statement_at(doc, s.smart)?;
            o.zone(doc, stmt, size(*one))
                .map(|z| reach_zone(z, *one, narrowed))
        }
        None => None,
    };
    Some(CaretReach {
        smart: to_range(s.smart),
        // ## m5-t28: inside a subquery the statement's end is not where the answer holds.
        end: match s.end {
            _ if zone.as_ref().is_some_and(|z| z.within.is_some()) => ReachEnd::Closed,
            StatementEnd::Closed => ReachEnd::Closed,
            StatementEnd::Open { quote } => ReachEnd::Open { quote },
            StatementEnd::LineComment => ReachEnd::LineComment,
        },
        delimiter: s.delimiter,
        closing_quotes: closing_quotes(doc, s.smart, *one),
        zone,
    })
}

// ## m5-t28
/// The editor-split statement of `doc` whose smart range is `smart`.
fn statement_at(doc: &DocSnapshot, smart: TextRange) -> Option<&sql_split::Stmt> {
    let items = &doc.editor_split().items;
    let i = items.partition_point(|it| it.smart().start() < smart.start());
    items[i..]
        .iter()
        .take_while(|it| it.smart().start() == smart.start())
        .find_map(|it| match it {
            sql_split::Item::Statement(s) if s.smart == smart => Some(s),
            _ => None,
        })
}

// ## m5-t28
/// The band's zone for `z` (`hacivat_ui_editor::CARRY_MAX_UNITS` holds at most: more pin the
/// answer to the caret `at`, kept through what is typed there).
// ## m5-t28-fr1 (C1): `narrowed`, the answer draws a subquery.
fn reach_zone(z: sql_resolve::subquery::SubqueryZone, at: usize, narrowed: bool) -> ReachZone {
    if z.except.len() > hacivat_ui_editor::preview::CARRY_MAX_UNITS {
        return ReachZone {
            within: Some(at..at),
            except: SmallVec::new(),
            narrowed,
        };
    }
    ReachZone {
        within: z.within.map(to_range),
        except: z.except.into_iter().map(to_range).collect(),
        narrowed,
    }
}

// ## m5-t46 fix round 1 (m2)
/// Whether two readings' reaches name the same statement (their closing quotes aside).
fn same_statement(a: &CaretReach, b: &CaretReach) -> bool {
    a.smart == b.smart && a.end == b.end && a.delimiter == b.delimiter
}

// ## m5-t39 (C-M5-5)
/// The most bytes the closing quotes' window is lexed again over after a restart: the window
/// both ways, the splitter's checkpoint spacing (2 KiB) and a little more. A longer stretch (a
/// long token before the window) keeps the old rule.
pub(crate) const SPLIT_LEXING_MAX: usize = 3 * CLOSING_QUOTE_WINDOW;

// ## m5-t46 (C-M5-2); fix round 1 (I1): read from the snapshot's own lexing, never lexed again.
/// The bytes of `smart` (a statement's smart range in `doc`) within
/// [`CLOSING_QUOTE_WINDOW`] of `caret` that hold a `'` or `"` closing a quoted token (a string
/// of any prefix, a quoted identifier). They are read from `doc.lexed()` by binary search, so
/// the cost is the window's tokens whatever the statement's length; only where those tokens are
/// the splitter's (it lexed nothing again before the window's end: no client command,
/// `DELIMITER` or `COPY` data before it). Empty otherwise: the band then drops its carried
/// answer before every quote, as before.
fn closing_quotes(doc: &DocSnapshot, smart: TextRange, caret: usize) -> SmallVec<[usize; 4]> {
    let mut out = SmallVec::new();
    let (start, end) = (usize::from(smart.start()), usize::from(smart.end()));
    let lo = caret.saturating_sub(CLOSING_QUOTE_WINDOW).max(start);
    let hi = caret.saturating_add(CLOSING_QUOTE_WINDOW).min(end);
    if lo >= hi {
        return out;
    }
    // ## m5-t39 (C-M5-5): after a client command, `DELIMITER` or `COPY` data the splitter
    // lexed again; its own reading of the window (from its last restart or checkpoint, at most
    // `SPLIT_LEXING_MAX` bytes) names the closing quotes there, so the exemption no longer ends
    // at the first `\set` of a psql script.
    let window = TextRange::new(size(lo), size(hi));
    let relexed;
    let (lexed, shift) = if doc.split_reads_lexed_before(size(hi.saturating_add(1))) {
        (doc.lexed(), 0)
    } else {
        match doc.split_lexing(window, SPLIT_LEXING_MAX) {
            Some((from, l)) => {
                relexed = l;
                (&relexed, usize::from(from))
            }
            None => return out,
        }
    };
    let text = doc.text();
    let local = TextRange::new(size(lo - shift), size(hi - shift));
    for i in lexed.tokens_in(local) {
        let quoted = matches!(
            lexed.kind(i),
            TokenKind::String
                | TokenKind::QuotedIdent
                | TokenKind::UnicodeQuotedIdent
                | TokenKind::BitString
                | TokenKind::HexString
        );
        if !quoted || lexed.flags(i).contains(TokenFlags::UNTERMINATED) {
            continue;
        }
        let r = lexed.range(i);
        let (a, b) = (usize::from(r.start()) + shift, usize::from(r.end()) + shift);
        if b < a + 2 || b - 1 < lo || b > hi {
            continue;
        }
        if matches!(text.as_bytes()[b - 1], b'\'' | b'"') {
            out.push(b - 1);
        }
    }
    out
}

// ## m5-t00a (PF-6; R-M3-8, the band truth rule; M4b demofix-6 re-review ticket)
/// [`preview_with`] for a console whose SQL context is unknown: `variants` are `doc`'s text
/// analysed under every other reading of the unknown lexing modes (`exec_ui::context`'s
/// `variants`). Run then sends only what every reading resolves alike (`orchestrator`'s
/// `same_runnable`, the same rule as [`same_runnable`] here) and is uncertain otherwise; so
/// where the readings disagree the band is `Uncertain` with no range (it draws nothing, and the
/// status line says the boundary is uncertain), exactly Run's refusal. Where they agree the
/// answer is `preview_with`'s. An empty `variants` (a known context) is `preview_with` itself.
///
/// Fix round 1 (I2, R-DF-11): the caret reach is kept when every reading names the same
/// statement at the caret (`caret_statement` under each), so the band is carried across
/// keystrokes as on a known context instead of blinking; readings that name different
/// statements carry nothing. The carry stays sound: the characters whose reading differs
/// between the modes (quotes, backslashes, `$`) are ones whose insertion already drops a
/// carried answer (`moves_boundary` in the editor's band). ## m5-t46 fix round 1 (m2): the
/// reach keeps only the closing quotes (`CaretReach::closing_quotes`) every reading names, so a
/// letter typed before a quote one reading reads as opening still drops the carried answer.
pub fn preview_alike(
    doc: &DocSnapshot,
    variants: &[DocSnapshot],
    at: &ExecAt,
    action: ExecAction,
    connected: bool,
    remembered: Option<CandidateKind>,
    custom: &RunPolicy,
) -> ExecPreview {
    let (mut p, run) = preview_and_run(doc, at, action, connected, remembered, custom, None);
    if variants.is_empty() {
        return p;
    }
    let points = points(at);
    let policy = run_policy(action, custom);
    let ask =
        |d: &DocSnapshot| resolve(d, &points, &policy, SplitMode::Execution, None, remembered);
    if variants.iter().all(|v| same_runnable(&run, &ask(v))) {
        // ## m5-t46 fix round 1 (m2): the readings must name the same statement; the quotes
        // the band may treat as closing are those every reading closes there.
        if let Some(mut reach) = p.reach.take() {
            let alike = variants
                .iter()
                .all(|v| match reach_of(v, at, &policy, None, false) {
                    Some(other) if same_statement(&reach, &other) => {
                        reach
                            .closing_quotes
                            .retain(|q| other.closing_quotes.contains(q));
                        true
                    }
                    _ => false,
                });
            p.reach = alike.then_some(reach);
        }
        return p;
    }
    ExecPreview {
        ranges: Ranges::new(),
        state: if connected {
            PreviewState::Uncertain
        } else {
            PreviewState::NoConnection
        },
        choices: 0,
        as_one: 0,
        reach: None,
    }
}

// ## m5-t00a (PF-6)
/// Whether two readings of one place send (or offer) the same text: the same units, the same
/// chooser over the same ranges with the same preselected row, or both nothing to run; any two
/// answers that send nothing agree, and one never agrees with an answer that sends (the rule
/// of Run's `same_runnable` in the app's orchestrator, over the splitter's answers).
///
/// Fix round 1 (m): Run compares each unit's range and text; here each unit's range and kind,
/// because every reading is an analysis of the one text: a unit's text is built from its range
/// by its kind, so equal ranges of equal kinds send equal text.
fn same_runnable(a: &RangeResolution, b: &RangeResolution) -> bool {
    let ranges = |units: &[UnitSpan]| -> Vec<(Range<usize>, UnitKind)> {
        units.iter().map(|u| (to_range(u.range), u.kind)).collect()
    };
    let sends = |r: &RangeResolution| {
        matches!(
            r,
            RangeResolution::Units(_) | RangeResolution::Ask { .. } | RangeResolution::NothingToRun
        )
    };
    match (a, b) {
        (RangeResolution::Units(x), RangeResolution::Units(y)) => ranges(x) == ranges(y),
        (
            RangeResolution::Ask {
                candidates: x,
                preselect: px,
            },
            RangeResolution::Ask {
                candidates: y,
                preselect: py,
            },
        ) => {
            px == py
                && x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|(c, d)| ranges(&c.units) == ranges(&d.units))
        }
        (RangeResolution::NothingToRun, RangeResolution::NothingToRun) => true,
        _ => !sends(a) && !sends(b),
    }
}

// ## m5-t39 (C-M5-5)
#[cfg(test)]
mod closing_quote_tests {
    use super::*;
    use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
    use sql_split::SqlDocument;

    fn quotes(text: &str, caret: usize) -> SmallVec<[usize; 4]> {
        let doc = SqlDocument::new(
            text.to_string(),
            DialectCtx::new(DialectId::Postgres, None),
            ClientFlavor::Psql,
        )
        .snapshot();
        let st = doc
            .editor_split()
            .statements()
            .find(|s| usize::from(s.smart.start()) <= caret && caret <= usize::from(s.smart.end()))
            .copied()
            .expect("a statement at the caret");
        closing_quotes(&doc, st.smart, caret)
    }

    /// After a psql command the splitter lexed again: its own reading names the closing quote,
    /// so the exemption holds for the rest of the script (it ended at the first `\set`).
    #[test]
    fn closing_quotes_after_a_client_command_are_read_from_the_split_lexing() {
        let text = "\\set x 1\nSELECT 'ab' FROM t;";
        let close = text.rfind('\'').expect("a quote");
        assert_eq!(quotes(text, close).as_slice(), [close]);
        // Without the command: the snapshot's own lexing, as before.
        let plain = "SELECT 'ab' FROM t;";
        let close = plain.rfind('\'').expect("a quote");
        assert_eq!(quotes(plain, close).as_slice(), [close]);
        // A quote on the command line opens no string in SQL: the split's own state counts.
        let tricky = "\\echo 'it\nSELECT 'ab' FROM t;";
        let close = tricky.rfind('\'').expect("a quote");
        assert_eq!(quotes(tricky, close).as_slice(), [close]);
    }
}
