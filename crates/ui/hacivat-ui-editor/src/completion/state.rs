// ## m5-t07-completion
//! The popup's lifecycle (UI-EDIT-16 steps 1–6, 8–10): `Idle → Armed{timer} →
//! Requested{version, ticket} → Open{…} → Idle`.
//!
//! - **Activation** (step 2): `editor.complete` asks at once (even with an empty prefix); a typed
//!   word character arms a 100 ms timer that every keystroke re-arms; a service trigger
//!   character (`.`) typed after a word asks at once; a space after one of the service's words
//!   (`FROM`, `JOIN`, …) arms the timer when the setting is on. Never while an IME composes,
//!   never inside a string or a comment (unless the service completes there), never with
//!   several carets whose prefixes differ, never in a read-only editor (`EditorConfig.read_only`;
//!   the connection's state is not the editor's business).
//! - **Requests** carry a ticket; a reply whose ticket is not the live one is dropped. A reply
//!   computed for an older version is applied only while every edit since only extended the
//!   word at its replace range with word characters (step 6); otherwise it is dropped and asked
//!   again once.
//! - **Open**: typing inside the word refilters the cached items locally (the request counter
//!   does not move); a prefix that no longer extends the one the items were asked for, or an
//!   incomplete list, asks again in the background while the popup keeps showing (no blink).
//!   Preselection only from the service, and only for a Prefix-or-better match (step 4).
//! - **Accept** (step 8): Enter replaces the reply's range, Tab the whole word; one
//!   `input.complete` undo group at every caret that shares the prefix; ignored for 75 ms after
//!   the list's content changed (step 7). An inserted text that ends with `.` asks again (step 9).
//! - **Dismissal** (step 10): Escape, the caret leaving the word, a character outside the word,
//!   any edit that is not typing, an IME composition starting, the focus leaving, the window
//!   deactivating.
//!
//! The key contexts follow the state ([`key_contexts`]); the host hears of a change through
//! `EditorEvent::KeyContextsChanged`.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hacivat_text::units::{CharClass, char_class};
use hacivat_text::{
    Bias, Committed, MapMode, RangeKind, Rebased, SelectionRange, SelectionSet, UserEvent,
};
use hacivat_ui::l10n::UiArg;
use hacivat_ui_core::gpui_surface::{App, Context, Pixels, Point, SharedString, Task, Window};

use super::matcher::{self, MAX_ITEMS, Matched, Prepared};
use super::popup::{self, Placement};
use super::{
    CompletionRequest, CompletionResponse, CompletionTrigger, MatchTier, PopupBottom, PopupItem,
    PopupRow, PopupSide, PopupView, ValidFor,
};
// ## m5-t38-completion
use super::CompletionNotice;
use crate::config::{COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT};
use crate::service::RequestId;
use crate::view::{EditorEvent, EditorView};

/// Typing waits this long before asking (CodeMirror's `activateOnTypingDelay`).
pub(crate) const ACTIVATION_DELAY: Duration = Duration::from_millis(100);
/// The rest before the detail pane shows, and the time accept keys are ignored after the list
/// changed (CodeMirror's `interactionDelay`).
pub(crate) const REST: Duration = Duration::from_millis(75);
/// An incomplete list asks again this long after the last keystroke.
pub(crate) const INCOMPLETE_DEBOUNCE: Duration = Duration::from_millis(30);
/// How far back a word is looked for (a longer run is no name anyone completes).
const WORD_REACH: usize = 256;
// ## m5-t38-completion (UI-EDIT-16 steps 3–4)
/// An explicit invoke with no answer yet shows "Loading suggestions…" after this long.
pub(crate) const LOADING_DELAY: Duration = Duration::from_millis(200);
/// "No suggestions" (and the other empty notices) show this long, then the popup closes.
pub(crate) const NOTICE_HOLD: Duration = Duration::from_millis(1500);
/// While names load (an incomplete, empty answer to an explicit invoke) the editor asks again
/// this often …
pub(crate) const LOADING_RETRY: Duration = Duration::from_millis(250);
/// … this many times (5 s), then says "No suggestions".
const LOADING_TRIES: u8 = 20;
// ## m5-t38-fr1 (I2)
/// "Loading suggestions…" says "No suggestions" this long after it first showed, whatever the
/// service answers or fails to answer (a declined or lost re-ask, a reply that never comes).
pub(crate) const LOADING_LIMIT: Duration = Duration::from_secs(5);

/// The contexts while open, without and with a selected row.
const OPEN: &[&str] = &[COMPLETION_OPEN_CONTEXT];
const SELECTED: &[&str] = &[COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT];

/// One request: what was asked and for which word.
#[derive(Debug, Clone)]
struct Asked {
    ticket: u64,
    id: RequestId,
    trigger: CompletionTrigger,
    version: u64,
    offset: usize,
    /// The word's start when asked.
    start: usize,
    /// The word's text when asked (`start..offset`).
    prefix: String,
}

struct Armed {
    trigger: CompletionTrigger,
    _timer: Task<()>,
}

struct Requested {
    asked: Asked,
    /// The word's start, mapped through the edits since.
    start: usize,
    /// A stale reply was already dropped and asked again once.
    retried: bool,
    // ## m5-t38-completion
    /// An explicit invoke's "Loading suggestions…" timer ([`LOADING_DELAY`]).
    _loading: Option<Task<()>>,
}

pub(crate) struct Open {
    pub(crate) items: Arc<[PopupItem]>,
    prepared: Arc<[Prepared]>,
    /// The reply (its version and replace range, for the accept's mapping).
    resp_version: u64,
    replace: Range<usize>,
    is_incomplete: bool,
    /// `ValidFor::Version`: a changed prefix asks again in the background (as an incomplete
    /// list does); the cached items keep showing meanwhile.
    version_only: bool,
    /// The word's start, in the current text.
    pub(crate) start: usize,
    /// What first asked for the list (its refreshes ask the same way).
    trigger: CompletionTrigger,
    /// The prefix the items were asked for.
    asked_prefix: String,
    /// The prefix the matches were computed for.
    prefix: String,
    pub(crate) matches: Vec<Matched>,
    /// Index into `matches`.
    pub(crate) selected: Option<usize>,
    /// The user moved the selection (it then sticks to its item while refiltering).
    by_user: bool,
    /// R-M5-61: when the accept guard started (the popup first drawn, or the selected item or
    /// its row changed under the key). For [`REST`] after it, accept is *disabled*, so Enter and
    /// Tab fall through to the editor; it never swallows a key.
    guard_from: Option<Instant>,
    pub(crate) placement: Option<Placement>,
    /// A frame drew the popup (the measuring frame does not).
    visible: bool,
    pub(crate) list: popup::ListScroll,
    /// The detail pane is on screen. Once shown it stays while the popup is open and its
    /// content follows the selection (no width jump on ↓/↑; only its first appearance waits
    /// [`REST`]).
    pane: bool,
    rest: Option<Task<()>>,
    /// The count and the selected item last announced (only a change is said again).
    said: Option<(usize, Option<ItemKey>)>,
    /// A background request (an incomplete list, a shorter prefix, an explicit refresh).
    pending: Option<Asked>,
    refresh: Option<Task<()>>,
    // ## m5-t38-completion
    /// The one row shown instead of items (`items` is then empty).
    pub(crate) notice: Option<CompletionNotice>,
    /// The notice's timer: the hold before it closes, or the next ask while names load.
    hold: Option<Task<()>>,
    /// How often the names were asked again while loading.
    loading_tries: u8,
    // ## m5-t38-fr1 (I2)
    /// "Loading suggestions…"'s overall deadline ([`LOADING_LIMIT`]), kept while it shows.
    deadline: Option<Task<()>>,
}

/// An item's identity across answers: two items are the same suggestion when their label,
/// kind, detail and inserted text agree (two `id` columns of different tables differ by their
/// detail and insertion). Within one answer items are told apart by their index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemKey {
    label: SharedString,
    kind: super::ItemKind,
    detail: Option<SharedString>,
    insert: SharedString,
}

impl ItemKey {
    fn of(item: &PopupItem) -> ItemKey {
        ItemKey {
            label: item.label.clone(),
            kind: item.kind,
            detail: item.detail.clone(),
            insert: item.insert.text.clone(),
        }
    }
}

impl Open {
    /// The selected item's index in `items`.
    fn selected_item(&self) -> Option<usize> {
        self.selected.map(|i| self.matches[i].index)
    }

    /// The selected item's identity and row.
    fn selected_key(&self) -> Option<(ItemKey, usize)> {
        let i = self.selected?;
        Some((ItemKey::of(&self.items[self.matches[i].index]), i))
    }

    /// The accept guard holds at `now` (R-M5-61).
    fn guarded(&self, now: Instant) -> bool {
        self.guard_from
            .is_some_and(|t| now.saturating_duration_since(t) < REST)
    }
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Armed(Armed),
    Requested(Requested),
    Open(Box<Open>),
}

/// The editor's completion state (P11: one struct per module in `EditorView`).
#[derive(Default)]
pub(crate) struct CompletionState {
    phase: Phase,
    ticket: u64,
    /// The contexts the host was last told.
    told: &'static [&'static str],
    /// An accept is committing: its own commit is not a dismissal.
    accepting: bool,
    /// The last announcement while open.
    said: SharedString,
    pub(crate) bottom: Option<PopupBottom>,
}

impl std::fmt::Debug for CompletionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let phase = match &self.phase {
            Phase::Idle => "Idle",
            Phase::Armed(_) => "Armed",
            Phase::Requested(_) => "Requested",
            Phase::Open(_) => "Open",
        };
        f.debug_struct("CompletionState")
            .field("phase", &phase)
            .field("ticket", &self.ticket)
            .finish_non_exhaustive()
    }
}

impl CompletionState {
    pub(crate) fn open(&self) -> Option<&Open> {
        match &self.phase {
            Phase::Open(o) => Some(o),
            _ => None,
        }
    }

    fn open_mut(&mut self) -> Option<&mut Open> {
        match &mut self.phase {
            Phase::Open(o) => Some(o),
            _ => None,
        }
    }
}

// ---- reading the text ------------------------------------------------------------------------

fn now(cx: &App) -> Instant {
    cx.background_executor().now()
}

fn is_word(c: char) -> bool {
    char_class(c) == CharClass::Ident
}

/// The start of the word that ends at `caret` (word characters, after an optional opening
/// quote of the service's).
fn word_start(v: &EditorView, caret: usize, openers: &[char]) -> usize {
    let buf = v.model.buffer();
    let from = buf.snap(caret.saturating_sub(WORD_REACH), Bias::After);
    let head = buf.slice(from..caret);
    let mut start = caret;
    for (i, c) in head.char_indices().rev() {
        if is_word(c) {
            start = from + i;
        } else {
            if openers.contains(&c) {
                start = from + i;
            }
            break;
        }
    }
    start
}

/// The end of the word that starts at or before `caret` (Tab replaces up to it).
fn word_end(v: &EditorView, caret: usize) -> usize {
    let buf = v.model.buffer();
    let to = buf.snap((caret + WORD_REACH).min(buf.len_bytes()), Bias::Before);
    let tail = buf.slice(caret..to);
    let mut end = caret;
    for (i, c) in tail.char_indices() {
        if !is_word(c) {
            break;
        }
        end = caret + i + c.len_utf8();
    }
    end
}

/// The word at the main caret: `(start, caret)`; `None` with a selection.
fn word_at(v: &EditorView) -> Option<(usize, usize)> {
    let main = v.model.selection().main();
    if !main.is_empty() {
        return None;
    }
    let caret = main.head;
    let openers = v.service.completion_triggers(v.doc).word_openers;
    Some((word_start(v, caret, openers), caret))
}

fn text(v: &EditorView, r: Range<usize>) -> String {
    v.model.buffer().slice(r).into_owned()
}

/// Every caret is collapsed and has the main caret's prefix (UI-EDIT-16 step 2: never with
/// diverging multi-cursor prefixes).
fn carets_agree(v: &EditorView) -> bool {
    let sel = v.model.selection();
    if sel.ranges().len() == 1 {
        return sel.main().is_empty();
    }
    let openers = v.service.completion_triggers(v.doc).word_openers;
    let prefix_at = |r: &SelectionRange| {
        let s = word_start(v, r.head, openers);
        text(v, s..r.head)
    };
    let main = prefix_at(sel.main());
    sel.ranges()
        .iter()
        .all(|r| r.is_empty() && prefix_at(r) == main)
}

/// Whether completion may activate now (`explicit`: `editor.complete`).
fn may_ask(v: &EditorView, explicit: bool) -> bool {
    if v.config.read_only || v.ime.is_composing() || !carets_agree(v) {
        return false;
    }
    if explicit {
        return true;
    }
    let caret = v.model.selection().main().head;
    let in_literal = crate::commands::words(v).in_string_or_comment(caret) == Some(true);
    !in_literal || v.service.completes_in_literal(v.doc, caret)
}

// ---- the key contexts ------------------------------------------------------------------------

/// The key contexts the popup adds over `Editor` now.
pub(crate) fn key_contexts(v: &EditorView) -> &'static [&'static str] {
    match v.completion.open() {
        Some(o) if o.selected.is_some() => SELECTED,
        Some(_) => OPEN,
        None => &[],
    }
}

/// Tells the host when the contexts changed.
fn sync_contexts(v: &mut EditorView, cx: &mut Context<EditorView>) {
    let now = key_contexts(v);
    if now != v.completion.told {
        v.completion.told = now;
        cx.emit(EditorEvent::KeyContextsChanged);
    }
}

/// Whether the popup's command `id` runs at `now` (`None`: not one of the popup's).
pub(crate) fn enabled(v: &EditorView, id: &str, now: Instant) -> Option<bool> {
    let open = v.completion.open();
    Some(match id {
        "editor.complete" => !v.config.read_only,
        // m-1: only while drawn (a popup that cannot be placed is closed).
        "editor.complete_dismiss" => open.is_some_and(|o| o.placement.is_some()),
        // ## m5-t38-fr1 (I1): a notice has no row to select, so ↑/↓ keep their editor
        // meaning (the caret moves, and the notice closes).
        "editor.complete_select_next" | "editor.complete_select_prev" => {
            open.is_some_and(|o| o.placement.is_some() && o.notice.is_none())
        }
        // Only once drawn, and not while the accept guard holds (R-M5-61): before the user saw
        // the list, or right after the selected item moved under the key, Enter and Tab keep
        // their editor meaning through the dispatcher's fall-through.
        "editor.complete_accept" | "editor.complete_accept_replace" => open.is_some_and(|o| {
            o.selected.is_some() && o.placement.is_some() && o.visible && !o.guarded(now)
        }),
        _ => return None,
    })
}

// ---- requests --------------------------------------------------------------------------------

/// Cancels the request in flight (its reply is dropped by its ticket anyway).
fn cancel_inflight(v: &mut EditorView) {
    let id = match &mut v.completion.phase {
        Phase::Requested(r) => Some(r.asked.id),
        Phase::Open(o) => {
            o.refresh = None;
            o.pending.take().map(|a| a.id)
        }
        _ => None,
    };
    if let Some(id) = id {
        v.service.cancel(v.doc, id);
    }
}

/// Closes the popup (and drops any request or timer).
pub(crate) fn close(v: &mut EditorView, cx: &mut Context<EditorView>) {
    if matches!(v.completion.phase, Phase::Idle) {
        return;
    }
    cancel_inflight(v);
    let was_open = v.completion.open().is_some();
    v.completion.phase = Phase::Idle;
    sync_contexts(v, cx);
    if was_open {
        cx.notify();
    }
}

/// Asks the service at the main caret. An open popup keeps showing while the answer comes (a
/// background refresh).
fn request(
    v: &mut EditorView,
    trigger: CompletionTrigger,
    retried: bool,
    cx: &mut Context<EditorView>,
) {
    let Some((start, caret)) = word_at(v) else {
        close(v, cx);
        return;
    };
    cancel_inflight(v);
    v.completion.ticket += 1;
    let ticket = v.completion.ticket;
    let version = v.model.version();
    let req = CompletionRequest {
        doc: v.doc,
        version,
        offset: caret,
        trigger,
    };
    let weak = cx.entity().downgrade();
    // The service replies from a later foreground task (the seam's rule); deferring keeps a
    // service that breaks it from updating the editor inside its own update.
    let reply: super::CompletionReply = Box::new(move |resp, cx: &mut App| {
        cx.defer(move |cx| {
            let _ = weak.update(cx, |v, cx| on_reply(v, ticket, resp, cx));
        });
    });
    let id = v.service.request_completion(req, reply, cx);
    let asked = Asked {
        ticket,
        id,
        trigger,
        version,
        offset: caret,
        start,
        prefix: text(v, start..caret),
    };
    if id == RequestId::NONE {
        // Declined: nothing will come.
        if v.completion.open().is_none() {
            v.completion.phase = Phase::Idle;
        }
        // ## m5-t38-fr1 (I2): "Loading suggestions…" waits for nothing now.
        let loading = v
            .completion
            .open()
            .is_some_and(|o| o.notice == Some(CompletionNotice::Loading));
        if loading {
            show_notice(v, &asked, start, CompletionNotice::Empty, None, cx);
            return;
        }
        sync_contexts(v, cx);
        return;
    }
    // ## m5-t38-completion: an explicit invoke says "Loading suggestions…" when nothing came
    // within LOADING_DELAY (UI-EDIT-16 step 3).
    let loading =
        (trigger == CompletionTrigger::Invoked && v.completion.open().is_none()).then(|| {
            let timer = cx.background_executor().timer(LOADING_DELAY);
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |v, cx| loading_shows(v, ticket, cx));
            })
        });
    match &mut v.completion.phase {
        Phase::Open(o) => o.pending = Some(asked),
        phase => {
            *phase = Phase::Requested(Requested {
                asked,
                start,
                retried,
                _loading: loading,
            })
        }
    }
    sync_contexts(v, cx);
}

// ## m5-t38-completion
/// The explicit request `ticket` has no answer after [`LOADING_DELAY`]: "Loading suggestions…"
/// shows while it is still in flight.
fn loading_shows(v: &mut EditorView, ticket: u64, cx: &mut Context<EditorView>) {
    let asked = match &v.completion.phase {
        Phase::Requested(r) if r.asked.ticket == ticket => r.asked.clone(),
        _ => return,
    };
    let Some((start, _)) = word_at(v) else {
        return;
    };
    show_notice(
        v,
        &asked,
        start,
        CompletionNotice::Loading,
        Some(asked.clone()),
        cx,
    );
}

// ## m5-t38-fr1 (I2)
/// "Loading suggestions…" reached [`LOADING_LIMIT`]: the request in flight is dropped and the
/// popup says "No suggestions" (then closes after [`NOTICE_HOLD`]).
fn loading_ends(v: &mut EditorView, cx: &mut Context<EditorView>) {
    let Some(o) = v
        .completion
        .open()
        .filter(|o| o.notice == Some(CompletionNotice::Loading))
    else {
        return;
    };
    let asked = asked_of(o, v.model.selection().main().head);
    let start = o.start;
    cancel_inflight(v);
    show_notice(v, &asked, start, CompletionNotice::Empty, None, cx);
}

/// What `o` was asked for, as a request that is no longer in flight.
fn asked_of(o: &Open, caret: usize) -> Asked {
    Asked {
        ticket: 0,
        id: RequestId::NONE,
        trigger: o.trigger,
        version: o.resp_version,
        offset: caret,
        start: o.start,
        prefix: o.asked_prefix.clone(),
    }
}

/// Shows `notice` in place of items (explicit requests only): the popup opens, or the one on
/// screen keeps its place (R-DF-8). `pending`: the request still in flight. "Loading…" asks
/// again every [`LOADING_RETRY`] while names load (an answer, not a pending request, said
/// so), at most [`LOADING_TRIES`] times; the other notices close after [`NOTICE_HOLD`].
fn show_notice(
    v: &mut EditorView,
    asked: &Asked,
    start: usize,
    notice: CompletionNotice,
    pending: Option<Asked>,
    cx: &mut Context<EditorView>,
) {
    let carried = v.completion.open_mut().map(|o| {
        (
            o.placement.take(),
            o.visible,
            o.list.clone(),
            o.loading_tries,
            // ## m5-t38-fr1 (I2): a Loading notice keeps the deadline it started with.
            o.deadline
                .take()
                .filter(|_| o.notice == Some(CompletionNotice::Loading)),
        )
    });
    let (placement, visible, list, tries, deadline) =
        carried.unwrap_or((None, false, popup::ListScroll::default(), 0, None));
    let answered_loading = notice == CompletionNotice::Loading && pending.is_none();
    let (notice, tries) = if answered_loading && tries >= LOADING_TRIES {
        (CompletionNotice::Empty, tries)
    } else if answered_loading {
        (notice, tries + 1)
    } else {
        (notice, tries)
    };
    let caret = v.model.selection().main().head.max(start);
    let open = Open {
        items: Arc::from([]),
        prepared: Arc::from([]),
        resp_version: v.model.version(),
        replace: start..start,
        is_incomplete: false,
        version_only: true,
        start,
        asked_prefix: asked.prefix.clone(),
        trigger: asked.trigger,
        prefix: text(v, start..caret),
        matches: Vec::new(),
        selected: None,
        by_user: false,
        guard_from: None,
        placement,
        visible,
        list,
        pane: false,
        rest: None,
        said: None,
        pending,
        refresh: None,
        notice: Some(notice),
        hold: None,
        loading_tries: tries,
        deadline: None,
    };
    v.completion.phase = Phase::Open(Box::new(open));
    let trigger = asked.trigger;
    // ## m5-t38-fr1 (I2): "Loading suggestions…" ends after LOADING_LIMIT, whatever happens.
    let deadline = if notice == CompletionNotice::Loading {
        deadline.or_else(|| {
            let timer = cx.background_executor().timer(LOADING_LIMIT);
            Some(cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, loading_ends);
            }))
        })
    } else {
        None
    };
    let hold = if notice == CompletionNotice::Loading {
        // Names load: ask again (a request in flight answers first, when there is one).
        answered_loading.then(|| {
            let timer = cx.background_executor().timer(LOADING_RETRY);
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |v, cx| {
                    let still = v.completion.open().is_some_and(|o| {
                        o.notice == Some(CompletionNotice::Loading) && o.pending.is_none()
                    });
                    if still {
                        request(v, trigger, true, cx);
                    }
                });
            })
        })
    } else {
        let timer = cx.background_executor().timer(NOTICE_HOLD);
        Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |v, cx| {
                if v.completion
                    .open()
                    .is_some_and(|o| o.notice == Some(notice))
                {
                    close(v, cx);
                }
            });
        }))
    };
    if let Some(o) = v.completion.open_mut() {
        o.hold = hold;
        o.deadline = deadline;
    }
    let said = crate::commands::message(cx, notice.message_id(), &[]);
    if v.completion.said != said {
        v.completion.said = said.clone();
        v.announce(said, cx);
    }
    sync_contexts(v, cx);
    cx.notify();
}

/// Arms the activation timer (every keystroke re-arms it).
fn arm(v: &mut EditorView, trigger: CompletionTrigger, cx: &mut Context<EditorView>) {
    let timer = cx.background_executor().timer(ACTIVATION_DELAY);
    let task = cx.spawn(async move |this, cx| {
        timer.await;
        let _ = this.update(cx, |v, cx| {
            if let Phase::Armed(a) = &v.completion.phase {
                let trigger = a.trigger;
                v.completion.phase = Phase::Idle;
                if may_ask(v, false) {
                    request(v, trigger, false, cx);
                }
            }
        });
    });
    v.completion.phase = Phase::Armed(Armed {
        trigger,
        _timer: task,
    });
}

/// `editor.complete`: asks at once, even with an empty prefix.
pub(crate) fn invoke(v: &mut EditorView, cx: &mut Context<EditorView>) {
    if !may_ask(v, true) {
        return;
    }
    if matches!(v.completion.phase, Phase::Armed(_)) {
        v.completion.phase = Phase::Idle;
    }
    // ## m5-t38-fr1 (M2): a re-invoke under a notice drops its hold: the popup says
    // "Loading suggestions…" for the new request (with its own deadline) until it answers.
    let notice = v.completion.open().is_some_and(|o| o.notice.is_some());
    request(v, CompletionTrigger::Invoked, false, cx);
    if notice
        && let Some(o) = v.completion.open()
        && o.notice.is_some()
        && let Some(asked) = o.pending.clone()
    {
        let start = o.start;
        // ## m5-t38-fr2 (N2): the new request's own deadline and re-ask count, never the
        // old Loading's.
        if let Some(o) = v.completion.open_mut() {
            o.deadline = None;
            o.loading_tries = 0;
        }
        show_notice(
            v,
            &asked.clone(),
            start,
            CompletionNotice::Loading,
            Some(asked),
            cx,
        );
    }
}

/// The text `typed` was just inserted by plain typing (not an IME composition): arms or asks.
pub(crate) fn after_typed(v: &mut EditorView, typed: &str, cx: &mut Context<EditorView>) {
    if matches!(v.completion.phase, Phase::Open(_) | Phase::Requested(_)) {
        return;
    }
    let Some(c) = typed.chars().last() else {
        return;
    };
    let triggers = v.service.completion_triggers(v.doc);
    let caret = v.model.selection().main().head;
    if triggers.chars.contains(&c) {
        // After a word or a closing quote only (`u.`, `"Users".`).
        let typed_at = caret.saturating_sub(c.len_utf8());
        let from = v
            .model
            .buffer()
            .snap(typed_at.saturating_sub(4), Bias::After);
        let after_name = text(v, from..typed_at)
            .chars()
            .last()
            .is_some_and(|p| is_word(p) || matches!(p, '"' | '`' | ']'));
        v.completion.phase = Phase::Idle;
        if after_name && may_ask(v, false) {
            request(v, CompletionTrigger::TriggerChar(c), false, cx);
        }
        return;
    }
    let word = typed
        .chars()
        .all(|c| is_word(c) || triggers.word_openers.contains(&c));
    if word {
        if v.config.completion.auto_popup && may_ask(v, false) {
            arm(v, CompletionTrigger::Typed(c), cx);
        }
        return;
    }
    if c == ' ' && v.config.completion.after_words && !triggers.after_words.is_empty() {
        let before = caret.saturating_sub(1);
        let start = word_start(v, before, &[]);
        let word = text(v, start..before);
        if triggers
            .after_words
            .iter()
            .any(|w| w.eq_ignore_ascii_case(&word))
            && may_ask(v, false)
        {
            arm(v, CompletionTrigger::TriggerChar(' '), cx);
        }
    }
}

/// Whether every edit since `asked` only extended its word with word characters at its end.
fn extends_since(v: &EditorView, asked: &Asked) -> bool {
    let Some(descs) = v.model.changelog().descs_since(asked.version) else {
        return false;
    };
    let mut end = asked.offset;
    for d in descs {
        for (old, new) in d.replaced() {
            if !old.is_empty() || old.start != end {
                return false;
            }
            end = new.end;
        }
    }
    let Some((start, caret)) = word_at(v) else {
        return false;
    };
    start == asked.start && caret == end && text(v, asked.offset..end).chars().all(is_word)
}

/// A reply landed.
fn on_reply(
    v: &mut EditorView,
    ticket: u64,
    resp: CompletionResponse,
    cx: &mut Context<EditorView>,
) {
    let (asked, retried) = match &mut v.completion.phase {
        Phase::Requested(r) if r.asked.ticket == ticket => (r.asked.clone(), r.retried),
        Phase::Open(o) if o.pending.as_ref().is_some_and(|a| a.ticket == ticket) => {
            (o.pending.take().expect("checked"), true)
        }
        _ => return,
    };
    let current = v.model.version();
    let fresh = resp.version == current
        || (resp.valid_for == ValidFor::WordExtension
            && resp.version == asked.version
            && extends_since(v, &asked));
    if !fresh {
        // UI-EDIT-16 step 6: dropped, and asked again once.
        let ask_again = !retried && word_at(v).is_some() && may_ask(v, false);
        // ## m5-t38-completion: "Loading suggestions…" waits for an answer, so it asks again.
        let loading = v
            .completion
            .open()
            .is_some_and(|o| o.notice == Some(CompletionNotice::Loading));
        if v.completion.open().is_none() {
            v.completion.phase = Phase::Idle;
            if ask_again {
                request(v, asked.trigger, true, cx);
            }
        } else if loading && word_at(v).is_some() {
            request(v, asked.trigger, true, cx);
        }
        sync_contexts(v, cx);
        return;
    }
    let Some((start, caret)) = word_at(v) else {
        close(v, cx);
        return;
    };
    // ## m5-t38-completion (UI-EDIT-16 step 4): an empty answer to an explicit invoke says why
    // (an open list's background answer, or an automatic one, closes it as before).
    if resp.items.is_empty() {
        let showing = v.completion.open().map(|o| o.notice.is_some());
        if asked.trigger == CompletionTrigger::Invoked && showing != Some(false) {
            let notice = resp.notice.unwrap_or(CompletionNotice::Empty);
            show_notice(v, &asked, start, notice, None, cx);
        } else {
            close(v, cx);
        }
        return;
    }
    let replace = resp.replace.clone();
    if replace.start != start || replace.start > caret {
        // The reply names another word than the one at the caret: nothing to refilter.
        if v.completion.open().is_none() {
            v.completion.phase = Phase::Idle;
        }
        sync_contexts(v, cx);
        return;
    }
    let items: Arc<[PopupItem]> = if resp.items.len() > MAX_ITEMS {
        Arc::from(&resp.items[..MAX_ITEMS])
    } else {
        resp.items.clone()
    };
    if items.is_empty() {
        close(v, cx);
        return;
    }
    let prepared: Arc<[Prepared]> = items.iter().map(Prepared::new).collect();
    let was_notice = v.completion.open().is_some_and(|o| o.notice.is_some());
    // A background answer replaces a list on screen: it keeps the place (R-DF-8), the scroll,
    // the detail pane, the guard and what was said, and the selection the user made (by the
    // item's identity, I-2) or the one shown (to compare rows for the guard).
    let carried = v.completion.open_mut().map(|o| Carried {
        placement: o.placement.take(),
        visible: o.visible,
        list: o.list.clone(),
        pane: o.pane,
        guard_from: o.guard_from,
        said: o.said.take(),
        shown: o.selected_key(),
        by_user: o.by_user,
        trigger: o.trigger,
    });
    // ## m5-t38-fr1 (M1): an answer that replaces a notice opens the list: a first answer.
    let refresh = carried.is_some() && !was_notice;
    let c = carried.unwrap_or(Carried {
        placement: None,
        visible: false,
        list: popup::ListScroll::default(),
        pane: false,
        guard_from: None,
        said: None,
        shown: None,
        by_user: false,
        trigger: asked.trigger,
    });
    let open = Open {
        items,
        prepared,
        resp_version: resp.version,
        replace,
        is_incomplete: resp.is_incomplete,
        version_only: resp.valid_for == ValidFor::Version,
        start,
        asked_prefix: asked.prefix.clone(),
        trigger: c.trigger,
        prefix: String::new(),
        matches: Vec::new(),
        selected: None,
        by_user: c.by_user,
        guard_from: c.guard_from,
        placement: c.placement,
        visible: c.visible,
        list: c.list,
        pane: c.pane,
        rest: None,
        said: c.said,
        pending: None,
        refresh: None,
        // ## m5-t38-completion
        notice: None,
        hold: None,
        loading_tries: 0,
        deadline: None,
    };
    v.completion.phase = Phase::Open(Box::new(open));
    let why = if refresh {
        Why::NewAnswer(c.shown)
    } else {
        Why::FirstAnswer
    };
    refilter(v, why, cx);
}

/// Why the list is matched again.
enum Why {
    /// The prefix changed (same answer: items are told apart by index).
    Typing,
    /// The first answer opens the list.
    FirstAnswer,
    /// A background answer replaced the list on screen; the selection that was shown (its
    /// identity and row).
    NewAnswer(Option<(ItemKey, usize)>),
}

/// What a background answer takes over from the list on screen.
struct Carried {
    placement: Option<Placement>,
    visible: bool,
    list: popup::ListScroll,
    pane: bool,
    guard_from: Option<Instant>,
    said: Option<(usize, Option<ItemKey>)>,
    shown: Option<(ItemKey, usize)>,
    by_user: bool,
    trigger: CompletionTrigger,
}

// ---- open ------------------------------------------------------------------------------------

/// Matches the items against the prefix at the caret again, keeps or sets the selection,
/// stamps the accept guard when the selected item or its row moved under the key (R-M5-61),
/// and asks again in the background when the cached items no longer answer the prefix.
fn refilter(v: &mut EditorView, why: Why, cx: &mut Context<EditorView>) {
    let Some((start, caret)) = word_at(v) else {
        close(v, cx);
        return;
    };
    let prefix = text(v, start..caret);
    let at = now(cx);
    let outcome = {
        let Some(o) = v.completion.open_mut() else {
            return;
        };
        let matches = if start == o.start {
            matcher::filter(&o.items, &o.prepared, &prefix)
        } else {
            Vec::new()
        };
        if matches.is_empty() {
            None
        } else {
            // What was shown before: within this answer by index, across answers by identity.
            let (shown, kept) = match &why {
                Why::Typing => (
                    o.selected_key(),
                    if o.by_user { o.selected_item() } else { None },
                ),
                Why::FirstAnswer => (None, None),
                Why::NewAnswer(shown) => {
                    let kept = shown
                        .as_ref()
                        .filter(|_| o.by_user)
                        .and_then(|(key, _)| o.items.iter().position(|it| ItemKey::of(it) == *key));
                    (shown.clone(), kept)
                }
            };
            // I-4: a typed prefix (or an explicit invoke) before the service may preselect.
            let may_preselect = !prefix.is_empty() || o.trigger == CompletionTrigger::Invoked;
            o.selected = match kept {
                Some(ix) => matches.iter().position(|m| m.index == ix),
                None if o.by_user => None,
                None => preselected(&o.items, &matches, may_preselect),
            };
            if o.selected.is_none() {
                o.by_user = false;
            }
            o.matches = matches;
            let now_shown = o.selected_key();
            // R-M5-61: the selected item's identity or row changed under the key while the
            // list is on screen: accept is off for REST. An identical answer, or a refilter
            // that keeps the selected row in place, changes nothing.
            if o.visible && now_shown.is_some() && now_shown != shown {
                o.guard_from = Some(at);
            }
            if now_shown.is_some()
                && now_shown != shown
                && let Some(sel) = o.selected
            {
                o.list.reveal(popup::row_of(&o.matches, sel));
            }
            // The prefix no longer extends the one the items were asked for (a Backspace, a
            // caret moved back), or the list is incomplete or valid for its version only: ask
            // again in the background (the popup keeps showing what still matches).
            let grew_past = !prefix.starts_with(o.asked_prefix.as_str());
            let prefix_changed = o.prefix != prefix;
            o.prefix = prefix;
            let refresh = matches!(why, Why::Typing)
                && o.pending.is_none()
                && (grew_past || ((o.is_incomplete || o.version_only) && prefix_changed));
            Some((now_shown != shown, refresh, !grew_past))
        }
    };
    let Some((selection_moved, refresh, debounce)) = outcome else {
        // ## m5-t38-completion (UI-EDIT-16 step 4): an explicit invoke whose first answer
        // holds nothing for the word at the caret says "No suggestions".
        let explicit = v
            .completion
            .open()
            .filter(|o| matches!(why, Why::FirstAnswer) && o.trigger == CompletionTrigger::Invoked);
        if let Some(o) = explicit {
            let mut asked = asked_of(o, caret);
            asked.start = start;
            show_notice(v, &asked, start, CompletionNotice::Empty, None, cx);
            return;
        }
        close(v, cx);
        return;
    };
    if selection_moved {
        restart_rest(v, cx);
    }
    announce(v, cx);
    if refresh {
        schedule_refresh(v, debounce, cx);
    }
    sync_contexts(v, cx);
    cx.notify();
}

/// The first match, when the service preselected it, it matches by Prefix or better
/// (UI-EDIT-16 step 4; a fuzzy-only match never takes Enter), and something was typed or the
/// user asked (I-4: an auto-open after `FROM ` selects nothing, so Enter stays a newline).
fn preselected(items: &[PopupItem], matches: &[Matched], allowed: bool) -> Option<usize> {
    let first = matches.first()?;
    (allowed && items[first.index].preselect && first.tier <= MatchTier::Prefix).then_some(0)
}

/// Asks again in the background, at once or after [`INCOMPLETE_DEBOUNCE`].
fn schedule_refresh(v: &mut EditorView, debounce: bool, cx: &mut Context<EditorView>) {
    // Asked as the list was first asked (a refresh is no new invocation by the user).
    let Some(trigger) = v.completion.open().map(|o| o.trigger) else {
        return;
    };
    if !debounce {
        request(v, trigger, true, cx);
        return;
    }
    let timer = cx.background_executor().timer(INCOMPLETE_DEBOUNCE);
    let task = cx.spawn(async move |this, cx| {
        timer.await;
        let _ = this.update(cx, |v, cx| {
            if v.completion.open().is_some_and(|o| o.pending.is_none()) {
                request(v, trigger, true, cx);
            }
        });
    });
    if let Some(o) = v.completion.open_mut() {
        o.refresh = Some(task);
    }
}

/// The detail pane shows after the selection rests [`REST`].
fn restart_rest(v: &mut EditorView, cx: &mut Context<EditorView>) {
    let Some(o) = v.completion.open_mut() else {
        return;
    };
    // I-1: once on screen the pane stays and its content follows the selection at once; no
    // width jump on ↓/↑ (held or not), on typing or on a background answer (R-DF-8).
    if o.pane || o.selected.is_none() {
        return;
    }
    // Its first appearance waits for the selection to rest.
    let timer = cx.background_executor().timer(REST);
    o.rest = Some(cx.spawn(async move |this, cx| {
        timer.await;
        let _ = this.update(cx, |v, cx| {
            if let Some(o) = v.completion.open_mut()
                && o.selected.is_some()
            {
                o.pane = true;
                cx.notify();
            }
        });
    }));
}

/// "8 suggestions, full_name selected" (polite), only when the count or the selected item
/// changed since it was last said (m-6).
fn announce(v: &mut EditorView, cx: &mut Context<EditorView>) {
    let Some(o) = v.completion.open_mut() else {
        return;
    };
    let count = o.matches.len();
    let now = Some((count, o.selected_key().map(|(k, _)| k)));
    if o.said == now {
        return;
    }
    o.said = now;
    let Some(o) = v.completion.open() else {
        return;
    };
    let n = ("n", UiArg::Count(count as u64));
    let said = match o.selected {
        Some(i) => crate::commands::message(
            cx,
            "hv-compl-announce",
            &[
                n,
                (
                    "item",
                    UiArg::Text(o.items[o.matches[i].index].label.clone()),
                ),
            ],
        ),
        None => crate::commands::message(cx, "hv-compl-announce-none", &[n]),
    };
    v.completion.said = said.clone();
    v.announce(said, cx);
}

/// A commit landed (any: typing, a move, an undo, a program edit).
pub(crate) fn on_commit(
    v: &mut EditorView,
    committed: &Committed,
    event: UserEvent,
    text_changed: bool,
    cx: &mut Context<EditorView>,
) {
    if v.completion.accepting {
        return;
    }
    match &v.completion.phase {
        Phase::Idle => return,
        // Typing re-arms (`after_typed` runs after this); anything else disarms.
        Phase::Armed(_) => {
            v.completion.phase = Phase::Idle;
            return;
        }
        Phase::Requested(_) | Phase::Open(_) => {}
    }
    let typing = matches!(
        event,
        UserEvent::InputType | UserEvent::DeleteBackward | UserEvent::DeleteForward
    );
    let moving = matches!(
        event,
        UserEvent::Move | UserEvent::Select | UserEvent::SelectPointer
    );
    if (text_changed && !typing) || (!text_changed && !(moving || typing)) {
        close(v, cx);
        return;
    }
    let start = match &v.completion.phase {
        Phase::Requested(r) => r.start,
        Phase::Open(o) => o.start,
        _ => return,
    };
    let start = if text_changed {
        committed.desc.map_pos(start, Bias::Before, MapMode::Simple)
    } else {
        Some(start)
    };
    let Some(start) = start else {
        close(v, cx);
        return;
    };
    match word_at(v) {
        Some((s, _)) if s == start => {}
        _ => {
            close(v, cx);
            return;
        }
    }
    let open = match &mut v.completion.phase {
        Phase::Requested(r) => {
            r.start = start;
            false
        }
        Phase::Open(o) => {
            o.start = start;
            true
        }
        _ => false,
    };
    if open {
        refilter(v, Why::Typing, cx);
    }
}

// ---- commands --------------------------------------------------------------------------------

/// `editor.complete_select_next` (`back`: `_prev`): moves the selection, wrapping; with none,
/// ↓ takes the first row and ↑ the last.
pub(crate) fn select_step(v: &mut EditorView, back: bool, cx: &mut Context<EditorView>) {
    let Some(o) = v.completion.open_mut() else {
        return;
    };
    let n = o.matches.len();
    if n == 0 {
        return;
    }
    o.selected = Some(match (o.selected, back) {
        (None, false) => 0,
        (None, true) => n - 1,
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
    });
    o.by_user = true;
    if let Some(sel) = o.selected {
        o.list.reveal(popup::row_of(&o.matches, sel));
    }
    restart_rest(v, cx);
    announce(v, cx);
    sync_contexts(v, cx);
    cx.notify();
}

/// `editor.complete_accept` (`word`: `_accept_replace`, Tab): writes the selected item.
pub(crate) fn accept(v: &mut EditorView, word: bool, cx: &mut Context<EditorView>) {
    let Some(o) = v.completion.open() else {
        return;
    };
    let Some(sel) = o.selected else {
        return;
    };
    // Off (R-M5-61): the dispatcher already let the key through to the editor.
    if enabled(v, "editor.complete_accept", now(cx)) != Some(true) {
        return;
    }
    let item = o.items[o.matches[sel].index].clone();
    accept_item(v, item, word, cx);
}

/// Accepts the item at row `ix` (a click on it).
pub(crate) fn accept_row(v: &mut EditorView, ix: usize, cx: &mut Context<EditorView>) {
    let Some(o) = v.completion.open() else {
        return;
    };
    let Some(m) = o.matches.get(ix) else {
        return;
    };
    let item = o.items[m.index].clone();
    accept_item(v, item, false, cx);
}

/// m-3: an accept that cannot be applied whole closes the popup and says so (the key is not
/// silently eaten with the list still up).
fn not_inserted(v: &mut EditorView, cx: &mut Context<EditorView>) {
    close(v, cx);
    let said = crate::commands::message(cx, "hv-compl-not-inserted", &[]);
    v.announce(said, cx);
}

fn accept_item(v: &mut EditorView, item: PopupItem, word: bool, cx: &mut Context<EditorView>) {
    let Some(o) = v.completion.open() else {
        return;
    };
    let (resp_version, replace, start) = (o.resp_version, o.replace.clone(), o.start);
    let Some((_, caret)) = word_at(v) else {
        close(v, cx);
        return;
    };
    let prefix = text(v, start..caret);
    let log = v.model.changelog();
    let rebase = |r: Range<usize>| match log.rebase(resp_version, r, RangeKind::Content) {
        Rebased::Mapped(r) => Some(r),
        _ => None,
    };
    // Enter replaces the reply's range (its end mapped, grown to the caret); Tab the word.
    let main_end = if word {
        word_end(v, caret)
    } else {
        rebase(replace.end..replace.end).map_or(caret, |r| r.end.max(caret))
    };
    let openers = v.service.completion_triggers(v.doc).word_openers;
    let insert: Arc<str> = Arc::from(item.insert.text.as_ref());
    let caret_in = item
        .insert
        .caret
        .filter(|c| *c <= insert.len() && insert.is_char_boundary(*c))
        .unwrap_or(insert.len());
    let sel = v.model.selection().clone();
    let mut edits: Vec<(Range<usize>, Arc<str>)> = Vec::new();
    // Which ranges of the selection get the item (`Some(start)`).
    let mut at: Vec<Option<usize>> = Vec::with_capacity(sel.ranges().len());
    for (i, r) in sel.ranges().iter().enumerate() {
        let main = i == sel.main_index();
        if !r.is_empty() {
            at.push(None);
            continue;
        }
        let s = word_start(v, r.head, openers);
        if !main && text(v, s..r.head) != prefix {
            at.push(None);
            continue;
        }
        let end = if main {
            main_end
        } else if word {
            word_end(v, r.head)
        } else {
            r.head
        };
        edits.push((s..end, insert.clone()));
        at.push(Some(s));
    }
    for (r, t) in item.insert.additional.iter() {
        // Fail closed: an item whose other edits cannot be placed is not applied in part.
        let Some(r) = rebase(r.clone()) else {
            not_inserted(v, cx);
            return;
        };
        edits.push((r, Arc::from(t.as_ref())));
    }
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let len = v.model.buffer().len_bytes();
    let Ok(changes) = hacivat_text::ChangeSet::from_edits(len, edits.clone()) else {
        not_inserted(v, cx);
        return;
    };
    let desc = changes.desc();
    let ranges: Vec<SelectionRange> = sel
        .ranges()
        .iter()
        .zip(&at)
        .map(|(r, at)| match at {
            Some(s) => {
                let p = desc
                    .map_pos(*s, Bias::Before, MapMode::Simple)
                    .unwrap_or(*s)
                    + caret_in;
                SelectionRange::caret(p)
            }
            None => {
                let a = desc
                    .map_pos(r.anchor, Bias::After, MapMode::Simple)
                    .unwrap_or(0);
                let h = desc
                    .map_pos(r.head, Bias::After, MapMode::Simple)
                    .unwrap_or(0);
                SelectionRange::new(a, h)
            }
        })
        .collect();
    let selection = SelectionSet::normalized(ranges, sel.main_index());
    let again = insert.ends_with('.');
    // The popup closes before its own commit, which then is no dismissal.
    cancel_inflight(v);
    v.completion.phase = Phase::Idle;
    v.completion.accepting = true;
    let done = crate::commands::change(
        v,
        edits,
        Some(selection),
        UserEvent::Command("input.complete"),
        cx,
    );
    v.completion.accepting = false;
    // ## m5-t38-completion: the service may count the item's use (R-M5-15).
    if done {
        v.service.completion_accepted(v.doc, &item);
    }
    sync_contexts(v, cx);
    cx.notify();
    // UI-EDIT-16 step 9: a schema or an alias asks again at once.
    if done && again && may_ask(v, false) {
        request(v, CompletionTrigger::TriggerChar('.'), false, cx);
    }
}

// ---- placement and the view ------------------------------------------------------------------

/// After the element laid the frame out: places an open popup that has no place yet (its side
/// is chosen here, once), and follows its anchor when the text scrolled. Either asks for the
/// next frame, which draws it there.
pub(crate) fn after_layout(v: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    let Some(o) = v.completion.open() else {
        return;
    };
    let Some(layout) = v.layout.as_ref() else {
        return;
    };
    let start = o.start;
    let viewport = window.viewport_size();
    let limit = v
        .completion
        .bottom
        .as_ref()
        .map_or(viewport.height, |f| f(window).min(viewport.height));
    let close_later = |cx: &mut Context<EditorView>| {
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, close);
        });
    };
    // m-1: the word is off the painted rows (scrolled away): nothing to hang the popup on.
    let Some(anchor) = popup::anchor_of(layout, start) else {
        close_later(cx);
        return;
    };
    let code_top = layout.rows().bounds.origin.y;
    let editor_w = layout.rows().bounds.size.width;
    let at = now(cx);
    let Some(o) = v.completion.open_mut() else {
        return;
    };
    // This frame's render drew it (it had a place): from now on it is on screen, and the
    // accept guard starts (R-M5-61: stamped at the drawn frame, not the measuring layout).
    if o.placement.is_some() && !o.visible {
        o.visible = true;
        o.guard_from = Some(at);
    }
    // m-2: no row fits on the kept side: closed rather than drawn over the status bar or above
    // the code area.
    let Some(next) = popup::place(
        o.placement.as_ref(),
        anchor,
        code_top,
        limit,
        viewport,
        editor_w,
    ) else {
        close_later(cx);
        return;
    };
    if o.placement.as_ref() != Some(&next) {
        o.placement = Some(next);
        hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
    }
}

/// What the open popup shows.
pub(crate) fn view(v: &EditorView) -> Option<PopupView> {
    let o = v.completion.open()?;
    let rows = o
        .matches
        .iter()
        .map(|m| {
            let it = &o.items[m.index];
            let same = it.label == it.filter_key;
            PopupRow {
                label: it.label.clone(),
                kind: it.kind,
                tier: m.tier,
                ranges: if same { m.ranges.to_vec() } else { Vec::new() },
                detail: it.detail.clone(),
            }
        })
        .collect();
    Some(PopupView {
        rows,
        selected: o.selected,
        side: o.placement.as_ref().map(|p| p.side),
        pane: o.pane,
        detail: o.selected.filter(|_| o.pane),
        announcement: v.completion.said.clone(),
        // ## m5-t38-completion
        notice: o.notice,
    })
}

/// The anchor's point and side, for the overlay.
pub(crate) fn placed(v: &EditorView) -> Option<(Point<Pixels>, PopupSide, usize, bool)> {
    let p = v.completion.open()?.placement.as_ref()?;
    Some((p.anchor, p.side, p.max_rows, p.detail_fits))
}
