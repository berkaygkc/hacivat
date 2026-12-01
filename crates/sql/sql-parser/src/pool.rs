//! The parse pool (R-M5-25, controller ruling C1): every call that parses or walks a syntax tree
//! runs on a thread with [`PARSER_STACK_BYTES`]. One pool per app, owned by the analysis host
//! (Task 36), `min(4, cores / 2)` threads. Task 1a ships it working (its seam tests need real
//! stacks); Task 4a owns it from here (panic reporting as an error result, metrics).
//!
//! A stack overflow aborts the process and `catch_unwind` cannot catch it, so the GPUI
//! background executor (whose stack Hacivat does not control) never parses.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

/// The smallest stack any parse runs on: 16 MiB.
pub const PARSER_STACK_BYTES: usize = 16 << 20;

thread_local! {
    static ON_BIG_STACK: Cell<bool> = const { Cell::new(false) };
}

/// Whether the current thread has marked itself as having [`PARSER_STACK_BYTES`] of stack.
pub fn on_big_stack() -> bool {
    ON_BIG_STACK.with(Cell::get)
}

/// Marks the current thread as a big-stack thread. Only a thread started with at least
/// [`PARSER_STACK_BYTES`] calls it, at start (the pool's threads, the analysis host, the
/// classifier pool, libpg_query's thread).
pub fn mark_big_stack() {
    ON_BIG_STACK.with(|on| on.set(true));
}

type Job = Box<dyn FnOnce() + Send + 'static>;

/// A fixed set of big-stack std threads taking jobs from one queue.
pub struct ParsePool {
    queue: Mutex<Option<Sender<Job>>>,
    threads: usize,
}

impl ParsePool {
    /// A pool of `threads` threads (at least one), each with [`PARSER_STACK_BYTES`] and marked
    /// big. A thread that cannot be started is skipped; with none at all, every job runs
    /// inline on a fresh big-stack thread instead (see [`ParsePool::spawn`]).
    pub fn new(threads: usize) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let mut started = 0;
        for n in 0..threads.max(1) {
            let rx = Arc::clone(&rx);
            let spawned = thread::Builder::new()
                .name(format!("hacivat-parse-{n}"))
                .stack_size(PARSER_STACK_BYTES)
                .spawn(move || worker(&rx));
            if spawned.is_ok() {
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
    /// the job is caught; the thread keeps serving.
    pub fn spawn(&self, job: Box<dyn FnOnce() + Send>) {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let job = match queue.as_ref() {
            Some(tx) => match tx.send(job) {
                Ok(()) => return,
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        drop(queue);
        // No pool thread is alive: a one-off big-stack thread runs the job.
        let _ = thread::Builder::new()
            .name("hacivat-parse-oneoff".into())
            .stack_size(PARSER_STACK_BYTES)
            .spawn(move || {
                mark_big_stack();
                let _ = catch_unwind(AssertUnwindSafe(job));
            });
    }

    /// Runs `job` on a pool thread and waits for its result. Runs it inline when the caller is
    /// already on a big stack (a pool job, the analysis host), so a nested call never waits on
    /// the pool it occupies. A panic in `job` is resumed on the caller.
    pub fn run_blocking<R: Send>(&self, job: impl FnOnce() -> R + Send) -> R {
        if on_big_stack() {
            return job();
        }
        // `job` may borrow from the caller, so it runs on a scoped big-stack thread when it
        // cannot be sent to the pool as `'static`: the stack guarantee is what matters.
        thread::scope(|s| {
            let handle = thread::Builder::new()
                .name("hacivat-parse-blocking".into())
                .stack_size(PARSER_STACK_BYTES)
                .spawn_scoped(s, move || {
                    mark_big_stack();
                    job()
                });
            match handle {
                Ok(h) => match h.join() {
                    Ok(r) => r,
                    Err(panic) => std::panic::resume_unwind(panic),
                },
                // A thread that cannot be started: the process is out of resources; the pool
                // cannot help either.
                Err(e) => panic!("parse pool: cannot start a big-stack thread: {e}"),
            }
        })
    }
}

fn worker(rx: &Mutex<Receiver<Job>>) {
    mark_big_stack();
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
