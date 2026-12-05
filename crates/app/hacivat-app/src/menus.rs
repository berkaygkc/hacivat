//! The application menu model, built from the action registry: macOS `set_menus` and the
//! Windows/Linux in-window menu (F14). Task 16.
//!
//! One model feeds both menus, so they list the same actions in the same order with the same
//! labels. macOS items carry `RunCommand { id }` (F1); their chords are bound as GPUI key
//! bindings under the context [`MENU_KEY_CONTEXT`], which no element has, so they only label
//! the native items while Hacivat's dispatcher keeps handling the keys (R7). No menu binds the
//! clipboard chords, so Cmd/Ctrl-A/C/X/V stay with the focused text input. While a modal layer
//! is open, every item but Quit carries `InertCommand` instead (greyed, its key equivalent
//! inert); the workspace rebuilds the menus when the first modal layer opens and the last one
//! closes (P47).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;

use hacivat_l10n::ids;
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::menu::{MENU_MIN_WIDTH_PX, MenuItemSpec};
use hacivat_ui::text::TextFn;
use hacivat_ui_core::fonts::font_for;
use hacivat_ui_core::gpui_surface::{
    Action, App, InertCommand, KeyBinding, Keystroke, Menu, MenuItem, Pixels, Point, RunCommand,
    SharedString, TextRun, Window, point, px,
};
use hacivat_ui_core::keymap::chord_string;
use hacivat_ui_core::theme::{Theme, TypeStyle};

use crate::commands::{QUIT_ACTION, modal_open};
use crate::l10n_global::{text_fn_id, tr_id};
use crate::shell::ActiveKeymap;
use crate::shell::keymap_state::shortcut_label;

/// The GPUI key context of the menu key equivalents (never on an element).
pub const MENU_KEY_CONTEXT: &str = "HacivatMenu";

/// One row of a menu group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuEntry {
    Action(&'static str),
    Separator,
}

/// One top-level menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuGroup {
    pub title_id: &'static str,
    pub items: Vec<MenuEntry>,
}

/// The menus' layout by action ID; actions nobody registered are left out, and so is a group
/// left without items (the File group until Task 18 registers `connection.new`; the Edit group
/// until the console registers the editor commands, M3a Task 32).
fn layout() -> [(&'static str, Vec<MenuEntry>); 6] {
    use MenuEntry::{Action as A, Separator as S};
    [
        (
            ids::hv::MENU_APP.id,
            vec![
                A("app.about"),
                S,
                A("workspace.open_settings"),
                S,
                A("app.restart"),
                A("app.quit"),
            ],
        ),
        // M2a (Task 1, P18).
        (ids::hv::MENU_FILE.id, vec![A("connection.new")]),
        // ## m3a-t01b-seams: the editor's Edit group.
        (
            ids::hv::MENU_EDIT.id,
            vec![
                A("editor.undo"),
                A("editor.redo"),
                S,
                A("editor.cut"),
                A("editor.copy"),
                A("editor.paste"),
                S,
                A("editor.select_all"),
                // ## m4b-demofix-4 (F18): the editor's own commands, in groups: find (the
                // macOS Edit menu's four), comment, folding (Fold all and Unfold all have no
                // chord), history recall (its chord may belong to the window manager). Caret
                // moves, selections and the line edits stay keys and palette rows: on Windows
                // and Linux this menu is one popup with every group, kept short.
                S,
                A("editor.find"),
                A("editor.find_next"),
                A("editor.find_prev"),
                A("editor.use_selection_for_find"),
                S,
                A("editor.toggle_comment"),
                S,
                A("editor.fold"),
                A("editor.unfold"),
                A("editor.fold_all"),
                A("editor.unfold_all"),
                S,
                A("editor.history_prev"),
                A("editor.history_next"),
                // ## m3a-f4-ime (E7 row 6b): last, where macOS apps have it (registered on
                // macOS only).
                S,
                A("app.character_palette"),
            ],
        ),
        (
            ids::hv::MENU_VIEW.id,
            vec![
                A("workspace.command_palette"),
                S,
                A("workspace.toggle_explorer"),
                A("explorer.focus_filter"),
                // ## m5-t41 (ADR 0007 `## m5-t12b` carry): View > Soft wrap, with a check.
                S,
                A("editor.toggle_soft_wrap"),
                S,
                A("workspace.toggle_theme"),
                A("workspace.next_language"),
                A("workspace.reload_translations"),
            ],
        ),
        (
            ids::hv::MENU_WINDOW.id,
            vec![
                A("workspace.new_console_tab"),
                A("workspace.close_tab"),
                S,
                A("workspace.next_tab"),
                A("workspace.prev_tab"),
                S,
                A("workspace.split_right"),
                A("workspace.split_down"),
                A("workspace.focus_next_pane"),
                // ## m4b-demofix-14 (F33, R-DF-14): the keyboard's way between the focused
                // console's editor and its results.
                S,
                A("console.toggle_results_focus"),
                A("console.focus_results"),
                A("console.focus_editor"),
                // ## m4b-tabdrag-1: a tab's drag, from the menu.
                S,
                A("workspace.move_tab_left"),
                A("workspace.move_tab_right"),
                A("workspace.move_tab_to_next_pane"),
                A("workspace.move_tab_to_split_right"),
                A("workspace.move_tab_to_split_down"),
            ],
        ),
        (ids::hv::MENU_HELP.id, vec![A("workspace.command_palette")]),
    ]
}

/// The menu model for `reg`: the groups (`hv-menu-app`, `-file`, `-edit`, `-view`, `-window`, `-help`)
/// of the registered actions, without leading, trailing or doubled separators. A group with no
/// registered action is left out.
pub fn menu_model(reg: &ActionRegistry) -> Vec<MenuGroup> {
    layout()
        .into_iter()
        .filter_map(|(title_id, entries)| {
            let mut items: Vec<MenuEntry> = Vec::new();
            for entry in entries {
                match entry {
                    MenuEntry::Action(id) if reg.get(id).is_some() => items.push(entry),
                    MenuEntry::Action(_) => {}
                    MenuEntry::Separator => {
                        if items.last().is_some_and(|l| *l != MenuEntry::Separator) {
                            items.push(entry);
                        }
                    }
                }
            }
            if items.last() == Some(&MenuEntry::Separator) {
                items.pop();
            }
            (!items.is_empty()).then_some(MenuGroup { title_id, items })
        })
        .collect()
}

/// The registered action `id`: its title message and whether it is enabled now.
fn action(id: &str, cx: &App) -> Option<(&'static str, bool)> {
    let def = cx.try_global::<ActionRegistry>()?.get(id)?;
    // ## m3a-t32-console (named exception): a title that follows the app's state.
    let title = cx
        .try_global::<MenuTitle>()
        .and_then(|hook| (hook.0)(id, cx))
        .unwrap_or(def.title_id);
    Some((title, (def.enabled)(cx)))
}

// ## m3a-t32-console (named exception)
/// A menu item's title message in place of its command's (`None`: the command's own): the Edit
/// menu's "Undo Typing" (Task 32). The macOS menu reads it when the menus are rebuilt, the
/// in-window menu as it renders.
pub type MenuTitleFn = Rc<dyn Fn(&str, &App) -> Option<&'static str>>;

struct MenuTitle(MenuTitleFn);

impl hacivat_ui_core::gpui_surface::Global for MenuTitle {}

// ## m5-t41
/// Whether the menu item of `id` carries a check now: View > Soft wrap while the followed
/// console's editor wraps. The macOS menus are rebuilt when it changes (the editor segment asks).
fn checked(id: &str, cx: &App) -> bool {
    id == "editor.toggle_soft_wrap" && crate::console::status::followed_soft_wrap(cx)
}

/// Installs the menu title hook (replacing an earlier one).
pub fn set_menu_title(cx: &mut App, hook: MenuTitleFn) {
    cx.set_global(MenuTitle(hook));
}

/// Whether the menu item of `id` is held back now: a modal layer is open and `id` is not
/// `app.quit` (P47).
fn held(id: &str, modal: bool) -> bool {
    modal && id != QUIT_ACTION
}

/// The macOS menu bar for `model`, in the current language. While a modal layer is open every
/// item but Quit carries `InertCommand`, which nothing handles, so macOS greys it (its menu
/// validation overrides `disabled`) and its key equivalent does nothing (P47).
pub fn build_menus(model: &[MenuGroup], cx: &App) -> Vec<Menu> {
    let modal = modal_open(cx);
    model
        .iter()
        .map(|group| Menu {
            name: tr_id(cx, group.title_id),
            items: group
                .items
                .iter()
                .filter_map(|entry| match *entry {
                    MenuEntry::Separator => Some(MenuItem::Separator),
                    MenuEntry::Action(id) => {
                        let (title_id, enabled) = action(id, cx)?;
                        let held = held(id, modal);
                        let action: Box<dyn Action> = if held {
                            Box::new(InertCommand { id: id.into() })
                        } else {
                            Box::new(RunCommand { id: id.into() })
                        };
                        Some(MenuItem::Action {
                            name: tr_id(cx, title_id),
                            action,
                            os_action: None,
                            // ## m5-t41
                            checked: checked(id, cx),
                            disabled: !enabled || held,
                        })
                    }
                })
                .collect(),
            disabled: false,
        })
        .collect()
}

/// The Windows/Linux in-window menu for `model`: the groups one after another, separated, with
/// labels and keys re-read on every render.
pub fn popup_items(model: &[MenuGroup], cx: &App) -> Vec<MenuItemSpec> {
    // ## m4b-demofix-4 (F18 fix round 1, M1)
    let shadowed = shadowed_keys(model, cx);
    let mut out: Vec<MenuItemSpec> = Vec::new();
    for group in model {
        if !out.is_empty() && !group.items.is_empty() {
            out.push(MenuItemSpec::separator());
        }
        for entry in &group.items {
            match *entry {
                MenuEntry::Separator => out.push(MenuItemSpec::separator()),
                MenuEntry::Action(id) => {
                    let Some((title_id, enabled)) = action(id, cx) else {
                        continue;
                    };
                    let mut item = MenuItemSpec::new(text_fn_id(title_id), id).disabled(!enabled);
                    // ## m5-t41
                    if checked(id, cx) {
                        item = item.checked(true);
                    }
                    if shortcut_label(cx, id).is_some() && !shadowed.contains(&id) {
                        let keys: TextFn = Rc::new(move |cx: &App| {
                            shortcut_label(cx, id).unwrap_or_default().into()
                        });
                        item = item.keys(keys);
                    }
                    out.push(item);
                }
            }
        }
    }
    out
}

// ## m4b-demofix-4 (F18 fix round 1, M1)
/// The items of `model` that show no key: their chord is another item's too, and it does not
/// run them now. Of the items sharing a chord, the first one enabled now keeps it (else the
/// first): Edit > Find and View > Focus connection filter are both Cmd/Ctrl+F, which runs Find
/// while an editor has the focus (the `Editor` context comes first) and the filter otherwise,
/// so each menu shows the key on the item it runs. The macOS menu bar is rebuilt when an
/// editor takes or loses the focus; the in-window menu decides as it opens.
pub fn shadowed_keys(model: &[MenuGroup], cx: &App) -> Vec<&'static str> {
    let mut by_chord: Vec<(String, Vec<&'static str>)> = Vec::new();
    for id in model
        .iter()
        .flat_map(|g| g.items.iter())
        .filter_map(|e| match *e {
            MenuEntry::Action(id) => Some(id),
            MenuEntry::Separator => None,
        })
    {
        let Some(label) = shortcut_label(cx, id) else {
            continue;
        };
        match by_chord.iter_mut().find(|(l, _)| *l == label) {
            Some((_, ids)) if !ids.contains(&id) => ids.push(id),
            Some(_) => {}
            None => by_chord.push((label, vec![id])),
        }
    }
    let mut out = Vec::new();
    for (_, ids) in by_chord.into_iter().filter(|(_, ids)| ids.len() > 1) {
        let keep = ids
            .iter()
            .copied()
            .find(|id| action(id, cx).is_some_and(|(_, enabled)| enabled))
            .unwrap_or(ids[0]);
        out.extend(ids.into_iter().filter(|id| *id != keep));
    }
    out
}

/// Room for an access key shown after a label, `(X)`, when the label has no usable letter.
const ACCESS_KEY_SUFFIX_PX: f32 = 24.0;

/// How wide the in-window menu of `items` draws: its widest row (label, gap, keys and the row
/// padding), the surface padding and borders, at least `MENU_MIN_WIDTH_PX`.
fn popup_width(items: &[MenuItemSpec], window: &Window, cx: &App) -> f32 {
    let t = Theme::get(cx).tokens;
    let ink = t.colors.text.to_hsla();
    let measure = |text: SharedString, style: &TypeStyle| -> f32 {
        let run = TextRun {
            len: text.len(),
            font: font_for(style),
            color: ink,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text, px(style.size_px), &[run], None);
        f32::from(line.width)
    };
    let widest = items
        .iter()
        .filter(|i| !i.separator)
        .map(|i| {
            let label = measure((i.label)(cx), &t.type_ramp.body);
            let keys = i
                .keys
                .as_ref()
                .map(|k| k(cx))
                .filter(|k| !k.is_empty())
                .map_or(0.0, |k| t.spacing.xl + measure(k, &t.type_ramp.mono_kbd));
            label + ACCESS_KEY_SUFFIX_PX + keys + 2.0 * t.spacing.lg
        })
        .fold(0.0, f32::max);
    // Surface padding (xs on each side) and its 1 px border.
    (widest + 2.0 * t.spacing.xs + 2.0).max(MENU_MIN_WIDTH_PX)
}

/// Where the in-window menu of `items` opens: under the title bar, its right edge `sm` inside
/// the window's right edge (the app-menu button is at the right end of the title bar), clamped
/// so the whole menu stays inside the window.
pub fn in_window_menu_anchor(items: &[MenuItemSpec], window: &Window, cx: &App) -> Point<Pixels> {
    let t = Theme::get(cx).tokens;
    let width = popup_width(items, window, cx);
    let x = (window.viewport_size().width - px(width + t.spacing.sm)).max(px(0.0));
    point(x, px(t.spacing.titlebar_height))
}

// ## m4b-tabdrag-1 fix round 1 (rerun finding): a long in-window menu shows a window of its
// rows and was as wide as the rows it drew, so it changed width while scrolling and could end
// short of the right edge its anchor was measured for (its widest row out of sight).
/// The in-window menu's width for `items`: its widest row, drawn or not (the width its anchor
/// is measured with); the menu is held at least that wide.
pub fn in_window_menu_width(items: &[MenuItemSpec], window: &Window, cx: &App) -> Pixels {
    px(popup_width(items, window, cx))
}

/// Interns chord texts: GPUI's `KeyBinding::new` takes `&'static str`, and the set of chords in
/// the keymap data is small and fixed.
fn intern(chord: String) -> &'static str {
    static CHORDS: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    let mut map = CHORDS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let map = map.get_or_insert_with(HashMap::new);
    if let Some(found) = map.get(&chord) {
        return found;
    }
    let leaked: &'static str = Box::leak(chord.clone().into_boxed_str());
    map.insert(chord, leaked);
    leaked
}

// ## m3a-t01b-seams
/// The Edit group's clipboard and select-all items get no key equivalent: Cmd/Ctrl-A/C/X/V
/// stay with whatever has the focus (a text input or the editor, through the dispatcher).
const NO_KEY_EQUIVALENT: [&str; 4] = [
    "editor.cut",
    "editor.copy",
    "editor.paste",
    "editor.select_all",
];

/// The GPUI bindings that label the menu items with their chords on the active keymap; an item
/// held back under a modal layer is labelled through its `InertCommand`.
fn menu_key_bindings(model: &[MenuGroup], cx: &App) -> Vec<KeyBinding> {
    let Some(active) = cx.try_global::<ActiveKeymap>() else {
        return Vec::new();
    };
    let modal = modal_open(cx);
    // ## m4b-demofix-4 (F18 fix round 1, M1)
    let shadowed = shadowed_keys(model, cx);
    let mut seen = Vec::new();
    model
        .iter()
        .flat_map(|g| g.items.iter())
        .filter_map(|entry| match *entry {
            MenuEntry::Action(id) => Some(id),
            MenuEntry::Separator => None,
        })
        .filter(|id| {
            let fresh = !seen.contains(id);
            seen.push(*id);
            fresh && !NO_KEY_EQUIVALENT.contains(id) && !shadowed.contains(id)
        })
        .filter_map(|id| {
            let binding = active
                .keymap
                .bindings_for(id, &active.layout)
                .into_iter()
                .next()?;
            let chord = intern(chord_string(&binding.chord));
            // Only chords GPUI can parse become key equivalents.
            if chord.split(' ').any(|k| Keystroke::parse(k).is_err()) {
                return None;
            }
            let id: SharedString = id.into();
            Some(if held(&id, modal) {
                KeyBinding::new(chord, InertCommand { id }, Some(MENU_KEY_CONTEXT))
            } else {
                KeyBinding::new(chord, RunCommand { id }, Some(MENU_KEY_CONTEXT))
            })
        })
        .collect()
}

/// Rebuilds the menus after a language or keymap change (F15): on macOS the menu bar and its
/// key equivalents; elsewhere no menu, since the in-window menu reads its labels when it
/// renders.
///
/// GPUI `KeyBinding`s are owned by this function: on every platform it clears every binding,
/// then on macOS binds only the menu key equivalents, under [`MENU_KEY_CONTEXT`]. Widgets and
/// later tasks must not call `bind_keys`; keys go through Hacivat's dispatcher (the key-capture
/// hook and the keymap data, R7).
// ## m5-t00a fix round 1 (m): idempotent. A rebuild that would install exactly what the last
// one did (the same menus, labels, enabled states and key equivalents, and no binding added
// since) changes nothing: GPUI's `clear_key_bindings` and `bind_keys` redraw every window, so
// an unchanged rebuild cost a frame of every window for nothing (and fed the two-window loop
// recorded in ADR 0007 `## m5-t00a`). Off macOS no menu bar is built and nothing is bound, so
// the bindings are cleared only when there are some.
pub fn rebuild(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        if cx.key_bindings().borrow().bindings().next().is_some() {
            cx.clear_key_bindings();
        }
        return;
    }
    let Some(reg) = cx.try_global::<ActionRegistry>() else {
        cx.clear_key_bindings();
        if cx.has_global::<MenusBuilt>() {
            cx.remove_global::<MenusBuilt>();
        }
        return;
    };
    let model = menu_model(reg);
    let bindings = menu_key_bindings(&model, cx);
    // ## m4b-keytrace (F30): the Quit item's key equivalent, and the layout it was read for.
    if crate::commands::key_trace::on() {
        let installed = bindings.iter().any(|b| {
            b.action()
                .as_any()
                .downcast_ref::<RunCommand>()
                .is_some_and(|r| r.id == QUIT_ACTION)
        });
        let (os_layout, os_name) = (
            cx.keyboard_layout().id().to_string(),
            cx.keyboard_layout().name().to_string(),
        );
        let (keymap_layout, quit_chord) = cx.try_global::<ActiveKeymap>().map_or_else(
            || (None, None),
            |a| {
                let chord = a
                    .keymap
                    .bindings_for(QUIT_ACTION, &a.layout)
                    .first()
                    .map(|b| chord_string(&b.chord));
                (Some(a.layout.0.clone()), chord)
            },
        );
        crate::commands::key_trace::ktrace!(
            "menus rebuilt: OS layout {os_layout:?} ({os_name:?}), keymap layout \
             {keymap_layout:?}, app.quit chord {quit_chord:?}, Quit item key equivalent \
             installed={installed}, modal={}, {} menu key equivalents",
            modal_open(cx),
            bindings.len()
        );
    }
    let menus = build_menus(&model, cx);
    // ## m5-t00a fix round 1 (m)
    let built = MenusBuilt {
        menus: menus_signature(&menus),
        bindings: bindings
            .iter()
            .map(|b| format!("{:?} {}", b.keystrokes(), command_of(b.action())))
            .collect(),
    };
    let unchanged = cx.try_global::<MenusBuilt>() == Some(&built)
        && cx.key_bindings().borrow().bindings().count() == built.bindings.len();
    if unchanged {
        return;
    }
    cx.set_global(built);
    cx.clear_key_bindings();
    cx.bind_keys(bindings);
    cx.set_menus(menus);
}

// ## m5-t00a fix round 1 (m)
/// What the last [`rebuild`] installed on macOS: the menus (names, commands, states) and the
/// key equivalents (keystrokes and commands).
#[derive(Debug, Clone, PartialEq, Eq)]
struct MenusBuilt {
    menus: Vec<String>,
    bindings: Vec<String>,
}

impl hacivat_ui_core::gpui_surface::Global for MenusBuilt {}

/// `menus` as lines: each menu's name, then each item's name, command and states.
fn menus_signature(menus: &[Menu]) -> Vec<String> {
    fn items(out: &mut Vec<String>, list: &[MenuItem]) {
        for item in list {
            match item {
                MenuItem::Separator => out.push("-".to_string()),
                MenuItem::Submenu(menu) => {
                    out.push(format!("> {}", menu.name));
                    items(out, &menu.items);
                    out.push("<".to_string());
                }
                MenuItem::SystemMenu(_) => out.push("system".to_string()),
                MenuItem::Action {
                    name,
                    action,
                    checked,
                    disabled,
                    ..
                } => out.push(format!(
                    "{name} {} {checked} {disabled}",
                    command_of(action.as_ref())
                )),
            }
        }
    }
    let mut out = Vec::new();
    for menu in menus {
        out.push(format!("# {} {}", menu.name, menu.disabled));
        items(&mut out, &menu.items);
    }
    out
}

/// The command a menu action or key equivalent carries (`inert:` while held under a modal).
fn command_of(action: &dyn Action) -> String {
    if let Some(run) = action.as_any().downcast_ref::<RunCommand>() {
        run.id.to_string()
    } else if let Some(inert) = action.as_any().downcast_ref::<InertCommand>() {
        format!("inert:{}", inert.id)
    } else {
        action.name().to_string()
    }
}
