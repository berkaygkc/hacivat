//! The SQL console's editor element (UI-EDIT-01 view, -07 paint, -08 scroll, -09 layout cache,
//! -11 decorations, -12 IME, -14 clipboard, -19 marks, -21 preview, -23 tiers, -24 a11y).
//! Database-agnostic: SQL arrives through a [`LanguageService`] (the app's
//! `hacivat-sql-editor`). Reaches GPUI only through `hacivat_ui_core::gpui_surface`.
//!
//! Types and seams complete since M3a Task 1b (P11). `EditorView` holds one state struct per
//! module (`marks::MarkStore`, `preview::BandState`, `a11y::A11yState`,
//! `large_file::TierState`, `clipboard::PasteState`); its public methods delegate to the
//! module functions in one line. Task 19 owns the view, the element and every call site (all
//! wired since Task 1b's fix round 1); Tasks 25, 27, 28 and 29 own only their modules' bodies.
//! Since Task 19 the element paints the text (a content-keyed shape cache, long-line windows,
//! row-anchored scrolling, mouse selection, the caret blink); the input handler inserts plain
//! text through the model; [`FailClosedService`] never previews a range.

pub mod a11y;
pub mod clipboard;
pub mod commands;
// ## m5-t01b-seams: completion (Task 7), diagnostics and hover (Task 8), replace (Task 12a),
// soft wrap (Task 12b); types only until their tasks.
pub mod completion;
mod config;
mod decor;
pub mod diagnostics;
pub mod element;
pub mod hover;
// ## m5-t12a: public for its test seam (`replace::seam`, `test-support`).
pub mod replace;
mod wrap;
// ## m3b-t01b-seams: find (Task 33) and folding (Task 32).
pub mod find;
pub mod fold_gutter;
pub mod gutter;
mod ime;
pub mod large_file;
mod layout_cache;
// ## m4b-t17-secrets-ui (named item): the host's line marks.
mod line_marks;
pub mod marks;
mod mouse;
mod paint;
pub mod preview;
mod probe;
// ## m4b-t01b-seams: reload from disk and the T2 preview (stubs until Task 11).
mod reload;
mod scroll;
pub mod scrollbar;
mod service;
mod theme;
mod view;
// ## m3a-t01b-seams (round 2): tests of crate-private seams.
#[cfg(test)]
mod seam_tests;

pub use commands::{CommandState, EditorCommand, commands};
pub use config::{CaretBlink, DocContext, DocId, EDITOR_CONTEXT, EditorConfig, Tier, TierLimits};
pub use decor::{HighlightClass, STYLES as HIGHLIGHT_STYLES};
// ## m5-t24-fr1
pub use decor::ERROR_UNDERLINE;
pub use element::{FrameLayout, VisibleRows};
pub use gutter::GutterCtx;
// ## m3a-t19-editor-view
pub use layout_cache::LayoutStats;
pub use marks::{ExecMarkState, MarkKey, RowsOutcome};
pub use preview::BandState;
pub use probe::FrameProbe;
pub use scrollbar::ScrollbarCtx;
pub use service::{
    CaretReach, CommentTokens, Confidence, DecorationSource, ExecAction, ExecAt, ExecPreview,
    ExecRequest, FailClosedService, InvalidateFn, LanguageService, NoTokens, PreviewState,
    ReachEnd, ReachZone, SourceId, StatementSpan,
};
// ## m5-t46 (C-M5-2): how far from the caret a reach lists closing quotes.
pub use service::CLOSING_QUOTE_WINDOW;
pub use view::{EditorEvent, EditorStatus, EditorView, FocusedEditor};
// ## m4b-t21-shots fix round 1 (m6): a host names the banner hook's type.
pub use view::HostBanner;
// ## m3b-t01b-seams
pub use find::{FindMatcher, FindStatus};
// ## m3c-t34-editor
pub use mouse::DRAG_AUTOSCROLL_TICK;
// ## m4b-t01b-seams
pub use reload::{PreviewSpec, ReloadRefused};
// ## m4b-t11-editor
pub use clipboard::{PasteAnswer, PastedDocument};
pub use reload::{DiskEdit, disk_edit};
pub use view::UiWork;
// ## m4b-t17-secrets-ui
pub use line_marks::LineMark;
// ## m5-t01b-seams
pub use completion::{
    CompletionReply, CompletionRequest, CompletionResponse, CompletionTrigger, ItemEdit, ItemKind,
    PopupItem, ValidFor,
};
// ## m5-t07-completion
pub use completion::{
    CompletionConfig, CompletionTriggers, MatchTier, PopupBottom, PopupRow, PopupSide, PopupView,
};
// ## m5-t38-completion
pub use completion::CompletionNotice;
pub use config::{COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT};
pub use diagnostics::{DiagSource, EditorDiagnostic, FixId, Severity};
pub use hover::{HoverAction, HoverContent, HoverPart, HoverReply, HoverRow, HoverTarget};
// ## m5-t08-diagnostics
pub use diagnostics::{
    DiagId, DiagnosticsField, DiagnosticsPush, DiagnosticsSummary, MAX_DRAWN, MAX_RUNS_PER_LINE,
    TrackMark,
};
pub use hover::HoverCardView;
// ## m5-t12a
pub use replace::{ReplaceNote, ReplaceRefused, ReplaceStatus, Replacer};
// ## m5-t12b
#[cfg(feature = "test-support")]
pub use layout_cache::take_painted_numbers;
pub use service::{
    CatalogFreshness, FixOutcome, FixReply, FormatOutcome, FormatReply, FormatScope,
    LanguageStatus, Reduction, Refusal, RequestId, SkipKind, SkippedUnit,
};
pub use wrap::SoftWrap;
