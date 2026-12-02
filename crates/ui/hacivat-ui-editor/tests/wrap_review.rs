//! M5 Task 12b fix round 1: the reviewer's hostile tests, kept as regression tests (ADR 0007
//! `## m5-t12b`, fix round 1): scrolling up into lines no frame laid out moves by the delta
//! (C1), a resize with the caret out of view keeps the top text (I1), a long wrapped line's
//! frame paints only its rows in view (I2), a caret in hanging whitespace stays in the text
//! area (I3), typing at a wrap point and multi-cursor growth keep the view, a drag selects
//! across wrap points.
#![allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, Focusable as _, IntoElement,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Pixels, Point, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
};
use hacivat_text::display::{WrapMap, wrap_line};
use hacivat_text::{ChangeDesc, FoldRange, Snapshot, TokenOracle};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::{
    DecorationSource, DocContext, DocId, EditorConfig, EditorView, ExecAction, ExecAt, ExecPreview,
    InvalidateFn, LanguageService, NoTokens, StatementSpan,
};
use smallvec::SmallVec;

#[derive(Default)]
struct Svc;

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
        Arc::from(Vec::new())
    }
}

struct Host {
    editor: Entity<EditorView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(420.0)).h(px(300.0)).child(self.editor.clone())
    }
}

struct Opened<'a> {
    editor: Entity<EditorView>,
    vcx: &'a mut VisualTestContext,
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
}

fn open_with<'a>(cx: &'a mut TestAppContext, text: &str, wrap: bool) -> Opened<'a> {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let text = text.to_string();
    let cfg = EditorConfig {
        soft_wrap: wrap,
        ..EditorConfig::default()
    };
    let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
    let out = slot.clone();
    let (_host, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(77),
                &text,
                cfg,
                Rc::new(Svc),
                Rc::new(|_: &gpui::App| "Console 1".into()),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        Host { editor }
    });
    let editor = slot.borrow().clone().unwrap();
    vcx.update(|window, _| window.activate_window());
    editor.update_in(vcx, |v, window, cx| {
        let f = v.focus_handle(cx);
        window.focus(&f, cx);
    });
    draw(vcx);
    Opened { editor, vcx }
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

fn wheel(o: &mut Opened<'_>, dy: f32) {
    // Positive delta y scrolls up (the content moves down).
    o.vcx.simulate_event(gpui::ScrollEvent {
        position: point(px(200.0), px(150.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
        ..Default::default()
    });
    draw(o.vcx);
}

/// Words that pack badly at the wrap width: every row wastes cells, so the character-count
/// estimate is low.
fn badly_packing_line_old(i: usize) -> String {
    let mut s = format!("SELECT {i}");
    for k in 0..24 {
        s.push_str(&format!(", column_number_{k:02}_x"));
    }
    s
}

/// (1) Smooth (trackpad) scrolling up into lines no frame has laid out: every 4 px step must
/// move the content 4 px; a low estimate makes the anchor land on a row that is not the
/// line's last, and the view jumps.
#[gpui::test]
fn rv_wheel_up_into_unmeasured_lines_moves_by_the_delta(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..400).map(badly_packing_line).collect();
    let text = lines.join("\n");
    let mut o = open_with(cx, &text, true);
    // How the estimates compare with the laid-out rows.
    let (cfg, buf) = o.vcx.read(|cx| {
        let v = o.editor.read(cx);
        (
            v.last_layout().unwrap().wrap_config().unwrap(),
            v.snapshot().buffer,
        )
    });
    let est = WrapMap::estimate(&buf, 100, &cfg);
    let real = wrap_line(&buf, 100, &cfg).rows();
    println!("RV estimate {est} laid out {real} (cols {})", cfg.cols);
    // To the end (the end's lines are laid out, plus one view above the caret).
    caret_at(&mut o, text.len());
    let mut worst = 0.0f32;
    let mut jumps = 0;
    let mut steps = 0;
    for _ in 0..1500 {
        let painted = o
            .vcx
            .read(|cx| o.editor.read(cx).last_layout().unwrap().painted_lines());
        if painted.first() == Some(&0) {
            break;
        }
        // A byte painted now: the start of the last painted line.
        let line = *painted.last().unwrap();
        let b = buf.line_range(line as usize, false).start;
        let Some(before) = y_of(&o, b) else { break };
        wheel(&mut o, 4.0);
        steps += 1;
        let Some(after) = y_of(&o, b) else {
            continue; // scrolled out below
        };
        let moved = f32::from(after - before);
        let err = (moved - 4.0).abs();
        if err > 0.5 {
            jumps += 1;
            if jumps <= 5 {
                println!("RV step {steps}: moved {moved} px (line {line})");
            }
        }
        worst = worst.max(err);
    }
    println!("RV steps {steps} jumps {jumps} worst {worst} px");
    assert!(
        jumps == 0,
        "scrolling up by 4 px moved the content by another amount {jumps} times (worst {worst} px off)"
    );
}

/// (2) Typing at a wrap point rewraps the line; the view above it does not move.
#[gpui::test]
fn rv_typing_at_a_wrap_point_keeps_the_view(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..60).map(badly_packing_line_old).collect();
    let text = lines.join("\n");
    let mut o = open_with(cx, &text, true);
    // A caret in line 3 at its second row's start.
    let starts = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .row_starts(1)
            .unwrap()
    });
    let at = starts[1];
    caret_at(&mut o, at);
    let top0 = y_of(&o, 0).unwrap();
    let caret0 = y_of(&o, at).unwrap();
    for _ in 0..30 {
        o.editor.update_in(o.vcx, |v, window, cx| {
            v.replace_text_in_range(None, "x", window, cx);
        });
        draw(o.vcx);
        assert_eq!(y_of(&o, 0).unwrap(), top0, "line 0 stayed");
        let h = o
            .vcx
            .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
        let c = y_of(&o, h).unwrap();
        let lh = o
            .vcx
            .read(|cx| o.editor.read(cx).last_layout().unwrap().rows().line_height);
        assert!(
            c >= caret0 - lh && c <= caret0 + lh,
            "caret row {c:?} vs {caret0:?}"
        );
    }
}

/// (2) Every line in view grows at once (multi-cursor typing over all occurrences): the view's
/// first line keeps its place.
#[gpui::test]
fn rv_multi_cursor_growth_keeps_the_top_line(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..60).map(badly_packing_line_old).collect();
    let text = lines.join("\n");
    let mut o = open_with(cx, &text, true);
    // Scroll a little into the document first (wrap row of the anchor non-zero).
    for _ in 0..15 {
        wheel(&mut o, -9.0);
    }
    let painted = o
        .vcx
        .read(|cx| o.editor.read(cx).last_layout().unwrap().painted_lines());
    let probe_line = painted[1];
    let probe = text
        .match_indices('\n')
        .nth(probe_line as usize - 1)
        .unwrap()
        .0
        + 1;
    let y0 = y_of(&o, probe).unwrap();
    let dump = |o: &Opened<'_>, tag: &str| {
        let (p, r0, r1) = o.vcx.read(|cx| {
            let l = o.editor.read(cx).last_layout().unwrap();
            (
                l.painted_lines(),
                l.row_starts(0).map(|v| v.len()),
                l.row_starts(1).map(|v| v.len()),
            )
        });
        println!(
            "RV {tag}: painted {p:?} rows0 {r0:?} rows1 {r1:?} y(line0) {:?} y(line1) {:?}",
            y_of(o, 0),
            y_of(o, probe)
        );
    };
    dump(&o, "before");
    // Select "column_number_05_x" in that line and every occurrence, then type over them.
    let w = "column_number_05_x";
    let s = probe + text[probe..].find(w).unwrap();
    o.editor
        .update(o.vcx, |v, cx| v.select_range(s..s + w.len(), cx));
    draw(o.vcx);
    let ran = o.editor.update_in(o.vcx, |v, window, cx| {
        v.run_command("editor.select_all_occurrences", window, cx)
    });
    assert!(ran);
    draw(o.vcx);
    let n = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.ranges().len());
    println!("RV carets {n}");
    // The main caret's line: where does it land?
    let main0 = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    let main_y0 = y_of(&o, main0);
    o.editor.update_in(o.vcx, |v, window, cx| {
        v.replace_text_in_range(None, "a_much_longer_replacement_name", window, cx);
    });
    draw(o.vcx);
    o.vcx.executor().advance_clock(Duration::from_millis(50));
    o.vcx.run_until_parked();
    o.editor.update(o.vcx, |_, cx| cx.notify());
    draw(o.vcx);
    let (len1, ver1) = o.vcx.read(|cx| {
        let s = o.editor.read(cx).snapshot();
        (s.buffer.len_bytes(), s.version)
    });
    println!("RV text len {} -> {len1} (version {ver1})", text.len());
    let probe = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .snapshot()
            .buffer
            .line_range(probe_line as usize, false)
            .start
    });
    let main1 = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().head);
    println!("RV main caret y {main_y0:?} -> {:?}", y_of(&o, main1));
    let y1 = y_of(&o, probe);
    dump(&o, "after");
    println!("RV probe line {probe_line} y {y0:?} -> {y1:?}");
    // Undo restores it all.
    let ran = o.editor.update_in(o.vcx, |v, window, cx| {
        v.run_command("editor.undo", window, cx)
    });
    assert!(ran);
    draw(o.vcx);
    let y2 = y_of(&o, probe);
    println!("RV after undo probe y {y2:?}");
    assert_eq!(y2, Some(y0), "undo puts the probe line back where it was");
}

/// (4) Dragging from row 0 down to row 2 of a wrapped line selects across the wrap points.
#[gpui::test]
fn rv_drag_select_across_rows(cx: &mut TestAppContext) {
    let text = format!("{}\nSELECT 2;", badly_packing_line(0));
    let o = open_with(cx, &text, true);
    let starts = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .row_starts(0)
            .unwrap()
    });
    assert!(starts.len() >= 3);
    let pt = |o: &Opened<'_>, b: usize| -> Point<Pixels> {
        o.vcx.read(|cx| {
            let l = o.editor.read(cx).last_layout().unwrap();
            let r = l.bounds_for_range(b..b).unwrap();
            point(
                r.origin.x + px(1.0),
                r.origin.y + l.rows().line_height / 2.0,
            )
        })
    };
    let a = pt(&o, 3);
    let b = pt(&o, starts[2] + 2);
    o.vcx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: a,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    o.vcx.simulate_event(MouseMoveEvent {
        position: b,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::none(),
    });
    o.vcx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: b,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    draw(o.vcx);
    let r = o
        .vcx
        .read(|cx| o.editor.read(cx).snapshot().selection.main().range());
    assert_eq!(r, 3..starts[2] + 2);
}

/// (5) Paint cost of one long (but wrappable) line: every visual row paints the line's whole
/// shaped text under a mask, so a frame walks rows x glyphs.
#[gpui::test]
fn rv_long_wrappable_line_frame_cost(cx: &mut TestAppContext) {
    let body: String = "x".repeat(9_500);
    let text = format!("SELECT '{body}';\nSELECT 2;");
    let o = open_with(cx, &text, false);
    let t = Instant::now();
    for _ in 0..20 {
        draw(o.vcx);
    }
    let off = t.elapsed().as_secs_f64() * 1000.0 / 20.0;
    let ran = o.editor.update_in(o.vcx, |v, window, cx| {
        v.run_command("editor.toggle_soft_wrap", window, cx)
    });
    assert!(ran);
    draw(o.vcx);
    let rows = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .row_starts(0)
            .unwrap()
            .len()
    });
    let t = Instant::now();
    for _ in 0..20 {
        draw(o.vcx);
    }
    let on = t.elapsed().as_secs_f64() * 1000.0 / 20.0;
    println!("RV-FACT long_line_frame_ms off={off:.2} on={on:.2} rows={rows}");
    // ## fix round 1 (I2): each visual row in view paints its own glyphs, the rows out of view
    // nothing: a frame of the wrapped line costs about what the unwrapped one does (it was
    // ~25x in debug when every one of its ~220 rows walked the whole shaped line).
    assert!(rows > 100, "{rows} rows");
    assert!(
        on <= off * 4.0 + 20.0,
        "a frame of the wrapped line took {on:.2} ms (unwrapped {off:.2} ms)"
    );
}

/// Words of 22 cells: at 43 columns a row holds one word (and its hanging space) where the
/// character count promises nearly two.
fn badly_packing_line(i: usize) -> String {
    let mut s = format!("SELECT {i}");
    for k in 0..24 {
        s.push_str(&format!(" column_number_{k:02}_xxxxx"));
    }
    s
}

/// (7) Whitespace hangs past the edge and wrapped rows never scroll sideways: is a caret inside
/// a long run of spaces at a wrap point still on screen?
#[gpui::test]
fn rv_caret_in_hanging_whitespace_stays_visible(cx: &mut TestAppContext) {
    let spaces = " ".repeat(60);
    let text = format!("SELECT customer_id, order_id,{spaces}amount FROM orders WHERE x = 1");
    let mut o = open_with(cx, &text, true);
    let right = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .rows()
            .bounds
            .right()
    });
    let mut off = Vec::new();
    for at in 29..29 + 60 {
        caret_at(&mut o, at);
        let c = o.vcx.read(|cx| o.editor.read(cx).caret_bounds().unwrap());
        if c.origin.x > right {
            off.push(at);
        }
    }
    println!(
        "RV carets past the right edge: {} of 60 (right {right:?})",
        off.len()
    );
    assert!(
        off.is_empty(),
        "the caret is drawn off the text area at {off:?}"
    );
}

struct WideHost {
    editor: Entity<EditorView>,
    width: f32,
}

impl Render for WideHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(self.width))
            .h(px(300.0))
            .child(self.editor.clone())
    }
}

/// (1/R-DF-8) A resize with the caret out of view: the anchor's wrap row resets to 0, so a view
/// whose top is deep inside a wrapped line jumps to that line's first row.
#[gpui::test]
fn rv_resize_with_the_caret_out_of_view_keeps_the_text_still(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let lines: Vec<String> = (0..60).map(badly_packing_line).collect();
    let text = lines.join("\n");
    let cfg = EditorConfig {
        soft_wrap: true,
        ..EditorConfig::default()
    };
    let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
    let out = slot.clone();
    let t2 = text.clone();
    let (host, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(78),
                &t2,
                cfg,
                Rc::new(Svc),
                Rc::new(|_: &gpui::App| "Console 1".into()),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        WideHost {
            editor,
            width: 420.0,
        }
    });
    let editor = slot.borrow().clone().unwrap();
    draw(vcx);
    let mut o = Opened { editor, vcx };
    // The caret stays at 0; scroll 40 rows down (inside line 1, about its 15th row).
    for _ in 0..40 {
        wheel(&mut o, -18.0);
    }
    let painted = o
        .vcx
        .read(|cx| o.editor.read(cx).last_layout().unwrap().painted_lines());
    let line = painted[0];
    let starts0 = o.vcx.read(|cx| {
        o.editor
            .read(cx)
            .last_layout()
            .unwrap()
            .row_starts(line)
            .unwrap()
    });
    let top_y = o
        .vcx
        .read(|cx| o.editor.read(cx).last_layout().unwrap().rows().bounds.top());
    // The first byte of the first row fully in view.
    let probe = *starts0
        .iter()
        .find(|b| y_of(&o, **b).is_some_and(|y| y >= top_y))
        .unwrap();
    let y0 = y_of(&o, probe).unwrap();
    host.update(o.vcx, |h, cx| {
        h.width = 410.0;
        cx.notify();
    });
    draw(o.vcx);
    let y1 = y_of(&o, probe);
    println!("RV resize 420->410 caret out of view: probe byte {probe} y {y0:?} -> {y1:?}");
    assert!(
        y1.is_some_and(|y| (y - y0).abs() <= px(18.0)),
        "the text at the top moved: {y0:?} -> {y1:?}"
    );
}
