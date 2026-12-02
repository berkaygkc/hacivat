// ## m5-t01b-seams
//! The soft-wrap map (UI-EDIT-07, -08 step 2; D-071; Task 12b): wrap at word boundaries by
//! display width (East Asian wide = 2, combining = 0), per-line estimated heights while wrap is
//! on, visual rows for vertical moves.
//!
//! ## m5-t12b: the bodies.
//!
//! - **Rows of a line** ([`wrap_line`], [`wrap_str`]): a row takes at most `cols` cells (tabs to
//!   their stop on the logical line, the columns the shaped line uses; a visible control its
//!   chip's name and one cell). It breaks at the last opportunity that fits: after whitespace,
//!   after `,` and `;`, before and after a run of operators, around a wide character; whitespace
//!   hangs past the edge (it never starts a row). A token longer than the row breaks between
//!   graphemes, never inside one. Continuation rows hang one indent unit past the line's own
//!   indentation, at most 40 % of the width (UI-EDIT-07 step 6). A line of more than
//!   [`UNWRAPPED_LINE_BYTES`] bytes or [`UNWRAPPED_LINE_COLUMNS`] UTF-16 columns never wraps
//!   (UI-EDIT-09 step 6: it keeps the long-line window).
//! - **Positions.** An offset at a wrap point belongs to the row it starts; columns count from
//!   the row's left edge, the hanging indent included ([`LineWrap::point_of`],
//!   [`LineWrap::offset_at`]).
//! - **The document's rows** ([`WrapMap`]): every line one row but the lines longer than the
//!   width, whose rows are estimated from their length ([`WrapMap::estimate`]: no shaping, no
//!   scan past the indentation; UI-EDIT-08 step 2) until layout measures them
//!   ([`WrapMap::measure`]). An edit re-estimates the lines it touched; the others keep their
//!   rows and shift with the text ([`WrapMap::apply`]). Building scans the text's bytes once
//!   (each line's breaks, characters and indentation; about 3.5 ms for 4 MB in release, and
//!   wrap is off past 4 MB); nothing per keystroke is O(document) but the height map's prefix
//!   sums over the tall lines.
//! - **The estimate's bound** (alg/25 names none; ADR 0007 `## m5-t12b`): for a line of one-cell
//!   characters without tabs the laid-out rows are at most `2 × estimate + 2`, because every two
//!   consecutive rows hold more than a continuation row's width. A line measured once is exact.

use std::ops::Range;

use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation;

use crate::buffer::TextBuffer;
use crate::change::ChangeDesc;
use crate::display::HeightMap;
use crate::display::compose::{cluster_cells, control_name, is_visible_control};

/// A line of more bytes than this never wraps (the long-line window, UI-EDIT-09 step 6).
pub const UNWRAPPED_LINE_BYTES: usize = 64 << 10;
/// A line of more UTF-16 columns than this never wraps (the long-line window).
pub const UNWRAPPED_LINE_COLUMNS: usize = 10_000;
/// The hanging indent's cap, in percent of the width.
pub const HANGING_CAP_PERCENT: u32 = 40;

/// How lines wrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WrapConfig {
    /// Cells per row (at least 1).
    pub cols: u32,
    pub tab_size: u8,
    /// The continuation rows' indent beyond the line's own.
    pub indent_unit: u8,
}

impl WrapConfig {
    /// Rows of `cols` cells (at least one), tabs of `tab_size`, a hanging indent of one tab.
    pub fn new(cols: u32, tab_size: u8) -> Self {
        let tab = tab_size.max(1);
        WrapConfig {
            cols: cols.max(1),
            tab_size: tab,
            indent_unit: tab,
        }
    }

    /// The continuation rows' indent for a line indented `lead` cells.
    pub fn hanging(&self, lead: u32) -> u32 {
        (lead + u32::from(self.indent_unit)).min(self.cols * HANGING_CAP_PERCENT / 100)
    }

    /// The cells a continuation row holds.
    fn continuation(&self, hanging: u32) -> u32 {
        self.cols.saturating_sub(hanging).max(1)
    }
}

/// The rows of one line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LineWrap {
    /// Where each row starts (buffer bytes); the first is the line's start.
    starts: SmallVec<[usize; 2]>,
    /// The line's end (its break excluded).
    end: usize,
    /// The continuation rows' indent, in cells.
    indent: u32,
    /// The tab size the columns count with.
    tab: u8,
}

impl LineWrap {
    /// One row over `range` (tabs of `tab_size`).
    pub fn unwrapped(range: Range<usize>, tab_size: u8) -> Self {
        let mut starts = SmallVec::new();
        starts.push(range.start);
        LineWrap {
            starts,
            end: range.end,
            indent: 0,
            tab: tab_size.max(1),
        }
    }

    /// The number of rows (at least one).
    pub fn rows(&self) -> u32 {
        self.starts.len() as u32
    }

    /// Where each row starts.
    pub fn starts(&self) -> &[usize] {
        &self.starts
    }

    /// The continuation rows' indent, in cells.
    pub fn indent(&self) -> u32 {
        self.indent
    }

    /// The row holding `offset`: a wrap point belongs to the row it starts.
    pub fn row_of(&self, offset: usize) -> u32 {
        (self.starts.partition_point(|&s| s <= offset).max(1) - 1) as u32
    }

    /// The bytes of row `k` (clamped to the last row).
    pub fn row_range(&self, k: u32) -> Range<usize> {
        let k = (k as usize).min(self.starts.len() - 1);
        let end = self.starts.get(k + 1).copied().unwrap_or(self.end);
        self.starts[k]..end
    }

    /// The indent of row `k`, in cells.
    pub fn row_indent(&self, k: u32) -> u32 {
        if k == 0 { 0 } else { self.indent }
    }

    /// Each grapheme boundary of row `k` with its column (the indent included).
    fn columns(&self, buf: &TextBuffer, k: u32) -> SmallVec<[(usize, u32); 32]> {
        let tab_size = self.tab;
        let r = self.row_range(k);
        let line_start = self.starts[0];
        // The logical column of the row's start (tabs expand on the logical line).
        let mut logical = cells_of(&buf.slice(line_start..r.start), 0, tab_size);
        let mut col = self.row_indent(k);
        let mut out = SmallVec::new();
        let text = buf.slice(r.clone());
        for (i, g) in text.grapheme_indices(true) {
            out.push((r.start + i, col));
            let w = grapheme_cells(g, logical, tab_size);
            logical += w;
            col += w;
        }
        out.push((r.end, col));
        out
    }

    /// The (row, column) of `offset`, clamped to the line.
    pub fn point_of(&self, buf: &TextBuffer, offset: usize) -> (u32, u32) {
        let offset = offset.clamp(self.starts[0], self.end);
        let k = self.row_of(offset);
        let cols = self.columns(buf, k);
        let i = cols.partition_point(|(b, _)| *b < offset);
        let col = cols.get(i).or(cols.last()).map_or(0, |(_, c)| *c);
        (k, col)
    }

    /// The offset nearest to column `col` of row `k`. A row's end that starts the next row
    /// stays on this one: its last boundary before it.
    pub fn offset_at(&self, buf: &TextBuffer, k: u32, col: u32) -> usize {
        let k = k.min(self.rows() - 1);
        let mut cols = self.columns(buf, k);
        if (k as usize) + 1 < self.starts.len() && cols.len() > 1 {
            cols.pop();
        }
        let mut best = cols[0];
        for &(b, c) in &cols {
            if c.abs_diff(col) < best.1.abs_diff(col) {
                best = (b, c);
            }
            if c > col {
                break;
            }
        }
        best.0
    }

    /// The cells row `k` takes, its indent included and the whitespace hanging at its end not.
    pub fn row_width(&self, buf: &TextBuffer, k: u32) -> u32 {
        let cols = self.columns(buf, k);
        let r = self.row_range(k);
        let text = buf.slice(r.clone());
        let kept = r.start + text.trim_end_matches([' ', '\t']).len();
        cols.iter()
            .find(|(b, _)| *b >= kept)
            .or(cols.last())
            .map_or(0, |(_, c)| *c)
    }
}

/// The cells of `g` at logical column `col`.
fn grapheme_cells(g: &str, col: u32, tab_size: u8) -> u32 {
    if g == "\t" {
        let tab = u32::from(tab_size.max(1));
        return tab - col % tab;
    }
    match g.chars().next() {
        Some(c) if is_visible_control(c) => control_name(c).len() as u32 + 1,
        _ => cluster_cells(g),
    }
}

/// The cells of `text` from logical column `col`.
fn cells_of(text: &str, col: u32, tab_size: u8) -> u32 {
    let mut at = col;
    for g in text.graphemes(true) {
        at += grapheme_cells(g, at, tab_size);
    }
    at - col
}

/// What a grapheme is for the break opportunities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    /// `,` or `;`: a break may follow.
    Comma,
    Operator,
    Wide,
    Other,
}

fn class_of(g: &str, cells: u32) -> Class {
    match g {
        " " | "\t" => Class::Space,
        "," | ";" => Class::Comma,
        "=" | "<" | ">" | "+" | "-" | "*" | "/" | "%" | "|" | "&" | "^" | "~" | "!" => {
            Class::Operator
        }
        _ if cells >= 2 => Class::Wide,
        _ => Class::Other,
    }
}

/// A row may start before a grapheme of class `next` that follows one of class `prev`.
fn may_break(prev: Class, next: Class) -> bool {
    match (prev, next) {
        (_, Class::Space) => false,
        (Class::Space | Class::Comma, _) => true,
        (Class::Operator, Class::Operator) => false,
        (Class::Operator, _) | (_, Class::Operator) => true,
        (Class::Wide, _) | (_, Class::Wide) => true,
        _ => false,
    }
}

/// Whether line `range` of `buf` keeps one row whatever the width (the long-line window).
pub fn is_unwrapped(buf: &TextBuffer, range: &Range<usize>) -> bool {
    range.len() > UNWRAPPED_LINE_BYTES
        || buf.byte_to_utf16(range.end) - buf.byte_to_utf16(range.start) > UNWRAPPED_LINE_COLUMNS
}

/// The rows of line `line` of `buf`.
pub fn wrap_line(buf: &TextBuffer, line: u32, cfg: &WrapConfig) -> LineWrap {
    let range = buf.line_range(line as usize, false);
    if is_unwrapped(buf, &range) {
        return LineWrap::unwrapped(range, cfg.tab_size);
    }
    wrap_str(&buf.slice(range.clone()), range.start, cfg)
}

/// The rows of a line whose text is `text`, starting at buffer byte `base`.
pub fn wrap_str(text: &str, base: usize, cfg: &WrapConfig) -> LineWrap {
    let mut out = LineWrap::unwrapped(base..base + text.len(), cfg.tab_size);
    let lead = leading_cells(text.chars(), cfg.tab_size);
    out.indent = cfg.hanging(lead);
    let mut avail = cfg.cols;
    let mut col = 0u32;
    let mut row_col = 0u32;
    // The break opportunities of the current row: (byte, logical column).
    let mut opps: SmallVec<[(usize, u32); 8]> = SmallVec::new();
    let mut prev: Option<Class> = None;
    for (i, g) in text.grapheme_indices(true) {
        let at = base + i;
        let w = grapheme_cells(g, col, cfg.tab_size);
        let class = class_of(g, w);
        if let Some(p) = prev
            && may_break(p, class)
        {
            opps.push((at, col));
        }
        // Whitespace hangs; anything else that does not fit starts a row, at the last
        // opportunity of this one (or here when there is none), as often as needed.
        while class != Class::Space && col + w > row_col + avail {
            let row_start = *out.starts.last().unwrap_or(&base);
            if at <= row_start {
                break; // one grapheme wider than a row stays alone on it
            }
            let (brk, brk_col) = match opps.iter().rev().find(|(b, _)| *b > row_start) {
                Some(&o) => o,
                None => (at, col),
            };
            out.starts.push(brk);
            row_col = brk_col;
            avail = cfg.continuation(out.indent);
            opps.retain(|(b, _)| *b > brk);
        }
        col += w;
        prev = Some(class);
    }
    if out.starts.len() == 1 {
        out.indent = 0;
    }
    out
}

/// The cells of the leading spaces and tabs of a line.
fn leading_cells(chars: impl Iterator<Item = char>, tab_size: u8) -> u32 {
    let tab = u32::from(tab_size.max(1));
    let mut col = 0;
    for c in chars {
        match c {
            ' ' => col += 1,
            '\t' => col += tab - col % tab,
            _ => break,
        }
    }
    col
}

// ## m5-t12b fix round 1: shared by `build` and `apply`.
/// Estimates the lines of `buf`'s bytes `range` (which starts at line `first`'s start and
/// ends at a line's end) in one pass, pushing the ones of more than one row onto `out`.
fn scan_lines(
    buf: &TextBuffer,
    range: Range<usize>,
    first: u32,
    cfg: &WrapConfig,
    out: &mut Vec<(u32, u32)>,
) {
    let tab = u32::from(cfg.tab_size.max(1));
    let mut scan = LineScan::default();
    let mut line = first;
    let mut after_cr = false;
    for chunk in buf.chunks_in(range) {
        for &b in chunk.as_bytes() {
            if b == b'\n' && after_cr {
                // The LF of a CRLF: the CR ended the line.
                after_cr = false;
                continue;
            }
            after_cr = false;
            if b == b'\n' || b == b'\r' {
                if let Some(rows) = scan.rows(cfg) {
                    out.push((line, rows));
                }
                scan = LineScan::default();
                line += 1;
                after_cr = b == b'\r';
                continue;
            }
            scan.push(b, tab);
        }
    }
    if let Some(rows) = scan.rows(cfg) {
        out.push((line, rows));
    }
}

/// One line's counts while [`WrapMap::build`] scans the bytes.
#[derive(Debug, Default)]
struct LineScan {
    bytes: usize,
    chars: u64,
    utf16: usize,
    lead: u32,
    past_lead: bool,
}

impl LineScan {
    /// Counts byte `b` of the line (tabs of `tab`).
    fn push(&mut self, b: u8, tab: u32) {
        self.bytes += 1;
        if b & 0xC0 != 0x80 {
            self.chars += 1;
            self.utf16 += if b >= 0xF0 { 2 } else { 1 };
        }
        if !self.past_lead {
            match b {
                b' ' => self.lead += 1,
                b'\t' => self.lead += tab - self.lead % tab,
                _ => self.past_lead = true,
            }
        }
    }

    /// The estimated rows of the line counted ([`WrapMap::estimate`]'s rule), when more than
    /// one.
    fn rows(&self, cfg: &WrapConfig) -> Option<u32> {
        let cols = u64::from(cfg.cols);
        if self.bytes <= cfg.cols as usize
            || self.bytes > UNWRAPPED_LINE_BYTES
            || self.utf16 > UNWRAPPED_LINE_COLUMNS
            || self.chars <= cols
        {
            return None;
        }
        let cont = u64::from(cfg.continuation(cfg.hanging(self.lead)));
        let rows = 1 + (self.chars - cols).div_ceil(cont);
        Some(u32::try_from(rows).unwrap_or(u32::MAX))
    }
}

/// The rows of every line of a document while wrap is on: one for most, an estimate or a
/// layout's measure for the lines longer than the width (module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct WrapMap {
    cfg: WrapConfig,
    lines: u32,
    /// The lines of more than one row and their rows, sorted by line.
    tall: Vec<(u32, u32)>,
    /// Bumped by every change of the rows.
    generation: u64,
}

impl WrapMap {
    /// Every line of `buf` estimated at `cfg`, in one pass over its bytes: the line breaks (CR,
    /// LF, CRLF: the buffer's), each line's bytes, characters, UTF-16 units and indentation, no
    /// lookup into the rope per line.
    pub fn build(buf: &TextBuffer, cfg: WrapConfig) -> Self {
        let mut map = WrapMap {
            cfg,
            lines: u32::try_from(buf.len_lines()).unwrap_or(u32::MAX),
            tall: Vec::new(),
            generation: 0,
        };
        scan_lines(buf, 0..buf.len_bytes(), 0, &cfg, &mut map.tall);
        map
    }

    /// The estimated rows of line `line` of `buf`: one up to the width, else from its length
    /// in characters and its indentation (UI-EDIT-08 step 2).
    pub fn estimate(buf: &TextBuffer, line: u32, cfg: &WrapConfig) -> u32 {
        let range = buf.line_range(line as usize, false);
        if range.len() <= cfg.cols as usize || is_unwrapped(buf, &range) {
            return 1;
        }
        let chars = buf.char_count(range.clone()) as u64;
        let cols = u64::from(cfg.cols);
        if chars <= cols {
            return 1;
        }
        let head = buf
            .chunks_in(range)
            .flat_map(str::chars)
            .take(cfg.cols as usize);
        let hanging = cfg.hanging(leading_cells(head, cfg.tab_size));
        let cont = u64::from(cfg.continuation(hanging));
        let rows = 1 + (chars - cols).div_ceil(cont);
        u32::try_from(rows).unwrap_or(u32::MAX)
    }

    /// The configuration the rows are for.
    pub fn config(&self) -> WrapConfig {
        self.cfg
    }

    /// The lines of the document.
    pub fn lines(&self) -> u32 {
        self.lines
    }

    /// Bumped by every change of the rows (a height map built from them is stale).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The rows of `line` (estimated or measured).
    pub fn rows_of(&self, line: u32) -> u32 {
        match self.tall.binary_search_by_key(&line, |(l, _)| *l) {
            Ok(i) => self.tall[i].1,
            Err(_) => 1,
        }
    }

    /// Layout measured `rows` rows for `line`; `true` when that changed the map.
    pub fn measure(&mut self, line: u32, rows: u32) -> bool {
        if line >= self.lines {
            return false;
        }
        let rows = rows.max(1);
        let changed = match self.tall.binary_search_by_key(&line, |(l, _)| *l) {
            Ok(i) if rows == 1 => {
                self.tall.remove(i);
                true
            }
            Ok(i) => std::mem::replace(&mut self.tall[i].1, rows) != rows,
            Err(_) if rows == 1 => false,
            Err(i) => {
                self.tall.insert(i, (line, rows));
                true
            }
        };
        if changed {
            self.generation += 1;
        }
        changed
    }

    /// Follows `change` from `old` to `new`: the lines each edit touched are estimated again,
    /// the others keep their rows and shift with the text.
    // ## m5-t12b fix round 1 (minor): one pass for any number of edits. The edits are grouped
    // by the old lines they touch; the lines of each group are estimated again from one scan
    // of their new bytes (no rope lookup per line); every row outside the groups (a layout's
    // measure included) is kept and shifted, and the list is rebuilt once.
    pub fn apply(&mut self, old: &TextBuffer, new: &TextBuffer, change: &ChangeDesc) {
        // (old first line, old last line, new first line, new last line) per group.
        let mut groups: Vec<(u32, u32, u32, u32)> = Vec::new();
        for (o, n) in change.replaced() {
            let l0 = old.byte_to_line(o.start) as u32;
            let l1 = old.byte_to_line(o.end) as u32;
            let n0 = new.byte_to_line(n.start) as u32;
            let n1 = new.byte_to_line(n.end) as u32;
            match groups.last_mut() {
                Some(g) if l0 <= g.1 => {
                    g.1 = g.1.max(l1);
                    g.3 = g.3.max(n1);
                }
                _ => groups.push((l0, l1, n0, n1)),
            }
        }
        // The rows before the first edited line stay where they are; only the rest is rebuilt.
        let first = groups.first().map_or(u32::MAX, |g| g.0);
        let keep = self.tall.partition_point(|(l, _)| *l < first);
        let old_tall = self.tall.split_off(keep);
        let mut tall = std::mem::take(&mut self.tall);
        tall.reserve(old_tall.len() + 8);
        let mut i = 0;
        let mut delta: i64 = 0;
        for (l0, l1, n0, n1) in groups {
            while i < old_tall.len() && old_tall[i].0 < l0 {
                let (l, r) = old_tall[i];
                tall.push(((i64::from(l) + delta) as u32, r));
                i += 1;
            }
            while i < old_tall.len() && old_tall[i].0 <= l1 {
                i += 1;
            }
            let from = new.line_to_byte(n0 as usize);
            let to = new.line_range(n1 as usize, false).end;
            scan_lines(new, from..to, n0, &self.cfg, &mut tall);
            delta = i64::from(n1) - i64::from(l1);
        }
        for &(l, r) in &old_tall[i..] {
            tall.push(((i64::from(l) + delta) as u32, r));
        }
        self.lines = u32::try_from(new.len_lines()).unwrap_or(u32::MAX);
        tall.retain(|(l, _)| *l < self.lines);
        self.tall = tall;
        self.generation += 1;
    }

    /// The height map of these rows at `line_height`, the `hidden` lines (folds) taking none.
    pub fn height_map(&self, line_height: f64, hidden: &[Range<u32>]) -> HeightMap {
        HeightMap::wrapped(self.lines, line_height, hidden, &self.tall)
    }
}
