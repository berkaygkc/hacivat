//! The SQL formatter (SQL-FMT-01..03), salsa-free (R-M5-3).
//!
//! Owners: the Doc IR, printer, verification, keyword-case normaliser and minimal edits
//! (Task 29); the builders, alignment, comments, options and presets (Task 30).
//!
//! **Fail closed until Task 30 (F31):** [`format_range`] leaves every statement verbatim and
//! reports it skipped with `SkipReason::NotImplemented`. Task 29's parts work: the Doc IR
//! ([`doc`]), the printer ([`print`]), verification ([`verify::check`]: whatever it cannot
//! prove is refused), minimal edits ([`edits`]) and the keyword-case normaliser
//! ([`normalize_keywords`]).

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
pub use edits::{minimal_edits, verified_edits};
pub use options::{FormatOptions, KeywordCase};
pub use token_case::normalize_keywords;
pub use verify::{AllowedChanges, VerifyError};
