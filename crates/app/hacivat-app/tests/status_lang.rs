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
