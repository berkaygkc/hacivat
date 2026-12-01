//! Catalog overlays (SQL-RES-03 data; Task 5): `OverlayView` = `snapshot (M4's SnapshotView,
//! with its system layer) ⊕ session_delta ⊕ file_deltas[0..i]` over `rpds` maps keyed by
//! `IdentKey`, with tombstones for drops and `Unknown` namespace markers; `builtin` is only a
//! fallback layer (R-M5-33: no second system layer). Unqualified names resolve through
//! `CatalogView::search_path`, never through an order this crate invents. `MemCatalog` is the
//! in-memory catalog of tests and benches (`fixture`).
//!
//! **Stubs (Task 1a):** both views answer `Unknown(NotLoaded)` for every lookup, empty virtual
//! FKs and no row estimate (fail closed, GC "No silent weakening").

use std::sync::Arc;

use sql_ident::key::{IdentCtx, IdentKey};

use crate::delta::DdlDelta;
use crate::lookup::{Lookup, UnknownReason};
use crate::types::{
    ColumnInfo, FkEdge, FnSig, Name, RelInfo, RelRef, SchemaInfo, SettingInfo, TypeInfo,
};
use crate::view::CatalogView;

/// A view of `base` with the deltas of a session and of a file prefix applied on top.
pub struct OverlayView {
    base: Arc<dyn CatalogView>,
    deltas: Vec<Arc<DdlDelta>>,
}

impl OverlayView {
    /// `base` with `deltas` applied in order (session delta first, then the file's).
    pub fn new(base: Arc<dyn CatalogView>, deltas: Vec<Arc<DdlDelta>>) -> Self {
        OverlayView { base, deltas }
    }

    /// The deltas applied, in order.
    pub fn deltas(&self) -> &[Arc<DdlDelta>] {
        &self.deltas
    }
}

/// An in-memory catalog (tests, benches, the seed fixture).
#[derive(Debug, Clone)]
pub struct MemCatalog {
    ctx: IdentCtx,
    generation: u64,
}

impl MemCatalog {
    /// An empty catalog with `ctx` as its matching context.
    pub fn new(ctx: IdentCtx) -> Self {
        MemCatalog { ctx, generation: 0 }
    }
}

macro_rules! unknown_view {
    ($ty:ty) => {
        impl CatalogView for $ty {
            fn generation(&self) -> u64 {
                self.view_generation()
            }
            fn ident_ctx(&self) -> &IdentCtx {
                self.view_ctx()
            }
            fn schemas(&self) -> Lookup<Arc<[SchemaInfo]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn relation(&self, _: &IdentKey, _: &IdentKey) -> Lookup<RelInfo> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn relations(&self, _: &IdentKey) -> Lookup<Arc<[RelInfo]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn columns(&self, _: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn functions(&self, _: &IdentKey, _: &IdentKey) -> Lookup<Arc<[FnSig]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn functions_in(&self, _: &IdentKey) -> Lookup<Arc<[FnSig]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn types(&self, _: &IdentKey) -> Lookup<Arc<[TypeInfo]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn foreign_keys(&self, _: &RelRef) -> Lookup<Arc<[FkEdge]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn virtual_fks(&self, _: &RelRef) -> Arc<[FkEdge]> {
                Arc::from(Vec::new())
            }
            fn databases(&self) -> Lookup<Arc<[Name]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn settings(&self) -> Lookup<Arc<[SettingInfo]>> {
                Lookup::Unknown(UnknownReason::NotLoaded)
            }
            fn row_estimate(&self, _: &RelRef) -> Option<u64> {
                None
            }
        }
    };
}

impl OverlayView {
    fn view_ctx(&self) -> &IdentCtx {
        self.base.ident_ctx()
    }
    fn view_generation(&self) -> u64 {
        self.base.generation()
    }
}

impl MemCatalog {
    fn view_ctx(&self) -> &IdentCtx {
        &self.ctx
    }
    fn view_generation(&self) -> u64 {
        self.generation
    }
}

unknown_view!(OverlayView);
unknown_view!(MemCatalog);
