//! Panes, splits and tabs.
//!
//! [`PaneTree`] is the model: a binary tree of splits over leaf panes, each holding tab IDs
//! (not views), serializable so a workspace can persist its layout. [`TabStrip`] draws one
//! pane's tabs: 30 px, the active tab raised to join the toolbar below.
//!
//! `Axis::Horizontal` places the two children side by side (`a` left, `b` right) and
//! `Axis::Vertical` stacks them (`a` above, `b` below).

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use hacivat_ui_core::gpui_surface::{
    Animation, AnimationExt, AnyElement, App, Bounds, ElementId, Entity, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Point, Role, SharedString,
    StatefulInteractiveElement, Styled, TextRun, Window, canvas, deferred, div, px,
};
use hacivat_ui_core::theme::{Theme, TypeStyle, popover_surface};
use serde::{Deserialize, Serialize};

pub use hacivat_ui_core::gpui_surface::Axis;

use crate::button::{hover_listener, interaction_state};
use crate::capsule::{EnvKind, env_swatch};
use crate::icon::{Icon, IconName, IconSize};
use crate::l10n::ui_text;
use crate::popover::Declare;
// ## m4b-demofix-2 (F12, R-DF-2)
use crate::tab_reveal::{REVEAL_GROW, Reveal, RevealMachine, RevealTimer, cubic_bezier};
use crate::text::{Label, TextSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PaneId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TabId(pub u32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PaneNode {
    Leaf(PaneId),
    Split {
        axis: Axis,
        /// The share of the space the first child takes.
        ratio: f32,
        a: Box<PaneNode>,
        b: Box<PaneNode>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pane {
    pub tabs: Vec<TabId>,
    pub active: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDir {
    Left,
    Right,
    Up,
    Down,
}

/// Bounds of a split ratio (the view additionally keeps each side at least 120 px).
pub const MIN_RATIO: f32 = 0.1;
pub const MAX_RATIO: f32 = 0.9;

// ## m4b-demofix-5 (F21, F22, R-DF-4): the 120 px floor in pixels.
/// The least a pane gets along either axis: the shell's tile floor (`MIN_TILE_PX`). A split
/// is refused where a half would get less ([`can_split`]), a dragged seam stops there
/// ([`PaneTree::drag_split`]), a restored layout is repaired to it ([`PaneTree::fit`]), and the
/// view lays every pane out at least this large, clipping what a too small area cannot hold.
pub const MIN_PANE_PX: f32 = 120.0;
/// The seam between the two sides of a split.
pub const PANE_SEAM_PX: f32 = 1.0;

/// The ratios a split `extent` px long on its axis may take with its first side at least
/// `min_a` px and its second at least `min_b` px (the first side gets `ratio × extent`, the
/// second the rest less the seam): within `[MIN_RATIO, MAX_RATIO]` where that range leaves both
/// sides their floors, else the pixel bounds alone. `None` when the two floors do not fit.
pub fn ratio_range(extent: f32, min_a: f32, min_b: f32) -> Option<(f32, f32)> {
    if !extent.is_finite() || extent <= 0.0 || min_a + PANE_SEAM_PX + min_b > extent {
        return None;
    }
    let lo = min_a / extent;
    let hi = (extent - PANE_SEAM_PX - min_b) / extent;
    let (clo, chi) = (lo.max(MIN_RATIO), hi.min(MAX_RATIO));
    Some(if clo <= chi { (clo, chi) } else { (lo, hi) })
}

/// Whether a pane `extent` px long on an axis can be split in two along it: a split starts
/// even, and both halves must keep [`MIN_PANE_PX`] (so 242 px or more).
pub fn can_split(extent: f32) -> bool {
    ratio_range(extent, MIN_PANE_PX, MIN_PANE_PX).is_some_and(|(lo, hi)| lo <= 0.5 && 0.5 <= hi)
}

impl PaneNode {
    // ## m4b-demofix-5 (F21, F22)
    /// The least room this node takes on `along` with every pane at [`MIN_PANE_PX`]: a split on
    /// that axis adds its sides and the seam, a split across it takes its larger side.
    pub fn min_extent(&self, along: Axis) -> f32 {
        self.min_extent_by(along, &|_, _| MIN_PANE_PX)
    }

    // ## m5-t00a (PF-1; ruling R-T22-3)
    /// [`Self::min_extent`] with each pane at its own floor on `along`, `floor(pane, along)`,
    /// never less than [`MIN_PANE_PX`] (the shell raises a pane's height floor while it shows
    /// a Run-as-script strip).
    pub fn min_extent_by(&self, along: Axis, floor: &dyn Fn(PaneId, Axis) -> f32) -> f32 {
        match self {
            PaneNode::Leaf(pane) => floor(*pane, along).max(MIN_PANE_PX),
            PaneNode::Split { axis, a, b, .. } if *axis == along => {
                a.min_extent_by(along, floor) + PANE_SEAM_PX + b.min_extent_by(along, floor)
            }
            PaneNode::Split { a, b, .. } => a
                .min_extent_by(along, floor)
                .max(b.min_extent_by(along, floor)),
        }
    }

    // ## m4b-demofix-5 fix round 1 (M-3)
    /// The first pane in layout order under this node (with the axis, it names a split while
    /// the tree around it changes).
    pub fn first_leaf(&self) -> PaneId {
        match self {
            PaneNode::Leaf(id) => *id,
            PaneNode::Split { a, .. } => a.first_leaf(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaneTree {
    pub root: PaneNode,
    pub panes: BTreeMap<PaneId, Pane>,
    pub focused: PaneId,
}

impl PaneTree {
    /// One pane (id 0) holding `first_tab`.
    pub fn new(first_tab: TabId) -> Self {
        let id = PaneId(0);
        Self {
            root: PaneNode::Leaf(id),
            panes: BTreeMap::from([(
                id,
                Pane {
                    tabs: vec![first_tab],
                    active: 0,
                },
            )]),
            focused: id,
        }
    }

    /// Splits `pane`: it keeps its place and a new pane holding `new_tab` takes the second half.
    /// The new pane gets the focus. An unknown `pane` changes nothing and returns it.
    pub fn split(&mut self, pane: PaneId, axis: Axis, new_tab: TabId) -> PaneId {
        if !self.panes.contains_key(&pane) {
            return pane;
        }
        let new = PaneId(self.panes.keys().next_back().map_or(0, |id| id.0 + 1));
        self.panes.insert(
            new,
            Pane {
                tabs: vec![new_tab],
                active: 0,
            },
        );
        replace_leaf(&mut self.root, pane, &mut |leaf| PaneNode::Split {
            axis,
            ratio: 0.5,
            a: Box::new(leaf),
            b: Box::new(PaneNode::Leaf(new)),
        });
        self.focused = new;
        new
    }

    /// Closes `tab` in `pane` and returns the pane's active tab afterwards. Closing the active
    /// tab activates its left neighbour (its right one for the first tab). A pane left empty
    /// disappears and its sibling takes the space, unless it is the only pane.
    pub fn close_tab(&mut self, pane: PaneId, tab: TabId) -> Option<TabId> {
        let p = self.panes.get_mut(&pane)?;
        let at = p.tabs.iter().position(|&t| t == tab)?;
        p.tabs.remove(at);
        if p.tabs.is_empty() {
            p.active = 0;
            if self.panes.len() > 1 {
                self.remove_pane(pane);
            }
            return None;
        }
        if at < p.active || (at == p.active && at > 0) {
            p.active -= 1;
        }
        p.active = p.active.min(p.tabs.len() - 1);
        Some(p.tabs[p.active])
    }

    fn remove_pane(&mut self, pane: PaneId) {
        let order = self.leaves();
        self.panes.remove(&pane);
        let root = std::mem::replace(&mut self.root, PaneNode::Leaf(pane));
        if let Some(root) = without_leaf(root, pane) {
            self.root = root;
        }
        if self.focused == pane {
            let at = order.iter().position(|&p| p == pane).unwrap_or(0);
            self.focused = at
                .checked_sub(1)
                .and_then(|i| order.get(i))
                .or_else(|| order.get(at + 1))
                .copied()
                .unwrap_or(self.focused);
        }
    }

    /// The leaves in layout order (left to right, top to bottom).
    pub fn leaves(&self) -> Vec<PaneId> {
        fn walk(node: &PaneNode, out: &mut Vec<PaneId>) {
            match node {
                PaneNode::Leaf(id) => out.push(*id),
                PaneNode::Split { a, b, .. } => {
                    walk(a, out);
                    walk(b, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &mut out);
        out
    }

    /// Moves the focus to the neighbouring pane in `dir`; nothing happens at an edge.
    pub fn move_focus(&mut self, dir: FocusDir) {
        let rects = self.rects();
        let Some(cur) = rects.get(&self.focused).copied() else {
            return;
        };
        let overlap = |a0: f32, a1: f32, b0: f32, b1: f32| (a1.min(b1) - a0.max(b0)).max(0.0);
        const EPS: f32 = 1e-4;
        let mut best: Option<(f32, f32, PaneId)> = None;
        for (&id, r) in &rects {
            if id == self.focused {
                continue;
            }
            let (gap, along) = match dir {
                FocusDir::Right => (r.0 - cur.2, overlap(cur.1, cur.3, r.1, r.3)),
                FocusDir::Left => (cur.0 - r.2, overlap(cur.1, cur.3, r.1, r.3)),
                FocusDir::Down => (r.1 - cur.3, overlap(cur.0, cur.2, r.0, r.2)),
                FocusDir::Up => (cur.1 - r.3, overlap(cur.0, cur.2, r.0, r.2)),
            };
            if gap < -EPS || along <= EPS {
                continue;
            }
            let better = best.is_none_or(|(g, o, _)| gap < g - EPS || (gap < g + EPS && along > o));
            if better {
                best = Some((gap, along, id));
            }
        }
        if let Some((_, _, id)) = best {
            self.focused = id;
        }
    }

    /// Pane rectangles in the unit square as `(x0, y0, x1, y1)`.
    fn rects(&self) -> BTreeMap<PaneId, (f32, f32, f32, f32)> {
        fn walk(
            node: &PaneNode,
            r: (f32, f32, f32, f32),
            out: &mut BTreeMap<PaneId, (f32, f32, f32, f32)>,
        ) {
            match node {
                PaneNode::Leaf(id) => {
                    out.insert(*id, r);
                }
                PaneNode::Split { axis, ratio, a, b } => {
                    let (x0, y0, x1, y1) = r;
                    let (ra, rb) = match axis {
                        Axis::Horizontal => {
                            let x = x0 + (x1 - x0) * ratio;
                            ((x0, y0, x, y1), (x, y0, x1, y1))
                        }
                        Axis::Vertical => {
                            let y = y0 + (y1 - y0) * ratio;
                            ((x0, y0, x1, y), (x0, y, x1, y1))
                        }
                    };
                    walk(a, ra, out);
                    walk(b, rb, out);
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.root, (0.0, 0.0, 1.0, 1.0), &mut out);
        out
    }

    /// Sets the ratio of the split at `path` (`false` = first child, `true` = second, from the
    /// root), clamped to [0.1, 0.9]; a non-finite ratio is ignored. A path that does not end at a split changes nothing.
    pub fn set_ratio(&mut self, path: &[bool], ratio: f32) {
        if !ratio.is_finite() {
            return;
        }
        let mut node = &mut self.root;
        for &second in path {
            match node {
                PaneNode::Split { a, b, .. } => node = if second { b } else { a },
                PaneNode::Leaf(_) => return,
            }
        }
        if let PaneNode::Split { ratio: r, .. } = node {
            *r = ratio.clamp(MIN_RATIO, MAX_RATIO);
        }
    }

    // ## m4b-demofix-5 (F21, F22, R-DF-4)

    /// The node at `path` (`false` = first child, `true` = second, from the root).
    pub fn node_at(&self, path: &[bool]) -> Option<&PaneNode> {
        let mut node = &self.root;
        for &second in path {
            match node {
                PaneNode::Split { a, b, .. } => node = if second { b } else { a },
                PaneNode::Leaf(_) => return None,
            }
        }
        Some(node)
    }

    /// The innermost split holding `pane`: its path, and whether the pane is on its second
    /// side. `None` for the only pane or an unknown one.
    pub fn split_of(&self, pane: PaneId) -> Option<(Vec<bool>, bool)> {
        fn walk(node: &PaneNode, pane: PaneId, path: &mut Vec<bool>) -> Option<Option<bool>> {
            match node {
                PaneNode::Leaf(id) => (*id == pane).then_some(None),
                PaneNode::Split { a, b, .. } => {
                    for (second, child) in [(false, a), (true, b)] {
                        path.push(second);
                        if let Some(found) = walk(child, pane, path) {
                            if found.is_none() {
                                // The leaf itself: this split is its innermost one.
                                path.pop();
                                return Some(Some(second));
                            }
                            return Some(found);
                        }
                        path.pop();
                    }
                    None
                }
            }
        }
        let mut path = Vec::new();
        let second = walk(&self.root, pane, &mut path)??;
        Some((path, second))
    }

    // ## m4b-demofix-5 fix round 1 (I-5)
    /// The nearest split on `axis` above `pane`: its path, and whether the pane is on its
    /// second side. `None` when no split on that axis holds it.
    pub fn split_on(&self, pane: PaneId, axis: Axis) -> Option<(Vec<bool>, bool)> {
        fn walk(
            node: &PaneNode,
            pane: PaneId,
            axis: Axis,
            path: &mut Vec<bool>,
            best: &mut Option<(Vec<bool>, bool)>,
        ) -> bool {
            match node {
                PaneNode::Leaf(id) => *id == pane,
                PaneNode::Split { axis: on, a, b, .. } => {
                    for (second, child) in [(false, a), (true, b)] {
                        path.push(second);
                        let found = walk(child, pane, axis, path, best);
                        path.pop();
                        if found {
                            // The deepest split on the axis is met first on the way back up.
                            if *on == axis && best.is_none() {
                                *best = Some((path.clone(), second));
                            }
                            return true;
                        }
                    }
                    false
                }
            }
        }
        let mut best = None;
        walk(&self.root, pane, axis, &mut Vec::new(), &mut best);
        best
    }

    // ## m4b-demofix-9 fix round 1 (M3)
    /// Every split on `axis` above `pane`, the nearest first: its path, and whether the pane is
    /// on its second side. Empty when no split on that axis holds it.
    pub fn splits_on(&self, pane: PaneId, axis: Axis) -> Vec<(Vec<bool>, bool)> {
        fn walk(
            node: &PaneNode,
            pane: PaneId,
            axis: Axis,
            path: &mut Vec<bool>,
            out: &mut Vec<(Vec<bool>, bool)>,
        ) -> bool {
            match node {
                PaneNode::Leaf(id) => *id == pane,
                PaneNode::Split { axis: on, a, b, .. } => {
                    for (second, child) in [(false, a), (true, b)] {
                        path.push(second);
                        let found = walk(child, pane, axis, path, out);
                        path.pop();
                        if found {
                            // On the way back up: the deepest split comes first.
                            if *on == axis {
                                out.push((path.clone(), second));
                            }
                            return true;
                        }
                    }
                    false
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, pane, axis, &mut Vec::new(), &mut out);
        out
    }

    /// Moves the seam of the split at `path`, `extent` px long on its axis, to `at` px from
    /// its start: each side keeps its floor ([`PaneNode::min_extent`]); where the two floors do
    /// not fit, nothing moves (## m4b-demofix-5 fix round 1, I-2: the user's ratio is kept).
    /// Whether the ratio changed.
    pub fn drag_split(&mut self, path: &[bool], extent: f32, at: f32) -> bool {
        if !at.is_finite() {
            return false;
        }
        let mut node = &mut self.root;
        for &second in path {
            match node {
                PaneNode::Split { a, b, .. } => node = if second { b } else { a },
                PaneNode::Leaf(_) => return false,
            }
        }
        let PaneNode::Split { axis, ratio, a, b } = node else {
            return false;
        };
        let (min_a, min_b) = (a.min_extent(*axis), b.min_extent(*axis));
        let Some((lo, hi)) = ratio_range(extent, min_a, min_b) else {
            return false;
        };
        let next = (at / extent).clamp(lo, hi);
        let changed = next != *ratio;
        *ratio = next;
        changed
    }

    /// Repairs every split ratio for an area `width` × `height` px: each side keeps its floor
    /// where it fits (a ratio that already does is kept exactly); where it does not, the ratio
    /// is kept as the user left it (## m4b-demofix-5 fix round 1, I-2; the view then lays every
    /// pane out at the floor and clips what does not fit).
    pub fn fit(&mut self, width: f32, height: f32) {
        fn fit_node(node: &mut PaneNode, w: f32, h: f32) {
            let PaneNode::Split { axis, ratio, a, b } = node else {
                return;
            };
            let extent = match axis {
                Axis::Horizontal => w,
                Axis::Vertical => h,
            };
            let (min_a, min_b) = (a.min_extent(*axis), b.min_extent(*axis));
            if let Some((lo, hi)) = ratio_range(extent, min_a, min_b) {
                *ratio = ratio.clamp(lo, hi);
            }
            let first = *ratio * extent.max(0.0);
            let second = (extent - PANE_SEAM_PX - first).max(0.0);
            match axis {
                Axis::Horizontal => {
                    fit_node(a, first, h);
                    fit_node(b, second, h);
                }
                Axis::Vertical => {
                    fit_node(a, w, first);
                    fit_node(b, w, second);
                }
            }
        }
        fit_node(&mut self.root, width, height);
    }

    /// Activates tab `idx` of `pane` and focuses the pane. An out-of-range index changes nothing.
    pub fn activate(&mut self, pane: PaneId, idx: usize) {
        if let Some(p) = self.panes.get_mut(&pane)
            && idx < p.tabs.len()
        {
            p.active = idx;
            self.focused = pane;
        }
    }

    // ## m4b-tabdrag-1 (R-TD-1..R-TD-4): moving a tab, by drag or from the keyboard.

    /// The pane holding `tab`, and its index there.
    pub fn find_tab(&self, tab: TabId) -> Option<(PaneId, usize)> {
        self.panes
            .iter()
            .find_map(|(id, p)| Some((*id, p.tabs.iter().position(|t| *t == tab)?)))
    }

    /// Takes the tab at `at` out of `pane`, its active index kept on the same tab, or moved as
    /// [`PaneTree::close_tab`] moves it when the active tab is the one taken.
    fn take_tab(&mut self, pane: PaneId, at: usize) -> Option<TabId> {
        let p = self.panes.get_mut(&pane)?;
        if at >= p.tabs.len() {
            return None;
        }
        let tab = p.tabs.remove(at);
        if at < p.active || (at == p.active && at > 0) {
            p.active -= 1;
        }
        p.active = p.active.min(p.tabs.len().saturating_sub(1));
        Some(tab)
    }

    /// Moves `tab` into pane `to` at `index` (among `to`'s tabs once `tab` left them; past the
    /// end appends): it becomes the active tab there and `to` gets the focus. A pane it leaves
    /// empty closes and its sibling takes the room, as closing its last tab does. Whether
    /// `tab` and `to` exist (nothing changes otherwise).
    pub fn move_tab(&mut self, tab: TabId, to: PaneId, index: usize) -> bool {
        let Some((from, at)) = self.find_tab(tab) else {
            return false;
        };
        if !self.panes.contains_key(&to) {
            return false;
        }
        self.take_tab(from, at);
        if from != to && self.panes.get(&from).is_some_and(|p| p.tabs.is_empty()) {
            self.remove_pane(from);
        }
        let Some(p) = self.panes.get_mut(&to) else {
            return false;
        };
        let index = index.min(p.tabs.len());
        p.tabs.insert(index, tab);
        p.active = index;
        self.focused = to;
        true
    }

    /// Moves the focused pane's active tab one place left (or right, `forward`); it stays
    /// active. Whether it moved (nothing at either end).
    pub fn shift_active_tab(&mut self, forward: bool) -> bool {
        let Some(p) = self.panes.get_mut(&self.focused) else {
            return false;
        };
        let at = p.active;
        let to = if forward {
            at + 1
        } else {
            match at.checked_sub(1) {
                Some(to) => to,
                None => return false,
            }
        };
        if to >= p.tabs.len() {
            return false;
        }
        p.tabs.swap(at, to);
        p.active = to;
        true
    }

    /// Moves `tab` into a new pane split off `target` on `edge` (an even split, as
    /// [`PaneTree::split`] makes): the new pane gets the focus. A pane `tab` leaves empty closes
    /// first. `None`, and nothing changes, for an unknown tab or pane, or when `tab` is the only
    /// tab of `target` itself (a pane keeps at least one tab).
    pub fn split_with_tab(&mut self, tab: TabId, target: PaneId, edge: DropEdge) -> Option<PaneId> {
        let (from, at) = self.find_tab(tab)?;
        let alone = self.panes.get(&from).is_some_and(|p| p.tabs.len() == 1);
        if !self.panes.contains_key(&target) || (from == target && alone) {
            return None;
        }
        // ## m4b-tabdrag-1 fix round 1 (M2): the new pane's id is taken before the source pane
        // may close, so no id is used twice in one move.
        let new = PaneId(self.panes.keys().next_back().map_or(0, |id| id.0 + 1));
        self.take_tab(from, at);
        if alone {
            self.remove_pane(from);
        }
        self.panes.insert(
            new,
            Pane {
                tabs: vec![tab],
                active: 0,
            },
        );
        let axis = edge.axis();
        let second = edge.second();
        replace_leaf(&mut self.root, target, &mut |leaf| {
            let fresh = Box::new(PaneNode::Leaf(new));
            let (a, b) = if second {
                (Box::new(leaf), fresh)
            } else {
                (fresh, Box::new(leaf))
            };
            PaneNode::Split {
                axis,
                ratio: 0.5,
                a,
                b,
            }
        });
        self.focused = new;
        Some(new)
    }

    // ## m4b-tabdrag-1 fix round 1 (I1)
    /// Each pane's rectangle `(x, y, w, h)` in an area `w` × `h` px, as the view lays the tree
    /// out: a split's first side takes `ratio` of its extent and the second the rest less the
    /// 1 px seam; a side under its floor ([`PaneNode::min_extent`]) is held there, the other
    /// side giving way down to its own (where both floors do not fit, both stay at theirs and
    /// the area clips them).
    pub fn layout_rects(&self, w: f32, h: f32) -> BTreeMap<PaneId, (f32, f32, f32, f32)> {
        fn walk(
            node: &PaneNode,
            r: (f32, f32, f32, f32),
            out: &mut BTreeMap<PaneId, (f32, f32, f32, f32)>,
        ) {
            match node {
                PaneNode::Leaf(id) => {
                    out.insert(*id, r);
                }
                PaneNode::Split { axis, ratio, a, b } => {
                    let (x, y, w, h) = r;
                    let extent = match axis {
                        Axis::Horizontal => w,
                        Axis::Vertical => h,
                    };
                    let (min_a, min_b) = (a.min_extent(*axis), b.min_extent(*axis));
                    let free = extent - PANE_SEAM_PX;
                    let mut first = ratio * extent;
                    if free - first < min_b {
                        first = free - min_b;
                    }
                    first = first.max(min_a);
                    let second = (free - first).max(min_b);
                    let (ra, rb) = match axis {
                        Axis::Horizontal => {
                            ((x, y, first, h), (x + first + PANE_SEAM_PX, y, second, h))
                        }
                        Axis::Vertical => {
                            ((x, y, w, first), (x, y + first + PANE_SEAM_PX, w, second))
                        }
                    };
                    walk(a, ra, out);
                    walk(b, rb, out);
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.root, (0.0, 0.0, w, h), &mut out);
        out
    }

    /// Activates the focused pane's next tab, wrapping around.
    pub fn next_tab(&mut self) {
        self.step_tab(true);
    }

    /// Activates the focused pane's previous tab, wrapping around.
    pub fn prev_tab(&mut self) {
        self.step_tab(false);
    }

    fn step_tab(&mut self, forward: bool) {
        if let Some(p) = self.panes.get_mut(&self.focused) {
            let n = p.tabs.len();
            if n > 0 {
                p.active = if forward {
                    (p.active + 1) % n
                } else {
                    (p.active + n - 1) % n
                };
            }
        }
    }
}

// ## m4b-tabdrag-1 (R-TD-2, R-TD-3)
/// A side of a pane where a dragged tab can land: a new split on that side holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl DropEdge {
    /// The axis of the split a drop on this side makes.
    pub fn axis(self) -> Axis {
        match self {
            DropEdge::Left | DropEdge::Right => Axis::Horizontal,
            DropEdge::Top | DropEdge::Bottom => Axis::Vertical,
        }
    }

    /// Whether the new pane is the split's second side (right or below).
    pub fn second(self) -> bool {
        matches!(self, DropEdge::Right | DropEdge::Bottom)
    }
}

/// Where in a pane's body a dragged tab is: on one of its four edges, or in its centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BodyZone {
    Edge(DropEdge),
    Center,
}

/// How deep an edge zone reaches into a pane's body, as a share of the body's width (left,
/// right) or height (top, bottom).
pub const EDGE_ZONE_SHARE: f32 = 0.25;

/// The zone of a body `w` × `h` px at `(x, y)` px from its top-left corner (R-TD-2): the edge
/// the point is relatively nearest when it is within [`EDGE_ZONE_SHARE`] of it (a corner goes
/// to the nearer edge; a tie to left, right, top, bottom in that order), else the centre.
pub fn body_zone(x: f32, y: f32, w: f32, h: f32) -> BodyZone {
    if !(w > 0.0 && h > 0.0) {
        return BodyZone::Center;
    }
    let (fx, fy) = ((x / w).clamp(0.0, 1.0), (y / h).clamp(0.0, 1.0));
    let mut best = (EDGE_ZONE_SHARE, None);
    for (d, edge) in [
        (fx, DropEdge::Left),
        (1.0 - fx, DropEdge::Right),
        (fy, DropEdge::Top),
        (1.0 - fy, DropEdge::Bottom),
    ] {
        if d < best.0 {
            best = (d, Some(edge));
        }
    }
    best.1.map_or(BodyZone::Center, BodyZone::Edge)
}

/// Where a dragged tab whose left edge is at `x` lands in a strip whose first tab starts at
/// `left` and whose tabs are `widths` wide in order (the dragged tab left out): before the first
/// tab whose middle is right of `x`, else at the end. So a tab dragged from its place lands
/// there again until its edge passes a neighbour's middle (R-TD-1).
pub fn strip_index(left: f32, widths: &[f32], x: f32) -> usize {
    let mut at = left;
    for (i, w) in widths.iter().enumerate() {
        if x < at + w / 2.0 {
            return i;
        }
        at += w;
    }
    widths.len()
}

/// Replaces the leaf `id` with `f(leaf)`.
fn replace_leaf(node: &mut PaneNode, id: PaneId, f: &mut impl FnMut(PaneNode) -> PaneNode) {
    match node {
        PaneNode::Leaf(leaf) if *leaf == id => {
            let old = std::mem::replace(node, PaneNode::Leaf(id));
            *node = f(old);
        }
        PaneNode::Leaf(_) => {}
        PaneNode::Split { a, b, .. } => {
            replace_leaf(a, id, f);
            replace_leaf(b, id, f);
        }
    }
}

/// `node` without the leaf `id`; the sibling of a removed leaf takes its parent's place.
fn without_leaf(node: PaneNode, id: PaneId) -> Option<PaneNode> {
    match node {
        PaneNode::Leaf(leaf) => (leaf != id).then_some(PaneNode::Leaf(leaf)),
        PaneNode::Split { axis, ratio, a, b } => {
            match (without_leaf(*a, id), without_leaf(*b, id)) {
                (Some(a), Some(b)) => Some(PaneNode::Split {
                    axis,
                    ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (a, b) => a.or(b),
            }
        }
    }
}

/// How the environment of a tab is marked (a 7 px swatch; production is red).
pub type EnvMark = EnvKind;

/// What a tab shows. Only the active or hovered tab shows its close button. The strip is rebuilt every frame from IDs, so `title` may be a rendered
/// string.
#[derive(Debug, Clone)]
pub struct TabSpec {
    pub id: TabId,
    pub title: SharedString,
    /// `Data` and `Catalog` titles (file and table names) are set in mono.
    pub title_source: TextSource,
    /// Unsaved changes: a dot after the title.
    pub dirty: bool,
    pub env: Option<EnvMark>,
    // ## m4b-t21-shots (named item; ruling (d), R-T2-5 d)
    /// The title drawn in two parts ([`TitleParts`]). `title` stays the tab's accessible name.
    /// `None`: one ellipsizing title, as before.
    pub parts: Option<TitleParts>,
}

// ## m4b-t21-shots fix round 2 (named item; N-I2, ruling R-T21-1)
/// A two-part tab title. The head (a script's file name) ellipsizes down to its first four
/// visible characters; the tail (" · connection") never ellipsizes. Only when the active tab
/// would still overflow the strip with its head at that floor does it show `tail_short` (the
/// connection shortened in the middle, both ends kept) instead. An inactive tab that does not
/// fit collapses to its icon and marks.
#[derive(Debug, Clone, PartialEq)]
pub struct TitleParts {
    pub head: SharedString,
    pub tail: SharedString,
    pub tail_short: Option<SharedString>,
}

/// The width each pane's tab strip had in the last frame (the room the next frame plans with).
// ## m4b-t22-pre (T21 r2): keyed by (window, pane); a closed window's widths go
// (`on_window_closed`, hooked on the first width), and a closed pane's when its workspace next
// draws ([`keep_strip_widths`]).
#[derive(Default)]
struct StripWidths {
    widths: std::collections::HashMap<(u64, usize), f32>,
    hooked: bool,
}

impl hacivat_ui_core::gpui_surface::Global for StripWidths {}

// ## m4b-t22-pre (named items, T21 r2)
/// Drops the recorded strip widths of `window`'s panes that are not in `live` (closed panes).
/// The pane tree's owner calls it as it draws.
pub fn keep_strip_widths(window: &Window, live: impl IntoIterator<Item = PaneId>, cx: &mut App) {
    if !cx.has_global::<StripWidths>() {
        return;
    }
    let win = window.window_handle().window_id().as_u64();
    let live: std::collections::HashSet<usize> = live.into_iter().map(|p| p.0 as usize).collect();
    cx.global_mut::<StripWidths>()
        .widths
        .retain(|(w, pane), _| *w != win || live.contains(pane));
}

/// How many strip widths are recorded (tests: none is kept for a closed window or pane).
pub fn strip_widths_held(cx: &App) -> usize {
    cx.try_global::<StripWidths>().map_or(0, |g| g.widths.len())
}

type TabHandler = Rc<dyn Fn(PaneId, TabId, &mut Window, &mut App)>;
// ## m4b-tabdrag-1
type PressHandler = Rc<dyn Fn(PaneId, TabId, Point<Pixels>, &mut Window, &mut App)>;

// ## m4b-tabdrag-1 (R-TD-1, R-TD-5): a tab being dragged, as one strip draws it.
/// A gap the strip opens (or closes) before one of its tabs, where a dragged tab would land.
#[derive(Debug, Clone, PartialEq)]
pub struct StripGap {
    /// Before the `index`-th of the tabs drawn (the lifted tab left out); at the end past them.
    pub index: usize,
    /// The gap's full width (the dragged tab's).
    pub width: f32,
    /// Names the gap's animation: a new number opens (or closes) it again.
    pub seq: u64,
    /// Whether it opens (or closes) over the motion tokens' commit duration; else at once (the
    /// gap the dragged tab leaves at the drag's start, so nothing moves then).
    pub animate: bool,
}

/// A tab drag in progress, as one strip draws it. Every strip gets one while a tab is
/// dragged: the hover reveal and the hover fills rest then.
#[derive(Debug, Clone, PartialEq)]
pub struct StripDrag {
    /// The dragged tab, when it is one of this strip's: laid out empty (the gap takes its
    /// place while the pointer is on its strip).
    pub lifted: Option<TabId>,
    /// Where the dragged tab would land in this strip: the gap, holding its ghost.
    pub gap: Option<StripGap>,
    /// The gap this strip had a moment ago, closing.
    pub closing: Option<StripGap>,
    /// The dragged tab's title (its ghost in the gap).
    pub title: SharedString,
    pub title_source: TextSource,
}

/// One strip's geometry as the last frame laid it out: the strip's bounds and each tab's, in
/// order (window coordinates; a lifted tab is not recorded).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StripGeometry {
    pub strip: Option<Bounds<Pixels>>,
    pub tabs: Vec<(TabId, Bounds<Pixels>)>,
}

/// Where a strip records its [`StripGeometry`].
pub type StripProbe = Rc<std::cell::RefCell<StripGeometry>>;

/// The ghost tab's title (`#tab-ghost-title`): in a strip's gap and on the chip that follows
/// the pointer.
pub const TAB_GHOST_TITLE_ID: &str = "tab-ghost-title";

/// The ghost of a dragged tab: the tab's icon and title on the blue tint, outlined blue, `w` px
/// wide and a strip tall.
pub fn ghost_tab(
    title: SharedString,
    source: TextSource,
    w: f32,
    theme: &Theme,
) -> hacivat_ui_core::gpui_surface::Div {
    let t = theme.tokens;
    let c = &t.colors;
    let style = tab_style(source, t);
    div()
        .debug_selector(|| "tab-ghost".to_string())
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .w(px(w))
        .h(px(t.spacing.panel_header_height))
        .px(px(TAB_PAD_X))
        .gap(px(TAB_GAP))
        .overflow_hidden()
        .bg(c.blue_tint.to_hsla())
        .border_1()
        .border_color(c.blue.to_hsla())
        .child(
            Icon::new(IconName::FileCode)
                .size(TAB_ICON)
                .color(c.text_2.to_hsla()),
        )
        .child(
            div()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .overflow_hidden()
                .child(
                    Label::new(title, source, style, c.text_2.to_hsla())
                        .truncate(true)
                        .id(TAB_GHOST_TITLE_ID),
                ),
        )
}

/// One pane's tab strip.
pub struct TabStrip {
    pane: PaneId,
    tabs: Vec<TabSpec>,
    active: usize,
    on_activate: Option<TabHandler>,
    on_close: Option<TabHandler>,
    // ## m4b-tabdrag-1
    on_press: Option<PressHandler>,
    drag: Option<StripDrag>,
    probe: Option<StripProbe>,
}

impl TabStrip {
    pub fn new(pane: PaneId, tabs: Vec<TabSpec>) -> Self {
        Self {
            pane,
            tabs,
            active: 0,
            on_activate: None,
            on_close: None,
            on_press: None,
            drag: None,
            probe: None,
        }
    }

    // ## m4b-tabdrag-1
    /// A left press on a tab (not on its close button), at the pointer's position: where a
    /// drag may start.
    pub fn on_press(
        mut self,
        handler: impl Fn(PaneId, TabId, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }

    /// A tab drag in progress (`None`: none).
    pub fn drag(mut self, drag: Option<StripDrag>) -> Self {
        self.drag = drag;
        self
    }

    /// Records the strip's geometry in `probe` as it lays out.
    pub fn probe(mut self, probe: StripProbe) -> Self {
        self.probe = Some(probe);
        self
    }

    /// The index of the active tab (the pane's `active`).
    pub fn active(mut self, active: usize) -> Self {
        self.active = active;
        self
    }

    pub fn on_activate(
        mut self,
        handler: impl Fn(PaneId, TabId, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_activate = Some(Rc::new(handler));
        self
    }

    /// A click on a tab's close button, or a middle click on the tab (## m4b-tabdrag-1).
    pub fn on_close(
        mut self,
        handler: impl Fn(PaneId, TabId, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }
}

impl IntoElement for TabStrip {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        crate::popover::lazy(move |window, cx| self.build(window, cx)).into_any_element()
    }
}

// ## m3c-narrow (F12)
/// A tab title's id (`#tab-title` in the text registry's paths).
pub const TAB_TITLE_ID: &str = "tab-title";
// ## m4b-t21-shots (named item)
/// The never-ellipsized tail of a two-part title (`#tab-title-conn`).
pub const TAB_TITLE_TAIL_ID: &str = "tab-title-conn";
/// How many visible characters of a two-part title's head always show (ruling (d)).
const HEAD_FLOOR_CHARS: usize = 4;
// ## m4b-t22-pre (T21 r3): one source for the tab's layout and the strip's plan.
/// A tab's padding, each side.
const TAB_PAD_X: f32 = 12.0;
/// The gap between a tab's children.
const TAB_GAP: f32 = 7.0;
/// A tab's right border.
const TAB_BORDER: f32 = 1.0;
/// The dirty dot.
const DIRTY_W: f32 = 6.0;
/// The tab's icon and its close button's icon.
const TAB_ICON: IconSize = IconSize::Chrome;
/// An inactive tab's flex shrink against the active tab's 1: in a strip too narrow for its tabs
/// the inactive tabs give their width first.
const INACTIVE_TAB_SHRINK: f32 = 1000.0;
// ## m4b-demofix-2 fix round 1 (I1)
/// A hovered inactive tab's close button and the gap before it.
fn hover_close_w() -> f32 {
    TAB_ICON.px() + TAB_GAP
}

// ## m4b-t21-shots (named items; ruling (d), R-T2-5 d)
/// The width `text` shapes to on one line in `style`.
fn shaped_width(text: &str, style: TypeStyle, ink: Hsla, window: &Window) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: hacivat_ui_core::fonts::font_for(&style),
        color: ink,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(
                SharedString::from(text.to_string()),
                px(style.size_px),
                &[run],
                None,
            )
            .width,
    )
}

/// A two-part title's measured widths: the whole head, its floor, the tail (and its short form).
#[derive(Debug, Clone, Copy)]
struct Measured {
    head: f32,
    floor: f32,
    tail: f32,
    tail_short: Option<f32>,
}

impl Measured {
    fn of(parts: &TitleParts, style: TypeStyle, ink: Hsla, window: &Window) -> Measured {
        let head = shaped_width(&parts.head, style, ink, window);
        let floor = crate::text::floor_prefix(&parts.head, HEAD_FLOOR_CHARS)
            .map_or(head, |f| shaped_width(&f, style, ink, window).min(head));
        // One pixel of slack: the label measures what it paints, rounding included.
        Measured {
            head,
            floor,
            tail: shaped_width(&parts.tail, style, ink, window) + 1.0,
            tail_short: parts
                .tail_short
                .as_ref()
                .map(|t| shaped_width(t, style, ink, window) + 1.0),
        }
    }
}

/// How the strip draws one tab this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fit {
    /// As built: a two-part title whose head gives way first, or one ellipsizing title.
    Title,
    /// An inactive two-part tab that does not fit: its icon and marks only.
    Collapsed,
    /// The active two-part tab that overflows even with its head at the floor: the short tail.
    Short,
}

/// The width of a tab's chrome: padding, icon, border, its marks and the gaps between its
/// children (`title`: whether a title is one of them). Read from the constants the tab is laid
/// out with (T21 r3).
fn chrome(tab: &TabSpec, active: bool, title: bool) -> f32 {
    let marks = [
        (tab.env.is_some(), crate::capsule::MARK_PX),
        (tab.dirty, DIRTY_W),
        (active, TAB_ICON.px()),
    ];
    let mut w = 2.0 * TAB_PAD_X + TAB_ICON.px() + TAB_BORDER;
    let mut children = 1;
    if title {
        children += 1;
    }
    for (shown, width) in marks {
        if shown {
            w += width;
            children += 1;
        }
    }
    w + TAB_GAP * (children - 1) as f32
}

/// A tab's width with its whole title: its chrome and its title (a two-part title with a
/// pixel of slack per part, as measured).
fn natural_width(tab: &TabSpec, active: bool, measured: Option<Measured>, title: f32) -> f32 {
    chrome(tab, active, true) + measured.map_or(title, |m| m.head + 1.0 + m.tail)
}

// ## m4b-t22-pre (named item, T21 r3)
/// The width the strip's plan gives `tab` drawn whole (`active`: with its close button), for
/// tests that hold it against the laid-out tab.
pub fn planned_tab_width(tab: &TabSpec, active: bool, window: &Window, cx: &App) -> f32 {
    let t = Theme::get(cx).tokens;
    let style = tab_style(tab.title_source, t);
    let ink = t.colors.text.to_hsla();
    let measured = tab
        .parts
        .as_ref()
        .map(|p| Measured::of(p, style, ink, window));
    natural_width(
        tab,
        active,
        measured,
        shaped_width(&tab.title, style, ink, window),
    )
}

// ## m4b-demofix-2 (F11)
/// The narrowest width the strip's plan counts for `tab` drawn with its title: its chrome
/// plus, for a two-part title, the head's floor and the whole tail; the active one-part title
/// whole; an inactive one-part title may give way to nothing (its chrome only). Since F11 the
/// strip lays an inactive tab out no narrower than this (it was the plan's assumption only).
fn floor_width(tab: &TabSpec, active: bool, measured: Option<Measured>, title: f32) -> f32 {
    match measured {
        Some(m) => chrome(tab, active, true) + m.floor + m.tail,
        None if active => chrome(tab, true, true) + title,
        None => chrome(tab, false, false),
    }
}

/// [`floor_width`] for tests that hold a laid-out tab against it.
// ## m4b-demofix-2 fix round 1 (M5): a test seam.
#[doc(hidden)]
pub fn planned_tab_floor(tab: &TabSpec, active: bool, window: &Window, cx: &App) -> f32 {
    let t = Theme::get(cx).tokens;
    let style = tab_style(tab.title_source, t);
    let ink = t.colors.text.to_hsla();
    let measured = tab
        .parts
        .as_ref()
        .map(|p| Measured::of(p, style, ink, window));
    floor_width(
        tab,
        active,
        measured,
        shaped_width(&tab.title, style, ink, window),
    )
}

/// The width of an inactive tab collapsed to its icon and marks ([`Fit::Collapsed`]).
#[doc(hidden)]
pub fn collapsed_tab_width(tab: &TabSpec) -> f32 {
    chrome(tab, false, false)
}

/// The type style a tab title of `source` is drawn in.
fn tab_style(source: TextSource, t: &hacivat_ui_core::theme::ThemeTokens) -> TypeStyle {
    match source {
        TextSource::Data | TextSource::Catalog => TypeStyle {
            size_px: 12.0,
            line_height: 12.0 * 1.35,
            ..t.type_ramp.code
        },
        _ => t.type_ramp.body,
    }
}

/// Plans each tab's [`Fit`] for a strip `room` px wide (the last frame's; `None`: everything
/// as built). Ruling (d) and R-T21-1: the tabs fit whole, else the inactive tabs give way
/// (their file names first, by flex), else the inactive two-part tabs collapse to their icons,
/// and only then does the active tab show its short connection. Since demofix-2 fix round 1
/// (I1) the titles stay only where one hovered inactive tab's close button fits too.
fn plan(
    tabs: &[TabSpec],
    active: usize,
    measured: &[Option<Measured>],
    titles: &[f32],
    room: Option<f32>,
) -> Vec<Fit> {
    let mut fits = vec![Fit::Title; tabs.len()];
    let Some(room) = room else {
        return fits;
    };
    let natural = |i: usize| natural_width(&tabs[i], i == active, measured[i], titles[i]);
    let min = |i: usize| floor_width(&tabs[i], i == active, measured[i], titles[i]);
    // ## m4b-demofix-2 fix round 1 (I1): the close button of the one inactive tab the pointer
    // may rest on. Where the inactive two-part titles keep their titles, the strip holds that
    // tab at its floor plus its close button, so it is budgeted here, hovered or not (the plan
    // never changes under the pointer).
    let hover_close = if (0..tabs.len()).any(|i| i != active && measured[i].is_some()) {
        hover_close_w()
    } else {
        0.0
    };
    if (0..tabs.len()).map(natural).sum::<f32>() + hover_close <= room {
        return fits;
    }
    let others_min: f32 = (0..tabs.len()).filter(|&i| i != active).map(min).sum();
    let active_min = if active < tabs.len() {
        min(active)
    } else {
        0.0
    };
    if active_min + others_min + hover_close <= room {
        return fits;
    }
    let mut others = 0.0;
    for i in (0..tabs.len()).filter(|&i| i != active) {
        if measured[i].is_some() {
            fits[i] = Fit::Collapsed;
            others += chrome(&tabs[i], false, false);
        } else {
            others += min(i);
        }
    }
    if let Some(m) = measured.get(active).copied().flatten()
        && m.tail_short.is_some()
        && active_min + others > room
    {
        fits[active] = Fit::Short;
    }
    fits
}

// ## m4b-demofix-2 fix round 1 (C1)
/// Where an inactive two-part title reports to the strip's reveal: its row's width and its
/// head's truncation.
struct TitleRecord {
    reveal: Entity<Reveal>,
    tab: TabId,
    truncated: Rc<Cell<bool>>,
}

/// A two-part tab title: `head` ellipsizes to its floor (its first [`HEAD_FLOOR_CHARS`]
/// visible characters), `tail` never ellipsizes. An inactive tab's parts sit in a wrapping row
/// behind a zero-width first item, so if the plan was wrong and the tab is narrower than the
/// floor plus the tail, the parts wrap onto a second line that the tab clips whole: never a
/// cut connection name.
// ## m4b-demofix-2 (F12): one more argument, the reveal's title record.
#[allow(clippy::too_many_arguments)]
fn two_part_title(
    head: SharedString,
    tail: SharedString,
    m: Measured,
    source: TextSource,
    style: TypeStyle,
    ink: Hsla,
    active: bool,
    // ## m4b-demofix-2 (F12): the strip's reveal, which reads whether the title is whole.
    record: Option<TitleRecord>,
) -> AnyElement {
    let natural = m.head + 1.0 + m.tail;
    let min = m.floor + m.tail;
    let head_label = Label::new(head, source, style, ink)
        .truncate(true)
        // ## m4b-demofix-2 (F12): an inactive tab's full title is its reveal.
        .full_text_tooltip(active)
        .id(TAB_TITLE_ID);
    // ## m4b-demofix-2 fix round 1 (C1): whether the head ellipsized.
    let head_label = match &record {
        Some(r) => head_label.report_truncation(r.truncated.clone()),
        None => head_label,
    };
    let parts = div()
        .flex()
        .flex_row()
        .items_center()
        .min_w(px(min))
        .max_w(px(natural))
        .child(
            div()
                .flex_shrink(1.0)
                .min_w(px(m.floor))
                .overflow_hidden()
                .child(head_label),
        )
        .child(
            div()
                .flex_none()
                .child(Label::new(tail, source, style, ink).id(TAB_TITLE_TAIL_ID)),
        );
    if active {
        // The other tabs give their width first (they shrink 1000 to 1).
        return parts.flex_shrink(1.0).into_any_element();
    }
    let line = px(style.line_height.ceil() + 2.0);
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .h(line)
        .min_w(px(0.0))
        .flex_shrink(1.0)
        .overflow_hidden()
        .child(div().w(px(0.0)).h(line))
        .child(parts.flex_basis(px(min)).flex_grow(1.0))
        // ## m4b-demofix-2 (F12): the width the title's row was laid out at (the row has no
        // border, so its absolute child is exactly as wide).
        .children(record.map(|TitleRecord { reveal, tab, .. }| {
            div().absolute().top_0().left_0().size_full().child(
                canvas(
                    move |bounds, _, cx| {
                        reveal.update(cx, |r, _| {
                            r.rows.insert(tab, f32::from(bounds.size.width));
                        });
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            )
        }))
        .into_any_element()
}

/// Records the strip's width for the next frame's plan; a changed width draws the view that
/// holds the strip once more.
///
/// ## m4b-t22-pre (T21 r2): that view only (a notify), not every window in full: the cached
/// views in it (the editor) stay cached.
fn width_probe(key: (u64, usize)) -> impl IntoElement {
    div().absolute().top_0().left_0().size_full().child(
        canvas(
            move |bounds, window, cx| {
                let w = f32::from(bounds.size.width);
                let g = cx.default_global::<StripWidths>();
                let old = g.widths.insert(key, w);
                if !std::mem::replace(&mut g.hooked, true) {
                    cx.on_window_closed(|cx, id| {
                        if cx.has_global::<StripWidths>() {
                            let id = id.as_u64();
                            cx.global_mut::<StripWidths>()
                                .widths
                                .retain(|(w, _), _| *w != id);
                        }
                    })
                    .detach();
                }
                if old.is_none_or(|o| (o - w).abs() > 0.5) {
                    let view = window.current_view();
                    cx.defer(move |cx| cx.notify(view));
                }
            },
            |_, _, _, _| {},
        )
        .size_full(),
    )
}

// ## m4b-demofix-2 (F12, R-DF-2)
/// The revealed full title's head (or one-part title) on the reveal layer (`#tab-reveal-title`).
pub const TAB_REVEAL_TITLE_ID: &str = "tab-reveal-title";
/// The revealed full title's tail on the reveal layer (`#tab-reveal-conn`).
pub const TAB_REVEAL_TAIL_ID: &str = "tab-reveal-conn";

/// Feeds a pointer event to the strip's reveal: starts the timer it asks for, redraws when
/// what is revealed changed.
fn feed(
    reveal: &Entity<Reveal>,
    cx: &mut App,
    event: impl FnOnce(&mut RevealMachine) -> Vec<RevealTimer>,
) {
    reveal.update(cx, |r, cx| {
        let state = |m: &RevealMachine| (m.shown(), m.reveals(), m.armed());
        let before = state(&r.machine);
        let timers = event(&mut r.machine);
        Reveal::start(timers, cx);
        // Armed: the next frame decides whether the tab is shortened (M1).
        if state(&r.machine) != before {
            cx.notify();
        }
    });
}

/// A press or a scroll ends the strip's reveal.
fn dismiss(reveal: &Entity<Reveal>, cx: &mut App) {
    reveal.update(cx, |r, cx| {
        if r.machine.dismiss() {
            cx.notify();
        }
    });
}

/// The reveal layer of `tab`, laid out at `at` (its bounds in the last frame) in a window
/// `viewport` px wide: the tab's own anatomy (hover fill, icon, the whole title, its marks; no
/// close button, which stays in the strip) on an elevated surface anchored to the tab's left
/// edge, or its right edge where the window would cut it, growing from the tab's width to the
/// title's over [`REVEAL_GROW`] (at once under reduced motion). Absolutely placed and drawn
/// deferred, so the strip's layout never changes under it; it takes no pointer events, so a
/// click goes to the tab under it.
#[allow(clippy::too_many_arguments)]
fn reveal_layer(
    tab: &TabSpec,
    measured: Option<Measured>,
    title: f32,
    at: Bounds<Pixels>,
    viewport: f32,
    reveals: u64,
    // ## m4b-demofix-5 (M-b): the reveal came back under the pointer (drawn at once).
    resumed: bool,
    theme: &Theme,
    height: Pixels,
) -> AnyElement {
    let t = theme.tokens;
    let c = &t.colors;
    let from = f32::from(at.size.width);
    let full = natural_width(tab, false, measured, title);
    let to = full.max(from);
    let left = f32::from(at.origin.x);
    let right = f32::from(at.origin.x + at.size.width);
    let past_right = left + to - viewport;
    let past_left = to - right;
    let flip = past_right > 0.0 && past_left < past_right;
    let ink = c.text_2.to_hsla();
    let style = tab_style(tab.title_source, t);
    let source = tab.title_source;
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .w(px(full))
        .h(height)
        .px(px(TAB_PAD_X))
        .gap(px(TAB_GAP))
        .child(Icon::new(IconName::FileCode).size(TAB_ICON).color(ink));
    row = match &tab.parts {
        Some(parts) => row.child(
            div()
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .child(Label::new(parts.head.clone(), source, style, ink).id(TAB_REVEAL_TITLE_ID))
                .child(Label::new(parts.tail.clone(), source, style, ink).id(TAB_REVEAL_TAIL_ID)),
        ),
        None => {
            row.child(Label::new(tab.title.clone(), source, style, ink).id(TAB_REVEAL_TITLE_ID))
        }
    };
    if let Some(env) = tab.env {
        row = row.child(env_swatch(env, theme));
    }
    if tab.dirty {
        row = row.child(
            div()
                .size(px(DIRTY_W))
                .flex_none()
                .rounded_full()
                .bg(c.text_2.to_hsla()),
        );
    }
    // The floating surface's shadow (elevation is the popovers'), square like a tab, with the
    // tab's right seam.
    let layer = popover_surface(theme)
        .debug_selector(|| "tab-reveal".to_string())
        .absolute()
        .top_0()
        .h(height)
        .rounded(px(0.0))
        .border_0()
        .border_r(px(TAB_BORDER))
        .border_color(c.seam_strong.to_hsla())
        .bg(c.hover.to_hsla())
        .overflow_hidden()
        .child(row);
    // Over the tab's right seam too (insets are from inside the tab's border).
    let layer = if flip {
        layer.right(px(-TAB_BORDER))
    } else {
        layer.left_0()
    };
    let ease = t.motion.m_ease_out;
    // ## m4b-demofix-5 (M-b): a reveal shown again after a frame drew its tab whole (a live
    // resize) does not grow again: its animation's state went with the frame that hid it.
    if resumed {
        return deferred(layer.w(px(to)))
            .with_priority(1)
            .into_any_element();
    }
    deferred(layer.with_animation(
        ElementId::from((SharedString::from("tab-reveal-grow"), reveals as usize)),
        Animation::new(REVEAL_GROW).with_easing(move |x| cubic_bezier(ease, x)),
        move |el, delta| el.w(px(from + (to - from) * delta)),
    ))
    .with_priority(1)
    .into_any_element()
}

// ## m4b-tabdrag-1 (R-TD-1)
/// A strip's gap for a dragged tab: opening (it grows to its width, holding the ghost tab) or
/// closing (it shrinks to nothing, empty), over the commit duration on the ease-out curve (at
/// once under reduced motion, or when it does not animate).
fn strip_gap(
    gap: &StripGap,
    opening: bool,
    pane: PaneId,
    drag: &StripDrag,
    theme: &Theme,
) -> AnyElement {
    let t = theme.tokens;
    let w = gap.width;
    let selector = if opening {
        "tab-gap"
    } else {
        "tab-gap-closing"
    };
    let mut holder = div()
        .debug_selector(move || selector.to_string())
        .flex_none()
        .h(px(t.spacing.panel_header_height))
        .overflow_hidden();
    if opening {
        holder = holder.child(ghost_tab(drag.title.clone(), drag.title_source, w, theme));
    }
    if !gap.animate {
        return holder
            .w(px(if opening { w } else { 0.0 }))
            .into_any_element();
    }
    let ease = t.motion.m_ease_out;
    let name = format!("{selector}-{}", pane.0);
    holder
        .with_animation(
            ElementId::from((SharedString::from(name), gap.seq as usize)),
            Animation::new(std::time::Duration::from_millis(u64::from(
                t.motion.m_dur_1,
            )))
            .with_easing(move |x| cubic_bezier(ease, x)),
            move |el, d| el.w(px(if opening { w * d } else { w * (1.0 - d) })),
        )
        .into_any_element()
}

impl TabStrip {
    fn build(mut self, window: &mut Window, cx: &mut App) -> AnyElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let c = &t.colors;
        let close_name = ui_text(cx, "hui-tab-close");
        let height = px(t.spacing.panel_header_height);
        let pane = self.pane;
        // ## m4b-tabdrag-1 (R-TD-5): a tab drag in progress; the reveal and the hover fills
        // rest meanwhile.
        let drag = self.drag.take();
        let dragging = drag.is_some();
        // ## m4b-demofix-2 (F12, R-DF-2): the strip's hover reveal, kept while it is drawn.
        let reveal = window.use_keyed_state(
            ElementId::from((SharedString::from("tab-reveal"), pane.0 as usize)),
            cx,
            |_, cx| Reveal::new(cx),
        );
        let on_scroll = reveal.clone();
        let mut strip = div()
            .id(ElementId::from((
                SharedString::from("tab-strip"),
                pane.0 as usize,
            )))
            .debug_selector(|| "tab-strip".to_string())
            .declare(Role::TabList, ui_text(cx, "hui-tabs"), None)
            .flex()
            .flex_row()
            .items_start()
            .h(height)
            // ## m3c-narrow (F12): was `flex_none`; a strip wider than its pane shrinks to it,
            // so its tabs give way (below).
            .flex_shrink(1.0)
            .min_w(px(0.0))
            // ## m4b-demofix-2 (F12): a scroll ends the reveal.
            .on_scroll(move |_, _, cx| dismiss(&on_scroll, cx))
            .bg(c.head.to_hsla());
        // ## m4b-tabdrag-1: the strip's geometry, recorded afresh as it lays out (this canvas
        // comes before the tabs' own).
        if let Some(probe) = self.probe.clone() {
            strip = strip.relative().child(
                canvas(
                    move |bounds, _, _| {
                        let mut g = probe.borrow_mut();
                        g.strip = Some(bounds);
                        g.tabs.clear();
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        }
        // ## m4b-t21-shots fix round 2 (N-I2, m-d): the plan, from the last frame's width.
        let style_of = |source: TextSource| tab_style(source, t);
        let has_parts = self.tabs.iter().any(|t| t.parts.is_some());
        // Keyed by window and pane: two windows' strips never share a width.
        let strip_key = (window.window_handle().window_id().as_u64(), pane.0 as usize);
        let ink = c.text.to_hsla();
        let measured: Vec<Option<Measured>> = self
            .tabs
            .iter()
            .map(|t| {
                t.parts
                    .as_ref()
                    .map(|p| Measured::of(p, style_of(t.title_source), ink, window))
            })
            .collect();
        // ## m4b-demofix-2 (F12): every strip's titles (a reveal shows only for a shortened one).
        let titles: Vec<f32> = self
            .tabs
            .iter()
            .map(|t| shaped_width(&t.title, style_of(t.title_source), ink, window))
            .collect();
        let room = if has_parts {
            cx.try_global::<StripWidths>()
                .and_then(|g| g.widths.get(&strip_key).copied())
        } else {
            None
        };
        let fits = if has_parts {
            plan(&self.tabs, self.active, &measured, &titles, room)
        } else {
            vec![Fit::Title; self.tabs.len()]
        };
        let ids: Vec<ElementId> = self
            .tabs
            .iter()
            .map(|tab| ElementId::from((SharedString::from("tab"), tab.id.0 as usize)))
            .collect();
        let hovers: Vec<(Entity<bool>, bool)> = ids
            .iter()
            .map(|id| {
                let (hover, _) = interaction_state(id, window, cx);
                // ## m4b-tabdrag-1: no hover fill or close button under a dragged tab.
                let hovered = *hover.read(cx) && !dragging;
                (hover, hovered)
            })
            .collect();
        // ## m4b-demofix-2 (F11): the floor each tab is laid out at.
        let floors: Vec<f32> = (0..self.tabs.len())
            .map(|i| floor_width(&self.tabs[i], i == self.active, measured[i], titles[i]))
            .collect();
        // ## m4b-demofix-2 (F12; fix round 1, C1, M1): the tabs whose titles are shortened in
        // the last frame (collapsed, a label that drew ellipsized, or a two-part row narrower
        // than its head's floor plus its tail), where an armed reveal shows; the focus a
        // reveal showed under.
        let focused = window.focused(cx);
        let (shown, reveals, resumed, shown_at, truncation) = reveal.update(cx, |r, _| {
            let live: HashSet<TabId> = self.tabs.iter().map(|t| t.id).collect();
            // ## m4b-tabdrag-1 (R-TD-5): no reveal while a tab is dragged; after the drag it
            // waits for the pointer to enter a tab again.
            if dragging {
                r.machine.dismiss();
            }
            r.bounds.retain(|id, _| live.contains(id));
            r.rows.retain(|id, _| live.contains(id));
            r.truncated.retain(|id, _| live.contains(id));
            let shortened = |i: usize, tab: &TabSpec| {
                let ellipsized = r.truncated.get(&tab.id).is_some_and(|c| c.get());
                let wrapped = measured[i].is_some_and(|m| {
                    r.rows
                        .get(&tab.id)
                        .is_some_and(|&w| w < m.floor + m.tail - 0.5)
                });
                ellipsized || wrapped
            };
            let eligible: HashSet<TabId> = self
                .tabs
                .iter()
                .enumerate()
                .filter(|&(i, tab)| {
                    i != self.active && (fits[i] == Fit::Collapsed || shortened(i, tab))
                })
                .map(|(_, tab)| tab.id)
                .collect();
            r.machine.set_eligible(&eligible);
            let truncation: Vec<Option<Rc<Cell<bool>>>> = self
                .tabs
                .iter()
                .enumerate()
                .map(|(i, tab)| (i != self.active).then(|| r.truncation_of(tab.id)))
                .collect();
            if r.machine.shown().is_some() {
                match &r.focus {
                    Some((n, f)) if *n == r.machine.reveals() => {
                        if *f != focused {
                            r.machine.dismiss();
                        }
                    }
                    _ => r.focus = Some((r.machine.reveals(), focused.clone())),
                }
            }
            let shown = r.machine.shown();
            let at = shown.and_then(|t| r.bounds.get(&t).copied());
            (
                shown,
                r.machine.reveals(),
                r.machine.resumed(),
                at,
                truncation,
            )
        });
        let viewport = f32::from(window.viewport_size().width);
        // ## m4b-tabdrag-1 (R-TD-1): the gaps of a tab drag before the `want`-th tab drawn
        // (the lifted tab not counted); `past`: at or past it (the end of the strip).
        let gaps = |want: usize, past: bool, drag: &Option<StripDrag>| -> Vec<AnyElement> {
            let Some(d) = drag else {
                return Vec::new();
            };
            let at = |g: &&StripGap| {
                if past {
                    g.index >= want
                } else {
                    g.index == want
                }
            };
            let mut out = Vec::new();
            if let Some(g) = d.closing.as_ref().filter(at) {
                out.push(strip_gap(g, false, pane, d, &theme));
            }
            if let Some(g) = d.gap.as_ref().filter(at) {
                out.push(strip_gap(g, true, pane, d, &theme));
            }
            out
        };
        let lifted = drag.as_ref().and_then(|d| d.lifted);
        let mut drawn = 0usize;
        for ((index, tab), (fit, measured)) in self
            .tabs
            .into_iter()
            .enumerate()
            .zip(fits.into_iter().zip(measured))
        {
            let active = index == self.active;
            let id = ids[index].clone();
            // ## m4b-tabdrag-1 (R-TD-1): the lifted tab is laid out empty, its place the gap's;
            // its click state is kept (a release over its empty box is no click).
            if lifted == Some(tab.id) {
                strip = strip.child(
                    div()
                        .id(id)
                        .debug_selector(|| "tab-lifted".to_string())
                        // ## m4b-tabdrag-1 fix round 1 (M4): still the strip's tab.
                        .declare(Role::Tab, tab.title.clone(), Some(active))
                        .flex_none()
                        .w(px(0.0))
                        .h(height)
                        .on_click(|_, _, _| {}),
                );
                continue;
            }
            strip = strip.children(gaps(drawn, false, &drag));
            drawn += 1;
            let (hover, hovered) = hovers[index].clone();
            let ink = if active { c.text } else { c.text_2 }.to_hsla();
            let style = tab_style(tab.title_source, t);
            let selector = format!("tab-{}", tab.id.0);
            let tab_id = tab.id;
            // ## m4b-demofix-2 (F12): built before the tab's parts move into its title.
            let layer = (!active && shown == Some(tab_id))
                .then_some(shown_at)
                .flatten()
                .map(|at| {
                    reveal_layer(
                        &tab,
                        measured,
                        titles[index],
                        at,
                        viewport,
                        reveals,
                        resumed,
                        &theme,
                        height,
                    )
                });
            let mut el = div()
                .id(id)
                .debug_selector(move || selector)
                .declare(Role::Tab, tab.title.clone(), Some(active))
                .flex()
                .flex_row()
                .items_center()
                .h(height)
                // ## m3c-narrow (F12): was `flex_none`: the tab gives way (below).
                .min_w(px(0.0))
                // ## m4b-t22-pre (T21 r3): the constants the plan reads.
                .px(px(TAB_PAD_X))
                .gap(px(TAB_GAP))
                .border_r(px(TAB_BORDER))
                .border_color(c.seam.to_hsla())
                .cursor_pointer()
                .child(Icon::new(IconName::FileCode).size(TAB_ICON).color(ink))
                // ## m3c-narrow (F12): the title ellipsizes (its tooltip and the tab's
                // accessible name keep it whole) under a stable id.
                // ## m4b-t21-shots (named exception): or two parts (`TabSpec::parts`), as the
                // strip's plan draws them (fix round 2).
                // ## m4b-demofix-2 (F12): an inactive tab's full title is its hover reveal,
                // not a tooltip.
                .children(match (tab.parts, measured) {
                    (Some(parts), Some(m)) => match fit {
                        Fit::Collapsed => None,
                        Fit::Short => {
                            let m = Measured {
                                tail: m.tail_short.unwrap_or(m.tail),
                                ..m
                            };
                            let tail = parts.tail_short.unwrap_or(parts.tail);
                            Some(two_part_title(
                                parts.head,
                                tail,
                                m,
                                tab.title_source,
                                style,
                                ink,
                                active,
                                truncation[index].clone().map(|truncated| TitleRecord {
                                    reveal: reveal.clone(),
                                    tab: tab_id,
                                    truncated,
                                }),
                            ))
                        }
                        Fit::Title => Some(two_part_title(
                            parts.head,
                            parts.tail,
                            m,
                            tab.title_source,
                            style,
                            ink,
                            active,
                            truncation[index].clone().map(|truncated| TitleRecord {
                                reveal: reveal.clone(),
                                tab: tab_id,
                                truncated,
                            }),
                        )),
                    },
                    _ => {
                        let label = Label::new(tab.title, tab.title_source, style, ink)
                            .truncate(true)
                            .full_text_tooltip(active)
                            .id(TAB_TITLE_ID);
                        // ## m4b-demofix-2 fix round 1 (C1): whether it ellipsized.
                        let label = match truncation[index].clone() {
                            Some(flag) => label.report_truncation(flag),
                            None => label,
                        };
                        Some(label.into_any_element())
                    }
                });
            // ## m3c-narrow (F12; design/m3b-safe surface 24): a strip narrower than its tabs
            // (a pane at the split floor) is a declared give-way: the inactive tabs shrink first,
            // their titles ellipsizing, down to nothing (each clips what it no longer has room
            // for; Ctrl+Tab still reaches them), then the active tab's title ellipsizes. A strip
            // with room draws every tab at its natural width.
            el = if active {
                el.flex_shrink(1.0)
            } else if fit == Fit::Collapsed {
                // ## m4b-t21-shots fix round 2 (m-d): its icon and marks, no empty width.
                el.flex_none()
            } else {
                let el = el.flex_shrink(INACTIVE_TAB_SHRINK).overflow_hidden();
                // ## m4b-demofix-2 (F11): where the strip planned with its width, an inactive
                // tab is laid out no narrower than the floor the plan counted for it. Flex
                // shrinks the inactive tabs in proportion to their widths, so without it a tab
                // with a short file name went under its head's floor plus its connection and
                // its title wrapped out of sight: a wide tab showing its icon only.
                // Fix round 1: only a two-part title has that floor (I2: a one-part title
                // still gives way to nothing, as before, so a narrow strip's active tab keeps
                // its room); a hovered one also keeps room for its close button, which the
                // plan budgets (I1).
                match (room, measured) {
                    (Some(_), Some(_)) => {
                        let close = if hovered { hover_close_w() } else { 0.0 };
                        el.min_w(px(floors[index] + close))
                    }
                    _ => el,
                }
            };
            // No left border on the first tab: the strip starts at a tile seam (or the window
            // edge), and a second line there would make a 2 px seam (Task 18 review).
            if active {
                el = el.bg(c.raised.to_hsla());
            } else if hovered {
                el = el.bg(c.hover.to_hsla());
            }
            if let Some(env) = tab.env {
                el = el.child(env_swatch(env, &theme));
            }
            if tab.dirty {
                el = el.child(
                    div()
                        .size(px(DIRTY_W))
                        .flex_none()
                        .rounded_full()
                        .bg(c.text_2.to_hsla()),
                );
            }
            let close_id = ElementId::from((SharedString::from("tab-close"), tab.id.0 as usize));
            let close_selector = format!("tab-close-{}", tab.id.0);
            let on_close = self.on_close.clone();
            if active || hovered {
                let on_close_hover = reveal.clone();
                el = el.child(
                    div()
                        .id(close_id)
                        .debug_selector(move || close_selector)
                        .declare(Role::Button, close_name.clone(), None)
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        // ## m4b-demofix-2 (F12): the close button is never under a reveal.
                        .on_hover(move |over, _, cx| {
                            feed(&on_close_hover, cx, |m| m.close_hover(tab_id, *over))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            if let Some(handler) = &on_close {
                                handler(pane, tab_id, window, cx);
                            }
                        })
                        .child(
                            // Raised Ink Rule: the active tab is raised, so its × is text-2;
                            // an inactive tab (head, or hover) keeps text-3.
                            Icon::new(IconName::X)
                                .size(TAB_ICON)
                                .color(if active { c.text_2 } else { c.text_3 }.to_hsla()),
                        ),
                );
            }
            // ## m4b-demofix-2 (F12): the tab's bounds (where its reveal is anchored); the
            // reveal layer over it.
            // ## m4b-demofix-5 (M-a): only the bounds are kept (whether the close button was
            // drawn in them was recorded but never read).
            let record = reveal.clone();
            let probe = self.probe.clone();
            el = el.child(
                // Fix round 1 (C1): an absolute child's insets are from inside the tab's right
                // seam; this one spans the whole border box (where the layer is anchored).
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .right(px(-TAB_BORDER))
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                record.update(cx, |r, _| {
                                    r.bounds.insert(tab_id, bounds);
                                });
                                // ## m4b-tabdrag-1: the tab's place for a drop's hit test.
                                if let Some(probe) = &probe {
                                    probe.borrow_mut().tabs.push((tab_id, bounds));
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    ),
            );
            if let Some(layer) = layer {
                el = el.child(layer);
            }
            let on_activate = self.on_activate.clone();
            let hover_reveal = reveal.clone();
            let press_reveal = reveal.clone();
            let on_hover = hover_listener(hover);
            // ## m4b-tabdrag-1: a left press may start a drag; a middle click closes the tab
            // as its close button does (R-TD-6).
            let on_press = self.on_press.clone();
            let on_middle = self.on_close.clone();
            el = el
                .on_hover(move |hovered, window, cx| {
                    on_hover(hovered, window, cx);
                    // ## m4b-tabdrag-1 (R-TD-5): the reveal rests while a tab is dragged.
                    if dragging {
                        return;
                    }
                    feed(&hover_reveal, cx, |m| {
                        if *hovered {
                            m.enter(tab_id)
                        } else {
                            m.leave(tab_id)
                        }
                    });
                })
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if let Some(handler) = &on_press {
                        handler(pane, tab_id, ev.position, window, cx);
                    }
                })
                .on_aux_click(move |ev, window, cx| {
                    // ## m4b-tabdrag-1 fix round 1 (I2): a middle click while a tab is dragged
                    // closes nothing (no prompt opens under the drag).
                    if !ev.is_middle_click() || dragging {
                        return;
                    }
                    cx.stop_propagation();
                    if let Some(handler) = &on_middle {
                        handler(pane, tab_id, window, cx);
                    }
                })
                // ## m4b-demofix-2 (F12): a press (a click or the start of a drag) ends it.
                // ## m4b-demofix-5 fix round 1 (M-2): in the capture phase, so a press that an
                // element over the tab takes (a pane divider's band) still ends it.
                .capture_any_mouse_down(move |_, _, cx| dismiss(&press_reveal, cx))
                .on_click(move |_, window, cx| {
                    if let Some(handler) = &on_activate {
                        handler(pane, tab_id, window, cx);
                    }
                });
            strip = strip.child(el);
        }
        // ## m4b-tabdrag-1: a gap past the last tab (a drop at the end of the strip).
        strip = strip.children(gaps(drawn, true, &drag));
        // ## m4b-t21-shots fix round 2 (N-I2): the strip in a row as wide as the header, which
        // records its width (only where a two-part title plans with it).
        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .h(height)
            .relative()
            .children(has_parts.then(|| width_probe(strip_key)))
            .child(strip)
            .into_any_element()
    }
}
