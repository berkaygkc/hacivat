//! The salsa query graph (SQL-SEM-01; Task 25): inputs (`SourceFile` LOW, `CatalogSnapshot`
//! HIGH, `SessionState` MEDIUM, `FileSettings` MEDIUM; `StmtText` interned by dialect, modes and
//! text) and the tracked queries `split`, `parse` (through the shared `GreenCache`), `ast_shape`,
//! `stmt_effects`, `context_before`, `scopes`, `resolve`, `diagnostics`, `lint`, `safety`.
//!
//! One writer: the analysis host thread owns [`SqlDb`] (R-M5-5, spec §5.4). Readers run on the
//! parse pool over [`Analysis`] snapshots; an input write cancels them, and a cancelled read is
//! `Err(Cancelled)`. **No `salsa` type crosses this crate's public API** (0.x, wrapped).
//!
//! **Seam (Task 1a):** the types only, shaped by Task 1d (i)'s verdict: an [`Analysis`] is a
//! moved database clone (`Send`, not `Sync`), and [`Cancelled`] names salsa's three reasons.
//! Until Task 25 an [`Analysis`] answers nothing.

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::Arc;

/// A document known to the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

/// Why a read stopped (salsa's `Cancelled::{PendingWrite, Local, PropagatedPanic}`, Task 1d (i)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Cancelled {
    /// The host is writing an input (a newer edit, a catalog refresh): the result is stale.
    PendingWrite,
    /// The reader's own job was cancelled (a newer request of the same kind).
    Local,
    /// Another reader panicked inside a query this one waited on. The database is not poisoned
    /// (Task 1d (i)); the request yields an empty result, logged once (Task 36).
    PropagatedPanic,
}

/// The database: the single writer, owned by the analysis host thread. `Send` (it moves into the
/// host thread) and not `Sync`, like salsa's database (Task 1d (i)).
#[derive(Debug, Default)]
pub struct SqlDb {
    revision: u64,
    _not_sync: PhantomData<Cell<()>>,
}

impl SqlDb {
    /// An empty database.
    pub fn new() -> Self {
        SqlDb::default()
    }

    /// A snapshot for one reader job (R-M5-5 rules 1-4, ADR 0010): moved into the job on the
    /// parse pool and dropped when the job ends; the host never writes while it holds one.
    pub fn analysis(&self) -> Analysis {
        Analysis {
            revision: self.revision,
            _snapshot: Arc::new(()),
            _not_sync: PhantomData,
        }
    }
}

/// A cancellable read snapshot of [`SqlDb`]: a moved clone of the database (Task 1d (i)).
/// `Send` (it moves into a pool job) and **not `Sync`** (salsa's clone is not: never share a
/// `&Analysis` between threads), and not `Clone` (one snapshot per job, rule 1).
#[derive(Debug)]
pub struct Analysis {
    revision: u64,
    _snapshot: Arc<()>,
    _not_sync: PhantomData<Cell<()>>,
}

impl Analysis {
    /// The database revision this snapshot reads.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}
