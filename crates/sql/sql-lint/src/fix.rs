//! Applying lint fixes (Task 31; `alg/13` SQL-LINT-01 step 5; R-M5-77).
//!
//! **Closed forms.** A fix is applied only when it is one of its rule's documented forms, read
//! again from the text it is applied to (a diagnostic may come from anywhere):
//! - `null-comparison.is-null` / `.is-not-null`: the operator of `x = NULL` (`==` in SQLite) or
//!   `x <> NULL` / `x != NULL`, with the `NULL` literal as its right operand, replaced by `IS`
//!   or `IS NOT`;
//! - `ambiguous-column.qualify`: `qualifier.` inserted before an unqualified column, where the
//!   qualifier is the name of a FROM item of the column's query block (the rule offers it only
//!   when T21 resolves `qualifier.column` certainly to one candidate);
//! - `derived-table-alias.add-alias`: `AS <alias>` after the `)` of a derived table without an
//!   alias, the alias a plain unreserved name no token of the statement spells.
//! - ## m5-t32 (named exception, the Task 31 carry): `unused-cte.remove` (the rule's fixes are
//!   Unsafe: only the user's pick applies it): the deletion of exactly the span
//!   `rules::suspicious::remove_span` gives for a CTE that `rules::suspicious::cte_unused`
//!   proves unreferenced again here (scopes rebuilt over [`FixEnv::catalog`], or over no
//!   catalog), with nothing inserted;
//! - ## m5-t32: `identifier-needs-quoting.quote`: a bare word the parser reads as a name and
//!   reports as `ReservedWordAsIdentifier` (in the whole text's parse), replaced by exactly
//!   `rules::style::quoted_word`'s quoted name.
//!
//! Blanks around the inserted words are allowed (one each side); nothing else.
//!
//! **Verification** (all must hold, else the text is left unchanged and the reason returned):
//! 1. The *reference* text is the original with each declared substitution (its span replaced
//!    by the canonical replacement, padded by one blank each side). `sql_fmt::verify::check_at`
//!    at `OraclePriority::FixVerify` (through `sql_fmt::verify::check_fix`, `WhitespaceOnly`)
//!    proves the fixed text means what the reference means: same tokens (nothing glued or
//!    split), same comments, white space that means something kept, PostgreSQL's fingerprint
//!    equal (R-M5-28).
//! 2. `sql_fmt::verify::comments_equal(original, fixed)`.
//! 3. Statement boundaries, with the formatter's own check (`sql_fmt::verify::SplitShape`,
//!    the `## m5-t30-fr1` C1 / `## m5-t30-fu` reading, R-M5-80): split again with the dialect's
//!    client in the execution and the editor modes, every statement of the reference maps
//!    through the whitespace edits onto a statement of the fixed text with the same code tokens,
//!    terminator, confidence and `COPY` data, and the client commands agree
//!    (`SplitShape::differences` is empty); and the fixed text has the original's statements
//!    (count, terminators, confidence, `COPY` data, client commands; `same_boundaries`), the
//!    code aside since the declared substitution changes it. The parser also reads the same
//!    statements (count and kind) in all three texts.
//! 4. No new parse error.
//! 5. The fixed text is rebuilt from the reference through `sql_fmt::verified_edits`, with
//!    touching edits merged (`## m5-t30` carry: `minimal_edits` may return an insertion that
//!    touches a re-casing), and must come out identical.
//!
//! Overlapping fixes: the earlier rule's (registry order) wins; the other waits for the next
//! round of [`fix_loop`] (at most [`MAX_ROUNDS`]).

use std::sync::Arc;

use sql_catalog::CatalogView;
use sql_dialect::DialectCtx;
use sql_fmt::verify::{SplitShape, check_fix, comments_equal};
use sql_fmt::{AllowedChanges, VerifyError, verified_edits};
use sql_parser::{Limits, ParseMode, SyntaxError, parse_statement};
use sql_resolve::{CatalogLookup, NoCatalog, PinnedSession, StmtContext, build_scopes};
use sql_syntax::ast::{self, AstNode, Stmt};
use sql_syntax::{Diag, Fix, SyntaxKind, SyntaxNode, SyntaxToken};
use sql_text::{TextEdit, TextRange, TextSize};

use crate::engine::{FixSafety, rule_meta};
use crate::rules;

pub(crate) const IS_NULL: &str = "null-comparison.is-null";
pub(crate) const IS_NOT_NULL: &str = "null-comparison.is-not-null";
pub(crate) const QUALIFY: &str = "ambiguous-column.qualify";
pub(crate) const ADD_ALIAS: &str = "derived-table-alias.add-alias";
// ## m5-t32
pub(crate) const REMOVE_CTE: &str = "unused-cte.remove";
pub(crate) const QUOTE: &str = "identifier-needs-quoting.quote";

/// The most rounds [`fix_loop`] runs.
pub const MAX_ROUNDS: usize = 10;

/// Which fixes to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixPick {
    /// The first fix of the diagnostic at this index (the user's pick; any safety).
    One(usize),
    /// ## m5-t31-fr1 (M3): fix `fix` of the diagnostic at `diag` (a candidate of a diagnostic
    /// that offers several, such as an ambiguous column's qualifiers).
    Fix { diag: usize, fix: usize },
    /// The fix of every diagnostic that offers exactly one `Safe` fix.
    All,
}

/// What a fix is proven against beyond the text (## m5-t31-fr1).
#[derive(Clone, Copy, Default)]
pub struct FixEnv<'a> {
    /// The catalog the diagnostics were computed with: a qualifier fix is re-resolved through
    /// it (M4); without one, a qualifier fix is refused (`Unproven`).
    pub catalog: Option<&'a dyn CatalogView>,
    /// The statement context of that resolution (`None`: a session about which nothing is
    /// known, the Playground default).
    pub context: Option<&'a StmtContext>,
    /// MySQL/MariaDB: the session's `sql_mode` is known, so the dialect context's modes are the
    /// server's (I2: otherwise no NULL fix next to a mode-dependent `||`).
    pub sql_mode_known: bool,
}

/// Why fixes were not applied (the text is unchanged).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FixError {
    /// Nothing to apply: no such diagnostic, no fix, or (`All`) no single safe fix.
    NoFix,
    /// The fix code is none of the closed forms.
    UnknownFix,
    /// The fix's edits are not its form, or do not fit the text.
    NotAllowed,
    /// The fixed text failed verification (never applied).
    VerifyFailed,
    /// Two fixes overlap.
    Overlap,
    /// The PG oracle was not available to verify the fix.
    OracleUnavailable,
    /// The fixed text has a parse error the original did not.
    NewParseErrors,
    /// The fixed text splits into other statements.
    BoundaryChanged,
    /// The fix needs a fact this call cannot prove (a qualifier fix without the catalog).
    Unproven,
}

/// One declared substitution: `span` of the original becomes `replacement`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Substitution {
    span: TextRange,
    replacement: String,
    /// An alias fix: the statement it names an item of (I1: one alias per statement a round).
    alias_in: Option<TextRange>,
}

/// A picked fix, read back as its form.
#[derive(Debug, Clone)]
struct Checked {
    priority: usize,
    edit: TextEdit,
    sub: Substitution,
}

// ---------------------------------------------------------------------------------------------
// Helpers the rules share.

/// Whether `n` is the bare `NULL` literal.
pub(crate) fn is_null_literal(n: &SyntaxNode) -> bool {
    if n.kind() != SyntaxKind::LITERAL {
        return false;
    }
    let mut toks = n
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia());
    matches!((toks.next(), toks.next()), (Some(t), None) if t.kind() == SyntaxKind::WORD && t.text().eq_ignore_ascii_case("NULL"))
}

fn glues(a: char, b: char) -> bool {
    let word =
        |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '"' | '`' | '\'') || !c.is_ascii();
    word(a) && word(b)
}

/// An insertion of `words` at `at`: a blank before it where the text would glue (or, for an
/// alias, wherever the text before is not blank), and after it where the text would glue.
pub(crate) fn padded_insert(text: &str, at: TextSize, words: &str) -> TextEdit {
    let at_u = usize::from(at);
    let before = text.get(..at_u).and_then(|s| s.chars().next_back());
    let after = text.get(at_u..).and_then(|s| s.chars().next());
    let lead_always = words.starts_with("AS ");
    let first = words.chars().next().unwrap_or(' ');
    let last = words.chars().next_back().unwrap_or(' ');
    let mut insert = String::new();
    if before.is_some_and(|c| !c.is_whitespace() && (lead_always || glues(c, first))) {
        insert.push(' ');
    }
    insert.push_str(words);
    if after.is_some_and(|c| glues(last, c)) {
        insert.push(' ');
    }
    TextEdit {
        delete: TextRange::empty(at),
        insert,
    }
}

/// `range` replaced by `words`, with a blank each side where the neighbouring character
/// (`around`: before, after) is not one.
pub(crate) fn padded_replace(
    around: (Option<char>, Option<char>),
    range: TextRange,
    words: &str,
) -> TextEdit {
    let (before, after) = around;
    let mut insert = String::new();
    if before.is_some_and(|c| !c.is_whitespace()) {
        insert.push(' ');
    }
    insert.push_str(words);
    if after.is_some_and(|c| !c.is_whitespace()) {
        insert.push(' ');
    }
    TextEdit {
        delete: range,
        insert,
    }
}

/// The unquoted text of a name token, for comparisons.
fn bare(tok: &SyntaxToken) -> String {
    let t = tok.text();
    let inner = if t.len() >= 2
        && let (Some(a), Some(b)) = (t.chars().next(), t.chars().next_back())
        && matches!((a, b), ('"', '"') | ('`', '`') | ('[', ']'))
    {
        &t[1..t.len() - 1]
    } else {
        t
    };
    inner.to_ascii_lowercase()
}

/// Whether `alias` is a plain name no token of `stmt` spells (quoted or not, any ASCII case)
/// and no reserved word.
fn alias_is_free(stmt: &SyntaxNode, alias: &str, d: &DialectCtx) -> bool {
    let mut chars = alias.chars();
    let plain = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    plain
        && !sql_parser::is_reserved_word(d, alias)
        && !stmt
            .descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .any(|t| {
                matches!(
                    t.kind(),
                    SyntaxKind::WORD | SyntaxKind::IDENT | SyntaxKind::QUOTED_IDENT
                ) && bare(&t) == alias
            })
}

/// The first of `t1`, `t2`, … that is free in `stmt`.
pub(crate) fn free_alias(stmt: &SyntaxNode, d: &DialectCtx) -> Option<String> {
    (1..=99)
        .map(|n| format!("t{n}"))
        .find(|a| alias_is_free(stmt, a, d))
}

// ---------------------------------------------------------------------------------------------
// Reading a fix back as its form.

/// `words` with at most one blank on each side, nothing else.
fn strip_pad(insert: &str) -> &str {
    let s = insert.strip_prefix(' ').unwrap_or(insert);
    s.strip_suffix(' ').unwrap_or(s)
}

/// The statement node (a child of the file root) holding `n`.
fn statement_of(n: &SyntaxNode) -> Option<SyntaxNode> {
    n.ancestors().find(|a| {
        a.parent()
            .is_some_and(|p| p.kind() == SyntaxKind::SOURCE_FILE)
    })
}

fn token_at(root: &SyntaxNode, range: TextRange) -> Option<SyntaxToken> {
    let tok = root.token_at_offset(range.start()).right_biased()?;
    (tok.text_range() == range).then_some(tok)
}

// ## m5-t32: `errors` (the whole text's parse errors) for the quote form.
fn read_form(
    root: &SyntaxNode,
    errors: &[SyntaxError],
    text: &str,
    rule_name: &str,
    fix: &Fix,
    d: &DialectCtx,
    env: &FixEnv<'_>,
) -> Result<Substitution, FixError> {
    let code = &*fix.code;
    if ![IS_NULL, IS_NOT_NULL, QUALIFY, ADD_ALIAS, REMOVE_CTE, QUOTE].contains(&code) {
        return Err(FixError::UnknownFix);
    }
    // The fix belongs to the diagnostic's rule.
    if code.split('.').next() != Some(rule_name) {
        return Err(FixError::NotAllowed);
    }
    let [edit] = fix.edits.as_slice() else {
        return Err(FixError::NotAllowed);
    };
    if !edit.fits(text) || usize::from(edit.delete.end()) > text.len() {
        return Err(FixError::NotAllowed);
    }
    let words = strip_pad(&edit.insert);
    match code {
        IS_NULL | IS_NOT_NULL => {
            let want = if code == IS_NULL { "IS" } else { "IS NOT" };
            if !words.eq_ignore_ascii_case(want) {
                return Err(FixError::NotAllowed);
            }
            let tok = token_at(root, edit.delete).ok_or(FixError::NotAllowed)?;
            let negated = crate::rules::correctness::comparison(tok.text(), d.id);
            if negated != Some(code == IS_NOT_NULL) {
                return Err(FixError::NotAllowed);
            }
            let op = tok
                .parent()
                .and_then(ast::BinOp::cast)
                .ok_or(FixError::NotAllowed)?;
            let bin = op
                .syntax()
                .parent()
                .and_then(ast::BinExpr::cast)
                .ok_or(FixError::NotAllowed)?;
            let ops: Vec<ast::BinOp> = bin.operators().collect();
            let operands: Vec<ast::Expr> = bin.operands().collect();
            let i = ops
                .iter()
                .position(|o| o.syntax() == op.syntax())
                .ok_or(FixError::NotAllowed)?;
            let rhs = operands.get(i + 1).ok_or(FixError::NotAllowed)?;
            if operands.len() != ops.len() + 1 || !is_null_literal(rhs.syntax()) {
                return Err(FixError::NotAllowed);
            }
            if !env.sql_mode_known
                && crate::rules::correctness::mode_dependent_neighbour(
                    operands[0].syntax(),
                    rhs.syntax(),
                    d.id,
                )
            {
                return Err(FixError::Unproven);
            }
            Ok(Substitution {
                span: edit.delete,
                replacement: want.to_owned(),
                alias_in: None,
            })
        }
        QUALIFY => {
            if !edit.delete.is_empty() {
                return Err(FixError::NotAllowed);
            }
            let qual = words.strip_suffix('.').ok_or(FixError::NotAllowed)?;
            if edit.insert.ends_with(' ') || qual.is_empty() || qual.contains(char::is_whitespace) {
                return Err(FixError::NotAllowed);
            }
            let tok = root
                .token_at_offset(edit.delete.start())
                .right_biased()
                .filter(|t| t.text_range().start() == edit.delete.start())
                .ok_or(FixError::NotAllowed)?;
            let col = tok
                .parent_ancestors()
                .find(|a| a.kind() == SyntaxKind::COLUMN_REF)
                .and_then(ast::ColumnRef::cast)
                .ok_or(FixError::NotAllowed)?;
            let parts: Vec<ast::NameRef> = col
                .qualified_name()
                .map(|q| q.parts().collect())
                .unwrap_or_default();
            let [part] = parts.as_slice() else {
                return Err(FixError::NotAllowed);
            };
            if part.syntax().text_range().start() != tok.text_range().start()
                || part.syntax().text_range() != tok.text_range()
            {
                return Err(FixError::NotAllowed);
            }
            // The qualifier is the name of a FROM item around the column, as written.
            let names = crate::rules::correctness::qualifier_names(col.syntax());
            if !names.iter().any(|n| n == qual) {
                return Err(FixError::NotAllowed);
            }
            // M4: proven again, not taken from the producer: the column is ambiguous here and
            // `qualifier.column` resolves, certainly and alone, to one of its candidates.
            let cat = env.catalog.ok_or(FixError::Unproven)?;
            let stmt = statement_of(col.syntax())
                .and_then(Stmt::cast)
                .ok_or(FixError::NotAllowed)?;
            if !crate::rules::correctness::qualifier_resolves(
                &stmt,
                col.syntax(),
                &tok,
                qual,
                d,
                cat,
                env.context,
            ) {
                return Err(FixError::Unproven);
            }
            Ok(Substitution {
                span: tok.text_range(),
                replacement: format!("{qual}.{}", tok.text()),
                alias_in: None,
            })
        }
        // ## m5-t32: the deletion of an unused CTE, proven unused again here.
        REMOVE_CTE => {
            if !edit.insert.is_empty() || edit.delete.is_empty() {
                return Err(FixError::NotAllowed);
            }
            let cte = root
                .descendants()
                .filter_map(ast::CommonTableExpr::cast)
                .find(|c| crate::rules::suspicious::remove_span(c) == Some(edit.delete))
                .ok_or(FixError::NotAllowed)?;
            let stmt = statement_of(cte.syntax())
                .and_then(Stmt::cast)
                .ok_or(FixError::NotAllowed)?;
            let fallback;
            let ctx = match env.context {
                Some(c) => c,
                None => {
                    fallback = StmtContext::from_session(PinnedSession::unknown());
                    &fallback
                }
            };
            let scopes = match env.catalog {
                Some(cat) => build_scopes(&stmt, d, &CatalogLookup::new(cat, ctx)),
                None => build_scopes(&stmt, d, &NoCatalog::new(d.id)),
            };
            if !crate::rules::suspicious::cte_unused(&cte, &scopes, ctx, d.id) {
                return Err(FixError::Unproven);
            }
            Ok(Substitution {
                span: edit.delete,
                replacement: String::new(),
                alias_in: None,
            })
        }
        // ## m5-t32: a reserved word the parser reads as a name, quoted.
        QUOTE => {
            let tok = token_at(root, edit.delete).ok_or(FixError::NotAllowed)?;
            if !crate::rules::style::reserved_at(errors, &tok, d) {
                return Err(FixError::NotAllowed);
            }
            let quoted =
                crate::rules::style::quoted_word(d.id, &tok).ok_or(FixError::NotAllowed)?;
            if words != quoted {
                return Err(FixError::NotAllowed);
            }
            // ## m5-t32-fr1 (R-M5-86): SQLite reads a `"…"` naming no column as a string; the
            // quoted name must resolve over the catalog the fix is proven against.
            if d.id == sql_dialect::DialectId::Sqlite {
                let cat = env.catalog.ok_or(FixError::Unproven)?;
                let stmt = statement_of(&tok.parent().ok_or(FixError::NotAllowed)?)
                    .ok_or(FixError::NotAllowed)?;
                let fallback;
                let ctx = match env.context {
                    Some(c) => c,
                    None => {
                        fallback = StmtContext::from_session(PinnedSession::unknown());
                        &fallback
                    }
                };
                if !crate::rules::style::sqlite_quote_proven(&stmt, &tok, &quoted, d, cat, ctx) {
                    return Err(FixError::Unproven);
                }
            }
            Ok(Substitution {
                span: edit.delete,
                replacement: quoted,
                alias_in: None,
            })
        }
        _ => {
            // ADD_ALIAS
            if !edit.delete.is_empty() {
                return Err(FixError::NotAllowed);
            }
            let alias = words.strip_prefix("AS ").ok_or(FixError::NotAllowed)?;
            let r = root
                .token_at_offset(edit.delete.start())
                .left_biased()
                .filter(|t| {
                    t.kind() == SyntaxKind::R_PAREN && t.text_range().end() == edit.delete.start()
                })
                .ok_or(FixError::NotAllowed)?;
            let sub = r
                .parent()
                .and_then(ast::SubqueryRef::cast)
                .ok_or(FixError::NotAllowed)?;
            if sub.alias().is_some() || sub.r_paren_token().as_ref() != Some(&r) {
                return Err(FixError::NotAllowed);
            }
            let stmt = statement_of(sub.syntax()).ok_or(FixError::NotAllowed)?;
            if !alias_is_free(&stmt, alias, d) {
                return Err(FixError::NotAllowed);
            }
            Ok(Substitution {
                span: r.text_range(),
                replacement: format!(") AS {alias}"),
                alias_in: Some(stmt.text_range()),
            })
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Applying.

/// `text` with `edits` (non-overlapping) applied.
fn applied(text: &str, edits: &[TextEdit]) -> Option<String> {
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|e| (e.delete.start(), e.delete.end()));
    let mut out = text.to_owned();
    for e in sorted.iter().rev() {
        e.apply(&mut out).ok()?;
    }
    Some(out)
}

/// `edits` in order with every two that touch merged into one, so the order of applying them
/// does not matter (the `## m5-t30` `coalesced` pattern).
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

/// The statements of a parse of the whole text: kind and code (white space dropped, ASCII
/// lower case), and the parse's error count.
fn statements(text: &str, d: &DialectCtx) -> Option<(Vec<(SyntaxKind, String)>, usize)> {
    let p = parse_statement(text, d, ParseMode::Tolerant, Limits::EDITOR);
    if p.limits_hit.is_some() {
        return None;
    }
    let root = SyntaxNode::new_root(p.green.clone());
    let stmts = root
        .children()
        .filter(|n| Stmt::can_cast(n.kind()))
        .map(|n| {
            let code: String = n
                .text()
                .to_string()
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            (n.kind(), code)
        })
        .collect();
    Some((stmts, p.errors.len()))
}

fn verify_error(e: VerifyError) -> FixError {
    match e {
        VerifyError::OracleUnavailable => FixError::OracleUnavailable,
        _ => FixError::VerifyFailed,
    }
}

/// Applies the checked fixes together, verified (module docs); the fixed text.
fn verify_and_apply(text: &str, fixes: &[Checked], d: &DialectCtx) -> Result<String, FixError> {
    let fixed = applied(
        text,
        &fixes.iter().map(|c| c.edit.clone()).collect::<Vec<_>>(),
    )
    .ok_or(FixError::NotAllowed)?;
    let reference = applied(
        text,
        &fixes
            .iter()
            .map(|c| TextEdit {
                delete: c.sub.span,
                insert: format!(" {} ", c.sub.replacement),
            })
            .collect::<Vec<_>>(),
    )
    .ok_or(FixError::NotAllowed)?;
    check_fix(&reference, &fixed, d, AllowedChanges::WhitespaceOnly).map_err(verify_error)?;
    comments_equal(text, &fixed, d).map_err(verify_error)?;
    let edits = verified_edits(&reference, &fixed, d, AllowedChanges::WhitespaceOnly)
        .map_err(verify_error)?;
    let fixed_shape = SplitShape::of(&fixed, d);
    let mut raw = edits.clone();
    raw.sort_by_key(|e| (e.delete.start(), e.delete.end()));
    if !SplitShape::of(&reference, d)
        .differences(&fixed_shape, &raw)
        .is_empty()
        || !SplitShape::of(text, d).same_boundaries(&fixed_shape)
    {
        return Err(FixError::BoundaryChanged);
    }
    let (orig, orig_errors) = statements(text, d).ok_or(FixError::VerifyFailed)?;
    let (refd, _) = statements(&reference, d).ok_or(FixError::VerifyFailed)?;
    let (new, new_errors) = statements(&fixed, d).ok_or(FixError::VerifyFailed)?;
    let kinds = |s: &[(SyntaxKind, String)]| s.iter().map(|(k, _)| *k).collect::<Vec<_>>();
    if kinds(&orig) != kinds(&refd) || refd != new {
        return Err(FixError::BoundaryChanged);
    }
    if new_errors > orig_errors {
        return Err(FixError::NewParseErrors);
    }
    let rebuilt =
        applied(&reference, &coalesced(&reference, edits)).ok_or(FixError::VerifyFailed)?;
    if rebuilt != fixed {
        return Err(FixError::VerifyFailed);
    }
    Ok(fixed)
}

/// The rule name (`null-comparison`) of a lint code (`lint.correctness.null-comparison`).
fn rule_name(code: &str) -> Option<&str> {
    code.strip_prefix("lint.")?
        .split_once('.')
        .map(|(_, name)| name)
}

/// The registry position of a diagnostic's rule (fix priority).
fn priority(code: &str) -> usize {
    let id = code.strip_prefix("lint.").unwrap_or(code);
    rules::registry()
        .iter()
        .position(|r| r.meta().id == id)
        .unwrap_or(usize::MAX)
}

/// Whether `All` takes this diagnostic's fix: exactly one fix, and the rule's fixes are Safe.
fn auto(d: &Diag) -> bool {
    d.fixes.len() == 1
        && d.code
            .strip_prefix("lint.")
            .and_then(rule_meta)
            .is_some_and(|m| m.fix == FixSafety::Safe)
}

/// The picked fixes applied and verified; the text and how many fixes went in.
fn apply_picked(
    text: &str,
    diags: &[Diag],
    pick: FixPick,
    d: &DialectCtx,
    env: &FixEnv<'_>,
) -> Result<(String, usize), FixError> {
    let picked: Vec<(&Diag, &Fix)> = match pick {
        FixPick::One(i) => diags
            .get(i)
            .and_then(|dg| dg.fixes.first().map(|f| (dg, f)))
            .into_iter()
            .collect(),
        FixPick::Fix { diag, fix } => diags
            .get(diag)
            .and_then(|dg| dg.fixes.get(fix).map(|f| (dg, f)))
            .into_iter()
            .collect(),
        FixPick::All => diags
            .iter()
            .filter(|dg| auto(dg))
            .map(|dg| (dg, &dg.fixes[0]))
            .collect(),
    };
    if picked.is_empty() {
        return Err(FixError::NoFix);
    }
    let p = parse_statement(text, d, ParseMode::Tolerant, Limits::EDITOR);
    if p.limits_hit.is_some() {
        return Err(FixError::VerifyFailed);
    }
    let root = SyntaxNode::new_root(p.green.clone());
    let mut checked = Vec::with_capacity(picked.len());
    for (dg, fix) in picked {
        let name = rule_name(&dg.code).ok_or(FixError::NotAllowed)?;
        let sub = read_form(&root, &p.errors, text, name, fix, d, env)?;
        checked.push(Checked {
            priority: priority(&dg.code),
            edit: fix.edits[0].clone(),
            sub,
        });
    }
    // Overlaps: the earlier rule's fix wins (then the earlier one in the text).
    checked.sort_by_key(|c| (c.priority, c.edit.delete.start()));
    let mut kept: Vec<Checked> = Vec::new();
    for c in checked {
        let span = c.sub.span.cover(c.edit.delete);
        let clash = kept.iter().any(|k| {
            let other = k.sub.span.cover(k.edit.delete);
            // I1: one alias per statement per round (each was chosen free in the text as it
            // was; two would pick the same name). The next round picks the next free one.
            other.intersect(span).is_some()
                || (c.sub.alias_in.is_some() && k.sub.alias_in == c.sub.alias_in)
        });
        if !clash {
            kept.push(c);
        }
    }
    let n = kept.len();
    verify_and_apply(text, &kept, d).map(|t| (t, n))
}

/// `text` with the picked fixes of `diags` (file offsets) applied and verified; on any refusal
/// the text is not changed and the reason is returned.
///
/// Without a [`FixEnv`]: no catalog (a qualifier fix is `Unproven`) and an unknown `sql_mode`.
pub fn apply_fixes(
    text: &str,
    diags: &[Diag],
    pick: FixPick,
    ctx: &DialectCtx,
) -> Result<String, FixError> {
    apply_fixes_in(text, diags, pick, ctx, &FixEnv::default())
}

/// [`apply_fixes`] proven against `env` (the catalog and context the diagnostics came from).
pub fn apply_fixes_in(
    text: &str,
    diags: &[Diag],
    pick: FixPick,
    ctx: &DialectCtx,
    env: &FixEnv<'_>,
) -> Result<String, FixError> {
    apply_picked(text, diags, pick, ctx, env).map(|(t, _)| t)
}

/// What [`fix_loop`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixLoop {
    pub text: String,
    /// Lint passes run (the last one found nothing to fix, unless the bound stopped it).
    pub rounds: usize,
    /// Fixes applied.
    pub applied: usize,
    /// Fixes refused, by fix code, with the reason.
    pub refused: Vec<(Arc<str>, FixError)>,
}

/// The bounded fix loop (SQL-LINT-01 step 5): lint, apply every single safe fix (verified),
/// repeat until nothing is left to fix or `max_rounds` (at most [`MAX_ROUNDS`]) passes ran.
/// When the fixes of a round cannot go in together, they are tried one at a time; a round that
/// applies nothing ends the loop.
pub fn fix_loop(
    text: &str,
    ctx: &DialectCtx,
    max_rounds: usize,
    lint: impl FnMut(&str) -> Vec<Diag>,
) -> FixLoop {
    fix_loop_in(text, ctx, max_rounds, &FixEnv::default(), lint)
}

/// [`fix_loop`] proven against `env`.
pub fn fix_loop_in(
    text: &str,
    ctx: &DialectCtx,
    max_rounds: usize,
    env: &FixEnv<'_>,
    mut lint: impl FnMut(&str) -> Vec<Diag>,
) -> FixLoop {
    let mut out = FixLoop {
        text: text.to_owned(),
        rounds: 0,
        applied: 0,
        refused: Vec::new(),
    };
    while out.rounds < max_rounds.min(MAX_ROUNDS) {
        out.rounds += 1;
        let diags = lint(&out.text);
        let eligible: Vec<usize> = (0..diags.len()).filter(|&i| auto(&diags[i])).collect();
        if eligible.is_empty() {
            break;
        }
        match apply_picked(&out.text, &diags, FixPick::All, ctx, env) {
            Ok((next, n)) => {
                out.text = next;
                out.applied += n;
            }
            Err(_) => {
                let mut progressed = false;
                for i in eligible {
                    match apply_picked(&out.text, &diags, FixPick::One(i), ctx, env) {
                        Ok((next, n)) => {
                            out.text = next;
                            out.applied += n;
                            progressed = true;
                            break;
                        }
                        Err(e) => out.refused.push((diags[i].fixes[0].code.clone(), e)),
                    }
                }
                if !progressed {
                    break;
                }
            }
        }
    }
    out
}
