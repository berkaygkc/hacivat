//! M5 Task 6 (SQL-RES-02 step 3, completion side): `needs_quoting_at` and `quote_at` decide
//! quoting by the position a name is inserted at.
//!
//! The PostgreSQL position rules are the grammar's (`gram.y`): a relation, column or alias is
//! a `ColId` (unreserved and column-name keywords), an unqualified function call a
//! `type_function_name` (unreserved and type/function-name keywords), a column label after
//! `AS` a `ColLabel` (every keyword), and a label without `AS` quotes every keyword; plus the
//! words the grammar reads otherwise at one position (`operator`, `cube`, `rollup` as
//! functions, `set` as an alias). `sql-safety/tests/quote_position_pg.rs` checks every keyword
//! at every position against libpg_query (PG 18).

use sql_dialect::{DialectId, PgWireFlavor};
use sql_ident::quote::{
    PgEncodingClass, Position, QuoteCtx, QuoteError, has_bidi_or_invisible, needs_quoting,
    needs_quoting_at, quote, quote_at,
};

const POSITIONS: [Position; 6] = [
    Position::Relation,
    Position::Column,
    Position::Alias,
    Position::ColumnLabel,
    Position::BareLabel,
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

/// The PostgreSQL rule's dialects.
const PG_RULE: [DialectId; 3] = [
    DialectId::Postgres,
    DialectId::PgWire(PgWireFlavor::Timescale),
    DialectId::PgWire(PgWireFlavor::Yugabyte),
];

/// No session setting known: the server encoding is unknown.
fn qc() -> QuoteCtx {
    QuoteCtx::default()
}

/// A PostgreSQL server reporting `server_encoding` = `enc`.
fn enc(enc: &str) -> QuoteCtx {
    QuoteCtx {
        pg_server_encoding: PgEncodingClass::of(enc),
        ..QuoteCtx::default()
    }
}

/// The positions at which `name` is bare on `d` under `ctx`.
fn bare_in(d: DialectId, name: &str, ctx: &QuoteCtx) -> Vec<Position> {
    POSITIONS
        .into_iter()
        .filter(|&p| !needs_quoting_at(d, name, p, ctx))
        .collect()
}

fn bare_at(d: DialectId, name: &str) -> Vec<Position> {
    bare_in(d, name, &qc())
}

#[test]
fn needs_quoting_depends_on_position() {
    use Position::*;
    let pg = DialectId::Postgres;
    // `type` is unreserved: bare everywhere but as a label without `AS` (a keyword there).
    assert_eq!(
        bare_at(pg, "type"),
        [Relation, Column, Alias, ColumnLabel, Function]
    );
    // A plain name is bare everywhere, as a bare label too.
    assert_eq!(bare_at(pg, "total"), POSITIONS);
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
    // `operator(` is the `OPERATOR(schema.op)` construct; `GROUP BY cube(a)` and
    // `rollup(a)` are grouping sets, not calls.
    for w in ["operator", "cube", "rollup"] {
        assert_eq!(
            bare_at(pg, w),
            [Relation, Column, Alias, ColumnLabel],
            "{w}"
        );
    }
    // `UPDATE t set SET a = 1` reads the alias as the `SET` clause.
    assert_eq!(
        bare_at(pg, "set"),
        [Relation, Column, ColumnLabel, Function]
    );
    // Labels without `AS`: `SELECT interval '1' day` is an interval field, `a over`,
    // `a filter` and `a char` continue the expression. Bare after `AS`.
    for w in ["day", "over", "filter", "char", "year", "varying"] {
        assert!(needs_quoting_at(pg, w, BareLabel, &qc()), "{w}");
        assert!(!needs_quoting_at(pg, w, ColumnLabel, &qc()), "{w}");
        assert_eq!(
            quote_at(pg, w, BareLabel, &qc()).unwrap(),
            format!("\"{w}\"")
        );
    }

    // The forks running PostgreSQL's own parser share the rule; CockroachDB does not, so it
    // keeps M4's position-free rule (every keyword but unreserved ones quoted), and quotes
    // every keyword as a bare label.
    for d in [
        DialectId::PgWire(PgWireFlavor::Timescale),
        DialectId::PgWire(PgWireFlavor::Yugabyte),
    ] {
        assert_eq!(bare_at(d, "select"), [ColumnLabel], "{d:?}");
        assert_eq!(bare_at(d, "cube"), bare_at(pg, "cube"), "{d:?}");
    }
    let crdb = DialectId::PgWire(PgWireFlavor::Cockroach);
    assert_eq!(bare_at(crdb, "select"), []);
    assert_eq!(bare_at(crdb, "int"), []);
    assert_eq!(
        bare_at(crdb, "type"),
        [Relation, Column, Alias, ColumnLabel, Function]
    );

    // MySQL quotes its reserved words at every position (`AS select` is a syntax error too)
    // and every keyword as a bare label; MariaDB and SQLite tables carry no reserved flag,
    // so every keyword is quoted everywhere.
    assert_eq!(bare_at(DialectId::MySql, "select"), []);
    assert_eq!(
        bare_at(DialectId::MySql, "type"),
        [Relation, Column, Alias, ColumnLabel, Function]
    );
    assert_eq!(bare_at(DialectId::MySql, "total"), POSITIONS);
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
    assert_eq!(quote_at(pg, "cube", Function, &qc()).unwrap(), "\"cube\"");
    assert_eq!(quote_at(pg, "set", Alias, &qc()).unwrap(), "\"set\"");
    assert_eq!(
        quote_at(DialectId::MySql, "select", ColumnLabel, &qc()).unwrap(),
        "`select`"
    );
}

/// The `(position, word)` pairs where a position adds quotes M4's `quote` leaves out: any
/// keyword as a bare label, and PostgreSQL's grammar exceptions.
fn documented_addition(d: DialectId, w: &str, pos: Position) -> bool {
    let pg_rule = PG_RULE.contains(&d);
    match pos {
        Position::BareLabel => sql_dialect::keywords::keyword_lookup(d, w).is_some(),
        Position::Function => pg_rule && matches!(w, "operator" | "cube" | "rollup"),
        Position::Alias => pg_rule && w == "set",
        _ => false,
    }
}

#[test]
fn position_adds_quotes_only_where_documented() {
    // `quote_at` drops quotes M4's `quote` would add where the grammar allows it; it adds one
    // only in the documented cases, so DDL and completion never disagree on a plain name.
    let words = [
        "items",
        "users",
        "_x",
        "a1",
        "type",
        "name",
        "status",
        "total",
        "Items",
        "select",
        "int",
        "left",
        "operator",
        "cube",
        "rollup",
        "set",
        "day",
        "over",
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
    for ctx in [qc(), enc("UTF8"), enc("LATIN5")] {
        for d in DIALECTS {
            for w in words {
                for pos in POSITIONS {
                    let at = needs_quoting_at(d, w, pos, &ctx);
                    if !needs_quoting(d, w, &ctx) && at {
                        assert!(documented_addition(d, w, pos), "{d:?} {w:?} {pos:?}");
                    }
                    // No word here holds a quote character, so quoting only wraps it.
                    let q = if matches!(d, DialectId::MySql | DialectId::MariaDb) {
                        '`'
                    } else {
                        '"'
                    };
                    let want = if at {
                        format!("{q}{w}{q}")
                    } else {
                        w.to_owned()
                    };
                    assert_eq!(quote_at(d, w, pos, &ctx), Ok(want), "{d:?} {w:?} {pos:?}");
                    if at && needs_quoting(d, w, &ctx) {
                        assert_eq!(quote_at(d, w, pos, &ctx), quote(d, w, &ctx));
                    }
                }
            }
        }
    }
}

#[test]
fn pg_keeps_lower_case_non_ascii_letters_bare_on_multibyte_servers() {
    // R-M5-52: the server lowers only `A`–`Z` in a multibyte encoding, and in a single-byte
    // one the high-bit letters its locale calls upper case; an unknown encoding may be
    // single-byte. A non-ASCII upper or title case letter is always quoted.
    let identifiers = POSITIONS;
    for d in PG_RULE {
        for server in ["UTF8", "utf8", "UTF-8", "EUC_JP", "EUC_KR", "MULE_INTERNAL"] {
            let ctx = enc(server);
            for bare in ["müşteri", "ılık", "_ğ", "şube_1", "日本", "straße"] {
                assert_eq!(bare_in(d, bare, &ctx), identifiers, "{d:?} {server} {bare}");
            }
            for quoted in ["Ünvan", "mÜŞterİ", "İd", "ǅx", "1ş", "ş-x", "e\u{301}"] {
                assert_eq!(bare_in(d, quoted, &ctx), [], "{d:?} {server} {quoted}");
            }
        }
        for server in [
            "SQL_ASCII",
            "LATIN5",
            "WIN1254",
            "KOI8R",
            "ISO_8859_5",
            "BOGUS",
        ] {
            assert_eq!(bare_in(d, "müşteri", &enc(server)), [], "{d:?} {server}");
        }
        assert_eq!(bare_in(d, "müşteri", &qc()), [], "{d:?} unknown encoding");
    }
    assert_eq!(
        PgEncodingClass::of("UTF8"),
        Some(PgEncodingClass::Multibyte)
    );
    assert_eq!(
        PgEncodingClass::of("euc_jis_2004"),
        Some(PgEncodingClass::Multibyte)
    );
    assert_eq!(
        PgEncodingClass::of("SQL_ASCII"),
        Some(PgEncodingClass::SingleByte)
    );
    assert_eq!(
        PgEncodingClass::of("WIN1258"),
        Some(PgEncodingClass::SingleByte)
    );
    // Client-only encodings are never a server's.
    assert_eq!(PgEncodingClass::of("SJIS"), None);
    assert_eq!(PgEncodingClass::of(""), None);
    // M4's position-free rule is unchanged (it follows the server's `quote_identifier`).
    assert!(needs_quoting(DialectId::Postgres, "müşteri", &enc("UTF8")));
    // Every other dialect quotes non-ASCII names, as M4 does.
    for d in [
        DialectId::PgWire(PgWireFlavor::Cockroach),
        DialectId::PgWire(PgWireFlavor::Redshift),
        DialectId::MySql,
        DialectId::MariaDb,
        DialectId::Sqlite,
    ] {
        assert_eq!(bare_in(d, "müşteri", &enc("UTF8")), [], "{d:?}");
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
        "a\u{00A0}b", // NO-BREAK SPACE
        "a\u{2000}b", // EN QUAD
        "a\u{2007}b", // FIGURE SPACE
        "a\u{200A}b", // HAIR SPACE
        "a\u{2028}b", // LINE SEPARATOR
        "a\u{2029}b", // PARAGRAPH SEPARATOR
        "a\u{202F}b", // NARROW NO-BREAK SPACE
        "a\u{205F}b", // MEDIUM MATHEMATICAL SPACE
        "a\u{3000}b", // IDEOGRAPHIC SPACE
    ];
    for name in hostile {
        assert!(has_bidi_or_invisible(name), "{name:?}");
        for ctx in [qc(), enc("UTF8")] {
            for d in DIALECTS {
                for pos in POSITIONS {
                    assert!(
                        needs_quoting_at(d, name, pos, &ctx),
                        "{d:?} {name:?} {pos:?}"
                    );
                    // Quoted byte for byte: the characters stay, so the UI can flag them.
                    let q = quote_at(d, name, pos, &ctx).unwrap();
                    assert_eq!(&q[1..q.len() - 1], name, "{d:?} {name:?}");
                }
            }
        }
    }
    for clean in ["müşteri", "日本", "a b", "ılık", "", "x", "a\u{1680}b"] {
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
