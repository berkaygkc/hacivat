//! M5 Task 29: formatter safety verification (SQL-FMT-02): token equivalence, the comment
//! multiset, the whitespace-sensitive checks, the PG fingerprint (fail closed without the
//! oracle) and idempotency; and the printer's `needs_space`/`needs_newline` rules, each proven
//! necessary and sufficient by `check`.

use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::doc::Doc;
use sql_fmt::print::{PrintOptions, print};
use sql_fmt::verify::{MAX_IDEMPOTENCY_PASSES, check, check_at, idempotent};
use sql_fmt::{AllowedChanges, VerifyError, minimal_edits, verified_edits};
use sql_oracle_pg::stack::simulate_unavailable_on_this_thread;

use AllowedChanges::{KeywordCaseOnly, WhitespaceOnly};

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, None)
}

fn ctx(d: DialectId) -> DialectCtx {
    DialectCtx::new(d, None)
}

#[test]
fn minus_minus_never_becomes_a_comment() {
    assert!(matches!(
        check(
            "SELECT 1 - -1",
            "SELECT 1 --1",
            &pg(),
            AllowedChanges::KeywordCaseOnly
        ),
        Err(VerifyError::NotTokenEquivalent { .. })
    ));
    // MySQL reads `--1` as two minus signs, but `-- 1` is a comment.
    assert!(matches!(
        check("SELECT 1 - - 1", "SELECT 1 -- 1", &mysql(), WhitespaceOnly),
        Err(VerifyError::NotTokenEquivalent { .. })
    ));
}

#[test]
fn joined_line_comment_is_caught() {
    // The comment swallows `FROM t` (alg/13 SQL-FMT-02 test case: NotTokenEquivalent).
    assert!(matches!(
        check(
            "SELECT a -- c\nFROM t",
            "SELECT a -- c FROM t",
            &pg(),
            WhitespaceOnly
        ),
        Err(VerifyError::NotTokenEquivalent { .. })
    ));
    // A statement ending in a line comment that loses its newline joins whatever follows it.
    assert_eq!(
        check("SELECT a -- c\n", "SELECT a -- c", &pg(), WhitespaceOnly),
        Err(VerifyError::LineCommentJoined)
    );
    assert_eq!(
        check("SELECT a -- c", "SELECT a  -- c", &pg(), WhitespaceOnly),
        Ok(())
    );
    assert_eq!(
        check("SELECT a -- c\n", "SELECT a\n-- c\n", &pg(), WhitespaceOnly),
        Ok(())
    );
}

#[test]
fn dropped_block_comment_is_comment_lost() {
    assert_eq!(
        check("SELECT /* keep */ 1", "SELECT 1", &pg(), WhitespaceOnly),
        Err(VerifyError::CommentLost)
    );
    assert_eq!(
        check("SELECT 1 -- a\n", "SELECT 1 -- b\n", &pg(), WhitespaceOnly),
        Err(VerifyError::CommentLost)
    );
    // A moved comment is the same multiset.
    assert_eq!(
        check(
            "SELECT /* c */ 1",
            "SELECT 1 /* c */",
            &pg(),
            WhitespaceOnly
        ),
        Ok(())
    );
}

#[test]
fn continuation_newline_is_kept() {
    // PostgreSQL concatenates two literals separated by a newline; joined they are a syntax
    // error, which only the fingerprint sees (the tokens are the same).
    assert_eq!(
        check("SELECT 'a'\n'b'", "SELECT 'a' 'b'", &pg(), WhitespaceOnly),
        Err(VerifyError::FingerprintChanged)
    );
    assert_eq!(
        check(
            "SELECT 'a'\n'b'",
            "SELECT 'a'\n  'b'",
            &pg(),
            WhitespaceOnly
        ),
        Ok(())
    );
    // When libpg_query rejects both texts, the lexical check still holds the newline.
    assert_eq!(
        check("SELEC 'a'\n'b'", "SELEC 'a' 'b'", &pg(), WhitespaceOnly),
        Err(VerifyError::ContinuationChanged)
    );
    // A newline added between two literals makes a syntax error a valid statement.
    assert_eq!(
        check("SELECT 'a' 'b'", "SELECT 'a'\n'b'", &pg(), WhitespaceOnly),
        Err(VerifyError::FingerprintChanged)
    );
}

#[test]
fn dollar_dollar_glued_to_a_word_is_caught() {
    for (from, to) in [
        ("SELECT a $1", "SELECT a$1"),
        ("SELECT a $$x$$", "SELECT a$$x$$"),
    ] {
        assert!(
            matches!(
                check(from, to, &pg(), WhitespaceOnly),
                Err(VerifyError::NotTokenEquivalent { .. })
            ),
            "{to}"
        );
    }
}

#[test]
fn keyword_case_is_allowed_only_where_it_is_asked_for() {
    assert_eq!(
        check("select 1", "SELECT 1", &pg(), KeywordCaseOnly),
        Ok(())
    );
    assert!(matches!(
        check("select 1", "SELECT 1", &pg(), WhitespaceOnly),
        Err(VerifyError::NotTokenEquivalent { at: 0 })
    ));
    // Literals and quoted identifiers never change.
    assert!(check("SELECT 'a'", "SELECT 'A'", &pg(), KeywordCaseOnly).is_err());
    assert!(check("SELECT \"a\"", "SELECT \"A\"", &pg(), KeywordCaseOnly).is_err());
    // An identifier that is no keyword never changes, even where unquoted names fold.
    assert!(
        check(
            "SELECT ad FROM t",
            "SELECT AD FROM t",
            &pg(),
            KeywordCaseOnly
        )
        .is_err()
    );
    // ASCII only: a Turkish dotless i is not an ASCII-case variant of i.
    assert!(check("select 1", "selectı 1", &pg(), KeywordCaseOnly).is_err());
    assert!(
        check(
            "SELECT ıd FROM t",
            "SELECT ID FROM t",
            &pg(),
            KeywordCaseOnly
        )
        .is_err()
    );
}

#[test]
fn mysql_never_recases_a_word_that_can_name_a_table() {
    // MySQL table names and aliases are case-sensitive on most file systems, so only reserved
    // words (never unquoted identifiers) may change case, and never next to a dot.
    let my = mysql();
    assert_eq!(
        check("select 1 from t", "SELECT 1 FROM t", &my, KeywordCaseOnly),
        Ok(())
    );
    assert!(
        check(
            "select * from status",
            "select * from STATUS",
            &my,
            KeywordCaseOnly
        )
        .is_err()
    );
    assert!(
        check(
            "select * from db.order",
            "select * from db.ORDER",
            &my,
            KeywordCaseOnly
        )
        .is_err()
    );
    // MariaDB reads its own reserved list: ACTION is a keyword it does not reserve.
    let maria = ctx(DialectId::MariaDb);
    assert!(
        check(
            "select * from action",
            "select * from ACTION",
            &maria,
            KeywordCaseOnly
        )
        .is_err()
    );
    assert_eq!(
        check("select 1", "SELECT 1", &maria, KeywordCaseOnly),
        Ok(())
    );
}

#[test]
fn hints_and_executable_comments_are_code() {
    let my = mysql();
    assert!(matches!(
        check(
            "SELECT /*+ BKA(t) */ 1",
            "SELECT /*+ bka(t) */ 1",
            &my,
            KeywordCaseOnly
        ),
        Err(VerifyError::NotTokenEquivalent { .. })
    ));
    assert!(matches!(
        check(
            "SELECT /*!80000 1 */",
            "SELECT /*!80000 2 */",
            &my,
            WhitespaceOnly
        ),
        Err(VerifyError::NotTokenEquivalent { .. })
    ));
}

#[test]
fn lexer_errors_fail() {
    assert!(matches!(
        check("SELECT 1", "SELECT 'unterminated", &pg(), WhitespaceOnly),
        Err(VerifyError::LexError { .. })
    ));
    assert!(matches!(
        check("SELECT 'x", "SELECT  'x", &pg(), WhitespaceOnly),
        Err(VerifyError::LexError { .. })
    ));
}

#[test]
fn client_command_lines_stay_intact() {
    let original = "SELECT 1;\n\\gset\nSELECT 2";
    assert_eq!(
        check(
            original,
            "SELECT 1; \\gset\nSELECT 2",
            &pg(),
            WhitespaceOnly
        ),
        Err(VerifyError::ClientCommandMoved { at: 10 })
    );
    assert_eq!(check(original, original, &pg(), WhitespaceOnly), Ok(()));
}

#[test]
fn mysql_call_spacing_is_kept() {
    // Without IGNORE_SPACE, `sum (x)` is a stored function `sum`, `sum(x)` the built-in.
    for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Generic] {
        assert_eq!(
            check(
                "SELECT sum (x) FROM t",
                "SELECT sum(x) FROM t",
                &ctx(d),
                WhitespaceOnly
            ),
            Err(VerifyError::CallSpacingChanged { at: 7 }),
            "{d:?}"
        );
        assert_eq!(
            check(
                "SELECT sum(x) FROM t",
                "SELECT sum\n(x) FROM t",
                &ctx(d),
                WhitespaceOnly
            ),
            Err(VerifyError::CallSpacingChanged { at: 7 }),
            "{d:?}"
        );
        assert_eq!(
            check(
                "SELECT sum(x)  FROM  t",
                "SELECT sum(x)\nFROM t",
                &ctx(d),
                WhitespaceOnly
            ),
            Ok(())
        );
    }
    // PostgreSQL and SQLite read both as a call.
    for d in [DialectId::Postgres, DialectId::Sqlite] {
        assert_eq!(
            check(
                "SELECT sum (x) FROM t",
                "SELECT sum(x) FROM t",
                &ctx(d),
                WhitespaceOnly
            ),
            Ok(()),
            "{d:?}"
        );
    }
}

#[test]
fn an_unsupported_dialect_is_refused() {
    assert_eq!(
        check(
            "select 1",
            "select 1",
            &ctx(DialectId::ClickHouse),
            WhitespaceOnly
        ),
        Err(VerifyError::UnsupportedDialect)
    );
}

#[test]
fn the_fingerprint_fails_closed_without_the_oracle() {
    // libpg_query unavailable: the check refuses even an identical text (no format).
    simulate_unavailable_on_this_thread(true);
    let unavailable = check("SELECT 1", "SELECT  1", &pg(), WhitespaceOnly);
    let identical = check("SELECT 1", "SELECT 1", &pg(), WhitespaceOnly);
    let mysql_needs_none = check("SELECT 1", "SELECT  1", &mysql(), WhitespaceOnly);
    simulate_unavailable_on_this_thread(false);
    assert_eq!(unavailable, Err(VerifyError::OracleUnavailable));
    assert_eq!(identical, Err(VerifyError::OracleUnavailable));
    assert_eq!(mysql_needs_none, Ok(()));
    assert_eq!(
        check("SELECT 1", "SELECT  1", &pg(), WhitespaceOnly),
        Ok(())
    );
    // PG-wire servers read the PostgreSQL dialect: the fingerprint applies to them too.
    let cockroach = ctx(DialectId::PgWire(sql_dialect::PgWireFlavor::Cockroach));
    simulate_unavailable_on_this_thread(true);
    let wire = check("SELECT 1", "SELECT  1", &cockroach, WhitespaceOnly);
    simulate_unavailable_on_this_thread(false);
    assert_eq!(wire, Err(VerifyError::OracleUnavailable));
    // A lint fix verifies at its own priority, failing closed the same way.
    let fix = sql_oracle_pg::OraclePriority::FixVerify;
    assert_eq!(
        check_at("select 1", "SELECT 1", &pg(), KeywordCaseOnly, fix),
        Ok(())
    );
    simulate_unavailable_on_this_thread(true);
    let unavailable = check_at("select 1", "SELECT 1", &pg(), KeywordCaseOnly, fix);
    simulate_unavailable_on_this_thread(false);
    assert_eq!(unavailable, Err(VerifyError::OracleUnavailable));
}

#[test]
fn texts_the_oracle_cannot_take_fail_closed() {
    // Over the nesting limit libpg_query is never called: nothing proves the rewrite.
    let deep = format!("SELECT {}1{}", "(".repeat(300), ")".repeat(300));
    let spaced = format!("SELECT  {}1{}", "(".repeat(300), ")".repeat(300));
    assert_eq!(
        check(&deep, &spaced, &pg(), WhitespaceOnly),
        Err(VerifyError::OracleUnavailable)
    );
}

#[test]
fn both_rejected_needs_the_same_error() {
    // Both rejected the same way: the fingerprint has nothing to compare.
    assert_eq!(check("SELEC 1", "SELEC  1", &pg(), WhitespaceOnly), Ok(()));
    // libpg_query names the token it stopped at; its case is the keyword case allowed.
    assert_eq!(
        check(
            "select from from",
            "SELECT FROM FROM",
            &pg(),
            KeywordCaseOnly
        ),
        Ok(())
    );
}

#[test]
fn idempotency_converges_within_six_passes() {
    assert_eq!(MAX_IDEMPOTENCY_PASSES, 6);
    // A formatter that settles after three more passes.
    let settles = |t: &str| t.strip_suffix('!').unwrap_or(t).to_string();
    assert_eq!(idempotent("x!!!", settles), Ok("x".to_string()));
    // One that never settles.
    let grows = |t: &str| format!("{t} ");
    assert_eq!(idempotent("x", grows), Err(VerifyError::NotIdempotent));
    // Already stable.
    assert_eq!(
        idempotent("x", |t: &str| t.to_string()),
        Ok("x".to_string())
    );
}

// ---------------------------------------------------------------------------------------------
// The printer's spacing rules, proven by `check` (review probe: removing any `needs_space` row
// must fail this test).

/// The hazards: two adjacent tokens that lex differently when joined (alg/13 SQL-FMT-01
/// step 4, SQL-FMT-02 edge cases), each in a dialect where it is one.
const HAZARDS: &[(DialectId, &[&str])] = &[
    (DialectId::Postgres, &["a", "b"]),
    (DialectId::Postgres, &["a", "$1"]),
    (DialectId::Postgres, &["a", "$$x$$"]),
    (DialectId::Postgres, &["1", "a"]),
    (DialectId::Postgres, &["e", "'x'"]),
    (DialectId::MySql, &["b", "'01'"]),
    (DialectId::MySql, &["'a'", "'b'"]),
    (DialectId::Postgres, &["\"a\"", "\"b\""]),
    (DialectId::MySql, &["`a`", "`b`"]),
    (DialectId::Postgres, &["1", "-", "-", "1"]),
    (DialectId::Postgres, &["a", "/", "*", "b"]),
    (DialectId::Postgres, &["a", "<", "=", "b"]),
    (DialectId::Postgres, &["a", "=", ">", "b"]),
    (DialectId::Postgres, &["a", "!", "=", "b"]),
    (DialectId::Postgres, &["a", ":", ":", "int"]),
    (DialectId::MySql, &["@", "a"]),
    (DialectId::Sqlite, &["?", "1"]),
    (DialectId::Postgres, &["a", "[", "1", ":", "b", "]"]),
    (DialectId::Postgres, &["1", ".5"]),
    (DialectId::Postgres, &["1", "."]),
    (DialectId::MySql, &["@a", ".", "b"]),
    (DialectId::Postgres, &[".", "1"]),
    (DialectId::Sqlite, &["5.", "_utf8"]),
    (DialectId::Postgres, &["5.", ".", "5"]),
    (DialectId::Sqlite, &["$a", "(", "1", ")"]),
    (DialectId::Postgres, &["u", "&", "'x'"]),
];

/// `tokens` printed from a doc with no space between them (the printer adds what it needs).
fn printed(d: DialectId, tokens: &[&str]) -> String {
    let mut doc = Doc::new();
    let select = doc.text("SELECT");
    let space = doc.space();
    let mut parts = vec![select, space];
    parts.extend(tokens.iter().map(|t| doc.text(*t)));
    let root = doc.concat(parts);
    print(&doc, root, &PrintOptions::new(ctx(d)))
}

#[test]
fn needs_space_keeps_every_hazard_token_equivalent() {
    for (d, tokens) in HAZARDS {
        let spaced = format!("SELECT {}", tokens.join(" "));
        let joined = format!("SELECT {}", tokens.concat());
        assert_eq!(
            check(&spaced, &spaced, &ctx(*d), WhitespaceOnly),
            Ok(()),
            "{d:?} {tokens:?}: the example itself does not verify"
        );
        // The hazard is real: joined, the tokens change.
        assert!(
            check(&spaced, &joined, &ctx(*d), WhitespaceOnly).is_err(),
            "{d:?} {tokens:?}: joining is no hazard"
        );
        // The printer keeps them apart.
        let out = printed(*d, tokens);
        assert_eq!(
            check(&spaced, &out, &ctx(*d), WhitespaceOnly),
            Ok(()),
            "{d:?} {tokens:?} printed as {out:?}"
        );
    }
}

#[test]
fn needs_space_leaves_safe_neighbours_glued() {
    for (d, tokens, want) in [
        (
            DialectId::Postgres,
            &["count", "(", "*", ")"][..],
            "SELECT count(*)",
        ),
        (DialectId::Postgres, &["t", ".", "id"][..], "SELECT t.id"),
        (DialectId::Postgres, &["a", ","][..], "SELECT a,"),
        (
            DialectId::Postgres,
            &["x", "::", "int"][..],
            "SELECT x::int",
        ),
        (DialectId::MySql, &["t", ".", "order"][..], "SELECT t.order"),
        (DialectId::Postgres, &["(", "1", ")"][..], "SELECT (1)"),
        (
            DialectId::Postgres,
            &["a", "[", "1", "]"][..],
            "SELECT a[1]",
        ),
    ] {
        assert_eq!(printed(d, tokens), want);
    }
}

#[test]
fn needs_newline_ends_line_comments_and_keeps_continuations() {
    // A line comment emitted as text is always followed by a line break.
    let out = printed(DialectId::Postgres, &["1", "-- c", ","]);
    assert_eq!(out, "SELECT 1-- c\n,");
    assert_eq!(
        check("SELECT 1 -- c\n,", &out, &pg(), WhitespaceOnly),
        Ok(())
    );
    let out = printed(DialectId::MySql, &["1", "# c", ","]);
    assert_eq!(
        check("SELECT 1 # c\n,", &out, &mysql(), WhitespaceOnly),
        Ok(())
    );
    // Two PostgreSQL literals stay on two lines (one continued literal).
    let out = printed(DialectId::Postgres, &["'a'", "'b'"]);
    assert_eq!(out, "SELECT 'a'\n'b'");
    assert_eq!(
        check("SELECT 'a'\n'b'", &out, &pg(), WhitespaceOnly),
        Ok(())
    );
    // MySQL concatenates adjacent literals with or without a newline: a space is enough.
    assert_eq!(printed(DialectId::MySql, &["'a'", "'b'"]), "SELECT 'a' 'b'");
}

// ---------------------------------------------------------------------------------------------
// Minimal edits (SQL-FMT-01 step 9).

fn apply(text: &str, edits: &[sql_text::TextEdit]) -> String {
    let mut out = text.to_owned();
    for e in edits.iter().rev() {
        e.apply(&mut out).unwrap();
    }
    out
}

#[test]
fn minimal_edits_touch_only_whitespace_runs_and_keywords() {
    let original = "select  a,b /* c */ from t";
    let formatted = "SELECT a, b /* c */\nFROM t";
    let edits = verified_edits(original, formatted, &pg(), KeywordCaseOnly).unwrap();
    assert_eq!(apply(original, &edits), formatted);
    let deleted: Vec<&str> = edits
        .iter()
        .map(|e| &original[usize::from(e.delete.start())..usize::from(e.delete.end())])
        .collect();
    let inserted: Vec<&str> = edits.iter().map(|e| e.insert.as_str()).collect();
    assert_eq!(deleted, ["select", " ", "", " ", "from"]);
    assert_eq!(inserted, ["SELECT", "", " ", "\n", "FROM"]);
    // In order, not overlapping.
    assert!(
        edits
            .windows(2)
            .all(|w| w[0].delete.end() <= w[1].delete.start())
    );
}

#[test]
fn minimal_edits_move_a_comment_as_one_stretch() {
    for (original, formatted) in [
        ("select /* c */ 1", "select 1 /* c */"),
        ("SELECT 1 -- c\n, 2", "SELECT 1, -- c\n2"),
        ("  SELECT 1  ", "SELECT 1"),
        ("SELECT\r\n  1", "SELECT 1"),
    ] {
        let edits = minimal_edits(original, formatted, &pg()).unwrap();
        assert_eq!(apply(original, &edits), formatted, "{original:?}");
    }
}

#[test]
fn verified_edits_refuse_what_check_refuses() {
    assert!(matches!(
        verified_edits("SELECT 1 - -1", "SELECT 1 --1", &pg(), KeywordCaseOnly),
        Err(VerifyError::NotTokenEquivalent { .. })
    ));
    assert!(minimal_edits("SELECT a", "SELECT b", &pg()).is_err());
    simulate_unavailable_on_this_thread(true);
    let r = verified_edits("SELECT 1", "SELECT  1", &pg(), WhitespaceOnly);
    simulate_unavailable_on_this_thread(false);
    assert_eq!(r, Err(VerifyError::OracleUnavailable));
    assert_eq!(
        VerifyError::OracleUnavailable.skip_reason(),
        sql_fmt::SkipReason::OracleUnavailable
    );
    assert_eq!(
        VerifyError::FingerprintChanged.skip_reason(),
        sql_fmt::SkipReason::VerifyFailed
    );
}
