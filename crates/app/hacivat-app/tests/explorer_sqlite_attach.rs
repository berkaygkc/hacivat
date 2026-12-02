// ## m5-t49-attach
//! M5 Task 49 (PF-13; M4 R-W4-2): a SQLite database attached in a console shows in the
//! explorer as a schema of its own, labelled as an attached database, loads its tables, and
//! goes away on `DETACH`, without a reconnect; the SQLite search order the session reports is
//! the overlay's (`OverlayView::search_path`: `temp`, `main`, then attached in attach order).
//! The real app, the real SQLite driver and real files; no fakes.

mod support;

use std::path::Path;
use std::sync::Arc;

use gpui::{TestAppContext, VisualTestContext};
use hacivat_app::connections::explorer::{self, ShownRow};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::explorer::adapter;
use hacivat_app::{Startup, start};
use hacivat_l10n::OsLocale;
use hacivat_meta::SnapshotView;
use hacivat_meta::name::NamePart;
use hacivat_meta::search_path::SearchPath;
use hacivat_proto::{DbmsKind, EnvTag, ProfileId};
use hacivat_session::profile::{Profile, ProfileEndpoint};
use hacivat_settings::{LanguagePref, LocalPaths};
use hacivat_ui::text::TextRegistry;
use sql_catalog::overlay::probe_relation;
use sql_catalog::{CatalogView, Lookup, OverlayView};
use support::*;

// ---- helpers ----------------------------------------------------------------------------------

/// A connections shell over the real drivers (the support shells script `FakeDriver`s).
fn real_shell(cx: &mut TestAppContext) -> &'static mut VisualTestContext {
    let root = temp_root();
    let paths = LocalPaths::under(&root);
    paths.ensure_dirs().expect("test dirs");
    let boot = hacivat_app::connections::ConnectionsBoot::for_tests(
        &paths,
        hacivat_session::default_drivers(),
    );
    let mut outcome = hacivat_settings::load(&paths.settings_toml());
    outcome.settings.ui.language = LanguagePref::Tag("en".to_string());
    let mut startup = Startup::new(paths, outcome, OsLocale::default());
    startup.connections = Some(boot);
    let window = cx.update(|cx| {
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        });
        start(cx, startup, None).expect("open the workspace").into()
    });
    cx.executor().allow_parking();
    cx.read(stop_core_runtime_at_test_end);
    let vcx = VisualTestContext::from_window(window, cx).into_mut();
    vcx.run_until_parked();
    vcx
}

fn strip(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

fn rows_of(vcx: &VisualTestContext) -> Vec<ShownRow> {
    vcx.run_until_parked();
    vcx.cx.read(explorer::shown_rows)
}

fn find_row(vcx: &VisualTestContext, label: &str) -> Option<ShownRow> {
    rows_of(vcx)
        .into_iter()
        .find(|r| strip(&r.data.label) == label && r.status.is_none())
}

fn shows(vcx: &VisualTestContext, label: &str) -> bool {
    find_row(vcx, label).is_some()
}

fn expand(vcx: &VisualTestContext, label: &str) {
    let key = find_row(vcx, label)
        .unwrap_or_else(|| panic!("`{label}` is shown"))
        .key;
    vcx.cx.update(|cx| {
        let tree = explorer::tree(cx).expect("the tree");
        tree.update(cx, |t, cx| t.set_expanded(key, true, cx));
    });
    vcx.run_until_parked();
}

/// Expands every row that has children (the kind groups under a loaded schema).
fn expand_all(vcx: &VisualTestContext) {
    let keys: Vec<_> = rows_of(vcx)
        .into_iter()
        .filter(|r| r.status.is_none())
        .map(|r| r.key)
        .collect();
    vcx.cx.update(|cx| {
        let tree = explorer::tree(cx).expect("the tree");
        tree.update(cx, |t, cx| {
            for k in keys {
                t.set_expanded(k, true, cx);
            }
        });
    });
    vcx.run_until_parked();
}

/// The labels of the profile's schema rows, top down.
fn schema_labels(vcx: &VisualTestContext) -> Vec<String> {
    rows_of(vcx)
        .into_iter()
        .filter(|r| r.depth == 1 && r.status.is_none())
        .map(|r| strip(&r.data.label))
        .collect()
}

fn lite_profile(file: &Path) -> Profile {
    let mut p = test_profile("lite", Some(EnvTag::Local), "127.0.0.1");
    p.engine = DbmsKind::Sqlite;
    p.user = None;
    p.endpoint = ProfileEndpoint::File {
        path: file.to_path_buf(),
        create_if_missing: true,
    };
    p
}

/// SQLite takes a file name in `ATTACH` as a string literal.
fn attach_sql(file: &Path, name: &str) -> String {
    let text = file.display().to_string().replace('\'', "''");
    format!("ATTACH '{text}' AS {name}")
}

/// Opens a console on `id` over `sql` and runs it through the normal Run path.
fn open_and_run(vcx: &VisualTestContext, id: ProfileId, sql: &str) -> ConsoleId {
    let before: Vec<ConsoleId> = vcx.cx.read(Consoles::ids);
    in_window(vcx, |window, cx| {
        hacivat_app::console::open_with_text(id, None, sql, true, window, cx)
            .expect("a console opens");
    });
    wait_until(vcx, "the console", |vcx| {
        vcx.cx.read(|cx| {
            Consoles::ids(cx).into_iter().any(|c| {
                !before.contains(&c) && Consoles::get(cx, c).is_some_and(|s| s.editor.is_some())
            })
        })
    });
    vcx.cx.read(|cx| {
        Consoles::ids(cx)
            .into_iter()
            .find(|c| !before.contains(c))
            .expect("the new console")
    })
}

/// Runs `sql` in `console` (its editor's whole text), once its last run ended.
fn run_in(vcx: &VisualTestContext, console: ConsoleId, sql: &str) {
    wait_until(vcx, "the last run ended", |vcx| {
        vcx.cx
            .read(|cx| !hacivat_app::exec_ui::orchestrator::run_busy(console, cx))
    });
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, console)
            .and_then(|s| s.editor.clone())
            .expect("the console's editor")
    });
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| {
            e.set_text(sql, cx);
            e.run_command("editor.run", window, cx);
        });
    });
}

/// The schemas the console's session reports (`PRAGMA database_list`, attach order).
fn session_path(vcx: &VisualTestContext, console: ConsoleId) -> Vec<String> {
    vcx.cx.read(|cx| {
        Consoles::get(cx, console)
            .and_then(|s| s.session.as_ref())
            .and_then(|s| s.state().borrow().schema.clone())
            .map(|s| s.search_path)
            .unwrap_or_default()
    })
}

fn ident(s: &str) -> NamePart {
    NamePart {
        text: Arc::from(s),
        quoted: false,
    }
}

// ---- the tests ---------------------------------------------------------------------------------

/// `ATTACH` in a console: the attached database is listed after `main` and `temp`, labelled
/// and explained as an attached database, its tables load when it is opened, and `DETACH`
/// removes it, all on the same connection (no reconnect).
#[gpui::test]
fn an_attached_database_appears_loads_and_goes_with_detach(cx: &mut TestAppContext) {
    let vcx = real_shell(cx);
    let dir = temp_root();
    let id = add_profile(vcx, lite_profile(&dir.join("main.db")));
    vcx.cx.update(|cx| {
        let tree = explorer::tree(cx).expect("the tree");
        tree.update(cx, |t, cx| {
            t.set_expanded(adapter::profile_key(id), true, cx)
        });
    });
    connect(vcx, "lite");
    wait_until(vcx, "main in the explorer", |vcx| shows(vcx, "main"));
    assert!(!shows(vcx, "arsiv"));

    let file = dir.join("arşiv.db");
    let console = open_and_run(vcx, id, &attach_sql(&file, "arsiv"));
    wait_until(vcx, "arsiv in the explorer", |vcx| shows(vcx, "arsiv"));
    assert_eq!(schema_labels(vcx), ["main", "temp", "arsiv"]);
    let row = find_row(vcx, "arsiv").expect("the attached row");
    assert_eq!(
        row.data.tooltip.as_deref().map(strip).as_deref(),
        Some(
            "arsiv is a database file attached to this connection. It stays here until it is \
             detached or the connection closes."
        )
    );
    let words = row.data.a11y_description.as_deref().map(strip);
    assert!(
        words
            .as_deref()
            .is_some_and(|w| w.starts_with("attached database")),
        "{words:?}"
    );
    // `main` and `temp` keep the plain schema label and no such tooltip.
    let main = find_row(vcx, "main").expect("main");
    assert!(
        main.data
            .a11y_description
            .as_deref()
            .is_some_and(|w| strip(w).starts_with("schema")),
        "{:?}",
        main.data.a11y_description
    );
    assert_ne!(main.data.tooltip, row.data.tooltip);

    run_in(
        vcx,
        console,
        "CREATE TABLE arsiv.orders (id INTEGER PRIMARY KEY)",
    );
    // Opened, it says it loads when opened (never "Not loaded"), and the user's opening (the
    // tree's `Expand` event) reads it.
    expand(vcx, "arsiv");
    let status: Vec<String> = rows_of(vcx)
        .into_iter()
        .filter_map(|r| r.status.map(|s| strip(&s)))
        .collect();
    assert_eq!(status, ["Loads when you open it"]);
    let key = find_row(vcx, "arsiv").expect("the attached row").key;
    vcx.cx
        .update(|cx| hacivat_app::explorer::live::on_expand(key, cx));
    wait_until(vcx, "the attached table in the explorer", |vcx| {
        expand_all(vcx);
        shows(vcx, "orders")
    });

    // The session's order, through the overlay: `temp`, `main`, then the attached schema; the
    // overlay finds the attached table in its own schema.
    wait_until(vcx, "the session's schemas", |vcx| {
        session_path(vcx, console).iter().any(|s| s == "arsiv")
    });
    let names: Vec<hacivat_meta::Name> = session_path(vcx, console)
        .iter()
        .map(|s| hacivat_meta::Name::from(s.as_str()))
        .collect();
    let snap = vcx
        .cx
        .read(|cx| adapter::catalog_of(id, cx))
        .expect("the catalog");
    let base: Arc<dyn CatalogView> =
        Arc::new(SnapshotView::new(snap).with_search_path(SearchPath::for_sqlite(&names)));
    let overlay = OverlayView::new(base, Vec::new());
    let Lookup::Found(path) = CatalogView::search_path(&overlay) else {
        panic!("a known search path");
    };
    let order: Vec<&str> = path.iter().map(|e| e.schema.as_str()).collect();
    assert_eq!(order, ["temp", "main", "arsiv"]);
    assert!(
        path.iter().all(|e| !e.relations_only),
        "SQLite has no PG temp rule"
    );
    assert!(matches!(
        probe_relation(&overlay, &ident("arsiv"), &ident("orders")),
        Lookup::Found(_)
    ));

    run_in(vcx, console, "DETACH arsiv");
    wait_until(vcx, "arsiv gone from the explorer", |vcx| {
        !shows(vcx, "arsiv")
    });
    assert_eq!(schema_labels(vcx), ["main", "temp"]);
    wait_until(vcx, "the session's schemas", |vcx| {
        !session_path(vcx, console).iter().any(|s| s == "arsiv")
    });
}
