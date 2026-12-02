//! M5 Task 13: the PostgreSQL query grammar (SQL-PARSE-02 PG): full SELECT, WITH (data-modifying
//! CTE bodies through the dispatch table), VALUES, TABLE, PostgreSQL expressions, special forms
//! and type names, as goldens (`tests/golden/pg/query/*.txt`: the statement and its tree's text
//! dump; `HACIVAT_BLESS=1` rewrites the trees, which a reviewer then reads) and as the plan's
//! cases (alg/11 PARSE-02/-03 PG rows, alg/12 RES-01 tests). `tests/golden/pg/probes.txt` holds
//! the review probes with libpg_query's verdict (checked against libpg_query itself by
//! `sql-safety/tests/pg_query_oracle.rs`).

#[path = "support/core.rs"]
mod core;

use std::path::{Path, PathBuf};

use core::*;
use sql_parser::{
    Fragment, Limits, ParseErrorCode as E, ParseMode, StrictParseError, validate_fragment,
    validate_strict,
};
use sql_syntax::{StmtKind, SyntaxKind as K, meets_requirements};

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/pg/query")
}

/// One golden: `-- construct: …`, `-- kind: …`, the statement, `----`, the tree dump.
struct Golden {
    path: PathBuf,
    construct: String,
    kind: String,
    sql: String,
    tree: String,
}

fn goldens() -> Vec<Golden> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(golden_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            let (head, tree) = text
                .split_once("\n----\n")
                .unwrap_or_else(|| panic!("{}: no ---- line", path.display()));
            let mut lines = head.lines();
            let construct = lines
                .next()
                .and_then(|l| l.strip_prefix("-- construct: "))
                .unwrap_or_else(|| panic!("{}: no construct line", path.display()))
                .to_string();
            let kind = lines
                .next()
                .and_then(|l| l.strip_prefix("-- kind: "))
                .unwrap_or_else(|| panic!("{}: no kind line", path.display()))
                .to_string();
            let sql = lines.collect::<Vec<_>>().join("\n");
            Golden {
                path,
                construct,
                kind,
                sql,
                tree: tree.to_string(),
            }
        })
        .collect()
}

/// Clean in Tolerant mode, accepted by Strict as `kind`, every node meeting its rule.
fn accepts(text: &str, kind: StmtKind) {
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    assert!(
        p.errors.is_empty(),
        "{text}: {:?}\n{}",
        p.errors,
        dump(&root(&p))
    );
    let s = strict(text, pg());
    assert_eq!(
        validate_strict(&s, &pg()),
        Ok(kind),
        "{text}\n{}",
        dump(&root(&s))
    );
    for n in root(&s).descendants() {
        assert!(meets_requirements(&n), "{text}: {:?}", n.kind());
    }
}

/// Tolerant reports an error (lossless) and Strict rejects.
fn rejects(text: &str) {
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    assert!(
        !p.errors.is_empty() || !p.classifier_unsupported.is_empty(),
        "{text}: no error\n{}",
        dump(&root(&p))
    );
    let s = strict(text, pg());
    assert!(
        validate_strict(&s, &pg()).is_err(),
        "{text}: Strict accepted\n{}",
        dump(&root(&s))
    );
}

fn kind_named(name: &str) -> StmtKind {
    *StmtKind::ALL
        .iter()
        .find(|k| format!("{k:?}") == name)
        .unwrap_or_else(|| panic!("no StmtKind {name}"))
}

#[test]
fn goldens_match_their_trees() {
    let bless = std::env::var("HACIVAT_BLESS").is_ok();
    let all = goldens();
    assert!(all.len() >= 30, "{} goldens", all.len());
    for g in all {
        accepts(&g.sql, kind_named(&g.kind));
        let tree = dump(&root(&tolerant(&g.sql, pg())));
        if bless {
            let text = format!(
                "-- construct: {}\n-- kind: {}\n{}\n----\n{tree}",
                g.construct, g.kind, g.sql
            );
            std::fs::write(&g.path, text).unwrap();
        } else {
            assert!(
                tree == g.tree,
                "{}: the tree changed (HACIVAT_BLESS=1 rewrites it)\n{tree}",
                g.path.display()
            );
        }
    }
}

/// alg/11 PARSE-02's per-dialect matrix, PG DQL ("full SELECT incl. LATERAL, WINDOW, FETCH, FOR
/// UPDATE variants, TABLESAMPLE, VALUES, TABLE") and the rest of Task 13's scope: each has a
/// golden.
#[test]
fn every_alg11_pg_dql_construct_has_a_golden() {
    let constructs: Vec<String> = goldens().into_iter().map(|g| g.construct).collect();
    for c in [
        "full SELECT",
        "LATERAL",
        "WINDOW",
        "FETCH",
        "FOR UPDATE variants",
        "TABLESAMPLE",
        "VALUES",
        "TABLE",
        "set operations",
        "ORDER BY USING",
        "GROUPING SETS/ROLLUP/CUBE",
        "WITH RECURSIVE",
        "data-modifying CTE",
        "casts and subscripts",
        "ARRAY",
        "ROW",
        "custom and JSON operators",
        "predicates",
        "AT TIME ZONE and COLLATE",
        "FILTER, WITHIN GROUP, OVER",
        "string continuation",
        "typed literals and parameters",
        "special forms",
        "type names",
        "SQL value functions",
        "parenthesised query expression",
        "joins",
        "FROM items",
        "SELECT without targets",
    ] {
        assert!(
            constructs.iter().any(|x| x == c),
            "no golden for {c}: {constructs:?}"
        );
    }
}

/// `tests/golden/pg/probes.txt`: our Strict verdict on every probe is the recorded one.
#[test]
fn probes_match_their_recorded_verdicts() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/pg/probes.txt"),
    )
    .unwrap();
    let mut n = 0;
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let (tag, sql) = line.split_once('\t').unwrap();
        let sql = sql.replace("\\n", "\n");
        let s = strict(&sql, pg());
        let ok = validate_strict(&s, &pg()).is_ok();
        match tag {
            "accept" => assert!(ok, "{sql:?}: Strict rejected\n{}", dump(&root(&s))),
            "reject" | "known-reject" => {
                assert!(!ok, "{sql:?}: Strict accepted\n{}", dump(&root(&s)));
            }
            t => panic!("unknown tag {t}"),
        }
        assert_lossless(&tolerant(&sql, pg()), &sql);
        n += 1;
    }
    assert!(n > 700, "{n} probes");
}

// ---------------------------------------------------------------- the plan's cases

#[test]
fn string_continuation_needs_a_newline() {
    let text = "SELECT 'a'\n'b'";
    let p = tolerant(text, pg());
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    let lits = find_all(&root(&p), K::LITERAL);
    assert_eq!(lits.len(), 1);
    let strings = lits[0]
        .children_with_tokens()
        .filter(|t| t.kind() == K::STRING)
        .count();
    assert_eq!(strings, 2);
    accepts(text, StmtKind::Select);
    // Same line: one literal, two tokens, and the error.
    let p = tolerant("SELECT 'a' 'b'", pg());
    assert!(
        has_error(&p, E::StringContinuationNeedsNewline),
        "{:?}",
        p.errors
    );
    assert_eq!(
        error_text(&p, "SELECT 'a' 'b'", E::StringContinuationNeedsNewline).as_deref(),
        Some("'b'")
    );
    rejects("SELECT 'a' 'b'");
    // Line comments may sit around the break; a block comment may not; the next string must be a
    // plain `'…'`.
    accepts("SELECT 'a' -- x\n'b'", StmtKind::Select);
    accepts("SELECT E'a'\n'b'", StmtKind::Select);
    rejects("SELECT 'a' /* x */\n'b'");
    rejects("SELECT 'a'\nE'b'");
    rejects("SELECT $$a$$\n'b'");
}

#[test]
fn select_with_no_target_list_is_valid_pg() {
    accepts("SELECT FROM t", StmtKind::Select);
    accepts("SELECT", StmtKind::Select);
    accepts("SELECT ALL FROM t", StmtKind::Select);
    let p = tolerant("SELECT FROM t", pg());
    assert!(find(&root(&p), K::TARGET_LIST).is_none());
    // `DISTINCT` needs a target list.
    rejects("SELECT DISTINCT FROM t");
    rejects("SELECT DISTINCT ON (a) FROM t");
}

#[test]
fn select_star_from_nothing_leaves_an_empty_slot() {
    let text = "SELECT * FROM ";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    let from = find(&root(&p), K::FROM_CLAUSE).expect("a FROM clause");
    // The FROM clause holds no item: completion's slot.
    assert!(
        !from.children().any(|c| K::FROM_ITEM.covers(c.kind())),
        "{}",
        dump(&root(&p))
    );
    assert_eq!(
        error_text(&p, text, E::ExpectedIdentifier).as_deref(),
        Some("")
    );
    rejects(text);
}

#[test]
fn colon_space_colon_is_not_a_cast() {
    let text = "SELECT a: :int";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    assert!(
        find(&root(&p), K::CAST_EXPR).is_none(),
        "{}",
        dump(&root(&p))
    );
    assert!(!p.errors.is_empty());
    rejects(text);
    // `:` is never an operator in PostgreSQL, nor are `:=` and `=>` outside named arguments.
    rejects("SELECT a : b");
    rejects("SELECT a := b");
    rejects("SELECT a => b");
    accepts("SELECT f(a := 1, b => 2)", StmtKind::Select);
    accepts("SELECT a::int", StmtKind::Select);
}

#[test]
fn operator_syntax_and_custom_operators() {
    let p = tolerant("SELECT a OPERATOR(pg_catalog.+) b", pg());
    let e = target_expr(&p);
    assert_eq!(e.kind(), K::BIN_EXPR);
    let op = find(&e, K::OPERATOR_NAME).expect("OPERATOR_NAME");
    assert_eq!(compact(&op), "OPERATOR(pg_catalog.+)");
    assert_eq!(
        compact(&find(&op, K::QUALIFIED_NAME).unwrap()),
        "pg_catalog"
    );
    // Prefix, schema-less, nested schema parts, in a quantified comparison.
    for text in [
        "SELECT OPERATOR(pg_catalog.-) 1",
        "SELECT 1 OPERATOR(+) 2",
        "SELECT 1 OPERATOR(a.b.+) 2",
        "SELECT a OPERATOR(pg_catalog.=) ANY (ARRAY[1])",
        "SELECT a @> b, a <@ b, a -> 'k', a ->> 0, a #> '{a}', a #>> '{a}', a ? 'k', a ?| b, a ?& b",
        "SELECT a @@ b, a @? b, a <-> b, a ~~ b, a !~~* b, a # b, |/ 25, @ -1, ~ 1",
    ] {
        accepts(text, StmtKind::Select);
    }
    // Custom operators share the "any other operator" level: one flat chain.
    let p = tolerant("SELECT a @> b @> c", pg());
    assert_eq!(sexpr(&target_expr(&p)), "@>(a,b,c)");
    // `|| … +`: `+` binds tighter than an other operator.
    assert_eq!(shape("a || b + c", pg()), "||(a,+(b,c))");
    for text in [
        "SELECT operator(1)",
        "SELECT 1 OPERATOR() 2",
        "SELECT 1 OPERATOR(pg_catalog) 2",
        "SELECT 1 OPERATOR(pg_catalog.::) 2",
        "SELECT 1 OPERATOR(+)",
    ] {
        rejects(text);
    }
    accepts("SELECT operator FROM t", StmtKind::Select);
}

#[test]
fn lateral_derived_and_function_items() {
    let text = "SELECT * FROM t, LATERAL (SELECT t.x) s, LATERAL f(t.x) AS g(y), \
                generate_series(1, 3) WITH ORDINALITY AS n(v, i), (SELECT 1) AS d(x)";
    accepts(text, StmtKind::Select);
    let p = tolerant(text, pg());
    let from = find(&root(&p), K::FROM_CLAUSE).unwrap();
    let items: Vec<K> = from
        .children()
        .filter(|c| K::FROM_ITEM.covers(c.kind()))
        .map(|c| c.kind())
        .collect();
    assert_eq!(
        items,
        [
            K::TABLE_REF,
            K::SUBQUERY_REF,
            K::FUNCTION_REF,
            K::FUNCTION_REF,
            K::SUBQUERY_REF
        ]
    );
    // alg/12 RES-01: `SELECT * FROM t, LATERAL (SELECT t.x) s` resolves; without LATERAL it is a
    // plain derived table (the resolver reports the reference).
    accepts("SELECT * FROM t, (SELECT t.x) s", StmtKind::Select);
    // A call in FROM takes no window; a parenthesised table alone is no join.
    for text in [
        "SELECT * FROM f(1) FILTER (WHERE true)",
        "SELECT * FROM (t)",
        "SELECT * FROM t AS x(a int)",
        "SELECT * FROM LATERAL t",
    ] {
        rejects(text);
    }
    // ## m5-t14c: ROWS FROM and column definition lists (`func_alias_clause`).
    for text in [
        "SELECT * FROM ROWS FROM (f(), g() AS (b text)) WITH ORDINALITY AS z(a, b, o)",
        "SELECT * FROM f() AS x(a int, b text COLLATE \"C\")",
        "SELECT * FROM f() AS (a int)",
        "SELECT * FROM LATERAL f() x(a int[])",
    ] {
        accepts(text, StmtKind::Select);
    }
    accepts("SELECT * FROM (a JOIN b ON true)", StmtKind::Select);
}

#[test]
fn locking_clause_variants() {
    for text in [
        "SELECT * FROM t FOR UPDATE",
        "SELECT * FROM t FOR NO KEY UPDATE",
        "SELECT * FROM t FOR SHARE",
        "SELECT * FROM t FOR KEY SHARE",
        "SELECT * FROM t FOR UPDATE NOWAIT",
        "SELECT * FROM t FOR UPDATE SKIP LOCKED",
        "SELECT * FROM t, u FOR UPDATE OF t, s.u NOWAIT",
        "SELECT * FROM t FOR UPDATE OF t FOR SHARE OF u SKIP LOCKED",
        "SELECT * FROM t ORDER BY a FOR UPDATE LIMIT 1",
        "SELECT * FROM t ORDER BY a LIMIT 1 FOR UPDATE",
        "SELECT 1 UNION SELECT 2 FOR UPDATE",
    ] {
        accepts(text, StmtKind::Select);
        let p = tolerant(text, pg());
        let lock = find(&root(&p), K::LOCKING_CLAUSE).expect("LOCKING_CLAUSE");
        assert!(find(&lock, K::LOCK_STRENGTH).is_some());
    }
    for text in [
        "SELECT * FROM t FOR UPDATE NOWAIT SKIP LOCKED",
        "SELECT * FROM t FOR UPDATE LIMIT 1 FOR SHARE",
        "SELECT * FROM t FOR READ ONLY",
        "SELECT * FROM t FOR UPDATE OF",
        "SELECT * FROM t FOR",
    ] {
        rejects(text);
    }
}

#[test]
fn fragment_golden_pg() {
    let p = fragment(
        "a::int > 1 AND b IS DISTINCT FROM c",
        Fragment::Expr,
        pg(),
        ParseMode::Strict,
    );
    assert_eq!(validate_fragment(&p, Fragment::Expr, &pg()), Ok(()));
    assert_eq!(
        sexpr(&root(&p).first_child().unwrap().first_child().unwrap()),
        "AND(>(CAST(a,int),1),IS DISTINCT FROM(b,c))"
    );
    // P-2: an ORDER BY list with USING.
    for text in ["x USING <", "\"x\" USING >, y DESC NULLS FIRST"] {
        let p = fragment(text, Fragment::SortList, pg(), ParseMode::Strict);
        assert_eq!(
            validate_fragment(&p, Fragment::SortList, &pg()),
            Ok(()),
            "{text}"
        );
    }
    let p = fragment("x USING <", Fragment::SortList, pg(), ParseMode::Tolerant);
    let item = find(&root(&p), K::SORT_ITEM).unwrap();
    assert_eq!(compact(&item), "x USING <");
    // PostgreSQL forms in a fragment: they stay one expression.
    for text in [
        "a = ANY ($1) AND b @> '{1}'",
        "x[1:2] IS NOT NULL",
        "extract(year FROM d) = 2020",
        "ts AT TIME ZONE 'UTC' > now() - INTERVAL '1 day'",
    ] {
        let p = fragment(text, Fragment::Expr, pg(), ParseMode::Strict);
        assert_eq!(
            validate_fragment(&p, Fragment::Expr, &pg()),
            Ok(()),
            "{text}"
        );
    }
    let p = fragment("a = 1) OR (1 = 1", Fragment::Expr, pg(), ParseMode::Strict);
    assert!(validate_fragment(&p, Fragment::Expr, &pg()).is_err());
}

// ---------------------------------------------------------------- the review probes

/// `::` after a subscript, and a subscript after `::` (an array type's bounds, never a
/// subscript): `x::int[1]` is a cast to `int[1]`, `x::int[i]` an error.
#[test]
fn cast_after_a_subscript_and_bounds_after_a_cast() {
    let p = tolerant("SELECT a[1]::text", pg());
    let e = target_expr(&p);
    assert_eq!(e.kind(), K::CAST_EXPR);
    assert_eq!(e.first_child().unwrap().kind(), K::INDEX_EXPR);
    let p = tolerant("SELECT x::int[1]", pg());
    let e = target_expr(&p);
    assert_eq!(e.kind(), K::CAST_EXPR, "{}", dump(&e));
    let ty = find(&e, K::TYPE_REF).unwrap();
    assert_eq!(compact(&ty), "int[1]");
    assert!(find(&ty, K::ARRAY_BOUNDS).is_some());
    for text in [
        "SELECT a[1]::int[]",
        "SELECT a[1][2]::text::int",
        "SELECT (a::int[])[1]",
        "SELECT x::int[3][4]",
        "SELECT x::int ARRAY[2]",
        "SELECT (x::int)[1]",
        // `int[][1]`: two bounds of one array type.
        "SELECT a::int[][1]",
    ] {
        accepts(text, StmtKind::Select);
    }
    for text in [
        "SELECT x::int[i]",
        "SELECT x::int[1:2]",
        "SELECT a[]",
        "SELECT f(x)[1]",
        "SELECT ARRAY[1][1]",
        "SELECT a[1:2:3]",
        // `:b` is a psql variable, not the slice's `:`.
        "SELECT a[1:b] FROM t",
    ] {
        rejects(text);
    }
}

/// Deeply nested `ARRAY[`: every level counts depth, the tree stays capped, Strict rejects.
#[test]
fn deeply_nested_arrays_are_too_deep_not_a_crash() {
    for text in [
        format!("SELECT {}1", "ARRAY[".repeat(10_000)),
        format!("SELECT ARRAY{}1", "[".repeat(10_000)),
        format!("SELECT {}1", "ARRAY(SELECT ".repeat(10_000)),
    ] {
        let p = tolerant(&text, pg());
        assert_lossless(&p, &text);
        assert_eq!(p.limits_hit, Some(sql_parser::LimitKind::TooDeep));
        assert!(validate_strict(&strict(&text, pg()), &pg()).is_err());
    }
    let ok = format!("SELECT ARRAY{}1{}", "[".repeat(100), "]".repeat(100));
    accepts(&ok, StmtKind::Select);
    // Elements are all arrays or none.
    rejects("SELECT ARRAY[[1], 2]");
    rejects("SELECT ARRAY[1, [2]]");
    accepts(
        "SELECT ARRAY[[1, 2], [3]], ARRAY[], ARRAY[[[1]], [[2]]]",
        StmtKind::Select,
    );
}

/// Data-modifying CTE bodies run their dispatch row's rule (Task 14a replaces those rows), as
/// a statement node of their kind; the statement's kind after WITH is the row's.
#[test]
fn data_modifying_cte_bodies_run_their_dispatch_rows() {
    let p = tolerant(
        "WITH d AS (DELETE FROM t WHERE a = 1) SELECT * FROM u",
        pg(),
    );
    let cte = find(&root(&p), K::COMMON_TABLE_EXPR).unwrap();
    assert!(cte.children().any(|c| c.kind() == K::DELETE_STMT));
    accepts(
        "WITH d AS (DELETE FROM t WHERE a = 1) SELECT * FROM u",
        StmtKind::Select,
    );
    accepts("WITH u AS (UPDATE t SET a = 1) SELECT 1", StmtKind::Select);
    accepts(
        "WITH i AS (INSERT INTO t VALUES (1)) SELECT 1",
        StmtKind::Select,
    );
    accepts(
        "WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x",
        StmtKind::Insert,
    );
    accepts("WITH x AS (SELECT 1) UPDATE t SET a = 1", StmtKind::Update);
    accepts("WITH x AS (SELECT 1) DELETE FROM t", StmtKind::Delete);
    accepts(
        "WITH a AS (WITH b AS (SELECT 1) INSERT INTO t SELECT * FROM b) SELECT 1",
        StmtKind::Select,
    );
    // ## m5-t14a (named exception): Task 14a's rows read RETURNING and MERGE, in a body too
    // (`tests/pg_dml.rs`); what a row does not read stays inside the CTE body: an error there,
    // and the outer statement still parses.
    accepts(
        "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        StmtKind::Select,
    );
    let text = "WITH d AS (DELETE FROM t RETURNING * junk) SELECT * FROM d";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    let body = find(&root(&p), K::DELETE_STMT).unwrap();
    assert!(body.children().any(|c| c.kind() == K::ERROR));
    assert!(find(&root(&p), K::FROM_CLAUSE).is_some());
    rejects(text);
    let text = "WITH m AS (MERGE INTO t USING u ON true WHEN MATCHED THEN DELETE) SELECT 1";
    let p = tolerant(text, pg());
    assert!(!has_error(&p, E::NotImplemented));
    let cte = find(&root(&p), K::COMMON_TABLE_EXPR).unwrap();
    assert!(cte.children().any(|c| c.kind() == K::MERGE_STMT));
    assert!(find(&root(&p), K::SELECT_CORE).is_some());
    accepts(text, StmtKind::Select);
    accepts(
        "WITH x AS (SELECT 1) MERGE INTO t USING x ON true WHEN MATCHED THEN DELETE",
        StmtKind::Merge,
    );
    // Not a statement a CTE may hold, and a data-modifying statement where only a query may be.
    for text in [
        "WITH a AS (CREATE TABLE x (a int)) SELECT 1",
        "WITH a AS (DROP TABLE t) SELECT 1",
        "SELECT * FROM (WITH a AS (SELECT 1) INSERT INTO t VALUES (1)) s",
        "SELECT 1 UNION WITH a AS (SELECT 1) SELECT 2",
        "WITH a AS () SELECT 1",
        "WITH a AS SELECT 1 SELECT 1",
    ] {
        rejects(text);
    }
}

/// The server's checks on a parenthesised query (`insertSelectOptions`) and on its limits.
#[test]
fn clauses_of_a_parenthesised_query_are_not_repeated() {
    for text in [
        "(SELECT 1 ORDER BY 1) ORDER BY 1",
        "(SELECT 1 LIMIT 1) LIMIT 1",
        // libpg_query aborts on this one in a debug build (an assertion in gram.y): never sent
        // to the oracle (ADR 0010 `m5-t13`).
        "(SELECT 1 LIMIT 1) OFFSET 1",
        "WITH a AS (SELECT 1) (WITH b AS (SELECT 1) SELECT 1)",
        "SELECT ((SELECT 1 ORDER BY 1) ORDER BY 1)",
        "SELECT 1 FETCH FIRST ROW WITH TIES",
        "SELECT 1 LIMIT 1, 2",
        "SELECT 1 LIMIT 1 FETCH FIRST 1 ROW ONLY",
        "SELECT 1 LIMIT 1 LIMIT 2",
        "SELECT 1 FETCH FIRST 1 + 1 ROWS ONLY",
        "SELECT 1 OFFSET 1 + 1 ROWS",
    ] {
        rejects(text);
    }
    for text in [
        "(SELECT 1 ORDER BY 1) UNION SELECT 2 ORDER BY 1",
        "(SELECT 1 ORDER BY 1) FETCH FIRST 1 ROW WITH TIES",
        "SELECT 1 OFFSET 1 ROW FETCH NEXT 2 ROWS ONLY",
        "SELECT 1 FETCH FIRST 2 ROWS ONLY OFFSET 1",
        "SELECT 1 OFFSET 1 + 1",
        "SELECT 1 FETCH FIRST (1 + 1) ROWS ONLY",
        "SELECT 1 FETCH FIRST -1 ROWS ONLY",
        "SELECT 1 LIMIT ALL",
    ] {
        accepts(text, StmtKind::Select);
    }
}

/// PostgreSQL's keyword positions (`ColId`, `type_function_name`, `ColLabel`, bare labels).
#[test]
fn keyword_positions_follow_the_server() {
    for text in [
        "SELECT 1 select",
        "SELECT 1 all",
        "SELECT 1 AS day",
        "SELECT 1 AS from",
        "SELECT t.select FROM t",
        "SELECT int FROM t",
        "SELECT * FROM t AS int",
        "SELECT coalesce.x FROM t",
        "SELECT left(a, 1), right(a, 1)",
        "SELECT * FROM t AS unbounded",
        "SELECT * FROM s.select",
    ] {
        accepts(text, StmtKind::Select);
    }
    for text in [
        "SELECT 1 day",
        "SELECT 1 to",
        "SELECT left FROM t",
        "SELECT left.x FROM t",
        "SELECT verbose FROM t",
        "SELECT * FROM verbose",
        "SELECT * FROM t AS left",
        "SELECT * FROM t AS select",
        "SELECT * FROM t AS current_user",
        "SELECT int(5)",
        "SELECT char(5)",
        "SELECT f(select => 1)",
        "SELECT f(int => 1)",
    ] {
        rejects(text);
    }
    let p = tolerant("SELECT verbose FROM t", pg());
    assert!(has_error(&p, E::ReservedWordAsIdentifier));
}

/// Special forms, the value functions and the plain-argument calls read as the server does.
#[test]
fn special_forms_and_value_functions() {
    let p = tolerant("SELECT extract(year FROM d)", pg());
    let call = find(&root(&p), K::SPECIAL_FORM_CALL).unwrap();
    // The field is a name, never a column.
    assert!(find(&call, K::COLUMN_REF).map(|c| compact(&c)) == Some("d".to_string()));
    assert_eq!(find_all(&call, K::COLUMN_REF).len(), 1);
    assert!(find(&call, K::NAME).is_some());
    let p = tolerant("SELECT current_user", pg());
    assert_eq!(target_expr(&p).kind(), K::LITERAL);
    for text in [
        "SELECT trim(BOTH FROM s), trim(s), trim(FROM s), trim(s, 'x'), trim(TRAILING 'x' FROM s)",
        "SELECT substring(s FROM 1), substring(s FOR 2 FROM 1), substring(s, 1, 2), substring()",
        "SELECT position('a' = 'b' IN 'b'), position('a' || 'b' IN s), position(a IS DISTINCT FROM b IN c)",
        "SELECT overlay(s PLACING 'x' FROM 1), overlay(s, 'x')",
        "SELECT extract('year' FROM d), extract(\"epoch\" FROM d), extract(timezone_hour FROM d)",
        "SELECT current_timestamp(3), localtimestamp(2), current_time, session_user, system_user",
        "SELECT coalesce(a, b), greatest(a), least(a, b), nullif(a, b), normalize(a), merge_action()",
    ] {
        accepts(text, StmtKind::Select);
    }
    for text in [
        "SELECT trim(BOTH)",
        "SELECT position('a', 'b')",
        "SELECT position(a COLLATE \"C\" IN b)",
        "SELECT position(a IN b IN c)",
        "SELECT extract(select FROM d)",
        "SELECT extract(d)",
        "SELECT coalesce(DISTINCT a)",
        "SELECT coalesce(a) OVER ()",
        "SELECT coalesce()",
        "SELECT nullif(1)",
        "SELECT current_date()",
        "SELECT current_timestamp(a)",
        "SELECT user()",
        "SELECT normalize(a, foo)",
        "SELECT xmlelement(a)",
        "SELECT treat(a)",
        "SELECT a BETWEEN b COLLATE \"C\" AND c",
    ] {
        rejects(text);
    }
}

/// Calls: aggregates' `DISTINCT`, `ORDER BY`, `VARIADIC`, named arguments, `WITHIN GROUP`,
/// `FILTER`, `OVER` and the window frame checks.
#[test]
fn calls_and_windows_follow_the_server() {
    for text in [
        "SELECT f(*), f(), f(ALL a), f(t.*), f(DISTINCT a ORDER BY a)",
        "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY a) FILTER (WHERE a > 1) OVER () FROM t",
        "SELECT count(*) OVER (w), count(*) OVER (w PARTITION BY a) FROM t",
        "SELECT count(*) OVER (ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)",
        "SELECT count(*) OVER (GROUPS 2 PRECEDING EXCLUDE NO OTHERS)",
        "SELECT count(*) OVER (ROWS CURRENT ROW EXCLUDE CURRENT ROW)",
        "SELECT count(*) OVER (RANGE BETWEEN INTERVAL '1 day' PRECEDING AND INTERVAL '1 day' FOLLOWING)",
        "SELECT f(a, VARIADIC b), f(VARIADIC a => b)",
    ] {
        accepts(text, StmtKind::Select);
    }
    for text in [
        "SELECT f(VARIADIC a, b)",
        "SELECT f(DISTINCT *)",
        "SELECT f(a, *)",
        "SELECT f(DISTINCT)",
        "SELECT f(ORDER BY a)",
        "SELECT count(*) FILTER (WHERE a) WITHIN GROUP (ORDER BY a)",
        "SELECT percentile_cont(DISTINCT 0.5) WITHIN GROUP (ORDER BY a)",
        "SELECT f(a ORDER BY b) WITHIN GROUP (ORDER BY a)",
        "SELECT f(*) WITHIN GROUP (ORDER BY a)",
        "SELECT count(*) OVER (ROWS UNBOUNDED FOLLOWING)",
        "SELECT count(*) OVER (ROWS BETWEEN CURRENT ROW AND 1 PRECEDING)",
        "SELECT count(*) OVER (ROWS BETWEEN 1 FOLLOWING AND CURRENT ROW)",
        "SELECT count(*) OVER (ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED PRECEDING)",
        "SELECT count(*) OVER (ROWS 1 FOLLOWING)",
        "SELECT count(*) OVER (partition)",
        "SELECT count(*) OVER (rows)",
        "SELECT count(*) OVER () OVER ()",
    ] {
        rejects(text);
    }
}

/// Type names: a multi-keyword name is its keyword tokens in the `TYPE_REF` (no
/// `QUALIFIED_NAME`: never a name to resolve), modifiers follow the name's class, interval
/// fields pair as the server pairs them.
#[test]
fn type_names_follow_the_server() {
    let p = tolerant("SELECT a::double precision", pg());
    let ty = find(&root(&p), K::TYPE_REF).unwrap();
    assert!(find(&ty, K::QUALIFIED_NAME).is_none(), "{}", dump(&ty));
    let words: Vec<String> = ty
        .children_with_tokens()
        .filter(|t| t.kind() == K::WORD)
        .map(|t| t.to_string())
        .collect();
    assert_eq!(words, ["double", "precision"]);
    let p = tolerant("SELECT a::interval day to second", pg());
    let ty = find(&root(&p), K::TYPE_REF).unwrap();
    assert_eq!(
        compact(&find(&ty, K::INTERVAL_UNIT).unwrap()),
        "day to second"
    );
    let p = tolerant("SELECT a::int4", pg());
    let ty = find(&root(&p), K::TYPE_REF).unwrap();
    assert_eq!(ty.first_child().unwrap().kind(), K::QUALIFIED_NAME);
    for text in [
        "SELECT a::character varying(3), a::char varying, a::nchar varying(2), a::national character",
        "SELECT a::float(53), a::decimal(10, 2), a::numeric(10, 2)[], a::bit(3), a::varchar(3)",
        "SELECT a::interval, a::interval(3), a::interval year to month, a::interval minute to second(3)",
        "SELECT a::timestamptz, a::\"char\", a::pg_catalog.int4, a::mytype(1, 'a'), a::double",
        "SELECT CAST(a AS double precision), CAST(a AS int[][]), CAST(a AS interval day)",
        "SELECT timestamp '2020', time with time zone '10:00', varchar(3) 'abc', bit(3) '101'",
        "SELECT interval '1' year to month, interval '1' minute to second, interval(3) '1'",
    ] {
        accepts(text, StmtKind::Select);
    }
    for text in [
        "SELECT a::int(3)",
        "SELECT a::double precision(3)",
        "SELECT a::interval day(3)",
        "SELECT a::interval(3) day",
        "SELECT a::interval year to day",
        "SELECT a::interval day to day",
        "SELECT a::float(a)",
        "SELECT a::numeric()",
        "SELECT a::national",
        "SELECT a::with",
        "SELECT a::setof int",
        "SELECT a::int array",
        "SELECT interval 1",
        "SELECT interval day '1'",
        "SELECT interval '1' day(3)",
        "SELECT date 'x' 'y'",
    ] {
        rejects(text);
    }
}

/// `SELECT … INTO t` creates a table: Tolerant reads it, Strict never takes it for a query.
#[test]
fn select_into_is_classifier_unsupported() {
    let text = "SELECT * INTO TEMP t FROM x";
    let p = tolerant(text, pg());
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    assert!(find(&root(&p), K::INTO_CLAUSE).is_some());
    assert!(matches!(
        validate_strict(&strict(text, pg()), &pg()),
        Err(StrictParseError::ClassifierUnsupported { .. })
    ));
}

/// Every PG statement this task reads stays lossless and Strict-safe in every mode, and a
/// statement ends at the `;` or the CTE's `)`, never swallowing what follows.
#[test]
fn statements_end_where_they_should() {
    let p = tolerant("WITH d AS (DELETE FROM t garbage) SELECT 1; SELECT 2", pg());
    assert_eq!(p.stmt_kinds, [StmtKind::Select, StmtKind::Select]);
    let text = "VALUES (1); TABLE t; WITH a AS (SELECT 1) SELECT * FROM a";
    let p = tolerant(text, pg());
    assert_lossless(&p, text);
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    assert_eq!(
        p.stmt_kinds,
        [StmtKind::Values, StmtKind::Table, StmtKind::Select]
    );
    let first = root(&p).first_child().unwrap();
    assert_eq!(first.kind(), K::VALUES_STMT);
    // Probe mode reads the same tree.
    let probe = parse_on(
        "SELECT a FROM t WHERE ",
        pg(),
        ParseMode::Probe {
            marker: sql_syntax::TextSize::from(22),
        },
        Limits::EDITOR,
    );
    assert!(probe.expected_at_marker.is_some());
}

/// ## m5-t13-fr1, R-M5-65: a group that opens a query costs two depth units, a parenthesis
/// one: with `max_depth` 10, five nested subqueries (`EXISTS`, `ARRAY(`, `IN`, `ANY`, derived
/// tables, CTE bodies) fit and six are `TooDeep`; ten parentheses fit and eleven do not.
#[test]
fn query_levels_cost_two_depth_units() {
    let limits = Limits {
        max_depth: 10,
        ..Limits::EDITOR
    };
    let hit = |text: String| parse_on(&text, pg(), ParseMode::Tolerant, limits).limits_hit;
    for (open, close, per) in [
        ("(SELECT ", ")", 2),
        ("EXISTS (SELECT ", ")", 2),
        ("ARRAY(SELECT ", ")", 2),
        ("a IN (SELECT ", ")", 2),
        ("a = ANY (SELECT ", ")", 2),
        ("(", ")", 1),
        ("ROW(", ")", 1),
    ] {
        let nested = |n: usize| format!("SELECT {}1{}", open.repeat(n), close.repeat(n));
        let fits = 10 / per;
        assert_eq!(hit(nested(fits)), None, "{open} x{fits}");
        assert_eq!(
            hit(nested(fits + 1)),
            Some(sql_parser::LimitKind::TooDeep),
            "{open} x{}",
            fits + 1
        );
    }
    let derived = |n: usize| {
        format!(
            "SELECT * FROM {}t{}",
            "(SELECT * FROM ".repeat(n),
            ") s".repeat(n)
        )
    };
    assert_eq!(hit(derived(5)), None);
    assert_eq!(hit(derived(6)), Some(sql_parser::LimitKind::TooDeep));
    let ctes = |n: usize| {
        format!(
            "{}SELECT 1{}",
            "WITH a AS (".repeat(n),
            ") SELECT 1".repeat(n)
        )
    };
    assert_eq!(hit(ctes(5)), None);
    assert_eq!(hit(ctes(6)), Some(sql_parser::LimitKind::TooDeep));
}
