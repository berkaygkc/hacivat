//! The fragment entry (P-2: M6's `ExprValidator` for WHERE / ORDER BY text; Task 4b).
//!
//! **Stub (Task 1a):** one `ERROR` node over every token with `NotImplemented`, so
//! `validate_strict` rejects it and M6 keeps its own fallback.

use sql_dialect::DialectCtx;
use sql_syntax::SyntaxKind;

use crate::{Limits, Parse, ParseMode};

/// What a fragment is parsed as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fragment {
    /// One expression (a `WHERE` filter).
    Expr,
    /// A sort list (an `ORDER BY` without the keywords).
    SortList,
}

/// Parses `text` as `frag`. Callers hop to the parse pool first.
pub fn parse_fragment(
    text: &str,
    frag: Fragment,
    ctx: &DialectCtx,
    mode: ParseMode,
    limits: Limits,
) -> Parse {
    let _ = (frag, mode, limits);
    crate::unparsed(text, ctx, SyntaxKind::ERROR)
}
