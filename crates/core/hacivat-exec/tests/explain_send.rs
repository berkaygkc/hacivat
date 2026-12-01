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
    DenyLayer, EnvelopeAccess, EnvelopeLimits, EnvelopeSpec, ExecErrorKind, ExecOrigin,
    ExplainEnvelope, Request, SessionHandle, SessionState, TxError,
};
use hacivat_session::testing::fake_session;
use hacivat_values::{LenUnit, LogicalType, TruncatedVal, Value};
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

fn human(open: OpenTx, generation: u64) -> ExplainOptions {
    ExplainOptions::new(Actor::Human, open, generation)
}

/// The session's context generation now (M-c: the caller reads it with the context).
async fn generation(h: &SessionHandle) -> u64 {
    h.run_context().await.1.expect("a generation")
}

async fn pg_cmd(h: &SessionHandle, sql: &str, mode: ExplainMode, open: OpenTx) -> ExplainCommand {
    let g = generation(h).await;
    explain_command(sql, mode, &pg_ctx(), &human(open, g)).unwrap()
}

async fn my_cmd(h: &SessionHandle, sql: &str, mode: ExplainMode, open: OpenTx) -> ExplainCommand {
    let g = generation(h).await;
    explain_command(sql, mode, &my_ctx(), &human(open, g)).unwrap()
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
    let cmd = pg_cmd(&h, "SELECT * FROM t", ExplainMode::Analyze, OpenTx::None).await;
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
    let got = pg_cmd(&h, "SELECT 1", ExplainMode::Analyze, OpenTx::None)
        .await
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
    let got = pg_cmd(&h, "SELECT * FROM t", ExplainMode::Plan, OpenTx::None)
        .await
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
    let got = pg_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    broken(&h).await;
    assert_eq!(explains(&fake), 1);
}

#[tokio::test]
async fn a_transaction_state_that_is_not_the_caller_s_sends_nothing() {
    let (h, fake) = session(pg_fake(vec![], vec![plan_query(PG_PLAN)])).await;
    // Built for an idle session; the session is in the user's transaction (the generation is
    // read after the BEGIN, so only the transaction state disagrees).
    exec(&h, "BEGIN").await;
    let cmd = pg_cmd(&h, "SELECT 1", ExplainMode::Analyze, OpenTx::None).await;
    let before = log(&fake).len();
    assert_eq!(
        cmd.send(&h).await,
        Err(ExplainError::Transaction(TxError::InProgress))
    );
    // Built for an open transaction (a savepoint); the session is idle.
    exec(&h, "ROLLBACK").await;
    let cmd = pg_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::Open).await;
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
    pg_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::Open)
        .await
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
            delay: Duration::from_millis(300),
            ..entry(slow, Ok(row(&["0"])))
        }];
        // The slow entry is the one taken first for its prefix.
        script.extend(pg_shows());
        // I-C: a server cancel would not end anything here (`ignores_cancel`), and M-b: none
        // is sent for a step before the EXPLAIN, so only `halt()` can stop the later steps.
        let (h, fake) = session(
            FakeDriver::new(DbmsKind::Postgres)
                .tracks_transactions()
                .ignores_cancel()
                .exec(script)
                .queries(vec![plan_query(PG_PLAN)]),
        )
        .await;
        let ticket = pg_cmd(&h, "SELECT 1", ExplainMode::Analyze, OpenTx::None)
            .await
            .start(&h);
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
            fake.cancel_calls(),
            0,
            "{slow}: no server cancel before the EXPLAIN"
        );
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
    let ticket = pg_cmd(&h, "SELECT 1", ExplainMode::Analyze, OpenTx::None)
        .await
        .start(&h);
    eventually("the EXPLAIN sent", || explains(&fake) == 1).await;
    let _ = h.cancel(ticket.seq).await;
    let got = ticket.plan().await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    // M-b: the server cancel goes out for the EXPLAIN's own fetch (once overdue).
    assert!(
        fake.cancel_calls() >= 1,
        "the EXPLAIN's query was cancelled"
    );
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
    let generation = generation(&h).await;
    let opts = |g| human(OpenTx::None, g);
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
    let cmd = pg_cmd(&h, "SELECT * FROM t", ExplainMode::Plan, OpenTx::None).await;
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
    let plan = pg_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
        .send(&h)
        .await
        .expect("an answer");
    assert!(
        matches!(
            plan,
            Plan::Raw(ref r) if matches!(r.why, RawWhy::Failed(PlanError::TooManyRows { rows: 200_001 }))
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

fn envelope(
    g: u64,
    explain: &str,
    shape: EnvelopeShape,
    access: EnvelopeAccess,
    analyze: bool,
) -> Request {
    Request::Explain(ExplainEnvelope::sealed(
        exec_only::seal_for_hacivat_exec_explain(),
        EnvelopeSpec {
            explain: explain.into(),
            shape,
            access,
            analyze,
            caller_in_tx: false,
            limits: limits(),
            context_generation: g,
        },
    ))
}

#[tokio::test]
async fn the_session_refuses_smuggled_statements_and_shapes_it_never_runs() {
    let (h, fake) = session(pg_fake(vec![], vec![])).await;
    let g = generation(&h).await;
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
                g,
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
            .submit(envelope(
                g,
                if analyze {
                    "EXPLAIN ANALYZE SELECT 1"
                } else {
                    "EXPLAIN SELECT 1"
                },
                shape,
                access,
                analyze,
            ))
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
    let plan = my_cmd(&h, "SELECT * FROM t", ExplainMode::Analyze, OpenTx::None)
        .await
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
        &h,
        "DELETE FROM t WHERE id = 1",
        ExplainMode::Plan,
        OpenTx::None,
    )
    .await;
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
    let got = my_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))));
    assert_eq!(
        sent_from(&fake, "SELECT @@SESSION.lock_wait_timeout").len(),
        1
    );

    // The EXPLAIN fails: rolled back, the limits restored.
    let failing = FakeQuery {
        fail_after: Some((0, pg_error("42S02", "no table"))),
        ..plan_query(MY_JSON)
    };
    let (h, fake) = session(my_fake(vec![], vec![failing])).await;
    let got = my_cmd(&h, "SELECT * FROM t", ExplainMode::Plan, OpenTx::None)
        .await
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
    let got = my_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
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
    let got = my_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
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
    let cmd = my_cmd(&h, "SELECT * FROM t", ExplainMode::Plan, OpenTx::Open).await;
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
// Read-only sessions (I3, I-A, I-C)

const PG_CANARY: &str = "SELECT pg_catalog.txid_current_if_assigned()";

/// A read-only PostgreSQL fake: the guard's canary answers `canary`, its reset probe `t`, and
/// the settings as [`pg_shows`].
fn pg_ro_fake(canary: Option<&str>, queries: Vec<FakeQuery>) -> FakeDriver {
    pg_ro_fake_with(Vec::new(), canary, queries)
}

/// [`pg_ro_fake`] whose `first` entries are taken before the usual ones of their prefix.
fn pg_ro_fake_with(
    first: Vec<FakeExec>,
    canary: Option<&str>,
    queries: Vec<FakeQuery>,
) -> FakeDriver {
    let mut script = first;
    script.extend([
        entry(
            PG_CANARY,
            Ok(ExecSummary {
                rows: vec![vec![canary.map(str::to_string)]],
                row_count: 1,
                ..ExecSummary::default()
            }),
        ),
        entry("SELECT current_user = session_user", Ok(row(&["t"]))),
    ]);
    script.extend(pg_shows());
    FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(script)
        .queries(queries)
}

/// The I-A failure branches on a read-only session (the controller's follow-up to round 4).
#[tokio::test]
async fn read_only_limit_failures_abandon_the_guard_or_break_the_session() {
    // A limit statement fails: the guard is ended without the EXPLAIN; the session is kept.
    let failing_show = entry("SHOW statement_timeout", Err(pg_error("42501", "no")));
    let (h, fake) = ro_session(pg_ro_fake_with(
        vec![failing_show],
        None,
        vec![plan_query(PG_PLAN)],
    ))
    .await;
    let before = log(&fake).len();
    let got = pg_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
        .send(&h)
        .await;
    assert_eq!(failed_kind(&got), Some(ExecErrorKind::Db), "{got:?}");
    assert_eq!(explains(&fake), 0, "no EXPLAIN after a failed limit");
    let sent = log(&fake)[before..].to_vec();
    assert!(
        position(&sent, "SHOW statement_timeout") < position(&sent, "ROLLBACK"),
        "the guard ended: {sent:?}"
    );
    let state = settled(&h).await.state;
    assert!(!matches!(state, SessionState::Broken(_)), "kept: {state:?}");

    // The limit fails and the guard cannot end either: the session is broken.
    let (h, _fake) = ro_session(pg_ro_fake_with(
        vec![
            entry("SHOW statement_timeout", Err(pg_error("42501", "no"))),
            entry("ROLLBACK", Err(pg_error("08006", "gone"))),
        ],
        None,
        vec![plan_query(PG_PLAN)],
    ))
    .await;
    let got = pg_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    broken(&h).await;
}

/// A stop between the guard's halves (during a limit statement) ends the guard without the
/// EXPLAIN; a cancel during the EXPLAIN on a read-only session reaches the server and the
/// guard still ends.
#[tokio::test]
async fn a_cancel_on_the_read_only_path_ends_the_guard() {
    let slow_show = FakeExec {
        delay: Duration::from_millis(300),
        ..entry("SHOW lock_timeout", Ok(row(&["0"])))
    };
    let (h, fake) = ro_session(
        pg_ro_fake_with(vec![slow_show], None, vec![plan_query(PG_PLAN)]).ignores_cancel(),
    )
    .await;
    let ticket = pg_cmd(&h, "SELECT 1", ExplainMode::Analyze, OpenTx::None)
        .await
        .start(&h);
    eventually("the slow limit read sent", || {
        log(&fake).iter().any(|s| s == "SHOW lock_timeout")
    })
    .await;
    let _ = h.cancel(ticket.seq).await;
    let got = ticket.plan().await;
    assert_eq!(failed_kind(&got), Some(ExecErrorKind::Cancelled), "{got:?}");
    assert_eq!(explains(&fake), 0);
    assert_eq!(
        fake.cancel_calls(),
        0,
        "no server cancel between the halves"
    );
    assert_eq!(
        log(&fake).iter().filter(|s| *s == "ROLLBACK").count(),
        1,
        "the guard ended"
    );

    let slow = FakeQuery {
        first_delay: Duration::from_secs(30),
        ..plan_query(PG_PLAN)
    };
    let (h, fake) = ro_session(pg_ro_fake(None, vec![slow])).await;
    let ticket = pg_cmd(&h, "SELECT 1", ExplainMode::Analyze, OpenTx::None)
        .await
        .start(&h);
    eventually("the EXPLAIN sent", || explains(&fake) == 1).await;
    let _ = h.cancel(ticket.seq).await;
    let got = ticket.plan().await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    assert!(
        fake.cancel_calls() >= 1,
        "the EXPLAIN's fetch was cancelled"
    );
    let sent = log(&fake);
    assert!(
        position(&sent, "query: EXPLAIN") < sent.iter().rposition(|s| s == "ROLLBACK").unwrap_or(0),
        "the guard ended after the EXPLAIN: {sent:?}"
    );
}

fn position(sent: &[String], what: &str) -> usize {
    sent.iter()
        .position(|s| s.starts_with(what))
        .unwrap_or_else(|| panic!("`{what}` not sent: {sent:?}"))
}

/// A read-only PostgreSQL session sends the EXPLAIN through its guard: the guard's own
/// read-only transaction is the envelope (no second one); inside it, before the EXPLAIN, the
/// envelope's limits are lowered (I-A); the canary and the rollback run after it.
#[tokio::test]
async fn a_read_only_session_sends_the_explain_through_its_guard_with_the_limits() {
    for (mode, prefix) in [
        (ExplainMode::Plan, "query: EXPLAIN (FORMAT JSON"),
        (ExplainMode::Analyze, "query: EXPLAIN (ANALYZE"),
    ] {
        let (h, fake) = ro_session(pg_ro_fake(None, vec![plan_query(PG_PLAN)])).await;
        let before = log(&fake).len();
        let plan = pg_cmd(&h, "SELECT * FROM t", mode, OpenTx::None)
            .await
            .send(&h)
            .await
            .unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert!(plan.tree().is_some(), "{plan:?}");
        let sent = log(&fake)[before..].to_vec();
        assert!(
            !sent.iter().any(|s| s == PG_BEGIN),
            "no envelope of ours: {sent:?}"
        );
        let begins = sent.iter().filter(|s| s.starts_with("BEGIN")).count();
        assert_eq!(
            begins, 1,
            "one read-only transaction, the guard's: {sent:?}"
        );
        let begin = position(&sent, "BEGIN");
        let show = position(&sent, "SHOW statement_timeout");
        let limit = position(&sent, "SET LOCAL statement_timeout = 300000");
        let lock = position(&sent, "SET LOCAL lock_timeout = 1000");
        let explain = position(&sent, prefix);
        let canary = position(&sent, PG_CANARY);
        let rollback = position(&sent, "ROLLBACK");
        assert!(
            begin < show && show < limit && limit < lock && lock < explain,
            "the limits inside the guard's transaction, before the EXPLAIN: {sent:?}"
        );
        assert!(explain < canary && canary < rollback, "{sent:?}");
    }
}

/// The guard's own refusals reach the caller through the envelope: a function no rollback
/// undoes is `ReadOnlyDenied(Function)`, nothing of the EXPLAIN sent.
#[tokio::test]
async fn the_read_only_guard_refuses_through_the_envelope() {
    let (h, fake) = ro_session(pg_ro_fake(None, vec![plan_query(PG_PLAN)])).await;
    let got = h
        .submit(envelope(
            generation(&h).await,
            "EXPLAIN SELECT pg_logical_emit_message(true, 'p', 'x')",
            EnvelopeShape::Transaction,
            EnvelopeAccess::ReadOnly,
            false,
        ))
        .reply
        .await
        .unwrap();
    assert!(
        matches!(&got, Err(e) if e.kind == ExecErrorKind::ReadOnlyDenied(DenyLayer::Function)),
        "{got:?}"
    );
    assert_eq!(explains(&fake), 0);
    // A read-write envelope is never run on a read-only session.
    let got = h
        .submit(envelope(
            generation(&h).await,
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

/// A canary that shows a transaction id (the EXPLAIN wrote) is an enforcement gap: the
/// session is broken.
#[tokio::test]
async fn a_canary_gap_after_the_explain_breaks_the_read_only_session() {
    let (h, _fake) = ro_session(pg_ro_fake(Some("731"), vec![plan_query(PG_PLAN)])).await;
    let got = pg_cmd(&h, "SELECT * FROM t", ExplainMode::Analyze, OpenTx::None)
        .await
        .send(&h)
        .await;
    assert!(
        matches!(&got, Err(ExplainError::Failed(e)) if matches!(e.kind, ExecErrorKind::EnforcementGap(_))),
        "{got:?}"
    );
    broken(&h).await;
}

/// A read-only MySQL session: the guard's transaction, the lowered `lock_wait_timeout` inside
/// it (undone by the guard's reset and replay, not by a restore of ours), the prepared EXPLAIN.
#[tokio::test]
async fn a_read_only_mysql_session_lowers_the_lock_wait_inside_the_guard() {
    let fake = FakeDriver::new(DbmsKind::MySql)
        .tracks_transactions()
        .autocommit_flag(Vec::new())
        .exec(vec![entry(
            "SELECT @@SESSION.lock_wait_timeout",
            Ok(row(&["50"])),
        )])
        .queries(vec![plan_query(MY_JSON)]);
    let (h, fake) = ro_session(fake).await;
    let before = (log(&fake).len(), fake.reset_calls());
    let plan = my_cmd(&h, "SELECT * FROM t", ExplainMode::Plan, OpenTx::None)
        .await
        .send(&h)
        .await
        .expect("a plan");
    assert!(plan.tree().is_some(), "{plan:?}");
    let sent = log(&fake)[before.0..].to_vec();
    let lowered = position(&sent, "SET SESSION lock_wait_timeout = 5");
    let explain = position(&sent, "query: EXPLAIN FORMAT=JSON");
    assert!(lowered < explain, "{sent:?}");
    assert!(
        !sent
            .iter()
            .any(|s| s == "SET SESSION lock_wait_timeout = 50"),
        "the guard's reset restores, not a statement of ours: {sent:?}"
    );
    assert!(
        fake.reset_calls() > before.1,
        "the guard reset the connection"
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
        let g = generation(&console.s).await;
        let cmd = explain_command(sql, ExplainMode::Plan, &ctx, &human(OpenTx::None, g)).unwrap();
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

// ---------------------------------------------------------------------------------------------
// Fix round 4: the answer's shape (M-a, M-d), the ANALYZE text (I-B), the seal (M-e)

/// M-a: an answer with a second result set (more than the one statement checked ran) fails
/// and breaks the session.
#[tokio::test]
async fn a_second_result_set_fails_and_breaks_the_session() {
    let mut two = plan_query(PG_PLAN);
    let set = two.sets[0].clone();
    two.sets.push(set);
    let (h, _fake) = session(pg_fake(vec![], vec![two])).await;
    let got = pg_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
        .send(&h)
        .await;
    assert!(matches!(got, Err(ExplainError::Failed(_))), "{got:?}");
    broken(&h).await;
}

/// M-d: a cut cell is `TooLarge` (bytes), a cut row count `TooManyRows`.
#[tokio::test]
async fn a_cut_cell_and_a_cut_row_count_are_told_apart() {
    let cut = FakeQuery {
        sets: vec![FakeResultSet {
            columns: vec![(
                "QUERY PLAN",
                LogicalType::Text {
                    max_chars: None,
                    fixed: false,
                },
            )],
            rows: FakeRows::Literal(vec![vec![Value::Truncated(Box::new(TruncatedVal {
                prefix: Value::Text("[{".into()),
                total_len: Some(60 << 20),
                unit: LenUnit::Bytes,
            }))]]),
        }],
        ..plan_query(PG_PLAN)
    };
    let (h, _fake) = session(pg_fake(vec![], vec![cut])).await;
    let plan = pg_cmd(&h, "SELECT 1", ExplainMode::Plan, OpenTx::None)
        .await
        .send(&h)
        .await
        .expect("an answer");
    assert!(
        matches!(&plan, Plan::Raw(r) if matches!(r.why, RawWhy::Failed(PlanError::TooLarge { .. }))),
        "{plan:?}"
    );
}

/// I-B, through the session: an ANALYZE in the text that the envelope does not declare (or
/// the reverse) is refused before anything is sent.
#[tokio::test]
async fn an_undeclared_analyze_is_refused_by_the_session() {
    let (h, fake) = session(pg_fake(vec![], vec![plan_query(PG_PLAN)])).await;
    let before = log(&fake).len();
    for (text, analyze) in [
        ("EXPLAIN (ANALYZE, FORMAT JSON) SELECT 1", false),
        ("EXPLAIN (ANALYZE true) SELECT 1", false),
        ("EXPLAIN ANALYZE VERBOSE SELECT 1", false),
        ("EXPLAIN (FORMAT JSON) SELECT 1", true),
    ] {
        let got = h
            .submit(envelope(
                generation(&h).await,
                text,
                EnvelopeShape::Transaction,
                EnvelopeAccess::ReadOnly,
                analyze,
            ))
            .reply
            .await
            .unwrap();
        assert!(
            matches!(&got, Err(e) if e.kind == ExecErrorKind::ReadOnlyDenied(DenyLayer::Input)),
            "`{text}` analyze={analyze}: {got:?}"
        );
    }
    let sent: Vec<String> = log(&fake)[before..]
        .iter()
        .filter(|s| !s.starts_with("SELECT pg_catalog.current_setting"))
        .cloned()
        .collect();
    assert!(
        !sent
            .iter()
            .any(|s| s.starts_with("BEGIN") || s.starts_with("query:")),
        "{sent:?}"
    );
}

/// M-e: the seal is taken only by `hacivat-exec`'s explain module (and its own tests), in
/// `crates/`, `xtask/` and `fuzz/`.
#[test]
fn the_seal_is_taken_only_by_the_explain_module() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut stack = vec![root.join("crates"), root.join("xtask"), root.join("fuzz")];
    let mut callers = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            if path.is_dir() {
                if name != "target" && !name.starts_with('.') {
                    stack.push(path);
                }
            } else if name.ends_with(".rs")
                && std::fs::read_to_string(&path)
                    .is_ok_and(|text| text.contains("seal_for_hacivat_exec_explain"))
            {
                callers.push(path);
            }
        }
    }
    let allowed = |p: &std::path::Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        s.ends_with("hacivat-session/src/session/envelope.rs")
            || s.ends_with("hacivat-exec/src/explain/command.rs")
            || s.contains("crates/core/hacivat-exec/tests/")
    };
    let strays: Vec<_> = callers.iter().filter(|p| !allowed(p)).collect();
    assert!(
        strays.is_empty(),
        "the seal is taken outside the explain module: {strays:?}"
    );
    assert!(
        callers.iter().any(|p| p
            .to_string_lossy()
            .replace('\\', "/")
            .ends_with("hacivat-exec/src/explain/command.rs")),
        "{callers:?}"
    );
}
