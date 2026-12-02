//! M5 Task 33a fix round 1: the review's hostile probes kept as regressions (I1 cost and
//! cancellation, I2 the statement at the caret through the split and the lexer, I3 new names,
//! I4 never an empty, complete answer where something is unknown, and the minors).

use std::sync::Arc;
use std::time::{Duration, Instant};

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::{CompletionConfig, CompletionList, ItemKind, Trigger, completions};
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::TextSize;

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");
const SEED_MY: &str = include_str!("../../sql-testkit/corpus/catalog/seed-mysql.json");

/// A catalog with routines, a set-returning function, an enum with a quote in a label, two
/// settings and a second schema.
const FNS: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "settings": ["work_mem", "search_path"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "t", "columns": [ { "name": "id", "type": "int" }, { "name": "st", "type": "mood" } ] } ],
    "types": [ { "name": "mood", "kind": "enum", "labels": ["sad", "ok", "it's"] } ],
    "functions": [ { "name": "my_fn", "kind": "function", "args": [], "returns": "int" },
                   { "name": "gen", "kind": "function", "returns_set": true,
                     "args": [{"name":"n","type":"int"}], "returns": "int" } ] },
    { "name": "other", "relations": [ { "name": "x", "columns": [ { "name": "a", "type": "int" } ] } ] } ] }"#;

#[derive(Clone, Copy)]
enum D {
    Pg,
    My,
}

struct Req {
    d: D,
    catalog: Option<&'static str>,
    mode: ResolveMode,
    reduced: bool,
}

fn pg(catalog: Option<&'static str>) -> Req {
    Req {
        d: D::Pg,
        catalog,
        mode: ResolveMode::Playground,
        reduced: false,
    }
}

fn my() -> Req {
    Req {
        d: D::My,
        catalog: Some(SEED_MY),
        mode: ResolveMode::Playground,
        reduced: false,
    }
}

fn complete(r: Req, text: &str) -> CompletionList {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("compl-fr1".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        let connection = r.catalog.map(|json| {
            db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(json).unwrap()));
            ConnId(0)
        });
        let (ctx, flavor) = match r.d {
            D::Pg => (
                DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0))),
                ClientFlavor::Psql,
            ),
            D::My => (
                DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0))),
                ClientFlavor::MySqlCli,
            ),
        };
        let config = FileConfig {
            connection,
            mode: r.mode,
            reduced_tier: r.reduced,
            ..FileConfig::default()
        };
        db.open(FileId(0), Arc::from(clean.as_str()), ctx, flavor, &config);
        completions(
            &db.analysis(),
            FileId(0),
            TextSize::from(at as u32),
            Trigger::Invoked,
            &CompletionConfig::default(),
        )
        .expect("not cancelled")
    })
    .expect("a thread")
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn labels(l: &CompletionList) -> Vec<&str> {
    l.items.iter().map(|i| &*i.label).collect()
}

fn kinds(l: &CompletionList, k: ItemKind) -> Vec<&str> {
    l.items
        .iter()
        .filter(|i| i.kind == k)
        .map(|i| &*i.label)
        .collect()
}

fn insert_of<'a>(l: &'a CompletionList, label: &str) -> &'a str {
    &l.items
        .iter()
        .find(|i| &*i.label == label)
        .unwrap_or_else(|| panic!("{label} among {:?}", labels(l)))
        .insert
        .text
}

/// Certainly nothing: an empty, complete answer.
fn assert_nothing(l: &CompletionList, what: &str) {
    assert!(l.items.is_empty(), "{what}: {:?}", labels(l));
    assert!(!l.is_incomplete, "{what}: certain");
}

/// Nothing known: empty, but incomplete (never "nothing there").
fn assert_unknown(l: &CompletionList, what: &str) {
    assert!(l.items.is_empty(), "{what}: {:?}", labels(l));
    assert!(l.is_incomplete, "{what}: must say it is incomplete");
}

fn huge_catalog(n: usize) -> &'static str {
    let mut s = String::from(
        r#"{"dialect":"postgres","encoding":"UTF8","databases":["postgres"],"search_path":["public"],"schemas":[{"name":"public","relations":["#,
    );
    for i in 0..n {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(
            r#"{{"name":"tbl_{i}","columns":[{{"name":"id","type":"int"}}]}}"#
        ));
    }
    s.push_str("]}]}");
    Box::leak(s.into_boxed_str())
}

// --- I1 ------------------------------------------------------------------------------------

/// 20,000 relations after FROM: the list is cut at 200 (and says so), the insertions of the
/// kept items only are rendered.
#[test]
fn a_large_catalog_answers_the_first_two_hundred() {
    let l = complete(pg(Some(huge_catalog(20_000))), "SELECT * FROM ┃");
    assert_eq!(l.items.len(), 200);
    assert!(l.is_incomplete);
    assert_eq!(&*l.items[0].label, "tbl_0");
    assert_eq!(&*l.items[0].insert.text, "tbl_0 t");
    let l = complete(pg(Some(huge_catalog(20_000))), "SELECT * FROM tbl_1999┃");
    assert_eq!(
        labels(&l),
        vec![
            "tbl_1999",
            "tbl_19990",
            "tbl_19991",
            "tbl_19992",
            "tbl_19993",
            "tbl_19994",
            "tbl_19995",
            "tbl_19996",
            "tbl_19997",
            "tbl_19998",
            "tbl_19999"
        ]
    );
    assert!(l.items[0].preselect);
}

/// I1's bound: 20,000 relations complete in under 20 ms (release, warm).
#[test]
#[ignore = "perf"]
fn twenty_thousand_relations_complete_under_twenty_ms() {
    let cat = huge_catalog(20_000);
    let took = sql_text::stack::spawn_big_stack("compl-perf".into(), move || {
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(cat).unwrap()));
        let text = "SELECT * FROM ";
        db.open(
            FileId(0),
            Arc::from(text),
            DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0))),
            ClientFlavor::Psql,
            &FileConfig {
                connection: Some(ConnId(0)),
                ..FileConfig::default()
            },
        );
        let a = db.analysis();
        let at = TextSize::of(text);
        let cfg = CompletionConfig::default();
        let _ = completions(&a, FileId(0), at, Trigger::Invoked, &cfg).unwrap();
        let mut best = Duration::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            let l = completions(&a, FileId(0), at, Trigger::Invoked, &cfg).unwrap();
            best = best.min(t.elapsed());
            assert_eq!(l.items.len(), 200);
        }
        best
    })
    .unwrap()
    .join()
    .unwrap();
    println!(
        "HV-FACT T33a completion_20k_relations_ms={:.2}",
        took.as_secs_f64() * 1e3
    );
    if !cfg!(debug_assertions) {
        assert!(took < Duration::from_millis(20), "{took:?}");
    }
}

// --- I2 ------------------------------------------------------------------------------------

#[test]
fn comments_between_and_after_statements_complete_nothing() {
    for text in [
        "SELECT 1\n/* a; b\n c┃ */",
        "SELECT 1;\n/* x\n y; FROM cu┃ */\nSELECT 2;",
        "SELECT * FROM customers\n/* note; SELECT * FROM cu┃ */",
        "SELECT 1 --┃",
        "SELECT 1 -- c┃",
        "SELECT 1 /* a /* b */ c┃ */ FROM customers",
    ] {
        assert_nothing(&complete(pg(Some(SEED)), text), text);
    }
    // A `;` inside a comment on the statement's line ends nothing.
    let l = complete(pg(Some(SEED)), "SELECT * FROM customers c /* ; */ W┃");
    assert_eq!(labels(&l), vec!["WHERE", "WINDOW"]);
    // A line comment's `;` neither: the line break after it starts a new statement.
    let l = complete(pg(Some(SEED)), "SELECT * FROM customers c -- a;b\n┃");
    assert!(labels(&l).contains(&"SELECT"), "{:?}", labels(&l));
    let l = complete(
        pg(Some(SEED)),
        "SELECT * FROM customers c -- x;y\nWHERE c.┃",
    );
    assert!(labels(&l).contains(&"email"));
}

#[test]
fn copy_data_and_client_commands_complete_nothing() {
    for text in [
        "COPY customers FROM STDIN;\n1\tfo┃o\n\\.\n",
        "COPY customers FROM STDIN;\nSEL┃\n\\.\n",
        "COPY customers FROM stdin;\ncust┃\n\\.\n",
        "\\d cust┃",
    ] {
        assert_nothing(&complete(pg(Some(SEED)), text), text);
    }
    // After a client command line, a statement starts.
    let l = complete(pg(Some(SEED)), "\\set x 1\nSEL┃");
    assert_eq!(labels(&l), vec!["SELECT"]);
    let l = complete(pg(Some(SEED)), "SELECT 1;\n\\set x 1\n┃");
    assert!(labels(&l).contains(&"SELECT"));
    let l = complete(pg(Some(SEED)), "\\set x 1\nSELECT * FROM cust┃");
    assert_eq!(labels(&l), vec!["customers"]);
}

// --- I3 ------------------------------------------------------------------------------------

#[test]
fn a_definition_s_new_name_offers_no_relation() {
    for text in [
        "CREATE TABLE ┃",
        "CREATE TABLE ┃ (a int)",
        "CREATE TABLE cu┃",
        "CREATE VIEW ┃",
        "CREATE MATERIALIZED VIEW ┃",
        "CREATE INDEX ┃",
        "CREATE SCHEMA ┃",
        "CREATE FUNCTION ┃",
        "CREATE SEQUENCE ┃",
        "CREATE TYPE ┃",
        "CREATE OR REPLACE VIEW ┃",
        "ALTER TABLE customers RENAME TO ┃",
        "CREATE TABLE t (a int, ┃",
    ] {
        let l = complete(pg(Some(SEED)), text);
        assert!(
            kinds(&l, ItemKind::Table).is_empty()
                && kinds(&l, ItemKind::Column).is_empty()
                && kinds(&l, ItemKind::Type).is_empty(),
            "{text}: {:?}",
            labels(&l)
        );
    }
    // The relation of a definition is still a relation position.
    let l = complete(pg(Some(SEED)), "CREATE INDEX i ON ┃");
    assert!(labels(&l).contains(&"customers"));
}

// --- I4 ------------------------------------------------------------------------------------

#[test]
fn enum_labels_are_incomplete_when_unknown_and_follow_assignments() {
    assert_unknown(
        &complete(pg(None), "SELECT * FROM orders WHERE status = '┃'"),
        "no connection",
    );
    assert_unknown(
        &complete(
            pg(Some(SEED)),
            "SELECT * FROM pg_catalog.nope WHERE status = '┃'",
        ),
        "an unloaded relation",
    );
    // A built-in type is certainly no enum.
    assert_nothing(
        &complete(pg(Some(SEED)), "SELECT * FROM orders WHERE note = '┃'"),
        "text",
    );
    // Assignments: UPDATE … SET and INSERT … VALUES (by the column list and by position).
    let l = complete(pg(Some(SEED)), "UPDATE orders SET status = 'pa┃'");
    assert_eq!(labels(&l), vec!["paid"]);
    let l = complete(
        pg(Some(SEED)),
        "INSERT INTO orders (note, status) VALUES ('x', 'sh┃')",
    );
    assert_eq!(labels(&l), vec!["shipped"]);
    let l = complete(pg(Some(FNS)), "INSERT INTO t VALUES (1, 'o┃')");
    assert_eq!(labels(&l), vec!["ok"]);
    // A label with a quote is inserted doubled; MySQL's double-quoted string keeps its quote.
    let l = complete(pg(Some(FNS)), "SELECT * FROM t WHERE st = 'it┃'");
    assert_eq!(insert_of(&l, "it's"), "it''s");
    let text = "SELECT * FROM orders WHERE status = \"sh┃\"";
    let l = complete(my(), text);
    assert_eq!(labels(&l), vec!["shipped"]);
    assert_eq!(
        usize::from(l.replace_range.start()),
        text.find('"').unwrap() + 1
    );
}

#[test]
fn enum_labels_after_an_unread_effect_are_unverified_or_incomplete() {
    let l = complete(
        Req {
            d: D::Pg,
            catalog: Some(SEED),
            mode: ResolveMode::Script,
            reduced: true,
        },
        "SELECT 1;\nSELECT * FROM orders WHERE status = '┃'",
    );
    assert!(l.is_incomplete);
    assert!(
        l.items.iter().all(|i| i
            .detail
            .as_ref()
            .is_some_and(|m| m.code.ends_with("-unverified"))),
        "{:?}",
        l.items
    );
}

#[test]
fn schema_qualified_and_lateral_routines_are_offered() {
    let l = complete(pg(Some(FNS)), "SELECT public.my┃");
    assert_eq!(labels(&l), vec!["my_fn"]);
    assert_eq!(insert_of(&l, "my_fn"), "my_fn()");
    let l = complete(pg(Some(FNS)), "SELECT * FROM public.ge┃");
    assert_eq!(labels(&l), vec!["gen"]);
    let l = complete(pg(Some(FNS)), "SELECT * FROM t, LATERAL ge┃");
    assert_eq!(labels(&l), vec!["gen"]);
    // A set-returning position offers no plain function.
    let l = complete(pg(Some(FNS)), "SELECT * FROM my┃");
    assert!(l.items.is_empty(), "{:?}", labels(&l));
}

#[test]
fn unlisted_object_kinds_are_incomplete() {
    for text in [
        "DROP INDEX ┃",
        "DROP SEQUENCE ┃",
        "SET ROLE ┃",
        "GRANT SELECT ON t TO ┃",
        "SELECT * FROM customers WHERE id = :va┃",
    ] {
        let l = complete(pg(Some(FNS)), text);
        assert!(l.is_incomplete, "{text}");
        assert!(
            kinds(&l, ItemKind::Keyword).is_empty(),
            "{text}: {:?}",
            labels(&l)
        );
    }
    let l = complete(my(), "SELECT @us┃ FROM orders");
    assert_unknown(&l, "a MySQL user variable");
    // A statement the grammar does not read yet.
    assert!(complete(my(), "SHOW ┃").is_incomplete);
}

#[test]
fn using_with_a_derived_operand_is_incomplete_not_its_inner_relations() {
    let l = complete(
        pg(Some(SEED)),
        "SELECT * FROM (SELECT * FROM order_items) s JOIN shipments USING (┃)",
    );
    assert!(l.is_incomplete);
    assert!(
        l.items.is_empty(),
        "inner relations are no columns: {:?}",
        labels(&l)
    );
    let l = complete(
        pg(Some(SEED)),
        "SELECT * FROM order_items oi JOIN shipments s USING (┃)",
    );
    assert!(!l.is_incomplete);
    assert_eq!(labels(&l), vec!["line_no", "order_id"]);
}

// --- Minors --------------------------------------------------------------------------------

#[test]
fn bit_and_hex_strings_complete_nothing() {
    for text in [
        "SELECT * FROM customers WHERE x = X'ab┃'",
        "SELECT * FROM customers WHERE x = B'01┃'",
        "SELECT X'ca┃'",
    ] {
        assert_nothing(&complete(pg(Some(SEED)), text), text);
    }
}

#[test]
fn qualifiers_cross_line_breaks() {
    for text in [
        "SELECT c.\n┃ FROM customers c",
        "SELECT c.\r\n┃ FROM customers c",
        "SELECT c\n.┃ FROM customers c",
    ] {
        let l = complete(pg(Some(SEED)), text);
        assert_eq!(l.items.len(), 8, "{text}: {:?}", labels(&l));
        assert!(kinds(&l, ItemKind::Keyword).is_empty());
    }
}

#[test]
fn operators_follow_a_complete_operand() {
    let l = complete(
        pg(Some(SEED)),
        "SELECT * FROM customers c WHERE c.id = 1 AN┃",
    );
    assert_eq!(labels(&l), vec!["AND"]);
    let l = complete(
        pg(Some(SEED)),
        "SELECT * FROM customers c WHERE c.is_active O┃",
    );
    assert!(labels(&l).contains(&"OR"), "{:?}", labels(&l));
    // Not after a FROM item.
    let l = complete(pg(Some(SEED)), "SELECT * FROM customers c AN┃");
    assert!(!labels(&l).contains(&"AND"));
}

#[test]
fn mysql_variables_aliases_and_executable_comments() {
    let l = complete(my(), "SELECT @@session.sql┃");
    assert_eq!(labels(&l), vec!["sql_mode", "sql_safe_updates"]);
    let l = complete(my(), "UPDATE ord┃");
    assert_eq!(insert_of(&l, "orders"), "orders o");
    // MySQL 8.4 reads a single-table DELETE alias (from 8.0.16).
    let l = complete(my(), "DELETE FROM ord┃");
    assert_eq!(insert_of(&l, "orders"), "orders o");
    // An executable comment before the caret is read as the server reads it.
    let l = complete(my(), "SELECT /*!40101 SQL_NO_CACHE */ id, ┃ FROM orders");
    assert!(
        kinds(&l, ItemKind::Column).contains(&"note"),
        "{:?}",
        labels(&l)
    );
}

// --- Re-review (fix round 2) ---------------------------------------------------------------

const LITE: &str = r#"{
  "dialect": "sqlite", "databases": ["main"], "search_path": ["main"],
  "schemas": [ { "name": "main", "relations": [
    { "name": "orders", "columns": [ { "name": "id", "type": "INTEGER", "pk": true } ] } ] } ] }"#;

fn lite(text: &str) -> CompletionList {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("compl-fr2".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(LITE).unwrap()));
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            DialectCtx::new(DialectId::Sqlite, None),
            ClientFlavor::Sqlite3,
            &FileConfig {
                connection: Some(ConnId(0)),
                ..FileConfig::default()
            },
        );
        completions(
            &db.analysis(),
            FileId(0),
            TextSize::from(at as u32),
            Trigger::Invoked,
            &CompletionConfig::default(),
        )
        .unwrap()
    })
    .unwrap()
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// SQLite's `UPDATE`/`DELETE` target (`qualified-table-name`) reads an alias only after `AS`
/// (`UPDATE orders o SET …` is a syntax error); a FROM item takes the plain form.
#[test]
fn sqlite_dml_target_alias_takes_as() {
    assert_eq!(insert_of(&lite("UPDATE ord┃"), "orders"), "orders AS o");
    assert_eq!(
        insert_of(&lite("DELETE FROM ord┃"), "orders"),
        "orders AS o"
    );
    assert_eq!(insert_of(&lite("SELECT * FROM ord┃"), "orders"), "orders o");
    // PostgreSQL and MySQL take the plain alias there.
    assert_eq!(
        insert_of(&complete(pg(Some(SEED)), "UPDATE ord┃"), "orders"),
        "orders o"
    );
    assert_eq!(
        insert_of(&complete(my(), "UPDATE ord┃"), "orders"),
        "orders o"
    );
}

#[test]
fn copy_data_at_a_line_start_completes_nothing() {
    for text in [
        "COPY customers FROM STDIN;\n┃1\tfoo\n\\.\n",
        "COPY customers FROM STDIN;\n1\tfoo\n┃\\.\n",
    ] {
        assert_nothing(&complete(pg(Some(SEED)), text), text);
    }
}

/// `mood` holds a label with a quote and one with a backslash.
const MOODS: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "t", "columns": [ { "name": "st", "type": "mood" } ] } ],
    "types": [ { "name": "mood", "kind": "enum", "labels": ["it's", "x\\y"] } ] } ] }"#;

/// MySQL: the labels as `COLUMN_TYPE` prints them (a backslash escaped, a quote doubled).
const MY_MOODS: &str = r#"{
  "dialect": "mysql", "lower_case_table_names": 0, "databases": ["hv"], "search_path": ["hv"],
  "schemas": [ { "name": "hv", "relations": [
    { "name": "t", "columns": [ { "name": "st", "type": "enum('it''s','x\\\\y')" } ] } ] } ] }"#;

#[test]
fn enum_labels_are_escaped_for_their_string() {
    // PostgreSQL, standard string: the quote doubled, the backslash as is.
    let l = complete(pg(Some(MOODS)), "SELECT * FROM t WHERE st = '┃'");
    assert_eq!(insert_of(&l, "it's"), "it''s");
    assert_eq!(insert_of(&l, "x\\y"), "x\\y");
    // An `E'…'` string escapes the backslash, and its typed escapes match.
    let l = complete(pg(Some(MOODS)), "SELECT * FROM t WHERE st = E'x┃'");
    assert_eq!(insert_of(&l, "x\\y"), "x\\\\y");
    let l = complete(pg(Some(MOODS)), "SELECT * FROM t WHERE st = E'x\\\\┃'");
    assert_eq!(labels(&l), vec!["x\\y"]);
    // MySQL: `COLUMN_TYPE` is unescaped; with the session's backslash mode unknown a label
    // holding a backslash is not inserted (and the list says it is incomplete).
    let r = || Req {
        d: D::My,
        catalog: Some(MY_MOODS),
        mode: ResolveMode::Playground,
        reduced: false,
    };
    let l = complete(r(), "SELECT * FROM t WHERE st = '┃'");
    assert_eq!(labels(&l), vec!["it's"]);
    assert_eq!(insert_of(&l, "it's"), "it''s");
    assert!(l.is_incomplete);
    // A typed `\'` matches the quote.
    let l = complete(r(), "SELECT * FROM t WHERE st = 'it\\'┃'");
    assert_eq!(labels(&l), vec!["it's"]);
}
