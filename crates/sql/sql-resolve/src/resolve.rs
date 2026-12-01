//! Layered tri-state name resolution (SQL-RES-01/03; Task 21).
//!
//! **Stub (Task 1a):** every name is `Unknown(NotLoaded)`, never `Missing` (only `Missing` may
//! produce a diagnostic).

use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::types::{Name, RelRef};
use sql_syntax::SyntaxNodePtr;

use crate::context::StmtContext;
use crate::scope::{LevelId, ScopeTree};

/// One part of a written name, with its quoting.
pub type NamePart = sql_ident::Ident;

/// What kind of object a name position expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NameKind {
    Relation,
    Column,
    Function,
    Schema,
    Database,
    Type,
}

/// What a name resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Resolved {
    Relation(RelRef),
    /// A CTE or derived table of the statement, by scope level and name.
    Local {
        level: LevelId,
        name: Name,
    },
    Column {
        rel: RelRef,
        column: Name,
    },
    /// A column of a CTE or derived table.
    LocalColumn {
        level: LevelId,
        column: Name,
    },
    Function {
        schema: Name,
        name: Name,
    },
    Schema(Name),
    Database(Name),
    Type {
        schema: Name,
        name: Name,
    },
}

/// Resolves `path` of `kind` at `at` against `scopes` and `ctx`.
pub fn resolve_name(
    path: &[NamePart],
    kind: NameKind,
    at: SyntaxNodePtr,
    scopes: &ScopeTree,
    ctx: &StmtContext,
) -> Lookup<Resolved> {
    let _ = (path, kind, at, scopes, ctx);
    Lookup::Unknown(UnknownReason::NotLoaded)
}
