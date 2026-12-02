//! M5 Task 17: an early Strict-vs-SQLite accept check (ahead of Task 20's differential,
//! R-M5-20). Every statement golden of `sql-parser/tests/golden/sqlite/**` and every probe of
//! its `probes.txt` is parsed by our Strict reader (SQLite, the bundled 3.54.1) and prepared by
//! the bundled SQLite itself (`sqlite3_prepare` through rusqlite, never stepped) on an in-memory
//! database that holds every table, view, index and trigger they name; the two verdicts must
//! agree, and each probe's recorded verdict must be both.
//!
//! Not a syntax oracle: a prepare can fail for a name or a semantic check too (Task 1d (ii)'s
//! discriminator is Task 20's). The schema below holds every name the statements use, so a
//! disagreement here is a grammar question. The dangerous direction (we accept what SQLite
//! rejects) is the one this pins.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_parser::pool::ParsePool;
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};

/// The objects the goldens and probes name (fresh names are used for what they create).
const SCHEMA: &str = r#"
CREATE TABLE t (id INTEGER PRIMARY KEY, a, b, c, doc, x);
CREATE INDEX t_ab ON t (a, b);
CREATE UNIQUE INDEX t_a_pos ON t (a) WHERE a > 0;
CREATE TABLE u (id INTEGER PRIMARY KEY, a, b, k);
CREATE VIEW v AS SELECT id, a, a AS k FROM t;
CREATE TABLE w (m);
CREATE TABLE y (k);
CREATE TABLE z (n);
CREATE TABLE log (x);
CREATE TABLE kw ("end", glob, "left", indexed, "key", "select", "order", "group", regexp, match,
  "like", over, filter, "window", "rows", "offset", "do", "if", plan);
CREATE TABLE kw2 ("with");
CREATE TRIGGER trg AFTER INSERT ON t BEGIN SELECT 1; END;
"#;

fn golden_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sql/sql-parser/tests/golden/sqlite")
}

/// Every statement golden's SQL (the text between the header lines and `----`).
fn golden_statements() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in std::fs::read_dir(golden_root()).unwrap() {
        let part = part.unwrap().path();
        if !part.is_dir() {
            continue;
        }
        for e in std::fs::read_dir(&part).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "txt") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
            let head = text.split_once("\n----\n").unwrap().0;
            let sql = head
                .lines()
                .filter(|l| !l.starts_with("-- "))
                .collect::<Vec<_>>()
                .join("\n");
            out.push((p.display().to_string(), sql));
        }
    }
    out.sort();
    out
}

/// Every probe: (our verdict, the server's, the SQL). `ok`: both accept; `err`: both reject;
/// `gap`: the server accepts what our Strict reader does not yet (fail closed); `over`: our
/// grammar takes what only the server's later checks reject (`RAISE` outside a trigger, a
/// window function in `WHERE`).
fn probes() -> Vec<(bool, bool, String)> {
    let text = std::fs::read_to_string(golden_root().join("probes.txt")).unwrap();
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let mut cols = l.splitn(3, '\t');
            let tag = cols.next().unwrap();
            let _kind = cols.next().unwrap();
            let sql = cols.next().unwrap().replace("\\n", "\n");
            let (ours, theirs) = match tag {
                "ok" => (true, true),
                "err" => (false, false),
                "gap" => (false, true),
                "over" => (true, false),
                other => panic!("tag {other}"),
            };
            (ours, theirs, sql)
        })
        .collect()
}

/// Our Strict verdict on the bundled SQLite's version, on the parse pool (a big stack).
fn strict_accepts(pool: &ParsePool, sql: &str) -> bool {
    let sql = sql.to_string();
    pool.run(move || {
        let ctx = DialectCtx::new(DialectId::Sqlite, Some(ServerVersion::new(3, 54, 1)));
        let p = parse_statement(&sql, &ctx, ParseMode::Strict, Limits::STRICT);
        validate_strict(&p, &ctx).is_ok()
    })
    .unwrap()
}

fn sqlite_accepts(conn: &Connection, sql: &str) -> bool {
    conn.prepare(sql).is_ok()
}

#[test]
fn strict_and_sqlite_agree_on_task_17_goldens_and_probes() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    let count = |conn: &Connection| -> i64 {
        conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
            .unwrap()
    };
    let before = count(&conn);
    let pool = ParsePool::new(1);
    let mut disagreements = Vec::new();
    let goldens = golden_statements();
    assert!(goldens.len() >= 40, "{} goldens", goldens.len());
    for (path, sql) in &goldens {
        let ours = strict_accepts(&pool, sql);
        let theirs = sqlite_accepts(&conn, sql);
        if !(ours && theirs) {
            disagreements.push(format!(
                "golden {path}: strict={ours} sqlite={theirs} ({:?})\n  {sql}",
                conn.prepare(sql).err()
            ));
        }
    }
    let probes = probes();
    assert!(probes.len() >= 60, "{} probes", probes.len());
    for (want_ours, want_theirs, sql) in &probes {
        let ours = strict_accepts(&pool, sql);
        let theirs = sqlite_accepts(&conn, sql);
        if ours != *want_ours || theirs != *want_theirs {
            disagreements.push(format!(
                "probe (recorded strict={want_ours} sqlite={want_theirs}): strict={ours} \
                 sqlite={theirs} ({:?})\n  {sql}",
                conn.prepare(sql).err()
            ));
        }
    }
    // Prepare never steps: the schema is unchanged.
    assert_eq!(count(&conn), before);
    assert!(
        disagreements.is_empty(),
        "{} disagreements:\n{}",
        disagreements.len(),
        disagreements.join("\n")
    );
    println!(
        "HV-FACT m5-t17 sqlite_prepare_agreement goldens={} probes={}",
        goldens.len(),
        probes.len()
    );
}
