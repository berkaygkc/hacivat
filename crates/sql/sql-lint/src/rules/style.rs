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

use smallvec::{SmallVec, smallvec};
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::quote::{Position, QuoteCtx, quote_at};
use sql_parser::{ParseErrorCode, SyntaxError};
use sql_syntax::{DiagArg, Fix, Severity, SyntaxKind, SyntaxNode, SyntaxToken};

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
        if let Some(q) = quoted_word(cx.dialect.id, &tok) {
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
