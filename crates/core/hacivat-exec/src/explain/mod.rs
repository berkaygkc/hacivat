// ## m5-t47a-explain-model
//! Explain plans (`alg/20` HV-EXEC-13; Task 47a, R-M5-37): the checked `EXPLAIN` command
//! ([`explain_command`]), the normalized plan model ([`PlanTree`]) and its readers for
//! PostgreSQL JSON ([`normalize_pg_json`]), MySQL JSON and tree text ([`normalize_mysql`]) and
//! SQLite `EXPLAIN QUERY PLAN` rows ([`normalize_sqlite_eqp`]).
//!
//! Every other dialect, and any output a reader cannot read, is [`Plan::Raw`]: the server's
//! text, shown verbatim. Server output is untrusted: the readers never panic, and their size,
//! depth, values, details and node count are bounded ([`MAX_PLAN_BYTES`], [`MAX_PLAN_NODES`]).
//!
//! **Safety.** Only [`explain_command`] makes an [`ExplainCommand`], after the classifier and
//! the `ReadOnlyPlusExplain` policy allow it, and only [`ExplainCommand::send`] sends it: one
//! atomic session request that runs it in Hacivat's rolled-back envelope. `EXPLAIN ANALYZE` of
//! anything but a read is never built, and `ANALYZE` (like the plain `EXPLAIN` of a write)
//! always runs inside Hacivat's own transaction, rolled back ([`command`] module docs). The
//! views are Task 47b's; they cap a fetched cell before reading it (the 47b carry).

pub mod command;
mod json;
pub mod model;
pub mod mysql;
pub mod pg;
pub mod sqlite;

pub use command::{
    DEFAULT_LOCK_TIMEOUT_MS, DEFAULT_STATEMENT_TIMEOUT_MS, ExplainCommand, ExplainError,
    ExplainMode, ExplainOptions, ExplainRefusal, ExplainTicket, OpenTx, explain_command,
};
pub use hacivat_session::session::{EnvelopeAccess, EnvelopeShape};
pub use model::{
    Actual, CombineKind, Cost, ESTIMATE_OFF_RATIO, Key, MAX_NODE_MS, MAX_PLAN_BYTES,
    MAX_PLAN_NODES, NodeId, NodeTiming, ObjectName, Plan, PlanError, PlanFormat, PlanNode,
    PlanTree, PlanWarning, RawPlan, RawWhy, Value,
};
pub use mysql::{MySqlFormat, normalize_mysql};
pub use pg::normalize_pg_json;
pub use sql_safety::Actor;
pub use sqlite::{EQP_ROOT, EqpRow, eqp_raw_text, normalize_sqlite_eqp};

use sql_dialect::DialectId;

/// The plan in an `EXPLAIN`'s answer (`columns`, `rows`; `NULL` as `None`) read as `format`:
/// the normalized tree, or the text verbatim ([`Plan::Raw`]) when the format has no reader or
/// the reader fails. JSON and tree output is the first column of every row, one line each.
/// Sizes are counted before any text is built: output over [`MAX_PLAN_BYTES`] (or SQLite rows
/// over [`MAX_PLAN_NODES`]) is shown raw, cut at the limit.
pub fn normalize_rows(
    format: PlanFormat,
    dialect: DialectId,
    columns: &[String],
    rows: &[Vec<Option<String>>],
) -> Plan {
    let read: fn(&str) -> Result<PlanTree, PlanError> = match format {
        PlanFormat::SqliteEqp => {
            if rows.len() > MAX_PLAN_NODES {
                let (text, _) = rows_text(rows, false);
                return raw(text, dialect, RawWhy::Failed(PlanError::TooManyNodes));
            }
            if let Some(bytes) = over_limit(rows, false) {
                let (text, _) = rows_text(rows, false);
                return raw(text, dialect, RawWhy::Failed(PlanError::TooLarge { bytes }));
            }
            let eqp = eqp_rows(columns, rows);
            return match normalize_sqlite_eqp(&eqp) {
                Ok(tree) => Plan::Tree(tree),
                Err(e) => raw(eqp_raw_text(&eqp), dialect, RawWhy::Failed(e)),
            };
        }
        PlanFormat::Raw => {
            let why = match over_limit(rows, false) {
                Some(bytes) => RawWhy::Failed(PlanError::TooLarge { bytes }),
                None => RawWhy::NoNormalizer,
            };
            let (text, _) = rows_text(rows, false);
            return raw(text, dialect, why);
        }
        PlanFormat::PgJson => normalize_pg_json,
        PlanFormat::MySqlJson => |t: &str| normalize_mysql(t, MySqlFormat::Json),
        PlanFormat::MySqlTree => |t: &str| normalize_mysql(t, MySqlFormat::Tree),
    };
    if let Some(bytes) = over_limit(rows, true) {
        let (text, _) = rows_text(rows, true);
        return raw(text, dialect, RawWhy::Failed(PlanError::TooLarge { bytes }));
    }
    let (text, _) = rows_text(rows, true);
    match read(&text) {
        Ok(mut tree) => {
            tree.dialect = dialect;
            Plan::Tree(tree)
        }
        Err(e) => raw(text, dialect, RawWhy::Failed(e)),
    }
}

fn raw(text: String, dialect: DialectId, why: RawWhy) -> Plan {
    Plan::Raw(RawPlan {
        text: text.into(),
        dialect,
        why,
    })
}

/// The cells of a row: its first, or all of them.
fn cells(r: &[Option<String>], first_only: bool) -> &[Option<String>] {
    if first_only { &r[..r.len().min(1)] } else { r }
}

/// The length of the rows' text when it is over [`MAX_PLAN_BYTES`] (counted, not built).
fn over_limit(rows: &[Vec<Option<String>>], first_only: bool) -> Option<usize> {
    let total = rows.iter().fold(0usize, |n, r| {
        cells(r, first_only)
            .iter()
            .fold(n.saturating_add(1), |n, c| {
                n.saturating_add(c.as_deref().map_or(0, str::len))
                    .saturating_add(1)
            })
    });
    (total > MAX_PLAN_BYTES).then_some(total)
}

/// The rows as text (cells tab-separated, rows on lines), cut at [`MAX_PLAN_BYTES`] on a
/// character boundary; whether it was cut.
fn rows_text(rows: &[Vec<Option<String>>], first_only: bool) -> (String, bool) {
    let mut out = String::new();
    for (i, r) in rows.iter().enumerate() {
        if i > 0 && !push_capped(&mut out, "\n") {
            return (out, true);
        }
        for (j, c) in cells(r, first_only).iter().enumerate() {
            if j > 0 && !push_capped(&mut out, "\t") {
                return (out, true);
            }
            if !push_capped(&mut out, c.as_deref().unwrap_or_default()) {
                return (out, true);
            }
        }
    }
    (out, false)
}

/// Appends `s` while `out` stays within [`MAX_PLAN_BYTES`]; `false` when it was cut.
fn push_capped(out: &mut String, s: &str) -> bool {
    let room = MAX_PLAN_BYTES.saturating_sub(out.len());
    if s.len() <= room {
        out.push_str(s);
        return true;
    }
    let mut cut = room;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    out.push_str(&s[..cut]);
    false
}

/// SQLite's rows by column name (`id`, `parent`, `detail`). Without `id`/`parent` (SQLite
/// before 3.24: `selectid`, `order`, `from`, `detail`), or with an id that is not an integer,
/// a row is a top-level row of its own.
fn eqp_rows(columns: &[String], rows: &[Vec<Option<String>>]) -> Vec<EqpRow> {
    let col = |name: &str| columns.iter().position(|c| c.eq_ignore_ascii_case(name));
    let (id, parent) = (col("id"), col("parent"));
    let detail = col("detail").or(columns.len().checked_sub(1));
    let cell =
        |r: &Vec<Option<String>>, at: Option<usize>| at.and_then(|i| r.get(i).cloned().flatten());
    let mut out = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        let own = -(i as i64) - 1;
        let ids = (
            cell(r, id).and_then(|v| v.trim().parse::<i64>().ok()),
            cell(r, parent).and_then(|v| v.trim().parse::<i64>().ok()),
        );
        let (id, parent) = match ids {
            (Some(id), Some(parent)) => (id, parent),
            _ => (own, 0),
        };
        out.push(EqpRow {
            id,
            parent,
            detail: cell(r, detail).unwrap_or_default(),
        });
    }
    out
}

#[cfg(test)]
mod tests;
