//! M5 Task 1a: the oracle's M5 seams: job priorities in R-M5-28's order (Task 29 made the queue
//! a priority queue: `tests/priority.rs`), and the PG refinement oracle answers `Unavailable` until
//! Task 46.

use sql_oracle_pg::OraclePriority;
use sql_oracle_pg::split_check::PgSplitOracle;
use sql_split::refine::{FragmentOracle, FragmentVerdict};
use sql_text::TextRange;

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

#[test]
fn stub_pg_split_oracle_is_unavailable() {
    let v = PgSplitOracle.check(
        "INSERT INTO t\n\nSELECT 1",
        &[
            TextRange::new(0.into(), 13.into()),
            TextRange::new(15.into(), 23.into()),
        ],
    );
    assert_eq!(v, FragmentVerdict::Unavailable);
}
