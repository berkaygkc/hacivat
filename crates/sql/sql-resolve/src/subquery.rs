//! The subquery oracle for Run's "smallest subquery or statement" candidate (SPLIT-04 subquery
//! policies; Task 28; R-M5-43). It lives here because it needs both the own parser (to read the
//! statement's tree) and the resolver ([`crate::is_self_contained`]: a correlated subquery, or a
//! CTE body that reads a sibling CTE, falls back to the statement, R-M5-27); `sql-split` holds
//! only the trait (`sql-parser -> sql-split` rules out the reverse edge). The parse runs on the
//! parse pool (GC "Threading and stacks").
//!
//! **Stub (Task 1a):** names no subquery, so Run keeps running the statement (M3's behaviour;
//! nothing new reaches Run before Task 28).

use sql_split::exec_range::SubqueryOracle;
use sql_split::{DocSnapshot, Stmt};
use sql_text::{TextRange, TextSize};

/// The own-tree subquery oracle (Task 28).
#[derive(Debug, Clone, Copy, Default)]
pub struct TreeSubqueryOracle;

impl SubqueryOracle for TreeSubqueryOracle {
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
