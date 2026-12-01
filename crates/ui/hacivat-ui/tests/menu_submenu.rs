//! ## xtb-t3-submenu: a `PopupMenu` row that opens a submenu beside it (the explorer's
//! "New ▸"), inside the same menu entity: → opens it, ← and Escape close only it, a choice in
//! it is the parent's, its side is decided once.

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Entity, Focusable as _, IntoElement, TestAppContext, VisualTestContext, point, px};
use hacivat_ui::menu::{MenuItemSpec, PopupMenu, PopupMenuEvent};
use hacivat_ui::text::TextFn;
use hacivat_ui_core::gpui_surface::{ParentElement, Styled, div, size};
use hacivat_ui_core::theme::{Theme, ThemeMode};

struct MenuHost(Entity<PopupMenu>);

impl gpui::Render for MenuHost {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn label(s: &'static str) -> TextFn {
    Rc::new(move |_| s.into())
}

/// `[A, New ▸ [X, Y], B]` at `x`, with the events it emits.
fn open_at(
    cx: &mut TestAppContext,
    x: f32,
    children: Vec<MenuItemSpec>,
) -> (
    Entity<PopupMenu>,
    &mut VisualTestContext,
    Rc<RefCell<Vec<PopupMenuEvent>>>,
) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let events = Rc::new(RefCell::new(Vec::<PopupMenuEvent>::new()));
    let sink = events.clone();
    let (host, vcx) = cx.add_window_view(move |window, cx| {
        let menu = PopupMenu::new(
            point(px(x), px(10.)),
            vec![
                MenuItemSpec::new(label("A"), "a"),
                MenuItemSpec::submenu(label("New"), children.clone()),
                MenuItemSpec::new(label("B"), "b"),
            ],
            window,
            cx,
        );
        cx.subscribe(&menu, move |_, _, event: &PopupMenuEvent, _| {
            sink.borrow_mut().push(event.clone())
        })
        .detach();
        MenuHost(menu)
    });
    vcx.simulate_resize(size(px(800.), px(600.)));
    vcx.run_until_parked();
    let menu = host.read_with(vcx, |h, _| h.0.clone());
    (menu, vcx, events)
}

fn xy() -> Vec<MenuItemSpec> {
    vec![
        MenuItemSpec::new(label("X"), "x"),
        MenuItemSpec::new(label("Y"), "y"),
    ]
}

fn child(menu: &Entity<PopupMenu>, vcx: &mut VisualTestContext) -> Option<Entity<PopupMenu>> {
    menu.read_with(vcx, |m, _| m.child_menu())
}

#[gpui::test]
fn right_arrow_opens_the_submenu_and_left_returns_to_its_row(cx: &mut TestAppContext) {
    let (menu, vcx, events) = open_at(cx, 10.0, xy());
    vcx.simulate_keystrokes("down");
    assert_eq!(menu.read_with(vcx, |m, _| m.selected()), Some(1));
    vcx.simulate_keystrokes("right");
    let sub = child(&menu, vcx).expect("the submenu opened");
    assert_eq!(sub.read_with(vcx, |m, _| m.selected()), Some(0), "X");
    let focused = vcx.update(|window, cx| sub.focus_handle(cx).is_focused(window));
    assert!(focused, "the submenu has the focus");
    vcx.simulate_keystrokes("left");
    assert!(child(&menu, vcx).is_none(), "← closes it");
    assert_eq!(menu.read_with(vcx, |m, _| m.selected()), Some(1));
    assert!(events.borrow().is_empty(), "the parent stays open");
}

#[gpui::test]
fn choosing_in_the_submenu_emits_chosen_from_the_parent(cx: &mut TestAppContext) {
    let (menu, vcx, events) = open_at(cx, 10.0, xy());
    vcx.simulate_keystrokes("down enter");
    assert!(child(&menu, vcx).is_some(), "Enter opens a submenu row");
    vcx.simulate_keystrokes("down enter");
    assert_eq!(events.take(), [PopupMenuEvent::Chosen("y".into())]);
}

#[gpui::test]
fn escape_in_the_submenu_closes_only_the_submenu(cx: &mut TestAppContext) {
    let (menu, vcx, events) = open_at(cx, 10.0, xy());
    vcx.simulate_keystrokes("down right escape");
    assert!(child(&menu, vcx).is_none());
    assert!(events.borrow().is_empty());
    vcx.simulate_keystrokes("escape");
    assert_eq!(events.take(), [PopupMenuEvent::Dismissed]);
}

#[gpui::test]
fn submenu_flips_left_at_the_window_edge_and_keeps_its_side(cx: &mut TestAppContext) {
    let (menu, vcx, _) = open_at(cx, 10.0, xy());
    vcx.simulate_keystrokes("down right");
    assert_eq!(menu.read_with(vcx, |m, _| m.child_on_left()), Some(false));
    // Near the right edge it opens on the left, and stays there across frames.
    let (menu, vcx, _) = open_at(cx, 560.0, xy());
    vcx.simulate_keystrokes("down right");
    assert_eq!(menu.read_with(vcx, |m, _| m.child_on_left()), Some(true));
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
    assert_eq!(menu.read_with(vcx, |m, _| m.child_on_left()), Some(true));
}

#[gpui::test]
fn submenu_row_with_no_selectable_child_is_disabled(cx: &mut TestAppContext) {
    let row = MenuItemSpec::submenu(
        label("New"),
        vec![MenuItemSpec::new(label("X"), "x").disabled(true)],
    );
    assert!(row.disabled);
    assert!(!MenuItemSpec::submenu(label("New"), xy()).disabled);
    let (menu, vcx, _) = open_at(
        cx,
        10.0,
        vec![MenuItemSpec::new(label("X"), "x").disabled(true)],
    );
    vcx.simulate_keystrokes("down");
    assert_eq!(
        menu.read_with(vcx, |m, _| m.selected()),
        Some(2),
        "the disabled row is skipped"
    );
    vcx.simulate_keystrokes("right");
    assert!(child(&menu, vcx).is_none());
}

#[gpui::test]
fn a_click_on_the_submenu_row_opens_it(cx: &mut TestAppContext) {
    let (menu, vcx, events) = open_at(cx, 10.0, xy());
    let row = vcx.debug_bounds("menu-item-1").expect("the row");
    vcx.simulate_click(row.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(child(&menu, vcx).is_some(), "open");
    assert!(events.borrow().is_empty());
    assert!(
        vcx.debug_bounds("menu-item-submenu-1").is_some(),
        "the chevron"
    );
}
