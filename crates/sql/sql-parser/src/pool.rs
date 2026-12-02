//! The parse pool (R-M5-25, controller ruling C1): every call that parses or walks a syntax tree
//! runs on a thread with [`PARSER_STACK_BYTES`]. One pool per app, owned by the analysis host
//! (Task 36), `min(4, cores / 2)` threads. Task 1a shipped it working (its seam tests need real
//! stacks); Task 4a owns it: the parser itself never spawns a thread, only this module does.
//!
//! Threads are started only through `sql_text::stack` (fix round 1): they are marked big inside
//! the thread, and nothing else can set the mark. A stack overflow aborts the process and
//! `catch_unwind` cannot catch it, so the GPUI background executor (whose stack Hacivat does not
//! control: 512 KiB on macOS, ADR 0010) never parses.
//!
//! **Inline nesting.** A job already on a big stack that calls [`ParsePool::run`] or
//! [`ParsePool::run_blocking`] runs the nested job inline, on the same 16 MiB stack, so no pool
//! thread ever waits on another. The nested parse then has what the caller left: one parse uses
//! at most `limits::STACK_BUDGET` (half the stack less 1 MiB; its stack guard measures it, and a
//! `max_depth` parse measures far below it, `tests/limits.rs`), so a caller may use up to the
//! other half before nesting (ADR 0010 `m5-t01a`, `m5-t04a`).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use sql_text::stack::{scoped_big_stack, spawn_big_stack};

/// The smallest stack any parse runs on: 16 MiB (`sql_text::stack::BIG_STACK_BYTES`).
pub const PARSER_STACK_BYTES: usize = sql_text::stack::BIG_STACK_BYTES;

/// Whether the current thread is a big-stack thread (a pool thread, the analysis host, a
/// classifier thread, libpg_query's thread, or a `run_blocking` thread).
pub use sql_text::stack::on_big_stack;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Why a job did not give a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PoolError {
    /// No big-stack thread could be started (the process is out of threads or memory).
    SpawnFailed,
    /// The job panicked; the thread that ran it survives.
    JobPanicked,
}

/// A fixed set of big-stack std threads taking jobs from one queue.
pub struct ParsePool {
    queue: Mutex<Option<Sender<Job>>>,
    threads: usize,
}

impl ParsePool {
    /// A pool of `threads` threads (at least one is tried). A thread that cannot be started is
    /// skipped; with none at all, every job runs on a one-off big-stack thread instead.
    pub fn new(threads: usize) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let mut started = 0;
        for n in 0..threads.max(1) {
            let rx = Arc::clone(&rx);
            if spawn_big_stack(format!("hacivat-parse-{n}"), move || worker(&rx)).is_ok() {
                started += 1;
            }
        }
        ParsePool {
            queue: Mutex::new((started > 0).then_some(tx)),
            threads: started,
        }
    }

    /// The number of threads that started.
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Queues `job` (fire and forget; the caller replies through its own channel). A panic in
    /// the job is caught; the thread keeps serving. `Err` only when no thread could run it.
    pub fn spawn(&self, job: Box<dyn FnOnce() + Send>) -> Result<(), PoolError> {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let job = match queue.as_ref() {
            Some(tx) => match tx.send(job) {
                Ok(()) => return Ok(()),
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        drop(queue);
        // No pool thread is alive: a one-off big-stack thread runs the job.
        spawn_big_stack("hacivat-parse-oneoff".into(), move || {
            let _ = catch_unwind(AssertUnwindSafe(job));
        })
        .map(drop)
        .map_err(|_| PoolError::SpawnFailed)
    }

    /// Runs an owned job on a pool thread and waits for its result; inline when the caller is
    /// already on a big stack (no nested wait).
    pub fn run<R: Send + 'static>(
        &self,
        job: impl FnOnce() -> R + Send + 'static,
    ) -> Result<R, PoolError> {
        if on_big_stack() {
            return catch_unwind(AssertUnwindSafe(job)).map_err(|_| PoolError::JobPanicked);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.spawn(Box::new(move || {
            // The receiver only goes away if the caller's thread is gone.
            let _ = tx.send(catch_unwind(AssertUnwindSafe(job)));
        }))?;
        match rx.recv() {
            Ok(Ok(r)) => Ok(r),
            Ok(Err(_)) => Err(PoolError::JobPanicked),
            // The job was dropped without running (its thread died outside `catch_unwind`).
            Err(_) => Err(PoolError::JobPanicked),
        }
    }

    /// Runs a job that borrows from the caller and waits for its result; inline when the caller
    /// is already on a big stack. A borrowed job cannot be sent to a pool thread without
    /// `unsafe`, so it runs on a scoped big-stack thread; callers with owned data use
    /// [`ParsePool::run`], which uses the pool's threads.
    pub fn run_blocking<R: Send>(&self, job: impl FnOnce() -> R + Send) -> Result<R, PoolError> {
        if on_big_stack() {
            return catch_unwind(AssertUnwindSafe(job)).map_err(|_| PoolError::JobPanicked);
        }
        thread::scope(|s| {
            let h = scoped_big_stack(s, "hacivat-parse-blocking".into(), job)
                .map_err(|_| PoolError::SpawnFailed)?;
            h.join().map_err(|_| PoolError::JobPanicked)
        })
    }
}

fn worker(rx: &Mutex<Receiver<Job>>) {
    loop {
        let job = {
            let rx = rx.lock().unwrap_or_else(PoisonError::into_inner);
            rx.recv()
        };
        match job {
            // Each job catches its own panic; the thread survives it.
            Ok(job) => {
                let _ = catch_unwind(AssertUnwindSafe(job));
            }
            // The pool was dropped.
            Err(_) => return,
        }
    }
}

// ## m5-t18 (named exception: Task 4a's file; R-M5-54 carry): values holding green trees are
// dropped on a big stack.
/// A value whose drop runs on a big-stack thread (R-M5-54): dropping a deep green tree recurses,
/// and a GPUI executor thread has 524 KiB on macOS (ADR 0010 `m5-t01a`). Dropped on a big stack
/// already, the value is dropped in place; elsewhere it is sent to `pool` (a queued job), or,
/// without a pool, to a one-off big-stack thread. Only if no thread at all can be started is it
/// dropped where it is.
pub struct DropOnPool<T: Send + 'static> {
    value: Option<T>,
    pool: Option<Arc<ParsePool>>,
}

impl<T: Send + 'static> DropOnPool<T> {
    /// `value`, dropped on one of `pool`'s threads.
    pub fn new(value: T, pool: Arc<ParsePool>) -> Self {
        DropOnPool {
            value: Some(value),
            pool: Some(pool),
        }
    }

    /// `value`, dropped on a one-off big-stack thread (for owners without a pool).
    pub fn without_pool(value: T) -> Self {
        DropOnPool {
            value: Some(value),
            pool: None,
        }
    }
}

impl<T: Send + 'static> std::ops::Deref for DropOnPool<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // `value` is `None` only inside `drop`.
        self.value.as_ref().unwrap_or_else(|| unreachable!())
    }
}

impl<T: Send + std::fmt::Debug + 'static> std::fmt::Debug for DropOnPool<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("DropOnPool").field(&self.value).finish()
    }
}

impl<T: Send + 'static> Drop for DropOnPool<T> {
    fn drop(&mut self) {
        let Some(value) = self.value.take() else {
            return;
        };
        if on_big_stack() {
            drop(value);
            return;
        }
        let job: Job = Box::new(move || drop(value));
        match self.pool.take() {
            // `spawn` falls back to a one-off big-stack thread itself.
            Some(pool) => {
                let _ = pool.spawn(job);
            }
            None => {
                let _ = spawn_big_stack("hacivat-drop".into(), job);
            }
        }
    }
}
