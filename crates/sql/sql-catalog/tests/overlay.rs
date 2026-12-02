//! M5 Task 5: the persistent overlay (alg/12 SQL-RES-03 data): `ServerDependent` probes are
//! `Unknown`, never `Missing`; overlays share every untouched node; a view filter never hides
//! an object from a lookup (alg/02 HV-MODEL-02 edge 6); hits allocate nothing (HV-MODEL-02
//! "completion lookups never allocate on hits"); the built-ins layer only fills and falls back.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use sql_catalog::lookup::{Lookup, MissingReason, UnknownReason};
use sql_catalog::overlay::{RelEntry, probe_column, probe_relation};
use sql_catalog::types::{ColumnInfo, FnArg, FnKind, FnSig, RelRef};
use sql_catalog::{
    BuiltinLayer, CatOp, CatalogView, DdlDelta, MemCatalog, ObjDef, ObjKind, ObjRef, OverlayView,
};
use sql_ident::Ident;
use sql_ident::key::{DialectId, IdentCtx, IdentKey, NameClass, match_key};

// ---------------------------------------------------------------------------------------------
// A counting allocator: counts allocations made by this thread while counting is on (other test
// threads allocate freely).

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn note() {
    // `try_with`: the thread-locals may be gone while a thread exits.
    let on = COUNTING.try_with(Cell::get).unwrap_or(false);
    if on {
        let _ = COUNT.try_with(|c| c.set(c.get() + 1));
    }
}

// The plan's "counting allocator" (Task 5) needs an `unsafe impl`: a test-only exception to the
// workspace's `unsafe_code = "deny"` (ADR 0010 `## m5-t05`), forwarding to `System` unchanged.
// SAFETY: every method forwards to `System` unchanged; the counter touches only const-initialised
// thread-locals, which never allocate.
#[expect(
    unsafe_code,
    reason = "test-only counting allocator (plan Task 5, ADR 0010 m5-t05); forwards to System"
)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: forwarded with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded with the caller's pointer and layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: forwarded with the caller's layout.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        // SAFETY: forwarded with the caller's arguments.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// The allocations `f` makes on this thread.
fn allocations<R>(f: impl FnOnce() -> R) -> (usize, R) {
    COUNT.with(|c| c.set(0));
    COUNTING.with(|c| c.set(true));
    let r = f();
    COUNTING.with(|c| c.set(false));
    (COUNT.with(Cell::get), r)
}

// ---------------------------------------------------------------------------------------------

fn pg() -> IdentCtx {
    IdentCtx::new(DialectId::Postgres)
}

fn k(s: &str) -> IdentKey {
    match_key(DialectId::Postgres, &pg(), s, false, NameClass::Table).unwrap()
}

fn quoted(s: &str) -> IdentKey {
    match_key(DialectId::Postgres, &pg(), s, true, NameClass::Table).unwrap()
}

fn ident(s: &str) -> Ident {
    Ident {
        text: Arc::from(s),
        quoted: false,
    }
}

fn rel(schema: &str, name: &str) -> RelRef {
    RelRef {
        schema: Arc::from(schema),
        name: Arc::from(name),
    }
}

fn seed() -> MemCatalog {
    MemCatalog::from_json(include_str!("../../sql-testkit/corpus/catalog/seed.json"))
        .expect("the seed fixture loads")
}

fn create(schema: &str, name: &str, cols: &[&str]) -> CatOp {
    CatOp::Create(ObjDef {
        obj: ObjRef {
            kind: ObjKind::Table,
            schema: Some(k(schema)),
            name: k(name),
        },
        spelling: Arc::from(name),
        columns: Some(
            cols.iter()
                .map(|c| ColumnInfo::named(c, "integer"))
                .collect(),
        ),
        temporary: false,
    })
}

fn delta(ops: Vec<CatOp>) -> Arc<DdlDelta> {
    Arc::new(DdlDelta(ops))
}

#[test]
fn server_dependent_key_is_unknown_not_missing() {
    // MySQL with `lower_case_table_names = 1`: table names compare ASCII-caselessly, and a
    // non-ASCII cased letter has no pinned rule (R-M4-41) until M4's probe pins it.
    let json = r#"{
        "dialect": "mysql",
        "lower_case_table_names": 1,
        "search_path": ["hv"],
        "schemas": [
            { "name": "hv", "relations": [
                { "name": "şehir", "columns": [ { "name": "ad", "type": "text" } ] },
                { "name": "customers", "columns": [ { "name": "id", "type": "bigint" },
                                                    { "name": "şube", "type": "text" } ] } ] },
            { "name": "shop", "relations": [
                { "name": "orders", "columns": [ { "name": "id", "type": "bigint" } ] } ] }
        ]
    }"#;
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let v = OverlayView::new(base, Vec::new());
    let my = v.ident_ctx().clone();
    assert_eq!(my.lower_case_table_names, 1);
    assert!(match_key(DialectId::MySql, &my, "ŞEHİR", false, NameClass::Table).is_err());

    let sd = Lookup::Unknown(UnknownReason::ServerDependent);
    assert_eq!(probe_relation(&v, &ident("hv"), &ident("ŞEHİR")), sd);
    // An exact stored-name match is found; an ASCII probe that a stored non-ASCII name might
    // fold onto is not a fact either.
    assert!(
        probe_relation(&v, &ident("hv"), &ident("şehir"))
            .found()
            .is_some()
    );
    assert_eq!(probe_relation(&v, &ident("hv"), &ident("SEHIR")), sd);
    assert!(
        probe_relation(&v, &ident("HV"), &ident("CUSTOMERS"))
            .found()
            .is_some()
    );
    // Where every name is ASCII, a miss is a fact.
    assert_eq!(
        probe_relation(&v, &ident("shop"), &ident("nope")),
        Lookup::Missing(MissingReason::NotFound)
    );

    // Columns compare caselessly at any `lower_case_table_names`.
    let customers = rel("hv", "customers");
    let sd = Lookup::Unknown(UnknownReason::ServerDependent);
    assert_eq!(probe_column(&v, &customers, &ident("ŞUBE")), sd);
    assert!(
        probe_column(&v, &customers, &ident("şube"))
            .found()
            .is_some()
    );
    assert!(probe_column(&v, &customers, &ident("ID")).found().is_some());
    assert_eq!(probe_column(&v, &customers, &ident("nope")), sd);
    assert_eq!(
        probe_column(&v, &rel("shop", "orders"), &ident("nope")),
        Lookup::Missing(MissingReason::NotFound)
    );
}

#[test]
fn overlays_share_structure() {
    let base: Arc<dyn CatalogView> = Arc::new(seed());
    let v1 = OverlayView::new(
        base,
        vec![delta(vec![
            create("public", "a", &["x"]),
            create("public", "b", &["y"]),
            create("audit", "log", &["z"]),
        ])],
    );
    let v2 = v1.apply(delta(vec![create("public", "c", &["w"])]));

    // The namespace the new delta did not touch is the same node.
    let (a1, a2) = (
        v1.layer().namespace(&k("audit")).unwrap(),
        v2.layer().namespace(&k("audit")).unwrap(),
    );
    assert!(Arc::ptr_eq(a1, a2));
    // The touched namespace is a new node whose untouched entries are shared.
    let (p1, p2) = (
        v1.layer().namespace(&k("public")).unwrap(),
        v2.layer().namespace(&k("public")).unwrap(),
    );
    assert!(!Arc::ptr_eq(p1, p2));
    for name in ["a", "b"] {
        let (Some(RelEntry::Defined(d1)), Some(RelEntry::Defined(d2))) =
            (p1.relation(&k(name)), p2.relation(&k(name)))
        else {
            panic!("{name} is defined in both views");
        };
        assert!(Arc::ptr_eq(d1, d2), "{name} is shared");
    }
    // Persistence: the older view does not see the newer delta.
    assert_eq!(
        v1.relation(&k("public"), &k("c")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert!(v2.relation(&k("public"), &k("c")).found().is_some());
    assert_eq!(v1.deltas().len(), 1);
    assert_eq!(v2.deltas().len(), 2);
}

#[test]
fn view_filter_never_hides_from_lookup() {
    // alg/02 HV-MODEL-02 edge 6: a view filter hides `audit_*` in the explorer; a lookup of
    // `audit_log` is still `Found`.
    let json = r#"{
        "dialect": "postgres",
        "encoding": "UTF8",
        "search_path": ["public"],
        "view_filters": [ { "schema": "public", "pattern": "audit_*" } ],
        "schemas": [ { "name": "public", "relations": [
            { "name": "audit_log", "columns": [ { "name": "actor", "type": "text" } ] },
            { "name": "orders", "columns": [ { "name": "id", "type": "bigint" } ] } ] } ]
    }"#;
    let mem = MemCatalog::from_json(json).unwrap();
    let audit = rel("public", "audit_log");
    assert!(mem.hidden_by_view_filter(&audit), "the filter is in force");
    assert!(!mem.hidden_by_view_filter(&rel("public", "orders")));

    let base: Arc<dyn CatalogView> = Arc::new(mem);
    let v = OverlayView::new(base.clone(), Vec::new());
    for view in [&*base, &v as &dyn CatalogView] {
        assert!(
            view.relation(&k("public"), &k("audit_log"))
                .found()
                .is_some()
        );
        assert!(view.columns(&audit).found().is_some());
        let Lookup::Found(list) = view.relations(&k("public")) else {
            panic!("public is complete");
        };
        assert!(list.iter().any(|r| r.name == audit));
        assert!(
            probe_relation(view, &ident("public"), &ident("AUDIT_LOG"))
                .found()
                .is_some()
        );
    }
}

#[test]
fn lookups_allocate_nothing_on_hits() {
    let base: Arc<dyn CatalogView> = Arc::new(seed());
    let v = OverlayView::new(
        base.clone(),
        vec![delta(vec![
            create("public", "tmp_x", &["a"]),
            CatOp::Create(ObjDef {
                obj: ObjRef {
                    kind: ObjKind::Function,
                    schema: Some(k("public")),
                    name: k("f"),
                },
                spelling: Arc::from("f"),
                columns: None,
                temporary: false,
            }),
        ])],
    );
    let (public, customers, tmp_x, mixed, f) = (
        k("public"),
        k("customers"),
        k("tmp_x"),
        quoted("MixedCase"),
        k("f"),
    );
    let fns = r#"{ "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
                   "schemas": [ { "name": "public", "functions": [
                       { "name": "g", "args": [ { "type": "int" } ], "returns": "int" } ] } ] }"#;
    let joined = OverlayView::new(
        Arc::new(MemCatalog::from_json(fns).unwrap()),
        vec![delta(vec![CatOp::Create(ObjDef {
            obj: ObjRef {
                kind: ObjKind::Function,
                schema: None,
                name: k("g"),
            },
            spelling: Arc::from("g"),
            columns: None,
            temporary: false,
        })])],
    );
    let g = k("g");
    let (customers_ref, tmp_ref, sehir_ref) = (
        rel("public", "customers"),
        rel("public", "tmp_x"),
        rel("public", "şehir"),
    );
    let run = || {
        let mut hits = 0;
        for view in [&*base, &v as &dyn CatalogView] {
            hits += usize::from(view.relation(&public, &customers).found().is_some());
            hits += usize::from(view.relation(&public, &mixed).found().is_some());
            hits += usize::from(view.columns(&customers_ref).found().is_some());
            hits += usize::from(view.columns(&sehir_ref).found().is_some());
            hits += usize::from(view.foreign_keys(&customers_ref).found().is_some());
            hits += usize::from(view.search_path().found().is_some());
        }
        hits += usize::from(v.relation(&public, &tmp_x).found().is_some());
        hits += usize::from(v.columns(&tmp_ref).found().is_some());
        hits += usize::from(v.functions(&public, &f).found().is_some());
        // A base overload joined with a file-created one (fix round 1).
        hits += usize::from(
            joined
                .functions(&public, &g)
                .found()
                .is_some_and(|sigs| sigs.len() == 2),
        );
        hits
    };
    // The counter is live.
    let (control, _) = allocations(|| std::hint::black_box(Vec::<u8>::with_capacity(8)));
    assert!(control > 0, "the counting allocator counts");
    // Warm up (lazy statics, thread-locals), then count.
    assert_eq!(run(), 16);
    let (n, hits) = allocations(run);
    assert_eq!(hits, 16);
    assert_eq!(n, 0, "lookups that hit allocated {n} times");
}

#[test]
fn builtins_fill_name_only_signatures_and_never_override() {
    // MySQL built-ins are known by name only in M4's snapshots (X-8); the curated rows fill
    // them, and an introspected signature wins (R-M5-33: a fallback layer only).
    let json = r#"{
        "dialect": "mysql",
        "search_path": ["hv"],
        "schemas": [ { "name": "hv", "relations": [], "functions": [
            { "name": "DATE_FORMAT", "kind": "function" },
            { "name": "my_fn", "kind": "function", "args": [ { "type": "int" } ], "returns": "int" } ] } ]
    }"#;
    let my = IdentCtx::new(DialectId::MySql);
    let key = |s: &str| match_key(DialectId::MySql, &my, s, false, NameClass::Routine).unwrap();
    let curated = |name: &str, args: &[&str]| FnSig {
        schema: Arc::from(""),
        name: Arc::from(name),
        args: Some(
            args.iter()
                .map(|a| FnArg::input(None, Arc::from(*a)))
                .collect(),
        ),
        returns: Some(Arc::from("text")),
        returns_set: false,
        kind: FnKind::Function,
        volatility: sql_catalog::types::Volatility::Unknown,
        language: None,
    };
    let layer = BuiltinLayer::from_rows(
        DialectId::MySql,
        [
            curated("date_format", &["date", "format"]),
            curated("my_fn", &["text"]),
            curated("now", &[]),
        ],
    );
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let v = OverlayView::new(base, Vec::new()).with_builtins(layer);

    let Lookup::Found(df) = v.functions(&key("hv"), &key("date_format")) else {
        panic!("DATE_FORMAT is known");
    };
    assert_eq!(df.len(), 1);
    assert_eq!(df[0].args.as_ref().map(Vec::len), Some(2), "filled: {df:?}");
    let Lookup::Found(mine) = v.functions(&key("hv"), &key("my_fn")) else {
        panic!("my_fn is known");
    };
    assert_eq!(&*mine[0].args.as_ref().unwrap()[0].type_name, "int");
    // Not in the snapshot: an unqualified call finds the curated row; a qualified `hv.now` is
    // a stored function lookup and never a built-in (fix round 1).
    assert!(v.builtin_functions(&key("NOW")).found().is_some());
    assert_eq!(
        v.functions(&key("hv"), &key("NOW")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert_eq!(
        v.builtin_functions(&key("nope")),
        Lookup::Missing(MissingReason::NotFound)
    );
    // A file-created routine named like a built-in is the file's, name only: never filled.
    let mine = v.apply(delta(vec![CatOp::Create(ObjDef {
        obj: ObjRef {
            kind: ObjKind::Function,
            schema: None,
            name: key("date_format"),
        },
        spelling: Arc::from("date_format"),
        columns: None,
        temporary: false,
    })]));
    let Lookup::Found(df) = mine.functions(&key("hv"), &key("date_format")) else {
        panic!("date_format is known");
    };
    assert_eq!(df.len(), 2, "{df:?}");
    assert_eq!(df[0].args.as_ref().map(Vec::len), Some(2));
    assert!(df[1].is_name_only());

    // ## m5-t34: the default layer holds the curated rows (`data/functions/mysql.toml`), so an
    // unqualified built-in miss is a fact of that layer (`sql-resolve` keeps the whole call
    // `Unknown`: a loadable function may answer it); a qualified miss is the base's.
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let v = OverlayView::new(base, Vec::new());
    assert_eq!(
        v.builtin_functions(&key("nope")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert!(v.builtin_functions(&key("date_format")).found().is_some());
    assert_eq!(
        v.functions(&key("hv"), &key("nope")),
        Lookup::Missing(MissingReason::NotFound)
    );
    // PostgreSQL's built-ins are `pg_catalog`'s, from the snapshot: no second layer.
    assert_eq!(
        BuiltinLayer::for_dialect(DialectId::Postgres).functions(&k("abs")),
        Lookup::Missing(MissingReason::NotFound)
    );
}

#[test]
fn file_created_non_ascii_names_keep_misses_server_dependent() {
    // R-M4-41 for the layer's own names: on MySQL a file-created `şehir` may compare equal to
    // `SEHIR` on the server (unpinned), so that miss is not a fact.
    let json = r#"{ "dialect": "mysql", "lower_case_table_names": 1, "search_path": ["hv"],
                    "schemas": [ { "name": "hv", "relations": [
                        { "name": "orders", "columns": [ { "name": "id", "type": "int" } ] } ] } ] }"#;
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let before = OverlayView::new(base.clone(), Vec::new());
    assert_eq!(
        probe_relation(&before, &ident("hv"), &ident("SEHIR")),
        Lookup::Missing(MissingReason::NotFound)
    );
    let my = IdentCtx {
        lower_case_table_names: 1,
        ..IdentCtx::new(DialectId::MySql)
    };
    let sehir = sql_ident::key::FoldRule::for_names(DialectId::MySql, &my, NameClass::Table)
        .unwrap()
        .key(&Arc::from("şehir"));
    let v = OverlayView::new(
        base,
        vec![delta(vec![CatOp::Create(ObjDef {
            obj: ObjRef {
                kind: ObjKind::Table,
                schema: None,
                name: sehir,
            },
            spelling: Arc::from("şehir"),
            columns: Some(vec![ColumnInfo::named("ad", "text")]),
            temporary: false,
        })])],
    );
    assert!(
        probe_relation(&v, &ident("hv"), &ident("şehir"))
            .found()
            .is_some()
    );
    assert_eq!(
        probe_relation(&v, &ident("hv"), &ident("SEHIR")),
        Lookup::Unknown(UnknownReason::ServerDependent)
    );
    assert!(
        probe_relation(&v, &ident("HV"), &ident("ORDERS"))
            .found()
            .is_some()
    );
}
