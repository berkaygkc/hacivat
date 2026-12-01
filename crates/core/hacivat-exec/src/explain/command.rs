//! The `EXPLAIN` command for a statement (`alg/20` HV-EXEC-13 step 1, the per-DBMS matrix), the
//! checks it passes before anyone may send it, and the envelope it is sent in (Task 47a;
//! R-M5-37; fix round 1: C1, R-M5-39).
//!
//! An [`ExplainCommand`] is made only by [`explain_command`], so a command that exists has
//! passed every check below. It is an ordered, typed sequence of [`ExplainStep`]s that the
//! executor sends as one unit on one session ([`ExplainCommand::steps`]); no API answers the
//! `EXPLAIN` text on its own.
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
//!    class of `Read` ([`crate::explain_analyze_inner`]).
//! 5. The policy decides it under [`Profile::ReadOnlyPlusExplain`] for the caller's actor;
//!    anything but `Allow` is [`ExplainRefusal::Denied`], with one exception (R-M5-39): the
//!    plain `EXPLAIN` of an `INSERT`, `UPDATE`, `DELETE`, `MERGE` (MySQL `REPLACE`) is built
//!    when the **only** reason against it, for the statement alone and for the `EXPLAIN`, is
//!    `WriteData`, on PostgreSQL, MySQL 8.0+, MariaDB 10.6+ or SQLite with a known version.
//!    Every other reason (an unknown function, dynamic SQL, a sequence, a lock, files or the
//!    network, a schema change, session state, an unbounded write) still refuses it.
//!
//! **The envelope (C1; the D-062 rolled-back wrap, read-only).** Server functions may still run
//! during an `EXPLAIN ANALYZE` of a read (an operator, a cast, a view's function Hacivat cannot
//! see into) and while planning; the read-only transaction refuses their writes and the
//! rollback undoes what it does not refuse:
//!
//! - PostgreSQL: `BEGIN READ ONLY`, `SET LOCAL statement_timeout`, `SET LOCAL lock_timeout`,
//!   the `EXPLAIN`, `ROLLBACK`.
//! - MySQL, MariaDB: the session's `lock_wait_timeout` saved and lowered,
//!   `START TRANSACTION READ ONLY`, the `EXPLAIN`, `ROLLBACK`, `lock_wait_timeout` restored.
//! - SQLite: `BEGIN`, the `EXPLAIN QUERY PLAN`, `ROLLBACK`.
//!
//! `ANALYZE` and the plain `EXPLAIN` of a write are **always** enveloped, so they are refused
//! inside an open user transaction ([`ExplainRefusal::InOpenTransaction`]: the envelope would
//! end it, and v1 has no savepoint path). The plain `EXPLAIN` of a read inside an open user
//! transaction is the bare `EXPLAIN` (it runs in the user's transaction, as the read itself
//! would); PostgreSQL-wire servers and ClickHouse, which only ever get the plain `EXPLAIN` of a
//! read, get it bare.

use sql_dialect::{DialectId, ServerVersion};
use sql_safety::{
    Actor, ClassifyCtx, Expect, GateClass, Profile, Reason, ReasonCode, SafetyReport, StmtKind,
    Verdict, classify, decide, gate_class,
};

use super::model::{Plan, PlanFormat};
use super::normalize_rows;
use crate::explain_wrap::explain_analyze_inner;
use crate::gate::reads_only;

/// What the `EXPLAIN` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExplainMode {
    /// The plan only; the statement does not run.
    Plan,
    /// `EXPLAIN ANALYZE`: the statement runs, and the plan carries what it did.
    Analyze,
}

/// Whether the session has a transaction open. The caller reads it from the session (there is
/// no default: guessing "none" would let the envelope end the user's transaction).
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
    /// PostgreSQL `statement_timeout` inside the envelope.
    pub statement_timeout_ms: u32,
    /// PostgreSQL `lock_timeout`, MySQL/MariaDB `lock_wait_timeout` (rounded up to seconds),
    /// inside the envelope.
    pub lock_timeout_ms: u32,
}

/// The envelope's default statement timeout: 5 minutes.
pub const DEFAULT_STATEMENT_TIMEOUT_MS: u32 = 300_000;
/// The envelope's default lock timeout: 5 seconds.
pub const DEFAULT_LOCK_TIMEOUT_MS: u32 = 5_000;

impl ExplainOptions {
    /// `actor` in a session whose transaction state is `open_tx`, the default limits, and no
    /// `ANALYZE` for an AI agent.
    pub fn new(actor: Actor, open_tx: OpenTx) -> Self {
        ExplainOptions {
            actor,
            open_tx,
            agent_may_analyze: false,
            statement_timeout_ms: DEFAULT_STATEMENT_TIMEOUT_MS,
            lock_timeout_ms: DEFAULT_LOCK_TIMEOUT_MS,
        }
    }
}

/// Why no `EXPLAIN` is sent.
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
    /// The command needs its envelope, and the session has a transaction open: the user
    /// finishes or rolls back the transaction first.
    InOpenTransaction,
    /// The composed command is not the `EXPLAIN` that was built.
    NotTheExplainBuilt,
    /// The policy does not allow the command (`ReadOnlyPlusExplain`), or the classifier could
    /// not analyse the text.
    Denied(Vec<Reason>),
}

/// What a step of the sequence does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepRole {
    /// Saves session state the envelope changes (MySQL `lock_wait_timeout`).
    Save,
    /// Sets the envelope's limits.
    Limit,
    /// Opens the envelope's transaction.
    Open,
    /// The `EXPLAIN`: its answer is the plan ([`ExplainCommand::plan`]).
    Explain,
    /// Rolls the envelope's transaction back.
    Close,
    /// Restores what [`StepRole::Save`] saved.
    Restore,
}

/// One statement of the sequence.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExplainStep {
    role: StepRole,
    text: String,
}

impl ExplainStep {
    pub fn role(&self) -> StepRole {
        self.role
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

/// An `EXPLAIN` that passed every check, in its envelope (the module docs). Only
/// [`explain_command`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainCommand {
    steps: Vec<ExplainStep>,
    format: PlanFormat,
    mode: ExplainMode,
    dialect: DialectId,
}

impl ExplainCommand {
    /// The statements to send, in order, as one unit on one session, each as a statement of
    /// its own (never joined into one text); the plan is the answer to the
    /// [`StepRole::Explain`] step. Once a `Save` or `Open` step was sent, the `Close` and
    /// `Restore` steps are sent whatever happened in between (a failed `EXPLAIN`, a cancel),
    /// and no other statement runs on the session before them.
    pub fn steps(&self) -> &[ExplainStep] {
        &self.steps
    }

    /// Whether the `EXPLAIN` runs inside the rolled-back envelope.
    pub fn enveloped(&self) -> bool {
        self.steps.iter().any(|s| s.role == StepRole::Open)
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

    /// The plan in the server's answer to the `Explain` step (`columns`, `rows`; `NULL` as
    /// `None`): the normalized tree, or the text verbatim when it cannot be normalized.
    pub fn plan(&self, columns: &[String], rows: &[Vec<Option<String>>]) -> Plan {
        normalize_rows(self.format, self.dialect, columns, rows)
    }
}

/// The `EXPLAIN` of `sql` (one statement) in `mode`, checked for `ctx`'s dialect and server
/// version on behalf of `opts.actor`, in its envelope (the module docs), or why none is sent.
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

    // 3. ANALYZE runs the statement: reads only, and never in the user's transaction.
    if analyze && !reads_only(&inner) {
        return Err(ExplainRefusal::AnalyzeNotRead(gate_class(stmt)));
    }

    // 4. The command as sent.
    // The newline ends a line comment the statement may end in, so nothing after this step's
    // text can ever be read as part of it (and it is classified with it).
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
    match decide(&report, Profile::ReadOnlyPlusExplain, opts.actor).verdict {
        Verdict::Allow => {}
        Verdict::Deny(reasons) | Verdict::Confirm(reasons) => {
            let lifted = dml
                && only_write_data(&reasons)
                && match decide(&inner, Profile::ReadOnlyPlusExplain, opts.actor).verdict {
                    Verdict::Allow => true,
                    Verdict::Deny(r) | Verdict::Confirm(r) => only_write_data(&r),
                };
            if !lifted {
                return Err(ExplainRefusal::Denied(reasons));
            }
        }
    }

    // The envelope.
    let needs_envelope = analyze || dml;
    if needs_envelope && opts.open_tx == OpenTx::Open {
        return Err(ExplainRefusal::InOpenTransaction);
    }
    let steps = if opts.open_tx == OpenTx::Open || format == PlanFormat::Raw {
        // Plain EXPLAIN of a read: bare (the module docs).
        vec![step(StepRole::Explain, text)]
    } else {
        envelope(dialect, text, opts).ok_or(ExplainRefusal::Unsupported { dialect, mode })?
    };
    Ok(ExplainCommand {
        steps,
        format,
        mode,
        dialect,
    })
}

fn step(role: StepRole, text: String) -> ExplainStep {
    ExplainStep { role, text }
}

/// The rolled-back, read-only envelope around `explain` (the module docs).
fn envelope(
    dialect: DialectId,
    explain: String,
    opts: &ExplainOptions,
) -> Option<Vec<ExplainStep>> {
    use StepRole::*;
    let steps = match dialect {
        DialectId::Postgres => vec![
            step(Open, "BEGIN READ ONLY".into()),
            step(
                Limit,
                format!(
                    "SET LOCAL statement_timeout = '{}ms'",
                    opts.statement_timeout_ms.max(1)
                ),
            ),
            step(
                Limit,
                format!(
                    "SET LOCAL lock_timeout = '{}ms'",
                    opts.lock_timeout_ms.max(1)
                ),
            ),
            step(Explain, explain),
            step(Close, "ROLLBACK".into()),
        ],
        DialectId::MySql | DialectId::MariaDb => vec![
            step(
                Save,
                "SET @hv_explain_lock_wait_timeout = @@SESSION.lock_wait_timeout".into(),
            ),
            step(
                Limit,
                format!(
                    "SET SESSION lock_wait_timeout = {}",
                    opts.lock_timeout_ms.div_ceil(1000).max(1)
                ),
            ),
            step(Open, "START TRANSACTION READ ONLY".into()),
            step(Explain, explain),
            step(Close, "ROLLBACK".into()),
            step(
                Restore,
                "SET SESSION lock_wait_timeout = @hv_explain_lock_wait_timeout".into(),
            ),
        ],
        DialectId::Sqlite => vec![
            step(Open, "BEGIN".into()),
            step(Explain, explain),
            step(Close, "ROLLBACK".into()),
        ],
        _ => return None,
    };
    Some(steps)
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
        (DialectId::Postgres, ExplainMode::Plan) => {
            Some(if at_least(ServerVersion::new(12, 0, 0)) {
                (
                    "EXPLAIN (FORMAT JSON, VERBOSE, SETTINGS)",
                    PlanFormat::PgJson,
                )
            } else {
                ("EXPLAIN (FORMAT JSON, VERBOSE)", PlanFormat::PgJson)
            })
        }
        (DialectId::Postgres, ExplainMode::Analyze) => Some((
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
        // PostgreSQL-wire servers and ClickHouse: the plan, shown raw.
        (DialectId::PgWire(_) | DialectId::ClickHouse, ExplainMode::Plan) => {
            Some(("EXPLAIN", PlanFormat::Raw))
        }
        _ => None,
    }
}
