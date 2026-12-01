//! Parser folds (Task 24).
//!
//! **Stub (Task 1a):** nothing; M3's statement and lexer folds stay.

use sql_parser::Parse;
use sql_text::TextRange;

/// What a fold candidate covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FoldCandidateKind {
    Subquery,
    CaseExpr,
    ColumnList,
    ValuesRows,
    Block,
}

/// One fold candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FoldCandidate {
    pub range: TextRange,
    pub kind: FoldCandidateKind,
}

/// The fold candidates of `p`.
pub fn folding_ranges(p: &Parse) -> Vec<FoldCandidate> {
    let _ = p;
    Vec::new()
}
