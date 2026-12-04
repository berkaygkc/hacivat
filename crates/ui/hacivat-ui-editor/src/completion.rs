// ## m5-t01b-seams
//! Completion (UI-EDIT-16): what the editor asks the language service for and the generic popup
//! items it answers with. The types name no language concept (ADR 0001 §4): a SQL table is an
//! [`ItemKind::Record`], a column an [`ItemKind::Field`]; the service maps its own kinds.
//!
//! Task 1b: types only. Task 7 owns the popup's state machine (`Idle → Armed → Requested → Open`),
//! its filtering and its key contexts ([`crate::COMPLETION_OPEN_CONTEXT`],
//! [`crate::COMPLETION_SELECTED_CONTEXT`]); Task 38 wires the real service.
//!
//! ## m5-t07-completion
//! Task 7: [`state`] (the lifecycle: activation, requests, stale replies, refiltering, accept,
//! dismissal, the key contexts), [`matcher`] (the tiered local matcher with the tolerant tier)
//! and [`popup`] (the editor-owned overlay: placement chosen once at open, the `uniform_list`,
//! the detail pane, the footer, the listbox's accessibility). ADR 0007 `## m5-t07`.

pub mod matcher;
pub(crate) mod popup;
pub(crate) mod state;

use std::ops::Range;
use std::sync::Arc;

use hacivat_ui_core::gpui_surface::{App, SharedString, Window};

use crate::config::DocId;

pub use matcher::{MAX_ITEMS, tolerant_fold};
pub use popup::{ListBoxNodes, OptionNode, option_nodes};
pub(crate) use state::CompletionState;

// ## m5-t07-completion
/// How a language activates completion while the user types (UI-EDIT-16 step 2), from
/// [`crate::LanguageService::completion_triggers`]. Typing a word character (`XID_Continue`)
/// always arms the 100 ms timer; these add the language's own rules. The default has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompletionTriggers {
    /// Characters that ask at once when typed after a word or a closing quote (`.` for SQL).
    pub chars: &'static [char],
    /// Words after which a typed space arms the timer (`FROM`, `JOIN`, …; matched with ASCII
    /// case folding), when `CompletionConfig::after_words` is on.
    pub after_words: &'static [&'static str],
    /// Characters that open a quoted name and so start a word (`"`, `` ` ``, `[`).
    pub word_openers: &'static [char],
}

/// The completion settings the host maps into the editor (`[completion]`, Task 42).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompletionConfig {
    /// `completion.auto_popup`: typing a word character opens the list after 100 ms.
    pub auto_popup: bool,
    /// `completion.after_relation_keyword`: a space after one of the service's
    /// [`CompletionTriggers::after_words`] opens it (D-071).
    pub after_words: bool,
}

impl Default for CompletionConfig {
    fn default() -> Self {
        CompletionConfig {
            auto_popup: true,
            after_words: true,
        }
    }
}

/// The lowest y (window coordinates) the popup may reach: the host's status bar top
/// ([`crate::EditorView::set_popup_bottom`]). Without one, the window's bottom.
pub type PopupBottom = std::rc::Rc<dyn Fn(&Window) -> hacivat_ui_core::gpui_surface::Pixels>;

/// How well the typed prefix matches an item, best first (UI-EDIT-16 step 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MatchTier {
    /// The whole key.
    Exact,
    /// The key starts with the prefix.
    Prefix,
    /// The prefix is made of word starts (`us` in `user_settings`).
    WordPrefix,
    /// The key contains the prefix.
    Substring,
    /// The prefix's characters appear in order.
    Fuzzy,
    /// Only with `ı İ I i` as one letter and the diacritics ignored ("Similar spellings").
    Tolerant,
}

/// Which side of the caret's line the popup hangs on; decided once when it opens (R-DF-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopupSide {
    Below,
    Above,
}

/// One row of the open popup, as drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupRow {
    pub label: SharedString,
    pub kind: ItemKind,
    pub tier: MatchTier,
    /// The label's matched bytes (underlined in blue).
    pub ranges: Vec<Range<usize>>,
    pub detail: Option<SharedString>,
}

/// What the open popup shows ([`crate::EditorView::completion_popup`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupView {
    /// The matching items, best first.
    pub rows: Vec<PopupRow>,
    /// The selected row (`None`: Enter and Tab keep their editor meaning).
    pub selected: Option<usize>,
    /// `None` until the first (measuring) frame placed it.
    pub side: Option<PopupSide>,
    /// The detail pane is on screen (after the first 75 ms rest; then it stays while open).
    pub pane: bool,
    /// The row (match index) whose detail the pane shows: the selected one, while the pane is
    /// on screen.
    pub detail: Option<usize>,
    /// The last polite announcement ("n suggestions, x selected").
    pub announcement: SharedString,
    // ## m5-t38-completion (named item)
    /// The one row shown instead of items ("Loading suggestions…", "No suggestions", …):
    /// `rows` is then empty.
    pub notice: Option<CompletionNotice>,
}

/// What asked for completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionTrigger {
    /// The user asked (`editor.complete`).
    Invoked,
    /// The user typed this word character.
    Typed(char),
    /// The user typed a character the service names as a trigger (`.` for SQL).
    TriggerChar(char),
}

/// A completion request: at byte `offset` of `doc` at text `version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompletionRequest {
    pub doc: DocId,
    pub version: u64,
    pub offset: usize,
    pub trigger: CompletionTrigger,
}

/// The reply to a completion request. The service calls it at most once, on the UI thread, from
/// a later foreground task: never from inside a call of `LanguageService` (the `on_update`
/// reentrancy rule).
pub type CompletionReply = Box<dyn FnOnce(CompletionResponse, &mut App)>;

/// How long an answer holds while the user keeps typing (UI-EDIT-16 step 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ValidFor {
    /// Only at the version it was asked for: a later keystroke asks again in the background
    /// (## m5-t07 fix round 1, m-4: the popup shows the cached items refiltered meanwhile, and
    /// a stale reply is not applied).
    #[default]
    Version,
    /// Also while the text only grows the word at `replace` with word characters: the popup
    /// refilters locally instead of asking again.
    WordExtension,
}

/// The completion answer for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionResponse {
    /// The text version it was computed for.
    pub version: u64,
    pub items: Arc<[PopupItem]>,
    /// The bytes an accepted item replaces (Enter); Tab replaces the whole word around it.
    pub replace: Range<usize>,
    pub valid_for: ValidFor,
    /// More items exist than were sent: typing asks again instead of only refiltering.
    pub is_incomplete: bool,
    // ## m5-t38-completion (named item)
    /// Why an answer holds no item (`None`: nothing to say; an empty explicit answer then shows
    /// "No suggestions"). Ignored when it holds items.
    pub notice: Option<CompletionNotice>,
}

// ## m5-t38-completion (named items)
/// What the popup says instead of items (UI-EDIT-16 steps 3–4). An automatic request shows
/// none of them (the list stays closed); an explicit one (`editor.complete`) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompletionNotice {
    /// The answer is still coming (200 ms after an explicit invoke), or the names the position
    /// needs are still loading (an incomplete, empty answer): "Loading suggestions…". The
    /// editor asks again while it shows.
    Loading,
    /// The position has names, none of them here: "No suggestions" (shown 1.5 s).
    Empty,
    /// The position takes names no list holds (a role, an index) or a statement the language
    /// does not read: "No suggestions available here" (shown 1.5 s).
    NotHere,
    /// The service gave up: "No suggestions (timed out)" (shown 1.5 s).
    TimedOut,
}

impl CompletionNotice {
    /// The Fluent id of its row.
    pub fn message_id(self) -> &'static str {
        match self {
            CompletionNotice::Loading => "hv-compl-loading",
            CompletionNotice::Empty => "hv-compl-none",
            CompletionNotice::NotHere => "hv-compl-none-here",
            CompletionNotice::TimedOut => "hv-compl-none-timed-out",
        }
    }
}

// ## m5-t38-completion (named items)
pub use hacivat_ui::l10n::UiArg;

/// The UI message `id` with `args` from the installed text provider (the app's Fluent runtime;
/// `id` itself without one): a language service renders its items' details with it.
pub fn ui_text(cx: &App, id: &'static str, args: &[(&'static str, UiArg)]) -> SharedString {
    crate::commands::message(cx, id, args)
}

/// What an item stands for, for its glyph and its accessible name (no language concept).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Keyword,
    /// A container of names (a SQL schema or database).
    Namespace,
    /// A named collection of fields (a SQL table or view).
    Record,
    /// A member of a record (a SQL column).
    Field,
    Function,
    /// A local name (a SQL alias or CTE).
    Variable,
    /// A template that expands (a JOIN condition).
    Snippet,
    Text,
}

/// What accepting an item writes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemEdit {
    /// The text that replaces the response's `replace` range.
    pub text: SharedString,
    /// Where the caret lands, as a byte offset into `text` (`None`: after it).
    pub caret: Option<usize>,
    /// Other edits made with it, in the same undo group (bytes of the asked version).
    pub additional: Arc<[(Range<usize>, SharedString)]>,
}

/// One row of the completion popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupItem {
    pub label: SharedString,
    pub kind: ItemKind,
    /// The detail pane's line (a type, a source), already rendered by the service.
    pub detail: Option<SharedString>,
    pub insert: ItemEdit,
    /// The service's rank: higher first among equal match tiers.
    pub sort_score: i32,
    /// The popup selects this item when it opens (otherwise nothing is selected, and Enter
    /// keeps its editor meaning, UI-EDIT-16 step 4).
    pub preselect: bool,
    /// The text the typed prefix is matched against.
    pub filter_key: SharedString,
    /// The lower, tolerant tier's key (case and diacritics folded by the service).
    pub tolerant_key: SharedString,
}
