//! The SQL formatter (SQL-FMT-01..03), salsa-free (R-M5-3).
//!
//! Owners: the Doc IR, printer, verification, keyword-case normaliser and minimal edits
//! (Task 29); the builders, alignment, comments, options and presets (Task 30).
//!
//! [`format_range`] (Task 30) formats PostgreSQL and MySQL/MariaDB statements through the
//! builders ([`build`]), the Doc IR ([`doc`]) and the printer ([`print`]); every formatted
//! statement passes verification ([`verify::check`]: whatever it cannot prove is refused, the
//! statement left verbatim with a [`SkipReason`]) and becomes minimal edits ([`edits`]). Other
//! dialects get the keyword-case normaliser ([`normalize_keywords`]). Options and presets:
//! [`options`], [`presets`] (R-M5-19); what formatting may change, result-column names in
//! MySQL/SQLite included (R-M5-70): [`options`].

mod align;
pub mod build;
mod comments;
// ## m5-t29: public for the builders (Task 30), the lint fixes (Task 31) and their tests.
pub mod doc;
pub mod edits;
pub mod options;
pub mod presets;
pub mod print;
pub mod token_case;
pub mod verify;

pub use build::{FormatResult, ParsedStmt, SkipReason, format_range};
pub use edits::verified_edits;
pub use options::{
    ClauseBreak, CommaStyle, FormatOptions, Indent, KeywordCase, LogicalOperatorStyle,
    MAX_MATRIX_CELLS, MAX_MATRIX_ROWS,
};
pub use presets::Preset;
pub use token_case::normalize_keywords;
pub use verify::{AllowedChanges, VerifyError};
