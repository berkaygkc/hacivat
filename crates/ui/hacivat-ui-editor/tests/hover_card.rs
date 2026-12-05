// ## m5-t08-hover
//! M5 Task 8: the hover card (UI-EDIT-18 editor half, R-M5-14), against a fake
//! `LanguageService`. It opens after the pointer rests 500 ms (its own delay, not `Tip`'s) or on
//! `editor.show_info`, and closes on typing, Escape and the pointer leaving (after a 300 ms
//! grace to reach the card). It is an editor-owned overlay: its side (above the line unless that
//! crosses the code area's top) is chosen once at open; the keyboard stays in the editor until a
//! second `editor.show_info` moves it onto the card's first button; Escape or closing gives it
//! back to the editor. It is an AccessKit tooltip; a diagnostic under the caret is in the
//! editor's own description too.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, Focusable as _,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, ParentElement as _, Render, Role,
    SharedString, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};
use hacivat_text::{ChangeDesc, Snapshot, TokenOracle};
use hacivat_ui::l10n::{UiArg, UiText, UiTextProvider};
use hacivat_ui::popover::{a11y_record, a11y_take};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::completion::PopupSide;
use hacivat_ui_editor::{
    DecorationSource, DiagSource, DiagnosticsPush, DocContext, DocId, EditorConfig,
    EditorDiagnostic, EditorEvent, EditorView, ExecAction, ExecAt, ExecPreview, FixId, FixOutcome,
    FixReply, HoverAction, HoverContent, HoverPart, HoverReply, HoverRow, HoverTarget,
    InvalidateFn, LanguageService, NoTokens, RequestId, Severity, StatementSpan,
};
use smallvec::{SmallVec, smallvec};

// ---- the fake service ------------------------------------------------------------------------

/// Answers hover for the word `users` (a table) from a later foreground task, or holds the reply
/// until the test releases it; applies fix 7 as `= NULL` → `IS NULL`.
#[derive(Default)]
struct Fake {
    text: RefCell<String>,
    asked: RefCell<Vec<usize>>,
    hold: Cell<bool>,
    held: RefCell<Vec<(usize, HoverReply)>>,
    next: Cell<u64>,
    fixes: RefCell<Vec<FixId>>,
    // ## m5-t39x-fr1 (I2): fix answers held until the test releases them.
    hold_fix: Cell<bool>,
    held_fixes: RefCell<Vec<(FixOutcome, FixReply)>>,
    // ## m5-t39x-fr1 (M4): the fix also quotes `name` (two places).
    two_places: Cell<bool>,
}

impl Fake {
    fn symbol(&self, offset: usize) -> Option<HoverContent> {
        let text = self.text.borrow();
        let at = text.find("users")?;
        (at..=at + 5).contains(&offset).then(|| HoverContent {
            range: at..at + 5,
            parts: smallvec![HoverPart {
                severity: None,
                stale: false,
                title: "users".into(),
                rows: vec![HoverRow {
                    label: "Schema".into(),
                    value: "public".into(),
                    code: true,
                }],
                source: Some("from the live schema".into()),
                verbatim: None,
                action: Some(HoverAction {
                    label: "Reveal in explorer".into(),
                    target: HoverTarget::Service(42),
                }),
            }],
        })
    }

    /// Answers the held fixes (as they were computed when asked).
    fn release_fixes(&self, cx: &mut gpui::App) {
        let held = std::mem::take(&mut *self.held_fixes.borrow_mut());
        for (outcome, reply) in held {
            reply(outcome, cx);
        }
    }

    fn release(&self, cx: &mut gpui::App) {
        let held = std::mem::take(&mut *self.held.borrow_mut());
        for (offset, reply) in held {
            reply(self.symbol(offset), cx);
        }
    }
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
    fn hover(
        &self,
        _: DocId,
        _: u64,
        offset: usize,
        reply: HoverReply,
        cx: &mut gpui::App,
    ) -> RequestId {
        self.asked.borrow_mut().push(offset);
        self.next.set(self.next.get() + 1);
        if self.hold.get() {
            self.held.borrow_mut().push((offset, reply));
        } else {
            let content = self.symbol(offset);
            cx.spawn(async move |cx| {
                cx.update(|cx| reply(content, cx));
            })
            .detach();
        }
        RequestId::new(self.next.get())
    }
    fn apply_fix(
        &self,
        _: DocId,
        version: u64,
        fix: FixId,
        reply: FixReply,
        cx: &mut gpui::App,
    ) -> RequestId {
        self.fixes.borrow_mut().push(fix);
        let text = self.text.borrow().clone();
        let at = text.find("= NULL").unwrap_or(0);
        let mut edits = vec![(at..at + 6, Arc::<str>::from("IS NULL"))];
        if self.two_places.get()
            && let Some(name) = text.find("name")
        {
            edits.insert(0, (name..name + 4, Arc::<str>::from("\"name\"")));
        }
        let outcome = FixOutcome::Edits {
            version,
            edits: Arc::from(edits),
        };
        if self.hold_fix.get() {
            self.held_fixes.borrow_mut().push((outcome, reply));
        } else {
            cx.spawn(async move |cx| {
                cx.update(|cx| reply(outcome, cx));
            })
            .detach();
        }
        self.next.set(self.next.get() + 1);
        RequestId::new(self.next.get())
    }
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

// ---- the host --------------------------------------------------------------------------------

/// A band above the editor (the console toolbar), the editor, and a pane under it.
struct Host {
    editor: Entity<EditorView>,
    top: f32,
    presses_above: Rc<Cell<u32>>,
    // ## m5-t08 fix round 1: another focusable stop beside the editor.
    other: gpui::FocusHandle,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let presses = self.presses_above.clone();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("chrome-top")
                    .debug_selector(|| "chrome-top".to_string())
                    .w(px(800.0))
                    .h(px(self.top))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        presses.set(presses.get() + 1);
                    }),
            )
            .child(div().w(px(800.0)).h(px(400.0)).child(self.editor.clone()))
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
type Parts = (Entity<EditorView>, gpui::FocusHandle);

struct Opened<'a> {
    editor: Entity<EditorView>,
    fake: Rc<Fake>,
    presses_above: Rc<Cell<u32>>,
    other: gpui::FocusHandle,
    events: Rc<RefCell<Vec<EditorEvent>>>,
    vcx: &'a mut VisualTestContext,
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
}

/// Delivers the frames the platform would until none is asked for (a settled, idle window).
fn settle(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    let mut delivered = 0;
    while vcx.update(|window, cx| window.simulate_next_frame(cx)) > 0 {
        vcx.run_until_parked();
        delivered += 1;
        assert!(delivered < 8, "the window keeps asking for frames");
    }
}

fn open_at<'a>(cx: &'a mut TestAppContext, text: &str, caret: usize, top: f32) -> Opened<'a> {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    cx.update(|cx| cx.set_global(UiText(Arc::new(Ids))));
    let fake = Rc::new(Fake::default());
    let text = text.to_string();
    let service: Rc<dyn LanguageService> = fake.clone();
    let slot: Rc<RefCell<Option<Parts>>> = Rc::default();
    let out = slot.clone();
    let presses_above: Rc<Cell<u32>> = Rc::default();
    let presses = presses_above.clone();
    let (_, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(9),
                &text,
                EditorConfig::default(),
                service.clone(),
                Rc::new(|_: &gpui::App| "Console 1".into()),
                window,
                cx,
            )
        });
        let other = cx.focus_handle();
        *out.borrow_mut() = Some((editor.clone(), other.clone()));
        Host {
            editor,
            top,
            presses_above: presses,
            other,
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
        v.select_range(caret..caret, cx);
    });
    draw(vcx);
    settle(vcx);
    Opened {
        editor,
        fake,
        presses_above,
        other,
        events,
        vcx,
    }
}

fn advance(o: &mut Opened<'_>, ms: u64) {
    o.vcx.executor().advance_clock(Duration::from_millis(ms));
    o.vcx.run_until_parked();
}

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

fn run(o: &mut Opened<'_>, id: &str) {
    let ran = o
        .editor
        .update_in(o.vcx, |v, window, cx| v.run_command(id, window, cx));
    assert!(ran, "{id} is a command");
    o.vcx.run_until_parked();
    settle(o.vcx);
}

/// A key down and up (as the platform sends them), to the focused element.
fn key(o: &mut Opened<'_>, k: &'static str) {
    let keystroke = gpui::Keystroke::parse(k).unwrap();
    o.vcx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    o.vcx.simulate_event(gpui::KeyUpEvent { keystroke });
    o.vcx.run_until_parked();
    settle(o.vcx);
}

fn card(o: &Opened<'_>) -> Option<hacivat_ui_editor::HoverCardView> {
    o.vcx.read(|cx| o.editor.read(cx).hover_card())
}

fn card_bounds(o: &mut Opened<'_>) -> Option<gpui::Bounds<gpui::Pixels>> {
    o.vcx.debug_bounds("hover-card")
}

fn editor_focused(o: &mut Opened<'_>) -> bool {
    o.vcx
        .update(|window, cx| o.editor.read(cx).focus_handle(cx).is_focused(window))
}

fn card_focused(o: &mut Opened<'_>) -> bool {
    o.vcx
        .update(|window, cx| o.editor.read(cx).hover_focused(window))
}

/// The point over byte `offset` of the painted text (the middle of its row).
fn point_at(o: &Opened<'_>, offset: usize) -> gpui::Point<gpui::Pixels> {
    o.vcx.read(|cx| {
        let l = o.editor.read(cx).last_layout().expect("painted");
        let b = l.bounds_for_range(offset..offset + 1).expect("painted");
        point(b.left() + px(2.0), b.center().y)
    })
}

fn point_to(o: &mut Opened<'_>, offset: usize) {
    let p = point_at(o, offset);
    o.vcx.simulate_mouse_move(p, None, Modifiers::none());
    o.vcx.run_until_parked();
}

fn error_at(o: &mut Opened<'_>, range: Range<usize>, fix: Option<FixId>) {
    let version = o.vcx.read(|cx| o.editor.read(cx).snapshot().version);
    o.editor.update(o.vcx, |v, cx| {
        v.push_diagnostics(
            DiagnosticsPush {
                source: DiagSource::Safety,
                version,
                scope: None,
                items: vec![EditorDiagnostic {
                    range,
                    severity: Severity::Warning,
                    source: DiagSource::Safety,
                    message: "Comparing with = NULL is never true".into(),
                    code: Some("correctness.null-comparison".into()),
                    fixes: fix.into_iter().collect(),
                    stale: false,
                }],
            },
            cx,
        );
    });
    draw(o.vcx);
}

const SQL: &str = "SELECT name FROM users WHERE city = NULL;";

// ---- R-M5-14 -------------------------------------------------------------------------------------

/// The pointer rests over `users`: nothing is asked before 500 ms; then the service is asked
/// and its answer opens the card; typing closes it.
#[gpui::test]
fn hover_opens_after_500ms_and_closes_on_typing(cx: &mut TestAppContext) {
    let mut o = open_at(cx, SQL, 0, 0.0);
    let users = SQL.find("users").unwrap();
    point_to(&mut o, users + 2);
    advance(&mut o, 499);
    assert!(o.fake.asked.borrow().is_empty(), "nothing before 500 ms");
    assert!(card(&o).is_none());
    advance(&mut o, 1);
    settle(o.vcx);
    assert_eq!(o.fake.asked.borrow().as_slice(), &[users + 2]);
    let c = card(&o).expect("the card opened");
    assert_eq!(c.content.parts[0].title.as_ref(), "users");
    assert!(!c.keyboard);
    assert!(card_bounds(&mut o).is_some(), "drawn");
    assert!(
        editor_focused(&mut o),
        "the pointer's card never takes the focus"
    );
    // A move within the word keeps it; typing closes it.
    point_to(&mut o, users + 3);
    advance(&mut o, 600);
    assert_eq!(o.fake.asked.borrow().len(), 1, "not asked again");
    assert!(card(&o).is_some());
    type_text(&mut o, " ");
    settle(o.vcx);
    assert!(card(&o).is_none(), "typing closes it");
    assert!(card_bounds(&mut o).is_none());
}

/// The pointer leaving the word closes the card after a 300 ms grace; moving onto the card
/// within it keeps the card.
#[gpui::test]
fn the_pointer_has_a_grace_to_reach_the_card(cx: &mut TestAppContext) {
    let mut o = open_at(cx, SQL, 0, 0.0);
    let users = SQL.find("users").unwrap();
    point_to(&mut o, users + 1);
    advance(&mut o, 500);
    settle(o.vcx);
    assert!(card(&o).is_some());
    // Off the word, then onto the card within 300 ms.
    point_to(&mut o, 2);
    advance(&mut o, 200);
    let b = card_bounds(&mut o).expect("drawn");
    o.vcx
        .simulate_mouse_move(b.center(), None, Modifiers::none());
    o.vcx.run_until_parked();
    advance(&mut o, 400);
    assert!(card(&o).is_some(), "the pointer reached the card");
    // Off the card and the word: gone after the grace.
    point_to(&mut o, 2);
    advance(&mut o, 299);
    assert!(card(&o).is_some());
    advance(&mut o, 1);
    settle(o.vcx);
    assert!(card(&o).is_none());
}

// ---- keyboard and AccessKit ----------------------------------------------------------------------

/// `editor.show_info` opens the card at the caret with the keyboard left in the editor; the
/// card is an AccessKit tooltip named for the diagnostic (its rows describe it); a second
/// `editor.show_info` moves the focus onto its first button (Apply fix), Tab cycles the card's
/// buttons; the diagnostic under the caret is in the editor's own description.
#[gpui::test]
fn hover_is_reachable_by_keyboard_and_accesskit(cx: &mut TestAppContext) {
    let null = SQL.find("= NULL").unwrap();
    let mut o = open_at(cx, SQL, null + 2, 0.0);
    error_at(&mut o, null..null + 6, Some(FixId(7)));
    run(&mut o, "editor.show_info");
    let c = card(&o).expect("open");
    assert!(c.keyboard);
    assert_eq!(c.content.parts.len(), 1, "the diagnostic (no symbol here)");
    assert_eq!(
        c.content.parts[0].title.as_ref(),
        "Comparing with = NULL is never true"
    );
    assert!(editor_focused(&mut o), "the keyboard stays in the editor");
    a11y_record();
    draw(o.vcx);
    let decls = a11y_take();
    let tip = decls
        .iter()
        .find(|d| d.role == Some(Role::Tooltip))
        .expect("a tooltip node");
    assert_eq!(tip.name.as_ref(), "Comparing with = NULL is never true");
    assert!(
        tip.description
            .as_deref()
            .is_some_and(|d| d.contains("correctness.null-comparison")),
        "{:?}",
        tip.description
    );
    // The editor's own description says the diagnostic under the caret.
    let described = o.vcx.update(|window, cx| {
        o.editor.update(cx, |v, cx| {
            let focused = v.focus_handle(cx).is_focused(window);
            hacivat_ui_editor::a11y::declaration_of(v, focused, cx).description
        })
    });
    assert!(
        described
            .as_deref()
            .is_some_and(|d| d.contains("Comparing with = NULL is never true")),
        "{described:?}"
    );
    // The second show_info: the focus moves onto Apply fix.
    run(&mut o, "editor.show_info");
    assert!(card_focused(&mut o), "focus in the card");
    assert!(!editor_focused(&mut o));
    a11y_record();
    draw(o.vcx);
    let buttons: Vec<String> = a11y_take()
        .iter()
        .filter(|d| d.role == Some(Role::Button))
        .map(|d| d.name.to_string())
        .collect();
    assert!(buttons.iter().any(|b| b == "hv-hover-apply"), "{buttons:?}");
    // With one button, Tab stays on it (the cycle wraps inside the card).
    key(&mut o, "tab");
    assert!(card_focused(&mut o));
}

/// Escape on the focused card, or the card closing (its Apply fix ran), gives the focus back
/// to the editor, never to the window's root.
#[gpui::test]
fn hover_focus_returns_to_the_editor_on_escape_and_on_close(cx: &mut TestAppContext) {
    let null = SQL.find("= NULL").unwrap();
    let mut o = open_at(cx, SQL, null + 2, 0.0);
    error_at(&mut o, null..null + 6, Some(FixId(7)));
    run(&mut o, "editor.show_info");
    run(&mut o, "editor.show_info");
    assert!(card_focused(&mut o));
    key(&mut o, "escape");
    assert!(card(&o).is_none(), "Escape closes it");
    assert!(editor_focused(&mut o), "back to the editor");
    // Again, then Enter on Apply fix: the fix lands as one undo group and the card closes.
    run(&mut o, "editor.show_info");
    run(&mut o, "editor.show_info");
    assert!(card_focused(&mut o));
    key(&mut o, "enter");
    settle(o.vcx);
    assert_eq!(o.fake.fixes.borrow().as_slice(), &[FixId(7)]);
    let text = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().buffer.to_string());
    assert_eq!(text, "SELECT name FROM users WHERE city IS NULL;");
    assert!(card(&o).is_none(), "closed");
    assert!(editor_focused(&mut o), "back to the editor");
    run(&mut o, "editor.undo");
    let text = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().buffer.to_string());
    assert_eq!(text, SQL, "one undo group");
}

/// Escape in the editor closes a card opened there (the keyboard never left the editor).
#[gpui::test]
fn escape_in_the_editor_closes_the_card(cx: &mut TestAppContext) {
    let null = SQL.find("= NULL").unwrap();
    let mut o = open_at(cx, SQL, null + 2, 0.0);
    error_at(&mut o, null..null + 6, None);
    run(&mut o, "editor.show_problem");
    assert!(
        card(&o).is_some(),
        "Show problem opens the card at the caret's problem"
    );
    run(&mut o, "editor.escape");
    assert!(card(&o).is_none());
    assert!(editor_focused(&mut o));
}

/// The symbol part arrives with the diagnostic: the card holds both, the diagnostic first; the
/// Reveal action reaches the host as an event.
#[gpui::test]
fn the_card_joins_the_service_part_and_the_diagnostic(cx: &mut TestAppContext) {
    let users = SQL.find("users").unwrap();
    let mut o = open_at(cx, SQL, users + 1, 0.0);
    error_at(&mut o, users..users + 5, None);
    run(&mut o, "editor.show_info");
    let c = card(&o).expect("open");
    let titles: Vec<&str> = c.content.parts.iter().map(|p| p.title.as_ref()).collect();
    assert_eq!(titles, ["Comparing with = NULL is never true", "users"]);
}

// ---- placement (R-DF-8) --------------------------------------------------------------------------

/// The card hangs above the line when it fits under the code area's top, else below; the side is
/// kept while its content grows (a late part) and while the text scrolls; it never covers the
/// band above the editor and occludes what is under it.
#[gpui::test]
fn hover_side_is_chosen_once(cx: &mut TestAppContext) {
    // Line 12 holds the word: room above.
    let text = format!("{}{SQL}\n{}", "--\n".repeat(12), "--\n".repeat(30));
    let users = text.find("users").unwrap();
    let mut o = open_at(cx, &text, users + 1, 40.0);
    o.fake.hold.set(true);
    error_at(&mut o, users..users + 5, None);
    run(&mut o, "editor.show_info");
    let c = card(&o).expect("open with the diagnostic");
    assert_eq!(c.side, Some(PopupSide::Above));
    let first = card_bounds(&mut o).expect("drawn");
    let line_top = o
        .vcx
        .read(|cx| o.editor.read(cx).caret_bounds().unwrap().top());
    assert!(first.bottom() <= line_top, "{first:?} above {line_top:?}");
    // The symbol part lands: the card grows away from the line, the side kept.
    o.vcx.update(|_, cx| o.fake.release(cx));
    settle(o.vcx);
    assert_eq!(card(&o).unwrap().content.parts.len(), 2);
    let grown = card_bounds(&mut o).expect("drawn");
    assert!(grown.size.height > first.size.height, "{grown:?} {first:?}");
    assert_eq!(grown.bottom(), first.bottom(), "the edge at the line holds");
    assert_eq!(card(&o).unwrap().side, Some(PopupSide::Above));
    // Scroll the text down by 6 lines: the line nears the top and the card no longer fits
    // above; the side holds (its body scrolls) and the card never crosses the band above.
    o.vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(400.0), px(300.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-108.0))),
        ..Default::default()
    });
    draw(o.vcx);
    settle(o.vcx);
    assert_eq!(card(&o).map(|c| c.side), Some(Some(PopupSide::Above)));
    let top = o.vcx.debug_bounds("chrome-top").unwrap();
    if let Some(b) = card_bounds(&mut o) {
        assert!(b.top() >= top.bottom(), "{b:?} under {top:?}");
    }
    // A press on the card falls through to nothing.
    if let Some(b) = card_bounds(&mut o) {
        o.vcx.simulate_click(b.center(), Modifiers::none());
        assert_eq!(o.presses_above.get(), 0);
    }
}

/// A word on the first line has no room above: the card hangs below, and stays there.
#[gpui::test]
fn a_card_on_the_first_line_hangs_below(cx: &mut TestAppContext) {
    let users = SQL.find("users").unwrap();
    let mut o = open_at(cx, SQL, users + 1, 40.0);
    run(&mut o, "editor.show_info");
    assert_eq!(card(&o).unwrap().side, Some(PopupSide::Below));
    let b = card_bounds(&mut o).expect("drawn");
    let line_bottom = o
        .vcx
        .read(|cx| o.editor.read(cx).caret_bounds().unwrap().bottom());
    assert!(b.top() >= line_bottom - px(1.0), "{b:?}");
}

// ---- fix round 1 ---------------------------------------------------------------------------------

/// I1: the focus leaving the card for another stop closes it (the focus stays where it went);
/// coming back to the editor does not bring the card back.
#[gpui::test]
fn the_card_closes_when_the_focus_leaves_it_for_another_stop(cx: &mut TestAppContext) {
    let null = SQL.find("= NULL").unwrap();
    let mut o = open_at(cx, SQL, null + 2, 0.0);
    error_at(&mut o, null..null + 6, Some(FixId(7)));
    run(&mut o, "editor.show_info");
    run(&mut o, "editor.show_info");
    assert!(card_focused(&mut o));
    let other = o.other.clone();
    o.vcx.update(|window, cx| window.focus(&other, cx));
    settle(o.vcx);
    assert!(card(&o).is_none(), "closed when the focus left");
    assert!(
        o.vcx.update(|window, _| other.is_focused(window)),
        "the focus stays where it went"
    );
    // Back to the editor: no card comes back.
    o.editor.update_in(o.vcx, |v, window, cx| {
        let f = v.focus_handle(cx);
        window.focus(&f, cx);
    });
    settle(o.vcx);
    assert!(card(&o).is_none());
    assert!(card_bounds(&mut o).is_none());
}

/// I1: a card holding the focus (no button: the card itself) whose line scrolls away closes and
/// gives the focus back to the editor, never to the window's root.
#[gpui::test]
fn a_focused_card_whose_line_scrolls_away_returns_the_focus(cx: &mut TestAppContext) {
    let text = format!("{}{SQL}\n{}", "--\n".repeat(12), "--\n".repeat(60));
    let null = text.find("= NULL").unwrap();
    let mut o = open_at(cx, &text, null + 2, 0.0);
    error_at(&mut o, null..null + 6, None);
    run(&mut o, "editor.show_info");
    run(&mut o, "editor.show_info");
    assert!(card_focused(&mut o), "the card itself holds the focus");
    o.vcx.simulate_event(gpui::ScrollEvent {
        // Below the card (it occludes the wheel too).
        position: point(px(400.0), px(390.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-600.0))),
        ..Default::default()
    });
    draw(o.vcx);
    settle(o.vcx);
    assert!(card(&o).is_none(), "its line is gone");
    assert!(editor_focused(&mut o), "back to the editor");
}

/// Tab cycles the card's two buttons (Apply fix, then the service's Reveal) and wraps; the
/// service action reaches the host as `EditorEvent::HoverAction`.
#[gpui::test]
fn tab_cycles_two_buttons_and_the_service_action_reaches_the_host(cx: &mut TestAppContext) {
    let users = SQL.find("users").unwrap();
    let mut o = open_at(cx, SQL, users + 1, 0.0);
    error_at(&mut o, users..users + 5, Some(FixId(7)));
    run(&mut o, "editor.show_info");
    assert_eq!(card(&o).unwrap().content.parts.len(), 2);
    run(&mut o, "editor.show_info");
    assert!(card_focused(&mut o), "on Apply fix");
    key(&mut o, "tab");
    key(&mut o, "enter");
    settle(o.vcx);
    assert!(
        o.events
            .borrow()
            .iter()
            .any(|e| matches!(e, EditorEvent::HoverAction(42))),
        "Reveal reached the host"
    );
    assert!(o.fake.fixes.borrow().is_empty(), "the fix did not run");
    assert!(card(&o).is_none());
    assert!(editor_focused(&mut o));
    // Again: Tab, Tab wraps back to Apply fix; Shift+Tab goes back too.
    run(&mut o, "editor.show_info");
    run(&mut o, "editor.show_info");
    key(&mut o, "tab");
    key(&mut o, "tab");
    key(&mut o, "shift-tab");
    key(&mut o, "shift-tab");
    key(&mut o, "enter");
    settle(o.vcx);
    assert_eq!(o.fake.fixes.borrow().as_slice(), &[FixId(7)]);
}

/// An open card follows the field: a push that removes its diagnostic leaves the service's part
/// only; one that removes the last part closes it.
#[gpui::test]
fn an_open_card_follows_a_push(cx: &mut TestAppContext) {
    let users = SQL.find("users").unwrap();
    let mut o = open_at(cx, SQL, users + 1, 0.0);
    error_at(&mut o, users..users + 5, None);
    run(&mut o, "editor.show_info");
    assert_eq!(card(&o).unwrap().content.parts.len(), 2);
    let version = o.vcx.read(|cx| o.editor.read(cx).snapshot().version);
    o.editor.update(o.vcx, |v, cx| {
        v.push_diagnostics(
            DiagnosticsPush {
                source: DiagSource::Safety,
                version,
                scope: None,
                items: Vec::new(),
            },
            cx,
        );
    });
    settle(o.vcx);
    let titles: Vec<String> = card(&o)
        .expect("still open")
        .content
        .parts
        .iter()
        .map(|p| p.title.to_string())
        .collect();
    assert_eq!(titles, ["users"]);
    // A diagnostic-only card closes when its diagnostic goes.
    run(&mut o, "editor.escape");
    let null = SQL.find("= NULL").unwrap();
    o.editor
        .update(o.vcx, |v, cx| v.select_range(null + 1..null + 1, cx));
    error_at(&mut o, null..null + 6, None);
    run(&mut o, "editor.show_problem");
    assert!(card(&o).is_some());
    o.editor.update(o.vcx, |v, cx| {
        v.push_diagnostics(
            DiagnosticsPush {
                source: DiagSource::Safety,
                version,
                scope: None,
                items: Vec::new(),
            },
            cx,
        );
    });
    settle(o.vcx);
    assert!(card(&o).is_none());
}

/// Without the host's key names (no `ShortcutHints`), the footer names the command.
#[gpui::test]
fn the_footer_names_the_command_without_key_hints(cx: &mut TestAppContext) {
    let null = SQL.find("= NULL").unwrap();
    let mut o = open_at(cx, SQL, null + 2, 0.0);
    error_at(&mut o, null..null + 6, None);
    o.vcx.update(|_, cx| {
        cx.set_global(hacivat_ui::text::TextRegistry {
            enabled: true,
            frame: Vec::new(),
        })
    });
    run(&mut o, "editor.show_info");
    o.vcx.update(|_, cx| {
        cx.global_mut::<hacivat_ui::text::TextRegistry>()
            .frame
            .clear()
    });
    draw(o.vcx);
    let texts: Vec<String> = o.vcx.read(|cx| {
        cx.global::<hacivat_ui::text::TextRegistry>()
            .frame
            .iter()
            .map(|t| t.text.to_string())
            .collect()
    });
    assert!(
        texts
            .iter()
            .any(|t| t == "hv-hover-focus-hint key=hv-cmd-editor-show-info"),
        "{texts:?}"
    );
}

// ---- m5-t39x fix round 1 -------------------------------------------------------------------------

fn text(o: &Opened<'_>) -> String {
    o.vcx
        .read(|cx| o.editor.read(cx).snapshot().buffer.to_string())
}

fn said(o: &Opened<'_>) -> Option<String> {
    o.vcx
        .read(|cx| o.editor.read(cx).last_announcement())
        .map(|s| s.to_string())
}

fn apply(o: &mut Opened<'_>, fix: FixId) {
    o.editor.update(o.vcx, |v, cx| {
        v.apply_fix(fix, cx);
    });
    o.vcx.run_until_parked();
}

// ## m5-t39x-fr1 (I2)
/// A fix asked at one version whose answer (edits for that version) lands after the text moved
/// on is not applied: the text stays the edited one and the user hears why. Asked again at the
/// current version, the answer lands as one change, announced.
#[gpui::test]
fn a_fix_answered_after_an_edit_is_not_applied(cx: &mut TestAppContext) {
    let mut o = open_at(cx, SQL, SQL.len(), 0.0);
    o.fake.hold_fix.set(true);
    apply(&mut o, FixId(7));
    assert_eq!(o.fake.held_fixes.borrow().len(), 1, "the answer is held");
    // The text moves on before the answer lands (after the fix's place: its edits still fit).
    type_text(&mut o, " ");
    let edited = format!("{SQL} ");
    o.vcx.update(|_, cx| o.fake.release_fixes(cx));
    settle(o.vcx);
    assert_eq!(text(&o), edited, "the stale answer changed nothing");
    assert_eq!(said(&o).as_deref(), Some("hv-hover-fix-not-applied"));
    // At the current version it applies.
    apply(&mut o, FixId(7));
    o.vcx.update(|_, cx| o.fake.release_fixes(cx));
    settle(o.vcx);
    assert_eq!(text(&o), edited.replace("= NULL", "IS NULL"));
    assert_eq!(said(&o).as_deref(), Some("hv-hover-fix-applied"));
}

// ## m5-t39x-fr1 (M4)
/// A fix whose edits touch two places lands as one undo group: one undo restores both.
#[gpui::test]
fn a_fix_of_two_places_is_one_undo_group(cx: &mut TestAppContext) {
    let mut o = open_at(cx, SQL, 0, 0.0);
    o.fake.two_places.set(true);
    apply(&mut o, FixId(7));
    settle(o.vcx);
    assert_eq!(
        text(&o),
        "SELECT \"name\" FROM users WHERE city IS NULL;",
        "both places fixed"
    );
    run(&mut o, "editor.undo");
    assert_eq!(text(&o), SQL, "one undo restores both");
    run(&mut o, "editor.redo");
    assert_eq!(text(&o), "SELECT \"name\" FROM users WHERE city IS NULL;");
}

// ## m5-t39x-fr1 (M5)
/// An item the editor maps forward through an edit offers no fix (its id was the older
/// version's): no Apply fix in the card until the next push brings the new version's.
#[gpui::test]
fn a_mapped_item_offers_no_fix(cx: &mut TestAppContext) {
    let users = SQL.find("users").unwrap();
    let mut o = open_at(cx, SQL, SQL.len(), 0.0);
    error_at(&mut o, users..users + 5, Some(FixId(7)));
    let fixes = |o: &Opened<'_>| {
        o.vcx.read(|cx| {
            o.editor
                .read(cx)
                .drawn_diagnostics()
                .iter()
                .map(|d| d.fixes.len())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(fixes(&o), vec![1]);
    type_text(&mut o, " ");
    assert_eq!(fixes(&o), vec![0], "mapped: no fix");
    o.editor
        .update_in(o.vcx, |v, _, cx| v.select_range(users + 1..users + 1, cx));
    run(&mut o, "editor.show_info");
    let card = card(&o).expect("the card");
    let part = card
        .content
        .parts
        .iter()
        .find(|p| p.severity.is_some())
        .expect("the diagnostic's part");
    assert!(part.action.is_none(), "no Apply fix: {:?}", part.action);
    // The next push offers the new version's fix again.
    error_at(&mut o, users..users + 5, Some(FixId(8)));
    assert_eq!(fixes(&o), vec![1]);
}
