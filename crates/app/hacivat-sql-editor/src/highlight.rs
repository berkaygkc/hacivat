//! Lexical highlighting (UI-EDIT-11 L1; Task 24): `sql_lexer::TokenClass` to the editor's
//! `HighlightClass` (R-M3-42), rebased through the editor's change log.
//!
//! **Classes.** A word directly followed by `(` is a `Function`, unless it is a reserved
//! keyword (`IN(`, `VALUES(`… stay keywords; `count(`, `coalesce(`, `left(` are calls). A
//! dollar-quoted string is split into its two `DollarTag`s and its `String` body (the lexer
//! never returns `DollarTag`). A running MySQL/MariaDB executable comment (`/*! … */`, gate
//! active or unknown) is marked `ExecComment` whole, which the element paints as the inlay
//! well with comment ink, and the tokens of its body get their own classes on top; one whose
//! gate the server is below is a plain `Comment`. White space is not marked.
//!
//! **Regions.** psql/mysql/sqlite3 client commands are `MetaCommand` and `COPY … FROM STDIN`
//! rows are data (`String`, their `\.` a `MetaCommand`), from the editor split, whatever the
//! whole-text lexing reads inside them.
//!
//! **Known divergence (cosmetic).** The colours come from `DocSnapshot::lexed()`, one lexing
//! of the whole text. After a client command, `COPY` data or a client delimiter the splitter
//! lexes again from its own state, so past such a region the colours can differ from the split
//! (a quote in `COPY` rows colours the SQL after them as a string). Run and the preview use the
//! split, never these colours.
//!
//! **Rebasing (R-M3-22).** Marks are computed for the analysed version's text. When the editor
//! is ahead, the visible range is mapped back conservatively, the marks of that older range
//! are mapped forward through the editor's `ChangeLog` as `RangeKind::Content` (a token an
//! edit touched since is dropped, so it paints plain until the next analysis), and an analysis
//! older than the log paints nothing.
//!
//! ## m5-t24: **L2, syntactic roles (UI-EDIT-11 step 2).** The worker's parse pass reads each
//! statement's tree on the parse pool (`sql_ide::syntax_roles_in`, R-M5-25) into a
//! [`StmtL2`]: its roles as editor classes, relative to the statement's start (a moved
//! statement keeps them; a tree kept or shared through the green cache keeps its `StmtL2`). The
//! UI thread walks no tree: it shifts the visible statements' spans. The roles paint over L1:
//! a keyword the tree reads as a name is an identifier (`SELECT name, type`), a call's name a
//! function (and a name before `(` that is no call, `INSERT INTO t(a)`, an identifier), a type
//! name a keyword (built-in types are keywords; every type looks alike), an alias, a CTE name
//! and a label an identifier (the editor has no alias class yet). A token inside an `ERROR`
//! node keeps its L1 ink and takes the error token's `text_3` underline (## m5-t24-fr1,
//! controller ruling: no colour changes; never red, Hue Is Meaning), drawn when R-M5-13 allows
//! (`ErrorHold`). A quoted name keeps its class.
//!
//! **No flash between L1 and L2 (PO).** The newest landed syntax's roles are rebased through
//! the editor's change log on their own, exactly as the analysis's marks are, and painted over
//! them until the next syntax lands: an edit never makes the untouched tokens fall back to
//! their L1 colour, whichever of a version's analysis and syntax lands first (they land in
//! either order, ADR 0010 `m5-t18-fr1`). A token an edit touched has no older role (it shows
//! L1 until its version's tree lands), and a newer syntax paints its roles even over a token
//! the older analysis has no mark for.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use hacivat_text::display::{Decoration, RangeSet};
use hacivat_text::{ChangeDesc, ChangeLog, RangeKind, Rebased, Snapshot};
// ## m5-t24
use hacivat_text::{FoldKind, FoldRange};
use hacivat_ui_editor::{DecorationSource, HighlightClass, SourceId};
// ## m5-t24-fr1
use hacivat_ui_editor::ERROR_UNDERLINE;
use sql_dialect::{DialectCtx, DialectId, KwCategory, lex_profile};
use sql_ide::{SyntaxRole, syntax_roles_in};
use sql_lexer::{
    GateStatus, LexState, Lexed, TokenClass, TokenFlags, TokenKind, exec_comment,
    exec_comment_gate, lex, token_class,
};
use sql_parser::incremental::{DocSyntax, StmtSyntax};
use sql_split::DocSnapshot;
use sql_text::{TextRange, TextSize};

use crate::service::DocShared;
use crate::worker::Analysis;
// ## m5-t24
use crate::worker::Syntax;

/// The highlight source's ID ("24": its task).
pub(crate) const SOURCE_ID: SourceId = SourceId(24);

type Spans = Vec<(Range<usize>, HighlightClass)>;

fn size(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap_or(u32::MAX))
}

fn range(r: TextRange) -> Range<usize> {
    usize::from(r.start())..usize::from(r.end())
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// The lexer's class of a token, as the editor's class (`None`: nothing painted).
fn editor_class(class: TokenClass) -> Option<HighlightClass> {
    Some(match class {
        TokenClass::Keyword => HighlightClass::Keyword,
        TokenClass::Identifier => HighlightClass::Ident,
        TokenClass::QuotedIdentifier => HighlightClass::QuotedIdent,
        TokenClass::String => HighlightClass::String,
        TokenClass::Number => HighlightClass::Number,
        TokenClass::Comment => HighlightClass::Comment,
        TokenClass::Operator => HighlightClass::Operator,
        TokenClass::Punctuation => HighlightClass::Punct,
        TokenClass::Parameter => HighlightClass::Param,
        TokenClass::DollarTag => HighlightClass::DollarTag,
        TokenClass::ExecutableComment => HighlightClass::ExecComment,
        TokenClass::OptimizerHint => HighlightClass::Hint,
        TokenClass::ClientCommand => HighlightClass::MetaCommand,
        TokenClass::Error => HighlightClass::ErrorToken,
        _ => return None,
    })
}

/// Token `i` is directly followed by `(`.
fn called(lexed: &Lexed, i: usize) -> bool {
    i + 1 < lexed.len() && lexed.kind(i + 1) == TokenKind::LParen
}

/// The pieces of token `i` of `lexed` (a lexing of `text`), offsets moved by `base`; an
/// executable comment is left to the caller ([`push_token`]).
fn token_pieces(text: &str, lexed: &Lexed, i: usize, base: usize, out: &mut Spans) {
    let (kind, flags, kw) = (lexed.kind(i), lexed.flags(i), lexed.keyword(i));
    let r = range(lexed.range(i));
    let Some(class) = editor_class(token_class(kind, flags, kw)) else {
        return;
    };
    let class = match class {
        HighlightClass::Ident if called(lexed, i) => HighlightClass::Function,
        HighlightClass::Keyword
            if called(lexed, i) && kw.is_some_and(|k| k.category != KwCategory::Reserved) =>
        {
            HighlightClass::Function
        }
        HighlightClass::String if kind == TokenKind::DollarString => {
            dollar_pieces(text, r, flags, base, out);
            return;
        }
        other => other,
    };
    out.push((base + r.start..base + r.end, class));
}

/// A dollar-quoted string: its opening tag, its body, its closing tag (none when it runs to
/// the end of the text).
fn dollar_pieces(text: &str, r: Range<usize>, flags: TokenFlags, base: usize, out: &mut Spans) {
    let whole = (base + r.start..base + r.end, HighlightClass::String);
    let Some(token) = text.get(r.clone()) else {
        out.push(whole);
        return;
    };
    // The tag is `$`, an identifier without `$`, and `$`: the second `$` is right after it.
    let open = match token.strip_prefix('$').and_then(|rest| rest.find('$')) {
        Some(at) => at + 2,
        None => {
            out.push(whole);
            return;
        }
    };
    let tag = &token[..open];
    let closed = !flags.contains(TokenFlags::UNTERMINATED)
        && token.len() >= 2 * open
        && token.ends_with(tag);
    let (s, e) = (base + r.start, base + r.end);
    out.push((s..s + open, HighlightClass::DollarTag));
    let body_end = if closed { e - open } else { e };
    if s + open < body_end {
        out.push((s + open..body_end, HighlightClass::String));
    }
    if closed {
        out.push((e - open..e, HighlightClass::DollarTag));
    }
}

/// Whether token `i` is an executable comment that runs (or may run) on the server.
fn running_exec_comment(text: &str, lexed: &Lexed, i: usize, ctx: &DialectCtx) -> bool {
    lexed.kind(i) == TokenKind::ExecutableComment
        && token_class(lexed.kind(i), lexed.flags(i), lexed.keyword(i))
            == TokenClass::ExecutableComment
        && exec_comment_gate(text, lexed, i, ctx) != GateStatus::Inactive
}

/// The pieces of the document's token `i` (its own text and lexing), with the inner tokens of
/// a running executable comment from `inner`.
fn push_token(
    doc: &DocSnapshot,
    i: usize,
    inner: &[(Range<usize>, HighlightClass)],
    out: &mut Spans,
) {
    let (text, lexed) = (doc.text(), doc.lexed());
    if lexed.kind(i) == TokenKind::ExecutableComment
        && token_class(lexed.kind(i), lexed.flags(i), lexed.keyword(i))
            == TokenClass::ExecutableComment
    {
        let r = range(lexed.range(i));
        if exec_comment_gate(text, lexed, i, doc.ctx()) == GateStatus::Inactive {
            out.push((r, HighlightClass::Comment));
            return;
        }
        out.push((r.clone(), HighlightClass::ExecComment));
        let from = inner.partition_point(|(x, _)| x.end <= r.start);
        out.extend(
            inner[from..]
                .iter()
                .take_while(|(x, _)| x.start < r.end)
                .cloned(),
        );
        return;
    }
    token_pieces(text, lexed, i, 0, out);
}

/// The lexer profile of `ctx` (the generic one when the dialect has none), as the splitter
/// picks it.
// ## m3c-t32-fold (named exception): the fold scan lexes dollar bodies with it.
pub(crate) fn profile(ctx: &DialectCtx) -> &'static sql_dialect::LexDialect {
    match lex_profile(ctx) {
        Ok(p) => p,
        Err(_) => match lex_profile(&DialectCtx::new(DialectId::Generic, None)) {
            Ok(p) => p,
            Err(_) => unreachable!("the generic dialect always has a lexer profile"),
        },
    }
}

/// The tokens inside every running executable comment of `doc`: each body lexed alone, as the
/// server reads it (worker side).
pub(crate) fn exec_inner(doc: &DocSnapshot) -> Spans {
    let (text, lexed, ctx) = (doc.text(), doc.lexed(), doc.ctx());
    let mut out = Vec::new();
    for i in 0..lexed.len() {
        if !running_exec_comment(text, lexed, i, ctx) {
            continue;
        }
        let Some(ec) = exec_comment(text, lexed, i) else {
            continue;
        };
        let body = range(ec.body);
        let Some(body_text) = text.get(body.clone()) else {
            continue;
        };
        let inner = lex(body_text, profile(ctx), ctx.modes, &LexState::Initial);
        for j in 0..inner.len() {
            token_pieces(body_text, &inner, j, body.start, &mut out);
        }
    }
    out
}

/// Client commands and `COPY … FROM STDIN` data from the editor split, sorted, overlaps
/// clipped (worker side).
pub(crate) fn regions(doc: &DocSnapshot) -> Spans {
    let split = doc.editor_split();
    let mut out: Spans = split
        .client
        .iter()
        .map(|c| (range(c.range), HighlightClass::MetaCommand))
        .collect();
    for st in split.statements() {
        if let Some(data) = st.copy_data {
            out.push((range(data.rows), HighlightClass::String));
            if let Some(end) = data.end {
                out.push((range(end), HighlightClass::MetaCommand));
            }
        }
    }
    out.retain(|(r, _)| !r.is_empty());
    out.sort_by_key(|(r, _)| (r.start, r.end));
    // Not overlapping, so their ends are sorted too (the lookups below rely on it).
    let mut clipped: Spans = Vec::with_capacity(out.len());
    for (r, class) in out {
        let start = clipped
            .last()
            .map_or(r.start, |(last, _)| r.start.max(last.end));
        if start < r.end {
            clipped.push((start..r.end, class));
        }
    }
    clipped
}

/// The entries of a sorted, non-overlapping list that overlap `r`.
fn overlapping<'a>(
    list: &'a [(Range<usize>, HighlightClass)],
    r: &Range<usize>,
) -> &'a [(Range<usize>, HighlightClass)] {
    let from = list.partition_point(|(x, _)| x.end <= r.start);
    let to = list.partition_point(|(x, _)| x.start < r.end);
    &list[from..to.max(from)]
}

/// `piece` without the parts `regions` (sorted, not overlapping) cover.
fn push_outside(
    piece: (Range<usize>, HighlightClass),
    regions: &[(Range<usize>, HighlightClass)],
    out: &mut Spans,
) {
    let (mut r, class) = piece;
    for (x, _) in regions {
        if x.end <= r.start || r.end <= x.start {
            continue;
        }
        if r.start < x.start {
            out.push((r.start..x.start, class));
        }
        r.start = x.end.max(r.start);
        if r.start >= r.end {
            return;
        }
    }
    out.push((r, class));
}

/// The marks of the analysed text over `r` (its coordinates), sorted by start.
pub(crate) fn spans_in(a: &Analysis, r: Range<usize>) -> Spans {
    let lexed = a.doc.lexed();
    let len = a.doc.text().len();
    let r = r.start.min(len)..r.end.min(len);
    let regions = overlapping(&a.regions, &r);
    let mut raw = Spans::new();
    if !lexed.is_empty() {
        for i in lexed.tokens_in(TextRange::new(size(r.start), size(r.end.max(r.start)))) {
            push_token(&a.doc, i, &a.exec_inner, &mut raw);
        }
    }
    let mut out = Spans::with_capacity(raw.len() + regions.len());
    for piece in raw {
        push_outside(piece, regions, &mut out);
    }
    out.extend(regions.iter().cloned());
    out.retain(|(x, _)| overlaps(x, &r) || (r.is_empty() && x.start == r.start));
    out.sort_by_key(|(x, _)| x.start);
    out
}

/// `r` (in the text after `d`) mapped back to the text before it, widened to a range that
/// holds every position that maps into `r`.
pub(crate) fn back_map(r: Range<usize>, d: &ChangeDesc) -> Range<usize> {
    let Some(changed) = d.changed_range() else {
        return r;
    };
    let grow = d.len_new().saturating_sub(d.len_old());
    let shrink = d.len_old().saturating_sub(d.len_new());
    let old = |p: usize| p - grow + shrink;
    let old_changed_end = old(changed.end);
    let lo = if r.start <= changed.start {
        r.start
    } else if r.start >= changed.end {
        old(r.start)
    } else {
        changed.start
    };
    let hi = if r.end <= changed.start {
        r.end
    } else if r.end >= changed.end {
        old(r.end)
    } else {
        old_changed_end
    };
    lo.min(d.len_old())..hi.clamp(lo, d.len_old()).max(lo.min(d.len_old()))
}

/// The marks over `r` at `snap`'s version from analysis `a`, rebased through `log` when `a` is
/// older; empty when it cannot be rebased.
pub(crate) fn marks_at(a: &Analysis, snap: &Snapshot, log: &ChangeLog, r: Range<usize>) -> Spans {
    rebased(a.version, snap, log, r, |old| spans_in(a, old))
}

// ## m5-t24: the rebasing `marks_at` did, shared with the L2 roles.
/// The spans `at` gives over a range of version `version`'s text, for `r` at `snap`'s version:
/// `r` mapped back, `at`'s spans there mapped forward through `log` as `RangeKind::Content` (a
/// span an edit touched since is dropped); empty when `version` is newer than the text or older
/// than the log.
fn rebased(
    version: u64,
    snap: &Snapshot,
    log: &ChangeLog,
    r: Range<usize>,
    at: impl FnOnce(Range<usize>) -> Spans,
) -> Spans {
    if version == snap.version {
        return at(r);
    }
    if version > snap.version || log.version() != snap.version {
        return Spans::new();
    }
    let Some(descs) = log.descs_since(version) else {
        return Spans::new();
    };
    let descs: Vec<&ChangeDesc> = descs.collect();
    let old = descs.iter().rev().fold(r.clone(), |r, d| back_map(r, d));
    let mut out: Spans = at(old)
        .into_iter()
        .filter_map(
            |(x, class)| match log.rebase(version, x, RangeKind::Content) {
                Rebased::Mapped(m) if !m.is_empty() && overlaps(&m, &r) => Some((m, class)),
                _ => None,
            },
        )
        .collect();
    out.sort_by_key(|(x, _)| x.start);
    out
}

// ## m5-t24: L2.
/// One statement's L2, read from its tree on the parse pool: its roles as editor classes and
/// its parser fold candidates, both relative to the statement's start, sorted. It holds no
/// tree, so it drops anywhere.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StmtL2 {
    pub roles: Box<[(Range<u32>, HighlightClass)]>,
    /// The candidates that fold (`MIN_FOLD_LINES`, R-DF-9), from `folds::stmt_folds`.
    pub folds: Box<[(Range<u32>, FoldKind)]>,
}

/// A version's L2: one entry per statement of its `DocSyntax` (its strict range in the
/// document, and its L2 when it has a tree), and the version's fold candidates (the analysis's,
/// with each parsed statement's blocks from its tree, `folds::merge`).
#[derive(Debug, Default)]
pub(crate) struct SyntaxL2 {
    pub items: Vec<L2Item>,
    pub folds: Arc<[FoldRange]>,
}

/// One statement of a [`SyntaxL2`]: its strict range in the document, and its L2 when it has a
/// tree.
pub(crate) type L2Item = (Range<usize>, Option<Arc<StmtL2>>);

/// The editor class of a role (`None`: the role paints nothing over L1). `ErrorToken` marks
/// the error style's spans: ## m5-t24-fr1, they are drawn as an underline over L1's ink
/// (`ERROR_UNDERLINE`), never as that class.
fn role_class(role: SyntaxRole) -> Option<HighlightClass> {
    Some(match role {
        SyntaxRole::Error => HighlightClass::ErrorToken,
        SyntaxRole::Function => HighlightClass::Function,
        SyntaxRole::Type => HighlightClass::Keyword,
        SyntaxRole::KeywordAsIdentifier
        | SyntaxRole::Name
        | SyntaxRole::Alias
        | SyntaxRole::Cte
        | SyntaxRole::Label => HighlightClass::Ident,
        _ => return None,
    })
}

/// The L2 of one parsed statement (`None` without a tree). Parse pool only: it walks the tree.
fn stmt_l2(item: &StmtSyntax, ctx: &DialectCtx) -> Option<StmtL2> {
    let green = item.green.as_ref()?;
    let root = sql_syntax::SyntaxNode::new_root(green.clone());
    let all = root.text_range();
    let roles = syntax_roles_in(&root, ctx, all)
        .into_iter()
        .filter_map(|(r, role)| {
            role_class(role).map(|c| (u32::from(r.start())..u32::from(r.end()), c))
        })
        .collect();
    let folds = crate::folds::stmt_folds(&root, item.source.as_deref().unwrap_or(""));
    Some(StmtL2 { roles, folds })
}

/// The identity of a tree (its green node's address): a tree kept from the previous pass, or
/// shared through the green cache, has one.
fn tree_id(item: &StmtSyntax) -> Option<usize> {
    item.green.as_ref().map(|g| {
        let data: *const _ = &**g;
        data.cast::<u8>() as usize
    })
}

/// The L2 of `syntax` (the trees of `doc`'s version), reusing `old`'s for every tree that
/// `old_syntax` (whose items `old` follows; the caller keeps its trees alive, so no address is
/// reused) already had: a kept or shared tree is read once. `token_folds` are the analysis's of
/// this version. Parse pool only.
pub(crate) fn syntax_l2(
    doc: &DocSnapshot,
    syntax: &DocSyntax,
    old_syntax: &DocSyntax,
    old: &SyntaxL2,
    token_folds: &Arc<[FoldRange]>,
) -> SyntaxL2 {
    debug_assert!(
        sql_parser::pool::on_big_stack(),
        "a tree walk off the big stack (R-M5-25)"
    );
    let mut known: HashMap<usize, Arc<StmtL2>> = old_syntax
        .items
        .iter()
        .zip(&old.items)
        .filter_map(|(it, (_, l2))| Some((tree_id(it)?, l2.clone()?)))
        .collect();
    let items: Vec<L2Item> = syntax
        .items
        .iter()
        .map(|it| {
            let r = range(it.range);
            let Some(id) = tree_id(it) else {
                return (r, None);
            };
            if let Some(l2) = known.get(&id) {
                return (r, Some(l2.clone()));
            }
            let l2 = stmt_l2(it, doc.ctx()).map(Arc::new);
            if let Some(l2) = &l2 {
                known.insert(id, l2.clone());
            }
            (r, l2)
        })
        .collect();
    let folds: Arc<[FoldRange]> = crate::folds::merge(token_folds, doc, &items).into();
    // The same candidates as before keep their `Arc` (the landing compares it).
    let folds = if *folds == *old.folds {
        old.folds.clone()
    } else {
        folds
    };
    SyntaxL2 { items, folds }
}

/// The L2 roles over `r` (offsets of the syntax's text), sorted, not overlapping. The roles of
/// each statement are binary-searched to `r` (## m5-t24-fr1: the cost follows what is in view,
/// not the statement's size).
fn l2_spans_in(l2: &SyntaxL2, r: Range<usize>) -> Spans {
    let from = l2.items.partition_point(|(x, _)| x.end < r.start);
    let mut out = Spans::new();
    for (x, item) in &l2.items[from..] {
        if x.start > r.end {
            break;
        }
        let Some(item) = item else {
            continue;
        };
        // `r` relative to the statement.
        let lo = r.start.saturating_sub(x.start);
        let hi = r.end.saturating_sub(x.start);
        let first = item
            .roles
            .partition_point(|(rel, _)| rel.end as usize <= lo);
        for (rel, class) in item.roles[first..]
            .iter()
            .take_while(|(rel, _)| (rel.start as usize) < hi)
        {
            let m = x.start + rel.start as usize..x.start + rel.end as usize;
            if overlaps(&m, &r) {
                out.push((m, *class));
            }
        }
    }
    out
}

/// The L2 roles over `r` at `snap`'s version from syntax `s`, rebased through `log` when `s` is
/// older (as the analysis's marks are). The `ErrorToken` entries are the error style's spans
/// (painted as an underline, [`ErrorHold`]), the others classes over L1 ([`overlay`]).
pub(crate) fn roles_at(s: &Syntax, snap: &Snapshot, log: &ChangeLog, r: Range<usize>) -> Spans {
    rebased(s.version, snap, log, r, |old| l2_spans_in(&s.l2, old))
}

/// `l1` (sorted by start) with `l2` (sorted, not overlapping) painted over it: a mark of the
/// same range takes the role's class (a quoted name and the executable-comment well keep
/// theirs), and a role over text no mark covers is added (a token the older analysis's marks
/// lost to an edit, which a newer tree knows).
pub(crate) fn overlay(l1: Spans, l2: &[(Range<usize>, HighlightClass)]) -> Spans {
    if l2.is_empty() {
        return l1;
    }
    let mut out = Spans::with_capacity(l1.len() + l2.len());
    for (r, class) in &l1 {
        let at = l2.partition_point(|(x, _)| x.start < r.start);
        let class = match l2.get(at) {
            Some((x, c))
                if x == r
                    && *class != HighlightClass::ExecComment
                    && !(*class == HighlightClass::QuotedIdent && *c == HighlightClass::Ident) =>
            {
                *c
            }
            _ => *class,
        };
        out.push((r.clone(), class));
    }
    for (x, c) in l2 {
        // The marks that start before `x` ends; the last two hold any that covers it (an
        // executable comment's well and the token inside it).
        let before = l1.partition_point(|(m, _)| m.start < x.end);
        let covered = l1[..before]
            .iter()
            .rev()
            .take(2)
            .any(|(m, _)| overlaps(m, x));
        if !covered {
            out.push((x.clone(), *c));
        }
    }
    out.sort_by_key(|(x, _)| x.start);
    out
}

/// The last answer, for the same analysis, version and range (a repaint of an unchanged frame).
struct Cached {
    analysis: Arc<Analysis>,
    // ## m5-t24: and the same L2; ## m5-t24-fr1: the same main caret and hold state.
    l2: Option<Arc<SyntaxL2>>,
    caret: usize,
    free: bool,
    version: u64,
    range: Range<usize>,
    set: Arc<RangeSet<Decoration>>,
}

// ## m5-t24-fr1 (I1, I2): R-M5-13 for the error style, as ADR 0007 `m5-t08` "Timing" defines it
// for parse errors.
/// Which error spans (the `ERROR` nodes' tokens) the frames have drawn and which wait, at
/// `version`, mapped through every edit (`RangeKind::Content`: a span an edit touched is a new
/// one when its tree lands).
///
/// - A span not drawn before, that touches the statement holding the main caret (its smart
///   span from [`crate::statements`], ends included; without one, the caret's line), waits.
/// - It shows when the caret leaves that statement, or when `PARSE_IDLE`
///   (`hacivat_ui_editor::diagnostics`) passes after the last edit (the service's idle timer
///   repaints then). No edit since the document opened counts as idle: an opened file's errors
///   show at once.
/// - A span already drawn stays drawn, also when the caret moves into its statement: nothing
///   blinks on a caret move or a repeat.
///
/// ## m5-t24-fr2 (N1): **bounded by what is in view, never by history.** The spans are sorted
/// sets (`(start, end)`); a frame reads and changes only the spans of the range it paints
/// (range queries). Spans farther than [`HOLD_WINDOW`] from the painted range are forgotten
/// before a rebase (so an edit maps only the spans near the view) and whenever more than
/// [`HOLD_CAP`] are kept (a long scroll). Forgetting a far drawn span is allowed by R-M5-13: it
/// was not on screen, and it can only wait once, if it comes back new in the caret's statement.
#[derive(Debug, Default)]
struct ErrorHold {
    version: u64,
    shown: BTreeSet<(usize, usize)>,
    held: BTreeSet<(usize, usize)>,
}

/// The bytes around the painted range whose spans are kept: four times the range, at least
/// 16 KiB (a few viewports).
fn hold_window(range: &Range<usize>) -> Range<usize> {
    let pad = (range.len() * 4).max(HOLD_WINDOW);
    range.start.saturating_sub(pad)..range.end.saturating_add(pad)
}

/// [`hold_window`]'s least padding.
const HOLD_WINDOW: usize = 16 * 1024;
/// The most spans kept before the far ones are forgotten.
const HOLD_CAP: usize = 4096;
/// The longest error token a range query looks back for (a longer one starting before the
/// painted range is left as it is until it comes into view whole).
const LOOK_BACK: usize = 4096;

/// The spans of `set` that touch `r`.
fn touching(set: &BTreeSet<(usize, usize)>, r: &Range<usize>) -> Vec<(usize, usize)> {
    set.range((r.start.saturating_sub(LOOK_BACK), 0)..(r.end, 0))
        .filter(|(s, e)| *s < r.end && r.start < *e)
        .copied()
        .collect()
}

impl ErrorHold {
    /// Keeps only the spans inside `window`.
    fn forget_outside(&mut self, window: &Range<usize>) {
        let keep = |(s, e): &(usize, usize)| *e > window.start && *s < window.end;
        self.shown.retain(keep);
        self.held.retain(keep);
    }

    /// Forgets the spans far from `range` once more than [`HOLD_CAP`] are kept.
    fn bound(&mut self, range: &Range<usize>) {
        if self.shown.len() + self.held.len() > HOLD_CAP {
            self.forget_outside(&hold_window(range));
        }
    }

    /// Brings the spans near `range` to `snap`'s version through `log` (none survive a gap);
    /// the far ones are forgotten first.
    fn follow(&mut self, snap: &Snapshot, log: &ChangeLog, range: &Range<usize>) {
        if self.version == snap.version {
            self.bound(range);
            return;
        }
        let from = self.version;
        let known =
            from < snap.version && log.version() == snap.version && log.descs_since(from).is_some();
        if known {
            // The window in the older text: the spans that map near `range`.
            let window = match log.descs_since(from) {
                Some(descs) => {
                    let descs: Vec<&ChangeDesc> = descs.collect();
                    descs
                        .iter()
                        .rev()
                        .fold(hold_window(range), |r, d| back_map(r, d))
                }
                None => 0..0,
            };
            self.forget_outside(&window);
            let map = |set: &BTreeSet<(usize, usize)>| -> BTreeSet<(usize, usize)> {
                set.iter()
                    .filter_map(|&(s, e)| match log.rebase(from, s..e, RangeKind::Content) {
                        Rebased::Mapped(m) if !m.is_empty() => Some((m.start, m.end)),
                        _ => None,
                    })
                    .collect()
            };
            self.shown = map(&self.shown);
            self.held = map(&self.held);
        } else {
            self.shown.clear();
            self.held.clear();
        }
        self.version = snap.version;
    }

    /// The spans of `errors` (over `range`, at the current version, sorted) to draw.
    /// `region`: the caret's statement, or `None` when nothing waits (idle, or no edit since
    /// open).
    fn decide(
        &mut self,
        range: &Range<usize>,
        errors: &[Range<usize>],
        region: Option<&Range<usize>>,
    ) -> Vec<Range<usize>> {
        let present =
            |k: &(usize, usize)| errors.binary_search_by(|x| (x.start, x.end).cmp(k)).is_ok();
        // What is gone from this range is forgotten.
        for k in touching(&self.shown, range) {
            if !present(&k) {
                self.shown.remove(&k);
            }
        }
        for k in touching(&self.held, range) {
            if !present(&k) {
                self.held.remove(&k);
            }
        }
        let waits = |x: &Range<usize>| region.is_some_and(|s| x.start <= s.end && x.end >= s.start);
        let mut out = Vec::with_capacity(errors.len());
        for e in errors {
            let k = (e.start, e.end);
            if self.shown.contains(&k) {
                out.push(e.clone());
            } else if waits(e) {
                self.held.insert(k);
            } else {
                self.held.remove(&k);
                self.shown.insert(k);
                out.push(e.clone());
            }
        }
        out
    }
}

/// The document's highlight source (`DecorationSource`), reading the latest analysis.
pub(crate) struct HighlightSource {
    shared: Rc<DocShared>,
    cache: RefCell<Option<Cached>>,
    // ## m5-t24-fr1
    hold: RefCell<ErrorHold>,
}

impl HighlightSource {
    pub(crate) fn new(shared: Rc<DocShared>) -> Self {
        HighlightSource {
            shared,
            cache: RefCell::new(None),
            hold: RefCell::new(ErrorHold::default()),
        }
    }

    // ## m5-t24-fr1
    /// The statement holding the main caret of `snap` (the smart span, ends included), else the
    /// caret's line.
    fn caret_region(&self, snap: &Snapshot) -> Range<usize> {
        let head = snap.selection.main().head;
        let spans = crate::statements::uncached(&self.shared, snap.version, head..head);
        if let Some(s) = spans
            .iter()
            .find(|s| s.smart.start <= head && head <= s.smart.end)
        {
            return s.smart.clone();
        }
        let buf = &snap.buffer;
        buf.line_range(buf.byte_to_line(head.min(buf.len_bytes())), false)
    }
}

impl DecorationSource for HighlightSource {
    fn id(&self) -> SourceId {
        SOURCE_ID
    }

    /// Tokens paint under every other source.
    fn priority(&self) -> i16 {
        0
    }

    fn decorations(
        &self,
        snap: &Snapshot,
        log: &ChangeLog,
        range: Range<usize>,
    ) -> Arc<RangeSet<Decoration>> {
        let Some(a) = self.shared.latest() else {
            return Arc::new(RangeSet::default());
        };
        // ## m5-t24: the newest syntax's roles over the analysis's marks.
        let syntax = self.shared.syntax();
        let l2 = syntax.as_ref().map(|s| s.l2.clone());
        let caret = snap.selection.main().head;
        // ## m5-t24-fr1: nothing waits while idle or before the first edit.
        let free = self.shared.errors_free();
        if let Some(c) = self.cache.borrow().as_ref()
            && Arc::ptr_eq(&c.analysis, &a)
            && match (&c.l2, &l2) {
                (Some(x), Some(y)) => Arc::ptr_eq(x, y),
                (None, None) => true,
                _ => false,
            }
            && c.caret == caret
            && c.free == free
            && c.version == snap.version
            && c.range == range
        {
            return c.set.clone();
        }
        let marks = marks_at(&a, snap, log, range.clone());
        let (roles, errors): (Spans, Spans) = match &syntax {
            Some(s) => roles_at(s, snap, log, range.clone())
                .into_iter()
                .partition(|(_, c)| *c != HighlightClass::ErrorToken),
            None => (Spans::new(), Spans::new()),
        };
        let marks = overlay(marks, &roles);
        // ## m5-t24-fr1 (controller ruling): the error style is an underline over the token's
        // own ink, drawn as R-M5-13 allows ([`ErrorHold`]).
        let errors: Vec<Range<usize>> = errors.into_iter().map(|(r, _)| r).collect();
        let drawn = {
            let mut hold = self.hold.borrow_mut();
            hold.follow(snap, log, &range);
            let region = (!free).then(|| self.caret_region(snap));
            let drawn = hold.decide(&range, &errors, region.as_ref());
            self.shared.note_held(!hold.held.is_empty());
            drawn
        };
        let mut all: Vec<(Range<usize>, Decoration)> = marks
            .into_iter()
            .map(|(r, class)| {
                (
                    r,
                    Decoration::Mark {
                        style: class.style(),
                    },
                )
            })
            .chain(drawn.into_iter().map(|r| {
                (
                    r,
                    Decoration::Mark {
                        style: ERROR_UNDERLINE,
                    },
                )
            }))
            .collect();
        all.sort_by_key(|(r, _)| r.start);
        let set = Arc::new(RangeSet::from_sorted(all));
        *self.cache.borrow_mut() = Some(Cached {
            analysis: a,
            l2,
            caret,
            free,
            version: snap.version,
            range,
            set: set.clone(),
        });
        set
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc as StdArc;

    use hacivat_text::ChangeSet;

    use super::*;

    fn desc(len: usize, edits: &[(Range<usize>, &str)]) -> ChangeDesc {
        ChangeSet::from_edits(
            len,
            edits.iter().map(|(r, t)| (r.clone(), StdArc::from(*t))),
        )
        .unwrap()
        .desc()
    }

    /// Every old position that maps into the asked range is inside the mapped-back range.
    #[test]
    fn back_map_holds_every_position_that_maps_into_the_range() {
        let len = 40;
        let cases: &[&[(Range<usize>, &str)]] = &[
            &[(5..5, "xyz")],
            &[(5..12, "")],
            &[(5..12, "ab"), (20..21, "long text")],
            &[(0..40, "short")],
            &[(39..40, "")],
        ];
        for edits in cases {
            let d = desc(len, edits);
            for lo in 0..=d.len_new() {
                for hi in lo..=d.len_new() {
                    let back = back_map(lo..hi, &d);
                    assert!(back.start <= back.end && back.end <= len);
                    for p in 0..=len {
                        let m = d
                            .map_pos(p, hacivat_text::Bias::After, hacivat_text::MapMode::Simple)
                            .unwrap();
                        if lo < m && m < hi {
                            assert!(
                                back.start <= p && p <= back.end,
                                "{edits:?}: old {p} maps to {m} inside {lo}..{hi}, back {back:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn non_overlapping_lookup_and_clipping() {
        let list = vec![
            (2..4, HighlightClass::String),
            (6..9, HighlightClass::MetaCommand),
        ];
        assert_eq!(overlapping(&list, &(0..2)).len(), 0);
        assert_eq!(overlapping(&list, &(3..7)).len(), 2);
        assert_eq!(overlapping(&list, &(9..12)).len(), 0);
        let mut out = Spans::new();
        push_outside((0..12, HighlightClass::Ident), &list, &mut out);
        assert_eq!(
            out,
            [
                (0..2, HighlightClass::Ident),
                (4..6, HighlightClass::Ident),
                (9..12, HighlightClass::Ident)
            ]
        );
    }

    // ## m5-t24
    /// A role takes the class of the mark of its exact range (a quoted name and the
    /// executable-comment well keep theirs) and fills a token no mark covers; a role inside the
    /// well where no inner mark is adds nothing.
    #[test]
    fn roles_paint_over_marks_of_their_range_and_fill_what_no_mark_covers() {
        use HighlightClass as H;
        let l1 = vec![
            (0..6, H::Keyword),
            (7..11, H::Keyword),
            (13..18, H::QuotedIdent),
            (20..30, H::ExecComment),
            (22..24, H::Number),
        ];
        let l2 = [
            (7..11, H::Ident),
            (13..18, H::Ident),
            (20..30, H::Ident),
            (22..24, H::Ident),
            (25..27, H::Ident),
            (32..36, H::Function),
        ];
        assert_eq!(
            overlay(l1, &l2),
            [
                (0..6, H::Keyword),
                (7..11, H::Ident),
                (13..18, H::QuotedIdent),
                (20..30, H::ExecComment),
                (22..24, H::Ident),
                (32..36, H::Function),
            ]
        );
        assert_eq!(overlay(vec![(0..3, H::Keyword)], &[]), [(0..3, H::Keyword)]);
    }

    // ## m5-t24-fr2 (N1)
    /// A long scroll keeps at most `HOLD_CAP` spans, all near the view; a drawn span in view
    /// stays drawn, also once the caret's statement holds it.
    #[test]
    fn the_hold_keeps_only_the_spans_near_the_view() {
        let mut h = ErrorHold::default();
        for i in 0..20_000 {
            let r = i * 100..i * 100 + 100;
            let e = r.start + 10..r.start + 14;
            let drawn = h.decide(&r, std::slice::from_ref(&e), None);
            assert_eq!(drawn.len(), 1);
            h.bound(&r);
            assert!(h.shown.len() + h.held.len() <= HOLD_CAP + 1);
        }
        let last = 19_999 * 100..20_000 * 100;
        // The early views' spans are forgotten; the last view's is kept.
        assert!(!h.shown.contains(&(10, 14)));
        assert!(!h.shown.contains(&(10_000 * 100 + 10, 10_000 * 100 + 14)));
        assert!(h.shown.contains(&(last.start + 10, last.start + 14)));
        let e = last.start + 10..last.start + 14;
        assert_eq!(
            h.decide(&last, std::slice::from_ref(&e), Some(&last)),
            std::slice::from_ref(&e)
        );
        // A span no longer there is forgotten; a new one in the caret's statement waits.
        let f = last.start + 20..last.start + 24;
        assert!(
            h.decide(&last, std::slice::from_ref(&f), Some(&last))
                .is_empty()
        );
        assert!(!h.shown.contains(&(e.start, e.end)) && h.held.contains(&(f.start, f.end)));
    }
}
