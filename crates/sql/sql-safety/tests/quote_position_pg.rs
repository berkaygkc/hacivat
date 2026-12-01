//! M5 Task 6 (fix round 1, review I4): `sql_ident::quote::needs_quoting_at` against
//! PostgreSQL's own grammar. For every word of `sql-dialect/data/keywords/pg.toml` (and a few
//! plain and non-ASCII names), at every completion position, through statement templates of
//! that position: when the word is declared bare it must parse with libpg_query (PG 18) **and**
//! the tree must name it in that role; its quoted form (`quote_at`) must too.
//!
//! It lives in `sql-safety` (a named exception, new file) because this crate already depends
//! on both `sql-ident` and `sql-oracle-pg` (libpg_query) and reads TOML; `sql-ident` reaches
//! neither, and no manifest may change.

use sql_dialect::DialectId;
use sql_ident::quote::{PgEncodingClass, Position, QuoteCtx, needs_quoting_at, quote_at};
use sql_oracle_pg::tree::parse_tree;

/// A statement with `{w}` where the name goes, and the protobuf field that must hold it.
type Template = (&'static str, &'static str);

fn templates(pos: Position) -> &'static [Template] {
    match pos {
        Position::Relation => &[
            ("SELECT * FROM {w}", "relname"),
            ("SELECT * FROM {w} JOIN u ON true", "relname"),
            ("SELECT * FROM {w} WHERE true", "relname"),
            ("SELECT * FROM u, {w}", "relname"),
            ("INSERT INTO {w} VALUES (1)", "relname"),
            ("UPDATE {w} SET a = 1", "relname"),
            ("DELETE FROM {w}", "relname"),
            ("CREATE TABLE {w} (a int)", "relname"),
            ("TABLE {w}", "relname"),
        ],
        Position::Column => &[
            ("SELECT {w} FROM t", "sval"),
            ("SELECT {w}, a FROM t", "sval"),
            ("SELECT a, {w} FROM t", "sval"),
            ("SELECT a FROM t WHERE {w} = 1", "sval"),
            ("SELECT a FROM t WHERE {w} IS NULL", "sval"),
            ("SELECT a FROM t ORDER BY {w}", "sval"),
            ("SELECT a FROM t GROUP BY {w}", "sval"),
            ("SELECT a FROM t JOIN u USING ({w})", "sval"),
            ("INSERT INTO t ({w}) VALUES (1)", "name"),
            ("UPDATE t SET {w} = 1", "name"),
            ("CREATE TABLE t ({w} int)", "colname"),
        ],
        Position::Alias => &[
            ("SELECT * FROM t AS {w}", "aliasname"),
            ("SELECT * FROM t {w}", "aliasname"),
            ("SELECT * FROM t {w} WHERE true", "aliasname"),
            ("SELECT * FROM t {w} JOIN u ON true", "aliasname"),
            ("SELECT * FROM t {w}, u", "aliasname"),
            ("SELECT * FROM (SELECT 1) {w}", "aliasname"),
            ("UPDATE t {w} SET a = 1", "aliasname"),
            ("DELETE FROM t {w} WHERE true", "aliasname"),
            ("WITH {w} AS (SELECT 1) SELECT 1", "ctename"),
        ],
        Position::ColumnLabel => &[
            ("SELECT 1 AS {w}", "name"),
            ("SELECT a AS {w} FROM t", "name"),
            ("SELECT a AS {w}, b FROM t", "name"),
            ("SELECT interval '1' AS {w}", "name"),
        ],
        Position::BareLabel => &[
            ("SELECT 1 {w}", "name"),
            ("SELECT a {w} FROM t", "name"),
            ("SELECT a {w}, b FROM t", "name"),
            ("SELECT interval '1' {w}", "name"),
            ("SELECT a {w} FROM t WHERE true", "name"),
        ],
        Position::Function => &[
            ("SELECT {w}(1)", "sval"),
            ("SELECT {w}()", "sval"),
            ("SELECT {w}(a) FROM t", "sval"),
            ("SELECT a FROM t WHERE {w}(a)", "sval"),
            ("SELECT a FROM t GROUP BY {w}(a)", "sval"),
            ("SELECT a FROM t ORDER BY {w}(a)", "sval"),
            (
                "CREATE FUNCTION {w}() RETURNS int LANGUAGE sql AS 'select 1'",
                "sval",
            ),
        ],
    }
}

const POSITIONS: [Position; 6] = [
    Position::Relation,
    Position::Column,
    Position::Alias,
    Position::ColumnLabel,
    Position::BareLabel,
    Position::Function,
];

/// Every word of the PostgreSQL keyword table, lower case.
fn pg_keywords() -> Vec<String> {
    let data: toml::Value =
        toml::from_str(include_str!("../../sql-dialect/data/keywords/pg.toml")).expect("pg.toml");
    data["keywords"]
        .as_array()
        .expect("keywords")
        .iter()
        .map(|row| row["word"].as_str().expect("word").to_ascii_lowercase())
        .collect()
}

/// Whether `sql` parses and its tree has `field: "<name>"`.
fn names(sql: &str, field: &str, name: &str) -> bool {
    parse_tree(sql).is_ok_and(|t| format!("{t:?}").contains(&format!("{field}: {name:?}")))
}

#[test]
fn every_bare_name_parses_and_names_itself_at_its_position() {
    let words = pg_keywords();
    assert!(words.len() > 450, "{}", words.len());
    let mut names_to_try: Vec<String> = words;
    names_to_try.extend(
        [
            "items",
            "users",
            "_x",
            "a1",
            "müşteri",
            "ılık",
            "日本",
            "straße",
        ]
        .map(String::from),
    );
    // A UTF-8 server: non-ASCII lower-case letters are declared bare there.
    let ctx = QuoteCtx {
        pg_server_encoding: PgEncodingClass::of("UTF8"),
        ..QuoteCtx::default()
    };
    let d = DialectId::Postgres;
    let mut bad = Vec::new();
    let mut bare_count = 0usize;
    for w in &names_to_try {
        for pos in POSITIONS {
            let bare = !needs_quoting_at(d, w, pos, &ctx);
            let quoted = quote_at(d, w, pos, &ctx).expect("PostgreSQL quotes");
            for &(template, field) in templates(pos) {
                if bare {
                    bare_count += 1;
                    if !names(&template.replace("{w}", w), field, w) {
                        bad.push(format!("bare {w:?} at {pos:?}: {template}"));
                    }
                }
                if !names(&template.replace("{w}", &quoted), field, w) {
                    bad.push(format!("{quoted} at {pos:?}: {template}"));
                }
            }
        }
    }
    // The bare branch is exercised (unreserved words are bare at most positions).
    assert!(bare_count > 5_000, "{bare_count}");
    assert!(
        bad.is_empty(),
        "{} failures:\n{}",
        bad.len(),
        bad.join("\n")
    );
}
