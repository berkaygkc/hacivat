//! M5 Task 31: the correctness rules 1-10 (`alg/13` SQL-LINT-02 rows 1-10): goldens per rule per
//! dialect (positives and negatives), and the certainty rule (SQL-LINT-01 step 3: only `Missing`
//! lookups say "unknown X"; any `Unknown` fact keeps a rule silent).

mod support;

use sql_catalog::{CatalogView, MemCatalog};
use sql_dialect::{DialectCtx, DialectId};
use sql_lint::LintConfig;
use sql_resolve::StmtContext;
use support::{
    big, catalog, found, lint_text, lint_text_in, mariadb, mysql, pg, pg_at, seed, small, sqlite,
};

#[derive(Clone, Copy)]
enum Cat {
    Seed,
    Small,
    None,
}

/// The `correctness.*` findings of `text` as `(rule, covered text)`.
fn correctness(
    d: DialectCtx,
    cat: Cat,
    cfg: LintConfig,
    text: &'static str,
) -> Vec<(String, String)> {
    big(move || {
        let view: Option<MemCatalog> = match cat {
            Cat::Seed => Some(seed()),
            Cat::Small => Some(small(d.id)),
            Cat::None => None,
        };
        let v = view.as_ref().map(|c| c as &dyn CatalogView);
        found(text, &lint_text(&d, text, v, &cfg))
            .into_iter()
            .filter(|(rule, _)| rule.starts_with("correctness."))
            .collect()
    })
}

/// One golden: the dialect, its catalog, the text and the findings, by rule and covered text.
struct Golden {
    d: fn() -> DialectCtx,
    cat: Cat,
    text: &'static str,
    want: &'static [(&'static str, &'static str)],
}

const fn g(
    d: fn() -> DialectCtx,
    cat: Cat,
    text: &'static str,
    want: &'static [(&'static str, &'static str)],
) -> Golden {
    Golden { d, cat, text, want }
}

fn pg15() -> DialectCtx {
    pg_at(15)
}

fn check(goldens: &[Golden], cfg: &LintConfig) {
    let mut failures = Vec::new();
    for case in goldens {
        let got = correctness((case.d)(), case.cat, cfg.clone(), case.text);
        let mut want: Vec<(String, String)> = case
            .want
            .iter()
            .map(|(r, t)| (format!("correctness.{r}"), (*t).to_owned()))
            .collect();
        want.sort();
        if got != want {
            failures.push(format!(
                "{:?} {:?}\n  want {want:?}\n  got  {got:?}",
                (case.d)().id,
                case.text
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn rule_1_unknown_relation() {
    check(
        &[
            g(
                pg,
                Cat::Seed,
                "SELECT * FROM nope_table",
                &[("unknown-relation", "nope_table")],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT * FROM public.nope",
                &[("unknown-relation", "public.nope")],
            ),
            g(
                pg,
                Cat::Seed,
                "INSERT INTO nope VALUES (1)",
                &[("unknown-relation", "nope")],
            ),
            g(pg, Cat::Seed, "SELECT * FROM customers", &[]),
            g(pg, Cat::Seed, "WITH x AS (SELECT 1) SELECT * FROM x", &[]),
            // Case folds like the server: unquoted folds to lower case, quoted does not.
            g(pg, Cat::Seed, "SELECT * FROM CUSTOMERS", &[]),
            g(
                pg,
                Cat::Seed,
                "SELECT * FROM \"CUSTOMERS\"",
                &[("unknown-relation", "\"CUSTOMERS\"")],
            ),
            g(
                mysql,
                Cat::Small,
                "SELECT * FROM nope",
                &[("unknown-relation", "nope")],
            ),
            g(mysql, Cat::Small, "SELECT * FROM t", &[]),
            g(
                sqlite,
                Cat::Small,
                "SELECT * FROM nope",
                &[("unknown-relation", "nope")],
            ),
            g(sqlite, Cat::Small, "SELECT * FROM T", &[]),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn rule_2_unknown_column() {
    check(
        &[
            g(
                pg,
                Cat::Seed,
                "SELECT nope FROM customers",
                &[("unknown-column", "nope")],
            ),
            // PostgreSQL reads `c.nope` as `nope(c)` too (attribute notation): T21 answers
            // `Unknown`, so the rule is silent.
            g(pg, Cat::Seed, "SELECT c.nope FROM customers c", &[]),
            g(
                pg,
                Cat::Seed,
                "SELECT city FROM customers WHERE nope = 1",
                &[("unknown-column", "nope")],
            ),
            g(pg, Cat::Seed, "SELECT city FROM customers", &[]),
            // A derived table's own columns, and PostgreSQL's system columns.
            g(pg, Cat::Seed, "SELECT x FROM (SELECT 1 AS x) s", &[]),
            g(pg, Cat::Seed, "SELECT ctid FROM customers", &[]),
            g(
                mysql,
                Cat::Small,
                "SELECT nope FROM t",
                &[("unknown-column", "nope")],
            ),
            g(mysql, Cat::Small, "SELECT A FROM t", &[]),
            g(
                mysql,
                Cat::Small,
                "SELECT x.nope FROM t x",
                &[("unknown-column", "x.nope")],
            ),
            g(
                sqlite,
                Cat::Small,
                "SELECT nope FROM t",
                &[("unknown-column", "nope")],
            ),
            g(sqlite, Cat::Small, "SELECT rowid FROM t", &[]),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn rule_3_ambiguous_column() {
    check(
        &[
            g(
                pg,
                Cat::Seed,
                "SELECT id FROM customers, orders",
                &[("ambiguous-column", "id")],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT customers.id FROM customers, orders",
                &[],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT customer_id FROM customers JOIN orders USING (id)",
                &[],
            ),
            g(
                mysql,
                Cat::Small,
                "SELECT a FROM t, u",
                &[("ambiguous-column", "a")],
            ),
            g(mysql, Cat::Small, "SELECT t.a FROM t, u", &[]),
            g(
                sqlite,
                Cat::Small,
                "SELECT id FROM t JOIN u ON t.id = u.id",
                &[("ambiguous-column", "id")],
            ),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn rule_4_null_comparison() {
    check(
        &[
            g(
                pg,
                Cat::None,
                "SELECT 1 FROM t WHERE a = NULL",
                &[("null-comparison", "a = NULL")],
            ),
            g(
                pg,
                Cat::None,
                "SELECT 1 FROM t WHERE a <> NULL OR b != NULL",
                &[
                    ("null-comparison", "a <> NULL"),
                    ("null-comparison", "b != NULL"),
                ],
            ),
            g(
                pg,
                Cat::None,
                "SELECT 1 FROM t WHERE NULL = a",
                &[("null-comparison", "NULL = a")],
            ),
            g(
                pg,
                Cat::None,
                "SELECT 1 FROM t WHERE a IS NULL AND b IS DISTINCT FROM NULL",
                &[],
            ),
            g(pg, Cat::None, "UPDATE t SET a = NULL WHERE b = 1", &[]),
            g(pg, Cat::None, "SELECT 1 FROM t WHERE a = 'NULL'", &[]),
            g(mysql, Cat::None, "SELECT 1 FROM t WHERE a <=> NULL", &[]),
            g(
                mysql,
                Cat::None,
                "SELECT 1 FROM t WHERE a != NULL",
                &[("null-comparison", "a != NULL")],
            ),
            g(
                sqlite,
                Cat::None,
                "SELECT 1 FROM t WHERE a == NULL",
                &[("null-comparison", "a == NULL")],
            ),
            g(
                sqlite,
                Cat::None,
                "SELECT 1 FROM t WHERE a IS NOT NULL",
                &[],
            ),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn rule_5_insert_values_count() {
    check(
        &[
            // PostgreSQL (R-M5-57): fewer values than columns, without a list, is no error.
            g(pg, Cat::Seed, "INSERT INTO warehouses VALUES ('A')", &[]),
            g(
                pg,
                Cat::Seed,
                "INSERT INTO warehouses VALUES ('A', 'B', 'C')",
                &[("insert-values-count", "('A', 'B', 'C')")],
            ),
            g(
                pg,
                Cat::Seed,
                "INSERT INTO warehouses (code) VALUES ('A', 'B'), ('C')",
                &[("insert-values-count", "('A', 'B')")],
            ),
            g(
                pg,
                Cat::Seed,
                "INSERT INTO warehouses (code) SELECT 1, 2",
                &[("insert-values-count", "SELECT 1, 2")],
            ),
            g(
                pg,
                Cat::Seed,
                "INSERT INTO warehouses (code) SELECT * FROM warehouses",
                &[],
            ),
            // MySQL: invisible columns are not in the view, so only too many values are certain.
            g(mysql, Cat::Small, "INSERT INTO u VALUES (1)", &[]),
            g(
                mysql,
                Cat::Small,
                "INSERT INTO u VALUES (1, 2, 3)",
                &[("insert-values-count", "(1, 2, 3)")],
            ),
            g(
                mysql,
                Cat::Small,
                "INSERT INTO u (a) VALUES (1, 2)",
                &[("insert-values-count", "(1, 2)")],
            ),
            // SQLite: the count must match when the table has no generated column.
            g(
                sqlite,
                Cat::Small,
                "INSERT INTO u VALUES (1)",
                &[("insert-values-count", "(1)")],
            ),
            g(sqlite, Cat::Small, "INSERT INTO u VALUES (1, 2)", &[]),
            g(sqlite, Cat::Small, "INSERT INTO t VALUES (1, 2)", &[]),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn rule_6_null_into_not_null() {
    check(
        &[
            g(
                pg,
                Cat::Seed,
                "INSERT INTO customers(email,full_name) VALUES (NULL,'x')",
                &[("null-into-not-null", "NULL")],
            ),
            g(
                pg,
                Cat::Seed,
                "INSERT INTO customers(email,full_name) VALUES ('a','x')",
                &[],
            ),
            g(
                mysql,
                Cat::Small,
                "INSERT INTO t (id, a) VALUES (1, NULL)",
                &[("null-into-not-null", "NULL")],
            ),
            g(
                mysql,
                Cat::Small,
                "INSERT INTO t (id, b) VALUES (1, NULL)",
                &[],
            ),
            // MySQL's AUTO_INCREMENT and SQLite's rowid alias take a NULL as "next value";
            // MySQL/MariaDB TIMESTAMP columns may turn NULL into the current time.
            g(
                mysql,
                Cat::Small,
                "INSERT INTO ai (id, v) VALUES (NULL, 1)",
                &[],
            ),
            g(mariadb, Cat::Small, "INSERT INTO ts (t) VALUES (NULL)", &[]),
            g(
                sqlite,
                Cat::Small,
                "INSERT INTO ai (id, v) VALUES (NULL, 1)",
                &[],
            ),
            g(
                sqlite,
                Cat::Small,
                "INSERT INTO t (id, a) VALUES (1, NULL)",
                &[("null-into-not-null", "NULL")],
            ),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn rule_7_insert_into_generated() {
    check(
        &[
            g(
                pg,
                Cat::Seed,
                "INSERT INTO order_items(order_id,line_no,sku,qty,unit_price,line_total) VALUES (1,9,'SKU-1',1,1,1)",
                &[("insert-into-generated", "line_total")],
            ),
            g(
                pg,
                Cat::Seed,
                "INSERT INTO order_items(order_id,line_no,sku,qty,unit_price,line_total) VALUES (1,9,'SKU-1',1,1,DEFAULT)",
                &[],
            ),
            g(
                pg,
                Cat::Seed,
                "INSERT INTO order_items(order_id,line_no,sku,qty,unit_price) VALUES (1,9,'SKU-1',1,1)",
                &[],
            ),
            g(
                mysql,
                Cat::Small,
                "INSERT INTO t (id, a, g) VALUES (1, 2, 3)",
                &[("insert-into-generated", "g")],
            ),
            g(
                sqlite,
                Cat::Small,
                "INSERT INTO t (id, a, g) SELECT 1, 2, 3",
                &[("insert-into-generated", "g")],
            ),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn rule_7_identity_always_needs_overriding() {
    let cat = r#"{ "dialect": "postgres", "search_path": ["public"],
        "schemas": [ { "name": "public", "relations": [ { "name": "w", "kind": "table",
          "columns": [ { "name": "id", "type": "int", "pk": true, "identity": "always" },
                       { "name": "v", "type": "int" } ] } ] } ] }"#;
    let run = |text: &'static str| {
        big(move || {
            let c = catalog(cat);
            found(
                text,
                &lint_text(&pg(), text, Some(&c), &LintConfig::default()),
            )
        })
    };
    assert_eq!(
        run("INSERT INTO w (id, v) VALUES (1, 2)"),
        vec![(
            "correctness.insert-into-generated".to_owned(),
            "id".to_owned()
        )]
    );
    assert_eq!(
        run("INSERT INTO w (id, v) OVERRIDING SYSTEM VALUE VALUES (1, 2)"),
        Vec::<(String, String)>::new()
    );
}

#[test]
fn rule_8_missing_group_by() {
    check(
        &[
            g(
                pg,
                Cat::Seed,
                "SELECT city, count(*) FROM customers",
                &[("missing-group-by", "city")],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT city, count(*) FROM customers GROUP BY city",
                &[],
            ),
            g(pg, Cat::Seed, "SELECT count(*) FROM customers", &[]),
            g(
                pg,
                Cat::Seed,
                "SELECT city, count(*) OVER () FROM customers",
                &[],
            ),
            g(
                sqlite,
                Cat::Small,
                "SELECT a, max(b) FROM t",
                &[("missing-group-by", "a")],
            ),
            // MySQL and MariaDB: only under ONLY_FULL_GROUP_BY, which is not known here.
            g(mysql, Cat::Small, "SELECT a, count(*) FROM t", &[]),
            g(mariadb, Cat::Small, "SELECT a, count(*) FROM t", &[]),
        ],
        &LintConfig::default(),
    );
    let strict = LintConfig {
        only_full_group_by: Some(true),
        ..LintConfig::default()
    };
    check(
        &[g(
            mysql,
            Cat::Small,
            "SELECT a, count(*) FROM t",
            &[("missing-group-by", "a")],
        )],
        &strict,
    );
    let loose = LintConfig {
        only_full_group_by: Some(false),
        ..LintConfig::default()
    };
    // SQLite: on by default (SQL-LINT-02 "all"), one switch turns it off (PO question).
    let quiet_sqlite = LintConfig {
        missing_group_by_on_sqlite: false,
        ..LintConfig::default()
    };
    check(
        &[g(sqlite, Cat::Small, "SELECT a, max(b) FROM t", &[])],
        &quiet_sqlite,
    );
    check(
        &[g(mysql, Cat::Small, "SELECT a, count(*) FROM t", &[])],
        &loose,
    );
}

#[test]
fn rule_9_derived_table_alias() {
    check(
        &[
            g(
                pg15,
                Cat::None,
                "SELECT * FROM (SELECT 1)",
                &[("derived-table-alias", "(SELECT 1)")],
            ),
            g(
                pg15,
                Cat::None,
                "SELECT * FROM (VALUES (1)), LATERAL (SELECT 2)",
                &[
                    ("derived-table-alias", "(VALUES (1))"),
                    ("derived-table-alias", "LATERAL (SELECT 2)"),
                ],
            ),
            g(pg15, Cat::None, "SELECT * FROM (SELECT 1) s", &[]),
            g(
                mysql,
                Cat::None,
                "SELECT * FROM (SELECT 1)",
                &[("derived-table-alias", "(SELECT 1)")],
            ),
            g(mariadb, Cat::None, "SELECT * FROM (SELECT 1) AS s", &[]),
            g(sqlite, Cat::None, "SELECT * FROM (SELECT 1)", &[]),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn derived_alias_rule_respects_pg16() {
    let text = "SELECT * FROM (SELECT 1)";
    let at = |major: u16| correctness(pg_at(major), Cat::None, LintConfig::default(), text);
    let fired = vec![(
        "correctness.derived-table-alias".to_owned(),
        "(SELECT 1)".to_owned(),
    )];
    assert_eq!(at(14), fired);
    assert_eq!(at(15), fired);
    // PostgreSQL 16 made the alias optional.
    assert_eq!(at(16), Vec::<(String, String)>::new());
    assert_eq!(at(17), Vec::<(String, String)>::new());
    // An unknown server version is not "before 16": silent.
    let unknown = DialectCtx::new(DialectId::Postgres, None);
    assert_eq!(
        correctness(unknown, Cat::None, LintConfig::default(), text),
        Vec::<(String, String)>::new()
    );
}

#[test]
fn rule_10_set_op_column_count() {
    check(
        &[
            g(
                pg,
                Cat::None,
                "SELECT 1, 2 UNION SELECT 3",
                &[("set-op-column-count", "SELECT 3")],
            ),
            g(
                pg,
                Cat::None,
                "(SELECT 1, 2) UNION ALL VALUES (1)",
                &[("set-op-column-count", "VALUES (1)")],
            ),
            g(
                pg,
                Cat::None,
                "SELECT 1 UNION SELECT 2 EXCEPT SELECT 3, 4",
                &[("set-op-column-count", "SELECT 3, 4")],
            ),
            g(pg, Cat::None, "SELECT 1 UNION SELECT 2", &[]),
            // A star's width is not known from the text: silent.
            g(pg, Cat::Seed, "SELECT * FROM customers UNION SELECT 1", &[]),
            g(
                mysql,
                Cat::None,
                "SELECT 1 UNION SELECT 2, 3",
                &[("set-op-column-count", "SELECT 2, 3")],
            ),
            g(
                sqlite,
                Cat::None,
                "SELECT 1 INTERSECT SELECT 2, 3",
                &[("set-op-column-count", "SELECT 2, 3")],
            ),
        ],
        &LintConfig::default(),
    );
}

#[test]
fn unknown_lookup_never_reports() {
    // The schema is not loaded: every relation and column lookup is `Unknown`.
    let unloaded = r#"{ "dialect": "postgres", "search_path": ["public"],
        "schemas": [ { "name": "public", "loaded": false, "relations": [] } ] }"#;
    let texts: [&'static str; 6] = [
        "SELECT * FROM nope_table",
        "SELECT nope FROM customers",
        "SELECT id FROM customers, orders",
        "INSERT INTO warehouses VALUES ('A', 'B', 'C')",
        "INSERT INTO customers(email,full_name) VALUES (NULL,'x')",
        "SELECT city, count(*) FROM customers",
    ];
    for text in texts {
        let got = big(move || {
            let c = catalog(unloaded);
            // ## m5-t32: rules 1-10 (this file's); `SELECT id FROM customers, orders` is a
            // certain implicit cross join (rule 19, `rules_rest.rs`) whatever the catalog says.
            found(
                text,
                &lint_text(&pg(), text, Some(&c), &LintConfig::default()),
            )
            .into_iter()
            .filter(|(rule, _)| rule.starts_with("correctness."))
            .collect::<Vec<_>>()
        });
        assert_eq!(got, Vec::<(String, String)>::new(), "{text}");
    }
    // A statement before this one had effects nobody could read: misses are `Unknown`.
    for text in ["SELECT * FROM nope_table", "SELECT nope FROM customers"] {
        let got = big(move || {
            let c = seed();
            found(
                text,
                &lint_text_in(
                    &pg(),
                    text,
                    Some(&c),
                    &LintConfig::default(),
                    &StmtContext::unknown(),
                ),
            )
        });
        assert_eq!(got, Vec::<(String, String)>::new(), "{text}");
    }
    // No catalog at all.
    assert_eq!(
        correctness(
            pg(),
            Cat::None,
            LintConfig::default(),
            "SELECT nope FROM nope_table"
        ),
        Vec::<(String, String)>::new()
    );
}

// ## m5-t31-fr1

#[test]
fn rule_6_stays_silent_where_the_server_takes_the_row() {
    // I3: INSERT IGNORE; MySQL/MariaDB multi-row inserts outside strict mode; SQLite OR IGNORE;
    // SQLite OR REPLACE / REPLACE INTO for a column with a default.
    check(
        &[
            g(
                mysql,
                Cat::Small,
                "INSERT IGNORE INTO t (id, a) VALUES (1, NULL)",
                &[],
            ),
            g(
                mariadb,
                Cat::Small,
                "INSERT IGNORE INTO t (id, a) VALUES (1, NULL)",
                &[],
            ),
            g(
                mysql,
                Cat::Small,
                "INSERT INTO t (id, a) VALUES (1, NULL), (2, 3)",
                &[],
            ),
            g(
                mysql,
                Cat::Small,
                "INSERT INTO t (id, a) VALUES (1, NULL)",
                &[("null-into-not-null", "NULL")],
            ),
            g(
                sqlite,
                Cat::Small,
                "INSERT OR IGNORE INTO t (id, a) VALUES (1, NULL)",
                &[],
            ),
            g(
                sqlite,
                Cat::Small,
                "INSERT OR REPLACE INTO dv (x) VALUES (NULL)",
                &[],
            ),
            g(sqlite, Cat::Small, "REPLACE INTO dv (x) VALUES (NULL)", &[]),
            g(
                sqlite,
                Cat::Small,
                "INSERT OR REPLACE INTO t (id, a) VALUES (1, NULL)",
                &[("null-into-not-null", "NULL")],
            ),
            g(
                sqlite,
                Cat::Small,
                "INSERT INTO dv (x) VALUES (NULL)",
                &[("null-into-not-null", "NULL")],
            ),
        ],
        &LintConfig::default(),
    );
    let strict = LintConfig {
        strict_mode: Some(true),
        ..LintConfig::default()
    };
    check(
        &[g(
            mysql,
            Cat::Small,
            "INSERT INTO t (id, a) VALUES (1, NULL), (2, 3)",
            &[("null-into-not-null", "NULL")],
        )],
        &strict,
    );
}

#[test]
fn rule_2_on_sqlite_reads_an_unfound_double_quoted_name_as_a_string() {
    // I4: SQLite's DQS fallback.
    check(
        &[
            g(sqlite, Cat::Small, "SELECT \"nope\" FROM t", &[]),
            g(
                sqlite,
                Cat::Small,
                "SELECT nope FROM t",
                &[("unknown-column", "nope")],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT \"nope\" FROM customers",
                &[("unknown-column", "\"nope\"")],
            ),
        ],
        &LintConfig::default(),
    );
}
