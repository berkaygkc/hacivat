//! M5 Task 41 (D-055, R-M5-16; design/m5-language surface 5; ADR 0007 `## m5-t41`): the status
//! bar's language segments. The resolve mode is a button ("Playground" / "Script") that toggles
//! the document's mode, and the service reads the document again in the new mode; the palette's
//! `console.toggle_resolve_mode` does the same. "Wrap: On/Off" turns the editor's soft wrap on
//! and off, and View > Soft wrap carries its check.
//!
//! The console is registered over a `FakeDriver` session (`register_test_console`) and shown by
//! the console host, whose status segment it adopts.

#![cfg_attr(not(unix), allow(dead_code, unused_imports, unused_variables))]

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::menus::{build_menus, menu_model};
use hacivat_sql_editor::{CompletionAnswer, SqlLanguageService};
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui_core::gpui_surface::MenuItem;
use hacivat_ui_editor::{DocId, EditorView, SoftWrap};
use sql_ide::{ItemKind, Trigger};
use sql_resolve::ResolveMode;
use support::*;

// ---- fixtures -------------------------------------------------------------------------------

struct Console {
    vcx: &'static mut VisualTestContext,
    id: ConsoleId,
    editor: Entity<EditorView>,
}

/// A console of a PostgreSQL profile holding `text`, the caret at its end and the editor
/// focused; the status bar follows it.
fn console(cx: &mut TestAppContext, text: &str) -> Console {
    let vcx = shell_with_connections(cx, "en");
    in_window(vcx, |window, _| window.activate_window());
    let p = test_profile("orders-dev", None, "10.0.0.5");
    let profile = add_profile(vcx, p.clone());
    let (session, _fake) = test_session(vcx, p);
    let id = register_test_console(vcx, profile, session);
    enable_registry(vcx);
    let editor = vcx.cx.read(|cx| {
        Consoles::get(cx, id)
            .and_then(|s| s.editor.clone())
            .expect("the console has an editor")
    });
    let end = text.len();
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| {
            v.set_text(text, cx);
            v.select_range(end..end, cx);
        });
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&handle, cx);
    });
    redraw_full(vcx);
    Console { vcx, id, editor }
}

impl Console {
    fn service(&self) -> Rc<SqlLanguageService> {
        self.vcx.cx.read(|cx| {
            Consoles::get(cx, self.id)
                .and_then(|s| s.service.clone())
                .expect("the console has a language service")
        })
    }

    fn doc(&self) -> DocId {
        self.vcx.cx.read(|cx| self.editor.read(cx).doc())
    }

    fn mode(&self) -> ResolveMode {
        self.service().resolve_mode(self.doc())
    }

    /// The status bar's resolve-mode segment, as drawn.
    fn mode_text(&self) -> Option<String> {
        redraw_full(self.vcx);
        text_of(self.vcx, "editor-segment-mode-label")
    }

    fn wrap_text(&self) -> Option<String> {
        redraw_full(self.vcx);
        text_of(self.vcx, "editor-segment-wrap-label")
    }

    /// The tables completion offers at the end of the text (the service's real readers on the
    /// app's analysis host); the service's read lane is polled on GPUI's clock.
    fn tables_offered(&self) -> Vec<String> {
        let service = self.service();
        let doc = self.doc();
        let answer: Rc<RefCell<Option<CompletionAnswer>>> = Rc::new(RefCell::new(None));
        let slot = answer.clone();
        self.vcx.cx.update(|cx| {
            let (version, end) = {
                let e = self.editor.read(cx);
                let snap = e.snapshot();
                (snap.version, snap.buffer.len_bytes())
            };
            let id = service.complete(
                doc,
                version,
                end,
                Trigger::Invoked,
                Box::new(move |a, _| *slot.borrow_mut() = Some(a)),
                cx,
            );
            assert_ne!(
                id,
                hacivat_ui_editor::RequestId::NONE,
                "the request is taken"
            );
        });
        self.vcx.executor().allow_parking();
        poll_until("the completion answer", || {
            self.vcx.executor().advance_clock(Duration::from_millis(2));
            self.vcx.run_until_parked();
            answer.borrow().is_some()
        });
        let answer = answer.borrow_mut().take().expect("answered");
        assert!(!answer.timed_out, "completion answered in time");
        answer
            .list
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Table)
            .map(|i| i.label.to_string())
            .collect()
    }
}

/// The View menu's Soft wrap item: (its check, whether it is disabled).
fn soft_wrap_item(vcx: &mut VisualTestContext) -> (bool, bool) {
    vcx.update(|_, cx| {
        let menus = build_menus(&menu_model(cx.global::<ActionRegistry>()), cx);
        let view = menus
            .iter()
            .find(|m| m.name.as_ref() == "View")
            .expect("the View menu");
        view.items
            .iter()
            .find_map(|item| match item {
                MenuItem::Action {
                    name,
                    checked,
                    disabled,
                    ..
                } if name.as_ref() == "Toggle soft wrap" => Some((*checked, *disabled)),
                _ => None,
            })
            .expect("View > Soft wrap")
    })
}

/// Whether the console's editor has the keyboard focus.
fn editor_focused(c: &Console) -> bool {
    in_window(c.vcx, |window, cx| {
        gpui::Focusable::focus_handle(c.editor.read(cx), cx).is_focused(window)
    })
}

const TEXT: &str = "CREATE TABLE tmp_x (a int);\nSELECT * FROM ";

// ---- the plan's test ------------------------------------------------------------------------

/// A console starts in Playground (D-055): the table the file creates above is not a name
/// completion offers. A click on the segment switches the document to Script and the service
/// reads it again in that mode: the table is offered. The palette command switches back.
#[gpui::test]
fn status_segment_toggles_mode_and_recomputes(cx: &mut TestAppContext) {
    let c = console(cx, TEXT);
    assert_eq!(c.mode_text().as_deref(), Some("Playground"));
    assert_eq!(c.mode(), ResolveMode::Playground);
    assert!(
        !c.tables_offered().contains(&"tmp_x".to_string()),
        "Playground does not see the file's own DDL"
    );

    click(c.vcx, "status-cell-mode");
    assert!(
        editor_focused(&c),
        "the click leaves the focus in the editor"
    );
    assert_eq!(c.mode_text().as_deref(), Some("Script"));
    assert_eq!(c.mode(), ResolveMode::Script);
    assert_eq!(
        c.tables_offered(),
        ["tmp_x"],
        "Script reads the CREATE above, at once"
    );

    // The palette lists the command and runs it on the followed console.
    let listed = c.vcx.cx.read(|cx| {
        hacivat_app::commands::palette::command_entries(cx)
            .iter()
            .any(|e| e.id == "console.toggle_resolve_mode")
    });
    assert!(
        listed,
        "the palette lists Switch between Playground and Script"
    );
    assert!(run(c.vcx, "console.toggle_resolve_mode"));
    assert_eq!(c.mode_text().as_deref(), Some("Playground"));
    assert_eq!(c.mode(), ResolveMode::Playground);
    assert!(!c.tables_offered().contains(&"tmp_x".to_string()));
    stop_core_runtime_test(cx);
}

// ---- soft wrap ------------------------------------------------------------------------------

/// "Wrap: Off" until a click turns the editor's soft wrap on ("Wrap: On"); View > Soft wrap is
/// checked while it is on, and a second click turns it off again.
#[gpui::test]
fn wrap_segment_toggles_soft_wrap_and_the_view_menu_follows(cx: &mut TestAppContext) {
    let c = console(cx, "SELECT 1");
    let wrap = |c: &Console| c.vcx.cx.read(|cx| c.editor.read(cx).soft_wrap());
    assert_eq!(c.wrap_text().as_deref(), Some("Wrap: Off"));
    assert_eq!(wrap(&c), SoftWrap::Off);
    assert_eq!(soft_wrap_item(c.vcx), (false, false));

    click(c.vcx, "status-cell-wrap");
    assert!(
        editor_focused(&c),
        "the click leaves the focus in the editor"
    );
    assert_eq!(wrap(&c), SoftWrap::On);
    assert_eq!(c.wrap_text().as_deref(), Some("Wrap: On"));
    assert_eq!(soft_wrap_item(c.vcx), (true, false));

    click(c.vcx, "status-cell-wrap");
    assert_eq!(wrap(&c), SoftWrap::Off);
    assert_eq!(c.wrap_text().as_deref(), Some("Wrap: Off"));
    assert!(!soft_wrap_item(c.vcx).0);
    stop_core_runtime_test(cx);
}

/// The segments sit in the design's order: the mode, then Wrap, then Ln/Col (surface 5).
#[gpui::test]
fn language_segments_sit_before_the_cursor(cx: &mut TestAppContext) {
    let c = console(cx, "SELECT 1");
    redraw_full(c.vcx);
    let x = |c: &mut Console, s: &'static str| {
        c.vcx
            .debug_bounds(s)
            .unwrap_or_else(|| panic!("`{s}` is drawn"))
            .origin
            .x
    };
    let mut c = c;
    let mode = x(&mut c, "status-cell-mode");
    let wrap = x(&mut c, "status-cell-wrap");
    let lncol = x(&mut c, "status-cell-lncol");
    assert!(mode < wrap && wrap < lncol, "{mode:?} {wrap:?} {lncol:?}");
    stop_core_runtime_test(cx);
}

// ---- ## m5-t41-fr1 -----------------------------------------------------------------------

/// A live catalog of `dbms` that has published nothing yet, and its publisher.
fn unpublished_catalog() -> (
    std::sync::Arc<hacivat_meta::Catalog>,
    hacivat_meta::Publisher,
) {
    use hacivat_meta::name::{DialectId, IdentCtx};
    let catalog = std::sync::Arc::new(hacivat_meta::Catalog::new(std::sync::Arc::new(
        hacivat_meta::ServerFacts::new(
            hacivat_proto::DbmsKind::Postgres,
            IdentCtx::new(DialectId::Postgres),
        ),
    )));
    let publisher = catalog.publisher().expect("the writer");
    (catalog, publisher)
}

/// Binds `doc` of `service` to `catalog` (live, no hooks, no search path).
fn bind_live(c: &Console, catalog: &std::sync::Arc<hacivat_meta::Catalog>) {
    let service = c.service();
    let doc = c.doc();
    let binding = hacivat_sql_editor::ConnectionBinding {
        profile: std::sync::Arc::from("orders-dev"),
        source: hacivat_sql_editor::CatalogSource::Live {
            catalog: catalog.clone(),
            hooks: None,
            search_path: None,
        },
        session: None,
    };
    c.vcx
        .cx
        .update(|cx| service.set_connection(doc, Some(binding), cx));
}

/// Lets the bridge (its own thread) and the watcher (GPUI's clock) look, until `done`.
fn wait_with_clock(c: &Console, what: &str, mut done: impl FnMut(&Console) -> bool) {
    c.vcx.executor().allow_parking();
    poll_until(what, || {
        c.vcx.executor().advance_clock(Duration::from_millis(50));
        c.vcx.run_until_parked();
        redraw_full(c.vcx);
        done(c)
    });
}

fn catalog_text(c: &Console) -> Option<String> {
    text_of(c.vcx, "editor-segment-catalog-label")
}

/// I2: the catalog cell shows while the bound catalog loads and leaves when it publishes, with
/// no editor event between (the service says so, not the typing).
#[gpui::test]
fn the_catalog_cell_follows_the_catalog_without_an_editor_event(cx: &mut TestAppContext) {
    let c = console(cx, "SELECT 1");
    let version = c.vcx.cx.read(|cx| c.editor.read(cx).snapshot().version);
    let (catalog, publisher) = unpublished_catalog();
    bind_live(&c, &catalog);
    wait_with_clock(&c, "the catalog cell", |c| {
        catalog_text(c).as_deref() == Some("Loading catalog…")
    });
    publisher
        .publish(vec![hacivat_meta::CatalogChange::SetState(
            hacivat_meta::snapshot::ContainerKey::schema_list(None),
            hacivat_meta::LoadState::Loaded {
                level: hacivat_meta::Level::Names,
                at: std::time::SystemTime::UNIX_EPOCH,
                watermark: hacivat_meta::Watermark::None,
                stale: false,
            },
        )])
        .expect("published");
    wait_with_clock(&c, "the catalog cell to leave", |c| {
        catalog_text(c).is_none()
    });
    assert_eq!(
        c.vcx.cx.read(|cx| c.editor.read(cx).snapshot().version),
        version,
        "nothing was typed"
    );
    stop_core_runtime_test(cx);
}

/// I2: a Settings change of the consoles' default mode moves the bar of a console that has not
/// chosen one (the console host's AppState observer calls `set_resolve_defaults`), with nothing
/// typed.
#[gpui::test]
fn a_settings_mode_change_updates_the_bar(cx: &mut TestAppContext) {
    let c = fixture_console(cx, "en", "SELECT 1");
    assert_eq!(c.mode_text().as_deref(), Some("Playground"));
    c.vcx.cx.update(|cx| {
        hacivat_app::shell::update_settings(cx, |s| {
            s.editor.resolve_mode.console = hacivat_settings::ResolveModeSetting::Script;
        });
    });
    c.vcx.run_until_parked();
    assert_eq!(c.mode_text().as_deref(), Some("Script"));
    assert_eq!(c.mode(), ResolveMode::Script);
    stop_core_runtime_test(cx);
}

/// A console over a 5 MB text, in reduced mode (T1), focused; the status bar follows it.
fn reduced_console(cx: &mut TestAppContext, lang: &str) -> Console {
    let line = "SELECT 'İzmir', 1234567;\n";
    fixture_console(cx, lang, &line.repeat((5 << 20) / line.len() + 1))
}

/// A console the console host opened itself (its editor, its service and the host's
/// observers) over `text`, of a connected profile, focused; the status bar follows it.
fn fixture_console(cx: &mut TestAppContext, lang: &str, text: &str) -> Console {
    let vcx = shell_with_fake(
        cx,
        lang,
        hacivat_driver::fake::FakeDriver::new(hacivat_proto::DbmsKind::Postgres),
    );
    in_window(vcx, |window, _| window.activate_window());
    add_profile(vcx, test_profile("orders-stg", None, "10.0.4.13"));
    with_ws(vcx, |ws, window, cx| {
        ws.open_registered_tab("settings", window, cx)
    });
    connect(vcx, "orders-stg");
    wait_until(vcx, "the connect", |vcx| {
        matches!(
            live(vcx, "orders-stg"),
            hacivat_session::LiveState::Connected(_)
        )
    });
    let id = profile_id(vcx, "orders-stg");
    let tab = in_window(vcx, |window, cx| {
        hacivat_app::console::view::fixtures::open(id, text, window, cx)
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
    in_window(vcx, |window, cx| {
        let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&handle, cx);
    });
    redraw_full(vcx);
    Console {
        vcx,
        id: console,
        editor,
    }
}

/// In reduced mode the Reduced cell says so and Wrap is disabled: it reads "Wrap: Off" and a
/// click turns nothing on.
#[gpui::test]
fn wrap_is_disabled_and_reduced_shows_in_reduced_mode(cx: &mut TestAppContext) {
    let c = reduced_console(cx, "en");
    wait_until(c.vcx, "the reduced cell", |vcx| {
        text_of(vcx, "editor-segment-reduced").is_some()
    });
    assert_eq!(
        text_of(c.vcx, "editor-segment-reduced").as_deref(),
        Some("Reduced mode")
    );
    assert_eq!(c.wrap_text().as_deref(), Some("Wrap: Off"));
    click(c.vcx, "status-cell-wrap");
    assert_eq!(
        c.vcx.cx.read(|cx| c.editor.read(cx).soft_wrap()),
        SoftWrap::Off,
        "a disabled Wrap turns nothing on"
    );
    assert_eq!(c.wrap_text().as_deref(), Some("Wrap: Off"));
    stop_core_runtime_test(cx);
}

/// 960 x 600 with every segment shown (a loading catalog, Reduced mode, the mode, Wrap, the
/// cursor): Reduced and Ln/Col stay; nothing in the bar is cut; whatever gives way leaves whole.
/// ## m5-t41-merge: a loading catalog may give way (ADR 0007 `## m5-t41-merge`); drawn, it is
/// whole.
#[gpui::test]
fn at_960_every_language_segment_fits_or_leaves_whole(cx: &mut TestAppContext) {
    for lang in ["en", "tr"] {
        let c = reduced_console(cx, lang);
        let (catalog, _publisher) = unpublished_catalog();
        bind_live(&c, &catalog);
        wait_with_clock(&c, "the catalog cell", |c| catalog_text(c).is_some());
        c.vcx
            .simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
        redraw_full(c.vcx);
        for id in ["editor-segment-reduced", "editor-segment-lncol"] {
            let drawn = registry_frame(c.vcx)
                .into_iter()
                .find(|r| r.path.ends_with(&format!("#{id}")))
                .unwrap_or_else(|| panic!("{lang}: `{id}` is drawn"));
            assert!(
                drawn.visible && !drawn.truncated && !drawn.clipped,
                "{lang}: `{id}` is cut: {drawn:?}"
            );
        }
        for r in registry_frame(c.vcx)
            .iter()
            .filter(|r| r.path.contains("hacivat-app/src/console/status.rs:"))
        {
            assert!(
                !r.truncated && !r.clipped,
                "{lang}: {} is cut ({})",
                r.text,
                r.path
            );
        }
        close_all_windows(c.vcx);
    }
    stop_core_runtime_test(cx);
}

// ## m5-t41-merge (shots `eol-mixed-*-en-XA-960x600`): with Task 38 every connected console
// binds its profile's catalog, which stays unloaded until the explorer expands the profile.
/// A loading catalog gives way before "Mixed line endings" (an action the cell must not push
/// off) in the long pseudo-locale, from 960 to 2400 wide.
#[gpui::test]
fn a_loading_catalog_gives_way_before_the_line_endings(cx: &mut TestAppContext) {
    let text = "SELECT 1;\r\nSELECT 2;\r\nSELECT o.id\n  FROM orders o\n WHERE o.total > 100;\n";
    let c = fixture_console(cx, "en-XA", "SELECT 1");
    let editor = c.editor.clone();
    in_window(c.vcx, |_, cx| {
        editor.update(cx, |v, cx| {
            v.set_text(text, cx);
            v.select_range(3..3, cx);
        })
    });
    wait_with_clock(&c, "mixed line endings", |c| {
        c.vcx
            .cx
            .read(|cx| c.editor.read(cx).status().mixed_line_endings)
    });
    let (catalog, _publisher) = unpublished_catalog();
    bind_live(&c, &catalog);
    wait_with_clock(&c, "the catalog loading", |c| {
        c.service().lang_segments(c.doc()).catalog
            == Some(hacivat_sql_editor::CatalogSegment::Loading)
    });
    wait_with_clock(&c, "the bar follows the console", |c| {
        text_of(c.vcx, "editor-segment-lncol").is_some()
    });
    // The loading cell is never drawn while "Mixed line endings" gave way (with `Never` it
    // stayed and pushed the line endings off, shots `eol-mixed-*-en-XA-960x600`); where there
    // is room both show. Nothing in the bar is cut.
    let mut both = false;
    let mut seen = Vec::new();
    for w in [
        960.0, 1024.0, 1100.0, 1200.0, 1280.0, 1440.0, 1600.0, 1920.0, 2400.0,
    ] {
        c.vcx
            .simulate_resize(gpui::size(gpui::px(w), gpui::px(800.0)));
        redraw_full(c.vcx);
        let frame = registry_frame(c.vcx);
        let shown = |id: &str| {
            frame
                .iter()
                .any(|r| r.path.ends_with(&format!("#{id}")) && r.visible && r.painted_px > 0.0)
        };
        let catalog = shown("editor-segment-catalog-label");
        let eol = shown("editor-segment-eol-label");
        assert!(
            eol || !catalog,
            "{w}: the loading catalog stayed while \"Mixed line endings\" gave way"
        );
        both |= catalog && eol;
        let bar: Vec<String> = frame
            .iter()
            .filter(|r| r.path.contains("status") && r.visible)
            .map(|r| format!("{} {}", r.text, r.path.rsplit('#').next().unwrap_or("")))
            .collect();
        seen.push((w, catalog, eol, bar));
        for r in frame
            .iter()
            .filter(|r| r.path.contains("hacivat-app/src/console/status.rs:"))
        {
            assert!(
                !r.truncated && !r.clipped,
                "{w}: {} is cut ({})",
                r.text,
                r.path
            );
        }
    }
    assert!(
        both,
        "where there is room the loading catalog and the line endings both show: {seen:#?}"
    );
    close_all_windows(c.vcx);
    stop_core_runtime_test(cx);
}

// ## m5-t41-fr1: the reviewer's 960 probe, as a test.
/// At 960 x 600 a selection count gives way before the mode (the mode's rank is below the
/// selected count's and the carets'), in English and Turkish.
#[gpui::test]
fn at_960_a_selection_count_never_hides_the_mode(cx: &mut TestAppContext) {
    for lang in ["en", "tr"] {
        let vcx: &'static mut VisualTestContext = shell_with_connections(cx, lang);
        in_window(vcx, |window, _| window.activate_window());
        let p = test_profile("orders-dev", None, "10.0.0.5");
        let profile = add_profile(vcx, p.clone());
        let (session, _fake) = test_session(vcx, p);
        let id = register_test_console(vcx, profile, session);
        enable_registry(vcx);
        let editor = vcx.cx.read(|cx| {
            Consoles::get(cx, id)
                .and_then(|s| s.editor.clone())
                .expect("the console has an editor")
        });
        let text = "SELECT a, b, c FROM orders WHERE id = 1";
        in_window(vcx, |window, cx| {
            editor.update(cx, |v, cx| {
                v.set_text(text, cx);
                v.select_range(0..text.len(), cx);
            });
            let handle = gpui::Focusable::focus_handle(editor.read(cx), cx);
            window.focus(&handle, cx);
        });
        for w in [960.0, 1024.0, 1100.0, 1200.0] {
            vcx.simulate_resize(gpui::size(gpui::px(w), gpui::px(600.0)));
            redraw_full(vcx);
            let mode = vcx.debug_bounds("status-cell-mode").is_some();
            let selected = vcx.debug_bounds("status-cell-selected").is_some();
            assert!(
                mode || !selected,
                "{lang} {w}: the selected count stayed while the mode gave way"
            );
        }
        close_all_windows(vcx);
    }
    stop_core_runtime_test(cx);
}
