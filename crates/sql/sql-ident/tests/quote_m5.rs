//! M5 Task 6 (SQL-RES-02 step 3, completion side): `needs_quoting_at` and `quote_at` decide
//! quoting by the position a name is inserted at.
//!
//! The PostgreSQL position rules are the grammar's (`gram.y`): a relation, column or alias is
//! a `ColId` (unreserved and column-name keywords), an unqualified function call a
//! `type_function_name` (unreserved and type/function-name keywords, but not `operator`, which
//! starts `OPERATOR(…)`), and a column label after `AS` a `ColLabel` (every keyword). Task 6
//! checked them against libpg_query (PG 18) for every keyword of the table at every position
//! (ADR 0010 `m5-t06`).

use sql_dialect::{DialectId, PgWireFlavor};
use sql_ident::quote::{
    Position, QuoteCtx, QuoteError, has_bidi_or_invisible, needs_quoting, needs_quoting_at, quote,
    quote_at,
};

const POSITIONS: [Position; 5] = [
    Position::Relation,
    Position::Column,
    Position::Alias,
    Position::ColumnLabel,
    Position::Function,
];

const DIALECTS: [DialectId; 7] = [
    DialectId::Postgres,
    DialectId::PgWire(PgWireFlavor::Timescale),
    DialectId::PgWire(PgWireFlavor::Yugabyte),
    DialectId::PgWire(PgWireFlavor::Cockroach),
    DialectId::MySql,
    DialectId::MariaDb,
    DialectId::Sqlite,
];

fn qc() -> QuoteCtx {
    QuoteCtx::default()
}

/// The positions at which `name` is bare on `d`.
fn bare_at(d: DialectId, name: &str) -> Vec<Position> {
    POSITIONS
        .into_iter()
        .filter(|&p| !needs_quoting_at(d, name, p, &qc()))
        .collect()
}

#[test]
fn needs_quoting_depends_on_position() {
    use Position::*;
    let pg = DialectId::Postgres;
    // `type` is unreserved: bare everywhere, as a column label too.
    assert_eq!(bare_at(pg, "type"), POSITIONS);
    // Reserved: bare only as a column label after `AS`.
    for w in ["select", "user", "from", "order"] {
        assert_eq!(bare_at(pg, w), [ColumnLabel], "{w}");
    }
    // Column-name keywords: a relation, column or alias, never a function name.
    for w in ["int", "between", "coalesce", "values"] {
        assert_eq!(
            bare_at(pg, w),
            [Relation, Column, Alias, ColumnLabel],
            "{w}"
        );
    }
    // Type/function-name keywords: a function name, never a relation, column or alias.
    for w in ["left", "join", "authorization", "collation"] {
        assert_eq!(bare_at(pg, w), [ColumnLabel, Function], "{w}");
    }
    // `operator(` is the `OPERATOR(schema.op)` construct, not a call.
    assert_eq!(
        bare_at(pg, "operator"),
        [Relation, Column, Alias, ColumnLabel]
    );

    // The forks running PostgreSQL's own parser share the rule; CockroachDB does not, so it
    // keeps M4's position-free rule (every keyword but unreserved ones quoted).
    for d in [
        DialectId::PgWire(PgWireFlavor::Timescale),
        DialectId::PgWire(PgWireFlavor::Yugabyte),
    ] {
        assert_eq!(bare_at(d, "select"), [ColumnLabel], "{d:?}");
    }
    let crdb = DialectId::PgWire(PgWireFlavor::Cockroach);
    assert_eq!(bare_at(crdb, "select"), []);
    assert_eq!(bare_at(crdb, "int"), []);
    assert_eq!(bare_at(crdb, "type"), POSITIONS);

    // MySQL quotes its reserved words at every position (`AS select` is a syntax error too);
    // MariaDB and SQLite tables carry no reserved flag, so every keyword is quoted everywhere.
    assert_eq!(bare_at(DialectId::MySql, "select"), []);
    assert_eq!(bare_at(DialectId::MySql, "type"), POSITIONS);
    assert_eq!(bare_at(DialectId::MariaDb, "select"), []);
    assert_eq!(bare_at(DialectId::Sqlite, "select"), []);
    assert_eq!(bare_at(DialectId::Sqlite, "replace"), []);
    // A charset introducer stays quoted on MySQL at every position.
    assert_eq!(bare_at(DialectId::MySql, "_utf8mb4"), []);

    // The rendered form follows the position.
    assert_eq!(
        quote_at(pg, "select", ColumnLabel, &qc()).unwrap(),
        "select"
    );
    assert_eq!(quote_at(pg, "select", Column, &qc()).unwrap(), "\"select\"");
    assert_eq!(quote_at(pg, "left", Function, &qc()).unwrap(), "left");
    assert_eq!(quote_at(pg, "left", Relation, &qc()).unwrap(), "\"left\"");
    assert_eq!(quote_at(pg, "int", Function, &qc()).unwrap(), "\"int\"");
    assert_eq!(
        quote_at(DialectId::MySql, "select", ColumnLabel, &qc()).unwrap(),
        "`select`"
    );
}

#[test]
fn position_never_quotes_what_m4_leaves_bare() {
    // `quote_at` only drops quotes M4's `quote` would add: a name bare under `quote` is bare at
    // every position, so DDL and completion never disagree on a plain name. The one exception
    // is PostgreSQL's `operator` as a function name (unreserved, but `operator(` is the
    // `OPERATOR(schema.op)` construct), asserted on its own below.
    let words = [
        "items",
        "users",
        "_x",
        "a1",
        "type",
        "name",
        "status",
        "Items",
        "select",
        "int",
        "left",
        "operator",
        "müşteri",
        "Ünvan",
        "2fa",
        "a b",
        "",
        "a$",
        "_utf8mb4",
        "replace",
        "key",
    ];
    for d in DIALECTS {
        for w in words {
            for pos in POSITIONS {
                let operator_call = w == "operator" && pos == Position::Function;
                if !needs_quoting(d, w, &qc()) && !operator_call {
                    assert!(!needs_quoting_at(d, w, pos, &qc()), "{d:?} {w:?} {pos:?}");
                }
                if operator_call {
                    continue;
                }
                if needs_quoting_at(d, w, pos, &qc()) {
                    assert_eq!(
                        quote_at(d, w, pos, &qc()),
                        quote(d, w, &qc()),
                        "{d:?} {w:?} {pos:?}"
                    );
                } else {
                    assert_eq!(
                        quote_at(d, w, pos, &qc()).unwrap(),
                        w,
                        "{d:?} {w:?} {pos:?}"
                    );
                }
            }
        }
    }
    for d in [
        DialectId::Postgres,
        DialectId::PgWire(PgWireFlavor::Timescale),
        DialectId::PgWire(PgWireFlavor::Yugabyte),
    ] {
        assert!(!needs_quoting(d, "operator", &qc()));
        assert_eq!(
            quote_at(d, "operator", Position::Function, &qc()).unwrap(),
            "\"operator\""
        );
    }
}

#[test]
fn pg_keeps_lower_case_non_ascii_letters_bare() {
    // PostgreSQL's scanner takes every high-bit byte as an identifier character and lowers
    // only `A`–`Z` on a UTF-8 server; a single-byte server lowers the letters its locale calls
    // upper case, so a name with a non-ASCII upper or title case letter stays quoted.
    for d in [
        DialectId::Postgres,
        DialectId::PgWire(PgWireFlavor::Timescale),
        DialectId::PgWire(PgWireFlavor::Yugabyte),
    ] {
        for bare in ["müşteri", "ılık", "_ğ", "şube_1", "日本", "straße"] {
            assert_eq!(bare_at(d, bare), POSITIONS, "{d:?} {bare}");
        }
        for quoted in ["Ünvan", "mÜŞterİ", "İd", "ǅx", "1ş", "ş-x", "e\u{301}"] {
            assert_eq!(bare_at(d, quoted), [], "{d:?} {quoted}");
        }
    }
    // M4's position-free rule is unchanged (it follows the server's `quote_identifier`).
    assert!(needs_quoting(DialectId::Postgres, "müşteri", &qc()));
    // Every other dialect quotes non-ASCII names, as M4 does.
    for d in [
        DialectId::PgWire(PgWireFlavor::Cockroach),
        DialectId::PgWire(PgWireFlavor::Redshift),
        DialectId::MySql,
        DialectId::MariaDb,
        DialectId::Sqlite,
    ] {
        assert_eq!(bare_at(d, "müşteri"), [], "{d:?}");
    }
}

#[test]
fn bidi_and_invisible_characters_always_quote() {
    let hostile = [
        "a\u{202E}b", // RIGHT-TO-LEFT OVERRIDE
        "a\u{2066}b", // LEFT-TO-RIGHT ISOLATE
        "a\u{200E}",  // LEFT-TO-RIGHT MARK
        "a\u{061C}",  // ARABIC LETTER MARK
        "\u{200B}a",  // ZERO WIDTH SPACE
        "a\u{200D}b", // ZERO WIDTH JOINER
        "\u{FEFF}a",  // BYTE ORDER MARK
        "a\u{00AD}b", // SOFT HYPHEN
        "a\u{034F}",  // COMBINING GRAPHEME JOINER
        "a\u{3164}",  // HANGUL FILLER (a letter, Lo)
        "\u{115F}a",  // HANGUL CHOSEONG FILLER (a letter, Lo)
        "a\u{FFA0}",  // HALFWIDTH HANGUL FILLER (a letter, Lo)
        "a\u{180E}",  // MONGOLIAN VOWEL SEPARATOR
        "a\u{FE0F}",  // VARIATION SELECTOR-16
        "a\u{E0041}", // TAG LATIN CAPITAL LETTER A
        "a\u{E0100}", // VARIATION SELECTOR-17
        "ş\u{2060}ş", // WORD JOINER
    ];
    for name in hostile {
        assert!(has_bidi_or_invisible(name), "{name:?}");
        for d in DIALECTS {
            for pos in POSITIONS {
                assert!(
                    needs_quoting_at(d, name, pos, &qc()),
                    "{d:?} {name:?} {pos:?}"
                );
                // Quoted byte for byte: the characters stay, so the UI can flag them.
                let q = quote_at(d, name, pos, &qc()).unwrap();
                assert_eq!(&q[1..q.len() - 1], name, "{d:?} {name:?}");
            }
        }
    }
    for clean in ["müşteri", "日本", "a b", "ılık", "", "x"] {
        assert!(!has_bidi_or_invisible(clean), "{clean:?}");
    }
}

#[test]
fn quote_errors_are_surfaced() {
    for pos in POSITIONS {
        for d in [
            DialectId::SqlServer,
            DialectId::Oracle,
            DialectId::ClickHouse,
        ] {
            assert!(needs_quoting_at(d, "items", pos, &qc()), "{d:?}");
            assert_eq!(
                quote_at(d, "items", pos, &qc()),
                Err(QuoteError::NotImplemented),
                "{d:?}"
            );
        }
        for d in DIALECTS {
            assert!(needs_quoting_at(d, "a\0b", pos, &qc()));
            assert_eq!(
                quote_at(d, "a\0b", pos, &qc()),
                Err(QuoteError::Nul),
                "{d:?}"
            );
            // A NUL in a word that would otherwise be bare is refused too.
            assert_eq!(quote_at(d, "\0", pos, &qc()), Err(QuoteError::Nul), "{d:?}");
        }
    }
    // Generic quotes everything, at every position.
    for pos in POSITIONS {
        assert_eq!(
            quote_at(DialectId::Generic, "items", pos, &qc()).unwrap(),
            "\"items\""
        );
    }
}
