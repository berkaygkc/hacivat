//! MySQL's and MariaDB's rows of `statement_head` (P-3, M7's source edits; M5 Task 16): `CREATE
//! [OR REPLACE] [ALGORITHM = …] [DEFINER = …] [SQL SECURITY …] VIEW name …`, `CREATE [OR
//! REPLACE] [DEFINER = …] PROCEDURE|FUNCTION name(params) [RETURNS type] …` and `CREATE [OR
//! REPLACE] [DEFINER = …] TRIGGER name … ON table …`, read without their bodies.
//!
//! The text must be exactly one such statement, lexed cleanly, with no limit hit, no parse error
//! before its body (a view's `AS`, a routine's first characteristic or body, a trigger's body)
//! and nothing after the body: an error inside the body does not hide the head (M7 edits sources
//! whose bodies the grammar may not read).

use sql_dialect::DialectCtx;
use sql_ident::{Ident, QualifiedName, parse_qualified};
use sql_syntax::{StmtKind, SyntaxKind as K, SyntaxNode, SyntaxToken};
use sql_text::TextSize;

use crate::{HeadArg, Limits, ParamMode, ParseErrorCode, ParseMode, StmtHead, parse_statement};

/// The head of `text` when it is exactly one MySQL/MariaDB `CREATE VIEW`, `CREATE FUNCTION`,
/// `CREATE PROCEDURE` or `CREATE TRIGGER`.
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
        ([StmtKind::CreateFunction], K::CREATE_FUNCTION_STMT) => StmtKind::CreateFunction,
        ([StmtKind::CreateProcedure], K::CREATE_PROCEDURE_STMT) => StmtKind::CreateProcedure,
        ([StmtKind::CreateTrigger], K::CREATE_TRIGGER_STMT) => StmtKind::CreateTrigger,
        _ => return None,
    };
    let body = body_start(&stmt, kind)?;
    if p.errors.iter().any(|e| e.range.start() <= body) {
        return None;
    }
    // Junk after the body: the text is not one statement.
    let body_node = match kind {
        StmtKind::CreateView => K::SELECT_STMT,
        StmtKind::CreateTrigger => K::TRIGGER_ACTION,
        _ => K::ROUTINE_BODY,
    };
    if let Some(end) = stmt
        .children()
        .filter(|c| c.kind() == body_node)
        .map(|c| c.text_range().end())
        .last()
        && stmt
            .children()
            .any(|c| c.kind() == K::ERROR && c.text_range().start() >= end)
    {
        return None;
    }
    let or_replace = stmt.children().any(|c| c.kind() == K::OR_REPLACE);
    let names: Vec<SyntaxNode> = stmt
        .children()
        .filter(|c| c.kind() == K::QUALIFIED_NAME && c.text_range().start() < body)
        .collect();
    let name = qualified(names.first()?, ctx)?;
    let trigger_table = if kind == StmtKind::CreateTrigger {
        Some(qualified(names.get(1)?, ctx)?)
    } else {
        None
    };
    let args = match stmt.children().find(|c| c.kind() == K::PARAM_LIST) {
        Some(list) => list
            .children()
            .filter(|c| c.kind() == K::PARAM)
            .map(|param| head_arg(&param, ctx))
            .collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    let returns = stmt
        .children()
        .find(|c| c.kind() == K::RETURNS_CLAUSE)
        .map(|c| c.text_range());
    Some(StmtHead {
        kind,
        or_replace,
        name,
        args,
        returns,
        trigger_table,
    })
}

/// Where the statement's body starts: a view's `AS`, a routine's first characteristic or body,
/// a trigger's action.
fn body_start(stmt: &SyntaxNode, kind: StmtKind) -> Option<TextSize> {
    match kind {
        StmtKind::CreateView => stmt
            .children_with_tokens()
            .find(|e| e.as_token().is_some_and(|t| is_word(t, "AS")))
            .map(|e| e.text_range().start()),
        StmtKind::CreateTrigger => stmt
            .children()
            .find(|c| c.kind() == K::TRIGGER_ACTION)
            .map(|c| c.text_range().start()),
        _ => stmt
            .children()
            .find(|c| matches!(c.kind(), K::ROUTINE_OPTION | K::ROUTINE_BODY))
            .map(|c| c.text_range().start()),
    }
}

fn is_word(t: &SyntaxToken, w: &str) -> bool {
    t.kind() == K::WORD && t.text().eq_ignore_ascii_case(w)
}

/// One parameter: its name, its type's range and its mode (`IN` when a procedure's parameter
/// names none; a function's parameters have none).
fn head_arg(param: &SyntaxNode, ctx: &DialectCtx) -> Option<HeadArg> {
    let mode = param
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| t.kind() == K::WORD)
        .map(|t| t.text().to_ascii_uppercase());
    let mode = match mode.as_deref() {
        None => None,
        Some("IN") => Some(ParamMode::In),
        Some("OUT") => Some(ParamMode::Out),
        Some("INOUT") => Some(ParamMode::InOut),
        Some(_) => return None,
    };
    let name = match param.children().find(|c| c.kind() == K::NAME) {
        Some(n) => Some(ident(&n.first_token()?, ctx)?),
        None => None,
    };
    let type_text = param
        .children()
        .find(|c| c.kind() == K::TYPE_REF)?
        .text_range();
    Some(HeadArg {
        name,
        type_text,
        mode,
    })
}

/// The `QUALIFIED_NAME`'s parts as written: a word as is, a quoted identifier unquoted.
fn qualified(n: &SyntaxNode, ctx: &DialectCtx) -> Option<QualifiedName> {
    let mut out = QualifiedName::default();
    for part in n.children().filter(|c| c.kind() == K::NAME_REF) {
        out.parts.push(ident(&part.first_token()?, ctx)?);
    }
    (!out.parts.is_empty()).then_some(out)
}

/// One name token: an identifier as written, a quoted one unquoted (`` `a``b` `` is `a`b`; a
/// `"…"` name under `ANSI_QUOTES`).
fn ident(t: &SyntaxToken, ctx: &DialectCtx) -> Option<Ident> {
    match t.kind() {
        K::IDENT => Some(Ident {
            text: t.text().into(),
            quoted: false,
        }),
        K::QUOTED_IDENT => {
            let q = parse_qualified(ctx.id, t.text())?;
            let [one] = q.parts.as_slice() else {
                return None;
            };
            Some(one.clone())
        }
        _ => None,
    }
}
