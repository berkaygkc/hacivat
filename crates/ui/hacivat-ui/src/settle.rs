//! ## m4b-demofix-7 (F23, PO ruling R-DF-8: focus-anchored resizing; R-DF-8a)
//!
//! A floating surface that changes size while the user works in it grows and shrinks away from
//! the place the eye follows; the change never moves it.
//!
//! - A **modal dialog** ([`modal_host`]) is placed as it always was (centred in its host area)
//!   until the user first works in it: the first key inside the layer (the shell also settles
//!   the top modal layer before its keymap runs a chord, [`Settle::hold`]) or the first press
//!   inside the card (R-DF-8a; a press on the scrim does not) *settles* it. From then on its
//!   top edge stays where it was drawn; content changes grow or shrink it downward only, and
//!   once it reaches the bottom of its area it stops growing (the card is no taller than its
//!   area: its scrolling body takes the rest). A window resize re-places it (centred again for
//!   the new size, then held there); keyboard navigation, typing and clicks never do. Content
//!   that lands before the first input (a first search answering) still centres: the user is
//!   not following anything yet.
//! - A **popover** at an anchor ([`AnchorHold`]) keeps the edge attached to its anchor: the
//!   place GPUI's window snapping chose on its first frame is kept while it is open (it never
//!   moves up because its content grew, and its side is the one chosen then), it measures no
//!   taller than the room under that place, and content that grows past that room scrolls
//!   inside it. Only a window resize places it again.

use std::cell::Cell;
use std::rc::Rc;

use hacivat_ui_core::gpui_surface::{
    AnyElement, Bounds, Div, InteractiveElement, IntoElement, MouseDownEvent, ParentElement,
    Pixels, Point, Size, StatefulInteractiveElement as _, Styled, Window, div, px,
};

#[derive(Debug, Clone, Copy, Default)]
struct State {
    /// The surface's edge as last placed freely: a dialog's top-left in its host area, a
    /// popover's top-left corner in the window.
    at: Option<Point<Pixels>>,
    /// The window's size when `at` was measured.
    viewport: Option<Size<Pixels>>,
    /// The user has worked in the surface: `at` is kept (a dialog). A popover holds from its
    /// first frame.
    held: bool,
    /// Where the dialog's card was last drawn (window coordinates): a press inside it settles.
    card: Option<Bounds<Pixels>>,
    /// The popover's content height as last laid out, unclamped.
    natural_h: Option<Pixels>,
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
        self.update(|s| s.held = true);
    }

    /// The place the surface keeps this frame: it has settled, was measured, and the window has
    /// kept the size it was measured in.
    pub fn held_at(&self, window: &Window) -> Option<Point<Pixels>> {
        let s = self.0.get();
        (s.held && s.viewport == Some(window.viewport_size()))
            .then_some(s.at)
            .flatten()
    }

    fn update(&self, f: impl FnOnce(&mut State)) {
        let mut s = self.0.get();
        f(&mut s);
        self.0.set(s);
    }
}

/// The host area `area` of a modal layer (an absolutely placed box: the space under the title
/// bar) with the dialog `child` in it, placed by R-DF-8: centred until it settles (the first key
/// inside the area, or the first press inside the card), then with its top edge held. The
/// card's own `max_h_full` keeps it inside the area either way.
pub fn modal_host(area: Div, child: impl IntoElement, settle: &Settle, window: &Window) -> Div {
    let on_key = settle.clone();
    let on_press = settle.clone();
    let note = settle.clone();
    let held = settle.held_at(window);
    let area = area
        .capture_key_down(move |_, _, _| on_key.hold())
        // R-DF-8a: a press inside the card settles it; a press on the scrim does not.
        .capture_any_mouse_down(move |e: &MouseDownEvent, _, _| {
            if on_press
                .0
                .get()
                .card
                .is_some_and(|c| c.contains(&e.position))
            {
                on_press.hold();
            }
        })
        .on_children_prepainted(move |bounds, window, _| {
            // The child, then the probe that spans the area.
            if let [card, probe] = bounds.as_slice() {
                let viewport = window.viewport_size();
                note.update(|s| {
                    s.card = Some(*card);
                    if held.is_none() {
                        s.at = Some(Point {
                            x: card.origin.x - probe.origin.x,
                            y: card.origin.y - probe.origin.y,
                        });
                        s.viewport = Some(viewport);
                    }
                });
            }
        });
    let area = match held {
        Some(at) => area.flex().flex_col().items_center().pt(at.y),
        None => area.flex().items_center().justify_center(),
    };
    area.child(child).child(area_probe())
}

/// An empty box over the whole area: its bounds are the area's.
fn area_probe() -> Div {
    div().absolute().top_0().left_0().size_full()
}

/// A popover's hold on its first place (R-DF-8): [`AnchorHold::place`] wraps the surface so the
/// place its first frame was drawn at, and with it the side of its anchor, is kept while it is
/// open.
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
    /// no taller than the room from its top to the window's bottom, so the window's snapping
    /// never has to move it up. Content taller than that room scrolls inside it (a scroll clips
    /// the surface's shadow, so only a surface that does not fit scrolls).
    pub fn place(&self, surface: impl IntoElement, window: &Window) -> AnyElement {
        let held = self.0.held_at(window);
        let note = self.0.clone();
        let measure = self.0.clone();
        let room = held.map(|at| (window.viewport_size().height - at.y).max(px(0.0)));
        let overflows = room.is_some_and(|room| self.0.0.get().natural_h.is_some_and(|h| h > room));
        // The surface at its own height, measured every frame. ## m4b-demofix-7 fix round 2
        // (M5): when that flips whether it overflows the room, the next frame is drawn at once
        // (the scroll comes or goes without waiting for another change).
        let inner = div()
            .on_children_prepainted(move |bounds, window, _| {
                if let Some(b) = bounds.first() {
                    measure.update(|s| s.natural_h = Some(b.size.height));
                    if let Some(room) = room
                        && (b.size.height > room) != overflows
                    {
                        // ## m4b-refresh-fix: asked for outside the draw (`crate::frame`).
                        crate::frame::request_next_frame_here(window);
                    }
                }
            })
            .child(surface);
        let content = match (held, room) {
            (Some(_), Some(room)) => {
                if overflows {
                    div()
                        .id("anchor-hold-scroll")
                        .max_h(room)
                        .overflow_y_scroll()
                        .child(inner)
                        .into_any_element()
                } else {
                    // No clip while it fits: a clip would cut the popover's shadow.
                    div()
                        .flex()
                        .flex_col()
                        .max_h(room)
                        .child(inner)
                        .into_any_element()
                }
            }
            _ => inner.into_any_element(),
        };
        div()
            .on_children_prepainted(move |bounds, window, _| {
                if held.is_none()
                    && let Some(b) = bounds.first()
                {
                    let viewport = window.viewport_size();
                    note.update(|s| {
                        s.at = Some(b.origin);
                        s.viewport = Some(viewport);
                    });
                }
            })
            .child(content)
            .into_any_element()
    }
}
