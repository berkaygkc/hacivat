//! SQLite's rows of `statement_head` (P-3, M7's source edits; M5 Task 17): `CREATE [TEMP] VIEW
//! [IF NOT EXISTS] name …` and `CREATE [TEMP] TRIGGER [IF NOT EXISTS] name … ON table …`, read
//! without their bodies. SQLite has no functions, procedures or `OR REPLACE`, so `or_replace`
//! is `false` and `args`/`returns` are empty.
//!
//! The text must be exactly one such statement, lexed cleanly, with no limit hit, and with no
//! parse error before its body (a view's `AS`, a trigger's `BEGIN`): an error inside the body
//! does not hide the head.

use sql_dialect::{DialectCtx, DialectId};
use sql_ident::{Ident, QualifiedName, parse_qualified};
use sql_syntax::{StmtKind, SyntaxKind as K, SyntaxNode};

use crate::{Limits, ParseErrorCode, ParseMode, StmtHead, parse_statement};

/// The head of `text` when it is exactly one SQLite `CREATE VIEW` or `CREATE TRIGGER`.
pub(crate) fn statement_head(text: &str, ctx: &DialectCtx) -> Option<StmtHead> {
    let p = parse_statement(text, ctx, ParseMode::Tolerant, Limits::EDITOR);
    if p.limits_hit.is_some()
        || p.errors.iter().any(|e| {
            matches!(
                e.code,
                ParseErrorCode::LexError | ParseErrorCode::NotImplemented
            )
        })
    {
        return None;
    }
    let root = SyntaxNode::new_root(p.green.clone());
    let mut statements = root.children();
    let (Some(stmt), None) = (statements.next(), statements.next()) else {
        return None;
    };
    let kind = match (p.stmt_kinds.as_slice(), stmt.kind()) {
        ([StmtKind::CreateView], K::CREATE_VIEW_STMT) => StmtKind::CreateView,
        ([StmtKind::CreateTrigger], K::CREATE_TRIGGER_STMT) => StmtKind::CreateTrigger,
        _ => return None,
    };
    // Where the body starts: the view's `AS`, the trigger's action.
    let body = if kind == StmtKind::CreateView {
        stmt.children_with_tokens()
            .find(|e| {
                e.as_token()
                    .is_some_and(|t| t.kind() == K::WORD && t.text().eq_ignore_ascii_case("AS"))
            })
            .map(|e| e.text_range().start())
    } else {
        stmt.children()
            .find(|c| c.kind() == K::TRIGGER_ACTION)
            .map(|c| c.text_range().start())
    }?;
    if p.errors.iter().any(|e| e.range.start() < body) {
        return None;
    }
    let names: Vec<SyntaxNode> = stmt
        .children()
        .filter(|c| c.kind() == K::QUALIFIED_NAME && c.text_range().start() < body)
        .collect();
    let name = qualified(names.first()?)?;
    let trigger_table = if kind == StmtKind::CreateTrigger {
        Some(qualified(names.get(1)?)?)
    } else {
        None
    };
    Some(StmtHead {
        kind,
        or_replace: false,
        name,
        args: Vec::new(),
        returns: None,
        trigger_table,
    })
}

/// The `QUALIFIED_NAME`'s parts as written: a word as is, a quoted identifier unquoted.
fn qualified(n: &SyntaxNode) -> Option<QualifiedName> {
    let mut out = QualifiedName::default();
    for part in n.children().filter(|c| c.kind() == K::NAME_REF) {
        let t = part.first_token()?;
        let ident = match t.kind() {
            K::IDENT => Ident {
                text: t.text().into(),
                quoted: false,
            },
            K::QUOTED_IDENT => {
                let q = parse_qualified(DialectId::Sqlite, t.text())?;
                let [one] = q.parts.as_slice() else {
                    return None;
                };
                one.clone()
            }
            _ => return None,
        };
        out.parts.push(ident);
    }
    (!out.parts.is_empty()).then_some(out)
}
