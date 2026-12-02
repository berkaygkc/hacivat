//! M5 Task 13 (early Strict-vs-libpg_query check; Task 19's differential comes later): our
//! PostgreSQL Strict parser against libpg_query (PG 18) over Task 13's goldens
//! (`sql-parser/tests/golden/pg/query/*.txt`) and review probes
//! (`sql-parser/tests/golden/pg/probes.txt`).
//!
//! - Whatever our Strict accepts, libpg_query parses, with the same top-level statement (the
//!   dangerous bucket of Task 19, "we accept, they reject", stays empty here).
//! - Every probe's recorded libpg_query verdict holds (`accept`, `reject`, `known-reject`: the
//!   last two are ours to reject; `known-reject` ones libpg_query parses).
//!
//! It lives in `sql-safety` (a named exception, new file) because this crate already depends on
//! both `sql-parser` and `sql-oracle-pg`; no manifest changes.

use std::path::{Path, PathBuf};

use sql_dialect::{DialectCtx, DialectId};
use sql_oracle_pg::tree::{parse_tree, pb};
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_syntax::StmtKind;

fn data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-parser/tests/golden/pg")
}

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

/// Our Strict verdict, on a big-stack thread (R-M5-25).
fn ours(sql: &str) -> Option<StmtKind> {
    let sql = sql.to_string();
    sql_text::stack::spawn_big_stack("t13-oracle".into(), move || {
        let p = parse_statement(&sql, &pg(), ParseMode::Strict, Limits::STRICT);
        validate_strict(&p, &pg()).ok()
    })
    .unwrap()
    .join()
    .unwrap()
}

/// libpg_query's verdict: the top-level node of its one statement, `None` on a syntax error.
fn theirs(sql: &str) -> Option<&'static str> {
    let tree = parse_tree(sql).ok()?;
    let node = tree.stmts.first()?.stmt.as_ref()?.node.as_ref()?;
    Some(match node {
        pb::node::Node::SelectStmt(_) => "SelectStmt",
        pb::node::Node::InsertStmt(_) => "InsertStmt",
        pb::node::Node::UpdateStmt(_) => "UpdateStmt",
        pb::node::Node::DeleteStmt(_) => "DeleteStmt",
        pb::node::Node::MergeStmt(_) => "MergeStmt",
        _ => "other",
    })
}

/// The libpg_query node our kind stands for (`VALUES` and `TABLE` are `SelectStmt`s there).
fn node_of(kind: StmtKind) -> &'static str {
    match kind {
        StmtKind::Select | StmtKind::Values | StmtKind::Table => "SelectStmt",
        StmtKind::Insert => "InsertStmt",
        StmtKind::Update => "UpdateStmt",
        StmtKind::Delete => "DeleteStmt",
        StmtKind::Merge => "MergeStmt",
        _ => "other",
    }
}

/// Every statement we accept, libpg_query parses as the same kind of statement.
fn agree(sql: &str) -> (Option<StmtKind>, Option<&'static str>) {
    let (o, t) = (ours(sql), theirs(sql));
    if let Some(kind) = o {
        assert_eq!(
            t,
            Some(node_of(kind)),
            "{sql:?}: our Strict accepts it as {kind:?}, libpg_query answers {t:?}"
        );
    }
    (o, t)
}

#[test]
fn goldens_parse_with_libpg_query_as_the_same_statement() {
    let mut n = 0;
    for entry in std::fs::read_dir(data().join("query")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|x| x != "txt") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let (head, _) = text.split_once("\n----\n").unwrap();
        let sql: String = head
            .lines()
            .filter(|l| !l.starts_with("-- "))
            .collect::<Vec<_>>()
            .join("\n");
        let (o, _) = agree(&sql);
        assert!(
            o.is_some(),
            "{}: our Strict rejects the golden",
            path.display()
        );
        n += 1;
    }
    assert!(n >= 30, "{n} goldens");
}

/// The PostgreSQL read corpus (`sql-testkit/corpus/read/pg.sql`, one statement per `;` at a
/// line end): every statement our Strict accepts, libpg_query parses as the same statement.
#[test]
fn read_corpus_statements_we_accept_libpg_query_accepts() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-testkit/corpus/read/pg.sql");
    let src = std::fs::read_to_string(path).unwrap();
    let mut statements = Vec::new();
    let mut current = String::new();
    for line in src.lines() {
        if current.is_empty() && (line.trim().is_empty() || line.starts_with("--")) {
            continue;
        }
        current.push_str(line);
        current.push('\n');
        if line.trim_end().ends_with(';') {
            statements.push(current.trim().to_string());
            current.clear();
        }
    }
    assert!(statements.len() > 100, "{}", statements.len());
    let mut accepted = 0;
    for sql in &statements {
        if agree(sql).0.is_some() {
            accepted += 1;
        }
    }
    println!(
        "HV-FACT m5-t13 read_corpus_pg_strict_accepted={accepted}/{}",
        statements.len()
    );
    assert!(accepted > 0);
}

#[test]
fn probes_keep_their_recorded_libpg_query_verdicts() {
    let text = std::fs::read_to_string(data().join("probes.txt")).unwrap();
    let mut n = 0;
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        let (tag, sql) = line.split_once('\t').unwrap();
        let sql = sql.replace("\\n", "\n");
        let (o, t) = agree(&sql);
        match tag {
            "accept" => assert!(o.is_some() && t.is_some(), "{sql:?}: {o:?} {t:?}"),
            "reject" => assert!(o.is_none() && t.is_none(), "{sql:?}: {o:?} {t:?}"),
            "known-reject" => assert!(o.is_none() && t.is_some(), "{sql:?}: {o:?} {t:?}"),
            other => panic!("unknown tag {other}"),
        }
        n += 1;
    }
    assert!(n > 700, "{n} probes");
}
