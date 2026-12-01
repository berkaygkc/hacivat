mod support;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    App, Context, Entity, IntoElement, ParentElement, Render, TestAppContext, VisualTestContext,
    Window,
};
use hacivat_ui::button::ButtonKind;
use hacivat_ui::dialog::{Dialog, DialogButton, DialogEvent, DialogSize, DialogSpec};
use hacivat_ui::text::TextFn;
use hacivat_ui_core::theme::{Theme, ThemeMode};

pub type Events = Rc<RefCell<Vec<DialogEvent>>>;

struct DialogHost {
    dialog: Entity<Dialog>,
}

impl Render for DialogHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().child(self.dialog.clone())
    }
}

fn text(s: &'static str) -> TextFn {
    Rc::new(move |_: &App| s.into())
}

pub fn spec_two_buttons(cancel: usize, primary: usize) -> DialogSpec {
    spec_titled("Delete?", &["Cancel", "Delete"], cancel, primary)
}

pub fn spec_titled(
    title: &'static str,
    labels: &[&'static str],
    cancel: usize,
    primary: usize,
) -> DialogSpec {
    DialogSpec {
        title: text(title),
        body: text("This cannot be undone."),
        buttons: labels
            .iter()
            .map(|l| DialogButton {
                label: text(l),
                kind: ButtonKind::Default,
                accesskey: None,
                english_accesskey: None,
            })
            .collect(),
        cancel,
        primary,
        size: DialogSize::Standard,
    }
}

pub fn open_test_dialog(
    cx: &mut TestAppContext,
    spec: DialogSpec,
) -> (Entity<Dialog>, &mut VisualTestContext, Events) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let events: Events = Rc::default();
    let sink = events.clone();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let dialog = Dialog::new(spec, window, cx);
        cx.subscribe(&dialog, move |_, _, event: &DialogEvent, _| {
            sink.borrow_mut().push(*event)
        })
        .detach();
        DialogHost { dialog }
    });
    let dialog = host.read_with(vcx, |h, _| h.dialog.clone());
    (dialog, vcx, events)
}

/// Enter down and up, as a keyboard sends it: GPUI turns a clean down-and-up on a focused button
/// into a click, which must not press the button a second time.
fn press_enter(vcx: &mut VisualTestContext) {
    vcx.simulate_keystrokes("enter");
    release_enter(vcx);
}

fn release_enter(vcx: &mut VisualTestContext) {
    vcx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    vcx.run_until_parked();
}

fn focused_button(d: &Entity<Dialog>, vcx: &mut VisualTestContext) -> Option<usize> {
    let d = d.clone();
    vcx.update(|window, cx| d.read(cx).focused_button(window))
}

#[gpui::test]
fn dialog_traps_focus_and_escape_cancels(cx: &mut TestAppContext) {
    let (d, vcx, events) = open_test_dialog(cx, spec_two_buttons(0, 1));
    assert_eq!(focused_button(&d, vcx), Some(1));
    vcx.simulate_keystrokes("tab");
    assert_eq!(focused_button(&d, vcx), Some(0));
    vcx.simulate_keystrokes("tab");
    assert_eq!(focused_button(&d, vcx), Some(1));
    vcx.simulate_keystrokes("shift-tab shift-tab shift-tab");
    assert_eq!(focused_button(&d, vcx), Some(0));
    vcx.simulate_keystrokes("escape");
    assert_eq!(events.take(), vec![DialogEvent::Cancelled]);
}

#[gpui::test]
fn dialog_enter_presses_primary(cx: &mut TestAppContext) {
    let (_, vcx, events) = open_test_dialog(cx, spec_two_buttons(0, 1));
    press_enter(vcx);
    assert_eq!(events.take(), vec![DialogEvent::Pressed(1)]);
}

#[gpui::test]
fn enter_presses_the_focused_button_not_a_hidden_default(cx: &mut TestAppContext) {
    let (_, vcx, events) = open_test_dialog(cx, spec_two_buttons(0, 1));
    vcx.simulate_keystrokes("tab");
    press_enter(vcx);
    assert_eq!(events.take(), vec![DialogEvent::Pressed(0)]);
}

#[gpui::test]
fn alt_access_key_presses_its_button_when_enabled(cx: &mut TestAppContext) {
    let (d, vcx, events) = open_test_dialog(cx, spec_two_buttons(0, 1));
    d.update(vcx, |d, _| d.set_access_keys(true));
    vcx.simulate_keystrokes("alt-c");
    assert_eq!(events.take(), vec![DialogEvent::Pressed(0)]);
    vcx.simulate_keystrokes("alt-d");
    assert_eq!(events.take(), vec![DialogEvent::Pressed(1)]);
    d.update(vcx, |d, _| d.set_access_keys(false));
    vcx.simulate_keystrokes("alt-c");
    assert_eq!(events.take(), vec![]);
}

fn danger_spec() -> DialogSpec {
    let mut spec = spec_two_buttons(0, 1);
    spec.buttons[1].kind = ButtonKind::Danger;
    spec
}

#[gpui::test]
fn a_danger_primary_does_not_get_the_initial_focus(cx: &mut TestAppContext) {
    let (d, vcx, events) = open_test_dialog(cx, danger_spec());
    assert_eq!(focused_button(&d, vcx), Some(0), "focus starts on cancel");
    press_enter(vcx);
    assert_eq!(events.take(), vec![DialogEvent::Pressed(0)]);
}

#[gpui::test]
fn a_held_or_modified_enter_presses_nothing(cx: &mut TestAppContext) {
    let (_, vcx, events) = open_test_dialog(cx, spec_two_buttons(0, 1));
    vcx.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    release_enter(vcx);
    assert_eq!(events.take(), vec![]);
    vcx.simulate_keystrokes("shift-enter");
    vcx.simulate_keystrokes("cmd-enter");
    assert_eq!(events.take(), vec![]);
    press_enter(vcx);
    assert_eq!(events.take(), vec![DialogEvent::Pressed(1)]);
}

#[gpui::test]
#[should_panic(expected = "at least one button")]
fn a_dialog_without_buttons_trips_the_debug_assertion(cx: &mut TestAppContext) {
    let _ = open_test_dialog(cx, spec_titled("Empty", &[], 0, 0));
}

#[gpui::test]
fn turkic_alt_keys_fold_dotted_and_dotless_i(cx: &mut TestAppContext) {
    use hacivat_ui::accesskey::AccessKeyLocale;
    let (d, vcx, events) = open_test_dialog(cx, spec_titled("T", &["İptal", "Tamam"], 0, 1));
    d.update(vcx, |d, _| d.set_access_keys(true));
    vcx.update(|_, cx| cx.set_global(AccessKeyLocale { turkic: true }));
    vcx.simulate_keystrokes("alt-i");
    assert_eq!(events.take(), vec![DialogEvent::Pressed(0)]);
    vcx.update(|_, cx| cx.set_global(AccessKeyLocale { turkic: false }));
    vcx.simulate_keystrokes("alt-i");
    assert_eq!(events.take(), vec![], "İ is exact outside Turkic locales");
}

#[gpui::test]
fn turkic_mode_still_matches_ordinary_letters_in_a_dialog(cx: &mut TestAppContext) {
    use hacivat_ui::accesskey::AccessKeyLocale;
    let (d, vcx, events) = open_test_dialog(cx, spec_titled("T", &["Çık", "Save"], 0, 1));
    d.update(vcx, |d, _| d.set_access_keys(true));
    for turkic in [false, true] {
        vcx.update(|_, cx| cx.set_global(AccessKeyLocale { turkic }));
        vcx.simulate_keystrokes("alt-ç");
        assert_eq!(
            events.take(),
            vec![DialogEvent::Pressed(0)],
            "turkic={turkic}"
        );
        vcx.simulate_keystrokes("alt-s");
        assert_eq!(
            events.take(),
            vec![DialogEvent::Pressed(1)],
            "turkic={turkic}"
        );
    }
}

#[gpui::test]
fn info_matches_i_only_outside_turkic_mode(cx: &mut TestAppContext) {
    use hacivat_ui::accesskey::AccessKeyLocale;
    let (d, vcx, events) = open_test_dialog(cx, spec_titled("T", &["Info", "Tamam"], 0, 1));
    d.update(vcx, |d, _| d.set_access_keys(true));
    vcx.update(|_, cx| cx.set_global(AccessKeyLocale { turkic: false }));
    vcx.simulate_keystrokes("alt-i");
    assert_eq!(events.take(), vec![DialogEvent::Pressed(0)]);
    vcx.update(|_, cx| cx.set_global(AccessKeyLocale { turkic: true }));
    vcx.simulate_keystrokes("alt-i");
    assert_eq!(events.take(), vec![]);
}

#[gpui::test]
fn dotless_i_selects_isik_in_turkic_mode(cx: &mut TestAppContext) {
    use hacivat_ui::accesskey::AccessKeyLocale;
    let (d, vcx, events) = open_test_dialog(cx, spec_titled("T", &["Işık", "Tamam"], 0, 1));
    d.update(vcx, |d, _| d.set_access_keys(true));
    vcx.update(|_, cx| cx.set_global(AccessKeyLocale { turkic: true }));
    vcx.simulate_keystrokes("alt-ı");
    assert_eq!(events.take(), vec![DialogEvent::Pressed(0)]);
}

#[gpui::test]
fn clicking_a_button_presses_it(cx: &mut TestAppContext) {
    let (_, vcx, events) = open_test_dialog(cx, spec_two_buttons(0, 1));
    let cancel = vcx.debug_bounds("button-dialog-button-0").unwrap();
    vcx.simulate_click(cancel.center(), gpui::Modifiers::none());
    assert_eq!(events.take(), vec![DialogEvent::Pressed(0)]);
}

// ---- ## m4b-demofix-7 fix round 1 (I2): a dialog's scrolling part follows and reveals ---------

/// A 200 px tall card whose `dialog_scroll` holds 20 buttons, then a disclosure with a tall
/// content.
struct ScrollProbe {
    buttons: Vec<gpui::FocusHandle>,
    open: Rc<std::cell::Cell<bool>>,
}

impl Render for ScrollProbe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui::{InteractiveElement as _, Styled as _, px};
        let open = self.open.clone();
        let me = cx.entity().downgrade();
        let content = gpui::div()
            .flex()
            .flex_col()
            .children(self.buttons.iter().enumerate().map(|(i, h)| {
                hacivat_ui::button::Button::new(
                    ("probe-b", i),
                    gpui::SharedString::from(format!("Button {i}")),
                )
                .focus_handle(h.clone())
            }))
            .child(
                hacivat_ui::disclosure::Disclosure::new("probe-section", "Section".into())
                    .open(open.get())
                    .on_toggle(move |now, _, cx| {
                        open.set(now);
                        let _ = me.update(cx, |_, cx| cx.notify());
                    })
                    .content(
                        gpui::div()
                            .debug_selector(|| "probe-section-content".to_string())
                            .h(px(120.0))
                            .into_any_element(),
                    ),
            );
        gpui::div()
            .w(px(320.0))
            .h(px(200.0))
            .flex()
            .flex_col()
            .child(hacivat_ui::dialog::dialog_scroll("probe-scroll", content))
    }
}

fn open_scroll_probe(cx: &mut TestAppContext) -> (Entity<ScrollProbe>, &mut VisualTestContext) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let (view, vcx) = cx.add_window_view(|_, cx| ScrollProbe {
        buttons: (0..20).map(|_| cx.focus_handle()).collect(),
        open: Rc::default(),
    });
    vcx.simulate_resize(gpui::size(gpui::px(800.0), gpui::px(600.0)));
    vcx.run_until_parked();
    (view, vcx)
}

fn shows(outer: gpui::Bounds<gpui::Pixels>, inner: gpui::Bounds<gpui::Pixels>) -> bool {
    inner.top() >= outer.top() - gpui::px(0.5) && inner.bottom() <= outer.bottom() + gpui::px(0.5)
}

/// A control the focus moves to below the fold of a `dialog_scroll` is scrolled into view.
#[gpui::test]
fn a_dialog_scroll_follows_the_focus(cx: &mut TestAppContext) {
    let (view, vcx) = open_scroll_probe(cx);
    let target = view.read_with(vcx, |v, _| v.buttons[15].clone());
    vcx.update(|window, cx| window.focus(&target, cx));
    vcx.run_until_parked();
    // ## m4b-refresh-fix: the scroll's frame, delivered as the platform does (never forced).
    assert!(
        support::next_frame(vcx) > 0,
        "the scroll asked for no frame"
    );
    let scroll = vcx.debug_bounds("probe-scroll").expect("the scroll part");
    let button = vcx.debug_bounds("button-probe-b-15").expect("the button");
    assert!(shows(scroll, button), "{button:?} in {scroll:?}");
}

/// A section opened inside a `dialog_scroll` is brought into view by the least scroll.
#[gpui::test]
fn a_dialog_scroll_shows_a_section_just_opened(cx: &mut TestAppContext) {
    let (_, vcx) = open_scroll_probe(cx);
    // Scroll until the section's row shows, as a user would, then open it.
    let scroll = vcx.debug_bounds("probe-scroll").expect("the scroll part");
    for _ in 0..40 {
        let row = vcx
            .debug_bounds("disclosure-probe-section")
            .expect("the row");
        if shows(scroll, row) {
            break;
        }
        vcx.simulate_event(gpui::ScrollEvent {
            position: scroll.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-40.0))),
            ..Default::default()
        });
        vcx.run_until_parked();
    }
    let row = vcx
        .debug_bounds("disclosure-probe-section")
        .expect("the row");
    assert!(shows(scroll, row));
    vcx.simulate_click(row.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    // ## m4b-refresh-fix: the reveal's frame, delivered as the platform does (never forced).
    assert!(
        support::next_frame(vcx) > 0,
        "the reveal asked for no frame"
    );
    let content = vcx
        .debug_bounds("probe-section-content")
        .expect("the section's content");
    assert!(shows(scroll, content), "{content:?} in {scroll:?}");
}
