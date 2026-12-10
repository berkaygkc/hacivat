//! M5 Task 43: the editor's share of the typing gates, in the GPUI test platform (commit and
//! draw on the calling thread; no GPU present, so a lower bound of the real frame, which the
//! app bench `b3` measures). `#[ignore = "perf"]`, `HACIVAT_PERF=1`, `--release`; each measure
//! prints a `bench-ide:` line (the `sql_testkit::perf` format, inlined: this crate reaches no
//! SQL crate) before its assertion.
//!
//! - **P9** `long_line_keystroke` (ADR 0001 addendum carry): the worst of 300 keystrokes in the
//!   middle of a 100,000-character line (Reduced mode, the product's truth for it), ≤ 16 ms.
//! - **P11** `long_line_keystroke_with_wrap`: the same with soft wrap on (UI-EDIT-07; T12b): on
//!   the 100,000-character line the tier suspends wrap (R-M5-42), so it is measured as the
//!   product runs it; and on the longest line the full tier still wraps (60,000 characters,
//!   under the 64 KB long-line rule), where every keystroke rewraps it. Both ≤ 16 ms worst.
//! - **P11** `typing_p95_with_wrap`: 300 keystrokes at line 25,000 of a 50,000-line, ~2 MB file
//!   with soft wrap on, p95 ≤ 16 ms.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, IntoElement, ParentElement as _,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, div,
};
use hacivat_ui::l10n::{EnglishDefaults, UiText};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_editor::{DocId, EditorConfig, EditorView, FailClosedService, SoftWrap, Tier};

fn perf_enabled() -> bool {
    std::env::var("HACIVAT_PERF").as_deref() == Ok("1")
}

struct Host {
    editor: Entity<EditorView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(gpui::px(900.0))
            .h(gpui::px(600.0))
            .child(self.editor.clone())
    }
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
}

fn open(
    cx: &mut TestAppContext,
    text: String,
    wrap: bool,
) -> (Entity<EditorView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::install(cx, ThemeMode::Dark);
        cx.set_global(UiText(Arc::new(EnglishDefaults::new())));
    });
    let cfg = EditorConfig {
        soft_wrap: wrap,
        ..EditorConfig::default()
    };
    let slot: Rc<RefCell<Option<Entity<EditorView>>>> = Rc::default();
    let out = slot.clone();
    let (_, vcx) = cx.add_window_view(move |window, cx| {
        let editor = cx.new(|cx| {
            EditorView::new(
                DocId(43),
                &text,
                cfg,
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
    draw(vcx);
    (editor, vcx)
}

/// `n` keystrokes at `at` (a character, erased by the next one's Backspace every other key: the
/// text keeps its size), each timed from the input handler through the frame's draw.
fn type_at(e: &Entity<EditorView>, vcx: &mut VisualTestContext, at: usize, n: usize) -> Vec<Duration> {
    e.update(vcx, |v, cx| v.select_range(at..at, cx));
    draw(vcx);
    let mut took = Vec::with_capacity(n);
    for i in 0..n + 10 {
        let started = Instant::now();
        e.update_in(vcx, |v, window, cx| {
            if i % 2 == 0 {
                v.replace_text_in_range(None, "x", window, cx);
            } else {
                v.run_command("editor.delete_backward", window, cx);
            }
        });
        draw(vcx);
        // The first ten warm the shapes.
        if i >= 10 {
            took.push(started.elapsed());
        }
    }
    took
}

/// Nearest-rank statistics and the `bench-ide:` line; whether `stat` ≤ `budget_ms`.
fn emit(id: &str, name: &str, times: &mut [Duration], stat: &str, budget_ms: f64, extra: &str) -> bool {
    times.sort_unstable();
    let n = times.len();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let at = |q: usize| ms(times[(n * q).div_ceil(100).saturating_sub(1).min(n - 1)]);
    let (best, p50, p95, p99, max) = (ms(times[0]), at(50), at(95), at(99), ms(times[n - 1]));
    let value = match stat {
        "p95" => p95,
        "max" => max,
        _ => unreachable!(),
    };
    let pass = value <= budget_ms;
    println!(
        "bench-ide: {{\"id\":\"{id}\",\"name\":\"{name}\",\"n\":{n},\"best_ms\":{best:.4},\"p50_ms\":{p50:.4},\"p95_ms\":{p95:.4},\"p99_ms\":{p99:.4},\"max_ms\":{max:.4},\"stat\":\"{stat}\",\"budget_ms\":{budget_ms:.4},\"pass\":{pass}{extra}}}"
    );
    pass
}

/// A file of `lines` SQL lines (~41 bytes each: the B3 fixture's density), and a line of
/// `long` characters in its middle when `long > 0`.
fn file(lines: usize, long: usize) -> String {
    let mut s = String::with_capacity(lines * 42 + long);
    for i in 0..lines {
        if long > 0 && i == lines / 2 {
            s.push_str("SELECT '");
            s.push_str(&"abcdefghij ".repeat(long / 11));
            s.push_str("';\n");
            continue;
        }
        s.push_str(&format!("SELECT c{i}, name FROM orders WHERE id = {i};\n"));
    }
    s
}

/// The middle of the longest line.
fn middle_of_longest(text: &str) -> usize {
    let mut start = 0;
    let mut best = (0, 0);
    for line in text.split_inclusive('\n') {
        if line.len() > best.1 {
            best = (start, line.len());
        }
        start += line.len();
    }
    best.0 + best.1 / 2
}

#[gpui::test]
#[ignore = "perf"]
fn long_line_keystroke(cx: &mut TestAppContext) {
    if !perf_enabled() {
        return;
    }
    let text = file(2_000, 100_000);
    let at = middle_of_longest(&text);
    let (e, vcx) = open(cx, text, false);
    assert_eq!(vcx.read(|cx| e.read(cx).status().tier), Tier::Reduced);
    let mut took = type_at(&e, vcx, at, 300);
    let ok = emit(
        "P9",
        "long_line_keystroke",
        &mut took,
        "max",
        16.0,
        ",\"line_chars\":100000,\"tier\":\"Reduced\"",
    );
    assert!(ok, "P9: the worst keystroke is over 16 ms");
}

#[gpui::test]
#[ignore = "perf"]
fn long_line_keystroke_with_wrap(cx: &mut TestAppContext) {
    if !perf_enabled() {
        return;
    }
    // The 100,000-character line: Reduced, wrap suspended (the product's truth).
    let text = file(2_000, 100_000);
    let at = middle_of_longest(&text);
    let (e, vcx) = open(cx, text, true);
    let status = vcx.read(|cx| e.read(cx).status());
    assert_eq!(status.tier, Tier::Reduced);
    assert_eq!(status.soft_wrap, SoftWrap::Suspended);
    let mut took = type_at(&e, vcx, at, 300);
    let reduced = emit(
        "P11",
        "long_line_keystroke_with_wrap_reduced",
        &mut took,
        "max",
        16.0,
        ",\"line_chars\":100000,\"tier\":\"Reduced\",\"wrap\":\"Suspended\"",
    );
    drop(e);
    // The longest line the full tier holds, wrapped (a second window).
    let text = file(2_000, 60_000);
    let at = middle_of_longest(&text);
    let (e, vcx) = open(cx, text, true);
    let status = vcx.read(|cx| e.read(cx).status());
    assert_eq!(status.tier, Tier::Full);
    assert_eq!(status.soft_wrap, SoftWrap::On);
    let mut took = type_at(&e, vcx, at, 300);
    let full = emit(
        "P11",
        "long_line_keystroke_with_wrap_full",
        &mut took,
        "max",
        16.0,
        ",\"line_chars\":60000,\"tier\":\"Full\",\"wrap\":\"On\"",
    );
    assert!(reduced && full, "P11: a long-line keystroke with wrap is over 16 ms");
}

#[gpui::test]
#[ignore = "perf"]
fn typing_p95_with_wrap(cx: &mut TestAppContext) {
    if !perf_enabled() {
        return;
    }
    let text = file(50_000, 0);
    let line_25k = text
        .split_inclusive('\n')
        .take(25_000)
        .map(str::len)
        .sum::<usize>()
        - 1;
    let bytes = text.len();
    let (e, vcx) = open(cx, text, true);
    let status = vcx.read(|cx| e.read(cx).status());
    assert_eq!(status.tier, Tier::Full);
    assert_eq!(status.soft_wrap, SoftWrap::On);
    let mut took = type_at(&e, vcx, line_25k, 300);
    let ok = emit(
        "P11",
        "typing_p95_with_wrap",
        &mut took,
        "p95",
        16.0,
        &format!(",\"bytes\":{bytes},\"lines\":50000"),
    );
    assert!(ok, "P11: typing p95 with wrap is over 16 ms");
}
