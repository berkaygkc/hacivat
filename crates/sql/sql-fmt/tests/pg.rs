//! M5 Task 30: the PostgreSQL builder through `format_range` (alg/13 SQL-FMT-01 test cases and
//! edge cases, SQL-FMT-02's hazards as formatted output, the review probes).

mod common;

use common::{format_in, format_range_in, formats, pg, size, width};
use sql_fmt::{FormatOptions, SkipReason};
use sql_text::TextRange;

#[test]
fn short_select_stays_on_one_line() {
    let out = formats("select a,b from t where x=1 and y=2", pg(), &width(100));
    assert_eq!(out, "SELECT a, b FROM t WHERE x = 1 AND y = 2");
}

#[test]
fn narrow_width_breaks_per_clause() {
    // alg/13: width 20 → clause per line, `a,`/`b` on their own lines, `AND` on its own line.
    let out = formats("select a,b from t where x=1 and y=2", pg(), &width(20));
    assert_eq!(
        out,
        "SELECT\n    a,\n    b\nFROM t\nWHERE\n    x = 1\n    AND y = 2"
    );
    for line in out.lines() {
        assert!(line.chars().count() <= 20, "{line:?}");
    }
}

#[test]
fn trailing_line_comment_stays_on_its_line() {
    // alg/13: `SELECT a -- c\nFROM t` keeps the comment at the end of the `a` line.
    assert_eq!(
        formats("SELECT a -- c\nFROM t", pg(), &width(100)),
        "SELECT a -- c\nFROM t"
    );
    // In a broken list, after the comma; an own-line comment keeps its own line.
    assert_eq!(
        formats("select a, -- c1\n  -- c2\n  b from t", pg(), &width(100)),
        "SELECT\n    a, -- c1\n    -- c2\n    b\nFROM t"
    );
    // Inside CASE, before END.
    assert_eq!(
        formats(
            "select case when a then 1 -- c\nend from t",
            pg(),
            &width(100)
        ),
        "SELECT\n    CASE\n        WHEN a THEN 1 -- c\n    END\nFROM t"
    );
}

#[test]
fn comments_between_every_token_are_kept_in_order() {
    // The review probe: `SELECT/*a*/1/*b*/FROM/*c*/t`.
    assert_eq!(
        formats("SELECT/*a*/1/*b*/FROM/*c*/t", pg(), &width(100)),
        "SELECT /*a*/ 1 /*b*/ FROM /*c*/ t"
    );
}

#[test]
fn line_comment_before_the_semicolon_never_comments_it_out() {
    let text = "select a from t -- c\n;\nselect 2;\n";
    let f = format_in(text, pg(), &width(100));
    assert_eq!(f.skipped, []);
    // The gap holds a comment: left as it is, the `;` on its own line after it.
    assert_eq!(f.output, "SELECT a FROM t -- c\n;\nSELECT 2;\n");
}

#[test]
fn error_statement_is_left_verbatim() {
    // FMT-12: only the good statement changes; the bad one is reported.
    let f = format_in(
        "select 1 +;\n\nselect id from customers;\n",
        pg(),
        &FormatOptions::default(),
    );
    assert_eq!(f.output, "select 1 +;\n\nSELECT id FROM customers;\n");
    assert_eq!(f.skipped, [(0, SkipReason::ParseError)]);
}

#[test]
fn turkish_identifier_untouched() {
    // FMT-09: identifiers keep their case; keywords re-cased ASCII only.
    assert_eq!(
        formats("select ıd from customers", pg(), &FormatOptions::default()),
        "SELECT ıd FROM customers"
    );
    assert_eq!(
        formats(
            "select İsim, ŞEHİR from müşteri",
            pg(),
            &FormatOptions::default()
        ),
        "SELECT İsim, ŞEHİR FROM müşteri"
    );
}

/// `INSERT … VALUES` with `rows` rows of a number and a string.
fn insert(rows: usize) -> String {
    let rows: Vec<String> = (1..=rows).map(|n| format!("({n},'x')")).collect();
    format!("insert into numbers(n,h) values {};\n", rows.join(","))
}

#[test]
fn values_matrix_off_above_1000_rows() {
    // ≤ 1,000 rows: a matrix (`(9, 'x')` padded to the width of `(1000, 'x')`).
    let out = formats(&insert(1000), pg(), &FormatOptions::default());
    assert!(out.contains("\n    (9,    'x'),\n"), "{}", &out[..200]);
    // FMT-13: above 1,000 rows no matrix: one row per line, nothing padded.
    let out = formats(&insert(1200), pg(), &FormatOptions::default());
    assert!(out.starts_with("INSERT INTO numbers (n, h)\nVALUES\n    (1, 'x'),\n    (2, 'x'),\n"));
    for line in out.lines() {
        assert!(!line.trim_start().contains("  "), "a padded line {line:?}");
        assert!(line.chars().count() <= 100);
    }
    assert_eq!(out.lines().count(), 2 + 1200);
    // Linear time: four times the rows costs far less than sixteen times the time.
    let time = |rows: usize| {
        let text = insert(rows);
        (0..2)
            .map(|_| {
                let t = std::time::Instant::now();
                let f = format_in(&text, pg(), &FormatOptions::default());
                assert_eq!(f.skipped, []);
                t.elapsed()
            })
            .min()
            .expect("two runs")
    };
    let (small, large) = (time(1500), time(6000));
    assert!(
        large < small * 10,
        "1,500 rows {small:?}, 6,000 rows {large:?}: not linear"
    );
}

#[test]
fn minus_minus_never_becomes_a_comment() {
    let out = formats("select 1 - -1, - -2, 3-(-4), 5 - - 6", pg(), &width(100));
    assert_eq!(out, "SELECT 1 - -1, - -2, 3 - (-4), 5 - -6");
}

#[test]
fn continuation_newline_is_kept() {
    // PostgreSQL continues `'a'\n'b'` into one literal only across a line break.
    let out = formats("select 'a'\n'b' as x, y from t", pg(), &width(100));
    assert!(out.contains("'a'\n"), "{out:?}");
    assert!(out.contains("'b' AS x"), "{out:?}");
}

#[test]
fn dollar_bodies_are_verbatim() {
    let body = "$fn$\n  select   1 ;  -- not formatted\n$fn$";
    let text = format!("create function f() returns int language sql as {body}");
    let out = formats(&text, pg(), &width(100));
    assert!(out.contains(body), "{out:?}");
    assert!(out.starts_with("CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $fn$"));
}

#[test]
fn keywords_used_as_names_keep_their_case() {
    // Only parser-classified keywords are re-cased (`name`, `type` are names here).
    assert_eq!(
        formats("select name, type, \"select\" from t", pg(), &width(100)),
        "SELECT name, type, \"select\" FROM t"
    );
}

#[test]
fn format_off_region_stays_verbatim() {
    let text =
        "select  1;\n-- hacivat-format: off\nselect   2;\n-- hacivat-format: on\nselect  3;\n";
    let f = format_in(text, pg(), &width(100));
    assert_eq!(f.skipped, [(1, SkipReason::FormatOff)]);
    assert_eq!(
        f.output,
        "SELECT 1;\n-- hacivat-format: off\nselect   2;\n-- hacivat-format: on\nSELECT 3;\n"
    );
}

#[test]
fn statements_get_one_blank_line_and_no_semicolon_is_added() {
    let f = format_in("select 1; select 2;\nselect 3", pg(), &width(100));
    assert_eq!(f.skipped, []);
    assert_eq!(f.output, "SELECT 1;\n\nSELECT 2;\n\nSELECT 3");
    let two = FormatOptions {
        blank_lines_between_statements: 2,
        semicolon_newline: true,
        ..width(100)
    };
    let f = format_in("select 1;select 2;", pg(), &two);
    assert_eq!(f.output, "SELECT 1\n;\n\n\nSELECT 2;");
}

#[test]
fn only_the_statements_the_range_touches_are_formatted() {
    let text = "select  1;\nselect  2;\nselect  3;\n";
    let f = format_range_in(
        text,
        pg(),
        &width(100),
        Some(TextRange::new(size(12), size(14))),
    );
    assert_eq!(f.output, "select  1;\nSELECT 2;\nselect  3;\n");
}

#[test]
fn crlf_files_keep_crlf() {
    let f = format_in("select a,b\r\nfrom t\r\nwhere x=1;\r\n", pg(), &width(20));
    assert_eq!(f.skipped, []);
    assert_eq!(
        f.output,
        "SELECT\r\n    a,\r\n    b\r\nFROM t\r\nWHERE x = 1;\r\n"
    );
}

#[test]
fn joins_start_lines_with_on_indented() {
    let out = formats(
        "select * from customers c left join orders o on o.customer_id = c.id join items i using (order_id) where c.active and o.total > 100",
        pg(),
        &width(100),
    );
    assert_eq!(
        out,
        "SELECT *\nFROM customers c\nLEFT JOIN orders o\n    ON o.customer_id = c.id\nJOIN items i\n    USING (order_id)\nWHERE c.active AND o.total > 100"
    );
}

#[test]
fn subqueries_ctes_and_set_operators() {
    let out = formats(
        "with recent as (select id, total from orders where created > now() - interval '7 days') select id from recent where total > (select avg(total) from orders) union all select id from archived order by 1",
        pg(),
        &width(60),
    );
    assert_eq!(
        out,
        "WITH recent AS (\n    SELECT\n        id,\n        total\n    FROM orders\n    WHERE created > now() - INTERVAL '7 days'\n)\nSELECT id\nFROM recent\nWHERE total > (SELECT avg(total) FROM orders)\nUNION ALL\nSELECT id FROM archived\nORDER BY 1"
    );
}

#[test]
fn in_lists_fill_their_lines() {
    let items: Vec<String> = (1..=40).map(|n| (n * 1000).to_string()).collect();
    let text = format!("select a from t where a in ({})", items.join(","));
    let out = formats(&text, pg(), &width(60));
    let lines: Vec<&str> = out.lines().collect();
    // Several values per line, each line within the width.
    assert!(lines.len() < 15, "{out}");
    assert!(lines.iter().all(|l| l.chars().count() <= 60), "{out}");
    assert!(lines.iter().any(|l| l.matches(',').count() >= 5), "{out}");
}

#[test]
fn deep_nesting_formats_on_the_parse_stack() {
    // Deeply nested parentheses and subqueries: the builder recurses with the tree, on the
    // parse pool's 16 MiB stack (R-M5-25); the printer is iterative.
    let nested = |depth: usize| format!("select {}1{}", "(".repeat(depth), ")".repeat(depth));
    let f = format_in(&nested(200), pg(), &width(100));
    assert_eq!(f.skipped, []);
    assert!(
        f.output.starts_with("SELECT\n    (\n        ("),
        "{}",
        &f.output[..40]
    );
    let subqueries = format!("select {} 1 {}", "(select ".repeat(100), ")".repeat(100));
    assert_eq!(format_in(&subqueries, pg(), &width(100)).skipped, []);
    // Past libpg_query's nesting limit (256) nothing proves the change: fail closed.
    assert_eq!(
        format_in(&nested(600), pg(), &width(100)).skipped,
        [(0, SkipReason::OracleUnavailable)]
    );
    // MySQL has no fingerprint: the deep statement formats.
    assert_eq!(
        format_in(&nested(600), common::mysql(), &width(100)).skipped,
        []
    );
}

#[test]
fn oracle_unavailable_fails_closed() {
    // No fingerprint, no format (SQL-FMT-02 step 5): the statement stays verbatim.
    let thread = sql_text::stack::spawn_big_stack("fmt-oracle".into(), || {
        sql_oracle_pg::stack::simulate_unavailable_on_this_thread(true);
        let text = "select  1";
        let ctx = pg();
        let p = sql_parser::parse_statement(
            text,
            &ctx,
            sql_parser::ParseMode::Tolerant,
            sql_parser::Limits::EDITOR,
        );
        let stmts = [sql_fmt::ParsedStmt {
            range: TextRange::up_to(size(text.len())),
            parse: &p,
        }];
        let r = sql_fmt::format_range(
            text,
            &stmts,
            TextRange::up_to(size(text.len())),
            &FormatOptions::default(),
            &ctx,
        );
        sql_oracle_pg::stack::simulate_unavailable_on_this_thread(false);
        r
    })
    .expect("a thread");
    let r = thread.join().expect("no panic");
    assert!(r.edits.is_empty());
    assert_eq!(
        r.skipped,
        [(TextRange::up_to(size(9)), SkipReason::OracleUnavailable)]
    );
}

#[test]
fn a_parse_of_another_text_is_refused() {
    let thread = sql_text::stack::spawn_big_stack("fmt-mismatch".into(), || {
        let ctx = pg();
        let p = sql_parser::parse_statement(
            "select  2",
            &ctx,
            sql_parser::ParseMode::Tolerant,
            sql_parser::Limits::EDITOR,
        );
        let text = "select  1";
        let stmts = [sql_fmt::ParsedStmt {
            range: TextRange::up_to(size(text.len())),
            parse: &p,
        }];
        sql_fmt::format_range(
            text,
            &stmts,
            TextRange::up_to(size(text.len())),
            &FormatOptions::default(),
            &ctx,
        )
    })
    .expect("a thread");
    let r = thread.join().expect("no panic");
    assert!(r.edits.is_empty());
    assert_eq!(r.skipped[0].1, SkipReason::Unsupported);
}
