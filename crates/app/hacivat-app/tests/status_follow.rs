//! M3a Task 34: the status bar and the capsule follow the console (DESIGN.md "Status Follows
//! The Tab"; design/m3a-query/NOTES.md surface 6).
//!
//! - The capsule describes the focused console's connection; without one it keeps the M2 rule
//!   (the explorer's selection while it has a live state, else the last connect attempt).
//! - The status bar shows the environment and access of the focused console's active result
//!   tab (else the console's), the user's transaction ("Transaction open · N statements", its
//!   Failed form), rows · timing, "Cursor open" (a button that closes the cursor), then the
//!   console's editor segment.
//!
//! Consoles are Task 1b's `register_test_console` (a real editor over a FakeDriver session on
//! the shell's core runtime, P12). Every wait is on a condition (`wait_until`).

mod support;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Focusable as _, TestAppContext, VisualTestContext};
use hacivat_app::connections::{ConnectionsModel, access_popover, capsule};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::results::ActiveResult;
use hacivat_driver::fake::{FakeDriver, FakeQuery, FakeResultSet, FakeRows, FakeTypedCall};
use hacivat_driver::{ExecOpts, Protocol, TxStatus};
use hacivat_exec::{ResultTab, TabKey};
use hacivat_proto::{AccessLabel, DbmsKind, EnvTag, ProfileId};
use hacivat_results::{
    CloseReason, Completeness, CursorInfo, FetchControl, FetchPolicy, MemoryBudget, ResultId,
    ResultStore, ResultWriter, StoreSource,
};
use hacivat_session::LiveState;
use hacivat_session::session::{
    ClosePolicy, ErrorPolicy, ExecOrigin, ObserverRef, Request, RunEvent, RunId, RunObserver,
    RunSpec, RunUnit, SessionHandle, SessionSnapshot, TxOwner, UnitId,
};
use hacivat_ui::capsule::{CapsuleModel, EnvKind};
use hacivat_ui::panes::TabId;
use hacivat_values::{ColumnMeta, LogicalType, NativeType, ResultSchema, Value};
use support::*;

// ---------------------------------------------------------------------------------------------
// Fixtures

const PROD: &str = "orders-prod";
const STAGING: &str = "orders-stg";

fn pg() -> FakeDriver {
    FakeDriver::new(DbmsKind::Postgres)
}

/// Connects `name` and waits until it is connected.
fn connect_and_wait(vcx: &VisualTestContext, name: &str) {
    connect(vcx, name);
    wait_until(vcx, "the connect to finish", |vcx| {
        !matches!(live(vcx, name), LiveState::Connecting(_))
    });
    assert!(
        matches!(live(vcx, name), LiveState::Connected(_)),
        "{:?}",
        live(vcx, name)
    );
}

/// A shell with two connected profiles, `orders-prod` (production) and `orders-stg` (staging);
/// staging is connected last, so the M2 rule shows it.
fn shell_two(cx: &mut TestAppContext) -> &'static mut VisualTestContext {
    let vcx = shell_with_fake(cx, "en", pg());
    add_profile(
        vcx,
        test_profile(PROD, Some(EnvTag::Production), "10.0.4.12"),
    );
    add_profile(
        vcx,
        test_profile(STAGING, Some(EnvTag::Staging), "10.0.4.13"),
    );
    // ## m3a-t32-console (named exception): a connect binds the focused unbound console since
    // Task 32 (R-M3-37); these tests bring their own consoles, so the connects happen with a
    // non-console tab in front and Console 1 stays unbound.
    with_ws(vcx, |ws, window, cx| {
        ws.open_registered_tab("settings", window, cx)
    });
    connect_and_wait(vcx, PROD);
    connect_and_wait(vcx, STAGING);
    vcx
}

/// A console session of profile `id` over `fake` (as `test_session`, with a fake the test
/// scripts), read-only as the product opens it (`effective_read_only`; fix round 1, I2).
/// ## m3b-t26-prod-unlock: the profile's own flag (a production session is read-write); the
/// production rows of this file now say "production · read-write".
fn session_over(
    vcx: &VisualTestContext,
    id: ProfileId,
    fake: FakeDriver,
) -> (SessionHandle, Arc<FakeDriver>) {
    session_with(vcx, id, fake, None)
}

/// [`session_over`] whose read-only flag is `read_only` whatever the profile says (`None`:
/// as the product decides it).
fn session_with(
    vcx: &VisualTestContext,
    id: ProfileId,
    fake: FakeDriver,
    read_only: Option<bool>,
) -> (SessionHandle, Arc<FakeDriver>) {
    let (rt, mut profile) = vcx.cx.read(|cx| {
        let m = cx.global::<ConnectionsModel>();
        let profile = m.get(id).expect("a saved profile");
        (m.core_runtime().handle(), (*profile).clone())
    });
    profile.read_only = read_only.unwrap_or(profile.read_only);
    futures::executor::block_on(hacivat_session::testing::fake_session(rt, fake, profile))
}

/// A console bound to the profile named `name` over a plain FakeDriver session.
fn console_of(vcx: &VisualTestContext, name: &str) -> ConsoleId {
    let id = profile_id(vcx, name);
    let (session, _) = session_over(vcx, id, pg());
    register_test_console(vcx, id, session)
}

/// Shows console `id`'s tab and gives its editor the focus.
fn focus_console(vcx: &VisualTestContext, id: ConsoleId) {
    activate_tab(vcx, tab_of(vcx, id));
    in_window(vcx, |window, cx| {
        // GPUI reports focus only for the active window.
        window.activate_window();
        let editor = Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor");
        let handle = editor.read(cx).focus_handle(cx);
        // `Window::focus` outside a draw dirties the window: focus events go out in that frame.
        window.focus(&handle, cx);
    });
    // ## m4b-refresh-fix: the frames the focus listeners ask for, delivered as the platform
    // does (never a forced refresh).
    settle_frames(vcx, 16);
}

/// Activates `tab` in the focused pane as Ctrl+Tab does: the focus does not move.
fn activate_tab(vcx: &VisualTestContext, tab: TabId) {
    let tabs = tab_count(vcx);
    for _ in 0..tabs {
        if with_ws(vcx, |ws, _, _| ws.active_tab()) == Some(tab) {
            break;
        }
        with_ws(vcx, |ws, window, cx| ws.activate_next_tab(window, cx));
        vcx.run_until_parked();
    }
    assert_eq!(with_ws(vcx, |ws, _, _| ws.active_tab()), Some(tab));
}

/// The tab of console `id`.
fn tab_of(vcx: &VisualTestContext, id: ConsoleId) -> TabId {
    vcx.cx
        .read(|cx| Consoles::get(cx, id).map(|s| s.tab))
        .expect("a registered console")
}

/// The workspace's first tab: `Console 1`, unbound.
const UNBOUND_TAB: TabId = TabId(0);

/// Takes the focus away from every editor.
/// ## m4b-demofix-11 (F30): to the workspace root, not to nothing: a window left with no focus
/// gives the keyboard back to the focused pane's editor.
fn blur(vcx: &VisualTestContext) {
    let ws = workspace(vcx);
    in_window(vcx, |window, cx| {
        let root = ws.read(cx).focus_handle(cx);
        window.focus(&root, cx);
    });
    // ## m4b-refresh-fix: as `focus_console`.
    settle_frames(vcx, 16);
}

/// Every text the status bar drew (the shared segments in `hacivat-ui`, the connection and
/// console segments of the app, the cursor button), joined by spaces.
fn status(vcx: &VisualTestContext) -> String {
    registry_frame(vcx)
        .into_iter()
        .filter(|r| {
            r.path.contains("hacivat-ui/src/statusbar.rs:")
                || r.path.contains("hacivat-app/src/connections/status.rs:")
                || r.path.ends_with("#button-label-status-cursor")
        })
        .map(|r| r.text.to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

// ## m3a-f2-visual
/// The status bar's chrome labels (all but the message, whose SQL is data) that the last
/// frame drew ellipsized, or laid out and cut away to nothing.
///
/// Fix round 1: the cursor button's label counts (M3), and so does the message (I1): it may
/// ellipsize only once every cell that can give way has left the bar ("hide before
/// truncate", NOTES #7).
fn chrome_cut(vcx: &VisualTestContext) -> Vec<String> {
    let in_bar = |r: &hacivat_ui::text::RenderedText| {
        r.path.contains("hacivat-ui/src/statusbar.rs:")
            || r.path.contains("hacivat-app/src/connections/status.rs:")
            || r.path.contains("hacivat-app/src/console/status.rs:")
            || r.path.ends_with("#button-label-status-cursor")
    };
    let frame = registry_frame(vcx);
    let cut = |r: &hacivat_ui::text::RenderedText| r.truncated || r.clipped || !r.visible;
    // The cells that can give way: all but the environment, the transaction, the cursor and
    // the message.
    let hideable_left = frame.iter().any(|r| {
        in_bar(r)
            && r.visible
            && ![
                "#status-env-label",
                "#status-tx-open",
                "#status-tx-failed",
                "#status-message",
                "#button-label-status-cursor",
            ]
            .iter()
            .any(|id| r.path.ends_with(id))
    });
    frame
        .iter()
        .filter(|r| in_bar(r))
        .filter(|r| !r.path.ends_with("#status-message") || hideable_left)
        .filter(|r| cut(r))
        .map(|r| format!("{} ({})", r.text, r.path))
        .collect()
}

fn capsule_name(vcx: &VisualTestContext) -> (String, EnvKind) {
    match capsule_model(vcx) {
        CapsuleModel::Connection { name, env, .. } => (name.to_string(), env),
        other => panic!("not a connection: {other:?}"),
    }
}

fn snapshot(h: &SessionHandle) -> SessionSnapshot {
    h.state().borrow().clone()
}

fn user_exec(h: &SessionHandle, sql: &str) {
    let ticket = h.submit(Request::Exec {
        sql: sql.to_string(),
        opts: ExecOpts::default(),
        origin: ExecOrigin::User,
    });
    let reply = futures::executor::block_on(ticket.reply).expect("the actor replies");
    assert!(reply.is_ok(), "{sql}: {reply:?}");
}

fn int8() -> LogicalType {
    LogicalType::Int {
        bits: 64,
        signed: true,
    }
}

fn id_cell(row: u64, _: usize) -> Value {
    Value::Int(row as i64)
}

/// A scripted typed query answering `count` generated rows to the text starting `prefix`.
fn select(prefix: &'static str, count: u64) -> FakeQuery {
    FakeQuery {
        prefix,
        sets: vec![FakeResultSet {
            columns: vec![("id", int8())],
            rows: FakeRows::Generated {
                count,
                cell: id_cell,
            },
        }],
        ..Default::default()
    }
}

/// Opens a real store for each result of a run.
struct Stores {
    budget: Arc<MemoryBudget>,
    next: AtomicU64,
    events: Mutex<Vec<RunEvent>>,
}

impl Stores {
    fn new() -> Arc<Stores> {
        Arc::new(Stores {
            budget: MemoryBudget::new(1 << 30, 256 << 20),
            next: AtomicU64::new(1),
            events: Mutex::new(Vec::new()),
        })
    }
}

impl RunObserver for Stores {
    fn open_result(&self, _: UnitId, _: u32, schema: Arc<ResultSchema>) -> ResultWriter {
        let id = ResultId(self.next.fetch_add(1, Ordering::SeqCst));
        let (_store, writer) = ResultStore::new(id, schema, self.budget.clone(), 0);
        writer
    }

    fn event(&self, ev: &RunEvent) {
        self.events.lock().unwrap().push(ev.clone());
    }
}

/// Submits a one-unit run of `sql`.
fn run_one(
    h: &SessionHandle,
    sql: &str,
    suspendable: bool,
) -> hacivat_session::session::RequestTicket {
    let run = RunId(1);
    h.run(RunSpec {
        run,
        units: vec![RunUnit::plain(
            UnitId { run, ordinal: 0 },
            sql.into(),
            Protocol::Extended,
            suspendable,
        )]
        .into(),
        policy: ErrorPolicy::StopOnError,
        fetch: FetchPolicy::default(),
        observer: ObserverRef(Stores::new()),
        // ## m3b-t01c-core-seams
        confirm_deadline: hacivat_session::session::RunSpec::CONFIRM_DEADLINE,
        context_generation: None,
    })
}

/// A source command sink for fixture results (nothing to fetch).
struct NoControl;

impl FetchControl for NoControl {
    fn fetch_more(&self, _: ResultId, _: u64) {}
    fn close(&self, _: ResultId, _: CloseReason) {}
    fn fetch_all(&self, _: ResultId) {}
}

/// Gives console `id` one finished result tab of `rows` rows, timed 12 ms + 119 ms, and makes
/// it the active tab.
fn show_result(vcx: &VisualTestContext, id: ConsoleId, rows: usize) {
    show_result_in(vcx, id, rows, Completeness::Complete);
}

/// [`show_result`] with the result in state `completeness`.
fn show_result_in(vcx: &VisualTestContext, id: ConsoleId, rows: usize, completeness: Completeness) {
    let schema = Arc::new(ResultSchema {
        columns: vec![ColumnMeta {
            name: "id".into(),
            logical: int8(),
            native: NativeType::Pg {
                oid: 20,
                typmod: -1,
                name: "int8".into(),
            },
            origin: None,
        }]
        .into(),
    });
    let values = (0..rows).map(|r| vec![Value::Int(r as i64)]).collect();
    let store = ResultStore::from_rows(schema, values, completeness);
    let source = StoreSource::new(store, Arc::new(NoControl), FetchPolicy::default());
    let key = TabKey {
        console: id.0,
        unit_ordinal: 0,
        result_ordinal: 0,
    };
    let tab = ResultTab {
        key,
        title: "".into(),
        unit: UnitId {
            run: RunId(1),
            ordinal: 0,
        },
        source,
    };
    vcx.cx.update(|cx| {
        let results = Consoles::get(cx, id)
            .and_then(|s| s.results.clone())
            .expect("the console has results");
        results.update(cx, |r, cx| {
            r.apply(&[tab], cx);
            r.set_timing(key, Some(12), Some(119), cx);
            r.set_active(ActiveResult::Tab(0), cx);
        });
    });
    vcx.run_until_parked();
}

fn set_active(vcx: &VisualTestContext, id: ConsoleId, active: ActiveResult) {
    vcx.cx.update(|cx| {
        let results = Consoles::get(cx, id)
            .and_then(|s| s.results.clone())
            .expect("the console has results");
        results.update(cx, |r, cx| r.set_active(active, cx));
    });
    vcx.run_until_parked();
}

// ---------------------------------------------------------------------------------------------
// The capsule follows the focused console

#[gpui::test]
fn focusing_a_production_or_staging_console_swaps_the_capsule(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let prod = console_of(vcx, PROD);
    let staging = console_of(vcx, STAGING);
    // No editor has the focus yet; the staging console's tab, opened last, is the active one.
    assert_eq!(capsule_name(vcx), (STAGING.to_string(), EnvKind::Staging));

    focus_console(vcx, prod);
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));
    let s = status(vcx);
    assert!(s.contains("production · read-write"), "{s}");
    assert!(!s.contains("staging"), "{s}");

    focus_console(vcx, staging);
    assert_eq!(capsule_name(vcx), (STAGING.to_string(), EnvKind::Staging));
    let s = status(vcx);
    assert!(s.contains("staging · read-write"), "{s}");
    assert!(!s.contains("production"), "{s}");

    // Back to production; the focus then leaves the editor for the results (no explorer
    // pick): the console the user was in is still the one described.
    focus_console(vcx, prod);
    blur(vcx);
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));

    // Picking a connection in the explorer hands the capsule back to the M2 rule.
    let staging_id = profile_id(vcx, STAGING);
    vcx.cx
        .update(|cx| ConnectionsModel::select(cx, Some(staging_id)));
    vcx.run_until_parked();
    assert_eq!(capsule_name(vcx), (STAGING.to_string(), EnvKind::Staging));
    stop_core_runtime_test(cx);
}

// ---------------------------------------------------------------------------------------------
// The environment and rows follow the active result tab

#[gpui::test]
fn switching_result_tabs_swaps_the_env_segment(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let prod = console_of(vcx, PROD);
    let staging = console_of(vcx, STAGING);
    show_result(vcx, prod, 3);
    show_result(vcx, staging, 5);

    focus_console(vcx, prod);
    let s = status(vcx);
    assert!(s.contains("production · read-write"), "{s}");
    assert!(s.contains("3 rows · 131 ms"), "{s}");

    // Switching to the staging console's result swaps the environment and the rows together.
    focus_console(vcx, staging);
    let s = status(vcx);
    assert!(s.contains("staging · read-write"), "{s}");
    assert!(s.contains("5 rows · 131 ms"), "{s}");
    assert!(!s.contains("production") && !s.contains("3 rows"), "{s}");

    // The Output tab has no result: the console's own segments, without rows.
    set_active(vcx, staging, ActiveResult::Output);
    let s = status(vcx);
    assert!(s.contains("staging · read-write"), "{s}");
    assert!(!s.contains("rows"), "{s}");

    // A result tab keeps the access recorded while its connection was up (fail closed: a
    // drop never upgrades it), while the console's own segments say the connection is gone.
    set_active(vcx, staging, ActiveResult::Tab(0));
    let staging_id = profile_id(vcx, STAGING);
    vcx.cx
        .update(|cx| ConnectionsModel::disconnect(cx, staging_id));
    wait_until(vcx, "staging to disconnect", |vcx| {
        live(vcx, STAGING) == LiveState::Disconnected
    });
    let s = status(vcx);
    assert!(s.contains("staging · read-write"), "{s}");
    assert!(s.contains("5 rows · 131 ms"), "{s}");
    set_active(vcx, staging, ActiveResult::Output);
    let s = status(vcx);
    assert!(s.contains("No connection"), "{s}");
    stop_core_runtime_test(cx);
}

// ---------------------------------------------------------------------------------------------
// Transactions and cursors

#[gpui::test]
fn transaction_segment_only_for_user_transactions(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging_id = profile_id(vcx, STAGING);

    // The user's transaction: shown with its statements.
    let (user, _) = session_over(vcx, staging_id, pg().tracks_transactions());
    let user_console = register_test_console(vcx, staging_id, user.clone());
    focus_console(vcx, user_console);
    assert!(!status(vcx).contains("Transaction"), "{}", status(vcx));
    user_exec(&user, "BEGIN");
    user_exec(&user, "UPDATE t SET a = 1");
    let tx = snapshot(&user).tx;
    assert_eq!((tx.status, tx.owner), (TxStatus::InTx, TxOwner::User));
    // BEGIN is transaction control, not a statement of the transaction (M10).
    wait_until(vcx, "the transaction segment", |vcx| {
        status(vcx).contains("Transaction open · 1 statement")
    });
    user_exec(&user, "UPDATE t SET b = 2");
    wait_until(vcx, "the second statement", |vcx| {
        status(vcx).contains("Transaction open · 2 statements")
    });
    user_exec(&user, "COMMIT");
    wait_until(vcx, "the segment to go", |vcx| {
        !status(vcx).contains("Transaction")
    });

    // Hacivat's own transaction around a PostgreSQL cursor (owner Cursor) is not the user's.
    // (Staging: a production profile starts in Manual mode, where every transaction is the
    // user's.)
    let (cursor, _) = session_over(
        vcx,
        staging_id,
        pg().tracks_transactions()
            .queries(vec![select("SELECT", 1_000_000)]),
    );
    let cursor_console = register_test_console(vcx, staging_id, cursor.clone());
    let _ticket = run_one(&cursor, "SELECT * FROM big", true);
    poll_until("the cursor to open", || snapshot(&cursor).cursor.is_some());
    let tx = snapshot(&cursor).tx;
    assert_eq!((tx.status, tx.owner), (TxStatus::InTx, TxOwner::Cursor));
    focus_console(vcx, cursor_console);
    wait_until(vcx, "the cursor segment", |vcx| {
        status(vcx).contains("Cursor open")
    });
    assert!(!status(vcx).contains("Transaction"), "{}", status(vcx));
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn failed_transaction_segment_says_so(cx: &mut TestAppContext) {
    // The ledger's case (T18 ruling 4 / M6): a PostgreSQL unit that cannot suspend, stopped
    // inside the user's transaction after the 1 s grace, fails that transaction; the status
    // bar says so (P16), and never "Transaction open".
    let vcx = shell_two(cx);
    let staging_id = profile_id(vcx, STAGING);
    let slow = FakeQuery {
        first_delay: Duration::from_secs(60),
        ..select("UPDATE", 10)
    };
    let (h, fake) = session_over(
        vcx,
        staging_id,
        pg().tracks_transactions().queries(vec![slow]),
    );
    let console = register_test_console(vcx, staging_id, h.clone());
    focus_console(vcx, console);
    user_exec(&h, "BEGIN");
    let ticket = run_one(&h, "UPDATE t SET a = 1 RETURNING *", false);
    poll_until("the unit to reach the driver", || {
        fake.typed_log()
            .iter()
            .any(|c| matches!(c, FakeTypedCall::Query(_)))
    });
    let _cancel = ticket.cancel(&h);
    wait_until(vcx, "the transaction to fail", |_| {
        snapshot(&h).tx.status == TxStatus::Failed
    });
    assert_eq!(snapshot(&h).tx.owner, TxOwner::User);
    wait_until(vcx, "the failed segment", |vcx| {
        status(vcx).contains("Transaction failed · roll back to end it")
    });
    assert!(!status(vcx).contains("Transaction open"), "{}", status(vcx));
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn cursor_open_segment_closes_the_cursor(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging_id = profile_id(vcx, STAGING);
    let (h, fake) = session_over(
        vcx,
        staging_id,
        pg().tracks_transactions()
            .queries(vec![select("SELECT", 1_000_000)]),
    );
    let console = register_test_console(vcx, staging_id, h.clone());
    focus_console(vcx, console);
    assert!(!status(vcx).contains("Cursor open"), "{}", status(vcx));
    let _ticket = run_one(&h, "SELECT * FROM big", true);
    poll_until("the cursor to open", || snapshot(&h).cursor.is_some());
    wait_until(vcx, "the cursor segment", |vcx| {
        status(vcx).contains("Cursor open")
    });

    click(vcx, "button-status-cursor");
    wait_until(vcx, "the cursor to close", |_| {
        snapshot(&h).cursor.is_none()
    });
    assert!(
        fake.typed_log()
            .iter()
            .any(|c| matches!(c, FakeTypedCall::Close(_))),
        "{:?}",
        fake.typed_log()
    );
    wait_until(vcx, "the segment to go", |vcx| {
        !status(vcx).contains("Cursor open")
    });
    stop_core_runtime_test(cx);
}

// ## m4-t33d (R-T33-1, M3a NOTES surface 6 "Keyboard": Cursor open is a button, a Tab stop in
// the status bar's focus group; Enter or Space closes the cursor).
#[gpui::test]
fn cursor_open_segment_is_a_tab_stop_and_enter_closes(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging_id = profile_id(vcx, STAGING);
    let (h, _fake) = session_over(
        vcx,
        staging_id,
        pg().tracks_transactions()
            .queries(vec![select("SELECT", 1_000_000)]),
    );
    let console = register_test_console(vcx, staging_id, h.clone());
    focus_console(vcx, console);
    let _ticket = run_one(&h, "SELECT * FROM big", true);
    poll_until("the cursor to open", || snapshot(&h).cursor.is_some());
    wait_until(vcx, "the cursor segment", |vcx| {
        status(vcx).contains("Cursor open")
    });
    let segment = handle_of(vcx, "button-status-cursor");
    assert!(
        snapshot(&h).cursor.is_some(),
        "learning the handle clicked nothing"
    );
    assert!(
        tab_order(vcx).contains(&segment),
        "Cursor open is a Tab stop"
    );
    in_window(vcx, |window, cx| window.focus(&segment, cx));
    vcx.simulate_keystrokes("enter");
    vcx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    wait_until(vcx, "the cursor to close", |_| {
        snapshot(&h).cursor.is_none()
    });
    // ## m4-t33d-fr1 (ruling R-T33d-5): the segment goes with the cursor; the focus lands on
    // the active pane's default (the console's editor), not on the undrawn segment.
    wait_until(vcx, "the segment to go", |vcx| {
        !status(vcx).contains("Cursor open")
    });
    redraw_full(vcx);
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, console)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
            .read(cx)
            .focus_handle(cx)
    });
    assert_focus_on(vcx, "the console's editor", &editor);
    stop_core_runtime_test(cx);
}

// ---------------------------------------------------------------------------------------------
// The narrow window

#[gpui::test]
fn at_960_in_turkish_the_trust_segments_keep_their_place(cx: &mut TestAppContext) {
    // NOTES surface 6, "960 in Turkish with everything on": the environment, the transaction
    // and the cursor never give way; the version and the encryption do first.
    let vcx = shell_with_fake(cx, "tr", pg());
    add_profile(
        vcx,
        test_profile(STAGING, Some(EnvTag::Staging), "10.0.4.13"),
    );
    connect_and_wait(vcx, STAGING);
    let staging_id = profile_id(vcx, STAGING);
    // The user's transaction, and a cursor inside it (a savepoint of Hacivat's).
    let (h, _) = session_over(
        vcx,
        staging_id,
        pg().tracks_transactions()
            .queries(vec![select("SELECT", 1_000_000)]),
    );
    let console = register_test_console(vcx, staging_id, h.clone());
    user_exec(&h, "BEGIN");
    let now = std::time::Instant::now();
    show_result_in(
        vcx,
        console,
        10_000,
        Completeness::Suspended(CursorInfo {
            opened_at: now,
            last_fetch: now,
            holds_tx: true,
            idle_bound: Duration::from_secs(600),
        }),
    );
    let _ticket = run_one(&h, "SELECT * FROM big", true);
    poll_until("the cursor to open", || snapshot(&h).cursor.is_some());
    focus_console(vcx, console);
    vcx.simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    // ## m3b-po-copy (named exception, PO M3b-28): "transaction" stays English in Turkish.
    wait_until(vcx, "the transaction and cursor segments", |vcx| {
        let s = status(vcx);
        s.contains("Transaction açık") && s.contains("İmleç açık")
    });
    let bar = vcx.debug_bounds("status-bar").expect("the status bar");
    let env = vcx.debug_bounds("status-env").expect("the environment");
    let tx = vcx.debug_bounds("status-tx").expect("the transaction");
    let cursor = vcx
        .debug_bounds("button-status-cursor")
        .expect("the cursor button");
    assert!(env.right() <= tx.left(), "{env:?} {tx:?}");
    assert!(tx.right() <= cursor.left(), "{tx:?} {cursor:?}");
    assert!(cursor.right() <= bar.right(), "{cursor:?} in {bar:?}");
    let s = status(vcx);
    assert!(s.contains("hazırlık · okuma-yazma"), "{s}");
    // ## m3a-f2-visual (named exception in Task 34's test): a cell gives way whole, so no
    // chrome ellipsizes ("ş…") and no cell is cut to a blank sliver, at 960 and at every width
    // up to where nothing gives way; the transaction and the cursor stay at every width.
    // Rows · timing gives way last (NOTES surface 6): this test's text metrics are wider than
    // the shipped fonts', so at its 960 px the empty console's sentence leaves no room for it;
    // it is checked where it fits (the shots check it at 960 in Turkish, `status-everything`).
    for width in (960..=1400).step_by(7) {
        vcx.simulate_resize(gpui::size(gpui::px(width as f32), gpui::px(600.0)));
        vcx.run_until_parked();
        let cut = chrome_cut(vcx);
        assert!(
            cut.is_empty(),
            "{width}: chrome cut in the status bar: {cut:?}"
        );
        let s = status(vcx);
        assert!(
            s.contains("Transaction açık") && s.contains("İmleç açık"),
            "{width}: {s}"
        );
    }
    let s = status(vcx);
    // More rows may come: "10,000+".
    assert!(s.contains("+ satır · 131 ms"), "{s}");
    vcx.simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    vcx.run_until_parked();
    // The cells that gave way leave no trace: never two seams side by side, at 960 and at
    // every width up to where nothing gives way (odd steps, so some cell is caught mid-way).
    #[cfg(feature = "scene-check")]
    for width in (960..=1400).step_by(7) {
        vcx.simulate_resize(gpui::size(gpui::px(width as f32), gpui::px(600.0)));
        vcx.run_until_parked();
        let bar = vcx.debug_bounds("status-bar").expect("the status bar");
        // Without the language segment's own seam, the last: a full bar's last left segment
        // meets it with no room between (the M2b bar).
        let mut seams = visible_seams(vcx, bar);
        seams.pop();
        assert!(seams.len() >= 3, "{width}: {seams:?}");
        assert!(
            seams.windows(2).all(|w| w[1] - w[0] > 3.0),
            "{width}: stacked seams at {seams:?}"
        );
    }
    stop_core_runtime_test(cx);
}

/// The x positions (logical px) of the seams the last frame shows inside `bar`: 1 px fills and
/// left or right borders in the `seam` colour, where their content mask lets them show.
#[cfg(feature = "scene-check")]
fn visible_seams(vcx: &mut VisualTestContext, bar: gpui::Bounds<gpui::Pixels>) -> Vec<f32> {
    use hacivat_ui_core::theme::Theme;
    let seam = vcx
        .cx
        .read(|cx| gpui::Rgba::from(Theme::get(cx).tokens.colors.seam.to_hsla()));
    let same = |c: gpui::Hsla| {
        let c = gpui::Rgba::from(c);
        (c.r - seam.r).abs() < 0.01
            && (c.g - seam.g).abs() < 0.01
            && (c.b - seam.b).abs() < 0.01
            && c.a > 0.5
    };
    vcx.update(|window, _| {
        let scale = window.scale_factor();
        let (top, bottom) = (f32::from(bar.top()), f32::from(bar.bottom()));
        let mut xs = Vec::new();
        for q in &window.rendered_scene().quads {
            let (y, h) = (q.bounds.origin.y.0 / scale, q.bounds.size.height.0 / scale);
            if y + h <= top + 2.0 || y >= bottom {
                continue;
            }
            let (left, width) = (q.bounds.origin.x.0 / scale, q.bounds.size.width.0 / scale);
            let mut at = Vec::new();
            if q.background.as_solid().is_some_and(same) && width <= 1.5 {
                at.push(left);
            }
            if same(q.border_color) {
                if q.border_widths.left.0 > 0.0 {
                    at.push(left);
                }
                if q.border_widths.right.0 > 0.0 {
                    at.push(left + width - 1.0);
                }
            }
            let mask_left = q.content_mask.bounds.origin.x.0 / scale;
            let mask_right = mask_left + q.content_mask.bounds.size.width.0 / scale;
            xs.extend(
                at.into_iter()
                    .filter(|x| *x + 1.0 > mask_left && *x < mask_right),
            );
        }
        xs.sort_by(f32::total_cmp);
        // ## m3a-t33-exec-ui (named exception): two 1 px seams less than a pixel apart overlap
        // and draw as one line (the last cell's seam on the bar's own, when that cell gave way
        // to a fractional width: since Task 33 an empty console shows the preview's sentence,
        // a weighted cell, last in the row).
        xs.dedup_by(|a, b| (*a - *b).abs() < 1.0);
        xs
    })
}

// ---------------------------------------------------------------------------------------------
// The transient message

#[gpui::test]
fn the_editors_sentence_shows_until_the_text_changes(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    let editor = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.editor.clone()))
        .expect("an editor");
    // ## m3a-t33-exec-ui (named exception): since Task 33 a console has its SQL context and the
    // Run preview speaks; an empty console's preview says "Nothing to run here" (M7's
    // sentence). A statement under the caret keeps the bar quiet before the describe.
    vcx.cx.update(|cx| {
        editor.update(cx, |v, cx| {
            v.set_text("SELECT 1", cx);
            v.select_range(8..8, cx);
        })
    });
    focus_console(vcx, staging);
    assert_eq!(text_of(vcx, "status-message"), None);
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            assert!(v.run_command("editor.describe_exec_range", window, cx));
        });
    });
    vcx.run_until_parked();
    let said = vcx
        .cx
        .read(|cx| hacivat_ui_editor::commands::status_message(editor.read(cx)))
        .expect("the editor said a sentence");
    let shown = text_of(vcx, "status-message").expect("the status bar shows it");
    assert_eq!(shown, said.replace(['\u{2068}', '\u{2069}'], ""));
    // Typing ends the sentence (the editor's rule); the bar follows.
    vcx.simulate_keystrokes("x");
    assert_eq!(text_of(vcx, "status-message"), None);
    stop_core_runtime_test(cx);
}

// ---------------------------------------------------------------------------------------------
// Fix round 1: the active tab (C1), the session's own access (I2), a session that ended (I3),
// session swaps and closed consoles (M8), the preview sentence (M7)

#[gpui::test]
fn a_tab_switch_without_focus_follows_the_active_console(cx: &mut TestAppContext) {
    // C1: Ctrl+Tab (or a click on the tab) moves no focus. From a focused staging console to
    // the production console's tab, the bar and the capsule must say production.
    let vcx = shell_two(cx);
    let prod = console_of(vcx, PROD);
    let staging = console_of(vcx, STAGING);
    focus_console(vcx, staging);
    assert_eq!(capsule_name(vcx), (STAGING.to_string(), EnvKind::Staging));

    activate_tab(vcx, tab_of(vcx, prod));
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));
    let s = status(vcx);
    assert!(s.contains("production · read-write"), "{s}");
    assert!(!s.contains("staging"), "{s}");

    // And back, still without moving the focus.
    activate_tab(vcx, tab_of(vcx, staging));
    assert_eq!(capsule_name(vcx), (STAGING.to_string(), EnvKind::Staging));

    // A tab that is not a bound console: the M2 rule. Production is picked in the explorer
    // first, so the M2 answer differs from the console that was shown.
    let prod_id = profile_id(vcx, PROD);
    vcx.cx
        .update(|cx| ConnectionsModel::select(cx, Some(prod_id)));
    vcx.run_until_parked();
    activate_tab(vcx, UNBOUND_TAB);
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn the_console_session_access_wins_when_it_protects_less(cx: &mut TestAppContext) {
    // I2: the profile's default connection reads read-only, but this console's own session is
    // read-write (opened before the profile changed, say). The bar and the capsule must never
    // claim the protection the session does not enforce.
    // ## m3b-t26-prod-unlock: the production policy no longer makes the default connection
    // read-only; the test sets that premise on the live state, as the next test does.
    let vcx = shell_two(cx);
    let prod_id = profile_id(vcx, PROD);
    vcx.cx.update(|cx| {
        let m = cx.global_mut::<ConnectionsModel>();
        let LiveState::Connected(mut info) = m.live(prod_id) else {
            panic!("production is connected");
        };
        std::sync::Arc::make_mut(&mut info).access = AccessLabel::ReadOnlyGuarded;
        m.set_live(prod_id, LiveState::Connected(info));
    });
    vcx.run_until_parked();
    let (h, _) = session_with(vcx, prod_id, pg(), Some(false));
    assert!(!snapshot(&h).read_only);
    let console = register_test_console(vcx, prod_id, h);
    focus_console(vcx, console);
    let s = status(vcx);
    assert!(s.contains("production · read-write"), "{s}");
    assert!(!s.contains("read-only"), "{s}");
    match capsule_model(vcx) {
        CapsuleModel::Connection {
            access, read_only, ..
        } => {
            assert_eq!(access.as_ref(), "read-write");
            assert!(!read_only);
        }
        other => panic!("not a connection: {other:?}"),
    }
    // Round 2 (N1): nothing explains a read-only access the session does not have: the
    // palette's "Explain read-only access" is off and runs nothing.
    assert!(!vcx.cx.read(capsule::has_access_explanation));
    assert!(
        vcx.cx
            .read(|cx| access_popover::facts_for(cx, prod_id))
            .is_none()
    );
    assert!(!run(vcx, "connection.explain_access"));
    assert!(!layer_ids(vcx).iter().any(|l| l.contains("popover")));
    // A result tab's recorded label does not outrank the session either.
    show_result(vcx, console, 3);
    let s = status(vcx);
    assert!(s.contains("production · read-write"), "{s}");
    assert!(s.contains("3 rows"), "{s}");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn a_guarded_session_is_never_explained_as_enforced(cx: &mut TestAppContext) {
    // Round 2 (N1): the default connection reads "enforced by the server's role"; this
    // console's session is only guarded. The bar, the capsule and the explanation say guarded.
    let vcx = shell_two(cx);
    let prod_id = profile_id(vcx, PROD);
    vcx.cx.update(|cx| {
        let m = cx.global_mut::<ConnectionsModel>();
        let LiveState::Connected(mut info) = m.live(prod_id) else {
            panic!("production is connected");
        };
        std::sync::Arc::make_mut(&mut info).access = AccessLabel::ReadOnlyEnforced;
        m.set_live(prod_id, LiveState::Connected(info));
    });
    vcx.run_until_parked();
    // ## m3b-t26-prod-unlock: a guarded console session by its own flag (the production policy
    // that made it so is gone).
    let (h, _) = session_with(vcx, prod_id, pg(), Some(true));
    assert_eq!(snapshot(&h).access, AccessLabel::ReadOnlyGuarded);
    let console = register_test_console(vcx, prod_id, h);
    focus_console(vcx, console);
    let s = status(vcx);
    assert!(s.contains("production · read-only (guarded)"), "{s}");
    assert!(!s.contains("enforced"), "{s}");
    match capsule_model(vcx) {
        CapsuleModel::Connection { access, .. } => {
            assert_eq!(access.as_ref(), "read-only (guarded)");
        }
        other => panic!("not a connection: {other:?}"),
    }
    assert!(vcx.cx.read(capsule::has_access_explanation));
    let facts = vcx
        .cx
        .read(|cx| access_popover::facts_for(cx, prod_id))
        .expect("a read-only connection is explained");
    assert_eq!(facts.access, AccessLabel::ReadOnlyGuarded);
    // Without a console the default connection is described again, as it is: enforced.
    activate_tab(vcx, UNBOUND_TAB);
    let facts = vcx
        .cx
        .read(|cx| access_popover::facts_for(cx, prod_id))
        .expect("a read-only connection is explained");
    assert_eq!(facts.access, AccessLabel::ReadOnlyEnforced);
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn a_closed_session_shows_no_transaction(cx: &mut TestAppContext) {
    // I3: closing rolls the user's transaction back; the session publishes Disconnected but
    // keeps the last transaction state. The bar must not show a transaction that is gone.
    let vcx = shell_two(cx);
    let staging_id = profile_id(vcx, STAGING);
    let (h, _) = session_over(vcx, staging_id, pg().tracks_transactions());
    let console = register_test_console(vcx, staging_id, h.clone());
    focus_console(vcx, console);
    user_exec(&h, "BEGIN");
    user_exec(&h, "UPDATE t SET a = 1");
    wait_until(vcx, "the transaction segment", |vcx| {
        status(vcx).contains("Transaction open")
    });
    futures::executor::block_on(h.close(ClosePolicy::RollBack)).expect("the session closes");
    wait_until(vcx, "the segment to go", |vcx| {
        !status(vcx).contains("Transaction")
    });
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn a_new_session_for_the_console_is_followed_and_a_closed_console_is_not_watched(
    cx: &mut TestAppContext,
) {
    // M8: rebinding a console to another session watches the new one; closing a console
    // drops its watcher.
    let vcx = shell_two(cx);
    let staging_id = profile_id(vcx, STAGING);
    let (old, _) = session_over(vcx, staging_id, pg().tracks_transactions());
    let console = register_test_console(vcx, staging_id, old.clone());
    focus_console(vcx, console);
    assert_eq!(
        vcx.cx
            .read(hacivat_app::connections::status::watched_sessions),
        1
    );
    user_exec(&old, "BEGIN");
    wait_until(vcx, "the old session's transaction", |vcx| {
        status(vcx).contains("Transaction open · 0 statements")
    });

    let (new, _) = session_over(vcx, staging_id, pg().tracks_transactions());
    vcx.cx.update(|cx| {
        Consoles::update(cx, console, |s| s.session = Some(new.clone()));
    });
    wait_until(vcx, "the old transaction to leave the bar", |vcx| {
        !status(vcx).contains("Transaction")
    });
    user_exec(&new, "BEGIN");
    user_exec(&new, "UPDATE t SET a = 1");
    wait_until(vcx, "the new session's transaction", |vcx| {
        status(vcx).contains("Transaction open · 1 statement")
    });
    // The old session changes no more than the bar's mirror of it: it is not watched.
    user_exec(&old, "UPDATE t SET a = 1");
    user_exec(&old, "UPDATE t SET a = 2");
    vcx.run_until_parked();
    assert!(
        status(vcx).contains("Transaction open · 1 statement"),
        "{}",
        status(vcx)
    );
    assert_eq!(
        vcx.cx
            .read(hacivat_app::connections::status::watched_sessions),
        1
    );

    vcx.cx.update(|cx| Consoles::remove(cx, console));
    vcx.run_until_parked();
    assert_eq!(
        vcx.cx
            .read(hacivat_app::connections::status::watched_sessions),
        0
    );
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn the_preview_sentence_shows_when_there_is_nothing_to_run(cx: &mut TestAppContext) {
    // M7: Task 28's `preview::status_message` reaches the bar ("Nothing to run here").
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    // What the console host does once the console is connected (Tasks 32 and 33): the editor
    // knows it is connected, the language service has the console's dialect.
    in_window(vcx, |_, cx| {
        let state = Consoles::get(cx, staging).expect("the console").clone();
        let editor = state.editor.expect("an editor");
        let service = state.service.expect("its language service");
        let doc = editor.read(cx).doc();
        editor.update(cx, |v, cx| {
            v.set_doc_context(
                hacivat_ui_editor::DocContext {
                    connected: true,
                    tier: v.status().tier,
                },
                cx,
            );
        });
        service.set_sql_context(
            doc,
            sql_dialect::DialectCtx::new(sql_dialect::DialectId::Postgres, None),
            sql_dialect::ClientFlavor::Psql,
            cx,
        );
    });
    focus_console(vcx, staging);
    vcx.simulate_keystrokes("- - space x enter enter");
    settle_until(vcx, Duration::from_secs(10), || {
        text_of(vcx, "status-message").as_deref() == Some("Nothing to run here")
    });
    stop_core_runtime_test(cx);
}

// ---------------------------------------------------------------------------------------------
// M2 behaviour without a console

#[gpui::test]
fn without_a_console_the_m2_behaviour_is_unchanged(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    // The last connect attempt (staging), with its M2 segments.
    assert_eq!(capsule_name(vcx), (STAGING.to_string(), EnvKind::Staging));
    let s = status(vcx);
    assert!(s.contains("staging · read-write"), "{s}");
    assert!(s.contains("unencrypted"), "{s}");
    assert!(!s.contains("Transaction") && !s.contains("rows"), "{s}");
    // The explorer's selection while it has a live state.
    let prod_id = profile_id(vcx, PROD);
    vcx.cx
        .update(|cx| ConnectionsModel::select(cx, Some(prod_id)));
    vcx.run_until_parked();
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));
    assert!(
        status(vcx).contains("production · read-write"),
        "{}",
        status(vcx)
    );
    // A console whose tab is not the active one changes nothing; the unbound console is not
    // followed either.
    let _staging = console_of(vcx, STAGING);
    activate_tab(vcx, UNBOUND_TAB);
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));
    assert!(
        status(vcx).contains("production · read-write"),
        "{}",
        status(vcx)
    );
    stop_core_runtime_test(cx);
}

// ---------------------------------------------------------------------------------------------
// ## m3c-t41-chrome: the status bar's Reduced mode and order (F2 M8 = T34 M6; design/m3b-safe
// M3c-35, surface 24), and the chrome carries (the palette, a closed console's key context,
// "Nothing to run here", the results' regional display, the empty console's placeholder, a
// click on the active tab).

/// The status bar's debug bounds of `selector`, when drawn.
fn bounds_of(
    vcx: &mut VisualTestContext,
    selector: &'static str,
) -> Option<gpui::Bounds<gpui::Pixels>> {
    vcx.debug_bounds(selector)
}

/// Whether the window shows the label `#id`, visible and painted.
/// ## m4-t33-flaky3: read from a frame that renders every view ([`full_frame`]): the last
/// frame alone lacks the texts of a cached view it reused (the console's editor), so the
/// placeholder could go missing for good after a late status update.
fn drawn(vcx: &VisualTestContext, id: &str) -> bool {
    let needle = format!("#{id}");
    full_frame(vcx)
        .iter()
        .any(|r| r.path.ends_with(&needle) && r.visible && r.painted_px > 0.0)
}

/// A console over a 5 MB text: its editor opens in reduced mode (T1), with two lines selected.
fn reduced_console(vcx: &VisualTestContext) -> ConsoleId {
    let id = profile_id(vcx, STAGING);
    let line = "SELECT 'İzmir', 1234567;\n";
    let text = line.repeat((5 << 20) / line.len() + 1);
    let tab = in_window(vcx, |window, cx| {
        hacivat_app::console::view::fixtures::open(id, &text, window, cx)
    })
    .expect("a console tab");
    wait_until(vcx, "the fixture console", |vcx| {
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab)).is_some()
    });
    let console = vcx
        .cx
        .read(|cx| Consoles::by_tab(cx, tab))
        .expect("console");
    let editor = vcx
        .cx
        .read(|cx| Consoles::get(cx, console).and_then(|s| s.editor.clone()))
        .expect("an editor");
    in_window(vcx, |_, cx| {
        editor.update(cx, |e, cx| e.select_range(0..40, cx))
    });
    focus_console(vcx, console);
    console
}

#[gpui::test]
fn reduced_mode_never_gives_way(cx: &mut TestAppContext) {
    // NOTES surface 6 and 24: "Reduced mode" is a trust signal and never gives way; the
    // selected count gives way before the path, Ln/Col after it.
    let vcx = shell_two(cx);
    // The long pseudo-locale makes the path give way at the narrowest window.
    #[cfg(feature = "pseudo")]
    switch_to(vcx, "tr-XT");
    reduced_console(vcx);
    wait_until(vcx, "the reduced cell", |vcx| {
        drawn(vcx, "editor-segment-reduced")
    });
    let mut path_gone_with_lncol = false;
    for width in (960..=1400).rev().step_by(7) {
        vcx.simulate_resize(gpui::size(gpui::px(width as f32), gpui::px(600.0)));
        vcx.run_until_parked();
        assert!(
            drawn(vcx, "editor-segment-reduced"),
            "{width}: Reduced mode gave way"
        );
        let cut = chrome_cut(vcx);
        assert!(cut.is_empty(), "{width}: chrome cut: {cut:?}");
        let (path, lncol, selected) = (
            drawn(vcx, "status-path"),
            drawn(vcx, "editor-segment-lncol"),
            drawn(vcx, "editor-segment-selected"),
        );
        assert!(
            !selected || path,
            "{width}: the selected count outlived the path"
        );
        assert!(!path || lncol, "{width}: Ln/Col gave way before the path");
        path_gone_with_lncol |= !path && lncol;
    }
    #[cfg(feature = "pseudo")]
    assert!(
        path_gone_with_lncol,
        "some width shows Ln/Col after the path gave way"
    );
    let _ = path_gone_with_lncol;
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn editor_segment_sits_before_the_version(cx: &mut TestAppContext) {
    // M3c-35 (the M3a NOTES order): the editor segment and the version form the right group,
    // right-aligned before the language segment; the segment comes first.
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    focus_console(vcx, staging);
    vcx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    vcx.run_until_parked();
    let lncol = bounds_of(vcx, "status-cell-lncol").expect("the Ln/Col cell");
    let version = bounds_of(vcx, "status-version").expect("the version");
    let env = bounds_of(vcx, "status-env").expect("the environment");
    let bar = bounds_of(vcx, "status-bar").expect("the status bar");
    assert!(lncol.right() <= version.left(), "{lncol:?} {version:?}");
    // Right-aligned: the room left over sits between the left group and the editor segment.
    let mid = bar.left() + bar.size.width / 2.0;
    assert!(
        lncol.left() > mid,
        "{lncol:?} is not in the right group of {bar:?}"
    );
    assert!(env.right() < mid, "{env:?}");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn palette_runs_editor_commands_in_the_editor(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    let editor = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.editor.clone()))
        .expect("an editor");
    in_window(vcx, |_, cx| {
        editor.update(cx, |e, cx| {
            e.set_text("SELECT 1", cx);
            e.select_range(0..0, cx);
        })
    });
    focus_console(vcx, staging);
    assert!(run(vcx, "workspace.command_palette"));
    vcx.run_until_parked();
    let palette = vcx
        .cx
        .read(hacivat_app::commands::palette::open_palette_view)
        .expect("the palette is open");
    in_window(vcx, |_, cx| {
        palette.update(cx, |_, cx| {
            cx.emit(hacivat_ui::palette::PaletteEvent::Confirmed(
                "editor.duplicate_line".into(),
            ))
        })
    });
    vcx.run_until_parked();
    assert_eq!(editor_text(vcx, staging), "SELECT 1\nSELECT 1");
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-4 (F18)
/// The ids of the open palette's rows for the query typed into its field.
fn palette_rows_for(vcx: &mut VisualTestContext, query: &str) -> Vec<String> {
    vcx.simulate_input(query);
    vcx.run_until_parked();
    let palette = vcx
        .cx
        .read(hacivat_app::commands::palette::open_palette_view)
        .expect("the palette is open");
    vcx.cx.read(|cx| {
        palette
            .read(cx)
            .items()
            .iter()
            .map(|i| i.id.to_string())
            .collect()
    })
}

// ## m4b-demofix-4 (F18)
/// PO demo F18: the palette's field takes the focus from the editor it opens over, and its
/// rows are filtered as the user types. The editor commands are listed for that editor (Fold
/// all has no chord: the palette is its only way in), and the row runs in it.
#[gpui::test]
fn the_palette_lists_editor_commands_for_the_editor_it_opened_over(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    let editor = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.editor.clone()))
        .expect("an editor");
    in_window(vcx, |_, cx| {
        editor.update(cx, |e, cx| {
            e.set_text("/* one\n   two\n   three */\nSELECT 1;", cx);
            e.select_range(0..0, cx);
        })
    });
    focus_console(vcx, staging);
    // The comment folds once the language service has read the text.
    wait_until(vcx, "the comment to be foldable", |vcx| {
        in_window(vcx, |_, cx| {
            editor.update(cx, |e, cx| e.toggle_fold_at(0, cx))
        })
    });
    in_window(vcx, |_, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.toggle_fold_at(0, cx), "unfolded again")
        })
    });
    let folded =
        |vcx: &VisualTestContext| vcx.cx.read(|cx| editor.read(cx).folds().folded().to_vec());
    assert!(folded(vcx).is_empty());
    assert!(run(vcx, "workspace.command_palette"));
    vcx.run_until_parked();
    let rows = palette_rows_for(vcx, "fold all");
    assert!(
        rows.iter().any(|r| r == "editor.fold_all"),
        "Fold all is listed: {rows:?}"
    );
    assert!(rows.iter().any(|r| r == "editor.unfold_all"), "{rows:?}");
    let palette = vcx
        .cx
        .read(hacivat_app::commands::palette::open_palette_view)
        .expect("the palette is open");
    in_window(vcx, |_, cx| {
        palette.update(cx, |_, cx| {
            cx.emit(hacivat_ui::palette::PaletteEvent::Confirmed(
                "editor.fold_all".into(),
            ))
        })
    });
    vcx.run_until_parked();
    assert!(!folded(vcx).is_empty(), "Fold all ran in the editor");
    // The editor has its focus back.
    assert!(in_window(vcx, |window, cx| {
        editor.read(cx).focus_handle(cx).is_focused(window)
    }));
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-4 (F18)
/// Without an editor under it, the palette lists no editor command.
#[gpui::test]
fn the_palette_lists_no_editor_command_without_an_editor(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    // `shell_two` leaves the Settings tab in front: no editor has the focus.
    assert!(
        vcx.cx
            .read(hacivat_app::console::commands::focused_editor)
            .is_none()
    );
    assert!(run(vcx, "workspace.command_palette"));
    vcx.run_until_parked();
    let rows = palette_rows_for(vcx, "fold all");
    assert!(
        !rows.iter().any(|r| r.starts_with("editor.")),
        "no editor command without an editor: {rows:?}"
    );
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-4 (F18 fix round 1)
/// A console whose editor holds a foldable comment, focused, its fold offer read.
fn foldable_console(
    vcx: &VisualTestContext,
) -> (ConsoleId, gpui::Entity<hacivat_ui_editor::EditorView>) {
    let staging = console_of(vcx, STAGING);
    let editor = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.editor.clone()))
        .expect("an editor");
    in_window(vcx, |_, cx| {
        editor.update(cx, |e, cx| {
            e.set_text("/* one\n   two\n   three */\nSELECT 1;", cx);
            e.select_range(0..0, cx);
        })
    });
    focus_console(vcx, staging);
    wait_until(vcx, "the comment to be foldable", |vcx| {
        in_window(vcx, |_, cx| {
            editor.update(cx, |e, cx| e.toggle_fold_at(0, cx))
        })
    });
    in_window(vcx, |_, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.toggle_fold_at(0, cx), "unfolded again")
        })
    });
    (staging, editor)
}

// ## m4b-demofix-4 (F18 fix round 1, I2)
/// The Windows/Linux in-window menu takes the focus, and the focus it gives back lands only
/// with the next frame: Edit > Fold all, chosen there, still folds the editor the menu opened
/// over (it found no focused editor and did nothing before).
#[gpui::test]
fn the_in_window_menu_runs_editor_rows_in_the_editor_it_opened_over(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let (_, editor) = foldable_console(vcx);
    let ws = workspace(vcx);
    let menu = in_window(vcx, |window, cx| {
        let items = hacivat_app::commands::in_window_menu_items(window, cx).expect("the menu");
        let row = items
            .iter()
            .find(|i| i.action.as_ref() == "editor.fold_all")
            .expect("Edit > Fold all");
        assert!(!row.disabled, "enabled over the editor");
        let anchor = hacivat_app::menus::in_window_menu_anchor(&items, window, cx);
        ws.update(cx, |ws, cx| ws.open_popup_menu(anchor, items, window, cx))
    });
    vcx.run_until_parked();
    assert!(
        vcx.cx
            .read(hacivat_app::console::commands::focused_editor)
            .is_none(),
        "the menu has the focus"
    );
    in_window(vcx, |_, cx| {
        menu.update(cx, |_, cx| {
            cx.emit(hacivat_ui::menu::PopupMenuEvent::Chosen(
                "editor.fold_all".into(),
            ))
        })
    });
    vcx.run_until_parked();
    assert!(
        vcx.cx
            .read(|cx| !editor.read(cx).folds().folded().is_empty()),
        "Fold all ran in the editor"
    );
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-4 (F18 fix round 1, M6)
/// A command target never outlives its scope, also when the scope unwinds.
#[gpui::test]
fn a_command_target_is_dropped_when_its_scope_panics(cx: &mut TestAppContext) {
    use hacivat_app::console::commands::{CommandTarget, focused_editor, with_command_target};
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    let editor = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.editor.clone()))
        .expect("an editor");
    // No editor has the focus (`shell_two` leaves Settings in front).
    assert!(vcx.cx.read(focused_editor).is_none());
    let target = CommandTarget {
        editor: Some(editor.downgrade()),
        find_bar: None,
    };
    vcx.cx.read(|cx| {
        let inside = with_command_target(Some(&target), || focused_editor(cx));
        assert_eq!(
            inside.map(|e| e.entity_id()),
            Some(editor.entity_id()),
            "the target is the focused editor inside"
        );
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_command_target(Some(&target), || panic!("a command panicked"))
        }));
        assert!(unwound.is_err());
        assert!(
            focused_editor(cx).is_none(),
            "the target went with its scope"
        );
    });
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-4 (F18 fix round 1, M1)
/// Edit > Find and View > Focus connection filter share Cmd/Ctrl+F: the menu shows the key
/// only on the item the key runs now (Find over an editor, the filter elsewhere).
#[gpui::test]
fn a_shared_chord_shows_only_on_the_item_it_runs(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let keys_of = |vcx: &VisualTestContext| {
        vcx.cx.read(|cx| {
            let items = hacivat_app::menus::popup_items(
                &hacivat_app::menus::menu_model(cx.global::<hacivat_ui::actions::ActionRegistry>()),
                cx,
            );
            let key = |id: &str| {
                items
                    .iter()
                    .find(|i| i.action.as_ref() == id)
                    .unwrap_or_else(|| panic!("{id} is in the menu"))
                    .keys
                    .as_ref()
                    .map(|k| k(cx).to_string())
            };
            (key("editor.find"), key("explorer.focus_filter"))
        })
    };
    let (find, filter) = keys_of(vcx);
    assert_eq!(find, None, "no editor: Find shows no key");
    assert!(filter.is_some(), "the filter keeps it");
    let staging = console_of(vcx, STAGING);
    focus_console(vcx, staging);
    let (find, filter) = keys_of(vcx);
    assert!(find.is_some(), "over an editor Find shows it");
    assert_eq!(filter, None);
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn closing_a_console_unregisters_its_focus_context(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    focus_console(vcx, staging);
    // The editor outlives its tab here (the test holds it), as a pending task may.
    let editor = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.editor.clone()))
        .expect("an editor");
    // With its handle focused, the editor's key context is on the stack while its console is
    // open, and no longer once it closed (its handle still alive).
    let ws = workspace(vcx);
    let with_editor_focused = |vcx: &VisualTestContext| {
        in_window(vcx, |window, cx| {
            let handle = editor.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            ws.read(cx).context_stack(window, cx)
        })
    };
    assert!(
        with_editor_focused(vcx)
            .0
            .contains(&hacivat_ui_editor::EDITOR_CONTEXT),
        "registered while open"
    );
    focus_console(vcx, staging);
    assert!(run(vcx, "workspace.close_tab"));
    wait_until(vcx, "the console to be forgotten", |vcx| {
        vcx.cx.read(|cx| Consoles::get(cx, staging).is_none())
    });
    let stack = with_editor_focused(vcx);
    assert!(
        !stack.0.contains(&hacivat_ui_editor::EDITOR_CONTEXT),
        "the closed console's context stayed: {stack:?}"
    );
    drop(editor);
    stop_core_runtime_test(cx);
}

/// A connected staging console whose editor knows its SQL context (the Run preview speaks).
fn connected_console(vcx: &VisualTestContext) -> ConsoleId {
    let staging = console_of(vcx, STAGING);
    in_window(vcx, |_, cx| {
        let state = Consoles::get(cx, staging).expect("the console").clone();
        let editor = state.editor.expect("an editor");
        let service = state.service.expect("its language service");
        let doc = editor.read(cx).doc();
        editor.update(cx, |v, cx| {
            v.set_doc_context(
                hacivat_ui_editor::DocContext {
                    connected: true,
                    tier: v.status().tier,
                },
                cx,
            );
        });
        service.set_sql_context(
            doc,
            sql_dialect::DialectCtx::new(sql_dialect::DialectId::Postgres, None),
            sql_dialect::ClientFlavor::Psql,
            cx,
        );
    });
    focus_console(vcx, staging);
    staging
}

#[gpui::test]
fn nothing_to_run_is_a_status_sentence(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging = connected_console(vcx);
    vcx.simulate_keystrokes("- - space x enter enter");
    settle_until(vcx, Duration::from_secs(10), || {
        text_of(vcx, "status-message").as_deref() == Some("Nothing to run here")
    });
    let editor = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.editor.clone()))
        .expect("an editor");
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| assert!(e.run_command("editor.run", window, cx)));
    });
    // ## fix round 1 (m3): no fixed sleep. Run's resolution runs on the test executor (the
    // GPUI background executor), so once the executor is parked it has been decided and said.
    vcx.run_until_parked();
    assert!(
        !toast_ids(vcx).iter().any(|t| t.contains("nothing-to-run")),
        "{:?}",
        toast_ids(vcx)
    );
    assert!(
        !toast_texts(vcx)
            .iter()
            .any(|t| t.contains("Nothing to run")),
        "{:?}",
        toast_texts(vcx)
    );
    assert_eq!(
        text_of(vcx, "status-message").as_deref(),
        Some("Nothing to run here")
    );
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn display_settings_follow_a_settings_change(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    focus_console(vcx, staging);
    let results = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.results.clone()))
        .expect("the console's results");
    let locale = |vcx: &VisualTestContext| {
        vcx.cx.read(|cx| {
            results
                .read(cx)
                .display()
                .settings()
                .format_locale
                .to_string()
        })
    };
    wait_until(vcx, "the first display", |vcx| locale(vcx) != "und");
    assert_ne!(locale(vcx), "tr-TR");
    vcx.cx.update(|cx| {
        let settings = hacivat_app::shell::update_settings(cx, |s| {
            s.ui.regional_format = hacivat_settings::LanguagePref::Tag("tr-TR".to_string());
        });
        hacivat_app::l10n_global::switch_locale(cx, &settings).detach();
    });
    wait_until(vcx, "the results to take the new region", |vcx| {
        locale(vcx) == "tr-TR"
    });
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn empty_console_draws_its_placeholder(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let staging = console_of(vcx, STAGING);
    focus_console(vcx, staging);
    wait_until(vcx, "the placeholder", |vcx| {
        drawn(vcx, "editor-placeholder")
    });
    // ## m4-t33-flaky3: a frame that renders the shell again but reuses the editor's cached
    // view (a late session or status update draws one) still shows the placeholder.
    with_ws(vcx, |_, _, cx| cx.notify());
    vcx.run_until_parked();
    assert!(drawn(vcx, "editor-placeholder"));
    let text = full_frame(vcx)
        .into_iter()
        .find(|r| r.path.ends_with("#editor-placeholder"))
        .map(|r| r.text.to_string())
        .expect("the placeholder");
    assert!(text.starts_with("Write SQL here."), "{text}");
    // Narrow: it wraps inside the text area, never cut.
    vcx.simulate_resize(gpui::size(gpui::px(700.0), gpui::px(600.0)));
    // The placeholder sits where the last frame put the text area: one more frame after the
    // resize places it (the editor asks for it). ## m4-t32-shots (named exception; T32 flake
    // carry): under load that frame comes later, so wait for a frame that draws it whole.
    wait_until(vcx, "the placeholder placed after the resize", |vcx| {
        full_frame(vcx)
            .into_iter()
            .find(|r| r.path.ends_with("#editor-placeholder"))
            .is_some_and(|r| !r.clipped && !r.truncated)
    });
    // Typing hides it.
    vcx.simulate_keystrokes("s");
    vcx.run_until_parked();
    assert!(!drawn(vcx, "editor-placeholder"));
    stop_core_runtime_test(cx);
}

// ## m4b-demofix-11 (F30, review M3)
/// A window left with no focus gives the keyboard back to the focused pane's editor: the
/// capsule and the status bar keep describing that console.
#[gpui::test]
fn a_blur_gives_the_keyboard_back_to_the_consoles_editor(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let prod = console_of(vcx, PROD);
    focus_console(vcx, prod);
    in_window(vcx, |window, cx| window.blur(cx));
    // ## m4b-refresh-fix: the focus-lost listener hands the keyboard home and asks for the
    // frame that shows it, delivered as the platform does.
    settle_frames(vcx, 16);
    let back = in_window(vcx, |window, cx| {
        Consoles::get(cx, prod)
            .and_then(|s| s.editor.clone())
            .is_some_and(|e| e.read(cx).focus_handle(cx).contains_focused(window, cx))
    });
    assert!(back, "the console's editor has the keyboard again");
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));
    let s = status(vcx);
    assert!(s.contains("production · read-write"), "{s}");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn a_click_on_the_active_console_tab_follows_it_again(cx: &mut TestAppContext) {
    // Ledger 331: after an explorer pick, a click on the console's tab that is already active
    // brings the capsule and the status bar back to that console.
    let vcx = shell_two(cx);
    let prod = console_of(vcx, PROD);
    focus_console(vcx, prod);
    blur(vcx);
    let staging_id = profile_id(vcx, STAGING);
    vcx.cx
        .update(|cx| ConnectionsModel::select(cx, Some(staging_id)));
    vcx.run_until_parked();
    assert_eq!(capsule_name(vcx), (STAGING.to_string(), EnvKind::Staging));
    let tab = tab_of(vcx, prod);
    let selector: &'static str = Box::leak(format!("tab-{}", tab.0).into_boxed_str());
    let at = vcx
        .debug_bounds(selector)
        .expect("the console's tab")
        .center();
    vcx.simulate_click(at, gpui::Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));
    stop_core_runtime_test(cx);
}

// ## m3c-t41-chrome (fix round 1, m8): a regional change made after the console's attach but
// before its host's first frame still reaches its results.
#[gpui::test]
fn display_settings_changed_before_the_first_frame_are_followed(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let id = profile_id(vcx, STAGING);
    let (session, _) = session_over(vcx, id, pg());
    let staging = register_test_console_unseen(vcx, id, session);
    let results = vcx
        .cx
        .read(|cx| Consoles::get(cx, staging).and_then(|s| s.results.clone()))
        .expect("the console's results");
    let locale = |vcx: &VisualTestContext| {
        vcx.cx.read(|cx| {
            results
                .read(cx)
                .display()
                .settings()
                .format_locale
                .to_string()
        })
    };
    wait_until(vcx, "the attach's display", |vcx| locale(vcx) != "und");
    assert_ne!(locale(vcx), "tr-TR");
    vcx.cx.update(|cx| {
        let settings = hacivat_app::shell::update_settings(cx, |s| {
            s.ui.regional_format = hacivat_settings::LanguagePref::Tag("tr-TR".to_string());
        });
        hacivat_app::l10n_global::switch_locale(cx, &settings).detach();
    });
    vcx.run_until_parked();
    // The console's tab was not drawn since its attach; now it is.
    focus_console(vcx, staging);
    wait_until(vcx, "the results to take the new region", |vcx| {
        locale(vcx) == "tr-TR"
    });
    stop_core_runtime_test(cx);
}

// ## m4b-refresh-fix (review I-1)
/// A settled shell (connected consoles, the explorer, the title bar's capsule) asks for no
/// frame: every frame request made while drawing is answered, and none keeps asking. Ticks of
/// the clock (a caret's blink draws) leave nothing asked for either.
#[gpui::test]
fn a_settled_shell_asks_for_no_frame(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let prod = console_of(vcx, PROD);
    let _stg = console_of(vcx, STAGING);
    focus_console(vcx, prod);
    assert_eq!(capsule_name(vcx), (PROD.to_string(), EnvKind::Production));
    assert!(
        vcx.debug_bounds("capsule").is_some(),
        "the title bar draws the capsule"
    );
    settle_frames(vcx, 16);
    for tick in 0..20 {
        vcx.executor().advance_clock(Duration::from_millis(100));
        vcx.run_until_parked();
        assert_eq!(
            next_frame(vcx),
            0,
            "tick {tick}: a frame was asked for while the shell is idle"
        );
    }
    stop_core_runtime_test(cx);
}

// ## m4b-refresh-fix (review m-5)
/// The focused console is noted by its editor's focus listener, which runs while the window
/// draws, after that frame's renders read it (the explorer's current database follows the
/// focused console): the change asks for the next frame, which renders them on it.
#[gpui::test]
fn focusing_another_console_asks_for_the_frame_that_shows_it(cx: &mut TestAppContext) {
    let vcx = shell_two(cx);
    let prod = console_of(vcx, PROD);
    let stg = console_of(vcx, STAGING);
    focus_console(vcx, prod);
    blur(vcx);
    activate_tab(vcx, tab_of(vcx, stg));
    settle_frames(vcx, 16);
    assert_eq!(vcx.cx.read(Consoles::focused), Some(prod));
    in_window(vcx, |window, cx| {
        let editor = Consoles::get(cx, stg)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor");
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    assert_eq!(vcx.cx.read(Consoles::focused), Some(stg));
    assert!(next_frame(vcx) > 0, "the focus move asked for no frame");
    settle_frames(vcx, 16);
    assert_eq!(capsule_name(vcx), (STAGING.to_string(), EnvKind::Staging));
    stop_core_runtime_test(cx);
}
