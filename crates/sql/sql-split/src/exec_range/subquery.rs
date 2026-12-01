//! The "smallest subquery or statement" candidate (SPLIT-04 subquery policies; Task 28).
//!
//! The real oracle walks the own tree and asks `sql_resolve::is_self_contained` (a CTE body that
//! needs a sibling CTE falls back to the statement, R-M5-27); it lives where both the parser and
//! the resolver are reachable (`sql-split` cannot depend on them: `sql-parser -> sql-split`).
//!
//! **Stub (Task 1a):** [`NoSubquery`] names no subquery, so Run keeps running the statement
//! (M3's behaviour; nothing new reaches Run before Task 28).

use sql_text::{TextRange, TextSize};

use super::SubqueryOracle;
use crate::{DocSnapshot, Stmt};

/// An oracle that never names a subquery: the statement is the candidate.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSubquery;

impl SubqueryOracle for NoSubquery {
    fn innermost_runnable_subquery(
        &self,
        doc: &DocSnapshot,
        stmt: &Stmt,
        caret: TextSize,
    ) -> Option<TextRange> {
        let _ = (doc, stmt, caret);
        None
    }
}
