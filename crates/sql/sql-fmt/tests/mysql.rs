//! M5 Task 30: the MySQL/MariaDB builder through `format_range`: the spacing MySQL keeps
//! (calls, dots, executable comments, labels), hints next to their keyword, non-reserved
//! keywords as typed, stored-program blocks, opaque clauses verbatim, and the MySQL corpora.

mod common;

use common::{format_in, formats, mariadb, mysql, width};
use sql_dialect::DialectCtx;
use sql_fmt::{FormatOptions, Preset, SkipReason};

#[test]
fn minus_minus_never_becomes_a_comment() {
    // MySQL reads `--` as a comment only before a blank: `1--1` is `1 - -1`.
    assert_eq!(
        formats("select 1--1, 1 - -1, 2- -2", mysql(), &width(100)),
        "SELECT 1 - -1, 1 - -1, 2 - -2"
    );
}

#[test]
fn call_and_dot_spacing_stay_as_written() {
    // `count (a)` names a stored function, `count(*)` the built-in; `t. c` is no `t.c`.
    // ## m5-t20-fr3 (named exception): `count (*)` is a syntax error on every MySQL and MariaDB
    // line of Task 20's differential (a stored function takes no `*`), so Strict refuses it now;
    // `count (a)` keeps the spacing case.
    assert_eq!(
        formats(
            "select count (a), count(*), t.c, t. c, @@session.sql_mode from t",
            mysql(),
            &width(100)
        ),
        "SELECT count (a), count(*), t.c, t. c, @@session.sql_mode FROM t"
    );
    // `VALUES(` glued as written: no matrix (its first row cannot start a line).
    assert_eq!(
        formats("insert into t(a,b) values(1,2),(3,4)", mysql(), &width(100)),
        "INSERT INTO t(a, b) VALUES(1, 2), (3, 4)"
    );
}

#[test]
fn hint_stays_on_its_keyword() {
    assert_eq!(
        formats(
            "select /*+ MAX_EXECUTION_TIME(1000) */ a, b from t",
            mysql(),
            &width(100)
        ),
        "SELECT /*+ MAX_EXECUTION_TIME(1000) */ a, b FROM t"
    );
    // A hint on the next line comes back next to its keyword; a broken list keeps it there.
    assert_eq!(
        formats(
            "select\n/*+ BKA(t) */ a, b from t where x = 1",
            mysql(),
            &width(20)
        ),
        "SELECT /*+ BKA(t) */\n    a,\n    b\nFROM t\nWHERE x = 1"
    );
}

#[test]
fn nonreserved_keywords_keep_their_case() {
    // `STATUS`, `DUPLICATE`, `BEGIN` are keywords MySQL does not reserve: `verify` cannot let
    // them change case, so they stay as typed (`SHOW STATUS` is an opaque run, verbatim).
    assert_eq!(
        formats("show status like 'x%'", mysql(), &width(100)),
        "SHOW status like 'x%'"
    );
    assert_eq!(
        formats(
            "insert into t (a, b) values (1, 2) on duplicate key update b = values(b)",
            mysql(),
            &width(100)
        ),
        "INSERT INTO t (a, b) VALUES (1, 2) ON duplicate KEY UPDATE b = values(b)"
    );
}

#[test]
fn stored_program_blocks_put_each_statement_on_its_line() {
    let text = "create procedure pr(in a int) begin declare x int default 0; \
                if a > 1 then select 1; elseif a > 0 then select 3; else select 2; end if; \
                lbl: loop leave lbl; end loop; end";
    assert_eq!(
        formats(text, mysql(), &width(100)),
        "CREATE PROCEDURE pr(IN a int) begin\n    DECLARE x int DEFAULT 0;\n    IF a > 1 THEN\n        SELECT 1;\n    ELSEIF a > 0 THEN\n        SELECT 3;\n    ELSE\n        SELECT 2;\n    end IF;\n    lbl: LOOP\n        LEAVE lbl;\n    end LOOP;\nend"
    );
}

#[test]
fn opaque_clauses_are_verbatim() {
    let out = formats(
        "create table p (id int not null, d date, primary key (id)) engine=InnoDB partition by range (year(d)) (partition p0 values less than (2000))",
        mysql(),
        &width(100),
    );
    assert!(
        out.ends_with("partition by range (year(d)) (partition p0 values less than (2000))"),
        "{out}"
    );
    assert_eq!(
        formats("kill   query 12", mysql(), &width(100)),
        "kill   query 12"
    );
}

#[test]
fn mariadb_formats_too() {
    assert_eq!(
        formats(
            "select a,b from t where x=1 order by a limit 2",
            mariadb(),
            &FormatOptions::preset(Preset::Compact)
        ),
        "SELECT\n\ta,\n\tb\nFROM\n\tt\nWHERE\n\tx = 1\nORDER BY\n\ta\nLIMIT\n\t2"
    );
}

/// The statements of `ddl_effects/mysql.toml` (`sql = "…"` lines, simple escapes only).
fn ddl_corpus() -> String {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../sql-testkit/corpus/ddl_effects/mysql.toml"
    );
    let text = std::fs::read_to_string(path).expect("the MySQL DDL corpus");
    let mut out = String::new();
    for line in text.lines() {
        let Some(body) = line
            .strip_prefix("sql = \"")
            .and_then(|l| l.strip_suffix('"'))
        else {
            continue;
        };
        if body.contains('\\') {
            continue;
        }
        out.push_str(body);
        out.push_str(";\n");
    }
    out
}

fn read_corpus(name: &str) -> String {
    let path = format!(
        "{}/../sql-testkit/corpus/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Formats `text` with every preset: no statement fails verification (only parse errors and
/// grammars not written yet are skipped), the output passes `verify::check` against the input
/// and formatting it again changes nothing. Returns (statements, formatted).
fn corpus_formats(name: &str, text: &str, ctx: DialectCtx) -> (usize, usize) {
    let statements = sql_testkit::golden::ide::statements(text, &ctx).len();
    let mut formatted = 0;
    for preset in [Preset::Default, Preset::Compact, Preset::Aligned] {
        let opts = FormatOptions::preset(preset);
        let f = format_in(text, ctx, &opts);
        for (i, why) in &f.skipped {
            // Verbatim by design: a parse error, a grammar not written yet, or a layout the
            // editor's split would read as two statements (fr1 C1: `REPLACE(` at a line start).
            assert!(
                matches!(
                    why,
                    SkipReason::ParseError | SkipReason::Unsupported | SkipReason::SplitChanged
                ),
                "{name} {preset:?}: statement {i} skipped: {why:?}"
            );
            if *why == SkipReason::SplitChanged {
                println!("HV-FACT m5-t30 {name} {preset:?}: statement {i} SplitChanged");
            }
        }
        let (a, b) = (text.to_owned(), f.output.clone());
        let ok = sql_text::stack::spawn_big_stack("fmt-check".into(), move || {
            sql_fmt::verify::check(&a, &b, &ctx, sql_fmt::AllowedChanges::KeywordCaseOnly)
        })
        .expect("a thread")
        .join()
        .expect("no panic");
        assert_eq!(ok, Ok(()), "{name} {preset:?}");
        let again = format_in(&f.output, ctx, &opts);
        assert_eq!(again.output, f.output, "{name} {preset:?}: not idempotent");
        if preset == Preset::Default {
            formatted = statements - f.skipped.len();
        }
    }
    (statements, formatted)
}

#[test]
fn mysql_corpus_formats_idempotently() {
    // The read corpora (Task 10), the DDL-effects corpus (Task 6) and the split fixtures; the
    // T20 parse corpus (`corpus/parse/`) joins when Task 20 lands it (carry).
    let mut texts: Vec<(String, String, DialectCtx)> = vec![
        (
            "read/mysql.sql".into(),
            read_corpus("read/mysql.sql"),
            mysql(),
        ),
        (
            "read/mariadb.sql".into(),
            read_corpus("read/mariadb.sql"),
            mariadb(),
        ),
        ("ddl_effects/mysql.toml".into(), ddl_corpus(), mysql()),
        (
            "ddl_effects/mysql.toml (MariaDB)".into(),
            ddl_corpus(),
            mariadb(),
        ),
    ];
    for n in 1..=5 {
        let name = format!("fixtures/FX-SPLIT-MY-0{n}.sql");
        texts.push((name.clone(), read_corpus(&name), mysql()));
    }
    let mut total = (0, 0);
    for (name, text, ctx) in &texts {
        let (s, f) = corpus_formats(name, text, *ctx);
        println!("HV-FACT m5-t30 {name}: formatted {f}/{s}");
        total = (total.0 + s, total.1 + f);
    }
    println!(
        "HV-FACT m5-t30 mysql_corpus formatted={}/{}",
        total.1, total.0
    );
    // The read corpora are the parser's (Task 15 accepts them all), so nearly all format.
    assert!(total.1 * 10 >= total.0 * 9, "{total:?}");
}
