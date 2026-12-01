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
    // Fix round 1 (named change): orders keeps its key, now to the renamed table.
    let edges = fks(&v, "orders").found().unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].to, rel("public", "clients"));

    // Drop and recreate under the same name: another object, so the key is gone.
    let v = OverlayView::new(
        base.clone(),
        vec![Arc::new(DdlDelta(vec![
            drop_table(None, "customers"),
            create(None, "customers", &[("id", "bigint")]),
        ]))],
    );
    assert!(fks(&v, "orders").found().unwrap().is_empty());
    // An end the overlay cannot know makes the list unknown.
    let v = OverlayView::new(
        base.clone(),
        vec![Arc::new(DdlDelta(vec![CatOp::UnknownScope {
            schema: None,
        }]))],
    )
    .with_search_path(Lookup::Unknown(UnknownReason::NotLoaded))
    .apply(Arc::new(DdlDelta(vec![drop_table(None, "customers")])));
    assert!(matches!(fks(&v, "orders"), Lookup::Unknown(_)));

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

// ---------------------------------------------------------------------------------------------
// Fix round 1: every repro of the review is a wrong `Missing`/`Found` where the rule is `Unknown`.

#[test]
fn an_unplaced_op_makes_earlier_entries_unknown() {
    let unknown_path = Lookup::Unknown(UnknownReason::NotLoaded);
    // `DROP TABLE public.users;` then a `CREATE TABLE users …` nobody can place: the earlier
    // tombstone is no longer a fact.
    let v = view_with(vec![drop_table(Some("public"), "users")])
        .with_search_path(unknown_path.clone())
        .apply(Arc::new(DdlDelta(vec![create(
            None,
            "users",
            &[("a", "int")],
        )])));
    assert!(matches!(
        v.relation(&k("public"), &k("users")),
        Lookup::Unknown(_)
    ));
    // A later placed op is a fact again.
    let v = v.apply(Arc::new(DdlDelta(vec![drop_table(
        Some("public"),
        "users",
    )])));
    assert_eq!(
        v.relation(&k("public"), &k("users")),
        Lookup::Missing(MissingReason::NotFound)
    );

    // `CREATE TABLE public.t`, `DO …` in `app`, then an unqualified `DROP TABLE t`: `app` may
    // hold a `t` now, so which `t` went is not known; `public.t` is no longer `Found`.
    let v = view_with(vec![
        create(Some("public"), "t", &[("a", "int")]),
        CatOp::UnknownScope {
            schema: Some(k("app")),
        },
        drop_table(None, "t"),
    ]);
    assert!(matches!(
        v.relation(&k("public"), &k("t")),
        Lookup::Unknown(_)
    ));
    assert_eq!(
        unqualified(&v, "t"),
        Lookup::Unknown(UnknownReason::NotLoaded)
    );

    // A rename to a name the server's rule cannot key: the old name is not a fact either.
    let json = r#"{ "dialect": "postgres", "search_path": ["public"],
                    "schemas": [ { "name": "public", "relations": [
                        { "name": "users", "columns": [ { "name": "id", "type": "int" } ] } ] } ] }"#;
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let v = OverlayView::new(
        base,
        vec![Arc::new(DdlDelta(vec![CatOp::Rename {
            obj: table(None, "users"),
            new_name: Ident {
                text: Arc::from("Üyeler"),
                quoted: false,
            },
        }]))],
    );
    assert!(matches!(
        v.relation(&k("public"), &k("users")),
        Lookup::Unknown(_)
    ));
}

#[test]
fn routine_drops_count_overloads_only_when_certain() {
    let json = r#"{ "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
                    "schemas": [ { "name": "public" } ] }"#;
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let routine = |name: &str| ObjRef {
        kind: ObjKind::Function,
        schema: None,
        name: k(name),
    };
    let create_fn = |name: &str| {
        CatOp::Create(ObjDef {
            obj: routine(name),
            spelling: Arc::from(name),
            columns: None,
            temporary: false,
        })
    };
    let drop_fn = |name: &str| CatOp::Drop {
        obj: routine(name),
        if_exists: false,
    };
    let public = k("public");

    // Two `CREATE FUNCTION f(…)` are two overloads: dropping one leaves one.
    let v = OverlayView::new(
        base.clone(),
        vec![Arc::new(DdlDelta(vec![
            create_fn("f"),
            create_fn("f"),
            drop_fn("f"),
        ]))],
    );
    assert!(matches!(v.functions(&public, &k("f")), Lookup::Unknown(_)));
    // One create, one drop: gone.
    let v = OverlayView::new(
        base.clone(),
        vec![Arc::new(DdlDelta(vec![create_fn("g"), drop_fn("g")]))],
    );
    assert_eq!(
        v.functions(&public, &k("g")),
        Lookup::Missing(MissingReason::NotFound)
    );
    // After a marker the base side is not a fact (the unknown statement may have made
    // another overload): the drop leaves the name unknown.
    let v = OverlayView::new(
        base.clone(),
        vec![Arc::new(DdlDelta(vec![
            CatOp::UnknownScope {
                schema: Some(public.clone()),
            },
            create_fn("h"),
            drop_fn("h"),
        ]))],
    );
    assert!(matches!(v.functions(&public, &k("h")), Lookup::Unknown(_)));
    // `CREATE OR REPLACE` over a known overload may replace it: the count is not exact.
    let v = OverlayView::new(
        base,
        vec![Arc::new(DdlDelta(vec![
            create_fn("r"),
            CatOp::Replace(ObjDef {
                obj: routine("r"),
                spelling: Arc::from("r"),
                columns: None,
                temporary: false,
            }),
            drop_fn("r"),
        ]))],
    );
    assert!(matches!(v.functions(&public, &k("r")), Lookup::Unknown(_)));
}

#[test]
fn a_mysql_temporary_table_shadows_and_its_drop_restores() {
    let json = r#"{ "dialect": "mysql", "search_path": ["hv"],
                    "schemas": [ { "name": "hv", "relations": [
                        { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ] } ] }"#;
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).unwrap());
    let my = IdentCtx::new(DialectId::MySql);
    let key = |s: &str| match_key(DialectId::MySql, &my, s, false, NameClass::Table).unwrap();
    let t = || ObjRef {
        kind: ObjKind::Table,
        schema: None,
        name: key("t"),
    };
    let temp = CatOp::Create(ObjDef {
        obj: t(),
        spelling: Arc::from("t"),
        columns: Some(vec![ColumnInfo::named("b", "int")]),
        temporary: true,
    });
    let drop = CatOp::Drop {
        obj: t(),
        if_exists: false,
    };
    let hv_t = rel("hv", "t");
    let v = OverlayView::new(base.clone(), vec![Arc::new(DdlDelta(vec![temp.clone()]))]);
    assert_eq!(col_names(v.columns(&hv_t)), ["b"]);
    // `DROP TABLE t` drops the temporary table: the base's `t` is back.
    let v = v.apply(Arc::new(DdlDelta(vec![drop.clone()])));
    assert_eq!(col_names(v.columns(&hv_t)), ["a"]);
    // Shadowing a table the file created brings that one back.
    let v = OverlayView::new(
        base,
        vec![Arc::new(DdlDelta(vec![
            drop.clone(),
            CatOp::Create(ObjDef {
                obj: t(),
                spelling: Arc::from("t"),
                columns: Some(vec![ColumnInfo::named("x", "int")]),
                temporary: false,
            }),
            temp,
            drop.clone(),
        ]))],
    );
    assert_eq!(col_names(v.columns(&hv_t)), ["x"]);
    // And the second drop takes that one.
    let v = v.apply(Arc::new(DdlDelta(vec![drop])));
    assert_eq!(
        v.relation(&key("hv"), &key("t")),
        Lookup::Missing(MissingReason::NotFound)
    );
}

#[test]
fn pg_temp_is_one_namespace_and_honours_markers() {
    let temp_table = |schema: Option<&str>, name: &str, temporary: bool| {
        CatOp::Create(ObjDef {
            obj: table(schema, name),
            spelling: Arc::from(name),
            columns: Some(vec![ColumnInfo::named("a", "int")]),
            temporary,
        })
    };
    // A marker before the first temporary table: what the unknown statement did in the
    // temporary schema is not known either.
    let v = view_with(vec![
        CatOp::UnknownScope { schema: None },
        temp_table(None, "t1", true),
    ]);
    assert!(v.relation(&k("pg_temp"), &k("t1")).found().is_some());
    assert!(matches!(
        v.relation(&k("pg_temp"), &k("other")),
        Lookup::Unknown(_)
    ));
    // A qualified `pg_temp.x` makes the temporary schema too: it leads the path.
    let v = view_with(vec![temp_table(Some("pg_temp"), "x", false)]);
    assert_eq!(v.search_path().found().unwrap()[0].schema, k("pg_temp"));
    assert_eq!(unqualified(&v, "x"), Lookup::Found(rel("pg_temp", "x")));
    // And a later temporary table joins it instead of replacing it.
    let v = view_with(vec![
        temp_table(Some("pg_temp"), "x", false),
        temp_table(None, "y", true),
    ]);
    assert!(v.relation(&k("pg_temp"), &k("x")).found().is_some());
    assert!(v.relation(&k("pg_temp"), &k("y")).found().is_some());
    assert_eq!(
        v.relation(&k("pg_temp"), &k("z")),
        Lookup::Missing(MissingReason::NotFound)
    );
}
