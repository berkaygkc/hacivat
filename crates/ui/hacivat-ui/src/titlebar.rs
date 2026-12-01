//! The 40 px title bar (DESIGN.md): padding `0 10px 0 14px`, the traffic-light inset on macOS,
//! the brand, the connection [`Capsule`], a centred palette field, trailing controls and, on
//! Windows and Linux, the app menu and the window controls.
//!
//! The bar is draggable (`start_window_move`) and a double click zooms; only its inert regions
//! (inset, brand, spacers) start a drag so buttons keep their clicks. The Overflow Rule is
//! [`titlebar_fit`]: trailing segments collapse into an overflow button before the palette
//! field shrinks; a placeholder that no longer fits ellipsizes.
//!
//! M2b (Task 22 fix round 1, ruling I1): the capsule gets the title bar's free space as its
//! [`Capsule::max_width`]: the window less everything before it, the palette field at its
//! minimum and the trailing controls at their own widths, so a long capsule never pushes the
//! palette below `PALETTE_MIN_PX` or the trailing controls off the window. The bar measures
//! where the capsule starts and how wide the trailing controls are in each frame
//! (`BarRoom`); a change draws again.
//!
//! ## m4-m3carry (U-6 c; M3 PO item P2-04): before the capsule gives up a trust word (an access
//! word, read-only or read-write, or the unencrypted word) that the room would keep, the
//! palette field collapses to its magnifier icon ([`PALETTE_ICON_PX`] square, the field's
//! frame), and the capsule gets the room the field gave up. The capsule reports where each of
//! its trust words gives way ([`TrustRooms`], `BarRoom::capsule_trust`); the field collapses
//! when the capsule gives up fewer of them beside the icon than beside the field at its
//! minimum (a collapse that would keep none leaves the field whole). The icon keeps the
//! field's click, its name and, as its tooltip, its words and keys (`TitleBar::palette_tip`);
//! ⌘K still opens the palette.

use std::rc::Rc;

use hacivat_ui_core::gpui_surface::{
    AnyElement, App, Bounds, ClickEvent, Div, ElementId, Global, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, WindowControlArea, div, px,
};
use hacivat_ui_core::theme::{Caps, Theme, TypeStyle};
use hacivat_ui_core::window::{ChromeKind, TRAFFIC_LIGHTS_INSET_PX};

use crate::button::{Button, ButtonKind, ClickHandler, hover_listener, interaction_state};
use crate::capsule::{Capsule, TrustRooms};
use crate::icon::{Icon, IconName, IconSize};
use crate::l10n::ui_text;
use crate::popover::{A11yNode, Declare, Tip, lazy};
use crate::text::{Label, TextSource};

/// Width of the overflow button that takes the trailing segments.
pub const OVERFLOW_BUTTON_PX: f32 = 24.0;
/// The palette field's preferred and minimum widths (harman: `flex: 0 1 290px`,
/// `min-width: 170px`).
pub const PALETTE_PREF_PX: f32 = 290.0;
pub const PALETTE_MIN_PX: f32 = 170.0;
// ## m4-m3carry (U-6 c, P2-04)
/// The collapsed palette field: its magnifier in a square of the field's height
/// (`spacing.field_height`).
pub const PALETTE_ICON_PX: f32 = 26.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TitleBarFit {
    /// The trailing segments live behind the overflow button.
    pub segments_in_overflow: bool,
    pub palette_width: f32,
}

/// The Overflow Rule (F13). With `available = width - fixed`: when the preferred palette and
/// all segments fit, nothing changes. Otherwise the segments move behind a 24 px overflow
/// button and the palette takes what is left, up to its preferred width (the field's
/// `min_w` keeps it at `PALETTE_MIN_PX` or wider).
pub fn titlebar_fit(width: f32, fixed: f32, palette_pref: f32, segments: f32) -> TitleBarFit {
    let available = width - fixed;
    if available >= palette_pref + segments {
        return TitleBarFit {
            segments_in_overflow: false,
            palette_width: palette_pref,
        };
    }
    let palette_width = palette_pref.min(available - OVERFLOW_BUTTON_PX).max(0.0);
    TitleBarFit {
        segments_in_overflow: true,
        palette_width,
    }
}

struct PaletteField {
    placeholder: SharedString,
    keys: SharedString,
    on_click: ClickHandler,
}

/// What the Overflow Rule needs to know (the bar cannot measure its own children).
struct FitInputs {
    /// Width of everything that never moves: brand, capsule, paddings, window controls.
    fixed: f32,
    /// Combined width of the trailing segments.
    segments: f32,
    on_overflow: ClickHandler,
}

pub struct TitleBar {
    chrome: ChromeKind,
    brand: Option<SharedString>,
    capsule: Option<Capsule>,
    palette: Option<PaletteField>,
    right: Vec<AnyElement>,
    app_menu: Option<ClickHandler>,
    fit: Option<FitInputs>,
    inert: bool,
    // ## m3a-t01b-seams (fix round 1)
    on_close: Option<CloseHandler>,
    // ## m4-m3carry (U-6 c; fix round 1, m7: kept on the bar, so the call order is free)
    palette_tip: Option<SharedString>,
}

/// What the client-side close button does (`TitleBar::on_close`).
pub type CloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;

impl TitleBar {
    pub fn new(chrome: ChromeKind) -> Self {
        Self {
            chrome,
            brand: None,
            capsule: None,
            palette: None,
            right: Vec::new(),
            app_menu: None,
            fit: None,
            inert: false,
            on_close: None,
            palette_tip: None,
        }
    }

    /// What the client-drawn close button does (Linux client decorations): the host's quit
    /// request, so its quit guard is asked first (D-014). Without it the button removes the
    /// window. Windows' caption close and macOS's traffic light go through the platform, whose
    /// should-close callback the host sets.
    pub fn on_close(mut self, on_close: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(on_close));
        self
    }

    /// Whether a modal layer is open (M2a): the palette field, the capsule, the trailing
    /// segments, the overflow button and the app menu then ignore the pointer, and the palette
    /// field, the capsule and the two buttons are announced as disabled. The trailing segments
    /// are the caller's elements: build them inert too (`Segmented::inert`). The drag regions,
    /// the traffic lights and the window controls stay live, and the bar is drawn as usual (the
    /// scrim starts below it, NOTES cross-cutting #1).
    pub fn inert(mut self, inert: bool) -> Self {
        self.inert = inert;
        self
    }

    /// The product word, pre-cased for small caps (`cm-brand-hacivat-caps`).
    pub fn brand(mut self, word_caps: SharedString) -> Self {
        self.brand = Some(word_caps);
        self
    }

    pub fn capsule(mut self, capsule: Capsule) -> Self {
        self.capsule = Some(capsule);
        self
    }

    pub fn palette_field(
        mut self,
        placeholder: SharedString,
        keys: SharedString,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.palette = Some(PaletteField {
            placeholder,
            keys,
            on_click: Rc::new(on_click),
        });
        self
    }

    // ## m4-m3carry (U-6 c, P2-04)
    /// The collapsed palette field's tooltip and accessible name: its words and keys, as the
    /// host's Fluent joins them ("Search or run a command · ⌘K"). Without it the icon is named
    /// by the placeholder alone. Before or after [`palette_field`](Self::palette_field), alike.
    pub fn palette_tip(mut self, tip: SharedString) -> Self {
        self.palette_tip = Some(tip);
        self
    }

    /// The trailing segments (view switcher, language and theme toggles).
    pub fn right(mut self, segments: Vec<AnyElement>) -> Self {
        self.right = segments;
        self
    }

    /// The hamburger that opens the application menu (Windows and Linux).
    pub fn app_menu(
        mut self,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.app_menu = Some(Rc::new(on_click));
        self
    }

    /// Enables the Overflow Rule: with `fixed` px of unmovable content and `segments` px of
    /// trailing segments, a narrow window replaces the segments by an overflow button that
    /// calls `on_overflow` (the host opens a popup menu of the segments' actions).
    pub fn overflow(
        mut self,
        fixed: f32,
        segments: f32,
        on_overflow: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.fit = Some(FitInputs {
            fixed,
            segments,
            on_overflow: Rc::new(on_overflow),
        });
        self
    }
}

// ## m2b-t22-live (fix round 1, ruling I1)
/// Where the capsule starts and how wide the trailing controls are, as the last frame laid
/// them out (neither depends on the capsule). Kept per window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct BarRoom {
    capsule_left: Option<f32>,
    trailing: Option<f32>,
    // ## m4-m3carry (U-6 c, P2-04)
    /// Where the capsule's trust words give way (none: no trust word, or not measured yet).
    capsule_trust: TrustRooms,
}

/// An empty canvas over its parent that hands the parent's bounds to `note` each frame.
fn measure(note: impl Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static) -> impl IntoElement {
    hacivat_ui_core::gpui_surface::canvas(
        move |bounds, window, cx| note(bounds, window, cx),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

// ## m2b-t22-live (fix round 2, R1-I1)
/// Where the palette field (its frame, border included) and the trailing controls were laid
/// out in the last frame, recorded only while this global is installed: the shots harness
/// checks on every shot that the trailing controls sit inside the window at their place and
/// that the palette field keeps [`PALETTE_MIN_PX`] (a layout check, not a text one). The app
/// never installs it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TitleBarProbe {
    pub palette: Option<Bounds<Pixels>>,
    pub trailing: Option<Bounds<Pixels>>,
    /// The bar's right padding: where the trailing controls end, from the window's right edge.
    pub right_padding: f32,
    // ## m4-m3carry (U-6 c, P2-04)
    /// The palette field is collapsed to its icon (it is then [`PALETTE_ICON_PX`] wide).
    pub palette_collapsed: bool,
}

impl Global for TitleBarProbe {}

/// Lays a transparent cover over `el` that takes every press, so the controls under it do
/// nothing while the bar is inert (and show no hover).
/// Debug selector: `titlebar-inert-<what>`.
fn inert_cover(el: Div, inert: bool, what: &'static str) -> Div {
    if !inert {
        return el;
    }
    el.relative().child(
        div()
            .debug_selector(move || format!("titlebar-inert-{what}"))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude(),
    )
}

/// Makes `el` start a window drag on press and zoom on a double click.
fn drag_region(el: Div) -> Div {
    el.window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count >= 2 {
                if cfg!(target_os = "macos") {
                    window.titlebar_double_click();
                } else {
                    window.zoom_window();
                }
            } else {
                window.start_window_move();
            }
        })
}

impl IntoElement for TitleBar {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        lazy(move |window, cx| self.build(window, cx)).into_any_element()
    }
}

impl TitleBar {
    fn build(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let c = &t.colors;
        let chrome = self.chrome;
        let inert = self.inert;
        let width = f32::from(window.viewport_size().width);
        let fit = self
            .fit
            .as_ref()
            .map(|f| titlebar_fit(width, f.fixed, PALETTE_PREF_PX, f.segments));
        // ## m2b-t22-live (ruling I1): the capsule's room.
        let room = window.use_keyed_state(ElementId::from("titlebar-room"), cx, |_, _| {
            std::rc::Rc::new(std::cell::Cell::new(BarRoom::default()))
        });
        let room = room.read(cx).clone();
        let palette_room = if self.palette.is_some() {
            PALETTE_MIN_PX + t.spacing.s_2xl
        } else {
            0.0
        };
        // The capsule's room beside a palette field `palette_room` px wide (its margin in).
        let room_beside = |palette_room: f32| match room.get() {
            BarRoom {
                capsule_left: Some(left),
                trailing: Some(trailing),
                ..
            } => Some((width - left - trailing - palette_room - t.spacing.lg).max(0.0)),
            _ => None,
        };
        // ## m4-m3carry (U-6 c, P2-04): the field collapses to its icon when the room that frees
        // keeps a trust word the capsule would give up beside the field at its minimum. The
        // capsule's trust rooms do not depend on its room, so the choice does not flip from
        // frame to frame.
        let icon_room = room_beside(PALETTE_ICON_PX + t.spacing.s_2xl);
        let collapsed = self.palette.is_some()
            && match (room_beside(palette_room), icon_room) {
                (Some(whole), Some(icon)) => {
                    let trust = room.get().capsule_trust;
                    trust.given_up_at(icon) < trust.given_up_at(whole)
                }
                _ => false,
            };
        let capsule_max = if collapsed {
            icon_room
        } else {
            room_beside(palette_room)
        };

        let mut bar = div()
            .debug_selector(|| "title-bar".to_string())
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(t.spacing.titlebar_height))
            .flex_none()
            .pl(px(t.spacing.s_2xl))
            .pr(px(t.spacing.lg))
            .border_b_1()
            .border_color(c.seam.to_hsla())
            .bg(c.ground.to_hsla());

        if chrome == ChromeKind::MacTrafficLights {
            bar = bar.child(drag_region(
                div().w(px(TRAFFIC_LIGHTS_INSET_PX)).h_full().flex_none(),
            ));
        }
        if let Some(word) = self.brand {
            let style = TypeStyle {
                size_px: 14.5,
                weight: 600,
                line_height: 14.5 * 1.35,
                letter_spacing_px: 14.5 * 0.09,
                caps: Caps::SynthesizedSmallCaps,
                ..t.type_ramp.body
            };
            bar = bar
                .child(drag_region(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(t.spacing.md))
                        .pr(px(t.spacing.s_2xl))
                        .child(
                            Icon::new(IconName::HvMark)
                                .size(IconSize::Brand)
                                .color(c.text_2.to_hsla()),
                        )
                        .child(Label::new(
                            word,
                            TextSource::Fluent,
                            style,
                            c.text.to_hsla(),
                        )),
                ))
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(18.0))
                        .flex_none()
                        .bg(c.seam.to_hsla()),
                );
        }
        if let Some(capsule) = self.capsule {
            let at = room.clone();
            // ## m4-m3carry (U-6 c, P2-04): where the capsule's trust words give way.
            let trust_at = room.clone();
            let capsule = capsule.on_trust_room(Rc::new(move |rooms, window| {
                let mut r = trust_at.get();
                if r.capsule_trust.differs(&rooms) {
                    r.capsule_trust = rooms;
                    trust_at.set(r);
                    // ## m4b-refresh-fix: asked for outside the draw (`crate::frame`).
                    crate::frame::request_next_frame_here(window);
                }
            }));
            // Fix round 2 (R1-I1): the capsule never shrinks with the bar (the palette field
            // gives way, down to its minimum, which `capsule_max` leaves it); it is clamped to
            // its room instead, where only its name gives way.
            bar = bar.child(inert_cover(
                div()
                    .relative()
                    .flex_none()
                    .ml(px(t.spacing.xl))
                    .child(capsule.inert(inert).max_width(capsule_max))
                    .child(measure(move |bounds, window, _| {
                        let left = Some(f32::from(bounds.left()));
                        let mut r = at.get();
                        if r.capsule_left != left {
                            r.capsule_left = left;
                            at.set(r);
                            // ## m4b-refresh-fix: asked for outside the draw (`crate::frame`).
                            crate::frame::request_next_frame_here(window);
                        }
                    })),
                inert,
                "capsule",
            ));
        }
        bar = bar.child(drag_region(div().flex_1().h_full()));

        if let Some(palette) = self.palette {
            let w = fit.map_or(PALETTE_PREF_PX, |f| f.palette_width);
            let mut label_style = t.type_ramp.body;
            label_style.size_px = label_style.size_px.max(11.0);
            let on_click = palette.on_click;
            let name = palette.placeholder.clone();
            // ## m4-m3carry (U-6 c, P2-04): collapsed, the field is its magnifier in the
            // field's frame, named (and its tooltip) by its words and keys.
            let name = match (&self.palette_tip, collapsed) {
                (Some(tip), true) => tip.clone(),
                _ => name,
            };
            let magnifier = Icon::new(IconName::Search)
                .size(IconSize::Chrome)
                .color(c.text_3.to_hsla());
            let frame = div()
                .id(ElementId::from("palette-field"))
                .debug_selector(|| "palette-field".to_string())
                .flex()
                .flex_row()
                .items_center()
                .mr(px(t.spacing.s_2xl))
                .h(px(t.spacing.field_height))
                .border_1()
                .border_color(c.seam.to_hsla())
                .rounded(px(t.radii.sm));
            let field = if collapsed {
                let tip = name.clone();
                let frame = frame
                    .flex_none()
                    .w(px(PALETTE_ICON_PX))
                    .justify_center()
                    .child(magnifier);
                if inert {
                    frame
                } else {
                    frame.tooltip(move |_, cx| Tip::view(tip.clone(), cx))
                }
            } else {
                frame
                    .flex_shrink(1.0)
                    .flex_basis(px(w))
                    .min_w(px(PALETTE_MIN_PX))
                    .pl(px(9.0))
                    .pr(px(t.spacing.sm))
                    .gap(px(t.spacing.md))
                    .child(magnifier)
                    .child(
                        div().flex_1().min_w(px(0.0)).child(
                            Label::new(
                                palette.placeholder,
                                TextSource::Fluent,
                                label_style,
                                c.text_3.to_hsla(),
                            )
                            .id("palette-placeholder")
                            // The field's width comes from the Overflow Rule; a placeholder longer
                            // than what is left of it (pseudo-locales, long translations) ellipsizes
                            // instead of being cut mid-glyph (Task 18 shots, assertion b).
                            .truncate(true),
                        ),
                    )
                    .child(Label::new(
                        palette.keys,
                        TextSource::Shortcut,
                        t.type_ramp.mono_kbd,
                        c.text_3.to_hsla(),
                    ))
            };
            let field = field
                // ## m2b-t22-live (fix round 2): its frame, border included, for the probe.
                .relative()
                .child(
                    hacivat_ui_core::gpui_surface::canvas(
                        move |bounds, _, cx| {
                            if cx.has_global::<TitleBarProbe>() {
                                let probe = cx.global_mut::<TitleBarProbe>();
                                probe.palette = Some(bounds);
                                // ## m4-m3carry (U-6 c)
                                probe.palette_collapsed = collapsed;
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .left(px(-1.0))
                    .top(px(-1.0))
                    .right(px(-1.0))
                    .bottom(px(-1.0)),
                );
            // As `Button`: declared on the clickable field while enabled (an assistive-technology
            // Click reaches `on_click`), wrapped in a disabled node while inert.
            let field = if inert {
                A11yNode::new("palette-field-node", Role::Button, name, false, field)
                    .disabled(true)
                    .into_any_element()
            } else {
                field
                    .declare(Role::Button, name, None)
                    .cursor_pointer()
                    .on_click(move |event, window, cx| on_click(event, window, cx))
                    .into_any_element()
            };
            bar = bar.child(field).child(drag_region(div().flex_1().h_full()));
        }

        // ## m2b-t22-live (ruling I1): the trailing controls in one measured row (the same
        // layout: a row of the same children).
        let mut trailing = div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .flex_none();
        let overflowed = fit.is_some_and(|f| f.segments_in_overflow);
        if overflowed {
            if let Some(f) = &self.fit {
                let on_overflow = f.on_overflow.clone();
                trailing = trailing.child(inert_cover(
                    div().child(
                        Button::new("titlebar-overflow", ui_text(cx, "hui-menu-more"))
                            .kind(ButtonKind::Icon)
                            .fixed_width(OVERFLOW_BUTTON_PX)
                            .icon(IconName::Ellipsis)
                            .inert(inert)
                            .on_click_rc(on_overflow),
                    ),
                    inert,
                    "overflow",
                ));
            }
        } else if !self.right.is_empty() {
            trailing = trailing.child(inert_cover(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(t.spacing.md))
                    .children(self.right),
                inert,
                "right",
            ));
        }

        let controls = matches!(chrome, ChromeKind::WindowsCaption | ChromeKind::LinuxClient);
        if controls {
            if let Some(on_click) = self.app_menu {
                trailing = trailing.child(inert_cover(
                    div().ml(px(t.spacing.md)).child(
                        Button::new("titlebar-app-menu", ui_text(cx, "hui-menu-app"))
                            .kind(ButtonKind::Icon)
                            .icon(IconName::Menu)
                            .inert(inert)
                            .on_click_rc(on_click),
                    ),
                    inert,
                    "app-menu",
                ));
            }
            trailing = trailing.child(caption_buttons(chrome, self.on_close.clone(), window, cx));
        }
        let at = room;
        let right_padding = t.spacing.lg;
        trailing = trailing.child(measure(move |bounds, window, cx| {
            if cx.has_global::<TitleBarProbe>() {
                let probe = cx.global_mut::<TitleBarProbe>();
                probe.trailing = Some(bounds);
                probe.right_padding = right_padding;
            }
            let w = Some(f32::from(bounds.size.width));
            let mut r = at.get();
            if r.trailing != w {
                r.trailing = w;
                at.set(r);
                // ## m4b-refresh-fix: asked for outside the draw (`crate::frame`).
                crate::frame::request_next_frame_here(window);
            }
        }));
        bar = bar.child(trailing);
        bar.into_any_element()
    }
}

/// Minimize, maximize and close. On Windows the platform handles them through
/// `WindowControlArea`; on Linux (client decorations) the click handlers act.
fn caption_buttons(
    chrome: ChromeKind,
    on_close: Option<CloseHandler>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = &t.colors;
    let specs = [
        (
            "window-minimize",
            "hui-window-minimize",
            IconName::Minus,
            WindowControlArea::Min,
        ),
        (
            "window-maximize",
            "hui-window-maximize",
            IconName::Square,
            WindowControlArea::Max,
        ),
        (
            "window-close",
            "hui-window-close",
            IconName::X,
            WindowControlArea::Close,
        ),
    ];
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .h_full()
        .ml(px(t.spacing.md));
    for (key, text_id, icon, area) in specs {
        let id = ElementId::from(key);
        let (hover, _) = interaction_state(&id, window, cx);
        let hovered = *hover.read(cx);
        let close = area == WindowControlArea::Close;
        let (fill, ink) = match (hovered, close) {
            (true, true) => (Some(c.red), c.on_red),
            (true, false) => (Some(c.hover), c.text),
            (false, _) => (None, c.text_2),
        };
        let mut button = div()
            .id(id)
            .debug_selector(move || key.to_string())
            .declare(Role::Button, ui_text(cx, text_id), None)
            .flex()
            .items_center()
            .justify_center()
            .w(px(46.0))
            .h_full()
            .flex_none()
            .window_control_area(area)
            .on_hover(hover_listener(hover))
            .child(Icon::new(icon).size(IconSize::Chrome).color(ink.to_hsla()));
        if let Some(fill) = fill {
            button = button.bg(fill.to_hsla());
        }
        if chrome == ChromeKind::LinuxClient {
            let on_close = on_close.clone();
            button = button.on_click(move |_, window, cx| match area {
                WindowControlArea::Min => window.minimize_window(),
                WindowControlArea::Max => window.zoom_window(),
                _ => match &on_close {
                    Some(close) => close(window, cx),
                    None => window.remove_window(),
                },
            });
        }
        row = row.child(button);
    }
    row.into_any_element()
}
