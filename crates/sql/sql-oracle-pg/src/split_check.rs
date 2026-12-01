//! libpg_query as the editor's boundary-refinement oracle for PostgreSQL (SPLIT-03 steps 4-5,
//! R-M5-30; Task 46): `split_with_parser` on the fragment and its pieces, at
//! [`crate::OraclePriority::Diagnostics`], coalesced per statement and dropped when stale.
//! Editor mode only: execution never reads it.
//!
//! **Stub (Task 1a):** answers `Unavailable`, so the provisional split stays.

use sql_split::refine::{FragmentOracle, FragmentVerdict};
use sql_text::TextRange;

/// Checks a PG fragment and its pieces with libpg_query.
#[derive(Debug, Default)]
pub struct PgSplitOracle;

impl FragmentOracle for PgSplitOracle {
    fn check(&self, fragment: &str, pieces: &[TextRange]) -> FragmentVerdict {
        let _ = (fragment, pieces);
        FragmentVerdict::Unavailable
    }
}
