//! The lint engine (Task 31).
//!
//! **Stub (Task 1a):** reports nothing.

use sql_catalog::CatalogView;
use sql_dialect::DialectCtx;
use sql_parser::Parse;
use sql_resolve::{ScopeTree, StmtContext};
use sql_syntax::Diag;
use sql_syntax::ast::Stmt;

use crate::config::LintConfig;

/// What a rule reads about one statement.
pub struct LintCtx<'a> {
    pub dialect: &'a DialectCtx,
    pub parse: &'a Parse,
    pub scopes: &'a ScopeTree,
    pub context: &'a StmtContext,
    pub catalog: Option<&'a dyn CatalogView>,
}

/// The lint diagnostics of `stmt`.
pub fn lint_statement(stmt: &Stmt, cx: &LintCtx<'_>, cfg: &LintConfig) -> Vec<Diag> {
    let _ = (stmt, cx, cfg);
    Vec::new()
}
