//! M5 Task 29: libpg_query job priorities (R-M5-28): the oracle's one thread takes jobs in the
//! order classify > fix verify > format > diagnostics; diagnostics jobs are coalesced per
//! statement and dropped when their document version is stale; a format caller submits one job
//! per statement, so a classification that arrives meanwhile runs before the next statement.
//!
//! Every test holds the parser thread with a blocker job while it queues its own jobs, and the
//! tests of this binary run one at a time ([`serial`]), so the queue holds only their jobs.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use sql_oracle_pg::stack::{
    CoalesceKey, JobError, VersionGate, simulate_unavailable_on_this_thread, submit,
    submit_coalesced,
};
use sql_oracle_pg::tree::{fingerprint, fingerprint_at, is_unavailable};
use sql_oracle_pg::{OraclePriority, on_parser_stack, on_parser_stack_at};

type Log = Arc<Mutex<Vec<String>>>;

/// One test at a time: the queue is process-wide.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Holds the parser thread until the returned sender is dropped or sent to; returns once the
/// blocker is running.
fn hold_the_thread() -> (mpsc::Sender<()>, sql_oracle_pg::stack::Pending<()>) {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let pending = submit(OraclePriority::Classify, move || {
        started_tx.send(()).unwrap();
        let _ = release_rx.recv();
    });
    started_rx.recv().expect("the blocker runs");
    (release_tx, pending)
}

fn record(log: &Log, tag: String) -> impl FnOnce() + Send + 'static {
    let log = Arc::clone(log);
    move || log.lock().unwrap().push(tag)
}

#[test]
fn classify_job_overtakes_queued_format_jobs() {
    let _serial = serial();
    let log: Log = Arc::default();
    let (release, blocker) = hold_the_thread();
    let formats: Vec<_> = (0..200)
        .map(|i| submit(OraclePriority::Format, record(&log, format!("F{i}"))))
        .collect();
    let classify = submit(OraclePriority::Classify, record(&log, "C".into()));
    release.send(()).unwrap();
    blocker.wait().unwrap();
    classify.wait().unwrap();
    for f in formats {
        f.wait().unwrap();
    }
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 201);
    assert_eq!(log[0], "C", "the classification ran after {:?}", &log[..3]);
    // The format jobs keep their own order.
    let expected: Vec<String> = (0..200).map(|i| format!("F{i}")).collect();
    assert_eq!(&log[1..], expected.as_slice());
}

#[test]
fn jobs_run_in_priority_order_then_fifo() {
    let _serial = serial();
    let log: Log = Arc::default();
    let (release, blocker) = hold_the_thread();
    let order = [
        (OraclePriority::Diagnostics, "D1"),
        (OraclePriority::Format, "F1"),
        (OraclePriority::FixVerify, "V1"),
        (OraclePriority::Diagnostics, "D2"),
        (OraclePriority::Classify, "C1"),
        (OraclePriority::Format, "F2"),
        (OraclePriority::FixVerify, "V2"),
        (OraclePriority::Classify, "C2"),
    ];
    let jobs: Vec<_> = order
        .iter()
        .map(|(p, tag)| submit(*p, record(&log, (*tag).to_string())))
        .collect();
    release.send(()).unwrap();
    blocker.wait().unwrap();
    for j in jobs {
        j.wait().unwrap();
    }
    assert_eq!(
        *log.lock().unwrap(),
        ["C1", "C2", "V1", "V2", "F1", "F2", "D1", "D2"]
    );
}

#[test]
fn stale_diagnostics_jobs_are_dropped() {
    let _serial = serial();
    let log: Log = Arc::default();
    let current = Arc::new(AtomicU64::new(7));
    let (release, blocker) = hold_the_thread();
    let key = CoalesceKey {
        document: 1,
        statement: 40,
    };
    let stale = submit_coalesced(
        key,
        VersionGate::new(Arc::clone(&current), 7),
        record(&log, "stale".into()),
    );
    // The document moves on to version 8 before the thread is free; a job for version 8 is
    // queued after the stale one.
    current.store(8, Ordering::SeqCst);
    let other = submit_coalesced(
        CoalesceKey {
            document: 1,
            statement: 41,
        },
        VersionGate::new(Arc::clone(&current), 8),
        record(&log, "fresh".into()),
    );
    release.send(()).unwrap();
    blocker.wait().unwrap();
    assert_eq!(stale.wait(), Err(JobError::Stale));
    assert_eq!(other.wait(), Ok(()));
    assert_eq!(*log.lock().unwrap(), ["fresh"]);
}

#[test]
fn a_job_already_stale_when_submitted_never_runs() {
    let _serial = serial();
    let current = Arc::new(AtomicU64::new(3));
    let ran = Arc::new(AtomicU64::new(0));
    let r = Arc::clone(&ran);
    let job = submit_coalesced(
        CoalesceKey {
            document: 9,
            statement: 0,
        },
        VersionGate::new(current, 2),
        move || {
            r.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert_eq!(job.wait(), Err(JobError::Stale));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
}

#[test]
fn diagnostics_jobs_are_coalesced_per_statement() {
    let _serial = serial();
    let log: Log = Arc::default();
    let current = Arc::new(AtomicU64::new(1));
    let (release, blocker) = hold_the_thread();
    let key = CoalesceKey {
        document: 2,
        statement: 5,
    };
    let first = submit_coalesced(
        key,
        VersionGate::new(Arc::clone(&current), 1),
        record(&log, "first".into()),
    );
    let neighbour = submit_coalesced(
        CoalesceKey {
            document: 2,
            statement: 6,
        },
        VersionGate::new(Arc::clone(&current), 1),
        record(&log, "neighbour".into()),
    );
    let second = submit_coalesced(
        key,
        VersionGate::new(Arc::clone(&current), 1),
        record(&log, "second".into()),
    );
    // The replaced job is answered at once, before the thread is free.
    assert_eq!(first.wait(), Err(JobError::Superseded));
    release.send(()).unwrap();
    blocker.wait().unwrap();
    assert_eq!(neighbour.wait(), Ok(()));
    assert_eq!(second.wait(), Ok(()));
    assert_eq!(*log.lock().unwrap(), ["neighbour", "second"]);
}

#[test]
fn format_jobs_yield_between_statements() {
    let _serial = serial();
    // A format caller submits one job per statement and waits for it before the next, so a
    // classification that arrives while statement 1 runs goes before statement 2.
    let log: Log = Arc::default();
    let (in_first_tx, in_first_rx) = mpsc::channel::<()>();
    let (go_on_tx, go_on_rx) = mpsc::channel::<()>();
    let go_on_rx = Arc::new(Mutex::new(Some(go_on_rx)));
    let format_log = Arc::clone(&log);
    let formatter = std::thread::spawn(move || {
        for i in 1..=3 {
            let log = Arc::clone(&format_log);
            let in_first = in_first_tx.clone();
            let go_on = Arc::clone(&go_on_rx);
            on_parser_stack_at(OraclePriority::Format, move || {
                log.lock().unwrap().push(format!("F{i}"));
                if i == 1 {
                    in_first.send(()).unwrap();
                    let rx = go_on.lock().unwrap().take().unwrap();
                    rx.recv().unwrap();
                }
            })
            .expect("a format job runs");
        }
    });
    in_first_rx.recv().unwrap();
    // Statement 1 is running; queue a classification, then let statement 1 finish.
    let classify = submit(OraclePriority::Classify, record(&log, "C".into()));
    go_on_tx.send(()).unwrap();
    classify.wait().unwrap();
    formatter.join().unwrap();
    assert_eq!(*log.lock().unwrap(), ["F1", "C", "F2", "F3"]);
}

#[test]
fn existing_callers_are_classifications() {
    let _serial = serial();
    // `on_parser_stack` keeps its M3 signature and queues at `Classify`.
    let log: Log = Arc::default();
    let (release, blocker) = hold_the_thread();
    let format = submit(OraclePriority::Format, record(&log, "F".into()));
    let l = Arc::clone(&log);
    let m3 =
        std::thread::spawn(move || on_parser_stack(move || l.lock().unwrap().push("M3".into())));
    // Wait until the M3 call is queued (the tests run one at a time, so it is the only one).
    while sql_oracle_pg::stack::queued(OraclePriority::Classify) == 0 {
        std::thread::yield_now();
    }
    release.send(()).unwrap();
    blocker.wait().unwrap();
    m3.join().unwrap().unwrap();
    format.wait().unwrap();
    assert_eq!(*log.lock().unwrap(), ["M3", "F"]);
}

#[test]
fn a_panicking_job_reports_it_and_the_thread_survives() {
    let _serial = serial();
    let p = submit(OraclePriority::Format, || -> u8 { panic!("boom") });
    assert_eq!(p.wait(), Err(JobError::Panicked));
    assert_eq!(
        on_parser_stack_at(OraclePriority::Diagnostics, || 5),
        Some(5)
    );
}

#[test]
fn inside_a_job_every_priority_runs_inline() {
    let _serial = serial();
    let r = on_parser_stack_at(OraclePriority::Diagnostics, || {
        let inner = on_parser_stack_at(OraclePriority::Format, || std::thread::current().id());
        (std::thread::current().id(), inner)
    })
    .unwrap();
    assert_eq!(Some(r.0), r.1);
}

#[test]
fn an_unavailable_oracle_fails_closed() {
    let _serial = serial();
    simulate_unavailable_on_this_thread(true);
    let job = submit(OraclePriority::Format, || 1);
    let fp = fingerprint_at("SELECT 1", OraclePriority::Format);
    let classify = on_parser_stack(|| 1);
    simulate_unavailable_on_this_thread(false);
    assert_eq!(job.wait(), Err(JobError::Unavailable));
    let e = fp.unwrap_err();
    assert!(is_unavailable(&e), "{e:?}");
    assert_eq!(classify, None);
    // Other threads and this one afterwards are unaffected.
    assert_eq!(
        fingerprint_at("SELECT 1", OraclePriority::Format),
        fingerprint("SELECT 1")
    );
    assert!(fingerprint("SELECT 1").is_ok());
}

#[test]
fn fingerprint_at_answers_as_fingerprint() {
    let _serial = serial();
    for sql in ["SELECT 1", "select a from t where b = 2", "SELEC 1"] {
        assert_eq!(
            fingerprint_at(sql, OraclePriority::Format),
            fingerprint(sql),
            "{sql}"
        );
    }
    let e = fingerprint_at("SELEC 1", OraclePriority::Format).unwrap_err();
    assert!(!is_unavailable(&e));
}
