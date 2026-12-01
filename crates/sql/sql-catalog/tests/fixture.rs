//! M5 Task 5: the seed fixture (`sql-testkit/corpus/catalog/seed.json`), the `datagrip/13`
//! §3.1.2 retail schema written by Hacivat from the corpus text, loaded as a `MemCatalog`.

use std::sync::Arc;

use sql_catalog::lookup::{Lookup, MissingReason, UnknownReason};
use sql_catalog::types::{FkEdge, GeneratedKind, IdentityKind, RelKind, RelRef, TypeKind};
use sql_catalog::{CatalogView, FixtureError, MemCatalog};
use sql_ident::key::{DialectId, IdentCtx, IdentKey, NameClass, match_key};

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");

/// A probe key on the seed's server (PostgreSQL, UTF-8: non-ASCII letters are never folded).
fn key(s: &str, quoted: bool) -> IdentKey {
    let ctx = IdentCtx {
        encoding: Some(Arc::from("UTF8")),
        ..IdentCtx::new(DialectId::Postgres)
    };
    match_key(DialectId::Postgres, &ctx, s, quoted, NameClass::Table).unwrap()
}

fn rel(name: &str) -> RelRef {
    RelRef {
        schema: Arc::from("public"),
        name: Arc::from(name),
    }
}

fn edge<'a>(edges: &'a [FkEdge], from: &str, to: &str) -> Option<&'a FkEdge> {
    edges
        .iter()
        .find(|e| *e.from.name == *from && *e.to.name == *to)
}

fn cols(e: &FkEdge) -> (Vec<&str>, Vec<&str>) {
    (
        e.from_cols.iter().map(|c| &**c).collect(),
        e.to_cols.iter().map(|c| &**c).collect(),
    )
}

#[test]
fn seed_fixture_has_the_corpus_objects() {
    let cat = MemCatalog::from_json(SEED).expect("the seed fixture loads");
    let view: &dyn CatalogView = &cat;
    assert_eq!(view.ident_ctx().dialect, DialectId::Postgres);
    assert_eq!(view.ident_ctx().encoding.as_deref(), Some("UTF8"));
    let public = key("public", false);

    // The seven tables of FX-SEED-PG, the bulk table, and JOIN-07's composite-FK table.
    for t in [
        "customers",
        "orders",
        "order_items",
        "products",
        "warehouses",
        "visits",
        "audit_log",
        "numbers",
        "shipments",
    ] {
        let Lookup::Found(info) = view.relation(&public, &key(t, false)) else {
            panic!("{t} is in the seed");
        };
        assert_eq!(info.kind, RelKind::Table);
        assert!(view.columns(&rel(t)).found().is_some_and(|c| !c.is_empty()));
    }
    // The Turkish and quoting cases: unquoted Turkish names, quoted mixed case, a reserved
    // word, a keyword-initial name and a name with a space.
    for (t, quoted) in [
        ("şehir", false),
        ("MixedCase", true),
        ("select", true),
        ("in_stock", false),
        ("Order Details", true),
        ("şube_kayıtları", false),
    ] {
        assert!(
            view.relation(&public, &key(t, quoted)).found().is_some(),
            "{t}"
        );
    }
    // `"MixedCase"` was created quoted: the unquoted `mixedcase` is another name.
    assert_eq!(
        view.relation(&public, &key("MixedCase", false)),
        Lookup::Missing(MissingReason::NotFound)
    );

    // Columns: identities, a generated column, primary keys in order.
    let customers = view.columns(&rel("customers")).found().unwrap();
    let names: Vec<&str> = customers.iter().map(|c| &*c.name).collect();
    assert_eq!(
        names,
        [
            "id",
            "email",
            "full_name",
            "city",
            "referred_by",
            "created_at",
            "is_active",
            "external_ref"
        ]
    );
    assert_eq!(customers[0].identity, Some(IdentityKind::ByDefault));
    assert!(customers[0].in_pk && !customers[0].nullable);
    assert!(customers[4].in_fk && customers[4].nullable);
    assert_eq!(customers[7].ordinal, 8);
    let orders = view.columns(&rel("orders")).found().unwrap();
    assert_eq!(orders[0].identity, Some(IdentityKind::Always));
    assert_eq!(&*orders[2].type_name, "order_status");
    let items = view.columns(&rel("order_items")).found().unwrap();
    let pk: Vec<&str> = items.iter().filter(|c| c.in_pk).map(|c| &*c.name).collect();
    assert_eq!(pk, ["order_id", "line_no"]);
    assert_eq!(items[5].generated, Some(GeneratedKind::Stored));

    // The enum.
    let types = view.types(&public).found().unwrap();
    let status = types.iter().find(|t| &*t.name == "order_status").unwrap();
    let TypeKind::Enum { labels } = &status.kind else {
        panic!("order_status is an enum");
    };
    let labels: Vec<&str> = labels.iter().map(|l| &**l).collect();
    assert_eq!(labels, ["new", "paid", "shipped", "cancelled"]);

    // Foreign keys, both directions: the self FK, the reverse edge, the composite.
    let fks = view.foreign_keys(&rel("customers")).found().unwrap();
    let selfish = edge(&fks, "customers", "customers").expect("the self FK");
    assert_eq!(cols(selfish), (vec!["referred_by"], vec!["id"]));
    let reverse =
        edge(&fks, "orders", "customers").expect("orders → customers, seen from customers");
    assert_eq!(cols(reverse), (vec!["customer_id"], vec!["id"]));
    let fks = view.foreign_keys(&rel("order_items")).found().unwrap();
    assert!(edge(&fks, "order_items", "orders").is_some());
    assert!(edge(&fks, "order_items", "products").is_some());
    let composite = edge(&fks, "shipments", "order_items").expect("the composite FK");
    assert_eq!(
        cols(composite),
        (vec!["order_id", "line_no"], vec!["order_id", "line_no"])
    );
    // `visits.customer_id` intentionally has none (JOIN-08/-09).
    let visits = view.foreign_keys(&rel("visits")).found().unwrap();
    assert!(visits.is_empty(), "{visits:?}");

    // The session: `pg_catalog` (not loaded here) then `public`.
    let path = view.search_path().found().unwrap();
    let order: Vec<&str> = path.iter().map(|e| e.schema.as_str()).collect();
    assert_eq!(order, ["pg_catalog", "public"]);
    assert!(path[0].must_exist);
    assert_eq!(
        view.relation(&key("pg_catalog", false), &key("pg_class", false)),
        Lookup::Unknown(UnknownReason::NotLoaded)
    );
    assert_eq!(view.row_estimate(&rel("numbers")), Some(1234));
    // A miss in the complete `public` is a fact.
    assert_eq!(
        view.relation(&public, &key("nope", false)),
        Lookup::Missing(MissingReason::NotFound)
    );
}

#[test]
fn malformed_fixtures_are_refused() {
    for bad in [
        "{",
        "{}",
        r#"{ "dialect": "postgres", "schemas": [], "surprise": 1 }"#,
        r#"{ "dialect": "nosuch", "schemas": [] }"#,
        // An FK to a relation the fixture does not have.
        r#"{ "dialect": "postgres", "schemas": [ { "name": "s", "relations": [
            { "name": "t", "columns": [ { "name": "a", "type": "int" } ],
              "foreign_keys": [ { "columns": ["a"], "references":
                  { "schema": "s", "table": "nope", "columns": ["id"] } } ] } ] } ] }"#,
        // The same relation twice.
        r#"{ "dialect": "postgres", "schemas": [ { "name": "s", "relations": [
            { "name": "t", "columns": [] }, { "name": "t", "columns": [] } ] } ] }"#,
        // The same column twice; a nullable primary-key column; the same type twice.
        r#"{ "dialect": "postgres", "schemas": [ { "name": "s", "relations": [
            { "name": "t", "columns": [ { "name": "a", "type": "int" },
                                        { "name": "a", "type": "text" } ] } ] } ] }"#,
        r#"{ "dialect": "postgres", "schemas": [ { "name": "s", "relations": [
            { "name": "t", "columns": [
                { "name": "a", "type": "int", "pk": true, "nullable": true } ] } ] } ] }"#,
        r#"{ "dialect": "postgres", "schemas": [ { "name": "s", "types": [
            { "name": "e", "kind": "base" }, { "name": "e", "kind": "composite" } ] } ] }"#,
    ] {
        assert!(
            matches!(MemCatalog::from_json(bad), Err(FixtureError::Invalid(_))),
            "{bad}"
        );
    }
}
