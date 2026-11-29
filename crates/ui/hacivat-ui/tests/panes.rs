use hacivat_ui::panes::{Axis, FocusDir, Pane, PaneId, PaneNode, PaneTree, TabId};

/// One pane (id 0) holding `tabs`, with `active` as the active index.
fn tree_with_tabs(tabs: &[u32], active: usize) -> PaneTree {
    let mut t = PaneTree::new(TabId(tabs[0]));
    let pane = t.panes.get_mut(&PaneId(0)).unwrap();
    pane.tabs = tabs.iter().map(|&n| TabId(n)).collect();
    pane.active = active;
    t
}

/// pane 0 | (pane 1 over pane 2).
fn sample_tree() -> PaneTree {
    let mut t = PaneTree::new(TabId(1));
    let right = t.split(PaneId(0), Axis::Horizontal, TabId(2));
    t.split(right, Axis::Vertical, TabId(3));
    t
}

fn ratio(t: &PaneTree) -> f32 {
    match &t.root {
        PaneNode::Split { ratio, .. } => *ratio,
        PaneNode::Leaf(_) => panic!("root is a leaf"),
    }
}

#[test]
fn split_then_close_collapses() {
    let mut t = PaneTree::new(TabId(1));
    let p2 = t.split(PaneId(0), Axis::Horizontal, TabId(2));
    assert_eq!(t.close_tab(p2, TabId(2)), None);
    assert_eq!(t.root, PaneNode::Leaf(PaneId(0)));
}

#[test]
fn closing_active_tab_activates_left_neighbour() {
    let mut t = tree_with_tabs(&[1, 2, 3], 2);
    assert_eq!(t.close_tab(PaneId(0), TabId(3)), Some(TabId(2)));
}

#[test]
fn pane_tree_round_trips_json() {
    let t = sample_tree();
    assert_eq!(
        serde_json::from_value::<PaneTree>(serde_json::to_value(&t).unwrap()).unwrap(),
        t
    );
}

#[test]
fn ratio_is_clamped() {
    let mut t = sample_tree();
    t.set_ratio(&[], 0.01);
    assert_eq!(ratio(&t), 0.1);
    t.set_ratio(&[], 0.99);
    assert_eq!(ratio(&t), 0.9);
}

#[test]
fn closing_the_first_tab_activates_its_right_neighbour() {
    let mut t = tree_with_tabs(&[1, 2, 3], 0);
    assert_eq!(t.close_tab(PaneId(0), TabId(1)), Some(TabId(2)));
    assert_eq!(t.panes[&PaneId(0)].tabs, vec![TabId(2), TabId(3)]);
}

#[test]
fn closing_an_inactive_tab_keeps_the_active_tab() {
    let mut t = tree_with_tabs(&[1, 2, 3], 2);
    assert_eq!(t.close_tab(PaneId(0), TabId(1)), Some(TabId(3)));
    assert_eq!(t.panes[&PaneId(0)].active, 1);
}

#[test]
fn closing_the_last_tab_of_the_only_pane_keeps_an_empty_pane() {
    let mut t = PaneTree::new(TabId(1));
    assert_eq!(t.close_tab(PaneId(0), TabId(1)), None);
    assert_eq!(t.root, PaneNode::Leaf(PaneId(0)));
    assert_eq!(
        t.panes[&PaneId(0)],
        Pane {
            tabs: vec![],
            active: 0
        }
    );
}

#[test]
fn split_focuses_the_new_pane_and_closing_it_returns_focus() {
    let mut t = PaneTree::new(TabId(1));
    let p2 = t.split(PaneId(0), Axis::Horizontal, TabId(2));
    assert_eq!(p2, PaneId(1));
    assert_eq!(t.focused, p2);
    t.close_tab(p2, TabId(2));
    assert_eq!(t.focused, PaneId(0));
}

#[test]
fn move_focus_follows_the_layout() {
    // pane 0 | (pane 1 over pane 2)
    let mut t = sample_tree();
    t.activate(PaneId(0), 0);
    t.move_focus(FocusDir::Right);
    assert_eq!(
        t.focused,
        PaneId(1),
        "right from the left pane: the top-right pane"
    );
    t.move_focus(FocusDir::Down);
    assert_eq!(t.focused, PaneId(2));
    t.move_focus(FocusDir::Down);
    assert_eq!(t.focused, PaneId(2), "nothing below: focus stays");
    t.move_focus(FocusDir::Left);
    assert_eq!(t.focused, PaneId(0));
    t.move_focus(FocusDir::Up);
    assert_eq!(t.focused, PaneId(0));
}

#[test]
fn next_and_prev_tab_wrap_in_the_focused_pane() {
    let mut t = tree_with_tabs(&[1, 2, 3], 2);
    t.next_tab();
    assert_eq!(t.panes[&PaneId(0)].active, 0);
    t.prev_tab();
    assert_eq!(t.panes[&PaneId(0)].active, 2);
}

#[test]
fn activate_ignores_an_out_of_range_index() {
    let mut t = tree_with_tabs(&[1, 2], 0);
    t.activate(PaneId(0), 5);
    assert_eq!(t.panes[&PaneId(0)].active, 0);
    t.activate(PaneId(0), 1);
    assert_eq!(t.panes[&PaneId(0)].active, 1);
}

#[test]
fn set_ratio_follows_a_path_and_ignores_a_path_that_misses() {
    let mut t = sample_tree();
    // root = Split(a: pane 0, b: Split(pane 1, pane 2)).
    t.set_ratio(&[true], 0.3);
    let PaneNode::Split { b, .. } = &t.root else {
        panic!()
    };
    let PaneNode::Split { ratio, .. } = &**b else {
        panic!()
    };
    assert_eq!(*ratio, 0.3);
    let before = t.clone();
    t.set_ratio(&[false, true], 0.7);
    assert_eq!(t, before);
}

// ## m4b-demofix-5 (F21, F22, R-DF-4): the 120 px floor in pixels.

use hacivat_ui::panes::{MIN_PANE_PX, PANE_SEAM_PX, can_split};

fn ratio_at(t: &PaneTree, path: &[bool]) -> f32 {
    match t.node_at(path) {
        Some(PaneNode::Split { ratio, .. }) => *ratio,
        other => panic!("no split at {path:?}: {other:?}"),
    }
}

/// The two sides of a split `extent` px long at `ratio` (the view's flex layout).
fn sides(extent: f32, ratio: f32) -> (f32, f32) {
    let a = ratio * extent;
    (a, extent - PANE_SEAM_PX - a)
}

/// A dragged seam follows the pointer and stops where either side would go under 120 px.
#[test]
fn a_dragged_seam_follows_the_pointer_and_keeps_each_side_at_120_px() {
    let mut t = PaneTree::new(TabId(1));
    t.split(PaneId(0), Axis::Horizontal, TabId(2));
    assert!(t.drag_split(&[], 800.0, 300.0));
    assert_eq!(sides(800.0, ratio_at(&t, &[])).0, 300.0);
    t.drag_split(&[], 800.0, 10.0);
    let (a, _) = sides(800.0, ratio_at(&t, &[]));
    assert!((a - MIN_PANE_PX).abs() < 1e-3, "{a}");
    t.drag_split(&[], 800.0, 795.0);
    let (_, b) = sides(800.0, ratio_at(&t, &[]));
    assert!((b - MIN_PANE_PX).abs() < 1e-3, "{b}");
    // A wide split still stops at the ratio bounds (they leave both sides their floors).
    t.drag_split(&[], 2000.0, 20.0);
    assert_eq!(ratio_at(&t, &[]), 0.1);
    // A path that ends at a leaf changes nothing.
    let before = t.clone();
    assert!(!t.drag_split(&[true], 800.0, 300.0));
    assert_eq!(t, before);
}

/// Each nested split has its own seam, and a side keeps room for every pane it holds.
#[test]
fn a_nested_split_keeps_room_for_every_pane_on_its_side() {
    // pane 0 | (pane 1 | pane 2), all side by side.
    let mut t = PaneTree::new(TabId(1));
    let right = t.split(PaneId(0), Axis::Horizontal, TabId(2));
    t.split(right, Axis::Horizontal, TabId(3));
    assert_eq!(t.root.min_extent(Axis::Horizontal), 3.0 * MIN_PANE_PX + 2.0);
    assert_eq!(t.root.min_extent(Axis::Vertical), MIN_PANE_PX);
    // The outer seam dragged right stops where the inner two still get 120 px each.
    t.drag_split(&[], 900.0, 890.0);
    let (_, right_w) = sides(900.0, ratio_at(&t, &[]));
    assert!(
        (right_w - (2.0 * MIN_PANE_PX + 1.0)).abs() < 1e-3,
        "{right_w}"
    );
    // The inner seam is its own: dragging it leaves the outer one.
    let outer = ratio_at(&t, &[]);
    t.drag_split(&[true], right_w, 0.0);
    assert_eq!(ratio_at(&t, &[]), outer);
    let (inner_a, _) = sides(right_w, ratio_at(&t, &[true]));
    assert!((inner_a - MIN_PANE_PX).abs() < 1e-3, "{inner_a}");
    // The innermost split of each pane, and its side.
    assert_eq!(t.split_of(PaneId(0)), Some((vec![], false)));
    assert_eq!(t.split_of(PaneId(1)), Some((vec![true], false)));
    assert_eq!(t.split_of(PaneId(2)), Some((vec![true], true)));
    assert_eq!(PaneTree::new(TabId(1)).split_of(PaneId(0)), None);
}

/// A pane splits only where both halves keep 120 px.
#[test]
fn a_split_needs_room_for_two_halves_of_120_px() {
    assert!(can_split(242.0));
    assert!(!can_split(241.0), "a half would be 119.5 px");
    assert!(!can_split(160.0));
    assert!(can_split(1163.0));
    assert!(!can_split(f32::NAN));
}

/// A restored layout is repaired to the floor where the area holds it; a layout that already
/// fits is kept exactly.
#[test]
fn fit_repairs_an_over_narrow_layout_and_keeps_one_that_fits() {
    // pane 0 | (pane 1 over pane 2), as `sample_tree`.
    let mut t = sample_tree();
    t.set_ratio(&[], 0.9);
    t.set_ratio(&[true], 0.1);
    t.fit(1000.0, 400.0);
    let (_, right_w) = sides(1000.0, ratio_at(&t, &[]));
    assert!(right_w >= MIN_PANE_PX - 1e-3, "{right_w}");
    // 0.9 left 99 px: it is now the floor.
    assert!((right_w - MIN_PANE_PX).abs() < 1e-3, "{right_w}");
    let (top, bottom) = sides(400.0, ratio_at(&t, &[true]));
    assert!((top - MIN_PANE_PX).abs() < 1e-3, "{top}");
    assert!(bottom >= MIN_PANE_PX, "{bottom}");
    // A layout that fits is untouched.
    let mut fits = sample_tree();
    fits.set_ratio(&[], 0.37);
    fits.set_ratio(&[true], 0.42);
    let before = fits.clone();
    fits.fit(1000.0, 400.0);
    assert_eq!(fits, before);
    // ## m4b-demofix-5 fix round 1 (I-2): an area too small for the floors keeps the user's
    // ratios (the view clips what does not fit), and a drag there moves nothing.
    let mut tight = sample_tree();
    tight.set_ratio(&[], 0.3);
    tight.set_ratio(&[true], 0.7);
    let before = tight.clone();
    tight.fit(200.0, 200.0);
    assert_eq!(tight, before);
    assert!(!tight.drag_split(&[], 200.0, 150.0));
    assert_eq!(tight, before);
}

// ## m4b-demofix-5 fix round 1 (I-5, M-3)
/// In `(A over B) | (C over D)` each pane's nearest split on each axis: the column divider
/// across, its own column's divider down.
#[test]
fn each_pane_finds_its_nearest_split_on_each_axis() {
    let mut t = PaneTree::new(TabId(0));
    let c = t.split(PaneId(0), Axis::Horizontal, TabId(1));
    let d = t.split(c, Axis::Vertical, TabId(2));
    let b = t.split(PaneId(0), Axis::Vertical, TabId(3));
    let (a, c) = (PaneId(0), c);
    assert_eq!(t.split_on(a, Axis::Horizontal), Some((vec![], false)));
    assert_eq!(t.split_on(a, Axis::Vertical), Some((vec![false], false)));
    assert_eq!(t.split_on(b, Axis::Vertical), Some((vec![false], true)));
    assert_eq!(t.split_on(c, Axis::Horizontal), Some((vec![], true)));
    assert_eq!(t.split_on(d, Axis::Vertical), Some((vec![true], true)));
    assert_eq!(PaneTree::new(TabId(0)).split_on(a, Axis::Vertical), None);
    // A split is named by its first pane: the column divider's is A, the right column's C.
    assert_eq!(t.root.first_leaf(), a);
    assert_eq!(t.node_at(&[true]).map(PaneNode::first_leaf), Some(c));
}
