//! M3a Task 32: the console host. Binding (R-M3-37), the editor tab and its toolbar, production
//! decor and the read-only rule (R-M3-6), sessions per console and the waiting state (R-M3-43),
//! autosave and restore (R-M3-49), the editor status segment (R-M3-11), the editor commands and
//! the Edit menu. Every console here is the real host's (FakeDriver connections through the
//! real pipeline); every wait is on a condition.

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Entity, Focusable as _, TestAppContext, VisualContext as _, VisualTestContext};
use hacivat_app::connections::ConnectionsModel;
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::shell::{ShellHooks, TabKind};
use hacivat_driver::fake::FakeDriver;
use hacivat_proto::{DbmsKind, EnvTag, ProfileId};
use hacivat_session::LiveState;
use hacivat_session::session::SessionHandle;
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui_editor::{EditorEvent, EditorView, ExecAt, ExecRequest};
use support::*;

/// The platform's primary modifier with `key` (`cmd-t` on macOS, `ctrl-t` elsewhere).
fn primary(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-{key}")
    } else {
        format!("ctrl-{key}")
    }
}

/// A PostgreSQL fake that tracks transactions and answers Task 33's SQL-context probe on
/// read-write sessions (an exec) and read-only ones (a typed query), so consoles connect and
/// read their context as against a server.
fn pg_fake() -> FakeDriver {
    answers_probe(FakeDriver::new(DbmsKind::Postgres).tracks_transactions())
}

/// A shell whose PostgreSQL connections go to a FakeDriver, with profile `name` (`env`).
fn shell_with_profile(
    cx: &mut TestAppContext,
    name: &str,
    env: Option<EnvTag>,
    max_connections: u8,
) -> &'static mut VisualTestContext {
    let vcx = shell_with_fake(cx, "en", pg_fake());
    let mut p = test_profile(name, env, "10.0.0.7");
    p.max_connections = max_connections;
    add_profile(vcx, p);
    vcx
}

fn connect_and_wait(vcx: &VisualTestContext, name: &str) {
    connect(vcx, name);
    wait_until(vcx, &format!("{name} to connect"), |vcx| {
        let state = live(vcx, name);
        assert!(
            !matches!(state, LiveState::Failed(_)),
            "{name} failed to connect: {state:?}"
        );
        matches!(state, LiveState::Connected(_))
    });
}

fn activate(vcx: &VisualTestContext) {
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
}

/// The console of the focused pane's active tab.
fn active_console(vcx: &VisualTestContext) -> Option<ConsoleId> {
    let tab = with_ws(vcx, |ws, _, _| ws.active_tab())?;
    vcx.cx.read(|cx| Consoles::by_tab(cx, tab))
}

/// Waits until the active tab has a console with an editor; its ID.
fn wait_active_console(vcx: &VisualTestContext) -> ConsoleId {
    wait_until(vcx, "the active tab's console", |vcx| {
        active_console(vcx).is_some()
    });
    active_console(vcx).expect("a console")
}

fn editor_of(vcx: &VisualTestContext, id: ConsoleId) -> Entity<EditorView> {
    vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console's editor")
    })
}

fn session_of(vcx: &VisualTestContext, id: ConsoleId) -> Option<SessionHandle> {
    vcx.cx
        .read(|cx| Consoles::get(cx, id).and_then(|s| s.session.clone()))
}

fn wait_session(vcx: &VisualTestContext, id: ConsoleId) -> SessionHandle {
    wait_until(vcx, "the console's session", |vcx| {
        session_of(vcx, id).is_some()
    });
    session_of(vcx, id).expect("a session")
}

/// Every text the last frame drew, joined.
// ## m4-t33d (T33 flaky3 follow-up): a frame that renders every view (`full_frame` strips the
// isolation marks).
fn frame_text(vcx: &VisualTestContext) -> String {
    full_frame(vcx)
        .into_iter()
        .map(|r| r.text.to_string())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn focus_editor(vcx: &VisualTestContext, editor: &Entity<EditorView>) {
    let handle = vcx.cx.read(|cx| editor.focus_handle(cx));
    in_window(vcx, |window, cx| window.focus(&handle, cx));
    vcx.run_until_parked();
}

fn editor_focused(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> bool {
    let handle = vcx.cx.read(|cx| editor.focus_handle(cx));
    in_window(vcx, |window, _| handle.is_focused(window))
}

/// Records the editor's Run requests.
fn record_runs(
    vcx: &VisualTestContext,
    editor: &Entity<EditorView>,
) -> Rc<RefCell<Vec<ExecRequest>>> {
    let seen: Rc<RefCell<Vec<ExecRequest>>> = Rc::default();
    let sink = seen.clone();
    vcx.cx.update(|cx| {
        cx.subscribe(editor, move |_, event: &EditorEvent, _| {
            if let EditorEvent::ExecuteRequested(r) = event {
                sink.borrow_mut().push(r.clone());
            }
        })
        .detach();
    });
    seen
}

fn text(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> String {
    vcx.cx
        .read(|cx| editor.read(cx).snapshot().buffer.to_string())
}

fn tab_titles(vcx: &VisualTestContext) -> Vec<String> {
    let ws = workspace(vcx);
    let tabs = vcx.cx.read(|cx| {
        let ws = ws.read(cx);
        let (panes, _) = ws.layout();
        panes
            .leaves()
            .into_iter()
            .flat_map(|p| panes.panes[&p].tabs.clone())
            .collect::<Vec<_>>()
    });
    let hook = vcx
        .cx
        .read(|cx| cx.global::<ShellHooks>().tab_decor.clone())
        .expect("the decor hook");
    tabs.into_iter()
        .map(|tab| {
            vcx.cx.read(|cx| {
                hook(tab, cx)
                    .title
                    .map(|t| t.to_string().replace(['\u{2068}', '\u{2069}'], ""))
                    .unwrap_or_else(|| ws.read(cx).tab_title(tab, cx).to_string())
            })
        })
        .collect()
}

// ---- binding ---------------------------------------------------------------------------------

#[gpui::test]
fn unbound_console_shows_the_m2_home_and_binds_on_first_connect(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    let markers = rendered_markers(vcx);
    assert!(
        markers.iter().any(|m| m == "home-title"),
        "an unbound console is the M2 home: {markers:?}"
    );
    assert_eq!(active_console(vcx), None);

    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    let pid = profile_id(vcx, "orders-dev");
    // The binding is the tab's (saved with the layout).
    assert!(matches!(
        with_ws(vcx, |ws, _, _| ws.active_tab_kind()),
        Some(TabKind::Console {
            n: 1,
            profile: Some(p)
        }) if p == pid
    ));
    // The first console of a profile uses its default session.
    let session = wait_session(vcx, id);
    let default = vcx.cx.read(|cx| {
        cx.global::<ConnectionsModel>()
            .manager()
            .sessions(pid)
            .and_then(|s| s.default_session())
            .expect("the default session")
    });
    assert_eq!(session.id(), default.id());
    // The tab is titled by the connection; the editor and its toolbar replace the home.
    assert_eq!(tab_titles(vcx), vec!["orders-dev".to_string()]);
    let frame = frame_text(vcx);
    assert!(frame.contains("orders-dev"), "{frame}");
    assert!(frame.contains("Run"), "{frame}");
    let markers = rendered_markers(vcx);
    assert!(!markers.iter().any(|m| m == "home-title"), "{markers:?}");
    stop_core_runtime_test(cx);
}

/// Only a connect binds: a profile that shows up already connected (or comes back from a
/// loss) leaves the unbound console on the M2 home.
#[gpui::test]
fn a_profile_that_appears_connected_binds_nothing(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    wait_active_console(vcx);
    let LiveState::Connected(info) = live(vcx, "orders-dev") else {
        panic!("connected");
    };
    // An unbound console in focus (not through the binding hook).
    let tab = with_ws(vcx, |ws, window, cx| ws.open_console_tab(None, window, cx)).expect("tab");
    vcx.run_until_parked();
    assert_eq!(active_console(vcx), None);
    // A new profile that is connected the first time the console sees it.
    let other = test_profile("orders-stg", Some(EnvTag::Staging), "10.0.0.8");
    let other_id = other.id;
    vcx.cx.update(|cx| {
        ConnectionsModel::save(
            cx,
            hacivat_session::profile::ProfileDraft {
                is_new: true,
                ..hacivat_session::profile::ProfileDraft::edit(other)
            },
        )
        .detach();
        cx.global_mut::<ConnectionsModel>()
            .set_live(other_id, LiveState::Connected(info.clone()));
    });
    vcx.run_until_parked();
    // A recovery of the first profile.
    let first = profile_id(vcx, "orders-dev");
    vcx.cx.update(|cx| {
        cx.global_mut::<ConnectionsModel>().set_live(
            first,
            LiveState::Reconnecting {
                attempt: 1,
                next_in: None,
            },
        );
    });
    vcx.run_until_parked();
    vcx.cx.update(|cx| {
        cx.global_mut::<ConnectionsModel>()
            .set_live(first, LiveState::Connected(info.clone()));
    });
    vcx.run_until_parked();
    assert_eq!(vcx.cx.read(|cx| Consoles::by_tab(cx, tab)), None);
    assert!(matches!(
        with_ws(vcx, |ws, _, _| ws.tab_kind(tab)),
        Some(TabKind::Console { profile: None, .. })
    ));
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn second_console_opens_its_own_session_and_waits_when_the_budget_is_full(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 2);
    connect_and_wait(vcx, "orders-dev");
    let first = wait_active_console(vcx);
    let first_session = wait_session(vcx, first);
    activate(vcx);

    // ⌘T: Console 2, bound to the capsule's connection, with its own session.
    vcx.simulate_keystrokes(&primary("t"));
    let second = wait_active_console(vcx);
    assert_ne!(second, first);
    let second_session = wait_session(vcx, second);
    assert_ne!(second_session.id(), first_session.id());
    assert_eq!(
        tab_titles(vcx),
        vec!["orders-dev".to_string(), "orders-dev (2)".to_string()]
    );

    // A third console finds the budget full (2 of 2) and waits, with Cancel.
    vcx.simulate_keystrokes(&primary("t"));
    let third = wait_active_console(vcx);
    wait_until(vcx, "the waiting sentence", |vcx| {
        frame_text(vcx).contains("Waiting for a free connection to orders-dev (2 of 2 in use)")
    });
    assert!(session_of(vcx, third).is_none());
    // ## m4-t33d-fr1 (ruling R-T33d-5): Cancel from the keyboard; the sentence and its Cancel
    // go, and the focus lands on the pane's default (the console's editor), not on the
    // undrawn Cancel.
    let cancel = handle_of(vcx, "button-console-waiting-cancel");
    press_key(vcx, "enter");
    wait_until(vcx, "the wait to be cancelled", |vcx| {
        !frame_text(vcx).contains("Waiting for a free connection")
    });
    assert!(session_of(vcx, third).is_none());
    redraw_full(vcx);
    let landed = focused(vcx).expect("the focus moved on");
    assert_ne!(landed, cancel, "not the undrawn Cancel");
    let pane_first = with_ws(vcx, |ws, _, _| ws.pane_default());
    assert_eq!(Some(landed.clone()), pane_first, "the pane's default");
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, third)
            .and_then(|s| s.editor.clone())
            .map(|e| gpui::Focusable::focus_handle(e.read(cx), cx))
    });
    assert_eq!(Some(landed), editor, "the waiting console's editor");
    assert!(context_stack(vcx).0.contains(&"Editor"));
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-7 (F24, PO demo 2026-11-30)
/// The history dialog's destination line over a profile's second console names it as its tab
/// does ("pg17 (2)"), in English and Turkish: the console's title is rendered text (Fluent
/// isolates its name and number), so it is never escaped as user data; before the fix it read
/// `\u{2068}pg17\u{2069} (\u{2068}2\u{2069})`.
#[gpui::test]
fn the_history_target_names_a_second_console_without_escaped_marks(cx: &mut TestAppContext) {
    history_target_over_a_second_console(
        cx,
        "pg17",
        [
            ("en", "Goes into the console pg17 (2);"),
            ("tr", "pg17 (2) konsoluna eklenir;"),
        ],
    );
}

// ## m4b-demofix-7 fix round 1 (M9)
/// A connection name holding a bidi override is still shown escaped (`visible`, user data) in
/// a second console's title, while the title's own isolation marks are not: the name is made
/// visible before the title is localized (`Facts::visible_title`).
#[gpui::test]
fn the_history_target_escapes_a_bidi_name_but_not_the_titles_marks(cx: &mut TestAppContext) {
    history_target_over_a_second_console(
        cx,
        "pg\u{202E}17",
        [
            ("en", "Goes into the console pg\\u{202E}17 (2);"),
            ("tr", "pg\\u{202E}17 (2) konsoluna eklenir;"),
        ],
    );
}

/// Opens the history dialog over the second console of profile `name` and checks its
/// destination line in each language: it holds `words` and no escaped isolation mark.
fn history_target_over_a_second_console(
    cx: &mut TestAppContext,
    name: &str,
    expected: [(&str, &str); 2],
) {
    let vcx = shell_with_profile(cx, name, Some(EnvTag::Dev), 2);
    connect_and_wait(vcx, name);
    let first = wait_active_console(vcx);
    activate(vcx);
    vcx.simulate_keystrokes(&primary("t"));
    let second = wait_active_console(vcx);
    assert_ne!(second, first);
    wait_session(vcx, second);
    wait_until(vcx, "the history store", |vcx| {
        vcx.cx.read(|cx| hacivat_app::history::store(cx).is_some())
    });
    let store = vcx
        .cx
        .read(hacivat_app::history::store)
        .expect("the history store");
    let profile = profile_id(vcx, name);
    let record = hacivat_exec::HistoryRecord {
        ts_start_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64),
        duration_ms: 12,
        profile,
        database: None,
        schema: None,
        console: 2,
        origin: hacivat_exec::HistoryOrigin::Console,
        statement_masked: std::sync::Arc::from("SELECT 1;"),
        text_hash: [0; 32],
        fingerprint: 0,
        params_masked: None,
        outcome: hacivat_exec::Outcome::Ok,
        rows_affected: None,
        rows_fetched: Some(1),
        error_code: None,
        error_message: None,
        tx_mode: hacivat_session::session::TxMode::Auto,
        run: None,
        redacted: false,
    };
    store
        .sink()
        .try_send(std::sync::Arc::new(record))
        .expect("room in the sink");
    let rt = vcx
        .cx
        .read(|cx| cx.global::<ConnectionsModel>().core_runtime().handle());
    wait_until(vcx, "the entry stored", |_| {
        let search = store.search(hacivat_exec::HistoryQuery {
            limit: 10,
            ..hacivat_exec::HistoryQuery::default()
        });
        futures::executor::block_on(rt.spawn(search))
            .ok()
            .and_then(Result::ok)
            .is_some_and(|hits| {
                hits.iter()
                    .any(|h| h.record.statement_masked.as_ref() == "SELECT 1;")
            })
    });
    assert!(run(vcx, "history.open"), "history.open runs");
    wait_until(vcx, "the entry listed", |vcx| {
        vcx.cx.read(|cx| {
            hacivat_app::history::dialog::shown(cx)
                .is_some_and(|s| s.statements.iter().any(|q| q == "SELECT 1;"))
        })
    });
    for (lang, words) in expected {
        switch_to(vcx, lang);
        let line = text_of(vcx, "history-target").expect("the destination line");
        assert!(!line.contains("\\u{2068}"), "{lang}: {line:?}");
        assert!(!line.contains("\\u{2069}"), "{lang}: {line:?}");
        assert!(line.contains(words), "{lang}: {line:?}");
        assert_no_escaped_isolates(vcx);
    }
    stop_core_runtime_test(cx);
}

// ---- production ------------------------------------------------------------------------------

// ## m3b-t26-prod-unlock: was `production_console_shows_the_notice_and_the_hairline`. The
// production read-only notice and its explanation are gone (R-M3-6 REVISED ends, R-M3-81); the
// hairline and the environment stay, and a write is confirmed before anything is sent.
#[gpui::test]
fn production_console_shows_the_hairline_and_confirms_a_write(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-prod", Some(EnvTag::Production), 4);
    connect_and_wait(vcx, "orders-prod");
    let id = wait_active_console(vcx);
    let session = wait_session(vcx, id);
    assert!(
        !session.state().borrow().read_only,
        "a production console's session is read-write since Task 26"
    );
    assert_eq!(
        session.state().borrow().tx.mode,
        hacivat_session::session::TxMode::Manual,
        "D-036"
    );
    let tab = with_ws(vcx, |ws, _, _| ws.active_tab()).expect("a tab");
    let decor = vcx.cx.read(|cx| {
        let hook = cx.global::<ShellHooks>().tab_decor.clone().expect("hook");
        hook(tab, cx)
    });
    assert!(decor.hairline, "the 1 px production hairline");
    assert_eq!(decor.env, Some(hacivat_ui::capsule::EnvKind::Production));
    let frame = frame_text(vcx);
    assert!(
        !frame.contains("Production is read-only in this version"),
        "no production read-only notice: {frame}"
    );
    assert!(vcx.debug_bounds("button-console-prod-notice").is_none());
    assert!(vcx.debug_bounds("console-lock").is_none(), "no lock chip");
    // A write asks first (DmlUnsafe on production: the typed name), and nothing is sent
    // before the answer; Escape cancels it.
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.simulate_input("DELETE FROM t;");
    vcx.simulate_keystrokes(&primary("enter"));
    wait_until(vcx, "the confirmation", |vcx| {
        vcx.cx.read(hacivat_app::exec_ui::confirm::confirm_open)
    });
    let sent = format!("{:?}", fake(vcx).call_log());
    assert!(
        !sent.contains("DELETE"),
        "nothing sent before the answer: {sent}"
    );
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    wait_until(vcx, "the confirmation to close", |vcx| {
        !vcx.cx.read(hacivat_app::exec_ui::confirm::confirm_open)
    });
    let sent = format!("{:?}", fake(vcx).call_log());
    assert!(!sent.contains("DELETE"), "Cancel sent nothing: {sent}");
    stop_core_runtime_test(cx);
}

// ## m3b-t26-prod-unlock (R-M3-78): was `a_profile_tagged_production_while_its_console_is_open_
// reconnects_read_only`. A retag to production reconnects nothing; the gate reads the live tag,
// so the next Run asks before anything is sent. Marking the profile read-only still drops the
// read-write session and reconnects read-only (the strength the old test had, on the path that
// keeps it).
#[gpui::test]
fn a_profile_tagged_production_while_its_console_is_open_confirms_from_the_next_run(
    cx: &mut TestAppContext,
) {
    let vcx = shell_with_profile(cx, "orders", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders");
    let id = wait_active_console(vcx);
    let rw = wait_session(vcx, id);
    assert!(!rw.state().borrow().read_only);

    let pid = profile_id(vcx, "orders");
    let mut p = vcx
        .cx
        .read(|cx| (*cx.global::<ConnectionsModel>().get(pid).expect("saved")).clone());
    p.environment = Some(EnvTag::Production);
    save_draft(vcx, hacivat_session::profile::ProfileDraft::edit(p.clone()));
    // No forced reconnect: the console keeps its read-write session (and its mode).
    assert_eq!(
        session_of(vcx, id).map(|s| s.id()),
        Some(rw.id()),
        "the session survives the tag"
    );
    assert!(!rw.state().borrow().read_only);
    // The next Run asks first: an unbounded DELETE on production needs the typed name.
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.simulate_input("DELETE FROM t;");
    vcx.simulate_keystrokes(&primary("enter"));
    wait_until(vcx, "the confirmation", |vcx| {
        vcx.cx.read(hacivat_app::exec_ui::confirm::confirm_open)
    });
    let sent = format!("{:?}", fake(vcx).call_log());
    assert!(
        !sent.contains("DELETE"),
        "nothing sent before the answer: {sent}"
    );
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    wait_until(vcx, "the confirmation to close", |vcx| {
        !vcx.cx.read(hacivat_app::exec_ui::confirm::confirm_open)
    });
    // Marking it read-only still moves it at once: the read-write session is gone from the
    // console, and a read-only one replaces it.
    p.read_only = true;
    save_draft(vcx, hacivat_session::profile::ProfileDraft::edit(p));
    assert!(
        session_of(vcx, id).is_none_or(|s| s.id() != rw.id()),
        "the read-write session does not survive the read-only mark"
    );
    wait_until(vcx, "a read-only session", |vcx| {
        session_of(vcx, id).is_some_and(|s| s.state().borrow().read_only)
    });
    assert_ne!(session_of(vcx, id).expect("session").id(), rw.id());
    stop_core_runtime_test(cx);
}

/// Runs `sql` as the user on `h` and waits for its reply.
fn user_exec(h: &SessionHandle, sql: &str) {
    use hacivat_driver::ExecOpts;
    use hacivat_session::session::{ExecOrigin, Request};
    let ticket = h.submit(Request::Exec {
        sql: sql.to_string(),
        opts: ExecOpts::default(),
        origin: ExecOrigin::User,
    });
    let reply = futures::executor::block_on(ticket.reply).expect("the actor replies");
    assert!(reply.is_ok(), "{sql}: {reply:?}");
}

fn user_tx_open(h: &SessionHandle) -> bool {
    let tx = h.state().borrow().tx.clone();
    tx.owner == hacivat_session::session::TxOwner::User
        && tx.status != hacivat_driver::TxStatus::Idle
}

/// The open-transaction prompt's dialog, once Task 33 shows it.
fn prompt(vcx: &VisualTestContext) -> Option<Entity<hacivat_ui::dialog::Dialog>> {
    vcx.cx
        .read(hacivat_app::exec_ui::close_prompt::open_prompt_dialog)
}

/// Answers the prompt: `Some(i)` presses button `i`, `None` cancels.
fn answer_prompt(vcx: &VisualTestContext, button: Option<usize>) {
    wait_until(vcx, "the open-transaction prompt", |vcx| {
        prompt(vcx).is_some()
    });
    let dialog = prompt(vcx).expect("the prompt");
    vcx.cx.update(|cx| {
        dialog.update(cx, |_, cx| {
            cx.emit(match button {
                Some(i) => hacivat_ui::dialog::DialogEvent::Pressed(i),
                None => hacivat_ui::dialog::DialogEvent::Cancelled,
            })
        })
    });
    vcx.run_until_parked();
}

/// The open-transaction prompt's "Roll back and continue" (Commit, Roll back, Cancel).
const ROLL_BACK: usize = 1;

/// A console never lets go of a session holding the user's open transaction (no silent
/// rollback). Marking its profile read-only asks first (Task 33's prompt); on Cancel the
/// console stays pending read-only (C1): nothing claims read-only, Run sends nothing; once the
/// transaction ends the profile reconnects read-only and the lock chip is true again.
/// ## m3b-t26-prod-unlock: the release used to come from a production tag; a tag no longer
/// releases anything (R-M3-78), so the read-only mark (the path that keeps the reconnect)
/// drives it, with the same assertions.
#[gpui::test]
fn a_user_transaction_is_never_rolled_back_by_a_release(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", pg_fake());
    add_profile(vcx, test_profile("orders", Some(EnvTag::Dev), "10.0.0.7"));
    connect_and_wait(vcx, "orders");
    let id = wait_active_console(vcx);
    let rw = wait_session(vcx, id);
    user_exec(&rw, "BEGIN");
    user_exec(&rw, "UPDATE t SET a = 1");
    wait_until(vcx, "the user's transaction", |_| user_tx_open(&rw));

    let pid = profile_id(vcx, "orders");
    let mut p = vcx
        .cx
        .read(|cx| (*cx.global::<ConnectionsModel>().get(pid).expect("saved")).clone());
    p.read_only = true;
    save_draft(vcx, hacivat_session::profile::ProfileDraft::edit(p));
    // The prompt asks; nothing is released before an answer.
    wait_until(vcx, "the prompt", |vcx| prompt(vcx).is_some());
    assert_eq!(session_of(vcx, id).map(|s| s.id()), Some(rw.id()));
    assert!(user_tx_open(&rw));
    // Cancel: nothing is released, nothing reconnects, the transaction stays.
    answer_prompt(vcx, None);
    assert_eq!(session_of(vcx, id).map(|s| s.id()), Some(rw.id()));
    assert!(user_tx_open(&rw), "the transaction was not rolled back");
    assert!(matches!(live(vcx, "orders"), LiveState::Connected(_)));
    // C1: while pending, nothing claims read-only and Run sends nothing.
    assert!(
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::pending_read_only(id, cx))
    );
    let frame = frame_text(vcx);
    assert!(
        vcx.debug_bounds("console-lock").is_none(),
        "no false read-only lock chip: {frame}"
    );
    // ## m3b-ci (controller): the chip falls back to its short form when the sentence does not
    // fit; non-macOS fonts are wider, so either form is the pending chip.
    assert!(
        frame.contains(
            "orders turns read-only once its open transaction is committed or rolled back."
        ) || frame.contains("Read-only after this transaction"),
        "the pending chip: {frame}"
    );
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.simulate_input("DELETE FROM t;");
    vcx.simulate_keystrokes(&primary("enter"));
    click(vcx, "button-console-run");
    settle_until(vcx, Duration::from_secs(2), || true);
    let sent = format!("{:?}", fake(vcx).call_log());
    assert!(
        !sent.contains("DELETE"),
        "Run sent nothing while pending: {sent}"
    );
    // The user ends it: the profile reconnects read-only, and the lock chip is true again.
    user_exec(&rw, "ROLLBACK");
    wait_until(vcx, "a read-only session", |vcx| {
        session_of(vcx, id).is_some_and(|s| s.state().borrow().read_only)
    });
    wait_until(vcx, "the pending state to clear", |vcx| {
        !vcx.cx
            .read(|cx| hacivat_app::exec_ui::pending_read_only(id, cx))
    });
    wait_until(vcx, "the lock chip", |vcx| {
        frame_text(vcx).contains("read-only (guarded)")
    });
    assert!(vcx.debug_bounds("console-lock").is_some(), "the lock chip");
    stop_core_runtime_test(cx);
}

/// Fix round 1, C2: Disconnect and Delete would roll a user transaction back (the session
/// manager closes with a rollback): they ask first (Task 33's prompt). "Roll back and continue"
/// ends the transaction and then disconnects; Cancel leaves everything as it was.
#[gpui::test]
fn disconnect_and_delete_ask_while_a_user_transaction_is_open(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", pg_fake());
    add_profile(vcx, test_profile("orders", Some(EnvTag::Dev), "10.0.0.7"));
    connect_and_wait(vcx, "orders");
    let id = wait_active_console(vcx);
    let session = wait_session(vcx, id);
    user_exec(&session, "BEGIN");
    user_exec(&session, "UPDATE t SET a = 1");
    wait_until(vcx, "the user's transaction", |_| user_tx_open(&session));
    let pid = profile_id(vcx, "orders");

    // Delete, then Cancel: nothing happens.
    vcx.cx
        .update(|cx| hacivat_app::connections::delete::delete_now(pid, "orders".to_string(), cx));
    answer_prompt(vcx, None);
    assert!(
        vcx.cx
            .read(|cx| cx.global::<ConnectionsModel>().get(pid).is_some()),
        "not deleted"
    );
    assert!(user_tx_open(&session), "not rolled back by a delete");

    // Disconnect, then Cancel: still connected, the transaction open.
    vcx.cx
        .update(|cx| hacivat_app::connections::commands::toggle_connect(pid, cx));
    answer_prompt(vcx, None);
    assert!(matches!(live(vcx, "orders"), LiveState::Connected(_)));
    assert!(user_tx_open(&session), "not rolled back by a disconnect");

    // Disconnect, then "Roll back and continue": rolled back on purpose, then disconnected.
    vcx.cx
        .update(|cx| hacivat_app::connections::commands::toggle_connect(pid, cx));
    answer_prompt(vcx, Some(ROLL_BACK));
    wait_until(vcx, "the disconnect", |vcx| {
        matches!(live(vcx, "orders"), LiveState::Disconnected)
    });
    stop_core_runtime_test(cx);
}

/// A typed query answering one text row (`value`) to the statement starting `prefix`.
fn one_row(prefix: &'static str, value: &'static str) -> hacivat_driver::fake::FakeQuery {
    hacivat_driver::fake::FakeQuery {
        prefix,
        sets: vec![hacivat_driver::fake::FakeResultSet {
            columns: vec![(
                "a",
                hacivat_values::LogicalType::Text {
                    max_chars: None,
                    fixed: false,
                },
            )],
            rows: hacivat_driver::fake::FakeRows::Literal(vec![vec![hacivat_values::Value::Text(
                value.into(),
            )]]),
        }],
        ..Default::default()
    }
}

/// Waits until every request submitted to console `id`'s session so far was served: a
/// statement queued after them answers only then (the session serves in order).
fn barrier(vcx: &VisualTestContext, id: ConsoleId) {
    vcx.run_until_parked();
    let session = session_of(vcx, id).expect("a session");
    user_exec(&session, "SHOW standard_conforming_strings");
    vcx.run_until_parked();
}

/// How often the session sent a typed statement starting `prefix`.
fn sent(vcx: &VisualTestContext, prefix: &str) -> usize {
    fake(vcx)
        .typed_log()
        .into_iter()
        .filter(|c| format!("{c:?}").contains(prefix))
        .count()
}

/// Fix round 2, N1: the pending read-only state stops every path to the session, not only a
/// fresh Run: a chooser open when the console turns pending sends nothing on its confirm.
#[gpui::test]
fn pending_read_only_stops_the_choosers_confirm(cx: &mut TestAppContext) {
    let extra = (0..8)
        .flat_map(|_| [one_row("SELECT 1", "1"), one_row("SELECT 2", "2")])
        .collect();
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe_with(FakeDriver::new(DbmsKind::Postgres), extra),
    );
    add_profile(vcx, test_profile("orders", Some(EnvTag::Dev), "10.0.0.7"));
    connect_and_wait(vcx, "orders");
    let id = wait_active_console(vcx);
    wait_session(vcx, id);
    wait_until(vcx, "the console's context", |vcx| {
        vcx.cx.read(|cx| hacivat_app::exec_ui::connected(id, cx))
    });
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.cx.update(|cx| {
        editor.update(cx, |v, cx| {
            v.set_text("SELECT 1;\nSELECT 2;\n", cx);
            v.select_range(0..0, cx);
        })
    });
    let chooser_open = |vcx: &VisualTestContext| {
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::chooser::is_open(id, cx))
    };
    let open_chooser = |vcx: &VisualTestContext| {
        assert!(run(vcx, "editor.run"));
        wait_until(vcx, "the chooser", |vcx| chooser_open(vcx));
    };

    // The chooser is open when the console turns pending; its confirm sends nothing.
    open_chooser(vcx);
    vcx.cx
        .update(|cx| hacivat_app::exec_ui::set_pending_read_only(id, true, cx));
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(!chooser_open(vcx));
    barrier(vcx, id);
    assert_eq!(
        sent(vcx, "SELECT 1"),
        0,
        "the chooser's confirm sent nothing"
    );

    stop_core_runtime_test(cx);
}

/// Fix round 2, N1: Re-run from a result tab (Task 30's strip) sends nothing while the console is
/// pending read-only.
#[gpui::test]
fn pending_read_only_stops_rerun(cx: &mut TestAppContext) {
    let extra = (0..8)
        .flat_map(|_| [one_row("SELECT 1", "1"), one_row("SELECT 2", "2")])
        .collect();
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe_with(FakeDriver::new(DbmsKind::Postgres), extra),
    );
    add_profile(vcx, test_profile("orders", Some(EnvTag::Dev), "10.0.0.7"));
    connect_and_wait(vcx, "orders");
    let id = wait_active_console(vcx);
    wait_session(vcx, id);
    wait_until(vcx, "the console's context", |vcx| {
        vcx.cx.read(|cx| hacivat_app::exec_ui::connected(id, cx))
    });
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.cx.update(|cx| {
        editor.update(cx, |v, cx| {
            v.set_text("SELECT 1;\nSELECT 2;\n", cx);
            v.select_range(0..0, cx);
        })
    });
    let chooser_open = |vcx: &VisualTestContext| {
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::chooser::is_open(id, cx))
    };
    let open_chooser = |vcx: &VisualTestContext| {
        assert!(run(vcx, "editor.run"));
        wait_until(vcx, "the chooser", |vcx| chooser_open(vcx));
    };

    // Not pending: the same confirm runs, and its result tab can be re-run.
    vcx.cx
        .update(|cx| hacivat_app::exec_ui::set_pending_read_only(id, false, cx));
    open_chooser(vcx);
    vcx.simulate_keystrokes("enter");
    wait_until(vcx, "the run", |vcx| sent(vcx, "SELECT 1") == 1);
    let ordinal = {
        let mut found = None;
        wait_until(vcx, "the result tab", |vcx| {
            found = vcx.cx.read(|cx| {
                Consoles::get(cx, id)
                    .and_then(|s| s.results.clone())
                    .and_then(|r| r.read(cx).tabs().first().map(|t| t.key().unit_ordinal))
            });
            found.is_some()
        });
        found.expect("a result tab")
    };
    wait_until(vcx, "the run to end", |vcx| {
        session_of(vcx, id).is_some_and(|s| {
            matches!(
                s.state().borrow().state,
                hacivat_session::session::SessionState::Idle
            )
        })
    });
    // Pending: Re-run of that tab sends nothing.
    vcx.cx
        .update(|cx| hacivat_app::exec_ui::set_pending_read_only(id, true, cx));
    in_window(vcx, |window, cx| {
        hacivat_app::exec_ui::handle_results_event(
            &hacivat_app::results::ResultsEvent::Rerun {
                console: id,
                unit_ordinal: ordinal,
            },
            window,
            cx,
        )
    });
    barrier(vcx, id);
    assert_eq!(
        sent(vcx, "SELECT 1"),
        1,
        "Re-run sent nothing while pending"
    );
    stop_core_runtime_test(cx);
}

/// Fix round 2, M15: a Disconnect asked while another open-transaction question is open is
/// never dropped silently: the user is told to answer it first.
#[gpui::test]
fn a_disconnect_while_another_question_is_open_says_so(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", pg_fake());
    add_profile(vcx, test_profile("orders", Some(EnvTag::Dev), "10.0.0.7"));
    connect_and_wait(vcx, "orders");
    let id = wait_active_console(vcx);
    let session = wait_session(vcx, id);
    user_exec(&session, "BEGIN");
    wait_until(vcx, "the user's transaction", |_| user_tx_open(&session));
    let pid = profile_id(vcx, "orders");
    // The first Disconnect asks.
    vcx.cx
        .update(|cx| hacivat_app::connections::commands::toggle_connect(pid, cx));
    wait_until(vcx, "the prompt", |vcx| prompt(vcx).is_some());
    // A second one while it is open: told, nothing else happens.
    vcx.cx
        .update(|cx| hacivat_app::connections::commands::toggle_connect(pid, cx));
    vcx.run_until_parked();
    assert!(
        toast_texts(vcx)
            .join(" ")
            .contains("Answer the open question first, then try again."),
        "{:?}",
        toast_texts(vcx)
    );
    answer_prompt(vcx, None);
    assert!(matches!(live(vcx, "orders"), LiveState::Connected(_)));
    assert!(user_tx_open(&session));
    stop_core_runtime_test(cx);
}

/// Fix round 1, I5: a disconnect closes the console's session under it (here the model's own
/// disconnect, past the command's gate); after the reconnect the console takes the new
/// default session instead of keeping the dead one.
#[gpui::test]
fn after_a_reconnect_the_console_takes_the_new_session(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", pg_fake());
    add_profile(vcx, test_profile("orders", Some(EnvTag::Dev), "10.0.0.7"));
    connect_and_wait(vcx, "orders");
    let id = wait_active_console(vcx);
    let old = wait_session(vcx, id);
    user_exec(&old, "BEGIN");
    wait_until(vcx, "the user's transaction", |_| user_tx_open(&old));
    let pid = profile_id(vcx, "orders");
    vcx.cx.update(|cx| ConnectionsModel::disconnect(cx, pid));
    wait_until(vcx, "the old session to end", |_| {
        matches!(
            old.state().borrow().state,
            hacivat_session::session::SessionState::Disconnected
                | hacivat_session::session::SessionState::Broken(_)
        )
    });
    connect_and_wait(vcx, "orders");
    wait_until(vcx, "the new default session", |vcx| {
        let default = vcx.cx.read(|cx| {
            cx.global::<ConnectionsModel>()
                .manager()
                .sessions(pid)
                .and_then(|s| s.default_session())
                .map(|d| d.id())
        });
        session_of(vcx, id).map(|s| s.id()) == default && default.is_some()
    });
    let now = session_of(vcx, id).expect("a session");
    assert_ne!(now.id(), old.id());
    assert!(!user_tx_open(&now));
    stop_core_runtime_test(cx);
}

/// Fix round 1, I5: a console's own session that ends under it (closed elsewhere, broken) is
/// let go, and the console opens a new one while the profile is connected.
#[gpui::test]
fn a_session_that_ends_under_its_console_is_replaced(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    wait_active_console(vcx);
    activate(vcx);
    vcx.simulate_keystrokes(&primary("t"));
    let second = wait_active_console(vcx);
    let own = wait_session(vcx, second);
    futures::executor::block_on(own.close(hacivat_session::session::ClosePolicy::RollBack))
        .expect("the session closes");
    wait_until(vcx, "a new session for the console", |vcx| {
        session_of(vcx, second).is_some_and(|s| {
            s.id() != own.id()
                && !matches!(
                    s.state().borrow().state,
                    hacivat_session::session::SessionState::Disconnected
                        | hacivat_session::session::SessionState::Broken(_)
                )
        })
    });
    stop_core_runtime_test(cx);
}

/// Fix round 1, I4: in single-session mode a second console shares the default session; it
/// never closes it.
#[gpui::test]
fn a_shared_default_session_is_never_closed_by_a_console(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", pg_fake());
    let mut p = test_profile("orders", Some(EnvTag::Dev), "10.0.0.7");
    p.single_session = true;
    add_profile(vcx, p);
    connect_and_wait(vcx, "orders");
    let first = wait_active_console(vcx);
    let default = wait_session(vcx, first);
    activate(vcx);
    vcx.simulate_keystrokes(&primary("t"));
    let second = wait_active_console(vcx);
    assert_ne!(second, first);
    let shared = wait_session(vcx, second);
    assert_eq!(
        shared.id(),
        default.id(),
        "single-session mode shares the default"
    );
    assert!(run(vcx, "workspace.close_tab"));
    wait_until(vcx, "the second console to go", |vcx| {
        vcx.cx.read(|cx| Consoles::get(cx, second).is_none())
    });
    // The first console's (default) session still serves.
    user_exec(&default, "SELECT 1");
    assert!(!matches!(
        default.state().borrow().state,
        hacivat_session::session::SessionState::Disconnected
    ));
    assert_eq!(session_of(vcx, first).map(|s| s.id()), Some(default.id()));
    stop_core_runtime_test(cx);
}

/// Fix round 1, C3: console numbers are reused, so a fresh console's `<n>.sql` may hold an
/// earlier console's text: it is moved aside, never overwritten.
#[gpui::test]
fn a_fresh_console_never_overwrites_an_earlier_consoles_file(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    wait_active_console(vcx);
    let pid = profile_id(vcx, "orders-dev");
    let earlier = console_file(vcx, pid, 2);
    std::fs::create_dir_all(earlier.parent().expect("dir")).expect("dir");
    std::fs::write(&earlier, "SELECT 'earlier console 2';").expect("write");
    activate(vcx);
    vcx.simulate_keystrokes(&primary("t"));
    let id = wait_active_console(vcx);
    let editor = editor_of(vcx, id);
    wait_until(vcx, "the new console's editor to take the focus", |vcx| {
        editor_focused(vcx, &editor)
    });
    assert_eq!(text(vcx, &editor), "", "a new console starts empty");
    vcx.simulate_input("SELECT 'new';");
    vcx.executor().advance_clock(Duration::from_millis(1100));
    wait_until(vcx, "the new text saved", |_| {
        std::fs::read_to_string(&earlier).is_ok_and(|t| t == "SELECT 'new';")
    });
    let kept = siblings(&earlier, "2.sql.replaced-");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(
        std::fs::read_to_string(&kept[0]).expect("kept"),
        "SELECT 'earlier console 2';"
    );
    stop_core_runtime_test(cx);
}

// ---- the keyboard ----------------------------------------------------------------------------

#[gpui::test]
fn keyboard_only_walkthrough(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    wait_active_console(vcx);
    activate(vcx);

    vcx.simulate_keystrokes(&primary("t"));
    let id = wait_active_console(vcx);
    let editor = editor_of(vcx, id);
    wait_until(vcx, "the new console's editor to take the focus", |vcx| {
        editor_focused(vcx, &editor)
    });
    let runs = record_runs(vcx, &editor);
    vcx.simulate_input("SELECT 1;");
    assert_eq!(text(vcx, &editor), "SELECT 1;");
    vcx.simulate_keystrokes("shift-home");
    vcx.simulate_keystrokes(&primary("enter"));
    vcx.run_until_parked();
    {
        let runs = runs.borrow();
        assert_eq!(runs.len(), 1, "Run asked once");
        match &runs[0].at {
            ExecAt::Selections(r) => {
                assert_eq!(r.iter().cloned().collect::<Vec<_>>(), vec![0..9usize])
            }
            other => panic!("the selection runs, not {other:?}"),
        }
    }
    // Escape collapses the selection; Ctrl+M makes Tab move the focus; Tab leaves the editor.
    vcx.simulate_keystrokes("escape");
    vcx.simulate_keystrokes("ctrl-m");
    vcx.simulate_keystrokes("tab");
    vcx.run_until_parked();
    assert!(!editor_focused(vcx, &editor), "Tab left the editor");
    assert_eq!(text(vcx, &editor), "SELECT 1;", "Tab inserted nothing");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn toolbar_run_ends_a_composition_and_keeps_the_editor_focused(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    let runs = record_runs(vcx, &editor);
    vcx.simulate_input("SELECT ı");
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            gpui::EntityInputHandler::replace_and_mark_text_in_range(
                v, None, "ş", None, window, cx,
            );
        });
    });
    vcx.run_until_parked();
    assert!(vcx.cx.read(|cx| editor.read(cx).status().composing));
    click(vcx, "button-console-run");
    let runs = runs.borrow();
    assert_eq!(runs.len(), 1, "the click ran once");
    assert_eq!(runs[0].snapshot.buffer.to_string(), "SELECT ış");
    assert!(!vcx.cx.read(|cx| editor.read(cx).status().composing));
    assert!(editor_focused(vcx, &editor), "the editor keeps the focus");
    // ## m3a-f4-ime: the button took the focus on the mouse-down, so the editor's blur ended
    // the composition and GPUI's `FocusLost` discards the platform's copy; the editor owes no
    // discard of its own (`end_composition` covers a Run that finds the composition still open).
    assert_eq!(vcx.cx.read(|cx| editor.read(cx).marked_text_discards()), 0);
    drop(runs);
    stop_core_runtime_test(cx);
}

// ## m4-t33d (R-T33-1, M3a NOTES surface 2): the toolbar's Run is a Tab stop like its notice
// and ⋯ (a Button is one by default); Enter on it runs.
#[gpui::test]
fn the_toolbar_run_button_is_a_tab_stop(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    let runs = record_runs(vcx, &editor);
    vcx.simulate_input("SELECT 1;");
    vcx.run_until_parked();
    let run = handle_of(vcx, "button-console-run");
    assert!(runs.borrow().is_empty(), "learning the handle ran nothing");
    assert!(tab_order(vcx).contains(&run), "Run is a Tab stop");
    in_window(vcx, |window, cx| window.focus(&run, cx));
    vcx.simulate_keystrokes("enter");
    vcx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    vcx.run_until_parked();
    assert_eq!(runs.borrow().len(), 1, "Enter on Run ran once");
    stop_core_runtime_test(cx);
}

// ## m3a-f4-ime (E7 row B5, F15): the Run chord typed into marked text sends nothing; the
// composition stays whole, and once committed the same chord runs the committed text.
#[gpui::test]
fn the_run_chord_during_a_composition_sends_nothing(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    let runs = record_runs(vcx, &editor);
    vcx.simulate_input("SELECT ");
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            gpui::EntityInputHandler::replace_and_mark_text_in_range(
                v,
                None,
                "かんじ",
                None,
                window,
                cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.simulate_keystrokes(&primary("enter"));
    vcx.run_until_parked();
    assert!(runs.borrow().is_empty(), "nothing is sent while composing");
    assert!(vcx.cx.read(|cx| editor.read(cx).status().composing));
    assert_eq!(text(vcx, &editor), "SELECT かんじ");
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            gpui::EntityInputHandler::replace_text_in_range(v, None, "漢字", window, cx);
        });
    });
    vcx.simulate_keystrokes(&primary("enter"));
    vcx.run_until_parked();
    let runs = runs.borrow();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].snapshot.buffer.to_string(), "SELECT 漢字");
    drop(runs);
    stop_core_runtime_test(cx);
}

/// Moving the pane focus moves the typing: the focused pane's console editor takes the keyboard
/// focus (ledger N2).
#[gpui::test]
fn focus_next_pane_focuses_that_panes_editor(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let left = wait_active_console(vcx);
    activate(vcx);
    let left_editor = editor_of(vcx, left);
    focus_editor(vcx, &left_editor);
    assert!(run(vcx, "workspace.split_right"));
    wait_until(vcx, "the right pane's console", |vcx| {
        active_console(vcx).is_some_and(|c| c != left)
    });
    let right = active_console(vcx).expect("console");
    let right_editor = editor_of(vcx, right);
    wait_until(vcx, "the new console's editor to take the focus", |vcx| {
        editor_focused(vcx, &right_editor)
    });
    assert!(run(vcx, "workspace.focus_next_pane"));
    vcx.run_until_parked();
    assert_eq!(active_console(vcx), Some(left));
    assert!(
        editor_focused(vcx, &left_editor),
        "the left editor has the keyboard"
    );
    vcx.simulate_input("x");
    assert_eq!(text(vcx, &left_editor), "x");
    assert_eq!(text(vcx, &right_editor), "");
    stop_core_runtime_test(cx);
}

// ## m4b-tabdrag-1 (R-TD-8)
/// A console tab dragged into a new split takes its whole console with it: the same editor
/// with its text and undo history, the same session (no reconnect), and the keyboard focus in
/// its new pane.
#[gpui::test]
fn a_dragged_console_tab_keeps_its_editor_and_session(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let moved = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, moved);
    focus_editor(vcx, &editor);
    vcx.simulate_input("SELECT 7");
    let session = wait_session(vcx, moved).id();
    // A second console in the same pane takes the focus.
    assert!(run(vcx, "workspace.new_console_tab"));
    wait_until(vcx, "the second console", |vcx| {
        active_console(vcx).is_some_and(|c| c != moved)
    });
    let connects = fake(vcx).connect_calls();
    let tab = vcx
        .cx
        .read(|cx| Consoles::get(cx, moved).map(|s| s.tab))
        .expect("the console's tab");
    // Drag Console 1's tab onto the right edge of its pane's body.
    let from = vcx
        .debug_bounds(Box::leak(format!("tab-{}", tab.0).into_boxed_str()))
        .expect("the tab")
        .center();
    let pane = vcx.debug_bounds("pane-0").expect("the pane");
    let to = point(pane.right() - px(20.0), pane.center().y);
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(from.x, from.y + px(8.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let (tree, _) = layout(vcx);
    assert_eq!(tree.panes.len(), 2, "a new split holds the tab");
    assert_eq!(with_ws(vcx, |ws, _, _| ws.active_tab()), Some(tab));
    assert_eq!(active_console(vcx), Some(moved), "the same console");
    assert_eq!(editor_of(vcx, moved).entity_id(), editor.entity_id());
    assert_eq!(text(vcx, &editor), "SELECT 7");
    assert_eq!(wait_session(vcx, moved).id(), session, "the same session");
    assert_eq!(fake(vcx).connect_calls(), connects, "no reconnect");
    wait_until(vcx, "the moved editor to take the focus", |vcx| {
        editor_focused(vcx, &editor)
    });
    vcx.simulate_input(";");
    assert_eq!(text(vcx, &editor), "SELECT 7;");
    // Its undo history came along: the typing from before the move undoes too.
    for _ in 0..4 {
        in_window(vcx, |window, cx| {
            ActionRegistry::run("editor.undo", window, cx)
        });
        vcx.run_until_parked();
    }
    assert_eq!(text(vcx, &editor), "");
    stop_core_runtime_test(cx);
}

// ## m4b-tabdrag-1 fix round 1 (I3)
/// Drags `tab`'s tab (past the dead zone) to `to` and releases it there.
fn drag_tab_to(
    vcx: &mut VisualTestContext,
    tab: hacivat_ui::panes::TabId,
    to: gpui::Point<gpui::Pixels>,
) {
    use gpui::{Modifiers, MouseButton, point, px};
    let from = vcx
        .debug_bounds(Box::leak(format!("tab-{}", tab.0).into_boxed_str()))
        .expect("the tab")
        .center();
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(from.x, from.y + px(8.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
}

fn tab_of_console(vcx: &VisualTestContext, id: ConsoleId) -> hacivat_ui::panes::TabId {
    vcx.cx
        .read(|cx| Consoles::get(cx, id).map(|s| s.tab))
        .expect("the console's tab")
}

/// I3: a console tab dragged along the strip of the pane that has the focus becomes active
/// there and its editor takes the keyboard focus (from the console that had it).
#[gpui::test]
fn a_tab_dropped_in_the_focused_pane_takes_the_keyboard_focus(cx: &mut TestAppContext) {
    use gpui::px;
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let first = wait_active_console(vcx);
    activate(vcx);
    assert!(run(vcx, "workspace.new_console_tab"));
    wait_until(vcx, "the second console", |vcx| {
        active_console(vcx).is_some_and(|c| c != first)
    });
    let second = active_console(vcx).expect("console");
    let second_editor = editor_of(vcx, second);
    focus_editor(vcx, &second_editor);
    wait_until(vcx, "the second editor's focus", |vcx| {
        editor_focused(vcx, &second_editor)
    });
    // The first console's tab, dragged to the end of the same strip.
    let tab = tab_of_console(vcx, first);
    let last = vcx
        .debug_bounds(Box::leak(
            format!("tab-{}", tab_of_console(vcx, second).0).into_boxed_str(),
        ))
        .expect("the second tab");
    drag_tab_to(
        vcx,
        tab,
        gpui::point(last.right() + px(30.0), last.center().y),
    );
    assert_eq!(with_ws(vcx, |ws, _, _| ws.active_tab()), Some(tab));
    let first_editor = editor_of(vcx, first);
    wait_until(vcx, "the moved console's editor to take the focus", |vcx| {
        editor_focused(vcx, &first_editor)
    });
    vcx.simulate_input("x");
    assert_eq!(text(vcx, &first_editor), "x");
    assert_eq!(text(vcx, &second_editor), "");
    stop_core_runtime_test(cx);
}

// ## m4b-tabdrag-1 fix round 2 (I-B)
/// The keyboard follows a moved tab only right after the move, and only while the focus is
/// where it was: a modal prompt that opens at once keeps the focus, and the moved tab clicked
/// later never pulls it to its editor.
#[gpui::test]
fn a_moved_tab_takes_no_focus_from_a_prompt_or_later(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let first = wait_active_console(vcx);
    activate(vcx);
    assert!(run(vcx, "workspace.new_console_tab"));
    wait_until(vcx, "the second console", |vcx| {
        active_console(vcx).is_some_and(|c| c != first)
    });
    let second = active_console(vcx).expect("console");
    let tab = tab_of_console(vcx, first);
    let last = vcx
        .debug_bounds(Box::leak(
            format!("tab-{}", tab_of_console(vcx, second).0).into_boxed_str(),
        ))
        .expect("the second tab");
    let to = point(last.right() + px(30.0), last.center().y);
    let from = vcx
        .debug_bounds(Box::leak(format!("tab-{}", tab.0).into_boxed_str()))
        .expect("the tab")
        .center();
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(from.x, from.y + px(8.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    // The drop, and a prompt opening in the same turn.
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    open_dialog_ids(
        vcx,
        hacivat_l10n::ids::hv::CAPSULE_NO_CONNECTION.id,
        hacivat_l10n::ids::hv::EXPLORER_EMPTY.id,
    );
    for _ in 0..3 {
        in_window(vcx, |window, _| window.refresh());
        vcx.run_until_parked();
    }
    assert_eq!(with_ws(vcx, |ws, _, _| ws.active_tab()), Some(tab));
    let first_editor = editor_of(vcx, first);
    assert!(
        !editor_focused(vcx, &first_editor),
        "the prompt keeps the focus"
    );
    assert_eq!(layer_ids(vcx), ["dialog"]);
    // The prompt goes; a click on the moved tab later pulls nothing to its editor.
    press_key(vcx, "escape");
    let moved = vcx
        .debug_bounds(Box::leak(format!("tab-{}", tab.0).into_boxed_str()))
        .expect("the moved tab")
        .center();
    vcx.simulate_click(moved, Modifiers::none());
    for _ in 0..3 {
        in_window(vcx, |window, _| window.refresh());
        vcx.run_until_parked();
    }
    assert_eq!(with_ws(vcx, |ws, _, _| ws.active_tab()), Some(tab));
    assert!(!editor_focused(vcx, &first_editor), "no late focus jump");
    stop_core_runtime_test(cx);
}

/// I3: a console moved into another pane by the centre of its body, its own pane closing
/// (its last tab), keeps its editor and session and takes the keyboard focus there.
#[gpui::test]
fn a_console_moved_out_of_its_closing_pane_keeps_its_state(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let left = wait_active_console(vcx);
    activate(vcx);
    assert!(run(vcx, "workspace.split_right"));
    wait_until(vcx, "the right pane's console", |vcx| {
        active_console(vcx).is_some_and(|c| c != left)
    });
    let right = active_console(vcx).expect("console");
    let editor = editor_of(vcx, right);
    focus_editor(vcx, &editor);
    vcx.simulate_input("SELECT 9");
    let session = wait_session(vcx, right).id();
    let connects = fake(vcx).connect_calls();
    let target = vcx.debug_bounds("pane-0").expect("the left pane").center();
    drag_tab_to(vcx, tab_of_console(vcx, right), target);
    let (tree, _) = layout(vcx);
    assert_eq!(tree.panes.len(), 1, "the emptied pane closed");
    assert_eq!(active_console(vcx), Some(right));
    assert_eq!(editor_of(vcx, right).entity_id(), editor.entity_id());
    assert_eq!(text(vcx, &editor), "SELECT 9");
    assert_eq!(wait_session(vcx, right).id(), session, "the same session");
    assert_eq!(fake(vcx).connect_calls(), connects, "no reconnect");
    wait_until(vcx, "the moved editor to take the focus", |vcx| {
        editor_focused(vcx, &editor)
    });
    stop_core_runtime_test(cx);
}

/// The menu bar never acts inside a composition (F15): its Edit items wait until the IME has
/// committed (macOS commits on the mouse-down that opens the menu).
#[gpui::test]
fn the_menu_bar_waits_for_the_composition(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.simulate_input("SELECT ");
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            gpui::EntityInputHandler::replace_and_mark_text_in_range(
                v, None, "ş", None, window, cx,
            );
        });
    });
    vcx.run_until_parked();
    let window = vcx.window_handle();
    let menu = |vcx: &mut VisualTestContext, id: &str| {
        vcx.cx.dispatch_action(
            window,
            hacivat_ui_core::gpui_surface::RunCommand {
                id: id.to_string().into(),
            },
        );
        vcx.run_until_parked();
    };
    menu(vcx, "editor.select_all");
    menu(vcx, "editor.undo");
    assert_eq!(text(vcx, &editor), "SELECT ş");
    assert!(vcx.cx.read(|cx| editor.read(cx).status().composing));
    // Committed: the same item acts.
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            gpui::EntityInputHandler::unmark_text(v, window, cx)
        });
    });
    menu(vcx, "editor.select_all");
    assert_eq!(
        vcx.cx
            .read(|cx| editor.read(cx).snapshot().selection.main().range()),
        0.."SELECT ş".len()
    );
    stop_core_runtime_test(cx);
}

// ## m3a-f4-ime (E7 row 6b): Edit > Emoji & Symbols, last in the Edit menu, opens the system
// character palette from the menu and from AppKit's chord, never during a composition (F15).
#[cfg(target_os = "macos")]
#[gpui::test]
fn the_edit_menu_opens_the_character_palette(cx: &mut TestAppContext) {
    use hacivat_app::menus::{MenuEntry, build_menus, menu_model};
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    let (edit, names) = vcx.cx.read(|cx| {
        let model = menu_model(cx.global::<ActionRegistry>());
        let edit = model
            .iter()
            .find(|g| g.title_id == "hv-menu-edit")
            .expect("the Edit menu")
            .items
            .clone();
        let names: Vec<String> = build_menus(&model, cx)
            .into_iter()
            .find(|m| m.name == "Edit")
            .expect("the Edit menu")
            .items
            .into_iter()
            .filter_map(|i| match i {
                gpui::MenuItem::Action { name, .. } => Some(name.to_string()),
                _ => None,
            })
            .collect();
        (edit, names)
    });
    assert_eq!(
        edit[edit.len() - 2..],
        [
            MenuEntry::Separator,
            MenuEntry::Action("app.character_palette")
        ]
    );
    assert_eq!(names.last().map(String::as_str), Some("Emoji & Symbols"));
    let window = vcx.window_handle();
    let requests = |vcx: &VisualTestContext| vcx.cx.character_palette_requests(window);
    vcx.cx.dispatch_action(
        window,
        hacivat_ui_core::gpui_surface::RunCommand {
            id: "app.character_palette".into(),
        },
    );
    vcx.run_until_parked();
    assert_eq!(requests(vcx), 1, "the menu item");
    vcx.simulate_keystrokes("ctrl-cmd-space");
    vcx.run_until_parked();
    assert_eq!(requests(vcx), 2, "AppKit's chord");
    // While composing in the editor: neither runs.
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    // ## m3a-f4-ime (review M5): the main case, the editor focused and idle: the Workspace
    // binding reaches through the editor's context.
    vcx.simulate_keystrokes("ctrl-cmd-space");
    vcx.run_until_parked();
    assert_eq!(requests(vcx), 3, "from the focused editor");
    assert_eq!(text(vcx, &editor), "", "the chord typed nothing");
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            gpui::EntityInputHandler::replace_and_mark_text_in_range(
                v, None, "ş", None, window, cx,
            );
        });
    });
    vcx.run_until_parked();
    vcx.simulate_keystrokes("ctrl-cmd-space");
    vcx.cx.dispatch_action(
        window,
        hacivat_ui_core::gpui_surface::RunCommand {
            id: "app.character_palette".into(),
        },
    );
    vcx.run_until_parked();
    assert_eq!(requests(vcx), 3, "nothing during a composition");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn an_unhandled_key_in_the_open_context_menu_reaches_no_editor_binding(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.simulate_input("SELECT 1;");
    let before = vcx
        .cx
        .read(|cx| editor.read(cx).snapshot().selection.main().head);
    vcx.simulate_keystrokes("shift-f10");
    assert!(
        vcx.cx
            .read(|cx| editor.read(cx).command_state().menu_open())
    );
    // Keys the menu does not handle: an Editor binding would move or delete.
    vcx.simulate_keystrokes("left backspace home");
    vcx.run_until_parked();
    assert_eq!(text(vcx, &editor), "SELECT 1;");
    assert_eq!(
        vcx.cx
            .read(|cx| editor.read(cx).snapshot().selection.main().head),
        before
    );
    let stack = context_stack(vcx);
    assert!(!stack.0.contains(&"Editor"), "{stack:?}");
    stop_core_runtime_test(cx);
}

// ---- commands and the Edit menu --------------------------------------------------------------

#[gpui::test]
fn editor_commands_are_disabled_without_a_focused_editor(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    let registered = |vcx: &VisualTestContext| {
        vcx.cx.read(|cx| {
            let reg = cx.global::<ActionRegistry>();
            hacivat_ui_editor::commands()
                .iter()
                .map(|c| {
                    let def = reg
                        .get(c.id)
                        .unwrap_or_else(|| panic!("{} registered", c.id));
                    assert_eq!(def.context, "Editor");
                    assert_eq!(def.title_id, c.title_id);
                    (def.enabled)(cx)
                })
                .collect::<Vec<bool>>()
        })
    };
    assert!(registered(vcx).iter().all(|e| !e), "no editor yet");
    // The Edit menu shows the editor's group.
    let edit = vcx.cx.read(|cx| {
        hacivat_app::menus::menu_model(cx.global::<ActionRegistry>())
            .into_iter()
            .find(|g| g.title_id == "hv-menu-edit")
    });
    assert!(
        edit.is_some(),
        "the Edit menu exists once the commands are registered"
    );

    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    // ## m3b-t01b-seams (fix round 2, I3; named exception): a stub row stays disabled until its
    // task fills it; every other row is enabled while an editor has the focus.
    assert!(
        registered(vcx)
            .iter()
            .zip(hacivat_ui_editor::commands())
            .all(|(enabled, c)| *enabled != c.stub),
        "an editor has the focus"
    );
    assert!(context_stack(vcx).0.contains(&"Editor"));
    // A command runs on the focused editor.
    vcx.simulate_input("SELECT 1;");
    assert!(run(vcx, "editor.select_all"));
    assert_eq!(
        vcx.cx
            .read(|cx| editor.read(cx).snapshot().selection.main().range()),
        0..9
    );
    // Focus elsewhere: disabled again, and nothing runs.
    focus_test_input(vcx);
    assert!(registered(vcx).iter().all(|e| !e));
    assert!(!run(vcx, "editor.select_all"));
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn text_input_copy_still_works_with_the_edit_menu(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    activate(vcx);
    let handle = focus_test_input(vcx);
    vcx.simulate_input("İzmir");
    vcx.simulate_keystrokes(&primary("a"));
    vcx.simulate_keystrokes(&primary("c"));
    vcx.run_until_parked();
    let copied = vcx
        .cx
        .update(|cx| cx.read_from_clipboard())
        .and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("İzmir"));
    assert_eq!(input_value(vcx, &handle), "İzmir");
    // The Edit menu's Copy is the editor's, and it is off while a text input has the focus.
    assert!(!vcx.cx.read(|cx| {
        (cx.global::<ActionRegistry>()
            .get("editor.copy")
            .expect("registered")
            .enabled)(cx)
    }));
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn the_edit_menu_names_what_undo_and_redo_would_do(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    let titles = |vcx: &VisualTestContext| {
        vcx.cx
            .read(hacivat_app::console::commands::edit_menu_history_titles)
    };
    assert_eq!(titles(vcx), ("Undo".into(), "Redo".into()));
    vcx.simulate_input("SELECT");
    assert_eq!(titles(vcx).0, "Undo Typing");
    // Select all closes the typing group; deleting the selection is its own group.
    assert!(run(vcx, "editor.select_all"));
    vcx.simulate_keystrokes("backspace");
    assert_eq!(titles(vcx).0, "Undo Delete");
    assert!(run(vcx, "editor.undo"));
    assert_eq!(titles(vcx).1, "Redo Delete");
    stop_core_runtime_test(cx);
}

// ---- the SQL context -------------------------------------------------------------------------

#[gpui::test]
fn a_connected_console_previews_with_its_sql_context(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.simulate_input("-- x\n\n");
    settle_until(vcx, WAIT, || {
        vcx.cx.read(|cx| {
            hacivat_ui_editor::preview::status_message(editor.read(cx), cx)
                .is_some_and(|m| m.contains("Nothing to run here"))
        })
    });
    stop_core_runtime_test(cx);
}

// ---- autosave --------------------------------------------------------------------------------

/// The autosave file of console `n` of profile `id`.
/// The files next to `path` whose names start with `prefix`.
fn siblings(path: &std::path::Path, prefix: &str) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(path.parent().expect("a folder"))
        .map(|d| {
            d.filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

fn console_file(vcx: &VisualTestContext, id: ProfileId, n: u32) -> std::path::PathBuf {
    paths(vcx)
        .consoles_dir(&id.to_string())
        .join(format!("{n}.sql"))
}

#[gpui::test]
fn autosave_writes_off_the_ui_thread_and_restores(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let pid = profile_id(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.simulate_input("SELECT 'İzmir';");
    let file = console_file(vcx, pid, 1);
    // Nothing before the second has passed, and the UI thread never waits for the write.
    assert!(!file.exists());
    vcx.executor().advance_clock(Duration::from_millis(1100));
    wait_until(vcx, "the autosave", |_| {
        std::fs::read_to_string(&file).is_ok_and(|t| t == "SELECT 'İzmir';")
    });
    let host = vcx.cx.read(|cx| {
        let tab = Consoles::get(cx, id).expect("console").tab;
        hacivat_app::console::view::host_of(cx, tab).expect("host")
    });
    assert_eq!(
        vcx.cx.read(|cx| host.read(cx).autosave_path()).as_deref(),
        Some(file.as_path())
    );

    // A console restored with this binding reopens its saved text.
    let restored = console_file(vcx, pid, 2);
    std::fs::create_dir_all(restored.parent().expect("dir")).expect("dir");
    std::fs::write(&restored, "SELECT 2; -- restored").expect("write");
    let tab = with_ws(vcx, |ws, window, cx| {
        ws.open_console_tab(Some(pid), window, cx)
    })
    .expect("a tab");
    wait_until(vcx, "the restored console", |vcx| {
        vcx.cx
            .read(|cx| Consoles::by_tab(cx, tab))
            .is_some_and(|c| editor_text(vcx, c) == "SELECT 2; -- restored")
    });
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn restored_console_over_20_mb_is_refused_and_kept_on_disk(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    wait_active_console(vcx);
    let pid = profile_id(vcx, "orders-dev");
    let big = console_file(vcx, pid, 2);
    std::fs::create_dir_all(big.parent().expect("dir")).expect("dir");
    let len = (20u64 << 20) + 1;
    std::fs::File::create(&big)
        .and_then(|f| f.set_len(len))
        .expect("a 20 MB file");
    let tab = with_ws(vcx, |ws, window, cx| {
        ws.open_console_tab(Some(pid), window, cx)
    })
    .expect("a tab");
    wait_until(vcx, "the refused console", |vcx| {
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab)).is_some()
    });
    let id = vcx
        .cx
        .read(|cx| Consoles::by_tab(cx, tab))
        .expect("console");
    assert_eq!(editor_text(vcx, id), "");
    // The refused file was moved aside unchanged, and the notice names where (fix round 1, I6).
    let kept = siblings(&big, "2.sql.too-large-");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(std::fs::metadata(&kept[0]).expect("kept").len(), len);
    assert!(!big.exists());
    let kept_name = kept[0]
        .file_name()
        .expect("name")
        .to_string_lossy()
        .to_string();
    let toasts = toast_texts(vcx).join(" ");
    assert!(
        toasts.contains("orders-dev (2)")
            && toasts.contains("20.0 MB")
            && toasts.contains(&kept_name),
        "{toasts}"
    );
    // The console saves its new text to its own file as usual (I6); the kept file is never
    // touched. Waits on the write itself (I9: the write runs on the blocking pool).
    let host = vcx
        .cx
        .read(|cx| hacivat_app::console::view::host_of(cx, tab).expect("host"));
    assert_eq!(
        vcx.cx.read(|cx| host.read(cx).autosave_path()).as_deref(),
        Some(big.as_path())
    );
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    vcx.simulate_input("SELECT 1;");
    vcx.executor().advance_clock(Duration::from_millis(1100));
    wait_until(vcx, "the new text saved", |_| {
        std::fs::read_to_string(&big).is_ok_and(|t| t == "SELECT 1;")
    });
    assert_eq!(std::fs::metadata(&kept[0]).expect("kept").len(), len);
    assert_eq!(
        siblings(&big, "2.sql.").len(),
        1,
        "nothing else moved aside"
    );
    stop_core_runtime_test(cx);
}

// ---- the status segment ----------------------------------------------------------------------

#[gpui::test]
fn typing_notifies_the_status_segment_but_not_the_grid(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    let (segment, results, host) = vcx.cx.read(|cx| {
        let state = Consoles::get(cx, id).expect("console");
        let segment = hacivat_app::console::editor_segment(id, cx).expect("a segment");
        let host = hacivat_app::console::view::host_of(cx, state.tab).expect("host");
        (segment, state.results.clone().expect("results"), host)
    });
    let seg_n = Rc::new(std::cell::Cell::new(0u32));
    let res_n = Rc::new(std::cell::Cell::new(0u32));
    let host_n = Rc::new(std::cell::Cell::new(0u32));
    vcx.cx.update(|cx| {
        let s = seg_n.clone();
        let segment: Entity<hacivat_app::console::status::EditorSegment> =
            segment.clone().downcast().expect("the segment entity");
        cx.observe(&segment, move |_, _| s.set(s.get() + 1))
            .detach();
        let r = res_n.clone();
        cx.observe(&results, move |_, _| r.set(r.get() + 1))
            .detach();
        let h = host_n.clone();
        cx.observe(&host, move |_, _| h.set(h.get() + 1)).detach();
    });
    vcx.simulate_input("abc");
    vcx.run_until_parked();
    assert!(seg_n.get() > 0, "the segment follows the caret");
    assert_eq!(
        res_n.get(),
        0,
        "the results (the grid's model) never hear of typing"
    );
    assert_eq!(host_n.get(), 0, "the console host never hears of typing");
    let status = vcx.cx.read(|cx| {
        let segment: Entity<hacivat_app::console::status::EditorSegment> =
            segment.downcast().expect("the segment entity");
        segment.read(cx).status()
    });
    assert_eq!((status.line, status.column), (1, 4));
    stop_core_runtime_test(cx);
}

// ## m3c-t31-multi (named exception, NOTES surface 14): "3 carets" in the editor segment,
// before the selected count; one caret shows nothing new.
#[gpui::test]
fn the_status_segment_counts_carets(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let id = wait_active_console(vcx);
    activate(vcx);
    let editor = editor_of(vcx, id);
    focus_editor(vcx, &editor);
    in_window(vcx, |_, cx| {
        editor.update(cx, |e, cx| e.set_text("ab\ncd\nef", cx));
    });
    vcx.run_until_parked();
    assert!(!frame_text(vcx).contains("carets"));
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.run_command("editor.add_caret_below", window, cx));
            assert!(e.run_command("editor.add_caret_below", window, cx));
            assert!(e.run_command("editor.select_right", window, cx));
        });
    });
    vcx.run_until_parked();
    let frame = frame_text(vcx);
    assert!(frame.contains("3 carets | 3 selected"), "{frame}");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn a_large_console_opens_in_reduced_mode_with_its_size_in_the_regional_format(
    cx: &mut TestAppContext,
) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    let pid = profile_id(vcx, "orders-dev");
    // 5 MB of SQL: past T0's 4 MB, below 20 MB.
    let line = "SELECT 'İzmir', 1234567;\n";
    let text = line.repeat((5 << 20) / line.len() + 1);
    let tab = in_window(vcx, |window, cx| {
        hacivat_app::console::view::fixtures::open(pid, &text, window, cx)
    })
    .expect("a console tab");
    wait_until(vcx, "the fixture console", |vcx| {
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab)).is_some()
    });
    let id = vcx
        .cx
        .read(|cx| Consoles::by_tab(cx, tab))
        .expect("console");
    let segment: Entity<hacivat_app::console::status::EditorSegment> = vcx
        .cx
        .read(|cx| hacivat_app::console::editor_segment(id, cx))
        .expect("a segment")
        .downcast()
        .expect("the segment entity");
    assert!(vcx.cx.read(|cx| segment.read(cx).reduced()));
    // The T1 banner's size comes from the console's format-locale size text.
    let frame = frame_text(vcx);
    assert!(
        frame.contains("This document is large (5.0 MB), so the editor is in reduced mode."),
        "{frame}"
    );
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn closing_a_console_tab_forgets_it_and_closes_its_own_session(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    connect_and_wait(vcx, "orders-dev");
    let first = wait_active_console(vcx);
    let default = wait_session(vcx, first);
    activate(vcx);
    vcx.simulate_keystrokes(&primary("t"));
    let second = wait_active_console(vcx);
    let own = wait_session(vcx, second);
    assert!(run(vcx, "workspace.close_tab"));
    wait_until(vcx, "the console to be forgotten", |vcx| {
        vcx.cx.read(|cx| Consoles::get(cx, second).is_none())
    });
    wait_until(vcx, "its own session to close", |_| {
        matches!(
            own.state().borrow().state,
            hacivat_session::session::SessionState::Disconnected
        )
    });
    // The profile's default session (the first console's) stays.
    assert!(!matches!(
        default.state().borrow().state,
        hacivat_session::session::SessionState::Disconnected
    ));
    assert!(vcx.cx.read(|cx| Consoles::get(cx, first).is_some()));
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn toolbar_fixtures_show_running_waiting_and_the_lock(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    let pid = profile_id(vcx, "orders-dev");
    let tab = in_window(vcx, |window, cx| {
        hacivat_app::console::view::fixtures::open(pid, "SELECT 1;", window, cx)
    })
    .expect("a console tab");
    wait_until(vcx, "the fixture console", |vcx| {
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab)).is_some()
    });
    vcx.cx.update(|cx| {
        use hacivat_app::console::toolbar::RunUx;
        use hacivat_app::console::view::fixtures;
        fixtures::show_run(tab, RunUx::Running(3), cx);
        fixtures::show_waiting(tab, 4, 4, cx);
        fixtures::show_lock(tab, hacivat_proto::AccessLabel::ReadOnlyGuarded, cx);
    });
    let frame = frame_text(vcx);
    for expected in [
        "Stop",
        "Running",
        "3 s",
        "Waiting for a free connection to orders-dev (4 of 4 in use)",
        "Cancel",
    ] {
        assert!(frame.contains(expected), "{expected}: {frame}");
    }
    stop_core_runtime_test(cx);
}

// ## m3a-f5-demo (DEMO-1): connecting a profile from the Explorer (double-click or Connect, both
// `connection.toggle_connect`) opens a console bound to it and focuses it when none is bound to
// it; an existing one is focused instead; an unbound focused console still binds first.

/// The Explorer's connect of `name`: select its row, then what a double-click (or the menu's
/// Connect) runs.
fn explorer_connect(vcx: &VisualTestContext, name: &str) {
    let id = profile_id(vcx, name);
    vcx.cx.update(|cx| ConnectionsModel::select(cx, Some(id)));
    vcx.run_until_parked();
    assert!(run(vcx, "connection.toggle_connect"), "toggle_connect ran");
}

/// The profile the active tab's console is bound to.
fn active_binding(vcx: &VisualTestContext) -> Option<ProfileId> {
    match with_ws(vcx, |ws, _, _| ws.active_tab_kind()) {
        Some(TabKind::Console { profile, .. }) => profile,
        _ => None,
    }
}

fn console_tabs(vcx: &VisualTestContext) -> usize {
    tab_titles(vcx).len()
}

#[gpui::test]
fn an_explorer_connect_opens_and_focuses_a_console_for_that_profile(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    add_profile(
        vcx,
        test_profile("orders-stg", Some(EnvTag::Staging), "10.0.0.8"),
    );
    activate(vcx);
    let (dev, stg) = (profile_id(vcx, "orders-dev"), profile_id(vcx, "orders-stg"));

    // The unbound focused console binds first (R-M3-37): no new tab.
    explorer_connect(vcx, "orders-dev");
    wait_until(vcx, "orders-dev's console", |vcx| {
        active_binding(vcx) == Some(dev) && active_console(vcx).is_some()
    });
    assert_eq!(tab_titles(vcx), vec!["orders-dev".to_string()]);

    // The focused console is bound to another profile: a new console opens for orders-stg,
    // active and focused.
    explorer_connect(vcx, "orders-stg");
    wait_until(vcx, "orders-stg's console", |vcx| {
        active_binding(vcx) == Some(stg) && active_console(vcx).is_some()
    });
    assert_eq!(
        tab_titles(vcx),
        vec!["orders-dev".to_string(), "orders-stg".to_string()]
    );
    let stg_console = active_console(vcx).expect("the console");
    let stg_editor = editor_of(vcx, stg_console);
    wait_until(vcx, "its editor to take the focus", |vcx| {
        editor_focused(vcx, &stg_editor)
    });

    // Back on orders-dev; orders-stg disconnects and connects again from the Explorer: its
    // console exists, so it is focused, and nothing new opens.
    vcx.cx.update(|cx| ConnectionsModel::disconnect(cx, stg));
    wait_until(vcx, "orders-stg to disconnect", |vcx| {
        matches!(live(vcx, "orders-stg"), LiveState::Disconnected)
    });
    with_ws(vcx, |ws, window, cx| ws.activate_prev_tab(window, cx));
    vcx.run_until_parked();
    assert_eq!(active_binding(vcx), Some(dev));
    explorer_connect(vcx, "orders-stg");
    wait_until(vcx, "orders-stg's console to be focused", |vcx| {
        active_binding(vcx) == Some(stg) && editor_focused(vcx, &stg_editor)
    });
    assert_eq!(console_tabs(vcx), 2);
    stop_core_runtime_test(cx);
}

/// A connect that does not come from the Explorer (the connection dialog, a test helper) keeps
/// R-M3-37 as it was: a bound focused console opens nothing.
#[gpui::test]
fn another_connect_opens_no_console(cx: &mut TestAppContext) {
    let vcx = shell_with_profile(cx, "orders-dev", Some(EnvTag::Dev), 4);
    add_profile(
        vcx,
        test_profile("orders-stg", Some(EnvTag::Staging), "10.0.0.8"),
    );
    activate(vcx);
    connect_and_wait(vcx, "orders-dev");
    wait_active_console(vcx);
    connect_and_wait(vcx, "orders-stg");
    vcx.run_until_parked();
    assert_eq!(tab_titles(vcx), vec!["orders-dev".to_string()]);
    stop_core_runtime_test(cx);
}

/// Review m-8: an Explorer connect cancelled from elsewhere (the capsule's or the dialog's
/// cancel) leaves no intent behind: a later connect of that profile from elsewhere opens no
/// console.
#[gpui::test]
fn an_explorer_connect_cancelled_elsewhere_leaves_no_intent(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", pg_fake().gated());
    add_profile(
        vcx,
        test_profile("orders-dev", Some(EnvTag::Dev), "10.0.0.7"),
    );
    add_profile(
        vcx,
        test_profile("orders-stg", Some(EnvTag::Staging), "10.0.0.8"),
    );
    activate(vcx);
    let stg = profile_id(vcx, "orders-stg");
    // Held at the driver: the Explorer's connect is under way, then cancelled elsewhere.
    explorer_connect(vcx, "orders-stg");
    wait_until(vcx, "orders-stg to be connecting", |vcx| {
        matches!(live(vcx, "orders-stg"), LiveState::Connecting(_))
    });
    vcx.cx
        .update(|cx| ConnectionsModel::cancel_connect(cx, stg));
    wait_until(vcx, "orders-stg to stop", |vcx| {
        !matches!(live(vcx, "orders-stg"), LiveState::Connecting(_))
    });
    fake(vcx).release();
    // orders-dev binds the unbound console; orders-stg then connects from elsewhere.
    connect_and_wait(vcx, "orders-dev");
    wait_active_console(vcx);
    connect_and_wait(vcx, "orders-stg");
    vcx.run_until_parked();
    assert_eq!(tab_titles(vcx), vec!["orders-dev".to_string()]);
    stop_core_runtime_test(cx);
}
