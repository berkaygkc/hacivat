//! Hostile review (m5-t13): heavier PostgreSQL recursion units than the implementer measured.
#[path = "support/core.rs"]
mod core;

use core::*;
use sql_parser::limits::{STACK_BUDGET, last_parse_stack};
use sql_parser::pool::ParsePool;
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_syntax::SyntaxKind as K;

#[inline(always)]
fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

const LADDER: &str = "a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ";

fn shapes() -> Vec<(String, String, String)> {
    let l = LADDER;
    let mut v: Vec<(String, String, String)> = vec![
        ("baseline-where".into(), format!("(SELECT 1 FROM t WHERE {l}"), " LIMIT 1)".into()),
        ("set-ops-where".into(), format!("(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), " LIMIT 1)".into()),
        ("join-on".into(), format!("(SELECT 1 FROM t JOIN u ON {l}"), ")".into()),
        ("join-on-setop".into(), format!("(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t JOIN u ON {l}"), ")".into()),
        ("left-join-chain-on".into(), format!("(SELECT 1 FROM t JOIN u ON x LEFT JOIN v ON x FULL JOIN w ON {l}"), ")".into()),
        ("having".into(), format!("(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t GROUP BY x HAVING {l}"), ")".into()),
        ("target".into(), format!("(SELECT 1 UNION SELECT 1 INTERSECT SELECT {l}"), ")".into()),
        ("with-main-where".into(), format!("(WITH q AS (SELECT 1) SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("table-union".into(), format!("(TABLE t UNION TABLE t INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("values-union".into(), format!("(VALUES (1) UNION VALUES (1) INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("limit".into(), format!("(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t ORDER BY 1 LIMIT {l}"), ")".into()),
        ("offset".into(), format!("(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t ORDER BY 1 OFFSET {l}"), ")".into()),
        ("order-by".into(), format!("(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t ORDER BY {l}"), ")".into()),
        // BETWEEN's restricted lower bound adds a function frame.
        ("between-lower".into(), "(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e BETWEEN f OPERATOR(pg_catalog.||) g + h * i ^ ".into(), " AND 1)".into()),
        ("between-upper".into(), "(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e BETWEEN f AND g || h + i * j ^ k AT TIME ZONE ".into(), ")".into()),
        ("like-escape".into(), "(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f ESCAPE g || h + i * j ^ k AT TIME ZONE ".into(), ")".into()),
        ("position".into(), "(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || position(g || h + i * j ^ ".into(), " IN x))".into()),
        // Other unit openers than a plain subquery.
        ("exists".into(), format!("EXISTS (SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("in-subquery".into(), format!("x IN (SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("any-subquery".into(), format!("x = ANY (SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("array-subquery".into(), format!("ARRAY(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("like-any-subquery".into(), format!("x LIKE ANY (SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("paren-query-expr".into(), format!("((SELECT 1) UNION (SELECT 1) INTERSECT SELECT 1 FROM t WHERE {l}"), ")".into()),
        ("subscripted-subquery".into(), format!("(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), ")[1]::int".into()),
        ("derived-table".into(), "(SELECT 1 FROM ".into(), " AS s)".into()),
        ("derived-table-heavy".into(), format!("(SELECT 1 FROM t JOIN u ON {l}"), ")".into()),
        // Windows and aggregates (nest per bracket; heavier per level?).
        ("filter".into(), format!("f() FILTER (WHERE {l}"), ")".into()),
        ("over-frame".into(), "f() OVER (ORDER BY x ROWS BETWEEN ".into(), " PRECEDING AND CURRENT ROW)".into()),
        ("within-group".into(), "f(1) WITHIN GROUP (ORDER BY ".into(), ")".into()),
        ("grouping-sets".into(), "(SELECT 1 FROM t GROUP BY GROUPING SETS ((".into(), ")))".into()),
        ("typed-literal-mod".into(), "numeric(".into(), ") '1'".into()),
        ("cast-type-mod".into(), "1::numeric(".into(), ")".into()),
        ("special-trim".into(), format!("trim(both {l}"), " from x)".into()),
        ("special-overlay".into(), format!("overlay(x placing {l}"), " from 1)".into()),
        ("row-heavy".into(), format!("ROW({l}"), ")".into()),
        ("array-heavy".into(), format!("ARRAY[{l}"), "]".into()),
        ("case-heavy".into(), format!("CASE WHEN {l}"), " THEN 1 END".into()),
        ("call-heavy".into(), format!("f(x => {l}"), ")".into()),
        ("lateral-func".into(), format!("(SELECT 1 FROM t, LATERAL f({l}"), ")))".into()),
        ("tablesample".into(), format!("(SELECT 1 FROM t TABLESAMPLE bernoulli ({l}"), "))".into()),
        ("cte-body".into(), format!("(WITH q AS (SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE {l}"), ") SELECT 1)".into()),
        ("cte-dml-body".into(), format!("(WITH q AS (DELETE FROM t WHERE {l}"), ") SELECT 1)".into()),
        ("cte-insert-select".into(), format!("(WITH q AS (INSERT INTO t SELECT 1 FROM t WHERE {l}"), ") SELECT 1)".into()),
        ("cte-update".into(), format!("(WITH q AS (UPDATE t SET a = {l}"), ") SELECT 1)".into()),
        ("distinct-on".into(), format!("(SELECT DISTINCT ON ({l}"), ") 1)".into()),
        ("window-clause".into(), format!("(SELECT 1 FROM t WINDOW w AS (PARTITION BY {l}"), "))".into()),
        ("locking-paren".into(), format!("(SELECT 1 FROM t WHERE {l}"), " FOR UPDATE)".into()),
    ];
    v.push((
        "exists-join-on-setop".into(),
        format!("EXISTS (SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t JOIN u ON {l}"),
        ")".into(),
    ));
    v.push((
        "array-join-on-setop".into(),
        format!("ARRAY(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t JOIN u ON {l}"),
        ")".into(),
    ));
    v.push((
        "exists-target-setop".into(),
        format!("EXISTS (SELECT 1 UNION SELECT 1 INTERSECT SELECT {l}"),
        ")".into(),
    ));
    v.push((
        "exists-join-on-setop-values".into(),
        format!("EXISTS (VALUES (1) UNION TABLE t INTERSECT SELECT 1 FROM t JOIN u ON {l}"),
        ")".into(),
    ));
    v.push(("exists-join-on-with".into(), format!("EXISTS (WITH q AS (SELECT 1) SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t JOIN u ON {l}"), ")".into()));
    let only: Option<String> = std::env::var("HOSTILE_ONLY").ok();
    v.retain(|(n, _, _)| only.as_deref().is_none_or(|o| n.contains(o)));
    v
}

#[test]
fn hostile_heavier_units() {
    let pool = ParsePool::new(1);
    let mut worst = 0usize;
    for (name, open, close) in shapes() {
        let run = |units: usize| {
            let text = format!("SELECT {}1{}", open.repeat(units), close.repeat(units));
            pool.run(move || {
                let entry = stack_here();
                let p = parse_statement(&text, &pg(), ParseMode::Tolerant, Limits::EDITOR);
                let used = last_parse_stack();
                let aborted = root(&p).children().any(|c| c.kind() == K::ERROR);
                (
                    p.limits_hit,
                    aborted,
                    entry - used.deepest,
                    used.bytes(),
                    p.errors.len(),
                )
            })
            .unwrap()
        };
        // Units at which it stops: try 2000 (far past depth).
        let (hit, aborted, from_job, bytes, _) = run(2000);
        let (_, _, _, b10, e10) = run(10);
        let (_, _, _, b20, _) = run(20);
        let per_unit = (b20 - b10) / 10;
        worst = worst.max(bytes);
        println!(
            "HOSTILE {name}: hit={hit:?} stack_guard_abort={aborted} bytes={bytes} from_job={from_job} per_unit={per_unit} errors@10={e10} budget={STACK_BUDGET}"
        );
    }
    println!("HOSTILE worst={worst} budget={STACK_BUDGET}");
}

#[test]
fn hostile_dump_trees() {
    for s in [
        "SELECT 1..2",
        "SELECT 1::t%TYPE",
        "SELECT :a",
        "SELECT x N'y'",
        "SELECT 1 COLLATE EXCEPT",
        "SELECT 1 FROM t.u.v.w",
        "WITH a AS (DELETE FROM t) SELECT 1",
        "SELECT 1 operator",
    ] {
        let p = strict(s, pg());
        println!(
            "=== {s:?} strict={:?}\n{}",
            sql_parser::validate_strict(&p, &pg()),
            dump(&root(&p))
        );
    }
}

#[test]
fn hostile_chains() {
    let pool = ParsePool::new(1);
    let n = 20_000;
    let cases: Vec<(&str, String)> = vec![
        (
            "join chain",
            format!("SELECT 1 FROM t{}", " JOIN t ON true".repeat(n)),
        ),
        (
            "cross join chain",
            format!("SELECT 1 FROM t{}", " CROSS JOIN t".repeat(n)),
        ),
        (
            "natural join chain",
            format!("SELECT 1 FROM t{}", " NATURAL JOIN t".repeat(n)),
        ),
        (
            "join using chain",
            format!("SELECT 1 FROM t{}", " JOIN t USING (a) AS j".repeat(n)),
        ),
        ("comma from", format!("SELECT 1 FROM t{}", ", t".repeat(n))),
        (
            "OPERATOR() chain",
            format!("SELECT a{}", " OPERATOR(pg_catalog.+) a".repeat(n)),
        ),
        ("custom op chain", format!("SELECT a{}", " @@ a".repeat(n))),
        (
            "string continuation",
            format!("SELECT ''{}", "\n'a'".repeat(n)),
        ),
        (
            "cast array chain",
            format!("SELECT x{}", "::int[]".repeat(n)),
        ),
        (
            "cast multiword chain",
            format!("SELECT x{}", "::double precision".repeat(n)),
        ),
        (
            "cast timestamptz chain",
            format!("SELECT x{}", "::timestamp(3) with time zone".repeat(n)),
        ),
        (
            "at time zone chain",
            format!("SELECT x{}", " AT TIME ZONE 'a'".repeat(n)),
        ),
        (
            "at local chain",
            format!("SELECT x{}", " AT LOCAL".repeat(n)),
        ),
        ("field chain", format!("SELECT (a){}", ".f".repeat(n))),
        (
            "subscript field chain",
            format!("SELECT (a){}", "[1].f".repeat(n)),
        ),
        ("slice chain", format!("SELECT a{}", "[1:2]".repeat(n))),
        (
            "locking chain",
            format!("SELECT 1{}", " FOR UPDATE".repeat(n)),
        ),
        (
            "locking OF chain",
            format!("SELECT 1 FOR UPDATE OF t{}", ", t".repeat(n)),
        ),
        (
            "paren set ops",
            format!("(SELECT 1){}", " UNION (SELECT 1)".repeat(n)),
        ),
        (
            "values set ops",
            format!("VALUES (1){}", " UNION VALUES (1)".repeat(n)),
        ),
        (
            "table set ops",
            format!("TABLE t{}", " UNION TABLE t".repeat(n)),
        ),
        (
            "intersect/except mix",
            format!(
                "SELECT 1{}",
                " INTERSECT SELECT 1 EXCEPT SELECT 1 UNION SELECT 1".repeat(n / 3)
            ),
        ),
        (
            "group by ()",
            format!("SELECT 1 GROUP BY (){}", ", ()".repeat(n)),
        ),
        (
            "grouping sets flat",
            format!(
                "SELECT 1 GROUP BY GROUPING SETS (a{})",
                ", (a, b)".repeat(n)
            ),
        ),
        (
            "ctes",
            format!(
                "WITH a0 AS (SELECT 1){} SELECT 1",
                ", a AS (SELECT 1)".repeat(n)
            ),
        ),
        (
            "dml ctes",
            format!(
                "WITH a0 AS (DELETE FROM t){} SELECT 1",
                ", a AS (DELETE FROM t)".repeat(n)
            ),
        ),
        (
            "window defs",
            format!("SELECT 1 FROM t WINDOW w AS (){}", ", w AS ()".repeat(n)),
        ),
        (
            "order by using",
            format!("SELECT 1 ORDER BY a USING <{}", ", a USING <".repeat(n)),
        ),
        (
            "filter over calls",
            format!(
                "SELECT f() FILTER (WHERE a) OVER (){}",
                " + f() FILTER (WHERE a) OVER ()".repeat(n)
            ),
        ),
        (
            "is distinct from chain",
            format!("SELECT a{}", " IS DISTINCT FROM a".repeat(n)),
        ),
        (
            "like any chain",
            format!("SELECT a{}", " LIKE ANY (b)".repeat(n)),
        ),
        (
            "collate chain",
            format!("SELECT a{}", " COLLATE \"C\"".repeat(n)),
        ),
        ("qualified name", format!("SELECT a{}", ".a".repeat(n))),
        (
            "targets with labels",
            format!("SELECT 1 x{}", ", 1 x".repeat(n)),
        ),
        (
            "between chain",
            format!("SELECT a{}", " BETWEEN 1 AND 2 AND a".repeat(n)),
        ),
        (
            "special forms flat",
            format!("SELECT 1{}", " + substring(x FROM 1 FOR 2)".repeat(n)),
        ),
        (
            "position in position lower bound",
            format!("SELECT 1{}", " + position(a IN b)".repeat(n)),
        ),
    ];
    for (name, text) in cases {
        let len = text.len();
        let r = pool
            .run(move || {
                let p = parse_statement(&text, &pg(), ParseMode::Tolerant, Limits::EDITOR);
                let used = last_parse_stack();
                let aborted = root(&p).children().any(|c| c.kind() == K::ERROR);
                let d = tree_depth(&p);
                let codes: Vec<_> = p.errors.iter().take(2).map(|e| e.code).collect();
                (
                    p.limits_hit,
                    aborted,
                    used.bytes(),
                    d,
                    p.errors.len(),
                    codes,
                )
            })
            .unwrap();
        println!(
            "CHAIN {name} len={len}: hit={:?} abort={} stack={} depth={} errors={} {:?}",
            r.0, r.1, r.2, r.3, r.4, r.5
        );
    }
}

#[test]
fn hostile_nested_prefix() {
    let pool = ParsePool::new(1);
    let n = 10_000;
    let cases: Vec<(&str, String)> = vec![
        (
            "OPERATOR prefix",
            format!("SELECT {}1", "OPERATOR(pg_catalog.-) ".repeat(n)),
        ),
        (
            "ARRAY[ARRAY[",
            format!("SELECT {}1", "ARRAY[ARRAY[".repeat(n)),
        ),
        ("ROW(ROW(", format!("SELECT {}1", "ROW(".repeat(n))),
        (
            "between lower parens",
            format!("SELECT {}1", "a BETWEEN (".repeat(n)),
        ),
        (
            "position nested",
            format!("SELECT {}1", "position(".repeat(n)),
        ),
        ("trim nested", format!("SELECT {}1", "trim(both ".repeat(n))),
        (
            "extract nested",
            format!("SELECT {}1", "extract(year from ".repeat(n)),
        ),
        (
            "overlay nested",
            format!("SELECT {}1", "overlay(x placing ".repeat(n)),
        ),
        (
            "within group nested",
            format!("SELECT {}1", "f(1) WITHIN GROUP (ORDER BY ".repeat(n)),
        ),
        (
            "over partition nested",
            format!("SELECT {}1", "f() OVER (PARTITION BY ".repeat(n)),
        ),
        (
            "frame bound nested",
            format!("SELECT {}1", "f() OVER (ROWS ".repeat(n)),
        ),
        (
            "lateral nested",
            format!("SELECT 1 FROM {}t", "LATERAL (SELECT 1 FROM ".repeat(n)),
        ),
        (
            "join paren nested",
            format!("SELECT 1 FROM {}t", "(t JOIN ".repeat(n)),
        ),
        (
            "tablesample nested",
            format!("SELECT 1 FROM t TABLESAMPLE s({}1", "(".repeat(n)),
        ),
        (
            "distinct on nested",
            format!("SELECT {}1", "(SELECT DISTINCT ON (".repeat(n)),
        ),
        (
            "type mod nested",
            format!("SELECT 1::numeric({}1", "(".repeat(n)),
        ),
        ("array bounds", format!("SELECT 1::int{}", "[1]".repeat(n))),
        (
            "cte dml where nested",
            format!("SELECT {}1", "(WITH a AS (DELETE FROM t WHERE ".repeat(n)),
        ),
        (
            "cte unknown merge",
            format!("SELECT {}1", "(WITH a AS (MERGE INTO t USING (".repeat(n)),
        ),
        (
            "values nested",
            format!("SELECT {}1", "(VALUES (".repeat(n)),
        ),
        ("paren query nested", format!("{}SELECT 1", "(".repeat(n))),
        (
            "with nested",
            format!("{}SELECT 1", "WITH a AS (".repeat(n)),
        ),
        (
            "like escape nested",
            format!("SELECT {}1", "a LIKE b ESCAPE (".repeat(n)),
        ),
        (
            "string cont in nested",
            format!("SELECT {}'a'", "(".repeat(n)),
        ),
        ("subscript nested", format!("SELECT {}1", "a[1:".repeat(n))),
        (
            "filter nested",
            format!("SELECT {}1", "f() FILTER (WHERE ".repeat(n)),
        ),
        (
            "named arg nested",
            format!("SELECT {}1", "f(a => ".repeat(n)),
        ),
        ("in list nested", format!("SELECT {}1", "a IN (".repeat(n))),
        ("any nested", format!("SELECT {}1", "a = ANY(".repeat(n))),
        (
            "grouping nested",
            format!("SELECT 1 GROUP BY {}a", "ROLLUP ((".repeat(n)),
        ),
        (
            "cube nested",
            format!("SELECT 1 GROUP BY {}a", "CUBE (".repeat(n)),
        ),
        (
            "case in typed literal mod",
            format!("SELECT {}1", "numeric(CASE WHEN ".repeat(n)),
        ),
    ];
    for (name, text) in cases {
        let r = pool
            .run(move || {
                let p = parse_statement(&text, &pg(), ParseMode::Tolerant, Limits::EDITOR);
                let used = last_parse_stack();
                let aborted = root(&p).children().any(|c| c.kind() == K::ERROR);
                (p.limits_hit, aborted, used.bytes(), tree_depth(&p))
            })
            .unwrap();
        println!(
            "NESTED {name}: hit={:?} abort={} stack={} depth={}",
            r.0, r.1, r.2, r.3
        );
    }
}

#[test]
fn hostile_strict_only() {
    for s in [
        "(SELECT 1 LIMIT 1) OFFSET 1",
        "(SELECT 1 OFFSET 1) LIMIT 1",
        "(SELECT 1 FETCH FIRST 1 ROW ONLY) OFFSET 1",
        "((SELECT 1 LIMIT 1)) OFFSET 1",
        "(SELECT 1 LIMIT 1) OFFSET 1 FOR UPDATE",
        "SELECT * FROM ((SELECT 1 LIMIT 1) OFFSET 1) s",
        "SELECT ((SELECT 1 LIMIT 1) OFFSET 1)",
        "WITH a AS ((SELECT 1 LIMIT 1) OFFSET 1) SELECT 1",
        "(SELECT 1 LIMIT 1) UNION SELECT 1 OFFSET 1",
        "((SELECT 1 LIMIT 1) UNION SELECT 1) OFFSET 1",
        "(SELECT 1 OFFSET 1) FETCH FIRST 1 ROW ONLY",
        "(SELECT 1 LIMIT ALL) OFFSET 1",
        "(VALUES (1) LIMIT 1) OFFSET 1",
        "(TABLE t LIMIT 1) OFFSET 1",
        "(WITH a AS (SELECT 1) SELECT 1 LIMIT 1) OFFSET 1",
        "(SELECT 1 FOR UPDATE) LIMIT 1",
        "(SELECT 1 LIMIT 1) FOR UPDATE",
        "(SELECT 1 FOR UPDATE) FOR UPDATE",
    ] {
        let p = strict(s, pg());
        println!(
            "STRICT {s:?} => {:?}",
            sql_parser::validate_strict(&p, &pg())
        );
    }
}

#[test]
fn hostile_shared_rules_other_dialects() {
    for (dn, ctx) in [("mysql", mysql()), ("sqlite", sqlite()), ("pg", pg())] {
        for s in [
            "SELECT TRIM(BOTH)",
            "SELECT TRIM(BOTH FROM 'x')",
            "SELECT TRIM(LEADING FROM)",
            "SELECT TRIM(BOTH 'a' FROM 'x')",
            "SELECT TRIM(LEADING)",
            "SELECT EXTRACT(YEAR FROM x)",
            "SELECT EXTRACT(x)",
            "SELECT SUBSTRING(a SIMILAR b ESCAPE c)",
            "SELECT SUBSTRING(a FROM 1 FOR 2)",
            "SELECT POSITION(a IN b)",
            "SELECT CAST(1 AS DOUBLE PRECISION)",
            "SELECT CAST(1 AS NATIONAL CHAR)",
            "SELECT CAST(1 AS CHAR VARYING)",
            "SELECT CAST(1 AS INTERVAL)",
            "SELECT CAST(1 AS INTERVAL DAY)",
            "SELECT CAST(1 AS BIT VARYING)",
            "SELECT CAST(1 AS)",
            "CREATE TABLE t (a DOUBLE PRECISION)",
            "SELECT CURRENT_USER",
            "SELECT USER",
            "SELECT CURRENT_SCHEMA",
            "SELECT SESSION_USER",
            "SELECT a LIKE SOME (b)",
            "SELECT a LIKE ANY (b)",
            "SELECT 1 FROM t WHERE a = SOME (SELECT 1)",
            "INSERT INTO t VALUES (1)",
            "UPDATE t SET a = 1",
            "DELETE FROM t WHERE (a)",
            "DELETE FROM t WHERE a) ",
            "WITH a AS (DELETE FROM t) SELECT 1",
        ] {
            let p = strict(s, ctx);
            println!(
                "SHARED {dn} {s:?} => {:?} errs={:?}",
                sql_parser::validate_strict(&p, &ctx),
                codes(&p)
            );
        }
    }
}
