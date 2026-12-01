//! ## m4b-tabdrag-1 (PO request 2026-11-30): tabs move by the mouse and the keyboard.
//!
//! A middle click closes the tab under the pointer (the close button's path); a press on a tab
//! and a move past the 3 px dead zone drags it: along its strip (the other tabs make way), into
//! another pane's strip, or onto a pane's body, where an edge makes a new split holding the
//! tab (refused where a half would be under 120 px) and the centre moves the tab into that
//! pane. While a target is under the pointer a skeleton preview shows what the drop would do;
//! Esc, or a release outside every target, puts the tab back. Every gesture here is real
//! pointer and key events through the window (`simulate_mouse_*`, `simulate_keystrokes`).

#![allow(
    clippy::disallowed_methods,
    reason = "tests force a frame (a change frame or a read) with `Window::refresh`; the app asks through `hacivat_ui::frame` (m4b-refresh-fix)"
)]

mod support;

use std::time::Duration;

use gpui::{Bounds, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext};
use gpui::{point, px};
use hacivat_app::shell::tab_drag::DropTarget;
use hacivat_ui::panes::{Axis, DropEdge, PaneId, PaneNode, TabId};
use support::*;

// ---- helpers ----------------------------------------------------------------------------------

/// A shell whose one pane holds `n` consoles (tabs 0 to `n` - 1), the last active.
fn shell_with_tabs(cx: &mut TestAppContext, n: u32) -> &'static mut VisualTestContext {
    let vcx = shell(cx, "en");
    for _ in 1..n {
        assert!(run(vcx, "workspace.new_console_tab"));
    }
    vcx.run_until_parked();
    vcx
}

/// The bounds the last frame drew `selector` at.
fn drawn(vcx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    vcx.debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
        .unwrap_or_else(|| panic!("`{selector}` is drawn"))
}

/// Whether the last frame drew `selector`.
fn shown(vcx: &mut VisualTestContext, selector: &str) -> bool {
    vcx.debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
        .is_some()
}

fn tab_at(vcx: &mut VisualTestContext, tab: u32) -> Bounds<Pixels> {
    drawn(vcx, &format!("tab-{tab}"))
}

fn pane_at(vcx: &mut VisualTestContext, pane: u32) -> Bounds<Pixels> {
    drawn(vcx, &format!("pane-{pane}"))
}

/// The tabs of `pane`, in order.
fn tabs_in(vcx: &VisualTestContext, pane: u32) -> Vec<u32> {
    layout(vcx).0.panes[&PaneId(pane)]
        .tabs
        .iter()
        .map(|t| t.0)
        .collect()
}

fn active_in(vcx: &VisualTestContext, pane: u32) -> u32 {
    let tree = layout(vcx).0;
    let p = &tree.panes[&PaneId(pane)];
    p.tabs[p.active].0
}

/// Presses on `from` and moves to each of `path` with the button held (one move per point).
fn press_and_move(vcx: &mut VisualTestContext, from: Point<Pixels>, path: &[Point<Pixels>]) {
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for at in path {
        vcx.simulate_mouse_move(*at, MouseButton::Left, Modifiers::none());
    }
    vcx.run_until_parked();
}

fn release(vcx: &mut VisualTestContext, at: Point<Pixels>) {
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
}

fn target(vcx: &VisualTestContext) -> Option<DropTarget> {
    with_ws(vcx, |ws, _, _| ws.tab_drop_target())
}

fn dragging(vcx: &VisualTestContext) -> bool {
    with_ws(vcx, |ws, _, _| ws.tab_drag_live())
}

/// Nothing of a drag is drawn: no gap, no lifted tab, no preview, no chip.
fn assert_no_drag_drawn(vcx: &mut VisualTestContext, when: &str) {
    for selector in [
        "tab-gap",
        "tab-lifted",
        "tab-drop-preview",
        "tab-drop-preview-fading",
        "tab-drag-chip",
    ] {
        assert!(!shown(vcx, selector), "{when}: `{selector}` is still drawn");
    }
}

// ## m4b-tabdrag-1 fix round 1 (I1)
/// `a` and `b` are the same rectangle, to a pixel.
fn assert_same(a: Bounds<Pixels>, b: Bounds<Pixels>, what: &str) {
    let near = |x: Pixels, y: Pixels| (f32::from(x) - f32::from(y)).abs() <= 1.0;
    assert!(
        near(a.left(), b.left())
            && near(a.top(), b.top())
            && near(a.right(), b.right())
            && near(a.bottom(), b.bottom()),
        "{what}: the preview drew {a:?}, the drop laid out {b:?}"
    );
}

/// The pane `tab` is in.
fn pane_of(vcx: &VisualTestContext, tab: u32) -> u32 {
    layout(vcx).0.find_tab(TabId(tab)).expect("an open tab").0.0
}

/// Releases a drag held over a centre or an edge at `at` and checks the preview drew the
/// panes where the drop lays them out: the new pane (or the centre's target) and an edge's
/// target pane.
fn drop_matches_preview(vcx: &mut VisualTestContext, tab: u32, at: Point<Pixels>, what: &str) {
    let target = target(vcx).expect("a target");
    let new = if shown(vcx, "tab-drop-center") {
        drawn(vcx, "tab-drop-center")
    } else {
        drawn(vcx, "tab-drop-new")
    };
    let kept = shown(vcx, "tab-drop-kept").then(|| drawn(vcx, "tab-drop-kept"));
    release(vcx, at);
    in_window(vcx, |window, _| window.refresh());
    vcx.run_until_parked();
    let landed = pane_of(vcx, tab);
    assert_same(
        new,
        pane_at(vcx, landed),
        &format!("{what}: the tab's pane"),
    );
    if let (Some(kept), DropTarget::Edge { pane, .. }) = (kept, target) {
        assert_same(
            kept,
            pane_at(vcx, pane.0),
            &format!("{what}: the target pane"),
        );
    }
}

/// A point `dx`, `dy` px from `p`.
fn by(p: Point<Pixels>, dx: f32, dy: f32) -> Point<Pixels> {
    point(p.x + px(dx), p.y + px(dy))
}

/// The point at `fx`, `fy` (shares of its width and height) of `pane`'s body (below its strip).
fn in_body(vcx: &mut VisualTestContext, pane: u32, fx: f32, fy: f32) -> Point<Pixels> {
    let b = pane_at(vcx, pane);
    let strip = 30.0;
    let (x, y) = (f32::from(b.left()), f32::from(b.top()) + strip);
    let (w, h) = (f32::from(b.size.width), f32::from(b.size.height) - strip);
    point(px(x + fx * w), px(y + fy * h))
}

// ---- 1. middle click ----------------------------------------------------------------------------

/// A middle click closes the tab under the pointer as its close button would (an inactive tab:
/// the active one stays; the active tab: its left neighbour takes over). A middle click on the
/// strip's empty part, or a left click, closes nothing.
#[gpui::test]
fn a_middle_click_closes_the_tab_under_the_pointer(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    assert_eq!((tabs_in(vcx, 0), active_in(vcx, 0)), (vec![0, 1, 2], 2));
    let middle = |vcx: &mut VisualTestContext, at: Point<Pixels>| {
        vcx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
        vcx.simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
        vcx.run_until_parked();
    };
    let inactive = tab_at(vcx, 0).center();
    middle(vcx, inactive);
    assert_eq!((tabs_in(vcx, 0), active_in(vcx, 0)), (vec![1, 2], 2));
    assert_eq!(tab_count(vcx), 2, "the tab is gone, not only hidden");
    // The strip's empty part, right of the last tab.
    let header = pane_at(vcx, 0);
    let empty = point(header.right() - px(20.0), tab_at(vcx, 2).center().y);
    let last = tab_at(vcx, 2);
    assert!(empty.x > last.right(), "the point is past the last tab");
    middle(vcx, empty);
    assert_eq!(tabs_in(vcx, 0), [1, 2]);
    // The active tab: its left neighbour is active after it (as Cmd+W leaves it).
    let active = tab_at(vcx, 2).center();
    middle(vcx, active);
    assert_eq!((tabs_in(vcx, 0), active_in(vcx, 0)), (vec![1], 1));
}

// ---- 2. reorder ---------------------------------------------------------------------------------

/// A click without moving (or moving under the 3 px dead zone) only activates the tab: no
/// drag starts and nothing moves.
#[gpui::test]
fn a_click_without_moving_only_activates(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    let at = tab_at(vcx, 0).center();
    press_and_move(vcx, at, &[by(at, 2.0, 0.0)]);
    assert!(!dragging(vcx), "inside the dead zone");
    assert_no_drag_drawn(vcx, "inside the dead zone");
    release(vcx, by(at, 2.0, 0.0));
    assert_eq!((tabs_in(vcx, 0), active_in(vcx, 0)), (vec![0, 1, 2], 0));
}

/// Dragging a tab along its strip: the drag starts past the dead zone, the tab is lifted and a
/// gap holding its ghost opens where it would land (the others make way); the chip follows the
/// pointer. The release drops it there, active; the order is saved and comes back after a
/// restart.
#[gpui::test]
fn dragging_a_tab_along_its_strip_reorders_it_and_the_order_survives_a_restart(
    cx: &mut TestAppContext,
) {
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    for _ in 0..2 {
        assert!(run(vcx, "workspace.new_console_tab"));
    }
    vcx.run_until_parked();
    let from = tab_at(vcx, 0).center();
    let past = by(tab_at(vcx, 2).center(), 10.0, 0.0);
    press_and_move(vcx, from, &[by(from, 6.0, 0.0)]);
    assert!(dragging(vcx));
    assert_eq!(
        target(vcx),
        Some(DropTarget::Strip {
            pane: PaneId(0),
            index: 0
        }),
        "a few px along: its own place"
    );
    assert!(shown(vcx, "tab-lifted"));
    assert!(shown(vcx, "tab-gap"));
    assert!(shown(vcx, "tab-drag-chip"));
    assert!(
        !shown(vcx, "tab-drop-preview"),
        "a strip target has no pane preview"
    );
    vcx.simulate_mouse_move(past, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(
        target(vcx),
        Some(DropTarget::Strip {
            pane: PaneId(0),
            index: 2
        })
    );
    // The gap opens after the other two tabs (they slid left to make way).
    vcx.executor().advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    in_window(vcx, |window, _| window.refresh());
    vcx.run_until_parked();
    let gap = drawn(vcx, "tab-gap");
    assert!(gap.left() >= tab_at(vcx, 2).right() - px(1.0), "{gap:?}");
    let chip = drawn(vcx, "tab-drag-chip");
    assert!(
        chip.left() > past.x && chip.top() > past.y,
        "the chip is by the pointer"
    );
    release(vcx, past);
    assert_eq!((tabs_in(vcx, 0), active_in(vcx, 0)), (vec![1, 2, 0], 0));
    assert!(!dragging(vcx));
    assert_no_drag_drawn(vcx, "after the release");
    // Saved with the layout.
    vcx.executor().advance_clock(Duration::from_millis(600));
    vcx.run_until_parked();
    let before = layout(vcx);
    close_all_windows(vcx);
    let vcx2 = shell_at(cx, root.as_path(), "en");
    assert_eq!(layout(vcx2), before);
    assert_eq!(tabs_in(vcx2, 0), [1, 2, 0]);
}

/// Esc during a drag puts everything back: the tab stays where it was, nothing of the drag is
/// drawn, and the release that follows drops nothing.
#[gpui::test]
fn esc_cancels_a_tab_drag(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    let from = tab_at(vcx, 0).center();
    let past = by(tab_at(vcx, 2).center(), 10.0, 0.0);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0), past]);
    assert!(dragging(vcx));
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!dragging(vcx));
    assert_no_drag_drawn(vcx, "after Esc");
    vcx.simulate_mouse_move(by(past, 5.0, 0.0), MouseButton::Left, Modifiers::none());
    release(vcx, by(past, 5.0, 0.0));
    assert_eq!(tabs_in(vcx, 0), [0, 1, 2]);
    assert_no_drag_drawn(vcx, "after the release");
}

/// A release outside every target (over the explorer) cancels: the tab returns to its place
/// (its gap there shows it on the way).
#[gpui::test]
fn a_release_outside_every_target_puts_the_tab_back(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    let from = tab_at(vcx, 1).center();
    let outside = drawn(vcx, "seam-grab-explorer").center();
    let outside = by(outside, -120.0, 0.0);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0), outside]);
    assert!(dragging(vcx));
    assert_eq!(target(vcx), None);
    assert!(shown(vcx, "tab-gap"), "its own place stays open");
    release(vcx, outside);
    assert_eq!(tabs_in(vcx, 0), [0, 1, 2]);
    assert_eq!(layout(vcx).0.panes.len(), 1);
    assert_no_drag_drawn(vcx, "after the release");
}

// ---- 3. other panes -------------------------------------------------------------------------------

/// pane 0 [Console 1] | pane 1 [Console 2, Console 3], pane 1 focused.
fn two_panes(cx: &mut TestAppContext) -> &'static mut VisualTestContext {
    let vcx = shell(cx, "en");
    assert!(run(vcx, "workspace.split_right"));
    assert!(run(vcx, "workspace.new_console_tab"));
    vcx.run_until_parked();
    assert_eq!((tabs_in(vcx, 0), tabs_in(vcx, 1)), (vec![0], vec![1, 2]));
    vcx
}

/// Onto another pane's strip: it lands there at the gap (that strip's tabs make way), active,
/// and that pane gets the focus.
#[gpui::test]
fn a_tab_dropped_on_another_strip_lands_there(cx: &mut TestAppContext) {
    let vcx = two_panes(cx);
    let from = tab_at(vcx, 2).center();
    let before_first = by(tab_at(vcx, 0).center(), -10.0, 0.0);
    press_and_move(vcx, from, &[by(from, -8.0, 0.0), before_first]);
    assert_eq!(
        target(vcx),
        Some(DropTarget::Strip {
            pane: PaneId(0),
            index: 0
        })
    );
    release(vcx, before_first);
    assert_eq!((tabs_in(vcx, 0), tabs_in(vcx, 1)), (vec![2, 0], vec![1]));
    assert_eq!(active_in(vcx, 0), 2);
    assert_eq!(layout(vcx).0.focused, PaneId(0));
    assert_no_drag_drawn(vcx, "after the release");
}

/// The centre of another pane's body moves the tab into it, appended and active; the preview
/// outlines that pane meanwhile. A pane whose last tab leaves closes, and the tree collapses.
#[gpui::test]
fn the_centre_of_another_pane_moves_the_tab_there_and_an_emptied_pane_closes(
    cx: &mut TestAppContext,
) {
    let vcx = two_panes(cx);
    let from = tab_at(vcx, 0).center();
    let centre = in_body(vcx, 1, 0.5, 0.5);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0), centre]);
    assert_eq!(target(vcx), Some(DropTarget::Center { pane: PaneId(1) }));
    assert!(shown(vcx, "tab-drop-preview"));
    assert!(shown(vcx, "tab-drop-center"));
    // ## m4b-tabdrag-1 fix round 1 (I1): pane 0 closes with the drop, so the preview draws pane
    // 1 over the whole editor tile, where the drop lays it out.
    let tile = drawn(vcx, "editor-tile");
    assert_same(drawn(vcx, "tab-drop-center"), tile, "the whole tile");
    // The ghost tab at the end of that pane's strip.
    let gap = drawn(vcx, "tab-gap");
    assert!(pane_at(vcx, 1).contains(&gap.center()), "{gap:?}");
    drop_matches_preview(vcx, 0, centre, "centre, source closing");
    let tree = layout(vcx).0;
    assert_eq!(tree.panes.len(), 1, "pane 0 had no tab left: it closed");
    assert_eq!(tree.root, PaneNode::Leaf(PaneId(1)));
    assert_eq!((tabs_in(vcx, 1), active_in(vcx, 1)), (vec![1, 2, 0], 0));
    assert_no_drag_drawn(vcx, "after the release");
}

/// Each edge of a pane's body makes a new split on that side holding the tab (the preview
/// splits the pane's area at the real, even ratio, the new half the skeleton pane); the source
/// pane keeps its other tab.
#[gpui::test]
fn each_edge_of_a_pane_body_makes_a_split_on_that_side(cx: &mut TestAppContext) {
    for (edge, fx, fy, axis, new_first) in [
        (DropEdge::Left, 0.05, 0.5, Axis::Horizontal, true),
        (DropEdge::Right, 0.95, 0.5, Axis::Horizontal, false),
        (DropEdge::Top, 0.5, 0.05, Axis::Vertical, true),
        (DropEdge::Bottom, 0.5, 0.95, Axis::Vertical, false),
    ] {
        let vcx = shell_with_tabs(cx, 2);
        let pane = pane_at(vcx, 0);
        let from = tab_at(vcx, 1).center();
        let at = in_body(vcx, 0, fx, fy);
        press_and_move(vcx, from, &[by(from, 0.0, 8.0), at]);
        assert_eq!(
            target(vcx),
            Some(DropTarget::Edge {
                pane: PaneId(0),
                edge,
                allowed: true
            }),
            "{edge:?}"
        );
        assert!(shown(vcx, "tab-drop-preview"), "{edge:?}");
        let new = drawn(vcx, "tab-drop-new");
        let kept = drawn(vcx, "tab-drop-kept");
        let half = |b: Bounds<Pixels>| match axis {
            Axis::Horizontal => f32::from(b.size.width),
            Axis::Vertical => f32::from(b.size.height),
        };
        let whole = half(pane);
        assert!(
            (half(new) - 0.5 * whole).abs() <= 1.0 && (half(kept) - 0.5 * whole).abs() <= 1.0,
            "{edge:?}: an even split, {new:?} {kept:?} of {pane:?}"
        );
        let first = match axis {
            Axis::Horizontal => new.left() < kept.left(),
            Axis::Vertical => new.top() < kept.top(),
        };
        assert_eq!(first, new_first, "{edge:?}: the new half's side");
        assert!(!shown(vcx, "tab-gap"), "{edge:?}: the tab leaves its strip");
        drop_matches_preview(vcx, 1, at, &format!("{edge:?}"));
        let tree = layout(vcx).0;
        let PaneNode::Split {
            axis: got,
            ratio,
            a,
            b,
        } = &tree.root
        else {
            panic!("{edge:?}: a split, not {:?}", tree.root);
        };
        assert_eq!((*got, *ratio), (axis, 0.5), "{edge:?}");
        let (new_pane, kept_pane) = if new_first { (a, b) } else { (b, a) };
        let PaneNode::Leaf(new_pane) = **new_pane else {
            panic!("{edge:?}: a leaf");
        };
        assert_eq!(**kept_pane, PaneNode::Leaf(PaneId(0)), "{edge:?}");
        assert_eq!(tabs_in(vcx, new_pane.0), [1], "{edge:?}");
        assert_eq!(tabs_in(vcx, 0), [0], "{edge:?}");
        assert_eq!(
            tree.focused, new_pane,
            "{edge:?}: the moved tab's pane is focused"
        );
        assert_no_drag_drawn(vcx, "after the release");
        close_all_windows(vcx);
    }
}

/// R-DF-4: an edge whose split would leave a half under 120 px is drawn refused, and a drop
/// there does nothing; the other axis, with room, is allowed. A pane's only tab has no edge on
/// its own pane.
#[gpui::test]
fn an_edge_under_the_floor_is_refused(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    // Three halvings leave the focused pane (3) 143 px wide; it gets a second tab.
    for _ in 0..3 {
        assert!(run(vcx, "workspace.split_right"));
    }
    assert!(run(vcx, "workspace.new_console_tab"));
    vcx.run_until_parked();
    assert_eq!(tabs_in(vcx, 3), [3, 4]);
    let before = layout(vcx).0;
    let from = tab_at(vcx, 4).center();
    let left = in_body(vcx, 3, 0.05, 0.5);
    press_and_move(vcx, from, &[by(from, 0.0, 8.0), left]);
    assert_eq!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(3),
            edge: DropEdge::Left,
            allowed: false
        })
    );
    assert!(shown(vcx, "tab-drop-refused"));
    assert!(
        !shown(vcx, "tab-drop-new"),
        "no skeleton pane where it is refused"
    );
    // The bottom edge has room (the pane is 322 px tall).
    let bottom = in_body(vcx, 3, 0.5, 0.95);
    vcx.simulate_mouse_move(bottom, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(3),
            edge: DropEdge::Bottom,
            allowed: true
        })
    );
    vcx.simulate_mouse_move(left, MouseButton::Left, Modifiers::none());
    release(vcx, left);
    assert_eq!(layout(vcx).0, before, "a refused drop changes nothing");
    assert_no_drag_drawn(vcx, "after the release");
    // A pane's only tab: its own body is no target.
    let from = tab_at(vcx, 0).center();
    let own = in_body(vcx, 0, 0.5, 0.95);
    press_and_move(vcx, from, &[by(from, 0.0, 8.0), own]);
    assert!(dragging(vcx));
    assert_eq!(target(vcx), None);
    release(vcx, own);
    let after = layout(vcx).0;
    assert_eq!(
        (after.root, after.panes),
        (before.root, before.panes),
        "the press focused pane 0; nothing moved"
    );
}

/// The preview follows the pointer from zone to zone (the one it leaves fades out), and is gone
/// after the release and after Esc.
#[gpui::test]
fn the_preview_follows_the_zones_and_goes_on_release_and_esc(cx: &mut TestAppContext) {
    let vcx = two_panes(cx);
    let from = tab_at(vcx, 2).center();
    let left = in_body(vcx, 0, 0.05, 0.5);
    let centre = in_body(vcx, 0, 0.5, 0.5);
    press_and_move(vcx, from, &[by(from, -8.0, 0.0), left]);
    assert!(shown(vcx, "tab-drop-new"));
    vcx.simulate_mouse_move(centre, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(shown(vcx, "tab-drop-center"));
    assert!(
        shown(vcx, "tab-drop-preview-fading"),
        "the edge preview fades out"
    );
    vcx.executor().advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    assert!(!shown(vcx, "tab-drop-preview-fading"), "and goes");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert_no_drag_drawn(vcx, "after Esc");
    release(vcx, centre);
    assert_eq!((tabs_in(vcx, 0), tabs_in(vcx, 1)), (vec![0], vec![1, 2]));
    // Again, released over the centre: gone with the drop.
    let from = tab_at(vcx, 2).center();
    press_and_move(vcx, from, &[by(from, -8.0, 0.0), centre]);
    assert!(shown(vcx, "tab-drop-preview"));
    release(vcx, centre);
    assert_no_drag_drawn(vcx, "after the release");
    assert_eq!(tabs_in(vcx, 0), [0, 2]);
}

// ---- keyboard ---------------------------------------------------------------------------------

/// The palette's (and the Window menu's) tab moves: left and right along the strip, into the
/// next pane, into a new split right or down; each is listed only where it can move the tab.
#[gpui::test]
fn the_tab_moves_run_from_the_keyboard(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    assert!(!run(vcx, "workspace.move_tab_right"), "at the right end");
    assert!(!run(vcx, "workspace.move_tab_to_next_pane"), "one pane");
    assert!(run(vcx, "workspace.move_tab_left"));
    assert_eq!((tabs_in(vcx, 0), active_in(vcx, 0)), (vec![0, 2, 1], 2));
    assert!(run(vcx, "workspace.move_tab_left"));
    assert!(!run(vcx, "workspace.move_tab_left"), "at the left end");
    assert!(run(vcx, "workspace.move_tab_right"));
    assert_eq!(tabs_in(vcx, 0), [0, 2, 1]);
    // Into a new split right: the tab leaves for it, with the focus.
    assert!(run(vcx, "workspace.move_tab_to_split_right"));
    let tree = layout(vcx).0;
    assert_eq!(tree.panes.len(), 2);
    assert_eq!((tabs_in(vcx, 0), tabs_in(vcx, 1)), (vec![0, 1], vec![2]));
    assert_eq!(tree.focused, PaneId(1));
    assert!(
        !run(vcx, "workspace.move_tab_to_split_down"),
        "a pane's only tab stays"
    );
    // Back into the next pane (wrapping round): pane 1 had no tab left and closes.
    assert!(run(vcx, "workspace.move_tab_to_next_pane"));
    let tree = layout(vcx).0;
    assert_eq!(tree.panes.len(), 1);
    assert_eq!((tabs_in(vcx, 0), active_in(vcx, 0)), (vec![0, 1, 2], 2));
    assert!(run(vcx, "workspace.move_tab_to_split_down"));
    assert!(matches!(
        layout(vcx).0.root,
        PaneNode::Split {
            axis: Axis::Vertical,
            ..
        }
    ));
}

/// The chords (Ctrl+Shift+PageUp / PageDown on every platform) move the active tab.
#[gpui::test]
fn ctrl_shift_page_keys_move_the_active_tab(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    vcx.simulate_keystrokes("ctrl-shift-pageup");
    vcx.run_until_parked();
    assert_eq!(tabs_in(vcx, 0), [0, 2, 1]);
    vcx.simulate_keystrokes("ctrl-shift-pagedown");
    vcx.run_until_parked();
    assert_eq!(tabs_in(vcx, 0), [0, 1, 2]);
}

// ## m4b-tabdrag-1 fix round 1 ------------------------------------------------------------------

/// I1: the preview is the layout after the drop, also where the drop closes the source pane.
/// `[A (one tab) | B]`, A's tab onto B's right edge: B takes the tile's left half and the new
/// pane its right half (not B's half split in two); and the centre of B with a pane that keeps
/// its other tab.
#[gpui::test]
fn the_preview_is_the_layout_after_the_drop_when_the_source_pane_closes(cx: &mut TestAppContext) {
    // pane 0 [Console 1] | pane 1 [Console 2, Console 3].
    let vcx = two_panes(cx);
    let tile = drawn(vcx, "editor-tile");
    let from = tab_at(vcx, 0).center();
    let right = in_body(vcx, 1, 0.95, 0.5);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0), right]);
    assert!(matches!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(1),
            edge: DropEdge::Right,
            allowed: true
        })
    ));
    let new = drawn(vcx, "tab-drop-new");
    let kept = drawn(vcx, "tab-drop-kept");
    assert!(
        (f32::from(kept.left()) - f32::from(tile.left())).abs() <= 1.0,
        "B takes the tile's left half: {kept:?} in {tile:?}"
    );
    assert!(
        (f32::from(new.right()) - f32::from(tile.right())).abs() <= 1.0,
        "{new:?}"
    );
    drop_matches_preview(vcx, 0, right, "edge, source closing");
    assert_eq!(
        layout(vcx).0.panes.len(),
        2,
        "pane 0 closed, the new pane opened"
    );
    // The centre of a pane, the source keeping a tab: the target as it is.
    let from = tab_at(vcx, 2).center();
    let centre = in_body(vcx, pane_of(vcx, 0), 0.5, 0.5);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0), centre]);
    assert!(matches!(target(vcx), Some(DropTarget::Center { .. })));
    drop_matches_preview(vcx, 2, centre, "centre, source kept");
}

/// I1 and R-DF-4 on the drop's layout: an edge of a pane that only the closing source pane
/// leaves room for is allowed (the pane grows first), and the preview shows that room.
#[gpui::test]
fn an_edge_is_judged_on_the_room_the_drop_leaves(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    // Three halvings: pane 3 (143 px) | pane 2 (143 px) at the right, each with one tab.
    for _ in 0..3 {
        assert!(run(vcx, "workspace.split_right"));
    }
    vcx.run_until_parked();
    let narrow = f32::from(pane_at(vcx, 2).size.width);
    assert!(narrow < 242.0, "{narrow}");
    // Pane 3's only tab onto pane 2's left edge: pane 3 closes, pane 2 takes its room (287 px),
    // whose halves keep 120 px.
    let from = tab_at(vcx, 3).center();
    let left = in_body(vcx, 2, 0.05, 0.5);
    press_and_move(vcx, from, &[by(from, 0.0, 8.0), left]);
    assert_eq!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(2),
            edge: DropEdge::Left,
            allowed: true
        })
    );
    drop_matches_preview(vcx, 3, left, "edge, the room the source leaves");
}

/// I2: a modal layer opening while a tab is dragged (an asynchronous prompt) cancels the drag:
/// nothing drops under it (P47).
#[gpui::test]
fn a_modal_layer_cancels_a_tab_drag(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    let from = tab_at(vcx, 0).center();
    let past = by(tab_at(vcx, 2).center(), 10.0, 0.0);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0), past]);
    assert!(dragging(vcx));
    open_dialog_ids(
        vcx,
        hacivat_l10n::ids::hv::CAPSULE_NO_CONNECTION.id,
        hacivat_l10n::ids::hv::EXPLORER_EMPTY.id,
    );
    vcx.run_until_parked();
    assert!(!dragging(vcx), "the prompt ended the drag");
    assert_no_drag_drawn(vcx, "under the prompt");
    release(vcx, past);
    assert_eq!(tabs_in(vcx, 0), [0, 1, 2], "nothing dropped");
    assert_eq!(layer_ids(vcx), ["dialog"]);
}

/// I2: a middle click while a tab is dragged closes nothing (no save prompt opens under it).
#[gpui::test]
fn a_middle_click_during_a_drag_closes_nothing(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    let from = tab_at(vcx, 0).center();
    let other = tab_at(vcx, 2).center();
    press_and_move(vcx, from, &[by(from, 0.0, 8.0)]);
    assert!(dragging(vcx));
    vcx.simulate_mouse_down(other, MouseButton::Middle, Modifiers::none());
    vcx.simulate_mouse_up(other, MouseButton::Middle, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(tab_count(vcx), 3, "nothing closed");
    assert!(dragging(vcx), "the drag goes on");
    vcx.simulate_keystrokes("escape");
    release(vcx, other);
    assert_eq!(tabs_in(vcx, 0), [0, 1, 2]);
}

/// I3: the window going inactive cancels a drag; a later move and release with the button
/// still down drops nothing.
#[gpui::test]
fn a_tab_drag_ends_when_the_window_goes_inactive(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
    let from = tab_at(vcx, 0).center();
    let past = by(tab_at(vcx, 2).center(), 10.0, 0.0);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0)]);
    assert!(dragging(vcx));
    vcx.deactivate_window();
    vcx.run_until_parked();
    assert!(!dragging(vcx));
    assert_no_drag_drawn(vcx, "after the deactivation");
    vcx.simulate_mouse_move(past, MouseButton::Left, Modifiers::none());
    release(vcx, past);
    assert_eq!(tabs_in(vcx, 0), [0, 1, 2]);
}

/// I3: the dragged tab closing mid-drag (a prompt's answer, a command) ends the drag: nothing
/// of it is drawn and the release drops nothing.
#[gpui::test]
fn the_dragged_tab_closing_ends_the_drag(cx: &mut TestAppContext) {
    let vcx = two_panes(cx);
    let from = tab_at(vcx, 2).center();
    let centre = in_body(vcx, 0, 0.5, 0.5);
    press_and_move(vcx, from, &[by(from, -8.0, 0.0), centre]);
    assert!(shown(vcx, "tab-drop-preview"));
    with_ws(vcx, |ws, _, cx| ws.force_close_tab(TabId(2), cx));
    vcx.run_until_parked();
    assert!(!dragging(vcx));
    assert_no_drag_drawn(vcx, "after the tab closed");
    release(vcx, centre);
    assert_eq!((tabs_in(vcx, 0), tabs_in(vcx, 1)), (vec![0], vec![1]));
}

/// M6: a chord that moves the dragged tab mid-drag moves its place too: the gap at its home
/// follows it, and a release outside every target leaves it where the chord put it.
#[gpui::test]
fn a_chord_mid_drag_moves_the_dragged_tabs_place(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    let from = tab_at(vcx, 2).center();
    let outside = by(drawn(vcx, "seam-grab-explorer").center(), -120.0, 0.0);
    press_and_move(vcx, from, &[by(from, 0.0, 8.0), outside]);
    assert_eq!(target(vcx), None);
    vcx.simulate_keystrokes("ctrl-shift-pageup");
    vcx.run_until_parked();
    assert_eq!(tabs_in(vcx, 0), [0, 2, 1]);
    assert!(dragging(vcx));
    vcx.executor().advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    in_window(vcx, |window, _| window.refresh());
    vcx.run_until_parked();
    let gap = drawn(vcx, "tab-gap");
    let first = tab_at(vcx, 0);
    assert!(
        (f32::from(gap.left()) - f32::from(first.right())).abs() <= 1.0,
        "the gap is the tab's new place, after tab 0: {gap:?} {first:?}"
    );
    release(vcx, outside);
    assert_eq!(tabs_in(vcx, 0), [0, 2, 1]);
}

/// M7: a plain click on a tab saves nothing when nothing changed (the active tab clicked).
#[gpui::test]
fn a_click_on_the_active_tab_saves_nothing(cx: &mut TestAppContext) {
    let root = temp_root();
    let vcx = shell_at(cx, root.as_path(), "en");
    vcx.executor().advance_clock(Duration::from_millis(600));
    vcx.run_until_parked();
    let file = paths(vcx).workspace_json();
    let _ = std::fs::remove_file(&file);
    let at = tab_at(vcx, 0).center();
    vcx.simulate_click(at, Modifiers::none());
    vcx.executor().advance_clock(Duration::from_millis(600));
    vcx.run_until_parked();
    assert!(
        !file.exists(),
        "a click that changed nothing wrote the layout"
    );
}

// ## m4b-tabdrag-1 fix round 2 -----------------------------------------------------------------

/// A few frames, the clock moved past the preview's fade: a drag planned again after a layout
/// change (`drag_watch` runs after a frame) is drawn.
fn settle_frames(vcx: &mut VisualTestContext) {
    for _ in 0..3 {
        vcx.executor().advance_clock(Duration::from_millis(200));
        in_window(vcx, |window, _| window.refresh());
        vcx.run_until_parked();
    }
}

/// I-A: the explorer toggled by key mid-drag moves the panes: the drag is hit tested and
/// planned again at the pointer on the new layout (the preview follows), and a release without
/// moving drops where the preview shows.
#[gpui::test]
fn the_explorer_toggled_mid_drag_replans_the_drop(cx: &mut TestAppContext) {
    let vcx = two_panes(cx);
    let from = tab_at(vcx, 2).center();
    let centre = in_body(vcx, 0, 0.5, 0.5);
    press_and_move(vcx, from, &[by(from, -8.0, 0.0), centre]);
    assert_eq!(target(vcx), Some(DropTarget::Center { pane: PaneId(0) }));
    assert!(run(vcx, "workspace.toggle_explorer"));
    settle_frames(vcx);
    assert!(dragging(vcx));
    // The panes moved left under the pointer, now over pane 0's right edge: planned again
    // there, the preview drawn for it.
    assert_eq!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(0),
            edge: DropEdge::Right,
            allowed: true
        })
    );
    assert!(shown(vcx, "tab-drop-new"));
    drop_matches_preview(vcx, 2, centre, "after the explorer toggled");
}

/// I-A, R-DF-4: a window resized mid-drag so that the held edge no longer has room refuses it:
/// the preview turns refused, and a release without moving drops nothing.
#[gpui::test]
fn a_resize_mid_drag_refuses_an_edge_that_lost_its_room(cx: &mut TestAppContext) {
    let vcx = two_panes(cx);
    let from = tab_at(vcx, 2).center();
    let left = in_body(vcx, 0, 0.05, 0.5);
    press_and_move(vcx, from, &[by(from, -8.0, 0.0), left]);
    assert_eq!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(0),
            edge: DropEdge::Left,
            allowed: true
        })
    );
    let before = layout(vcx).0;
    vcx.simulate_resize(gpui::size(px(700.0), px(900.0)));
    settle_frames(vcx);
    assert!(
        f32::from(pane_at(vcx, 0).size.width) < 242.0,
        "{:?}",
        pane_at(vcx, 0)
    );
    assert_eq!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(0),
            edge: DropEdge::Left,
            allowed: false
        }),
        "planned again on the narrower pane"
    );
    assert!(shown(vcx, "tab-drop-refused"));
    release(vcx, left);
    let after = layout(vcx).0;
    assert_eq!(
        (after.root, after.panes),
        (before.root, before.panes),
        "a refused drop changes nothing"
    );
}

/// m1: any layer opening ends a tab drag (the palette here, not only a modal prompt).
#[gpui::test]
fn the_palette_opening_ends_a_tab_drag(cx: &mut TestAppContext) {
    let vcx = shell_with_tabs(cx, 3);
    let from = tab_at(vcx, 0).center();
    let past = by(tab_at(vcx, 2).center(), 10.0, 0.0);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0), past]);
    assert!(dragging(vcx));
    assert!(run(vcx, "workspace.command_palette"));
    vcx.run_until_parked();
    assert!(!dragging(vcx));
    assert_no_drag_drawn(vcx, "under the palette");
    release(vcx, past);
    assert_eq!(tabs_in(vcx, 0), [0, 1, 2]);
}

/// m5: the preview is the drop's layout for a vertical drop whose source pane closes in a
/// stacked layout (the target takes the whole tile's height before it splits).
#[gpui::test]
fn a_stacked_drop_closing_its_source_matches_its_preview(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    // pane 0 [Console 1] over pane 1 [Console 2].
    assert!(run(vcx, "workspace.split_down"));
    vcx.run_until_parked();
    let tile = drawn(vcx, "editor-tile");
    let from = tab_at(vcx, 1).center();
    let bottom = in_body(vcx, 0, 0.5, 0.92);
    press_and_move(vcx, from, &[by(from, 8.0, 0.0), bottom]);
    assert_eq!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(0),
            edge: DropEdge::Bottom,
            allowed: true
        })
    );
    let kept = drawn(vcx, "tab-drop-kept");
    assert!(
        (f32::from(kept.top()) - f32::from(tile.top())).abs() <= 1.0,
        "pane 0 keeps the tile's top half once pane 1 closes: {kept:?} {tile:?}"
    );
    drop_matches_preview(vcx, 1, bottom, "stacked, source closing");
    assert_eq!(layout(vcx).0.panes.len(), 2);
}

/// m5: in a window too small for every pane at 120 px (the tile clips the panes past its
/// edge) the preview is still the drop's layout, clipped to the tile as the panes are.
#[gpui::test]
fn a_drop_in_a_window_too_small_for_its_panes_matches_its_preview(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    for _ in 0..3 {
        assert!(run(vcx, "workspace.split_right"));
    }
    vcx.simulate_resize(gpui::size(px(560.0), px(700.0)));
    settle_frames(vcx);
    let tile = drawn(vcx, "editor-tile");
    assert!(
        pane_at(vcx, 3).right() > tile.right(),
        "the last pane is clipped: {:?} {tile:?}",
        pane_at(vcx, 3)
    );
    // Pane 1's only tab into the centre of pane 0 (both in view): pane 1 closes.
    let from = tab_at(vcx, 1).center();
    let centre = in_body(vcx, 0, 0.5, 0.5);
    press_and_move(vcx, from, &[by(from, 0.0, 8.0), centre]);
    assert_eq!(target(vcx), Some(DropTarget::Center { pane: PaneId(0) }));
    // ## m4b-tabdrag-1 fix round 3 (minor 5): the preview is clipped to the editor tile as the
    // drop leaves it (three panes need less room: the explorer gives way and the tile widens),
    // as the panes are clipped to it.
    let clip = drawn(vcx, "tab-drop-preview");
    drop_matches_preview(vcx, 1, centre, "a tile too small for the panes");
    assert_same(clip, drawn(vcx, "editor-tile"), "the preview's clip");
    assert!(
        clip.size.width > tile.size.width,
        "the tile widened: {clip:?} {tile:?}"
    );
}

/// The drift guard: the view lays every pane out exactly as `PaneTree::layout_rects` computes
/// it in the measured editor tile (the drop preview depends on it), for nested splits both
/// ways, ratios at both ends and the middle, the explorer shown and hidden, a roomy window and
/// one too small for the panes.
#[gpui::test]
fn the_view_lays_panes_out_as_layout_rects(cx: &mut TestAppContext) {
    use hacivat_ui::panes::PaneTree;
    // 0 | 1; 0 over 1; 0 | (1 over 2); (0 | 1) over (2 | 3).
    let trees: Vec<fn() -> PaneTree> = vec![
        || {
            let mut t = PaneTree::new(TabId(0));
            t.split(PaneId(0), Axis::Horizontal, TabId(1));
            t
        },
        || {
            let mut t = PaneTree::new(TabId(0));
            t.split(PaneId(0), Axis::Vertical, TabId(1));
            t
        },
        || {
            let mut t = PaneTree::new(TabId(0));
            let r = t.split(PaneId(0), Axis::Horizontal, TabId(1));
            t.split(r, Axis::Vertical, TabId(2));
            t
        },
        || {
            let mut t = PaneTree::new(TabId(0));
            let b = t.split(PaneId(0), Axis::Vertical, TabId(2));
            t.split(PaneId(0), Axis::Horizontal, TabId(1));
            t.split(b, Axis::Horizontal, TabId(3));
            t
        },
    ];
    let mut checked = 0;
    // ## m4b-tabdrag-1 fix round 3 (minor 5): one temp root, its `workspace.json` rewritten
    // for each case (each shell is closed, its last save done, before the next).
    let root = temp_root();
    for (n, tree) in trees.iter().enumerate() {
        for ratio in [0.1, 0.5, 0.9] {
            for explorer in [true, false] {
                for window in [(1440.0, 900.0), (520.0, 420.0)] {
                    let mut panes = tree();
                    let mut paths = vec![vec![]];
                    while let Some(path) = paths.pop() {
                        if let Some(hacivat_ui::panes::PaneNode::Split { .. }) =
                            panes.node_at(&path)
                        {
                            panes.set_ratio(&path, ratio);
                            paths.push([path.clone(), vec![false]].concat());
                            paths.push([path, vec![true]].concat());
                        }
                    }
                    let tabs: Vec<_> = panes
                        .panes
                        .values()
                        .flat_map(|p| p.tabs.iter())
                        .map(|t| serde_json::json!({"id": t.0, "kind": "console", "n": t.0 + 1}))
                        .collect();
                    let tiles = hacivat_app::shell::TileLayout {
                        explorer_visible: explorer,
                        ..Default::default()
                    };
                    let paths = hacivat_settings::LocalPaths::under(&root);
                    paths.ensure_dirs().expect("test dirs");
                    hacivat_settings::workspace_state::save(
                        &paths.workspace_json(),
                        hacivat_app::shell::workspace::WORKSPACE_STATE_VERSION,
                        &serde_json::json!({
                            "tiles": serde_json::to_value(tiles).unwrap(),
                            "panes": serde_json::to_value(&panes).unwrap(),
                            "tabs": tabs,
                        }),
                    )
                    .expect("workspace.json");
                    let vcx = shell_at(cx, &root, "en");
                    vcx.simulate_resize(gpui::size(px(window.0), px(window.1)));
                    settle_frames(vcx);
                    let what = format!("tree {n}, ratio {ratio}, explorer {explorer}, {window:?}");
                    let (tree_now, _) = layout(vcx);
                    assert_eq!(tree_now.panes.len(), panes.panes.len(), "{what}: restored");
                    let tile = drawn(vcx, "editor-tile");
                    let rects = tree_now
                        .layout_rects(f32::from(tile.size.width), f32::from(tile.size.height));
                    for (pane, (x, y, w, h)) in rects {
                        let want = Bounds {
                            origin: point(tile.origin.x + px(x), tile.origin.y + px(y)),
                            size: gpui::size(px(w), px(h)),
                        };
                        assert_same(
                            want,
                            pane_at(vcx, pane.0),
                            &format!("{what}: pane {}", pane.0),
                        );
                        checked += 1;
                    }
                    close_all_windows(vcx);
                }
            }
        }
    }
    assert!(checked >= 4 * 3 * 2 * 2 * 2, "{checked}");
}

// ## m4b-tabdrag-1 fix round 3 ------------------------------------------------------------------

/// The part of `a` inside `b` (empty: zero size).
fn intersection(a: Bounds<Pixels>, b: Bounds<Pixels>) -> (f32, f32) {
    let w = f32::from(a.right().min(b.right())) - f32::from(a.left().max(b.left()));
    let h = f32::from(a.bottom().min(b.bottom())) - f32::from(a.top().max(b.top()));
    (w.max(0.0), h.max(0.0))
}

/// A refused edge is drawn where it can be seen: on the hovered half of the target pane as it
/// is drawn now (a refused edge changes no layout), inside the tile. In a window too small for
/// its four panes, pane 0's only tab onto the right edge of pane 1 (the last pane wholly in
/// view) is refused, and its dashed half shows whole.
#[gpui::test]
fn a_refused_edge_shows_on_the_hovered_half_of_the_pane(cx: &mut TestAppContext) {
    let vcx = shell(cx, "en");
    for _ in 0..3 {
        assert!(run(vcx, "workspace.split_right"));
    }
    vcx.simulate_resize(gpui::size(px(560.0), px(700.0)));
    settle_frames(vcx);
    let tile = drawn(vcx, "editor-tile");
    let pane = pane_at(vcx, 1);
    assert!(
        pane.right() <= tile.right() && pane_at(vcx, 2).right() > tile.right(),
        "pane 1 is the last one wholly in view: {pane:?} {tile:?}"
    );
    let from = tab_at(vcx, 0).center();
    let right = in_body(vcx, 1, 0.92, 0.5);
    press_and_move(vcx, from, &[by(from, 0.0, 8.0), right]);
    assert_eq!(
        target(vcx),
        Some(DropTarget::Edge {
            pane: PaneId(1),
            edge: DropEdge::Right,
            allowed: false
        })
    );
    let refused = drawn(vcx, "tab-drop-refused");
    let half = Bounds {
        origin: point(pane.origin.x + pane.size.width / 2.0, pane.origin.y),
        size: gpui::size(pane.size.width / 2.0, pane.size.height),
    };
    assert_same(refused, half, "the hovered half of pane 1");
    // Whole inside the preview's clip (the tile): its visible area is all of it.
    let clip = drawn(vcx, "tab-drop-preview");
    assert_same(clip, tile, "the clip");
    let (w, h) = intersection(refused, clip);
    assert!(
        (w - f32::from(refused.size.width)).abs() <= 1.0
            && (h - f32::from(refused.size.height)).abs() <= 1.0
            && w > 0.0
            && h > 0.0,
        "visible {w} x {h} of {refused:?}"
    );
    let before = layout(vcx).0;
    release(vcx, right);
    let after = layout(vcx).0;
    assert_eq!((after.root, after.panes), (before.root, before.panes));
}

/// A release that comes before the drag was planned again on a changed layout (the explorer
/// toggled by key, no pointer move since) is hit tested at the release itself: the tab lands
/// on what is under the pointer there, not on the target of the last move.
#[gpui::test]
fn a_release_before_the_replan_drops_where_the_pointer_is(cx: &mut TestAppContext) {
    let vcx = two_panes(cx);
    let from = tab_at(vcx, 2).center();
    let centre = in_body(vcx, 0, 0.5, 0.5);
    press_and_move(vcx, from, &[by(from, -8.0, 0.0), centre]);
    assert_eq!(target(vcx), Some(DropTarget::Center { pane: PaneId(0) }));
    // The end of pane 1's strip, where the pointer is let go (no move event before it).
    let strip_end = point(
        pane_at(vcx, 1).right() - px(20.0),
        tab_at(vcx, 1).center().y,
    );
    // The layout changes, and the release comes in the same turn.
    in_window(vcx, |window, cx| {
        hacivat_ui::actions::ActionRegistry::run("workspace.toggle_explorer", window, cx)
    });
    vcx.simulate_mouse_up(strip_end, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(!dragging(vcx));
    assert_eq!(pane_of(vcx, 2), 1, "it stays in pane 1's strip");
    assert_eq!((tabs_in(vcx, 0), tabs_in(vcx, 1)), (vec![0], vec![1, 2]));
}
