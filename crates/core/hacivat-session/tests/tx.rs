//! M2b Task 7: transaction state and modes (HV-SESS-03, HV-EXEC-09/-10, B22, Q14).

mod common;

use common::*;
use hacivat_driver::TxStatus;
use hacivat_driver::fake::FakeDriver;
use hacivat_proto::{AccessLabel, DbmsKind, EnvTag};
use hacivat_session::profile::Profile;
use hacivat_session::session::{
    ExecErrorKind, ExecOrigin, IsolationLevel, Request, TxCommand, TxError, TxMode, begin_sql,
    default_mode,
};

#[tokio::test]
async fn tx_state_follows_protocol_status() {
    let (h, _) = session(fake_pg().exec(vec![
        tx("BEGIN", TxStatus::InTx),
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
    ]))
    .await;
    run(&h, "BEGIN").await.unwrap();
    assert_eq!(snap(&h).tx.status, TxStatus::InTx);
    assert!(snap(&h).tx.since.is_some());
    let _ = run(&h, "SELECT 1/0").await;
    assert_eq!(snap(&h).tx.status, TxStatus::Failed);
}

#[tokio::test]
async fn manual_mode_begins_before_next_statement() {
    let (h, f) = session(fake_pg()).await;
    tx_cmd(&h, TxCommand::SetMode(TxMode::Manual))
        .await
        .unwrap();
    run(&h, "update t set a = 1").await.unwrap();
    assert_eq!(f.executed(), ["BEGIN", "update t set a = 1"]);
}

#[tokio::test]
async fn manual_mode_uses_the_isolation_level() {
    let (h, f) = session(fake_pg()).await;
    tx_cmd(&h, TxCommand::SetMode(TxMode::Manual))
        .await
        .unwrap();
    tx_cmd(&h, TxCommand::SetIsolation(IsolationLevel::Serializable))
        .await
        .unwrap();
    run(&h, "update t set a = 1").await.unwrap();
    assert_eq!(
        f.executed(),
        ["BEGIN ISOLATION LEVEL SERIALIZABLE", "update t set a = 1"]
    );
}

#[tokio::test]
async fn sqlite_manual_begins_immediate_unless_the_statement_reads() {
    let (h, f) = session(FakeDriver::new(DbmsKind::Sqlite).exec(vec![
        tx("BEGIN IMMEDIATE", TxStatus::InTx),
        tx("COMMIT", TxStatus::Idle),
    ]))
    .await;
    tx_cmd(&h, TxCommand::SetMode(TxMode::Manual))
        .await
        .unwrap();
    run(&h, "insert into t values (1)").await.unwrap();
    tx_cmd(&h, TxCommand::Commit).await.unwrap();
    run(&h, "  with x as (select 1) select * from x")
        .await
        .unwrap();
    let ran = f.executed();
    assert_eq!(ran[..2], ["BEGIN IMMEDIATE", "insert into t values (1)"]);
    assert!(ran.contains(&"COMMIT".to_string()));
    let tail = &ran[ran.len() - 2..];
    assert_eq!(tail, ["BEGIN", "  with x as (select 1) select * from x"]);
}

#[tokio::test]
async fn mysql_manual_uses_autocommit() {
    let (h, f) = session(fake_mysql()).await;
    tx_cmd(&h, TxCommand::SetMode(TxMode::Manual))
        .await
        .unwrap();
    assert_eq!(f.executed(), ["SET autocommit = 0"]);
    tx_cmd(&h, TxCommand::SetMode(TxMode::Auto)).await.unwrap();
    assert_eq!(f.executed(), ["SET autocommit = 0", "SET autocommit = 1"]);
}

#[tokio::test]
async fn a_mysql_profile_that_starts_manual_turns_autocommit_off() {
    // The UI must never show Manual while the server autocommits.
    let profile = Profile {
        tx_mode: Some(TxMode::Manual),
        ..mysql_profile(hacivat_net::TlsMode::Disable)
    };
    let side = std::sync::Arc::new(fake_mysql());
    let (h, f) = spawn_over(fake_mysql(), profile, false, side).await;
    assert_eq!(snap(&h).tx.mode, TxMode::Manual);
    run(&h, "select 1").await.unwrap();
    assert_eq!(f.executed(), ["SET autocommit = 0", "select 1"]);
}

#[tokio::test]
async fn manual_to_auto_in_transaction_is_refused() {
    let (h, _) = in_tx_session().await;
    assert_eq!(
        tx_cmd(&h, TxCommand::SetMode(TxMode::Auto))
            .await
            .unwrap_err()
            .kind,
        ExecErrorKind::Tx(TxError::InProgress)
    );
}

// ## m3b-t19-confirm-tx (named exception): Smart answered `NeedsClassifier` until Task 19; it
// is accepted now (C2; `tests/smart.rs`).
#[tokio::test]
async fn smart_mode_is_accepted() {
    let (h, _) = session(fake_pg()).await;
    tx_cmd(&h, TxCommand::SetMode(TxMode::Smart))
        .await
        .expect("Smart is accepted since Task 19");
    assert_eq!(snap(&h).tx.mode, TxMode::Smart);
}

#[tokio::test]
async fn a_failed_transaction_takes_only_a_rollback() {
    let (h, f) = session(fake_pg().exec(vec![
        tx("BEGIN", TxStatus::InTx),
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
        // The fake matches case-sensitively; the advisory check folds case.
        tx("rollback", TxStatus::Idle),
    ]))
    .await;
    run(&h, "BEGIN").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    assert_eq!(
        run(&h, "select 2").await.unwrap_err().kind,
        ExecErrorKind::Tx(TxError::FailedNeedsRollback)
    );
    assert!(!f.executed().contains(&"select 2".to_string()));
    run(&h, "  rollback").await.unwrap();
    assert_eq!(snap(&h).tx.status, TxStatus::Idle);
}

#[tokio::test]
async fn begin_twice_is_in_progress() {
    let (h, f) = session(fake_pg().exec(vec![tx("BEGIN", TxStatus::InTx)])).await;
    tx_cmd(&h, TxCommand::Begin).await.unwrap();
    assert_eq!(snap(&h).tx.status, TxStatus::InTx);
    assert_eq!(
        tx_cmd(&h, TxCommand::Begin).await.unwrap_err().kind,
        ExecErrorKind::Tx(TxError::InProgress)
    );
    assert_eq!(f.executed(), ["BEGIN"]);
}

#[tokio::test]
async fn read_only_session_is_always_auto() {
    // Q14
    let (h, _) = ro_session(fake_pg(), production_profile()).await;
    assert_eq!(snap(&h).tx.mode, TxMode::Auto);
    assert_eq!(
        tx_cmd(&h, TxCommand::SetMode(TxMode::Manual))
            .await
            .unwrap_err()
            .kind,
        ExecErrorKind::Tx(TxError::Unsupported)
    );
    assert_eq!(
        tx_cmd(&h, TxCommand::Begin).await.unwrap_err().kind,
        ExecErrorKind::Tx(TxError::Unsupported)
    );
}

#[tokio::test]
async fn a_production_read_write_session_starts_manual() {
    let (h, _) = spawn_over(
        fake_pg(),
        production_profile(),
        false,
        std::sync::Arc::new(fake_pg()),
    )
    .await;
    assert_eq!(snap(&h).tx.mode, TxMode::Manual);
}

#[tokio::test]
async fn a_read_only_profile_never_yields_a_read_write_session() {
    // Fail safe: the session is read-only when its spec or its profile says so.
    let (h, f) = spawn_over(
        fake_pg(),
        ro_profile(),
        false,
        std::sync::Arc::new(fake_pg()),
    )
    .await;
    assert!(snap(&h).read_only);
    // Review M4: the label follows the session, not the connect.
    assert_eq!(snap(&h).access, AccessLabel::ReadOnlyGuarded);
    // Review M8: no manual transaction control on a read-only session (Q14).
    for cmd in [TxCommand::Commit, TxCommand::Rollback] {
        assert_eq!(
            tx_cmd(&h, cmd).await.unwrap_err().kind,
            ExecErrorKind::Tx(TxError::Unsupported)
        );
    }
    assert_eq!(
        tx_cmd(&h, TxCommand::SetMode(TxMode::Manual))
            .await
            .unwrap_err()
            .kind,
        ExecErrorKind::Tx(TxError::Unsupported)
    );
    // Task 18: the statement runs only inside the guard's read-only transaction; this fake
    // never opens one, so the guard reports a gap, never sends the statement (fix round 1,
    // m-1) and discards the session.
    assert_eq!(
        run(&h, "delete from t").await.unwrap_err().kind,
        ExecErrorKind::EnforcementGap(hacivat_session::GapReason::TransactionEndedByStatement)
    );
    // After the connect's identity check (the profile is read-only, so the connect is too;
    // the fake answers nothing, so the probe stops there, guarded).
    assert_eq!(
        f.executed(),
        [
            "SELECT current_user, session_user",
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
            "SELECT 1"
        ]
    );
    assert!(matches!(
        snap(&h).state,
        hacivat_session::session::SessionState::Broken(_)
    ));
}

#[tokio::test]
async fn a_read_only_statement_goes_through_the_guard() {
    // Task 18 (T7 carry): the read-only connect runs the role probe first (its identity check;
    // this fake answers nothing, so the probe stops there). Then the statement would run
    // inside the guard, but this fake never opens the guard's transaction: a gap, and the
    // statement is never sent.
    let (h, f) = ro_session(fake_pg(), ro_profile()).await;
    assert_eq!(f.executed(), ["SELECT current_user, session_user"]);
    assert_eq!(
        run(&h, "select 1").await.unwrap_err().kind,
        ExecErrorKind::EnforcementGap(hacivat_session::GapReason::TransactionEndedByStatement)
    );
    assert_eq!(
        f.executed()[1..],
        [
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
            "SELECT 1"
        ]
    );
}

#[test]
fn defaults_and_begin_sql() {
    assert_eq!(default_mode(Some(EnvTag::Production)), TxMode::Manual);
    assert_eq!(default_mode(Some(EnvTag::Dev)), TxMode::Auto);
    assert_eq!(
        begin_sql(DbmsKind::Postgres, IsolationLevel::Serializable, false),
        ["BEGIN ISOLATION LEVEL SERIALIZABLE"]
    );
    assert_eq!(
        begin_sql(DbmsKind::MySql, IsolationLevel::ReadCommitted, false),
        [
            "SET TRANSACTION ISOLATION LEVEL READ COMMITTED",
            "START TRANSACTION"
        ]
    );
    assert_eq!(
        begin_sql(DbmsKind::MySql, IsolationLevel::Serializable, false),
        [
            "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            "START TRANSACTION"
        ]
    );
    assert_eq!(
        begin_sql(DbmsKind::Sqlite, IsolationLevel::Serializable, false),
        ["BEGIN"]
    );
    assert_eq!(
        begin_sql(DbmsKind::Postgres, IsolationLevel::Default, false),
        ["BEGIN"]
    );
    assert_eq!(
        begin_sql(DbmsKind::Postgres, IsolationLevel::RepeatableRead, true),
        ["BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"]
    );
    assert_eq!(
        begin_sql(DbmsKind::MariaDb, IsolationLevel::Default, true),
        ["START TRANSACTION READ ONLY"]
    );
}

// ## m2b-t07 fix round 1

/// Review M9: Hacivat's own statements never open the user's Manual transaction.
#[tokio::test]
async fn internal_statements_never_open_a_manual_transaction() {
    let (h, f) = session(fake_pg()).await;
    tx_cmd(&h, TxCommand::SetMode(TxMode::Manual))
        .await
        .unwrap();
    h.submit(Request::Exec {
        sql: "select 1".into(),
        opts: hacivat_driver::ExecOpts::default(),
        origin: ExecOrigin::Internal { idempotent: true },
    })
    .reply
    .await
    .unwrap()
    .unwrap();
    assert_eq!(f.executed(), ["select 1"]);
}

// ---- m4b-demofix-10 fix round 1 (I1-I3): transaction serials and the keyed rollback ---------

/// The failed transaction each unit of a run ended in, as `RunEvent::UnitEnded` names it.
fn failed_txs(o: &common::runs::Recorder) -> Vec<Option<u64>> {
    o.events()
        .into_iter()
        .filter_map(|e| match e {
            hacivat_session::session::RunEvent::UnitEnded { failed_tx, .. } => Some(failed_tx),
            _ => None,
        })
        .collect()
}

fn serial_of(h: &hacivat_session::session::SessionHandle) -> u64 {
    snap(h).tx.serial
}

/// I1: a serial per transaction. It is the same while the transaction runs, fails and recovers
/// (`ROLLBACK TO SAVEPOINT`, noise words too); `ROLLBACK AND CHAIN` and `COMMIT AND CHAIN`
/// leave a transaction open but it is a new one; a plain end is a new serial too.
#[tokio::test]
async fn each_transaction_has_its_serial_and_a_chain_is_a_new_one() {
    let (h, _) = session(fake_pg().tracks_transactions().exec(vec![
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
    ]))
    .await;
    let idle = serial_of(&h);
    run(&h, "BEGIN").await.unwrap();
    let a = serial_of(&h);
    assert!(a > idle, "an open is a new serial");
    run(&h, "SAVEPOINT s").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    assert_eq!((snap(&h).tx.status, serial_of(&h)), (TxStatus::Failed, a));
    run(&h, "ROLLBACK TO SAVEPOINT s").await.unwrap();
    assert_eq!(
        (snap(&h).tx.status, serial_of(&h)),
        (TxStatus::InTx, a),
        "recovered: the same transaction"
    );
    run(&h, "rollback work to s").await.unwrap();
    assert_eq!(serial_of(&h), a, "noise words: still a savepoint");
    let _ = run(&h, "SELECT 1/0").await;
    run(&h, "ROLLBACK AND CHAIN").await.unwrap();
    let b = serial_of(&h);
    assert_eq!(snap(&h).tx.status, TxStatus::InTx);
    assert!(b > a, "a chain is a new transaction");
    run(&h, "COMMIT AND CHAIN").await.unwrap();
    let c = serial_of(&h);
    assert_eq!(snap(&h).tx.status, TxStatus::InTx);
    assert!(c > b);
    run(&h, "COMMIT").await.unwrap();
    assert_eq!(snap(&h).tx.status, TxStatus::Idle);
    assert!(serial_of(&h) > c, "an end is a new serial");
}

/// I3: `RollbackFailed` rolls back only the failed transaction it names, checked when the
/// request is taken: another serial, a later transaction, a recovered one, or one a queued
/// plain `ROLLBACK` ended first is refused with `AlreadyEnded`, and nothing is sent.
#[tokio::test]
async fn a_keyed_rollback_ends_only_its_own_failed_transaction() {
    let (h, f) = session(fake_pg().tracks_transactions().exec(vec![
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
    ]))
    .await;
    let rollbacks = |f: &FakeDriver| {
        f.executed()
            .iter()
            .filter(|s| s.starts_with("ROLLBACK"))
            .count()
    };
    let already = Err(ExecErrorKind::Tx(TxError::AlreadyEnded));
    let keyed = |serial| TxCommand::RollbackFailed { serial };
    run(&h, "BEGIN").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    let a = serial_of(&h);
    // Another serial: refused, nothing sent.
    assert_eq!(
        tx_cmd(&h, keyed(a + 1_000_000))
            .await
            .map(|_| ())
            .map_err(|e| e.kind),
        already
    );
    assert_eq!(rollbacks(&f), 0);
    assert_eq!(snap(&h).tx.status, TxStatus::Failed);
    // Its own: rolled back.
    tx_cmd(&h, keyed(a)).await.expect("its own transaction");
    assert_eq!(snap(&h).tx.status, TxStatus::Idle);
    assert_eq!(rollbacks(&f), 1);
    // Again: that transaction has ended.
    assert_eq!(
        tx_cmd(&h, keyed(a)).await.map(|_| ()).map_err(|e| e.kind),
        already
    );
    // A later failed transaction is never ended by the old key.
    run(&h, "BEGIN").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    let b = serial_of(&h);
    assert!(b > a);
    assert_eq!(
        tx_cmd(&h, keyed(a)).await.map(|_| ()).map_err(|e| e.kind),
        already
    );
    assert_eq!(snap(&h).tx.status, TxStatus::Failed);
    assert_eq!(rollbacks(&f), 1);
    // Queued behind a plain ROLLBACK that ends it first: refused when taken.
    let plain = h.submit(Request::Exec {
        sql: "ROLLBACK".into(),
        opts: Default::default(),
        origin: ExecOrigin::User,
    });
    let late = h.submit(Request::Tx(keyed(b)));
    plain.reply.await.unwrap().expect("the ROLLBACK");
    assert_eq!(
        late.reply.await.unwrap().map(|_| ()).map_err(|e| e.kind),
        already
    );
    assert_eq!(rollbacks(&f), 2, "only the plain one");
    // A recovered (open, not failed) transaction is refused too.
    run(&h, "BEGIN").await.unwrap();
    run(&h, "SAVEPOINT s").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    let c = serial_of(&h);
    run(&h, "ROLLBACK TO SAVEPOINT s").await.unwrap();
    assert_eq!(
        tx_cmd(&h, keyed(c)).await.map(|_| ()).map_err(|e| e.kind),
        already
    );
    assert_eq!(snap(&h).tx.status, TxStatus::InTx);
}

/// I2: a run's unit that was not sent in the user's failed transaction names that transaction
/// on its `UnitEnded`; a unit outside one names none.
#[tokio::test]
async fn a_units_end_names_the_failed_transaction_it_ended_in() {
    use common::runs::{Recorder, run_spec, select, spec_of};
    let (h, _) = session(
        fake_pg()
            .tracks_transactions()
            .exec(vec![tx_err("SELECT 1/0", "22012", TxStatus::Failed)])
            .queries(vec![select("SELECT 3", 1)]),
    )
    .await;
    run(&h, "BEGIN").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    let a = serial_of(&h);
    let o = Recorder::new();
    let _ = run_spec(&h, spec_of(&o, &["SELECT 2"])).await;
    assert_eq!(failed_txs(&o), vec![Some(a)], "refused in transaction {a}");
    run(&h, "ROLLBACK").await.unwrap();
    let o = Recorder::new();
    run_spec(&h, spec_of(&o, &["SELECT 3"])).await.unwrap();
    assert_eq!(failed_txs(&o), vec![None]);
}

// ---- m4b-demofix-10 fix round 2 (R1, R2): rolled back or not; comments around the keywords ---

/// R1: only a transaction that ended while failed is known rolled back. Failed, recovered by
/// `ROLLBACK TO SAVEPOINT`, then committed (or chained by `COMMIT AND CHAIN`) is not; failed
/// then ended (`ROLLBACK`, `ROLLBACK AND CHAIN`) is.
#[tokio::test]
async fn only_a_transaction_that_ended_failed_is_known_rolled_back() {
    let (h, _) = session(fake_pg().tracks_transactions().exec(vec![
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
        tx_err("SELECT 1/0", "22012", TxStatus::Failed),
    ]))
    .await;
    let rolled_back =
        |h: &hacivat_session::session::SessionHandle, serial| snap(h).tx.ended_while_failed(serial);
    // Failed, recovered, committed.
    run(&h, "BEGIN").await.unwrap();
    run(&h, "SAVEPOINT s").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    let a = serial_of(&h);
    run(&h, "ROLLBACK TO SAVEPOINT s").await.unwrap();
    run(&h, "COMMIT").await.unwrap();
    assert!(serial_of(&h) > a);
    assert!(!rolled_back(&h, a), "committed after its recovery");
    // Failed, recovered, chained by COMMIT AND CHAIN.
    run(&h, "BEGIN").await.unwrap();
    run(&h, "SAVEPOINT s").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    let b = serial_of(&h);
    run(&h, "ROLLBACK TO SAVEPOINT s").await.unwrap();
    run(&h, "COMMIT AND CHAIN").await.unwrap();
    assert!(serial_of(&h) > b);
    assert!(!rolled_back(&h, b));
    // Failed, then ROLLBACK AND CHAIN: rolled back.
    let _ = run(&h, "SELECT 1/0").await;
    let c = serial_of(&h);
    run(&h, "ROLLBACK AND CHAIN").await.unwrap();
    assert!(rolled_back(&h, c));
    // Failed, then ROLLBACK: rolled back.
    let _ = run(&h, "SELECT 1/0").await;
    let d = serial_of(&h);
    run(&h, "ROLLBACK").await.unwrap();
    assert!(rolled_back(&h, d));
    assert!(!rolled_back(&h, a) && !rolled_back(&h, b));
}

/// R2: comments before and between the keywords never change what a statement does to the
/// transaction: a commented savepoint rollback keeps it, a commented chain ends it, in any
/// case; the fake server reads them the same way.
#[tokio::test]
async fn comments_around_the_keywords_never_change_the_transaction() {
    let (h, _) = session(fake_pg().tracks_transactions()).await;
    run(&h, "BEGIN").await.unwrap();
    run(&h, "SAVEPOINT s").await.unwrap();
    let a = serial_of(&h);
    for sql in [
        "-- undo\nROLLBACK TO SAVEPOINT s",
        "ROLLBACK/*x*/TO s",
        "rollback /* a /* nested */ comment */ to savepoint s",
        "  /* lead */ rollback work -- the rest\n to s",
    ] {
        run(&h, sql).await.unwrap();
        assert_eq!(
            (snap(&h).tx.status, serial_of(&h)),
            (TxStatus::InTx, a),
            "{sql:?} is a savepoint's"
        );
    }
    for sql in [
        "-- back to start\nROLLBACK AND CHAIN",
        "ROLLBACK -- c\nAND CHAIN",
        "commit /* to */ and chain",
    ] {
        let before = serial_of(&h);
        run(&h, sql).await.unwrap();
        assert_eq!(snap(&h).tx.status, TxStatus::InTx, "{sql:?} chains");
        assert!(serial_of(&h) > before, "{sql:?} ends a transaction");
    }
    run(&h, "/* done */ COMMIT").await.unwrap();
    assert_eq!(snap(&h).tx.status, TxStatus::Idle);
}

/// Fix round 2 (R3): the run path's hook. A `ROLLBACK AND CHAIN` unit in a failed transaction
/// leaves a new, open transaction under a new serial, and the failed one is known rolled back.
#[tokio::test]
async fn a_run_units_rollback_and_chain_starts_a_new_transaction() {
    use common::runs::{Recorder, run_spec, spec_of};
    // The fake's typed path follows no statement: the server's answer is scripted (the chain
    // leaves a transaction open).
    let chain = hacivat_driver::fake::FakeQuery {
        prefix: "ROLLBACK AND CHAIN",
        tx_after: Some(TxStatus::InTx),
        ..Default::default()
    };
    let (h, _) = session(
        fake_pg()
            .tracks_transactions()
            .exec(vec![tx_err("SELECT 1/0", "22012", TxStatus::Failed)])
            .queries(vec![chain]),
    )
    .await;
    run(&h, "BEGIN").await.unwrap();
    let _ = run(&h, "SELECT 1/0").await;
    let a = serial_of(&h);
    let o = Recorder::new();
    run_spec(&h, spec_of(&o, &["ROLLBACK AND CHAIN"]))
        .await
        .expect("the chain runs in a failed transaction");
    assert_eq!(snap(&h).tx.status, TxStatus::InTx);
    assert!(serial_of(&h) > a, "a new transaction");
    assert!(
        snap(&h).tx.ended_while_failed(a),
        "the failed one was rolled back"
    );
    assert_eq!(failed_txs(&o), vec![None], "nothing is failed after it");
}
