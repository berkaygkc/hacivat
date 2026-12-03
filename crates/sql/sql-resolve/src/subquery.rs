//! The subquery oracle for Run's "smallest subquery or statement" candidate (SPLIT-04 subquery
//! policies; Task 28; R-M5-27, R-M5-34, R-M5-43). It lives here because it needs both the own
//! parser (to read the statement's tree) and the resolver ([`crate::scope`]'s self-containment:
//! a correlated subquery, or a CTE body that reads a sibling CTE, falls back to the statement);
//! `sql-split` holds only the trait (`sql-parser -> sql-split` rules out the reverse edge).
//!
//! **Syntax only.** No catalog (the scopes are built over [`NoCatalog`]), no salsa: the answer
//! depends on the statement's own text and the SQL context alone, so it is the same wherever and
//! whenever it is computed. Every parse runs on a big-stack thread (R-M5-25): the worker computes
//! a [`SubqueryMap`] on the parse pool, and [`TreeSubqueryOracle`] (Run, off the UI thread) hops
//! to a big-stack thread when it is not on one.
//!
//! **What a candidate is** ([`runnable_subqueries`]; alg/10 SQL-SPLIT-04 step 4). A `SELECT`,
//! `VALUES` or `TABLE` query directly inside a pair of parentheses (a derived table, a scalar,
//! `IN`, `EXISTS`, `ANY`/`ALL` or `ARRAY` subquery, a CTE body, a parenthesised set-operation
//! operand) that the scope builder modelled, and that:
//! - is self-contained ([`crate::scope::contained_in`]): no reference inside it may bind outside
//!   it (`Correlated`), no CTE defined outside it is read (`NeedsCte`: R-M5-27, a CTE body that
//!   reads a sibling CTE falls back to the statement; the composed candidate is deferred), and
//!   nothing is uncertain (`Unknown` never offers a candidate);
//! - is not a recursive CTE's body (`WITH RECURSIVE`: never, SPLIT-04);
//! - holds no `INTO` clause, no data-modifying or other statement, no `ERROR` node and no word
//!   `COPY` (fail closed: run alone it must do no more than the statement does).
//!
//! Its unit is its text without the parentheses (from its first to its last significant
//! token); its hold is the parentheses' interior, the carets it is the answer at (ends
//! included). A statement whose parse has an error, hits a limit, or reads as more than one
//! statement has none. Every candidate is checked against the document's own lexing: its hold
//! is one of `exec_range::query_holds`, and its unit starts with `exec_range::opens_query`'s
//! word, so a caret outside every lexical hold is one where no candidate exists (R-M5-34: the
//! same-frame preview answers there without the oracle).
//!
//! **The innermost runnable subquery** at a caret is the candidate with the smallest hold
//! holding it: walking up from the caret, the first enclosing subquery that runs alone (SPLIT-04
//! "walk up … to the first … independently executable"); none means the statement.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rowan::NodeOrToken;
use sql_dialect::DialectCtx;
use sql_lexer::TokenKind;
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_split::exec_range::{
    QUERY_HOLD_SCAN, SubqueryOracle, in_query_hold, opens_query, query_holds,
};
use sql_split::{DocSnapshot, Stmt, StmtKey};
use sql_syntax::ast::{AstNode, Stmt as AstStmt};
use sql_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
use sql_text::{TextRange, TextSize};

use crate::lookup::NoCatalog;
use crate::scope::{SelfContained, build_scopes, contained_in};

/// One runnable subquery of a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RunnableSubquery {
    /// The interior of its parentheses: the carets it is the answer at (ends included).
    pub hold: TextRange,
    /// What Run sends: the query without its parentheses, first to last significant token.
    pub unit: TextRange,
}

impl RunnableSubquery {
    fn shifted(self, by: TextSize) -> RunnableSubquery {
        RunnableSubquery {
            hold: self.hold + by,
            unit: self.unit + by,
        }
    }
}

/// The runnable subqueries of one parsed statement (module docs), in text order. `root` is the
/// parse's `SOURCE_FILE` root (offsets from the statement's start); the caller has already
/// refused a parse with errors. Syntax only (the scopes are built over [`NoCatalog`]). Runs on a
/// big-stack thread: it walks the tree.
pub fn runnable_subqueries(root: &SyntaxNode, d: &DialectCtx) -> Vec<RunnableSubquery> {
    debug_assert!(
        sql_text::stack::on_big_stack(),
        "a tree walk off the big stack (R-M5-25)"
    );
    let mut statements = root.children();
    let (Some(node), None) = (statements.next(), statements.next()) else {
        return Vec::new();
    };
    let Some(stmt) = AstStmt::cast(node.clone()) else {
        return Vec::new();
    };
    // ## m5-t28-fr1 (R-M5-78)
    if !executes_its_query(&node) {
        return Vec::new();
    }
    if node
        .descendants()
        .any(|n| matches!(n.kind(), SyntaxKind::ERROR | SyntaxKind::UNKNOWN_STMT))
    {
        return Vec::new();
    }
    // ## m5-t28-fr1 (C2): names compared as no server pins them (MySQL/MariaDB's
    // `lower_case_table_names` unknown): a CTE named in another case is uncertain, never a table.
    let look = NoCatalog::with_ctx(crate::effects::unpinned_ident_ctx(d.id));
    let scopes = build_scopes(&stmt, d, &look);
    let mut out = Vec::new();
    for n in node.descendants().filter(|n| *n != node) {
        if !matches!(
            n.kind(),
            SyntaxKind::SELECT_STMT | SyntaxKind::VALUES_STMT | SyntaxKind::TABLE_STMT
        ) {
            continue;
        }
        let (Some(open), Some(close)) = (
            beside(&n, Side::Before, SyntaxKind::L_PAREN),
            beside(&n, Side::After, SyntaxKind::R_PAREN),
        ) else {
            continue;
        };
        let Some(unit) = significant(&n) else {
            continue;
        };
        let range = n.text_range();
        if !scopes.modelled.contains(&range)
            || recursive_cte_body(&n)
            || holds_more_than_a_query(&n)
            || contained_in(&scopes, range) != SelfContained::Yes
        {
            continue;
        }
        out.push(RunnableSubquery {
            hold: TextRange::new(open.text_range().end(), close.text_range().start()),
            unit,
        });
    }
    out.sort_by_key(|s| (s.hold.start(), std::cmp::Reverse(s.hold.end())));
    out
}

// ## m5-t28-fr1 (R-M5-78)
/// Whether the statement `node` runs the queries it holds, so that one of them run alone reads
/// what the statement would read: a query (`SELECT`, `VALUES`, `TABLE`), DML and `MERGE`,
/// `COPY (query) TO`, `CREATE TABLE … AS` and `CREATE MATERIALIZED VIEW` with their data, and
/// `EXPLAIN ANALYZE`. Never a statement that only stores, plans or declares a query (`EXPLAIN`
/// without `ANALYZE`, `PREPARE`, `DECLARE … CURSOR`, `CREATE VIEW`, `… WITH NO DATA`), one whose
/// query is a condition or a body (`CREATE POLICY`, `CREATE INDEX … WHERE`, a trigger, a
/// routine), nor any other kind.
fn executes_its_query(node: &SyntaxNode) -> bool {
    let word = |n: &SyntaxNode, w: &str| {
        n.children_with_tokens()
            .filter_map(NodeOrToken::into_token)
            .any(|t| t.text().eq_ignore_ascii_case(w))
    };
    let no_data = |n: &SyntaxNode| word(n, "NO") && word(n, "DATA");
    match node.kind() {
        SyntaxKind::SELECT_STMT
        | SyntaxKind::VALUES_STMT
        | SyntaxKind::TABLE_STMT
        | SyntaxKind::INSERT_STMT
        | SyntaxKind::UPDATE_STMT
        | SyntaxKind::DELETE_STMT
        | SyntaxKind::MERGE_STMT => true,
        SyntaxKind::COPY_STMT => word(node, "TO") && !word(node, "FROM"),
        SyntaxKind::CREATE_TABLE_STMT => node
            .children()
            .find(|c| c.kind() == SyntaxKind::CREATE_TABLE_AS)
            .is_some_and(|a| !no_data(&a)),
        SyntaxKind::CREATE_VIEW_STMT => word(node, "MATERIALIZED") && !no_data(node),
        SyntaxKind::EXPLAIN_STMT => explain_analyzes(node),
        _ => false,
    }
}

// ## m5-t28-fr1 (R-M5-78)
/// `EXPLAIN` runs its statement: an `ANALYZE`/`ANALYSE` flag, or a parenthesised `ANALYZE`
/// option that is not turned off.
fn explain_analyzes(node: &SyntaxNode) -> bool {
    let Some(options) = node
        .children()
        .find(|c| c.kind() == SyntaxKind::EXPLAIN_OPTIONS)
    else {
        return false;
    };
    let analyze = |t: &str| t.eq_ignore_ascii_case("ANALYZE") || t.eq_ignore_ascii_case("ANALYSE");
    options.descendants().any(|n| {
        let tokens: Vec<SyntaxToken> = n
            .descendants_with_tokens()
            .filter_map(NodeOrToken::into_token)
            .filter(|t| !t.kind().is_trivia())
            .collect();
        match n.kind() {
            SyntaxKind::EXPLAIN_FLAG => tokens.first().is_some_and(|t| analyze(t.text())),
            SyntaxKind::EXPLAIN_OPTION => {
                tokens.first().is_some_and(|t| analyze(t.text()))
                    && tokens.get(1).is_none_or(|v| {
                        // ## m5-t28-fr2: a quoted value (`'off'`, `"false"`) reads the same.
                        let value = v.text().trim_matches(|c| c == '\'' || c == '"');
                        !["false", "off", "0", "no"]
                            .iter()
                            .any(|f| value.eq_ignore_ascii_case(f))
                    })
            }
            _ => false,
        }
    })
}

#[derive(Clone, Copy)]
enum Side {
    Before,
    After,
}

/// The token of `kind` right beside `n` among its siblings (trivia skipped).
fn beside(n: &SyntaxNode, side: Side, kind: SyntaxKind) -> Option<SyntaxToken> {
    let step = |e: &sql_syntax::SyntaxElement| match side {
        Side::Before => e.prev_sibling_or_token(),
        Side::After => e.next_sibling_or_token(),
    };
    let mut cur = step(&NodeOrToken::Node(n.clone()));
    while let Some(e) = cur {
        match &e {
            NodeOrToken::Token(t) if t.kind().is_trivia() => cur = step(&e),
            NodeOrToken::Token(t) if t.kind() == kind => return Some(t.clone()),
            _ => return None,
        }
    }
    None
}

/// `n`'s text from its first to its last significant token.
fn significant(n: &SyntaxNode) -> Option<TextRange> {
    let mut tokens = n
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| !t.kind().is_trivia());
    let first = tokens.next()?;
    let last = tokens.last().unwrap_or_else(|| first.clone());
    Some(TextRange::new(
        first.text_range().start(),
        last.text_range().end(),
    ))
}

/// `n` is the body of a CTE of a `WITH RECURSIVE` list.
fn recursive_cte_body(n: &SyntaxNode) -> bool {
    let Some(cte) = n
        .parent()
        .filter(|p| p.kind() == SyntaxKind::COMMON_TABLE_EXPR)
    else {
        return false;
    };
    cte.parent()
        .and_then(sql_syntax::ast::WithClause::cast)
        .is_none_or(|w| w.recursive_kw().is_some())
}

/// `n` holds something that run alone could do more than the statement does, or that this
/// module does not read: an `INTO` clause, a statement other than a query (a data-modifying
/// CTE), or the word `COPY` (the `hacivat_exec` rule for a range without a splitter head).
fn holds_more_than_a_query(n: &SyntaxNode) -> bool {
    n.descendants_with_tokens().any(|e| match e {
        NodeOrToken::Node(c) => {
            c.kind() == SyntaxKind::INTO_CLAUSE
                || (AstStmt::can_cast(c.kind())
                    && !matches!(
                        c.kind(),
                        SyntaxKind::SELECT_STMT | SyntaxKind::VALUES_STMT | SyntaxKind::TABLE_STMT
                    ))
        }
        NodeOrToken::Token(t) => t.text().eq_ignore_ascii_case("COPY"),
    })
}

/// The candidates of `rel` (relative to the statement at `strict` in `doc`) that `doc`'s own
/// lexing confirms (module docs), at their place in `doc`.
fn confirmed(
    doc: &DocSnapshot,
    strict: TextRange,
    rel: &[RunnableSubquery],
) -> Vec<RunnableSubquery> {
    if rel.is_empty() {
        return Vec::new();
    }
    let Some(holds) = query_holds(doc, strict, usize::MAX) else {
        return Vec::new();
    };
    rel.iter()
        .map(|s| s.shifted(strict.start()))
        .filter(|s| {
            holds.contains(&s.hold) && starts_query(doc, s) && strict.contains_range(s.unit)
        })
        .collect()
}

/// `s`'s unit starts with a query word of `doc` inside its hold, and ends inside it.
fn starts_query(doc: &DocSnapshot, s: &RunnableSubquery) -> bool {
    let lexed = doc.lexed();
    s.hold.contains_range(s.unit)
        && !s.unit.is_empty()
        && lexed.token_at(s.unit.start()).is_some_and(|i| {
            lexed.kind(i) == TokenKind::Word
                && lexed.range(i).start() == s.unit.start()
                && doc
                    .text()
                    .get(usize::from(lexed.range(i).start())..usize::from(lexed.range(i).end()))
                    .is_some_and(opens_query)
        })
}

/// [`confirmed`] for a candidate looked up rather than computed: its `(`, first word and `)`
/// are where `doc`'s tokens say (`O(log n)`).
fn plausible(doc: &DocSnapshot, s: &RunnableSubquery) -> bool {
    let lexed = doc.lexed();
    // The token holding `pos` is of `kind` and spans exactly `want`.
    let at = |pos: TextSize, kind: TokenKind, want: TextRange| {
        lexed
            .token_at(pos)
            .is_some_and(|i| lexed.kind(i) == kind && lexed.range(i) == want)
    };
    let one = TextSize::from(1);
    s.hold.start() > TextSize::from(0)
        && at(
            s.hold.start() - one,
            TokenKind::LParen,
            TextRange::new(s.hold.start() - one, s.hold.start()),
        )
        && at(
            s.hold.end(),
            TokenKind::RParen,
            TextRange::new(s.hold.end(), s.hold.end() + one),
        )
        && starts_query(doc, s)
}

/// The runnable subqueries of the statement at `strict` in `doc`, from a tree of its text
/// already parsed (`root`, the parse's `SOURCE_FILE` root, and whether the parse was clean), at
/// their place in `doc` and confirmed by its lexing. Runs on a big-stack thread.
pub fn subqueries_of_tree(
    doc: &DocSnapshot,
    strict: TextRange,
    root: &SyntaxNode,
    clean: bool,
) -> Vec<RunnableSubquery> {
    if !clean {
        return Vec::new();
    }
    confirmed(doc, strict, &runnable_subqueries(root, doc.ctx()))
}

/// The runnable subqueries of the statement at `strict` in `doc`: its text parsed under `doc`'s
/// context (Tolerant, `Limits::EDITOR`: the worker's parse), at their place in `doc`. None on a
/// parse error or a limit. Runs on a big-stack thread.
pub fn statement_subqueries(doc: &DocSnapshot, strict: TextRange) -> Vec<RunnableSubquery> {
    debug_assert!(
        sql_text::stack::on_big_stack(),
        "a parse off the big stack (R-M5-25)"
    );
    let Some(text) = doc
        .text()
        .get(usize::from(strict.start())..usize::from(strict.end()))
    else {
        return Vec::new();
    };
    let p = parse_statement(text, doc.ctx(), ParseMode::Tolerant, Limits::EDITOR);
    let clean = p.errors.is_empty() && p.limits_hit.is_none();
    subqueries_of_tree(doc, strict, &SyntaxNode::new_root(p.green), clean)
}

/// The candidate with the smallest hold holding `at` (ends included).
pub fn innermost(subs: &[RunnableSubquery], at: TextSize) -> Option<RunnableSubquery> {
    subs.iter()
        .filter(|s| s.hold.contains_inclusive(at))
        .min_by_key(|s| s.hold.len())
        .copied()
}

/// Where the answer at a caret holds inside its statement: in `within` (`None`: anywhere in it)
/// and in none of `except`. Every caret there has the same innermost runnable subquery.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct SubqueryZone {
    pub within: Option<TextRange>,
    pub except: Vec<TextRange>,
}

/// The zone of `at` among `holds` (sorted as [`runnable_subqueries`] sorts them): the smallest
/// hold holding it, and the outermost holds strictly inside that one (or the outermost holds,
/// when none holds it). `holds` are the candidates' holds, or, where they are not known,
/// `exec_range::query_holds` (every candidate's hold is one of those).
pub fn zone(holds: &[TextRange], at: TextSize) -> SubqueryZone {
    let within = holds
        .iter()
        .filter(|h| h.contains_inclusive(at))
        .min_by_key(|h| h.len())
        .copied();
    let mut except: Vec<TextRange> = Vec::new();
    for h in holds {
        let inner = within.is_none_or(|w| w.contains_range(*h) && w != *h);
        if inner && !except.last().is_some_and(|e| e.contains_range(*h)) {
            except.push(*h);
        }
    }
    SubqueryZone { within, except }
}

/// Runs `f` on a big-stack thread (here when this is one); `None` when it panicked or no thread
/// could start (no candidate: the statement).
fn on_big_stack<R: Send>(f: impl FnOnce() -> R + Send) -> Option<R> {
    if sql_text::stack::on_big_stack() {
        return catch_unwind(AssertUnwindSafe(f)).ok();
    }
    std::thread::scope(|s| {
        sql_text::stack::scoped_big_stack(s, "hacivat-subquery".into(), f)
            .ok()?
            .join()
            .ok()
    })
}

/// The own-tree subquery oracle (Run's): parses the statement on a big-stack thread for every
/// question (Run asks once per press, off the UI thread). Its answers equal a [`SubqueryMap`]'s
/// for the same text and context.
#[derive(Debug, Clone, Copy, Default)]
pub struct TreeSubqueryOracle;

impl SubqueryOracle for TreeSubqueryOracle {
    fn innermost_runnable_subquery(
        &self,
        doc: &DocSnapshot,
        stmt: &Stmt,
        caret: TextSize,
    ) -> Option<TextRange> {
        let holds = query_holds(doc, stmt.strict, usize::MAX)?;
        if !in_query_hold(&holds, caret) {
            return None;
        }
        let strict = stmt.strict;
        let subs = on_big_stack(|| statement_subqueries(doc, strict))?;
        innermost(&subs, caret).map(|s| s.unit)
    }
}

/// One statement's runnable subqueries, relative to its start, and the text they were read
/// from.
#[derive(Debug, Clone)]
struct MapEntry {
    source: Arc<str>,
    subs: Arc<[RunnableSubquery]>,
}

/// Precomputed runnable subqueries by statement (the worker's, on the parse pool): looked up by
/// the statement's key, its text (compared byte for byte) and the SQL context, so an entry
/// answers for that statement wherever it moves and in every later version that keeps its
/// text. Holds no tree; reading it parses nothing.
#[derive(Debug, Clone, Default)]
pub struct SubqueryMap {
    ctx: Option<DialectCtx>,
    entries: HashMap<StmtKey, Vec<MapEntry>>,
}

impl SubqueryMap {
    /// An empty map of `ctx`'s statements.
    pub fn new(ctx: DialectCtx) -> Self {
        SubqueryMap {
            ctx: Some(ctx),
            entries: HashMap::new(),
        }
    }

    /// The context its entries were computed under.
    pub fn ctx(&self) -> Option<&DialectCtx> {
        self.ctx.as_ref()
    }

    /// How many statements it answers for.
    pub fn len(&self) -> usize {
        self.entries.values().map(Vec::len).sum()
    }

    /// It answers for no statement.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records the runnable subqueries of the statement `key` whose text is `source` (`subs`
    /// relative to its start).
    pub fn insert(&mut self, key: StmtKey, source: Arc<str>, subs: Arc<[RunnableSubquery]>) {
        let list = self.entries.entry(key).or_default();
        if !list.iter().any(|e| *e.source == *source) {
            list.push(MapEntry { source, subs });
        }
    }

    /// The entry of statement `key` with text `text` (relative), if recorded.
    pub fn get(&self, key: StmtKey, text: &str) -> Option<(Arc<str>, Arc<[RunnableSubquery]>)> {
        self.entries
            .get(&key)?
            .iter()
            .find(|e| *e.source == *text)
            .map(|e| (e.source.clone(), e.subs.clone()))
    }

    /// The runnable subqueries of `stmt` (a statement of `doc`), at their place in `doc`, when
    /// recorded under `doc`'s context.
    pub fn lookup(&self, doc: &DocSnapshot, stmt: &Stmt) -> Option<Vec<RunnableSubquery>> {
        if self.ctx.as_ref() != Some(doc.ctx()) {
            return None;
        }
        let text = doc
            .text()
            .get(usize::from(stmt.strict.start())..usize::from(stmt.strict.end()))?;
        let (_, subs) = self.get(stmt.key, text)?;
        Some(
            subs.iter()
                .map(|s| s.shifted(stmt.strict.start()))
                .filter(|s| plausible(doc, s))
                .collect(),
        )
    }
}

/// The outermost of `holds` (sorted as `exec_range::query_holds` sorts them): a caret is in a
/// hold exactly when it is in one of these, and they do not overlap.
pub fn outermost(holds: &[TextRange]) -> Vec<TextRange> {
    let mut out: Vec<TextRange> = Vec::new();
    for h in holds {
        if !out.last().is_some_and(|o| o.contains_range(*h)) {
            out.push(*h);
        }
    }
    out
}

/// The lexical holds of every statement of `doc`'s editor split (`exec_range::query_holds`),
/// sorted as it sorts them (one pass over the tokens): what [`MapOracle::with_holds`] reads in
/// place of scanning a statement. Off the UI thread (the worker's analysis).
pub fn document_query_holds(doc: &DocSnapshot) -> Vec<TextRange> {
    let mut out = Vec::new();
    for s in doc.editor_split().statements() {
        if let Some(h) = query_holds(doc, s.strict, usize::MAX) {
            out.extend(h);
        }
    }
    out
}

/// The subquery oracle of the Run preview and of Run (Task 28): a caret outside every lexical
/// hold of its statement (`exec_range::query_holds`) has no candidate; elsewhere the answer is
/// `map`'s for that statement, and, where `map` does not have it, either the statement's own
/// parse (`parse`: Run, off the UI thread) or no answer, recorded as missed (the preview,
/// which then does not answer, R-M5-34: it never parses).
#[derive(Debug)]
pub struct MapOracle<'a> {
    map: Option<&'a SubqueryMap>,
    parse: bool,
    holds: Option<&'a [TextRange]>,
    missed: AtomicBool,
    // ## m5-t36 (named exception; ADR 0010 `## m5-t28` carry)
    /// Where a parse on a miss runs: the app's parse pool (`None`: a scoped big-stack thread).
    pool: Option<OnPool>,
}

// ## m5-t36 (named exception)
/// The parse pool a [`MapOracle`] parses on.
struct OnPool(std::sync::Arc<sql_parser::pool::ParsePool>);

impl std::fmt::Debug for OnPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("OnPool").field(&self.0.threads()).finish()
    }
}

impl<'a> MapOracle<'a> {
    /// The oracle over `map` (none: every statement with a lexical hold at the caret is a
    /// miss), parsing on a miss when `parse`.
    pub fn new(map: Option<&'a SubqueryMap>, parse: bool) -> Self {
        MapOracle {
            map,
            parse,
            holds: None,
            missed: AtomicBool::new(false),
            pool: None,
        }
    }

    // ## m5-t36 (named exception; ADR 0010 `## m5-t28` carry)
    /// Parses a statement the map lacks on `pool` (the app's parse pool, an owned job: the
    /// document snapshot is an O(1) clone) instead of a scoped big-stack thread per question.
    #[must_use]
    pub fn with_pool(mut self, pool: std::sync::Arc<sql_parser::pool::ParsePool>) -> Self {
        self.pool = Some(OnPool(pool));
        self
    }

    /// Reads the lexical holds from `holds` ([`document_query_holds`] of the very document it
    /// is asked about) instead of scanning the statement: `O(log n)` on any statement.
    #[must_use]
    pub fn with_holds(mut self, holds: &'a [TextRange]) -> Self {
        self.holds = Some(holds);
        self
    }

    /// A question went unanswered: the map lacked the statement and the oracle does not parse.
    pub fn missed(&self) -> bool {
        self.missed.load(Ordering::Relaxed)
    }

    /// The lexical holds of `stmt` (`None`: too long to read here).
    fn lexical(&self, doc: &DocSnapshot, stmt: &Stmt) -> Option<Vec<TextRange>> {
        match self.holds {
            Some(all) => {
                let from = all.partition_point(|h| h.start() < stmt.strict.start());
                Some(
                    all[from..]
                        .iter()
                        .take_while(|h| h.start() <= stmt.strict.end())
                        .filter(|h| stmt.strict.contains_range(**h))
                        .copied()
                        .collect(),
                )
            }
            None => query_holds(doc, stmt.strict, QUERY_HOLD_SCAN),
        }
    }

    /// The runnable subqueries of `stmt`, or `None` (recorded as missed) when unknown.
    fn subqueries(&self, doc: &DocSnapshot, stmt: &Stmt) -> Option<Vec<RunnableSubquery>> {
        if let Some(subs) = self.map.and_then(|m| m.lookup(doc, stmt)) {
            return Some(subs);
        }
        if self.parse {
            let strict = stmt.strict;
            // ## m5-t36: on the app's pool when one was handed over.
            if let Some(pool) = &self.pool {
                let doc = doc.clone();
                return Some(
                    pool.0
                        .run(move || statement_subqueries(&doc, strict))
                        .unwrap_or_default(),
                );
            }
            return Some(on_big_stack(|| statement_subqueries(doc, strict)).unwrap_or_default());
        }
        self.missed.store(true, Ordering::Relaxed);
        None
    }

    /// Where the answer at `caret` in `stmt` holds ([`SubqueryZone`]), from the lexical holds
    /// alone, so it is the same however the answer was found (with the map, a parse, or none):
    /// the smallest lexical hold holding the caret and the outermost holds strictly inside it.
    /// Every caret there lies in the same candidates' holds (each is a lexical hold), so its
    /// innermost runnable subquery is the caret's. `None` when the statement has no lexical
    /// hold (the answer is the statement's wherever it is asked); pinned to the caret when the
    /// holds are not read here.
    pub fn zone(&self, doc: &DocSnapshot, stmt: &Stmt, caret: TextSize) -> Option<SubqueryZone> {
        let holds = match self.lexical(doc, stmt) {
            Some(h) => h,
            None if self.parse => query_holds(doc, stmt.strict, usize::MAX).unwrap_or_default(),
            None => {
                return Some(SubqueryZone {
                    within: Some(TextRange::new(caret, caret)),
                    except: Vec::new(),
                });
            }
        };
        if holds.is_empty() {
            return None;
        }
        Some(zone(&holds, caret))
    }
}

impl SubqueryOracle for MapOracle<'_> {
    fn innermost_runnable_subquery(
        &self,
        doc: &DocSnapshot,
        stmt: &Stmt,
        caret: TextSize,
    ) -> Option<TextRange> {
        if let Some(holds) = self.lexical(doc, stmt)
            && !in_query_hold(&holds, caret)
        {
            return None;
        }
        let subs = self.subqueries(doc, stmt)?;
        innermost(&subs, caret).map(|s| s.unit)
    }
}
