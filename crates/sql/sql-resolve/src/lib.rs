//! SQL name resolution as pure functions (SQL-RES-01..05, SEM-02; M5 Task 1a seams).
//!
//! - Scopes and lookup (Task 21: `scope`, `resolve`, `lookup`, `shape`): [`build_scopes`],
//!   [`resolve_name`], [`query_shape`] (M6, P-1), [`is_self_contained`] and the
//!   [`subquery::TreeSubqueryOracle`] (Task 28, R-M5-43).
//! - Effects and modes (Task 22: `effects`, `context`, `touched`, `facade`): [`stmt_effects`],
//!   [`fold_effects`] under a [`ResolveMode`], [`touched_objects`] and the salsa-free facade
//!   [`touched_objects_for_text`] (M8, P-4).
//!
//! **Fail closed until Tasks 21 and 22 (F31):** every lookup is `Unknown`, `query_shape` is
//! `QueryShape::Unknown`, a statement's effects are unknown (so later lookups stay `Unknown`, never
//! `Missing`), `is_self_contained` is `Unknown` (the subquery candidate falls back to the
//! statement), and `touched_objects_for_text` is `Err(TouchedError::NotImplemented)`.
//!
//! Salsa-free (`sql-sema` wraps it), tokio-free, l10n-free. Never depends on `sql-safety`
//! (`ResolveBelowSafety`, R-M5-32).

mod context;
mod effects;
mod facade;
mod lookup;
mod resolve;
mod scope;
mod shape;
// ## m5-t01a fix round 1 (R-M5-43): the subquery oracle (Task 28; fail-closed stub).
pub mod subquery;
mod touched;

pub use context::{PinnedSession, ResolveMode, StmtContext};
pub use effects::{
    SessionOp, StmtEffects, TxnOp, client_command_effects, fold_effects, overlay_view,
    stmt_effects, stmt_effects_in,
};
pub use facade::{TouchedError, touched_objects_for_text};
pub use lookup::RelationLookup;
pub use resolve::{NameKind, NamePart, Resolved, resolve_name};
pub use scope::{LevelId, ScopeTree, SelfContained, build_scopes, is_self_contained};
pub use shape::{ColumnRef, QueryShape, RangeVar, SelectItem, SelectItemKind, query_shape};
pub use touched::{
    ColumnRole, Incomplete, IncompleteWhy, TouchedAccess, TouchedColumn, TouchedKind,
    TouchedObject, TouchedObjects, cte_references, touched_objects,
};
