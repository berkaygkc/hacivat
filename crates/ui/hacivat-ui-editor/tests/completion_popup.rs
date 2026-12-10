// ## m5-t07-completion
//! M5 Task 7: the completion popup's lifecycle and filtering (UI-EDIT-16), against a fake
//! `LanguageService`. Typing arms a 100 ms timer, `.` asks at once, the reply opens the popup;
//! typing refilters locally with the tiered matcher (the Turkish-tolerant tier last); a stale
//! reply is applied only while the text only grew the word; preselection comes only from the
//! service (and only for a Prefix-or-better match), so Enter keeps its newline otherwise; the
//! popup sets the `CompletionOpen`/`CompletionSelected` key contexts; an accept is one undo group
//! at every caret sharing the prefix; the popup's side is chosen once at open (R-DF-8), it
//! occludes what is under it, it closes on a blur and on an IME composition, and its first
//! (measuring) frame is followed by a visible one through `frame::request_next_frame`.
//!
//! Keys go through the shipped keymap and the dispatcher's rule (the app's
//! `commands::on_key_down`): a resolved popup command that is off resolves again without the
//! popup's contexts. Time runs on the fake clock only.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, Role,
    SharedString, Styled as _, TestAppContext, VisualTestContext, Window, div, px,
};
use hacivat_text::{ChangeDesc, Snapshot, TokenOracle};
use hacivat_ui::keymaps::load;
use hacivat_ui::l10n::{UiArg, UiText, UiTextProvider};
use hacivat_ui_core::keymap::{
    ContextStack, KeyboardLayoutId, KeymapPlatform, Resolution, parse_chord,
};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::completion::{
    CompletionTriggers, MatchTier, PopupSide, PopupView, option_nodes,
};
use hacivat_ui_editor::{
    COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT, CompletionReply, CompletionRequest,
    CompletionResponse, CompletionTrigger, DecorationSource, DocContext, DocId, EDITOR_CONTEXT,
    EditorConfig, EditorEvent, EditorView, ExecAction, ExecAt, ExecPreview, InvalidateFn, ItemEdit,
    ItemKind, LanguageService, NoTokens, PopupItem, RequestId, StatementSpan, ValidFor,
};
use smallvec::SmallVec;

// ---- the fake service ------------------------------------------------------------------------

/// A language service that answers completion from a fixed item list: at once (from a later
/// foreground task, as the seam requires) or, while `hold` is on, when the test releases it.
#[derive(Default)]
struct Fake {
    items: RefCell<Vec<PopupItem>>,
    text: RefCell<String>,
    asked: RefCell<Vec<CompletionRequest>>,
    held: RefCell<Vec<(CompletionRequest, CompletionReply)>>,
    hold: Cell<bool>,
    cancelled: Cell<u32>,
    next: Cell<u64>,
    /// Answers say more items exist (typing asks again in the background).
    incomplete: Cell<bool>,
    // ## m5-t38-fr1 (named exception: the review's probes)
    /// The notice every answer carries.
    probe_notice: Cell<Option<hacivat_ui_editor::CompletionNotice>>,
    /// From this request on (1-based), requests are declined (`RequestId::NONE`).
    probe_decline_from: Cell<Option<usize>>,
    /// From this request on (1-based), answers hold `probe_items` instead of `items`.
    probe_items_from: Cell<Option<usize>>,
    probe_items: RefCell<Vec<PopupItem>>,
}

impl Fake {
    fn with(items: Vec<PopupItem>) -> Rc<Fake> {
        let f = Rc::new(Fake::default());
        *f.items.borrow_mut() = items;
        f
    }

    fn requests(&self) -> usize {
        self.asked.borrow().len()
    }

    /// The answer to `req`: every item, replacing the word before `req.offset`.
    fn answer(&self, req: &CompletionRequest) -> CompletionResponse {
        let text = self.text.borrow();
        let start = word_start(&text, req.offset);
        // ## m5-t38-fr1: the probes' answers.
        let later = self
            .probe_items_from
            .get()
            .is_some_and(|n| self.requests() >= n);
        let items = if later {
            self.probe_items.borrow().clone()
        } else {
            self.items.borrow().clone()
        };
        CompletionResponse {
            version: req.version,
            items: Arc::from(items),
            replace: start..req.offset,
            valid_for: ValidFor::WordExtension,
            is_incomplete: self.incomplete.get(),
            // ## m5-t38-completion (named exception: the new field)
            notice: self.probe_notice.get(),
        }
    }

    /// Sends the held replies (each as computed for the version it was asked at).
    fn release(&self, answers: Vec<CompletionResponse>, cx: &mut gpui::App) {
        let held = std::mem::take(&mut *self.held.borrow_mut());
        for ((_, reply), resp) in held.into_iter().zip(answers) {
            reply(resp, cx);
        }
    }
}

/// The start of the word that ends at `offset` (letters, digits, `_`, an opening `"`).
fn word_start(text: &str, offset: usize) -> usize {
    let head = &text[..offset];
    let mut start = offset;
    for (i, c) in head.char_indices().rev() {
        if c.is_alphanumeric() || c == '_' {
            start = i;
        } else {
            if c == '"' {
                start = i;
            }
            break;
        }
    }
    start
}

impl LanguageService for Fake {
    fn open(&self, _: DocId, snap: &Snapshot, _: DocContext, _: &mut gpui::App) {
        *self.text.borrow_mut() = snap.buffer.to_string();
    }
    fn set_context(&self, _: DocId, _: DocContext, _: &mut gpui::App) {}
    fn change(&self, _: DocId, snap: &Snapshot, _: &ChangeDesc, _: &mut gpui::App) {
        *self.text.borrow_mut() = snap.buffer.to_string();
    }
    fn close(&self, _: DocId) {}
    fn on_update(&self, _: DocId, _: InvalidateFn) {}
    fn statements(&self, _: DocId, _: u64, _: Range<usize>) -> Arc<[StatementSpan]> {
        Arc::from([])
    }
    fn exec_preview(&self, _: DocId, _: u64, _: &ExecAt, _: ExecAction) -> Option<ExecPreview> {
        None
    }
    fn token_oracle(&self, _: DocId) -> Rc<dyn TokenOracle> {
        Rc::new(NoTokens)
    }
    fn decoration_sources(&self, _: DocId) -> SmallVec<[Rc<dyn DecorationSource>; 2]> {
        SmallVec::new()
    }
    fn completion_triggers(&self, _: DocId) -> CompletionTriggers {
        CompletionTriggers {
            chars: &['.'],
            after_words: &["FROM", "JOIN", "INTO", "UPDATE", "TABLE"],
            word_openers: &['"'],
        }
    }
    fn request_completion(
        &self,
        req: CompletionRequest,
        reply: CompletionReply,
        cx: &mut gpui::App,
    ) -> RequestId {
        self.asked.borrow_mut().push(req);
        // ## m5-t38-fr1: the probe that declines from its n-th request on.
        if self
            .probe_decline_from
            .get()
            .is_some_and(|n| self.requests() >= n)
        {
            drop(reply);
            return RequestId::NONE;
        }
        self.next.set(self.next.get() + 1);
        if self.hold.get() {
            self.held.borrow_mut().push((req, reply));
        } else {
            let resp = self.answer(&req);
            cx.spawn(async move |cx| {
                cx.update(|cx| reply(resp, cx));
            })
            .detach();
        }
        RequestId::new(self.next.get())
    }
    fn cancel(&self, _: DocId, _: RequestId) {
        self.cancelled.set(self.cancelled.get() + 1);
    }
}

fn item(label: &str, preselect: bool) -> PopupItem {
    PopupItem {
        label: SharedString::from(label.to_string()),
        kind: ItemKind::Record,
        detail: Some("table · public".into()),
        insert: ItemEdit {
            text: SharedString::from(label.to_string()),
            caret: None,
            additional: Arc::from([]),
        },
        sort_score: 0,
        preselect,
        filter_key: SharedString::from(label.to_string()),
        tolerant_key: SharedString::from(label.to_string()),
    }
}

fn items(labels: &[&str]) -> Vec<PopupItem> {
    labels.iter().map(|l| item(l, false)).collect()
}

// ---- the host --------------------------------------------------------------------------------

/// What the window holds: an optional band above the editor (the title bar's capsule and the
/// production hairline), the editor in a box, a pane under it that counts presses, and a
/// focusable stop.
struct Host {
    editor: Entity<EditorView>,
    other: FocusHandle,
    top: f32,
    editor_h: f32,
    presses_below: Rc<Cell<u32>>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let presses = self.presses_below.clone();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .debug_selector(|| "chrome-top".to_string())
                    .w(px(800.0))
                    .h(px(self.top)),
            )
            .child(
                div()
                    .w(px(800.0))
                    .h(px(self.editor_h))
                    .child(self.editor.clone()),
            )
            .child(
                div()
                    .id("pane-below")
                    .debug_selector(|| "pane-below".to_string())
                    .w(px(800.0))
                    .h(px(300.0))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        presses.set(presses.get() + 1);
                    }),
            )
            .child(
                div()
                    .id("other")
                    .track_focus(&self.other)
                    .w(px(10.0))
                    .h(px(10.0)),
            )
    }
}

/// The editor and the stop beside it.
type Parts = (Entity<EditorView>, FocusHandle);

struct Opened<'a> {
    editor: Entity<EditorView>,
    other: FocusHandle,
    fake: Rc<Fake>,
    events: Rc<RefCell<Vec<EditorEvent>>>,
    presses_below: Rc<Cell<u32>>,
    vcx: &'a mut VisualTestContext,
}

struct Rig {
    cfg: EditorConfig,
    top: f32,
    editor_h: f32,
    /// The lowest y the popup may reach (the status bar's top), when the host says so.
    bottom: Option<f32>,
}

impl Default for Rig {
    fn default() -> Self {
        Rig {
            cfg: EditorConfig::default(),
            top: 0.0,
            editor_h: 300.0,
            bottom: None,
        }
    }
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
}

/// Delivers the frames the platform would until none is asked for (a settled, idle window).
fn settle(vcx: &mut VisualTestContext) -> usize {
    vcx.run_until_parked();
    let mut delivered = 0;
    while vcx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
        vcx.run_until_parked();
        delivered += 1;
        assert!(delivered < 8, "the window keeps asking for frames");
    }
    delivered
}

fn open_rig<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    caret: usize,
    fake: Rc<Fake>,
    rig: Rig,
) -> Opened<'a> {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    cx.update(|cx| cx.set_global(UiText(Arc::new(Ids))));
    let text = text.to_string();
    let service: Rc<dyn LanguageService> = fake.clone();
    let slot: Rc<RefCell<Option<Parts>>> = Rc::default();
    let out = slot.clone();
    let presses_below: Rc<Cell<u32>> = Rc::default();
    let presses = presses_below.clone();
    let Rig {
        cfg,
        top,
        editor_h,
        bottom,
    } = rig;
    let (_, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            let mut v = EditorView::new(
                DocId(7),
                &text,
                cfg,
                service.clone(),
                Rc::new(|_: &gpui::App| "Console 1".into()),
                window,
                cx,
            );
            if let Some(b) = bottom {
                v.set_popup_bottom(Some(Rc::new(move |_: &Window| px(b))));
            }
            v
        });
        let other = cx.focus_handle();
        *out.borrow_mut() = Some((editor.clone(), other.clone()));
        Host {
            editor,
            other,
            top,
            editor_h,
            presses_below: presses,
        }
    });
    let (editor, other) = slot.borrow().clone().unwrap();
    let events: Rc<RefCell<Vec<EditorEvent>>> = Rc::default();
    let seen = events.clone();
    vcx.update(|_, cx| {
        cx.subscribe(&editor, move |_, ev: &EditorEvent, _| {
            seen.borrow_mut().push(ev.clone());
        })
        .detach();
    });
    vcx.update(|window, _| window.activate_window());
    editor.update_in(vcx, |v, window, cx| {
        let f = v.focus_handle(cx);
        window.focus(&f, cx);
        v.set_doc_context(
            DocContext {
                connected: true,
                ..DocContext::default()
            },
            cx,
        );
        v.select_range(caret..caret, cx);
    });
    draw(vcx);
    settle(vcx);
    events.borrow_mut().clear();
    Opened {
        editor,
        other,
        fake,
        events,
        presses_below,
        vcx,
    }
}

fn open<'a>(cx: &'a mut TestAppContext, text: &str, fake: Rc<Fake>) -> Opened<'a> {
    let caret = text.len();
    open_rig(cx, text, caret, fake, Rig::default())
}

/// A provider that renders a message as its id and arguments.
struct Ids;

impl UiTextProvider for Ids {
    fn text(&self, id: &str, args: &[(&'static str, UiArg)]) -> SharedString {
        let mut out = id.to_string();
        for (name, arg) in args {
            match arg {
                UiArg::Count(n) => out.push_str(&format!(" {name}={n}")),
                UiArg::Text(t) => out.push_str(&format!(" {name}={t}")),
            }
        }
        out.into()
    }
    fn attr(&self, _: &str, _: &str) -> Option<SharedString> {
        None
    }
    fn generation(&self) -> u64 {
        1
    }
}

// ---- driving ---------------------------------------------------------------------------------

fn text(o: &Opened<'_>) -> String {
    o.vcx
        .read(|cx| o.editor.read(cx).snapshot().buffer.to_string())
}

/// Types `s` one character at a time, as the platform's input handler does.
fn type_text(o: &mut Opened<'_>, s: &str) {
    for c in s.chars() {
        let mut b = [0u8; 4];
        let c = c.encode_utf8(&mut b);
        o.editor.update_in(o.vcx, |v, window, cx| {
            v.replace_text_in_range(None, c, window, cx);
        });
        o.vcx.run_until_parked();
    }
}

fn advance(o: &mut Opened<'_>, ms: u64) {
    o.vcx.executor().advance_clock(Duration::from_millis(ms));
    o.vcx.run_until_parked();
}

/// Types `s`, waits out the 100 ms activation delay and lets the reply land and the popup
/// settle.
fn type_and_wait(o: &mut Opened<'_>, s: &str) {
    type_text(o, s);
    advance(o, 100);
    settle(o.vcx);
}

/// [`type_and_wait`], then the user looks at the list for longer than the accept guard (75 ms,
/// R-M5-61), so Enter and Tab accept.
fn type_and_see(o: &mut Opened<'_>, s: &str) {
    type_and_wait(o, s);
    advance(o, 75);
    settle(o.vcx);
}

fn enabled(o: &Opened<'_>, id: &str) -> bool {
    o.vcx.read(|cx| o.editor.read(cx).command_enabled(id, cx))
}

fn popup(o: &Opened<'_>) -> Option<PopupView> {
    o.vcx.read(|cx| o.editor.read(cx).completion_popup())
}

fn labels(o: &Opened<'_>) -> Vec<String> {
    popup(o)
        .map(|p| p.rows.iter().map(|r| r.label.to_string()).collect())
        .unwrap_or_default()
}

fn contexts(o: &Opened<'_>) -> Vec<&'static str> {
    o.vcx.read(|cx| o.editor.read(cx).key_contexts().to_vec())
}

fn platform() -> KeymapPlatform {
    if cfg!(target_os = "macos") {
        KeymapPlatform::MacOs
    } else if cfg!(target_os = "windows") {
        KeymapPlatform::Windows
    } else {
        KeymapPlatform::Linux
    }
}

/// Presses `key` as the app's dispatcher does: resolved through the shipped keymap over the
/// editor's context stack; a popup command that is off resolves again without the popup's
/// contexts (`commands::on_key_down`, ADR 0007 `## m5-t01b` M1). Returns the command run.
fn press(o: &mut Opened<'_>, key: &str) -> String {
    let km = load(platform(), "hacivat", None).0;
    let us = KeyboardLayoutId("us".into());
    let chord = parse_chord(key).unwrap()[0];
    let mut stack = vec!["Workspace", EDITOR_CONTEXT];
    stack.extend(contexts(o));
    let resolve = |stack: &[&'static str]| match km.resolve(
        &ContextStack(stack.to_vec()),
        &[],
        &chord,
        &us,
        false,
    ) {
        Resolution::Command(id) => id.to_string(),
        other => panic!("{key} resolves to {other:?}"),
    };
    let mut id = resolve(&stack);
    let enabled = o
        .vcx
        .read(|cx| o.editor.read(cx).command_enabled(id.as_str(), cx));
    if !enabled {
        let outer: Vec<&'static str> = stack
            .iter()
            .copied()
            .filter(|c| *c != COMPLETION_OPEN_CONTEXT && *c != COMPLETION_SELECTED_CONTEXT)
            .collect();
        id = resolve(&outer);
    }
    let ran = o.editor.update_in(o.vcx, |v, window, cx| {
        v.run_command(id.as_str(), window, cx)
    });
    assert!(ran, "{id} is a command");
    o.vcx.run_until_parked();
    settle(o.vcx);
    id
}

fn run(o: &mut Opened<'_>, id: &str) {
    let ran = o
        .editor
        .update_in(o.vcx, |v, window, cx| v.run_command(id, window, cx));
    assert!(ran, "{id} is a command");
    o.vcx.run_until_parked();
    settle(o.vcx);
}

fn popup_bounds(o: &mut Opened<'_>) -> Option<gpui::Bounds<gpui::Pixels>> {
    o.vcx.debug_bounds("completion-popup")
}

fn caret_row(o: &Opened<'_>) -> gpui::Bounds<gpui::Pixels> {
    o.vcx
        .read(|cx| o.editor.read(cx).caret_bounds())
        .expect("the caret is painted")
}

// ---- UI-EDIT-16 test cases ---------------------------------------------------------------------

/// Case 1: `SELECT * FROM us|` with `users` (preselected by the service) and `user_settings`:
/// after 100 ms the popup shows both with `users` selected; Enter inserts it.
#[gpui::test]
fn prefix_match_is_preselected_and_enter_inserts(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![item("users", true), item("user_settings", false)]);
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_text(&mut o, "s");
    advance(&mut o, 99);
    assert_eq!(o.fake.requests(), 0, "nothing is asked before 100 ms");
    advance(&mut o, 1);
    settle(o.vcx);
    assert_eq!(o.fake.requests(), 1);
    let req = o.fake.asked.borrow()[0];
    assert_eq!(req.trigger, CompletionTrigger::Typed('s'));
    assert_eq!(req.offset, "SELECT * FROM us".len());
    assert_eq!(labels(&o), ["users", "user_settings"]);
    assert_eq!(popup(&o).unwrap().selected, Some(0));
    // The user sees it (past the 75 ms accept guard, R-M5-61), then presses Enter.
    advance(&mut o, 75);
    assert_eq!(press(&mut o, "enter"), "editor.complete_accept");
    assert_eq!(text(&o), "SELECT * FROM users");
    assert!(popup(&o).is_none(), "the popup closed");
    assert_eq!(contexts(&o), Vec::<&str>::new());
}

/// R-M5-61 (a): Enter pressed right as the popup appears is the editor's newline (the accept
/// is disabled, never swallowed), the guard starting at the first drawn frame.
#[gpui::test]
fn enter_right_after_the_popup_appears_is_a_newline(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![item("users", true)]);
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_and_wait(&mut o, "s");
    assert_eq!(popup(&o).unwrap().selected, Some(0));
    assert!(popup_bounds(&mut o).is_some(), "drawn");
    assert!(!enabled(&o, "editor.complete_accept"));
    assert!(!enabled(&o, "editor.complete_accept_replace"));
    assert_eq!(press(&mut o, "enter"), "editor.newline");
    assert_eq!(text(&o), "SELECT * FROM us\n");
}

/// R-M5-61 (b): a background answer identical to the list on screen keeps the selection where
/// it is, so it does not start the guard: Enter accepts at once.
#[gpui::test]
fn an_identical_background_answer_keeps_enter_accepting(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![item("users", true), item("user_settings", false)]);
    fake.incomplete.set(true);
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_and_see(&mut o, "s");
    assert!(enabled(&o, "editor.complete_accept"));
    // An incomplete list asks again 30 ms after the keystroke; the same items come back.
    type_text(&mut o, "e");
    advance(&mut o, 30);
    settle(o.vcx);
    assert_eq!(o.fake.requests(), 2, "asked again in the background");
    assert_eq!(popup(&o).unwrap().selected, Some(0));
    assert!(enabled(&o, "editor.complete_accept"), "no guard");
    assert_eq!(press(&mut o, "enter"), "editor.complete_accept");
    assert_eq!(text(&o), "SELECT * FROM users");
}

/// R-M5-61 (c): a refilter that narrows the list and keeps the selected row in place does not
/// start the guard.
#[gpui::test]
fn a_narrowing_refilter_with_the_selection_in_place_keeps_enter(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![
        item("users", true),
        item("user_settings", false),
        item("orders_us", false),
    ]);
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_and_see(&mut o, "s");
    assert_eq!(labels(&o), ["users", "user_settings", "orders_us"]);
    type_text(&mut o, "e");
    settle(o.vcx);
    assert_eq!(labels(&o), ["users", "user_settings"]);
    assert_eq!(popup(&o).unwrap().selected, Some(0));
    assert_eq!(press(&mut o, "enter"), "editor.complete_accept");
    assert_eq!(text(&o), "SELECT * FROM users");
}

/// I-4: a list that opened by itself on an empty word (after `FROM `) selects nothing, even
/// when the service marked an item: Enter stays a newline.
#[gpui::test]
fn auto_open_after_from_selects_nothing(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![item("users", true)]);
    let mut o = open(cx, "SELECT * FROM", fake);
    type_text(&mut o, " ");
    advance(&mut o, 100);
    settle(o.vcx);
    advance(&mut o, 75);
    assert_eq!(
        o.fake.asked.borrow()[0].trigger,
        CompletionTrigger::TriggerChar(' ')
    );
    let p = popup(&o).expect("open");
    assert_eq!(p.selected, None);
    assert_eq!(press(&mut o, "enter"), "editor.newline");
    assert_eq!(text(&o), "SELECT * FROM \n");
    // The control: `editor.complete` on the same empty word may preselect.
    run(&mut o, "editor.delete_backward");
    assert_eq!(text(&o), "SELECT * FROM ");
    run(&mut o, "editor.complete");
    assert_eq!(popup(&o).unwrap().selected, Some(0));
}

/// Case 3: a weak (fuzzy-only) match opens without a selection, even when the service marked
/// the item `preselect` (only a Prefix-or-better match is preselected, so Enter is never
/// stolen); Enter inserts a newline.
#[gpui::test]
fn weak_match_opens_without_selection_and_enter_is_a_newline(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![item("max_id", true)]);
    let mut o = open(cx, "SELECT x", fake);
    type_and_wait(&mut o, "i");
    let p = popup(&o).expect("the popup opens");
    assert_eq!(labels(&o), ["max_id"]);
    assert_eq!(p.rows[0].tier, MatchTier::Fuzzy);
    assert_eq!(p.selected, None);
    assert_eq!(contexts(&o), [COMPLETION_OPEN_CONTEXT]);
    assert_eq!(press(&mut o, "enter"), "editor.newline");
    assert_eq!(text(&o), "SELECT xi\n");
}

/// Case 4: typing while open refilters the cached items; no new request.
#[gpui::test]
fn typing_refilters_without_a_new_request(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings", "orders", "usage"]));
    let mut o = open(cx, "SELECT * FROM ", fake);
    type_text(&mut o, "u");
    advance(&mut o, 50);
    // Each keystroke re-arms the timer: no request until 100 ms after the last one.
    type_text(&mut o, "s");
    advance(&mut o, 60);
    assert_eq!(o.fake.requests(), 0);
    advance(&mut o, 40);
    settle(o.vcx);
    assert_eq!(o.fake.requests(), 1);
    assert_eq!(labels(&o), ["users", "user_settings", "usage"]);
    type_text(&mut o, "e");
    settle(o.vcx);
    // `usage` still holds `u`, `s`, `e` in order: it drops to the fuzzy tier.
    assert_eq!(labels(&o), ["users", "user_settings", "usage"]);
    assert_eq!(popup(&o).unwrap().rows[2].tier, MatchTier::Fuzzy);
    type_text(&mut o, "r_");
    settle(o.vcx);
    assert_eq!(labels(&o), ["user_settings"]);
    advance(&mut o, 500);
    assert_eq!(o.fake.requests(), 1, "the request counter is unchanged");
}

/// Case 5: `musteri` finds `müşteri_id` in the tolerant tier, below the exact-script match;
/// `müş` puts it in the exact tier.
#[gpui::test]
fn tolerant_tier_finds_musteri(cx: &mut TestAppContext) {
    let mut musteri = item("müşteri_id", false);
    musteri.tolerant_key = "musteri_id".into();
    let fake = Fake::with(vec![musteri, item("musteri_log", false)]);
    let mut o = open(cx, "SELECT ", fake);
    type_and_wait(&mut o, "musteri");
    let p = popup(&o).expect("open");
    let rows: Vec<(String, MatchTier)> = p
        .rows
        .iter()
        .map(|r| (r.label.to_string(), r.tier))
        .collect();
    assert_eq!(
        rows,
        [
            ("musteri_log".to_string(), MatchTier::Prefix),
            ("müşteri_id".to_string(), MatchTier::Tolerant),
        ]
    );
    // A new word: `müş` matches `müşteri_id` in its own script.
    run(&mut o, "editor.complete_dismiss");
    type_text(&mut o, " ");
    type_and_wait(&mut o, "müş");
    let p = popup(&o).expect("open");
    let rows: Vec<(String, MatchTier)> = p
        .rows
        .iter()
        .map(|r| (r.label.to_string(), r.tier))
        .collect();
    assert_eq!(
        rows,
        [
            ("müşteri_id".to_string(), MatchTier::Prefix),
            ("musteri_log".to_string(), MatchTier::Tolerant),
        ]
    );
    // `ı` (dotless) finds `id` only in the tolerant tier; `ID` folds ASCII case exactly.
    assert_eq!(
        hacivat_ui_editor::completion::tolerant_fold("MÜŞTERİ_ıd"),
        "musteri_id"
    );
}

/// Case 6 (UI-EDIT-16 step 6): a reply computed at an older version is applied while the edits
/// since only extended the word; after a non-identifier character it is dropped.
#[gpui::test]
fn stale_result_only_extends_the_prefix(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings", "usage"]));
    fake.hold.set(true);
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_text(&mut o, "s");
    advance(&mut o, 100);
    assert_eq!(o.fake.requests(), 1);
    let asked = o.fake.asked.borrow()[0];
    let answer = o.fake.answer(&asked);
    // Two more letters before the reply lands (v + 2).
    type_text(&mut o, "e");
    type_text(&mut o, "r");
    assert_ne!(
        o.vcx.read(|cx| o.editor.read(cx).snapshot().version),
        asked.version
    );
    let f = o.fake.clone();
    o.vcx.update(|_, cx| f.release(vec![answer], cx));
    settle(o.vcx);
    assert_eq!(labels(&o), ["users", "user_settings"], "applied at v + 2");
    assert_eq!(o.fake.requests(), 1, "not asked again");

    // A new word; a space is typed before the reply lands: the reply is dropped.
    run(&mut o, "editor.complete_dismiss");
    type_text(&mut o, ", u");
    advance(&mut o, 100);
    assert_eq!(o.fake.requests(), 2);
    let asked = o.fake.asked.borrow()[1];
    let answer = o.fake.answer(&asked);
    type_text(&mut o, "s ");
    let f = o.fake.clone();
    o.vcx.update(|_, cx| f.release(vec![answer], cx));
    settle(o.vcx);
    assert!(popup(&o).is_none(), "dropped after a non-identifier char");
    assert_eq!(o.fake.requests(), 2);
}

/// Case 7: an IME composition starting closes the popup, and nothing is asked while it lasts.
#[gpui::test]
fn composition_start_closes_the_popup(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings"]));
    let mut o = open(cx, "SELECT * FROM ", fake);
    type_and_wait(&mut o, "us");
    assert!(popup(&o).is_some());
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_and_mark_text_in_range(None, "に", None, window, cx);
    });
    settle(o.vcx);
    assert!(popup(&o).is_none(), "the composition closed it");
    assert_eq!(contexts(&o), Vec::<&str>::new());
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
    });
    advance(&mut o, 500);
    assert_eq!(o.fake.requests(), 1, "no request during the composition");
}

/// Step 9: an accepted item that ends with `.` (a schema) asks again at once.
#[gpui::test]
fn dot_retriggers_after_accepting_a_schema(cx: &mut TestAppContext) {
    let mut public = item("public", true);
    public.kind = ItemKind::Namespace;
    public.insert.text = "public.".into();
    let fake = Fake::with(vec![public]);
    let mut o = open(cx, "SELECT * FROM p", fake);
    type_and_see(&mut o, "u");
    assert_eq!(labels(&o), ["public"]);
    assert_eq!(o.fake.requests(), 1);
    press(&mut o, "enter");
    assert_eq!(text(&o), "SELECT * FROM public.");
    // At once: no 100 ms wait.
    assert_eq!(o.fake.requests(), 2);
    let req = o.fake.asked.borrow()[1];
    assert_eq!(req.trigger, CompletionTrigger::TriggerChar('.'));
    assert_eq!(req.offset, "SELECT * FROM public.".len());
    // Typing a `.` after a name asks at once too.
    run(&mut o, "editor.complete_dismiss");
    type_text(&mut o, "x.");
    assert_eq!(o.fake.requests(), 3);
}

/// Step 8: with several carets sharing the prefix, the accept writes the item at each, as one
/// undo group.
#[gpui::test]
fn accept_is_one_undo_group_at_every_matching_cursor(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![item("users", true)]);
    let mut o = open_rig(
        cx,
        "SELECT u\nSELECT u\nSELECT x",
        "SELECT u".len(),
        fake,
        Rig::default(),
    );
    run(&mut o, "editor.add_caret_below");
    type_and_see(&mut o, "s");
    assert_eq!(text(&o), "SELECT us\nSELECT us\nSELECT x");
    assert_eq!(labels(&o), ["users"]);
    press(&mut o, "enter");
    assert_eq!(text(&o), "SELECT users\nSELECT users\nSELECT x");
    run(&mut o, "editor.undo");
    assert_eq!(text(&o), "SELECT us\nSELECT us\nSELECT x", "one undo group");
}

/// Step 7 as ruled by R-M5-61: for 75 ms after the selected item moved under the key (here a
/// refilter moves the chosen `user_settings` from row 3 to row 2), accept is *disabled*: the
/// keys keep their editor meaning (never swallowed). After the 75 ms Enter accepts.
#[gpui::test]
fn accept_keys_ignored_75ms_after_content_changes(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["usage", "users", "user_settings"]));
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_and_see(&mut o, "s");
    assert_eq!(labels(&o), ["usage", "users", "user_settings"]);
    for _ in 0..3 {
        press(&mut o, "down");
    }
    assert_eq!(popup(&o).unwrap().selected, Some(2));
    assert!(
        enabled(&o, "editor.complete_accept"),
        "moving it yourself is no guard"
    );
    // `use`: `usage` drops to the fuzzy tier, so `user_settings` moves up a row.
    type_text(&mut o, "e");
    settle(o.vcx);
    assert_eq!(labels(&o), ["users", "user_settings", "usage"]);
    assert_eq!(popup(&o).unwrap().selected, Some(1));
    assert!(!enabled(&o, "editor.complete_accept"));
    assert!(!enabled(&o, "editor.complete_accept_replace"));
    assert!(popup(&o).is_some());
    advance(&mut o, 75);
    assert!(enabled(&o, "editor.complete_accept"));
    assert_eq!(press(&mut o, "enter"), "editor.complete_accept");
    assert_eq!(text(&o), "SELECT * FROM user_settings");
}

/// R-M5-61 at work: Enter during the guard is the editor's newline, never eaten.
#[gpui::test]
fn enter_during_the_guard_is_a_newline(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["usage", "users", "user_settings"]));
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_and_see(&mut o, "s");
    for _ in 0..3 {
        press(&mut o, "down");
    }
    type_text(&mut o, "e");
    settle(o.vcx);
    assert_eq!(press(&mut o, "enter"), "editor.newline");
    assert_eq!(text(&o), "SELECT * FROM use\n");
}

/// Step 7: the popup hangs above the caret's line when fewer than six rows fit below it.
#[gpui::test]
fn popup_flips_above_near_the_bottom_edge(cx: &mut TestAppContext) {
    let lines: String = (0..40).map(|i| format!("SELECT {i};\n")).collect();
    let text = format!("{lines}SELECT * FROM u");
    let fake = Fake::with(items(&["users", "user_settings"]));
    let mut o = open_rig(
        cx,
        &text,
        text.len(),
        fake,
        Rig {
            editor_h: 600.0,
            bottom: Some(600.0),
            ..Rig::default()
        },
    );
    type_and_wait(&mut o, "s");
    let row = caret_row(&o);
    assert!(
        row.bottom() > px(600.0 - 6.0 * 23.0),
        "the caret is near the bottom"
    );
    assert_eq!(popup(&o).unwrap().side, Some(PopupSide::Above));
    let b = popup_bounds(&mut o).expect("drawn");
    assert!(b.bottom() <= row.top(), "{b:?} above {row:?}");

    // The control: at the top of the editor it hangs below.
    run(&mut o, "editor.complete_dismiss");
    run(&mut o, "editor.move_document_start");
    type_and_wait(&mut o, "us");
    assert_eq!(popup(&o).unwrap().side, Some(PopupSide::Below));
    let row = caret_row(&o);
    let b = popup_bounds(&mut o).expect("drawn");
    assert!(b.top() >= row.bottom(), "{b:?} below {row:?}");
}

/// Trust signals are never hidden: the popup stays inside the code area's top edge (the title
/// bar's capsule and the production hairline are above it) and above the status bar.
#[gpui::test]
fn popup_never_covers_the_production_hairline_or_capsule(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..30).map(|i| format!("user_{i:02}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let lines: String = (0..30).map(|i| format!("SELECT {i};\n")).collect();
    let text = format!("u\n{lines}u");
    let fake = Fake::with(items(&refs));
    let mut o = open_rig(
        cx,
        &text,
        1,
        fake,
        Rig {
            top: 40.0,
            editor_h: 300.0,
            // The status bar's top.
            bottom: Some(340.0),
            ..Rig::default()
        },
    );
    type_and_wait(&mut o, "s");
    let chrome = o.vcx.debug_bounds("chrome-top").expect("the band");
    let b = popup_bounds(&mut o).expect("drawn below the first line");
    assert_eq!(popup(&o).unwrap().side, Some(PopupSide::Below));
    assert!(
        b.top() >= chrome.bottom() && b.bottom() <= px(340.0),
        "{b:?}"
    );

    // At the last visible line it hangs above, clamped to the code area's top.
    run(&mut o, "editor.complete_dismiss");
    let end = text.len();
    o.editor.update(o.vcx, |v, cx| v.select_range(end..end, cx));
    settle(o.vcx);
    type_and_wait(&mut o, "s");
    let row = caret_row(&o);
    assert!(
        row.bottom() <= px(340.0),
        "the last line is in view: {row:?}"
    );
    let b = popup_bounds(&mut o).expect("drawn above");
    assert_eq!(popup(&o).unwrap().side, Some(PopupSide::Above));
    assert!(
        b.top() >= chrome.bottom(),
        "{b:?} never over the capsule band"
    );
    assert!(b.bottom() <= row.top());
}

/// AccessKit: a listbox whose selected option is the active descendant; each change is
/// announced politely ("n suggestions, x selected").
#[gpui::test]
fn listbox_announces_the_active_item(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![item("users", true), item("user_settings", false)]);
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_and_wait(&mut o, "s");
    let p = popup(&o).expect("open");
    assert_eq!(p.announcement.as_ref(), "hv-compl-announce n=2 item=users");
    let nodes = option_nodes(&p);
    assert_eq!(nodes.role, Role::ListBox);
    let options: Vec<(Role, String, bool, bool)> = nodes
        .options
        .iter()
        .map(|n| (n.role, n.label.to_string(), n.selected, n.active_descendant))
        .collect();
    assert_eq!(
        options,
        [
            (Role::ListBoxOption, "users".into(), true, true),
            (Role::ListBoxOption, "user_settings".into(), false, false),
        ]
    );
    // Read in the command's own update: an announcement nobody could hear (no assistive
    // technology in tests) is dropped by the next frame.
    let said = o.editor.update_in(o.vcx, |v, window, cx| {
        v.run_command("editor.complete_select_next", window, cx);
        hacivat_ui_editor::a11y::state(v)
            .nodes()
            .pending
            .back()
            .map(|s| s.to_string())
    });
    assert_eq!(
        said.as_deref(),
        Some("hv-compl-announce n=2 item=user_settings")
    );
    settle(o.vcx);
    let mut weak = popup(&o).unwrap();
    weak.selected = None;
    assert!(
        option_nodes(&weak)
            .options
            .iter()
            .all(|n| !n.active_descendant)
    );
    // m-6: a keystroke that changes neither the count nor the selection says nothing new.
    let said = o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_text_in_range(None, "e", window, cx);
        hacivat_ui_editor::a11y::state(v).nodes().pending.len()
    });
    assert_eq!(said, 0, "nothing changed for the listener");

    // m-7: what the drawn frame declared (GPUI builds no AccessKit tree without assistive
    // technology; the widgets record what they applied).
    hacivat_ui::popover::a11y_record();
    draw(o.vcx);
    let decls = hacivat_ui::popover::a11y_take();
    let listbox: Vec<_> = decls
        .iter()
        .filter(|d| d.role == Some(Role::ListBox))
        .map(|d| d.name.to_string())
        .collect();
    assert_eq!(listbox, ["hv-compl-list"], "a stable name");
    let mut options: Vec<(String, Option<bool>, bool)> = decls
        .iter()
        .filter(|d| d.role == Some(Role::ListBoxOption))
        .map(|d| (d.name.to_string(), d.selected, d.active_descendant))
        .collect();
    // `uniform_list` also renders its first row to measure the row height: the same
    // declaration repeats.
    options.dedup();
    assert_eq!(
        options,
        [
            ("users".into(), Some(false), false),
            ("user_settings".into(), Some(true), true),
        ]
    );
}

/// I13: a read-only editor never opens the popup (not even on `editor.complete`); an editable
/// console bound to a read-only production connection does (the connection's state never
/// disables completion; the editor only knows its own `EditorConfig.read_only`).
#[gpui::test]
fn read_only_editor_never_opens_but_read_only_connection_does(cx: &mut TestAppContext) {
    {
        let fake = Fake::with(items(&["users"]));
        let mut o = open_rig(
            cx,
            "SELECT * FROM us",
            16,
            fake,
            Rig {
                cfg: EditorConfig {
                    read_only: true,
                    ..EditorConfig::default()
                },
                ..Rig::default()
            },
        );
        assert!(
            !o.vcx
                .read(|cx| o.editor.read(cx).command_enabled("editor.complete", cx))
        );
        run(&mut o, "editor.complete");
        advance(&mut o, 300);
        assert_eq!(o.fake.requests(), 0);
        assert!(popup(&o).is_none());
    }
    // An editable console on a read-only production connection.
    let fake = Fake::with(items(&["users"]));
    let mut o = open_rig(cx, "SELECT * FROM us", 16, fake, Rig::default());
    assert!(
        o.vcx
            .read(|cx| o.editor.read(cx).command_enabled("editor.complete", cx))
    );
    run(&mut o, "editor.complete");
    settle(o.vcx);
    assert_eq!(o.fake.requests(), 1);
    assert_eq!(o.fake.asked.borrow()[0].trigger, CompletionTrigger::Invoked);
    assert_eq!(labels(&o), ["users"]);
}

/// Task 1b's contexts: none while closed, `CompletionOpen` while open, `CompletionSelected` too
/// while a row is selected; the editor tells its host when they change, and the popup's
/// commands are enabled exactly then.
#[gpui::test]
fn popup_sets_completion_key_contexts(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings"]));
    let mut o = open(cx, "SELECT * FROM ", fake);
    let enabled =
        |o: &Opened<'_>, id: &str| o.vcx.read(|cx| o.editor.read(cx).command_enabled(id, cx));
    assert_eq!(contexts(&o), Vec::<&str>::new());
    for id in [
        "editor.complete_accept",
        "editor.complete_accept_replace",
        "editor.complete_dismiss",
        "editor.complete_select_next",
        "editor.complete_select_prev",
    ] {
        assert!(!enabled(&o, id), "{id} is off while closed");
    }
    assert!(enabled(&o, "editor.complete"));
    type_and_see(&mut o, "us");
    assert_eq!(contexts(&o), [COMPLETION_OPEN_CONTEXT]);
    assert!(enabled(&o, "editor.complete_dismiss"));
    assert!(enabled(&o, "editor.complete_select_next"));
    assert!(!enabled(&o, "editor.complete_accept"), "no selection");
    assert!(
        o.events
            .borrow()
            .iter()
            .any(|e| matches!(e, EditorEvent::KeyContextsChanged))
    );
    assert_eq!(press(&mut o, "down"), "editor.complete_select_next");
    assert_eq!(
        contexts(&o),
        [COMPLETION_OPEN_CONTEXT, COMPLETION_SELECTED_CONTEXT]
    );
    assert!(enabled(&o, "editor.complete_accept"));
    assert!(enabled(&o, "editor.complete_accept_replace"));
    assert_eq!(press(&mut o, "escape"), "editor.complete_dismiss");
    assert_eq!(contexts(&o), Vec::<&str>::new());
    assert!(popup(&o).is_none());
    // Escape with the popup closed is the editor's again.
    assert_eq!(press(&mut o, "escape"), "editor.escape");
}

/// Step 8: Tab replaces the whole word, the text right of the caret included; Enter only the
/// typed part.
#[gpui::test]
fn tab_replaces_the_whole_word(cx: &mut TestAppContext) {
    let fake = Fake::with(vec![item("users", true)]);
    let text0 = "SELECT * FROM uxyz";
    let mut o = open_rig(cx, text0, "SELECT * FROM u".len(), fake, Rig::default());
    type_and_see(&mut o, "s");
    assert_eq!(labels(&o), ["users"]);
    assert_eq!(press(&mut o, "tab"), "editor.complete_accept_replace");
    assert_eq!(text(&o), "SELECT * FROM users");
}

/// Step 10: the caret leaving the word, or a window deactivation, closes the popup.
#[gpui::test]
fn the_caret_leaving_the_word_closes_the_popup(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings"]));
    let mut o = open(cx, "SELECT * FROM ", fake);
    type_and_wait(&mut o, "us");
    // Inside the word: still open.
    run(&mut o, "editor.move_left");
    assert!(popup(&o).is_some());
    run(&mut o, "editor.move_line_start");
    assert!(popup(&o).is_none(), "the caret left the word");
    assert_eq!(contexts(&o), Vec::<&str>::new());
    run(&mut o, "editor.move_line_end");
    run(&mut o, "editor.complete");
    assert!(popup(&o).is_some());
    o.vcx.deactivate_window();
    settle(o.vcx);
    assert!(popup(&o).is_none(), "the window deactivated");
}

/// R-DF-8 (no blink): a Backspace that shortens the word below what the list was asked for
/// asks again in the background; the popup stays up meanwhile, refiltered.
#[gpui::test]
fn backspace_refreshes_without_closing(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings", "usage"]));
    let mut o = open(cx, "SELECT * FROM ", fake);
    type_and_wait(&mut o, "use");
    assert_eq!(o.fake.requests(), 1);
    assert_eq!(o.fake.asked.borrow()[0].offset, "SELECT * FROM use".len());
    o.fake.hold.set(true);
    run(&mut o, "editor.delete_backward");
    assert_eq!(o.fake.requests(), 2, "asked again for the shorter word");
    assert!(popup(&o).is_some(), "still showing while the answer comes");
    let asked = o.fake.asked.borrow()[1];
    let answer = o.fake.answer(&asked);
    let f = o.fake.clone();
    o.vcx.update(|_, cx| f.release(vec![answer], cx));
    settle(o.vcx);
    assert_eq!(labels(&o), ["users", "user_settings", "usage"]);
}

/// I-1: the detail pane's first appearance waits for a 75 ms rest; from then on it stays on
/// screen while ↓/↑ move the selection (pressed or held) and swaps its content at once: the
/// popup's width never jumps.
#[gpui::test]
fn the_detail_pane_stays_while_the_selection_moves(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..8).map(|i| format!("user_{i}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let fake = Fake::with(items(&refs));
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_and_see(&mut o, "s");
    let narrow = popup_bounds(&mut o).unwrap();
    // Held ↓ before any rest: no pane yet, the width holds.
    for _ in 0..3 {
        press(&mut o, "down");
        advance(&mut o, 30);
        assert_eq!(popup_bounds(&mut o).unwrap().size.width, narrow.size.width);
        assert!(!popup(&o).unwrap().pane);
    }
    advance(&mut o, 75);
    settle(o.vcx);
    let wide = popup_bounds(&mut o).unwrap();
    assert!(
        wide.size.width > narrow.size.width,
        "the pane shows after the rest"
    );
    assert_eq!(popup(&o).unwrap().detail, Some(2));
    // ↓ pressed, then held (key repeat, no rest): the pane stays and follows at once.
    for (i, wait) in [(3, 200), (4, 0), (5, 0), (6, 0), (7, 0)] {
        press(&mut o, "down");
        if wait > 0 {
            advance(&mut o, wait);
        }
        let p = popup(&o).unwrap();
        assert_eq!((p.pane, p.detail), (true, Some(i)));
        let b = popup_bounds(&mut o).unwrap();
        assert_eq!(
            (b.left(), b.top(), b.size.width),
            (wide.left(), wide.top(), wide.size.width)
        );
    }
    press(&mut o, "up");
    assert_eq!(popup_bounds(&mut o).unwrap().size.width, wide.size.width);
}

/// I-2: items are told apart by identity, not label: two `id` columns of different tables.
/// The selection and the detail pane follow the chosen one across a background answer that
/// reorders them, and ↓ moves between them.
#[gpui::test]
fn same_label_items_keep_selection_and_detail_across_answers(cx: &mut TestAppContext) {
    let id = |table: &str, alias: &str| {
        let mut it = item("id", false);
        it.kind = ItemKind::Field;
        it.detail = Some(format!("column of {table}").into());
        it.insert.text = format!("{alias}.id").into();
        it
    };
    let fake = Fake::with(vec![id("users", "u"), id("orders", "o")]);
    fake.incomplete.set(true);
    let mut o = open(cx, "SELECT ", fake);
    type_and_see(&mut o, "i");
    press(&mut o, "down");
    press(&mut o, "down");
    advance(&mut o, 75);
    settle(o.vcx);
    let p = popup(&o).unwrap();
    assert_eq!(p.selected, Some(1));
    assert_eq!(p.detail, Some(1));
    assert_eq!(p.rows[1].detail.as_deref(), Some("column of orders"));
    // The next answer lists the two the other way round.
    *o.fake.items.borrow_mut() = vec![id("orders", "o"), id("users", "u")];
    type_text(&mut o, "d");
    advance(&mut o, 30);
    settle(o.vcx);
    assert_eq!(o.fake.requests(), 2);
    let p = popup(&o).unwrap();
    assert_eq!(p.selected, Some(0), "still the orders column");
    assert_eq!(p.rows[0].detail.as_deref(), Some("column of orders"));
    assert_eq!((p.pane, p.detail), (true, Some(0)));
    // ↓ goes to the users column; the pane follows.
    press(&mut o, "down");
    let p = popup(&o).unwrap();
    assert_eq!(p.selected, Some(1));
    assert_eq!(p.rows[1].detail.as_deref(), Some("column of users"));
    assert_eq!(p.detail, Some(1));
    advance(&mut o, 75);
    press(&mut o, "enter");
    assert_eq!(text(&o), "SELECT u.id");
}

/// m-3: an accept that cannot be applied whole (its other edit overlaps the word) writes
/// nothing, closes the popup and says why; the next Enter is the editor's again.
#[gpui::test]
fn a_failed_accept_closes_the_popup_and_says_so(cx: &mut TestAppContext) {
    let start = "SELECT * FROM ".len();
    let mut bad = item("users", true);
    bad.insert.additional = Arc::from([(start..start + 1, SharedString::from("x"))]);
    let fake = Fake::with(vec![bad]);
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_and_see(&mut o, "s");
    let said = o.editor.update_in(o.vcx, |v, window, cx| {
        v.run_command("editor.complete_accept", window, cx);
        hacivat_ui_editor::a11y::state(v)
            .nodes()
            .pending
            .back()
            .map(|s| s.to_string())
    });
    assert_eq!(said.as_deref(), Some("hv-compl-not-inserted"));
    settle(o.vcx);
    assert_eq!(text(&o), "SELECT * FROM us");
    assert!(popup(&o).is_none());
    assert_eq!(press(&mut o, "enter"), "editor.newline");
}

// ---- the v3 frame, layer and focus rules -------------------------------------------------------

/// R-DF-8: the side is decided once, at open; refiltering (fewer rows) and the detail pane
/// keep the edge that touches the caret's line where it was.
#[gpui::test]
fn popup_side_is_chosen_once_at_open(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..12).map(|i| format!("user_{i:02}")).collect();
    let mut refs: Vec<&str> = names.iter().map(String::as_str).collect();
    refs.push("usage");
    let lines: String = (0..40).map(|i| format!("SELECT {i};\n")).collect();
    let fake = Fake::with(items(&refs));
    // Below: the top edge stays.
    let text = "u".to_string();
    let mut o = open_rig(
        cx,
        &text,
        1,
        fake.clone(),
        Rig {
            editor_h: 600.0,
            bottom: Some(600.0),
            ..Rig::default()
        },
    );
    type_and_wait(&mut o, "s");
    assert_eq!(popup(&o).unwrap().side, Some(PopupSide::Below));
    let first = popup_bounds(&mut o).unwrap();
    type_text(&mut o, "er_0");
    settle(o.vcx);
    // `user_00`…`user_09`, and `user_10` in the fuzzy tier.
    assert_eq!(labels(&o).len(), 11);
    let after = popup_bounds(&mut o).unwrap();
    assert_eq!(after.top(), first.top(), "the top edge stays");
    assert_eq!(after.left(), first.left());
    assert!(
        after.size.height < first.size.height,
        "it shrank from the bottom"
    );
    // The detail pane (after 75 ms on a selected row) grows it to the right only.
    press(&mut o, "down");
    advance(&mut o, 75);
    settle(o.vcx);
    let detail = popup_bounds(&mut o).unwrap();
    assert_eq!((detail.top(), detail.left()), (first.top(), first.left()));
    assert!(
        detail.size.width > after.size.width,
        "the detail pane shows"
    );
    assert_eq!(popup(&o).unwrap().side, Some(PopupSide::Below));
    // Typing that keeps the selected item keeps the pane at once: no blink, no width jump.
    type_text(&mut o, "0");
    settle(o.vcx);
    assert_eq!(popup(&o).unwrap().detail, Some(0));
    let typed = popup_bounds(&mut o).unwrap();
    assert_eq!(
        (typed.top(), typed.left(), typed.size.width),
        (first.top(), first.left(), detail.size.width)
    );

    // Above: the bottom edge stays.
    run(&mut o, "editor.complete_dismiss");
    let t = format!("{lines}u");
    o.editor.update(o.vcx, |v, cx| {
        v.set_text(&t, cx);
        v.select_range(t.len()..t.len(), cx);
    });
    settle(o.vcx);
    type_and_wait(&mut o, "s");
    assert_eq!(popup(&o).unwrap().side, Some(PopupSide::Above));
    let first = popup_bounds(&mut o).unwrap();
    type_text(&mut o, "er_0");
    settle(o.vcx);
    let after = popup_bounds(&mut o).unwrap();
    assert_eq!(after.bottom(), first.bottom(), "the bottom edge stays");
    assert!(after.top() > first.top());
    assert_eq!(popup(&o).unwrap().side, Some(PopupSide::Above));
}

/// demofix-9 C1: a press on the popup never reaches the pane under it.
#[gpui::test]
fn popup_occludes_the_pane_below(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings", "usage", "user_roles"]));
    let lines: String = (0..9).map(|i| format!("SELECT {i};\n")).collect();
    let text = format!("{lines}SELECT * FROM u");
    let mut o = open_rig(
        cx,
        &text,
        text.len(),
        fake,
        Rig {
            editor_h: 200.0,
            ..Rig::default()
        },
    );
    type_and_wait(&mut o, "s");
    let b = popup_bounds(&mut o).expect("drawn");
    let below = o.vcx.debug_bounds("pane-below").expect("the pane");
    assert!(
        b.bottom() > below.top(),
        "the popup lies over the pane below"
    );
    let caret_before = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    // A press on the popup's lowest strip (its footer, over the pane).
    let at = gpui::point(b.left() + px(150.0), b.bottom() - px(4.0));
    assert!(below.contains(&at));
    o.vcx
        .simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::none());
    o.vcx
        .simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::none());
    o.vcx.run_until_parked();
    assert_eq!(o.presses_below.get(), 0, "the pane below heard nothing");
    let caret_after = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    assert_eq!(caret_after, caret_before);
    // The control: the same pane hears a press beside the popup.
    let beside = gpui::point(b.right() + px(20.0), below.top() + px(20.0));
    o.vcx
        .simulate_mouse_down(beside, MouseButton::Left, gpui::Modifiers::none());
    o.vcx.run_until_parked();
    assert_eq!(o.presses_below.get(), 1);
}

/// demofix-9: the popup closes when the editor (its pane) loses the focus.
#[gpui::test]
fn popup_closes_when_its_pane_loses_focus(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings"]));
    let mut o = open(cx, "SELECT * FROM ", fake);
    type_and_wait(&mut o, "us");
    assert!(popup(&o).is_some());
    let other = o.other.clone();
    o.vcx.update(|window, cx| window.focus(&other, cx));
    settle(o.vcx);
    assert!(popup(&o).is_none());
    assert_eq!(contexts(&o), Vec::<&str>::new());
    assert!(popup_bounds(&mut o).is_none(), "nothing is drawn");
}

/// The first frame after the reply lays the popup out (it measures the caret's place and the
/// room) without drawing it, and asks for the next frame through `request_next_frame`, which
/// draws it; then the window is idle (no `Window::refresh`, no frame loop).
#[gpui::test]
fn popup_requests_a_visible_frame_after_measuring(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["users", "user_settings"]));
    fake.hold.set(true);
    let mut o = open(cx, "SELECT * FROM u", fake);
    type_text(&mut o, "s");
    advance(&mut o, 100);
    settle(o.vcx);
    let asked = o.fake.asked.borrow()[0];
    let answer = o.fake.answer(&asked);
    let f = o.fake.clone();
    o.vcx.update(|_, cx| f.release(vec![answer], cx));
    o.vcx.run_until_parked();
    assert!(popup(&o).is_some(), "open");
    assert!(
        popup_bounds(&mut o).is_none(),
        "the measuring frame draws nothing"
    );
    let asked_for = o.vcx.update(|window, cx| window.simulate_next_frame(cx));
    o.vcx.run_until_parked();
    assert!(asked_for >= 1, "the measuring frame asked for the next one");
    assert!(popup_bounds(&mut o).is_some(), "the next frame draws it");
    assert_eq!(settle(o.vcx), 0, "then the window is idle");
}

// ## m5-t38-fr1 — the notices under review (the reviewer's probes A1-A5, adopted as tests)

use hacivat_ui_editor::CompletionNotice;

fn notice(o: &Opened<'_>) -> Option<CompletionNotice> {
    popup(o).and_then(|p| p.notice)
}

fn loading_fake() -> Rc<Fake> {
    let fake = Fake::with(Vec::new());
    fake.probe_notice.set(Some(CompletionNotice::Loading));
    fake.incomplete.set(true);
    fake
}

/// Probe A1, pinned: "Loading suggestions…" asks again every 250 ms, at most 20 times (≤ 22
/// requests with the first), then says "No suggestions" and closes after the 1.5 s hold.
#[gpui::test]
fn loading_retry_is_bounded(cx: &mut TestAppContext) {
    let fake = loading_fake();
    let mut o = open(cx, "SELECT * FROM cu", fake.clone());
    run(&mut o, "editor.complete");
    assert_eq!(notice(&o), Some(CompletionNotice::Loading));
    let mut saw_empty = false;
    for _ in 0..40 {
        advance(&mut o, 250);
        settle(o.vcx);
        if notice(&o) == Some(CompletionNotice::Empty) {
            saw_empty = true;
            break;
        }
    }
    assert!(saw_empty, "Loading turned into No suggestions");
    assert!(fake.requests() <= 22, "bounded: {}", fake.requests());
    advance(&mut o, 1600);
    settle(o.vcx);
    assert!(popup(&o).is_none(), "closed after the hold");
}

/// I2 (probe A2): a re-ask the service declines turns "Loading suggestions…" into "No
/// suggestions" at once, which then closes.
#[gpui::test]
fn a_declined_reask_ends_loading(cx: &mut TestAppContext) {
    let fake = loading_fake();
    fake.probe_decline_from.set(Some(2));
    let mut o = open(cx, "SELECT * FROM cu", fake.clone());
    run(&mut o, "editor.complete");
    assert_eq!(notice(&o), Some(CompletionNotice::Loading));
    advance(&mut o, 250);
    settle(o.vcx);
    assert_eq!(fake.requests(), 2, "the re-ask was made (and declined)");
    assert_eq!(notice(&o), Some(CompletionNotice::Empty));
    advance(&mut o, 1600);
    settle(o.vcx);
    assert!(popup(&o).is_none(), "closed after the hold");
}

/// I2: an explicit request whose reply never comes says "Loading suggestions…" after 200 ms
/// and "No suggestions" once LOADING_LIMIT (5 s) passed, then closes.
#[gpui::test]
fn loading_without_a_reply_ends_after_the_limit(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["customers"]));
    fake.hold.set(true);
    let mut o = open(cx, "SELECT * FROM cu", fake.clone());
    run(&mut o, "editor.complete");
    assert!(popup(&o).is_none(), "nothing before 200 ms");
    advance(&mut o, 200);
    settle(o.vcx);
    assert_eq!(notice(&o), Some(CompletionNotice::Loading));
    advance(&mut o, 4900);
    settle(o.vcx);
    assert_eq!(
        notice(&o),
        Some(CompletionNotice::Loading),
        "before the limit"
    );
    advance(&mut o, 200);
    settle(o.vcx);
    assert_eq!(notice(&o), Some(CompletionNotice::Empty), "after the limit");
    assert_eq!(fake.requests(), 1, "the lost reply is not asked again");
    advance(&mut o, 1600);
    settle(o.vcx);
    assert!(popup(&o).is_none());
}

/// M1 (probe A3): an answer that replaces "Loading…" opens the list as a first answer, so
/// one whose items match nothing at the caret says "No suggestions".
#[gpui::test]
fn a_nonmatching_answer_after_loading_says_no_suggestions(cx: &mut TestAppContext) {
    let fake = loading_fake();
    fake.probe_items_from.set(Some(2));
    *fake.probe_items.borrow_mut() = items(&["zebra"]);
    let mut o = open(cx, "SELECT * FROM cu", fake.clone());
    run(&mut o, "editor.complete");
    assert_eq!(notice(&o), Some(CompletionNotice::Loading));
    fake.probe_notice.set(None);
    fake.incomplete.set(false);
    advance(&mut o, 250);
    settle(o.vcx);
    assert_eq!(fake.requests(), 2);
    assert_eq!(notice(&o), Some(CompletionNotice::Empty));
}

/// M2 (probe A4): a re-invoke while "No suggestions" holds drops the old hold, so its answer,
/// arriving after that hold would have closed the popup, opens the list.
#[gpui::test]
fn a_reinvoke_during_the_empty_hold_keeps_its_answer(cx: &mut TestAppContext) {
    let fake = Fake::with(Vec::new());
    fake.probe_notice.set(Some(CompletionNotice::Empty));
    let mut o = open(cx, "SELECT * FROM cu", fake.clone());
    run(&mut o, "editor.complete");
    assert_eq!(notice(&o), Some(CompletionNotice::Empty));
    advance(&mut o, 1000);
    fake.hold.set(true);
    *fake.items.borrow_mut() = items(&["customers"]);
    fake.probe_notice.set(None);
    run(&mut o, "editor.complete");
    assert_eq!(
        notice(&o),
        Some(CompletionNotice::Loading),
        "the new request loads"
    );
    advance(&mut o, 600);
    settle(o.vcx);
    assert!(popup(&o).is_some(), "the old hold did not close it");
    let resp = {
        let r = fake.held.borrow();
        fake.answer(&r[0].0)
    };
    o.vcx.update(|_, cx| fake.release(vec![resp], cx));
    o.vcx.run_until_parked();
    settle(o.vcx);
    assert_eq!(labels(&o), vec!["customers".to_string()]);
    assert_eq!(notice(&o), None);
}

/// I1 (probe A5): under a notice ↑ and ↓ keep their editor meaning: the caret moves and the
/// notice closes.
#[gpui::test]
fn arrow_keys_under_a_notice_move_the_caret(cx: &mut TestAppContext) {
    let fake = loading_fake();
    let mut o = open(cx, "SELECT 1;\nSELECT * FROM cu", fake.clone());
    run(&mut o, "editor.complete");
    assert_eq!(notice(&o), Some(CompletionNotice::Loading));
    assert!(!enabled(&o, "editor.complete_select_prev"));
    assert!(!enabled(&o, "editor.complete_select_next"));
    let before = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    let id = press(&mut o, "up");
    let after = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    assert_ne!(
        id, "editor.complete_select_prev",
        "the editor's own command ran"
    );
    assert_ne!(before, after, "the caret moved");
    assert!(popup(&o).is_none(), "the notice closed");
}

/// M5: the service's notices show as given ("No suggestions (timed out)", "No suggestions
/// available here"), and an automatic request with nothing shows none.
#[gpui::test]
fn the_service_notices_show_for_explicit_requests_only(cx: &mut TestAppContext) {
    for n in [CompletionNotice::TimedOut, CompletionNotice::NotHere] {
        let fake = Fake::with(Vec::new());
        fake.probe_notice.set(Some(n));
        let mut o = open(cx, "SELECT * FROM cu", fake.clone());
        run(&mut o, "editor.complete");
        assert_eq!(notice(&o), Some(n));
        let said = popup(&o).map(|p| p.announcement.to_string());
        assert_eq!(said.as_deref(), Some(n.message_id()));
        type_and_wait(&mut o, "s");
        assert!(
            popup(&o).is_none(),
            "{n:?}: typing closes it, and the automatic ask shows none"
        );
    }
}

// ## m5-t38-fr2 (N2; the review's probe E, adopted)

/// A re-invoke under "Loading suggestions…" near its deadline gets its own 5 s: 0.6 s later it
/// still loads, and it says "No suggestions" only 5 s after the re-invoke.
#[gpui::test]
fn a_reinvoke_under_loading_gets_its_own_deadline(cx: &mut TestAppContext) {
    let fake = Fake::with(items(&["customers"]));
    fake.hold.set(true);
    let mut o = open(cx, "SELECT * FROM cu", fake.clone());
    run(&mut o, "editor.complete");
    advance(&mut o, 200);
    settle(o.vcx);
    assert_eq!(notice(&o), Some(CompletionNotice::Loading));
    // 4.8 s after the invoke, 4.6 s after Loading showed: the user asks again (held too).
    advance(&mut o, 4600);
    settle(o.vcx);
    run(&mut o, "editor.complete");
    assert_eq!(fake.requests(), 2);
    assert_eq!(notice(&o), Some(CompletionNotice::Loading));
    advance(&mut o, 600);
    settle(o.vcx);
    assert_eq!(
        notice(&o),
        Some(CompletionNotice::Loading),
        "past the old deadline, the new request still loads"
    );
    advance(&mut o, 4300);
    settle(o.vcx);
    assert_eq!(
        notice(&o),
        Some(CompletionNotice::Loading),
        "4.9 s after the re-invoke"
    );
    advance(&mut o, 200);
    settle(o.vcx);
    assert_eq!(
        notice(&o),
        Some(CompletionNotice::Empty),
        "5.1 s after the re-invoke"
    );
}

// ---- ## m5-t43-perf: P12 ----------------------------------------------------------------------

/// P12 (UI-EDIT-16): a refilter keystroke → its frame ≤ 16 ms p95, with the popup open over the
/// service's largest list (200 items, the engine's cut) in a 50,000-line document: each key is
/// timed from the input handler through the refilter and the frame's draw (the GPUI test
/// platform: no present; the app's `b3 --bench completion-popup` measures the presented
/// frame). Narrowing keys and Backspaces alternate, so the list keeps refiltering both ways.
/// `#[ignore = "perf"]`, `HACIVAT_PERF=1`, `--release`.
#[gpui::test]
#[ignore = "perf"]
fn refilter_frame_16ms(cx: &mut TestAppContext) {
    if std::env::var("HACIVAT_PERF").as_deref() != Ok("1") {
        return;
    }
    let mut doc = String::with_capacity(50_000 * 42);
    for i in 0..50_000 {
        doc.push_str(&format!("SELECT c{i}, name FROM orders WHERE id = {i};\n"));
    }
    doc.push_str("SELECT * FROM ");
    let labels: Vec<String> = (0..200)
        .map(|i| format!("customer_order_item_{i:03}_archive"))
        .collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let fake = Fake::with(items(&refs));
    let mut o = open(cx, &doc, fake);
    type_and_wait(&mut o, "c");
    assert!(popup(&o).is_some(), "the popup opened");
    let keys = ["u", "s", "t"];
    let mut took = Vec::new();
    for round in 0..110 {
        for k in keys {
            let started = std::time::Instant::now();
            type_text(&mut o, k);
            draw(o.vcx);
            took.push(started.elapsed());
        }
        for _ in keys {
            let started = std::time::Instant::now();
            press(&mut o, "backspace");
            draw(o.vcx);
            took.push(started.elapsed());
        }
        if round == 0 {
            took.clear();
        }
        assert!(popup(&o).is_some(), "the popup stays open while refiltering");
    }
    took.sort_unstable();
    let n = took.len();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let at = |q: usize| ms(took[(n * q).div_ceil(100).saturating_sub(1).min(n - 1)]);
    let (p50, p95, p99, max) = (at(50), at(95), at(99), ms(took[n - 1]));
    let pass = p95 <= 16.0;
    println!(
        "bench-ide: {{\"id\":\"P12\",\"name\":\"refilter_frame_16ms\",\"n\":{n},\"best_ms\":{:.4},\"p50_ms\":{p50:.4},\"p95_ms\":{p95:.4},\"p99_ms\":{p99:.4},\"max_ms\":{max:.4},\"stat\":\"p95\",\"budget_ms\":16.0000,\"pass\":{pass},\"items\":200,\"lines\":50000}}",
        ms(took[0])
    );
    assert!(pass, "P12: refilter p95 {p95:.2} ms");
}
