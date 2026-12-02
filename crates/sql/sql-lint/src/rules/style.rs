//! Lint rules `style` (Task 32; `alg/13` SQL-LINT-02 row 20).
//!
//! 20 `identifier-needs-quoting`: a reserved word written unquoted where a name goes, which the
//! server refuses (SQL-RES-02 step 3). The parser reads such a word as the name and records
//! `ReservedWordAsIdentifier` at it (SQLite's grammar: `ExpectedIdentifier` at a reserved word
//! alone in an error node), so the rule runs on statements with parse errors and reports
//! exactly those words. Fix: the name quoted through `sql-ident` (Safe, verified like
//! every fix: the fixed text means what the statement with the quoted name means).
//!
//! The quoted name is the one the server would have stored for the bare word: PostgreSQL folds
//! it to lower case first (`FROM SELECT` becomes `FROM "select"`); MySQL, MariaDB and SQLite
//! keep it as written.
//!
//! ## m5-t32-fr1 (R-M5-86): on SQLite the fix is offered (and applied) only when the catalog
//! proves the quoted name resolves ([`sqlite_quote_proven`]): SQLite reads a `"…"` that names
//! no column as a string. Without that proof the diagnostic stays, without a fix.

use smallvec::{SmallVec, smallvec};
use sql_catalog::CatalogView;
use sql_catalog::lookup::Lookup;
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::quote::{Position, QuoteCtx, quote_at};
use sql_parser::{Limits, ParseErrorCode, ParseMode, SyntaxError, parse_statement};
use sql_resolve::{CatalogLookup, NameKind, StmtContext, build_scopes, resolve_name};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{DiagArg, Fix, Severity, SyntaxKind, SyntaxNode, SyntaxNodePtr, SyntaxToken};

use crate::config::LintConfig;
use crate::engine::{AnalysisLevel, FixSafety, LintCtx, Rule, RuleGroup, RuleMeta, Sink};
use crate::fix::QUOTE;

/// Rule 20.
pub static RULES: &[&dyn Rule] = &[&IdentifierNeedsQuoting];

struct IdentifierNeedsQuoting;

static IDENTIFIER_NEEDS_QUOTING: RuleMeta = RuleMeta {
    id: "style.identifier-needs-quoting",
    group: RuleGroup::Style,
    level: AnalysisLevel::Syntax,
    default_severity: Severity::Warning,
    fix: FixSafety::Safe,
    // The words it reports are parse errors.
    accepts_error_nodes: true,
};

/// The position a name token stands in, for `sql-ident`'s per-position quoting.
fn position_of(tok: &SyntaxToken) -> Position {
    let mut n = tok.parent();
    while let Some(p) = n {
        match p.kind() {
            SyntaxKind::COLUMN_REF => return Position::Column,
            SyntaxKind::ALIAS => return Position::Alias,
            SyntaxKind::CALL_EXPR => return Position::Function,
            SyntaxKind::NAME | SyntaxKind::NAME_REF | SyntaxKind::QUALIFIED_NAME => {
                n = p.parent();
            }
            _ => return Position::Relation,
        }
    }
    Position::Relation
}

/// Whether `errors` say that the bare word `tok` stands where a name goes: the parser's
/// "reserved word as identifier" at exactly `tok` (PostgreSQL, MySQL and MariaDB read the word
/// as the name), or "expected an identifier" at exactly `tok` when the dialect reserves the
/// word and it is alone in an error node (SQLite's grammar).
pub(crate) fn reserved_at(errors: &[SyntaxError], tok: &SyntaxToken, d: &DialectCtx) -> bool {
    if !matches!(tok.kind(), SyntaxKind::IDENT | SyntaxKind::WORD) {
        return false;
    }
    errors.iter().any(|e| {
        e.range == tok.text_range()
            && match e.code {
                ParseErrorCode::ReservedWordAsIdentifier => true,
                ParseErrorCode::ExpectedIdentifier => {
                    sql_parser::is_reserved_word(d, tok.text())
                        && tok.parent().is_some_and(|p| {
                            p.kind() == SyntaxKind::ERROR
                                && p.children_with_tokens()
                                    .filter(|c| !c.kind().is_trivia())
                                    .count()
                                    == 1
                        })
                }
                _ => false,
            }
    })
}

/// The quoted form of the bare word `tok` (the name the server would have stored for it,
/// quoted); `None` when `sql-ident` has no rule for the dialect or would leave it bare.
pub(crate) fn quoted_word(d: DialectId, tok: &SyntaxToken) -> Option<String> {
    if !matches!(tok.kind(), SyntaxKind::IDENT | SyntaxKind::WORD) {
        return None;
    }
    let name = sql_ident::fold(d, tok.text(), false);
    let q = quote_at(d, &name, position_of(tok), &QuoteCtx::default()).ok()?;
    (q != *name).then_some(q)
}

/// ## m5-t32-fr1 (R-M5-86): SQLite reads a `"…"` that names no column as a string (its DQS
/// fallback), so `WHERE all <> 1` quoted as `WHERE "all" <> 1` would compare two strings and
/// keep every row. On SQLite the quote fix is offered only when the quoted name, put in place
/// of the word, resolves certainly (found, not ambiguous) over the catalog: a column, or a
/// relation in a table position. `stmt` is the statement node holding `tok`; the rule and
/// `read_form` both call it (the fix is proven again where it is applied).
pub(crate) fn sqlite_quote_proven(
    stmt: &SyntaxNode,
    tok: &SyntaxToken,
    quoted: &str,
    d: &DialectCtx,
    cat: &dyn CatalogView,
    ctx: &StmtContext,
) -> bool {
    let base = stmt.text_range().start();
    let text = stmt.text().to_string();
    let at = tok.text_range() - base;
    let (Some(head), Some(tail)) = (
        text.get(..usize::from(at.start())),
        text.get(usize::from(at.end())..),
    ) else {
        return false;
    };
    let edited = format!("{head}{quoted}{tail}");
    let p = parse_statement(&edited, d, ParseMode::Tolerant, Limits::EDITOR);
    if p.limits_hit.is_some() {
        return false;
    }
    let root = SyntaxNode::new_root(p.green.clone());
    let Some(new_stmt) = root.first_child().and_then(Stmt::cast) else {
        return false;
    };
    let Some(qtok) = root
        .token_at_offset(at.start())
        .right_biased()
        .filter(|t| t.kind() == SyntaxKind::QUOTED_IDENT && t.text() == quoted)
    else {
        return false;
    };
    let Some(q) = qtok
        .parent_ancestors()
        .find(|a| a.kind() == SyntaxKind::QUALIFIED_NAME)
    else {
        return false;
    };
    let (kind, at_node) = match q.parent() {
        Some(p) if p.kind() == SyntaxKind::COLUMN_REF => (NameKind::Column, p),
        Some(p) if p.kind() == SyntaxKind::TABLE_REF => (NameKind::Relation, q.clone()),
        _ => return false,
    };
    let path: Option<Vec<sql_ident::Ident>> = q
        .children()
        .filter(|c| c.kind() == SyntaxKind::NAME_REF)
        .map(|n| {
            n.children_with_tokens()
                .filter_map(|e| e.into_token())
                .find(|t| !t.kind().is_trivia())
                .and_then(|t| crate::rules::correctness_more::ident_of_token(d.id, &t))
        })
        .collect();
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return false;
    };
    let scopes = build_scopes(&new_stmt, d, &CatalogLookup::new(cat, ctx));
    matches!(
        resolve_name(&path, kind, SyntaxNodePtr::new(&at_node), &scopes, ctx),
        Lookup::Found(r) if r.ambiguous.is_empty()
    )
}

impl Rule for IdentifierNeedsQuoting {
    fn meta(&self) -> &'static RuleMeta {
        &IDENTIFIER_NEEDS_QUOTING
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::NAME, SyntaxKind::NAME_REF, SyntaxKind::ERROR]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        if cx.parse.errors.is_empty() {
            return;
        }
        let Some(tok) = node
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| !t.kind().is_trivia())
        else {
            return;
        };
        if !reserved_at(&cx.parse.errors, &tok, cx.dialect) {
            return;
        }
        let mut fixes: SmallVec<[Fix; 1]> = SmallVec::new();
        if let Some(q) = quoted_word(cx.dialect.id, &tok)
            && (cx.dialect.id != DialectId::Sqlite
                || cx.catalog.is_some_and(|cat| {
                    node.ancestors()
                        .find(|a| {
                            a.parent()
                                .is_some_and(|p| p.kind() == SyntaxKind::SOURCE_FILE)
                        })
                        .is_some_and(|stmt| {
                            sqlite_quote_proven(&stmt, &tok, &q, cx.dialect, cat, cx.context)
                        })
                }))
        {
            fixes.push(Fix {
                code: QUOTE.into(),
                edits: vec![sql_text::TextEdit {
                    delete: tok.text_range(),
                    insert: q,
                }],
            });
        }
        sink.report(
            tok.text_range(),
            smallvec![DiagArg::Sql(tok.text().into())],
            fixes,
        );
    }
}
