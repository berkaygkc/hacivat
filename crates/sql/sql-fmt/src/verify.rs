//! Formatter safety verification (SQL-FMT-02; Task 29): a formatted text replaces the user's only
//! if [`check`] proves it means the same. Whatever [`check`] cannot prove is refused, and the
//! statement stays verbatim (`SkipReason`, [`VerifyError::skip_reason`]).
//!
//! The steps, in order (cheap ones first; each failure is final):
//! 1. Re-lex both texts in the dialect's profile and modes, with the dialect's client commands
//!    (psql, the mysql client). An unsupported dialect, or a lexer error in either text, fails.
//! 2. **Tokens:** the non-trivia tokens are equal in kind and text. A word may differ in ASCII
//!    case only under [`AllowedChanges::KeywordCaseOnly`], only if it is a keyword of the
//!    dialect, and only where case cannot change meaning: PostgreSQL folds unquoted names, so
//!    any keyword word may; MySQL and MariaDB keep table names and aliases case-sensitive, and
//!    SQLite keeps the written case of result-column and schema names, so there only words
//!    reserved in every server line the context may mean
//!    ([`crate::token_case::reserved_for_case`]: they cannot be unquoted names) and never next
//!    to a `.`. Optimizer hints and executable comments are code (compared exactly).
//! 3. **Comments:** the same multiset of comments (line comments without trailing spaces and
//!    tabs, block comments line by line without them).
//! 4. **Whitespace that means something:** a text ending in a line comment keeps the line break
//!    after it; a client command keeps its own line; in MySQL, MariaDB and Generic a name and
//!    the `(` after it stay glued or apart as they were (`sum (x)` is no call to the built-in),
//!    and so do a `.` and its neighbours (`t.select` is a column, `t. select` is not). An
//!    optimizer hint stays read or ignored as it was: the server reads one only with nothing
//!    but white space between it and the token before it (## m5-t30-fr1, C2).
//! 5. **PostgreSQL fingerprint** (PostgreSQL and PG-wire dialects): libpg_query's fingerprint
//!    of both texts **as Run sends them** (named parameters and psql variables rewritten to
//!    `$n` by `sql_split::scan_params`, R-M5-69), as [`OraclePriority::Format`] jobs. Equal
//!    fingerprints pass; a text one side parses and the other rejects fails. Both rejected with
//!    the same message (compared ASCII-case-insensitively) passes **only** when the change is
//!    keyword case and trailing blanks alone (the keyword-case normaliser); any other change
//!    libpg_query cannot see is refused (`FingerprintChanged`). **The oracle unavailable, or a
//!    guard refusal (a NUL byte, a text over its limits), fails closed**
//!    ([`VerifyError::OracleUnavailable`]): nothing is formatted without the fingerprint.
//! 6. **PostgreSQL string continuation:** two adjacent string-like tokens (strings, bit and hex
//!    strings, psql's quoted `:'var'`) are one literal exactly when the trivia between them
//!    holds a line break and no block comment (the server's scanner rule); that must not change
//!    (this backs step 5 up when libpg_query rejects both).
//!
//! Idempotency (step 6 of SQL-FMT-02) needs the formatter: [`idempotent`].

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, lex_profile};
use sql_lexer::{LexState, Lexed, TokenFlags, TokenKind, lex_with_client};
use std::borrow::Cow;

use sql_oracle_pg::{OraclePriority, fingerprint_at, refused_by_guard};
use sql_split::{Confidence, SplitMode, SplitStart, split_from};
use sql_split::{ParamSettings, StmtHead, scan_params};
use sql_text::{TextEdit, TextRange, TextSize};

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
    /// MySQL/MariaDB: the blank before or after a `.` appeared or went away (`t.select` names a
    /// column, `t. select` does not); `at` is the dot's offset in the original.
    DotSpacingChanged { at: u32 },
    /// ## m5-t30-fr1 (C2): an optimizer hint became read or ignored. The server reads a hint
    /// only right after its keyword, nothing but white space between; a comment between them
    /// turns it off. `at` is the hint's offset in the original.
    HintMoved { at: u32 },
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
        fingerprint_equal(original, formatted, ctx, priority)?;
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

/// Step 5 alone (PostgreSQL): libpg_query's fingerprints of both texts as Run sends them
/// agree, failing closed (module docs). Each text is one job at `priority`, so a classification
/// can run between them.
pub fn fingerprint_equal(
    original: &str,
    formatted: &str,
    ctx: &DialectCtx,
    priority: OraclePriority,
) -> Result<(), VerifyError> {
    let cannot = |r: &Result<u64, sql_oracle_pg::PgError>| r.as_ref().is_err_and(refused_by_guard);
    let a = fingerprint_at(&as_sent(original, ctx), priority);
    if cannot(&a) {
        return Err(VerifyError::OracleUnavailable);
    }
    let b = fingerprint_at(&as_sent(formatted, ctx), priority);
    if cannot(&b) {
        return Err(VerifyError::OracleUnavailable);
    }
    match (a, b) {
        (Ok(x), Ok(y)) if x == y => Ok(()),
        (Err(x), Err(y))
            if x.message.eq_ignore_ascii_case(&y.message)
                && case_and_trailing_blanks_only(original, formatted) =>
        {
            Ok(())
        }
        _ => Err(VerifyError::FingerprintChanged),
    }
}

/// `text` as Run sends it: its placeholders (`:name`, psql `:'name'`, `?` where it binds)
/// rewritten to `$n` exactly as `sql_split::scan_params` does with the default settings (a
/// text whose placeholders do not all bind is never sent; it is fingerprinted as written).
fn as_sent<'t>(text: &'t str, ctx: &DialectCtx) -> Cow<'t, str> {
    let scan = scan_params(text, ctx, &StmtHead::default(), &ParamSettings::default());
    match scan.rewritten {
        Some(r) => Cow::Owned(r.text),
        None => Cow::Borrowed(text),
    }
}

/// Whether `b` is `a` up to the ASCII case of letters and blanks before line breaks (and at
/// the end): what the keyword-case normaliser changes, and nothing more.
fn case_and_trailing_blanks_only(a: &str, b: &str) -> bool {
    fn trimmed(s: &str) -> String {
        s.split('\n')
            .map(|line| match line.strip_suffix('\r') {
                Some(body) => format!("{}\r", body.trim_end_matches([' ', '\t'])),
                None => line.trim_end_matches([' ', '\t']).to_owned(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    trimmed(a).eq_ignore_ascii_case(&trimmed(b))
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
    /// A string-like token PostgreSQL may continue across a line break: a string, a bit or hex
    /// string, psql's quoted `:'var'` (interpolated as a quoted literal).
    stringlike: bool,
    /// An optimizer hint with only white space between it and the code token before it (the
    /// server reads it); `false` for every other token.
    hint_attached: bool,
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
        let mut commented = false;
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
                    TokenKind::LineComment => {
                        comments.push(t.trim_end_matches([' ', '\t', '\r']).to_owned());
                        commented = true;
                    }
                    TokenKind::BlockComment => {
                        let lines: Vec<&str> = t
                            .split('\n')
                            .map(|l| l.trim_end_matches([' ', '\t', '\r']))
                            .collect();
                        comments.push(lines.join("\n"));
                        block = true;
                        commented = true;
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
                stringlike: matches!(
                    kind,
                    TokenKind::String | TokenKind::BitString | TokenKind::HexString
                ) || (kind == TokenKind::ClientVar && t.starts_with(":'")),
                hint_attached: kind == TokenKind::HintComment && !commented,
            });
            newline = false;
            block = false;
            trivia = false;
            commented = false;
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
        DialectId::Postgres | DialectId::PgWire(_) => true,
        // Table names and aliases keep their case (MySQL, MariaDB), or the written case is kept
        // in result-column names and the stored schema (SQLite; ## m5-t29-fr1, I2): only words
        // that cannot be unquoted names in any server line the context may mean (I3).
        _ => {
            let dot = |j: Option<usize>| {
                j.and_then(|j| a.code.get(j))
                    .is_some_and(|c| c.kind == TokenKind::Dot)
            };
            crate::token_case::reserved_for_case(ctx, x.text)
                && !dot(i.checked_sub(1))
                && !dot(Some(i + 1))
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
        // A `.` glued to its neighbours or not: `t.select` is a qualified name whose last part
        // may be a reserved word, `t. select` is not; `t.1e1` (a column `1e1`, lexed as a
        // number `.1e1`) is no `t .1e1`. So for a dot, or a token starting or ending with one.
        for (i, (x, y)) in a.code.iter().zip(&b.code).enumerate() {
            let next_glued = |l: &Lexical<'_>| l.code.get(i + 1).is_some_and(|n| n.glued);
            let dot_before = x.kind == TokenKind::Dot || x.text.starts_with('.');
            let dot_after = x.kind == TokenKind::Dot || x.text.ends_with('.');
            if (dot_before && x.glued != y.glued) || (dot_after && next_glued(a) != next_glued(b)) {
                return Err(VerifyError::DotSpacingChanged { at: x.start });
            }
        }
    }
    // ## m5-t30-fr1 (C2): a hint the server reads stays read, one it ignores stays ignored.
    for (x, y) in a.code.iter().zip(&b.code) {
        if x.kind == TokenKind::HintComment && x.hint_attached != y.hint_attached {
            return Err(VerifyError::HintMoved { at: x.start });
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
        let strings = |l: &Lexical<'_>| l.code[i - 1].stringlike && l.code[i].stringlike;
        if strings(a) && strings(b) && a.code[i].continues != b.code[i].continues {
            return Err(VerifyError::ContinuationChanged);
        }
    }
    Ok(())
}

// ## m5-t31-fix-verify (named exception in Task 29's file, R-M5-76/77/80): what a lint fix needs
// from this module. `sql-lint` reaches `sql-fmt` but neither `sql-oracle-pg` nor `sql-split`,
// so the fix-verification priority and the client-aware split shape are offered here.

/// [`check_at`] at [`OraclePriority::FixVerify`]: a lint fix's verification (R-M5-28).
pub fn check_fix(
    original: &str,
    fixed: &str,
    ctx: &DialectCtx,
    allowed: AllowedChanges,
) -> Result<(), VerifyError> {
    check_at(original, fixed, ctx, allowed, OraclePriority::FixVerify)
}

// The split facts below moved here from `build/mod.rs` (`## m5-t30-fr1` C1, `## m5-t30-fu`):
// the formatter and the lint fixes share one check (R-M5-80).

/// `o` (an offset of the original text) in the text `raw` (sorted, unmerged edits) makes.
pub(crate) fn mapped(o: TextSize, raw: &[TextEdit]) -> TextSize {
    let mut at = i64::from(u32::from(o));
    for e in raw {
        if e.delete.end() > o || (e.delete.is_empty() && e.delete.start() == o) {
            continue;
        }
        at += i64::try_from(e.insert.len()).unwrap_or(i64::MAX / 4)
            - i64::from(u32::from(e.delete.len()));
    }
    TextSize::from(u32::try_from(at.max(0)).unwrap_or(u32::MAX))
}

/// The split facts formatting must keep (C1): per mode (Run's `Execution`, the editor's
/// `Editor`), each statement's range and its code tokens (lexed, ASCII lower case: comments and
/// white space are `verify`'s business, ## m5-t30-fu), whether it is terminated, its
/// confidence and its `COPY` data, and the client commands.
#[derive(Debug, PartialEq, Eq)]
pub struct SplitShape {
    pub(crate) modes: Vec<ModeShape>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ModeShape {
    pub(crate) stmts: Vec<(TextRange, StmtShape)>,
    pub(crate) commands: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StmtShape {
    pub(crate) code: String,
    pub(crate) terminated: bool,
    pub(crate) exact: bool,
    pub(crate) copy_rows: Option<String>,
}

/// The code tokens of `text[r]` (no white space, no comments; hints and executable comments
/// are code), ASCII lower case, one per line; the squeezed text when it does not lex.
fn code_of(text: &str, r: TextRange, ctx: &DialectCtx) -> String {
    let slice = text
        .get(usize::from(r.start())..usize::from(r.end()))
        .unwrap_or_default();
    let Ok(lexed) = lex_for(slice, ctx) else {
        return slice.chars().filter(|c| !c.is_whitespace()).collect();
    };
    let mut out = String::with_capacity(slice.len());
    for i in 0..lexed.len() {
        if is_trivia(&lexed, i) {
            continue;
        }
        let t = lexed.range(i);
        out.push_str(&slice[usize::from(t.start())..usize::from(t.end())].to_ascii_lowercase());
        out.push('\n');
    }
    out
}

impl SplitShape {
    /// The shape of `text` split with the dialect's client ([`client_for`]).
    pub fn of(text: &str, ctx: &DialectCtx) -> SplitShape {
        let client = client_for(ctx.id);
        let modes = [SplitMode::Execution, SplitMode::Editor]
            .into_iter()
            .map(|mode| {
                let split = split_from(text, ctx, client, mode, &SplitStart::default());
                let stmts = split
                    .statements()
                    .map(|s| {
                        let shape = StmtShape {
                            code: code_of(text, s.strict, ctx),
                            terminated: s.terminator.is_some(),
                            exact: s.confidence == Confidence::Exact,
                            copy_rows: s.copy_data.map(|c| {
                                text.get(usize::from(c.rows.start())..usize::from(c.rows.end()))
                                    .unwrap_or_default()
                                    .to_owned()
                            }),
                        };
                        (s.strict, shape)
                    })
                    .collect();
                let commands = split
                    .client
                    .iter()
                    .map(|c| format!("{:?}{}", c.kind, code_of(text, c.range, ctx)))
                    .collect();
                ModeShape { stmts, commands }
            })
            .collect();
        SplitShape { modes }
    }

    /// The ranges (in this shape's text) of every statement whose image in `after` (the text
    /// `raw` makes) is no statement with the same facts, each with the statement before it (a
    /// gap edit after that one may be the cause); the whole text when a client command differs.
    /// Empty when the splits agree.
    pub fn differences(&self, after: &SplitShape, raw: &[TextEdit]) -> Vec<TextRange> {
        let mut out = Vec::new();
        for (a, b) in self.modes.iter().zip(&after.modes) {
            if a.commands != b.commands {
                let end = a.stmts.last().map_or(TextSize::from(0), |(r, _)| r.end());
                return vec![TextRange::new(
                    TextSize::from(0),
                    end.max(TextSize::from(1)),
                )];
            }
            let images: std::collections::HashMap<TextRange, &StmtShape> =
                b.stmts.iter().map(|(r, sh)| (*r, sh)).collect();
            for (i, (r, sh)) in a.stmts.iter().enumerate() {
                let image = TextRange::new(mapped(r.start(), raw), mapped(r.end(), raw));
                if images.get(&image) == Some(&sh) {
                    continue;
                }
                let lo = if i > 0 {
                    a.stmts[i - 1].0.start()
                } else {
                    r.start()
                };
                out.push(TextRange::new(lo, r.end().max(lo)));
            }
            if b.stmts.len() != a.stmts.len() && out.is_empty() {
                // A statement appeared between two that kept their images: blame all.
                let end = a.stmts.last().map_or(TextSize::from(0), |(r, _)| r.end());
                return vec![TextRange::new(
                    TextSize::from(0),
                    end.max(TextSize::from(1)),
                )];
            }
        }
        out
    }

    /// Whether `after` has the same statements as this shape in both modes (count, and per
    /// statement terminator, confidence and `COPY` data) and the same client commands, the
    /// statements' code aside: for an edit that changes code by design (a lint fix's declared
    /// substitution), checked beside [`SplitShape::differences`] against the reference text.
    pub fn same_boundaries(&self, after: &SplitShape) -> bool {
        self.modes.len() == after.modes.len()
            && self.modes.iter().zip(&after.modes).all(|(a, b)| {
                a.commands == b.commands
                    && a.stmts.len() == b.stmts.len()
                    && a.stmts.iter().zip(&b.stmts).all(|((_, x), (_, y))| {
                        (x.terminated, x.exact, &x.copy_rows)
                            == (y.terminated, y.exact, &y.copy_rows)
                    })
            })
    }
}
