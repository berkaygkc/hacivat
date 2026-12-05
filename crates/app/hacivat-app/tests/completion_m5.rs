// ## m5-t38-completion
//! M5 Task 38: completion end to end with the SQL language service (UI-EDIT-16 with the real
//! service; ADR 0010 `## m5-t38`). Every test types (or invokes) in a real console editor whose
//! `SqlLanguageService` reads on the app's analysis host, waits for the popup and accepts
//! through the real dispatcher.
//!
//! The analysis host and its parse pool are real threads; the service polls their outcome on
//! the GPUI clock (`READ_POLL`, 2 ms). [`pump_until`] therefore moves the clock 1 ms per 2 ms
//! of real time, so the service's 2 s timeout is never reached by the clock alone.

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_meta::name::{DialectId as MetaDialect, IdentCtx, Name};
use hacivat_meta::search_path::SearchPath;
use hacivat_meta::snapshot::{Catalog, ServerFacts};
use hacivat_meta::system::SystemCatalogs;
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_sql_editor::{
    CatalogSource, ConnectionBinding, SqlLanguageService, UsageEntry, UsageScore, UsageSink,
};
use hacivat_ui_editor::{
    CompletionNotice, DocContext, DocId, EditorConfig, EditorView, ItemKind, PopupView, Tier,
    TierLimits,
};
use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use support::*;

/// The corpus' seed catalog (FX-SEED-PG, `sql-testkit/corpus/catalog/seed.json`).
const SEED: &str = include_str!("../../../sql/sql-testkit/corpus/catalog/seed.json");

/// A catalog whose `big_table` the server estimates at 12,345 rows.
const BIG: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "big_table", "row_estimate": 12345,
      "columns": [ { "name": "id", "type": "bigint", "pk": true } ] } ] } ] }"#;

fn pg16() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)))
}

/// Fluent's bidi isolation marks removed.
fn plain(s: &str) -> String {
    s.replace(['\u{2068}', '\u{2069}'], "")
}

/// A test console (the real editor and service) over the shell `vcx`.
struct Rig {
    vcx: &'static mut VisualTestContext,
    console: ConsoleId,
    editor: Entity<EditorView>,
    service: Rc<SqlLanguageService>,
    doc: DocId,
    _fake: Arc<hacivat_driver::fake::FakeDriver>,
}

impl Rig {
    /// A console on a `lang` shell, under PostgreSQL 16, bound to `catalog` (a fixed view),
    /// its editor focused.
    fn new(cx: &mut TestAppContext, lang: &str, catalog: Option<&str>) -> Rig {
        let vcx = shell_with_connections(cx, lang);
        in_window(vcx, |window, _| window.activate_window());
        let p = test_profile("orders-dev", None, "10.0.0.5");
        let profile = add_profile(vcx, p.clone());
        let (session, fake) = test_session(vcx, p);
        let console = register_test_console(vcx, profile, session);
        let (editor, service) = vcx.cx.read(|cx| {
            let s = Consoles::get(cx, console).expect("the console");
            (
                s.editor.clone().expect("an editor"),
                s.service.clone().expect("its service"),
            )
        });
        let doc = vcx.cx.read(|cx| editor.read(cx).doc());
        let rig = Rig {
            vcx,
            console,
            editor,
            service,
            doc,
            _fake: fake,
        };
        rig.context(pg16());
        if let Some(json) = catalog {
            let view = MemCatalog::from_json(json).expect("a catalog");
            rig.bind(CatalogSource::Fixed(Arc::new(view)));
        }
        rig.focus();
        rig
    }

    fn context(&self, ctx: DialectCtx) {
        let (service, doc) = (self.service.clone(), self.doc);
        in_window(self.vcx, |_, cx| {
            service.set_sql_context(doc, ctx, ClientFlavor::None, cx);
        });
        self.vcx.run_until_parked();
    }

    fn bind(&self, source: CatalogSource) {
        let (service, doc) = (self.service.clone(), self.doc);
        in_window(self.vcx, |_, cx| {
            service.set_connection(
                doc,
                Some(ConnectionBinding {
                    profile: Arc::from("orders-dev"),
                    source,
                    session: None,
                }),
                cx,
            );
        });
        self.vcx.run_until_parked();
    }

    fn focus(&self) {
        let editor = self.editor.clone();
        in_window(self.vcx, |window, cx| {
            let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
            window.focus(&handle, cx);
        });
        self.vcx.run_until_parked();
    }

    /// The text is `marked` without its `┃`, the caret at the `┃`.
    fn set(&self, marked: &str) {
        let at = marked.find('┃').expect("a caret");
        let text = marked.replacen('┃', "", 1);
        let editor = self.editor.clone();
        in_window(self.vcx, |_, cx| {
            editor.update(cx, |v, cx| {
                v.set_text(&text, cx);
                v.select_range(at..at, cx);
            });
        });
        self.vcx.run_until_parked();
    }

    fn text(&self) -> String {
        self.vcx
            .cx
            .read(|cx| self.editor.read(cx).snapshot().buffer.to_string())
    }

    fn caret(&self) -> usize {
        self.vcx
            .cx
            .read(|cx| self.editor.read(cx).snapshot().selection.main().head)
    }

    fn popup(&self) -> Option<PopupView> {
        self.vcx
            .cx
            .read(|cx| self.editor.read(cx).completion_popup())
    }

    fn invoke(&self) {
        let editor = self.editor.clone();
        in_window(self.vcx, |window, cx| {
            editor.update(cx, |v, cx| {
                assert!(v.run_command("editor.complete", window, cx), "invoked");
            });
        });
    }

    /// Lets the 75 ms accept guard pass over a drawn popup (R-M5-61).
    fn look(&mut self) {
        settle_frames(self.vcx, 8);
        self.vcx.executor().advance_clock(Duration::from_millis(80));
        settle_frames(self.vcx, 8);
    }

    /// The text `marked` with its caret, as the corpus writes the expected insertion.
    fn assert_text(&self, marked: &str) {
        let at = marked.find('┃').expect("a caret");
        assert_eq!(self.text(), marked.replacen('┃', "", 1));
        assert_eq!(self.caret(), at, "the caret of {marked:?}");
    }
}

/// Runs the GPUI tasks and moves the clock by 1 ms per round (2 ms of real time), until `done`
/// holds; panics naming `what` after 15 s of real time.
#[track_caller]
fn pump_until(vcx: &VisualTestContext, what: &str, mut done: impl FnMut() -> bool) {
    vcx.executor().allow_parking();
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        vcx.run_until_parked();
        if done() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        vcx.executor().advance_clock(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Waits until the popup lists `label`.
#[track_caller]
fn popup_lists(rig: &Rig, label: &str) -> PopupView {
    pump_until(rig.vcx, &format!("a popup listing {label}"), || {
        rig.popup()
            .is_some_and(|p| p.rows.iter().any(|r| r.label.as_ref() == label))
    });
    rig.popup().expect("open")
}

/// COMPL-04, COMPL-25, COMPL-27 and JOIN-01 (the corpus' inputs, settings defaults and
/// expected insertions): typed in a real console, completed by the analysis host over the seed
/// catalog, accepted with Enter (↓ first where the row preselects nothing).
#[gpui::test]
fn corpus_compl_rows_through_the_real_popup(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "en", Some(SEED));
    // (typed before, the key typed, the top label, preselected, the expected text)
    let rows = [
        (
            "COMPL-04",
            "SELECT * FROM cu┃",
            "s",
            "customers",
            true,
            "SELECT * FROM customers c┃",
        ),
        (
            "COMPL-25",
            "SELECT * FROM mixe┃",
            "d",
            "MixedCase",
            true,
            "SELECT * FROM \"MixedCase\" mc┃",
        ),
        (
            "COMPL-27",
            "SELECT row_nu┃",
            "m",
            "row_number",
            true,
            "SELECT row_number() OVER (┃)",
        ),
        (
            "JOIN-01",
            "SELECT * FROM orders o JOIN┃",
            " ",
            "customers c ON o.customer_id = c.id",
            false,
            "SELECT * FROM orders o JOIN customers c ON o.customer_id = c.id┃",
        ),
    ];
    for (id, before, key, top, preselect, expected) in rows {
        rig.set(before);
        rig.vcx.simulate_input(key);
        rig.vcx.executor().advance_clock(Duration::from_millis(100));
        let popup = popup_lists(&rig, top);
        assert_eq!(popup.rows[0].label.as_ref(), top, "{id}: {:?}", popup.rows);
        assert_eq!(popup.selected.is_some(), preselect, "{id}: {popup:?}");
        rig.look();
        if !preselect {
            press_key(rig.vcx, "down");
            rig.look();
        }
        press_key(rig.vcx, "enter");
        rig.vcx.run_until_parked();
        rig.assert_text(expected);
        // A trailing `.`-less insertion closes the popup.
        if !expected.ends_with(".┃") {
            assert!(rig.popup().is_none(), "{id}: closed after the accept");
        }
    }
    stop_core_runtime_test(cx);
}

/// D-071: a space after `FROM` opens the list 100 ms later (not before), with relations.
#[gpui::test]
fn space_after_from_opens_after_100ms(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, "en", Some(SEED));
    rig.set("SELECT * FROM┃");
    rig.vcx.simulate_input(" ");
    rig.vcx.executor().advance_clock(Duration::from_millis(99));
    // Give the host time: nothing was asked yet, so nothing can arrive.
    for _ in 0..20 {
        rig.vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(rig.popup().is_none(), "nothing before 100 ms");
    rig.vcx.executor().advance_clock(Duration::from_millis(1));
    let popup = popup_lists(&rig, "customers");
    assert!(popup.rows.iter().any(|r| r.label.as_ref() == "orders"));
    // An auto-open after FROM selects nothing: Enter stays a newline (## m5-t07-fr1 I-4).
    assert_eq!(popup.selected, None);
    stop_core_runtime_test(cx);
}

/// A production console (a real console host, connected): the popup opens under the caret and
/// the capsule, the hairline's decor and the status bar's environment cell stay drawn and
/// whole; the popup never reaches the status bar.
#[gpui::test]
fn production_console_completion_never_hides_trust_signals(cx: &mut TestAppContext) {
    let (vcx, console, editor) = production_console(cx, false);
    // Many lines, the caret on the last: the popup flips or is capped, never over the bar.
    let text = format!("{}SEL", "SELECT 1;\n".repeat(60));
    let end = text.len();
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            v.set_text(&text, cx);
            v.select_range(end..end, cx);
        });
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&handle, cx);
        editor.update(cx, |v, cx| {
            assert!(v.run_command("editor.complete", window, cx));
        });
    });
    pump_until(vcx, "the keyword popup", || {
        vcx.cx.read(|cx| {
            editor
                .read(cx)
                .completion_popup()
                .is_some_and(|p| p.rows.iter().any(|r| r.label.as_ref() == "SELECT"))
        })
    });
    settle_frames(vcx, 8);
    let popup = vcx
        .debug_bounds("completion-popup")
        .expect("the popup is drawn");
    let frame = full_frame(vcx);
    let capsule: Vec<_> = frame
        .iter()
        .filter(|t| t.visible && t.path.contains("hacivat-ui/src/capsule.rs"))
        .collect();
    assert!(!capsule.is_empty(), "the capsule draws its words");
    assert!(
        capsule.iter().all(|t| !t.truncated && !t.clipped),
        "{capsule:?}"
    );
    let env: Vec<_> = frame
        .iter()
        .filter(|t| t.path.ends_with("#status-env-label"))
        .collect();
    assert!(
        env.iter()
            .any(|t| t.visible && !t.truncated && !t.clipped && t.painted_px > 0.0),
        "the environment cell: {env:?}"
    );
    let status_top = in_window(vcx, |window, cx| {
        let bar = hacivat_ui_core::theme::Theme::get(cx)
            .tokens
            .spacing
            .statusbar_height;
        window.viewport_size().height - gpui::px(bar)
    });
    assert!(
        popup.bottom() <= status_top,
        "the popup ({popup:?}) stays above the status bar ({status_top:?})"
    );
    let decor = vcx.cx.read(|cx| {
        let tab = Consoles::get(cx, console).expect("the console").tab;
        hacivat_app::console::decor::tab_decor(tab, cx)
    });
    assert!(decor.hairline, "the production hairline");
    stop_core_runtime_test(cx);
}

/// R-M5-42 (T38's plan test inverted): in the editor's reduced tier completion still reads the
/// statement at the caret, so names are offered, not keywords only.
#[gpui::test]
fn reduced_mode_offers_names_not_keywords_only(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, "en", Some(SEED));
    let editor = rig.editor.clone();
    in_window(rig.vcx, |_, cx| {
        editor.update(cx, |v, cx| {
            let cfg = EditorConfig {
                tiers: TierLimits {
                    full_max_bytes: 1024,
                    ..TierLimits::default()
                },
                ..EditorConfig::default()
            };
            v.set_config(cfg, cx);
        });
    });
    let filler = "SELECT 1;\n".repeat(200);
    rig.set(&format!("{filler}SELECT * FROM cus┃"));
    let tier = rig.vcx.cx.read(|cx| editor.read(cx).status().tier);
    assert_eq!(tier, Tier::Reduced, "the document is in the reduced tier");
    in_window(rig.vcx, |_, cx| {
        editor.update(cx, |v, cx| {
            v.set_doc_context(
                DocContext {
                    connected: true,
                    tier: Tier::Reduced,
                },
                cx,
            );
        });
    });
    rig.invoke();
    let popup = popup_lists(&rig, "customers");
    assert!(
        popup.rows.iter().any(|r| r.kind == ItemKind::Record),
        "names, not keywords only: {:?}",
        popup.rows
    );
    stop_core_runtime_test(cx);
}

/// CL-17: a read-only production connection's console is an editable editor, so it completes
/// (`EditorConfig.read_only` is the editor's, never the connection's).
#[gpui::test]
fn completion_works_on_a_read_only_production_console(cx: &mut TestAppContext) {
    let (vcx, _console, editor) = production_console(cx, true);
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            v.set_text("SELECT * FR", cx);
            v.select_range(11..11, cx);
        });
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&handle, cx);
    });
    vcx.simulate_input("O");
    vcx.executor().advance_clock(Duration::from_millis(100));
    pump_until(vcx, "the FROM keyword", || {
        vcx.cx.read(|cx| {
            editor
                .read(cx)
                .completion_popup()
                .is_some_and(|p| p.rows.iter().any(|r| r.label.as_ref() == "FROM"))
        })
    });
    settle_frames(vcx, 8);
    vcx.executor().advance_clock(Duration::from_millis(80));
    settle_frames(vcx, 8);
    let selected = vcx.cx.read(|cx| {
        editor
            .read(cx)
            .completion_popup()
            .and_then(|p| p.selected.map(|i| p.rows[i].label.to_string()))
    });
    assert_eq!(
        selected.as_deref(),
        Some("FROM"),
        "a Prefix match preselects"
    );
    press_key(vcx, "enter");
    vcx.run_until_parked();
    let text = vcx
        .cx
        .read(|cx| editor.read(cx).snapshot().buffer.to_string());
    assert_eq!(text, "SELECT * FROM");
    stop_core_runtime_test(cx);
}

/// M4's offline exit through real completion (E3): for every PostgreSQL, MySQL and MariaDB
/// version with a bundled snapshot and no connection, a built-in function and a system view
/// complete. The catalog is what the hub makes for such a profile: an empty live catalog of
/// that server, layered with the bundled snapshot (`Catalog::with_system`).
#[gpui::test]
fn builtins_complete_offline_per_version(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, "en", None);
    let set = Arc::new(SystemCatalogs::from_embedded());
    let lines = set.lines();
    assert!(lines.len() >= 10, "every shipped line: {lines:?}");
    for (dbms, line) in lines {
        let snap = set.for_server(dbms, &line).expect("the line's snapshot");
        let (ident, ctx, path) = match dbms {
            DbmsKind::Postgres => {
                let major: u16 = line.parse().expect("a major");
                (
                    IdentCtx {
                        encoding: Some(Arc::from("UTF8")),
                        ..IdentCtx::new(MetaDialect::Postgres)
                    },
                    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(major, 0, 0))),
                    SearchPath::for_pg(&Name::from("app"), &[Name::from("public")], None, None),
                )
            }
            DbmsKind::MySql | DbmsKind::MariaDb => {
                let (major, minor) = line.split_once('.').expect("major.minor");
                let v = ServerVersion::new(
                    major.parse().expect("a major"),
                    minor.parse().expect("a minor"),
                    0,
                );
                let (meta, d) = if dbms == DbmsKind::MySql {
                    (MetaDialect::MySql, DialectId::MySql)
                } else {
                    (MetaDialect::MariaDb, DialectId::MariaDb)
                };
                (
                    IdentCtx::new(meta),
                    DialectCtx::new(d, Some(v)),
                    // No database chosen: the built-ins still complete (ADR 0010 `## m5-t38`).
                    SearchPath::for_mysql(None),
                )
            }
            other => panic!("no snapshot is shipped for {other:?}"),
        };
        let mut facts = ServerFacts::new(dbms, ident);
        facts.version = Name::from(&*snap.server_version);
        // PostgreSQL: the initdb-only fact an offline cache keeps from its last connect (ruling
        // R-W5-6), without which `pg_catalog`'s list is never complete.
        if dbms == DbmsKind::Postgres {
            facts.system_schema_extras = Some(false);
        }
        let catalog = Arc::new(Catalog::with_system(Arc::new(facts), set.clone()));
        rig.context(ctx);
        rig.bind(CatalogSource::Live {
            catalog,
            hooks: None,
            search_path: Some(path),
        });
        let (view_text, view, fn_text, function) = if dbms == DbmsKind::Postgres {
            (
                "SELECT * FROM pg_stat_activ┃",
                "pg_stat_activity",
                "SELECT pg_backend_pi┃",
                "pg_backend_pid",
            )
        } else {
            // MySQL/MariaDB: a system schema's list is never complete (plugins add tables, the
            // M4 rulings), so the system view is proven by its columns, which the snapshot of
            // the exact release holds.
            (
                "SELECT SCHEMA_NA┃ FROM information_schema.SCHEMATA",
                "SCHEMA_NAME",
                "SELECT concat_w┃",
                "concat_ws",
            )
        };
        for (text, want) in [(view_text, view), (fn_text, function)] {
            rig.set(text);
            rig.invoke();
            pump_until(rig.vcx, &format!("{dbms:?} {line}: {want}"), || {
                rig.popup().is_some_and(|p| {
                    p.rows
                        .iter()
                        .any(|r| r.label.as_ref().eq_ignore_ascii_case(want))
                })
            });
            let dismiss = rig.editor.clone();
            in_window(rig.vcx, |window, cx| {
                dismiss.update(cx, |v, cx| {
                    v.run_command("editor.complete_dismiss", window, cx);
                });
            });
        }
    }
    stop_core_runtime_test(cx);
}

/// L15(d): the row estimate in a relation's detail is a number of the region's format, in the
/// UI language's words ("~12.345 satır" in a tr-TR region).
#[gpui::test]
fn detail_numbers_follow_the_region_locale(cx: &mut TestAppContext) {
    let rig = Rig::new(cx, "tr", Some(BIG));
    rig.vcx.cx.update(|cx| {
        let settings = hacivat_app::shell::update_settings(cx, |s| {
            s.ui.regional_format = hacivat_settings::LanguagePref::Tag("tr-TR".to_string());
        });
        hacivat_app::l10n_global::switch_locale(cx, &settings).detach();
    });
    wait_until(rig.vcx, "the tr-TR region", |vcx| {
        plain(
            &vcx.cx
                .read(|cx| hacivat_app::console::view::size_text(cx, 148 << 20)),
        ) == "148,0 MB"
    });
    rig.set("SELECT * FROM big┃");
    rig.invoke();
    let popup = popup_lists(&rig, "big_table");
    let detail = popup
        .rows
        .iter()
        .find(|r| r.label.as_ref() == "big_table")
        .and_then(|r| r.detail.clone())
        .map(|d| plain(&d))
        .expect("a detail");
    assert_eq!(detail, "tablo · public · ~12.345 satır");
    stop_core_runtime_test(cx);
}

// ---- beyond the plan's list -------------------------------------------------------------------

/// UI-EDIT-16 step 4: an explicit invoke where nothing matches says "No suggestions" for
/// 1.5 s, then closes; an automatic request with nothing to show stays closed.
#[gpui::test]
fn an_empty_explicit_answer_says_so_and_closes(cx: &mut TestAppContext) {
    // `BIG`'s search path is `public` alone (the seed's `pg_catalog` is not loaded, so a
    // position that lists it waits for it: "Loading suggestions…").
    let rig = Rig::new(cx, "en", Some(BIG));
    rig.set("SELECT * FROM zzzzq┃");
    rig.invoke();
    pump_until(rig.vcx, "the empty notice", || {
        rig.popup()
            .is_some_and(|p| p.notice == Some(CompletionNotice::Empty))
    });
    let popup = rig.popup().expect("open");
    assert!(popup.rows.is_empty());
    assert_eq!(plain(&popup.announcement), "No suggestions");
    rig.vcx
        .executor()
        .advance_clock(Duration::from_millis(1600));
    rig.vcx.run_until_parked();
    assert!(rig.popup().is_none(), "closed after 1.5 s");
    stop_core_runtime_test(cx);
}

/// A sink that keeps what it is told.
#[derive(Default)]
struct Recorder(RefCell<Vec<UsageEntry>>);

impl UsageSink for Recorder {
    fn record(&self, entry: UsageEntry) {
        self.0.borrow_mut().push(entry);
    }
    fn top(&self, _: &str, _: usize) -> Vec<UsageScore> {
        Vec::new()
    }
    fn clear(&self, _: Option<&str>) {}
}

/// R-M5-15: an accepted name is counted under the console's profile (its kind and its exact
/// name); a JOIN clause is text, never counted.
#[gpui::test]
fn an_accepted_name_is_counted_and_a_join_clause_is_not(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx, "en", Some(SEED));
    let rec = Rc::new(Recorder::default());
    let (service, doc) = (rig.service.clone(), rig.doc);
    service.set_usage_sink(rec.clone());
    service.set_usage_recording(doc, true);
    rig.set("SELECT * FROM cu┃");
    rig.vcx.simulate_input("s");
    rig.vcx.executor().advance_clock(Duration::from_millis(100));
    popup_lists(&rig, "customers");
    rig.look();
    press_key(rig.vcx, "enter");
    rig.vcx.run_until_parked();
    assert_eq!(
        *rec.0.borrow(),
        vec![UsageEntry {
            profile: Arc::from("orders-dev"),
            kind: ItemKind::Record,
            name: Arc::from("customers"),
        }]
    );
    rig.set("SELECT * FROM orders o JOIN┃");
    rig.vcx.simulate_input(" ");
    rig.vcx.executor().advance_clock(Duration::from_millis(100));
    popup_lists(&rig, "customers c ON o.customer_id = c.id");
    rig.look();
    press_key(rig.vcx, "down");
    rig.look();
    press_key(rig.vcx, "enter");
    rig.vcx.run_until_parked();
    assert!(rig.text().contains("JOIN customers c ON"));
    assert_eq!(rec.0.borrow().len(), 1, "the JOIN clause is not counted");
    let _ = rig.console;
    stop_core_runtime_test(cx);
}

// ---- the real console host -------------------------------------------------------------------

/// A connected production console made by the console host (Task 32's `open_editor`, so the
/// language binding of `console::language` is attached), read-only when `read_only`.
fn production_console(
    cx: &mut TestAppContext,
    read_only: bool,
) -> (
    &'static mut VisualTestContext,
    ConsoleId,
    Entity<EditorView>,
) {
    let vcx = shell_with_fake(
        cx,
        "en",
        hacivat_driver::fake::FakeDriver::new(DbmsKind::Postgres),
    );
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
    let p = hacivat_session::profile::Profile {
        engine: DbmsKind::Postgres,
        read_only,
        ..test_profile("orders-prod", Some(EnvTag::Production), "127.0.0.1")
    };
    add_profile(vcx, p);
    connect(vcx, "orders-prod");
    let console = |vcx: &VisualTestContext| {
        let tab = with_ws(vcx, |ws, _, _| ws.active_tab())?;
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab))
    };
    wait_until(vcx, "the console connected", |vcx| {
        console(vcx).is_some_and(|c| vcx.cx.read(|cx| hacivat_app::exec_ui::connected(c, cx)))
    });
    let id = console(vcx).expect("the console");
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console's editor")
    });
    let editable = vcx.cx.read(|cx| !editor.read(cx).config().read_only);
    assert!(editable, "an editable editor, whatever the connection");
    (vcx, id, editor)
}

/// The `## m5-t36` carry: a console the console host opens is bound to its profile's catalog
/// once the explorer holds it open (the hub's `Catalog`, the engine's load hooks), and
/// completes its names; a publish the explorer applied keeps the binding (no rebind).
#[gpui::test]
fn a_console_binds_its_profiles_open_catalog(cx: &mut TestAppContext) {
    use hacivat_app::explorer::{adapter, live as hlive};
    use hacivat_introspect::testing::fake::FakeIntrospector;
    use support::live::*;

    let intro = FakeIntrospector::new(DbmsKind::Postgres);
    intro.put_ns(
        hacivat_meta::NsKey::schema(["app", "public"]),
        fake_tables(&["orders", "order_items"]),
    );
    let vcx = shell_with_fake_prepared(
        cx,
        "en",
        answers_probe(hacivat_driver::fake::FakeDriver::new(DbmsKind::Postgres)),
        |_| {},
    );
    in_window(vcx, |window, _| window.activate_window());
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .runtime()
    });
    let src = Arc::new(FakeSource::new(rt, intro, temp_dir(vcx).join("fake-cache")));
    let as_source: Arc<dyn hlive::CatalogSource> = src.clone();
    vcx.cx.update(|cx| hlive::set_source(as_source, cx));
    let mut p = test_profile("app-dev", Some(EnvTag::Dev), "127.0.0.1");
    p.database = Some("app".to_string());
    let id = add_profile(vcx, p);
    vcx.cx.update(|cx| {
        let tree = hacivat_app::connections::explorer::tree(cx).expect("the tree");
        tree.update(cx, |t, cx| {
            t.set_expanded(adapter::profile_key(id), true, cx)
        });
    });
    connect(vcx, "app-dev");
    let console = |vcx: &VisualTestContext| {
        let tab = with_ws(vcx, |ws, _, _| ws.active_tab())?;
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab))
    };
    wait_until(vcx, "the console and the open catalog", |vcx| {
        console(vcx).is_some() && vcx.cx.read(|cx| hlive::profile_catalog(id, cx).is_some())
    });
    let c = console(vcx).expect("the console");
    wait_until(vcx, "the console bound to the profile's catalog", |vcx| {
        vcx.cx.read(|cx| {
            let open = hlive::profile_catalog(id, cx)
                .map(|(catalog, _)| hacivat_app::console::language::catalog_identity(&catalog));
            open.is_some() && hacivat_app::console::language::bound_catalog(c, cx) == open
        })
    });
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, c)
            .and_then(|s| s.editor.clone())
            .expect("an editor")
    });
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            v.set_text("SELECT * FROM public.ord", cx);
            v.select_range(24..24, cx);
        });
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&handle, cx);
        editor.update(cx, |v, cx| {
            assert!(v.run_command("editor.complete", window, cx));
        });
    });
    pump_until(vcx, "orders from the profile's catalog", || {
        vcx.cx.read(|cx| {
            editor
                .read(cx)
                .completion_popup()
                .is_some_and(|p| p.rows.iter().any(|r| r.label.as_ref() == "orders"))
        })
    });
    stop_core_runtime_test(cx);
}

// ## m5-t38b-catalog-on-connect
/// Ruling R-M5-102 (ADR 0007 D-1 withdrawn): a connect loads the profile's catalog with its
/// explorer root never expanded. The console completes a table name from it, and its status
/// catalog cell leaves "Loading catalog…".
#[gpui::test]
fn a_connect_loads_the_catalog_with_the_root_never_expanded(cx: &mut TestAppContext) {
    use hacivat_app::explorer::{adapter, live as hlive};
    use hacivat_introspect::testing::fake::FakeIntrospector;
    use hacivat_ui_editor::{CatalogFreshness, LanguageService as _};
    use support::live::*;

    let intro = FakeIntrospector::new(DbmsKind::Postgres);
    intro.put_ns(
        hacivat_meta::NsKey::schema(["app", "public"]),
        fake_tables(&["orders", "order_items"]),
    );
    // The schema list is held: "Loading catalog…" shows while the read runs.
    let gate = intro.gate(|c| {
        matches!(
            c,
            hacivat_introspect::testing::fake::FakeCall::ListNamespaces
        )
    });
    let vcx = shell_with_fake_prepared(
        cx,
        "en",
        answers_probe(hacivat_driver::fake::FakeDriver::new(DbmsKind::Postgres)),
        |_| {},
    );
    in_window(vcx, |window, _| window.activate_window());
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .runtime()
    });
    let src = Arc::new(FakeSource::new(rt, intro, temp_dir(vcx).join("fake-cache")));
    let as_source: Arc<dyn hlive::CatalogSource> = src.clone();
    vcx.cx.update(|cx| hlive::set_source(as_source, cx));
    let mut p = test_profile("app-dev", Some(EnvTag::Dev), "127.0.0.1");
    p.database = Some("app".to_string());
    let id = add_profile(vcx, p);
    connect(vcx, "app-dev");
    let console = |vcx: &VisualTestContext| {
        let tab = with_ws(vcx, |ws, _, _| ws.active_tab())?;
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab))
    };
    wait_until(vcx, "the console bound to the profile's catalog", |vcx| {
        console(vcx).is_some_and(|c| {
            vcx.cx.read(|cx| {
                let open = hlive::profile_catalog(id, cx)
                    .map(|(catalog, _)| hacivat_app::console::language::catalog_identity(&catalog));
                open.is_some() && hacivat_app::console::language::bound_catalog(c, cx) == open
            })
        })
    });
    let c = console(vcx).expect("the console");
    let (editor, service) = vcx.cx.read(|cx| {
        let s = Consoles::get(cx, c).expect("the console");
        (
            s.editor.clone().expect("an editor"),
            s.service.clone().expect("its service"),
        )
    });
    let doc = vcx.cx.read(|cx| editor.read(cx).doc());
    // The connect started the read (the schema list waits at the gate): the cell is truthful.
    pump_until(vcx, "the catalog cell while the read runs", || {
        redraw_full(vcx);
        text_of(vcx, "editor-segment-catalog-label").as_deref() == Some("Loading catalog…")
    });
    assert_eq!(service.status(doc).catalog, CatalogFreshness::Loading);
    gate.release();
    // The catalog is read: the status cell leaves Loading (D-1 left it there all session).
    pump_until(vcx, "the catalog read", || {
        matches!(service.status(doc).catalog, CatalogFreshness::Read { .. })
    });
    pump_until(vcx, "the catalog cell to leave", || {
        redraw_full(vcx);
        text_of(vcx, "editor-segment-catalog-label").is_none()
    });
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            v.set_text("SELECT * FROM public.ord", cx);
            v.select_range(24..24, cx);
        });
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&handle, cx);
        editor.update(cx, |v, cx| {
            assert!(v.run_command("editor.complete", window, cx));
        });
    });
    pump_until(vcx, "orders from the profile's catalog", || {
        vcx.cx.read(|cx| {
            editor
                .read(cx)
                .completion_popup()
                .is_some_and(|p| p.rows.iter().any(|r| r.label.as_ref() == "orders"))
        })
    });
    // Neither the explorer nor the test ever expanded the profile's root.
    let root_open = vcx.cx.read(|cx| {
        hacivat_app::connections::explorer::tree(cx)
            .expect("the tree")
            .read(cx)
            .is_expanded(adapter::profile_key(id))
    });
    assert!(!root_open, "the root was never expanded");
    assert!(vcx.cx.read(|cx| hlive::engine_connected(id, cx)));
    stop_core_runtime_test(cx);
}

// ## m5-t38-fr1 — the binding, usage and settings through the real `console::language` sync

/// An explorer source whose every open makes a new catalog (as a reopened profile does), and
/// which keeps each catalog's publisher.
#[derive(Default)]
struct Fresh {
    made: std::sync::Mutex<Vec<(Arc<Catalog>, hacivat_meta::snapshot::Publisher)>>,
}

impl hacivat_app::explorer::live::CatalogSource for Fresh {
    fn ensure(
        &self,
        _: Arc<hacivat_session::profile::Profile>,
    ) -> futures::future::BoxFuture<
        '_,
        Result<hacivat_introspect::hub::ProfileCatalog, hacivat_introspect::hub::HubError>,
    > {
        let catalog = Arc::new(Catalog::new(Arc::new(ServerFacts::new(
            DbmsKind::Postgres,
            IdentCtx::new(MetaDialect::Postgres),
        ))));
        let publisher = catalog.publisher().expect("the publisher");
        self.made.lock().unwrap().push((catalog.clone(), publisher));
        let pc = hacivat_introspect::hub::ProfileCatalog {
            catalog: catalog.clone(),
            handle: hacivat_introspect::engine::IntroHandle::detached(catalog),
            cache: hacivat_introspect::hub::CacheMode::MemoryOnly(
                hacivat_introspect::hub::MemoryOnlyReason::CacheUnavailable,
            ),
        };
        Box::pin(async move { Ok(pc) })
    }
    fn shutdown(&self, _: hacivat_proto::ProfileId) -> futures::future::BoxFuture<'_, ()> {
        Box::pin(async {})
    }
    fn has_cache(&self, _: hacivat_proto::ProfileId) -> bool {
        false
    }
}

impl Fresh {
    fn latest(&self) -> Arc<Catalog> {
        self.made
            .lock()
            .unwrap()
            .last()
            .expect("a catalog")
            .0
            .clone()
    }
    fn count(&self) -> usize {
        self.made.lock().unwrap().len()
    }
}

/// A console the console host made (so `console::language` attached it), bound to its
/// profile's catalog from a [`Fresh`] source.
struct Bound {
    vcx: &'static mut VisualTestContext,
    console: ConsoleId,
    editor: Entity<EditorView>,
    service: Rc<SqlLanguageService>,
    doc: DocId,
    profile: hacivat_proto::ProfileId,
    source: Arc<Fresh>,
}

fn bound_console(cx: &mut TestAppContext) -> Bound {
    use hacivat_app::explorer::live as hlive;
    let vcx = shell_with_fake(
        cx,
        "en",
        hacivat_driver::fake::FakeDriver::new(DbmsKind::Postgres),
    );
    in_window(vcx, |window, _| window.activate_window());
    let source = Arc::new(Fresh::default());
    let as_source: Arc<dyn hlive::CatalogSource> = source.clone();
    vcx.cx.update(|cx| hlive::set_source(as_source, cx));
    let mut p = test_profile("orders-dev", Some(EnvTag::Dev), "127.0.0.1");
    p.database = Some("app".to_string());
    let profile = add_profile(vcx, p);
    connect(vcx, "orders-dev");
    let console = |vcx: &VisualTestContext| {
        let tab = with_ws(vcx, |ws, _, _| ws.active_tab())?;
        vcx.cx.read(|cx| Consoles::by_tab(cx, tab))
    };
    wait_until(vcx, "the console", |vcx| console(vcx).is_some());
    let id = console(vcx).expect("the console");
    vcx.cx.update(|cx| hlive::open(profile, cx));
    wait_until(vcx, "the console bound to the open catalog", |vcx| {
        vcx.cx.read(|cx| {
            let open = hlive::profile_catalog(profile, cx)
                .map(|(c, _)| hacivat_app::console::language::catalog_identity(&c));
            open.is_some() && hacivat_app::console::language::bound_catalog(id, cx) == open
        })
    });
    let (editor, service) = vcx.cx.read(|cx| {
        let s = Consoles::get(cx, id).expect("the console");
        (
            s.editor.clone().expect("an editor"),
            s.service.clone().expect("a service"),
        )
    });
    let doc = vcx.cx.read(|cx| editor.read(cx).doc());
    Bound {
        vcx,
        console: id,
        editor,
        service,
        doc,
        profile,
        source,
    }
}

impl Bound {
    /// Types `O` after `SELECT * FR` and accepts the preselected `FROM` with Enter.
    fn accept_from(&mut self) {
        let editor = self.editor.clone();
        in_window(self.vcx, |window, cx| {
            editor.update(cx, |v, cx| {
                v.set_text("SELECT * FR", cx);
                v.select_range(11..11, cx);
            });
            let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
            window.focus(&handle, cx);
        });
        self.vcx.simulate_input("O");
        self.vcx
            .executor()
            .advance_clock(Duration::from_millis(100));
        pump_until(self.vcx, "the FROM keyword", || {
            self.vcx.cx.read(|cx| {
                editor.read(cx).completion_popup().is_some_and(|p| {
                    p.selected
                        .is_some_and(|i| p.rows[i].label.as_ref() == "FROM")
                })
            })
        });
        settle_frames(self.vcx, 8);
        self.vcx.executor().advance_clock(Duration::from_millis(80));
        settle_frames(self.vcx, 8);
        press_key(self.vcx, "enter");
        self.vcx.run_until_parked();
        let text = self
            .vcx
            .cx
            .read(|cx| editor.read(cx).snapshot().buffer.to_string());
        assert_eq!(text, "SELECT * FROM");
    }

    fn catalog_status(&self) -> hacivat_ui_editor::CatalogFreshness {
        use hacivat_ui_editor::LanguageService as _;
        self.service.status(self.doc).catalog
    }
}

/// The `## m5-t36` carries through the real sync: a publish the explorer applied asks the
/// service to refresh; a reopened catalog is bound in place of the old one; a closed
/// subscription (`CatalogFreshness::Failed`) is bound again at once, with no other event.
#[gpui::test]
fn the_binding_follows_publishes_reopens_and_failures(cx: &mut TestAppContext) {
    use hacivat_app::console::language;
    use hacivat_app::explorer::live as hlive;
    let b = bound_console(cx);
    let first = b.source.latest();
    // A publish.
    let before = b.vcx.cx.read(|cx| language::refreshes(b.console, cx));
    let ns = support::live::cached_schema(DbmsKind::Postgres, &["app", "public"], &["t1"]);
    b.source.made.lock().unwrap()[0]
        .1
        .publish(vec![hacivat_meta::snapshot::CatalogChange::Put(Arc::new(
            ns,
        ))])
        .expect("published");
    wait_until(b.vcx, "a refresh for the publish", |vcx| {
        vcx.cx.read(|cx| language::refreshes(b.console, cx)) > before
    });
    assert_eq!(
        b.vcx.cx.read(|cx| language::bound_catalog(b.console, cx)),
        Some(language::catalog_identity(&first)),
        "a publish keeps the binding"
    );
    // A reopened catalog (a new one) is bound in its place.
    let made = b.source.count();
    let closed = b.vcx.cx.update(|cx| hlive::close(b.profile, cx));
    wait_task(b.vcx, closed);
    b.vcx.cx.update(|cx| hlive::open(b.profile, cx));
    wait_until(b.vcx, "the reopened catalog bound", |vcx| {
        b.source.count() > made
            && vcx.cx.read(|cx| language::bound_catalog(b.console, cx))
                == Some(language::catalog_identity(&b.source.latest()))
    });
    // A failed subscription is bound again by the service's own watch (M3).
    pump_until(b.vcx, "the reopened binding live", || {
        b.catalog_status() != hacivat_ui_editor::CatalogFreshness::Failed
    });
    b.service.close_catalog_for_test(b.doc);
    assert_eq!(
        b.catalog_status(),
        hacivat_ui_editor::CatalogFreshness::Failed
    );
    pump_until(b.vcx, "the failed binding made again", || {
        b.catalog_status() != hacivat_ui_editor::CatalogFreshness::Failed
    });
    stop_core_runtime_test(cx);
}

/// A sink that counts what it is told (installed after the console attached).
#[derive(Default)]
struct Counter(std::cell::Cell<usize>);

impl UsageSink for Counter {
    fn record(&self, _: UsageEntry) {
        self.0.set(self.0.get() + 1);
    }
    fn top(&self, _: &str, _: usize) -> Vec<UsageScore> {
        Vec::new()
    }
    fn clear(&self, _: Option<&str>) {}
}

/// R-M5-15 and D-061 through the real sync: an accept is counted while history is on and the
/// profile records history, and not when either is off; a `[completion]` change reaches the
/// open console.
#[gpui::test]
fn usage_gating_and_settings_follow_the_real_sync(cx: &mut TestAppContext) {
    let mut b = bound_console(cx);
    let counter = Rc::new(Counter::default());
    b.service.set_usage_sink(counter.clone());
    b.accept_from();
    assert_eq!(counter.0.get(), 1, "history on, the profile records");
    b.vcx.cx.update(|cx| {
        hacivat_app::shell::update_settings(cx, |s| s.history.enabled = false);
    });
    b.vcx.run_until_parked();
    b.accept_from();
    assert_eq!(counter.0.get(), 1, "history off: not counted");
    b.vcx.cx.update(|cx| {
        hacivat_app::shell::update_settings(cx, |s| s.history.enabled = true);
    });
    b.vcx.run_until_parked();
    let mut p = b
        .vcx
        .cx
        .read(|cx| {
            cx.global::<hacivat_app::connections::ConnectionsModel>()
                .get(b.profile)
        })
        .expect("the profile")
        .as_ref()
        .clone();
    p.record_history = false;
    save_draft(b.vcx, hacivat_session::profile::ProfileDraft::edit(p));
    wait_until(b.vcx, "the profile saved", |vcx| {
        vcx.cx.read(|cx| {
            cx.global::<hacivat_app::connections::ConnectionsModel>()
                .get(b.profile)
                .is_some_and(|p| !p.record_history)
        })
    });
    b.accept_from();
    assert_eq!(
        counter.0.get(),
        1,
        "a profile that records no history: not counted"
    );
    // A settings change reaches the open console.
    assert_eq!(
        b.service.completion_settings().insertion.keyword_case,
        sql_ide::completion::insert::KeywordCase::AsTyped
    );
    b.vcx.cx.update(|cx| {
        hacivat_app::shell::update_settings(cx, |s| {
            s.completion.keyword_case = hacivat_settings::CompletionKeywordCase::Lower;
        });
    });
    b.vcx.run_until_parked();
    assert_eq!(
        b.service.completion_settings().insertion.keyword_case,
        sql_ide::completion::insert::KeywordCase::Lower
    );
    stop_core_runtime_test(cx);
}

/// I3 and I4: a history store opened after the console attached receives its accepts, its
/// ranking is cached, and "Clear completion history" empties that cache at once (the next
/// `top` reads again).
#[gpui::test]
fn the_usage_store_follows_the_app_and_clear_empties_the_ranking(cx: &mut TestAppContext) {
    use hacivat_exec::HistoryStore;
    use hacivat_exec::history::usage;
    let mut b = bound_console(cx);
    let rt = b.vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .runtime()
    });
    let usage_sink = b
        .vcx
        .cx
        .read(hacivat_app::console::language::app_usage)
        .expect("the app's sink");
    // ## m5-t38-fr2 (N1): the sink follows `set_store` within the same update, before any
    // other UI event could sync it.
    let had = b.vcx.cx.update(|cx| {
        hacivat_app::history::set_store(None, cx);
        usage_sink.has_store()
    });
    assert!(!had, "no store");
    let path = temp_root().join("t38-usage.db");
    let (tx, rx) = std::sync::mpsc::channel();
    rt.spawn(async move {
        let s = HistoryStore::open(path, hacivat_exec::HistoryConfig::default())
            .await
            .expect("opens");
        let _ = tx.send(s);
    });
    let store = rx.recv().expect("a store");
    // Opened after the console attached.
    let has = b.vcx.cx.update(|cx| {
        hacivat_app::history::set_store(Some(store.clone()), cx);
        usage_sink.has_store()
    });
    assert!(has, "the sink took the store at once (I3)");
    b.vcx.run_until_parked();
    b.accept_from();
    let rows = |store: Arc<HistoryStore>| {
        let (tx, rx) = std::sync::mpsc::channel();
        let profile = b.profile;
        rt.spawn(async move {
            let got = usage::top(&store, profile, None, 10, i64::MAX / 2).await;
            let _ = tx.send(got.map(|v| v.len()).unwrap_or(0));
        });
        rx.recv().unwrap_or(0)
    };
    wait_until(b.vcx, "the accept in the store", |_| {
        rows(store.clone()) == 1
    });
    wait_until(b.vcx, "the ranking cached", |_| {
        !b.service.usage_top(b.doc, 10).is_empty()
    });
    assert_eq!(usage_sink.cached_profiles(), 1);
    let cleared = b
        .vcx
        .cx
        .update(|cx| hacivat_app::history::clear::clear_completion_usage(None, cx));
    assert_eq!(usage_sink.cached_profiles(), 0, "the cache goes at once");
    assert!(b.service.usage_top(b.doc, 10).is_empty());
    let _ = wait_task(b.vcx, cleared);
    wait_until(b.vcx, "the rows gone", |_| rows(store.clone()) == 0);
    stop_core_runtime_test(cx);
}
