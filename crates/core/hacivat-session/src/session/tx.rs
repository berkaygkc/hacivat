//! Transaction state and modes (HV-SESS-03, HV-EXEC-09/-10, B22; Task 7).
//!
//! The status always comes from the protocol (`RawConn::tx_status()` after every round trip);
//! the mode is the session's. A read-only session is always Auto (Q14).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use hacivat_driver::TxStatus;
use hacivat_proto::{DbmsKind, EnvTag};

use crate::session::SessionId;
use crate::session::schema::{Family, family};

/// How a session handles transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TxMode {
    /// Every statement commits on its own.
    #[default]
    Auto,
    /// The user begins, commits and rolls back.
    Manual,
    /// Auto, but a write opens a transaction (Task 7).
    Smart,
}

impl TxMode {
    pub const ALL: [TxMode; 3] = [TxMode::Auto, TxMode::Manual, TxMode::Smart];

    /// The stable ID: `auto`, `manual`, `smart`.
    pub fn id(self) -> &'static str {
        match self {
            TxMode::Auto => "auto",
            TxMode::Manual => "manual",
            TxMode::Smart => "smart",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }
}

/// A transaction's isolation level; `Default` keeps the server's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IsolationLevel {
    #[default]
    Default,
    ReadUncommitted,
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl IsolationLevel {
    /// The SQL name of the level; `None` keeps the server's.
    fn sql(self) -> Option<&'static str> {
        match self {
            IsolationLevel::Default => None,
            IsolationLevel::ReadUncommitted => Some("READ UNCOMMITTED"),
            IsolationLevel::ReadCommitted => Some("READ COMMITTED"),
            IsolationLevel::RepeatableRead => Some("REPEATABLE READ"),
            IsolationLevel::Serializable => Some("SERIALIZABLE"),
        }
    }
}

/// A session's transaction (its snapshot part).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TxState {
    pub mode: TxMode,
    pub isolation: IsolationLevel,
    pub status: TxStatus,
    /// When the open transaction began.
    pub since: Option<Instant>,
    /// Statements in the open transaction.
    pub statements: u32,
    // ## m3a-t01b-seams
    /// Whose transaction is open (Task 18 keeps it; the console UX shows only the user's).
    pub owner: TxOwner,
    // ## m4b-demofix-10 fix round 1 (I1)
    /// Which transaction this is: a new serial whenever a transaction opens, whenever a
    /// `COMMIT`/`END`/`ROLLBACK`/`ABORT` (never a `ROLLBACK TO SAVEPOINT`) completes whatever
    /// the status after it (`AND CHAIN` opens the next one at once), and whenever the session
    /// forgets its transaction (a reset, a reconnect). Serials come from one process-wide
    /// counter, so they only grow and no two transactions share one, on any session.
    pub serial: u64,
    // ## m4b-demofix-10 fix round 2 (R1)
    /// The serials of the last transactions that ended while failed, newest first (0: none):
    /// a failed transaction's end discards its work (`ROLLBACK`, or the `COMMIT` PostgreSQL
    /// answers with a rollback), so these are known rolled back. A transaction that recovered
    /// (`ROLLBACK TO SAVEPOINT`) and then committed is not among them.
    pub ended_failed: [u64; ENDED_FAILED_KEPT],
}

/// How many [`TxState::ended_failed`] serials a session keeps.
pub const ENDED_FAILED_KEPT: usize = 8;

// ## m4b-demofix-10 fix round 1 (I1)
/// The next transaction serial (process-wide, never 0).
fn next_tx_serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Default for TxState {
    /// No transaction, under a fresh serial (whatever was before it has ended).
    fn default() -> Self {
        TxState {
            mode: TxMode::default(),
            isolation: IsolationLevel::default(),
            status: TxStatus::default(),
            since: None,
            statements: 0,
            owner: TxOwner::default(),
            serial: next_tx_serial(),
            ended_failed: [0; ENDED_FAILED_KEPT],
        }
    }
}

// ## m4b-demofix-10 fix round 1 (I1)
/// One transaction of one session: what an action raised for a failed transaction (a log
/// line's or a toast's Roll back) is bound to, so it never reaches a later one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TxKey {
    pub session: SessionId,
    pub serial: u64,
}

// ## m3a-t01b-seams
/// Who opened the session's transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TxOwner {
    /// No transaction, or one nobody claimed.
    #[default]
    None,
    /// The user (`BEGIN`, Manual mode).
    User,
    /// Hacivat, around a PostgreSQL console cursor (R-M3-23).
    Cursor,
    /// The read-only guard's plan.
    Guard,
    // ## m3b-t01c-core-seams
    /// Hacivat's own `BEGIN` around a confirmed statement on an idle Auto session (P-M3b-1,
    /// Task 19): Commit/Roll back, the D-014 deadline rolls it back.
    Confirm,
}

// ## m3b-t01c-core-seams (P-M3b-12)
impl TxOwner {
    /// Whether Hacivat opened the transaction itself (around a cursor, the guard's, or a
    /// confirmed statement's): it is never the user's, never refuses a close and is no idle
    /// transaction of the user's. Every ownership check asks this, so a new owner of
    /// Hacivat's is one line here.
    pub fn is_hacivats(self) -> bool {
        matches!(self, Self::Cursor | Self::Guard | Self::Confirm)
    }
}

impl TxState {
    // ## m3a-f1-followups
    /// Whether a transaction of the user's is open (`InTx` or `Failed`, not Hacivat's own
    /// around a cursor or the guard's).
    pub(crate) fn user_open(&self) -> bool {
        // ## m3b-t01c-core-seams (P-M3b-12)
        !self.owner.is_hacivats() && matches!(self.status, TxStatus::InTx | TxStatus::Failed)
    }

    /// Takes the protocol's `status` after a round trip; `statement` counts a user statement
    /// that ran in the open transaction.
    pub(crate) fn observe(&mut self, status: TxStatus, statement: bool) {
        if status == TxStatus::Idle {
            // ## m4b-demofix-10 fix round 1 (I1): the transaction ended; fix round 2 (R1): a
            // failed one was rolled back.
            if self.status != TxStatus::Idle || self.since.is_some() {
                if self.status == TxStatus::Failed {
                    self.note_ended_failed();
                }
                self.serial = next_tx_serial();
            }
            self.since = None;
            self.statements = 0;
        } else {
            if self.since.is_none() {
                self.since = Some(Instant::now());
                self.statements = 0;
                // ## m4b-demofix-10 fix round 1 (I1): a transaction opened.
                self.serial = next_tx_serial();
            }
            if statement {
                self.statements = self.statements.saturating_add(1);
            }
        }
        self.status = status;
    }

    // ## m4b-demofix-10 fix round 1 (I1)
    /// A `COMMIT`, `END`, `ROLLBACK` or `ABORT` (not `ROLLBACK TO`) completed, and its status
    /// was observed: the transaction ended. When it left one open (`AND CHAIN`), that is a new
    /// transaction, with a new serial and a new age; an idle end has its serial already.
    /// `failed_before`: the transaction was failed before the statement, so its end rolled it
    /// back (fix round 2, R1).
    pub(crate) fn ended_by_statement(&mut self, failed_before: bool) {
        if self.status != TxStatus::Idle {
            if failed_before {
                self.note_ended_failed();
            }
            self.serial = next_tx_serial();
            self.since = Some(Instant::now());
            self.statements = 0;
        }
    }

    // ## m4b-demofix-10 fix round 2 (R1)
    /// The current transaction ended while failed (rolled back).
    fn note_ended_failed(&mut self) {
        if self.ended_failed[0] == self.serial {
            return;
        }
        self.ended_failed.rotate_right(1);
        self.ended_failed[0] = self.serial;
    }

    /// A fresh state in `mode` and `isolation` for a session whose transaction is gone (a
    /// reset, a loss, an end): the ended-while-failed serials are kept, and the current one is
    /// added when it was failed (`failed`): a failed transaction the server dropped is rolled
    /// back too.
    pub(crate) fn successor(
        &self,
        mode: TxMode,
        isolation: IsolationLevel,
        failed: bool,
    ) -> TxState {
        let mut kept = self.clone();
        if failed {
            kept.note_ended_failed();
        }
        TxState {
            mode,
            isolation,
            ended_failed: kept.ended_failed,
            ..TxState::default()
        }
    }

    /// Whether transaction `serial` is known to have ended while failed (rolled back).
    pub fn ended_while_failed(&self, serial: u64) -> bool {
        serial != 0 && self.ended_failed.contains(&serial)
    }

    /// The session forgets its transaction (Hacivat's own, on a lost connection): idle, under a
    /// new serial.
    pub(crate) fn forget(&mut self) {
        self.status = TxStatus::Idle;
        self.since = None;
        self.statements = 0;
        self.owner = TxOwner::None;
        self.serial = next_tx_serial();
    }

    /// The user's failed transaction, as the key an action for it carries (`None` unless the
    /// user's transaction is open and failed).
    pub fn failed_user_tx(&self, session: SessionId) -> Option<TxKey> {
        Some(TxKey {
            session,
            serial: self.failed_user_serial()?,
        })
    }

    /// The serial of the user's transaction while it is failed.
    pub fn failed_user_serial(&self) -> Option<u64> {
        (self.owner == TxOwner::User && self.status == TxStatus::Failed).then_some(self.serial)
    }
}

/// A transaction request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TxCommand {
    Begin,
    Commit,
    Rollback,
    // ## m4b-demofix-10 fix round 1 (I3)
    /// Rolls back the user's failed transaction `serial` only: checked when the request is
    /// taken, so a rollback that waited in the queue never ends a later transaction
    /// (`TxError::AlreadyEnded` otherwise; nothing is sent).
    RollbackFailed {
        serial: u64,
    },
    SetMode(TxMode),
    SetIsolation(IsolationLevel),
}

/// Why a transaction request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TxError {
    /// A transaction is already open.
    InProgress,
    /// Smart mode needs the statement classifier (M3).
    NeedsClassifier,
    /// Not on this engine, or not on a read-only session (Q14).
    Unsupported,
    /// The transaction failed: only a rollback is accepted.
    FailedNeedsRollback,
    // ## m3b-t01c-core-seams (P-M3b-1)
    /// MySQL/MariaDB: a DDL met an open transaction the gate did not confirm it for (an earlier
    /// unit of the run opened it); it would commit that transaction, so nothing was sent
    /// (Task 19).
    ImplicitCommitUnconfirmed,
    // ## m3b-t19-confirm-tx (fix round 1, C1, C2, m5)
    /// The confirmed statement was committed by the server on its own (`autocommit` was on):
    /// nothing was asked, nothing could be undone, and the rest of the run was not sent.
    ConfirmAlreadyCommitted,
    /// Nobody answered the confirmed statement before the D-014 deadline: it was rolled back
    /// and the rest of the run was not sent.
    ConfirmTimedOut,
    /// The user rolled back (undid) the confirmed statement: it did not take effect, so the
    /// run's error policy decides what follows.
    ConfirmUndone,
    // ## m3b-t19-confirm-tx (fix round 2, R1-m3)
    /// An `EXPLAIN ANALYZE` ran outside a transaction (nothing was open after it), so what it
    /// changed could not be rolled back; the rest of the run was not sent.
    ExplainNotRolledBack,
    /// MySQL/MariaDB: the user's `LOCK TABLES` locks are held, and the transaction this needed
    /// would release them; nothing was sent.
    TableLocksHeld,
    // ## m3b-t26-prod-unlock (fix round 1, ruling on A-I2/B-I1)
    /// MySQL/MariaDB: the rollback of the confirmed (or wrapped) statement ran, but the server
    /// warned that a table does not support transactions (1196 and kin): its changes stay.
    ConfirmNotUndone,
    // ## m4b-demofix-10 fix round 1 (I3)
    /// `RollbackFailed` named a transaction that is no longer the session's failed one (it
    /// ended, or it recovered): nothing was sent. A refusal, not a failure.
    AlreadyEnded,
}

/// The transaction mode a profile starts with: Manual on production, else Auto.
pub fn default_mode(env: Option<EnvTag>) -> TxMode {
    match env {
        Some(EnvTag::Production) => TxMode::Manual,
        _ => TxMode::Auto,
    }
}

/// The statements that begin a transaction on `kind` at `iso`:
/// - PostgreSQL: one `BEGIN [ISOLATION LEVEL …] [READ ONLY]`;
/// - MySQL and MariaDB: `SET TRANSACTION ISOLATION LEVEL …` (when not `Default`), then
///   `START TRANSACTION [READ ONLY]`;
/// - SQLite: `BEGIN` (always serializable; the actor uses `BEGIN IMMEDIATE` before a write).
pub fn begin_sql(kind: DbmsKind, iso: IsolationLevel, read_only: bool) -> Vec<String> {
    match family(kind) {
        Family::Sqlite => vec!["BEGIN".to_string()],
        Family::MySql => {
            let start = if read_only {
                "START TRANSACTION READ ONLY"
            } else {
                "START TRANSACTION"
            };
            let mut out = Vec::new();
            if let Some(level) = iso.sql() {
                out.push(format!("SET TRANSACTION ISOLATION LEVEL {level}"));
            }
            out.push(start.to_string());
            out
        }
        Family::Postgres | Family::Other => {
            let mut sql = String::from("BEGIN");
            if let Some(level) = iso.sql() {
                sql.push_str(" ISOLATION LEVEL ");
                sql.push_str(level);
            }
            if read_only {
                sql.push_str(" READ ONLY");
            }
            vec![sql]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_ids_and_defaults() {
        for m in TxMode::ALL {
            assert_eq!(TxMode::from_id(m.id()), Some(m));
        }
        assert_eq!(default_mode(Some(EnvTag::Production)), TxMode::Manual);
        assert_eq!(default_mode(Some(EnvTag::Staging)), TxMode::Auto);
        assert_eq!(default_mode(None), TxMode::Auto);
        assert_eq!(TxState::default().status, TxStatus::Idle);
    }

    #[test]
    fn observe_tracks_the_open_transaction() {
        let mut t = TxState::default();
        t.observe(TxStatus::InTx, false);
        assert!(t.since.is_some());
        t.observe(TxStatus::InTx, true);
        t.observe(TxStatus::Failed, true);
        assert_eq!((t.status, t.statements), (TxStatus::Failed, 2));
        t.observe(TxStatus::Idle, false);
        assert_eq!((t.since, t.statements), (None, 0));
    }

    // ## m4b-demofix-10 fix round 1 (I1)
    /// A serial per transaction: a new one when a transaction opens and when it ends (idle, or
    /// chained into the next), the same one while it runs, fails and recovers.
    #[test]
    fn each_transaction_has_its_own_serial() {
        let mut t = TxState::default();
        let idle = t.serial;
        t.observe(TxStatus::Idle, false);
        assert_eq!(t.serial, idle, "idle stays idle");
        t.observe(TxStatus::InTx, true);
        let first = t.serial;
        assert!(first > idle);
        t.observe(TxStatus::Failed, true);
        assert_eq!(t.serial, first, "failing keeps the transaction");
        // `ROLLBACK TO SAVEPOINT` recovers it: the same transaction.
        t.observe(TxStatus::InTx, false);
        assert_eq!(t.serial, first);
        // `ROLLBACK AND CHAIN`: the status stays open, a new transaction.
        t.observe(TxStatus::Failed, true);
        t.observe(TxStatus::InTx, false);
        t.ended_by_statement(true);
        let chained = t.serial;
        assert!(chained > first);
        assert!(
            t.ended_while_failed(first),
            "a failed one's chain rolled it back"
        );
        // A plain end (of a transaction that was not failed: committed, perhaps).
        t.observe(TxStatus::Idle, false);
        let ended = t.serial;
        assert!(ended > chained);
        assert!(!t.ended_while_failed(chained));
        t.ended_by_statement(false);
        assert_eq!(t.serial, ended, "an idle end has its serial already");
        // Failed, recovered, then committed: not rolled back.
        t.observe(TxStatus::InTx, true);
        let recovered = t.serial;
        t.observe(TxStatus::Failed, true);
        t.observe(TxStatus::InTx, false);
        t.observe(TxStatus::Idle, false);
        assert!(!t.ended_while_failed(recovered));
        // Failed, then ended: rolled back.
        t.observe(TxStatus::InTx, true);
        let failed = t.serial;
        t.observe(TxStatus::Failed, true);
        t.observe(TxStatus::Idle, false);
        assert!(t.ended_while_failed(failed));
        assert!(!t.ended_while_failed(0));
        // Forgetting is an end; a fresh state is a new serial.
        t.observe(TxStatus::InTx, false);
        let open = t.serial;
        t.forget();
        assert!(t.serial > open && t.status == TxStatus::Idle);
        assert!(TxState::default().serial > t.serial);
        // Only the user's failed transaction has a key.
        let s = SessionId(7);
        t.observe(TxStatus::Failed, false);
        assert_eq!(t.failed_user_tx(s), None, "nobody's");
        t.owner = TxOwner::Confirm;
        assert_eq!(t.failed_user_tx(s), None, "Hacivat's own");
        t.owner = TxOwner::User;
        assert_eq!(
            t.failed_user_tx(s),
            Some(TxKey {
                session: s,
                serial: t.serial
            })
        );
    }
}
