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
    assert_eq!(
        menu.read_with(vcx, |m, _| m.selected()),
        None,
        "no highlight yet"
    );
    vcx.simulate_keystrokes("down down");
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
    vcx.simulate_keystrokes("down down enter");
    assert!(child(&menu, vcx).is_some(), "Enter opens a submenu row");
    vcx.simulate_keystrokes("down enter");
    assert_eq!(events.take(), [PopupMenuEvent::Chosen("y".into())]);
}

#[gpui::test]
fn escape_in_the_submenu_closes_only_the_submenu(cx: &mut TestAppContext) {
    let (menu, vcx, events) = open_at(cx, 10.0, xy());
    vcx.simulate_keystrokes("down down right escape");
    assert!(child(&menu, vcx).is_none());
    assert!(events.borrow().is_empty());
    vcx.simulate_keystrokes("escape");
    assert_eq!(events.take(), [PopupMenuEvent::Dismissed]);
}

#[gpui::test]
fn submenu_flips_left_at_the_window_edge_and_keeps_its_side(cx: &mut TestAppContext) {
    let (menu, vcx, _) = open_at(cx, 10.0, xy());
    vcx.simulate_keystrokes("down down right");
    frames(vcx);
    assert_eq!(menu.read_with(vcx, |m, _| m.child_on_left()), Some(false));
    // Near the right edge it opens on the left (decided from its measured width, xtb-fr1
    // m5), and stays there across frames.
    let (menu, vcx, _) = open_at(cx, 560.0, xy());
    vcx.simulate_keystrokes("down down right");
    frames(vcx);
    assert_eq!(menu.read_with(vcx, |m, _| m.child_on_left()), Some(true));
    frames(vcx);
    assert_eq!(menu.read_with(vcx, |m, _| m.child_on_left()), Some(true));
}

/// Delivers the frames the platform's frame source would (a submenu's side is decided on its
/// first one). ## m4b-explorer-2 (item 3): never a forced `window.refresh()`, which hid that
/// the app drew no second frame (GPUI drops a refresh asked for while it draws).
fn frames(vcx: &mut VisualTestContext) {
    for _ in 0..3 {
        vcx.update(|window, cx| window.simulate_next_frame(cx));
        vcx.run_until_parked();
    }
}

fn parent_focused(menu: &Entity<PopupMenu>, vcx: &mut VisualTestContext) -> bool {
    vcx.update(|window, cx| menu.focus_handle(cx).is_focused(window))
}

/// Rests the pointer on row 1 (New ▸) until its submenu opens.
fn hover_open(menu: &Entity<PopupMenu>, vcx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    let row = vcx.debug_bounds("menu-item-1").expect("the New row");
    vcx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(child(menu, vcx).is_none(), "not before the pointer rests");
    vcx.executor()
        .advance_clock(PopupMenu::HOVER_OPEN + std::time::Duration::from_millis(10));
    vcx.run_until_parked();
    frames(vcx);
    assert!(child(menu, vcx).is_some(), "open after the rest");
    row
}

// ## xtb-fr1 (I4): hover intent.

#[gpui::test]
fn hover_opens_the_submenu_without_taking_the_focus(cx: &mut TestAppContext) {
    let (menu, vcx, _) = open_at(cx, 10.0, xy());
    hover_open(&menu, vcx);
    assert!(parent_focused(&menu, vcx), "the focus stays in the menu");
    // ↓ moves the menu's own highlight; the pointer's submenu closes.
    vcx.simulate_keystrokes("down");
    assert_eq!(menu.read_with(vcx, |m, _| m.selected()), Some(2));
    assert!(child(&menu, vcx).is_none());
    assert!(parent_focused(&menu, vcx));
}

#[gpui::test]
fn right_after_a_hover_open_moves_the_focus_into_it(cx: &mut TestAppContext) {
    let (menu, vcx, events) = open_at(cx, 10.0, xy());
    hover_open(&menu, vcx);
    vcx.simulate_keystrokes("right");
    let sub = child(&menu, vcx).expect("still open");
    assert!(vcx.update(|window, cx| sub.focus_handle(cx).is_focused(window)));
    vcx.simulate_keystrokes("down enter");
    assert_eq!(events.take(), [PopupMenuEvent::Chosen("y".into())]);
}

#[gpui::test]
fn a_diagonal_move_into_the_submenu_keeps_it_open(cx: &mut TestAppContext) {
    let (menu, vcx, _) = open_at(cx, 10.0, xy());
    let row = hover_open(&menu, vcx);
    // Across row B (below New) on the way to the submenu, then into it.
    let b = vcx.debug_bounds("menu-item-2").expect("row B");
    vcx.simulate_mouse_move(
        gpui::point(b.right() - px(4.0), b.top() + px(2.0)),
        None,
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    vcx.simulate_mouse_move(
        gpui::point(row.right() + px(40.0), row.center().y + px(4.0)),
        None,
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.executor().advance_clock(PopupMenu::HOVER_CLOSE * 2);
    vcx.run_until_parked();
    assert!(child(&menu, vcx).is_some(), "it stays open");
    assert_eq!(
        menu.read_with(vcx, |m, _| m.selected()),
        Some(1),
        "back on New"
    );
}

#[gpui::test]
fn resting_on_another_row_closes_the_submenu(cx: &mut TestAppContext) {
    let (menu, vcx, _) = open_at(cx, 10.0, xy());
    hover_open(&menu, vcx);
    let b = vcx.debug_bounds("menu-item-2").expect("row B");
    vcx.simulate_mouse_move(b.center(), None, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.executor().advance_clock(PopupMenu::HOVER_CLOSE * 2);
    vcx.run_until_parked();
    assert!(child(&menu, vcx).is_none());
}

#[gpui::test]
fn a_click_outside_closes_both_menus(cx: &mut TestAppContext) {
    let (menu, vcx, events) = open_at(cx, 10.0, xy());
    vcx.simulate_keystrokes("down down right");
    frames(vcx);
    assert!(child(&menu, vcx).is_some());
    vcx.simulate_click(gpui::point(px(700.0), px(500.0)), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(child(&menu, vcx).is_none());
    assert_eq!(events.take(), [PopupMenuEvent::Dismissed]);
}

#[gpui::test]
fn a_disabled_submenu_row_says_why(cx: &mut TestAppContext) {
    let row = MenuItemSpec::submenu(
        label("New"),
        vec![
            MenuItemSpec::new(label("X"), "x")
                .disabled(true)
                .hint(label("Not now")),
        ],
    );
    assert!(row.disabled);
    let hint = cx.update(|cx| row.hint.as_ref().map(|h| h(cx)));
    assert_eq!(hint.as_deref(), Some("Not now"));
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
    vcx.simulate_keystrokes("down down");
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

// ## xtb-fr2 (I1): two submenu rows next to each other.

/// `[A ▸ [X, Y], B ▸ [P, Q], C]`, with A's submenu opened by the pointer's rest.
fn two_submenus(
    cx: &mut TestAppContext,
) -> (
    Entity<PopupMenu>,
    &mut VisualTestContext,
    gpui::Bounds<gpui::Pixels>,
    Entity<PopupMenu>,
) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let (host, vcx) = cx.add_window_view(|window, cx| {
        MenuHost(PopupMenu::new(
            point(px(10.), px(10.)),
            vec![
                MenuItemSpec::submenu(label("A"), xy()),
                MenuItemSpec::submenu(
                    label("B"),
                    vec![
                        MenuItemSpec::new(label("P"), "p"),
                        MenuItemSpec::new(label("Q"), "q"),
                    ],
                ),
                MenuItemSpec::new(label("C"), "c"),
            ],
            window,
            cx,
        ))
    });
    vcx.simulate_resize(size(px(800.), px(600.)));
    vcx.run_until_parked();
    let menu = host.read_with(vcx, |h, _| h.0.clone());
    let a = vcx.debug_bounds("menu-item-0").expect("row A");
    vcx.simulate_mouse_move(a.center(), None, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.executor()
        .advance_clock(PopupMenu::HOVER_OPEN + std::time::Duration::from_millis(10));
    vcx.run_until_parked();
    frames(vcx);
    let sub_a = child(&menu, vcx).expect("A's submenu opened");
    (menu, vcx, a, sub_a)
}

#[gpui::test]
fn a_diagonal_across_the_next_submenu_row_keeps_the_first_open(cx: &mut TestAppContext) {
    let (menu, vcx, a, sub_a) = two_submenus(cx);
    // Across B's right end (resting there under the opening delay), then into A's submenu.
    let b = vcx.debug_bounds("menu-item-1").expect("row B");
    vcx.simulate_mouse_move(
        point(b.right() - px(4.0), b.center().y),
        None,
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    vcx.simulate_mouse_move(
        point(a.right() + px(40.0), a.center().y + px(4.0)),
        None,
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.executor().advance_clock(PopupMenu::HOVER_CLOSE * 2);
    vcx.run_until_parked();
    assert_eq!(
        child(&menu, vcx),
        Some(sub_a),
        "A's submenu stays; B's never opens"
    );
}

#[gpui::test]
fn back_on_the_open_row_within_the_delay_never_opens_the_other(cx: &mut TestAppContext) {
    let (menu, vcx, a, sub_a) = two_submenus(cx);
    let b = vcx.debug_bounds("menu-item-1").expect("row B");
    vcx.simulate_mouse_move(b.center(), None, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(50));
    vcx.simulate_mouse_move(a.center(), None, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.executor().advance_clock(PopupMenu::HOVER_CLOSE * 2);
    vcx.run_until_parked();
    assert_eq!(
        child(&menu, vcx),
        Some(sub_a),
        "A's submenu stays; B's never opens"
    );
    assert_eq!(menu.read_with(vcx, |m, _| m.selected()), Some(0));
}

// ## m4b-explorer-2 (PO demo 2026-12-01, item 3): the explorer's connection menu as the app
// opens it, through real events only: a right click opens `[New ▸ [X, Y], A, B]` at the
// pointer; frames come only as the platform's frame source delivers them.

/// A surface that opens the menu where it is right-clicked.
struct RightClickHost {
    menu: Option<Entity<PopupMenu>>,
}

impl gpui::Render for RightClickHost {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        use gpui::InteractiveElement as _;
        div()
            .size_full()
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                    this.menu = Some(PopupMenu::new(
                        e.position,
                        vec![
                            MenuItemSpec::submenu(label("New"), xy()),
                            MenuItemSpec::new(label("A"), "a"),
                            MenuItemSpec::new(label("B"), "b"),
                        ],
                        window,
                        cx,
                    ));
                    cx.notify();
                }),
            )
            .children(self.menu.clone())
    }
}

/// Right-clicks at (40, 40) and returns the menu that opened there.
fn right_click_menu(cx: &mut TestAppContext) -> (Entity<PopupMenu>, &mut VisualTestContext) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let (host, vcx) = cx.add_window_view(|_, _| RightClickHost { menu: None });
    vcx.simulate_resize(size(px(800.), px(600.)));
    vcx.run_until_parked();
    let at = point(px(40.), px(40.));
    vcx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    vcx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
    vcx.run_until_parked();
    frames(vcx);
    let menu = host
        .read_with(vcx, |h, _| h.menu.clone())
        .expect("the right click opened the menu");
    (menu, vcx)
}

/// Whether the submenu is open and drawn (its side decided: it is no longer drawn unseen).
fn shown(menu: &Entity<PopupMenu>, vcx: &mut VisualTestContext) -> bool {
    child(menu, vcx).is_some() && menu.read_with(vcx, |m, _| m.child_on_left()).is_some()
}

#[gpui::test]
fn a_right_clicked_menu_highlights_no_row_until_the_pointer_or_a_key(cx: &mut TestAppContext) {
    let (menu, vcx) = right_click_menu(cx);
    assert_eq!(
        menu.read_with(vcx, |m, _| m.selected()),
        None,
        "nothing yet"
    );
    vcx.simulate_keystrokes("down");
    assert_eq!(menu.read_with(vcx, |m, _| m.selected()), Some(0), "↓: New");
    let (menu, vcx) = right_click_menu(cx);
    let a = vcx.debug_bounds("menu-item-1").expect("row A");
    vcx.simulate_mouse_move(a.center(), None, gpui::Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(
        menu.read_with(vcx, |m, _| m.selected()),
        Some(1),
        "the hovered row"
    );
}

#[gpui::test]
fn a_keyboard_opened_menu_highlights_its_first_row(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let (host, vcx) = cx.add_window_view(|_, _| RightClickHost { menu: None });
    vcx.simulate_resize(size(px(800.), px(600.)));
    // Any key first: the menu opens while the keyboard is the last input (Shift+F10).
    vcx.simulate_keystrokes("shift-f10");
    let menu = vcx.update(|window, cx| {
        let menu = PopupMenu::new(point(px(40.), px(40.)), xy(), window, cx);
        host.update(cx, |h, cx| {
            h.menu = Some(menu.clone());
            cx.notify();
        });
        menu
    });
    vcx.run_until_parked();
    assert_eq!(menu.read_with(vcx, |m, _| m.selected()), Some(0));
}

#[gpui::test]
fn resting_on_new_opens_its_submenu_and_keeps_it_open(cx: &mut TestAppContext) {
    let (menu, vcx) = right_click_menu(cx);
    let new = vcx.debug_bounds("menu-item-0").expect("the New row");
    // One move onto New, then the pointer rests: no further event but the frame source.
    vcx.simulate_mouse_move(new.center(), None, gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    vcx.run_until_parked();
    frames(vcx);
    assert!(shown(&menu, vcx), "open and drawn after the rest");
    assert_eq!(menu.read_with(vcx, |m, _| m.selected()), Some(0));
    // Still resting: it stays.
    vcx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    vcx.run_until_parked();
    frames(vcx);
    assert!(shown(&menu, vcx), "still open after a second's rest");
    // The pointer moving inside New's row keeps it too.
    vcx.simulate_mouse_move(
        point(new.right() - px(8.0), new.center().y),
        None,
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.executor().advance_clock(PopupMenu::HOVER_CLOSE * 3);
    vcx.run_until_parked();
    frames(vcx);
    assert!(shown(&menu, vcx), "moving along New keeps it open");
}
