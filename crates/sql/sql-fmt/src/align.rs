//! The alignment pre-pass, the deciding half (SQL-FMT-01 step 5; Task 30). The printer
//! (`print.rs`, Task 29) measures: per alignment group it leaves out a row with a cell that
//! cannot print flat or is wider than `max_align_width` (40), pads each column to its widest
//! cell in display width, and aligns nothing when fewer than two rows are left. This module
//! decides what is aligned and when:
//!
//! - **The VALUES matrix** (`format.values_matrix`, R-M5-19 Default on): an `INSERT … VALUES`
//!   (or a `VALUES` statement) with 2 to [`MAX_MATRIX_ROWS`] rows puts each row on its own
//!   line, one cell per value (the value and its comma), so the values line up in columns. Above
//!   1,000 rows (FMT-13) or with one row there is no matrix: the rows are a list that breaks one
//!   row per line, unpadded, in linear time.
//! - **Column definitions** (`format.align_column_defs`): the cells of a `CREATE TABLE` column
//!   are its name, its type and the rest; table constraints are not cells. With two or more
//!   columns the list always breaks, one element per line (alg/13's test case aligns a short
//!   `CREATE TABLE` too).
//! - **Aliases** and **assignments** (`core.rs`): a select list's expression and alias, a `SET`
//!   list's target and `= value`.
//!
//! **"Rows that don't fit"** (this task's rule; the printer checks only flatness and the cap):
//! alignment applies only where its rows are on lines of their own: the matrix forces that, and
//! the other three print their aligned form only when the list is broken (an `IfBreak` on the
//! list's group), so a list that fits on one line is never padded. A row whose padded line
//! would pass the width simply overflows, as a long literal does (alg/13: overflow allowed);
//! a cell wider than 40 columns leaves its row out instead.

use sql_syntax::{SyntaxKind as K, SyntaxNode};

use crate::build::core::{Builder, El, Sep, elems, glued_originally, is_word_token};
use crate::doc::{AlignGroupId, DocId};
use crate::options::{MAX_MATRIX_CELLS, MAX_MATRIX_ROWS};

impl Builder<'_> {
    /// `VALUES (…), (…)` (module docs), with any clause after the rows on its own line.
    pub(crate) fn values(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let k = els
            .iter()
            .take_while(|e| e.is_tok(K::WORD))
            .count()
            .max(1)
            .min(els.len());
        let head = self.seq(&els[..k]);
        let rows_end = k + els[k..]
            .iter()
            .take_while(|e| matches!(e.kind(), K::VALUES_ROW | K::COMMA))
            .count();
        if rows_end == k {
            let rest = self.seq(&els[k..]);
            let g = if k < els.len() {
                self.gap(&els[k - 1], &els[k], Sep::Auto)
            } else {
                self.empty()
            };
            return self.doc.concat([head, g, rest]);
        }
        let rows = &els[k..rows_end];
        let count = rows.iter().filter(|e| e.kind() == K::VALUES_ROW).count();
        // MySQL keeps `VALUES(` glued as written (a word and its `(`): the first row cannot
        // start its own line, so no matrix there.
        let glued_first =
            self.mysql && glued_originally(&rows[0].first) && is_word_token(&els[k - 1].last);
        // ## m5-t30-fr1: the matrix is also off above MAX_MATRIX_CELLS values (1,000 rows of
        // 100 columns), so its cells (an alignment cell per value, measured and padded) stay a
        // bounded cost; such a statement is formatted as a plain list instead.
        let cells: usize = rows
            .iter()
            .filter_map(|e| e.node())
            .map(|r| {
                1 + r
                    .children_with_tokens()
                    .filter(|c| c.kind() == K::COMMA)
                    .count()
            })
            .sum();
        let matrix = self.opts.values_matrix
            && !glued_first
            && (2..=MAX_MATRIX_ROWS).contains(&count)
            && cells <= MAX_MATRIX_CELLS;
        let (first_sep, line) = if matrix {
            (Sep::HardLine, Sep::HardLine)
        } else {
            (self.body_sep(), Sep::Line)
        };
        let g = self.gap(&els[k - 1], &rows[0], first_sep);
        let gaps = self.list_gaps(rows, line);
        let ag = self.doc.align_group_id();
        let mut docs = Vec::with_capacity(rows.len());
        let mut row = 0u32;
        for e in rows {
            match e.node() {
                Some(r) if matrix && r.kind() == K::VALUES_ROW => {
                    let r = r.clone();
                    docs.push(self.matrix_row(&r, ag, row));
                    row += 1;
                }
                _ => docs.push(self.el(e)),
            }
        }
        let body = self.interleave(&gaps, &docs);
        let body = if matrix {
            let body = self.aligned_lead(body);
            self.doc.align_group(ag, body)
        } else {
            body
        };
        let inner = self.doc.concat([g, body]);
        let ind = self.doc.indent(inner);
        let mut parts = vec![head, ind];
        for i in rows_end..els.len() {
            let sep = if els[i].is_token() {
                Sep::Auto
            } else {
                Sep::Line
            };
            parts.push(self.gap(&els[i - 1], &els[i], sep));
            parts.push(self.el(&els[i]));
        }
        let all = self.doc.concat(parts);
        self.doc.group(all)
    }

    /// One row of the matrix: `(` cells `)`, a cell being a value and its comma.
    fn matrix_row(&mut self, r: &SyntaxNode, ag: AlignGroupId, row: u32) -> DocId {
        let els = elems(r);
        let n = els.len();
        let plain = plain_parens(&els);
        if !plain {
            return self.seq(&els);
        }
        let open = self.el(&els[0]);
        let mut parts = vec![open, self.gap(&els[0], &els[1], Sep::Glue)];
        let inner = &els[1..n - 1];
        let mut col = 0u16;
        let mut i = 0;
        while i < inner.len() {
            let value = self.el(&inner[i]);
            let content = if i + 1 < inner.len() {
                let g = self.gap(&inner[i], &inner[i + 1], Sep::Glue);
                let comma = self.el(&inner[i + 1]);
                self.doc.concat([value, g, comma])
            } else {
                value
            };
            parts.push(self.doc.align_cell(ag, row, col, content));
            col = col.saturating_add(1);
            if i + 2 < inner.len() {
                parts.push(self.gap(&inner[i + 1], &inner[i + 2], Sep::Space));
            }
            i += 2;
        }
        parts.push(self.gap(&inner[inner.len() - 1], &els[n - 1], Sep::Glue));
        parts.push(self.el(&els[n - 1]));
        self.doc.concat(parts)
    }

    /// `( column, …, constraint )` of `CREATE TABLE`: one element per line when it breaks; the
    /// columns' names, types and constraints aligned under `format.align_column_defs`.
    pub(crate) fn table_elements(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let len = els.len();
        if len < 3 || !els[0].is_tok(K::L_PAREN) || !els[len - 1].is_tok(K::R_PAREN) {
            return self.generic(n);
        }
        let inner = &els[1..len - 1];
        let columns = inner.iter().filter(|e| e.kind() == K::COLUMN_DEF).count();
        let align = self.opts.align_column_defs && columns >= 2;
        let gid = self.doc.group_id();
        let gaps = self.list_gaps(inner, Sep::Line);
        let ag = self.doc.align_group_id();
        let mut plain = Vec::new();
        let mut aligned = Vec::new();
        let mut row = 0u32;
        for e in inner {
            match e.node() {
                Some(c) if align && c.kind() == K::COLUMN_DEF => {
                    let c = c.clone();
                    let (p, a) = self.column_cells(&c, ag, row);
                    row += 1;
                    plain.push(p);
                    aligned.push(a);
                }
                _ => {
                    let d = self.el(e);
                    plain.push(d);
                    aligned.push(d);
                }
            }
        }
        let plain_doc = self.interleave(&gaps, &plain);
        let body = if align {
            // Aligned columns need one column per line: the list always breaks (alg/13:
            // `CREATE TABLE t (id int primary key, name text not null)` → aligned columns).
            let aligned_doc = self.interleave(&gaps, &aligned);
            let aligned_doc = self.aligned_lead(aligned_doc);
            let aligned_doc = self.doc.align_group(ag, aligned_doc);
            let bp = self.doc.break_parent();
            let aligned_doc = self.doc.concat([bp, aligned_doc]);
            self.doc.if_break(aligned_doc, plain_doc, Some(gid))
        } else {
            plain_doc
        };
        self.paren_span(&els, gid, Some(body))
    }

    /// A column definition as plain and as aligned cells (name, type, the rest).
    fn column_cells(&mut self, c: &SyntaxNode, ag: AlignGroupId, row: u32) -> (DocId, DocId) {
        let els = elems(c);
        // Cell boundaries: the name; the type (when there is one); everything after.
        let typed = els.get(1).is_some_and(|e| e.kind() == K::TYPE_REF);
        let at = if typed { 2 } else { 1 };
        let mut bounds: Vec<std::ops::Range<usize>> = Vec::with_capacity(3);
        bounds.push(0..1);
        if typed {
            bounds.push(1..2);
        }
        if at < els.len() {
            bounds.push(at..els.len());
        }
        let mut plain = Vec::new();
        let mut aligned = Vec::new();
        for (col, b) in bounds.iter().enumerate() {
            if b.start > 0 {
                let g = self.gap(&els[b.start - 1], &els[b.start], Sep::Auto);
                plain.push(g);
                aligned.push(g);
            }
            let d = self.seq(&els[b.clone()]);
            plain.push(d);
            let col = u16::try_from(col).unwrap_or(u16::MAX);
            aligned.push(self.doc.align_cell(ag, row, col, d));
        }
        (self.doc.concat(plain), self.doc.concat(aligned))
    }
}

/// Whether `els` is `( item (, item)* )`.
fn plain_parens(els: &[El]) -> bool {
    let n = els.len();
    n >= 3
        && (n - 2) % 2 == 1
        && els[0].is_tok(K::L_PAREN)
        && els[n - 1].is_tok(K::R_PAREN)
        && els[1..n - 1]
            .iter()
            .enumerate()
            .all(|(i, e)| e.is_tok(K::COMMA) == (i % 2 == 1))
}
