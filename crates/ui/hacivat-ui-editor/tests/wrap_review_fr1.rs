//! M5 Task 12b fix round 2: the reviewer's hostile tests of fix round 1, kept as regression
//! tests (ADR 0007 `## m5-t12b`, fix round 2): a wider pane and a live resize drag with the
//! caret out of view keep the top text (I1, the remap before `snap_visible`), the caret's row
//! under a resize drag, the wheel over folds and mixed estimates, a drag-select past the top
//! edge scrolls by the overshoot without jumping (D1), many edits then undo, IME in hanging
//! whitespace.
#![allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, Focusable as _, IntoElement,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};
use hacivat_text::{ChangeDesc, FoldKind, FoldRange, Snapshot, TokenOracle};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::{
    DecorationSource, DocContext, DocId, EditorConfig, EditorView, ExecAction, ExecAt, ExecPreview,
    InvalidateFn, LanguageService, NoTokens, StatementSpan,
};
use smallvec::SmallVec;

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

fn draw(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
}

fn open<'a>(cx: &'a mut TestAppContext, text: &str, folds: Vec<FoldRange>) -> Opened<'a> {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let text = text.to_string();
    let cfg = EditorConfig {
        soft_wrap: true,
        ..EditorConfig::default()
    };
    let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
    let out = slot.clone();
    let (host, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(91),
                &text,
                cfg,
                Rc::new(Svc { folds }),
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

fn caret_at(o: &mut Opened<'_>, at: usize) {
    o.editor.update(o.vcx, |v, cx| v.select_range(at..at, cx));
    o.vcx.executor().advance_clock(Duration::from_millis(100));
    o.vcx.run_until_parked();
    draw(o.vcx);
}

fn y_of(o: &Opened<'_>, b: usize) -> Option<Pixels> {
    o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .and_then(|l| l.point_for_offset(b))
            .map(|p| p.y)
    })
}

fn lh(o: &Opened<'_>) -> f32 {
    o.vcx
        .read(|cx| f32::from(o.editor.read(cx).last_layout().unwrap().rows().line_height))
}

fn area_top(o: &Opened<'_>) -> Pixels {
    o.vcx
        .read(|cx| o.editor.read(cx).last_layout().unwrap().rows().bounds.top())
}

fn wheel(o: &mut Opened<'_>, dy: f32) {
    o.vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(150.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
        ..Default::default()
    });
    draw(o.vcx);
}

fn resize(o: &mut Opened<'_>, w: f32) {
    o.host.update(o.vcx, |h, cx| {
        h.width = w;
        cx.notify();
    });
    draw(o.vcx);
}

/// The first byte of the first visual row whose top is inside the text area.
fn top_probe(o: &Opened<'_>) -> usize {
    let top = area_top(o);
    let painted = o
        .vcx
        .read(|cx| o.editor.read(cx).last_layout().unwrap().painted_lines());
    for line in painted {
        let starts = o.vcx.read(|cx| {
            o.editor
                .read(cx)
                .last_layout()
                .unwrap()
                .row_starts(line)
                .unwrap()
        });
        for s in starts {
            if y_of(o, s).is_some_and(|y| y >= top) {
                return s;
            }
        }
    }
    panic!("no row in view");
}

fn bad(i: usize) -> String {
    let mut s = format!("SELECT {i}");
    for k in 0..24 {
        s.push_str(&format!(" column_number_{k:02}_xxxxx"));
    }
    s
}

fn good(i: usize) -> String {
    let mut s = format!("SELECT {i}");
    for k in 0..24 {
        s.push_str(&format!(", column_number_{k:02}_x"));
    }
    s
}

/// I1 when the pane grows: the anchor sits deeper in its line than the line has rows at the new
/// width; the top text must stay at the top.
#[gpui::test]
fn fr1_widen_with_the_anchor_deep_in_a_line(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..60).map(bad).collect();
    let text = lines.join("\n");
    let mut o = open(cx, &text, Vec::new());
    for _ in 0..20 {
        wheel(&mut o, -18.0);
    }
    let probe = top_probe(&o);
    let y0 = y_of(&o, probe).unwrap();
    let rows_before = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .row_starts(0)
            .map(|s| s.len())
    });
    resize(&mut o, 800.0);
    let rows_after = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .row_starts(0)
            .map(|s| s.len())
    });
    let y1 = y_of(&o, probe);
    let top = area_top(&o);
    println!(
        "FR1 widen: line 0 rows {rows_before:?} -> {rows_after:?}; probe {probe} y {y0:?} -> {y1:?} (area top {top:?})"
    );
    let l = lh(&o);
    assert!(
        y1.is_some_and(|y| f32::from(y - top) >= -l && f32::from(y - top) <= 2.0 * l),
        "the top text left the top: {y0:?} -> {y1:?}"
    );
}

/// I1 under a live resize drag (many widths), the caret out of view: the top text never moves
/// more than a row from the top.
#[gpui::test]
fn fr1_resize_drag_caret_out_of_view(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..80)
        .map(|i| if i % 2 == 0 { bad(i) } else { good(i) })
        .collect();
    let text = lines.join("\n");
    let mut o = open(cx, &text, Vec::new());
    for _ in 0..60 {
        wheel(&mut o, -18.0);
    }
    let mut widths: Vec<f32> = Vec::new();
    let mut w = 420.0;
    while w > 300.0 {
        w -= 4.0;
        widths.push(w);
    }
    while w < 760.0 {
        w += 8.0;
        widths.push(w);
    }
    while w > 420.0 {
        w -= 8.0;
        widths.push(w);
    }
    let l = lh(&o);
    let mut worst = 0.0f32;
    let mut bad_steps = 0;
    for w in widths {
        let probe = top_probe(&o);
        let y0 = y_of(&o, probe).unwrap();
        resize(&mut o, w);
        let y1 = y_of(&o, probe);
        let d = y1.map_or(f32::INFINITY, |y| f32::from(y - y0).abs());
        worst = worst.max(d);
        if d > l {
            bad_steps += 1;
            if bad_steps <= 5 {
                println!("FR1 drag width {w}: top text moved {y0:?} -> {y1:?}");
            }
        }
    }
    println!("FR1 resize drag (caret out): steps moved > 1 row: {bad_steps}, worst {worst}");
    assert_eq!(bad_steps, 0);
}

/// R-DF-8 under a live resize drag, the caret in view: its row stays put every frame.
#[gpui::test]
fn fr1_resize_drag_caret_in_view(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..80)
        .map(|i| if i % 2 == 0 { bad(i) } else { good(i) })
        .collect();
    let text = lines.join("\n");
    let mut o = open(cx, &text, Vec::new());
    let at = text.match_indices('\n').nth(30).unwrap().0 + 1 + 100;
    caret_at(&mut o, at);
    let before = o
        .vcx
        .read(|cx| o.editor.read(cx).caret_bounds().unwrap().origin.y);
    let mut moved = Vec::new();
    let mut w = 420.0;
    for step in 0..120 {
        w = if step < 30 {
            w - 4.0
        } else if step < 90 {
            w + 8.0
        } else {
            w - 8.0
        };
        resize(&mut o, w);
        let now = o
            .vcx
            .read(|cx| o.editor.read(cx).caret_bounds().unwrap().origin.y);
        if now != before {
            moved.push((w, now));
        }
    }
    println!(
        "FR1 resize drag (caret in): moved at {:?}",
        &moved[..moved.len().min(5)]
    );
    assert!(moved.is_empty());
}

/// C1 with folds above and mixed estimate errors, at several wheel deltas.
#[gpui::test]
fn fr1_wheel_up_with_folds_and_mixed_estimates(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..300)
        .map(|i| match i % 3 {
            0 => bad(i),
            1 => good(i),
            _ => format!("SELECT {i};"),
        })
        .collect();
    let text = lines.join("\n");
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let line_end = |l: usize| starts.get(l + 1).map_or(text.len(), |s| s - 1);
    let fold_at = [
        (10usize, 14usize),
        (60, 75),
        (150, 152),
        (200, 230),
        (280, 285),
    ];
    let folds: Vec<FoldRange> = fold_at
        .iter()
        .map(|&(a, b)| FoldRange {
            range: starts[a]..line_end(b),
            kind: FoldKind::Statement,
        })
        .collect();
    let mut o = open(cx, &text, folds);
    for &(a, _) in &fold_at {
        assert!(
            o.editor
                .update(o.vcx, |v, cx| v.toggle_fold_at(a as u32, cx))
        );
    }
    draw(o.vcx);
    caret_at(&mut o, text.len());
    let deltas = [4.0f32, 37.0, 90.0, 13.0, 250.0, 1.0];
    let mut jumps = 0;
    let mut steps = 0;
    for i in 0..3000 {
        let painted = o
            .vcx
            .read(|cx| o.editor.read(cx).last_layout().unwrap().painted_lines());
        if painted.first() == Some(&0) {
            break;
        }
        let line = *painted.last().unwrap();
        let b = starts[line as usize];
        let Some(before) = y_of(&o, b) else { break };
        let d = deltas[i % deltas.len()];
        wheel(&mut o, d);
        steps += 1;
        let Some(after) = y_of(&o, b) else { continue };
        let moved = f32::from(after - before);
        if (moved - d).abs() > 0.5 {
            jumps += 1;
            if jumps <= 5 {
                println!("FR1 step {steps}: wheel {d} moved {moved} (line {line})");
            }
        }
    }
    println!("FR1 folds+mixed: steps {steps} jumps {jumps}");
    assert_eq!(jumps, 0);
}

/// C1 for a drag-select running upward past the top at speed: each move scrolls by the clamped
/// overshoot, exactly.
#[gpui::test]
fn fr1_drag_select_upward_at_speed(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..200)
        .map(|i| if i % 2 == 0 { bad(i) } else { good(i) })
        .collect();
    let text = lines.join("\n");
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut o = open(cx, &text, Vec::new());
    caret_at(&mut o, text.len());
    let top = area_top(&o);
    let down = point(px(200.0), top + px(150.0));
    o.vcx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: down,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    draw(o.vcx);
    let l = lh(&o);
    let mut jumps = 0;
    let mut steps = 0;
    for _ in 0..600 {
        let painted = o
            .vcx
            .read(|cx| o.editor.read(cx).last_layout().unwrap().painted_lines());
        if painted.first() == Some(&0) {
            break;
        }
        let line = *painted.last().unwrap();
        let b = starts[line as usize];
        let Some(before) = y_of(&o, b) else { break };
        o.vcx.simulate_event(MouseMoveEvent {
            position: point(px(200.0), top - px(400.0)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::none(),
        });
        draw(o.vcx);
        steps += 1;
        let Some(after) = y_of(&o, b) else { continue };
        let moved = f32::from(after - before);
        if (moved - 3.0 * l).abs() > 0.5 {
            jumps += 1;
            if jumps <= 5 {
                println!("FR1 drag step {steps}: moved {moved} (want {})", 3.0 * l);
            }
        }
    }
    o.vcx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(200.0), top - px(400.0)),
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    println!("FR1 drag-select up: steps {steps} jumps {jumps}");
    assert_eq!(jumps, 0);
}

/// The many-edits path (> 64 carets) then undo: the text at the top comes back to its place.
#[gpui::test]
fn fr1_many_edits_then_undo_keep_the_view(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..200)
        .map(|i| if i % 2 == 0 { bad(i) } else { good(i) })
        .collect();
    let text = lines.join("\n");
    let mut o = open(cx, &text, Vec::new());
    for _ in 0..120 {
        wheel(&mut o, -25.0);
    }
    let painted = o
        .vcx
        .read(|cx| o.editor.read(cx).last_layout().unwrap().painted_lines());
    let probe = top_probe(&o);
    let y0 = y_of(&o, probe).unwrap();
    let line0 = painted[0];
    let ls = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .snapshot()
            .buffer
            .line_range(line0 as usize, false)
            .start
    });
    let y_line0 = y_of(&o, ls).unwrap();
    // Every line has "column_number_03_x": select one in view and all of them (200 carets).
    let w = "column_number_03_x";
    // An occurrence drawn inside the view (no reveal scroll from selecting it).
    let area_bottom = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .rows()
            .bounds
            .bottom()
    });
    let top = area_top(&o);
    let s = text[ls..]
        .match_indices(w)
        .map(|(i, _)| ls + i)
        .find(|&b| y_of(&o, b).is_some_and(|y| y >= top && y + px(18.0) <= area_bottom))
        .expect("an occurrence in view");
    o.editor
        .update(o.vcx, |v, cx| v.select_range(s..s + w.len(), cx));
    draw(o.vcx);
    println!(
        "FR1 many edits: after selecting, top line y {:?} (was {y_line0:?})",
        y_of(&o, ls)
    );
    assert!(o.editor.update_in(o.vcx, |v, window, cx| v.run_command(
        "editor.select_all_occurrences",
        window,
        cx
    )));
    draw(o.vcx);
    let n = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.ranges().len());
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_text_in_range(None, "q", window, cx);
    });
    draw(o.vcx);
    let ls1 = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .snapshot()
            .buffer
            .line_range(line0 as usize, false)
            .start
    });
    let y_line0_edit = y_of(&o, ls1);
    assert!(o.editor.update_in(o.vcx, |v, window, cx| v.run_command(
        "editor.undo",
        window,
        cx
    )));
    draw(o.vcx);
    let y1 = y_of(&o, probe);
    println!(
        "FR1 many edits ({n} carets): top line start y {y_line0:?} -> {y_line0_edit:?} (edit); probe y {y0:?} -> {y1:?} (undo)"
    );
    assert!(n > 64);
    assert_eq!(y1, Some(y0));
}

/// I3 with the IME: a composition in hanging whitespace; its candidate window and the caret
/// stay inside the text area.
#[gpui::test]
fn fr1_ime_in_hanging_whitespace(cx: &mut TestAppContext) {
    let spaces = " ".repeat(60);
    let text = format!("SELECT customer_id, order_id,{spaces}amount FROM orders WHERE x = 1");
    let mut o = open(cx, &text, Vec::new());
    caret_at(&mut o, 29 + 50);
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
    });
    draw(o.vcx);
    let (b, caret, area) = o.editor.update_in(o.vcx, |v, window, cx| {
        let eb = v.last_layout().unwrap().rows().bounds;
        let sel = v.selected_text_range(false, window, cx).unwrap().range;
        (
            v.bounds_for_range(sel, eb, window, cx).unwrap(),
            v.caret_bounds().unwrap(),
            eb,
        )
    });
    println!("FR1 ime bounds {b:?} caret {caret:?} area {area:?}");
    assert!(b.origin.x <= area.right() && caret.origin.x <= area.right());
    assert!(b.origin.x >= area.left());
}
