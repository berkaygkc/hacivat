//! Plumbing shared by the chrome widgets: [`lazy`] elements (a widget builds its element tree
//! when GPUI lays it out, so it can read the `Theme` and the UI text provider) and the
//! [`Tip`] tooltip view.
//!
//! `gpui::RenderOnce` is not part of `gpui_surface`, so widgets that are plain builders
//! (`Button::new(..)`) become elements through [`lazy`] instead of `#[derive(IntoElement)]`.

use std::cell::RefCell;
use std::panic::Location;

use hacivat_ui_core::gpui_surface::{
    AnyElement, AnyView, App, AppContext, Bounds, Context, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, ParentElement, Pixels, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, accesskit, px,
};
use hacivat_ui_core::theme::{Theme, popover_surface};

use crate::text::{Label, TextSource};

/// An element whose tree is built from `(window, cx)` at layout time.
pub struct Lazy<F> {
    build: Option<F>,
}

/// Wraps `build` as an element. `build` runs once, during the frame's layout phase.
pub fn lazy<F>(build: F) -> Lazy<F>
where
    F: FnOnce(&mut Window, &mut App) -> AnyElement + 'static,
{
    Lazy { build: Some(build) }
}

impl<F> Element for Lazy<F>
where
    F: FnOnce(&mut Window, &mut App) -> AnyElement + 'static,
{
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
        let build = self.build.take().expect("a lazy element is laid out once");
        let mut element = build(window, cx);
        let layout = element.request_layout(window, cx);
        (layout, element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut AnyElement,
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// One recorded accessibility declaration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct A11yDecl {
    pub role: Option<Role>,
    pub name: SharedString,
    pub selected: Option<bool>,
    pub description: Option<SharedString>,
    pub value: Option<SharedString>,
    pub live: Option<accesskit::Live>,
    pub disabled: bool,
    pub modal: bool,
    pub active_descendant: bool,
    /// Expanded (`true`) or collapsed (`false`); `None` where the state does not apply.
    pub expanded: Option<bool>,
    /// Checked state of a checkbox, radio or toggle button; `None` where it does not apply.
    pub toggled: Option<bool>,
    /// The 1-based position of an item in its set and the set's size (a list item).
    pub position: Option<(usize, usize)>,
    /// Declared by an [`A11yNode`] wrapper rather than on the interactive element itself. An
    /// assistive-technology Click reaches only an element's own `on_click`, so an enabled
    /// clickable control declares itself (`Declare`) and is never a wrapper.
    pub wrapper: bool,
}

impl A11yDecl {
    pub fn new(role: Role, name: SharedString) -> Self {
        Self {
            role: Some(role),
            name,
            ..Self::default()
        }
    }

    pub fn selected(mut self, selected: Option<bool>) -> Self {
        self.selected = selected;
        self
    }

    pub fn description(mut self, description: SharedString) -> Self {
        self.description = Some(description);
        self
    }

    pub fn active_descendant(mut self) -> Self {
        self.active_descendant = true;
        self
    }

    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    pub fn toggled(mut self, toggled: bool) -> Self {
        self.toggled = Some(toggled);
        self
    }
}

thread_local! {
    static DECLARED: RefCell<Option<Vec<A11yDecl>>> = const { RefCell::new(None) };
}

/// Starts (or restarts) recording every declaration the widgets make on this thread. GPUI
/// builds its accessibility tree only while assistive technology is attached, and the test
/// platforms never attach one, so tests assert on the declarations instead.
pub fn a11y_record() {
    DECLARED.with(|d| *d.borrow_mut() = Some(Vec::new()));
}

/// Stops recording and returns the declarations made since [`a11y_record`].
pub fn a11y_take() -> Vec<A11yDecl> {
    DECLARED.with(|d| d.borrow_mut().take().unwrap_or_default())
}

fn a11y_note(decl: &A11yDecl) {
    DECLARED.with(|d| {
        if let Some(log) = d.borrow_mut().as_mut() {
            log.push(decl.clone());
        }
    });
}

/// `.declare(role, name, selected)`: sets the AccessKit role and accessible name (and the
/// selected state) of a stateful element, and records the declaration for tests.
pub trait Declare: StatefulInteractiveElement + Sized {
    fn declare(self, role: Role, name: SharedString, selected: Option<bool>) -> Self {
        self.declare_full(A11yDecl::new(role, name).selected(selected))
    }

    /// Like `declare`, with the description and active-descendant extras GPUI supports.
    ///
    /// ## m3b-t29-shots (named exception; T29 review I3): what is recorded is what was applied
    /// to the element, field by field (a field this function does not pass to GPUI is not in
    /// the record, so a test of the record sees a dropped field); the list position is passed
    /// now (`aria_position_in_set`, `aria_size_of_set`).
    fn declare_full(self, decl: A11yDecl) -> Self {
        let mut applied = A11yDecl {
            wrapper: decl.wrapper,
            ..A11yDecl::default()
        };
        applied.role = Some(decl.role.unwrap_or(Role::GenericContainer));
        let mut el = self.role(decl.role.unwrap_or(Role::GenericContainer));
        el = el.aria_label(decl.name.clone());
        applied.name = decl.name.clone();
        if let Some(selected) = decl.selected {
            el = el.aria_selected(selected);
            applied.selected = Some(selected);
        }
        if let Some(description) = decl.description {
            el = el.aria_description(description.clone());
            applied.description = Some(description);
        }
        if decl.active_descendant {
            el = el.aria_active_descendant();
            applied.active_descendant = true;
        }
        if let Some(expanded) = decl.expanded {
            el = el.aria_expanded(expanded);
            applied.expanded = Some(expanded);
        }
        if let Some(toggled) = decl.toggled {
            el = el.aria_toggled(accesskit::Toggled::from(toggled));
            applied.toggled = Some(toggled);
        }
        if let Some((position, size)) = decl.position {
            el = el.aria_position_in_set(position).aria_size_of_set(size);
            applied.position = Some((position, size));
        }
        a11y_note(&applied);
        el
    }
}

impl<E: StatefulInteractiveElement> Declare for E {}

/// Wraps `child` in an accessibility node. GPUI's `.role(..)` cannot mark a node modal,
/// disabled, live or valued, so the elements that need those go through this one.
pub struct A11yNode {
    id: ElementId,
    decl: A11yDecl,
    child: AnyElement,
}

impl A11yNode {
    pub fn new(
        id: impl Into<ElementId>,
        role: Role,
        label: SharedString,
        modal: bool,
        child: impl IntoElement,
    ) -> Self {
        let mut decl = A11yDecl::new(role, label);
        decl.modal = modal;
        decl.wrapper = true;
        Self {
            id: id.into(),
            decl,
            child: child.into_any_element(),
        }
    }

    /// The node is announced when its value changes (toasts).
    pub fn live(mut self, live: accesskit::Live) -> Self {
        self.decl.live = Some(live);
        self
    }

    pub fn value(mut self, value: SharedString) -> Self {
        self.decl.value = Some(value);
        self
    }

    pub fn description(mut self, description: SharedString) -> Self {
        self.decl.description = Some(description);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.decl.disabled = disabled;
        self
    }

    pub fn selected(mut self, selected: Option<bool>) -> Self {
        self.decl.selected = selected;
        self
    }

    /// Expanded (`true`) or collapsed (`false`): a combo box with its list open.
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.decl.expanded = Some(expanded);
        self
    }

    /// The checked state (a disabled checkbox still reports it).
    pub fn toggled(mut self, toggled: bool) -> Self {
        self.decl.toggled = Some(toggled);
        self
    }

    /// The item's 1-based position in its set of `size` items ("3 of 5").
    pub fn position(mut self, position: usize, size: usize) -> Self {
        self.decl.position = Some((position, size));
        self
    }
}

impl Element for A11yNode {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
    ) -> (LayoutId, ()) {
        a11y_note(&self.decl);
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }

    fn a11y_role(&self) -> Option<Role> {
        self.decl.role
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        // ## m3b-t29-shots (named exception; T29 review I3): one writer, which tests call on a
        // recorded declaration (the test platforms build no AccessKit tree).
        write_node(&self.decl, node);
    }
}

// ## m3b-t29-shots (named exception; T29 review I3)
/// The AccessKit node an [`A11yNode`] of `decl` writes (its role aside): what assistive
/// technology reads. Tests build the node from a recorded declaration with it.
pub fn node_of(decl: &A11yDecl) -> accesskit::Node {
    let mut node = accesskit::Node::new(decl.role.unwrap_or(Role::GenericContainer));
    write_node(decl, &mut node);
    node
}

fn write_node(d: &A11yDecl, node: &mut accesskit::Node) {
    {
        node.set_label(d.name.to_string());
        if d.modal {
            node.set_modal();
        }
        if d.disabled {
            node.set_disabled();
        }
        if let Some(selected) = d.selected {
            node.set_selected(selected);
        }
        if let Some(description) = &d.description {
            node.set_description(description.to_string());
        }
        if let Some(value) = &d.value {
            node.set_value(value.to_string());
        }
        if let Some(live) = d.live {
            node.set_live(live);
        }
        if let Some(expanded) = d.expanded {
            node.set_expanded(expanded);
        }
        if let Some(toggled) = d.toggled {
            node.set_toggled(accesskit::Toggled::from(toggled));
        }
        if let Some((position, size)) = d.position {
            node.set_position_in_set(position);
            node.set_size_of_set(size);
        }
    }
}

/// A tooltip on a popover surface: one line, as long as it fits the window.
// ## m4b-t21-shots (named exception, T13 fr1 re-review n8): a text with a line break, or one
// line wider than the window can show, is laid out as wrapping lines at [`TIP_WRAP_W`]
// instead (a `Label` is one shaped line, and GPUI's line shaper panics on a `\n`; a row
// tooltip that folds several facts into one line ran past the window at 960 in TR/XT). A
// text that fits on one line draws exactly as before.
pub struct Tip {
    text: SharedString,
}

/// How wide a wrapping tooltip is (the narrower of this and the window less 8 px each side).
const TIP_WRAP_W: f32 = 360.0;
/// The tooltip's side padding (each side).
const TIP_PAD_X: f32 = 8.0;

impl Tip {
    /// The tooltip view for `text`, in the shape `.tooltip(..)` expects.
    pub fn view(text: SharedString, cx: &mut App) -> AnyView {
        cx.new(|_| Tip { text }).into()
    }
}

impl Render for Tip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        tip_body(&self.text, TextSource::Fluent, window, cx)
    }
}

// ## m5-t00a (PF-2, demofix r3): the shared body of [`Tip`] and of a truncating label's
// full-text tooltip (`text::Label::truncate`), so an ellipsized sentence longer than the window
// wraps inside it instead of running past its edge.
/// A tooltip's surface holding `text` (of `source`): one line where it fits the window, else
/// wrapping lines at most [`TIP_WRAP_W`] wide.
pub(crate) fn tip_body(
    text: &SharedString,
    source: TextSource,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let (style, ink) = (t.type_ramp.body_sm, t.colors.text.to_hsla());
    let surface = popover_surface(&theme).px(px(TIP_PAD_X)).py(px(4.0));
    let room = window.viewport_size().width - px(2.0 * TIP_PAD_X);
    if !text.contains('\n') && line_width(text, style, ink, window) + px(2.0 * TIP_PAD_X) <= room {
        return surface
            .child(Label::new(text.clone(), source, style, ink))
            .into_any_element();
    }
    // ## m4b-t21-shots: wrapping lines in a set width (a tooltip is laid out at its
    // min-content size, so a wrapping one needs its width): its widest line's, up to
    // `TIP_WRAP_W` (fix round 1, m8: two short lines hug their text).
    let lines: Vec<SharedString> = text
        .split('\n')
        .map(|l| SharedString::from(l.to_string()))
        .collect();
    let widest = lines
        .iter()
        .map(|l| line_width(l, style, ink, window))
        .fold(px(0.0), Pixels::max);
    let width = (widest + px(2.0 * TIP_PAD_X + 1.0))
        .min(px(TIP_WRAP_W))
        .min(window.viewport_size().width - px(2.0 * TIP_PAD_X));
    surface
        .w(width)
        .flex()
        .flex_col()
        .children(
            lines
                .into_iter()
                .map(|l| crate::text::paragraph(l, source, style, ink)),
        )
        .into_any_element()
}

/// The width `text` shapes to on one line in `style`.
fn line_width(
    text: &SharedString,
    style: hacivat_ui_core::theme::TypeStyle,
    color: hacivat_ui_core::gpui_surface::Hsla,
    window: &Window,
) -> Pixels {
    let run = hacivat_ui_core::gpui_surface::TextRun {
        len: text.len(),
        font: hacivat_ui_core::fonts::font_for(&style),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.clone(), px(style.size_px), &[run], None)
        .width
}
