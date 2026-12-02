//! M5 Task 4b: the Pratt expression parser and the per-dialect precedence tables (alg/11
//! SQL-PARSE-03). The plan's cases, then one case per row of every table
//! (`sql-dialect/data/prec/*.toml`): `every_precedence_row_has_a_test` fails when a row has no
//! case here, or a case names a row that does not exist. Shapes are printed by
//! `support::core::sexpr` (`+(1,*(2,3))`; a flat run with mixed operators is `-|+(a,b,c)`).

#[path = "support/core.rs"]
mod core;

use std::collections::BTreeSet;

use core::*;
use sql_dialect::DialectCtx;
use sql_dialect::prec::prec_table;
use sql_parser::{ParseErrorCode as E, validate_strict};
use sql_syntax::{SyntaxKind as K, SyntaxNode};

#[test]
fn pg_precedence_rows() {
    assert_eq!(shape("1 + 2 * 3 ^ 2", pg()), "+(1,*(2,^(3,2)))");
    // Unary minus binds tighter than `^`.
    assert_eq!(shape("-2 ^ 2", pg()), "^(-(2),2)");
    assert_eq!(shape("NOT a = b AND c", pg()), "AND(NOT(=(a,b)),c)");
    // Comparisons do not associate: an error, and the tree keeps all three operands.
    assert_eq!(shape("a < b < c", pg()), "<(a,b,c) !NonAssocChain");
    assert_eq!(shape("x::int + 1", pg()), "+(CAST(x,int),1)");
}

#[test]
fn mysql_pipes_as_concat_mode() {
    // Off: `||` is OR (looser than AND).
    assert_eq!(shape("a || b && c", mysql()), "||(a,&&(b,c))");
    let t = prec_table(mysql().id).unwrap();
    assert_eq!(t.infix("||", None, mysql().modes).unwrap().row.id, "my-16p");
    // On: `||` concatenates, above `^` and so above AND.
    assert_eq!(
        shape("a || b && c", mysql_with(true, false)),
        "&&(||(a,b),c)"
    );
    assert_eq!(
        t.infix("||", None, mysql_with(true, false).modes)
            .unwrap()
            .row
            .id,
        "my-04c"
    );
    // MariaDB shares MySQL's table and modes.
    let maria = DialectCtx {
        modes: mysql_with(true, false).modes,
        ..mariadb()
    };
    assert_eq!(shape("a || b && c", maria), "&&(||(a,b),c)");
}

#[test]
fn sqlite_concat_binds_tighter_than_times() {
    assert_eq!(shape("a || b * c", sqlite()), "*(||(a,b),c)");
}

#[test]
fn between_owns_its_and() {
    for ctx in [pg(), mysql(), sqlite()] {
        assert_eq!(
            shape("a BETWEEN 1 AND 2 AND b", ctx),
            "AND(BETWEEN(a,1,2),b)",
            "{:?}",
            ctx.id
        );
        assert_eq!(
            shape("a NOT BETWEEN 1 AND 2 OR b", ctx),
            "OR(NOT BETWEEN(a,1,2),b)"
        );
    }
    // A missing AND keeps the high slot.
    assert_eq!(
        shape("a BETWEEN 1", pg()),
        "BETWEEN(a,1,<missing>) !ExpectedKeyword !ExpectedExpression"
    );
}

/// The set operations of a statement: `UNION(1,INTERSECT(2,3))`; a flat run with mixed
/// operators is `UNION|EXCEPT(1,2,3)`.
fn set_shape(text: &str, ctx: DialectCtx) -> String {
    fn go(n: &SyntaxNode) -> String {
        match n.kind() {
            K::SET_OPERATION => {
                let ops: Vec<String> = n
                    .children_with_tokens()
                    .filter_map(|e| e.into_token())
                    .filter(|t| t.kind() == K::WORD)
                    .map(|t| t.text().to_ascii_uppercase())
                    .collect();
                let mut uniq = ops.clone();
                uniq.dedup();
                let label = if uniq.len() == 1 {
                    uniq[0].clone()
                } else {
                    ops.join("|")
                };
                let args: Vec<String> = n.children().map(|c| go(&c)).collect();
                format!("{label}({})", args.join(","))
            }
            K::SELECT_CORE => compact(n).trim_start_matches("SELECT ").to_string(),
            _ => compact(n),
        }
    }
    let p = tolerant(text, ctx);
    assert!(p.errors.is_empty(), "{text}: {:?}", p.errors);
    let stmt = root(&p).first_child().unwrap();
    go(&stmt.first_child().unwrap())
}

#[test]
fn set_operations_are_flat_per_level() {
    let q = "SELECT 1 UNION SELECT 2 INTERSECT SELECT 3 EXCEPT SELECT 4";
    assert_eq!(set_shape(q, pg()), "UNION|EXCEPT(1,INTERSECT(2,3),4)");
    assert_eq!(set_shape(q, mysql()), "UNION|EXCEPT(1,INTERSECT(2,3),4)");
    // SQLite: one level, left to right.
    assert_eq!(set_shape(q, sqlite()), "UNION|INTERSECT|EXCEPT(1,2,3,4)");
    assert_eq!(
        set_shape("SELECT 1 UNION ALL SELECT 2 UNION SELECT 3", pg()),
        "UNION|ALL|UNION(1,2,3)"
    );
}

/// One case per precedence row: (row id, dialect, expression or statement, expected shape).
/// A statement (it starts with `SELECT`) is printed with `set_shape`.
fn cases() -> Vec<(&'static str, DialectCtx, &'static str, &'static str)> {
    let my_pipes = mysql_with(true, false);
    let my_high_not = mysql_with(false, true);
    vec![
        // PostgreSQL.
        ("pg-01", pg(), "-(x).f", "-((x).f)"),
        ("pg-02", pg(), "-x::int", "-(CAST(x,int))"),
        ("pg-03", pg(), "-a[1]", "-(a[1])"),
        ("pg-04", pg(), "-2 ^ 2", "^(-(2),2)"),
        (
            "pg-05",
            pg(),
            "a || b COLLATE \"C\"",
            "||(a,COLLATE(b,\"C\"))",
        ),
        (
            "pg-06",
            pg(),
            "a + b AT TIME ZONE 'UTC'",
            "+(a,b AT TIME ZONE 'UTC')",
        ),
        ("pg-07", pg(), "1 + 2 * 3 ^ 2", "+(1,*(2,^(3,2)))"),
        ("pg-08", pg(), "a * b / c % d + e", "+(*|/|%(a,b,c,d),e)"),
        ("pg-09", pg(), "a - b + c || d", "||(-|+(a,b,c),d)"),
        ("pg-10", pg(), "a @> b + c = d", "=(@>(a,+(b,c)),d)"),
        ("pg-10p", pg(), "@ a + b", "@(+(a,b))"),
        (
            "pg-11b",
            pg(),
            "a || b BETWEEN c AND d",
            "BETWEEN(||(a,b),c,d)",
        ),
        ("pg-11i", pg(), "a + 1 NOT IN (1, 2)", "NOT IN(+(a,1),1,2)"),
        ("pg-11l", pg(), "a = b SIMILAR TO c", "=(a,SIMILAR TO(b,c))"),
        ("pg-12", pg(), "a = b LIKE c", "=(a,LIKE(b,c))"),
        ("pg-13", pg(), "a = b IS NOT NULL", "IS NOT NULL(=(a,b))"),
        ("pg-13n", pg(), "a = b ISNULL", "ISNULL(=(a,b))"),
        ("pg-14", pg(), "NOT a = b AND c", "AND(NOT(=(a,b)),c)"),
        ("pg-15", pg(), "a OR b AND c", "OR(a,AND(b,c))"),
        ("pg-16", pg(), "a AND b OR c OR d", "OR(AND(a,b),c,d)"),
        (
            "pg-set-1",
            pg(),
            "SELECT 1 UNION SELECT 2 INTERSECT SELECT 3",
            "UNION(1,INTERSECT(2,3))",
        ),
        (
            "pg-set-2",
            pg(),
            "SELECT 1 EXCEPT SELECT 2 UNION SELECT 3",
            "EXCEPT|UNION(1,2,3)",
        ),
        // MySQL / MariaDB.
        (
            "my-01",
            mysql(),
            "d + INTERVAL 1 DAY",
            "+(d,INTERVAL 1 DAY)",
        ),
        ("my-02b", mysql(), "BINARY a = b", "=(BINARY(a),b)"),
        (
            "my-02c",
            mysql(),
            "-a COLLATE utf8mb4_bin",
            "-(COLLATE(a,utf8mb4_bin))",
        ),
        ("my-03", mysql(), "!a = b", "=(!(a),b)"),
        (
            "my-03n",
            my_high_not,
            "NOT a BETWEEN b AND c",
            "BETWEEN(NOT(a),b,c)",
        ),
        ("my-04", mysql(), "-a ^ b", "^(-(a),b)"),
        ("my-04c", my_pipes, "a || b ^ c", "^(||(a,b),c)"),
        ("my-05", mysql(), "a * b ^ c", "*(a,^(b,c))"),
        ("my-06", mysql(), "a + b DIV c MOD d", "+(a,DIV|MOD(b,c,d))"),
        ("my-07", mysql(), "a << b - c + d", "<<(a,-|+(b,c,d))"),
        ("my-08", mysql(), "a & b << c", "&(a,<<(b,c))"),
        ("my-09", mysql(), "a | b & c", "|(a,&(b,c))"),
        ("my-10", mysql(), "a = b | c", "=(a,|(b,c))"),
        // ## m5-t04b-fr1 (review I2): the predicate tier binds tighter than `=`.
        ("my-10i", mysql(), "2 = 2 IN (1, 2)", "=(2,IN(2,1,2))"),
        (
            "my-10b",
            mysql(),
            "a = b BETWEEN c AND d",
            "=(a,BETWEEN(b,c,d))",
        ),
        ("my-10l", mysql(), "a = b LIKE c", "=(a,LIKE(b,c))"),
        (
            "my-10r",
            mysql(),
            "a = b NOT REGEXP c",
            "=(a,NOT REGEXP(b,c))",
        ),
        (
            "my-10m",
            mysql(),
            "a <=> b MEMBER OF ('[1]')",
            "<=>(a,MEMBER OF(b,('[1]')))",
        ),
        (
            "my-11",
            mysql(),
            "a = b <=> c AND d SOUNDS LIKE e",
            "AND(=|<=>(a,b,c),SOUNDS LIKE(d,e))",
        ),
        ("my-11s", mysql(), "a = b IS NULL", "IS NULL(=(a,b))"),
        (
            "my-13",
            mysql(),
            "NOT a BETWEEN b AND c",
            "NOT(BETWEEN(a,b,c))",
        ),
        (
            "my-14",
            mysql(),
            "a XOR b AND c && d",
            "XOR(a,AND|&&(b,c,d))",
        ),
        ("my-15", mysql(), "a OR b XOR c", "OR(a,XOR(b,c))"),
        ("my-16", mysql(), "a OR b AND c", "OR(a,AND(b,c))"),
        ("my-16p", mysql(), "a || b && c", "||(a,&&(b,c))"),
        (
            "my-17",
            mysql(),
            "@a := @b := 1 OR 0",
            ":=(@a,:=(@b,OR(1,0)))",
        ),
        (
            "my-set-1",
            mysql(),
            "SELECT 1 UNION SELECT 2 INTERSECT SELECT 3",
            "UNION(1,INTERSECT(2,3))",
        ),
        (
            "my-set-2",
            mysql(),
            "SELECT 1 UNION SELECT 2 EXCEPT SELECT 3",
            "UNION|EXCEPT(1,2,3)",
        ),
        // SQLite.
        ("sq-01", sqlite(), "-a || ~b", "||(-(a),~(b))"),
        (
            "sq-02",
            sqlite(),
            "a || b COLLATE nocase",
            "||(a,COLLATE(b,nocase))",
        ),
        ("sq-03", sqlite(), "a || b * c -> d", "*(||(a,b),->(c,d))"),
        ("sq-04", sqlite(), "a * b + c", "+(*(a,b),c)"),
        ("sq-05", sqlite(), "a + b << c", "<<(+(a,b),c)"),
        ("sq-06", sqlite(), "a & b | c < d", "<(&||(a,b,c),d)"),
        (
            "sq-07",
            sqlite(),
            "a LIKE b ESCAPE c AND d",
            "AND(LIKE(a,b,ESCAPE c),d)",
        ),
        ("sq-08", sqlite(), "a < b = c", "=(<(a,b),c)"),
        ("sq-09", sqlite(), "a = b == c != d", "=|==|!=(a,b,c,d)"),
        ("sq-09s", sqlite(), "a IS b = c", "=(IS(a,b),c)"),
        ("sq-09i", sqlite(), "a IN (1) = b", "=(IN(a,1),b)"),
        ("sq-09l", sqlite(), "a NOT GLOB b = c", "=(NOT GLOB(a,b),c)"),
        (
            "sq-09b",
            sqlite(),
            "a BETWEEN 1 AND 2 = c",
            "=(BETWEEN(a,1,2),c)",
        ),
        ("sq-09n", sqlite(), "a NOTNULL = b", "=(NOTNULL(a),b)"),
        ("sq-10", sqlite(), "NOT a = b AND c", "AND(NOT(=(a,b)),c)"),
        ("sq-11", sqlite(), "a OR b AND c", "OR(a,AND(b,c))"),
        ("sq-12", sqlite(), "a AND b OR c", "OR(AND(a,b),c)"),
        (
            "sq-set-1",
            sqlite(),
            "SELECT 1 UNION SELECT 2 INTERSECT SELECT 3",
            "UNION|INTERSECT(1,2,3)",
        ),
    ]
}

#[test]
fn every_precedence_row_has_a_test() {
    let cases = cases();
    for (id, ctx, text, want) in &cases {
        let got = if text.starts_with("SELECT") {
            set_shape(text, *ctx)
        } else {
            shape(text, *ctx)
        };
        assert_eq!(got, *want, "{id}: {text}");
    }
    // Every row of every table has a case, and every case names a row.
    let mut ids = BTreeSet::new();
    for d in [pg(), mysql(), sqlite()] {
        let t = prec_table(d.id).unwrap();
        ids.extend(t.rows.iter().map(|r| r.id.clone()));
        ids.extend(t.set_ops.iter().map(|r| r.id.clone()));
    }
    let tested: BTreeSet<String> = cases.iter().map(|c| c.0.to_string()).collect();
    assert_eq!(ids, tested);
}

#[test]
fn every_row_spelling_parses_in_its_position() {
    // Each spelling of each binary row reads as a BIN_EXPR whose operator is that spelling.
    for d in [pg(), mysql(), mysql_with(true, false), sqlite()] {
        let t = prec_table(d.id).unwrap();
        for r in t.rows(d.modes) {
            if r.form != sql_dialect::prec::Form::Binary {
                continue;
            }
            for op in &r.ops {
                if op == sql_dialect::prec::OTHER {
                    continue;
                }
                // ## m5-t15 (named exception): MySQL assigns only to a `@variable` and takes
                // `MEMBER OF`'s operand in parentheses (the server's grammar).
                let mysql = d.id == sql_dialect::DialectId::MySql;
                let (lhs, rhs) = match op.as_str() {
                    ":=" if mysql => ("@a", "b"),
                    "MEMBER OF" if mysql => ("a", "(b)"),
                    _ => ("a", "b"),
                };
                let text = format!("{lhs} {op} {rhs}");
                let p = tolerant(&format!("SELECT {text}"), d);
                assert!(p.errors.is_empty(), "{:?} {text}: {:?}", d.id, p.errors);
                let e = target_expr(&p);
                assert_eq!(e.kind(), K::BIN_EXPR, "{:?} {text}", d.id);
                assert_eq!(sexpr(&e), format!("{op}({lhs},{rhs})"), "{:?}", d.id);
            }
        }
    }
}

#[test]
fn quantified_comparisons_and_subqueries() {
    assert_eq!(shape("a = ANY (SELECT 1) AND b", pg()), "AND(= QUANT(a),b)");
    assert_eq!(shape("a > ALL (SELECT b FROM t)", mysql()), "> QUANT(a)");
    // MySQL's quantifier needs a subquery; `ANY (1)` is a call to `any`.
    assert_eq!(shape("a = ANY (1)", mysql()), "=(a,ANY (1))");
    // SQLite has no quantified comparison.
    assert_eq!(shape("a = ANY (1)", sqlite()), "=(a,ANY (1))");
    assert_eq!(
        shape("EXISTS (SELECT 1) OR x", pg()),
        "OR(EXISTS (SELECT 1),x)"
    );
}

#[test]
fn non_associative_levels_report_their_second_operator() {
    for (text, bad) in [
        ("a LIKE b LIKE c", true),
        ("a BETWEEN 1 AND 2 BETWEEN 3 AND 4", true),
        ("a IS DISTINCT FROM b IS NULL", true),
        // `IN (…)` and `IS NULL` end with a closed part: no conflict (gram.y).
        ("a IN (1) IN (2)", false),
        ("a IS NULL IS NULL", false),
        ("a < b AND b < c", false),
    ] {
        let p = tolerant(&format!("SELECT {text}"), pg());
        assert_eq!(
            has_error(&p, E::NonAssocChain),
            bad,
            "{text}: {:?}",
            p.errors
        );
    }
    // MySQL and SQLite comparisons associate.
    for ctx in [mysql(), sqlite()] {
        assert_eq!(shape("a < b < c", ctx), "<(a,b,c)");
    }
}

#[test]
fn prefix_operators_and_unary_minus() {
    assert_eq!(shape("a - -b", pg()), "-(a,-(b))");
    assert_eq!(shape("NOT NOT a", pg()), "NOT(NOT(a))");
    assert_eq!(
        shape("NOT EXISTS (SELECT 1)", pg()),
        "NOT(EXISTS (SELECT 1))"
    );
    // A lone operator word with no operand is a missing slot, not a name.
    assert_eq!(shape("-", pg()), "-(<missing>) !ExpectedExpression");
}

/// Review I2 (## m5-t04b-fr1): MySQL's grammar builds `bool_pri` (comparisons, `IS NULL`) over
/// `predicate` (`IN`, `BETWEEN`, `LIKE`, `REGEXP`/`RLIKE`, `MEMBER OF`, `SOUNDS LIKE`) over
/// `bit_expr`. Conformance carry C-P1 (Task 37): `SELECT 2 = 2 IN (1, 2)` returns 0 on the
/// server.
#[test]
fn mysql_predicates_bind_tighter_than_comparisons() {
    for ctx in [mysql(), mariadb()] {
        for (expr, want) in [
            ("2 = 2 IN (1, 2)", "=(2,IN(2,1,2))"),
            ("a = b LIKE c", "=(a,LIKE(b,c))"),
            ("a = b BETWEEN c AND d", "=(a,BETWEEN(b,c,d))"),
            ("a BETWEEN b AND c = d", "=(BETWEEN(a,b,c),d)"),
            ("a = b REGEXP c", "=(a,REGEXP(b,c))"),
            ("a <=> b MEMBER OF ('[1]')", "<=>(a,MEMBER OF(b,('[1]')))"),
            ("a = b SOUNDS LIKE c", "=(a,SOUNDS LIKE(b,c))"),
            // BETWEEN's first operand is a bit_expr, its second a predicate (right-recursive).
            ("a BETWEEN b | c AND d", "BETWEEN(a,|(b,c),d)"),
            ("a BETWEEN b AND c LIKE d", "BETWEEN(a,b,LIKE(c,d))"),
            (
                "a BETWEEN 1 AND 2 BETWEEN 3 AND 4",
                "BETWEEN(a,1,BETWEEN(2,3,4))",
            ),
            // LIKE's right operand is a simple_expr: no bit operator.
            ("a LIKE b ESCAPE c AND d", "AND(LIKE(a,b,ESCAPE c),d)"),
            ("a LIKE -b", "LIKE(a,-(b))"),
        ] {
            // ## m5-t15 (named exception): MariaDB has no `MEMBER OF` (an error there).
            if expr.contains("MEMBER OF") && ctx.id == sql_dialect::DialectId::MariaDb {
                assert!(shape(expr, ctx).ends_with("!UnsupportedFeature"), "{expr}");
                continue;
            }
            assert_eq!(shape(expr, ctx), want, "{:?} {expr}", ctx.id);
        }
        // What the server's grammar has no place for is an error (Strict rejects it).
        for bad in [
            "a IN (1) IN (2)",
            "a LIKE b LIKE c",
            "a LIKE b + c",
            "a BETWEEN b = c AND d",
            "a REGEXP b IN (1)",
        ] {
            let p = tolerant(&format!("SELECT {bad}"), ctx);
            assert!(!p.errors.is_empty(), "{:?} {bad}", ctx.id);
            assert!(validate_strict(&strict(&format!("SELECT {bad}"), ctx), &ctx).is_err());
        }
    }
    // PostgreSQL keeps its own levels: LIKE and IN bind tighter than `=` there too, while
    // `a IN (1) IN (2)` is valid (the rule ends with a closed part).
    assert_eq!(shape("a = b LIKE c", pg()), "=(a,LIKE(b,c))");
    assert_eq!(shape("a IN (1) IN (2)", pg()), "IN(IN(a,1),2)");
}

/// Review M1 (## m5-t04b-fr1): statement and clause keywords are never function names, a
/// reserved word names a function only where the dialect has one, and `ROW(…)` is a row
/// constructor on PostgreSQL and MySQL.
#[test]
fn reserved_words_as_function_names() {
    for (text, ctx) in [
        ("SELECT SELECT(1)", pg()),
        ("SELECT INTO(1)", mysql()),
        ("SELECT * FROM t WHERE LATERAL(1)", pg()),
        ("SELECT DELETE(1)", mysql()),
        ("SELECT FROM(1)", sqlite()),
        ("SELECT any(1)", pg()),
    ] {
        let p = tolerant(text, ctx);
        assert!(!p.errors.is_empty(), "{:?} {text}", ctx.id);
        assert!(
            validate_strict(&strict(text, ctx), &ctx).is_err(),
            "{:?} {text}",
            ctx.id
        );
    }
    for (text, ctx) in [
        (
            "SELECT left(a, 1), right(a, 1), replace(a, 'x', 'y') FROM t",
            pg(),
        ),
        ("SELECT current_timestamp(3)", pg()),
        (
            "SELECT IF(a, 1, 2), INSERT('abc', 1, 1, 'x'), MOD(a, 2), LEFT(a, 1) FROM t",
            mysql(),
        ),
        ("SELECT replace(a, 'x', 'y') FROM t", sqlite()),
    ] {
        let p = strict(text, ctx);
        assert_eq!(
            validate_strict(&p, &ctx),
            Ok(sql_syntax::StmtKind::Select),
            "{:?} {text}",
            ctx.id
        );
    }
    for ctx in [pg(), mysql()] {
        let p = tolerant("SELECT ROW(1, 2) = ROW(a, b) FROM t", ctx);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(sexpr(&target_expr(&p)), "=(ROW(1,2),ROW(a,b))");
        assert!(validate_strict(&strict("SELECT ROW(1, 2)", ctx), &ctx).is_ok());
    }
}
