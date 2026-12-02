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
//! that fails. The gap after a `COPY … FROM STDIN` is never edited (its data starts on the next
//! line).
//!
//! **The split is kept** (## m5-t30-fr1, C1): the edited text is split again with the dialect's
//! client (psql, the mysql client) in Run's and the editor's mode; every statement whose
//! image (its range mapped through the edits) is no statement with the same code tokens,
//! terminator, confidence and `COPY` data is refused (`SplitChanged`) with the one before it,
//! all in one round, and the rest checked again (at most 8 rounds, then nothing is edited); a
//! changed client command refuses everything (## m5-t30-fu). This catches what no statement-level proof can: a
//! line-start keyword the editor's heuristic reads as a new statement, a statement moved into
//! `COPY` data.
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

use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_lexer::TokenKind;
use sql_parser::{Limits, Parse, ParseMode, StrictParseError, parse_statement, validate_strict};
use sql_split::{Confidence, SplitMode, SplitStart, split_from};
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

/// One statement of the text and its parse. `range` is the statement's **strict** range from
/// the editor's split (`sql_split::Stmt::strict`: first to last code token, without leading
/// comments or terminator); `parse` is the parse of exactly `text[range]` (## m5-t30-fr1).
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
    /// ## m5-t30-fr1 (C1): the edits would change how the text splits into statements (for Run
    /// or the editor: a boundary, `COPY` data, a client command, a boundary's confidence).
    SplitChanged,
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
/// text's statements in order, not overlapping, each `range` a statement's **strict** range as
/// the editor's split gives it (`sql_split::Stmt::strict`: first to last code token, no leading
/// comments, no terminator), each with the parse of exactly that text (`text[stmt.range]`).
/// Anything else is refused (`Unsupported`, `CommentUnplaceable`).
pub fn format_range(
    text: &str,
    stmts: &[ParsedStmt<'_>],
    range: TextRange,
    opts: &FormatOptions,
    ctx: &DialectCtx,
) -> FormatResult {
    let mut skipped = Vec::new();
    let selected: Vec<usize> = (0..stmts.len())
        .filter(|&i| stmts[i].range.intersect(range).is_some())
        .collect();
    if selected.is_empty() {
        return FormatResult {
            edits: Vec::new(),
            skipped,
        };
    }
    // Statements out of order or overlapping are no split of the text: refuse them all.
    let ordered = stmts
        .windows(2)
        .all(|w| w[0].range.end() <= w[1].range.start())
        && stmts
            .iter()
            .all(|s| usize::from(s.range.end()) <= text.len());
    if !ordered {
        return FormatResult {
            edits: Vec::new(),
            skipped: selected
                .iter()
                .map(|&i| (stmts[i].range, SkipReason::Unsupported))
                .collect(),
        };
    }
    let off = comments::format_off_regions(text, ctx);
    if !has_builders(ctx) {
        return keyword_case_only(text, stmts, &selected, &off, opts, ctx);
    }
    let eol = dominant_eol(text);
    let mut per_stmt: Vec<Option<Vec<TextEdit>>> = vec![None; stmts.len()];
    for &i in &selected {
        let s = &stmts[i];
        match format_statement(text, s, &off, opts, ctx, eol) {
            Ok(e) => per_stmt[i] = Some(e),
            Err(reason) => skipped.push((s.range, reason)),
        }
    }
    // ## m5-t30-fr1 (C1): the edits may not change how the text splits into statements, for
    // Run or for the editor. A statement whose edits (or whose gaps') do is refused, and the
    // rest are checked again.
    let client = crate::verify::client_for(ctx.id);
    let before = Shape::of(text, ctx, client);
    let no_gap_after = copy_statements(stmts, &before);
    for _ in 0..MAX_SPLIT_ROUNDS {
        let (edits, raw) = assemble(
            text,
            stmts,
            &selected,
            &per_stmt,
            &no_gap_after,
            opts,
            ctx,
            eol,
        );
        let mut out = text.to_owned();
        for e in edits.iter().rev() {
            if e.apply(&mut out).is_err() {
                out.clear();
                break;
            }
        }
        let blamed = if out.is_empty() && !text.is_empty() {
            vec![TextRange::new(TextSize::from(0), size(text.len()))]
        } else {
            before.differences(&Shape::of(&out, ctx, client), &raw)
        };
        if blamed.is_empty() {
            skipped.sort_by_key(|(r, _)| r.start());
            return FormatResult { edits, skipped };
        }
        // ## m5-t30-fu: every statement whose split differs is blamed in the same round (with
        // the statement before it, whose gap edit may be the cause), so harmless statements
        // still format however many others are refused.
        let culprits: Vec<usize> = selected
            .iter()
            .copied()
            .filter(|&i| {
                per_stmt[i].is_some()
                    && blamed
                        .iter()
                        .any(|b| stmts[i].range.intersect(*b).is_some())
            })
            .collect();
        if culprits.is_empty() {
            break;
        }
        for i in culprits {
            per_stmt[i] = None;
            skipped.push((stmts[i].range, SkipReason::SplitChanged));
        }
    }
    // Still not proven after the rounds (or nothing to blame): refuse every edit.
    for &i in &selected {
        if per_stmt[i].take().is_some() {
            skipped.push((stmts[i].range, SkipReason::SplitChanged));
        }
    }
    skipped.sort_by_key(|(r, _)| r.start());
    FormatResult {
        edits: Vec::new(),
        skipped,
    }
}

/// How many rounds of refusals may run before every edit is refused. Each round blames every
/// differing statement at once, so a second round is rare (a refusal that uncovers another
/// difference); each round splits and lexes the whole text twice (Task 43: measure it on the
/// 2 MB file).
const MAX_SPLIT_ROUNDS: usize = 8;

/// The statements' edits (formatted ones only), the gap edits between them, checked over the
/// whole text, merged where they touch; and the same edits unmerged, in order (for mapping
/// offsets of the original text into the edited one).
#[allow(clippy::too_many_arguments)]
fn assemble(
    text: &str,
    stmts: &[ParsedStmt<'_>],
    selected: &[usize],
    per_stmt: &[Option<Vec<TextEdit>>],
    no_gap_after: &[bool],
    opts: &FormatOptions,
    ctx: &DialectCtx,
    eol: Eol,
) -> (Vec<TextEdit>, Vec<TextEdit>) {
    let formatted: Vec<bool> = per_stmt.iter().map(Option::is_some).collect();
    let mut edits: Vec<TextEdit> = per_stmt.iter().flatten().flatten().cloned().collect();
    let gaps = gap_edits(
        text,
        stmts,
        selected,
        &formatted,
        no_gap_after,
        opts,
        ctx,
        eol,
    );
    if !gaps.is_empty() {
        let mut all = edits.clone();
        all.extend(gaps);
        if whole_text_kept(text, &all, ctx) {
            edits = all;
        }
    }
    edits.sort_by_key(|e| (e.delete.start(), e.delete.end()));
    (coalesced(text, edits.clone()), edits)
}

/// `o` (an offset of the original text) in the text `raw` (sorted, unmerged edits) makes.
fn mapped(o: TextSize, raw: &[TextEdit]) -> TextSize {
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
struct Shape {
    modes: Vec<ModeShape>,
}

#[derive(Debug, PartialEq, Eq)]
struct ModeShape {
    stmts: Vec<(TextRange, StmtShape)>,
    commands: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct StmtShape {
    code: String,
    terminated: bool,
    exact: bool,
    copy_rows: Option<String>,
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
        if crate::verify::is_trivia(&lexed, i) {
            continue;
        }
        let t = lexed.range(i);
        out.push_str(&slice[usize::from(t.start())..usize::from(t.end())].to_ascii_lowercase());
        out.push('\n');
    }
    out
}

impl Shape {
    fn of(text: &str, ctx: &DialectCtx, client: ClientFlavor) -> Shape {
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
        Shape { modes }
    }

    /// The ranges (in this shape's text) of every statement whose image in `after` (the text
    /// `raw` makes) is no statement with the same facts, each with the statement before it (a
    /// gap edit after that one may be the cause); the whole text when a client command differs.
    /// Empty when the splits agree.
    fn differences(&self, after: &Shape, raw: &[TextEdit]) -> Vec<TextRange> {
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
}

/// Per statement, whether it streams `COPY` data (`COPY … FROM STDIN`): the gap after it is
/// never edited (its data begins on the next line, C1).
fn copy_statements(stmts: &[ParsedStmt<'_>], shape: &Shape) -> Vec<bool> {
    let copies: Vec<TextRange> = shape
        .modes
        .iter()
        .flat_map(|m| {
            m.stmts
                .iter()
                .filter(|(_, s)| s.copy_rows.is_some())
                .map(|(r, _)| *r)
        })
        .collect();
    stmts
        .iter()
        .map(|s| copies.iter().any(|c| c.intersect(s.range).is_some()))
        .collect()
}

/// Dialects without builders: the keyword-case normaliser over each run of selected statements
/// outside `-- hacivat-format: off` regions (those are reported `FormatOff`).
fn keyword_case_only(
    text: &str,
    stmts: &[ParsedStmt<'_>],
    selected: &[usize],
    off: &[TextRange],
    opts: &FormatOptions,
    ctx: &DialectCtx,
) -> FormatResult {
    let mut edits = Vec::new();
    let mut skipped = Vec::new();
    let mut run: Option<TextRange> = None;
    let flush = |run: &mut Option<TextRange>, edits: &mut Vec<TextEdit>| {
        if let Some(r) = run.take() {
            edits.extend(crate::normalize_keywords(text, r, opts.keyword_case, ctx));
        }
    };
    for &i in selected {
        let r = stmts[i].range;
        if off.iter().any(|o| o.intersect(r).is_some()) {
            skipped.push((r, SkipReason::FormatOff));
            flush(&mut run, &mut edits);
            continue;
        }
        run = Some(match run {
            Some(open) => TextRange::new(open.start(), r.end()),
            None => r,
        });
    }
    flush(&mut run, &mut edits);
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
            // Touching edits only: statements never overlap (checked in `format_range`), and a
            // statement's own edits never overlap (`minimal_edits`).
            debug_assert!(
                e.delete.start() == prev.delete.end()
                    || (e.delete.is_empty() && e.delete.start() == prev.delete.start()),
                "overlapping edits {prev:?} {e:?}"
            );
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
#[allow(clippy::too_many_arguments)]
fn gap_edits(
    text: &str,
    stmts: &[ParsedStmt<'_>],
    selected: &[usize],
    formatted: &[bool],
    no_gap_after: &[bool],
    opts: &FormatOptions,
    ctx: &DialectCtx,
    eol: Eol,
) -> Vec<TextEdit> {
    let nl = eol.as_str();
    let mut out = Vec::new();
    for pair in selected.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b != a + 1 || !formatted[a] || !formatted[b] || no_gap_after[a] {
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
        && !no_gap_after[last]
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
