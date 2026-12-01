// ## m5-t01b-seams
//! The hover card (UI-EDIT-18, R-M5-14): what the service says about the text under the pointer
//! or the caret (`editor.show_info`). Generic: a title, rows of label and code spans, a source
//! line, at most three lines of verbatim user or server text and, per the controller's ruling
//! on the approved mocks, **at most one action per part** (two parts per card at most, the
//! card's height capped).
//!
//! Task 1b: types only. Task 8 owns the card (its side chosen once at open, `.occlude()`, the
//! focus step into its action and back); Task 39 wires the real service.

use std::ops::Range;

use hacivat_ui_core::gpui_surface::{App, SharedString};
use smallvec::SmallVec;

use crate::diagnostics::{FixId, Severity};

/// The reply to a hover request: called at most once, on the UI thread, from a later
/// foreground task (never from inside a `LanguageService` call). `None`: nothing to show.
pub type HoverReply = Box<dyn FnOnce(Option<HoverContent>, &mut App)>;

/// One row of a hover part: a label and its value (`code`: drawn in the code face).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverRow {
    pub label: SharedString,
    pub value: SharedString,
    pub code: bool,
}

/// What a part's one action does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoverTarget {
    /// Apply this fix (`LanguageService::apply_fix`).
    Fix(FixId),
    /// A service action the host runs (reveal an object in the explorer); opaque to the editor.
    Service(u64),
}

/// A part's one action button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverAction {
    pub label: SharedString,
    pub target: HoverTarget,
}

/// One part of the card: a diagnostic, or what a name is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverPart {
    /// A diagnostic's severity (its glyph and hue); `None` for a symbol part.
    pub severity: Option<Severity>,
    pub title: SharedString,
    pub rows: Vec<HoverRow>,
    /// Where the facts come from ("from PostgreSQL's own parser"), rendered.
    pub source: Option<SharedString>,
    /// User or server text shown as it came, at most three lines.
    pub verbatim: Option<SharedString>,
    pub action: Option<HoverAction>,
}

/// The hover card's content for `range` (bytes of the asked version).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverContent {
    pub range: Range<usize>,
    /// At most two parts.
    pub parts: SmallVec<[HoverPart; 2]>,
}
