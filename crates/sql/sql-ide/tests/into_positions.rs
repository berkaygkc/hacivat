// ## m5-t38-fr2
//! M5 Task 38, fix round 2 (N3, N4; the review's probe D, adopted): what an `INTO` position
//! offers. `INSERT`/`REPLACE`/`MERGE INTO` name an existing table (tables are listed); a
//! SELECT's `INTO` never lists existing tables: PostgreSQL's names a table it creates (a new
//! name, with `TEMP`/`UNLOGGED`/`TABLE`), MySQL/MariaDB's takes `OUTFILE`, `DUMPFILE` or
//! variables (keywords only), before `FROM` and at the end alike. Plus the review's case h
//! (C-M5-11 under an outer `UPDATE`).
//!
//! Every request runs on a big-stack thread, as the parse pool runs it (R-M5-25).

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::completion::insert::AliasMode;
use sql_ide::{CompletionConfig, CompletionList, ItemKind, Trigger, completions};
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::TextSize;

const PG: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "users", "columns": [
      { "name": "id", "type": "bigint", "pk": true }, { "name": "name", "type": "text" } ] },
    { "name": "orders", "columns": [
      { "name": "id", "type": "bigint", "pk": true }, { "name": "user_id", "type": "bigint" } ] } ] } ] }"#;

const MY: &str = r#"{
  "dialect": "mysql", "lower_case_table_names": 0, "databases": ["hv"], "search_path": ["hv"],
  "schemas": [ { "name": "hv", "relations": [
    { "name": "users", "columns": [ { "name": "id", "type": "bigint" } ] },
    { "name": "orders", "columns": [ { "name": "id", "type": "bigint" } ] } ] } ] }"#;

fn run_with(
    d: DialectId,
    json: &'static str,
    text: &str,
    trigger: Trigger,
    cfg: CompletionConfig,
) -> CompletionList {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("into-positions".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(json).unwrap()));
        let config = FileConfig {
            connection: Some(ConnId(0)),
            mode: ResolveMode::Playground,
            ..FileConfig::default()
        };
        let v = match d {
            DialectId::Postgres => ServerVersion::new(16, 0, 0),
            DialectId::MariaDb => ServerVersion::new(11, 4, 0),
            _ => ServerVersion::new(8, 4, 0),
        };
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            DialectCtx::new(d, Some(v)),
            ClientFlavor::None,
            &config,
        );
        completions(
            &db.analysis(),
            FileId(0),
            TextSize::from(u32::try_from(at).unwrap()),
            trigger,
            &cfg,
        )
        .expect("not cancelled")
    })
    .expect("a thread")
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn run(d: DialectId, json: &'static str, text: &str, trigger: Trigger) -> CompletionList {
    run_with(d, json, text, trigger, CompletionConfig::default())
}

fn tables(l: &CompletionList) -> Vec<String> {
    l.items
        .iter()
        .filter(|i| i.kind == ItemKind::Table)
        .map(|i| i.insert.text.to_string())
        .collect()
}

fn keywords(l: &CompletionList) -> Vec<String> {
    l.items
        .iter()
        .filter(|i| i.kind == ItemKind::Keyword)
        .map(|i| i.label.to_string())
        .collect()
}

const SPACE: Trigger = Trigger::Character(' ');
const INVOKED: Trigger = Trigger::Invoked;

/// `INSERT`/`REPLACE`/`MERGE INTO` and the `FROM` of a SELECT with an `INTO` list tables.
#[test]
fn into_lists_tables_where_it_names_one() {
    for (text, trigger) in [
        ("INSERT INTO ┃", SPACE),
        ("INSERT INTO us┃", INVOKED),
        ("MERGE INTO ┃", SPACE),
        ("SELECT * INTO t FROM us┃", INVOKED),
        ("INSERT INTO users SELECT * FROM ord┃", INVOKED),
    ] {
        let l = run(DialectId::Postgres, PG, text, trigger);
        assert!(!tables(&l).is_empty(), "pg {text:?}: {:?}", l.items);
    }
    for d in [DialectId::MySql, DialectId::MariaDb] {
        for (text, trigger) in [
            ("INSERT INTO ┃", SPACE),
            ("REPLACE INTO ┃", SPACE),
            ("INSERT INTO us┃", INVOKED),
            ("SELECT id INTO @v FROM us┃", INVOKED),
            ("SELECT id FROM us┃ INTO @v", INVOKED),
        ] {
            let l = run(d, MY, text, trigger);
            assert!(!tables(&l).is_empty(), "{d:?} {text:?}: {:?}", l.items);
        }
    }
}

/// N4: PostgreSQL's `SELECT … INTO ┃` offers no existing table, and its keywords again.
#[test]
fn pg_select_into_offers_its_keywords_and_no_table() {
    let l = run(
        DialectId::Postgres,
        PG,
        "SELECT id INTO ┃ FROM users",
        SPACE,
    );
    assert!(tables(&l).is_empty(), "{:?}", l.items);
    let kw = keywords(&l);
    for k in ["TEMP", "TEMPORARY", "UNLOGGED", "TABLE"] {
        assert!(kw.iter().any(|w| w == k), "{k} offered: {kw:?}");
    }
    let l = run(
        DialectId::Postgres,
        PG,
        "SELECT id INTO TEMP ┃ FROM users",
        SPACE,
    );
    assert!(tables(&l).is_empty(), "{:?}", l.items);
    assert_eq!(keywords(&l), vec!["TABLE".to_string()]);
    let l = run(
        DialectId::Postgres,
        PG,
        "SELECT id INTO us┃ FROM users",
        INVOKED,
    );
    assert!(tables(&l).is_empty(), "{:?}", l.items);
}

/// N3: MySQL/MariaDB's `SELECT … INTO ┃`, before `FROM` and at the end, offers keywords only
/// (`OUTFILE`, `DUMPFILE`), never an existing table.
#[test]
fn mysql_select_into_offers_keywords_only_in_both_positions() {
    for d in [DialectId::MySql, DialectId::MariaDb] {
        for text in ["SELECT id INTO ┃ FROM users", "SELECT id FROM users INTO ┃"] {
            let l = run(d, MY, text, SPACE);
            assert!(tables(&l).is_empty(), "{d:?} {text:?}: {:?}", l.items);
            assert!(
                l.items.iter().all(|i| i.kind == ItemKind::Keyword),
                "{d:?} {text:?}: keywords only: {:?}",
                l.items
            );
            let kw = keywords(&l);
            for k in ["OUTFILE", "DUMPFILE"] {
                assert!(kw.iter().any(|w| w == k), "{d:?} {text:?}: {k}: {kw:?}");
            }
        }
    }
}

/// The review's case h: an outer `UPDATE`'s `users.id` keeps its item (C-M5-11).
#[test]
fn an_outer_update_target_keeps_its_qualifier() {
    for mode in [AliasMode::Off, AliasMode::Plain] {
        let mut cfg = CompletionConfig::default();
        cfg.insertion.aliases = mode;
        cfg.joins.use_aliases = mode != AliasMode::Off;
        let l = run_with(
            DialectId::Postgres,
            PG,
            "UPDATE users SET name = (SELECT 'x' FROM use┃ WHERE users.id = 1)",
            INVOKED,
            cfg,
        );
        let got = tables(&l);
        assert!(!got.is_empty(), "{mode:?}: {:?}", l.items);
        assert!(
            !got.iter().any(|t| t == "users"),
            "{mode:?}: never bare: {got:?}"
        );
    }
}
