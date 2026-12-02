//! The foldable ranges of a script (UI-EDIT-10 candidates; M3c Task 32; NOTES surface 15),
//! computed by the worker from one analysis: the editor split's statements and the lexing.
//!
//! - **Statements:** from the first token (a leading comment stays above the fold) to the
//!   terminator.
//! - **Blocks:** a parenthesised group (from its `(` to before its `)`, so the closing line stays
//!   visible); `BEGIN … END`, `CASE … END`, `IF … END IF` and `LOOP … END LOOP` (to before the
//!   `END`); and a dollar-quoted body (the whole string), whose text is lexed again so the
//!   PL/pgSQL blocks inside it fold too (fix round 1, M6). A parenthesis left open at a `;`
//!   folds nothing; a `BEGIN` before `;` or `TRANSACTION`, `WORK`, … is a transaction command;
//!   an `IF` folds only once its `THEN` is seen (`IF(` and `IF EXISTS` never do); a `CASE` left
//!   open at a `;` never pairs with a later plain `END` (fix round 1, M12: only `END CASE`
//!   closes a `CASE` statement across `;`).
//! - **Comments:** a block comment, and a run of lines holding only a `--` comment; a blank
//!   line ends a run (fix round 1, I4: the lexer folds consecutive breaks into one token).
//! - **Regions:** `-- region <name>` to its `-- endregion` (`#region` too), nested; one left
//!   open folds nothing.
//!
//! Not folded by these token rules: `INSERT … VALUES` rows, and a MySQL procedure's
//! `BEGIN … END` under a client `DELIMITER` (the whole-text lexing reads `END$$` as one word).
//! ## m5-t24: the parser folds them ([`merge`]).
//!
//! Each spans at least [`MIN_FOLD_LINES`] lines and hides one (PO ruling R-DF-9: two lines, as
//! in VS Code; it replaced NOTES ruling M3c-43's three). Sorted by start, the outer one first on
//! a shared start; a range found twice is kept once.
//!
//! ## m5-t24: **parser folds (UI-EDIT-10 candidates).** A statement the worker's parse pass has
//! a tree for takes its blocks from the tree (`sql_ide::folding_ranges_in`: parenthesised
//! groups, `CASE … END`, compound `BEGIN … END`, `IF`/`LOOP`/`WHILE`/`REPEAT`, `INSERT … VALUES`
//! rows, a MySQL procedure under `DELIMITER`) instead of the token rules above; its comments,
//! its regions, its statement fold and its dollar-quoted bodies (and the PL/pgSQL blocks inside
//! them, which the tree does not read) stay the token rules'. A statement without a tree keeps
//! the token rules' blocks. The same [`MIN_FOLD_LINES`] rule holds. The editor maps the folded
//! ranges as before (`map_fold`, `FoldSet::prune`): a candidate list that lands late never
//! folds, unfolds or restores anything, so it never moves the caret or the view (R-DF-8).

use std::ops::Range;
use std::sync::Arc;

use hacivat_text::fold::{MIN_FOLD_LINES, map_fold};
use hacivat_text::{FoldKind, FoldRange};
use sql_dialect::DialectCtx;
use sql_lexer::{LexState, Lexed, TokenFlags, TokenKind, lex};
use sql_split::DocSnapshot;

use crate::service::DocShared;

fn range(r: sql_text::TextRange) -> Range<usize> {
    usize::from(r.start())..usize::from(r.end())
}

/// `r` spans at least [`MIN_FOLD_LINES`] lines of `text` and hides one (as
/// `hacivat_text::fold::can_fold` reads it: a last line holding only blanks before the range's
/// end, a block's closing `)` or `END`, stays visible). ## m4b-demofix-8 (F26, R-DF-9): at two
/// lines that last line can be all the range would hide, so a `(` … `)` on two lines is no range.
fn tall(text: &str, r: &Range<usize>) -> bool {
    text.get(r.clone()).is_some_and(|s| {
        let breaks = s.bytes().filter(|&b| b == b'\n').count();
        let last_blank = s
            .rfind('\n')
            .is_some_and(|k| s[k + 1..].chars().all(char::is_whitespace));
        breaks + 1 >= MIN_FOLD_LINES as usize && breaks - usize::from(last_blank) >= 1
    })
}

/// The line breaks in `s` (CRLF counts once, a lone CR once).
fn breaks(s: &str) -> usize {
    let b = s.as_bytes();
    (0..b.len())
        .filter(|&i| b[i] == b'\n' || (b[i] == b'\r' && b.get(i + 1) != Some(&b'\n')))
        .count()
}

/// The region marker a line comment is: `Some(true)` opens, `Some(false)` closes.
fn region_marker(comment: &str) -> Option<bool> {
    let body = comment.strip_prefix("--")?.trim_start();
    let body = body.strip_prefix('#').unwrap_or(body);
    let word: String = body
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_lowercase();
    match word.as_str() {
        "region" => Some(true),
        "endregion" => Some(false),
        _ => None,
    }
}

fn is(word: &str, any: &[&str]) -> bool {
    any.iter().any(|w| word.eq_ignore_ascii_case(w))
}

/// A word that, right after `BEGIN`, makes it a transaction command rather than a block.
fn begins_a_transaction(word: &str) -> bool {
    is(
        word,
        &[
            "TRANSACTION",
            "WORK",
            "TRAN",
            "ISOLATION",
            "READ",
            "DEFERRABLE",
            "NOT",
        ],
    )
}

/// What opened a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opener {
    Begin,
    Case,
    If,
    Loop,
}

/// An open block: what opened it, where, how many `;` had been seen then, and (an `IF`)
/// whether its `THEN` came.
#[derive(Debug, Clone, Copy)]
struct Open {
    kind: Opener,
    start: usize,
    semis: u32,
    confirmed: bool,
}

/// Collects foldable ranges over one text (the document, or a dollar-quoted body lexed again).
struct Scan<'a> {
    /// The whole document (ranges are checked against it).
    doc: &'a str,
    out: Vec<FoldRange>,
}

impl Scan<'_> {
    fn push(&mut self, r: Range<usize>, kind: FoldKind) {
        if r.start < r.end && tall(self.doc, &r) {
            self.out.push(FoldRange { range: r, kind });
        }
    }

    /// The blocks, parentheses, block comments and dollar bodies of `lexed` (a lexing of
    /// `text`, which starts at `base` in the document); at the top level (`top`) also the
    /// comment runs and regions.
    fn tokens(&mut self, text: &str, lexed: &Lexed, base: usize, ctx: &DialectCtx, top: bool) {
        let word = |i: usize| text.get(range(lexed.range(i))).unwrap_or("");
        let next_significant = |i: usize| (i + 1..lexed.len()).find(|&j| !lexed.is_trivia(j));
        let mut parens: Vec<usize> = Vec::new();
        let mut blocks: Vec<Open> = Vec::new();
        let mut regions: Vec<usize> = Vec::new();
        let mut semis = 0u32;
        // A token an `END x` already read (its `x`).
        let mut skip: Option<usize> = None;
        // A run of comment-only lines: its first comment's start, its last comment's end, its
        // line count; and whether the current line holds code, or anything at all, so far.
        let mut run: Option<(usize, usize, u32)> = None;
        let mut line_has_code = false;
        let mut line_is_blank = true;
        let close_run = |run: &mut Option<(usize, usize, u32)>, scan: &mut Self| {
            if let Some((s, e, n)) = run.take()
                && n >= MIN_FOLD_LINES
            {
                scan.out.push(FoldRange {
                    range: s..e,
                    kind: FoldKind::Comment,
                });
            }
        };
        for i in 0..lexed.len() {
            let local = range(lexed.range(i));
            let r = base + local.start..base + local.end;
            match lexed.kind(i) {
                TokenKind::Newline => {
                    // A blank line ends a run of comment lines: an empty line before this
                    // break, or more than one break in the token.
                    if line_is_blank || breaks(word(i)) > 1 {
                        close_run(&mut run, self);
                    }
                    line_has_code = false;
                    line_is_blank = true;
                    continue;
                }
                TokenKind::Whitespace => continue,
                TokenKind::LineComment if top => {
                    line_is_blank = false;
                    match region_marker(word(i)) {
                        Some(true) => {
                            regions.push(r.start);
                            close_run(&mut run, self);
                        }
                        Some(false) => {
                            if let Some(s) = regions.pop() {
                                self.push(s..r.end, FoldKind::Region);
                            }
                            close_run(&mut run, self);
                        }
                        None if !line_has_code => {
                            run = match run {
                                Some((s, _, n)) => Some((s, r.end, n + 1)),
                                None => Some((r.start, r.end, 1)),
                            };
                        }
                        None => close_run(&mut run, self),
                    }
                    line_has_code = true;
                    continue;
                }
                _ => {}
            }
            close_run(&mut run, self);
            line_has_code = true;
            line_is_blank = false;
            if skip == Some(i) {
                skip = None;
                continue;
            }
            match lexed.kind(i) {
                TokenKind::BlockComment => self.push(r, FoldKind::Comment),
                TokenKind::DollarString => {
                    self.push(r.clone(), FoldKind::Block);
                    if top {
                        self.dollar_body(word(i), lexed.flags(i), r.start, ctx);
                    }
                }
                TokenKind::LParen => parens.push(r.start),
                TokenKind::RParen => {
                    if let Some(s) = parens.pop() {
                        self.push(s..r.start, FoldKind::Block);
                    }
                }
                TokenKind::Semicolon => {
                    parens.clear();
                    semis += 1;
                    // An `IF` whose `THEN` never came (`DROP … IF EXISTS`) is no block.
                    while blocks
                        .last()
                        .is_some_and(|b| b.kind == Opener::If && !b.confirmed)
                    {
                        blocks.pop();
                    }
                }
                TokenKind::Word => {
                    let w = word(i);
                    let next = next_significant(i);
                    let open = |kind, confirmed| Open {
                        kind,
                        start: r.start,
                        semis,
                        confirmed,
                    };
                    if is(w, &["BEGIN"]) {
                        let tx = next.is_none_or(|j| {
                            lexed.kind(j) == TokenKind::Semicolon || begins_a_transaction(word(j))
                        });
                        if !tx {
                            blocks.push(open(Opener::Begin, true));
                        }
                    } else if is(w, &["CASE"]) {
                        blocks.push(open(Opener::Case, true));
                    } else if is(w, &["IF"]) {
                        if next.is_some_and(|j| lexed.kind(j) != TokenKind::LParen) {
                            blocks.push(open(Opener::If, false));
                        }
                    } else if is(w, &["LOOP"]) {
                        blocks.push(open(Opener::Loop, true));
                    } else if is(w, &["THEN"]) {
                        if let Some(b) = blocks.last_mut()
                            && b.kind == Opener::If
                        {
                            b.confirmed = true;
                        }
                    } else if is(w, &["END"]) {
                        let closer = next.filter(|&j| lexed.kind(j) == TokenKind::Word);
                        let target = match closer.map(word) {
                            Some(x) if is(x, &["IF"]) => Some(Opener::If),
                            Some(x) if is(x, &["LOOP"]) => Some(Opener::Loop),
                            Some(x) if is(x, &["CASE"]) => Some(Opener::Case),
                            Some(x) if is(x, &["WHILE", "REPEAT", "FOR"]) => {
                                skip = closer;
                                continue;
                            }
                            _ => None,
                        };
                        let found = match target {
                            Some(kind) => {
                                skip = closer;
                                blocks.iter().rposition(|b| b.kind == kind)
                            }
                            // A plain `END` closes a `BEGIN`, or a `CASE` of this statement.
                            None => blocks.iter().rposition(|b| {
                                b.kind == Opener::Begin
                                    || (b.kind == Opener::Case && b.semis == semis)
                            }),
                        };
                        if let Some(k) = found {
                            let s = blocks[k].start;
                            blocks.truncate(k);
                            self.push(s..r.start, FoldKind::Block);
                        }
                    }
                }
                _ => {}
            }
        }
        close_run(&mut run, self);
    }

    /// A dollar-quoted string's body (between its tags), lexed alone: its blocks fold too.
    fn dollar_body(&mut self, token: &str, flags: TokenFlags, at: usize, ctx: &DialectCtx) {
        let Some(tag_len) = token[1..].find('$').map(|k| k + 2) else {
            return;
        };
        let end = if flags.contains(TokenFlags::UNTERMINATED) || token.len() < tag_len * 2 {
            token.len()
        } else {
            token.len() - tag_len
        };
        let Some(body) = token.get(tag_len..end) else {
            return;
        };
        let inner = lex(
            body,
            crate::highlight::profile(ctx),
            ctx.modes,
            &LexState::Initial,
        );
        self.tokens(body, &inner, at + tag_len, ctx, false);
    }
}

/// The foldable ranges of `doc` (module docs).
pub fn folding_ranges(doc: &DocSnapshot) -> Vec<FoldRange> {
    let text = doc.text();
    let mut scan = Scan {
        doc: text,
        out: Vec::new(),
    };
    for st in doc.editor_split().statements() {
        let start = st.head.first_token.map_or(st.strict.start(), |t| t.start());
        let end = st
            .terminator
            .map_or(st.strict.end(), |t| t.end().max(st.strict.end()));
        scan.push(usize::from(start)..usize::from(end), FoldKind::Statement);
    }
    scan.tokens(text, doc.lexed(), 0, doc.ctx(), true);
    let mut out = scan.out;
    out.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then(b.range.end.cmp(&a.range.end))
    });
    out.dedup_by(|b, a| a.range == b.range);
    out
}

// ## m5-t24
/// The candidates of a statement's tree that fold, relative to its start: the tree's blocks
/// that span [`MIN_FOLD_LINES`] lines of `source` (the statement's text) and hide one. Parse
/// pool only (it walks the tree).
pub(crate) fn stmt_folds(
    root: &sql_syntax::SyntaxNode,
    source: &str,
) -> Box<[(Range<u32>, FoldKind)]> {
    sql_ide::folding_ranges_in(root)
        .into_iter()
        .filter_map(|c| {
            let r = range(c.range);
            tall(source, &r).then(|| {
                (
                    u32::from(c.range.start())..u32::from(c.range.end()),
                    FoldKind::Block,
                )
            })
        })
        .collect()
}

// ## m5-t24
/// The fold candidates of a version with parser folds: `token` (the analysis's, sorted as
/// [`folding_ranges`] sorts them) without the blocks that start inside a statement with a tree
/// (other than inside a dollar-quoted string, which the tree does not read), with that
/// statement's own blocks from its tree in their place.
pub(crate) fn merge(
    token: &[FoldRange],
    doc: &DocSnapshot,
    items: &[crate::highlight::L2Item],
) -> Vec<FoldRange> {
    /// A parsed statement: its range, its L2, the dollar-quoted strings inside it.
    type Parsed<'a> = (
        &'a Range<usize>,
        &'a crate::highlight::StmtL2,
        Vec<Range<usize>>,
    );
    let lexed = doc.lexed();
    let parsed: Vec<Parsed<'_>> = items
        .iter()
        .filter_map(|(r, l2)| {
            let l2 = l2.as_deref()?;
            let tr = sql_text::TextRange::new(size(r.start), size(r.end));
            let dollars = if lexed.is_empty() {
                Vec::new()
            } else {
                lexed
                    .tokens_in(tr)
                    .filter(|&i| lexed.kind(i) == TokenKind::DollarString)
                    .map(|i| range(lexed.range(i)))
                    .collect()
            };
            Some((r, l2, dollars))
        })
        .collect();
    let mut out: Vec<FoldRange> = token
        .iter()
        .filter(|f| {
            if f.kind != FoldKind::Block {
                return true;
            }
            let at = parsed.partition_point(|(r, _, _)| r.end <= f.range.start);
            match parsed.get(at) {
                Some((r, _, dollars)) if r.start <= f.range.start => dollars
                    .iter()
                    .any(|d| d.start <= f.range.start && f.range.end <= d.end),
                _ => true,
            }
        })
        .cloned()
        .collect();
    for (r, l2, _) in &parsed {
        out.extend(l2.folds.iter().map(|(rel, kind)| FoldRange {
            range: r.start + rel.start as usize..r.start + rel.end as usize,
            kind: *kind,
        }));
    }
    out.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then(b.range.end.cmp(&a.range.end))
    });
    out.dedup_by(|b, a| a.range == b.range);
    out
}

fn size(n: usize) -> sql_text::TextSize {
    sql_text::TextSize::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The foldable ranges at `version`: the latest analysis's, mapped through the changes since
/// as the editor maps a fold (`hacivat_text::fold::map_fold`: text typed at a range's start goes
/// above it, at its end stays outside; fix round 1, M10); a range whose first character an edit
/// deleted goes. None when the analysis is newer or the changes since are no longer known. The
/// editor asks once per version and again when an analysis lands.
///
/// ## m5-t24: the newest syntax's candidates (with parser folds, [`merge`]) when the changes
/// since it are known (## m5-t24-fr1: under an older SQL context too, until the new one lands), mapped the same way, even
/// when a newer analysis landed: until the next syntax lands, a parsed statement's blocks do not
/// fall back to the token rules' on every keystroke. The editor asks again when a syntax lands.
pub(crate) fn at(sh: &DocShared, version: u64) -> Arc<[FoldRange]> {
    // ## m5-t24-fr1: an older context's syntax too, until the new one lands (a connect keeps
    // the `VALUES` rows and `DELIMITER` bodies).
    if let Some(s) = sh.syntax()
        && s.version <= version
        && let Some(folds) = mapped(sh, s.version, &s.l2.folds, version)
    {
        return folds;
    }
    let Some(a) = sh.latest() else {
        return Arc::from([]);
    };
    mapped(sh, a.version, &a.folds, version).unwrap_or_else(|| Arc::from([]))
}

/// `folds` (of version `from`) at `version`; `None` when `from` is newer or the changes since
/// are not known.
fn mapped(
    sh: &DocShared,
    from: u64,
    folds: &Arc<[FoldRange]>,
    version: u64,
) -> Option<Arc<[FoldRange]>> {
    if from == version {
        return Some(folds.clone());
    }
    if from > version {
        return None;
    }
    sh.with_descs(from, version, |descs| {
        folds
            .iter()
            .filter_map(|f| {
                let mut r = f.range.clone();
                for d in descs {
                    r = map_fold(d, &r)?;
                }
                Some(FoldRange {
                    range: r,
                    kind: f.kind,
                })
            })
            .collect::<Vec<_>>()
    })
    .map(Arc::from)
}
