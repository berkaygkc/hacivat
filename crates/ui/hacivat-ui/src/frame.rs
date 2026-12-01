//! ## m4b-refresh-fix
//!
//! One more frame, asked for from inside a frame.
//!
//! A measure taken while the window draws (a `canvas` prepaint, `on_children_prepainted`, an
//! element's `prepaint`/`paint`) often plans the next frame: a width that decides what gives
//! way, a room that decides a popover's side. That next frame must be asked for from outside
//! the draw, because GPUI drops a redraw asked for while it draws (our pinned fork, `gpui`
//! `src/window.rs`):
//!
//! - `Window::refresh` dirties the window only `if self.invalidator.not_drawing()` (it is a
//!   no-op in every draw phase);
//! - `cx.notify` (`WindowInvalidator::invalidate_view`) marks the view but dirties the window
//!   only `if inner.draw_phase == DrawPhase::None`, so no frame is scheduled for it either.
//!
//! The dropped request showed only on the next unrelated frame (the pointer moving, the caret
//! blinking). [`request_next_frame`] asks through `Window::on_next_frame` instead: the callback
//! is queued and the platform's frame source woken; on the next frame request the platform runs
//! it before it decides whether to draw (no draw phase then, so the notify dirties the window)
//! and the frame is drawn.
//!
//! Tests deliver that frame as the platform does, with `Window::simulate_next_frame` (it runs
//! the queued callbacks; the update around it draws the dirtied window). A `window.refresh()`
//! forced from the test between frames draws a frame the app never would, and hides a dropped
//! request.

use hacivat_ui_core::gpui_surface::{EntityId, Window};

/// Draws `view` again in the next frame. Safe to call while the window draws (that is what it
/// is for) and outside it.
pub fn request_next_frame(window: &Window, view: EntityId) {
    window.on_next_frame(move |_, cx| cx.notify(view));
}

/// From a draw callback (prepaint or paint): draws the view being drawn again in the next
/// frame. A component without a view of its own (a `RenderOnce`) uses it for the view that
/// renders it.
pub fn request_next_frame_here(window: &Window) {
    request_next_frame(window, window.current_view());
}
