//! Diagnostics aggregation (Task 35): parse errors, libpg_query's first error, resolution and
//! lint, per statement.
//!
//! **Stub (Task 1a):** nothing.

use sql_sema::{Analysis, Cancelled, FileId};
use sql_syntax::Diag;
use sql_text::TextRange;

/// The diagnostics of `file` inside `range`.
pub fn diagnostics(a: &Analysis, file: FileId, range: TextRange) -> Result<Vec<Diag>, Cancelled> {
    let _ = (a, file, range);
    Ok(Vec::new())
}
