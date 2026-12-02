//! The paint order (Task 19), adapted from harman to `design/m3a-query/NOTES.md` surface 1:
//! the `panel` ground (under the gutter too: the mock gives the gutter no fill of its own),
//! the gutter (`gutter::paint`), the inlay wells under executable comments (`seam_soft`; under
//! the band, so the translucent Run preview still shows over them; review round 1), the line
//! backgrounds (the Run preview band, `preview::paint_band`),
//! the selection (`blue_tint_strong` focused, `seam_strong` unfocused), the text runs (control
//! chips on `seam_soft`), the IME underline, the marks (`marks::paint`), the carets (2 × 16 px
//! `blue`, 1 px below the row's top, only while focused), the scrollbar markers and the
//! horizontal thumb. Everything inside the text area is clipped to it, so text scrolled sideways
//! never covers the gutter. **No red quad**: Production Red is reserved (DESIGN.md).
//!
//! Also here: the caret blink's clock ([`Blink`]): the platform half-period (530 ms; GPUI
//! exposes no platform blink rate at the pin), solid while typing (every input restarts it), solid
//! again and stopped after 10 s without input, and static under reduced motion (NOTES open
//! question 3).
//!
//! ## m5-t12b: a wrapped line paints row by row (`FrameLayout::spans`; its text once per visual
//! row, clipped to that row's x range and moved onto it).

use std::ops::Range;
use std::time::{Duration, Instant};

use hacivat_text::Snapshot;
use hacivat_ui_core::gpui_surface::{
    App, Bounds, ContentMask, Corners, Pixels, Task, TextAlign, Window, fill, point, px, size,
};

use crate::element::{FrameLayout, PieceKind, RowLayout, VisibleRows};
use crate::preview::{self, BandState};
use crate::theme::EditorTheme;

/// A control chip's inner padding and outer margin (NOTES "Control chip": padding 0 2 px,
/// margin 0 1 px), its height and corner radius.
pub(crate) const CHIP_PAD: f32 = 2.0;
pub(crate) const CHIP_MARGIN: f32 = 1.0;
const CHIP_HEIGHT: f32 = 14.0;
const CHIP_RADIUS: f32 = 3.0;
/// The caret: 2 px wide, the row's height less 2 px (16 px on 18 px rows), 1 px below its top.
pub(crate) const CARET_WIDTH: f32 = 2.0;
/// The horizontal thumb: 4 px tall, 2 px above the bottom, radius 3, at least 24 px wide.
// ## m3c-t33-find (named exception): its geometry moved to `scrollbar::h_thumb` (the drag
// hit-tests the same box).
pub(crate) const THUMB_HEIGHT: f32 = 4.0;
pub(crate) const THUMB_BOTTOM: f32 = 2.0;
pub(crate) const THUMB_MIN: f32 = 24.0;
/// The IME underline sits this far under the baseline (NOTES surface 1).
const IME_UNDERLINE_GAP: f32 = 3.0;

/// The code area's ground.
pub(crate) fn background(bounds: Bounds<Pixels>, theme: &EditorTheme, window: &mut Window) {
    window.paint_quad(fill(bounds, theme.background));
}

/// The window x of content x `x` (from a line's start).
// ## m5-t08-diagnostics (named exception): crate-visible for the squiggles.
pub(crate) fn wx(layout: &FrameLayout, x: f32) -> f32 {
    (layout.origin_x + f64::from(x)) as f32
}

/// The text area, clipped to itself: the wells, the band, the selection, the text, the IME
/// underline. Returns how many text paints GPUI reported as failed (the caller counts them;
/// nothing is discarded silently).
#[allow(
    clippy::too_many_arguments,
    reason = "one paint pass over the frame's parts"
)]
pub(crate) fn text_area(
    layout: &FrameLayout,
    snapshot: &Snapshot,
    band: &BandState,
    theme: &EditorTheme,
    focused: bool,
    // ## m3c-t31-multi (named exception): every caret's marked text.
    marked: &[Range<usize>],
    window: &mut Window,
    cx: &mut App,
) -> u64 {
    let area = layout.rows().bounds;
    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
        wells(layout, theme, window);
        preview::paint_band(band, layout.rows(), snapshot, window, cx);
        selections(layout, snapshot, theme, focused, window);
        let failed = text(layout, theme, window, cx);
        for m in marked {
            ime_underline(layout, snapshot, m.clone(), theme, window);
        }
        failed
    })
}

/// The inlay wells: each well range of a row, the row's full height, in `well`.
// ## m5-t12b (named exception): per visual row.
fn wells(layout: &FrameLayout, theme: &EditorTheme, window: &mut Window) {
    let lh = layout.rows().line_height;
    for row in &layout.lines {
        for w in &row.wells {
            for (x0, x1, top) in layout.spans(row, w, false) {
                window.paint_quad(fill(
                    Bounds::new(point(px(wx(layout, x0)), top), size(px(x1 - x0), lh)),
                    theme.well,
                ));
            }
        }
    }
}

fn selections(
    layout: &FrameLayout,
    snapshot: &Snapshot,
    theme: &EditorTheme,
    focused: bool,
    window: &mut Window,
) {
    let color = if focused {
        theme.selection
    } else {
        theme.selection_unfocused
    };
    let lh = layout.rows().line_height;
    for sel in snapshot.selection.ranges() {
        let r = sel.range();
        if r.is_empty() {
            continue;
        }
        // ## m5-t12b (named exception): per visual row (`FrameLayout::spans`; the selected
        // line break counts half an advance).
        for row in &layout.lines {
            for (x0, x1, top) in layout.spans(row, &r, true) {
                window.paint_quad(fill(
                    Bounds::new(point(px(wx(layout, x0)), top), size(px(x1 - x0), lh)),
                    color,
                ));
            }
        }
    }
}

/// The text pieces; returns how many paints GPUI reported as failed.
fn text(layout: &FrameLayout, theme: &EditorTheme, window: &mut Window, cx: &mut App) -> u64 {
    let area = layout.rows().bounds;
    let lh = layout.rows().line_height;
    let mut failed = 0;
    for row in &layout.lines {
        // ## m5-t12b (named exception): a wrapped line paints its text once per visual row,
        // clipped to the row's part of the line and moved onto the row.
        if row.subs.len() > 1 {
            for k in 0..row.subs.len() {
                let s = row.subs[k];
                let end_x = row.sub_end_x(k);
                let top = row.sub_top(k, lh);
                let clip = Bounds::from_corners(
                    point(px(wx(layout, s.shift)), top),
                    point(px(wx(layout, row.vx(k, end_x))), top + lh),
                );
                window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                    for piece in &row.pieces {
                        if piece.x + piece.width <= s.x0 || piece.x >= end_x {
                            continue;
                        }
                        let x = wx(layout, row.vx(k, piece.x));
                        failed += paint_piece(piece, x, top, lh, area, theme, window, cx);
                    }
                });
            }
            continue;
        }
        for piece in &row.pieces {
            let x = wx(layout, piece.x);
            failed += paint_piece(piece, x, row.top, lh, area, theme, window, cx);
        }
    }
    failed
}

// ## m5-t12b (named exception): one piece's paint, shared by the rows of a wrapped line.
/// Paints `piece` at window x `x` on the row at `top` (nothing when it is outside `area`);
/// returns 1 when GPUI reported the text paint failed.
#[allow(
    clippy::too_many_arguments,
    reason = "one piece's paint over the frame's parts"
)]
fn paint_piece(
    piece: &crate::element::Piece,
    x: f32,
    top: Pixels,
    lh: Pixels,
    area: Bounds<Pixels>,
    theme: &EditorTheme,
    window: &mut Window,
    cx: &mut App,
) -> u64 {
    if x + piece.width < f32::from(area.left()) || x > f32::from(area.right()) {
        return 0;
    }
    match &piece.kind {
        PieceKind::Text { shaped, .. } => {
            let painted = shaped.paint(point(px(x), top), lh, TextAlign::Left, None, window, cx);
            u64::from(painted.is_err())
        }
        PieceKind::Chip { label } => {
            let chip = Bounds::new(
                point(px(x + CHIP_MARGIN), top + (lh - px(CHIP_HEIGHT)) / 2.0),
                size(label.width() + px(CHIP_PAD * 2.0), px(CHIP_HEIGHT)),
            );
            window.paint_quad(
                fill(chip, theme.chip_background).corner_radii(Corners::all(px(CHIP_RADIUS))),
            );
            let painted = label.paint(
                point(px(x + CHIP_MARGIN + CHIP_PAD), top),
                lh,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            u64::from(painted.is_err())
        }
    }
}

/// The baseline of `row`, from its first shaped piece (GPUI centres a line in its row).
// ## m5-t08-diagnostics (named exception): crate-visible for the squiggles.
pub(crate) fn baseline(row: &RowLayout, lh: Pixels) -> Pixels {
    row.pieces
        .iter()
        .find_map(|p| match &p.kind {
            PieceKind::Text { shaped, .. } => {
                Some(row.top + (lh - shaped.ascent - shaped.descent) / 2.0 + shaped.ascent)
            }
            PieceKind::Chip { .. } => None,
        })
        .unwrap_or(row.top + lh * 0.75)
}

/// The composition's 1 px `text` underline 3 px under the baseline; the active clause (the
/// selection inside it) 2 px.
fn ime_underline(
    layout: &FrameLayout,
    snapshot: &Snapshot,
    marked: Range<usize>,
    theme: &EditorTheme,
    window: &mut Window,
) {
    let lh = layout.rows().line_height;
    // ## m3c-t31-multi: the clause is the selection inside this marked range (each caret's).
    let ranges = snapshot.selection.ranges();
    let i = ranges.partition_point(|r| r.range().end < marked.start);
    let clause = ranges
        .get(i)
        .map(|r| r.range())
        .filter(|r| !r.is_empty() && r.start >= marked.start && r.end <= marked.end);
    // ## m5-t12b (named exception): per visual row, under each row's baseline.
    for row in &layout.lines {
        let below = baseline(row, lh) - row.top + px(IME_UNDERLINE_GAP);
        for (x0, x1, top) in layout.spans(row, &marked, true) {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(wx(layout, x0)), top + below),
                    size(px(x1 - x0), px(1.0)),
                ),
                theme.ime_underline,
            ));
        }
        if let Some(c) = &clause {
            for (x0, x1, top) in layout.spans(row, c, true) {
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(wx(layout, x0)), top + below),
                        size(px(x1 - x0), px(2.0)),
                    ),
                    theme.ime_underline,
                ));
            }
        }
    }
}

/// The caret of `head`: 2 px wide, the row's height less 2 px, 1 px below the row's top,
/// centred on the boundary (window coordinates).
pub(crate) fn caret_rect(layout: &FrameLayout, head: usize) -> Option<Bounds<Pixels>> {
    // ## m5-t12b (named lines): on its visual row (a wrap point: the row it starts).
    let p = layout.point_for_offset(head)?;
    let x = f32::from(p.x) - CARET_WIDTH / 2.0;
    let lh = layout.rows().line_height;
    Some(Bounds::new(
        point(px(x), p.y + px(1.0)),
        size(px(CARET_WIDTH), lh - px(2.0)),
    ))
}

/// Every caret, clipped to the text area.
pub(crate) fn carets(
    layout: &FrameLayout,
    snapshot: &Snapshot,
    theme: &EditorTheme,
    window: &mut Window,
) {
    let area = layout.rows().bounds;
    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
        for sel in snapshot.selection.ranges() {
            if let Some(r) = caret_rect(layout, sel.head) {
                window.paint_quad(fill(r, theme.caret));
            }
        }
    });
}

/// The horizontal thumb when the widest painted row is wider than the view.
pub(crate) fn horizontal_thumb(
    rows: &VisibleRows,
    content_width: f64,
    scroll_x: f64,
    theme: &EditorTheme,
    window: &mut Window,
) {
    // ## m3c-t33-find (named exception): one geometry for the paint and the drag.
    let Some(thumb) = crate::scrollbar::h_thumb(rows.bounds, content_width, scroll_x) else {
        return;
    };
    window.paint_quad(fill(thumb.bounds, theme.thumb).corner_radii(Corners::all(px(3.0))));
}

/// The blink's half-period: the platform's (macOS: 530 ms, also the fallback).
pub(crate) const BLINK_HALF: Duration = Duration::from_millis(530);
/// After this long without input the caret goes solid and the blink stops.
pub(crate) const BLINK_IDLE: Duration = Duration::from_secs(10);

/// The caret blink's state: hidden half the time while idle, never while typing.
#[derive(Default)]
pub(crate) struct Blink {
    hidden: bool,
    last_input: Option<Instant>,
    /// Bumped by every input and stop: an older timer's tick does nothing.
    epoch: u64,
    /// The running half-period timer (dropping it cancels it).
    pub task: Option<Task<()>>,
}

impl std::fmt::Debug for Blink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Blink")
            .field("hidden", &self.hidden)
            .field("epoch", &self.epoch)
            .field("running", &self.task.is_some())
            .finish_non_exhaustive()
    }
}

impl Blink {
    /// The caret is drawn this frame.
    pub fn visible(&self) -> bool {
        !self.hidden
    }

    /// An input at `now`: the caret shows and the half-period starts again. Returns the epoch
    /// the new timer runs under.
    pub fn restart(&mut self, now: Instant) -> u64 {
        self.hidden = false;
        self.last_input = Some(now);
        self.epoch += 1;
        self.epoch
    }

    /// One half-period of `epoch` ended at `now`: `true` to keep blinking.
    pub fn tick(&mut self, epoch: u64, now: Instant) -> bool {
        if epoch != self.epoch {
            return false;
        }
        let idle = self
            .last_input
            .is_none_or(|t| now.saturating_duration_since(t) >= BLINK_IDLE);
        if idle {
            self.hidden = false;
            self.task = None;
            return false;
        }
        self.hidden = !self.hidden;
        true
    }

    /// The caret goes solid and nothing blinks (blur, reduced motion, blink off).
    pub fn stop(&mut self) {
        self.hidden = false;
        self.epoch += 1;
        self.task = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blink_toggles_until_ten_seconds_idle_and_typing_keeps_it_solid() {
        let t0 = Instant::now();
        let mut b = Blink::default();
        let e = b.restart(t0);
        assert!(b.visible());
        assert!(b.tick(e, t0 + BLINK_HALF));
        assert!(!b.visible());
        assert!(b.tick(e, t0 + BLINK_HALF * 2));
        assert!(b.visible());
        // An input restarts it: the old timer's tick does nothing.
        let t1 = t0 + BLINK_HALF * 3;
        let e2 = b.restart(t1);
        assert!(!b.tick(e, t1 + BLINK_HALF), "a stale timer stops");
        assert!(b.visible());
        // Ten seconds after the last input: solid, and the timer stops.
        assert!(!b.tick(e2, t1 + BLINK_IDLE));
        assert!(b.visible());
        b.stop();
        assert!(!b.tick(e2, t1 + BLINK_HALF), "stopped");
    }
}
