//! The language service seam (UI-EDIT-11, -21): what the editor asks of the SQL adapter, on the
//! UI thread. The service never lexes on the calling thread (R-M3-22) and never previews a
//! range execution would not run (R-M3-8).

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use hacivat_text::display::{Decoration, RangeSet};
use hacivat_text::{ChangeDesc, ChangeLog, FoldRange, Snapshot, TokenOracle};
use hacivat_ui_core::gpui_surface::App;
use smallvec::{SmallVec, smallvec};

use crate::config::{DocContext, DocId};
// ## m5-t01b-seams
use crate::completion::{CompletionReply, CompletionRequest};
use crate::diagnostics::{EditorDiagnostic, FixId};
use crate::hover::HoverReply;

// ## m5-t01b-seams
/// One asynchronous request to the service (completion, hover, format, a fix), to cancel it or
/// to drop a late reply. [`RequestId::NONE`] (0): nothing was asked, and nothing will reply.
/// A real service numbers the requests it accepts from 1 ([`RequestId::new`]), so a caller can
/// always tell a declined request from an accepted one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct RequestId(pub u64);

impl RequestId {
    /// No request: the service declined (the fail-closed defaults answer this).
    pub const NONE: RequestId = RequestId(0);

    // ## m5-t01b fix round 1 (M5)
    /// An accepted request's id, `n` ≥ 1 (0 is [`RequestId::NONE`]; checked in debug builds).
    pub fn new(n: u64) -> RequestId {
        debug_assert!(n != 0, "a real service numbers its requests from 1");
        RequestId(n)
    }
}

// ## m5-t01b-seams
/// What `editor.reformat` formats (Task 40).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FormatScope {
    /// The units (statements) these selections intersect.
    Selections(SmallVec<[Range<usize>; 1]>),
    /// The unit at this caret.
    Caret(usize),
    /// The whole document ("Reformat file").
    Document,
}

// ## m5-t01b-seams
/// Why a unit was left as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipKind {
    /// It does not parse.
    SyntaxError,
    /// The formatted text failed the safety verification (it would change what the unit
    /// does), so nothing in it changed.
    Verification,
    /// The service cannot format this yet.
    NotImplemented,
}

// ## m5-t01b-seams
/// A unit the formatter left verbatim: its index in the scope (from 1) and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SkippedUnit {
    pub index: u32,
    pub kind: SkipKind,
}

// ## m5-t01b-seams
/// A format answer: the edits (one undo group, bytes of `version`) and what was skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOutcome {
    pub version: u64,
    pub edits: Arc<[(Range<usize>, Arc<str>)]>,
    /// Units formatted (changed or already formatted).
    pub formatted: u32,
    pub skipped: SmallVec<[SkippedUnit; 1]>,
    // ## m5-t40-format (named item)
    /// Only keyword case was changed: `editor.keyword_case`, or a reformat on a dialect the
    /// formatter has no layout for (SQLite; NOTES surface 8's "Keyword case changed in N
    /// statements").
    pub keyword_case_only: bool,
    // ## m5-t40-fr2 (named item)
    /// Statements the scope selected (0: none, so nothing could be formatted there).
    pub selected: u32,
}

// ## m5-t01b-seams
/// Why a fix was not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// The text changed since the fix was computed.
    Stale,
    /// The fix could not be verified (it is never applied unverified).
    NotVerified,
    /// The service cannot apply fixes yet.
    NotImplemented,
}

// ## m5-t01b-seams
/// A fix answer: the edits to apply as one undo group, or why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixOutcome {
    Edits {
        version: u64,
        edits: Arc<[(Range<usize>, Arc<str>)]>,
    },
    Refused(Refusal),
}

// ## m5-t01b-seams
/// The reply to a format request (at most once, on the UI thread, from a later task).
pub type FormatReply = Box<dyn FnOnce(FormatOutcome, &mut App)>;
/// The reply to a fix request (at most once, on the UI thread, from a later task).
pub type FixReply = Box<dyn FnOnce(FixOutcome, &mut App)>;

// ## m5-t01b-seams (R-M5-42)
/// How much of the language the service runs for a document. One threshold (R-M5-42): the
/// editor's reduced tier (T1 "Reduced mode") reduces the language to the unit at the caret;
/// a document over the unit limit reduces only the analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Reduction {
    /// Nothing reduced (or the service says nothing).
    #[default]
    Full,
    /// The reduced tier: names for the unit at the caret only; soft wrap off.
    Reduced,
    /// The unit limit: analysis reduced, the tier unchanged ("Reduced analysis").
    ReducedAnalysis,
}

// ## m5-t01b-seams
/// How fresh the names the service knows are (the status bar's catalog segment).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CatalogFreshness {
    /// The service has no catalog for this document (no segment).
    #[default]
    None,
    Loading,
    /// Read this many seconds ago.
    Read {
        age_secs: u64,
    },
    Failed,
}

// ## m5-t01b-seams
/// What the status bar shows about the language service for a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct LanguageStatus {
    /// The service's mode as the Fluent ID of its label (for SQL, the resolve mode, D-055);
    /// `None`: no mode segment.
    pub mode: Option<&'static str>,
    pub reduction: Reduction,
    pub catalog: CatalogFreshness,
}

// ## m3c-t34-editor
/// A dialect's comment tokens (`editor.toggle_comment`): the line comment and the block
/// comment's opening and closing tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CommentTokens {
    /// The line comment (`None`: the dialect has none, and lines are wrapped in the block
    /// comment instead; ## m3c-t34-editor fix round 1, M12).
    pub line: Option<&'static str>,
    pub block: (&'static str, &'static str),
    /// The line comment needs white space (or the line's end) after it to be one: MySQL's
    /// `-- ` (`--1` is an expression there; fix round 1, M9).
    pub line_needs_space: bool,
}

impl CommentTokens {
    /// Standard SQL's, which every supported dialect reads: `--` and `/* */` (MySQL needs a
    /// space after `--`, and the command always writes one).
    pub const SQL: CommentTokens = CommentTokens {
        line: Some("--"),
        block: ("/*", "*/"),
        line_needs_space: false,
    };

    /// MySQL's and MariaDB's: `-- ` with its space (`#` also comments there, but `--` is what
    /// the command writes).
    pub const MYSQL: CommentTokens = CommentTokens {
        line_needs_space: true,
        ..CommentTokens::SQL
    };
}

/// Whether a statement's boundaries are certain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Confidence {
    Exact,
    Heuristic,
}

/// A statement as the editor draws it: smart and strict ranges (bytes), the header's offset
/// (the first non-comment token, where the gutter mark sits).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StatementSpan {
    pub smart: Range<usize>,
    pub strict: Range<usize>,
    pub header: usize,
    pub confidence: Confidence,
}

/// What the Run preview band shows (the verdict; the band's own state is `preview::BandState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewState {
    Units,
    AskPreselected,
    Nothing,
    /// A boundary is uncertain: Run would send nothing (R-M3-24).
    Uncertain,
    NoConnection,
}

/// The ranges Run would execute and the verdict.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExecPreview {
    pub ranges: SmallVec<[Range<usize>; 2]>,
    pub state: PreviewState,
    // ## m3a-t33-exec-ui (named exception, T28 ruling 2): the "N choices" hint.
    /// With `AskPreselected`, the candidates Run's chooser offers; 0 otherwise.
    pub choices: u32,
    // ## m3c-t34-editor (named exception; the T24/T29 carry, NOTES surface 9): "as one · 2
    // statements".
    /// Run sends the selection as one unit holding this many statements; 0 otherwise.
    pub as_one: u32,
    // ## m4b-demofix-6 (F13): where an answer at a caret holds, by the language's own caret
    // rule, so the band never leaves a caret Run would send the same units from.
    /// For an answer at one caret, the statement Run means at that caret
    /// ([`CaretReach`]); the band carries the answer to the other carets that mean it.
    /// `None`: the service does not say (a selection, nothing at the caret, a caret whose answer
    /// depends on more than its statement, such as a subquery oracle's; a language that does
    /// not name statements). The answer then holds where it was asked and, carried, inside its
    /// units' span (`preview` module docs).
    pub reach: Option<CaretReach>,
}

// ## m4b-demofix-6 fix round 1 (I1, I2)
/// The statement Run means at a caret (for SQL, `sql_split::exec_range::caret_statement`).
/// Run means it, so answers the same, at every caret its smart range holds, ends included
/// (but its start right after another statement's end: that one is meant), and at every
/// caret after its end with only spaces or tabs between and only white space after the caret
/// on its line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CaretReach {
    /// Its smart range: leading comments, terminator, a comment after it.
    pub smart: Range<usize>,
    /// What text typed right at its end is.
    pub end: ReachEnd,
    /// The client delimiter at its end (`None`: `;`).
    pub delimiter: Option<Arc<str>>,
    // ## m5-t46 (C-M5-2): token info for the band's string-prefix rule.
    /// Bytes inside `smart` holding a `'` or `"` that **closes** a quoted token (a string of
    /// any prefix, a quoted identifier), in text order; empty when the service does not say. A
    /// letter typed right before one of these is inside the token and cannot make a string's
    /// prefix, so the carried band keeps it; before any other quote it is dropped (`preview`
    /// module docs). The SQL service lists those within [`CLOSING_QUOTE_WINDOW`] bytes of the
    /// caret.
    pub closing_quotes: SmallVec<[usize; 4]>,
    // ## m5-t28 (R-M5-34; ADR 0007 `## m5-t28`)
    /// Where inside the statement the answer holds, when it depends on more than the statement
    /// (for SQL, the caret's innermost runnable subquery); `None`: everywhere the rest of the
    /// reach says.
    pub zone: Option<ReachZone>,
}

// ## m5-t28 (R-M5-34; ADR 0007 `## m5-t28`)
/// The part of a statement where an answer at a caret holds ([`CaretReach::zone`]): inside
/// `within` (`None`: the whole statement) and inside none of `except`, ends included. The band
/// carries the ranges through edits as it carries the units (text typed at their edges is
/// inside them), and drops the answer on any deletion (what the ranges enclose may change).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ReachZone {
    pub within: Option<Range<usize>>,
    pub except: SmallVec<[Range<usize>; 2]>,
    // ## m5-t28-fr1 (C1)
    /// The answer draws a part of the statement (for SQL, a subquery): any text but blanks
    /// typed in the statement drops it, since what it may change (a subquery made correlated,
    /// so Run sends the whole statement) is not read here.
    pub narrowed: bool,
}

// ## m5-t46 (C-M5-2)
/// How far from the caret a [`CaretReach`] lists closing quotes: typing happens at the caret,
/// and a statement of many strings (a large `INSERT … VALUES`) stays cheap to carry.
pub const CLOSING_QUOTE_WINDOW: usize = 4096;

// ## m4b-demofix-6 fix round 1 (I1, I2)
/// What text typed right at the end of a [`CaretReach`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReachEnd {
    /// Not in the statement (its terminator ends it; anything the service is unsure of).
    Closed,
    /// It continues the statement (no terminator yet): words typed there, up to a terminator
    /// or a line break. `quote`: the statement ends inside an unterminated quoted token
    /// opened by this character, running to the end of the text.
    Open { quote: Option<char> },
    /// It is in the line comment the statement ends with, up to a line break.
    LineComment,
}

/// Which Run (Run, Run 2, Run 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExecAction {
    Execute1,
    Execute2,
    Execute3,
}

/// Where Run was asked: carets or selections, bytes at `ExecRequest::snapshot.version`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExecAt {
    Carets(SmallVec<[usize; 1]>),
    Selections(SmallVec<[Range<usize>; 1]>),
}

/// A Run request (`EditorEvent::ExecuteRequested`): the document, the action, where, and the
/// exact snapshot it was asked on.
#[derive(Debug, Clone)]
pub struct ExecRequest {
    pub doc: DocId,
    pub action: ExecAction,
    pub at: ExecAt,
    pub snapshot: Snapshot,
}

/// Called when a fresh analysis lands, so the editor repaints.
pub type InvalidateFn = Rc<dyn Fn(&mut App)>;

/// A decoration source's ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub u16);

/// Decorations for a visible range, rebased to `snap.version` through `log`.
pub trait DecorationSource: 'static {
    fn id(&self) -> SourceId;
    fn priority(&self) -> i16;
    fn decorations(
        &self,
        snap: &Snapshot,
        log: &ChangeLog,
        range: Range<usize>,
    ) -> Arc<RangeSet<Decoration>>;
}

/// The SQL language service, as an `Rc<dyn LanguageService>` on the UI thread.
pub trait LanguageService: 'static {
    fn open(&self, doc: DocId, snap: &Snapshot, ctx: DocContext, cx: &mut App);
    fn set_context(&self, doc: DocId, ctx: DocContext, cx: &mut App);
    /// A committed change; never lexes on this thread (R-M3-22).
    fn change(&self, doc: DocId, snap: &Snapshot, changes: &ChangeDesc, cx: &mut App);
    fn close(&self, doc: DocId);
    /// Registers the repaint callback for a fresh analysis of `doc`.
    ///
    /// **Reentrancy (review round 2):** never call `notify` synchronously from `open`,
    /// `set_context` or `change`, nor from inside any other call of this trait. The editor calls
    /// them while it is itself being updated, and its `notify` updates the editor again
    /// (`preview::on_update`), which GPUI refuses. Call it from a later foreground task (the
    /// worker's result landing on the UI thread), as Task 24's design does.
    fn on_update(&self, doc: DocId, notify: InvalidateFn);
    fn statements(&self, doc: DocId, version: u64, range: Range<usize>) -> Arc<[StatementSpan]>;
    /// The preview only (never what runs); `None` when there is no analysis at `version`.
    fn exec_preview(
        &self,
        doc: DocId,
        version: u64,
        at: &ExecAt,
        action: ExecAction,
    ) -> Option<ExecPreview>;
    fn token_oracle(&self, doc: DocId) -> Rc<dyn TokenOracle>;
    fn decoration_sources(&self, doc: DocId) -> SmallVec<[Rc<dyn DecorationSource>; 2]>;
    // ## m3b-t01b-seams
    /// The ranges of `doc` that can fold at `version` (Task 32; the app's adapter fills it).
    /// Default: none, so nothing folds.
    fn folding_ranges(&self, _doc: DocId, _version: u64) -> Arc<[FoldRange]> {
        Arc::from([])
    }
    // ## m3c-t34-editor
    /// The dialect's comment tokens (Task 34's toggle comment). Default: [`CommentTokens::SQL`].
    fn comment_tokens(&self, _doc: DocId) -> CommentTokens {
        CommentTokens::SQL
    }
    // ## m4b-demofix-3 fix round 1 (I2, named exception)
    /// A number that changes whenever what Run would execute in `doc` may change without a
    /// text change (a new SQL context or dialect, the remembered chooser kind, the run policy).
    /// The Run preview drops an answer asked under another epoch, so a band carried through
    /// edits never stands for the old context (`preview::on_update`). Default: never changes.
    fn preview_epoch(&self, _doc: DocId) -> u64 {
        0
    }
    // ## m4b-demofix-6 fix round 2 (R-DF-11, named exception)
    /// The service can answer `exec_preview` for `doc`'s current version at once, on the UI
    /// thread (for SQL: a document under its same-frame cap, not demoted by its time budget;
    /// `hacivat_sql_editor::FAST_PREVIEW_CAP`). After a text change or a caret move the band
    /// then asks in the commit itself instead of after its 50 ms timer, so that frame paints
    /// the truth (`preview::on_update`); when the answer is `None` after all, the timer and the
    /// carried band take over. Default: no.
    fn preview_now(&self, _doc: DocId) -> bool {
        false
    }

    // ## m5-t24 (named exception: the L2 repaint, ADR 0007 `## m5-t24`)
    /// Registers the repaint callback for a fresh syntax of `doc` (L2 highlighting, parser
    /// folds): the editor repaints and asks the foldable ranges again, and **does not ask the
    /// Run preview** (the band truth rule, R-DF-11: a tree never moves the band). The same
    /// reentrancy rule as [`Self::on_update`]. Default: never called.
    fn on_repaint(&self, doc: DocId, repaint: InvalidateFn) {
        let _ = (doc, repaint);
    }

    // ## m5-t01b-seams
    // M5's language features (UI-EDIT-15, -16, -18; SQL-FMT in the editor). Every default fails
    // closed (F31): a request is declined with `RequestId::NONE` and its reply is dropped, never
    // called; there are no diagnostics; the status says nothing. A service replies at most once,
    // on the UI thread, from a later foreground task, never from inside a call of this trait
    // (the `on_update` reentrancy rule above), and none of these is called from `change`.

    /// Asks for completions at `req.offset`. Default: declined, `reply` never called.
    fn request_completion(
        &self,
        req: CompletionRequest,
        reply: CompletionReply,
        cx: &mut App,
    ) -> RequestId {
        let _ = (req, cx);
        drop(reply);
        RequestId::NONE
    }

    /// Cancels request `id` of `doc`: its reply is never called. Default: nothing to cancel.
    fn cancel(&self, doc: DocId, id: RequestId) {
        let _ = (doc, id);
    }

    // ## m5-t07-completion (named items)
    /// How completion activates while typing in `doc` (UI-EDIT-16 step 2): the language's
    /// trigger characters, the words a space after which opens the list, the characters that
    /// open a quoted name. Default: none (a typed word character still arms the timer; the
    /// request is then the service's to decline).
    fn completion_triggers(&self, doc: DocId) -> crate::completion::CompletionTriggers {
        let _ = doc;
        crate::completion::CompletionTriggers::default()
    }

    /// Whether typing at `offset`, inside a string or a comment, may open the list (an enum
    /// literal the service completes). Default: no (UI-EDIT-16 step 2).
    fn completes_in_literal(&self, doc: DocId, offset: usize) -> bool {
        let _ = (doc, offset);
        false
    }

    // ## m5-t38-completion (named item)
    /// `item` of `doc` was accepted (written into the text): the service may count its use
    /// (R-M5-15). Called after the edit, on the UI thread, never from inside another call of
    /// this trait. Default: nothing.
    fn completion_accepted(&self, doc: DocId, item: &crate::completion::PopupItem) {
        let _ = (doc, item);
    }

    /// Asks what the text at `offset` is (the hover card, `editor.show_info`). Default:
    /// declined, `reply` never called.
    fn hover(
        &self,
        doc: DocId,
        version: u64,
        offset: usize,
        reply: HoverReply,
        cx: &mut App,
    ) -> RequestId {
        let _ = (doc, version, offset, cx);
        drop(reply);
        RequestId::NONE
    }

    /// The latest diagnostics pushed for `doc` that intersect `range`, as of `version` or
    /// mapped to it (`on_update` notifies when they change). Default: none.
    fn diagnostics(
        &self,
        doc: DocId,
        version: u64,
        range: Range<usize>,
    ) -> Arc<[EditorDiagnostic]> {
        let _ = (doc, version, range);
        Arc::from([])
    }

    /// Formats `scope` of `doc` at `version`. Default: declined, `reply` never called (nothing
    /// is formatted).
    fn format(
        &self,
        doc: DocId,
        version: u64,
        scope: FormatScope,
        reply: FormatReply,
        cx: &mut App,
    ) -> RequestId {
        let _ = (doc, version, scope, cx);
        drop(reply);
        RequestId::NONE
    }

    // ## m5-t40-format (named item)
    /// Re-cases the keywords of `scope` of `doc` at `version` (`editor.keyword_case`, FMT-03:
    /// keyword case only, on every dialect). Default: declined, `reply` never called.
    fn keyword_case(
        &self,
        doc: DocId,
        version: u64,
        scope: FormatScope,
        reply: FormatReply,
        cx: &mut App,
    ) -> RequestId {
        let _ = (doc, version, scope, cx);
        drop(reply);
        RequestId::NONE
    }

    /// Computes and verifies fix `fix` of `doc` at `version`. Default: declined, `reply` never
    /// called (a fix is never applied unverified).
    fn apply_fix(
        &self,
        doc: DocId,
        version: u64,
        fix: FixId,
        reply: FixReply,
        cx: &mut App,
    ) -> RequestId {
        let _ = (doc, version, fix, cx);
        drop(reply);
        RequestId::NONE
    }

    /// The status bar's language segments for `doc`. Default: nothing to show.
    fn status(&self, doc: DocId) -> LanguageStatus {
        let _ = doc;
        LanguageStatus::default()
    }
}

/// A token oracle that knows no words (the class fallback applies).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoTokens;

impl TokenOracle for NoTokens {
    fn words_on_line(&self, line: Range<usize>) -> Option<SmallVec<[Range<usize>; 16]>> {
        let _ = line;
        None
    }
}

/// The service that knows nothing (fail closed, F31): no statements, no decorations, no
/// words, and a preview that is always `Uncertain` with no range, so nothing reads as runnable.
#[derive(Debug, Clone, Copy, Default)]
pub struct FailClosedService;

impl LanguageService for FailClosedService {
    fn open(&self, doc: DocId, snap: &Snapshot, ctx: DocContext, cx: &mut App) {
        let _ = (doc, snap, ctx, cx);
    }

    fn set_context(&self, doc: DocId, ctx: DocContext, cx: &mut App) {
        let _ = (doc, ctx, cx);
    }

    fn change(&self, doc: DocId, snap: &Snapshot, changes: &ChangeDesc, cx: &mut App) {
        let _ = (doc, snap, changes, cx);
    }

    fn close(&self, doc: DocId) {
        let _ = doc;
    }

    fn on_update(&self, doc: DocId, notify: InvalidateFn) {
        let _ = (doc, notify);
    }

    fn statements(&self, doc: DocId, version: u64, range: Range<usize>) -> Arc<[StatementSpan]> {
        let _ = (doc, version, range);
        Arc::from(Vec::new())
    }

    fn exec_preview(
        &self,
        doc: DocId,
        version: u64,
        at: &ExecAt,
        action: ExecAction,
    ) -> Option<ExecPreview> {
        let _ = (doc, version, at, action);
        Some(ExecPreview {
            ranges: smallvec![],
            state: PreviewState::Uncertain,
            choices: 0,
            as_one: 0,
            reach: None,
        })
    }

    fn token_oracle(&self, doc: DocId) -> Rc<dyn TokenOracle> {
        let _ = doc;
        Rc::new(NoTokens)
    }

    fn decoration_sources(&self, doc: DocId) -> SmallVec<[Rc<dyn DecorationSource>; 2]> {
        let _ = doc;
        SmallVec::new()
    }
}
