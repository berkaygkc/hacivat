//! M5 Task 4a: the parse pool under the engine (R-M5-25). Every pool thread is a big-stack
//! thread; a panic in a job is an error result, never a dead thread; a hostile parse on every
//! thread at once leaves every thread serving.

#[path = "support/toy_grammar.rs"]
mod toy_grammar;

use std::sync::{Arc, Barrier, mpsc};
use std::time::Duration;

use sql_parser::pool::{self, ParsePool, PoolError};
use sql_parser::{LimitKind, Limits, ParseMode, parse_statement};
use sql_syntax::SyntaxNode;
use toy_grammar::{parse_toy, pg};

const WAIT: Duration = Duration::from_secs(60);

/// Runs one job per pool thread at the same time (a barrier holds each job until all `n` are
/// running, so no thread takes two) and returns their results.
fn on_every_thread<R: Send + 'static>(
    pool: &ParsePool,
    job: impl Fn() -> R + Send + Sync + 'static,
) -> Vec<(String, bool, R)> {
    let n = pool.threads();
    let barrier = Arc::new(Barrier::new(n));
    let job = Arc::new(job);
    let (tx, rx) = mpsc::channel();
    for _ in 0..n {
        let (barrier, job, tx) = (Arc::clone(&barrier), Arc::clone(&job), tx.clone());
        pool.spawn(Box::new(move || {
            barrier.wait();
            let name = std::thread::current().name().unwrap_or_default().to_owned();
            let _ = tx.send((name, pool::on_big_stack(), job()));
        }))
        .unwrap();
    }
    let mut out: Vec<_> = (0..n).map(|_| rx.recv_timeout(WAIT).unwrap()).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn thread_names(results: &[(String, bool, impl Sized)]) -> Vec<String> {
    results.iter().map(|r| r.0.clone()).collect()
}

#[test]
fn pool_job_panic_is_an_error_not_a_dead_thread() {
    let pool = ParsePool::new(2);
    assert_eq!(pool.threads(), 2);
    // A grammar that panics, through `run` (the pool's threads) and `run_blocking`.
    assert_eq!(
        pool.run(|| parse_toy("SELECT PANIC", ParseMode::Tolerant, Limits::EDITOR)),
        Err(PoolError::JobPanicked)
    );
    assert_eq!(
        pool.run_blocking(|| parse_toy("SELECT PANIC", ParseMode::Tolerant, Limits::EDITOR)),
        Err(PoolError::JobPanicked)
    );
    // Fire-and-forget panics on every thread at once.
    for _ in 0..pool.threads() {
        pool.spawn(Box::new(|| panic!("a spawned job panics")))
            .unwrap();
    }
    // Both threads still serve, as big-stack threads, and parse.
    let results = on_every_thread(&pool, || {
        parse_toy("SELECT 1", ParseMode::Tolerant, Limits::EDITOR)
            .errors
            .is_empty()
    });
    assert_eq!(
        thread_names(&results),
        ["hacivat-parse-0", "hacivat-parse-1"]
    );
    assert!(results.iter().all(|(_, big, ok)| *big && *ok));
}

#[test]
fn pool_survives_a_too_deep_input_on_every_thread() {
    let pool = ParsePool::new(3);
    assert_eq!(pool.threads(), 3);
    let hostile = || {
        let parens = format!("SELECT {}1", "(".repeat(10_000));
        let brackets = format!("SELECT {}1", "[".repeat(150_000));
        let a = parse_toy(&parens, ParseMode::Tolerant, Limits::EDITOR);
        let b = parse_toy(&brackets, ParseMode::Strict, Limits::STRICT);
        let c = parse_toy("SELECT SINK", ParseMode::Tolerant, Limits::EDITOR);
        let d = parse_statement(&parens, &pg(), ParseMode::Tolerant, Limits::EDITOR);
        let lossless = SyntaxNode::new_root(a.green.clone()).text() == parens.as_str()
            && SyntaxNode::new_root(b.green.clone()).text() == brackets.as_str()
            && SyntaxNode::new_root(d.green.clone()).text() == parens.as_str();
        ([a.limits_hit, b.limits_hit, c.limits_hit], lossless)
    };
    let results = on_every_thread(&pool, hostile);
    assert_eq!(
        thread_names(&results),
        ["hacivat-parse-0", "hacivat-parse-1", "hacivat-parse-2"]
    );
    for (name, big, (hits, lossless)) in &results {
        assert!(*big, "{name} is not a big-stack thread");
        assert!(*lossless, "{name}");
        assert_eq!(*hits, [Some(LimitKind::TooDeep); 3], "{name}");
    }
    // Every thread is still alive and serving.
    let again = on_every_thread(&pool, || {
        parse_toy("SELECT (1)", ParseMode::Tolerant, Limits::EDITOR).limits_hit
    });
    assert_eq!(thread_names(&again), thread_names(&results));
    assert!(again.iter().all(|(_, big, hit)| *big && hit.is_none()));
}
