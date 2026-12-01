// ## m5-t48-redact (fix round 1)
//! The Task 48 reviewer's hostile corpus (92 statements over PostgreSQL, MySQL/MariaDB,
//! SQLite, SQL Server, Oracle, glued names, JSON and tokens, Unicode variants), adopted as
//! assertions. Each case's secret is built from parts (R-C0-4).
//!
//! Every case is hidden from the history text, except the residuals ADR 0009 `## m5-t48` lists
//! ([`RESIDUAL`]); every hidden case arms the save warning except [`QUIET`]; and the error
//! scrub removes a server's echo of the secret except in [`ECHOED`]. `m3_base::redact` is never
//! run on a vertical tab (it never returns on one).

use super::*;

fn sec() -> String {
    ["Hv", "Zq", "7x", "Wk"].concat()
}

/// Kept in the history text: the listed residuals (they need a parser, or a shape no lexer
/// rule tells from data).
const RESIDUAL: &[&str] = &[
    "pg_uri_slash_in_pw(resid)",
    "ms_sp_addlogin",
    "json_pass_short",
    "json_escaped_key",
    "copy_program_curl",
    "aws_pair_unnamed",
];

/// Hidden, but the save warning stays quiet: the value sits in a psql meta line, a
/// connection string's code read again, a body built at run time (the statement is armed, not
/// a value position), or past the depth limit (masked whole).
const QUIET: &[&str] = &[
    "pg_format_L_toplevel",
    "pg_do_execute_format_apikey",
    "pg_do_execute_concat_apikey",
    "pg_execute_concat_password_top",
    "pg_dyn_depth2_ident",
    "pg_dyn_depth3_token",
    "ora_dyn_depth4_identified",
    "psql_password_meta",
    "psql_setenv",
    "my_prepare_from_var_concat",
    "nbsp_inside_value_conninfo",
];

/// Hidden, but a server's echo of the bare secret stays in the error text: the recorded value
/// is longer than the echo (`E'…\'x'`, a URI user part with `:` or `%`), or the body was
/// masked whole at the depth limit and no value was read.
const ECHOED: &[&str] = &[
    "pg_estring_escape",
    "pg_uri_colon_in_pw",
    "pg_uri_pct_encoded",
    "pg_dyn_depth2_ident",
    "pg_dyn_depth3_token",
    "ora_dyn_depth4_identified",
];

fn warns(t: &str, s: &str) -> bool {
    let occ: Vec<Range<usize>> = t.match_indices(s).map(|(i, m)| i..i + m.len()).collect();
    secret_spans(t).iter().any(|(r, k)| {
        matches!(k, SecretSpanKind::Value | SecretSpanKind::ConnectionValue)
            && occ.iter().any(|o| r.start < o.end && o.start < r.end)
    })
}

#[test]
fn hostile_corpus() {
    let s = sec();
    let q4 = "''''";
    let q8 = "''''''''";
    let cases: Vec<(&str, String)> = vec![
        // PG
        (
            "pg_alter_user_with_password",
            format!("ALTER USER x WITH PASSWORD '{s}'"),
        ),
        (
            "pg_comments_between",
            format!("ALTER ROLE r /* c */ PASSWORD /* c */ '{s}'"),
        ),
        (
            "pg_line_comment_between",
            format!("ALTER ROLE r PASSWORD -- it's\n '{s}'"),
        ),
        (
            "pg_nested_comment_between",
            format!("ALTER ROLE r PASSWORD /* a /* b */ ' */ '{s}'"),
        ),
        (
            "pg_estring_escape",
            format!("ALTER ROLE r PASSWORD E'{s}\\'x'"),
        ),
        (
            "pg_dollar_tag",
            format!("ALTER ROLE r PASSWORD $pw${s}$pw$"),
        ),
        (
            "pg_uescape",
            format!("ALTER ROLE r PASSWORD U&'{s}' UESCAPE '!'"),
        ),
        (
            "pg_create_role_encrypted",
            format!("CREATE ROLE r LOGIN ENCRYPTED PASSWORD '{s}' VALID UNTIL '2030-01-01'"),
        ),
        (
            "pg_conninfo_sslpassword",
            format!("SELECT dblink_connect('host=h user=u sslpassword={s}')"),
        ),
        (
            "pg_uri_colon_in_pw",
            format!("SELECT dblink_connect('postgresql://u:p:{s}@h/db')"),
        ),
        (
            "pg_uri_pct_encoded",
            format!("SELECT dblink_connect('postgresql://u:%40{s}%3A@h/db')"),
        ),
        (
            "pg_uri_slash_in_pw(resid)",
            format!("SELECT dblink_connect('postgresql://u:a/{s}@h/db')"),
        ),
        (
            "pg_format_L_toplevel",
            format!("SELECT format('ALTER ROLE %I PASSWORD %L', 'r', '{s}')"),
        ),
        (
            "pg_do_execute_format_apikey",
            format!(
                "DO $$ BEGIN EXECUTE format('ALTER SERVER s OPTIONS (SET api_key %L)', '{s}'); END $$"
            ),
        ),
        (
            "pg_do_execute_concat_apikey",
            format!(
                "DO $$ BEGIN EXECUTE 'ALTER SERVER s OPTIONS (SET api_key ' || quote_literal('{s}') || ')'; END $$"
            ),
        ),
        (
            "pg_execute_concat_password_top",
            format!("EXECUTE 'ALTER ROLE r PASSWORD ' || quote_literal('{s}')"),
        ),
        (
            "pg_dyn_depth2_ident",
            format!(
                "DO $$ BEGIN EXECUTE 'DO $x$ BEGIN EXECUTE ''CREATE USER MAPPING FOR u SERVER s OPTIONS (token ''''{s}'''')''; END $x$'; END $$"
            ),
        ),
        (
            "pg_dyn_depth3_token",
            format!(
                "DO $a$ BEGIN EXECUTE 'DO $b$ BEGIN EXECUTE ''DO $c$ BEGIN EXECUTE {q4}SET app.api_token = {q8}{s}{q8}{q4}; END $c$''; END $b$'; END $a$"
            ),
        ),
        (
            "ora_dyn_depth4_identified",
            format!(
                "BEGIN EXECUTE IMMEDIATE 'BEGIN EXECUTE IMMEDIATE ''BEGIN EXECUTE IMMEDIATE {q4}BEGIN EXECUTE IMMEDIATE {q8}CREATE USER u IDENTIFIED BY {s}{q8}; END;{q4}; END;''; END;'; END;"
            ),
        ),
        (
            "ora_dyn_depth3_identified",
            format!(
                "BEGIN EXECUTE IMMEDIATE 'BEGIN EXECUTE IMMEDIATE ''BEGIN EXECUTE IMMEDIATE {q4}CREATE USER u IDENTIFIED BY {s}{q4}; END;''; END;'; END;"
            ),
        ),
        (
            "ora_qquote",
            format!("EXECUTE IMMEDIATE q'[CREATE USER u IDENTIFIED BY {s}]'"),
        ),
        (
            "pg_fn_body_sql_apikey",
            format!(
                "CREATE FUNCTION f() RETURNS void LANGUAGE sql AS 'UPDATE cfg SET api_key = ''{s}'''"
            ),
        ),
        ("psql_password_meta", format!("\\password {s}")),
        ("psql_setenv", format!("\\setenv PGPASSWORD {s}")),
        ("psql_meta_u2028", format!("\\connect\u{2028}password={s}")),
        (
            "psql_meta_crlf_then_sql",
            format!("\\c db\r\nALTER ROLE r PASSWORD '{s}'"),
        ),
        // MySQL / MariaDB
        (
            "my_identified_comments",
            format!("ALTER USER u IDENTIFIED /*c*/ BY /*c*/ '{s}'"),
        ),
        (
            "my_identified_hash_comment",
            format!("ALTER USER u IDENTIFIED # c\nBY '{s}'"),
        ),
        (
            "my_exec_comment_keyword",
            format!("ALTER USER u /*!IDENTIFIED*/ BY '{s}'"),
        ),
        (
            "my_exec_comment_value",
            format!("ALTER USER u IDENTIFIED BY /*!80000 '{s}' */"),
        ),
        ("my_set_password_eq", format!("SET PASSWORD = '{s}'")),
        (
            "my_set_password_fn",
            format!("SET PASSWORD FOR u@h = PASSWORD('{s}')"),
        ),
        (
            "maria_old_password",
            format!("SET PASSWORD FOR u = OLD_PASSWORD('{s}')"),
        ),
        (
            "maria_via_using",
            format!("CREATE USER u IDENTIFIED VIA ed25519 USING PASSWORD('{s}')"),
        ),
        (
            "my_2factor",
            format!("ALTER USER u ADD 2FACTOR IDENTIFIED WITH authentication_ldap_simple BY '{s}'"),
        ),
        (
            "my_backslash_desync",
            format!("SELECT 'a\\'; ALTER USER u IDENTIFIED BY '{s}'"),
        ),
        (
            "my_nobackslash_desync",
            format!("SELECT 'a\\\\'; ALTER USER u IDENTIFIED BY '{s}' -- '"),
        ),
        (
            "my_prepare_from_var_concat",
            format!(
                "SET @s = CONCAT('ALTER USER u IDENTIFIED BY ', QUOTE('{s}')); PREPARE st FROM @s; EXECUTE st"
            ),
        ),
        (
            "my_prepare_from_var_plain",
            format!("SET @s = 'ALTER USER u IDENTIFIED BY \\'{s}\\''; PREPARE st FROM @s"),
        ),
        (
            "my_prepare_dq",
            format!("PREPARE st FROM \"ALTER USER u IDENTIFIED BY '{s}'\""),
        ),
        (
            "my_grant_identified",
            format!("GRANT ALL ON *.* TO u IDENTIFIED BY '{s}'"),
        ),
        (
            "my_replication_source",
            format!("CHANGE REPLICATION SOURCE TO SOURCE_USER='u', SOURCE_PASSWORD='{s}'"),
        ),
        (
            "my_start_replica",
            format!("START REPLICA USER='u' PASSWORD='{s}'"),
        ),
        (
            "my_dollar_ident_desync",
            format!("SELECT 1 AS $a$; UPDATE t SET api_key = '{s}'; SELECT 1 AS $a$"),
        ),
        (
            "my_insert_set_dbpassword",
            format!("INSERT INTO t SET dbpassword = '{s}'"),
        ),
        ("my_user_var_quoted", format!("SET @`pw` = '{s}'")),
        // SQLite
        (
            "sqlite_pragma_comments",
            format!("PRAGMA /*c*/ key /*c*/ = '{s}'"),
        ),
        (
            "sqlite_pragma_quoted_name",
            format!("PRAGMA \"key\" = '{s}'"),
        ),
        (
            "sqlite_pragma_bracket_name",
            format!("PRAGMA [key] = '{s}'"),
        ),
        (
            "sqlite_pragma_schema_quoted",
            format!("PRAGMA main.\"rekey\" = '{s}'"),
        ),
        (
            "sqlite_attach_uri_key",
            format!("ATTACH DATABASE 'file:x.db?mode=rw&key={s}' AS x"),
        ),
        // MSSQL
        (
            "ms_create_login_n",
            format!("CREATE LOGIN l WITH PASSWORD = N'{s}', CHECK_POLICY = OFF"),
        ),
        (
            "ms_alter_login_old",
            format!("ALTER LOGIN l WITH PASSWORD = 'NewOne1x' OLD_PASSWORD = '{s}'"),
        ),
        ("ms_sp_addlogin", format!("EXEC sp_addlogin 'l', '{s}'")),
        (
            "ms_sp_executesql",
            format!("EXEC sp_executesql N'CREATE LOGIN l WITH PASSWORD = ''{s}'''"),
        ),
        (
            "ms_bracket_password",
            format!("UPDATE t SET [password] = '{s}'"),
        ),
        (
            "ms_bracket_dbpassword",
            format!("UPDATE t SET [dbpassword] = '{s}'"),
        ),
        (
            "ms_scoped_credential",
            format!("CREATE DATABASE SCOPED CREDENTIAL c WITH IDENTITY = 'u', SECRET = '{s}'"),
        ),
        (
            "ms_master_key",
            format!("CREATE MASTER KEY ENCRYPTION BY PASSWORD = '{s}'"),
        ),
        // Glued names / assignments
        (
            "insert_values_dbpassword",
            format!("INSERT INTO users (name, dbpassword) VALUES ('u', '{s}')"),
        ),
        (
            "insert_values_password",
            format!("INSERT INTO users (name, password) VALUES ('u', '{s}')"),
        ),
        (
            "named_arg_dbpassword",
            format!("SELECT f(dbpassword => '{s}')"),
        ),
        (
            "set_dbpassword_concat_fn",
            format!("UPDATE t SET dbpassword = CONCAT('{s}')"),
        ),
        (
            "pg_alter_system_quoted",
            format!("ALTER SYSTEM SET \"app.dbpassword\" = '{s}'"),
        ),
        // JSON / tokens
        (
            "json_password",
            format!("INSERT INTO cfg VALUES ('{{\"password\": \"{s}\"}}')"),
        ),
        (
            "json_pass_short",
            format!("INSERT INTO cfg VALUES ('{{\"pass\": \"{s}\"}}')"),
        ),
        (
            "json_escaped_key",
            format!("INSERT INTO cfg VALUES ('{{\"pass\\u0077ord\": \"{s}\"}}')"),
        ),
        (
            "json_newline_sep",
            format!("INSERT INTO cfg VALUES ('{{\"api_key\"\n:\n\"{s}\"}}')"),
        ),
        (
            "basic_auth",
            format!("SELECT http_get('https://h', 'Authorization: Basic {s}')"),
        ),
        (
            "bearer_zwsp",
            format!("SELECT 'Authorization: Bearer\u{200b}{s}'"),
        ),
        (
            "bearer_wordjoiner",
            format!("SELECT 'Authorization: Bearer\u{2060}{s}'"),
        ),
        (
            "bearer_crlf",
            format!("SELECT 'Authorization: Bearer\r\n{s}'"),
        ),
        (
            "bearer_colon_nospace",
            format!("SELECT '{{\"Authorization\":\"Bearer {s}\"}}'"),
        ),
        // Newline / Unicode variants
        ("nl_crlf", format!("ALTER ROLE r PASSWORD\r\n'{s}'")),
        ("nl_u2028", format!("ALTER ROLE r PASSWORD\u{2028}'{s}'")),
        ("nl_nel", format!("ALTER ROLE r PASSWORD\u{85}'{s}'")),
        (
            "zwsp_inside_keyword",
            format!("ALTER ROLE r PASS\u{200b}WORD '{s}'"),
        ),
        (
            "zwj_inside_keyword",
            format!("ALTER ROLE r PASS\u{200d}WORD '{s}'"),
        ),
        (
            "soft_hyphen_in_keyword",
            format!("ALTER ROLE r PASS\u{ad}WORD '{s}'"),
        ),
        (
            "fullwidth_keyword",
            format!("ALTER ROLE r ＰＡＳＳＷＯＲＤ '{s}'"),
        ),
        (
            "fullwidth_identified",
            format!("CREATE USER u ＩＤＥＮＴＩＦＩＥＤ BY '{s}'"),
        ),
        (
            "nbsp_inside_value_conninfo",
            format!("SELECT dblink_connect('host=h password=\u{a0}{s}')"),
        ),
        (
            "ideographic_before_eq",
            format!("UPDATE t SET dbpassword\u{3000}=\u{3000}'{s}'"),
        ),
        (
            "vt_ff_between",
            format!("ALTER ROLE r PASSWORD\u{b}\u{c}'{s}'"),
        ),
        (
            "pg_fn_body_dollar_apikey",
            format!(
                "CREATE FUNCTION f() RETURNS void LANGUAGE sql AS $$UPDATE cfg SET api_key = '{s}'$$"
            ),
        ),
        (
            "pg_fn_body_quoted_token",
            format!(
                "CREATE FUNCTION f() RETURNS void LANGUAGE sql AS 'SELECT set_config(''app.token'', ''{s}'', false)'"
            ),
        ),
        (
            "sqlite_bracket_dbpassword",
            format!("UPDATE t SET [dbpassword] = '{s}'"),
        ),
        (
            "insert_select_dbpassword",
            format!("INSERT INTO t (dbpassword) SELECT '{s}'"),
        ),
        (
            "copy_program_curl",
            format!("COPY t FROM PROGRAM 'curl -u u:{s} https://h'"),
        ),
        (
            "aws_pair_unnamed",
            format!(
                "INSERT INTO creds VALUES ('{}', '{s}')",
                ["AK", "IA", "QZ7X", "WK9P", "MN2R", "TY4U"].concat()
            ),
        ),
        (
            "aws_cli_env",
            format!("COPY t FROM PROGRAM 'AWS_SECRET_ACCESS_KEY={s} aws s3 cp s3://b/k -'"),
        ),
        (
            "tab_identified",
            format!("CREATE USER u IDENTIFIED\tBY\t{s}"),
        ),
    ];
    assert_eq!(cases.len(), 92);
    let mut failures = Vec::new();
    for (label, t) in &cases {
        let r = redact(t);
        let kept = r.text.contains(s.as_str());
        let (echo, _) = scrub(&format!("ERROR near '{s}' at line 1"), &r.secrets);
        let echoed = echo.contains(s.as_str());
        let warned = warns(t, &s);
        let residual = RESIDUAL.contains(label);
        // Never weaker than M3 (a vertical tab hangs M3's scan).
        if kept && !t.contains('\u{b}') && !m3_base::redact(t).text.contains(s.as_str()) {
            failures.push(format!("{label}: M3 hid it, M5 keeps it"));
        }
        if kept != residual {
            failures.push(format!(
                "{label}: kept={kept}, residual={residual}: {:?}",
                r.text
            ));
        }
        if !residual && warned == QUIET.contains(label) {
            failures.push(format!("{label}: warned={warned}"));
        }
        if !residual && echoed != ECHOED.contains(label) {
            failures.push(format!("{label}: echoed={echoed}: {echo:?}"));
        }
        for (range, _) in secret_spans(t) {
            if t.get(range.clone()).is_none() {
                failures.push(format!("{label}: span {range:?} cuts a character"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn scrub_removes_whole_echoes_only() {
    let s = sec();
    let r = redact(&format!("ALTER ROLE r PASSWORD '{s}'"));
    // Whole echoes are removed, quoted or in prose.
    for e in [
        format!("ERROR: near \"{s}\""),
        format!("ERROR near 'PASSWORD {s}' "),
        format!("ERROR: password {s} invalid"),
        format!("ERROR near '{s}\u{a0}' at line 1"),
    ] {
        let (o, _) = scrub(&e, &r.secrets);
        assert!(!o.contains(s.as_str()), "{e:?} -> {o:?}");
    }
    // A secret glued to other word characters, or cut short, stays (M3's partial-echo limit).
    for e in [
        format!("ERROR near '{s}tail'"),
        format!("ERROR near 'x{s}'"),
        format!("ERROR near '{}'", &s[..5]),
    ] {
        let (o, _) = scrub(&e, &r.secrets);
        assert_eq!(o, e);
    }
}

fn merged(text: &str, readings: Readings) -> Vec<Range<usize>> {
    let mut masks = Vec::new();
    let mut secrets = Vec::new();
    scan_into(text, 0, 0, readings, &mut masks, &mut secrets);
    let mut r: Vec<Range<usize>> = masks.into_iter().map(|m| m.range).collect();
    r.sort_by_key(|x| (x.start, std::cmp::Reverse(x.end)));
    let mut out: Vec<Range<usize>> = Vec::new();
    for m in r {
        match out.last_mut() {
            Some(l) if m.start < l.end => l.end = l.end.max(m.end),
            _ => out.push(m),
        }
    }
    out
}

/// The union claim, directly: every range M3's readings mask lies inside a range production
/// masks, and no secret M3's readings hid comes back in production's text (60,000 generated
/// texts with vertical tabs, Unicode spaces, brackets and the M5 heads).
#[test]
fn m4b_masks_are_inside_full_masks() {
    const P: &[&str] = &[
        "ALTER ROLE r PASSWORD ",
        "IDENTIFIED BY ",
        "EXECUTE IMMEDIATE ",
        "PREPARE s FROM ",
        "EXEC(",
        "DO ",
        "$$",
        "$t$",
        "'",
        "''",
        "\\'",
        "\"",
        "`",
        "[",
        "]",
        "--",
        "#",
        "/*",
        "*/",
        "/*!80000 ",
        "\n",
        "\r",
        " ",
        "\t",
        "\u{a0}",
        "\u{3000}",
        "\u{200b}",
        "\u{feff}",
        "\u{85}",
        "\u{b}",
        "dbpassword",
        "sslpassword",
        "@dbpassword",
        "\"dbPassword\"",
        "=",
        ":=",
        " TO ",
        ";",
        ",",
        "(",
        ")",
        "Bearer",
        "bearer\t",
        "password=",
        "api_key",
        "token",
        "PRAGMA key",
        "INTO @pw",
        "x",
        "s3cret",
        "tiger",
        "\\connect ",
        "İ",
        "ş",
        "a$",
        "E'",
        "U&'",
        "://u:p@h",
        "{\"apiKey\":\"",
        "INSERT INTO t (",
        "VALUES (",
        "SELECT ",
        "CREATE FUNCTION f() AS ",
        "Authorization: Basic ",
        "\u{2060}",
        "PASS\u{200d}WORD ",
    ];
    let mut state: u64 = 0x1234_5678_9abc_def1;
    let mut next = move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    };
    let mut bad = Vec::new();
    for case in 0..60_000u32 {
        let len = (next() % 30) as usize;
        let mut t = String::new();
        for _ in 0..len {
            t.push_str(P[(next() as usize) % P.len()]);
        }
        let old = merged(&t, Readings::M4b);
        let new = merged(&t, Readings::Full);
        for o in &old {
            if !new.iter().any(|n| n.start <= o.start && o.end <= n.end) {
                bad.push(format!("case {case} {t:?}: {o:?} not in {new:?}"));
            }
        }
        let (a, b) = (redact_with(&t, Readings::M4b), redact(&t));
        for s in &a.secrets {
            if s != "x" && !a.text.contains(s.as_str()) && b.text.contains(s.as_str()) {
                bad.push(format!(
                    "case {case} {t:?}: {s:?} m4b={:?} full={:?}",
                    a.text, b.text
                ));
            }
        }
        if bad.len() > 5 {
            break;
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
// ## m5-t48-redact (fix round 1)
