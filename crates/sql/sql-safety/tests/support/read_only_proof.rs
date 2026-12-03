//! ## m5-t26 (fix round 4, review 1 M-2): what `relaxed.toml`'s Docker leg
//! (`hacivat-exec/tests/docker_m5_bypass.rs` `relaxed_rows_execute_read_only_on_the_server`) can
//! prove read-only by running a statement in a read-only transaction, and what `switch_props.rs`'s
//! admission refuses. Shared by both files with `#[path]` (no crate edge).
//!
//! An allow-shape, not a deny-list: the statement is read with our lexer (comments, hints and
//! whitespace dropped, so `INTO /*c*/ OUTFILE` is `INTO OUTFILE`) and must be one lone `SELECT`,
//! `WITH`, `VALUES`, `TABLE` or `SHOW`; no `:=`, no user or system variable written, no `INTO`, no
//! `FOR` (locking clauses, `NEXT VALUE FOR`), no executable comment; and every call (a name
//! followed by `(`) a function of [`READ_SAFE_FUNCTIONS`] or a structural keyword. Anything else
//! (a session or server function, `BENCHMARK`, `pg_sleep_for`, `pg_terminate_backend`,
//! `lo_export`, a `pg_temp` routine, `ATTACH`, `PRAGMA`, `DO`) is refused: the leg would prove
//! nothing about it.

#![allow(dead_code)]

use sql_dialect::{DialectCtx, DialectId, LexModes, lex_profile};
use sql_lexer::{LexState, TokenKind, lex};

/// Functions that only compute from their arguments (no session, server, lock, sequence, file or
/// time-wasting effect), any case.
pub const READ_SAFE_FUNCTIONS: &[&str] = &[
    "ABS",
    "AVG",
    "CAST",
    "CEIL",
    "CEILING",
    "CHAR_LENGTH",
    "COALESCE",
    "CONCAT",
    "COUNT",
    "FLOOR",
    "GREATEST",
    "IFNULL",
    "LEAST",
    "LENGTH",
    "LOWER",
    "LTRIM",
    "MAX",
    "MIN",
    "MOD",
    "NULLIF",
    "REPLACE",
    "ROUND",
    "RTRIM",
    "SUBSTR",
    "SUBSTRING",
    "SUM",
    "TRIM",
    "UPPER",
];

/// Keywords a `(` may follow without being a call.
const STRUCTURAL: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "AS",
    "BY",
    "CASE",
    "DISTINCT",
    "ELSE",
    "EXCEPT",
    "EXISTS",
    "FROM",
    "IN",
    "INTERSECT",
    "JOIN",
    "LATERAL",
    "NOT",
    "ON",
    "OR",
    "OVER",
    "SELECT",
    "SOME",
    "THEN",
    "UNION",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
];

/// The statement heads the leg proves.
const LEADS: [&str; 5] = ["SELECT", "WITH", "VALUES", "TABLE", "SHOW"];

/// Words a provable read never holds: `INTO` (a file, a variable or a table), `FOR` (row locks,
/// `NEXT VALUE FOR`), `SET`, `LOCK`, `PROCEDURE` (MySQL `PROCEDURE ANALYSE`).
const REFUSED_WORDS: &[&str] = &["INTO", "FOR", "SET", "LOCK", "PROCEDURE"];

/// The dialect a `relaxed.toml` row names.
pub fn dialect_named(s: &str) -> Option<DialectId> {
    match s {
        "pg" => Some(DialectId::Postgres),
        "mysql" => Some(DialectId::MySql),
        "mariadb" => Some(DialectId::MariaDb),
        "sqlite" => Some(DialectId::Sqlite),
        _ => None,
    }
}

/// Why `sql` on `dialect` cannot be proved read-only by the Docker leg; `None`: provable.
pub fn read_only_proof_refusal(dialect: &str, sql: &str) -> Option<String> {
    let Some(d) = dialect_named(dialect) else {
        return Some(format!("dialect {dialect:?}"));
    };
    let dc = DialectCtx::new(d, None);
    let Ok(profile) = lex_profile(&dc) else {
        return Some("no lexer profile".into());
    };
    let lexed = lex(sql, profile, LexModes::default_for(d), &LexState::Initial);
    if !lexed.errors().is_empty() {
        return Some("a lexing error".into());
    }
    let toks: Vec<(TokenKind, String)> = (0..lexed.len())
        .filter(|&i| !lexed.is_trivia(i))
        .map(|i| {
            let r = lexed.range(i);
            let text = &sql[usize::from(r.start())..usize::from(r.end())];
            (lexed.kind(i), text.to_ascii_uppercase())
        })
        .collect();
    // One lone statement (a trailing `;` aside).
    let body: &[(TokenKind, String)] = match toks.split_last() {
        Some(((TokenKind::Semicolon, _), rest)) => rest,
        _ => &toks,
    };
    if body.is_empty() {
        return Some("no statement".into());
    }
    if body.iter().any(|(k, _)| *k == TokenKind::Semicolon) {
        return Some("more than one statement".into());
    }
    match &body[0] {
        (TokenKind::Word, w) if LEADS.contains(&w.as_str()) => {}
        (_, w) => {
            return Some(format!(
                "not a lone SELECT, WITH, VALUES, TABLE or SHOW ({w})"
            ));
        }
    }
    for (i, (k, w)) in body.iter().enumerate() {
        match k {
            TokenKind::ExecutableComment | TokenKind::ClientCommand | TokenKind::Unknown => {
                return Some(format!("{k:?}"));
            }
            TokenKind::Op if w == ":=" => return Some(":=".into()),
            TokenKind::Word if REFUSED_WORDS.contains(&w.as_str()) => return Some(w.clone()),
            _ => {}
        }
        // A call: a name right before `(`.
        if body
            .get(i + 1)
            .is_some_and(|(n, _)| *n == TokenKind::LParen)
        {
            let call = match k {
                TokenKind::Word => {
                    !STRUCTURAL.contains(&w.as_str()) && !LEADS.contains(&w.as_str())
                }
                // A quoted, variable or other name before `(` is a call we cannot read.
                TokenKind::LParen | TokenKind::Comma | TokenKind::Op => false,
                _ => true,
            };
            if call && !READ_SAFE_FUNCTIONS.contains(&w.as_str()) {
                return Some(format!("a call of {w}"));
            }
            // A qualified call (`pg_temp.count(…)`, `s.f(…)`) may be any routine of that schema.
            if call && i > 0 && body[i - 1].0 == TokenKind::Dot {
                return Some(format!("a qualified call of {w}"));
            }
        }
    }
    None
}
