// ## m5-t01b-seams
//! The format toast (Task 40): "Formatted N statements · M skipped", the statement left as it
//! was when verification refused it, and the key that undoes the format (the mocks' surface 7).
//!
//! Task 1b's stub renders nothing: no format runs before Task 40, so there is nothing to say
//! and the M3/M4 shots hold.

use hacivat_ui_core::gpui_surface::SharedString;
use hacivat_ui_editor::FormatOutcome;

/// The toast's text for a format answer. `None`: no toast (always, until Task 40).
pub fn toast_text(outcome: &FormatOutcome) -> Option<SharedString> {
    let _ = outcome;
    None
}
