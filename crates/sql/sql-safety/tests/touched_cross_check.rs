//! M5 Task 22 (SQL-RES-05 P2): the own-tree touched objects (`sql_resolve`'s facade) against
//! M3's PostgreSQL path (libpg_query, `SafetyReport::touched`) on the SAFE-06 bypass catalogue
//! and the PostgreSQL read corpus: the own tree must find a superset of the PG path's objects.
//!
//! It lives here, not in `sql-resolve/tests` as the plan names it: `sql-resolve` never depends on
//! `sql-safety`, dev edges included (`ResolveBelowSafety`, R-M5-32), and `sql-safety` is the
//! crate that reaches libpg_query (ADR 0010 `## m5-t22`).
//!
//! Superset, by name and side: every relation the PG path reads is read, written or defined by
//! the own path (a CTE reference, which the PG path lists as a relation, excepted); every
//! relation it writes is written or defined; every function it calls is called. An own-path list
//! that is incomplete means "may touch anything", which covers any list; how many are complete
//! is reported and bounded so the check cannot pass vacuously.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::Deserialize;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes};
use sql_ident::QualifiedName;
use sql_parser::pool::ParsePool;
use sql_resolve::{PinnedSession, TouchedAccess, TouchedObjects, touched_objects_for_text};
use sql_safety::pg_backend_hooks::classify_pg;
use sql_safety::{ClassifyCtx, Expect, ReasonCode, SafetyReport};

#[derive(Deserialize)]
struct File {
    row: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    id: String,
    sql: String,
    #[serde(default)]
    modes: Option<String>,
}

fn testkit() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sql-testkit")
}

/// SAFE-06's PostgreSQL rows (placeholders filled as the Docker runs fill them), skipping rows
/// read under other lexing modes.
fn bypass() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(testkit().join("bypass/pg.toml")).expect("pg.toml");
    let file: File = toml::from_str(&text).expect("bypass rows");
    file.row
        .into_iter()
        .filter(|r| r.modes.is_none())
        .map(|r| {
            let sql = r
                .sql
                .replace("{victim}", "4242")
                .replace("{tro}", "transaction_read_only")
                .replace("{d}", "/tmp/hv_t18");
            (r.id, sql)
        })
        .collect()
}

/// The PostgreSQL read corpus: entries end with a line whose last character is `;`.
fn reads() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(testkit().join("corpus/read/pg.sql")).expect("pg.sql");
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        if cur.is_empty() && (line.starts_with("--") || line.trim().is_empty()) {
            continue;
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
        if line.ends_with(';') {
            cur.pop();
            out.push((format!("read-{}", out.len() + 1), std::mem::take(&mut cur)));
        }
    }
    out
}

fn ctx() -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    )
    .with_known_modes(LexModes::default_for(DialectId::Postgres))
}

/// A name as PostgreSQL folds it, dotted (the PG path's names are libpg_query's, folded).
fn folded(q: &QualifiedName) -> String {
    q.parts
        .iter()
        .map(|p| sql_ident::fold(DialectId::Postgres, &p.text, p.quoted).to_string())
        .collect::<Vec<_>>()
        .join(".")
}

/// The one-part names the own tree reads as CTE references **in scope at their position**
/// (folded), which the PG path lists as relations (fix round 1: a CTE merely defined somewhere
/// in the statement excuses nothing).
fn cte_names(sql: &str) -> BTreeSet<String> {
    use sql_parser::{Limits, ParseMode, parse_statement};
    use sql_syntax::SyntaxNode;
    use sql_syntax::ast::{AstNode, Stmt};
    std::thread::scope(|s| {
        sql_text::stack::scoped_big_stack(s, "cross-check".into(), || {
            let d = DialectCtx::new(DialectId::Postgres, None);
            let p = parse_statement(sql, &d, ParseMode::Tolerant, Limits::EDITOR);
            SyntaxNode::new_root(p.green)
                .children()
                .filter_map(Stmt::cast)
                .flat_map(|st| sql_resolve::cte_references(&st, &d))
                .map(|i| sql_ident::fold(DialectId::Postgres, &i.text, i.quoted).to_string())
                .collect()
        })
        .expect("a big-stack thread")
        .join()
        .expect("the reading")
    })
}

/// What the own path misses of the PG path's report, as `side name` lines.
fn missing(pg: &SafetyReport, own: &[TouchedObjects], ctes: &BTreeSet<String>) -> Vec<String> {
    let own_names = |accesses: &[TouchedAccess]| -> BTreeSet<String> {
        own.iter()
            .flat_map(|t| t.objects.iter())
            .filter(|o| accesses.contains(&o.access))
            .map(|o| folded(&o.name))
            .collect()
    };
    let any = own_names(&[
        TouchedAccess::Read,
        TouchedAccess::Write,
        TouchedAccess::Ddl,
    ]);
    let written = own_names(&[TouchedAccess::Write, TouchedAccess::Ddl]);
    let called = own_names(&[TouchedAccess::Call]);
    let mut out = Vec::new();
    for item in &pg.items {
        for r in &item.touched.reads {
            let n = folded(&r.name);
            if !any.contains(&n) && !(r.name.parts.len() == 1 && ctes.contains(&n)) {
                out.push(format!("read {n}"));
            }
        }
        for w in &item.touched.writes {
            let n = folded(&w.name);
            if !written.contains(&n) {
                out.push(format!("write {n}"));
            }
        }
        for c in &item.touched.calls {
            let n = folded(&c.name);
            if !called.contains(&n) {
                out.push(format!("call {n}"));
            }
        }
    }
    out
}

#[test]
fn own_tree_touched_is_a_superset_of_the_pg_path() {
    let pool = ParsePool::new(2);
    let d = DialectCtx::new(DialectId::Postgres, None);
    let mut failures = Vec::new();
    let (mut compared, mut complete) = (0usize, 0usize);
    let corpus: Vec<(String, String)> = bypass().into_iter().chain(reads()).collect();
    assert!(corpus.len() > 400, "{} statements", corpus.len());
    for (id, sql) in &corpus {
        let pg = classify_pg(sql, &ctx());
        let parsed = pg.items.iter().all(|i| {
            !i.reasons
                .iter()
                .any(|r| matches!(r.code, ReasonCode::ParseError | ReasonCode::MultiStatement))
        });
        if pg.items.is_empty() || !parsed {
            continue;
        }
        compared += 1;
        let own = touched_objects_for_text(sql, &d, &PinnedSession::unknown(), None, &pool)
            .expect("the facade answers");
        assert!(
            !own.is_empty(),
            "{id}: no entry for a statement libpg_query parses"
        );
        if own.iter().any(|t| !t.is_complete()) {
            continue; // "may touch anything" covers the PG path's list
        }
        complete += 1;
        let ctes = cte_names(sql);
        let miss = missing(&pg, &own, &ctes);
        if !miss.is_empty() {
            failures.push(format!(
                "{id}: {sql}\n  own path misses: {}",
                miss.join(", ")
            ));
        }
    }
    println!("HV-FACT T22 touched_cross_check compared={compared} complete={complete}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // Not vacuous: most statements libpg_query parses are read in full by the own tree.
    assert!(compared > 300, "{compared} compared");
    assert!(
        complete * 10 >= compared * 8,
        "{complete} of {compared} complete"
    );
}
