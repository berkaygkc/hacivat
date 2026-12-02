// ## m5-t48-redact
//! Task 48 (PF-11; R-M5-36): the history redaction pass. Dynamic SQL bodies are read again as
//! code, Unicode spaces separate a secret word from its value, a lone CR stays inside its psql
//! meta-command line, `Bearer` takes its credential after a tab or a control byte, and an
//! assignment to a secret-named column or setting (`dbpassword = …`) is a value position.
//!
//! Every fixture secret is built from parts (R-C0-4), so no secret-looking literal sits in the
//! source; each is asserted absent from what the history keeps.

use super::*;

/// A fixture secret, built from parts (R-C0-4).
pub(super) fn fx(tag: &str) -> String {
    ["Hv", tag, "q", "z"].concat()
}

/// `sql` is masked: the secret is gone from the history text, it is one of the record's
/// secrets, and the error scrub removes a server's echo of it.
#[track_caller]
pub(super) fn hidden(sql: &str, secret: &str) {
    let r = redact(sql);
    assert!(r.changed, "{sql:?}");
    assert!(!r.text.contains(secret), "{sql:?} → {:?}", r.text);
    assert!(
        r.secrets.iter().any(|s| s.contains(secret)),
        "{sql:?}: {secret} not among the secrets"
    );
    let (echo, _) = scrub(&format!("near '{secret}' at line 1"), &r.secrets);
    assert!(
        !echo.contains(secret),
        "{sql:?}: the echo keeps it: {echo:?}"
    );
}

/// The spans that would arm the save warning (`Value`, `ConnectionValue`), as text.
pub(super) fn warned(t: &str) -> Vec<String> {
    secret_spans(t)
        .into_iter()
        .filter(|(_, k)| *k != SecretSpanKind::Armed)
        .map(|(r, _)| t[r].to_owned())
        .collect()
}

/// Every range `redact` masks lies inside one `secret_spans` range.
pub(super) fn covered(text: &str) -> Result<(), String> {
    let mut masks = Vec::new();
    let mut secrets = Vec::new();
    scan_into(text, 0, 0, Readings::Full, &mut masks, &mut secrets);
    let spans = secret_spans(text);
    for m in &masks {
        if !spans
            .iter()
            .any(|(r, _)| r.start <= m.range.start && m.range.end <= r.end)
        {
            return Err(format!("{text:?}: {:?} not in {spans:?}", m.range));
        }
    }
    Ok(())
}

/// The Unicode spaces a copy from a web page or a chat carries between words (the M4b T6
/// review's probe list).
const UNICODE_SPACES: &[char] = &[
    '\u{a0}', '\u{85}', '\u{1680}', '\u{2000}', '\u{2002}', '\u{2007}', '\u{2009}', '\u{200a}',
    '\u{200b}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
];

#[test]
fn execute_immediate_identified_by_is_redacted() {
    let s = fx("48a");
    for sql in [
        format!("BEGIN EXECUTE IMMEDIATE 'CREATE USER u IDENTIFIED BY {s}'; END;"),
        format!("execute immediate 'ALTER USER u IDENTIFIED BY \"{s}\" ACCOUNT UNLOCK'"),
        format!(
            "BEGIN EXECUTE IMMEDIATE 'ALTER USER u IDENTIFIED BY ' || 'x'; EXECUTE IMMEDIATE 'CREATE USER v IDENTIFIED BY {s}'; END;"
        ),
        // MySQL: `PREPARE … FROM '…'`, the quote escaped by a backslash or doubled.
        format!("PREPARE st FROM 'CREATE USER u IDENTIFIED BY \\'{s}\\''"),
        format!("PREPARE st FROM 'ALTER USER u IDENTIFIED BY ''{s}'''"),
        format!("PREPARE st FROM \"SET @pw = '{s}'\""),
        // T-SQL `EXEC('…')`.
        format!("EXEC('ALTER SERVER s OPTIONS (SET api_key ''{s}'')')"),
        // A body kept in a variable first: its words give it away.
        format!("SET @q = 'CREATE USER u IDENTIFIED BY {s}'; PREPARE st FROM @q"),
    ] {
        hidden(&sql, &s);
    }
    // The statement around the body stays; the body is one masked string.
    let s = fx("48b");
    assert_eq!(
        redact(&format!(
            "EXECUTE IMMEDIATE 'CREATE USER u IDENTIFIED BY {s}'"
        ))
        .text,
        "EXECUTE IMMEDIATE '***'"
    );
    // A body without a secret is kept.
    for q in [
        "EXECUTE IMMEDIATE 'TRUNCATE TABLE t'",
        "PREPARE st FROM 'SELECT * FROM t WHERE a = ?'",
        "EXECUTE st USING @a",
    ] {
        assert_eq!(redact(q).text, q);
        assert!(!redact(q).changed, "{q}");
    }
}

#[test]
fn pg_execute_with_doubled_quotes_is_redacted() {
    let s = fx("48c");
    for sql in [
        format!("DO $$ BEGIN EXECUTE 'SET app.api_token = ''{s}'''; END $$"),
        format!(
            "DO $body$ BEGIN EXECUTE 'ALTER SERVER s OPTIONS (SET api_key ''{s}'')'; END $body$"
        ),
        format!(
            "DO LANGUAGE plpgsql $$BEGIN\n  EXECUTE format('%s', 'x');\n  EXECUTE 'ALTER USER MAPPING FOR u SERVER s OPTIONS (SET token ''{s}'')';\nEND$$"
        ),
        // An old-style function body in quotes: its doubled quotes doubled again.
        format!(
            "CREATE FUNCTION f() RETURNS void LANGUAGE plpgsql AS 'BEGIN EXECUTE ''ALTER SERVER s OPTIONS (SET api_key ''''{s}'''')''; END'"
        ),
    ] {
        hidden(&sql, &s);
    }
    let s = fx("48d");
    assert_eq!(
        redact(&format!(
            "DO $$ BEGIN EXECUTE 'SET app.api_token = ''{s}'''; END $$"
        ))
        .text,
        "DO '***'"
    );
    // A function body that runs no dynamic SQL with a secret is kept.
    let q = "DO $$ BEGIN EXECUTE 'VACUUM t'; END $$";
    assert_eq!(redact(q).text, q);
}

#[test]
fn nbsp_between_password_and_value_is_redacted() {
    let s = fx("48e");
    for &sp in UNICODE_SPACES {
        for sql in [
            format!("ALTER ROLE r PASSWORD{sp}'{s}'"),
            format!("CREATE USER u IDENTIFIED{sp}BY{sp}{s}"),
            format!("SET @pw{sp}:= '{s}'"),
            format!("PRAGMA{sp}key = '{s}'"),
            format!("SELECT '{s}'{sp}INTO{sp}@pw"),
            format!("-- password{sp}{s}\nSELECT 1"),
            format!("UPDATE t SET api_key{sp}={sp}{s}"),
        ] {
            hidden(&sql, &s);
        }
    }
    assert_eq!(
        redact(&format!("ALTER ROLE r PASSWORD\u{a0}'{s}'")).text,
        "ALTER ROLE r PASSWORD\u{a0}'***'"
    );
    // A value glued to the next word by a Unicode space is masked whole (the other reading).
    assert_eq!(
        redact(&format!("ALTER ROLE r PASSWORD {s}\u{a0}tail")).text,
        "ALTER ROLE r PASSWORD ***"
    );
    // Text without a secret word keeps its Unicode spaces and is not masked.
    for q in [
        "SELECT a,\u{a0}b FROM t WHERE c = 'x'",
        "UPDATE t SET note = 'İstanbul\u{a0}merkez' WHERE id\u{3000}= 1",
        "SELECT password\u{a0}FROM users",
    ] {
        assert_eq!(redact(q).text, q);
        assert!(!redact(q).changed, "{q:?}");
    }
}

#[test]
fn lone_cr_in_a_psql_meta_line_is_redacted() {
    let s = fx("48f");
    for sql in [
        format!("\\connect\rpassword={s}"),
        format!("\\set pw\r{s}"),
        format!("SELECT 1;\n\\c db\rpassword={s}\nSELECT 2"),
        format!("\\connect db\ruser=u\rpassword={s}"),
    ] {
        hidden(&sql, &s);
    }
    assert_eq!(
        redact(&format!("\\connect\rpassword={s}")).text,
        "\\connect ?"
    );
    assert_eq!(redact(&format!("\\set pw\r{s}")).text, "\\set ?");
    assert_eq!(
        redact(&format!("SELECT 1;\n\\c db\rpassword={s}\nSELECT 2")).text,
        "SELECT 1;\n\\c ?\nSELECT 2"
    );
    // A CRLF line end is no lone CR: the line reads as before.
    assert_eq!(
        redact(&format!("\\connect db u password={s}\r\nSELECT 2")).text,
        m3_base::redact(&format!("\\connect db u password={s}\r\nSELECT 2")).text
    );
}

#[test]
fn bearer_then_tab_is_redacted() {
    let t = fx("48g");
    for sep in ["\t", "\t\t", "\u{1}", "\u{1f}", "\u{a0}", "\u{3000}", " \t"] {
        for sql in [
            format!("SELECT http_get('https://h', 'Authorization: Bearer{sep}{t}')"),
            format!("INSERT INTO hooks (hdr) VALUES ('bearer{sep}{t}')"),
            format!("-- Authorization: Bearer{sep}{t}\nSELECT 1"),
        ] {
            hidden(&sql, &t);
        }
    }
    assert_eq!(
        redact(&format!("SELECT 'Authorization: Bearer\t{t}'")).text,
        "SELECT '***'"
    );
    // The word alone, or a bearer of a word that is no credential, is not.
    for q in ["SELECT 'bearer'", "SELECT 'the bearerless flow'"] {
        assert_eq!(redact(q).text, q);
    }
}

#[test]
fn update_set_dbpassword_value_is_redacted_and_warns() {
    let s = fx("48h");
    let quoted = format!("'{s}'");
    for sql in [
        format!("UPDATE t SET dbpassword = '{s}'"),
        format!("UPDATE t SET dbpassword='{s}' WHERE id = 1"),
        format!("SET sslpassword = '{s}'"),
        format!("SET sslpassword TO '{s}'"),
        format!("ALTER SYSTEM SET app.dbpassword TO '{s}'"),
        format!("ALTER ROLE r SET myapp.smtppassword = '{s}'"),
        format!("UPDATE cfg SET smtp_dbpassword = '{s}', host = 'h'"),
        format!("UPDATE t SET \"dbPassword\" = '{s}'"),
        format!("UPDATE t SET `dbpassword` = '{s}'"),
        format!("UPDATE t SET clientsecret = '{s}'"),
        format!("SET @dbpassword := '{s}'"),
    ] {
        hidden(&sql, &s);
        assert!(
            warned(&sql).contains(&quoted),
            "{sql}: no warning on the value: {:?}",
            secret_spans(&sql)
        );
    }
    // A bare value too.
    let sql = format!("UPDATE t SET newpwd = {s}");
    hidden(&sql, &s);
    assert_eq!(warned(&sql), std::slice::from_ref(&s));
    assert_eq!(
        redact(&format!(
            "UPDATE t SET dbpassword = '{s}' WHERE name = 'bob'"
        ))
        .text,
        "UPDATE t SET dbpassword = '***' WHERE name = '***'"
    );
    // A secret-named column that is read, compared with nothing, or only mentioned is kept.
    for q in [
        "SELECT dbpassword FROM t WHERE name = 'bob'",
        "SELECT * FROM t WHERE dbpassword IS NULL AND a = 'x'",
        "UPDATE t SET dbpassword_hash = 'x'",
        "UPDATE t SET passwordless = 'y'",
        "CREATE TABLE t (dbpassword text DEFAULT NULL, note text DEFAULT 'x')",
    ] {
        assert_eq!(redact(q).text, q, "{q}");
        assert!(secret_spans(q).is_empty(), "{q}");
    }
}

/// The M5 forms of this task, each with its secret.
fn m5_corpus() -> Vec<(String, String, bool)> {
    let s = fx("48i");
    // (text, secret, whether the secret arms the save warning)
    vec![
        (
            format!("EXECUTE IMMEDIATE 'CREATE USER u IDENTIFIED BY {s}'"),
            s.clone(),
            true,
        ),
        (
            format!("PREPARE st FROM 'ALTER USER u IDENTIFIED BY ''{s}'''"),
            s.clone(),
            true,
        ),
        (
            format!("PREPARE st FROM 'CREATE USER u IDENTIFIED BY \\'{s}\\''"),
            s.clone(),
            true,
        ),
        (
            format!("DO $$ BEGIN EXECUTE 'SET app.api_token = ''{s}'''; END $$"),
            s.clone(),
            true,
        ),
        (format!("ALTER ROLE r PASSWORD\u{a0}'{s}'"), s.clone(), true),
        (
            format!("CREATE USER u IDENTIFIED\u{3000}BY\u{2009}{s}"),
            s.clone(),
            true,
        ),
        (format!("-- password\u{a0}{s}\nSELECT 1"), s.clone(), false),
        (format!("\\connect\rpassword={s}"), s.clone(), true),
        (
            format!("SELECT 'Authorization: Bearer\t{s}'"),
            s.clone(),
            true,
        ),
        (format!("UPDATE t SET dbpassword = '{s}'"), s.clone(), true),
        (format!("SET sslpassword TO '{s}'"), s.clone(), true),
    ]
}

#[test]
fn secret_spans_and_redaction_agree() {
    // The scripts' marks and history use one scan: every masked range lies inside a span, every
    // occurrence of the secret lies inside one, and a value position arms the warning.
    for (t, s, warns) in m5_corpus() {
        covered(&t).unwrap();
        let spans = secret_spans(&t);
        for (at, _) in t.match_indices(&s) {
            assert!(
                spans
                    .iter()
                    .any(|(r, _)| r.start <= at && at + s.len() <= r.end),
                "{t:?}: {at} outside {spans:?}"
            );
        }
        let armed = warned(&t).iter().any(|w| w.contains(&s));
        assert_eq!(armed, warns, "{t:?}: {spans:?}");
        for (r, _) in &spans {
            assert!(t.get(r.clone()).is_some(), "{t:?}: {r:?}");
        }
    }
}

#[test]
fn vertical_tab_still_terminates() {
    // R-T6-1: a vertical tab is white space; the M5 readings must not bring the M3 hang back.
    let s = fx("48j");
    for sql in [
        format!("ALTER ROLE r PASSWORD\u{b}'{s}'"),
        format!("EXECUTE\u{b}IMMEDIATE\u{b}'CREATE USER u IDENTIFIED BY\u{b}{s}'"),
        format!("UPDATE t SET dbpassword\u{b}=\u{b}'{s}'"),
        format!("ALTER ROLE r PASSWORD\u{a0}\u{b}\u{3000}'{s}'"),
        format!("\\set pw\r\u{b}{s}"),
        format!("SELECT 'Bearer\u{b}{s}'"),
        format!("DO $$ BEGIN EXECUTE\u{b}'SET app.api_token = ''{s}'''; END $$"),
    ] {
        hidden(&sql, &s);
        let _ = secret_spans(&sql);
    }
    for q in [
        "SELECT\u{b}1",
        "\u{b}",
        "\u{a0}\u{b}\u{a0}",
        "EXECUTE\u{b}",
        "x\u{b}=\u{b}",
    ] {
        assert_eq!(redact(q).text, q, "{q:?}");
        let _ = secret_spans(q);
    }
}

#[test]
fn scrub_hides_a_secret_that_a_new_mask_cuts() {
    // Found by `hides_what_m3_hid`: the M5 readings mask part of a secret's occurrence in the
    // error text, so the whole-occurrence replacement no longer found the rest of it. The
    // occurrences are now found in the text itself.
    let s = ["s3", "cret"].concat();
    for t in [
        format!("'app.secret''{s}password=REPLACE"),
        format!(
            "ATTACH 'x.db' AS x KEY {s}dblink_connect('host=h password=() */SELECT crypt(-- password E''{s}\u{85}$$\u{18}"
        ),
    ] {
        super::m4b_t06_tests::same_as_m3(&t).unwrap();
    }
}

/// Task 48's vocabulary: the dynamic SQL heads, the glued names, the Unicode spaces, a lone CR,
/// `Bearer` and a tab, quotes and escapes (no vertical tab: M3 never returns on one).
const M5_VOCAB: &str = "PASSWORD|IDENTIFIED|BY|EXECUTE|IMMEDIATE|EXEC|PREPARE|FROM|DO|SET|TO|INTO|@pw|dbpassword|sslpassword|@dbpassword|\"dbPassword\"|`dbpassword`|api_key|:=|=|'|''|\\\\'|\"|`|\\$\\$|\\$t\\$|\\\\|\\\\connect|\\\\set|\r|\n| |\t|\\x{a0}|\\x{3000}|\\x{2009}|\\x{200b}|\\x{feff}|\\x{85}|\\x{1680}|Bearer|bearer\t|Bearer\\x{1}|;|,|\\(|\\)|--|/\\*|\\*/|#|password=|s3cret|tiger|x|1|İ|ı|ş";

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(3_000))]
    /// The M3 readings are still M3's, and production hides all that M3 hid, on Task 48's
    /// vocabulary too.
    #[test]
    fn m5_vocabulary_keeps_m3_and_hides_what_m3_hid(
        s in proptest::string::string_regex(&format!("({M5_VOCAB}){{0,40}}")).unwrap()
    ) {
        let check = super::m4b_t06_tests::same_as_m3(&s);
        proptest::prop_assert!(check.is_ok(), "{}", check.unwrap_err());
    }

    /// Every range the history masks lies inside a span, on character boundaries.
    #[test]
    fn m5_spans_cover_every_mask(
        s in proptest::string::string_regex(&format!("({M5_VOCAB}){{0,40}}")).unwrap()
    ) {
        let check = covered(&s);
        proptest::prop_assert!(check.is_ok(), "{}", check.unwrap_err());
        for (r, _) in secret_spans(&s) {
            proptest::prop_assert!(s.get(r.clone()).is_some(), "{s:?}: {r:?}");
        }
    }

    /// A hang guard with the vertical tab (R-T6-1) in Task 48's vocabulary.
    #[test]
    fn m5_vocabulary_with_vertical_tabs_never_hangs(
        s in proptest::string::string_regex(&format!("({M5_VOCAB}|\u{b}){{0,40}}")).unwrap()
    ) {
        let r = redact(&s);
        let _ = scrub(&s, &r.secrets);
        for (range, _) in secret_spans(&s) {
            proptest::prop_assert!(s.get(range).is_some());
        }
    }
}
// ## m5-t48-redact

// ## m5-ci-5
/// The proptest's CI failure (turkey-test, seed `4d2668f6…`; the GitHub log masked the
/// `password=` runs as `***`): M5 reads one secret, `password=password=`, in
/// `'password=password=password=\r` (M3 also read the inner `password=`). The error scrub
/// took the leftmost whole occurrence of it in the echo (the key and the first half of the
/// value) and went on after it, so the value's tail `password=` stayed in the scrubbed error.
/// Overlapping occurrences are now masked as one.
#[test]
fn m5_ci5_a_secret_overlapping_its_own_echo_is_scrubbed_whole() {
    let t = "'password=password=password=\r";
    super::m4b_t06_tests::same_as_m3(t).unwrap();
    let r = redact(t);
    let (echo, changed) = scrub(&format!("ERROR near '{t}' at line 1"), &r.secrets);
    assert!(changed);
    assert!(!echo.contains("password="), "{echo:?}");
    // The same with a given secret that overlaps itself, outside any SQL reading.
    let s = ["ab=", "ab="].concat();
    let (echo, _) = scrub("near 'ab=ab=ab=' at line 1", std::slice::from_ref(&s));
    assert_eq!(echo, "near '***' at line 1");
}

// ## m5-ci-5
/// What the same seed shrank to once the scrub was fixed: M3 hid the key `password=` too,
/// because it also read the inner `password=` as a secret, which M5 no longer does (the
/// documented echo loss). The key is no part of the secret's echo, so it may stay; the secret
/// (`\u{200b}password=password=`, and `password=password=` after the separator) may not.
#[test]
fn m5_ci5_an_inner_value_outside_its_secret_is_the_documented_echo_loss() {
    let t = "'password=\u{200b}password=password=\r";
    super::m4b_t06_tests::same_as_m3(t).unwrap();
    let r = redact(t);
    let (echo, _) = scrub(&format!("ERROR near '{t}' at line 1"), &r.secrets);
    assert_eq!(echo, "ERROR near ''password=***\r'***'");
}
// ## m5-ci-5
