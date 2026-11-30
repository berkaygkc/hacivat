//! ## m4b-tabdrag-1 (PO request 2026-11-30): tabs move by the mouse and the keyboard.
//!
//! A middle click closes the tab under the pointer (the close button's path); a press on a tab
//! and a move past the 3 px dead zone drags it: along its strip (the other tabs make way), into
//! another pane's strip, or onto a pane's body, where an edge makes a new split holding the
//! tab (refused where a half would be under 120 px) and the centre moves the tab into that
//! pane. While a target is under the pointer a skeleton preview shows what the drop would do;
//! Esc, or a release outside every target, puts the tab back. Every gesture here is real
//! pointer and key events through the window (`simulate_mouse_*`, `simulate_keystrokes`).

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
    let preview = drawn(vcx, "tab-drop-preview");
    assert_eq!(preview, pane_at(vcx, 1), "over the whole target pane");
    // The ghost tab at the end of that pane's strip.
    let gap = drawn(vcx, "tab-gap");
    assert!(pane_at(vcx, 1).contains(&gap.center()), "{gap:?}");
    release(vcx, centre);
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
        release(vcx, at);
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

// Silences an unused import when a test above is cfg'd out.
#[allow(dead_code)]
fn _unused(_: TabId) {}
