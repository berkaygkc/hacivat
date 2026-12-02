//! M5 Task 34: the curated function core (`sql-catalog/data/functions/*.toml`, alg/12
//! SQL-COMPL-06 data, R-07) merged with the introspected signatures, and what completion makes
//! of it.

use std::sync::Arc;

use sql_catalog::builtin::{Parens, curated};
use sql_catalog::{CatalogView, FnKind, Lookup, MemCatalog, OverlayView};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::{CompletionConfig, CompletionList, ItemKind, Trigger, completions};
use sql_ident::Ident;
use sql_ident::key::{FoldRule, IdentCtx, NameClass};
use sql_resolve::{CatalogLookup, RelationLookup, StmtContext};
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::TextSize;

const FILES: [(&str, &str); 4] = [
    (
        "pg",
        include_str!("../../sql-catalog/data/functions/pg.toml"),
    ),
    (
        "mysql",
        include_str!("../../sql-catalog/data/functions/mysql.toml"),
    ),
    (
        "mariadb",
        include_str!("../../sql-catalog/data/functions/mariadb.toml"),
    ),
    (
        "sqlite",
        include_str!("../../sql-catalog/data/functions/sqlite.toml"),
    ),
];

/// A MySQL 8.4 snapshot as M4 reads it: built-in names without arguments (R-M4-33), one
/// stored function with its arguments, and a stored `DATE_FORMAT` whose signature is known.
fn mysql_catalog(with_known_date_format: bool) -> String {
    let date_format = if with_known_date_format {
        r#"{ "name": "DATE_FORMAT", "kind": "function",
             "args": [ { "name": "x", "type": "int" } ], "returns": "int" }"#
    } else {
        r#"{ "name": "DATE_FORMAT", "kind": "function" }"#
    };
    format!(
        r#"{{ "dialect": "mysql", "lower_case_table_names": 0, "databases": ["hv"],
          "search_path": ["hv"],
          "schemas": [ {{ "name": "hv",
            "relations": [ {{ "name": "t", "columns": [ {{ "name": "d", "type": "datetime" }} ] }} ],
            "functions": [ {{ "name": "NOW", "kind": "function" }}, {date_format},
                           {{ "name": "GROUP_CONCAT", "kind": "aggregate" }},
                           {{ "name": "my_tax", "kind": "function",
                              "args": [ {{ "name": "amount", "type": "decimal(12,2)" }} ],
                              "returns": "decimal(12,2)" }} ] }} ] }}"#
    )
}

fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))
}

fn functions_of(json: &str, name: &str) -> Lookup<Arc<[sql_catalog::FnSig]>> {
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(json).expect("catalog"));
    let view = OverlayView::new(base, Vec::new());
    let ctx = IdentCtx::new(DialectId::MySql);
    let rule = FoldRule::for_names(DialectId::MySql, &ctx, NameClass::Routine).unwrap();
    let schema = FoldRule::for_names(DialectId::MySql, &ctx, NameClass::Schema).unwrap();
    view.functions(&schema.key(&Arc::from("hv")), &rule.key(&Arc::from(name)))
}

fn arg_names(sig: &sql_catalog::FnSig) -> Vec<&str> {
    sig.args
        .as_ref()
        .expect("a known signature")
        .iter()
        .map(|a| a.name.as_deref().unwrap_or("?"))
        .collect()
}

#[test]
fn function_data_has_no_datagrip_source() {
    // Our own data, written from vendor documentation (R-07): every row cites a vendor page.
    for (file, text) in FILES {
        let lower = text.to_ascii_lowercase();
        assert!(
            !lower.contains("datagrip") && !lower.contains("jetbrains"),
            "{file}.toml names a forbidden source"
        );
    }
    let hosts: [(DialectId, &[&str]); 4] = [
        (DialectId::Postgres, &["https://www.postgresql.org/docs/"]),
        (
            DialectId::MySql,
            &["https://dev.mysql.com/doc/refman/8.4/en/"],
        ),
        (DialectId::MariaDb, &["https://mariadb.com/kb/en/"]),
        (
            DialectId::Sqlite,
            &["https://www.sqlite.org/", "https://sqlite.org/"],
        ),
    ];
    for (d, prefixes) in hosts {
        let rows = curated(d);
        assert!(rows.len() >= 30, "{d:?}: a core of {} rows", rows.len());
        for r in rows {
            assert!(
                prefixes.iter().any(|p| r.doc.starts_with(p)),
                "{d:?} {}: {}",
                r.name,
                r.doc
            );
        }
        // Names are unique per dialect (aliases included).
        let mut names: Vec<String> = rows
            .iter()
            .flat_map(|r| std::iter::once(&r.name).chain(r.aliases.iter()))
            .map(|n| n.to_ascii_lowercase())
            .collect();
        let n = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), n, "{d:?}: a name twice");
    }
    // The MySQL family and SQLite rows carry arguments and returns (R-M4-33); PostgreSQL's
    // come from `pg_proc` (name, kind, `parens` and the window-only flag only).
    for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite] {
        for r in curated(d) {
            assert!(!r.sigs.is_empty(), "{d:?} {}", r.name);
            for s in r.sigs.iter() {
                assert!(s.args.is_some(), "{d:?} {}", r.name);
                if s.kind != FnKind::Procedure {
                    assert!(s.returns.is_some(), "{d:?} {}", r.name);
                }
            }
        }
    }
    let rn = curated(DialectId::Postgres)
        .iter()
        .find(|r| &*r.name == "row_number")
        .expect("row_number");
    assert!(rn.window_only);
    let cd = curated(DialectId::Postgres)
        .iter()
        .find(|r| &*r.name == "current_date")
        .expect("current_date");
    assert_eq!(cd.parens, Parens::Prohibited);
}

#[test]
fn mysql_builtin_signature_fills_a_name_only_fnsig() {
    let json = mysql_catalog(false);
    let df = functions_of(&json, "date_format")
        .found()
        .expect("DATE_FORMAT");
    assert_eq!(df.len(), 1);
    assert_eq!(arg_names(&df[0]), vec!["date", "format"]);
    assert!(df[0].returns.is_some());
    assert_eq!(&*df[0].schema, "hv", "filled in the snapshot's schema");
    let now = functions_of(&json, "NOW").found().expect("NOW");
    // `NOW([fsp])`: one optional argument.
    let args = now[0].args.as_ref().expect("filled");
    assert_eq!(args.len(), 1);
    assert!(args[0].has_default);
    let gc = functions_of(&json, "group_concat")
        .found()
        .expect("GROUP_CONCAT");
    assert_eq!(gc[0].kind, FnKind::Aggregate);
    assert!(gc[0].args.is_some());
    // An unqualified call resolves to the built-in (it wins over a stored function).
    let base: Arc<dyn CatalogView> = Arc::new(MemCatalog::from_json(&json).unwrap());
    let view = OverlayView::new(base, Vec::new());
    let ctx = StmtContext::unknown();
    let l = CatalogLookup::overlay(&view, &ctx);
    let call = |n: &str| {
        l.functions(&[Ident {
            text: Arc::from(n),
            quoted: false,
        }])
    };
    match call("date_format") {
        Lookup::Found(hit) => assert_eq!(arg_names(&hit.overloads[0]), vec!["date", "format"]),
        other => panic!("DATE_FORMAT: {other:?}"),
    }
    // A name neither built in nor stored may be a loadable function (`CREATE FUNCTION …
    // SONAME`), which the catalog does not list: never `Missing` (ADR 0010 `## m5-t21` carry).
    assert!(
        matches!(call("no_such_udf"), Lookup::Unknown(_)),
        "{:?}",
        call("no_such_udf")
    );
}

#[test]
fn introspected_signature_wins_over_curated() {
    let json = mysql_catalog(true);
    let df = functions_of(&json, "DATE_FORMAT")
        .found()
        .expect("DATE_FORMAT");
    assert_eq!(df.len(), 1);
    assert_eq!(arg_names(&df[0]), vec!["x"]);
    let tax = functions_of(&json, "my_tax").found().expect("my_tax");
    assert_eq!(arg_names(&tax[0]), vec!["amount"]);
}

fn complete(json: String, d: DialectCtx, text: &str) -> CompletionList {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("t34-fns".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(&json).unwrap()));
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            d,
            ClientFlavor::None,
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
        .expect("not cancelled")
    })
    .unwrap()
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn item<'a>(l: &'a CompletionList, label: &str) -> &'a sql_ide::CompletionItem {
    l.items
        .iter()
        .find(|i| &*i.label == label)
        .unwrap_or_else(|| {
            panic!(
                "{label} among {:?}",
                l.items.iter().map(|i| &*i.label).collect::<Vec<_>>()
            )
        })
}

#[test]
fn mysql_seed_offers_each_builtin_once() {
    // `seed-mysql.json` lists built-in names in `hv` as M4's snapshots do: the unqualified item
    // is the built-in's, offered once; the stored function keeps its own signature.
    let seed = include_str!("../../sql-testkit/corpus/catalog/seed-mysql.json").to_owned();
    let l = complete(seed.clone(), mysql(), "SELECT ┃ FROM orders");
    let named = |n: &str| l.items.iter().filter(|i| &*i.label == n).count();
    assert_eq!(named("DATE_FORMAT"), 1);
    assert_eq!(named("ROW_NUMBER"), 1);
    assert_eq!(&*item(&l, "order_total").insert.text, "order_total()");
    // `hv.` lists the schema's own routines (a stored-function lookup, never a built-in).
    let l = complete(seed, mysql(), "SELECT hv.┃ FROM orders");
    assert!(l.items.iter().any(|i| &*i.label == "order_total"));
    // ## m5-t34-fr2: the schema-less built-ins are not offered after `hv.` (a qualified call
    // names a stored routine).
    for name in [
        "NOW",
        "DATE_FORMAT",
        "CONCAT",
        "COUNT",
        "GROUP_CONCAT",
        "ROW_NUMBER",
    ] {
        assert!(!l.items.iter().any(|i| &*i.label == name), "{name}");
    }
}

#[test]
fn builtins_complete_with_their_call_shape() {
    // MySQL: the curated built-ins are offered unqualified, with their call shape.
    let l = complete(mysql_catalog(false), mysql(), "SELECT DATE_F┃ FROM t");
    let df = item(&l, "DATE_FORMAT");
    assert_eq!(df.kind, ItemKind::Function);
    assert_eq!(&*df.insert.text, "DATE_FORMAT()");
    assert_eq!(df.insert.caret, Some(TextSize::from(12)));
    let l = complete(mysql_catalog(false), mysql(), "SELECT CURDA┃ FROM t");
    let cd = item(&l, "CURDATE");
    assert_eq!(&*cd.insert.text, "CURDATE()");
    assert_eq!(
        cd.insert.caret, None,
        "no argument: the caret after the parentheses"
    );
    // A window-only function gets `OVER ()` with the caret inside (SQL-COMPL-04 step 6).
    let l = complete(mysql_catalog(false), mysql(), "SELECT ROW_NU┃ FROM t");
    let rn = item(&l, "ROW_NUMBER");
    assert_eq!(&*rn.insert.text, "ROW_NUMBER() OVER ()");
    assert_eq!(rn.insert.caret, Some(TextSize::from(19)));
    // PostgreSQL: built-ins come from `pg_catalog`; the curated flags shape their insertion.
    let pg = r#"{ "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
      "search_path": [{"schema": "pg_catalog", "must_exist": true}, "public"],
      "schemas": [ { "name": "pg_catalog", "system": true, "functions": [
          { "name": "row_number", "kind": "window", "args": [], "returns": "bigint" },
          { "name": "current_date", "kind": "function", "args": [], "returns": "date" },
          { "name": "upper", "kind": "function", "args": [ { "name": "s", "type": "text" } ], "returns": "text" } ] },
        { "name": "public", "relations": [ { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ] } ] }"#;
    let d = DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)));
    let l = complete(pg.to_owned(), d, "SELECT row_num┃ FROM t");
    assert_eq!(&*item(&l, "row_number").insert.text, "row_number() OVER ()");
    let l = complete(pg.to_owned(), d, "SELECT current_d┃ FROM t");
    let cd = item(&l, "current_date");
    assert_eq!(&*cd.insert.text, "current_date", "parens prohibited");
    let l = complete(pg.to_owned(), d, "SELECT upp┃ FROM t");
    assert_eq!(&*item(&l, "upper").insert.text, "upper()");
}

// --- ## m5-t34-fr1 ------------------------------------------------------------------------------

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");

fn pg16() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)))
}

/// I6: PostgreSQL's optional-parentheses functions insert bare while `pg_catalog` is not
/// loaded; the hypothetical-set aggregates (`dense_rank`) are not window-only.
#[test]
fn pg_curated_rows_shape_the_call_while_pg_catalog_is_unloaded() {
    for (typed, name) in [
        ("current_ti", "current_timestamp"),
        ("current_ti", "current_time"),
        ("localti", "localtime"),
        ("localti", "localtimestamp"),
    ] {
        let l = complete(SEED.to_owned(), pg16(), &format!("SELECT {typed}┃"));
        let it = item(&l, name);
        assert_eq!(&*it.insert.text, name, "{name}");
        assert!(l.is_incomplete, "pg_catalog is not loaded");
    }
    let l = complete(SEED.to_owned(), pg16(), "SELECT dense_ra┃");
    assert_eq!(&*item(&l, "dense_rank").insert.text, "dense_rank()");
    let l = complete(SEED.to_owned(), pg16(), "SELECT row_nu┃");
    assert_eq!(&*item(&l, "row_number").insert.text, "row_number() OVER ()");
}

/// The curated rows shape a built-in only: a user routine of a built-in's name is called as
/// its own signature says.
#[test]
fn curated_rows_never_shape_a_user_routine() {
    let pg = r#"{ "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
      "search_path": [{"schema": "pg_catalog", "must_exist": true}, "public"],
      "schemas": [ { "name": "pg_catalog", "system": true, "functions": [] },
        { "name": "public", "relations": [ { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ],
          "functions": [ { "name": "row_number", "kind": "function", "args": [], "returns": "int" },
                         { "name": "localtime", "kind": "function", "args": [], "returns": "int" } ] } ] }"#;
    let l = complete(pg.to_owned(), pg16(), "SELECT row_nu┃ FROM t");
    assert_eq!(&*item(&l, "row_number").insert.text, "row_number()");
    let l = complete(pg.to_owned(), pg16(), "SELECT localti┃ FROM t");
    // A user routine named like the keyword is quoted (a bare `localtime` is the built-in).
    assert_eq!(&*item(&l, "localtime").insert.text, "\"localtime\"()");
}

/// A MySQL view whose `hv` routines also hold built-ins the snapshot lists without a schema
/// (as M4's `SnapshotView` does for names the curated core lacks).
struct WithSchemaLess(MemCatalog);

impl CatalogView for WithSchemaLess {
    fn generation(&self) -> u64 {
        self.0.generation()
    }
    fn ident_ctx(&self) -> &IdentCtx {
        self.0.ident_ctx()
    }
    fn schemas(&self) -> Lookup<Arc<[sql_catalog::SchemaInfo]>> {
        self.0.schemas()
    }
    fn relation(
        &self,
        s: &sql_ident::key::IdentKey,
        n: &sql_ident::key::IdentKey,
    ) -> Lookup<sql_catalog::RelInfo> {
        self.0.relation(s, n)
    }
    fn relations(&self, s: &sql_ident::key::IdentKey) -> Lookup<Arc<[sql_catalog::RelInfo]>> {
        self.0.relations(s)
    }
    fn columns(&self, r: &sql_catalog::RelRef) -> Lookup<Arc<[sql_catalog::ColumnInfo]>> {
        self.0.columns(r)
    }
    fn functions(
        &self,
        s: &sql_ident::key::IdentKey,
        n: &sql_ident::key::IdentKey,
    ) -> Lookup<Arc<[sql_catalog::FnSig]>> {
        self.0.functions(s, n)
    }
    fn functions_in(&self, s: &sql_ident::key::IdentKey) -> Lookup<Arc<[sql_catalog::FnSig]>> {
        self.0.functions_in(s).map(|list| {
            let mut v: Vec<sql_catalog::FnSig> = list.to_vec();
            for n in ["CHAR", "INSERT", "UTC_DATE", "CONVERT", "GROUPING", "NOW"] {
                v.push(sql_catalog::FnSig::name_only(
                    Arc::from(""),
                    Arc::from(n),
                    FnKind::Function,
                ));
            }
            v.into()
        })
    }
    fn types(&self, s: &sql_ident::key::IdentKey) -> Lookup<Arc<[sql_catalog::TypeInfo]>> {
        self.0.types(s)
    }
    fn foreign_keys(&self, r: &sql_catalog::RelRef) -> Lookup<Arc<[sql_catalog::FkEdge]>> {
        self.0.foreign_keys(r)
    }
    fn virtual_fks(&self, r: &sql_catalog::RelRef) -> Arc<[sql_catalog::FkEdge]> {
        self.0.virtual_fks(r)
    }
    fn databases(&self) -> Lookup<Arc<[sql_catalog::Name]>> {
        self.0.databases()
    }
    fn settings(&self) -> Lookup<Arc<[sql_catalog::SettingInfo]>> {
        self.0.settings()
    }
    fn row_estimate(&self, r: &sql_catalog::RelRef) -> Option<u64> {
        self.0.row_estimate(r)
    }
    fn search_path(&self) -> Lookup<Arc<[sql_catalog::SearchPathEntry]>> {
        self.0.search_path()
    }
}

fn complete_view(view: Arc<dyn CatalogView>, d: DialectCtx, text: &str) -> CompletionList {
    let text = text.to_owned();
    sql_text::stack::spawn_big_stack("t34-fns-view".into(), move || {
        let at = text.find('┃').expect("a caret");
        let clean = text.replacen('┃', "", 1);
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), view);
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            d,
            ClientFlavor::None,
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
        .expect("not cancelled")
    })
    .unwrap()
    .join()
    .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// I7: a MySQL/MariaDB snapshot routine without a schema is a built-in: its own spelling,
/// unquoted (`CHAR` and `INSERT` are reserved words), the built-in detail, offered once.
#[test]
fn schema_less_snapshot_rows_are_builtins() {
    let view: Arc<dyn CatalogView> = Arc::new(WithSchemaLess(
        MemCatalog::from_json(&mysql_catalog(false)).unwrap(),
    ));
    let l = complete_view(view, mysql(), "SELECT ┃ FROM t");
    for name in ["CHAR", "INSERT", "UTC_DATE", "CONVERT", "GROUPING"] {
        let it = item(&l, name);
        assert_eq!(&*it.insert.text, format!("{name}()"), "{name}");
        assert_eq!(
            it.detail.as_ref().map(|d| &*d.code),
            Some("compl.detail.builtin-function"),
            "{name}"
        );
        assert_eq!(l.items.iter().filter(|i| &*i.label == name).count(), 1);
    }
    assert_eq!(l.items.iter().filter(|i| &*i.label == "NOW").count(), 1);
}

/// SQLite functions newer than a known server are not offered; an unknown version offers
/// them. MySQL's `ADDDATE` keeps its `(expr, days)` form.
#[test]
fn builtins_follow_the_server_version() {
    let sqlite = r#"{ "dialect": "sqlite", "databases": ["main"], "search_path": ["main"],
      "schemas": [ { "name": "main", "relations": [ { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ] } ] }"#;
    let at = |v: Option<ServerVersion>| {
        let l = complete(
            sqlite.to_owned(),
            DialectCtx::new(DialectId::Sqlite, v),
            "SELECT conc┃ FROM t",
        );
        l.items.iter().any(|i| &*i.label == "concat")
    };
    assert!(!at(Some(ServerVersion::new(3, 40, 0))));
    assert!(at(Some(ServerVersion::new(3, 45, 1))));
    assert!(at(None));
    let add = sql_catalog::builtin::curated_fn(DialectId::MySql, "adddate").expect("ADDDATE");
    assert_eq!(add.sigs.len(), 2);
    assert!(add.sigs.iter().any(|s| {
        s.args
            .as_ref()
            .is_some_and(|a| &*a[1].name.clone().unwrap() == "days")
    }));
}
