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

// ## m4b-tabdrag-1: moving a tab, by drag or from the keyboard (R-TD-1..R-TD-3).

fn tabs_of(t: &PaneTree, pane: PaneId) -> Vec<u32> {
    t.panes[&pane].tabs.iter().map(|t| t.0).collect()
}

fn active_of(t: &PaneTree, pane: PaneId) -> u32 {
    let p = &t.panes[&pane];
    p.tabs[p.active].0
}

/// A reorder in its own strip: the tab lands at the index among the other tabs, active.
#[test]
fn a_tab_reordered_in_its_strip_lands_active_where_it_was_dropped() {
    let mut t = tree_with_tabs(&[1, 2, 3, 4], 0);
    assert!(t.move_tab(TabId(1), PaneId(0), 2));
    assert_eq!(tabs_of(&t, PaneId(0)), [2, 3, 1, 4]);
    assert_eq!(active_of(&t, PaneId(0)), 1);
    // Past the end appends; at its own place nothing moves.
    assert!(t.move_tab(TabId(2), PaneId(0), 99));
    assert_eq!(tabs_of(&t, PaneId(0)), [3, 1, 4, 2]);
    assert!(t.move_tab(TabId(4), PaneId(0), 2));
    assert_eq!(tabs_of(&t, PaneId(0)), [3, 1, 4, 2]);
    assert_eq!(active_of(&t, PaneId(0)), 4);
    // An unknown tab or pane changes nothing.
    let before = t.clone();
    assert!(!t.move_tab(TabId(9), PaneId(0), 0));
    assert!(!t.move_tab(TabId(3), PaneId(7), 0));
    assert_eq!(t, before);
}

/// "Move tab left / right": the active tab one place, still active; nothing at the ends.
#[test]
fn the_active_tab_shifts_one_place_and_stops_at_the_ends() {
    let mut t = tree_with_tabs(&[1, 2, 3], 1);
    assert!(t.shift_active_tab(false));
    assert_eq!(
        (tabs_of(&t, PaneId(0)), active_of(&t, PaneId(0))),
        (vec![2, 1, 3], 2)
    );
    assert!(!t.shift_active_tab(false), "at the left end");
    assert!(t.shift_active_tab(true));
    assert!(t.shift_active_tab(true));
    assert_eq!(tabs_of(&t, PaneId(0)), [1, 3, 2]);
    assert!(!t.shift_active_tab(true), "at the right end");
}

/// Into another pane: inserted at the index, active, the pane focused; the source keeps its
/// active tab (or its neighbour, when the active one left).
#[test]
fn a_tab_moved_into_another_pane_is_active_and_focused_there() {
    let mut t = tree_with_tabs(&[1, 2, 3], 2);
    let right = t.split(PaneId(0), Axis::Horizontal, TabId(9));
    t.focused = PaneId(0);
    assert!(t.move_tab(TabId(1), right, 0));
    assert_eq!(tabs_of(&t, PaneId(0)), [2, 3]);
    assert_eq!(active_of(&t, PaneId(0)), 3, "the active tab stays active");
    assert_eq!(tabs_of(&t, right), [1, 9]);
    assert_eq!((active_of(&t, right), t.focused), (1, right));
    // The active one leaves: its left neighbour takes over.
    assert!(t.move_tab(TabId(3), right, usize::MAX));
    assert_eq!(active_of(&t, PaneId(0)), 2);
    assert_eq!(tabs_of(&t, right), [1, 9, 3]);
}

/// A pane whose last tab leaves closes and the tree collapses (as closing its last tab does).
#[test]
fn a_pane_left_without_tabs_closes() {
    let mut t = sample_tree();
    // pane 0 | (pane 1 over pane 2): pane 2's only tab goes to pane 0.
    assert!(t.move_tab(TabId(3), PaneId(0), usize::MAX));
    assert!(!t.panes.contains_key(&PaneId(2)));
    assert_eq!(t.leaves(), [PaneId(0), PaneId(1)]);
    assert!(matches!(
        &t.root,
        PaneNode::Split { axis: Axis::Horizontal, a, b, .. }
            if **a == PaneNode::Leaf(PaneId(0)) && **b == PaneNode::Leaf(PaneId(1))
    ));
    assert_eq!((t.focused, tabs_of(&t, PaneId(0))), (PaneId(0), vec![1, 3]));
}

/// Onto a body's edge: a new pane on that side of the target holds the tab, an even split, and
/// gets the focus; the target keeps its tabs.
#[test]
fn a_tab_dropped_on_each_edge_splits_its_pane_on_that_side() {
    use hacivat_ui::panes::DropEdge;
    for (edge, axis, new_first) in [
        (DropEdge::Left, Axis::Horizontal, true),
        (DropEdge::Right, Axis::Horizontal, false),
        (DropEdge::Top, Axis::Vertical, true),
        (DropEdge::Bottom, Axis::Vertical, false),
    ] {
        let mut t = tree_with_tabs(&[1, 2], 0);
        let new = t.split_with_tab(TabId(2), PaneId(0), edge).expect("split");
        assert_eq!(
            (tabs_of(&t, PaneId(0)), tabs_of(&t, new)),
            (vec![1], vec![2])
        );
        assert_eq!(t.focused, new, "{edge:?}");
        let (first, second) = if new_first {
            (new, PaneId(0))
        } else {
            (PaneId(0), new)
        };
        assert_eq!(
            t.root,
            PaneNode::Split {
                axis,
                ratio: 0.5,
                a: Box::new(PaneNode::Leaf(first)),
                b: Box::new(PaneNode::Leaf(second)),
            },
            "{edge:?}"
        );
    }
}

/// A pane keeps a tab: its only tab cannot split it; from another pane whose last tab it is,
/// that pane closes first and the split goes where the target now is.
#[test]
fn a_split_with_a_panes_only_tab_is_refused_on_itself_and_closes_its_pane_elsewhere() {
    use hacivat_ui::panes::DropEdge;
    let mut t = PaneTree::new(TabId(1));
    let before = t.clone();
    assert_eq!(t.split_with_tab(TabId(1), PaneId(0), DropEdge::Right), None);
    assert_eq!(t, before);
    // pane 0 | pane 1: pane 1's only tab goes below pane 0.
    t.split(PaneId(0), Axis::Horizontal, TabId(2));
    let new = t
        .split_with_tab(TabId(2), PaneId(0), DropEdge::Bottom)
        .expect("split");
    // The right pane closed.
    assert_eq!(t.panes.len(), 2);
    assert_eq!(t.leaves(), [PaneId(0), new]);
    assert_eq!(
        (tabs_of(&t, PaneId(0)), tabs_of(&t, new)),
        (vec![1], vec![2])
    );
    assert!(matches!(
        t.root,
        PaneNode::Split {
            axis: Axis::Vertical,
            ..
        }
    ));
    assert_eq!(t.split_with_tab(TabId(7), PaneId(0), DropEdge::Left), None);
}

/// A body's zones (R-TD-2): the outer quarter on each side is that edge, a corner the nearer
/// edge, the rest the centre; a strip's drop index by the tabs' middles.
#[test]
fn a_bodys_zones_and_a_strips_drop_index() {
    use hacivat_ui::panes::{BodyZone, DropEdge, body_zone, strip_index};
    let (w, h) = (400.0, 200.0);
    assert_eq!(body_zone(10.0, 100.0, w, h), BodyZone::Edge(DropEdge::Left));
    assert_eq!(
        body_zone(390.0, 100.0, w, h),
        BodyZone::Edge(DropEdge::Right)
    );
    assert_eq!(body_zone(200.0, 10.0, w, h), BodyZone::Edge(DropEdge::Top));
    assert_eq!(
        body_zone(200.0, 190.0, w, h),
        BodyZone::Edge(DropEdge::Bottom)
    );
    assert_eq!(body_zone(200.0, 100.0, w, h), BodyZone::Center);
    assert_eq!(body_zone(99.0, 100.0, w, h), BodyZone::Edge(DropEdge::Left));
    assert_eq!(body_zone(101.0, 100.0, w, h), BodyZone::Center);
    // A corner: 20 px from the left (5 %) and 20 px from the top (10 %): the left edge.
    assert_eq!(body_zone(20.0, 20.0, w, h), BodyZone::Edge(DropEdge::Left));
    let widths = [100.0, 60.0, 80.0];
    assert_eq!(strip_index(10.0, &widths, 0.0), 0);
    assert_eq!(strip_index(10.0, &widths, 59.0), 0);
    assert_eq!(strip_index(10.0, &widths, 61.0), 1);
    assert_eq!(strip_index(10.0, &widths, 141.0), 2);
    assert_eq!(strip_index(10.0, &widths, 500.0), 3);
    assert_eq!(strip_index(10.0, &[], 500.0), 0);
}

/// A moved, reordered and split layout survives the JSON round trip (what `workspace.json`
/// saves).
#[test]
fn a_rearranged_layout_round_trips_json() {
    use hacivat_ui::panes::DropEdge;
    let mut t = tree_with_tabs(&[1, 2, 3, 4], 0);
    t.move_tab(TabId(1), PaneId(0), 3);
    let new = t
        .split_with_tab(TabId(3), PaneId(0), DropEdge::Top)
        .unwrap();
    t.move_tab(TabId(4), new, 0);
    let back: PaneTree = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
    assert_eq!(back, t);
    assert_eq!(tabs_of(&back, PaneId(0)), [2, 1]);
    assert_eq!(tabs_of(&back, new), [4, 3]);
}

// ## m4b-tabdrag-1 fix round 1 (I1, M2)

/// The panes' rectangles as the view lays them out: a split's first side takes its ratio, the
/// second the rest less the 1 px seam; a side under its floor is held at 120 px, the other
/// giving way.
#[test]
fn layout_rects_follow_the_ratios_and_the_floors() {
    // pane 0 | (pane 1 over pane 2), 1001 x 401.
    let mut t = sample_tree();
    let r = t.layout_rects(1001.0, 401.0);
    assert_eq!(r[&PaneId(0)], (0.0, 0.0, 500.5, 401.0));
    assert_eq!(r[&PaneId(1)], (501.5, 0.0, 499.5, 200.5));
    assert_eq!(r[&PaneId(2)], (501.5, 201.5, 499.5, 199.5));
    // A ratio that leaves the right column under its floor: it keeps 120 px.
    t.set_ratio(&[], 0.9);
    let r = t.layout_rects(600.0, 401.0);
    assert_eq!(r[&PaneId(0)].2, 600.0 - 1.0 - 120.0);
    assert_eq!(r[&PaneId(1)].2, 120.0);
}

/// A split with the last tab of another pane takes a fresh id: the closing pane's id is not
/// given to the new pane.
#[test]
fn a_split_with_a_closing_panes_tab_takes_a_fresh_id() {
    use hacivat_ui::panes::DropEdge;
    let mut t = PaneTree::new(TabId(1));
    let right = t.split(PaneId(0), Axis::Horizontal, TabId(2));
    let new = t
        .split_with_tab(TabId(2), PaneId(0), DropEdge::Bottom)
        .unwrap();
    assert_ne!(new, right);
    assert_eq!(t.leaves(), [PaneId(0), new]);
}

// ## m5-t00a (PF-1, ruling R-T22-3)
/// Each pane at its own floor: stacked, a pane's taller floor adds to its side; side by side,
/// the taller of the two counts; a floor below 120 px is 120 px; the other axis is untouched.
#[test]
fn min_extent_by_takes_each_panes_own_floor() {
    // pane 0 over (pane 1 | pane 2).
    let mut t = PaneTree::new(TabId(1));
    let below = t.split(PaneId(0), Axis::Vertical, TabId(2));
    let right = t.split(below, Axis::Horizontal, TabId(3));
    let tall = |raised: PaneId| {
        move |pane: PaneId, along: Axis| {
            if pane == raised && along == Axis::Vertical {
                240.0
            } else {
                10.0
            }
        }
    };
    assert_eq!(
        t.root.min_extent_by(Axis::Vertical, &tall(PaneId(0))),
        240.0 + PANE_SEAM_PX + MIN_PANE_PX
    );
    assert_eq!(
        t.root.min_extent_by(Axis::Vertical, &tall(right)),
        MIN_PANE_PX + PANE_SEAM_PX + 240.0
    );
    assert_eq!(
        t.root.min_extent_by(Axis::Horizontal, &tall(right)),
        t.root.min_extent(Axis::Horizontal)
    );
    assert_eq!(
        t.root.min_extent_by(Axis::Vertical, &|_, _| MIN_PANE_PX),
        t.root.min_extent(Axis::Vertical)
    );
}
