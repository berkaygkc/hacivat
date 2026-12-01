//! The salsa query graph (SQL-SEM-01; Task 25): inputs (`SourceFile` LOW, `CatalogSnapshot`
//! HIGH, `SessionState` MEDIUM, `FileSettings` MEDIUM; `StmtText` interned by dialect, modes and
//! text) and the tracked queries `split`, `parse` (through the shared `GreenCache`), `ast_shape`,
//! `stmt_effects`, `context_before`, `scopes`, `resolve`, `diagnostics`, `lint`, `safety`.
//!
//! One writer: the analysis host thread owns [`SqlDb`] (R-M5-5, spec §5.4). Readers run on the
//! parse pool over [`Analysis`] snapshots; an input write cancels them, and a cancelled read is
//! `Err(Cancelled)`. **No `salsa` type crosses this crate's public API** (0.x, wrapped).
//!
//! **Seam (Task 1a):** the types only. The handle and cancellation shape follow Task 1d (i)'s
//! verdict (`spike-m5-report.md`); until Task 25 an [`Analysis`] answers nothing.

use std::sync::Arc;

/// A document known to the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

/// A read was cancelled by a newer input write (or the host shutting down).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cancelled;

/// The database: the single writer, owned by the analysis host thread.
#[derive(Debug, Default)]
pub struct SqlDb {
    revision: u64,
}

impl SqlDb {
    /// An empty database.
    pub fn new() -> Self {
        SqlDb::default()
    }

    /// A snapshot for readers on other threads.
    pub fn analysis(&self) -> Analysis {
        Analysis {
            revision: self.revision,
            _snapshot: Arc::new(()),
        }
    }
}

/// A cancellable read snapshot of [`SqlDb`] (shape per Task 1d (i)).
#[derive(Debug, Clone)]
pub struct Analysis {
    revision: u64,
    _snapshot: Arc<()>,
}

impl Analysis {
    /// The database revision this snapshot reads.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}
