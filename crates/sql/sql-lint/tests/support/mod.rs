//! M5 Task 31: shared helpers of the lint engine, suppression, fix and rule tests. Every parse
//! and walk runs on a big-stack thread (R-M5-25).

#![allow(dead_code)]

use std::ops::Range;
use std::time::Duration;

use sql_catalog::{CatalogView, MemCatalog};
use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_lint::{LintConfig, LintCtx, apply_suppressions, lint_statement, shifted};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{CatalogLookup, NoCatalog, PinnedSession, StmtContext, build_scopes};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{Diag, Severity, SyntaxNode, TextRange, TextSize};

/// Runs `f` on a big-stack thread and hands back its answer (panics pass through).
pub fn big<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("t31".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

pub fn pg_at(major: u16) -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(major, 0, 0)))
}

pub fn pg() -> DialectCtx {
    pg_at(16)
}

pub fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))
}

pub fn mariadb() -> DialectCtx {
    DialectCtx::new(DialectId::MariaDb, Some(ServerVersion::new(11, 4, 0)))
}

pub fn sqlite() -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, None)
}

/// The seed catalog of Task 5 (`sql-testkit/corpus/catalog/seed.json`, PostgreSQL 16).
pub fn seed() -> MemCatalog {
    let path = sql_testkit::lex::corpus_path("catalog/seed.json");
    let json = std::fs::read_to_string(&path).expect("the seed catalog");
    MemCatalog::from_json(&json).expect("a valid seed")
}

/// A catalog from inline JSON (`sql_catalog::fixture`'s format).
pub fn catalog(json: &str) -> MemCatalog {
    MemCatalog::from_json(json).expect("a valid catalog")
}

/// The same small schema in MySQL (`lower_case_table_names = 0`), MariaDB and SQLite: `t(id pk,
/// a not null, b, g generated)`, `u(id pk, a)`, `ai(id auto-increment pk, v not null)`,
/// `ts(t timestamp not null)`, `dv(x not null default 0)`.
pub fn small(d: DialectId) -> MemCatalog {
    let (dialect, schema, ai) = match d {
        DialectId::MySql => ("mysql", "app", "auto_increment"),
        DialectId::MariaDb => ("mariadb", "app", "auto_increment"),
        DialectId::Sqlite => ("sqlite", "main", "rowid_alias"),
        _ => ("postgres", "public", "by_default"),
    };
    let lctn = if matches!(d, DialectId::MySql | DialectId::MariaDb) {
        "\"lower_case_table_names\": 0,"
    } else {
        ""
    };
    catalog(&format!(
        r#"{{ "dialect": "{dialect}", {lctn} "search_path": ["{schema}"],
            "schemas": [ {{ "name": "{schema}", "relations": [
              {{ "name": "t", "kind": "table", "columns": [
                  {{ "name": "id", "type": "int", "pk": true }},
                  {{ "name": "a", "type": "int", "nullable": false }},
                  {{ "name": "b", "type": "int" }},
                  {{ "name": "g", "type": "int", "generated": "stored" }} ] }},
              {{ "name": "u", "kind": "table", "columns": [
                  {{ "name": "id", "type": "int", "pk": true }},
                  {{ "name": "a", "type": "int" }} ] }},
              {{ "name": "ai", "kind": "table", "columns": [
                  {{ "name": "id", "type": "integer", "pk": true, "identity": "{ai}" }},
                  {{ "name": "v", "type": "int", "nullable": false }} ] }},
              {{ "name": "ts", "kind": "table", "columns": [
                  {{ "name": "t", "type": "timestamp", "nullable": false }} ] }},
              {{ "name": "dv", "kind": "table", "columns": [
                  {{ "name": "x", "type": "int", "nullable": false, "default": "0" }} ] }}
            ] }} ] }}"#
    ))
}

/// The byte ranges of `text`'s statements (the editor split).
pub fn statements(d: &DialectCtx, text: &str) -> Vec<Range<usize>> {
    sql_testkit::golden::ide::statements(text, d)
}

/// The lint diagnostics of every statement of `text` in file offsets, suppressions applied:
/// what `sql-sema` and the app do with the engine. Call on a big stack.
pub fn lint_text(
    d: &DialectCtx,
    text: &str,
    cat: Option<&dyn CatalogView>,
    cfg: &LintConfig,
) -> Vec<Diag> {
    lint_text_in(
        d,
        text,
        cat,
        cfg,
        &StmtContext::from_session(PinnedSession::unknown()),
    )
}

/// As [`lint_text`] in the statement context `ctx`.
pub fn lint_text_in(
    d: &DialectCtx,
    text: &str,
    cat: Option<&dyn CatalogView>,
    cfg: &LintConfig,
    ctx: &StmtContext,
) -> Vec<Diag> {
    debug_assert!(sql_parser::pool::on_big_stack());
    // The 5 ms budget is the engine's (`engine.rs` tests it); a loaded test machine must not
    // cut a rule here.
    let cfg = &LintConfig {
        budget: Duration::from_secs(10),
        ..cfg.clone()
    };
    let ranges = statements(d, text);
    let mut diags = Vec::new();
    for r in &ranges {
        let parse = parse_statement(&text[r.clone()], d, ParseMode::Tolerant, Limits::EDITOR);
        let root = SyntaxNode::new_root(parse.green.clone());
        let Some(stmt) = root.first_child().and_then(Stmt::cast) else {
            continue;
        };
        let scopes = match cat {
            Some(c) => build_scopes(&stmt, d, &CatalogLookup::new(c, ctx)),
            None => build_scopes(&stmt, d, &NoCatalog::new(d.id)),
        };
        let cx = LintCtx {
            dialect: d,
            parse: &parse,
            scopes: &scopes,
            context: ctx,
            catalog: cat,
        };
        let at = TextSize::from(r.start as u32);
        diags.extend(
            lint_statement(&stmt, &cx, cfg)
                .into_iter()
                .map(|diag| shifted(diag, at)),
        );
    }
    let stmts: Vec<TextRange> = ranges
        .iter()
        .map(|r| TextRange::new(TextSize::from(r.start as u32), TextSize::from(r.end as u32)))
        .collect();
    apply_suppressions(text, d, cfg, cat.is_some(), &stmts, diags)
}

/// A diagnostic as `(rule id, covered text)`.
pub fn found(text: &str, diags: &[Diag]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = diags
        .iter()
        .map(|d| {
            (
                d.code.strip_prefix("lint.").unwrap_or(&d.code).to_owned(),
                text[usize::from(d.range.start())..usize::from(d.range.end())].to_owned(),
            )
        })
        .collect();
    out.sort();
    out
}

/// The diagnostics of `rule` only.
pub fn of_rule<'d>(diags: &'d [Diag], rule: &str) -> Vec<&'d Diag> {
    let code = format!("lint.{rule}");
    diags.iter().filter(|d| *d.code == *code).collect()
}

pub fn severity(d: &Diag) -> Severity {
    d.severity
}

/// `(rule, text)` pairs from string literals, sorted.
pub fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = list
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect();
    out.sort();
    out
}
