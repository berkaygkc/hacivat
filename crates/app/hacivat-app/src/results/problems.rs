// ## m5-t01b-seams (R-M5-23, R-M5-38)
//! The Problems tab of a console's results tile, beside Output (`ActiveResult::Problems`):
//! every error and warning the language service found in the console's SQL, one list that keeps
//! its focused row still while diagnostics stream in (Task 39).
//!
//! Task 1b's stub: the tab is never shown (`ConsoleResults::set_active` refuses it, the strip
//! draws nothing for it), and its commands are registered disabled, so their keys pass through
//! and the palette does not list them. `console.toggle_resolve_mode` is registered here too
//! (Task 41 gives it its status segment and its body).

use std::rc::Rc;

use hacivat_l10n::ids;
use hacivat_ui::actions::{ActionDef, ActionRegistry};
use hacivat_ui_core::gpui_surface::App;

/// The key context of the Problems list while it has the focus (Task 39).
pub const PROBLEMS_CONTEXT: &str = "Problems";

/// Shows the focused console's Problems tab and focuses its list (⇧⌘M / Ctrl+Shift+M).
pub const SHOW_PROBLEMS: &str = "console.show_problems";
/// Switches the focused document between the Playground and Script resolve modes (D-055;
/// palette and the status segment).
pub const TOGGLE_RESOLVE_MODE: &str = "console.toggle_resolve_mode";

/// The M5 console commands that are still stubs (registered disabled). A task that fills one
/// removes it here (and lowers the count in `tests/seams_m5.rs`, a named exception).
// ## m5-t41: `console.toggle_resolve_mode` is filled (`console::status`).
pub const STUB_COMMANDS: [&str; 1] = [SHOW_PROBLEMS];

/// A stub command is never enabled.
fn not_yet(_: &App) -> bool {
    false
}

/// Registers the M5 console commands (one line in `results::install`).
pub(crate) fn register(cx: &mut App) {
    let reg = cx.default_global::<ActionRegistry>();
    for (id, title_id) in [
        (SHOW_PROBLEMS, ids::hv::CMD_CONSOLE_SHOW_PROBLEMS.id),
        (
            TOGGLE_RESOLVE_MODE,
            ids::hv::CMD_CONSOLE_TOGGLE_RESOLVE_MODE.id,
        ),
    ] {
        // A duplicate keeps the first definition (the filling task registers first).
        let _ = reg.register(ActionDef {
            id,
            title_id,
            context: "Workspace",
            run: Rc::new(|_, _| {}),
            enabled: not_yet,
        });
    }
}
