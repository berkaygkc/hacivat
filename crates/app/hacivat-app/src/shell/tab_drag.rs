// ## m4b-tabdrag-1 (PO request 2026-11-30; rulings R-TD-1..R-TD-9)
//! Dragging a tab: to another place in its strip, into another pane's strip, or onto a pane's
//! body, where an edge makes a new split holding the tab and the centre moves the tab into that
//! pane. The workspace owns the drag ([`TabDrag`]) and its window-level pointer listeners (the
//! seam drags' since demofix-5); this module holds the hit test and draws what a drop would do:
//! the strips' gaps (through [`StripDrag`]), the skeleton preview over the target pane, and
//! the chip that follows the pointer.

use std::collections::HashMap;
use std::time::Duration;

use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::panes::{
    BodyZone, DropEdge, PaneId, StripDrag, StripGap, StripGeometry, TabId, body_zone, ghost_tab,
    strip_index,
};
use hacivat_ui::tab_reveal::cubic_bezier;
use hacivat_ui::text::{Label, TextSource};
use hacivat_ui_core::gpui_surface::{
    AnimationExt as _, AnyElement, Bounds, Div, ElementId, InteractiveElement as _, IntoElement,
    ParentElement, Pixels, Point, SharedString, Styled, anchored, deferred, div, point, px,
};
use hacivat_ui_core::theme::{Theme, popover_surface};

/// Where a dragged tab would land if it were released now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DropTarget {
    /// In `pane`'s strip, before its `index`-th tab (the dragged tab left out).
    Strip { pane: PaneId, index: usize },
    /// Into `pane`, appended to its tabs (another pane's centre).
    Center { pane: PaneId },
    /// Into a new split on `edge` of `pane`; `allowed` is false where either half would be
    /// under the 120 px floor (R-DF-4): the zone is drawn refused and a drop there does nothing.
    Edge {
        pane: PaneId,
        edge: DropEdge,
        allowed: bool,
    },
}

impl DropTarget {
    /// The pane the drop goes to.
    pub fn pane(self) -> PaneId {
        match self {
            DropTarget::Strip { pane, .. }
            | DropTarget::Center { pane }
            | DropTarget::Edge { pane, .. } => pane,
        }
    }

    /// The part of the target drawn over the pane (a centre or an edge); a strip target is
    /// drawn in its strip alone.
    pub fn preview(self) -> Option<DropTarget> {
        (!matches!(self, DropTarget::Strip { .. })).then_some(self)
    }
}

/// A tab press, and once the pointer left the dead zone, the tab's drag.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TabDrag {
    pub tab: TabId,
    pub from: PaneId,
    pub from_index: usize,
    /// The tab's width as drawn at the press: the gaps' width.
    pub width: f32,
    /// The pointer's offset from the tab's left edge at the press (the strip hit test places
    /// the tab's edge, not the pointer).
    pub grab: f32,
    /// Past the dead zone: the tab is being dragged.
    pub live: bool,
    pub pointer: Point<Pixels>,
    pub target: Option<DropTarget>,
    /// The strip gap open now, and the one closing.
    pub gap: Option<(PaneId, StripGap)>,
    pub closing: Option<(PaneId, StripGap)>,
    /// Names the gaps' and the previews' animations.
    pub seq: u64,
    /// The preview over a pane now (a centre or an edge).
    pub preview: Option<Preview>,
    // ## m4b-tabdrag-1 fix round 2 (I-A)
    /// The layout (panes and editor tile, as measured) the target and its plan were made on;
    /// empty: to be made again.
    pub basis: Vec<f32>,
}

// ## m4b-tabdrag-1 fix round 1 (I1)
/// Where a drop on a centre or an edge puts the panes, in window coordinates: laid out from the
/// pane tree with the drop applied, in the editor tile the window would draw for it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewGeometry {
    /// The editor tile after the drop (the preview is clipped to it, as the panes are).
    pub area: Bounds<Pixels>,
    /// An edge's new pane, or the centre's target pane.
    pub new: Bounds<Pixels>,
    /// An edge's target pane, beside the new one.
    pub kept: Option<Bounds<Pixels>>,
}

/// A preview drawn over the editor: its target, the number naming its animation, its geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Preview {
    pub target: DropTarget,
    pub seq: u64,
    pub geometry: PreviewGeometry,
}

impl TabDrag {
    pub fn new(
        tab: TabId,
        from: PaneId,
        from_index: usize,
        (width, grab): (f32, f32),
        at: Point<Pixels>,
    ) -> Self {
        Self {
            tab,
            from,
            from_index,
            width,
            grab,
            live: false,
            pointer: at,
            target: None,
            gap: None,
            closing: None,
            seq: 0,
            preview: None,
            basis: Vec::new(),
        }
    }

    /// The drag starts (the pointer left the dead zone): its tab is lifted, its place an open
    /// gap at once, so nothing moves yet.
    pub fn go_live(&mut self) {
        self.live = true;
        self.seq += 1;
        self.gap = Some((
            self.from,
            StripGap {
                index: self.from_index,
                width: self.width,
                seq: self.seq,
                animate: false,
            },
        ));
    }

    /// The gap `target` opens (R-TD-1): a strip target's own; a centre's at the end of its
    /// strip; none for an edge (the tab leaves its strip); and with no target, the tab's own
    /// place (released there, it returns). `tabs` counts a pane's tabs.
    fn wanted_gap(
        &self,
        target: Option<DropTarget>,
        tabs: impl Fn(PaneId) -> usize,
    ) -> Option<(PaneId, usize)> {
        match target {
            Some(DropTarget::Strip { pane, index }) => Some((pane, index)),
            Some(DropTarget::Center { pane }) => Some((pane, tabs(pane))),
            Some(DropTarget::Edge { .. }) => None,
            None => Some((self.from, self.from_index)),
        }
    }

    /// Points the drag at `target`, whose preview is drawn at `geometry` (a centre or an edge):
    /// a gap that moves closes where it was and opens where it goes; a new preview starts its
    /// animation. Returns the preview that was replaced (it fades out), when one was.
    pub fn retarget(
        &mut self,
        target: Option<DropTarget>,
        geometry: Option<PreviewGeometry>,
        tabs: impl Fn(PaneId) -> usize,
    ) -> Option<Preview> {
        self.target = target;
        let want = self.wanted_gap(target, tabs);
        let now = self.gap.as_ref().map(|(p, g)| (*p, g.index));
        if want != now {
            self.seq += 1;
            self.closing = self.gap.take().map(|(p, g)| {
                (
                    p,
                    StripGap {
                        seq: self.seq,
                        animate: true,
                        ..g
                    },
                )
            });
            self.gap = want.map(|(pane, index)| {
                (
                    pane,
                    StripGap {
                        index,
                        width: self.width,
                        seq: self.seq,
                        animate: true,
                    },
                )
            });
        }
        let preview = target.and_then(DropTarget::preview).zip(geometry);
        if let (Some((target, geometry)), Some(now)) = (preview, self.preview.as_mut())
            && now.target == target
        {
            // The same target: its geometry follows the layout, its animation goes on.
            now.geometry = geometry;
            return None;
        }
        if preview.is_none() && self.preview.is_none() {
            return None;
        }
        self.seq += 1;
        let old = self.preview.take();
        self.preview = preview.map(|(target, geometry)| Preview {
            target,
            seq: self.seq,
            geometry,
        });
        old
    }

    // ## m4b-tabdrag-1 fix round 1 (M6)
    /// The layout changed under the drag (a tab closed, a key moved one): the dragged tab's
    /// place is read again, and a target in a pane that is gone is dropped. `false` when the
    /// dragged tab itself is gone (the drag ends).
    pub fn sync(&mut self, panes: &hacivat_ui::panes::PaneTree) -> bool {
        let Some((from, at)) = panes.find_tab(self.tab) else {
            return false;
        };
        let moved = (from, at) != (self.from, self.from_index);
        (self.from, self.from_index) = (from, at);
        // ## m4b-tabdrag-1 fix round 2 (I-A): a centre target that became the tab's own pane is
        // no target any more.
        let gone = self.target.is_some_and(|t| {
            !panes.panes.contains_key(&t.pane())
                || matches!(t, DropTarget::Center { pane } if pane == from)
        });
        if moved || gone {
            let target = if gone { None } else { self.target };
            let geometry = self.preview.map(|p| p.geometry);
            let tabs = |p: PaneId| panes.panes.get(&p).map_or(0, |p| p.tabs.len());
            self.retarget(target, geometry, tabs);
        }
        true
    }

    /// What `pane`'s strip draws of this drag.
    pub fn strip_drag(&self, pane: PaneId, title: SharedString, source: TextSource) -> StripDrag {
        let of = |g: &Option<(PaneId, StripGap)>| {
            g.as_ref()
                .filter(|(p, _)| *p == pane)
                .map(|(_, g)| g.clone())
        };
        StripDrag {
            lifted: (pane == self.from).then_some(self.tab),
            gap: of(&self.gap),
            closing: of(&self.closing),
            title,
            title_source: source,
        }
    }
}

/// What the hit test reads: the panes and the strips as the last frame laid them out.
pub(crate) struct Layout<'a> {
    /// Each pane's bounds (its strip and its body), window coordinates.
    pub panes: &'a HashMap<PaneId, Bounds<Pixels>>,
    /// The editor tile, which clips the panes.
    pub tile: Option<Bounds<Pixels>>,
    pub strips: &'a HashMap<PaneId, StripGeometry>,
    /// The strip's height (the panel header).
    pub header: f32,
}

/// The drop target under `at` for `drag` (R-TD-2, R-TD-3): a strip, a body's edge or centre.
/// The source pane's own centre is no target (the tab is there already), nor are its edges when
/// the tab is its only one (a pane keeps a tab). `tabs` counts a pane's tabs; `None` outside
/// every pane (a release there cancels, R-TD-7). ## m4b-tabdrag-1 fix round 1 (M1): a pane the
/// editor tile clips is no target, as "Focus next pane" skips it; (I1) an edge comes back
/// `allowed`, the caller deciding it on the layout after the drop.
pub(crate) fn hit_test(
    drag: &TabDrag,
    at: Point<Pixels>,
    layout: &Layout<'_>,
    tabs: impl Fn(PaneId) -> usize,
) -> Option<DropTarget> {
    if layout.tile.is_some_and(|tile| !tile.contains(&at)) {
        return None;
    }
    let (&pane, bounds) = layout
        .panes
        .iter()
        .filter(|(p, _)| tabs(**p) > 0 || **p == drag.from)
        .filter(|(_, b)| layout.tile.is_none_or(|tile| within(tile, **b)))
        .find(|(_, b)| b.contains(&at))?;
    let (x, y) = (f32::from(at.x), f32::from(at.y));
    let top = f32::from(bounds.top());
    if y < top + layout.header {
        let geometry = layout.strips.get(&pane);
        let left = geometry
            .and_then(|g| g.strip)
            .map_or(f32::from(bounds.left()), |s| f32::from(s.left()));
        let widths: Vec<f32> = geometry
            .map(|g| {
                g.tabs
                    .iter()
                    .filter(|(t, _)| *t != drag.tab)
                    .map(|(_, b)| f32::from(b.size.width))
                    .collect()
            })
            .unwrap_or_default();
        return Some(DropTarget::Strip {
            pane,
            index: strip_index(left, &widths, x - drag.grab),
        });
    }
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let body_h = h - layout.header;
    let own = pane == drag.from;
    match body_zone(
        x - f32::from(bounds.left()),
        y - top - layout.header,
        w,
        body_h,
    ) {
        BodyZone::Center if own => None,
        BodyZone::Center => Some(DropTarget::Center { pane }),
        BodyZone::Edge(_) if own && tabs(pane) <= 1 => None,
        BodyZone::Edge(edge) => Some(DropTarget::Edge {
            pane,
            edge,
            allowed: true,
        }),
    }
}

/// Whether `at` lies whole inside `tile` (half a pixel of rounding allowed).
pub(crate) fn within(tile: Bounds<Pixels>, at: Bounds<Pixels>) -> bool {
    let e = px(0.5);
    at.left() >= tile.left() - e
        && at.right() <= tile.right() + e
        && at.top() >= tile.top() - e
        && at.bottom() <= tile.bottom() + e
}

/// The preview's id (`#tab-drop-preview`), and the fading one's.
pub const PREVIEW_SELECTOR: &str = "tab-drop-preview";
pub const PREVIEW_FADING_SELECTOR: &str = "tab-drop-preview-fading";

/// How long a preview takes to fade in or out (the motion tokens' commit duration).
pub(crate) fn preview_duration(theme: &Theme) -> Duration {
    Duration::from_millis(u64::from(theme.tokens.motion.m_dur_1))
}

/// The skeleton of the screen after a drop on `target` (a centre or an edge), drawn at
/// `geometry` (relative to the workspace's root) (R-TD-4; fix round 1, I1: the panes as the
/// drop would lay them out, the source pane closing included): an edge's new pane is a
/// placeholder pane (a strip holding the ghost tab, then body bars) outlined blue, and its
/// target pane is dimmed under the scrim with a seam-strong outline; a refused edge draws the
/// new pane dashed in text-3 with the ban glyph, no ghost. The centre outlines its target pane
/// as the drop leaves it (the ghost tab is in its strip's gap). Fades in over the commit
/// duration (`fading`: out), on the ease-out curve; paint only.
pub(crate) fn preview(
    target: DropTarget,
    geometry: PreviewGeometry,
    title: SharedString,
    source: TextSource,
    seq: u64,
    fading: bool,
    theme: &Theme,
) -> AnyElement {
    let t = theme.tokens;
    let c = &t.colors;
    let selector = if fading {
        PREVIEW_FADING_SELECTOR
    } else {
        PREVIEW_SELECTOR
    };
    // ## m4b-tabdrag-1 fix round 2 (m2): clipped to the editor tile after the drop, as the
    // panes are; the rectangles are placed inside it.
    let area = geometry.area;
    let place = |d: Div, at: Bounds<Pixels>| {
        d.absolute()
            .left(at.origin.x - area.origin.x)
            .top(at.origin.y - area.origin.y)
            .w(at.size.width)
            .h(at.size.height)
    };
    let mut root = div()
        .debug_selector(move || selector.to_string())
        .absolute()
        .left(area.origin.x)
        .top(area.origin.y)
        .w(area.size.width)
        .h(area.size.height)
        .overflow_hidden();
    // ## m4b-tabdrag-1 fix round 1 (M4): an edge, else the centre (a strip has no preview).
    if let DropTarget::Edge { allowed, .. } = target {
        if let Some(kept) = geometry.kept {
            root = root.child(place(
                div()
                    .debug_selector(|| "tab-drop-kept".to_string())
                    .bg(c.ground.to_hsla().opacity(0.6))
                    .border_1()
                    .border_color(c.seam_strong.to_hsla()),
                kept,
            ));
        }
        let new = if allowed {
            skeleton_pane(title, source, theme)
        } else {
            refused_half(theme)
        };
        root = root.child(place(new, geometry.new));
    } else {
        root = root.child(place(
            div()
                .debug_selector(|| "tab-drop-center".to_string())
                .overflow_hidden()
                .border_2()
                .border_color(c.blue.to_hsla())
                .child(
                    div()
                        .mt(px(t.spacing.panel_header_height))
                        .size_full()
                        .bg(c.blue_tint.to_hsla()),
                ),
            geometry.new,
        ));
    }
    let ease = t.motion.m_ease_out;
    let name = if fading {
        "tab-drop-preview-out"
    } else {
        "tab-drop-preview-in"
    };
    root.with_animation(
        ElementId::from((SharedString::from(name), seq as usize)),
        hacivat_ui_core::gpui_surface::Animation::new(preview_duration(theme))
            .with_easing(move |x| cubic_bezier(ease, x)),
        move |el, d| el.opacity(if fading { 1.0 - d } else { d }),
    )
    .into_any_element()
}

/// The new half of an edge preview: a placeholder pane, a strip holding the ghost tab over a
/// body of skeleton bars, outlined blue.
fn skeleton_pane(title: SharedString, source: TextSource, theme: &Theme) -> Div {
    let t = theme.tokens;
    let c = &t.colors;
    let bar = |share: f32| {
        div()
            .h(px(8.0))
            .w(hacivat_ui_core::gpui_surface::relative(share))
            .rounded(px(2.0))
            .bg(c.seam_strong.to_hsla())
    };
    div()
        .debug_selector(|| "tab-drop-new".to_string())
        .flex()
        .flex_col()
        .size_full()
        .overflow_hidden()
        .bg(c.panel.to_hsla())
        .border_2()
        .border_color(c.blue.to_hsla())
        .child(
            div()
                .flex()
                .flex_row()
                .flex_none()
                .w_full()
                .h(px(t.spacing.panel_header_height))
                .overflow_hidden()
                .bg(c.head.to_hsla())
                .child(
                    ghost_tab(title, source, 160.0, theme)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(t.spacing.md))
                .p(px(t.spacing.lg))
                .child(bar(0.6))
                .child(bar(0.4))
                .child(bar(0.75)),
        )
}

/// A refused edge's half (R-DF-4): dashed in text-3, the ban glyph in its middle.
fn refused_half(theme: &Theme) -> Div {
    let c = &theme.tokens.colors;
    div()
        .debug_selector(|| "tab-drop-refused".to_string())
        .flex()
        .items_center()
        .justify_center()
        .size_full()
        .bg(c.hover.to_hsla().opacity(0.5))
        .border_2()
        .border_dashed()
        .border_color(c.text_3.to_hsla())
        .child(
            Icon::new(IconName::Ban)
                .size(IconSize::Chrome)
                .color(c.text_3.to_hsla()),
        )
}

/// The chip that follows the pointer while a tab is dragged (`#tab-drag-chip`): the tab's icon
/// and title on a floating surface, just below and right of the pointer; paint only.
pub(crate) fn chip(
    at: Point<Pixels>,
    title: SharedString,
    source: TextSource,
    theme: &Theme,
) -> AnyElement {
    let t = theme.tokens;
    let c = &t.colors;
    let style = match source {
        TextSource::Data | TextSource::Catalog => t.type_ramp.mono_data,
        _ => t.type_ramp.body,
    };
    let body = popover_surface(theme)
        .debug_selector(|| "tab-drag-chip".to_string())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(t.spacing.sm))
        .px(px(t.spacing.md))
        .py(px(t.spacing.xs))
        .max_w(px(280.0))
        .overflow_hidden()
        .child(
            Icon::new(IconName::FileCode)
                .size(IconSize::Chrome)
                .color(c.text_2.to_hsla()),
        )
        .child(
            div()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .overflow_hidden()
                .child(
                    Label::new(title, source, style, c.text.to_hsla())
                        .truncate(true)
                        .id("tab-drag-chip-title"),
                ),
        );
    deferred(
        anchored()
            .position(at + point(px(12.0), px(14.0)))
            .snap_to_window()
            .child(body),
    )
    .with_priority(3)
    .into_any_element()
}
