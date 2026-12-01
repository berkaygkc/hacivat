//! The scope tree of one statement (SQL-RES-01; Task 21): one level per query block, with its
//! range variables, CTEs and the visibility matrix per dialect.
//!
//! **Stub (Task 1a):** an empty tree; nothing is self-contained.

use sql_dialect::DialectCtx;
use sql_syntax::ast::Stmt;

use crate::lookup::RelationLookup;

/// A query block's level in a [`ScopeTree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LevelId(pub u32);

/// The scopes of one statement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeTree {
    levels: u32,
}

impl ScopeTree {
    /// The number of levels (query blocks).
    pub fn level_count(&self) -> usize {
        self.levels as usize
    }
}

/// Whether a query block runs on its own (the subquery candidate, Task 28; R-M5-27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelfContained {
    Yes,
    /// It reads an outer range variable (correlated).
    Correlated,
    /// It reads a sibling CTE.
    NeedsCte,
    /// Not known: the caller runs the whole statement.
    Unknown,
}

/// The scopes of `stmt`.
pub fn build_scopes(stmt: &Stmt, d: &DialectCtx, look: &dyn RelationLookup) -> ScopeTree {
    let _ = (stmt, d, look);
    ScopeTree::default()
}

/// Whether `level` of `scopes` is self-contained.
pub fn is_self_contained(level: LevelId, scopes: &ScopeTree) -> SelfContained {
    let _ = (level, scopes);
    SelfContained::Unknown
}
