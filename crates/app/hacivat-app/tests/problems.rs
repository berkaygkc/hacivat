//! M5 Task 39: the console's Problems tab (R-M5-23; ADR 0010 `## m5-t39`): counts, filters,
//! F8 navigation and the list's accessibility, over a FakeDriver session.

mod support;

use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::exec_ui::context::SqlContext;
use hacivat_app::results::problems;
use hacivat_driver::ExecSummary;
use hacivat_driver::fake::{FakeDriver, FakeExec};
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_ui_editor::{EditorView, Severity};
use support::*;

fn mysql() -> FakeDriver {
    let probe = FakeExec {
        prefix: "SELECT @@SESSION.sql_mode",
        result: Ok(ExecSummary {
            rows: vec![vec![Some("ONLY_FULL_GROUP_BY".to_string())]],
            row_count: 1,
            ..ExecSummary::default()
        }),
        delay: Duration::ZERO,
        tx_after: None,
        panics: false,
    };
    FakeDriver::new(DbmsKind::MySql)
        .tracks_transactions()
        .exec(vec![probe; 8])
}

fn console(
    cx: &mut TestAppContext,
) -> (
    &'static mut VisualTestContext,
    ConsoleId,
    Entity<EditorView>,
) {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let p = hacivat_session::profile::Profile {
        engine: DbmsKind::MySql,
        ..test_profile("shop-dev", Some(EnvTag::Dev), "127.0.0.1")
    };
    let profile = add_profile(vcx, p.clone());
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let (session, _fake) =
        futures::executor::block_on(hacivat_session::testing::fake_session(rt, mysql(), p));
    let id = register_test_console(vcx, profile, session);
    wait_until(vcx, "the console's SQL context", |vcx| {
        vcx.cx
            .read(|cx| hacivat_app::exec_ui::sql_context(id, cx) != SqlContext::Pending)
    });
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
    });
    (vcx, id, editor)
}

fn settle(vcx: &VisualTestContext, what: &str, mut done: impl FnMut(&VisualTestContext) -> bool) {
    vcx.executor().allow_parking();
    poll_until(what, || {
        vcx.executor().advance_clock(Duration::from_millis(20));
        vcx.run_until_parked();
        done(vcx)
    });
}

fn caret(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> usize {
    vcx.cx.read(|cx| {
        let snap = editor.read(cx).snapshot();
        snap.selection.main().head
    })
}

/// Two statements: a syntax error in the first (held while the caret is in it, then shown
/// after a second of idle), a lint warning in the second (DELETE without WHERE). The tab joins
/// the strip with its count; Show problems opens it and focuses the list; F8 and ⇧F8 walk the
/// problems and move the editor's caret while the list keeps the focus; the filters hide a kind.
#[gpui::test]
fn problems_panel_counts_and_navigates(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console(cx);
    let text = "SELECT 1 +;\nDELETE FROM orders;";
    vcx.cx
        .update(|cx| editor.update(cx, |e, cx| e.set_text(text, cx)));
    vcx.cx
        .update(|cx| editor.update(cx, |e, cx| e.select_range(0..0, cx)));
    settle(vcx, "an error and a warning", |vcx| {
        let c = vcx.cx.update(|cx| problems::counts(id, cx));
        c.errors == 1 && c.warnings == 1
    });
    let results = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.results.clone())
            .expect("results")
    });
    assert!(
        vcx.cx.read(|cx| results.read(cx).has_problems()),
        "the tab joins the strip at the first error"
    );
    // Show problems: the tab is shown and its list has the focus. (A test console has no
    // console view, which marks it focused when its editor takes the focus.)
    vcx.cx.update(|cx| Consoles::set_focused(cx, Some(id)));
    assert!(run(vcx, problems::SHOW_PROBLEMS));
    vcx.run_until_parked();
    assert!(vcx.cx.read(|cx| problems::shown(id, cx)));
    let list = vcx.cx.update(|cx| {
        // The list's focus (`focus_of` makes it once per console).
        let _ = cx;
        handle_of_problems(id, cx)
    });
    assert_focus_on(vcx, "the problems list", &list);
    let rows = vcx.cx.update(|cx| problems::rows(id, cx));
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].severity, Severity::Error);
    assert_eq!((rows[0].line, rows[0].statement), (1, 0));
    assert_eq!(rows[1].severity, Severity::Warning);
    assert_eq!((rows[1].line, rows[1].column, rows[1].statement), (2, 1, 1));
    // F8 selects the first problem and moves the editor's caret there; again, the second;
    // ⇧F8 goes back. The focus stays on the list.
    press_key(vcx, "f8");
    assert_eq!(caret(vcx, &editor), rows[0].range.start);
    press_key(vcx, "f8");
    assert_eq!(caret(vcx, &editor), rows[1].range.start);
    assert_eq!(
        vcx.cx
            .update(|cx| problems::selected(id, cx))
            .map(|r| r.range),
        Some(rows[1].range.clone())
    );
    press_key(vcx, "shift-f8");
    assert_eq!(caret(vcx, &editor), rows[0].range.start);
    assert_focus_on(vcx, "the problems list", &list);
    // Errors hidden: the warning alone is listed; the counts stay.
    vcx.cx
        .update(|cx| problems::set_filter(id, Severity::Error, false, cx));
    let rows = vcx.cx.update(|cx| problems::rows(id, cx));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].severity, Severity::Warning);
    assert_eq!(vcx.cx.update(|cx| problems::counts(id, cx)).errors, 1);
    // Enter reveals the problem in the editor and gives it the focus.
    press_key(vcx, "down");
    press_key(vcx, "enter");
    assert_eq!(caret(vcx, &editor), rows[0].range.start);
    let editor_focus = vcx
        .cx
        .read(|cx| gpui::Focusable::focus_handle(editor.read(cx), cx));
    assert_focus_on(vcx, "the editor", &editor_focus);
    stop_core_runtime_test(cx);
}

/// The Problems list's focus handle.
fn handle_of_problems(id: ConsoleId, cx: &mut gpui::App) -> gpui::FocusHandle {
    problems::list_focus(id, cx)
}

/// The tab stays in the strip once it joined (the strip never shifts while typing), and its
/// title follows the count.
#[gpui::test]
fn the_problems_tab_stays_and_counts(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console(cx);
    vcx.cx.update(|cx| {
        editor.update(cx, |e, cx| e.set_text("DELETE FROM orders;", cx));
    });
    settle(vcx, "the warning", |vcx| {
        vcx.cx.update(|cx| problems::counts(id, cx)).warnings == 1
    });
    let title = vcx.cx.update(|cx| problems::title(id, cx));
    assert_eq!(title.replace(['\u{2068}', '\u{2069}'], ""), "Problems 1");
    vcx.cx.update(|cx| {
        editor.update(cx, |e, cx| {
            e.set_text("DELETE FROM orders WHERE id = 1;", cx)
        });
    });
    settle(vcx, "no warning", |vcx| {
        vcx.cx.update(|cx| problems::counts(id, cx)).warnings == 0
    });
    let results = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.results.clone())
            .expect("results")
    });
    assert!(vcx.cx.read(|cx| results.read(cx).has_problems()));
    assert_eq!(vcx.cx.update(|cx| problems::title(id, cx)), "Problems");
    stop_core_runtime_test(cx);
}

// ## m5-t39-fr1 (I5)
/// Problems across many statements: F8 walks them and the list scrolls to each one's line,
/// counting the group headers before it (a row index would land short of it).
#[gpui::test]
fn f8_scrolls_to_the_line_of_the_problem_across_many_statements(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console(cx);
    let n = 30;
    let text: String = (0..n)
        .map(|i| format!("DELETE FROM orders_{i};\n"))
        .collect();
    vcx.cx
        .update(|cx| editor.update(cx, |e, cx| e.set_text(&text, cx)));
    settle(vcx, "a warning per statement", |vcx| {
        vcx.cx.update(|cx| problems::counts(id, cx)).warnings == n
    });
    vcx.cx.update(|cx| Consoles::set_focused(cx, Some(id)));
    assert!(run(vcx, problems::SHOW_PROBLEMS));
    vcx.run_until_parked();
    let rows = vcx.cx.update(|cx| problems::rows(id, cx));
    assert_eq!(rows.len(), n);
    for i in 0..n {
        press_key(vcx, "f8");
        assert_eq!(caret(vcx, &editor), rows[i].range.start, "row {i}");
        // One header per statement: row i is line 2i + 1.
        assert_eq!(
            vcx.cx.update(|cx| problems::scrolled_line(id, cx)),
            Some(2 * i + 1),
            "row {i}"
        );
        assert_eq!(problems::line_of(&rows, i), 2 * i + 1);
    }
    // Wrapping back to the first.
    press_key(vcx, "f8");
    assert_eq!(vcx.cx.update(|cx| problems::scrolled_line(id, cx)), Some(1));
    stop_core_runtime_test(cx);
}

/// The list's keys are keymap commands of the `Problems` context (M3): rebindable, listed, and
/// resolved through the real dispatcher (the DataGrip preset's F2 / ⇧F2 rows replace them).
#[gpui::test]
fn the_list_keys_come_from_the_keymap(cx: &mut TestAppContext) {
    let (vcx, id, editor) = console(cx);
    let text = "DELETE FROM a;\nDELETE FROM b;\n";
    vcx.cx
        .update(|cx| editor.update(cx, |e, cx| e.set_text(text, cx)));
    settle(vcx, "two warnings", |vcx| {
        vcx.cx.update(|cx| problems::counts(id, cx)).warnings == 2
    });
    let km = active_keymap(vcx);
    let chords: Vec<String> = km
        .keymap
        .bindings_for(problems::NEXT, &km.layout)
        .into_iter()
        .filter(|b| b.context == problems::PROBLEMS_CONTEXT)
        .map(|b| hacivat_ui_core::keymap::chord_string(&b.chord))
        .collect();
    assert!(chords.iter().any(|c| c == "f8"), "{chords:?}");
    vcx.cx.update(|cx| Consoles::set_focused(cx, Some(id)));
    assert!(run(vcx, problems::SHOW_PROBLEMS));
    vcx.run_until_parked();
    let rows = vcx.cx.update(|cx| problems::rows(id, cx));
    press_key(vcx, "f8");
    press_key(vcx, "f8");
    assert_eq!(caret(vcx, &editor), rows[1].range.start);
    press_key(vcx, "shift-f8");
    assert_eq!(caret(vcx, &editor), rows[0].range.start);
    stop_core_runtime_test(cx);
}
