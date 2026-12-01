//! M5 Task 1a: the pinned salsa (`=0.28.7` with its macro crates at the same release; Task 1d
//! (i)) compiles an input and an LRU tracked function. A skewed `salsa-macro-rules` fails here
//! with `no rules expected 'lru'`.

#[salsa::input]
struct Src {
    text: String,
}

#[salsa::tracked(lru = 8)]
fn text_len(db: &dyn salsa::Database, src: Src) -> usize {
    src.text(db).len()
}

#[test]
fn the_pinned_salsa_compiles_lru_tracked_functions() {
    let db = salsa::DatabaseImpl::new();
    let src = Src::new(&db, "SELECT 1".to_string());
    // 0.28.7 answers an LRU tracked function's value by reference.
    assert_eq!(*text_len(&db, src), 8);
}
