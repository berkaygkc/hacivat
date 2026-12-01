//! The salsa-free facade M8 calls (P-4): the touched objects of every statement of a text,
//! parsed on the parse pool.
//!
//! **Stub (Task 1a):** `Err(TouchedError::NotImplemented)`, so M8 denies (fail closed).

use sql_catalog::CatalogView;
use sql_dialect::DialectCtx;
use sql_parser::pool::ParsePool;

use crate::context::PinnedSession;
use crate::touched::TouchedObjects;

/// Why the facade could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TouchedError {
    /// Task 22 has not written the facade.
    NotImplemented,
    /// A statement does not parse in Strict mode.
    ParseError,
    /// A parse limit was hit.
    TooComplex,
}

/// One [`TouchedObjects`] per statement of `text`.
pub fn touched_objects_for_text(
    text: &str,
    d: &DialectCtx,
    pinned: &PinnedSession,
    cat: Option<&dyn CatalogView>,
    pool: &ParsePool,
) -> Result<Vec<TouchedObjects>, TouchedError> {
    let _ = (text, d, pinned, cat, pool);
    Err(TouchedError::NotImplemented)
}
