//! M3a Task 35: flows across the M3a surfaces, end to end through the product's own wiring: a
//! profile connected through `ConnectionsModel` binds the focused `Console 1` (Task 32's host
//! opens its session; Task 33's run UI attaches), Run goes through the editor, the results
//! tile, the grid, the status bar and the close guard. The server is a `FakeDriver` that
//! dials itself (no socket); every wait is on a condition.
//!
//! - run → rows → copy: the grid shows the rows; Copy puts raw TSV on the clipboard (NULL as
//!   an empty cell, numbers ungrouped) and says so;
//! - a production console's INSERT (## m3b-t26-prod-unlock: was refused on a read-only
//!   session): the session is read-write in Manual mode; the INSERT runs in the user's
//!   transaction under the savepoint and nothing is kept before the Keep/Undo answer (Escape
//!   undoes it); an unbounded DELETE asks with the typed name before anything is sent (Escape
//!   cancels, nothing sent); nothing is committed;
//! - the chooser: Run asks, hovering (↓) previews the whole script in the band, ↑ goes back,
//!   Enter runs exactly the highlighted statement;
//! - stop fetching: a result streaming its rows is stopped with `exec.cancel`; the strip says
//!   Cancelled with the rows it kept;
//! - closing a console with an open transaction asks; Roll back and close rolls it back and
//!   closes the tab.

#![allow(
    clippy::disallowed_methods,
    reason = "tests force a frame (a change frame or a read) with `Window::refresh`; the app asks through `hacivat_ui::frame` (m4b-refresh-fix)"
)]

mod support;

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::results::view::hosts;
use hacivat_driver::TxStatus;
use hacivat_driver::fake::{FakeDriver, FakeQuery, FakeResultSet, FakeRows, FakeTypedCall};
use hacivat_exec::LogMsg;
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_session::LiveState;
use hacivat_session::session::TxOwner;
use hacivat_ui_editor::{EditorView, ExecMarkState, preview};
use hacivat_ui_grid::GridView;
use hacivat_values::{LogicalType, Value};
use support::*;

const DEV: &str = "orders-dev";
const PROD: &str = "orders-prod";

fn int8() -> LogicalType {
    LogicalType::Int {
        bits: 64,
        signed: true,
    }
}

fn text() -> LogicalType {
    LogicalType::Text {
        max_chars: None,
        fixed: false,
    }
}

/// A shell whose PostgreSQL connections go to a fake that answers the SQL-context probe and
/// `queries`, with the profile `name` (`env`) connected and bound to `Console 1`; the console.
fn connected(
    cx: &mut TestAppContext,
    name: &str,
    env: EnvTag,
    queries: Vec<FakeQuery>,
) -> (&'static mut VisualTestContext, ConsoleId) {
    let fake = answers_probe_with(
        FakeDriver::new(DbmsKind::Postgres).tracks_transactions(),
        queries,
    );
    let vcx = shell_with_fake(cx, "en", fake);
    in_window(vcx, |window, _| window.activate_window());
    add_profile(vcx, test_profile(name, Some(env), "10.0.0.7"));
    connect(vcx, name);
    wait_until(vcx, "the connect", |vcx| {
        let state = live(vcx, name);
        assert!(!matches!(state, LiveState::Failed(_)), "{state:?}");
        matches!(state, LiveState::Connected(_))
    });
    wait_until(vcx, "Console 1 to bind and read its SQL context", |vcx| {
        active_console(vcx)
            .is_some_and(|c| vcx.cx.read(|cx| hacivat_app::exec_ui::connected(c, cx)))
    });
    let console = active_console(vcx).expect("the bound console");
    (vcx, console)
}

/// The console of the focused pane's active tab.
fn active_console(vcx: &VisualTestContext) -> Option<ConsoleId> {
    let tab = with_ws(vcx, |ws, _, _| ws.active_tab())?;
    vcx.cx.read(|cx| Consoles::by_tab(cx, tab))
}

fn editor_of(vcx: &VisualTestContext, id: ConsoleId) -> Entity<EditorView> {
    vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console's editor")
    })
}

/// Sets the editor's text, puts the caret at `caret` and focuses the editor.
fn type_script(vcx: &VisualTestContext, editor: &Entity<EditorView>, text: &str, caret: usize) {
    let text = text.to_string();
    vcx.cx.update(|cx| {
        editor.update(cx, |e, cx| {
            e.set_text(&text, cx);
            e.select_range(caret..caret, cx);
        })
    });
    let handle = vcx.cx.read(|cx| editor.read(cx).focus_handle(cx));
    in_window(vcx, |window, cx| window.focus(&handle, cx));
    vcx.run_until_parked();
}

/// Runs the editor command `id`.
fn editor_command(vcx: &VisualTestContext, editor: &Entity<EditorView>, id: &str) {
    let editor = editor.clone();
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| assert!(e.run_command(id, window, cx), "{id}"));
    });
    vcx.run_until_parked();
}

fn marks(vcx: &VisualTestContext, id: ConsoleId) -> Vec<ExecMarkState> {
    vcx.cx.read(|cx| {
        hacivat_app::exec_ui::last_run_marks(id, cx)
            .into_iter()
            .flatten()
            .collect()
    })
}

fn log(vcx: &VisualTestContext, id: ConsoleId) -> Vec<LogMsg> {
    vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .map(|s| s.log.lines().iter().map(|l| l.msg.clone()).collect())
            .unwrap_or_default()
    })
}

fn typed_queries(fake: &FakeDriver) -> Vec<String> {
    fake.typed_log()
        .into_iter()
        .filter_map(|c| match c {
            FakeTypedCall::Query(sql) => Some(sql),
            _ => None,
        })
        .collect()
}

fn refresh(vcx: &VisualTestContext) {
    in_window(vcx, |window, _| window.refresh());
    vcx.run_until_parked();
}

// ---- run → rows → copy ----------------------------------------------------------------------

#[gpui::test]
fn run_rows_then_copy_puts_raw_tsv_on_the_clipboard(cx: &mut TestAppContext) {
    let shops = FakeQuery {
        prefix: "SELECT id, city FROM shops",
        sets: vec![FakeResultSet {
            columns: vec![("id", int8()), ("city", text())],
            rows: FakeRows::Literal(vec![
                vec![Value::Int(1), Value::Text("İzmir".into())],
                vec![Value::Int(2), Value::Null],
                vec![Value::Int(1_234_567), Value::Text("Şanlıurfa".into())],
            ]),
        }],
        ..Default::default()
    };
    let (vcx, id) = connected(cx, DEV, EnvTag::Dev, vec![shops]);
    enable_registry(vcx);
    let editor = editor_of(vcx, id);
    type_script(vcx, &editor, "SELECT id, city FROM shops;\n", 3);
    editor_command(vcx, &editor, "editor.run");
    wait_until(vcx, "the statement to succeed", |vcx| {
        matches!(marks(vcx, id).as_slice(), [ExecMarkState::Succeeded { .. }])
    });
    // The result tab's grid shows the rows.
    wait_until(vcx, "the grid", |vcx| {
        vcx.cx
            .read(|cx| {
                hosts(cx)
                    .into_iter()
                    .find_map(|h| h.read(cx).grid_of(id, 0, cx))
            })
            .is_some()
    });
    let grid = vcx
        .cx
        .read(|cx| {
            hosts(cx)
                .into_iter()
                .find_map(|h| h.read(cx).grid_of(id, 0, cx))
        })
        .expect("the grid");
    // ## m4-t32-shots (named exception; carries-w4 flake): under load the first frames can be
    // the grid's empty one; wait until the grid has drawn its cell text.
    wait_until(vcx, "the grid draws its cells", |vcx| {
        refresh(vcx);
        let cells: Vec<String> = registry_frame(vcx)
            .into_iter()
            .filter(|r| r.path.ends_with("#cell"))
            .map(|r| r.text.to_string())
            .collect();
        cells.iter().any(|t| t == "İzmir") && cells.iter().any(|t| t == "Şanlıurfa")
    });
    // Copy all: raw values, NULL as an empty cell, the number ungrouped.
    in_window(vcx, |window, cx| {
        let handle = grid.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
    assert!(run(vcx, "grid.select_all"));
    assert!(run(vcx, "results.copy"));
    let copied = vcx
        .cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert_eq!(copied, "1\tİzmir\n2\t\n1234567\tŞanlıurfa\n");
    refresh(vcx);
    let toasts = toast_texts(vcx);
    assert!(
        toasts.iter().any(|t| t.contains("Copied 3 × 2 cells")),
        "{toasts:?}"
    );
    // Fix round 1 (M8): the status bar and the tile's toolbar agree on the rows.
    let status_rows = text_of(vcx, "status-rows").unwrap_or_default();
    let tile_rows = text_of(vcx, "results-rows-timing").unwrap_or_default();
    assert!(
        status_rows.starts_with("3 rows") && tile_rows.starts_with("3 rows"),
        "status {status_rows:?}, tile {tile_rows:?}"
    );
    stop_core_runtime_test(cx);
}

// ---- a production console confirms a write ---------------------------------------------------

// ## m3b-t26-prod-unlock: was `a_production_insert_is_refused_logged_and_marked_failed` (a
// read-only production session refused the INSERT and the writable CTE before anything was
// sent). Since Task 26 the production console writes, and every write is confirmed with the
// same strength: nothing is kept (the DML in its savepoint) or sent (a statement that asks
// first) before the user's answer, the safe answer keeps nothing, and nothing is committed.
#[gpui::test]
fn a_production_insert_is_confirmed_before_it_is_kept(cx: &mut TestAppContext) {
    let cte =
        "WITH a AS (INSERT INTO audit (note) VALUES ('İzmir') RETURNING note) SELECT * FROM a";
    let (vcx, id) = connected(cx, PROD, EnvTag::Production, Vec::new());
    let session = vcx
        .cx
        .read(|cx| Consoles::get(cx, id).and_then(|s| s.session.clone()))
        .expect("a session");
    assert!(
        !session.state().borrow().read_only,
        "a production console's session is read-write since Task 26"
    );
    assert_eq!(
        session.state().borrow().tx.mode,
        hacivat_session::session::TxMode::Manual,
        "D-036"
    );
    let editor = editor_of(vcx, id);
    let commit_open = |vcx: &VisualTestContext| {
        layer_ids(vcx).contains(&hacivat_app::exec_ui::commit_prompt::COMMIT_LAYER_ID)
    };
    // The PO's demo statement (Turkish identifiers), then a writable CTE: each runs in the
    // user's transaction under the savepoint and waits for Keep/Undo.
    for (undone, sql) in ["INSERT INTO müşteri VALUES (9, 'x', 1)", cte]
        .into_iter()
        .enumerate()
    {
        let sent_before = fake(vcx).call_log().len();
        type_script(vcx, &editor, &format!("{sql};\n"), 3);
        editor_command(vcx, &editor, "editor.run");
        wait_until(vcx, "the Keep/Undo prompt", commit_open);
        // ## m3b-t26-prod-unlock (fix round 1, A-M5): the gutter shows it running while the
        // answer is awaited.
        // ## m3c-t34-editor (named exception; T32 ruling 5): as its own state, the awaiting stamp
        // (set by the question's follower, which may land just after the prompt opens).
        wait_until(vcx, "the awaiting mark", |vcx| {
            matches!(marks(vcx, id).as_slice(), [ExecMarkState::Awaiting])
        });
        let calls = fake(vcx).call_log()[sent_before..].to_vec();
        assert!(
            calls.iter().any(|c| matches!(c,
                hacivat_driver::fake::FakeCall::Statement(s) if s == "SAVEPOINT hv_confirm")),
            "{sql}: {calls:?}"
        );
        assert!(
            calls.iter().any(|c| matches!(c,
                hacivat_driver::fake::FakeCall::Typed(FakeTypedCall::Query(q)) if q == sql)),
            "{sql}: {calls:?}"
        );
        assert!(
            !calls.iter().any(|c| matches!(c,
                hacivat_driver::fake::FakeCall::Statement(s)
                    if s.contains("COMMIT") || s.starts_with("RELEASE"))),
            "{sql}: nothing kept before the answer: {calls:?}"
        );
        // Escape answers the safe value: Undo.
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        wait_until(vcx, "the Undo", |vcx| {
            fake(vcx).call_log()[sent_before..].iter().any(|c| {
                matches!(c,
                hacivat_driver::fake::FakeCall::Statement(s)
                    if s == "ROLLBACK TO SAVEPOINT hv_confirm")
            })
        });
        wait_until(vcx, "the prompt to close", |vcx| !commit_open(vcx));
        // ## m3b-t26-prod-unlock (fix round 1, A-M5): the log says it was undone, and the gutter
        // no longer shows it running.
        wait_until(vcx, "the undo's log line", |vcx| {
            log(vcx, id)
                .iter()
                .filter(|m| m.fluent_id() == "exec-confirm-undone")
                .count()
                == undone + 1
        });
        // ## m3c-t34-editor (named exception; the T24/T29 carry): an undone statement ends
        // rolled back (the undo glyph), no longer failed.
        wait_until(vcx, "the settled mark", |vcx| {
            !matches!(
                marks(vcx, id).as_slice(),
                [ExecMarkState::Running { .. } | ExecMarkState::Awaiting]
            )
        });
        assert!(
            matches!(marks(vcx, id).as_slice(), [ExecMarkState::RolledBack]),
            "{sql}: {:?}",
            marks(vcx, id)
        );
    }
    // An unbounded DELETE asks with the typed name before anything is sent; Escape cancels.
    let sent_before = fake(vcx).call_log().len();
    type_script(vcx, &editor, "DELETE FROM müşteri;\n", 3);
    editor_command(vcx, &editor, "editor.run");
    wait_until(vcx, "the confirmation", |vcx| {
        vcx.cx.read(hacivat_app::exec_ui::confirm::confirm_open)
    });
    let calls = fake(vcx).call_log();
    assert!(
        !calls[sent_before..].iter().any(|c| matches!(c,
            hacivat_driver::fake::FakeCall::Typed(FakeTypedCall::Query(q)) if q.starts_with("DELETE"))),
        "nothing sent before the answer: {:?}",
        &calls[sent_before..]
    );
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    wait_until(vcx, "the confirmation to close", |vcx| {
        !vcx.cx.read(hacivat_app::exec_ui::confirm::confirm_open)
    });
    let lines = log(vcx, id);
    assert!(
        lines.iter().any(|m| matches!(
            m,
            LogMsg::RunUi {
                id: "exec-confirm-cancelled",
                ..
            }
        )),
        "{lines:?}"
    );
    // ## m3b-t26-prod-unlock (fix round 1, B-M5): nothing of it in the whole call log (typed,
    // simple, batch and execute calls alike).
    let calls = fake(vcx).call_log();
    assert!(
        !calls[sent_before..]
            .iter()
            .any(|c| format!("{c:?}").contains("DELETE")),
        "{:?}",
        &calls[sent_before..]
    );
    // ## m3b-t26-prod-unlock (fix round 1, A-M5): a run cancelled before it was sent leaves no
    // gutter mark (no run started), and the Output tab says what happened to each statement:
    // the two undone, the DELETE cancelled.
    assert!(marks(vcx, id).is_empty(), "{:?}", marks(vcx, id));
    enable_registry(vcx);
    vcx.cx.update(|cx| {
        let results = Consoles::get(cx, id)
            .and_then(|s| s.results.clone())
            .expect("the console's results");
        results.update(cx, |r, cx| {
            r.set_active(hacivat_app::results::ActiveResult::Output, cx)
        });
    });
    refresh(vcx);
    let out: Vec<String> = registry_frame(vcx)
        .into_iter()
        .filter(|r| r.path.contains("hacivat-app/src/results/output_view.rs"))
        .map(|r| r.text.to_string())
        .collect();
    assert_eq!(
        out.iter()
            .filter(|t| t.contains("Undone: the confirmed statement was rolled back"))
            .count(),
        2,
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|t| t.contains("Nothing was sent: you cancelled at statement")),
        "{out:?}"
    );
    // Nothing was committed; the user's transaction is still open (Manual).
    assert!(
        !fake(vcx).executed().iter().any(|s| s.contains("COMMIT")),
        "{:?}",
        fake(vcx).executed()
    );
    let tx = session.state().borrow().tx.clone();
    assert_eq!(tx.status, TxStatus::InTx, "{tx:?}");
    assert_eq!(tx.owner, TxOwner::User, "{tx:?}");
    refresh(vcx);
    // Fix round 1 (M8): the status bar says production (and, since Task 26, read-write).
    let env = text_of(vcx, "status-env-label").unwrap_or_default();
    assert!(
        env.contains("production") && env.contains("read-write"),
        "{env:?}"
    );
    stop_core_runtime_test(cx);
}

// ---- the chooser ----------------------------------------------------------------------------

#[gpui::test]
fn the_chooser_previews_on_hover_and_runs_the_highlighted_statement(cx: &mut TestAppContext) {
    let (vcx, id) = connected(cx, DEV, EnvTag::Dev, Vec::new());
    let fake = fake(vcx);
    let editor = editor_of(vcx, id);
    let text = "SELECT 1;\nSELECT 2;\n";
    type_script(vcx, &editor, text, 0);
    editor_command(vcx, &editor, "editor.run");
    wait_until(vcx, "the chooser", |vcx| {
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::chooser::is_open(id, cx))
    });
    let band = |vcx: &VisualTestContext| vcx.cx.read(|cx| preview::current(editor.read(cx)));
    let first: &[std::ops::Range<usize>] = &[std::ops::Range { start: 0, end: 8 }];
    assert_eq!(
        band(vcx).map(|b| b.units.to_vec()).as_deref(),
        Some(first),
        "the preselected statement"
    );
    let probes = typed_queries(&fake).len();
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    assert_eq!(
        band(vcx).map(|b| b.units.to_vec()),
        Some(vec![0..8, 10..18]),
        "hovering the whole script previews both statements"
    );
    vcx.simulate_keystrokes("up");
    vcx.run_until_parked();
    assert_eq!(band(vcx).map(|b| b.units.to_vec()).as_deref(), Some(first));
    assert_eq!(
        typed_queries(&fake).len(),
        probes,
        "nothing sent before Enter"
    );
    vcx.simulate_keystrokes("enter");
    wait_until(vcx, "the statement to run", |vcx| {
        matches!(marks(vcx, id).as_slice(), [ExecMarkState::Succeeded { .. }])
    });
    assert_eq!(&typed_queries(&fake)[probes..], ["SELECT 1"]);
    stop_core_runtime_test(cx);
}

// ---- stop fetching ----------------------------------------------------------------------------

#[gpui::test]
fn stopping_a_streaming_result_keeps_its_rows_and_says_cancelled(cx: &mut TestAppContext) {
    // Two result sets (so the cursor does not suspend): the first chunk arrives, the next is a
    // minute away; only a cancel ends it.
    let set = || FakeResultSet {
        columns: vec![("n", int8())],
        rows: FakeRows::Generated {
            count: 1_000_000,
            cell: |r, _| Value::Int(r as i64),
        },
    };
    let slow = FakeQuery {
        prefix: "SELECT n FROM numbers",
        sets: vec![set(), set()],
        chunk_delay: std::time::Duration::from_secs(60),
        ..Default::default()
    };
    let (vcx, id) = connected(cx, DEV, EnvTag::Dev, vec![slow]);
    enable_registry(vcx);
    let editor = editor_of(vcx, id);
    type_script(vcx, &editor, "SELECT n FROM numbers;\n", 3);
    editor_command(vcx, &editor, "editor.run");
    let rows = |vcx: &VisualTestContext| -> u64 {
        vcx.cx.read(|cx| {
            Consoles::get(cx, id)
                .and_then(|s| s.results.clone())
                .and_then(|r| {
                    r.read(cx)
                        .tabs()
                        .first()
                        .map(|t| t.adapter().snapshot().row_count())
                })
                .unwrap_or(0)
        })
    };
    wait_until(vcx, "the first rows", |vcx| rows(vcx) > 0);
    let kept = rows(vcx);
    assert!(run(vcx, "exec.cancel"));
    wait_until(vcx, "the cancel", |vcx| {
        matches!(marks(vcx, id).as_slice(), [ExecMarkState::Cancelled])
    });
    assert_eq!(rows(vcx), kept, "the rows so far stay");
    refresh(vcx);
    let strip = text_of(vcx, "strip-sentence").unwrap_or_default();
    // Fix round 1 (M8): the strip names the rows it kept.
    let want = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::l10n_global::L10nGlobal>()
            .l10n
            .t_dynamic(
                "hv-strip-cancelled",
                vec![("rows", hacivat_l10n::ArgValue::Count(kept))],
            )
    });
    let plain = |t: &str| t.replace(['\u{2068}', '\u{2069}'], "");
    assert_eq!(plain(&strip), plain(&want));
    assert!(strip.starts_with("Cancelled after"), "{strip:?}");
    stop_core_runtime_test(cx);
}

// ---- close with an open transaction --------------------------------------------------------------

#[gpui::test]
fn closing_a_console_in_a_transaction_asks_and_roll_back_closes_it(cx: &mut TestAppContext) {
    // A typed statement's effect on the transaction is scripted (`tx_after`).
    let begin = FakeQuery {
        prefix: "BEGIN",
        tx_after: Some(TxStatus::InTx),
        ..Default::default()
    };
    let (vcx, id) = connected(cx, DEV, EnvTag::Dev, vec![begin]);
    enable_registry(vcx);
    let fake = fake(vcx);
    let editor = editor_of(vcx, id);
    let text = "BEGIN;\nUPDATE orders SET status = 'shipped' WHERE id = 1042;\n";
    type_script(vcx, &editor, text, 0);
    let all = text.len();
    vcx.cx
        .update(|cx| editor.update(cx, |e, cx| e.select_range(0..all, cx)));
    editor_command(vcx, &editor, "editor.run");
    let session = vcx
        .cx
        .read(|cx| Consoles::get(cx, id).and_then(|s| s.session.clone()))
        .expect("a session");
    wait_until(vcx, "the user's transaction", |_| {
        let tx = session.state().borrow().tx.clone();
        tx.owner == TxOwner::User && tx.status == TxStatus::InTx
    });
    let tabs = tab_count(vcx);
    assert!(run(vcx, "workspace.close_tab"));
    assert!(layer_ids(vcx).contains(&"dialog"), "the prompt opens");
    assert_eq!(tab_count(vcx), tabs, "nothing closed yet");
    // Cancel is focused; Shift-Tab reaches Roll back and close.
    vcx.simulate_keystrokes("shift-tab");
    vcx.simulate_keystrokes("enter");
    wait_until(vcx, "the console to close", |vcx| {
        tab_count(vcx) == tabs - 1
    });
    assert!(
        fake.executed().iter().any(|s| s.trim() == "ROLLBACK"),
        "{:?}",
        fake.executed()
    );
    assert!(vcx.cx.read(|cx| Consoles::get(cx, id).is_none()));
    stop_core_runtime_test(cx);
}

// ## m3a-f5-demo: DEMO-6 — the grid's keys and Edit ▸ Copy through the real dispatch (a
// mouse selection, then the keystroke through the window; the menu's `RunCommand`).

/// The platform's chord for `key` with the command modifier.
fn primary(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-{key}")
    } else {
        format!("ctrl-{key}")
    }
}

/// The centre of body cell `(row, col)` of `grid` in its last frame.
fn grid_cell_center(
    vcx: &VisualTestContext,
    grid: &Entity<GridView>,
    row: u64,
    col: usize,
) -> gpui::Point<gpui::Pixels> {
    vcx.cx.read(|cx| {
        let v = grid.read(cx);
        let g = v.geometry().expect("the grid painted");
        let layout = v.column_layout();
        let s = v.scroll_state();
        let x = f32::from(g.body.left())
            + (layout.x_of(col) - s.left_x) as f32
            + layout.width_at(col) / 2.0;
        let y = f32::from(g.body.top()) + s.row_top(row) as f32 + 10.0;
        gpui::point(gpui::px(x), gpui::px(y))
    })
}

fn clipboard_text(vcx: &VisualTestContext) -> String {
    vcx.cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default()
}

fn first_grid(vcx: &VisualTestContext, id: ConsoleId) -> Option<Entity<GridView>> {
    vcx.cx.read(|cx| {
        hosts(cx)
            .into_iter()
            .find_map(|h| h.read(cx).grid_of(id, 0, cx))
    })
}

/// A console with a 3 × 3 result in its grid; the editor keeps the focus, as after ⌘↵.
fn three_by_three(cx: &mut TestAppContext) -> (&'static mut VisualTestContext, Entity<GridView>) {
    let rows = FakeQuery {
        prefix: "SELECT id, city, total FROM shops",
        sets: vec![FakeResultSet {
            columns: vec![("id", int8()), ("city", text()), ("total", int8())],
            rows: FakeRows::Literal(vec![
                vec![Value::Int(1), Value::Text("İzmir".into()), Value::Int(10)],
                vec![Value::Int(2), Value::Null, Value::Int(20)],
                vec![
                    Value::Int(3),
                    Value::Text("Şanlıurfa".into()),
                    Value::Int(1_234_567),
                ],
            ]),
        }],
        ..Default::default()
    };
    let (vcx, id) = connected(cx, DEV, EnvTag::Dev, vec![rows]);
    enable_registry(vcx);
    let editor = editor_of(vcx, id);
    type_script(vcx, &editor, "SELECT id, city, total FROM shops;\n", 3);
    editor_command(vcx, &editor, "editor.run");
    wait_until(vcx, "the statement to succeed", |vcx| {
        matches!(marks(vcx, id).as_slice(), [ExecMarkState::Succeeded { .. }])
    });
    wait_until(vcx, "the grid to paint", |vcx| {
        first_grid(vcx, id).is_some_and(|g| vcx.cx.read(|cx| g.read(cx).geometry().is_some()))
    });
    refresh(vcx);
    let grid = first_grid(vcx, id).expect("the grid");
    let handle = vcx.cx.read(|cx| editor.read(cx).focus_handle(cx));
    in_window(vcx, |window, cx| window.focus(&handle, cx));
    vcx.run_until_parked();
    (vcx, grid)
}

#[gpui::test]
fn a_click_shift_click_selection_copies_with_the_copy_chord(cx: &mut TestAppContext) {
    let (vcx, grid) = three_by_three(cx);
    vcx.cx
        .write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    let a = grid_cell_center(vcx, &grid, 0, 0);
    let b = grid_cell_center(vcx, &grid, 2, 1);
    vcx.simulate_click(a, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_click(b, gpui::Modifiers::shift());
    vcx.run_until_parked();
    vcx.simulate_keystrokes(&primary("c"));
    vcx.run_until_parked();
    assert_eq!(clipboard_text(vcx), "1\tİzmir\n2\t\n3\tŞanlıurfa\n");
    refresh(vcx);
    let toasts = toast_texts(vcx);
    assert!(
        toasts.iter().any(|t| t.contains("Copied 3 × 2 cells")),
        "{toasts:?}"
    );
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn a_dragged_selection_copies_with_the_copy_chord(cx: &mut TestAppContext) {
    let (vcx, grid) = three_by_three(cx);
    let a = grid_cell_center(vcx, &grid, 0, 1);
    let b = grid_cell_center(vcx, &grid, 1, 2);
    vcx.simulate_mouse_down(a, gpui::MouseButton::Left, gpui::Modifiers::none());
    vcx.simulate_mouse_move(b, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
    vcx.simulate_mouse_up(b, gpui::MouseButton::Left, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_keystrokes(&primary("c"));
    vcx.run_until_parked();
    assert_eq!(clipboard_text(vcx), "İzmir\t10\n\t20\n");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn the_grid_chords_move_select_and_copy_with_headers(cx: &mut TestAppContext) {
    let (vcx, grid) = three_by_three(cx);
    let focus = |vcx: &VisualTestContext| {
        vcx.cx.read(|cx| {
            grid.read(cx)
                .selection()
                .focus()
                .map(|f| (f.row.0, f.col.0))
        })
    };
    vcx.simulate_click(grid_cell_center(vcx, &grid, 0, 0), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_keystrokes("down right");
    vcx.run_until_parked();
    assert_eq!(focus(vcx), Some((1, 1)));
    vcx.simulate_keystrokes("shift-down");
    vcx.run_until_parked();
    vcx.simulate_keystrokes(&primary("c"));
    vcx.run_until_parked();
    assert_eq!(clipboard_text(vcx), "\nŞanlıurfa\n");
    vcx.simulate_keystrokes(&primary("a"));
    vcx.simulate_keystrokes(&primary("shift-c"));
    vcx.run_until_parked();
    assert_eq!(
        clipboard_text(vcx),
        "id\tcity\ttotal\n1\tİzmir\t10\n2\t\t20\n3\tŞanlıurfa\t1234567\n"
    );
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn edit_copy_and_select_all_from_the_menu_reach_the_focused_grid(cx: &mut TestAppContext) {
    let (vcx, grid) = three_by_three(cx);
    vcx.simulate_click(grid_cell_center(vcx, &grid, 2, 2), gpui::Modifiers::none());
    vcx.run_until_parked();
    // What the macOS Edit menu items deliver (F1).
    let menu = |vcx: &mut VisualTestContext, id: &str| {
        vcx.dispatch_action(hacivat_ui_core::gpui_surface::RunCommand {
            id: id.to_string().into(),
        });
        vcx.run_until_parked();
    };
    menu(vcx, "editor.copy");
    assert_eq!(clipboard_text(vcx), "1234567\n");
    menu(vcx, "editor.select_all");
    menu(vcx, "editor.copy");
    assert_eq!(
        clipboard_text(vcx),
        "1\tİzmir\t10\n2\t\t20\n3\tŞanlıurfa\t1234567\n"
    );
    stop_core_runtime_test(cx);
}

// ## m3a-f5-demo (review m-4): a grid's key-context registration ends with the grid, whatever
// ends it: a closed console tab, or its whole window.
fn live_grids(vcx: &VisualTestContext) -> usize {
    vcx.cx.read(|cx| {
        hacivat_app::shell::FocusContexts::live(cx)
            .into_iter()
            .filter(|c| *c == hacivat_ui_grid::GRID_CONTEXT)
            .count()
    })
}

#[gpui::test]
fn closing_the_console_drops_its_grids_key_context(cx: &mut TestAppContext) {
    let (vcx, grid) = three_by_three(cx);
    assert_eq!(live_grids(vcx), 1);
    drop(grid);
    let tab = with_ws(vcx, |ws, _, _| ws.active_tab()).expect("the console's tab");
    with_ws(vcx, |ws, _, cx| ws.force_close_tab(tab, cx));
    vcx.run_until_parked();
    wait_until(vcx, "the grid's registration to end", |vcx| {
        live_grids(vcx) == 0
    });
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn closing_the_window_drops_its_grids_key_context(cx: &mut TestAppContext) {
    let (vcx, grid) = three_by_three(cx);
    assert_eq!(live_grids(vcx), 1);
    drop(grid);
    let stored = vcx.cx.read(hacivat_app::shell::FocusContexts::stored);
    assert!(stored >= 1);
    in_window(vcx, |window, _| window.remove_window());
    vcx.cx.run_until_parked();
    assert_eq!(
        live_grids(vcx),
        0,
        "no grid of the closed window stays registered"
    );
    // The next registration prunes what the closed window left behind.
    let probe = vcx.cx.update(|cx| cx.focus_handle());
    vcx.cx.update(|cx| {
        hacivat_app::shell::register_focus_context(cx, probe.clone(), "Probe");
    });
    let live = vcx.cx.read(hacivat_app::shell::FocusContexts::live);
    let stored = vcx.cx.read(hacivat_app::shell::FocusContexts::stored);
    assert_eq!(
        stored,
        live.len(),
        "dead registrations were dropped: {live:?}"
    );
    drop(probe);
    stop_core_runtime_test(cx);
}

// Review m-9: with a result grid focused, the in-window Edit menu keeps its own labels while
// Copy and Select All run the grid's commands.
#[gpui::test]
fn the_in_window_edit_menu_keeps_its_labels_over_the_grid(cx: &mut TestAppContext) {
    let (vcx, grid) = three_by_three(cx);
    vcx.simulate_click(grid_cell_center(vcx, &grid, 0, 0), gpui::Modifiers::none());
    vcx.run_until_parked();
    let rows: Vec<(String, String, bool)> = in_window(vcx, |window, cx| {
        hacivat_app::commands::in_window_menu_items(window, cx)
            .expect("the menu")
            .into_iter()
            .filter(|i| !i.separator)
            .map(|i| ((i.label)(cx).to_string(), i.action.to_string(), i.disabled))
            .collect()
    });
    let row = |action: &str| {
        rows.iter()
            .find(|(_, a, _)| a == action)
            .unwrap_or_else(|| panic!("{action}: {rows:?}"))
            .clone()
    };
    assert_eq!(row("grid.copy"), ("Copy".into(), "grid.copy".into(), false));
    assert_eq!(
        row("grid.select_all"),
        ("Select all".into(), "grid.select_all".into(), false)
    );
    assert!(
        !rows.iter().any(|(l, _, _)| l.starts_with("Grid")),
        "{rows:?}"
    );
    stop_core_runtime_test(cx);
}
