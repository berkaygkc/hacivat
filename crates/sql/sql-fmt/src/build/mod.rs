//! The Doc builders per dialect (Task 30) and the range entry.
//!
//! **Stub (Task 1a):** [`format_range`] leaves every statement in `range` verbatim and skips it
//! with `NotImplemented`.

use sql_dialect::DialectCtx;
use sql_parser::Parse;
use sql_text::{TextEdit, TextRange};

use crate::options::FormatOptions;

pub mod mysql;
pub mod pg;

/// One statement of the text and its parse.
#[derive(Debug, Clone, Copy)]
pub struct ParsedStmt<'a> {
    pub range: TextRange,
    pub parse: &'a Parse,
}

/// Why a statement was left verbatim (the enumerated list R-M5-29 counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SkipReason {
    NotImplemented,
    /// The statement has parse errors.
    ParseError,
    /// The formatted text failed verification.
    VerifyFailed,
    /// A construct the builder does not format (`UNKNOWN_STMT`, an opaque clause).
    Unsupported,
    /// The PG oracle was not available for the fingerprint check.
    OracleUnavailable,
}

/// The edits that format `range`, and the statements left verbatim. No `Default`: "no edit and
/// nothing skipped" says every statement was formatted (fix round 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatResult {
    pub edits: Vec<TextEdit>,
    pub skipped: Vec<(TextRange, SkipReason)>,
}

/// Formats the statements of `stmts` that `range` touches.
pub fn format_range(
    text: &str,
    stmts: &[ParsedStmt<'_>],
    range: TextRange,
    opts: &FormatOptions,
    ctx: &DialectCtx,
) -> FormatResult {
    let _ = (text, opts, ctx);
    FormatResult {
        edits: Vec::new(),
        skipped: stmts
            .iter()
            .filter(|s| s.range.intersect(range).is_some())
            .map(|s| (s.range, SkipReason::NotImplemented))
            .collect(),
    }
}
