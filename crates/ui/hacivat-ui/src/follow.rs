//! Keeping the focused control in view (Task 24 fix round 1, I2). GPUI has no scroll-into-view:
//! a scroll container that follows the focus ([`FollowFocus`], the connection dialog's body)
//! opens a scope while its children prepaint, every focusable widget reports its bounds there
//! while it holds the focus ([`focus_probe`], [`note_focus_bounds`]), and when the focus has
//! moved to a control the container shows only in part (or not at all), the container scrolls
//! by the least amount that shows it, 8 px clear of the edge. A control the user scrolled away
//! from stays where it is until the focus moves again; leaving the container (a footer button)
//! and coming back to the same control is such a move. Nothing is drawn.
//!
//! ## m4b-demofix-7 fix round 1 (I2, R-DF-8): a section that was just disclosed (a
//! [`crate::disclosure::Disclosure`] opened, the connection error's technical details) asks
//! for itself to be shown with a [`reveal_probe`]: the container around it scrolls by the least
//! amount that shows it (its top when it is taller than the container), once. A dialog that
//! keeps its top grows under the window's bottom more often, so what the user just opened is
//! brought into view rather than left under the fold.
//!
//! ## m4b-demofix-13 (PO demo F32 follow-up, R-DF-8): a container that anchors the focus
//! ([`FollowFocus::anchor_focus`], the connection dialog's body) keeps the control holding the
//! focus at the same place on screen when content is inserted or removed above it (the paste
//! notice above the File field): its scroll offset takes the difference (scroll anchoring). When
//! it cannot scroll that far (its content no taller than its viewport), it holds its viewport's
//! height ([`FollowFocus::held_height`]) so the content overflows and the offset can take it;
//! the inserted rows are then a scroll up away. The hold ends when the user scrolls back to the
//! top or the focus leaves the container.

// ## m2b-t24-shots

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hacivat_ui_core::gpui_surface::{
    App, Bounds, FocusHandle, Global, IntoElement, Pixels, ScrollHandle, Styled, Window, canvas, px,
};

/// Where the focused control was laid out inside a following container, with its focus.
type Found = Rc<RefCell<Option<(FocusHandle, Bounds<Pixels>)>>>;

/// A section asking to be shown, as laid out inside a following container, with its request
/// (cleared once the container has applied it: fix round 2, M4).
type Section = Rc<RefCell<Option<(Bounds<Pixels>, Rc<Cell<bool>>)>>>;

/// The following containers being prepainted, innermost last: where the focused control and a
/// section asking to be shown were laid out.
#[derive(Default)]
struct FollowScopes(Vec<(Found, Section)>);

impl Global for FollowScopes {}

/// How far from the container's edge a revealed control ends.
const MARGIN_PX: f32 = 8.0;

/// Records `bounds` as the focused control's when `handle` holds the focus and a following
/// container is being prepainted around it. Widgets with their own element call it from their
/// prepaint; plain divs add a [`focus_probe`].
pub fn note_focus_bounds(
    handle: &FocusHandle,
    bounds: Bounds<Pixels>,
    window: &Window,
    cx: &mut App,
) {
    if !handle.is_focused(window) {
        return;
    }
    if let Some((found, _)) = cx.try_global::<FollowScopes>().and_then(|s| s.0.last()) {
        *found.borrow_mut() = Some((handle.clone(), bounds));
    }
}

// ## m4b-demofix-7 fix round 1 (I2)
/// An absolute probe, drawing nothing, that asks the following container around it to show its
/// parent (positioned, `relative`) while `pending` is set: the container scrolls by the least
/// amount that shows the parent, its top when it is taller, then clears `pending` (fix round 2,
/// M4: only once the scroll is applied; a container not laid out yet asks again next frame).
pub fn reveal_probe(pending: Rc<Cell<bool>>) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            if !pending.get() {
                return;
            }
            if let Some((_, section)) = cx.try_global::<FollowScopes>().and_then(|s| s.0.last()) {
                *section.borrow_mut() = Some((bounds, pending.clone()));
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// An absolute probe, drawing nothing, that records its parent's bounds while `handle` holds
/// the focus. Its parent must be positioned (`relative`).
///
/// ## m4-t33d-fr1 (ruling R-T33d-5): it also reports the widget to the focus homes around it
/// ([`crate::focus_home`]), so the focus can move on when the widget stops being drawn.
pub fn focus_probe(handle: FocusHandle) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            note_focus_bounds(&handle, bounds, window, cx);
            crate::focus_home::note_drawn(&handle, window, cx);
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// A scroll container that follows the focus (see the module docs). Keep one per container
/// across frames; it owns the container's [`ScrollHandle`].
#[derive(Clone, Default)]
pub struct FollowFocus {
    scroll: ScrollHandle,
    found: Found,
    // ## m4b-demofix-7 fix round 1 (I2)
    section: Section,
    followed: Rc<RefCell<Option<FocusHandle>>>,
    // ## m4b-t22-pre fix round 1 (T22-pre review I2)
    home_on_leave: bool,
    holds: Rc<std::cell::Cell<bool>>,
    // ## m4b-demofix-7 fix round 2 (M2)
    /// The viewport's height in the last frame: when it shrinks (a settled card meeting the
    /// window's bottom, the strip growing under the body), the focused control is followed again.
    last_view_h: Rc<Cell<Option<Pixels>>>,
    // ## m4b-demofix-13 (F32 follow-up)
    anchor: Option<Anchor>,
}

// ## m4b-demofix-13 (F32 follow-up)
/// The scroll-anchoring state of a container that anchors the focus.
#[derive(Clone, Default)]
struct Anchor {
    /// The focused control and its top in the content (its screen top less the viewport's top
    /// and the scroll offset) in the last frame.
    last: Rc<RefCell<Option<(FocusHandle, f32)>>>,
    /// How far the focused control moved down in the content that the offset has not yet
    /// taken (px; negative: up).
    owed: Rc<Cell<f32>>,
    /// The viewport's height held while the offset takes what the content alone could not.
    hold: Rc<Cell<Option<Pixels>>>,
}

impl FollowFocus {
    pub fn new() -> Self {
        Self::default()
    }

    // ## m4b-t22-pre fix round 1 (named item; T22-pre review I2)
    /// When the focus leaves the container after it followed a control, the container scrolls
    /// back to its top (a script tab's notices under a Run-as-script strip: their title shows
    /// again).
    pub fn home_on_leave(mut self) -> Self {
        self.home_on_leave = true;
        self
    }

    // ## m4b-demofix-13 (PO demo F32 follow-up, R-DF-8)
    /// Keeps the control holding the focus still on screen when content above it changes
    /// (see the module docs). The container applies [`Self::held_height`] as its `max_h`.
    pub fn anchor_focus(mut self) -> Self {
        self.anchor = Some(Anchor::default());
        self
    }

    // ## m4b-demofix-13 (F32 follow-up)
    /// The viewport height the container holds while it anchors the focus, if any.
    pub fn held_height(&self) -> Option<Pixels> {
        self.anchor.as_ref().and_then(|a| a.hold.get())
    }

    /// Whether a control inside the container held the focus in the last frame.
    pub fn holds_focus(&self) -> bool {
        self.holds.get()
    }

    /// The container's scroll handle (`track_scroll`).
    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// The container's first child: opens the scope its children report into.
    pub fn scope_start(&self) -> impl IntoElement {
        let found = self.found.clone();
        let section = self.section.clone();
        canvas(
            move |_, _, cx| {
                *found.borrow_mut() = None;
                *section.borrow_mut() = None;
                cx.default_global::<FollowScopes>()
                    .0
                    .push((found.clone(), section.clone()));
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_0()
    }

    /// The container's `on_children_prepainted`: closes the scope and, when the focus moved to
    /// a control the container does not show whole, scrolls to it (applied in the next frame).
    pub fn scope_end(&self, window: &mut Window, cx: &mut App) {
        cx.default_global::<FollowScopes>().0.pop();
        let found = self.found.borrow_mut().take();
        self.holds.set(found.is_some());
        // ## m4b-demofix-13 (F32 follow-up): content changed above the focused control.
        // The offset it set is applied in the next frame, where the control's bounds match it:
        // nothing else scrolls on this frame's bounds.
        if let Some(anchor) = &self.anchor
            && self.anchor_focus_frame(anchor, found.as_ref(), window, cx)
        {
            let view_h = self.scroll.bounds().size.height;
            self.last_view_h.set(Some(view_h));
            *self.followed.borrow_mut() = found.map(|(focus, _)| focus);
            *self.section.borrow_mut() = None;
            return;
        }
        // ## m4b-demofix-7 fix round 1 (I2): a section just disclosed is shown first; the
        // control holding the focus (its toggle, at its top) counts as followed.
        let section = self.section.borrow_mut().take();
        if let Some((bounds, pending)) = section {
            let view = self.scroll.bounds();
            if view.size.height > px(0.0) {
                pending.set(false);
                *self.followed.borrow_mut() = found.as_ref().map(|(focus, _)| focus.clone());
                let y = reveal_offset(
                    f32::from(self.scroll.offset().y),
                    f32::from(self.scroll.max_offset().y),
                    (f32::from(view.top()), f32::from(view.bottom())),
                    (f32::from(bounds.top()), f32::from(bounds.bottom())),
                );
                let mut offset = self.scroll.offset();
                if (f32::from(offset.y) - y).abs() > 0.5 {
                    offset.y = px(y);
                    self.scroll.set_offset(offset);
                    next_frame(window, cx);
                }
                return;
            }
        }
        // ## m4b-t22-pre fix round 1 (T22-pre review I2): the focus left: back to the top.
        if self.home_on_leave
            && found.is_none()
            && self.followed.borrow().is_some()
            && self.scroll.offset().y != px(0.0)
        {
            let mut offset = self.scroll.offset();
            offset.y = px(0.0);
            self.scroll.set_offset(offset);
            next_frame(window, cx);
        }
        // ## m4b-demofix-7 fix round 2 (M2): the viewport shrank: the control holding the focus
        // is followed again (shown by the least scroll if it is now under the fold).
        let view_h = self.scroll.bounds().size.height;
        let shrank = self.last_view_h.get().is_some_and(|h| view_h < h);
        if view_h > px(0.0) {
            self.last_view_h.set(Some(view_h));
        }
        if shrank {
            *self.followed.borrow_mut() = None;
        }
        // ## m2b-t24-shots (follow-up, R3)
        if !is_new_focus(
            found.as_ref().map(|(focus, _)| focus),
            &mut self.followed.borrow_mut(),
        ) {
            return;
        }
        let Some((focus, bounds)) = found else {
            return;
        };
        let view = self.scroll.bounds();
        if view.size.height <= px(0.0) {
            // Not laid out yet: the next frame tries again.
            return;
        }
        *self.followed.borrow_mut() = Some(focus);
        let y = reveal_offset(
            f32::from(self.scroll.offset().y),
            f32::from(self.scroll.max_offset().y),
            (f32::from(view.top()), f32::from(view.bottom())),
            (f32::from(bounds.top()), f32::from(bounds.bottom())),
        );
        let mut offset = self.scroll.offset();
        if (f32::from(offset.y) - y).abs() > 0.5 {
            offset.y = px(y);
            self.scroll.set_offset(offset);
            next_frame(window, cx);
        }
    }
}

impl FollowFocus {
    // ## m4b-demofix-13 (PO demo F32 follow-up, R-DF-8)
    /// One frame of scroll anchoring: when the control holding the focus (`found`, as laid out
    /// this frame) is the one of the last frame and moved in the content, the offset takes the
    /// move; what it cannot take yet (the content too short) holds the viewport's height so the
    /// next frame can. Whether it scrolled or changed the hold (a new frame follows).
    fn anchor_focus_frame(
        &self,
        anchor: &Anchor,
        found: Option<&(FocusHandle, Bounds<Pixels>)>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let view = self.scroll.bounds();
        let offset = self.scroll.offset();
        let Some((focus, bounds)) = found.filter(|_| view.size.height > px(0.0)) else {
            // The focus left (or nothing is laid out yet): nothing to keep still.
            *anchor.last.borrow_mut() = None;
            anchor.owed.set(0.0);
            if anchor.hold.take().is_some() {
                next_frame(window, cx);
            }
            return false;
        };
        let in_content = f32::from(bounds.top() - view.top() - offset.y);
        let last = anchor
            .last
            .borrow_mut()
            .replace((focus.clone(), in_content));
        match last {
            Some((was, at)) if was == *focus => {
                anchor.owed.set(anchor.owed.get() + (in_content - at));
            }
            // Another control, or the first frame: it is where it is.
            _ => anchor.owed.set(0.0),
        }
        let owed = anchor.owed.get();
        if owed.abs() <= 0.5 {
            anchor.owed.set(0.0);
            // Scrolled back to the top by the user: the held height is let go.
            if offset.y >= px(0.0) && anchor.hold.take().is_some() {
                next_frame(window, cx);
            }
            return false;
        }
        let max = f32::from(self.scroll.max_offset().y).max(0.0);
        let y = (f32::from(offset.y) - owed).clamp(-max, 0.0);
        let taken = f32::from(offset.y) - y;
        let rest = owed - taken;
        let scrolled = taken.abs() > 0.5;
        if scrolled {
            let mut next = offset;
            next.y = px(y);
            self.scroll.set_offset(next);
        }
        // What the offset cannot take yet: content inserted above while the content is no
        // taller than the viewport. The viewport keeps last frame's height, so the content
        // overflows by the rest and the next frame takes it. Content removed above a control
        // already at the top cannot be taken; neither can what a held viewport still cannot.
        let hold = rest > 0.5 && anchor.hold.get().is_none();
        if hold {
            let held = self.last_view_h.get().unwrap_or(view.size.height);
            anchor.hold.set(Some(held.min(view.size.height)));
            anchor.owed.set(rest);
        } else {
            anchor.owed.set(0.0);
        }
        if scrolled || hold {
            next_frame(window, cx);
        }
        scrolled || hold
    }
}

// ## m4b-demofix-13 (F32 follow-up)
/// Draws the window again once this frame is done: a refresh asked for while drawing is
/// dropped, and the offset just set must show at once (in the next frame), not at the next
/// caret blink. Every scroll this module sets (following the focus, a reveal, going home,
/// anchoring) asks for its frame this way.
fn next_frame(window: &mut Window, cx: &mut App) {
    window.defer(cx, |window, _| window.refresh());
}

// ## m2b-t24-shots (follow-up, R3)
/// Whether `found`, the control holding the focus inside the container this frame (`None` when
/// the focus is elsewhere), is one to reveal: not the one `followed` last. With the focus outside
/// the container, `followed` is forgotten, so coming back to the same control reveals it again.
fn is_new_focus<T: PartialEq>(found: Option<&T>, followed: &mut Option<T>) -> bool {
    match found {
        None => {
            *followed = None;
            false
        }
        Some(found) => followed.as_ref() != Some(found),
    }
}

/// The scroll offset (0 at the top, negative further down, never past `-max`) that shows the
/// control spanning `control` (top, bottom) inside the viewport spanning `view`, given the
/// current offset `y`: unchanged when it already shows, else the least move that shows it with
/// [`MARGIN_PX`] to spare; a control taller than the viewport shows its top.
fn reveal_offset(y: f32, max: f32, view: (f32, f32), control: (f32, f32)) -> f32 {
    let (view_top, view_bottom) = view;
    let (top, bottom) = control;
    let wanted =
        if top - MARGIN_PX < view_top || bottom - top + 2.0 * MARGIN_PX > view_bottom - view_top {
            y + (view_top - (top - MARGIN_PX))
        } else if bottom + MARGIN_PX > view_bottom {
            y - (bottom + MARGIN_PX - view_bottom)
        } else {
            y
        };
    wanted.clamp(-max.max(0.0), 0.0)
}

#[cfg(test)]
mod tests {
    use super::{is_new_focus, reveal_offset};

    // ## m2b-t24-shots (follow-up, R3)
    #[test]
    fn leaving_the_container_forgets_the_followed_control() {
        let mut followed = None;
        // The focus lands on control 1: revealed (`scope_end` then remembers it).
        assert!(is_new_focus(Some(&1), &mut followed));
        followed = Some(1);
        // Still on 1, the user scrolled it away: left where it is.
        assert!(!is_new_focus(Some(&1), &mut followed));
        assert_eq!(followed, Some(1));
        // Another control: revealed.
        assert!(is_new_focus(Some(&2), &mut followed));
        // Tab to a footer button, outside the container: nothing to reveal, 1 is forgotten.
        assert!(!is_new_focus(None, &mut followed));
        assert_eq!(followed, None);
        // Shift-Tab back onto 1: revealed again.
        assert!(is_new_focus(Some(&1), &mut followed));
    }

    #[test]
    fn a_control_is_revealed_by_the_least_move() {
        // A 300 px viewport from 100 to 400, nothing scrolled, 500 px of room to scroll.
        let view = (100.0, 400.0);
        assert_eq!(
            reveal_offset(0.0, 500.0, view, (150.0, 176.0)),
            0.0,
            "already shown"
        );
        // Below the fold: scrolled up until its bottom is 8 px clear of the viewport's bottom.
        assert_eq!(reveal_offset(0.0, 500.0, view, (500.0, 526.0)), -134.0);
        // Above the top after scrolling down: back until its top is 8 px clear.
        assert_eq!(reveal_offset(-200.0, 500.0, view, (60.0, 86.0)), -152.0);
        // Never past either end.
        assert_eq!(reveal_offset(0.0, 50.0, view, (900.0, 926.0)), -50.0);
        assert_eq!(reveal_offset(-10.0, 500.0, view, (20.0, 46.0)), 0.0);
        // Taller than the viewport: its top shows.
        assert_eq!(reveal_offset(0.0, 500.0, view, (300.0, 700.0)), -192.0);
    }
}
