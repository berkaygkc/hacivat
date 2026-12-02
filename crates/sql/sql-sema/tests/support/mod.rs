//! Shared helpers of `sql-sema`'s Task 25 tests: big-stack runs, catalogs, files, and the query
//! trace (salsa's events plus the bodies that ran, `QueryEvent`).

#![allow(dead_code)]

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_lint::LintConfig;
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, QueryEvent, SqlDb};
use sql_text::{TextRange, TextSize};

pub const C: ConnId = ConnId(1);
pub const F: FileId = FileId(1);

/// Runs `f` on a 16 MiB thread, as the analysis host and the parse pool do (R-M5-25).
pub fn big<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("sema-test".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

pub fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)))
}

pub fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))
}

/// The Task 5 seed catalog's JSON (PostgreSQL 16: `customers`, `orders`, …), generation 1.
pub fn seed_json() -> String {
    std::fs::read_to_string(sql_testkit::lex::corpus_path("catalog/seed.json"))
        .expect("the seed catalog")
}

pub fn seed() -> MemCatalog {
    MemCatalog::from_json(&seed_json()).expect("a valid seed")
}

/// The seed with another generation (the same content).
pub fn seed_at(generation: u64) -> MemCatalog {
    let json = seed_json().replacen(
        "\"generation\": 1",
        &format!("\"generation\": {generation}"),
        1,
    );
    MemCatalog::from_json(&json).expect("a valid seed")
}

pub fn catalog(json: &str) -> MemCatalog {
    MemCatalog::from_json(json).expect("a valid catalog")
}

/// ## m5-t32 (R-M5-85): the default file configuration with a roomy lint budget. The 5 ms
/// per-rule budget is wall-clock time (`sql-lint`'s `engine.rs` tests it deterministically); a
/// loaded test machine must not cut a rule and add a `meta.rule-budget` note to one run and not
/// another (the T43 carry measures it in CPU time).
pub fn base() -> FileConfig {
    FileConfig {
        lint: Arc::new(LintConfig {
            budget: std::time::Duration::from_secs(10),
            ..LintConfig::default()
        }),
        ..FileConfig::default()
    }
}

pub fn script() -> FileConfig {
    FileConfig {
        connection: Some(C),
        mode: ResolveMode::Script,
        ..base()
    }
}

pub fn playground() -> FileConfig {
    FileConfig {
        connection: Some(C),
        ..base()
    }
}

/// A database with the seed as connection `C` and `text` open as file `F`.
pub fn seeded(text: &str, config: &FileConfig) -> SqlDb {
    let mut db = SqlDb::new();
    db.set_catalog(C, Arc::new(seed()));
    db.open(F, Arc::from(text), pg(), ClientFlavor::None, config);
    db
}

pub fn everything() -> TextRange {
    TextRange::new(TextSize::from(0), TextSize::from(u32::MAX))
}

/// Every statement's diagnostics and lint, as a reader asks them.
pub fn analyse(db: &SqlDb, file: FileId) -> Vec<sql_syntax::Diag> {
    let a = db.analysis();
    let mut d = a.diagnostics(file, everything()).expect("not cancelled");
    d.extend(a.lint(file, everything()).expect("not cancelled"));
    d
}

/// The keys of the bodies of `query` that ran.
pub fn ran(t: &[QueryEvent], query: &str) -> Vec<String> {
    t.iter()
        .filter_map(|e| match e {
            QueryEvent::Ran { query: q, key } if *q == query => Some(key.clone()),
            _ => None,
        })
        .collect()
}

/// How many times salsa executed `query`.
pub fn executed(t: &[QueryEvent], query: &str) -> usize {
    t.iter()
        .filter(|e| matches!(e, QueryEvent::Executed(q) if q == query))
        .count()
}

/// How many times salsa validated a memo of `query` without running it.
pub fn validated(t: &[QueryEvent], query: &str) -> usize {
    t.iter()
        .filter(|e| matches!(e, QueryEvent::Validated(q) if q == query))
        .count()
}

/// The `file#idx` key of statement `idx` of `F`.
pub fn at(idx: u32) -> String {
    format!("{}#{idx}", F.0)
}

/// The document with statement `idx` of `stmts` replaced by `with`, joined by newlines.
pub fn join(stmts: &[String]) -> String {
    stmts.join("\n")
}

/// The diagnostic codes of `d`.
pub fn codes(d: &[sql_syntax::Diag]) -> Vec<String> {
    d.iter().map(|d| d.code.to_string()).collect()
}
