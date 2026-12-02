//! The editor element (UI-EDIT-07 paint, -08 scroll, -09 layout cache; Task 19): one custom
//! element for the text and the gutter area. It paints only the rows in view, shapes each through
//! the content-keyed cache (`layout_cache`), and keeps each frame's layout for
//! `EditorView::last_layout` (IME bounds, hit testing, the chooser's anchor).
//!
//! - `request_layout`: the text area's size (its accessibility node is the view's focusable
//!   column, declared by `a11y::declare` from `render`; Task 29);
//! - `prepaint` ([`prepaint_frame`]): `ime::on_frame`, the geometry (the gutter grows with the
//!   document's last line number: 58 px for three digits plus one advance per extra digit, NOTES
//!   open question 4), the scroll clamp and the caret reveal, the visible rows (decorations
//!   queried for the visible bytes only, `compose_line`, the shape cache), the hit targets
//!   (the text's I-beam, the scroll area, `marks::prepaint`), the frame's [`FrameLayout`];
//! - `paint` ([`paint_frame`]): the input handler, then the harman order (`paint.rs`): the
//!   panel ground, `gutter::paint`, the line backgrounds (`preview::paint_band`), the selection,
//!   the text runs, the IME underline, `marks::paint`, the carets, `scrollbar::paint`, the
//!   horizontal thumb; the pointer listeners (`mouse.rs`); the probe's `painted`.
//!
//! **Rows.** A row is one buffer line (no wrapping in M3a). Its text and tabs (expanded to
//! spaces at their tab stops) are shaped as one line; a control character is a chip of its own
//! (NOTES "Control chip": Fragment Mono 11 `text_2` on `seam_soft`, its name such as `NUL` or
//! `RLO`, taking its own width), so a row is a short list of pieces. A long line (more than
//! 10,000 columns or 64 KB) is shaped only through a window of 512 columns around the viewport
//! (`layout_cache::column_window`), placed at the window's column × the monospace advance; x
//! outside the window is that estimate.
//!
//! ## m5-t12b: **wrapped rows** (soft wrap, `wrap.rs`). A line is still shaped as one line; with
//! wrap on it is cut into visual rows at the wrap map's points ([`RowLayout`]'s `subs`): row `k`
//! shows the line's x range from its start to the next row's start, moved left to the row's
//! edge plus its hanging indent, one line height lower per row. Every position goes through
//! that: the carets, the selection, the IME's bounds, hit-testing, the squiggles, the find
//! outlines, the band, the fold inlay. A wrap point belongs to the row it starts. Without wrap
//! a line has one row and nothing changes.

use std::ops::Range;
use std::sync::Arc;

use hacivat_text::display::{
    Decoration, Fragment, HeightMap, RangeSet, ScrollAnchor, compose_line, control_name,
    is_visible_control,
};
// ## m5-t12b (named exception): soft wrap.
use hacivat_text::display::{LineWrap, WrapConfig, wrap_line};
// ## m3c-t32-fold (named exception): folded headers.
use hacivat_text::display::{PlaceholderId, compose_folded};
use hacivat_text::units::snap_to_grapheme;
use hacivat_text::{Bias, Snapshot, TextBuffer};
use hacivat_ui_core::gpui_surface::{
    App, Bounds, ContentMask, Context, Element, ElementId, ElementInputHandler, Entity,
    FocusHandle, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, LayoutId, Pixels,
    Point, ShapedLine, Style, TextRun, UnderlineStyle, Window, point, px, relative, size,
};
use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation;

use crate::decor::HighlightClass;
use crate::gutter::{self, GutterCtx};
use crate::layout_cache::{LONG_LINE_BYTES, LONG_LINE_COLUMNS, LayoutCache, column_window};
use crate::marks::{self, MarkHitboxes};
use crate::paint;
use crate::preview;
use crate::scroll::{REVEAL_MARGIN_COLS, ScrollState};
use crate::scrollbar::{self, ScrollbarCtx};
use crate::service::DecorationSource;
use crate::theme::{ClassInk, EditorTheme};
use crate::view::EditorView;

/// The painted rows of one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleRows {
    /// The text area (right of the gutter), in window coordinates.
    pub bounds: Bounds<Pixels>,
    pub line_height: Pixels,
    pub first_line: u32,
    pub last_line: u32,
    /// The top of `first_line`, in window coordinates.
    pub first_y: Pixels,
}

/// One buffer span of a text piece and where its display text sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seg {
    /// The buffer byte it starts at.
    pub buf: usize,
    /// The display byte it starts at (in the piece's shaped text).
    pub disp: usize,
    /// Its buffer bytes.
    pub len: usize,
    /// Its display bytes.
    pub disp_len: usize,
    /// A tab, shown as `disp_len` spaces.
    pub tab: bool,
}

/// What a piece of a row is.
#[derive(Debug, Clone)]
pub(crate) enum PieceKind {
    /// Text and tabs, shaped as one line.
    Text {
        shaped: ShapedLine,
        segs: SmallVec<[Seg; 2]>,
    },
    /// A control character's chip and its shaped label.
    Chip { label: ShapedLine },
}

/// One piece of a painted row.
#[derive(Debug, Clone)]
pub(crate) struct Piece {
    /// Its left edge, from the line's start, before horizontal scrolling.
    pub x: f32,
    pub width: f32,
    /// The buffer bytes it shows.
    pub bytes: Range<usize>,
    pub kind: PieceKind,
}

/// One painted row: a buffer line.
#[derive(Debug, Clone)]
pub(crate) struct RowLayout {
    pub line: u32,
    /// Its top, in window coordinates.
    pub top: Pixels,
    /// The line's bytes, without its break.
    pub line_bytes: Range<usize>,
    /// The bytes the pieces cover: the line, or a long line's window.
    pub shaped: Range<usize>,
    /// The line's width (estimated past a long line's window).
    pub width: f32,
    pub pieces: SmallVec<[Piece; 1]>,
    /// The bytes on an inlay well (an executable comment), sorted and disjoint: painted before
    /// the selection, under whatever ink the tokens inside take.
    pub wells: SmallVec<[Range<usize>; 1]>,
    // ## m3c-t32-fold (named exception)
    /// A folded header: the fold's last line and its inlay.
    pub fold: Option<FoldRow>,
    // ## m5-t12b (named item)
    /// Its visual rows (one without wrap), in order.
    pub subs: SmallVec<[SubRow; 1]>,
}

// ## m5-t12b (named item)
/// One visual row of a painted line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SubRow {
    /// The buffer byte it starts at (the first row: the line's start).
    pub start: usize,
    /// The line x of its start (before horizontal scrolling).
    pub x0: f32,
    /// Its hanging indent, in pixels (the first row: none).
    pub shift: f32,
}

// ## m5-t12b (named items)
impl RowLayout {
    /// Its visual rows (one without wrap).
    pub(crate) fn rows(&self) -> u32 {
        self.subs.len().max(1) as u32
    }

    /// The visual row holding `offset`: a wrap point belongs to the row it starts.
    pub(crate) fn sub_of(&self, offset: usize) -> usize {
        self.subs.partition_point(|s| s.start <= offset).max(1) - 1
    }

    /// The bytes of visual row `k`: to the next row's start, the last to the line's end.
    pub(crate) fn sub_bytes(&self, k: usize) -> Range<usize> {
        let start = self.subs.get(k).map_or(self.line_bytes.start, |s| s.start);
        let end = self
            .subs
            .get(k + 1)
            .map_or(self.line_bytes.end, |s| s.start);
        start..end
    }

    /// The line x where visual row `k` ends (the next row's start; the line's width).
    pub(crate) fn sub_end_x(&self, k: usize) -> f32 {
        self.subs.get(k + 1).map_or(self.width, |s| s.x0)
    }

    /// Line x `x` drawn on visual row `k`, as a content x (from the text's left edge).
    pub(crate) fn vx(&self, k: usize, x: f32) -> f32 {
        match self.subs.get(k) {
            Some(s) => x - s.x0 + s.shift,
            None => x,
        }
    }

    /// The top of visual row `k`.
    pub(crate) fn sub_top(&self, k: usize, lh: Pixels) -> Pixels {
        self.top + lh * k as f32
    }

    /// The bottom of its last visual row.
    pub(crate) fn bottom(&self, lh: Pixels) -> Pixels {
        self.top + lh * self.rows() as f32
    }

    /// The width of its widest visual row (its width without wrap).
    pub(crate) fn visual_width(&self) -> f32 {
        if self.subs.len() <= 1 {
            return self.width;
        }
        (0..self.subs.len())
            .map(|k| self.vx(k, self.sub_end_x(k)))
            .fold(0.0, f32::max)
    }
}

// ## m3c-t32-fold (named exception)
/// A folded header row's fold (`fold_gutter`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FoldRow {
    /// The last line the fold hides.
    pub last_line: u32,
    /// Where the header's text ends (the inlay sits 8 px on), from the line's start.
    pub inlay_x: f32,
    /// The inlay's width with its gap (`fold_gutter::prepaint` sets it), for the statuses.
    pub inlay_w: f32,
}

/// The last painted frame: what IME bounds, hit testing and the chooser's anchor read.
#[derive(Debug, Clone)]
pub struct FrameLayout {
    rows: VisibleRows,
    pub(crate) lines: Vec<RowLayout>,
    /// The frame's text (an O(1) clone).
    pub(crate) buffer: TextBuffer,
    pub(crate) version: u64,
    /// The window x of a line's start (the text area's left + 8 px − `scroll_x`), in `f64`.
    pub(crate) origin_x: f64,
    /// The monospace advance.
    pub(crate) advance: f32,
    // ## m3c-t32-fold (named exception): the frame's height map (folds hide lines).
    pub(crate) map: HeightMap,
    // ## m3c-narrow
    /// The whole element (the gutter and the text area), in window coordinates: the narrow
    /// forms of the placeholder and the banner read its width.
    pub(crate) bounds: Bounds<Pixels>,
    // ## m5-t12b (named item): the soft wrap the frame laid out with (`None`: off).
    pub(crate) wrap: Option<WrapConfig>,
    // ## m5-t12b fix round 1 (I3; named item): while wrap is on, the content x no caret or
    // selection is drawn past (whitespace hanging at a wrap point runs past the edge).
    pub(crate) wrap_right: f32,
}

impl FrameLayout {
    /// The rows the frame painted.
    pub fn rows(&self) -> &VisibleRows {
        &self.rows
    }

    /// The text version the frame painted.
    pub fn version(&self) -> u64 {
        self.version
    }

    // ## m3c-t32-fold (named exception)
    /// The buffer lines the frame painted, in order (a folded header's hidden lines are not
    /// among them).
    pub fn painted_lines(&self) -> Vec<u32> {
        self.lines.iter().map(|r| r.line).collect()
    }

    /// The painted row of `line` (`None` for a hidden line: rows skip folds).
    pub(crate) fn row(&self, line: u32) -> Option<&RowLayout> {
        let i = self.lines.binary_search_by_key(&line, |r| r.line).ok()?;
        self.lines.get(i)
    }

    // ## m3c-t32-fold (named exception, fix round 1 M7)
    /// The painted rows of lines `first..=last` (none of the hidden lines between them).
    pub(crate) fn rows_in(&self, first: u32, last: u32) -> &[RowLayout] {
        let a = self.lines.partition_point(|r| r.line < first);
        let b = self.lines.partition_point(|r| r.line <= last).max(a);
        &self.lines[a..b]
    }

    // ## m3c-t32-fold (named exception)
    pub(crate) fn row_mut(&mut self, line: u32) -> Option<&mut RowLayout> {
        let i = self.lines.binary_search_by_key(&line, |r| r.line).ok()?;
        self.lines.get_mut(i)
    }

    /// The x of byte `offset` on a painted line, in window coordinates; `None` off the painted
    /// lines (or past this frame's text).
    pub fn x_for_offset(&self, offset: usize) -> Option<Pixels> {
        if offset > self.buffer.len_bytes() {
            return None;
        }
        let line = u32::try_from(self.buffer.byte_to_line(offset)).ok()?;
        let row = self.row(line)?;
        // ## m5-t12b (named line): on its visual row.
        let x = self.cx(row, row.vx(row.sub_of(offset), self.row_x(row, offset)));
        Some(px((self.origin_x + f64::from(x)) as f32))
    }

    // ## m5-t12b fix round 1 (I3; named item)
    /// Content x `x` on `row` kept inside the text area while wrap is on (a row's hanging
    /// whitespace runs past the edge; a caret or a selection in it stays at the edge). A long
    /// line's window, which scrolls sideways, is never clamped.
    pub(crate) fn cx(&self, row: &RowLayout, x: f32) -> f32 {
        if self.wrap.is_some() && row.shaped == row.line_bytes {
            x.min(self.wrap_right)
        } else {
            x
        }
    }

    // ## m5-t12b (named items)
    /// The soft wrap this frame laid out with (`None`: off).
    pub fn wrap_config(&self) -> Option<WrapConfig> {
        self.wrap
    }

    /// Where each visual row of painted line `line` starts (one row without wrap).
    pub fn row_starts(&self, line: u32) -> Option<Vec<usize>> {
        let row = self.row(line)?;
        Some(row.subs.iter().map(|s| s.start).collect())
    }

    /// The frame's height map (rows per line, folds and wrap included).
    pub fn height_map(&self) -> &HeightMap {
        &self.map
    }

    /// The window point of byte `offset`'s boundary: its x and the top of its visual row;
    /// `None` off the painted lines.
    pub fn point_for_offset(&self, offset: usize) -> Option<Point<Pixels>> {
        if offset > self.buffer.len_bytes() {
            return None;
        }
        let line = u32::try_from(self.buffer.byte_to_line(offset)).ok()?;
        let row = self.row(line)?;
        let k = row.sub_of(offset);
        let x = self.cx(row, row.vx(k, self.row_x(row, offset)));
        Some(point(
            px((self.origin_x + f64::from(x)) as f32),
            row.sub_top(k, self.rows.line_height),
        ))
    }

    /// The content x spans of `r` on `row`, one per visual row it covers, with that row's
    /// top: a range running past a row's end reaches the row's end, past the line's end half
    /// an advance more when `eol` (the selected line break).
    pub(crate) fn spans(
        &self,
        row: &RowLayout,
        r: &Range<usize>,
        eol: bool,
    ) -> SmallVec<[(f32, f32, Pixels); 2]> {
        let mut out = SmallVec::new();
        let lb = &row.line_bytes;
        if r.start > lb.end || r.end < lb.start {
            return out;
        }
        let lh = self.rows.line_height;
        let n = row.subs.len().max(1);
        for k in 0..n {
            let sb = row.sub_bytes(k);
            let last = k + 1 == n;
            if (!last && r.start >= sb.end) || (k > 0 && r.end <= sb.start) {
                continue;
            }
            let start_x = row.subs.get(k).map_or(0.0, |s| s.x0);
            let x0 = if r.start >= sb.start {
                self.row_x(row, r.start)
            } else {
                start_x
            };
            let x1 = if !last {
                if r.end < sb.end {
                    self.row_x(row, r.end)
                } else {
                    row.sub_end_x(k)
                }
            } else if r.end <= lb.end {
                self.row_x(row, r.end)
            } else if eol {
                row.width + self.advance / 2.0
            } else {
                row.width
            };
            let (a, b) = (self.cx(row, row.vx(k, x0)), self.cx(row, row.vx(k, x1)));
            if b > a {
                out.push((a, b, row.sub_top(k, lh)));
            }
        }
        out
    }

    /// The window rectangles of `r` on the painted rows, one per visual row it covers (the
    /// line breaks inside it not drawn).
    pub(crate) fn rects_for_range(&self, r: &Range<usize>) -> SmallVec<[Bounds<Pixels>; 2]> {
        let mut out = SmallVec::new();
        let len = self.buffer.len_bytes();
        let (Ok(first), Ok(last)) = (
            u32::try_from(self.buffer.byte_to_line(r.start.min(len))),
            u32::try_from(self.buffer.byte_to_line(r.end.min(len))),
        ) else {
            return out;
        };
        let lh = self.rows.line_height;
        for row in self.rows_in(first, last) {
            for (a, b, top) in self.spans(row, r, false) {
                out.push(Bounds::new(
                    point(px((self.origin_x + f64::from(a)) as f32), top),
                    size(px(b - a), lh),
                ));
            }
        }
        out
    }

    /// The offset nearest to content x `x` on visual row `k` of painted line `line` (`None`
    /// when the line was not painted).
    pub(crate) fn offset_on_row(&self, line: u32, k: usize, x: f32) -> Option<usize> {
        let row = self.row(line)?;
        let k = k.min(row.subs.len().saturating_sub(1));
        let wx = px((self.origin_x + f64::from(x)) as f32);
        Some(self.offset_in_sub(row, k, wx))
    }

    /// The bounds of `r` on the row of its start (to that row's end when `r` runs past it), in
    /// window coordinates; `None` when that row is not painted.
    pub fn bounds_for_range(&self, r: Range<usize>) -> Option<Bounds<Pixels>> {
        let start = r.start.min(self.buffer.len_bytes());
        let line = u32::try_from(self.buffer.byte_to_line(start)).ok()?;
        let row = self.row(line)?;
        // ## m5-t12b (named lines): on the visual row of its start, to that row's end.
        let k = row.sub_of(start);
        let sub = row.sub_bytes(k);
        let x0 = self.cx(row, row.vx(k, self.row_x(row, start)));
        // ## m3a-t27-ime-clipboard (named exception, review M6): `start` may sit between the
        // CR and the LF of a CRLF, past the line's content; no `clamp` panic then.
        let end = r.end.max(start).min(sub.end.max(start));
        let x1 = self.cx(row, row.vx(k, self.row_x(row, end))).max(x0);
        Some(Bounds::new(
            point(
                px((self.origin_x + f64::from(x0)) as f32),
                row.sub_top(k, self.rows.line_height),
            ),
            size(px(x1 - x0), self.rows.line_height),
        ))
    }

    /// The byte offset at `p`, snapped to a grapheme boundary; `None` off the painted lines.
    pub fn offset_for_point(&self, p: Point<Pixels>) -> Option<usize> {
        let b = self.rows.bounds;
        if p.x < b.left() || p.x > b.right() {
            return None;
        }
        // ## m5-t12b (named lines): the visual row under `p`.
        let lh = self.rows.line_height;
        let row = self
            .lines
            .iter()
            .find(|r| p.y >= r.top && p.y < r.bottom(lh))?;
        Some(self.offset_in_sub(row, self.sub_at_y(row, p.y), p.x))
    }

    // ## m5-t12b (named item)
    /// The visual row of `row` at window y `y` (clamped to its rows).
    fn sub_at_y(&self, row: &RowLayout, y: Pixels) -> usize {
        let lh = f32::from(self.rows.line_height);
        if lh <= 0.0 {
            return 0;
        }
        let k = (f32::from(y - row.top) / lh).floor().max(0.0) as usize;
        k.min(row.subs.len().saturating_sub(1))
    }

    /// The byte offset nearest to `p`: above the painted rows the first, below them the last
    /// (the document's end when that is the last line), left or right of the text the line's
    /// edge. `None` when nothing was painted.
    pub(crate) fn clamped_offset_for_point(&self, p: Point<Pixels>) -> Option<usize> {
        let first = self.lines.first()?;
        let last = self.lines.last()?;
        // ## m5-t12b (named lines): rows of wrapped lines are several lines tall.
        let lh = self.rows.line_height;
        if p.y < first.top {
            return Some(self.offset_in_sub(first, 0, p.x));
        }
        if p.y >= last.bottom(lh) {
            // ## m3c-t32-fold (named exception): below a folded last row, its header (the
            // document's end is hidden).
            if last.fold.is_none() && last.line as usize + 1 >= self.buffer.len_lines() {
                return Some(self.buffer.len_bytes());
            }
            return Some(self.offset_in_sub(last, last.subs.len().saturating_sub(1), p.x));
        }
        let row = self
            .lines
            .iter()
            .find(|r| p.y < r.bottom(lh))
            .unwrap_or(last);
        Some(self.offset_in_sub(row, self.sub_at_y(row, p.y), p.x))
    }

    /// The offset nearest to window x `x` on visual row `k` of `row`, on a grapheme boundary.
    // ## m5-t12b (named exception): on a visual row. A row that is not the line's last keeps
    // its end on itself: the last boundary before the next row's start.
    fn offset_in_sub(&self, row: &RowLayout, k: usize, x: Pixels) -> usize {
        let rel = (f64::from(f32::from(x)) - self.origin_x) as f32;
        let (x0, shift) = row.subs.get(k).map_or((0.0, 0.0), |s| (s.x0, s.shift));
        let lx = rel - shift + x0;
        let sub = row.sub_bytes(k);
        let lo = sub.start;
        let hi = if k + 1 < row.subs.len() {
            snap_to_grapheme(&self.buffer, sub.end.saturating_sub(1), Bias::Before).max(lo)
        } else {
            row.line_bytes.end
        };
        let raw = self.row_offset_at(row, lx).clamp(lo, hi.max(lo));
        // The nearer of the two cluster boundaries around it.
        let before = snap_to_grapheme(&self.buffer, raw, Bias::Before);
        let after = snap_to_grapheme(&self.buffer, raw, Bias::After).min(hi);
        if before == after || before < lo {
            return after.max(lo);
        }
        let (xb, xa) = (self.row_x(row, before), self.row_x(row, after));
        if (lx - xb).abs() <= (xa - lx).abs() {
            before
        } else {
            after
        }
    }

    /// The byte at column `col` (UTF-16 units from the line's start), clamped to the line.
    fn offset_at_col(&self, row: &RowLayout, col: f32) -> usize {
        let start16 = self.buffer.byte_to_utf16(row.line_bytes.start);
        let end16 = self.buffer.byte_to_utf16(row.line_bytes.end);
        let at = (start16 + col.max(0.0).round() as usize).min(end16);
        self.buffer.utf16_to_byte(at)
    }

    /// The x of `offset` from `row`'s line start (before horizontal scrolling).
    pub(crate) fn row_x(&self, row: &RowLayout, offset: usize) -> f32 {
        // ## m5-t12b (named exception): shared with the row's build (`line_x`).
        line_x(&self.buffer, self.advance, row, offset)
    }
}

// ## m5-t12b (named exception): `FrameLayout::row_x`'s body, which the row's build reads too.
/// The x of `offset` from `row`'s line start (before horizontal scrolling).
fn line_x(buffer: &TextBuffer, advance: f32, row: &RowLayout, offset: usize) -> f32 {
    {
        let offset = offset.clamp(row.line_bytes.start, row.line_bytes.end);
        let outside = (offset < row.shaped.start) || (offset > row.shaped.end);
        if outside || row.pieces.is_empty() {
            if row.shaped.start == row.line_bytes.start && row.shaped.end == row.line_bytes.end {
                return 0.0; // an empty line
            }
            let col = buffer.byte_to_utf16(offset) - buffer.byte_to_utf16(row.line_bytes.start);
            return col as f32 * advance;
        }
        let piece = row
            .pieces
            .iter()
            .find(|p| offset < p.bytes.end)
            .or(row.pieces.last());
        let Some(piece) = piece else {
            return 0.0;
        };
        if offset <= piece.bytes.start {
            return piece.x;
        }
        match &piece.kind {
            PieceKind::Chip { .. } => piece.x + piece.width,
            PieceKind::Text { shaped, segs } => {
                let seg = segs.iter().find(|s| offset < s.buf + s.len).or(segs.last());
                let disp = match seg {
                    Some(s) if s.tab => {
                        if offset <= s.buf {
                            s.disp
                        } else {
                            s.disp + s.disp_len
                        }
                    }
                    Some(s) => s.disp + (offset.min(s.buf + s.len) - s.buf),
                    None => 0,
                };
                piece.x + f32::from(shaped.x_for_index(disp))
            }
        }
    }
}

impl FrameLayout {
    /// The offset at `x` from `row`'s line start (not yet snapped to a cluster).
    fn row_offset_at(&self, row: &RowLayout, x: f32) -> usize {
        let (Some(first), Some(last)) = (row.pieces.first(), row.pieces.last()) else {
            if row.shaped.is_empty() && row.line_bytes.is_empty() {
                return row.line_bytes.start;
            }
            return self.offset_at_col(row, x / self.advance);
        };
        if x < first.x {
            if row.shaped.start > row.line_bytes.start {
                return self.offset_at_col(row, x / self.advance);
            }
            return first.bytes.start;
        }
        if x >= last.x + last.width {
            if row.shaped.end < row.line_bytes.end {
                return self.offset_at_col(row, x / self.advance);
            }
            return last.bytes.end;
        }
        let piece = row
            .pieces
            .iter()
            .find(|p| x < p.x + p.width)
            .unwrap_or(last);
        match &piece.kind {
            PieceKind::Chip { .. } => {
                if x < piece.x + piece.width / 2.0 {
                    piece.bytes.start
                } else {
                    piece.bytes.end
                }
            }
            PieceKind::Text { shaped, segs } => {
                let idx = shaped.closest_index_for_x(px(x - piece.x));
                // ## m3a-t27-ime-clipboard (named exception: T19 last-glyph midpoint, review
                // M7). GPUI answers the piece's end for any x past its last glyph's start; the
                // nearer edge of the last grapheme is the right answer.
                if idx >= shaped.len() && piece.bytes.end > piece.bytes.start {
                    let end = piece.bytes.end;
                    let last = snap_to_grapheme(&self.buffer, end - 1, Bias::Before)
                        .max(piece.bytes.start);
                    let (xl, xe) = (self.row_x(row, last), self.row_x(row, end));
                    return if (x - xl).abs() <= (xe - x).abs() {
                        last
                    } else {
                        end
                    };
                }
                let seg = segs
                    .iter()
                    .find(|s| idx < s.disp + s.disp_len)
                    .or(segs.last());
                match seg {
                    Some(s) if s.tab => {
                        if (idx.saturating_sub(s.disp)) * 2 < s.disp_len {
                            s.buf
                        } else {
                            s.buf + s.len
                        }
                    }
                    Some(s) => s.buf + idx.saturating_sub(s.disp).min(s.len),
                    None => piece.bytes.start,
                }
            }
        }
    }
}

// ## m3c-t32-fold (named exception, fix round 1 M7)
/// The most hidden bytes between two painted rows that one decoration request spans.
const DECORATION_GAP: usize = 64 << 10;

/// The gutter's base width (three digits) and the scrollbar track's width.
// ## m5-t08-diagnostics (named exception; D-M5-T2-4): 58 → 72 px, the always-reserved 14 px
// diagnostics column between the mark column and the numbers (the code never shifts when the
// first diagnostic appears).
const GUTTER_BASE: f32 = 72.0;
const TRACK_WIDTH: f32 = 8.0;
/// The text starts this far right of the gutter.
pub(crate) const TEXT_INSET: f32 = 8.0;

/// One frame's geometry and prepaint results, from [`prepaint_frame`] to [`paint_frame`].
#[derive(Debug)]
pub struct FramePrepaint {
    pub snapshot: Snapshot,
    pub rows: VisibleRows,
    pub gutter: Bounds<Pixels>,
    pub track: Bounds<Pixels>,
    pub total_lines: u32,
    pub visible_lines: u32,
    pub caret_line: u32,
    pub digits: u8,
    pub current_statement: Option<std::ops::Range<u32>>,
    /// `marks::prepaint`'s hit targets.
    pub mark_hits: MarkHitboxes,
    // ## m3a-t28-gutter (named exception): the frame's rows, text ends and the band's bars and
    // hints for the gutter and the marks (`gutter::prepaint`).
    pub overlay: gutter::Overlay,
    // ## m3c-t32-fold (named exception): the fold column and the inlays.
    pub(crate) folds: crate::fold_gutter::FoldFrame,
    // ## m3c-t34-editor (named exception): the gutter ▶ buttons.
    pub(crate) buttons: gutter::ButtonFrame,
    // ## m4b-t17-secrets-ui (named item): the host's line-mark glyphs.
    pub(crate) line_marks: crate::line_marks::LineMarkFrame,
    // ## m5-t08-diagnostics (named item): the diagnostics column's glyphs.
    pub(crate) diag_glyphs: crate::diagnostics::GlyphFrame,
    /// The whole element (wheel scrolling).
    pub(crate) hitbox: Hitbox,
    /// The text area (the I-beam, clicks and drags).
    pub(crate) text_hitbox: Hitbox,
    /// The element has the focus in the active window.
    pub(crate) focused: bool,
    pub(crate) scroll: ScrollAnchor,
    /// The widest painted row, for the horizontal thumb.
    pub(crate) content_width: f64,
    pub(crate) scroll_x: f64,
    // ## m3c-t33-find (named exception): the horizontal thumb's hit target.
    pub(crate) thumb_hit: Option<Hitbox>,
}

impl FramePrepaint {
    /// The gutter's paint context over this frame.
    fn gutter(&self) -> GutterCtx<'_> {
        GutterCtx {
            bounds: self.gutter,
            line_height: self.rows.line_height,
            first_line: self.rows.first_line,
            last_line: self.rows.last_line,
            digits: self.digits,
            current_line: self.caret_line,
            scroll: self.scroll,
            snapshot: &self.snapshot,
            current_statement: self.current_statement.clone(),
            // ## m3a-t28-gutter (named exception)
            overlay: &self.overlay,
        }
    }
}

/// What building one frame's rows needs.
struct RowBuild<'a> {
    window: &'a Window,
    cache: &'a mut LayoutCache,
    theme: &'a EditorTheme,
    buffer: &'a TextBuffer,
    advance: f32,
    tab_size: u8,
    /// Classes per byte of the line being built (scratch).
    classes: Vec<u8>,
    /// The line's well ranges (scratch), kept apart from the classes.
    wells: SmallVec<[Range<usize>; 1]>,
}

/// One line to lay out: its bytes and, for a long line, its window.
#[derive(Debug, Clone)]
struct RowPlan {
    line: u32,
    top: Pixels,
    bytes: Range<usize>,
    /// A long line's window: its columns and its bytes.
    window: Option<(Range<usize>, Range<usize>)>,
    // ## m3c-t32-fold (named exception)
    /// A folded header: the fold's last line.
    fold: Option<u32>,
    // ## m5-t12b (named item)
    /// A wrapped line's rows (`None`: one row).
    wrap: Option<LineWrap>,
}

impl RowPlan {
    fn shaped(&self) -> Range<usize> {
        self.window
            .as_ref()
            .map_or(self.bytes.clone(), |(_, b)| b.clone())
    }
}

/// The plan of `line` at `scroll_x`.
fn plan_row(
    buf: &TextBuffer,
    line: u32,
    top: Pixels,
    scroll_x: f64,
    advance: f32,
    visible_cols: usize,
) -> RowPlan {
    let bytes = buf.line_range(line as usize, false);
    let start16 = buf.byte_to_utf16(bytes.start);
    let cols = buf.byte_to_utf16(bytes.end) - start16;
    let long = bytes.len() > LONG_LINE_BYTES || cols > LONG_LINE_COLUMNS;
    let window = long.then(|| {
        let scroll_col = (scroll_x / f64::from(advance)).max(0.0) as usize;
        let w = column_window(scroll_col, visible_cols, cols);
        let b0 = snap_to_grapheme(buf, buf.utf16_to_byte(start16 + w.start), Bias::Before)
            .max(bytes.start);
        let b1 = snap_to_grapheme(buf, buf.utf16_to_byte(start16 + w.end), Bias::After)
            .clamp(b0, bytes.end);
        (w, b0..b1)
    });
    RowPlan {
        line,
        top,
        bytes,
        window,
        fold: None,
        // ## m5-t12b
        wrap: None,
    }
}

/// A text piece being built.
#[derive(Default)]
struct TextPiece {
    text: String,
    runs: Vec<TextRun>,
    /// The class of the last run.
    last: Option<u8>,
    segs: SmallVec<[Seg; 2]>,
    start: Option<usize>,
    end: usize,
}

impl TextPiece {
    fn push_run(&mut self, theme: &EditorTheme, class: u8, len: usize) {
        if len == 0 {
            return;
        }
        if self.last == Some(class)
            && let Some(r) = self.runs.last_mut()
        {
            r.len += len;
            return;
        }
        let ink: &ClassInk =
            theme.ink(HighlightClass::ALL[usize::from(class & !UNDERLINED).min(15)]);
        // ## m5-t24-fr1: the error-token underline over the class's own ink.
        let underline = if class & UNDERLINED != 0 {
            theme.ink(HighlightClass::ErrorToken).underline
        } else {
            ink.underline
        };
        self.runs.push(TextRun {
            len,
            font: theme.font_for(ink).clone(),
            color: ink.color,
            // The well is painted by the element (`paint::wells`), never as a run background.
            background_color: None,
            underline: underline.map(|c| UnderlineStyle {
                thickness: px(1.0),
                color: Some(c),
                wavy: false,
            }),
            strikethrough: None,
        });
        self.last = Some(class);
    }
}

// ## m5-t24-fr1 (named exception)
/// The bit of a byte's class that says an [`crate::decor::ERROR_UNDERLINE`] mark covers it: the
/// byte keeps its class's ink and takes the error token's underline.
pub(crate) const UNDERLINED: u8 = 0x80;

/// The class of every byte of `range` from the decorations (sets in priority order: a later
/// one wins), into `classes`, and the range's wells into `wells` (sorted, merged). A well class
/// (the executable comment) is kept apart from the token classes: it opens a well over its
/// bytes and inks only the bytes no token claims, so code inside keeps its colours on the well
/// (NOTES surface 1), whatever order or priority the marks come in.
pub(crate) fn resolve_classes(
    classes: &mut Vec<u8>,
    wells: &mut SmallVec<[Range<usize>; 1]>,
    theme: &EditorTheme,
    range: &Range<usize>,
    sets: &[(i16, Arc<RangeSet<Decoration>>)],
) {
    classes.clear();
    classes.resize(range.len(), HighlightClass::Plain as u8);
    wells.clear();
    let mut well_ink: SmallVec<[(Range<usize>, u8); 1]> = SmallVec::new();
    // ## m5-t24-fr1
    let mut underlined: SmallVec<[Range<usize>; 2]> = SmallVec::new();
    for (_, set) in sets {
        for (r, d) in set.query(range.clone()) {
            let Decoration::Mark { style } = d else {
                continue;
            };
            let s = r.start.clamp(range.start, range.end) - range.start;
            let e = r.end.clamp(range.start, range.end) - range.start;
            if e <= s {
                continue;
            }
            // ## m5-t24-fr1: an underline over whatever class the bytes have.
            if *style == crate::decor::ERROR_UNDERLINE {
                underlined.push(s..e);
                continue;
            }
            let Some(class) = HighlightClass::from_style(*style) else {
                continue;
            };
            if theme.ink(class).well {
                wells.push(range.start + s..range.start + e);
                well_ink.push((s..e, class as u8));
            } else {
                classes[s..e].fill(class as u8);
            }
        }
    }
    let plain = HighlightClass::Plain as u8;
    for (r, class) in well_ink {
        for c in &mut classes[r] {
            if *c == plain {
                *c = class;
            }
        }
    }
    // ## m5-t24-fr1
    for r in underlined {
        for c in &mut classes[r] {
            *c |= UNDERLINED;
        }
    }
    wells.sort_by_key(|r| r.start);
    let mut merged: SmallVec<[Range<usize>; 1]> = SmallVec::new();
    for r in wells.drain(..) {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    *wells = merged;
}

impl RowBuild<'_> {
    /// The classes and wells of `range` ([`resolve_classes`]) into the scratch buffers.
    fn fill_classes(&mut self, range: &Range<usize>, sets: &[(i16, Arc<RangeSet<Decoration>>)]) {
        resolve_classes(&mut self.classes, &mut self.wells, self.theme, range, sets);
    }

    fn class_at(&self, range_start: usize, byte: usize) -> u8 {
        self.classes
            .get(byte - range_start)
            .copied()
            .unwrap_or(HighlightClass::Plain as u8)
    }

    /// Appends buffer text `bytes` to `piece`, with runs by class.
    fn append_text(&self, piece: &mut TextPiece, range_start: usize, bytes: Range<usize>) {
        if bytes.is_empty() {
            return;
        }
        let text = self.buffer.slice(bytes.clone());
        let disp = piece.text.len();
        let mut run_start = 0;
        let mut run_class = None;
        for (i, _) in text.char_indices() {
            let class = self.class_at(range_start, bytes.start + i);
            if run_class != Some(class) {
                if let Some(c) = run_class {
                    piece.push_run(self.theme, c, i - run_start);
                }
                run_start = i;
                run_class = Some(class);
            }
        }
        if let Some(c) = run_class {
            piece.push_run(self.theme, c, text.len() - run_start);
        }
        piece.text.push_str(&text);
        piece.segs.push(Seg {
            buf: bytes.start,
            disp,
            len: bytes.len(),
            disp_len: text.len(),
            tab: false,
        });
        piece.start.get_or_insert(bytes.start);
        piece.end = bytes.end;
    }

    /// Appends a tab at `byte`, `width` cells wide.
    fn append_tab(&self, piece: &mut TextPiece, range_start: usize, byte: usize, width: u8) {
        let disp = piece.text.len();
        let n = usize::from(width.max(1));
        piece.text.extend(std::iter::repeat_n(' ', n));
        piece.push_run(self.theme, self.class_at(range_start, byte), n);
        piece.segs.push(Seg {
            buf: byte,
            disp,
            len: 1,
            disp_len: n,
            tab: true,
        });
        piece.start.get_or_insert(byte);
        piece.end = byte + 1;
    }

    /// Shapes `piece` (if it has text) into `pieces` at `x`; returns the new `x`.
    fn flush(
        &mut self,
        piece: TextPiece,
        pieces: &mut SmallVec<[Piece; 1]>,
        x: f32,
        window_key: (u32, u32),
    ) -> f32 {
        let Some(start) = piece.start else {
            return x;
        };
        let shaped = self.cache.shape(
            self.window,
            &piece.text,
            &piece.runs,
            self.theme.font_size,
            window_key,
        );
        let width = f32::from(shaped.width());
        pieces.push(Piece {
            x,
            width,
            bytes: start..piece.end,
            kind: PieceKind::Text {
                shaped,
                segs: piece.segs,
            },
        });
        x + width
    }

    /// Pushes the chip of control `c` at `byte` into `pieces` at `x`; returns the new `x`.
    fn chip(&mut self, pieces: &mut SmallVec<[Piece; 1]>, x: f32, byte: usize, c: char) -> f32 {
        let name = control_name(c);
        let run = TextRun {
            len: name.len(),
            font: self.theme.font.clone(),
            color: self.theme.chip_text,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let label = self.cache.shape(
            self.window,
            &name,
            &[run],
            self.theme.chip_font_size,
            (0, 0),
        );
        let width = f32::from(label.width()) + paint::CHIP_PAD * 2.0 + paint::CHIP_MARGIN * 2.0;
        pieces.push(Piece {
            x,
            width,
            bytes: byte..byte + c.len_utf8(),
            kind: PieceKind::Chip { label },
        });
        x + width
    }

    /// The control character at `byte`.
    fn char_at(&self, byte: usize, end: usize) -> Option<char> {
        self.buffer
            .chunks_in(byte..end)
            .next()
            .and_then(|s| s.chars().next())
    }

    /// Lays out `plan`'s row.
    fn build(&mut self, plan: &RowPlan, sets: &[(i16, Arc<RangeSet<Decoration>>)]) -> RowLayout {
        let shaped_range = plan.shaped();
        self.fill_classes(&shaped_range, sets);
        let mut pieces: SmallVec<[Piece; 1]> = SmallVec::new();
        // ## m3c-t32-fold (named exception): where a folded header's placeholder sits.
        let mut inlay_x = None;
        let width = match &plan.window {
            None => {
                let refs: SmallVec<[&RangeSet<Decoration>; 2]> =
                    sets.iter().map(|(_, s)| s.as_ref()).collect();
                let vl = match plan.fold {
                    Some(last) => compose_folded(
                        self.buffer,
                        plan.line,
                        last,
                        self.tab_size,
                        &refs,
                        PlaceholderId(0),
                    ),
                    None => compose_line(self.buffer, plan.line, self.tab_size, &refs),
                };
                let mut x = 0.0;
                let mut piece = TextPiece::default();
                // The byte the next fragment starts at (a tab carries no byte of its own).
                let mut cursor = plan.bytes.start;
                // ## m5-t12b fix round 1 (I2): a wrapped line's pieces end at its row starts,
                // so each visual row paints only its own glyphs (`paint::text`).
                let breaks: &[usize] = plan.wrap.as_ref().map_or(&[], |w| &w.starts()[1..]);
                let mut next_break = 0usize;
                for f in &vl.fragments {
                    match f {
                        Fragment::Text { bytes } => {
                            let mut from = bytes.start;
                            while let Some(&b) = breaks.get(next_break) {
                                if b >= bytes.end {
                                    break;
                                }
                                next_break += 1;
                                if b < from {
                                    continue;
                                }
                                self.append_text(&mut piece, shaped_range.start, from..b);
                                x = self.flush(std::mem::take(&mut piece), &mut pieces, x, (0, 0));
                                from = b;
                            }
                            self.append_text(&mut piece, shaped_range.start, from..bytes.end);
                            cursor = bytes.end;
                        }
                        Fragment::Tab { width } => {
                            while let Some(&b) = breaks.get(next_break) {
                                if b > cursor {
                                    break;
                                }
                                next_break += 1;
                                if b == cursor {
                                    x = self.flush(
                                        std::mem::take(&mut piece),
                                        &mut pieces,
                                        x,
                                        (0, 0),
                                    );
                                }
                            }
                            self.append_tab(&mut piece, shaped_range.start, cursor, *width);
                            cursor += 1;
                        }
                        Fragment::Control { byte, .. } => {
                            while breaks.get(next_break).is_some_and(|&b| b <= *byte) {
                                next_break += 1;
                            }
                            x = self.flush(std::mem::take(&mut piece), &mut pieces, x, (0, 0));
                            if let Some(c) = self.char_at(*byte, plan.bytes.end) {
                                x = self.chip(&mut pieces, x, *byte, c);
                                cursor = *byte + c.len_utf8();
                            }
                        }
                        // ## m3c-t32-fold (named exception): a folded header's placeholder ends
                        // the row; `fold_gutter` draws its inlay there.
                        Fragment::Placeholder { .. } => {
                            x = self.flush(std::mem::take(&mut piece), &mut pieces, x, (0, 0));
                            inlay_x = Some(x);
                        }
                    }
                }
                self.flush(piece, &mut pieces, x, (0, 0))
            }
            Some((cols, bytes)) => {
                let key = (cols.start as u32, cols.end as u32);
                let mut x = cols.start as f32 * self.advance;
                let mut col = cols.start;
                let tab = usize::from(self.tab_size.max(1));
                let mut piece = TextPiece::default();
                let text = self.buffer.slice(bytes.clone());
                let mut run_start = bytes.start;
                for (i, g) in text.grapheme_indices(true) {
                    let at = bytes.start + i;
                    if !g.chars().any(|c| c == '\t' || is_visible_control(c)) {
                        col += g.encode_utf16().count();
                        continue;
                    }
                    for (j, c) in g.char_indices() {
                        let cat = at + j;
                        if c == '\t' {
                            self.append_text(&mut piece, bytes.start, run_start..cat);
                            let w = tab - col % tab;
                            self.append_tab(&mut piece, bytes.start, cat, w as u8);
                            col += w;
                            run_start = cat + 1;
                        } else if is_visible_control(c) {
                            self.append_text(&mut piece, bytes.start, run_start..cat);
                            x = self.flush(std::mem::take(&mut piece), &mut pieces, x, key);
                            x = self.chip(&mut pieces, x, cat, c);
                            col += 1;
                            run_start = cat + c.len_utf8();
                        } else {
                            col += c.len_utf16();
                        }
                    }
                }
                self.append_text(&mut piece, bytes.start, run_start..bytes.end);
                self.flush(piece, &mut pieces, x, key);
                let cols_total = self.buffer.byte_to_utf16(plan.bytes.end)
                    - self.buffer.byte_to_utf16(plan.bytes.start);
                cols_total as f32 * self.advance
            }
        };
        let mut row = RowLayout {
            line: plan.line,
            top: plan.top,
            line_bytes: plan.bytes.clone(),
            shaped: shaped_range,
            width,
            pieces,
            wells: std::mem::take(&mut self.wells),
            // ## m3c-t32-fold (named exception)
            fold: plan.fold.map(|last_line| FoldRow {
                last_line,
                inlay_x: inlay_x.unwrap_or(width),
                inlay_w: 0.0,
            }),
            // ## m5-t12b
            subs: smallvec::smallvec![SubRow {
                start: plan.bytes.start,
                x0: 0.0,
                shift: 0.0,
            }],
        };
        // ## m5-t12b (named lines): a wrapped line's visual rows, at the shaped x of each
        // row's start; continuation rows hang by the wrap's indent.
        if let Some(lw) = &plan.wrap {
            let shift = lw.indent() as f32 * self.advance;
            let starts = lw.starts()[1..].to_vec();
            for start in starts {
                let x0 = line_x(self.buffer, self.advance, &row, start);
                row.subs.push(SubRow { start, x0, shift });
            }
        }
        row
    }
}

/// The digits of `n` (at least one).
fn digits_of(n: u32) -> u32 {
    n.max(1).ilog10() + 1
}

/// The prepaint half of a frame (module docs).
pub(crate) fn prepaint_frame(
    v: &mut EditorView,
    bounds: Bounds<Pixels>,
    focused: bool,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) -> FramePrepaint {
    crate::ime::on_frame(v, window, cx);
    let theme = EditorTheme::get(cx);
    let snapshot = v.model.snapshot();
    let buf = snapshot.buffer.clone();
    let line_height = theme.line_height;
    let lh = f32::from(line_height);
    let advance = f32::from(v.cache.advance(window, &theme));
    let total_lines = u32::try_from(buf.len_lines()).unwrap_or(u32::MAX);
    let digits = digits_of(total_lines).max(3);
    let gutter_w = GUTTER_BASE + (digits - 3) as f32 * advance;
    let gutter = Bounds::new(bounds.origin, size(px(gutter_w), bounds.size.height));
    let text_area = Bounds::new(
        point(bounds.origin.x + px(gutter_w), bounds.origin.y),
        size(
            (bounds.size.width - px(gutter_w)).max(px(0.0)),
            bounds.size.height,
        ),
    );
    let track = Bounds::new(
        point(
            bounds.origin.x + bounds.size.width - px(TRACK_WIDTH),
            bounds.origin.y,
        ),
        size(px(TRACK_WIDTH), bounds.size.height),
    );
    let view_h = f64::from(f32::from(text_area.size.height));
    let view_w = f64::from((f32::from(text_area.size.width) - TEXT_INSET).max(0.0));
    let visible_cols = (view_w / f64::from(advance)).ceil().max(1.0) as usize;
    let main = *snapshot.selection.main();
    let caret_line = u32::try_from(buf.byte_to_line(main.head)).unwrap_or(u32::MAX);
    // ## m5-t12b (named lines): soft wrap. The rows for this width (built at a new width),
    // the caret's row kept where the last frame drew it when the wrap changed (R-DF-8), and
    // the anchor's and the caret's lines measured before anything is placed.
    let wrap = crate::wrap::prepare(v, crate::wrap::cols_for(view_w as f32, advance));
    let pin = crate::wrap::pin_of(v, wrap);
    // ## m5-t12b fix round 1 (I3): the content x a caret or a selection stops at while
    // wrapping (the track's and a caret's room kept).
    let wrap_right = (view_w as f32 - TRACK_WIDTH - crate::paint::CARET_WIDTH).max(0.0);
    // ## m5-t12b fix round 1 (I1): the wrap the last frame drew with.
    let old_wrap = v.wrap.laid.flatten();
    v.wrap.laid = Some(wrap);
    let caret_k = crate::wrap::line_wrap(&buf, caret_line, wrap.as_ref(), v.config.tab_size)
        .row_of(main.head);
    // ## m5-t12b fix round 1 (I1; R-DF-8), moved here in fix round 2: the caret is not in
    // view and the width changed. The top row's text stays at the top: the anchor's row start
    // is mapped through the new wrap (its offset kept) before anything reads the anchor with
    // the new rows (`snap_visible` would clamp its row to the line's new count first, and a
    // wider pane then moved the text). A toggle resets the row below (UI-EDIT-08).
    if let (Some(None), Some(old), Some(new)) = (pin, old_wrap, wrap) {
        let line = v.scroll.anchor.line;
        if (line as usize) < buf.len_lines() {
            let k = u32::from(v.scroll.anchor.wrap_index);
            let start = wrap_line(&buf, line, &old).row_range(k).start;
            let now = wrap_line(&buf, line, &new).row_of(start);
            v.scroll.anchor.wrap_index = u16::try_from(now).unwrap_or(u16::MAX);
        }
    }
    if wrap.is_some() {
        crate::wrap::measure_line(v, &buf, v.scroll.anchor.line);
        crate::wrap::measure_line(v, &buf, caret_line);
    }
    // ## m3c-t32-fold (named exception): folded lines take no height; an anchor a new fold hid
    // re-pins onto its header.
    let mut map = crate::fold_gutter::height_map(v, total_lines, f64::from(lh));
    v.scroll.anchor.snap_visible(&map);

    v.scroll.clamp(&map, view_h);
    let reveal = std::mem::take(&mut v.scroll.reveal);
    // ## m5-t08-diagnostics (named lines): `editor.next_problem` centres a line out of view.
    let center = std::mem::take(&mut v.scroll.center);
    // ## m5-t12b (named lines): the rows above the caret a placement reaches are measured
    // first, so it lands where the frame then draws.
    let view_rows = (view_h / f64::from(lh)).ceil().max(1.0) as u32;
    if wrap.is_some() && (reveal || matches!(pin, Some(Some(_)))) {
        crate::wrap::measure_above(v, &buf, &map, caret_line, view_rows);
    }
    // ## m5-t12b fix round 1 (C1): a new wrap measured nothing yet; the view and one more
    // above the anchor are measured before it is placed, so scrolling up from here moves by
    // exact rows.
    if wrap.is_some() && pin.is_some() {
        let anchor = v.scroll.anchor.line;
        crate::wrap::measure_above(v, &buf, &map, anchor, view_rows * 2);
    }
    if wrap.is_some() && (reveal || pin.is_some()) {
        map = crate::fold_gutter::height_map(v, total_lines, f64::from(lh));
        v.scroll.anchor.snap_visible(&map);
    }
    // ## m5-t12b (named lines): a new wrap starts from the text's left edge.
    if pin.is_some() {
        v.scroll.known_width = 0.0;
        v.scroll.scroll_x = 0.0;
    }
    match pin {
        Some(Some(dy)) => {
            v.scroll
                .pin_row(&map, caret_line, caret_k, f64::from(dy), view_h);
        }
        // ## m5-t12b fix round 1 (I1; R-DF-8): the caret is not in view. A new width was
        // mapped above (fix round 2); a toggle resets the wrap row (UI-EDIT-08's edge case).
        Some(None) if old_wrap.is_none() || wrap.is_none() => v.scroll.anchor.wrap_index = 0,
        Some(None) | None => {}
    }
    if reveal && !matches!(pin, Some(Some(_))) {
        if center {
            v.scroll.center_line(&map, caret_line, caret_k, view_h);
        } else {
            v.scroll.reveal_line(&map, caret_line, caret_k, view_h);
        }
    }

    let sources = v.sources.clone();
    let log = v.model.changelog();
    let mut build = RowBuild {
        window,
        cache: &mut v.cache,
        theme: &theme,
        buffer: &buf,
        advance,
        tab_size: v.config.tab_size,
        classes: Vec::new(),
        wells: SmallVec::new(),
    };
    // ## m5-t12b (named item): the lines whose laid-out rows differ from the map's estimate.
    let mut measured: Vec<(u32, u32)> = Vec::new();
    let mut rows_for = |build: &mut RowBuild<'_>, scroll: &ScrollState| -> Vec<RowLayout> {
        let first = scroll.first_line(&map);
        let mut plans = Vec::new();
        let mut line = first;
        // ## m5-t12b (named item): the rows laid out above `line` in this frame beyond what
        // the map gave them (none without wrap): each row's top follows them.
        let mut extra: f32 = 0.0;
        while line < total_lines {
            let top = text_area.origin.y + px(scroll.row_offset(&map, line) + extra * lh);
            if top >= text_area.bottom() {
                break;
            }
            let mut plan = plan_row(&buf, line, top, scroll.scroll_x, advance, visible_cols);
            // ## m3c-t32-fold (named exception): a row over a fold is its header; the next row
            // is the first line after it.
            let next = map.next_visible(line + 1);
            if next > line + 1 {
                plan.fold = Some(next - 1);
            }
            // ## m5-t12b (named lines): a wrapped line's rows (a long line's window never
            // wraps); what the map estimated is corrected after the frame.
            let rows = match (&wrap, &plan.window) {
                (Some(cfg), None) => {
                    let lw = wrap_line(&buf, line, cfg);
                    let n = lw.rows();
                    if n > 1 {
                        plan.wrap = Some(lw);
                    }
                    n
                }
                _ => 1,
            };
            if wrap.is_some() && map.rows_of(line) != rows {
                measured.push((line, rows));
                extra += rows as f32 - map.rows_of(line).max(1) as f32;
            }
            plans.push(plan);
            line = next;
        }
        // Decorations for the visible bytes only (a long line at either end only its window),
        // one request per run of rows whose hidden gaps are small (fix round 1, M7: Fold all
        // asks once), so a large folded range is never decorated.
        let mut rows = Vec::with_capacity(plans.len());
        let mut i = 0;
        while i < plans.len() {
            let mut end = i + 1;
            while end < plans.len()
                && plans[end].shaped().start - plans[end - 1].shaped().end <= DECORATION_GAP
            {
                end += 1;
            }
            let seg = &plans[i..end];
            let span = seg[0].shaped().start..seg[seg.len() - 1].shaped().end;
            let mut sets: SmallVec<[(i16, Arc<RangeSet<Decoration>>); 2]> = sources
                .iter()
                .map(|s: &std::rc::Rc<dyn DecorationSource>| {
                    (s.priority(), s.decorations(&snapshot, log, span.clone()))
                })
                .collect();
            sets.sort_by_key(|(p, _)| *p);
            rows.extend(seg.iter().map(|p| build.build(p, &sets)));
            i = end;
        }
        rows
    };
    let mut lines = rows_for(&mut build, &v.scroll);

    // ## m5-t12b (named exception): wrapped rows fit the view, so no reveal margin pushes the
    // text sideways while wrap is on (a long line's window still scrolls).
    let margin = if wrap.is_some() {
        0.0
    } else {
        f64::from(REVEAL_MARGIN_COLS * advance)
    };
    let probe_layout = |lines: Vec<RowLayout>, origin_x: f64| FrameLayout {
        rows: VisibleRows {
            bounds: text_area,
            line_height,
            first_line: 0,
            last_line: 0,
            first_y: text_area.origin.y,
        },
        lines,
        buffer: buf.clone(),
        version: snapshot.version,
        origin_x,
        advance,
        map: map.clone(),
        // ## m3c-narrow
        bounds,
        // ## m5-t12b
        wrap,
        wrap_right,
    };
    let text_left = f64::from(f32::from(text_area.left()) + TEXT_INSET);
    if reveal {
        let layout = probe_layout(lines, text_left - v.scroll.scroll_x);
        // ## m5-t12b (named line): the caret's x on its visual row.
        let caret_x = layout
            .row(caret_line)
            .map(|row| f64::from(row.vx(row.sub_of(main.head), layout.row_x(row, main.head))));
        lines = layout.lines;
        if let Some(x) = caret_x {
            let before = v.scroll.scroll_x;
            v.scroll.reveal_x(x, view_w, margin);
            if v.scroll.scroll_x != before && lines.iter().any(|r| r.shaped != r.line_bytes) {
                // A long line's window follows the new scroll position.
                lines = rows_for(&mut build, &v.scroll);
            }
        }
    }
    // ## m5-t12b (named lines): a wrapped line's widest row, its hanging whitespace past the
    // view's edge not counted.
    let content_width = lines
        .iter()
        .map(|r| {
            let w = f64::from(r.visual_width());
            if r.subs.len() > 1 { w.min(view_w) } else { w }
        })
        .fold(0.0, f64::max);
    let before = v.scroll.scroll_x;
    v.scroll.clamp_x(content_width, margin, view_w);
    if v.scroll.scroll_x != before && lines.iter().any(|r| r.shaped != r.line_bytes) {
        lines = rows_for(&mut build, &v.scroll);
    }
    let content_width = v.scroll.known_width;
    // ## m5-t12b (named lines): the rows the frame laid out correct the map (the scrollbar and
    // the next frame read them); the content in view does not move (the anchor is a row).
    drop(build);
    if !measured.is_empty() {
        for (line, rows) in std::mem::take(&mut measured) {
            crate::wrap::measure(v, line, rows);
        }
        map = crate::fold_gutter::height_map(v, total_lines, f64::from(lh));
    }

    let first_line = lines.first().map_or(0, |r| r.line);
    let last_line = lines.last().map_or(0, |r| r.line);
    let first_y = lines.first().map_or(text_area.origin.y, |r| r.top);
    let rows = VisibleRows {
        bounds: text_area,
        line_height,
        first_line,
        last_line,
        first_y,
    };
    v.layout = Some(FrameLayout {
        rows,
        lines,
        buffer: buf,
        version: snapshot.version,
        origin_x: text_left - v.scroll.scroll_x,
        advance,
        map: map.clone(),
        // ## m3c-narrow
        bounds,
        // ## m5-t12b
        wrap,
        wrap_right,
    });
    // ## m5-t07-completion (named line): the popup's first frame places it (its side, once).
    crate::completion::state::after_layout(v, window, cx);
    // ## m5-t08-hover (named line): so is the hover card's.
    crate::hover::after_layout(v, window, cx);
    // ## m3c-narrow: the banner's form follows the width this frame gave the editor; a frame
    // whose width crossed the narrow line draws once more with the other form.
    // ## m3c-narrow (fix round 1, M5): only while a banner shows.
    // ## m4b-t21-shots fix round 1 (m7, named line): wherever the banner is drawn (a host
    // draws it from this frame's width on the next render), a crossing asks for that render.
    let narrow_now =
        crate::large_file::shows_banner(&v.tier) && crate::large_file::narrow(bounds.size.width);
    if narrow_now != v.banner_narrow_seen {
        hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
    }

    let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
    let text_hitbox = window.insert_hitbox(text_area, HitboxBehavior::Normal);
    // ## m3a-t28-gutter (named exception): the scrollbar track's own hit target over the text
    // area's right edge, and the frame's overlay (the band's rectangles, bars and hints).
    scrollbar::prepaint(track, window);
    // ## m3c-t33-find (named exception): the horizontal thumb's own hit target, over the text's.
    let thumb_hit = scrollbar::prepaint_thumb(text_area, content_width, v.scroll.scroll_x, window);
    // ## m3c-t32-fold (named exception): the fold column and the inlays, over the text's hit
    // target (an inlay takes its own clicks); each inlay's width goes into its row first.
    let folds = crate::fold_gutter::prepaint(v, gutter, window, cx);
    let mut overlay = v
        .layout
        .as_ref()
        .map_or_else(gutter::Overlay::default, |layout| {
            gutter::prepaint(&mut v.band, &v.marks, layout, &snapshot)
        });
    // ## m3c-t34-editor (named exception): the gutter ▶ buttons; a finished mark leaves its
    // glyph slot to a shown one.
    let buttons = gutter::prepaint_buttons(v, gutter, window, cx);
    overlay.play_rows = buttons.rows.clone();
    // ## m3c-gutter-no-run (named exception): the host reads them back (`gutter_play_rows`).
    v.gutter_ui.shown.clone_from(&buttons.rows);
    let current_statement = preview::current_statement(&v.band, &snapshot);
    let visible_lines = (view_h / f64::from(lh)).ceil().max(1.0) as u32;
    let mut frame = FramePrepaint {
        snapshot,
        rows,
        gutter,
        track,
        total_lines,
        visible_lines,
        caret_line,
        digits: digits as u8,
        current_statement,
        mark_hits: MarkHitboxes::default(),
        // ## m3a-t28-gutter (named exception)
        overlay,
        // ## m3c-t32-fold (named exception)
        folds,
        // ## m3c-t34-editor (named exception)
        buttons,
        // ## m4b-t17-secrets-ui (named item)
        line_marks: crate::line_marks::LineMarkFrame::default(),
        // ## m5-t08-diagnostics (named item)
        diag_glyphs: crate::diagnostics::GlyphFrame::default(),
        hitbox,
        text_hitbox,
        focused,
        scroll: v.scroll.anchor,
        content_width,
        scroll_x: v.scroll.scroll_x,
        // ## m3c-t33-find (named exception)
        thumb_hit,
    };
    frame.mark_hits = marks::prepaint(&v.marks, &frame.gutter(), window, cx);
    // ## m4b-t17-secrets-ui (named lines): the host's line marks, on rows no execution mark's
    // glyph took.
    let taken: Vec<Pixels> = frame
        .mark_hits
        .glyphs
        .iter()
        .map(|(_, h)| h.bounds.origin.y)
        .collect();
    frame.line_marks =
        crate::line_marks::prepaint(&v.line_marks, &frame.gutter(), &taken, window, cx);
    // ## m4b-t17-secrets-ui fix round 1 (named line): the host reads them back.
    v.line_marks.painted.clone_from(&frame.line_marks.rows);
    // ## m5-t08-diagnostics (named lines): the diagnostics column (x 22–34, beside the mark
    // column and the numbers, never over them).
    frame.diag_glyphs = crate::diagnostics::prepaint_gutter(v, &frame.gutter(), window, cx);
    v.diagnostics.rows.clone_from(&frame.diag_glyphs.rows);
    frame
}

/// The paint half of a frame, in the harman order (module docs).
pub(crate) fn paint_frame(
    v: &mut EditorView,
    view: &Entity<EditorView>,
    bounds: Bounds<Pixels>,
    frame: &FramePrepaint,
    window: &mut Window,
    cx: &mut Context<EditorView>,
) {
    let theme = EditorTheme::get(cx);
    paint::background(bounds, &theme, window);
    let g = frame.gutter();
    gutter::paint(&g, window, cx);
    let mut failed = 0;
    if let Some(layout) = v.layout.as_ref() {
        // ## m3c-t31-multi (named exception): the composition is underlined at every caret.
        // Fix round 1 (M7): only the marked ranges on the painted rows (they are sorted).
        let all = v.ime.marked_all(&v.model);
        let rows = layout.rows();
        let lo = layout.buffer.line_to_byte(rows.first_line as usize);
        let hi = layout.buffer.line_to_byte(rows.last_line as usize + 1);
        let from = all.partition_point(|r| r.end < lo);
        let to = all.partition_point(|r| r.start <= hi).max(from);
        failed = paint::text_area(
            layout,
            &frame.snapshot,
            &v.band,
            &theme,
            frame.focused,
            &all[from..to],
            window,
            cx,
        );
        // ## m3c-t33-find (named exception): the other find matches' outlines.
        crate::find::paint(v, layout, window, cx);
        // ## m5-t08-diagnostics (named line): the squiggles, over the text.
        crate::diagnostics::paint_squiggles(v, layout, window, cx);
        // ## m3c-t34-editor (named exception): the ▶ buttons first (the tab order runs down the
        // ▶ column, then the fold column).
        gutter::paint_buttons(&frame.buttons, window, cx);
        // ## m3c-t32-fold (named exception): the folded headers' lines, inlays and chevrons.
        crate::fold_gutter::paint(&frame.folds, layout.rows().bounds, window, cx);
        marks::paint(&v.marks, &g, layout, &frame.mark_hits, window, cx);
        // ## m4b-t17-secrets-ui (named line)
        crate::line_marks::paint(&frame.line_marks, window, cx);
        // ## m5-t08-diagnostics (named line)
        crate::diagnostics::paint_gutter(&frame.diag_glyphs, window, cx);
        if frame.focused && v.blink.visible() {
            paint::carets(layout, &frame.snapshot, &theme, window);
        }
    }
    v.cache.paint_failed(failed);
    // ## m3c-t33-find (named exception): markers by visible row, and the find ticks.
    let map = match v.layout.as_ref() {
        Some(layout) => layout.map.clone(),
        None => HeightMap::uniform(
            frame.total_lines,
            f64::from(f32::from(frame.rows.line_height)),
        ),
    };
    // Fix round 1 (M9): bucketed by pixel row, cached per count generation.
    let ticks = crate::find::tick_rows(v, frame.track, &map);
    let current = crate::find::current_tick(v, frame.track, &map);
    // ## m5-t08-diagnostics (named line): the diagnostics' marks.
    // Fix round 1: built only when the track draws marks (the text is taller than the view).
    let diag_marks = if map.visible_rows() > frame.visible_lines {
        crate::diagnostics::track_marks(v, cx)
    } else {
        Vec::new()
    };
    let map = &map;
    scrollbar::paint(
        &ScrollbarCtx {
            track: frame.track,
            total_lines: frame.total_lines,
            first_line: frame.rows.first_line,
            visible_lines: frame.visible_lines,
            current_statement: frame.current_statement.clone(),
            snapshot: &frame.snapshot,
            map,
            find_ticks: &ticks,
            find_current: current,
            // ## m5-t08-diagnostics (named line)
            diagnostics: &diag_marks,
        },
        &v.marks,
        window,
        cx,
    );
    paint::horizontal_thumb(
        &frame.rows,
        frame.content_width,
        frame.scroll_x,
        &theme,
        window,
    );
    crate::mouse::listen(view, frame, window);
    // ## m3c-t33-find (named exception): the horizontal thumb's drag (its press runs first).
    scrollbar::listen_thumb(view, frame, window);
    // ## m3c-t32-fold (named exception)
    crate::fold_gutter::listen(view, frame, window);
    // ## m5-t08-hover (named line): the pointer's rest opens the hover card.
    crate::hover::listen(view, frame, window);
    if let Some(probe) = v.probe.clone() {
        probe.painted(cx);
    }
}

// ## m3c-narrow (F11; fix round 1, review M1: moved above the element's own doc)
/// The lines the text area keeps beside the banner's narrow form where the editor's column has
/// room for them below the banner's title (fix round 1, I1: they give way before the title).
const NARROW_TEXT_MIN_LINES: f32 = 2.0;
/// The text's flex shrink beside the narrow banner (the banner's is 1): it gives its two lines
/// up only after the banner reached its minimum.
const NARROW_TEXT_SHRINK: f32 = 0.001;

// ## m3a-t29-a11y-tiers: the element's accessibility hooks moved to the view's focusable
// column (`a11y::declare`), the element GPUI gives the platform focus.
/// The editor's element: the text area and its input handler.
pub(crate) struct EditorElement {
    view: Entity<EditorView>,
    focus: FocusHandle,
    id: ElementId,
}

impl EditorElement {
    pub(crate) fn new(view: Entity<EditorView>, focus: FocusHandle, id: ElementId) -> Self {
        EditorElement { view, focus, id }
    }
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<FramePrepaint>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // The rest of the editor's column (the banner sits above it), as `flex_1().w_full()`.
        let mut style = Style {
            flex_grow: 1.0,
            flex_shrink: 1.0,
            flex_basis: relative(0.0).into(),
            ..Style::default()
        };
        style.size.width = relative(1.0).into();
        // ## m3c-narrow (F11): beside the banner's narrow form the text starts from
        // `NARROW_TEXT_MIN_LINES` lines: the banner's body scrolls first. Fix round 1 (I1): a
        // basis, not a minimum, and a shrink far below the banner's, so the text gives those
        // lines up only once the banner is down to its title (its own minimum).
        if self.view.read(cx).banner_narrow {
            let lh = f32::from(EditorTheme::get(cx).line_height);
            style.flex_basis = px(lh * NARROW_TEXT_MIN_LINES).into();
            style.flex_shrink = NARROW_TEXT_SHRINK;
            style.min_size.height = px(0.0).into();
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<FramePrepaint> {
        let focused = self.focus.is_focused(window) && window.is_window_active();
        Some(
            self.view
                .update(cx, |v, cx| prepaint_frame(v, bounds, focused, window, cx)),
        )
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        prepaint: &mut Option<FramePrepaint>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.handle_input(
            &self.focus,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        if let Some(frame) = prepaint.as_ref() {
            let view = self.view.clone();
            // ## m3a-f4-ime (PO finding EDIT-3): the element paints only inside its bounds. A
            // row scrolled part-way out of the top starts above them, and its line number (the
            // gutter draws its numbers unclipped) landed on the T1 notice above the code.
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                self.view
                    .update(cx, |v, cx| paint_frame(v, &view, bounds, frame, window, cx));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use hacivat_ui_core::theme::{Theme, ThemeMode};

    use super::*;

    fn set(marks: &[(Range<usize>, HighlightClass)]) -> Arc<RangeSet<Decoration>> {
        let mut v: Vec<_> = marks
            .iter()
            .map(|(r, c)| (r.clone(), Decoration::Mark { style: c.style() }))
            .collect();
        v.sort_by_key(|(r, _)| r.start);
        Arc::new(RangeSet::from_sorted(v))
    }

    /// `/*!40101 SET x = 1 */`: the well covers the whole comment, the keyword inside keeps its
    /// ink even when the well's source has the higher priority, and the bytes no token claims
    /// take the comment's ink (review round 1).
    #[test]
    fn a_well_never_erases_the_ink_of_the_code_inside_it() {
        let theme = EditorTheme::of(&Theme::new(ThemeMode::Dark));
        let tokens = set(&[
            (9..12, HighlightClass::Keyword),
            (17..18, HighlightClass::Number),
        ]);
        let well = set(&[(0..21, HighlightClass::ExecComment)]);
        for sets in [
            vec![(0, tokens.clone()), (1, well.clone())],
            vec![(0, well.clone()), (1, tokens.clone())],
        ] {
            let (mut classes, mut wells) = (Vec::new(), SmallVec::new());
            resolve_classes(&mut classes, &mut wells, &theme, &(0..30), &sets);
            assert_eq!((wells.len(), wells[0].clone()), (1, 0..21));
            let at = |b: usize| HighlightClass::ALL[usize::from(classes[b])];
            assert_eq!(at(10), HighlightClass::Keyword);
            assert_eq!(at(17), HighlightClass::Number);
            assert_eq!(at(0), HighlightClass::ExecComment, "the delimiter");
            assert_eq!(at(20), HighlightClass::ExecComment);
            assert_eq!(at(25), HighlightClass::Plain, "past the comment");
        }
        // Overlapping and touching wells merge; a well is clipped to the range.
        let two = set(&[
            (2..6, HighlightClass::ExecComment),
            (4..9, HighlightClass::ExecComment),
            (9..12, HighlightClass::ExecComment),
            (20..40, HighlightClass::ExecComment),
        ]);
        let (mut classes, mut wells) = (Vec::new(), SmallVec::new());
        resolve_classes(&mut classes, &mut wells, &theme, &(0..30), &[(0, two)]);
        assert_eq!(wells.as_slice(), &[2..12, 20..30]);
    }

    // ## m5-t24-fr1
    /// The error-token underline keeps the bytes' class and ink (a keyword stays a keyword's
    /// colour) and adds only the error token's underline, whichever source comes first.
    #[test]
    fn the_error_underline_keeps_the_ink_and_adds_the_underline() {
        let theme = EditorTheme::of(&Theme::new(ThemeMode::Dark));
        let tokens = set(&[
            (0..5, HighlightClass::Keyword),
            (6..9, HighlightClass::Ident),
        ]);
        let under = Arc::new(RangeSet::from_sorted(vec![(
            0..5,
            Decoration::Mark {
                style: crate::decor::ERROR_UNDERLINE,
            },
        )]));
        for sets in [
            vec![(0, tokens.clone()), (1, under.clone())],
            vec![(0, under.clone()), (1, tokens.clone())],
        ] {
            let (mut classes, mut wells) = (Vec::new(), SmallVec::new());
            resolve_classes(&mut classes, &mut wells, &theme, &(0..10), &sets);
            assert_eq!(classes[2], HighlightClass::Keyword as u8 | UNDERLINED);
            assert_eq!(classes[7], HighlightClass::Ident as u8);
            let mut piece = TextPiece::default();
            piece.push_run(&theme, classes[2], 5);
            piece.push_run(&theme, classes[7], 3);
            let keyword = theme.ink(HighlightClass::Keyword);
            assert_eq!(piece.runs[0].color, keyword.color, "the keyword's own ink");
            assert_eq!(
                piece.runs[0].underline.and_then(|u| u.color),
                theme.ink(HighlightClass::ErrorToken).underline
            );
            assert!(piece.runs[1].underline.is_none());
        }
    }
}
