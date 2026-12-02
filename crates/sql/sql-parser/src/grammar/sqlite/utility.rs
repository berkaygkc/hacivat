//! SQLite utility statements (M5 Task 17): `PRAGMA [schema.]name [= value | (value)]`, `ATTACH
//! [DATABASE] file AS schema [KEY key]`, `DETACH [DATABASE] schema`, `VACUUM [schema] [INTO
//! file]`, `REINDEX [[schema.]name]`, `ANALYZE [[schema.]name]`, `BEGIN [DEFERRED | IMMEDIATE |
//! EXCLUSIVE] [TRANSACTION]`, `COMMIT|END [TRANSACTION]`, `ROLLBACK [TRANSACTION] [TO
//! [SAVEPOINT] name]`, `SAVEPOINT name`, `RELEASE [SAVEPOINT] name`, and `EXPLAIN [QUERY PLAN]
//! statement` (the statement a child node; SQLite's `EXPLAIN` never runs it).

use sql_dialect::kw;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::{STMT_TABLE, at_word, expect_nm, nm_node, nth_is_nm, qualified_nm, reserved};
use crate::ParseErrorCode as E;
use crate::grammar::core::{at_op, expr_or_missing, finish_statement};
use crate::grammar::find_row;
use crate::parser::Parser;

/// The `PRAGMA` row: `PRAGMA_STMT { 'PRAGMA' QUALIFIED_NAME PRAGMA_ASSIGN? }`.
pub(crate) fn pragma_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // PRAGMA
    if nth_is_nm(p, 0) {
        qualified_nm(p);
        if at_op(p, "=") || at_op(p, "==") {
            let m = p.start();
            p.bump();
            pragma_value(p);
            m.complete(p, K::PRAGMA_ASSIGN);
        } else if p.at(K::L_PAREN) {
            let m = p.start();
            p.bump(); // (
            pragma_value(p);
            if !p.eat(K::R_PAREN) {
                p.error(E::MissingRParen);
            }
            m.complete(p, K::PRAGMA_ASSIGN);
        }
    } else {
        p.error(E::ExpectedIdentifier);
    }
    finish_statement(p);
    StmtKind::Pragma
}

/// `PRAGMA_VALUE { 'op'? 'number' | 'ident' | 'string' | 'ON' | 'DELETE' | 'DEFAULT' }`
/// (`nmnum`/`minus_num`: a signed number, a name or a string, three keywords).
fn pragma_value(p: &mut Parser<'_>) {
    let m = p.start();
    let signed = (at_op(p, "+") || at_op(p, "-")) && p.nth(1) == K::NUMBER;
    if signed {
        p.bump();
        p.bump();
    } else if matches!(p.current(), K::NUMBER | K::STRING | K::QUOTED_IDENT)
        || p.at_kw(kw::ON)
        || p.at_kw(kw::DELETE)
        || p.at_kw(kw::DEFAULT)
    {
        p.bump();
    } else if p.current() == K::WORD && !reserved(p.current_text()) {
        p.bump_remap(K::IDENT);
    } else {
        p.error(E::ExpectedExpression);
    }
    m.complete(p, K::PRAGMA_VALUE);
}

/// The `ATTACH` row: `ATTACH_STMT { 'ATTACH' 'DATABASE'? Expr 'AS' Expr ('KEY' Expr)? }`.
pub(crate) fn attach_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // ATTACH
    p.eat_kw(kw::DATABASE);
    expr_or_missing(p);
    if p.expect_kw(kw::AS) {
        expr_or_missing(p);
    } else {
        crate::grammar::core::missing_expr(p);
    }
    if p.at_kw(kw::KEY) {
        p.bump();
        expr_or_missing(p);
    }
    finish_statement(p);
    StmtKind::Attach
}

/// The `DETACH` row: `DETACH_STMT { 'DETACH' 'DATABASE'? Expr }`.
pub(crate) fn detach_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // DETACH
    p.eat_kw(kw::DATABASE);
    expr_or_missing(p);
    finish_statement(p);
    StmtKind::Detach
}

/// The `VACUUM` row: `VACUUM_STMT { 'VACUUM' NAME_REF? ('INTO' Expr)? }`.
pub(crate) fn vacuum_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // VACUUM
    if nth_is_nm(p, 0) {
        nm_node(p, K::NAME_REF);
    }
    if p.at_kw(kw::INTO) {
        p.bump();
        expr_or_missing(p);
    }
    finish_statement(p);
    StmtKind::Vacuum
}

/// The `REINDEX` row: `REINDEX_STMT { 'REINDEX' QUALIFIED_NAME? }`.
pub(crate) fn reindex_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // REINDEX
    if nth_is_nm(p, 0) {
        qualified_nm(p);
    }
    finish_statement(p);
    StmtKind::Reindex
}

/// The `ANALYZE` row: `ANALYZE_STMT { 'ANALYZE' QUALIFIED_NAME? }`.
pub(crate) fn analyze_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // ANALYZE
    if nth_is_nm(p, 0) {
        qualified_nm(p);
    }
    finish_statement(p);
    StmtKind::Analyze
}

/// `TRANSACTION` when it is here (a name after it, which the server ignores, is not read:
/// fail closed).
fn opt_transaction(p: &mut Parser<'_>) {
    p.eat_kw(kw::TRANSACTION);
}

/// The `BEGIN` row: `BEGIN_STMT { 'BEGIN' ('DEFERRED' | 'IMMEDIATE' | 'EXCLUSIVE')?
/// 'TRANSACTION'? }`.
pub(crate) fn begin_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // BEGIN
    if p.at_kw(kw::DEFERRED) || p.at_kw(kw::IMMEDIATE) || p.at_kw(kw::EXCLUSIVE) {
        p.bump();
    }
    opt_transaction(p);
    finish_statement(p);
    StmtKind::Begin
}

/// The `COMMIT` and `END` rows: `COMMIT_STMT { ('COMMIT' | 'END') 'TRANSACTION'? }`.
pub(crate) fn commit_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // COMMIT | END
    opt_transaction(p);
    finish_statement(p);
    StmtKind::Commit
}

/// The `ROLLBACK` row: `ROLLBACK_STMT { 'ROLLBACK' 'TRANSACTION'? ('TO' 'SAVEPOINT'? NAME)? }`.
pub(crate) fn rollback_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // ROLLBACK
    opt_transaction(p);
    if p.at_kw(kw::TO) {
        p.bump();
        p.eat_kw(kw::SAVEPOINT);
        expect_nm(p, K::NAME);
    }
    finish_statement(p);
    StmtKind::Rollback
}

/// The `SAVEPOINT` row: `SAVEPOINT_STMT { 'SAVEPOINT' NAME }`.
pub(crate) fn savepoint_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // SAVEPOINT
    expect_nm(p, K::NAME);
    finish_statement(p);
    StmtKind::Savepoint
}

/// The `RELEASE` row: `RELEASE_STMT { 'RELEASE' 'SAVEPOINT'? NAME }`.
pub(crate) fn release_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // RELEASE
    p.eat_kw(kw::SAVEPOINT);
    expect_nm(p, K::NAME);
    finish_statement(p);
    StmtKind::Release
}

/// The `EXPLAIN` row: `EXPLAIN_STMT { 'EXPLAIN' ('QUERY' 'PLAN')? Stmt }`. The explained
/// statement is read by its own dispatch row (its node, checked against the row's kinds like a
/// top-level statement); `EXPLAIN EXPLAIN …` is an error.
pub(crate) fn explain_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // EXPLAIN
    if at_word(p, "QUERY") && p.nth(1) == K::WORD && p.nth_text(1).eq_ignore_ascii_case("PLAN") {
        p.bump();
        p.bump();
    }
    let first = if p.current() == K::WORD {
        p.current_text()
    } else {
        ""
    };
    let second = if p.nth(1) == K::WORD {
        p.nth_text(1)
    } else {
        ""
    };
    let row = find_row(&STMT_TABLE, first, second).filter(|r| r.kind != StmtKind::Explain);
    let m = p.start();
    match row {
        Some(row) => {
            let kind = (row.parse)(p);
            if kind != StmtKind::Unknown && row.kinds.contains(&kind) {
                m.complete(p, kind.node_kind());
            } else {
                p.error(E::UnexpectedToken);
                m.complete(p, K::ERROR);
            }
        }
        None => {
            p.error(E::UnexpectedToken);
            while !matches!(p.current(), K::EOF | K::SEMICOLON) {
                p.bump();
            }
            m.complete(p, K::ERROR);
        }
    }
    finish_statement(p);
    StmtKind::Explain
}
