//! The keyboard's way between a console's editor and its results (PO demo F33, ruling
//! R-DF-14). Tab in the editor indents, so without these nothing but the pointer reached the
//! Output log, its Roll back (F29) or a result grid.
//!
//! - **Commands** (context `Workspace`, so a script tab's console has them too):
//!   `console.focus_results`, `console.focus_editor`, and `console.toggle_results_focus`, bound
//!   to ⌘J (macOS) / Ctrl+J (Windows, Linux): VS Code's "toggle the panel". ⌥⌘↑/↓ stay add
//!   caret above/below. Palette rows; the Window menu lists them with the chord.
//! - **Which console:** the focused pane's active console, the one the results tile shows
//!   (R-M3-41; demofix-9/11's pane focus rules).
//! - **Where the focus lands:** the active results tab's own target. Output: the log, with its
//!   newest line selected when no line is (so the next Tab reaches that line's Roll back); a
//!   result: the view shown (the grid with its current cell, the Transposed grid, the text).
//!   A console that has not run shows no results, so `console.focus_results` is off then.
//! - **Back:** the toggle, `console.focus_editor`, or Esc in the results area when nothing
//!   inside takes it (a find field, the go-to popover, the value viewer and a menu keep their
//!   Esc; a grid's Esc first collapses a selection of several cells). The editor's caret and
//!   selection are untouched.

// ## m4b-demofix-14 (F33, R-DF-14)

use std::rc::Rc;

use hacivat_l10n::ids;
use hacivat_ui::actions::{ActionDef, ActionRegistry};
use hacivat_ui_core::gpui_surface::{App, Entity, Focusable as _, Window};

use crate::console::{ConsoleId, Consoles};
use crate::results::view::{Landing, ResultsHost, console_in, hosts};
use crate::shell::Workspace;
use crate::shell::workspace::ActiveTab;

/// Moves the keyboard to the focused console's results.
pub const FOCUS_RESULTS: &str = "console.focus_results";
/// Moves the keyboard to the focused console's editor.
pub const FOCUS_EDITOR: &str = "console.focus_editor";
/// Results when the editor (or anything outside the results) has the keyboard, else the editor.
pub const TOGGLE_RESULTS_FOCUS: &str = "console.toggle_results_focus";

/// Registers the three commands.
pub(crate) fn register(cx: &mut App) {
    let reg = cx.default_global::<ActionRegistry>();
    let _ = reg.register(ActionDef {
        id: FOCUS_RESULTS,
        title_id: ids::hv::CMD_CONSOLE_FOCUS_RESULTS.id,
        context: "Workspace",
        run: Rc::new(|window, cx| {
            focus_results(window, cx);
        }),
        enabled: can_focus_results,
    });
    let _ = reg.register(ActionDef {
        id: FOCUS_EDITOR,
        title_id: ids::hv::CMD_CONSOLE_FOCUS_EDITOR.id,
        context: "Workspace",
        run: Rc::new(|window, cx| {
            focus_editor(window, cx);
        }),
        enabled: can_focus_editor,
    });
    let _ = reg.register(ActionDef {
        id: TOGGLE_RESULTS_FOCUS,
        title_id: ids::hv::CMD_CONSOLE_TOGGLE_RESULTS_FOCUS.id,
        context: "Workspace",
        run: Rc::new(toggle),
        enabled: |cx| can_focus_results(cx) || can_focus_editor(cx),
    });
}

/// The results tile showing `console` (the tile of its window).
fn host_showing(console: ConsoleId, cx: &App) -> Option<Entity<ResultsHost>> {
    hosts(cx)
        .into_iter()
        .find(|h| h.read(cx).shown() == Some(console))
}

/// The console of the focused pane's active tab, in `window`.
fn console_of(window: &Window, cx: &App) -> Option<ConsoleId> {
    let ws = window.root::<Workspace>().flatten()?;
    Consoles::by_tab(cx, ws.read(cx).active_tab()?)
}

/// Whether the results of the shown console can take the keyboard: it has run.
fn can_focus_results(cx: &App) -> bool {
    let Some(tab) = cx.try_global::<ActiveTab>().and_then(|a| a.0) else {
        return false;
    };
    Consoles::by_tab(cx, tab)
        .and_then(|console| Some((console, host_showing(console, cx)?)))
        .is_some_and(|(console, host)| host.read(cx).landing(console, cx).is_some())
}

/// Whether the focused pane's active tab is a console with an editor.
fn can_focus_editor(cx: &App) -> bool {
    cx.try_global::<ActiveTab>()
        .and_then(|a| a.0)
        .and_then(|tab| Consoles::by_tab(cx, tab))
        .and_then(|console| Consoles::get(cx, console)?.editor.clone())
        .is_some()
}

/// Whether the keyboard is in the results area of the console `window` shows.
pub fn results_focused(window: &Window, cx: &App) -> bool {
    console_in(window, cx)
        .and_then(|(console, _)| host_showing(console, cx))
        .is_some_and(|h| h.read(cx).contains_focus(window, cx))
}

/// Moves the keyboard to the results of the console `window` shows: the active tab's own
/// target (module docs). Returns whether it moved.
pub fn focus_results(window: &mut Window, cx: &mut App) -> bool {
    let Some((console, _)) = console_in(window, cx) else {
        return false;
    };
    let Some(landing) = host_showing(console, cx).and_then(|h| h.read(cx).landing(console, cx))
    else {
        return false;
    };
    match landing {
        Landing::Log { focus, list } => {
            // The newest line, when none is selected: the next Tab reaches its Roll back.
            list.update(cx, |l, cx| {
                if l.rows().selected().is_none()
                    && let Some(row) = l.rows_mut(cx).step(false)
                {
                    l.scroll_into_view(row, cx);
                }
            });
            window.focus(&focus, cx);
        }
        Landing::View(handle) => window.focus(&handle, cx),
    }
    true
}

/// Moves the keyboard to the editor of the console `window` shows; its caret stays. Returns
/// whether it moved.
pub fn focus_editor(window: &mut Window, cx: &mut App) -> bool {
    match console_of(window, cx) {
        Some(console) => focus_editor_of(console, window, cx),
        None => false,
    }
}

/// Moves the keyboard to `console`'s editor. Returns whether it has one.
pub(crate) fn focus_editor_of(console: ConsoleId, window: &mut Window, cx: &mut App) -> bool {
    let Some(editor) = Consoles::get(cx, console).and_then(|s| s.editor.clone()) else {
        return false;
    };
    let handle = editor.read(cx).focus_handle(cx);
    window.focus(&handle, cx);
    true
}

/// `console.toggle_results_focus`: from the results to the editor; from anywhere else to the
/// results, or to the editor while the console shows none.
fn toggle(window: &mut Window, cx: &mut App) {
    if results_focused(window, cx) || !focus_results(window, cx) {
        focus_editor(window, cx);
    }
}
