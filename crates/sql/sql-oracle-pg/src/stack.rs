//! The parser's own thread with a 16 MiB stack (R-M3-3 on M3a's one parser call, R-M3-35;
//! Task 9), and its job queue with priorities (R-M5-28; Task 29).
//!
//! One long-lived thread runs every job, one at a time, rather than a fresh thread per call:
//! - libpg_query points the process's stderr (fd 2) at a pipe for the length of each parse
//!   and then points it back: `pg_query_raw_parse`, behind both C calls this crate parses with
//!   (`pg_query_parse_protobuf_opts` for `pg_query::parse`, `pg_query_split_with_parser` for
//!   `pg_query::split_with_parser`). Two parses on two threads at once can restore each
//!   other's pipe and leave fd 2 on a closed pipe for the rest of the process. One thread
//!   never overlaps two calls. (The scans, `pg_query_scan_tokens`, do not redirect; they run
//!   on the same thread anyway.)
//! - libpg_query keeps state per thread (a top memory context, and a `pthread_key_create`
//!   per thread that is never deleted). Measured on macOS while writing this: a fresh thread
//!   per call loses about 8 KiB of resident memory per thread (5,000 threads: +40 MiB; the
//!   same 5,000 calls on one thread: +64 KiB), and on Windows nothing frees it at all.
//! - libpg_query sizes its own stack-depth check from the thread it runs on (at most 2 MB of
//!   its recursion), so 16 MiB leaves it ample room and the rest of the parser more.
//!
//! ## m5-t29 — priorities (R-M5-28)
//!
//! The queue has one lane per [`OraclePriority`]. The thread always takes the oldest job of
//! the highest non-empty lane: a classification a Run waits for overtakes every queued fix
//! verification, format and diagnostics job; inside a lane jobs keep their order. A running
//! job is never interrupted (a C call cannot be), so a caller with a long piece of work
//! submits one job per statement and waits for each before the next ([`on_parser_stack_at`]
//! blocks): that is how format jobs yield between statements. Diagnostics jobs (and the
//! editor's boundary refinement, which runs at that priority) go through
//! [`submit_coalesced`]: a newer job for the same statement replaces a queued older one
//! ([`JobError::Superseded`]), and a job whose document version is no longer current when its
//! turn comes is dropped unrun ([`JobError::Stale`]). Lower lanes can wait as long as higher
//! ones have work; nothing above diagnostics is ever dropped.

use std::cell::Cell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// The deepest bracket nesting (`(` and `[` together, as PostgreSQL's scanner reads them) a
/// text may have to be sent to the parser; deeper texts get an error without a parse
/// (R-M3-35). Callers holding a `sql_lexer::Lexed` check `max_paren_depth` against it first.
pub const MAX_ORACLE_NESTING: u16 = 256;

// The parser thread's stack (R-M3-3) is `sql_text::stack::BIG_STACK_BYTES`, 16 MiB
// (## m5-t01a fix round 1: the thread is started through `sql_text::stack`).

// ## m5-t01a-seams (R-M5-28, named item; Task 29 made the FIFO below a priority queue)
/// What a libpg_query job is for, highest priority first: a classification a Run waits for
/// overtakes a queued fix verification, which overtakes formatting, which overtakes
/// diagnostics. [`on_parser_stack`] (every M3 caller) queues at `Classify`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OraclePriority {
    Classify,
    FixVerify,
    Format,
    Diagnostics,
}

impl OraclePriority {
    /// Every priority, highest first.
    pub const ALL: [OraclePriority; 4] = [
        OraclePriority::Classify,
        OraclePriority::FixVerify,
        OraclePriority::Format,
        OraclePriority::Diagnostics,
    ];

    fn lane(self) -> usize {
        self as usize
    }
}

/// Why a job did not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobError {
    /// The job panicked (the thread survives).
    Panicked,
    /// The parser thread could not be started; nothing ran.
    Unavailable,
    /// A newer diagnostics job for the same statement replaced it before it ran.
    Superseded,
    /// Its document version was no longer current when its turn came; it did not run.
    Stale,
}

/// The statement a diagnostics job is for ([`submit_coalesced`]): a document id and a
/// statement id of the caller's choosing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CoalesceKey {
    pub document: u64,
    pub statement: u64,
}

/// The document version a job was asked for, and the document's current version: the job is
/// stale once they differ.
#[derive(Debug, Clone)]
pub struct VersionGate {
    current: Arc<AtomicU64>,
    version: u64,
}

impl VersionGate {
    /// A gate for a job computed at `version` of a document whose version is `current`.
    pub fn new(current: Arc<AtomicU64>, version: u64) -> Self {
        VersionGate { current, version }
    }

    /// Whether the document has moved on from the job's version.
    pub fn is_stale(&self) -> bool {
        self.current.load(Ordering::SeqCst) != self.version
    }
}

/// A queued job's answer, waited for with [`Pending::wait`].
#[derive(Debug)]
pub struct Pending<R> {
    rx: Receiver<Result<R, JobError>>,
}

impl<R> Pending<R> {
    /// Blocks until the job has run or been dropped. Never call it on the UI thread.
    pub fn wait(self) -> Result<R, JobError> {
        // The sender is dropped unanswered only if the job is lost with the thread; that is
        // the thread being unavailable.
        self.rx.recv().unwrap_or(Err(JobError::Unavailable))
    }

    fn answered(r: Result<R, JobError>) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        // The receiver is alive: it is in the returned value.
        let _ = tx.send(r);
        Pending { rx }
    }
}

/// A job: called with `None` it runs and answers; with `Some(e)` it answers `e` unrun.
type Job = Box<dyn FnOnce(Option<JobError>) + Send + 'static>;

struct Entry {
    run: Job,
    /// Diagnostics jobs: the statement and the version gate.
    coalesce: Option<(CoalesceKey, VersionGate)>,
}

/// The lanes, highest priority first.
struct Queue {
    lanes: [VecDeque<Entry>; 4],
}

impl Queue {
    const fn new() -> Self {
        Queue {
            lanes: [const { VecDeque::new() }; 4],
        }
    }

    /// Queues `entry`; returns the queued entries it replaces (same statement), to be answered
    /// `Superseded` outside the lock.
    fn push(&mut self, priority: OraclePriority, entry: Entry) -> Vec<Entry> {
        let lane = &mut self.lanes[priority.lane()];
        let mut replaced = Vec::new();
        if let Some((key, _)) = &entry.coalesce {
            let mut i = 0;
            while i < lane.len() {
                if lane[i].coalesce.as_ref().is_some_and(|(k, _)| k == key) {
                    if let Some(old) = lane.remove(i) {
                        replaced.push(old);
                    }
                } else {
                    i += 1;
                }
            }
        }
        lane.push_back(entry);
        replaced
    }

    /// The oldest entry of the highest non-empty lane.
    fn pop(&mut self) -> Option<Entry> {
        self.lanes.iter_mut().find_map(VecDeque::pop_front)
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.lanes.iter().all(VecDeque::is_empty)
    }
}

struct State {
    queue: Queue,
    /// Whether the parser thread is alive (it clears this when it ends, which it never should).
    running: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    queue: Queue::new(),
    running: false,
});
static READY: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

thread_local! {
    static ON_PARSER_THREAD: Cell<bool> = const { Cell::new(false) };
    /// Test hook: submissions from this thread fail as if the thread could not start.
    static UNAVAILABLE_HERE: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` on the parser thread at [`OraclePriority::Classify`] and waits for its result;
/// `None` if `f` panicked or the thread could not be started. This is every M3 caller's entry
/// and is unchanged by Task 29 (its jobs are classifications).
///
/// - **It blocks the calling thread** until `f` has run, after every queued job of a higher
///   priority and every earlier job of its own; there is no timeout and a C call cannot be
///   cancelled. Never call it (or anything in this crate that parses) on the UI thread: call
///   it from a background executor, and coalesce requests so only the latest waits.
/// - Jobs from all threads run one at a time (module docs say why). A job that blocks delays
///   every later one, and one that waits for a job submitted from another thread never
///   finishes.
/// - Called from inside a job, `f` runs at once on the same thread.
/// - The thread outlives a panicking job.
pub fn on_parser_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    on_parser_stack_at(OraclePriority::Classify, f)
}

/// [`on_parser_stack`] at `priority`.
pub fn on_parser_stack_at<R: Send + 'static>(
    priority: OraclePriority,
    f: impl FnOnce() -> R + Send + 'static,
) -> Option<R> {
    submit(priority, f).wait().ok()
}

/// Queues `f` on the parser thread at `priority` without waiting ([`Pending::wait`] waits).
/// Called from inside a job, `f` runs at once on the same thread.
pub fn submit<R: Send + 'static>(
    priority: OraclePriority,
    f: impl FnOnce() -> R + Send + 'static,
) -> Pending<R> {
    enqueue(priority, None, f)
}

/// Queues a diagnostics job ([`OraclePriority::Diagnostics`]) for the statement `key` at the
/// document version `gate` names, without waiting. A queued older job for the same statement
/// is answered [`JobError::Superseded`] at once; this one is answered [`JobError::Stale`] unrun
/// if the version is no longer current when its turn comes (or already when it is submitted).
pub fn submit_coalesced<R: Send + 'static>(
    key: CoalesceKey,
    gate: VersionGate,
    f: impl FnOnce() -> R + Send + 'static,
) -> Pending<R> {
    if gate.is_stale() {
        return Pending::answered(Err(JobError::Stale));
    }
    enqueue(OraclePriority::Diagnostics, Some((key, gate)), f)
}

/// How many jobs of `priority` are queued (not running). For tests.
#[doc(hidden)]
pub fn queued(priority: OraclePriority) -> usize {
    state().queue.lanes[priority.lane()].len()
}

/// Test hook: while `on`, every submission from the calling thread fails as if the parser
/// thread could not be started ([`JobError::Unavailable`]); other threads are unaffected. It
/// can only make callers fail closed.
#[doc(hidden)]
pub fn simulate_unavailable_on_this_thread(on: bool) {
    UNAVAILABLE_HERE.with(|c| c.set(on));
}

fn enqueue<R: Send + 'static>(
    priority: OraclePriority,
    coalesce: Option<(CoalesceKey, VersionGate)>,
    f: impl FnOnce() -> R + Send + 'static,
) -> Pending<R> {
    if UNAVAILABLE_HERE.with(Cell::get) {
        return Pending::answered(Err(JobError::Unavailable));
    }
    if ON_PARSER_THREAD.with(Cell::get) {
        return Pending::answered(
            catch_unwind(AssertUnwindSafe(f)).map_err(|_| JobError::Panicked),
        );
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let run: Job = Box::new(move |dropped| {
        let answer = match dropped {
            Some(e) => Err(e),
            None => catch_unwind(AssertUnwindSafe(f)).map_err(|_| JobError::Panicked),
        };
        // The receiver only goes away if the caller stopped waiting.
        let _ = tx.send(answer);
    });
    let entry = Entry { run, coalesce };
    let replaced = {
        let mut st = state();
        if !st.running && !start_thread(&mut st) {
            drop(st);
            (entry.run)(Some(JobError::Unavailable));
            return Pending { rx };
        }
        let replaced = st.queue.push(priority, entry);
        READY.notify_one();
        replaced
    };
    for old in replaced {
        (old.run)(Some(JobError::Superseded));
    }
    Pending { rx }
}

/// Clears `running` when the parser thread ends (it never should: each job catches its own
/// panic), so the next submission starts another.
struct Alive;

impl Drop for Alive {
    fn drop(&mut self) {
        state().running = false;
    }
}

/// Starts the parser thread; false if it cannot be started. Called with the state locked.
fn start_thread(st: &mut State) -> bool {
    // ## m5-t01a fix round 1: started (and marked big) through `sql_text::stack` (R-M5-25).
    let spawned = sql_text::stack::spawn_big_stack("hacivat-pg-parser".to_string(), || {
        ON_PARSER_THREAD.with(|on| on.set(true));
        let _alive = Alive;
        loop {
            let entry = {
                let mut st = state();
                loop {
                    if let Some(entry) = st.queue.pop() {
                        break entry;
                    }
                    st = READY.wait(st).unwrap_or_else(PoisonError::into_inner);
                }
            };
            let dropped = entry
                .coalesce
                .as_ref()
                .and_then(|(_, gate)| gate.is_stale().then_some(JobError::Stale));
            // Each job catches its own panic; this keeps the thread even if one escapes.
            let _ = catch_unwind(AssertUnwindSafe(|| (entry.run)(dropped)));
        }
    });
    st.running = spawned.is_ok();
    st.running
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        log: &Arc<Mutex<Vec<u32>>>,
        tag: u32,
        coalesce: Option<(CoalesceKey, VersionGate)>,
    ) -> Entry {
        let log = Arc::clone(log);
        Entry {
            run: Box::new(move |dropped| {
                if dropped.is_none() {
                    log.lock().unwrap().push(tag);
                }
            }),
            coalesce,
        }
    }

    #[test]
    fn the_queue_pops_the_highest_lane_first_and_keeps_lane_order() {
        let log = Arc::default();
        let mut q = Queue::new();
        for (p, tag) in [
            (OraclePriority::Diagnostics, 40),
            (OraclePriority::Format, 30),
            (OraclePriority::Classify, 10),
            (OraclePriority::FixVerify, 20),
            (OraclePriority::Classify, 11),
        ] {
            assert!(q.push(p, entry(&log, tag, None)).is_empty());
        }
        while let Some(e) = q.pop() {
            (e.run)(None);
        }
        assert!(q.is_empty());
        assert_eq!(*log.lock().unwrap(), [10, 11, 20, 30, 40]);
    }

    #[test]
    fn the_queue_replaces_only_the_same_statement() {
        let log = Arc::default();
        let now = Arc::new(AtomicU64::new(1));
        let gate = || VersionGate::new(Arc::clone(&now), 1);
        let k = |s| CoalesceKey {
            document: 1,
            statement: s,
        };
        let mut q = Queue::new();
        let p = OraclePriority::Diagnostics;
        assert!(q.push(p, entry(&log, 1, Some((k(1), gate())))).is_empty());
        assert!(q.push(p, entry(&log, 2, Some((k(2), gate())))).is_empty());
        assert!(q.push(p, entry(&log, 3, None)).is_empty());
        assert_eq!(q.push(p, entry(&log, 4, Some((k(1), gate())))).len(), 1);
        while let Some(e) = q.pop() {
            (e.run)(None);
        }
        assert_eq!(*log.lock().unwrap(), [2, 3, 4]);
    }
}
