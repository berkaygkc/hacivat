//! M5 Task 28: the syntax-only subquery oracle (SQL-SPLIT-04 P2; R-M5-27, R-M5-34). The D-011
//! goldens with a parse tree, the candidate rules (correlated, sibling CTEs, recursive CTEs,
//! parse errors, what a subquery may hold), and the precomputed map against the tree oracle.

use proptest::prelude::*;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_resolve::subquery::{
    MapOracle, SubqueryMap, TreeSubqueryOracle, document_query_holds, innermost,
    statement_subqueries,
};
use sql_split::exec_range::{
    CandidateKind, CaretOrSelection, ExecPolicy, InsidePolicy, RangeResolution, SubqueryOracle,
    TextRange, TextSize, UnitKind, resolve,
};
use sql_split::{DocSnapshot, SplitMode, SqlDocument, Stmt};
use sql_testkit::golden::{self, Outcome};

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

fn doc_in(ctx: DialectCtx, text: &str) -> DocSnapshot {
    SqlDocument::new(text.to_string(), ctx, ClientFlavor::None).snapshot()
}

/// `marked`'s text without its `┃` and the caret there.
fn at(marked: &str) -> (String, TextSize) {
    let i = marked.find('┃').expect("a caret");
    (marked.replace('┃', ""), TextSize::from(i as u32))
}

fn smallest_subquery() -> ExecPolicy {
    ExecPolicy {
        inside: InsidePolicy::SmallestSubqueryOrStatement,
        ..ExecPolicy::default()
    }
}

/// The subquery Run at the caret of `marked` sends alone with the tree oracle under "smallest
/// subquery or statement" (execution mode); `None` when it sends something else (the
/// statement).
fn subquery_in(ctx: DialectCtx, marked: &str) -> Option<String> {
    let (text, caret) = at(marked);
    let doc = doc_in(ctx, &text);
    match resolve(
        &doc,
        &[CaretOrSelection::Caret(caret)],
        &smallest_subquery(),
        SplitMode::Execution,
        Some(&TreeSubqueryOracle),
        None,
    ) {
        RangeResolution::Units(u) => match u.as_slice() {
            [one] if one.kind == UnitKind::Subquery => Some(text[one.range].to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn subquery(marked: &str) -> Option<String> {
    subquery_in(pg(), marked)
}

fn sub(text: &str) -> Option<String> {
    Some(text.to_string())
}

const FAMILIES: [&str; 3] = ["caret", "sel", "choose"];

#[test]
fn caret_goldens_with_cst() {
    let mut failures = Vec::new();
    let (mut with_cst, mut without, mut ran) = (0, 0, 0);
    for file in FAMILIES {
        let cases = golden::load(&golden::corpus(&format!("datagrip/{file}.toml")));
        for case in cases {
            let cst = case.requires.iter().any(|r| r == "cst");
            match golden::run_with(&case, &TreeSubqueryOracle) {
                Ok(Outcome::Ran) if cst => with_cst += 1,
                Ok(Outcome::Ran) => ran += 1,
                Ok(Outcome::RanWithoutCst) => without += 1,
                Ok(Outcome::Skipped(_)) => {}
                Err(e) => failures.push(e),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // The nine CARET cases that waited for a parse tree run with it and their `expect`; the
    // meta-test's "ran without a CST" count is 0.
    assert_eq!((with_cst, without), (9, 0));
    // Every other case still holds with the oracle on (CARET 18, SEL 7, CHOOSE 3).
    assert_eq!(ran, 28);
}

#[test]
fn correlated_subquery_is_never_a_candidate() {
    for marked in [
        "SELECT c.id FROM customers c WHERE EXISTS (SELECT 1 FROM orders o WHERE o.cid = c.┃id);",
        "SELECT (SELECT count(*) FROM orders o WHERE o.cid = c.id┃) FROM customers c;",
        // Unqualified: `cid` may be the outer table's (no catalog says otherwise).
        "SELECT * FROM customers c WHERE c.id IN (SELECT cid┃ FROM orders);",
        // LATERAL reads the item to its left.
        "SELECT * FROM t, LATERAL (SELECT t.a┃) s;",
    ] {
        assert_eq!(subquery(marked), None, "{marked}");
    }
    // CHOOSE-01 (FX-CARET-01): the subquery reads `c.id` and the CTE: no subquery candidate.
    let text = "WITH recent AS (SELECT id, customer_id FROM orders)\nSELECT c.full_name, (SELECT count(*) FROM order_items oi WHERE oi.order_id IN (SELECT id FROM recent r┃ WHERE r.customer_id = c.id)) AS n FROM customers c;\nSELECT 2;";
    let (text, caret) = at(text);
    let doc = doc_in(pg(), &text);
    let RangeResolution::Ask { candidates, .. } = resolve(
        &doc,
        &[CaretOrSelection::Caret(caret)],
        &ExecPolicy::default(),
        SplitMode::Execution,
        Some(&TreeSubqueryOracle),
        None,
    ) else {
        panic!("a chooser");
    };
    let kinds: Vec<CandidateKind> = candidates.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        [CandidateKind::Statement, CandidateKind::WholeScript]
    );
}

#[test]
fn subquery_needing_a_cte_falls_back_to_the_statement() {
    let marked = "WITH a AS (SELECT 1 AS x), b AS (SELECT x┃ FROM a) SELECT * FROM b;";
    assert_eq!(subquery(marked), None, "{marked}");
    // A subquery inside b's body that reads `a` too.
    let marked =
        "WITH a AS (SELECT 1 AS x), b AS (SELECT * FROM (SELECT x FROM a┃) s) SELECT * FROM b;";
    assert_eq!(subquery(marked), None, "{marked}");
    // A recursive CTE's body never runs alone, even one that reads no CTE.
    let marked = "WITH RECURSIVE r AS (SELECT 1┃ AS n) SELECT * FROM r;";
    assert_eq!(subquery(marked), None, "{marked}");
}

#[test]
fn independent_cte_body_is_a_candidate() {
    assert_eq!(
        subquery("WITH a AS (SELECT 1┃ AS x), b AS (SELECT x FROM a) SELECT * FROM b;"),
        sub("SELECT 1 AS x")
    );
    // A CTE defined inside the subquery is part of it.
    assert_eq!(
        subquery("SELECT * FROM (WITH a AS (SELECT 1 AS x) SELECT x┃ FROM a) s;"),
        sub("WITH a AS (SELECT 1 AS x) SELECT x FROM a")
    );
    // The innermost runnable one; a correlated inner one gives way to its runnable outer one.
    assert_eq!(
        subquery("SELECT * FROM (SELECT * FROM (SELECT 2┃) i) o;"),
        sub("SELECT 2")
    );
    assert_eq!(
        subquery(
            "SELECT * FROM (SELECT * FROM u WHERE EXISTS (SELECT 1 FROM v WHERE v.a = u.a┃)) o;"
        ),
        sub("SELECT * FROM u WHERE EXISTS (SELECT 1 FROM v WHERE v.a = u.a)")
    );
}

#[test]
fn parse_errors_fall_back_to_the_statement() {
    for marked in [
        "SELECT * FROM (SELECT 1 FROM WHERE┃) s;",
        "SELECT * FROM (SELECT 1┃ s;",
        "SELECT * FROM (SELECT 1┃) s WHERE;",
    ] {
        let (text, caret) = at(marked);
        let doc = doc_in(pg(), &text);
        let stmt = only_statement(&doc);
        assert_eq!(
            TreeSubqueryOracle.innermost_runnable_subquery(&doc, &stmt, caret),
            None,
            "{marked}"
        );
    }
}

fn only_statement(doc: &DocSnapshot) -> Stmt {
    *doc.editor_split().statements().next().expect("a statement")
}

/// Run alone, what a subquery holds must do no more than the statement: no `INTO`, no
/// data-modifying CTE, no `COPY` word; nothing in a string, a comment or a dollar body; MySQL
/// compound bodies are not read.
#[test]
fn hostile_subqueries_are_never_candidates() {
    for (ctx, marked) in [
        (pg(), "SELECT * FROM (SELECT 1 INTO t2┃) s;"),
        (
            pg(),
            "WITH d AS (DELETE FROM t RETURNING *┃) SELECT * FROM d;",
        ),
        (pg(), "SELECT 'x (SELECT 1┃)' FROM t;"),
        (pg(), "SELECT 1 /* (SELECT 2┃) */;"),
        (
            pg(),
            "CREATE FUNCTION f() RETURNS int AS $$ SELECT (SELECT 1┃) $$ LANGUAGE sql;",
        ),
        (pg(), "SELECT * FROM (SELECT copy┃ FROM t) s;"),
        (
            DialectCtx::new(DialectId::MySql, None),
            "CREATE PROCEDURE p(IN x INT) BEGIN SELECT * FROM (SELECT x┃) d; END",
        ),
    ] {
        assert_eq!(subquery_in(ctx, marked), None, "{marked}");
    }
}

/// The precomputed map (the worker's) answers what the tree oracle answers, and a preview
/// without a map answers only where no subquery can be named (R-M5-34): every caret of a set
/// of texts, under both oracle policies.
#[test]
fn map_answers_equal_tree_answers() {
    for text in [
        "SELECT * FROM (SELECT 1) a, (SELECT * FROM (SELECT 2) b) c WHERE x IN (SELECT y FROM z);",
        "WITH a AS (SELECT 1 AS x), b AS (SELECT x FROM a) SELECT (SELECT 3), x FROM b;\nSELECT 4;",
        "INSERT INTO t VALUES ((SELECT max(id) FROM u), 'a (SELECT 1)');",
        "SELECT ( SELECT 1 ) ;",
    ] {
        check_every_caret(text);
    }
}

fn check_every_caret(text: &str) {
    let doc = doc_in(pg(), text);
    let holds = document_query_holds(&doc);
    let map = map_of(&doc);
    for policy in [smallest_subquery(), ExecPolicy::default()] {
        for c in (0..=text.len()).filter(|&c| text.is_char_boundary(c)) {
            let at = [CaretOrSelection::Caret(TextSize::from(c as u32))];
            let tree = resolve(
                &doc,
                &at,
                &policy,
                SplitMode::Execution,
                Some(&TreeSubqueryOracle),
                None,
            );
            let mapped = MapOracle::new(Some(&map), false);
            let got = resolve(
                &doc,
                &at,
                &policy,
                SplitMode::Execution,
                Some(&mapped),
                None,
            );
            assert!(!mapped.missed(), "{text:?} at {c}");
            assert_eq!(got, tree, "{text:?} at {c}");
            for oracle in [
                MapOracle::new(None, false),
                MapOracle::new(None, false).with_holds(&holds),
            ] {
                let fast = resolve(
                    &doc,
                    &at,
                    &policy,
                    SplitMode::Execution,
                    Some(&oracle),
                    None,
                );
                if !oracle.missed() {
                    assert_eq!(fast, tree, "{text:?} at {c}: answered without the map");
                }
            }
        }
    }
}

fn map_of(doc: &DocSnapshot) -> SubqueryMap {
    let mut map = SubqueryMap::new(*doc.ctx());
    for s in doc.editor_split().statements() {
        let subs = std::thread::scope(|sc| {
            sql_text::stack::scoped_big_stack(sc, "t28".into(), || {
                statement_subqueries(doc, s.strict)
            })
            .unwrap()
            .join()
            .unwrap()
        });
        let rel: Vec<_> = subs
            .iter()
            .map(|r| sql_resolve::subquery::RunnableSubquery {
                hold: r.hold - s.strict.start(),
                unit: r.unit - s.strict.start(),
            })
            .collect();
        map.insert(s.key, doc.text()[s.strict].into(), rel.into());
    }
    map
}

#[test]
fn innermost_takes_the_smallest_hold() {
    use sql_resolve::subquery::RunnableSubquery;
    let r = |a: u32, b: u32| TextRange::new(a.into(), b.into());
    let subs = [
        RunnableSubquery {
            hold: r(10, 40),
            unit: r(10, 40),
        },
        RunnableSubquery {
            hold: r(20, 30),
            unit: r(21, 29),
        },
    ];
    assert_eq!(innermost(&subs, 25.into()).map(|s| s.unit), Some(r(21, 29)));
    assert_eq!(innermost(&subs, 30.into()).map(|s| s.unit), Some(r(21, 29)));
    assert_eq!(innermost(&subs, 31.into()).map(|s| s.unit), Some(r(10, 40)));
    assert_eq!(innermost(&subs, 41.into()), None);
}

fn pieces() -> &'static [&'static str] {
    &[
        "SELECT ",
        "1 ",
        "x ",
        "FROM ",
        "t ",
        "u ",
        "WHERE ",
        "a ",
        "= ",
        "t.a ",
        "IN ",
        "EXISTS ",
        "(",
        ")",
        "(SELECT ",
        "WITH ",
        "w AS ",
        "RECURSIVE ",
        ", ",
        ";",
        "\n",
        "'s' ",
        "LATERAL ",
        "VALUES ",
        "(1) ",
        "INTO ",
        "DELETE ",
        "x.y ",
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Random statements built from query pieces: the map, and a map-less preview where it
    /// answers, agree with the tree oracle at every caret.
    #[test]
    fn random_texts_answer_alike(parts in proptest::collection::vec(0usize..28, 1..24)) {
        let text: String = parts.iter().map(|&i| pieces()[i % pieces().len()]).collect();
        check_every_caret(&text);
    }
}

// ## m5-t28-fr1

/// R-M5-78: a subquery is a candidate only inside a statement that runs its queries.
#[test]
fn only_statements_that_run_their_query_offer_a_subquery() {
    for marked in [
        "SELECT * FROM (SELECT 1┃) s;",
        "INSERT INTO t SELECT * FROM (SELECT 1┃) s;",
        "UPDATE t SET a = (SELECT 1┃);",
        "DELETE FROM t WHERE a IN (SELECT u.a FROM u┃);",
        "COPY (SELECT * FROM (SELECT 1┃) s) TO STDOUT;",
        "CREATE TABLE n AS SELECT * FROM (SELECT 1┃) s;",
        "CREATE MATERIALIZED VIEW m AS SELECT * FROM (SELECT 1┃) s;",
        "EXPLAIN ANALYZE SELECT * FROM (SELECT 1┃) s;",
        "EXPLAIN (ANALYZE) SELECT * FROM (SELECT 1┃) s;",
    ] {
        assert!(subquery(marked).is_some(), "{marked}");
    }
    for marked in [
        "EXPLAIN SELECT * FROM (SELECT 1┃) s;",
        "EXPLAIN (ANALYZE false) SELECT * FROM (SELECT 1┃) s;",
        "PREPARE p AS SELECT * FROM (SELECT 1┃) s;",
        "DECLARE c CURSOR FOR SELECT * FROM (SELECT 1┃) s;",
        "CREATE VIEW v AS SELECT * FROM (SELECT 1┃) s;",
        "CREATE TABLE n AS SELECT * FROM (SELECT 1┃) s WITH NO DATA;",
        "CREATE MATERIALIZED VIEW m AS SELECT * FROM (SELECT 1┃) s WITH NO DATA;",
        "CREATE POLICY p ON t USING (a IN (SELECT 1┃));",
        "CREATE INDEX i ON t (a) WHERE a IN (SELECT 1┃);",
    ] {
        assert_eq!(subquery(marked), None, "{marked}");
    }
    let sqlite = DialectCtx::new(DialectId::Sqlite, None);
    for marked in [
        "CREATE TRIGGER g AFTER INSERT ON t BEGIN DELETE FROM u WHERE a IN (SELECT 1┃); END;",
        "CREATE VIEW v AS SELECT * FROM (SELECT 1┃) s;",
    ] {
        assert_eq!(subquery_in(sqlite, marked), None, "{marked}");
    }
}

/// C2: MySQL/MariaDB compare a CTE name by `lower_case_table_names`, which the oracle does not
/// know: a reference in another case may be the CTE, so the subquery is not offered.
#[test]
fn a_cte_named_in_another_case_is_uncertain_on_mysql() {
    for id in [DialectId::MySql, DialectId::MariaDb] {
        let ctx = DialectCtx::new(id, None);
        assert_eq!(
            subquery_in(
                ctx,
                "WITH u AS (SELECT 1 AS a) SELECT * FROM (SELECT * FROM U┃) s;"
            ),
            None,
            "{id:?}"
        );
        assert_eq!(
            subquery_in(
                ctx,
                "WITH u AS (SELECT 1 AS a) SELECT * FROM (SELECT * FROM v┃) s;"
            ),
            sub("SELECT * FROM v"),
            "{id:?}"
        );
    }
}

/// C3: a qualified star reads its qualifier's row: `t.*` of an outer table makes the subquery
/// correlated, wherever it stands.
#[test]
fn a_qualified_star_of_an_outer_table_is_correlated() {
    for marked in [
        "SELECT * FROM t WHERE EXISTS (SELECT t.*┃ FROM u);",
        "SELECT * FROM t WHERE EXISTS (SELECT count(t.*)┃ FROM u);",
        "SELECT * FROM t WHERE (1) IN (SELECT t.*┃);",
    ] {
        assert_eq!(subquery(marked), None, "{marked}");
    }
    assert_eq!(
        subquery("SELECT * FROM t WHERE EXISTS (SELECT u.*┃ FROM u);"),
        sub("SELECT u.* FROM u")
    );
}

// ## m5-t28-fr2
/// An `ANALYZE` option turned off with a quoted value is off: no subquery offered.
#[test]
fn a_quoted_analyze_off_is_off() {
    for marked in [
        "EXPLAIN (ANALYZE 'off') SELECT * FROM (SELECT 1┃) s;",
        "EXPLAIN (ANALYZE 'false') SELECT * FROM (SELECT 1┃) s;",
        "EXPLAIN (ANALYZE \"false\") SELECT * FROM (SELECT 1┃) s;",
        "EXPLAIN (ANALYZE '0') SELECT * FROM (SELECT 1┃) s;",
    ] {
        assert_eq!(subquery(marked), None, "{marked}");
    }
    assert_eq!(
        subquery("EXPLAIN (ANALYZE 'on') SELECT * FROM (SELECT 1┃) s;"),
        sub("SELECT 1")
    );
}

// ## m5-t37 review: SQLite's ORDER BY and GROUP BY read outer queries (bundled 3.54.1), so a
// subquery whose ORDER BY or GROUP BY names an outer item is correlated: never run alone. Under
// the removed "closed" rule a qualified outer name there was a certain miss (`Stop::Missing`),
// which `contained_in` counts as contained, and the subquery was offered.
#[test]
fn sqlite_order_and_group_by_outer_names_are_correlated() {
    let sqlite = DialectCtx::new(DialectId::Sqlite, None);
    for d in [sqlite, pg()] {
        for marked in [
            "SELECT (SELECT k FROM u ORDER BY t.a┃) FROM t;",
            "SELECT (SELECT k FROM u ORDER BY c.a + 0┃) FROM t c;",
            "SELECT (SELECT count(*) FROM u GROUP BY t.a┃) FROM t;",
            "SELECT * FROM t WHERE EXISTS (SELECT 1 FROM u GROUP BY u.k ORDER BY t.a┃);",
            // Unqualified: no catalog says `a` is not the outer table's.
            "SELECT (SELECT k FROM u ORDER BY a┃) FROM t;",
            "SELECT (SELECT count(*) FROM u GROUP BY a┃) FROM t;",
        ] {
            assert_eq!(subquery_in(d, marked), None, "{:?}: {marked}", d.id);
        }
        // Its own names only (qualified: no catalog pins an unqualified one): runnable.
        assert_eq!(
            subquery_in(d, "SELECT (SELECT u.k FROM u ORDER BY u.k┃) FROM t;"),
            sub("SELECT u.k FROM u ORDER BY u.k"),
            "{:?}",
            d.id
        );
        assert_eq!(
            subquery_in(d, "SELECT (SELECT count(*) FROM u GROUP BY u.k┃) FROM t;"),
            sub("SELECT count(*) FROM u GROUP BY u.k"),
            "{:?}",
            d.id
        );
    }
}

// ## m5-t36 (ADR 0010 `## m5-t28` carry): Run's oracle parses a statement its map lacks on the
// app's parse pool; its answers are the tree oracle's at every caret.
#[test]
fn run_oracle_parses_on_the_pool_with_the_same_answers() {
    let pool = std::sync::Arc::new(sql_parser::pool::ParsePool::new(1));
    for text in [
        "DELETE FROM t WHERE id IN (SELECT u.id FROM u WHERE u.x = 1)",
        "SELECT * FROM (SELECT a FROM t) s WHERE b IN (SELECT 1)",
    ] {
        let doc = doc_in(pg(), text);
        for c in (0..=text.len()).filter(|&c| text.is_char_boundary(c)) {
            let at = [CaretOrSelection::Caret(TextSize::from(c as u32))];
            let tree = resolve(
                &doc,
                &at,
                &smallest_subquery(),
                SplitMode::Execution,
                Some(&TreeSubqueryOracle),
                None,
            );
            let run = MapOracle::new(None, true).with_pool(pool.clone());
            let got = resolve(
                &doc,
                &at,
                &smallest_subquery(),
                SplitMode::Execution,
                Some(&run),
                None,
            );
            assert!(!run.missed(), "Run's oracle parses, it never misses");
            assert_eq!(got, tree, "{text:?} at {c}");
        }
    }
}
