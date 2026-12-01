// ## m5-t48-redact (fix round 1)
//! Task 48 fix round 1: the review's Important findings (I1, I2: linear time; I3: `INSERT`
//! column lists) and its minors (bodies that end on a secret word, the depth limit failing
//! closed, bracketed and quoted names, invisible and fullwidth letters, `Basic`, word joiners,
//! unescaped bodies, `E''` values, Unicode spaces next to an echo). Fixture secrets are built
//! from parts (R-C0-4).

use super::m5_t48_tests::{covered, fx, hidden, warned};
use super::*;

/// `unit` repeated to about `n` bytes between `wrap.0` and `wrap.1`.
fn repeated(unit: &str, wrap: (&str, &str), n: usize) -> String {
    let mut t = String::from(wrap.0);
    while t.len() < n {
        t.push_str(unit);
    }
    t.push_str(wrap.1);
    t
}

/// The bytes the scan's loops examine for `redact`, `scrub` and `secret_spans` of `t`.
fn steps(t: &str) -> u64 {
    let _ = take_steps();
    let r = redact(t);
    let _ = scrub(t, &r.secrets);
    let _ = secret_spans(t);
    take_steps()
}

#[test]
fn hostile_shapes_scan_in_linear_time() {
    // I1 (a word scanned to its end and back at every Unicode space) and I2 (a `Bearer` value
    // or a pair's value scanned to the end of the text at every repetition). Counted, not
    // timed, so the test cannot be flaky: quadratic work grows 16 times from n to 4n, linear
    // work 4 times.
    let shapes: &[(&str, &str, (&str, &str))] = &[
        ("nbsp words", "a\u{a0}", ("", "")),
        (
            "Turkish words",
            "şifre\u{a0}",
            ("SELECT 1 FROM t WHERE ", ""),
        ),
        (
            "CJK comment",
            "\u{6f22}\u{5b57}\u{3000}",
            ("-- ", "\nSELECT 1"),
        ),
        ("ZWSP halves", "PASS\u{200b}", ("", "")),
        ("bearer control, string", "bearer\u{1}", ("SELECT '", "'")),
        ("bearer ZWSP, string", "bearer\u{200b}", ("SELECT '", "'")),
        (
            "bearer control, comment",
            "bearer\u{1}",
            ("-- ", "\nSELECT 1"),
        ),
        (
            "basic chain",
            "Authorization: Basic\u{1}",
            ("SELECT '", "'"),
        ),
        ("pair chain, string", "a_password=", ("SELECT '", "'")),
        ("key chain, meta", "password=", ("\\c ", "")),
        (
            "glued assignment chain",
            "dbpassword=",
            ("UPDATE t SET ", ""),
        ),
        ("dynamic strings", "EXECUTE 'IDENTIFIED BY x' ", ("", "")),
        ("doubled quotes", "''", ("EXECUTE '", "'")),
        ("backslashes", "\\'", ("PREPARE s FROM '", "'")),
        ("open comments", "/*", ("", "")),
        (
            "insert rows",
            "('u', 'v'), ",
            ("INSERT INTO t (name, dbpassword) VALUES ", "('u', 'v')"),
        ),
        // ## m5-t48-redact (fix round 2, I-B): minified JSON; the URI user back-scan was
        // unbounded. And the header and `Authorization` readers (M4).
        (
            "minified JSON chain",
            "\"api_token\":\"x\",",
            ("SELECT '{", "\"a\":1}'"),
        ),
        (
            "minified JSON, no comma",
            "\"api_token\":\"x\"",
            ("SELECT '{", "}'"),
        ),
        ("header chain", "X-Api-Key:", ("SELECT '", "'")),
        (
            "authorization chain",
            "Authorization: Basic",
            ("SELECT '", "'"),
        ),
        ("colon run", "a:", ("SELECT 'password ", "'")),
        ("ignorable words", "a\u{200d}", ("", "")),
        (
            "wide insert",
            "c, ",
            ("INSERT INTO t (", "dbpassword) VALUES ('x')"),
        ),
    ];
    for &(name, unit, wrap) in shapes {
        let small = steps(&repeated(unit, wrap, 16 * 1024));
        let large = steps(&repeated(unit, wrap, 64 * 1024));
        assert!(small > 0, "{name}: nothing counted");
        assert!(
            large <= small * 6,
            "{name}: {small} steps for 16 KiB, {large} for 64 KiB (not linear)"
        );
    }
}

#[test]
fn an_insert_column_list_arms_its_values() {
    // I3: a column that names a secret's value marks its position in each row and in the
    // `SELECT` list: that value is masked, is a secret and warns; the statement is armed.
    let s = fx("48k");
    let quoted = format!("'{s}'");
    for sql in [
        format!("INSERT INTO users (name, dbpassword) VALUES ('u', '{s}')"),
        format!("INSERT INTO users (name, dbpassword) VALUES ('u', '{s}'), ('v', '{s}')"),
        format!("INSERT INTO users (name, \"dbPassword\", note) VALUES ('u', '{s}', 'n')"),
        format!("INSERT INTO users (`name`, `sslpassword`) VALUES ('u', '{s}')"),
        format!("REPLACE INTO users (name, password) VALUES ('u', '{s}')"),
        format!("INSERT INTO users (name, api_key) VALUES (lower('u'), '{s}')"),
        format!("INSERT INTO t (dbpassword) SELECT '{s}'"),
        format!("INSERT INTO t (name, dbpassword) SELECT 'u', '{s}' FROM dual"),
        format!(
            "MERGE INTO t USING s ON t.id = s.id WHEN NOT MATCHED THEN INSERT (id, dbpassword) VALUES (1, '{s}')"
        ),
    ] {
        hidden(&sql, &s);
        let w = warned(&sql);
        assert!(w.contains(&quoted), "{sql}: {:?}", secret_spans(&sql));
        // Only the secret column's value warns.
        assert!(w.iter().all(|x| *x == quoted), "{sql}: {w:?}");
    }
    assert_eq!(
        redact(&format!(
            "INSERT INTO users (name, dbpassword) VALUES ('u', '{s}')"
        ))
        .text,
        "INSERT INTO users (name, dbpassword) VALUES ('***', '***')"
    );
    // A column that only mentions a secret, or none, arms nothing.
    for q in [
        "INSERT INTO users (name, dbpassword_hash) VALUES ('u', 'h')",
        "INSERT INTO users (name, note) VALUES ('u', 'n')",
        "INSERT INTO t SELECT 'a', 'b'",
    ] {
        assert_eq!(redact(q).text, q);
        assert!(secret_spans(q).is_empty(), "{q}: {:?}", secret_spans(q));
    }
}

#[test]
fn a_body_that_ends_on_a_secret_word_arms_its_statement() {
    // A dynamic body built by concatenation or `format`: the strings after it are masked and
    // are secrets for the error scrub.
    let s = fx("48l");
    for sql in [
        format!("EXECUTE 'ALTER ROLE r PASSWORD ' || quote_literal('{s}')"),
        format!(
            "DO $$ BEGIN EXECUTE format('ALTER SERVER s OPTIONS (SET api_key %L)', '{s}'); END $$"
        ),
        format!("SELECT format('ALTER ROLE %I PASSWORD %L', 'r', '{s}')"),
        format!("SET @q = CONCAT('ALTER USER u IDENTIFIED BY ', QUOTE('{s}')); PREPARE st FROM @q"),
    ] {
        hidden(&sql, &s);
    }
}

#[test]
fn a_body_past_the_depth_limit_is_masked_whole() {
    // Fail closed: code quoted four levels deep is not read, so its string is masked whole.
    let s = fx("48m");
    let (q4, q8) = ("''''", "''''''''");
    for sql in [
        format!(
            "BEGIN EXECUTE IMMEDIATE 'BEGIN EXECUTE IMMEDIATE ''BEGIN EXECUTE IMMEDIATE {q4}BEGIN EXECUTE IMMEDIATE {q8}CREATE USER u IDENTIFIED BY {s}{q8}; END;{q4}; END;''; END;'; END;"
        ),
        format!(
            "DO $a$ BEGIN EXECUTE 'DO $b$ BEGIN EXECUTE ''DO $c$ BEGIN EXECUTE {q4}SET app.api_token = {q8}{s}{q8}{q4}; END $c$''; END $b$'; END $a$"
        ),
    ] {
        let r = redact(&sql);
        assert!(r.changed, "{sql}");
        assert!(!r.text.contains(s.as_str()), "{sql} → {}", r.text);
        covered(&sql).unwrap();
    }
}

#[test]
fn brackets_quoted_pragmas_and_quoted_variables_are_values() {
    let s = fx("48n");
    let quoted = format!("'{s}'");
    for sql in [
        format!("UPDATE t SET [password] = '{s}'"),
        format!("UPDATE t SET [dbpassword] = '{s}'"),
        format!("PRAGMA [key] = '{s}'"),
        format!("PRAGMA \"key\" = '{s}'"),
        format!("PRAGMA main.\"rekey\" = '{s}'"),
        format!("SET @`pw` = '{s}'"),
        format!("SELECT f(dbpassword => '{s}')"),
        format!("UPDATE t SET dbpassword = CONCAT('{s}')"),
    ] {
        hidden(&sql, &s);
        assert!(
            warned(&sql).contains(&quoted),
            "{sql}: {:?}",
            secret_spans(&sql)
        );
    }
}

#[test]
fn invisible_and_fullwidth_letters_do_not_hide_a_keyword() {
    let s = fx("48o");
    for sql in [
        format!("ALTER ROLE r PASS\u{200b}WORD '{s}'"),
        format!("ALTER ROLE r PASS\u{200d}WORD '{s}'"),
        format!("ALTER ROLE r PASS\u{ad}WORD '{s}'"),
        format!("ALTER ROLE r PASS\u{2060}WORD '{s}'"),
        format!("ALTER ROLE r ＰＡＳＳＷＯＲＤ '{s}'"),
        format!("CREATE USER u ＩＤＥＮＴＩＦＩＥＤ BY '{s}'"),
        format!("CREATE USER u IDENT\u{200b}IFIED BY {s}"),
    ] {
        hidden(&sql, &s);
        assert!(!warned(&sql).is_empty(), "{sql}");
    }
    // A zero-width space between two ordinary words still separates them.
    let q = "SELECT a\u{200b}FROM t WHERE b = 'x'";
    assert_eq!(redact(q).text, q);
}

#[test]
fn basic_auth_word_joiners_and_unescaped_bodies() {
    let s = fx("48p");
    for sql in [
        format!("SELECT http_get('https://h', 'Authorization: Basic {s}')"),
        format!("SELECT '{{\"Authorization\": \"Basic {s}\"}}'"),
        format!("SELECT 'Authorization: Bearer\u{2060}{s}'"),
        format!(
            "CREATE FUNCTION f() RETURNS void LANGUAGE sql AS 'UPDATE cfg SET api_key = ''{s}'''"
        ),
        format!(
            "CREATE FUNCTION f() RETURNS void LANGUAGE sql AS 'SELECT set_config(''app.token'', ''{s}'', false)'"
        ),
    ] {
        hidden(&sql, &s);
    }
    // `basic` alone is a word, not a credential's prefix.
    for q in ["SELECT 'the basic plan'", "SELECT 'basic auth is off'"] {
        assert_eq!(redact(q).text, q);
    }
    // An `E''` value is a secret as the server reads it too (`'` for `\'`).
    let r = redact(&format!("ALTER ROLE r PASSWORD E'{s}\\'x'"));
    assert!(r.secrets.contains(&format!("{s}'x")), "{:?}", r.secrets);
    // A Unicode space is no word character next to a secret in an echo.
    let (o, _) = scrub(
        &format!("near '{s}\u{a0}x' at line 1"),
        std::slice::from_ref(&s),
    );
    assert!(!o.contains(s.as_str()), "{o:?}");
}
// ## m5-t48-redact (fix round 1)
