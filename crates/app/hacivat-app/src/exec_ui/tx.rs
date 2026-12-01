//! The transaction state of a console (Task 33): the user transaction segment and its failed
//! form.
//!
//! - **Whose transaction (R-M3-27).** Only the user's (`TxOwner::User`) counts: Hacivat's own
//!   transaction around a PostgreSQL cursor and the read-only guard's are never offered to
//!   commit or roll back, and a session without a connection holds none (the T34 review's
//!   rule; `hacivat_exec::session_live`).
//! - **Commands.** `tx.commit` and `tx.rollback` (palette, context `Console`) send `Request::Tx`
//!   on the focused console's session and log `exec-tx-committed` / `exec-tx-rolled-back` in
//!   its output when the transaction ended. Commit is offered only on an open transaction, never
//!   on a failed one (R-M3-16 amended, P16): the session refuses it anyway
//!   (`Tx(FailedNeedsRollback)`, whose own sentence `exec-error-tx-failed` is shown).
//!
//! ## m4b-demofix-10 (PO demo F29)
//! - **Roll back where the refusal is told.** The Output line that says a statement was not
//!   sent because the transaction failed, the toast after a stop that failed it, and the toasts
//!   of a refused Commit carry a Roll back of their own. It is the badge's: the same guard (no
//!   answer while the session runs the user's request or a question of its run is open), the
//!   same command ([`end_tx`], which logs `exec-tx-rolled-back`); the badge asks for no
//!   confirmation, so neither does it.
//! - **One transaction's action** (fix round 1, I1-I3). Each is bound to the failed
//!   transaction it was raised for (`TxKey`: the session and the transaction's serial, a new
//!   one at every open and every end, `AND CHAIN` included). [`roll_back_failed`] sends
//!   nothing unless that transaction is still the console's failed one and nothing waits (the
//!   badge's rule, and also any request or cancel on the session and the console's run in
//!   flight), and sends `TxCommand::RollbackFailed`, which the session checks again when it
//!   takes it (`TxError::AlreadyEnded`, a refusal): an old line's or toast's action never ends
//!   a later transaction. The badge's and the palette's Roll back of a failed transaction go
//!   the same way. A refused press says why (M1).

use std::rc::Rc;

use hacivat_driver::TxStatus;
use hacivat_exec::{LogMsg, error_title_id, session_live};
use hacivat_l10n::ids;
use hacivat_session::session::{
    ExecError, Request, SessionHandle, SessionState, TxCommand, TxError, TxKey, TxOwner,
};
use hacivat_ui::actions::{ActionDef, ActionRegistry};
use hacivat_ui::text::TextFn;
use hacivat_ui::toast::{Toast, ToastAction, ToastKind, ToastQueue};
use hacivat_ui_core::gpui_surface::{App, Task, Window};

use crate::console::{ConsoleId, Consoles};
use crate::exec_ui::cancel::{CONSOLE, focused_console};
use crate::exec_ui::marks::message;
use crate::exec_ui::orchestrator::console_name;

/// The user's transaction on a console.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UserTx {
    /// The transaction failed: only a rollback ends it.
    pub failed: bool,
    pub statements: u32,
}

/// The user's open or failed transaction on `session`, if it holds one.
pub fn user_tx_of(session: &SessionHandle) -> Option<UserTx> {
    let snap = session.state().borrow().clone();
    if !session_live(&snap.state) || snap.tx.owner != TxOwner::User {
        return None;
    }
    match snap.tx.status {
        TxStatus::InTx => Some(UserTx {
            failed: false,
            statements: snap.tx.statements,
        }),
        TxStatus::Failed => Some(UserTx {
            failed: true,
            statements: snap.tx.statements,
        }),
        TxStatus::Idle => None,
    }
}

/// The user's transaction on console `console`.
pub fn user_tx(console: ConsoleId, cx: &App) -> Option<UserTx> {
    user_tx_of(Consoles::get(cx, console)?.session.as_ref()?)
}

// ## m4b-demofix-10 (PO demo F29; fix round 1, I1-I3, M1)

/// The user's failed transaction on `session` (its key: the session and the transaction's
/// serial), if it holds one.
pub fn failed_tx_key_of(session: &SessionHandle) -> Option<TxKey> {
    let snap = session.state().borrow().clone();
    if !session_live(&snap.state) {
        return None;
    }
    snap.tx.failed_user_tx(session.id())
}

/// The user's failed transaction on console `console`, read from its session.
pub fn failed_tx_key(console: ConsoleId, cx: &App) -> Option<TxKey> {
    failed_tx_key_of(Consoles::get(cx, console)?.session.as_ref()?)
}

/// What a Roll back raised for a failed transaction did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollbackPress {
    /// The rollback of that transaction was sent (the session checks it again when it takes
    /// the request, `TxCommand::RollbackFailed`).
    Sent,
    /// Nothing was sent: the session is busy (a request of any kind, a cancel), the console's
    /// run is in flight, or a question of the run is open.
    Waits,
    /// Nothing was sent: that transaction is no longer the console's failed one.
    Ended,
}

/// Whether a Roll back on console `console` must wait: the badge's rule (a question is open,
/// the session runs a request of the user's), and also while the session runs any request,
/// Hacivat's own included, or cancels one, and while the console's run is in flight.
pub fn rollback_waits(console: ConsoleId, cx: &App) -> bool {
    if answer_waits(console, cx) || crate::exec_ui::run_in_flight(console, cx) {
        return true;
    }
    Consoles::get(cx, console)
        .and_then(|s| s.session.as_ref())
        .is_some_and(|s| {
            matches!(
                s.state().borrow().state,
                SessionState::Busy { .. } | SessionState::Cancelling { .. }
            )
        })
}

/// Rolls back transaction `key` on console `console`, the badge's command for a failed
/// transaction: only while `key` is still the console's failed transaction and nothing waits,
/// and the session checks `key` again when it takes the request. A refusal says why in a
/// short toast (M1).
pub fn roll_back_failed(console: ConsoleId, key: TxKey, cx: &mut App) -> RollbackPress {
    let press = if failed_tx_key(console, cx) != Some(key) {
        RollbackPress::Ended
    } else if rollback_waits(console, cx) {
        RollbackPress::Waits
    } else {
        end_tx_with(
            console,
            TxCommand::RollbackFailed { serial: key.serial },
            cx,
        )
        .detach();
        RollbackPress::Sent
    };
    match press {
        RollbackPress::Sent => {}
        RollbackPress::Waits => say(cx, ToastKind::Info, ids::hv::TX_ROLLBACK_WAITS.id),
        RollbackPress::Ended => say(cx, ToastKind::Info, ids::hv::TX_ROLLBACK_ALREADY_ENDED.id),
    }
    press
}

/// A short toast with the message `id`.
fn say(cx: &mut App, kind: ToastKind, id: &'static str) {
    ToastQueue::push(cx, Toast::new(kind, crate::l10n_global::text_fn_id(id)));
}

/// The Roll back of a toast that says only a rollback ends transaction `key` (the badge's
/// words, `hv-tx-badge-rollback`); once `key` has ended it sends nothing and says so.
pub fn roll_back_toast_action(console: ConsoleId, key: TxKey) -> ToastAction {
    ToastAction {
        label: crate::l10n_global::text_fn_id(ids::hv::TX_BADGE_ROLLBACK.id),
        run: Rc::new(move |_window, cx| {
            roll_back_failed(console, key, cx);
        }),
    }
}

/// The toast of `exec-error-tx-failed` (a Commit the failed transaction refused), with the Roll
/// back of console `console`'s failed transaction when it holds one.
pub fn tx_failed_toast(console: ConsoleId, cx: &App) -> Toast {
    let mut toast = Toast::new(
        ToastKind::Error,
        crate::l10n_global::text_fn_id("exec-error-tx-failed"),
    );
    if let Some(key) = failed_tx_key(console, cx) {
        toast.actions = vec![roll_back_toast_action(console, key)];
    }
    toast
}

// ## m3b-t22-tx-ui (named exception, review I3): the palette's Commit and Roll back wait
// as the badge's do: never while the console's session runs the user's request or a question
// of its run is open (T11 I1, T19 carry 3).
fn answer_waits(console: ConsoleId, cx: &App) -> bool {
    crate::console::tx_badge::answer_waits(console, cx)
}

fn can_commit(cx: &App) -> bool {
    focused_console(cx)
        .filter(|c| !answer_waits(*c, cx))
        .and_then(|c| user_tx(c, cx))
        .is_some_and(|t| !t.failed)
}

fn can_roll_back(cx: &App) -> bool {
    focused_console(cx)
        .filter(|c| !answer_waits(*c, cx))
        .and_then(|c| user_tx(c, cx))
        .is_some()
}

/// Ends console `console`'s user transaction (`commit`, else roll back). The task answers
/// whether the transaction ended: the session answered without an error and holds no user
/// transaction any more. The console's output says so; a failure is a toast.
pub fn end_tx(console: ConsoleId, commit: bool, cx: &mut App) -> Task<bool> {
    let command = if commit {
        TxCommand::Commit
    } else {
        TxCommand::Rollback
    };
    end_tx_with(console, command, cx)
}

// ## m4b-demofix-10 fix round 1 (I3)
/// [`end_tx`] with `command` (`Commit`, `Rollback` or `RollbackFailed`). A `RollbackFailed`
/// the session refused because its transaction had ended (`TxError::AlreadyEnded`) says so in
/// a short note: nothing failed and nothing was sent.
fn end_tx_with(console: ConsoleId, command: TxCommand, cx: &mut App) -> Task<bool> {
    let Some(state) = Consoles::get(cx, console).cloned() else {
        return Task::ready(false);
    };
    let Some(session) = state.session.clone() else {
        return Task::ready(false);
    };
    let commit = command == TxCommand::Commit;
    let ticket = session.submit(Request::Tx(command));
    let log = state.log.clone();
    let results = state.results.clone();
    let name = console_name(cx, console);
    cx.spawn(async move |cx| {
        let reply = ticket.reply.await;
        // Ended: the session answered without an error, and the connection's transaction
        // status after it is idle (the reply's own, never a guess from a later snapshot).
        let (error, ended): (Option<ExecError>, bool) = match &reply {
            Ok(Ok(summary)) => (None, summary.tx == TxStatus::Idle),
            Ok(Err(e)) => (Some(e.clone()), false),
            Err(_) => (
                Some(ExecError::of(
                    hacivat_session::session::ExecErrorKind::NotConnected,
                )),
                false,
            ),
        };
        // ## m4-t27-refresh-ui (review m-5): the status after a failed end.
        let idle_after = session.state().borrow().tx.status == TxStatus::Idle;
        drop(session);
        cx.update(|cx| {
            // ## m4b-demofix-10 fix round 1 (I3): a refusal, not a failure.
            if matches!(
                &error,
                Some(e) if e.kind
                    == hacivat_session::session::ExecErrorKind::Tx(TxError::AlreadyEnded)
            ) {
                say(cx, ToastKind::Info, ids::hv::TX_ROLLBACK_ALREADY_ENDED.id);
                return;
            }
            // ## m4-t27-refresh-ui (named exception, T21 carry): the refresh coordinator learns
            // the transaction ended (a commit whose answer was lost may have committed).
            let lost = matches!(
                &error,
                Some(e) if matches!(
                    e.kind,
                    hacivat_session::session::ExecErrorKind::NotConnected
                        | hacivat_session::session::ExecErrorKind::ConnectionLost { .. }
                )
            );
            let outcome = match (ended, commit) {
                (true, true) => Some(hacivat_session::session::TxOutcome::Committed),
                (true, false) => Some(hacivat_session::session::TxOutcome::RolledBack),
                (false, true) if lost => Some(hacivat_session::session::TxOutcome::Unknown),
                (false, false) if lost => Some(hacivat_session::session::TxOutcome::RolledBack),
                // Review m-5: a COMMIT the server refused (a deferred constraint, a
                // serialization failure) ended the transaction anyway; what it holds is not
                // known, so it is refreshed (Always) or marked stale (Ask, Never), never kept
                // waiting for a COMMIT that will not come.
                (false, _) if error.is_some() && idle_after => {
                    Some(hacivat_session::session::TxOutcome::Unknown)
                }
                _ => None,
            };
            if let Some(outcome) = outcome {
                crate::explorer::refresh_prompt::tx_ended(console, outcome, cx);
            }
            if ended {
                log.append(
                    if commit {
                        LogMsg::TxCommitted
                    } else {
                        LogMsg::TxRolledBack
                    },
                    None,
                    None,
                );
                if let Some(results) = results {
                    results.update(cx, |r, cx| r.note_output(cx));
                }
                return;
            }
            // Why it did not end: the session's own sentence (a failed transaction takes only
            // a rollback, `exec-error-tx-failed`), then that nothing was closed.
            if let Some(e) = &error {
                // ## m4b-demofix-10 (PO demo F29): a failed transaction's refusal carries its
                // Roll back.
                let toast = if matches!(
                    e.kind,
                    hacivat_session::session::ExecErrorKind::Tx(TxError::FailedNeedsRollback)
                ) {
                    tx_failed_toast(console, cx)
                } else {
                    let id = error_title_id(&e.kind);
                    Toast::new(ToastKind::Error, crate::l10n_global::text_fn_id(id))
                };
                ToastQueue::push(cx, toast);
            }
            let text: TextFn = Rc::new(move |cx: &App| {
                message(
                    cx,
                    "hv-tx-end-failed",
                    vec![("name", hacivat_l10n::ArgValue::Text(name.clone()))],
                )
            });
            ToastQueue::push(cx, Toast::new(ToastKind::Error, text));
        });
        ended
    })
}

fn run_commit(_window: &mut Window, cx: &mut App) {
    if let Some(console) = focused_console(cx)
        .filter(|c| !answer_waits(*c, cx) && user_tx(*c, cx).is_some_and(|t| !t.failed))
    {
        end_tx(console, true, cx).detach();
    }
}

fn run_roll_back(_window: &mut Window, cx: &mut App) {
    if let Some(console) =
        focused_console(cx).filter(|c| !answer_waits(*c, cx) && user_tx(*c, cx).is_some())
    {
        // ## m4b-demofix-10 fix round 1 (I3): a failed transaction is rolled back by its key.
        match failed_tx_key(console, cx) {
            Some(key) => {
                roll_back_failed(console, key, cx);
            }
            None => end_tx(console, false, cx).detach(),
        }
    }
}

/// Registers `tx.commit` and `tx.rollback`.
pub(crate) fn register(cx: &mut App) {
    let reg = cx.default_global::<ActionRegistry>();
    let _ = reg.register(ActionDef {
        id: "tx.commit",
        title_id: "hv-cmd-tx-commit",
        context: CONSOLE,
        run: Rc::new(run_commit),
        enabled: can_commit,
    });
    let _ = reg.register(ActionDef {
        id: "tx.rollback",
        title_id: "hv-cmd-tx-rollback",
        context: CONSOLE,
        run: Rc::new(run_roll_back),
        enabled: can_roll_back,
    });
}
