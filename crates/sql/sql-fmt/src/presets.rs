//! Formatter presets (R-M5-19; Task 30): Default, Compact, Aligned.
//!
//! - **Default** (the PO's ruling): keywords UPPER, identifiers as written (the only v1
//!   option), a 4-space indent, width 100, trailing commas, `AND`/`OR` at the start of the
//!   line, one blank line between statements, the VALUES matrix on (≤ 1,000 rows),
//!   format-on-save off (D-060, an app setting).
//! - **Compact** (`alg/13` SQL-FMT-01: DBeaver-like flat keywords, `select * from mytable;` →
//!   `SELECT\n\t*\nFROM\n\tmytable;`): every clause keyword on its own line, its body indented
//!   one tab below it; otherwise Default.
//! - **Aligned**: Default with the aliases of a select list, the column definitions of a
//!   `CREATE TABLE` and the `=` of a `SET` list aligned in columns (the last is this task's
//!   reading of "aligned", ADR 0010 `## m5-t30`).
//!
//! `format.final_newline` is off in every preset: a range format never adds text after the
//! last statement unless asked (FMT-09's exact output has none).
//!
//! Type, function and literal case: type and function names keep their case in every preset
//! (the grammar reads most of them as names, which v1 never re-cases, so re-casing only the
//! keyword-spelled ones would mix cases); `NULL`, `TRUE` and `FALSE` follow the keyword case.

use crate::options::{
    ClauseBreak, CommaStyle, FormatOptions, Indent, KeywordCase, LogicalOperatorStyle,
};

/// A formatter preset (`format.preset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Preset {
    #[default]
    Default,
    Compact,
    Aligned,
}

impl FormatOptions {
    /// The options of `preset`.
    pub fn preset(preset: Preset) -> FormatOptions {
        let default = FormatOptions {
            preset,
            line_width: 100,
            indent: Indent::Spaces(4),
            keyword_case: KeywordCase::Upper,
            type_case: KeywordCase::Preserve,
            function_case: KeywordCase::Preserve,
            literal_case: None,
            comma: CommaStyle::Trailing,
            logical_operator: LogicalOperatorStyle::Before,
            align_aliases: false,
            align_column_defs: false,
            align_assignments: false,
            values_matrix: true,
            blank_lines_between_statements: 1,
            semicolon_newline: false,
            final_newline: false,
            clause_break: ClauseBreak::Fit,
            max_align_width: 40,
        };
        match preset {
            Preset::Default => default,
            Preset::Compact => FormatOptions {
                indent: Indent::Tab,
                clause_break: ClauseBreak::Always,
                ..default
            },
            Preset::Aligned => FormatOptions {
                align_aliases: true,
                align_column_defs: true,
                align_assignments: true,
                ..default
            },
        }
    }
}
