//! M5 Task 21: the dialect matrix of SQL-RES-01/-03 (select-alias visibility per clause, MySQL's
//! comma join, upsert and RETURNING pseudo rows, multi-table DELETE targets, `DUAL`, system
//! columns, SQLite's search order, trigger rows, built-in precedence).

mod support;

use sql_catalog::lookup::{Lookup, MissingReason};
use sql_catalog::types::Name;
use sql_resolve::{Resolved, SourceLayer};
use support::{Fx, big, catalog, column, found, mysql, pg, pg_at, rel, seed, sqlite, target};

const SQLITE: &str = r#"{ "dialect": "sqlite", "search_path": ["temp", "main"],
    "schemas": [
      { "name": "main", "relations": [
          { "name": "customers", "columns": [ { "name": "id", "type": "INTEGER", "pk": true },
                                             { "name": "email", "type": "TEXT" } ] },
          { "name": "orders", "columns": [ { "name": "id", "type": "INTEGER", "pk": true },
                                          { "name": "customer_id", "type": "INTEGER" },
                                          { "name": "note", "type": "TEXT" } ] },
          { "name": "t", "columns": [ { "name": "main_col", "type": "INTEGER" } ] } ] },
      { "name": "temp", "relations": [
          { "name": "t", "temp": true, "columns": [ { "name": "temp_col", "type": "INTEGER" } ] } ] }
    ] }"#;

const MYSQL: &str = r#"{ "dialect": "mysql", "search_path": ["shop"],
    "schemas": [ { "name": "shop", "relations": [
      { "name": "a", "columns": [ { "name": "x", "type": "int" } ] },
      { "name": "b", "columns": [ { "name": "x", "type": "int" }, { "name": "y", "type": "int" } ] },
      { "name": "c", "columns": [ { "name": "x", "type": "int" }, { "name": "z", "type": "int" } ] },
      { "name": "customers", "columns": [ { "name": "id", "type": "int", "pk": true },
                                         { "name": "email", "type": "varchar(100)" } ] },
      { "name": "orders", "columns": [ { "name": "id", "type": "int", "pk": true },
                                      { "name": "customer_id", "type": "int" } ] } ] } ] }"#;

#[test]
fn select_alias_in_where_pg_error_sqlite_ok() {
    big(|| {
        let text = "SELECT email AS y FROM customers WHERE y IS NOT NULL ORDER BY y";
        // PostgreSQL: an output name is not visible in WHERE (the server's error).
        let fx = Fx::new(pg(), text, &seed());
        assert_eq!(
            fx.col("y", "y IS NOT NULL"),
            Lookup::Missing(MissingReason::NotFound)
        );
        let level = fx.level_of("SELECT email");
        let output = Resolved::OutputColumn {
            level,
            column: Name::from("y"),
        };
        // ORDER BY sees it, but only as a bare name.
        assert_eq!(target(fx.col_nth("y", "y", 2)), output);
        let fx = Fx::new(
            pg(),
            "SELECT email AS y FROM customers ORDER BY y || ''",
            &seed(),
        );
        assert_eq!(
            fx.col("y", "y || ''"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // SQLite: the alias is visible in WHERE.
        let fx = Fx::new(sqlite(), text, &catalog(SQLITE));
        let level = fx.level_of("SELECT email");
        assert_eq!(
            target(fx.col("y", "y IS NOT NULL")),
            Resolved::OutputColumn {
                level,
                column: Name::from("y"),
            }
        );
        // …after the input columns (an input column of the same name wins).
        let fx = Fx::new(
            sqlite(),
            "SELECT email AS id FROM customers WHERE id > 0",
            &catalog(SQLITE),
        );
        assert_eq!(
            target(fx.col("id", "id > 0")),
            column("main", "customers", "id")
        );
    });
}

#[test]
fn pg_group_by_prefers_the_input_column_and_order_by_the_output() {
    big(|| {
        let fx = Fx::new(
            pg(),
            "SELECT email AS id FROM customers GROUP BY id ORDER BY id",
            &seed(),
        );
        assert_eq!(
            target(fx.col("id", "id ORDER")),
            column("public", "customers", "id")
        );
        let level = fx.level_of("SELECT email");
        assert_eq!(
            target(fx.col_nth("id", "id", 2)),
            Resolved::OutputColumn {
                level,
                column: Name::from("id"),
            }
        );
        // HAVING never sees output names on PostgreSQL.
        let fx = Fx::new(
            pg(),
            "SELECT count(*) AS n FROM customers HAVING n > 1",
            &seed(),
        );
        assert_eq!(
            fx.col("n", "n > 1"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // MySQL's HAVING does.
        let fx = Fx::new(
            mysql(),
            "SELECT count(*) AS n FROM customers HAVING n > 1",
            &catalog(MYSQL),
        );
        let level = fx.level_of("SELECT count(*)");
        assert_eq!(
            target(fx.col("n", "n > 1")),
            Resolved::OutputColumn {
                level,
                column: Name::from("n"),
            }
        );
    });
}

#[test]
fn mysql_comma_binds_looser_than_join() {
    big(|| {
        let fx = Fx::new(
            mysql(),
            "SELECT 1 FROM a, b JOIN c ON a.x = c.x",
            &catalog(MYSQL),
        );
        // The ON belongs to `b JOIN c`: `a` is not in its scope.
        assert_eq!(
            fx.col("a.x", "a.x = c.x"),
            Lookup::Missing(MissingReason::NotFound)
        );
        assert_eq!(target(fx.col("c.x", "a.x = c.x")), column("shop", "c", "x"));
        assert_eq!(target(fx.col("y", "a.x = c.x")), column("shop", "b", "y"));
    });
}

#[test]
fn mysql_row_alias_and_values_function_read_the_inserted_row() {
    big(|| {
        let cat = catalog(MYSQL);
        let fx = Fx::new(
            mysql(),
            "INSERT INTO b (x) VALUES (1) AS new ON DUPLICATE KEY UPDATE y = new.x + VALUES(x)",
            &cat,
        );
        let r = found(fx.col("new.x", "new.x"));
        assert_eq!(r.target, column("shop", "b", "x"));
        assert_eq!(r.layer, SourceLayer::Statement);
        assert_eq!(target(fx.col("x", "x)")), column("shop", "b", "x"));
        assert_eq!(target(fx.col("y", "y =")), column("shop", "b", "y"));
        // The row alias is seen only qualified.
        assert_eq!(target(fx.col_nth("x", "x)", 1)), column("shop", "b", "x"));
        // `INSERT … SELECT … ON DUPLICATE KEY UPDATE` may read the query's columns: a miss is
        // not certain.
        let fx = Fx::new(
            mysql(),
            "INSERT INTO b (x) SELECT z FROM c ON DUPLICATE KEY UPDATE y = z",
            &cat,
        );
        assert!(matches!(fx.col_nth("z", "z", 1), Lookup::Unknown(_)));
    });
}

#[test]
fn excluded_is_only_in_the_conflict_update() {
    big(|| {
        let text = "INSERT INTO customers (id) VALUES (1) ON CONFLICT (id) \
                    DO UPDATE SET email = excluded.email RETURNING excluded.id";
        let fx = Fx::new(pg(), text, &seed());
        assert_eq!(
            target(fx.col("excluded.email", "excluded.email")),
            column("public", "customers", "email")
        );
        assert_eq!(
            fx.col("excluded.id", "excluded.id"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // Unqualified, `excluded` is not a column source.
        assert_eq!(
            target(fx.col("email", "excluded.email")),
            column("public", "customers", "email")
        );
        // SQLite's upsert has it too.
        let fx = Fx::new(sqlite(), text, &catalog(SQLITE));
        assert_eq!(
            target(fx.col("excluded.email", "excluded.email")),
            column("main", "customers", "email")
        );
    });
}

#[test]
fn pg_returning_old_and_new_follow_the_server_version() {
    big(|| {
        let text = "UPDATE customers SET email = 'x' RETURNING old.email, new.email";
        // 18: the old and new rows.
        let fx = Fx::new(pg_at(18), text, &seed());
        let r = found(fx.col("old.email", "old.email"));
        assert_eq!(r.target, column("public", "customers", "email"));
        assert_eq!(r.layer, SourceLayer::Statement);
        assert_eq!(
            target(fx.col("new.email", "new.email")),
            column("public", "customers", "email")
        );
        // 17: `old` is a relation reference, and there is none.
        let fx = Fx::new(pg_at(17), text, &seed());
        assert_eq!(
            fx.col("old.email", "old.email"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // An unknown version: not known.
        let d = sql_dialect::DialectCtx::new(sql_dialect::DialectId::Postgres, None);
        let fx = Fx::new(d, text, &seed());
        assert!(matches!(
            fx.col("old.email", "old.email"),
            Lookup::Unknown(_)
        ));
        // `RETURNING WITH (OLD AS o)` names the row `o`.
        let fx = Fx::new(
            pg_at(18),
            "UPDATE customers SET email = 'x' RETURNING WITH (OLD AS o) o.email",
            &seed(),
        );
        assert_eq!(
            target(fx.col("o.email", "o.email")),
            column("public", "customers", "email")
        );
    });
}

#[test]
fn mysql_delete_targets_resolve_through_aliases() {
    big(|| {
        let cat = catalog(MYSQL);
        let fx = Fx::new(
            mysql(),
            "DELETE x FROM customers AS x JOIN orders o ON x.id = o.customer_id",
            &cat,
        );
        assert_eq!(
            target(fx.rel("x", "x FROM")),
            Resolved::Relation(rel("shop", "customers"))
        );
        // The alias hides the table's name.
        let fx = Fx::new(
            mysql(),
            "DELETE customers FROM customers AS x JOIN orders o ON x.id = o.customer_id",
            &cat,
        );
        assert_eq!(
            fx.rel("customers", "customers FROM"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // `DELETE FROM t1 USING …`: the FROM names are targets among the USING references.
        let fx = Fx::new(
            mysql(),
            "DELETE FROM o USING customers AS c JOIN orders AS o ON c.id = o.customer_id",
            &cat,
        );
        assert_eq!(
            target(fx.rel("o", "o USING")),
            Resolved::Relation(rel("shop", "orders"))
        );
    });
}

#[test]
fn dual_names_no_relation() {
    big(|| {
        let fx = Fx::new(mysql(), "SELECT x FROM DUAL", &catalog(MYSQL));
        assert_eq!(fx.col("x", "x"), Lookup::Missing(MissingReason::NotFound));
        // DUAL is never looked up as a relation.
        assert!(matches!(fx.rel("DUAL", "DUAL"), Lookup::Unknown(_)));
    });
}

#[test]
fn system_columns_are_never_missing() {
    big(|| {
        let fx = Fx::new(
            sqlite(),
            "SELECT rowid, _ROWID_ FROM customers",
            &catalog(SQLITE),
        );
        assert!(matches!(fx.col("rowid", "rowid"), Lookup::Unknown(_)));
        assert!(matches!(fx.col("_ROWID_", "_ROWID_"), Lookup::Unknown(_)));
        let fx = Fx::new(pg(), "SELECT c.ctid, xmin FROM customers c", &seed());
        assert!(matches!(fx.col("c.ctid", "c.ctid"), Lookup::Unknown(_)));
        assert!(matches!(fx.col("xmin", "xmin"), Lookup::Unknown(_)));
    });
}

#[test]
fn sqlite_searches_temp_before_main() {
    big(|| {
        let fx = Fx::new(sqlite(), "SELECT temp_col FROM t", &catalog(SQLITE));
        let r = found(fx.rel("t", "t"));
        assert_eq!(r.target, Resolved::Relation(rel("temp", "t")));
        assert_eq!(r.layer, SourceLayer::Session);
        assert_eq!(
            target(fx.col("temp_col", "temp_col")),
            column("temp", "t", "temp_col")
        );
        let fx = Fx::new(sqlite(), "SELECT main_col FROM main.t", &catalog(SQLITE));
        assert_eq!(
            target(fx.col("main_col", "main_col")),
            column("main", "t", "main_col")
        );
    });
}

#[test]
fn trigger_rows_follow_the_events() {
    big(|| {
        let cat = catalog(SQLITE);
        let text = "CREATE TRIGGER tr AFTER UPDATE ON customers BEGIN \
                    UPDATE orders SET note = NEW.email WHERE customer_id = OLD.id; END";
        let fx = Fx::new(sqlite(), text, &cat);
        let r = found(fx.col("NEW.email", "NEW.email"));
        assert_eq!(r.target, column("main", "customers", "email"));
        assert_eq!(r.layer, SourceLayer::Statement);
        assert_eq!(
            target(fx.col("OLD.id", "OLD.id")),
            column("main", "customers", "id")
        );
        assert_eq!(
            target(fx.col("customer_id", "customer_id")),
            column("main", "orders", "customer_id")
        );
        // An INSERT trigger has no OLD row; the table itself is not in scope.
        let text = "CREATE TRIGGER tr AFTER INSERT ON customers BEGIN \
                    UPDATE orders SET note = NEW.email WHERE customer_id = OLD.id \
                    OR customers.id = 0; END";
        let fx = Fx::new(sqlite(), text, &cat);
        assert_eq!(
            fx.col("OLD.id", "OLD.id"),
            Lookup::Missing(MissingReason::NotFound)
        );
        assert_eq!(
            fx.col("customers.id", "customers.id"),
            Lookup::Missing(MissingReason::NotFound)
        );
    });
}
