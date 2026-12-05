// ## m5-t39x-integration
//! M5 Task 39x: one-click fixes end to end in a console (ADR 0010 `## m5-t39x-integration`).
//! The editor's diagnostics are the service's `LanguageService::diagnostics` (Task 40's
//! `editor_diagnostics` with Task 39's Fluent messages): a lint finding shows in the hover card
//! and in the Problems list with Apply fix; Apply lands the verified fix as one undo group; an
//! `Unsafe` fix offers no Apply; a fix of an older version is refused (an edit, or the fix's
//! own edit, moves the version on), in English and Turkish.

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::results::problems;
use hacivat_driver::fake::FakeDriver;
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_sql_editor::SqlLanguageService;
use hacivat_ui::popover::{a11y_record, a11y_take};
use hacivat_ui_core::gpui_surface::Role;
use hacivat_ui_editor::{
    EditorDiagnostic, EditorView, FixId, FixOutcome, LanguageService, Refusal, Severity,
};
use support::*;

/// A PostgreSQL statement with one `= NULL` comparison (a `Safe` one-click fix: `IS NULL`).
const NULL_SQL: &str = "SELECT * FROM t WHERE a = NULL;";
/// [`NULL_SQL`] fixed.
const NULL_FIXED: &str = "SELECT * FROM t WHERE a IS NULL;";
/// The NULL comparison's rule as the editor shows its code.
const NULL_RULE: &str = "correctness.null-comparison";
/// A statement whose CTE is never used (the rule's fix, removing it, is `Unsafe`).
const CTE_SQL: &str = "WITH u AS (SELECT 1) SELECT 2;";
const CTE_RULE: &str = "suspicious.unused-cte";

// ---- helpers ----------------------------------------------------------------------------------

/// What one locale says.
struct Words {
    lang: &'static str,
    null_message: &'static str,
    apply: &'static str,
    problems_apply: &'static str,
    // ## m5-t39x-fr1 (I3)
    /// What the editor says politely once a fix landed.
    applied: &'static str,
    /// The Apply fix button's accessible name before the problem's message.
    apply_named: &'static str,
    /// A row with a fix: its name's fragment before the key.
    fix_available: &'static str,
}

const EN: Words = Words {
    lang: "en",
    null_message: "Comparing with = NULL is never true. Use IS NULL or IS NOT NULL.",
    apply: "Apply fix",
    problems_apply: "Apply fix",
    applied: "Fix applied.",
    apply_named: "Apply fix: ",
    fix_available: "fix available",
};

const TR: Words = Words {
    lang: "tr",
    null_message: "= NULL ile karşılaştırma hiçbir zaman doğru olmaz. IS NULL ya da IS NOT NULL kullanın.",
    apply: "Düzeltmeyi uygula",
    problems_apply: "Düzeltmeyi uygula",
    applied: "Düzeltme uygulandı.",
    apply_named: "Düzeltmeyi uygula: ",
    fix_available: "düzeltme var",
};

/// `s` without Fluent's isolation marks.
fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

/// A console on a fake PostgreSQL session in `lang`, its SQL context known.
fn pg_console(cx: &mut TestAppContext, lang: &str) -> (&'static mut VisualTestContext, ConsoleId) {
    let vcx = shell_with_fake(
        cx,
        lang,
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

fn text_of(vcx: &VisualTestContext, id: ConsoleId) -> String {
    let editor = editor_of(vcx, id);
    vcx.cx
        .read(|cx| editor.read(cx).snapshot().buffer.to_string())
}

fn version_of(vcx: &VisualTestContext, id: ConsoleId) -> u64 {
    let editor = editor_of(vcx, id);
    vcx.cx.read(|cx| editor.read(cx).snapshot().version)
}

/// Replaces the editor's text and gives it the focus.
fn set_text(vcx: &VisualTestContext, id: ConsoleId, text: &str) {
    let editor = editor_of(vcx, id);
    in_window(vcx, |window, cx| {
        editor.update(cx, |v, cx| v.set_text(text, cx));
        let handle = editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    vcx.run_until_parked();
}

/// Lets the analysis (fake time) and its pool (real time) run until `done` holds.
fn settle(vcx: &VisualTestContext, what: &str, mut done: impl FnMut(&VisualTestContext) -> bool) {
    wait_until(vcx, what, |vcx| {
        vcx.executor().advance_clock(Duration::from_millis(20));
        vcx.run_until_parked();
        done(vcx)
    });
}

/// The drawn diagnostic whose shown code is `rule`, at the editor's current version.
fn drawn(vcx: &VisualTestContext, id: ConsoleId, rule: &str) -> Option<EditorDiagnostic> {
    let editor = editor_of(vcx, id);
    vcx.cx.read(|cx| {
        editor
            .read(cx)
            .drawn_diagnostics()
            .into_iter()
            .find(|d| d.code.as_deref() == Some(rule))
    })
}

/// Waits for the drawn diagnostic of `rule` as of the editor's current version.
fn wait_drawn(vcx: &VisualTestContext, id: ConsoleId, rule: &str) -> EditorDiagnostic {
    settle(vcx, rule, |vcx| drawn(vcx, id, rule).is_some());
    drawn(vcx, id, rule).expect("drawn")
}

/// Opens the hover card at `offset` with the keyboard (Show info) and waits for its
/// diagnostic part.
fn show_info_at(vcx: &VisualTestContext, id: ConsoleId, offset: usize) {
    let editor = editor_of(vcx, id);
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| {
            e.select_range(offset..offset, cx);
            assert!(e.run_command("editor.show_info", window, cx));
        });
    });
    settle(vcx, "the card's diagnostic part", |vcx| {
        vcx.cx.read(|cx| {
            editor
                .read(cx)
                .hover_card()
                .is_some_and(|card| card.content.parts.iter().any(|p| p.severity.is_some()))
        })
    });
}

/// The hover card's diagnostic part's action label (`None`: no button).
fn card_action(vcx: &VisualTestContext, id: ConsoleId) -> Option<String> {
    let editor = editor_of(vcx, id);
    vcx.cx.read(|cx| {
        let card = editor.read(cx).hover_card()?;
        let part = card.content.parts.iter().find(|p| p.severity.is_some())?;
        part.action.as_ref().map(|a| a.label.to_string())
    })
}

/// Opens console `id`'s Problems tab (its list takes the focus) and selects the row whose
/// code is `rule` with F8.
fn select_problem(vcx: &mut VisualTestContext, id: ConsoleId, rule: &str) -> problems::ProblemRow {
    vcx.cx.update(|cx| Consoles::set_focused(cx, Some(id)));
    assert!(run(vcx, problems::SHOW_PROBLEMS));
    vcx.run_until_parked();
    let total = vcx.cx.update(|cx| problems::rows(id, cx)).len();
    for _ in 0..total {
        press_key(vcx, "f8");
        let row = vcx.cx.update(|cx| problems::selected(id, cx));
        if let Some(row) = row.filter(|r| r.code.as_deref() == Some(rule)) {
            return row;
        }
    }
    panic!("no {rule} row in the Problems list");
}

/// The accessible buttons a fresh frame declares.
fn buttons(vcx: &mut VisualTestContext) -> Vec<String> {
    declared(vcx, Role::Button)
}

// ## m5-t39x-fr1 (I3)
/// The names (isolation marks dropped) of the nodes of `role` a fresh frame declares.
fn declared(vcx: &mut VisualTestContext, role: Role) -> Vec<String> {
    a11y_record();
    vcx.cx.update(|cx| cx.refresh_windows());
    vcx.run_until_parked();
    a11y_take()
        .into_iter()
        .filter(|d| d.role == Some(role))
        .map(|d| plain(&d.name))
        .collect()
}

/// The last polite announcement console `id`'s editor made.
fn announced(vcx: &VisualTestContext, id: ConsoleId) -> Option<String> {
    let editor = editor_of(vcx, id);
    vcx.cx
        .read(|cx| editor.read(cx).last_announcement())
        .map(|s| plain(&s))
}

/// The Apply fix key of the active keymap, as the row's name says it.
fn apply_key(vcx: &VisualTestContext) -> Option<String> {
    vcx.cx
        .read(|cx| hacivat_app::shell::keymap_state::shortcut_label(cx, problems::APPLY_FIX))
}

/// Asks the service directly for fix `fix` at the editor's version.
fn ask_fix(vcx: &VisualTestContext, id: ConsoleId, fix: FixId) -> FixOutcome {
    let svc = service_of(vcx, id);
    let editor = editor_of(vcx, id);
    let doc = vcx.cx.read(|cx| editor.read(cx).doc());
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
    settle(vcx, "the fix's answer", |_| got.borrow().is_some());
    got.borrow_mut().take().expect("an answer")
}

/// Waits a while for a fix's answer to land (fake and real time) and returns the text.
fn after_a_while(vcx: &VisualTestContext, id: ConsoleId) -> String {
    for _ in 0..20 {
        vcx.executor().advance_clock(Duration::from_millis(20));
        vcx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    text_of(vcx, id)
}

// ---- the hover card ---------------------------------------------------------------------------

/// The NULL comparison's message is Fluent's, in the hover card and in the Problems list, and
/// both offer Apply fix; Apply from the card (the keyboard: Show info twice, Enter) fixes the
/// text and one undo restores it.
fn hover_apply(cx: &mut TestAppContext, w: &Words) {
    let (vcx, id) = pg_console(cx, w.lang);
    set_text(vcx, id, NULL_SQL);
    let d = wait_drawn(vcx, id, NULL_RULE);
    assert_eq!(plain(&d.message), w.null_message);
    assert_eq!(d.severity, Severity::Warning);
    assert_eq!(d.fixes.len(), 1, "one one-click fix: {d:?}");
    // The Problems list lists it with the same fix.
    let rows = vcx.cx.update(|cx| problems::rows(id, cx));
    let row = rows
        .iter()
        .find(|r| r.code.as_deref() == Some(NULL_RULE))
        .expect("listed");
    assert_eq!(plain(&row.message), w.null_message);
    assert_eq!(row.fixes.as_slice(), d.fixes.as_slice());
    // The card: the diagnostic part with Apply fix.
    let before = version_of(vcx, id);
    show_info_at(vcx, id, d.range.start + 1);
    assert_eq!(card_action(vcx, id).as_deref(), Some(w.apply));
    // Show info again: the focus goes onto Apply fix; Enter applies it.
    let editor = editor_of(vcx, id);
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.run_command("editor.show_info", window, cx));
        });
    });
    vcx.run_until_parked();
    assert!(
        in_window(vcx, |window, cx| editor.read(cx).hover_focused(window)),
        "the card's button has the focus"
    );
    press_key(vcx, "enter");
    settle(vcx, "the fix lands", |vcx| text_of(vcx, id) == NULL_FIXED);
    assert!(version_of(vcx, id) > before, "the fix moved the version on");
    // ## m5-t39x-fr1 (I3)
    assert_eq!(announced(vcx, id).as_deref(), Some(w.applied));
    // One undo group.
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.run_command("editor.undo", window, cx))
        });
    });
    vcx.run_until_parked();
    assert_eq!(text_of(vcx, id), NULL_SQL, "one undo restores the text");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn lint_fix_applies_from_the_hover_card_in_english(cx: &mut TestAppContext) {
    hover_apply(cx, &EN);
}

#[gpui::test]
fn lint_fix_applies_from_the_hover_card_in_turkish(cx: &mut TestAppContext) {
    hover_apply(cx, &TR);
}

// ---- the Problems list ------------------------------------------------------------------------

/// The same fix from the Problems list: its row draws Apply fix; the selected row's fix runs
/// with Alt+Enter (`problems.apply_fix`) while the list keeps the focus; one undo restores it.
fn problems_apply(cx: &mut TestAppContext, w: &Words) {
    let (vcx, id) = pg_console(cx, w.lang);
    set_text(vcx, id, NULL_SQL);
    wait_drawn(vcx, id, NULL_RULE);
    let row = select_problem(vcx, id, NULL_RULE);
    assert_eq!(row.fixes.len(), 1);
    // ## m5-t39x-fr1 (I3): the button is named with its problem; the row says a fix is there
    // and which key applies it.
    let named = format!("{}{}", w.apply_named, w.null_message);
    assert!(
        buttons(vcx).contains(&named),
        "the row draws Apply fix, named {named:?}: {:?}",
        buttons(vcx)
    );
    let rows = declared(vcx, Role::ListItem);
    let row_name = rows
        .iter()
        .find(|n| n.contains(w.null_message))
        .unwrap_or_else(|| panic!("the row is declared: {rows:?}"));
    let tail = match apply_key(vcx) {
        Some(key) => format!(", {} ({key})", w.fix_available),
        None => format!(", {}", w.fix_available),
    };
    assert!(row_name.ends_with(&tail), "{row_name:?} ends with {tail:?}");
    let before = version_of(vcx, id);
    press_key(vcx, "alt-enter");
    settle(vcx, "the fix lands", |vcx| text_of(vcx, id) == NULL_FIXED);
    assert!(version_of(vcx, id) > before);
    assert_eq!(announced(vcx, id).as_deref(), Some(w.applied));
    let list = vcx.cx.update(|cx| problems::list_focus(id, cx));
    assert_focus_on(vcx, "the problems list", &list);
    let editor = editor_of(vcx, id);
    in_window(vcx, |window, cx| {
        editor.update(cx, |e, cx| {
            assert!(e.run_command("editor.undo", window, cx))
        });
    });
    vcx.run_until_parked();
    assert_eq!(text_of(vcx, id), NULL_SQL, "one undo restores the text");
    stop_core_runtime_test(cx);
}

#[gpui::test]
fn lint_fix_applies_from_the_problems_list_in_english(cx: &mut TestAppContext) {
    problems_apply(cx, &EN);
}

#[gpui::test]
fn lint_fix_applies_from_the_problems_list_in_turkish(cx: &mut TestAppContext) {
    problems_apply(cx, &TR);
}

// ---- Unsafe fixes -----------------------------------------------------------------------------

/// The unused CTE's fix is `Unsafe`: the drawn item carries no fix, the card has no button,
/// the Problems row has none, and Alt+Enter on it changes nothing.
#[gpui::test]
fn an_unsafe_fix_offers_no_apply(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx, "en");
    set_text(vcx, id, CTE_SQL);
    let d = wait_drawn(vcx, id, CTE_RULE);
    assert!(d.fixes.is_empty(), "{d:?}");
    show_info_at(vcx, id, d.range.start + 1);
    assert_eq!(card_action(vcx, id), None, "no Apply fix in the card");
    let row = select_problem(vcx, id, CTE_RULE);
    assert!(row.fixes.is_empty());
    assert!(
        !buttons(vcx)
            .iter()
            .any(|b| b == EN.problems_apply || b.starts_with(EN.apply_named)),
        "no Apply fix in the list"
    );
    assert!(
        !declared(vcx, Role::ListItem)
            .iter()
            .any(|n| n.contains(EN.fix_available)),
        "the row says no fix is there"
    );
    press_key(vcx, "alt-enter");
    assert_eq!(after_a_while(vcx, id), CTE_SQL);
    stop_core_runtime_test(cx);
}

// ---- stale fixes ------------------------------------------------------------------------------

/// A fix belongs to the version it was offered at. After an edit, the old fix is refused
/// (nothing changes, through the editor's Apply path too); the new version's fix applies, and
/// its own edit moves the version on, so the same fix asked again is refused.
#[gpui::test]
fn a_stale_fix_is_refused(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx, "en");
    set_text(vcx, id, NULL_SQL);
    let old = wait_drawn(vcx, id, NULL_RULE).fixes[0];
    // An edit after the line: the fix of the older version is refused.
    let edited = format!("{NULL_SQL}\n-- edited");
    let editor = editor_of(vcx, id);
    vcx.cx
        .update(|cx| editor.update(cx, |e, cx| e.set_text(&edited, cx)));
    assert_eq!(ask_fix(vcx, id, old), FixOutcome::Refused(Refusal::Stale));
    vcx.cx.update(|cx| {
        editor.update(cx, |e, cx| {
            e.apply_fix(old, cx);
        })
    });
    assert_eq!(
        after_a_while(vcx, id),
        edited,
        "the old fix is never applied"
    );
    // The new version's fix (a new id) applies.
    settle(vcx, "the edited version's fix", |vcx| {
        drawn(vcx, id, NULL_RULE).is_some_and(|d| d.fixes.first().is_some_and(|f| *f != old))
    });
    let new = drawn(vcx, id, NULL_RULE).expect("drawn").fixes[0];
    let before = version_of(vcx, id);
    vcx.cx.update(|cx| {
        editor.update(cx, |e, cx| {
            e.apply_fix(new, cx);
        })
    });
    let fixed = format!("{NULL_FIXED}\n-- edited");
    settle(vcx, "the fix lands", |vcx| text_of(vcx, id) == fixed);
    // Its own edit moved the version on: the same fix again is stale.
    assert!(version_of(vcx, id) > before);
    assert_eq!(ask_fix(vcx, id, new), FixOutcome::Refused(Refusal::Stale));
    vcx.cx.update(|cx| {
        editor.update(cx, |e, cx| {
            e.apply_fix(new, cx);
        })
    });
    assert_eq!(after_a_while(vcx, id), fixed);
    stop_core_runtime_test(cx);
}

// ---- the service's diagnostics are the editor's ------------------------------------------------

/// `LanguageService::diagnostics` answers the items the editor draws (Fluent messages, the
/// fix ids), and none at a version that is not the editor's.
#[gpui::test]
fn the_service_diagnostics_are_what_the_editor_draws(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx, "en");
    set_text(vcx, id, NULL_SQL);
    let d = wait_drawn(vcx, id, NULL_RULE);
    let svc = service_of(vcx, id);
    let editor = editor_of(vcx, id);
    let doc = vcx.cx.read(|cx| editor.read(cx).doc());
    let version = version_of(vcx, id);
    let items = LanguageService::diagnostics(&*svc, doc, version, 0..NULL_SQL.len());
    let same = items
        .iter()
        .find(|i| i.code.as_deref() == Some(NULL_RULE))
        .expect("answered");
    assert_eq!(same.message, d.message);
    // ## m5-t39x-fr1 (M4): the exact Fluent message; no item says a raw id.
    assert_eq!(plain(&same.message), EN.null_message);
    assert_eq!(same.fixes, d.fixes);
    assert!(
        items
            .iter()
            .all(|i| !i.message.starts_with("hv-") && !i.message.starts_with("lint.")),
        "no raw ids: {items:?}"
    );
    assert!(LanguageService::diagnostics(&*svc, doc, version + 1, 0..NULL_SQL.len()).is_empty());
    stop_core_runtime_test(cx);
}

// ---- fix round 1 ------------------------------------------------------------------------------

// ## m5-t39x-fr1 (I1)
/// A click on a row's Apply fix is the button's: the fix lands, the list keeps the focus (the
/// press took it onto the button's own handle; it goes back), and the row's own click (reveal
/// the problem, focus the editor) does not run, so the caret stays where it was. The fix is
/// announced.
#[gpui::test]
fn a_click_on_apply_fix_keeps_the_list_focused(cx: &mut TestAppContext) {
    let (vcx, id) = pg_console(cx, "en");
    set_text(vcx, id, NULL_SQL);
    wait_drawn(vcx, id, NULL_RULE);
    select_problem(vcx, id, NULL_RULE);
    let editor = editor_of(vcx, id);
    vcx.cx
        .update(|cx| editor.update(cx, |e, cx| e.select_range(0..0, cx)));
    vcx.cx.update(|cx| cx.refresh_windows());
    vcx.run_until_parked();
    let list = vcx.cx.update(|cx| problems::list_focus(id, cx));
    assert_focus_on(vcx, "the problems list", &list);
    let selector: &'static str = (0..32)
        .map(|ix| &*Box::leak(format!("problems-apply-{ix}").into_boxed_str()))
        .find(|s| vcx.debug_bounds(s).is_some())
        .expect("a row draws Apply fix");
    click(vcx, selector);
    settle(vcx, "the fix lands", |vcx| text_of(vcx, id) == NULL_FIXED);
    assert_focus_on(vcx, "the problems list", &list);
    let caret = vcx
        .cx
        .read(|cx| editor.read(cx).snapshot().selection.main().head);
    assert_eq!(caret, 0, "the row's click did not reveal the problem");
    assert_eq!(announced(vcx, id).as_deref(), Some(EN.applied));
    stop_core_runtime_test(cx);
}
