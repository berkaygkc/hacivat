//! M5 Task 21: the scope builder (SQL-RES-01): merged columns, LATERAL, recursive CTEs, DML and
//! MERGE views, correlation, join-local ON scopes and self-containment (alg/12 RES-01 test
//! cases), over the Task 5 seed catalog.

mod support;

use sql_catalog::lookup::{Lookup, MissingReason};
use sql_catalog::types::Name;
use sql_resolve::{Resolved, SelfContained, is_self_contained};
use support::{Fx, big, catalog, column, found, pg, pg_at, seed, target};

#[test]
fn using_column_is_merged() {
    big(|| {
        let cat = seed();
        let text = "SELECT c.email FROM customers c JOIN orders o USING (id) WHERE id = 1";
        let fx = Fx::new(pg(), text, &cat);
        let level = fx.level_of("SELECT c.email");
        assert_eq!(
            target(fx.col("id", "id = 1")),
            Resolved::MergedColumn {
                level,
                column: Name::from("id"),
            }
        );
        // The sides stay reachable qualified.
        assert_eq!(
            target(fx.col("c.id", "id = 1")),
            column("public", "customers", "id")
        );
        assert_eq!(
            target(fx.col("o.id", "id = 1")),
            column("public", "orders", "id")
        );
        // Without USING the same name is ambiguous: the merge is what made it one column.
        let fx = Fx::new(
            pg(),
            "SELECT c.email FROM customers c JOIN orders o ON true WHERE id = 1",
            &cat,
        );
        let r = found(fx.col("id", "id = 1"));
        assert_eq!(r.target, column("public", "customers", "id"));
        assert_eq!(r.ambiguous, vec![column("public", "orders", "id")]);
    });
}

#[test]
fn lateral_sees_left_items_only() {
    big(|| {
        let cat = seed();
        let fx = Fx::new(
            pg(),
            "SELECT * FROM customers c, LATERAL (SELECT c.id) s",
            &cat,
        );
        assert_eq!(
            target(fx.col("c.id", "c.id)")),
            column("public", "customers", "id")
        );
        // Without LATERAL the derived table cannot see `c` (certain: MissingFromEntry).
        let fx = Fx::new(pg(), "SELECT * FROM customers c, (SELECT c.id) s", &cat);
        assert_eq!(
            fx.col("c.id", "c.id)"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // LATERAL sees only the items to its left.
        let fx = Fx::new(
            pg(),
            "SELECT * FROM customers c, LATERAL (SELECT o.id) s, orders o",
            &cat,
        );
        assert_eq!(
            fx.col("o.id", "o.id)"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // A table function sees the items to its left (PostgreSQL's implicit LATERAL).
        let fx = Fx::new(
            pg(),
            "SELECT * FROM customers c, generate_series(1, c.id) g",
            &cat,
        );
        assert_eq!(
            target(fx.col("c.id", "c.id)")),
            column("public", "customers", "id")
        );
    });
}

#[test]
fn recursive_cte_resolves() {
    big(|| {
        let cat = seed();
        let text = "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 5) \
                    SELECT n FROM r";
        let fx = Fx::new(pg(), text, &cat);
        let body = fx.level_of("SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 5");
        let n = Resolved::LocalColumn {
            level: body,
            column: Name::from("n"),
        };
        assert_eq!(target(fx.col("n", "SELECT n FROM r")), n);
        // The recursive term reads the CTE itself.
        assert_eq!(target(fx.col("n", "n + 1")), n);
        assert_eq!(target(fx.col("r.n", "n < 5")), n);
        assert_eq!(
            target(fx.rel("r", "FROM r WHERE")),
            Resolved::Local {
                level: body,
                name: Name::from("r"),
            }
        );
        // Without RECURSIVE the body's `r` is a catalog name, and the seed has none.
        let text = "WITH r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT n FROM r";
        let fx = Fx::new(pg(), text, &cat);
        assert_eq!(
            fx.rel("r", "FROM r)"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // Its columns are not known (no relation): never Missing.
        assert!(matches!(fx.col("n", "n + 1"), Lookup::Unknown(_)));
        let body = fx.level_of("SELECT 1 UNION ALL");
        assert_eq!(
            target(fx.col("n", "SELECT n FROM r")),
            Resolved::LocalColumn {
                level: body,
                column: Name::from("n"),
            }
        );
    });
}

#[test]
fn merge_not_matched_hides_the_target() {
    big(|| {
        let cat = seed();
        let text = "MERGE INTO customers c USING orders o ON c.id = o.customer_id \
                    WHEN MATCHED THEN UPDATE SET email = o.note \
                    WHEN NOT MATCHED THEN INSERT (id, email) VALUES (o.customer_id, c.email) \
                    WHEN NOT MATCHED BY SOURCE AND o.status IS NULL THEN DELETE";
        let fx = Fx::new(pg_at(17), text, &cat);
        // NOT MATCHED [BY TARGET]: the source only.
        assert_eq!(
            fx.col("c.email", "c.email)"),
            Lookup::Missing(MissingReason::NotFound)
        );
        assert_eq!(
            target(fx.col("o.customer_id", "o.customer_id, c.email")),
            column("public", "orders", "customer_id")
        );
        // MATCHED: both.
        assert_eq!(
            target(fx.col("o.note", "o.note")),
            column("public", "orders", "note")
        );
        assert_eq!(
            target(fx.col("c.id", "o.note")),
            column("public", "customers", "id")
        );
        // NOT MATCHED BY SOURCE: the target only.
        assert_eq!(
            fx.col("o.status", "o.status"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // SET and INSERT column names are the target's.
        assert_eq!(
            target(fx.col("email", "email = o.note")),
            column("public", "customers", "email")
        );
        assert_eq!(
            target(fx.col("email", "email) VALUES")),
            column("public", "customers", "email")
        );
    });
}

#[test]
fn insert_select_cannot_see_the_target() {
    big(|| {
        let cat = seed();
        let fx = Fx::new(
            pg(),
            "INSERT INTO customers (email) SELECT customers.email FROM orders",
            &cat,
        );
        assert_eq!(
            fx.col("customers.email", "customers.email FROM"),
            Lookup::Missing(MissingReason::NotFound)
        );
        let fx = Fx::new(
            pg(),
            "INSERT INTO customers (email) SELECT o.note FROM orders o WHERE o.id = customers.id",
            &cat,
        );
        assert_eq!(
            target(fx.col("o.note", "o.note")),
            column("public", "orders", "note")
        );
        assert_eq!(
            fx.col("customers.id", "customers.id"),
            Lookup::Missing(MissingReason::NotFound)
        );
        // The column list names the target's columns.
        assert_eq!(
            target(fx.col("email", "email)")),
            column("public", "customers", "email")
        );
        // VALUES cannot see the target either.
        let fx = Fx::new(
            pg(),
            "INSERT INTO customers (id) VALUES (customers.id)",
            &cat,
        );
        assert_eq!(
            fx.col("customers.id", "customers.id)"),
            Lookup::Missing(MissingReason::NotFound)
        );
    });
}

#[test]
fn update_from_resolves() {
    big(|| {
        let cat = seed();
        let text = "UPDATE customers SET email = o.note FROM orders o \
                    WHERE customers.id = o.customer_id RETURNING o.status, city";
        let fx = Fx::new(pg(), text, &cat);
        assert_eq!(
            target(fx.col("o.note", "o.note")),
            column("public", "orders", "note")
        );
        assert_eq!(
            target(fx.col("customers.id", "customers.id")),
            column("public", "customers", "id")
        );
        assert_eq!(
            target(fx.col("email", "email = o.note")),
            column("public", "customers", "email")
        );
        assert_eq!(
            target(fx.col("o.status", "o.status")),
            column("public", "orders", "status")
        );
        assert_eq!(
            target(fx.col("city", "city")),
            column("public", "customers", "city")
        );
        // A SET target is the target table's column, never a FROM item's.
        let fx = Fx::new(pg(), "UPDATE customers SET note = 1 FROM orders o", &cat);
        assert_eq!(
            fx.col("note", "note = 1"),
            Lookup::Missing(MissingReason::NotFound)
        );
    });
}

#[test]
fn correlated_reference_resolves_outward() {
    big(|| {
        let cat = seed();
        let text = "SELECT (SELECT o.note FROM orders o WHERE o.customer_id = c.id AND id > 0 \
                    AND full_name IS NOT NULL) FROM customers c";
        let fx = Fx::new(pg(), text, &cat);
        assert_eq!(
            target(fx.col("c.id", "c.id")),
            column("public", "customers", "id")
        );
        // The inner level wins for a name both have.
        assert_eq!(
            target(fx.col("id", "id > 0")),
            column("public", "orders", "id")
        );
        // A name only the outer level has resolves outward.
        assert_eq!(
            target(fx.col("full_name", "full_name IS")),
            column("public", "customers", "full_name")
        );
    });
}

#[test]
fn first_on_sees_only_its_join_subtree() {
    big(|| {
        let cat = catalog(
            r#"{ "dialect": "postgres", "encoding": "UTF8", "search_path": ["public"],
                 "schemas": [ { "name": "public", "relations": [
                   { "name": "x", "columns": [ { "name": "x1", "type": "int" },
                                               { "name": "x2", "type": "int" } ] },
                   { "name": "y", "columns": [ { "name": "y1", "type": "int" },
                                               { "name": "y2", "type": "int" } ] } ] } ] }"#,
        );
        // The DBeaver case: the first ON sees x and y only, never `xx`.
        let text = "select * from (x left join y on (x1 = y1)) left join x xx(xx1, xx2) \
                    on (xx.xx1 = x2 or xx.x1 = 0)";
        let fx = Fx::new(pg(), text, &cat);
        assert_eq!(
            fx.col("xx.xx1", "x1 = y1"),
            Lookup::Missing(MissingReason::NotFound)
        );
        assert_eq!(target(fx.col("x1", "x1 = y1")), column("public", "x", "x1"));
        assert_eq!(target(fx.col("y2", "x1 = y1")), column("public", "y", "y2"));
        // The second ON sees all three; the alias list renames x's columns for `xx`.
        assert_eq!(
            target(fx.col("xx.xx1", "xx.xx1 = x2")),
            column("public", "x", "x1")
        );
        assert_eq!(
            fx.col("xx.x1", "xx.xx1 = x2"),
            Lookup::Missing(MissingReason::NotFound)
        );
        assert_eq!(
            target(fx.col("x2", "xx.xx1 = x2")),
            column("public", "x", "x2")
        );
    });
}

#[test]
fn self_contained_matches_fx_caret_01() {
    big(|| {
        let cat = seed();
        let fx_text = sql_testkit::split::fixture("FX-CARET-01");
        let start = fx_text.find("WITH").expect("the statement");
        let end = fx_text.find(';').expect("its end");
        let fx = Fx::new(pg(), &fx_text[start..end], &cat);
        // The innermost subquery reads `c.id` (outer) and the CTE `recent`.
        let innermost = fx.level_of("SELECT id FROM recent r WHERE r.customer_id = c.id");
        assert_eq!(
            is_self_contained(innermost, &fx.scopes),
            SelfContained::Correlated
        );
        // So does the subquery around it.
        let middle = fx.level_of("SELECT count(*) FROM order_items oi");
        assert_eq!(
            is_self_contained(middle, &fx.scopes),
            SelfContained::Correlated
        );
        // The CTE body runs on its own.
        let body = fx.level_of("SELECT id, customer_id FROM orders");
        assert_eq!(is_self_contained(body, &fx.scopes), SelfContained::Yes);
        // The whole statement too.
        let whole = fx.level_of("WITH recent AS");
        assert_eq!(is_self_contained(whole, &fx.scopes), SelfContained::Yes);
        // A subquery that reads a CTE of its statement, but nothing outer, needs the CTE.
        let fx = Fx::new(
            pg(),
            "WITH recent AS (SELECT id FROM orders) \
             SELECT (SELECT count(*) FROM recent) FROM customers",
            &cat,
        );
        let sub = fx.level_of("SELECT count(*) FROM recent");
        assert_eq!(is_self_contained(sub, &fx.scopes), SelfContained::NeedsCte);
        // Without a catalog an unqualified name might be outer: not known.
        let empty = sql_catalog::MemCatalog::new(sql_ident::key::IdentCtx::new(
            sql_dialect::DialectId::Postgres,
        ));
        let fx = Fx::new(
            pg(),
            "SELECT (SELECT note FROM orders o) FROM customers c",
            &empty,
        );
        let sub = fx.level_of("SELECT note FROM orders o");
        assert_eq!(is_self_contained(sub, &fx.scopes), SelfContained::Unknown);
        // A qualified outer reference is certain even without a catalog.
        let fx = Fx::new(
            pg(),
            "SELECT (SELECT o.note FROM orders o WHERE o.id = c.id) FROM customers c",
            &empty,
        );
        let sub = fx.level_of("SELECT o.note FROM orders o");
        assert_eq!(
            is_self_contained(sub, &fx.scopes),
            SelfContained::Correlated
        );
    });
}

/// Every statement of the parser's goldens and probes (PostgreSQL, MySQL/MariaDB, SQLite):
/// scopes build, every column, relation and function name resolves, every level answers
/// self-containment and the shape is read, without a panic; with no catalog nothing resolves to
/// a catalog object.
#[test]
fn every_parser_golden_and_probe_builds_and_resolves() {
    use sql_catalog::CatalogView;
    use sql_dialect::{DialectCtx, DialectId, ServerVersion};
    use sql_resolve::{LevelId, NameKind, NoCatalog, RelationLookup, query_shape, resolve_name};
    use sql_syntax::ast::{self, AstNode};
    use sql_syntax::{SyntaxKind, SyntaxNodePtr};

    big(|| {
        let golden =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-parser/tests/golden");
        let mut cases: Vec<(DialectCtx, String)> = Vec::new();
        for (dir, id) in [
            ("pg", DialectId::Postgres),
            ("mysql", DialectId::MySql),
            ("sqlite", DialectId::Sqlite),
        ] {
            let mut stack = vec![golden.join(dir)];
            while let Some(p) = stack.pop() {
                for e in std::fs::read_dir(&p).expect("a golden directory") {
                    let path = e.expect("an entry").path();
                    if path.is_dir() {
                        stack.push(path);
                        continue;
                    }
                    let text = std::fs::read_to_string(&path).expect("a golden");
                    if path.file_name().is_some_and(|n| n == "probes.txt") {
                        for line in text.lines().filter(|l| !l.starts_with('#')) {
                            if let Some((_, stmt)) = line.rsplit_once('\t') {
                                cases.push((DialectCtx::new(id, None), stmt.replace("\\n", "\n")));
                            }
                        }
                        continue;
                    }
                    let Some((head, _)) = text.split_once("\n----\n") else {
                        continue;
                    };
                    let mut d = DialectCtx::new(id, None);
                    let mut sql = Vec::new();
                    for l in head.lines() {
                        if let Some(v) = l.strip_prefix("-- dialect: ") {
                            if v.trim() == "mariadb" {
                                d.id = DialectId::MariaDb;
                            }
                        } else if let Some(v) = l.strip_prefix("-- version: ") {
                            let n: Vec<u16> =
                                v.trim().split('.').filter_map(|x| x.parse().ok()).collect();
                            d.version = Some(ServerVersion::new(
                                n.first().copied().unwrap_or(0),
                                n.get(1).copied().unwrap_or(0),
                                n.get(2).copied().unwrap_or(0),
                            ));
                        } else if !l.starts_with("-- ") {
                            sql.push(l);
                        }
                    }
                    cases.push((d, sql.join("\n")));
                }
            }
        }
        assert!(cases.len() > 1500, "{} cases", cases.len());
        let seed = seed();
        let mut resolved = 0usize;
        for (d, text) in &cases {
            let none = NoCatalog::new(d.id);
            let with_seed = sql_resolve::CatalogLookup::new(&seed, &support::plain_ctx());
            let looks: Vec<&dyn RelationLookup> = if d.id == DialectId::Postgres {
                vec![&none, &with_seed]
            } else {
                vec![&none]
            };
            for (k, look) in looks.into_iter().enumerate() {
                let Some(fx) = Fx::try_with_lookup(*d, text, look, support::plain_ctx()) else {
                    continue;
                };
                for n in fx.root.descendants() {
                    let kind = match n.kind() {
                        SyntaxKind::COLUMN_REF => NameKind::Column,
                        SyntaxKind::TABLE_REF => NameKind::Relation,
                        SyntaxKind::CALL_EXPR => NameKind::Function,
                        _ => continue,
                    };
                    let Some(q) = n.children().find_map(ast::QualifiedName::cast) else {
                        continue;
                    };
                    let Some(path) =
                        sql_ident::parse_qualified(d.id, &q.syntax().text().to_string())
                    else {
                        continue;
                    };
                    let at = SyntaxNodePtr::new(q.syntax());
                    let r = resolve_name(&path.parts, kind, at, &fx.scopes, &fx.ctx);
                    if let Lookup::Found(r) = &r {
                        resolved += 1;
                        if k == 0 {
                            assert!(
                                !matches!(
                                    r.target,
                                    Resolved::Relation(_)
                                        | Resolved::Column { .. }
                                        | Resolved::Function { .. }
                                ),
                                "{text}: {r:?} without a catalog"
                            );
                        }
                    }
                }
                for l in 0..fx.scopes.level_count() {
                    let _ = is_self_contained(LevelId(l as u32), &fx.scopes);
                }
                let cat: Option<&dyn CatalogView> = (k == 1).then_some(&seed as &dyn CatalogView);
                let _ = query_shape(&fx.stmt(), &fx.scopes, cat);
            }
        }
        assert!(resolved > 100, "{resolved} names resolved");
    });
}

/// Deep trees build on the big stack: long join chains are unrolled, nested query blocks stop
/// at the stack guard as unknown levels (never a wrong answer).
#[test]
fn deep_trees_build_on_the_big_stack() {
    big(|| {
        let cat = seed();
        let mut text = String::from("SELECT c.id FROM customers c");
        // Join chains nest left-deep in the tree: as deep as the editor's limits parse.
        for i in 0..400 {
            text.push_str(&format!(" JOIN orders o{i} ON o{i}.customer_id = c.id"));
        }
        let fx = Fx::new(pg(), &text, &cat);
        assert_eq!(
            target(fx.col("o399.customer_id", "o399.customer_id")),
            column("public", "orders", "customer_id")
        );
        let n = 400;
        let text = format!(
            "SELECT {}c.id{} FROM customers c",
            "(SELECT ".repeat(n),
            ")".repeat(n)
        );
        let fx = Fx::new(pg(), &text, &cat);
        let r = fx.col("c.id", "c.id");
        assert!(
            matches!(&r, Lookup::Unknown(_))
                || matches!(&r, Lookup::Found(x) if x.target == column("public", "customers", "id")),
            "{r:?}"
        );
    });
}

/// A DML target is a catalog table, never a CTE of the statement (the CTE stays readable in the
/// statement's queries).
#[test]
fn dml_targets_are_never_ctes() {
    big(|| {
        let cat = seed();
        let fx = Fx::new(
            pg(),
            "WITH customers AS (SELECT 1 AS x) DELETE FROM customers WHERE id = 1",
            &cat,
        );
        assert_eq!(
            target(fx.rel("customers", "customers WHERE")),
            Resolved::Relation(support::rel("public", "customers"))
        );
        assert_eq!(
            target(fx.col("id", "id = 1")),
            column("public", "customers", "id")
        );
        let fx = Fx::new(
            pg(),
            "WITH x AS (SELECT 1 AS k) INSERT INTO x SELECT k FROM x",
            &cat,
        );
        assert_eq!(
            fx.rel("x", "x SELECT"),
            Lookup::Missing(MissingReason::NotFound)
        );
        assert!(matches!(
            target(fx.rel("x", "FROM x")),
            Resolved::Local { .. }
        ));
        let fx = Fx::new(
            pg(),
            "WITH o AS (SELECT 1 AS k) UPDATE orders SET note = 'x' FROM o WHERE o.k = id",
            &cat,
        );
        assert_eq!(
            target(fx.rel("orders", "orders SET")),
            Resolved::Relation(support::rel("public", "orders"))
        );
        assert!(matches!(
            target(fx.col("o.k", "o.k")),
            Resolved::LocalColumn { .. }
        ));
    });
}

/// ## m5-t14c (ADR 0010 `m5-t14c`, the Task 21 carries): a range bound's `MINVALUE`/`MAXVALUE`,
/// a storage parameter's or operator class option's word value and the names of an
/// `OBJECT_SIGNATURE` are no column references: the tree holds them as keyword tokens, `IDENT`
/// tokens or type names (never under a `COLUMN_REF`), and a column lookup at them is `Unknown`
/// (no scope models them), never a `Found` or `Missing` column.
#[test]
fn t14c_ddl_words_are_not_column_references() {
    use sql_catalog::lookup::Lookup;
    use sql_syntax::SyntaxKind;
    use support::Fx;

    big(|| {
        let cat = seed();
        for (text, word) in [
            (
                "CREATE TABLE p PARTITION OF customers FOR VALUES FROM (MINVALUE) TO (MAXVALUE)",
                "MINVALUE",
            ),
            (
                "CREATE TABLE p PARTITION OF customers FOR VALUES FROM (MINVALUE) TO (MAXVALUE)",
                "MAXVALUE",
            ),
            (
                "ALTER TABLE customers ATTACH PARTITION p FOR VALUES FROM (1, minvalue) TO (2, maxvalue)",
                "minvalue",
            ),
            (
                "CREATE TABLE t (a int) WITH (autovacuum_enabled = off)",
                "off",
            ),
            (
                "ALTER TABLE customers SET (fillfactor = 10, toast.vacuum_truncate = off)",
                "off",
            ),
            ("DROP OPERATOR === (customers, NONE)", "customers"),
            ("DROP AGGREGATE agg(email ORDER BY id)", "email"),
            ("COMMENT ON CAST (email AS id) IS 'x'", "email"),
        ] {
            let fx = Fx::new(pg(), text, &cat);
            let start = text.find(word).expect("the word");
            let token = fx
                .root
                .token_at_offset((start as u32).into())
                .right_biased()
                .expect("a token");
            assert!(
                !token
                    .parent_ancestors()
                    .any(|n| n.kind() == SyntaxKind::COLUMN_REF),
                "{text}: {word} is under a COLUMN_REF"
            );
            assert!(
                matches!(fx.col(word, word), Lookup::Unknown(_)),
                "{text}: {word} resolved as a column"
            );
        }
        // An operator class option's word value is an `IDENT` token, not a `COLUMN_REF` (a
        // lookup at its position would answer from the index's table scope: no caller asks).
        let text = "CREATE INDEX i ON customers (email text_pattern_ops (opt = word))";
        let fx = Fx::new(pg(), text, &cat);
        let at = text.find("word").expect("the word");
        let token = fx
            .root
            .token_at_offset((at as u32).into())
            .right_biased()
            .expect("a token");
        assert_eq!(token.kind(), SyntaxKind::IDENT);
        assert!(
            !token
                .parent_ancestors()
                .any(|n| n.kind() == SyntaxKind::COLUMN_REF)
        );
    });
}
