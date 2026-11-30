//! ## m4b-demofix-7 (F23, PO ruling R-DF-8: focus-anchored resizing)
//!
//! A floating surface that changes size while the user works in it grows and shrinks away from
//! the place the eye follows; the change never moves it.
//!
//! - A **modal dialog** ([`modal_host`]) is placed as it always was (centred in its host area)
//!   until the user first works in it from the keyboard: the first key inside the layer
//!   *settles* it (a pointer press does not: a dialog only clicked in keeps the centring it
//!   always had).
//!   From then on its top edge stays where it was drawn; content changes grow or shrink it
//!   downward only, and once it reaches the bottom of its area it stops growing (the card is no
//!   taller than its area: its scrolling body takes the rest). A window resize re-places it
//!   (centred again for the new size, then held there); keyboard navigation and typing never
//!   do. Content that lands before the first input (a first search answering) still centres:
//!   the user is not following anything yet.
//! - A **popover** at an anchor ([`AnchorHold`]) keeps the edge attached to its anchor: the
//!   place GPUI's window snapping chose on its first frame is kept while it is open (it never
//!   moves up because its content grew), it measures no taller than the room under that place
//!   (what grows past it is cut by the window's edge), and only a window resize places it
//!   again.

use std::cell::Cell;
use std::rc::Rc;

use hacivat_ui_core::gpui_surface::{
    AnyElement, Div, InteractiveElement, IntoElement, ParentElement, Pixels, Point, Size, Styled,
    Window, div, px,
};

#[derive(Debug, Clone, Copy, Default)]
struct State {
    /// The surface's edge as last placed freely: a dialog's top in its host area, a popover's
    /// top-left corner in the window.
    at: Option<Point<Pixels>>,
    /// The window's size when `at` was measured.
    viewport: Option<Size<Pixels>>,
    /// The user has worked in the surface: `at` is kept (a dialog). A popover holds from its
    /// first frame.
    held: bool,
}

/// Where a floating surface settled (R-DF-8). Cheap to clone: the clones share the state, so
/// the host keeps one per open surface across frames.
#[derive(Debug, Clone, Default)]
pub struct Settle(Rc<Cell<State>>);

impl Settle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Settles the surface: from now on its measured place is kept (until a window resize).
    pub fn hold(&self) {
        let mut s = self.0.get();
        s.held = true;
        self.0.set(s);
    }

    /// Whether the surface has settled.
    pub fn is_held(&self) -> bool {
        self.0.get().held
    }

    /// The place the surface keeps this frame: it has settled, was measured, and the window has
    /// kept the size it was measured in.
    pub fn held_at(&self, window: &Window) -> Option<Point<Pixels>> {
        let s = self.0.get();
        (s.held && s.viewport == Some(window.viewport_size()))
            .then_some(s.at)
            .flatten()
    }

    fn note(&self, at: Point<Pixels>, viewport: Size<Pixels>) {
        let mut s = self.0.get();
        s.at = Some(at);
        s.viewport = Some(viewport);
        self.0.set(s);
    }
}

/// The host area `area` of a modal layer (an absolutely placed box: the space under the title
/// bar) with the dialog `child` in it, placed by R-DF-8: centred until it settles (the first key
/// inside the area), then with its top edge held. The card's own `max_h_full` keeps it
/// inside the area either way.
pub fn modal_host(area: Div, child: impl IntoElement, settle: &Settle, window: &Window) -> Div {
    let on_key = settle.clone();
    let area = area.capture_key_down(move |_, _, _| on_key.hold());
    match settle.held_at(window) {
        Some(at) => area.flex().flex_col().items_center().pt(at.y).child(child),
        None => {
            let note = settle.clone();
            area.flex()
                .items_center()
                .justify_center()
                .on_children_prepainted(move |bounds, window, _| {
                    // The child, then the probe that spans the area.
                    if let [card, probe] = bounds.as_slice() {
                        note.note(
                            Point {
                                x: card.origin.x - probe.origin.x,
                                y: card.origin.y - probe.origin.y,
                            },
                            window.viewport_size(),
                        );
                    }
                })
                .child(child)
                .child(area_probe())
        }
    }
}

/// An empty box over the whole area: its bounds are the area's.
fn area_probe() -> Div {
    div().absolute().top_0().left_0().size_full()
}

/// A popover's hold on its first place (R-DF-8): [`AnchorHold::place`] wraps the surface so the
/// place its first frame was drawn at is kept while it is open.
#[derive(Debug, Clone, Default)]
pub struct AnchorHold(Settle);

impl AnchorHold {
    pub fn new() -> Self {
        let settle = Settle::new();
        settle.hold();
        Self(settle)
    }

    /// The top-left corner to give GPUI's `anchored().position(..)` this frame: the held place,
    /// else `anchor` (the first frame, or the first after a window resize, when the window's
    /// snapping decides again).
    pub fn position(&self, anchor: Point<Pixels>, window: &Window) -> Point<Pixels> {
        self.0.held_at(window).unwrap_or(anchor)
    }

    /// Wraps the popover `surface`: it records where it was drawn, and once held it measures
    /// no taller than the room from its top to the window's bottom less `margin` (content past
    /// it is cut by the window's edge), so the window's snapping never has to move it up.
    pub fn place(&self, surface: impl IntoElement, margin: f32, window: &Window) -> AnyElement {
        let mut wrap = div().flex().flex_col();
        if let Some(at) = self.0.held_at(window) {
            let room = (window.viewport_size().height - at.y - px(margin)).max(px(0.0));
            // No clip: a clip would cut the popover's shadow. What runs past the room is cut by
            // the window's edge, and the window's snapping measures the room, never the overflow.
            wrap = wrap.max_h(room);
        }
        let note = self.0.clone();
        let held = self.0.held_at(window).is_some();
        div()
            .on_children_prepainted(move |bounds, window, _| {
                if !held && let Some(b) = bounds.first() {
                    note.note(b.origin, window.viewport_size());
                }
            })
            .child(wrap.child(surface))
            .into_any_element()
    }
}
