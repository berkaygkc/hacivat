// ## m5-t47a-explain-envelope (named exception into hacivat-session; controller ruling I-1,
// ADR 0006 `## m5-t47a`)
//! The explain envelope (`Request::Explain`): one atomic, non-retryable request that runs an
//! `EXPLAIN` inside Hacivat's own rolled-back transaction, its statements back to back with
//! nothing else interleaved (the actor runs the whole request in one step).
//!
//! `hacivat_exec::explain` builds the [`ExplainEnvelope`] after the classifier and the policy
//! allowed the `EXPLAIN`; the session writes every other statement itself, so the only text a
//! caller supplies is the `EXPLAIN` (its first keyword is checked, and on a read-only session
//! the injected classifier sees it as it sees a user statement).
//!
//! **The contract** (the actor's half is [`Core::explain_envelope`]):
//! 1. The transaction state is read from the protocol before anything is sent (PostgreSQL's
//!    `ReadyForQuery`, MySQL's `SERVER_STATUS_IN_TRANS`, SQLite's autocommit flag): it must be
//!    the one the caller built for (`caller_in_tx`), with no open cursor (a `Transaction`
//!    envelope also needs MySQL `autocommit` on and no `LOCK TABLES`). Otherwise nothing is
//!    sent (`TxError`).
//! 2. `Save` reads the limits the session has now; `Limit` lowers them, never raises them
//!    (the minimum of the session's and the caller's; PostgreSQL `SET LOCAL` inside the
//!    transaction, MySQL session values restored from the literal values read back).
//! 3. The `EXPLAIN` is sent only when every earlier step succeeded.
//! 4. `Close` (the rollback) is sent only when `Open` succeeded and the status shows the
//!    transaction (or, for a savepoint, the user's); `Restore` only when `Save` succeeded.
//! 5. Afterwards the session must be back where it was (idle, or in the user's transaction): a
//!    failed `Close`, or any other state, breaks the session (closed and recovered by the
//!    actor), so no statement ever runs inside a transaction of Hacivat's.

use std::sync::Arc;

use hacivat_driver::{ExecOpts, ExecSummary, Protocol, TxStatus};
use hacivat_proto::{DbmsKind, ErrClass};

use crate::session::actor::Core;
use crate::session::schema::first_keyword;
use crate::session::{DenyLayer, ExecError, ExecErrorKind, Reply, TxError};

/// The envelope around the `EXPLAIN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnvelopeShape {
    /// The `EXPLAIN` alone: a plan of a read inside the user's transaction (not PostgreSQL),
    /// or on a server without an envelope (PostgreSQL-wire servers other than Timescale and
    /// Yugabyte, ClickHouse).
    Bare,
    /// Hacivat's own transaction, rolled back: the session must be idle.
    Transaction,
    /// PostgreSQL inside the user's transaction: `SAVEPOINT`, read-only, rolled back to it.
    Savepoint,
}

/// The access mode of a [`EnvelopeShape::Transaction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnvelopeAccess {
    ReadOnly,
    /// MySQL/MariaDB only, for the plain `EXPLAIN` of DML (R-M5-39a): a read-only transaction
    /// refuses to plan it there; the plan executes nothing, and it is rolled back.
    ReadWrite,
}

/// The envelope's limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EnvelopeLimits {
    /// PostgreSQL `statement_timeout`; MySQL `max_execution_time` under `ANALYZE`.
    pub statement_timeout_ms: u32,
    /// PostgreSQL `lock_timeout`; MySQL/MariaDB `lock_wait_timeout` (rounded up to seconds).
    pub lock_timeout_ms: u32,
    /// The most rows of the `EXPLAIN`'s answer kept.
    pub max_rows: usize,
}

/// One `EXPLAIN` in its envelope (the module docs). Its text is not readable back.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ExplainEnvelope {
    pub(crate) explain: Arc<str>,
    pub(crate) shape: EnvelopeShape,
    pub(crate) access: EnvelopeAccess,
    pub(crate) analyze: bool,
    pub(crate) caller_in_tx: bool,
    pub(crate) limits: EnvelopeLimits,
}

impl std::fmt::Debug for ExplainEnvelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExplainEnvelope")
            .field("explain_len", &self.explain.len())
            .field("shape", &self.shape)
            .field("access", &self.access)
            .field("analyze", &self.analyze)
            .field("caller_in_tx", &self.caller_in_tx)
            .field("limits", &self.limits)
            .finish()
    }
}

impl ExplainEnvelope {
    /// The envelope `shape` around `explain` (an `EXPLAIN` statement), for a session whose
    /// transaction the caller saw open (`caller_in_tx`) or not.
    pub fn new(
        explain: String,
        shape: EnvelopeShape,
        access: EnvelopeAccess,
        analyze: bool,
        caller_in_tx: bool,
        limits: EnvelopeLimits,
    ) -> Self {
        ExplainEnvelope {
            explain: explain.into(),
            shape,
            access,
            analyze,
            caller_in_tx,
            limits,
        }
    }

    pub fn shape(&self) -> EnvelopeShape {
        self.shape
    }

    pub fn access(&self) -> EnvelopeAccess {
        self.access
    }

    pub fn analyze(&self) -> bool {
        self.analyze
    }
}

/// The engine families the envelope knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fam {
    /// PostgreSQL and its planners (Timescale, Yugabyte).
    Pg,
    MySql,
    MariaDb,
    Sqlite,
}

fn fam(kind: DbmsKind) -> Option<Fam> {
    match kind {
        DbmsKind::Postgres | DbmsKind::Timescale | DbmsKind::Yugabyte => Some(Fam::Pg),
        DbmsKind::MySql => Some(Fam::MySql),
        DbmsKind::MariaDb => Some(Fam::MariaDb),
        DbmsKind::Sqlite => Some(Fam::Sqlite),
        _ => None,
    }
}

/// PostgreSQL's timeouts are `int` milliseconds.
const PG_MAX_MS: u64 = i32::MAX as u64;
/// MySQL/MariaDB `lock_wait_timeout`'s range, in seconds.
const MY_LOCK_MAX_S: u64 = 31_536_000;

/// The lower of the session's `current` limit (0: none) and the caller's `wanted` (≥ 1),
/// within `1..=max`.
fn lower(current: u64, wanted: u64, max: u64) -> u64 {
    let wanted = wanted.clamp(1, max);
    if current == 0 {
        wanted
    } else {
        current.min(wanted)
    }
}

fn tx(e: TxError) -> ExecError {
    ExecError::of(ExecErrorKind::Tx(e))
}

/// A whole unsigned number, or nothing (server text is never spliced into SQL unread).
fn whole(v: Option<&Option<String>>) -> Option<u64> {
    let s = v?.as_deref()?.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || s.len() > 19 {
        return None;
    }
    s.parse().ok()
}

/// What `Save` read, to restore (MySQL family).
#[derive(Debug, Clone, Copy)]
struct Saved {
    lock_wait_timeout: u64,
    max_execution_time: Option<u64>,
}

impl Core {
    /// Runs `e` (the module docs' contract).
    pub(crate) async fn explain_envelope(&mut self, e: &ExplainEnvelope) -> Reply {
        if first_keyword(&e.explain) != "EXPLAIN" {
            return Err(ExecError::of(ExecErrorKind::ReadOnlyDenied(
                DenyLayer::Input,
            )));
        }
        let family = fam(self.kind);
        let shape_known = match e.shape {
            EnvelopeShape::Bare => true,
            EnvelopeShape::Transaction => family.is_some(),
            EnvelopeShape::Savepoint => family == Some(Fam::Pg),
        };
        let access_known = e.access == EnvelopeAccess::ReadOnly
            || (e.shape == EnvelopeShape::Transaction
                && matches!(family, Some(Fam::MySql | Fam::MariaDb)));
        if !shape_known || !access_known {
            return Err(tx(TxError::Unsupported));
        }
        // 1. The transaction state, from the protocol, before anything is sent.
        let raw = self.conn()?.tx_status();
        let real_in_tx = match raw {
            TxStatus::Idle => false,
            TxStatus::InTx => true,
            TxStatus::Failed => return Err(tx(TxError::FailedNeedsRollback)),
        };
        let session_agrees = (self.tx.status == TxStatus::Idle) == !real_in_tx;
        if real_in_tx != e.caller_in_tx || !session_agrees {
            return Err(tx(TxError::InProgress));
        }
        if self.cursor.is_some() {
            return Err(tx(TxError::InProgress));
        }
        match e.shape {
            EnvelopeShape::Transaction | EnvelopeShape::Savepoint
                if real_in_tx != (e.shape == EnvelopeShape::Savepoint) =>
            {
                return Err(tx(TxError::InProgress));
            }
            _ => {}
        }
        if e.shape == EnvelopeShape::Transaction
            && matches!(family, Some(Fam::MySql | Fam::MariaDb))
        {
            if self.table_locks {
                return Err(tx(TxError::TableLocksHeld));
            }
            if self.conn()?.autocommit() != Some(true) || self.autocommit_off {
                return Err(tx(TxError::InProgress));
            }
        }
        // A read-only session's classifier sees the `EXPLAIN` as it sees a user statement.
        if self.read_only {
            self.step0b(&e.explain).await?;
        }
        let reply = match (e.shape, family) {
            (EnvelopeShape::Bare, _) => self.envelope_explain(e).await,
            // A read-only SQLite connection refuses `BEGIN` (its authorizer), and its engine is
            // read-only already (`SQLITE_OPEN_READ_ONLY`, `query_only`).
            (EnvelopeShape::Transaction, Some(Fam::Sqlite)) if self.read_only => {
                self.envelope_explain(e).await
            }
            (EnvelopeShape::Transaction, Some(Fam::Pg)) => self.pg_transaction(e).await,
            (EnvelopeShape::Transaction, Some(f @ (Fam::MySql | Fam::MariaDb))) => {
                self.my_transaction(e, f).await
            }
            (EnvelopeShape::Transaction, Some(Fam::Sqlite)) => self.sqlite_transaction(e).await,
            (EnvelopeShape::Savepoint, Some(Fam::Pg)) => self.pg_savepoint(e).await,
            _ => Err(tx(TxError::Unsupported)),
        };
        // 5. Back where it was, or broken.
        let now = self.live.as_mut().map(|l| l.raw().tx_status());
        let back = now == Some(raw);
        if !back && self.broken.is_none() {
            self.broken = Some(ErrClass::Internal);
        }
        self.observe(false);
        reply
    }

    /// The `EXPLAIN` step: its rows.
    async fn envelope_explain(&mut self, e: &ExplainEnvelope) -> Reply {
        let opts = ExecOpts {
            max_rows: e.limits.max_rows.max(1),
            protocol: Protocol::Simple,
        };
        let sent = self.conn()?.execute(&e.explain, opts).await;
        sent.map_err(|err| self.raw_error(&err, true))
    }

    /// One control statement of the envelope.
    async fn envelope_step(&mut self, sql: &str) -> Result<(), ExecError> {
        let sent = self.conn()?.batch(sql).await;
        sent.map_err(|err| self.raw_error(&err, true))
    }

    /// The first row of a read of the session's settings.
    async fn envelope_read(&mut self, sql: &str) -> Result<Vec<Option<String>>, ExecError> {
        let opts = ExecOpts {
            max_rows: 1,
            protocol: Protocol::Simple,
        };
        let sent = self.conn()?.execute(sql, opts).await;
        match sent {
            Ok(ExecSummary { mut rows, .. }) if !rows.is_empty() => Ok(rows.swap_remove(0)),
            Ok(_) => Err(ExecError::of(ExecErrorKind::Internal)),
            Err(err) => Err(self.raw_error(&err, true)),
        }
    }

    /// The status shows a transaction (ours, or the user's around our savepoint).
    fn envelope_in_tx(&mut self) -> bool {
        self.live
            .as_mut()
            .is_some_and(|l| l.raw().tx_status() != TxStatus::Idle)
    }

    /// Closes what `Open` opened; a failure breaks the session.
    async fn envelope_close(&mut self, statements: &[&str]) -> Result<(), ExecError> {
        for sql in statements {
            if let Err(err) = self.envelope_step(sql).await {
                self.broken.get_or_insert(ErrClass::Internal);
                return Err(err);
            }
        }
        Ok(())
    }

    /// PostgreSQL: `BEGIN … READ ONLY`, the limits, the `EXPLAIN`, `ROLLBACK`.
    async fn pg_transaction(&mut self, e: &ExplainEnvelope) -> Reply {
        self.envelope_step("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY NOT DEFERRABLE")
            .await?;
        if !self.envelope_in_tx() {
            return Err(ExecError::of(ExecErrorKind::ReadOnlyDenied(
                DenyLayer::Transaction,
            )));
        }
        let inside = self.pg_inside(e, false).await;
        let closed = if self.envelope_in_tx() {
            self.envelope_close(&["ROLLBACK"]).await
        } else {
            Ok(())
        };
        match (inside, closed) {
            (Ok(rows), Ok(())) => Ok(rows),
            (Err(err), _) | (Ok(_), Err(err)) => Err(err),
        }
    }

    /// PostgreSQL inside the user's transaction: a savepoint made read-only, rolled back to.
    async fn pg_savepoint(&mut self, e: &ExplainEnvelope) -> Reply {
        self.envelope_step("SAVEPOINT hv_explain").await?;
        let inside = self.pg_inside(e, true).await;
        let closed = if self.envelope_in_tx() {
            self.envelope_close(&[
                "ROLLBACK TO SAVEPOINT hv_explain",
                "RELEASE SAVEPOINT hv_explain",
            ])
            .await
        } else {
            self.broken.get_or_insert(ErrClass::Internal);
            Err(ExecError::of(ExecErrorKind::Internal))
        };
        match (inside, closed) {
            (Ok(rows), Ok(())) => Ok(rows),
            (Err(err), _) | (Ok(_), Err(err)) => Err(err),
        }
    }

    /// Inside PostgreSQL's envelope: the settings now, the limits (never raised), the
    /// `EXPLAIN`.
    async fn pg_inside(&mut self, e: &ExplainEnvelope, savepoint: bool) -> Reply {
        let row = self
            .envelope_read(
                "SELECT (SELECT setting FROM pg_settings WHERE name = 'statement_timeout'), \
                 (SELECT setting FROM pg_settings WHERE name = 'lock_timeout')",
            )
            .await?;
        let (Some(statement), Some(lock)) = (whole(row.first()), whole(row.get(1))) else {
            return Err(ExecError::of(ExecErrorKind::Internal));
        };
        if savepoint {
            self.envelope_step("SET LOCAL transaction_read_only = on")
                .await?;
        }
        let statement = lower(
            statement,
            u64::from(e.limits.statement_timeout_ms),
            PG_MAX_MS,
        );
        let lock = lower(lock, u64::from(e.limits.lock_timeout_ms), PG_MAX_MS);
        self.envelope_step(&format!("SET LOCAL statement_timeout = {statement}"))
            .await?;
        self.envelope_step(&format!("SET LOCAL lock_timeout = {lock}"))
            .await?;
        self.envelope_explain(e).await
    }

    /// MySQL/MariaDB: the session's limits saved and lowered, `START TRANSACTION [READ ONLY]`,
    /// the `EXPLAIN`, `ROLLBACK AND NO CHAIN NO RELEASE`, the limits restored.
    async fn my_transaction(&mut self, e: &ExplainEnvelope, family: Fam) -> Reply {
        let mysql = family == Fam::MySql;
        // Save.
        let row = self
            .envelope_read(if mysql {
                "SELECT @@SESSION.lock_wait_timeout, @@SESSION.max_execution_time"
            } else {
                "SELECT @@SESSION.lock_wait_timeout"
            })
            .await?;
        let saved = Saved {
            lock_wait_timeout: whole(row.first())
                .ok_or_else(|| ExecError::of(ExecErrorKind::Internal))?,
            max_execution_time: if mysql {
                Some(whole(row.get(1)).ok_or_else(|| ExecError::of(ExecErrorKind::Internal))?)
            } else {
                None
            },
        };
        let inside = self.my_inside(e, saved).await;
        // Close: only our transaction.
        let closed = if self.envelope_in_tx() {
            self.envelope_close(&["ROLLBACK AND NO CHAIN NO RELEASE"])
                .await
        } else {
            Ok(())
        };
        // Restore: Save succeeded; the literal values read back.
        let restored = if self.broken.is_none() {
            let mut sql = format!(
                "SET SESSION lock_wait_timeout = {}",
                saved.lock_wait_timeout
            );
            if let Some(m) = saved.max_execution_time {
                sql.push_str(&format!(", max_execution_time = {m}"));
            }
            self.envelope_step(&sql).await
        } else {
            Ok(())
        };
        match (inside, closed, restored) {
            (Ok(rows), Ok(()), Ok(())) => Ok(rows),
            (Err(err), _, _) | (Ok(_), Err(err), _) | (Ok(_), Ok(()), Err(err)) => Err(err),
        }
    }

    async fn my_inside(&mut self, e: &ExplainEnvelope, saved: Saved) -> Reply {
        let lock_s = u64::from(e.limits.lock_timeout_ms).div_ceil(1000);
        let lock = lower(saved.lock_wait_timeout, lock_s, MY_LOCK_MAX_S);
        self.envelope_step(&format!("SET SESSION lock_wait_timeout = {lock}"))
            .await?;
        if e.analyze
            && let Some(current) = saved.max_execution_time
        {
            let ms = lower(
                current,
                u64::from(e.limits.statement_timeout_ms),
                u64::from(u32::MAX),
            );
            self.envelope_step(&format!("SET SESSION max_execution_time = {ms}"))
                .await?;
        }
        self.envelope_step("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .await?;
        let open = match e.access {
            EnvelopeAccess::ReadOnly => "START TRANSACTION READ ONLY",
            EnvelopeAccess::ReadWrite => "START TRANSACTION",
        };
        self.envelope_step(open).await?;
        if !self.envelope_in_tx() {
            return Err(ExecError::of(ExecErrorKind::ReadOnlyDenied(
                DenyLayer::Transaction,
            )));
        }
        self.envelope_explain(e).await
    }

    /// SQLite: `BEGIN`, the `EXPLAIN QUERY PLAN`, `ROLLBACK`.
    async fn sqlite_transaction(&mut self, e: &ExplainEnvelope) -> Reply {
        self.envelope_step("BEGIN").await?;
        if !self.envelope_in_tx() {
            return Err(ExecError::of(ExecErrorKind::ReadOnlyDenied(
                DenyLayer::Transaction,
            )));
        }
        let inside = self.envelope_explain(e).await;
        let closed = if self.envelope_in_tx() {
            self.envelope_close(&["ROLLBACK"]).await
        } else {
            Ok(())
        };
        match (inside, closed) {
            (Ok(rows), Ok(())) => Ok(rows),
            (Err(err), _) | (Ok(_), Err(err)) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_lowered_never_raised_and_stay_in_range() {
        assert_eq!(lower(0, 5_000, PG_MAX_MS), 5_000, "none set: ours");
        assert_eq!(
            lower(1_000, 5_000, PG_MAX_MS),
            1_000,
            "the session's is lower"
        );
        assert_eq!(lower(9_000, 5_000, PG_MAX_MS), 5_000);
        assert_eq!(lower(0, 0, PG_MAX_MS), 1, "never 0 (which means none)");
        assert_eq!(lower(0, u64::MAX, PG_MAX_MS), PG_MAX_MS);
        assert_eq!(lower(u64::MAX, u64::MAX, MY_LOCK_MAX_S), MY_LOCK_MAX_S);
    }

    #[test]
    fn only_whole_numbers_are_read_back() {
        let v = |s: &str| whole(Some(&Some(s.to_string())));
        assert_eq!(v("50"), Some(50));
        assert_eq!(v(" 7 "), Some(7));
        for bad in [
            "",
            "1; DROP TABLE t",
            "-1",
            "1.5",
            "5s",
            "99999999999999999999",
        ] {
            assert_eq!(v(bad), None, "{bad:?}");
        }
        assert_eq!(whole(Some(&None)), None);
        assert_eq!(whole(None), None);
    }
}
