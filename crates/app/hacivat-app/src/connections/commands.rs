//! The connection commands: new, paste URL, connect, edit, duplicate, copy URL, delete, context menu (R20, Task 18).
//!
//! Every command is in the palette; the keymap binds the explorer ones in the `Explorer`
//! context (Task 1's data) and only `connection.new` is in the native File menu (P18). The
//! explorer commands act on the selected profile. The capsule's Retry and "unencrypted"
//! segments have commands too (their keyboard path), and `workspace.focus_notification` moves
//! the focus to the newest sticky toast.
//!
//! A write the store refuses shows why: a read-only store (P29) explains itself with
//! `hv-conn-store-read-only`, any other failure with a toast.

use std::rc::Rc;
use std::sync::Arc;

use hacivat_l10n::{Text, ids};
use hacivat_proto::ProfileId;
use hacivat_session::LiveState;
use hacivat_session::profile::{Profile, copy_url};
use hacivat_ui::actions::{ActionDef, ActionFn, ActionRegistry};
use hacivat_ui::toast::{self, Toast, ToastKind, ToastQueue};
use hacivat_ui_core::gpui_surface::{App, ClipboardItem, SharedString, Window};

use crate::commands::reasons;
use crate::connections::capsule;
use crate::connections::delete;
use crate::connections::dialog::{DialogMode, open_connection_dialog};
use crate::connections::explorer;
use crate::connections::import;
use crate::connections::live::note_started;
use crate::connections::model::{ConnectionsModel, SaveError};
use crate::l10n_global::{text_fn, tr};

/// The key context of the explorer commands.
const EXPLORER: &str = "Explorer";
/// The key context of the workspace-wide commands.
const WORKSPACE: &str = "Workspace";

fn has_model(cx: &App) -> bool {
    cx.has_global::<ConnectionsModel>()
}

fn has_selection(cx: &App) -> bool {
    selected(cx).is_some()
}

/// The store can be written (P29): the mutating commands are disabled otherwise.
fn writable(cx: &App) -> bool {
    cx.try_global::<ConnectionsModel>()
        .is_some_and(|m| !m.store_read_only())
}

fn can_add(cx: &App) -> bool {
    has_model(cx) && writable(cx)
}

fn can_change_selection(cx: &App) -> bool {
    has_selection(cx) && writable(cx)
}

fn always(_: &App) -> bool {
    true
}

/// The selected profile, while its row is visible (a filtered-out row is never acted on).
fn selected(cx: &App) -> Option<Arc<Profile>> {
    let m = cx.try_global::<ConnectionsModel>()?;
    let id = m.selected().filter(|id| explorer::is_visible(cx, *id))?;
    // ## xtb-fr1 (m7): with an explorer, only the profile of the tree's cursor row (the
    // cursor on a header acts on no connection).
    if explorer::cursor_profile(cx).is_some_and(|owner| owner != Some(id)) {
        return None;
    }
    m.get(id)
}

fn on_selected(f: fn(Arc<Profile>, &mut Window, &mut App)) -> ActionFn {
    Rc::new(move |window, cx| {
        if let Some(p) = selected(cx) {
            f(p, window, cx);
        }
    })
}

/// Registers the connection commands (one line in `connections::install`). An ID already
/// registered keeps its first definition.
pub fn register(cx: &mut App) {
    type Def = (
        &'static str,
        &'static str,
        &'static str,
        ActionFn,
        fn(&App) -> bool,
    );
    let defs: Vec<Def> = vec![
        (
            "connection.new",
            ids::hv::CMD_CONNECTION_NEW.id,
            WORKSPACE,
            Rc::new(|window, cx| open_connection_dialog(DialogMode::New, window, cx)),
            can_add,
        ),
        (
            "connection.paste_url",
            ids::hv::CMD_CONNECTION_PASTE_URL.id,
            WORKSPACE,
            Rc::new(paste_url),
            can_add,
        ),
        (
            "connection.toggle_connect",
            ids::hv::CMD_CONNECTION_TOGGLE_CONNECT.id,
            EXPLORER,
            on_selected(|p, _, cx| toggle_connect(p.id, cx)),
            has_selection,
        ),
        // ## xtb-t1-commands: Connect and Disconnect apart (toolbar, menu, palette), the
        // double-click and Enter rule, and the New ▾ menu.
        (
            "connection.connect",
            "hv-cmd-connection-connect",
            EXPLORER,
            on_selected(|p, _, cx| connect(p.id, cx)),
            can_connect,
        ),
        (
            "connection.disconnect",
            "hv-cmd-connection-disconnect",
            EXPLORER,
            on_selected(|p, _, cx| disconnect(p.id, cx)),
            can_disconnect,
        ),
        (
            "connection.open",
            "hv-cmd-connection-open",
            EXPLORER,
            on_selected(|p, window, cx| open_profile(p.id, window, cx)),
            has_selection,
        ),
        (
            "connection.new_menu",
            "hv-cmd-connection-new-menu",
            WORKSPACE,
            Rc::new(|window, cx| explorer::open_new_menu(None, window, cx)),
            can_add,
        ),
        (
            "connection.edit",
            ids::hv::CMD_CONNECTION_EDIT.id,
            EXPLORER,
            on_selected(|p, window, cx| open_connection_dialog(DialogMode::Edit(p.id), window, cx)),
            can_change_selection,
        ),
        (
            "connection.duplicate",
            ids::hv::CMD_CONNECTION_DUPLICATE.id,
            EXPLORER,
            on_selected(|p, _, cx| duplicate(p.id, cx)),
            can_change_selection,
        ),
        (
            "connection.copy_url",
            ids::hv::CMD_CONNECTION_COPY_URL.id,
            EXPLORER,
            on_selected(|p, _, cx| copy_as_url(&p, cx)),
            has_selection,
        ),
        (
            "connection.delete",
            ids::hv::CMD_CONNECTION_DELETE.id,
            EXPLORER,
            on_selected(|p, window, cx| delete::confirm(p.id, window, cx)),
            can_change_selection,
        ),
        // ## m4-t32-shots (named exception; PO R-W5-14 b)
        (
            "connection.clear_history",
            "hv-cmd-connection-clear-history",
            EXPLORER,
            on_selected(|p, _, cx| crate::history::clear::ask(p.id, cx)),
            |cx| crate::history::clear::can_clear(selected(cx).map(|p| p.id), cx),
        ),
        (
            "connection.context_menu",
            ids::hv::CMD_CONNECTION_CONTEXT_MENU.id,
            EXPLORER,
            Rc::new(|window, cx| explorer::open_context_menu(None, window, cx)),
            has_selection,
        ),
        (
            "connection.import_pg_service",
            ids::hv::CMD_CONNECTION_IMPORT_PG_SERVICE.id,
            WORKSPACE,
            Rc::new(import::open),
            can_add,
        ),
        (
            "connection.retry",
            ids::hv::CMD_CONNECTION_RETRY.id,
            WORKSPACE,
            Rc::new(|_, cx| capsule::retry(cx)),
            capsule::can_retry,
        ),
        (
            "connection.explain_unencrypted",
            ids::hv::CMD_CONNECTION_EXPLAIN_UNENCRYPTED.id,
            WORKSPACE,
            Rc::new(capsule::explain_unencrypted_from_keyboard),
            capsule::has_unencrypted,
        ),
        (
            "workspace.focus_notification",
            ids::hv::CMD_WORKSPACE_FOCUS_NOTIFICATION.id,
            WORKSPACE,
            Rc::new(|window, cx| {
                // ## m3c-t33-find (named exception; NOTES M3c cross-cutting 7): an open find
                // bar comes first (find bar → error bar → toasts → editor).
                if crate::console::find_bar::focus_cycle(window, cx) {
                    return;
                }
                // ## m3b-t23-escalation (named exception; design/m3b-safe M6): with an
                // error-policy bar the first F6 enters the bar, the next the toasts.
                if crate::exec_ui::error_bar::focus_cycle(window, cx) {
                    return;
                }
                toast::focus_newest_sticky(window, cx);
            }),
            always,
        ),
    ];
    let reg = cx.default_global::<ActionRegistry>();
    for (id, title_id, context, run, enabled) in defs {
        let _ = reg.register(ActionDef {
            id,
            title_id,
            context,
            run,
            enabled,
        });
    }
    // ## xtb-t1-commands
    let reasons: [(&'static str, reasons::ReasonFn); 11] = [
        ("connection.connect", connect_reason),
        ("connection.disconnect", disconnect_reason),
        ("connection.open", selection_reason),
        ("connection.new_menu", read_only_reason),
        ("connection.new", read_only_reason),
        ("connection.paste_url", read_only_reason),
        ("connection.import_pg_service", read_only_reason),
        ("connection.edit", read_only_reason),
        ("connection.duplicate", read_only_reason),
        ("connection.delete", read_only_reason),
        ("connection.copy_url", selection_reason),
    ];
    for (id, reason) in reasons {
        reasons::register(id, reason, cx);
    }
}

/// A new connection prefilled from the clipboard's text (`connection.paste_url`).
fn paste_url(window: &mut Window, cx: &mut App) {
    let text = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    open_connection_dialog(DialogMode::NewFromText(text), window, cx);
}

/// Connects `id`, or disconnects (cancels) it when it is connected (or connecting). Never
/// opens a console (## xtb-t1-commands: DEMO-1 is retired, ruling R-EX-1).
pub fn toggle_connect(id: ProfileId, cx: &mut App) {
    // The manager's state, not the mirror (which may lag by one change).
    match cx.global::<ConnectionsModel>().manager().state(id) {
        LiveState::Disconnected | LiveState::Failed(_) | LiveState::Lost { .. } => connect(id, cx),
        LiveState::Connected(_) | LiveState::Connecting(_) | LiveState::Reconnecting { .. } => {
            disconnect(id, cx)
        }
    }
}

// ## xtb-t1-commands
/// Connects `id` when it is disconnected, failed or lost; any other state is left alone. Never
/// opens a console (spec: Intent).
pub fn connect(id: ProfileId, cx: &mut App) {
    if matches!(
        cx.global::<ConnectionsModel>().manager().state(id),
        LiveState::Disconnected | LiveState::Failed(_) | LiveState::Lost { .. }
    ) {
        note_started(cx, id);
        ConnectionsModel::connect(cx, id, None);
    }
}

/// Disconnects `id` when it is connected or reconnecting, or cancels its connect when it is
/// connecting (Review Focus 1); a disconnected profile is left alone.
pub fn disconnect(id: ProfileId, cx: &mut App) {
    let state = cx.global::<ConnectionsModel>().manager().state(id);
    // ## m3a-t32-console (fix round 1, C2; named exception): a disconnect closes the
    // profile's sessions with a rollback, so a console holding the user's open transaction
    // asks first (Task 33's prompt); the disconnect runs again after Commit or Roll back.
    if matches!(
        state,
        LiveState::Connected(_) | LiveState::Reconnecting { .. }
    ) && crate::console::view::release_refused(cx, id, move |cx| disconnect(id, cx))
    {
        return;
    }
    match state {
        // ## m2b-t01-interfaces: stopping a reconnect is a disconnect (Task 22 refines it).
        LiveState::Connected(_) | LiveState::Reconnecting { .. } => {
            ConnectionsModel::disconnect(cx, id);
        }
        LiveState::Connecting(_) => ConnectionsModel::cancel_connect(cx, id),
        LiveState::Disconnected | LiveState::Failed(_) | LiveState::Lost { .. } => {}
    }
}

/// The double-click and Enter rule on a profile row (spec): a disconnected (failed, lost)
/// profile connects and its row expands; in any other state the row only toggles. Never
/// disconnects, never cancels a connect, never opens a console.
pub fn open_profile(id: ProfileId, _window: &mut Window, cx: &mut App) {
    let state = cx.global::<ConnectionsModel>().manager().state(id);
    let idle = matches!(
        state,
        LiveState::Disconnected | LiveState::Failed(_) | LiveState::Lost { .. }
    );
    if idle {
        connect(id, cx);
    }
    let Some(tree) = explorer::tree(cx) else {
        return;
    };
    let key = crate::explorer::adapter::profile_key(id);
    tree.update(cx, |t, cx| {
        let open = idle || !t.is_expanded(key);
        t.set_expanded(key, open, cx);
    });
}

/// The selected profile's state (the manager's), while its row is visible.
fn selected_state(cx: &App) -> Option<LiveState> {
    let p = selected(cx)?;
    Some(cx.global::<ConnectionsModel>().manager().state(p.id))
}

fn can_connect(cx: &App) -> bool {
    matches!(
        selected_state(cx),
        Some(LiveState::Disconnected | LiveState::Failed(_) | LiveState::Lost { .. })
    )
}

fn can_disconnect(cx: &App) -> bool {
    matches!(
        selected_state(cx),
        Some(LiveState::Connected(_) | LiveState::Connecting(_) | LiveState::Reconnecting { .. })
    )
}

fn connect_reason(cx: &App) -> Option<SharedString> {
    let id = match selected_state(cx) {
        None => "hv-reason-select-connection",
        Some(LiveState::Connecting(_) | LiveState::Reconnecting { .. }) => "hv-reason-connecting",
        Some(LiveState::Connected(_)) => "hv-reason-already-connected",
        Some(_) => return None,
    };
    Some(reasons::fixed(id, cx))
}

fn disconnect_reason(cx: &App) -> Option<SharedString> {
    let id = match selected_state(cx) {
        None => "hv-reason-select-connection",
        Some(_) => "hv-reason-not-connected",
    };
    Some(reasons::fixed(id, cx))
}

/// The mutating commands: a read-only store first (Review Focus 2), else no selection.
fn read_only_reason(cx: &App) -> Option<SharedString> {
    if has_model(cx) && !writable(cx) {
        return Some(reasons::fixed("hv-reason-store-read-only", cx));
    }
    selection_reason(cx)
}

fn selection_reason(cx: &App) -> Option<SharedString> {
    (!has_selection(cx)).then(|| reasons::fixed("hv-reason-select-connection", cx))
}
// ## xtb-t1-commands

/// Shows why a profile write failed (P29 and the T12 note): the read-only store explains
/// itself; a deleted profile needs no word.
pub fn show_save_error(error: &SaveError, cx: &mut App) {
    let id = match error {
        SaveError::StoreReadOnly => ids::hv::CONN_STORE_READ_ONLY,
        // ## m2a-t21-shots: the dialog's and the fixes' save-error texts.
        SaveError::Io(_) => ids::hv::CONN_FIX_SAVE_FAILED,
        SaveError::Secret(_) => ids::hv::CONN_DLG_SAVE_SECRET,
        SaveError::NotFound => return,
        // ## m2b-t21-prompts (fix round 1): nothing changed, and why.
        SaveError::Unchanged(_) => ids::hv::CONN_SAVE_UNCHANGED,
    };
    let kind = if *error == SaveError::StoreReadOnly {
        ToastKind::Info
    } else {
        ToastKind::Error
    };
    ToastQueue::push(cx, Toast::new(kind, text_fn(id)));
}

/// Whether the store is read-only; if so, says why (P29).
pub fn refuse_read_only(cx: &mut App) -> bool {
    let read_only = cx
        .try_global::<ConnectionsModel>()
        .is_some_and(ConnectionsModel::store_read_only);
    if read_only {
        show_save_error(&SaveError::StoreReadOnly, cx);
    }
    read_only
}

fn duplicate(id: ProfileId, cx: &mut App) {
    if refuse_read_only(cx) {
        return;
    }
    let task = ConnectionsModel::duplicate(cx, id);
    cx.spawn(async move |cx| {
        if let Err(e) = task.await {
            cx.update(|cx| show_save_error(&e, cx));
        }
    })
    .detach();
}

/// Copy as URL: the URL without the password on the clipboard, and a toast that says so.
fn copy_as_url(p: &Profile, cx: &mut App) {
    let Ok(copied) = copy_url(p) else {
        return;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(copied.url));
    let mut toast = Toast::new(
        ToastKind::Info,
        if copied.omitted_password {
            text_fn(ids::hv::CONN_TOAST_NOPW)
        } else {
            Rc::new(|_: &App| Default::default())
        },
    );
    toast.title = Some(text_fn(ids::hv::CONN_TOAST_COPIED));
    ToastQueue::push(cx, toast);
}

/// The toast after a delete.
pub fn toast_deleted(name: String, cx: &mut App) {
    let text = Rc::new(move |cx: &App| {
        tr(
            cx,
            ids::hv::CONN_TOAST_DELETED,
            ids::hv::HvConnToastDeleted {
                name: Text(name.clone()),
            },
        )
    });
    ToastQueue::push(cx, Toast::new(ToastKind::Info, text));
}
