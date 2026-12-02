//! The token-level keyword-case normaliser (SQL-FMT-03; Task 29), for statements and dialects
//! the tree formatter does not format (and the `editor.keyword_case` command).
//!
//! 1. Candidates: unquoted words the dialect **reserves**, as the parser reads it
//!    (`sql_parser::is_reserved_word`: PostgreSQL's and MySQL's `KwCategory::Reserved`,
//!    MariaDB's own list, SQLite's words without an identifier fallback). A reserved word can
//!    never be an unquoted name, so its case means nothing; a contextual keyword (`name`,
//!    `type`, `left` in PostgreSQL, `status` in MySQL) may be one and is never touched.
//! 2. Not after `AS` (a label may be a reserved word: `SELECT 1 AS select`), not next to a `.`
//!    (a qualified name's parts are names: `t.select`, MySQL `db.order`), and not directly
//!    before `(` where the dialect has built-in functions named by reserved words (MySQL,
//!    MariaDB, SQLite: `left(`, `replace(`; their case is the function-case option's). Words
//!    inside comments, strings, executable comments and hints are not word tokens.
//! 3. ASCII re-casing only (`to_ascii_uppercase`; never the process locale: `i` → `I`, never
//!    `İ`); trailing blanks of lines trimmed; nothing else.
//! 4. Verified with [`crate::verify::check`] (`KeywordCaseOnly`; PostgreSQL's fingerprint
//!    included): a result that does not verify, a text that does not lex cleanly or a dialect
//!    without a lexer profile (ClickHouse, SQL Server, Oracle) gives no edit at all.

use sql_dialect::{DialectCtx, DialectId};
use sql_lexer::{TokenFlags, TokenKind};
use sql_text::{TextEdit, TextRange};

use crate::options::KeywordCase;
use crate::verify::{AllowedChanges, check, lex_for};

/// The edits (offsets into `text`) that recase the reserved words of `text[range]` and trim its
/// trailing blanks; none if anything cannot be proven safe.
pub fn normalize_keywords(
    text: &str,
    range: TextRange,
    case: KeywordCase,
    ctx: &DialectCtx,
) -> Vec<TextEdit> {
    let (start, end) = (usize::from(range.start()), usize::from(range.end()));
    let Some(slice) = text.get(start..end) else {
        return Vec::new();
    };
    // A blank run at the end of the range is trailing only if a line break (or the end of the
    // text) follows it.
    let line_ends_after = text[end..].is_empty() || text[end..].starts_with(['\n', '\r']);
    let edits = edits_in(slice, case, ctx, line_ends_after);
    if edits.is_empty() {
        return edits;
    }
    let mut changed = slice.to_owned();
    for e in edits.iter().rev() {
        if e.apply(&mut changed).is_err() {
            return Vec::new();
        }
    }
    if check(slice, &changed, ctx, AllowedChanges::KeywordCaseOnly).is_err() {
        return Vec::new();
    }
    edits
        .into_iter()
        .map(|e| TextEdit {
            delete: e.delete + range.start(),
            insert: e.insert,
        })
        .collect()
}

/// Whether the dialect has built-in functions named by reserved words.
fn reserved_function_names(d: DialectId) -> bool {
    !matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}

/// The edits of `slice` (offsets into it), in order, unverified.
fn edits_in(
    slice: &str,
    case: KeywordCase,
    ctx: &DialectCtx,
    line_ends_after: bool,
) -> Vec<TextEdit> {
    let Ok(lexed) = lex_for(slice, ctx) else {
        return Vec::new();
    };
    if !lexed.errors().is_empty() {
        return Vec::new();
    }
    let text = |i: usize| {
        let r = lexed.range(i);
        &slice[usize::from(r.start())..usize::from(r.end())]
    };
    let neighbour = |i: usize| {
        !matches!(
            lexed.kind(i),
            TokenKind::Whitespace
                | TokenKind::Newline
                | TokenKind::LineComment
                | TokenKind::BlockComment
                | TokenKind::HintComment
        )
    };
    let prev = |i: usize| (0..i).rev().find(|&j| neighbour(j));
    let next = |i: usize| (i + 1..lexed.len()).find(|&j| neighbour(j));
    let mut edits = Vec::new();
    for i in 0..lexed.len() {
        match lexed.kind(i) {
            TokenKind::Word if case != KeywordCase::Preserve => {
                let word = text(i);
                if !sql_parser::is_reserved_word(ctx, word) {
                    continue;
                }
                let p = prev(i);
                let n = next(i);
                let after_as = p.is_some_and(|j| {
                    lexed.kind(j) == TokenKind::Word && text(j).eq_ignore_ascii_case("AS")
                });
                let dot = |j: Option<usize>| j.is_some_and(|j| lexed.kind(j) == TokenKind::Dot);
                let call = reserved_function_names(ctx.id)
                    && i + 1 < lexed.len()
                    && lexed.kind(i + 1) == TokenKind::LParen;
                if after_as || dot(p) || dot(n) || call {
                    continue;
                }
                let cased = match case {
                    KeywordCase::Upper => word.to_ascii_uppercase(),
                    KeywordCase::Lower => word.to_ascii_lowercase(),
                    KeywordCase::Preserve => continue,
                };
                if cased != word {
                    edits.push(TextEdit {
                        delete: lexed.range(i),
                        insert: cased,
                    });
                }
            }
            TokenKind::Whitespace if !lexed.flags(i).contains(TokenFlags::BOM) => {
                let trailing = if i + 1 < lexed.len() {
                    lexed.kind(i + 1) == TokenKind::Newline
                } else {
                    line_ends_after
                };
                if trailing {
                    edits.push(TextEdit {
                        delete: lexed.range(i),
                        insert: String::new(),
                    });
                }
            }
            _ => {}
        }
    }
    edits
}
