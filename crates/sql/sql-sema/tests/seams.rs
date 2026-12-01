//! M5 Task 1a: the salsa crate's seam has no salsa type in its public API and answers nothing.

use sql_sema::{Analysis, Cancelled, FileId, SqlDb};

#[test]
fn analysis_snapshots_are_send_and_cloneable_from_the_host() {
    fn send<T: Send + 'static>(_: &T) {}
    let db = SqlDb::new();
    let a: Analysis = db.analysis();
    send(&a);
    assert_eq!(a.clone().revision(), a.revision());
    let _ = (Cancelled, FileId(0));
}

#[test]
fn no_salsa_type_in_the_public_api() {
    let src = include_str!("../src/lib.rs");
    for line in src.lines().filter(|l| l.trim_start().starts_with("pub ")) {
        assert!(!line.contains("salsa::"), "public salsa type: {line}");
    }
}
