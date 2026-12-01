//! The own Strict parser as the editor's boundary-refinement oracle for MySQL, MariaDB and
//! SQLite (SPLIT-03 steps 4-5, R-M5-30; Task 46). Editor mode only: execution never reads it.
//!
//! **Stub (Task 1a):** answers `Unavailable`, so `sql_split::refine::refine` keeps the
//! provisional split.

use sql_split::refine::{FragmentOracle, FragmentVerdict};
use sql_text::TextRange;

/// Checks a fragment and its pieces with the own Strict parser (on the parse pool).
#[derive(Debug, Default)]
pub struct OwnStrictOracle;

impl FragmentOracle for OwnStrictOracle {
    fn check(&self, fragment: &str, pieces: &[TextRange]) -> FragmentVerdict {
        let _ = (fragment, pieces);
        FragmentVerdict::Unavailable
    }
}
