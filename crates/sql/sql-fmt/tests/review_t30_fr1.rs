//! M5 Task 30 fix round 1: the hostile review's findings as regression tests (ADR 0010
//! `## m5-t30-fr1`). The harness splits with the dialect's client (psql, the mysql client), as
//! the editor does.

mod common;

use common::{format_in, formats, mariadb, mysql, pg, width};
use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::verify::check;
use sql_fmt::{AllowedChanges, FormatOptions, SkipReason, VerifyError};

fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("fr1".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

// ---- C1: formatting never changes how the text splits

#[test]
fn copy_data_never_gains_a_statement() {
    // psql reads COPY data from the line after the COPY's line: `SELECT 1;` on the COPY's line
    // is a statement, moved to the next line it would be data.
    let text = "copy t from stdin; select 1;\n\\.\nselect 3;";
    for opts in [
        width(100),
        FormatOptions {
            semicolon_newline: true,
            blank_lines_between_statements: 2,
            final_newline: true,
            ..width(100)
        },
    ] {
        let f = format_in(text, pg(), &opts);
        assert!(
            f.output.starts_with("COPY t FROM STDIN; SELECT 1;\n\\.\n"),
            "{:?}",
            f.output
        );
    }
}

#[test]
fn a_layout_the_editor_split_would_cut_is_refused() {
    // The editor's split reads a line-start SELECT after `WITH … INSERT` as a new statement:
    // the formatted layout would cut the statement in two, so it stays verbatim (carry C-M5-7
    // to sql-split's owner for the heuristic itself).
    let stmt = "with recent as (select id, created_at from orders where created_at > now() - interval '1 day') insert into archive (id, created_at) select id, created_at from recent";
    let text = format!("{stmt};\nselect  1;");
    let f = format_in(&text, pg(), &width(100));
    assert_eq!(f.skipped, [(0, SkipReason::SplitChanged)]);
    assert_eq!(f.output, format!("{stmt};\nSELECT 1;"));
    let view = "create view v as with r as (select 1 from orders where created_at > now() - interval '1 day' and id > 100) select * from r";
    let f = format_in(view, pg(), &width(60));
    assert!(
        matches!(f.skipped.as_slice(), [] | [(0, SkipReason::SplitChanged)]),
        "{:?}",
        f.skipped
    );
    if !f.skipped.is_empty() {
        assert_eq!(f.output, view);
    }
}

#[test]
fn psql_terminators_and_mysql_delimiters_keep_their_statements() {
    let f = format_in("select 1 \\gset\nselect   2;", pg(), &width(100));
    assert_eq!(f.output, "SELECT 1 \\gset\nSELECT 2;");
    let text = "DELIMITER //\ncreate procedure p() begin select 1; end//\nDELIMITER ;\nselect   1;  select 2;";
    let f = format_in(text, mysql(), &width(100));
    assert!(f.output.starts_with("DELIMITER //\n"), "{:?}", f.output);
    assert!(f.output.contains("end//\nDELIMITER ;\n"), "{:?}", f.output);
    assert!(
        f.output.ends_with("SELECT 1;\n\nSELECT 2;"),
        "{:?}",
        f.output
    );
}

#[test]
fn semicolon_newline_after_a_commented_gap() {
    // A gap holding a comment is left as written: the `;` stays after the comment's line.
    let opts = FormatOptions {
        semicolon_newline: true,
        ..width(100)
    };
    let f = format_in("select  1 -- c\n;\nselect  2;select 3;", pg(), &opts);
    assert_eq!(f.skipped, []);
    assert_eq!(f.output, "SELECT 1 -- c\n;\nSELECT 2\n;\n\nSELECT 3;");
}

// ---- C2: an optimizer hint stays read or ignored

const KEYWORDS: [(&str, &str); 5] = [
    ("select", "a from t"),
    ("update", "t set a = 1"),
    ("insert", "into t values (1)"),
    ("delete", "from t"),
    ("replace", "into t values (1)"),
];

#[test]
fn a_hint_after_a_comment_stays_after_it() {
    for ctx in [mysql(), mariadb()] {
        for (kw, rest) in KEYWORDS {
            for comment in ["-- c", "# c", "/* c */"] {
                let text = format!("{kw} {comment}\n/*+ BKA(t) */ {rest}");
                let out = formats(&text, ctx, &width(100));
                let (c, h) = (out.find(comment), out.find("/*+"));
                assert!(
                    c.is_some() && h.is_some() && c < h,
                    "{:?} {text:?} → {out:?}",
                    ctx.id
                );
                // Ignored before, still ignored: a comment between the keyword and the hint.
                let after_kw = &out[kw.len()..h.unwrap_or(0)];
                assert!(after_kw.contains(comment), "{text:?} → {out:?}");
            }
            // A hint right after its keyword stays right after it, even from the next line.
            let text = format!("{kw}\n/*+ BKA(t) */ {rest}");
            let out = formats(&text, ctx, &width(100));
            assert!(
                out.starts_with(&format!("{} /*+ BKA(t) */", kw.to_ascii_uppercase())),
                "{text:?} → {out:?}"
            );
        }
    }
}

#[test]
fn verify_refuses_a_hint_moved_in_front_of_a_comment() {
    let r = on_big_stack(|| {
        let ctx = DialectCtx::new(DialectId::MySql, None);
        check(
            "select -- c\n/*+ SET_VAR(sql_mode='PIPES_AS_CONCAT') */ 'a' || 'b'",
            "select /*+ SET_VAR(sql_mode='PIPES_AS_CONCAT') */ -- c\n'a' || 'b'",
            &ctx,
            AllowedChanges::KeywordCaseOnly,
        )
    });
    assert!(matches!(r, Err(VerifyError::HintMoved { .. })), "{r:?}");
    let r = on_big_stack(|| {
        let ctx = DialectCtx::new(DialectId::MariaDb, None);
        check(
            "select /*+ BKA(t) */ a from t",
            "select /* c */ /*+ BKA(t) */ a from t",
            &ctx,
            AllowedChanges::KeywordCaseOnly,
        )
    });
    // (A comment added is refused anyway; the hint check comes after the comment check.)
    assert!(r.is_err());
    let r = on_big_stack(|| {
        let ctx = DialectCtx::new(DialectId::MySql, None);
        check(
            "select /* c */ /*+ BKA(t) */ a from t",
            "select /*+ BKA(t) */ /* c */ a from t",
            &ctx,
            AllowedChanges::KeywordCaseOnly,
        )
    });
    assert!(matches!(r, Err(VerifyError::HintMoved { .. })), "{r:?}");
}

// ---- Minors

#[test]
fn normaliser_only_dialects_honour_format_off() {
    let text = "-- hacivat-format: off\nselect 1 from t;\n-- hacivat-format: on\nselect 2;";
    let f = format_in(text, DialectCtx::new(DialectId::Sqlite, None), &width(100));
    assert_eq!(f.skipped, [(0, SkipReason::FormatOff)]);
    assert_eq!(
        f.output,
        "-- hacivat-format: off\nselect 1 from t;\n-- hacivat-format: on\nSELECT 2;"
    );
}

#[test]
fn own_line_comments_keep_one_blank_line() {
    assert_eq!(
        formats("select a\n-- c4\n\n-- c5\nfrom t", pg(), &width(100)),
        "SELECT a\n-- c4\n\n-- c5\nFROM t"
    );
}

#[test]
fn dangling_comments_and_slices_are_spaced_tightly() {
    assert_eq!(
        formats(
            "select f(/* none */), g(a /* x */), f(/* c */ a), e[1:2], c [1] from t",
            pg(),
            &width(100)
        ),
        "SELECT f(/* none */), g(a /* x */), f(/* c */ a), e[1:2], c[1] FROM t"
    );
}

#[test]
fn a_huge_matrix_is_a_plain_list() {
    // 1,000 rows of 101 values: over MAX_MATRIX_CELLS, so no padding.
    let row = |n: usize| {
        let vals: Vec<String> = (0..101).map(|c| (n * c).to_string()).collect();
        format!("({})", vals.join(","))
    };
    let rows: Vec<String> = (1..=1000).map(row).collect();
    let text = format!("insert into t values {}", rows.join(","));
    let f = format_in(&text, pg(), &FormatOptions::default());
    assert_eq!(f.skipped, []);
    assert!(
        f.output.lines().all(|l| !l.trim_start().contains("  ")),
        "padded"
    );
}

// ---- Follow-up (m5-t30-fu): the re-review's minors

#[test]
fn comments_moved_past_a_closer_still_format() {
    // The split check compares code tokens only: a line comment printed after the `,` or `)`
    // that followed it is no split change (comments are `verify`'s).
    assert_eq!(
        formats("select 1 -- c\n, 2 from t", pg(), &width(20)),
        "SELECT\n    1, -- c\n    2\nFROM t"
    );
    assert_eq!(
        formats("create table t (a int -- c\n, b int)", pg(), &width(20)),
        "CREATE TABLE t (\n    a int, -- c\n    b int\n)"
    );
    assert_eq!(
        formats("select f(a -- c\n) from t", mysql(), &width(20)),
        "SELECT\n    f(\n        a -- c\n    )\nFROM t"
    );
}

#[test]
fn twelve_refused_statements_leave_the_others_formatted() {
    // Every statement whose split changes is refused in one round: the harmless one formats.
    let mut text = String::new();
    for i in 0..12 {
        text.push_str(&format!(
            "with r{i} as (select {i}) insert into a (x) select * from r{i};\n"
        ));
    }
    text.push_str("select   1;");
    let f = format_in(&text, pg(), &width(40));
    let refused: Vec<(usize, SkipReason)> =
        (0..12).map(|i| (i, SkipReason::SplitChanged)).collect();
    assert_eq!(f.skipped, refused);
    assert!(f.output.ends_with("from r11;\nSELECT 1;"), "{:?}", f.output);
}

#[test]
fn slices_keep_their_spacing() {
    assert_eq!(
        formats(
            "select e[1:2], e[1 : 2], e[:2], e[1:] from t",
            pg(),
            &width(100)
        ),
        "SELECT e[1:2], e[1 : 2], e[:2], e[1:] FROM t"
    );
}

#[test]
fn a_comment_breaking_an_inline_gap_indents_what_follows() {
    assert_eq!(
        formats(
            "update -- c\n/*+ MAX_EXECUTION_TIME(1) */ t set a = 1",
            mysql(),
            &width(20)
        ),
        "UPDATE -- c\n    /*+ MAX_EXECUTION_TIME(1) */ t\nSET a = 1"
    );
    assert_eq!(
        formats(
            "insert /*+ X */ -- c\ninto t (a) values (1)",
            mysql(),
            &width(40)
        ),
        "INSERT /*+ X */ -- c\n    INTO t (a)\nVALUES (1)"
    );
}

#[test]
fn argument_lists_indent_once() {
    assert_eq!(
        formats(
            "select f(aaaaaaaaaa, bbbbbbbbbb, cccccccccc) from t",
            pg(),
            &width(20)
        ),
        "SELECT\n    f(\n        aaaaaaaaaa,\n        bbbbbbbbbb,\n        cccccccccc\n    )\nFROM t"
    );
}
