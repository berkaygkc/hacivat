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

/// ## m5-t16b: `JSON_TABLE(…) AS jt` is a relation named by its alias whose columns are its
/// column list's names (nested ones too), each known by name only (a reference to one is
/// unknown, never a column of another relation; a name it does not have is missing); its
/// document sees the items to its left only, and its alias hides a relation of that name
/// further out.
#[test]
fn mysql_json_table_is_a_relation_named_by_its_alias() {
    big(|| {
        let cat = catalog(MYSQL);
        let fx = Fx::new(
            mysql(),
            "SELECT jt.v, jt.w, jt.q, z FROM c, JSON_TABLE(c.x, '$[*]' COLUMNS (v INT PATH '$', \
             NESTED PATH '$.n' COLUMNS (w INT PATH '$'))) AS jt",
            &cat,
        );
        assert_eq!(target(fx.col("c.x", "c.x, '$")), column("shop", "c", "x"));
        assert!(matches!(fx.col("jt.v", "jt.v"), Lookup::Unknown(_)));
        assert!(matches!(fx.col("jt.w", "jt.w"), Lookup::Unknown(_)));
        assert_eq!(
            fx.col("jt.q", "jt.q"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // `z` is `c`'s only: the JSON_TABLE's names are known, so no doubt.
        assert_eq!(target(fx.col("z", "z FROM")), column("shop", "c", "z"));
        // The document does not see an item to its right.
        let fx = Fx::new(
            mysql(),
            "SELECT 1 FROM JSON_TABLE(c.x, '$' COLUMNS (v INT PATH '$')) AS jt, c",
            &cat,
        );
        assert_eq!(
            fx.col("c.x", "c.x, '$"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // The inner `jt` is the JSON_TABLE, not the outer `c AS jt`.
        let fx = Fx::new(
            mysql(),
            "SELECT (SELECT jt.z FROM JSON_TABLE('[]', '$' COLUMNS (z INT PATH '$')) AS jt) \
             FROM c AS jt",
            &cat,
        );
        assert!(matches!(fx.col("jt.z", "jt.z"), Lookup::Unknown(_)));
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

// ## m5-t21-fr1: review fix round 1 (server facts verified by the reviewer).

const PG_LOADED: &str = r#"{ "dialect": "postgres", "encoding": "UTF8",
    "search_path": [ { "schema": "pg_catalog", "must_exist": true }, "public" ],
    "schemas": [
      { "name": "pg_catalog", "system": true, "relations": [],
        "functions": [ { "name": "upper", "kind": "function",
                         "args": [ { "type": "text" } ], "returns": "text" } ] },
      { "name": "public", "relations": [
          { "name": "customers", "columns": [ { "name": "id", "type": "int", "pk": true },
                                             { "name": "email", "type": "text" } ] } ],
        "functions": [ { "name": "full_label", "kind": "function",
                         "args": [ { "name": "c", "type": "customers" } ], "returns": "text" } ] }
    ] }"#;

/// C1: PostgreSQL reads `rel.name` with no column `name` as the call `name(rel)` (attribute
/// notation, computed fields): a qualified miss is certain only when the function is certainly
/// missing too.
#[test]
fn pg_attribute_notation_keeps_a_qualified_miss_unknown() {
    big(|| {
        // `pg_catalog` unloaded (the seed): the function lookup is not certain.
        let fx = Fx::new(pg(), "SELECT c.some_fn FROM customers c", &seed());
        assert!(matches!(
            fx.col("c.some_fn", "c.some_fn"),
            Lookup::Unknown(_)
        ));
        assert_eq!(
            target(fx.col("c.email", "c.some_fn")),
            column("public", "customers", "email")
        );
        // Every schema loaded and no such function: certain.
        let cat = catalog(PG_LOADED);
        let fx = Fx::new(
            pg(),
            "SELECT c.some_fn, c.full_label FROM customers c",
            &cat,
        );
        assert_eq!(
            fx.col("c.some_fn", "c.some_fn"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // A function of that name exists: the reference may be its call.
        assert!(matches!(
            fx.col("c.full_label", "c.full_label"),
            Lookup::Unknown(_)
        ));
        // Other dialects have no attribute notation.
        let fx = Fx::new(
            mysql(),
            "SELECT c.some_fn FROM customers c",
            &catalog(MYSQL),
        );
        assert_eq!(
            fx.col("c.some_fn", "c.some_fn"),
            Lookup::Missing(MissingReason::NotFound)
        );
    });
}

/// I1: SQLite makes every CTE of a WITH list visible in every body (forward references), as if
/// RECURSIVE were written.
#[test]
fn sqlite_ctes_see_every_sibling() {
    big(|| {
        let text = "WITH a AS (SELECT x FROM b), b AS (SELECT 1 AS x) SELECT * FROM a";
        let fx = Fx::new(sqlite(), text, &catalog(SQLITE));
        let b = fx.level_of("SELECT 1 AS x");
        assert_eq!(
            target(fx.rel("b", "b), b")),
            Resolved::Local {
                level: b,
                name: Name::from("b"),
            }
        );
        // PostgreSQL without RECURSIVE: a later CTE is no CTE here.
        let fx = Fx::new(pg(), text, &seed());
        assert_eq!(
            fx.rel("b", "b), b"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // With RECURSIVE a forward reference is not known.
        let fx = Fx::new(
            pg(),
            "WITH RECURSIVE a AS (SELECT x FROM b), b AS (SELECT 1 AS x) SELECT * FROM a",
            &seed(),
        );
        assert!(matches!(fx.rel("b", "b), b"), Lookup::Unknown(_)));
        // A SQLite self-reference without RECURSIVE reads the CTE itself.
        let fx = Fx::new(
            sqlite(),
            "WITH r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT n FROM r",
            &catalog(SQLITE),
        );
        let body = fx.level_of("SELECT 1 UNION ALL");
        assert_eq!(
            target(fx.rel("r", "r) SELECT")),
            Resolved::Local {
                level: body,
                name: Name::from("r"),
            }
        );
    });
}

/// I2 (a): ORDER BY prefers an output name only for a bare name; inside an expression the input
/// columns come first (SQLite, MySQL).
#[test]
fn order_by_expressions_prefer_input_columns() {
    big(|| {
        let fx = Fx::new(
            sqlite(),
            "SELECT email AS id FROM customers ORDER BY id, id + 0",
            &catalog(SQLITE),
        );
        let level = fx.level_of("SELECT email");
        assert_eq!(
            target(fx.col("id", "id, id")),
            Resolved::OutputColumn {
                level,
                column: Name::from("id"),
            }
        );
        assert_eq!(
            target(fx.col("id", "id + 0")),
            column("main", "customers", "id")
        );
        let fx = Fx::new(
            mysql(),
            "SELECT y AS x FROM b ORDER BY x, x + 0",
            &catalog(MYSQL),
        );
        let level = fx.level_of("SELECT y");
        assert_eq!(
            target(fx.col("x", "x, x")),
            Resolved::OutputColumn {
                level,
                column: Name::from("x"),
            }
        );
        assert_eq!(target(fx.col("x", "x + 0")), column("shop", "b", "x"));
    });
}

/// I2 (b): SQLite's output names are its explicit aliases only. ## m5-t37 (named exception,
/// C-R1): I2 (c) ("ORDER BY and GROUP BY never read an outer query") is SQLite 3.51's answer;
/// the bundled SQLite (3.54.1) reads the outer query there, as `docker_m5_conformance`'s
/// `sqlite_select_alias_visibility_matrix` shows, and a name neither level holds stays a miss.
#[test]
fn sqlite_order_and_group_by_read_aliases_and_outer_queries() {
    big(|| {
        let cat = catalog(SQLITE);
        let fx = Fx::new(
            sqlite(),
            "SELECT (SELECT c.email FROM orders o ORDER BY email) FROM customers c",
            &cat,
        );
        assert_eq!(
            target(fx.col("email", "email)")),
            column("main", "customers", "email")
        );
        let fx = Fx::new(
            sqlite(),
            "SELECT (SELECT count(*) FROM orders o GROUP BY email) FROM customers c",
            &cat,
        );
        assert_eq!(
            target(fx.col("email", "email)")),
            column("main", "customers", "email")
        );
        let fx = Fx::new(
            sqlite(),
            "SELECT (SELECT count(*) FROM orders o GROUP BY zzz) FROM customers c",
            &cat,
        );
        assert_eq!(
            fx.col("zzz", "zzz)"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // PostgreSQL reads the outer query there.
        let fx = Fx::new(
            pg(),
            "SELECT (SELECT count(*) FROM orders o GROUP BY email) FROM customers c",
            &seed(),
        );
        assert_eq!(
            target(fx.col("email", "email)")),
            column("public", "customers", "email")
        );
        // SQLite WHERE reads the outer query (correlation), and an alias of its own level.
        let fx = Fx::new(
            sqlite(),
            "SELECT (SELECT o.id AS k FROM orders o WHERE email = k) FROM customers c",
            &cat,
        );
        assert_eq!(
            target(fx.col("email", "email =")),
            column("main", "customers", "email")
        );
        let level = fx.level_of("SELECT o.id AS k");
        assert_eq!(
            target(fx.col("k", "k)")),
            Resolved::OutputColumn {
                level,
                column: Name::from("k"),
            }
        );
    });
}

/// ## m5-t37-fr1 (I1): a set operation's ORDER BY names its result columns only and never an
/// outer query: SQLite refuses `c.email` there ("1st ORDER BY term does not match any column
/// in the result set"), PostgreSQL too (0A000), so the outer `customers` is never found.
#[test]
fn set_operation_order_by_never_reads_an_outer_query() {
    big(|| {
        let text = "SELECT (SELECT o.id FROM orders o UNION SELECT 2 ORDER BY c.email) \
                    FROM customers c";
        let fx = Fx::new(sqlite(), text, &catalog(SQLITE));
        assert_eq!(
            fx.col("c.email", "c.email"),
            Lookup::Missing(MissingReason::NotFound)
        );
        let fx = Fx::new(pg(), text, &seed());
        assert!(matches!(fx.col("c.email", "c.email"), Lookup::Unknown(_)));
        let fx = Fx::new(mysql(), text, &catalog(MYSQL));
        assert!(matches!(fx.col("c.email", "c.email"), Lookup::Unknown(_)));
        // A plain SELECT's ORDER BY still reads the outer query (SQLite 3.54.1).
        let fx = Fx::new(
            sqlite(),
            "SELECT (SELECT o.id FROM orders o ORDER BY c.email) FROM customers c",
            &catalog(SQLITE),
        );
        assert_eq!(
            target(fx.col("c.email", "c.email")),
            column("main", "customers", "email")
        );
    });
}

/// I2 (d): MySQL's HAVING prefers an alias unless the name is in GROUP BY.
#[test]
fn mysql_having_prefers_the_alias_unless_grouped() {
    big(|| {
        let cat = catalog(MYSQL);
        let fx = Fx::new(
            mysql(),
            "SELECT count(*) AS x FROM b GROUP BY y HAVING x > 1",
            &cat,
        );
        let level = fx.level_of("SELECT count");
        assert_eq!(
            target(fx.col("x", "x > 1")),
            Resolved::OutputColumn {
                level,
                column: Name::from("x"),
            }
        );
        let fx = Fx::new(
            mysql(),
            "SELECT y AS x FROM b GROUP BY x HAVING x > 1",
            &cat,
        );
        assert_eq!(target(fx.col("x", "x > 1")), column("shop", "b", "x"));
    });
}

/// I2 (e): a MySQL select-list subquery may read an earlier alias of the outer select list; a
/// name that is both such an alias and an input column is not known.
#[test]
fn mysql_select_list_subqueries_read_earlier_aliases() {
    big(|| {
        let cat = catalog(MYSQL);
        let fx = Fx::new(mysql(), "SELECT y AS w, (SELECT w) FROM b", &cat);
        let level = fx.level_of("SELECT y");
        assert_eq!(
            target(fx.col("w", "w) FROM")),
            Resolved::OutputColumn {
                level,
                column: Name::from("w"),
            }
        );
        let fx = Fx::new(mysql(), "SELECT (SELECT w), y AS w FROM b", &cat);
        assert_eq!(fx.col("w", "w),"), Lookup::Missing(MissingReason::NotFound));
        let fx = Fx::new(mysql(), "SELECT y AS x, (SELECT x) FROM b", &cat);
        assert!(matches!(fx.col("x", "x) FROM"), Lookup::Unknown(_)));
        // The select list itself never sees its aliases.
        let fx = Fx::new(mysql(), "SELECT y AS w, w + 1 FROM b", &cat);
        assert_eq!(
            fx.col("w", "w + 1"),
            Lookup::Missing(MissingReason::NotFound)
        );
    });
}

/// I3: PostgreSQL 14's `JOIN … USING (…) AS j` names the merged columns `j.*`.
#[test]
fn pg_using_alias_names_the_merged_columns() {
    big(|| {
        let fx = Fx::new(
            pg(),
            "SELECT j.id, j.a FROM t1 JOIN t2 USING (id) AS j",
            &catalog(T123),
        );
        let level = fx.level_of("SELECT j.id");
        assert_eq!(
            target(fx.col("j.id", "j.id")),
            Resolved::MergedColumn {
                level,
                column: Name::from("id"),
            }
        );
        // `j` holds the merged columns only (and no function `a` exists: certain).
        assert_eq!(
            fx.col("j.a", "j.a"),
            Lookup::Missing(MissingReason::NotFound)
        );
        assert_eq!(target(fx.col("a", "a FROM")), column("public", "t1", "a"));
        // Only qualified: unqualified `id` is still the merged column itself.
        assert_eq!(
            target(fx.col("id", "id, j")),
            Resolved::MergedColumn {
                level,
                column: Name::from("id"),
            }
        );
    });
}

const T123: &str = r#"{ "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
    "schemas": [ { "name": "public", "relations": [
      { "name": "t1", "columns": [ { "name": "id", "type": "int" }, { "name": "a", "type": "int" } ] },
      { "name": "t2", "columns": [ { "name": "id", "type": "int" } ] },
      { "name": "t3", "columns": [ { "name": "id", "type": "int" } ] } ] } ] }"#;

/// Minor: a merged column is ambiguous with a third item holding the same name.
#[test]
fn merged_column_is_ambiguous_with_a_third_table() {
    big(|| {
        let fx = Fx::new(
            pg(),
            "SELECT id FROM t1 JOIN t2 USING (id), t3",
            &catalog(T123),
        );
        let level = fx.level_of("SELECT id");
        let r = found(fx.col("id", "id FROM"));
        assert_eq!(
            r.target,
            Resolved::MergedColumn {
                level,
                column: Name::from("id"),
            }
        );
        assert_eq!(r.ambiguous, vec![column("public", "t3", "id")]);
    });
}

/// Minor: a level whose text holds an error node answers misses with `Unknown`; ## m5-t14c:
/// PostgreSQL's `(a JOIN b) AS j` is read now, and its alias (not modelled) keeps the level's
/// misses `Unknown`.
#[test]
fn a_level_with_an_error_node_is_uncertain() {
    big(|| {
        let fx = Fx::new(
            pg(),
            "SELECT zz FROM (customers JOIN orders ON true) AS j",
            &seed(),
        );
        assert!(matches!(fx.col("zz", "zz"), Lookup::Unknown(_)));
    });
}

/// Minor: `RETURNING WITH (OLD AS o)` hides `old` (PostgreSQL 18); `new` stays.
#[test]
fn pg_returning_with_hides_the_renamed_row() {
    big(|| {
        let fx = Fx::new(
            pg_at(18),
            "UPDATE customers SET email = 'x' RETURNING WITH (OLD AS o) old.email, new.email",
            &seed(),
        );
        assert_eq!(
            fx.col("old.email", "old.email"),
            Lookup::Missing(MissingReason::NotFound)
        );
        assert_eq!(
            target(fx.col("new.email", "new.email")),
            column("public", "customers", "email")
        );
    });
}

/// Minor: MySQL's single-table DELETE beside a CTE of the target's name is not known.
#[test]
fn mysql_delete_target_named_like_a_cte_is_unknown() {
    big(|| {
        let fx = Fx::new(
            mysql(),
            "WITH customers AS (SELECT 1 AS x) DELETE FROM customers WHERE id = 1",
            &catalog(MYSQL),
        );
        assert!(matches!(
            fx.rel("customers", "customers WHERE"),
            Lookup::Unknown(_)
        ));
        assert!(matches!(fx.col("id", "id = 1"), Lookup::Unknown(_)));
    });
}

/// Minor: many USING joins resolve (merged membership is precomputed per scope).
#[test]
fn many_using_joins_resolve() {
    big(|| {
        let mut text = String::from("SELECT id FROM t1");
        for _ in 0..300 {
            text.push_str(" JOIN t2 USING (id)");
        }
        text.push_str(" WHERE ");
        text.push_str(&vec!["id = 1"; 300].join(" AND "));
        let fx = Fx::new(pg(), &text, &catalog(T123));
        let level = fx.level_of("SELECT id");
        assert_eq!(
            target(fx.col_nth("id", "id = 1", 299)),
            Resolved::MergedColumn {
                level,
                column: Name::from("id"),
            }
        );
    });
}

/// Minor: a CTE comparison the server's rule leaves open makes self-containment unknown.
#[test]
fn an_uncertain_cte_reference_is_not_self_contained() {
    big(|| {
        let cat = catalog(
            r#"{ "dialect": "mysql", "lower_case_table_names": 1, "search_path": ["shop"],
                 "schemas": [ { "name": "shop", "relations": [
                   { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ] } ] }"#,
        );
        let fx = Fx::new(
            mysql(),
            "WITH ş AS (SELECT 1 AS k) SELECT (SELECT 1 FROM Ş) FROM t",
            &cat,
        );
        let sub = fx.level_of("SELECT 1 FROM");
        assert_eq!(
            sql_resolve::is_self_contained(sub, &fx.scopes),
            sql_resolve::SelfContained::Unknown
        );
    });
}

// ## m5-t21-fr2: review fix round 2.

const SQLITE_BU: &str = r#"{ "dialect": "sqlite", "search_path": ["temp", "main"],
    "schemas": [ { "name": "main", "relations": [
          { "name": "b", "columns": [ { "name": "x", "type": "INTEGER" },
                                     { "name": "y", "type": "INTEGER" } ] },
          { "name": "u", "columns": [ { "name": "k", "type": "INTEGER" } ] } ] },
      { "name": "temp", "relations": [] } ] }"#;

/// N1: a subquery reads the outer level's aliases by the outer clause's rule (as an
/// expression): SQLite WHERE/HAVING/ORDER BY input columns first; MySQL HAVING/ORDER BY not
/// pinned (`Unknown` when both match).
#[test]
fn subqueries_read_outer_aliases_by_the_outer_clause() {
    big(|| {
        let cat = catalog(SQLITE_BU);
        let fx = Fx::new(
            sqlite(),
            "SELECT x AS q FROM b WHERE EXISTS (SELECT 1 FROM u WHERE k = q)",
            &cat,
        );
        let level = fx.level_of("SELECT x AS q");
        let q = Resolved::OutputColumn {
            level,
            column: Name::from("q"),
        };
        assert_eq!(target(fx.col("q", "q)")), q);
        let fx = Fx::new(
            sqlite(),
            "SELECT x AS q FROM b GROUP BY x HAVING (SELECT q) > 1",
            &cat,
        );
        assert_eq!(target(fx.col("q", "q)")), q);
        // SQLite: an input column of the outer level wins.
        let fx = Fx::new(
            sqlite(),
            "SELECT x AS y FROM b WHERE EXISTS (SELECT 1 FROM u WHERE k = y)",
            &cat,
        );
        assert_eq!(target(fx.col("y", "y)")), column("main", "b", "y"));

        let my = catalog(MYSQL);
        let fx = Fx::new(mysql(), "SELECT x AS q FROM b HAVING (SELECT q) > 1", &my);
        let level = fx.level_of("SELECT x AS q");
        let q = Resolved::OutputColumn {
            level,
            column: Name::from("q"),
        };
        assert_eq!(target(fx.col("q", "q)")), q);
        let fx = Fx::new(mysql(), "SELECT x AS q FROM b ORDER BY (SELECT q)", &my);
        assert_eq!(target(fx.col("q", "q)")), q);
        // Both an alias and an input column: the order is not pinned.
        let fx = Fx::new(mysql(), "SELECT x AS y FROM b ORDER BY (SELECT y)", &my);
        assert!(matches!(fx.col("y", "y)"), Lookup::Unknown(_)));
        // MySQL's WHERE never sees aliases, from a subquery either.
        let fx = Fx::new(
            mysql(),
            "SELECT x AS q FROM b WHERE EXISTS (SELECT 1 FROM c WHERE z = q)",
            &my,
        );
        assert_eq!(fx.col("q", "q)"), Lookup::Missing(MissingReason::NotFound));
    });
}

/// N2: MySQL matches GROUP BY columns by field name, qualified or not.
#[test]
fn mysql_having_reads_qualified_group_columns() {
    big(|| {
        let my = catalog(MYSQL);
        let fx = Fx::new(
            mysql(),
            "SELECT x AS y FROM b GROUP BY b.y HAVING y < 15",
            &my,
        );
        assert_eq!(target(fx.col("y", "y < 15")), column("shop", "b", "y"));
        // A grouping element that is no column name leaves the order open.
        let fx = Fx::new(
            mysql(),
            "SELECT x AS y FROM b GROUP BY x + 1 HAVING y < 15",
            &my,
        );
        assert!(matches!(fx.col("y", "y < 15"), Lookup::Unknown(_)));
    });
}

/// Minor: a trigger's NEW/OLD rows stay visible in SQLite's ORDER BY (## m5-t37: they are an
/// outer scope of the body, and SQLite's ORDER BY reads outer scopes).
#[test]
fn sqlite_order_by_in_a_trigger_body_sees_the_trigger_rows() {
    big(|| {
        let fx = Fx::new(
            sqlite(),
            "CREATE TRIGGER tr AFTER INSERT ON customers BEGIN \
             INSERT INTO orders (id) SELECT id FROM orders ORDER BY NEW.id; END",
            &catalog(SQLITE),
        );
        assert_eq!(
            target(fx.col("NEW.id", "NEW.id")),
            column("main", "customers", "id")
        );
    });
}
