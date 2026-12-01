//! A focus scope: a region that knows whether the keyboard focus is inside it, without being a
//! focus target itself (## m4b-demofix-9, PO demo F28: the shell's panes).
//!
//! GPUI tells a view that the focus entered a region (`Context::on_focus_in`, and
//! `FocusHandle::contains_focused`) only for a handle that an element of the region tracks. A
//! div that tracks a handle also takes the focus on a press that no focusable child took, and
//! becomes a focusable node in the accessibility tree; a region such as a pane must do neither.
//! [`focus_scope`] wraps its child in an element that only names `handle` as the focus handle of
//! its own node in the frame's dispatch tree, so every focusable element drawn inside the child
//! is a descendant of `handle`: `handle.contains_focused` and `on_focus_in(&handle, ..)` see the
//! focus anywhere in the region. It draws nothing, takes no pointer event, is no Tab stop, and
//! adds no key context. Nothing ever focuses `handle` itself.

use std::panic::Location;

use hacivat_ui_core::gpui_surface::{
    AnyElement, App, Bounds, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window,
};

/// `child`, inside the focus scope `handle` (see the module docs). Keep one handle per region
/// across frames.
pub fn focus_scope(handle: &FocusHandle, child: impl IntoElement) -> FocusScope {
    FocusScope {
        handle: handle.clone(),
        child: Some(child.into_any_element()),
    }
}

/// See [`focus_scope`].
pub struct FocusScope {
    handle: FocusHandle,
    child: Option<AnyElement>,
}

impl Element for FocusScope {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let mut child = self.child.take().expect("a focus scope is laid out once");
        let layout = child.request_layout(window, cx);
        (layout, child)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        // This element's own dispatch node (every element gets one while it prepaints) carries
        // the handle; the child's nodes are pushed under it.
        window.set_focus_handle(&self.handle, cx);
        child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        child: &mut AnyElement,
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        child.paint(window, cx);
    }
}
