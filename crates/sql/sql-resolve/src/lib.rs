//! SQL name resolution as pure functions (SQL-RES-01..05, SEM-02; M5 Task 1a seams).
//!
//! - Scopes and lookup (Task 21: `scope`, `resolve`, `lookup`, `shape`): [`build_scopes`],
//!   [`resolve_name`], [`query_shape`] (M6, P-1), [`is_self_contained`] and the
//!   [`subquery::TreeSubqueryOracle`] (Task 28, R-M5-43).
//! - Effects and modes (Task 22: `effects`, `context`, `touched`, `facade`): [`stmt_effects`],
//!   [`fold_effects`] under a [`ResolveMode`], [`touched_objects`] and the salsa-free facade
//!   [`touched_objects_for_text`] (M8, P-4).
//!
//! **Fail closed.** Task 21 resolves through scopes and the catalog layers, and anything
//! uncertain is `Unknown`, never a wrong `Found` or `Missing` (the classifier, lint and
//! completion rely on it). Task 22 reads a statement's effects from its tree, and whatever it
//! cannot read is unknown (later lookups stay `Unknown`, never `Missing`); touched objects are
//! incomplete, never empty, wherever the tree cannot vouch for the list, and the facade never
//! lets a text's own statements steer resolution (ADR 0010 `## m5-t22`, `-fr1`, `-fr2`).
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
// ## m5-t33a (named exception): what a position sees, for completion (SQL-COMPL-01 step 9).
pub mod visible;

pub use context::{PinnedSession, ResolveMode, StmtContext};
pub use effects::{
    SessionOp, StmtEffects, TxnOp, client_command_effects, fold_effects, overlay_view,
    stmt_effects, stmt_effects_in,
};
// ## m5-t25 (named exception): the Script fold one statement at a time (`sql-sema`).
pub use effects::ScriptFold;
pub use facade::{TouchedError, touched_objects_for_text};
pub use lookup::{CatalogLookup, FnHit, NoCatalog, RelHit, RelationLookup};
pub use resolve::{NameKind, NamePart, Resolution, Resolved, SourceLayer, resolve_name};
// ## m5-t39: the DML target columns, resolved (hover).
pub use resolve::target_columns;
pub use scope::{LevelId, ScopeTree, SelfContained, build_scopes, is_self_contained};
pub use shape::{ColumnRef, QueryShape, RangeVar, SelectItem, SelectItemKind, query_shape};
pub use touched::{
    ColumnRole, Incomplete, IncompleteWhy, TouchedAccess, TouchedColumn, TouchedKind,
    TouchedObject, TouchedObjects, cte_references, touched_objects,
};
