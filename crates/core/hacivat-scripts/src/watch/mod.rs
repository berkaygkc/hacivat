//! The library watcher (HV-SCRIPT-08; R-M4b-14, -16): OS events through `notify` and a
//! debounce thread of Hacivat's own (gatefix-1, below), or polling, reduced to dirty-path hints
//! that are reconciled against the disk (`lstat`, `DiskStamp`, settle). No `notify` type is
//! public.
//!
//! ## m4b-t01a-seams
//! Task 1a: the [`EventSource`] seam (`testing::FakeEventSource` drives the deterministic
//! tests) and the one way the OS debouncer is built, fixed by R-T0-2 (alg/28 C5, ADR 0009 D3):
//! `new_debouncer_opt::<_, RecommendedWatcher, NoCache>` with
//! `Config::default().with_follow_symlinks(false)`. Never `new_debouncer`, whose default
//! `FileIdMap` cache walks every added path with `follow_links(true)`, and never a following
//! config (`WatcherFollowsLinks`, `cargo xtask check-deps`).
//!
//! ## m4b-t09-watcher
//! Task 9 filled the seam (ADR 0009 `m4b-t09`):
//! 1. **Sources.** [`OsEventSource`] is the platform's recommended watcher, built through
//!    `new_debouncer_opt::<_, RecommendedWatcher, NoCache>` with [`watcher_config`], so no
//!    directory link is followed and no cache walks anything. A debounced event becomes one
//!    [`RawHint::Path`] per path; an event flagged for a rescan (FSEvents `MustScanSubDirs`,
//!    inotify `IN_Q_OVERFLOW`) becomes [`RawHint::Rescan`]; a watch-limit error becomes
//!    [`RawHint::Lost`]. Kinds are never trusted (alg/28 C3). [`PollEventSource`] hints each
//!    root every [`POLL_INTERVAL`], and the reconciler's scan finds what changed (not
//!    `notify`'s poll watcher, which misses same-second edits: [`poll`]).
//! 2. **Backend choice** ([`limits::backend_for`], R-M4b-14): a network file system or, on
//!    Linux, a library whose folders would take more than half the free inotify watches is
//!    polled. A source that fails to start, or reports [`RawHint::Lost`], is replaced by the
//!    poll source and the watcher says [`WatchEvent::BackendLost`] (then rescans).
//! 3. **Reconciliation** ([`Reconciler`]): a hint is a path, nothing more. A known file is
//!    looked at with `lstat` through [`pathsafe::join_with`] (every folder on the way
//!    re-validated, so nothing outside the library is touched); a folder, a link, the root or
//!    a new script name is reconciled by one [`scan`](crate::scan::scan) of the library (which
//!    never enters a directory link). Dot names, `node_modules`, other extensions and paths
//!    outside the root are dropped; a hint on `.git/index`, `HEAD` or `refs` is
//!    [`WatchEvent::RepositoryChanged`].
//! 4. **Settle** (alg/28 C6): a candidate is reported only when two looks one window apart
//!    agree; after [`WatchOpts::settle_tries`] looks it is reported as
//!    [`WatchEvent::Unsettled`].
//! 5. **Echo** ([`echo`]): a settled file whose `(len, mtime)` matches a recent write of
//!    Hacivat's is hashed and dropped when its whole stamp matches.
//! 6. **Renames** (alg/28 C4): a removal and a creation settled together whose content hash
//!    matches the removed file's last known hash (a tab read or saved it:
//!    [`Watcher::remember`]) are one [`WatchEvent::Renamed`].
//! 7. **Bounds:** more than [`MAX_HINTS_PER_WINDOW`] hints in one window, or more than
//!    [`HINT_CAPACITY`] waiting, is one [`WatchEvent::Rescan`]; undelivered events beyond
//!    [`MAX_OUTBOX`] collapse into one `Rescan` too.
//!
//! The watcher's own loop runs on a named thread (`hv-library-watch`, R-T9-5); the source is
//! unwatched and dropped on that thread, and the source's debounce thread is joined in the
//! source's `Drop`.
//!
//! ## m4b-t09-watcher fix round 1 (review I1-I8; rulings R-T9-2..R-T9-5)
//! - **Racily clean files** (R-T9-3): an equal `(len, mtime)` younger than [`RACY_WINDOW`] (or
//!   the time's granularity) proves nothing. A hinted file a tab has open is re-hashed; any
//!   other one is [`WatchEvent::PossiblyChanged`]. An echo needs an equal content hash.
//! - **Renames** pair on a unique hash only; identical files stay removals and creations.
//! - **Unchanged trouble is quiet:** a scan stopped at the same limit with the same files, or a
//!   root still gone, is no event; a change of that state is one `Rescan`.
//! - **Bursts** count distinct paths over an extending window and become one `Rescan` once
//!   quiet; nothing settles while hints keep arriving (at most 2 s).
//! - **Linux** watches folder by folder ([`OsEventSource::per_directory`], R-T9-4) over
//!   [`Reconciler::watch_dirs`], never recursively through `notify`.
//! - **Windows** gets a root hint every [`BACKSTOP`] (R-T9-2).
//! - **Drop** waits at most [`DROP_JOIN_BOUND`], then abandons a thread stuck in a file-system
//!   call.
//!
//! ## m4b-t09-watcher fix round 2 (re-review N1, N2, m-fr1-1..6)
//! - Only names that pass the name filter count toward a burst (never `node_modules`, dot
//!   folders or other extensions); counting restarts after each `Rescan`; an open file's
//!   change is never learned silently by a rescan (it settles and is reported).
//! - A sync that adds folders is followed by one root look; a hint the watcher pushes itself
//!   wakes it at once.
//! - `.git/logs/HEAD` counts as a repository change; a far-future time is not racy forever; a
//!   hint through a linked folder re-syncs the folder watches; a backstop look that finds an
//!   unannounced change re-arms the source ([`WatchEvent::BackendRearmed`]).
//!
//! ## m4b-t10-service fix round 3 (G2, R-T10-6; a Task 9 named exception in `watch/**`)
//! The library's manifest, `.hacivat/workspace.toml`, passes the name filter like the
//! repository names and is reported as [`WatchEvent::ManifestChanged`] (a hint on the
//! `.hacivat` folder itself too, which also re-learns the folders). It is watched on every
//! backend: a recursive OS watch sees it already; a per-folder source watches `.hacivat/`
//! (non-recursively, a real folder only, [`Reconciler::watch_dirs`]); the poll source `lstat`s
//! the file on each pass ([`poll`]). Nothing else under `.hacivat/` is reported.
//!
//! ## m4b-gatefix-1-idle (E12: the watcher's idle CPU ≈ 0)
//! The gate measured 130–240 ms of CPU per minute with three idle libraries: each
//! `notify-debouncer-full` 0.7 loop slept a fixed tick (`DEBOUNCE` / 4) and woke ~27 times a
//! second forever. [`OsEventSource`] now builds the platform watcher itself (still only with
//! [`watcher_config`], R-T0-2, at one reviewed site) and hands every event to its own debounce
//! thread (`hv-watch-debounce`), which blocks on its channel while nothing is pending: an idle
//! library wakes nothing. An event is delivered [`DEBOUNCE`] after it arrived (each path once
//! while it waits), at most one delivery per [`FLUSH_GAP`] during a burst; errors go out at
//! the next delivery. The thread delivers paths only, never kinds, so nothing is ever cancelled
//! (cifix-2's `NoCancel` wrapper existed only to stop the old debouncer cancelling a delete whose
//! FSEvents flags still said "created", and is gone with it). The Task 1a and Task 9 notes above
//! that name `new_debouncer_opt` describe the code before this change.

pub mod debounce;
pub mod echo;
pub mod limits;
pub mod poll;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc as mpsc_std;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use icu_normalizer::ComposingNormalizerBorrowed;
use notify::{RecommendedWatcher, RecursiveMode};
use tokio::sync::mpsc;

pub use self::debounce::{
    Debouncer, Flushed, HINT_CAPACITY, HintQueue, MAX_HINTS_PER_WINDOW, REPO_OP_MAX, SettleQueue,
    Taken,
};
pub use self::echo::{ECHO_TTL, EchoHandle, EchoTable};
pub use self::limits::{FsKind, backend_for, choose_backend, inotify_budget};
pub use self::poll::{POLL_INTERVAL, PollEventSource};
pub use crate::service::PollReason;

use crate::fileio::DiskStamp;
use crate::pathsafe::{self, JoinedKind, PathError, RelPath};
use crate::registry::LibraryRoot;
use crate::scan::{self, EntryKind, Fs, Limits, LinkState, MetaKind, RealFs, ScanResult};

/// The debounce window (alg/28 HV-SCRIPT-08 Decision).
pub const DEBOUNCE: Duration = Duration::from_millis(150);

/// One hint from an event source. Kinds are never trusted (alg/28 C3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawHint {
    /// Something may have changed at this absolute path.
    Path(PathBuf),
    /// Events were dropped or coalesced under this absolute path: rescan it.
    Rescan(PathBuf),
    /// The backend stopped working; the service falls back to polling.
    Lost,
}

/// Where an event source delivers its batches of hints (one batch per debounce window).
pub type HintSink = Box<dyn FnMut(Vec<RawHint>) + Send>;

/// Why a watch did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchError {
    // ## m4b-gatefix-1 (E9): renamed from the name Task 1a's stub gave it.
    /// The source was stopped (its backend dropped); it watches nothing more and is not reused.
    Stopped,
    /// The backend refused (the text is the backend's, never file contents).
    Backend(String),
}

/// A source of hints for library roots: the OS watcher, the poller, or a test fake.
pub trait EventSource: Send {
    /// Starts delivering hints for everything under `root` to `sink`.
    fn watch(&mut self, root: &Path, sink: HintSink) -> Result<(), WatchError>;
    /// Stops delivering hints for `root`; unknown roots are ignored.
    fn unwatch(&mut self, root: &Path);

    // ## m4b-t09-watcher fix round 1 (defaulted, so `testing::FakeEventSource` is unchanged).

    /// Whether the source watches folders one by one (Linux inotify, R-T9-4) and needs
    /// [`sync_dirs`](Self::sync_dirs) after every scan.
    fn per_dir(&self) -> bool {
        false
    }

    /// The folders under `root` to watch now: absolute, found by the watcher's own
    /// `lstat`-verified, link-free walk ([`Reconciler::watch_dirs`]). A source that watches
    /// per folder adds the new ones and drops the vanished ones, and answers how many it
    /// added (fix round 2, N2: the watcher then looks at the root once more, for files made
    /// before their folder's watch); an error means it cannot (the watch limit), and the
    /// watcher falls back to polling.
    fn sync_dirs(&mut self, root: &Path, dirs: &BTreeSet<PathBuf>) -> Result<usize, WatchError> {
        let _ = (root, dirs);
        Ok(0)
    }

    /// How the last look at `root` went: whether anything changed, and what its scans cost.
    /// The poll source paces itself on it (2 s, backing off to 30 s while idle).
    fn pace(&mut self, root: &Path, changed: bool, cost: Duration) {
        let _ = (root, changed, cost);
    }
}

/// The configuration every OS and poll watcher is built with: directory links are never
/// followed (R-T0-2).
pub(crate) fn watcher_config() -> notify::Config {
    notify::Config::default().with_follow_symlinks(false)
}

// ## m4b-gatefix-1-idle (E12 watcher idle CPU; replaces the `notify-debouncer-full` loop and
// cifix-2's `NoCancel` wrapper, which only existed to stop that debouncer cancelling paths)
/// The gap the debounce thread keeps between two deliveries while events keep arriving, so a
/// burst costs at most one delivery per gap (the old debouncer's tick, [`DEBOUNCE`] / 4).
pub const FLUSH_GAP: Duration = Duration::from_micros(37_500);

/// One thing the OS backend reported, as the debounce thread keeps it: a path, never a kind
/// (alg/28 C3). `None` stands for every watched root.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Item {
    /// Something may have changed at this path.
    Path(PathBuf),
    /// Events were dropped or coalesced (FSEvents `MustScanSubDirs`, inotify `IN_Q_OVERFLOW`):
    /// rescan the roots holding this path.
    Rescan(Option<PathBuf>),
    /// The backend stopped working (the watch limit) for the roots holding this path.
    Lost(Option<PathBuf>),
}

/// The items of one backend event: one per path, or a rescan when the event is flagged so.
fn items_of_event(ev: notify::Event) -> Vec<Item> {
    if ev.need_rescan() {
        if ev.paths.is_empty() {
            return vec![Item::Rescan(None)];
        }
        return ev
            .paths
            .into_iter()
            .map(|p| Item::Rescan(Some(p)))
            .collect();
    }
    ev.paths.into_iter().map(Item::Path).collect()
}

/// The items of one backend error: the watch limit is [`Item::Lost`]; any other error is a
/// look at its paths, or a rescan of every root when it names none.
fn items_of_error(e: notify::Error) -> Vec<Item> {
    let lost = matches!(e.kind, notify::ErrorKind::MaxFilesWatch);
    if e.paths.is_empty() {
        return vec![if lost {
            Item::Lost(None)
        } else {
            Item::Rescan(None)
        }];
    }
    e.paths
        .into_iter()
        .map(|p| {
            if lost {
                Item::Lost(Some(p))
            } else {
                Item::Path(p)
            }
        })
        .collect()
}

// ## m4b-gatefix-1-tail
/// Whether `p` names a repository's `.git/index.lock` (the reconciler decides whether it is
/// the library's own; this only skips the wait).
fn is_repository_lock(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n == REPOSITORY_LOCK)
        && p.parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(".git"))
}
// ## m4b-gatefix-1-tail

/// What the backend's handler hands the debounce thread.
enum Raw {
    Event(notify::Result<notify::Event>),
    Stop,
}

/// How often the debounce thread woke, and how many backend messages it received (a test
/// hook: idle means no wake at all).
#[derive(Debug, Default)]
struct Counts {
    wakes: AtomicU64,
    events: AtomicU64,
    // ## m4b-gatefix-1 fix round 1 (review I2)
    /// Items waiting for their delivery after the last wake (0: the thread is drained).
    pending: AtomicU64,
}

/// The debounce thread's counts (`test-support`): the idle proof reads them.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebounceCounts {
    /// Times the thread returned from waiting, for any reason.
    pub wakes: u64,
    /// Messages the backend sent it.
    pub events: u64,
    /// ## m4b-gatefix-1 fix round 1 (review I2): items waiting for delivery (0: drained, so
    /// no wake is due without a new event).
    pub pending: u64,
}

/// The pending items of the debounce thread, in arrival order (so their due times ascend),
/// each path at most once until it is delivered.
#[derive(Debug, Default)]
struct Pending {
    due: VecDeque<(Instant, Item)>,
    queued: HashSet<Item>,
    /// Errors go out on the next delivery, without the debounce wait.
    urgent: Vec<Item>,
}

impl Pending {
    fn absorb(&mut self, raw: notify::Result<notify::Event>, now: Instant) {
        match raw {
            Ok(ev) => {
                for item in items_of_event(ev) {
                    // ## m4b-gatefix-1-tail: git's index lock goes out without the debounce
                    // wait, so the reconciler looks at it while git still holds it and the
                    // whole operation is one burst (cifix-2's hold). A checkout shorter than
                    // the wait was otherwise over before the lock was looked at.
                    if matches!(&item, Item::Path(p) if is_repository_lock(p)) {
                        if !self.urgent.contains(&item) {
                            self.urgent.push(item);
                        }
                        continue;
                    }
                    // A path already waiting is delivered at its first due time, which is after
                    // this event too; the reconciler then looks at the disk as it is.
                    if self.queued.insert(item.clone()) {
                        self.due.push_back((now + DEBOUNCE, item));
                    }
                }
            }
            Err(e) => self.urgent.extend(items_of_error(e)),
        }
    }

    /// When the thread must wake next (`None`: nothing is pending, so it waits for a message
    /// and never wakes on its own).
    fn next_wake(&self, not_before: Option<Instant>) -> Option<Instant> {
        let first = if self.urgent.is_empty() {
            self.due.front().map(|(at, _)| *at)?
        } else {
            Instant::now()
        };
        Some(not_before.map_or(first, |nb| first.max(nb)))
    }

    /// The items due at `now`, oldest first.
    fn take_due(&mut self, now: Instant) -> Vec<Item> {
        let mut out = Vec::new();
        while self.due.front().is_some_and(|(at, _)| *at <= now) {
            if let Some((_, item)) = self.due.pop_front() {
                self.queued.remove(&item);
                out.push(item);
            }
        }
        out
    }
}

/// The debounce thread of one OS source (`hv-watch-debounce`). It blocks on its channel while
/// nothing is pending, so an idle library costs no wake-up at all; while events are pending it
/// wakes at the first one's due time ([`DEBOUNCE`] after it arrived), at most once per
/// [`FLUSH_GAP`].
struct DebounceThread {
    tx: mpsc_std::Sender<Raw>,
    handle: Option<JoinHandle<()>>,
    #[cfg(any(test, feature = "test-support"))]
    counts: Arc<Counts>,
}

impl DebounceThread {
    fn spawn(sinks: Sinks) -> std::io::Result<Self> {
        let (tx, rx) = mpsc_std::channel();
        let counts = Arc::new(Counts::default());
        let c = counts.clone();
        let handle = std::thread::Builder::new()
            .name("hv-watch-debounce".into())
            .spawn(move || debounce_loop(&rx, &sinks, &c))?;
        Ok(DebounceThread {
            tx,
            handle: Some(handle),
            #[cfg(any(test, feature = "test-support"))]
            counts,
        })
    }

    /// The backend's handler: every event or error goes to the thread.
    fn handler(&self) -> impl FnMut(notify::Result<notify::Event>) + Send + 'static {
        let tx = self.tx.clone();
        move |e| {
            // The thread is gone only after `stop`; a late event is moot then.
            let _ = tx.send(Raw::Event(e));
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn counts(&self) -> DebounceCounts {
        DebounceCounts {
            wakes: self.counts.wakes.load(Ordering::Relaxed),
            events: self.counts.events.load(Ordering::Relaxed),
            pending: self.counts.pending.load(Ordering::Relaxed),
        }
    }
}

impl Drop for DebounceThread {
    /// Stops the thread and joins it (it holds the sinks); pending items are dropped.
    fn drop(&mut self) {
        let _ = self.tx.send(Raw::Stop);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn debounce_loop(rx: &mpsc_std::Receiver<Raw>, sinks: &Sinks, counts: &Counts) {
    use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
    let mut pending = Pending::default();
    let mut not_before: Option<Instant> = None;
    loop {
        let first = match pending.next_wake(not_before) {
            // Nothing pending: sleep until the backend says something (no timer at all).
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        counts.wakes.fetch_add(1, Ordering::Relaxed);
        let mut next = match first {
            Ok(raw) => Some(raw),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Everything already queued joins this look (a burst is read in one go).
        while let Some(raw) = next {
            match raw {
                Raw::Stop => return,
                Raw::Event(e) => {
                    counts.events.fetch_add(1, Ordering::Relaxed);
                    pending.absorb(e, Instant::now());
                }
            }
            next = match rx.try_recv() {
                Ok(raw) => Some(raw),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            };
        }
        let now = Instant::now();
        if not_before.is_none_or(|nb| now >= nb) {
            let due = pending.take_due(now);
            let urgent = std::mem::take(&mut pending.urgent);
            // Paths first, then errors, as the old debouncer delivered them.
            if !due.is_empty() {
                route(sinks, &due);
            }
            if !urgent.is_empty() {
                route(sinks, &urgent);
            }
            if !due.is_empty() || !urgent.is_empty() {
                not_before = Some(now + FLUSH_GAP);
            }
        }
        // ## m4b-gatefix-1 fix round 1 (I2)
        let waiting = pending.due.len() + pending.urgent.len();
        counts.pending.store(
            u64::try_from(waiting).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }
}

/// The backend's watch calls, without its constructor (so a source can hold any backend).
trait RawWatch: Send {
    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()>;
    fn unwatch(&mut self, path: &Path) -> notify::Result<()>;
}

/// A backend behind [`RawWatch`] (a private wrapper, so no `notify` bound reaches an `impl`
/// for a public or generic type: `BackendInPublicApi`).
struct Native<W>(W);

impl<W: notify::Watcher + Send> RawWatch for Native<W> {
    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        self.0.watch(path, mode)
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        self.0.unwatch(path)
    }
}

/// The backend and its debounce thread; dropped together (the backend first, so nothing new
/// arrives, then the thread is stopped and joined).
struct OsBackend {
    watcher: Option<Box<dyn RawWatch>>,
    thread: Option<DebounceThread>,
}

impl Drop for OsBackend {
    fn drop(&mut self) {
        // The backend first: once it is gone nothing new reaches the thread.
        drop(self.watcher.take());
        drop(self.thread.take());
    }
}
// ## m4b-gatefix-1-idle

/// The OS event source: the platform's recommended watcher and one debounce thread.
pub struct OsEventSource {
    // ## m4b-t09-watcher: `Option` so that `Drop` can stop it (joining its thread), and the
    // per-root sinks its handler routes to.
    // ## m4b-gatefix-1-idle: Hacivat's own debounce thread instead of `notify-debouncer-full`.
    backend: Option<OsBackend>,
    sinks: Sinks,
    // ## m4b-t09-watcher fix round 1 (I5, R-T9-4): with `per_dir`, every folder is its own
    // non-recursive watch, added only for folders the watcher's walk verified.
    per_dir: bool,
    dirs: HashMap<PathBuf, BTreeSet<PathBuf>>,
}

impl OsEventSource {
    /// Builds the source the only allowed way (R-T0-2: [`watcher_config`], so no directory
    /// link is followed and nothing walks the tree). It watches nothing yet.
    ///
    /// ## m4b-t09-watcher fix round 1 (I5, R-T9-4): on Linux it watches folder by folder
    /// ([`per_directory`](Self::per_directory)); elsewhere it watches each root recursively.
    pub fn new() -> Result<Self, WatchError> {
        Self::build::<RecommendedWatcher>(cfg!(target_os = "linux"))
    }

    /// A source that never asks the backend for a recursive watch: the root and every folder
    /// [`EventSource::sync_dirs`] names get one non-recursive watch each. Linux's default
    /// (notify's recursive inotify walk follows a folder swapped for a link before it is
    /// watched, `walkdir`'s `follow_root_links`); on other systems for tests.
    pub fn per_directory() -> Result<Self, WatchError> {
        Self::build::<RecommendedWatcher>(true)
    }

    // ## m4b-gatefix-1-idle
    /// The debounce thread's counts so far (`test-support`; `None` once stopped).
    #[cfg(any(test, feature = "test-support"))]
    pub fn debounce_counts(&self) -> Option<DebounceCounts> {
        self.backend
            .as_ref()
            .and_then(|b| b.thread.as_ref())
            .map(DebounceThread::counts)
    }

    fn build<W: notify::Watcher + Send + 'static>(per_dir: bool) -> Result<Self, WatchError> {
        // ## m4b-t09-watcher: the handler routes each debounced batch to its root's sink.
        let sinks = Sinks::default();
        let thread =
            DebounceThread::spawn(sinks.clone()).map_err(|e| WatchError::Backend(e.to_string()))?;
        let watcher = new_watcher::<W>(thread.handler())?;
        Ok(OsEventSource {
            backend: Some(OsBackend {
                watcher: Some(Box::new(Native(watcher))),
                thread: Some(thread),
            }),
            sinks,
            per_dir,
            dirs: HashMap::new(),
        })
    }
}

/// The one place a backend is constructed, always with [`watcher_config`] (R-T0-2).
#[expect(
    clippy::disallowed_methods,
    reason = "R-T0-2: the one reviewed site; the backend is built with watcher_config() (follow_symlinks(false))"
)]
fn new_watcher<W: notify::Watcher>(
    handler: impl FnMut(notify::Result<notify::Event>) + Send + 'static,
) -> Result<W, WatchError> {
    W::new(handler, watcher_config()).map_err(|e| WatchError::Backend(e.to_string()))
}
// ## m4b-gatefix-1-idle

impl fmt::Debug for OsEventSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OsEventSource").finish_non_exhaustive()
    }
}

impl EventSource for OsEventSource {
    // ## m4b-t09-watcher: Task 1a's fail-closed stub replaced (named exception in this file).
    fn watch(&mut self, root: &Path, sink: HintSink) -> Result<(), WatchError> {
        // ## m4b-gatefix-1 (E9): a stopped source says so.
        let Some(watcher) = self.backend.as_mut().and_then(|b| b.watcher.as_mut()) else {
            return Err(WatchError::Stopped);
        };
        lock(&self.sinks).push((root.to_path_buf(), sink));
        let mode = if self.per_dir {
            RecursiveMode::NonRecursive
        } else {
            RecursiveMode::Recursive
        };
        if let Err(e) = watcher.watch(root, mode) {
            lock(&self.sinks).retain(|(r, _)| r != root);
            return Err(WatchError::Backend(e.to_string()));
        }
        if self.per_dir {
            self.dirs
                .insert(root.to_path_buf(), BTreeSet::from([root.to_path_buf()]));
        }
        Ok(())
    }

    fn unwatch(&mut self, root: &Path) {
        // Fix round 2 (m-fr1-3): for the last root of a per-folder source the whole backend is
        // stopped instead of unwatching thousands of folders one by one (the source is not
        // reused).
        let sole = lock(&self.sinks).iter().all(|(r, _)| r == root);
        if self.per_dir && sole {
            self.dirs.clear();
            drop(self.backend.take());
            lock(&self.sinks).clear();
            return;
        }
        if let Some(watcher) = self.backend.as_mut().and_then(|b| b.watcher.as_mut()) {
            for d in self.dirs.remove(root).unwrap_or_default() {
                if d != root {
                    let _ = watcher.unwatch(&d);
                }
            }
            let _ = watcher.unwatch(root);
        }
        lock(&self.sinks).retain(|(r, _)| r != root);
    }

    fn per_dir(&self) -> bool {
        self.per_dir
    }

    fn sync_dirs(&mut self, root: &Path, dirs: &BTreeSet<PathBuf>) -> Result<usize, WatchError> {
        if !self.per_dir {
            return Ok(0);
        }
        let (Some(watcher), Some(have)) = (
            self.backend.as_mut().and_then(|b| b.watcher.as_mut()),
            self.dirs.get_mut(root),
        ) else {
            return Ok(0);
        };
        let mut added = 0;
        let gone: Vec<PathBuf> = have
            .iter()
            .filter(|d| *d != root && !dirs.contains(*d))
            .cloned()
            .collect();
        for d in gone {
            // A folder that vanished is unwatched by the kernel already; errors are moot.
            let _ = watcher.unwatch(&d);
            have.remove(&d);
        }
        for d in dirs {
            if have.contains(d) || !d.starts_with(root) {
                continue;
            }
            match watcher.watch(d, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    have.insert(d.clone());
                    added += 1;
                }
                Err(e) if matches!(e.kind, notify::ErrorKind::MaxFilesWatch) => {
                    return Err(WatchError::Backend(e.to_string()));
                }
                // Gone (or not a folder any more) since the walk: the next walk decides.
                Err(_) => {}
            }
        }
        Ok(added)
    }
}
// ## m4b-t01a-seams

// ## m4b-t09-watcher

type Sinks = Arc<Mutex<Vec<(PathBuf, HintSink)>>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for OsEventSource {
    /// Stops the backend, then the debounce thread, and joins it (the sinks it holds go with
    /// it).
    fn drop(&mut self) {
        drop(self.backend.take());
        lock(&self.sinks).clear();
    }
}

/// Splits one delivery into hints per watched root and hands each root its hints.
///
/// ## m4b-t09-watcher fix round 1 (m10): a path goes to every root that holds it, so nested
/// libraries sharing one source each see their own subtree.
fn route(sinks: &Sinks, items: &[Item]) {
    let mut sinks = lock(sinks);
    let roots: Vec<PathBuf> = sinks.iter().map(|(r, _)| r.clone()).collect();
    let owners = |p: &Path| -> Vec<usize> {
        roots
            .iter()
            .enumerate()
            .filter(|(_, r)| p.starts_with(r))
            .map(|(i, _)| i)
            .collect()
    };
    let mut per: Vec<Vec<RawHint>> = vec![Vec::new(); roots.len()];
    for item in items {
        match item {
            Item::Path(p) => {
                for i in owners(p) {
                    per[i].push(RawHint::Path(p.clone()));
                }
            }
            Item::Rescan(None) => {
                for (i, r) in roots.iter().enumerate() {
                    per[i].push(RawHint::Rescan(r.clone()));
                }
            }
            Item::Rescan(Some(p)) => {
                for i in owners(p) {
                    per[i].push(RawHint::Rescan(roots[i].clone()));
                }
            }
            Item::Lost(None) => {
                for hints in &mut per {
                    hints.push(RawHint::Lost);
                }
            }
            Item::Lost(Some(p)) => {
                for i in owners(p) {
                    per[i].push(RawHint::Lost);
                }
            }
        }
    }
    let mut dead = Vec::new();
    for (i, ((_, sink), hints)) in sinks.iter_mut().zip(per).enumerate() {
        if hints.is_empty() {
            continue;
        }
        // ## m4b-gatefix-1 fix round 1 (review m2): a sink that panics would kill the debounce
        // thread and leave the library deaf. Its hints may be lost, so it is told the backend
        // is: the watcher falls back (and rescans), and the thread keeps serving every root.
        let sink = &mut **sink;
        if catch_unwind(AssertUnwindSafe(|| sink(hints))).is_err()
            && catch_unwind(AssertUnwindSafe(|| sink(vec![RawHint::Lost]))).is_err()
        {
            dead.push(i);
        }
    }
    // ## m4b-gatefix-1 fix round 2 (m-fr1-1): a sink that panics on `Lost` too is detached:
    // never called again, and dropped while `DETACHING` is set, so a watcher's own sink
    // ([`hint_sink`]) tells its watcher through its queue that the backend is lost.
    for i in dead.into_iter().rev() {
        let (_, sink) = sinks.remove(i);
        DETACHING.with(|d| d.set(true));
        drop(catch_unwind(AssertUnwindSafe(move || drop(sink))));
        DETACHING.with(|d| d.set(false));
    }
}

// ## m4b-gatefix-1 fix round 2 (m-fr1-1)
thread_local! {
    /// Set while [`route`] drops a sink it detached because it kept panicking.
    static DETACHING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Held by a watcher's own sink: when a source detaches that sink because it kept panicking,
/// the queue is told the backend is lost, so the watcher falls back to polling (and rescans)
/// and the service shows it. Dropped any other way (unwatch, a source replaced), it says
/// nothing.
struct DetachGuard(Arc<HintQueue>);

impl Drop for DetachGuard {
    fn drop(&mut self) {
        if DETACHING.with(std::cell::Cell::get) {
            let queue = &self.0;
            let _ = catch_unwind(AssertUnwindSafe(|| queue.push(vec![RawHint::Lost])));
        }
    }
}
// ## m4b-gatefix-1 fix round 2

/// How a library is watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// FSEvents, inotify or `ReadDirectoryChangesW`.
    Os,
    /// Hacivat's poll source, every [`POLL_INTERVAL`] or slower while idle.
    Poll(PollReason),
    /// ## m4b-t09-watcher fix round 1 (m4): the OS backend was lost and no fallback could
    /// watch the library either; nothing watches it (a diagnostic; Refresh still scans).
    Unwatched,
}

/// Why the OS backend was given up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostReason {
    /// The source refused to watch the root.
    StartFailed,
    /// The source reported that it stopped working (the watch limit was reached).
    Failed,
    /// ## m4b-t09-watcher fix round 1 (I5): the library has more folders than per-folder
    /// watches allow ([`WatchOpts::max_dirs`]), or the kernel refused one.
    WatchBudget,
    /// ## m4b-t09-watcher fix round 1 (m4): the fallback could not be built or could not
    /// watch; [`Backend::Unwatched`].
    NoFallback,
}

/// What the watcher reports, after reconciliation and echo filtering. Paths are files
/// (`.sql`/`.md`) relative to the library root; folders are implied by the files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// A known file has new contents (its stamp settled).
    Changed(RelPath),
    /// A new file appeared (its stamp settled).
    Created(RelPath),
    /// A known file is gone (it stayed gone for one window).
    Removed(RelPath),
    /// A removed file reappeared elsewhere with the same contents (alg/28 C4).
    Renamed { from: RelPath, to: RelPath },
    /// A file whose stamp was still changing after [`WatchOpts::settle_tries`] looks: treat
    /// it as changed or created, knowing a writer may still be at work (alg/28 step 5).
    Unsettled(RelPath),
    /// ## m4b-t09-watcher fix round 1 (I1, R-T9-3): a hint arrived for a known file whose
    /// `(len, mtime)` did not change, but whose time is too recent to prove it unchanged (the
    /// file system's time granularity, or 2 s), and whose contents were never hashed (no tab
    /// has it open). A tab that has it open re-reads or re-hashes it; nothing else needs to.
    PossiblyChanged(RelPath),
    /// Anything may have changed: rescan the library (a burst, a dropped-events signal, a
    /// root that moved or is gone, a scan that hit a limit).
    Rescan,
    /// The repository's index, `HEAD` or refs changed (refresh the status, HV-SCRIPT-11).
    RepositoryChanged,
    /// ## m4b-t10-service fix round 3 (G2, R-T10-6): the library's manifest,
    /// `.hacivat/workspace.toml`, or its folder changed (re-read the binding and aliases).
    ManifestChanged,
    /// The OS backend stopped; the library is polled from now on (a diagnostic).
    BackendLost(LostReason),
    /// ## m4b-t09-watcher fix round 2 (m-fr1-5): a backstop look found a change no event had
    /// announced, so the root's watch was set up again (a diagnostic: the backend had stopped
    /// silently, as `ReadDirectoryChangesW` can after an overflow).
    BackendRearmed,
}

/// One delivery of events.
pub type WatchBatch = Vec<WatchEvent>;

/// Undelivered events kept at most while the receiver is full; past it they collapse into one
/// [`WatchEvent::Rescan`].
pub const MAX_OUTBOX: usize = 10_000;

/// How a watcher works. `Default` is the R-M4b-14 / HV-SCRIPT-08 configuration.
#[derive(Clone)]
pub struct WatchOpts {
    /// The settle and burst window.
    pub window: Duration,
    pub max_hints_per_window: usize,
    pub hint_capacity: usize,
    /// Looks before a still-changing file is reported anyway.
    pub settle_tries: u32,
    /// The scan's limits (the same as the service's).
    pub limits: Limits,
    /// What the caller chose the source for (reported by [`Watcher::backend`]).
    pub backend: Backend,
    /// The file system the reconciler looks through (tests count the paths it is asked for).
    pub fs: Arc<dyn Fs + Send + Sync>,
    /// ## m4b-t09-watcher fix round 1 (I5): the most folders a per-folder source may watch
    /// (half the free inotify watches, R-M4b-14); past it the library is polled.
    pub max_dirs: usize,
    /// ## m4b-t09-watcher fix round 1 (I8, R-T9-2): a root hint this often, whatever the
    /// backend says (Windows: 30 s, because `ReadDirectoryChangesW` can stop silently).
    pub backstop: Option<Duration>,
}

/// The Windows backstop interval (R-T9-2).
pub const BACKSTOP: Duration = Duration::from_secs(30);

impl Default for WatchOpts {
    fn default() -> Self {
        WatchOpts {
            window: DEBOUNCE,
            max_hints_per_window: MAX_HINTS_PER_WINDOW,
            hint_capacity: HINT_CAPACITY,
            settle_tries: 10,
            limits: Limits::default(),
            backend: Backend::Os,
            fs: Arc::new(RealFs),
            max_dirs: 100_000,
            backstop: cfg!(windows).then_some(BACKSTOP),
        }
    }
}

impl fmt::Debug for WatchOpts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatchOpts")
            .field("window", &self.window)
            .field("max_hints_per_window", &self.max_hints_per_window)
            .field("hint_capacity", &self.hint_capacity)
            .field("settle_tries", &self.settle_tries)
            .field("limits", &self.limits)
            .field("backend", &self.backend)
            .field("max_dirs", &self.max_dirs)
            .field("backstop", &self.backstop)
            .finish_non_exhaustive()
    }
}

/// What a look at one file found (the scan's view of an entry).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    kind: EntryKind,
    link: LinkState,
    len: u64,
    mtime: SystemTime,
    dataless: bool,
    target: Option<RelPath>,
}

impl Seen {
    fn of(e: &scan::ScriptEntry) -> Seen {
        Seen {
            kind: e.kind,
            link: e.link,
            len: e.len,
            mtime: e.mtime,
            dataless: e.dataless,
            target: e.target.clone(),
        }
    }

    /// Equal for a reader: a file evicted to the cloud (or downloaded) has not changed.
    fn same_content(&self, o: &Seen) -> bool {
        self.kind == o.kind
            && self.link == o.link
            && self.len == o.len
            && self.mtime == o.mtime
            && self.target == o.target
    }

    fn hashable(&self) -> bool {
        self.link == LinkState::Plain && !self.dataless
    }
}

#[derive(Debug, Clone)]
struct Known {
    seen: Seen,
    /// The content hash when a tab or Hacivat's own write told us.
    hash: Option<u128>,
    /// ## m4b-t09-watcher fix round 1 (I1, R-T9-3): when it was last seen with this stamp
    /// (wall clock, taken before the look).
    seen_at: SystemTime,
}

#[derive(Debug, Clone)]
struct Candidate {
    last: Option<Seen>,
    tries: u32,
    /// Looked at by scans (a link, a new name, a folder change), not by `lstat`.
    via_scan: bool,
    // ## m5-t00b-scripts (PF-7, gatefix-1 r-fr2-1)
    /// An open file a rescan kept back (`learn_state`): that rescan learned every name the
    /// burst held, so it may settle while an ordinary burst still holds.
    kept: bool,
}

enum Look {
    Seen(Option<Seen>),
    /// Not a plain file any more (or a folder on the way changed): a scan decides.
    Escalate,
    RootGone,
}

/// What the name filter makes of a hint's path.
enum Named {
    Drop,
    Root,
    Repository,
    /// ## m4b-t10-service fix round 3 (G2): `.hacivat/workspace.toml`.
    Manifest,
    /// `.hacivat` itself (made, removed or replaced).
    ManifestFolder,
    Rel(RelPath),
    /// ## m4b-cifix-2-repo-op (review I1): `.git/index.lock`, which git holds for a whole
    /// checkout, merge or reset.
    RepositoryLock,
}

enum HintKind {
    Drop,
    Repository,
    Manifest,
    ManifestFolder,
    File(RelPath),
    Scan,
    // ## m5-t00b-scripts (PF-9)
    /// A script name the watcher does not know: a scan, paced to one per window.
    NewName,
}

/// ## m4b-t10-service fix round 3 (G2): the manifest's folder and file names (`manifest.rs`).
const MANIFEST_DIR: &str = ".hacivat";
const MANIFEST_FILE: &str = "workspace.toml";

/// What one scan says against the known files.
enum ScanOutcome {
    Diff(BTreeMap<RelPath, Option<Seen>>),
    /// The root or the limit state changed: the library was re-learned.
    Rescan,
    /// The root is still gone, or the scan stopped at the same limit with the same files.
    Quiet,
}

/// The names under `.git/` whose change means the status may have changed.
///
/// ## m4b-t09-watcher fix round 2 (m-fr1-1): `logs` too: `logs/HEAD` is appended on every move
/// of `HEAD`'s branch, so a ref-only change (`reset --soft`, `update-ref`) is seen.
const REPOSITORY_NAMES: [&str; 5] = ["index", "HEAD", "packed-refs", "refs", "logs"];

// ## m4b-cifix-2-repo-op (review I1, R-CI2-3)
/// The lock git holds on the index for a whole checkout, merge, reset or rebase step.
const REPOSITORY_LOCK: &str = "index.lock";
// ## m4b-cifix-2-repo-op

/// ## m4b-t09-watcher fix round 1 (I1, R-T9-3): below this age an equal `(len, mtime)` does not
/// prove a file unchanged; git calls such an entry "racily clean".
pub const RACY_WINDOW: Duration = Duration::from_secs(2);

/// The coarsest time step a modification time suggests: whole even seconds → 2 s (FAT), whole
/// seconds → 1 s (HFS+, ext3, many SMB servers), anything finer → none.
fn granularity(t: SystemTime) -> Duration {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) if d.subsec_nanos() == 0 && d.as_secs() % 2 == 0 => Duration::from_secs(2),
        Ok(d) if d.subsec_nanos() == 0 => Duration::from_secs(1),
        Ok(_) => Duration::ZERO,
        Err(_) => Duration::from_secs(2),
    }
}

/// Whether a file with time `mtime`, last seen with that stamp at `seen_at`, may have been
/// written again since without its `(len, mtime)` changing: its time is within the file
/// system's granularity, or within [`RACY_WINDOW`], of that look (or after it: clock skew).
///
/// ## m4b-t09-watcher fix round 2 (m-fr1-2): a time in the future is racy only while it is
/// within that window of the look; a file dated far ahead (clock skew, an extracted archive)
/// is not re-verified forever.
fn racy(mtime: SystemTime, seen_at: SystemTime) -> bool {
    let window = RACY_WINDOW.max(granularity(mtime));
    match seen_at.duration_since(mtime) {
        Ok(age) => age < window,
        Err(ahead) => ahead.duration() < window,
    }
}

// ## m4b-gatefix-1-tail (CI 45202154953 macOS, `git_checkout_2000_is_one_rescan`)
/// How long after a rescan a late hint can still fold into it ([`RescanTail`]); each folded
/// hint extends it this far again, up to [`TAIL_MAX`] after the rescan.
pub const TAIL: Duration = RACY_WINDOW;
/// The longest a rescan's tail lasts.
pub const TAIL_MAX: Duration = Duration::from_secs(30);
/// A file counts as written before a scan began only when its time is at least this much (or
/// its file system's granularity) earlier: a clock tick (Windows, ext4) never makes a write
/// after the scan look older than it.
pub const TICK_MARGIN: Duration = Duration::from_millis(100);

/// After a rescan, the backend may still deliver events the scan already saw. FSEvents under
/// load hands a `git checkout`'s per-file events over for a second or more; the burst rule had
/// ended at the rescan, so each late hint found a racily clean stamp (R-T9-3) and became a
/// `PossiblyChanged` (803 of them on the CI runner).
///
/// A late hint folds into the rescan when its file is one nobody has open (no hash), still has
/// exactly the stamp the watcher learned at or after the rescan's start (the rescan itself, or
/// a later scan of a folder hint), and its time is before the rescan began by more than
/// [`TICK_MARGIN`]: any write after that stamp was learned would carry a later time, so the
/// stamp cannot hide one. Anything else is looked at as before.
#[derive(Debug, Clone, Copy)]
struct RescanTail {
    /// When the rescan's scan began (the `seen_at` of what it learned).
    started: SystemTime,
    /// Folding stops after this.
    until: Instant,
    /// And never after this.
    cap: Instant,
}

impl RescanTail {
    fn new(started: SystemTime, now: Instant) -> Self {
        RescanTail {
            started,
            until: now + TAIL,
            cap: now + TAIL_MAX,
        }
    }

    /// Whether a look at `now` that found `obs`, for a file known as `known`, is the late
    /// delivery of an event the rescan already saw.
    fn folds(&self, obs: &Seen, known: &Known, now: Instant) -> bool {
        let before_scan = obs
            .mtime
            .checked_add(TICK_MARGIN.max(granularity(obs.mtime)))
            .is_some_and(|t| t <= self.started);
        now <= self.until
            && known.hash.is_none()
            && known.seen_at >= self.started
            && *obs == known.seen
            && before_scan
    }

    fn extend(&mut self, now: Instant) {
        self.until = (now + TAIL).min(self.cap);
    }
}
// ## m4b-gatefix-1-tail

// ## m4b-gatefix-1 fix round 1 (review m3)
/// Tabs' read stamps waiting for the watcher to learn them, at most.
const MAX_OPENED: usize = 1_024;
/// ## m4b-gatefix-1 fix round 2 (m-fr1-2): how long a tab's read stamp the watcher has not
/// learned keeps the file open. The watcher learns it within a settle or two; past this the
/// file is open only if a tab remembers it again (each read and save does).
/// ## m5-t00b-scripts (PF-8, gatefix-1 r-fr2-2): twice [`poll::MAX_POLL_INTERVAL`], so a
/// polled library at its slowest pace learns the stamp at a pass well before the entry goes
/// (it equalled one interval: the entry could go just before the pass that learns it).
pub const OPENED_TTL: Duration = Duration::from_secs(2 * poll::MAX_POLL_INTERVAL.as_secs());

/// At most this many open files are kept back from one rescan to be settled and reported on
/// their own (fix round 2, N1).
const MAX_OPEN_KEPT: usize = 256;

/// What the last [`Reconciler::tick`] did, for the watcher's bookkeeping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickInfo {
    /// Hints were looked at (the poll source paces itself on these ticks).
    pub saw_hints: bool,
    /// A scan ran (a per-folder source re-syncs its folders after one).
    pub scanned: bool,
    /// What the tick's scans cost.
    pub cost: Duration,
    /// ## m4b-t09-watcher fix round 2 (m-fr1-5): a backstop scan found a change no hint had
    /// announced: the source may have stopped silently (re-arm it).
    pub rearm: bool,
}

/// Hints in, events out: the deterministic heart of the watcher (clock-injected; tests drive
/// it with a real temp folder and chosen instants).
pub struct Reconciler {
    root: LibraryRoot,
    opts: WatchOpts,
    known: HashMap<RelPath, Known>,
    /// The NFC form of every known path that is not NFC itself (macOS keeps NFD names).
    nfc_alias: HashMap<String, RelPath>,
    /// The NFC form of every folder that holds a known file.
    folders: HashSet<String>,
    debouncer: Debouncer,
    settle: SettleQueue<RelPath>,
    candidates: BTreeMap<RelPath, Candidate>,
    scan_due: Option<Instant>,
    echo: EchoHandle,
    /// ## m4b-t09-watcher fix round 1 (I3): the limit the last scan stopped at, and the root
    /// problem it found, so an unchanged state is not one `Rescan` per poll pass.
    limited: Option<scan::LimitHit>,
    root_problem: Option<scan::RootProblem>,
    /// ## m4b-t09-watcher fix round 1 (I8, R-T9-2): the next backstop root hint.
    backstop_next: Option<Instant>,
    /// The wall clock at the start of the current tick (before any look).
    wall: SystemTime,
    /// ## m5-cm5-1: a pinned wall clock (`test-support`): the tick, the rescan and the
    /// folder scan read it instead of the real one, so a test fixes what is "racily clean".
    #[cfg(any(test, feature = "test-support"))]
    wall_pin: Option<SystemTime>,
    /// The tick's own clock (fix round 2: candidates a rescan keeps back are due from it).
    now: Instant,
    /// A hint arrived since the last backstop (m-fr1-5).
    hinted_since_backstop: bool,
    info: TickInfo,
    /// ## m4b-cifix-2-repo-op (review I1): while a repository operation runs, when the lock
    /// was last looked at (it is looked at again a window later, so a missed removal hint
    /// costs a window, never the 30 s bound).
    lock_checked: Option<Instant>,
    // ## m4b-t20-adversarial (named exception, the cifix-2 re-review's N3)
    /// The `index.lock` of the repository above the library (its git dir, as the status
    /// discovered and validated it; `hacivat_git::GitStatus::index_lock`), and when a counted
    /// hint last made the reconciler look at it.
    outer_lock: Option<PathBuf>,
    outer_looked: Option<Instant>,
    // ## m4b-gatefix-1-tail
    /// The last burst rescan's tail, while late hints may still fold into it.
    tail: Option<RescanTail>,
    /// When the last scan that learned the library began.
    learned_at: SystemTime,
    // ## m4b-gatefix-1 fix round 1 (review m3)
    /// Files a tab read at a stamp the watcher had not learned yet, with that stamp.
    /// ## m4b-gatefix-1 fix round 2 (m-fr1-2): with when the tab read it (wall clock); an
    /// entry goes once the watcher learns the stamp, or after [`OPENED_TTL`].
    opened: HashMap<RelPath, (DiskStamp, SystemTime)>,
    // ## m5-t00b-scripts (PF-9, gatefix-1 m-fr1-3)
    /// When the last scan of a tick ran (a scan diff or a rescan; tick clock).
    last_scan: Option<Instant>,
    /// A scan hints asked for less than a window after the last one: when it runs.
    scan_wanted: Option<Instant>,
}

impl fmt::Debug for Reconciler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reconciler")
            .field("known", &self.known.len())
            .field("candidates", &self.candidates.len())
            .finish_non_exhaustive()
    }
}

impl Reconciler {
    /// Scans the library once (names and metadata only) to know what is there.
    pub fn new(root: LibraryRoot, opts: WatchOpts) -> Self {
        let mut r = Reconciler {
            debouncer: Debouncer::with_max(opts.window, opts.max_hints_per_window),
            root,
            opts,
            known: HashMap::new(),
            nfc_alias: HashMap::new(),
            folders: HashSet::new(),
            settle: SettleQueue::default(),
            candidates: BTreeMap::new(),
            scan_due: None,
            echo: EchoHandle::default(),
            limited: None,
            root_problem: None,
            backstop_next: None,
            wall: SystemTime::now(),
            #[cfg(any(test, feature = "test-support"))]
            wall_pin: None,
            now: Instant::now(),
            hinted_since_backstop: false,
            info: TickInfo::default(),
            lock_checked: None,
            // ## m4b-t20-adversarial (named lines, N3)
            outer_lock: None,
            outer_looked: None,
            // ## m4b-gatefix-1-tail
            tail: None,
            learned_at: SystemTime::now(),
            // ## m4b-gatefix-1 fix round 1
            opened: HashMap::new(),
            // ## m5-t00b-scripts (PF-9)
            last_scan: None,
            scan_wanted: None,
        };
        let started = SystemTime::now();
        let s = r.scan();
        r.learn_state(&s, started);
        r
    }

    /// ## m5-cm5-1: the wall clock the watcher reads (the real one unless a test pinned it).
    fn wall_now(&self) -> SystemTime {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(t) = self.wall_pin {
            return t;
        }
        SystemTime::now()
    }

    /// Pins the wall clock every later tick, rescan and folder scan reads (`test-support`;
    /// the monotonic clock stays the caller's). Never used by a product path.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pin_wall_clock(&mut self, t: SystemTime) {
        self.wall_pin = Some(t);
    }

    /// The echo table the save path records into.
    pub fn echo(&self) -> EchoHandle {
        self.echo.clone()
    }

    /// Takes a hint that arrived at `at` (looked at by the next [`tick`](Self::tick)).
    ///
    /// ## m4b-t09-watcher fix round 2 (N1)
    /// A path hint first goes through the name filter `classify` starts with (string work
    /// only): a path outside the root, under a skipped folder (`node_modules`, `.git/objects`,
    /// any dot folder) or too deep is dropped here and never counts toward a burst. A name
    /// with another extension (build output, `*.js`) is still looked at, since it may be a
    /// folder, but is not counted either.
    pub fn push(&mut self, hint: RawHint, at: Instant) {
        let RawHint::Path(path) = hint else {
            self.debouncer.push(hint, at);
            return;
        };
        // ## m4b-gatefix-1 fix round 1 (R-GF-1): whether a tab has this file open.
        let mut open = false;
        let counted = match self.name_filter(&path) {
            Named::Drop => return,
            // ## m4b-cifix-2-repo-op (review I1)
            Named::RepositoryLock => {
                self.check_repository_lock(at);
                return;
            }
            Named::Root | Named::Repository | Named::Manifest | Named::ManifestFolder => true,
            Named::Rel(rel) => {
                let name = rel.name();
                let known = self.lookup(&rel);
                open = known.as_ref().is_some_and(|k| self.is_open(k));
                scan::script_kind(name).is_some() || !name.contains('.') || known.is_some()
            }
        };
        // ## m4b-t20-adversarial (named lines, N3): no hint ever names the lock of a
        // repository above the library (nothing outside the library is watched), so while
        // counted hints arrive it is looked at, at most once per window.
        if counted
            && self.outer_lock.is_some()
            && !self.debouncer.in_operation()
            && self.outer_looked.is_none_or(|t| at >= t + self.opts.window)
        {
            self.outer_looked = Some(at);
            self.check_repository_lock(at);
        }
        // ## m4b-gatefix-1 fix round 1 (R-GF-1): an open file's hint is never swallowed by an
        // overflowed burst nor held by a repository operation's quiet.
        if open {
            self.debouncer.push_open(path, at);
            return;
        }
        self.debouncer.push_path(path, at, counted);
    }

    // ## m4b-t20-adversarial (named exception, N3)
    /// The `index.lock` of the repository above the library, from its latest status (`None`:
    /// the library's own `.git` folder, or no repository).
    pub fn set_outer_lock(&mut self, lock: Option<PathBuf>) {
        if self.outer_lock != lock {
            self.outer_lock = lock;
            self.outer_looked = None;
        }
    }

    // ## m4b-cifix-2-repo-op (review I1, R-CI2-3)
    /// Whether git holds the index lock of a repository whose `.git` folder is the library's
    /// own (a real folder, not a link or a gitfile: nothing outside the library is looked at).
    /// A repository above the library root gives no such signal; its checkouts keep the
    /// ordinary burst rule.
    fn repository_lock_held(&self) -> bool {
        let fs = &*self.opts.fs;
        let git = self.root.canonical.join(".git");
        let local = matches!(fs.symlink_metadata(&git), Ok(m) if m.kind == MetaKind::Dir)
            && matches!(
                fs.symlink_metadata(&git.join(REPOSITORY_LOCK)),
                Ok(m) if m.kind == MetaKind::File
            );
        // ## m4b-t20-adversarial (named lines, N3): or the repository above the library holds
        // its lock (one `lstat` of a fixed path; never followed, never watched).
        local
            || self.outer_lock.as_ref().is_some_and(
                |lock| matches!(fs.symlink_metadata(lock), Ok(m) if m.kind == MetaKind::File),
            )
    }

    /// Looks at the index lock at `at` (a hint named it, or the operation's re-look is due):
    /// held, the debouncer counts one operation; gone, the operation ends, and the looks it
    /// held are due one window later (or an overflowed operation is one `Rescan`).
    fn check_repository_lock(&mut self, at: Instant) {
        if self.repository_lock_held() {
            // A lock that outlived its bound is stale: no new operation, and no re-look
            // every window, until it has been seen gone.
            self.debouncer.begin_operation(at);
            self.lock_checked = self.debouncer.in_operation().then_some(at);
            return;
        }
        self.lock_checked = None;
        let running = self.debouncer.in_operation();
        self.debouncer.end_operation(at);
        if !running {
            return;
        }
        // The held looks were scheduled at the operation's bound: release them now.
        let soon = at + self.opts.window;
        let late: Vec<RelPath> = self
            .settle
            .iter()
            .filter(|(_, t)| **t > soon)
            .map(|(rel, _)| rel.clone())
            .collect();
        for rel in late {
            self.settle.schedule(rel, soon);
        }
    }
    // ## m4b-cifix-2-repo-op

    /// The content stamp of `rel` as a tab read or saved it: kept while the file still has
    /// that length and time, so a later move of it can be paired by hash, and an edit that
    /// keeps its `(len, mtime)` is still seen (R-T9-3).
    pub fn remember(&mut self, rel: &RelPath, stamp: &DiskStamp) {
        if let Some(k) = self.known.get_mut(rel)
            && k.seen.len == stamp.len
            && k.seen.mtime == stamp.mtime
        {
            k.hash = Some(stamp.hash);
            self.opened.remove(rel);
            return;
        }
        // ## m4b-gatefix-1 fix round 1 (review m3): a tab read a stamp the watcher has not
        // learned yet (it opened the file within a settle of an external write). The file is
        // open from now on, and the hash is attached once the watcher learns that stamp.
        if self.opened.len() >= MAX_OPENED && !self.opened.contains_key(rel) {
            return;
        }
        self.opened.insert(rel.clone(), (*stamp, SystemTime::now()));
    }

    // ## m4b-gatefix-1 fix round 1 (review m3)
    /// Attaches a remembered hash once the watcher knows the stamp the tab read.
    fn adopt_opened(&mut self) {
        self.adopt_opened_at(SystemTime::now());
    }

    /// [`adopt_opened`](Self::adopt_opened) at wall time `wall`. ## m4b-gatefix-1 fix round 2
    /// (m-fr1-2): an entry whose stamp the watcher has not learned (the file changed again, or
    /// is not listed yet) stays open until [`OPENED_TTL`] after the read, then expires.
    fn adopt_opened_at(&mut self, wall: SystemTime) {
        if self.opened.is_empty() {
            return;
        }
        let known = &mut self.known;
        self.opened.retain(|rel, (stamp, read_at)| {
            if let Some(k) = known.get_mut(rel)
                && k.seen.len == stamp.len
                && k.seen.mtime == stamp.mtime
            {
                k.hash = Some(stamp.hash);
                return false;
            }
            wall.duration_since(*read_at)
                .is_ok_and(|age| age < OPENED_TTL)
                || wall < *read_at
        });
    }
    // ## m4b-gatefix-1 fix round 1

    // ## m5-t00b-scripts (PF-8; test doubles only)
    /// Whether a tab has `rel` open once the tabs' unlearned read stamps are looked at as of
    /// wall time `wall` (the TTL tests reach the wall clock this way; never in a product
    /// build).
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn is_open_at(&mut self, rel: &RelPath, wall: SystemTime) -> bool {
        self.adopt_opened_at(wall);
        self.is_open(rel)
    }
    // ## end m5-t00b-scripts

    /// ## m4b-t09-watcher fix round 1 (I8, R-T9-2): from `from` on, a root hint every
    /// [`WatchOpts::backstop`] (nothing when it is `None`).
    pub fn start_backstop(&mut self, from: Instant) {
        self.backstop_next = self.opts.backstop.map(|every| from + every);
    }

    /// When [`tick`](Self::tick) has work next.
    pub fn next_due(&self) -> Option<Instant> {
        // Settle looks wait while a burst is still arriving (never a busy wake-up).
        let hold = self.debouncer.hold_until();
        let held = |t: Option<Instant>| t.map(|t| hold.map_or(t, |h| t.max(h)));
        // Fix round 3 (R-T9-6): an open file's look is never held.
        let settle = self
            .settle
            .iter()
            .map(|(rel, t)| {
                // ## m4b-gatefix-1 fix round 2 (I-fr1-1): a present open file only.
                if self.settles_while_held(rel) {
                    *t
                } else {
                    hold.map_or(*t, |h| (*t).max(h))
                }
            })
            .min();
        [
            settle,
            // ## m5-t00b-scripts (PF-9): never sooner than a window after the last scan.
            held(self.scan_due).map(|t| self.after_last_scan(t)),
            self.scan_wanted,
            self.debouncer.due(),
            self.debouncer.pending_at(),
            self.backstop_next,
            // ## m4b-cifix-2-repo-op: the lock is looked at again a window later.
            self.lock_checked.map(|t| t + self.opts.window),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Whether a tab has `rel` open (its content hash is known: R-T9-6).
    fn is_open(&self, rel: &RelPath) -> bool {
        // ## m4b-gatefix-1 fix round 1 (m3): or one whose read stamp is not learned yet.
        self.known.get(rel).is_some_and(|k| k.hash.is_some()) || self.opened.contains_key(rel)
    }

    // ## m4b-gatefix-1 fix round 2 (re-review I-fr1-1; R-GF-1 as amended)
    /// Whether `rel`'s look settles while a burst or a repository operation holds the rest:
    /// an open file that is still there (an edit, R-T9-6 and R-GF-1). An open file found gone
    /// waits like any other, for the burst's rescan or the hold's end, so a move inside a
    /// checkout is paired with its new name (which the burst held) and never reported deleted
    /// first.
    ///
    /// ## m5-t00b-scripts (PF-7, gatefix-1 r-fr2-1): an open file found gone **by a rescan**
    /// (`learn_state` kept it) settles while an ordinary burst still holds: that rescan already
    /// learned the names the burst held, so a move is still paired by the service's scan, and
    /// a burst that never quiets no longer delays the removal to its end. While a repository
    /// operation runs it still waits (the operation's rescan comes at the lock's end).
    fn settles_while_held(&self, rel: &RelPath) -> bool {
        self.is_open(rel)
            && self
                .candidates
                .get(rel)
                .is_none_or(|c| c.last.is_some() || (c.kept && !self.debouncer.in_operation()))
    }
    // ## m4b-gatefix-1 fix round 2

    // ## m5-t00b-scripts (PF-9, gatefix-1 m-fr1-3)
    /// `t`, or a window after the last scan if that is later: scans are a window apart.
    fn after_last_scan(&self, t: Instant) -> Instant {
        self.last_scan.map_or(t, |l| t.max(l + self.opts.window))
    }
    // ## end m5-t00b-scripts

    /// The files known now (for tests and diagnostics).
    pub fn known_files(&self) -> usize {
        self.known.len()
    }

    /// What the last tick did.
    pub fn last_tick(&self) -> TickInfo {
        self.info
    }

    /// Looks at what arrived and at what is due at `now`; answers the settled events.
    pub fn tick(&mut self, now: Instant) -> Vec<WatchEvent> {
        let out = self.tick_inner(now);
        // ## m4b-gatefix-1 fix round 1 (m3): a tab's read stamp the tick just learned.
        self.adopt_opened();
        out
    }

    fn tick_inner(&mut self, now: Instant) -> Vec<WatchEvent> {
        self.wall = self.wall_now();
        self.now = now;
        self.info = TickInfo::default();
        // ## m4b-cifix-2-repo-op: an operation's lock is looked at again once per window, so
        // its end is seen even when no hint reports the removal.
        if self
            .lock_checked
            .is_some_and(|t| now >= t + self.opts.window)
        {
            self.check_repository_lock(now);
        }
        let mut repository = false;
        let mut manifest = false;
        let mut need_scan = false;
        let mut backstop_tick = false;
        // ## m5-t00b-scripts (PF-9): a hint named a new script (its scan is paced).
        let mut new_names = false;
        if let Some(due) = self.backstop_next
            && due <= now
        {
            need_scan = true;
            backstop_tick = !self.hinted_since_backstop;
            self.hinted_since_backstop = false;
            self.backstop_next = self.opts.backstop.map(|every| now + every);
        }
        for flushed in self.debouncer.flush(now) {
            match flushed {
                // The watcher switches the source; nothing to reconcile.
                Flushed::Lost => {}
                // ## m4b-gatefix-1-tail: late copies of what this rescan saw fold into it.
                Flushed::Rescan => {
                    let out = self.rescan();
                    self.tail = Some(RescanTail::new(self.learned_at, now));
                    return out;
                }
                Flushed::Paths(paths) => {
                    self.info.saw_hints = true;
                    self.hinted_since_backstop = true;
                    for p in paths {
                        match self.classify(&p) {
                            HintKind::Drop => {}
                            HintKind::Repository => repository = true,
                            HintKind::Manifest => manifest = true,
                            // Folder watches are re-synced after a scan.
                            HintKind::ManifestFolder => {
                                manifest = true;
                                need_scan = true;
                            }
                            HintKind::Scan => need_scan = true,
                            // ## m5-t00b-scripts (PF-9)
                            HintKind::NewName => new_names = true,
                            HintKind::File(rel) => match self.look(&rel) {
                                Look::RootGone => return self.rescan(),
                                Look::Escalate => need_scan = true,
                                Look::Seen(obs) => self.first_look(rel, obs, now),
                            },
                        }
                    }
                }
            }
        }

        // Fix round 1 (I7): while hints are still arriving, first looks happen but nothing
        // settles: a burst that overflows becomes one `Rescan`, never its first thousand files
        // one by one.
        let holding = self.debouncer.holding(now);
        let mut settled: Vec<(RelPath, Option<Seen>, bool)> = Vec::new();
        let mut due = self.settle.take_due(now);
        if holding {
            // Fix round 3 (R-T9-6): an open file settles even while a burst holds the rest;
            // the others wait for the hold's end (or the rescan, which drops them).
            let hold = self.debouncer.hold_until().unwrap_or(now);
            let (open, wait): (Vec<RelPath>, Vec<RelPath>) = due
                .into_iter()
                .partition(|rel| self.settles_while_held(rel));
            for rel in wait {
                self.settle.schedule(rel, hold);
            }
            due = open;
        }
        // ## m5-t00b-scripts (PF-9): a scan the hints asked for is coming (this tick, or put
        // off to a window after the last one).
        let scan_coming = need_scan || new_names || self.scan_wanted.is_some();
        for rel in due {
            let Some(c) = self.candidates.get(&rel).cloned() else {
                continue;
            };
            if c.via_scan {
                continue;
            }
            // ## m5-t00b-scripts (PF-9): a look that settles only when nothing holds (a gone
            // file, an unopened one) waits a window past the coming scan, which takes a changed
            // file over (a vanished name is then judged with the new names the hints announced,
            // so a rename is still paired). Present open files and the files a rescan kept
            // settle on their own, as before.
            if scan_coming && !self.settles_while_held(&rel) {
                self.settle
                    .schedule(rel, self.after_last_scan(now) + self.opts.window);
                continue;
            }
            match self.look(&rel) {
                Look::RootGone => return self.rescan(),
                Look::Escalate => {
                    self.candidates.remove(&rel);
                    need_scan = true;
                }
                Look::Seen(obs) => self.again(rel, c, obs, now, &mut settled),
            }
        }

        let mut scan_check = !holding && self.scan_due.is_some_and(|t| t <= now);
        // ## m5-t00b-scripts (PF-9, gatefix-1 m-fr1-3): the scan a new script's name asks for
        // runs only a window after the last scan; until then it waits (`scan_wanted`) and
        // covers every new name announced meanwhile, so a generator of new files costs one
        // library scan per window, not one per tick. The settle scan (`scan_due`) keeps the
        // same distance. Every other reason (the root, a folder, an escalated look, the
        // backstop) scans at once, as before, and takes a waiting scan along.
        let mut paced = new_names || self.scan_wanted.is_some_and(|t| t <= now);
        if !need_scan && (paced || scan_check) {
            let not_before = self.after_last_scan(now);
            if now < not_before {
                if paced {
                    self.scan_wanted = Some(not_before);
                }
                paced = false;
                scan_check = false;
            }
        }
        if need_scan || paced || scan_check {
            self.scan_wanted = None;
            let diff = match self.scan_diff() {
                ScanOutcome::Diff(diff) => diff,
                // The scan re-learned the library (and kept open files' changes back).
                ScanOutcome::Rescan => {
                    let mut out = vec![WatchEvent::Rescan];
                    if repository {
                        out.push(WatchEvent::RepositoryChanged);
                    }
                    if manifest {
                        out.push(WatchEvent::ManifestChanged);
                    }
                    return out;
                }
                ScanOutcome::Quiet => {
                    self.scan_due = None;
                    self.candidates.retain(|_, c| !c.via_scan);
                    BTreeMap::new()
                }
            };
            if backstop_tick && !diff.is_empty() {
                self.info.rearm = true;
            }
            if scan_check {
                let scanned: Vec<(RelPath, Candidate)> = self
                    .candidates
                    .iter()
                    .filter(|(_, c)| c.via_scan)
                    .map(|(r, c)| (r.clone(), c.clone()))
                    .collect();
                for (rel, c) in scanned {
                    match diff.get(&rel) {
                        Some(obs) => self.again(rel, c, obs.clone(), now, &mut settled),
                        // Equal to what is known again.
                        None => {
                            self.candidates.remove(&rel);
                        }
                    }
                }
            }
            for (rel, obs) in diff {
                let fresh = self.candidates.get(&rel).is_none_or(|c| !c.via_scan);
                if fresh && !settled.iter().any(|(r, _, _)| *r == rel) {
                    self.settle.remove(&rel);
                    self.candidates.insert(
                        rel,
                        Candidate {
                            last: obs,
                            tries: 0,
                            via_scan: true,
                            // ## m5-t00b-scripts (PF-7)
                            kept: false,
                        },
                    );
                }
            }
            let pending = self.candidates.values().any(|c| c.via_scan);
            if scan_check || self.scan_due.is_none() {
                self.scan_due = pending.then(|| now + self.opts.window);
            }
        }

        let mut out = self.report(settled, now);
        if repository {
            out.push(WatchEvent::RepositoryChanged);
        }
        if manifest {
            out.push(WatchEvent::ManifestChanged);
        }
        out
    }

    /// Forgets every pending look, re-learns the library from one scan and says `Rescan`.
    fn rescan(&mut self) -> Vec<WatchEvent> {
        // ## m5-t00b-scripts (PF-9)
        self.last_scan = Some(self.now);
        let started = self.wall_now();
        let s = self.scan();
        self.learn_state(&s, started);
        vec![WatchEvent::Rescan]
    }

    /// Takes a scan as the truth: the root and limit state, and (when the root is there) the
    /// known files, keeping the hashes of files that did not change.
    ///
    /// Every pending look is dropped. ## m4b-t09-watcher fix round 2 (N1): an open file (its
    /// hash is known) that changed or vanished is not learned silently: its old stamp is kept
    /// and it becomes a candidate, so it settles and is reported on its own (`Changed`,
    /// `Removed`), however many rescans a burst causes; at most [`MAX_OPEN_KEPT`] per rescan.
    fn learn_state(&mut self, s: &ScanResult, started: SystemTime) {
        // ## m4b-gatefix-1-tail: a new scan ends the last rescan's tail.
        self.learned_at = started;
        self.tail = None;
        self.candidates.clear();
        self.settle.clear();
        self.scan_due = None;
        // ## m5-t00b-scripts (PF-9): the scan it waited for is this one.
        self.scan_wanted = None;
        self.root_problem = s.root.clone();
        self.limited = s.stopped;
        if s.root.is_some() {
            return;
        }
        let mut old = std::mem::take(&mut self.known);
        let scanned: HashMap<RelPath, Seen> = files_of(s).collect();
        let mut kept: Vec<(RelPath, Option<Seen>)> = Vec::new();
        for (rel, k) in &old {
            if k.hash.is_none() || kept.len() >= MAX_OPEN_KEPT {
                continue;
            }
            match scanned.get(rel) {
                Some(seen) if seen.same_content(&k.seen) => {}
                // Stopped at a limit: absence proves nothing.
                None if s.stopped.is_some() => {}
                obs => kept.push((rel.clone(), obs.cloned())),
            }
        }
        self.known = scanned
            .into_iter()
            .map(|(rel, seen)| {
                let hash = old
                    .get(&rel)
                    .filter(|k| k.seen.same_content(&seen))
                    .and_then(|k| k.hash);
                (
                    rel,
                    Known {
                        seen,
                        hash,
                        seen_at: started,
                    },
                )
            })
            .collect();
        let due = self.now + self.opts.window;
        for (rel, obs) in kept {
            if let Some(k) = old.remove(&rel) {
                self.known.insert(rel.clone(), k);
            }
            self.candidates.insert(
                rel.clone(),
                Candidate {
                    last: obs,
                    tries: 0,
                    via_scan: false,
                    // ## m5-t00b-scripts (PF-7)
                    kept: true,
                },
            );
            self.settle.schedule(rel, due);
        }
        self.reindex();
    }

    fn scan(&self) -> ScanResult {
        scan::scan(&self.root, &self.opts.limits, &*self.opts.fs)
    }

    /// One scan against the known files.
    ///
    /// ## m4b-t09-watcher fix round 1 (I3): a root that is still gone, or a scan that stops
    /// at the same limit with the same files as before, is `Quiet`; only a change of that
    /// state is a `Rescan` (before, every poll pass of a library at its limit was one).
    fn scan_diff(&mut self) -> ScanOutcome {
        let started = self.wall_now();
        let clock = Instant::now();
        let s = self.scan();
        self.info.scanned = true;
        // ## m5-t00b-scripts (PF-9)
        self.last_scan = Some(self.now);
        self.info.cost += clock.elapsed();
        if let Some(problem) = &s.root {
            if self.root_problem.as_ref() == Some(problem) {
                return ScanOutcome::Quiet;
            }
            self.root_problem = Some(problem.clone());
            self.candidates.clear();
            self.settle.clear();
            self.scan_due = None;
            return ScanOutcome::Rescan;
        }
        if self.root_problem.is_some() || s.stopped != self.limited {
            self.learn_state(&s, started);
            return ScanOutcome::Rescan;
        }
        let now: HashMap<RelPath, Seen> = files_of(&s).collect();
        if s.stopped.is_some() {
            let same = now.len() == self.known.len()
                && now
                    .iter()
                    .all(|(rel, seen)| self.known.get(rel).is_some_and(|k| k.seen == *seen));
            if same {
                return ScanOutcome::Quiet;
            }
            self.learn_state(&s, started);
            return ScanOutcome::Rescan;
        }
        let mut diff = BTreeMap::new();
        for (rel, k) in self.known.iter_mut() {
            match now.get(rel) {
                None => {
                    diff.insert(rel.clone(), None);
                }
                Some(seen) if *seen != k.seen => {
                    diff.insert(rel.clone(), Some(seen.clone()));
                }
                // R-T9-3: an open file whose equal stamp is too recent to trust is looked at
                // again (and re-hashed when it settles).
                Some(seen) if k.hash.is_some() && racy(seen.mtime, k.seen_at) => {
                    diff.insert(rel.clone(), Some(seen.clone()));
                }
                Some(_) => k.seen_at = started,
            }
        }
        for (rel, seen) in now {
            if !self.known.contains_key(&rel) {
                diff.insert(rel, Some(seen));
            }
        }
        ScanOutcome::Diff(diff)
    }

    /// The first look at a known file after a hint.
    fn first_look(&mut self, rel: RelPath, obs: Option<Seen>, now: Instant) {
        // ## m4b-gatefix-1-tail (fix round 1, m3: an open file is never folded)
        let open = self.is_open(&rel);
        let known = self.known.get(&rel);
        if let (Some(tail), Some(s), Some(k)) = (self.tail.as_mut(), &obs, known)
            && !open
            && !self.candidates.contains_key(&rel)
            && tail.folds(s, k, now)
        {
            tail.extend(now);
            return;
        }
        // ## m4b-gatefix-1-tail
        let unchanged = match (&obs, known) {
            (Some(s), Some(k)) => *s == k.seen,
            (None, None) => true,
            _ => false,
        };
        // R-T9-3: a hint on a file whose equal stamp is too recent to prove anything.
        let racy_now = match (&obs, known) {
            (Some(s), Some(k)) => *s == k.seen && racy(s.mtime, k.seen_at),
            _ => false,
        };
        let pending = self.candidates.get(&rel);
        if unchanged && !racy_now && pending.is_none() {
            if let Some(k) = self.known.get_mut(&rel) {
                k.seen_at = self.wall;
            }
            return;
        }
        if pending.is_some_and(|c| c.via_scan) {
            // A scan is already settling it.
            return;
        }
        let tries = pending.map_or(0, |c| c.tries);
        // ## m5-t00b-scripts (PF-7): a later hint keeps what the rescan said of it.
        let kept = pending.is_some_and(|c| c.kept);
        self.candidates.insert(
            rel.clone(),
            Candidate {
                last: obs,
                tries,
                via_scan: false,
                kept,
            },
        );
        self.settle.schedule(rel, now + self.opts.window);
    }

    /// A later look at a candidate: settled when it agrees with the last one.
    fn again(
        &mut self,
        rel: RelPath,
        c: Candidate,
        obs: Option<Seen>,
        now: Instant,
        settled: &mut Vec<(RelPath, Option<Seen>, bool)>,
    ) {
        if obs == c.last {
            self.candidates.remove(&rel);
            settled.push((rel, obs, false));
        } else if c.tries + 1 >= self.opts.settle_tries {
            self.candidates.remove(&rel);
            settled.push((rel, obs, true));
        } else {
            if !c.via_scan {
                self.settle.schedule(rel.clone(), now + self.opts.window);
            }
            self.candidates.insert(
                rel,
                Candidate {
                    last: obs,
                    tries: c.tries + 1,
                    via_scan: c.via_scan,
                    // ## m5-t00b-scripts (PF-7)
                    kept: c.kept,
                },
            );
        }
    }

    /// Settled looks → events: renames paired by a unique hash, echoes dropped, racily clean
    /// files verified, the known files kept in step.
    fn report(
        &mut self,
        settled: Vec<(RelPath, Option<Seen>, bool)>,
        now: Instant,
    ) -> Vec<WatchEvent> {
        let wall = self.wall;
        let mut removed: Vec<RelPath> = Vec::new();
        let mut appeared: Vec<(RelPath, Seen, bool, bool)> = Vec::new(); // (rel, seen, new, forced)
        let mut verify: Vec<(RelPath, Seen, Known)> = Vec::new();
        for (rel, obs, forced) in settled {
            match (self.known.get(&rel), obs) {
                (None, None) => {}
                (Some(_), None) => removed.push(rel),
                (None, Some(s)) => appeared.push((rel, s, true, forced)),
                (Some(k), Some(s)) => {
                    if !k.seen.same_content(&s) {
                        appeared.push((rel, s, false, forced));
                    } else if racy(s.mtime, k.seen_at) {
                        verify.push((rel, s, k.clone()));
                    } else {
                        let hash = k.hash;
                        self.known.insert(
                            rel,
                            Known {
                                seen: s,
                                hash,
                                seen_at: wall,
                            },
                        );
                    }
                }
            }
        }
        if removed.is_empty() && appeared.is_empty() && verify.is_empty() {
            return Vec::new();
        }
        removed.sort();
        appeared.sort_by(|a, b| a.0.cmp(&b.0));
        verify.sort_by(|a, b| a.0.cmp(&b.0));

        let mut hashes: HashMap<RelPath, Option<DiskStamp>> = HashMap::new();
        let mut events = Vec::new();

        // Renames (fix round 1, I2): a removed file with a known hash and a new file of the
        // same length and hash, only when that hash is unique on both sides; an ambiguous
        // match (identical files) stays a removal and a creation.
        let mut removed_by_hash: HashMap<u128, Vec<RelPath>> = HashMap::new();
        let mut lens: HashSet<u64> = HashSet::new();
        for a in &removed {
            if let Some(Known {
                seen,
                hash: Some(h),
                ..
            }) = self.known.get(a)
            {
                removed_by_hash.entry(*h).or_default().push(a.clone());
                lens.insert(seen.len);
            }
        }
        let mut appeared_by_hash: HashMap<u128, Vec<RelPath>> = HashMap::new();
        if !removed_by_hash.is_empty() {
            for (b, s, new, _) in &appeared {
                if *new
                    && s.hashable()
                    && lens.contains(&s.len)
                    && let Some(st) = self.stamp_of(b, s, &mut hashes)
                {
                    appeared_by_hash.entry(st.hash).or_default().push(b.clone());
                }
            }
        }
        let mut pairs: Vec<(RelPath, RelPath)> = removed_by_hash
            .iter()
            .filter_map(
                |(h, froms)| match (froms.as_slice(), appeared_by_hash.get(h)) {
                    ([from], Some(tos)) if tos.len() == 1 => Some((from.clone(), tos[0].clone())),
                    _ => None,
                },
            )
            .collect();
        pairs.sort();
        let renamed_from: HashSet<RelPath> = pairs.iter().map(|(a, _)| a.clone()).collect();
        let paired: HashSet<RelPath> = pairs.iter().map(|(_, b)| b.clone()).collect();
        for (from, to) in pairs {
            events.push(WatchEvent::Renamed { from, to });
        }
        for a in &removed {
            self.known.remove(a);
            if !renamed_from.contains(a) {
                events.push(WatchEvent::Removed(a.clone()));
            }
        }

        for (rel, seen, new, forced) in appeared {
            let mut hash = None;
            let mut echo = false;
            if seen.hashable()
                && self
                    .echo
                    .lock()
                    .may_be_echo_at(&rel, seen.len, seen.mtime, now)
                && let Some(stamp) = self.stamp_of(&rel, &seen, &mut hashes)
            {
                hash = Some(stamp.hash);
                echo = self.echo.lock().is_echo_at(&rel, &stamp, now);
            }
            if paired.contains(&rel) {
                hash = hashes.get(&rel).copied().flatten().map(|s| s.hash);
            } else if !echo {
                events.push(if forced {
                    WatchEvent::Unsettled(rel.clone())
                } else if new {
                    WatchEvent::Created(rel.clone())
                } else {
                    WatchEvent::Changed(rel.clone())
                });
            }
            self.known.insert(
                rel,
                Known {
                    seen,
                    hash,
                    seen_at: wall,
                },
            );
        }

        // Racily clean (fix round 1, I1, R-T9-3): the stamp proves nothing. With a known hash
        // the file is hashed again: another hash is a change, unless it is Hacivat's own
        // write (the echo needs an equal content hash). Without one, nobody has it open, and
        // the consumer is told it may have changed.
        for (rel, seen, k) in verify {
            let mut hash = k.hash;
            match k.hash {
                Some(h) if seen.hashable() => match self.stamp_of(&rel, &seen, &mut hashes) {
                    Some(st) if st.hash == h => {}
                    Some(st) => {
                        hash = Some(st.hash);
                        if !self.echo.lock().is_echo_at(&rel, &st, now) {
                            events.push(WatchEvent::Changed(rel.clone()));
                        }
                    }
                    None => {
                        hash = None;
                        events.push(WatchEvent::PossiblyChanged(rel.clone()));
                    }
                },
                _ => events.push(WatchEvent::PossiblyChanged(rel.clone())),
            }
            self.known.insert(
                rel,
                Known {
                    seen,
                    hash,
                    seen_at: wall,
                },
            );
        }
        self.reindex();
        events
    }

    /// The stamp of the plain file `rel` (hashed at most once per report), when it still has
    /// the length and time `seen` says.
    fn stamp_of(
        &self,
        rel: &RelPath,
        seen: &Seen,
        cache: &mut HashMap<RelPath, Option<DiskStamp>>,
    ) -> Option<DiskStamp> {
        if let Some(hit) = cache.get(rel) {
            return *hit;
        }
        let stamp = match pathsafe::join_with(&*self.opts.fs, &self.root, rel) {
            Ok(j) if j.kind == JoinedKind::File && j.target.is_none() => {
                // ## m4b-t20-adversarial (named line, T9 m9): through folder handles.
                echo::stamp_if_len(&self.root.canonical, rel, seen.len)
                    .ok()
                    .flatten()
                    .filter(|s| s.mtime == seen.mtime)
            }
            _ => None,
        };
        cache.insert(rel.clone(), stamp);
        stamp
    }

    /// ## m4b-t09-watcher fix round 1 (I5, R-T9-4): the folders a per-folder source watches:
    /// the root, its `.git` folder (for `HEAD`, `index` and `packed-refs`; nothing below it),
    /// and every folder the scan would enter, found by our own walk through the [`Fs`] seam:
    /// `lstat` only, a link is never entered, skipped names (`.`, `node_modules`) and
    /// dataless folders are not watched, depth and names visited bounded like the scan.
    /// `Err(count)` once there are more than [`WatchOpts::max_dirs`].
    pub fn watch_dirs(&self) -> Result<BTreeSet<PathBuf>, usize> {
        let fs = &*self.opts.fs;
        let root = &self.root.canonical;
        let mut out = BTreeSet::from([root.clone()]);
        let git = root.join(".git");
        if fs
            .symlink_metadata(&git)
            .is_ok_and(|m| m.kind == MetaKind::Dir && !m.dataless)
        {
            // Fix round 2 (m-fr1-1): and `.git/logs`, for `logs/HEAD` (ref-only moves).
            let logs = git.join("logs");
            if fs
                .symlink_metadata(&logs)
                .is_ok_and(|m| m.kind == MetaKind::Dir && !m.dataless)
            {
                out.insert(logs);
            }
            out.insert(git);
        }
        // ## m4b-t10-service fix round 3 (G2): `.hacivat/`, for its `workspace.toml`.
        let manifest = root.join(MANIFEST_DIR);
        if fs
            .symlink_metadata(&manifest)
            .is_ok_and(|m| m.kind == MetaKind::Dir && !m.dataless)
        {
            out.insert(manifest);
        }
        let limits = &self.opts.limits;
        let mut visited = 0usize;
        let mut stack = vec![(root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if depth + 1 >= limits.max_depth {
                continue;
            }
            let Ok(names) = fs.read_dir(&dir, limits.max_visited) else {
                continue;
            };
            for name in names {
                visited += 1;
                if visited > limits.max_visited {
                    return Ok(out);
                }
                let Some(n) = name.to_str() else {
                    continue;
                };
                if pathsafe::is_skipped(n) || pathsafe::component(&name).is_err() {
                    continue;
                }
                let p = dir.join(n);
                if fs
                    .symlink_metadata(&p)
                    .is_ok_and(|m| m.kind == MetaKind::Dir && !m.dataless)
                {
                    out.insert(p.clone());
                    if out.len() > self.opts.max_dirs {
                        return Err(out.len());
                    }
                    stack.push((p, depth + 1));
                }
            }
        }
        Ok(out)
    }

    /// What a hint's path is to this library.
    /// The string-only part of [`classify`](Self::classify): no file-system call.
    fn name_filter(&self, path: &Path) -> Named {
        let rest = match path.strip_prefix(&self.root.canonical) {
            Ok(r) => r,
            Err(_) => match path.strip_prefix(&self.root.path) {
                Ok(r) => r,
                Err(_) => return Named::Drop,
            },
        };
        let mut parts: Vec<&str> = Vec::new();
        for c in rest.components() {
            let Component::Normal(name) = c else {
                return Named::Drop;
            };
            let Some(name) = name.to_str() else {
                return Named::Drop;
            };
            parts.push(name);
        }
        let Some(first) = parts.first() else {
            return Named::Root;
        };
        if first.eq_ignore_ascii_case(".git") {
            // ## m4b-cifix-2-repo-op (review I1)
            if parts.len() == 2 && parts[1] == REPOSITORY_LOCK {
                return Named::RepositoryLock;
            }
            let status = parts.get(1).is_some_and(|n| REPOSITORY_NAMES.contains(n));
            return if status {
                Named::Repository
            } else {
                Named::Drop
            };
        }
        // ## m4b-t10-service fix round 3 (G2): the manifest and its folder; nothing else in it.
        if first.eq_ignore_ascii_case(MANIFEST_DIR) {
            return match parts.get(1) {
                None => Named::ManifestFolder,
                Some(n) if parts.len() == 2 && n.eq_ignore_ascii_case(MANIFEST_FILE) => {
                    Named::Manifest
                }
                Some(_) => Named::Drop,
            };
        }
        if parts.iter().any(|p| pathsafe::is_skipped(p)) || parts.len() > self.opts.limits.max_depth
        {
            return Named::Drop;
        }
        match RelPath::parse(&parts.join("/")) {
            Ok(rel) => Named::Rel(rel),
            Err(_) => Named::Drop,
        }
    }

    fn classify(&self, path: &Path) -> HintKind {
        let rel = match self.name_filter(path) {
            // `.git/index.lock` is handled when it is pushed (`push`), never looked at here.
            Named::Drop | Named::RepositoryLock => return HintKind::Drop,
            Named::Root => return HintKind::Scan,
            Named::Repository => return HintKind::Repository,
            Named::Manifest => return HintKind::Manifest,
            Named::ManifestFolder => return HintKind::ManifestFolder,
            Named::Rel(rel) => rel,
        };
        if let Some(known) = self.lookup(&rel) {
            return HintKind::File(known);
        }
        if self.folders.contains(nfc(rel.as_str()).as_str()) {
            return HintKind::Scan;
        }
        if scan::script_kind(rel.name()).is_some() {
            // ## m5-t00b-scripts (PF-9)
            return HintKind::NewName;
        }
        match pathsafe::join_with(&*self.opts.fs, &self.root, &rel) {
            Ok(j) if j.kind == JoinedKind::Folder => HintKind::Scan,
            // Fix round 2 (m-fr1-4): a hint through a folder that became a link means a watch
            // may sit on its target; the scan re-syncs the folder watches, which drops it.
            Err(PathError::LinkOnPath) => HintKind::Scan,
            _ => HintKind::Drop,
        }
    }

    /// The known path a hint names, byte for byte or by its NFC form.
    fn lookup(&self, rel: &RelPath) -> Option<RelPath> {
        if self.known.contains_key(rel) {
            return Some(rel.clone());
        }
        let n = nfc(rel.as_str());
        if let Ok(as_nfc) = RelPath::parse(&n)
            && self.known.contains_key(&as_nfc)
        {
            return Some(as_nfc);
        }
        self.nfc_alias.get(n.as_str()).cloned()
    }

    /// `lstat` of a known file, through folders re-validated one by one.
    fn look(&self, rel: &RelPath) -> Look {
        let fs = &*self.opts.fs;
        match pathsafe::join_with(fs, &self.root, rel) {
            Ok(j) => match (j.kind, j.target.is_some()) {
                (JoinedKind::Absent, _) => Look::Seen(None),
                (JoinedKind::File, false) => {
                    let Some(kind) = scan::script_kind(rel.name()) else {
                        return Look::Escalate;
                    };
                    match fs.symlink_metadata(&j.path) {
                        Ok(m) if m.kind == MetaKind::File => Look::Seen(Some(Seen {
                            kind,
                            link: LinkState::Plain,
                            len: m.len,
                            mtime: m.mtime,
                            dataless: m.dataless,
                            target: None,
                        })),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Look::Seen(None),
                        _ => Look::Escalate,
                    }
                }
                _ => Look::Escalate,
            },
            Err(PathError::RootChanged | PathError::RootInEnvFolder) => Look::RootGone,
            Err(_) => Look::Escalate,
        }
    }

    fn reindex(&mut self) {
        self.nfc_alias.clear();
        self.folders.clear();
        for rel in self.known.keys() {
            let n = nfc(rel.as_str());
            for (i, _) in n.match_indices('/') {
                self.folders.insert(n[..i].to_string());
            }
            if n != rel.as_str() {
                self.nfc_alias.insert(n, rel.clone());
            }
        }
    }
}

fn files_of(s: &ScanResult) -> impl Iterator<Item = (RelPath, Seen)> + '_ {
    s.entries
        .iter()
        .filter(|e| e.kind != EntryKind::Folder)
        .map(|e| (e.rel.clone(), Seen::of(e)))
}

fn nfc(s: &str) -> String {
    ComposingNormalizerBorrowed::new_nfc()
        .normalize(s)
        .into_owned()
}

/// Builds the source to fall back to when the OS backend fails.
pub type Fallback = Box<dyn FnMut() -> Result<Box<dyn EventSource>, WatchError> + Send>;

/// The default fallback: the poll source.
fn poll_fallback() -> Fallback {
    Box::new(|| Ok(Box::new(PollEventSource::new()?) as Box<dyn EventSource>))
}

/// How long dropping a [`Watcher`] waits for its thread before abandoning it (I6).
pub const DROP_JOIN_BOUND: Duration = Duration::from_millis(250);

/// Watches one library: a source, the reconciler on its own thread, and the events delivered
/// to `sink`.
///
/// ## m4b-t09-watcher fix round 1 (I6)
/// Dropping it signals the thread to stop and waits at most [`DROP_JOIN_BOUND`] for it to end
/// (it ends at its next wake-up and then unwatches and drops its source); a thread stuck in a
/// file-system call (a hung network share) is abandoned, never waited for, and ends on its
/// own when the call returns. So a drop never blocks for long, on any thread.
pub struct Watcher {
    queue: Arc<HintQueue>,
    thread: Option<JoinHandle<()>>,
    done: std::sync::mpsc::Receiver<()>,
    echo: EchoHandle,
    backend: Arc<Mutex<Backend>>,
    token: Weak<()>,
}

impl fmt::Debug for Watcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Watcher")
            .field("backend", &self.backend())
            .finish_non_exhaustive()
    }
}

/// Whether a dropped watcher left anything running (for tests and diagnostics): its thread,
/// or a source still holding its hint queue.
#[derive(Debug, Clone)]
pub struct WatcherProbe {
    token: Weak<()>,
    queue: Weak<HintQueue>,
}

impl WatcherProbe {
    pub fn released(&self) -> bool {
        self.token.upgrade().is_none() && self.queue.upgrade().is_none()
    }
}

struct Running {
    root: LibraryRoot,
    window: Duration,
    queue: Arc<HintQueue>,
    source: Option<Box<dyn EventSource>>,
    fallback: Fallback,
    rec: Reconciler,
    sink: mpsc::Sender<WatchBatch>,
    outbox: Vec<WatchEvent>,
    backend: Arc<Mutex<Backend>>,
    // Dropped last (fields drop in order): the probe and the drop's wait see the end only
    // after the source is gone.
    _done: std::sync::mpsc::Sender<()>,
    _token: Arc<()>,
}

fn hint_sink(queue: &Arc<HintQueue>) -> HintSink {
    // ## m4b-gatefix-1 fix round 2 (m-fr1-1): the guard speaks only if a source detaches it.
    let guard = DetachGuard(queue.clone());
    Box::new(move |batch| guard.0.push(batch))
}

/// The folders a per-folder source must watch now, synced; `Err` when it cannot (too many
/// folders, or the kernel refused one).
fn sync_dirs(
    source: &mut dyn EventSource,
    rec: &Reconciler,
    root: &Path,
) -> Result<usize, LostReason> {
    if !source.per_dir() {
        return Ok(0);
    }
    let dirs = rec.watch_dirs().map_err(|_| LostReason::WatchBudget)?;
    source
        .sync_dirs(root, &dirs)
        .map_err(|_| LostReason::WatchBudget)
}

impl Watcher {
    /// Picks the backend for `root` (R-M4b-14: [`backend_for`]) and starts watching it.
    ///
    /// ## m4b-t09-watcher fix round 1 (m6): `opts.backend` set to `Backend::Poll(_)` by the
    /// caller (R-T9-1's per-library "poll" choice) is kept; otherwise the backend is measured.
    /// On Linux the per-folder budget ([`WatchOpts::max_dirs`]) is half the free inotify
    /// watches.
    pub fn open(
        root: LibraryRoot,
        mut opts: WatchOpts,
        sink: mpsc::Sender<WatchBatch>,
    ) -> Result<Watcher, WatchError> {
        if !matches!(opts.backend, Backend::Poll(_)) {
            opts.backend = backend_for(&root.canonical);
        }
        if let Some(free) = inotify_budget() {
            opts.max_dirs = usize::try_from(free / 2).unwrap_or(usize::MAX);
        }
        let source: Result<Box<dyn EventSource>, WatchError> = match opts.backend {
            Backend::Os => OsEventSource::new().map(|s| Box::new(s) as Box<dyn EventSource>),
            Backend::Poll(_) | Backend::Unwatched => {
                PollEventSource::new().map(|s| Box::new(s) as Box<dyn EventSource>)
            }
        };
        let source = source.unwrap_or_else(|e| Box::new(Refusing(e)));
        Watcher::start(root, opts, sink, source)
    }

    /// Starts watching `root` with `source`, falling back to polling if it fails.
    ///
    /// Blocks while the source registers the tree and while the library is scanned once: call
    /// it off the UI thread and off an async executor (the core runtime's blocking pool).
    pub fn start(
        root: LibraryRoot,
        opts: WatchOpts,
        sink: mpsc::Sender<WatchBatch>,
        source: Box<dyn EventSource>,
    ) -> Result<Watcher, WatchError> {
        Watcher::start_with_fallback(root, opts, sink, source, poll_fallback())
    }

    /// [`start`](Self::start) with the source to fall back to.
    pub fn start_with_fallback(
        root: LibraryRoot,
        opts: WatchOpts,
        sink: mpsc::Sender<WatchBatch>,
        mut source: Box<dyn EventSource>,
        mut fallback: Fallback,
    ) -> Result<Watcher, WatchError> {
        let queue = Arc::new(HintQueue::new(opts.hint_capacity));
        let mut outbox = Vec::new();
        let mut backend = opts.backend;
        if let Err(e) = source.watch(&root.canonical, hint_sink(&queue)) {
            let mut polled = fallback().map_err(|_| e.clone())?;
            polled.watch(&root.canonical, hint_sink(&queue))?;
            source = polled;
            backend = Backend::Poll(PollReason::BackendLost);
            outbox.push(WatchEvent::BackendLost(LostReason::StartFailed));
        }
        // After the watch: a change between the scan and the first event is seen either by the
        // scan or by a hint.
        let window = opts.window;
        let mut rec = Reconciler::new(root.clone(), opts);
        let start = Instant::now();
        if let Err(reason) = sync_dirs(source.as_mut(), &rec, &root.canonical) {
            // Too many folders for one watch each: poll from the start.
            source.unwatch(&root.canonical);
            let mut polled = fallback()?;
            polled.watch(&root.canonical, hint_sink(&queue))?;
            source = polled;
            backend = Backend::Poll(PollReason::WatchBudget);
            outbox.push(WatchEvent::BackendLost(reason));
        } else if source.per_dir() {
            // Folders made between the scan and their watch: one look once they are watched.
            rec.push(RawHint::Path(root.canonical.clone()), start);
        }
        if backend == Backend::Os {
            rec.start_backstop(start);
        }
        let echo = rec.echo();
        let backend = Arc::new(Mutex::new(backend));
        let token = Arc::new(());
        let probe = Arc::downgrade(&token);
        let (done_tx, done) = std::sync::mpsc::channel();
        let running = Running {
            root,
            window,
            queue: queue.clone(),
            source: Some(source),
            fallback,
            rec,
            sink,
            outbox,
            backend: backend.clone(),
            _done: done_tx,
            _token: token,
        };
        let thread = std::thread::Builder::new()
            .name("hv-library-watch".into())
            .spawn(move || running.run())
            .map_err(|e| WatchError::Backend(e.to_string()))?;
        Ok(Watcher {
            queue,
            thread: Some(thread),
            done,
            echo,
            backend,
            token: probe,
        })
    }

    /// The table `fileio::save_with_echo`'s callback records into.
    pub fn echo(&self) -> EchoHandle {
        self.echo.clone()
    }

    /// The content stamp a tab read or saved: for rename pairing, and so an edit that keeps
    /// the file's `(len, mtime)` is still seen (R-T9-3).
    pub fn remember(&self, rel: RelPath, stamp: DiskStamp) {
        self.queue.remember(rel, stamp);
    }

    // ## m4b-t20-adversarial (named exception, N3)
    /// The `index.lock` of the repository above the library, from its latest status
    /// (`hacivat_git::GitStatus::index_lock`; `None` when there is none): the watcher looks at
    /// it, at most once per window, while counted hints arrive, so a checkout there is one
    /// burst. Nothing outside the library is watched.
    pub fn set_outer_lock(&self, lock: Option<PathBuf>) {
        self.queue.set_outer_lock(lock);
    }

    /// How the library is watched now.
    pub fn backend(&self) -> Backend {
        *lock(&self.backend)
    }

    /// A probe that tells whether everything this watcher started has stopped.
    pub fn probe(&self) -> WatcherProbe {
        WatcherProbe {
            token: self.token.clone(),
            queue: Arc::downgrade(&self.queue),
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.queue.stop();
        let Some(thread) = self.thread.take() else {
            return;
        };
        match self.done.recv_timeout(DROP_JOIN_BOUND) {
            // The thread has dropped everything it held: the join returns at once.
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
            }
            // Stuck (a hung file-system call): abandoned; it ends when the call returns.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => drop(thread),
        }
    }
}

impl Running {
    fn run(mut self) {
        loop {
            let retry = (!self.outbox.is_empty()).then(|| Instant::now() + self.window);
            let wake = match (self.rec.next_due(), retry) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let Some(taken) = self.queue.take(wake) else {
                break;
            };
            let now = Instant::now();
            for (rel, stamp) in &taken.remembered {
                self.rec.remember(rel, stamp);
            }
            // ## m4b-t20-adversarial (named lines, N3)
            if let Some(lock) = taken.outer_lock {
                self.rec.set_outer_lock(lock);
            }
            if taken.overflowed {
                self.rec
                    .push(RawHint::Rescan(self.root.canonical.clone()), now);
            }
            let mut lost = false;
            for hint in taken.hints {
                if hint == RawHint::Lost {
                    lost = true;
                } else {
                    self.rec.push(hint, now);
                }
            }
            if lost {
                self.fall_back(now, LostReason::Failed);
            }
            let events = self.rec.tick(now);
            let info = self.rec.last_tick();
            if let Some(source) = self.source.as_mut() {
                let synced = if info.scanned {
                    sync_dirs(source.as_mut(), &self.rec, &self.root.canonical)
                } else {
                    Ok(0)
                };
                match synced {
                    Err(reason) => self.fall_back(now, reason),
                    Ok(added) => {
                        if added > 0 {
                            // Fix round 2 (N2): files made in those folders before their
                            // watches were added; one more look, as `start` does.
                            self.rec
                                .push(RawHint::Path(self.root.canonical.clone()), now);
                        }
                        if info.saw_hints || !events.is_empty() {
                            source.pace(&self.root.canonical, !events.is_empty(), info.cost);
                        }
                    }
                }
            }
            if info.rearm && *lock(&self.backend) == Backend::Os {
                self.rearm(now);
            }
            self.outbox.extend(events);
            if !self.deliver() {
                break;
            }
        }
        if let Some(mut source) = self.source.take() {
            source.unwatch(&self.root.canonical);
        }
    }

    /// The source stopped working (or cannot watch every folder): poll instead, say so, and
    /// rescan what may have been missed.
    fn fall_back(&mut self, now: Instant, reason: LostReason) {
        if matches!(*lock(&self.backend), Backend::Poll(_) | Backend::Unwatched) {
            // Already the fallback: keep it (there is nothing further to fall back to) and
            // rescan what it may have missed.
            self.rec
                .push(RawHint::Rescan(self.root.canonical.clone()), now);
            return;
        }
        if let Some(mut old) = self.source.take() {
            old.unwatch(&self.root.canonical);
        }
        if let Ok(mut polled) = (self.fallback)()
            && polled
                .watch(&self.root.canonical, hint_sink(&self.queue))
                .is_ok()
        {
            self.source = Some(polled);
        }
        // Fix round 1 (m4): say so when nothing watches the library any more.
        let (backend, reason) = match (&self.source, reason) {
            (None, _) => (Backend::Unwatched, LostReason::NoFallback),
            (Some(_), LostReason::WatchBudget) => (
                Backend::Poll(PollReason::WatchBudget),
                LostReason::WatchBudget,
            ),
            (Some(_), r) => (Backend::Poll(PollReason::BackendLost), r),
        };
        *lock(&self.backend) = backend;
        self.outbox.push(WatchEvent::BackendLost(reason));
        self.rec
            .push(RawHint::Rescan(self.root.canonical.clone()), now);
    }

    /// Fix round 2 (m-fr1-5): sets the root's watch up again after a backstop look found an
    /// unannounced change; falls back to polling if that fails.
    fn rearm(&mut self, now: Instant) {
        let Some(source) = self.source.as_mut() else {
            return;
        };
        source.unwatch(&self.root.canonical);
        if source
            .watch(&self.root.canonical, hint_sink(&self.queue))
            .is_ok()
        {
            self.outbox.push(WatchEvent::BackendRearmed);
        } else {
            self.fall_back(now, LostReason::Failed);
        }
    }

    /// Hands the outbox to the receiver; `false` once nobody listens.
    fn deliver(&mut self) -> bool {
        if self.outbox.is_empty() {
            return true;
        }
        if self.outbox.len() > MAX_OUTBOX {
            let mut kept: Vec<WatchEvent> = self
                .outbox
                .drain(..)
                .filter(|e| matches!(e, WatchEvent::BackendLost(_)))
                .collect();
            kept.push(WatchEvent::Rescan);
            self.outbox = kept;
        }
        match self.sink.try_send(std::mem::take(&mut self.outbox)) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(batch)) => {
                self.outbox = batch;
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }
}

/// A source that could not be built: every watch fails, so the watcher falls back.
struct Refusing(WatchError);

impl EventSource for Refusing {
    fn watch(&mut self, _root: &Path, _sink: HintSink) -> Result<(), WatchError> {
        Err(self.0.clone())
    }

    fn unwatch(&mut self, _root: &Path) {}
}
// ## m4b-t09-watcher

#[cfg(test)]
mod tests {
    use super::*;

    use notify::event::{Event, EventKind, Flag};

    #[test]
    fn follow_symlinks_is_off() {
        assert!(!watcher_config().follow_symlinks());
        assert_eq!(DEBOUNCE, Duration::from_millis(150));
    }

    /// m1 hardening (carries-w1 T9), as it stands after gatefix-1: the backend is notify's own
    /// recommended watcher (no cache exists any more to walk anything).
    #[test]
    fn the_backend_is_notifys_recommended_watcher() {
        let watcher = std::any::type_name::<RecommendedWatcher>();
        assert!(watcher.starts_with("notify::"), "{watcher}");
    }

    fn sinks_for(root: &Path) -> (Sinks, Arc<Mutex<Vec<Vec<RawHint>>>>) {
        let got: Arc<Mutex<Vec<Vec<RawHint>>>> = Arc::default();
        let seen = got.clone();
        let sinks = Sinks::default();
        lock(&sinks).push((root.to_path_buf(), Box::new(move |b| lock(&seen).push(b))));
        (sinks, got)
    }

    #[test]
    fn rescan_flag_becomes_a_rescan_hint() {
        // FSEvents `MustScanSubDirs` and inotify `IN_Q_OVERFLOW` arrive as `Flag::Rescan` with
        // no path (notify `fsevent.rs:116`, `inotify.rs:213`).
        let root = Path::new("/lib");
        let (sinks, got) = sinks_for(root);
        let ev = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        route(&sinks, &items_of_event(ev));
        assert_eq!(*lock(&got), vec![vec![RawHint::Rescan(root.into())]]);
    }

    #[test]
    fn watch_limit_error_is_lost_and_other_errors_rescan() {
        let root = Path::new("/lib");
        let (sinks, got) = sinks_for(root);
        let limit = notify::Error::new(notify::ErrorKind::MaxFilesWatch).add_path("/lib/d".into());
        let other = notify::Error::generic("boom");
        let pathed = notify::Error::generic("denied").add_path("/lib/x".into());
        let items: Vec<Item> = [limit, other, pathed]
            .into_iter()
            .flat_map(items_of_error)
            .collect();
        route(&sinks, &items);
        assert_eq!(
            *lock(&got),
            vec![vec![
                RawHint::Lost,
                RawHint::Rescan(root.into()),
                RawHint::Path("/lib/x".into())
            ]]
        );
    }

    #[test]
    /// Fix round 1 (m10): nested libraries sharing a source both see the inner subtree.
    fn paths_go_to_every_root_that_holds_them_and_outside_paths_nowhere() {
        let outer = Path::new("/lib");
        let (sinks, outer_got) = sinks_for(outer);
        let inner_got: Arc<Mutex<Vec<Vec<RawHint>>>> = Arc::default();
        let seen = inner_got.clone();
        lock(&sinks).push(("/lib/inner".into(), Box::new(move |b| lock(&seen).push(b))));
        let mut ev = Event::new(EventKind::Any);
        ev.paths = vec![
            "/lib/a.sql".into(),
            "/lib/inner/b.sql".into(),
            "/elsewhere/c.sql".into(),
        ];
        route(&sinks, &items_of_event(ev));
        assert_eq!(
            *lock(&outer_got),
            vec![vec![
                RawHint::Path("/lib/a.sql".into()),
                RawHint::Path("/lib/inner/b.sql".into())
            ]]
        );
        assert_eq!(
            *lock(&inner_got),
            vec![vec![RawHint::Path("/lib/inner/b.sql".into())]]
        );
    }

    // ## m4b-gatefix-1-idle
    /// A debounce thread with one root, `/lib`, and what it delivered.
    fn debounce_for_lib() -> (DebounceThread, Arc<Mutex<Vec<Vec<RawHint>>>>) {
        let (sinks, got) = sinks_for(Path::new("/lib"));
        (DebounceThread::spawn(sinks).unwrap(), got)
    }

    fn modified(path: &str) -> Event {
        Event::new(EventKind::Modify(notify::event::ModifyKind::Data(
            notify::event::DataChange::Content,
        )))
        .add_path(path.into())
    }

    /// Waits (10 s ceiling) until `hint` was delivered; answers every delivery so far.
    fn delivered_until(got: &Mutex<Vec<Vec<RawHint>>>, hint: &RawHint) -> Vec<Vec<RawHint>> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let batches = lock(got).clone();
            if batches.iter().flatten().any(|h| h == hint) {
                return batches;
            }
            assert!(
                Instant::now() < deadline,
                "{hint:?} never came: {batches:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    // ## m4b-gatefix-1 fix round 1 (I2)
    /// Waits (10 s ceiling) until the thread has nothing waiting; answers its counts then.
    fn drained(thread: &DebounceThread) -> DebounceCounts {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let c = thread.counts();
            if c.pending == 0 {
                return c;
            }
            assert!(Instant::now() < deadline, "never drained: {c:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// m2 (gatefix-1 fix round 1): a sink that panics is told the backend is lost, and the
    /// thread lives on: a later event still reaches every root.
    #[test]
    fn a_panicking_sink_is_told_lost_and_the_thread_lives_on() {
        let got: Arc<Mutex<Vec<Vec<RawHint>>>> = Arc::default();
        let seen = got.clone();
        let mut calls = 0u32;
        let sinks = Sinks::default();
        lock(&sinks).push((
            "/lib".into(),
            Box::new(move |b: Vec<RawHint>| {
                calls += 1;
                assert!(calls != 1, "the first delivery panics (test sink)");
                lock(&seen).push(b);
            }),
        ));
        let thread = DebounceThread::spawn(sinks).unwrap();
        let mut send = thread.handler();
        send(Ok(modified("/lib/a.sql")));
        delivered_until(&got, &RawHint::Lost);
        send(Ok(modified("/lib/b.sql")));
        let batches = delivered_until(&got, &RawHint::Path("/lib/b.sql".into()));
        assert_eq!(batches[0], [RawHint::Lost]);
    }
    // ## m4b-gatefix-1 fix round 1

    // ## m4b-gatefix-1 fix round 2
    /// m-fr1-1: a sink that panics on `Lost` too is detached (never called again), and a
    /// watcher's own sink tells its queue the backend is lost, so the watcher falls back and
    /// the library is never silently deaf. Another root on the same source is unaffected, and
    /// a sink dropped the ordinary way (unwatch) says nothing.
    #[test]
    fn a_sink_that_panics_on_lost_too_is_detached_and_its_watcher_told() {
        let queue = Arc::new(HintQueue::default());
        let guard = DetachGuard(queue.clone());
        let (sinks, other) = sinks_for(Path::new("/other"));
        lock(&sinks).push((
            "/lib".into(),
            Box::new(move |_b: Vec<RawHint>| {
                let _ = &guard;
                panic!("this test sink always panics");
            }),
        ));
        let items = [
            Item::Path("/lib/a.sql".into()),
            Item::Path("/other/b.sql".into()),
        ];
        route(&sinks, &items);
        assert_eq!(lock(&sinks).len(), 1, "the panicking sink is detached");
        let taken = queue.take(Some(Instant::now())).unwrap();
        assert_eq!(taken.hints, [RawHint::Lost]);
        route(&sinks, &items);
        assert_eq!(
            *lock(&other),
            vec![
                vec![RawHint::Path("/other/b.sql".into())],
                vec![RawHint::Path("/other/b.sql".into())]
            ]
        );
        // The ordinary drop of a watcher's sink (an unwatch) tells the queue nothing.
        let quiet = Arc::new(HintQueue::default());
        drop(hint_sink(&quiet));
        assert_eq!(quiet.take(Some(Instant::now())), Some(Taken::default()));
    }

    /// A reconciler over a temp library with `a.sql` (`AAAA`).
    fn rec_over(dir: &Path) -> Reconciler {
        std::fs::write(dir.join("a.sql"), "AAAA").unwrap();
        let canonical = dir.canonicalize().unwrap();
        Reconciler::new(
            LibraryRoot {
                id: crate::registry::LibraryId::new(),
                path: canonical.clone(),
                canonical,
            },
            WatchOpts::default(),
        )
    }

    fn stamp_of(len: u64, mtime: SystemTime) -> DiskStamp {
        DiskStamp {
            len,
            mtime,
            hash: 7,
        }
    }

    /// m-fr1-2: a tab's read stamp the watcher has not learned keeps the file open until the
    /// watcher learns it (the hash is attached, the entry goes) or `OPENED_TTL` passes. A file
    /// not listed yet stays open too (fr1 dropped it at once).
    #[test]
    fn a_tabs_unlearned_stamp_keeps_the_file_open_until_learned_or_expired() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = rec_over(dir.path());
        let a = RelPath::parse("a.sql").unwrap();
        let new = RelPath::parse("new.sql").unwrap();
        let later = SystemTime::now() + Duration::from_secs(5);
        // A stamp the watcher never learned (another length), and a file it does not list.
        r.remember(&a, &stamp_of(9, later));
        r.remember(&new, &stamp_of(3, later));
        r.adopt_opened();
        assert!(r.is_open(&a) && r.is_open(&new));
        r.adopt_opened_at(SystemTime::now() + OPENED_TTL - Duration::from_secs(1));
        assert!(r.is_open(&a) && r.is_open(&new));
        r.adopt_opened_at(SystemTime::now() + OPENED_TTL + Duration::from_secs(1));
        assert!(!r.is_open(&a) && !r.is_open(&new), "expired");
        // Learned: the watcher's stamp matches what the tab read, so the hash moves over.
        let seen = r.known.get(&a).unwrap().seen.clone();
        r.remember(&a, &stamp_of(seen.len + 1, seen.mtime));
        r.known.get_mut(&a).unwrap().seen.len += 1;
        r.adopt_opened();
        assert!(r.opened.is_empty());
        assert_eq!(r.known.get(&a).unwrap().hash, Some(7));
        assert!(r.is_open(&a));
    }
    // ## m4b-gatefix-1 fix round 2

    /// The hints the debounce thread delivers to `/lib` for `events`, up to the sentinel
    /// `/lib/zz.sql` sent after them (items are delivered in arrival order, so anything still
    /// missing then was dropped).
    fn debounced(events: Vec<Event>) -> Vec<RawHint> {
        let (thread, got) = debounce_for_lib();
        let mut send = thread.handler();
        for e in events {
            send(Ok(e));
        }
        send(Ok(modified("/lib/zz.sql")));
        let sentinel = RawHint::Path("/lib/zz.sql".into());
        let hints = delivered_until(&got, &sentinel);
        drop(thread);
        hints
            .into_iter()
            .flatten()
            .filter(|h| *h != sentinel)
            .collect()
    }

    /// E12 (gatefix-1): with nothing pending the debounce thread never wakes. The old
    /// `notify-debouncer-full` loop woke every 37.5 ms forever (16 times in this window).
    ///
    /// The windows below observe an absence; they are not waits for a condition: a loaded
    /// machine can only make the thread wake later, never more often.
    #[test]
    fn an_idle_debounce_thread_never_wakes() {
        let (thread, got) = debounce_for_lib();
        let window = DEBOUNCE * 4;
        std::thread::sleep(window);
        assert_eq!(
            thread.counts(),
            DebounceCounts {
                wakes: 0,
                events: 0,
                pending: 0,
            }
        );
        // One event: one wake to take it, one when it is due, then idle again.
        let sent = Instant::now();
        (thread.handler())(Ok(modified("/lib/a.sql")));
        let a = RawHint::Path("/lib/a.sql".into());
        assert_eq!(delivered_until(&got, &a), vec![vec![a]]);
        assert!(sent.elapsed() >= DEBOUNCE, "delivered before the window");
        let after = drained(&thread);
        assert_eq!(after.events, 1);
        assert!(after.wakes <= 2, "{after:?}");
        std::thread::sleep(window);
        assert_eq!(thread.counts(), after, "woke while idle");
    }

    /// A burst is read in one go: no delivery names a path twice, every path arrives, and an
    /// error arrives too.
    #[test]
    fn a_burst_names_each_path_once_per_delivery_and_errors_still_arrive() {
        let (thread, got) = debounce_for_lib();
        let mut send = thread.handler();
        for n in 0..2_000 {
            send(Ok(modified(&format!("/lib/f{}.sql", n % 10))));
        }
        send(Err(
            notify::Error::new(notify::ErrorKind::MaxFilesWatch).add_path("/lib/d".into())
        ));
        delivered_until(&got, &RawHint::Lost);
        let batches = delivered_until(&got, &RawHint::Path("/lib/f9.sql".into()));
        for b in &batches {
            let twice = b.iter().enumerate().any(|(i, h)| b[..i].contains(h));
            assert!(!twice, "a path twice in one delivery: {b:?}");
        }
        let all: Vec<RawHint> = batches.into_iter().flatten().collect();
        for n in 0..10 {
            assert!(all.contains(&RawHint::Path(format!("/lib/f{n}.sql").into())));
        }
        assert_eq!(thread.counts().events, 2_001);
    }

    /// gatefix-1 tail: git's index lock skips the debounce wait (the reconciler must look at
    /// it while git holds it); the files beside it wait as before.
    #[test]
    fn the_index_lock_goes_out_before_the_window() {
        let (thread, got) = debounce_for_lib();
        let mut send = thread.handler();
        send(Ok(modified("/lib/.git/index.lock")));
        send(Ok(modified("/lib/a.sql")));
        let a = RawHint::Path("/lib/a.sql".into());
        let batches = delivered_until(&got, &a);
        assert_eq!(batches[0], [RawHint::Path("/lib/.git/index.lock".into())]);
        assert!(is_repository_lock(Path::new("/x/.GIT/index.lock")));
        assert!(!is_repository_lock(Path::new("/x/git/index.lock")));
        assert!(!is_repository_lock(Path::new("/x/.git/index")));
    }

    /// cifix-2 (CI 44990057141, macOS): `rm -r reports` seconds after `reports/c.sql` was
    /// written, as FSEvents reports it on the runner (flags `ItemCreated | ItemRemoved`, which
    /// notify splits into `Create` then `Remove`). `notify-debouncer-full` cancelled every path
    /// (a create followed by a remove "is nothing"); Hacivat's debounce thread never looks at a
    /// kind, so the folder and the file both reach the root, and the reconciler's scan then
    /// finds what went.
    #[test]
    fn a_delete_whose_flags_still_say_created_reaches_the_root() {
        use notify::event::{CreateKind, RemoveKind};
        let hints = debounced(vec![
            Event::new(EventKind::Create(CreateKind::File)).add_path("/lib/reports/c.sql".into()),
            Event::new(EventKind::Remove(RemoveKind::File)).add_path("/lib/reports/c.sql".into()),
            Event::new(EventKind::Create(CreateKind::Folder)).add_path("/lib/reports".into()),
            Event::new(EventKind::Remove(RemoveKind::Folder)).add_path("/lib/reports".into()),
        ]);
        assert_eq!(
            hints,
            [
                RawHint::Path("/lib/reports/c.sql".into()),
                RawHint::Path("/lib/reports".into())
            ]
        );
    }
    // ## m4b-gatefix-1-idle

    // ## m4b-cifix-2-root-birth
    /// A per-folder inotify watch reports its own folder's removal and move
    /// (`IN_DELETE_SELF`, `IN_MOVE_SELF`, notify `inotify.rs:268`, `:305`) with the watched
    /// path itself. On the root that is a hint on the root: the watcher scans, and the service
    /// re-validates the root's identity. It is the only hint Linux gives for a replaced root.
    #[test]
    fn the_roots_own_removal_and_move_are_hints_on_the_root() {
        use notify::event::{ModifyKind, RemoveKind, RenameMode};
        let root = Path::new("/lib");
        let (sinks, got) = sinks_for(root);
        let deleted = || Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(root.into());
        let moved = || {
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From))).add_path(root.into())
        };
        let items: Vec<Item> = [deleted(), moved()]
            .into_iter()
            .flat_map(items_of_event)
            .collect();
        route(&sinks, &items);
        assert_eq!(
            *lock(&got),
            vec![vec![RawHint::Path(root.into()), RawHint::Path(root.into())]]
        );
        // ## m4b-gatefix-1-idle: through the debounce thread the root is named once (each path
        // once while it waits).
        assert_eq!(
            debounced(vec![deleted(), moved()]),
            [RawHint::Path(root.into())]
        );
    }
    // ## m4b-cifix-2-root-birth

    #[test]
    fn os_source_delivers_and_stops_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<RawHint>>();
        let tx = Mutex::new(tx);
        let mut src = OsEventSource::new().unwrap();
        src.watch(
            &root,
            Box::new(move |b| {
                let _ = lock(&tx).send(b);
            }),
        )
        .unwrap();
        // Condition wait (10 s ceiling): write until a batch for the root arrives.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut got = None;
        let mut n = 0u32;
        while got.is_none() && Instant::now() < deadline {
            n += 1;
            std::fs::write(root.join("a.sql"), format!("SELECT {n}")).unwrap();
            got = rx.recv_timeout(Duration::from_secs(1)).ok();
        }
        let batch = got.expect("no batch within 10 s");
        assert!(
            batch
                .iter()
                .all(|h| matches!(h, RawHint::Path(p) if p.starts_with(&root)))
        );
        let sinks = Arc::downgrade(&src.sinks);
        drop(src);
        // The debouncer thread was joined, so its handler (and the sinks it held) is gone.
        assert!(sinks.upgrade().is_none());
    }
}
