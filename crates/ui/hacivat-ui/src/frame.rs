//! ## m4b-refresh-fix
//!
//! One more frame, asked for from inside a frame.
//!
//! A measure taken while the window draws (a `canvas` prepaint, `on_children_prepainted`, an
//! element's `prepaint`/`paint`, a `render`, a focus listener) often plans the next frame: a
//! width that decides what gives way, a room that decides a popover's side, a menu closed when
//! the focus left it. That next frame must be asked for from outside the draw, because GPUI
//! drops a redraw asked for while it draws (our pinned fork, `gpui` `src/window.rs`):
//!
//! - `Window::refresh` dirties the window only `if self.invalidator.not_drawing()` (it is a
//!   no-op in every draw phase, the focus phase included);
//! - `cx.notify` (`WindowInvalidator::invalidate_view`) marks the view but dirties the window
//!   only `if inner.draw_phase == DrawPhase::None`, so no frame is scheduled for it either.
//!
//! The dropped request showed only on the next unrelated frame (the pointer moving, the caret
//! blinking).
//!
//! ## The pattern
//!
//! - **Inside a draw** (any of the callbacks above): [`request_next_frame`] (a view you hold) or
//!   [`request_next_frame_here`] (the view being drawn, for a component without a view of its
//!   own). Both go through `Window::on_next_frame`: the callback is queued and the platform's
//!   frame source woken; on the next frame request the platform runs it before it decides
//!   whether to draw (no draw phase then, so the notify dirties the window) and the frame is
//!   drawn. This is the one pattern for in-draw callers.
//! - **Outside a draw** (an action, an event handler, a task): `cx.notify()` as usual. Work that
//!   must wait for the entities on the stack to be released may use `cx.defer` / `defer_in`
//!   (they also run outside the draw, at the end of the effect cycle), never to ask for a frame
//!   from inside one.
//! - **Never** `Window::refresh` from app code (`clippy.toml` bans it; a `cx.refresh_windows()`
//!   is an effect, applied after the draw).
//!
//! Tests deliver the next frame as the platform does, with `Window::simulate_next_frame` (it
//! runs the queued callbacks; the update around it draws the dirtied window). A forced
//! `window.refresh()` between frames draws a frame the app never would, and hides a dropped
//! request: tests that need one (a change frame, a read of every view) call [`force_frame`].

use hacivat_ui_core::gpui_surface::{AnyWeakEntity, Window};

/// Draws `view` again in the next frame (nothing when it is gone by then). Safe to call while
/// the window draws (that is what it is for) and outside it.
pub fn request_next_frame(window: &Window, view: impl Into<AnyWeakEntity>) {
    let view = view.into();
    window.on_next_frame(move |_, cx| {
        if let Some(view) = view.upgrade() {
            cx.notify(view.entity_id());
        }
    });
}

/// From a draw callback (prepaint or paint): draws the view being drawn again in the next
/// frame. A component without a view of its own (a `RenderOnce`) uses it for the view that
/// renders it. A thin alias of GPUI's `Window::request_animation_frame`, which does exactly
/// that (`on_next_frame` notifying `current_view()`); only an `EntityId` is known here, so a
/// view dropped before that frame is notified by ID, which the next draw drops (a frame's
/// dirty views are taken at its start).
pub fn request_next_frame_here(window: &Window) {
    window.request_animation_frame();
}

/// Tests only: dirties the window now (a change frame, or a frame that renders every view for a
/// read), as `Window::refresh` does outside a draw. Never a stand-in for a frame the app asks
/// for: deliver those with `Window::simulate_next_frame`.
#[cfg(feature = "test-support")]
#[expect(
    clippy::disallowed_methods,
    reason = "the one blessed caller of Window::refresh: tests forcing a change frame or a read"
)]
pub fn force_frame(window: &mut Window) {
    window.refresh();
}
