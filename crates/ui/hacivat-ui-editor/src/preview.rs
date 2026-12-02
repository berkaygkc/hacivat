//! The Run preview band (UI-EDIT-21; Task 28): what Run would execute, drawn before Run is
//! pressed, and only when it is the truth (R-M3-8).
//!
//! - **When it is asked.** [`on_update`] restarts a 50 ms timer after every change and every
//!   selection move; when it fires, the band asks `LanguageService::exec_preview` at the
//!   editor's version (Run, `Execute1`, at the selections or else the carets, as Run asks). A
//!   fresh analysis or a new document context asks at once (unless the timer is pending).
//!   ## m4b-demofix-6 fix round 2 (R-DF-11): a service that answers the version just committed
//!   at once (`LanguageService::preview_now`; the SQL service under its same-frame cap and
//!   time budget) is asked in the commit itself after a text change, a caret move or a
//!   keyboard selection, so that frame paints the answer for exactly that text and place: no
//!   gap, nothing carried. A pointer drag's selection steps keep the 50 ms debounce (fix rounds
//!   3 and 4). Without an answer at once the timer and the carried answer below remain: a
//!   document over the cap or demoted by its budget, a disabled copy, a connected console
//!   before its SQL context, an IME composition, a drag step.
//! - **Truth.** The answer is kept with the version and the place (`exec_at`: the carets and
//!   selections) it was asked at. A range outside the text or off a character boundary draws no
//!   band (fail closed). A new document context drops the answer; a text change clears the
//!   chooser's override.
//! - **Carried** (## m4b-demofix-3 (F13): PO demo, the band blinked on every keystroke). Until
//!   the next answer the last one is carried: mapped through every edit as a container range
//!   ([`carry`]), and drawn (band, gutter bar, scrollbar marker, status sentence) only while the
//!   main caret is where it holds (below) and it was asked at a caret ([`answer`]; fix round
//!   1, I1: never across a caret and a selection); a frame whose caret left that place draws
//!   nothing from it. A `None` from the service (no analysis of the new version yet) keeps the
//!   carried answer; a `None` for the very version and place an answer was given at withdraws
//!   it, and so does a new preview epoch of the service (a new SQL context, chooser kind or run
//!   policy; fix round 1, I2). A mapping that fails (all of a unit deleted, a change log too
//!   short, more than 64 units) drops it. The next answer replaces it in place, so typing inside
//!   a statement never takes the band away for a frame.
//! - **Where a carried answer holds** (## m4b-demofix-6 (F13): PO demo, the band still blinked
//!   on a space then the next word, on spaces at a line's end, and on clicks to the line's
//!   end). "Inside" is the language service's own caret rule, not the units' span: a caret
//!   answer names the statement Run means there (`ExecPreview::reach`: its smart range, how it
//!   ends, the client delimiter; for SQL `sql_split::exec_range::caret_statement`, the function
//!   `resolve` decides by). The answer holds at every caret that range holds, ends included
//!   (right after the terminator, a comment after it), except its start right after other text
//!   (where two touch the earlier one is meant), and at every caret after its end with only
//!   spaces or tabs between and only white space after the caret on its line; never on a blank
//!   line, in the next statement, or after a word typed after the terminator.
//! - **What an edit keeps** ([`carry_to`], [`Reach`]; ## m4b-demofix-6 fix round 1, I1–I3).
//!   ## m4b-demofix-6 fix round 2 (R-DF-11): only where the service does not answer at once
//!   (fix round 4, m5: over the SQL same-frame cap, demoted by its budget, a copy disabled by a
//!   panic, a connected console before its SQL context, while composing, between a pointer
//!   drag's steps); everywhere else the answer is the truth in the frame and nothing is
//!   carried, so none of the blinks below happen there.
//!   The carry reads the characters typed, not keywords, and keeps the answer only through an
//!   edit that cannot move a boundary; any other drops it until the next answer (a blink:
//!   truth wins). Dropped: more than 256 bytes inserted; anything typed before the statement
//!   (fix round 3: what comes before decides what the splitter is sure of); typed inside it
//!   ([`moves_boundary`]) a terminator, the client delimiter, a quote, `$` (or text next to
//!   one), `#`, `\`, a bracket or parenthesis, `--`, `/*`, `*/` (also made with the character
//!   beside it), a line break, blanks that split a word, a string's prefix (a letter or `&`
//!   right before a quote, ## m5-t46 (C-M5-2): unless the service named that quote as one that
//!   closes a quoted token, `CaretReach::closing_quotes`, and nothing was deleted since the
//!   answer), doubled quotes or a comment marker, or text in its first word (it says what the statement is: `COPY`,
//!   `BEGIN`); the same typed after a terminated statement (fix round 3: an unterminated `/*`
//!   later, a `DELIMITER` brought to a line's start, change what is sure before it); anything
//!   but blanks on its line typed after a statement that was not terminated (fix round 3,
//!   I1: `select 1`, Enter, `from t` makes one statement of both lines); for an uncertain
//!   answer, any edit in the statement or a line break anywhere. Kept: words and blanks typed
//!   inside the statement (as demofix-3; a word
//!   that changes what its keywords make it, `…STDIN` → `…xSTDIN`, is carried until the
//!   answer), blanks typed at its start (skipped), and after its end:
//!   - closed (its terminator, a block comment): nothing grows it; blanks after it hold by the
//!     caret rule, anything else does not;
//!   - a line comment: what is typed at its end, up to a line break, is in the comment (I2);
//!   - open (no terminator, nothing after its units, its boundaries certain): only at its
//!     line's end, words typed after it continue it, and its unit grows to the last character
//!     typed; its terminator closes it (the unit never takes the `;`); a line break ends the
//!     growth (the next line is not carried: Run on an empty line there runs nothing), and
//!     anything else above closes it where it was (the band goes until the answer);
//!   - open inside an unterminated plain quote running to the end of the text (an uncertain
//!     statement): what is typed is in the quote while nothing follows; the closing quote, an
//!     escape or a line break drops it (the statement becomes another).
//!
//!   A service that names no reach keeps the units' span (not its start right after other
//!   text), and only text typed inside it after its first character that cannot move a
//!   boundary; an uncertain answer without a reach (a client command) is not carried. The
//!   property `a_carried_answer_is_drawn_after_edits_only_where_run_answers_the_same`
//!   (hacivat-sql-editor) checks every caret after up to three edits. Known blinks: a quote typed after an open statement and its closing quote wait
//!   for the answer; so does every keystroke after the `;` is deleted from a statement answered
//!   closed (M1), and text typed into a statement's first word.
//! - **States** (design/m3a-query/NOTES.md surface 3, binding): `Units` and `AskPreselected`
//!   draw the `blue_tint` band (alpha × .55 dark, × .8 light) and a 1 px `blue` gutter bar;
//!   `Uncertain` the neutral `hover` fill, a dashed 1 px `text_2` bar and "boundary uncertain"
//!   at the end of the line; `NoConnection` the neutral fill, a solid `text_3` bar and "not
//!   connected"; `Nothing` no band, and the status bar says "Nothing to run here"
//!   ([`status_message`]).
//! - **Geometry.** A line the unit owns (nothing but blanks and its terminator outside it) gets
//!   the full-row band, from the gutter's edge to the right edge; a line it shares gets the exact
//!   tint over the unit's characters, without the terminator (NOTES open question 1). Several
//!   units (a selection run as separate statements) get one gutter bar each with a 2 px gap, a
//!   `panel` separator line between their bands and "1 of 3" at the end of each unit's first line.
//! - **The chooser's override** (hover in the D-011 chooser) wins over the service's answer.
//! - **Composing.** While an IME composition is open the band asks nothing: its answer is
//!   carried through the composition's edits like any other, and it asks again after the commit
//!   (## m4b-demofix-3 (F13): the carried answer outlives the freeze until the next answer).

use std::ops::Range;
use std::time::Duration;

use hacivat_text::{Bias, ChangeLog, MapMode, RangeKind, Rebased, Snapshot, TextBuffer};
use hacivat_ui_core::gpui_surface::{
    App, Bounds, Context, Hsla, Pixels, SharedString, Task, Window, fill, point, px, size,
};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use smallvec::SmallVec;

use crate::element::{FrameLayout, VisibleRows};
use crate::marks::MarkStore;
use crate::service::{ExecAction, ExecAt, ExecPreview, PreviewState, ReachEnd, ReachZone};
use crate::view::EditorView;

/// How long the band waits after a change or a move before it asks (UI-EDIT-21 step 1).
pub const PREVIEW_DELAY: Duration = Duration::from_millis(50);

/// The band's module-owned state (P11; `PreviewState` stays the exported verdict).
#[derive(Default)]
pub struct BandState {
    /// The last preview the service answered, at [`BandState::last_version`].
    pub last: Option<ExecPreview>,
    /// The chooser's hover override.
    pub override_ranges: Option<SmallVec<[Range<usize>; 2]>>,
    /// No update while an IME composition is open.
    pub frozen: bool,
    // ## m3a-t28-gutter
    /// The text version `last` was asked at (or, while frozen, mapped to).
    pub last_version: u64,
    // ## m3a-t28-gutter (fix round 1)
    /// Where `last` was asked (`exec_at` of the snapshot it was asked on): there it is the
    /// answer (review round 1, Critical 1).
    pub asked_at: Option<ExecAt>,
    // ## m4b-demofix-3 (F13)
    /// `last` was mapped through edits since it was asked (module docs, Carried): drawn only
    /// while the main caret is where it holds, until the next answer.
    pub carried: bool,
    // ## m4b-demofix-3 fix round 1 (I2)
    /// The service's `preview_epoch` when `last` was asked: a change (a new SQL context, the
    /// remembered chooser kind, the run policy) drops it.
    pub epoch: u64,
    // ## m4b-demofix-6 (F13)
    /// Where `last` holds (`ExecPreview::reach`, carried with it through edits): the carets
    /// Run means its statement at. `None`: only inside its units' span.
    reach: Option<Reach>,
    /// The 50 ms timer (dropping it cancels it).
    pending: Option<Task<()>>,
    /// This frame's band rectangles (built in prepaint from the frame's layout, painted by
    /// [`paint_band`]).
    rects: Vec<BandRect>,
    /// The text version `rects` were built for.
    rects_version: Option<u64>,
}

impl std::fmt::Debug for BandState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BandState")
            .field("last", &self.last)
            .field("last_version", &self.last_version)
            .field("asked_at", &self.asked_at)
            .field("carried", &self.carried)
            .field("reach", &self.reach)
            .field("override_ranges", &self.override_ranges)
            .field("frozen", &self.frozen)
            .field("pending", &self.pending.is_some())
            .finish_non_exhaustive()
    }
}

impl BandState {
    /// A preview query is waiting for its 50 ms timer.
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// Why the band may need a fresh preview (the view's call points).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refresh {
    /// A committed change of the text.
    Changed,
    /// The selection or a caret moved, the text unchanged.
    SelectionMoved,
    /// The language service's analysis of a newer version landed (`LanguageService::on_update`).
    AnalysisLanded,
    /// The document context changed (connected, tier).
    ContextChanged,
}

/// How a band is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BandStyle {
    /// What Run executes (`Units`, `AskPreselected`, the chooser's hover): `blue_tint`, a `blue`
    /// gutter bar.
    Run,
    /// A boundary is uncertain: the neutral `hover` fill, a dashed `text_2` bar.
    Uncertain,
    /// No connection: the neutral `hover` fill, a solid `text_3` bar.
    Offline,
}

/// What the band shows over one frame's text: the style and the byte ranges (one per unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BandPlan {
    pub style: BandStyle,
    pub units: SmallVec<[Range<usize>; 2]>,
    /// From the chooser's hover, not the service.
    pub from_override: bool,
    // ## m3a-t33-exec-ui (named exception)
    /// Run would open the chooser on these units, offering this many candidates (0: it would
    /// not, or this is the chooser's own hover).
    pub choices: u32,
    // ## m3c-t34-editor (named exception)
    /// Run sends the selection as one unit of this many statements (`ExecPreview::as_one`).
    pub as_one: u32,
}

/// Called by the view after every commit, analysis and context change: restarts the 50 ms
/// timer (a change or a move), or asks at once (an analysis or a context change, unless the
/// timer is pending). While composing it only maps the frozen band through the edit.
///
/// A text change clears the chooser's override (its ranges are of the text it was hovered on);
/// a context change drops the answer asked under the old context (review round 1, I3 and C1).
pub fn on_update(v: &mut EditorView, why: Refresh, cx: &mut Context<EditorView>) {
    // ## m4b-demofix-3 fix round 1 (I2): an answer of another context is never carried.
    check_epoch(v);
    match why {
        Refresh::Changed => v.band.override_ranges = None,
        Refresh::ContextChanged => {
            v.band.last = None;
            v.band.carried = false;
        }
        Refresh::SelectionMoved | Refresh::AnalysisLanded => {}
    }
    // ## m4b-demofix-3 (F13): the last answer follows the text until the next one.
    carry(v);
    // A composition that ended on a path that did not say so (an unmark) ends the freeze too.
    if v.band.frozen && !v.ime.is_composing() {
        on_composition(&mut v.band, false);
    }
    if v.band.frozen || v.ime.is_composing() {
        on_composition(&mut v.band, true);
        return;
    }
    match why {
        Refresh::Changed | Refresh::SelectionMoved => {
            // ## m4b-demofix-6 fix round 2 (R-DF-11): a service that answers the version just
            // committed at once is asked in the commit itself: the keystroke's frame paints
            // the answer, never a carried band.
            // ## m4b-demofix-6 fix round 3 (I2); fix round 4: keystrokes, caret moves and
            // keyboard selections (Shift+arrows) are asked at once; only a pointer drag's
            // selection steps keep the 50 ms debounce.
            let dragging = v.drag.is_some() && !v.model.selection().main().is_empty();
            if (why == Refresh::Changed || !dragging) && v.service.preview_now(v.doc) && ask(v) {
                v.band.pending = None;
                cx.notify();
                return;
            }
            v.band.pending = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PREVIEW_DELAY).await;
                let _ = this.update(cx, |v, cx| {
                    v.band.pending = None;
                    ask(v);
                    cx.notify();
                });
            }));
        }
        Refresh::AnalysisLanded | Refresh::ContextChanged => {
            if v.band.pending.is_none() {
                ask(v);
                cx.notify();
            } else if why == Refresh::AnalysisLanded && ask(v) {
                // ## m5-t28-fr1 (I1 a): what landed answers now (a subquery map a waiting
                // answer needed); the timer's ask would only repeat it.
                v.band.pending = None;
                cx.notify();
            }
        }
    }
}

/// Asks the service for the preview at the editor's version.
///
/// ## m4b-demofix-3 (F13): a `None` (no analysis of this version yet, a long selection still
/// being split) keeps a carried answer, or one asked at another place, until the next answer;
/// a `None` where the answer was given (same version, same place) withdraws it.
/// ## m4b-demofix-6 fix round 2: `true` when the service answered.
fn ask(v: &mut EditorView) -> bool {
    check_epoch(v);
    carry(v);
    let snap = v.model.snapshot();
    let at = exec_at(&snap);
    let answer = v
        .service
        .exec_preview(v.doc, snap.version, &at, ExecAction::Execute1);
    let s = &mut v.band;
    match answer {
        Some(p) => {
            take(s, p, &snap, at);
            true
        }
        None => {
            let given_here = !s.carried && s.asked_at.as_ref() == Some(&at);
            if s.last.is_none() || given_here {
                s.last = None;
                s.carried = false;
                s.last_version = snap.version;
                s.asked_at = Some(at);
            }
            false
        }
    }
}

/// Where Run is asked on `snap`: the main range only (## m3c-t31-multi, controller ruling 2:
/// with several carets Run follows the main one, the last added): its selection, else its
/// caret. `editor.run` (`commands/run.rs`) builds its request with this same function, so the
/// band and Run never ask about different places (review round 1, Minor 9).
pub(crate) fn exec_at(snap: &Snapshot) -> ExecAt {
    let main = snap.selection.main();
    if main.is_empty() {
        ExecAt::Carets(smallvec::smallvec![main.head])
    } else {
        let r: Range<usize> = main.range();
        ExecAt::Selections(smallvec::smallvec![r])
    }
}

// ## m4b-demofix-3 fix round 1 (I2)
/// Drops the last answer when the service's preview epoch moved since it was asked: what Run
/// would execute changed without a text change (a new SQL context or dialect, the remembered
/// chooser kind, the run policy; R-M3-39), so neither a carried answer nor one asked at another
/// place may stand for it.
fn check_epoch(v: &mut EditorView) {
    let epoch = v.service.preview_epoch(v.doc);
    if epoch != v.band.epoch {
        v.band.epoch = epoch;
        v.band.last = None;
        v.band.carried = false;
    }
}

// ## m4b-demofix-3 fix round 1 (M2)
/// Above this many units an answer is not carried through an edit (it is dropped): carrying
/// costs units × the edit's sections on every keystroke.
pub const CARRY_MAX_UNITS: usize = 64;

// ## m4b-demofix-3 (F13)
/// Carries the last answer to the editor's version ([`carry_to`]).
fn carry(v: &mut EditorView) {
    let snap = v.model.snapshot();
    carry_to(&mut v.band, v.model.changelog(), &snap.buffer, snap.version);
}

// ## m4b-demofix-6 fix round 3 (M9): the sql-editor truth properties drive the real band.
/// [`carry_to`], for the sql-editor truth properties (feature `test-support`).
#[cfg(feature = "test-support")]
pub fn carry_band(s: &mut BandState, log: &ChangeLog, buf: &TextBuffer, version: u64) {
    carry_to(s, log, buf, version);
}

/// Carries the last answer of `s` to `version` of `buf`: its ranges mapped through the edits
/// since it was asked, as container ranges (typing at a unit's edge grows it), and where it
/// holds with them ([`Reach`]). A unit an edit deleted whole, a change log too short to map,
/// more than [`CARRY_MAX_UNITS`] units, or an edit [`Reach::carry`] cannot vouch for drop the
/// answer (no band until the next one). Mapped units never overlap: an insertion at a boundary
/// two units share grows the earlier one only (fix round 1, M1).
fn carry_to(s: &mut BandState, log: &ChangeLog, buf: &TextBuffer, version: u64) {
    let from = s.last_version;
    if from == version {
        return;
    }
    s.last_version = version;
    let Some(p) = s.last.as_mut() else {
        return;
    };
    if p.ranges.len() > CARRY_MAX_UNITS {
        s.last = None;
        s.carried = false;
        return;
    }
    let mut mapped: SmallVec<[Range<usize>; 2]> = SmallVec::new();
    for r in &p.ranges {
        match log.rebase(from, r.clone(), RangeKind::Container) {
            Rebased::Mapped(r) => {
                // ## m4b-demofix-3 fix round 1 (M1)
                let floor = mapped.last().map_or(0, |prev: &Range<usize>| prev.end);
                let start = r.start.max(floor);
                // ## m4b-demofix-6 fix round 1 (I3): a unit starts at a token, never on
                // blanks typed at its start.
                let start = match first_non_blank(buf, start..r.end.max(start)) {
                    at if at < r.end => at,
                    _ => start,
                };
                mapped.push(start..r.end.max(start));
            }
            Rebased::Deleted | Rebased::TooOld => {
                s.last = None;
                s.carried = false;
                return;
            }
        }
    }
    // ## m4b-demofix-6 fix round 1 (I1): what was typed may move a boundary.
    let Some(inserted) = inserted_since(log, from) else {
        s.last = None;
        s.carried = false;
        return;
    };
    // An uncertain boundary is a guess the splitter makes by lines (a missing `;`, an
    // unterminated quote recovered at its line's end): a line break typed anywhere moves it.
    let guessed = p.state == PreviewState::Uncertain
        && inserted
            .iter()
            .any(|r| line_break(buf, r.clone()).is_some());
    let kept = !guessed
        && match s.reach.as_mut() {
            // ## m4b-demofix-6 (F13): where it holds follows it.
            Some(reach) => reach.carry(
                log,
                from,
                buf,
                &mut mapped,
                &inserted,
                p.state == PreviewState::Uncertain,
            ),
            // Without a reach (a client command, a language that names no statement): nothing
            // typed at its units' start (what a line starts with may make it a command), and
            // nothing that may move a boundary up to their end. An uncertain answer (a client
            // command, a guessed boundary) is a guess any edit may change (fix round 3, I1):
            // it is not carried.
            None if p.state == PreviewState::Uncertain => inserted.is_empty(),
            None => {
                let start = mapped.iter().map(|r| r.start).min().unwrap_or(0);
                let end = mapped.iter().map(|r| r.end).max().unwrap_or(0);
                !inserted.iter().any(|r| {
                    r.start <= end
                        && ((r.end >= start && r.start <= start)
                            || moves_boundary(buf, r.clone(), None))
                })
            }
        };
    if !kept {
        s.last = None;
        s.carried = false;
        return;
    }
    p.ranges = mapped;
    s.carried = true;
}

// ## m4b-demofix-6 fix round 1 (I1)
/// The text inserted since `from`, as ranges of the current text; `None` when the log no
/// longer holds the changes or more than [`CARRY_SCAN`] bytes were inserted (a paste the carry
/// does not read: no band until the next answer).
fn inserted_since(log: &ChangeLog, from: u64) -> Option<SmallVec<[Range<usize>; 2]>> {
    let mut inserted: SmallVec<[Range<usize>; 2]> = SmallVec::new();
    for d in log.descs_since(from)? {
        inserted.retain(|r| match d.map_range(r.clone(), RangeKind::Container) {
            Some(m) => {
                *r = m;
                true
            }
            None => false,
        });
        inserted.extend(d.inserted_ranges().filter(|r| !r.is_empty()));
    }
    let total: usize = inserted.iter().map(ExactSizeIterator::len).sum();
    (total <= CARRY_SCAN).then_some(inserted)
}

// ## m4b-demofix-6 fix round 1 (I3)
/// The band's state right after the service answered `p` at `snap`'s carets (what [`ask`]
/// keeps), for the sql-editor truth properties (feature `test-support`).
#[cfg(feature = "test-support")]
pub fn answered(p: ExecPreview, snap: &Snapshot) -> BandState {
    let mut s = BandState::default();
    take(&mut s, p, snap, exec_at(snap));
    s
}

/// Keeps `p`, the service's answer at `at` of `snap`.
fn take(s: &mut BandState, p: ExecPreview, snap: &Snapshot, at: ExecAt) {
    // ## m4b-demofix-6 (F13)
    s.reach = Reach::of(&p, &snap.buffer);
    s.last = Some(p);
    s.last_version = snap.version;
    s.asked_at = Some(at);
    s.carried = false;
}

// ## m4b-demofix-6 (F13)
/// Where a caret answer holds ([`CaretReach`](crate::service::CaretReach)), kept through
/// edits: the carets at which Run means the same statement, by the rule the language service
/// resolves by (for SQL,
/// `sql_split::exec_range`'s "statement at a caret", D-011): its smart range, ends included,
/// and after its end the carets with only spaces or tabs between and only white space after
/// them on their line. Its start right after other text (another statement's end: the earlier
/// one is meant) is not.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reach {
    /// The statement's first byte (its smart range's start; blanks typed there are skipped).
    start: usize,
    /// The end of its text: its smart range's end, then what was typed after it that
    /// continues it (an open statement's words, its terminator; a line comment's text).
    body: usize,
    /// Open: where text typed after it on its line may continue it (the blanks up to the
    /// line's end when answered, grown by every insertion there); `body` otherwise.
    tail: usize,
    /// What text typed at `body` is (for `Open`, inside which quote).
    end: ReachEnd,
    /// The client delimiter (`None`: `;`).
    delimiter: Option<std::sync::Arc<str>>,
    // ## m5-t46 (C-M5-2)
    /// The quotes that close a quoted token, mapped with the reach (`CaretReach::
    /// closing_quotes`); emptied by any deletion since the answer (what closes what is then
    /// unknown).
    closing: SmallVec<[usize; 4]>,
    // ## m5-t28
    /// Where in the statement it holds (`CaretReach::zone`), mapped with it; `nowhere`: its
    /// ranges were not of the text (it holds at no other caret).
    zone: Option<ReachZone>,
    nowhere: bool,
}

/// The longest text the carry reads to vouch for an edit: a longer insertion drops the
/// carried answer (no band until the next one).
const CARRY_SCAN: usize = TRIM_WINDOW;

impl Reach {
    /// Where `p`, answered at a caret of `buf`, holds; `None` when the service does not say
    /// (or names a range outside the text).
    fn of(p: &ExecPreview, buf: &TextBuffer) -> Option<Reach> {
        let r = p.reach.as_ref()?;
        if !fits(buf, std::slice::from_ref(&r.smart)) {
            return None;
        }
        let body = r.smart.end;
        let mut tail = body;
        if matches!(r.end, ReachEnd::Open { .. }) {
            let eol = buf.line_range(buf.byte_to_line(body), false).end;
            if spaces_or_tabs(buf, body..eol) {
                tail = eol;
            }
        }
        let quote = |q: &&usize| {
            r.smart.contains(*q)
                && **q < buf.len_bytes()
                && buf.is_char_boundary(**q)
                && matches!(char_at(buf, **q), Some('\'' | '"'))
        };
        // ## m5-t28: a zone off the text holds nowhere (fail closed).
        let nowhere = r.zone.as_ref().is_some_and(|z| {
            let ranges: SmallVec<[Range<usize>; 4]> =
                z.within.iter().chain(&z.except).cloned().collect();
            !fits(buf, &ranges)
        });
        Some(Reach {
            start: r.smart.start,
            body,
            tail,
            end: r.end,
            delimiter: r.delimiter.clone(),
            closing: r.closing_quotes.iter().filter(quote).copied().collect(),
            zone: r.zone.clone(),
            nowhere,
        })
    }

    /// Maps the reach from `from` to `buf` through every change since, and the units with
    /// it (`units`, already mapped; `inserted`, [`inserted_since`]; module docs, "What an edit
    /// keeps"). `false` (drop the answer) when the log no longer holds the changes, or text
    /// inserted before the statement's end may move a boundary ([`moves_boundary`]) or is in
    /// or before its first word (fix round 1, I1, I3).
    ///
    /// Its start keeps blanks typed there (skipped by [`Reach::holds`]). Its end does not grow,
    /// except:
    /// - `Open`: what is typed after it at its line's end, read by [`Reach::grow`]; its unit
    ///   ends at its last character, never on a typed terminator (fix round 1, M5).
    /// - `LineComment`: what is typed at its end, up to a line break, is in the comment (fix
    ///   round 1, I2).
    fn carry(
        &mut self,
        log: &ChangeLog,
        from: u64,
        buf: &TextBuffer,
        units: &mut [Range<usize>],
        inserted: &[Range<usize>],
        uncertain: bool,
    ) -> bool {
        let Some(descs) = log.descs_since(from) else {
            return false;
        };
        // `Simple` never drops a position (fix round 1, M4).
        let at = |d: &hacivat_text::ChangeDesc, pos: usize, bias: Bias| {
            d.map_pos(pos, bias, MapMode::Simple).unwrap_or(pos)
        };
        let open = matches!(self.end, ReachEnd::Open { .. });
        // ## m4b-demofix-6 fix round 3 (I1): what follows decides where it ends.
        let mut unterminated = !matches!(self.end, ReachEnd::Closed);
        let (mut body0, mut body1) = (self.body, self.body);
        for d in descs {
            self.start = at(d, self.start, Bias::Before);
            body0 = at(d, body0, Bias::Before);
            body1 = at(d, body1, Bias::After);
            self.tail = at(d, self.tail, if open { Bias::After } else { Bias::Before });
            // ## m5-t46 (C-M5-2): a closing quote moves with text typed before it (`After`)
            // and goes with its own deletion (`TrackAfter`); any deletion forgets them all.
            if d.replaced().any(|(old, _)| !old.is_empty()) {
                self.closing.clear();
            }
            self.closing = self
                .closing
                .iter()
                .filter_map(|&q| d.map_pos(q, Bias::After, MapMode::TrackAfter))
                .collect();
            // ## m5-t28: the zone's ranges grow with text typed at their edges; a deletion may
            // take a parenthesis with it, so it drops the answer.
            if let Some(z) = self.zone.as_mut() {
                if d.replaced().any(|(old, _)| !old.is_empty()) {
                    return false;
                }
                let grow = |r: &mut Range<usize>| {
                    let start = at(d, r.start, Bias::Before);
                    let end = at(d, r.end, Bias::After);
                    *r = start..end.max(start);
                };
                z.within.iter_mut().for_each(grow);
                z.except.iter_mut().for_each(grow);
            }
        }
        let len = buf.len_bytes();
        body0 = body0.min(len);
        // ## m5-t28-fr1 (C1): a narrowed answer (a subquery drawn) survives only blanks typed
        // in its statement: a word may make the subquery correlated, and Run would then send
        // the whole statement where the band shows the subquery.
        if self.zone.as_ref().is_some_and(|z| z.narrowed)
            && inserted.iter().any(|r| {
                let r = r.start.min(len)..r.end.min(len);
                r.end >= self.start && r.start <= self.tail.max(body0) && !blank(buf, r)
            })
        {
            return false;
        }
        self.start = self.start.min(body0);
        // Text inserted before the statement's end (in it, or in what comes before it). Its
        // first word, where its first unit starts (past its leading comments), says what it is
        // (`COPY`, `BEGIN`, `CREATE FUNCTION`): text typed into it, not after it at the
        // statement's end, may change how it splits.
        let mine = || {
            units
                .iter()
                .filter(|u| u.start >= self.start && u.start <= body0)
        };
        let head = mine()
            .map(|u| u.start)
            .min()
            .unwrap_or_else(|| first_non_blank(buf, self.start..body0));
        let head = head..word_end(buf, head..body0);
        // An uncertain answer names boundaries the splitter guesses: anything typed in the
        // statement or at its end moves them (but inside a quote running to the end of the
        // text, read by `grow`).
        if uncertain && !matches!(self.end, ReachEnd::Open { quote: Some(_) }) {
            let end = mine().map(|u| u.end).max().unwrap_or(body0).max(body0);
            if inserted
                .iter()
                .any(|r| r.end >= self.start && r.start <= end)
            {
                return false;
            }
        }
        for r in inserted {
            let r = r.start.min(len)..r.end.min(body0);
            if r.start >= r.end {
                continue;
            }
            // Anything typed before the statement (fix round 3, I1): what comes before decides
            // what the splitter is sure of here (a client command made text by a blank).
            if r.start < self.start {
                return false;
            }
            // Text in its first word, or before it in the statement (its leading comments).
            let in_head = r.start <= head.end
                && r.end >= self.start
                && (!blank(buf, r.clone()) || (head.start < r.start && r.start < head.end));
            if in_head || moves_boundary_in(buf, r, self.delimiter.as_deref(), &self.closing) {
                return false;
            }
        }
        match self.end {
            ReachEnd::Closed => {
                self.body = body0;
                self.tail = body0;
            }
            ReachEnd::LineComment => {
                let body1 = body1.clamp(body0, len);
                self.body = line_break(buf, body0..body1).unwrap_or(body1);
                self.tail = self.body;
            }
            ReachEnd::Open { quote } => {
                self.body = body0;
                self.tail = self.tail.clamp(body0, len);
                let Some((unit_end, still)) = self.grow(buf, quote) else {
                    return false;
                };
                unterminated = still;
                // The statement's unit (the last one starting in it) ends at its last
                // character, so the band shows the words typed after it and never a typed
                // terminator (never into the next unit).
                if let Some(i) = units
                    .iter()
                    .rposition(|u| u.start >= self.start && u.start <= unit_end)
                {
                    let cap = units.get(i + 1).map_or(usize::MAX, |n| n.start);
                    let u = &mut units[i];
                    u.end = unit_end.min(cap).max(u.start);
                }
            }
        }
        // ## m4b-demofix-6 fix round 3 (I1): a statement that was not terminated (open, or
        // ending in a line comment) may go on with any text after it, on the next line too
        // (`select 1`, Enter, `from t`): anything typed past where it now ends but blanks on
        // its line (a line break may end a comment there and make code of the rest) drops
        // the answer, wherever the caret goes next.
        if unterminated {
            let after = self.tail.max(self.body);
            let past = |r: &Range<usize>| {
                let from = r.start.max(after).min(len);
                let to = r.end.min(len);
                to > from
                    && (!blank(buf, from..to)
                        || moves_boundary(buf, from..to, self.delimiter.as_deref()))
            };
            if inserted.iter().any(past) {
                return false;
            }
        } else {
            // Terminated: what is typed after it cannot extend it, but a terminator, a quote,
            // a comment opener or a line break there can move what the splitter is sure of
            // before it (an unterminated `/*` later, a `DELIMITER` brought to a line's start).
            let after = self.body.min(len);
            let moves = |r: &Range<usize>| {
                let from = r.start.max(after).min(len);
                r.end.min(len) > from
                    && moves_boundary(buf, from..r.end.min(len), self.delimiter.as_deref())
            };
            if inserted.iter().any(moves) {
                return false;
            }
        }
        true
    }

    /// Reads what was typed after an open statement (`self.body..self.tail`), starting inside
    /// `quote`; moves `body` to where the statement now ends and returns where its unit ends
    /// (module docs). Words continue it; its terminator closes it after the terminator; a line
    /// break ends the growth there; anything else that may move a boundary (a quote, a comment
    /// opener, a bracket) closes it before what was typed. Inside a quote running to the end of
    /// the text, what is typed is in the quote. `None` (drop the answer): what was typed makes
    /// a comment opener with the character before it (`-` after `-`), or ends the quote. With
    /// the unit's end, whether the statement is still not terminated (fix round 3, I1).
    fn grow(&mut self, buf: &TextBuffer, quote: Option<char>) -> Option<(usize, bool)> {
        let from = self.body;
        let len = buf.len_bytes();
        let close = |s: &mut Reach, at: usize| {
            s.end = ReachEnd::Closed;
            s.body = at;
            s.tail = at;
            at
        };
        // Only at the end of its line: text after it there decides where it ends.
        let eol = buf.line_range(buf.byte_to_line(self.tail), false).end;
        if self.tail - from > CARRY_SCAN || !blank(buf, self.tail..eol.max(self.tail)) {
            return Some((close(self, from), true));
        }
        let before = (from > 0).then(|| {
            let at = buf.snap(from - 1, Bias::Before);
            buf.slice(at..from).chars().next()
        });
        let text = buf.slice(from..self.tail);
        let term = self.delimiter.as_deref().unwrap_or(";");
        if let Some(open) = quote {
            // Inside a quote that runs to the end of the text: what is typed is in it, while
            // nothing follows; a line break, an escape or the closing quote changes what the
            // statement is (a closed string, a recovered line): the answer goes.
            let follows = len - self.tail > CARRY_SCAN || !blank(buf, self.tail..len);
            if follows || text.contains(['\n', '\r', '\\', open]) {
                return None;
            }
            self.body = self.tail;
            return Some((self.tail, true));
        }
        // Where the statement's text ends so far.
        let mut last = from;
        let mut chars = text.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            let pos = from + i;
            let next = chars.peek().map(|&(_, n)| n);
            if c == '\n' || c == '\r' {
                // Never across a line break: what follows is another line's.
                self.tail = pos;
                break;
            }
            if c.is_whitespace() {
                continue;
            }
            let pair = before.flatten().filter(|_| i == 0).map(|b| (b, c));
            if matches!(pair, Some(('-', '-') | ('/', '*') | ('*', '/'))) {
                return None;
            }
            if text[i..].starts_with(term) {
                // Its terminator: the statement ends after it, its unit before it.
                close(self, pos + term.len());
                return Some((last, false));
            }
            if opens_special(c, next, term) {
                return Some((close(self, last), true));
            }
            last = pos + c.len_utf8();
        }
        self.body = last;
        self.end = ReachEnd::Open { quote: None };
        Some((last, true))
    }

    /// Whether Run at `caret` of `buf` means this statement (the type docs), and, with a zone,
    /// the same part of it (## m5-t28).
    fn holds(&self, buf: &TextBuffer, caret: usize) -> bool {
        if self.nowhere {
            return false;
        }
        if let Some(z) = &self.zone {
            let inside = |r: &Range<usize>| r.start <= caret && caret <= r.end;
            if z.within.as_ref().is_some_and(|w| !inside(w)) || z.except.iter().any(inside) {
                return false;
            }
        }
        self.holds_statement(buf, caret)
    }

    /// Whether Run at `caret` of `buf` means this statement.
    fn holds_statement(&self, buf: &TextBuffer, caret: usize) -> bool {
        // A smart range starts at its first token or comment: blanks typed at its start are
        // not in it.
        let start = first_non_blank(buf, self.start..self.body);
        if caret < start || caret > buf.len_bytes() {
            return false;
        }
        if after_text(buf, start, caret) {
            return false;
        }
        if caret <= self.body {
            return true;
        }
        // After its end on its line. A smart range that ends with a line break (an unterminated
        // token the splitter recovers at a line's end) has no such caret.
        let before_end = self.body.checked_sub(1).map(|b| buf.snap(b, Bias::Before));
        if before_end.is_some_and(|b| line_break(buf, b..self.body).is_some()) {
            return false;
        }
        let eol = buf.line_range(buf.byte_to_line(caret), false).end;
        spaces_or_tabs(buf, self.body..caret) && blank(buf, caret..eol)
    }
}

// ## m4b-demofix-6 fix round 1 (I1)
/// Whether `c` (then `next`) may move a statement boundary when typed: a terminator (`;`,
/// a character of the client delimiter `term`), a quote, a dollar quote, a comment opener or
/// closer (`--`, `#`, `/*`, `*/`), a backslash (a client command, an escape), a bracket or a
/// parenthesis (a quoted name, a nesting the splitter follows).
fn opens_special(c: char, next: Option<char>, term: &str) -> bool {
    matches!(
        c,
        ';' | '\'' | '"' | '`' | '$' | '#' | '\\' | '[' | ']' | '(' | ')'
    ) || term.contains(c)
        || matches!(
            (c, next),
            ('-', Some('-')) | ('/', Some('*')) | ('*', Some('/'))
        )
}

/// Whether `r` of `buf` holds a character that may move a statement boundary
/// ([`opens_special`]), or makes a comment opener or closer with the character on either side
/// (a `-` typed after a `-` makes `--`).
fn special(buf: &TextBuffer, r: Range<usize>, delimiter: Option<&str>) -> bool {
    let len = buf.len_bytes();
    let r = r.start.min(len)..r.end.min(len);
    let term = delimiter.unwrap_or(";");
    let text = buf.slice(r.clone());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if opens_special(c, chars.peek().copied(), term) {
            return true;
        }
    }
    // A pair made with the character on either side.
    let pair = |a: Option<char>, b: Option<char>| {
        matches!(
            (a, b),
            (Some('-'), Some('-')) | (Some('/'), Some('*')) | (Some('*'), Some('/'))
        )
    };
    let before = (r.start > 0).then(|| {
        let at = buf.snap(r.start - 1, Bias::Before);
        buf.slice(at..r.start).chars().next()
    });
    let after = (r.end < len).then(|| {
        let to = buf.snap((r.end + 4).min(len), Bias::After);
        buf.slice(r.end..to).chars().next()
    });
    pair(before.flatten(), text.chars().next()) || pair(text.chars().last(), after.flatten())
}

/// Whether text inserted at `r` of `buf` inside a statement may move a boundary: a
/// [`special`] character; a line break (the splitter guesses a missing `;` where a line
/// starts with a statement's keyword, and attaches a comment after a terminator only on its
/// line); blanks that split a word (a keyword, a string's prefix: `E'…'`), a word character
/// or `&` typed right before a quote (it may make a prefix: `E'`, `U&'`, `_utf8mb4'`; not
/// before a quote known to close a token, [`moves_boundary_in`]), doubled quotes or
/// a comment's `--`, `/*`, `*/`; anything typed next to a `$` (a dollar-quote tag), a backslash (a client
/// command), or right after `/*` (an executable comment, a hint).
fn moves_boundary(buf: &TextBuffer, r: Range<usize>, delimiter: Option<&str>) -> bool {
    moves_boundary_in(buf, r, delimiter, &[])
}

// ## m5-t46 (C-M5-2)
/// [`moves_boundary`] inside a statement whose closing quotes are known (`closing`, bytes of
/// `buf`): a letter typed right before one of them is inside its token and makes no prefix.
fn moves_boundary_in(
    buf: &TextBuffer,
    r: Range<usize>,
    delimiter: Option<&str>,
    closing: &[usize],
) -> bool {
    line_break(buf, r.clone()).is_some() || moves_token(buf, r, delimiter, closing)
}

// ## m4b-demofix-6 fix round 3 (I1)
/// [`moves_boundary`] but for line breaks: what typed after a terminated statement can still
/// change what the splitter is sure of before it. `closing`: the quotes known to close a
/// quoted token ([`moves_boundary_in`]).
fn moves_token(
    buf: &TextBuffer,
    r: Range<usize>,
    delimiter: Option<&str>,
    closing: &[usize],
) -> bool {
    let len = buf.len_bytes();
    let before = (r.start > 0).then(|| {
        let at = buf.snap(r.start - 1, Bias::Before);
        buf.slice(at..r.start).chars().next()
    });
    let after = (r.end < len).then(|| {
        let to = buf.snap((r.end + 4).min(len), Bias::After);
        buf.slice(r.end..to).chars().next()
    });
    let (before, after) = (before.flatten(), after.flatten());
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let only_blanks = blank(buf, r.clone());
    // ## m5-t00a fix round 2: a word character (or `&`) typed right before a quote may make
    // a string's prefix (`E'…'`, `B'`, `X'`, `N'`, `U&'`, MySQL `_utf8mb4'…'`), which changes
    // how the string reads (`E'a\'` runs on past its second quote).
    let last = {
        let from = buf.snap(r.end.saturating_sub(4).max(r.start), Bias::Before);
        buf.slice(from..r.end).chars().last()
    };
    // ## m5-t46 (C-M5-2): only before a quote that may open a string: one the service named as
    // closing a quoted token (token info, carried with the reach) cannot.
    let makes_prefix = (word(last) || last == Some('&'))
        && matches!(after, Some('\'' | '"'))
        && !closing.contains(&r.end);
    special(buf, r.clone(), delimiter)
        || makes_prefix
        || (only_blanks && word(before) && (word(after) || matches!(after, Some('\'' | '"'))))
        || (only_blanks
            && matches!(
                (before, after),
                (Some('-'), Some('-'))
                    | (Some('/' | '*'), Some('*' | '/'))
                    | (Some('\''), Some('\''))
                    | (Some('"'), Some('"'))
                    | (Some('`'), Some('`'))
            ))
        || matches!(before, Some('$' | '\\'))
        || matches!(after, Some('$' | '\\'))
        || opens_comment_before(buf, r.start)
}

/// Whether `at` of `buf` is right after `/*` (what follows says whether it is an executable
/// comment or an optimizer hint: `/*!`, `/*+`).
fn opens_comment_before(buf: &TextBuffer, at: usize) -> bool {
    at >= 2 && {
        let from = buf.snap(at - 2, Bias::Before);
        buf.slice(from..at) == "/*"
    }
}

/// The first line break in `r` of `buf`.
fn line_break(buf: &TextBuffer, r: Range<usize>) -> Option<usize> {
    let mut at = r.start;
    for chunk in buf.chunks_in(r) {
        if let Some(i) = chunk.find(['\n', '\r']) {
            return Some(at + i);
        }
        at += chunk.len();
    }
    None
}

/// The end of the word (letters, digits, `_`) starting at `r.start` of `buf`, within `r`.
fn word_end(buf: &TextBuffer, r: Range<usize>) -> usize {
    let mut at = r.start;
    for chunk in buf.chunks_in(r) {
        for c in chunk.chars() {
            if !(c.is_alphanumeric() || c == '_') {
                return at;
            }
            at += c.len_utf8();
        }
    }
    at
}

/// Whether `r` of `buf` holds only spaces and tabs (scanned in place, stopping at the first
/// other character).
fn spaces_or_tabs(buf: &TextBuffer, r: Range<usize>) -> bool {
    buf.chunks_in(r)
        .all(|c| c.chars().all(|c| c == ' ' || c == '\t'))
}

// ## m5-t46 (C-M5-2)
/// The character at byte `at` of `buf` (a character boundary).
fn char_at(buf: &TextBuffer, at: usize) -> Option<char> {
    let len = buf.len_bytes();
    let to = buf.snap((at + 4).min(len), Bias::After);
    buf.slice(at.min(to)..to).chars().next()
}

/// Whether `r` of `buf` holds only white space.
fn blank(buf: &TextBuffer, r: Range<usize>) -> bool {
    buf.chunks_in(r).all(|c| c.chars().all(char::is_whitespace))
}

// ## m4b-demofix-6 (F13)
/// Whether `p`, answered at a caret of `buf`, is the answer at `caret` of the same text too:
/// where the band draws it (module docs, Carried). By `p.reach` when the service names it,
/// else inside its units' span. For the sql-editor truth properties only (fix round 1, M2;
/// feature `test-support`); the band reads it through [`plan`].
#[cfg(feature = "test-support")]
pub fn holds_at(p: &ExecPreview, buf: &TextBuffer, caret: usize) -> bool {
    match Reach::of(p, buf) {
        Some(r) => r.holds(buf, caret),
        None => inside(buf, &p.ranges, caret),
    }
}

/// Called by the view when an IME composition opens or closes: while composing the band asks
/// nothing (a pending query is dropped) and its answer is carried through the composition's
/// edits; when it closes, the view's refresh after the commit asks again.
/// ## m4b-demofix-3 (F13): the carried answer is kept through both (it is drawn only while the
/// caret is inside it), so a composition never takes the band away for a frame.
pub fn on_composition(s: &mut BandState, composing: bool) {
    s.frozen = composing;
    if composing {
        s.pending = None;
    }
}

/// Sets (or, with `None`, clears) the chooser's override.
pub fn set_override(s: &mut BandState, ranges: Option<SmallVec<[Range<usize>; 2]>>) {
    s.override_ranges = ranges;
}

/// The ranges are bytes of `buf`, each on character boundaries.
fn fits(buf: &TextBuffer, units: &[Range<usize>]) -> bool {
    let len = buf.len_bytes();
    units.iter().all(|r| {
        r.start <= r.end
            && r.end <= len
            && buf.is_char_boundary(r.start)
            && buf.is_char_boundary(r.end)
    })
}

/// The service's last answer when it is about `snap`: asked at `snap`'s version and at its
/// carets and selections (`exec_at`); or, until the next answer, an answer asked at a caret,
/// carried to `snap`'s version (or asked at another caret), while `snap`'s main caret lies
/// where it holds (## m4b-demofix-3 (F13); ## m4b-demofix-6: by the service's caret rule,
/// [`Reach`]). Everything the band draws or says goes through here.
///
/// ## m4b-demofix-3 fix round 1 (I1): only caret to caret. A selection sends only itself (or
/// the statements it covers, as one or separately), and an answer asked at a selection names
/// units a caret would not get ("1 of 3", "as one"), so across the two kinds only the answer
/// for exactly this place is drawn.
fn answer<'a>(s: &'a BandState, snap: &Snapshot) -> Option<&'a ExecPreview> {
    let p = s.last.as_ref()?;
    if s.last_version != snap.version {
        return None;
    }
    let at = exec_at(snap);
    if !s.carried && s.asked_at.as_ref() == Some(&at) {
        return Some(p);
    }
    let ExecAt::Carets(c) = &at else {
        return None;
    };
    if !matches!(s.asked_at, Some(ExecAt::Carets(_))) {
        return None;
    }
    let [caret] = c.as_slice() else {
        return None;
    };
    // ## m4b-demofix-6 (F13): where Run means the same statement, by the service's own rule.
    let holds = match &s.reach {
        Some(r) => r.holds(&snap.buffer, *caret),
        None => inside(&snap.buffer, &p.ranges, *caret),
    };
    (p.state != PreviewState::Nothing && holds).then_some(p)
}

// ## m4b-demofix-3 (F13)
/// Whether `caret` lies inside the span of `units`' non-empty ranges, its ends included.
/// ## m4b-demofix-6 (F13): not at its start right after other text (where two touch, the
/// earlier one is meant).
fn inside(buf: &TextBuffer, units: &[Range<usize>], caret: usize) -> bool {
    let mut span: Option<Range<usize>> = None;
    for u in units.iter().filter(|u| !u.is_empty()) {
        span = Some(match span {
            Some(s) => s.start.min(u.start)..s.end.max(u.end),
            None => u.clone(),
        });
    }
    span.is_some_and(|span| {
        span.start <= caret && caret <= span.end && !after_text(buf, span.start, caret)
    })
}

// ## m4b-demofix-6 (F13)
/// `caret` is `start`, right after a character that is not white space: where two ranges
/// touch, the caret between them means the earlier one.
fn after_text(buf: &TextBuffer, start: usize, caret: usize) -> bool {
    caret == start && caret > 0 && !blank(buf, buf.snap(caret - 1, Bias::Before)..caret)
}

/// What the band shows over `snap` (`None`: no band). The chooser's override wins; otherwise
/// the service's last answer, only when it is about `snap` ([`answer`]) and is not `Nothing`.
pub fn plan(s: &BandState, snap: &Snapshot) -> Option<BandPlan> {
    if let Some(units) = &s.override_ranges {
        let units: SmallVec<[Range<usize>; 2]> =
            units.iter().filter(|r| !r.is_empty()).cloned().collect();
        return (!units.is_empty() && fits(&snap.buffer, &units)).then_some(BandPlan {
            style: BandStyle::Run,
            units,
            from_override: true,
            choices: 0,
            as_one: 0,
        });
    }
    let p = answer(s, snap)?;
    let style = match p.state {
        PreviewState::Units | PreviewState::AskPreselected => BandStyle::Run,
        PreviewState::Uncertain => BandStyle::Uncertain,
        PreviewState::NoConnection => BandStyle::Offline,
        PreviewState::Nothing => return None,
    };
    let units: SmallVec<[Range<usize>; 2]> =
        p.ranges.iter().filter(|r| !r.is_empty()).cloned().collect();
    (!units.is_empty() && fits(&snap.buffer, &units)).then_some(BandPlan {
        style,
        units,
        from_override: false,
        choices: if p.state == PreviewState::AskPreselected {
            p.choices
        } else {
            0
        },
        // ## m3c-t34-editor (named exception)
        as_one: if p.state == PreviewState::Units {
            p.as_one
        } else {
            0
        },
    })
}

/// What the band of `v` shows at its current text (`None`: no band): [`plan`] over the view's
/// state, for the console host and the tests.
pub fn current(v: &EditorView) -> Option<BandPlan> {
    plan(&v.band, &v.model.snapshot())
}

// ## m4b-demofix-6 fix round 2 (R-DF-11)
/// The band's state in `v` (the sql-editor tests read whether it is carried or waiting;
/// feature `test-support`).
#[cfg(feature = "test-support")]
pub fn state(v: &EditorView) -> &BandState {
    &v.band
}

/// The status bar's sentence for the preview at `snap` (`Nothing`: "Nothing to run here";
/// `Uncertain`: "Boundary uncertain: select the statement to run it"); `None` otherwise or
/// when the answer is not of `snap`'s version. Task 34's editor segment reads it (on
/// `EditorEvent::StatusChanged` and every repaint).
pub fn status_message(v: &EditorView, cx: &App) -> Option<SharedString> {
    let s = &v.band;
    if s.override_ranges.is_some() {
        return None;
    }
    let id = match answer(s, &v.model.snapshot())?.state {
        PreviewState::Nothing => "hv-editor-nothing-to-run",
        PreviewState::Uncertain => "hv-editor-uncertain",
        _ => return None,
    };
    Some(crate::commands::message(cx, id, &[]))
}

/// The lines (0-based, end exclusive) of the statement Run would execute at the caret, for the
/// scrollbar marker: from the first unit's first line to the last unit's last line.
pub fn current_statement(s: &BandState, snap: &Snapshot) -> Option<Range<u32>> {
    let p = plan(s, snap)?;
    let first = p.units.first()?;
    let last = p.units.last()?;
    let (a, b) = unit_lines(&snap.buffer, first.start..last.end);
    Some(a..b + 1)
}

/// The first and last line of the non-empty range `r` (a range that ends at a line's start does
/// not reach that line).
pub(crate) fn unit_lines(buf: &TextBuffer, r: Range<usize>) -> (u32, u32) {
    let line = |b: usize| u32::try_from(buf.byte_to_line(b)).unwrap_or(u32::MAX);
    let a = line(r.start);
    let b = line(r.end.saturating_sub(1).max(r.start));
    (a, b.max(a))
}

/// One gutter bar of the band.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GutterBar {
    /// Lines, end exclusive.
    pub lines: Range<u32>,
    pub style: BandStyle,
    /// One of several units: a 2 px gap from its neighbour.
    pub gap: bool,
    /// An executed (green) bar is already at x = 4: this one moves to x = 2.
    pub shifted: bool,
}

/// A hint at the end of a unit's first line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewHint {
    /// "2 of 3": unit `i` (1-based) of `n`.
    Unit { i: usize, n: usize },
    /// "boundary uncertain", with the ink alert glyph.
    Uncertain,
    /// "not connected", with the unplug glyph.
    Offline,
    // ## m3a-t33-exec-ui (named exception)
    /// "2 choices", with the chevrons-up-down glyph: Run would open the chooser.
    Choices { n: u32 },
    // ## m3c-t34-editor
    /// "as one · 2 statements", with the layers glyph: Run sends the selection as one unit.
    AsOne { n: u32 },
}

/// One rectangle of the band, in window coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BandRect {
    pub bounds: Bounds<Pixels>,
    pub style: BandStyle,
    /// The exact tint on a shared line (not the full row).
    pub exact: bool,
    /// The first line of a unit after the first: a 1 px `panel` line on its top edge.
    pub separator: bool,
}

/// What the gutter and the end-of-line hints take from the band over one frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BandFrame {
    pub bars: SmallVec<[GutterBar; 2]>,
    pub hints: SmallVec<[(u32, PreviewHint); 2]>,
}

/// Whether `s` (text outside a unit on its line) holds only blanks, after an optional leading
/// terminator when `after` is set.
/// Scanned in place (no copy of a long line), stopping at the first other character.
fn blank_outside(buf: &TextBuffer, r: Range<usize>, after: bool) -> bool {
    let mut terminator = after;
    for chunk in buf.chunks_in(r) {
        for c in chunk.chars() {
            if c.is_whitespace() {
                continue;
            }
            if terminator && c == ';' {
                terminator = false;
                continue;
            }
            return false;
        }
    }
    true
}

/// The first byte of `r` that is not blank (`r.end` when all of it is).
fn first_non_blank(buf: &TextBuffer, r: Range<usize>) -> usize {
    let mut at = r.start;
    for chunk in buf.chunks_in(r.clone()) {
        for (i, c) in chunk.char_indices() {
            if !c.is_whitespace() {
                return at + i;
            }
        }
        at += chunk.len();
    }
    r.end
}

/// How far back a unit's end is trimmed of blanks and its terminator.
const TRIM_WINDOW: usize = 256;

/// `r.end` less the blanks, one `;` and the blanks before it at its end (looking at most
/// [`TRIM_WINDOW`] bytes back, so a long line is never copied whole).
fn trim_terminator(buf: &TextBuffer, r: Range<usize>) -> usize {
    let lo = buf
        .snap(r.end.saturating_sub(TRIM_WINDOW).max(r.start), Bias::Before)
        .max(r.start);
    let tail = buf.slice(lo..r.end);
    let t = tail.trim_end();
    let t = t.strip_suffix(';').unwrap_or(t).trim_end();
    lo + t.len()
}

/// Builds the band's rectangles for this frame into `s` and returns its gutter bars and hints
/// (called in prepaint, after the frame's layout is known).
pub(crate) fn layout(
    s: &mut BandState,
    marks: &MarkStore,
    layout: &FrameLayout,
    snap: &Snapshot,
) -> BandFrame {
    s.rects.clear();
    s.rects_version = Some(snap.version);
    let mut out = BandFrame::default();
    let Some(plan) = plan(s, snap) else {
        return out;
    };
    let buf = &snap.buffer;
    let rows = layout.rows();
    let area = rows.bounds;
    let lh = rows.line_height;
    let n = plan.units.len();
    let multi = n > 1;
    for (ui, u) in plan.units.iter().enumerate() {
        let (l0, l1) = unit_lines(buf, u.clone());
        out.bars.push(GutterBar {
            lines: l0..l1 + 1,
            style: plan.style,
            gap: multi,
            shifted: marks.executed_bar_on(buf, l0..l1 + 1),
        });
        let hint = match plan.style {
            BandStyle::Uncertain => Some(PreviewHint::Uncertain),
            BandStyle::Offline => Some(PreviewHint::Offline),
            // ## m3a-t33-exec-ui (named exception): the chooser's count on the first unit.
            BandStyle::Run if ui == 0 && plan.choices > 1 => {
                Some(PreviewHint::Choices { n: plan.choices })
            }
            // ## m3c-t34-editor (named exception): "as one · 2 statements" on its first line.
            BandStyle::Run if ui == 0 && plan.as_one > 1 => {
                Some(PreviewHint::AsOne { n: plan.as_one })
            }
            BandStyle::Run if multi => Some(PreviewHint::Unit { i: ui + 1, n }),
            BandStyle::Run => None,
        };
        if let Some(h) = hint {
            out.hints.push((l0, h));
        }
        let first = l0.max(rows.first_line);
        let last = l1.min(rows.last_line);
        // ## m3c-t32-fold (named exception, fix round 1 M7): the painted rows only, never the
        // hidden lines of a folded unit one by one.
        for row in layout.rows_in(first, last) {
            let line = row.line;
            let lr = buf.line_range(line as usize, false);
            let left_out =
                line == l0 && !blank_outside(buf, lr.start..u.start.max(lr.start), false);
            let right_out =
                line == l1 && u.end < lr.end && !blank_outside(buf, u.end..lr.end, true);
            if !left_out && !right_out {
                s.rects.push(BandRect {
                    // ## m5-t12b (named line): every visual row of a wrapped line.
                    bounds: Bounds::new(
                        point(area.left(), row.top),
                        size(area.size.width, row.bottom(lh) - row.top),
                    ),
                    style: plan.style,
                    exact: false,
                    separator: multi && ui > 0 && line == l0,
                });
                continue;
            }
            // The exact tint: the unit's characters on this line, blanks and the terminator
            // trimmed off its end.
            let c0 = if line == l0 {
                u.start.max(lr.start)
            } else {
                first_non_blank(buf, lr.clone())
            };
            let c1 = if line == l1 {
                trim_terminator(buf, c0..u.end.min(lr.end))
            } else {
                lr.end
            };
            if c1 <= c0 {
                continue;
            }
            // ## m5-t12b (named lines): one exact tint per visual row it covers.
            for (a, b, top) in layout.spans(row, &(c0..c1), false) {
                let x0 = px((layout.origin_x + f64::from(a)) as f32);
                let x1 = px((layout.origin_x + f64::from(b)) as f32);
                s.rects.push(BandRect {
                    bounds: Bounds::new(point(x0, top), size(x1 - x0, lh)),
                    style: plan.style,
                    exact: true,
                    separator: false,
                });
            }
        }
    }
    out
}

/// The band's inks: the `blue_tint` fill at .55 (dark) or .8 (light) of its alpha, the neutral
/// `hover` fill, the separator's `panel`, the uncertain tint's dashed `text_3` edge.
pub(crate) struct BandInks {
    pub run: Hsla,
    pub neutral: Hsla,
    pub separator: Hsla,
    pub dash: Hsla,
}

impl BandInks {
    pub fn of(cx: &App) -> Self {
        let theme = cx
            .try_global::<Theme>()
            .copied()
            .unwrap_or_else(|| Theme::new(ThemeMode::Dark));
        let c = &theme.tokens.colors;
        let mut run = c.blue_tint.to_hsla();
        run.a *= match theme.mode {
            ThemeMode::Dark => 0.55,
            ThemeMode::Light => 0.8,
        };
        BandInks {
            run,
            neutral: c.hover.to_hsla(),
            separator: c.panel.to_hsla(),
            dash: c.text_3.to_hsla(),
        }
    }
}

/// Paints the band built for this frame (clipped to the text area by the caller). Nothing when
/// the rectangles are of another version than the frame's text.
pub fn paint_band(
    p: &BandState,
    rows: &VisibleRows,
    snap: &Snapshot,
    window: &mut Window,
    cx: &mut App,
) {
    let _ = rows;
    if p.rects.is_empty() || p.rects_version != Some(snap.version) {
        return;
    }
    let inks = BandInks::of(cx);
    for r in &p.rects {
        let color = match r.style {
            BandStyle::Run => inks.run,
            BandStyle::Uncertain | BandStyle::Offline => inks.neutral,
        };
        window.paint_quad(fill(r.bounds, color));
        if r.separator {
            window.paint_quad(fill(
                Bounds::new(r.bounds.origin, size(r.bounds.size.width, px(1.0))),
                inks.separator,
            ));
        }
        if r.exact && r.style == BandStyle::Uncertain {
            crate::gutter::dashed_hline(
                window,
                point(r.bounds.left(), r.bounds.bottom() - px(1.0)),
                r.bounds.size.width,
                inks.dash,
            );
        }
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, div, px};
    use hacivat_text::{ChangeDesc, TokenOracle};
    use hacivat_ui_core::gpui_surface::{IntoElement, ParentElement as _, Render, Styled as _};
    use smallvec::smallvec;

    use super::*;
    use crate::config::{DocContext, DocId, EditorConfig};
    use crate::service::{
        DecorationSource, InvalidateFn, LanguageService, NoTokens, StatementSpan,
    };

    /// A service whose preview is the statement around each caret (split on `;`), at every
    /// version it is asked: what a fresh analysis answers.
    struct Statements;

    impl LanguageService for Statements {
        fn open(&self, _: DocId, _: &Snapshot, _: DocContext, _: &mut App) {}
        fn set_context(&self, _: DocId, _: DocContext, _: &mut App) {}
        fn change(&self, _: DocId, _: &Snapshot, _: &ChangeDesc, _: &mut App) {}
        fn close(&self, _: DocId) {}
        fn on_update(&self, _: DocId, _: InvalidateFn) {}
        fn statements(&self, _: DocId, _: u64, _: Range<usize>) -> Arc<[StatementSpan]> {
            Arc::from(Vec::new())
        }
        fn exec_preview(&self, _: DocId, _: u64, _: &ExecAt, _: ExecAction) -> Option<ExecPreview> {
            Some(ExecPreview {
                ranges: smallvec![0..8],
                state: PreviewState::Units,
                choices: 0,
                as_one: 0,
                reach: None,
            })
        }
        fn token_oracle(&self, _: DocId) -> Rc<dyn TokenOracle> {
            Rc::new(NoTokens)
        }
        fn decoration_sources(&self, _: DocId) -> SmallVec<[Rc<dyn DecorationSource>; 2]> {
            SmallVec::new()
        }
    }

    struct Host {
        editor: Entity<EditorView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(800.0)).h(px(300.0)).child(self.editor.clone())
        }
    }

    fn open<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
    ) -> (Entity<EditorView>, &'a mut VisualTestContext) {
        open_with(cx, text, Rc::new(Statements))
    }

    // ## m4b-demofix-3 (F13): over any service.
    fn open_with<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
        service: Rc<dyn LanguageService>,
    ) -> (Entity<EditorView>, &'a mut VisualTestContext) {
        let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
        let out = slot.clone();
        let text = text.to_string();
        let (_, vcx) = cx.add_window_view(move |window, cx| {
            let editor = cx.new(|cx| {
                EditorView::new(
                    DocId(28),
                    &text,
                    EditorConfig::default(),
                    service,
                    Rc::new(|_: &App| "Console 1".into()),
                    window,
                    cx,
                )
            });
            *out.borrow_mut() = Some(editor.clone());
            Host { editor }
        });
        let editor = slot.borrow().clone().unwrap();
        (editor, vcx)
    }

    fn settle(vcx: &mut VisualTestContext) {
        vcx.executor().advance_clock(PREVIEW_DELAY);
        vcx.run_until_parked();
    }

    fn band(e: &Entity<EditorView>, vcx: &VisualTestContext) -> Option<BandPlan> {
        vcx.read(|cx| {
            let v = e.read(cx);
            plan(&v.band, &v.model.snapshot())
        })
    }

    /// The chooser's hover wins over the service; an open composition asks nothing and carries
    /// the band through the composition's edits (never asked again), and the band asks again
    /// after the commit. ## m4b-demofix-3 (F13): the carried band stays through the end of the
    /// composition until that answer (it never goes for a frame).
    #[gpui::test]
    fn chooser_override_wins_and_composition_freezes(cx: &mut TestAppContext) {
        let (e, vcx) = open(cx, "SELECT 1; SELECT 2;");
        e.update(vcx, |v, cx| v.select_range(3..3, cx));
        settle(vcx);
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![0..8]));
        // The chooser hovers the second statement: its range wins.
        e.update(vcx, |v, cx| {
            v.set_preview_override(Some(smallvec![10..18]), cx)
        });
        let p = band(&e, vcx).unwrap();
        assert_eq!((p.units.to_vec(), p.from_override), (vec![10..18], true));
        e.update(vcx, |v, cx| v.set_preview_override(None, cx));
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![0..8]));

        // A composition opens at offset 3 and marks "xyz" there.
        e.update(vcx, |v, cx| {
            v.composition_changed(true, cx);
            let now = cx.background_executor().now();
            let c = v
                .ime
                .mark(&mut v.model, None, "xyz", None, now)
                .expect("the mark applies");
            v.apply_committed(c, hacivat_text::UserEvent::InputTypeCompose, cx);
        });
        settle(vcx);
        let frozen = vcx.read(|cx| e.read(cx).band.is_pending());
        assert!(!frozen, "no query while composing");
        // The band grew with the marked text (a container range): 0..11, never re-asked.
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![0..11]));
        // The composition ends: the carried band stays until the band's next answer (the
        // service answers 0..8 here).
        e.update(vcx, |v, cx| {
            v.ime.unmark(&mut v.model);
            v.composition_changed(false, cx);
        });
        assert_eq!(
            band(&e, vcx).map(|p| p.units.to_vec()),
            Some(vec![0..11]),
            "the carried band right after the composition"
        );
        assert!(vcx.read(|cx| e.read(cx).band.is_pending()));
        settle(vcx);
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![0..8]));
    }

    fn snap_at(text: &str, anchor: usize, head: usize, version: u64) -> Snapshot {
        Snapshot {
            buffer: TextBuffer::from_str(text),
            selection: hacivat_text::SelectionSet::single(hacivat_text::SelectionRange {
                anchor,
                head,
                goal_x: None,
                assoc: Bias::After,
            }),
            version,
        }
    }

    // ## m5-t46 (C-M5-2)
    /// A letter typed right before a quote the service named as closing a token is inside
    /// that token: it makes no string prefix. Before any other quote (an opening one, or any
    /// quote without token info) it still may (`E'`, `B'`, `X'`, `N'`, `U&'`, `_utf8mb4'`).
    #[test]
    fn a_letter_before_a_closing_quote_makes_no_prefix() {
        // `select 'abX'`: `X` typed at 10 before the string's closing quote (11).
        let buf = TextBuffer::from_str("select 'abX' from t");
        assert!(!moves_boundary_in(&buf, 10..11, None, &[11]));
        assert!(
            moves_boundary_in(&buf, 10..11, None, &[]),
            "without token info the M4b rule stands"
        );
        assert!(
            moves_boundary_in(&buf, 10..11, None, &[12]),
            "another closing quote does not count"
        );
        // A prefix before an opening quote, whatever closes elsewhere.
        for (text, typed, closing) in [
            ("select E'a' from t", 7..8, 10),
            ("select B'1' from t", 7..8, 10),
            ("select X'1' from t", 7..8, 10),
            ("select N'a' from t", 7..8, 10),
            ("select U&'a' from t", 7..9, 11),
            ("select _utf8mb4'a' from t", 7..15, 17),
            ("select U&\"a\" from t", 7..9, 11),
        ] {
            let buf = TextBuffer::from_str(text);
            assert!(
                moves_boundary_in(&buf, typed.clone(), None, &[closing]),
                "{text:?}"
            );
        }
        // Text that may move a boundary anyway still does before a closing quote.
        let buf = TextBuffer::from_str("select 'a\\X' from t");
        assert!(moves_boundary_in(&buf, 10..11, None, &[11]), "after `\\`");
        let buf = TextBuffer::from_str("select 'a;' from t");
        assert!(moves_boundary_in(&buf, 9..10, None, &[10]), "a terminator");
    }

    // ## m4b-demofix-3 (F13)
    /// A carried answer (mapped through edits, or asked at another place) is drawn only while
    /// the main caret or selection lies inside its units' span, ends included; a `Nothing` is
    /// never carried; an answer of another version is never drawn.
    #[test]
    fn a_carried_answer_is_drawn_only_while_the_caret_is_inside_it() {
        let text = "SELECT 1; SELECT 2;";
        let mut s = BandState {
            last: Some(ExecPreview {
                ranges: smallvec![0..11],
                state: PreviewState::Units,
                choices: 0,
                as_one: 0,
                reach: None,
            }),
            last_version: 4,
            asked_at: Some(ExecAt::Carets(smallvec![1])),
            carried: true,
            ..BandState::default()
        };
        for (a, h, drawn) in [
            (3, 3, true),
            (0, 0, true),
            (11, 11, true),
            (12, 12, false),
            // ## m4b-demofix-3 fix round 1 (I1): never a caret's answer over a selection.
            (2, 9, false),
            (2, 14, false),
        ] {
            assert_eq!(
                plan(&s, &snap_at(text, a, h, 4)).is_some(),
                drawn,
                "carried, at {a}..{h}"
            );
        }
        assert_eq!(plan(&s, &snap_at(text, 3, 3, 5)), None, "another version");
        // Not carried: at the place it was asked it is the answer; elsewhere, only inside it.
        s.carried = false;
        assert!(plan(&s, &snap_at(text, 1, 1, 4)).is_some());
        assert!(plan(&s, &snap_at(text, 5, 5, 4)).is_some(), "moved inside");
        assert_eq!(plan(&s, &snap_at(text, 14, 14, 4)), None, "moved out");
        assert_eq!(
            plan(&s, &snap_at(text, 2, 9, 4)),
            None,
            "a selection inside it"
        );
        // ## m4b-demofix-3 fix round 1 (I1): an answer asked at a selection is drawn only at
        // that very selection, never at a caret inside it.
        s.asked_at = Some(ExecAt::Selections(smallvec![0..11]));
        assert!(plan(&s, &snap_at(text, 0, 11, 4)).is_some());
        assert_eq!(plan(&s, &snap_at(text, 3, 3, 4)), None, "a caret inside it");
        assert_eq!(plan(&s, &snap_at(text, 0, 9, 4)), None, "another selection");
        s.carried = true;
        assert_eq!(plan(&s, &snap_at(text, 0, 11, 4)), None, "carried");
        assert_eq!(plan(&s, &snap_at(text, 3, 3, 4)), None, "carried, a caret");
        s.asked_at = Some(ExecAt::Carets(smallvec![1]));
        // A carried `Nothing` says nothing.
        s.carried = true;
        if let Some(p) = s.last.as_mut() {
            p.state = PreviewState::Nothing;
        }
        assert_eq!(plan(&s, &snap_at(text, 3, 3, 4)), None);
    }

    /// Typing, then composing within 50 ms: the band asks nothing while composing, and the
    /// answer of the text before the typing is carried through the typing and the composition,
    /// whichever comes first, the freeze or the first marked text; it asks again after the
    /// composition. ## m4b-demofix-3 (F13) (was: no band, review round 1, Critical 2).
    #[gpui::test]
    fn a_composition_begun_while_a_query_is_pending_carries_the_band(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        for freeze_first in [true, false] {
            let (e, vcx) = open(cx, "SELECT 1; SELECT 2;");
            e.update(vcx, |v, cx| v.select_range(3..3, cx));
            settle(vcx);
            assert!(band(&e, vcx).is_some());
            e.update_in(vcx, |v, window, cx| {
                v.replace_text_in_range(None, "q", window, cx);
            });
            assert!(vcx.read(|cx| e.read(cx).band.is_pending()));
            e.update(vcx, |v, cx| {
                if freeze_first {
                    v.composition_changed(true, cx);
                }
                let now = cx.background_executor().now();
                let c = v
                    .ime
                    .mark(&mut v.model, None, "xyz", None, now)
                    .expect("the mark applies");
                v.apply_committed(c, hacivat_text::UserEvent::InputTypeCompose, cx);
                if !freeze_first {
                    v.composition_changed(true, cx);
                }
            });
            assert!(!vcx.read(|cx| e.read(cx).band.is_pending()));
            assert_eq!(
                band(&e, vcx).map(|p| p.units.to_vec()),
                Some(vec![0..12]),
                "freeze first: {freeze_first}"
            );
            settle(vcx);
            assert_eq!(
                band(&e, vcx).map(|p| p.units.to_vec()),
                Some(vec![0..12]),
                "freeze first: {freeze_first}, settled: nothing asked while composing"
            );
        }
    }

    // ## m4b-demofix-3 (F13): a service whose analysis of the new text lands when the test says.

    /// Answers `answer` (the test sets it; `None`: no analysis of this version yet).
    #[derive(Default)]
    struct Landing {
        answer: RefCell<Option<ExecPreview>>,
        // ## m4b-demofix-6 fix round 2 (R-DF-11)
        /// `preview_now`: the service answers the version just committed at once.
        now: std::cell::Cell<bool>,
    }

    impl Landing {
        fn set(&self, r: Option<Range<usize>>) {
            *self.answer.borrow_mut() = r.map(|r| ExecPreview {
                ranges: smallvec![r],
                state: PreviewState::Units,
                choices: 0,
                as_one: 0,
                reach: None,
            });
        }

        // ## m4b-demofix-6 (F13)
        /// The analysis lands: Run at the caret sends `units`, of the statement whose smart
        /// range is `reach` (what `sql_split::exec_range` answers for these texts): open when
        /// the unit ends where the smart range does (no terminator), closed otherwise.
        fn land(&self, units: Range<usize>, reach: Range<usize>) {
            let end = if units.end == reach.end {
                ReachEnd::Open { quote: None }
            } else {
                ReachEnd::Closed
            };
            self.land_as(units, reach, end);
        }

        // ## m4b-demofix-6 fix round 1 (I2)
        fn land_as(&self, units: Range<usize>, reach: Range<usize>, end: ReachEnd) {
            *self.answer.borrow_mut() = Some(ExecPreview {
                ranges: smallvec![units],
                state: PreviewState::Units,
                choices: 0,
                as_one: 0,
                reach: Some(crate::service::CaretReach {
                    smart: reach,
                    end,
                    delimiter: None,
                    closing_quotes: SmallVec::new(),
                    zone: None,
                }),
            });
        }
    }

    struct LandingService(Rc<Landing>);

    impl LanguageService for LandingService {
        fn open(&self, _: DocId, _: &Snapshot, _: DocContext, _: &mut App) {}
        fn set_context(&self, _: DocId, _: DocContext, _: &mut App) {}
        fn change(&self, _: DocId, _: &Snapshot, _: &ChangeDesc, _: &mut App) {}
        fn close(&self, _: DocId) {}
        fn on_update(&self, _: DocId, _: InvalidateFn) {}
        fn statements(&self, _: DocId, _: u64, _: Range<usize>) -> Arc<[StatementSpan]> {
            Arc::from(Vec::new())
        }
        fn exec_preview(&self, _: DocId, _: u64, _: &ExecAt, _: ExecAction) -> Option<ExecPreview> {
            self.0.answer.borrow().clone()
        }
        fn preview_now(&self, _: DocId) -> bool {
            self.0.now.get()
        }
        fn token_oracle(&self, _: DocId) -> Rc<dyn TokenOracle> {
            Rc::new(NoTokens)
        }
        fn decoration_sources(&self, _: DocId) -> SmallVec<[Rc<dyn DecorationSource>; 2]> {
            SmallVec::new()
        }
    }

    /// Draws a frame and returns how many band rectangles it painted for the text on screen
    /// (rectangles of another version are never painted: `paint_band`).
    fn painted(e: &Entity<EditorView>, vcx: &mut VisualTestContext) -> usize {
        vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
        vcx.run_until_parked();
        vcx.read(|cx| {
            let v = e.read(cx);
            let version = v.model.snapshot().version;
            if v.band.rects_version == Some(version) {
                v.band.rects.len()
            } else {
                0
            }
        })
    }

    // ## m4b-demofix-3 (F13)
    /// PO demo F13: the band under the caret never goes for a frame while typing. Each
    /// keystroke's frame paints the last answer carried through the edit (the statement grown by
    /// what was typed), also after the 50 ms timer asks while the analysis of the new text has
    /// not landed (`None`); the answer that lands is the same range, so nothing jumps.
    #[gpui::test]
    fn typing_never_takes_the_band_away_for_a_frame(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        let landing = Rc::new(Landing::default());
        let (e, vcx) = open_with(
            cx,
            "SELECT 1; SELECT 2;",
            Rc::new(LandingService(landing.clone())),
        );
        landing.set(Some(0..8));
        e.update(vcx, |v, cx| v.select_range(8..8, cx));
        settle(vcx);
        assert_eq!(painted(&e, vcx), 1);
        // The analysis of each new text lags: nothing answers until the test says.
        landing.set(None);
        for (i, ch) in ["0", "0", "0"].into_iter().enumerate() {
            e.update_in(vcx, |v, window, cx| {
                v.replace_text_in_range(None, ch, window, cx);
            });
            assert_eq!(
                band(&e, vcx).map(|p| p.units.to_vec()),
                Some(vec![0..9 + i]),
                "keystroke {i}: the band carried through the edit"
            );
            assert_eq!(
                painted(&e, vcx),
                1,
                "keystroke {i}: its frame paints the band"
            );
            // Half the timer: a fast typist's next key comes before it fires.
            vcx.executor().advance_clock(PREVIEW_DELAY / 2);
            vcx.run_until_parked();
            assert_eq!(painted(&e, vcx), 1, "keystroke {i}, 25 ms on");
        }
        // The timer fires with no analysis yet: the carried band stays.
        settle(vcx);
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![0..11]));
        assert_eq!(painted(&e, vcx), 1, "asked before the analysis landed");
        // The analysis lands with the same range: the band does not move.
        landing.set(Some(0..11));
        e.update(vcx, |v, cx| on_update(v, Refresh::AnalysisLanded, cx));
        let p = band(&e, vcx).unwrap();
        assert_eq!(p.units.to_vec(), vec![0..11]);
        assert!(
            !vcx.read(|cx| e.read(cx).band.carried),
            "the answer, not a carried one"
        );
        assert_eq!(painted(&e, vcx), 1);
        // A `None` where the answer was given withdraws it (a new SQL context's split pending).
        landing.set(None);
        e.update(vcx, |v, cx| on_update(v, Refresh::AnalysisLanded, cx));
        assert_eq!(band(&e, vcx), None);
        assert_eq!(painted(&e, vcx), 0);
    }

    // ## m4b-demofix-6 (F13): the PO demo's remaining blinks, frame by frame, with the
    // analysis of every new text held back until the test lands it.

    /// Types `s` at the caret and checks the band in the keystroke's frame, 25 ms on, and
    /// after the 50 ms timer asked while the analysis has not landed (`None`).
    fn type_and_hold(e: &Entity<EditorView>, vcx: &mut VisualTestContext, s: &str, what: &str) {
        use gpui::EntityInputHandler as _;
        e.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, s, window, cx);
        });
        assert_ne!(
            painted(e, vcx),
            0,
            "{what}: the keystroke's frame paints the band"
        );
        vcx.executor().advance_clock(PREVIEW_DELAY / 2);
        vcx.run_until_parked();
        assert_ne!(painted(e, vcx), 0, "{what}: 25 ms on");
        settle(vcx);
        assert_ne!(
            painted(e, vcx),
            0,
            "{what}: asked before the analysis landed"
        );
    }

    /// The analysis of the text lands (`units` of the statement `reach`): the band is that
    /// answer, painted.
    fn land(
        e: &Entity<EditorView>,
        vcx: &mut VisualTestContext,
        landing: &Landing,
        units: Range<usize>,
        reach: Range<usize>,
    ) {
        landing.land(units.clone(), reach);
        e.update(vcx, |v, cx| on_update(v, Refresh::AnalysisLanded, cx));
        assert_eq!(band(e, vcx).map(|p| p.units.to_vec()), Some(vec![units]));
        assert!(!vcx.read(|cx| e.read(cx).band.carried), "the answer itself");
        assert_eq!(painted(e, vcx), 1);
        landing.set(None);
    }

    fn open_landing<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
        caret: usize,
        units: Range<usize>,
        reach: Range<usize>,
    ) -> (Entity<EditorView>, &'a mut VisualTestContext, Rc<Landing>) {
        let end = if units.end == reach.end {
            ReachEnd::Open { quote: None }
        } else {
            ReachEnd::Closed
        };
        open_landing_as(cx, text, caret, units, reach, end)
    }

    // ## m4b-demofix-6 fix round 1 (I2)
    fn open_landing_as<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
        caret: usize,
        units: Range<usize>,
        reach: Range<usize>,
        end: ReachEnd,
    ) -> (Entity<EditorView>, &'a mut VisualTestContext, Rc<Landing>) {
        let landing = Rc::new(Landing::default());
        let (e, vcx) = open_with(cx, text, Rc::new(LandingService(landing.clone())));
        landing.land_as(units.clone(), reach, end);
        e.update(vcx, |v, cx| v.select_range(caret..caret, cx));
        settle(vcx);
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![units]));
        assert_eq!(painted(&e, vcx), 1);
        landing.set(None);
        (e, vcx, landing)
    }

    /// PO demo F13, case 1: a space at the end of a statement with no terminator yet, then the
    /// first letter of the next word. When the analysis of `select ` lands between the two, it
    /// answers the statement without the space (`select`), the caret after the space trailing
    /// it on its line; the letter typed there continues the statement, so the band carries it
    /// and grows by the word, as the next answer will say.
    #[gpui::test]
    fn a_space_then_a_word_after_an_open_statement_keep_the_band(cx: &mut TestAppContext) {
        let (e, vcx, landing) = open_landing(cx, "select", 6, 0..6, 0..6);
        type_and_hold(&e, vcx, " ", "the space");
        land(&e, vcx, &landing, 0..6, 0..6);
        type_and_hold(&e, vcx, "a", "the next word's first letter");
        assert_eq!(
            band(&e, vcx).map(|p| p.units.to_vec()),
            Some(vec![0..8]),
            "the statement grew by the letter"
        );
        type_and_hold(&e, vcx, "d", "the next word's second letter");
        land(&e, vcx, &landing, 0..9, 0..9);
        // Fast: the space and the letter before any answer.
        type_and_hold(&e, vcx, " ", "a fast space");
        type_and_hold(&e, vcx, "n", "a fast letter");
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![0..11]));
    }

    /// PO demo F13, case 2: at the end of a line, every space typed after the statement (after
    /// its terminator, or after a statement with none, or before a line break) keeps the band:
    /// Run at a caret trailing a statement on its line, with only blanks after it, runs it.
    /// (The answers are the real splitter's for these texts: `select ad\n` is one exact
    /// statement; a statement after it with no `;` between would make the boundary uncertain.)
    #[gpui::test]
    fn spaces_after_a_statement_at_its_line_end_keep_the_band(cx: &mut TestAppContext) {
        for (text, caret, units, reach) in [
            ("select 1;", 9, 0..8, 0..9),
            ("select ad", 9, 0..9, 0..9),
            ("select 1;\nselect 2;", 9, 0..8, 0..9),
            ("select ad\n", 9, 0..9, 0..9),
        ] {
            let (e, vcx, landing) = open_landing(cx, text, caret, units.clone(), reach.clone());
            for i in 0..3 {
                type_and_hold(&e, vcx, " ", &format!("{text:?}: space {i}"));
                land(&e, vcx, &landing, units.clone(), reach.clone());
            }
        }
    }

    /// Moves the main caret to `at` with a mouse click, and checks the band in the press's
    /// frame, the release's, and 25 ms on (before the timer asks).
    fn click_at(e: &Entity<EditorView>, vcx: &mut VisualTestContext, at: usize) -> usize {
        use gpui::{Modifiers, MouseButton};
        let p = vcx.read(|cx| {
            let l = e.read(cx).last_layout().unwrap().clone();
            let b = l.bounds_for_range(at..at).unwrap();
            point(
                b.origin.x + px(0.5),
                b.origin.y + l.rows().line_height / 2.0,
            )
        });
        vcx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        let mut frames = painted(e, vcx);
        vcx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
        frames += painted(e, vcx);
        vcx.executor().advance_clock(PREVIEW_DELAY / 2);
        vcx.run_until_parked();
        frames += painted(e, vcx);
        let caret = vcx.read(|cx| e.read(cx).model.snapshot().selection.main().head);
        assert_eq!(caret, at, "the click put the caret there");
        frames
    }

    /// PO demo F13, case 3: clicks that move the caret within the statement Run means (its
    /// text, right after its terminator, the blanks after it before a line break) keep the band
    /// in every frame until the answer; a click where Run means something else (a blank line
    /// between statements, the next statement, the start of a statement that touches the one
    /// before) withdraws it until the answer there.
    #[gpui::test]
    fn clicks_keep_the_band_only_where_run_means_the_statement(cx: &mut TestAppContext) {
        let line = "select ad, nufus from sehir where ad like 'İ%';";
        let text = format!("{line}   \n\nselect 2;select 3;");
        let end = line.len();
        let units = 0..end - 1;
        let reach = 0..end;
        let (e, vcx, landing) = open_landing(cx, &text, 3, units.clone(), reach.clone());
        // Each click inside: the analysis answers at once there (the same answer).
        for (at, what) in [
            (20, "the middle of the line"),
            (end, "right after the terminator"),
            (end + 2, "among the blanks before the line break"),
            (end + 3, "the line's end"),
            (5, "back in the middle"),
            (end + 3, "the line's end again"),
        ] {
            assert_eq!(
                click_at(&e, vcx, at),
                3,
                "{what}: every frame paints the band"
            );
            landing.land(units.clone(), reach.clone());
            settle(vcx);
            assert_eq!(painted(&e, vcx), 1, "{what}: the answer there");
            landing.set(None);
        }
        // Clicks where Run means something else: no band until the answer there.
        let second = end + 5;
        let third = second + "select 2;".len();
        for (at, what) in [
            (end + 4, "the blank line"),
            (second + 3, "the next statement"),
        ] {
            assert_eq!(click_at(&e, vcx, at), 0, "{what}");
            landing.land(units.clone(), reach.clone());
            e.update(vcx, |v, cx| v.select_range(3..3, cx));
            settle(vcx);
            landing.set(None);
        }
        // Where two statements touch, a caret between them means the earlier one: the earlier
        // one's answer holds there, the later one's does not.
        landing.land(second..third - 1, second..third);
        e.update(vcx, |v, cx| v.select_range(second + 2..second + 2, cx));
        settle(vcx);
        landing.set(None);
        assert_eq!(
            click_at(&e, vcx, third),
            3,
            "right after the earlier one's terminator"
        );
        landing.land(third..third + 8, third..third + 9);
        e.update(vcx, |v, cx| v.select_range(third + 2..third + 2, cx));
        settle(vcx);
        landing.set(None);
        assert_eq!(
            click_at(&e, vcx, third),
            0,
            "the start of a statement right after the one before"
        );
    }

    // ## m4b-demofix-6 fix round 1 (I3)
    /// A statement's first word says what it is (`COPY`, `BEGIN`): text typed into it
    /// withdraws the band until the answer. Blanks typed before it keep the band, and the caret
    /// before them holds nothing (a smart range starts at a token: Run there runs nothing).
    #[gpui::test]
    fn typing_into_a_statement_s_first_word_withdraws_the_band(cx: &mut TestAppContext) {
        let (e, vcx, _landing) = open_landing(cx, "select 1;\nselect 2;", 12, 10..18, 10..19);
        e.update(vcx, |v, cx| v.select_range(10..10, cx));
        assert_eq!(painted(&e, vcx), 1, "its first character");
        assert_eq!(type_text(&e, vcx, "x"), None, "a letter in its first word");
        let (e, vcx, _landing) = open_landing(cx, "select 1;\nselect 2;", 12, 10..18, 10..19);
        e.update(vcx, |v, cx| v.select_range(10..10, cx));
        type_and_hold(&e, vcx, " ", "a space before it");
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![11..19]));
        e.update(vcx, |v, cx| v.select_range(10..10, cx));
        assert_eq!(
            band(&e, vcx),
            None,
            "before the space: Run there runs nothing"
        );
    }

    /// A word typed after a terminated statement on its line starts another one: the carried
    /// band of the first is withdrawn at once (Run at that caret no longer means it). After a
    /// line break typed at an open statement's end the band is withdrawn too, and stays so for
    /// a word typed on the new line until the answer (fix round 1, I1: the carry never grows a
    /// statement across a line break).
    #[gpui::test]
    fn a_word_after_the_terminator_or_a_line_break_withdraws_the_band(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler as _;
        let (e, vcx, _landing) = open_landing(cx, "select 1;", 9, 0..8, 0..9);
        type_and_hold(&e, vcx, " ", "a space after the terminator");
        e.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, "x", window, cx);
        });
        assert_eq!(band(&e, vcx), None, "Run there means the new statement");
        assert_eq!(painted(&e, vcx), 0);
        // A line break after a statement with no terminator: Run on the empty line runs
        // nothing; the word typed there continues the statement.
        let (e, vcx, _landing) = open_landing(cx, "select ad", 9, 0..9, 0..9);
        e.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, "\n", window, cx);
        });
        assert_eq!(band(&e, vcx), None, "Run on the empty line runs nothing");
        e.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, "f", window, cx);
        });
        assert_eq!(band(&e, vcx), None, "never grown across the line break");
    }

    /// Types `s` at the caret (one edit, as a paste) and returns the band's units.
    fn type_text(
        e: &Entity<EditorView>,
        vcx: &mut VisualTestContext,
        s: &str,
    ) -> Option<Vec<Range<usize>>> {
        use gpui::EntityInputHandler as _;
        e.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, s, window, cx);
        });
        band(e, vcx).map(|p| p.units.to_vec())
    }

    // ## m4b-demofix-6 fix round 1 (I1, M5)
    /// What is typed after an open statement grows it only by what cannot move a boundary: its
    /// terminator closes it (the band stays, never on the `;`), the next statement typed or
    /// pasted after that withdraws it, so do a line comment and a quote. Inside a quote that
    /// runs to the end of the text, what is typed is in it until the closing quote. A
    /// terminator typed inside a statement withdraws the band.
    #[gpui::test]
    fn text_after_an_open_statement_grows_it_only_by_its_words(cx: &mut TestAppContext) {
        let one = |s: Range<usize>| Some(vec![s]);
        let (e, vcx, _l) = open_landing(cx, "select 1", 8, 0..8, 0..8);
        assert_eq!(type_text(&e, vcx, ";"), one(0..8), "its terminator");
        assert_eq!(type_text(&e, vcx, "s"), None, "the next statement");
        let (e, vcx, _l) = open_landing(cx, "select 1", 8, 0..8, 0..8);
        assert_eq!(
            type_text(&e, vcx, ";select 2"),
            None,
            "pasted with the next one"
        );
        e.update(vcx, |v, cx| v.select_range(3..3, cx));
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), one(0..8));
        let (e, vcx, _l) = open_landing(cx, "select 1", 8, 0..8, 0..8);
        assert_eq!(
            type_text(&e, vcx, " -"),
            one(0..10),
            "an operator continues it"
        );
        assert_eq!(type_text(&e, vcx, "-"), None, "a line comment");
        let (e, vcx, _l) = open_landing(cx, "select 1", 8, 0..8, 0..8);
        assert_eq!(type_text(&e, vcx, " -- c"), None, "a line comment, pasted");
        let (e, vcx, _l) = open_landing(cx, "select 1", 8, 0..8, 0..8);
        assert_eq!(type_text(&e, vcx, " 'a"), None, "a quote opened: uncertain");
        // Inside a quote that runs to the end of the text (an uncertain statement), what is
        // typed is in it; the closing quote makes it certain: the answer goes.
        let (e, vcx, _l) = open_landing_as(
            cx,
            "select 'a",
            9,
            0..9,
            0..9,
            ReachEnd::Open { quote: Some('\'') },
        );
        assert_eq!(type_text(&e, vcx, ";"), one(0..10), "a `;` inside it");
        assert_eq!(type_text(&e, vcx, " b"), one(0..12), "words inside it");
        assert_eq!(type_text(&e, vcx, "'"), None, "it closes");
        let (e, vcx, _l) = open_landing(cx, "select 1;", 3, 0..8, 0..9);
        e.update(vcx, |v, cx| v.select_range(8..8, cx));
        assert_eq!(type_text(&e, vcx, ";"), None, "a terminator inside");
    }

    // ## m4b-demofix-6 fix round 1 (I2)
    /// Typing at the end of the line comment a statement ends with keeps the band in every
    /// frame: the comment is the statement's (Run at that caret means it); a line break ends
    /// the comment, and the band, until the answer.
    #[gpui::test]
    fn typing_in_a_statement_s_trailing_line_comment_keeps_the_band(cx: &mut TestAppContext) {
        let (e, vcx, _l) =
            open_landing_as(cx, "select 1; -- c", 14, 0..8, 0..14, ReachEnd::LineComment);
        for ch in ["x", " ", "y"] {
            type_and_hold(&e, vcx, ch, &format!("{ch:?} in the comment"));
            assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![0..8]));
        }
        assert_eq!(type_text(&e, vcx, "\n"), None, "the next line");
    }

    // ## m4b-demofix-6 fix round 2 (R-DF-11)
    /// A service that answers the version just committed at once is asked in the commit: the
    /// keystroke's (and the caret move's) frame paints its answer, with no timer and nothing
    /// carried. When it has no answer after all, the timer and the carried band take over.
    #[gpui::test]
    fn a_service_that_answers_at_once_is_asked_in_the_commit(cx: &mut TestAppContext) {
        let (e, vcx, landing) = open_landing(cx, "select 1;\nselect 2;", 3, 0..8, 0..9);
        landing.now.set(true);
        landing.land(0..9, 0..10);
        let units = type_text(&e, vcx, "x");
        assert_eq!(
            units,
            Some(vec![0..9]),
            "the service's answer, in the commit"
        );
        let (pending, carried) = vcx.read(|cx| {
            let b = &e.read(cx).band;
            (b.is_pending(), b.carried)
        });
        assert!(!pending && !carried);
        assert_eq!(painted(&e, vcx), 1);
        // A caret move is asked at once too (the second statement, `select 2` at 11..19).
        landing.land(11..19, 11..20);
        e.update(vcx, |v, cx| v.select_range(19..19, cx));
        assert_eq!(band(&e, vcx).map(|p| p.units.to_vec()), Some(vec![11..19]));
        // No answer after all: the carried band and the timer.
        landing.set(None);
        let units = type_text(&e, vcx, "y");
        assert_eq!(units, Some(vec![11..20]), "carried");
        assert!(vcx.read(|cx| e.read(cx).band.is_pending()));
    }
}
