//! Formatter options (SQL-FMT-01's `FormatOptions`, `alg/13` :617; Task 30). D-060:
//! format-on-save is off by default, a setting of the app, not of the formatter.
//!
//! `FormatOptions::default()` is R-M5-19's Default preset ([`crate::presets::Preset`]); the app
//! maps the `[format]` settings (`hacivat-settings`' `FormatSettings`: the preset, then each
//! option the user set) onto these fields. Numbers are validated where they are read
//! ([`FormatOptions::line_width`], [`FormatOptions::indent_style`],
//! [`FormatOptions::blank_lines`]): an out-of-range value is clamped to the nearest one the
//! settings accept, so no value can make the printer misbehave.
//!
//! **What formatting may change (R-M5-70).** Only white space, line breaks and the ASCII case of
//! keywords. MySQL, MariaDB and SQLite name an unaliased select expression after its text
//! (`SELECT a+1` returns a column named `a+1`, `SELECT a + 1` one named `a + 1`), so in those
//! dialects formatting can change result-column names; a client that reads columns by name
//! should alias them (`SELECT a + 1 AS total`). PostgreSQL names such columns `?column?`
//! whatever their spacing.

use crate::presets::Preset;
use crate::print::IndentStyle;

/// How keywords are cased (FMT-03; never locale casing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeywordCase {
    Upper,
    Lower,
    /// Leave keywords as written.
    Preserve,
}

/// One indentation unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Indent {
    /// This many spaces (the settings accept 2 and 4; 1 to 8 are printed, anything else is
    /// clamped).
    Spaces(u8),
    Tab,
}

/// Where the comma of a broken list goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommaStyle {
    /// `a,` at the end of the line.
    Trailing,
    /// `, a` at the start of the next line.
    Leading,
}

/// Where `AND`/`OR` go when a boolean chain breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogicalOperatorStyle {
    /// At the start of the line (`AND b`).
    Before,
    /// At the end of the line (`a AND`).
    After,
}

/// When a clause's body leaves the keyword's line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClauseBreak {
    /// Only when the clause does not fit on one line (Default, Aligned).
    Fit,
    /// Always: the keyword on its own line, the body indented below it, every statement broken
    /// (Compact: `alg/13` SQL-FMT-01's DBeaver-like `SELECT\n\t*\nFROM\n\tmytable`).
    Always,
}

/// The formatter's options (`alg/13` SQL-FMT-01 inputs; R-M5-19).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FormatOptions {
    /// The preset these options started from (informational: the fields below rule).
    pub preset: Preset,
    /// `format.line_width`: columns (clamped to 20..=1000).
    pub line_width: u16,
    /// `format.indent`.
    pub indent: Indent,
    /// `format.keyword_case`: parser-classified keywords (a word the parser read as a name is
    /// never re-cased).
    pub keyword_case: KeywordCase,
    /// `format.type_case`: keyword-spelled type names (`INT`, `VARCHAR` where the grammar reads
    /// them as keywords). Type names the grammar reads as names keep their case (v1 never
    /// re-cases a name).
    pub type_case: KeywordCase,
    /// `format.function_case`: keyword-spelled function names (`COALESCE`, `CAST`); other
    /// function names are names and keep their case.
    pub function_case: KeywordCase,
    /// `format.literal_case`: `NULL`, `TRUE`, `FALSE`; `None` follows [`Self::keyword_case`].
    pub literal_case: Option<KeywordCase>,
    /// `format.comma`.
    pub comma: CommaStyle,
    /// `format.logical_operator`.
    pub logical_operator: LogicalOperatorStyle,
    /// `format.align_aliases`: the aliases of a broken select list in one column.
    pub align_aliases: bool,
    /// `format.align_column_defs`: `CREATE TABLE` column names, types and constraints in
    /// columns.
    pub align_column_defs: bool,
    /// `format.align_assignments`: the `=` of a broken `SET` list in one column.
    pub align_assignments: bool,
    /// `format.values_matrix`: the rows of an `INSERT … VALUES` with two or more rows one per
    /// line, their values in columns (never above [`MAX_MATRIX_ROWS`] rows).
    pub values_matrix: bool,
    /// `format.blank_lines_between_statements`: 1 or 2 (clamped).
    pub blank_lines_between_statements: u8,
    /// `format.semicolon_newline`: a statement's `;` on a line of its own.
    pub semicolon_newline: bool,
    /// `format.final_newline`: a formatted text whose last statement is formatted ends with a
    /// line break after its terminator (only added where the text ends right there).
    pub final_newline: bool,
    /// When a clause body leaves the keyword's line (the presets' layout rule; no setting).
    pub clause_break: ClauseBreak,
    /// Cells wider than this are not aligned (`alg/13` step 5's `max_align_width`).
    pub max_align_width: u16,
}

/// The VALUES matrix is off above this many rows (`alg/13` SQL-FMT-01 step 5, FMT-13).
pub const MAX_MATRIX_ROWS: usize = 1000;

/// ## m5-t30-fr1: the VALUES matrix is off above this many values in all (a bounded alignment
/// cost; a matrix that wide is no longer readable either).
pub const MAX_MATRIX_CELLS: usize = 100_000;

impl Default for FormatOptions {
    fn default() -> Self {
        FormatOptions::preset(Preset::Default)
    }
}

impl FormatOptions {
    /// The line width, clamped to what the settings accept (20..=1000).
    pub fn line_width(&self) -> u16 {
        self.line_width.clamp(20, 1000)
    }

    /// The printer's indentation unit (spaces clamped to 1..=8).
    pub fn indent_style(&self) -> IndentStyle {
        match self.indent {
            Indent::Spaces(n) => IndentStyle::Spaces(n.clamp(1, 8)),
            Indent::Tab => IndentStyle::Tab,
        }
    }

    /// Blank lines between two formatted statements (1 or 2).
    pub fn blank_lines(&self) -> usize {
        usize::from(self.blank_lines_between_statements.clamp(1, 2))
    }
}
