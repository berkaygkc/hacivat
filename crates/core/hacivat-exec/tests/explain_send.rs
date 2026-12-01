//! M5 Task 47a fix round 2 (I-1; R-M5-39a; Q4; M1–M4): `ExplainCommand::send` over the
//! session's one atomic `Request::Explain`, on a fake driver: the statements the envelope
//! sends, in order, nothing interleaved; each failure point (Open fails, the EXPLAIN errs,
//! Close fails, the transaction state is not the caller's); the limits lowered, never raised,
//! and MySQL's restored from the literal values read back. SQLite runs end to end on the real
//! driver and session.

mod common;

use std::time::Duration;

use common::{eventually, pg_error, pg18, profile_of, settled};
use hacivat_driver::fake::{FakeDriver, FakeExec};
use hacivat_driver::{Driver as _, ExecOpts, ExecSummary, Protocol, TxStatus};
use hacivat_exec::explain::{
    Actor, EnvelopeShape, ExplainError, ExplainMode, ExplainOptions, OpenTx, Plan, explain_command,
};
use hacivat_exec::{ClassifyCtx, Expect};
use hacivat_proto::DbmsKind;
use hacivat_session::session::{
    EnvelopeAccess, EnvelopeLimits, ExecErrorKind, ExecOrigin, ExplainEnvelope, Request,
    SessionHandle, SessionState, TxError,
};
use hacivat_session::testing::fake_session;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};

const PG_PLAN: &str =
    r#"[{"Plan": {"Node Type": "Seq Scan", "Relation Name": "t", "Total Cost": 1.5}}]"#;
const MY_TREE: &str =
    "-> Table scan on t  (cost=0.55 rows=3) (actual time=0.01..0.02 rows=3 loops=1)";

fn entry(prefix: &'static str, result: Result<ExecSummary, hacivat_driver::RawError>) -> FakeExec {
    FakeExec {
        prefix,
        result,
        delay: Duration::ZERO,
        tx_after: None,
        panics: false,
    }
}

fn row(cells: &[&str]) -> ExecSummary {
    ExecSummary {
        columns: (0..cells.len()).map(|i| format!("c{i}")).collect(),
        rows: vec![cells.iter().map(|c| Some((*c).to_string())).collect()],
        row_count: 1,
        ..ExecSummary::default()
    }
}

/// PostgreSQL's settings read: `statement_timeout` 0 (none), `lock_timeout` 1 s.
fn pg_settings() -> FakeExec {
    entry(
        "SELECT (SELECT setting FROM pg_settings",
        Ok(row(&["0", "1000"])),
    )
}

fn pg_explain() -> FakeExec {
    entry("EXPLAIN", Ok(row(&[PG_PLAN])))
}

fn pg_ctx() -> ClassifyCtx {
    ClassifyCtx::new(pg18(), ClientFlavor::None, Expect::SingleStatement)
}

fn my_ctx() -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0))),
        ClientFlavor::None,
        Expect::SingleStatement,
    )
}

fn human(open: OpenTx) -> ExplainOptions {
    ExplainOptions::new(Actor::Human, open)
}

async fn session(fake: FakeDriver) -> (SessionHandle, std::sync::Arc<FakeDriver>) {
    let engine = fake.descriptor().kind;
    fake_session(tokio::runtime::Handle::current(), fake, profile_of(engine)).await
}

/// The statements sent from the first one starting with `from`.
fn sent_from(fake: &FakeDriver, from: &str) -> Vec<String> {
    let all = fake.executed();
    let at = all
        .iter()
        .position(|s| s.starts_with(from))
        .unwrap_or_else(|| panic!("`{from}` never sent: {all:?}"));
    all[at..].to_vec()
}

fn explains(fake: &FakeDriver) -> usize {
    fake.executed()
        .iter()
        .filter(|s| s.starts_with("EXPLAIN"))
        .count()
}

async fn exec(h: &SessionHandle, sql: &str) {
    h.submit(Request::Exec {
        sql: sql.into(),
        opts: ExecOpts {
            max_rows: 10,
            protocol: Protocol::Simple,
        },
        origin: ExecOrigin::User,
    })
    .reply
    .await
    .expect("a reply")
    .unwrap_or_else(|e| panic!("`{sql}`: {e:?}"));
}

#[tokio::test]
async fn pg_analyze_runs_in_a_read_only_transaction_with_lowered_limits_and_is_rolled_back() {
    let (h, fake) = session(
        FakeDriver::new(DbmsKind::Postgres)
            .tracks_transactions()
            .exec(vec![pg_settings(), pg_explain()]),
    )
    .await;
    let cmd = explain_command(
        "SELECT * FROM t",
        ExplainMode::Analyze,
        &pg_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    assert_eq!(cmd.shape(), EnvelopeShape::Transaction);
    let plan = cmd.send(&h).await.expect("a plan");
    assert!(matches!(plan, Plan::Tree(_)), "{plan:?}");
    assert_eq!(
        sent_from(&fake, "BEGIN"),
        [
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY NOT DEFERRABLE",
            "SELECT (SELECT setting FROM pg_settings WHERE name = 'statement_timeout'), \
             (SELECT setting FROM pg_settings WHERE name = 'lock_timeout')",
            // M1: none set, so ours (5 min); the session's 1 s is lower than our 5 s, so kept.
            "SET LOCAL statement_timeout = 300000",
            "SET LOCAL lock_timeout = 1000",
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON, VERBOSE) SELECT * FROM t\n",
            "ROLLBACK",
        ]
    );
    assert_eq!(settled(&h).await.tx.status, TxStatus::Idle);
}

#[tokio::test]
async fn pg_open_failing_sends_nothing_more() {
    let (h, fake) = session(
        FakeDriver::new(DbmsKind::Postgres)
            .tracks_transactions()
            .exec(vec![entry("BEGIN ISOLATION", Err(pg_error("25001", "no")))]),
    )
    .await;
    let cmd = explain_command(
        "SELECT 1",
        ExplainMode::Analyze,
        &pg_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    let got = cmd.send(&h).await;
    assert!(
        matches!(&got, Err(ExplainError::Failed(e)) if e.kind == ExecErrorKind::Db),
        "{got:?}"
    );
    assert_eq!(
        sent_from(&fake, "BEGIN"),
        ["BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY NOT DEFERRABLE"]
    );
    assert_eq!(explains(&fake), 0);
}

#[tokio::test]
async fn pg_explain_failing_is_still_rolled_back_and_the_session_stays_usable() {
    let (h, fake) = session(
        FakeDriver::new(DbmsKind::Postgres)
            .tracks_transactions()
            .exec(vec![
                pg_settings(),
                entry(
                    "EXPLAIN",
                    Err(pg_error("42P01", "relation \"t\" does not exist")),
                ),
            ]),
    )
    .await;
    let cmd = explain_command(
        "SELECT * FROM t",
        ExplainMode::Plan,
        &pg_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    let got = cmd.send(&h).await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    let sent = sent_from(&fake, "BEGIN");
    assert_eq!(
        sent.last().map(String::as_str),
        Some("ROLLBACK"),
        "{sent:?}"
    );
    assert_eq!(settled(&h).await.tx.status, TxStatus::Idle);
    exec(&h, "SELECT 1").await;
    assert_eq!(fake.connect_calls(), 1, "not broken: no reconnect");
}

#[tokio::test]
async fn pg_close_failing_breaks_the_session() {
    let (h, fake) = session(
        FakeDriver::new(DbmsKind::Postgres)
            .tracks_transactions()
            .exec(vec![
                pg_settings(),
                pg_explain(),
                entry("ROLLBACK", Err(pg_error("08006", "gone"))),
            ]),
    )
    .await;
    let cmd = explain_command(
        "SELECT 1",
        ExplainMode::Plan,
        &pg_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    let got = cmd.send(&h).await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    // The session is broken (closed; the actor recovers it), so no statement runs inside the
    // envelope's transaction.
    eventually("the session broken", || {
        matches!(h.state().borrow().state, SessionState::Broken(_))
    })
    .await;
    assert_eq!(explains(&fake), 1);
}

#[tokio::test]
async fn a_transaction_state_that_is_not_the_caller_s_sends_nothing() {
    let (h, fake) = session(FakeDriver::new(DbmsKind::Postgres).tracks_transactions()).await;
    // Built for an idle session; the session is in the user's transaction.
    let cmd = explain_command(
        "SELECT 1",
        ExplainMode::Analyze,
        &pg_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    exec(&h, "BEGIN").await;
    let before = fake.executed().len();
    assert_eq!(
        cmd.send(&h).await,
        Err(ExplainError::Transaction(TxError::InProgress))
    );
    // Built for an open transaction (a savepoint); the session is idle.
    exec(&h, "ROLLBACK").await;
    let cmd = explain_command(
        "SELECT 1",
        ExplainMode::Plan,
        &pg_ctx(),
        &human(OpenTx::Open),
    )
    .unwrap();
    assert_eq!(cmd.shape(), EnvelopeShape::Savepoint);
    let mid = fake.executed().len();
    assert_eq!(
        cmd.send(&h).await,
        Err(ExplainError::Transaction(TxError::InProgress))
    );
    let all = fake.executed();
    assert_eq!(all.len(), mid, "nothing sent: {:?}", &all[before..]);
    assert_eq!(explains(&fake), 0);
}

/// Q4: inside the user's transaction PostgreSQL plans a read in a read-only savepoint, rolled
/// back to and released; the user's transaction stays open.
#[tokio::test]
async fn pg_inside_the_user_s_transaction_uses_a_read_only_savepoint() {
    let (h, fake) = session(
        FakeDriver::new(DbmsKind::Postgres)
            .tracks_transactions()
            .exec(vec![pg_settings(), pg_explain()]),
    )
    .await;
    exec(&h, "BEGIN").await;
    let cmd = explain_command(
        "SELECT 1",
        ExplainMode::Plan,
        &pg_ctx(),
        &human(OpenTx::Open),
    )
    .unwrap();
    cmd.send(&h).await.expect("a plan");
    assert_eq!(
        sent_from(&fake, "SAVEPOINT"),
        [
            "SAVEPOINT hv_explain",
            "SELECT (SELECT setting FROM pg_settings WHERE name = 'statement_timeout'), \
             (SELECT setting FROM pg_settings WHERE name = 'lock_timeout')",
            "SET LOCAL transaction_read_only = on",
            "SET LOCAL statement_timeout = 300000",
            "SET LOCAL lock_timeout = 1000",
            "EXPLAIN (FORMAT JSON, VERBOSE, SETTINGS) SELECT 1\n",
            "ROLLBACK TO SAVEPOINT hv_explain",
            "RELEASE SAVEPOINT hv_explain",
        ]
    );
    assert_eq!(
        settled(&h).await.tx.status,
        TxStatus::InTx,
        "the user's transaction"
    );
}

fn my_fake(extra: Vec<FakeExec>) -> FakeDriver {
    let mut script = vec![entry(
        "SELECT @@SESSION.lock_wait_timeout",
        Ok(row(&["50", "0"])),
    )];
    script.extend(extra);
    FakeDriver::new(DbmsKind::MySql)
        .tracks_transactions()
        .autocommit_flag(Vec::new())
        .exec(script)
}

/// M3, I-3, M7: MySQL ANALYZE: limits saved and lowered, REPEATABLE READ, a read-only
/// transaction, `ROLLBACK AND NO CHAIN NO RELEASE`, the literal values restored.
#[tokio::test]
async fn mysql_analyze_saves_lowers_and_restores_the_literal_limits() {
    let (h, fake) = session(my_fake(vec![entry("EXPLAIN", Ok(row(&[MY_TREE])))])).await;
    let cmd = explain_command(
        "SELECT * FROM t",
        ExplainMode::Analyze,
        &my_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    let plan = cmd.send(&h).await.expect("a plan");
    assert!(plan.tree().is_some(), "{plan:?}");
    assert_eq!(
        sent_from(&fake, "SELECT @@SESSION.lock_wait_timeout"),
        [
            "SELECT @@SESSION.lock_wait_timeout, @@SESSION.max_execution_time",
            "SET SESSION lock_wait_timeout = 5",
            "SET SESSION max_execution_time = 300000",
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "START TRANSACTION READ ONLY",
            "EXPLAIN ANALYZE SELECT * FROM t\n",
            "ROLLBACK AND NO CHAIN NO RELEASE",
            "SET SESSION lock_wait_timeout = 50, max_execution_time = 0",
        ]
    );
    assert_eq!(settled(&h).await.tx.status, TxStatus::Idle);
}

/// R-M5-39a: MySQL's plain EXPLAIN of DML in a read-write transaction, rolled back.
#[tokio::test]
async fn mysql_plain_explain_of_dml_uses_a_read_write_transaction_rolled_back() {
    let (h, fake) = session(my_fake(vec![entry("EXPLAIN", Ok(row(&[r#"{"query_block": {"select_id": 1, "table": {"table_name": "t", "access_type": "range"}}}"#])))])).await;
    let cmd = explain_command(
        "DELETE FROM t WHERE id = 1",
        ExplainMode::Plan,
        &my_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    assert_eq!(cmd.access(), EnvelopeAccess::ReadWrite);
    cmd.send(&h).await.expect("a plan");
    let sent = sent_from(&fake, "SELECT @@SESSION.lock_wait_timeout");
    assert!(sent.contains(&"START TRANSACTION".to_string()), "{sent:?}");
    assert!(!sent.iter().any(|s| s == "START TRANSACTION READ ONLY"));
    assert!(
        !sent
            .iter()
            .any(|s| s.starts_with("SET SESSION max_execution_time"))
    );
    assert_eq!(
        &sent[sent.len() - 2..],
        [
            "ROLLBACK AND NO CHAIN NO RELEASE",
            "SET SESSION lock_wait_timeout = 50, max_execution_time = 0"
        ]
    );
}

#[tokio::test]
async fn mysql_save_failing_sends_nothing_more_and_explain_failing_still_restores() {
    // Save fails: nothing changed, nothing restored.
    let (h, fake) = session(
        FakeDriver::new(DbmsKind::MySql)
            .tracks_transactions()
            .autocommit_flag(Vec::new())
            .exec(vec![entry(
                "SELECT @@SESSION.lock_wait_timeout",
                Err(pg_error("HY000", "no")),
            )]),
    )
    .await;
    let cmd = explain_command(
        "SELECT 1",
        ExplainMode::Plan,
        &my_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    assert!(matches!(cmd.send(&h).await, Err(ExplainError::Failed(_))));
    assert_eq!(sent_from(&fake, "SELECT @@SESSION").len(), 1);

    // The EXPLAIN fails: rolled back, the limits restored.
    let (h, fake) = session(my_fake(vec![entry(
        "EXPLAIN",
        Err(pg_error("42S02", "no table")),
    )]))
    .await;
    let cmd = explain_command(
        "SELECT * FROM t",
        ExplainMode::Plan,
        &my_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    assert!(matches!(cmd.send(&h).await, Err(ExplainError::Failed(_))));
    let sent = sent_from(&fake, "SELECT @@SESSION.lock_wait_timeout");
    assert_eq!(
        &sent[sent.len() - 2..],
        [
            "ROLLBACK AND NO CHAIN NO RELEASE",
            "SET SESSION lock_wait_timeout = 50, max_execution_time = 0"
        ]
    );
}

/// The envelope is one request: a statement submitted while it runs waits for all of it.
#[tokio::test]
async fn nothing_interleaves_with_the_envelope() {
    let mut slow = pg_explain();
    slow.delay = Duration::from_millis(200);
    let (h, fake) = session(
        FakeDriver::new(DbmsKind::Postgres)
            .tracks_transactions()
            .exec(vec![pg_settings(), slow]),
    )
    .await;
    let cmd = explain_command(
        "SELECT * FROM t",
        ExplainMode::Plan,
        &pg_ctx(),
        &human(OpenTx::None),
    )
    .unwrap();
    let h2 = h.clone();
    let explain = tokio::spawn(async move { cmd.send(&h2).await });
    eventually("the EXPLAIN sent", || explains(&fake) == 1).await;
    exec(&h, "SELECT 2").await;
    explain.await.unwrap().expect("a plan");
    let sent = sent_from(&fake, "BEGIN");
    let rollback = sent
        .iter()
        .position(|s| s == "ROLLBACK")
        .expect("rolled back");
    let other = sent.iter().position(|s| s == "SELECT 2").expect("sent");
    assert!(rollback < other, "{sent:?}");
}

/// The session's own guard: only an `EXPLAIN`, and only the shapes the engine has.
#[tokio::test]
async fn the_session_refuses_an_envelope_that_is_no_explain_or_has_no_shape_here() {
    let (h, fake) = session(FakeDriver::new(DbmsKind::Postgres).tracks_transactions()).await;
    let limits = EnvelopeLimits {
        statement_timeout_ms: 1_000,
        lock_timeout_ms: 1_000,
        max_rows: 10,
    };
    let before = fake.executed().len();
    let not_explain = ExplainEnvelope::new(
        "DELETE FROM t".into(),
        EnvelopeShape::Transaction,
        EnvelopeAccess::ReadOnly,
        false,
        false,
        limits,
    );
    let got = h.submit(Request::Explain(not_explain)).reply.await.unwrap();
    assert!(
        matches!(&got, Err(e) if matches!(e.kind, ExecErrorKind::ReadOnlyDenied(_))),
        "{got:?}"
    );
    // A read-write envelope is MySQL/MariaDB's only.
    let rw = ExplainEnvelope::new(
        "EXPLAIN SELECT 1".into(),
        EnvelopeShape::Transaction,
        EnvelopeAccess::ReadWrite,
        false,
        false,
        limits,
    );
    let got = h.submit(Request::Explain(rw)).reply.await.unwrap();
    assert!(
        matches!(&got, Err(e) if e.kind == ExecErrorKind::Tx(TxError::Unsupported)),
        "{got:?}"
    );
    assert_eq!(fake.executed().len(), before, "nothing sent");
}

/// SQLite end to end on the real driver and session: `BEGIN`, the plan, `ROLLBACK`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_explain_is_sent_through_the_real_session() {
    use common::matrix::{Console, sqlite_line};
    let line = sqlite_line();
    let console = Console::dev(&line).await;
    console
        .internal("CREATE TABLE t (id INTEGER PRIMARY KEY, a INT)")
        .await;
    console
        .internal("INSERT INTO t VALUES (1, 1), (2, 2)")
        .await;
    let ctx = ClassifyCtx::new(console.ctx, ClientFlavor::None, Expect::SingleStatement);
    let mut ctx = ctx;
    ctx.dialect.version = ctx.dialect.version.or(Some(ServerVersion::new(3, 45, 0)));
    for sql in ["SELECT * FROM t WHERE id = 1", "DELETE FROM t WHERE id = 1"] {
        let cmd = explain_command(sql, ExplainMode::Plan, &ctx, &human(OpenTx::None)).unwrap();
        assert_eq!(cmd.shape(), EnvelopeShape::Transaction);
        let plan = cmd.send(&console.s).await.expect("a plan");
        let tree = plan.tree().unwrap_or_else(|| panic!("{plan:?}"));
        assert!(
            tree.nodes()
                .iter()
                .any(|n| n.op() == "SEARCH" || n.op() == "SCAN")
        );
    }
    assert_eq!(
        console.internal("SELECT count(*) FROM t").await.as_deref(),
        Some("2"),
        "the plan of the DELETE deleted nothing"
    );
    assert_eq!(console.settled().await.tx.status, TxStatus::Idle);
    console.shutdown().await;
}
