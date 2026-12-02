//! The PostgreSQL builder rules (Task 30; the PG-wire dialects too).
//!
//! PostgreSQL's trees share the core node kinds with MySQL's, so the layouts are `core.rs`'s;
//! this file holds what only PostgreSQL has:
//!
//! - `::` casts glued on both sides (`x::int`), `[` glued to what it subscripts (`a[1]`,
//!   `ARRAY[1, 2]`), a slice's `:` glued (`e[1:2]`);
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
    // `:` is an array slice's (`e[1:2]`; psql variables are their own tokens).
    let slice = |t: &SyntaxToken| t.kind() == K::OP && t.text() == ":";
    if cast(prev) || cast(next) || slice(prev) || slice(next) || next.kind() == K::L_BRACK {
        return Some(Sep::Glue);
    }
    None
}
