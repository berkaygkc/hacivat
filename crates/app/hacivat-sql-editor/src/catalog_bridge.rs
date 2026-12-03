// ## m5-t01b-seams
//! The catalog bridge (Task 36): `Catalog::subscribe()` to catalog-snapshot writes into the
//! analysis host (`Published`, `NamespaceReplaced`; a lagged receiver re-reads `current()`).
//! (## m5-t36: written. A document without a binding still sees no catalog: every name is
//! `Unknown`, never guessed.)
// ## m5-t36-bridge
//!
//! **Only the subscription** (A-10, A-22): `SnapshotView` already implements
//! `sql_catalog::CatalogView`, so there is no adapter. On `bind` the host writes the catalog's
//! current snapshot as the connection's `CatalogSnapshot` (HIGH durability); then, on every turn
//! of the host loop, the bridge drains its receiver without waiting:
//! - `Published` and `NamespaceReplaced` write `current()` (salsa cancels the readers in flight,
//!   which the host issues again);
//! - `PendingConfirmation` writes nothing (a mass deletion held for the user is not a catalog
//!   change);
//! - `Lagged` (the channel's 64 events overflowed) re-reads `current()` and writes it, so a slow
//!   bridge never misses the newest generation.
//!
//! The bridge never blocks on I/O: it reads `current()` (lock-free) and builds a view. Loads are
//! enqueued by the view's [`LookupHooks`] (the introspection engine's `lookup_hooks()`, handed
//! with the binding): a reader that meets a listed namespace not loaded at a sufficient level
//! gets `Unknown` and the hook enqueues one load per namespace per generation (HV-MODEL-02 step
//! 5). Hooks sit on the base view, never on `sql-sema`'s overlay (ADR 0010 `m5-t05` note).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use hacivat_meta::search_path::SearchPath;
use hacivat_meta::snapshot::{Catalog, CatalogEvent, CatalogSnapshot};
use hacivat_meta::view::{LookupHooks, SnapshotView};
use sql_catalog::{CatalogView, EmptyCatalog};
use sql_sema::{ConnId, SqlDb};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::TryRecvError;

/// Where a connection's names come from.
#[derive(Clone)]
pub enum CatalogSource {
    /// M4's catalog of the connection's profile (through `CatalogHub`): its current snapshot,
    /// then every publish.
    Live {
        catalog: Arc<Catalog>,
        /// The engine's load hooks (`IntroHandle::lookup_hooks`), shared by every view of this
        /// catalog; `None`: unloaded namespaces stay `Unknown` and nothing is enqueued.
        hooks: Option<Arc<LookupHooks>>,
        /// The session's search path (`hacivat_meta::search_path`); `None`: the empty path
        /// (every unqualified name `Unknown`).
        search_path: Option<SearchPath>,
    },
    /// A fixed view (an offline catalog; tests).
    Fixed(Arc<dyn CatalogView>),
}

impl std::fmt::Debug for CatalogSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CatalogSource::Live { catalog, .. } => f.debug_tuple("Live").field(catalog).finish(),
            CatalogSource::Fixed(v) => f.debug_tuple("Fixed").field(&v.generation()).finish(),
        }
    }
}

impl CatalogSource {
    /// The catalog as a view: M4's snapshot through `SnapshotView` (no adapter).
    fn view_of(&self, current: Option<Arc<CatalogSnapshot>>) -> Arc<dyn CatalogView> {
        match (self, current) {
            (
                CatalogSource::Live {
                    hooks, search_path, ..
                },
                Some(snap),
            ) => {
                let mut v = SnapshotView::new(snap);
                if let Some(p) = search_path {
                    v = v.with_search_path(p.clone());
                }
                if let Some(h) = hooks {
                    v = v.with_hooks(h.clone());
                }
                Arc::new(v)
            }
            (CatalogSource::Fixed(v), _) => v.clone(),
            // `Live` always has a current snapshot.
            (CatalogSource::Live { .. }, None) => unreachable!("a live catalog has a snapshot"),
        }
    }

    fn current(&self) -> Option<Arc<CatalogSnapshot>> {
        match self {
            CatalogSource::Live { catalog, .. } => Some(catalog.current()),
            CatalogSource::Fixed(_) => None,
        }
    }
}

/// What the service reads of a bound connection (the status bar's catalog freshness): the
/// generation the host wrote last and when it saw it.
#[derive(Debug, Default)]
pub(crate) struct ConnState {
    pub generation: AtomicU64,
    /// When the bridge first wrote the current generation (`None`: nothing written yet).
    pub since: Mutex<Option<Instant>>,
    /// Writes the bridge made (tests).
    pub writes: AtomicU64,
    // ## m5-t36-fr1
    /// The subscription closed (the catalog was dropped): the status says `Failed` (Task 38
    /// binds again).
    pub closed: std::sync::atomic::AtomicBool,
}

impl ConnState {
    fn wrote(&self, generation: u64) {
        let old = self.generation.swap(generation, Ordering::Relaxed);
        let mut since = self.since.lock().unwrap_or_else(PoisonError::into_inner);
        if old != generation || since.is_none() {
            *since = Some(Instant::now());
        }
        self.writes.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn age_secs(&self) -> Option<u64> {
        let since = *self.since.lock().unwrap_or_else(PoisonError::into_inner);
        since.map(|t| t.elapsed().as_secs())
    }
}

/// One bound connection, on the host thread.
pub(crate) struct Bridge {
    conn: ConnId,
    source: CatalogSource,
    events: Option<Receiver<CatalogEvent>>,
    state: Arc<ConnState>,
    /// The identifier rules of the last view written (a release keeps them).
    ident: Option<sql_ident::key::IdentCtx>,
}

impl Bridge {
    /// Subscribes first, so no publish between the read of `current()` and the subscription is
    /// missed.
    pub(crate) fn new(conn: ConnId, source: CatalogSource, state: Arc<ConnState>) -> Bridge {
        let events = match &source {
            CatalogSource::Live { catalog, .. } => Some(catalog.subscribe()),
            CatalogSource::Fixed(_) => None,
        };
        Bridge {
            conn,
            source,
            events,
            state,
            ident: None,
        }
    }

    /// Writes the catalog's current snapshot (HIGH; an unchanged generation writes nothing).
    pub(crate) fn write_current(&mut self, db: &mut SqlDb) {
        let prepared = self.prepare();
        self.write(db, prepared);
    }

    // ## m5-t36-fr3 (minor 2): the view is read before the database is touched.
    /// The view to write and its generation (reads the catalog only).
    pub(crate) fn prepare(&mut self) -> (Arc<dyn CatalogView>, u64) {
        let view = self.source.view_of(self.source.current());
        let generation = view.generation();
        self.ident = Some(view.ident_ctx().clone());
        (view, generation)
    }

    /// Writes a prepared view (HIGH; an unchanged generation writes nothing).
    pub(crate) fn write(&mut self, db: &mut SqlDb, prepared: (Arc<dyn CatalogView>, u64)) {
        let (view, generation) = prepared;
        db.set_catalog(self.conn, view);
        self.state.wrote(generation);
    }

    /// Drains the events that arrived, without waiting; writes `current()` once if any asked
    /// for it.
    pub(crate) fn poll(&mut self, db: &mut SqlDb) {
        let Some(rx) = self.events.as_mut() else {
            return;
        };
        let mut write = false;
        loop {
            match rx.try_recv() {
                Ok(CatalogEvent::Published { .. } | CatalogEvent::NamespaceReplaced { .. }) => {
                    write = true;
                }
                // A held mass deletion changes nothing the catalog says.
                Ok(CatalogEvent::PendingConfirmation { .. }) => {}
                // The bridge missed events: the current snapshot is what counts.
                Err(TryRecvError::Lagged(_)) => write = true,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Closed) => {
                    self.events = None;
                    self.state.closed.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
        if write {
            self.write_current(db);
        }
    }

    // ## m5-t36-fr2 (1)
    /// The catalog panicked when it was written: the binding failed (its status says so) and
    /// the host holds it no more.
    pub(crate) fn fail(&mut self) {
        self.state.closed.store(true, Ordering::Relaxed);
        self.events = None;
    }

    /// The binding is gone: the connection's snapshot is replaced by an empty view (the trees
    /// and arenas it held are released; nothing resolves against it any more).
    pub(crate) fn release(&mut self, db: &mut SqlDb) {
        if let Some(ident) = self.ident.take() {
            db.set_catalog(self.conn, Arc::new(EmptyCatalog::new(ident)));
        }
        self.events = None;
    }
}
