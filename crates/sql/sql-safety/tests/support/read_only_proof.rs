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
//!
//! ## m5-t26 (fix round 5): no DML or routine word anywhere (`WITH d AS (…) DELETE …`, a
//! data-modifying CTE), no sequence pseudo-column (`s.nextval`), and the statement is read under
//! every lexing mode the server may use (`'a\' , SLEEP(1) -- '` is a `SLEEP` call under MySQL's
//! `NO_BACKSLASH_ESCAPES`).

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

/// ## m5-t26 (fix round 5): words a provable read never holds anywhere (a data change behind a
/// `WITH` lead, a routine, MySQL's `HANDLER` and `LOAD DATA`).
const DML_WORDS: &[&str] = &[
    "DELETE", "UPDATE", "INSERT", "REPLACE", "MERGE", "CALL", "DO", "HANDLER", "LOAD",
];

/// ## m5-t26 (fix round 5): sequence pseudo-columns (`s.nextval`, MariaDB and Oracle style).
const SEQUENCE_COLUMNS: &[&str] = &["NEXTVAL", "CURRVAL", "LASTVAL"];

/// ## m5-t26 (fix round 5): every lexing-mode reading the server may use for `d`: the session's
/// modes are not known to the proof, so the statement must be provable under each (MySQL and
/// MariaDB `NO_BACKSLASH_ESCAPES` × `ANSI_QUOTES`; PostgreSQL `standard_conforming_strings` on
/// and off).
fn mode_readings(d: DialectId) -> Vec<LexModes> {
    let base = LexModes::default_for(d);
    match d {
        DialectId::MySql | DialectId::MariaDb => [false, true]
            .into_iter()
            .flat_map(|nbe| {
                [false, true].into_iter().map(move |ansi| LexModes {
                    no_backslash_escapes: nbe,
                    ansi_quotes: ansi,
                    ..base
                })
            })
            .collect(),
        DialectId::Postgres => [true, false]
            .into_iter()
            .map(|scs| LexModes {
                standard_conforming_strings: scs,
                ..base
            })
            .collect(),
        _ => vec![base],
    }
}

/// Why `sql` on `dialect` cannot be proved read-only by the Docker leg; `None`: provable under
/// every lexing-mode reading ([`mode_readings`]).
pub fn read_only_proof_refusal(dialect: &str, sql: &str) -> Option<String> {
    let Some(d) = dialect_named(dialect) else {
        return Some(format!("dialect {dialect:?}"));
    };
    let dc = DialectCtx::new(d, None);
    let Ok(profile) = lex_profile(&dc) else {
        return Some("no lexer profile".into());
    };
    for modes in mode_readings(d) {
        let lexed = lex(sql, profile, modes, &LexState::Initial);
        if !lexed.errors().is_empty() {
            return Some(format!("a lexing error ({modes:?})"));
        }
        let toks: Vec<(TokenKind, String)> = (0..lexed.len())
            .filter(|&i| !lexed.is_trivia(i))
            .map(|i| {
                let r = lexed.range(i);
                let text = &sql[usize::from(r.start())..usize::from(r.end())];
                (lexed.kind(i), text.to_ascii_uppercase())
            })
            .collect();
        if let Some(why) = refusal_of(&toks) {
            return Some(format!("{why} ({modes:?})"));
        }
    }
    None
}

/// The allow-shape over one reading's significant tokens.
fn refusal_of(toks: &[(TokenKind, String)]) -> Option<String> {
    // One lone statement (a trailing `;` aside).
    let body: &[(TokenKind, String)] = match toks.split_last() {
        Some(((TokenKind::Semicolon, _), rest)) => rest,
        _ => toks,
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
            TokenKind::Word
                if REFUSED_WORDS.contains(&w.as_str()) || DML_WORDS.contains(&w.as_str()) =>
            {
                return Some(w.clone());
            }
            _ => {}
        }
        // A sequence pseudo-column, quoted or not, after a `.`.
        if i > 0
            && body[i - 1].0 == TokenKind::Dot
            && SEQUENCE_COLUMNS.contains(&w.trim_matches(['`', '"', '[', ']']))
        {
            return Some(format!("a sequence pseudo-column .{w}"));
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
