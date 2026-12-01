//! The SQL formatter (SQL-FMT-01..03), salsa-free (R-M5-3).
//!
//! Owners: the Doc IR, printer, verification, keyword-case normaliser and minimal edits
//! (Task 29); the builders, alignment, comments, options and presets (Task 30).
//!
//! **Fail closed until then (F31):** [`format_range`] leaves every statement verbatim and
//! reports it skipped with `SkipReason::NotImplemented`; [`verify::check`] rejects every
//! change; [`normalize_keywords`] changes nothing.

mod align;
pub mod build;
mod comments;
mod doc;
mod edits;
pub mod options;
pub mod presets;
mod print;
pub mod token_case;
pub mod verify;

pub use build::{FormatResult, ParsedStmt, SkipReason, format_range};
pub use options::{FormatOptions, KeywordCase};
pub use token_case::normalize_keywords;
pub use verify::{AllowedChanges, VerifyError};
