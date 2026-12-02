//! Per-statement incremental reparse (SQL-PARSE-04 statement level, R-M5-5; Task 18).
//!
//! A [`DocSyntax`] holds one [`StmtSyntax`] per statement of a document's editor-mode split, in
//! order: its `StmtKey`, its strict range, its tree once parsed and its errors.
//! [`reparse_document`] brings it up to a new [`DocSnapshot`] (the M3 worker's, after
//! `SqlDocument::apply` resplit it, SPLIT-05):
//! 1. A statement whose `StmtKey` and bytes the previous syntax already has keeps that tree and
//!    its errors (`moved` and unchanged statements: green trees and the errors are relative to
//!    the statement's start, so they hold wherever it stands; alg/11 PARSE-04 step 1). The bytes
//!    are compared too (## m5-t18-fr1): a key collision never keeps another statement's tree.
//! 2. Any other statement in scope is looked up in the shared [`GreenCache`] (identical text
//!    elsewhere, or an undo; step 2a), else parsed alone (statement level, step 2d) and cached.
//! 3. Error merge (step 3) is per statement: a statement's errors travel with its tree; a
//!    reparsed statement's errors are its new parse's.
//!
//! Matching by `StmtKey` subsumes the resplit's `DocDelta` (`changed`, `moved`): a key the
//! delta reports `moved` is found in the previous syntax, a `changed` key is not; and it also
//! holds when the worker builds a fresh document (a new SQL context, an edit it could not
//! apply), where there is no delta. A new `DialectCtx` (dialect, server version, lex modes)
//! drops every tree: the `StmtKey` does not hold the server version, a parse does depend on it.
//!
//! **Scope and the large-file rule (R-M5-16).** [`ParseScope::Within`] parses only the
//! statements touching a range (the viewport); the worker parses it first and publishes, then
//! the rest ([`ParseScope::All`]), unless [`viewport_only`] says the document is large (the
//! editor's reduced tier, more than [`LARGE_FILE_BYTES`], or more than
//! [`LARGE_FILE_STATEMENTS`] statements): then only the viewport is ever parsed.
//!
//! **Stacks (R-M5-25, R-M5-54).** Parsing, and dropping the trees a pass replaces, happen inside
//! [`reparse_document`]: callers run it on the parse pool.

use std::collections::HashMap;
use std::sync::Arc;

use sql_dialect::DialectCtx;
use sql_split::{DocSnapshot, StmtKey};
use sql_syntax::{GreenNode, SyntaxNode};
use sql_text::{TextRange, TextSize};

use crate::{Limits, ParseMode, SyntaxError, parse_statement};

pub use crate::green_cache::{CachedParse, GREEN_CACHE_ENTRIES, GreenCache, GreenKey};

/// Above this many bytes a document is large (R-M5-16, D-071 tier 2: the editor's reduced tier
/// starts above 4 MiB).
pub const LARGE_FILE_BYTES: usize = 4 << 20;
/// Above this many statements a document is large (R-M5-16).
pub const LARGE_FILE_STATEMENTS: usize = 50_000;

/// Whether only the viewport's statements are parsed (R-M5-16): the editor put the document in
/// its reduced tier (`reduced_tier`), or it has more than [`LARGE_FILE_BYTES`] bytes or more
/// than [`LARGE_FILE_STATEMENTS`] statements.
pub fn viewport_only(bytes: usize, statements: usize, reduced_tier: bool) -> bool {
    reduced_tier || bytes > LARGE_FILE_BYTES || statements > LARGE_FILE_STATEMENTS
}

/// One statement of a document's syntax.
#[derive(Debug, Clone)]
pub struct StmtSyntax {
    /// The statement's content key (the splitter's, SPLIT-05).
    pub key: StmtKey,
    /// Its strict range in the document (first to last significant token; the text parsed).
    pub range: TextRange,
    /// The `SOURCE_FILE` root of the statement's own parse (offsets from `range.start()`);
    /// `None` until it is parsed. [`StmtSyntax::statement`] is the statement node.
    pub green: Option<GreenNode>,
    /// The parse's errors, relative to `range.start()` (empty until parsed).
    pub errors: Vec<SyntaxError>,
    /// The text `green` parsed (with it; `None` without a tree). A tree is kept for a later
    /// statement only when its text is these bytes (## m5-t18-fr1, I4; as the cache, N2).
    pub source: Option<Arc<str>>,
}

impl StmtSyntax {
    /// The statement node (the root's first child) of the parse, at offset 0.
    pub fn statement(&self) -> Option<SyntaxNode> {
        self.green
            .as_ref()
            .and_then(|g| SyntaxNode::new_root(g.clone()).first_child())
    }

    /// The errors at their place in the document.
    pub fn document_errors(&self) -> impl Iterator<Item = SyntaxError> + '_ {
        let at = self.range.start();
        self.errors.iter().map(move |e| SyntaxError {
            range: e.range + at,
            ..e.clone()
        })
    }
}

/// A document's per-statement syntax, held by the M3 worker (Task 18) and shared with the UI
/// thread read-only. No `PartialEq`: comparing green trees recurses (R-M5-54).
#[derive(Debug, Clone, Default)]
pub struct DocSyntax {
    /// The context the trees were parsed under (`None`: nothing parsed yet).
    pub ctx: Option<DialectCtx>,
    /// One item per statement of the editor-mode split, in order.
    pub items: Vec<StmtSyntax>,
}

impl DocSyntax {
    /// The item whose range holds `offset` (touching counts), if any.
    pub fn item_at(&self, offset: TextSize) -> Option<&StmtSyntax> {
        let i = self.items.partition_point(|it| it.range.end() < offset);
        self.items
            .get(i)
            .filter(|it| it.range.contains_inclusive(offset))
    }
}

/// Which statements a pass parses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParseScope {
    /// Every statement.
    All,
    /// The statements whose strict range touches the range (the viewport).
    Within(TextRange),
    /// No statement: the items follow the split and keep their trees, nothing is parsed or
    /// looked up (a large document whose viewport is not known yet).
    Nothing,
}

impl ParseScope {
    fn holds(self, r: TextRange) -> bool {
        match self {
            ParseScope::All => true,
            ParseScope::Within(v) => r.start() <= v.end() && v.start() <= r.end(),
            ParseScope::Nothing => false,
        }
    }
}

/// What a pass did, statement by statement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ReparseStats {
    /// Statements that kept their tree from the previous syntax (no parse, no cache lookup).
    pub kept: usize,
    /// Statements served by the green cache.
    pub cache_hits: usize,
    /// Statements parsed.
    pub parsed: usize,
    /// Statements without a tree after the pass (out of scope, or cancelled).
    pub unparsed: usize,
    /// The pass stopped parsing because `cancel` answered true.
    pub cancelled: bool,
}

/// Brings `syntax` up to `doc` (its editor-mode split, under `doc`'s context): kept trees by
/// `StmtKey`, then the cache, then a statement-level parse for every statement in `scope`.
/// `cancel` is asked before each parse; once it answers true nothing more is parsed (the rest
/// keep a tree only when one was already there or cached). Runs on a big-stack thread
/// (R-M5-25): it parses, and drops the trees it replaces.
pub fn reparse_document(
    syntax: &mut DocSyntax,
    doc: &DocSnapshot,
    cache: &GreenCache,
    scope: ParseScope,
    cancel: &dyn Fn() -> bool,
) -> ReparseStats {
    let ctx = *doc.ctx();
    let old = std::mem::take(&mut syntax.items);
    // A tree parsed under another context (dialect, server version, lex modes) is never kept.
    let mut trees: HashMap<StmtKey, (GreenNode, Vec<SyntaxError>, Arc<str>)> = HashMap::new();
    if syntax.ctx == Some(ctx) {
        for it in old {
            if let (Some(g), Some(src)) = (it.green, it.source) {
                trees.entry(it.key).or_insert((g, it.errors, src));
            }
        }
    }
    syntax.ctx = Some(ctx);
    let text = doc.text();
    let mut stats = ReparseStats::default();
    let mut items = Vec::with_capacity(trees.len().max(8));
    for st in doc.editor_split().statements() {
        let range = st.strict;
        let source = &text[usize::from(range.start())..usize::from(range.end())];
        let mut item = StmtSyntax {
            key: st.key,
            range,
            green: None,
            errors: Vec::new(),
            source: None,
        };
        // Same key and the same bytes (a 128-bit key collision is a miss, as in the cache).
        if let Some((g, errors, src)) = trees.get(&st.key).filter(|t| &*t.2 == source) {
            item.green = Some(g.clone());
            item.errors = errors.clone();
            item.source = Some(src.clone());
            stats.kept += 1;
        } else if scope.holds(range) {
            let key = GreenKey::new(&ctx, ParseMode::Tolerant, Limits::EDITOR, source);
            if let Some(p) = cache.get(&key, source) {
                item.green = Some(p.green);
                item.errors = p.errors;
                item.source = Some(Arc::from(source));
                stats.cache_hits += 1;
            } else if stats.cancelled || cancel() {
                stats.cancelled = true;
            } else {
                // A later statement with the same text in this pass is a cache hit.
                let p = parse_statement(source, &ctx, ParseMode::Tolerant, Limits::EDITOR);
                item.green = Some(p.green.clone());
                item.errors = p.errors.clone();
                item.source = Some(Arc::from(source));
                cache.insert(key, source, p);
                stats.parsed += 1;
            }
        }
        if item.green.is_none() {
            stats.unparsed += 1;
        }
        items.push(item);
    }
    syntax.items = items;
    // The replaced trees are dropped here, on the caller's (big) stack.
    drop(trees);
    stats
}
