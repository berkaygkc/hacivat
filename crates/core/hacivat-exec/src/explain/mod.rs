// ## m5-t47a-explain-model
//! Explain plans (`alg/20` HV-EXEC-13; Task 47a, R-M5-37): the checked `EXPLAIN` command
//! ([`explain_command`]), the normalized plan model ([`PlanTree`]) and its readers for
//! PostgreSQL JSON ([`normalize_pg_json`]), MySQL JSON and tree text ([`normalize_mysql`]) and
//! SQLite `EXPLAIN QUERY PLAN` rows ([`normalize_sqlite_eqp`]).
//!
//! Every other dialect, and any output a reader cannot read, is [`Plan::Raw`]: the server's
//! text, shown verbatim. Server output is untrusted: the readers never panic, and their size,
//! depth and node count are bounded ([`MAX_PLAN_BYTES`], [`MAX_PLAN_NODES`]).
//!
//! **Safety.** This module sends nothing. A caller sends only an [`ExplainCommand`]'s text,
//! and only [`explain_command`] makes one, after the classifier and the
//! `ReadOnlyPlusExplain` policy allow it; `EXPLAIN ANALYZE` of anything but a read is never
//! built ([`command`] module docs). The views are Task 47b's.

pub mod command;
mod json;
pub mod model;
pub mod mysql;
pub mod pg;
pub mod sqlite;

pub use command::{ExplainCommand, ExplainMode, ExplainRefusal, explain_command};
pub use model::{
    Actual, CombineKind, Cost, ESTIMATE_OFF_RATIO, Key, MAX_PLAN_BYTES, MAX_PLAN_NODES, NodeId,
    NodeTiming, ObjectName, Plan, PlanError, PlanFormat, PlanNode, PlanTree, PlanWarning, RawPlan,
    RawWhy, Value,
};
pub use mysql::{MySqlFormat, normalize_mysql};
pub use pg::normalize_pg_json;
pub use sql_safety::Actor;
pub use sqlite::{EQP_ROOT, EqpRow, eqp_raw_text, normalize_sqlite_eqp};

use sql_dialect::DialectId;

/// The plan in an `EXPLAIN`'s answer (`columns`, `rows`; `NULL` as `None`) read as `format`:
/// the normalized tree, or the text verbatim ([`Plan::Raw`]) when the format has no reader or
/// the reader fails. JSON and tree output is the first column of every row, one line each.
pub fn normalize_rows(
    format: PlanFormat,
    dialect: DialectId,
    columns: &[String],
    rows: &[Vec<Option<String>>],
) -> Plan {
    let read: fn(&str) -> Result<PlanTree, PlanError> = match format {
        PlanFormat::SqliteEqp => {
            let eqp = eqp_rows(columns, rows);
            return match normalize_sqlite_eqp(&eqp) {
                Ok(tree) => Plan::Tree(tree),
                Err(e) => raw(eqp_raw_text(&eqp), dialect, RawWhy::Failed(e)),
            };
        }
        PlanFormat::Raw => return raw(table_text(rows), dialect, RawWhy::NoNormalizer),
        PlanFormat::PgJson => normalize_pg_json,
        PlanFormat::MySqlJson => |t: &str| normalize_mysql(t, MySqlFormat::Json),
        PlanFormat::MySqlTree => |t: &str| normalize_mysql(t, MySqlFormat::Tree),
    };
    let text = first_column(rows);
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

fn first_column(rows: &[Vec<Option<String>>]) -> String {
    rows.iter()
        .map(|r| r.first().cloned().flatten().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

fn table_text(rows: &[Vec<Option<String>>]) -> String {
    rows.iter()
        .map(|r| {
            r.iter()
                .map(|c| c.as_deref().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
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
