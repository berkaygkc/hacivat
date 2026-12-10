//! The salsa database, its inputs and the interned statement text (crate-private: no salsa type
//! leaves the crate, R-M5-5).
//!
//! Inputs and their durability (alg/11 SEM-01 :259-266):
//! - [`SourceFile`]: the text (LOW: every keystroke); the dialect, client flavor and the file's
//!   [`FileSettings`] handle (MEDIUM).
//! - [`CatalogSnapshot`]: one connection's catalog view (HIGH: a refresh). A text edit never
//!   re-validates a query that reads only HIGH inputs.
//! - [`SessionState`]: one connection's pinned session (search path, current database; MEDIUM).
//! - [`FileSettings`]: the file's connection, resolve mode, lint configuration and editor tier
//!   (MEDIUM).
//!
//! [`StmtText`] is interned by the whole `DialectCtx` (dialect, server version, lex modes) and
//! the text, so the same text under two dialects or versions is two statements.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use salsa::{Event, EventKind};
use sql_catalog::CatalogView;
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_lint::LintConfig;
use sql_parser::incremental::GreenCache;
use sql_parser::pool::DropOnPool;
use sql_resolve::{PinnedSession, ResolveMode};

use crate::{FileId, QueryEvent};

/// What every handle of one database shares: the green cache (R-M5-5: the worker's), the test
/// trace and the parse counters.
pub(crate) struct Shared {
    pub(crate) green: Arc<DropOnPool<GreenCache>>,
    pub(crate) tracing: AtomicBool,
    pub(crate) trace: Mutex<Vec<QueryEvent>>,
    pub(crate) cache_hits: AtomicU64,
    pub(crate) parsed: AtomicU64,
    // ## m5-t43-perf
    /// Each open file's last split document (`queries::split`'s side cache): the next
    /// revision's split applies the text's change to it (`SqlDocument::apply`, which answers
    /// what a document built from the new text does) instead of lexing and splitting the whole
    /// file again. Not an input: the answer is the same with or without it.
    pub(crate) docs: Mutex<HashMap<FileId, crate::queries::LastDoc>>,
}

impl Shared {
    /// At most this many trace events are kept (a test hook, never unbounded).
    const TRACE_LIMIT: usize = 200_000;

    pub(crate) fn record(&self, e: QueryEvent) {
        if self.tracing.load(Ordering::Relaxed) {
            let mut t = self.trace.lock().unwrap_or_else(PoisonError::into_inner);
            if t.len() < Self::TRACE_LIMIT {
                t.push(e);
            }
        }
    }

    fn on_event(&self, e: &Event) {
        if !self.tracing.load(Ordering::Relaxed) {
            return;
        }
        let ev = match &e.kind {
            EventKind::WillExecute { database_key } => {
                QueryEvent::Executed(query_name(&format!("{database_key:?}")))
            }
            EventKind::DidValidateMemoizedValue { database_key } => {
                QueryEvent::Validated(query_name(&format!("{database_key:?}")))
            }
            EventKind::DidSetCancellationFlag => QueryEvent::CancelFlag,
            _ => return,
        };
        self.record(ev);
    }
}

/// `resolve(Id(4c00))` → `resolve`.
fn query_name(key: &str) -> String {
    key.split('(').next().unwrap_or(key).to_owned()
}

/// The database trait every query reads.
#[salsa::db]
pub(crate) trait SemaDb: salsa::Database {
    fn shared(&self) -> &Shared;
}

/// The database: salsa's storage and the shared state. A clone is a reader snapshot (Task 1d
/// (i)): `Send`, not `Sync`.
#[salsa::db]
#[derive(Clone)]
pub(crate) struct Db {
    storage: salsa::Storage<Self>,
    shared: Arc<Shared>,
}

#[salsa::db]
impl salsa::Database for Db {}

#[salsa::db]
impl SemaDb for Db {
    fn shared(&self) -> &Shared {
        &self.shared
    }
}

impl Db {
    pub(crate) fn new(green: Arc<DropOnPool<GreenCache>>) -> Db {
        let shared = Arc::new(Shared {
            green,
            tracing: AtomicBool::new(false),
            trace: Mutex::new(Vec::new()),
            cache_hits: AtomicU64::new(0),
            parsed: AtomicU64::new(0),
            docs: Mutex::new(HashMap::new()),
        });
        let sink = shared.clone();
        let storage = salsa::Storage::new(Some(Box::new(move |e: Event| sink.on_event(&e))));
        Db { storage, shared }
    }
}

/// A connection's catalog view, as an input value (no equality: an input is replaced, never
/// compared; the queries that read it compare their own answers).
#[derive(Clone)]
pub(crate) struct CatalogRef(pub(crate) Arc<dyn CatalogView>);

impl std::fmt::Debug for CatalogRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CatalogRef")
            .field(&self.0.generation())
            .finish()
    }
}

/// One connection's catalog (HIGH).
#[salsa::input]
pub(crate) struct CatalogSnapshot {
    #[returns(clone)]
    pub(crate) view: CatalogRef,
}

/// One connection's pinned session (MEDIUM).
#[salsa::input]
pub(crate) struct SessionState {
    #[returns(clone)]
    pub(crate) session: PinnedSession,
}

/// A file's connection: its catalog and its session.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Connection {
    pub(crate) catalog: CatalogSnapshot,
    pub(crate) session: SessionState,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connection")
    }
}

/// A file's settings (MEDIUM).
#[salsa::input]
pub(crate) struct FileSettings {
    #[returns(copy)]
    pub(crate) connection: Option<Connection>,
    #[returns(copy)]
    pub(crate) mode: ResolveMode,
    #[returns(clone)]
    pub(crate) lint: Arc<LintConfig>,
    /// The editor put the document in its reduced tier (R-M5-16).
    #[returns(copy)]
    pub(crate) reduced_tier: bool,
}

/// A document: its text (LOW), its SQL context and settings (MEDIUM).
#[salsa::input]
pub(crate) struct SourceFile {
    #[returns(copy)]
    pub(crate) id: FileId,
    #[returns(clone)]
    pub(crate) text: Arc<str>,
    #[returns(copy)]
    pub(crate) dialect: DialectCtx,
    #[returns(copy)]
    pub(crate) flavor: ClientFlavor,
    #[returns(copy)]
    pub(crate) settings: FileSettings,
}

/// One statement's text under one SQL context (dialect, server version, lex modes): the key of
/// every context-free per-statement query (`parse`, `ast_shape`, `stmt_effects`, `safety`).
#[salsa::interned]
pub(crate) struct StmtText<'db> {
    #[returns(copy)]
    pub(crate) ctx: DialectCtx,
    #[returns(clone)]
    pub(crate) text: Arc<str>,
}

/// A statement's place in a file: the key of every context-dependent query. A tracked struct
/// that only `queries::slots` creates (## m5-t25-fr1, I1): when a file loses statements (an
/// edit, a close) the places past its end are deleted and **their memos are dropped with
/// them**. (Interned outside a query, as the first version did, a key is immortal and keeps its
/// memos forever.)
#[salsa::tracked]
pub(crate) struct StmtSlot<'db> {
    #[returns(copy)]
    pub(crate) file: SourceFile,
    #[returns(copy)]
    pub(crate) idx: u32,
}
