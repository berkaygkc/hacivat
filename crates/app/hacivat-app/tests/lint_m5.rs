// ## m5-t40-lint-config
//! M5 Task 40 in the app: the lint configuration a console's service analyses with (Settings,
//! then a script library's `.hacivat/sql.toml` above them, R-M5-35), the project file read only
//! as untrusted data (never written, a link refused, unknown keys diagnostics, no session or
//! safety fact from it), and one-click fixes (R-M5-12): offered for `Safe` fixes only, never
//! applied unverified (R-M5-28).

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::scripts::LibraryId;
use hacivat_app::scripts::RelPath;
use hacivat_app::scripts::open::{install_service, open_script};
use hacivat_app::scripts::tabs::Load;
use hacivat_driver::fake::FakeDriver;
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_scripts::LogicalDb;
use hacivat_scripts::service::{LibraryService, ServiceOptions};
use hacivat_scripts::testing::FakeEventSource;
use hacivat_settings::LintLevel;
use hacivat_sql_editor::SqlLanguageService;
use hacivat_sql_editor::lint_config::{
    ProjectDiag, SessionFacts, lint_config, parse_project_file, user_layer,
};
use hacivat_ui::panes::TabId;
use hacivat_ui_editor::{EditorView, FixOutcome, LanguageService, Refusal};
use sql_lint::RuleLevel;
use support::*;

const NULL_CMP: &str = "lint.correctness.null-comparison";
const UNUSED_CTE: &str = "lint.suspicious.unused-cte";

// ---- helpers ----------------------------------------------------------------------------------

fn library(vcx: &VisualTestContext, root: &std::path::Path) -> (Arc<LibraryService>, LibraryId) {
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
        Some(LogicalDb::parse("orders").unwrap()),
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

/// A library folder `orders` with `a.sql` and, when given, `.hacivat/sql.toml`.
fn library_dir(project: Option<&str>) -> std::path::PathBuf {
    let root = temp_root().join("orders");
    std::fs::create_dir_all(root.join(".hacivat")).unwrap();
    std::fs::write(root.join("a.sql"), "SELECT * FROM t WHERE a = NULL;").unwrap();
    if let Some(text) = project {
        std::fs::write(root.join(".hacivat/sql.toml"), text).unwrap();
    }
    std::fs::canonicalize(&root).unwrap()
}

fn open_unbound(vcx: &VisualTestContext, lib: LibraryId, rel: &str) -> TabId {
    let rel_path = RelPath::parse(rel).unwrap();
    vcx.cx
        .update(|cx| open_script(cx, lib, rel_path, None, None));
    wait_until(vcx, "the script tab shows its file", |vcx| {
        redraw_full(vcx);
        let ws = workspace(vcx);
        vcx.cx.read(|cx| {
            ws.read(cx)
                .active_tab()
                .and_then(|t| hacivat_app::scripts::tabs::doc_of_tab(t, cx))
                .is_some_and(|d| *d.read(cx).load() == Load::Ready)
        })
    });
    let ws = workspace(vcx);
    vcx.cx.read(|cx| ws.read(cx).active_tab()).expect("a tab")
}

fn console_of_tab(vcx: &VisualTestContext, tab: TabId) -> ConsoleId {
    wait_until(vcx, "the tab's console", |vcx| {
        vcx.cx.read(|cx| {
            Consoles::by_tab(cx, tab).is_some_and(|c| {
                Consoles::get(cx, c).is_some_and(|s| s.service.is_some() && s.editor.is_some())
            })
        })
    });
    vcx.cx
        .read(|cx| Consoles::by_tab(cx, tab))
        .expect("a console")
}

fn editor_of(vcx: &VisualTestContext, id: ConsoleId) -> Entity<EditorView> {
    vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console's editor")
    })
}

fn service_of(vcx: &VisualTestContext, id: ConsoleId) -> Rc<SqlLanguageService> {
    vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.service.clone())
            .expect("the console's service")
    })
}

fn doc_of(vcx: &VisualTestContext, id: ConsoleId) -> hacivat_ui_editor::DocId {
    let editor = editor_of(vcx, id);
    vcx.cx.read(|cx| editor.read(cx).doc())
}

fn version_of(vcx: &VisualTestContext, id: ConsoleId) -> u64 {
    let editor = editor_of(vcx, id);
    vcx.cx.read(|cx| editor.read(cx).snapshot().version)
}

fn level(vcx: &VisualTestContext, id: ConsoleId, key: &str) -> Option<RuleLevel> {
    let svc = service_of(vcx, id);
    svc.lint_config(doc_of(vcx, id)).levels.get(key).copied()
}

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
    let active = |vcx: &VisualTestContext| {
        let tab = with_ws(vcx, |ws, _, _| ws.active_tab())?;
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab))
    };
    wait_until(vcx, "a console with its SQL context", |vcx| {
        active(vcx).is_some_and(|c| {
            vcx.cx
                .read(|cx| Consoles::get(cx, c).is_some_and(|s| s.sql.is_some()))
        })
    });
    let id = active(vcx).expect("a console");
    (vcx, id)
}

fn set_text(vcx: &VisualTestContext, id: ConsoleId, text: &str) {
    let editor = editor_of(vcx, id);
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.set_text(text, cx));
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
}

/// The lint diagnostic `code` at the editor's version, once it landed.
fn lint_diag(vcx: &VisualTestContext, id: ConsoleId, code: &str) -> sql_syntax::Diag {
    let svc = service_of(vcx, id);
    let doc = doc_of(vcx, id);
    let find = |vcx: &VisualTestContext| {
        svc.analysis_diagnostics(doc, version_of(vcx, id), 0..usize::MAX)
            .into_iter()
            .find(|d| &*d.code == code)
    };
    wait_until(vcx, code, |vcx| {
        vcx.executor().advance_clock(Duration::from_millis(20));
        find(vcx).is_some()
    });
    find(vcx).expect("the diagnostic")
}

fn apply_fix(vcx: &VisualTestContext, id: ConsoleId, fix: hacivat_ui_editor::FixId) -> FixOutcome {
    let svc = service_of(vcx, id);
    let doc = doc_of(vcx, id);
    let version = version_of(vcx, id);
    let got: Rc<RefCell<Option<FixOutcome>>> = Rc::default();
    let sink = got.clone();
    vcx.cx.update(|cx| {
        svc.apply_fix(
            doc,
            version,
            fix,
            Box::new(move |o, _| *sink.borrow_mut() = Some(o)),
            cx,
        )
    });
    wait_until(vcx, "the fix's answer", |vcx| {
        vcx.executor().advance_clock(Duration::from_millis(2));
        got.borrow().is_some()
    });
    got.borrow_mut().take().expect("an answer")
}

// ---- the project file -------------------------------------------------------------------------

#[gpui::test]
fn project_lint_file_overrides_user_settings(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", FakeDriver::new(DbmsKind::Postgres));
    in_window(vcx, |window, _| window.activate_window());
    // The user raised the NULL comparison rule and a style rule.
    vcx.cx.update(|cx| {
        hacivat_app::shell::update_settings(cx, |s| {
            s.lint
                .rules
                .insert("correctness.null-comparison".into(), LintLevel::Error);
            s.lint
                .rules
                .insert("style.identifier-needs-quoting".into(), LintLevel::Error);
        });
    });
    let root = library_dir(Some("[lint.rules]\ncorrectness = \"off\"\n"));
    let (service, lib) = library(vcx, &root);
    let tab = open_unbound(vcx, lib, "a.sql");
    let id = console_of_tab(vcx, tab);
    wait_until(vcx, "the project file's layer", |vcx| {
        level(vcx, id, "correctness") == Some(RuleLevel::Off)
    });
    // The project's group key wins over the user's rule key under it; the user's other rows
    // stay.
    assert_eq!(level(vcx, id, "correctness.null-comparison"), None);
    assert_eq!(
        level(vcx, id, "style.identifier-needs-quoting"),
        Some(RuleLevel::Error)
    );
    // Settings › Lint shows the tab's project file.
    let editor = editor_of(vcx, id);
    in_window(vcx, |window, cx| {
        let h = editor.read(cx).focus_handle(cx);
        window.focus(&h, cx);
    });
    wait_until(vcx, "the Settings page's project file", |vcx| {
        vcx.cx.read(|cx| {
            hacivat_app::settings_ui::lint::project(cx).is_some_and(|p| {
                p.library.as_ref() == "orders"
                    && p.levels == vec![("correctness".to_string(), RuleLevel::Off)]
            })
        })
    });
    // A settings change keeps the project file above it.
    vcx.cx.update(|cx| {
        hacivat_app::shell::update_settings(cx, |s| {
            s.lint.rules.insert("correctness".into(), LintLevel::Error);
        });
    });
    vcx.run_until_parked();
    assert_eq!(level(vcx, id, "correctness"), Some(RuleLevel::Off));
    service.shutdown();
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn project_lint_file_is_never_written(cx: &mut TestAppContext) {
    let vcx = shell_with_fake(cx, "en", FakeDriver::new(DbmsKind::Postgres));
    in_window(vcx, |window, _| window.activate_window());
    let text = "# a teammate's file\n[lint.rules]\nall = \"warning\"  # keep\n";
    let root = library_dir(Some(text));
    let file = root.join(".hacivat/sql.toml");
    let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();
    let (service, lib) = library(vcx, &root);
    let tab = open_unbound(vcx, lib, "a.sql");
    let id = console_of_tab(vcx, tab);
    wait_until(vcx, "the project file read", |vcx| {
        level(vcx, id, "all") == Some(RuleLevel::Warning)
    });
    vcx.cx.update(|cx| {
        hacivat_app::shell::update_settings(cx, |s| {
            s.lint.rules.insert("all".into(), LintLevel::Off);
        });
    });
    settle(vcx, Duration::from_millis(100));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), stamp);
    // Nothing else appeared beside it but the manifest the library may write.
    let names: Vec<String> = std::fs::read_dir(root.join(".hacivat"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "workspace.toml")
        .collect();
    assert_eq!(names, vec!["sql.toml".to_string()]);
    service.shutdown();
    stop_core_runtime_test(cx);
}

#[cfg(unix)]
#[gpui::test]
fn project_lint_file_symlink_outside_the_library_is_refused(cx: &mut TestAppContext) {
    let outside = temp_root().join("elsewhere.toml");
    std::fs::write(&outside, "[lint.rules]\nall = \"off\"\n").unwrap();
    let root = library_dir(None);
    std::os::unix::fs::symlink(&outside, root.join(".hacivat/sql.toml")).unwrap();
    // The reader never follows it.
    let read = hacivat_sql_editor::lint_config::read_project_file(&root).expect("a file is there");
    assert!(read.levels.is_empty());
    assert_eq!(
        read.diags,
        vec![ProjectDiag::Unreadable(
            hacivat_scripts::manifest::Diag::LinkIgnored
        )]
    );
    // Nor does a tab of the library.
    let vcx = shell_with_fake(cx, "en", FakeDriver::new(DbmsKind::Postgres));
    in_window(vcx, |window, _| window.activate_window());
    let (service, lib) = library(vcx, &root);
    let tab = open_unbound(vcx, lib, "a.sql");
    let id = console_of_tab(vcx, tab);
    settle(vcx, Duration::from_millis(200));
    assert_eq!(level(vcx, id, "all"), None);
    service.shutdown();
    stop_core_runtime_test(cx);
}

#[test]
fn project_lint_file_with_unknown_keys_is_a_diagnostic() {
    let f = parse_project_file(
        b"format = 1\n[lint.rules]\nall = \"warning\"\nnot.a-rule = \"off\"\n\
          \"style.identifier-needs-quoting\" = \"shout\"\n[editor]\nfont = \"x\"\n",
    );
    assert_eq!(f.levels, vec![("all".to_string(), RuleLevel::Warning)]);
    for d in [
        ProjectDiag::UnknownKey("format".into()),
        ProjectDiag::UnknownKey("editor".into()),
        ProjectDiag::UnknownRule("not.a-rule".into()),
        ProjectDiag::BadLevel("style.identifier-needs-quoting".into()),
    ] {
        assert!(f.diags.contains(&d), "{d:?} in {:?}", f.diags);
    }
}

#[test]
fn project_lint_file_cannot_change_safety_or_connection_settings() {
    let f = parse_project_file(
        b"[lint]\nonly_full_group_by = false\nconnection_profile = \"Admin\"\n\
          sql_mode_known = true\nstrict_mode = false\nbudget = 999\n\
          [lint.rules]\nall = \"off\"\n\
          [connection]\nread_only = false\nhost = \"10.9.9.9\"\n[safety]\nprofile = \"Admin\"\n",
    );
    assert_eq!(f.levels, vec![("all".to_string(), RuleLevel::Off)]);
    let facts = SessionFacts::from_sql_mode(sql_dialect::DialectId::MySql, "ONLY_FULL_GROUP_BY")
        .with_session(Some(true));
    let cfg = lint_config(
        &user_layer(&hacivat_settings::LintSettings::default()),
        Some(&f.layer()),
        &facts,
    );
    // The session's facts stand: read-only, ONLY_FULL_GROUP_BY, non-strict.
    assert_eq!(cfg.connection_profile, facts.connection_profile);
    assert!(facts.connection_profile.is_some());
    assert_eq!(cfg.only_full_group_by, Some(true));
    assert_eq!(cfg.strict_mode, Some(false));
    assert_eq!(cfg.budget, sql_lint::RULE_BUDGET);
    assert_eq!(f.diags.len(), 7, "{:?}", f.diags);
}

// ---- one-click fixes --------------------------------------------------------------------------

#[gpui::test]
fn unsafe_fix_has_no_apply_button(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx);
    set_text(
        vcx,
        id,
        "WITH u AS (SELECT 1) SELECT 2;\nSELECT * FROM t WHERE a = NULL;",
    );
    let svc = service_of(vcx, id);
    let doc = doc_of(vcx, id);
    // The unused CTE's fix is Unsafe: no id, so the hover card and the problems panel draw no
    // Apply fix (`EditorDiagnostic::fixes` lists only these ids).
    let cte = lint_diag(vcx, id, UNUSED_CTE);
    assert!(
        !cte.fixes.is_empty(),
        "the rule has a fix, not a one-click one"
    );
    assert!(svc.fix_ids(doc, version_of(vcx, id), &cte).is_empty());
    // The NULL comparison's is Safe: one.
    let null = lint_diag(vcx, id, NULL_CMP);
    assert_eq!(svc.fix_ids(doc, version_of(vcx, id), &null).len(), 1);
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn fix_waits_for_the_oracle_or_refuses(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx);
    let before = "SELECT * FROM t WHERE a = NULL;";
    set_text(vcx, id, before);
    let svc = service_of(vcx, id);
    let doc = doc_of(vcx, id);
    let diag = lint_diag(vcx, id, NULL_CMP);
    let fix = svc.fix_ids(doc, version_of(vcx, id), &diag)[0];
    // The oracle is busy with 200 diagnostics jobs: the fix's verification (FixVerify) runs
    // first and its answer is verified edits.
    let load = hacivat_sql_editor::OracleLoad::new(200, Duration::from_millis(10));
    let outcome = apply_fix(vcx, id, fix);
    let left = hacivat_sql_editor::OracleLoad::queued();
    drop(load);
    match outcome {
        FixOutcome::Edits { edits, .. } => {
            let mut text = before.to_string();
            for (r, t) in edits.iter().rev() {
                text.replace_range(r.clone(), t);
            }
            assert_eq!(text, "SELECT * FROM t WHERE a IS NULL;");
        }
        other => panic!("{other:?}"),
    }
    assert!(left > 100, "it overtook the queue: {left} jobs left");
    // The oracle unavailable: refused, never applied unverified.
    svc.simulate_oracle_unavailable(true);
    assert_eq!(
        apply_fix(vcx, id, fix),
        FixOutcome::Refused(Refusal::NotVerified)
    );
    svc.simulate_oracle_unavailable(false);
    let editor = editor_of(vcx, id);
    assert_eq!(
        vcx.cx
            .read(|cx| editor.read(cx).snapshot().buffer.to_string()),
        before
    );
    stop_core_runtime_test(cx);
}

// ---- ## m5-t40-fr1 (I1, I4c): the session's facts follow the probe that read them ----------

const MYSQL_HOST: &str = "10.0.0.3";

fn exec_answer(
    prefix: &'static str,
    row: Option<&str>,
    delay: Duration,
) -> hacivat_driver::fake::FakeExec {
    hacivat_driver::fake::FakeExec {
        prefix,
        result: Ok(hacivat_driver::ExecSummary {
            rows: row.map_or_else(Vec::new, |v| vec![vec![Some(v.to_string())]]),
            row_count: u64::from(row.is_some()),
            ..hacivat_driver::ExecSummary::default()
        }),
        delay,
        tx_after: None,
        panics: false,
    }
}

/// A MySQL console whose first `sql_mode` probe answers `ONLY_FULL_GROUP_BY` and strict mode,
/// and whose second answers no value, 1.5 s late; its fake.
fn mysql_console(
    cx: &mut TestAppContext,
) -> (&'static mut VisualTestContext, ConsoleId, Arc<FakeDriver>) {
    mysql_console_with(
        cx,
        &[
            (
                Some("ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES"),
                Duration::ZERO,
            ),
            (None, Duration::from_millis(1500)),
        ],
        true,
    )
}

/// A MySQL console whose console probes answer `probes` in turn (a value or none, after a
/// delay); with `settled`, once its SQL context is set.
fn mysql_console_with(
    cx: &mut TestAppContext,
    probes: &[(Option<&'static str>, Duration)],
    settled: bool,
) -> (&'static mut VisualTestContext, ConsoleId, Arc<FakeDriver>) {
    // The session's own context read (`SELECT @@SESSION.sql_mode, DATABASE()`) comes first in
    // the script, so it never takes the console probe's answers (a prefix match).
    let mut exec: Vec<hacivat_driver::fake::FakeExec> = (0..16)
        .map(|_| hacivat_driver::fake::FakeExec {
            prefix: "SELECT @@SESSION.sql_mode, DATABASE()",
            result: Ok(hacivat_driver::ExecSummary {
                rows: vec![vec![Some(String::new()), Some("orders".to_string())]],
                row_count: 1,
                ..hacivat_driver::ExecSummary::default()
            }),
            delay: Duration::ZERO,
            tx_after: None,
            panics: false,
        })
        .collect();
    exec.extend(
        probes
            .iter()
            .map(|(row, delay)| exec_answer("SELECT @@SESSION.sql_mode", *row, *delay)),
    );
    exec.extend((0..32).map(|_| hacivat_driver::fake::FakeExec {
        prefix: "SELECT DATABASE()",
        result: Ok(hacivat_driver::ExecSummary {
            rows: vec![vec![
                Some("orders".to_string()),
                Some("deploy@%".to_string()),
            ]],
            row_count: 1,
            ..hacivat_driver::ExecSummary::default()
        }),
        delay: Duration::ZERO,
        tx_after: None,
        panics: false,
    }));
    let fake = FakeDriver::new(DbmsKind::MySql)
        .tracks_transactions()
        .exec(exec);
    let (vcx, fakes) = shell_with_routes(cx, "en", vec![(DbmsKind::MySql, MYSQL_HOST, fake)]);
    let mut p = test_profile("orders-my", Some(EnvTag::Dev), MYSQL_HOST);
    p.engine = DbmsKind::MySql;
    p.database = Some("orders".to_string());
    add_profile(vcx, p);
    in_window(vcx, |window, _| window.activate_window());
    connect(vcx, "orders-my");
    let active = |vcx: &VisualTestContext| {
        let tab = with_ws(vcx, |ws, _, _| ws.active_tab())?;
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab))
    };
    wait_until(vcx, "a MySQL console with its SQL context", |vcx| {
        active(vcx).is_some_and(|c| {
            vcx.cx.read(|cx| {
                Consoles::get(cx, c)
                    .is_some_and(|s| s.service.is_some() && (!settled || s.sql.is_some()))
            })
        })
    });
    let id = active(vcx).expect("a console");
    (vcx, id, fakes[0].clone())
}

fn facts(vcx: &VisualTestContext, id: ConsoleId) -> (bool, Option<bool>, Option<bool>) {
    let svc = service_of(vcx, id);
    let c = svc.lint_config(doc_of(vcx, id));
    (c.sql_mode_known, c.only_full_group_by, c.strict_mode)
}

fn probes(fake: &FakeDriver) -> usize {
    fake.executed()
        .iter()
        .filter(|s| s.trim() == "SELECT @@SESSION.sql_mode")
        .count()
}

/// The probe's answer reaches the lint (it fails when `lint_wiring::on_probe` is not called);
/// a re-probe after `SET sql_mode` makes the facts unknown at once, and an answer with no value
/// leaves them unknown (never the previous probe's).
#[gpui::test]
fn sql_mode_facts_never_outlive_their_probe(cx: &mut TestAppContext) {
    let (vcx, id, fake) = mysql_console(cx);
    wait_until(vcx, "the first probe's facts", |vcx| {
        facts(vcx, id) == (true, Some(true), Some(true))
    });
    // A read-write session: Admin.
    let svc = service_of(vcx, id);
    assert!(
        svc.lint_config(doc_of(vcx, id))
            .connection_profile
            .is_some()
    );
    set_text(vcx, id, "SET sql_mode = ''");
    assert!(run(vcx, "editor.run"));
    wait_until(vcx, "the re-probe started", |_| probes(&fake) == 2);
    // Before it answers (1.5 s late): unknown.
    assert_eq!(
        facts(vcx, id),
        (false, None, None),
        "stale facts while re-probing: {:?}",
        fake.executed()
    );
    wait_until(vcx, "the re-probe's answer (no value)", |vcx| {
        vcx.cx
            .read(|cx| Consoles::get(cx, id).is_some_and(|s| s.sql.is_none()))
    });
    vcx.run_until_parked();
    assert_eq!(facts(vcx, id), (false, None, None));
    stop_core_runtime_test(cx);
}

/// ## m5-t40-fr2 (1): a probe answer that arrives after `rebind` (an older probe of the old
/// binding) sets neither the context nor the facts; only the new probe's answer counts.
#[gpui::test]
fn a_late_probe_answer_sets_nothing(cx: &mut TestAppContext) {
    let (vcx, id, fake) = mysql_console_with(
        cx,
        &[
            (
                Some("ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES"),
                Duration::from_millis(1500),
            ),
            (None, Duration::from_millis(1500)),
        ],
        false,
    );
    wait_until(vcx, "the first probe was sent", |_| probes(&fake) == 1);
    vcx.cx.update(|cx| hacivat_app::exec_ui::rebind(id, cx));
    // The session runs one statement at a time: the second probe starts when the first
    // answered.
    wait_until(vcx, "the first probe answered", |_| probes(&fake) == 2);
    settle(vcx, Duration::from_millis(300));
    assert!(
        vcx.cx
            .read(|cx| Consoles::get(cx, id).is_some_and(|s| s.sql.is_none())),
        "the late answer set the context"
    );
    assert_eq!(
        facts(vcx, id),
        (false, None, None),
        "the late answer set the facts"
    );
    stop_core_runtime_test(cx);
}

/// ## m5-t40-fr2 (2): `rebind` drops the old session's facts at once.
#[gpui::test]
fn rebind_resets_the_facts(cx: &mut TestAppContext) {
    let (vcx, id, _fake) = mysql_console(cx);
    wait_until(vcx, "the first probe's facts", |vcx| {
        facts(vcx, id) == (true, Some(true), Some(true))
    });
    let doc = doc_of(vcx, id);
    let after = vcx.cx.update(|cx| {
        hacivat_app::exec_ui::rebind(id, cx);
        let svc = Consoles::get(cx, id)
            .and_then(|s| s.service.clone())
            .expect("a service");
        let c = svc.lint_config(doc);
        (c.sql_mode_known, c.only_full_group_by, c.connection_profile)
    });
    assert_eq!(after, (false, None, None));
    stop_core_runtime_test(cx);
}
