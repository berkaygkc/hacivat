//! M5 Task 1a: the oracle's M5 seams: job priorities in R-M5-28's order (the queue stays FIFO
//! until Task 29), and the PG refinement oracle (Task 46; it answered `Unavailable` before).

use sql_oracle_pg::OraclePriority;
use sql_oracle_pg::split_check::PgSplitOracle;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use sql_split::refine::{DocVersion, FragmentOracle, FragmentVerdict};
use sql_text::{TextRange, TextSize};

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
