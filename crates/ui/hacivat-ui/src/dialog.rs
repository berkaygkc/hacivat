//! Modal dialogs: a title, a body and buttons on a popover surface. The host (Task 13's
//! `Layers`) places the view and dims what is behind it.
//!
//! The dialog traps focus: Tab and Shift-Tab cycle its buttons, the `primary` button has the
//! initial focus, Escape cancels, Enter presses the focused button, and on Windows and Linux
//! Alt plus a button's access key presses it. Every string is a [`TextFn`] re-read on each
//! render, so an open dialog follows a language switch (F16).
//!
//! Keys are handled in the bubble phase, after the focused widget: a widget inside the dialog
//! (an open `Select` menu) that handles Escape or Enter stops them, and the dialog stays open.
//! Enter presses a button only on key down; the dialog prevents the default on Enter's key up so
//! GPUI's keyboard click on the focused `Button` never presses it a second time.

use hacivat_ui_core::gpui_surface::{
    AnyElement, AnyView, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Render,
    Role, StatefulInteractiveElement, Styled, TextRun, Window, div, px,
};
use hacivat_ui_core::theme::{Theme, popover_surface};

use crate::accesskey::{AccessKey, AccessKeyAssigner, AccessKeyLocale, typed_matches};
use crate::button::{Button, ButtonKind};
use crate::icon::{Icon, IconName, IconSize};
use crate::l10n::ui_text;
use crate::popover::A11yNode;
use crate::popover::Declare;
use crate::text::{KeyFn, Label, TextFn, TextSource};

/// Width of the dialog card.
pub const DIALOG_WIDTH_PX: f32 = 420.0;

pub struct DialogButton {
    pub label: TextFn,
    pub kind: ButtonKind,
    /// The catalog's access key for this button (Windows and Linux).
    pub accesskey: Option<KeyFn>,
    /// The English message's access key: the fallback when the label has no usable letter.
    pub english_accesskey: Option<char>,
}

pub struct DialogSpec {
    pub title: TextFn,
    pub body: TextFn,
    pub buttons: Vec<DialogButton>,
    /// The button Escape stands for.
    pub cancel: usize,
    /// The button with the initial focus.
    pub primary: usize,
    pub size: DialogSize,
}

/// A dialog card's width class (NOTES "NEW primitives": dialog sizes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DialogSize {
    /// 420 px: confirmations and short notices.
    Standard,
    /// 480 px: the error and production-tag dialogs.
    Wide,
    /// 640 px: the connection form.
    Form,
}

impl DialogSize {
    pub fn width_px(self) -> f32 {
        match self {
            DialogSize::Standard => DIALOG_WIDTH_PX,
            DialogSize::Wide => 480.0,
            DialogSize::Form => 640.0,
        }
    }
}

// ## m3a-t35-shots (fix round 1, M5)
/// The card's border width (`popover_surface`'s `border_1`): part of the card's width, not of
/// its content's.
const CARD_BORDER_PX: f32 = 1.0;

/// The card of a dialog of `size` (NOTES "NEW primitives": dialog sizes): the popover surface
/// (raised, 1 px `seam-strong`, radius 6, popover shadow), 16 px padding and a 12 px gap between
/// its parts, stacked in a column no taller than its host.
pub fn dialog_frame(theme: &Theme, size: DialogSize) -> Div {
    let t = theme.tokens;
    // ## m2b-t24-shots (fix round 1, I1): text that runs past the card is recorded as such.
    crate::text::card_scope(popover_surface(theme))
        .w(px(size.width_px()))
        .max_h_full()
        .p(px(t.spacing.s_3xl))
        .flex()
        .flex_col()
        .gap(px(t.spacing.xl))
}

/// The form dialog (640 px): a header (padding 12/16, `seam` below), a scrolling body (padding
/// 12/16/14), an optional strip (the connection test, which draws its own seam and fill) and a
/// footer (padding 12/16, `seam` above). The body scrolls; the header, strip and footer stay
/// put. Debug selectors: `form-dialog`, `form-dialog-header`, `-body` and `-footer`.
pub fn form_dialog(
    theme: &Theme,
    header: AnyElement,
    body: AnyElement,
    strip: Option<AnyElement>,
    footer: AnyElement,
) -> Div {
    form_dialog_with(theme, header, body, strip, footer, None)
}

// ## m2b-t24-shots (fix round 1, I2)
/// [`form_dialog`] whose body follows the focus (`follow`, kept by the caller across frames):
/// a control the focus moves to below or above the body's fold scrolls into view.
pub fn form_dialog_following(
    theme: &Theme,
    header: AnyElement,
    body: AnyElement,
    strip: Option<AnyElement>,
    footer: AnyElement,
    follow: &crate::follow::FollowFocus,
) -> Div {
    form_dialog_with(theme, header, body, strip, footer, Some(follow))
}

fn form_dialog_with(
    theme: &Theme,
    header: AnyElement,
    body: AnyElement,
    strip: Option<AnyElement>,
    footer: AnyElement,
    follow: Option<&crate::follow::FollowFocus>,
) -> Div {
    let t = theme.tokens;
    let seam = t.colors.seam.to_hsla();
    let edge = |name: &'static str| {
        div()
            .debug_selector(move || name.to_string())
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(t.spacing.md))
            .py(px(t.spacing.xl))
            .px(px(t.spacing.s_3xl))
            .border_color(seam)
    };
    // ## m2b-t24-shots (fix round 1, I2): a real scroll handle and the focus-following scope.
    let mut scroll_body = div();
    if let Some(follow) = follow {
        let end = follow.clone();
        scroll_body = scroll_body
            .child(follow.scope_start())
            .on_children_prepainted(move |_, window, cx| end.scope_end(window, cx));
    }
    let mut scroll_body = scroll_body
        .id("form-dialog-body")
        .debug_selector(|| "form-dialog-body".to_string())
        .flex()
        .flex_col()
        .flex_shrink(1.0)
        // ## m4b-demofix-7 fix round 2 (M2): a following body never gives way below a few rows
        // (or its whole content, when that is less: its height as last laid out), so the strip
        // (which scrolls too) takes its share when the card meets the window's bottom.
        .min_h(px(follow.map_or(0.0, |f| {
            let handle = f.scroll_handle();
            let content = f32::from(handle.bounds().size.height + handle.max_offset().y);
            content.min(FORM_BODY_MIN_PX)
        })))
        .overflow_y_scroll();
    if let Some(follow) = follow {
        scroll_body = scroll_body.track_scroll(follow.scroll_handle());
        // ## m4b-demofix-13 (F32 follow-up, R-DF-8): while the body anchors the focused field
        // (content inserted above it), it keeps its height and scrolls instead.
        if let Some(held) = follow.held_height() {
            scroll_body = scroll_body.max_h(held);
        }
    }
    let scroll_body = scroll_body
        .pt(px(t.spacing.xl))
        .px(px(t.spacing.s_3xl))
        .pb(px(t.spacing.s_2xl))
        // ## m2a-t21-shots: the frame checks treat this clip as a scroll viewport.
        .child(crate::text::scroll_viewport())
        .child(body);
    dialog_frame(theme, DialogSize::Form)
        .debug_selector(|| "form-dialog".to_string())
        .p(px(0.0))
        .gap(px(0.0))
        .child(edge("form-dialog-header").border_b_1().child(header))
        .child(scroll_body)
        // ## m4b-demofix-7 fix round 1 (I2): the strip (a test's steps, a failure and its
        // technical details) scrolls too, so it never pushes the footer (Save, Cancel, Test)
        // past the window's bottom. Fix round 2 (M2): it gives way with the body, which keeps
        // its floor (`FORM_BODY_MIN_PX`); a near-zero weight here left the strip unshrunk once
        // the body reached that floor (the layout does not hand the rest to a tiny weight).
        .children(strip.map(|s| dialog_scroll_with("form-dialog-strip", 1.0, s)))
        .child(edge("form-dialog-footer").border_t_1().child(footer))
}

// ## m4b-demofix-7 (F23, R-DF-8)
/// The part of a dialog card that changes length while the dialog is open (`content`): it
/// scrolls when the card meets the bottom of its area (a modal's top stays where it settled,
/// so the card stops growing there; `settle::modal_host`), and takes no room of its own
/// otherwise. Its edges keep room for the focus rings inside it (`ring_room`); the frame checks
/// treat it as a scroll viewport. Element ID and debug selector `id`.
///
/// Fix round 1 (I2): it follows the focus (a control Tab reaches below its fold scrolls into
/// view) and shows a section disclosed inside it (`follow::reveal_probe`), by the least
/// scroll. Its [`crate::follow::FollowFocus`] lives with the element (keyed by `id`).
pub fn dialog_scroll(id: &'static str, content: impl IntoElement) -> AnyElement {
    dialog_scroll_with(id, 1.0, content)
}

/// [`dialog_scroll`] that gives way at `shrink` relative to the card's other scrolling parts
/// (the form dialog's strip gives way after its body).
pub fn dialog_scroll_with(id: &'static str, shrink: f32, content: impl IntoElement) -> AnyElement {
    let content = content.into_any_element();
    crate::popover::lazy(move |window, cx| {
        let follow = window
            .use_keyed_state(
                hacivat_ui_core::gpui_surface::ElementId::from(id),
                cx,
                |_, _| crate::follow::FollowFocus::new(),
            )
            .read(cx)
            .clone();
        let end = follow.clone();
        hacivat_ui_core::theme::ring_room(
            div()
                .child(follow.scope_start())
                .on_children_prepainted(move |_, window, cx| end.scope_end(window, cx))
                .id(id)
                .debug_selector(move || id.to_string())
                .flex()
                .flex_col()
                .flex_shrink(shrink)
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(follow.scroll_handle()),
        )
        .child(crate::text::scroll_viewport())
        .child(content)
        .into_any_element()
    })
    .into_any_element()
}

// ## m4b-demofix-7 fix round 2 (M2)
/// The least a following form dialog's body is drawn at (a few form rows, or its whole content
/// when that is less), however tall its strip.
pub const FORM_BODY_MIN_PX: f32 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogEvent {
    /// A button was pressed (clicked, or chosen with Enter or its access key).
    Pressed(usize),
    /// Escape, or the close button.
    Cancelled,
}

pub struct Dialog {
    spec: DialogSpec,
    buttons: Vec<FocusHandle>,
    root: FocusHandle,
    access_keys: bool,
    content: Option<AnyView>,
    // ## m3a-t33-exec-ui (named exception): an alertdialog (the open-transaction prompt).
    role: Role,
    // ## m4-t33b-carries (named exception): the content's own tab stops (a checkbox).
    content_focus: Vec<FocusHandle>,
    // ## m4-t33b-carries (named exception): a line under the title (a size, a connection).
    subtitle: Option<TextFn>,
    // ## m4b-t21-shots fix round 1 (named item; m4, controller ruling (e))
    /// The first button, a Danger one, stands alone at the footer's far left, the
    /// `danger_isolation` gap (28 px) before the rest ([`Dialog::isolate_danger`]).
    isolate_danger: bool,
}

impl EventEmitter<DialogEvent> for Dialog {}

impl Focusable for Dialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.root.clone()
    }
}

impl Dialog {
    /// Builds the dialog and focuses its `primary` button.
    pub fn new(spec: DialogSpec, window: &mut Window, cx: &mut App) -> Entity<Dialog> {
        cx.new(|cx| {
            debug_assert!(
                !spec.buttons.is_empty(),
                "a dialog needs at least one button"
            );
            debug_assert!(
                spec.primary < spec.buttons.len() && spec.cancel < spec.buttons.len(),
                "dialog primary ({}) and cancel ({}) must index its {} buttons",
                spec.primary,
                spec.cancel,
                spec.buttons.len()
            );
            let buttons: Vec<FocusHandle> =
                spec.buttons.iter().map(|_| cx.focus_handle()).collect();
            // A destructive primary never has the initial focus: a stray Enter must not delete.
            let destructive =
                spec.buttons.get(spec.primary).map(|b| b.kind) == Some(ButtonKind::Danger);
            let initial = if destructive {
                spec.cancel
            } else {
                spec.primary
            };
            if let Some(handle) = buttons.get(initial) {
                window.focus(handle, cx);
            }
            Dialog {
                spec,
                buttons,
                root: cx.focus_handle(),
                access_keys: !cfg!(target_os = "macos"),
                content: None,
                role: Role::Dialog,
                content_focus: Vec::new(),
                subtitle: None,
                // ## m4b-t21-shots fix round 1
                isolate_danger: false,
            }
        })
    }

    /// Whether access keys are shown and accepted (default: Windows and Linux).
    pub fn set_access_keys(&mut self, on: bool) {
        self.access_keys = on;
    }

    // ## m3a-t33-exec-ui (named exception)
    /// The role the dialog declares: `Dialog` (default), or `AlertDialog` for a prompt that
    /// interrupts to ask about something that would be lost.
    pub fn set_role(&mut self, role: Role) {
        self.role = role;
    }

    /// The role the dialog declares.
    pub fn role(&self) -> Role {
        self.role
    }

    /// A view drawn between the body text and the buttons (a control the answer needs).
    pub fn set_content(&mut self, content: AnyView) {
        self.content = Some(content);
    }

    // ## m4-t33b-carries (named exception)
    /// A line under the title (12 px `text-2`; NOTES M4 surface 13: the cache's size). An
    /// empty text draws nothing (a size still being measured).
    pub fn set_subtitle(&mut self, subtitle: TextFn) {
        self.subtitle = Some(subtitle);
    }

    // ## m4b-t21-shots fix round 1 (named item; m4, controller ruling (e); moved out of M4's
    // block in fix round 2, m-c)
    /// Isolates a first Danger button (DESIGN's isolation): alone at the footer's far left,
    /// 28 px and the free space before the other buttons. Without a Danger first button the
    /// footer is unchanged.
    pub fn isolate_danger(&mut self) {
        self.isolate_danger = true;
    }
    // ## m4b-t21-shots

    // ## m4-t33b-carries (named exception)
    /// The tab stops of the content (a checkbox the answer needs), in order: Tab visits them
    /// before the buttons and stays in the card. The initial focus is still the primary
    /// button; Enter on one of them presses the primary (never a destructive one).
    pub fn set_content_focus(&mut self, handles: Vec<FocusHandle>) {
        self.content_focus = handles;
    }

    /// The index of the focused button, if one is.
    pub fn focused_button(&self, window: &Window) -> Option<usize> {
        self.buttons.iter().position(|h| h.is_focused(window))
    }

    fn move_focus(&self, forward: bool, window: &mut Window, cx: &mut App) {
        // ## m4-t33b-carries: the content's tab stops first, then the buttons.
        let order: Vec<&FocusHandle> = self.content_focus.iter().chain(&self.buttons).collect();
        let n = order.len();
        let at = order.iter().position(|h| h.is_focused(window));
        let next = match (at, forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        window.focus(order[next], cx);
    }

    fn access_keys_of_buttons(&self, cx: &App) -> Vec<AccessKey> {
        let labels: Vec<_> = self
            .spec
            .buttons
            .iter()
            .map(|b| {
                (
                    (b.label)(cx),
                    b.accesskey.as_ref().and_then(|k| k(cx)),
                    b.english_accesskey,
                )
            })
            .collect();
        let rows: Vec<(&str, Option<char>, Option<char>)> = labels
            .iter()
            .map(|(l, k, e)| (l.as_ref(), *k, *e))
            .collect();
        AccessKeyAssigner::assign(&rows)
    }

    fn primary_is_destructive(&self) -> bool {
        self.spec.buttons.get(self.spec.primary).map(|b| b.kind) == Some(ButtonKind::Danger)
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        match stroke.key.as_str() {
            "tab" => self.move_focus(!stroke.modifiers.shift, window, cx),
            "escape" => cx.emit(DialogEvent::Cancelled),
            // A held key (auto-repeat) or a modified Enter never presses a button.
            "enter" if event.is_held || has_modifier(stroke) => {}
            "enter" => match self.focused_button(window) {
                Some(i) => cx.emit(DialogEvent::Pressed(i)),
                None if self.primary_is_destructive() => {}
                None => cx.emit(DialogEvent::Pressed(self.spec.primary)),
            },
            key if self.access_keys && stroke.modifiers.alt && key.chars().count() == 1 => {
                let typed = key.chars().next().unwrap_or_default();
                let turkic = AccessKeyLocale::turkic(cx);
                let keys = self.access_keys_of_buttons(cx);
                let hit = keys.iter().enumerate().find(|&(i, k)| {
                    let label = (self.spec.buttons[i].label)(cx);
                    match k {
                        AccessKey::InLabel(at) => label[*at..].chars().next(),
                        AccessKey::Suffix(c) => Some(*c),
                        AccessKey::None => None,
                    }
                    .is_some_and(|c| typed_matches(c, typed, turkic))
                });
                match hit {
                    Some((i, _)) => cx.emit(DialogEvent::Pressed(i)),
                    None => return,
                }
            }
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
    }
}

fn has_modifier(stroke: &hacivat_ui_core::gpui_surface::Keystroke) -> bool {
    let m = &stroke.modifiers;
    m.control || m.platform || m.shift || m.alt
}

impl Render for Dialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let c = &t.colors;
        let title = (self.spec.title)(cx);
        // ## m3a-t35-shots (named exception): a title wider than the card's room wraps (a
        // long locale never clips: the open-transaction prompt names a connection and a
        // count); one that fits is the single-line label it always was.
        let style = t.type_ramp.body_strong;
        let room = self.spec.size.width_px()
            // ## m3a-t35-shots (fix round 1, M5): the card's 1 px border on each side.
            - 2.0 * CARD_BORDER_PX
            - 2.0 * t.spacing.s_3xl
            - t.spacing.xl
            - (IconSize::Chrome.px() + 2.0 * t.spacing.xs);
        let natural = window
            .text_system()
            .shape_line(
                title.clone(),
                px(style.size_px),
                &[TextRun {
                    len: title.len(),
                    font: hacivat_ui_core::fonts::font_for(&style),
                    color: c.text.to_hsla(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
            .width;
        let title_element = if f32::from(natural) <= room {
            Label::new(title.clone(), TextSource::Fluent, style, c.text.to_hsla())
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(crate::text::paragraph(
                    title.clone(),
                    TextSource::Fluent,
                    style,
                    c.text.to_hsla(),
                ))
                .into_any_element()
        };
        let body = (self.spec.body)(cx);
        let body_text = body.clone();
        let keys = if self.access_keys {
            self.access_keys_of_buttons(cx)
        } else {
            vec![AccessKey::None; self.spec.buttons.len()]
        };

        // ## m4b-t21-shots fix round 1 (m4)
        let isolated = self.isolate_danger
            && self.spec.buttons.len() > 1
            && self.spec.buttons.first().map(|b| b.kind) == Some(ButtonKind::Danger);
        let buttons: Vec<_> = self
            .spec
            .buttons
            .iter()
            .enumerate()
            .map(|(i, b)| {
                Button::new(("dialog-button", i), (b.label)(cx))
                    .kind(b.kind)
                    .focus_handle(self.buttons[i].clone())
                    .access_key(keys[i])
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(DialogEvent::Pressed(i))))
            })
            .collect();

        // The close button is for the pointer and assistive technology; keyboard users have
        // Escape, so it is not a tab stop.
        let close = div()
            .id("dialog-close")
            .debug_selector(|| "dialog-close".to_string())
            .declare(Role::Button, ui_text(cx, "hui-dialog-close"), None)
            .flex()
            .items_center()
            .flex_none()
            .p(px(t.spacing.xs))
            .rounded(px(t.radii.sm))
            .cursor_pointer()
            .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Cancelled)))
            .child(
                // Raised Ink Rule: text-2 on the raised dialog surface, never text-3.
                Icon::new(IconName::X)
                    .size(IconSize::Chrome)
                    .color(c.text_2.to_hsla()),
            );

        let card =
            dialog_frame(&theme, self.spec.size)
                .id("dialog")
                .debug_selector(|| "dialog".to_string())
                .track_focus(&self.root)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.on_key(event, window, cx)
                }))
                // Enter acts on key down only (`on_key`, with its held, modifier and destructive
                // guards); the key-up keyboard click of the focused button is suppressed.
                .capture_key_up(|event, window, _| {
                    let stroke = &event.keystroke;
                    if stroke.key == "enter" && !stroke.modifiers.modified() {
                        window.prevent_default();
                    }
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .justify_between()
                        .gap(px(t.spacing.xl))
                        .child(title_element)
                        .child(close),
                )
                // ## m4-t33b-carries: the subtitle, when it says something.
                .children(
                    self.subtitle
                        .as_ref()
                        .map(|f| f(cx))
                        .filter(|s| !s.is_empty())
                        .map(|s| {
                            div().mt(px(-t.spacing.sm)).child(
                                Label::new(
                                    s,
                                    TextSource::Fluent,
                                    t.type_ramp.body_sm,
                                    c.text_2.to_hsla(),
                                )
                                .id("dialog-subtitle"),
                            )
                        }),
                )
                // ## m2a-t21-shots: the body wraps to the card (a long locale never clips).
                .child(div().child(crate::text::paragraph(
                    body,
                    TextSource::Fluent,
                    t.type_ramp.body,
                    c.text_2.to_hsla(),
                )))
                .children(self.content.clone())
                .child(if isolated {
                    // ## m4b-t21-shots fix round 1 (m4): the Danger answer alone at the far
                    // left, the rest at the right, 28 px at least between them (they wrap,
                    // still apart, when they do not fit).
                    let mut buttons = buttons.into_iter();
                    let danger = buttons.next();
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_x(px(t.spacing.danger_isolation))
                        .gap_y(px(t.spacing.md))
                        .children(danger)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .ml_auto()
                                .gap(px(t.spacing.md))
                                .children(buttons),
                        )
                } else {
                    div()
                        .flex()
                        .flex_row()
                        // ## m3a-t35-shots (named exception): buttons that do not fit the card
                        // in one row wrap to the next (right-aligned), never past its edge.
                        .flex_wrap()
                        .justify_end()
                        .gap(px(t.spacing.md))
                        .children(buttons)
                });
        A11yNode::new("dialog-node", self.role, title, true, card).description(body_text)
    }
}
