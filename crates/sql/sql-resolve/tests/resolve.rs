//! M5 Task 21: layered tri-state resolution (SQL-RES-03): the search order, quoting, unknown
//! effects, ambiguity, record functions and each resolution's source layer (alg/12 RES-03 test
//! cases).

mod support;

use std::sync::Arc;

use sql_catalog::delta::{CatOp, DdlDelta, ObjDef, ObjKind, ObjRef};
use sql_catalog::lookup::{Lookup, MissingReason};
use sql_catalog::types::{ColumnInfo, FnKind, FnSig, Name};
use sql_catalog::{BuiltinLayer, OverlayView};
use sql_dialect::DialectId;
use sql_ident::key::NameClass;
use sql_resolve::{PinnedSession, Resolved, SourceLayer, StmtContext};
use support::{Fx, arc, big, catalog, column, found, key, mysql, pg, rel, seed, target};

const USERS: &str = r#"{ "dialect": "postgres", "encoding": "UTF8",
    "search_path": ["app", "public"],
    "schemas": [
      { "name": "app", "relations": [ { "name": "users", "columns": [
          { "name": "id", "type": "int", "pk": true }, { "name": "login", "type": "text" } ] } ] },
      { "name": "public", "relations": [ { "name": "users", "columns": [
          { "name": "id", "type": "int", "pk": true }, { "name": "email", "type": "text" } ] } ] }
    ] }"#;

fn drop_table(schema: &str, name: &str) -> Arc<DdlDelta> {
    Arc::new(DdlDelta(vec![CatOp::Drop {
        obj: ObjRef {
            kind: ObjKind::Table,
            schema: Some(key(DialectId::Postgres, schema, NameClass::Schema)),
            name: key(DialectId::Postgres, name, NameClass::Table),
        },
        if_exists: false,
    }]))
}

#[test]
fn search_path_picks_app_users_then_public_after_drop() {
    big(|| {
        let base = arc(catalog(USERS));
        let text = "SELECT login, email FROM users";
        let fx = Fx::new(pg(), text, base.as_ref());
        let r = found(fx.rel("users", "users"));
        assert_eq!(r.target, Resolved::Relation(rel("app", "users")));
        assert_eq!(r.layer, SourceLayer::Snapshot);
        assert_eq!(
            target(fx.col("login", "login")),
            column("app", "users", "login")
        );
        assert_eq!(
            fx.col("email", "email"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // `DROP TABLE app.users;` earlier in the file: the search order reaches public.users.
        let view = OverlayView::new(base, vec![drop_table("app", "users")]);
        let fx = Fx::overlay(pg(), text, &view);
        assert_eq!(
            target(fx.rel("users", "users")),
            Resolved::Relation(rel("public", "users"))
        );
        assert_eq!(
            target(fx.col("email", "email")),
            column("public", "users", "email")
        );
        assert_eq!(
            fx.col("login", "login"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // An in-file `SET search_path = public` (the statement context's order) wins over the
        // view's.
        let base = arc(catalog(USERS));
        let path: Arc<[sql_catalog::SearchPathEntry]> =
            Arc::from(vec![sql_catalog::SearchPathEntry {
                schema: key(DialectId::Postgres, "public", NameClass::Schema),
                relations_only: false,
                must_exist: false,
            }]);
        let ctx = StmtContext::from_session(PinnedSession {
            search_path: Lookup::Found(path),
            database: None,
        });
        let fx = Fx::with_ctx(pg(), text, base.as_ref(), ctx);
        assert_eq!(
            target(fx.rel("users", "users")),
            Resolved::Relation(rel("public", "users"))
        );
    });
}

#[test]
fn quoted_users_is_missing_when_only_users_exists() {
    big(|| {
        let cat = catalog(
            r#"{ "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
                 "schemas": [ { "name": "public", "relations": [ { "name": "users", "columns": [
                   { "name": "id", "type": "int" } ] } ] } ] }"#,
        );
        let fx = Fx::new(pg(), "SELECT x FROM \"Users\"", &cat);
        assert_eq!(
            fx.rel("\"Users\"", "\"Users\""),
            Lookup::Missing(MissingReason::NotFound)
        );
        // Its columns are not known: no second diagnostic on `x`.
        assert!(matches!(fx.col("x", "x FROM"), Lookup::Unknown(_)));
        // Unquoted, the name folds to `users`.
        let fx = Fx::new(pg(), "SELECT id FROM Users", &cat);
        assert_eq!(
            target(fx.rel("Users", "Users")),
            Resolved::Relation(rel("public", "users"))
        );
        assert_eq!(target(fx.col("id", "id")), column("public", "users", "id"));
    });
}

#[test]
fn after_do_block_relations_are_unknown_not_missing() {
    big(|| {
        let text = "SELECT nope FROM customers, nowhere";
        // Before: certain.
        let fx = Fx::new(pg(), text, &seed());
        assert_eq!(
            fx.rel("nowhere", "nowhere"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // After `DO $$ … $$;` (an UnknownScope marker in the file's deltas): unknown names are
        // Unknown, known ones stay found.
        let view = OverlayView::new(
            arc(seed()),
            vec![Arc::new(DdlDelta(vec![CatOp::UnknownScope {
                schema: None,
            }]))],
        );
        let fx = Fx::overlay(pg(), text, &view);
        assert!(matches!(fx.rel("nowhere", "nowhere"), Lookup::Unknown(_)));
        assert_eq!(
            target(fx.rel("customers", "customers")),
            Resolved::Relation(rel("public", "customers"))
        );
        // The statement context's flag (Task 22) does the same, columns included.
        let mut ctx = support::plain_ctx();
        ctx.effects_unknown = true;
        let fx = Fx::with_ctx(pg(), "SELECT nope FROM customers, nowhere", &seed(), ctx);
        assert!(matches!(fx.rel("nowhere", "nowhere"), Lookup::Unknown(_)));
        let fx2 = Fx::new(pg(), "SELECT nope FROM customers", &seed());
        assert_eq!(
            fx2.col("nope", "nope"),
            Lookup::Missing(MissingReason::NotFound)
        );
        let mut ctx = support::plain_ctx();
        ctx.effects_unknown = true;
        let fx = Fx::with_ctx(pg(), "SELECT nope FROM customers", &seed(), ctx);
        assert!(matches!(fx.col("nope", "nope"), Lookup::Unknown(_)));
    });
}

#[test]
fn ambiguous_id_is_found_with_ambiguity() {
    big(|| {
        // INSP-02.
        let fx = Fx::new(pg(), "SELECT id FROM customers, orders", &seed());
        let r = found(fx.col("id", "id"));
        assert_eq!(r.target, column("public", "customers", "id"));
        assert_eq!(r.ambiguous, vec![column("public", "orders", "id")]);
        assert_eq!(r.layer, SourceLayer::Snapshot);
        // A name only one side has is not ambiguous.
        assert_eq!(
            target(fx.col("customer_id", "id FROM")),
            column("public", "orders", "customer_id")
        );
    });
}

#[test]
fn record_function_columns_are_unknown() {
    big(|| {
        let cat = catalog(
            r#"{ "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
                 "schemas": [ { "name": "public",
                   "relations": [ { "name": "customers", "columns": [
                     { "name": "id", "type": "int", "pk": true } ] } ],
                   "functions": [ { "name": "f", "kind": "function", "args": [],
                                    "returns": "record", "returns_set": true } ] } ] }"#,
        );
        let fx = Fx::new(pg(), "SELECT x FROM f()", &cat);
        assert!(matches!(fx.col("x", "x FROM"), Lookup::Unknown(_)));
        // The function itself resolves.
        let r = found(fx.func("f", "f()"));
        match r.target {
            Resolved::Function {
                schema,
                name,
                overloads,
            } => {
                assert_eq!((&*schema, &*name), ("public", "f"));
                assert_eq!(overloads.len(), 1);
                assert_eq!(overloads[0].returns.as_deref(), Some("record"));
            }
            other => panic!("{other:?}"),
        }
        // An item with unknown columns makes every unqualified miss at its level unknown.
        let fx = Fx::new(pg(), "SELECT nope FROM customers, f() AS g", &cat);
        assert!(matches!(fx.col("nope", "nope"), Lookup::Unknown(_)));
        // Beside a table with known columns only, a miss is certain (INSP-01).
        let fx = Fx::new(pg(), "SELECT nope FROM customers", &cat);
        assert_eq!(
            fx.col("nope", "nope"),
            Lookup::Missing(MissingReason::NotFound)
        );
    });
}

#[test]
fn resolution_records_its_source_layer() {
    big(|| {
        let base = arc(catalog(
            r#"{ "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
                 "schemas": [ { "name": "public", "relations": [
                   { "name": "customers", "columns": [ { "name": "id", "type": "int", "pk": true } ] },
                   { "name": "tmp", "temp": true, "columns": [ { "name": "v", "type": "int" } ] } ] } ] }"#,
        ));
        let fresh = CatOp::Create(ObjDef {
            obj: ObjRef {
                kind: ObjKind::Table,
                schema: Some(key(DialectId::Postgres, "public", NameClass::Schema)),
                name: key(DialectId::Postgres, "fresh", NameClass::Table),
            },
            spelling: Name::from("fresh"),
            columns: Some(vec![ColumnInfo::named("a", "int")]),
            temporary: false,
        });
        let view = OverlayView::new(base, vec![Arc::new(DdlDelta(vec![fresh]))]);
        let text = "WITH w AS (SELECT 1 AS k) SELECT w.k, c.id, f.a, t.v \
                    FROM w, customers c, fresh f, tmp t";
        let fx = Fx::overlay(pg(), text, &view);
        let layer = |path: &str| found(fx.col(path, path)).layer;
        assert_eq!(layer("w.k"), SourceLayer::Local);
        assert_eq!(layer("c.id"), SourceLayer::Snapshot);
        assert_eq!(layer("f.a"), SourceLayer::FileDdl);
        assert_eq!(layer("t.v"), SourceLayer::Session);
        assert_eq!(found(fx.rel("w", "w,")).layer, SourceLayer::Local);
        assert_eq!(found(fx.rel("fresh", "fresh")).layer, SourceLayer::FileDdl);
        // The statement context: `excluded` of an upsert.
        let fx = Fx::overlay(
            pg(),
            "INSERT INTO customers (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET id = excluded.id",
            &view,
        );
        let r = found(fx.col("excluded.id", "excluded.id"));
        assert_eq!(r.target, column("public", "customers", "id"));
        assert_eq!(r.layer, SourceLayer::Statement);
        // Built-ins: a MySQL built-in name wins over a stored function for an unqualified
        // call; a qualified call never reaches a built-in.
        let base = arc(catalog(
            r#"{ "dialect": "mysql", "search_path": ["shop"],
                 "schemas": [ { "name": "shop",
                   "relations": [ { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ],
                   "functions": [ { "name": "upper", "kind": "function", "args": [],
                                    "returns": "int" } ] } ] }"#,
        ));
        let builtins = BuiltinLayer::from_rows(
            DialectId::MySql,
            [FnSig::name_only(
                Name::from(""),
                Name::from("UPPER"),
                FnKind::Function,
            )],
        );
        let view = OverlayView::new(base, Vec::new()).with_builtins(builtins);
        let fx = Fx::overlay(mysql(), "SELECT upper(a), shop.upper() FROM t", &view);
        assert_eq!(
            found(fx.func("upper", "upper(a)")).layer,
            SourceLayer::Builtin
        );
        let r = found(fx.func("shop.upper", "shop.upper()"));
        assert_eq!(r.layer, SourceLayer::Snapshot);
        assert!(matches!(r.target, Resolved::Function { ref schema, .. } if &**schema == "shop"));
    });
}
