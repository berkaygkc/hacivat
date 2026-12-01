//! ## xtb-t1-commands: why a command is disabled, and the helpers every surface builds its
//! rows from (the explorer toolbar, the connection and object menus).
//!
//! `ActionDef` has no reason field; this table maps a command ID to a function that renders
//! the reason it cannot run now. Every surface reads the same `enabled` function (the
//! registry's), the same reason and the same shortcut ([`shortcut_label`]), so a toolbar
//! button, a menu row and the palette never disagree (spec: "Commands first").

use std::collections::HashMap;
use std::rc::Rc;

use hacivat_l10n::ArgValue;
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::menu::MenuItemSpec;
use hacivat_ui::text::TextFn;
use hacivat_ui_core::gpui_surface::{App, Global, SharedString};

use crate::l10n_global::tr_id;
use crate::shell::keymap_state::shortcut_label;

/// Renders why a command cannot run now (`None`: no reason to give).
pub type ReasonFn = fn(&App) -> Option<SharedString>;

/// The reasons, by command ID.
#[derive(Default)]
struct Reasons(HashMap<&'static str, ReasonFn>);

impl Global for Reasons {}

/// Registers `id`'s reason (a later registration replaces an earlier one).
pub fn register(id: &'static str, reason: ReasonFn, cx: &mut App) {
    cx.default_global::<Reasons>().0.insert(id, reason);
}

/// Whether the registered command `id` is enabled now (`false` when it is not registered).
pub fn is_enabled(id: &str, cx: &App) -> bool {
    cx.try_global::<ActionRegistry>()
        .and_then(|r| r.get(id))
        .is_some_and(|d| (d.enabled)(cx))
}

/// Why `id` cannot run now: `None` while it is enabled, or when it has no reason registered.
pub fn disabled_reason(id: &str, cx: &App) -> Option<SharedString> {
    if is_enabled(id, cx) {
        return None;
    }
    let reason = *cx.try_global::<Reasons>()?.0.get(id)?;
    reason(cx)
}

/// The command's title in the UI language (its `title_id`), or the ID when it is unknown.
pub fn command_title(id: &str, cx: &App) -> SharedString {
    match cx.try_global::<ActionRegistry>().and_then(|r| r.get(id)) {
        Some(def) => tr_id(cx, def.title_id),
        None => SharedString::from(id.to_string()),
    }
}

/// A menu row running `id`: disabled while the command is, with its reason as the row's hint
/// (ruling R-EX-5) and its shortcut in the keys column.
pub fn command_item(label: TextFn, id: &'static str, cx: &App) -> MenuItemSpec {
    let enabled = is_enabled(id, cx);
    let mut item = MenuItemSpec::new(label, id).disabled(!enabled);
    if shortcut_label(cx, id).is_some() {
        let keys: TextFn =
            Rc::new(move |cx: &App| shortcut_label(cx, id).unwrap_or_default().into());
        item = item.keys(keys);
    }
    if !enabled && disabled_reason(id, cx).is_some() {
        let hint: TextFn = Rc::new(move |cx: &App| disabled_reason(id, cx).unwrap_or_default());
        item = item.hint(hint);
    }
    item
}

/// A toolbar tooltip for `id`: "Title (⇧⌘L)" while it can run (the chord when it has one), or
/// "Title: reason" while it cannot.
pub fn command_tip(id: &'static str, cx: &App) -> SharedString {
    let name = command_title(id, cx);
    if let Some(reason) = disabled_reason(id, cx) {
        return crate::explorer::live::text(
            cx,
            "hv-tool-tip-disabled",
            vec![
                ("name", ArgValue::Text(name.to_string())),
                ("reason", ArgValue::Text(reason.to_string())),
            ],
        );
    }
    match shortcut_label(cx, id) {
        Some(keys) => crate::explorer::live::text(
            cx,
            "hv-tool-tip-keys",
            vec![
                ("name", ArgValue::Text(name.to_string())),
                ("keys", ArgValue::Text(keys)),
            ],
        ),
        None => name,
    }
}

/// A reason that is a Fluent message with no arguments.
pub fn fixed(id: &'static str, cx: &App) -> SharedString {
    tr_id(cx, id)
}
