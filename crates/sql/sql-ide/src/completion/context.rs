//! The completion context (SQL-COMPL-01; Task 33a fills it, Task 33b consumes it): the
//! syntactic role at the caret, the clause, the qualifier path, the replace range and the scope.
//!
//! [`detect`] reads, in order (alg/12 SQL-COMPL-01 steps 1-9):
//! 1. the statement holding the caret (or the one whose trailing trivia it stands in), and the
//!    token under it: inside a comment nothing; inside a string only an enum label (a string
//!    compared with an enum column) or nothing; inside a dollar body nothing (the child document
//!    is SQL-PARSE-05's, v1.x);
//! 2. the identifier part at the caret by the dialect's `ident_continue`, and an opened quote
//!    (the replace range then starts at the quote);
//! 3. the qualifier path written before it (`s.t.`), quoted or not, spaces around dots allowed;
//! 4. the **marker reparse**: the statement with [`MARKER`] in place of the part, parsed in
//!    Probe mode at the part's start **on a big stack** (a parse-pool thread; a caller off one
//!    hops to a big-stack thread, R-M5-25), giving the tree and the expected set;
//! 5. the roles from the marker's ancestors (a table per node kind), with the fallback of
//!    step 8 (the previous keyword) where the marker landed in an error or unknown statement;
//! 6. the clause kind (the nearest clause ancestor);
//! 7. the expected keywords: the probe's set, the noisy ones (`AND OR AS LIKE IN IS NOT`)
//!    dropped unless a prefix is typed;
//! 9. the scope, built over the marker tree or, when the original statement parses with fewer
//!    errors, read from the analysis (`Analysis::scopes`), as RA does.
//!
//! The scopes are built with the catalog the statement sees (`Analysis::view_before` and
//! `Analysis::context_before`, ADR 0010 `## m5-t25` carry), so the marker's statement resolves
//! exactly as the statement would.

use std::sync::Arc;

use smallvec::SmallVec;
use sql_catalog::OverlayView;
use sql_dialect::{DialectCtx, DialectId, KeywordId, keyword_lookup};
use sql_ident::key::IdentCtx;
use sql_lexer::{LexState, TokenKind};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::visible::{Visible, visible_at};
use sql_resolve::{
    CatalogLookup, LevelId, NamePart, NoCatalog, ScopeTree, StmtContext, build_scopes,
};
use sql_sema::{Analysis, Cancelled, FileId};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
use sql_text::{TextRange, TextSize};

use super::Trigger;
use super::keywords;

/// The marker word completion puts in place of the identifier being typed (alg/12
/// SQL-COMPL-01 step 4): a valid unquoted identifier in every dialect, never a keyword.
pub const MARKER: &str = "hacivat_c0mpl3t10n_mark";

/// What the caret position expects (alg/12 SQL-COMPL-01's roles). A position may expect
/// several; [`CompletionContext::roles`] lists them with the primary one first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    Keyword,
    /// A relation reference (`FROM`, `JOIN`, DML targets, `ALTER TABLE`, …).
    Relation,
    /// A column of what the position sees (or, qualified, of the item the qualifier names).
    Column,
    Function,
    /// An alias definition after a relation: alias names are offered (A8).
    Alias,
    Unknown,
    Schema,
    Database,
    Type,
    /// A server setting (PostgreSQL `SET`/`SHOW`/`RESET`, MySQL `@@` variables).
    Setting,
    /// A SQLite `PRAGMA` name.
    Pragma,
    /// A new name (`AS x`, `CREATE TABLE x`, a column definition): nothing is offered, keywords
    /// only once a prefix is typed.
    NewName,
    /// A label of the enum a string is compared with.
    EnumLabel,
}

/// The clause the caret is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Clause {
    Select,
    From,
    Join,
    On,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Set,
    Values,
    Other,
    Returning,
    /// A DDL position (`ALTER TABLE`, `CREATE INDEX`, a column definition).
    Ddl,
}

/// Which columns a column position offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnSource {
    /// What the scope at the caret sees (the current level and the outer ones).
    Scope,
    /// The columns of one relation, written as `path` (`INSERT INTO t (`, `UPDATE t SET`,
    /// `ALTER TABLE t DROP COLUMN`): minus `listed`, and minus generated and `GENERATED
    /// ALWAYS` identity columns when `settable`.
    Target {
        path: Vec<NamePart>,
        listed: Vec<NamePart>,
        settable: bool,
    },
    /// `JOIN … USING (`: the names both sides have (`left` are the relations of the left
    /// operand, `right` the joined one), minus `listed`.
    Using {
        left: Vec<Vec<NamePart>>,
        right: Vec<NamePart>,
        listed: Vec<NamePart>,
    },
}

/// Where completion stands (Task 33a fills every field; Task 33b and Task 34 read it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionContext {
    /// The primary role (the first of `roles`).
    pub role: Role,
    /// Every role of the position, the primary one first.
    pub roles: SmallVec<[Role; 4]>,
    pub clause: Clause,
    /// The written qualifier before the caret (`s.` / `t.`), outermost first.
    pub qualifier: Vec<NamePart>,
    /// What an accepted item replaces (document offsets): the identifier part, its opened
    /// quote included.
    pub replace_range: TextRange,
    /// The identifier part typed before the caret (without the quote).
    pub prefix: Arc<str>,
    /// The opening quote character when the part is a quoted identifier.
    pub quote: Option<char>,
    /// The query block the caret is in.
    pub scope: Option<LevelId>,
    /// The statement's index in the file and its strict range (`None`: the caret starts a new
    /// statement).
    pub stmt: Option<(u32, TextRange)>,
    /// The expected keywords at the caret (SQL-COMPL-01 step 7), noisy ones already dropped
    /// unless a prefix is typed.
    pub keywords: Vec<KeywordId>,
    /// The caret is where a statement starts.
    pub statement_start: bool,
    /// Which columns a column role offers.
    pub columns: ColumnSource,
    /// The relation an alias position names (`Role::Alias`).
    pub alias_for: Option<Vec<NamePart>>,
    /// The relation position is the right operand of a `JOIN`.
    pub join_operand: bool,
    /// The relation position takes an alias after it (FROM items, JOIN operands, and the
    /// targets of the DML statements that allow one).
    pub takes_alias: bool,
    /// The enum labels position: the column the string is compared with (document range of
    /// its name).
    pub enum_column: Option<TextRange>,
}

/// What [`detect`] knows beyond the public context: the marker tree, its scopes and what the
/// caret sees, and the catalog the statement sees.
pub(crate) struct Detected {
    pub ctx: CompletionContext,
    pub dialect: DialectCtx,
    pub view: Option<OverlayView>,
    pub stmt_ctx: StmtContext,
    /// What the caret sees (`None`: a position the scope builder does not model).
    pub visible: Option<Visible>,
    /// The names of the items the statement already mentions (relations and CTEs, by their
    /// written last part), for the relation bonus and alias collisions.
    pub mentioned: Vec<NamePart>,
    /// The aliases the statement already defines.
    pub aliases_in_use: Vec<NamePart>,
    /// The column names the statement already writes (last parts), outside the marker.
    pub mentioned_columns: Vec<NamePart>,
}

impl Detected {
    /// The identifier matching context of the statement's catalog (or of the dialect).
    pub fn ident_ctx(&self) -> IdentCtx {
        use sql_catalog::CatalogView as _;
        match &self.view {
            Some(v) => v.ident_ctx().clone(),
            None => IdentCtx::new(self.dialect.id),
        }
    }
}

/// The completion context at `at` in `file`, or `None` where nothing is completed (a comment,
/// a plain string, a dollar body, a number, right after `*`).
pub fn detect(
    a: &Analysis,
    file: FileId,
    at: TextSize,
    trigger: Trigger,
) -> Result<Option<CompletionContext>, Cancelled> {
    Ok(detect_full(a, file, at, trigger)?.map(|d| d.ctx))
}

/// The statement region the caret belongs to: `(index, strict range)` of a statement, or the
/// window of a new statement.
enum Region {
    Stmt(u32, TextRange),
    New(TextRange),
}

pub(crate) fn detect_full(
    a: &Analysis,
    file: FileId,
    at: TextSize,
    _trigger: Trigger,
) -> Result<Option<Detected>, Cancelled> {
    let Some(text) = a.text(file)? else {
        return Ok(None);
    };
    debug_assert!(
        sql_text::stack::on_big_stack(),
        "completion runs as a parse-pool job (R-M5-25)"
    );
    let Some((dialect, _flavor)) = a.dialect(file)? else {
        return Ok(None);
    };
    if at > TextSize::of(&*text) || !text.is_char_boundary(usize::from(at)) {
        return Ok(None);
    }
    let region = region_at(a, file, &text, at)?;
    let (win, stmt) = match region {
        Region::Stmt(i, r) => (r, Some((i, r))),
        Region::New(r) => (r, None),
    };
    // The window lexed: the statement (or the new statement's start) up to the caret's line
    // end, so a token under the caret is seen whole.
    let win_end = line_end(&text, at).max(win.end());
    let window = TextRange::new(win.start(), win_end);
    let wtext = &text[window];
    let rel_at = at - window.start();
    let Ok(profile) = sql_dialect::lex_profile(&dialect) else {
        return Ok(None);
    };
    let lexed = sql_lexer::lex(wtext, profile, dialect.modes, &LexState::Initial);
    let mut quote = None;
    let mut part = None;
    let mut in_string = None;
    for i in 0..lexed.len() {
        let r = lexed.range(i);
        if r.start() >= rel_at {
            break;
        }
        let kind = lexed.kind(i);
        let unterminated = lexed.flags(i).contains(sql_lexer::TokenFlags::UNTERMINATED);
        // A line comment runs to its line's end: a caret at its end is inside it.
        let open_end = unterminated || kind == TokenKind::LineComment;
        let inside = r.start() < rel_at && (rel_at < r.end() || (rel_at == r.end() && open_end));
        if !inside {
            continue;
        }
        match kind {
            TokenKind::LineComment
            | TokenKind::BlockComment
            | TokenKind::HintComment
            | TokenKind::ExecutableComment => return Ok(None),
            TokenKind::DollarString | TokenKind::InlineData => return Ok(None),
            TokenKind::String => in_string = Some(r),
            TokenKind::QuotedIdent | TokenKind::UnicodeQuotedIdent => {
                let q = wtext[r].chars().find(|c| matches!(c, '"' | '`' | '['));
                let Some(q) = q else { return Ok(None) };
                let open = TextSize::of(&wtext[usize::from(r.start())..])
                    - TextSize::of(wtext[usize::from(r.start())..].trim_start_matches(|c| c != q));
                let qstart = r.start() + open;
                let end = if unterminated {
                    ident_end(wtext, rel_at, &dialect)
                } else {
                    r.end()
                };
                quote = Some(q);
                part = Some((qstart, qstart + TextSize::of(q), end));
            }
            // Inside a number (the caret at its end is the part check's below).
            TokenKind::Number => return Ok(None),
            _ => {}
        }
    }
    if let Some(sr) = in_string {
        return Ok(
            enum_label_context(a, file, &text, &dialect, stmt, sr + window.start(), at)?.map(
                |ctx| Detected {
                    ctx,
                    dialect,
                    view: None,
                    stmt_ctx: StmtContext::unknown(),
                    visible: None,
                    mentioned: Vec::new(),
                    aliases_in_use: Vec::new(),
                    mentioned_columns: Vec::new(),
                },
            ),
        );
    }
    // The identifier part: (part start incl. an opened quote, the name's start, the end).
    let (pstart, nstart, pend) = match part {
        Some(p) => p,
        None => {
            let s = ident_start_before(wtext, rel_at, &dialect);
            (s, s, ident_end(wtext, rel_at, &dialect))
        }
    };
    let name_text = &wtext[TextRange::new(nstart, rel_at.max(nstart))];
    if quote.is_none()
        && name_text
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_digit())
    {
        return Ok(None);
    }
    // No completion right after `*` (a space after it opens keywords).
    if pstart == rel_at && rel_at > TextSize::from(0) && wtext[..usize::from(rel_at)].ends_with('*')
    {
        return Ok(None);
    }
    let prefix: Arc<str> = Arc::from(unquote_prefix(name_text, quote));
    let qualifier = qualifier_before(wtext, pstart, &dialect);

    // The marker reparse (step 4): the statement's text with the marker in place of the part.
    let stmt_start = window.start();
    let stmt_text_end = match stmt {
        Some((_, r)) => r.end().max(win.start() + pend),
        None => window.start() + pend,
    };
    let stmt_text = &text[TextRange::new(stmt_start, stmt_text_end)];
    let mut marked = String::with_capacity(stmt_text.len() + MARKER.len() + 1);
    marked.push_str(&stmt_text[..usize::from(pstart)]);
    marked.push_str(MARKER);
    let rest = usize::from(pend).min(stmt_text.len());
    marked.push_str(&stmt_text[rest..]);
    let marker_at = pstart;

    // The catalog the statement sees.
    let (view, stmt_ctx) = match stmt {
        Some((i, _)) => (
            a.view_before(file, i)?,
            a.context_before(file, i)?
                .unwrap_or_else(StmtContext::unknown),
        ),
        None => {
            let n = a.statement_count(file)?;
            let before = a
                .statement_ranges(file)?
                .iter()
                .take_while(|r| r.end() <= at)
                .count();
            if before < n {
                (
                    a.view_before(file, before as u32)?,
                    a.context_before(file, before as u32)?
                        .unwrap_or_else(StmtContext::unknown),
                )
            } else if n > 0 {
                // After the last statement: what it saw (its own effects are not folded in).
                (
                    a.view_before(file, (n - 1) as u32)?,
                    a.context_before(file, (n - 1) as u32)?
                        .unwrap_or_else(StmtContext::unknown),
                )
            } else {
                (a.view_before(file, 0)?, StmtContext::unknown())
            }
        }
    };

    // The marker parse and its scopes, on a big stack (R-M5-25).
    let (probe, scopes_marker) = {
        let (marked, view, sctx) = (&marked, view.clone(), stmt_ctx.clone());
        on_big_stack(move || {
            let p = parse_statement(
                marked,
                &dialect,
                ParseMode::Probe { marker: marker_at },
                Limits::EDITOR,
            );
            let root = SyntaxNode::new_root(p.green.clone());
            let s = scopes_of(&root, &dialect, view.as_ref(), &sctx);
            (p, s)
        })
    };
    let root = SyntaxNode::new_root(probe.green.clone());
    let marker_tok = root
        .token_at_offset(marker_at)
        .right_biased()
        .filter(|t| t.text().contains(MARKER));

    let mut ctx = CompletionContext {
        role: Role::Unknown,
        roles: SmallVec::new(),
        clause: Clause::Other,
        qualifier: qualifier.clone(),
        replace_range: TextRange::new(stmt_start + pstart, stmt_start + pend),
        prefix: prefix.clone(),
        quote,
        scope: None,
        stmt,
        keywords: Vec::new(),
        statement_start: false,
        columns: ColumnSource::Scope,
        alias_for: None,
        join_operand: false,
        takes_alias: false,
        enum_column: None,
    };

    let mut expected = probe.expected_at_marker.clone();
    if let Some(tok) = &marker_tok {
        classify(&mut ctx, tok, &dialect);
        ctx.role = ctx.roles.first().copied().unwrap_or(Role::Unknown);
        if ctx.role == Role::Alias || ctx.role == Role::Keyword && is_target_alias(tok) {
            // An optional alias position: what may follow it is expected too (the probe of
            // the text without the part, `SELECT f() ┃` → `FROM`, `WHERE`, …).
            let mut plain = String::with_capacity(marked.len());
            plain.push_str(&stmt_text[..usize::from(pstart)]);
            plain.push_str(&stmt_text[rest..]);
            let p2 = on_big_stack(|| {
                parse_statement(
                    &plain,
                    &dialect,
                    ParseMode::Probe { marker: marker_at },
                    Limits::EDITOR,
                )
            });
            if let Some(more) = p2.expected_at_marker {
                let e = expected.get_or_insert_with(Default::default);
                e.keywords.extend(more.keywords);
            }
        }
    }
    if ctx.roles.is_empty() {
        fallback(&mut ctx, &marked[..usize::from(marker_at)], &dialect);
    }
    ctx.statement_start = marked[..usize::from(marker_at)].trim().is_empty();
    ctx.role = ctx.roles.first().copied().unwrap_or(Role::Unknown);
    ctx.keywords = keywords::expected(
        &dialect,
        expected.as_ref(),
        &ctx,
        marker_tok.as_ref(),
        !prefix.is_empty(),
    );

    // The scope (step 9): the marker tree's, or the original's when it parses better.
    let mut scopes = scopes_marker;
    let mut scope_at = TextRange::empty(marker_at);
    if let (Some((i, _)), Some(tok)) = (stmt, &marker_tok) {
        scope_at = tok.text_range();
        if let Some(orig) = a.parse(file, i)?
            && orig.parse.errors.len() < probe.errors.len()
            && let Some(s) = a.scopes(file, i)?
        {
            scopes = (*s).clone();
            scope_at = TextRange::empty(pstart);
        }
    } else if let Some(tok) = &marker_tok {
        scope_at = tok.text_range();
    }
    let visible = visible_at(&scopes, scope_at, &qualifier);
    ctx.scope = scopes.level_at(scope_at);
    let (mentioned, aliases_in_use, mentioned_columns) =
        mentioned_names(&root, marker_tok.as_ref());
    Ok(Some(Detected {
        ctx,
        dialect,
        view,
        stmt_ctx,
        visible,
        mentioned,
        aliases_in_use,
        mentioned_columns,
    }))
}

/// Runs `f` on a big stack: in place on a parse-pool (or other big-stack) thread, else on a
/// scoped big-stack thread the caller waits for (`ParsePool::run_blocking`'s rule, R-M5-25; a
/// request reads `sql-sema`, which runs on a big stack only, so the hop is the release build's
/// safety net, not a way to call completion from a small stack).
pub(crate) fn on_big_stack<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if sql_text::stack::on_big_stack() {
        super::note_probe_thread();
        return f();
    }
    std::thread::scope(|s| {
        let h = sql_text::stack::scoped_big_stack(s, "hacivat-compl-probe".into(), || {
            super::note_probe_thread();
            f()
        })
        .expect("a big-stack thread for the completion parse");
        h.join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn scopes_of(
    root: &SyntaxNode,
    d: &DialectCtx,
    view: Option<&OverlayView>,
    sctx: &StmtContext,
) -> ScopeTree {
    let Some(stmt) = root.children().find_map(Stmt::cast) else {
        return ScopeTree::default();
    };
    match view {
        Some(v) => build_scopes(&stmt, d, &CatalogLookup::overlay(v, sctx)),
        None => build_scopes(&stmt, d, &NoCatalog::new(d.id)),
    }
}

/// The statement holding `at` (touching counts), the one whose trailing trivia `at` stands in
/// (no `;` between), or a new statement's window.
fn region_at(a: &Analysis, file: FileId, text: &str, at: TextSize) -> Result<Region, Cancelled> {
    let ranges = a.statement_ranges(file)?;
    let i = ranges.partition_point(|r| r.end() < at);
    if let Some(r) = ranges.get(i)
        && r.contains_inclusive(at)
    {
        return Ok(Region::Stmt(i as u32, *r));
    }
    if i > 0 {
        let prev = ranges[i - 1];
        let gap = &text[TextRange::new(prev.end(), at)];
        if !gap.contains(';') && !gap.contains('\n') {
            return Ok(Region::Stmt((i - 1) as u32, prev));
        }
        // A new statement starts after the previous one's terminator.
        let after = text[usize::from(prev.end())..usize::from(at)]
            .find(';')
            .map_or(prev.end(), |p| prev.end() + TextSize::from(p as u32 + 1));
        return Ok(Region::New(TextRange::new(after.min(at), at)));
    }
    Ok(Region::New(TextRange::new(TextSize::from(0), at)))
}

fn line_end(text: &str, at: TextSize) -> TextSize {
    let from = usize::from(at);
    let end = text[from..].find('\n').map_or(text.len(), |p| from + p);
    TextSize::from(end as u32)
}

fn dollar_continues(d: &DialectCtx) -> bool {
    sql_dialect::lex_profile(d).is_ok_and(|p| p.idents.dollar_continue)
}

fn is_ident_char(c: char, d: &DialectCtx) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii() || (c == '$' && dollar_continues(d))
}

/// The start of the identifier part ending at `at`.
fn ident_start_before(text: &str, at: TextSize, d: &DialectCtx) -> TextSize {
    let head = &text[..usize::from(at)];
    let mut start = head.len();
    for (i, c) in head.char_indices().rev() {
        if is_ident_char(c, d) {
            start = i;
        } else {
            break;
        }
    }
    TextSize::from(start as u32)
}

/// The end of the identifier part starting at `at`.
fn ident_end(text: &str, at: TextSize, d: &DialectCtx) -> TextSize {
    let tail = &text[usize::from(at)..];
    let n = tail
        .char_indices()
        .find(|&(_, c)| !is_ident_char(c, d))
        .map_or(tail.len(), |(i, _)| i);
    at + TextSize::from(n as u32)
}

fn unquote_prefix(text: &str, quote: Option<char>) -> String {
    match quote {
        Some(q) => {
            let close = if q == '[' { ']' } else { q };
            let mut out = String::with_capacity(text.len());
            let mut chars = text.chars().peekable();
            while let Some(c) = chars.next() {
                if c == close && chars.peek() == Some(&close) {
                    chars.next();
                }
                out.push(c);
            }
            out
        }
        None => text.to_owned(),
    }
}

/// The qualifier written before the part starting at `start` (`a.b.` → `[a, b]`), outermost
/// first.
fn qualifier_before(text: &str, start: TextSize, d: &DialectCtx) -> Vec<NamePart> {
    let mut parts = Vec::new();
    let mut pos = usize::from(start);
    let bytes = text.as_bytes();
    loop {
        let mut p = pos;
        while p > 0 && (bytes[p - 1] == b' ' || bytes[p - 1] == b'\t') {
            p -= 1;
        }
        if p == 0 || bytes[p - 1] != b'.' {
            break;
        }
        p -= 1;
        while p > 0 && (bytes[p - 1] == b' ' || bytes[p - 1] == b'\t') {
            p -= 1;
        }
        if p == 0 {
            break;
        }
        let last = bytes[p - 1];
        if matches!(last, b'"' | b'`' | b']') {
            let open = if last == b']' { b'[' } else { last };
            // Scan back to the opening quote (a doubled quote is part of the name).
            let mut q = p - 1;
            let mut found = None;
            while q > 0 {
                q -= 1;
                if bytes[q] == open {
                    if open != b'[' && q > 0 && bytes[q - 1] == open {
                        q -= 1;
                        continue;
                    }
                    found = Some(q);
                    break;
                }
            }
            let Some(o) = found else { break };
            let inner = &text[o + 1..p - 1];
            let close = if open == b'[' { "]" } else { &text[p - 1..p] };
            parts.push(NamePart {
                text: Arc::from(inner.replace(&format!("{close}{close}"), close)),
                quoted: true,
            });
            pos = o;
        } else {
            let s = usize::from(ident_start_before(text, TextSize::from(p as u32), d));
            if s == p {
                break;
            }
            parts.push(NamePart {
                text: Arc::from(&text[s..p]),
                quoted: false,
            });
            pos = s;
        }
    }
    parts.reverse();
    parts
}

fn ancestors_kinds(tok: &SyntaxToken) -> Vec<SyntaxKind> {
    tok.parent_ancestors().map(|n| n.kind()).collect()
}

/// Whether the marker is a select-list item's implicit alias (`SELECT f() |`).
fn is_target_alias(tok: &SyntaxToken) -> bool {
    let k = ancestors_kinds(tok);
    matches!(
        k.as_slice(),
        [SyntaxKind::NAME, SyntaxKind::ALIAS, SyntaxKind::TARGET, ..]
    )
}

fn path_of(qn: &SyntaxNode) -> Vec<NamePart> {
    qn.children()
        .filter(|n| matches!(n.kind(), SyntaxKind::NAME_REF | SyntaxKind::NAME))
        .filter_map(|n| n.first_token())
        .map(|t| token_part(&t))
        .collect()
}

fn token_part(t: &SyntaxToken) -> NamePart {
    let s = t.text();
    match s.chars().next() {
        Some(q @ ('"' | '`' | '[')) if s.len() >= 2 => {
            let close = if q == '[' { ']' } else { q };
            let inner = &s[1..s.len() - close.len_utf8()];
            NamePart {
                text: Arc::from(inner.replace(&format!("{close}{close}"), &close.to_string())),
                quoted: true,
            }
        }
        _ => NamePart {
            text: Arc::from(s),
            quoted: false,
        },
    }
}

fn set_roles(ctx: &mut CompletionContext, roles: &[Role]) {
    ctx.roles = roles.iter().copied().collect();
}

/// The roles and clause from the marker's ancestors (step 5, step 6).
fn classify(ctx: &mut CompletionContext, tok: &SyntaxToken, d: &DialectCtx) {
    let Some(parent) = tok.parent() else {
        return;
    };
    ctx.clause = clause_of(tok);
    let qualified = !ctx.qualifier.is_empty();
    if tok.kind() == SyntaxKind::SYSTEM_VAR {
        set_roles(ctx, &[Role::Setting]);
        return;
    }
    match parent.kind() {
        SyntaxKind::NAME_REF => {
            let Some(up) = parent.parent() else { return };
            match up.kind() {
                SyntaxKind::QUALIFIED_NAME => name_ref_role(ctx, &up, d, qualified),
                SyntaxKind::COLUMN_LIST => column_list_role(ctx, &up),
                SyntaxKind::DROP_COLUMN
                | SyntaxKind::ALTER_COLUMN
                | SyntaxKind::RENAME_COLUMN
                | SyntaxKind::MODIFY_COLUMN
                | SyntaxKind::CHANGE_COLUMN => alter_column_role(ctx, alter_target(&up)),
                // `ALTER TABLE t RENAME COLUMN ┃`.
                SyntaxKind::RENAME_STMT if prev_word_is(tok, "COLUMN") => {
                    let path = up
                        .children()
                        .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                        .map(|q| path_of(&q));
                    alter_column_role(ctx, path);
                }
                _ => {}
            }
        }
        SyntaxKind::NAME => {
            let Some(up) = parent.parent() else { return };
            match up.kind() {
                SyntaxKind::ALIAS => {
                    let has_as = up
                        .children_with_tokens()
                        .filter_map(|e| e.into_token())
                        .any(|t| t.text().eq_ignore_ascii_case("AS"));
                    let owner = up.parent().map(|n| n.kind());
                    match owner {
                        Some(
                            SyntaxKind::TABLE_REF
                            | SyntaxKind::SUBQUERY_REF
                            | SyntaxKind::FUNCTION_REF,
                        ) => {
                            ctx.alias_for = up
                                .parent()
                                .and_then(|o| {
                                    o.children()
                                        .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                                })
                                .map(|q| path_of(&q));
                            set_roles(ctx, &[Role::Alias, Role::Keyword]);
                        }
                        Some(SyntaxKind::TARGET) if !has_as => {
                            set_roles(ctx, &[Role::Keyword]);
                        }
                        _ => set_roles(ctx, &[Role::NewName]),
                    }
                }
                SyntaxKind::USE_STMT => set_roles(ctx, &[Role::Database]),
                // MySQL `MODIFY [COLUMN] ┃` / `CHANGE [COLUMN] ┃`: an existing column.
                SyntaxKind::COLUMN_DEF
                    if up.parent().is_some_and(|m| {
                        matches!(
                            m.kind(),
                            SyntaxKind::MODIFY_COLUMN | SyntaxKind::CHANGE_COLUMN
                        )
                    }) =>
                {
                    alter_column_role(ctx, alter_target(&up));
                }
                _ => set_roles(ctx, &[Role::NewName]),
            }
        }
        SyntaxKind::UNKNOWN_ALTER_ACTION => {
            ctx.clause = Clause::Ddl;
            if prev_word_is(tok, "COLUMN") {
                // `ALTER TABLE t ALTER COLUMN ┃` read as an unknown action.
                alter_column_role(ctx, alter_target(&parent));
            } else {
                set_roles(ctx, &[Role::Keyword]);
            }
        }
        SyntaxKind::SHOW_STMT if is_pg(d.id) => {
            set_roles(ctx, &[Role::Setting, Role::Keyword]);
        }
        SyntaxKind::SET_VALUE => {
            let setting = parent
                .parent()
                .and_then(|p| {
                    p.children()
                        .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                })
                .map(|q| path_of(&q));
            let is_path = setting
                .as_ref()
                .is_some_and(|p| p.len() == 1 && p[0].text.eq_ignore_ascii_case("search_path"));
            if is_path {
                set_roles(ctx, &[Role::Schema, Role::Keyword]);
            } else {
                set_roles(ctx, &[Role::Keyword]);
            }
        }
        _ => {}
    }
}

/// The role of a marker that is the last part of a `QUALIFIED_NAME`.
fn name_ref_role(ctx: &mut CompletionContext, qn: &SyntaxNode, d: &DialectCtx, qualified: bool) {
    let Some(owner) = qn.parent() else { return };
    let rel_roles: &[Role] = if qualified {
        &[Role::Relation]
    } else {
        &[Role::Relation, Role::Schema, Role::Keyword]
    };
    match owner.kind() {
        SyntaxKind::TABLE_REF => {
            let from_item = owner.parent().is_some_and(|p| {
                matches!(p.kind(), SyntaxKind::FROM_CLAUSE | SyntaxKind::JOIN_EXPR)
            });
            ctx.join_operand = owner.parent().is_some_and(|p| {
                p.kind() == SyntaxKind::JOIN_EXPR
                    && p.children().position(|c| c == owner).unwrap_or(0) > 0
            });
            if ctx.join_operand {
                ctx.clause = Clause::Join;
            }
            let dml = owner.parent().map(|p| p.kind());
            ctx.takes_alias = from_item
                || match dml {
                    Some(SyntaxKind::DELETE_STMT | SyntaxKind::UPDATE_STMT) => {
                        is_pg(d.id) || matches!(d.id, DialectId::Sqlite)
                    }
                    _ => false,
                };
            if from_item && !qualified {
                set_roles(
                    ctx,
                    &[Role::Relation, Role::Schema, Role::Function, Role::Keyword],
                );
            } else {
                set_roles(ctx, rel_roles);
            }
        }
        SyntaxKind::COLUMN_REF => {
            if qualified {
                set_roles(ctx, &[Role::Column]);
            } else {
                set_roles(ctx, &[Role::Column, Role::Function, Role::Keyword]);
            }
        }
        SyntaxKind::TYPE_REF => {
            if qualified {
                set_roles(ctx, &[Role::Type]);
            } else {
                set_roles(ctx, &[Role::Type, Role::Schema, Role::Keyword]);
            }
        }
        SyntaxKind::CALL_EXPR => {
            set_roles(ctx, &[Role::Function, Role::Column, Role::Keyword]);
        }
        SyntaxKind::SET_ITEM => {
            if let Some(path) = update_target(&owner) {
                ctx.columns = ColumnSource::Target {
                    path,
                    listed: Vec::new(),
                    settable: true,
                };
                ctx.clause = Clause::Set;
                set_roles(ctx, &[Role::Column]);
            }
        }
        SyntaxKind::DROP_TARGET => {
            // `DROP <kind> ┃`: relations for the relation kinds, schemas, types; nothing for
            // the kinds completion has no catalog list of.
            let kind = owner
                .parent()
                .and_then(|s| s.children().find(|c| c.kind() == SyntaxKind::OBJECT_KIND))
                .map(|k| k.text().to_string().to_ascii_uppercase());
            let words: Vec<&str> = kind.as_deref().unwrap_or("").split_whitespace().collect();
            match words.as_slice() {
                ["TABLE"] | ["VIEW"] | ["MATERIALIZED", "VIEW"] | ["FOREIGN", "TABLE"] => {
                    set_roles(ctx, rel_roles);
                }
                ["SCHEMA"] | ["DATABASE"] if !qualified => set_roles(ctx, &[Role::Schema]),
                ["TYPE"] | ["DOMAIN"] => set_roles(ctx, &[Role::Type]),
                _ => set_roles(ctx, &[Role::NewName]),
            }
        }
        SyntaxKind::INSERT_STMT
        | SyntaxKind::ALTER_TABLE_STMT
        | SyntaxKind::TRUNCATE_STMT
        | SyntaxKind::CREATE_INDEX_STMT
        | SyntaxKind::LOCK_STMT
        | SyntaxKind::MERGE_STMT
        | SyntaxKind::COPY_STMT => {
            ctx.clause = Clause::Other;
            set_roles(ctx, rel_roles);
        }
        SyntaxKind::PRAGMA_STMT if d.id == DialectId::Sqlite => {
            set_roles(ctx, &[Role::Pragma]);
        }
        SyntaxKind::SET_ASSIGNMENT | SyntaxKind::RESET_STMT if is_pg(d.id) => {
            set_roles(ctx, &[Role::Setting, Role::Keyword]);
        }
        SyntaxKind::USE_STMT => set_roles(ctx, &[Role::Database]),
        _ => {}
    }
}

/// `INSERT INTO t (…)` and `JOIN … USING (…)`.
fn column_list_role(ctx: &mut CompletionContext, list: &SyntaxNode) {
    let listed: Vec<NamePart> = list
        .children()
        .filter(|n| n.kind() == SyntaxKind::NAME_REF)
        .filter_map(|n| n.first_token())
        .filter(|t| !t.text().contains(MARKER))
        .map(|t| token_part(&t))
        .collect();
    let Some(owner) = list.parent() else { return };
    match owner.kind() {
        SyntaxKind::INSERT_STMT => {
            let Some(path) = owner
                .children()
                .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                .map(|q| path_of(&q))
            else {
                return;
            };
            ctx.columns = ColumnSource::Target {
                path,
                listed,
                settable: true,
            };
            ctx.clause = Clause::Values;
            set_roles(ctx, &[Role::Column]);
        }
        SyntaxKind::USING_CONSTRAINT => {
            let Some(join) = owner.parent().filter(|j| j.kind() == SyntaxKind::JOIN_EXPR) else {
                return;
            };
            let operands: Vec<SyntaxNode> = join
                .children()
                .filter(|c| {
                    !matches!(
                        c.kind(),
                        SyntaxKind::JOIN_TYPE
                            | SyntaxKind::USING_CONSTRAINT
                            | SyntaxKind::ON_CONSTRAINT
                    )
                })
                .collect();
            let [left, right] = operands.as_slice() else {
                return;
            };
            let refs = |n: &SyntaxNode| -> Vec<Vec<NamePart>> {
                std::iter::once(n.clone())
                    .chain(n.descendants())
                    .filter(|d| d.kind() == SyntaxKind::TABLE_REF)
                    .filter_map(|t| {
                        t.children()
                            .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                            .map(|q| path_of(&q))
                    })
                    .collect()
            };
            let Some(right) = refs(right).into_iter().next() else {
                return;
            };
            ctx.columns = ColumnSource::Using {
                left: refs(left),
                right,
                listed,
            };
            ctx.clause = Clause::Join;
            set_roles(ctx, &[Role::Column]);
        }
        _ => set_roles(ctx, &[Role::NewName]),
    }
}

/// A column of an `ALTER TABLE` target (`DROP COLUMN ┃`, `RENAME COLUMN ┃`, …).
fn alter_column_role(ctx: &mut CompletionContext, target: Option<Vec<NamePart>>) {
    if let Some(path) = target {
        ctx.columns = ColumnSource::Target {
            path,
            listed: Vec::new(),
            settable: false,
        };
        ctx.clause = Clause::Ddl;
        set_roles(ctx, &[Role::Column, Role::Keyword]);
    }
}

/// Whether the significant token before `tok` is the word `word` (ASCII case-insensitive).
fn prev_word_is(tok: &SyntaxToken, word: &str) -> bool {
    let mut t = tok.prev_token();
    while let Some(x) = t {
        if !x.kind().is_trivia() {
            return x.text().eq_ignore_ascii_case(word);
        }
        t = x.prev_token();
    }
    false
}

fn alter_target(action: &SyntaxNode) -> Option<Vec<NamePart>> {
    let stmt = action
        .ancestors()
        .find(|n| n.kind() == SyntaxKind::ALTER_TABLE_STMT)?;
    stmt.children()
        .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
        .map(|q| path_of(&q))
}

fn update_target(set_item: &SyntaxNode) -> Option<Vec<NamePart>> {
    let stmt = set_item
        .ancestors()
        .find(|n| n.kind() == SyntaxKind::UPDATE_STMT)?;
    let t = stmt
        .children()
        .find(|c| c.kind() == SyntaxKind::TABLE_REF)?;
    t.children()
        .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
        .map(|q| path_of(&q))
}

/// The nearest clause ancestor (step 6).
fn clause_of(tok: &SyntaxToken) -> Clause {
    for n in tok.parent_ancestors() {
        let c = match n.kind() {
            SyntaxKind::TARGET_LIST => Clause::Select,
            SyntaxKind::FROM_CLAUSE => Clause::From,
            SyntaxKind::ON_CONSTRAINT => Clause::On,
            SyntaxKind::USING_CONSTRAINT => Clause::Join,
            SyntaxKind::WHERE_CLAUSE => Clause::Where,
            SyntaxKind::GROUP_BY_CLAUSE => Clause::GroupBy,
            SyntaxKind::HAVING_CLAUSE => Clause::Having,
            SyntaxKind::ORDER_BY_CLAUSE => Clause::OrderBy,
            SyntaxKind::SET_ITEM | SyntaxKind::INSERT_SET_LIST => Clause::Set,
            SyntaxKind::VALUES_ROW | SyntaxKind::VALUES_STMT => Clause::Values,
            SyntaxKind::RETURNING_CLAUSE => Clause::Returning,
            SyntaxKind::ALTER_TABLE_STMT
            | SyntaxKind::CREATE_INDEX_STMT
            | SyntaxKind::COLUMN_DEF => Clause::Ddl,
            _ => continue,
        };
        return c;
    }
    Clause::Other
}

/// Step 8: the previous significant keyword(s) before the part, where the marker landed in an
/// error or an unknown statement.
fn fallback(ctx: &mut CompletionContext, before: &str, d: &DialectCtx) {
    let words: Vec<&str> = before
        .split(|c: char| c.is_whitespace())
        .filter(|w| !w.is_empty())
        .collect();
    let Some(last) = words.last() else {
        set_roles(ctx, &[Role::Keyword]);
        return;
    };
    let kw = |w: &str| keyword_lookup(d.id, w).map(|e| sql_dialect::keyword_text(e.id));
    let last_kw = kw(last.trim_end_matches(['(', ',']));
    let qualified = !ctx.qualifier.is_empty();
    match last_kw {
        Some("FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE" | "TRUNCATE" | "DESCRIBE" | "COPY") => {
            ctx.takes_alias = matches!(last_kw, Some("FROM" | "JOIN"));
            if qualified {
                set_roles(ctx, &[Role::Relation]);
            } else {
                set_roles(ctx, &[Role::Relation, Role::Schema, Role::Keyword]);
            }
        }
        Some(
            "SELECT" | "WHERE" | "AND" | "OR" | "ON" | "HAVING" | "BY" | "SET" | "WHEN" | "THEN"
            | "ELSE",
        ) => set_roles(ctx, &[Role::Column, Role::Function, Role::Keyword]),
        Some("TYPE") => set_roles(ctx, &[Role::Type, Role::Schema]),
        Some("AS") => set_roles(ctx, &[Role::NewName]),
        Some("USE" | "DATABASE") => set_roles(ctx, &[Role::Database]),
        Some("SCHEMA") => set_roles(ctx, &[Role::Schema]),
        _ if last.ends_with([',', '(', '=']) || last.ends_with("::") => {
            if last.ends_with("::") {
                set_roles(ctx, &[Role::Type, Role::Schema]);
            } else {
                set_roles(ctx, &[Role::Column, Role::Function, Role::Keyword]);
            }
        }
        _ => set_roles(ctx, &[Role::Keyword]),
    }
}

/// The relation, alias and column names the statement already mentions (outside the marker).
fn mentioned_names(
    root: &SyntaxNode,
    marker: Option<&SyntaxToken>,
) -> (Vec<NamePart>, Vec<NamePart>, Vec<NamePart>) {
    let mut rels = Vec::new();
    let mut aliases = Vec::new();
    let mut cols = Vec::new();
    for n in root.descendants() {
        match n.kind() {
            SyntaxKind::COLUMN_REF => {
                if let Some(q) = n
                    .children()
                    .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                    && let Some(last) = path_of(&q).pop()
                    && !last.text.contains(MARKER)
                {
                    cols.push(last);
                }
            }
            SyntaxKind::TABLE_REF => {
                if let Some(q) = n
                    .children()
                    .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                    && let Some(last) = path_of(&q).pop()
                    && !last.text.contains(MARKER)
                {
                    rels.push(last);
                }
            }
            SyntaxKind::COMMON_TABLE_EXPR => {
                if let Some(t) = n
                    .children()
                    .find(|c| c.kind() == SyntaxKind::NAME)
                    .and_then(|c| c.first_token())
                {
                    rels.push(token_part(&t));
                }
            }
            SyntaxKind::ALIAS => {
                let owner = n.parent().map(|p| p.kind());
                if matches!(
                    owner,
                    Some(
                        SyntaxKind::TABLE_REF | SyntaxKind::SUBQUERY_REF | SyntaxKind::FUNCTION_REF
                    )
                ) && let Some(t) = n
                    .children()
                    .find(|c| c.kind() == SyntaxKind::NAME)
                    .and_then(|c| c.first_token())
                    && marker.is_none_or(|m| *m != t)
                    && !t.text().contains(MARKER)
                {
                    aliases.push(token_part(&t));
                }
            }
            _ => {}
        }
    }
    (rels, aliases, cols)
}

/// A string under the caret: an enum label position when the string is compared with a column
/// whose type is an enum the catalog knows; otherwise no completion (step 1).
fn enum_label_context(
    a: &Analysis,
    file: FileId,
    text: &str,
    d: &DialectCtx,
    stmt: Option<(u32, TextRange)>,
    string: TextRange,
    at: TextSize,
) -> Result<Option<CompletionContext>, Cancelled> {
    let Some((idx, srange)) = stmt else {
        return Ok(None);
    };
    let Some(p) = a.parse(file, idx)? else {
        return Ok(None);
    };
    let root = p.root();
    let rel = string - srange.start();
    let Some(lit) = root
        .covering_element(rel)
        .ancestors()
        .find(|n| n.kind() == SyntaxKind::LITERAL)
    else {
        return Ok(None);
    };
    // `col = '…'`, `col <> '…'`, `col IN ('…', …)`.
    let cmp = lit.parent().and_then(|p| match p.kind() {
        SyntaxKind::BIN_EXPR => Some(p),
        SyntaxKind::IN_EXPR => Some(p),
        _ => p.parent().filter(|g| g.kind() == SyntaxKind::IN_EXPR),
    });
    let Some(cmp) = cmp else { return Ok(None) };
    if cmp.kind() == SyntaxKind::BIN_EXPR {
        let op = cmp
            .children()
            .find(|c| c.kind() == SyntaxKind::BIN_OP)
            .map(|o| o.text().to_string());
        if !matches!(op.as_deref(), Some("=" | "<>" | "!=")) {
            return Ok(None);
        }
    }
    let Some(col) = cmp.children().find(|c| c.kind() == SyntaxKind::COLUMN_REF) else {
        return Ok(None);
    };
    let col_range = col.text_range() + srange.start();
    let open = text[usize::from(string.start())..]
        .find('\'')
        .map_or(string.start(), |o| {
            string.start() + TextSize::from(o as u32 + 1)
        });
    if at < open {
        return Ok(None);
    }
    let close = text[usize::from(at)..usize::from(string.end())]
        .find('\'')
        .map_or(string.end(), |o| at + TextSize::from(o as u32));
    let prefix: Arc<str> = Arc::from(&text[TextRange::new(open, at)]);
    let _ = d;
    Ok(Some(CompletionContext {
        role: Role::EnumLabel,
        roles: SmallVec::from_slice(&[Role::EnumLabel]),
        clause: Clause::Where,
        qualifier: Vec::new(),
        replace_range: TextRange::new(open, close),
        prefix,
        quote: Some('\''),
        scope: None,
        stmt,
        keywords: Vec::new(),
        statement_start: false,
        columns: ColumnSource::Scope,
        alias_for: None,
        join_operand: false,
        takes_alias: false,
        enum_column: Some(col_range),
    }))
}

/// PostgreSQL and the servers that read its dialect.
pub(crate) fn is_pg(d: DialectId) -> bool {
    matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}
