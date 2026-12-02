//! The Doc builders per dialect and the range entry (SQL-FMT-01; Task 30).
//!
//! [`format_range`] formats the statements of a text that a range touches (alg/13 SQL-FMT-01
//! steps 1-9), one statement at a time and fail closed:
//!
//! 1. **Select.** A statement is left verbatim, with its [`SkipReason`], when it overlaps a
//!    `-- hacivat-format: off` … `on` region (`FormatOff`), when its parse is not of its text
//!    (`Unsupported`), or when Strict does not accept it (`validate_strict`: an `ERROR` or
//!    `UNKNOWN_STMT` node, a parse error, a lexer error, a client command; `ParseError`, or
//!    `Unsupported` for a grammar not written yet). The app reports a skipped statement with
//!    `format.skipped-has-errors` (Task 40).
//! 2. **Build** the statement's doc (`core.rs`, `pg.rs`, `mysql.rs`, `align.rs`, comments by
//!    `comments.rs`); a comment no gap holds → `CommentUnplaceable`.
//! 3. **Print** (`print.rs`) with the file's dominant line break.
//! 4. **Idempotent:** the printed text is parsed and formatted again until it is stable
//!    (`verify::idempotent`, at most 6 more passes), each pass Strict-accepted, else
//!    `VerifyFailed`.
//! 5. **Verify and edit:** `verified_edits` (SQL-FMT-02: tokens, comments, white space that
//!    means something, PostgreSQL's fingerprint of the text as Run sends it) turns the stable
//!    text into minimal edits; any error leaves the statement verbatim with
//!    `VerifyError::skip_reason` (`VerifyFailed`, or `OracleUnavailable` when libpg_query cannot
//!    prove it).
//!
//! **Between statements** (step 7): the white space between two formatted statements is
//! normalised to the terminator glued to the first (or on its own line,
//! `format.semicolon_newline`) and `format.blank_lines_between_statements` blank lines; a gap
//! holding anything else (a comment, a custom delimiter, a client command) is left as it is, and
//! so is every gap next to a statement left verbatim. A `;` is never added. The text after the
//! last statement gets a line break when it has none and `format.final_newline` is on. These
//! edits are checked once more over the whole text (same tokens, same comments) and dropped if
//! that fails.
//!
//! **Dialects.** PostgreSQL (and the PG-wire dialects), MySQL and MariaDB have builders. Every
//! other dialect (SQLite in v1, SQL Server, …) gets the keyword-case normaliser only (SQL-FMT-03,
//! [`crate::normalize_keywords`]): its statements count as formatted, with keyword-case edits.
//!
//! **Threading.** Parsing and PostgreSQL's fingerprints block: call this on the parse pool
//! (R-M5-25), never on the UI thread. Each fingerprint is a `Format` job of the libpg_query
//! queue, one per text, so a classification overtakes a long reformat between statements
//! (R-M5-28).
//!
//! **Result-column names (R-M5-70).** MySQL and MariaDB name an unaliased select expression
//! after its text, so a reformat can rename such a result column (`options` docs).

use std::cell::Cell;

use sql_dialect::{DialectCtx, DialectId};
use sql_lexer::TokenKind;
use sql_parser::{Limits, Parse, ParseMode, StrictParseError, parse_statement, validate_strict};
use sql_syntax::{NodeOrToken, SyntaxNode};
use sql_text::{TextEdit, TextRange, TextSize};

use crate::comments;
use crate::edits::verified_edits;
use crate::options::FormatOptions;
use crate::print::{Eol, PrintOptions, dominant_eol, print};
use crate::verify::{
    AllowedChanges, VerifyError, comments_equal, idempotent, lex_for, token_equivalent,
};

pub(crate) mod core;
pub mod mysql;
pub mod pg;

/// One statement of the text and its parse.
#[derive(Debug, Clone, Copy)]
pub struct ParsedStmt<'a> {
    pub range: TextRange,
    pub parse: &'a Parse,
}

/// Why a statement was left verbatim (the enumerated list R-M5-29 counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SkipReason {
    /// Task 1a's stub answer; no longer returned (kept: the list is append-only).
    NotImplemented,
    /// The statement has parse errors (Strict rejects it).
    ParseError,
    /// The formatted text failed verification (or did not reach a stable layout).
    VerifyFailed,
    /// A construct the builder does not format: a grammar not written yet, a parse that is not
    /// of the statement's text.
    Unsupported,
    /// The PG oracle was not available for the fingerprint check.
    OracleUnavailable,
    /// The statement overlaps a `-- hacivat-format: off` region.
    FormatOff,
    /// A comment the builder could not place (pgls: refuse rather than drop it).
    CommentUnplaceable,
}

/// The edits that format `range`, and the statements left verbatim. No `Default`: "no edit and
/// nothing skipped" says every statement was formatted (fix round 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatResult {
    pub edits: Vec<TextEdit>,
    pub skipped: Vec<(TextRange, SkipReason)>,
}

/// Whether `ctx`'s dialect has the PostgreSQL or MySQL builders.
fn has_builders(ctx: &DialectCtx) -> bool {
    matches!(
        ctx.id,
        DialectId::Postgres | DialectId::PgWire(_) | DialectId::MySql | DialectId::MariaDb
    )
}

/// Formats the statements of `stmts` that `range` touches (module docs). `stmts` are the
/// text's statements in order, each with the parse of its own text (`text[stmt.range]`).
pub fn format_range(
    text: &str,
    stmts: &[ParsedStmt<'_>],
    range: TextRange,
    opts: &FormatOptions,
    ctx: &DialectCtx,
) -> FormatResult {
    let mut edits = Vec::new();
    let mut skipped = Vec::new();
    let selected: Vec<usize> = (0..stmts.len())
        .filter(|&i| stmts[i].range.intersect(range).is_some())
        .collect();
    if selected.is_empty() {
        return FormatResult { edits, skipped };
    }
    if !has_builders(ctx) {
        // One pass over the selected statements (it lexes and splits the whole text once).
        let first = stmts[selected[0]].range.start();
        let last = stmts[selected[selected.len() - 1]].range.end();
        edits = crate::normalize_keywords(
            text,
            TextRange::new(first, last.max(first)),
            opts.keyword_case,
            ctx,
        );
        return FormatResult { edits, skipped };
    }
    let off = comments::format_off_regions(text, ctx);
    let eol = dominant_eol(text);
    let mut formatted = vec![false; stmts.len()];
    for &i in &selected {
        let s = &stmts[i];
        match format_statement(text, s, &off, opts, ctx, eol) {
            Ok(e) => {
                edits.extend(e);
                formatted[i] = true;
            }
            Err(reason) => skipped.push((s.range, reason)),
        }
    }
    let gaps = gap_edits(text, stmts, &selected, &formatted, opts, ctx, eol);
    if !gaps.is_empty() {
        let mut all = edits.clone();
        all.extend(gaps.iter().cloned());
        if whole_text_kept(text, &all, ctx) {
            edits = all;
        }
    }
    FormatResult {
        edits: coalesced(text, edits),
        skipped,
    }
}

/// `edits` in order with every two that touch merged into one (an insertion at the start of a
/// keyword's re-casing, a gap edit next to a statement's), so the edits never touch and any
/// order of applying them gives the same text.
fn coalesced(text: &str, mut edits: Vec<TextEdit>) -> Vec<TextEdit> {
    edits.sort_by_key(|e| (e.delete.start(), e.delete.end()));
    let mut out: Vec<TextEdit> = Vec::with_capacity(edits.len());
    for e in edits {
        if let Some(prev) = out.last_mut()
            && e.delete.start() <= prev.delete.end()
        {
            let between = text
                .get(usize::from(prev.delete.end())..usize::from(e.delete.start()))
                .unwrap_or_default();
            prev.insert.push_str(between);
            prev.insert.push_str(&e.insert);
            prev.delete =
                TextRange::new(prev.delete.start(), e.delete.end().max(prev.delete.end()));
            continue;
        }
        out.push(e);
    }
    out
}

/// One statement's edits, or why it stays verbatim.
fn format_statement(
    text: &str,
    s: &ParsedStmt<'_>,
    off: &[TextRange],
    opts: &FormatOptions,
    ctx: &DialectCtx,
    eol: Eol,
) -> Result<Vec<TextEdit>, SkipReason> {
    let r = s.range;
    let src = text
        .get(usize::from(r.start())..usize::from(r.end()))
        .ok_or(SkipReason::Unsupported)?;
    if off.iter().any(|o| o.intersect(r).is_some()) {
        return Err(SkipReason::FormatOff);
    }
    let first = format_once(src, s.parse, opts, ctx, eol)?;
    let failed = Cell::new(None);
    let stable = idempotent(&first, |t| {
        let p = parse_statement(t, ctx, ParseMode::Tolerant, Limits::EDITOR);
        match format_once(t, &p, opts, ctx, eol) {
            Ok(again) => again,
            Err(reason) => {
                failed.set(Some(reason));
                t.to_owned()
            }
        }
    })
    .map_err(|e| e.skip_reason())?;
    if failed.get().is_some() {
        // The formatted text did not parse (or build) as the original did: never apply it.
        return Err(SkipReason::VerifyFailed);
    }
    let local = verified_edits(src, &stable, ctx, AllowedChanges::KeywordCaseOnly)
        .map_err(|e: VerifyError| e.skip_reason())?;
    Ok(local
        .into_iter()
        .map(|e| TextEdit {
            delete: e.delete + r.start(),
            insert: e.insert,
        })
        .collect())
}

/// `src` (one statement) formatted once from its parse `p`, unverified.
fn format_once(
    src: &str,
    p: &Parse,
    opts: &FormatOptions,
    ctx: &DialectCtx,
    eol: Eol,
) -> Result<String, SkipReason> {
    let root = SyntaxNode::new_root(p.green.clone());
    if root.text() != src {
        return Err(SkipReason::Unsupported);
    }
    match validate_strict(p, ctx) {
        Ok(_) => {}
        Err(StrictParseError::NotImplemented) => return Err(SkipReason::Unsupported),
        Err(_) => return Err(SkipReason::ParseError),
    }
    let stmt = root.children().next().ok_or(SkipReason::ParseError)?;
    let (first, last) = core::code_bounds(&stmt).ok_or(SkipReason::ParseError)?;
    // Comments before the statement's first code token or after its last have no gap.
    let outside = stmt.descendants_with_tokens().any(|e| match e {
        NodeOrToken::Token(t) => {
            comments::is_comment(t.kind())
                && (t.text_range().end() <= first.text_range().start()
                    || t.text_range().start() >= last.text_range().end())
        }
        NodeOrToken::Node(_) => false,
    });
    if outside {
        return Err(SkipReason::CommentUnplaceable);
    }
    let mut b = core::Builder::new(src, ctx, opts).map_err(|_| SkipReason::Unsupported)?;
    let doc_root = b.node(&stmt);
    let expected = if first == last {
        0
    } else {
        comments::count_inside(&first, &last)
    };
    if b.emitted != expected {
        return Err(SkipReason::CommentUnplaceable);
    }
    let mut po = PrintOptions::new(*ctx);
    po.width = opts.line_width();
    po.indent = opts.indent_style();
    po.eol = eol;
    po.max_align_width = opts.max_align_width;
    po.final_newline = false;
    let printed = print(&b.doc, doc_root, &po);
    let start = usize::from(stmt.text_range().start());
    let end = usize::from(stmt.text_range().end());
    let (Some(prefix), Some(suffix)) = (src.get(..start), src.get(end..)) else {
        return Err(SkipReason::Unsupported);
    };
    Ok(format!("{prefix}{printed}{suffix}"))
}

fn size(n: usize) -> TextSize {
    TextSize::try_from(n).unwrap_or(TextSize::from(u32::MAX))
}

/// Whether `gap` is white space around at most one `;` (and nothing else), and where that `;`
/// is.
fn simple_gap(gap: &str, ctx: &DialectCtx) -> Option<Option<usize>> {
    let lexed = lex_for(gap, ctx).ok()?;
    if !lexed.errors().is_empty() {
        return None;
    }
    let mut semi = None;
    for i in 0..lexed.len() {
        match lexed.kind(i) {
            TokenKind::Whitespace | TokenKind::Newline => {}
            TokenKind::Semicolon if semi.is_none() => {
                semi = Some(usize::from(lexed.range(i).start()));
            }
            _ => return None,
        }
    }
    Some(semi)
}

/// The edits between formatted statements and after the last one (module docs).
fn gap_edits(
    text: &str,
    stmts: &[ParsedStmt<'_>],
    selected: &[usize],
    formatted: &[bool],
    opts: &FormatOptions,
    ctx: &DialectCtx,
    eol: Eol,
) -> Vec<TextEdit> {
    let nl = eol.as_str();
    let mut out = Vec::new();
    for pair in selected.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b != a + 1 || !formatted[a] || !formatted[b] {
            continue;
        }
        let (start, end) = (stmts[a].range.end(), stmts[b].range.start());
        let Some(gap) = text.get(usize::from(start)..usize::from(end)) else {
            continue;
        };
        let Some(semi) = simple_gap(gap, ctx) else {
            continue;
        };
        let breaks = nl.repeat(opts.blank_lines() + 1);
        let want = match (semi, opts.semicolon_newline) {
            (Some(_), false) => format!(";{breaks}"),
            (Some(_), true) => format!("{nl};{breaks}"),
            (None, _) => breaks,
        };
        if want != gap {
            out.push(TextEdit {
                delete: TextRange::new(start, end),
                insert: want,
            });
        }
    }
    // The text after the last statement.
    if opts.final_newline
        && let Some(&last) = selected.last()
        && formatted[last]
        && last + 1 == stmts.len()
    {
        let start = stmts[last].range.end();
        if let Some(tail) = text.get(usize::from(start)..)
            && !tail.contains('\n')
            && let Some(semi) = simple_gap(tail, ctx)
        {
            let want = match (semi, opts.semicolon_newline) {
                (Some(_), false) => format!(";{nl}"),
                (Some(_), true) => format!("{nl};{nl}"),
                (None, _) => nl.to_owned(),
            };
            if want != tail {
                out.push(TextEdit {
                    delete: TextRange::new(start, size(text.len())),
                    insert: want,
                });
            }
        }
    }
    out
}

/// Whether `text` with `edits` applied keeps its tokens and comments (the check of the gap
/// edits over the whole text).
fn whole_text_kept(text: &str, edits: &[TextEdit], ctx: &DialectCtx) -> bool {
    let mut out = text.to_owned();
    for e in coalesced(text, edits.to_vec()).iter().rev() {
        if e.apply(&mut out).is_err() {
            return false;
        }
    }
    token_equivalent(text, &out, ctx, AllowedChanges::KeywordCaseOnly).is_ok()
        && comments_equal(text, &out, ctx).is_ok()
}
