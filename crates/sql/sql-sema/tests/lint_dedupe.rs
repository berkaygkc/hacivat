//! M5 Task 32 (R-M5-85): one source per unknown name in sema's output.

mod support;

use support::*;

/// An unknown name is reported once, by `resolve.missing-*`: lint's `correctness.unknown-*` for
/// the same name and range is left out of sema's output (the `sql-lint` rule itself still
/// reports it to direct callers), and the other lint findings stay.
#[test]
fn an_unknown_name_is_reported_once() {
    big(|| {
        let db = seeded(
            "SELECT * FROM nope_table;\nSELECT nope FROM customers;\nDELETE FROM audit_log;",
            &playground(),
        );
        let mut got = codes(&analyse(&db, F));
        got.sort();
        assert_eq!(
            got,
            [
                "lint.destructive.delete-without-where",
                "resolve.missing-column",
                "resolve.missing-relation",
            ]
        );
        let lint = db.analysis().lint(F, everything()).expect("not cancelled");
        assert!(
            lint.iter()
                .all(|d| !d.code.starts_with("lint.correctness.unknown-")),
            "{lint:?}"
        );
    });
}
