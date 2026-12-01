//! The PostgreSQL (and the PG-wire servers) precedence table: `data/prec/pg.toml` (alg/11 PARSE-03; M5 Task 4b).

use std::sync::OnceLock;

use super::PrecTable;

/// The data file.
pub const SRC: &str = include_str!("../../data/prec/pg.toml");

/// The table, or `None` when the data does not parse (fail closed).
pub fn table() -> Option<&'static PrecTable> {
    static TABLE: OnceLock<Option<PrecTable>> = OnceLock::new();
    super::load(&TABLE, SRC)
}
