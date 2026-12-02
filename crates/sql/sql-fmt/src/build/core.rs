//! The builder core (SQL-FMT-01 steps 3-4; Task 30): elements and gaps, token emission and the
//! layouts the PostgreSQL and MySQL/MariaDB grammars share (their trees share the core node
//! kinds). Dialect rules are in `pg.rs` and `mysql.rs`.
//!
//! **Elements and gaps.** A node is laid out as its elements (child nodes and code tokens, see
//! `comments`); between two elements the builder asks for a separator ([`Sep`]) and
//! [`Builder::gap`] emits the comments of that gap around it. `Sep::Auto` is the token-pair
//! spacing: glued (`f(`, `a.b`, `x::int`, before `,` and `)`) or one space.
//!
//! **Layouts** (alg/13 SQL-FMT-01 step 3): a statement is a group of clause lines; a clause is
//! its keywords and its body, indented below them when the clause does not fit on one line
//! (always, under [`ClauseBreak::Always`]); a select list (and an `UPDATE`'s `SET` list) with
//! more than one item puts each item on its own line when the statement breaks; `AND`/`OR`
//! chains break before (or after) the operator; a parenthesised list or subquery is
//! `( Indent(SoftLine …) SoftLine )`; each `JOIN` starts its own line with `ON` indented below
//! it; `CASE` puts each `WHEN` on its own line when it breaks; an `IN` list fills its lines;
//! set operators stand on their own lines; `INSERT … VALUES` with two or more rows is a matrix
//! (`align.rs`). Every other node keeps its tokens on one line (spaced by `Sep::Auto`), a list
//! of it breaking at its commas; runs of `IDENT` tokens that are not names (opaque clauses:
//! MySQL `PARTITION BY …`, admin arguments, `SHOW` words) are emitted verbatim.
//!
//! **Keyword case** (step 4): a `WORD` token (the parser's keyword; a word it read as a name is
//! an `IDENT`) is re-cased only where `verify::check` allows its case to change (computed from
//! the same lexer reading), so a re-cased statement never fails verification for case alone:
//! in MySQL and MariaDB only reserved words not next to a `.` (non-reserved keywords such as
//! `SHOW STATUS`'s stay as typed).

use std::collections::HashSet;

use sql_dialect::{DialectCtx, DialectId};
use sql_lexer::TokenKind;
use sql_syntax::{NodeOrToken, SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken};
use sql_text::TextSize;

use crate::comments::{self, Cmt};
use crate::doc::{Doc, DocId, GroupId};
use crate::options::{ClauseBreak, CommaStyle, FormatOptions, KeywordCase, LogicalOperatorStyle};
use crate::token_case::reserved_for_case;
use crate::verify::{is_pg, is_trivia, lex_for};

/// A statement text that does not lex cleanly in the dialect: nothing to build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unlexable;

/// A separator between two elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sep {
    /// The token pair's spacing ([`Builder::auto`]).
    Auto,
    Glue,
    Space,
    Line,
    SoftLine,
    HardLine,
}

/// One element of a node: a child node or a code token, with the comments of the gap before it.
#[derive(Debug, Clone)]
pub(crate) struct El {
    pub el: SyntaxElement,
    /// Its first and last code tokens.
    pub first: SyntaxToken,
    pub last: SyntaxToken,
    /// The comments between the element before and it (empty for a node's first element: they
    /// belong to the parent's gap).
    pub before: Vec<Cmt>,
}

impl El {
    pub fn kind(&self) -> K {
        self.el.kind()
    }

    pub fn node(&self) -> Option<&SyntaxNode> {
        self.el.as_node()
    }

    pub fn is_token(&self) -> bool {
        self.el.as_token().is_some()
    }

    /// Whether it is a token of kind `k`.
    pub fn is_tok(&self, k: K) -> bool {
        self.is_token() && self.kind() == k
    }

    /// Whether it is the keyword `word` (a `WORD` token, ASCII case ignored).
    pub fn is_word(&self, word: &str) -> bool {
        self.is_tok(K::WORD) && self.first.text().eq_ignore_ascii_case(word)
    }
}

/// The first and last code tokens of `n` (none for a node of trivia alone).
pub(crate) fn code_bounds(n: &SyntaxNode) -> Option<(SyntaxToken, SyntaxToken)> {
    let range = n.text_range();
    let inside = |t: &SyntaxToken| range.contains_range(t.text_range());
    let mut first = n.first_token();
    while let Some(t) = first.clone() {
        if !inside(&t) {
            return None;
        }
        if !t.kind().is_trivia() {
            break;
        }
        first = t.next_token();
    }
    let mut last = n.last_token();
    while let Some(t) = last.clone() {
        if !inside(&t) {
            return None;
        }
        if !t.kind().is_trivia() {
            break;
        }
        last = t.prev_token();
    }
    Some((first?, last?))
}

/// The elements of `n`, each with the comments of the gap before it.
pub(crate) fn elems(n: &SyntaxNode) -> Vec<El> {
    let mut out: Vec<El> = Vec::new();
    for c in n.children_with_tokens() {
        let (first, last) = match &c {
            NodeOrToken::Token(t) if t.kind().is_trivia() => continue,
            NodeOrToken::Token(t) => (t.clone(), t.clone()),
            NodeOrToken::Node(m) => match code_bounds(m) {
                Some(b) => b,
                None => continue,
            },
        };
        let before = match out.last() {
            Some(p) => comments::between(Some(&p.last), &first),
            None => Vec::new(),
        };
        out.push(El {
            el: c,
            first,
            last,
            before,
        });
    }
    out
}

/// Whether nothing (no trivia) lay between `t` and the token before it.
pub(crate) fn glued_originally(t: &SyntaxToken) -> bool {
    t.prev_token().is_some_and(|p| !p.kind().is_trivia())
}

/// Whether `t` lexes as a word (a keyword or an unquoted name), for MySQL's call rule.
pub(crate) fn is_word_token(t: &SyntaxToken) -> bool {
    matches!(t.kind(), K::WORD | K::IDENT)
        && t.text()
            .chars()
            .next()
            .is_some_and(|c| !matches!(c, '"' | '`' | '[' | '\''))
}

/// The statement-shaped node kinds whose child clauses start lines (a query inside them too).
pub(crate) const LINE_CLAUSES: &[K] = &[
    K::WITH_CLAUSE,
    K::SELECT_STMT,
    K::VALUES_STMT,
    K::TABLE_STMT,
    K::DEFAULT_VALUES,
    K::INSERT_SET_LIST,
    K::ON_CONFLICT_CLAUSE,
    K::ON_DUPLICATE_KEY_CLAUSE,
    K::RETURNING_CLAUSE,
    K::FROM_CLAUSE,
    K::WHERE_CLAUSE,
    K::WHERE_CURRENT_OF,
    K::GROUP_BY_CLAUSE,
    K::HAVING_CLAUSE,
    K::WINDOW_CLAUSE,
    K::ORDER_BY_CLAUSE,
    K::LIMIT_CLAUSE,
    K::OFFSET_CLAUSE,
    K::FETCH_CLAUSE,
    K::LOCKING_CLAUSE,
    K::INTO_CLAUSE,
    K::DELETE_USING,
    K::MERGE_WHEN,
];

/// Clause nodes laid out as keywords and an indented body.
const BODY_CLAUSES: &[K] = &[
    K::WHERE_CLAUSE,
    K::GROUP_BY_CLAUSE,
    K::HAVING_CLAUSE,
    K::WINDOW_CLAUSE,
    K::ORDER_BY_CLAUSE,
    K::LIMIT_CLAUSE,
    K::OFFSET_CLAUSE,
    K::FETCH_CLAUSE,
    K::RETURNING_CLAUSE,
    K::ON_DUPLICATE_KEY_CLAUSE,
    K::INSERT_SET_LIST,
    K::DELETE_USING,
    K::INTO_CLAUSE,
];

/// The nodes whose clauses are statement clauses (each on its own line when the statement
/// breaks; [`ClauseBreak::Always`] applies to them).
const STATEMENT_PARENTS: &[K] = &[
    K::SELECT_STMT,
    K::SELECT_CORE,
    K::INSERT_STMT,
    K::UPDATE_STMT,
    K::DELETE_STMT,
    K::MERGE_STMT,
    K::VALUES_STMT,
];

/// The builder of one statement's doc.
pub(crate) struct Builder<'a> {
    pub doc: Doc,
    pub ctx: &'a DialectCtx,
    pub opts: &'a FormatOptions,
    /// The statement text (token offsets are into it).
    src: &'a str,
    /// Offsets of the words whose ASCII case may change (`verify::check`'s rule).
    recase: HashSet<TextSize>,
    /// Comments emitted (each exactly once), for the unplaceable check.
    pub emitted: usize,
    /// MySQL, MariaDB (and an unknown server): the MySQL spacing rules apply.
    pub mysql: bool,
    /// The group ids of the statements being built, innermost last (alignment follows them).
    pub stmt_groups: Vec<GroupId>,
}

impl<'a> Builder<'a> {
    pub fn new(
        src: &'a str,
        ctx: &'a DialectCtx,
        opts: &'a FormatOptions,
    ) -> Result<Self, Unlexable> {
        let lexed = lex_for(src, ctx).map_err(|_| Unlexable)?;
        if !lexed.errors().is_empty() {
            return Err(Unlexable);
        }
        let code: Vec<usize> = (0..lexed.len())
            .filter(|&i| !is_trivia(&lexed, i))
            .collect();
        let mut recase = HashSet::new();
        for (ci, &i) in code.iter().enumerate() {
            if lexed.kind(i) != TokenKind::Word || lexed.keyword(i).is_none() {
                continue;
            }
            let r = lexed.range(i);
            let word = &src[usize::from(r.start())..usize::from(r.end())];
            let ok = if is_pg(ctx.id) {
                true
            } else {
                let dot = |j: Option<usize>| {
                    j.and_then(|j| code.get(j))
                        .is_some_and(|&k| lexed.kind(k) == TokenKind::Dot)
                };
                reserved_for_case(ctx, word) && !dot(ci.checked_sub(1)) && !dot(Some(ci + 1))
            };
            if ok {
                recase.insert(r.start());
            }
        }
        Ok(Builder {
            doc: Doc::new(),
            ctx,
            opts,
            src,
            recase,
            emitted: 0,
            mysql: matches!(
                ctx.id,
                DialectId::MySql | DialectId::MariaDb | DialectId::Generic
            ),
            stmt_groups: Vec::new(),
        })
    }

    // ---------------------------------------------------------------------------------------
    // Small docs

    pub fn empty(&mut self) -> DocId {
        self.doc.concat([])
    }

    fn sep_doc(&mut self, sep: Sep) -> DocId {
        match sep {
            Sep::Auto | Sep::Glue => self.empty(),
            Sep::Space => self.doc.space(),
            Sep::Line => self.doc.line(),
            Sep::SoftLine => self.doc.soft_line(),
            Sep::HardLine => self.doc.hard_line(),
        }
    }

    /// The separator before a clause body: a line break if the clause does not fit, or always.
    pub fn body_sep(&self) -> Sep {
        match self.opts.clause_break {
            ClauseBreak::Fit => Sep::Line,
            ClauseBreak::Always => Sep::HardLine,
        }
    }

    /// A statement group: `contents` flat if it fits; always broken under
    /// [`ClauseBreak::Always`].
    pub fn stmt_group(&mut self, gid: GroupId, contents: DocId) -> DocId {
        let contents = if self.opts.clause_break == ClauseBreak::Always {
            let bp = self.doc.break_parent();
            self.doc.concat([bp, contents])
        } else {
            contents
        };
        self.doc.group_with_id(gid, contents)
    }

    // ---------------------------------------------------------------------------------------
    // Tokens

    /// The token's text, a keyword re-cased per the options where verification allows it.
    pub fn token(&mut self, t: &SyntaxToken) -> DocId {
        let text = t.text();
        if t.kind() == K::WORD && self.recase.contains(&t.text_range().start()) {
            let cased = match self.case_for(t) {
                KeywordCase::Upper => text.to_ascii_uppercase(),
                KeywordCase::Lower => text.to_ascii_lowercase(),
                KeywordCase::Preserve => text.to_owned(),
            };
            return self.doc.text(cased);
        }
        self.doc.text(text)
    }

    fn case_for(&self, t: &SyntaxToken) -> KeywordCase {
        let text = t.text();
        if ["NULL", "TRUE", "FALSE"]
            .iter()
            .any(|w| text.eq_ignore_ascii_case(w))
        {
            return self.opts.literal_case.unwrap_or(self.opts.keyword_case);
        }
        if t.parent_ancestors().any(|a| a.kind() == K::TYPE_REF) {
            return self.opts.type_case;
        }
        let call = t.parent().is_some_and(|p| {
            matches!(p.kind(), K::CALL_EXPR | K::CAST_EXPR | K::SPECIAL_FORM_CALL)
        }) && t.next_token().is_some_and(|n| n.kind() == K::L_PAREN);
        if call {
            return self.opts.function_case;
        }
        self.opts.keyword_case
    }

    /// The source text from `first` to `last` (code tokens), verbatim; its comments count as
    /// emitted.
    pub fn verbatim(&mut self, first: &SyntaxToken, last: &SyntaxToken) -> DocId {
        let start = usize::from(first.text_range().start());
        let end = usize::from(last.text_range().end());
        if first != last {
            self.emitted += comments::count_inside(first, last);
        }
        let text = self.src.get(start..end).unwrap_or_default().to_owned();
        self.doc.text(text)
    }

    // ---------------------------------------------------------------------------------------
    // Gaps

    /// The spacing of two adjacent code tokens on one line: glued or one space.
    pub fn auto(&self, prev: &SyntaxToken, next: &SyntaxToken) -> Sep {
        let original = if glued_originally(next) {
            Sep::Glue
        } else {
            Sep::Space
        };
        if self.mysql
            && let Some(sep) = super::mysql::spacing(prev, next, original)
        {
            return sep;
        }
        let (pk, nk) = (prev.kind(), next.kind());
        if matches!(nk, K::COMMA | K::R_PAREN | K::R_BRACK | K::SEMICOLON)
            || matches!(pk, K::L_PAREN | K::L_BRACK)
            || pk == K::DOT
            || nk == K::DOT
        {
            return Sep::Glue;
        }
        if is_pg(self.ctx.id)
            && let Some(sep) = super::pg::spacing(prev, next)
        {
            return sep;
        }
        // A prefix operator sticks to its operand (`-a`; `- -1` keeps its space: `needs_space`).
        if pk == K::OP
            && prev.parent().is_some_and(|p| {
                p.kind() == K::PREFIX_EXPR && p.first_token().as_ref() == Some(prev)
            })
        {
            return Sep::Glue;
        }
        if nk == K::L_PAREN {
            return match next.parent().map(|p| p.kind()) {
                Some(K::ARG_LIST | K::TYPE_MODIFIERS | K::PARAM_LIST) => Sep::Glue,
                Some(
                    K::IN_EXPR
                    | K::EXISTS_EXPR
                    | K::QUANTIFIED_EXPR
                    | K::VALUES_ROW
                    | K::SUBQUERY_EXPR
                    | K::COLUMN_LIST
                    | K::TABLE_ELEMENT_LIST
                    | K::INDEX_COLUMN_LIST
                    | K::COMMON_TABLE_EXPR
                    | K::PAREN_EXPR
                    | K::PAREN_QUERY
                    | K::SUBQUERY_REF,
                ) => Sep::Space,
                _ => original,
            };
        }
        Sep::Space
    }

    /// The gap between `prev` and `next` (`next.before` holds its comments) with `sep`:
    /// trailing comments, the separator, then leading comments (module `comments`).
    pub fn gap(&mut self, prev: &El, next: &El, sep: Sep) -> DocId {
        let mut sep = match sep {
            Sep::Auto => self.auto(&prev.last, &next.first),
            s => s,
        };
        // MySQL/MariaDB: where whitespace means something to the server but to no token (a
        // name and its `(`, a `.`, an executable comment's edges, a label's `:`), the pair
        // stays glued or apart as it was, whatever the layout asks (`verify` checks the first
        // two).
        if self.mysql {
            let original = if glued_originally(&next.first) {
                Sep::Glue
            } else {
                Sep::Space
            };
            match super::mysql::spacing(&prev.last, &next.first, original) {
                Some(Sep::Glue) => sep = Sep::Glue,
                Some(_) if matches!(sep, Sep::Glue | Sep::SoftLine) => sep = Sep::Space,
                _ => {}
            }
        }
        if next.is_tok(K::SEMICOLON)
            && self.opts.semicolon_newline
            && next
                .first
                .parent()
                .and_then(|p| p.parent())
                .is_some_and(|g| g.kind() == K::SOURCE_FILE)
        {
            sep = Sep::HardLine;
        }
        // Trailing: the comments up to the first one that starts its line. A hint first in the
        // gap stays inline after its keyword even from the next line (it is read either way);
        // a hint after a comment keeps its place after it (## m5-t30-fr1, C2: moving it in
        // front of the comment would make the server read it).
        let split = next
            .before
            .iter()
            .enumerate()
            .position(|(i, c)| c.own_line && !(i == 0 && c.is_hint()))
            .unwrap_or(next.before.len());
        let (trailing, leading) = next.before.split_at(split);
        let mut parts = Vec::new();
        let mut line_comment = false;
        let opener = matches!(prev.last.kind(), K::L_PAREN | K::L_BRACK);
        for (i, c) in trailing.iter().enumerate() {
            self.emitted += 1;
            let text = self.doc.text(c.token.text());
            // Right after `(` a block comment is glued (`f(/* none */)`, ## m5-t30-fr1).
            if i == 0 && opener && !c.is_line() {
                parts.push(text);
                continue;
            }
            let space = self.doc.space();
            if c.is_line() {
                let body = self.doc.concat([space, text]);
                parts.push(self.doc.line_suffix(body));
                parts.push(self.doc.break_parent());
                line_comment = true;
            } else {
                parts.extend([space, text]);
            }
        }
        let closer = next.is_token() && matches!(next.kind(), K::COMMA | K::R_PAREN | K::R_BRACK);
        // A comment that breaks an inline gap (`UPDATE -- c␤t`) continues the line it broke:
        // the break and the comments after it are indented one unit (## m5-t30-fu).
        let mut continued = false;
        if ((line_comment && !closer) || !leading.is_empty())
            && matches!(sep, Sep::Glue | Sep::Space | Sep::Auto)
        {
            sep = Sep::HardLine;
            continued = true;
        }
        if !trailing.is_empty() && !line_comment && !closer {
            // A block comment is never glued to the next token (`(/* c */ a`).
            sep = match sep {
                Sep::Glue => Sep::Space,
                Sep::SoftLine => Sep::Line,
                s => s,
            };
        }
        let mut broken = vec![self.sep_doc(sep)];
        for c in leading {
            self.emitted += 1;
            if c.blank_before {
                broken.push(self.doc.hard_line());
            }
            broken.push(self.doc.text(c.token.text()));
            if c.is_line() || c.newline_after {
                broken.push(self.doc.hard_line());
            } else {
                broken.push(self.doc.space());
            }
        }
        if continued {
            let inner = self.doc.concat(broken);
            parts.push(self.doc.indent(inner));
        } else {
            parts.extend(broken);
        }
        self.doc.concat(parts)
    }

    /// The separator a list puts around a comma (`format.comma`): trailing `a,␤b`, leading
    /// `a␤, b`.
    pub fn list_sep(&self, prev: &El, next: &El, line: Sep) -> Sep {
        let leading = self.opts.comma == CommaStyle::Leading;
        if next.is_tok(K::COMMA) {
            if leading && line != Sep::Space {
                return match line {
                    Sep::Line => Sep::SoftLine,
                    other => other,
                };
            }
            return Sep::Glue;
        }
        if prev.is_tok(K::COMMA) {
            return if leading && line != Sep::Space {
                Sep::Space
            } else {
                line
            };
        }
        Sep::Auto
    }

    /// With leading commas, the first row of an aligned list is indented by the width of
    /// `", "` so its cells line up with the rows after it (`, (1, 2)`).
    pub fn aligned_lead(&mut self, doc: DocId) -> DocId {
        if self.opts.comma == CommaStyle::Leading {
            let lead = self.doc.text("  ");
            self.doc.concat([lead, doc])
        } else {
            doc
        }
    }

    /// The gaps of `els` (index 0 has none), commas separated with `line` (`format.comma`).
    pub fn list_gaps(&mut self, els: &[El], line: Sep) -> Vec<Option<DocId>> {
        let mut out = vec![None];
        for i in 1..els.len() {
            let sep = self.list_sep(&els[i - 1], &els[i], line);
            out.push(Some(self.gap(&els[i - 1], &els[i], sep)));
        }
        out
    }

    /// `docs` with the gaps between them.
    pub fn interleave(&mut self, gaps: &[Option<DocId>], docs: &[DocId]) -> DocId {
        let mut parts = Vec::with_capacity(docs.len() * 2);
        for (g, d) in gaps.iter().zip(docs) {
            if let Some(g) = g {
                parts.push(*g);
            }
            parts.push(*d);
        }
        self.doc.concat(parts)
    }

    // ---------------------------------------------------------------------------------------
    // Nodes

    /// An element's doc.
    pub fn el(&mut self, e: &El) -> DocId {
        match &e.el {
            NodeOrToken::Token(t) => self.token(t),
            NodeOrToken::Node(n) => self.node(n),
        }
    }

    /// A node's doc, by kind.
    pub fn node(&mut self, n: &SyntaxNode) -> DocId {
        match n.kind() {
            K::SELECT_STMT => self.select_stmt(n),
            K::SET_OPERATION => self.set_operation(n),
            K::SELECT_CORE => self.select_core_group(n),
            K::FROM_CLAUSE => self.joined_from(n),
            K::WITH_CLAUSE => self.with_clause(n),
            K::VALUES_STMT => self.values(n),
            K::INSERT_STMT
            | K::UPDATE_STMT
            | K::DELETE_STMT
            | K::MERGE_STMT
            | K::CREATE_VIEW_STMT
            | K::CREATE_TABLE_STMT => self.stmt_lines(n),
            K::TABLE_ELEMENT_LIST => self.table_elements(n),
            K::BIN_EXPR if self.chain_op(n).is_some() => self.chain(n, true),
            K::CASE_EXPR => self.case_expr(n),
            K::IN_EXPR => self.in_expr(n),
            K::ON_CONSTRAINT | K::USING_CONSTRAINT => self.on_constraint(n),
            // Opaque clauses (their words are IDENTs), and MySQL variables: the printer cannot
            // glue `@@session` to its `.` (`needs_space` reads `@a.` as one variable), so a
            // variable reference is one text.
            K::PARTITION_OPTIONS
            | K::ADMIN_STMT
            | K::PARTITION_BOUND
            | K::MODULE_ARG_LIST
            | K::VAR_EXPR => self.verbatim_node(n),
            k if BODY_CLAUSES.contains(&k) => self.clause(n),
            k if super::mysql::is_block(k) => self.block(n),
            _ => self.generic(n),
        }
    }

    pub fn verbatim_node(&mut self, n: &SyntaxNode) -> DocId {
        match code_bounds(n) {
            Some((first, last)) => self.verbatim(&first, &last),
            None => self.empty(),
        }
    }

    /// Any node: its elements spaced by `Sep::Auto`, balanced `( … )` spans as groups, a list
    /// breaking at its commas (continuation lines indented), opaque `IDENT` runs verbatim.
    pub fn generic(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        // A node that is one `( … )` span (an argument list, a column list) is that span's
        // group alone: its commas are inside the span, already indented (## m5-t30-fu: no
        // second indentation).
        let one_span = els.first().is_some_and(|e| e.is_tok(K::L_PAREN))
            && Self::matching(&els, 0) == Some(els.len() - 1);
        let commas = !one_span && els.iter().any(|e| e.is_tok(K::COMMA));
        let body = self.seq(&els);
        if commas {
            let ind = self.doc.indent(body);
            self.doc.group(ind)
        } else {
            body
        }
    }

    /// The index of the `)` matching the `(` at `i` among `els` (direct children).
    fn matching(els: &[El], i: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (j, e) in els.iter().enumerate().skip(i) {
            if e.is_tok(K::L_PAREN) {
                depth += 1;
            } else if e.is_tok(K::R_PAREN) {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(j);
                }
            }
        }
        None
    }

    /// `els` in a row (module docs of [`Builder::generic`]); the gap before `els[0]` is the
    /// caller's.
    pub fn seq(&mut self, els: &[El]) -> DocId {
        let mut parts = Vec::new();
        let mut i = 0;
        while i < els.len() {
            if i > 0 {
                let sep = self.list_sep(&els[i - 1], &els[i], Sep::Line);
                parts.push(self.gap(&els[i - 1], &els[i], sep));
            }
            let e = &els[i];
            if e.is_tok(K::L_PAREN)
                && let Some(j) = Self::matching(els, i)
            {
                let gid = self.doc.group_id();
                parts.push(self.paren_span(&els[i..=j], gid, None));
                i = j + 1;
                continue;
            }
            // A PostgreSQL slice written glued (`1:2`) is one text: the printer's `needs_space`
            // reads `:` before a name or number as a psql variable's sigil and would space it.
            if is_pg(self.ctx.id)
                && let (Some(colon), Some(after)) = (els.get(i + 1), els.get(i + 2))
                && colon.is_tok(K::OP)
                && colon.first.text() == ":"
                && glued_originally(&colon.first)
                && glued_originally(&after.first)
            {
                parts.push(self.verbatim(&e.first, &after.last));
                i += 3;
                continue;
            }
            if e.is_tok(K::IDENT) {
                // An opaque run: an IDENT that is no name, and the tokens after it.
                let mut j = i;
                while j + 1 < els.len() && els[j + 1].is_token() {
                    j += 1;
                }
                parts.push(self.verbatim(&els[i].first, &els[j].last));
                i = j + 1;
                continue;
            }
            parts.push(self.el(e));
            i += 1;
        }
        self.doc.concat(parts)
    }

    /// A `( … )` span of elements (`els[0]` is `(`, the last `)`): a group (id `gid`) with the
    /// contents indented on their own lines when it breaks. `inner` overrides the contents'
    /// doc (its gaps are the caller's).
    pub fn paren_span(&mut self, els: &[El], gid: GroupId, inner: Option<DocId>) -> DocId {
        let n = els.len();
        let open = self.el(&els[0]);
        if n == 2 {
            let g = self.gap(&els[0], &els[1], Sep::Glue);
            let close = self.el(&els[1]);
            return self.doc.concat([open, g, close]);
        }
        let g0 = self.gap(&els[0], &els[1], Sep::SoftLine);
        let inner = match inner {
            Some(d) => d,
            None => self.seq(&els[1..n - 1]),
        };
        let g1 = self.gap(&els[n - 2], &els[n - 1], Sep::SoftLine);
        let close = self.el(&els[n - 1]);
        let body = self.doc.concat([g0, inner]);
        let body = self.doc.indent(body);
        let all = self.doc.concat([open, body, g1, close]);
        self.doc.group_with_id(gid, all)
    }

    // ---------------------------------------------------------------------------------------
    // Clauses and statements

    /// How many leading elements are the clause's keywords (`WORD` tokens; at least one
    /// element when there are any).
    fn keyword_run(els: &[El]) -> usize {
        els.iter().take_while(|e| e.is_tok(K::WORD)).count()
    }

    /// A clause: its keywords, then its body (indented below them when it does not fit). Only
    /// a clause of a statement follows [`ClauseBreak::Always`]; one inside an expression
    /// (`FILTER (WHERE …)`, a window's `ORDER BY`) or a DDL statement breaks only when it does
    /// not fit.
    pub fn clause(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let k = Self::keyword_run(&els).max(1).min(els.len());
        let statement_level = n
            .parent()
            .is_some_and(|p| STATEMENT_PARENTS.contains(&p.kind()));
        let sep = if statement_level {
            self.body_sep()
        } else {
            Sep::Line
        };
        self.clause_els(&els, k, sep)
    }

    /// `els[..k]` as the keywords, the rest as the body after `sep`.
    pub fn clause_els(&mut self, els: &[El], k: usize, sep: Sep) -> DocId {
        let head = self.seq(&els[..k]);
        if k >= els.len() {
            return head;
        }
        let body_els = &els[k..];
        let g = self.gap(&els[k - 1], &body_els[0], sep);
        let body = match body_els {
            [only] if only.node().is_some_and(|n| self.chain_op(n).is_some()) => {
                let n = only.node().cloned();
                match n {
                    Some(n) => self.chain(&n, false),
                    None => self.el(only),
                }
            }
            _ => self.seq(body_els),
        };
        let inner = self.doc.concat([g, body]);
        let ind = self.doc.indent(inner);
        let all = self.doc.concat([head, ind]);
        self.doc.group(all)
    }

    /// A statement whose clause children start lines (`INSERT`, `UPDATE`, `DELETE`, `CREATE
    /// TABLE … AS`, `CREATE VIEW … AS`): the head inline, each clause on its own line when the
    /// statement breaks.
    pub fn stmt_lines(&mut self, n: &SyntaxNode) -> DocId {
        let gid = self.doc.group_id();
        self.stmt_groups.push(gid);
        let els = elems(n);
        let mut parts = Vec::new();
        let mut i = 0;
        while i < els.len() {
            let e = &els[i];
            let starts_line =
                i > 0 && (LINE_CLAUSES.contains(&e.kind()) || els[i - 1].kind() == K::WITH_CLAUSE);
            // `UPDATE … SET a = 1, b = 2`: the `SET` keyword and its items form a clause.
            if i > 0 && e.is_word("SET") && els.get(i + 1).is_some_and(|x| x.kind() == K::SET_ITEM)
            {
                let mut j = i + 1;
                while j + 1 < els.len() && matches!(els[j + 1].kind(), K::SET_ITEM | K::COMMA) {
                    j += 1;
                }
                let g = self.gap(&els[i - 1], e, Sep::Line);
                parts.push(g);
                parts.push(self.set_list(&els[i..=j]));
                i = j + 1;
                continue;
            }
            if i > 0 {
                let sep = if starts_line { Sep::Line } else { Sep::Auto };
                parts.push(self.gap(&els[i - 1], e, sep));
            }
            if e.is_tok(K::IDENT) {
                let mut j = i;
                while j + 1 < els.len() && els[j + 1].is_token() {
                    j += 1;
                }
                parts.push(self.verbatim(&els[i].first, &els[j].last));
                i = j + 1;
                continue;
            }
            parts.push(self.el(e));
            i += 1;
        }
        self.stmt_groups.pop();
        let body = self.doc.concat(parts);
        self.stmt_group(gid, body)
    }

    /// `SELECT_STMT`: its `WITH`, its query (a `SELECT_CORE`'s clauses spliced in), `ORDER BY`,
    /// `LIMIT` and the rest, each on its own line when the statement breaks.
    pub fn select_stmt(&mut self, n: &SyntaxNode) -> DocId {
        let gid = self.doc.group_id();
        self.stmt_groups.push(gid);
        let els = elems(n);
        let mut parts = Vec::new();
        for (i, e) in els.iter().enumerate() {
            if i > 0 {
                let sep = if e.is_token() { Sep::Auto } else { Sep::Line };
                parts.push(self.gap(&els[i - 1], e, sep));
            }
            let d = match e.node() {
                Some(c) if c.kind() == K::SELECT_CORE => {
                    let c = c.clone();
                    self.select_core(&c)
                }
                _ => self.el(e),
            };
            parts.push(d);
        }
        self.stmt_groups.pop();
        let body = self.doc.concat(parts);
        self.stmt_group(gid, body)
    }

    /// A `SELECT_CORE` in its own group (an operand of a set operation).
    pub fn select_core_group(&mut self, n: &SyntaxNode) -> DocId {
        let gid = self.doc.group_id();
        self.stmt_groups.push(gid);
        let body = self.select_core(n);
        self.stmt_groups.pop();
        self.stmt_group(gid, body)
    }

    /// `SELECT [modifiers] list` and the clauses after it, each clause on its own line when the
    /// enclosing group breaks (no group of its own).
    pub fn select_core(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let mut parts = Vec::new();
        let list_at = els.iter().position(|e| e.kind() == K::TARGET_LIST);
        let mut i = 0;
        while i < els.len() {
            let e = &els[i];
            if Some(i) == list_at && i > 0 {
                let n = e.node().cloned();
                if let Some(list) = n {
                    let first_gap_sep = self.body_sep();
                    parts.push(self.target_list(&els[i - 1], e, &list, first_gap_sep));
                    i += 1;
                    continue;
                }
            }
            if i > 0 {
                let after_list = list_at.is_some_and(|l| i > l);
                let sep = if after_list && !e.is_token() {
                    Sep::Line
                } else {
                    Sep::Auto
                };
                parts.push(self.gap(&els[i - 1], e, sep));
            }
            parts.push(self.el(e));
            i += 1;
        }
        self.doc.concat(parts)
    }

    /// The select list after `prev` (its keyword or modifier): items on their own lines when
    /// the statement breaks; one item stays on the keyword's line when it fits.
    fn target_list(&mut self, prev: &El, list_el: &El, list: &SyntaxNode, sep: Sep) -> DocId {
        let els = elems(list);
        let items = els.iter().filter(|e| e.kind() == K::TARGET).count();
        let g = self.gap(prev, list_el, sep);
        let gaps = self.list_gaps(&els, Sep::Line);
        let mut plain = Vec::new();
        let mut aligned = Vec::new();
        let align = self.opts.align_aliases && items >= 2;
        let ag = self.doc.align_group_id();
        let mut row = 0u32;
        for e in &els {
            match e.node() {
                Some(t) if align && t.kind() == K::TARGET => {
                    let t = t.clone();
                    let (p, a) = self.target_cells(&t, ag, row);
                    row += 1;
                    plain.push(p);
                    aligned.push(a);
                }
                _ => {
                    let d = self.el(e);
                    plain.push(d);
                    aligned.push(d);
                }
            }
        }
        let plain_doc = self.interleave(&gaps, &plain);
        let body = if align && let Some(&gid) = self.stmt_groups.last() {
            let aligned_doc = self.interleave(&gaps, &aligned);
            let aligned_doc = self.aligned_lead(aligned_doc);
            let aligned_doc = self.doc.align_group(ag, aligned_doc);
            self.doc.if_break(aligned_doc, plain_doc, Some(gid))
        } else {
            plain_doc
        };
        let inner = self.doc.concat([g, body]);
        let ind = self.doc.indent(inner);
        if items <= 1 { self.doc.group(ind) } else { ind }
    }

    /// A `TARGET` as plain and as aligned cells (expression, alias).
    fn target_cells(
        &mut self,
        t: &SyntaxNode,
        ag: crate::doc::AlignGroupId,
        row: u32,
    ) -> (DocId, DocId) {
        let els = elems(t);
        let alias_at = els.iter().position(|e| e.kind() == K::ALIAS);
        match alias_at {
            Some(a) if a > 0 => {
                let expr = self.seq(&els[..a]);
                let g = self.gap(&els[a - 1], &els[a], Sep::Auto);
                let alias = self.seq(&els[a..]);
                let plain = self.doc.concat([expr, g, alias]);
                let c0 = self.doc.align_cell(ag, row, 0, expr);
                let c1 = self.doc.align_cell(ag, row, 1, alias);
                let aligned = self.doc.concat([c0, g, c1]);
                (plain, aligned)
            }
            _ => {
                let d = self.seq(&els);
                let c0 = self.doc.align_cell(ag, row, 0, d);
                (d, c0)
            }
        }
    }

    /// `SET a = 1, b = 2` (`els[0]` is `SET`): like a select list; `=` aligned under
    /// `format.align_assignments`.
    fn set_list(&mut self, els: &[El]) -> DocId {
        let head = self.el(&els[0]);
        let items_els = &els[1..];
        let items = items_els.iter().filter(|e| e.kind() == K::SET_ITEM).count();
        let sep = self.body_sep();
        let g = self.gap(&els[0], &items_els[0], sep);
        let gaps = self.list_gaps(items_els, Sep::Line);
        let align = self.opts.align_assignments && items >= 2;
        let ag = self.doc.align_group_id();
        let mut plain = Vec::new();
        let mut aligned = Vec::new();
        let mut row = 0u32;
        for e in items_els {
            match e.node() {
                Some(s) if align && s.kind() == K::SET_ITEM => {
                    let s = s.clone();
                    let (p, a) = self.assignment_cells(&s, ag, row);
                    row += 1;
                    plain.push(p);
                    aligned.push(a);
                }
                _ => {
                    let d = self.el(e);
                    plain.push(d);
                    aligned.push(d);
                }
            }
        }
        let plain_doc = self.interleave(&gaps, &plain);
        let body = if align && let Some(&gid) = self.stmt_groups.last() {
            let aligned_doc = self.interleave(&gaps, &aligned);
            let aligned_doc = self.aligned_lead(aligned_doc);
            let aligned_doc = self.doc.align_group(ag, aligned_doc);
            self.doc.if_break(aligned_doc, plain_doc, Some(gid))
        } else {
            plain_doc
        };
        let inner = self.doc.concat([g, body]);
        let ind = self.doc.indent(inner);
        let all = self.doc.concat([head, ind]);
        if items <= 1 { self.doc.group(all) } else { all }
    }

    /// A `SET_ITEM` as plain and as aligned cells (target, `= value`).
    fn assignment_cells(
        &mut self,
        s: &SyntaxNode,
        ag: crate::doc::AlignGroupId,
        row: u32,
    ) -> (DocId, DocId) {
        let els = elems(s);
        let eq = els
            .iter()
            .position(|e| e.is_tok(K::OP) && e.first.text() == "=");
        match eq {
            Some(q) if q > 0 => {
                let target = self.seq(&els[..q]);
                let g = self.gap(&els[q - 1], &els[q], Sep::Auto);
                let value = self.seq(&els[q..]);
                let plain = self.doc.concat([target, g, value]);
                let c0 = self.doc.align_cell(ag, row, 0, target);
                let c1 = self.doc.align_cell(ag, row, 1, value);
                (plain, self.doc.concat([c0, g, c1]))
            }
            _ => {
                let d = self.seq(&els);
                (d, d)
            }
        }
    }

    /// `WITH [RECURSIVE] a AS (…), b AS (…)`: the first CTE on the keyword's line, the others
    /// on their own lines when it breaks.
    fn with_clause(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let k = Self::keyword_run(&els).max(1).min(els.len());
        let head = self.seq(&els[..k]);
        if k >= els.len() {
            return head;
        }
        let rest = &els[k..];
        let g = self.gap(&els[k - 1], &rest[0], Sep::Space);
        let gaps = self.list_gaps(rest, Sep::Line);
        let docs: Vec<DocId> = rest.iter().map(|e| self.el(e)).collect();
        let body = self.interleave(&gaps, &docs);
        let all = self.doc.concat([head, g, body]);
        self.doc.group(all)
    }

    /// `a UNION [ALL] b …`: each operand its own group, each operator on its own line when the
    /// statement breaks.
    fn set_operation(&mut self, n: &SyntaxNode) -> DocId {
        let mut flat = Vec::new();
        Self::flatten_set_operation(n, &mut flat);
        let mut parts = Vec::new();
        for (i, e) in flat.iter().enumerate() {
            if i > 0 {
                let prev = &flat[i - 1];
                // The operator's words stay on one line; operands and operators split by lines.
                let sep = if e.is_tok(K::WORD) && prev.is_tok(K::WORD) {
                    Sep::Space
                } else {
                    Sep::Line
                };
                parts.push(self.gap(prev, e, sep));
            }
            parts.push(self.el(e));
        }
        self.doc.concat(parts)
    }

    fn flatten_set_operation(n: &SyntaxNode, out: &mut Vec<El>) {
        let els = elems(n);
        for (i, e) in els.into_iter().enumerate() {
            if i == 0
                && let Some(inner) = e.node().filter(|m| m.kind() == K::SET_OPERATION)
            {
                let inner = inner.clone();
                Self::flatten_set_operation(&inner, out);
                continue;
            }
            out.push(e);
        }
    }

    /// `FROM a, b`: the clause; a `JOIN` starts its own line (each join of a chain), its `ON`
    /// indented below it.
    fn joined_from(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let k = Self::keyword_run(&els).max(1).min(els.len());
        // Flatten joins: the items before the first join stay in the clause group.
        let mut flat: Vec<(El, bool)> = Vec::new();
        for e in &els[k..] {
            match e.node() {
                Some(j) if j.kind() == K::JOIN_EXPR => {
                    let j = j.clone();
                    Self::flatten_join(&j, e.before.clone(), &mut flat);
                }
                _ => flat.push((e.clone(), false)),
            }
        }
        let head = self.seq(&els[..k]);
        if flat.is_empty() {
            return head;
        }
        // The clause group: the keyword and the items up to the first join part.
        let base_end = flat
            .iter()
            .position(|(_, joined)| *joined)
            .unwrap_or(flat.len());
        let base: Vec<El> = flat[..base_end].iter().map(|(e, _)| e.clone()).collect();
        let sep = self.body_sep();
        let g = self.gap(&els[k - 1], &base[0], sep);
        let gaps = self.list_gaps(&base, Sep::Line);
        let docs: Vec<DocId> = base.iter().map(|e| self.el(e)).collect();
        let body = self.interleave(&gaps, &docs);
        let inner = self.doc.concat([g, body]);
        let ind = self.doc.indent(inner);
        let clause = self.doc.concat([head, ind]);
        let clause = self.doc.group(clause);
        let mut parts = vec![clause];
        // The join parts: a join type starts a line; a constraint is indented below it.
        let mut prev = flat[base_end - 1].0.clone();
        for (e, _) in &flat[base_end..] {
            let starts = e.kind() == K::JOIN_TYPE || prev.is_tok(K::COMMA);
            let constraint = matches!(e.kind(), K::ON_CONSTRAINT | K::USING_CONSTRAINT);
            if constraint {
                let g = self.gap(&prev, e, Sep::Line);
                let d = self.el(e);
                let inner = self.doc.concat([g, d]);
                parts.push(self.doc.indent(inner));
            } else {
                let sep = if starts { Sep::Line } else { Sep::Auto };
                parts.push(self.gap(&prev, e, sep));
                parts.push(self.el(e));
            }
            prev = e.clone();
        }
        self.doc.concat(parts)
    }

    /// The elements of a (left-deep) join chain, in order: `(element, is a join part)`.
    fn flatten_join(j: &SyntaxNode, before: Vec<Cmt>, out: &mut Vec<(El, bool)>) {
        let els = elems(j);
        let mut seen_type = false;
        for (i, mut e) in els.into_iter().enumerate() {
            if i == 0 {
                e.before = before.clone();
                if let Some(inner) = e.node().filter(|m| m.kind() == K::JOIN_EXPR) {
                    let inner = inner.clone();
                    Self::flatten_join(&inner, e.before.clone(), out);
                    continue;
                }
                out.push((e, false));
                continue;
            }
            if e.kind() == K::JOIN_TYPE {
                seen_type = true;
            }
            out.push((e, seen_type));
        }
    }

    /// `ON cond` / `USING (…)`: the keyword and its condition on one line; a long `AND`/`OR`
    /// chain breaks at its operators, aligned under `ON`.
    fn on_constraint(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let k = Self::keyword_run(&els).max(1).min(els.len());
        let head = self.seq(&els[..k]);
        if k >= els.len() {
            return head;
        }
        let g = self.gap(&els[k - 1], &els[k], Sep::Space);
        let body = self.seq(&els[k..]);
        self.doc.concat([head, g, body])
    }

    // ---------------------------------------------------------------------------------------
    // Expressions

    /// The `AND`/`OR` of a binary expression whose operator is one.
    pub fn chain_op(&self, n: &SyntaxNode) -> Option<String> {
        if n.kind() != K::BIN_EXPR {
            return None;
        }
        let op = n.children().find(|c| c.kind() == K::BIN_OP)?;
        let (first, last) = code_bounds(&op)?;
        if first != last || first.kind() != K::WORD {
            return None;
        }
        let t = first.text();
        (t.eq_ignore_ascii_case("AND") || t.eq_ignore_ascii_case("OR"))
            .then(|| t.to_ascii_uppercase())
    }

    fn flatten_chain(&self, n: &SyntaxNode, op: &str, before: Vec<Cmt>, out: &mut Vec<El>) {
        let els = elems(n);
        for (i, mut e) in els.into_iter().enumerate() {
            if i == 0 {
                e.before = before.clone();
            }
            let same = e
                .node()
                .is_some_and(|m| self.chain_op(m).as_deref() == Some(op));
            if same {
                let m = e.node().cloned();
                if let Some(m) = m {
                    self.flatten_chain(&m, op, e.before.clone(), out);
                    continue;
                }
            }
            out.push(e);
        }
    }

    /// An `AND`/`OR` chain: operands and operators flattened into one sequence that breaks
    /// before (or after) each operator. `grouped == false` when it is a clause's whole body:
    /// it then breaks with the clause.
    pub fn chain(&mut self, n: &SyntaxNode, grouped: bool) -> DocId {
        let Some(op) = self.chain_op(n) else {
            return self.generic(n);
        };
        let mut flat = Vec::new();
        self.flatten_chain(n, &op, Vec::new(), &mut flat);
        let before = self.opts.logical_operator == LogicalOperatorStyle::Before;
        let mut parts = Vec::new();
        for (i, e) in flat.iter().enumerate() {
            if i > 0 {
                let prev = &flat[i - 1];
                let sep = if e.kind() == K::BIN_OP {
                    if before { Sep::Line } else { Sep::Space }
                } else if prev.kind() == K::BIN_OP {
                    if before { Sep::Space } else { Sep::Line }
                } else {
                    Sep::Auto
                };
                parts.push(self.gap(prev, e, sep));
            }
            parts.push(self.el(e));
        }
        let body = self.doc.concat(parts);
        if grouped { self.doc.group(body) } else { body }
    }

    /// `CASE [x] WHEN … THEN … [ELSE …] END`: one line if it fits, else each `WHEN`/`ELSE` on
    /// its own line, indented, and `END` below `CASE`.
    fn case_expr(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let mut parts = Vec::new();
        let mut arms = Vec::new();
        let mut in_arms = false;
        for (i, e) in els.iter().enumerate() {
            let arm = matches!(e.kind(), K::CASE_WHEN | K::CASE_ELSE);
            let end = i == els.len() - 1 && e.is_word("END");
            if i > 0 {
                let sep = if arm || end { Sep::Line } else { Sep::Auto };
                let g = self.gap(&els[i - 1], e, sep);
                if arm {
                    arms.push(g);
                } else {
                    if in_arms {
                        let a = self.doc.concat(std::mem::take(&mut arms));
                        parts.push(self.doc.indent(a));
                        in_arms = false;
                    }
                    parts.push(g);
                }
            }
            let d = self.el(e);
            if arm {
                in_arms = true;
                arms.push(d);
            } else {
                parts.push(d);
            }
        }
        if in_arms {
            let a = self.doc.concat(arms);
            parts.push(self.doc.indent(a));
        }
        let body = self.doc.concat(parts);
        self.doc.group(body)
    }

    /// `x [NOT] IN (a, b, …)`: the list fills its lines (alg/13 SQL-FMT-01 step 3).
    fn in_expr(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let Some(open) = els.iter().position(|e| e.is_tok(K::L_PAREN)) else {
            return self.seq(&els);
        };
        let Some(close) = Self::matching(&els, open) else {
            return self.seq(&els);
        };
        let inner = &els[open + 1..close];
        // A plain list: item (, item)*; anything else (a subquery) keeps the generic layout.
        let plain = inner.len() % 2 == 1
            && inner
                .iter()
                .enumerate()
                .all(|(i, e)| e.is_tok(K::COMMA) == (i % 2 == 1))
            && !inner.iter().any(|e| e.kind() == K::SELECT_STMT);
        if !plain {
            return self.seq(&els);
        }
        let mut parts = Vec::new();
        for (i, e) in els[..open].iter().enumerate() {
            if i > 0 {
                parts.push(self.gap(&els[i - 1], e, Sep::Auto));
            }
            parts.push(self.el(e));
        }
        if open > 0 {
            parts.push(self.gap(&els[open - 1], &els[open], Sep::Auto));
        }
        // The fill: [item, separator, item, …]. Trailing commas end their item (so a line's
        // last comma counts toward its width), the separator is the line break; leading commas
        // start the separator.
        let leading = self.opts.comma == CommaStyle::Leading;
        let mut fill = Vec::with_capacity(inner.len());
        let mut item = None;
        for (i, e) in inner.iter().enumerate() {
            if i % 2 == 0 {
                let d = self.el(e);
                if i + 1 == inner.len() {
                    fill.push(d);
                } else {
                    item = Some(d);
                }
                continue;
            }
            let prev = item.take().unwrap_or_else(|| self.empty());
            let c = self.el(e);
            if leading {
                let g0 = self.gap(&inner[i - 1], e, Sep::SoftLine);
                let g1 = self.gap(e, &inner[i + 1], Sep::Space);
                fill.push(prev);
                fill.push(self.doc.concat([g0, c, g1]));
            } else {
                let g0 = self.gap(&inner[i - 1], e, Sep::Glue);
                let g1 = self.gap(e, &inner[i + 1], Sep::Line);
                fill.push(self.doc.concat([prev, g0, c]));
                fill.push(g1);
            }
        }
        let fill = self.doc.fill(fill);
        let gid = self.doc.group_id();
        parts.push(self.paren_span(&els[open..=close], gid, Some(fill)));
        for i in close + 1..els.len() {
            parts.push(self.gap(&els[i - 1], &els[i], Sep::Auto));
            parts.push(self.el(&els[i]));
        }
        self.doc.concat(parts)
    }
}
