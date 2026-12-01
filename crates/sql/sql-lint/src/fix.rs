//! Applying lint fixes (Task 31): only fixes that pass the formatter's verification (FMT-02)
//! are applied; PG waits for the oracle or refuses (Task 40).
//!
//! **Stub (Task 1a):** never applies anything.

use sql_dialect::DialectCtx;
use sql_syntax::Diag;

/// Which fixes to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixPick {
    /// The first fix of the diagnostic at this index.
    One(usize),
    /// The first fix of every diagnostic.
    All,
}

/// Why fixes were not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FixError {
    NotImplemented,
    /// The fixed text failed verification (never applied).
    VerifyFailed,
    /// Two fixes overlap.
    Overlap,
    /// The PG oracle was not available to verify the fix.
    OracleUnavailable,
}

/// `text` with the picked fixes of `diags` applied and verified.
pub fn apply_fixes(
    text: &str,
    diags: &[Diag],
    pick: FixPick,
    ctx: &DialectCtx,
) -> Result<String, FixError> {
    let _ = (text, diags, pick, ctx);
    Err(FixError::NotImplemented)
}
