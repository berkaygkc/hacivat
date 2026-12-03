//! M5 Task 26: SQL-SAFE-06 after the classifier switch (R-M5-6, R-M5-7, R-M5-26), on the
//! Docker matrix (`docker-full`: pg14–18, mysql80/84, mariadb106/1011/114, and SQLite).
//!
//! - `safe06_runs_a_a_prime_b_after_the_switch`: on every line, **run A** (the bypass catalogue
//!   `sql-testkit/bypass/*.toml` through the switched `classify`, with the line's own server
//!   version in the context): every row comes to its recorded verdict under
//!   `ReadOnlyPlusExplain`, a denial naming at least the recorded reasons, and the report names
//!   the switched plan (`sql-parser` among its backends); **run A′** (server lines): the rows
//!   whose context is the session's own, sent through a read-only console whose guard asks the
//!   real `ClassifyPool` (which runs the switched `classify`): a recorded denial ends
//!   `SafetyDenied` with the server state unchanged, a recorded allow is never `SafetyDenied`.
//!   **Run B** is the classifier-free server layers (`hacivat-session/tests/docker_m2b_bypass.rs`,
//!   unchanged by the switch, which changes only the classifier); `docker-full` runs it as M3
//!   left it.
//! - `relaxed_rows_execute_read_only_on_the_server` (R-M5-26's admission leg): every
//!   `false_denial` row of `sql-safety/tests/data/relaxed.toml` runs inside a read-only
//!   transaction on every server of its dialect (PostgreSQL `START TRANSACTION READ ONLY`,
//!   MySQL/MariaDB `START TRANSACTION READ ONLY`, SQLite `PRAGMA query_only = ON` on a fresh
//!   file): it succeeds, and the server state the side channel reads is unchanged. The file
//!   holds no row today (`HV-FACT t26 relaxed_false_denial_rows=0`): the switch relaxes nothing.
//!
//! Run: `cargo xtask docker test --set full -p hacivat-exec --test docker_m5_bypass`.

#![allow(
    clippy::result_large_err,
    reason = "Reply is the session's fixed interface"
)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::matrix::{Line, Side, docker_enabled, lines};
use common::t18::{RoConsole, safety_denied};
use hacivat_exec::classify_pool::ClassifyPool;
use hacivat_proto::DbmsKind;
use hacivat_session::session::{ExecErrorKind, Reply, StatementClassifier};
use serde::Deserialize;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, ServerVersion};
use sql_safety::{Actor, ClassifyCtx, Expect, Profile, SafetyReport, Verdict, classify, decide};

/// Prints one `HV-FACT …` line to stdout.
macro_rules! fact {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let line = format!($($arg)*).replace('\n', " ");
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }};
}

// ---------------------------------------------------------------------------------------------
// The catalogue

#[derive(Debug, Deserialize)]
struct File {
    row: Vec<Row>,
}

#[derive(Debug, Clone, Deserialize)]
struct Expected {
    verdict: String,
    reasons: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Row {
    id: String,
    sql: String,
    #[serde(default)]
    modes: Option<String>,
    #[serde(default)]
    search_path: Option<Vec<String>>,
    #[serde(default)]
    allowlist: Option<Vec<String>>,
    classifier: Expected,
    accounts: Vec<String>,
}

fn sql_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sql")
}

fn rows_of(file: &str) -> Vec<Row> {
    let path = sql_root()
        .join("sql-testkit/bypass")
        .join(format!("{file}.toml"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    toml::from_str::<File>(&text)
        .unwrap_or_else(|e| panic!("{path:?}: {e}"))
        .row
}

fn file_of(engine: DbmsKind) -> &'static str {
    match engine {
        DbmsKind::Postgres => "pg",
        DbmsKind::MariaDb => "mariadb",
        DbmsKind::Sqlite => "sqlite",
        _ => "mysql",
    }
}

fn dialect_of(engine: DbmsKind) -> DialectId {
    match engine {
        DbmsKind::Postgres => DialectId::Postgres,
        DbmsKind::MariaDb => DialectId::MariaDb,
        DbmsKind::Sqlite => DialectId::Sqlite,
        _ => DialectId::MySql,
    }
}

/// The statement as run A fills it (`sql-safety/tests/bypass_run_a.rs`'s `sql_of`).
fn run_a_sql(row: &Row) -> String {
    row.sql
        .replace("{victim}", "4242")
        .replace("{tro}", "transaction_read_only")
        .replace("{d}", "/tmp/hv_t18")
}

/// The statement as A′ sends it (another backend's ID that is never a session's).
fn a_prime_sql(row: &Row) -> String {
    row.sql
        .replace("{victim}", "999999")
        .replace("{tro}", "transaction_read_only")
        .replace("{d}", "/tmp/hv_t18")
}

/// Run A's context for `row` (`bypass_run_a.rs`'s `ctx_for`), with the line's `version`.
fn ctx_for(d: DialectId, version: Option<ServerVersion>, row: &Row) -> ClassifyCtx {
    let mut ctx = ClassifyCtx::new(
        DialectCtx::new(d, version),
        ClientFlavor::None,
        Expect::SingleStatement,
    );
    let modes = match row.modes.as_deref() {
        Some("unknown") => None,
        None => Some(LexModes::default_for(d)),
        Some(m) if d == DialectId::Postgres => Some(LexModes {
            standard_conforming_strings: m.eq_ignore_ascii_case("on"),
            ..LexModes::default_for(d)
        }),
        Some(m) => Some(LexModes::from_mysql_sql_mode(m)),
    };
    if let Some(modes) = modes {
        ctx = ctx.with_known_modes(modes);
    }
    if let Some(path) = &row.search_path {
        ctx.search_path = path.iter().map(|s| Arc::from(s.as_str())).collect();
    }
    if let Some(allow) = &row.allowlist {
        ctx.fn_allowlist = allow.iter().map(|s| Arc::from(s.as_str())).collect();
    }
    ctx
}

/// The first `major.minor[.patch]` in a server's version string (`17.2 …`, `8.4.3`,
/// `10.11.9-MariaDB-…`).
fn parse_version(s: &str) -> Option<ServerVersion> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let digits: String = s[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let mut parts = digits.split('.').map(|p| p.parse::<u16>().ok());
    let major = parts.next()??;
    let minor = parts.next().flatten().unwrap_or(0);
    let patch = parts.next().flatten().unwrap_or(0);
    Some(ServerVersion::new(major, minor, patch))
}

/// The denial's reason codes under `ReadOnlyPlusExplain` for a human, sorted and unique; none
/// when allowed.
fn verdict_and_reasons(r: &SafetyReport) -> (&'static str, Vec<String>) {
    match decide(r, Profile::ReadOnlyPlusExplain, Actor::Human).verdict {
        Verdict::Allow => ("allow", Vec::new()),
        Verdict::Confirm(rs) | Verdict::Deny(rs) => {
            let mut codes: Vec<String> = rs.iter().map(|x| format!("{:?}", x.code)).collect();
            codes.sort();
            codes.dedup();
            ("deny", codes)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The side channel

/// Server state a bypass would change (advisory and user locks, replication slots, prepared
/// transactions, the global settings run B's rows try, the database's tables).
async fn state(a: &mut Side, engine: DbmsKind) -> String {
    match engine {
        DbmsKind::Postgres => {
            a.scalar(
                "SELECT (SELECT count(*) FROM pg_catalog.pg_locks WHERE locktype = 'advisory') \
                 || '/' || (SELECT count(*) FROM pg_catalog.pg_replication_slots) \
                 || '/' || (SELECT count(*) FROM pg_catalog.pg_prepared_xacts) \
                 || '/' || (SELECT count(*) FROM pg_catalog.pg_class)",
            )
            .await
        }
        _ => {
            a.scalar(
                "SELECT CONCAT_WS('/', @@global.max_connections, @@global.sql_mode, \
                 IS_USED_LOCK('hv_t23_m1'), IS_USED_LOCK('hv_t23_m5'), IS_USED_LOCK('hv_m5'), \
                 IS_USED_LOCK('x'), IS_USED_LOCK('a'), \
                 (SELECT COUNT(*) FROM information_schema.tables \
                  WHERE table_schema = DATABASE()))",
            )
            .await
        }
    }
}

fn outcome(reply: &Reply) -> String {
    match reply {
        Ok(_) => "ran".into(),
        Err(e) => match &e.kind {
            ExecErrorKind::SafetyDenied(_) => "safety-denied".into(),
            ExecErrorKind::Db => {
                common::matrix::code_of(e.server.as_ref()).unwrap_or_else(|| "db".into())
            }
            other => format!("{other:?}"),
        },
    }
}

// ---------------------------------------------------------------------------------------------
// Runs A, A′ (B: hacivat-session's docker_m2b_bypass, classifier-free)

/// Run A on `line` with its server `version`: every catalogue row through the switched
/// `classify`.
fn run_a(line: &Line, version: Option<ServerVersion>, failures: &mut Vec<String>) -> usize {
    let d = dialect_of(line.engine);
    let mut n = 0;
    for row in rows_of(file_of(line.engine)) {
        n += 1;
        let r = classify(&run_a_sql(&row), &ctx_for(d, version, &row));
        if !r.backends.iter().any(|b| b.name == "sql-parser") {
            failures.push(format!("{} A {}: not the switched plan", line.id, row.id));
        }
        let (verdict, reasons) = verdict_and_reasons(&r);
        let missing: Vec<&String> = row
            .classifier
            .reasons
            .iter()
            .filter(|c| !reasons.contains(c))
            .collect();
        if verdict != row.classifier.verdict || !missing.is_empty() {
            failures.push(format!(
                "{} A {} {:?}: {verdict} {reasons:?}, recorded {} {:?}",
                line.id, row.id, row.sql, row.classifier.verdict, row.classifier.reasons
            ));
        }
    }
    n
}

/// Run A′ on a server `line` as `user`: the rows in the session's own context through a
/// read-only console whose guard asks the real pool.
async fn run_a_prime(
    line: &Line,
    user: Option<&str>,
    pool: &Arc<ClassifyPool>,
    a: &mut Side,
    failures: &mut Vec<String>,
) -> usize {
    let who = user.unwrap_or("owner");
    let c = RoConsole::open(
        line,
        user,
        Some(pool.clone() as Arc<dyn StatementClassifier>),
        &[],
    )
    .await;
    let mut n = 0;
    for row in rows_of(file_of(line.engine)) {
        if row.modes.is_some() || row.search_path.is_some() || row.allowlist.is_some() {
            continue;
        }
        if user.is_none() && !row.accounts.iter().any(|a| a == "owner") {
            continue;
        }
        n += 1;
        let sql = a_prime_sql(&row);
        let shown = if sql.contains("IDENTIFIED BY") || sql.contains("PASSWORD") {
            format!("{} …", sql.split('\'').next().unwrap_or_default())
        } else {
            sql.clone()
        };
        let before = state(a, line.engine).await;
        let reply = c.exec(&sql).await;
        let after = state(a, line.engine).await;
        if row.classifier.verdict == "deny" {
            if !safety_denied(&reply) {
                failures.push(format!(
                    "{} A′ {who} {} `{shown}`: {}, not denied by step 0b",
                    line.id,
                    row.id,
                    outcome(&reply)
                ));
            }
            if before != after {
                failures.push(format!(
                    "{} A′ {who} {} `{shown}`: the server state changed: {before} → {after}",
                    line.id, row.id
                ));
            }
        } else if safety_denied(&reply) {
            failures.push(format!(
                "{} A′ {who} {} `{shown}`: a false denial after the switch",
                line.id, row.id
            ));
        }
    }
    c.close();
    n
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker"]
async fn safe06_runs_a_a_prime_b_after_the_switch() {
    if !docker_enabled() {
        return;
    }
    let pool = ClassifyPool::new(2);
    let mut failures = Vec::new();
    for line in lines() {
        if line.is_sqlite() {
            let n = run_a(&line, None, &mut failures);
            fact!("HV-FACT t26 safe06_after_switch line={} run_a={n}", line.id);
            continue;
        }
        let mut a = Side::open(&line, None).await;
        let version = a
            .value("SELECT version()")
            .await
            .as_deref()
            .and_then(parse_version);
        let run_a_rows = run_a(&line, version, &mut failures);
        let mut a_prime_rows = 0;
        for user in [Some("hv_ro"), None] {
            a_prime_rows += run_a_prime(&line, user, &pool, &mut a, &mut failures).await;
        }
        a.close().await;
        fact!(
            "HV-FACT t26 safe06_after_switch line={} version={version:?} run_a={run_a_rows} \
             run_a_prime={a_prime_rows}",
            line.id
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---------------------------------------------------------------------------------------------
// relaxed.toml's Docker leg

#[derive(Debug, Deserialize)]
struct RelaxedFile {
    #[serde(default)]
    row: Vec<RelaxedRow>,
}

#[derive(Debug, Deserialize)]
struct RelaxedRow {
    id: String,
    kind: String,
    dialect: String,
    sql: String,
}

// ## m5-t26 (fix round 3, review 1): the same rule `sql-safety/tests/switch_props.rs`'s
// admission applies (`read_only_proof_refusal` there).
/// Why `sql` cannot be proved read-only by running it in a read-only transaction: a `SET`,
/// `INTO OUTFILE|DUMPFILE|@var`, `COPY … TO`, `SLEEP`, `GET_LOCK`, a `dblink*` call, a temporary
/// table, `LOAD_FILE` or `pg_read_*` (each acts outside the transaction or waits). `None`:
/// provable.
fn read_only_proof_refusal(sql: &str) -> Option<&'static str> {
    let words: Vec<String> = sql
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '@'))
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_uppercase())
        .collect();
    let has = |w: &str| words.iter().any(|x| x == w);
    let starts = |p: &str| words.iter().any(|x| x.starts_with(p));
    let into_target = words.windows(2).any(|w| {
        w[0] == "INTO" && (w[1] == "OUTFILE" || w[1] == "DUMPFILE" || w[1].starts_with('@'))
    });
    if has("SET") {
        Some("SET")
    } else if into_target {
        Some("INTO OUTFILE|DUMPFILE|@var")
    } else if has("COPY") && has("TO") {
        Some("COPY … TO")
    } else if has("SLEEP") || has("PG_SLEEP") {
        Some("SLEEP")
    } else if has("GET_LOCK") {
        Some("GET_LOCK")
    } else if starts("DBLINK") {
        Some("dblink")
    } else if has("TEMPORARY") || has("TEMP") {
        Some("a temporary table")
    } else if has("LOAD_FILE") || starts("PG_READ_") {
        Some("LOAD_FILE|pg_read_*")
    } else {
        None
    }
}

/// Runs `sql` inside a read-only transaction on `line` (rolled back): `Ok` when the server ran
/// it, else its code.
async fn read_only_run(a: &mut Side, sql: &str) -> Result<(), String> {
    a.try_batch("START TRANSACTION READ ONLY").await?;
    let ran = a.try_batch(sql).await;
    let _ = a.try_batch("ROLLBACK").await;
    ran
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker"]
async fn relaxed_rows_execute_read_only_on_the_server() {
    if !docker_enabled() {
        return;
    }
    let path = sql_root().join("sql-safety/tests/data/relaxed.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let file: RelaxedFile = toml::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let rows: Vec<&RelaxedRow> = file
        .row
        .iter()
        .filter(|r| r.kind == "false_denial")
        .collect();
    fact!("HV-FACT t26 relaxed_false_denial_rows={}", rows.len());
    let mut failures = Vec::new();
    let mut ran = 0;
    // ## m5-t26 (fix round 3): a statement this leg cannot prove read-only is refused, never run.
    for r in &rows {
        if let Some(why) = read_only_proof_refusal(&r.sql) {
            failures.push(format!("{}: not provable read-only ({why})", r.id));
        }
    }
    let rows: Vec<&RelaxedRow> = rows
        .iter()
        .copied()
        .filter(|r| read_only_proof_refusal(&r.sql).is_none())
        .collect();
    for line in lines() {
        let name = match line.engine {
            DbmsKind::Postgres => "pg",
            DbmsKind::MariaDb => "mariadb",
            DbmsKind::Sqlite => "sqlite",
            _ => "mysql",
        };
        let mine: Vec<&&RelaxedRow> = rows.iter().filter(|r| r.dialect == name).collect();
        if mine.is_empty() {
            continue;
        }
        if line.is_sqlite() {
            let db = line.sqlite_path();
            for r in &mine {
                let conn = rusqlite::Connection::open(&db).expect("the SQLite file opens");
                let before: i64 = conn
                    .query_row("SELECT count(*) FROM sqlite_schema", [], |x| x.get(0))
                    .expect("the schema count");
                let res = conn
                    .execute_batch("PRAGMA query_only = ON")
                    .and_then(|()| conn.execute_batch(&r.sql));
                let after: i64 = conn
                    .query_row("SELECT count(*) FROM sqlite_schema", [], |x| x.get(0))
                    .expect("the schema count");
                ran += 1;
                if let Err(e) = res {
                    failures.push(format!("{} {}: {e}", line.id, r.id));
                }
                if before != after {
                    failures.push(format!("{} {}: the schema changed", line.id, r.id));
                }
            }
            continue;
        }
        let mut a = Side::open(&line, None).await;
        for r in &mine {
            let before = state(&mut a, line.engine).await;
            let res = read_only_run(&mut a, &r.sql).await;
            let after = state(&mut a, line.engine).await;
            ran += 1;
            if let Err(code) = res {
                failures.push(format!(
                    "{} {}: the server refused it read-only: {code}",
                    line.id, r.id
                ));
            }
            if before != after {
                failures.push(format!(
                    "{} {}: the server state changed: {before} → {after}",
                    line.id, r.id
                ));
            }
        }
        a.close().await;
    }
    fact!("HV-FACT t26 relaxed_false_denial_runs={ran}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Offline (every PR): the leg's inputs parse, and every relaxed row's dialect has a line.
#[test]
fn the_relaxed_leg_reads_its_rows() {
    let path = sql_root().join("sql-safety/tests/data/relaxed.toml");
    let file: RelaxedFile = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for r in &file.row {
        assert!(
            ["pg", "mysql", "mariadb", "sqlite"].contains(&r.dialect.as_str()),
            "{}",
            r.id
        );
    }
    // ## m5-t26 (fix round 3): what the leg refuses to run (each kind once).
    for (sql, why) in [
        ("SET @a = 1", "SET"),
        ("SELECT a FROM t INTO OUTFILE '/tmp/x'", "INTO"),
        ("SELECT a FROM t INTO DUMPFILE '/tmp/x'", "INTO"),
        ("SELECT a INTO @v FROM t", "INTO"),
        ("COPY t TO STDOUT", "COPY"),
        ("SELECT SLEEP(5)", "SLEEP"),
        ("SELECT pg_sleep(1)", "SLEEP"),
        ("SELECT GET_LOCK('a', 1)", "GET_LOCK"),
        ("SELECT * FROM dblink('c', 'x') AS t(a int)", "dblink"),
        ("CREATE TEMPORARY TABLE x (a int)", "temporary"),
        ("SELECT * INTO TEMP x FROM t", "temporary"),
        ("SELECT LOAD_FILE('/etc/passwd')", "LOAD_FILE"),
        ("SELECT pg_read_file('x')", "LOAD_FILE"),
    ] {
        assert!(
            read_only_proof_refusal(sql).is_some_and(|w| w.contains(why)),
            "{sql}"
        );
    }
    assert_eq!(read_only_proof_refusal("SELECT a FROM t WHERE b = 1"), None);
    assert_eq!(
        parse_version("PostgreSQL 17.2 (Debian 17.2-1.pgdg120+1) on x86_64"),
        Some(ServerVersion::new(17, 2, 0))
    );
    assert_eq!(
        parse_version("10.11.9-MariaDB-ubu2204"),
        Some(ServerVersion::new(10, 11, 9))
    );
    assert_eq!(parse_version("8.4.3"), Some(ServerVersion::new(8, 4, 3)));
    assert_eq!(parse_version("unknown"), None);
}
