//! M5 Task 1a: the salsa crate's seam has no salsa type in its public API, and `SqlDb` and
//! `Analysis` have the thread shape Task 1d (i) measured for salsa's database and its clone:
//! `Send`, not `Sync`; an `Analysis` is not `Clone` (one snapshot per reader job, rule 1).

use sql_sema::{Analysis, SqlDb};

/// Resolves to a single impl, and so compiles, only when `T` is not `Sync` (two impls apply to
/// a `Sync` type, and the call becomes ambiguous).
trait AmbiguousIfSync<A> {
    fn some_item() {}
}
impl<T: ?Sized> AmbiguousIfSync<()> for T {}
impl<T: ?Sized + Sync> AmbiguousIfSync<u8> for T {}

/// The same check for `Clone`.
trait AmbiguousIfClone<A> {
    fn some_item() {}
}
impl<T: ?Sized> AmbiguousIfClone<()> for T {}
impl<T: Clone> AmbiguousIfClone<u8> for T {}

fn assert_send<T: Send>() {}

#[test]
fn database_and_snapshot_move_between_threads_but_are_never_shared() {
    <Analysis as AmbiguousIfSync<_>>::some_item();
    <SqlDb as AmbiguousIfSync<_>>::some_item();
    <Analysis as AmbiguousIfClone<_>>::some_item();
    assert_send::<Analysis>();
    assert_send::<SqlDb>();
    // The host moves the database into its thread; a snapshot moves into a pool job.
    let db = std::thread::spawn(SqlDb::new).join().unwrap();
    let a = db.analysis();
    let revision = a.revision();
    let seen = std::thread::spawn(move || a.revision()).join().unwrap();
    assert_eq!(seen, revision);
}

/// The public surface of a source file, as text items to search for a backend type: every
/// `pub` item's header (a signature over several lines included), the whole body of every `pub
/// enum` (variant payloads) and `pub trait` (method signatures), and every `impl` header
/// (`impl From<backend::T> for Ours`). Line comments are dropped first.
fn public_surface(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    // A `pub enum`/`pub trait` body is read to its closing brace.
    let mut block_depth: Option<i32> = None;
    for raw in src.lines() {
        let l = raw.split("//").next().unwrap_or("").trim();
        if let Some(depth) = block_depth.as_mut() {
            let h = cur.as_mut().expect("a block has an item");
            h.push_str(l);
            h.push(' ');
            *depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
            if *depth <= 0 {
                out.push(cur.take().unwrap());
                block_depth = None;
            }
            continue;
        }
        let starts = cur.is_none() && (l.starts_with("pub ") || l.starts_with("impl"));
        if starts {
            cur = Some(String::new());
        }
        if let Some(h) = cur.as_mut() {
            h.push_str(l);
            h.push(' ');
            let block = h.starts_with("pub enum ") || h.starts_with("pub trait ");
            let field = starts && l.ends_with(',') && !l.contains("fn ");
            if block && l.contains('{') {
                let depth = l.matches('{').count() as i32 - l.matches('}').count() as i32;
                if depth > 0 {
                    block_depth = Some(depth);
                } else {
                    out.push(cur.take().unwrap());
                }
            } else if !block && (field || l.contains('{') || l.ends_with(';') || l.contains(" = "))
            {
                out.push(cur.take().unwrap());
            }
        }
    }
    out.extend(cur);
    out
}

/// The scanner sees each hiding place the review named (fix round 2, N5).
fn assert_scanner_sees(backend: &str) {
    let cases = [
        format!("pub fn f(\n    x: u8,\n) -> {backend}::T {{\n"),
        format!("pub struct S {{\n    pub inner: {backend}::T,\n}}\n"),
        format!("pub enum E {{\n    A,\n    B({backend}::T),\n}}\n"),
        format!("pub enum E {{\n    C {{\n        x: {backend}::T,\n    }},\n}}\n"),
        format!("pub trait Tr {{\n    fn get(&self) -> {backend}::T;\n}}\n"),
        format!("impl From<{backend}::T> for Ours {{\n    fn from(t: T) -> Self {{ Ours }}\n}}\n"),
    ];
    for c in &cases {
        assert!(
            public_surface(c).iter().any(|h| h.contains(backend)),
            "missed: {c}"
        );
    }
    // A private item and a comment are not the surface.
    let private = format!("fn f() -> {backend}::T {{}}\n// pub fn g() -> {backend}::T\n");
    assert!(!public_surface(&private).iter().any(|h| h.contains(backend)));
}

#[test]
fn no_salsa_type_in_the_public_api() {
    assert_scanner_sees("salsa");
    let src = include_str!("../src/lib.rs");
    let surface = public_surface(src);
    assert!(surface.iter().any(|h| h.starts_with("pub fn analysis")));
    assert!(surface.iter().any(|h| h.starts_with("pub enum Cancelled")));
    for h in &surface {
        assert!(!h.contains("salsa::"), "public salsa type: {h}");
    }
    // ## m5-t25: the query graph's modules are private; none of them declares a public item
    // (a `pub` item there would be reachable through a re-export).
    for (name, src) in [
        ("db.rs", include_str!("../src/db.rs")),
        ("queries.rs", include_str!("../src/queries.rs")),
        ("shape.rs", include_str!("../src/shape.rs")),
    ] {
        let public: Vec<String> = public_surface(src)
            .into_iter()
            .filter(|h| h.starts_with("pub "))
            .collect();
        assert!(public.is_empty(), "{name}: {public:?}");
    }
}
