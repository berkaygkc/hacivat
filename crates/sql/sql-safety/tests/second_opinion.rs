//! M5 Task 23: the interim golden and the sqlparser second opinion (R-M5-7, R-M5-26).
//!
//! - `interim_verdicts_unchanged_after_the_move`: the live `classify` path (MySQL, MariaDB and
//!   SQLite still on the interim plan, PostgreSQL on libpg_query) gives the golden frozen before
//!   the code move (`tests/data/interim_verdicts.tsv`), byte for byte.

#[path = "support/golden.rs"]
mod golden;

use std::path::PathBuf;

use sql_safety::classify;

#[test]
fn interim_verdicts_unchanged_after_the_move() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(golden::GOLDEN);
    let live = golden::render(classify);
    if std::env::var_os("HACIVAT_GOLDEN_WRITE").is_some() {
        std::fs::write(&path, &live).unwrap();
    }
    let frozen = std::fs::read_to_string(&path).unwrap_or_default();
    if frozen != live {
        let diff: Vec<String> = frozen
            .lines()
            .zip(live.lines())
            .filter(|(a, b)| a != b)
            .take(20)
            .map(|(a, b)| format!("golden: {a}\n  live: {b}"))
            .collect();
        panic!(
            "the live path differs from the frozen golden ({} vs {} lines):\n{}",
            frozen.lines().count(),
            live.lines().count(),
            diff.join("\n")
        );
    }
    // Every corpus is there, and the ids are unique.
    let ids: std::collections::BTreeSet<&str> = live
        .lines()
        .skip(2)
        .map(|l| l.split('\t').next().unwrap())
        .collect();
    assert_eq!(ids.len(), live.lines().count() - 2);
    for prefix in ["safe06:", "safe06i:", "read:", "gap:", "seed:"] {
        assert!(
            ids.iter().filter(|i| i.starts_with(prefix)).count() >= 20,
            "{prefix}"
        );
    }
}
