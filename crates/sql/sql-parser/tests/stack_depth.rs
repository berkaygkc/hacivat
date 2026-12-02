//! M5 Task 4b: depth and stack on the real core grammar (R-M5-25, R-M5-53, R-M5-54).
//!
//! - Long left-associative runs, set-operation runs and name/postfix chains are flat (R-M5-53):
//!   100,000 `a +`, the space-free `a+a+…`, `a.a.a…`, `x::t::t…`, `x COLLATE c COLLATE c…`,
//!   `x ISNULL ISNULL…`, and 10,000-term OR and UNION ALL chains parse with no limit hit and a
//!   shallow tree (none reaches `MAX_TREE_DEPTH`).
//! - Genuinely nested shapes count depth through `Parser::nest` (parentheses, subqueries,
//!   `CASE`, calls, `CAST`, `IN` lists, prefix and right-associative operators, type modifiers,
//!   subscripts, derived tables): 10,000 levels of each is `TooDeep` from the depth guard, never
//!   the stack guard and never a crash.
//! - `max_depth_fits_half_the_parser_stack` measures the stack by addresses (T1a carry N1) at
//!   exactly `Limits::EDITOR.max_depth` for every recursion shape, debug and release.

#[path = "support/core.rs"]
mod core;

use core::*;
use sql_parser::limits::{MAX_TREE_DEPTH, STACK_BUDGET, last_parse_stack};
use sql_parser::pool::{PARSER_STACK_BYTES, ParsePool};
use sql_parser::{LimitKind, Limits, ParseMode, parse_statement, validate_strict};
use sql_syntax::SyntaxKind as K;

#[test]
fn long_chain_is_iterative() {
    let s = format!("SELECT {}1", "a + ".repeat(100_000));
    let p = parse_statement(&s, &pg(), ParseMode::Tolerant, Limits::EDITOR);
    assert!(p.limits_hit.is_none());
    assert!(p.errors.is_empty());
    assert_lossless(&p, &s);
    // One flat BIN_EXPR: the tree is a few levels deep.
    assert!(tree_depth(&p) < 16, "{}", tree_depth(&p));
    let chain = target_expr(&p);
    assert_eq!(chain.kind(), K::BIN_EXPR);
    assert_eq!(expr_children(&chain).len(), 100_001);
}

/// The shape of `n` repetitions, parsed in `ctx` on a big stack: no limit, no error, flat.
fn assert_flat(text: &str, ctx: sql_dialect::DialectCtx, what: &str) {
    let p = tolerant(text, ctx);
    assert_eq!(p.limits_hit, None, "{what}");
    assert!(
        p.errors.is_empty(),
        "{what}: {:?}",
        &p.errors[..p.errors.len().min(3)]
    );
    assert_lossless(&p, text);
    let d = tree_depth(&p);
    assert!(d < 16, "{what}: depth {d}");
    // And Strict accepts it, unless it is past Strict's 200,000 tokens or 1 MiB (a limit of
    // its own, not depth).
    let s = strict(text, ctx);
    match s.limits_hit {
        Some(LimitKind::TooManyTokens | LimitKind::TooLarge) => {}
        _ => assert!(
            validate_strict(&s, &ctx).is_ok(),
            "{what}: {:?}",
            validate_strict(&s, &ctx)
        ),
    }
}

#[test]
fn flat_chains_never_hit_the_tree_cap() {
    let n = 100_000;
    assert_flat(&format!("SELECT {}a", "a+".repeat(n)), pg(), "a+a+…");
    assert_flat(
        &format!("SELECT {}a FROM t", "a.".repeat(n)),
        pg(),
        "a.a.a…",
    );
    assert_flat(&format!("SELECT x{}", "::t".repeat(n)), pg(), "x::t::t…");
    assert_flat(
        &format!("SELECT x{}", " COLLATE c".repeat(n)),
        pg(),
        "x COLLATE c COLLATE c…",
    );
    assert_flat(
        &format!("SELECT x{}", " ISNULL".repeat(n)),
        pg(),
        "x ISNULL ISNULL…",
    );
    assert_flat(&format!("SELECT x{}", "[1]".repeat(n)), pg(), "x[1][1]…");
    for ctx in [pg(), mysql(), sqlite()] {
        assert_flat(
            &format!("SELECT * FROM t WHERE {}a = 1", "a = 1 OR ".repeat(10_000)),
            ctx,
            "10,000-term OR",
        );
        assert_flat(
            &format!("SELECT * FROM t WHERE {}a", "a AND ".repeat(10_000)),
            ctx,
            "10,000-term AND",
        );
        assert_flat(
            &format!("{}SELECT 1", "SELECT 1 UNION ALL ".repeat(10_000)),
            ctx,
            "10,000-term UNION ALL",
        );
        assert_flat(
            &format!("SELECT * FROM t WHERE a IN ({}1)", "1, ".repeat(50_000)),
            ctx,
            "50,000-item IN list",
        );
        assert_flat(
            &format!("SELECT {}a FROM t", "a, ".repeat(50_000)),
            ctx,
            "50,000 targets",
        );
        assert_flat(
            &format!("INSERT INTO t VALUES {}(1)", "(1), ".repeat(50_000)),
            ctx,
            "50,000 VALUES rows",
        );
    }
    // MySQL's `||` OR and `&&` AND runs, SQLite's `||` concatenation run.
    assert_flat(
        &format!("SELECT {}a", "a || ".repeat(10_000)),
        mysql(),
        "MySQL ||",
    );
    assert_flat(
        &format!("SELECT {}a", "a && ".repeat(10_000)),
        mysql(),
        "MySQL &&",
    );
    assert_flat(
        &format!("SELECT {}a", "a || ".repeat(10_000)),
        sqlite(),
        "SQLite ||",
    );
}

#[test]
fn ten_thousand_parens_is_too_deep_not_a_crash() {
    let s = format!("SELECT {}1", "(".repeat(10_000));
    let p = parse_statement(&s, &pg(), ParseMode::Tolerant, Limits::EDITOR);
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert!(
        validate_strict(
            &parse_statement(&s, &pg(), ParseMode::Strict, Limits::STRICT),
            &pg()
        )
        .is_err()
    );
}

/// Every genuinely nested shape, 10,000 levels deep: `TooDeep` from the depth guard (the
/// stack used stays far below the stack guard's budget), lossless, and Strict rejects it.
#[test]
fn nested_shapes_count_depth() {
    let n = 10_000;
    let shapes: Vec<(&str, sql_dialect::DialectCtx, String)> = vec![
        ("parens", pg(), format!("SELECT {}1", "(".repeat(n))),
        ("calls", pg(), format!("SELECT {}1", "f(".repeat(n))),
        ("CASE", pg(), format!("SELECT {}1", "CASE WHEN ".repeat(n))),
        (
            "CASE operands",
            pg(),
            format!("SELECT {}1", "CASE ".repeat(n)),
        ),
        (
            "subqueries",
            pg(),
            format!("SELECT {}1", "(SELECT ".repeat(n)),
        ),
        (
            "EXISTS",
            pg(),
            format!("SELECT {}1", "EXISTS (SELECT ".repeat(n)),
        ),
        ("CAST", pg(), format!("SELECT {}1", "CAST(".repeat(n))),
        ("IN lists", pg(), format!("SELECT {}1", "a IN (".repeat(n))),
        ("unary minus", pg(), format!("SELECT {}1", "- ".repeat(n))),
        ("NOT", pg(), format!("SELECT {}1", "NOT ".repeat(n))),
        ("prefix @", pg(), format!("SELECT {}1", "@ ".repeat(n))),
        ("MySQL !", mysql(), format!("SELECT {}1", "! ".repeat(n))),
        (
            "MySQL INTERVAL",
            mysql(),
            format!("SELECT {}1", "INTERVAL ".repeat(n)),
        ),
        (
            "MySQL :=",
            mysql(),
            format!("SELECT {}1", "@a := ".repeat(n)),
        ),
        (
            "type modifiers",
            pg(),
            format!("SELECT 1{}", "::numeric(1".repeat(n)),
        ),
        ("subscripts", pg(), format!("SELECT {}1", "a[".repeat(n))),
        (
            "derived tables",
            pg(),
            format!("SELECT * FROM {}t", "(".repeat(n)),
        ),
        (
            "subquery tables",
            pg(),
            format!("SELECT * FROM {}t", "(SELECT * FROM ".repeat(n)),
        ),
        (
            "parenthesised queries",
            pg(),
            format!("{}SELECT 1", "(".repeat(n)),
        ),
        (
            "VALUES rows",
            pg(),
            format!("INSERT INTO t VALUES {}1", "(".repeat(n)),
        ),
        (
            "quantified",
            pg(),
            format!("SELECT {}1", "a = ANY (".repeat(n)),
        ),
        (
            "CASE in calls in subqueries",
            pg(),
            format!("SELECT {}1", "(SELECT f(CASE WHEN ".repeat(n)),
        ),
        (
            "SQLite",
            sqlite(),
            format!("SELECT {}1", "(SELECT f(CASE WHEN ".repeat(n)),
        ),
        (
            "MySQL",
            mysql(),
            format!("SELECT {}1", "(SELECT f(CASE WHEN ".repeat(n)),
        ),
        // ## m5-t13: PostgreSQL's own nested shapes.
        ("ARRAY[", pg(), format!("SELECT {}1", "ARRAY[".repeat(n))),
        (
            "nested array brackets",
            pg(),
            format!("SELECT ARRAY{}1", "[".repeat(n)),
        ),
        (
            "ARRAY(",
            pg(),
            format!("SELECT {}1", "ARRAY(SELECT ".repeat(n)),
        ),
        ("ROW(", pg(), format!("SELECT {}1", "ROW(".repeat(n))),
        (
            "special forms",
            pg(),
            format!("SELECT {}1", "substring(x FROM ".repeat(n)),
        ),
        (
            "POSITION",
            pg(),
            format!("SELECT {}1", "position(a IN (".repeat(n)),
        ),
        (
            "window specs",
            pg(),
            format!("SELECT {}1", "f() OVER (ORDER BY ".repeat(n)),
        ),
        (
            "FILTER",
            pg(),
            format!("SELECT {}1", "f() FILTER (WHERE ".repeat(n)),
        ),
        (
            "LIKE ANY",
            pg(),
            format!("SELECT {}1", "a LIKE ANY (".repeat(n)),
        ),
        (
            "CTE bodies",
            pg(),
            format!("{}SELECT 1", "WITH a AS (".repeat(n)),
        ),
        (
            "grouping sets",
            pg(),
            format!("SELECT 1 GROUP BY {}a", "GROUPING SETS (".repeat(n)),
        ),
        (
            "typed literal modifiers",
            pg(),
            format!("SELECT {}1", "numeric(".repeat(n)),
        ),
        (
            "parenthesised query expressions",
            pg(),
            format!("SELECT {}1", "((SELECT ".repeat(n)),
        ),
        // ## m5-t14a: PostgreSQL DML shapes.
        (
            "MERGE USING subqueries",
            pg(),
            format!(
                "SELECT {}1",
                "(WITH a AS (MERGE INTO t USING (SELECT ".repeat(n)
            ),
        ),
        (
            "MERGE conditions",
            pg(),
            format!(
                "SELECT {}1",
                "(WITH a AS (MERGE INTO t USING s ON true WHEN MATCHED AND ".repeat(n)
            ),
        ),
        (
            "ON CONFLICT targets",
            pg(),
            format!(
                "SELECT {}1",
                "(WITH a AS (INSERT INTO t VALUES (1) ON CONFLICT ((".repeat(n)
            ),
        ),
        (
            "ON CONFLICT SET subqueries",
            pg(),
            format!(
                "SELECT {}1",
                "(WITH a AS (INSERT INTO t VALUES (1) ON CONFLICT DO UPDATE SET (a) = (SELECT "
                    .repeat(n)
            ),
        ),
        (
            "RETURNING subqueries",
            pg(),
            format!(
                "SELECT {}1",
                "(WITH a AS (DELETE FROM t RETURNING (SELECT old.a, ".repeat(n)
            ),
        ),
        (
            "MERGE VALUES rows",
            pg(),
            format!(
                "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN INSERT VALUES {}1",
                "(".repeat(n)
            ),
        ),
        // ## m5-t14c: the SQL/JSON and XML forms, JSON_TABLE's NESTED columns, OVERLAPS rows,
        // subscripted SET targets, ROWS FROM calls, right-nested joins.
        (
            "JSON_ARRAY queries",
            pg(),
            format!("SELECT {}1", "JSON_ARRAY(SELECT ".repeat(n)),
        ),
        (
            "JSON_VALUE defaults",
            pg(),
            format!("SELECT {}1", "JSON_VALUE(js, '$' DEFAULT ".repeat(n)),
        ),
        (
            "XMLELEMENT values",
            pg(),
            format!("SELECT {}1", "xmlelement(name a, ".repeat(n)),
        ),
        (
            "JSON_TABLE NESTED columns",
            pg(),
            format!(
                "SELECT * FROM JSON_TABLE(js, '$' COLUMNS ({}a int",
                "NESTED PATH '$' COLUMNS (".repeat(n)
            ),
        ),
        (
            "XMLTABLE in subqueries",
            pg(),
            format!(
                "SELECT {}1",
                "(SELECT 1 FROM XMLTABLE('/a' PASSING ".repeat(n)
            ),
        ),
        (
            "OVERLAPS rows",
            pg(),
            format!("SELECT {}1", "(a, b) OVERLAPS (c, ".repeat(n)),
        ),
        (
            "SET subscripts",
            pg(),
            format!("UPDATE t SET a[{}1", "a[".repeat(n)),
        ),
        (
            "INSERT column subscripts",
            pg(),
            format!("INSERT INTO t (a[{}1", "a[".repeat(n)),
        ),
        (
            "ROWS FROM calls",
            pg(),
            format!("SELECT * FROM ROWS FROM (f({}1", "f(".repeat(n)),
        ),
        (
            "right-nested joins",
            pg(),
            format!("SELECT * FROM a {}", "JOIN b ".repeat(n)),
        ),
    ];
    for (what, ctx, text) in shapes {
        let t = text.clone();
        let (hit, used) = big(move || {
            let p = parse_statement(&t, &ctx, ParseMode::Tolerant, Limits::EDITOR);
            (p, last_parse_stack().bytes())
        });
        let p = hit;
        assert_eq!(p.limits_hit, Some(LimitKind::TooDeep), "{what}");
        assert_lossless(&p, &text);
        // The depth guard stopped it, not the stack guard.
        assert!(used < STACK_BUDGET / 2, "{what}: {used} bytes of stack");
        assert!(tree_depth(&p) <= MAX_TREE_DEPTH, "{what}");
        let s = parse_on(&text, ctx, ParseMode::Strict, Limits::STRICT);
        assert!(validate_strict(&s, &ctx).is_err(), "{what}");
    }
}

#[test]
fn nesting_at_exactly_max_depth_is_not_a_limit() {
    let editor = Limits::EDITOR.max_depth as usize;
    for (limits, depth) in [(Limits::EDITOR, editor), (Limits::STRICT, 256)] {
        let ok = format!("SELECT {}1{}", "(".repeat(depth), ")".repeat(depth));
        let p = parse_on(&ok, pg(), ParseMode::Tolerant, limits);
        assert_eq!(p.limits_hit, None, "depth {depth}");
        assert!(p.errors.is_empty());
        assert!(tree_depth(&p) < MAX_TREE_DEPTH);
        let over = format!("SELECT {}1{}", "(".repeat(depth + 1), ")".repeat(depth + 1));
        let p = parse_on(&over, pg(), ParseMode::Tolerant, limits);
        assert_eq!(
            p.limits_hit,
            Some(LimitKind::TooDeep),
            "depth {}",
            depth + 1
        );
    }
}

/// The address of a local in the caller's frame (the stack grows down on every target).
#[inline(always)]
fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

/// A recursion shape: its dialect, the text that opens one unit and the text that closes it,
/// and how many depth units one unit takes (## m5-t13-fr1, R-M5-65: a `Parser::nest` level is
/// one, a query level, `Parser::nest_query`, two).
struct Shape {
    name: &'static str,
    ctx: sql_dialect::DialectCtx,
    open: &'static str,
    close: &'static str,
    nests: usize,
}

/// Every recursion shape the measurement covers. The heavy ladders (review fix round 1, I1)
/// spend one nest level per unit (a subquery) and, inside it, every special form whose last
/// part is an expression, one operator per precedence level, and no prefix operator (a prefix
/// would spend a nest level of its own): the most Pratt frames a nest level can hold.
fn shapes() -> Vec<Shape> {
    let pg_ladder = "(SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h \
                     * i ^ j AT TIME ZONE ";
    vec![
        Shape {
            name: "parens",
            ctx: pg(),
            open: "(",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "case-in-args-in-subqueries",
            ctx: pg(),
            open: "(SELECT f(CASE WHEN ",
            close: " THEN 1 END))",
            nests: 4,
        },
        Shape {
            name: "operator-ladder",
            ctx: pg(),
            open: "(a OR b AND c = d || e + f * g ^ - ",
            close: ")",
            nests: 2,
        },
        Shape {
            name: "heavy-ladder-pg",
            ctx: pg(),
            open: pg_ladder,
            close: " LIMIT 1)",
            nests: 2,
        },
        Shape {
            name: "heavy-ladder-pg-no-subquery",
            ctx: pg(),
            open: "(a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "heavy-ladder-mysql",
            ctx: mysql(),
            open: "(SELECT 1 FROM t WHERE a OR b XOR c AND d = e BETWEEN f AND g LIKE h | i & j \
                   << k + l * m ^ ",
            close: " LIMIT 1)",
            // The subquery, and BETWEEN's predicate-level second operand (one nest deeper).
            nests: 3,
        },
        Shape {
            name: "heavy-ladder-mysql-pipes",
            ctx: mysql_with(true, false),
            open: "(SELECT 1 FROM t WHERE a OR b XOR c AND d = e BETWEEN f AND g LIKE h | i & j \
                   << k + l * m ^ n || ",
            close: " LIMIT 1)",
            nests: 3,
        },
        Shape {
            name: "heavy-ladder-sqlite",
            ctx: sqlite(),
            open: "(SELECT 1 FROM t WHERE a OR b AND c = d < e & f + g * h || ",
            close: " LIMIT 1)",
            nests: 2,
        },
        // ## m5-t17: SQLite's own recursion shapes (its grammar's subqueries, window calls,
        // `EXISTS`/`IN`, CTE bodies and derived tables; trigger bodies and upserts are in
        // `tests/sqlite.rs`, which need a statement head).
        Shape {
            name: "heavy-ladder-sqlite-t17",
            ctx: sqlite(),
            open: "(SELECT 1 FROM t INDEXED BY i WHERE a OR b AND c IS NOT DISTINCT FROM d = e \
                   GLOB f < g & h + i * j || k -> ",
            close: " LIMIT 1)",
            nests: 2,
        },
        Shape {
            name: "case-in-window-args-in-subqueries-sqlite",
            ctx: sqlite(),
            open: "(SELECT f(CASE WHEN ",
            close: " THEN 1 END) OVER (PARTITION BY a ORDER BY b ROWS 1 PRECEDING))",
            nests: 4,
        },
        Shape {
            name: "exists-in-subqueries-sqlite",
            ctx: sqlite(),
            open: "(SELECT 1 WHERE EXISTS (SELECT 1 WHERE a IN (SELECT ",
            close: ")))",
            nests: 6,
        },
        Shape {
            name: "cte-bodies-sqlite",
            ctx: sqlite(),
            open: "(WITH x AS MATERIALIZED (SELECT ",
            close: ") SELECT * FROM x)",
            nests: 4,
        },
        Shape {
            name: "derived-tables-sqlite",
            ctx: sqlite(),
            open: "(SELECT * FROM (SELECT ",
            close: " AS a) AS d)",
            nests: 4,
        },
        // ## m5-t13: PostgreSQL's own recursion shapes.
        Shape {
            name: "array-pg",
            ctx: pg(),
            open: "ARRAY[",
            close: "]",
            nests: 1,
        },
        Shape {
            name: "row-pg",
            ctx: pg(),
            open: "ROW(",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "special-forms-pg",
            ctx: pg(),
            open: "substring(x FROM ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "case-in-window-specs-pg",
            ctx: pg(),
            open: "(SELECT count(*) OVER (PARTITION BY CASE WHEN ",
            close: " THEN 1 END))",
            nests: 4,
        },
        Shape {
            name: "cte-bodies-pg",
            ctx: pg(),
            open: "(WITH a AS (SELECT ",
            close: ") SELECT 1)",
            nests: 4,
        },
        Shape {
            name: "heavy-ladder-pg-t13",
            ctx: pg(),
            open: "(SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || g \
                   OPERATOR(pg_catalog.+) h + i * j ^ k[1]::int AT TIME ZONE ",
            close: " LIMIT 1)",
            nests: 2,
        },
        Shape {
            name: "hostile-exists-join-on-set-operations",
            ctx: pg(),
            open: "EXISTS (SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t JOIN u ON a OR b AND c IS \
                   DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 2,
        },
        // ## m5-t13-fr1: the hostile review's heavier units (EXISTS, JOIN … ON, set operations).
        Shape {
            name: "hostile-join-on-pg",
            ctx: pg(),
            open: "(SELECT 1 FROM t JOIN u ON a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 2,
        },
        Shape {
            name: "hostile-join-on-set-operations-pg",
            ctx: pg(),
            open: "(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t JOIN u ON a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 2,
        },
        Shape {
            name: "hostile-array-join-on-set-operations-pg",
            ctx: pg(),
            open: "ARRAY(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t JOIN u ON a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 2,
        },
        Shape {
            name: "hostile-exists-with-join-on-pg",
            ctx: pg(),
            open: "EXISTS (WITH q AS (SELECT 1) SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t JOIN u ON a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 2,
        },
        Shape {
            name: "hostile-paren-query-expression-pg",
            ctx: pg(),
            open: "((SELECT 1) UNION (SELECT 1) INTERSECT SELECT 1 FROM t WHERE a OR b AND c IS \
                   DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 2,
        },
        Shape {
            name: "hostile-row-ladder-pg",
            ctx: pg(),
            open: "ROW(a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "hostile-filter-ladder-pg",
            ctx: pg(),
            open: "f() FILTER (WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "hostile-case-ladder-pg",
            ctx: pg(),
            open: "CASE WHEN a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: " THEN 1 END",
            nests: 1,
        },
        Shape {
            name: "hostile-named-arg-ladder-pg",
            ctx: pg(),
            open: "f(x => a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "hostile-lateral-call-pg",
            ctx: pg(),
            open: "(SELECT 1 FROM t, LATERAL f(a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")))",
            nests: 3,
        },
        Shape {
            name: "hostile-cte-delete-body-pg",
            ctx: pg(),
            open: "(WITH q AS (DELETE FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ") SELECT 1)",
            nests: 4,
        },
        // ## m5-t14a: PostgreSQL DML in CTE bodies (each body a query level, R-M5-65): MERGE with
        // nested subqueries, ON CONFLICT … DO UPDATE SET (…) = (SELECT …), RETURNING
        // expressions, a MERGE branch condition and SET value, UPDATE … FROM … JOIN … ON.
        Shape {
            name: "merge-using-subquery-pg",
            ctx: pg(),
            open: "(WITH q AS (MERGE INTO t USING (SELECT 1 FROM u WHERE a OR b AND c IS DISTINCT \
                   FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: " LIMIT 1) s ON true WHEN MATCHED THEN DELETE) SELECT 1)",
            nests: 6,
        },
        Shape {
            name: "merge-on-ladder-pg",
            ctx: pg(),
            open: "(WITH q AS (MERGE INTO t USING (SELECT 1) s ON a OR b AND c IS DISTINCT FROM d \
                   = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: " WHEN MATCHED AND x THEN UPDATE SET a = 1 RETURNING 1) SELECT 1)",
            nests: 4,
        },
        Shape {
            name: "merge-when-and-set-pg",
            ctx: pg(),
            open: "(WITH q AS (MERGE INTO t USING s ON true WHEN MATCHED AND x THEN UPDATE SET (a, \
                   b) = (SELECT 1, a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT \
                   TIME ZONE ",
            close: ") WHEN NOT MATCHED THEN INSERT VALUES (1)) SELECT 1)",
            nests: 6,
        },
        Shape {
            name: "on-conflict-set-subquery-pg",
            ctx: pg(),
            open: "(WITH q AS (INSERT INTO t VALUES (1) ON CONFLICT (a) WHERE b DO UPDATE SET (a, \
                   b) = (SELECT 1 FROM u WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h \
                   * i ^ j AT TIME ZONE ",
            close: " LIMIT 1) WHERE x RETURNING 1) SELECT 1)",
            nests: 6,
        },
        Shape {
            name: "returning-expressions-pg",
            ctx: pg(),
            open: "(WITH q AS (DELETE FROM t USING u WHERE x RETURNING a, f(b) AS c, a OR b AND c \
                   IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ") SELECT 1)",
            nests: 4,
        },
        Shape {
            name: "update-from-join-on-pg",
            ctx: pg(),
            open: "(WITH q AS (UPDATE t SET a = 1 FROM u JOIN v ON a OR b AND c IS DISTINCT FROM \
                   d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: " WHERE CURRENT OF c RETURNING old.a) SELECT 1)",
            nests: 4,
        },
        // ## m5-t14c: the SQL/JSON and XML forms (a heavy ladder in a JSON_VALUE default, an
        // XMLELEMENT value, a JSON_ARRAY query), JSON_TABLE in subqueries, OVERLAPS rows and
        // right-nested joins.
        Shape {
            name: "json-value-default-ladder-pg",
            ctx: pg(),
            open: "JSON_VALUE(js, '$' DEFAULT a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h \
                   * i ^ j AT TIME ZONE ",
            close: " ON ERROR)",
            nests: 1,
        },
        Shape {
            name: "xmlelement-ladder-pg",
            ctx: pg(),
            open: "xmlelement(name x, a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j \
                   AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "json-array-query-pg",
            ctx: pg(),
            open: "JSON_ARRAY(SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || \
                   g + h * i ^ j AT TIME ZONE ",
            close: " RETURNING jsonb)",
            nests: 2,
        },
        Shape {
            name: "json-table-in-subqueries-pg",
            ctx: pg(),
            open: "(SELECT 1 FROM JSON_TABLE(js, '$' PASSING a OR b AND c IS DISTINCT FROM d = e \
                   LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: " AS x COLUMNS (a int)))",
            nests: 3,
        },
        // ## m5-t14c-fr1 (review I3): an `ORDER BY` inside a call or a window spends the sort
        // item's frames on top of the ladder (the review's tightest shapes).
        Shape {
            name: "json-arrayagg-over-order-pg",
            ctx: pg(),
            open: "JSON_ARRAYAGG(x) OVER (ORDER BY a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "json-objectagg-over-partition-order-pg",
            ctx: pg(),
            open: "JSON_OBJECTAGG(k : v) OVER (PARTITION BY z ORDER BY a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "json-arrayagg-order-pg",
            ctx: pg(),
            open: "JSON_ARRAYAGG(x ORDER BY a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "json-object-value-pg",
            ctx: pg(),
            open: "JSON_OBJECT('k' : a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: " FORMAT JSON)",
            nests: 1,
        },
        Shape {
            name: "call-over-order-pg",
            ctx: pg(),
            open: "f(x) OVER (ORDER BY a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "xmlagg-order-pg",
            ctx: pg(),
            open: "xmlagg(x ORDER BY a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "overlaps-rows-pg",
            ctx: pg(),
            open: "(a, b) OVERLAPS (c, a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ \
                   j AT TIME ZONE ",
            close: ")",
            nests: 1,
        },
        Shape {
            name: "right-nested-join-pg",
            ctx: pg(),
            open: "(SELECT 1 FROM a JOIN b JOIN c ON a OR b AND c IS DISTINCT FROM d = e LIKE f || \
                   g + h * i ^ j AT TIME ZONE ",
            close: " ON true)",
            nests: 3,
        },
        Shape {
            name: "heavy-ladder-set-operations",
            ctx: pg(),
            open: "(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE a OR b AND c IS \
                   DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            close: " LIMIT 1)",
            nests: 2,
        },
    ]
}

/// ## m5-t13-fr1, R-M5-65: what every shape leaves free under the stack guard at max depth.
const GUARD_MARGIN: usize = 512 << 10;

/// `units` units of `s` around `1`.
fn shape_text(s: &Shape, units: usize) -> String {
    format!("SELECT {}1{}", s.open.repeat(units), s.close.repeat(units))
}

/// T1a carry N1, R-M5-25, R-M5-64: on a pool job, the distance from a local at the job's entry
/// to the deepest frame of a parse at exactly `Limits::EDITOR.max_depth` nesting levels is at
/// most half the parser stack, for every recursion shape, so a caller that nests
/// `run`/`run_blocking` inline keeps the other half (ADR 0010 `m5-t01a`). The parse reaches
/// that depth without the stack guard (no abort: no root-level `ERROR`), and one level more is
/// stopped by the depth guard: `TooDeep` with no abort. Debug and release (CI runs both); the
/// bytes a unit are printed as `HV-FACT m5-t04b-fr1` lines for ADR 0010 `m5-t04b-fr1`.
#[test]
fn max_depth_fits_half_the_parser_stack() {
    let pool = ParsePool::new(1);
    let max = Limits::EDITOR.max_depth as usize;
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    for s in shapes() {
        let units_at_max = max / s.nests;
        let measure = |units: usize| {
            let text = shape_text(&s, units);
            let ctx = s.ctx;
            pool.run(move || {
                let entry = stack_here();
                let p = parse_statement(&text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
                let used = last_parse_stack();
                assert!(used.entry <= entry);
                let aborted = root(&p).children().any(|c| c.kind() == K::ERROR);
                (p.limits_hit, aborted, entry - used.deepest, used.bytes())
            })
            .unwrap()
        };
        let (_, aborted, from_job, at_max) = measure(units_at_max);
        assert!(!aborted, "{}: the stack guard stopped the parse", s.name);
        assert!(
            from_job <= PARSER_STACK_BYTES / 2,
            "{}: a max-depth parse used {from_job} bytes of the {PARSER_STACK_BYTES}-byte stack",
            s.name
        );
        // ## m5-t13-fr1, R-M5-65: at least 512 KiB under the stack guard's budget.
        assert!(
            at_max + GUARD_MARGIN <= STACK_BUDGET,
            "{}: {at_max} bytes at max depth leave less than {GUARD_MARGIN} under {STACK_BUDGET}",
            s.name
        );
        // Past max_depth the depth guard, not the stack guard, ends it.
        let (hit, aborted, _, _) = measure(units_at_max + 2);
        assert_eq!(hit, Some(LimitKind::TooDeep), "{}", s.name);
        assert!(!aborted, "{}: the stack guard, not the depth guard", s.name);
        let (_, _, _, at_100) = measure(100 / s.nests);
        let per_unit = (at_max - at_100) / (units_at_max - 100 / s.nests);
        println!(
            "HV-FACT m5-t04b-fr1 {profile} {} nests_per_unit={} bytes_per_unit={per_unit} \
             bytes_at_max_depth={at_max} from_job={from_job}",
            s.name, s.nests
        );
    }
    // Nesting at exactly max_depth is not a depth limit (parens stay under the tree cap too).
    let (clean, aborted) = pool
        .run(move || {
            let p = parse_statement(
                &shape_text(&shapes()[0], max),
                &pg(),
                ParseMode::Tolerant,
                Limits::EDITOR,
            );
            (
                p.limits_hit.is_none(),
                root(&p).children().any(|c| c.kind() == K::ERROR),
            )
        })
        .unwrap();
    assert!(clean && !aborted);
}
