//! The keyboard's way between a console's editor and its results (PO demo F33, ruling
//! R-DF-14). Tab in the editor indents, so without these nothing but the pointer reached the
//! Output log, its Roll back (F29) or a result grid.
//!
//! - **Commands** (context `Workspace`, so a script tab's console has them too):
//!   `console.focus_results`, `console.focus_editor`, and `console.toggle_results_focus`, bound
//!   to ⌘J (macOS) / Ctrl+J (Windows, Linux): VS Code's "toggle the panel". ⌥⌘↑/↓ stay add
//!   caret above/below. Palette rows; the Window menu lists them with the chord.
//! - **Which console:** the focused pane's active console, the one the results tile shows
//!   (R-M3-41; demofix-9/11's pane focus rules). `enabled` and `run` both read it from
//!   [`ActiveTab`] (the workspace mirrors its focused pane's active tab there on every layout
//!   change and frame); a run also needs its window's workspace to show that tab. A tab that is
//!   no console (a DDL view, Settings) leaves the commands off, so ⌘J passes through.
//! - **Where the focus lands:** the active results tab's own target. Output: the log. A log
//!   that follows its newest lines keeps following (F8): the newest line is selected and the
//!   view goes to the end. A log the user scrolled up (paused) keeps its position: the last
//!   line shown whole is selected, or none. A result: the view shown (the grid with its current
//!   cell, the Transposed grid, the text). A console that has not run shows no results, so
//!   `console.focus_results` is off then.
//! - **Tab from the log** goes to the controls inside it in their order: the Roll back that
//!   F29 draws on the newest refusal of a failed transaction is the first, whichever line is
//!   selected (the selection is not what leads there).
//! - **Back:** the toggle, `console.focus_editor`, or Esc in the results area when nothing
//!   inside takes it: a find field, the go-to popover and the value viewer keep their Esc; a
//!   grid's or the text view's Esc first shrinks a selection of several cells or lines; an open
//!   layer (a menu, a popover) and the shell's own Esc (cancelling a connect) come first. The
//!   go-to popover and the value viewer close when the keyboard goes back, so they never float
//!   over the results without it. The editor's caret and selection are untouched.

// ## m4b-demofix-14 (F33, R-DF-14)

use std::ops::Range;
use std::rc::Rc;

use hacivat_l10n::ids;
use hacivat_ui::actions::{ActionDef, ActionRegistry};
use hacivat_ui_core::gpui_surface::{App, Entity, Focusable as _, Window};
use hacivat_ui_grid::model::ScrollState;

use crate::console::{ConsoleId, Consoles};
use crate::results::view::{Landing, ResultsHost, hosts};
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

/// The console the commands act on: the focused pane's active tab's console ([`ActiveTab`]).
fn target(cx: &App) -> Option<ConsoleId> {
    Consoles::by_tab(cx, cx.try_global::<ActiveTab>()?.0?)
}

/// [`target`], when `window`'s workspace shows its tab in the focused pane (the run bodies).
fn target_in(window: &Window, cx: &App) -> Option<ConsoleId> {
    let console = target(cx)?;
    let ws = window.root::<Workspace>().flatten()?;
    (ws.read(cx).active_tab() == Some(Consoles::get(cx, console)?.tab)).then_some(console)
}

/// The results tile showing `console` (the tile of its window).
fn host_showing(console: ConsoleId, cx: &App) -> Option<Entity<ResultsHost>> {
    hosts(cx)
        .into_iter()
        .find(|h| h.read(cx).shown() == Some(console))
}

/// Where the keyboard would land in `console`'s results.
fn landing(console: ConsoleId, cx: &App) -> Option<Landing> {
    host_showing(console, cx)?.read(cx).landing(console, cx)
}

/// Whether the results of the target console can take the keyboard: it has run.
fn can_focus_results(cx: &App) -> bool {
    target(cx).is_some_and(|console| landing(console, cx).is_some())
}

/// Whether the target console has an editor.
fn can_focus_editor(cx: &App) -> bool {
    target(cx)
        .and_then(|console| Consoles::get(cx, console)?.editor.clone())
        .is_some()
}

/// Whether the keyboard is in the results area of the console `window` shows.
pub fn results_focused(window: &Window, cx: &App) -> bool {
    target_in(window, cx)
        .and_then(|console| host_showing(console, cx))
        .is_some_and(|h| h.read(cx).contains_focus(window, cx))
}

/// Moves the keyboard to the results of the console `window` shows: the active tab's own
/// target (module docs). Returns whether it moved.
pub fn focus_results(window: &mut Window, cx: &mut App) -> bool {
    let Some(landing) = target_in(window, cx).and_then(|console| landing(console, cx)) else {
        return false;
    };
    match landing {
        Landing::Log { focus, list } => {
            list.update(cx, |l, cx| {
                let scroll = *l.scroll_state();
                if scroll.paused() {
                    // F8: a log the user scrolled up stays where it is.
                    let shown = whole_rows(&scroll, l.row_height());
                    l.rows_mut(cx).select_last_in(shown);
                } else {
                    // Still following: the newest line, the end in view (and followed).
                    l.rows_mut(cx).select_newest();
                    l.scroll_to_end(cx);
                }
            });
            window.focus(&focus, cx);
        }
        Landing::View(handle) => window.focus(&handle, cx),
    }
    true
}

/// The rows `scroll` shows whole (`row_h` px each).
fn whole_rows(scroll: &ScrollState, row_h: f32) -> Range<u64> {
    let shown = scroll.visible_rows();
    let offset = if scroll.top_row_offset.is_finite() && scroll.top_row_offset > 0.0 {
        scroll.top_row_offset
    } else {
        0.0
    };
    let (_, height) = scroll.viewport();
    let start = scroll.top_row + u64::from(offset > 0.0);
    let fit = if row_h > 0.0 {
        ((offset + height) / row_h).floor().max(0.0) as u64
    } else {
        0
    };
    start..scroll.top_row.saturating_add(fit).min(shown.end)
}

/// Moves the keyboard to the editor of the console `window` shows; its caret stays. Returns
/// whether it moved.
pub fn focus_editor(window: &mut Window, cx: &mut App) -> bool {
    match target_in(window, cx) {
        Some(console) => focus_editor_of(console, window, cx),
        None => false,
    }
}

/// Moves the keyboard to `console`'s editor, closing the go-to popover and the value viewer it
/// leaves behind. Returns whether it has an editor.
pub(crate) fn focus_editor_of(console: ConsoleId, window: &mut Window, cx: &mut App) -> bool {
    let Some(editor) = Consoles::get(cx, console).and_then(|s| s.editor.clone()) else {
        return false;
    };
    // ## m4b-demofix-14 fix round 1 (M4): neither floats over the results once the keyboard
    // left them, and neither takes the focus back (their own close would).
    super::goto::hide_quietly(console, cx);
    super::value_viewer::hide_quietly(console, cx);
    let handle = editor.read(cx).focus_handle(cx);
    window.focus(&handle, cx);
    true
}

// ## m4b-demofix-14 fix round 1 (I2)
/// A plain Esc that reached the results tile of `console` (nothing inside took it). An open
/// layer gets it from the workspace (it closes), and the shell's own Esc (cancelling a connect
/// in progress) runs first; only an Esc neither takes gives the keyboard back to the editor.
/// Returns whether the key was used.
pub(crate) fn on_results_escape(console: ConsoleId, window: &mut Window, cx: &mut App) -> bool {
    let layers_open = window
        .root::<Workspace>()
        .flatten()
        .is_some_and(|ws| !ws.read(cx).layer_ids().is_empty());
    if layers_open {
        return false;
    }
    if let Some(hook) = crate::shell::hooks::hooks(cx).escape
        && hook(window, cx)
    {
        return true;
    }
    focus_editor_of(console, window, cx)
}

/// `console.toggle_results_focus`: from the results to the editor; from anywhere else to the
/// results, or to the editor while the console shows none.
fn toggle(window: &mut Window, cx: &mut App) {
    if results_focused(window, cx) || !focus_results(window, cx) {
        focus_editor(window, cx);
    }
}
