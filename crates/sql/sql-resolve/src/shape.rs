//! `QueryShape` (P-1, M6 HV-RES-09 step 2; Task 21): the range variables and select items of
//! one `SELECT`, with `*` expanded through the catalog.
//!
//! **Stub (Task 1a):** always [`QueryShape::Unknown`].

use sql_catalog::CatalogView;
use sql_catalog::lookup::Lookup;
use sql_catalog::types::{Name, RelRef};
use sql_syntax::ast::Stmt;

use crate::scope::ScopeTree;

/// One FROM item of the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeVar {
    pub alias: Option<Name>,
    pub relation: Lookup<RelRef>,
}

/// A column of a range variable (an index into [`QueryShape::Select`]'s `range_vars`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnRef {
    pub range_var: usize,
    pub column: Name,
}

/// What a select item is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectItemKind {
    ColumnRef(ColumnRef),
    Expression,
    Aggregate,
    Star {
        range_var: Option<usize>,
        expanded: Lookup<Vec<ColumnRef>>,
    },
}

/// One select item and its output name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectItem {
    pub kind: SelectItemKind,
    pub output_name: Option<Name>,
}

/// The shape of a statement that is one `SELECT`, or `Unknown`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryShape {
    Select {
        range_vars: Vec<RangeVar>,
        items: Vec<SelectItem>,
    },
    Unknown,
}

/// The shape of `stmt`.
pub fn query_shape(stmt: &Stmt, scopes: &ScopeTree, cat: Option<&dyn CatalogView>) -> QueryShape {
    let _ = (stmt, scopes, cat);
    QueryShape::Unknown
}
