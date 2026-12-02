// ## m5-t47b (HV-EXEC-13 views; R-M5-37; design/m5-language NOTES surface 9)
//! M5 Task 47b: Explain plan and Explain analyze, through the real dispatcher
//! (`ActionRegistry::run`, the palette's path; the commands have no chord) on consoles over a
//! fake driver session.
//!
//! - The commands send Task 47a's `ExplainCommand` with the session's real transaction state
//!   and context generation; the Plan tab opens in the results strip after Output.
//! - Stop reaches the `EXPLAIN` through its request number; the envelope is rolled back.
//! - `EXPLAIN ANALYZE` of a write is refused and sends nothing; inside the user's transaction
//!   ANALYZE is refused and the plain plan runs in a savepoint; Run's gate over the composed
//!   `EXPLAIN` refuses the plan of a write on a read-only connection.
//! - A plan Hacivat cannot read, or one larger than it reads, shows the server's text with a
//!   note, Tree and Table disabled; a large answer is never parsed.
//! - The tree is the M4 tree widget: expanding a node grows the tree downward and keeps the
//!   rows above it still (R-DF-8); the table follows the focused row by the least scroll
//!   (`FollowFocus`); a costly step is never red (Hue Is Meaning).
//!
//! Every wait is on a condition.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

mod support;

use std::sync::Arc;

use gpui::{Focusable as _, TestAppContext, VisualTestContext};
use hacivat_app::connections::ConnectionsModel;
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::exec_ui::context::SqlContext;
use hacivat_app::results::ActiveResult;
use hacivat_app::results::explain_view::{self, PlanStatus, PlanView};
use hacivat_driver::fake::{
    FakeCall, FakeDriver, FakeExec, FakeQuery, FakeResultSet, FakeRows, FakeTypedCall,
};
use hacivat_driver::{ExecOpts, ExecSummary, SemVerLoose, ServerInfo, SessionSettings};
use hacivat_exec::explain::{Plan, PlanError, RawWhy};
use hacivat_proto::{DbmsKind, EnvTag, ProfileId};
use hacivat_session::session::{ExecOrigin, Request, SessionHandle};
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::keymaps::{PRESETS, load};
use hacivat_ui::tree::TreeModel as _;
use hacivat_ui_core::keymap::KeymapPlatform;
use hacivat_values::{LogicalType, Value};
use support::*;

const STAGING: &str = "orders-stg";
const PROD: &str = "orders-prod";
const MY_PROD: &str = "shop-prod";

/// A small plan written by us: a hash join over two scans, with ANALYZE actuals.
const PG_JOIN: &str = r#"[{"Plan": {"Node Type": "Hash Join", "Join Type": "Inner",
  "Startup Cost": 1.07, "Total Cost": 2.15, "Plan Rows": 3,
  "Actual Startup Time": 0.05, "Actual Total Time": 0.09, "Actual Rows": 3, "Actual Loops": 1,
  "Hash Cond": "(o.customer_id = c.id)",
  "Plans": [
    {"Node Type": "Seq Scan", "Parent Relationship": "Outer", "Relation Name": "orders",
     "Alias": "o", "Startup Cost": 0.0, "Total Cost": 1.03, "Plan Rows": 3,
     "Actual Startup Time": 0.01, "Actual Total Time": 0.02, "Actual Rows": 3, "Actual Loops": 1},
    {"Node Type": "Hash", "Parent Relationship": "Inner", "Startup Cost": 1.02,
     "Total Cost": 1.02, "Plan Rows": 2,
     "Actual Startup Time": 0.03, "Actual Total Time": 0.03, "Actual Rows": 2, "Actual Loops": 1,
     "Plans": [
       {"Node Type": "Seq Scan", "Parent Relationship": "Outer", "Relation Name": "customers",
        "Alias": "c", "Startup Cost": 0.0, "Total Cost": 1.02, "Plan Rows": 2,
        "Actual Startup Time": 0.01, "Actual Total Time": 0.02, "Actual Rows": 2,
        "Actual Loops": 1}
     ]}
  ]}, "Planning Time": 0.1, "Execution Time": 0.12}]"#;

/// An `Append` over `n` scans (one plan step per row of the table, and then some).
fn pg_wide(n: usize) -> String {
    let scans: Vec<String> = (0..n)
        .map(|i| {
            format!(
                r#"{{"Node Type": "Seq Scan", "Relation Name": "part_{i}", "Alias": "p{i}", "Total Cost": {i}.5, "Plan Rows": {i}}}"#
            )
        })
        .collect();
    format!(
        r#"[{{"Plan": {{"Node Type": "Append", "Total Cost": 999.5, "Plan Rows": 9999, "Plans": [{}]}}}}]"#,
        scans.join(",")
    )
}

fn answer(prefix: &'static str, value: &str) -> FakeExec {
    FakeExec {
        prefix,
        result: Ok(ExecSummary {
            columns: vec!["c0".to_string()],
            rows: vec![vec![Some(value.to_string())]],
            row_count: 1,
            ..ExecSummary::default()
        }),
        delay: std::time::Duration::ZERO,
        tx_after: None,
        panics: false,
    }
}

/// The typed `EXPLAIN`'s answer: one text cell per row.
fn plan_rows(rows: FakeRows) -> FakeQuery {
    FakeQuery {
        prefix: "EXPLAIN",
        sets: vec![FakeResultSet {
            columns: vec![(
                "QUERY PLAN",
                LogicalType::Text {
                    max_chars: None,
                    fixed: false,
                },
            )],
            rows,
        }],
        ..FakeQuery::default()
    }
}

fn plan_query(text: &str) -> FakeQuery {
    plan_rows(FakeRows::Literal(vec![vec![Value::Text(text.into())]]))
}

/// A PostgreSQL server for a console: the SQL-context probe, the session's context read (the
/// search path `"$user", public`), the read-only guard's canary, the explain envelope's `SHOW`s
/// (no statement timeout, a 1 s lock timeout), and `queries`.
fn pg_server(queries: Vec<FakeQuery>) -> FakeDriver {
    pg_server_with(Vec::new(), queries)
}

/// [`pg_server`] with `first` scripted ahead of its own answers.
fn pg_server_with(first: Vec<FakeExec>, queries: Vec<FakeQuery>) -> FakeDriver {
    let mut exec = first;
    for _ in 0..16 {
        exec.push(FakeExec {
            result: Ok(ExecSummary {
                columns: vec!["c0".to_string(), "c1".to_string()],
                rows: vec![vec![
                    Some("on".to_string()),
                    Some("\"$user\", public".to_string()),
                ]],
                row_count: 1,
                ..ExecSummary::default()
            }),
            ..answer(
                "SELECT pg_catalog.current_setting('standard_conforming_strings')",
                "",
            )
        });
        exec.push(answer("SHOW standard_conforming_strings", "on"));
        exec.push(answer("SHOW statement_timeout", "0"));
        exec.push(answer("SHOW lock_timeout", "1s"));
    }
    let canary = FakeExec {
        result: Ok(ExecSummary {
            rows: vec![vec![None]],
            row_count: 1,
            ..ExecSummary::default()
        }),
        ..answer("SELECT pg_catalog.txid_current_if_assigned()", "")
    };
    exec.extend(std::iter::repeat_n(canary, 16));
    FakeDriver::new(DbmsKind::Postgres)
        .server(ServerInfo {
            kind: DbmsKind::Postgres,
            product: "PostgreSQL".to_string(),
            version: Some(SemVerLoose {
                major: 16,
                minor: 4,
                patch: 0,
                raw: "16.4".to_string(),
            }),
            raw_version: "16.4".to_string(),
            is_replica: Some(false),
        })
        // A read-only connection reads its context at connect (the guard's classifier).
        .session_settings(SessionSettings {
            lex_modes: Some(Arc::from("on")),
            search_path: Some(Arc::from("\"$user\", public")),
        })
        .tracks_transactions()
        .exec(exec)
        .queries(queries)
}

/// A shell with `orders-stg` (staging) and `orders-prod` (production) saved.
fn shell(cx: &mut TestAppContext) -> &'static mut VisualTestContext {
    let vcx = shell_with_fake(cx, "en", FakeDriver::new(DbmsKind::Postgres));
    add_profile(
        vcx,
        test_profile(STAGING, Some(EnvTag::Staging), "10.0.4.13"),
    );
    add_profile(
        vcx,
        test_profile(PROD, Some(EnvTag::Production), "10.0.4.14"),
    );
    add_profile(
        vcx,
        hacivat_session::profile::Profile {
            engine: DbmsKind::MySql,
            ..test_profile(MY_PROD, Some(EnvTag::Production), "10.0.4.15")
        },
    );
    with_ws(vcx, |ws, window, cx| {
        ws.open_registered_tab("settings", window, cx)
    });
    vcx
}

/// A focused console of profile `name` over `fake`, read-only as `read_only` says, its SQL
/// context read, holding `sql` with the caret after it.
fn console(
    vcx: &VisualTestContext,
    name: &str,
    fake: FakeDriver,
    read_only: bool,
    sql: &str,
) -> (ConsoleId, SessionHandle, Arc<FakeDriver>) {
    let id: ProfileId = profile_id(vcx, name);
    let (rt, mut profile) = vcx.cx.read(|cx| {
        let m = cx.global::<ConnectionsModel>();
        let profile = m.get(id).expect("a saved profile");
        (m.core_runtime().handle(), (*profile).clone())
    });
    profile.read_only = read_only;
    let (h, fake) =
        futures::executor::block_on(hacivat_session::testing::fake_session(rt, fake, profile));
    let console = register_test_console(vcx, id, h.clone());
    focus_console(vcx, console);
    wait_until(vcx, "the SQL context", |vcx| {
        vcx.cx.read(|cx| {
            !matches!(
                hacivat_app::exec_ui::sql_context(console, cx),
                SqlContext::Pending
            )
        })
    });
    vcx.cx
        .update(|cx| hacivat_app::exec_ui::insert_at_caret(console, sql, cx));
    vcx.run_until_parked();
    (console, h, fake)
}

fn focus_console(vcx: &VisualTestContext, id: ConsoleId) {
    in_window(vcx, |window, cx| {
        window.activate_window();
        let editor = Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor");
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        hacivat_ui::frame::force_frame(window);
    });
    vcx.run_until_parked();
}

/// Every statement and typed query the fake saw, in order (`query: …` for the typed ones).
fn log(fake: &FakeDriver) -> Vec<String> {
    fake.call_log()
        .into_iter()
        .filter_map(|c| match c {
            FakeCall::Statement(s) => Some(s),
            FakeCall::Typed(FakeTypedCall::Query(s)) => Some(format!("query: {s}")),
            _ => None,
        })
        .collect()
}

fn explains(fake: &FakeDriver) -> Vec<String> {
    log(fake)
        .into_iter()
        .filter(|s| s.starts_with("query: EXPLAIN"))
        .collect()
}

fn status(vcx: &VisualTestContext, console: ConsoleId) -> Option<PlanStatus> {
    vcx.cx.read(|cx| explain_view::status_of(console, cx))
}

fn plan(vcx: &VisualTestContext, console: ConsoleId) -> Arc<Plan> {
    let said = toast_texts(vcx).len();
    wait_until(vcx, "the plan, or why there is none", |vcx| {
        vcx.cx
            .read(|cx| explain_view::plan_of(console, cx).is_some())
            || toast_texts(vcx).len() > said
            || matches!(
                status(vcx, console),
                Some(PlanStatus::Failed { .. } | PlanStatus::Stopped)
            )
    });
    vcx.cx
        .read(|cx| explain_view::plan_of(console, cx))
        .unwrap_or_else(|| {
            panic!(
                "no plan: {:?}, said {:?}",
                status(vcx, console),
                toast_texts(vcx)
            )
        })
}

fn texts(vcx: &VisualTestContext) -> Vec<String> {
    redraw_full(vcx);
    registry_frame(vcx)
        .into_iter()
        .map(|r| r.text.to_string())
        .collect()
}

fn user_exec(h: &SessionHandle, sql: &str) {
    let ticket = h.submit(Request::Exec {
        sql: sql.to_string(),
        opts: ExecOpts::default(),
        origin: ExecOrigin::User,
    });
    let _ = futures::executor::block_on(ticket.reply).expect("the actor replies");
}

fn ftl_text(vcx: &VisualTestContext, id: &str) -> String {
    vcx.cx.read(|cx| {
        hacivat_app::l10n_global::tr_id(cx, id)
            .chars()
            .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
            .collect()
    })
}

// ---- the commands --------------------------------------------------------------------------------

const TR_UI: &str = include_str!("../../../../locales/tr/hacivat-ui.ftl");
const EN_UI: &str = include_str!("../../../../locales/en/hacivat-ui.ftl");

#[test]
fn every_t47b_id_exists_in_en_and_tr() {
    let block = |ftl: &str| -> Vec<String> {
        let (_, after) = ftl
            .split_once("\n## m5-t47b\n")
            .expect("the Task 47b block");
        message_ids_in(after.split("\n## ").next().unwrap_or(after))
    };
    let (en, tr) = (block(EN_UI), block(TR_UI));
    assert!(en.contains(&"hv-cmd-console-explain".to_string()));
    assert!(en.contains(&"hv-cmd-console-explain-analyze".to_string()));
    assert_eq!(en, tr, "EN and TR hold the same ids, in the same order");
}

/// NOTES M5 chords table: palette only, no chord on any platform or preset (no keymap row,
/// so no collision to check); registered in the console's context, titled as every command.
#[gpui::test]
fn explain_commands_are_palette_only(cx: &mut TestAppContext) {
    let reg = cx.update(|cx| {
        hacivat_app::init(cx);
        cx.global::<ActionRegistry>().clone()
    });
    for id in ["console.explain", "console.explain_analyze"] {
        let def = reg.get(id).unwrap_or_else(|| panic!("{id} is registered"));
        assert_eq!(def.context, "Console", "{id}");
        assert_eq!(
            def.title_id,
            format!("hv-cmd-{}", id.replace(['.', '_'], "-"))
        );
        for preset in PRESETS {
            for platform in [
                KeymapPlatform::MacOs,
                KeymapPlatform::Windows,
                KeymapPlatform::Linux,
            ] {
                let km = load(platform, preset, None).0;
                assert!(
                    km.bindings().iter().all(|b| b.command != id),
                    "{id} has no chord ({platform:?} {preset})"
                );
            }
        }
    }
}

// ---- sending -------------------------------------------------------------------------------------

#[gpui::test]
fn explain_plan_opens_the_plan_tab_with_the_tree(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "SELECT * FROM orders o JOIN customers c ON o.customer_id = c.id",
    );
    assert!(run(vcx, "console.explain"), "the command ran");
    let got = plan(vcx, console);
    let tree = got.tree().expect("the plan was read");
    assert_eq!(tree.len(), 4);
    // The envelope (47a): Hacivat's read-only transaction, rolled back; the EXPLAIN is the
    // statement at the caret, one typed query.
    let sent = log(&fake);
    let begin = sent
        .iter()
        .position(|s| s.starts_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"))
        .unwrap_or_else(|| panic!("no envelope: {sent:?}"));
    let explain = explains(&fake);
    assert_eq!(explain.len(), 1, "{sent:?}");
    assert!(explain[0].starts_with("query: EXPLAIN (FORMAT JSON, VERBOSE"));
    assert!(explain[0].ends_with("JOIN customers c ON o.customer_id = c.id\n"));
    assert!(!explain[0].contains("ANALYZE"));
    assert_eq!(
        sent.last().map(String::as_str),
        Some("ROLLBACK"),
        "{sent:?}"
    );
    assert!(begin < sent.len());
    // The Plan tab follows Output and is shown, its Tree view first.
    vcx.cx.read(|cx| {
        let results = Consoles::get(cx, console)
            .and_then(|s| s.results.clone())
            .expect("results");
        assert!(results.read(cx).has_plan());
        assert_eq!(results.read(cx).active(), ActiveResult::Plan);
        assert_eq!(explain_view::view_of(console, cx), Some(PlanView::Tree));
    });
    let drawn = texts(vcx);
    for want in [
        ftl_text(vcx, "hv-plan-tab"),
        ftl_text(vcx, "hv-plan-estimated"),
        "Hash Join".to_string(),
        "Seq Scan".to_string(),
    ] {
        assert!(drawn.contains(&want), "{want:?} not drawn: {drawn:?}");
    }
    assert!(
        drawn.iter().any(|t| t.contains("orders o")),
        "the object is drawn: {drawn:?}"
    );
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn explain_analyze_runs_rolled_back_and_says_so(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "SELECT * FROM orders",
    );
    assert!(run(vcx, "console.explain_analyze"));
    let got = plan(vcx, console);
    assert!(got.tree().is_some());
    let explain = explains(&fake);
    assert_eq!(explain.len(), 1);
    assert!(
        explain[0].starts_with("query: EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON, VERBOSE)"),
        "{explain:?}"
    );
    assert_eq!(log(&fake).last().map(String::as_str), Some("ROLLBACK"));
    let drawn = texts(vcx);
    let note = drawn
        .iter()
        .find(|t| t.starts_with("Ran with ANALYZE in a read-only transaction, then rolled back"))
        .unwrap_or_else(|| panic!("no ANALYZE note: {drawn:?}"));
    // The root's measured time (0.09 ms), to one decimal in the format locale.
    assert!(note.ends_with("· 0.1 ms"), "{note}");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn explain_analyze_of_a_write_is_refused_and_sends_nothing(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "UPDATE orders SET total = 0 WHERE id = 1",
    );
    let before = log(&fake).len();
    assert!(run(vcx, "console.explain_analyze"));
    let said = ftl_text(vcx, "hv-plan-analyze-off");
    wait_until(vcx, "the refusal", |vcx| toast_texts(vcx).contains(&said));
    assert_eq!(explains(&fake).len(), 0);
    let after = log(&fake);
    assert!(
        after[before..].iter().all(|s| !s.starts_with("BEGIN")),
        "nothing sent: {:?}",
        &after[before..]
    );
    assert!(status(vcx, console).is_none(), "no Plan tab opened");
    stop_core_runtime_test(cx);
}

/// The session's real transaction state reaches the command (47a's `OpenTx`): inside the
/// user's transaction ANALYZE is refused, and the plain plan runs in a read-only savepoint.
#[gpui::test]
fn the_user_s_open_transaction_shapes_the_explain(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, h, fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "SELECT * FROM orders",
    );
    user_exec(&h, "BEGIN");
    vcx.run_until_parked();
    assert!(run(vcx, "console.explain_analyze"));
    let said = ftl_text(vcx, "hv-plan-refused-in-tx");
    wait_until(vcx, "the refusal", |vcx| toast_texts(vcx).contains(&said));
    assert_eq!(explains(&fake).len(), 0);
    assert!(run(vcx, "console.explain"));
    plan(vcx, console);
    let sent = log(&fake);
    assert!(
        sent.iter().any(|s| s == "SAVEPOINT hv_explain"),
        "the savepoint form: {sent:?}"
    );
    assert!(
        !sent.iter().any(|s| s.starts_with("BEGIN ISOLATION")),
        "no transaction of Hacivat's inside the user's: {sent:?}"
    );
    assert_eq!(
        h.state().borrow().tx.status,
        hacivat_driver::TxStatus::InTx,
        "the user's transaction is still open"
    );
    stop_core_runtime_test(cx);
}

/// Stop (`exec.cancel`, the toolbar's Stop) reaches the EXPLAIN through its request number.
#[gpui::test]
fn stop_cancels_the_explain_by_its_request_number(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let slow = FakeQuery {
        first_delay: std::time::Duration::from_secs(30),
        ..plan_query(PG_JOIN)
    };
    let (console, _h, fake) = console(
        vcx,
        STAGING,
        pg_server(vec![slow]),
        false,
        "SELECT * FROM orders",
    );
    assert!(run(vcx, "console.explain_analyze"));
    wait_until(vcx, "the EXPLAIN sent", |vcx| {
        explains(&fake).len() == 1
            && vcx
                .cx
                .read(|cx| explain_view::in_flight(console, cx))
                .is_some()
    });
    let drawn = texts(vcx);
    assert!(
        drawn.contains(&ftl_text(vcx, "hv-plan-analyzing")),
        "the running state: {drawn:?}"
    );
    focus_console(vcx, console);
    assert!(run(vcx, "exec.cancel"), "Stop ran");
    wait_until(vcx, "the explain stopped", |vcx| {
        !matches!(status(vcx, console), Some(PlanStatus::Running { .. }))
    });
    assert!(
        matches!(status(vcx, console), Some(PlanStatus::Stopped)),
        "{:?}",
        status(vcx, console)
    );
    assert!(
        fake.cancel_calls() >= 1,
        "the server cancel reached the EXPLAIN"
    );
    assert_eq!(log(&fake).last().map(String::as_str), Some("ROLLBACK"));
    stop_core_runtime_test(cx);
}

/// Run's gate over the composed EXPLAIN: the plan of a write, which 47a builds (R-M5-39), is
/// refused on a read-only connection as Run would refuse that text there; nothing is sent.
#[gpui::test]
fn run_s_gate_refuses_the_plan_of_a_write_on_a_read_only_connection(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(PG_JOIN)]),
        true,
        "UPDATE orders SET total = 0 WHERE id = 1",
    );
    assert!(run(vcx, "console.explain"));
    wait_until(vcx, "the gate's refusal", |vcx| {
        !toast_texts(vcx).is_empty()
    });
    let said = toast_texts(vcx);
    assert!(
        said.iter().any(|t| t.contains("read-only")),
        "the read-only gate says why: {said:?}"
    );
    assert_eq!(explains(&fake).len(), 0, "nothing sent");
    assert!(status(vcx, console).is_none());
    stop_core_runtime_test(cx);
}

/// On production, ANALYZE meets production's rows of Run's gate (a read runs) and is sent in
/// the rolled-back envelope.
#[gpui::test]
fn explain_analyze_on_production_passes_run_s_gate_as_a_read(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, fake) = console(
        vcx,
        PROD,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "SELECT * FROM orders",
    );
    assert!(run(vcx, "console.explain_analyze"));
    plan(vcx, console);
    assert_eq!(explains(&fake).len(), 1);
    assert_eq!(log(&fake).last().map(String::as_str), Some("ROLLBACK"));
    stop_core_runtime_test(cx);
}

// ---- raw plans -----------------------------------------------------------------------------------

#[gpui::test]
fn a_plan_hacivat_cannot_read_shows_the_server_s_text_with_tree_and_table_off(
    cx: &mut TestAppContext,
) {
    let vcx = shell(cx);
    let (console, _h, _fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query("Seq Scan on orders (not JSON)")]),
        false,
        "SELECT * FROM orders",
    );
    assert!(run(vcx, "console.explain"));
    let got = plan(vcx, console);
    assert!(got.tree().is_none());
    assert_eq!(
        vcx.cx.read(|cx| explain_view::view_of(console, cx)),
        Some(PlanView::Raw)
    );
    // Tree and Table are refused.
    vcx.cx
        .update(|cx| explain_view::set_view(console, PlanView::Table, cx));
    assert_eq!(
        vcx.cx.read(|cx| explain_view::view_of(console, cx)),
        Some(PlanView::Raw)
    );
    let drawn = texts(vcx);
    assert!(
        drawn.contains(&ftl_text(vcx, "hv-plan-raw-note")),
        "{drawn:?}"
    );
    assert!(
        drawn.iter().any(|t| t == "Seq Scan on orders (not JSON)"),
        "the server's text, verbatim: {drawn:?}"
    );
    stop_core_runtime_test(cx);
}

/// A plan of more rows than Hacivat reads is shown raw with its note, never parsed
/// (`PlanError::TooManyRows`, the session's cap).
#[gpui::test]
fn a_plan_larger_than_hacivat_reads_is_never_parsed(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let many = plan_rows(FakeRows::Generated {
        count: hacivat_exec::explain::MAX_PLAN_NODES as u64 + 1,
        cell: |_, _| Value::Text("-> Table scan".into()),
    });
    let (console, _h, _fake) = console(
        vcx,
        STAGING,
        pg_server(vec![many]),
        false,
        "SELECT * FROM orders",
    );
    assert!(run(vcx, "console.explain"));
    let got = plan(vcx, console);
    match &*got {
        Plan::Raw(raw) => assert!(
            matches!(raw.why, RawWhy::Failed(PlanError::TooManyRows { .. })),
            "{:?}",
            raw.why
        ),
        Plan::Tree(_) => panic!("a cut answer was read"),
    }
    let drawn = texts(vcx);
    let note = drawn
        .iter()
        .find(|t| t.starts_with("The server answered more than"))
        .unwrap_or_else(|| panic!("no note: {drawn:?}"));
    assert!(note.contains("200,000"), "{note}");
    stop_core_runtime_test(cx);
}

// ---- the views -----------------------------------------------------------------------------------

/// Still Focus (R-DF-8): expanding a node grows the tree downward from it; the node and the
/// rows above it keep their place.
#[gpui::test]
fn expanding_a_node_grows_downward_and_keeps_the_rows_above_still(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, _fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "SELECT * FROM orders",
    );
    assert!(run(vcx, "console.explain"));
    plan(vcx, console);
    redraw_full(vcx);
    let tree = vcx
        .cx
        .read(|cx| explain_view::tree_of(console, cx))
        .expect("the tree is drawn");
    // The keyboard lands on the tree (the tile's landing).
    in_window(vcx, |window, cx| {
        assert!(hacivat_app::results::focus::focus_results(window, cx));
    });
    vcx.run_until_parked();
    assert!(in_window(vcx, |window, cx| tree
        .read(cx)
        .focus_handle(cx)
        .is_focused(window)));
    // Root, then the first scan, then the Hash: ← collapses it.
    let (root, hash, inner) = vcx.cx.read(|cx| {
        let model = tree.read(cx).model();
        let root = model.root_key();
        let hacivat_ui::tree::ChildState::Loaded(kids) = model.children(root) else {
            panic!("the root has children");
        };
        let hash = kids[1];
        let hacivat_ui::tree::ChildState::Loaded(inner) = model.children(hash) else {
            panic!("the Hash has a child");
        };
        (root, hash, inner[0])
    });
    press_key(vcx, "home");
    press_key(vcx, "down");
    press_key(vcx, "down");
    assert_eq!(vcx.cx.read(|cx| tree.read(cx).cursor()), Some(hash));
    press_key(vcx, "left");
    redraw_full(vcx);
    let before = vcx.cx.read(|cx| {
        (
            tree.read(cx).row_bounds(root).expect("root drawn"),
            tree.read(cx).row_bounds(hash).expect("hash drawn"),
        )
    });
    assert!(!vcx.cx.read(|cx| tree.read(cx).is_expanded(hash)));
    press_key(vcx, "right");
    redraw_full(vcx);
    let after = vcx.cx.read(|cx| {
        (
            tree.read(cx).row_bounds(root).expect("root drawn"),
            tree.read(cx).row_bounds(hash).expect("hash drawn"),
            tree.read(cx).row_bounds(inner).expect("the child drawn"),
        )
    });
    assert!(vcx.cx.read(|cx| tree.read(cx).is_expanded(hash)));
    assert_eq!(after.0, before.0, "the root did not move");
    assert_eq!(after.1, before.1, "the expanded node did not move");
    assert!(
        after.2.origin.y > after.1.origin.y,
        "its child grew below it"
    );
    assert_eq!(vcx.cx.read(|cx| tree.read(cx).cursor()), Some(hash));
    stop_core_runtime_test(cx);
}

fn leaked(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// The table: one row per step, the focused row shown by the least scroll (`FollowFocus`), and
/// a row that is shown never moves the scroll.
#[gpui::test]
fn the_table_follows_the_focused_row_by_the_least_scroll(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let wide = pg_wide(150);
    let (console, _h, _fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(&wide)]),
        false,
        "SELECT * FROM parts",
    );
    assert!(run(vcx, "console.explain"));
    plan(vcx, console);
    redraw_full(vcx);
    click(vcx, "plan-view-table");
    redraw_full(vcx);
    assert_eq!(
        vcx.cx.read(|cx| explain_view::view_of(console, cx)),
        Some(PlanView::Table)
    );
    in_window(vcx, |window, cx| {
        assert!(hacivat_app::results::focus::focus_results(window, cx));
    });
    redraw_full(vcx);
    let scroll = vcx
        .cx
        .read(|cx| explain_view::table_scroll(console, cx))
        .expect("the table's scroll");
    assert_eq!(f32::from(scroll.offset().y), 0.0);
    press_key(vcx, "end");
    redraw_full(vcx);
    assert_eq!(
        vcx.cx.read(|cx| explain_view::table_cursor(console, cx)),
        Some(150)
    );
    let body = vcx.debug_bounds("plan-table-body").expect("the body");
    let last = vcx
        .debug_bounds(leaked("plan-row-150".to_string()))
        .expect("the last row is drawn");
    assert!(
        last.bottom() <= body.bottom() && last.top() >= body.top(),
        "the focused row is shown: {last:?} in {body:?}"
    );
    let moved = f32::from(scroll.offset().y);
    assert!(moved < 0.0, "scrolled to it");
    // A row already shown: no scroll.
    press_key(vcx, "up");
    redraw_full(vcx);
    assert_eq!(
        vcx.cx.read(|cx| explain_view::table_cursor(console, cx)),
        Some(149)
    );
    assert_eq!(
        f32::from(scroll.offset().y),
        moved,
        "a shown row never scrolls"
    );
    // The focus is the cursor row's.
    let row = vcx
        .cx
        .read(|cx| explain_view::table_row_focus(console, 149, cx))
        .expect("its focus");
    assert!(in_window(vcx, |window, _| row.is_focused(window)));
    stop_core_runtime_test(cx);
}

/// Hue Is Meaning: the costliest step is drawn like the others, its share a neutral bar
/// (`text-2` on `seam-soft`); nothing in the plan is red.
#[cfg(feature = "scene-check")]
#[gpui::test]
fn a_costly_step_is_never_red(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, _fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "SELECT * FROM orders",
    );
    assert!(run(vcx, "console.explain_analyze"));
    plan(vcx, console);
    redraw_full(vcx);
    click(vcx, "plan-view-table");
    redraw_full(vcx);
    let table = vcx.debug_bounds("plan-table").expect("the table");
    let (red, red_tint, bars) = in_window(vcx, |window, cx| {
        let c = hacivat_ui_core::theme::Theme::get(cx).tokens.colors;
        (
            hacivat_ui_core::named_rules::solid_quads_within(window, c.red.to_hsla(), table),
            hacivat_ui_core::named_rules::solid_quads_within(window, c.red_tint.to_hsla(), table),
            hacivat_ui_core::named_rules::solid_quads_within(window, c.text_2.to_hsla(), table),
        )
    });
    assert!(red.is_empty() && red_tint.is_empty(), "no red in the plan");
    assert_eq!(bars.len(), 4, "one neutral share bar per step that ran");
    stop_core_runtime_test(cx);
}

// ---- fix round 1 ---------------------------------------------------------------------------------

/// A statement that keeps the session busy for `ms` (another console's, say).
fn slow(prefix: &'static str, ms: u64) -> FakeExec {
    FakeExec {
        delay: std::time::Duration::from_millis(ms),
        ..answer(prefix, "1")
    }
}

fn submit_user(h: &SessionHandle, sql: &str) -> hacivat_session::session::RequestTicket {
    h.submit(Request::Exec {
        sql: sql.to_string(),
        opts: ExecOpts::default(),
        origin: ExecOrigin::User,
    })
}

fn wait_busy(vcx: &VisualTestContext, h: &SessionHandle) {
    wait_until(vcx, "the session busy", |_| {
        matches!(
            h.state().borrow().state,
            hacivat_session::session::SessionState::Busy { .. }
        )
    });
}

/// I-1: the console moved to another session while the explain waited for its context: Run's
/// `submit` rule applies, nothing is sent on either session.
#[gpui::test]
fn a_connection_switch_while_preparing_sends_nothing(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, h, fake) = console(
        vcx,
        STAGING,
        pg_server_with(
            vec![slow("SELECT pg_sleep", 400)],
            vec![plan_query(PG_JOIN)],
        ),
        false,
        "SELECT * FROM orders",
    );
    let other = submit_user(&h, "SELECT pg_sleep(1)");
    wait_busy(vcx, &h);
    assert!(run(vcx, "console.explain"));
    assert!(vcx.cx.read(|cx| explain_view::waiting(console, cx)));
    // Another session takes the console (a reconnect, a rebind).
    let id = profile_id(vcx, STAGING);
    let (rt, profile) = vcx.cx.read(|cx| {
        let m = cx.global::<ConnectionsModel>();
        (
            m.core_runtime().handle(),
            (*m.get(id).expect("saved")).clone(),
        )
    });
    let (h2, fake2) = futures::executor::block_on(hacivat_session::testing::fake_session(
        rt,
        pg_server(vec![plan_query(PG_JOIN)]),
        profile,
    ));
    vcx.cx
        .update(|cx| Consoles::update(cx, console, |s| s.session = Some(h2.clone())));
    let said = ftl_text(vcx, "hv-plan-refused-connection");
    wait_until(vcx, "the refusal", |vcx| toast_texts(vcx).contains(&said));
    assert_eq!(explains(&fake).len(), 0);
    assert_eq!(explains(&fake2).len(), 0);
    assert!(status(vcx, console).is_none(), "no Plan tab opened");
    let other = futures::executor::block_on(other.reply).expect("a reply");
    assert!(other.is_ok(), "the other request ran: {other:?}");
    stop_core_runtime_test(cx);
}

/// I-1: the console's connection was marked read-only (a pending reconnect) while the explain
/// was being prepared: nothing is sent.
#[gpui::test]
fn a_pending_read_only_switch_while_preparing_sends_nothing(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, h, fake) = console(
        vcx,
        STAGING,
        pg_server_with(
            vec![slow("SELECT pg_sleep", 400)],
            vec![plan_query(PG_JOIN)],
        ),
        false,
        "SELECT * FROM orders",
    );
    let _other = submit_user(&h, "SELECT pg_sleep(1)");
    wait_busy(vcx, &h);
    assert!(run(vcx, "console.explain"));
    vcx.cx
        .update(|cx| hacivat_app::exec_ui::set_pending_read_only(console, true, cx));
    let said = ftl_text(vcx, "hv-exec-pending-read-only");
    wait_until(vcx, "the refusal", |vcx| toast_texts(vcx).contains(&said));
    assert_eq!(explains(&fake).len(), 0);
    assert!(status(vcx, console).is_none());
    stop_core_runtime_test(cx);
}

/// I-2: Stop while the explain waits behind another request on its session: that request is
/// never cancelled, and the explain is dropped unsent.
#[gpui::test]
fn stop_while_queued_drops_the_explain_and_cancels_nothing_else(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, h, fake) = console(
        vcx,
        STAGING,
        pg_server_with(
            vec![
                slow("SELECT pg_sleep(1)", 300),
                slow("SELECT pg_sleep(2)", 800),
            ],
            vec![plan_query(PG_JOIN)],
        ),
        false,
        "SELECT * FROM orders",
    );
    // Another console's request runs; the explain's context read queues behind it, and a
    // second one is queued behind that read.
    let first = submit_user(&h, "SELECT pg_sleep(1)");
    wait_busy(vcx, &h);
    assert!(run(vcx, "console.explain"));
    let second = submit_user(&h, "SELECT pg_sleep(2)");
    // The context read lands; the Plan tab opens and waits for the session.
    wait_until(vcx, "the explain waiting for its session", |vcx| {
        matches!(
            status(vcx, console),
            Some(PlanStatus::Running { seq: None })
        )
    });
    focus_console(vcx, console);
    assert!(run(vcx, "exec.cancel"), "Stop ran");
    wait_until(vcx, "the explain stopped", |vcx| {
        matches!(status(vcx, console), Some(PlanStatus::Stopped))
    });
    let first = futures::executor::block_on(first.reply).expect("a reply");
    let second = futures::executor::block_on(second.reply).expect("a reply");
    assert!(first.is_ok() && second.is_ok(), "{first:?} {second:?}");
    assert_eq!(
        fake.cancel_calls(),
        0,
        "nothing was cancelled on the server"
    );
    vcx.run_until_parked();
    assert_eq!(explains(&fake).len(), 0, "the explain never ran");
    assert!(
        !log(&fake).iter().any(|s| s.starts_with("BEGIN ISOLATION")),
        "no envelope either"
    );
    stop_core_runtime_test(cx);
}

/// M6: a session that cannot give its context generation in time (its context read waits
/// behind another request past Run's wait) refuses the explain before anything is built or
/// sent.
#[gpui::test]
fn no_context_generation_refuses_the_explain(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, h, fake) = console(
        vcx,
        STAGING,
        pg_server_with(
            vec![slow("SELECT pg_sleep", 1500)],
            vec![plan_query(PG_JOIN)],
        ),
        false,
        "SELECT * FROM orders",
    );
    let other = submit_user(&h, "SELECT pg_sleep(2)");
    wait_busy(vcx, &h);
    assert!(run(vcx, "console.explain"));
    // Run's wait for the context ends first: no generation.
    vcx.executor()
        .advance_clock(std::time::Duration::from_secs(11));
    let said = ftl_text(vcx, "hv-plan-refused-context");
    wait_until(vcx, "a refusal", |vcx| !toast_texts(vcx).is_empty());
    assert_eq!(toast_texts(vcx), vec![said], "{:?}", status(vcx, console));
    let other = futures::executor::block_on(other.reply).expect("a reply");
    assert!(other.is_ok());
    vcx.run_until_parked();
    assert_eq!(explains(&fake).len(), 0);
    assert!(status(vcx, console).is_none());
    stop_core_runtime_test(cx);
}

/// A MySQL server for a console: its `sql_mode` probe and context read (`shop` the current
/// database), the envelope's limits, `autocommit` on, and `queries`.
fn mysql_server(queries: Vec<FakeQuery>) -> FakeDriver {
    let mut exec = Vec::new();
    for _ in 0..16 {
        exec.push(FakeExec {
            result: Ok(ExecSummary {
                columns: vec!["c0".to_string(), "c1".to_string()],
                rows: vec![vec![
                    Some("ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES".to_string()),
                    Some("shop".to_string()),
                ]],
                row_count: 1,
                ..ExecSummary::default()
            }),
            ..answer("SELECT @@SESSION.sql_mode", "")
        });
        exec.push(FakeExec {
            result: Ok(ExecSummary {
                columns: vec!["c0".to_string(), "c1".to_string()],
                rows: vec![vec![Some("50".to_string()), Some("0".to_string())]],
                row_count: 1,
                ..ExecSummary::default()
            }),
            ..answer(
                "SELECT @@SESSION.lock_wait_timeout, @@SESSION.max_execution_time",
                "",
            )
        });
        exec.push(answer("SELECT @@SESSION.lock_wait_timeout", "50"));
    }
    FakeDriver::new(DbmsKind::MySql)
        .server(ServerInfo {
            kind: DbmsKind::MySql,
            product: "MySQL".to_string(),
            version: Some(SemVerLoose {
                major: 8,
                minor: 4,
                patch: 0,
                raw: "8.4.0".to_string(),
            }),
            raw_version: "8.4.0".to_string(),
            is_replica: Some(false),
        })
        .tracks_transactions()
        .autocommit_flag(Vec::new())
        .exec(exec)
        .queries(queries)
}

const MY_PLAN: &str =
    r#"{"query_block": {"select_id": 1, "table": {"table_name": "t", "access_type": "range"}}}"#;

/// R-M5-68: on MySQL production Run's gate asks about the plain EXPLAIN of a write; the
/// question is plan-only, shows the EXPLAIN sent, and only "Show plan" sends it.
#[gpui::test]
fn a_production_write_s_plan_asks_a_plan_only_question(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, fake) = console(
        vcx,
        MY_PROD,
        mysql_server(vec![plan_query(MY_PLAN), plan_query(MY_PLAN)]),
        false,
        "UPDATE t SET a = now() WHERE id = 1",
    );
    let title = ftl_text(vcx, "hv-plan-confirm-title");
    // Cancel (Escape) sends nothing.
    assert!(run(vcx, "console.explain"));
    wait_until(vcx, "the question, or a refusal", |vcx| {
        !layer_ids(vcx).is_empty() || !toast_texts(vcx).is_empty()
    });
    assert!(
        toast_texts(vcx).is_empty(),
        "refused: {:?} {:?}",
        toast_texts(vcx),
        status(vcx, console)
    );
    redraw_full(vcx);
    assert_eq!(dialog_title(vcx), title, "{:?}", layer_ids(vcx));
    let body = dialog_body(vcx);
    assert!(
        body.contains("EXPLAIN FORMAT=JSON UPDATE t SET a = now() WHERE id = 1"),
        "the EXPLAIN sent is shown: {body}"
    );
    assert!(body.contains("not executed"), "{body}");
    vcx.simulate_keystrokes("escape");
    let said = ftl_text(vcx, "hv-plan-cancelled");
    wait_until(vcx, "the cancel", |vcx| toast_texts(vcx).contains(&said));
    assert_eq!(explains(&fake).len(), 0);
    assert!(status(vcx, console).is_none());
    // Show plan sends it, in the rolled-back envelope.
    assert!(run(vcx, "console.explain"));
    wait_until(vcx, "the question", |vcx| !layer_ids(vcx).is_empty());
    redraw_full(vcx);
    assert_eq!(dialog_title(vcx), title);
    vcx.simulate_keystrokes("enter");
    let got = plan(vcx, console);
    assert!(got.tree().is_some(), "{got:?}");
    let explain = explains(&fake);
    assert_eq!(explain.len(), 1, "{explain:?}");
    assert!(explain[0].starts_with("query: EXPLAIN FORMAT=JSON UPDATE"));
    let sent = log(&fake);
    assert!(
        sent.iter()
            .any(|s| s.starts_with("ROLLBACK AND NO CHAIN NO RELEASE")),
        "rolled back: {sent:?}"
    );
    stop_core_runtime_test(cx);
}

/// R-M5-68: on PostgreSQL production Run's gate would run the write in a transaction and ask;
/// the plain EXPLAIN's envelope is that transaction, rolled back: the plan is shown.
#[gpui::test]
fn a_production_write_s_plan_on_postgres_is_shown(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, fake) = console(
        vcx,
        PROD,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "UPDATE t SET a = now() WHERE id = 1",
    );
    assert!(run(vcx, "console.explain"));
    let got = plan(vcx, console);
    assert!(got.tree().is_some());
    assert_eq!(explains(&fake).len(), 1);
    assert_eq!(log(&fake).last().map(String::as_str), Some("ROLLBACK"));
    // ANALYZE of the same write stays refused.
    let before = explains(&fake).len();
    assert!(run(vcx, "console.explain_analyze"));
    let said = ftl_text(vcx, "hv-plan-analyze-off");
    wait_until(vcx, "the refusal", |vcx| toast_texts(vcx).contains(&said));
    assert_eq!(explains(&fake).len(), before);
    stop_core_runtime_test(cx);
}

/// M5: `results.copy` on the Plan tab copies the plan's text (the keyboard's way to Copy).
#[gpui::test]
fn results_copy_copies_the_plan_text(cx: &mut TestAppContext) {
    let vcx = shell(cx);
    let (console, _h, _fake) = console(
        vcx,
        STAGING,
        pg_server(vec![plan_query(PG_JOIN)]),
        false,
        "SELECT * FROM orders",
    );
    assert!(run(vcx, "console.explain"));
    plan(vcx, console);
    redraw_full(vcx);
    assert!(
        run(vcx, "results.copy"),
        "results.copy is enabled on the Plan tab"
    );
    let copied = vcx
        .cx
        .read_from_clipboard()
        .and_then(|c| c.text())
        .expect("copied");
    assert_eq!(copied, PG_JOIN);
    stop_core_runtime_test(cx);
}
