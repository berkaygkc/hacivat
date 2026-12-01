//! M5 Task 5: `DdlDelta`s applied by `OverlayView` (SQL-SEM-02 apply, alg/12 SQL-RES-03 layer 4):
//! creates are found, drops tombstone the snapshot's object, an `UnknownScope` marker turns a
//! miss into `Unknown`, and renames and column changes patch what later statements see.

use std::sync::Arc;

use sql_catalog::lookup::{Lookup, MissingReason, UnknownReason};
use sql_catalog::types::{ColumnInfo, RelKind, RelRef};
use sql_catalog::{CatOp, CatalogView, DdlDelta, MemCatalog, ObjDef, ObjKind, ObjRef, OverlayView};
use sql_ident::Ident;
use sql_ident::key::{DialectId, IdentCtx, IdentKey, NameClass, match_key};

fn ctx() -> IdentCtx {
    IdentCtx::new(DialectId::Postgres)
}

/// The key of an unquoted PostgreSQL name.
fn k(s: &str) -> IdentKey {
    match_key(DialectId::Postgres, &ctx(), s, false, NameClass::Table).unwrap()
}

fn rel(schema: &str, name: &str) -> RelRef {
    RelRef {
        schema: Arc::from(schema),
        name: Arc::from(name),
    }
}

/// alg/12 RES-03's catalog: `app.users` and `public.users`, `search_path = app, public`.
fn base() -> Arc<dyn CatalogView> {
    let json = r#"{
        "dialect": "postgres",
        "encoding": "UTF8",
        "search_path": ["app", "public"],
        "schemas": [
            { "name": "app", "relations": [
                { "name": "users", "columns": [ { "name": "id", "type": "integer", "pk": true },
                                                { "name": "app_only", "type": "text" } ] } ] },
            { "name": "public", "relations": [
                { "name": "users", "columns": [ { "name": "id", "type": "integer", "pk": true },
                                                { "name": "email", "type": "text" } ] } ] }
        ]
    }"#;
    Arc::new(MemCatalog::from_json(json).expect("the test catalog loads"))
}

fn table(schema: Option<&str>, name: &str) -> ObjRef {
    ObjRef {
        kind: ObjKind::Table,
        schema: schema.map(k),
        name: k(name),
    }
}

fn create(schema: Option<&str>, name: &str, cols: &[(&str, &str)]) -> CatOp {
    CatOp::Create(ObjDef {
        obj: table(schema, name),
        spelling: Arc::from(name),
        columns: Some(cols.iter().map(|(n, t)| ColumnInfo::named(n, t)).collect()),
        temporary: false,
    })
}

fn drop_table(schema: Option<&str>, name: &str) -> CatOp {
    CatOp::Drop {
        obj: table(schema, name),
        if_exists: false,
    }
}

fn view_with(ops: Vec<CatOp>) -> OverlayView {
    OverlayView::new(base(), vec![Arc::new(DdlDelta(ops))])
}

/// The first relation named `name` along the view's search path (what `sql-resolve` does for
/// an unqualified name, R-M5-33).
fn unqualified(v: &OverlayView, name: &str) -> Lookup<RelRef> {
    let Lookup::Found(path) = v.search_path() else {
        panic!("the test catalog has a search path");
    };
    let mut unknown = None;
    for e in path.iter() {
        match v.relation(&e.schema, &k(name)) {
            Lookup::Found(info) => return Lookup::Found(info.name),
            Lookup::Missing(_) => {}
            Lookup::Unknown(r) => unknown = unknown.or(Some(r)),
        }
    }
    match unknown {
        Some(r) => Lookup::Unknown(r),
        None => Lookup::Missing(MissingReason::NotFound),
    }
}

fn col_names(l: Lookup<Arc<[ColumnInfo]>>) -> Vec<String> {
    match l {
        Lookup::Found(cols) => cols.iter().map(|c| c.name.to_string()).collect(),
        other => panic!("columns not found: {other:?}"),
    }
}

#[test]
fn delta_create_then_lookup_is_found() {
    // COMPL-49: `CREATE TABLE tmp_x(a int); SELECT a FROM tmp_x;` in Script mode.
    let before = OverlayView::new(base(), Vec::new());
    assert_eq!(
        before.relation(&k("app"), &k("tmp_x")),
        Lookup::Missing(MissingReason::NotFound)
    );

    let v = view_with(vec![create(None, "tmp_x", &[("a", "integer")])]);
    // Unqualified: the first existing schema of the search path (`app`).
    let Lookup::Found(info) = v.relation(&k("app"), &k("tmp_x")) else {
        panic!("tmp_x is created in app");
    };
    assert_eq!(info.name, rel("app", "tmp_x"));
    assert_eq!(info.kind, RelKind::Table);
    assert!(!info.temp);
    assert_eq!(col_names(v.columns(&rel("app", "tmp_x"))), ["a"]);
    assert_eq!(unqualified(&v, "tmp_x"), Lookup::Found(rel("app", "tmp_x")));
    // Not in the next schema, and the snapshot's objects are still there.
    assert_eq!(
        v.relation(&k("public"), &k("tmp_x")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert!(v.relation(&k("app"), &k("users")).found().is_some());
    let Lookup::Found(list) = v.relations(&k("app")) else {
        panic!("app's list is complete");
    };
    let names: Vec<&str> = list.iter().map(|r| &*r.name.name).collect();
    assert_eq!(names, ["users", "tmp_x"]);

    // Qualified, into the other schema; `ALTER TABLE … ADD COLUMN` patches it.
    let v = view_with(vec![
        create(Some("public"), "t2", &[("a", "integer")]),
        CatOp::AlterAddColumn {
            rel: table(Some("public"), "t2"),
            col: ColumnInfo::named("b", "text"),
        },
    ]);
    let Lookup::Found(cols) = v.columns(&rel("public", "t2")) else {
        panic!("t2 has known columns");
    };
    assert_eq!(cols.len(), 2);
    assert_eq!((&*cols[1].name, cols[1].ordinal), ("b", 2));
}

#[test]
fn drop_tombstones_the_snapshot_object() {
    // alg/12 RES-03: `search_path = app, public`, tables `app.users` and `public.users`; the
    // file's `DROP TABLE app.users;` makes `users` resolve to `public.users`.
    let before = OverlayView::new(base(), Vec::new());
    assert_eq!(
        unqualified(&before, "users"),
        Lookup::Found(rel("app", "users"))
    );

    let v = view_with(vec![drop_table(Some("app"), "users")]);
    assert_eq!(
        v.relation(&k("app"), &k("users")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert_eq!(
        v.columns(&rel("app", "users")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert_eq!(
        unqualified(&v, "users"),
        Lookup::Found(rel("public", "users"))
    );
    assert_eq!(
        col_names(v.columns(&rel("public", "users"))),
        ["id", "email"]
    );
    let Lookup::Found(list) = v.relations(&k("app")) else {
        panic!("app's list is complete");
    };
    assert!(list.is_empty(), "{list:?}");

    // The unqualified drop takes the first schema that has it, as the server does.
    let v = view_with(vec![drop_table(None, "users")]);
    assert_eq!(
        unqualified(&v, "users"),
        Lookup::Found(rel("public", "users"))
    );
    let v = view_with(vec![drop_table(None, "users"), drop_table(None, "users")]);
    assert_eq!(
        unqualified(&v, "users"),
        Lookup::Missing(MissingReason::NotFound)
    );

    // Drop, then create again under the same name: the new definition, not the snapshot's.
    let v = view_with(vec![
        drop_table(Some("app"), "users"),
        create(Some("app"), "users", &[("x", "text")]),
    ]);
    assert_eq!(col_names(v.columns(&rel("app", "users"))), ["x"]);

    // A rename moves the definition: the old name is gone, the new one has its columns.
    let v = view_with(vec![CatOp::Rename {
        obj: table(Some("app"), "users"),
        new_name: Ident {
            text: Arc::from("People"),
            quoted: false,
        },
    }]);
    assert_eq!(
        unqualified(&v, "users"),
        Lookup::Found(rel("public", "users"))
    );
    assert_eq!(
        col_names(v.columns(&rel("app", "people"))),
        ["id", "app_only"]
    );
}

#[test]
fn unknown_namespace_turns_a_miss_into_unknown() {
    // `DO $$ … $$;` (SEM-02 `UnknownScope`) in `app`: a miss there is no longer a fact.
    let v = view_with(vec![CatOp::UnknownScope {
        schema: Some(k("app")),
    }]);
    assert_eq!(
        v.relation(&k("app"), &k("nope")),
        Lookup::Unknown(UnknownReason::NotLoaded)
    );
    assert!(matches!(v.relations(&k("app")), Lookup::Unknown(_)));
    // Hits stay hits; other schemas keep their facts.
    assert!(v.relation(&k("app"), &k("users")).found().is_some());
    assert_eq!(
        v.relation(&k("public"), &k("nope")),
        Lookup::Missing(MissingReason::NotFound)
    );

    // Every schema (`UnknownScope { schema: None }`).
    let v = view_with(vec![CatOp::UnknownScope { schema: None }]);
    assert_eq!(
        v.relation(&k("public"), &k("nope")),
        Lookup::Unknown(UnknownReason::NotLoaded)
    );
    assert_eq!(
        unqualified(&v, "nope"),
        Lookup::Unknown(UnknownReason::NotLoaded)
    );

    // A drop before the marker is no longer certain (the unknown statement may have created
    // it again); a drop after the marker is.
    let v = view_with(vec![
        drop_table(Some("app"), "users"),
        CatOp::UnknownScope { schema: None },
    ]);
    assert!(matches!(
        v.relation(&k("app"), &k("users")),
        Lookup::Unknown(_)
    ));
    let v = view_with(vec![
        CatOp::UnknownScope { schema: None },
        drop_table(Some("app"), "users"),
    ]);
    assert_eq!(
        v.relation(&k("app"), &k("users")),
        Lookup::Missing(MissingReason::NotFound)
    );
    // A create after the marker is found.
    let v = view_with(vec![
        CatOp::UnknownScope { schema: None },
        create(Some("app"), "fresh", &[("a", "integer")]),
    ]);
    assert!(v.relation(&k("app"), &k("fresh")).found().is_some());
}

#[test]
fn a_base_that_does_not_know_keeps_unknown_and_placement_fails_closed() {
    // No search path: an unqualified create cannot be placed, so the name is unknown
    // everywhere instead of missing (fail closed).
    let json = r#"{ "dialect": "postgres", "encoding": "UTF8",
                    "schemas": [ { "name": "public", "relations": [] } ] }"#;
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let v = OverlayView::new(
        base,
        vec![Arc::new(DdlDelta(vec![create(
            None,
            "t",
            &[("a", "integer")],
        )]))],
    );
    assert!(matches!(
        v.relation(&k("public"), &k("t")),
        Lookup::Unknown(_)
    ));
    assert_eq!(
        v.relation(&k("public"), &k("other")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert!(matches!(v.relations(&k("public")), Lookup::Unknown(_)));
}

#[test]
fn column_changes_patch_the_snapshot_relation() {
    let v = view_with(vec![
        CatOp::AlterDropColumn {
            rel: table(Some("public"), "users"),
            col: Ident {
                text: Arc::from("EMAIL"),
                quoted: false,
            },
        },
        CatOp::AlterColumnType {
            rel: table(Some("public"), "users"),
            col: Ident {
                text: Arc::from("id"),
                quoted: false,
            },
            type_text: Arc::from("bigint"),
        },
    ]);
    let Lookup::Found(cols) = v.columns(&rel("public", "users")) else {
        panic!("users keeps known columns");
    };
    assert_eq!(cols.len(), 1);
    assert_eq!((&*cols[0].name, &*cols[0].type_name), ("id", "bigint"));
    // The quoted `"EMAIL"` is another column in PostgreSQL: nothing is dropped.
    let v = view_with(vec![CatOp::AlterDropColumn {
        rel: table(Some("public"), "users"),
        col: Ident {
            text: Arc::from("EMAIL"),
            quoted: true,
        },
    }]);
    assert_eq!(
        col_names(v.columns(&rel("public", "users"))),
        ["id", "email"]
    );
}

#[test]
fn schema_ops_and_temporary_objects() {
    let schema = |name: &str| ObjRef {
        kind: ObjKind::Schema,
        schema: None,
        name: k(name),
    };
    // QUAL-01: `CREATE SCHEMA s2; CREATE TABLE s2.customers(id int);`.
    let v = view_with(vec![
        CatOp::Create(ObjDef {
            obj: schema("s2"),
            spelling: Arc::from("s2"),
            columns: None,
            temporary: false,
        }),
        create(Some("s2"), "customers", &[("id", "integer")]),
    ]);
    let names: Vec<String> = v
        .schemas()
        .found()
        .unwrap()
        .iter()
        .map(|s| s.name.to_string())
        .collect();
    assert_eq!(names, ["app", "public", "s2"]);
    assert!(v.relation(&k("s2"), &k("customers")).found().is_some());
    // A schema the file created holds only the file's objects.
    assert_eq!(
        v.relation(&k("s2"), &k("users")),
        Lookup::Missing(MissingReason::NotFound)
    );

    // `DROP SCHEMA app CASCADE`: everything in it is gone; it leaves the schema list.
    let v = view_with(vec![CatOp::Drop {
        obj: schema("app"),
        if_exists: false,
    }]);
    assert_eq!(
        v.relation(&k("app"), &k("users")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert_eq!(
        unqualified(&v, "users"),
        Lookup::Found(rel("public", "users"))
    );
    assert_eq!(v.schemas().found().unwrap().len(), 1);

    // PostgreSQL `CREATE TEMP TABLE` in a session without a temporary schema: `pg_temp`
    // leads the search path, so the temporary table shadows `app.users`.
    let v = view_with(vec![CatOp::Create(ObjDef {
        obj: table(None, "users"),
        spelling: Arc::from("users"),
        columns: Some(vec![ColumnInfo::named("t", "text")]),
        temporary: true,
    })]);
    let path = v.search_path().found().unwrap();
    assert_eq!(path[0].schema, k("pg_temp"));
    assert!(path[0].relations_only && path[0].must_exist);
    assert_eq!(
        unqualified(&v, "users"),
        Lookup::Found(rel("pg_temp", "users"))
    );
    assert!(v.relation(&k("pg_temp"), &k("users")).found().unwrap().temp);
}

#[test]
fn foreign_keys_follow_the_overlay() {
    let json = r#"{
        "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
        "schemas": [ { "name": "public", "relations": [
            { "name": "customers", "columns": [ { "name": "id", "type": "bigint", "pk": true } ] },
            { "name": "orders", "columns": [ { "name": "id", "type": "bigint", "pk": true },
                                             { "name": "customer_id", "type": "bigint" } ],
              "foreign_keys": [ { "columns": ["customer_id"], "references":
                  { "schema": "public", "table": "customers", "columns": ["id"] } } ] } ] } ]
    }"#;
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let fks = |v: &OverlayView, t: &str| v.foreign_keys(&rel("public", t));
    let v = OverlayView::new(base.clone(), Vec::new());
    assert_eq!(fks(&v, "customers").found().unwrap().len(), 1);

    // `DROP TABLE orders`: the edge is gone from customers' side too.
    let v = OverlayView::new(
        base.clone(),
        vec![Arc::new(DdlDelta(vec![drop_table(None, "orders")]))],
    );
    assert!(fks(&v, "customers").found().unwrap().is_empty());
    assert_eq!(fks(&v, "orders"), Lookup::Missing(MissingReason::NotFound));

    // A rename keeps the edges, at the new name.
    let v = OverlayView::new(
        base.clone(),
        vec![Arc::new(DdlDelta(vec![CatOp::Rename {
            obj: table(None, "customers"),
            new_name: Ident {
                text: Arc::from("clients"),
                quoted: false,
            },
        }]))],
    );
    let edges = fks(&v, "clients").found().unwrap();
    assert_eq!(&*edges[0].to.name, "clients");
    assert!(fks(&v, "orders").found().unwrap().is_empty());

    // A table the file created has no known keys (`ObjDef` carries no constraints).
    let v = OverlayView::new(
        base,
        vec![Arc::new(DdlDelta(vec![create(None, "t", &[("a", "int")])]))],
    );
    assert!(matches!(fks(&v, "t"), Lookup::Unknown(_)));
}

#[test]
fn a_routine_drop_is_a_fact_only_for_one_overload() {
    let json = r#"{
        "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
        "schemas": [ { "name": "public", "functions": [
            { "name": "one", "args": [ { "type": "int" } ], "returns": "int" },
            { "name": "two", "args": [ { "type": "int" } ], "returns": "int" },
            { "name": "two", "args": [ { "type": "text" } ], "returns": "int" } ] } ]
    }"#;
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let routine = |name: &str| ObjRef {
        kind: ObjKind::Function,
        schema: None,
        name: k(name),
    };
    let v = OverlayView::new(
        base,
        vec![Arc::new(DdlDelta(vec![
            CatOp::Drop {
                obj: routine("one"),
                if_exists: false,
            },
            CatOp::Drop {
                obj: routine("two"),
                if_exists: false,
            },
            CatOp::Create(ObjDef {
                obj: routine("three"),
                spelling: Arc::from("three"),
                columns: None,
                temporary: false,
            }),
        ]))],
    );
    let public = k("public");
    assert_eq!(
        v.functions(&public, &k("one")),
        Lookup::Missing(MissingReason::NotFound)
    );
    assert!(matches!(
        v.functions(&public, &k("two")),
        Lookup::Unknown(_)
    ));
    let three = v.functions(&public, &k("three")).found().unwrap();
    assert!(three[0].is_name_only());
    assert!(matches!(v.functions_in(&public), Lookup::Unknown(_)));
}
