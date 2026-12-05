// ## m5-t01b-seams
//! The analysis host (UI-EDIT-15; R-M5-5, R-M5-25; Task 36): the salsa writer thread on a
//! 16 MiB stack, the owner of the parse pool, and the `LanguageService` methods M5 adds
//! (completion, hover, diagnostics, format, fixes, status). (## m5-t36: the host is written;
//! the trait's completion, hover and diagnostics methods still decline until Tasks 38-39
//! render the host's answers. ## m5-t40-fr1 (m9): format, keyword case and fixes answer.)
// ## m5-t36-host
//!
//! **One host per process** ([`AnalysisHost::shared`]; ADR 0010 `## m5-t36`). The app makes a
//! [`crate::SqlLanguageService`] per console and per DDL view; every one of them is handed the
//! app's host, so there is one salsa [`SqlDb`], one [`ParsePool`] (`min(4, cores / 2)` big-stack
//! threads) and one green cache, whatever the number of editors (the `## m5-ci-7` thread-leak
//! lesson). The host's thread and the pool's threads end when the last holder lets go.
//!
//! **The host thread** (`hacivat-analysis-host`, started with `spawn_big_stack`) is the single
//! writer (spec §5.4). It takes [`Cmd`]s from a std channel: the editors' texts (an O(1) rope
//! clone from `change`; the host makes the string, never the UI thread), SQL contexts, file
//! configurations, catalog bindings and reads. Pending texts of one file coalesce: only the
//! newest is written. It never holds an [`Analysis`] while it writes (ADR 0010 `m5-t01a` rule 2):
//! every read is a job on the parse pool that owns its own snapshot and drops it when it ends.
//!
//! **Reads** ([`ReadJob`]) run on the pool in two lanes: `Immediate` (completion, hover: always
//! dispatched) and `Background` (diagnostics passes: at most `threads - 1` at a time, so a slow
//! pass, e.g. one waiting on libpg_query, never holds every pool thread an immediate read
//! needs; ADR 0010 `m5-t29` carry N11). A read cancelled by a write (`PendingWrite`) is issued
//! again (at most [`MAX_RETRIES`] times); a whole-file pass runs in chunks of at most
//! [`CHUNK_STATEMENTS`] statements with `sweep()` between them and after the last one
//! (R-M5-82, ADR 0010 `m5-t25-fr1`).
//!
//! **The catalog bridge** ([`crate::catalog_bridge`]) runs on this thread too: each bound
//! connection's `Catalog::subscribe()` receiver is drained on every turn of the loop (and every
//! [`BRIDGE_POLL`] while one is bound), so no thread blocks on catalog I/O and no extra thread
//! is started.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use hacivat_text::TextBuffer;
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_ide::{CompletionConfig, CompletionList, HoverInfo, Trigger};
use sql_parser::incremental::GreenCache;
use sql_parser::pool::{DropOnPool, ParsePool};
use sql_resolve::PinnedSession;
use sql_sema::{Analysis, CancelHandle, Cancelled, ConnId, FileConfig, FileId, SqlDb};
use sql_syntax::Diag;
use sql_text::{TextRange, TextSize};

use crate::catalog_bridge::{Bridge, CatalogSource, ConnState};
// ## m5-t39
use crate::diagnostics::PgShared;
use sql_ide::diagnostics::PgFirstError;

/// How often the host drains the catalog bridges while a connection is bound and nothing else
/// wakes it (an app catalog change also wakes it at once through `Cmd::Poll`).
pub(crate) const BRIDGE_POLL: Duration = Duration::from_millis(100);

/// A whole-file pass reads at most this many statements per snapshot, with `sweep()` between
/// chunks (R-M5-82: peak ≈ held + 11 MB).
pub(crate) const CHUNK_STATEMENTS: usize = 2_000;

/// The LRU size of `sql-sema`'s per-statement queries: a pass over more statements than this
/// sweeps when it ends (ADR 0010 `m5-t25`: "sweep() after a whole-file pass").
pub(crate) const LRU_STATEMENTS: usize = 512;

/// How often a read cancelled by a write (`PendingWrite`) is issued again before it gives up.
pub(crate) const MAX_RETRIES: u8 = 5;

/// Which lane a read runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Lane {
    /// Completion and hover: dispatched at once.
    Immediate,
    /// Diagnostics passes: at most `threads - 1` at a time.
    Background,
}

/// What a read job asks the host to do when it ends.
pub(crate) enum Next {
    /// Nothing more.
    Done,
    /// Issue it again over a fresh snapshot (it got `PendingWrite`).
    Retry(Box<dyn ReadJob>),
    /// Sweep (`SqlDb::sweep`), then go on with the job when there is one (the next chunk of a
    /// whole-file pass).
    SweepThen(Option<Box<dyn ReadJob>>),
}

/// One read over a snapshot of the database, run on the parse pool.
pub(crate) trait ReadJob: Send + 'static {
    fn file(&self) -> FileId;
    fn lane(&self) -> Lane;
    /// The request was cancelled or replaced: the host drops it without reading.
    fn cancelled(&self) -> bool;
    /// Reads `a` (the file's text at `version`); runs on a pool thread. Drops `a` before it
    /// returns.
    fn run(self: Box<Self>, a: Analysis, version: u64) -> Next;
    /// The host could not run it (no thread could start, or the host is going).
    fn abandon(self: Box<Self>);
    // ## m5-t36-fr2 (1)
    /// The host does not hold the file (it was lost in a reset, or closed): the service opens
    /// it again.
    fn not_open(self: Box<Self>);
    // ## m5-t36-fr3 (minor 1)
    /// The file's `Open` for editor version `version` panicked: the service opens it again
    /// only for a newer version.
    fn open_failed(self: Box<Self>, version: u64);
}

/// What the host is told.
pub(crate) enum Cmd {
    Open {
        file: FileId,
        buffer: TextBuffer,
        version: u64,
        ctx: DialectCtx,
        flavor: ClientFlavor,
        config: FileConfig,
    },
    Text {
        file: FileId,
        buffer: TextBuffer,
        version: u64,
    },
    Dialect {
        file: FileId,
        ctx: DialectCtx,
        flavor: ClientFlavor,
    },
    Config {
        file: FileId,
        config: FileConfig,
    },
    Close {
        file: FileId,
    },
    Bind {
        conn: ConnId,
        source: CatalogSource,
        state: Arc<ConnState>,
    },
    Unbind {
        conn: ConnId,
    },
    /// The connection's pinned session (search path, current database; MEDIUM).
    Session {
        conn: ConnId,
        session: PinnedSession,
    },
    /// Drain the bridges now (the app saw a catalog change).
    Poll,
    /// A test hook: the host forgets `file` as a lost reset would (its reads answer `NotOpen`).
    Forget {
        file: FileId,
    },
    Read(Box<dyn ReadJob>),
    /// A pool job ended: its lane's slot is free; what it asks next.
    Finished {
        lane: Lane,
        next: Next,
    },
}

// ## m5-t36-host: test hooks (some without `test-support`: `hacivat-app`'s tests use this crate
// without it, and manifests are frozen).
/// Where a reader's `sql-ide` entry ran (a probe).
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderProbe {
    pub entry: &'static str,
    pub thread: std::thread::ThreadId,
    pub thread_name: Option<String>,
    pub big_stack: bool,
}

/// What the host did (counters and probes for tests and the status bar).
#[derive(Default)]
pub(crate) struct HostStats {
    /// Input writes (text, dialect, config, catalog, close).
    pub writes: AtomicU64,
    pub sweeps: AtomicU64,
    /// Reads dispatched to the pool.
    pub reads: AtomicU64,
    /// Reads issued again after `PendingWrite`.
    pub retries: AtomicU64,
    /// Panics contained in a reader (and `PropagatedPanic`s).
    pub panics: AtomicU64,
    /// The first contained panic was logged.
    pub logged: AtomicBool,
    /// Probes are recorded.
    pub probing: AtomicBool,
    pub probes: Mutex<Vec<ReaderProbe>>,
    /// Readers wait at their start while held.
    pub hold: Mutex<bool>,
    pub hold_cv: Condvar,
    /// How many background reads run now (tests).
    pub background: AtomicUsize,
    // ## m5-t36-fr1
    /// The files the host holds open (I3: a dropped service closes its files).
    pub open_files: AtomicUsize,
    /// How often a panicking write made the database again.
    pub resets: AtomicU64,
    /// Reads that gave up after `MAX_RETRIES` cancellations in a row.
    pub gave_up: AtomicU64,
    // ## m5-t36-fr2
    /// The catalog bindings the host holds.
    pub bridges: AtomicUsize,
    // ## m5-t36-fr3: the test hook `AnalysisHost::panic_on_open`.
    pub open_marker: Mutex<Option<String>>,
}

impl HostStats {
    fn open_marker(&self) -> Option<String> {
        self.open_marker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Records where `entry` runs (when probing).
    pub(crate) fn probe(&self, entry: &'static str) {
        if !self.probing.load(Ordering::Relaxed) {
            return;
        }
        let t = std::thread::current();
        let p = ReaderProbe {
            entry,
            thread: t.id(),
            thread_name: t.name().map(str::to_owned),
            big_stack: sql_text::stack::on_big_stack(),
        };
        self.probes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(p);
    }

    /// Waits while readers are held (at most a minute).
    pub(crate) fn wait_released(&self) {
        let until = Instant::now() + Duration::from_secs(60);
        let mut held = self.hold.lock().unwrap_or_else(PoisonError::into_inner);
        while *held {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            held = self
                .hold_cv
                .wait_timeout(held, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// A reader panicked (or met a propagated panic): counted, logged once.
    pub(crate) fn panicked(&self, what: &str) {
        self.panics.fetch_add(1, Ordering::Relaxed);
        if !self.logged.swap(true, Ordering::Relaxed) {
            tracing::error!(
                "a language request panicked ({what}); it answers empty, the editor goes on"
            );
        }
    }
}

/// The analysis host: one per process (module docs).
pub struct AnalysisHost {
    /// The channel to the host thread. Jobs hold it weakly, so the thread ends with the last
    /// holder of the host.
    tx: Arc<Sender<Cmd>>,
    pool: Arc<ParsePool>,
    green: Arc<DropOnPool<GreenCache>>,
    next_file: AtomicU32,
    next_conn: AtomicU32,
    pub(crate) stats: Arc<HostStats>,
}

impl std::fmt::Debug for AnalysisHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnalysisHost")
            .field("threads", &self.pool.threads())
            .finish_non_exhaustive()
    }
}

/// The process's host, held weakly ([`AnalysisHost::shared`]).
static SHARED: Mutex<Weak<AnalysisHost>> = Mutex::new(Weak::new());

/// The host thread's end of the channel, held weakly by jobs.
pub(crate) type HostTx = Weak<Sender<Cmd>>;

/// The pool's size in the app: `min(4, cores / 2)`, at least one.
pub fn pool_threads() -> usize {
    crate::worker::pool_threads()
}

impl AnalysisHost {
    /// The process's host: every caller gets the same one while anyone holds it; with its last
    /// holder gone its threads end and the next call starts a new one (never two at a time).
    /// The app takes it once and hands it to every service (`SqlLanguageService::with_host`).
    pub fn shared() -> Arc<AnalysisHost> {
        let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(host) = shared.upgrade() {
            return host;
        }
        let host = Arc::new(AnalysisHost::new(pool_threads()));
        *shared = Arc::downgrade(&host);
        host
    }

    // ## m5-t36-fr1 (minor)
    /// The process's host when someone holds it (the app does, for its life); never starts
    /// one. Run's subquery oracle parses on its pool and, without one, on a scoped thread.
    pub fn current() -> Option<Arc<AnalysisHost>> {
        SHARED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()
    }

    /// A host of its own with a pool of `threads` threads (tests; the app uses
    /// [`AnalysisHost::shared`]).
    pub fn new(threads: usize) -> AnalysisHost {
        let pool = Arc::new(ParsePool::new(threads));
        // The cache is dropped on a big stack (R-M5-54), never on the UI thread.
        let green = Arc::new(DropOnPool::without_pool(GreenCache::default()));
        let (tx, rx) = mpsc::channel();
        let tx = Arc::new(tx);
        let stats = Arc::new(HostStats::default());
        let thread = HostThread {
            rx,
            me: Arc::downgrade(&tx),
            pool: pool.clone(),
            green: green.clone(),
            stats: stats.clone(),
        };
        // A host whose thread cannot start answers nothing: every read is abandoned (its
        // request times out or is dropped), and nothing parses anywhere else.
        if let Err(e) =
            sql_text::stack::spawn_big_stack("hacivat-analysis-host".into(), move || thread.run())
        {
            tracing::error!("the analysis host could not start: {e}");
        }
        AnalysisHost {
            tx,
            pool,
            green,
            next_file: AtomicU32::new(1),
            next_conn: AtomicU32::new(1),
            stats,
        }
    }

    /// The parse pool (the M3 workers' passes, the readers, Run's subquery oracle).
    pub fn pool(&self) -> &Arc<ParsePool> {
        &self.pool
    }

    /// The shared green cache (the workers' `DocSyntax` and salsa's `parse`, R-M5-5).
    pub(crate) fn green(&self) -> &Arc<DropOnPool<GreenCache>> {
        &self.green
    }

    pub(crate) fn file_id(&self) -> FileId {
        FileId(self.next_file.fetch_add(1, Ordering::Relaxed))
    }

    /// A fresh connection id for a new binding (## m5-t36-fr1: never reused, so no binding
    /// can meet another's catalog).
    pub(crate) fn conn_id(&self) -> ConnId {
        ConnId(self.next_conn.fetch_add(1, Ordering::Relaxed))
    }

    /// Ends the binding of `conn` (its snapshot is released).
    pub(crate) fn unbind(&self, conn: ConnId) {
        self.send(Cmd::Unbind { conn });
    }

    /// How many files the host holds open (a test hook).
    #[doc(hidden)]
    pub fn open_files(&self) -> usize {
        self.stats.open_files.load(Ordering::Relaxed)
    }

    /// How many reads gave up after repeated cancellations (a test hook).
    #[doc(hidden)]
    pub fn gave_up(&self) -> u64 {
        self.stats.gave_up.load(Ordering::Relaxed)
    }

    /// Test hook: an `Open` (or a rebuild) of a text holding `marker` panics.
    #[doc(hidden)]
    pub fn panic_on_open(&self, marker: Option<&str>) {
        *self
            .stats
            .open_marker
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = marker.map(str::to_owned);
    }

    /// Test hook: the host forgets `file` as a lost reset would (its reads answer `NotOpen`).
    #[doc(hidden)]
    pub fn forget_file(&self, file: FileId) {
        self.send(Cmd::Forget { file });
    }

    /// How many catalog bindings the host holds (a test hook).
    #[doc(hidden)]
    pub fn open_bridges(&self) -> usize {
        self.stats.bridges.load(Ordering::Relaxed)
    }

    /// How often a panicking write made the database again (a test hook).
    #[doc(hidden)]
    pub fn resets(&self) -> u64 {
        self.stats.resets.load(Ordering::Relaxed)
    }

    pub(crate) fn send(&self, cmd: Cmd) {
        // The host thread is gone only if it could not start: the command is dropped (a read
        // in it is abandoned by its drop).
        let _ = self.tx.send(cmd);
    }

    /// How many input writes the host has made (a test hook).
    #[doc(hidden)]
    pub fn writes(&self) -> u64 {
        self.stats.writes.load(Ordering::Relaxed)
    }

    /// How many sweeps the host has made (a test hook).
    #[doc(hidden)]
    pub fn sweeps(&self) -> u64 {
        self.stats.sweeps.load(Ordering::Relaxed)
    }

    /// How many reads the host dispatched, and how many it issued again (test hooks).
    #[doc(hidden)]
    pub fn reads(&self) -> (u64, u64) {
        (
            self.stats.reads.load(Ordering::Relaxed),
            self.stats.retries.load(Ordering::Relaxed),
        )
    }

    /// How many reader panics were contained (a test hook).
    #[doc(hidden)]
    pub fn reader_panics(&self) -> u64 {
        self.stats.panics.load(Ordering::Relaxed)
    }

    /// Starts recording where readers run, and returns what was recorded so far (test hooks).
    #[doc(hidden)]
    pub fn probe_readers(&self, on: bool) {
        self.stats.probing.store(on, Ordering::Relaxed);
    }

    #[doc(hidden)]
    pub fn reader_probes(&self) -> Vec<ReaderProbe> {
        std::mem::take(
            &mut *self
                .stats
                .probes
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// Holds every reader at its start (`true`) until released (`false`), at most a minute
    /// (a test hook). A held reader holds its snapshot: a write waits for its release.
    #[doc(hidden)]
    pub fn hold_readers(&self, on: bool) {
        *self
            .stats
            .hold
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = on;
        self.stats.hold_cv.notify_all();
    }
}

impl Drop for AnalysisHost {
    fn drop(&mut self) {
        // Readers wait no longer: the host is going.
        self.hold_readers(false);
    }
}

/// What the host knows of an open file: enough to open it again after a reset.
struct FileState {
    /// The editor version of the text written last.
    version: u64,
    buffer: TextBuffer,
    ctx: DialectCtx,
    flavor: ClientFlavor,
    config: FileConfig,
}

/// The host thread's state.
struct HostThread {
    rx: Receiver<Cmd>,
    me: HostTx,
    pool: Arc<ParsePool>,
    green: Arc<DropOnPool<GreenCache>>,
    stats: Arc<HostStats>,
}

struct HostState {
    db: SqlDb,
    green: Arc<DropOnPool<GreenCache>>,
    files: HashMap<FileId, FileState>,
    bridges: HashMap<ConnId, Bridge>,
    /// The sessions written, for a reset.
    sessions: HashMap<ConnId, PinnedSession>,
    // ## m5-t36-fr3 (minor 1)
    /// Files whose `Open` panicked, with the editor version it carried: their reads answer
    /// `OpenFailed`, and the service opens them again only for a newer version.
    failed_opens: HashMap<FileId, u64>,
    /// Reads waiting for a pool slot (background lane) or for the next turn.
    queue: VecDeque<Box<dyn ReadJob>>,
    background: usize,
    background_limit: usize,
    /// Reads on the pool now (both lanes).
    inflight: usize,
    // ## m5-t36-fr1 (I1): a sweep cancels every reader in flight, so it waits until none is:
    // meanwhile no background read starts, and the reads that asked for it wait here.
    sweep_pending: bool,
    after_sweep: VecDeque<Box<dyn ReadJob>>,
    me: HostTx,
    pool: Arc<ParsePool>,
    stats: Arc<HostStats>,
}

impl HostThread {
    fn run(self) {
        debug_assert!(
            sql_text::stack::on_big_stack(),
            "the host runs on a big stack"
        );
        let HostThread {
            rx,
            me,
            pool,
            green,
            stats,
        } = self;
        let mut st = HostState {
            db: SqlDb::with_green_cache(green.clone()),
            green,
            files: HashMap::new(),
            bridges: HashMap::new(),
            sessions: HashMap::new(),
            failed_opens: HashMap::new(),
            queue: VecDeque::new(),
            background: 0,
            background_limit: pool.threads().saturating_sub(1).max(1),
            inflight: 0,
            sweep_pending: false,
            after_sweep: VecDeque::new(),
            me,
            pool,
            stats,
        };
        loop {
            let first = if st.bridges.is_empty() {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => break,
                }
            } else {
                match rx.recv_timeout(BRIDGE_POLL) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            };
            let mut batch: Vec<Cmd> = first.into_iter().collect();
            while let Ok(c) = rx.try_recv() {
                batch.push(c);
            }
            st.apply(batch);
            st.guarded(HostState::poll_bridges);
            // ## m5-t36-fr2 (4): until neither changes anything (a failed spawn can end the
            // last read in flight, which lets a pending sweep run).
            loop {
                let mut swept = false;
                st.guarded(|st| swept = st.maybe_sweep());
                let dispatched = st.dispatch();
                if !swept && !dispatched {
                    break;
                }
            }
        }
        // Every holder is gone. Queued reads are abandoned; the database (and its trees) is
        // dropped here, on this big stack.
        for job in st.queue.drain(..).chain(st.after_sweep.drain(..)) {
            job.abandon();
        }
        st.bridges.clear();
        drop(st);
    }
}

impl HostState {
    fn wrote(&self, before: u64) {
        let after = self.db.revision();
        self.stats
            .writes
            .fetch_add(after.saturating_sub(before), Ordering::Relaxed);
    }

    // ## m5-t36-fr1 (minor): a panic in a write must not end the host for the app's life.
    /// Runs `f`; on a panic the database is made again from what the host knows (every open
    /// file's newest text and configuration, every bound catalog, every session).
    fn guarded(&mut self, f: impl FnOnce(&mut HostState)) {
        if catch_unwind(AssertUnwindSafe(|| f(self))).is_err() {
            self.reset();
        }
    }

    // ## m5-t36-fr2 (1): each catalog, session and file is rebuilt on its own; only the item
    // that panics again is dropped (a failed catalog says so through its status; a lost file
    // answers `NotOpen`, and its service opens it again). Never every file at once.
    fn reset(&mut self) {
        self.stats.panicked("an analysis host write");
        self.stats.resets.fetch_add(1, Ordering::Relaxed);
        self.sweep_pending = false;
        let queued: Vec<_> = self.after_sweep.drain(..).collect();
        self.queue.extend(queued);
        // ## m5-t36-fr3 (minor 2): a pass from a fresh database each time; the item that
        // panicked is dropped and the pass starts again (a panic can leave the database half
        // written, whatever wrote it). Each round drops one item, so it ends.
        loop {
            // The old database goes here, on this big stack; readers still holding a snapshot
            // of it read on and are answered as usual.
            self.db = SqlDb::with_green_cache(self.green.clone());
            match self.rebuild() {
                None => break,
                Some(Lost::Bridge(conn)) => {
                    if let Some(mut b) = self.bridges.remove(&conn) {
                        b.fail();
                    }
                    self.sessions.remove(&conn);
                }
                Some(Lost::Session(conn)) => {
                    self.sessions.remove(&conn);
                }
                Some(Lost::File(file)) => {
                    if let Some(f) = self.files.remove(&file) {
                        self.failed_opens.insert(file, f.version);
                    }
                }
            }
        }
        self.stats
            .bridges
            .store(self.bridges.len(), Ordering::Relaxed);
        self.stats
            .open_files
            .store(self.files.len(), Ordering::Relaxed);
    }

    /// Writes every bound catalog, session and open file into the (fresh) database; the first
    /// item that panics is answered.
    fn rebuild(&mut self) -> Option<Lost> {
        let db = &mut self.db;
        for (conn, b) in &mut self.bridges {
            if catch_unwind(AssertUnwindSafe(|| b.write_current(db))).is_err() {
                return Some(Lost::Bridge(*conn));
            }
        }
        for (conn, session) in &self.sessions {
            if catch_unwind(AssertUnwindSafe(|| db.set_session(*conn, session.clone()))).is_err() {
                return Some(Lost::Session(*conn));
            }
        }
        let marker = self.stats.open_marker();
        for (file, f) in &self.files {
            let opened = catch_unwind(AssertUnwindSafe(|| {
                let text = text_of(&f.buffer);
                panic_on_marker(marker.as_deref(), &text);
                db.open(*file, text, f.ctx, f.flavor, &f.config);
            }));
            if opened.is_err() {
                return Some(Lost::File(*file));
            }
        }
        None
    }

    /// Applies a batch in order; a text superseded by a later text of the same file (with no
    /// open or close of it between) is skipped: only the newest is made and written.
    fn apply(&mut self, batch: Vec<Cmd>) {
        let n = batch.len();
        let mut superseded = vec![false; n];
        let mut later_text: HashMap<FileId, usize> = HashMap::new();
        for (i, c) in batch.iter().enumerate().rev() {
            match c {
                Cmd::Text { file, .. } => {
                    if later_text.contains_key(file) {
                        superseded[i] = true;
                    }
                    later_text.insert(*file, i);
                }
                Cmd::Open { file, .. } | Cmd::Close { file } => {
                    later_text.remove(file);
                }
                _ => {}
            }
        }
        for (i, c) in batch.into_iter().enumerate() {
            if superseded[i] {
                // Its version still counts: the newer text is what that version became.
                continue;
            }
            self.guarded(move |st| st.apply_one(c));
        }
    }

    fn apply_one(&mut self, c: Cmd) {
        let before = self.db.revision();
        match c {
            Cmd::Open {
                file,
                buffer,
                version,
                ctx,
                flavor,
                config,
            } => {
                let text = text_of(&buffer);
                let marker = self.stats.open_marker();
                let db = &mut self.db;
                let opened = catch_unwind(AssertUnwindSafe(|| {
                    panic_on_marker(marker.as_deref(), &text);
                    db.open(file, text, ctx, flavor, &config);
                }));
                if opened.is_err() {
                    // ## m5-t36-fr3 (minor 1): remembered, so this version is not opened
                    // again; the database is made again without it.
                    self.files.remove(&file);
                    self.failed_opens.insert(file, version);
                    self.reset();
                    return;
                }
                self.failed_opens.remove(&file);
                self.files.insert(
                    file,
                    FileState {
                        version,
                        buffer,
                        ctx,
                        flavor,
                        config: config.clone(),
                    },
                );
                self.stats
                    .open_files
                    .store(self.files.len(), Ordering::Relaxed);
            }
            Cmd::Text {
                file,
                buffer,
                version,
            } => {
                let Some(f) = self.files.get_mut(&file) else {
                    return;
                };
                f.version = version;
                let text = text_of(&buffer);
                f.buffer = buffer;
                self.db.set_text(file, text);
            }
            Cmd::Dialect { file, ctx, flavor } => {
                if let Some(f) = self.files.get_mut(&file) {
                    f.ctx = ctx;
                    f.flavor = flavor;
                }
                self.db.set_dialect(file, ctx, flavor);
            }
            Cmd::Config { file, config } => {
                if let Some(f) = self.files.get_mut(&file) {
                    f.config = config.clone();
                }
                self.db.set_config(file, &config);
            }
            Cmd::Close { file } => {
                self.failed_opens.remove(&file);
                self.files.remove(&file);
                self.stats
                    .open_files
                    .store(self.files.len(), Ordering::Relaxed);
                self.db.close(file);
            }
            Cmd::Bind {
                conn,
                source,
                state,
            } => {
                let mut b = Bridge::new(conn, source, state);
                // ## m5-t36-fr2 (1): a catalog that panics when written is a failed binding
                // (its status says `Failed`), never a lost host. ## m5-t36-fr3 (minor 2): a
                // panic while the view is read (its generation, its rules), before the
                // database is touched, only fails the binding; one inside the write makes the
                // database again.
                let Ok(prepared) = catch_unwind(AssertUnwindSafe(|| b.prepare())) else {
                    b.fail();
                    return;
                };
                let db = &mut self.db;
                if catch_unwind(AssertUnwindSafe(|| b.write(db, prepared))).is_ok() {
                    self.bridges.insert(conn, b);
                    self.stats
                        .bridges
                        .store(self.bridges.len(), Ordering::Relaxed);
                } else {
                    b.fail();
                    self.reset();
                }
            }
            Cmd::Unbind { conn } => {
                self.sessions.remove(&conn);
                if let Some(mut b) = self.bridges.remove(&conn) {
                    // The snapshot it wrote is released (an empty view of the same rules).
                    b.release(&mut self.db);
                }
                self.stats
                    .bridges
                    .store(self.bridges.len(), Ordering::Relaxed);
            }
            Cmd::Session { conn, session } => {
                self.sessions.insert(conn, session.clone());
                self.db.set_session(conn, session);
            }
            Cmd::Poll => {}
            Cmd::Forget { file } => {
                if self.files.remove(&file).is_some() {
                    self.db.close(file);
                }
                self.stats
                    .open_files
                    .store(self.files.len(), Ordering::Relaxed);
            }
            Cmd::Read(job) => self.queue.push_back(job),
            Cmd::Finished { lane, next } => {
                self.inflight = self.inflight.saturating_sub(1);
                if lane == Lane::Background {
                    self.background = self.background.saturating_sub(1);
                    self.stats
                        .background
                        .store(self.background, Ordering::Relaxed);
                }
                match next {
                    Next::Done => {}
                    Next::Retry(job) => {
                        self.stats.retries.fetch_add(1, Ordering::Relaxed);
                        self.queue.push_back(job);
                    }
                    Next::SweepThen(job) => {
                        self.sweep_pending = true;
                        if let Some(job) = job {
                            self.after_sweep.push_back(job);
                        }
                    }
                }
            }
        }
        self.wrote(before);
    }

    fn poll_bridges(&mut self) {
        let before = self.db.revision();
        for b in self.bridges.values_mut() {
            b.poll(&mut self.db);
        }
        self.wrote(before);
    }

    // ## m5-t36-fr1 (I1)
    /// Sweeps once no read is in flight (a sweep cancels every reader: two chunked passes
    /// sweeping under each other would starve both); the reads that waited for it go on.
    fn maybe_sweep(&mut self) -> bool {
        if !self.sweep_pending || self.inflight > 0 {
            return false;
        }
        self.sweep_pending = false;
        self.db.sweep();
        self.stats.sweeps.fetch_add(1, Ordering::Relaxed);
        let waiting: Vec<_> = self.after_sweep.drain(..).collect();
        self.queue.extend(waiting);
        true
    }

    /// Sends what can run to the pool; `true` when it sent or dropped anything.
    ///
    /// ## m5-t36-fr2 (2, ruling R-M5-89): while a sweep is pending no read of either lane
    /// starts, so the sweep waits at most for the reads already in flight; then the held reads
    /// go, immediate ones first. A background read also waits for a free slot.
    fn dispatch(&mut self) -> bool {
        if self.sweep_pending {
            return false;
        }
        let mut changed = false;
        let mut waiting = VecDeque::new();
        let (immediate, background): (VecDeque<_>, VecDeque<_>) = self
            .queue
            .drain(..)
            .partition(|j| j.lane() == Lane::Immediate);
        for job in immediate.into_iter().chain(background) {
            if job.cancelled() {
                changed = true;
                continue;
            }
            let Some(version) = self.files.get(&job.file()).map(|f| f.version) else {
                changed = true;
                match self.failed_opens.get(&job.file()) {
                    Some(v) => job.open_failed(*v),
                    None => job.not_open(),
                }
                continue;
            };
            let lane = job.lane();
            if lane == Lane::Background {
                if self.sweep_pending || self.background >= self.background_limit {
                    waiting.push_back(job);
                    continue;
                }
                self.background += 1;
                self.stats
                    .background
                    .store(self.background, Ordering::Relaxed);
            }
            changed = true;
            self.inflight += 1;
            self.stats.reads.fetch_add(1, Ordering::Relaxed);
            let a = self.db.analysis();
            let me = self.me.clone();
            let stats = self.stats.clone();
            // ## m5-t36-fr1 (minor): a job the pool drops without running is abandoned.
            let mut guard = Unrun(Some(job));
            let spawned = self.pool.spawn(Box::new(move || {
                let Some(job) = guard.0.take() else {
                    return;
                };
                // ## m5-t36-fr2 (3): `Finished` is sent however the job ends (unwinding too).
                let mut report = Report {
                    me,
                    lane,
                    next: None,
                };
                stats.wait_released();
                report.next = Some(job.run(a, version));
            }));
            if spawned.is_err() {
                self.inflight = self.inflight.saturating_sub(1);
                if lane == Lane::Background {
                    self.background = self.background.saturating_sub(1);
                }
            }
        }
        self.queue = waiting;
        changed
    }
}

// ## m5-t36-fr2 (3)
/// Tells the host a pool job ended, on drop: what it asks next, or nothing when it unwound.
struct Report {
    me: HostTx,
    lane: Lane,
    next: Option<Next>,
}

impl Drop for Report {
    fn drop(&mut self) {
        let next = self.next.take().unwrap_or(Next::Done);
        // The host is gone only when every holder let go: nothing to tell then.
        if let Some(tx) = self.me.upgrade() {
            let _ = tx.send(Cmd::Finished {
                lane: self.lane,
                next,
            });
        }
    }
}

// ## m5-t36-fr3
/// What a rebuild pass dropped.
enum Lost {
    Bridge(ConnId),
    Session(ConnId),
    File(FileId),
}

/// The test hook of `AnalysisHost::panic_on_open`: an `Open` (or a rebuild) of a text holding
/// the marker panics.
fn panic_on_marker(marker: Option<&str>, text: &str) {
    if let Some(m) = marker
        && text.contains(m)
    {
        panic!("an injected open panic");
    }
}

/// A read job not run yet: abandoned (its request answered) if dropped so.
struct Unrun(Option<Box<dyn ReadJob>>);

impl Drop for Unrun {
    fn drop(&mut self) {
        if let Some(job) = self.0.take() {
            job.abandon();
        }
    }
}

/// The text of `buffer` as the editor's offsets count it (without a byte-order mark), made on
/// the host thread.
fn text_of(buffer: &TextBuffer) -> Arc<str> {
    let len = buffer.len_bytes();
    let mut s = String::with_capacity(len);
    for c in buffer.chunks_in(0..len) {
        s.push_str(c);
    }
    Arc::from(s)
}

// ---- the readers -----------------------------------------------------------------------------

/// The `sql-ide` entries the readers call: completion, hover and the diagnostics aggregation
/// (Tasks 33a-35; same-wave stubs until they land, ADR 0010 `## m5-t36`). Tests swap them for
/// fakes (`SqlLanguageService::set_readers`, feature `test-support`).
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Readers {
    pub completion: CompletionReader,
    pub hover: HoverReader,
    pub diagnostics: DiagnosticsReader,
}

/// `sql_ide::completions`' shape.
pub type CompletionReader = fn(
    &Analysis,
    FileId,
    TextSize,
    Trigger,
    &CompletionConfig,
) -> Result<CompletionList, Cancelled>;
/// `sql_ide::hover::hover_with`'s shape. ## m5-t39: with the document's libpg_query oracle
/// (ADR 0010 `## m5-t35-fr1` I4: the card's problems are the squiggles').
pub type HoverReader = fn(
    &Analysis,
    FileId,
    TextSize,
    Option<&dyn PgFirstError>,
) -> Result<Option<HoverInfo>, Cancelled>;
/// `sql_ide::diagnostics::diagnostics_with`'s shape, flattened. ## m5-t39: with the
/// document's libpg_query oracle.
pub type DiagnosticsReader =
    fn(&Analysis, FileId, TextRange, Option<&dyn PgFirstError>) -> Result<Vec<Diag>, Cancelled>;

impl Default for Readers {
    fn default() -> Self {
        Readers {
            completion: sql_ide::completions,
            // ## m5-t39
            hover: sql_ide::hover::hover_with,
            diagnostics: diagnostics_with,
        }
    }
}

// ## m5-t39
/// `sql_ide::diagnostics::diagnostics_with`, flattened (the editor caps what it draws itself).
fn diagnostics_with(
    a: &Analysis,
    file: FileId,
    range: TextRange,
    pg: Option<&dyn PgFirstError>,
) -> Result<Vec<Diag>, Cancelled> {
    Ok(sql_ide::diagnostics::diagnostics_with(a, file, range, pg)?.into_items())
}

impl std::fmt::Debug for Readers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Readers").finish_non_exhaustive()
    }
}

/// What a read gave.
#[derive(Debug)]
pub(crate) enum Outcome<T> {
    /// The answer for the file's text at `version`.
    Ready { version: u64, value: T },
    /// The host's text was at another version than the request's (more edits came first): the
    /// request's offsets mean nothing there.
    Stale,
    /// A contained panic or a propagated panic: an empty result.
    Empty,
    // ## m5-t36-fr1 (I1)
    /// No answer: cancelled by writes more often than [`MAX_RETRIES`] in a row, or the host
    /// could not run it. Never an empty answer: what was shown stays, and it is asked again.
    GaveUp,
    // ## m5-t36-fr2 (1)
    /// The host does not hold the file (a reset lost it): the service sends `Open` again.
    NotOpen,
    // ## m5-t36-fr3 (minor 1)
    /// The file's `Open` for this editor version panicked: opened again only for a newer one.
    OpenFailed(u64),
}

/// Where a pool job puts its outcome for the UI thread's poller (which looks every
/// `READ_POLL`; nothing on the pool wakes a GPUI task, ADR 0010 `m5-t18-fr1` I1).
pub(crate) struct Slot<T>(Mutex<Option<Outcome<T>>>);

impl<T> Slot<T> {
    pub(crate) fn new() -> Arc<Slot<T>> {
        Arc::new(Slot(Mutex::new(None)))
    }

    fn put(&self, o: Outcome<T>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(o);
    }

    pub(crate) fn take(&self) -> Option<Outcome<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// One request's cancellation: a flag the host and the job read, and the salsa handle of the
/// snapshot it reads now (a newer request of the same kind cancels the older at once,
/// `Cancelled::Local`).
#[derive(Default)]
pub(crate) struct Ticket {
    cancelled: AtomicBool,
    handle: Mutex<Option<CancelHandle>>,
}

impl Ticket {
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        if let Some(h) = self
            .handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            h.cancel();
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Registers the snapshot a job reads; `false` when the request is already cancelled.
    fn reading(&self, a: &Analysis) -> bool {
        *self.handle.lock().unwrap_or_else(PoisonError::into_inner) = Some(a.cancel_handle());
        !self.is_cancelled()
    }

    fn done(&self) {
        *self.handle.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

type PointFn<T> = Box<dyn Fn(&Analysis, FileId) -> Result<T, Cancelled> + Send>;

/// A read at one place of the document (completion, hover): immediate lane, for exactly the
/// request's version.
pub(crate) struct PointRead<T: Send + 'static> {
    pub file: FileId,
    pub version: u64,
    pub entry: &'static str,
    pub read: PointFn<T>,
    pub slot: Arc<Slot<T>>,
    pub ticket: Arc<Ticket>,
    pub stats: Arc<HostStats>,
    pub tries: u8,
}

impl<T: Send + 'static> ReadJob for PointRead<T> {
    fn file(&self) -> FileId {
        self.file
    }

    fn lane(&self) -> Lane {
        Lane::Immediate
    }

    fn cancelled(&self) -> bool {
        self.ticket.is_cancelled()
    }

    fn run(mut self: Box<Self>, a: Analysis, version: u64) -> Next {
        debug_assert!(
            sql_text::stack::on_big_stack(),
            "a reader off the big stack"
        );
        if version != self.version {
            drop(a);
            self.slot.put(Outcome::Stale);
            return Next::Done;
        }
        if !self.ticket.reading(&a) {
            drop(a);
            return Next::Done;
        }
        self.stats.probe(self.entry);
        let r = catch_unwind(AssertUnwindSafe(|| (self.read)(&a, self.file)));
        // The snapshot goes before anything else: the host may be waiting to write.
        drop(a);
        self.ticket.done();
        match r {
            Ok(Ok(value)) => self.slot.put(Outcome::Ready { version, value }),
            Ok(Err(Cancelled::PendingWrite)) => {
                if self.tries < MAX_RETRIES && !self.ticket.is_cancelled() {
                    self.tries += 1;
                    return Next::Retry(self);
                }
                self.stats.gave_up.fetch_add(1, Ordering::Relaxed);
                self.slot.put(Outcome::GaveUp);
            }
            Ok(Err(Cancelled::PropagatedPanic)) | Err(_) => {
                self.stats.panicked(self.entry);
                self.slot.put(Outcome::Empty);
            }
            // Cancelled by its own ticket: nobody waits for it.
            Ok(Err(_)) => {}
        }
        Next::Done
    }

    fn abandon(self: Box<Self>) {
        self.slot.put(Outcome::GaveUp);
    }

    fn not_open(self: Box<Self>) {
        self.slot.put(Outcome::NotOpen);
    }

    fn open_failed(self: Box<Self>, version: u64) {
        self.slot.put(Outcome::OpenFailed(version));
    }
}

/// Which diagnostics a pass keeps (UI-EDIT-15 step 3: parse diagnostics at once, the others
/// 150 ms after the last edit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Stage {
    /// The own parser's errors.
    Parse,
    /// Everything else (resolution, libpg_query's first error, lint).
    Semantic,
}

impl Stage {
    // ## m5-t39 (the `## m5-t36` carry): the parse stage keeps every syntax item, ours and
    // libpg_query's (`sql_ide::diagnostics::is_syntax`: the editor's `Parse` source, R-M5-13's
    // hold); the semantic stage everything else.
    fn keeps(self, d: &Diag) -> bool {
        sql_ide::diagnostics::is_syntax(d) == (self == Stage::Parse)
    }
}

/// A diagnostics pass's answer: the diagnostics (document offsets) and whether the file is in
/// sema's viewport-only tier (R-M5-16, R-M5-82).
#[derive(Debug, Default)]
pub(crate) struct DiagAnswer {
    pub diags: Vec<Diag>,
    pub large: bool,
}

/// A diagnostics pass over the whole file in chunks of [`CHUNK_STATEMENTS`] statements with a
/// sweep between them, or over the viewport only in the viewport-only tier (background lane).
pub(crate) struct DiagPass {
    pub file: FileId,
    pub stage: Stage,
    pub read: DiagnosticsReader,
    // ## m5-t39
    /// The document's libpg_query oracle (asked only on PostgreSQL, by `sql-ide`).
    pub pg: Option<Arc<PgShared>>,
    /// The editor's viewport (its statements are read in the viewport-only tier).
    pub viewport: Option<TextRange>,
    pub slot: Arc<Slot<DiagAnswer>>,
    pub ticket: Arc<Ticket>,
    pub stats: Arc<HostStats>,
    pub tries: u8,
    /// The version the chunks so far read (a new text starts over).
    pub at: Option<u64>,
    /// The first statement of the next chunk.
    pub next: usize,
    pub acc: Vec<Diag>,
}

/// One step of a pass.
enum Step {
    Chunk,
    End { large: bool, statements: usize },
}

impl DiagPass {
    fn step(&mut self, a: &Analysis, version: u64) -> Result<Step, Cancelled> {
        // ## m5-t39
        let oracle = self.pg.as_ref().map(|p| p.at(version));
        let pg = oracle.as_ref().map(|o| o as &dyn PgFirstError);
        let large = a.is_large(self.file)?;
        if large {
            if let Some(v) = self.viewport {
                let mut got = (self.read)(a, self.file, v, pg)?;
                got.retain(|d| self.stage.keeps(d));
                self.acc = got;
            }
            return Ok(Step::End {
                large,
                statements: 0,
            });
        }
        let ranges = a.statement_ranges(self.file)?;
        let n = ranges.len();
        if self.next >= n {
            return Ok(Step::End {
                large,
                statements: n,
            });
        }
        let to = (self.next + CHUNK_STATEMENTS).min(n);
        let range = TextRange::new(ranges[self.next].start(), ranges[to - 1].end());
        let got = (self.read)(a, self.file, range, pg)?;
        for d in got {
            let seen = self
                .acc
                .iter()
                .any(|o| o.range == d.range && o.code == d.code);
            if self.stage.keeps(&d) && !seen {
                self.acc.push(d);
            }
        }
        self.next = to;
        Ok(if to < n {
            Step::Chunk
        } else {
            Step::End {
                large,
                statements: n,
            }
        })
    }
}

impl ReadJob for DiagPass {
    fn file(&self) -> FileId {
        self.file
    }

    fn lane(&self) -> Lane {
        Lane::Background
    }

    fn cancelled(&self) -> bool {
        self.ticket.is_cancelled()
    }

    fn run(mut self: Box<Self>, a: Analysis, version: u64) -> Next {
        debug_assert!(
            sql_text::stack::on_big_stack(),
            "a reader off the big stack"
        );
        if self.at != Some(version) {
            // The first chunk, or the text changed between chunks: start over.
            self.at = Some(version);
            self.next = 0;
            self.acc.clear();
        }
        if !self.ticket.reading(&a) {
            drop(a);
            return Next::Done;
        }
        self.stats.probe("diagnostics");
        let r = catch_unwind(AssertUnwindSafe(|| self.step(&a, version)));
        drop(a);
        self.ticket.done();
        match r {
            // ## m5-t36-fr1 (I1): a finished chunk is progress; the retries count per chunk.
            Ok(Ok(Step::Chunk)) => {
                self.tries = 0;
                Next::SweepThen(Some(self))
            }
            Ok(Ok(Step::End { large, statements })) => {
                let diags = std::mem::take(&mut self.acc);
                self.slot.put(Outcome::Ready {
                    version,
                    value: DiagAnswer { diags, large },
                });
                if statements > LRU_STATEMENTS {
                    Next::SweepThen(None)
                } else {
                    Next::Done
                }
            }
            Ok(Err(Cancelled::PendingWrite)) => {
                if self.tries < MAX_RETRIES && !self.ticket.is_cancelled() {
                    self.tries += 1;
                    return Next::Retry(self);
                }
                // ## m5-t36-fr1 (I1): never an empty list from a pass that did not finish.
                self.stats.gave_up.fetch_add(1, Ordering::Relaxed);
                self.slot.put(Outcome::GaveUp);
                Next::Done
            }
            Ok(Err(Cancelled::PropagatedPanic)) | Err(_) => {
                self.stats.panicked("diagnostics");
                self.slot.put(Outcome::Empty);
                Next::Done
            }
            Ok(Err(_)) => Next::Done,
        }
    }

    fn abandon(self: Box<Self>) {
        self.slot.put(Outcome::GaveUp);
    }

    fn not_open(self: Box<Self>) {
        self.slot.put(Outcome::NotOpen);
    }

    fn open_failed(self: Box<Self>, version: u64) {
        self.slot.put(Outcome::OpenFailed(version));
    }
}
