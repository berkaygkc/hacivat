//! M5 Task 1a: the overlays, built-ins and fixture fail closed (F31) until Tasks 5 and 34, and
//! `CatalogView::search_path` defaults to `Unknown(NotLoaded)` (R-M5-33). Since Task 5: an
//! overlay over a catalog that knows nothing still knows nothing, the built-ins stay unloaded
//! until Task 34, and a fixture that is not one is refused.

use std::sync::Arc;

use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::types::RelRef;
use sql_catalog::{
    BuiltinLayer, CatalogView, DdlDelta, EmptyCatalog, FixtureError, MemCatalog, OverlayView,
};
use sql_dialect::DialectId;
use sql_ident::key::{IdentCtx, IdentKey, NameClass, match_key};

fn ctx() -> IdentCtx {
    IdentCtx {
        dialect: DialectId::Postgres,
        lower_case_table_names: 0,
        encoding: None,
    }
}

fn key(s: &str) -> IdentKey {
    match_key(DialectId::Postgres, &ctx(), s, true, NameClass::Other).unwrap()
}

fn assert_unknown(v: &dyn CatalogView) {
    let rel = RelRef {
        schema: Arc::from("public"),
        name: Arc::from("t"),
    };
    let nl = UnknownReason::NotLoaded;
    assert_eq!(v.search_path(), Lookup::Unknown(nl));
    assert_eq!(v.schemas(), Lookup::Unknown(nl));
    assert_eq!(v.relation(&key("public"), &key("t")), Lookup::Unknown(nl));
    assert_eq!(v.relations(&key("public")), Lookup::Unknown(nl));
    assert_eq!(v.columns(&rel), Lookup::Unknown(nl));
    assert_eq!(v.functions(&key("public"), &key("f")), Lookup::Unknown(nl));
    assert_eq!(v.functions_in(&key("public")), Lookup::Unknown(nl));
    assert_eq!(v.types(&key("public")), Lookup::Unknown(nl));
    assert_eq!(v.foreign_keys(&rel), Lookup::Unknown(nl));
    assert!(v.virtual_fks(&rel).is_empty());
    assert_eq!(v.databases(), Lookup::Unknown(nl));
    assert_eq!(v.settings(), Lookup::Unknown(nl));
    assert_eq!(v.row_estimate(&rel), None);
}

#[test]
fn search_path_defaults_to_unknown() {
    let empty = EmptyCatalog::new(ctx());
    assert_eq!(
        empty.search_path(),
        Lookup::Unknown(UnknownReason::NotLoaded)
    );
}

#[test]
fn stub_overlays_and_mem_catalog_answer_unknown() {
    let mem = MemCatalog::new(ctx());
    assert_unknown(&mem);
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::new(ctx()));
    let overlay = OverlayView::new(base, vec![Arc::new(DdlDelta::default())]);
    assert_unknown(&overlay);
    assert_eq!(overlay.ident_ctx(), &ctx());
    assert_eq!(overlay.deltas().len(), 1);
}

#[test]
fn stub_builtins_and_fixture_refuse() {
    // ## m5-t34: SQLite's curated rows are loaded now (`abs` is a fact); a dialect without
    // curated rows still knows nothing.
    let b = BuiltinLayer::for_dialect(DialectId::Sqlite);
    assert!(matches!(b.functions(&key("abs")), Lookup::Found(_)));
    let b = BuiltinLayer::for_dialect(DialectId::Generic);
    assert_eq!(
        b.functions(&key("abs")),
        Lookup::Unknown(UnknownReason::NotLoaded)
    );
    assert_eq!(b.all_functions(), Lookup::Unknown(UnknownReason::NotLoaded));
    assert!(matches!(
        MemCatalog::from_json("{}"),
        Err(FixtureError::Invalid(_))
    ));
}
