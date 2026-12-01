//! A statement's effects on later statements (Task 22): `SET search_path`, `USE`, `ATTACH`,
//! DDL deltas.
//!
//! **Stub (Task 1a):** every statement's effects are unknown, and folding effects yields an
//! unknown context.

use std::sync::Arc;

use sql_catalog::DdlDelta;
use sql_dialect::DialectCtx;
use sql_syntax::ast::Stmt;

use crate::context::{ResolveMode, StmtContext};

/// What one statement does to the context of later ones. No `Default`: an empty, known effect
/// set is a claim only Task 22's reading of a statement may make (fix round 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtEffects {
    /// The catalog changes.
    pub delta: DdlDelta,
    /// Whether the statement may have changed the context in a way nobody could read (a
    /// dynamic `SET`, an unknown statement): later lookups answer `Unknown`.
    pub unknown: bool,
}

/// The effects of `stmt`.
pub fn stmt_effects(stmt: &Stmt, d: &DialectCtx) -> StmtEffects {
    let _ = (stmt, d);
    StmtEffects {
        delta: DdlDelta::default(),
        unknown: true,
    }
}

/// The context before the next statement: `start` with `before`'s effects folded in under
/// `mode` (Playground ignores the file's own effects).
pub fn fold_effects(
    start: &StmtContext,
    before: &[Arc<StmtEffects>],
    mode: ResolveMode,
) -> StmtContext {
    let _ = (start, before, mode);
    StmtContext::unknown()
}
