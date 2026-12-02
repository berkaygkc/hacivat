//! The `EXPLAIN` command for a statement (`alg/20` HV-EXEC-13 step 1, the per-DBMS matrix), the
//! checks it passes before anyone may send it, and the envelope it is sent in (Task 47a;
//! R-M5-37; fix round 1: C1, R-M5-39; fix round 2: I-1, R-M5-39a).
//!
//! An [`ExplainCommand`] is made only by [`explain_command`], so a command that exists has
//! passed every check below. It is sent only by [`ExplainCommand::send`], as one atomic,
//! non-retryable session request (`hacivat_session`'s `Request::Explain`, the envelope's
//! contract in `hacivat_session::session::envelope`): the session runs the envelope's
//! statements back to back, checks the transaction state from the protocol first, and writes
//! every statement but the `EXPLAIN` itself. No API answers the `EXPLAIN` text.
//!
//! **The checks.**
//! 1. The dialect has a form for the mode ([`ExplainRefusal::Unsupported`]); `ANALYZE` needs a
//!    known server version where the form depends on it (MySQL 8.0.18+). An AI agent never gets
//!    `ANALYZE` unless the caller passes [`ExplainOptions::agent_may_analyze`].
//! 2. The statement is classified on its own (`Expect::SingleStatement`): exactly one
//!    statement, analysed (not pre-decided), and not itself an `EXPLAIN` (`alg/20`: "EXPLAIN of
//!    a statement that is itself EXPLAIN (refuse)").
//! 3. **`ANALYZE` only of a read.** `EXPLAIN ANALYZE` runs the statement: a statement that is
//!    not a read by every field of its report ([`crate::reads_only`]) is refused with
//!    [`ExplainRefusal::AnalyzeNotRead`].
//! 4. The composed `EXPLAIN` is classified again, as sent: exactly one statement, of kind
//!    `Explain { analyze }` with `analyze` exactly the mode asked for (the statement's text
//!    cannot turn a plan into an `ANALYZE` or add a statement), and for `ANALYZE` an inner
//!    class of `Read` ([`crate::explain_analyze_inner`]). It ends with a newline, so a trailing
//!    line comment ends with it.
//! 5. The policy decides it under [`Profile::ReadOnlyPlusExplain`] for the caller's actor;
//!    anything but `Allow` is [`ExplainRefusal::Denied`] (the reasons of the statement and of
//!    the `EXPLAIN`, together), with one exception (R-M5-39): the plain `EXPLAIN` of an
//!    `INSERT`, `UPDATE`, `DELETE`, `MERGE` (MySQL `REPLACE`) is built when the **only** reason
//!    against it, for the statement alone and for the `EXPLAIN`, is `WriteData`, on PostgreSQL,
//!    MySQL 8.0+, MariaDB 10.6+ or SQLite with a known version. Every other reason (an unknown
//!    function, dynamic SQL, a sequence, a lock, files or the network, a schema change, session
//!    state, an unbounded write) still refuses it.
//!
//! **The envelope** (C1; the D-062 rolled-back wrap; [`EnvelopeShape`]). Server functions may
//! still run during an `EXPLAIN ANALYZE` of a read (an operator, a cast, a view's function
//! Hacivat cannot see into) and while planning; the read-only transaction refuses their writes
//! and the rollback undoes what it does not refuse (ADR 0006 `## m5-t47a` lists what escapes).
//!
//! - Outside a user transaction, on PostgreSQL (and its planners Timescale and Yugabyte), MySQL,
//!   MariaDB and SQLite: Hacivat's own transaction, rolled back (`Transaction`): read-only,
//!   except MySQL/MariaDB's plain `EXPLAIN` of DML (R-M5-39a: `START TRANSACTION`, read-write,
//!   because a read-only transaction refuses to plan it; the plan executes nothing). The
//!   session lowers its lock and statement timeouts for it (never raises them).
//! - Inside a user transaction, `ANALYZE` and the plain `EXPLAIN` of a write are refused
//!   ([`ExplainRefusal::InOpenTransaction`]). The plain `EXPLAIN` of a read runs in a read-only
//!   savepoint rolled back to on PostgreSQL (`Savepoint`); elsewhere it is the bare `EXPLAIN`
//!   in the user's transaction, and never for an AI agent.
//! - PostgreSQL-wire servers other than Timescale and Yugabyte, and ClickHouse, get only the
//!   plain `EXPLAIN` of a read, bare.
//!
//! - On a read-only session the session sends the `EXPLAIN` through its read-only guard, whose
//!   own rolled-back transaction is the envelope (fix round 3, I3).
//!
//! The session fetches the answer through the typed path (one prepared statement, I4) with
//! its rows capped at [`MAX_PLAN_NODES`] and its cells at [`MAX_PLAN_BYTES`]: a cut answer is
//! shown as [`PlanError::TooLarge`], never read (fix round 3, M8). A cancel
//! ([`ExplainCommand::start`]'s number) or a stop skips the rest and closes the envelope.

use std::sync::Arc;

use hacivat_session::session::envelope::exec_only;
use hacivat_session::session::{
    EnvelopeAccess, EnvelopeLimits, EnvelopeShape, EnvelopeSpec, ExecError, ExecErrorKind,
    ExplainEnvelope, Reply, Request, SessionHandle, TxError,
};
use sql_dialect::{DialectId, PgWireFlavor, ServerVersion};
use sql_safety::{
    Actor, ClassifyCtx, Expect, GateClass, Profile, Reason, ReasonCode, SafetyReport, StmtKind,
    Verdict, classify, decide, gate_class,
};

use super::model::{MAX_PLAN_BYTES, MAX_PLAN_NODES, Plan, PlanError, PlanFormat, RawPlan, RawWhy};
use super::normalize_rows;
use crate::explain_wrap::explain_analyze_inner;
use crate::gate::reads_only;
// ## m5-t47b-explain-gate (named exception, Task 47b)
use crate::gate::{ConnSafety, GateDecision, GateItem, GateReason};
use crate::params::{OffsetMap, PreparedUnit};
use crate::suppress::SuppressSet;
use crate::units::ExecUnit;

/// What the `EXPLAIN` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExplainMode {
    /// The plan only; the statement does not run.
    Plan,
    /// `EXPLAIN ANALYZE`: the statement runs, and the plan carries what it did.
    Analyze,
}

/// Whether the session has a transaction open. The caller reads it from the session (there is
/// no default); the session checks it again from the protocol before it sends anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpenTx {
    None,
    Open,
}

/// Who asks, in which session state, and the envelope's limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExplainOptions {
    pub actor: Actor,
    pub open_tx: OpenTx,
    /// Whether an AI agent may run `EXPLAIN ANALYZE` (an explicit permission; off by default).
    pub agent_may_analyze: bool,
    /// PostgreSQL `statement_timeout`, MySQL `max_execution_time` under `ANALYZE`; the session
    /// keeps its own when that is lower.
    pub statement_timeout_ms: u32,
    /// PostgreSQL `lock_timeout`, MySQL/MariaDB `lock_wait_timeout` (rounded up to seconds);
    /// the session keeps its own when that is lower.
    pub lock_timeout_ms: u32,
    /// The session's context generation the classification context came from
    /// (`SessionHandle::run_context`, read with the context): the session refuses the
    /// `EXPLAIN` with `ContextChanged` when its context moved since (fix round 4, M-c: always
    /// given).
    pub context_generation: u64,
}

/// The envelope's default statement timeout: 5 minutes.
pub const DEFAULT_STATEMENT_TIMEOUT_MS: u32 = 300_000;
/// The envelope's default lock timeout: 5 seconds.
pub const DEFAULT_LOCK_TIMEOUT_MS: u32 = 5_000;

impl ExplainOptions {
    /// `actor` in a session whose transaction state is `open_tx` and whose context
    /// (generation `context_generation`, `SessionHandle::run_context`) the classification
    /// context came from; the default limits, and no `ANALYZE` for an AI agent.
    pub fn new(actor: Actor, open_tx: OpenTx, context_generation: u64) -> Self {
        ExplainOptions {
            actor,
            open_tx,
            agent_may_analyze: false,
            statement_timeout_ms: DEFAULT_STATEMENT_TIMEOUT_MS,
            lock_timeout_ms: DEFAULT_LOCK_TIMEOUT_MS,
            context_generation,
        }
    }
}

/// Why no `EXPLAIN` is built.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExplainRefusal {
    /// The dialect has no `EXPLAIN` form for the mode (`ANALYZE` on SQLite, MariaDB, MySQL
    /// before 8.0.18 or of an unknown version; anything on SQL Server, Oracle and unknown
    /// dialects).
    Unsupported {
        dialect: DialectId,
        mode: ExplainMode,
    },
    /// The text is not exactly one statement.
    NotOneStatement,
    /// The statement is itself an `EXPLAIN`.
    AlreadyExplain,
    /// `EXPLAIN ANALYZE` would run a statement that is not a read (its gate class).
    AnalyzeNotRead(GateClass),
    /// An AI agent asked for `ANALYZE` without the permission.
    AgentAnalyzeNotPermitted,
    /// The command cannot run inside the user's open transaction: the user finishes or rolls
    /// back the transaction first.
    InOpenTransaction,
    /// The composed command is not the `EXPLAIN` that was built.
    NotTheExplainBuilt,
    /// The policy does not allow the command (`ReadOnlyPlusExplain`), or the classifier could
    /// not analyse the text: the reasons against the statement and the `EXPLAIN`.
    Denied(Vec<Reason>),
}

/// Why a sent command has no plan.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExplainError {
    /// The session's transaction state is not the one the command was built for (or a cursor,
    /// `LOCK TABLES`, MySQL `autocommit` off): nothing was sent. Build it again.
    Transaction(TxError),
    /// The session or the server refused or failed a step (the session's error; a failed
    /// rollback broke the session).
    Failed(Box<ExecError>),
}

/// An `EXPLAIN` that passed every check, in its envelope (the module docs). Only
/// [`explain_command`] makes one; only [`Self::send`] sends it. Its `Debug` leaves the text
/// out.
#[derive(Clone, PartialEq, Eq)]
pub struct ExplainCommand {
    pub(crate) explain: String,
    // ## m5-t47b-explain-gate (named exception, Task 47b)
    /// The composed `EXPLAIN`'s report (check 4): what [`Self::gate`] gives Run's gate.
    report: SafetyReport,
    shape: EnvelopeShape,
    access: EnvelopeAccess,
    open_tx: OpenTx,
    limits: EnvelopeLimits,
    context_generation: u64,
    format: PlanFormat,
    mode: ExplainMode,
    dialect: DialectId,
}

impl std::fmt::Debug for ExplainCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExplainCommand")
            .field("explain_len", &self.explain.len())
            .field("shape", &self.shape)
            .field("access", &self.access)
            .field("open_tx", &self.open_tx)
            .field("format", &self.format)
            .field("mode", &self.mode)
            .field("dialect", &self.dialect)
            .finish()
    }
}

impl ExplainCommand {
    /// The envelope it is sent in.
    pub fn shape(&self) -> EnvelopeShape {
        self.shape
    }

    /// The envelope transaction's access mode.
    pub fn access(&self) -> EnvelopeAccess {
        self.access
    }

    /// Whether the `EXPLAIN` runs inside a rolled-back envelope (a transaction or savepoint).
    pub fn enveloped(&self) -> bool {
        self.shape != EnvelopeShape::Bare
    }

    /// The output the server answers with, which [`Self::plan`] reads.
    pub fn format(&self) -> PlanFormat {
        self.format
    }

    pub fn mode(&self) -> ExplainMode {
        self.mode
    }

    pub fn dialect(&self) -> DialectId {
        self.dialect
    }

    // ## m5-t47b-explain-gate (named exception, Task 47b)
    /// Run's gate ([`crate::gate::gate`], R-M3-55) over the composed `EXPLAIN`, as Run gates the
    /// same text typed into a console and run on `conn` (production's AND-check and
    /// confirmations, the read-only rules, the console's "don't ask again" pairs `suppressed`,
    /// which production never reads). The explain views send the command only when this
    /// answers `Run`, or a `Confirm`/`Warn` the user accepted; every other decision sends
    /// nothing. It never relaxes a refusal of [`explain_command`]: the command exists only once
    /// every check above passed, and this is one more gate on top. The text stays here: the
    /// gate reads it and answers decisions and Fluent IDs only.
    pub fn gate(&self, conn: &ConnSafety, suppressed: &SuppressSet, console: u64) -> GateItem {
        let text: Arc<str> = Arc::from(self.explain.as_str());
        let prepared = PreparedUnit {
            unit: ExecUnit {
                text: text.clone(),
                doc_range: 0..text.len(),
                kind: sql_split::exec_range::UnitKind::Statement,
                suspendable: false,
                title: None,
            },
            final_text: text.clone(),
            binds: Arc::from(Vec::new()),
            masked: text,
            offsets: OffsetMap::identity(0),
        };
        let plan = crate::gate::gate(
            std::slice::from_ref(&prepared),
            std::slice::from_ref(&self.report),
            conn,
            suppressed,
            console,
        );
        // One unit, one item; anything else is no gate at all (fail closed).
        match <[GateItem; 1]>::try_from(plan.items) {
            Ok([item]) => item,
            Err(_) => GateItem {
                unit: 0,
                decision: GateDecision::Deny(GateReason::of("exec-gate-stale-classification")),
                verdict: hacivat_session::session::UnitVerdict::Unknown,
                effects: hacivat_session::session::SessionEffects::empty(),
                class: GateClass::Unknown,
                fingerprint: 0,
            },
        }
    }

    // ## m5-t47b-explain-gate (fix round 1, R-M5-68)
    /// The composed `EXPLAIN` as a confirmation shows it, with secrets masked
    /// ([`crate::mask_secrets`] in `ctx`): for display only; nothing sends it (only
    /// [`Self::start`] sends, and it sends the command, never a text).
    pub fn shown_text(&self, ctx: &sql_dialect::DialectCtx) -> Arc<str> {
        crate::params::mask_secrets(&self.explain, ctx)
    }

    /// The plan in an answer to this command (`columns`, `rows`; `NULL` as `None`): the
    /// normalized tree, or the text verbatim when it cannot be normalized.
    pub fn plan(&self, columns: &[String], rows: &[Vec<Option<String>>]) -> Plan {
        normalize_rows(self.format, self.dialect, columns, rows)
    }

    /// Sends the command on `session`, as one atomic, non-retryable request (the module
    /// docs), and reads the plan from the answer.
    pub async fn send(self, session: &SessionHandle) -> Result<Plan, ExplainError> {
        self.start(session).plan().await
    }

    /// [`Self::send`], with the request's number for a cancel (`SessionHandle::cancel`: the
    /// session then skips to closing the envelope and answers `Cancelled`).
    pub fn start(self, session: &SessionHandle) -> ExplainTicket {
        let (format, dialect) = (self.format, self.dialect);
        let envelope = ExplainEnvelope::sealed(
            exec_only::seal_for_hacivat_exec_explain(),
            EnvelopeSpec {
                explain: self.explain,
                shape: self.shape,
                access: self.access,
                analyze: self.mode == ExplainMode::Analyze,
                caller_in_tx: self.open_tx == OpenTx::Open,
                limits: self.limits,
                context_generation: self.context_generation,
            },
        );
        let ticket = session.submit(Request::Explain(envelope));
        ExplainTicket {
            seq: ticket.seq,
            reply: ticket.reply,
            format,
            dialect,
        }
    }
}

/// A sent [`ExplainCommand`].
#[derive(Debug)]
pub struct ExplainTicket {
    /// The session request's number (for `SessionHandle::cancel`).
    pub seq: u64,
    reply: tokio::sync::oneshot::Receiver<Reply>,
    format: PlanFormat,
    dialect: DialectId,
}

impl ExplainTicket {
    /// The plan in the answer. A row count or a cell over the limits makes the plan raw
    /// ([`PlanError::TooManyRows`], [`PlanError::TooLarge`]; fix round 4, M-d), never a tree
    /// read from a cut answer.
    pub async fn plan(self) -> Result<Plan, ExplainError> {
        let Ok(reply) = self.reply.await else {
            return Err(ExplainError::Failed(Box::new(ExecError::of(
                ExecErrorKind::NotConnected,
            ))));
        };
        match reply {
            Ok(answer) if answer.truncated => {
                let cut_rows = answer.row_count > answer.rows.len() as u64;
                let why = if cut_rows {
                    PlanError::TooManyRows {
                        rows: answer.row_count,
                    }
                } else {
                    PlanError::TooLarge {
                        bytes: MAX_PLAN_BYTES + 1,
                    }
                };
                Ok(Plan::Raw(RawPlan {
                    text: Arc::from(""),
                    dialect: self.dialect,
                    why: RawWhy::Failed(why),
                }))
            }
            Ok(answer) => Ok(normalize_rows(
                self.format,
                self.dialect,
                &answer.columns,
                &answer.rows,
            )),
            Err(ExecError {
                kind: ExecErrorKind::Tx(t),
                ..
            }) => Err(ExplainError::Transaction(t)),
            Err(e) => Err(ExplainError::Failed(Box::new(e))),
        }
    }
}

/// PostgreSQL and the servers that plan as it does (Timescale, Yugabyte).
fn pg_planner(dialect: DialectId) -> bool {
    matches!(
        dialect,
        DialectId::Postgres | DialectId::PgWire(PgWireFlavor::Timescale | PgWireFlavor::Yugabyte)
    )
}

/// The `EXPLAIN` of `sql` (one statement) in `mode`, checked for `ctx`'s dialect and server
/// version on behalf of `opts.actor`, in its envelope (the module docs), or why none is built.
pub fn explain_command(
    sql: &str,
    mode: ExplainMode,
    ctx: &ClassifyCtx,
    opts: &ExplainOptions,
) -> Result<ExplainCommand, ExplainRefusal> {
    let mut ctx = ctx.clone();
    ctx.expect = Expect::SingleStatement;
    let dialect = ctx.dialect.id;
    let version = ctx.dialect.version;
    let analyze = mode == ExplainMode::Analyze;

    // 1. The form, and the agent's permission.
    let (prefix, format) =
        prefix_for(dialect, version, mode).ok_or(ExplainRefusal::Unsupported { dialect, mode })?;
    if analyze && opts.actor == Actor::AiAgent && !opts.agent_may_analyze {
        return Err(ExplainRefusal::AgentAnalyzeNotPermitted);
    }

    // 2. The statement on its own.
    let inner = classify(sql, &ctx);
    let stmt = one_statement(&inner)?;
    if matches!(stmt.kind, StmtKind::Explain { .. }) {
        return Err(ExplainRefusal::AlreadyExplain);
    }
    let dml = !analyze
        && matches!(
            stmt.kind,
            StmtKind::Insert | StmtKind::Update | StmtKind::Delete | StmtKind::Merge
        )
        && dml_plan_supported(dialect, version);

    // 3. ANALYZE runs the statement: reads only.
    if analyze && !reads_only(&inner) {
        return Err(ExplainRefusal::AnalyzeNotRead(gate_class(stmt)));
    }

    // 4. The command as sent. The newline ends a line comment the statement may end in (and
    // it is classified with it).
    let text = format!("{prefix} {sql}\n");
    let report = classify(&text, &ctx);
    let cmd = one_statement(&report)?;
    if cmd.kind != (StmtKind::Explain { analyze }) {
        return Err(ExplainRefusal::NotTheExplainBuilt);
    }
    if analyze {
        match explain_analyze_inner(cmd) {
            Some(GateClass::Read) => {}
            Some(other) => return Err(ExplainRefusal::AnalyzeNotRead(other)),
            None => return Err(ExplainRefusal::NotTheExplainBuilt),
        }
    }

    // 5. The policy; the plain EXPLAIN of a write only when `WriteData` is all it says.
    let inner_reasons = match decide(&inner, Profile::ReadOnlyPlusExplain, opts.actor).verdict {
        Verdict::Allow => Vec::new(),
        Verdict::Deny(r) | Verdict::Confirm(r) => r,
    };
    match decide(&report, Profile::ReadOnlyPlusExplain, opts.actor).verdict {
        Verdict::Allow => {}
        Verdict::Deny(reasons) | Verdict::Confirm(reasons) => {
            let lifted = dml
                && only_write_data(&reasons)
                && (inner_reasons.is_empty() || only_write_data(&inner_reasons));
            if !lifted {
                let mut all = inner_reasons;
                for r in reasons {
                    if !all.contains(&r) {
                        all.push(r);
                    }
                }
                return Err(ExplainRefusal::Denied(all));
            }
        }
    }

    // The envelope.
    let shape = match opts.open_tx {
        OpenTx::None if format == PlanFormat::Raw => EnvelopeShape::Bare,
        OpenTx::None => EnvelopeShape::Transaction,
        OpenTx::Open if analyze || dml => return Err(ExplainRefusal::InOpenTransaction),
        OpenTx::Open if pg_planner(dialect) => EnvelopeShape::Savepoint,
        OpenTx::Open if opts.actor == Actor::AiAgent => {
            return Err(ExplainRefusal::InOpenTransaction);
        }
        OpenTx::Open => EnvelopeShape::Bare,
    };
    let access = if dml && matches!(dialect, DialectId::MySql | DialectId::MariaDb) {
        EnvelopeAccess::ReadWrite
    } else {
        EnvelopeAccess::ReadOnly
    };
    Ok(ExplainCommand {
        explain: text,
        // ## m5-t47b-explain-gate
        report,
        shape,
        access,
        open_tx: opts.open_tx,
        limits: EnvelopeLimits {
            statement_timeout_ms: opts.statement_timeout_ms,
            lock_timeout_ms: opts.lock_timeout_ms,
            max_rows: MAX_PLAN_NODES,
            // The normalizers read at most `MAX_PLAN_BYTES`: a longer cell is never read.
            max_cell_bytes: u32::try_from(MAX_PLAN_BYTES).unwrap_or(u32::MAX),
        },
        context_generation: opts.context_generation,
        format,
        mode,
        dialect,
    })
}

/// Every reason is `WriteData` (and there is one).
fn only_write_data(reasons: &[Reason]) -> bool {
    !reasons.is_empty() && reasons.iter().all(|r| r.code == ReasonCode::WriteData)
}

/// R-M5-39: the dialects and versions where the plain `EXPLAIN` of a write is built.
fn dml_plan_supported(dialect: DialectId, version: Option<ServerVersion>) -> bool {
    let Some(v) = version else {
        return false;
    };
    match dialect {
        DialectId::Postgres | DialectId::Sqlite => true,
        DialectId::MySql => v >= ServerVersion::new(8, 0, 0),
        DialectId::MariaDb => v >= ServerVersion::new(10, 6, 0),
        _ => false,
    }
}

/// The report's one analysed statement.
fn one_statement(r: &SafetyReport) -> Result<&sql_safety::StmtReport, ExplainRefusal> {
    if let Some(reasons) = &r.pre_decision {
        return Err(ExplainRefusal::Denied(reasons.clone()));
    }
    match r.items.as_slice() {
        [one] => Ok(one),
        _ => Err(ExplainRefusal::NotOneStatement),
    }
}

/// The command prefix and the output format per dialect (`alg/20` HV-EXEC-13 matrix), or
/// `None` where the dialect has no form for `mode`.
fn prefix_for(
    dialect: DialectId,
    version: Option<ServerVersion>,
    mode: ExplainMode,
) -> Option<(&'static str, PlanFormat)> {
    // Fail closed: a form that needs a version needs a known one.
    let at_least = |v: ServerVersion| version.is_some_and(|have| have >= v);
    match (dialect, mode) {
        // `SETTINGS` is PostgreSQL 12+; without a known version it is left out.
        (d, ExplainMode::Plan) if pg_planner(d) => {
            Some(if at_least(ServerVersion::new(12, 0, 0)) {
                (
                    "EXPLAIN (FORMAT JSON, VERBOSE, SETTINGS)",
                    PlanFormat::PgJson,
                )
            } else {
                ("EXPLAIN (FORMAT JSON, VERBOSE)", PlanFormat::PgJson)
            })
        }
        (d, ExplainMode::Analyze) if pg_planner(d) => Some((
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON, VERBOSE)",
            PlanFormat::PgJson,
        )),
        (DialectId::MySql | DialectId::MariaDb, ExplainMode::Plan) => {
            Some(("EXPLAIN FORMAT=JSON", PlanFormat::MySqlJson))
        }
        // MySQL 8.0.18+ (the tree text); MariaDB's `ANALYZE FORMAT=JSON` is v1.x.
        (DialectId::MySql, ExplainMode::Analyze) if at_least(ServerVersion::new(8, 0, 18)) => {
            Some(("EXPLAIN ANALYZE", PlanFormat::MySqlTree))
        }
        (DialectId::Sqlite, ExplainMode::Plan) => {
            Some(("EXPLAIN QUERY PLAN", PlanFormat::SqliteEqp))
        }
        // Other PostgreSQL-wire servers and ClickHouse: the plan, shown raw.
        (DialectId::PgWire(_) | DialectId::ClickHouse, ExplainMode::Plan) => {
            Some(("EXPLAIN", PlanFormat::Raw))
        }
        _ => None,
    }
}
