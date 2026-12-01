//! Formatter safety verification (FMT-02; Task 29): re-lex; non-trivia tokens equal except the
//! ASCII case of keywords; comment multiset; line comments still end a line; PG adjacent
//! strings keep their newline; client-command lines intact; PG fingerprint equal; idempotent.
//!
//! **Stub (Task 1a):** every check fails with `NotImplemented`, so nothing formatted is applied.

use sql_dialect::DialectCtx;

/// What a change may alter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AllowedChanges {
    /// White space and line breaks only.
    WhitespaceOnly,
    /// White space and the ASCII case of keywords.
    KeywordCaseOnly,
}

/// Why a formatted text was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VerifyError {
    NotImplemented,
    NotTokenEquivalent { at: u32 },
    CommentLost,
    LineCommentJoined,
    FingerprintChanged,
    NotIdempotent,
    OracleUnavailable,
}

/// Whether `formatted` is a safe rewrite of `original`.
pub fn check(
    original: &str,
    formatted: &str,
    ctx: &DialectCtx,
    allowed: AllowedChanges,
) -> Result<(), VerifyError> {
    let _ = (original, formatted, ctx, allowed);
    Err(VerifyError::NotImplemented)
}
