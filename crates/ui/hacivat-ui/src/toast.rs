//! Toasts: short notices at the bottom right, above the status bar. At most three transient
//! toasts show at once (the rest wait their turn), each lives its TTL (6 s by default) unless
//! dismissed, and none animates (named rule). The text is a [`TextFn`], so a visible toast
//! follows a language switch (F16).
//!
//! A sticky toast (NOTES "NEW primitives": toast, sticky + actions) has no TTL and is announced
//! as an alert. It may carry a title (weight 600), the text as a `text-2` body line, a list of
//! `text-2` bullets with 3 px square marks, and a row of buttons; an action runs, then dismisses
//! the toast. A `wide` toast is 380 px instead of 320. Sticky toasts have their own two slots,
//! so they never keep a transient toast from showing.
//!
//! Keyboard: the actions and the dismiss ✕ are buttons; [`focus_newest_sticky`] moves the
//! focus to the newest sticky toast (the host binds a key to it), Escape dismisses a focused
//! toast, and dismissing it gives the focus back to where it was. A toast never takes the focus
//! unless asked (M3a NOTES surface 7 "Keyboard": F6), so its buttons are not in the window's
//! Tab order; once the focus is in a toast, its buttons are Tab stops (Tab moves from an action
//! to the next and to the ✕, then on out of the toast). ## m4-t33d (R-T33-1)
//!
//! ## m4b-demofix-7 (F23, R-DF-8; fix round 1, C1; fix round 2, I-A, I-B, M1): the stack grows
//! upward from its bottom edge and its toasts keep their right edges, so while a toast holds the
//! focus nothing changes under it: a new toast (an urgent one too: it is never held) is drawn
//! above the focused one, and one under it whose time ran out stays until the focus leaves the
//! toasts. A toast its host dismisses goes at once, even from under the focused one (it is no
//! longer true, and its buttons must not act). The stack is never taller than the window's room:
//! it leaves out transient toasts first, then notices, never an urgent toast or the focused one.
//!
//! [`ToastQueue`] is the model (a `Global`); [`ToastStack`] draws it and is placed by the host
//! (Task 13's `Layers`). Debug selectors: `toast-<id>`, `toast-bullet-<id>-<i>`, the action
//! buttons `button-toast-action-<id>-<i>` and the ✕ `button-toast-dismiss-<id>`.

use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use hacivat_ui_core::gpui_surface::{
    AnyElement, App, ElementId, FocusHandle, Global, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Role, SharedString, Styled, Window, accesskit, div, px,
};
use hacivat_ui_core::theme::{Theme, popover_surface};

use crate::actions::ActionFn;
use crate::button::{Button, ButtonKind};
use crate::icon::{Icon, IconName, IconSize};
use crate::l10n::ui_text;
use crate::popover::{A11yNode, lazy};
use crate::text::{Label, TextFn, TextSource};

/// How many transient toasts show at once.
pub const MAX_VISIBLE_TOASTS: usize = 3;
/// How many sticky toasts show at once, besides the transient ones.
pub const MAX_STICKY_TOASTS: usize = 2;
/// The default lifetime of a toast.
pub const DEFAULT_TOAST_TTL: Duration = Duration::from_secs(6);
/// Gap between the toast stack and the window edge, and above the status bar.
const EDGE_PX: f32 = 12.0;
/// The toast widths (NOTES: 320 px; 380 px when the content is wide).
const WIDTH_PX: f32 = 320.0;
const WIDE_WIDTH_PX: f32 = 380.0;
/// The square bullet of a list line (NOTES: 3 px, `text-2`).
const BULLET_PX: f32 = 3.0;
// ## m4b-demofix-7 fix round 2 (M1)
/// A toast's height before it was first drawn (one line and its padding), for the room check.
const UNDRAWN_TOAST_PX: f32 = 48.0;

// ## m4b-demofix-7 fix round 2 (M1)
/// The height each visible toast was last drawn at (the stack's room check reads it).
#[derive(Default)]
struct ToastHeights(std::collections::HashMap<u64, f32>);

impl Global for ToastHeights {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    /// Announced politely (`Role::Status`).
    Info,
    /// Announced assertively (`Role::Alert`).
    Error,
}

#[derive(Clone)]
pub struct Toast {
    /// The message; with a `title`, the body line under it (left out when empty).
    pub text: TextFn,
    pub kind: ToastKind,
    pub ttl: Duration,
    // M2a (Task 1; drawn from Task 9 on).
    /// Stays until dismissed or an action runs (no TTL), announced as an alert.
    pub sticky: bool,
    pub title: Option<TextFn>,
    pub bullets: Vec<TextFn>,
    pub actions: Vec<ToastAction>,
    /// The wide card (NOTES sticky toast).
    pub wide: bool,
    // ## m2a-t17-dialog
    /// Machine text shown verbatim under the title in mono (`TextSource::Data`), e.g. the URL
    /// "Copy as URL" put on the clipboard (NOTES surface 2).
    pub data: Option<SharedString>,
    // ## m2b-t22-live
    /// The glyph in place of the kind's (the session toasts: rotate-cw, unplug); it keeps the
    /// kind's ink.
    pub icon: Option<IconName>,
    /// A sticky alert that must be seen now (an enforcement gap, T22 fix round 1, M7): with
    /// both sticky slots taken, the oldest sticky toast that is not urgent waits again (first
    /// in line) and this one shows.
    pub urgent: bool,
    // ## m4-t27-refresh-ui (named exception, NOTES M4 §9: Escape on the Ask answers Not now)
    /// Runs when the user dismisses the toast (Escape or its ✕), never when an action runs, its
    /// TTL ends or the host dismisses it.
    pub on_dismiss: Option<ActionFn>,
}

/// A button on a toast (M2a, NOTES surface 4).
#[derive(Clone)]
pub struct ToastAction {
    pub label: TextFn,
    /// `Rc<dyn Fn(&mut Window, &mut App)>`.
    pub run: ActionFn,
}

impl Toast {
    /// A toast with the default TTL.
    pub fn new(kind: ToastKind, text: TextFn) -> Self {
        Self {
            text,
            kind,
            ttl: DEFAULT_TOAST_TTL,
            sticky: false,
            title: None,
            bullets: Vec::new(),
            actions: Vec::new(),
            wide: false,
            data: None,
            icon: None,
            urgent: false,
            // ## m4-t27-refresh-ui (named exception)
            on_dismiss: None,
        }
    }

    /// How long the toast lives on its own; `None` for a sticky toast.
    fn lifetime(&self) -> Option<Duration> {
        (!self.sticky).then_some(self.ttl)
    }
}

/// Pushes one wide sticky toast with `title`, `bullets` and one `action` (which only dismisses
/// it), for the screenshot harness (R28, P19): the caller passes the app's strings, so the
/// widget owns no copy.
pub fn sticky_demo_fixture(
    title: TextFn,
    bullets: Vec<TextFn>,
    action: TextFn,
    _window: &mut Window,
    cx: &mut App,
) {
    let mut toast = Toast::new(ToastKind::Info, Rc::new(|_: &App| SharedString::default()));
    toast.sticky = true;
    toast.wide = true;
    toast.title = Some(title);
    toast.bullets = bullets;
    toast.actions = vec![ToastAction {
        label: action,
        run: Rc::new(|_, _| {}),
    }];
    ToastQueue::push(cx, toast);
}

/// Moves the focus to the newest visible sticky toast: its first action, or its ✕. Returns
/// whether a sticky toast took the focus. Dismissing that toast gives the focus back. The host
/// binds a key to this (GPUI key bindings belong to `menus::rebuild`).
pub fn focus_newest_sticky(window: &mut Window, cx: &mut App) -> bool {
    let previous = window.focused(cx);
    let target = {
        let Some(q) = cx.try_global::<ToastQueue>() else {
            return false;
        };
        let Some(entry) = q
            .visible
            .iter()
            .filter(|e| e.toast.sticky)
            .max_by_key(|e| e.id)
        else {
            return false;
        };
        let handle = entry
            .actions_focus
            .first()
            .unwrap_or(&entry.dismiss_focus)
            .clone();
        (entry.id, handle)
    };
    let (id, handle) = target;
    if let Some(entry) = cx
        .global_mut::<ToastQueue>()
        .visible
        .iter_mut()
        .find(|e| e.id == id)
        && entry.restore.is_none()
    {
        entry.restore = previous;
    }
    window.focus(&handle, cx);
    true
}

struct Entry {
    id: u64,
    toast: Toast,
    /// One focus handle per action, then the ✕'s.
    actions_focus: Vec<FocusHandle>,
    dismiss_focus: FocusHandle,
    /// Where the focus was before [`focus_newest_sticky`] moved it here.
    restore: Option<FocusHandle>,
}

/// The toasts on screen and those waiting.
#[derive(Default)]
pub struct ToastQueue {
    next_id: u64,
    visible: Vec<Entry>,
    waiting: VecDeque<Entry>,
    // ## m4b-demofix-7 (F23, R-DF-8; fix round 1, C1)
    /// The visible toast that holds the focus, as the stack last drew it. While one does, the
    /// toasts under it stay put: a new toast is drawn above it (the stack grows upward, so
    /// nothing under it moves), and one under it whose time ran out stays until the focus
    /// leaves (its going would drop the focused toast down).
    focused: Option<u64>,
    /// The toasts under the focused one whose time ran out while it held the focus.
    expired: Vec<u64>,
}

impl Global for ToastQueue {}

impl ToastQueue {
    /// Shows `toast` now, or after a visible toast of its kind (sticky or transient) goes.
    pub fn push(cx: &mut App, toast: Toast) {
        Self::push_id(cx, toast);
    }

    // ## m2b-t22-live
    /// [`ToastQueue::push`], returning the toast's id (for [`ToastQueue::dismiss`]: a toast
    /// that replaces an older one of the same subject).
    pub fn push_id(cx: &mut App, toast: Toast) -> u64 {
        let entry = Entry {
            id: 0,
            actions_focus: toast.actions.iter().map(|_| cx.focus_handle()).collect(),
            dismiss_focus: cx.focus_handle(),
            restore: None,
            toast,
        };
        let (id, started) = {
            let q = cx.default_global::<ToastQueue>();
            q.next_id += 1;
            let entry = Entry {
                id: q.next_id,
                ..entry
            };
            let id = entry.id;
            let urgent = entry.toast.sticky && entry.toast.urgent;
            // ## m2b-t22-live: an urgent sticky toast takes the slot of the oldest one that is
            // not urgent, which waits first in line. ## m4b-demofix-7 fix round 1 (C1): never
            // the focused toast nor one under it (its going would move the focused one); with
            // no such toast to take, the urgent one shows anyway, past the slot count: it is
            // never held.
            if urgent && !q.has_room(true) {
                let focused_at = q.focused_at();
                let oldest = q
                    .visible
                    .iter()
                    .enumerate()
                    .filter(|(i, e)| {
                        e.toast.sticky && !e.toast.urgent && focused_at.is_none_or(|f| *i < f)
                    })
                    .min_by_key(|(_, e)| e.id)
                    .map(|(i, _)| i);
                if let Some(i) = oldest {
                    let demoted = q.visible.remove(i);
                    q.waiting.push_front(demoted);
                }
            }
            if urgent || q.has_room(entry.toast.sticky) {
                let started = (entry.id, entry.toast.lifetime());
                q.show(entry);
                (id, Some(started))
            } else {
                q.waiting.push_back(entry);
                (id, None)
            }
        };
        if let Some((id, Some(ttl))) = started {
            Self::start_timer(cx, id, ttl);
        }
        cx.refresh_windows();
        id
    }

    // ## m4b-demofix-7 fix round 1 (C1)
    /// Where the toast that holds the focus is in the visible list.
    fn focused_at(&self) -> Option<usize> {
        let f = self.focused?;
        self.visible.iter().position(|e| e.id == f)
    }

    /// Puts `entry` on screen: at the bottom of the stack, or just above the toast that holds
    /// the focus (the stack grows upward, so nothing under it moves).
    fn show(&mut self, entry: Entry) {
        match self.focused_at() {
            Some(at) => self.visible.insert(at, entry),
            None => self.visible.push(entry),
        }
    }

    /// Whether a toast of this kind can show now.
    fn has_room(&self, sticky: bool) -> bool {
        let max = if sticky {
            MAX_STICKY_TOASTS
        } else {
            MAX_VISIBLE_TOASTS
        };
        self.visible
            .iter()
            .filter(|e| e.toast.sticky == sticky)
            .count()
            < max
    }

    /// Removes a toast (its host replaced or withdrew it, or one of its actions ran) at once,
    /// and promotes the waiting toasts that now have room. ## m4b-demofix-7 fix round 2 (I-A,
    /// controller ruling): even from under the toast that holds the focus: a host's dismissal
    /// says the toast is no longer true (an idle transaction that ended, an alert replaced),
    /// and its buttons must not stay live; truth beats stillness (DESIGN.md, the Still Focus
    /// Rule's exception). Only a toast whose time ran out is held ([`Self::expire`]).
    pub fn dismiss(cx: &mut App, id: u64) {
        Self::remove(cx, id);
    }

    // ## m4b-demofix-7 (F23, R-DF-8; fix round 2, I-A)
    /// `id`'s time ran out: it goes, unless it is drawn under the toast that holds the focus
    /// (its going would drop the focused toast down); then it goes when the focus leaves.
    fn expire(cx: &mut App, id: u64) {
        let hold = cx.try_global::<ToastQueue>().is_some_and(|q| {
            let at = q.visible.iter().position(|e| e.id == id);
            matches!((q.focused_at(), at), (Some(f), Some(i)) if i > f)
        });
        if hold {
            let q = cx.default_global::<ToastQueue>();
            if !q.expired.contains(&id) {
                q.expired.push(id);
            }
            return;
        }
        Self::remove(cx, id);
    }

    /// Takes `id` off the screen (or out of the line) now.
    fn remove(cx: &mut App, id: u64) {
        let (promoted, released) = {
            let q = cx.default_global::<ToastQueue>();
            let before = q.visible.len() + q.waiting.len();
            q.visible.retain(|e| e.id != id);
            q.waiting.retain(|e| e.id != id);
            q.expired.retain(|e| *e != id);
            // The focused toast going releases what it held.
            let released = if q.focused == Some(id) {
                q.focused = None;
                std::mem::take(&mut q.expired)
            } else {
                Vec::new()
            };
            if q.visible.len() + q.waiting.len() == before {
                return;
            }
            (q.promote(), released)
        };
        Self::start_timers(cx, promoted);
        for id in released {
            Self::remove(cx, id);
        }
        cx.refresh_windows();
    }

    // ## m4b-demofix-7 (F23, R-DF-8; fix round 1, C1)
    /// Moves the waiting toasts that have room onto the screen, urgent ones first, and returns
    /// their lifetimes to start. While a toast holds the focus they are drawn above it.
    fn promote(&mut self) -> Vec<(u64, Option<Duration>)> {
        let mut promoted = Vec::new();
        loop {
            let next = self
                .waiting
                .iter()
                .position(|e| e.toast.sticky && e.toast.urgent && self.has_room(true))
                .or_else(|| {
                    self.waiting
                        .iter()
                        .position(|e| self.has_room(e.toast.sticky))
                });
            let Some(entry) = next.and_then(|at| self.waiting.remove(at)) else {
                break;
            };
            promoted.push((entry.id, entry.toast.lifetime()));
            self.show(entry);
        }
        promoted
    }

    fn start_timers(cx: &mut App, started: Vec<(u64, Option<Duration>)>) {
        for (id, ttl) in started {
            if let Some(ttl) = ttl {
                Self::start_timer(cx, id, ttl);
            }
        }
    }

    /// The stack drew `focused` holding the focus (`None`: no toast does). When the focus
    /// leaves the toasts, the ones that went under it while it was there go now.
    fn note_focus(cx: &mut App, focused: Option<u64>) {
        let q = cx.default_global::<ToastQueue>();
        if q.focused == focused {
            return;
        }
        q.focused = focused;
        if focused.is_some() {
            return;
        }
        let expired = std::mem::take(&mut q.expired);
        for id in expired {
            Self::remove(cx, id);
        }
        cx.refresh_windows();
    }

    /// Dismisses `id` from a key or a click and gives the focus back to where it was before
    /// [`focus_newest_sticky`] moved it.
    fn dismiss_in(window: &mut Window, cx: &mut App, id: u64) {
        let restore = cx.try_global::<ToastQueue>().and_then(|q| {
            q.visible
                .iter()
                .find(|e| e.id == id)
                .and_then(|e| e.restore.clone())
        });
        Self::remove(cx, id);
        if let Some(handle) = restore {
            window.focus(&handle, cx);
        }
    }

    // ## m4-t27-refresh-ui (named exception)
    /// The user dismissed `id` (Escape, ✕): its `on_dismiss` runs, then [`Self::dismiss_in`].
    fn dismiss_by_user(window: &mut Window, cx: &mut App, id: u64) {
        let hook = cx.try_global::<ToastQueue>().and_then(|q| {
            q.visible
                .iter()
                .find(|e| e.id == id)
                .and_then(|e| e.toast.on_dismiss.clone())
        });
        if let Some(hook) = hook {
            hook(window, cx);
        }
        Self::dismiss_in(window, cx, id);
    }

    fn start_timer(cx: &mut App, id: u64, ttl: Duration) {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(ttl).await;
            // ## m4b-demofix-7 (F23, R-DF-8): never from under a focused toast (`expire`).
            cx.update(|cx| Self::expire(cx, id));
        })
        .detach();
    }

    /// The ids of the visible toasts, oldest first.
    pub fn visible_ids(cx: &App) -> Vec<u64> {
        cx.try_global::<ToastQueue>()
            .map(|q| q.visible.iter().map(|e| e.id).collect())
            .unwrap_or_default()
    }

    /// How many toasts wait for a free slot.
    pub fn waiting(cx: &App) -> usize {
        cx.try_global::<ToastQueue>().map_or(0, |q| q.waiting.len())
    }
}

/// Draws the visible toasts, anchored bottom right above the status bar. The host places it
/// over the whole window.
pub struct ToastStack {
    status_bar_px: f32,
    inert: bool,
}

impl ToastStack {
    pub fn new() -> Self {
        Self {
            status_bar_px: 0.0,
            inert: false,
        }
    }

    /// The height of the status bar the stack clears.
    pub fn above(mut self, status_bar_px: f32) -> Self {
        self.status_bar_px = status_bar_px;
        self
    }

    /// While a modal layer is open the toasts stay readable but their buttons do nothing and
    /// are announced as disabled (R26); the host passes `Layers::has_modal()`.
    pub fn inert(mut self, inert: bool) -> Self {
        self.inert = inert;
        self
    }
}

impl Default for ToastStack {
    fn default() -> Self {
        Self::new()
    }
}

/// One visible toast, with its texts read for this frame.
struct Shown {
    id: u64,
    kind: ToastKind,
    sticky: bool,
    // ## m4b-demofix-7 fix round 2 (M1)
    urgent: bool,
    wide: bool,
    title: Option<SharedString>,
    data: Option<SharedString>,
    text: SharedString,
    bullets: Vec<SharedString>,
    actions: Vec<(SharedString, ActionFn, FocusHandle)>,
    dismiss_focus: FocusHandle,
    icon: Option<IconName>,
    // ## m4-t33d (R-T33-1): the focus is on one of its buttons (they are Tab stops then).
    inside: bool,
}

impl IntoElement for ToastStack {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        lazy(move |window, cx| {
            let theme = *Theme::get(cx);
            let t = theme.tokens;
            let c = &t.colors;
            let inert = self.inert;
            let dismiss = ui_text(cx, "hui-toast-dismiss");
            let entries: Vec<Shown> = cx
                .try_global::<ToastQueue>()
                .map(|q| {
                    q.visible
                        .iter()
                        .map(|e| Shown {
                            id: e.id,
                            kind: e.toast.kind,
                            sticky: e.toast.sticky,
                            urgent: e.toast.sticky && e.toast.urgent,
                            wide: e.toast.wide,
                            title: e.toast.title.as_ref().map(|f| f(cx)),
                            data: e.toast.data.clone(),
                            text: (e.toast.text)(cx),
                            bullets: e.toast.bullets.iter().map(|f| f(cx)).collect(),
                            actions: e
                                .toast
                                .actions
                                .iter()
                                .zip(&e.actions_focus)
                                .map(|(a, h)| ((a.label)(cx), a.run.clone(), h.clone()))
                                .collect(),
                            dismiss_focus: e.dismiss_focus.clone(),
                            icon: e.toast.icon,
                            inside: e.dismiss_focus.is_focused(window)
                                || e.actions_focus.iter().any(|h| h.is_focused(window)),
                        })
                        .collect()
                })
                .unwrap_or_default();
            // ## m4b-demofix-7 (F23, R-DF-8): the queue holds the toasts under a focused one.
            // The active window reports (every window draws the one queue; the focus is in
            // one of them).
            let focused = entries.iter().find(|e| e.inside).map(|e| e.id);
            if window.is_window_active()
                && cx
                    .try_global::<ToastQueue>()
                    .is_some_and(|q| q.focused != focused)
            {
                cx.defer(move |cx| ToastQueue::note_focus(cx, focused));
            }
            // ## m4b-demofix-7 fix round 2 (M1): never taller than the room between the title
            // bar and the status bar. What does not fit is left out of this frame (it stays in
            // the queue, its time running): transient toasts first, then notices, oldest
            // first; never an urgent toast or the one that holds the focus.
            let gap = t.spacing.md;
            let room = f32::from(window.viewport_size().height)
                - self.status_bar_px
                - 2.0 * EDGE_PX
                - t.spacing.titlebar_height;
            let heights: std::collections::HashMap<u64, f32> = cx
                .try_global::<ToastHeights>()
                .map(|h| h.0.clone())
                .unwrap_or_default();
            let height_of = |id: u64| heights.get(&id).copied().unwrap_or(UNDRAWN_TOAST_PX);
            let total = |shown: &[Shown]| {
                shown.iter().map(|e| height_of(e.id)).sum::<f32>()
                    + gap * shown.len().saturating_sub(1) as f32
            };
            let queued: Vec<u64> = entries.iter().map(|e| e.id).collect();
            let mut entries = entries;
            while total(&entries) > room {
                let drop = entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| !e.urgent && !e.inside)
                    .min_by_key(|(_, e)| (e.sticky, e.id))
                    .map(|(i, _)| i);
                match drop {
                    Some(i) => {
                        entries.remove(i);
                    }
                    None => break,
                }
            }
            let drawn: Vec<u64> = entries.iter().map(|e| e.id).collect();
            div()
                .debug_selector(|| "toast-stack".to_string())
                .absolute()
                .right(px(EDGE_PX))
                .bottom(px(self.status_bar_px + EDGE_PX))
                .flex()
                .flex_col()
                // ## m4b-demofix-7 fix round 2 (I-B): right edges aligned, so a wide toast
                // added above a narrow focused one never moves it sideways.
                .items_end()
                .gap(px(gap))
                .on_children_prepainted(move |bounds, _, cx| {
                    // A toast left out keeps the height it was last drawn at.
                    let heights = &mut cx.default_global::<ToastHeights>().0;
                    heights.retain(|id, _| queued.contains(id));
                    for (id, b) in drawn.iter().zip(bounds) {
                        heights.insert(*id, f32::from(b.size.height));
                    }
                })
                .children(entries.into_iter().map(|shown| {
                    let id = shown.id;
                    let inside = shown.inside;
                    let (role, live) = if shown.sticky || shown.kind == ToastKind::Error {
                        (Role::Alert, accesskit::Live::Assertive)
                    } else {
                        (Role::Status, accesskit::Live::Polite)
                    };
                    let (icon, tint) = match shown.kind {
                        // Hue Is Meaning: info is no selection, so its icon is text-2.
                        ToastKind::Info => (IconName::Info, c.text_2),
                        ToastKind::Error => (IconName::TriangleAlert, c.red),
                    };
                    // ## m2b-t22-live: a toast's own glyph keeps the kind's ink.
                    let icon = shown.icon.unwrap_or(icon);
                    let rich = shown.title.is_some()
                        || shown.data.is_some()
                        || !shown.bullets.is_empty()
                        || !shown.actions.is_empty();
                    let headline = shown.title.clone().unwrap_or_else(|| shown.text.clone());
                    // Everything the card says, one line each, for the live announcement.
                    let mut spoken: Vec<SharedString> = vec![headline.clone()];
                    spoken.extend(shown.data.clone());
                    if shown.title.is_some() && !shown.text.is_empty() {
                        spoken.push(shown.text.clone());
                    }
                    spoken.extend(shown.bullets.iter().cloned());
                    let announcement: SharedString = spoken.join("\n").into();
                    let mut content = div().flex().flex_col().flex_1().min_w(px(0.0));
                    // ## m2a-t21-shots: the title and the text wrap to the card; the data
                    // line (a URL) is one line that ellipsizes, its tooltip the whole value.
                    match &shown.title {
                        Some(title) => {
                            content = content.child(crate::text::paragraph(
                                title.clone(),
                                TextSource::Fluent,
                                t.type_ramp.body_strong,
                                c.text.to_hsla(),
                            ));
                            if let Some(data) = &shown.data {
                                content = content.child(
                                    Label::new(
                                        data.clone(),
                                        TextSource::Data,
                                        t.type_ramp.mono_data,
                                        c.text.to_hsla(),
                                    )
                                    .truncate(true),
                                );
                            }
                            if !shown.text.is_empty() {
                                // Raised Ink Rule: secondary lines on the card are text-2.
                                content = content.child(crate::text::paragraph(
                                    shown.text.clone(),
                                    TextSource::Fluent,
                                    t.type_ramp.body,
                                    c.text_2.to_hsla(),
                                ));
                            }
                        }
                        None => {
                            content = content.child(crate::text::paragraph(
                                shown.text.clone(),
                                TextSource::Fluent,
                                t.type_ramp.body,
                                c.text.to_hsla(),
                            ));
                        }
                    }
                    if !shown.bullets.is_empty() {
                        content =
                            content.child(div().flex().flex_col().mt(px(t.spacing.xs)).children(
                                shown.bullets.iter().enumerate().map(|(i, bullet)| {
                                    // ## m2a-t21-shots: a bullet wraps; its square sits on
                                    // the first line.
                                    let line = t.type_ramp.body.line_height;
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_start()
                                        .gap(px(t.spacing.sm))
                                        .child(
                                            div()
                                                .debug_selector(move || {
                                                    format!("toast-bullet-{id}-{i}")
                                                })
                                                .mt(px((line - BULLET_PX) / 2.0))
                                                .size(px(BULLET_PX))
                                                .flex_none()
                                                .bg(c.text_2.to_hsla()),
                                        )
                                        .child(div().flex_1().min_w(px(0.0)).child(
                                            crate::text::paragraph(
                                                bullet.clone(),
                                                TextSource::Fluent,
                                                t.type_ramp.body,
                                                c.text_2.to_hsla(),
                                            ),
                                        ))
                                }),
                            ));
                    }
                    if !shown.actions.is_empty() {
                        content = content.child(
                            div()
                                .flex()
                                .flex_row()
                                // ## m3b-t22-tx-ui (named exception): a row of actions too
                                // wide for the card wraps (the idle-transaction toast's three
                                // in the long pseudo-locales); a row that fits is unchanged.
                                .flex_wrap()
                                .gap(px(t.spacing.sm))
                                .mt(px(t.spacing.md))
                                .children(shown.actions.into_iter().enumerate().map(
                                    |(i, (label, run, focus))| {
                                        // One emphasised action; the rest are ghosts (mock).
                                        let kind = if i == 0 {
                                            ButtonKind::Default
                                        } else {
                                            ButtonKind::Ghost
                                        };
                                        Button::new(
                                            ElementId::Name(
                                                format!("toast-action-{id}-{i}").into(),
                                            ),
                                            label,
                                        )
                                        .kind(kind)
                                        .focus_handle(focus)
                                        .tab_stop(inside)
                                        .inert(inert)
                                        .on_click(
                                            move |_, window, cx| {
                                                run(window, cx);
                                                ToastQueue::dismiss_in(window, cx, id);
                                            },
                                        )
                                    },
                                )),
                        );
                    }
                    let mut card = popover_surface(&theme)
                        .id(ElementId::from(("toast", id)))
                        .debug_selector(move || format!("toast-{id}"))
                        .flex()
                        .flex_row()
                        .gap(px(t.spacing.md))
                        .w(px(if shown.wide { WIDE_WIDTH_PX } else { WIDTH_PX }))
                        .px(px(t.spacing.xl))
                        .py(px(t.spacing.md));
                    // A one-line toast centres its icon; a rich one keeps it on the first line.
                    card = if rich {
                        card.items_start()
                    } else {
                        card.items_center()
                    };
                    if !inert {
                        // Escape dismisses the toast that holds the focus.
                        card = card.on_key_down(move |event: &KeyDownEvent, window, cx| {
                            let stroke = &event.keystroke;
                            if stroke.key == "escape" && !stroke.modifiers.modified() {
                                cx.stop_propagation();
                                // ## m4-t27-refresh-ui (named exception)
                                ToastQueue::dismiss_by_user(window, cx, id);
                            }
                        });
                    }
                    let card = card
                        .child(
                            Icon::new(icon)
                                .size(IconSize::Default)
                                .color(tint.to_hsla()),
                        )
                        .child(content)
                        .child(
                            // Raised Ink Rule: the icon button's ink is text-2 on the card.
                            Button::new(
                                ElementId::Name(format!("toast-dismiss-{id}").into()),
                                dismiss.clone(),
                            )
                            .kind(ButtonKind::Icon)
                            .icon(IconName::X)
                            .focus_handle(shown.dismiss_focus)
                            .tab_stop(inside)
                            .inert(inert)
                            .on_click(move |_, window, cx| {
                                // ## m4-t27-refresh-ui (named exception)
                                ToastQueue::dismiss_by_user(window, cx, id)
                            }),
                        );
                    // Announced by screen readers: the node's value changes with a live region
                    // (macOS speaks only valued, live nodes).
                    let mut node =
                        A11yNode::new(("toast-node", id), role, headline.clone(), false, card)
                            .live(live)
                            .value(announcement);
                    if shown.title.is_some() && !shown.text.is_empty() {
                        node = node.description(shown.text);
                    }
                    node
                }))
                .into_any_element()
        })
        .into_any_element()
    }
}
