//! M5 Task 12a: replace in the editor view (UI-EDIT-22 replace half). The matcher and the
//! replacer are the host's (here a literal matcher and a literal replacer); the editor replaces
//! every match as one undo group off the UI thread, replaces the current match and steps, and
//! refuses in a read-only editor. The regex groups and the Turkish-tolerant rule are the app's
//! (`hacivat-app/tests/find_bar.rs`, block `## m5-t12a`). Tests wait on conditions
//! (`run_until_parked`), never on time; the wall-clock check is `--ignored` with
//! `HACIVAT_PERF=1` (release), as M3c's find measured its 20 MB count.
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, Focusable as _, IntoElement,
    ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, px,
};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::{
    DocId, EditorConfig, EditorEvent, EditorView, FailClosedService, FindMatcher, ReplaceNote,
    ReplaceRefused, Replacer,
};

struct Host {
    editor: Entity<EditorView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(800.0)).h(px(600.0)).child(self.editor.clone())
    }
}

/// A case-sensitive literal matcher that counts its calls (and the thread of the last one).
struct Lit {
    needle: &'static str,
    calls: Arc<AtomicUsize>,
}

impl Lit {
    fn new(needle: &'static str) -> Arc<Self> {
        Arc::new(Lit {
            needle,
            calls: Arc::default(),
        })
    }
}

impl FindMatcher for Lit {
    fn find(&self, hay: &str, from: usize) -> Option<Range<usize>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let i = hay.get(from..)?.find(self.needle)?;
        Some(from + i..from + i + self.needle.len())
    }
    fn find_back(&self, hay: &str, before: usize) -> Option<Range<usize>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let i = hay.get(..before)?.rfind(self.needle)?;
        Some(i..i + self.needle.len())
    }
}

/// The same text for every match, counting its calls.
struct To {
    text: &'static str,
    calls: Arc<AtomicUsize>,
}

impl To {
    fn new(text: &'static str) -> Arc<Self> {
        Arc::new(To {
            text,
            calls: Arc::default(),
        })
    }
}

impl Replacer for To {
    fn replacement(&self, _: &str, _: Range<usize>) -> Option<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Some(self.text.to_owned())
    }
}

struct Opened<'a> {
    editor: Entity<EditorView>,
    events: Rc<RefCell<Vec<EditorEvent>>>,
    vcx: &'a mut VisualTestContext,
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
}

/// Opens `text` with a caret at `caret` under `config`, focused and drawn.
fn open_with<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    caret: usize,
    config: EditorConfig,
) -> Opened<'a> {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let text = text.to_string();
    let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
    let out = slot.clone();
    let (_, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(120),
                &text,
                config,
                Rc::new(FailClosedService),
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
        v.select_range(caret..caret, cx);
    });
    draw(vcx);
    events.borrow_mut().clear();
    Opened {
        editor,
        events,
        vcx,
    }
}

fn open<'a>(cx: &'a mut TestAppContext, text: &str, caret: usize) -> Opened<'a> {
    open_with(cx, text, caret, EditorConfig::default())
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

fn set(o: &mut Opened<'_>, m: Arc<Lit>) {
    o.editor.update(o.vcx, |v, cx| v.set_find(Some(m), cx));
    o.vcx.run_until_parked();
}

fn run_cmd(o: &mut Opened<'_>, id: &str) {
    let ran = o
        .editor
        .update_in(o.vcx, |v, window, cx| v.run_command(id, window, cx));
    assert!(ran, "{id}");
    o.vcx.run_until_parked();
}

fn can_undo(o: &Opened<'_>) -> bool {
    o.vcx
        .read(|cx| hacivat_ui_editor::commands::can_undo(o.editor.read(cx)))
}

/// ALG UI-EDIT-22 step 8: every match replaced in one transaction, one undo group: one undo
/// gives the text back, one redo replaces again. Typing before it stays its own group, and a
/// replacement that makes new matches is not searched again.
#[gpui::test]
fn replace_all_is_one_undo_group(cx: &mut TestAppContext) {
    let mut o = open(cx, "a x a x a", 9);
    // Typed first: its own group, which Replace all never joins.
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.select_range(9..9, cx);
        v.run_command("editor.newline", window, cx);
    });
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "a x a x a\n");
    set(&mut o, Lit::new("a"));
    let started = o
        .editor
        .update(o.vcx, |v, cx| v.replace_all_matches(To::new("aa"), cx));
    assert_eq!(started, Ok(()));
    assert!(
        o.vcx.read(|cx| o.editor.read(cx).replace_status().running),
        "it runs in the background"
    );
    o.vcx.run_until_parked();
    assert_eq!(
        text(&o),
        "aa x aa x aa\n",
        "the new `a`s are not searched again"
    );
    let status = o.vcx.read(|cx| o.editor.read(cx).replace_status());
    assert_eq!((status.running, status.done), (false, Some(3)));
    // The caret mapped through the change: still at the start of the second line.
    assert_eq!(main_range(&o), 13..13);
    // One undo takes every replacement back, and only them.
    run_cmd(&mut o, "editor.undo");
    assert_eq!(text(&o), "a x a x a\n");
    assert_eq!(
        o.vcx.read(|cx| o.editor.read(cx).replace_status().done),
        None,
        "the note goes with the text Replace all made"
    );
    run_cmd(&mut o, "editor.redo");
    assert_eq!(text(&o), "aa x aa x aa\n");
    run_cmd(&mut o, "editor.undo");
    run_cmd(&mut o, "editor.undo");
    assert_eq!(text(&o), "a x a x a", "the typing was its own group");
    assert!(!can_undo(&o));
}

/// Replace with the main selection on a match replaces it (its own undo group), puts the caret
/// after the new text and selects the next match; off a match it only selects the next one.
#[gpui::test]
fn replace_next_replaces_the_current_match_and_steps(cx: &mut TestAppContext) {
    let mut o = open(cx, "a x a x a", 0);
    set(&mut o, Lit::new("a"));
    // The caret is not a match: the first press selects the next match only.
    o.editor
        .update(o.vcx, |v, cx| v.replace_next(To::new("bb"), cx))
        .unwrap();
    o.vcx.run_until_parked();
    assert_eq!((text(&o), main_range(&o)), ("a x a x a".into(), 0..1));
    // On a match: replaced, and the next match is selected.
    o.editor
        .update(o.vcx, |v, cx| v.replace_next(To::new("bb"), cx))
        .unwrap();
    o.vcx.run_until_parked();
    assert_eq!((text(&o), main_range(&o)), ("bb x a x a".into(), 5..6));
    o.editor
        .update(o.vcx, |v, cx| v.replace_next(To::new("bb"), cx))
        .unwrap();
    o.vcx.run_until_parked();
    // The next match is the last `a` (the `bb`s are not matches).
    assert_eq!((text(&o), main_range(&o)), ("bb x bb x a".into(), 10..11));
    // Each replacement is its own undo group.
    run_cmd(&mut o, "editor.undo");
    assert_eq!(text(&o), "bb x a x a");
    run_cmd(&mut o, "editor.undo");
    assert_eq!(text(&o), "a x a x a");
}

/// `EditorConfig::read_only` refuses both, and changes nothing; a Replace all started on a
/// writable editor that became read-only before it landed lands nothing.
#[gpui::test]
fn replace_refused_in_a_read_only_editor(cx: &mut TestAppContext) {
    let ro = EditorConfig {
        read_only: true,
        ..EditorConfig::default()
    };
    let mut o = open_with(cx, "a x a", 0, ro);
    set(&mut o, Lit::new("a"));
    let (all, next) = o.editor.update(o.vcx, |v, cx| {
        (
            v.replace_all_matches(To::new("b"), cx),
            v.replace_next(To::new("b"), cx),
        )
    });
    assert_eq!(all, Err(ReplaceRefused::ReadOnly));
    assert_eq!(next, Err(ReplaceRefused::ReadOnly));
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "a x a");
    assert!(!o.vcx.read(|cx| o.editor.read(cx).replace_status().running));
    // Writable when it starts, read-only when it lands.
    o.editor.update(o.vcx, |v, cx| {
        v.set_config(EditorConfig::default(), cx);
        v.replace_all_matches(To::new("b"), cx).unwrap();
        v.set_config(
            EditorConfig {
                read_only: true,
                ..EditorConfig::default()
            },
            cx,
        );
    });
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "a x a");
    assert_eq!(
        o.vcx.read(|cx| o.editor.read(cx).replace_status().done),
        None
    );
    // Without a query there is nothing to replace.
    o.editor.update(o.vcx, |v, cx| {
        v.set_config(EditorConfig::default(), cx);
        v.set_find(None, cx);
    });
    let none = o
        .editor
        .update(o.vcx, |v, cx| v.replace_all_matches(To::new("b"), cx));
    assert_eq!(none, Err(ReplaceRefused::NoQuery));
}

/// Replace all searches and edits nothing on the UI thread: at the call's return the matcher
/// and the replacer were never asked; the landing swaps in a text built and measured off the
/// UI thread (no bytes edited in the rope in place, no line measured). Typing while it runs
/// makes it run again over the new text.
#[gpui::test]
fn replace_all_never_searches_or_edits_on_the_ui_thread(cx: &mut TestAppContext) {
    let line = "INSERT INTO t (id, name) VALUES (1, 'abc');\n";
    let doc = line.repeat((4 << 20) / line.len());
    let mut o = open(cx, &doc, 0);
    let m = Lit::new("name");
    let found = m.calls.clone();
    set(&mut o, m);
    let before = o.vcx.read(|cx| o.editor.read(cx).ui_work());
    let r = To::new("full_name");
    let asked = r.calls.clone();
    found.store(0, Ordering::SeqCst);
    o.editor
        .update(o.vcx, |v, cx| v.replace_all_matches(r, cx))
        .unwrap();
    assert_eq!(
        found.load(Ordering::SeqCst),
        0,
        "no search on the UI thread"
    );
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "no replacement on the UI thread"
    );
    o.vcx.run_until_parked();
    let n = doc.len() / line.len();
    let after = text(&o);
    assert_eq!(after.matches("full_name").count(), n);
    assert_eq!(after.len(), doc.len() + n * "full_".len());
    let work = o.vcx.read(|cx| o.editor.read(cx).ui_work());
    assert_eq!(
        work, before,
        "the landing edited and measured nothing in place"
    );
    assert_eq!(
        o.vcx.read(|cx| o.editor.read(cx).replace_status().done),
        Some(u32::try_from(n).unwrap())
    );

    // An edit while it runs: it runs again over the new text.
    run_cmd(&mut o, "editor.undo");
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_all_matches(To::new("full_name"), cx).unwrap();
        v.select_range(0..0, cx);
        v.run_command("editor.newline", window, cx);
    });
    o.vcx.run_until_parked();
    let after = text(&o);
    assert!(after.starts_with("\nINSERT INTO t (id, full_name)"));
    assert_eq!(after.matches("full_name").count(), n);
    assert_eq!(after.matches(" name").count(), 0);
}

/// `editor.replace` asks the host for the replace row, seeded as find is; `editor.replace_all`
/// asks it to replace every match. Neither edits by itself.
#[gpui::test]
fn replace_commands_ask_the_host(cx: &mut TestAppContext) {
    let mut o = open(cx, "SELECT ab FROM t", 0);
    o.editor.update(o.vcx, |v, cx| v.select_range(7..9, cx));
    o.events.borrow_mut().clear();
    run_cmd(&mut o, "editor.replace");
    run_cmd(&mut o, "editor.replace_all");
    let asked: Vec<(Option<String>, bool)> = o
        .events
        .borrow()
        .iter()
        .filter_map(|e| match e {
            EditorEvent::ReplaceRequested { seed, all } => Some((seed.clone(), *all)),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [(Some("ab".to_owned()), false), (None, true)]);
    assert_eq!(text(&o), "SELECT ab FROM t");
    assert_eq!(main_range(&o), 7..9);
}

// ## m5-t12a fix round 1

fn status(o: &Opened<'_>) -> hacivat_ui_editor::ReplaceStatus {
    o.vcx.read(|cx| o.editor.read(cx).replace_status())
}

/// Types a line break at the end: an earlier edit of its own, which ⌘Z must undo afterwards.
fn earlier_edit(o: &mut Opened<'_>) {
    let end = text(o).len();
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.select_range(end..end, cx);
        v.run_command("editor.newline", window, cx);
    });
    o.vcx.run_until_parked();
}

/// A matcher that finds only zero-length matches (a `^`).
struct Empty;

impl FindMatcher for Empty {
    fn find(&self, hay: &str, from: usize) -> Option<Range<usize>> {
        (from <= hay.len()).then_some(from..from)
    }
    fn find_back(&self, _: &str, before: usize) -> Option<Range<usize>> {
        Some(before..before)
    }
}

/// A broken matcher: it finds `ş` but answers only its first byte (a range inside a
/// character, which no edit may cut).
struct HalfChar;

impl FindMatcher for HalfChar {
    fn find(&self, hay: &str, from: usize) -> Option<Range<usize>> {
        let i = hay.get(from..)?.find('ş')?;
        Some(from + i..from + i + 1)
    }
    fn find_back(&self, _: &str, _: usize) -> Option<Range<usize>> {
        None
    }
}

/// I1: a Replace all that changes nothing (no match, only zero-length matches, every
/// replacement equal to its match) edits nothing, says "Replaced" never, notes `Unchanged`,
/// and adds nothing to the history: ⌘Z then undoes the earlier edit.
#[gpui::test]
fn a_replace_all_that_changes_nothing_says_so_and_adds_no_undo(cx: &mut TestAppContext) {
    let mut o = open(cx, "a x a", 0);
    earlier_edit(&mut o);
    let cases: [(Arc<dyn FindMatcher>, &'static str); 3] = [
        (Lit::new("zz"), "b"),
        (Arc::new(Empty), "b"),
        (Lit::new("a"), "a"),
    ];
    for (m, with) in cases {
        o.editor.update(o.vcx, |v, cx| v.set_find(Some(m), cx));
        o.vcx.run_until_parked();
        o.editor
            .update(o.vcx, |v, cx| v.replace_all_matches(To::new(with), cx))
            .unwrap();
        o.vcx.run_until_parked();
        assert_eq!(text(&o), "a x a\n");
        let s = status(&o);
        assert_eq!(
            (s.done, s.note),
            (None, Some(ReplaceNote::Unchanged)),
            "{with}"
        );
    }
    run_cmd(&mut o, "editor.undo");
    assert_eq!(text(&o), "a x a", "⌘Z undid the earlier edit");
    assert_eq!(
        status(&o).note,
        None,
        "the note goes with the text it was for"
    );
}

/// I1: a change that cannot be built (a matcher that answers a range inside a character) is a
/// failure: nothing is edited, the note says so, and ⌘Z undoes the earlier edit only.
#[gpui::test]
fn a_replace_all_that_cannot_be_built_fails_without_an_edit(cx: &mut TestAppContext) {
    let mut o = open(cx, "ş x ş", 0);
    earlier_edit(&mut o);
    o.editor
        .update(o.vcx, |v, cx| v.set_find(Some(Arc::new(HalfChar)), cx));
    o.vcx.run_until_parked();
    o.editor
        .update(o.vcx, |v, cx| v.replace_all_matches(To::new("b"), cx))
        .unwrap();
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "ş x ş\n");
    let s = status(&o);
    assert_eq!((s.done, s.note), (None, Some(ReplaceNote::Failed)));
    run_cmd(&mut o, "editor.undo");
    assert_eq!(text(&o), "ş x ş");
    assert!(!can_undo(&o));
}

/// Minor 2: a Replace all whose text keeps changing under it (a composition holds the editor's
/// edits) runs again at most `MAX_RETRIES` times, then stops and says so; nothing is replaced.
#[gpui::test]
fn a_replace_all_gives_up_while_the_text_keeps_changing(cx: &mut TestAppContext) {
    let mut o = open(cx, "a x a", 5);
    set(&mut o, Lit::new("a"));
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_all_matches(To::new("b"), cx).unwrap();
        v.replace_and_mark_text_in_range(None, "ş", None, window, cx);
    });
    o.vcx.run_until_parked();
    let s = status(&o);
    assert_eq!(
        (s.running, s.done, s.note),
        (false, None, Some(ReplaceNote::GaveUp))
    );
    assert_eq!(text(&o), "a x aş", "only the composition's text");
}

/// Minor 1: Replace (next) while a Replace all runs is refused and cancels nothing.
#[gpui::test]
fn replace_next_waits_for_a_running_replace_all(cx: &mut TestAppContext) {
    let mut o = open(cx, "a x a", 0);
    set(&mut o, Lit::new("a"));
    let next = o.editor.update(o.vcx, |v, cx| {
        v.replace_all_matches(To::new("b"), cx).unwrap();
        v.replace_next(To::new("c"), cx)
    });
    assert_eq!(next, Err(ReplaceRefused::Busy));
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "b x b");
    assert_eq!(status(&o).done, Some(2));
}

/// Minor 3: with several carets Replace only steps (one match selected), decided when asked.
#[gpui::test]
fn replace_next_with_several_carets_only_steps(cx: &mut TestAppContext) {
    let mut o = open(cx, "a x a x a", 0);
    set(&mut o, Lit::new("a"));
    run_cmd(&mut o, "editor.select_all_occurrences");
    assert_eq!(
        o.vcx
            .read(|cx| o.editor.read(cx).snapshot().selection.ranges().len()),
        3
    );
    o.editor
        .update(o.vcx, |v, cx| v.replace_next(To::new("b"), cx))
        .unwrap();
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "a x a x a", "nothing replaced");
    let sel = o.vcx.read(|cx| o.editor.read(cx).snapshot().selection);
    assert_eq!(sel.ranges().len(), 1, "one match selected");
}

/// Minor 4: a new query (or none: the bar closed) drops a running Replace all.
#[gpui::test]
fn a_new_query_drops_a_running_replace_all(cx: &mut TestAppContext) {
    let mut o = open(cx, "a x a", 0);
    set(&mut o, Lit::new("a"));
    o.editor.update(o.vcx, |v, cx| {
        v.replace_all_matches(To::new("b"), cx).unwrap();
        v.set_find(Some(Lit::new("x")), cx);
    });
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "a x a");
    assert!(!status(&o).running);
    o.editor.update(o.vcx, |v, cx| {
        v.replace_all_matches(To::new("y"), cx).unwrap();
        v.set_find(None, cx);
    });
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "a x a");
    assert_eq!(status(&o), hacivat_ui_editor::ReplaceStatus::default());
}

/// Minor 6: a Replace (next) that started on a writable editor lands nothing once the editor
/// is read-only.
#[gpui::test]
fn replace_next_lands_nothing_once_the_editor_is_read_only(cx: &mut TestAppContext) {
    let mut o = open(cx, "a x a", 0);
    set(&mut o, Lit::new("a"));
    o.editor.update(o.vcx, |v, cx| v.select_range(0..1, cx));
    o.editor.update(o.vcx, |v, cx| {
        v.replace_next(To::new("b"), cx).unwrap();
        v.set_config(
            EditorConfig {
                read_only: true,
                ..EditorConfig::default()
            },
            cx,
        );
    });
    o.vcx.run_until_parked();
    assert_eq!(text(&o), "a x a");
    assert!(!can_undo(&o));
}

/// UI-EDIT-22 (Task 12a), the pipeline at 20 MB, as M3c's find measured its count and its
/// step's UI-thread share: the keystroke's call (a rope clone and a spawn) is ≤ 2 ms whatever
/// the matches; the search, the replacements, the new text and its longest line are the
/// background executor's (`whole_ms`). The landing (the swap, the model's checks and inverse,
/// the fan-out) does no O(document) work: ≤ 2 ms for one match in 20 MB. It is O(matches)
/// (the model snaps and inverts each replaced range), a one-off cost of an explicit action,
/// not a keystroke's (ruling R-M5-62): ≤ 16 ms (one frame) up to 10,000 matches (9,930 here);
/// 476,625 matches are printed, not bounded (Task 43 carries the fix). Release build,
/// `HACIVAT_PERF=1` (without it the test says so and checks nothing); the bound on the work
/// itself is `replace_all_never_searches_or_edits_on_the_ui_thread` (always on).
#[gpui::test]
#[ignore = "perf"]
fn replace_all_runs_off_the_ui_thread_on_20mb(cx: &mut TestAppContext) {
    if std::env::var_os("HACIVAT_PERF").is_none() {
        println!("HV-FACT m5-t12a replace_all_ui_share=SKIP reason=HACIVAT_PERF_unset");
        return;
    }
    #[cfg(feature = "test-support")]
    {
        use hacivat_ui_editor::replace::seam;
        let hit = "INSERT INTO t (id, name) VALUES (1, 'abc');\n";
        let miss = "INSERT INTO t (id, nome) VALUES (1, 'abc');\n";
        let lines = 20 * (1 << 20) / hit.len();
        // One match in the middle, every 48th line (9,930 matches), every line (476,625).
        let one: String = (0..lines)
            .map(|i| if i == lines / 2 { hit } else { miss })
            .collect();
        let sparse: String = (0..lines)
            .map(|i| if i % 48 == 0 { hit } else { miss })
            .collect();
        let dense = hit.repeat(lines);
        let mut o = open(cx, &one, 0);
        set(&mut o, Lit::new("name"));
        for (case, doc) in [("one", one), ("sparse", sparse), ("dense", dense)] {
            let n = doc.matches("name").count();
            o.editor.update(o.vcx, |v, cx| {
                v.set_text(&doc, cx);
                v.select_range(0..0, cx);
            });
            o.vcx.run_until_parked();
            // The keystroke's call.
            let at = std::time::Instant::now();
            o.editor
                .update(o.vcx, |v, cx| {
                    v.replace_all_matches(To::new("full_name"), cx)
                })
                .unwrap();
            let call = at.elapsed();
            let at = std::time::Instant::now();
            o.vcx.run_until_parked();
            let whole = at.elapsed();
            assert_eq!(text(&o).matches("full_name").count(), n);
            run_cmd(&mut o, "editor.undo");
            // The landing alone: the background half is run here, outside the measure.
            let built = o
                .vcx
                .read(|cx| seam::build(o.editor.read(cx), &*To::new("full_name")))
                .expect("replace is allowed");
            let at = std::time::Instant::now();
            o.editor.update(o.vcx, |v, cx| seam::land(v, built, cx));
            let landing = at.elapsed();
            o.vcx.run_until_parked();
            assert_eq!(text(&o).matches("full_name").count(), n);
            println!(
                "HV-FACT m5-t12a replace_all_20mb case={case} matches={n} call_us={} \
                 landing_us={} whole_ms={}",
                call.as_micros(),
                landing.as_micros(),
                whole.as_millis()
            );
            assert!(call.as_micros() <= 2_000, "{case}: call {call:?}");
            if n == 1 {
                assert!(landing.as_micros() <= 2_000, "{case}: landing {landing:?}");
            }
            // ## m5-t12a (R-M5-62): one frame up to 10,000 matches.
            if n <= 10_000 {
                assert!(landing.as_micros() <= 16_000, "{case}: landing {landing:?}");
            }
        }
    }
    #[cfg(not(feature = "test-support"))]
    {
        let _ = cx;
        println!("HV-FACT m5-t12a replace_all_ui_share=SKIP reason=test-support_off");
    }
}
