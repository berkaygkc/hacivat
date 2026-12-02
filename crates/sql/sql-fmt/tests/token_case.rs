//! M5 Task 29: the token-level keyword-case normaliser (SQL-FMT-03): reserved words only,
//! ASCII casing only, never after `AS` or next to `.`, never a function name where the dialect
//! allows reserved function names, trailing whitespace trimmed, verified (SQL-FMT-02).

use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::{KeywordCase, normalize_keywords};
use sql_oracle_pg::stack::simulate_unavailable_on_this_thread;
use sql_text::{TextEdit, TextRange, TextSize};

fn ctx(d: DialectId) -> DialectCtx {
    DialectCtx::new(d, None)
}

fn size(n: usize) -> TextSize {
    TextSize::try_from(n).unwrap()
}

fn apply(text: &str, mut edits: Vec<TextEdit>) -> String {
    edits.sort_by_key(|e| std::cmp::Reverse(e.delete.start()));
    let mut out = text.to_owned();
    for e in &edits {
        e.apply(&mut out).unwrap();
    }
    out
}

/// `text` normalised whole.
fn norm(text: &str, case: KeywordCase, d: DialectId) -> String {
    let edits = normalize_keywords(text, TextRange::up_to(size(text.len())), case, &ctx(d));
    apply(text, edits)
}

fn upper(text: &str) -> String {
    norm(text, KeywordCase::Upper, DialectId::Postgres)
}

#[test]
fn token_case_leaves_nonreserved_words() {
    assert_eq!(
        upper("select name, type from t"),
        "SELECT name, type FROM t"
    );
}

#[test]
fn token_case_after_as_is_untouched() {
    assert_eq!(upper("select 1 as select"), "SELECT 1 AS select");
}

#[test]
fn token_case_is_ascii_under_tr_tr() {
    // FMT-10: the process locale never reaches keyword casing (CI's turkey-test runs this
    // suite under tr_TR.UTF-8); `i` becomes `I`, never `İ`, and `I` becomes `i`, never `ı`.
    assert_eq!(
        upper("select id from customers"),
        "SELECT id FROM customers"
    );
    assert_eq!(
        upper("select ıd from t where ıd in (1) limit 1"),
        "SELECT ıd FROM t WHERE ıd IN (1) LIMIT 1"
    );
    assert_eq!(
        norm(
            "SELECT İD FROM T WHERE ID IN (1) LIMIT 1",
            KeywordCase::Lower,
            DialectId::Postgres
        ),
        "select İD from T where ID in (1) limit 1"
    );
    // Look-alike words are no keywords.
    assert_eq!(upper("selectİ 1"), "selectİ 1");
    for out in [upper("limit 1"), upper("distinct")] {
        assert!(out.is_ascii(), "{out}");
    }
}

#[test]
fn token_case_next_to_a_dot_or_quoted_is_untouched() {
    assert_eq!(
        upper("select t.select, \"from\" from t"),
        "SELECT t.select, \"from\" FROM t"
    );
    assert_eq!(upper("select select.x from t"), "SELECT select.x FROM t");
}

#[test]
fn token_case_reserved_function_names_are_untouched_where_allowed() {
    // MySQL: LEFT and REPLACE are reserved and name built-in functions.
    assert_eq!(
        norm(
            "select left(a, 1), replace(b, 'x', 'y') from t",
            KeywordCase::Upper,
            DialectId::MySql
        ),
        "SELECT left(a, 1), replace(b, 'x', 'y') FROM t"
    );
    // A space before the parenthesis is not a call (no IGNORE_SPACE reading).
    assert_eq!(
        norm(
            "select 1 from t where a in (1)",
            KeywordCase::Upper,
            DialectId::MySql
        ),
        "SELECT 1 FROM t WHERE a IN (1)"
    );
    // PostgreSQL has no reserved function names: `unique(` is a keyword (FMT-08).
    assert_eq!(
        upper("create table t(id int, unique(id))"),
        "CREATE TABLE t(id int, UNIQUE(id))"
    );
}

#[test]
fn token_case_reads_each_dialect_s_reserved_list() {
    // MySQL: STATUS is a non-reserved keyword (a table may be called that).
    assert_eq!(
        norm("select * from status", KeywordCase::Upper, DialectId::MySql),
        "SELECT * FROM status"
    );
    // MariaDB's keyword table marks every keyword reserved; its own reserved list does not
    // hold ACTION or STATUS.
    assert_eq!(
        norm(
            "select action from status",
            KeywordCase::Upper,
            DialectId::MariaDb
        ),
        "SELECT action FROM status"
    );
    // SQLite: KEY has an identifier fallback.
    assert_eq!(
        norm("select key from t", KeywordCase::Upper, DialectId::Sqlite),
        "SELECT key FROM t"
    );
}

#[test]
fn token_case_preserve_only_trims_trailing_whitespace() {
    let text = "select 1  \nfrom t\t\n";
    assert_eq!(
        norm(text, KeywordCase::Preserve, DialectId::Postgres),
        "select 1\nfrom t\n"
    );
    // Whitespace inside a string or a block comment is not trailing whitespace of a line.
    let text = "select 'a  \nb', /* c  \n*/ 1";
    assert_eq!(norm(text, KeywordCase::Preserve, DialectId::Postgres), text);
}

#[test]
fn token_case_never_touches_comments_strings_or_executable_comments() {
    assert_eq!(
        norm(
            "select /*! straight_join */ 'select' -- select\n from t",
            KeywordCase::Upper,
            DialectId::MySql
        ),
        "SELECT /*! straight_join */ 'select' -- select\n FROM t"
    );
    assert_eq!(
        upper("select $$select$$, e'from' from t"),
        "SELECT $$select$$, e'from' FROM t"
    );
}

#[test]
fn token_case_edits_only_its_range() {
    let text = "select 1; select 2";
    let edits = normalize_keywords(
        text,
        TextRange::new(size(10), size(text.len())),
        KeywordCase::Upper,
        &ctx(DialectId::Postgres),
    );
    assert_eq!(apply(text, edits), "select 1; SELECT 2");
    // Trailing whitespace at the end of the range is trimmed only at a line end.
    let text = "select 1  ; select 2";
    let edits = normalize_keywords(
        text,
        TextRange::new(size(0), size(10)),
        KeywordCase::Preserve,
        &ctx(DialectId::Postgres),
    );
    assert!(edits.is_empty(), "{edits:?}");
}

#[test]
fn token_case_of_an_unparsable_statement_still_recases() {
    // The normaliser is for statements the formatter leaves alone too (SQL-FMT-03): libpg_query
    // rejects both texts the same way.
    assert_eq!(upper("select from where"), "SELECT FROM WHERE");
}

#[test]
fn token_case_fails_closed() {
    // No lexer profile (ClickHouse, SQL Server): no edit at all.
    for d in [
        DialectId::ClickHouse,
        DialectId::SqlServer,
        DialectId::Oracle,
    ] {
        assert_eq!(norm("select 1  \n", KeywordCase::Upper, d), "select 1  \n");
    }
    // A lexer error: no edit.
    assert_eq!(upper("select 'x"), "select 'x");
    // PostgreSQL without the oracle: the fingerprint cannot run, so nothing changes.
    simulate_unavailable_on_this_thread(true);
    let out = upper("select 1");
    simulate_unavailable_on_this_thread(false);
    assert_eq!(out, "select 1");
    // A misaligned range: nothing.
    let text = "select ğ";
    assert!(
        normalize_keywords(
            text,
            TextRange::new(size(0), size(8)),
            KeywordCase::Upper,
            &ctx(DialectId::Postgres)
        )
        .is_empty()
    );
}

#[test]
fn token_case_edits_are_minimal() {
    let text = "select a from t";
    let edits = normalize_keywords(
        text,
        TextRange::up_to(size(text.len())),
        KeywordCase::Upper,
        &ctx(DialectId::Postgres),
    );
    let deleted: Vec<_> = edits
        .iter()
        .map(|e| &text[usize::from(e.delete.start())..usize::from(e.delete.end())])
        .collect();
    assert_eq!(deleted, ["select", "from"]);
    // Already upper: no edit.
    assert!(
        normalize_keywords(
            "SELECT a FROM t",
            TextRange::up_to(size(15)),
            KeywordCase::Upper,
            &ctx(DialectId::Postgres)
        )
        .is_empty()
    );
}

// ---------------------------------------------------------------------------------------------
// Fix round 1 (hostile review of d0fb93b9).

fn range(a: usize, b: usize) -> TextRange {
    TextRange::new(size(a), size(b))
}

#[test]
fn token_case_reads_the_range_in_its_context() {
    // I1: the reviewer's four cases. A range inside a string literal recases nothing.
    let text = "SELECT 'select a from b' FROM t";
    let s = text.find("select a").unwrap();
    for d in [DialectId::Postgres, DialectId::MySql] {
        let e = normalize_keywords(text, range(s, s + 15), KeywordCase::Upper, &ctx(d));
        assert!(e.is_empty(), "{d:?}: {e:?}");
    }
    // A range inside a dollar-quoted body.
    let text = "CREATE FUNCTION f() RETURNS int AS $$ select 1 from t $$ LANGUAGE sql";
    let s = text.find("select 1").unwrap();
    let e = normalize_keywords(
        text,
        range(s, s + 15),
        KeywordCase::Upper,
        &ctx(DialectId::Postgres),
    );
    assert!(e.is_empty(), "{e:?}");
    // Blanks at a line end inside a multi-line string are string content.
    let text = "SELECT 'a   \nb'";
    let e = normalize_keywords(
        text,
        range(8, 14),
        KeywordCase::Upper,
        &ctx(DialectId::MySql),
    );
    assert!(e.is_empty(), "{e:?}");
    // A range starting inside a word.
    let text = "SELECT xselect FROM t";
    let e = normalize_keywords(
        text,
        range(8, 14),
        KeywordCase::Upper,
        &ctx(DialectId::MySql),
    );
    assert!(e.is_empty(), "{e:?}");
    // A range ending inside a word leaves that word alone and recases the rest.
    let text = "select a from t";
    let e = normalize_keywords(
        text,
        range(0, 11),
        KeywordCase::Upper,
        &ctx(DialectId::Postgres),
    );
    assert_eq!(apply(text, e), "SELECT a from t");
}

#[test]
fn token_case_keeps_client_commands_and_their_state() {
    // psql: a command line is one token; the statement after it is recased.
    let text = "\\set x select\nselect 1;\n";
    assert_eq!(upper(text), "\\set x select\nSELECT 1;\n");
    // mysql client: the DELIMITER lines stay, the body is recased.
    let text = "DELIMITER //\nselect 1//\nDELIMITER ;\n";
    assert_eq!(
        norm(text, KeywordCase::Upper, DialectId::MySql),
        "DELIMITER //\nSELECT 1//\nDELIMITER ;\n"
    );
}

#[test]
fn token_case_verifies_per_statement() {
    // A statement that does not lex cleanly keeps its words; the others are recased.
    let text = "select 1;\nselect 'x";
    assert_eq!(upper(text), "SELECT 1;\nselect 'x");
}

#[test]
fn token_case_is_version_safe() {
    // I3: `rank` names a table on MySQL 5.7 and when the version is unknown.
    let t = "select * from rank";
    assert_eq!(
        norm(t, KeywordCase::Upper, DialectId::MySql),
        "SELECT * FROM rank"
    );
    let my57 = DialectCtx::new(
        DialectId::MySql,
        Some(sql_dialect::ServerVersion::new(5, 7, 0)),
    );
    let e = normalize_keywords(t, range(0, t.len()), KeywordCase::Upper, &my57);
    assert_eq!(apply(t, e), "SELECT * FROM rank");
    // Generic: only words every dialect reserves.
    for (from, to) in [
        ("select * from action", "SELECT * FROM action"),
        ("select * from key", "SELECT * FROM key"),
        ("select * from user", "SELECT * FROM user"),
        ("select * from status", "SELECT * FROM status"),
    ] {
        assert_eq!(norm(from, KeywordCase::Upper, DialectId::Generic), to);
    }
}
