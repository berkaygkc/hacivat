// ## m5-t47a-explain-envelope (named exception into hacivat-session; controller rulings I-1
// (fix round 2), I1–I5, M1–M5 (fix round 3) and I-A, I-B, M-a–M-e (fix round 4); ADR 0006
// `## m5-t47a`)
//! The explain envelope (`Request::Explain`): one atomic, non-retryable request that runs an
//! `EXPLAIN` inside Hacivat's own rolled-back transaction, its statements back to back with
//! nothing else interleaved (the actor runs the whole request in one step).
//!
//! `hacivat_exec::explain` builds the [`ExplainEnvelope`] after the classifier and the policy
//! allowed the `EXPLAIN` (its constructor takes a hidden seal, [`exec_only::Seal`], for that
//! crate alone; a test pins its callers); the session writes every other statement, so the
//! only text a caller supplies is the `EXPLAIN`.
//!
//! **The contract** (the actor's half is [`Core::explain_envelope`]):
//! 0. The context generation the `EXPLAIN` was classified under must still be the session's
//!    (`ContextChanged` otherwise, as a run's).
//! 1. The text must be one `EXPLAIN` statement in every lexer reading of the engine: its first
//!    keyword `EXPLAIN`, no `;` but a final one (dropped before sending), no executable
//!    comment, no client command, no unknown character, and an `ANALYZE` in its options (PG
//!    `(ANALYZE …)`, the legacy `EXPLAIN ANALYZE VERBOSE`, MySQL `EXPLAIN ANALYZE`) exactly when
//!    the envelope says `analyze` (`ReadOnlyDenied(Input)` otherwise; a PostgreSQL `U&"…"`
//!    identifier among the options is refused rather than decoded: the trusted prefix never
//!    holds one). It is sent through the
//!    extended protocol (one prepared statement), its answer read through the typed path: one
//!    result set (a second, or a skipped one, fails it and breaks the session), its rows and
//!    cells capped.
//! 2. Shapes the session refuses itself: `ANALYZE` bare or read-write; read-write on a
//!    read-only session or on another engine than MySQL/MariaDB; a savepoint off PostgreSQL.
//! 3. The transaction state is read from the protocol before anything is sent (PostgreSQL's
//!    `ReadyForQuery`, MySQL's `SERVER_STATUS_IN_TRANS`, SQLite's autocommit flag): it must be
//!    the one the caller built for, and the session's, with no open cursor (a MySQL
//!    `Transaction` envelope also needs `autocommit` on and no `LOCK TABLES`). Otherwise nothing
//!    is sent (`TxError`).
//! 4. **A read-only session** sends the `EXPLAIN` through its read-only guard (step 0b, then
//!    `readonly::open_guarded` + `OpenGuard::query`: `check_input`, the function check, the
//!    guard's own read-only transaction, the canary, `check_post`, the reset). The guard's
//!    transaction is the envelope (none is opened twice); inside it, before the statement, the
//!    session lowers its limits as below (PostgreSQL `SET LOCAL`; MySQL `SET SESSION`, which
//!    the guard's reset and replay undo; a guard that cannot end breaks the session).
//! 5. `Save` reads the session's limits; `Limit` takes the lower of the session's and the
//!    caller's, never raising one (PostgreSQL `SET LOCAL` inside the transaction; MySQL session
//!    values, restored from the literal values read back).
//! 6. A cancel of the request sets its stop signal only (as a typed request's): the stop is
//!    honoured before every step and always before the `EXPLAIN`; the server cancel goes out
//!    only for the `EXPLAIN`'s own query and fetch, once it is overdue (`Fire::OnStop`), never
//!    for a save, limit, close or restore statement. On a read-only session the watched query
//!    step is the guard's step 3, which runs the guard's post steps itself when the server
//!    refuses the `EXPLAIN` at once: a cancel can land on one of those (fail-closed: a failed
//!    guard statement discards the connection, the session is broken). The rest is skipped,
//!    the envelope closed and restored, and the request answers `Cancelled`.
//! 9. Once the session is broken (a lost connection, a second result set), nothing more is
//!    sent on its connection: no close, finish or restore (the connection is discarded).
//! 7. The `EXPLAIN` is sent only when every earlier step succeeded. `Close` is sent only when
//!    `Open` succeeded and the status shows the transaction; `Restore` only when `Save`
//!    succeeded.
//! 8. Afterwards the session must be where it was (idle, or in the user's transaction). A
//!    failed `Close`, a `Restore` that fails twice, a MySQL `START TRANSACTION` that fails after
//!    its `SET TRANSACTION ISOLATION LEVEL` was taken, or any other state breaks the session
//!    (closed and recovered by the actor), so no statement ever runs inside a transaction or
//!    with a setting of Hacivat's. On the PostgreSQL-wire servers that get the bare `EXPLAIN`
//!    inside the user's transaction (Redshift, CockroachDB), a failed `EXPLAIN` fails that
//!    transaction like any statement would: the session is then broken and reconnects (the
//!    user's transaction is lost).
//!
//! The driver's prepared route may fall back to the text protocol when a MySQL server cannot
//! prepare a statement (1295, read-write connections only). MySQL and MariaDB prepare
//! `EXPLAIN` (its command is the inner statement's), so the fallback is not reached; were it,
//! the text would still be the one statement item 1 checked. A driver-level "prepared only"
//! flag is a `QuerySpec` change across every driver (ADR 0006 `## m5-t47a`, fix round 4).

use std::sync::Arc;

use hacivat_driver::{
    ExecOpts, ExecSummary, Protocol, QueryEvent, QuerySpec, RawError, RawErrorKind, ResultEnd,
    TxStatus,
};
use hacivat_proto::{DbmsKind, ErrClass};
use hacivat_values::valfmt::{BinaryDisplay, ColumnFacts, RawText, raw_text};
use hacivat_values::{LogicalType, ValueRef};
use sql_dialect::lex_profile;
use sql_lexer::{LexState, TokenKind, lex};

use crate::meta::guard_contexts;
use crate::session::actor::Core;
use crate::session::cursor::{Fire, Watch};
use crate::session::readonly::{GuardFailure, GuardedCursor, open_guarded};
use crate::session::schema::first_keyword;
use crate::session::{DenyLayer, ExecError, ExecErrorKind, Reply, TxError};

/// The seal on [`ExplainEnvelope::sealed`]: for `hacivat_exec::explain`, which builds an
/// envelope only after the classifier and the policy allowed its `EXPLAIN`.
#[doc(hidden)]
pub mod exec_only {
    /// Proof of `hacivat_exec::explain`'s checks (see the module docs). Nothing else makes one.
    #[derive(Debug)]
    pub struct Seal(pub(super) ());

    /// The seal, for `hacivat_exec::explain::command` only (`hacivat-exec`'s test
    /// `the_seal_is_taken_only_by_the_explain_module` pins its callers).
    #[doc(hidden)]
    pub fn seal_for_hacivat_exec_explain() -> Seal {
        Seal(())
    }
}

/// The envelope around the `EXPLAIN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnvelopeShape {
    /// The `EXPLAIN` alone: a plan of a read inside the user's transaction (not PostgreSQL;
    /// MySQL/MariaDB with a lowered `lock_wait_timeout`), or on a server without an envelope
    /// (PostgreSQL-wire servers other than Timescale and Yugabyte, ClickHouse).
    Bare,
    /// Hacivat's own transaction, rolled back: the session must be idle.
    Transaction,
    /// PostgreSQL inside the user's transaction: `SAVEPOINT`, read-only, rolled back to.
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
    /// The most rows of the `EXPLAIN`'s answer kept (more: `ExecSummary::truncated`, with
    /// `row_count` past `rows.len()`).
    pub max_rows: usize,
    /// The most bytes of one cell kept (more: `ExecSummary::truncated`, the cell `NULL`).
    pub max_cell_bytes: u32,
}

/// What the caller asks for.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct EnvelopeSpec {
    /// The `EXPLAIN` statement.
    pub explain: String,
    pub shape: EnvelopeShape,
    pub access: EnvelopeAccess,
    pub analyze: bool,
    /// Whether the caller saw the session's transaction open.
    pub caller_in_tx: bool,
    pub limits: EnvelopeLimits,
    /// The session's context generation the `EXPLAIN` was classified under
    /// (`SessionHandle::run_context`).
    pub context_generation: u64,
}

/// One `EXPLAIN` in its envelope (the module docs). Its text is not readable back.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ExplainEnvelope {
    pub(crate) spec: EnvelopeSpec,
}

impl std::fmt::Debug for ExplainEnvelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = &self.spec;
        f.debug_struct("ExplainEnvelope")
            .field("explain_len", &s.explain.len())
            .field("shape", &s.shape)
            .field("access", &s.access)
            .field("analyze", &s.analyze)
            .field("caller_in_tx", &s.caller_in_tx)
            .field("limits", &s.limits)
            .field("context_generation", &s.context_generation)
            .finish()
    }
}

impl ExplainEnvelope {
    /// The envelope of `spec`, sealed (the module docs).
    #[doc(hidden)]
    pub fn sealed(_seal: exec_only::Seal, spec: EnvelopeSpec) -> Self {
        ExplainEnvelope { spec }
    }

    pub fn shape(&self) -> EnvelopeShape {
        self.spec.shape
    }

    pub fn access(&self) -> EnvelopeAccess {
        self.spec.access
    }

    pub fn analyze(&self) -> bool {
        self.spec.analyze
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

fn cancelled() -> ExecError {
    ExecError::of(ExecErrorKind::Cancelled)
}

fn internal() -> ExecError {
    ExecError::of(ExecErrorKind::Internal)
}

fn lost() -> RawError {
    RawError {
        kind: RawErrorKind::Io(std::io::ErrorKind::NotConnected),
        server: None,
    }
}

fn protocol() -> RawError {
    RawError {
        kind: RawErrorKind::Protocol,
        server: None,
    }
}

/// A whole unsigned number, or nothing (server text is never spliced into SQL unread).
fn whole(v: Option<&Option<String>>) -> Option<u64> {
    let s = v?.as_deref()?.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || s.len() > 19 {
        return None;
    }
    s.parse().ok()
}

/// A PostgreSQL time setting as `SHOW` prints it (`0`, `250ms`, `5s`, `1min`, `2h`, `1d`), in
/// milliseconds.
fn pg_ms(v: Option<&Option<String>>) -> Option<u64> {
    let s = v?.as_deref()?.trim();
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 15 {
        return None;
    }
    let n: u64 = s[..digits].parse().ok()?;
    let per = match &s[digits..] {
        "" | "ms" => 1,
        "s" => 1_000,
        "min" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    Some(n.saturating_mul(per))
}

/// First words of the statement an `EXPLAIN` explains: the options end before one.
const INNER_START: [&str; 13] = [
    "SELECT", "WITH", "INSERT", "UPDATE", "DELETE", "MERGE", "VALUES", "TABLE", "REPLACE",
    "EXECUTE", "DECLARE", "CREATE", "FOR",
];

/// The `EXPLAIN` to send: `sql` when it is one `EXPLAIN` statement in every lexer reading of
/// `kind` whose options ask for `ANALYZE` exactly when `analyze` says (module docs, 1), without
/// a final `;`.
pub(crate) fn one_explain(sql: &str, kind: DbmsKind, analyze: bool) -> Option<String> {
    if first_keyword(sql) != "EXPLAIN" {
        return None;
    }
    let mut cuts: Vec<Option<usize>> = Vec::new();
    for ctx in guard_contexts(kind) {
        let profile = lex_profile(&ctx).ok()?;
        let lexed = lex(sql, profile, ctx.modes, &LexState::Initial);
        if !lexed.errors().is_empty() {
            return None;
        }
        let sig: Vec<usize> = (0..lexed.len()).filter(|&i| !lexed.is_trivia(i)).collect();
        let word = |i: usize| -> Option<String> {
            let r = lexed.range(i);
            let text = &sql[usize::from(r.start())..usize::from(r.end())];
            match lexed.kind(i) {
                TokenKind::Word => Some(text.to_ascii_uppercase()),
                TokenKind::QuotedIdent => Some(
                    text.trim_matches(|c| c == '"' || c == '`')
                        .to_ascii_uppercase(),
                ),
                _ => None,
            }
        };
        let mut cut = None;
        let mut in_options = true;
        let mut asks_analyze = false;
        for (n, &i) in sig.iter().enumerate() {
            match lexed.kind(i) {
                TokenKind::Semicolon if n + 1 == sig.len() => {
                    cut = Some(usize::from(lexed.range(i).start()));
                }
                TokenKind::Semicolon
                | TokenKind::ExecutableComment
                | TokenKind::ClientCommand
                | TokenKind::Unknown => return None,
                _ => {}
            }
            // The options: every token after `EXPLAIN` until the inner statement starts.
            if n > 0 && in_options {
                // A `U&"…"` name is not decoded here: among the options it is refused (the
                // trusted prefix never holds one).
                if lexed.kind(i) == TokenKind::UnicodeQuotedIdent {
                    return None;
                }
                match word(i).as_deref() {
                    Some("ANALYZE" | "ANALYSE") => asks_analyze = true,
                    Some(w) if INNER_START.contains(&w) => in_options = false,
                    _ => {}
                }
            }
        }
        if asks_analyze != analyze {
            return None;
        }
        cuts.push(cut);
    }
    let first = *cuts.first()?;
    if cuts.iter().any(|c| *c != first) {
        return None;
    }
    Some(match first {
        Some(at) => sql[..at].to_string(),
        None => sql.to_string(),
    })
}

/// What `Save` read, to restore (MySQL family).
#[derive(Debug, Clone, Copy)]
struct Saved {
    lock_wait_timeout: u64,
    max_execution_time: Option<u64>,
}

/// How a fetch ended.
struct Fetched {
    reply: Result<ExecSummary, RawError>,
    completed: bool,
    end: Option<ResultEnd>,
}

/// A cell as text; `None` for SQL NULL.
fn text(v: ValueRef<'_>, logical: &LogicalType, engine: DbmsKind) -> Option<String> {
    let v = match v {
        ValueRef::Null => return None,
        ValueRef::Bytes(b) => match std::str::from_utf8(b) {
            Ok(s) => return Some(s.to_string()),
            Err(_) => v,
        },
        other => other,
    };
    let col = ColumnFacts {
        logical,
        native_name: "",
        id_like: false,
        binary: BinaryDisplay::Hex,
        engine,
    };
    match raw_text(v, &col) {
        RawText::Null => None,
        RawText::Text(t) => Some(t.to_string()),
    }
}

impl Core {
    /// Runs `e` (the module docs' contract).
    pub(crate) async fn explain_envelope(&mut self, e: &ExplainEnvelope) -> Reply {
        let s = &e.spec;
        // 0.
        if s.context_generation != self.context_generation {
            return Err(ExecError::of(ExecErrorKind::ContextChanged));
        }
        // 1.
        let Some(text) = one_explain(&s.explain, self.kind, s.analyze) else {
            return Err(ExecError::of(ExecErrorKind::ReadOnlyDenied(
                DenyLayer::Input,
            )));
        };
        // 2.
        let family = fam(self.kind);
        let mysql_family = matches!(family, Some(Fam::MySql | Fam::MariaDb));
        let refused = (s.analyze && s.shape == EnvelopeShape::Bare)
            || (s.analyze && s.access == EnvelopeAccess::ReadWrite)
            || (s.access == EnvelopeAccess::ReadWrite
                && (self.read_only || !mysql_family || s.shape != EnvelopeShape::Transaction))
            || (s.shape == EnvelopeShape::Transaction && family.is_none())
            || (s.shape == EnvelopeShape::Savepoint && family != Some(Fam::Pg));
        if refused {
            return Err(tx(TxError::Unsupported));
        }
        // 3.
        let raw = self.conn()?.tx_status();
        let real_in_tx = match raw {
            TxStatus::Idle => false,
            TxStatus::InTx => true,
            TxStatus::Failed => return Err(tx(TxError::FailedNeedsRollback)),
        };
        let session_agrees = (self.tx.status == TxStatus::Idle) == !real_in_tx;
        if real_in_tx != s.caller_in_tx || !session_agrees || self.cursor.is_some() {
            return Err(tx(TxError::InProgress));
        }
        let wants_tx = s.shape == EnvelopeShape::Savepoint;
        if s.shape != EnvelopeShape::Bare && real_in_tx != wants_tx {
            return Err(tx(TxError::InProgress));
        }
        if mysql_family {
            if s.shape == EnvelopeShape::Transaction && self.table_locks {
                return Err(tx(TxError::TableLocksHeld));
            }
            let autocommit = self.conn()?.autocommit() == Some(true) && !self.autocommit_off;
            if s.shape == EnvelopeShape::Transaction && !autocommit {
                return Err(tx(TxError::InProgress));
            }
        }
        // 4.
        if self.read_only {
            if real_in_tx {
                return Err(tx(TxError::Unsupported));
            }
            self.step0b(&text).await?;
            self.halt()?;
            let reply = self.envelope_guarded(s, &text, family).await;
            self.observe(false);
            return reply;
        }
        let reply = match (s.shape, family) {
            (EnvelopeShape::Bare, Some(f @ (Fam::MySql | Fam::MariaDb))) => {
                self.my_bare(s, &text, f).await
            }
            (EnvelopeShape::Bare, _) => self.envelope_explain(s, &text).await,
            (EnvelopeShape::Transaction, Some(Fam::Pg)) => self.pg_transaction(s, &text).await,
            (EnvelopeShape::Transaction, Some(f @ (Fam::MySql | Fam::MariaDb))) => {
                self.my_transaction(s, &text, f).await
            }
            (EnvelopeShape::Transaction, Some(Fam::Sqlite)) => {
                self.sqlite_transaction(s, &text).await
            }
            (EnvelopeShape::Savepoint, Some(Fam::Pg)) => self.pg_savepoint(s, &text).await,
            _ => Err(tx(TxError::Unsupported)),
        };
        // 8.
        let now = self.live.as_mut().map(|l| l.raw().tx_status());
        if now != Some(raw) && self.broken.is_none() {
            self.broken = Some(ErrClass::Internal);
        }
        self.observe(false);
        reply
    }

    /// 6: `Cancelled` once a stop was asked for.
    fn halt(&self) -> Result<(), ExecError> {
        if self.stop.is_requested() {
            Err(cancelled())
        } else {
            Ok(())
        }
    }

    /// The typed query of the `EXPLAIN` (one prepared statement), capped.
    fn explain_spec<'q>(s: &EnvelopeSpec, text: &'q str) -> QuerySpec<'q> {
        let rows = u32::try_from(s.limits.max_rows.max(1)).unwrap_or(u32::MAX);
        QuerySpec {
            sql: text,
            binds: &[],
            protocol: Protocol::Extended,
            suspendable: false,
            first_rows: rows,
            chunk_rows: rows,
            chunk_bytes: 16 << 20,
            cell_cap: s.limits.max_cell_bytes.max(1),
            max_result_sets: 1,
        }
    }

    /// The `EXPLAIN`, sent and read under the stop's watch (6).
    async fn envelope_explain(&mut self, s: &EnvelopeSpec, text: &str) -> Reply {
        self.halt()?;
        let mut w = self.watch(Some(Arc::clone(&self.stop)));
        let queried = match self.live.as_mut() {
            Some(live) => {
                w.guard(live.raw().query(Self::explain_spec(s, text)), Fire::OnStop)
                    .await
            }
            None => Err(lost()),
        };
        let fetched = match queried {
            Ok(()) => self.explain_fetch(&mut w, s).await,
            Err(e) => Fetched {
                reply: Err(e),
                completed: false,
                end: None,
            },
        };
        self.note_settle(&mut w);
        fetched.reply.map_err(|err| self.raw_error(&err, true))
    }

    /// Reads the open `EXPLAIN` query to its end: one result set (M-a), rows and cells capped.
    async fn explain_fetch(&mut self, w: &mut Watch, s: &EnvelopeSpec) -> Fetched {
        let kind = self.kind;
        let mut out = ExecSummary::default();
        let mut types: Vec<LogicalType> = Vec::new();
        let mut results = 0u32;
        let mut end = None;
        loop {
            let event = match self.live.as_mut() {
                Some(live) => w.guard(live.raw().next_event(), Fire::OnStop).await,
                None => Err(lost()),
            };
            let event = match event {
                Ok(event) => event,
                Err(e) => {
                    return Fetched {
                        reply: Err(e),
                        completed: false,
                        end,
                    };
                }
            };
            match event {
                QueryEvent::ResultStart(schema) => {
                    results += 1;
                    if results > 1 {
                        // More than the one statement checked ran: never used again.
                        self.broken.get_or_insert(ErrClass::Internal);
                        return Fetched {
                            reply: Err(protocol()),
                            completed: false,
                            end,
                        };
                    }
                    out.columns = schema.columns.iter().map(|c| c.name.to_string()).collect();
                    types = schema.columns.iter().map(|c| c.logical.clone()).collect();
                }
                QueryEvent::Rows(chunk) => {
                    for r in 0..chunk.rows() {
                        out.row_count += 1;
                        if out.rows.len() >= s.limits.max_rows {
                            out.truncated = true;
                            continue;
                        }
                        let mut row = Vec::with_capacity(types.len());
                        for (c, logical) in types.iter().enumerate() {
                            let cell = chunk.cell(r, c as u32);
                            if matches!(cell, ValueRef::Truncated(_)) {
                                out.truncated = true;
                                row.push(None);
                            } else {
                                row.push(text(cell, logical, kind));
                            }
                        }
                        out.rows.push(row);
                    }
                }
                QueryEvent::ResultEnd(e) => end = Some(e),
                QueryEvent::Notice(_) => {}
                QueryEvent::Done(done) => {
                    if done.skipped_result_sets > 0 {
                        self.broken.get_or_insert(ErrClass::Internal);
                        return Fetched {
                            reply: Err(protocol()),
                            completed: true,
                            end,
                        };
                    }
                    out.tx = done.tx;
                    return Fetched {
                        reply: Ok(out),
                        completed: true,
                        end,
                    };
                }
                // A query that is not suspendable never suspends.
                QueryEvent::Suspended => {
                    return Fetched {
                        reply: Err(protocol()),
                        completed: false,
                        end,
                    };
                }
            }
        }
    }

    /// A guard failure: its connection discarded when it says so.
    fn guard_failed(&mut self, failure: GuardFailure) -> ExecError {
        if let Some(class) = failure.discard {
            self.broken.get_or_insert(class);
        }
        failure.error
    }

    /// 4: the `EXPLAIN` through the read-only guard, whose transaction is the envelope; the
    /// limits lowered inside it first.
    async fn envelope_guarded(
        &mut self,
        s: &EnvelopeSpec,
        text: &str,
        family: Option<Fam>,
    ) -> Reply {
        let replay = self.env_plan().replay();
        let kind = self.kind;
        let opened = {
            let raw = self.conn()?;
            open_guarded(raw, kind, text).await
        };
        let guard = opened.map_err(|f| self.guard_failed(f))?;
        // The limits, inside the guard's transaction (trusted statements of the session's).
        let limited = match self.halt() {
            Ok(()) => match family {
                Some(Fam::Pg) => self.pg_limit(s).await,
                Some(f @ (Fam::MySql | Fam::MariaDb)) => match self.my_save(f, s.analyze).await {
                    // The guard's reset and replay undo these.
                    Ok(saved) => self.my_limit(s, saved).await,
                    Err(err) => Err(err),
                },
                _ => Ok(()),
            },
            Err(err) => Err(err),
        };
        if let Err(err) = limited.and_then(|()| self.halt()) {
            let ended = {
                let raw = self.conn()?;
                guard.abandon(raw, &replay).await
            };
            if let Err(f) = ended {
                return Err(self.guard_failed(f));
            }
            return Err(err);
        }
        let mut w = self.watch(Some(Arc::clone(&self.stop)));
        let queried: Result<GuardedCursor, GuardFailure> = match self.live.as_mut() {
            Some(live) => {
                w.guard(
                    guard.query(live.raw(), Self::explain_spec(s, text), &replay),
                    Fire::OnStop,
                )
                .await
            }
            None => Err(GuardFailure {
                error: ExecError::of(ExecErrorKind::ConnectionLost {
                    outcome_unknown: false,
                }),
                discard: Some(ErrClass::Internal),
            }),
        };
        let cursor = match queried {
            Ok(cursor) => cursor,
            Err(f) => {
                self.note_settle(&mut w);
                return Err(self.guard_failed(f));
            }
        };
        let fetched = self.explain_fetch(&mut w, s).await;
        self.note_settle(&mut w);
        // 9: a broken session's connection (its query maybe still open) is discarded unended.
        if self.broken.is_some() {
            return Err(match fetched.reply {
                Err(err) => self.raw_error(&err, true),
                Ok(_) => internal(),
            });
        }
        let finished = {
            let raw = self.conn()?;
            cursor
                .finish(raw, &replay, fetched.completed, fetched.end.as_ref())
                .await
        };
        if let Err(f) = finished {
            return Err(self.guard_failed(f));
        }
        fetched.reply.map_err(|err| self.raw_error(&err, true))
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
            Ok(_) => Err(internal()),
            Err(err) => Err(self.raw_error(&err, true)),
        }
    }

    /// The status shows a transaction (ours, or the user's around our savepoint).
    fn envelope_in_tx(&mut self) -> bool {
        self.live
            .as_mut()
            .is_some_and(|l| l.raw().tx_status() != TxStatus::Idle)
    }

    /// Closes what `Open` opened; a failure breaks the session. On a broken session nothing is
    /// sent (9): its connection, with whatever is open on it, is discarded.
    async fn envelope_close(&mut self, statements: &[&str]) -> Result<(), ExecError> {
        if self.broken.is_some() {
            return Ok(());
        }
        for sql in statements {
            if let Err(err) = self.envelope_step(sql).await {
                self.broken.get_or_insert(ErrClass::Internal);
                return Err(err);
            }
        }
        Ok(())
    }

    /// PostgreSQL: `BEGIN … READ ONLY`, the limits, the `EXPLAIN`, `ROLLBACK`.
    async fn pg_transaction(&mut self, s: &EnvelopeSpec, text: &str) -> Reply {
        self.halt()?;
        self.envelope_step("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY NOT DEFERRABLE")
            .await?;
        if !self.envelope_in_tx() {
            return Err(ExecError::of(ExecErrorKind::ReadOnlyDenied(
                DenyLayer::Transaction,
            )));
        }
        let inside = match self.pg_limit(s).await {
            Ok(()) => self.envelope_explain(s, text).await,
            Err(err) => Err(err),
        };
        let closed = if self.envelope_in_tx() {
            self.envelope_close(&["ROLLBACK"]).await
        } else {
            Ok(())
        };
        both(inside, closed)
    }

    /// PostgreSQL inside the user's transaction: a savepoint made read-only first, rolled back
    /// to (M2).
    async fn pg_savepoint(&mut self, s: &EnvelopeSpec, text: &str) -> Reply {
        self.halt()?;
        self.envelope_step("SAVEPOINT hv_explain").await?;
        let inside = match self.pg_read_only_savepoint(s).await {
            Ok(()) => self.envelope_explain(s, text).await,
            Err(err) => Err(err),
        };
        let closed = if self.envelope_in_tx() {
            self.envelope_close(&[
                "ROLLBACK TO SAVEPOINT hv_explain",
                "RELEASE SAVEPOINT hv_explain",
            ])
            .await
        } else {
            self.broken.get_or_insert(ErrClass::Internal);
            Err(internal())
        };
        both(inside, closed)
    }

    async fn pg_read_only_savepoint(&mut self, s: &EnvelopeSpec) -> Result<(), ExecError> {
        self.halt()?;
        self.envelope_step("SET LOCAL transaction_read_only = on")
            .await?;
        self.pg_limit(s).await
    }

    /// PostgreSQL `Save` and `Limit` inside a transaction: the settings now (`SHOW`: no
    /// snapshot is taken), lowered with `SET LOCAL` (never raised).
    async fn pg_limit(&mut self, s: &EnvelopeSpec) -> Result<(), ExecError> {
        self.halt()?;
        let statement = pg_ms(self.envelope_read("SHOW statement_timeout").await?.first())
            .ok_or_else(internal)?;
        self.halt()?;
        let lock =
            pg_ms(self.envelope_read("SHOW lock_timeout").await?.first()).ok_or_else(internal)?;
        let statement = lower(
            statement,
            u64::from(s.limits.statement_timeout_ms),
            PG_MAX_MS,
        );
        let lock = lower(lock, u64::from(s.limits.lock_timeout_ms), PG_MAX_MS);
        self.halt()?;
        self.envelope_step(&format!("SET LOCAL statement_timeout = {statement}"))
            .await?;
        self.halt()?;
        self.envelope_step(&format!("SET LOCAL lock_timeout = {lock}"))
            .await
    }

    /// MySQL/MariaDB `Save`: the session's limits as literal values.
    async fn my_save(
        &mut self,
        family: Fam,
        with_execution_time: bool,
    ) -> Result<Saved, ExecError> {
        self.halt()?;
        let mysql = family == Fam::MySql && with_execution_time;
        let row = self
            .envelope_read(if mysql {
                "SELECT @@SESSION.lock_wait_timeout, @@SESSION.max_execution_time"
            } else {
                "SELECT @@SESSION.lock_wait_timeout"
            })
            .await?;
        Ok(Saved {
            lock_wait_timeout: whole(row.first()).ok_or_else(internal)?,
            max_execution_time: if mysql {
                Some(whole(row.get(1)).ok_or_else(internal)?)
            } else {
                None
            },
        })
    }

    /// MySQL/MariaDB `Restore`: the literal values read back; tried twice, then the session is
    /// broken (I1).
    async fn my_restore(&mut self, saved: Saved) -> Result<(), ExecError> {
        if self.broken.is_some() {
            return Ok(());
        }
        let mut sql = format!(
            "SET SESSION lock_wait_timeout = {}",
            saved.lock_wait_timeout
        );
        if let Some(m) = saved.max_execution_time {
            sql.push_str(&format!(", max_execution_time = {m}"));
        }
        if self.envelope_step(&sql).await.is_ok() {
            return Ok(());
        }
        match self.envelope_step(&sql).await {
            Ok(()) => Ok(()),
            Err(err) => {
                self.broken.get_or_insert(ErrClass::Internal);
                Err(err)
            }
        }
    }

    /// MySQL/MariaDB `Limit`: `lock_wait_timeout` (and `max_execution_time` when saved).
    async fn my_limit(&mut self, s: &EnvelopeSpec, saved: Saved) -> Result<(), ExecError> {
        self.halt()?;
        let lock_s = u64::from(s.limits.lock_timeout_ms).div_ceil(1000);
        let lock = lower(saved.lock_wait_timeout, lock_s, MY_LOCK_MAX_S);
        self.envelope_step(&format!("SET SESSION lock_wait_timeout = {lock}"))
            .await?;
        if let Some(current) = saved.max_execution_time {
            self.halt()?;
            let ms = lower(
                current,
                u64::from(s.limits.statement_timeout_ms),
                u64::from(u32::MAX),
            );
            self.envelope_step(&format!("SET SESSION max_execution_time = {ms}"))
                .await?;
        }
        Ok(())
    }

    /// MySQL/MariaDB: the limits saved and lowered, `SET TRANSACTION ISOLATION LEVEL
    /// REPEATABLE READ`, `START TRANSACTION [READ ONLY]`, the `EXPLAIN`,
    /// `ROLLBACK AND NO CHAIN NO RELEASE`, the limits restored.
    async fn my_transaction(&mut self, s: &EnvelopeSpec, text: &str, family: Fam) -> Reply {
        let saved = self.my_save(family, s.analyze).await?;
        let inside = self.my_inside(s, text, saved).await;
        // Close: only our transaction.
        let closed = if self.envelope_in_tx() {
            self.envelope_close(&["ROLLBACK AND NO CHAIN NO RELEASE"])
                .await
        } else {
            Ok(())
        };
        let restored = self.my_restore(saved).await;
        both(both(inside, closed), restored)
    }

    async fn my_inside(&mut self, s: &EnvelopeSpec, text: &str, saved: Saved) -> Reply {
        self.my_limit(s, saved).await?;
        self.halt()?;
        self.envelope_step("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .await?;
        // M1: from here the isolation is taken for the next transaction; a `START` that does
        // not open ours would leave it to the user's: the session is broken instead (no stop
        // check between the two).
        let open = match s.access {
            EnvelopeAccess::ReadOnly => "START TRANSACTION READ ONLY",
            EnvelopeAccess::ReadWrite => "START TRANSACTION",
        };
        if let Err(err) = self.envelope_step(open).await {
            self.broken.get_or_insert(ErrClass::Internal);
            return Err(err);
        }
        if !self.envelope_in_tx() {
            self.broken.get_or_insert(ErrClass::Internal);
            return Err(ExecError::of(ExecErrorKind::ReadOnlyDenied(
                DenyLayer::Transaction,
            )));
        }
        self.envelope_explain(s, text).await
    }

    /// MySQL/MariaDB inside the user's transaction (M3): `lock_wait_timeout` saved and
    /// lowered, the `EXPLAIN`, restored.
    async fn my_bare(&mut self, s: &EnvelopeSpec, text: &str, family: Fam) -> Reply {
        let saved = self.my_save(family, false).await?;
        let inside = match self.my_limit(s, saved).await {
            Ok(()) => self.envelope_explain(s, text).await,
            Err(err) => Err(err),
        };
        let restored = self.my_restore(saved).await;
        both(inside, restored)
    }

    /// SQLite: `BEGIN`, the `EXPLAIN QUERY PLAN`, `ROLLBACK`.
    async fn sqlite_transaction(&mut self, s: &EnvelopeSpec, text: &str) -> Reply {
        self.halt()?;
        self.envelope_step("BEGIN").await?;
        if !self.envelope_in_tx() {
            return Err(ExecError::of(ExecErrorKind::ReadOnlyDenied(
                DenyLayer::Transaction,
            )));
        }
        let inside = self.envelope_explain(s, text).await;
        let closed = if self.envelope_in_tx() {
            self.envelope_close(&["ROLLBACK"]).await
        } else {
            Ok(())
        };
        both(inside, closed)
    }
}

/// The first failure of a step and the steps after it, else the answer.
fn both<T>(first: Result<T, ExecError>, then: Result<(), ExecError>) -> Result<T, ExecError> {
    match (first, then) {
        (Ok(v), Ok(())) => Ok(v),
        (Err(err), _) | (Ok(_), Err(err)) => Err(err),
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
    fn only_whole_numbers_and_pg_times_are_read_back() {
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
        let ms = |s: &str| pg_ms(Some(&Some(s.to_string())));
        assert_eq!(ms("0"), Some(0));
        assert_eq!(ms("250ms"), Some(250));
        assert_eq!(ms("5s"), Some(5_000));
        assert_eq!(ms("2min"), Some(120_000));
        assert_eq!(ms("1h"), Some(3_600_000));
        assert_eq!(ms("1d"), Some(86_400_000));
        for bad in ["", "s", "5 s", "5us", "1; SELECT", "-5s"] {
            assert_eq!(ms(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_one_explain_statement_is_sent_and_a_final_semicolon_is_dropped() {
        let pg = DbmsKind::Postgres;
        assert_eq!(
            one_explain("EXPLAIN SELECT 1;\n", pg, false).as_deref(),
            Some("EXPLAIN SELECT 1")
        );
        assert_eq!(
            one_explain("EXPLAIN SELECT 1 -- c\n", pg, false).as_deref(),
            Some("EXPLAIN SELECT 1 -- c\n")
        );
        for bad in [
            "EXPLAIN SELECT 1; COMMIT; DELETE FROM t",
            "EXPLAIN SELECT 1; DELETE FROM t;",
            "SELECT 1",
            "DELETE FROM t",
            "EXPLAIN SELECT 'a\\'; DELETE FROM t; --'",
            "EXPLAIN SELECT 'unterminated",
            "",
        ] {
            assert_eq!(one_explain(bad, pg, false), None, "{bad:?}");
        }
        let my = DbmsKind::MySql;
        assert_eq!(
            one_explain("EXPLAIN SELECT 1 /*!; DELETE FROM t */", my, false),
            None
        );
        assert_eq!(
            one_explain("EXPLAIN SELECT 1; DELETE FROM t", my, false),
            None
        );
        assert!(one_explain("EXPLAIN FORMAT=JSON SELECT 1\n", my, false).is_some());
    }

    /// I-B: the text's `ANALYZE` and the envelope's flag must agree, in every reading.
    #[test]
    fn an_analyze_in_the_text_must_match_the_flag() {
        let pg = DbmsKind::Postgres;
        for analyzing in [
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON, VERBOSE) SELECT 1",
            "EXPLAIN (ANALYZE true) SELECT 1",
            "EXPLAIN (FORMAT JSON, ANALYSE) SELECT 1",
            "EXPLAIN (\"analyze\") SELECT 1",
            "EXPLAIN ANALYZE VERBOSE SELECT 1",
            "EXPLAIN ANALYSE SELECT 1",
            "EXPLAIN VERBOSE ANALYZE SELECT 1",
        ] {
            assert_eq!(one_explain(analyzing, pg, false), None, "{analyzing}");
            assert!(one_explain(analyzing, pg, true).is_some(), "{analyzing}");
        }
        let my = DbmsKind::MySql;
        for analyzing in [
            "EXPLAIN ANALYZE SELECT 1",
            "EXPLAIN ANALYZE FORMAT=TREE SELECT 1",
            "EXPLAIN FORMAT=TREE ANALYZE SELECT 1",
        ] {
            assert_eq!(one_explain(analyzing, my, false), None, "{analyzing}");
            assert!(one_explain(analyzing, my, true).is_some(), "{analyzing}");
        }
        // A `U&` name among the options is refused, never decoded (either flag).
        for flag in [false, true] {
            assert_eq!(
                one_explain("EXPLAIN (U&\"\\0061nalyze\") SELECT 1", pg, flag),
                None
            );
        }
        // Plans: an `analyze` named inside the explained statement is not an option.
        for plan in [
            "EXPLAIN (FORMAT JSON, VERBOSE) SELECT analyze FROM t",
            "EXPLAIN SELECT 1 AS analyze",
        ] {
            assert!(one_explain(plan, pg, false).is_some(), "{plan}");
            assert_eq!(one_explain(plan, pg, true), None, "{plan}");
        }
    }
}
