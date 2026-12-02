//! The PostgreSQL builder rules (Task 30; the PG-wire dialects too).
//!
//! PostgreSQL's trees share the core node kinds with MySQL's, so the layouts are `core.rs`'s;
//! this file holds what only PostgreSQL has:
//!
//! - `::` casts glued on both sides (`x::int`), `[` glued to what it subscripts (`a[1]`,
//!   `ARRAY[1, 2]`), a slice kept glued (`e[1:2]`) or spaced (`e[1 : 2]`) as written;
//! - keyword case: every parser-classified keyword may change case (PostgreSQL folds unquoted
//!   names, so `verify::check` allows it for any keyword word);
//! - dollar-quoted bodies (`$body$ … $body$`), string continuations and psql variables are
//!   single tokens or kept by the printer (`needs_newline`) and are never re-spaced inside;
//!   `verify::check`'s libpg_query fingerprint (of the text as Run sends it, R-M5-69) is the
//!   final proof for every formatted statement.

use sql_syntax::{SyntaxKind as K, SyntaxToken};

use super::core::Sep;

/// PostgreSQL's own spacing of two adjacent tokens, or `None` where the shared rules apply.
pub(crate) fn spacing(prev: &SyntaxToken, next: &SyntaxToken) -> Option<Sep> {
    let cast = |t: &SyntaxToken| t.kind() == K::OP && t.text() == "::";
    // A slice's `:` written glued is one text (`core.rs`); written spaced it is spaced on both
    // sides (`e[1 : 2]`, ## m5-t30-fu: never `1: 2`).
    if cast(prev) || cast(next) || next.kind() == K::L_BRACK {
        return Some(Sep::Glue);
    }
    None
}
