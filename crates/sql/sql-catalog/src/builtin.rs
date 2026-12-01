//! Built-ins M4 has no snapshot for (R-M5-33): Task 34's curated function rows (names, kinds,
//! `parens` rules and signatures for MySQL, MariaDB and SQLite, `data/functions/*.toml`) and
//! SQLite's built-ins. A fallback layer only ([`crate::OverlayView`]): it fills a
//! `FnSig { args: None }` from M4's snapshot and never overrides `Some`, and it answers a name
//! the snapshot does not know; it never re-layers `pg_catalog`.
//!
//! - **PostgreSQL** (and the forks with its catalog): no layer. PostgreSQL's built-ins are
//!   `pg_catalog`'s routines, which M4's snapshots carry with their arguments, so this layer
//!   answers `Missing` and never changes an answer.
//! - **MySQL, MariaDB, SQLite**: the curated rows. Until Task 34 ships them,
//!   [`BuiltinLayer::for_dialect`] has none and answers `Unknown(NotLoaded)` (fail closed: a
//!   function miss is never a fact without them).
//! - Every other dialect: `Unknown(NotLoaded)`.
//!
//! Rows are keyed with the dialect's routine rule (`FoldRule::for_names(…, Routine)`); a
//! built-in is called unqualified, so its `FnSig::schema` is empty.

use std::collections::BTreeMap;
use std::sync::Arc;

use sql_dialect::{DialectId, PgWireFlavor};
use sql_ident::key::{FoldRule, IdentCtx, IdentKey, NameClass};

use crate::lookup::{Lookup, MissingReason, UnknownReason};
use crate::types::FnSig;

/// The curated built-in rows of one dialect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinLayer {
    pub dialect: DialectId,
    rows: Rows,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Rows {
    /// The dialect's built-ins come from M4's snapshots: no layer.
    FromSnapshot,
    /// The curated rows are not loaded.
    NotLoaded,
    /// The curated rows, by routine key, and all of them in name order.
    Loaded {
        by_name: Arc<BTreeMap<IdentKey, Arc<[FnSig]>>>,
        all: Arc<[FnSig]>,
    },
}

/// Whether `d`'s built-ins are `pg_catalog`'s, from M4's snapshots.
fn from_snapshot(d: DialectId) -> bool {
    matches!(
        d,
        DialectId::Postgres | DialectId::PgWire(PgWireFlavor::Timescale | PgWireFlavor::Yugabyte)
    )
}

impl BuiltinLayer {
    /// The layer of `dialect`: none for PostgreSQL (its built-ins are `pg_catalog`'s), and no
    /// curated rows yet for the others (Task 34 ships them).
    pub fn for_dialect(dialect: DialectId) -> Self {
        BuiltinLayer {
            dialect,
            rows: if from_snapshot(dialect) {
                Rows::FromSnapshot
            } else {
                Rows::NotLoaded
            },
        }
    }

    /// The layer holding `rows` (Task 34's curated rows; tests). Rows are keyed by their name
    /// under `dialect`'s routine rule; a dialect without a pinned rule, or PostgreSQL, gets no
    /// rows (the same layer as [`Self::for_dialect`]).
    pub fn from_rows(dialect: DialectId, rows: impl IntoIterator<Item = FnSig>) -> Self {
        let ctx = IdentCtx::new(dialect);
        let rule = match FoldRule::for_names(dialect, &ctx, NameClass::Routine) {
            Some(rule) if !from_snapshot(dialect) => rule,
            _ => return Self::for_dialect(dialect),
        };
        let mut by_name: BTreeMap<IdentKey, Vec<FnSig>> = BTreeMap::new();
        for row in rows {
            by_name.entry(rule.key(&row.name)).or_default().push(row);
        }
        let all: Vec<FnSig> = by_name.values().flatten().cloned().collect();
        BuiltinLayer {
            dialect,
            rows: Rows::Loaded {
                by_name: Arc::new(by_name.into_iter().map(|(k, v)| (k, v.into())).collect()),
                all: all.into(),
            },
        }
    }

    /// The built-in overloads of `name` (keyed with the dialect's routine rule).
    pub fn functions(&self, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        match &self.rows {
            Rows::FromSnapshot => Lookup::Missing(MissingReason::NotFound),
            Rows::NotLoaded => Lookup::Unknown(UnknownReason::NotLoaded),
            Rows::Loaded { by_name, .. } => match by_name.get(name) {
                Some(sigs) => Lookup::Found(sigs.clone()),
                None => Lookup::Missing(MissingReason::NotFound),
            },
        }
    }

    /// Every built-in routine.
    pub fn all_functions(&self) -> Lookup<Arc<[FnSig]>> {
        match &self.rows {
            Rows::FromSnapshot => Lookup::Found(Arc::from([])),
            Rows::NotLoaded => Lookup::Unknown(UnknownReason::NotLoaded),
            Rows::Loaded { all, .. } => Lookup::Found(all.clone()),
        }
    }

    /// `sigs` with every name-only signature filled from this layer's rows of the same name
    /// (all their overloads, in the snapshot's schema); a known signature is kept as it is.
    /// `None` when nothing changes (no allocation).
    pub(crate) fn fill(&self, sigs: &[FnSig], rule: FoldRule) -> Option<Arc<[FnSig]>> {
        let Rows::Loaded { by_name, .. } = &self.rows else {
            return None;
        };
        let curated = |s: &FnSig| -> Option<&Arc<[FnSig]>> {
            if s.is_name_only() {
                by_name.get(rule.key(&s.name).as_str())
            } else {
                None
            }
        };
        if !sigs.iter().any(|s| curated(s).is_some()) {
            return None;
        }
        let mut out: Vec<FnSig> = Vec::with_capacity(sigs.len());
        for s in sigs {
            match curated(s) {
                Some(rows) => out.extend(rows.iter().map(|r| FnSig {
                    schema: s.schema.clone(),
                    ..r.clone()
                })),
                None => out.push(s.clone()),
            }
        }
        Some(out.into())
    }
}
