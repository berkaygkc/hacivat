//! The workspace and app commands (F14): every one is reachable from the palette and the menus
//! and can be bound to a key. Titles are `hv-cmd-<action id with . and _ as ->` (R5).

use std::rc::Rc;
use std::sync::Arc;

use hacivat_l10n::{Catalogs, Status, Text, ids};
use hacivat_settings::{LanguagePref, ThemePref};
use hacivat_ui::actions::{ActionDef, ActionFn, ActionRegistry};
use hacivat_ui::button::ButtonKind;
use hacivat_ui::dialog::{DialogButton, DialogSize, DialogSpec};
use hacivat_ui::panes::Axis;
use hacivat_ui::toast::{Toast, ToastKind, ToastQueue};
use hacivat_ui_core::gpui_surface::{App, AppContext as _, Context, SharedString, Window};
use hacivat_ui_core::theme::{Theme, ThemeMode};

use crate::commands::palette;
use crate::l10n_global::{L10nGlobal, switch_locale, text_fn, text_fn_id, tr, ui_language};
use crate::menus;
use crate::shell::{AppState, Workspace, flush_pending_writes, update_settings};
// ## m3a-t01b-seams
use crate::shell::CloseDecision;
use crate::theme_pref::apply_theme;

/// The key context every command here belongs to.
const WORKSPACE: &str = "Workspace";

// ## m3a-t01b-seams
/// `app.quit`: asks the quit guard (`ShellHooks::quit_guard`) first and quits only on
/// `Proceed`; on `Defer` the guard calls `cx.quit()` itself after its prompt.
pub fn request_quit(cx: &mut App) -> CloseDecision {
    let decision = crate::shell::hooks::quit_decision(cx);
    // ## m4b-keytrace (F30)
    crate::commands::key_trace::ktrace!(
        "request_quit: quit guard {} -> {decision:?}{}",
        if crate::shell::hooks::hooks(cx).quit_guard.is_some() {
            "asked"
        } else {
            "absent"
        },
        if decision == CloseDecision::Proceed {
            ": cx.quit() now (macOS terminates on its next main-queue turn)"
        } else {
            ": the guard quits later itself (its prompt), or never"
        }
    );
    if decision == CloseDecision::Proceed {
        #[cfg(feature = "test-support")]
        {
            cx.default_global::<QuitRequests>().0 += 1;
        }
        cx.quit();
    }
    decision
}

// ## m3a-t33-exec-ui (named exception, T33 review C3): restart asks the quit guard too.
/// `app.restart` and the settings' "Restart now": as [`request_quit`], the quit guard is asked
/// first (an open user transaction prompts, D-014); on `Proceed` the pending writes are flushed
/// and the platform restarts after this update; on `Defer` the guard restarts after its prompt.
pub fn request_restart(cx: &mut App) -> CloseDecision {
    cx.default_global::<RestartIntent>().0 = true;
    let decision = crate::shell::hooks::quit_decision(cx);
    // The guard took the intent (`take_restart_intent`); with no guard it is cleared here.
    cx.default_global::<RestartIntent>().0 = false;
    if decision == CloseDecision::Proceed {
        // Deferred, so nothing is being updated when it runs; a restart inside an update runs
        // no quit hooks.
        cx.defer(|cx| {
            flush_pending_writes(cx);
            cx.restart();
        });
    }
    decision
}

/// Set while [`request_restart`] asks the quit guard, so the guard knows a restart (not a
/// quit) follows its prompt.
#[derive(Debug, Clone, Copy, Default)]
struct RestartIntent(bool);

impl hacivat_ui_core::gpui_surface::Global for RestartIntent {}

/// Whether the quit guard is being asked for a restart (and clears it): the guard's prompt
/// then restarts instead of quitting.
pub fn take_restart_intent(cx: &mut App) -> bool {
    std::mem::take(&mut cx.default_global::<RestartIntent>().0)
}

/// Closing the window (the title bar's client-drawn close, Windows' caption close, macOS's
/// traffic light): the window is the app, so the quit guard is asked first (D-014; fix round
/// 1). `Proceed` lets the window close as before; on `Defer` the guard quits after its prompt.
pub fn request_window_close(window: &mut Window, cx: &mut App) -> CloseDecision {
    let _ = window;
    crate::shell::hooks::quit_decision(cx)
}

/// The title bar's client-drawn close button (Linux client decorations): asks the quit guard
/// once ([`request_window_close`]) and removes the window on `Proceed`; removing it does not
/// ask again (round 2). The platform's own close goes through the should-close callback
/// `Workspace::new` installs.
pub fn close_window(window: &mut Window, cx: &mut App) -> CloseDecision {
    let decision = request_window_close(window, cx);
    if decision == CloseDecision::Proceed {
        window.remove_window();
    }
    decision
}

/// How often the app asked the platform to quit (test seam, feature `test-support`: the test
/// platform's quit does nothing observable).
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default)]
pub struct QuitRequests(pub u32);

#[cfg(feature = "test-support")]
impl hacivat_ui_core::gpui_surface::Global for QuitRequests {}

/// How often the app asked the platform to quit (test seam, feature `test-support`).
#[cfg(feature = "test-support")]
pub fn quit_requests(cx: &App) -> u32 {
    cx.try_global::<QuitRequests>().map_or(0, |q| q.0)
}

/// The tab kind Task 17 registers for the settings.
const SETTINGS_TAB: &str = "settings";

/// Runs `f` on the window's workspace (nothing when the root view is not one).
// ## demofix-1 fix round 1 (m5)
/// How far "Results: larger" / "Results: smaller" move the editor / results seam.
pub const RESULTS_STEP_PX: f32 = 40.0;
// ## m4b-demofix-5 (F21)
/// How far "Pane: wider / narrower / taller / shorter" move the focused pane's divider.
pub const PANE_STEP_PX: f32 = 40.0;

fn on_workspace(
    f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> ActionFn {
    Rc::new(move |window, cx| {
        if let Some(ws) = window.root::<Workspace>().flatten() {
            ws.update(cx, |ws, cx| f(ws, window, cx));
        }
    })
}

fn always(_: &App) -> bool {
    true
}

// ## m4b-demofix-5 (F22, R-DF-4): "Split right" and "Split down" are refused (left out of
// the palette, greyed in the menus) where a half of the focused pane would be under 120 px.
fn can_split_right(cx: &App) -> bool {
    crate::shell::workspace::split_allowed(Axis::Horizontal, cx)
}

fn can_split_down(cx: &App) -> bool {
    crate::shell::workspace::split_allowed(Axis::Vertical, cx)
}

// ## m4b-demofix-5 (F21; fix round 1, I-5): "Pane: wider / narrower" exist while a split side
// by side holds the focused pane, "Pane: taller / shorter" while a stacked one does.
fn in_row(cx: &App) -> bool {
    crate::shell::workspace::SplitRoom::get(cx).in_row
}

fn in_column(cx: &App) -> bool {
    crate::shell::workspace::SplitRoom::get(cx).in_column
}

// ## m4b-tabdrag-1: the tab moves from the keyboard exist where they can move the tab.
fn tab_has_left(cx: &App) -> bool {
    crate::shell::workspace::SplitRoom::get(cx).tab_left
}

fn tab_has_right(cx: &App) -> bool {
    crate::shell::workspace::SplitRoom::get(cx).tab_right
}

fn has_other_pane(cx: &App) -> bool {
    crate::shell::workspace::SplitRoom::get(cx).other_pane
}

fn can_move_tab_right_split(cx: &App) -> bool {
    let room = crate::shell::workspace::SplitRoom::get(cx);
    room.spare_tab && room.right
}

fn can_move_tab_down_split(cx: &App) -> bool {
    let room = crate::shell::workspace::SplitRoom::get(cx);
    room.spare_tab && room.down
}

/// `app.show_menu` exists where the title bar draws the app-menu button (F14); macOS has the
/// menu bar.
fn has_in_window_menu(_: &App) -> bool {
    !cfg!(target_os = "macos")
}

/// One command before registration: ID, title message, body, enabled check.
type Def = (&'static str, &'static str, ActionFn, fn(&App) -> bool);

/// Registers exactly the workspace and app commands, in palette order. An ID already registered
/// keeps its first definition.
pub fn register_workspace_actions(reg: &mut ActionRegistry) {
    let defs: Vec<Def> = vec![
        (
            "workspace.command_palette",
            ids::hv::CMD_WORKSPACE_COMMAND_PALETTE.id,
            Rc::new(palette::open_palette),
            always,
        ),
        (
            "workspace.open_settings",
            ids::hv::CMD_WORKSPACE_OPEN_SETTINGS.id,
            on_workspace(|ws, window, cx| ws.open_registered_tab(SETTINGS_TAB, window, cx)),
            always,
        ),
        (
            "workspace.new_console_tab",
            ids::hv::CMD_WORKSPACE_NEW_CONSOLE_TAB.id,
            on_workspace(Workspace::new_console_tab),
            always,
        ),
        (
            "workspace.close_tab",
            ids::hv::CMD_WORKSPACE_CLOSE_TAB.id,
            // ## m3a-t01b-seams: through the tab close guard (the open-transaction prompt).
            Rc::new(|window, cx| {
                if let Some(ws) = window.root::<Workspace>().flatten() {
                    Workspace::request_close_active_tab(&ws, window, cx);
                }
            }),
            always,
        ),
        (
            "workspace.next_tab",
            ids::hv::CMD_WORKSPACE_NEXT_TAB.id,
            on_workspace(Workspace::activate_next_tab),
            always,
        ),
        (
            "workspace.prev_tab",
            ids::hv::CMD_WORKSPACE_PREV_TAB.id,
            on_workspace(Workspace::activate_prev_tab),
            always,
        ),
        (
            "workspace.split_right",
            ids::hv::CMD_WORKSPACE_SPLIT_RIGHT.id,
            on_workspace(|ws, window, cx| ws.split_focused(Axis::Horizontal, window, cx)),
            // ## m4b-demofix-5 (F22, R-DF-4)
            can_split_right,
        ),
        (
            "workspace.split_down",
            ids::hv::CMD_WORKSPACE_SPLIT_DOWN.id,
            on_workspace(|ws, window, cx| ws.split_focused(Axis::Vertical, window, cx)),
            // ## m4b-demofix-5 (F22, R-DF-4)
            can_split_down,
        ),
        (
            "workspace.focus_next_pane",
            ids::hv::CMD_WORKSPACE_FOCUS_NEXT_PANE.id,
            on_workspace(Workspace::focus_next_pane),
            always,
        ),
        // ## m4b-tabdrag-1: a tab's drag, from the keyboard.
        (
            "workspace.move_tab_left",
            ids::hv::CMD_WORKSPACE_MOVE_TAB_LEFT.id,
            on_workspace(|ws, _, cx| ws.move_active_tab(false, cx)),
            tab_has_left,
        ),
        (
            "workspace.move_tab_right",
            ids::hv::CMD_WORKSPACE_MOVE_TAB_RIGHT.id,
            on_workspace(|ws, _, cx| ws.move_active_tab(true, cx)),
            tab_has_right,
        ),
        (
            "workspace.move_tab_to_next_pane",
            ids::hv::CMD_WORKSPACE_MOVE_TAB_TO_NEXT_PANE.id,
            on_workspace(|ws, window, cx| ws.move_tab_to_next_pane(window, cx)),
            has_other_pane,
        ),
        (
            "workspace.move_tab_to_split_right",
            ids::hv::CMD_WORKSPACE_MOVE_TAB_TO_SPLIT_RIGHT.id,
            on_workspace(|ws, window, cx| ws.move_tab_to_split(Axis::Horizontal, window, cx)),
            can_move_tab_right_split,
        ),
        (
            "workspace.move_tab_to_split_down",
            ids::hv::CMD_WORKSPACE_MOVE_TAB_TO_SPLIT_DOWN.id,
            on_workspace(|ws, window, cx| ws.move_tab_to_split(Axis::Vertical, window, cx)),
            can_move_tab_down_split,
        ),
        (
            "workspace.toggle_explorer",
            ids::hv::CMD_WORKSPACE_TOGGLE_EXPLORER.id,
            on_workspace(Workspace::toggle_explorer),
            always,
        ),
        // ## demofix-1 fix round 1 (m5): the editor / results seam from the keyboard.
        (
            "workspace.results_larger",
            ids::hv::CMD_WORKSPACE_RESULTS_LARGER.id,
            on_workspace(|ws, window, cx| ws.move_results_seam(-RESULTS_STEP_PX, window, cx)),
            always,
        ),
        (
            "workspace.results_smaller",
            ids::hv::CMD_WORKSPACE_RESULTS_SMALLER.id,
            on_workspace(|ws, window, cx| ws.move_results_seam(RESULTS_STEP_PX, window, cx)),
            always,
        ),
        // ## m4b-demofix-5 (F21; fix round 1, I-5): the focused pane's dividers from the
        // keyboard, one command per direction.
        (
            "workspace.pane_wider",
            ids::hv::CMD_WORKSPACE_PANE_WIDER.id,
            on_workspace(|ws, _, cx| ws.resize_focused_pane(Axis::Horizontal, PANE_STEP_PX, cx)),
            in_row,
        ),
        (
            "workspace.pane_narrower",
            ids::hv::CMD_WORKSPACE_PANE_NARROWER.id,
            on_workspace(|ws, _, cx| ws.resize_focused_pane(Axis::Horizontal, -PANE_STEP_PX, cx)),
            in_row,
        ),
        (
            "workspace.pane_taller",
            ids::hv::CMD_WORKSPACE_PANE_TALLER.id,
            on_workspace(|ws, _, cx| ws.resize_focused_pane(Axis::Vertical, PANE_STEP_PX, cx)),
            in_column,
        ),
        (
            "workspace.pane_shorter",
            ids::hv::CMD_WORKSPACE_PANE_SHORTER.id,
            on_workspace(|ws, _, cx| ws.resize_focused_pane(Axis::Vertical, -PANE_STEP_PX, cx)),
            in_column,
        ),
        // ## demofix-1
        (
            "workspace.toggle_theme",
            ids::hv::CMD_WORKSPACE_TOGGLE_THEME.id,
            Rc::new(|_, cx| toggle_theme(cx)),
            always,
        ),
        (
            "workspace.next_language",
            ids::hv::CMD_WORKSPACE_NEXT_LANGUAGE.id,
            Rc::new(|_, cx| next_language(cx)),
            always,
        ),
        (
            "workspace.reload_translations",
            ids::hv::CMD_WORKSPACE_RELOAD_TRANSLATIONS.id,
            Rc::new(|_, cx| reload_translations(cx)),
            always,
        ),
        (
            "app.about",
            ids::hv::CMD_APP_ABOUT.id,
            on_workspace(open_about),
            always,
        ),
        (
            "app.show_menu",
            ids::hv::CMD_APP_SHOW_MENU.id,
            Rc::new(show_in_window_menu),
            has_in_window_menu,
        ),
        (
            "app.restart",
            ids::hv::CMD_APP_RESTART.id,
            // ## m3a-t33-exec-ui (named exception, T33 review C3): through the quit guard
            // (`request_restart` defers the restart and flushes the pending writes first).
            Rc::new(|_, cx| {
                request_restart(cx);
            }),
            always,
        ),
        (
            "app.quit",
            ids::hv::CMD_APP_QUIT.id,
            // ## m3a-t01b-seams: through the quit guard (the open-transaction prompt).
            Rc::new(|_, cx| {
                request_quit(cx);
            }),
            always,
        ),
        (
            "explorer.focus_filter",
            ids::hv::CMD_EXPLORER_FOCUS_FILTER.id,
            on_workspace(focus_explorer_filter),
            always,
        ),
    ];
    for (id, title_id, run, enabled) in defs {
        // A duplicate keeps the first definition; registration order is the palette's order.
        let _ = reg.register(ActionDef {
            id,
            title_id,
            context: WORKSPACE,
            run,
            enabled,
        });
    }
}

// ## inputnav-1
/// A text-field command is never run from the registry: the focused field resolves its own
/// keys (`hacivat_ui::input::keys`).
fn field_only(_: &App) -> bool {
    false
}

/// Registers the text-field commands (context `TextInput`) so the keymap's rows name known
/// commands and a keymap view can title them. They are never enabled: the palette and the
/// menus never list them, and the dispatcher never runs them (it never sees the context).
pub fn register_input_commands(reg: &mut ActionRegistry) {
    use hacivat_ui::input::keys::{INPUT_COMMANDS, TEXT_INPUT_CONTEXT};
    for (id, title_id, _) in INPUT_COMMANDS {
        let _ = reg.register(ActionDef {
            id,
            title_id,
            context: TEXT_INPUT_CONTEXT,
            run: Rc::new(|_, _| {}),
            enabled: field_only,
        });
    }
}
// ## inputnav-1

/// Switches between the dark and the light theme and saves the choice.
fn toggle_theme(cx: &mut App) {
    let pref = match Theme::get(cx).mode {
        ThemeMode::Dark => ThemePref::Light,
        ThemeMode::Light => ThemePref::Dark,
    };
    update_settings(cx, |s| s.ui.theme = pref);
    apply_theme(cx, pref);
}

/// Switches to the next stable or beta catalog language (wrapping) and saves it.
fn next_language(cx: &mut App) {
    let Some(global) = cx.try_global::<L10nGlobal>() else {
        return;
    };
    let tags: Vec<(String, String)> = global
        .catalogs
        .locales()
        .iter()
        .filter(|l| l.status != Status::Experimental)
        .map(|l| (l.tag.to_string(), l.tag.language.as_str().to_string()))
        .collect();
    if tags.is_empty() {
        return;
    }
    let current = ui_language(cx).map(|l| l.language.as_str().to_string());
    let at = tags
        .iter()
        .position(|(_, lang)| Some(lang) == current.as_ref());
    let next = at.map_or(0, |i| (i + 1) % tags.len());
    let tag = tags[next].0.clone();
    let settings = update_settings(cx, |s| s.ui.language = LanguagePref::Tag(tag));
    switch_locale(cx, &settings).detach();
}

/// Reads the translation overlay again (on the background executor), installs the result for
/// the current language and then shows an info toast.
fn reload_translations(cx: &mut App) {
    let Some(global) = cx.try_global::<L10nGlobal>().cloned() else {
        return;
    };
    let overlay = cx
        .try_global::<AppState>()
        .map(|s| s.paths.locales_overlay_dir());
    let build = cx.background_spawn(async move {
        let embedded = Catalogs::embedded();
        match overlay {
            Some(dir) => embedded.with_overlay(&dir),
            None => embedded,
        }
    });
    cx.spawn(async move |cx| {
        let catalogs = build.await;
        let switched = cx.update(|cx| {
            cx.set_global(L10nGlobal {
                l10n: global.l10n.clone(),
                catalogs: Arc::new(catalogs),
            });
            let settings = cx
                .try_global::<AppState>()
                .map(|s| s.settings.clone())
                .unwrap_or_default();
            switch_locale(cx, &settings)
        });
        switched.await;
        cx.update(|cx| {
            ToastQueue::push(
                cx,
                Toast::new(
                    ToastKind::Info,
                    text_fn(ids::hv::TOAST_TRANSLATIONS_RELOADED),
                ),
            );
        });
    })
    .detach();
}

/// The About dialog: the product and its version, with one Close button (F14).
fn open_about(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let version = env!("CARGO_PKG_VERSION");
    let spec = DialogSpec {
        title: text_fn(ids::hv::ABOUT_TITLE),
        body: Rc::new(move |cx: &App| {
            let version = tr(
                cx,
                ids::hv::ABOUT_VERSION,
                ids::hv::HvAboutVersion {
                    version: Text(version.to_string()),
                },
            );
            // ## xtb-logos (R-EX-10): the database logos' trademark notices.
            format!(
                "{version}\n\n{}\n{}",
                tr(cx, ids::hv::ABOUT_TRADEMARKS_TITLE, hacivat_l10n::NoArgs),
                tr(cx, ids::hv::ABOUT_TRADEMARKS, hacivat_l10n::NoArgs),
            )
            .into()
        }),
        buttons: vec![DialogButton {
            label: text_fn_id("hui-dialog-close"),
            kind: ButtonKind::Default,
            accesskey: None,
            english_accesskey: None,
        }],
        cancel: 0,
        primary: 0,
        size: DialogSize::Standard,
    };
    ws.open_dialog(spec, window, cx);
}

/// The Windows/Linux in-window menu: the same model as the macOS menu bar, under the title
/// bar's app-menu button at the right end of the title bar.
// ## m3a-f5-demo (DEMO-6; review m-9)
/// The Windows/Linux in-window menu's rows for `window` now. With a result grid focused, Copy
/// and Select All run the grid's commands (`routed_menu_command`) and follow their enabled
/// state, under the Edit menu's own labels ("Copy", not the palette's "Grid: copy").
pub fn in_window_menu_items(
    window: &Window,
    cx: &App,
) -> Option<Vec<hacivat_ui::menu::MenuItemSpec>> {
    let reg = cx.try_global::<ActionRegistry>()?;
    let mut items = menus::popup_items(&menus::menu_model(reg), cx);
    for item in items.iter_mut().filter(|i| !i.separator) {
        let routed = super::routed_menu_command(item.action.as_ref(), window, cx);
        if routed != item.action.as_ref() {
            let enabled = reg.get(routed).is_some_and(|d| (d.enabled)(cx));
            item.action = SharedString::from(routed);
            item.disabled = !enabled;
        }
    }
    Some(items)
}

// ## m4b-tabdrag-1 fix round 2 (m4): public, so the tests and shots open the menu exactly as
// `app.show_menu` does (macOS registers no such command: it has the menu bar).
/// `app.show_menu`: the in-window app menu, under the title bar at its right end, as wide as
/// its widest row.
pub fn show_in_window_menu(window: &mut Window, cx: &mut App) {
    let Some(ws) = window.root::<Workspace>().flatten() else {
        return;
    };
    let Some(items) = in_window_menu_items(window, cx) else {
        return;
    };
    let anchor = menus::in_window_menu_anchor(&items, window, cx);
    // ## m4b-tabdrag-1 fix round 1: as wide as its widest row, scrolled or not.
    let width = menus::in_window_menu_width(&items, window, cx);
    let menu = ws.update(cx, |ws, cx| ws.open_popup_menu(anchor, items, window, cx));
    menu.update(cx, |m, _| {
        m.label(text_fn_id("hui-menu-app"));
        m.set_min_width(width);
    });
}

/// Shows the explorer when it is hidden, so its connection filter is on screen, and focuses
/// the filter when the connections explorer is there (M2a, Task 18; the M1 filter is a static
/// field with nothing to focus).
fn focus_explorer_filter(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if !ws.layout().1.explorer_visible {
        ws.toggle_explorer(window, cx);
    }
    // ## m2a-t18-explorer: after this update, so the explorer view is free to read.
    window.defer(cx, crate::connections::explorer::focus_filter);
}
