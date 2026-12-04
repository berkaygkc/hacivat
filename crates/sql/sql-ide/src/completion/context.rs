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
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, KeywordId, keyword_lookup};
use sql_ident::key::IdentCtx;
use sql_lexer::{LexState, TokenKind};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::visible::{Visible, visible_at};
use sql_resolve::{
    CatalogLookup, LevelId, NamePart, NoCatalog, ScopeTree, StmtContext, build_scopes,
};
use sql_sema::{Analysis, Cancelled, FileId, SegmentKind};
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
    // ## m5-t33a-fr1
    /// A role name (`SET ROLE`, `GRANT … TO`): the catalog view has no role list, so the
    /// answer is incomplete.
    RoleName,
    /// A name of an object the catalog view has no list of (an index, a sequence, a routine to
    /// drop, a variable): the answer is incomplete.
    ObjectName,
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
    /// operand, `right` the joined one), minus `listed`; `unknown`: an operand is not a catalog
    /// relation (a derived table, a function), so the list is incomplete.
    Using {
        left: Vec<Vec<NamePart>>,
        right: Vec<NamePart>,
        listed: Vec<NamePart>,
        unknown: bool,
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
    // ## m5-t33a-fr2
    /// The alias needs `AS` (SQLite's `UPDATE`/`DELETE` targets: `qualified-table-name` reads
    /// `AS alias` only).
    pub alias_as: bool,
    /// Inside an enum-label string: whether a backslash escapes there (`Some(true)`:
    /// PostgreSQL `E'…'` or `standard_conforming_strings` off; `Some(false)`: it does not;
    /// `None`: not known, MySQL/MariaDB without the session's `NO_BACKSLASH_ESCAPES`).
    pub string_backslash: Option<bool>,
    /// The enum labels position: the column the string is compared with (document range of
    /// its name).
    pub enum_column: Option<TextRange>,
    /// A FROM item (or `LATERAL`): functions offered are the set-returning ones.
    pub set_returning: bool,
    // ## m5-t33a-fr1
    /// The enum labels position of an assignment: the target relation and its column
    /// (`UPDATE t SET c = '┃'`, `INSERT INTO t (c) VALUES ('┃')`).
    pub enum_target: Option<(Vec<NamePart>, EnumTarget)>,
    /// The marker sits in a statement the grammar does not read yet (an unknown statement):
    /// whatever is offered, the answer is incomplete.
    pub unmodelled: bool,
}

/// Which column of the target an assigned string goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnumTarget {
    Name(NamePart),
    /// The column at this position (`INSERT INTO t VALUES (…)`, no column list).
    Ordinal(usize),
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
    /// The column names the statement's select lists already write (last parts), outside the
    /// marker (the `+5` of SQL-COMPL-05 step 3 is for a column not yet in the select list).
    pub mentioned_columns: Vec<NamePart>,
    // ## m5-t33b
    /// The scopes `visible` was read from and the position it was read at: an inserted column
    /// is re-resolved there (SQL-COMPL-04 step 4).
    pub scopes: ScopeTree,
    pub scope_at: TextRange,
    /// How accepted items are written (the request's settings; `completions` sets it).
    pub insertion: super::insert::InsertConfig,
    /// Per request: how many schemas of the suggestion scope hold each relation name (built on
    /// first use by `insert`, SQL-COMPL-04 step 2's "exists in more than one schema").
    pub(crate) name_schemas: std::cell::OnceCell<super::insert::NameSchemas>,
    // ## m5-t33b-fr1
    /// The qualifiers written in the statement (query block) that owns the marker, nested
    /// subqueries included (`users` of `WHERE users.name = 'x'`): an alias for an inserted
    /// relation of that name would rebind them.
    pub owner_qualifiers: Vec<NamePart>,
    /// The case of the last keyword written before the marker (`Some(true)`: lower case), for
    /// keywords inside an inserted text (`AS`, `OVER`) under `KeywordCase::AsTyped`.
    pub keywords_lower: Option<bool>,
    // ## m5-t34
    /// The marker token of the reparse (its tree: the statement as completion reads it), for
    /// the JOIN/ON inference and `count(`; `None` inside a string or where it was not found.
    pub marker: Option<SyntaxToken>,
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
    let Some((dialect, flavor)) = a.dialect(file)? else {
        return Ok(None);
    };
    if at > TextSize::of(&*text) || !text.is_char_boundary(usize::from(at)) {
        return Ok(None);
    }
    let Some(region) = region_at(a, file, &text, at, &dialect, flavor)? else {
        return Ok(None);
    };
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
    let lexed =
        sql_lexer::lex_with_client(wtext, profile, dialect.modes, &LexState::Initial, flavor);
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
            // Inside a number (the caret at its end is the part check's below), a bit or hex
            // string (`X'…'`, `B'…'`), or a psql `:'var'`: nothing to complete.
            TokenKind::Number
            | TokenKind::BitString
            | TokenKind::HexString
            | TokenKind::ClientVar => return Ok(None),
            _ => {}
        }
    }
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

    if let Some(sr) = in_string {
        return Ok(
            enum_label_context(a, file, &text, &dialect, stmt, sr + window.start(), at)?.map(
                |ctx| Detected {
                    ctx,
                    dialect,
                    view,
                    stmt_ctx,
                    visible: None,
                    mentioned: Vec::new(),
                    aliases_in_use: Vec::new(),
                    mentioned_columns: Vec::new(),
                    scopes: ScopeTree::default(),
                    scope_at: TextRange::empty(at),
                    insertion: Default::default(),
                    name_schemas: Default::default(),
                    owner_qualifiers: Vec::new(),
                    keywords_lower: None,
                    marker: None,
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
    let stmt_text = &*exec_comments_opened(stmt_text, wtext, &lexed, pstart, &dialect);
    let mut marked = String::with_capacity(stmt_text.len() + MARKER.len() + 1);
    marked.push_str(&stmt_text[..usize::from(pstart)]);
    marked.push_str(MARKER);
    let rest = usize::from(pend).min(stmt_text.len());
    marked.push_str(&stmt_text[rest..]);
    let marker_at = pstart;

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
        alias_as: false,
        string_backslash: None,
        enum_column: None,
        set_returning: false,
        enum_target: None,
        unmodelled: false,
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
    ctx.unmodelled = marker_tok.as_ref().is_none_or(|t| {
        t.parent_ancestors()
            .any(|n| n.kind() == SyntaxKind::UNKNOWN_STMT)
    });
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
        scopes,
        scope_at,
        insertion: Default::default(),
        name_schemas: Default::default(),
        owner_qualifiers: owner_qualifiers(marker_tok.as_ref()),
        keywords_lower: keywords_lower(&root, marker_at),
        marker: marker_tok,
    }))
}

// ## m5-t33b-fr1

/// The qualifiers (every part but the last of a name path outside a FROM item) written in the
/// statement or query block that owns the marker, nested subqueries included.
fn owner_qualifiers(marker: Option<&SyntaxToken>) -> Vec<NamePart> {
    let Some(owner) = marker.and_then(|t| {
        t.parent_ancestors().find(|n| {
            matches!(
                n.kind(),
                SyntaxKind::SELECT_STMT
                    | SyntaxKind::UPDATE_STMT
                    | SyntaxKind::DELETE_STMT
                    | SyntaxKind::INSERT_STMT
                    | SyntaxKind::MERGE_STMT
            )
        })
    }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for qn in owner
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::QUALIFIED_NAME)
    {
        if qn
            .parent()
            .is_some_and(|p| p.kind() == SyntaxKind::TABLE_REF)
        {
            continue;
        }
        let mut parts = path_of(&qn);
        if parts.pop().is_none() {
            continue;
        }
        out.extend(parts.into_iter().filter(|p| !p.text.contains(MARKER)));
    }
    out
}

/// The case of the last keyword (a word the parser kept as a word) before `at`: `Some(true)`
/// when it is all lower case.
fn keywords_lower(root: &SyntaxNode, at: TextSize) -> Option<bool> {
    root.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .take_while(|t| t.text_range().end() <= at)
        .filter(|t| t.kind() == SyntaxKind::WORD)
        .last()
        .map(|t| {
            let s = t.text();
            s.bytes().any(|b| b.is_ascii_lowercase()) && !s.bytes().any(|b| b.is_ascii_uppercase())
        })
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
/// The split places the caret (fix round 1, I2): inside `COPY` data or a client command
/// nothing (`None`); inside a statement's strict range that statement; otherwise the gap after
/// the last statement, terminator, data block or client command before the caret is lexed (a
/// caret in a comment there is nowhere), and the previous statement owns it only when nothing
/// ended it and no line break (outside comments) lies between (SQL-COMPL-01 step 1's "same
/// line"); else a new statement starts at that gap.
fn region_at(
    a: &Analysis,
    file: FileId,
    text: &str,
    at: TextSize,
    d: &DialectCtx,
    client: ClientFlavor,
) -> Result<Option<Region>, Cancelled> {
    let segments = a.segments(file)?;
    if segments.iter().any(|s| {
        matches!(s.kind, SegmentKind::CopyData | SegmentKind::Client)
            && s.range.start() <= at
            && at <= s.range.end()
    }) {
        return Ok(None);
    }
    let ranges = a.statement_ranges(file)?;
    let i = ranges.partition_point(|r| r.end() < at);
    if let Some(r) = ranges.get(i)
        && r.contains_inclusive(at)
    {
        return Ok(Some(Region::Stmt(i as u32, *r)));
    }
    let prev = i.checked_sub(1).map(|j| (j as u32, ranges[j]));
    let mut start = prev.map_or(TextSize::from(0), |(_, r)| r.end());
    let mut ended = false;
    for s in &segments {
        if s.range.end() <= at && s.range.end() > start {
            start = s.range.end();
            ended = true;
        }
    }
    let Ok(profile) = sql_dialect::lex_profile(d) else {
        return Ok(None);
    };
    let gap = TextRange::new(start, line_end(text, at).max(start));
    let lexed =
        sql_lexer::lex_with_client(&text[gap], profile, d.modes, &LexState::Initial, client);
    let rel = at - start;
    let mut line_break = false;
    for t in 0..lexed.len() {
        let r = lexed.range(t);
        if r.start() >= rel {
            break;
        }
        let kind = lexed.kind(t);
        let open_end = lexed.flags(t).contains(sql_lexer::TokenFlags::UNTERMINATED)
            || kind == TokenKind::LineComment;
        let inside = rel < r.end() || (rel == r.end() && open_end);
        match kind {
            TokenKind::LineComment
            | TokenKind::BlockComment
            | TokenKind::HintComment
            | TokenKind::ExecutableComment
            | TokenKind::InlineData
                if inside =>
            {
                return Ok(None);
            }
            TokenKind::Newline => line_break = true,
            _ => {}
        }
    }
    Ok(Some(match prev {
        Some((j, r)) if !ended && !line_break => Region::Stmt(j, r),
        _ => Region::New(TextRange::new(start, at)),
    }))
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
        let space = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r');
        while p > 0 && space(bytes[p - 1]) {
            p -= 1;
        }
        if p == 0 || bytes[p - 1] != b'.' {
            break;
        }
        p -= 1;
        while p > 0 && space(bytes[p - 1]) {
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

pub(crate) fn path_of(qn: &SyntaxNode) -> Vec<NamePart> {
    qn.children()
        .filter(|n| matches!(n.kind(), SyntaxKind::NAME_REF | SyntaxKind::NAME))
        .filter_map(|n| n.first_token())
        .map(|t| token_part(&t))
        .collect()
}

pub(crate) fn token_part(t: &SyntaxToken) -> NamePart {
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

// ## m5-t38-fr2 (N3, N4)
/// A SELECT's `INTO` position: PostgreSQL names a table it creates (a new name, and its
/// keywords); MySQL/MariaDB take `OUTFILE`, `DUMPFILE` or variables: keywords only.
fn set_into_roles(ctx: &mut CompletionContext, d: &DialectCtx) {
    // Keyword first: a `NewName` primary role offers keywords only once something is typed.
    if is_pg(d.id) {
        set_roles(ctx, &[Role::Keyword, Role::NewName]);
    } else {
        set_roles(ctx, &[Role::Keyword]);
    }
}

/// A statement node (the ancestor walk of `classify` stops there).
fn is_statement(k: SyntaxKind) -> bool {
    matches!(
        k,
        SyntaxKind::SELECT_STMT
            | SyntaxKind::INSERT_STMT
            | SyntaxKind::UPDATE_STMT
            | SyntaxKind::DELETE_STMT
            | SyntaxKind::MERGE_STMT
    )
}

/// The roles and clause from the marker's ancestors (step 5, step 6).
fn classify(ctx: &mut CompletionContext, tok: &SyntaxToken, d: &DialectCtx) {
    let Some(parent) = tok.parent() else {
        return;
    };
    ctx.clause = clause_of(tok);
    let qualified = !ctx.qualifier.is_empty();
    match tok.kind() {
        SyntaxKind::SYSTEM_VAR => {
            set_roles(ctx, &[Role::Setting]);
            return;
        }
        // A psql `:var`, a MySQL `@var`, a parameter: variables completion has no list of
        // (and no keyword belongs inside one).
        SyntaxKind::NAMED_PARAM
        | SyntaxKind::USER_VAR
        | SyntaxKind::CLIENT_VAR
        | SyntaxKind::POSITIONAL_PARAM
        | SyntaxKind::QUESTION_PARAM => {
            set_roles(ctx, &[Role::ObjectName]);
            return;
        }
        _ => {}
    }
    // ## m5-t38-fr2 (N3, N4): inside a SELECT's `INTO` clause.
    if tok
        .parent_ancestors()
        .take_while(|n| !is_statement(n.kind()))
        .any(|n| n.kind() == SyntaxKind::INTO_CLAUSE)
    {
        set_into_roles(ctx, d);
        return;
    }
    match parent.kind() {
        SyntaxKind::NAME_REF => {
            let Some(up) = parent.parent() else { return };
            match up.kind() {
                SyntaxKind::QUALIFIED_NAME => name_ref_role(ctx, &up, d, qualified),
                SyntaxKind::COLUMN_LIST => column_list_role(ctx, &up),
                // MySQL `@@session.┃`, `@@global.┃`.
                SyntaxKind::VAR_EXPR => set_roles(ctx, &[Role::Setting]),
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
                // `GRANT … TO ┃`, `REVOKE … FROM ┃`: a role (no catalog list).
                SyntaxKind::GRANTEE => set_roles(ctx, &[Role::RoleName]),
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
            } else if prev_word_is(tok, "ROLE") || prev_word_is(tok, "AUTHORIZATION") {
                // `SET ROLE ┃`, `SET SESSION AUTHORIZATION ┃`.
                set_roles(ctx, &[Role::RoleName, Role::Keyword]);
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
            ctx.alias_as = d.id == DialectId::Sqlite
                && matches!(dml, Some(SyntaxKind::DELETE_STMT | SyntaxKind::UPDATE_STMT));
            // ## m5-t33b-fr1: an item that already has an alias (`FROM use┃ u`) takes no other.
            let aliased = owner.children().any(|c| c.kind() == SyntaxKind::ALIAS);
            ctx.takes_alias = !aliased
                && (from_item
                    || match dml {
                        Some(SyntaxKind::UPDATE_STMT) => !matches!(d.id, DialectId::Generic),
                        // MySQL reads a single-table DELETE alias from 8.0.16; MariaDB's grammar
                        // is not pinned here, so it gets none.
                        Some(SyntaxKind::DELETE_STMT) => {
                            is_pg(d.id)
                                || d.id == DialectId::Sqlite
                                || (d.id == DialectId::MySql
                                    && d.version.is_some_and(|v| {
                                        v >= sql_dialect::ServerVersion::new(8, 0, 16)
                                    }))
                        }
                        _ => false,
                    });
            ctx.set_returning = from_item;
            match (from_item, qualified) {
                (true, false) => set_roles(
                    ctx,
                    &[Role::Relation, Role::Schema, Role::Function, Role::Keyword],
                ),
                (true, true) => set_roles(ctx, &[Role::Relation, Role::Function]),
                _ => set_roles(ctx, rel_roles),
            }
        }
        SyntaxKind::COLUMN_REF => {
            if qualified {
                // `t.┃` (an item's columns) or `schema.┃` (its routines).
                set_roles(ctx, &[Role::Column, Role::Function]);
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
                // Indexes, sequences, routines, triggers, …: no catalog list (incomplete).
                _ => set_roles(ctx, &[Role::ObjectName]),
            }
        }
        // ## m5-t38-fr1 (named line; the review's probe C): PostgreSQL's `SELECT … INTO t`
        // creates `t`: a new name, never an existing table offered to overwrite. ## m5-t38-fr2
        // (N4): its keywords (`TEMP`, `UNLOGGED`, `TABLE`) stay.
        SyntaxKind::INTO_TABLE => set_into_roles(ctx, d),
        // The name a definition creates (fix round 1, I3): a new name, nothing offered.
        SyntaxKind::CREATE_TABLE_STMT
        | SyntaxKind::CREATE_VIEW_STMT
        | SyntaxKind::CREATE_FUNCTION_STMT
        | SyntaxKind::CREATE_PROCEDURE_STMT
        | SyntaxKind::CREATE_SEQUENCE_STMT
        | SyntaxKind::CREATE_TYPE_STMT
        | SyntaxKind::CREATE_DOMAIN_STMT
        | SyntaxKind::CREATE_TRIGGER_STMT
        | SyntaxKind::CREATE_POLICY_STMT
        | SyntaxKind::CREATE_EVENT_STMT
        | SyntaxKind::CREATE_VIRTUAL_TABLE_STMT
        | SyntaxKind::CREATE_EXTENSION_STMT
        | SyntaxKind::CREATE_SCHEMA_STMT
        | SyntaxKind::CREATE_USER_STMT
        | SyntaxKind::CREATE_ROLE_STMT => {
            let first = owner
                .children()
                .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME);
            if first.as_ref() == Some(qn) {
                set_roles(ctx, &[Role::NewName]);
            } else if matches!(
                owner.kind(),
                SyntaxKind::CREATE_TRIGGER_STMT | SyntaxKind::CREATE_POLICY_STMT
            ) {
                // `CREATE TRIGGER t … ON ┃`, `CREATE POLICY p ON ┃`.
                set_roles(ctx, rel_roles);
            } else {
                set_roles(ctx, &[Role::ObjectName]);
            }
        }
        // `REFERENCES ┃`.
        SyntaxKind::REFERENCES_CONSTRAINT | SyntaxKind::FOREIGN_KEY_CLAUSE => {
            set_roles(ctx, rel_roles);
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
            // Each operand's catalog relations, through nested joins and parentheses only (a
            // derived table's inner relations are not its columns); anything else makes the
            // answer incomplete (fix round 1, I4).
            let mut unknown = false;
            let mut left_refs = Vec::new();
            operand_relations(left, &mut left_refs, &mut unknown);
            let mut right_refs = Vec::new();
            operand_relations(right, &mut right_refs, &mut unknown);
            let right = match right_refs.as_slice() {
                [one] => one.clone(),
                _ => {
                    unknown = true;
                    Vec::new()
                }
            };
            ctx.columns = ColumnSource::Using {
                left: left_refs,
                right,
                listed,
                unknown,
            };
            ctx.clause = Clause::Join;
            set_roles(ctx, &[Role::Column]);
        }
        _ => set_roles(ctx, &[Role::NewName]),
    }
}

/// The catalog relations a join operand is made of: a `TABLE_REF`'s path, the operands of a
/// nested join or a parenthesised one; any other item (a derived table, a function, `LATERAL`)
/// sets `unknown`.
fn operand_relations(n: &SyntaxNode, out: &mut Vec<Vec<NamePart>>, unknown: &mut bool) {
    match n.kind() {
        SyntaxKind::TABLE_REF => match n
            .children()
            .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
        {
            Some(q) => out.push(path_of(&q)),
            None => *unknown = true,
        },
        SyntaxKind::JOIN_EXPR | SyntaxKind::PAREN_FROM_ITEM => {
            for c in n.children() {
                if !matches!(
                    c.kind(),
                    SyntaxKind::JOIN_TYPE
                        | SyntaxKind::USING_CONSTRAINT
                        | SyntaxKind::ON_CONSTRAINT
                        | SyntaxKind::ALIAS
                ) {
                    operand_relations(&c, out, unknown);
                }
            }
        }
        _ => *unknown = true,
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
    // `CREATE [OR REPLACE] <kind> ┃` in a statement the grammar does not read: a new name.
    let n = words.len();
    let after_create = (n >= 2 && kw(words[n - 2]) == Some("CREATE"))
        || (n >= 4 && kw(words[n - 2]) == Some("REPLACE") && kw(words[n - 4]) == Some("CREATE"));
    if after_create {
        set_roles(ctx, &[Role::NewName]);
        return;
    }
    // ## m5-t38-fr2 (N3, N4): `SELECT … INTO ┃` (a SELECT's INTO, no INSERT, REPLACE or MERGE
    // before it) never lists existing tables: PostgreSQL creates the table it names (a new
    // name, and `TEMP`/`UNLOGGED`/`TABLE`), MySQL/MariaDB write variables or a file.
    let select_into = last_kw == Some("INTO")
        && words.iter().any(|w| kw(w) == Some("SELECT"))
        && !words
            .iter()
            .any(|w| matches!(kw(w), Some("INSERT" | "REPLACE" | "MERGE")));
    if select_into {
        set_into_roles(ctx, d);
        return;
    }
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
        // `FROM t, LATERAL ge┃`: a set-returning function (or a subquery's `(`).
        Some("LATERAL") => {
            ctx.clause = Clause::From;
            ctx.set_returning = true;
            set_roles(ctx, &[Role::Function, Role::Keyword]);
        }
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
            // ## m5-t33b: a select list's columns only (QUAL-04: `id` in `ON` is not "in the
            // select list").
            SyntaxKind::COLUMN_REF
                if n.ancestors().any(|a| a.kind() == SyntaxKind::TARGET_LIST) =>
            {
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
    let target = assignment_target(&lit);
    let cmp = lit.parent().and_then(|p| match p.kind() {
        SyntaxKind::BIN_EXPR => Some(p),
        SyntaxKind::IN_EXPR => Some(p),
        _ => p.parent().filter(|g| g.kind() == SyntaxKind::IN_EXPR),
    });
    let cmp = match (cmp, &target) {
        (Some(c), _) => c,
        // `SET c = '…'` / `VALUES ('…')`: the column the string is assigned to.
        (None, Some(_)) => lit.clone(),
        (None, None) => return Ok(None),
    };
    if cmp.kind() == SyntaxKind::BIN_EXPR {
        let op = cmp
            .children()
            .find(|c| c.kind() == SyntaxKind::BIN_OP)
            .map(|o| o.text().to_string());
        if !matches!(op.as_deref(), Some("=" | "<>" | "!=")) {
            return Ok(None);
        }
    }
    let col_range = match cmp.children().find(|c| c.kind() == SyntaxKind::COLUMN_REF) {
        Some(col) => Some(col.text_range() + srange.start()),
        None if target.is_some() => None,
        None => return Ok(None),
    };
    // The string's own quote (`'…'`, MySQL's `"…"`), after any prefix (`E`, `N`, `_utf8mb4`).
    let stext = &text[string];
    let Some((qpos, q)) = stext.char_indices().find(|&(_, c)| c == '\'' || c == '"') else {
        return Ok(None);
    };
    let open = string.start() + TextSize::from(qpos as u32 + 1);
    if at < open {
        return Ok(None);
    }
    // Whether a backslash escapes in this string (fix round 2): PostgreSQL `E'…'`, or a plain
    // string with `standard_conforming_strings` off; MySQL/MariaDB by the session's mode, which
    // is not known here (the lexer read the string with the profile's default, so a `\` is
    // read as an escape when scanning, and the insertion refuses what it cannot spell).
    let string_backslash = match d.id {
        _ if is_pg(d.id) => {
            Some(stext[..qpos].eq_ignore_ascii_case("e") || !d.modes.standard_conforming_strings)
        }
        DialectId::MySql | DialectId::MariaDb => None,
        _ => Some(false),
    };
    let escapes = string_backslash != Some(false);
    // The label typed so far (unescaped), and the closing quote (a doubled or escaped quote is
    // part of the text).
    let body = &text[usize::from(open)..usize::from(string.end())];
    let mut close = string.end();
    let mut prefix = String::new();
    let mut chars = body.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let pos = open + TextSize::from(i as u32);
        let unescaped = if escapes && c == '\\' {
            chars.next().map(|(_, n)| n)
        } else if c == q {
            if chars.peek().is_some_and(|&(_, n)| n == q) {
                chars.next();
                Some(q)
            } else {
                close = pos;
                break;
            }
        } else {
            Some(c)
        };
        if pos < at
            && let Some(u) = unescaped
        {
            prefix.push(u);
        }
    }
    let prefix: Arc<str> = Arc::from(prefix);
    Ok(Some(CompletionContext {
        role: Role::EnumLabel,
        roles: SmallVec::from_slice(&[Role::EnumLabel]),
        clause: Clause::Where,
        qualifier: Vec::new(),
        replace_range: TextRange::new(open, close),
        prefix,
        quote: Some(q),
        scope: None,
        stmt,
        keywords: Vec::new(),
        statement_start: false,
        columns: ColumnSource::Scope,
        alias_for: None,
        join_operand: false,
        takes_alias: false,
        alias_as: false,
        string_backslash,
        enum_column: col_range,
        set_returning: false,
        enum_target: if col_range.is_some() { None } else { target },
        unmodelled: false,
    }))
}

/// The column a string literal is assigned to: `UPDATE t SET c = '…'` (the update target's
/// `c`), `INSERT INTO t (a, c) VALUES (…, '…')` (by the column list, else by position).
fn assignment_target(lit: &SyntaxNode) -> Option<(Vec<NamePart>, EnumTarget)> {
    let parent = lit.parent()?;
    match parent.kind() {
        SyntaxKind::SET_ITEM => {
            let col = parent
                .children()
                .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                .and_then(|q| path_of(&q).pop())?;
            Some((update_target(&parent)?, EnumTarget::Name(col)))
        }
        SyntaxKind::VALUES_ROW => {
            let idx = parent.children().position(|c| c == *lit)?;
            let insert = parent
                .ancestors()
                .find(|n| n.kind() == SyntaxKind::INSERT_STMT)?;
            let table = insert
                .children()
                .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)
                .map(|q| path_of(&q))?;
            match insert
                .children()
                .find(|c| c.kind() == SyntaxKind::COLUMN_LIST)
            {
                Some(list) => {
                    let col = list
                        .children()
                        .filter(|n| n.kind() == SyntaxKind::NAME_REF)
                        .nth(idx)
                        .and_then(|n| n.first_token())
                        .map(|t| token_part(&t))?;
                    Some((table, EnumTarget::Name(col)))
                }
                None => Some((table, EnumTarget::Ordinal(idx))),
            }
        }
        _ => None,
    }
}

/// PostgreSQL and the servers that read its dialect.
pub(crate) fn is_pg(d: DialectId) -> bool {
    matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}

/// The statement text with the MySQL/MariaDB executable comments before the part read as the
/// server reads them (fix round 1): one that runs (or whose gate is unknown) keeps its body and
/// loses its opener and `*/`; one that does not run becomes spaces. Byte offsets are kept (the
/// opener and closer are ASCII), so the marker lands where the caret is. `lexed` is the
/// window's lexing, which starts where `stmt` does.
fn exec_comments_opened<'t>(
    stmt: &'t str,
    wtext: &str,
    lexed: &sql_lexer::Lexed,
    before: TextSize,
    d: &DialectCtx,
) -> std::borrow::Cow<'t, str> {
    let mut out: Option<Vec<u8>> = None;
    for i in 0..lexed.len() {
        let r = lexed.range(i);
        if r.end() > before || usize::from(r.end()) > stmt.len() {
            break;
        }
        let Some(c) = sql_lexer::exec_comment(wtext, lexed, i) else {
            continue;
        };
        let bytes = out.get_or_insert_with(|| stmt.as_bytes().to_vec());
        let blank = |b: &mut Vec<u8>, from: TextSize, to: TextSize| {
            for x in &mut b[usize::from(from)..usize::from(to)] {
                *x = b' ';
            }
        };
        match sql_lexer::exec_comment_gate(wtext, lexed, i, d) {
            sql_lexer::GateStatus::Inactive => blank(bytes, r.start(), r.end()),
            _ => {
                blank(bytes, c.opener.start(), c.opener.end());
                blank(bytes, c.body.end(), r.end());
            }
        }
    }
    match out {
        // Only ASCII bytes were replaced by spaces, at character boundaries.
        Some(b) => {
            std::borrow::Cow::Owned(String::from_utf8(b).unwrap_or_else(|_| stmt.to_owned()))
        }
        None => std::borrow::Cow::Borrowed(stmt),
    }
}
