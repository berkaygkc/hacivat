// ## m5-t01b-seams
//! The hover card (UI-EDIT-18, R-M5-14): what the service says about the text under the pointer
//! or the caret (`editor.show_info`). Generic: a title, rows of label and code spans, a source
//! line, at most three lines of verbatim user or server text and, per the controller's ruling
//! on the approved mocks, **at most one action per part** (two parts per card at most, the
//! card's height capped).
//!
//! Task 1b: types only. Task 8 owns the card (its side chosen once at open, `.occlude()`, the
//! focus step into its action and back); Task 39 wires the real service.
//!
//! ## m5-t08-hover (ADR 0007 `## m5-t08`; design/m5-language NOTES surface 2)
//!
//! - **Opening.** The pointer resting [`REST`] (500 ms, R-M5-14; the card's own timer, never
//!   `Tip`'s) over the text, or `editor.show_info` at the caret, asks the service
//!   (`LanguageService::hover`); `editor.show_problem` opens the card for the caret's diagnostic
//!   without asking. The field's diagnostic at the offset (`diagnostics::hover_part`) is the
//!   card's first part at once; the service's parts join it when they arrive (its diagnostic
//!   part, if it sends one, replaces the editor's). Two parts at most.
//! - **Closing.** Typing; Escape (`editor.escape` in the editor, Escape on the card); the pointer
//!   leaving the word and the card for [`GRACE`] (300 ms, a card the pointer opened); the caret
//!   leaving the range (a card the keyboard opened); the editor's blur (unless the focus went
//!   into the card), the window deactivating, a composition starting.
//! - **Placement (R-DF-8).** Above the line, its left edge at the token start − 12 px, unless
//!   the measured card does not fit under the code area's top; then below, down to the host's
//!   bottom (`EditorView::set_popup_bottom`, the status bar's top). Decided once, in the first
//!   frame after the card opens (that frame measures and draws nothing, then asks for the next
//!   through `frame::request_next_frame`), and again only on a window resize. The edge at the
//!   line is the anchor, so a part arriving late grows the card away from the line; the card's
//!   height is capped at the room on its side and at the code area's height less two rows (its
//!   body scrolls). A scroll moves it with its line; a line scrolled away, or a side with less
//!   than [`MIN_CARD_PX`] of room, closes it.
//! - **Layers and focus.** An editor-owned overlay (`deferred(anchored(..))`), never a workspace
//!   layer: it `occlude()`s and stops presses. The keyboard stays in the editor until a second
//!   `editor.show_info` moves it onto the card's first button (else the card); Tab and
//!   Shift+Tab cycle the card's buttons; Escape, or the card closing, gives it back to the
//!   editor (`focus_home` around the card, and the close path itself).
//! - **Accessibility.** The card is a `Tooltip` named for its first part's title; its rows and
//!   the second part are its description.

use std::cell::RefCell;
use std::ops::Range;
use std::time::Duration;

use hacivat_ui::button::{Button, ButtonKind};
use hacivat_ui::focus_home::{HomeSlot, focus_home};
use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::l10n::UiArg;
use hacivat_ui::popover::{A11yDecl, Declare as _};
use hacivat_ui::text::{Label, TextSource, paragraph};
use hacivat_ui_core::gpui_surface::{
    Anchor, AnyElement, App, AvailableSpace, Context, Div, Entity, FluentBuilder as _, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, Pixels, Point, Role, SharedString, Size, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, anchored, deferred,
    div, point, px, size,
};
use hacivat_ui_core::theme::{Theme, ThemeMode, popover_surface};
use smallvec::SmallVec;

use crate::completion::PopupSide;
use crate::diagnostics::{FixId, Hues, Severity};
use crate::element::FramePrepaint;
use crate::service::{FixOutcome, RequestId};
use crate::view::{EditorEvent, EditorView};

/// The reply to a hover request: called at most once, on the UI thread, from a later
/// foreground task (never from inside a `LanguageService` call). `None`: nothing to show.
pub type HoverReply = Box<dyn FnOnce(Option<HoverContent>, &mut App)>;

/// One row of a hover part: a label and its value (`code`: drawn in the code face).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverRow {
    pub label: SharedString,
    pub value: SharedString,
    pub code: bool,
}

/// What a part's one action does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoverTarget {
    /// Apply this fix (`LanguageService::apply_fix`).
    Fix(FixId),
    /// A service action the host runs (reveal an object in the explorer); opaque to the editor.
    Service(u64),
}

/// A part's one action button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverAction {
    pub label: SharedString,
    pub target: HoverTarget,
}

/// One part of the card: a diagnostic, or what a name is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverPart {
    /// A diagnostic's severity (its glyph and hue); `None` for a symbol part.
    pub severity: Option<Severity>,
    // ## m5-t08-hover (named item)
    /// The diagnostic is stale (an execution error edited since it ran): its glyph is drawn
    /// `text_2`, never in its severity's hue.
    pub stale: bool,
    pub title: SharedString,
    pub rows: Vec<HoverRow>,
    /// Where the facts come from ("from PostgreSQL's own parser"), rendered.
    pub source: Option<SharedString>,
    /// User or server text shown as it came, at most three lines.
    pub verbatim: Option<SharedString>,
    pub action: Option<HoverAction>,
}

/// The hover card's content for `range` (bytes of the asked version).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverContent {
    pub range: Range<usize>,
    /// At most two parts.
    pub parts: SmallVec<[HoverPart; 2]>,
}

// ## m5-t08-hover -------------------------------------------------------------------------------

/// The pointer rests this long before the card is asked for (R-M5-14).
pub const REST: Duration = Duration::from_millis(500);
/// The pointer may leave the word this long on its way to the card (NOTES Q11).
pub const GRACE: Duration = Duration::from_millis(300);
/// The card's width (NOTES surface 2), at most the window's less [`CARD_MARGIN_PX`].
pub const CARD_PX: f32 = 440.0;
const CARD_MARGIN_PX: f32 = 24.0;
/// A side with less room than this closes the card rather than squeeze it.
pub const MIN_CARD_PX: f32 = 48.0;
/// From the token's start to the card's left edge.
const CARD_INSET_PX: f32 = 12.0;
const FOOTER_PX: f32 = 24.0;
/// The definition list's label column.
const LABEL_PX: f32 = 84.0;
/// Verbatim text keeps this many lines.
const VERBATIM_LINES: usize = 3;

/// What the open card shows (`EditorView::hover_card`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverCardView {
    pub content: HoverContent,
    /// `None` until its first frame placed it.
    pub side: Option<PopupSide>,
    /// The keyboard opened it (`editor.show_info`, Show problem) or moved into it.
    pub keyboard: bool,
}

/// Where the card hangs; decided in its first frame and kept (R-DF-8).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Placement {
    side: PopupSide,
    /// The left end of the edge that touches the line.
    anchor: Point<Pixels>,
    width: Pixels,
    max_h: Pixels,
    viewport: Size<Pixels>,
}

/// The open card.
#[derive(Debug, Clone)]
struct Card {
    content: HoverContent,
    keyboard: bool,
    version: u64,
    placement: Option<Placement>,
    // ## m5-t08 fix round 1
    /// The offset it was asked for (the field's diagnostic there is looked up again when a
    /// push changes it).
    offset: usize,
    /// The service's answer, kept to merge with the field's diagnostic again.
    service: Option<HoverContent>,
    /// The focus moved into it (a second `editor.show_info`).
    entered: bool,
    /// It goes at the next frame, giving the focus back to the editor (`close_in`).
    doomed: bool,
}

/// The card's state in `EditorView` (P11).
#[derive(Default)]
pub(crate) struct HoverState {
    ticket: u64,
    /// The service request in flight, its ticket.
    asked: Option<RequestId>,
    /// The pointer's rest timer and the offset it rests at.
    rest: Option<Task<()>>,
    rest_at: Option<usize>,
    /// The pointer left the word and the card: the card closes when this fires.
    grace: Option<Task<()>>,
    card: Option<Card>,
    over_card: bool,
    home: HomeSlot,
    card_focus: RefCell<Option<FocusHandle>>,
    buttons: RefCell<Vec<FocusHandle>>,
    // ## m5-t08 fix round 1 (I1): a focus-out listener per handle of the card (the card, then
    // its buttons in order), made once.
    focus_outs: RefCell<Vec<Subscription>>,
}

impl std::fmt::Debug for HoverState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HoverState")
            .field("ticket", &self.ticket)
            .field("card", &self.card)
            .finish_non_exhaustive()
    }
}

/// What the open card shows.
pub(crate) fn view(v: &EditorView) -> Option<HoverCardView> {
    let c = v.hover.card.as_ref()?;
    Some(HoverCardView {
        content: c.content.clone(),
        side: c.placement.map(|p| p.side),
        keyboard: c.keyboard,
    })
}

/// The focus is on the card or one of its buttons.
pub(crate) fn focus_inside(v: &EditorView, window: &Window) -> bool {
    v.hover
        .card_focus
        .borrow()
        .as_ref()
        .is_some_and(|h| h.is_focused(window))
        || v.hover
            .buttons
            .borrow()
            .iter()
            .any(|h| h.is_focused(window))
}

fn card_focus(v: &EditorView, cx: &mut App) -> FocusHandle {
    v.hover
        .card_focus
        .borrow_mut()
        .get_or_insert_with(|| cx.focus_handle().tab_stop(false))
        .clone()
}

/// The buttons' handles, one per part with an action (made on first use; never Tab stops:
/// the card cycles them itself).
fn button_handles(v: &EditorView, n: usize, cx: &mut App) -> Vec<FocusHandle> {
    let mut b = v.hover.buttons.borrow_mut();
    while b.len() < n {
        b.push(cx.focus_handle().tab_stop(false));
    }
    b[..n].to_vec()
}

/// The parts' actions, in order.
fn actions(content: &HoverContent) -> Vec<(usize, HoverAction)> {
    content
        .parts
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.action.clone().map(|a| (i, a)))
        .collect()
}

/// Closes the card (a request in flight is cancelled). The focus is the caller's: see
/// [`close_in`].
pub(crate) fn close(v: &mut EditorView, cx: &mut Context<EditorView>) {
    if let Some(id) = v.hover.asked.take() {
        v.service.cancel(v.doc, id);
    }
    v.hover.ticket += 1;
    v.hover.grace = None;
    v.hover.over_card = false;
    if v.hover.card.take().is_some() {
        cx.notify();
    }
}

/// Closes the card, giving the focus back to the editor when it was in the card.
pub(crate) fn close_in(v: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    let inside = focus_inside(v, window);
    close(v, cx);
    if inside {
        window.focus(&v.focus, cx);
    }
}

/// Closes the card after this update (from a frame's prepaint), giving the focus back to the
/// editor when it was in the card (fix round 1, I1: never left on a handle no frame draws).
fn close_later(window: &Window, cx: &mut Context<EditorView>) {
    cx.defer_in(window, close_in);
}

// ## m5-t08 fix round 1 (I1)
/// The focus left one of the card's handles: when it went neither into the card nor to the
/// editor (another pane, a dialog, the window's next stop), the card closes and the focus stays
/// where it went. Runs while the window draws, so it asks for the next frame itself.
fn focus_left(v: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    let Some(card) = v.hover.card.as_ref() else {
        return;
    };
    if !card.entered || focus_inside(v, window) || v.focus.is_focused(window) {
        return;
    }
    close(v, cx);
    hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
}

/// Listens for the focus leaving each of the card's handles (made once per handle).
fn watch_focus(v: &EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    let mut handles: Vec<FocusHandle> = v.hover.card_focus.borrow().iter().cloned().collect();
    handles.extend(v.hover.buttons.borrow().iter().cloned());
    let mut subs = v.hover.focus_outs.borrow_mut();
    for h in handles.iter().skip(subs.len()) {
        subs.push(cx.on_focus_out(h, window, |v, _, window, cx| focus_left(v, window, cx)));
    }
}

// ## m5-t08 fix round 1
/// A push changed the field: an open card shows the diagnostic now at its offset (another
/// message, none). A card left with nothing closes (at the next frame when the focus is in
/// it, so the focus goes back to the editor).
pub(crate) fn diagnostics_changed(v: &mut EditorView, cx: &mut Context<EditorView>) {
    let Some(card) = v.hover.card.as_ref() else {
        return;
    };
    let (offset, service) = (card.offset, card.service.clone());
    let diag = crate::diagnostics::hover_part(v, offset, cx);
    match merge(diag, service) {
        Some(content) => {
            if let Some(card) = v.hover.card.as_mut()
                && card.content != content
            {
                card.content = content;
                cx.notify();
            }
        }
        None => {
            if let Some(card) = v.hover.card.as_mut()
                && card.entered
            {
                card.doomed = true;
                cx.notify();
            } else {
                close(v, cx);
            }
        }
    }
}

/// Merges the editor's diagnostic part (`diag`) with the service's answer: the diagnostic
/// first, unless the service sent a diagnostic part of its own; two parts at most.
fn merge(
    diag: Option<(Range<usize>, HoverPart)>,
    service: Option<HoverContent>,
) -> Option<HoverContent> {
    let has_diag = service
        .as_ref()
        .is_some_and(|c| c.parts.iter().any(|p| p.severity.is_some()));
    let mut parts: SmallVec<[HoverPart; 2]> = SmallVec::new();
    let mut range: Option<Range<usize>> = None;
    if let Some((r, p)) = diag.filter(|_| !has_diag) {
        parts.push(p);
        range = Some(r);
    }
    if let Some(c) = service {
        parts.extend(c.parts);
        range = Some(match range {
            Some(r) => r.start.min(c.range.start)..r.end.max(c.range.end),
            None => c.range,
        });
    }
    parts.truncate(2);
    let range = range?;
    (!parts.is_empty()).then_some(HoverContent { range, parts })
}

/// Opens the card at `offset`: the field's diagnostic there at once, and (`ask`) the service's
/// answer when it comes.
fn open_at(
    v: &mut EditorView,
    offset: usize,
    keyboard: bool,
    ask: bool,
    cx: &mut Context<EditorView>,
) {
    close(v, cx);
    let version = v.model.version();
    let diag = crate::diagnostics::hover_part(v, offset, cx);
    v.hover.ticket += 1;
    let ticket = v.hover.ticket;
    if let Some(content) = merge(diag, None) {
        v.hover.card = Some(Card {
            content,
            keyboard,
            version,
            placement: None,
            offset,
            service: None,
            entered: false,
            doomed: false,
        });
        cx.notify();
    }
    if !ask {
        return;
    }
    let weak = cx.entity().downgrade();
    // The service replies from a later foreground task (the seam's rule); deferring keeps a
    // service that breaks it from updating the editor inside its own update.
    let reply: HoverReply = Box::new(move |content, cx: &mut App| {
        cx.defer(move |cx| {
            let _ = weak.update(cx, |v, cx| {
                on_reply(v, ticket, version, offset, keyboard, content, cx);
            });
        });
    });
    let id = v.service.hover(v.doc, version, offset, reply, cx);
    if id != RequestId::NONE {
        v.hover.asked = Some(id);
    }
}

/// The service's answer: joins the card (its side kept) or opens it.
fn on_reply(
    v: &mut EditorView,
    ticket: u64,
    version: u64,
    offset: usize,
    keyboard: bool,
    content: Option<HoverContent>,
    cx: &mut Context<EditorView>,
) {
    if ticket != v.hover.ticket || version != v.model.version() {
        return;
    }
    v.hover.asked = None;
    let diag = crate::diagnostics::hover_part(v, offset, cx);
    let Some(merged) = merge(diag, content.clone()) else {
        return;
    };
    match v.hover.card.as_mut() {
        Some(card) => {
            card.content = merged;
            card.service = content;
        }
        None => {
            v.hover.card = Some(Card {
                content: merged,
                keyboard,
                version,
                placement: None,
                offset,
                service: content,
                entered: false,
                doomed: false,
            })
        }
    }
    cx.notify();
}

/// Moves the focus onto the card's first button (else the card itself).
fn focus_card(v: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    let Some(card) = v.hover.card.as_mut() else {
        return;
    };
    card.keyboard = true;
    card.entered = true;
    v.hover.grace = None;
    let n = actions(&card.content).len();
    let handle = button_handles(v, n, cx)
        .into_iter()
        .next()
        .unwrap_or_else(|| card_focus(v, cx));
    window.focus(&handle, cx);
    cx.notify();
}

/// `editor.show_info`: the card at the caret (the keyboard stays in the editor); a second one,
/// while the card is open, moves the focus into it.
pub(crate) fn show_info(v: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    if v.hover.card.is_some() {
        focus_card(v, window, cx);
        return;
    }
    let head = v.model.selection().main().head;
    open_at(v, head, true, true, cx);
}

/// `editor.show_problem` (the palette's "Show problem"): the card of the caret's diagnostic;
/// again, while it is open, moves the focus into it.
pub(crate) fn show_problem(v: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    if v.hover.card.is_some() {
        focus_card(v, window, cx);
        return;
    }
    let head = v.model.selection().main().head;
    open_at(v, head, true, false, cx);
}

/// `editor.escape` in the editor: closes the card first (`true`: the key was its).
pub(crate) fn escape(v: &mut EditorView, cx: &mut Context<EditorView>) -> bool {
    if v.hover.card.is_none() {
        return false;
    }
    close(v, cx);
    true
}

/// Every commit, from the fan-out: typing closes the card and stops the pointer's rest; a
/// keyboard card closes when the caret leaves its range.
pub(crate) fn on_commit(v: &mut EditorView, text_changed: bool, cx: &mut Context<EditorView>) {
    if text_changed {
        v.hover.rest = None;
        v.hover.rest_at = None;
        if v.hover.card.is_some() {
            close(v, cx);
        }
        return;
    }
    let head = v.model.selection().main().head;
    if let Some(card) = &v.hover.card
        && card.keyboard
        && !(card.content.range.start <= head && head <= card.content.range.end)
    {
        close(v, cx);
    }
}

// ---- the pointer -----------------------------------------------------------------------------

fn start_grace(v: &mut EditorView, cx: &mut Context<EditorView>) {
    if v.hover.grace.is_some() {
        return;
    }
    let timer = cx.background_executor().timer(GRACE);
    v.hover.grace = Some(cx.spawn(async move |this, cx| {
        timer.await;
        let _ = this.update(cx, |v, cx| {
            v.hover.grace = None;
            if !v.hover.over_card && v.hover.card.as_ref().is_some_and(|c| !c.keyboard) {
                close(v, cx);
            }
        });
    }));
}

/// The pointer moved: over the text at `offset` (`None`: elsewhere, or a button is down).
fn pointer(v: &mut EditorView, offset: Option<usize>, cx: &mut Context<EditorView>) {
    if let Some(card) = &v.hover.card {
        // A card the keyboard opened ignores the pointer.
        if card.keyboard {
            v.hover.rest = None;
            v.hover.rest_at = None;
            return;
        }
        let r = card.content.range.clone();
        let inside = offset.is_some_and(|o| r.start <= o && o <= r.end);
        if inside || v.hover.over_card {
            v.hover.grace = None;
            v.hover.rest = None;
            v.hover.rest_at = None;
            return;
        }
        start_grace(v, cx);
    }
    match offset {
        None => {
            v.hover.rest = None;
            v.hover.rest_at = None;
        }
        Some(o) if v.hover.rest_at == Some(o) => {}
        Some(o) => {
            v.hover.rest_at = Some(o);
            let timer = cx.background_executor().timer(REST);
            v.hover.rest = Some(cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |v, cx| {
                    v.hover.rest = None;
                    if v.hover.rest_at == Some(o) && !v.ime.is_composing() {
                        open_at(v, o, false, true, cx);
                    }
                });
            }));
        }
    }
}

/// The pointer entered (`true`) or left the card.
fn over_card(v: &mut EditorView, hovered: bool, cx: &mut Context<EditorView>) {
    v.hover.over_card = hovered;
    if hovered {
        v.hover.grace = None;
        v.hover.rest = None;
        v.hover.rest_at = None;
    } else if v.hover.card.as_ref().is_some_and(|c| !c.keyboard) {
        start_grace(v, cx);
    }
}

/// Follows the pointer over the text (paint phase): its rest opens the card; a press in the
/// text closes a card the pointer opened.
pub(crate) fn listen(view: &Entity<EditorView>, frame: &FramePrepaint, window: &mut Window) {
    let text_hit = frame.text_hitbox.clone();
    let v = view.clone();
    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
        if !phase.bubble() {
            return;
        }
        let over = text_hit.is_hovered(window) && ev.pressed_button.is_none();
        v.update(cx, |v, cx| {
            let offset = over
                .then(|| v.layout.as_ref()?.offset_for_point(ev.position))
                .flatten();
            pointer(v, offset, cx);
        });
    });
    let text_hit = frame.text_hitbox.clone();
    let v = view.clone();
    window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
        if !phase.bubble() || !text_hit.is_hovered(window) {
            return;
        }
        v.update(cx, |v, cx| {
            v.hover.rest = None;
            v.hover.rest_at = None;
            if v.hover.card.as_ref().is_some_and(|c| !c.keyboard) {
                close(v, cx);
            }
        });
    });
}

// ---- placement -------------------------------------------------------------------------------

/// The line's top and bottom and the token's x, in the frame (`None` off the painted rows).
fn line_of(v: &EditorView, offset: usize) -> Option<(Pixels, Pixels, Pixels)> {
    let layout = v.layout.as_ref()?;
    if offset > layout.buffer.len_bytes() {
        return None;
    }
    // ## m5-t12b (named lines): the visual row of `offset` (a wrapped line's continuation row).
    let p = layout.point_for_offset(offset)?;
    let (top, x) = (p.y, p.x);
    let lh = layout.rows().line_height;
    let area = layout.rows().bounds;
    if top + lh <= area.top() || top >= area.bottom() {
        return None;
    }
    Some((top, top + lh, x))
}

/// After the element laid the frame out: places a new card (its side, once: it is measured
/// here and drawn in the next frame) and follows its line when the text scrolled.
pub(crate) fn after_layout(v: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    let Some(card) = v.hover.card.as_ref() else {
        return;
    };
    if card.doomed {
        close_later(window, cx);
        return;
    }
    let Some(layout) = v.layout.as_ref() else {
        return;
    };
    if layout.version() != card.version {
        return;
    }
    let Some((top, bottom, x)) = line_of(v, card.content.range.start) else {
        close_later(window, cx);
        return;
    };
    let area = layout.rows().bounds;
    let lh = layout.rows().line_height;
    let viewport = window.viewport_size();
    let limit = v
        .completion
        .bottom
        .as_ref()
        .map_or(viewport.height, |f| f(window).min(viewport.height));
    let width = px(CARD_PX
        .min(f32::from(viewport.width) - CARD_MARGIN_PX)
        .max(MIN_CARD_PX));
    let above = top - area.top();
    let below = limit - bottom;
    // A4: never taller than the code area less two rows; the body scrolls.
    let cap = (area.size.height - lh * 2.0).max(px(MIN_CARD_PX));
    let prev = card.placement.filter(|p| p.viewport == viewport);
    let side = match prev {
        Some(p) => p.side,
        None => {
            let h = measure(v, width, window, cx);
            if h <= above {
                PopupSide::Above
            } else if h <= below || below >= above {
                PopupSide::Below
            } else {
                PopupSide::Above
            }
        }
    };
    let room = match side {
        PopupSide::Above => above,
        PopupSide::Below => below,
    };
    if room < px(MIN_CARD_PX) {
        close_later(window, cx);
        return;
    }
    let max_x = (viewport.width - width).max(px(0.0));
    let left = (x - px(CARD_INSET_PX)).max(px(0.0)).min(max_x);
    let y = match side {
        PopupSide::Above => top,
        PopupSide::Below => bottom,
    };
    let next = Placement {
        side,
        anchor: point(left, y),
        width,
        max_h: room.min(cap),
        viewport,
    };
    let Some(card) = v.hover.card.as_mut() else {
        return;
    };
    if card.placement != Some(next) {
        card.placement = Some(next);
        hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
    }
}

/// The card's natural height at `width` (laid out, not drawn).
fn measure(
    v: &EditorView,
    width: Pixels,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> Pixels {
    let mut el = card_element(v, width, None, window, cx).into_any_element();
    el.layout_as_root(
        size(AvailableSpace::Definite(width), AvailableSpace::MinContent),
        window,
        cx,
    )
    .height
}

// ---- the card --------------------------------------------------------------------------------

/// The card's overlay: nothing until its first frame placed it.
pub(crate) fn overlay(
    v: &EditorView,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> Option<AnyElement> {
    let p = v.hover.card.as_ref()?.placement?;
    let el = card_element(v, p.width, Some(p.max_h), window, cx);
    // ## m5-t08 fix round 1 (I1)
    watch_focus(v, window, cx);
    let corner = match p.side {
        PopupSide::Above => Anchor::BottomLeft,
        PopupSide::Below => Anchor::TopLeft,
    };
    let homed = focus_home(&v.hover.home, v.focus.clone(), el);
    let placed = anchored()
        .position(p.anchor)
        .anchor(corner)
        .snap_to_window()
        .child(homed);
    Some(deferred(placed).with_priority(2).into_any_element())
}

/// A key on the focused card: Escape gives the focus back to the editor and closes the card;
/// Tab and Shift+Tab cycle its buttons. `true` when it took the key.
fn on_key(
    v: &mut EditorView,
    ev: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> bool {
    let k = &ev.keystroke;
    let m = k.modifiers;
    if m.control || m.alt || m.platform || m.function {
        return false;
    }
    match k.key.as_str() {
        "escape" if !m.shift => {
            close_in(v, window, cx);
            true
        }
        "tab" => {
            let n = v
                .hover
                .card
                .as_ref()
                .map_or(0, |c| actions(&c.content).len());
            let handles = button_handles(v, n, cx);
            if !handles.is_empty() {
                let at = handles.iter().position(|h| h.is_focused(window));
                let next = match (at, m.shift) {
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                    (None, _) => 0,
                };
                window.focus(&handles[next], cx);
                cx.notify();
            }
            true
        }
        _ => false,
    }
}

/// A button ran its action: a fix is asked of the service and applied as one undo group; a
/// service action goes to the host. The card closes; the focus goes back to the editor.
fn activate(
    v: &mut EditorView,
    target: HoverTarget,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) {
    match target {
        HoverTarget::Fix(fix) => {
            let _ = request_fix(v, fix, cx);
        }
        HoverTarget::Service(id) => cx.emit(EditorEvent::HoverAction(id)),
    }
    close_in(v, window, cx);
}

// ## m5-t39x (named item; ADR 0007 `## m5-t39x-integration`)
/// Asks the service for fix `fix` at the editor's version (the card's Apply fix, and the
/// host's through [`EditorView::apply_fix`]). The answer lands through [`fixed`]: one
/// `input.apply_fix` undo group when the text is still that version's (the edit moves the
/// version on, so the same fix asked again is stale), otherwise nothing changes and the user
/// hears why.
pub(crate) fn request_fix(
    v: &mut EditorView,
    fix: FixId,
    cx: &mut Context<EditorView>,
) -> RequestId {
    let version = v.model.version();
    let weak = cx.entity().downgrade();
    let reply: crate::service::FixReply = Box::new(move |outcome, cx: &mut App| {
        cx.defer(move |cx| {
            let _ = weak.update(cx, |v, cx| fixed(v, version, outcome, cx));
        });
    });
    v.service.apply_fix(v.doc, version, fix, reply, cx)
}

/// A fix's answer: its edits, one undo group, when the text is still the one it was asked
/// for; otherwise nothing changes and the user hears why.
fn fixed(v: &mut EditorView, asked: u64, outcome: FixOutcome, cx: &mut Context<EditorView>) {
    let applied = match outcome {
        FixOutcome::Edits { version, edits } if version == asked && asked == v.model.version() => {
            crate::commands::change(
                v,
                edits.to_vec(),
                None,
                hacivat_text::UserEvent::Command("input.apply_fix"),
                cx,
            )
        }
        _ => false,
    };
    // ## m5-t39x-fr1 (I3): success is announced too (politely, the editor's live region).
    let id = if applied {
        "hv-hover-fix-applied"
    } else {
        "hv-hover-fix-not-applied"
    };
    let text = crate::commands::message(cx, id, &[]);
    v.announce(text, cx);
}

/// The chord of command `id`, as the host's keymap shows it.
fn hint(cx: &App, id: &str) -> Option<SharedString> {
    cx.try_global::<crate::commands::ShortcutHints>()
        .and_then(|h| (h.0)(cx, id))
}

/// Verbatim text: its first three lines, an ellipsis when there were more.
fn verbatim(text: &str) -> SharedString {
    let mut lines = text.lines();
    let kept: Vec<&str> = lines.by_ref().take(VERBATIM_LINES).collect();
    let mut out = kept.join("\n");
    if lines.next().is_some() {
        out.push('…');
    }
    out.into()
}

/// The card's accessible name (its first part's title) and description (the rest).
fn a11y_text(content: &HoverContent) -> (SharedString, SharedString) {
    let name = content
        .parts
        .first()
        .map(|p| p.title.clone())
        .unwrap_or_default();
    let mut desc: Vec<String> = Vec::new();
    for (i, p) in content.parts.iter().enumerate() {
        if i > 0 {
            desc.push(p.title.to_string());
        }
        for r in &p.rows {
            if r.label.is_empty() {
                desc.push(r.value.to_string());
            } else {
                desc.push(format!("{}: {}", r.label, r.value));
            }
        }
        if let Some(t) = &p.verbatim {
            desc.push(t.to_string());
        }
        if let Some(s) = &p.source {
            desc.push(s.to_string());
        }
    }
    (name, desc.join(". ").into())
}

/// The card: its parts in a scrolling body, then the footer with the focus hint.
fn card_element(
    v: &EditorView,
    width: Pixels,
    max_h: Option<Pixels>,
    window: &Window,
    cx: &mut Context<EditorView>,
) -> Stateful<Div> {
    let theme = cx
        .try_global::<Theme>()
        .copied()
        .unwrap_or_else(|| Theme::new(ThemeMode::Dark));
    let t = theme.tokens;
    let c = t.colors;
    let ty = t.type_ramp;
    let hues = Hues::of(cx);
    let Some(card) = v.hover.card.as_ref() else {
        return div().id("hover-card");
    };
    let content = card.content.clone();
    let weak = cx.entity().downgrade();
    let acts = actions(&content);
    let handles = button_handles(v, acts.len(), cx);
    let focused = focus_inside(v, window);
    let well = match theme.mode {
        ThemeMode::Dark => c.panel.to_hsla(),
        ThemeMode::Light => c.ground.to_hsla(),
    };
    let mut body = div()
        .id("hover-body")
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .flex()
        .flex_col();
    let mut button_ix = 0;
    for (i, part) in content.parts.iter().enumerate() {
        let mut col = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(2.0));
        let mut title = if part.severity.is_some() {
            ty.body_strong
        } else {
            let mut s = ty.code;
            s.weight = 600;
            s
        };
        title.line_height = title.line_height.max(title.size_px * 1.35);
        col = col.child(paragraph(
            part.title.clone(),
            TextSource::Data,
            title,
            c.text.to_hsla(),
        ));
        for r in &part.rows {
            if r.label.is_empty() {
                let (style, ink) = if r.code {
                    (ty.mono_micro, c.text_2.to_hsla())
                } else {
                    (ty.body_sm, c.text_2.to_hsla())
                };
                col = col.child(paragraph(r.value.clone(), TextSource::Data, style, ink));
            } else {
                let style = if r.code { ty.mono_data } else { ty.body_sm };
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(10.0))
                        .child(div().min_w(px(LABEL_PX)).flex_none().child(Label::new(
                            r.label.clone(),
                            TextSource::Data,
                            ty.body_sm,
                            c.text_2.to_hsla(),
                        )))
                        .child(div().flex_1().min_w(px(0.0)).child(paragraph(
                            r.value.clone(),
                            TextSource::Data,
                            style,
                            c.text.to_hsla(),
                        ))),
                );
            }
        }
        if let Some(text) = &part.verbatim {
            col = col.child(
                div()
                    .mt(px(5.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(c.seam_strong.to_hsla())
                    .bg(well)
                    .child(paragraph(
                        verbatim(text),
                        TextSource::Data,
                        ty.mono_data,
                        c.text.to_hsla(),
                    )),
            );
        }
        if let Some(src) = &part.source {
            col = col.child(
                div()
                    .mt(px(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        Icon::new(IconName::Layers)
                            .size(IconSize::Chrome)
                            .color(c.text_2.to_hsla()),
                    )
                    .child(div().flex_1().min_w(px(0.0)).child(paragraph(
                        src.clone(),
                        TextSource::Data,
                        ty.caption,
                        c.text_2.to_hsla(),
                    ))),
            );
        }
        if let Some(action) = &part.action {
            let handle = handles.get(button_ix).cloned();
            button_ix += 1;
            let target = action.target;
            let weak = weak.clone();
            let mut button = Button::new(("hover-action", i), action.label.clone())
                .kind(ButtonKind::Default)
                .on_raised(true)
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |v, cx| activate(v, target, window, cx));
                });
            if let Some(h) = handle {
                button = button.focus_handle(h).tab_stop(false);
            }
            col = col.child(
                div()
                    .mt(px(8.0))
                    .flex()
                    .flex_row()
                    .child(div().flex_1())
                    .child(button),
            );
        }
        let mut sec = div()
            .px(px(12.0))
            .pt(px(9.0))
            .pb(px(10.0))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0));
        if i > 0 {
            sec = sec.border_t_1().border_color(c.seam.to_hsla());
        }
        if let Some(sev) = part.severity {
            let ink = if part.stale || sev == Severity::Hint {
                c.text_2.to_hsla()
            } else {
                hues.of_severity(sev, false)
            };
            sec = sec.child(
                div().flex_none().pt(px(2.0)).child(
                    Icon::new(crate::diagnostics::glyph(sev))
                        .size(IconSize::Default)
                        .color(ink),
                ),
            );
        }
        body = body.child(sec.child(col));
    }
    let foot_text = if focused {
        // Fix round 1: without the host's key names, the commands' titles say it.
        let esc = hint(cx, "editor.escape")
            .unwrap_or_else(|| crate::commands::message(cx, "hv-cmd-editor-escape", &[]));
        crate::commands::message(cx, "hv-hover-back-hint", &[("esc", UiArg::Text(esc))])
    } else {
        let key = hint(cx, "editor.show_info")
            .unwrap_or_else(|| crate::commands::message(cx, "hv-cmd-editor-show-info", &[]));
        crate::commands::message(cx, "hv-hover-focus-hint", &[("key", UiArg::Text(key))])
    };
    let footer = div()
        .flex_none()
        .h(px(FOOTER_PX))
        .px(px(12.0))
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(c.head.to_hsla())
        .border_t_1()
        .border_color(c.seam.to_hsla())
        .child(Label::new(
            foot_text,
            TextSource::Fluent,
            ty.micro,
            c.text_2.to_hsla(),
        ));
    let (name, desc) = a11y_text(&content);
    let focus = card_focus(v, cx);
    let hover_weak = weak.clone();
    let key_weak = weak;
    popover_surface(&theme)
        .id("hover-card")
        .debug_selector(|| "hover-card".to_string())
        .w(width)
        .when_some(max_h, |d, h| d.max_h(h))
        // demofix-9 C1: a press on the card never falls through to what is under it.
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_hover(move |hovered: &bool, _, cx| {
            let hovered = *hovered;
            let _ = hover_weak.update(cx, |v, cx| over_card(v, hovered, cx));
        })
        .track_focus(&focus)
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            if key_weak
                .update(cx, |v, cx| on_key(v, ev, window, cx))
                .unwrap_or(false)
            {
                cx.stop_propagation();
            }
        })
        .declare_full(A11yDecl::new(Role::Tooltip, name).description(desc))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(body)
        .child(footer)
}
