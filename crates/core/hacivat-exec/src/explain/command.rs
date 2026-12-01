//! The `EXPLAIN` command for a statement (`alg/20` HV-EXEC-13 step 1, the per-DBMS matrix) and
//! the checks it passes before anyone may send it (Task 47a; R-M5-37).
//!
//! An [`ExplainCommand`] is made only by [`explain_command`], so a command that exists has
//! passed every check below; its text is exactly the text that was classified.
//!
//! 1. The statement is classified on its own (`Expect::SingleStatement`): exactly one
//!    statement, analysed (not pre-decided), and not itself an `EXPLAIN` (`alg/20`: "EXPLAIN of
//!    a statement that is itself EXPLAIN (refuse)").
//! 2. **`ANALYZE` only of a read.** `EXPLAIN ANALYZE` runs the statement. This feature never
//!    sends it for a statement that is not a read by every field of its report
//!    ([`crate::reads_only`]): a write, DDL, a routine call, a lock, an unknown function, a
//!    session change or anything the classifier doubts is refused with
//!    [`ExplainRefusal::AnalyzeNotRead`]. (The Run path's D-062 rolled-back wrap is not used
//!    here.) Dialects without an `ANALYZE` form refuse the mode.
//! 3. The composed command is classified again, as sent: exactly one statement, of kind
//!    `Explain { analyze }` with `analyze` exactly the mode asked for (so the statement's text
//!    cannot turn a plan request into an `ANALYZE`, or add a statement), and for `ANALYZE` an
//!    inner class of `Read` ([`crate::explain_analyze_inner`]).
//! 4. The policy decides the command under [`Profile::ReadOnlyPlusExplain`] for the caller's
//!    actor; anything but `Allow` is [`ExplainRefusal::Denied`].
//!
//! The policy counts a plain `EXPLAIN`'s inner statement as its own effects
//! (`sql-safety/data/profiles.toml` `[read]`), so even the plan of a write is refused under
//! `ReadOnlyPlusExplain`: this feature explains reads. A plain `EXPLAIN` of a read is still not
//! side-effect-free, as the server may evaluate functions while planning (`alg/20` HV-EXEC-13
//! decision, verification/01 #10): the session runs it inside its read-only transaction on a
//! read-only connection, and the view notes that functions may run.

use sql_dialect::{DialectId, ServerVersion};
use sql_safety::{
    Actor, ClassifyCtx, Expect, GateClass, Profile, Reason, SafetyReport, StmtKind, Verdict,
    classify, decide, gate_class,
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

/// Why no `EXPLAIN` is sent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExplainRefusal {
    /// The dialect has no `EXPLAIN` form for the mode (`ANALYZE` on SQLite, MariaDB; anything
    /// on SQL Server, Oracle and unknown dialects; `ANALYZE` on MySQL before 8.0.18).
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
    /// The composed command is not the `EXPLAIN` that was built.
    NotTheExplainBuilt,
    /// The policy does not allow the command (`ReadOnlyPlusExplain`), or the classifier could
    /// not analyse the text.
    Denied(Vec<Reason>),
}

/// An `EXPLAIN` that passed every check (the module docs). Only [`explain_command`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainCommand {
    text: String,
    format: PlanFormat,
    mode: ExplainMode,
    dialect: DialectId,
}

impl ExplainCommand {
    /// The exact text to send (the text that was classified).
    pub fn text(&self) -> &str {
        &self.text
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

    /// The plan in the server's answer to this command (`columns`, `rows`; `NULL` as `None`):
    /// the normalized tree, or the text verbatim when it cannot be normalized.
    pub fn plan(&self, columns: &[String], rows: &[Vec<Option<String>>]) -> Plan {
        normalize_rows(self.format, self.dialect, columns, rows)
    }
}

/// The `EXPLAIN` of `sql` (one statement) in `mode`, checked for `ctx`'s dialect and server
/// version on behalf of `actor` (the module docs), or why none is sent.
pub fn explain_command(
    sql: &str,
    mode: ExplainMode,
    ctx: &ClassifyCtx,
    actor: Actor,
) -> Result<ExplainCommand, ExplainRefusal> {
    let mut ctx = ctx.clone();
    ctx.expect = Expect::SingleStatement;
    let dialect = ctx.dialect.id;
    let (prefix, format) = prefix_for(dialect, ctx.dialect.version, mode)
        .ok_or(ExplainRefusal::Unsupported { dialect, mode })?;

    // 1. The statement on its own.
    let inner = classify(sql, &ctx);
    let stmt = one_statement(&inner)?;
    if matches!(stmt.kind, StmtKind::Explain { .. }) {
        return Err(ExplainRefusal::AlreadyExplain);
    }
    // 2. ANALYZE runs the statement: reads only.
    if mode == ExplainMode::Analyze && !reads_only(&inner) {
        return Err(ExplainRefusal::AnalyzeNotRead(gate_class(stmt)));
    }

    // 3. The command as sent.
    let text = format!("{prefix} {sql}");
    let report = classify(&text, &ctx);
    let cmd = one_statement(&report)?;
    let analyze = mode == ExplainMode::Analyze;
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

    // 4. The policy.
    match decide(&report, Profile::ReadOnlyPlusExplain, actor).verdict {
        Verdict::Allow => Ok(ExplainCommand {
            text,
            format,
            mode,
            dialect,
        }),
        Verdict::Confirm(reasons) | Verdict::Deny(reasons) => Err(ExplainRefusal::Denied(reasons)),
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
    let at_least = |v: ServerVersion| version.is_none_or(|have| have >= v);
    match (dialect, mode) {
        // `SETTINGS` is PostgreSQL 12+; without a known version it is left out.
        (DialectId::Postgres, ExplainMode::Plan) => Some(
            if version.is_some_and(|v| v >= ServerVersion::new(12, 0, 0)) {
                (
                    "EXPLAIN (FORMAT JSON, VERBOSE, SETTINGS)",
                    PlanFormat::PgJson,
                )
            } else {
                ("EXPLAIN (FORMAT JSON, VERBOSE)", PlanFormat::PgJson)
            },
        ),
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
