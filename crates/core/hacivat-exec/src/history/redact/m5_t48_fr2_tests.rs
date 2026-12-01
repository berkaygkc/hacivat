// ## m5-t48-redact (fix round 2)
//! Task 48 fix round 2: wide `INSERT` column lists (I-A), comments past the depth limit (M1),
//! invisible characters inside words (M2), the string readers on folded text (M3),
//! `Authorization` schemes and secret-named headers (M4), the inner-value echo loss (M5), the
//! secret list's order (M6) and bare words in a secret column's place (M8). Fixture secrets are
//! built from parts (R-C0-4).

use super::m5_t48_tests::{covered, fx, hidden, warned};
use super::*;

/// `INSERT INTO t (c0, …, dbpassword at position at, …) VALUES (…)` with `n` columns.
fn wide_insert(n: usize, at: usize, secret: &str) -> String {
    let cols: Vec<String> = (0..n)
        .map(|i| {
            if i == at {
                "dbpassword".to_owned()
            } else {
                format!("c{i}")
            }
        })
        .collect();
    let vals: Vec<String> = (0..n)
        .map(|i| {
            if i == at {
                format!("'{secret}'")
            } else {
                format!("'v{i}'")
            }
        })
        .collect();
    format!(
        "INSERT INTO t ({}) VALUES ({})",
        cols.join(", "),
        vals.join(", ")
    )
}

#[test]
fn insert_positions_past_64_never_fail_open() {
    // I-A: the column bitset grows with the list (it was capped at 64 columns).
    let s = fx("48q");
    let quoted = format!("'{s}'");
    for (n, at) in [(70, 69), (70, 64), (200, 199), (200, 130), (200, 0)] {
        let sql = wide_insert(n, at, &s);
        hidden(&sql, &s);
        let w = warned(&sql);
        assert_eq!(
            w,
            std::slice::from_ref(&quoted),
            "{n} columns, secret at {at}"
        );
    }
    // The `SELECT` form too.
    let cols: Vec<String> = (0..199).map(|i| format!("c{i}")).collect();
    let vals: Vec<String> = (0..199).map(|i| format!("'v{i}'")).collect();
    let sql = format!(
        "INSERT INTO t ({}, dbpassword) SELECT {}, '{s}'",
        cols.join(", "),
        vals.join(", ")
    );
    hidden(&sql, &s);
    assert_eq!(warned(&sql), [quoted]);
}

#[test]
fn a_bare_word_in_a_secret_column_is_its_value() {
    // M8.
    let s = fx("48r");
    let sql = format!("INSERT INTO users (name, dbpassword) VALUES ('u', {s})");
    hidden(&sql, &s);
    assert_eq!(warned(&sql), std::slice::from_ref(&s));
    // `NULL`, `DEFAULT` and a function's name are no value.
    for q in [
        "INSERT INTO users (name, dbpassword) VALUES ('u', NULL)",
        "INSERT INTO users (name, dbpassword) VALUES ('u', DEFAULT)",
        "INSERT INTO users (name, dbpassword) VALUES ('u', now())",
    ] {
        assert!(warned(q).is_empty(), "{q}: {:?}", secret_spans(q));
        assert!(
            !redact(q)
                .secrets
                .iter()
                .any(|x| matches!(x.as_str(), "NULL" | "DEFAULT" | "now")),
            "{q}"
        );
    }
}

#[test]
fn a_comment_past_the_depth_limit_is_masked_whole() {
    // M1: comments inside comments four deep are not read; the M5 readings mask the innermost
    // whole instead of keeping it.
    let s = fx("48s");
    let sql = format!("-- a -- b -- c -- d password {s}\nSELECT 1");
    let r = redact(&sql);
    assert!(r.changed);
    assert!(!r.text.contains(s.as_str()), "{}", r.text);
    covered(&sql).unwrap();
    // A comment of ordinary depth keeps its text.
    let q = "-- a -- b plain words\nSELECT 1";
    assert_eq!(redact(q).text, q);
}

#[test]
fn invisible_characters_separate_unless_they_split_a_keyword() {
    // M2: every default-ignorable character gets U+200B's rule.
    let s = fx("48t");
    for sql in [
        format!("CREATE USER u IDENT\u{200d}IFIED BY {s}"),
        format!("CREATE USER u IDENT\u{ad}IFIED BY {s}"),
        format!("ALTER ROLE r PASSWORD\u{200d}{s}"),
        format!("ALTER ROLE r PASSWORD\u{2060}'{s}'"),
        format!("EXEC\u{200c}UTE IMMEDIATE 'CREATE USER u IDENTIFIED BY {s}'"),
    ] {
        hidden(&sql, &s);
    }
    // Ordinary words split by one stay as they are.
    for q in [
        "SELECT a\u{200d}FROM t WHERE b = 'x'",
        "SELECT 'x'\u{200c}AS y",
    ] {
        assert_eq!(redact(q).text, q);
    }
}

#[test]
fn string_readers_see_through_invisible_and_fullwidth_letters() {
    // M3: the pair, JSON and `Bearer` readers run on the folded content too.
    let s = fx("48u");
    for sql in [
        format!("SELECT 'host=h pass\u{200b}word={s}'"),
        format!("SELECT '{{\"api\u{200d}Key\": \"{s}\"}}'"),
        format!("SELECT 'Authorization: Ｂｅａｒｅｒ\t{s}'"),
        format!("SELECT 'ａｐｉ＿ｋｅｙ={s}'"),
    ] {
        hidden(&sql, &s);
    }
}

#[test]
fn any_authorization_scheme_and_secret_named_headers() {
    // M4.
    let s = fx("48v");
    for sql in [
        format!("SELECT http_get('https://h', 'Authorization: Digest {s}')"),
        format!("SELECT 'Proxy-Authorization: Token {s}'"),
        format!("SELECT 'authorization: Negotiate {s}'"),
        format!("SELECT '{{\"Authorization\": \"Bearer {s}\"}}'"),
        format!("SELECT 'X-Api-Key: {s}'"),
        format!("SELECT 'X-Auth-Token:{s}'"),
        format!("SELECT 'x-amz-security-token: {s}'"),
    ] {
        hidden(&sql, &s);
        assert!(
            warned(&sql).iter().any(|w| w.contains(s.as_str())),
            "{sql}: {:?}",
            secret_spans(&sql)
        );
    }
    // A scheme alone, a cast, a URI, an ordinary header or prose is kept.
    for q in [
        "SELECT 'the basic plan'",
        "SELECT 'Authorization: required'",
        "SELECT a::text, 'https://h/x' FROM t",
        "SELECT 'Content-Type: text/plain'",
        "SELECT 'note: the key is in the drawer'",
    ] {
        assert_eq!(redact(q).text, q);
        assert!(secret_spans(q).is_empty(), "{q}");
    }
}

#[test]
fn an_inner_value_is_no_secret_of_its_own() {
    // M5, the signed-off echo loss: in `password=password=x` the value is `password=x`; `x` is
    // not recorded on its own (the readers no longer read a pair inside a value they took), so
    // an echo of the whole value is removed and an echo of `x` alone is not.
    let s = fx("48w");
    let r = redact(&format!("\\c password=password={s}"));
    assert_eq!(r.text, "\\c ?");
    assert!(
        r.secrets.contains(&format!("password={s}")),
        "{:?}",
        r.secrets
    );
    let (whole, _) = scrub(&format!("near 'password={s}'"), &r.secrets);
    assert!(!whole.contains(s.as_str()), "{whole}");
    let (alone, _) = scrub(&format!("near \"{s}\""), &r.secrets);
    assert!(
        alone.contains(s.as_str()),
        "the documented residual changed: {alone}"
    );
}

#[test]
fn secrets_are_listed_once() {
    // M6: equal secrets of equal length are neighbours before `dedup`.
    let (a, b) = (fx("48x"), fx("48y"));
    let r = redact(&format!(
        "ALTER ROLE r PASSWORD '{a}'; ALTER ROLE q PASSWORD '{b}'; ALTER ROLE p PASSWORD '{a}'"
    ));
    let mut sorted = r.secrets.clone();
    sorted.dedup();
    assert_eq!(sorted.len(), r.secrets.len(), "{:?}", r.secrets);
    assert_eq!(r.secrets.iter().filter(|x| **x == a).count(), 1);
}
// ## m5-t48-redact (fix round 2)
