//! M5 Task 1a (R-M5-33): `CatalogView::search_path` for `SnapshotView`, from the search path the
//! view already holds. Any unknown entry makes the whole order unknown.

use std::sync::Arc;

use hacivat_meta::name::{DialectId, IdentCtx, Name};
use hacivat_meta::search_path::SearchPath;
use hacivat_meta::snapshot::{Catalog, CatalogSnapshot, ServerFacts};
use hacivat_meta::view::{Lookup, SnapshotView, UnknownReason};
use hacivat_proto::DbmsKind;
use sql_catalog::view::CatalogView;

fn name(s: &str) -> Name {
    Arc::from(s)
}

fn empty(dbms: DbmsKind, ctx: IdentCtx) -> Arc<CatalogSnapshot> {
    Catalog::new(Arc::new(ServerFacts::new(dbms, ctx))).current()
}

fn order(v: &SnapshotView) -> Lookup<Vec<String>> {
    CatalogView::search_path(v).map(|e| e.iter().map(|e| e.schema.as_str().to_owned()).collect())
}

/// `(schema, relations_only, must_exist)` per entry.
fn flags(v: &SnapshotView) -> Vec<(String, bool, bool)> {
    match CatalogView::search_path(v) {
        Lookup::Found(e) => e
            .iter()
            .map(|e| (e.schema.as_str().to_owned(), e.relations_only, e.must_exist))
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn pg_order_puts_pg_catalog_first_and_expands_user() {
    let ctx = IdentCtx {
        encoding: Some(Arc::from("UTF8")),
        ..IdentCtx::new(DialectId::Postgres)
    };
    let snap = empty(DbmsKind::Postgres, ctx);
    let v = SnapshotView::new(snap.clone()).with_search_path(SearchPath::for_pg(
        &name("app"),
        &[name("$user"), name("public")],
        Some(&name("app_owner")),
        Some(&name("pg_temp_3")),
    ));
    assert_eq!(
        order(&v),
        Lookup::Found(vec![
            "pg_temp_3".into(),
            "pg_catalog".into(),
            "app_owner".into(),
            "public".into()
        ])
    );
    // The temporary schema is for relations and types only; it and `pg_catalog` must exist.
    assert_eq!(
        flags(&v),
        [
            ("pg_temp_3".to_string(), true, true),
            ("pg_catalog".to_string(), false, true),
            ("app_owner".to_string(), false, false),
            ("public".to_string(), false, false),
        ]
    );
    // `$user` with no known user: the order is unknown, not a shorter list.
    let v = SnapshotView::new(snap.clone()).with_search_path(SearchPath::for_pg(
        &name("app"),
        &[name("$user"), name("public")],
        None,
        None,
    ));
    assert_eq!(order(&v), Lookup::Unknown(UnknownReason::NotLoaded));
    // No path at all.
    assert_eq!(
        order(&SnapshotView::new(snap)),
        Lookup::Unknown(UnknownReason::NotLoaded)
    );
}

#[test]
fn mysql_and_sqlite_orders() {
    let snap = empty(DbmsKind::MySql, IdentCtx::new(DialectId::MySql));
    let v = SnapshotView::new(snap.clone())
        .with_search_path(SearchPath::for_mysql(Some(&name("shop"))));
    assert_eq!(order(&v), Lookup::Found(vec!["shop".into()]));
    let none = SnapshotView::new(snap).with_search_path(SearchPath::for_mysql(None));
    assert_eq!(order(&none), Lookup::Unknown(UnknownReason::NotLoaded));

    let snap = empty(DbmsKind::Sqlite, IdentCtx::new(DialectId::Sqlite));
    let v = SnapshotView::new(snap).with_search_path(SearchPath::for_sqlite(&[name("aux")]));
    assert_eq!(
        order(&v),
        Lookup::Found(vec!["temp".into(), "main".into(), "aux".into()])
    );
}
