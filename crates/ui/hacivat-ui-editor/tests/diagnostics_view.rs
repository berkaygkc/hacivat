// ## m5-t08-diagnostics
//! M5 Task 8: the diagnostics field in the editor (UI-EDIT-18 editor half), against a fake
//! `LanguageService` (statements split at `;`). Pushes replace one source's items in one
//! statement; a parse error in the statement that holds the caret waits until the caret leaves
//! it or 1 s of idle passes (R-M5-13), and a shown one never blinks while the user types; an
//! edit marks an execution error stale (dimmed, `text_3`); at most 1,000 items are drawn and 20
//! squiggle runs per line; F8 moves to the next problem, unfolding and centring; a zero-length
//! error draws one cell; red is drawn only for errors (Hue Is Meaning, R-M5-41); the gutter's
//! diagnostics column (x 22–34) never covers the secret key, the ▶ or the fold chevrons.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext as _, Bounds, Context, Entity, EntityInputHandler as _, Focusable as _, Hsla,
    IntoElement, Modifiers, ParentElement as _, Pixels, Render, SharedString, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px,
};
use hacivat_text::{ChangeDesc, FoldKind, FoldRange, Snapshot, TokenOracle};
use hacivat_ui::icon::{IconName, icon_record, icon_take};
use hacivat_ui::l10n::{UiArg, UiText, UiTextProvider};
use hacivat_ui::text::TextFn;
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::{
    Confidence, DecorationSource, DiagSource, DiagnosticsPush, DocContext, DocId, EditorConfig,
    EditorDiagnostic, EditorView, ExecAction, ExecAt, ExecPreview, InvalidateFn, LanguageService,
    LineMark, NoTokens, Severity, StatementSpan,
};
use smallvec::SmallVec;

// ---- the fake service ------------------------------------------------------------------------

/// Statements end at `;` (the `;` included); folds are what the test sets.
#[derive(Default)]
struct Fake {
    text: RefCell<String>,
    folds: RefCell<Vec<FoldRange>>,
}

impl Fake {
    fn spans(&self) -> Vec<Range<usize>> {
        let text = self.text.borrow();
        let mut out = Vec::new();
        let mut start = 0;
        for (i, c) in text.char_indices() {
            if c == ';' {
                out.push(start..i + 1);
                start = i + 1;
            }
        }
        if start < text.len() {
            out.push(start..text.len());
        }
        // Each statement starts at its first non-space byte (the smart range keeps the rest).
        out.into_iter()
            .map(|r| {
                let lead = text[r.clone()].len() - text[r.clone()].trim_start().len();
                (r.start + lead).min(r.end)..r.end
            })
            .collect()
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
    fn statements(&self, _: DocId, _: u64, r: Range<usize>) -> Arc<[StatementSpan]> {
        self.spans()
            .into_iter()
            .filter(|s| s.start <= r.end && r.start <= s.end)
            .map(|s| StatementSpan {
                smart: s.clone(),
                strict: s.clone(),
                header: s.start,
                confidence: Confidence::Exact,
            })
            .collect()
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
    fn folding_ranges(&self, _: DocId, _: u64) -> Arc<[FoldRange]> {
        Arc::from(self.folds.borrow().clone())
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

struct Host {
    editor: Entity<EditorView>,
    h: f32,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(800.0)).h(px(self.h)).child(self.editor.clone())
    }
}

struct Opened<'a> {
    editor: Entity<EditorView>,
    /// The service, kept alive with the editor.
    _fake: Rc<Fake>,
    vcx: &'a mut VisualTestContext,
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
}

fn open_with<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    caret: usize,
    fake: Rc<Fake>,
    h: f32,
) -> Opened<'a> {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    cx.update(|cx| cx.set_global(UiText(Arc::new(Ids))));
    let text = text.to_string();
    let service: Rc<dyn LanguageService> = fake.clone();
    let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
    let out = slot.clone();
    let (_, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(8),
                &text,
                EditorConfig::default(),
                service.clone(),
                Rc::new(|_: &gpui::App| "Console 1".into()),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        Host { editor, h }
    });
    let editor = slot.borrow().clone().unwrap();
    vcx.update(|window, _| window.activate_window());
    editor.update_in(vcx, |v, window, cx| {
        let f = v.focus_handle(cx);
        window.focus(&f, cx);
        v.select_range(caret..caret, cx);
    });
    draw(vcx);
    Opened {
        editor,
        _fake: fake,
        vcx,
    }
}

fn open<'a>(cx: &'a mut TestAppContext, text: &str, caret: usize) -> Opened<'a> {
    open_with(cx, text, caret, Rc::new(Fake::default()), 400.0)
}

fn diag(range: Range<usize>, severity: Severity, source: DiagSource) -> EditorDiagnostic {
    EditorDiagnostic {
        range,
        severity,
        source,
        message: SharedString::from(format!("{severity:?} message")),
        code: None,
        fixes: SmallVec::new(),
        stale: false,
    }
}

fn version(o: &Opened<'_>) -> u64 {
    o.vcx.read(|cx| o.editor.read(cx).snapshot().version)
}

/// Pushes `items` of `source` for `scope` (bytes at the current version).
fn push(
    o: &mut Opened<'_>,
    source: DiagSource,
    scope: Option<Range<usize>>,
    items: Vec<EditorDiagnostic>,
) {
    let version = version(o);
    o.editor.update(o.vcx, |v, cx| {
        v.push_diagnostics(
            DiagnosticsPush {
                source,
                version,
                scope,
                items,
            },
            cx,
        );
    });
    o.vcx.run_until_parked();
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

fn caret(o: &mut Opened<'_>, at: usize) {
    o.editor.update(o.vcx, |v, cx| v.select_range(at..at, cx));
    o.vcx.run_until_parked();
}

fn run(o: &mut Opened<'_>, id: &str) {
    let ran = o
        .editor
        .update_in(o.vcx, |v, window, cx| v.run_command(id, window, cx));
    assert!(ran, "{id} is a command");
    o.vcx.run_until_parked();
}

fn drawn(o: &Opened<'_>) -> Vec<EditorDiagnostic> {
    o.vcx.read(|cx| o.editor.read(cx).drawn_diagnostics())
}

fn colors(o: &Opened<'_>) -> (Hsla, Hsla, Hsla, Hsla, Hsla) {
    o.vcx.read(|cx| {
        let c = Theme::get(cx).tokens.colors;
        (
            c.red.to_hsla(),
            c.amber.to_hsla(),
            c.blue.to_hsla(),
            c.text_2.to_hsla(),
            c.text_3.to_hsla(),
        )
    })
}

/// One painted underline in logical pixels: x, y, width, its colour, wavy.
#[derive(Debug, Clone, Copy)]
struct Line {
    x: f32,
    y: f32,
    w: f32,
    color: Hsla,
    wavy: bool,
}

fn underlines(o: &mut Opened<'_>) -> Vec<Line> {
    o.vcx.update(|window, _| {
        let scale = window.scale_factor();
        window
            .painted_underlines()
            .iter()
            .map(|u| Line {
                x: u.bounds.origin.x.0 / scale,
                y: u.bounds.origin.y.0 / scale,
                w: u.bounds.size.width.0 / scale,
                color: u.color,
                wavy: u.wavy == true.into(),
            })
            .collect()
    })
}

/// Every solid quad of the last frame: bounds (logical px) and fill.
fn quads(o: &mut Opened<'_>) -> Vec<(Bounds<Pixels>, Hsla)> {
    o.vcx.update(|window, _| {
        let scale = window.scale_factor();
        window
            .painted_quads()
            .iter()
            .filter_map(|q| {
                let b = q.bounds;
                q.background.as_solid().map(|c| {
                    (
                        Bounds::new(
                            point(px(b.origin.x.0 / scale), px(b.origin.y.0 / scale)),
                            gpui::size(px(b.size.width.0 / scale), px(b.size.height.0 / scale)),
                        ),
                        c,
                    )
                })
            })
            .collect()
    })
}

fn x_of(o: &Opened<'_>, offset: usize) -> f32 {
    o.vcx.read(|cx| {
        f32::from(
            o.editor
                .read(cx)
                .last_layout()
                .and_then(|l| l.x_for_offset(offset))
                .expect("painted"),
        )
    })
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.6
}

// ---- UI-EDIT-18 case 1 and the typing deferral (R-M5-13) ----------------------------------------

/// Case 1: `SELECT * FRM t`: a parse error in the statement that holds the caret is not drawn
/// while the caret is inside; moving to the next line draws it within one frame.
#[gpui::test]
fn parse_error_waits_while_the_caret_is_in_the_statement(cx: &mut TestAppContext) {
    let text = "SELECT * FRM \n;\nSELECT 2;";
    let mut o = open(cx, text, "SELECT * FRM ".len());
    type_text(&mut o, "t");
    let frm = 9..12;
    push(
        &mut o,
        DiagSource::Parse,
        Some(0..16),
        vec![diag(frm.clone(), Severity::Error, DiagSource::Parse)],
    );
    draw(o.vcx);
    let red = colors(&o).0;
    assert!(drawn(&o).is_empty(), "held while the caret is inside");
    assert!(
        !underlines(&mut o).iter().any(|u| u.color == red),
        "no squiggle while inside"
    );
    advance(&mut o, 500);
    draw(o.vcx);
    assert!(drawn(&o).is_empty(), "still held before the second of idle");
    // The caret moves to the next line (inside the same statement: still held).
    run(&mut o, "editor.move_down");
    draw(o.vcx);
    assert!(drawn(&o).is_empty(), "line 1 is still the statement");
    // Into the next statement: drawn in that very frame.
    run(&mut o, "editor.move_down");
    draw(o.vcx);
    assert_eq!(drawn(&o).len(), 1);
    assert_eq!(drawn(&o)[0].range, frm);
    let squiggles: Vec<Line> = underlines(&mut o)
        .into_iter()
        .filter(|u| u.color == red)
        .collect();
    assert_eq!(squiggles.len(), 1, "{squiggles:?}");
    assert!(squiggles[0].wavy, "errors are wavy");
    assert!(close(squiggles[0].x, x_of(&o, 9)), "{squiggles:?}");
    assert!(
        close(squiggles[0].w, x_of(&o, 12) - x_of(&o, 9)),
        "{squiggles:?}"
    );
}

/// R-M5-13: the held error shows once a second of idle passes, with the caret still inside.
#[gpui::test]
fn a_held_parse_error_shows_after_a_second_of_idle(cx: &mut TestAppContext) {
    let text = "SELECT * FRM t;";
    let mut o = open(cx, text, "SELECT * FRM ".len());
    type_text(&mut o, "x");
    push(
        &mut o,
        DiagSource::Parse,
        None,
        vec![diag(9..12, Severity::Error, DiagSource::Parse)],
    );
    advance(&mut o, 999);
    draw(o.vcx);
    assert!(drawn(&o).is_empty());
    advance(&mut o, 1);
    draw(o.vcx);
    assert_eq!(drawn(&o).len(), 1, "a second of idle passed");
}

/// The PO's flicker rule: a parse error already on screen stays drawn in every frame while the
/// user keeps typing in its statement and the service pushes it again; elsewhere (another
/// statement) errors show at once.
#[gpui::test]
fn a_shown_parse_error_never_blinks_while_typing(cx: &mut TestAppContext) {
    let text = "SELECT * FRM t;\nSELECT 1;";
    let mut o = open(cx, text, text.len());
    // The caret is in the second statement: the first's error shows at once.
    push(
        &mut o,
        DiagSource::Parse,
        Some(0..15),
        vec![diag(9..12, Severity::Error, DiagSource::Parse)],
    );
    draw(o.vcx);
    assert_eq!(drawn(&o).len(), 1, "elsewhere: at once");
    // The user goes back into the statement and types after `t`; each keystroke the service
    // pushes the same error again.
    caret(&mut o, 14);
    let red = colors(&o).0;
    for (i, c) in ["a", "b", "c"].iter().enumerate() {
        type_text(&mut o, c);
        draw(o.vcx);
        assert_eq!(drawn(&o).len(), 1, "keystroke {i}: still drawn");
        assert!(underlines(&mut o).iter().any(|u| u.color == red));
        let end = 15 + i + 1;
        push(
            &mut o,
            DiagSource::Parse,
            Some(0..end),
            vec![diag(9..12, Severity::Error, DiagSource::Parse)],
        );
        draw(o.vcx);
        assert_eq!(drawn(&o).len(), 1, "keystroke {i}: the push keeps it drawn");
        assert!(underlines(&mut o).iter().any(|u| u.color == red));
    }
    // A new error in the caret's statement waits (the old one goes at once: truth first).
    push(
        &mut o,
        DiagSource::Parse,
        Some(0..18),
        vec![diag(15..17, Severity::Error, DiagSource::Parse)],
    );
    draw(o.vcx);
    assert!(drawn(&o).is_empty(), "{:?}", drawn(&o));
}

/// R-M5-13: semantic and lint results are debounced 150 ms.
#[gpui::test]
fn semantic_and_lint_results_wait_150ms(cx: &mut TestAppContext) {
    let mut o = open(cx, "SELECT a FROM t;", 0);
    push(
        &mut o,
        DiagSource::Lint,
        None,
        vec![diag(7..8, Severity::Warning, DiagSource::Lint)],
    );
    push(
        &mut o,
        DiagSource::Semantic,
        None,
        vec![diag(14..15, Severity::Error, DiagSource::Semantic)],
    );
    advance(&mut o, 149);
    assert!(drawn(&o).is_empty());
    advance(&mut o, 1);
    assert_eq!(drawn(&o).len(), 2);
}

// ---- UI-EDIT-18 case 5: the stale execution error ---------------------------------------------------

/// Case 5: an edit inside the statement marks its execution error stale (drawn dimmed); an
/// edit elsewhere does not; a new run's push removes it. The diagnostics column does not repeat
/// an execution error (the M3c failed mark says it, D-M5-T2-5).
#[gpui::test]
fn edit_marks_an_execution_error_stale(cx: &mut TestAppContext) {
    let text = "SELECT emial FROM t;\nSELECT 2;";
    let mut o = open(cx, text, text.len());
    let unit = 0..20;
    push(
        &mut o,
        DiagSource::Execution,
        Some(unit.clone()),
        vec![diag(7..12, Severity::Error, DiagSource::Execution)],
    );
    draw(o.vcx);
    let (red, _, _, _, text_3) = colors(&o);
    let d = drawn(&o);
    assert_eq!((d.len(), d[0].stale), (1, false));
    assert!(underlines(&mut o).iter().any(|u| u.color == red && u.wavy));
    assert!(
        o.vcx
            .read(|cx| o.editor.read(cx).diagnostic_rows().is_empty()),
        "no glyph in the diagnostics column for an execution error"
    );
    // An edit in the other statement leaves it as it was.
    type_text(&mut o, " ");
    draw(o.vcx);
    assert!(!drawn(&o)[0].stale);
    // An edit inside its statement marks it stale: wavy `text_3`, no red.
    caret(&mut o, "SELECT emial FROM t".len());
    type_text(&mut o, "x");
    draw(o.vcx);
    let d = drawn(&o);
    assert_eq!((d.len(), d[0].stale, d[0].range.clone()), (1, true, 7..12));
    let lines = underlines(&mut o);
    assert!(!lines.iter().any(|u| u.color == red), "{lines:?}");
    assert!(
        lines.iter().any(|u| u.color == text_3 && u.wavy),
        "{lines:?}"
    );
    // Run again: the host's push for the unit removes it, whatever the outcome.
    push(&mut o, DiagSource::Execution, Some(0..21), Vec::new());
    draw(o.vcx);
    assert!(drawn(&o).is_empty());
}

// ---- limits --------------------------------------------------------------------------------------

/// At most 1,000 diagnostics are drawn per document (the most severe first, then in text
/// order); the rest wait for the user to fix some.
#[gpui::test]
fn five_thousand_warnings_render_one_thousand(cx: &mut TestAppContext) {
    let text = "x;\n".repeat(5000);
    let mut o = open(cx, &text, 0);
    let items: Vec<EditorDiagnostic> = (0..5000)
        .map(|i| diag(i * 3..i * 3 + 1, Severity::Warning, DiagSource::Lint))
        .collect();
    push(&mut o, DiagSource::Lint, None, items);
    advance(&mut o, 150);
    draw(o.vcx);
    let d = drawn(&o);
    assert_eq!(d.len(), 1000);
    assert_eq!(d[0].range, 0..1, "text order");
    assert_eq!(d[999].range, 2997..2998);
    // An error further down outranks a warning: it is drawn, and a warning gives way.
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![diag(
            4000 * 3..4000 * 3 + 1,
            Severity::Error,
            DiagSource::Safety,
        )],
    );
    draw(o.vcx);
    let d = drawn(&o);
    assert_eq!(d.len(), 1000);
    assert!(d.iter().any(|x| x.severity == Severity::Error));
    let s = o.vcx.read(|cx| o.editor.read(cx).diagnostics_summary());
    assert_eq!((s.drawn, s.held), (1000, 0));
}

/// At most 20 squiggle runs per line: the most severe first.
#[gpui::test]
fn twenty_squiggle_runs_per_line(cx: &mut TestAppContext) {
    let text = format!("{}\nnext", "ab ".repeat(30));
    let mut o = open(cx, &text, text.len());
    let mut items: Vec<EditorDiagnostic> = (0..30)
        .map(|i| diag(i * 3..i * 3 + 2, Severity::Warning, DiagSource::Safety))
        .collect();
    items[29].severity = Severity::Error;
    push(&mut o, DiagSource::Safety, None, items);
    draw(o.vcx);
    let (red, amber, ..) = colors(&o);
    let lines = underlines(&mut o);
    let row0: Vec<&Line> = lines
        .iter()
        .filter(|u| u.color == red || u.color == amber)
        .collect();
    assert_eq!(row0.len(), 20, "every one on the first row: {row0:?}");
    assert!(row0.iter().all(|u| close(u.y, row0[0].y)), "{row0:?}");
    assert!(row0.iter().any(|u| u.color == red), "the error is kept");
}

/// A zero-length error at the end of the text draws one cell (UI-EDIT-18 step 5).
#[gpui::test]
fn zero_length_error_at_eof_draws_one_cell(cx: &mut TestAppContext) {
    let text = "SELECT * FROM";
    let mut o = open(cx, text, 0);
    let end = text.len();
    push(
        &mut o,
        DiagSource::Parse,
        None,
        vec![diag(end..end, Severity::Error, DiagSource::Parse)],
    );
    // The caret is in the statement: a second of idle shows it.
    advance(&mut o, 1000);
    draw(o.vcx);
    let red = colors(&o).0;
    let advance_px = x_of(&o, 1) - x_of(&o, 0);
    let squiggles: Vec<Line> = underlines(&mut o)
        .into_iter()
        .filter(|u| u.color == red)
        .collect();
    assert_eq!(squiggles.len(), 1, "{squiggles:?}");
    assert!(close(squiggles[0].x, x_of(&o, end)), "{squiggles:?}");
    assert!(close(squiggles[0].w, advance_px), "one cell: {squiggles:?}");
}

// ---- next / previous problem ---------------------------------------------------------------------

/// `editor.next_problem` moves the caret to the next problem in text order, opening the fold
/// that hides it and centring its line; the focus stays in the editor; the problem is
/// announced. `editor.prev_problem` goes back, and both wrap.
#[gpui::test]
fn next_problem_unfolds_and_centres(cx: &mut TestAppContext) {
    let text: String = (0..200).map(|i| format!("l{i:03};\n")).collect();
    let line = |i: usize| i * 6;
    let fake = Rc::new(Fake::default());
    *fake.folds.borrow_mut() = vec![FoldRange {
        range: line(100)..line(111) - 1,
        kind: FoldKind::Block,
    }];
    let mut o = open_with(cx, &text, 0, fake, 400.0);
    o.editor.update(o.vcx, |v, cx| {
        assert!(v.toggle_fold_at(100, cx), "folded");
    });
    draw(o.vcx);
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![
            diag(line(3)..line(3) + 4, Severity::Warning, DiagSource::Safety),
            diag(
                line(105) + 1..line(105) + 4,
                Severity::Error,
                DiagSource::Safety,
            ),
        ],
    );
    draw(o.vcx);
    caret(&mut o, line(10));
    run(&mut o, "editor.next_problem");
    draw(o.vcx);
    let head = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    assert_eq!(head, line(105) + 1, "at the problem's start");
    assert!(
        o.vcx
            .read(|cx| o.editor.read(cx).folds().folded().is_empty()),
        "its fold opened"
    );
    let (row, area) = o.vcx.read(|cx| {
        let v = o.editor.read(cx);
        (
            v.caret_bounds().expect("painted"),
            v.last_layout().unwrap().rows().bounds,
        )
    });
    let mid = f32::from(area.center().y);
    assert!(
        (f32::from(row.center().y) - mid).abs() <= 18.0,
        "centred: {row:?} in {area:?}"
    );
    assert!(
        o.vcx
            .update(|window, cx| o.editor.read(cx).focus_handle(cx).is_focused(window))
    );
    // Wraps to the first, then back.
    run(&mut o, "editor.next_problem");
    let head = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    assert_eq!(head, line(3), "wrapped");
    run(&mut o, "editor.prev_problem");
    let head = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    assert_eq!(head, line(105) + 1, "previous wraps back");
}

// ---- Hue Is Meaning (R-M5-41) --------------------------------------------------------------------

/// Red is drawn only for errors: warnings are amber and wavy, info blue and dotted, hints three
/// `text_2` dots, a stale execution error `text_3`; in the squiggles, the gutter and the
/// scrollbar alike.
#[gpui::test]
fn no_red_except_errors(cx: &mut TestAppContext) {
    let text: String = (0..60).map(|i| format!("SELECT {i:02};\n")).collect();
    let line = |i: usize| i * 11;
    let mut o = open_with(cx, &text, 0, Rc::new(Fake::default()), 200.0);
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![
            diag(line(1)..line(1) + 6, Severity::Warning, DiagSource::Safety),
            diag(line(2)..line(2) + 6, Severity::Info, DiagSource::Safety),
            diag(line(3)..line(3) + 6, Severity::Hint, DiagSource::Safety),
        ],
    );
    push(
        &mut o,
        DiagSource::Execution,
        Some(line(4)..line(4) + 10),
        vec![diag(
            line(4) + 7..line(4) + 9,
            Severity::Error,
            DiagSource::Execution,
        )],
    );
    // Edit the executed statement: its error goes stale.
    caret(&mut o, line(4) + 9);
    type_text(&mut o, "0");
    draw(o.vcx);
    let (red, amber, blue, text_2, text_3) = colors(&o);
    let no_red = |o: &mut Opened<'_>| {
        assert!(
            !underlines(o).iter().any(|u| u.color == red),
            "an underline"
        );
        assert!(!quads(o).iter().any(|(_, c)| *c == red), "a quad");
        #[cfg(feature = "scene-check")]
        o.vcx.update(|window, _| {
            assert!(
                !window
                    .rendered_scene()
                    .monochrome_sprites
                    .iter()
                    .any(|s| s.color == red),
                "a glyph"
            );
        });
    };
    no_red(&mut o);
    let lines = underlines(&mut o);
    assert!(
        lines.iter().any(|u| u.color == amber && u.wavy),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|u| u.color == text_3 && u.wavy),
        "{lines:?}"
    );
    let q = quads(&mut o);
    // Info: 1 × 1 blue dots, every 2 px; a hint: three 2 × 2 `text_2` dots.
    let dots = q
        .iter()
        .filter(|(b, c)| *c == blue && close(f32::from(b.size.width), 1.0))
        .count();
    assert!(dots >= 3, "{dots}");
    let hint = q
        .iter()
        .filter(|(b, c)| {
            *c == text_2
                && close(f32::from(b.size.width), 2.0)
                && close(f32::from(b.size.height), 2.0)
        })
        .count();
    assert_eq!(hint, 3);
    // Scrollbar marks: amber and blue, none for the hint.
    let track_x = 800.0 - 8.0;
    assert!(
        q.iter()
            .any(|(b, c)| *c == amber && f32::from(b.origin.x) >= track_x)
    );
    assert!(q.iter().any(|(b, c)| *c == blue
        && f32::from(b.origin.x) >= track_x
        && close(f32::from(b.size.height), 3.0)));
    // Fix round 1 (I2): the glyphs' hues, read as drawn.
    icon_record();
    draw(o.vcx);
    let icons = icon_take();
    let hue = |name: IconName| icons.iter().find(|i| i.name == name).map(|i| i.color);
    assert_eq!(hue(IconName::TriangleAlert), Some(amber), "{icons:?}");
    assert_eq!(hue(IconName::Info), Some(blue), "{icons:?}");
    assert!(!icons.iter().any(|i| i.color == red), "{icons:?}");
    // An error: red squiggle, red glyph, red scrollbar mark.
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![
            diag(line(1)..line(1) + 6, Severity::Warning, DiagSource::Safety),
            diag(line(2)..line(2) + 6, Severity::Info, DiagSource::Safety),
            diag(line(3)..line(3) + 6, Severity::Hint, DiagSource::Safety),
            // Line 5 starts one byte later: the edit above added a character.
            diag(
                line(5) + 1..line(5) + 7,
                Severity::Error,
                DiagSource::Safety,
            ),
        ],
    );
    draw(o.vcx);
    assert!(underlines(&mut o).iter().any(|u| u.color == red && u.wavy));
    assert!(
        quads(&mut o)
            .iter()
            .any(|(b, c)| *c == red && f32::from(b.origin.x) >= track_x)
    );
    icon_record();
    draw(o.vcx);
    let icons = icon_take();
    let reds: Vec<_> = icons.iter().filter(|i| i.color == red).collect();
    assert_eq!(reds.len(), 1, "{icons:?}");
    assert_eq!(reds[0].name, IconName::CircleX);
    assert!(
        icons
            .iter()
            .any(|i| i.name == IconName::TriangleAlert && i.color == amber)
    );
    assert_eq!(
        o.vcx
            .read(|cx| o.editor.read(cx).diagnostic_rows().to_vec()),
        vec![1, 2, 5],
        "glyphs for the warning, the info and the error; none for the hint or the stale one"
    );
}

// ---- the gutter's diagnostics column ---------------------------------------------------------------

fn text_fn(s: &'static str) -> TextFn {
    Rc::new(move |_: &gpui::App| s.into())
}

/// The diagnostics column (x 22–34 of the 72 px gutter) sits beside the mark column (the
/// secret key, the ▶, the run marks at 6–22) and the fold column (the last 14 px), never
/// over them.
#[gpui::test]
fn diagnostics_column_never_covers_a_secret_mark_or_the_run_glyph(cx: &mut TestAppContext) {
    let sql = "SELECT a,\n  b\nFROM t;\nSELECT c,\n  d\nFROM u;\nSELECT 3;\n";
    let fake = Rc::new(Fake::default());
    *fake.folds.borrow_mut() = vec![FoldRange {
        range: sql.find("SELECT c").unwrap()..sql.find("FROM u;").unwrap() + 7,
        kind: FoldKind::Statement,
    }];
    let mut o = open_with(cx, sql, 0, fake, 400.0);
    o.editor.update(o.vcx, |v, cx| {
        v.set_gutter_run(Some(Rc::new(|_: &gpui::App| true)), cx);
        let version = v.snapshot().version;
        let marks = ["SELECT c", "  d"]
            .iter()
            .map(|n| {
                let at = sql.find(n).unwrap();
                LineMark {
                    range: at..at + n.len(),
                    icon: IconName::KeyRound,
                    label: text_fn("looks-like-a-password"),
                    detail: vec![],
                }
            })
            .collect();
        v.set_line_marks(version, marks, cx);
    });
    let at = |n: &str| sql.find(n).unwrap();
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![
            diag(
                at("SELECT c")..at("SELECT c") + 6,
                Severity::Error,
                DiagSource::Safety,
            ),
            diag(
                at("  d") + 2..at("  d") + 3,
                Severity::Warning,
                DiagSource::Safety,
            ),
        ],
    );
    draw(o.vcx);
    // The pointer over line 3's gutter: its ▶ and the fold chevrons show.
    o.vcx.simulate_mouse_move(
        point(px(14.0), px(6.0 + 18.0 * 3.0 + 9.0)),
        None,
        Modifiers::none(),
    );
    draw(o.vcx);
    let left = o.vcx.read(|cx| {
        f32::from(
            o.editor
                .read(cx)
                .last_layout()
                .unwrap()
                .rows()
                .bounds
                .left(),
        )
    });
    assert!(close(left, 72.0), "the gutter is 72 px: {left}");
    let b = |o: &mut Opened<'_>, s: &'static str| o.vcx.debug_bounds(s);
    let d3 = b(&mut o, "diag-glyph-3").expect("line 3's glyph");
    let d4 = b(&mut o, "diag-glyph-4").expect("line 4's glyph");
    let play = b(&mut o, "gutter-run-3").expect("line 3's ▶");
    let key = b(&mut o, "line-mark-4").expect("line 4's key");
    let chevron = b(&mut o, "fold-chevron-3").expect("line 3's chevron");
    for d in [d3, d4] {
        assert!(close(f32::from(d.left()), 22.0), "{d:?}");
        assert!(f32::from(d.right()) <= 34.5, "{d:?}");
    }
    let disjoint = |a: Bounds<Pixels>, b: Bounds<Pixels>| {
        a.right() <= b.left()
            || b.right() <= a.left()
            || a.bottom() <= b.top()
            || b.bottom() <= a.top()
    };
    assert!(disjoint(d3, play), "{d3:?} {play:?}");
    assert!(disjoint(d4, key), "{d4:?} {key:?}");
    assert!(disjoint(d3, chevron), "{d3:?} {chevron:?}");
    assert_eq!(
        o.vcx
            .read(|cx| o.editor.read(cx).diagnostic_rows().to_vec()),
        vec![3, 4]
    );
}

/// A folded header's gutter row shows the most severe diagnostic inside the fold, and its inlay
/// gains the error badge ("2 errors inside the fold").
#[gpui::test]
fn a_folded_header_shows_the_errors_inside(cx: &mut TestAppContext) {
    let sql = "SELECT a,\n  b,\n  c\nFROM t;\nSELECT 2;\n";
    let fake = Rc::new(Fake::default());
    *fake.folds.borrow_mut() = vec![FoldRange {
        range: 0..sql.find(';').unwrap() + 1,
        kind: FoldKind::Statement,
    }];
    let mut o = open_with(cx, sql, sql.len(), fake, 400.0);
    let at = |n: &str| sql.find(n).unwrap();
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![
            diag(at("b,")..at("b,") + 1, Severity::Error, DiagSource::Safety),
            diag(
                at("c\n")..at("c\n") + 1,
                Severity::Error,
                DiagSource::Safety,
            ),
            diag(
                at("FROM")..at("FROM") + 4,
                Severity::Warning,
                DiagSource::Safety,
            ),
        ],
    );
    o.editor.update(o.vcx, |v, cx| {
        assert!(v.toggle_fold_at(0, cx));
    });
    draw(o.vcx);
    assert_eq!(
        o.vcx
            .read(|cx| o.editor.read(cx).diagnostic_rows().to_vec()),
        vec![0],
        "the header's row"
    );
    assert!(o.vcx.debug_bounds("fold-badge-0").is_some(), "the badge");
    assert!(o.vcx.debug_bounds("diag-glyph-0").is_some());
}

// ---- fix round 1 ---------------------------------------------------------------------------------

/// The blue 1 × 1 dots of the last frame.
fn blue_dots(o: &mut Opened<'_>) -> usize {
    let blue = colors(o).2;
    quads(o)
        .iter()
        .filter(|(b, c)| {
            *c == blue
                && close(f32::from(b.size.width), 1.0)
                && close(f32::from(b.size.height), 1.0)
        })
        .count()
}

/// I3: a statement-wide info over a long line, and 20 overlapping info runs on each of 60
/// lines, paint at most one dot per 2 px of the visible width per row.
#[gpui::test]
fn dotted_runs_are_clipped_to_the_view_and_merged(cx: &mut TestAppContext) {
    let long = format!("SELECT '{}';", "x".repeat(20_000));
    let mut o = open(cx, &long, 0);
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![diag(0..long.len(), Severity::Info, DiagSource::Safety)],
    );
    draw(o.vcx);
    let width = 800.0 - 72.0;
    let one_row = (width / 2.0) as usize + 2;
    let dots = blue_dots(&mut o);
    assert!(dots > 0 && dots <= one_row, "{dots} > {one_row}");
    // 60 lines of 120 characters, 20 info runs over each whole line.
    let line = format!("{};\n", "y".repeat(120));
    let text = line.repeat(60);
    let mut o2 = open(cx, &text, 0);
    let n = line.len();
    let items: Vec<EditorDiagnostic> = (0..60)
        .flat_map(|l| {
            (0..20).map(move |_| diag(l * n..l * n + n - 1, Severity::Info, DiagSource::Safety))
        })
        .collect();
    push(&mut o2, DiagSource::Safety, None, items);
    draw(o2.vcx);
    let rows = o2.vcx.read(|cx| {
        o2.editor
            .read(cx)
            .last_layout()
            .map(|l| l.painted_lines().len())
            .unwrap_or(0)
    });
    let dots = blue_dots(&mut o2);
    assert!(dots <= rows * one_row, "{dots} > {rows} × {one_row}");
}

/// `editor.next_problem` onto a line already in view moves the caret and nothing else (no
/// scroll: the Still Focus Rule), and announces the problem with its line.
#[gpui::test]
fn next_problem_in_view_does_not_scroll_and_is_announced(cx: &mut TestAppContext) {
    let text: String = (0..60).map(|i| format!("l{i:03};\n")).collect();
    let mut o = open(cx, &text, 0);
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![diag(
            5 * 6..5 * 6 + 4,
            Severity::Warning,
            DiagSource::Safety,
        )],
    );
    draw(o.vcx);
    let first = |o: &Opened<'_>| {
        o.vcx
            .read(|cx| o.editor.read(cx).last_layout().unwrap().rows().first_y)
    };
    let before = first(&o);
    run(&mut o, "editor.next_problem");
    draw(o.vcx);
    let head = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    assert_eq!(head, 30);
    assert_eq!(first(&o), before, "no scroll for a line in view");
    let said = o.vcx.read(|cx| {
        hacivat_ui_editor::commands::status_message(o.editor.read(cx)).map(|s| s.to_string())
    });
    assert_eq!(
        said.as_deref(),
        Some("hv-diag-at-line text=hv-diag-a11y severity=warning message=Warning message line=6")
    );
}

fn platform() -> hacivat_ui_core::keymap::KeymapPlatform {
    use hacivat_ui_core::keymap::KeymapPlatform;
    if cfg!(target_os = "macos") {
        KeymapPlatform::MacOs
    } else if cfg!(target_os = "windows") {
        KeymapPlatform::Windows
    } else {
        KeymapPlatform::Linux
    }
}

/// The command `key` resolves to in the editor through the shipped keymap.
fn resolve(key: &str) -> String {
    use hacivat_ui_core::keymap::{ContextStack, KeyboardLayoutId, Resolution, parse_chord};
    let km = hacivat_ui::keymaps::load(platform(), "hacivat", None).0;
    let chord = parse_chord(key).unwrap()[0];
    match km.resolve(
        &ContextStack(vec!["Workspace", hacivat_ui_editor::EDITOR_CONTEXT]),
        &[],
        &chord,
        &KeyboardLayoutId("us".into()),
        false,
    ) {
        Resolution::Command(id) => id.to_string(),
        other => panic!("{key} resolves to {other:?}"),
    }
}

/// F8 (and on macOS the second pair, ⌃⌥⌘↓/↑, R-M5-49) reach the problem through the real
/// keymap.
#[gpui::test]
fn f8_and_the_mac_pair_reach_the_problem_through_the_keymap(cx: &mut TestAppContext) {
    let text = "SELECT 1;\nSELECT x;\nSELECT 3;\n";
    let mut o = open(cx, text, 0);
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![diag(17..18, Severity::Error, DiagSource::Safety)],
    );
    let mut keys = vec![("f8", 17usize), ("shift-f8", 17)];
    if cfg!(target_os = "macos") {
        keys.push(("ctrl-alt-cmd-down", 17));
        keys.push(("ctrl-alt-cmd-up", 17));
    }
    for (key, at) in keys {
        caret(&mut o, 0);
        let id = resolve(key);
        assert!(id.ends_with("_problem"), "{key}: {id}");
        run(&mut o, &id);
        let head = o
            .vcx
            .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
        assert_eq!(head, at, "{key}");
    }
}

/// A push replaces its statement's items only: an item at the statement's end belongs to the
/// next statement (half-open), unless it is a zero-length item right there.
#[gpui::test]
fn a_push_keeps_the_next_statements_items(cx: &mut TestAppContext) {
    let text = "a;b;";
    let mut o = open(cx, text, 0);
    push(
        &mut o,
        DiagSource::Safety,
        None,
        vec![
            diag(2..3, Severity::Warning, DiagSource::Safety),
            diag(2..2, Severity::Error, DiagSource::Safety),
        ],
    );
    push(&mut o, DiagSource::Safety, Some(0..2), Vec::new());
    let d = drawn(&o);
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].range, 2..3, "the next statement's item stays");
}
