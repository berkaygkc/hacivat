//! M5 Task 1a: the oracle's M5 seams: job priorities in R-M5-28's order (Task 29 made the queue
//! a priority queue: `tests/priority.rs`), and the PG refinement oracle (Task 46; it answered
//! `Unavailable` before).

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use sql_oracle_pg::OraclePriority;
use sql_oracle_pg::split_check::PgSplitOracle;
use sql_oracle_pg::stack::{queued, submit};
use sql_split::refine::{DocVersion, FragmentOracle, FragmentVerdict};
use sql_text::{TextRange, TextSize};

/// The refinement tests one at a time: the parser thread's queue is process-wide.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Waits (up to 10 s) until `done`.
fn until(done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn priorities_order_classify_first_diagnostics_last() {
    let mut p = [
        OraclePriority::Diagnostics,
        OraclePriority::Format,
        OraclePriority::Classify,
        OraclePriority::FixVerify,
    ];
    p.sort();
    assert_eq!(
        p,
        [
            OraclePriority::Classify,
            OraclePriority::FixVerify,
            OraclePriority::Format,
            OraclePriority::Diagnostics,
        ]
    );
}

// ## m5-t46: libpg_query judges refinement fragments (Task 1a's stub answered `Unavailable`);
// what proves nothing about the text still answers `Unavailable`.
#[test]
fn pg_split_oracle_judges_fragments() {
    let _serial = serial();
    let r = |a: u32, b: u32| TextRange::new(a.into(), b.into());
    let at = TextSize::from(0);
    let o = PgSplitOracle::default();
    assert_eq!(
        o.check(at, "INSERT INTO t\n\nSELECT 1", &[r(0, 13), r(15, 23)]),
        FragmentVerdict::WholeParses
    );
    assert_eq!(
        o.check(at, "select * from t\n\nselect 1", &[r(0, 15), r(17, 25)]),
        FragmentVerdict::WholeFailsPiecesParse
    );
    assert_eq!(
        o.check(
            at,
            "select * from t\n\nselect 1 from",
            &[r(0, 15), r(17, 30)]
        ),
        FragmentVerdict::Neither
    );
    // Brackets nested past the oracle's limit: refused unparsed, so nothing is proven.
    let deep = format!("select {}1{}\nselect 1", "(".repeat(300), ")".repeat(300));
    let n = u32::try_from(deep.len()).unwrap();
    assert_eq!(
        o.check(at, &deep, &[r(0, 608), r(609, n)]),
        FragmentVerdict::Unavailable
    );
    assert_eq!(
        o.check(at, "select 1", &[r(0, 4), r(2, 99)]),
        FragmentVerdict::Unavailable,
        "a piece outside the fragment"
    );
    // A stale document version: the job is dropped unrun.
    let stale = PgSplitOracle::new(
        9,
        DocVersion {
            current: Arc::new(AtomicU64::new(2)),
            version: 1,
        },
    );
    assert_eq!(
        stale.check(at, "select * from t\n\nselect 1", &[r(0, 15), r(17, 25)]),
        FragmentVerdict::Unavailable
    );
    let current = PgSplitOracle::new(
        9,
        DocVersion {
            current: Arc::new(AtomicU64::new(1)),
            version: 1,
        },
    );
    assert_eq!(
        current.check(at, "select * from t\n\nselect 1", &[r(0, 15), r(17, 25)]),
        FragmentVerdict::WholeFailsPiecesParse
    );
}

// ## m5-t46 (R-M5-28): a refinement job queues at diagnostics priority behind a classification
// and is coalesced per statement: a newer check of the same statement replaces a queued one,
// which then answers `Unavailable`.
#[test]
fn a_refinement_job_is_coalesced_and_queues_after_classify() {
    let _serial = serial();
    let text = "select * from t\n\nselect 1";
    let pieces = [
        TextRange::new(0.into(), 15.into()),
        TextRange::new(17.into(), 25.into()),
    ];
    let current = Arc::new(AtomicU64::new(1));
    let check = |current: &Arc<AtomicU64>| {
        let oracle = PgSplitOracle::new(
            5,
            DocVersion {
                current: Arc::clone(current),
                version: 1,
            },
        );
        thread::spawn(move || oracle.check(TextSize::from(30), text, &pieces))
    };
    // Hold the parser thread.
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let blocker = submit(OraclePriority::Classify, move || {
        started_tx.send(()).unwrap();
        let _ = release_rx.recv();
    });
    started_rx.recv().unwrap();
    let first = check(&current);
    until(|| queued(OraclePriority::Diagnostics) == 1);
    // A classification queued after it runs before it.
    let classify = submit(OraclePriority::Classify, || {
        queued(OraclePriority::Diagnostics)
    });
    let second = check(&current);
    assert_eq!(
        first.join().unwrap(),
        FragmentVerdict::Unavailable,
        "superseded by the newer check of the same statement"
    );
    release_tx.send(()).unwrap();
    blocker.wait().unwrap();
    assert_eq!(
        classify.wait(),
        Ok(1),
        "the classification ran while the refinement job still waited"
    );
    assert_eq!(
        second.join().unwrap(),
        FragmentVerdict::WholeFailsPiecesParse
    );
}
