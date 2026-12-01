//! The SQL-facing catalog view (R-M4-27): the `CatalogView` trait M5's completion and analysis
//! call, the tri-state `Lookup`, and its payload types. `hacivat-meta` implements it
//! (`SnapshotView`, Task 26); [`EmptyCatalog`] is the fail-closed view.
//!
//! Core layer, `crates/sql`: no runtime, no `hacivat-l10n`, no core crate.

pub mod empty;
pub mod lookup;
pub mod types;
pub mod view;

pub use empty::EmptyCatalog;
pub use lookup::{Lookup, MissingReason, UnknownReason};
pub use types::{
    ArgMode, ColumnInfo, FkEdge, FnArg, FnKind, FnSig, GeneratedKind, IdentityKind, Name, RelInfo,
    RelKind, RelRef, SchemaInfo, SettingInfo, TypeInfo, TypeKind, Volatility,
};
pub use view::{CatalogView, SearchPathEntry};

// ## m5-t01a-seams (named exception in M4's crate): M5's overlays, `DdlDelta` (X-5), the
// built-ins fallback layer and the seed fixture (Task 5 and Task 34 fill them; fail-closed
// stubs until then).
pub mod builtin;
pub mod delta;
pub mod fixture;
pub mod overlay;

pub use builtin::BuiltinLayer;
pub use delta::{CatOp, DdlDelta, ObjDef, ObjKind, ObjRef};
pub use fixture::FixtureError;
pub use overlay::{MemCatalog, OverlayView};
