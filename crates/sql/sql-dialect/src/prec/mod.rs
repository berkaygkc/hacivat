//! Precedence tables for the Pratt expression parser (SQL-PARSE-03; Task 4b owns this
//! directory: `pg.rs`, `mysql.rs`, `sqlite.rs` and `data/prec/*.toml`).
//!
//! **Stub (Task 1a):** no dialect has a table yet ([`prec_table`] is `None`), so the parser
//! cannot read an expression and leaves it to recovery (Tolerant) or rejects (Strict).

use crate::DialectId;

/// How an infix operator groups with itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Assoc {
    Left,
    Right,
    /// `a < b < c` is an error (PG comparison operators).
    NonAssoc,
}

/// One row: an operator spelling (upper-case keyword or punctuation) and its binding power.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PrecRow {
    pub op: &'static str,
    /// Higher binds tighter.
    pub power: u8,
    pub assoc: Assoc,
    /// Prefix (unary) rather than infix.
    pub prefix: bool,
}

/// A dialect's precedence table (alg/11 PARSE-03), with the session-mode variants Task 4b adds
/// (MySQL `PIPES_AS_CONCAT`, `HIGH_NOT_PRECEDENCE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PrecTable {
    pub rows: &'static [PrecRow],
}

/// The table of `d`, or `None` when it has none yet.
pub fn prec_table(d: DialectId) -> Option<&'static PrecTable> {
    let _ = d;
    None
}
