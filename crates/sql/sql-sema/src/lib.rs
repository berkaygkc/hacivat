//! The salsa query graph (SQL-SEM-01; Task 25): inputs (`SourceFile` LOW, `CatalogSnapshot`
//! HIGH, `SessionState` MEDIUM, `FileSettings` MEDIUM; `StmtText` interned by dialect, modes and
//! text) and the tracked queries `split`, `split_shape`, `parse` (through the shared
//! `GreenCache`), `ast_shape`, `stmt_effects`, `contexts` (every `context_before`), `scopes`,
//! `resolve`, `diagnostics`, `lint`, `safety` (ADR 0010 `## m5-t25`).
//!
//! One writer: the analysis host thread owns [`SqlDb`] (R-M5-5, spec §5.4). Readers run on the
//! parse pool over [`Analysis`] snapshots; an input write cancels them, and a cancelled read is
//! `Err(Cancelled)`. **No `salsa` type crosses this crate's public API** (0.x, wrapped).
//!
//! **Snapshot rules (Task 1d (i), ADR 0010 `## m5-t01a`).**
//! 1. An [`Analysis`] is a moved clone of the database: one per reader job, dropped when the job
//!    ends or is cancelled. It is `Send`, not `Sync`, not `Clone`.
//! 2. **A write blocks until every `Analysis` is dropped** (salsa cancels them first). The host
//!    thread therefore never holds one while it writes: a clone on the writing thread deadlocks.
//! 3. Long steps inside queries check for cancellation (every statement of a pass, every 256
//!    units of an effects fold or names of a resolution). One statement's parse is not
//!    interruptible; `Limits::EDITOR` bounds it.
//! 4. A reader whose query is cancelled gets `Err(Cancelled)`; a query that panics re-raises
//!    its panic in the reader that ran it (the pool job catches it, `PoolError::JobPanicked`),
//!    readers that waited on it get `Err(Cancelled::PropagatedPanic)`, and the database is not
//!    poisoned.
//!
//! **Stacks (R-M5-25).** Queries parse and walk trees, and dropping a database drops trees: the
//! host writes and drops [`SqlDb`] on its big-stack thread, readers run on the parse pool.
//!
//! **Large files (R-M5-16, R-M5-82).** [`Analysis::is_large`] is the editor's reduced tier,
//! more than 4 MiB, or more than 16,000 statements (R-M5-82: the memory budget). Readers then
//! ask for the viewport's and the caret's statements only, and a Script context reads no unit
//! before the statement (every lookup that could depend on one is `Unknown`).

mod db;
mod queries;
mod shape;

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use salsa::{Durability, Setter};
use sql_catalog::lookup::Lookup;
use sql_catalog::{CatalogView, OverlayView};
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_lint::LintConfig;
use sql_parser::Parse;
use sql_parser::incremental::GreenCache;
use sql_parser::pool::DropOnPool;
use sql_resolve::{NameKind, PinnedSession, Resolution, ResolveMode, ScopeTree, StmtContext};
use sql_safety::SafetyReport;
use sql_syntax::{Diag, SyntaxNode};
use sql_text::{TextRange, TextSize};

use crate::db::{
    CatalogRef, CatalogSnapshot, Connection, Db, FileSettings, SessionState, SourceFile,
};

/// A document known to the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub u32);

/// A connection known to the database (its catalog and its session).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnId(pub u32);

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

/// How a file is analysed: its connection, its resolve mode (D-055), its lint configuration and
/// whether the editor put it in its reduced tier (R-M5-16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileConfig {
    /// The connection whose catalog and session the file resolves against (`None`: no catalog,
    /// every catalog name is `Unknown`).
    pub connection: Option<ConnId>,
    pub mode: ResolveMode,
    pub lint: Arc<LintConfig>,
    pub reduced_tier: bool,
}

impl Default for FileConfig {
    /// No connection, Playground (a console's mode), the default lint levels, the full tier.
    fn default() -> Self {
        FileConfig {
            connection: None,
            mode: ResolveMode::Playground,
            lint: Arc::new(LintConfig::default()),
            reduced_tier: false,
        }
    }
}

/// What one name of a statement resolved to (SQL-RES-03), at its place in the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameAt {
    /// The written name's range (the `QUALIFIED_NAME`), in document offsets.
    pub range: TextRange,
    pub kind: NameKind,
    pub resolution: Lookup<Resolution>,
}

// ## m5-t33a-fr1 (named exception: Task 25's file)
/// What a piece of a file's editor-mode split that is not a statement's strict text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SegmentKind {
    /// A statement's terminator (`;`, a client delimiter, psql `\g`) or a lone `;`.
    Terminator,
    /// psql `COPY … FROM STDIN` data rows, through their `\.` line.
    CopyData,
    /// A client command (psql `\set`, `\copy … from stdin` with its rows, mysql `DELIMITER`,
    /// sqlite3 `.mode`, …), to the end of its line.
    Client,
}

/// One piece of a file's editor-mode split that is not a statement's strict text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Segment {
    pub range: TextRange,
    pub kind: SegmentKind,
}

/// One statement's parse, at its place in the document.
#[derive(Debug, Clone)]
pub struct StmtParse {
    /// The statement's strict range in the document (the text parsed).
    pub range: TextRange,
    /// The Tolerant parse; its tree and errors are relative to `range.start()`.
    pub parse: Arc<Parse>,
}

impl StmtParse {
    /// The parse's root (`SOURCE_FILE`) at offset 0 (statement-relative).
    pub fn root(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.parse.green.clone())
    }
}

/// A file's inputs, and the connection its configuration asked for (it may not be known yet).
#[derive(Clone, Copy)]
struct FileInputs {
    file: SourceFile,
    settings: FileSettings,
    conn: Option<ConnId>,
}

/// The database: the single writer, owned by the analysis host thread. `Send` (it moves into the
/// host thread) and not `Sync`, like salsa's database (Task 1d (i)).
pub struct SqlDb {
    db: Db,
    files: Arc<HashMap<FileId, FileInputs>>,
    connections: HashMap<ConnId, Connection>,
    /// Sessions set before their connection's catalog.
    pending_sessions: HashMap<ConnId, PinnedSession>,
    /// The inputs of closed files, emptied, for the next `open` (## m5-t25-fr1, I1): salsa
    /// cannot delete an input, so a closed file's inputs are reused instead of piling up.
    free: Vec<FileInputs>,
    revision: u64,
}

impl std::fmt::Debug for SqlDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlDb")
            .field("files", &self.files.len())
            .field("connections", &self.connections.len())
            .field("revision", &self.revision)
            .finish()
    }
}

impl Default for SqlDb {
    fn default() -> Self {
        SqlDb::new()
    }
}

impl SqlDb {
    /// An empty database with its own green cache.
    pub fn new() -> Self {
        SqlDb::with_green_cache(Arc::new(DropOnPool::without_pool(GreenCache::default())))
    }

    /// An empty database whose `parse` reads and fills `green`: the service's cache, shared with
    /// the M3 worker's `DocSyntax` (R-M5-5, ADR 0010 `## m5-t18` carry), so a statement is
    /// parsed once.
    pub fn with_green_cache(green: Arc<DropOnPool<GreenCache>>) -> Self {
        SqlDb {
            db: Db::new(green),
            files: Arc::new(HashMap::new()),
            connections: HashMap::new(),
            pending_sessions: HashMap::new(),
            free: Vec::new(),
            revision: 0,
        }
    }

    /// A snapshot for one reader job (R-M5-5 rules 1-4, ADR 0010): moved into the job on the
    /// parse pool and dropped when the job ends; the host never writes while it holds one.
    pub fn analysis(&self) -> Analysis {
        Analysis {
            db: self.db.clone(),
            files: self.files.clone(),
            revision: self.revision,
        }
    }

    /// How many input values this database has written (one per changed input field; creating
    /// an input is not a write): a snapshot's results are for the count it was taken at, and a
    /// write that changes nothing does not count.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn bump(&mut self) {
        self.revision += 1;
    }

    // --- Connections ------------------------------------------------------------------------

    /// Sets the catalog of `conn` (HIGH durability: a text edit never re-validates what only it
    /// feeds). A view with the generation and identifier context of the current one is the
    /// same snapshot: nothing is written, no reader is cancelled, the revision stays. A newer
    /// generation is written (and cancels readers); queries whose answers did not change
    /// backdate.
    pub fn set_catalog(&mut self, conn: ConnId, view: Arc<dyn CatalogView>) {
        match self.connections.get(&conn).copied() {
            None => {
                let catalog = CatalogSnapshot::builder(CatalogRef(view))
                    .view_durability(Durability::HIGH)
                    .new(&self.db);
                let pinned = self
                    .pending_sessions
                    .remove(&conn)
                    .unwrap_or_else(PinnedSession::unknown);
                let session = SessionState::builder(pinned)
                    .session_durability(Durability::MEDIUM)
                    .new(&self.db);
                let c = Connection { catalog, session };
                self.connections.insert(conn, c);
                // Files configured with this connection before its catalog was known.
                let waiting: Vec<FileSettings> = self
                    .files
                    .values()
                    .filter(|f| f.conn == Some(conn))
                    .map(|f| f.settings)
                    .collect();
                for s in waiting {
                    s.set_connection(&mut self.db).to(Some(c));
                    self.bump();
                }
            }
            Some(c) => {
                let old = c.catalog.view(&self.db).0;
                let same = Arc::ptr_eq(&old, &view)
                    || (old.generation() == view.generation()
                        && old.ident_ctx() == view.ident_ctx());
                drop(old);
                if !same {
                    c.catalog
                        .set_view(&mut self.db)
                        .with_durability(Durability::HIGH)
                        .to(CatalogRef(view));
                    self.bump();
                }
            }
        }
    }

    /// Sets the pinned session of `conn` (MEDIUM): its search path and current database. An
    /// equal session writes nothing. A session set before the connection's catalog is kept
    /// until [`SqlDb::set_catalog`] creates the connection.
    pub fn set_session(&mut self, conn: ConnId, session: PinnedSession) {
        let Some(c) = self.connections.get(&conn).copied() else {
            self.pending_sessions.insert(conn, session);
            return;
        };
        if c.session.session(&self.db) != session {
            c.session
                .set_session(&mut self.db)
                .with_durability(Durability::MEDIUM)
                .to(session);
            self.bump();
        }
    }

    // --- Files ------------------------------------------------------------------------------

    /// Opens `file` (or replaces everything about an open one): its text, SQL context, client
    /// flavor and configuration.
    pub fn open(
        &mut self,
        file: FileId,
        text: Arc<str>,
        ctx: DialectCtx,
        flavor: ClientFlavor,
        config: &FileConfig,
    ) {
        if self.files.contains_key(&file) {
            self.set_dialect(file, ctx, flavor);
            self.set_config(file, config);
            self.set_text(file, text);
            return;
        }
        let connection = self.connection_of(config);
        if let Some(f) = self.free.pop() {
            // A closed file's inputs: its places are gone (its text is empty), so every memo
            // keyed by them was dropped; the writes below make it the new document.
            if f.file.id(&self.db) != file {
                f.file.set_id(&mut self.db).to(file);
                self.bump();
            }
            Arc::make_mut(&mut self.files).insert(
                file,
                FileInputs {
                    conn: config.connection,
                    ..f
                },
            );
            self.set_dialect(file, ctx, flavor);
            self.set_config(file, config);
            self.set_text(file, text);
            return;
        }
        let settings = FileSettings::builder(
            connection,
            config.mode,
            config.lint.clone(),
            config.reduced_tier,
        )
        .connection_durability(Durability::MEDIUM)
        .mode_durability(Durability::MEDIUM)
        .lint_durability(Durability::MEDIUM)
        .reduced_tier_durability(Durability::MEDIUM)
        .new(&self.db);
        let source = SourceFile::builder(file, text, ctx, flavor, settings)
            .id_durability(Durability::HIGH)
            .text_durability(Durability::LOW)
            .dialect_durability(Durability::MEDIUM)
            .flavor_durability(Durability::MEDIUM)
            .settings_durability(Durability::MEDIUM)
            .new(&self.db);
        Arc::make_mut(&mut self.files).insert(
            file,
            FileInputs {
                file: source,
                settings,
                conn: config.connection,
            },
        );
    }

    /// The connection `config` asks for, once its catalog is known (until then the file
    /// resolves against no catalog: every catalog name is `Unknown`).
    fn connection_of(&self, config: &FileConfig) -> Option<Connection> {
        self.connections.get(&config.connection?).copied()
    }

    /// Sets the text of an open file (LOW: an edit). An unknown file is ignored.
    pub fn set_text(&mut self, file: FileId, text: Arc<str>) {
        let Some(f) = self.files.get(&file).copied() else {
            return;
        };
        if f.file.text(&self.db) != text {
            f.file.set_text(&mut self.db).to(text);
            self.bump();
        }
    }

    /// Sets the SQL context and client flavor of an open file (MEDIUM).
    pub fn set_dialect(&mut self, file: FileId, ctx: DialectCtx, flavor: ClientFlavor) {
        let Some(f) = self.files.get(&file).copied() else {
            return;
        };
        if f.file.dialect(&self.db) != ctx {
            f.file.set_dialect(&mut self.db).to(ctx);
            self.bump();
        }
        if f.file.flavor(&self.db) != flavor {
            f.file.set_flavor(&mut self.db).to(flavor);
            self.bump();
        }
    }

    /// Sets the configuration of an open file (MEDIUM); only changed fields are written.
    pub fn set_config(&mut self, file: FileId, config: &FileConfig) {
        let Some(f) = self.files.get(&file).copied() else {
            return;
        };
        let connection = self.connection_of(config);
        if f.conn != config.connection
            && let Some(e) = Arc::make_mut(&mut self.files).get_mut(&file)
        {
            e.conn = config.connection;
        }
        let s = f.settings;
        if s.connection(&self.db) != connection {
            s.set_connection(&mut self.db).to(connection);
            self.bump();
        }
        if s.mode(&self.db) != config.mode {
            s.set_mode(&mut self.db).to(config.mode);
            self.bump();
        }
        if *s.lint(&self.db) != *config.lint {
            s.set_lint(&mut self.db).to(config.lint.clone());
            self.bump();
        }
        if s.reduced_tier(&self.db) != config.reduced_tier {
            s.set_reduced_tier(&mut self.db).to(config.reduced_tier);
            self.bump();
        }
    }

    /// Closes `file` (## m5-t25-fr1, I1). Its inputs are emptied (no text, no connection) and
    /// the file-level queries run once over the empty text, so they hold nothing of it: its
    /// statement places are deleted with every memo keyed by them, and its split, effects and
    /// contexts become empty. The inputs go to a free list that the next `open` reuses. What
    /// stays is keyed by statement text (`parse`, `stmt_effects`: evicted trees, small headers)
    /// until salsa reuses those keys (after three revisions without a read). Like a write, it
    /// waits until every [`Analysis`] is dropped.
    pub fn close(&mut self, file: FileId) {
        let Some(f) = self.files.get(&file).copied() else {
            return;
        };
        Arc::make_mut(&mut self.files).remove(&file);
        if !f.file.text(&self.db).is_empty() {
            f.file.set_text(&mut self.db).to(Arc::from(""));
            self.bump();
        }
        if f.settings.connection(&self.db).is_some() {
            f.settings.set_connection(&mut self.db).to(None);
            self.bump();
        }
        // Run the file-level queries over the empty text (on the host thread: no snapshot is
        // held while it writes, and an empty file parses nothing).
        let db: &Db = &self.db;
        let _ = queries::slots(db, f.file);
        let _ = queries::script_effects(db, f.file);
        let _ = queries::contexts(db, f.file);
        self.free.push(f);
    }

    /// Lets the queries with an LRU limit (`parse`, `ast_shape`, `scopes`, `resolve`: 512
    /// statements each) drop what they hold beyond it. salsa evicts
    /// only at a new revision (Task 1d (i)), so every input write does it too; the host calls
    /// this when it goes idle after analysing a large document. Like a write, it **cancels every
    /// reader in flight** (`Err(Cancelled::PendingWrite)`) and waits until every [`Analysis`] is
    /// dropped: the host sweeps between reader passes and re-issues a read that got
    /// `PendingWrite` from a sweep.
    pub fn sweep(&mut self) {
        use salsa::Database as _;
        self.db.trigger_lru_eviction();
    }

    // --- Test hooks (hidden: not an API) ----------------------------------------------------

    /// Starts (or stops) recording [`QueryEvent`]s. Hidden: a test hook.
    #[doc(hidden)]
    pub fn trace_queries(&self, on: bool) {
        self.db
            .shared()
            .tracing
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// The events recorded since the last call. Hidden: a test hook.
    #[doc(hidden)]
    pub fn take_query_trace(&self) -> Vec<QueryEvent> {
        std::mem::take(
            &mut *self
                .db
                .shared()
                .trace
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// `parse`'s green-cache hits and own parses so far. Hidden: a test hook.
    #[doc(hidden)]
    pub fn parse_counts(&self) -> ParseCounts {
        let s = self.db.shared();
        ParseCounts {
            cache_hits: s.cache_hits.load(std::sync::atomic::Ordering::Relaxed),
            parsed: s.parsed.load(std::sync::atomic::Ordering::Relaxed),
        }
    }
}

use crate::db::SemaDb as _;

/// `parse`'s counters (a test hook).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseCounts {
    pub cache_hits: u64,
    pub parsed: u64,
}

/// One recorded query event (a test hook): salsa's own events by query name, and the bodies
/// that ran with their keys (`file#idx` for a statement's place, the text for a statement).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryEvent {
    /// salsa ran a query.
    Executed(String),
    /// salsa reused a memo after checking its inputs.
    Validated(String),
    /// A query body ran.
    Ran { query: &'static str, key: String },
    /// A write set the cancellation flag.
    CancelFlag,
}

/// A handle that cancels one [`Analysis`]'s running and later reads (`Err(Cancelled::Local)`),
/// e.g. when a newer request of the same kind replaces its job.
#[derive(Debug, Clone)]
pub struct CancelHandle {
    token: salsa::CancellationToken,
}

impl CancelHandle {
    /// Cancels the snapshot's reads.
    pub fn cancel(&self) {
        self.token.cancel();
    }
}

/// A cancellable read snapshot of [`SqlDb`]: a moved clone of the database (Task 1d (i)).
/// `Send` (it moves into a pool job) and **not `Sync`** (salsa's clone is not: never share a
/// `&Analysis` between threads), and not `Clone` (one snapshot per job, rule 1).
pub struct Analysis {
    db: Db,
    files: Arc<HashMap<FileId, FileInputs>>,
    revision: u64,
}

impl std::fmt::Debug for Analysis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Analysis")
            .field("revision", &self.revision)
            .finish()
    }
}

fn map_cancelled(c: salsa::Cancelled) -> Cancelled {
    match c {
        salsa::Cancelled::Local => Cancelled::Local,
        salsa::Cancelled::PropagatedPanic => Cancelled::PropagatedPanic,
        _ => Cancelled::PendingWrite,
    }
}

impl Analysis {
    /// The database revision this snapshot reads.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// A handle that cancels this snapshot's reads (`Err(Cancelled::Local)`).
    pub fn cancel_handle(&self) -> CancelHandle {
        use salsa::Database as _;
        CancelHandle {
            token: self.db.cancellation_token(),
        }
    }

    /// Runs `f` and maps salsa's cancellation to `Err(Cancelled)`; any other panic is re-raised.
    fn with<T>(&self, f: impl FnOnce(&Db) -> T) -> Result<T, Cancelled> {
        salsa::Cancelled::catch(AssertUnwindSafe(|| f(&self.db))).map_err(map_cancelled)
    }

    fn file(&self, file: FileId) -> Option<SourceFile> {
        self.files.get(&file).map(|f| f.file)
    }

    /// The text of `file` (`None`: not open).
    pub fn text(&self, file: FileId) -> Result<Option<Arc<str>>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(None);
        };
        self.with(|db| Some(f.text(db)))
    }

    // ## m5-t33a (named exception: Task 25's file): completion re-parses its marker text in
    // the file's SQL context.
    /// The SQL context `file` is read in, and its client flavor (`None`: not open).
    pub fn dialect(&self, file: FileId) -> Result<Option<(DialectCtx, ClientFlavor)>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(None);
        };
        self.with(|db| Some((f.dialect(db), f.flavor(db))))
    }

    /// Whether `file` is large (R-M5-16; module docs).
    pub fn is_large(&self, file: FileId) -> Result<bool, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(false);
        };
        self.with(|db| queries::is_large(db, f))
    }

    /// The number of statements of `file`'s editor-mode split.
    pub fn statement_count(&self, file: FileId) -> Result<usize, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(0);
        };
        self.with(|db| queries::split(db, f).stmts.len())
    }

    // ## m5-t33a-fr1 (named exception: Task 25's file)
    /// The terminators, `COPY` data and client commands of `file`'s editor-mode split, sorted by
    /// start (completion places the caret with them, never with a raw `;` or line scan).
    pub fn segments(&self, file: FileId) -> Result<Vec<Segment>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(Vec::new());
        };
        self.with(|db| queries::split(db, f).segments.clone())
    }

    /// The strict ranges of `file`'s statements, in order.
    pub fn statement_ranges(&self, file: FileId) -> Result<Vec<TextRange>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(Vec::new());
        };
        self.with(|db| {
            let s = queries::split(db, f);
            s.stmts.iter().map(|&u| s.units[u as usize].range).collect()
        })
    }

    /// The index of the statement whose strict range holds `offset` (touching counts).
    pub fn statement_at(&self, file: FileId, offset: TextSize) -> Result<Option<u32>, Cancelled> {
        let ranges = self.statement_ranges(file)?;
        let i = ranges.partition_point(|r| r.end() < offset);
        Ok(ranges
            .get(i)
            .filter(|r| r.contains_inclusive(offset))
            .map(|_| i as u32))
    }

    fn range_of(db: &Db, f: SourceFile, idx: u32) -> Option<TextRange> {
        let s = queries::split(db, f);
        let u = *s.stmts.get(idx as usize)?;
        Some(s.units[u as usize].range)
    }

    /// Statement `idx`'s parse (`None` past the end).
    pub fn parse(&self, file: FileId, idx: u32) -> Result<Option<StmtParse>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(None);
        };
        self.with(|db| {
            let range = Self::range_of(db, f, idx)?;
            let s = queries::at::stmt_at(db, f, idx)?;
            Some(StmtParse {
                range,
                parse: queries::parse(db, s).0,
            })
        })
    }

    /// The context before statement `idx` (RES-04 under the file's resolve mode), its deltas
    /// included.
    pub fn context_before(&self, file: FileId, idx: u32) -> Result<Option<StmtContext>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(None);
        };
        self.with(|db| {
            ((idx as usize) < queries::split(db, f).stmts.len())
                .then(|| queries::context_before(db, f, idx))
        })
    }

    /// The catalog view statement `idx` sees: the connection's catalog with the file's own
    /// effects before it (Script mode), or `None` without a connection.
    pub fn view_before(&self, file: FileId, idx: u32) -> Result<Option<OverlayView>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(None);
        };
        self.with(|db| queries::view_before(db, f, idx))
    }

    /// Statement `idx`'s scopes over its current tree (statement-relative ranges).
    pub fn scopes(&self, file: FileId, idx: u32) -> Result<Option<Arc<ScopeTree>>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(None);
        };
        self.with(|db| {
            queries::at::stmt_at(db, f, idx)?;
            Some(queries::scopes_current(db, f, idx))
        })
    }

    /// Every name of statement `idx`, resolved, at its place in the document.
    pub fn names(&self, file: FileId, idx: u32) -> Result<Vec<NameAt>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(Vec::new());
        };
        self.with(|db| {
            let (Some(range), Some(s)) =
                (Self::range_of(db, f, idx), queries::at::stmt_at(db, f, idx))
            else {
                return Vec::new();
            };
            let resolved = queries::at::resolve(db, f, idx);
            let p = queries::parse(db, s);
            let root = SyntaxNode::new_root(p.0.green.clone());
            let names = shape::name_positions(&root, f.dialect(db).id);
            if names.len() != resolved.len() {
                return Vec::new();
            }
            names
                .iter()
                .zip(resolved.iter())
                .map(|(n, r)| NameAt {
                    range: n.name.text_range() + range.start(),
                    kind: r.kind,
                    resolution: r.result.clone(),
                })
                .collect()
        })
    }

    // ## m5-t39 (named exception: Task 25's file; the `## m5-t35-fr1` hover carry)
    /// Statement `idx`'s DML target columns (an INSERT column list, the targets of `SET`
    /// lists), resolved against the target alone (`sql_resolve::target_columns`), at their
    /// place in the document, kind `Column`. Not part of [`Analysis::names`] (whose positions
    /// are the resolver's name positions, one per `resolve` entry) nor of the diagnostics: hover
    /// reads both lists.
    pub fn target_names(&self, file: FileId, idx: u32) -> Result<Vec<NameAt>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(Vec::new());
        };
        self.with(|db| {
            let Some(range) = Self::range_of(db, f, idx) else {
                return Vec::new();
            };
            if queries::at::stmt_at(db, f, idx).is_none() {
                return Vec::new();
            }
            let scopes = queries::scopes_current(db, f, idx);
            let ctx = queries::resolve_ctx(queries::at::effects_unknown_at(db, f, idx));
            sql_resolve::target_columns(&scopes, &ctx)
                .into_iter()
                .map(|(r, resolution)| NameAt {
                    range: r + range.start(),
                    kind: NameKind::Column,
                    resolution,
                })
                .collect()
        })
    }

    /// The diagnostics (parse errors and certain misses) of the statements touching `range`, in
    /// document offsets. Each statement is one query boundary: a write stops the pass there.
    pub fn diagnostics(&self, file: FileId, range: TextRange) -> Result<Vec<Diag>, Cancelled> {
        self.per_statement(file, range, queries::at::diagnostics)
    }

    /// The lint diagnostics of the statements touching `range`, in document offsets.
    pub fn lint(&self, file: FileId, range: TextRange) -> Result<Vec<Diag>, Cancelled> {
        self.per_statement(file, range, queries::at::lint)
    }

    fn per_statement(
        &self,
        file: FileId,
        range: TextRange,
        query: fn(&dyn db::SemaDb, SourceFile, u32) -> Arc<[Diag]>,
    ) -> Result<Vec<Diag>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(Vec::new());
        };
        let ranges = self.statement_ranges(file)?;
        self.with(|db| {
            let mut out = Vec::new();
            for (i, r) in ranges.iter().enumerate() {
                if r.end() < range.start() || range.end() < r.start() {
                    continue;
                }
                for d in query(db, f, i as u32).iter() {
                    let mut d = d.clone();
                    d.range += r.start();
                    out.push(d);
                }
            }
            out
        })
    }

    /// The advisory, syntax-only classification of statement `idx` (a badge; Run classifies
    /// what it sends itself).
    pub fn safety(&self, file: FileId, idx: u32) -> Result<Option<Arc<SafetyReport>>, Cancelled> {
        let Some(f) = self.file(file) else {
            return Ok(None);
        };
        self.with(|db| queries::at::stmt_at(db, f, idx).map(|s| queries::safety(db, s)))
    }
}
