//! M5 Task 6 (SQL-RES-02 completion side): the RES-02 test table of alg/12 for PostgreSQL,
//! MySQL/MariaDB and SQLite, through M4's `match_key`, `fold`, `quote` and M5's
//! `needs_quoting_at`. SQL Server and Oracle rows are data only (`v1.x dialect`).
//!
//! Row 7's MySQL/MariaDB values are M4 Task 17's probe pairs (`pinned_column_eq`,
//! `crates/core/hacivat-introspect/tests/docker_mysql_intro.rs`
//! `mysql_column_name_matching_is_pinned`, CI 44649745390), never typed here. Row 15 (no
//! `lower()`/`ILIKE` on identifiers in introspection SQL) is M4's
//! `crates/core/hacivat-introspect/tests/pg_rows.rs` check over every rendered PG query.
//!
//! The suite runs under the default environment and under `LC_ALL=tr_TR.UTF-8` (CI
//! `turkey-test`). A Rust program never calls `setlocale`, so its C locale stays `"C"` whatever
//! the environment says, and the functions under test call no locale-aware API (clippy bans
//! Rust's Unicode case mapping). What `same_results_under_tr_tr_and_c_locale` proves is the
//! remaining risk: that no answer depends on the locale **environment** (`LANG`, `LC_ALL`,
//! `LC_CTYPE`). It re-runs a dump of every answer in child processes under `tr_TR.UTF-8` and
//! `C` and compares it with this process's. (Calling `setlocale` itself would need `unsafe`
//! FFI, which the workspace denies outside `hacivat-ui-core`'s platform code.)

use std::process::Command;
use std::sync::Arc;

use sql_dialect::PgWireFlavor;
use sql_ident::fold;
use sql_ident::key::{
    DialectId, IdentCtx, IdentKey, NameClass, ServerDependent, has_non_ascii_cased, match_key,
    pinned_column_eq,
};
use sql_ident::quote::{
    PgEncodingClass, Position, QuoteCtx, needs_quoting, needs_quoting_at, quote, quote_at,
};

const POSITIONS: [Position; 6] = [
    Position::Relation,
    Position::Column,
    Position::Alias,
    Position::ColumnLabel,
    Position::BareLabel,
    Position::Function,
];

/// The quoting context of a PostgreSQL server with `server_encoding = 'UTF8'`.
fn utf8_quote_ctx() -> QuoteCtx {
    QuoteCtx {
        pg_server_encoding: PgEncodingClass::of("UTF8"),
        ..QuoteCtx::default()
    }
}

/// The positions where a PostgreSQL reserved word is not a bare identifier (every one but a
/// column label after `AS`).
const NAME_POSITIONS: [Position; 4] = [
    Position::Relation,
    Position::Column,
    Position::Alias,
    Position::Function,
];

fn pg_ctx(encoding: &str) -> IdentCtx {
    IdentCtx {
        encoding: Some(Arc::from(encoding)),
        ..IdentCtx::new(DialectId::Postgres)
    }
}

/// alg/12 `fold_unquoted` on a PostgreSQL UTF-8 server: the key of the unquoted text (catalog
/// names are stored folded, so this is the stored name), checked against M3's `fold`.
fn fold_unquoted_pg(text: &str) -> String {
    let key = match_key(
        DialectId::Postgres,
        &pg_ctx("UTF8"),
        text,
        false,
        NameClass::Table,
    )
    .expect("a PostgreSQL key on a UTF8 server");
    assert_eq!(key.as_str(), &*fold(DialectId::Postgres, text, false));
    key.as_str().to_owned()
}

fn quote_pg(text: &str) -> String {
    quote(DialectId::Postgres, text, &QuoteCtx::default()).expect("PostgreSQL quotes")
}

fn ik_sqlite(text: &str) -> IdentKey {
    match_key(
        DialectId::Sqlite,
        &IdentCtx::new(DialectId::Sqlite),
        text,
        false,
        NameClass::Table,
    )
    .expect("SQLite keys every text")
}

#[test]
fn rows_1_to_6_pg() {
    // Rows 1–3: fold_unquoted on UTF-8 lowers ASCII letters only.
    assert_eq!(fold_unquoted_pg("ITEMS"), "items");
    assert_eq!(fold_unquoted_pg("MÜŞTERİ"), "mÜŞterİ");
    assert_eq!(fold_unquoted_pg("İd"), "İd");
    // Row 4: on LATIN5 the server lowers high-bit letters by its own locale.
    assert_eq!(
        match_key(
            DialectId::Postgres,
            &pg_ctx("LATIN5"),
            "İd",
            false,
            NameClass::Table
        ),
        Err(ServerDependent)
    );
    // Row 5: needs_quoting on a UTF-8 server (as rows 1–3), at every position where a name
    // (not a label) goes.
    for pos in NAME_POSITIONS {
        for (name, expected) in [
            ("items", false),
            ("Items", true),
            ("müşteri", false),
            ("user", true),
            ("select", true),
            ("2fa", true),
        ] {
            assert_eq!(
                needs_quoting_at(DialectId::Postgres, name, pos, &utf8_quote_ctx()),
                expected,
                "{pos:?} {name}"
            );
        }
    }
    // Row 6.
    assert_eq!(quote_pg("a\"b"), "\"a\"\"b\"");
}

// ## m4-t17-mysql-fold pairs: M4's `RECORDED` (crates/sql/sql-ident/tests/key.rs), copied
// verbatim from Task 17's `column_fold` facts (CI 44649745390, lower_case_table_names = 0):
// `(target, stored, probe, server found it)`.
const RECORDED: [(&str, &str, &str, bool); 36] = [
    ("mysql", "Äb", "äb", true),
    ("mysql", "Äb", "ıd", false),
    ("mysql", "Äb", "Id", false),
    ("mysql", "Äb", "ID", false),
    ("mysql", "Äb", "id", false),
    ("mysql", "Äb", "İd", false),
    ("mysql", "ıd", "äb", false),
    ("mysql", "ıd", "Id", false),
    ("mysql", "ıd", "ID", false),
    ("mysql", "ıd", "ıd", true),
    ("mysql", "ıd", "id", false),
    ("mysql", "ıd", "İd", false),
    ("mysql", "İd", "äb", false),
    ("mysql", "İd", "ıd", false),
    ("mysql", "İd", "Id", true),
    ("mysql", "İd", "ID", true),
    ("mysql", "İd", "id", true),
    ("mysql", "İd", "İd", true),
    ("mariadb", "Äb", "äb", true),
    ("mariadb", "Äb", "ıd", false),
    ("mariadb", "Äb", "Id", false),
    ("mariadb", "Äb", "ID", false),
    ("mariadb", "Äb", "id", false),
    ("mariadb", "Äb", "İd", false),
    ("mariadb", "ıd", "äb", false),
    ("mariadb", "ıd", "Id", false),
    ("mariadb", "ıd", "ID", false),
    ("mariadb", "ıd", "ıd", true),
    ("mariadb", "ıd", "id", false),
    ("mariadb", "ıd", "İd", false),
    ("mariadb", "İd", "äb", false),
    ("mariadb", "İd", "ıd", false),
    ("mariadb", "İd", "Id", false),
    ("mariadb", "İd", "ID", false),
    ("mariadb", "İd", "id", false),
    ("mariadb", "İd", "İd", true),
];

fn flavor(target: &str) -> DialectId {
    if target == "mariadb" {
        DialectId::MariaDb
    } else {
        DialectId::MySql
    }
}

fn column_key(d: DialectId, text: &str) -> Result<IdentKey, ServerDependent> {
    match_key(d, &IdentCtx::new(d), text, false, NameClass::Column)
}

#[test]
fn row_7_mysql_columns_follow_the_pinned_rule() {
    for (target, stored, probe, found) in RECORDED {
        let d = flavor(target);
        let ctx = IdentCtx::new(d);
        // Equal exactly where the server found the column; `false` claims nothing more.
        assert_eq!(
            pinned_column_eq(d, &ctx, stored, probe),
            found,
            "{target}: {stored} vs {probe}"
        );
        // A key never decides a non-ASCII cased column name: a lookup answers `Found` only
        // through the pinned pairs and `Unknown(ServerDependent)` otherwise, never `Missing`.
        for text in [stored, probe] {
            if has_non_ascii_cased(text) {
                assert_eq!(
                    column_key(d, text),
                    Err(ServerDependent),
                    "{target}: {text}"
                );
            }
        }
    }
    for d in [DialectId::MySql, DialectId::MariaDb] {
        // ASCII case: `ID` ≡ `id` by key.
        assert_eq!(column_key(d, "ID").unwrap(), column_key(d, "id").unwrap());
        // Any other non-ASCII cased name is not pinned: `ServerDependent`, and not claimed
        // equal by the pinned rule.
        for text in ["MÜŞTERİ", "Müşteri", "Ünvan", "ünvan", "Éa"] {
            assert_eq!(column_key(d, text), Err(ServerDependent), "{d:?}: {text}");
        }
        let ctx = IdentCtx::new(d);
        assert!(!pinned_column_eq(d, &ctx, "MÜŞTERİ", "Müşteri"));
        assert!(!pinned_column_eq(d, &ctx, "MUSTERI", "Müşteri"));
        assert!(!pinned_column_eq(d, &ctx, "Ünvan", "ünvan"));
    }
}

#[test]
fn row_8_mysql_tables_lctn0_exact() {
    for d in [DialectId::MySql, DialectId::MariaDb] {
        let key = |lctn: u8, text: &str| {
            let ctx = IdentCtx {
                lower_case_table_names: lctn,
                ..IdentCtx::new(d)
            };
            match_key(d, &ctx, text, false, NameClass::Table).expect("a pinned table rule")
        };
        assert_ne!(key(0, "items"), key(0, "Items"), "{d:?}");
        // Backticks change nothing.
        assert_eq!(
            match_key(d, &IdentCtx::new(d), "Items", true, NameClass::Table),
            Ok(key(0, "Items"))
        );
        // Under 1 and 2 table names compare ASCII-caselessly (M4's rule).
        for lctn in [1, 2] {
            assert_eq!(key(lctn, "items"), key(lctn, "Items"), "{d:?} {lctn}");
        }
    }
}

#[test]
fn row_9_sqlite_ascii_only() {
    assert_ne!(ik_sqlite("ÄBC"), ik_sqlite("äbc"));
    assert_eq!(ik_sqlite("ITEMS"), ik_sqlite("items"));
    // ver/01 #sqlite-case (M4 review I7).
    assert_eq!(ik_sqlite("Müşteri"), ik_sqlite("müşteri"));
    assert_ne!(ik_sqlite("MÜŞTERİ"), ik_sqlite("müşteri"));
    // Quoting changes nothing, in every class.
    for class in [NameClass::Table, NameClass::Column, NameClass::Routine] {
        let ctx = IdentCtx::new(DialectId::Sqlite);
        assert_eq!(
            match_key(DialectId::Sqlite, &ctx, "ITEMS", true, class),
            Ok(ik_sqlite("items"))
        );
    }
}

/// Rows 10–12 (SQL Server collations, Docker #mssql-turkish): data for v1.x. Today the
/// dialect has no pinned rule, so every text answers `ServerDependent` and quoting refuses.
#[test]
#[ignore = "v1.x dialect"]
fn rows_10_to_12_sql_server() {
    // (collation, a, b, the server compares them equal)
    const ROWS: [(&str, &str, &str, bool); 6] = [
        ("Turkish_CI_AS", "ITEMS", "items", false),
        ("Turkish_CI_AS", "İTEMS", "items", true),
        ("Latin1_General_CI_AS", "ITEMS", "items", true),
        ("Latin1_General_CS_AS", "ITEMS", "items", false),
        // Row 12: a variable follows the instance collation.
        ("instance Turkish_CI_AS", "@ID", "@id", false),
        ("Turkish_CI_AI", "ş", "s", true),
    ];
    let d = DialectId::SqlServer;
    for (_, a, b, _) in ROWS {
        for text in [a, b] {
            assert_eq!(
                match_key(d, &IdentCtx::new(d), text, false, NameClass::Table),
                Err(ServerDependent)
            );
        }
    }
    assert!(quote_at(d, "items", Position::Relation, &QuoteCtx::default()).is_err());
}

/// Oracle (alg/12 edge cases): unquoted names fold to ASCII upper case, so `"items"` and
/// `items` differ. Data for v1.x; today every text is `ServerDependent`.
#[test]
#[ignore = "v1.x dialect"]
fn oracle_rows() {
    // (a, a quoted, b, b quoted, equal)
    const ROWS: [(&str, bool, &str, bool, bool); 2] = [
        ("items", true, "items", false, false),
        ("ITEMS", true, "items", false, true),
    ];
    let d = DialectId::Oracle;
    for (a, aq, b, bq, _) in ROWS {
        for (text, quoted) in [(a, aq), (b, bq)] {
            assert_eq!(
                match_key(d, &IdentCtx::new(d), text, quoted, NameClass::Table),
                Err(ServerDependent)
            );
        }
    }
}

#[test]
fn row_13_rust_to_lowercase_is_never_used() {
    // Rust's `str::to_lowercase("İd")` is `i̇d`, three characters (`i`, U+0307, `d`); clippy's
    // `disallowed-methods` bans it workspace-wide. Every key keeps `İd`'s two characters or
    // declines to decide.
    let three = "i\u{307}d";
    let utf8 = pg_ctx("UTF8");
    for quoted in [false, true] {
        let k = match_key(DialectId::Postgres, &utf8, "İd", quoted, NameClass::Table).unwrap();
        assert_eq!(k.as_str().chars().count(), 2);
        assert_eq!(k.as_str(), "İd");
    }
    let k = ik_sqlite("İd");
    assert_eq!(k.as_str(), "İd");
    for d in [DialectId::MySql, DialectId::MariaDb] {
        // An exact class keeps it; a caseless class does not decide it.
        let exact = match_key(d, &IdentCtx::new(d), "İd", false, NameClass::Table).unwrap();
        assert_eq!(exact.as_str(), "İd");
        assert_eq!(column_key(d, "İd"), Err(ServerDependent));
    }
    for d in [DialectId::Postgres, DialectId::Sqlite, DialectId::MySql] {
        for class in [NameClass::Table, NameClass::Column, NameClass::Routine] {
            let ctx = if d == DialectId::Postgres {
                utf8.clone()
            } else {
                IdentCtx::new(d)
            };
            if let Ok(k) = match_key(d, &ctx, "İd", false, class) {
                assert_ne!(k.as_str(), three, "{d:?} {class:?}");
            }
        }
    }
}

#[test]
fn row_14_pg_truncates_at_a_char_boundary() {
    // 62 × `a` + `ş` is 64 bytes: the 2-byte `ş` straddles the 63-byte cut and is dropped
    // whole, quoted or not.
    let long = format!("{}ş", "a".repeat(62));
    assert_eq!(long.len(), 64);
    let cut = "a".repeat(62);
    let utf8 = pg_ctx("UTF8");
    for quoted in [false, true] {
        let k = match_key(DialectId::Postgres, &utf8, &long, quoted, NameClass::Column).unwrap();
        assert_eq!(k.as_str(), cut, "quoted {quoted}");
        assert_eq!(&*fold(DialectId::Postgres, &long, quoted), cut);
    }
    // 63 ASCII bytes stay; the 64th goes.
    let a64 = "A".repeat(64);
    assert_eq!(fold_unquoted_pg(&a64), "a".repeat(63));
    // On LATIN5 the cut is in the server's bytes: not decided client-side.
    assert_eq!(
        match_key(
            DialectId::Postgres,
            &pg_ctx("LATIN5"),
            &long,
            true,
            NameClass::Column
        ),
        Err(ServerDependent)
    );
}

// ---- Locale independence -------------------------------------------------------------------

const DUMP_ENV: &str = "HACIVAT_T6_LOCALE_DUMP";
const DUMP_BEGIN: &str = "<<<t6-dump";
const DUMP_END: &str = "t6-dump>>>";

/// Every answer of the key and quoting functions over Turkish and look-alike names, as text.
fn dump() -> String {
    use std::fmt::Write as _;
    let names = [
        "ITEMS",
        "items",
        "Items",
        "İTEMS",
        "ıtems",
        "İd",
        "ıd",
        "ID",
        "id",
        "MÜŞTERİ",
        "Müşteri",
        "müşteri",
        "ılık",
        "İ",
        "I",
        "i",
        "ı",
        "Äb",
        "äb",
        "select",
        "SELECT",
        "user",
        "type",
        "int",
        "left",
        "operator",
        "cube",
        "day",
        "set",
        "2fa",
        "a\u{202e}b",
        "a\u{3164}",
    ];
    let dialects = [
        DialectId::Postgres,
        DialectId::MySql,
        DialectId::MariaDb,
        DialectId::Sqlite,
        DialectId::PgWire(PgWireFlavor::Cockroach),
    ];
    let classes = [NameClass::Table, NameClass::Column, NameClass::Routine];
    let qcs = [QuoteCtx::default(), utf8_quote_ctx()];
    let mut out = String::new();
    for d in dialects {
        let ctxs = if d == DialectId::Postgres {
            vec![pg_ctx("UTF8"), pg_ctx("LATIN5")]
        } else {
            vec![
                IdentCtx::new(d),
                IdentCtx {
                    lower_case_table_names: 1,
                    ..IdentCtx::new(d)
                },
            ]
        };
        for name in names {
            let _ = write!(out, "{d:?}\t{name}");
            for qc in &qcs {
                let _ = write!(out, "\tq={}", needs_quoting(d, name, qc));
                for pos in POSITIONS {
                    let _ = write!(
                        out,
                        "\t{pos:?}={}/{:?}",
                        needs_quoting_at(d, name, pos, qc),
                        quote_at(d, name, pos, qc)
                    );
                }
            }
            for ctx in &ctxs {
                for class in classes {
                    for quoted in [false, true] {
                        let k = match_key(d, ctx, name, quoted, class);
                        let _ = write!(out, "\t{:?}", k.as_ref().map(IdentKey::as_str));
                    }
                }
                let _ = write!(out, "\tpin={}", pinned_column_eq(d, ctx, name, "id"));
            }
            out.push('\n');
        }
    }
    out
}

/// Prints [`dump`] when the parent test asks for it (a child process with a chosen locale);
/// otherwise does nothing.
#[test]
fn locale_dump_child() {
    if std::env::var_os(DUMP_ENV).is_some() {
        println!("{DUMP_BEGIN}\n{}{DUMP_END}", dump());
    }
}

#[test]
fn same_results_under_tr_tr_and_c_locale() {
    let here = dump();
    let exe = std::env::current_exe().expect("the test binary");
    for locale in ["tr_TR.UTF-8", "C"] {
        let out = Command::new(&exe)
            .args([
                "--exact",
                "locale_dump_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(DUMP_ENV, "1")
            .env("LC_ALL", locale)
            .env("LANG", locale)
            .env("LC_CTYPE", locale)
            .output()
            .expect("the child test runs");
        assert!(out.status.success(), "{locale}: {out:?}");
        let stdout = String::from_utf8(out.stdout).expect("UTF-8 output");
        let start = stdout.find(DUMP_BEGIN).expect("the dump starts") + DUMP_BEGIN.len() + 1;
        let end = stdout.find(DUMP_END).expect("the dump ends");
        assert_eq!(&stdout[start..end], here, "{locale}");
    }
}
