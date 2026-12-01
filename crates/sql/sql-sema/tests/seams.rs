//! M5 Task 1a: the salsa crate's seam has no salsa type in its public API, and an `Analysis`
//! has the thread shape Task 1d (i) measured for salsa's clone: `Send`, not `Sync`.

use sql_sema::{Analysis, Cancelled, SqlDb};

/// Resolves to a single impl, and so compiles, only when `T` is not `Sync` (two impls apply to
/// a `Sync` type, and the call becomes ambiguous).
trait AmbiguousIfSync<A> {
    fn some_item() {}
}
impl<T: ?Sized> AmbiguousIfSync<()> for T {}
impl<T: ?Sized + Sync> AmbiguousIfSync<u8> for T {}

#[test]
fn analysis_moves_to_a_pool_thread_but_is_never_shared() {
    <Analysis as AmbiguousIfSync<_>>::some_item();
    let db = SqlDb::new();
    let a = db.analysis();
    let revision = a.revision();
    // Moved into another thread (a pool job), read there.
    let seen = std::thread::spawn(move || a.revision()).join().unwrap();
    assert_eq!(seen, revision);
}

#[test]
fn cancellation_names_salsas_three_reasons() {
    let all = [
        Cancelled::PendingWrite,
        Cancelled::Local,
        Cancelled::PropagatedPanic,
    ];
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

/// Public items and their full headers (a signature over several lines included): the text from
/// a line starting `pub ` up to its `{`, `;` or `=`; a one-line `pub field: Type,` ends at its
/// comma.
fn public_headers(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for line in src.lines() {
        let l = line.trim();
        let starts = cur.is_none() && l.starts_with("pub ");
        if starts {
            cur = Some(String::new());
        }
        if let Some(h) = cur.as_mut() {
            h.push_str(l);
            h.push(' ');
            let field = starts && l.ends_with(',') && !l.contains("fn ");
            if field || l.contains('{') || l.ends_with(';') || l.contains(" = ") {
                out.push(cur.take().unwrap());
            }
        }
    }
    out.extend(cur);
    out
}

#[test]
fn no_salsa_type_in_the_public_api() {
    let src = include_str!("../src/lib.rs");
    let headers = public_headers(src);
    assert!(headers.iter().any(|h| h.starts_with("pub fn analysis")));
    for h in &headers {
        assert!(!h.contains("salsa"), "public salsa type: {h}");
    }
    // The scan sees a type on a continuation line.
    let hostile = "pub fn f(\n    x: u8,\n) -> salsa::Revision {\n";
    assert!(public_headers(hostile).iter().any(|h| h.contains("salsa")));
}
