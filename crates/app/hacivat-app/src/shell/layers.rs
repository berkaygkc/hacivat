//! `Layers`: views drawn above the tiles in stack order (dialogs, popup menus, the palette).
//! The workspace owns the stack; Escape pops the topmost layer unless the layer's view handles
//! it first, and popping restores the focus the layer recorded.

use hacivat_ui::focus_home::{HomeSlot, first_stop_home};
// ## m4b-demofix-7 (F23, R-DF-8): a modal layer's top stays once the user works in it.
use hacivat_ui::settle::{Settle, modal_host};
use hacivat_ui_core::gpui_surface::{
    AnyElement, AnyView, EntityId, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Styled, Subscription, Window, div, px,
};
use hacivat_ui_core::theme::Theme;

/// The key context of a dialog layer.
pub const DIALOG_CONTEXT: &str = "Dialog";
/// The key context of a popup-menu layer.
pub const MENU_CONTEXT: &str = "Menu";
/// How much of the ground shows through behind a dialog (the dialog host dims the workspace).
const SCRIM_ALPHA: f32 = 0.6;

/// One view above the tiles.
pub struct Layer {
    pub id: &'static str,
    /// Pushed onto `Workspace::context_stack` while the layer is open.
    pub context: &'static str,
    pub view: AnyView,
    /// Focused again when the layer is popped; `push_layer` records the focused element when
    /// this is `None`.
    pub restore_focus: Option<FocusHandle>,
    /// A modal layer dims and blocks what is under it, and while one is open only the top
    /// layer's bindings (and `app.quit`) resolve (P47). `open_dialog` sets it.
    pub modal: bool,
}

struct Entry {
    layer: Layer,
    // ## m4-t33d-fr1 (ruling R-T33d-5): the layer is a focus home; its primary is its first
    // Tab stop (a dialog's first field or button).
    home: HomeSlot,
    // ## m4b-demofix-7 (F23, R-DF-8)
    /// Where a modal layer's card settled ([`modal_host`]).
    settle: Settle,
    /// Keeps the host's subscription to the layer's events alive while it is open.
    _subscription: Option<Subscription>,
}

/// The layer stack, bottom first.
#[derive(Default)]
pub struct Layers {
    stack: Vec<Entry>,
}

impl Layers {
    pub fn push(&mut self, layer: Layer, subscription: Option<Subscription>) {
        self.stack.push(Entry {
            layer,
            home: HomeSlot::new(),
            settle: Settle::new(),
            _subscription: subscription,
        });
    }

    /// Removes the topmost layer.
    pub fn pop(&mut self) -> Option<Layer> {
        self.stack.pop().map(|e| e.layer)
    }

    // ## m3b-t21-confirm (named exception): stack-aware focus.
    /// Removes the layer whose view is `view` and says whether it was the top one. A layer
    /// removed from under another hands its focus-restore target to the layer that was right
    /// above it: that layer was opened while the removed one had the focus, so the target it
    /// recorded is gone with it.
    pub fn remove_view_in_stack(&mut self, view: EntityId) -> Option<(Layer, bool)> {
        let at = self
            .stack
            .iter()
            .position(|e| e.layer.view.entity_id() == view)?;
        let was_top = at + 1 == self.stack.len();
        let layer = self.stack.remove(at).layer;
        if !was_top && let Some(above) = self.stack.get_mut(at) {
            above.layer.restore_focus = layer.restore_focus.clone();
        }
        Some((layer, was_top))
    }

    /// Removes the layer whose view is `view`.
    pub fn remove_view(&mut self, view: EntityId) -> Option<Layer> {
        let at = self
            .stack
            .iter()
            .position(|e| e.layer.view.entity_id() == view)?;
        Some(self.stack.remove(at).layer)
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.stack.iter().map(|e| e.layer.id).collect()
    }

    pub fn contexts(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.stack.iter().map(|e| e.layer.context)
    }

    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// Whether any open layer is modal.
    pub fn has_modal(&self) -> bool {
        self.stack.iter().any(|e| e.layer.modal)
    }

    /// The top layer's context while a modal layer is open (P47).
    pub fn modal_context(&self) -> Option<&'static str> {
        if !self.has_modal() {
            return None;
        }
        self.stack.last().map(|e| e.layer.context)
    }

    // ## m4b-demofix-7 fix round 1 (I1)
    /// Settles the top layer when it is modal (R-DF-8): the shell calls it for every key before
    /// its keymap runs, because a chord the keymap takes (Test, Save in the connection dialog)
    /// stops the key before it reaches the layer's own listener.
    pub fn settle_top(&self) {
        if let Some(top) = self.stack.last().filter(|e| e.layer.modal) {
            top.settle.hold();
        }
    }

    /// The layers as elements, bottom first. A modal layer sits over a dimmed ground that takes
    /// every click; the scrim starts below the title bar, so the capsule (the environment and
    /// the connection state) is never dimmed (NOTES cross-cutting #1, PO Q1), while the title
    /// bar turns inert (`TitleBar::inert`). Its card is centred in that area until the user
    /// first works in it (a key, or a press inside the card), then keeps its top edge (R-DF-8,
    /// R-DF-8a, [`modal_host`]):
    /// it grows and shrinks downward only, and only a window resize places it again. Other
    /// layers cover the window and place themselves (a popup menu at its anchor, dismissing
    /// itself on a press outside). Debug selectors: `layer-<id>`.
    pub fn elements(&self, theme: &Theme, window: &Window) -> Vec<AnyElement> {
        let t = theme.tokens;
        let c = &t.colors;
        self.stack
            .iter()
            .map(|entry| {
                let layer = &entry.layer;
                let view = layer.view.entity_id();
                let id = layer.id;
                let overlay = div()
                    .debug_selector(move || format!("layer-{id}"))
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0();
                let content = first_stop_home(&entry.home, layer.view.clone());
                if layer.modal {
                    let mut scrim = c.ground.to_hsla();
                    scrim.a = SCRIM_ALPHA;
                    let overlay = overlay
                        .top(px(t.spacing.titlebar_height))
                        .bg(scrim)
                        .occlude();
                    modal_host(overlay, content, &entry.settle, window)
                        .id(("layer", view.as_u64()))
                        .into_any_element()
                } else {
                    overlay
                        .top_0()
                        .id(("layer", view.as_u64()))
                        .child(content)
                        .into_any_element()
                }
            })
            .collect()
    }
}

#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    reason = "tests force a frame (a change frame or a read) with `Window::refresh`; the app asks through `hacivat_ui::frame` (m4b-refresh-fix)"
)]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, Bounds, Context, Pixels, Render, TestAppContext, VisualTestContext,
        Window, px, size,
    };
    use hacivat_ui_core::theme::ThemeMode;
    use std::cell::Cell;
    use std::rc::Rc;

    struct Card;

    impl Render for Card {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .debug_selector(|| "probe-card".to_string())
                .w(px(200.0))
                .h(px(100.0))
        }
    }

    struct Host {
        layers: Layers,
    }

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = *Theme::get(cx);
            div()
                .relative()
                .size_full()
                .children(self.layers.elements(&theme, window))
        }
    }

    /// The overlay and card bounds of one layer in an 800 × 600 window.
    fn overlay_bounds(cx: &mut TestAppContext, modal: bool) -> (Bounds<Pixels>, Bounds<Pixels>) {
        cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
        let (_, vcx) = cx.add_window_view(|_, cx| {
            let mut layers = Layers::default();
            layers.push(
                Layer {
                    id: "probe",
                    context: DIALOG_CONTEXT,
                    view: cx.new(|_| Card).into(),
                    restore_focus: None,
                    modal,
                },
                None,
            );
            Host { layers }
        });
        vcx.simulate_resize(size(px(800.0), px(600.0)));
        vcx.run_until_parked();
        (
            vcx.debug_bounds("layer-probe").expect("overlay drawn"),
            vcx.debug_bounds("probe-card").expect("card drawn"),
        )
    }

    fn modal_overlay_bounds(cx: &mut TestAppContext) -> Bounds<Pixels> {
        overlay_bounds(cx, true).0
    }

    #[gpui::test]
    fn modal_scrim_starts_below_the_title_bar(cx: &mut TestAppContext) {
        let b = modal_overlay_bounds(cx);
        assert_eq!(b.origin.y, px(40.0));
        assert_eq!((b.left(), b.bottom()), (px(0.0), px(600.0)));
        assert_eq!(b.size.width, px(800.0));
        // The dialog is centred in the area under the title bar.
        let (overlay, card) = overlay_bounds(cx, true);
        assert_eq!(card.center(), overlay.center());
        // A non-modal layer (a popup menu) still covers the window and places itself.
        let (popover, _) = overlay_bounds(cx, false);
        assert_eq!(popover.origin.y, px(0.0));
    }

    // ## m4b-demofix-7 (F23, R-DF-8): focus-anchored resizing.

    /// A card whose height the test sets, as tall as its content but never taller than its
    /// area (`max_h_full`, as `dialog_frame`), with a focus of its own.
    struct Growing {
        height: Rc<Cell<f32>>,
        focus: FocusHandle,
        // ## m4b-demofix-7 fix round 1 (M9): two cards in one window.
        selector: &'static str,
    }

    impl Render for Growing {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let selector = self.selector;
            div()
                .debug_selector(move || selector.to_string())
                .track_focus(&self.focus)
                .w(px(200.0))
                .max_h_full()
                .h(px(self.height.get()))
        }
    }

    /// A modal layer with an `h` px card in an 800 × 600 window (the area under the 40 px
    /// title bar is 560 px tall), the card focused; returns the height cell.
    fn open_growing(cx: &mut TestAppContext, h: f32) -> (&mut VisualTestContext, Rc<Cell<f32>>) {
        let (_, vcx, height) = open_host(cx, h);
        (vcx, height)
    }

    /// [`open_growing`], with the host (its layers can be pushed and popped).
    fn open_host(
        cx: &mut TestAppContext,
        h: f32,
    ) -> (gpui::Entity<Host>, &mut VisualTestContext, Rc<Cell<f32>>) {
        cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
        let height = Rc::new(Cell::new(h));
        let shared = height.clone();
        let (host, vcx) = cx.add_window_view(move |window, cx| {
            let mut layers = Layers::default();
            layers.push(
                growing_layer("grow", "growing-card", shared, window, cx),
                None,
            );
            Host { layers }
        });
        vcx.simulate_resize(size(px(800.0), px(600.0)));
        vcx.run_until_parked();
        (host, vcx, height)
    }

    /// A modal layer `id` with a focused card (`selector`) as tall as `height`.
    fn growing_layer<T>(
        id: &'static str,
        selector: &'static str,
        height: Rc<Cell<f32>>,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> Layer {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let card = cx.new(|_| Growing {
            height,
            focus,
            selector,
        });
        Layer {
            id,
            context: DIALOG_CONTEXT,
            view: card.into(),
            restore_focus: None,
            modal: true,
        }
    }

    /// Sets the card's height, draws a frame and returns the card's bounds.
    fn grow(vcx: &mut VisualTestContext, height: &Cell<f32>, h: f32) -> Bounds<Pixels> {
        height.set(h);
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
        card(vcx)
    }

    fn card(vcx: &mut VisualTestContext) -> Bounds<Pixels> {
        vcx.debug_bounds("growing-card").expect("card drawn")
    }

    /// A key inside the dialog (the first one settles it).
    fn key(vcx: &mut VisualTestContext) {
        vcx.simulate_keystrokes("down");
        vcx.run_until_parked();
    }

    /// R-DF-8: until the user works in it a dialog is centred (content that lands before the
    /// first key, a first search answering, still centres it); after the first key its top
    /// stays put while its content grows and shrinks, and it grows downward only.
    #[gpui::test]
    fn a_settled_dialog_keeps_its_top_while_its_content_changes(cx: &mut TestAppContext) {
        let (vcx, height) = open_growing(cx, 100.0);
        // Centred in the 560 px area under the title bar: 40 + (560 - 100) / 2.
        assert_eq!(card(vcx).origin.y, px(270.0));
        assert_eq!(
            grow(vcx, &height, 300.0).origin.y,
            px(170.0),
            "no input yet"
        );
        key(vcx);
        assert_eq!(card(vcx).origin.y, px(170.0), "the key moves nothing");
        for h in [100.0, 420.0, 40.0, 300.0] {
            let b = grow(vcx, &height, h);
            assert_eq!(b.origin.y, px(170.0), "{h} px: the top stays");
            assert_eq!(b.size.height, px(h), "{h} px: it grows downward");
        }
    }

    /// R-DF-8: a settled dialog that would grow past the bottom of its area stops there (the
    /// card is no taller than the area below its top; a dialog's body scrolls), its top put.
    #[gpui::test]
    fn a_settled_dialog_stops_at_the_bottom_and_never_moves_up(cx: &mut TestAppContext) {
        let (vcx, height) = open_growing(cx, 300.0);
        key(vcx);
        let b = grow(vcx, &height, 2_000.0);
        assert_eq!(b.origin.y, px(170.0));
        assert_eq!(b.bottom(), px(600.0), "clamped at the area's bottom");
        assert_eq!(
            grow(vcx, &height, 100.0).origin.y,
            px(170.0),
            "shrinking keeps it"
        );
    }

    /// R-DF-8: a window resize places a settled dialog again (centred for the new size,
    /// clamped to its area), and it then holds that place.
    #[gpui::test]
    fn a_window_resize_places_a_settled_dialog_again(cx: &mut TestAppContext) {
        let (vcx, height) = open_growing(cx, 300.0);
        key(vcx);
        assert_eq!(grow(vcx, &height, 100.0).origin.y, px(170.0));
        vcx.simulate_resize(size(px(800.0), px(800.0)));
        vcx.run_until_parked();
        // 40 + (760 - 100) / 2.
        assert_eq!(card(vcx).origin.y, px(370.0), "re-centred for the new size");
        let b = grow(vcx, &height, 500.0);
        assert_eq!(b.origin.y, px(370.0), "then held again");
        assert_eq!(b.bottom(), px(800.0), "and clamped at the bottom");
        // A window too short for the card: it fills the area from its top.
        vcx.simulate_resize(size(px(800.0), px(300.0)));
        vcx.run_until_parked();
        let b = card(vcx);
        assert_eq!((b.origin.y, b.bottom()), (px(40.0), px(300.0)));
    }

    // ## m4b-demofix-7 fix round 1 (R-DF-8a, M9)
    /// A press inside the card settles the dialog; a press on the scrim around it does not.
    #[gpui::test]
    fn a_press_inside_the_card_settles_it_and_one_on_the_scrim_does_not(cx: &mut TestAppContext) {
        let (vcx, height) = open_growing(cx, 100.0);
        assert_eq!(card(vcx).origin.y, px(270.0));
        vcx.simulate_click(gpui::point(px(20.0), px(100.0)), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            grow(vcx, &height, 300.0).origin.y,
            px(170.0),
            "the scrim: centred"
        );
        let inside = card(vcx).center();
        vcx.simulate_click(inside, gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            grow(vcx, &height, 100.0).origin.y,
            px(170.0),
            "the card: settled"
        );
    }

    /// A dialog stacked over a settled one is placed (and settles) on its own; the one under
    /// it keeps its top while the other is open and after it closes.
    #[gpui::test]
    fn a_dialog_over_a_settled_one_leaves_it_where_it_was(cx: &mut TestAppContext) {
        let (host, vcx, height) = open_host(cx, 100.0);
        key(vcx);
        assert_eq!(grow(vcx, &height, 300.0).origin.y, px(270.0));
        let nested = Rc::new(Cell::new(100.0));
        let shared = nested.clone();
        host.update_in(vcx, |h, window, cx| {
            let layer = growing_layer("nested", "nested-card", shared, window, cx);
            h.layers.push(layer, None);
            cx.notify();
        });
        vcx.run_until_parked();
        let over = vcx.debug_bounds("nested-card").expect("the nested card");
        assert_eq!(over.origin.y, px(270.0), "centred on its own");
        assert_eq!(card(vcx).origin.y, px(270.0), "the one under it stays");
        assert_eq!(grow(vcx, &height, 100.0).origin.y, px(270.0));
        host.update(vcx, |h, cx| {
            h.layers.pop();
            cx.notify();
        });
        vcx.run_until_parked();
        assert_eq!(grow(vcx, &height, 400.0).origin.y, px(270.0), "still held");
    }

    /// A dialog closed and opened again is placed afresh: centred until it settles again.
    #[gpui::test]
    fn a_dialog_opened_again_is_placed_afresh(cx: &mut TestAppContext) {
        let (host, vcx, height) = open_host(cx, 100.0);
        key(vcx);
        assert_eq!(grow(vcx, &height, 300.0).origin.y, px(270.0), "held");
        let again = Rc::new(Cell::new(300.0));
        let shared = again.clone();
        host.update_in(vcx, |h, window, cx| {
            h.layers.pop();
            let layer = growing_layer("grow", "growing-card", shared, window, cx);
            h.layers.push(layer, None);
            cx.notify();
        });
        vcx.run_until_parked();
        // 40 + (560 - 300) / 2: centred again.
        assert_eq!(card(vcx).origin.y, px(170.0));
    }
}
