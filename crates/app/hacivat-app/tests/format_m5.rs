// ## m5-t40-format
//! M5 Task 40 in the app (SQL-FMT in the editor, R-M5-12, NOTES surface 8): `editor.reformat`
//! on a connected console through the real language service lands as one undo group with the
//! caret kept, says what it did in a toast, changes nothing of a statement it cannot verify, is
//! keyword case only on SQLite, and never runs on save by default.

mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, EntityInputHandler as _, Focusable as _, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::scripts::open::{install_service, open_script};
use hacivat_app::scripts::tabs::{Load, ScriptDoc};
use hacivat_app::scripts::{LibraryId, RelPath};
use hacivat_driver::fake::FakeDriver;
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_scripts::LogicalDb;
use hacivat_scripts::service::{LibraryService, ServiceOptions};
use hacivat_scripts::testing::FakeEventSource;
use hacivat_sql_editor::SqlLanguageService;
use hacivat_ui::panes::TabId;
use hacivat_ui_editor::EditorView;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use support::*;

fn pg_console(cx: &mut TestAppContext) -> (&'static mut VisualTestContext, ConsoleId) {
    let vcx = shell_with_fake(
        cx,
        "en",
        answers_probe(FakeDriver::new(DbmsKind::Postgres).tracks_transactions()),
    );
    add_profile(
        vcx,
        test_profile("orders-dev", Some(EnvTag::Dev), "10.0.0.7"),
    );
    in_window(vcx, |window, _| window.activate_window());
    connect(vcx, "orders-dev");
    wait_until(vcx, "a console with its SQL context", |vcx| {
        active_console(vcx).is_some_and(|c| {
            vcx.cx
                .read(|cx| Consoles::get(cx, c).is_some_and(|s| s.sql.is_some()))
        })
    });
    let id = active_console(vcx).expect("a console");
    (vcx, id)
}

/// [`wait_until`] that moves the fake clock 2 ms a round: the service polls the pool's answers
/// on a 2 ms timer.
fn wait_clocked(
    vcx: &VisualTestContext,
    what: &str,
    mut f: impl FnMut(&VisualTestContext) -> bool,
) {
    wait_until(vcx, what, |vcx| {
        vcx.executor().advance_clock(Duration::from_millis(2));
        f(vcx)
    });
}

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

fn service_of(vcx: &VisualTestContext, id: ConsoleId) -> std::rc::Rc<SqlLanguageService> {
    vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.service.clone())
            .expect("the console's service")
    })
}

fn text(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> String {
    vcx.cx
        .read(|cx| editor.read(cx).snapshot().buffer.to_string())
}

fn caret(vcx: &VisualTestContext, editor: &Entity<EditorView>) -> usize {
    vcx.cx
        .read(|cx| editor.read(cx).snapshot().selection.main().head)
}

/// Puts `text` in the editor with the caret at `at`, focused.
fn set_text(vcx: &VisualTestContext, editor: &Entity<EditorView>, text: &str, at: usize) {
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            v.set_text(text, cx);
            v.select_range(at..at, cx);
        });
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
}

#[gpui::test]
fn reformat_is_one_undo_group_and_keeps_the_caret(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx);
    let editor = editor_of(vcx, id);
    let before = "select a ,b from   orders where a = 1";
    // The caret in "or|ders".
    set_text(vcx, &editor, before, 21);
    assert!(run(vcx, "editor.reformat"));
    wait_clocked(vcx, "the format landed", |vcx| text(vcx, &editor) != before);
    let after = text(vcx, &editor);
    assert!(after.starts_with("SELECT"), "{after}");
    // The caret is still between "or" and "ders".
    let at = caret(vcx, &editor);
    assert_eq!(&after[at - 2..at + 4], "orders", "{after} at {at}");
    // The toast says it.
    wait_clocked(vcx, "the format toast", |vcx| {
        toast_texts(vcx)
            .iter()
            .any(|t| t == "Formatted 1 statement")
    });
    // One undo takes it all back.
    assert!(run(vcx, "editor.undo"));
    vcx.run_until_parked();
    assert_eq!(text(vcx, &editor), before);
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn failed_verification_changes_nothing(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx);
    let editor = editor_of(vcx, id);
    let before = "select   1;\nselect   2;";
    set_text(vcx, &editor, before, 0);
    // libpg_query cannot be reached: no fingerprint can prove a statement unchanged.
    service_of(vcx, id).simulate_oracle_unavailable(true);
    assert!(run(vcx, "editor.reformat_file"));
    wait_clocked(vcx, "the refusal toast", |vcx| {
        toast_texts(vcx)
            .iter()
            .any(|t| t == "Statement 1 left as it was")
    });
    assert_eq!(text(vcx, &editor), before, "nothing changed");
    assert!(
        toast_texts(vcx)
            .iter()
            .any(|t| t.starts_with("Formatting would have changed what it does")),
        "{:?}",
        toast_texts(vcx)
    );
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn sqlite_reformat_is_keyword_case_only(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx);
    let editor = editor_of(vcx, id);
    // The console reads as SQLite (its dialect and the console's context).
    let ctx = DialectCtx::new(DialectId::Sqlite, None);
    let doc = vcx.cx.read(|cx| editor.read(cx).doc());
    let service = service_of(vcx, id);
    vcx.cx.update(|cx| {
        service.set_sql_context(doc, ctx, ClientFlavor::Sqlite3, cx);
        Consoles::update(cx, id, |s| s.sql = Some(ctx));
    });
    let before = "select   a ,b from   t where a = 1;";
    set_text(vcx, &editor, before, 0);
    assert!(run(vcx, "editor.reformat"));
    wait_clocked(vcx, "the keyword case", |vcx| text(vcx, &editor) != before);
    assert_eq!(
        text(vcx, &editor),
        "SELECT   a ,b FROM   t WHERE a = 1;",
        "keyword case only: the layout is as typed"
    );
    wait_clocked(vcx, "the SQLite toast", |vcx| {
        let t = toast_texts(vcx);
        t.iter().any(|t| t == "Keyword case changed in 1 statement")
            && t.iter()
                .any(|t| t == "SQLite has no formatter yet; only keyword case changes.")
    });
    stop_core_runtime_test(cx);
}

/// Nothing formats a saved file unless `format.on_save` is on (D-060; off by default).
#[gpui::test]
fn format_never_runs_on_save_by_default(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", FakeDriver::new(DbmsKind::Postgres));
    in_window(vcx, |window, _| window.activate_window());
    assert!(
        !vcx.cx
            .read(|cx| cx.global::<hacivat_app::AppState>().settings.format.on_save),
        "off by default"
    );
    let root = temp_root().join("lib");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.sql"), "select   1").unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let (service, lib) = library(vcx, &root);
    let tab = open_unbound(vcx, lib, "a.sql");
    let editor = script_editor(vcx, tab);
    in_window(vcx, |window, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        editor.update(cx, |e, cx| {
            let len = e.snapshot().buffer.len_bytes();
            e.select_range(len..len, cx);
            e.replace_text_in_range(None, " ;", window, cx);
        });
    });
    vcx.run_until_parked();
    assert!(run(vcx, "file.save"));
    wait_until(vcx, "the save", |_| {
        std::fs::read_to_string(root.join("a.sql")).unwrap() == "select   1 ;"
    });
    settle(vcx, Duration::from_millis(200));
    assert_eq!(
        std::fs::read_to_string(root.join("a.sql")).unwrap(),
        "select   1 ;",
        "saved as typed"
    );
    assert_eq!(text(vcx, &editor), "select   1 ;");
    service.shutdown();
    stop_core_runtime_test(cx);
}

/// A library over `root` on the app's script service (a fake event source).
pub(crate) fn library(
    vcx: &VisualTestContext,
    root: &std::path::Path,
) -> (Arc<LibraryService>, LibraryId) {
    let paths = paths(vcx);
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let (_, watch) = FakeEventSource::new();
    let opts = ServiceOptions {
        settle: Duration::from_millis(20),
        git_debounce: Duration::from_millis(40),
        recheck: Duration::from_millis(60),
        home: None,
        ..ServiceOptions::default()
    };
    let service = Arc::new(LibraryService::open_with(
        &paths,
        &rt,
        watch.sources(),
        opts,
    ));
    {
        let service = service.clone();
        vcx.cx.update(|cx| install_service(service, cx));
    }
    let lib = futures::executor::block_on(service.attach(
        root.to_path_buf(),
        Some(LogicalDb::parse("lib").unwrap()),
        false,
    ))
    .expect("the library attaches");
    wait_until(vcx, "the library is listed", |_| {
        service
            .snapshot()
            .view(None)
            .library(lib)
            .is_some_and(|l| !l.entries().is_empty())
    });
    (service, lib)
}

/// Opens `rel` of `lib` without a connection; its tab.
pub(crate) fn open_unbound(vcx: &VisualTestContext, lib: LibraryId, rel: &str) -> TabId {
    let rel_path = RelPath::parse(rel).unwrap();
    vcx.cx
        .update(|cx| open_script(cx, lib, rel_path, None, None));
    wait_until(vcx, "the script tab shows its file", |vcx| {
        redraw_full(vcx);
        active_script(vcx).is_some_and(|(_, d)| vcx.cx.read(|cx| *d.read(cx).load() == Load::Ready))
    });
    active_script(vcx).expect("a script tab").0
}

fn active_script(vcx: &VisualTestContext) -> Option<(TabId, Entity<ScriptDoc>)> {
    let ws = workspace(vcx);
    let tab = vcx.cx.read(|cx| ws.read(cx).active_tab())?;
    let doc = vcx
        .cx
        .read(|cx| hacivat_app::scripts::tabs::doc_of_tab(tab, cx))?;
    Some((tab, doc))
}

pub(crate) fn script_editor(vcx: &VisualTestContext, tab: TabId) -> Entity<EditorView> {
    wait_until(vcx, "the script tab's console", |vcx| {
        vcx.cx
            .read(|cx| Consoles::by_tab(cx, tab).and_then(|c| Consoles::get(cx, c)?.editor.clone()))
            .is_some()
    });
    vcx.cx.read(|cx| {
        Consoles::by_tab(cx, tab)
            .and_then(|c| Consoles::get(cx, c)?.editor.clone())
            .expect("the script tab's editor")
    })
}

/// ## m5-t40-fr1 (I2; the review's probe 1): the real formatter coalesces a re-cased keyword
/// with the blank run after it into one edit of another length; a caret inside the keyword
/// stays inside it.
#[gpui::test]
fn a_caret_in_a_keyword_next_to_collapsed_blanks_stays_in_the_word(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx);
    let editor = editor_of(vcx, id);
    let before = "select   a from t";
    // "sel|ect"
    set_text(vcx, &editor, before, 3);
    assert!(run(vcx, "editor.reformat"));
    wait_clocked(vcx, "the format landed", |vcx| text(vcx, &editor) != before);
    let after = text(vcx, &editor);
    assert!(after.starts_with("SELECT a"), "{after}");
    assert_eq!(caret(vcx, &editor), 3, "{after}");
    stop_core_runtime_test(cx);
}
