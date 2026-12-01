//! The opus hostile review of M5 Task 4b (`41d1ffde`), adopted in fix round 1 (## m5-t04b-fr1;
//! the `slices` shape takes a space after `:`, which PG would lex as a `:a` psql variable)
//! with two expectations changed: PostgreSQL's `#` is an operator (bitwise XOR), so `a = 1 # x`
//! is one expression there; and a line comment followed by a lone `\r` is rejected on every
//! dialect (review M2: only a line feed ends a comment for every lexer).

#[path = "support/core.rs"]
mod core;

use core::*;
use sql_parser::limits::{MAX_TREE_DEPTH, STACK_BUDGET, last_parse_stack};
use sql_parser::parser::last_parse_events;
use sql_parser::pool::{PARSER_STACK_BYTES, ParsePool};
use sql_parser::{
    Fragment, LimitKind, Limits, ParseMode, parse_statement, validate_fragment, validate_strict,
};
use sql_syntax::SyntaxKind as K;
use sql_syntax::ast::{AstNode, BinExpr};

fn strict_ok(text: &str, ctx: sql_dialect::DialectCtx) -> bool {
    let s = strict(text, ctx);
    validate_strict(&s, &ctx).is_ok()
}

fn frag_ok(text: &str, f: Fragment, ctx: sql_dialect::DialectCtx) -> bool {
    let p = fragment(text, f, ctx, ParseMode::Strict);
    validate_fragment(&p, f, &ctx).is_ok()
}

/// (1) Strict acceptance probes: print what Strict accepts (the reviewer reads the output).
#[test]
fn h1_strict_acceptance_probes() {
    let cases: Vec<(&str, sql_dialect::DialectCtx)> = vec![
        // MySQL `--` without a space is minus minus, never a comment.
        ("SELECT 1 --1; DELETE FROM t", mysql()),
        ("SELECT 1 --1\n; DELETE FROM t", mysql()),
        ("SELECT 1 --\x01; DELETE FROM t", mysql()),
        ("SELECT 1 # ; DELETE FROM t", pg()),
        ("SELECT 1 # x\n FROM t", mysql()),
        ("SELECT 1 /* /* */ ; DELETE FROM t; */", pg()),
        ("SELECT 1 /* /* */ ; DELETE FROM t; */", mysql()),
        ("SELECT 1 /*M! , (SELECT 1) */ FROM t", mariadb()),
        ("SELECT 1 /*M! , (SELECT 1) */ FROM t", mysql()),
        ("SELECT 'a\\'; DELETE FROM t; -- '", mysql()),
        ("SELECT 'a\\'; DELETE FROM t; -- '", pg()),
        ("SELECT 1 -- x\r; DELETE FROM t", pg()),
        ("SELECT 1 -- x\r; DELETE FROM t", mysql()),
        ("SELECT 1 -- x\r; DELETE FROM t", sqlite()),
        // Reserved words read as function names.
        ("SELECT DELETE(1)", pg()),
        ("SELECT SELECT(1)", pg()),
        ("SELECT INSERT('abc', 1, 1, 'x')", mysql()),
        ("SELECT ROW(1, 2)", pg()),
        ("SELECT ARRAY(SELECT 1)", pg()),
        ("SELECT INTO(1)", mysql()),
        ("SELECT * FROM t WHERE LATERAL(1)", pg()),
        // Side effects inside a Select (carried to Task 26).
        ("SELECT @a := 1", mysql()),
        ("SELECT /*+ SET_VAR(foreign_key_checks=0) */ 1", mysql()),
        (
            "DELETE /*+ SET_VAR(foreign_key_checks=OFF) */ FROM p WHERE id = 1",
            mysql(),
        ),
        ("SELECT nextval('s')", pg()),
        ("SELECT NEXT VALUE FOR s", mariadb()),
        // Clauses that change what a SELECT does.
        ("SELECT a FROM t INTO @x", mysql()),
        ("SELECT a FROM t LOCK IN SHARE MODE", mysql()),
        ("SELECT a FROM t PROCEDURE ANALYSE()", mysql()),
        ("SELECT * FROM t FOR NO KEY UPDATE", pg()),
        ("SELECT * FROM t WINDOW w AS ()", sqlite()),
        ("SELECT * FROM pg_sleep(10)", pg()),
        ("TABLE t", pg()),
        ("(SELECT 1) UNION (SELECT 2)", mysql()),
        ("SELECT 1 UNION (DELETE FROM t)", pg()),
        ("INSERT INTO t (SELECT 1)", pg()),
        (
            "INSERT INTO t SELECT * FROM u JOIN v ON conflict DO NOTHING",
            pg(),
        ),
        ("UPDATE LOW_PRIORITY t SET a = 1", mysql()),
        ("UPDATE t SET a = 1 AND b = 2 WHERE id = 1", mysql()),
        ("DELETE QUICK FROM t", mysql()),
        ("DELETE FROM t AS x WHERE x.a = 1", pg()),
        ("DELETE FROM t x", sqlite()),
        ("SELECT a FROM t sample", sqlite()),
        ("SELECT a over FROM t", sqlite()),
        ("SELECT a FROM t window", sqlite()),
        ("SELECT 1 x FROM t returning", mariadb()),
        ("SELECT a FROM t1 STRAIGHT_JOIN t2", mysql()),
        ("SELECT a FROM t1 STRAIGHT_JOIN t2", mariadb()),
        ("SELECT 1 FROM dual", mysql()),
        ("SELECT a FROM t WHERE a = ANY (SELECT 1)", mysql()),
        ("SELECT a FROM t WHERE a = ANY (1)", mysql()),
        ("SELECT a FROM t WHERE a = ANY (ARRAY[1])", pg()),
        ("SELECT a FROM t WHERE a = SOME (b)", pg()),
        ("SELECT 'a' 'b'", mysql()),
        ("SELECT 'a'\n'b'", pg()),
        ("SELECT x FROM t WHERE a IS DOCUMENT", pg()),
        ("SELECT a AT LOCAL", pg()),
        ("SELECT 1 OPERATOR(pg_catalog.+) 2", pg()),
        ("SELECT a MOD b", mysql()),
        ("SELECT a COLLATE \"C\" COLLATE \"C\"", pg()),
        ("SELECT (x).a.b FROM t", pg()),
        ("SELECT a[1][2:3] FROM t", pg()),
        ("SELECT CAST(a AS int)::text::int", pg()),
    ];
    for (text, ctx) in cases {
        println!(
            "HOSTILE-STRICT {:?} accepted={} {:?}",
            ctx.id,
            strict_ok(text, ctx),
            text
        );
    }
    // Hard asserts: a hidden second statement is never one Select.
    for (text, ctx) in [
        ("SELECT 1 --1; DELETE FROM t", mysql()),
        ("SELECT 1 /* /* */ ; DELETE FROM t; */", mysql()),
        ("SELECT 1 -- x\r; DELETE FROM t", pg()),
        ("SELECT 1 # ; DELETE FROM t", pg()),
        ("SELECT 1 /*M! , (SELECT 1) */ FROM t", mariadb()),
        ("SELECT 1 UNION (DELETE FROM t)", pg()),
    ] {
        assert!(!strict_ok(text, ctx), "{:?} {text:?}", ctx.id);
    }
}

/// (1) MySQL's grammar layers `predicate` (IN, BETWEEN, LIKE, REGEXP, MEMBER OF, SOUNDS LIKE)
/// under `bool_pri` (comparisons, IS NULL): a predicate binds tighter than `=`. The table puts
/// them on one left-associative level (BETWEEN below), so these trees differ from the server's.
#[test]
fn h1_mysql_predicate_layering() {
    for (expr, server) in [
        ("2 = 2 IN (1, 2)", "=(2,IN(2,1,2))"),
        ("a = b LIKE c", "=(a,LIKE(b,c))"),
        ("a = b BETWEEN c AND d", "=(a,BETWEEN(b,c,d))"),
        ("a BETWEEN b AND c = d", "=(BETWEEN(a,b,c),d)"),
        ("a = b REGEXP c", "=(a,REGEXP(b,c))"),
        ("a <=> b MEMBER OF ('[1]')", "<=>(a,MEMBER OF(b,('[1]')))"),
    ] {
        let ours = shape(expr, mysql());
        let accepted = strict_ok(&format!("SELECT {expr}"), mysql());
        println!(
            "HOSTILE-MYSQL-PREC {expr:?} ours={ours} server={server} strict_accepts={accepted}"
        );
    }
}

/// (2) Fragments: smuggling attempts.
#[test]
fn h2_fragments() {
    let e = Fragment::Expr;
    let s = Fragment::SortList;
    let cases: Vec<(&str, Fragment, sql_dialect::DialectCtx, bool)> = vec![
        ("a = 1 -- x", e, pg(), false),
        ("a = 1 # x", e, mysql(), false),
        ("a = 1 # x", e, pg(), true),
        ("a = 1 /* x", e, sqlite(), false),
        ("a = 1 /*/", e, sqlite(), false),
        ("a = 1 /* x */", e, sqlite(), true),
        ("a = 1 /*! OR 1 = 1 */", e, mysql(), false),
        ("a = 1 /*M! OR 1 = 1 */", e, mariadb(), false),
        ("a = 1 /*M! OR 1 = 1 */", e, mysql(), true),
        ("a = 1 /*+ x */", e, mysql(), true),
        ("a = 1 /*+ x", e, mysql(), false),
        ("a = 1 -- x\r", e, mysql(), false),
        ("a = 1 -- x\r", e, sqlite(), false),
        ("a = 1 -- x\r", e, pg(), false),
        ("a = 1 -- x\n", e, pg(), true),
        ("a = 1 --", e, mysql(), false),
        ("a = 1 --1", e, mysql(), true),
        ("a = '\\'' OR 1 = 1 -- '", e, mysql(), false),
        ("a = $$x$$", e, pg(), true),
        ("a = $$x", e, pg(), false),
        ("a = $x$ $$ ; $x$", e, pg(), true),
        ("\"a;b\" = 1", e, pg(), true),
        ("`a;b` = 1", e, mysql(), true),
        ("a = 1) OR (1 = 1", e, pg(), false),
        ("a = 1 UNION SELECT 1", e, pg(), false),
        ("a = 1 LIMIT 1", e, pg(), false),
        ("a = 1;", e, pg(), false),
        ("a = 1 ;", e, mysql(), false),
        ("(SELECT 1); DELETE FROM t", e, pg(), false),
        ("a IN (SELECT 1 UNION SELECT 2)", e, pg(), true),
        ("a = (DELETE FROM t RETURNING 1)", e, pg(), false),
        (
            "a = (WITH x AS (DELETE FROM t RETURNING 1) SELECT 1)",
            e,
            pg(),
            false,
        ),
        ("", e, pg(), false),
        ("-- only", e, pg(), false),
        ("a DESC, b", s, pg(), true),
        ("a; DELETE FROM t", s, pg(), false),
        ("a LIMIT 1", s, mysql(), false),
        ("a, (SELECT 1)", s, sqlite(), true),
        ("a DESC NULLS FIRST", s, mysql(), false),
        ("a = 1", s, pg(), true),
    ];
    let mut bad = Vec::new();
    for (text, f, ctx, want) in cases {
        let got = frag_ok(text, f, ctx);
        println!("HOSTILE-FRAG {:?} {f:?} accepted={got} {text:?}", ctx.id);
        if got != want {
            bad.push(format!("{:?} {f:?} {text:?}: accepted={got}", ctx.id));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// (3) Nested shapes the implementer's list does not hold: each is `TooDeep` from the depth
/// guard, never the stack guard, the tree under the cap, lossless; Strict rejects.
#[test]
fn h3_more_nested_shapes_count_depth() {
    let n = 10_000;
    let shapes: Vec<(&str, sql_dialect::DialectCtx, String)> = vec![
        (
            "BETWEEN operand",
            pg(),
            format!("SELECT {}1", "a BETWEEN (".repeat(n)),
        ),
        (
            "BETWEEN 2nd",
            pg(),
            format!("SELECT {}1", "a BETWEEN 1 AND (".repeat(n)),
        ),
        ("LIKE", pg(), format!("SELECT {}1", "a LIKE (".repeat(n))),
        (
            "ESCAPE",
            pg(),
            format!("SELECT {}1", "a LIKE b ESCAPE (".repeat(n)),
        ),
        (
            "IS DISTINCT",
            pg(),
            format!("SELECT {}1", "a IS DISTINCT FROM (".repeat(n)),
        ),
        (
            "SQLite IS expr",
            sqlite(),
            format!("SELECT {}1", "a IS (".repeat(n)),
        ),
        (
            "AT TIME ZONE",
            pg(),
            format!("SELECT {}1", "a AT TIME ZONE (".repeat(n)),
        ),
        (
            "MySQL BINARY",
            mysql(),
            format!("SELECT {}1", "BINARY ".repeat(n)),
        ),
        ("MySQL ~", mysql(), format!("SELECT {}1", "~ ".repeat(n))),
        (
            "set ops in parens",
            pg(),
            format!("{}SELECT 1", "SELECT 1 UNION (".repeat(n)),
        ),
        (
            "set ops in parens MySQL",
            mysql(),
            format!("{}SELECT 1", "SELECT 1 INTERSECT (".repeat(n)),
        ),
        (
            "paren joins",
            pg(),
            format!("SELECT * FROM {}t", "(t JOIN ".repeat(n)),
        ),
        (
            "join ON subq",
            pg(),
            format!(
                "SELECT * FROM {}1",
                "a JOIN b ON (SELECT * FROM a JOIN b ON ".repeat(n)
            ),
        ),
        (
            "CASE value",
            pg(),
            format!("SELECT {}1", "CASE x WHEN (".repeat(n)),
        ),
        (
            "CASE THEN",
            pg(),
            format!("SELECT {}1", "CASE WHEN 1 THEN ".repeat(n)),
        ),
        (
            "CASE ELSE",
            pg(),
            format!("SELECT {}1", "CASE WHEN 1 THEN 1 ELSE ".repeat(n)),
        ),
        (
            "field",
            pg(),
            format!("SELECT {}x{}", "(".repeat(n), ").a".repeat(n)),
        ),
        ("rows", pg(), format!("SELECT {}1", "(1, ".repeat(n))),
        (
            "IN subquery",
            pg(),
            format!("SELECT {}1", "a IN (SELECT ".repeat(n)),
        ),
        (
            "ALL",
            mysql(),
            format!("SELECT {}1", "a > ALL (SELECT ".repeat(n)),
        ),
        (
            "ORDER BY",
            pg(),
            format!("SELECT 1 ORDER BY {}1", "(".repeat(n)),
        ),
        (
            "GROUP BY",
            pg(),
            format!("SELECT 1 GROUP BY {}1", "(".repeat(n)),
        ),
        (
            "HAVING",
            sqlite(),
            format!("SELECT 1 HAVING {}1", "(".repeat(n)),
        ),
        (
            "LIMIT",
            mysql(),
            format!("SELECT 1 LIMIT {}1", "(".repeat(n)),
        ),
        (
            "OFFSET",
            pg(),
            format!("SELECT 1 OFFSET {}1", "(".repeat(n)),
        ),
        (
            "UPDATE SET",
            pg(),
            format!("UPDATE t SET a = {}1", "(".repeat(n)),
        ),
        (
            "DELETE WHERE",
            sqlite(),
            format!("DELETE FROM t WHERE {}1", "(".repeat(n)),
        ),
        (
            "INSERT SELECT",
            mysql(),
            format!("INSERT INTO t {}SELECT 1", "(".repeat(n)),
        ),
        (
            "cast modifiers",
            pg(),
            format!("SELECT {}1", "CAST(1 AS numeric(".repeat(n)),
        ),
        (
            "interval in interval",
            mysql(),
            format!("SELECT {}1 DAY", "INTERVAL (".repeat(n)),
        ),
        // Fix round 1: `1:a` lexes `:a` as a psql variable; a space keeps the `:` an operator.
        ("slices", pg(), format!("SELECT {}1", "a[1 : ".repeat(n))),
        (
            "NOT LIKE",
            sqlite(),
            format!("SELECT {}1", "a NOT LIKE (".repeat(n)),
        ),
        (
            "collate in parens",
            pg(),
            format!("SELECT {}1", "(a COLLATE c || ".repeat(n)),
        ),
        (
            "MySQL := in parens",
            mysql(),
            format!("SELECT {}1", "(@a := ".repeat(n)),
        ),
        (
            "count(DISTINCT",
            pg(),
            format!("SELECT {}1", "count(DISTINCT ".repeat(n)),
        ),
        (
            "call star args",
            pg(),
            format!("SELECT {}1", "f(t.*, ".repeat(n)),
        ),
    ];
    let mut bad = Vec::new();
    for (what, ctx, text) in shapes {
        let t = text.clone();
        let (p, used) = big(move || {
            let p = parse_statement(&t, &ctx, ParseMode::Tolerant, Limits::EDITOR);
            (p, last_parse_stack().bytes())
        });
        let root_error = root(&p).children().any(|c| c.kind() == K::ERROR);
        let td = tree_depth(&p);
        let lossless = root(&p).text() == text.as_str();
        let s = parse_on(&text, ctx, ParseMode::Strict, Limits::STRICT);
        let strict_rejects = validate_strict(&s, &ctx).is_err();
        println!(
            "HOSTILE-DEPTH {what}: limits={:?} stack={used} root_error={root_error} tree_depth={td} lossless={lossless} strict_rejects={strict_rejects}",
            p.limits_hit
        );
        if p.limits_hit != Some(LimitKind::TooDeep)
            || used >= STACK_BUDGET / 2
            || td > MAX_TREE_DEPTH
            || !lossless
            || !strict_rejects
        {
            bad.push(what);
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// (3) The heaviest Pratt ladder per nesting level (every special form whose operand is an
/// expression, no prefix operator to spend a nest on, a subquery around each level) at exactly
/// `Limits::EDITOR.max_depth`: must not reach the stack guard (no root-level ERROR) and must
/// fit half the parser stack (R-M5-25).
#[test]
fn h3_heavy_ladder_at_max_depth() {
    let pool = ParsePool::new(1);
    let max = Limits::EDITOR.max_depth as usize;
    let ladders: Vec<(&str, sql_dialect::DialectCtx, &str, &str)> = vec![
        (
            "pg",
            pg(),
            "(SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            " LIMIT 1)",
        ),
        (
            "pg-no-subquery",
            pg(),
            "(a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            ")",
        ),
        (
            "mysql",
            mysql(),
            "(SELECT 1 FROM t WHERE a OR b XOR c AND d BETWEEN e AND f LIKE g | h & i << j + k * l ^ ",
            " LIMIT 1)",
        ),
        (
            "mysql-pipes",
            mysql_with(true, false),
            "(SELECT 1 FROM t WHERE a OR b XOR c AND d BETWEEN e AND f LIKE g | h & i << j + k * l ^ m || ",
            " LIMIT 1)",
        ),
        (
            "sqlite",
            sqlite(),
            "(SELECT 1 FROM t WHERE a OR b AND c = d < e & f + g * h || ",
            " LIMIT 1)",
        ),
        (
            "set-ops",
            pg(),
            "(SELECT 1 UNION SELECT 1 INTERSECT SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            " LIMIT 1)",
        ),
    ];
    let mut bad = Vec::new();
    for (name, ctx, open, close) in ladders {
        let text = format!("SELECT {}1{}", open.repeat(max), close.repeat(max));
        let (aborted, limits, used, deepest_from_job) = pool
            .run(move || {
                let entry = {
                    let x = 0u8;
                    std::hint::black_box(&raw const x).addr()
                };
                let p = parse_statement(&text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
                let s = last_parse_stack();
                (
                    root(&p).children().any(|c| c.kind() == K::ERROR),
                    p.limits_hit,
                    s.bytes(),
                    entry - s.deepest,
                )
            })
            .unwrap();
        println!(
            "HOSTILE-LADDER {name}: aborted_by_stack_guard={aborted} limits={limits:?} stack_bytes={used} from_job={deepest_from_job} half_stack={} budget={STACK_BUDGET}",
            PARSER_STACK_BYTES / 2
        );
        if aborted || deepest_from_job > PARSER_STACK_BYTES / 2 {
            bad.push(name);
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// (4) Flat chains: levels split correctly, operands/operators in source order.
#[test]
fn h4_flat_chains() {
    let check = |text: &str, ctx: sql_dialect::DialectCtx, ops: &[&str], operands: &[&str]| {
        let p = tolerant(&format!("SELECT {text}"), ctx);
        assert!(p.errors.is_empty(), "{text}: {:?}", p.errors);
        let e = BinExpr::cast(target_expr(&p)).unwrap_or_else(|| panic!("{text}"));
        let o: Vec<String> = e.operators().map(|o| compact(o.syntax())).collect();
        let a: Vec<String> = e.operands().map(|o| compact(o.syntax())).collect();
        assert_eq!(o, ops, "{text}");
        assert_eq!(a, operands, "{text}");
    };
    check("a - b + c", pg(), &["-", "+"], &["a", "b", "c"]);
    check("a * b + c", pg(), &["+"], &["a * b", "c"]);
    check(
        "a + b * c - d / e + f",
        pg(),
        &["+", "-", "+"],
        &["a", "b * c", "d / e", "f"],
    );
    check(
        "a || b @> c ->> d",
        pg(),
        &["||", "@>", "->>"],
        &["a", "b", "c", "d"],
    );
    check(
        "a DIV b MOD c * d % e",
        mysql(),
        &["DIV", "MOD", "*", "%"],
        &["a", "b", "c", "d", "e"],
    );
    check(
        "a || b -> c ->> d",
        sqlite(),
        &["||", "->", "->>"],
        &["a", "b", "c", "d"],
    );
    check("a = b = c", mysql(), &["=", "="], &["a", "b", "c"]);
    check(
        "a & b | c << d",
        sqlite(),
        &["&", "|", "<<"],
        &["a", "b", "c", "d"],
    );
    check("a + -b - c", pg(), &["+", "-"], &["a", "-b", "c"]);
    check("a ^ b ^ c", pg(), &["^", "^"], &["a", "b", "c"]);
    check(
        "a OR b AND c OR d",
        pg(),
        &["OR", "OR"],
        &["a", "b AND c", "d"],
    );
    check("a AND b && c", mysql(), &["AND", "&&"], &["a", "b", "c"]);
    check("a || b OR c", mysql(), &["||", "OR"], &["a", "b", "c"]);
    // PG `^` is left-associative: (2 ^ 3) ^ 2.
    assert_eq!(shape("2 ^ 3 ^ 2", pg()), "^(2,3,2)");
    // A quantified comparison ends a run.
    let p = tolerant("SELECT a = b = ANY (SELECT 1)", mysql());
    println!("HOSTILE-CHAIN quantified: {}", sexpr(&target_expr(&p)));
    // Nonassoc in a flat run is an error on PG.
    assert!(has_error(
        &tolerant("SELECT a = b = c", pg()),
        sql_parser::ParseErrorCode::NonAssocChain
    ));
}

/// (6) Lookahead windows stay linear: doubling the input roughly doubles the time.
#[test]
fn h6_lookahead_linearity() {
    use std::time::Instant;
    type MakeText = Box<dyn Fn(usize) -> String + Send>;
    let shapes: Vec<(&str, sql_dialect::DialectCtx, MakeText)> = vec![
        (
            "long names",
            pg(),
            Box::new(|n| format!("SELECT {}a", "a.".repeat(n))),
        ),
        (
            "33-part calls",
            pg(),
            Box::new(|n| {
                format!(
                    "SELECT {}1",
                    format!("{}f(1) + ", "a.".repeat(31)).repeat(n / 32)
                )
            }),
        ),
        (
            "33-part names then paren",
            pg(),
            Box::new(|n| {
                format!(
                    "SELECT {}",
                    vec![format!("{}a", "a.".repeat(40)); n / 41].join(" + ")
                )
            }),
        ),
        (
            "star scans",
            pg(),
            Box::new(|n| format!("SELECT {}", vec!["a.a.a.a.a.a.a.a.a"; n / 9].join(", "))),
        ),
        (
            "call star scans",
            pg(),
            Box::new(|n| format!("SELECT f({})", vec!["a.a.a.a.a.a.a.a.a"; n / 9].join(", "))),
        ),
        (
            "31 parens then name",
            pg(),
            Box::new(|n| {
                format!(
                    "SELECT * FROM {}",
                    vec![format!("{}t{}", "(".repeat(31), ")".repeat(31)); n / 62].join(", ")
                )
            }),
        ),
        (
            "join chains",
            pg(),
            Box::new(|n| format!("SELECT * FROM t{}", " JOIN t ON 1".repeat(n / 4))),
        ),
        (
            "bare aliases",
            mysql(),
            Box::new(|n| format!("SELECT {}", vec!["a b"; n / 2].join(", "))),
        ),
        (
            "not-in chains",
            sqlite(),
            Box::new(|n| format!("SELECT {}", "a NOT IN (1) AND ".repeat(n / 6) + "1")),
        ),
    ];
    for (name, ctx, mk) in shapes {
        let time = |n: usize| {
            let text = mk(n);
            let t = Instant::now();
            let ctx2 = ctx;
            let p = big(move || parse_statement(&text, &ctx2, ParseMode::Tolerant, Limits::EDITOR));
            (t.elapsed().as_secs_f64(), p.limits_hit)
        };
        let _ = time(20_000);
        let (a, la) = time(100_000);
        let (b, lb) = time(200_000);
        println!(
            "HOSTILE-LINEAR {name}: 100k={a:.4}s 200k={b:.4}s ratio={:.2} limits={la:?}/{lb:?}",
            b / a
        );
    }
}

/// Events a significant token, on adversarial recovery inputs (the engine's bound is 16).
#[test]
fn h6_events_per_token_adversarial() {
    let shapes: Vec<(&str, sql_dialect::DialectCtx, String)> = vec![
        (
            "CASE WHEN WHEN",
            pg(),
            format!("SELECT CASE {}END", "WHEN ".repeat(2000)),
        ),
        ("commas", pg(), format!("SELECT {}1", ", ".repeat(2000))),
        (
            "args commas",
            pg(),
            format!("SELECT f({}1)", ", ".repeat(2000)),
        ),
        (
            "UPDATE SET commas",
            pg(),
            format!("UPDATE t SET {}a = 1", ", ".repeat(2000)),
        ),
        (
            "IN commas",
            pg(),
            format!("SELECT a IN ({}1)", ", ".repeat(2000)),
        ),
        (
            "BETWEEN AND",
            pg(),
            format!("SELECT {}1", "a BETWEEN AND ".repeat(2000)),
        ),
        ("IS", pg(), format!("SELECT a {}", "IS ".repeat(2000))),
        ("casts", pg(), format!("SELECT a{}", "::".repeat(2000))),
        (
            "from commas",
            pg(),
            format!("SELECT 1 FROM {}t", ", ".repeat(2000)),
        ),
        (
            "join no table",
            pg(),
            format!("SELECT 1 FROM t{}", " JOIN".repeat(2000)),
        ),
        (
            "col list commas",
            pg(),
            format!("INSERT INTO t ({}a) VALUES (1)", ", ".repeat(2000)),
        ),
        (
            "values rows",
            pg(),
            format!("INSERT INTO t VALUES {}(1)", ", ".repeat(2000)),
        ),
        (
            "set ops",
            pg(),
            format!("SELECT 1 {}", "UNION ".repeat(2000)),
        ),
        (
            "ORDER BY commas",
            pg(),
            format!("SELECT 1 ORDER BY {}1", ", ".repeat(2000)),
        ),
        ("NOT", pg(), format!("SELECT {}", "NOT ".repeat(900))),
        (
            "CASE WHEN THEN",
            pg(),
            format!("SELECT CASE {}END", "WHEN THEN ".repeat(2000)),
        ),
        (
            "AT",
            pg(),
            format!("SELECT a {}", "AT TIME ZONE ".repeat(2000)),
        ),
        (
            "type mods",
            pg(),
            format!("SELECT a{}", "::t(,".repeat(500)),
        ),
        (
            "subscripts",
            pg(),
            format!("SELECT a{}", "[:]".repeat(2000)),
        ),
        (
            "quantified",
            mysql(),
            format!("SELECT {}1", "a = ANY (SELECT ".repeat(200)),
        ),
    ];
    let mut worst = (0.0f64, "");
    for (name, ctx, text) in shapes {
        let (stuck, ev, tok) = big(move || {
            let p = parse_statement(&text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
            let (e, t) = last_parse_events();
            (p.limits_hit, e, t)
        });
        let r = ev as f64 / tok.max(1) as f64;
        println!("HOSTILE-EVENTS {name}: {r:.2} events/token limits={stuck:?}");
        assert_ne!(stuck, Some(LimitKind::ParserStuck), "{name}");
        if r > worst.0 {
            worst = (r, name);
        }
    }
    println!("HOSTILE-EVENTS worst {worst:?}");
}

#[test]
fn h3_ladder_bytes_per_level() {
    let pool = ParsePool::new(1);
    for (name, ctx, open, close) in [
        (
            "pg",
            pg(),
            "(SELECT 1 FROM t WHERE a OR b AND c IS DISTINCT FROM d = e LIKE f || g + h * i ^ j AT TIME ZONE ",
            " LIMIT 1)",
        ),
        (
            "mysql",
            mysql(),
            "(SELECT 1 FROM t WHERE a OR b XOR c AND d BETWEEN e AND f LIKE g | h & i << j + k * l ^ ",
            " LIMIT 1)",
        ),
        (
            "impl-ladder",
            pg(),
            "(a OR b AND c = d || e + f * g ^ - ",
            ")",
        ),
    ] {
        let m = |levels: usize| {
            let text = format!("SELECT {}1{}", open.repeat(levels), close.repeat(levels));
            pool.run(move || {
                let p = parse_statement(&text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
                (last_parse_stack().bytes(), p.limits_hit)
            })
            .unwrap()
        };
        let (a, la) = m(100);
        let (b, lb) = m(300);
        let per = (b - a) / 200;
        println!(
            "HOSTILE-PERLEVEL {name}: {per} bytes/nest-level ({la:?}/{lb:?}); levels that fit STACK_BUDGET ~ {}",
            STACK_BUDGET / per.max(1)
        );
    }
}

/// (5) Completeness of the closed set: every corpus statement the core parses clean (Tolerant,
/// no error) is accepted by Strict.
#[test]
fn h5_clean_corpus_trees_pass_strict() {
    use sql_dialect::{DialectCtx, DialectId};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-testkit/corpus/read");
    let mut statements: Vec<(String, DialectCtx)> = Vec::new();
    for (name, d) in [
        ("pg", DialectId::Postgres),
        ("mysql", DialectId::MySql),
        ("mariadb", DialectId::MariaDb),
        ("sqlite", DialectId::Sqlite),
    ] {
        let src = std::fs::read_to_string(dir.join(format!("{name}.sql"))).unwrap();
        let mut current = String::new();
        for line in src.lines() {
            if current.is_empty() && (line.trim().is_empty() || line.starts_with("--")) {
                continue;
            }
            current.push_str(line);
            current.push('\n');
            if line.trim_end().ends_with(';') {
                statements.push((current.trim().to_string(), DialectCtx::new(d, None)));
                current.clear();
            }
        }
    }
    let bad = big(move || {
        let mut bad = Vec::new();
        let mut clean = 0;
        for (text, ctx) in &statements {
            let t = parse_statement(text, ctx, ParseMode::Tolerant, Limits::EDITOR);
            if !t.errors.is_empty() || t.limits_hit.is_some() {
                continue;
            }
            clean += 1;
            let s = parse_statement(text, ctx, ParseMode::Strict, Limits::STRICT);
            if let Err(e) = validate_strict(&s, ctx) {
                bad.push(format!("{:?} {e:?}: {text}", ctx.id));
            }
        }
        println!("HOSTILE-CORPUS clean={clean} strict_rejected={}", bad.len());
        bad
    });
    for b in bad.iter().take(20) {
        println!("HOSTILE-CORPUS-REJECT {b}");
    }
    assert!(bad.is_empty());
}
