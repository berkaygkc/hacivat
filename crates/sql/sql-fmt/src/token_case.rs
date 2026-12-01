//! The token-level keyword-case normaliser (SQL-FMT-03; Task 29): reserved words only, ASCII
//! casing only, never after `AS`/`.` or before `.`/`(` where the dialect allows reserved
//! function names.
//!
//! **Stub (Task 1a):** no edits.

use sql_dialect::DialectCtx;
use sql_text::{TextEdit, TextRange};

use crate::options::KeywordCase;

/// The edits that recase the keywords of `text[range]` (one statement).
pub fn normalize_keywords(
    text: &str,
    range: TextRange,
    case: KeywordCase,
    ctx: &DialectCtx,
) -> Vec<TextEdit> {
    let _ = (text, range, case, ctx);
    Vec::new()
}
