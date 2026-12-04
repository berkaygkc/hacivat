//! M5 Task 33b: qualification and verified insertion (alg/12 SQL-COMPL-04), through completion
//! over Task 25's analysis (`SqlDb`) with inline catalogs and the seed fixture. Every request
//! runs on a big-stack thread, as the parse pool runs it (R-M5-25).

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::completion::insert::{
    AliasMode, InsertConfig, KeywordCase, QualifyPolicy, SuggestScope,
};
use sql_ide::{CompletionConfig, CompletionItem, CompletionList, Trigger, completions};
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::TextSize;

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");

/// `public.users`, `audit.users`, `public.posts`; the search path is `public` only.
const TWO_USERS: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [
    { "name": "public", "relations": [
      { "name": "users", "columns": [
        { "name": "id", "type": "bigint", "pk": true }, { "name": "name", "type": "text" } ] },
      { "name": "posts", "columns": [
        { "name": "id", "type": "bigint", "pk": true }, { "name": "user_id", "type": "bigint" },
        { "name": "title", "type": "text" } ] } ] },
    { "name": "audit", "relations": [
      { "name": "users", "columns": [
        { "name": "id", "type": "bigint" }, { "name": "at", "type": "text" } ] } ] } ] }"#;

/// Turkish names on a UTF-8 server: `şehir(ad, ıd)` and `"İşlem"(ıd, tutar)`.
const TURKISH: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "şehir", "columns": [
      { "name": "ad", "type": "text" }, { "name": "ıd", "type": "int" } ] },
    { "name": "İşlem", "columns": [
      { "name": "ıd", "type": "int" }, { "name": "tutar", "type": "numeric" } ] } ] } ] }"#;

/// The same `şehir` with no server encoding known (R-M5-52: non-ASCII names are quoted).
const TURKISH_NO_ENCODING: &str = r#"{
  "dialect": "postgres", "databases": ["postgres"], "search_path": ["public"],
  "schemas": [ { "name": "public", "relations": [
    { "name": "şehir", "columns": [ { "name": "ad", "type": "text" } ] } ] } ] }"#;

/// Routines of every kind in `public` (the search path) and a table `t(a)`.
const FUNCS: &str = r#"{
  "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
  "search_path": ["public"],
  "schemas": [ { "name": "public",
    "relations": [ { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ],
    "functions": [
      { "name": "row_number", "kind": "window", "args": [], "returns": "bigint" },
      { "name": "lag", "kind": "window", "args": [ { "name": "x", "type": "anyelement" } ],
        "returns": "anyelement" },
      { "name": "now", "kind": "function", "args": [], "returns": "timestamptz" },
      { "name": "count", "kind": "aggregate", "args": [ { "name": "x", "type": "any" } ],
        "returns": "bigint" } ] } ] }"#;

/// MySQL with `lower_case_table_names = 1`: `hv.İşlem` (whose key is server-dependent) and
/// `hv.orders`.
const MYSQL_LCTN1: &str = r#"{
  "dialect": "mysql", "lower_case_table_names": 1, "databases": ["hv"],
  "search_path": ["hv"],
  "schemas": [ { "name": "hv", "relations": [
    { "name": "İşlem", "columns": [ { "name": "id", "type": "int" } ] },
    { "name": "orders", "columns": [ { "name": "id", "type": "int" } ] } ] } ] }"#;

/// SQLite: `main.t(a, "my col")`, and an attached `aux` whose relations are not loaded.
const SQLITE: &str = r#"{
  "dialect": "sqlite", "databases": ["main"], "search_path": ["main"],
  "schemas": [
    { "name": "main", "relations": [ { "name": "t", "columns": [
      { "name": "a", "type": "int" }, { "name": "my col", "type": "text" } ] } ] },
    { "name": "aux", "loaded": false, "relations": [] } ] }"#;

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)))
}

fn complete_in(
    d: DialectCtx,
    catalog: &'static str,
    cfg: CompletionConfig,
    text: &str,
) -> (CompletionList, String) {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("insert-test".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(catalog).unwrap()));
        let config = FileConfig {
            connection: Some(ConnId(0)),
            mode: ResolveMode::Playground,
            ..FileConfig::default()
        };
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            d,
            ClientFlavor::None,
            &config,
        );
        let l = completions(
            &db.analysis(),
            FileId(0),
            TextSize::from(at as u32),
            Trigger::Invoked,
            &cfg,
        )
        .expect("not cancelled");
        (l, clean)
    })
    .expect("a thread")
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn complete(catalog: &'static str, cfg: CompletionConfig, text: &str) -> CompletionList {
    complete_in(pg(), catalog, cfg, text).0
}

fn cfg(f: impl FnOnce(&mut InsertConfig)) -> CompletionConfig {
    let mut c = CompletionConfig::default();
    f(&mut c.insertion);
    c
}

/// The inserted texts of the items labelled `label`.
fn inserts<'l>(l: &'l CompletionList, label: &str) -> Vec<&'l str> {
    l.items
        .iter()
        .filter(|i| &*i.label == label)
        .map(|i| &*i.insert.text)
        .collect()
}

fn sorted(mut v: Vec<&str>) -> Vec<&str> {
    v.sort_unstable();
    v
}

fn first(l: &CompletionList) -> &CompletionItem {
    l.items.first().expect("an item")
}

/// SQL-COMPL-04 step 4: the inserted text re-resolves to the item picked, else it escalates.
#[test]
fn insertion_reresolves_to_the_target() {
    let all = |p: QualifyPolicy| {
        cfg(move |c| {
            c.suggest_scope = SuggestScope::AllSchemas;
            c.qualify.schema = p;
        })
    };
    // Never: the bare `users` resolves to public.users through the search path, so the audit
    // one escalates to its schema.
    let l = complete(TWO_USERS, all(QualifyPolicy::Never), "SELECT * FROM users┃");
    assert_eq!(
        sorted(inserts(&l, "users")),
        vec!["audit.users u", "users u"]
    );
    // OnCollisions (default): the name is in two schemas of the suggestion scope, so both are
    // qualified (QUAL-01).
    let l = complete(
        TWO_USERS,
        all(QualifyPolicy::OnCollisions),
        "SELECT * FROM users┃",
    );
    assert_eq!(
        sorted(inserts(&l, "users")),
        vec!["audit.users u", "public.users u"]
    );
    // Always.
    let l = complete(
        TWO_USERS,
        all(QualifyPolicy::Always),
        "SELECT * FROM posts┃",
    );
    assert_eq!(inserts(&l, "posts"), vec!["public.posts p"]);
    // The search path only: one users, bare.
    let l = complete(
        TWO_USERS,
        CompletionConfig::default(),
        "SELECT * FROM users┃",
    );
    assert_eq!(inserts(&l, "users"), vec!["users u"]);

    // A CTE named `users` shadows the catalog relation: the bare name would resolve to the
    // CTE, so the catalog one is qualified, under Never too.
    let text = "WITH users AS (SELECT 1 AS x) SELECT * FROM users┃";
    for p in [QualifyPolicy::Never, QualifyPolicy::OnCollisions] {
        let l = complete(TWO_USERS, cfg(|c| c.qualify.schema = p), text);
        assert_eq!(
            sorted(inserts(&l, "users")),
            vec!["public.users u", "users u"],
            "{p:?}"
        );
    }

    // Columns, table policy Never: a bare `id` would be ambiguous between `u` and `p`, so each
    // `id` escalates to its alias; unique names stay bare.
    let text = "SELECT ┃ FROM users u JOIN posts p ON true";
    let l = complete(
        TWO_USERS,
        cfg(|c| c.qualify.table = QualifyPolicy::Never),
        text,
    );
    assert_eq!(sorted(inserts(&l, "id")), vec!["p.id", "u.id"]);
    assert_eq!(inserts(&l, "title"), vec!["title"]);
    // Always: every column carries its alias.
    let l = complete(
        TWO_USERS,
        cfg(|c| c.qualify.table = QualifyPolicy::Always),
        text,
    );
    assert_eq!(inserts(&l, "title"), vec!["p.title"]);
    assert_eq!(inserts(&l, "name"), vec!["u.name"]);
}

/// Inserted names are the catalog's bytes: never re-cased, `ıd` never becomes `id`; quoted
/// only where the server would fold them otherwise (and, on PostgreSQL, where the server
/// encoding is not known to be multibyte, R-M5-52, wired from the catalog's encoding).
#[test]
fn turkish_identifiers_insert_byte_exact() {
    let d = CompletionConfig::default;
    let l = complete(TURKISH, d(), "SELECT * FROM şeh┃");
    assert_eq!(inserts(&l, "şehir"), vec!["şehir ş"]);
    let l = complete(TURKISH, d(), "SELECT * FROM İş┃");
    assert_eq!(inserts(&l, "İşlem"), vec!["\"İşlem\" i"]);
    let l = complete(TURKISH, d(), "SELECT ı┃ FROM şehir");
    assert_eq!(inserts(&l, "ıd"), vec!["ıd"]);
    assert!(inserts(&l, "id").is_empty());
    let l = complete(
        TURKISH,
        d(),
        "SELECT ┃ FROM şehir s JOIN \"İşlem\" i ON true",
    );
    assert_eq!(sorted(inserts(&l, "ıd")), vec!["i.ıd", "s.ıd"]);
    // No encoding known: quoted, and the alias falls back to `t`.
    let l = complete(TURKISH_NO_ENCODING, d(), "SELECT * FROM şeh┃");
    assert_eq!(inserts(&l, "şehir"), vec!["\"şehir\" t"]);
}

/// SQL-COMPL-04 step 6 (COMPL-27): a window-only function takes `OVER ()` with the caret
/// inside its parentheses; a call taking arguments puts the caret in the call; a zero-argument
/// call puts it after.
#[test]
fn row_number_gets_over() {
    let d = CompletionConfig::default;
    let l = complete(FUNCS, d(), "SELECT row_num┃");
    let i = first(&l);
    assert_eq!(&*i.label, "row_number");
    assert_eq!(&*i.insert.text, "row_number() OVER ()");
    assert_eq!(i.insert.caret, Some(TextSize::from(19)));
    let l = complete(FUNCS, d(), "SELECT la┃ FROM t");
    let i = first(&l);
    assert_eq!(&*i.insert.text, "lag() OVER ()");
    assert_eq!(i.insert.caret, Some(TextSize::from(4)));
    let l = complete(FUNCS, d(), "SELECT no┃");
    let i = first(&l);
    assert_eq!(&*i.insert.text, "now()");
    assert_eq!(i.insert.caret, None);
    let l = complete(FUNCS, d(), "SELECT cou┃ FROM t");
    let i = first(&l);
    assert_eq!(&*i.insert.text, "count()");
    assert_eq!(i.insert.caret, Some(TextSize::from(6)));
    // Keyword case: `over` follows the setting.
    let l = complete(
        FUNCS,
        cfg(|c| c.keyword_case = KeywordCase::Lower),
        "SELECT row_num┃",
    );
    assert_eq!(&*first(&l).insert.text, "row_number() over ()");
    // As typed (default): the case of the keywords the statement writes, not the name's prefix.
    let l = complete(FUNCS, d(), "select row_num┃");
    assert_eq!(&*first(&l).insert.text, "row_number() over ()");
    let with_as = || cfg(|c| c.aliases = AliasMode::WithAs);
    let l = complete(TWO_USERS, with_as(), "select * from users┃");
    assert_eq!(inserts(&l, "users"), vec!["users as u"]);
    let l = complete(TWO_USERS, with_as(), "SELECT * FROM users┃");
    assert_eq!(inserts(&l, "users"), vec!["users AS u"]);
}

/// COMPL-25: `"MixedCase"` is quoted (bare it would fold to `mixedcase`), alias `mc`.
#[test]
fn mixed_case_table_is_quoted() {
    let l = complete(SEED, CompletionConfig::default(), "SELECT * FROM mixed┃");
    let i = first(&l);
    assert_eq!(&*i.label, "MixedCase");
    assert_eq!(&*i.insert.text, "\"MixedCase\" mc");
}

/// A MySQL name whose key is `ServerDependent` (a non-ASCII capital under
/// `lower_case_table_names = 1`) is inserted fully qualified and quoted exactly as the catalog
/// spells it; an ASCII name stays bare.
#[test]
fn server_dependent_mysql_name_is_inserted_qualified_and_exact() {
    let my = DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)));
    let (l, _) = complete_in(
        my,
        MYSQL_LCTN1,
        CompletionConfig::default(),
        "SELECT * FROM İş┃",
    );
    assert_eq!(inserts(&l, "İşlem"), vec!["hv.`İşlem` i"]);
    let (l, _) = complete_in(
        my,
        MYSQL_LCTN1,
        CompletionConfig::default(),
        "SELECT * FROM ord┃",
    );
    assert_eq!(inserts(&l, "orders"), vec!["orders o"]);
}

/// MySQL takes an alias after `DELETE FROM t` from 8.0.16 on (ADR 0010 `## m5-t33a-fr1`); an
/// older server none. The alias follows the same rules as in FROM.
#[test]
fn mysql_delete_target_alias_follows_the_version() {
    let at = |v: ServerVersion| {
        let my = DialectCtx::new(DialectId::MySql, Some(v));
        let (l, _) = complete_in(
            my,
            MYSQL_LCTN1,
            CompletionConfig::default(),
            "DELETE FROM ord┃",
        );
        inserts(&l, "orders").first().map(|s| (*s).to_owned())
    };
    assert_eq!(at(ServerVersion::new(8, 4, 0)).as_deref(), Some("orders o"));
    assert_eq!(at(ServerVersion::new(8, 0, 15)).as_deref(), Some("orders"));
}

/// SQLite reads an unresolvable `"x"` in an expression as a string (DQS), so a quoted column is
/// offered only where its re-resolution proves it names the column (R-M5-86's rule).
#[test]
fn sqlite_quoted_column_needs_a_proven_resolution() {
    let lite = DialectCtx::new(DialectId::Sqlite, None);
    let (l, _) = complete_in(lite, SQLITE, CompletionConfig::default(), "SELECT ┃ FROM t");
    assert_eq!(inserts(&l, "my col"), vec!["\"my col\""]);
    assert_eq!(inserts(&l, "a"), vec!["a"]);
    // Beside an item nobody can read, a bare name is not proven (`x` may hold it too), so the
    // insertion escalates to the item's qualifier, which is.
    let (l, _) = complete_in(
        lite,
        SQLITE,
        CompletionConfig::default(),
        "SELECT ┃ FROM t, aux.x",
    );
    assert_eq!(inserts(&l, "my col"), vec!["t.\"my col\""]);
    assert_eq!(inserts(&l, "a"), vec!["t.a"]);
    // When the qualifier itself names an unreadable item too, nothing proves the column: the
    // quoted one is not offered, the plain one is (marked unverified; it cannot turn into a
    // string).
    let (l, _) = complete_in(
        lite,
        SQLITE,
        CompletionConfig::default(),
        "SELECT ┃ FROM t, aux.t",
    );
    assert!(inserts(&l, "my col").is_empty(), "{:?}", l.items);
    assert_eq!(inserts(&l, "a"), vec!["a"]);
    let a = l.items.iter().find(|i| &*i.label == "a").expect("a");
    assert_eq!(
        a.detail.as_ref().map(|m| &*m.code),
        Some("compl.detail.column-unverified")
    );
    assert!(l.is_incomplete);
}

/// A kept column is re-resolved at the caret (each resolution reads every column the position
/// sees), so only the items the ranking keeps are: two joined tables of 2,000 columns each,
/// every name in both, the default 200 items (release; `HACIVAT_PERF=1`).
/// `HV-FACT T33b completion_4k_verified_columns_ms` (all 4,000 rendered: about 80 ms).
#[test]
#[ignore = "perf"]
fn four_thousand_visible_columns_complete_under_twenty_ms() {
    let cols: Vec<String> = (0..2000)
        .map(|i| format!(r#"{{ "name": "c{i}", "type": "int" }}"#))
        .collect();
    let cols = cols.join(",");
    let json = format!(
        r#"{{ "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
            "search_path": ["public"], "schemas": [ {{ "name": "public", "relations": [
            {{ "name": "a", "columns": [{cols}] }}, {{ "name": "b", "columns": [{cols}] }} ] }} ] }}"#
    );
    let cfg = CompletionConfig::default();
    let (l, ms) = sql_text::stack::spawn_big_stack("insert-perf".into(), move || {
        let text = "SELECT  FROM a JOIN b ON true";
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(&json).unwrap()));
        let config = FileConfig {
            connection: Some(ConnId(0)),
            mode: ResolveMode::Playground,
            ..FileConfig::default()
        };
        db.open(
            FileId(0),
            Arc::from(text),
            pg(),
            ClientFlavor::None,
            &config,
        );
        let run = || {
            completions(
                &db.analysis(),
                FileId(0),
                TextSize::from(7),
                Trigger::Invoked,
                &cfg,
            )
            .expect("not cancelled")
        };
        // Warm once (the statement's parse and scopes), then time the request.
        let _ = run();
        let t = std::time::Instant::now();
        let l = run();
        (l, t.elapsed().as_secs_f64() * 1000.0)
    })
    .expect("a thread")
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p));
    println!("HV-FACT T33b completion_4k_verified_columns_ms={ms:.2}");
    assert_eq!(l.items.len(), 200);
    assert_eq!(sorted(inserts(&l, "c1")), vec!["a.c1", "b.c1"]);
    if std::env::var_os("HACIVAT_PERF").is_some() {
        assert!(ms < 20.0, "{ms} ms");
    }
}

/// SQL-COMPL-04 step 5: keywords in the configured case (ASCII only), or as typed.
#[test]
fn keywords_follow_the_keyword_case_setting() {
    let kw = |case: KeywordCase, text: &str| {
        let l = complete(TWO_USERS, cfg(|c| c.keyword_case = case), text);
        inserts(&l, "SELECT").first().map(|s| (*s).to_owned())
    };
    assert_eq!(kw(KeywordCase::AsTyped, "sel┃").as_deref(), Some("select"));
    assert_eq!(kw(KeywordCase::AsTyped, "Sel┃").as_deref(), Some("SELECT"));
    assert_eq!(kw(KeywordCase::Upper, "sel┃").as_deref(), Some("SELECT"));
    assert_eq!(kw(KeywordCase::Lower, "SEL┃").as_deref(), Some("select"));
}

// ## m5-t33b-fr1 ------------------------------------------------------------------------------

/// I1: a column text must bind to *this* item's column at its own level. The outer `x` (a CTE)
/// is hidden by the inner `x` (users): `x.id` and `id` bind the inner one, so the outer CTE's
/// `id` has no text here and is not offered; the inner one is.
#[test]
fn a_column_hidden_by_an_inner_item_of_the_same_name_is_not_offered() {
    let text = "WITH c AS (SELECT 1 AS id) \
                SELECT * FROM c x WHERE EXISTS (SELECT 1 FROM users x WHERE ┃)";
    let l = complete(TWO_USERS, CompletionConfig::default(), text);
    assert_eq!(inserts(&l, "id"), vec!["x.id"]);
    let id = l.items.iter().find(|i| &*i.label == "id").expect("id");
    assert_eq!(
        id.detail.as_ref().map(|m| &*m.code),
        Some("compl.detail.column")
    );
    // The same relation at both levels: the target alone (`users.id`) cannot tell the items
    // apart, the level does. The outer `x`'s columns have no text here.
    let text = "SELECT * FROM users x WHERE EXISTS (SELECT 1 FROM users x WHERE ┃)";
    let l = complete(TWO_USERS, CompletionConfig::default(), text);
    assert_eq!(inserts(&l, "id"), vec!["x.id"]);
    assert_eq!(inserts(&l, "name"), vec!["x.name"]);
    // A table function's columns (MySQL's JSON_TABLE names them): the resolver cannot tie a
    // binding to the item, so the column is offered unverified.
    let my = DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)));
    let (l, _) = complete_in(
        my,
        MYSQL_LCTN1,
        CompletionConfig::default(),
        "SELECT ┃ FROM JSON_TABLE('[1]', '$[*]' COLUMNS (n INT PATH '$')) AS j",
    );
    let n = l.items.iter().find(|i| &*i.label == "n").expect("n");
    assert_eq!(&*n.insert.text, "n");
    assert_eq!(
        n.detail.as_ref().map(|m| &*m.code),
        Some("compl.detail.column-unverified")
    );
    // A pseudo row (`excluded`): its columns bind as the target relation's, which does not
    // tell the row apart from the target item, so they are unverified too.
    let l = complete(
        TWO_USERS,
        CompletionConfig::default(),
        "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET name = excluded.na┃",
    );
    let name = l.items.iter().find(|i| &*i.label == "name").expect("name");
    assert_eq!(&*name.insert.text, "name");
    assert_eq!(
        name.detail.as_ref().map(|m| &*m.code),
        Some("compl.detail.column-unverified")
    );
}

/// I2: a text that certainly binds elsewhere is refused, never offered as unverified. The outer
/// `users x`'s `id` is reachable by no text (`x.id` and `id` both bind `posts x`); its `name`
/// is, bare (posts has none), although `x.name` would miss.
#[test]
fn a_column_that_binds_elsewhere_is_refused() {
    let text = "SELECT * FROM users x WHERE EXISTS (SELECT 1 FROM posts x WHERE ┃)";
    let l = complete(TWO_USERS, CompletionConfig::default(), text);
    assert_eq!(inserts(&l, "id"), vec!["x.id"]);
    assert_eq!(inserts(&l, "name"), vec!["name"]);
    let always = cfg(|c| c.qualify.table = QualifyPolicy::Always);
    let l = complete(TWO_USERS, always, text);
    assert_eq!(inserts(&l, "name"), vec!["name"]);
    assert!(
        l.items.iter().all(|i| i
            .detail
            .as_ref()
            .is_none_or(|m| !m.code.ends_with("-unverified"))),
        "{:?}",
        l.items
    );
    // An unaliased derived table's `id` is captured by the inner `users`.
    let text = "SELECT * FROM (SELECT 1 AS id) WHERE EXISTS (SELECT 1 FROM users WHERE ┃)";
    let l = complete(TWO_USERS, CompletionConfig::default(), text);
    assert_eq!(inserts(&l, "id"), vec!["users.id"]);
}

/// A dropped item's slot is refilled from the items after it.
#[test]
fn a_dropped_item_is_replaced_by_the_next() {
    let text = "SELECT * FROM users x WHERE EXISTS (SELECT 1 FROM posts x WHERE ┃)";
    let four = CompletionConfig {
        max_items: 4,
        ..CompletionConfig::default()
    };
    let l = complete(TWO_USERS, four, text);
    let labels: Vec<&str> = l.items.iter().map(|i| &*i.label).collect();
    assert_eq!(labels, vec!["id", "title", "user_id", "name"]);
    assert!(l.is_incomplete);
}

/// An unverified insertion is never preselected.
#[test]
fn an_unverified_item_is_not_preselected() {
    let lite = DialectCtx::new(DialectId::Sqlite, None);
    let (l, _) = complete_in(
        lite,
        SQLITE,
        CompletionConfig::default(),
        "SELECT a┃ FROM t",
    );
    assert_eq!(&*first(&l).label, "a");
    assert!(first(&l).preselect);
    let (l, _) = complete_in(
        lite,
        SQLITE,
        CompletionConfig::default(),
        "SELECT a┃ FROM t, aux.t",
    );
    let a = first(&l);
    assert_eq!(&*a.label, "a");
    assert_eq!(
        a.detail.as_ref().map(|m| &*m.code),
        Some("compl.detail.column-unverified")
    );
    assert!(!a.preselect);
}

/// I3: an inserted alias never rebinds a name already written. The block that owns the new
/// item writes `customers.` as a qualifier, so the relation keeps its name; a self-join needs
/// an alias only against an item of the same FROM level (with aliases off too).
/// ## m5-t38 (named exception, carry C-M5-11): except where an outer item answers that
/// qualifier today: a bare inner `customers` would take `customers.city` over, so it gets an
/// alias (`sql-ide/tests/outer_qualifier.rs`).
#[test]
fn an_alias_never_rebinds_written_names() {
    let d = CompletionConfig::default;
    let text = "SELECT * FROM customers WHERE EXISTS \
                (SELECT 1 FROM custom┃ WHERE customers.city = 'x')";
    let l = complete(SEED, d(), text);
    assert_eq!(inserts(&l, "customers"), vec!["customers c"]);
    let l = complete(SEED, d(), "SELECT customers.city FROM custom┃");
    assert_eq!(inserts(&l, "customers"), vec!["customers"]);
    let l = complete(SEED, d(), "SELECT c.city FROM custom┃");
    assert_eq!(inserts(&l, "customers"), vec!["customers c"]);
    // Aliases off: an item of an outer level is no self-join; one of the same level is.
    let off = || cfg(|c| c.aliases = AliasMode::Off);
    let l = complete(
        SEED,
        off(),
        "SELECT * FROM customers WHERE EXISTS (SELECT 1 FROM custom┃)",
    );
    assert_eq!(inserts(&l, "customers"), vec!["customers"]);
    let l = complete(SEED, off(), "SELECT * FROM customers JOIN custom┃");
    assert_eq!(inserts(&l, "customers"), vec!["customers c"]);
    // A table whose initials are its name gets `t2` in a self-join, and nothing alone.
    let l = complete(FUNCS, d(), "SELECT * FROM t JOIN t┃");
    assert_eq!(inserts(&l, "t"), vec!["t t2"]);
    let l = complete(FUNCS, d(), "SELECT * FROM t┃");
    assert_eq!(inserts(&l, "t"), vec!["t"]);
}

/// I4: a FROM item that already has an alias takes no other.
#[test]
fn an_aliased_from_item_takes_no_new_alias() {
    let d = CompletionConfig::default;
    let l = complete(SEED, d(), "SELECT * FROM custom┃ x");
    assert_eq!(inserts(&l, "customers"), vec!["customers"]);
    let l = complete(SEED, d(), "SELECT * FROM orders o JOIN custom┃ c ON true");
    assert_eq!(inserts(&l, "customers"), vec!["customers"]);
}
