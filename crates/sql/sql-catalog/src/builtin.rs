//! Built-ins M4 has no snapshot for (R-M5-33): Task 34's curated function rows (names, kinds,
//! `parens` rules and signatures for MySQL, MariaDB and SQLite, `data/functions/*.toml`) and
//! SQLite's built-ins. A fallback layer only: it fills a `FnSig { args: None }` from M4's
//! snapshot and never overrides `Some`; it never re-layers `pg_catalog`.
//!
//! **Stub (Task 1a):** no rows; every lookup is `Unknown(NotLoaded)`.

use std::sync::Arc;

use sql_dialect::DialectId;
use sql_ident::key::IdentKey;

use crate::lookup::{Lookup, UnknownReason};
use crate::types::FnSig;

/// The curated built-in rows of one dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinLayer {
    pub dialect: DialectId,
}

impl BuiltinLayer {
    /// The layer of `dialect`.
    pub fn for_dialect(dialect: DialectId) -> Self {
        BuiltinLayer { dialect }
    }

    /// The built-in overloads of `name` (keyed with the dialect's routine rule).
    pub fn functions(&self, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        let _ = name;
        Lookup::Unknown(UnknownReason::NotLoaded)
    }

    /// Every built-in routine.
    pub fn all_functions(&self) -> Lookup<Arc<[FnSig]>> {
        Lookup::Unknown(UnknownReason::NotLoaded)
    }
}
