// ## m5-t40-format
//! M5 Task 40: the editor's format commands (`editor.reformat`, `editor.reformat_file`,
//! `editor.keyword_case`) over a fake service: the scope they ask for, the answer landing as one
//! undo group with the carets kept by their anchors, an answer for an older text changing
//! nothing, and a read-only editor asking nothing. The real service is `hacivat-sql-editor`'s
//! (`tests/format_m5.rs`) and the app's (`hacivat-app/tests/format_m5.rs`).

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, Focusable as _, IntoElement,
    ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, px,
};
use hacivat_text::{ChangeDesc, Snapshot, TokenOracle};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::{
    DecorationSource, DocContext, DocId, EditorConfig, EditorEvent, EditorView, ExecAction, ExecAt,
    ExecPreview, FormatOutcome, FormatReply, FormatScope, InvalidateFn, LanguageService, NoTokens,
    RequestId, StatementSpan,
};
use smallvec::SmallVec;

/// What the fake was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    Format(u64, FormatScope),
    KeywordCase(u64, FormatScope),
}

/// A service that answers a format with fixed edits (computed from the text it was given).
#[derive(Default)]
struct Fake {
    text: RefCell<String>,
    asked: RefCell<Vec<Asked>>,
    /// Held replies (answered by `release`).
    held: RefCell<Vec<(u64, FormatReply)>>,
}

impl Fake {
    /// The edits that upper-case every `select` and squeeze each run of blanks to one.
    fn edits(text: &str) -> Vec<(Range<usize>, Arc<str>)> {
        let mut out = Vec::new();
        let mut i = 0;
        let b = text.as_bytes();
        while i < b.len() {
            if text[i..].starts_with("select") {
                out.push((i..i + 6, Arc::from("SELECT")));
                i += 6;
            } else if b[i] == b' ' {
                let s = i;
                while i < b.len() && b[i] == b' ' {
                    i += 1;
                }
                if i - s > 1 {
                    out.push((s..i, Arc::from(" ")));
                }
            } else {
                i += 1;
            }
        }
        out
    }

    fn release(&self, cx: &mut gpui::App) {
        let held = std::mem::take(&mut *self.held.borrow_mut());
        for (version, reply) in held {
            let edits = Fake::edits(&self.text.borrow());
            reply(
                FormatOutcome {
                    version,
                    formatted: 1,
                    edits: Arc::from(edits),
                    skipped: SmallVec::new(),
                    keyword_case_only: false,
                    selected: 1,
                },
                cx,
            );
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
    fn format(
        &self,
        _: DocId,
        version: u64,
        scope: FormatScope,
        reply: FormatReply,
        _: &mut gpui::App,
    ) -> RequestId {
        self.asked.borrow_mut().push(Asked::Format(version, scope));
        self.held.borrow_mut().push((version, reply));
        RequestId::new(1)
    }
    fn keyword_case(
        &self,
        _: DocId,
        version: u64,
        scope: FormatScope,
        reply: FormatReply,
        _: &mut gpui::App,
    ) -> RequestId {
        self.asked
            .borrow_mut()
            .push(Asked::KeywordCase(version, scope));
        self.held.borrow_mut().push((version, reply));
        RequestId::new(2)
    }
}

struct Host {
    editor: Entity<EditorView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(800.0)).h(px(600.0)).child(self.editor.clone())
    }
}

struct Opened<'a> {
    editor: Entity<EditorView>,
    fake: Rc<Fake>,
    events: Rc<RefCell<Vec<EditorEvent>>>,
    vcx: &'a mut VisualTestContext,
}

fn open_with<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    sel: Range<usize>,
    config: EditorConfig,
) -> Opened<'a> {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let text = text.to_string();
    let fake = Rc::new(Fake::default());
    let service = fake.clone();
    let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
    let out = slot.clone();
    let (_, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(140),
                &text,
                config,
                service,
                Rc::new(|_: &gpui::App| "Console 1".into()),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        Host { editor }
    });
    let editor = slot.borrow().clone().unwrap();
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
        v.select_range(sel, cx);
    });
    vcx.run_until_parked();
    events.borrow_mut().clear();
    Opened {
        editor,
        fake,
        events,
        vcx,
    }
}

fn open<'a>(cx: &'a mut TestAppContext, text: &str, sel: Range<usize>) -> Opened<'a> {
    open_with(cx, text, sel, EditorConfig::default())
}

fn text(o: &Opened<'_>) -> String {
    o.vcx.read(|cx| {
        let b = o.editor.read(cx).snapshot().buffer;
        b.slice(0..b.len_bytes()).into_owned()
    })
}

fn main_range(o: &Opened<'_>) -> Range<usize> {
    o.vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().range())
}

fn run(o: &mut Opened<'_>, id: &str) {
    let ran = o
        .editor
        .update_in(o.vcx, |v, window, cx| v.run_command(id, window, cx));
    assert!(ran, "{id}");
    o.vcx.run_until_parked();
}

fn release(o: &mut Opened<'_>) {
    let fake = o.fake.clone();
    o.vcx.update(|_, cx| fake.release(cx));
    o.vcx.run_until_parked();
}

fn formatted(o: &Opened<'_>) -> Vec<bool> {
    o.events
        .borrow()
        .iter()
        .filter_map(|e| match e {
            EditorEvent::Formatted { applied, .. } => Some(*applied),
            _ => None,
        })
        .collect()
}

#[gpui::test]
fn reformat_lands_as_one_undo_group_and_keeps_the_caret(cx: &mut TestAppContext) {
    // The caret in "sel|ect" of the second statement.
    let mut o = open(cx, "select   1;\nselect    2", 15..15);
    run(&mut o, "editor.reformat");
    assert_eq!(
        *o.fake.asked.borrow(),
        vec![Asked::Format(0, FormatScope::Caret(15))]
    );
    release(&mut o);
    assert_eq!(text(&o), "SELECT 1;\nSELECT 2");
    // The caret keeps its column in the re-cased word.
    assert_eq!(main_range(&o), 13..13);
    assert_eq!(formatted(&o), vec![true]);
    // One undo takes the whole format back.
    run(&mut o, "editor.undo");
    assert_eq!(text(&o), "select   1;\nselect    2");
    run(&mut o, "editor.redo");
    assert_eq!(text(&o), "SELECT 1;\nSELECT 2");
}

#[gpui::test]
fn the_selection_and_the_file_are_the_asked_scopes(cx: &mut TestAppContext) {
    let mut o = open(cx, "select 1;\nselect 2", 2..12);
    run(&mut o, "editor.reformat");
    run(&mut o, "editor.reformat_file");
    run(&mut o, "editor.keyword_case");
    assert_eq!(
        *o.fake.asked.borrow(),
        vec![
            Asked::Format(0, FormatScope::Selections(std::iter::once(2..12).collect())),
            Asked::Format(0, FormatScope::Document),
            Asked::KeywordCase(0, FormatScope::Selections(std::iter::once(2..12).collect())),
        ]
    );
}

#[gpui::test]
fn an_answer_for_an_older_text_changes_nothing(cx: &mut TestAppContext) {
    let mut o = open(cx, "select   1", 10..10);
    run(&mut o, "editor.reformat");
    // The user types before the answer lands.
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_text_in_range(None, "x", window, cx);
    });
    o.vcx.run_until_parked();
    let before = text(&o);
    release(&mut o);
    assert_eq!(text(&o), before);
    assert_eq!(formatted(&o), vec![false]);
}

#[gpui::test]
fn a_read_only_editor_asks_nothing(cx: &mut TestAppContext) {
    let config = EditorConfig {
        read_only: true,
        ..EditorConfig::default()
    };
    let mut o = open_with(cx, "select   1", 0..0, config);
    run(&mut o, "editor.reformat");
    run(&mut o, "editor.keyword_case");
    assert!(o.fake.asked.borrow().is_empty());
}
