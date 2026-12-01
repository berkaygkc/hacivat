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
//! **Stub (Task 1c):** [`record`] records nothing, [`top`] answers no items and [`clear`]
//! deletes nothing. The bodies (Task 36) go through the store's one writer and keep its rules:
//! nothing is recorded while history is off (`settings.history.enabled`: the app opens no
//! store then, and its caller checks the setting, Task 36), for a private console
//! ([`HistoryMeta::private`]) or for a profile marked "do not record history"
//! ([`HistoryStore::set_do_not_record`]).

use std::sync::Arc;

use futures::future::BoxFuture;
use hacivat_proto::ProfileId;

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

/// Counts one use of `item` at `at_ms` (Unix milliseconds) for `meta.profile`. Stub: records
/// nothing and answers `Ok(())`.
pub fn record(
    store: &HistoryStore,
    meta: &HistoryMeta,
    item: UsageItem,
    at_ms: i64,
) -> BoxFuture<'static, Result<(), HistoryError>> {
    let _ = (store, meta, item, at_ms);
    Box::pin(async { Ok(()) })
}

/// The `n` items of `profile` (of `kind`, when given) with the highest score at `now_ms`,
/// best first. Stub: no items.
pub fn top(
    store: &HistoryStore,
    profile: ProfileId,
    kind: Option<UsageKind>,
    n: u32,
    now_ms: i64,
) -> BoxFuture<'static, Result<Vec<UsageScore>, HistoryError>> {
    let _ = (store, profile, kind, n, now_ms);
    Box::pin(async { Ok(Vec::new()) })
}

/// Deletes the usage counts of `profile`, or of every profile with `None` (Settings, "Clear
/// completion history", Task 42); answers how many rows went. Stub: deletes nothing.
///
/// ## m5-t01c fix rounds 1–2 (R-M5-47): from Task 36 on, the same rows will also go when the
/// user clears that connection's query history ([`HistoryStore::clear`]) and when the profile
/// is deleted. Today nothing calls this for either. Carry: Task 36 writes the body and deletes
/// the rows inside [`HistoryStore::clear`]'s transaction; Task 42 calls this from profile
/// deletion.
pub fn clear(
    store: &HistoryStore,
    profile: Option<ProfileId>,
) -> BoxFuture<'static, Result<u64, HistoryError>> {
    let _ = (store, profile);
    Box::pin(async { Ok(0) })
}
