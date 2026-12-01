//! M5 Task 47a fix rounds 2–3 (I-1; R-M5-39a; Q4; I1–I5; M1–M5): `ExplainCommand::send` over
//! the session's one atomic `Request::Explain`, on a fake driver: the statements each envelope
//! sends, in order, nothing interleaved, the `EXPLAIN` itself one prepared typed query; each
//! failure point (Open fails, the EXPLAIN errs, Close fails, Restore fails, `START` fails after
//! `SET TRANSACTION`, the transaction state is not the caller's, the context moved); a cancel
//! or stop before every step; the read-only session's guard path; the session's own refusals
//! (a smuggled statement, shapes it never runs). SQLite runs end to end on the real driver.

mod common;

use std::time::Duration;

use common::{eventually, pg_error, pg18, profile_of, settled};
use hacivat_driver::fake::{
    FakeCall, FakeDriver, FakeExec, FakeQuery, FakeResultSet, FakeRows, FakeTypedCall,
};
use hacivat_driver::{Driver as _, ExecOpts, ExecSummary, Protocol, TxStatus};
use hacivat_exec::explain::{
    Actor, EnvelopeShape, ExplainCommand, ExplainError, ExplainMode, ExplainOptions, OpenTx, Plan,
    PlanError, RawWhy, explain_command,
};
use hacivat_exec::{ClassifyCtx, Expect};
use hacivat_proto::DbmsKind;
use hacivat_session::session::envelope::exec_only;
use hacivat_session::session::{
    EnvelopeAccess, EnvelopeLimits, EnvelopeSpec, ExecErrorKind, ExecOrigin, ExplainEnvelope,
    Request, SessionHandle, SessionState, TxError,
};
use hacivat_session::testing::fake_session;
use hacivat_values::{LogicalType, Value};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};

const PG_PLAN: &str =
    r#"[{"Plan": {"Node Type": "Seq Scan", "Relation Name": "t", "Total Cost": 1.5}}]"#;
const MY_TREE: &str =
    "-> Table scan on t  (cost=0.55 rows=3) (actual time=0.01..0.02 rows=3 loops=1)";
const MY_JSON: &str =
    r#"{"query_block": {"select_id": 1, "table": {"table_name": "t", "access_type": "range"}}}"#;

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

/// The typed `EXPLAIN`'s answer: one text cell.
fn plan_query(text: &'static str) -> FakeQuery {
    FakeQuery {
        prefix: "EXPLAIN",
        sets: vec![FakeResultSet {
            columns: vec![(
                "QUERY PLAN",
                LogicalType::Text {
                    max_chars: None,
                    fixed: false,
                },
            )],
            rows: FakeRows::Literal(vec![vec![Value::Text(text.into())]]),
        }],
        ..FakeQuery::default()
    }
}

/// PostgreSQL's settings, as `SHOW` prints them: `statement_timeout` none, `lock_timeout` 1 s.
fn pg_shows() -> Vec<FakeExec> {
    vec![
        entry("SHOW statement_timeout", Ok(row(&["0"]))),
        entry("SHOW lock_timeout", Ok(row(&["1s"]))),
    ]
}

fn pg_fake(extra: Vec<FakeExec>, queries: Vec<FakeQuery>) -> FakeDriver {
    let mut script = pg_shows();
    script.extend(extra);
    FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(script)
        .queries(queries)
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

fn pg_cmd(sql: &str, mode: ExplainMode, open: OpenTx) -> ExplainCommand {
    explain_command(sql, mode, &pg_ctx(), &human(open)).unwrap()
}

fn my_cmd(sql: &str, mode: ExplainMode, open: OpenTx) -> ExplainCommand {
    explain_command(sql, mode, &my_ctx(), &human(open)).unwrap()
}

async fn session(fake: FakeDriver) -> (SessionHandle, std::sync::Arc<FakeDriver>) {
    let engine = fake.descriptor().kind;
    fake_session(tokio::runtime::Handle::current(), fake, profile_of(engine)).await
}

async fn ro_session(fake: FakeDriver) -> (SessionHandle, std::sync::Arc<FakeDriver>) {
    let engine = fake.descriptor().kind;
    let profile = hacivat_session::profile::Profile {
        read_only: true,
        ..profile_of(engine)
    };
    fake_session(tokio::runtime::Handle::current(), fake, profile).await
}

/// Every statement and typed query sent, in order (`query: …` for the typed ones).
fn log(fake: &FakeDriver) -> Vec<String> {
    fake.call_log()
        .into_iter()
        .filter_map(|c| match c {
            FakeCall::Statement(s) => Some(s),
            FakeCall::Typed(FakeTypedCall::Query(s)) => Some(format!("query: {s}")),
            _ => None,
        })
        .collect()
}

/// [`log`] from the first entry starting with `from`.
fn sent_from(fake: &FakeDriver, from: &str) -> Vec<String> {
    let all = log(fake);
    let at = all
        .iter()
        .position(|s| s.starts_with(from))
        .unwrap_or_else(|| panic!("`{from}` never sent: {all:?}"));
    all[at..].to_vec()
}

fn explains(fake: &FakeDriver) -> usize {
    log(fake)
        .iter()
        .filter(|s| s.starts_with("query: EXPLAIN"))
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

fn failed_kind(got: &Result<Plan, ExplainError>) -> Option<ExecErrorKind> {
    match got {
        Err(ExplainError::Failed(e)) => Some(e.kind.clone()),
        _ => None,
    }
}

async fn broken(h: &SessionHandle) {
    eventually("the session broken", || {
        matches!(h.state().borrow().state, SessionState::Broken(_))
    })
    .await;
}

const PG_BEGIN: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY NOT DEFERRABLE";

// ---------------------------------------------------------------------------------------------
// PostgreSQL

#[tokio::test]
async fn pg_analyze_runs_in_a_read_only_transaction_with_lowered_limits_and_is_rolled_back() {
    let (h, fake) = session(pg_fake(vec![], vec![plan_query(PG_PLAN)])).await;
    let cmd = pg_cmd("SELECT * FROM t", ExplainMode::Analyze, OpenTx::None);
    assert_eq!(cmd.shape(), EnvelopeShape::Transaction);
    let plan = cmd.send(&h).await.expect("a plan");
    assert!(matches!(plan, Plan::Tree(_)), "{plan:?}");
    assert_eq!(
        sent_from(&fake, "BEGIN"),
        [
            PG_BEGIN,
            "SHOW statement_timeout",
            "SHOW lock_timeout",
            // M1: none set, so ours (5 min); the session's 1 s is lower than our 5 s, so kept.
            "SET LOCAL statement_timeout = 300000",
            "SET LOCAL lock_timeout = 1000",
            // I4: one prepared statement, the typed path.
            "query: EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON, VERBOSE) SELECT * FROM t\n",
            "ROLLBACK",
        ]
    );
    assert_eq!(settled(&h).await.tx.status, TxStatus::Idle);
}

#[tokio::test]
async fn pg_open_failing_sends_nothing_more() {
    let (h, fake) = session(pg_fake(
        vec![entry("BEGIN ISOLATION", Err(pg_error("25001", "no")))],
        vec![plan_query(PG_PLAN)],
    ))
    .await;
    let got = pg_cmd("SELECT 1", ExplainMode::Analyze, OpenTx::None)
        .send(&h)
        .await;
    assert_eq!(failed_kind(&got), Some(ExecErrorKind::Db), "{got:?}");
    assert_eq!(sent_from(&fake, "BEGIN"), [PG_BEGIN]);
    assert_eq!(explains(&fake), 0);
}

#[tokio::test]
async fn pg_explain_failing_is_still_rolled_back_and_the_session_stays_usable() {
    let failing = FakeQuery {
        fail_after: Some((0, pg_error("42P01", "relation \"t\" does not exist"))),
        ..plan_query(PG_PLAN)
    };
    let (h, fake) = session(pg_fake(vec![], vec![failing])).await;
    let got = pg_cmd("SELECT * FROM t", ExplainMode::Plan, OpenTx::None)
        .send(&h)
        .await;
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
    let (h, fake) = session(pg_fake(
        vec![entry("ROLLBACK", Err(pg_error("08006", "gone")))],
        vec![plan_query(PG_PLAN)],
    ))
    .await;
    let got = pg_cmd("SELECT 1", ExplainMode::Plan, OpenTx::None)
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    broken(&h).await;
    assert_eq!(explains(&fake), 1);
}

#[tokio::test]
async fn a_transaction_state_that_is_not_the_caller_s_sends_nothing() {
    let (h, fake) = session(pg_fake(vec![], vec![plan_query(PG_PLAN)])).await;
    // Built for an idle session; the session is in the user's transaction.
    let cmd = pg_cmd("SELECT 1", ExplainMode::Analyze, OpenTx::None);
    exec(&h, "BEGIN").await;
    let before = log(&fake).len();
    assert_eq!(
        cmd.send(&h).await,
        Err(ExplainError::Transaction(TxError::InProgress))
    );
    // Built for an open transaction (a savepoint); the session is idle.
    exec(&h, "ROLLBACK").await;
    let cmd = pg_cmd("SELECT 1", ExplainMode::Plan, OpenTx::Open);
    assert_eq!(cmd.shape(), EnvelopeShape::Savepoint);
    let mid = log(&fake).len();
    assert_eq!(
        cmd.send(&h).await,
        Err(ExplainError::Transaction(TxError::InProgress))
    );
    assert_eq!(
        log(&fake).len(),
        mid,
        "nothing sent: {:?}",
        &log(&fake)[before..]
    );
    assert_eq!(explains(&fake), 0);
}

/// Q4, M2: inside the user's transaction PostgreSQL plans a read in a savepoint made read-only
/// first, its settings read by `SHOW` (no snapshot), rolled back to and released; the user's
/// transaction stays open.
#[tokio::test]
async fn pg_inside_the_user_s_transaction_uses_a_read_only_savepoint() {
    let (h, fake) = session(pg_fake(vec![], vec![plan_query(PG_PLAN)])).await;
    exec(&h, "BEGIN").await;
    pg_cmd("SELECT 1", ExplainMode::Plan, OpenTx::Open)
        .send(&h)
        .await
        .expect("a plan");
    assert_eq!(
        sent_from(&fake, "SAVEPOINT"),
        [
            "SAVEPOINT hv_explain",
            "SET LOCAL transaction_read_only = on",
            "SHOW statement_timeout",
            "SHOW lock_timeout",
            "SET LOCAL statement_timeout = 300000",
            "SET LOCAL lock_timeout = 1000",
            "query: EXPLAIN (FORMAT JSON, VERBOSE, SETTINGS) SELECT 1\n",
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

/// I2: a cancel during any step before the EXPLAIN skips the rest (no EXPLAIN), still rolls
/// back, and answers `Cancelled`; so does one during the EXPLAIN.
#[tokio::test]
async fn a_cancel_before_or_during_the_explain_skips_to_the_rollback() {
    for slow in [
        "SHOW statement_timeout",
        "SHOW lock_timeout",
        "SET LOCAL statement_timeout",
        "SET LOCAL lock_timeout",
    ] {
        let mut script = vec![FakeExec {
            delay: Duration::from_secs(30),
            ..entry(slow, Ok(row(&["0"])))
        }];
        // The slow entry is the one taken first for its prefix.
        script.extend(pg_shows());
        let (h, fake) = session(
            FakeDriver::new(DbmsKind::Postgres)
                .tracks_transactions()
                .exec(script)
                .queries(vec![plan_query(PG_PLAN)]),
        )
        .await;
        let ticket = pg_cmd("SELECT 1", ExplainMode::Analyze, OpenTx::None).start(&h);
        eventually("the slow step sent", || {
            log(&fake).iter().any(|s| s.starts_with(slow))
        })
        .await;
        let _ = h.cancel(ticket.seq).await;
        let got = ticket.plan().await;
        assert_eq!(
            failed_kind(&got),
            Some(ExecErrorKind::Cancelled),
            "{slow}: {got:?}"
        );
        assert_eq!(explains(&fake), 0, "{slow}: no EXPLAIN after a stop");
        assert_eq!(
            log(&fake).last().map(String::as_str),
            Some("ROLLBACK"),
            "{slow}"
        );
        assert_eq!(settled(&h).await.tx.status, TxStatus::Idle, "{slow}");
    }
    // During the EXPLAIN itself.
    let slow = FakeQuery {
        first_delay: Duration::from_secs(30),
        ..plan_query(PG_PLAN)
    };
    let (h, fake) = session(pg_fake(vec![], vec![slow])).await;
    let ticket = pg_cmd("SELECT 1", ExplainMode::Analyze, OpenTx::None).start(&h);
    eventually("the EXPLAIN sent", || explains(&fake) == 1).await;
    let _ = h.cancel(ticket.seq).await;
    let got = ticket.plan().await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    assert_eq!(log(&fake).last().map(String::as_str), Some("ROLLBACK"));
}

/// I5: a context that moved since the classification refuses the EXPLAIN, nothing sent.
#[tokio::test]
async fn a_context_that_moved_since_classification_is_refused() {
    let (h, fake) = session(pg_fake(
        vec![],
        vec![plan_query(PG_PLAN), plan_query(PG_PLAN)],
    ))
    .await;
    let (_, generation) = h.run_context().await;
    let generation = generation.expect("a generation");
    let opts = |g| ExplainOptions {
        context_generation: Some(g),
        ..human(OpenTx::None)
    };
    let moved = explain_command(
        "SELECT 1",
        ExplainMode::Plan,
        &pg_ctx(),
        &opts(generation + 1),
    )
    .unwrap();
    let got = moved.send(&h).await;
    assert_eq!(
        failed_kind(&got),
        Some(ExecErrorKind::ContextChanged),
        "{got:?}"
    );
    assert_eq!(explains(&fake), 0);
    let current =
        explain_command("SELECT 1", ExplainMode::Plan, &pg_ctx(), &opts(generation)).unwrap();
    current.send(&h).await.expect("the same context: sent");
}

/// The envelope is one request: a statement submitted while it runs waits for all of it.
#[tokio::test]
async fn nothing_interleaves_with_the_envelope() {
    let slow = FakeQuery {
        first_delay: Duration::from_millis(200),
        ..plan_query(PG_PLAN)
    };
    let (h, fake) = session(pg_fake(vec![], vec![slow])).await;
    let cmd = pg_cmd("SELECT * FROM t", ExplainMode::Plan, OpenTx::None);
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

/// M8: a cell over the cap is never read: the plan is raw, `TooLarge`.
#[tokio::test]
async fn an_answer_over_the_caps_is_shown_raw_never_read() {
    let big = FakeQuery {
        sets: vec![FakeResultSet {
            columns: vec![(
                "QUERY PLAN",
                LogicalType::Text {
                    max_chars: None,
                    fixed: false,
                },
            )],
            rows: FakeRows::Generated {
                count: 200_001,
                cell: |_, _| Value::Text("x".into()),
            },
        }],
        ..plan_query(PG_PLAN)
    };
    let (h, _fake) = session(pg_fake(vec![], vec![big])).await;
    let plan = pg_cmd("SELECT 1", ExplainMode::Plan, OpenTx::None)
        .send(&h)
        .await
        .expect("an answer");
    assert!(
        matches!(
            plan,
            Plan::Raw(ref r) if matches!(r.why, RawWhy::Failed(PlanError::TooLarge { .. }))
        ),
        "{:?}",
        plan.tree().map(|t| t.len())
    );
}

// ---------------------------------------------------------------------------------------------
// The session's own refusals (I4)

fn limits() -> EnvelopeLimits {
    EnvelopeLimits {
        statement_timeout_ms: 1_000,
        lock_timeout_ms: 1_000,
        max_rows: 10,
        max_cell_bytes: 1 << 20,
    }
}

fn envelope(explain: &str, shape: EnvelopeShape, access: EnvelopeAccess, analyze: bool) -> Request {
    Request::Explain(ExplainEnvelope::sealed(
        exec_only::seal_for_hacivat_exec_explain(),
        EnvelopeSpec {
            explain: explain.into(),
            shape,
            access,
            analyze,
            caller_in_tx: false,
            limits: limits(),
            context_generation: None,
        },
    ))
}

#[tokio::test]
async fn the_session_refuses_smuggled_statements_and_shapes_it_never_runs() {
    let (h, fake) = session(pg_fake(vec![], vec![])).await;
    let before = log(&fake).len();
    for (text, layer) in [
        ("DELETE FROM t", "not an EXPLAIN"),
        (
            "EXPLAIN SELECT 1; COMMIT; DELETE FROM t",
            "smuggled statements",
        ),
        ("EXPLAIN SELECT 1; DELETE FROM t;", "smuggled statement"),
        (
            "EXPLAIN SELECT 'x\\'; DELETE FROM t; --'",
            "a reading with a second statement",
        ),
    ] {
        let got = h
            .submit(envelope(
                text,
                EnvelopeShape::Transaction,
                EnvelopeAccess::ReadOnly,
                false,
            ))
            .reply
            .await
            .unwrap();
        assert!(
            matches!(&got, Err(e) if matches!(e.kind, ExecErrorKind::ReadOnlyDenied(_))),
            "{layer}: {got:?}"
        );
    }
    for (shape, access, analyze, why) in [
        (
            EnvelopeShape::Transaction,
            EnvelopeAccess::ReadWrite,
            false,
            "read-write off MySQL",
        ),
        (
            EnvelopeShape::Bare,
            EnvelopeAccess::ReadOnly,
            true,
            "ANALYZE bare",
        ),
        (
            EnvelopeShape::Transaction,
            EnvelopeAccess::ReadWrite,
            true,
            "ANALYZE read-write",
        ),
    ] {
        let got = h
            .submit(envelope("EXPLAIN SELECT 1", shape, access, analyze))
            .reply
            .await
            .unwrap();
        assert!(
            matches!(&got, Err(e) if e.kind == ExecErrorKind::Tx(TxError::Unsupported)),
            "{why}: {got:?}"
        );
    }
    assert_eq!(log(&fake).len(), before, "nothing sent");
}

// ---------------------------------------------------------------------------------------------
// MySQL

fn my_fake(extra: Vec<FakeExec>, queries: Vec<FakeQuery>) -> FakeDriver {
    let mut script = vec![
        entry(
            "SELECT @@SESSION.lock_wait_timeout, @@SESSION.max_execution_time",
            Ok(row(&["50", "0"])),
        ),
        entry("SELECT @@SESSION.lock_wait_timeout", Ok(row(&["50"]))),
    ];
    script.extend(extra);
    FakeDriver::new(DbmsKind::MySql)
        .tracks_transactions()
        .autocommit_flag(Vec::new())
        .exec(script)
        .queries(queries)
}

/// M3 (fix round 2), I-3, M7: MySQL ANALYZE: limits saved and lowered, REPEATABLE READ, a
/// read-only transaction, `ROLLBACK AND NO CHAIN NO RELEASE`, the literal values restored.
#[tokio::test]
async fn mysql_analyze_saves_lowers_and_restores_the_literal_limits() {
    let mut tree = plan_query(MY_TREE);
    tree.prefix = "EXPLAIN ANALYZE";
    let (h, fake) = session(my_fake(vec![], vec![tree])).await;
    let plan = my_cmd("SELECT * FROM t", ExplainMode::Analyze, OpenTx::None)
        .send(&h)
        .await
        .expect("a plan");
    assert!(plan.tree().is_some(), "{plan:?}");
    assert_eq!(
        sent_from(&fake, "SELECT @@SESSION.lock_wait_timeout"),
        [
            "SELECT @@SESSION.lock_wait_timeout, @@SESSION.max_execution_time",
            "SET SESSION lock_wait_timeout = 5",
            "SET SESSION max_execution_time = 300000",
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "START TRANSACTION READ ONLY",
            "query: EXPLAIN ANALYZE SELECT * FROM t\n",
            "ROLLBACK AND NO CHAIN NO RELEASE",
            "SET SESSION lock_wait_timeout = 50, max_execution_time = 0",
        ]
    );
    assert_eq!(settled(&h).await.tx.status, TxStatus::Idle);
}

/// R-M5-39a: MySQL's plain EXPLAIN of DML in a read-write transaction, rolled back.
#[tokio::test]
async fn mysql_plain_explain_of_dml_uses_a_read_write_transaction_rolled_back() {
    let (h, fake) = session(my_fake(vec![], vec![plan_query(MY_JSON)])).await;
    let cmd = my_cmd(
        "DELETE FROM t WHERE id = 1",
        ExplainMode::Plan,
        OpenTx::None,
    );
    assert_eq!(cmd.access(), EnvelopeAccess::ReadWrite);
    cmd.send(&h).await.expect("a plan");
    assert_eq!(
        sent_from(&fake, "SELECT @@SESSION.lock_wait_timeout"),
        [
            "SELECT @@SESSION.lock_wait_timeout",
            "SET SESSION lock_wait_timeout = 5",
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "START TRANSACTION",
            "query: EXPLAIN FORMAT=JSON DELETE FROM t WHERE id = 1\n",
            "ROLLBACK AND NO CHAIN NO RELEASE",
            "SET SESSION lock_wait_timeout = 50",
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
    let got = my_cmd("SELECT 1", ExplainMode::Plan, OpenTx::None)
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))));
    assert_eq!(sent_from(&fake, "SELECT @@SESSION").len(), 1);

    // The EXPLAIN fails: rolled back, the limits restored.
    let failing = FakeQuery {
        fail_after: Some((0, pg_error("42S02", "no table"))),
        ..plan_query(MY_JSON)
    };
    let (h, fake) = session(my_fake(vec![], vec![failing])).await;
    let got = my_cmd("SELECT * FROM t", ExplainMode::Plan, OpenTx::None)
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))));
    let sent = sent_from(&fake, "SELECT @@SESSION.lock_wait_timeout");
    assert_eq!(
        &sent[sent.len() - 2..],
        [
            "ROLLBACK AND NO CHAIN NO RELEASE",
            "SET SESSION lock_wait_timeout = 50"
        ]
    );
}

/// I1: a Restore that fails twice breaks the session (the next request reconnects).
#[tokio::test]
async fn mysql_restore_failing_breaks_the_session() {
    let failing = || {
        entry(
            "SET SESSION lock_wait_timeout = 50",
            Err(pg_error("HY000", "no")),
        )
    };
    let (h, _fake) = session(my_fake(
        vec![failing(), failing()],
        vec![plan_query(MY_JSON)],
    ))
    .await;
    let got = my_cmd("SELECT 1", ExplainMode::Plan, OpenTx::None)
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    broken(&h).await;
}

/// M1: `START TRANSACTION` failing after `SET TRANSACTION ISOLATION LEVEL` was taken breaks the
/// session (the isolation would otherwise apply to the user's next transaction).
#[tokio::test]
async fn mysql_start_failing_after_set_transaction_breaks_the_session() {
    let (h, fake) = session(my_fake(
        vec![entry("START TRANSACTION", Err(pg_error("HY000", "no")))],
        vec![plan_query(MY_JSON)],
    ))
    .await;
    let got = my_cmd("SELECT 1", ExplainMode::Plan, OpenTx::None)
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    assert_eq!(explains(&fake), 0);
    broken(&h).await;
}

/// M3: inside the user's transaction MySQL sends the bare EXPLAIN with a lowered
/// `lock_wait_timeout`, restored; the user's transaction stays open.
#[tokio::test]
async fn mysql_bare_explain_in_the_user_s_transaction_lowers_the_lock_wait() {
    let (h, fake) = session(my_fake(vec![], vec![plan_query(MY_JSON)])).await;
    exec(&h, "START TRANSACTION").await;
    let cmd = my_cmd("SELECT * FROM t", ExplainMode::Plan, OpenTx::Open);
    assert_eq!(cmd.shape(), EnvelopeShape::Bare);
    cmd.send(&h).await.expect("a plan");
    assert_eq!(
        sent_from(&fake, "SELECT @@SESSION.lock_wait_timeout"),
        [
            "SELECT @@SESSION.lock_wait_timeout",
            "SET SESSION lock_wait_timeout = 5",
            "query: EXPLAIN FORMAT=JSON SELECT * FROM t\n",
            "SET SESSION lock_wait_timeout = 50",
        ]
    );
    assert_eq!(settled(&h).await.tx.status, TxStatus::InTx);
}

// ---------------------------------------------------------------------------------------------
// Read-only sessions (I3)

/// A read-only PostgreSQL session sends the EXPLAIN through its guard: the guard's own
/// read-only transaction is the envelope (no second one), its canary and reset run.
#[tokio::test]
async fn a_read_only_session_sends_the_explain_through_its_guard() {
    let canary = entry(
        "SELECT pg_catalog.txid_current_if_assigned()",
        Ok(ExecSummary {
            rows: vec![vec![None]],
            row_count: 1,
            ..ExecSummary::default()
        }),
    );
    let fake = FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(vec![
            canary,
            entry("SELECT current_user = session_user", Ok(row(&["t"]))),
        ])
        .queries(vec![plan_query(PG_PLAN)]);
    let (h, fake) = ro_session(fake).await;
    let before = log(&fake).len();
    let plan = pg_cmd("SELECT * FROM t", ExplainMode::Plan, OpenTx::None)
        .send(&h)
        .await
        .expect("a plan");
    assert!(plan.tree().is_some(), "{plan:?}");
    let sent = log(&fake)[before..].to_vec();
    assert!(
        !sent.iter().any(|s| s == PG_BEGIN),
        "no envelope of ours: {sent:?}"
    );
    assert!(!sent.iter().any(|s| s.starts_with("SHOW ")), "{sent:?}");
    let begins = sent.iter().filter(|s| s.starts_with("BEGIN")).count();
    assert_eq!(
        begins, 1,
        "one read-only transaction, the guard's: {sent:?}"
    );
    let explain = sent
        .iter()
        .position(|s| s.starts_with("query: EXPLAIN"))
        .expect("the EXPLAIN");
    let rollback = sent
        .iter()
        .position(|s| s == "ROLLBACK")
        .expect("rolled back");
    assert!(explain < rollback, "{sent:?}");
    assert!(
        sent.iter()
            .any(|s| s.starts_with("SELECT pg_catalog.txid_current_if_assigned()")),
        "the canary: {sent:?}"
    );
    // A read-write envelope is never run on a read-only session.
    let got = h
        .submit(envelope(
            "EXPLAIN FORMAT=JSON DELETE FROM t",
            EnvelopeShape::Transaction,
            EnvelopeAccess::ReadWrite,
            false,
        ))
        .reply
        .await
        .unwrap();
    assert!(
        matches!(&got, Err(e) if e.kind == ExecErrorKind::Tx(TxError::Unsupported)),
        "{got:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// SQLite, real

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
    let mut ctx = ClassifyCtx::new(console.ctx, ClientFlavor::None, Expect::SingleStatement);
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
