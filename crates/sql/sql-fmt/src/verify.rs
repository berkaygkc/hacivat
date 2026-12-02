//! Formatter safety verification (SQL-FMT-02; Task 29): a formatted text replaces the user's only
//! if [`check`] proves it means the same. Whatever [`check`] cannot prove is refused, and the
//! statement stays verbatim (`SkipReason`, [`VerifyError::skip_reason`]).
//!
//! The steps, in order (cheap ones first; each failure is final):
//! 1. Re-lex both texts in the dialect's profile and modes, with the dialect's client commands
//!    (psql, the mysql client). An unsupported dialect, or a lexer error in either text, fails.
//! 2. **Tokens:** the non-trivia tokens are equal in kind and text. A word may differ in ASCII
//!    case only under [`AllowedChanges::KeywordCaseOnly`], only if it is a keyword of the
//!    dialect, and only where case cannot change meaning: PostgreSQL and SQLite fold unquoted
//!    names, so any keyword word may; MySQL and MariaDB keep table names and aliases
//!    case-sensitive, so only reserved words (`sql_parser::is_reserved_word`, which cannot be
//!    unquoted names) and never next to a `.`. Optimizer hints and executable comments are
//!    code (compared exactly).
//! 3. **Comments:** the same multiset of comments (line comments without trailing blanks, block
//!    comments line by line without trailing blanks).
//! 4. **Whitespace that means something:** a text ending in a line comment keeps the line break
//!    after it; a client command keeps its own line; in MySQL, MariaDB and Generic a name and
//!    the `(` after it stay glued or apart as they were (`sum (x)` is no call to the built-in).
//! 5. **PostgreSQL fingerprint** (PostgreSQL and PG-wire dialects): libpg_query's fingerprint
//!    of both texts, as [`OraclePriority::Format`] jobs. Equal fingerprints pass; a text one
//!    side parses and the other rejects fails; both rejected with the same message (compared
//!    ASCII-case-insensitively: the message names the token, whose keyword case may change)
//!    passes, since then the server rejects both too and steps 2-4 and 6 carry the proof.
//!    **The oracle unavailable, or a text over its limits, fails closed**
//!    ([`VerifyError::OracleUnavailable`]): nothing is formatted without the fingerprint.
//! 6. **PostgreSQL string continuation:** two adjacent string literals are one literal exactly
//!    when the trivia between them holds a line break and no block comment (the server's
//!    scanner rule); that must not change (this backs step 5 up when libpg_query rejects both).
//!
//! Idempotency (step 6 of SQL-FMT-02) needs the formatter: [`idempotent`].

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, lex_profile};
use sql_lexer::{LexState, Lexed, TokenFlags, TokenKind, lex_with_client};
use sql_oracle_pg::{OraclePriority, fingerprint_at, is_unavailable, over_a_limit};
use sql_text::TextSize;

use crate::build::SkipReason;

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
    /// The non-trivia tokens differ; `at` is the original's first differing token (or its end).
    NotTokenEquivalent { at: u32 },
    /// A text does not lex cleanly; `at` is the error's offset in that text.
    LexError { at: u32 },
    /// The comments differ.
    CommentLost,
    /// The text ends in a line comment that lost the line break after it.
    LineCommentJoined,
    /// A client command no longer has its own line; `at` is its offset in the original.
    ClientCommandMoved { at: u32 },
    /// MySQL/MariaDB: the blank between a name and its `(` appeared or went away (without
    /// `IGNORE_SPACE`, `sum (x)` calls a stored function `sum`, `sum(x)` the built-in); `at` is
    /// the name's offset in the original.
    CallSpacingChanged { at: u32 },
    /// libpg_query's fingerprints (or verdicts) differ.
    FingerprintChanged,
    /// Two PostgreSQL string literals were joined into one or split apart.
    ContinuationChanged,
    /// Formatting again changes the text (after [`MAX_IDEMPOTENCY_PASSES`] passes).
    NotIdempotent,
    /// libpg_query could not run, or the text is over its limits: nothing proves the change.
    OracleUnavailable,
    /// The dialect has no lexer profile.
    UnsupportedDialect,
}

impl VerifyError {
    /// The reason a statement this error refused is left verbatim.
    pub fn skip_reason(&self) -> SkipReason {
        match self {
            VerifyError::OracleUnavailable => SkipReason::OracleUnavailable,
            _ => SkipReason::VerifyFailed,
        }
    }
}

/// How many more passes of the formatter [`idempotent`] allows before it gives up (pgls: up to
/// 6 passes for comment layouts).
pub const MAX_IDEMPOTENCY_PASSES: usize = 6;

/// Whether `formatted` is a safe rewrite of `original` (module docs, steps 1-6). PostgreSQL's
/// fingerprints are format jobs ([`OraclePriority::Format`]).
pub fn check(
    original: &str,
    formatted: &str,
    ctx: &DialectCtx,
    allowed: AllowedChanges,
) -> Result<(), VerifyError> {
    check_at(original, formatted, ctx, allowed, OraclePriority::Format)
}

/// [`check`] with the fingerprint jobs at `priority` (a lint fix verifies at
/// [`OraclePriority::FixVerify`], R-M5-28).
pub fn check_at(
    original: &str,
    formatted: &str,
    ctx: &DialectCtx,
    allowed: AllowedChanges,
    priority: OraclePriority,
) -> Result<(), VerifyError> {
    let a = Lexical::of(original, ctx)?;
    let b = Lexical::of(formatted, ctx)?;
    tokens_match(&a, &b, ctx, allowed)?;
    comments_match(&a, &b)?;
    whitespace_kept(&a, &b, ctx)?;
    if is_pg(ctx.id) {
        fingerprint_equal(original, formatted, priority)?;
        continuations_kept(&a, &b)?;
    }
    Ok(())
}

/// Step 2 alone: the non-trivia tokens of `formatted` are `original`'s.
pub fn token_equivalent(
    original: &str,
    formatted: &str,
    ctx: &DialectCtx,
    allowed: AllowedChanges,
) -> Result<(), VerifyError> {
    tokens_match(
        &Lexical::of(original, ctx)?,
        &Lexical::of(formatted, ctx)?,
        ctx,
        allowed,
    )
}

/// Step 3 alone: the same comments.
pub fn comments_equal(
    original: &str,
    formatted: &str,
    ctx: &DialectCtx,
) -> Result<(), VerifyError> {
    comments_match(&Lexical::of(original, ctx)?, &Lexical::of(formatted, ctx)?)
}

/// Step 5 alone (PostgreSQL): libpg_query's fingerprints agree, failing closed. Each text is
/// one job at `priority`, so a classification can run between them.
pub fn fingerprint_equal(
    original: &str,
    formatted: &str,
    priority: OraclePriority,
) -> Result<(), VerifyError> {
    let a = fingerprint_at(original, priority);
    let cannot = |r: &Result<u64, sql_oracle_pg::PgError>| {
        r.as_ref()
            .is_err_and(|e| is_unavailable(e) || over_a_limit(e))
    };
    if cannot(&a) {
        return Err(VerifyError::OracleUnavailable);
    }
    let b = fingerprint_at(formatted, priority);
    if cannot(&b) {
        return Err(VerifyError::OracleUnavailable);
    }
    match (a, b) {
        (Ok(x), Ok(y)) if x == y => Ok(()),
        (Err(x), Err(y)) if x.message.eq_ignore_ascii_case(&y.message) => Ok(()),
        _ => Err(VerifyError::FingerprintChanged),
    }
}

/// Formats `formatted` again with `format` until it stops changing, at most
/// [`MAX_IDEMPOTENCY_PASSES`] times; the stable text, or [`VerifyError::NotIdempotent`].
pub fn idempotent(
    formatted: &str,
    mut format: impl FnMut(&str) -> String,
) -> Result<String, VerifyError> {
    let mut current = formatted.to_owned();
    for _ in 0..MAX_IDEMPOTENCY_PASSES {
        let next = format(&current);
        if next == current {
            return Ok(current);
        }
        current = next;
    }
    Err(VerifyError::NotIdempotent)
}

// ---------------------------------------------------------------------------------------------

pub(crate) fn is_pg(d: DialectId) -> bool {
    matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}

/// The client whose commands a text of the dialect may hold.
pub(crate) fn client_for(d: DialectId) -> ClientFlavor {
    match d {
        DialectId::Postgres | DialectId::PgWire(_) => ClientFlavor::Psql,
        DialectId::MySql | DialectId::MariaDb => ClientFlavor::MySqlCli,
        _ => ClientFlavor::None,
    }
}

/// `text` lexed as [`check`] reads it; `UnsupportedDialect` without a profile.
pub(crate) fn lex_for(text: &str, ctx: &DialectCtx) -> Result<Lexed, VerifyError> {
    let profile = lex_profile(ctx).map_err(|_| VerifyError::UnsupportedDialect)?;
    Ok(lex_with_client(
        text,
        profile,
        ctx.modes,
        &LexState::Initial,
        client_for(ctx.id),
    ))
}

fn offset(at: TextSize) -> u32 {
    u32::from(at)
}

/// Whether token `i` is trivia for the comparison (comments are compared apart).
pub(crate) fn is_trivia(lexed: &Lexed, i: usize) -> bool {
    match lexed.kind(i) {
        TokenKind::Whitespace => !lexed.flags(i).contains(TokenFlags::BOM),
        TokenKind::Newline | TokenKind::LineComment | TokenKind::BlockComment => true,
        _ => false,
    }
}

/// One code token: kind, text, offset, and the trivia before it.
struct Code<'t> {
    kind: TokenKind,
    text: &'t str,
    start: u32,
    keyword: bool,
    /// The trivia before it holds a line break (or it is the first token).
    line_before: bool,
    /// The trivia before it holds a line break and no block comment (PostgreSQL's string
    /// continuation rule).
    continues: bool,
    /// No trivia between it and the code token before it.
    glued: bool,
}

struct Lexical<'t> {
    code: Vec<Code<'t>>,
    comments: Vec<String>,
    /// The trivia after the last code token holds a line break.
    line_after_last: bool,
    /// The last token other than blanks is a line comment (no line break after it).
    ends_in_line_comment: bool,
}

impl<'t> Lexical<'t> {
    fn of(text: &'t str, ctx: &DialectCtx) -> Result<Self, VerifyError> {
        let lexed = lex_for(text, ctx)?;
        if let Some(e) = lexed.errors().first() {
            return Err(VerifyError::LexError {
                at: offset(e.range.start()),
            });
        }
        let mut code = Vec::new();
        let mut comments = Vec::new();
        let mut newline = true;
        let mut block = false;
        let mut trivia = true;
        let mut ends_in_line_comment = false;
        for i in 0..lexed.len() {
            let r = lexed.range(i);
            let t = &text[usize::from(r.start())..usize::from(r.end())];
            let kind = lexed.kind(i);
            if kind != TokenKind::Whitespace {
                ends_in_line_comment = kind == TokenKind::LineComment;
            }
            if is_trivia(&lexed, i) {
                trivia = true;
                match kind {
                    TokenKind::Newline => newline = true,
                    TokenKind::LineComment => comments.push(t.trim_end().to_owned()),
                    TokenKind::BlockComment => {
                        let lines: Vec<&str> = t.split('\n').map(str::trim_end).collect();
                        comments.push(lines.join("\n"));
                        block = true;
                        newline |= t.contains('\n');
                    }
                    _ => {}
                }
                continue;
            }
            code.push(Code {
                kind,
                text: t,
                start: offset(r.start()),
                keyword: lexed.keyword(i).is_some(),
                line_before: newline,
                continues: newline && !block,
                glued: !trivia,
            });
            newline = false;
            block = false;
            trivia = false;
        }
        comments.sort();
        Ok(Lexical {
            code,
            comments,
            line_after_last: newline,
            ends_in_line_comment,
        })
    }

    /// The end offset of the original, for a token missing from it.
    fn end(&self) -> u32 {
        self.code.last().map_or(0, |c| {
            c.start + u32::try_from(c.text.len()).unwrap_or(u32::MAX)
        })
    }
}

fn tokens_match(
    a: &Lexical<'_>,
    b: &Lexical<'_>,
    ctx: &DialectCtx,
    allowed: AllowedChanges,
) -> Result<(), VerifyError> {
    for (i, x) in a.code.iter().enumerate() {
        let Some(y) = b.code.get(i) else {
            return Err(VerifyError::NotTokenEquivalent { at: x.start });
        };
        let same = x.kind == y.kind
            && (x.text == y.text
                || (allowed == AllowedChanges::KeywordCaseOnly
                    && case_may_change(a, i, y.text, ctx)));
        if !same {
            return Err(VerifyError::NotTokenEquivalent { at: x.start });
        }
    }
    if b.code.len() > a.code.len() {
        return Err(VerifyError::NotTokenEquivalent { at: a.end() });
    }
    Ok(())
}

/// Whether the word `a.code[i]` may become `to` (step 2's case rule).
fn case_may_change(a: &Lexical<'_>, i: usize, to: &str, ctx: &DialectCtx) -> bool {
    let x = &a.code[i];
    if x.kind != TokenKind::Word || !x.keyword || !x.text.eq_ignore_ascii_case(to) {
        return false;
    }
    match ctx.id {
        // Unquoted names fold to one case: a keyword-spelled word means the same in any case.
        DialectId::Postgres | DialectId::PgWire(_) | DialectId::Sqlite => true,
        // Table names and aliases keep their case: only words that cannot be unquoted names.
        _ => {
            let dot = |j: Option<usize>| {
                j.and_then(|j| a.code.get(j))
                    .is_some_and(|c| c.kind == TokenKind::Dot)
            };
            sql_parser::is_reserved_word(ctx, x.text) && !dot(i.checked_sub(1)) && !dot(Some(i + 1))
        }
    }
}

fn comments_match(a: &Lexical<'_>, b: &Lexical<'_>) -> Result<(), VerifyError> {
    if a.comments == b.comments {
        Ok(())
    } else {
        Err(VerifyError::CommentLost)
    }
}

fn whitespace_kept(a: &Lexical<'_>, b: &Lexical<'_>, ctx: &DialectCtx) -> Result<(), VerifyError> {
    // MySQL reads a built-in function name followed by a blank as a name, not a call (unless
    // `IGNORE_SPACE`, which the lexer modes do not carry); an unknown server may be MySQL.
    if matches!(
        ctx.id,
        DialectId::MySql | DialectId::MariaDb | DialectId::Generic
    ) {
        for i in 1..a.code.len().min(b.code.len()) {
            let (x, y) = (&a.code[i], &b.code[i]);
            if x.kind == TokenKind::LParen
                && a.code[i - 1].kind == TokenKind::Word
                && x.glued != y.glued
            {
                return Err(VerifyError::CallSpacingChanged {
                    at: a.code[i - 1].start,
                });
            }
        }
    }
    if b.ends_in_line_comment && !a.ends_in_line_comment {
        return Err(VerifyError::LineCommentJoined);
    }
    let last = a.code.len().saturating_sub(1);
    for (i, (x, y)) in a.code.iter().zip(&b.code).enumerate() {
        if x.kind != TokenKind::ClientCommand {
            continue;
        }
        let after = |l: &Lexical<'_>| {
            l.code
                .get(i + 1)
                .map_or(l.line_after_last || i == last, |n| n.line_before)
        };
        if x.line_before != y.line_before || after(a) != after(b) {
            return Err(VerifyError::ClientCommandMoved { at: x.start });
        }
    }
    Ok(())
}

fn continuations_kept(a: &Lexical<'_>, b: &Lexical<'_>) -> Result<(), VerifyError> {
    for i in 1..a.code.len().min(b.code.len()) {
        let strings = |l: &Lexical<'_>| {
            l.code[i - 1].kind == TokenKind::String && l.code[i].kind == TokenKind::String
        };
        if strings(a) && strings(b) && a.code[i].continues != b.code[i].continues {
            return Err(VerifyError::ContinuationChanged);
        }
    }
    Ok(())
}
