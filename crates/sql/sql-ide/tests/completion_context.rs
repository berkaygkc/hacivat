//! M5 Task 33a: completion context detection and providers (alg/12 SQL-COMPL-01 test cases
//! 1-15, SQL-COMPL-03), over Task 25's analysis (`SqlDb`) with inline catalogs and the seed
//! fixture. Every request runs on a big-stack thread, as the parse pool runs them (R-M5-25),
//! except where a test checks the hop itself.

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::completion::context::{ColumnSource, Role};
use sql_ide::completion::{take_probe_threads, trace_probe_threads};
use sql_ide::{
    CompletionConfig, CompletionItem, CompletionList, ItemKind, Trigger, completion::detect,
    completions,
};
use sql_parser::pool::ParsePool;
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::{TextRange, TextSize};

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");

/// `users(id, name, email)`, `posts(id, user_id → users.id, title)`, `t` with an identity, a
/// generated column and plain ones, and the MERGE pair `tgt(id, a)`, `src(id, b)`.
const SHOP: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "users", "columns": [
      { "name": "id", "type": "bigint", "pk": true },
      { "name": "name", "type": "text" },
      { "name": "email", "type": "text", "nullable": false } ] },
    { "name": "posts", "columns": [
      { "name": "id", "type": "bigint", "pk": true },
      { "name": "user_id", "type": "bigint" },
      { "name": "title", "type": "text" } ],
      "foreign_keys": [ { "columns": ["user_id"],
        "references": { "schema": "public", "table": "users", "columns": ["id"] } } ] },
    { "name": "t", "columns": [
      { "name": "id", "type": "bigint", "identity": "always", "pk": true },
      { "name": "a", "type": "int" },
      { "name": "b", "type": "int" },
      { "name": "total", "type": "int", "generated": "stored" },
      { "name": "d", "type": "int" } ] },
    { "name": "tgt", "columns": [
      { "name": "id", "type": "bigint" }, { "name": "a", "type": "int" } ] },
    { "name": "src", "columns": [
      { "name": "id", "type": "bigint" }, { "name": "b", "type": "int" } ] } ] } ] }"#;

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)))
}

/// A database holding `text` (with one `┃`, removed) as file 0, against `catalog` (JSON) when
/// given, in `mode`; and the caret.
fn db_with(catalog: Option<&str>, mode: ResolveMode, text: &str) -> (SqlDb, TextSize) {
    let at = text.find('┃').expect("a caret");
    let clean = text.replacen('┃', "", 1);
    let mut db = SqlDb::new();
    let connection = catalog.map(|json| {
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(json).unwrap()));
        ConnId(0)
    });
    let config = FileConfig {
        connection,
        mode,
        ..FileConfig::default()
    };
    db.open(
        FileId(0),
        Arc::from(clean.as_str()),
        pg(),
        ClientFlavor::Psql,
        &config,
    );
    (db, TextSize::from(at as u32))
}

/// `f` on a 16 MiB thread (a parse-pool thread's stack).
fn big<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("compl-test".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn complete(catalog: Option<&'static str>, mode: ResolveMode, text: &str) -> CompletionList {
    let text = text.to_owned();
    big(move || {
        let (db, at) = db_with(catalog, mode, &text);
        completions(
            &db.analysis(),
            FileId(0),
            at,
            Trigger::Invoked,
            &CompletionConfig::default(),
        )
        .expect("not cancelled")
    })
}

fn labels(l: &CompletionList) -> Vec<&str> {
    l.items.iter().map(|i| &*i.label).collect()
}

fn of_kind(l: &CompletionList, k: ItemKind) -> Vec<&str> {
    l.items
        .iter()
        .filter(|i| i.kind == k)
        .map(|i| &*i.label)
        .collect()
}

fn sorted(mut v: Vec<&str>) -> Vec<&str> {
    v.sort_unstable();
    v
}

/// The text after accepting `item` over the list's replace range.
fn accept(text: &str, l: &CompletionList, item: &CompletionItem) -> String {
    let clean = text.replacen('┃', "", 1);
    let r = l.replace_range;
    format!(
        "{}{}{}",
        &clean[..usize::from(r.start())],
        item.insert.text,
        &clean[usize::from(r.end())..]
    )
}

/// SQL-COMPL-01 test case 1: `SELECT ┃ FROM users` → the columns of the FROM relation first.
#[test]
fn select_list_offers_columns_of_from_first() {
    let text = "SELECT ┃ FROM users";
    let l = complete(Some(SHOP), ResolveMode::Playground, text);
    let cols = sorted(of_kind(&l, ItemKind::Column));
    assert_eq!(cols, vec!["email", "id", "name"]);
    // Columns first (role fit +100, current level +60), keywords after them.
    assert!(
        l.items[..3].iter().all(|i| i.kind == ItemKind::Column),
        "{:?}",
        labels(&l)
    );
    assert!(of_kind(&l, ItemKind::Keyword).contains(&"DISTINCT"));
    assert!(
        of_kind(&l, ItemKind::Table).is_empty(),
        "no relation in a select list"
    );
    // Three columns tie: nothing is preselected; `id` (shortest) first, inserted bare.
    assert_eq!(&*l.items[0].label, "id");
    assert!(l.items.iter().all(|i| !i.preselect));
    assert_eq!(accept(text, &l, &l.items[0]), "SELECT id FROM users");
    // The context.
    let ctx = big(move || {
        let (db, at) = db_with(Some(SHOP), ResolveMode::Playground, text);
        detect(&db.analysis(), FileId(0), at, Trigger::Invoked)
            .unwrap()
            .expect("a context")
    });
    assert_eq!(ctx.role, Role::Column);
    assert_eq!(
        &ctx.roles[..],
        &[Role::Column, Role::Function, Role::Keyword]
    );
    assert_eq!(ctx.replace_range, TextRange::empty(TextSize::from(7)));
    assert!(ctx.scope.is_some());
}

/// SQL-COMPL-01 test case 4: a qualifier keeps only that item's columns, the alias being
/// declared after the caret.
#[test]
fn qualified_star_column_only_from_that_alias() {
    let text = "SELECT u.┃ FROM users u JOIN posts p ON u.id = p.user_id";
    let l = complete(Some(SHOP), ResolveMode::Playground, text);
    assert_eq!(sorted(labels(&l)), vec!["email", "id", "name"]);
    // Inserted bare after the written qualifier (no second qualification).
    let id = l.items.iter().find(|i| &*i.label == "id").unwrap();
    assert_eq!(
        accept(text, &l, id),
        "SELECT u.id FROM users u JOIN posts p ON u.id = p.user_id"
    );
    let text = "SELECT p.┃ FROM users u JOIN posts p ON u.id = p.user_id";
    let l = complete(Some(SHOP), ResolveMode::Playground, text);
    assert_eq!(sorted(labels(&l)), vec!["id", "title", "user_id"]);
    // A qualifier that names no item offers nothing.
    let l = complete(
        Some(SHOP),
        ResolveMode::Playground,
        "SELECT x.┃ FROM users u",
    );
    assert!(l.items.is_empty(), "{:?}", labels(&l));
}

/// SQL-COMPL-01 test case 6: `INSERT INTO t (` → t's columns without the listed ones, the
/// `GENERATED ALWAYS` identity and the generated column.
#[test]
fn insert_column_list_excludes_listed_and_generated() {
    let l = complete(Some(SHOP), ResolveMode::Playground, "INSERT INTO t (┃)");
    assert_eq!(sorted(labels(&l)), vec!["a", "b", "d"]);
    let l = complete(Some(SHOP), ResolveMode::Playground, "INSERT INTO t (a, ┃)");
    assert_eq!(sorted(labels(&l)), vec!["b", "d"]);
    let ctx = big(|| {
        let (db, at) = db_with(Some(SHOP), ResolveMode::Playground, "INSERT INTO t (a, ┃)");
        detect(&db.analysis(), FileId(0), at, Trigger::Invoked)
            .unwrap()
            .unwrap()
    });
    assert!(matches!(
        &ctx.columns,
        ColumnSource::Target { path, listed, settable: true }
            if path.len() == 1 && &*path[0].text == "t" && listed.len() == 1
    ));
    // An unknown target offers nothing and says the list is incomplete; it never invents one.
    let l = complete(Some(SHOP), ResolveMode::Playground, "INSERT INTO nope (┃)");
    assert!(l.items.is_empty());
    let l = complete(None, ResolveMode::Playground, "INSERT INTO t (┃)");
    assert!(l.items.is_empty());
    assert!(l.is_incomplete, "no catalog: unknown, not empty");
}

/// SQL-COMPL-01 step 2 and test case 9: an opened quote starts the replace range and is kept;
/// the name is inserted in its exact spelling, quoted and closed.
#[test]
fn opened_quote_keeps_the_quote_in_the_replace_range() {
    let text = "SELECT * FROM \"Us┃";
    let l = complete(Some(SHOP), ResolveMode::Playground, text);
    assert_eq!(labels(&l), vec!["users"]);
    assert_eq!(
        l.replace_range.start(),
        TextSize::from(14),
        "the quote is in the range"
    );
    assert!(l.items[0].preselect, "a lone Prefix match is preselected");
    assert_eq!(accept(text, &l, &l.items[0]), "SELECT * FROM \"users\" u");
    // Inside a closed quoted name the whole name is replaced.
    let text = "SELECT * FROM \"us┃ers\" WHERE true";
    let l = complete(Some(SHOP), ResolveMode::Playground, text);
    assert_eq!(
        l.replace_range,
        TextRange::new(TextSize::from(14), TextSize::from(21))
    );
    assert_eq!(
        accept(text, &l, &l.items[0]),
        "SELECT * FROM \"users\" u WHERE true"
    );
    // No keyword is offered inside a quote.
    assert!(of_kind(&l, ItemKind::Keyword).is_empty());
}

/// SQL-COMPL-01 test case 11: a `WHEN NOT MATCHED` branch sees only the source.
#[test]
fn merge_not_matched_insert_values_sees_only_source() {
    let head = "MERGE INTO tgt t USING src s ON t.id = s.id WHEN NOT MATCHED THEN INSERT VALUES (";
    let l = complete(Some(SHOP), ResolveMode::Playground, &format!("{head}s.┃)"));
    assert_eq!(sorted(labels(&l)), vec!["b", "id"]);
    let l = complete(Some(SHOP), ResolveMode::Playground, &format!("{head}t.┃)"));
    assert!(l.items.is_empty(), "{:?}", labels(&l));
    let l = complete(Some(SHOP), ResolveMode::Playground, &format!("{head}┃)"));
    let cols = sorted(of_kind(&l, ItemKind::Column));
    assert_eq!(cols, vec!["b", "id"], "the target's `a` is not visible");
}

/// SQL-COMPL-01 test case 15 (COMPL-15): an outer level's column is present and marked outer;
/// both `id`s are qualified (OnCollisions counts the outer level).
#[test]
fn outer_column_is_marked_outer() {
    let text =
        "SELECT * FROM customers c WHERE EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = ┃)";
    let l = complete(Some(SEED), ResolveMode::Playground, text);
    let outer = |i: &CompletionItem| {
        i.detail
            .as_ref()
            .is_some_and(|m| &*m.code == "compl.detail.outer-column")
    };
    let ids: Vec<(&str, bool)> = l
        .items
        .iter()
        .filter(|i| &*i.label == "id")
        .map(|i| (&*i.insert.text, outer(i)))
        .collect();
    assert_eq!(ids, vec![("o.id", false), ("c.id", true)]);
    // The current level first (+60 against +30).
    let first_outer = l.items.iter().position(outer).unwrap();
    let last_inner = l
        .items
        .iter()
        .rposition(|i| i.kind == ItemKind::Column && !outer(i))
        .unwrap();
    assert!(last_inner < first_outer);
    // A name only one level holds stays bare.
    let email = l.items.iter().find(|i| &*i.label == "email").unwrap();
    assert_eq!(&*email.insert.text, "email");
    assert!(outer(email));
}

/// SQL-COMPL-01 step 1 (COMPL-29): nothing inside a plain string or a comment; an enum
/// compared with a string offers its labels.
#[test]
fn no_completion_inside_a_plain_string_or_comment() {
    for text in [
        "SELECT * FROM customers WHERE full_name LIKE 'Ad┃'",
        "SELECT * FROM customers -- whe┃",
        "SELECT * FROM customers /* whe┃ */",
        "SELECT 'unterminated ┃",
        "SELECT $$ bod┃ $$",
        "SELECT 12┃",
    ] {
        let l = complete(Some(SEED), ResolveMode::Playground, text);
        assert!(l.items.is_empty(), "{text}: {:?}", labels(&l));
        assert!(!l.is_incomplete, "{text}: certainly nothing to offer");
    }
    // The control: the same position as code offers columns.
    let l = complete(
        Some(SEED),
        ResolveMode::Playground,
        "SELECT * FROM customers WHERE full_name LIKE ┃",
    );
    assert!(labels(&l).contains(&"full_name"));
    // An enum column compared with a string: its labels.
    let text = "SELECT * FROM orders WHERE status = 'pa┃'";
    let l = complete(Some(SEED), ResolveMode::Playground, text);
    assert_eq!(labels(&l), vec!["paid"]);
    assert_eq!(l.items[0].kind, ItemKind::Value);
    assert_eq!(
        accept(text, &l, &l.items[0]),
        "SELECT * FROM orders WHERE status = 'paid'"
    );
}

/// SQL-COMPL-01 edge case "no connection": keywords, the file's own DDL and the CTEs, and the
/// list says it is incomplete (catalog names are `Unknown`, never "no tables").
#[test]
fn no_connection_offers_keywords_ctes_and_file_ddl() {
    let text = "CREATE TABLE tmp_x(a int);\nWITH r AS (SELECT 1 x) SELECT * FROM ┃";
    let l = complete(None, ResolveMode::Script, text);
    assert!(l.is_incomplete);
    assert_eq!(of_kind(&l, ItemKind::Cte), vec!["r"]);
    assert_eq!(of_kind(&l, ItemKind::Table), vec!["tmp_x"]);
    assert!(of_kind(&l, ItemKind::Keyword).contains(&"LATERAL"));
    assert_eq!(&*l.items[0].label, "r", "the CTE leads (+40)");
    // A CTE's columns are known without a catalog.
    let l = complete(
        None,
        ResolveMode::Script,
        "WITH r AS (SELECT 1 AS x) SELECT ┃ FROM r",
    );
    assert_eq!(of_kind(&l, ItemKind::Column), vec!["x"]);
    // A select list without a connection: keywords, nothing invented.
    let l = complete(None, ResolveMode::Playground, "SELECT ┃");
    assert!(of_kind(&l, ItemKind::Keyword).contains(&"DISTINCT"));
    assert!(of_kind(&l, ItemKind::Column).is_empty());
    assert!(l.is_incomplete);
    // Playground ignores the file's DDL.
    let l = complete(
        None,
        ResolveMode::Playground,
        "CREATE TABLE tmp_x(a int);\nSELECT * FROM ┃",
    );
    assert!(of_kind(&l, ItemKind::Table).is_empty(), "{:?}", labels(&l));
}

/// R-M5-25: a request runs as a parse-pool job, and its marker reparse runs right there, on
/// the job's big stack (no hop, no other thread); the caller's thread never parses.
#[test]
fn probe_reparse_runs_on_the_pool() {
    let me = std::thread::current().id();
    assert!(!sql_text::stack::on_big_stack());
    trace_probe_threads(true);
    let pool = ParsePool::new(2);
    let (job_thread, list) = pool
        .run(|| {
            let (db, at) = db_with(Some(SHOP), ResolveMode::Playground, "SELECT ┃ FROM users");
            let l = completions(
                &db.analysis(),
                FileId(0),
                at,
                Trigger::Invoked,
                &CompletionConfig::default(),
            )
            .unwrap();
            (std::thread::current().id(), l)
        })
        .expect("the pool runs the request");
    let seen = take_probe_threads();
    trace_probe_threads(false);
    assert_eq!(
        sorted(of_kind(&list, ItemKind::Column)),
        vec!["email", "id", "name"]
    );
    // Other tests of this binary may record their own big-stack threads meanwhile; this
    // request's probe is the pool thread's, and nothing ran on this (small-stack) thread.
    assert!(
        seen.iter().any(|&(t, big)| t == job_thread && big),
        "the probe ran on the pool thread: {seen:?}"
    );
    assert!(seen.iter().all(|&(t, big)| big && t != me), "{seen:?}");
}

/// An unloaded namespace on the path: what is known is offered, and the list is incomplete.
#[test]
fn unloaded_namespace_is_incomplete_not_empty() {
    // The seed's search path is [pg_catalog (not loaded), public].
    let l = complete(Some(SEED), ResolveMode::Playground, "SELECT * FROM ┃");
    assert!(labels(&l).contains(&"customers"));
    assert!(l.is_incomplete);
    // A qualifier naming the unloaded schema: nothing known, incomplete.
    let l = complete(
        Some(SEED),
        ResolveMode::Playground,
        "SELECT * FROM pg_catalog.┃",
    );
    assert!(l.items.is_empty());
    assert!(l.is_incomplete);
    // A schema that certainly does not exist: nothing, and certain.
    let l = complete(Some(SHOP), ResolveMode::Playground, "SELECT * FROM nope.┃");
    assert!(l.items.is_empty());
    assert!(!l.is_incomplete);
}

/// The relation inserted after FROM gets its alias (R-M5-24 Plain, SQL-COMPL-03); a self join
/// numbers it; an alias position offers alias names only (A8).
#[test]
fn relations_insert_with_their_alias() {
    let text = "SELECT * FROM users u JOIN ┃";
    let l = complete(Some(SHOP), ResolveMode::Playground, text);
    let users = l.items.iter().find(|i| &*i.label == "users").unwrap();
    assert_eq!(&*users.insert.text, "users u2");
    let posts = l.items.iter().find(|i| &*i.label == "posts").unwrap();
    assert_eq!(&*posts.insert.text, "posts p");
    // Not yet mentioned in a JOIN operand: +10 over the mentioned `users`.
    assert!(posts.sort_score > users.sort_score);
    let l = complete(Some(SHOP), ResolveMode::Playground, "SELECT * FROM posts ┃");
    assert_eq!(labels(&l), vec!["p"]);
    assert!(of_kind(&l, ItemKind::Keyword).is_empty());
    // With a prefix typed, keywords join the alias names.
    let l = complete(
        Some(SHOP),
        ResolveMode::Playground,
        "SELECT * FROM posts W┃",
    );
    assert!(labels(&l).contains(&"WHERE"), "{:?}", labels(&l));
}

/// R-M5-82 / R-M5-16: in the viewport-only tier a statement after the first reads no earlier
/// statement (an unread effect is folded in), so nothing in its overlay is certain. Completion
/// still answers from the connection's catalog, marks those items unverified, says the list is
/// incomplete, and qualifies an inserted relation (its re-resolution is `Unknown`).
#[test]
fn large_file_answers_from_what_is_available() {
    let text = "SELECT 1;\nSELECT * FROM cust┃";
    let l = big(move || {
        let (mut db, at) = db_with(Some(SEED), ResolveMode::Script, text);
        let clean = text.replacen('┃', "", 1);
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            pg(),
            ClientFlavor::Psql,
            &FileConfig {
                connection: Some(ConnId(0)),
                mode: ResolveMode::Script,
                reduced_tier: true,
                ..FileConfig::default()
            },
        );
        assert!(db.analysis().is_large(FileId(0)).unwrap());
        completions(
            &db.analysis(),
            FileId(0),
            at,
            Trigger::Invoked,
            &CompletionConfig::default(),
        )
        .unwrap()
    });
    assert_eq!(labels(&l), vec!["customers"]);
    assert!(l.is_incomplete);
    let item = &l.items[0];
    assert_eq!(
        item.detail.as_ref().map(|m| &*m.code),
        Some("compl.detail.relation-unverified")
    );
    assert_eq!(&*item.insert.text, "public.customers c");
    // The first statement of the same file sees the start context: certain, unqualified.
    let l = big(|| {
        let text = "SELECT * FROM cust┃;\nSELECT 1";
        let (mut db, at) = db_with(Some(SEED), ResolveMode::Script, text);
        let clean = text.replacen('┃', "", 1);
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            pg(),
            ClientFlavor::Psql,
            &FileConfig {
                connection: Some(ConnId(0)),
                mode: ResolveMode::Script,
                reduced_tier: true,
                ..FileConfig::default()
            },
        );
        completions(
            &db.analysis(),
            FileId(0),
            at,
            Trigger::Invoked,
            &CompletionConfig::default(),
        )
        .unwrap()
    });
    assert_eq!(&*l.items[0].insert.text, "customers c");
    assert_eq!(
        l.items[0].detail.as_ref().map(|m| &*m.code),
        Some("compl.detail.relation")
    );
}

/// A newer keystroke cancels the request's snapshot (the host cancels it, or its write does):
/// the request answers `Cancelled`, never a list computed from a stale text.
#[test]
fn a_cancelled_request_answers_cancelled() {
    let r = big(|| {
        let (db, at) = db_with(Some(SEED), ResolveMode::Playground, "SELECT * FROM ┃");
        let a = db.analysis();
        a.cancel_handle().cancel();
        completions(
            &a,
            FileId(0),
            at,
            Trigger::Typing,
            &CompletionConfig::default(),
        )
    });
    assert_eq!(r, Err(sql_sema::Cancelled::Local));
}
