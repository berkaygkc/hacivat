//! Row-anchored scrolling (UI-EDIT-08; Task 11): edits above the anchor keep the visible
//! content still; the absolute `f64` y is for the scrollbar only.

use crate::buffer::{Bias, TextBuffer};
use crate::change::{ChangeDesc, MapMode};
use crate::display::HeightMap;

/// The first visible row: its buffer line, its wrap row, and how far into it the view starts.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScrollAnchor {
    pub line: u32,
    pub wrap_index: u16,
    pub offset_in_row: f32,
}

impl ScrollAnchor {
    /// The anchor for an absolute scrollbar position.
    // ## m5-t12b: the row of a wrapped line `y` falls in (always 0 without wrap).
    pub fn from_y(map: &HeightMap, y: f64) -> Self {
        let line = map.line_at_y(y);
        let within = map.offset_in_row(y);
        let lh = map.line_height();
        let rows = map.rows_of(line).max(1);
        let k = if lh > 0.0 {
            ((within / lh).floor().max(0.0) as u32).min(rows - 1)
        } else {
            0
        };
        ScrollAnchor {
            line,
            wrap_index: u16::try_from(k).unwrap_or(u16::MAX),
            offset_in_row: (within - f64::from(k) * lh) as f32,
        }
    }

    // ## m3c-t32-fold
    /// Re-pins the anchor onto a visible row when a fold hid its line: onto the fold's header,
    /// the offset into the row kept (the view stays where the fold's header is).
    pub fn snap_visible(&mut self, map: &HeightMap) {
        if map.is_hidden(self.line) {
            self.line = map.visible_line(self.line);
            self.wrap_index = 0;
        }
        // ## m5-t12b: a line that now takes fewer rows keeps the anchor on its last one.
        let rows = map.rows_of(self.line).max(1);
        if u32::from(self.wrap_index) >= rows {
            self.wrap_index = u16::try_from(rows - 1).unwrap_or(u16::MAX);
        }
    }

    /// The absolute y of the view's top, for the scrollbar only.
    pub fn y(&self, map: &HeightMap) -> f64 {
        // ## m5-t12b: the anchor's wrap row counts.
        map.y_of(self.line)
            + f64::from(self.wrap_index) * map.line_height()
            + f64::from(self.offset_in_row)
    }

    /// Re-pins the anchor after `change` (a `desc()` of the committed change, applied to
    /// `old`, producing `new`): the anchor follows the start of its line, so lines inserted
    /// or removed above it leave the visible content where it was. O(log n).
    pub fn rebase(&mut self, old: &TextBuffer, new: &TextBuffer, change: &ChangeDesc) {
        let line = (self.line as usize).min(old.len_lines().saturating_sub(1));
        let at = old.line_to_byte(line);
        let mapped = change
            .map_pos(at, Bias::After, MapMode::Simple)
            .unwrap_or(0)
            .min(new.len_bytes());
        let moved = new.byte_to_line(mapped);
        if moved != self.line as usize {
            self.wrap_index = 0;
        }
        self.line = moved as u32;
    }
}
