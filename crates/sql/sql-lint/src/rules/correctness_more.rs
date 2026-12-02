//! Lint rules `correctness` 11-12 (Task 32; `alg/13` SQL-LINT-02 rows 11-12).
//!
//! As rules 1-10: a rule reports only what is certain, and a resolution that is `Unknown` keeps
//! it silent (SQL-LINT-01 step 3, R-M5-57).

use smallvec::{SmallVec, smallvec};
use sql_catalog::lookup::Lookup;
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::quote::PgEncodingClass;
use sql_ident::{Ident, PG_MAX_IDENT_BYTES, ident_eq};
use sql_resolve::{NameKind, resolve_name};
use sql_syntax::ast::{self, AstNode};
use sql_syntax::{DiagArg, Severity, SyntaxKind, SyntaxNode, SyntaxNodePtr, SyntaxToken};

use crate::config::LintConfig;
use crate::engine::{AnalysisLevel, FixSafety, LintCtx, Rule, RuleGroup, RuleMeta, Sink};

/// Rules 11-12, in SQL-LINT-02's order.
pub static RULES: &[&dyn Rule] = &[&AliasInWhere, &IdentifierTooLong];

const fn meta(id: &'static str, level: AnalysisLevel, default_severity: Severity) -> RuleMeta {
    RuleMeta {
        id,
        group: RuleGroup::Correctness,
        level,
        default_severity,
        fix: FixSafety::None,
        accepts_error_nodes: false,
    }
}

/// The first non-trivia token of `n`.
fn first_token(n: &SyntaxNode) -> Option<SyntaxToken> {
    n.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| !t.kind().is_trivia())
}

/// A name token as one identifier part (its quoting read by `sql-ident`).
pub(crate) fn ident_of_token(d: DialectId, tok: &SyntaxToken) -> Option<Ident> {
    match tok.kind() {
        SyntaxKind::IDENT | SyntaxKind::WORD | SyntaxKind::QUOTED_IDENT => {
            let q = sql_ident::parse_qualified(d, tok.text())?;
            if q.parts.len() == 1 {
                q.parts.into_iter().next()
            } else {
                None
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// 11. correctness.alias-in-where

struct AliasInWhere;

static ALIAS_IN_WHERE: RuleMeta = meta(
    "correctness.alias-in-where",
    AnalysisLevel::Semantic,
    Severity::Error,
);

/// The `SELECT` core whose `WHERE` holds `col` directly: no query block (a subquery, a derived
/// table) between them.
fn where_core(col: &SyntaxNode) -> Option<ast::SelectCore> {
    let mut n = col.parent()?;
    loop {
        match n.kind() {
            SyntaxKind::WHERE_CLAUSE => return n.parent().and_then(ast::SelectCore::cast),
            SyntaxKind::SELECT_STMT
            | SyntaxKind::SELECT_CORE
            | SyntaxKind::VALUES_STMT
            | SyntaxKind::SUBQUERY_REF
            | SyntaxKind::PAREN_QUERY
            | SyntaxKind::SET_OPERATION => return None,
            _ => n = n.parent()?,
        }
    }
}

impl Rule for AliasInWhere {
    fn meta(&self) -> &'static RuleMeta {
        &ALIAS_IN_WHERE
    }
    /// PostgreSQL, MySQL, MariaDB, SQL Server and Oracle read `WHERE` before the select list;
    /// SQLite resolves a select alias there (and T21 finds it, so the rule would be silent
    /// anyway). The PG-wire forks are not verified.
    fn applies_to(&self, d: &DialectCtx) -> bool {
        matches!(
            d.id,
            DialectId::Postgres
                | DialectId::MySql
                | DialectId::MariaDb
                | DialectId::SqlServer
                | DialectId::Oracle
        )
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::COLUMN_REF]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let d = cx.dialect.id;
        let Some(q) = ast::ColumnRef::cast(node.clone()).and_then(|c| c.qualified_name()) else {
            return;
        };
        let parts: Vec<ast::NameRef> = q.parts().collect();
        let [part] = parts.as_slice() else { return };
        let Some(tok) = first_token(part.syntax()) else {
            return;
        };
        let Some(col) = ident_of_token(d, &tok) else {
            return;
        };
        // ## m5-t32-fr1: MySQL/MariaDB read `_rowid` as the table's integer primary key, which
        // the catalog view does not list as a column.
        if matches!(d, DialectId::MySql | DialectId::MariaDb)
            && col.text.eq_ignore_ascii_case("_rowid")
        {
            return;
        }
        let Some(core) = where_core(node) else { return };
        // The select list's aliases (names only: a string alias is no name WHERE could use).
        let aliased = core
            .target_list()
            .into_iter()
            .flat_map(|l| l.targets())
            .filter_map(|t| t.alias())
            .filter_map(|a| a.name())
            .filter_map(|n| first_token(n.syntax()))
            .filter_map(|t| ident_of_token(d, &t))
            .any(|alias| ident_eq(d, &alias, &col));
        if !aliased {
            return;
        }
        // Certain only when the name is no input column: the server reads `WHERE` before the
        // select list, so the input wins where it has the name.
        if let Lookup::Missing(_) = resolve_name(
            std::slice::from_ref(&col),
            NameKind::Column,
            SyntaxNodePtr::new(node),
            cx.scopes,
            cx.context,
        ) {
            sink.report(
                node.text_range(),
                smallvec![DiagArg::Sql(tok.text().into())],
                SmallVec::new(),
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 12. correctness.identifier-too-long

struct IdentifierTooLong;

static IDENTIFIER_TOO_LONG: RuleMeta = meta(
    "correctness.identifier-too-long",
    AnalysisLevel::Syntax,
    Severity::Warning,
);

impl Rule for IdentifierTooLong {
    fn meta(&self) -> &'static RuleMeta {
        &IDENTIFIER_TOO_LONG
    }
    /// PostgreSQL (`NAMEDATALEN - 1`); the PG-wire forks are not verified.
    fn applies_to(&self, d: &DialectCtx) -> bool {
        d.id == DialectId::Postgres
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::NAME, SyntaxKind::NAME_REF]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let Some(tok) = first_token(node) else { return };
        let Some(ident) = ident_of_token(cx.dialect.id, &tok) else {
            return;
        };
        // The name as the server stores it before truncating: folding keeps the byte length.
        // ## m5-t32-fr1: bytes in the server encoding. ASCII is one byte everywhere; otherwise
        // UTF-8 counts its bytes, a single-byte encoding one per character, and any other or an
        // unknown encoding leaves the length unknown (silent).
        let (bytes, truncated): (usize, std::sync::Arc<str>) = if ident.text.is_ascii() {
            (
                ident.text.len(),
                sql_ident::fold(cx.dialect.id, &ident.text, ident.quoted),
            )
        } else {
            let encoding = cx.catalog.and_then(|c| c.ident_ctx().encoding.clone());
            match encoding.as_deref() {
                Some(e) if e.eq_ignore_ascii_case("UTF8") || e.eq_ignore_ascii_case("UTF-8") => (
                    ident.text.len(),
                    sql_ident::fold(cx.dialect.id, &ident.text, ident.quoted),
                ),
                // One byte per character; an unquoted name's high-bit letters fold by the
                // server's locale, so only a quoted name's shortened form is known.
                Some(e)
                    if ident.quoted
                        && PgEncodingClass::of(e) == Some(PgEncodingClass::SingleByte) =>
                {
                    (
                        ident.text.chars().count(),
                        ident
                            .text
                            .chars()
                            .take(PG_MAX_IDENT_BYTES)
                            .collect::<String>()
                            .into(),
                    )
                }
                _ => return,
            }
        };
        if bytes > PG_MAX_IDENT_BYTES {
            sink.report(
                tok.text_range(),
                smallvec![DiagArg::Sql(tok.text().into()), DiagArg::Sql(truncated)],
                SmallVec::new(),
            );
        }
    }
}
