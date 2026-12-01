// ## m5-t01b-seams
//! Completion (UI-EDIT-16): what the editor asks the language service for and the generic popup
//! items it answers with. The types name no language concept (ADR 0001 §4): a SQL table is an
//! [`ItemKind::Record`], a column an [`ItemKind::Field`]; the service maps its own kinds.
//!
//! Task 1b: types only. Task 7 owns the popup's state machine (`Idle → Armed → Requested → Open`),
//! its filtering and its key contexts ([`crate::COMPLETION_OPEN_CONTEXT`],
//! [`crate::COMPLETION_SELECTED_CONTEXT`]); Task 38 wires the real service.

use std::ops::Range;
use std::sync::Arc;

use hacivat_ui_core::gpui_surface::{App, SharedString};

use crate::config::DocId;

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
    /// Only at the version it was asked for.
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
