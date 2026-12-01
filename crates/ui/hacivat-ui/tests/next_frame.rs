//! ## m4b-refresh-fix
//!
//! A measure taken while the window draws plans the next frame, and that frame is asked for
//! outside the draw (`hacivat_ui::frame`): GPUI drops a `window.refresh()` asked for while it
//! draws. Each test changes one measured thing, draws the change's frame (planned on the last
//! measure), then delivers frames as the platform does (`support::next_frame`, never a forced
//! refresh) and checks the frame that follows is planned on the new measure. With the old
//! `window.refresh()` no frame follows, and the stale frame stays on screen.

#![allow(
    clippy::disallowed_methods,
    reason = "tests force a frame (a change frame or a read) with `Window::refresh`; the app asks through `hacivat_ui::frame` (m4b-refresh-fix)"
)]

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, InteractiveElement as _, IntoElement, ParentElement, Pixels,
    ScrollDelta, ScrollEvent, SharedString, Styled, TestAppContext, VisualTestContext, anchored,
    div, point, px, size,
};
use hacivat_ui::button::Button;
use hacivat_ui::capsule::{Capsule, CapsuleModel, EnvKind};
use hacivat_ui::settle::AnchorHold;
use hacivat_ui::text::TextRegistry;
use hacivat_ui::titlebar::TitleBar;
use hacivat_ui_core::window::ChromeKind;
use support::{host, next_frame, settle_frames};

fn bounds_of(vcx: &mut VisualTestContext, name: &'static str) -> Bounds<Pixels> {
    vcx.debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} was not drawn"))
}

fn enable_registry(vcx: &mut VisualTestContext) {
    vcx.update(|_, cx| {
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        })
    });
}

/// Every string the last frame drew.
fn texts(vcx: &mut VisualTestContext) -> Vec<SharedString> {
    vcx.read(|cx| {
        cx.global::<TextRegistry>()
            .frame
            .iter()
            .map(|r| r.text.clone())
            .collect()
    })
}

/// Draws the frame of a change made outside the draw (what a model's notify draws in the app).
fn change_frame(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
}

const LONG_NAME: &str = "orders-production-replica-eu-west-1";
const FAILED_LABEL: &str = "Couldn't connect to the server";
const FAILED_RETRY: &str = "Retry the connection";

fn failed_long() -> CapsuleModel {
    CapsuleModel::Failed {
        env: EnvKind::Production,
        env_label: "PRODUCTION".into(),
        label: FAILED_LABEL.into(),
        name: LONG_NAME.into(),
        retry: FAILED_RETRY.into(),
    }
}

// ---- capsule.rs: the capsule's natural width -----------------------------------------------

/// The capsule plans its fit on the natural width the last frame measured; a state whose width
/// changed is refit in the next frame, which the capsule asks for.
#[gpui::test]
fn a_capsule_whose_natural_width_changed_is_refit_in_the_next_frame(cx: &mut TestAppContext) {
    let model = Rc::new(RefCell::new(CapsuleModel::Placeholder {
        label: "No connection".into(),
    }));
    let shown = model.clone();
    let vcx = host(cx, move |_, _| {
        div()
            .p(px(20.0))
            .flex()
            .child(Capsule::new(shown.borrow().clone()).max_width(Some(320.0)))
            .into_any_element()
    });
    vcx.simulate_resize(size(px(1200.0), px(200.0)));
    enable_registry(vcx);
    settle_frames(vcx, 8);

    *model.borrow_mut() = failed_long();
    change_frame(vcx);
    // The change's frame is planned on the placeholder's width: the failure's texts are drawn,
    // cut at the clamp.
    assert!(
        texts(vcx).contains(&FAILED_LABEL.into()),
        "the change's frame is planned on the last width: {:?}",
        texts(vcx)
    );
    assert!(next_frame(vcx) > 0, "the capsule asked for no frame");
    settle_frames(vcx, 8);
    let drawn = texts(vcx);
    for gone in [FAILED_LABEL, FAILED_RETRY] {
        assert!(
            !drawn.contains(&gone.into()),
            "{gone} still drawn: {drawn:?}"
        );
    }
    assert!(
        vcx.debug_bounds("capsule-state").is_some(),
        "no collapsed state glyph"
    );
    let capsule = bounds_of(vcx, "capsule");
    assert!(
        capsule.size.width <= px(320.0 + 0.5),
        "the capsule {capsule:?} is wider than its room"
    );
}

// ---- titlebar.rs: the room beside the capsule ------------------------------------------------

/// A 900 px title bar (the capsule gives way in it) whose brand word and theme button label the
/// test can change.
fn mount_bar(
    cx: &mut TestAppContext,
    brand: Rc<RefCell<SharedString>>,
    theme: Rc<RefCell<SharedString>>,
) -> &mut VisualTestContext {
    let vcx = host(cx, move |_, _| {
        div()
            .w_full()
            .child(
                TitleBar::new(ChromeKind::MacTrafficLights)
                    .brand(brand.borrow().clone())
                    .capsule(Capsule::new(failed_long()))
                    .palette_field("Search".into(), "⌘K".into(), |_, _, _| {})
                    .right(vec![
                        Button::new("theme", theme.borrow().clone()).into_any_element(),
                    ]),
            )
            .into_any_element()
    });
    vcx.simulate_resize(size(px(BAR_W), px(300.0)));
    settle_frames(vcx, 8);
    vcx
}

const BAR_W: f32 = 900.0;

/// Where the theme button ends, from the window's right edge.
fn right_pad(vcx: &mut VisualTestContext) -> f32 {
    BAR_W - f32::from(bounds_of(vcx, "button-theme").right())
}

/// The bar keeps its room: the palette field at least its minimum, the capsule clear of it, the
/// theme button at its place.
fn assert_room_kept(vcx: &mut VisualTestContext, pad: f32, what: &str) {
    let palette = bounds_of(vcx, "palette-field");
    let capsule = bounds_of(vcx, "capsule");
    let theme = bounds_of(vcx, "button-theme");
    assert!(
        palette.size.width >= px(170.0 - 0.5),
        "{what}: the palette field is {palette:?}"
    );
    assert!(
        capsule.right() <= palette.left() + px(0.5),
        "{what}: {capsule:?} runs into {palette:?}"
    );
    assert!(
        (f32::from(theme.right()) - (BAR_W - pad)).abs() <= 0.5,
        "{what}: the theme button moved to {theme:?}"
    );
}

/// Wider trailing controls (a longer theme label): the capsule's room is replanned in the next
/// frame, which the bar asks for (the trailing controls' measure).
#[gpui::test]
fn wider_trailing_controls_replan_the_capsules_room_in_the_next_frame(cx: &mut TestAppContext) {
    let theme = Rc::new(RefCell::new(SharedString::from("Dark")));
    let vcx = mount_bar(cx, Rc::new(RefCell::new("HACIVAT".into())), theme.clone());
    let pad = right_pad(vcx);
    assert_room_kept(vcx, pad, "settled");

    *theme.borrow_mut() = "Dark theme, high contrast and large".into();
    change_frame(vcx);
    assert!(
        right_pad(vcx) < pad - 50.0,
        "the change's frame is planned on the last room"
    );
    assert!(next_frame(vcx) > 0, "the bar asked for no frame");
    settle_frames(vcx, 8);
    assert_room_kept(vcx, pad, "after the next frame");
}

/// A wider brand word moves the capsule's start: its room is replanned in the next frame, which
/// the bar asks for (the capsule's start measure).
#[gpui::test]
fn a_moved_capsule_start_replans_its_room_in_the_next_frame(cx: &mut TestAppContext) {
    let brand = Rc::new(RefCell::new(SharedString::from("HACIVAT")));
    let vcx = mount_bar(cx, brand.clone(), Rc::new(RefCell::new("Dark".into())));
    let pad = right_pad(vcx);
    assert_room_kept(vcx, pad, "settled");

    *brand.borrow_mut() = "HACIVAT DATABASE STUDIO".into();
    change_frame(vcx);
    assert!(
        right_pad(vcx) < pad - 50.0,
        "the change's frame is planned on the last room"
    );
    assert!(next_frame(vcx) > 0, "the bar asked for no frame");
    settle_frames(vcx, 8);
    assert_room_kept(vcx, pad, "after the next frame");
}

// ---- settle.rs: a held popover whose content outgrows its room -------------------------------

/// A popover held at (40, 200) in a 400 x 300 window (100 px of room under it) whose content is
/// `content` px tall, its last 10 px the `tail`.
fn mount_popover(cx: &mut TestAppContext, content: Rc<Cell<f32>>) -> &mut VisualTestContext {
    let hold = AnchorHold::new();
    let vcx = host(cx, move |window, _: &mut App| {
        let surface = div()
            .w(px(120.0))
            .flex()
            .flex_col()
            .child(div().h(px(content.get() - 10.0)))
            .child(div().debug_selector(|| "tail".into()).h(px(10.0)));
        let placed: AnyElement = hold.place(surface, window);
        div()
            .size_full()
            .child(
                anchored()
                    .position(hold.position(point(px(40.0), px(200.0)), window))
                    .snap_to_window()
                    .child(placed),
            )
            .into_any_element()
    });
    vcx.simulate_resize(size(px(400.0), px(300.0)));
    settle_frames(vcx, 8);
    vcx
}

/// Content that grows past the room under a held popover scrolls inside it from the next frame,
/// which the popover asks for (its content's measure).
#[gpui::test]
fn a_held_popover_that_outgrows_its_room_scrolls_from_the_next_frame(cx: &mut TestAppContext) {
    let content = Rc::new(Cell::new(60.0));
    let vcx = mount_popover(cx, content.clone());
    let tail = bounds_of(vcx, "tail");
    assert!(tail.bottom() <= px(300.0), "it fits: {tail:?}");

    content.set(400.0);
    change_frame(vcx);
    assert!(next_frame(vcx) > 0, "the popover asked for no frame");
    settle_frames(vcx, 8);
    // It scrolls: the wheel over it brings its tail up.
    let before = bounds_of(vcx, "tail");
    vcx.simulate_event(ScrollEvent {
        position: point(px(100.0), px(250.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        ..Default::default()
    });
    vcx.run_until_parked();
    let after = bounds_of(vcx, "tail");
    assert!(
        after.top() < before.top() - px(30.0),
        "the content does not scroll: {before:?} then {after:?}"
    );
}
