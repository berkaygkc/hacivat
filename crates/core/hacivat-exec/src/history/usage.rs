// ## m5-t01c-core
//! Completion usage (R-M5-15; `alg/12` SQL-COMPL-05 step 3 "usage"): how often an accepted
//! completion item was picked, per connection profile, in the history file's
//! `completion_usage` table (schema version 2, [`super::schema`]). Names and kinds only, never
//! values; a 14-day half-life ([`HALF_LIFE_DAYS`]); nothing leaves the machine.
//!
//! The editor (`hacivat-sql-editor`) does not depend on this crate: it records accepted items
//! through the `UsageSink` trait that `hacivat-app` implements over these functions (ADR 0010
//! `## m5-t01a`, Task 36).
//!
// ## m5-t36-usage
//! Bodies since Task 36 (the Task 1c stub recorded nothing). Every call goes through the
//! store's one writer, so a use recorded before a [`top`] is counted by it. Nothing is
//! recorded while history is off (`settings.history.enabled`: the app opens no store then, and
//! its `UsageSink` checks the setting), for a private console ([`HistoryMeta::private`],
//! checked here before anything is sent) or for a profile marked "do not record history"
//! ([`HistoryStore::set_do_not_record`], checked by the writer against the same set that drops
//! the profile's statements).
//!
//! - **Storage.** One row per (profile, kind, name), the name byte-exact (no case folding).
//!   `score` is the item's decayed use count as of `last_used_ts`, its latest use (Unix
//!   milliseconds). A use at `t` makes it
//!   `score * 2^(-(t' - last_used_ts) / H) + 2^(-(t' - t) / H)` with
//!   `t' = max(t, last_used_ts)` and `H` = [`HALF_LIFE_DAYS`]: a use counts 1 when it happens
//!   and half 14 days later, and uses that arrive out of order count the same. Nothing else is
//!   stored (no value, no statement text).
//! - **Ranking.** [`top`] decays each score to the time asked (never up: a row stamped later
//!   than that time counts as of its stamp). The decay is computed in Rust, not SQL (SQLite's
//!   math functions are a build option).
//! - **Clearing.** [`clear`] and [`HistoryStore::clear`] (R-M5-47, in the same transaction as
//!   the profile's statements) delete rows, then fold the log into the file as the history's
//!   clear does, so no copy of a cleared name stays in the log.

use std::sync::Arc;

use futures::future::BoxFuture;
use hacivat_proto::ProfileId;
// ## m5-t36-usage
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::writer::Cmd;
use super::{HistoryError, HistoryMeta, HistoryStore};

/// The time after which a use counts half (R-M5-15).
pub const HALF_LIFE_DAYS: u32 = 14;

/// What kind of item was accepted (the completion item kinds, `sql_ide::ItemKind`, which this
/// crate cannot name; the app maps one to the other). Stored as [`UsageKind::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum UsageKind {
    Keyword,
    Schema,
    Database,
    Table,
    View,
    Column,
    Alias,
    Cte,
    Function,
    Procedure,
    Type,
    Join,
    Parameter,
    Variable,
}

impl UsageKind {
    /// The text stored in `completion_usage.kind` (ASCII, never localized).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::Schema => "schema",
            Self::Database => "database",
            Self::Table => "table",
            Self::View => "view",
            Self::Column => "column",
            Self::Alias => "alias",
            Self::Cte => "cte",
            Self::Function => "function",
            Self::Procedure => "procedure",
            Self::Type => "type",
            Self::Join => "join",
            Self::Parameter => "parameter",
            Self::Variable => "variable",
        }
    }

    // ## m5-t36-usage
    /// The kind stored as `text` ([`UsageKind::as_str`], exactly); `None` for a text this
    /// build does not know (a newer build's kind), which [`top`] skips.
    fn of_str(text: &str) -> Option<Self> {
        Some(match text {
            "keyword" => Self::Keyword,
            "schema" => Self::Schema,
            "database" => Self::Database,
            "table" => Self::Table,
            "view" => Self::View,
            "column" => Self::Column,
            "alias" => Self::Alias,
            "cte" => Self::Cte,
            "function" => Self::Function,
            "procedure" => Self::Procedure,
            "type" => Self::Type,
            "join" => Self::Join,
            "parameter" => Self::Parameter,
            "variable" => Self::Variable,
            _ => return None,
        })
    }
}

/// One accepted completion item: its kind and the catalog name it inserted (byte-exact, the
/// qualifier path joined as the item's label shows it). Never a value or a statement text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsageItem {
    pub kind: UsageKind,
    pub name: Arc<str>,
}

/// An item's decayed use count as of the time [`top`] was asked.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageScore {
    pub item: UsageItem,
    pub score: f64,
}

// ## m5-t36-usage
/// Counts one use of `item` at `at_ms` (Unix milliseconds) for `meta.profile` (the module
/// docs). Records nothing, and answers `Ok(())`, for a private console or a profile marked
/// "do not record history". `Disabled` after [`HistoryStore::shutdown`]; `Corrupt` once the
/// file turned out damaged.
pub fn record(
    store: &HistoryStore,
    meta: &HistoryMeta,
    item: UsageItem,
    at_ms: i64,
) -> BoxFuture<'static, Result<(), HistoryError>> {
    if meta.private {
        return Box::pin(async { Ok(()) });
    }
    let profile = meta.profile;
    let cmd = store.cmd.clone();
    Box::pin(HistoryStore::ask(cmd, move |reply| Cmd::UsageRecord {
        profile,
        item,
        at_ms,
        reply,
    }))
}

// ## m5-t36-usage
/// The `n` items of `profile` (of `kind`, when given) with the highest score at `now_ms`,
/// best first; equal scores by name (bytes), then by kind ([`UsageKind::as_str`]). `n == 0`
/// answers no items.
pub fn top(
    store: &HistoryStore,
    profile: ProfileId,
    kind: Option<UsageKind>,
    n: u32,
    now_ms: i64,
) -> BoxFuture<'static, Result<Vec<UsageScore>, HistoryError>> {
    let cmd = store.cmd.clone();
    Box::pin(HistoryStore::ask(cmd, move |reply| Cmd::UsageTop {
        profile,
        kind,
        n,
        now_ms,
        reply,
    }))
}

// ## m5-t36-usage
/// Deletes the usage counts of `profile`, or of every profile with `None` (Settings, "Clear
/// completion history", Task 42); answers how many rows went.
///
/// ## m5-t01c fix rounds 1–2 (R-M5-47): the same rows also go when the user clears that
/// connection's query history ([`HistoryStore::clear`], in its transaction since Task 36) and
/// when the profile is deleted (carry: Task 42 calls this from profile deletion).
pub fn clear(
    store: &HistoryStore,
    profile: Option<ProfileId>,
) -> BoxFuture<'static, Result<u64, HistoryError>> {
    let cmd = store.cmd.clone();
    Box::pin(HistoryStore::ask(cmd, move |reply| Cmd::UsageClear {
        profile,
        reply,
    }))
}

// ## m5-t36-usage: the writer's side (`writer::Db` runs these on its connection).

/// One day in milliseconds.
const DAY_MS: f64 = 86_400_000.0;

/// What a use counts `dt_ms` after it happened: 1 at once, half after [`HALF_LIFE_DAYS`].
/// A negative `dt_ms` (a use stamped later than the time asked) counts as 0: never more than 1.
fn decay(dt_ms: i64) -> f64 {
    let dt = dt_ms.max(0) as f64;
    (-dt / (f64::from(HALF_LIFE_DAYS) * DAY_MS)).exp2()
}

/// A stored score that cannot be one (a damaged or hand-edited row) counts as 0.
fn sane(score: f64) -> f64 {
    if score.is_finite() && score > 0.0 {
        score
    } else {
        0.0
    }
}

/// Adds one use of `kind`/`name` at `at_ms` to `profile`'s row (the module docs), in one
/// `BEGIN IMMEDIATE` transaction.
pub(super) fn write_use(
    conn: &mut Connection,
    profile: &str,
    kind: UsageKind,
    name: &str,
    at_ms: i64,
) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let old: Option<(f64, i64)> = tx
        .query_row(
            "SELECT score, last_used_ts FROM completion_usage
             WHERE data_source_id = ?1 AND kind = ?2 AND name = ?3",
            params![profile, kind.as_str(), name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (score, last) = match old {
        None => (1.0, at_ms),
        Some((score, last)) => {
            let at = last.max(at_ms);
            let score =
                sane(score) * decay(at.saturating_sub(last)) + decay(at.saturating_sub(at_ms));
            (score, at)
        }
    };
    tx.execute(
        "INSERT INTO completion_usage(data_source_id, kind, name, score, last_used_ts)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(data_source_id, kind, name) DO UPDATE SET
           score = excluded.score, last_used_ts = excluded.last_used_ts",
        params![profile, kind.as_str(), name, score, last],
    )?;
    tx.commit()
}

/// The best `n` rows of `profile` (of `kind`) at `now_ms` ([`top`]).
pub(super) fn best(
    conn: &Connection,
    profile: &str,
    kind: Option<UsageKind>,
    n: u32,
    now_ms: i64,
) -> rusqlite::Result<Vec<UsageScore>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare_cached(
        "SELECT kind, name, score, last_used_ts FROM completion_usage
         WHERE data_source_id = ?1 AND (?2 IS NULL OR kind = ?2)",
    )?;
    let rows = st.query_map(params![profile, kind.map(UsageKind::as_str)], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, f64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (kind, name, score, last) = row?;
        let Some(kind) = UsageKind::of_str(&kind) else {
            continue;
        };
        out.push(UsageScore {
            item: UsageItem {
                kind,
                name: Arc::from(name),
            },
            score: sane(score) * decay(now_ms.saturating_sub(last)),
        });
    }
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.item.name.as_bytes().cmp(b.item.name.as_bytes()))
            .then_with(|| a.item.kind.as_str().cmp(b.item.kind.as_str()))
    });
    out.truncate(usize::try_from(n).unwrap_or(usize::MAX));
    Ok(out)
}

/// Deletes the rows of `profile` (all with `None`) on `conn`, which may be a transaction
/// another delete shares ([`HistoryStore::clear`]); answers how many went.
pub(super) fn delete(conn: &Connection, profile: Option<&str>) -> rusqlite::Result<u64> {
    let n = match profile {
        Some(p) => conn.execute(
            "DELETE FROM completion_usage WHERE data_source_id = ?1",
            [p],
        )?,
        None => conn.execute("DELETE FROM completion_usage", [])?,
    };
    Ok(u64::try_from(n).unwrap_or(u64::MAX))
}
