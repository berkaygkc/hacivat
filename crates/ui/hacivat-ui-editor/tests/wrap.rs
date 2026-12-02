//! M5 Task 12b: soft wrap in the editor (UI-EDIT-07; UI-EDIT-05 step 7; UI-EDIT-08 step 2;
//! D-071). Off by default; `editor.toggle_soft_wrap` turns it on per editor; never in the
//! large-file tier 1 (R-M5-42). Wrapped rows are moved through by visual rows, hit-tested on
//! their continuation rows, numbered on their first row only, hidden whole by a fold, and the
//! IME candidate window follows the caret onto them. Toggling or resizing keeps the caret's row
//! where it was on screen (the Still Focus Rule, R-DF-8).
#![allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, Focusable as _, IntoElement,
    Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};
use hacivat_text::display::wrap_line;
use hacivat_text::{ChangeDesc, FoldKind, FoldRange, Snapshot, TokenOracle};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::{
    DecorationSource, DocContext, DocId, EditorConfig, EditorView, ExecAction, ExecAt, ExecPreview,
    InvalidateFn, LanguageService, NoTokens, SoftWrap, StatementSpan, Tier, TierLimits, commands,
};
use smallvec::SmallVec;

/// Folds the ranges it is given; nothing else.
#[derive(Default)]
struct Svc {
    folds: Vec<FoldRange>,
}

impl LanguageService for Svc {
    fn open(&self, _: DocId, _: &Snapshot, _: DocContext, _: &mut gpui::App) {}
    fn set_context(&self, _: DocId, _: DocContext, _: &mut gpui::App) {}
    fn change(&self, _: DocId, _: &Snapshot, _: &ChangeDesc, _: &mut gpui::App) {}
    fn close(&self, _: DocId) {}
    fn on_update(&self, _: DocId, _: InvalidateFn) {}
    fn statements(&self, _: DocId, _: u64, _: Range<usize>) -> Arc<[StatementSpan]> {
        Arc::from(Vec::new())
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
        self.folds.clone().into()
    }
}

/// The editor in a box `width` wide and 300 px tall.
struct Host {
    editor: Entity<EditorView>,
    width: f32,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(self.width))
            .h(px(300.0))
            .child(self.editor.clone())
    }
}

struct Opened<'a> {
    editor: Entity<EditorView>,
    host: Entity<Host>,
    vcx: &'a mut VisualTestContext,
}

/// A line that wraps in a 420 px box (several rows), and a short one.
const LONG: &str = "SELECT customer_id, order_id, amount, status, created_at, updated_at, region, \
                    channel, coupon_code FROM orders WHERE amount > 100 AND status = 'paid'";

fn draw(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
}

fn open_with<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    cfg: EditorConfig,
    folds: Vec<FoldRange>,
) -> Opened<'a> {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let text = text.to_string();
    let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
    let out = slot.clone();
    let svc = Rc::new(Svc { folds });
    let (host, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(12),
                &text,
                cfg,
                svc,
                Rc::new(|_: &gpui::App| "Console 1".into()),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        Host {
            editor,
            width: 420.0,
        }
    });
    let editor = slot.borrow().clone().unwrap();
    vcx.update(|window, _| window.activate_window());
    editor.update_in(vcx, |v, window, cx| {
        let f = v.focus_handle(cx);
        window.focus(&f, cx);
    });
    draw(vcx);
    Opened { editor, host, vcx }
}

fn wrapped() -> EditorConfig {
    EditorConfig {
        soft_wrap: true,
        ..EditorConfig::default()
    }
}

fn run(o: &mut Opened<'_>, id: &str) {
    let ran = o
        .editor
        .update_in(o.vcx, |v, window, cx| v.run_command(id, window, cx));
    assert!(ran, "{id}");
    draw(o.vcx);
}

fn caret_at(o: &mut Opened<'_>, at: usize) {
    o.editor.update(o.vcx, |v, cx| v.select_range(at..at, cx));
    o.vcx.executor().advance_clock(Duration::from_millis(100));
    o.vcx.run_until_parked();
    draw(o.vcx);
}

fn head(o: &Opened<'_>) -> usize {
    o.vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head)
}

/// The starts of `line`'s painted rows.
fn starts(o: &Opened<'_>, line: u32) -> Vec<usize> {
    o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .and_then(|l| l.row_starts(line))
            .unwrap_or_default()
    })
}

fn line_height(o: &Opened<'_>) -> Pixels {
    o.vcx
        .read(|cx| o.editor.read(cx).last_layout().unwrap().rows().line_height)
}

/// The window point inside the cell at byte `b` (its row's middle, 1 px right of its left).
fn at_byte(o: &Opened<'_>, b: usize) -> Point<Pixels> {
    let (r, lh) = o.vcx.read(|cx| {
        let l = o.editor.read(cx).last_layout().unwrap();
        (
            l.bounds_for_range(b..b).expect("painted"),
            l.rows().line_height,
        )
    });
    point(r.origin.x + px(1.0), r.origin.y + lh / 2.0)
}

/// The top of the visual row holding byte `b` (window coordinates).
fn row_top(o: &Opened<'_>, b: usize) -> Pixels {
    o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .bounds_for_range(b..b)
            .expect("painted")
            .origin
            .y
    })
}

fn click(o: &mut Opened<'_>, p: Point<Pixels>) {
    o.vcx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: p,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    o.vcx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: p,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    draw(o.vcx);
}

/// D-071: wrap is off until the setting or the command turns it on; a long line keeps one row
/// and scrolls sideways.
#[gpui::test]
fn soft_wrap_is_off_by_default(cx: &mut TestAppContext) {
    assert!(!EditorConfig::default().soft_wrap);
    let text = format!("{LONG}\nSELECT 2;");
    let mut o = open_with(cx, &text, EditorConfig::default(), Vec::new());
    let soft = o.vcx.read(|cx| o.editor.read(cx).status().soft_wrap);
    assert_eq!(soft, SoftWrap::Off);
    assert_eq!(starts(&o, 0), vec![0], "one row");
    let (wrap, lines) = o.vcx.read(|cx| {
        let l = o.editor.read(cx).last_layout().unwrap();
        (l.wrap_config(), l.height_map().visible_rows())
    });
    assert_eq!(wrap, None);
    assert_eq!(lines, 2);
    // The command turns it on for this editor: the long line takes several rows, each the
    // wrap map's.
    run(&mut o, "editor.toggle_soft_wrap");
    let soft = o.vcx.read(|cx| o.editor.read(cx).status().soft_wrap);
    assert_eq!(soft, SoftWrap::On);
    let rows = starts(&o, 0);
    assert!(rows.len() >= 3, "{rows:?}");
    let (cfg, buf) = o.vcx.read(|cx| {
        let v = o.editor.read(cx);
        (
            v.last_layout().unwrap().wrap_config().unwrap(),
            v.snapshot().buffer,
        )
    });
    assert_eq!(rows, wrap_line(&buf, 0, &cfg).starts().to_vec());
    let said = o.vcx.read(|cx| commands::status_message(o.editor.read(cx)));
    assert_eq!(said.as_deref(), Some("hv-editor-soft-wrap-on"));
    // And off again.
    run(&mut o, "editor.toggle_soft_wrap");
    assert_eq!(starts(&o, 0), vec![0]);
    let said = o.vcx.read(|cx| commands::status_message(o.editor.read(cx)));
    assert_eq!(said.as_deref(), Some("hv-editor-soft-wrap-off"));
}

/// R-M5-16/R-M5-42: in the large-file tier 1 ("Reduced mode") nothing wraps; the status says
/// why and the command answers so. Back in tier 0 the editor's setting holds again.
#[gpui::test]
fn wrap_is_disabled_in_large_file_tier_one(cx: &mut TestAppContext) {
    let cfg = EditorConfig {
        soft_wrap: true,
        tiers: TierLimits {
            full_max_bytes: 300,
            ..TierLimits::default()
        },
        ..EditorConfig::default()
    };
    let mut text = String::new();
    for _ in 0..3 {
        text.push_str(LONG);
        text.push('\n');
    }
    assert!(text.len() > 300);
    let mut o = open_with(cx, &text, cfg, Vec::new());
    let status = o.vcx.read(|cx| o.editor.read(cx).status());
    assert_eq!(status.tier, Tier::Reduced);
    assert_eq!(status.soft_wrap, SoftWrap::Suspended);
    assert_eq!(starts(&o, 0), vec![0], "no wrap in tier 1");
    run(&mut o, "editor.toggle_soft_wrap");
    let said = o.vcx.read(|cx| commands::status_message(o.editor.read(cx)));
    assert_eq!(said.as_deref(), Some("hv-editor-soft-wrap-reduced"));
    assert_eq!(starts(&o, 0), vec![0]);
    // ## m5-t12b fix round 1: the command changes nothing there (and says so).
    let status = o.vcx.read(|cx| o.editor.read(cx).status());
    assert_eq!(
        status.soft_wrap,
        SoftWrap::Suspended,
        "the editor's switch did not move"
    );
    // Shrinking the text under 80 % of the limit returns to tier 0, and wrap with it.
    o.editor.update(o.vcx, |v, cx| v.set_text(LONG, cx));
    draw(o.vcx);
    let status = o.vcx.read(|cx| o.editor.read(cx).status());
    assert_eq!(status.tier, Tier::Full);
    assert_eq!(status.soft_wrap, SoftWrap::On);
    assert!(starts(&o, 0).len() >= 3);
}

/// UI-EDIT-05 step 7: ↓ and ↑ move by visual rows, keeping the goal column; past a wrapped
/// line's last row ↓ reaches the next line.
#[gpui::test]
fn vertical_move_goes_by_visual_rows(cx: &mut TestAppContext) {
    let text = format!("{LONG}\nSELECT 2;");
    let mut o = open_with(cx, &text, wrapped(), Vec::new());
    let rows = starts(&o, 0);
    assert!(rows.len() >= 3, "{rows:?}");
    caret_at(&mut o, 9);
    let x0 = at_byte(&o, 9).x;
    let y0 = row_top(&o, 9);
    let lh = line_height(&o);
    run(&mut o, "editor.move_down");
    let h1 = head(&o);
    assert!(
        rows[1] <= h1 && h1 < rows[2],
        "row 1 of the same line: {h1} in {rows:?}"
    );
    assert_eq!(row_top(&o, h1), y0 + lh);
    assert!((at_byte(&o, h1).x - x0).abs() <= px(8.0), "the goal column");
    run(&mut o, "editor.move_down");
    let h2 = head(&o);
    assert!(rows[2] <= h2, "row 2: {h2} in {rows:?}");
    assert_eq!(row_top(&o, h2), y0 + lh * 2.0);
    // Down to the end of the wrapped line's rows, then onto line 1.
    for _ in 2..rows.len() {
        run(&mut o, "editor.move_down");
    }
    let line_1 = LONG.len() + 1;
    assert!(head(&o) >= line_1, "on the next line: {}", head(&o));
    // Back up, row by row, to where it started (the goal column held).
    for _ in 0..rows.len() {
        run(&mut o, "editor.move_up");
    }
    assert_eq!(head(&o), 9);
}

/// A click on a continuation row lands on that row's offset; past its end it stays on the row
/// (before its last grapheme), never on the next row's start.
#[gpui::test]
fn click_on_a_continuation_row_hits_the_right_offset(cx: &mut TestAppContext) {
    let text = format!("{LONG}\nSELECT 2;");
    let mut o = open_with(cx, &text, wrapped(), Vec::new());
    let rows = starts(&o, 0);
    assert!(rows.len() >= 3, "{rows:?}");
    let target = rows[1] + 3;
    let p = at_byte(&o, target);
    click(&mut o, p);
    assert_eq!(head(&o), target);
    // Far right of row 1: the row's last boundary before row 2 starts.
    let y = at_byte(&o, rows[1]).y;
    let right = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .rows()
            .bounds
            .right()
    });
    click(&mut o, point(right - px(12.0), y));
    let h = head(&o);
    assert!(rows[1] < h && h < rows[2], "{h} in {rows:?}");
    assert_eq!(row_top(&o, h), row_top(&o, rows[1]), "drawn on row 1");
    // The first column of row 2 (its hanging indent's edge) is row 2's start.
    // Wrapped rows fit the view: nothing scrolled sideways to show that caret.
    let left = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .rows()
            .bounds
            .left()
    });
    let p2 = at_byte(&o, rows[2]);
    assert!(p2.x > left, "row 2 starts inside the text area: {p2:?}");
    click(&mut o, p2);
    assert_eq!(head(&o), rows[2]);
}

/// The gutter numbers a wrapped line on its first row only: no number is painted beside a
/// continuation row (the gutter's paints, recorded under `test-support`).
#[cfg(feature = "test-support")]
#[gpui::test]
fn continuation_rows_have_no_line_number(cx: &mut TestAppContext) {
    let text = format!("{LONG}\nSELECT 2;");
    let mut o = open_with(cx, &text, wrapped(), Vec::new());
    let rows = starts(&o, 0);
    assert!(rows.len() >= 3, "{rows:?}");
    let lh = line_height(&o);
    let first = row_top(&o, 0);
    let line_1 = row_top(&o, LONG.len() + 1);
    assert_eq!(line_1, first + lh * rows.len() as f32);
    o.vcx
        .update(|_, cx| hacivat_ui_editor::take_painted_numbers(cx));
    draw(o.vcx);
    let numbers = o
        .vcx
        .update(|_, cx| hacivat_ui_editor::take_painted_numbers(cx));
    assert_eq!(
        numbers,
        vec![(1, first), (2, line_1)],
        "one number per line, on its first row"
    );
    // Without wrap the same two lines take a row each, numbered alike.
    run(&mut o, "editor.toggle_soft_wrap");
    o.vcx
        .update(|_, cx| hacivat_ui_editor::take_painted_numbers(cx));
    draw(o.vcx);
    let numbers = o
        .vcx
        .update(|_, cx| hacivat_ui_editor::take_painted_numbers(cx));
    assert_eq!(numbers, vec![(1, first), (2, first + lh)]);
}

/// Folds hide whole logical lines, wrapped or not: folding three wrapped lines under a header
/// leaves the header's rows and moves the next line right under them.
#[gpui::test]
fn fold_over_wrapped_lines_hides_every_row(cx: &mut TestAppContext) {
    let text = format!("{LONG}\n{LONG}\n{LONG}\nSELECT 2;");
    let end = 3 * (LONG.len() + 1) - 1;
    let fold = FoldRange {
        range: 0..end,
        kind: FoldKind::Statement,
    };
    let mut o = open_with(cx, &text, wrapped(), vec![fold]);
    let rows = starts(&o, 0).len() as u32;
    assert!(rows >= 3);
    let total = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .height_map()
            .visible_rows()
    });
    assert_eq!(total, 3 * rows + 1);
    assert!(o.editor.update(o.vcx, |v, cx| v.toggle_fold_at(0, cx)));
    draw(o.vcx);
    let (painted, total) = o.vcx.read(|cx| {
        let l = o.editor.read(cx).last_layout().unwrap();
        (l.painted_lines(), l.height_map().visible_rows())
    });
    assert_eq!(painted, vec![0, 3]);
    assert_eq!(total, rows + 1, "the hidden lines' rows are gone");
    let lh = line_height(&o);
    assert_eq!(row_top(&o, end + 1), row_top(&o, 0) + lh * rows as f32);
    // ↓ from the header's last row steps over the fold onto line 3.
    let last_row = starts(&o, 0)[rows as usize - 1];
    caret_at(&mut o, last_row + 1);
    run(&mut o, "editor.move_down");
    assert!(head(&o) > end, "{}", head(&o));
}

/// UI-EDIT-12 step 8 on a wrapped row: the candidate window sits at the caret on its
/// continuation row, during the composition and after it grows.
#[gpui::test]
fn wrapped_ime_candidate_window_follows_the_caret(cx: &mut TestAppContext) {
    let text = format!("{LONG}\nSELECT 2;");
    let mut o = open_with(cx, &text, wrapped(), Vec::new());
    let rows = starts(&o, 0);
    let at = rows[1] + 4;
    caret_at(&mut o, at);
    let lh = line_height(&o);
    let caret = o.vcx.read(|cx| o.editor.read(cx).caret_bounds().unwrap());
    assert_eq!(
        caret.origin.y,
        row_top(&o, rows[1]) + px(1.0),
        "the caret on row 1"
    );
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
    });
    draw(o.vcx);
    let (b, caret) = o.editor.update_in(o.vcx, |v, window, cx| {
        let eb = v.last_layout().unwrap().rows().bounds;
        let sel = v
            .selected_text_range(false, window, cx)
            .expect("a selection")
            .range;
        (
            v.bounds_for_range(sel, eb, window, cx).expect("painted"),
            v.caret_bounds().unwrap(),
        )
    });
    assert!(
        (b.origin.y - (caret.origin.y - px(1.0))).abs() <= px(1.0),
        "{b:?} vs {caret:?}"
    );
    assert!(
        (b.origin.x - caret.origin.x).abs() <= px(2.0),
        "{b:?} vs {caret:?}"
    );
    assert_eq!(b.size.height, lh);
    assert!(b.origin.y > row_top(&o, 0), "below the line's first row");
}

/// The Still Focus Rule (R-DF-8): toggling wrap keeps the caret's row where it was on screen.
#[gpui::test]
fn toggling_wrap_keeps_the_caret_row_still(cx: &mut TestAppContext) {
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!("SELECT {i}, {LONG}\n"));
    }
    let mut o = open_with(cx, &text, EditorConfig::default(), Vec::new());
    let line = 12;
    let at = text.match_indices('\n').nth(line - 1).unwrap().0 + 1 + 3;
    caret_at(&mut o, at);
    let before = o
        .vcx
        .read(|cx| o.editor.read(cx).caret_bounds().unwrap().origin.y);
    run(&mut o, "editor.toggle_soft_wrap");
    let after = o
        .vcx
        .read(|cx| o.editor.read(cx).caret_bounds().unwrap().origin.y);
    assert_eq!(after, before, "wrap on: the caret's row stays");
    run(&mut o, "editor.toggle_soft_wrap");
    let back = o
        .vcx
        .read(|cx| o.editor.read(cx).caret_bounds().unwrap().origin.y);
    assert_eq!(back, before, "wrap off: the caret's row stays");
}

/// R-DF-8: a narrower or wider pane rewraps, and the caret's row keeps its place on screen.
#[gpui::test]
fn resizing_the_pane_keeps_the_caret_row_still(cx: &mut TestAppContext) {
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!("SELECT {i}, {LONG}\n"));
    }
    let mut o = open_with(cx, &text, wrapped(), Vec::new());
    let line = 20;
    let at = text.match_indices('\n').nth(line - 1).unwrap().0 + 1 + 40;
    caret_at(&mut o, at);
    let before = o
        .vcx
        .read(|cx| o.editor.read(cx).caret_bounds().unwrap().origin.y);
    for width in [360.0, 520.0, 300.0, 420.0] {
        o.host.update(o.vcx, |h, cx| {
            h.width = width;
            cx.notify();
        });
        draw(o.vcx);
        let now = o
            .vcx
            .read(|cx| o.editor.read(cx).caret_bounds().unwrap().origin.y);
        assert_eq!(now, before, "width {width}");
    }
}

/// A selection and a squiggle across a wrap point paint on both rows (the probe of Task 12b's
/// review), and a zero-length item at a wrap point draws on the row it starts.
#[cfg(feature = "scene-check")]
#[gpui::test]
fn marks_across_a_wrap_point_paint_on_both_rows(cx: &mut TestAppContext) {
    use hacivat_ui_editor::{DiagSource, DiagnosticsPush, EditorDiagnostic, Severity};
    let text = format!("{LONG}\nSELECT 2;");
    let o = open_with(cx, &text, wrapped(), Vec::new());
    let rows = starts(&o, 0);
    let (y0, y1) = (row_top(&o, 0), row_top(&o, rows[1]));
    let version = o.vcx.read(|cx| o.editor.read(cx).snapshot().version);
    let diag = |range: Range<usize>| EditorDiagnostic {
        range,
        severity: Severity::Error,
        source: DiagSource::Execution,
        message: "x".into(),
        code: None,
        fixes: SmallVec::new(),
        stale: false,
    };
    o.editor.update(o.vcx, |v, cx| {
        v.push_diagnostics(
            DiagnosticsPush {
                source: DiagSource::Execution,
                version,
                scope: None,
                items: vec![diag(rows[1] - 4..rows[1] + 4), diag(rows[2]..rows[2])],
            },
            cx,
        );
    });
    o.vcx.run_until_parked();
    draw(o.vcx);
    let lh = f32::from(line_height(&o));
    let unders: Vec<(f32, f32)> = o.vcx.update(|window, _| {
        let s = window.scale_factor();
        window
            .rendered_scene()
            .underlines
            .iter()
            .map(|u| (u.bounds.origin.x.0 / s, u.bounds.origin.y.0 / s))
            .collect()
    });
    // An underline sits under its row's baseline, near the row's bottom.
    let on = |top: Pixels| {
        let t = f32::from(top) + lh / 2.0;
        unders
            .iter()
            .filter(|(_, y)| *y >= t && *y < t + lh)
            .count()
    };
    assert!(on(y0) >= 1, "row 0: {unders:?}");
    assert!(on(y1) >= 1, "row 1: {unders:?}");
    let y2 = row_top(&o, rows[2]);
    assert!(
        on(y2) >= 1,
        "the zero-length item at row 2's start: {unders:?}"
    );
}
