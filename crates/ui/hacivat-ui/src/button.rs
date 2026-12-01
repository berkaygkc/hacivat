//! Buttons (DESIGN.md Components, Buttons): 24 px tall, 4 px radius, 9 px padding (6 px for an
//! icon button), 6 px icon gap, the `control` type style, a trailing mono key hint.
//!
//! The visible string is a parameter (`label`), so the caller resolves it from Fluent. An icon
//! button draws no text: its `label` is its tooltip and its accessible name.

use std::rc::Rc;

use hacivat_ui_core::gpui_surface::{
    AnyElement, App, ClickEvent, ElementId, Entity, FocusHandle, Hsla, InteractiveElement,
    IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use hacivat_ui_core::theme::{Theme, TypeStyle, focus_outline};

use crate::accesskey::AccessKey;
use crate::icon::{Icon, IconName, IconSize};
use crate::popover::{A11yDecl, A11yNode, Declare, Tip, lazy};
use crate::text::{Label, TextSource};

// ## m3a-f2-visual (named exception): the compact size (NOTES "Strip buttons": the Button at
// 20 px height, padding 0/7, 12 px label; the mock's `.strip .btn` gap 5).
// ## m3c-t41-chrome (F2 review M9): named in `metrics`.
pub use crate::metrics::COMPACT_HEIGHT_PX;
use crate::metrics::{COMPACT_GAP_PX, COMPACT_LABEL_PX, COMPACT_PAD_PX};

/// A click handler shared between the widgets that take one.
pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonKind {
    /// Transparent with a `seam_strong` outline; hover fills.
    #[default]
    Default,
    /// Blue fill, one per toolbar.
    Primary,
    /// No outline, `text_2` ink.
    Ghost,
    /// Red outline and ink; fills red on hover or keyboard focus.
    Danger,
    /// An icon alone, 6 px padding.
    Icon,
    // ## m4b-explorer-2 (PO ruling R-EX-12)
    /// A toolbar's icon button (the explorer's): a 28 × 28 px hit area, a 16 px glyph in full
    /// `text` ink (or its [`Button::tint`]) while enabled; disabled, the glyph at
    /// [`TOOL_DISABLED_ALPHA`] of `text` with no tint and no hover. Hover fills `hover`, a
    /// press fills `seam`; no outline.
    Tool,
}

// ## m4b-explorer-2 (R-EX-12)
/// A [`ButtonKind::Tool`] button's side.
pub const TOOL_BUTTON_PX: f32 = 28.0;
/// The opacity of a disabled [`ButtonKind::Tool`] button's `text` glyph.
pub const TOOL_DISABLED_ALPHA: f32 = 0.38;

pub struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    icon: Option<IconName>,
    key_hint: Option<SharedString>,
    disabled: bool,
    on_click: Option<ClickHandler>,
    focus: Option<FocusHandle>,
    access_key: Option<AccessKey>,
    fixed_width: Option<f32>,
    inert: bool,
    // ## m2a-t17-dialog
    on_raised: bool,
    // ## m2b-t24-shots
    expanded: Option<bool>,
    // ## m3a-f2-visual (named exception): the cursor strip's compact size.
    compact: bool,
    // ## m3b-t21-confirm (named exception): a minimum outer width (the gate dialog's Cancel).
    min_width: Option<f32>,
    // ## m3c-t41 (named exception): any kind drawn as its icon alone (N1: Run and Stop in a
    // narrow pane); the label is its tooltip and accessible name.
    glyph_only: bool,
    // ## m4-t33d (R-T33-1): `None` = the default (its own handle is a stop; a passed handle
    // keeps its flag).
    tab_stop: Option<bool>,
    // ## m4b-demofix-10 fix round 1 (M3): an accessible name with more context than the label.
    a11y_name: Option<SharedString>,
    // ## m4b-demofix-13 (PO demo F32): the way out the sentence beside it names.
    accent_hint: bool,
    // ## xtb-t2-toolbar: the tooltip a disabled button keeps (why it is disabled).
    disabled_tip: Option<SharedString>,
    // ## m4b-explorer-2 (R-EX-12): a tool button's semantic glyph ink while enabled.
    tint: Option<Hsla>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: SharedString) -> Self {
        Self {
            id: id.into(),
            label,
            kind: ButtonKind::Default,
            icon: None,
            key_hint: None,
            disabled: false,
            on_click: None,
            focus: None,
            access_key: None,
            fixed_width: None,
            inert: false,
            on_raised: false,
            expanded: None,
            compact: false,
            min_width: None,
            glyph_only: false,
            tab_stop: None,
            a11y_name: None,
            accent_hint: false,
            disabled_tip: None,
            tint: None,
        }
    }

    pub fn kind(mut self, kind: ButtonKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// A shortcut label after the text (`⌘↵`), generated from the keymap.
    pub fn key_hint(mut self, hint: SharedString) -> Self {
        self.key_hint = Some(hint);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Ignores the pointer and the keyboard and is announced as disabled, but keeps its look:
    /// a control a modal layer has made unavailable without dimming it (the title bar, M2a).
    pub fn inert(mut self, inert: bool) -> Self {
        self.inert = inert;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// Like [`Button::on_click`] for a handler that is already shared.
    pub fn on_click_rc(mut self, handler: ClickHandler) -> Self {
        self.on_click = Some(handler);
        self
    }

    /// Uses `handle` as this button's focus handle (a dialog focuses its buttons itself). The
    /// handle's own Tab-stop flag decides whether the button is a Tab stop, unless
    /// [`Button::tab_stop`] sets it.
    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus = Some(handle);
        self
    }

    // ## m4-t33d (R-T33-1)
    /// Whether the button is a Tab stop. A button is one by default (HTML parity), on the
    /// handle it keeps itself; `false` takes it out of the Tab order where a surface's NOTES
    /// say so (the record inspector's ▲ ▼). On a handle passed with [`Button::focus_handle`]
    /// this sets that handle's flag; without this call a passed handle keeps its own. A
    /// disabled or inert button is never a stop.
    ///
    /// ## m4-t33d-fr1 (T33d review m2): GPUI keeps the flag on the handle, not on the button:
    /// on a passed handle this mutates that handle, for every clone of it and after the button
    /// is gone (the handle is a stop or not wherever else it is tracked). An owner that passes
    /// its own handle makes it a stop or not where it creates it (`cx.focus_handle().tab_stop(..)`)
    /// and leaves this call to buttons on their own handle, or to a flag that is the owner's to
    /// set each frame (a toast's buttons).
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = Some(tab_stop);
        self
    }

    /// Fixes the outer width (the title bar's 24 px overflow button).
    pub fn fixed_width(mut self, width: f32) -> Self {
        self.fixed_width = Some(width);
        self
    }

    // ## m3b-t21-confirm (named exception)
    /// At least `width` px wide, the label centred (NOTES M3b surface 1: Cancel, 72 px); a
    /// longer label grows the button, never truncates.
    pub fn min_width(mut self, width: f32) -> Self {
        self.min_width = Some(width);
        self
    }

    /// Shows the access key in the label (Windows and Linux dialogs).
    pub fn access_key(mut self, key: AccessKey) -> Self {
        self.access_key = Some(key);
        self
    }

    // ## m2a-t17-dialog
    /// The button sits on a raised surface (a dialog): its key hint is `text-2`, never text-3
    /// (DESIGN.md Raised Ink Rule; the mock's `.dlg` maps text-3 to text-2).
    pub fn on_raised(mut self, on_raised: bool) -> Self {
        self.on_raised = on_raised;
        self
    }

    // ## m2b-t24-shots
    /// The button opens a popup (a menu, a popover): it declares whether that popup is open
    /// (`aria-expanded`).
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    // ## m3a-f2-visual (named exception)
    /// The compact size of the cursor strip (NOTES "Strip buttons"): 20 px tall, 7 px padding,
    /// 5 px icon gap, a 12 px label.
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    // ## m3c-t41 (named exception)
    /// Draws the button's icon alone, in its kind's look (a primary keeps its blue fill), with
    /// 6 px padding; its label is the tooltip and the accessible name (design/m3b-safe N1).
    pub fn icon_only(mut self, on: bool) -> Self {
        self.glyph_only = on;
        self
    }

    // ## m4b-demofix-10 fix round 1 (M3)
    /// Announces `name` in place of the visible label: a short label whose context the screen
    /// shows around it ("Roll back" beside a line that says the transaction failed) is named in
    /// full ("Roll back the failed transaction").
    pub fn a11y_name(mut self, name: SharedString) -> Self {
        self.a11y_name = Some(name);
        self
    }

    // ## m4b-demofix-13 (PO demo F32)
    /// Marks a Default button as the way out a sentence beside it names ("…pick with
    /// Choose…"): the accent treatment of a pressed toggle (DESIGN.md: blue-tint-strong, a 1 px
    /// blue outline, text ink), so it reads as "use this" in both themes. A fill behind a plain
    /// button (the F25 tint) was too faint to see. Other kinds, and a disabled button, keep
    /// their look.
    pub fn accent_hint(mut self, on: bool) -> Self {
        self.accent_hint = on;
        self
    }

    // ## xtb-t2-toolbar
    /// While disabled, the button keeps a hover tooltip `tip` (why it cannot run) and describes
    /// itself with it to assistive technology; it is still no Tab stop.
    pub fn disabled_tip(mut self, tip: SharedString) -> Self {
        self.disabled_tip = Some(tip);
        self
    }

    // ## m4b-explorer-2 (R-EX-12)
    /// A [`ButtonKind::Tool`] button's glyph ink while enabled (a theme token with meaning:
    /// `blue` for New, `green` for Connect, `red` for Disconnect); disabled, it is dropped.
    pub fn tint(mut self, ink: Hsla) -> Self {
        self.tint = Some(ink);
        self
    }
}

/// The ink, fill and outline of a button in one state.
#[derive(Clone, Copy)]
struct Look {
    ink: Hsla,
    fill: Option<Hsla>,
    outline: Hsla,
}

fn look(kind: ButtonKind, disabled: bool, hot: bool, theme: &Theme) -> Look {
    let c = &theme.tokens.colors;
    let clear = TRANSPARENT;
    if disabled && kind == ButtonKind::Tool {
        // ## m4b-explorer-2 (R-EX-12): the glyph clearly faded, never a fill or an outline.
        return Look {
            ink: c.text.to_hsla().opacity(TOOL_DISABLED_ALPHA),
            fill: None,
            outline: clear,
        };
    }
    if disabled {
        // ## m3c-t41 (M3c-38): the `text-disabled` ink (never remapped on a raised surface);
        // the seam-strong outline stays except on ghost, which has none.
        return Look {
            ink: c.text_disabled.to_hsla(),
            fill: None,
            outline: match kind {
                ButtonKind::Ghost | ButtonKind::Icon => clear,
                _ => c.seam_strong.to_hsla(),
            },
        };
    }
    match (kind, hot) {
        (ButtonKind::Default, false) => Look {
            ink: c.text.to_hsla(),
            fill: None,
            outline: c.seam_strong.to_hsla(),
        },
        (ButtonKind::Default, true) => Look {
            ink: c.text.to_hsla(),
            fill: Some(c.hover.to_hsla()),
            outline: c.seam_strong.to_hsla(),
        },
        (ButtonKind::Primary, false) => Look {
            ink: c.on_accent.to_hsla(),
            fill: Some(c.blue.to_hsla()),
            outline: c.blue.to_hsla(),
        },
        (ButtonKind::Primary, true) => Look {
            ink: c.on_accent.to_hsla(),
            fill: Some(c.blue_hover.to_hsla()),
            outline: c.blue_hover.to_hsla(),
        },
        (ButtonKind::Ghost | ButtonKind::Icon, false) => Look {
            ink: c.text_2.to_hsla(),
            fill: None,
            outline: clear,
        },
        (ButtonKind::Ghost | ButtonKind::Icon, true) => Look {
            ink: c.text.to_hsla(),
            fill: Some(c.hover.to_hsla()),
            outline: clear,
        },
        // ## m4b-explorer-2 (R-EX-12): full `text` ink at rest (a tint replaces it).
        (ButtonKind::Tool, hot) => Look {
            ink: c.text.to_hsla(),
            fill: hot.then(|| c.hover.to_hsla()),
            outline: clear,
        },
        (ButtonKind::Danger, false) => Look {
            ink: c.red.to_hsla(),
            fill: None,
            outline: c.red_line.to_hsla(),
        },
        (ButtonKind::Danger, true) => Look {
            ink: c.on_red.to_hsla(),
            fill: Some(c.red.to_hsla()),
            outline: c.red.to_hsla(),
        },
    }
}

// ## m4b-demofix-13 (F32)
/// A Default button marked as the way out ([`Button::accent_hint`]): blue-tint-strong and a
/// 1 px blue outline with text ink; hover deepens the outline (`blue-hover`).
fn hinted_look(hot: bool, theme: &Theme) -> Look {
    let c = &theme.tokens.colors;
    Look {
        ink: c.text.to_hsla(),
        fill: Some(c.blue_tint_strong.to_hsla()),
        outline: if hot { c.blue_hover } else { c.blue }.to_hsla(),
    }
}

/// `text` as a label with its access key shown: underlined in the label, or as a `(K)` suffix.
/// `id`, when given, is every text piece's ID (`#id` in the rendered-text records).
// ## m2b-t24-shots (follow-up): the `id` parameter.
pub(crate) fn key_label(
    text: &SharedString,
    key: Option<AccessKey>,
    style: TypeStyle,
    color: Hsla,
    id: Option<&ElementId>,
) -> AnyElement {
    key_label_from(text, TextSource::Fluent, key, style, color, id)
}

// ## m2b-t24-shots
/// [`key_label`] for a text from `source` (data, such as a host alias in a menu).
pub(crate) fn key_label_from(
    text: &SharedString,
    source: TextSource,
    key: Option<AccessKey>,
    style: TypeStyle,
    color: Hsla,
    id: Option<&ElementId>,
) -> AnyElement {
    let plain = |s: SharedString| {
        let label = Label::new(s, source, style, color);
        match id {
            Some(id) => label.id(id.clone()),
            None => label,
        }
    };
    match key {
        Some(AccessKey::InLabel(at)) if at < text.len() && text.is_char_boundary(at) => {
            let key_len = text[at..].chars().next().map_or(0, char::len_utf8);
            let (before, rest) = text.split_at(at);
            let (letter, after) = rest.split_at(key_len);
            div()
                .flex()
                .flex_row()
                .flex_none()
                .child(plain(before.to_string().into()))
                .child(div().underline().child(plain(letter.to_string().into())))
                .child(plain(after.to_string().into()))
                .into_any_element()
        }
        Some(AccessKey::Suffix(c)) => div()
            .flex()
            .flex_row()
            .flex_none()
            .gap(px(4.0))
            .child(plain(text.clone()))
            .child(Label::new(
                format!("({c})"),
                TextSource::Shortcut,
                style,
                color,
            ))
            .into_any_element(),
        _ => plain(text.clone()).into_any_element(),
    }
}

/// Fully transparent (an outline that keeps its space but shows nothing).
pub(crate) const TRANSPARENT: Hsla = Hsla {
    h: 0.0,
    s: 0.0,
    l: 0.0,
    a: 0.0,
};

/// Whether `handle` shows its focus ring: focused by keyboard navigation, not by a click.
pub(crate) fn focus_visible(handle: &FocusHandle, window: &Window) -> bool {
    handle.is_focused(window) && window.last_input_was_keyboard()
}

/// The hover flag and focus handle a widget keeps across frames, keyed by its element id.
pub(crate) fn interaction_state(
    id: &ElementId,
    window: &mut Window,
    cx: &mut App,
) -> (Entity<bool>, FocusHandle) {
    let hover = window.use_keyed_state(ElementId::from((id.clone(), "hover")), cx, |_, _| false);
    let focus = window.use_keyed_state(ElementId::from((id.clone(), "focus")), cx, |_, cx| {
        cx.focus_handle()
    });
    let handle = focus.read(cx).clone();
    (hover, handle)
}

/// An `on_hover` listener that records the pointer state in `hover` and repaints on change.
pub(crate) fn hover_listener(
    hover: Entity<bool>,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |hovered, _, cx| {
        hover.update(cx, |state, cx| {
            if *state != *hovered {
                *state = *hovered;
                cx.notify();
            }
        });
    }
}

impl IntoElement for Button {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        lazy(move |window, cx| self.build(window, cx)).into_any_element()
    }
}

impl Button {
    fn build(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let Button {
            id,
            label,
            kind,
            icon,
            key_hint,
            disabled,
            on_click,
            focus,
            access_key,
            fixed_width,
            inert,
            on_raised,
            expanded,
            compact,
            min_width,
            glyph_only,
            tab_stop,
            a11y_name,
            accent_hint,
            disabled_tip,
            tint,
        } = self;
        // m4b-demofix-10 fix round 1 (M3)
        let name = a11y_name.unwrap_or_else(|| label.clone());

        // Hover and focus state live with the element across frames.
        let (hover, keyed_focus) = interaction_state(&id, window, cx);
        // ## m4-t33d (R-T33-1): the button's own handle is a Tab stop unless it opts out; a
        // handle its owner passes carries its own flag (a dialog that orders or traps Tab).
        // GPUI reads the flag from the tracked handle, never from the element.
        let handle = match (focus, tab_stop) {
            (Some(passed), None) => passed,
            (Some(passed), Some(stop)) => passed.tab_stop(stop),
            (None, stop) => keyed_focus.tab_stop(stop.unwrap_or(true)),
        };
        let focused = !disabled && focus_visible(&handle, window);
        let hot =
            !disabled && !inert && (*hover.read(cx) || (kind == ButtonKind::Danger && focused));
        let mut look = look(kind, disabled, hot, &theme);
        // ## m4b-demofix-13 (F32)
        if accent_hint && kind == ButtonKind::Default && !disabled {
            look = hinted_look(hot, &theme);
        }
        // ## m4b-explorer-2 (R-EX-12): a tool button's meaning colour, only while enabled.
        let tool = kind == ButtonKind::Tool;
        if let Some(ink) = tint.filter(|_| tool && !disabled) {
            look.ink = ink;
        }

        let mut style = t.type_ramp.control;
        // ## m3a-f2-visual: the compact size (the strip).
        let (height, pad, gap) = if tool {
            (TOOL_BUTTON_PX, 0.0, 0.0)
        } else if compact {
            style.size_px = COMPACT_LABEL_PX;
            (COMPACT_HEIGHT_PX, COMPACT_PAD_PX, COMPACT_GAP_PX)
        } else {
            (t.spacing.control_height, 9.0, t.spacing.sm)
        };
        if kind == ButtonKind::Primary {
            style.weight = 600;
        }
        // ## m3c-t41: or any kind drawn as its icon alone.
        let icon_only = kind == ButtonKind::Icon || tool || glyph_only;
        let selector = format!("button-{id}");
        let node_id = ElementId::from((id.clone(), "node"));
        // ## m2b-t24-shots (follow-up): the label's ID (`button-label-<id>`), so a test or a
        // shot can name one button's text.
        let label_id = ElementId::Name(format!("button-label-{id}").into());

        let mut body = div()
            .id(id)
            .debug_selector(move || selector)
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .gap(px(gap))
            .h(px(height))
            .px(px(if fixed_width.is_some() {
                0.0
            } else if icon_only {
                6.0
            } else {
                pad
            }))
            .rounded(px(t.radii.sm))
            .border_1()
            .border_color(look.outline);
        if let Some(width) = fixed_width.or(tool.then_some(TOOL_BUTTON_PX)) {
            body = body.w(px(width)).px(px(0.0)).justify_center();
        }
        // ## m3b-t21-confirm (named exception)
        if let Some(width) = min_width {
            body = body.min_w(px(width)).justify_center();
        }
        if let Some(fill) = look.fill {
            body = body.bg(fill);
        }
        if let Some(name) = icon {
            // ## m4b-explorer-2 (R-EX-12): a tool button's glyph is 16 px.
            let size = if tool {
                IconSize::Large
            } else {
                IconSize::Chrome
            };
            body = body.child(Icon::new(name).size(size).color(look.ink));
        }
        if !icon_only {
            body = body.child(key_label(
                &label,
                access_key,
                style,
                look.ink,
                Some(&label_id),
            ));
        }
        // ## m3c-t41: an icon-only button's keys are in its label (its tooltip).
        if let Some(hint) = key_hint.filter(|_| !icon_only) {
            // A primary's hint takes its own ink (on-accent) on every surface: text-3 on its
            // blue fill is unreadable (m2a-t21-shots). On a raised surface the others use
            // text-2 (never text-3).
            let dim = match (on_raised, kind) {
                // ## m3c-t41 (M3c-38): a disabled button's keys take its disabled ink.
                _ if disabled => look.ink,
                (_, ButtonKind::Primary) => look.ink,
                (true, _) => t.colors.text_2.to_hsla(),
                (false, _) => t.colors.text_3.to_hsla(),
            };
            body = body.child(Label::new(
                hint,
                TextSource::Shortcut,
                t.type_ramp.mono_kbd,
                dim,
            ));
        }

        if disabled || inert {
            // ## xtb-t2-toolbar: a disabled button with a reason keeps a hover tooltip that
            // says why (the explorer toolbar), and describes itself with it.
            if let Some(tip) = disabled_tip.filter(|_| disabled) {
                let shown = tip.clone();
                let body = body.tooltip(move |_, cx| Tip::view(shown.clone(), cx));
                return A11yNode::new(node_id, Role::Button, name, false, body)
                    .disabled(true)
                    .description(tip)
                    .into_any_element();
            }
            return A11yNode::new(node_id, Role::Button, name, false, body)
                .disabled(true)
                .into_any_element();
        }
        // ## m2b-t24-shots: a popup trigger says whether its popup is open.
        let mut decl = A11yDecl::new(Role::Button, name);
        decl.expanded = expanded;
        // ## m2b-t24-shots (fix round 1, I2): a following scroll container keeps it in view.
        let body = body
            .relative()
            .child(crate::follow::focus_probe(handle.clone()));
        let mut body = focus_outline(body.track_focus(&handle), &theme, focused)
            .declare_full(decl)
            .cursor_pointer()
            .on_hover(hover_listener(hover));
        if let Some(handler) = on_click {
            body = body.on_click(move |event, window, cx| handler(event, window, cx));
        }
        // ## m4b-explorer-2 (R-EX-12): a press fills `seam`, one step past the hover fill.
        if tool {
            let pressed = t.colors.seam.to_hsla();
            body = body.active(move |s| s.bg(pressed));
        }
        if icon_only {
            let tip = label;
            body = body.tooltip(move |_, cx| Tip::view(tip.clone(), cx));
        }
        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hacivat_ui_core::theme::{DARK, ThemeMode};

    fn theme() -> Theme {
        Theme::new(ThemeMode::Dark)
    }

    // ## m4b-explorer-2 (R-EX-12)
    /// A tool button: full `text` ink and no outline at rest, the hover fill when hot; disabled,
    /// the `text` glyph at 38 % with no fill and no hover response, in both themes.
    #[test]
    fn a_tool_button_is_full_ink_and_clearly_faded_when_disabled() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::new(mode);
            let c = &theme.tokens.colors;
            let rest = look(ButtonKind::Tool, false, false, &theme);
            assert_eq!((rest.ink, rest.fill), (c.text.to_hsla(), None));
            assert_eq!(rest.outline.a, 0.0);
            let hot = look(ButtonKind::Tool, false, true, &theme);
            assert_eq!(hot.fill, Some(c.hover.to_hsla()));
            for hot in [false, true] {
                let off = look(ButtonKind::Tool, true, hot, &theme);
                assert_eq!(off.fill, None);
                assert_eq!(off.ink.a, TOOL_DISABLED_ALPHA);
                assert_eq!(off.ink.alpha(1.0), c.text.to_hsla(), "the text ink, faded");
            }
            assert!((0.35..=0.40).contains(&TOOL_DISABLED_ALPHA));
        }
    }

    #[test]
    fn default_button_is_outlined_and_fills_on_hover() {
        let rest = look(ButtonKind::Default, false, false, &theme());
        assert_eq!(rest.fill, None);
        assert_eq!(rest.outline, DARK.colors.seam_strong.to_hsla());
        let hot = look(ButtonKind::Default, false, true, &theme());
        assert_eq!(hot.fill, Some(DARK.colors.hover.to_hsla()));
    }

    // ## m4b-demofix-13 (F32)
    #[test]
    fn an_accent_hinted_button_is_blue_tint_strong_with_a_blue_outline() {
        let rest = hinted_look(false, &theme());
        assert_eq!(rest.fill, Some(DARK.colors.blue_tint_strong.to_hsla()));
        assert_eq!(rest.outline, DARK.colors.blue.to_hsla());
        assert_eq!(rest.ink, DARK.colors.text.to_hsla());
        let hot = hinted_look(true, &theme());
        assert_eq!(hot.outline, DARK.colors.blue_hover.to_hsla());
    }

    #[test]
    fn primary_swaps_fill_and_border_to_blue_hover() {
        let hot = look(ButtonKind::Primary, false, true, &theme());
        assert_eq!(hot.fill, Some(DARK.colors.blue_hover.to_hsla()));
        assert_eq!(hot.outline, DARK.colors.blue_hover.to_hsla());
        assert_eq!(hot.ink, DARK.colors.on_accent.to_hsla());
    }

    #[test]
    fn danger_is_red_outline_at_rest_and_red_fill_when_hot() {
        let rest = look(ButtonKind::Danger, false, false, &theme());
        assert_eq!(
            (rest.ink, rest.fill, rest.outline),
            (
                DARK.colors.red.to_hsla(),
                None,
                DARK.colors.red_line.to_hsla()
            )
        );
        let hot = look(ButtonKind::Danger, false, true, &theme());
        assert_eq!(hot.ink, DARK.colors.on_red.to_hsla());
        assert_eq!(hot.fill, Some(DARK.colors.red.to_hsla()));
    }

    #[test]
    fn disabled_buttons_have_disabled_ink_no_fill_and_no_hover_response() {
        for kind in [
            ButtonKind::Default,
            ButtonKind::Primary,
            ButtonKind::Danger,
            ButtonKind::Ghost,
            ButtonKind::Icon,
        ] {
            let rest = look(kind, true, false, &theme());
            assert_eq!(rest.ink, DARK.colors.text_disabled.to_hsla(), "{kind:?}");
            assert_eq!(rest.fill, None, "{kind:?}");
        }
        assert_eq!(
            look(ButtonKind::Danger, true, false, &theme()).outline,
            DARK.colors.seam_strong.to_hsla(),
            "a disabled danger button keeps a plain outline"
        );
        assert_eq!(
            look(ButtonKind::Ghost, true, false, &theme()).outline.a,
            0.0,
            "a disabled ghost button has no outline"
        );
    }
}
