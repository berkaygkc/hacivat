//! Editor boundary refinement (SPLIT-03 steps 4-5, R-M5-30; Task 46).
//!
//! The input is the editor-mode items `recover::editor` produces. For a run of heuristic
//! boundaries, the oracle checks the whole fragment and its pieces: "the whole fails and every
//! piece parses" keeps the split; "the whole parses" merges it back (`WITH …` / `INSERT INTO t` /
//! `EXPLAIN` followed by a blank line and `SELECT`). PG asks libpg_query
//! (`sql_oracle_pg::split_check::PgSplitOracle`, diagnostics priority); MySQL, MariaDB and
//! SQLite ask the own Strict parser (`sql_parser::split_check::OwnStrictOracle`, on the pool).
//! Results replace the provisional split only if the document version is unchanged.
//!
//! **Execution mode never reads this** (SPLIT-03 step 6): Run, the preview and D-011 are
//! unchanged by it.
//!
//! **Stub (Task 1a):** [`refine`] returns the items unchanged.

use sql_text::TextRange;

use crate::Item;

/// What an oracle says about a fragment that heuristic boundaries cut into pieces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FragmentVerdict {
    /// The fragment parses as one statement: merge the pieces back.
    WholeParses,
    /// The whole fails and every piece parses: keep the split.
    WholeFailsPiecesParse,
    /// Neither: keep the provisional split (still uncertain).
    Neither,
    /// The oracle could not answer (busy, too deep, not implemented): keep the provisional
    /// split.
    Unavailable,
}

/// A parser that judges fragments for refinement.
pub trait FragmentOracle {
    /// Judges `fragment` and its `pieces` (ranges relative to `fragment`).
    fn check(&self, fragment: &str, pieces: &[TextRange]) -> FragmentVerdict;
}

/// The refined editor items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refined {
    pub items: Vec<Item>,
    /// Whether any boundary changed.
    pub changed: bool,
}

/// Refines the heuristic boundaries of `items` (editor mode) over `text` with `oracle`.
pub fn refine(items: &[Item], text: &str, oracle: &dyn FragmentOracle) -> Refined {
    let _ = (text, oracle);
    Refined {
        items: items.to_vec(),
        changed: false,
    }
}
