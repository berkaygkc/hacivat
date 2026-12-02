//! The ANSI core grammar shared by PostgreSQL, MySQL/MariaDB and SQLite (SQL-PARSE-02 core; M5
//! Task 4b): the SELECT core with set operations, the expression primaries the Pratt parser
//! (`crate::expr`) builds on, and the INSERT/UPDATE/DELETE core. Tasks 13-17 extend it per
//! dialect; whatever a dialect adds that the core does not read is an error here (Tolerant
//! repairs it, Strict rejects it: fail closed).
//!
//! Shapes are `core.ungram`'s exactly (Strict checks every node against its rule). Every rule
//! that can reach itself again without consuming a list separator goes through
//! [`Parser::nest`] (parentheses, subqueries, `CASE`, `CAST`, function arguments, `IN` lists,
//! type modifiers, subscripts, prefix operators, right-associative operators); left-associative
//! runs and set operations are loops that build flat nodes (R-M5-53).

pub(crate) mod atom;
pub(crate) mod dml;
pub mod recovery;
pub(crate) mod select;

use smallvec::SmallVec;
use sql_dialect::keywords::keyword_lookup_at;
use sql_dialect::{DialectId, KwCategory, kw};
use sql_syntax::{DiagArg, StmtKind, SyntaxKind as K};

use crate::ParseErrorCode as E;
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// The dialect family a rule checks.
pub(crate) fn is_pg(p: &Parser<'_>) -> bool {
    matches!(p.ctx().id, DialectId::Postgres | DialectId::PgWire(_))
}

pub(crate) fn is_mysql(p: &Parser<'_>) -> bool {
    matches!(p.ctx().id, DialectId::MySql | DialectId::MariaDb)
}

pub(crate) fn is_sqlite(p: &Parser<'_>) -> bool {
    p.ctx().id == DialectId::Sqlite
}

/// Whether the token `n` ahead is a word the dialect reserves: PostgreSQL's and MySQL's keyword
/// tables carry the category. MariaDB's and SQLite's tables mark every keyword reserved (their
/// sources have no flag), which would make `id`, `key` or `action` errors, so MariaDB reads
/// MySQL's categories and SQLite the keywords its grammar has no identifier fallback for
/// (`grammar::sqlite::RESERVED`, Task 17); Task 15 refines MariaDB's.
pub(crate) fn nth_reserved(p: &Parser<'_>, n: usize) -> bool {
    p.nth(n) == K::WORD && reserved_word(p.ctx(), p.nth_text(n))
}

// ## m5-t29 (forced edit, ADR 0010 `## m5-t29`): the body of `nth_reserved`, public through
// `sql_parser::is_reserved_word` for the keyword-case normaliser (SQL-FMT-03).
/// Whether the dialect of `ctx` reserves `word` (see [`nth_reserved`]).
pub(crate) fn reserved_word(ctx: &sql_dialect::DialectCtx, word: &str) -> bool {
    match ctx.id {
        // ## m5-t17: SQLite's list is Task 17's (`grammar::sqlite::RESERVED`).
        DialectId::Sqlite => crate::grammar::sqlite::reserved(word),
        // ## m5-t15: MariaDB's own reserved words, version-aware (`grammar::mysql`).
        DialectId::MariaDb => crate::grammar::mysql::mariadb_reserved(word, ctx.version),
        _ => keyword_lookup_at(ctx.id, ctx.version, word)
            .is_some_and(|e| e.category == KwCategory::Reserved),
    }
}

/// Whether the current token is the operator token spelled `op`.
pub(crate) fn at_op(p: &Parser<'_>, op: &str) -> bool {
    p.at(K::OP) && p.current_text() == op
}

/// Whether the token `n` ahead can be a name: a word or a quoted identifier.
pub(crate) fn nth_is_name(p: &Parser<'_>, n: usize) -> bool {
    matches!(
        p.nth(n),
        K::WORD | K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT
    )
}

/// Consumes one name token: a word becomes `IDENT` (a reserved word is reported first when
/// `check_reserved`, alg/11 "reserved keyword in identifier position → error, Tolerant mode
/// still remaps"), a quoted identifier stays as it is.
pub(crate) fn name_token(p: &mut Parser<'_>, check_reserved: bool) {
    if p.current() == K::WORD {
        if check_reserved && nth_reserved(p, 0) {
            let word = p.current_text().to_string();
            p.error_with(
                E::ReservedWordAsIdentifier,
                SmallVec::from_iter([DiagArg::Sql(word.into())]),
            );
        }
        p.bump_remap(K::IDENT);
    } else {
        p.bump();
    }
}

/// `NAME` or `NAME_REF` over one name token (the caller checked [`nth_is_name`]).
pub(crate) fn name_node(p: &mut Parser<'_>, kind: K, check_reserved: bool) -> CompletedMarker {
    let m = p.start();
    name_token(p, check_reserved);
    m.complete(p, kind)
}

/// `QUALIFIED_NAME { NAME_REF ('.' NAME_REF)* }`, flat (R-M5-53), at a name. Stops before a
/// `.` that leads to `*` (the caller's `Star`). A `.` with no name after it stays in the node
/// with `ExpectedIdentifier` (completion's `t.|`).
pub(crate) fn qualified_name(p: &mut Parser<'_>, check_reserved: bool) -> CompletedMarker {
    let m = p.start();
    name_node(p, K::NAME_REF, check_reserved);
    while p.at(K::DOT) && !(p.nth(1) == K::OP && p.nth_text(1) == "*") {
        p.bump();
        if nth_is_name(p, 0) {
            name_node(p, K::NAME_REF, check_reserved);
        } else {
            p.error(E::ExpectedIdentifier);
            break;
        }
    }
    m.complete(p, K::QUALIFIED_NAME)
}

/// A required qualified name: reports `ExpectedIdentifier` when none is here.
pub(crate) fn expect_qualified_name(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    if nth_is_name(p, 0) && !stops_name(p) {
        Some(qualified_name(p, true))
    } else {
        p.error(E::ExpectedIdentifier);
        None
    }
}

/// Whether the current word is a clause keyword that ends a list or a clause (it is never read
/// as a name where one is expected).
pub(crate) fn stops_name(p: &Parser<'_>) -> bool {
    p.nth_kw(0)
        .is_some_and(|k| recovery::CLAUSE_KWS.contains(k) || recovery::ALIAS_STOP.contains(k))
}

/// Whether a bare (no `AS`) alias may start here: a quoted identifier, or a word that is not
/// reserved and not a clause, join or operator keyword.
fn bare_alias_ok(p: &Parser<'_>) -> bool {
    match p.current() {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => !nth_reserved(p, 0) && !stops_name(p),
        _ => false,
    }
}

/// `ALIAS { 'AS'? NAME COLUMN_ALIAS_LIST? }` when one is here; `with_columns` allows the
/// column list (a table alias).
pub(crate) fn opt_alias(p: &mut Parser<'_>, with_columns: bool) {
    let has_as = p.at_kw(kw::AS);
    if !has_as && !bare_alias_ok(p) {
        return;
    }
    let m = p.start();
    if has_as {
        p.bump();
        // After AS any word is a name (PostgreSQL's ColLabel), except a clause keyword: that is
        // a missing alias (completion's `SELECT a AS |FROM t`).
        if nth_is_name(p, 0) && !stops_name(p) {
            name_node(p, K::NAME, false);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    } else {
        name_node(p, K::NAME, true);
    }
    if with_columns && p.at(K::L_PAREN) {
        column_name_list(p, K::COLUMN_ALIAS_LIST, K::NAME);
    }
    m.complete(p, K::ALIAS);
}

/// `kind { '(' (item (',' item)*)? ')' }` of names (`COLUMN_LIST` of `NAME_REF`s,
/// `COLUMN_ALIAS_LIST` of `NAME`s), at `(`.
pub(crate) fn column_name_list(p: &mut Parser<'_>, kind: K, item: K) -> CompletedMarker {
    let m = p.start();
    p.bump(); // (
    if !p.at(K::R_PAREN) {
        loop {
            if nth_is_name(p, 0) && !stops_name(p) {
                name_node(p, item, true);
            } else {
                p.err_recover(
                    E::ExpectedIdentifier,
                    &recovery::LIST_TOKENS,
                    &recovery::CLAUSE_KWS,
                );
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    expect_r_paren(p);
    m.complete(p, kind)
}

/// The empty slot recovery leaves where an expression was expected (`MISSING_EXPR`, a
/// placeholder Strict rejects), with `ExpectedExpression` at the current token.
pub(crate) fn missing_expr(p: &mut Parser<'_>) -> CompletedMarker {
    p.error(E::ExpectedExpression);
    let m = p.start();
    m.complete(p, K::MISSING_EXPR)
}

/// An expression, or the missing slot.
pub(crate) fn expr_or_missing(p: &mut Parser<'_>) -> CompletedMarker {
    match crate::expr::expr(p) {
        Some(m) => m,
        None => missing_expr(p),
    }
}

/// An expression where `DEFAULT` may stand for one (`SET a = DEFAULT`, a `VALUES` row);
/// `DEFAULT(…)` is MySQL's function, a call.
pub(crate) fn expr_or_default(p: &mut Parser<'_>) -> CompletedMarker {
    if p.at_kw(kw::DEFAULT) && p.nth(1) != K::L_PAREN {
        let m = p.start();
        p.bump();
        return m.complete(p, K::DEFAULT_EXPR);
    }
    expr_or_missing(p)
}

/// Consumes `)`, or reports `MissingRParen`. Unless the current token ends a clause (`;`, EOF,
/// a clause keyword), the tokens up to the matching `)` (not past a `;`) become one `ERROR`
/// node and the `)` is consumed (alg/11: `;` is a hard stop that closes every open paren).
pub(crate) fn expect_r_paren(p: &mut Parser<'_>) -> bool {
    if p.eat(K::R_PAREN) {
        return true;
    }
    p.error(E::MissingRParen);
    if at_clause_end(p) {
        return false;
    }
    let m = p.start();
    let mut level = 0u32;
    loop {
        let k = p.current();
        if k == K::EOF || k == K::SEMICOLON {
            break;
        }
        if level == 0 && (matches!(k, K::R_PAREN | K::R_BRACK | K::R_BRACE) || stops_name(p)) {
            break;
        }
        match k {
            K::L_PAREN | K::L_BRACK | K::L_BRACE => level += 1,
            K::R_PAREN | K::R_BRACK | K::R_BRACE => level = level.saturating_sub(1),
            _ => {}
        }
        p.bump();
    }
    m.complete(p, K::ERROR);
    p.eat(K::R_PAREN)
}

/// Whether the current token ends a clause: `;`, EOF, `)` or a clause keyword.
pub(crate) fn at_clause_end(p: &Parser<'_>) -> bool {
    matches!(p.current(), K::EOF | K::SEMICOLON | K::R_PAREN)
        || p.nth_kw(0)
            .is_some_and(|k| recovery::CLAUSE_KWS.contains(k))
}

/// The end of a core statement: anything left before `;` or EOF is one `ERROR` node with
/// `UnexpectedToken` (the statement never ends early, so nothing it did not read is parsed as
/// another statement: `parse_statement` gets one statement from `sql-split`).
///
/// ## m5-t13: a statement rule reached from inside a group (a data-modifying CTE body, which
/// runs its dispatch row's rule one `Parser::nest` level deep) ends at the `)` that closes the
/// group too, so the leftovers never swallow the rest of the outer statement.
pub(crate) fn finish_statement(p: &mut Parser<'_>) {
    let nested = p.depth() > 0;
    let at_end = |p: &Parser<'_>, level: u32| {
        matches!(p.current(), K::EOF | K::SEMICOLON)
            || (nested && level == 0 && p.current() == K::R_PAREN)
    };
    if at_end(p, 0) {
        return;
    }
    p.error(E::UnexpectedToken);
    let m = p.start();
    let mut level = 0u32;
    while !at_end(p, level) {
        match p.current() {
            K::L_PAREN => level += 1,
            K::R_PAREN => level = level.saturating_sub(1),
            _ => {}
        }
        p.bump();
    }
    m.complete(p, K::ERROR);
}

// ## m5-t35-fr1 (R-M5-88, named exception: Task 4b's file)
/// [`finish_statement`] for a tail this grammar does not read: one `NotModelled` at its first
/// token, then the tokens to the statement's end in an `ERROR` node without a second error
/// (Strict refuses it either way).
pub(crate) fn finish_not_modelled(p: &mut Parser<'_>) {
    let nested = p.depth() > 0;
    let at_end = |p: &Parser<'_>, level: u32| {
        matches!(p.current(), K::EOF | K::SEMICOLON)
            || (nested && level == 0 && p.current() == K::R_PAREN)
    };
    if at_end(p, 0) {
        return;
    }
    p.error(E::NotModelled);
    let m = p.start();
    let mut level = 0u32;
    while !at_end(p, level) {
        match p.current() {
            K::L_PAREN => level += 1,
            K::R_PAREN => level = level.saturating_sub(1),
            _ => {}
        }
        p.bump();
    }
    m.complete(p, K::ERROR);
}

/// ## m5-t13: consumes tokens up to the `)` that closes the current group (not past a `;`):
/// an unknown statement inside a CTE body (`grammar::unknown_stmt`).
pub(crate) fn finish_group(p: &mut Parser<'_>) {
    let mut level = 0u32;
    loop {
        match p.current() {
            K::EOF | K::SEMICOLON => break,
            K::R_PAREN if level == 0 => break,
            K::L_PAREN => level += 1,
            K::R_PAREN => level -= 1,
            _ => {}
        }
        p.bump();
    }
}

/// Whether the token `n` ahead starts a query (`SELECT`, `VALUES`, `WITH`, `TABLE`): a `(`
/// before it opens a subquery, not a parenthesised expression.
pub(crate) fn nth_starts_query(p: &Parser<'_>, n: usize) -> bool {
    matches!(
        p.nth_kw(n),
        Some(k) if k == kw::SELECT || k == kw::VALUES || k == kw::WITH || k == kw::TABLE
    )
}

/// The `SELECT` and `(` rows of every dialect's dispatch (Task 4b's core; Tasks 13, 15 and 17
/// replace them with their dialect's rule).
pub(crate) fn select_statement(p: &mut Parser<'_>) -> StmtKind {
    select::select_stmt_children(p);
    finish_statement(p);
    StmtKind::Select
}

/// The `INSERT` rows (core; Tasks 14a, 15, 17 replace them).
pub(crate) fn insert_statement(p: &mut Parser<'_>) -> StmtKind {
    dml::insert(p);
    finish_statement(p);
    StmtKind::Insert
}

/// The `UPDATE` rows (core; Tasks 14a, 15, 17 replace them).
pub(crate) fn update_statement(p: &mut Parser<'_>) -> StmtKind {
    dml::update(p);
    finish_statement(p);
    StmtKind::Update
}

/// The `DELETE` rows (core; Tasks 14a, 15, 17 replace them).
pub(crate) fn delete_statement(p: &mut Parser<'_>) -> StmtKind {
    dml::delete(p);
    finish_statement(p);
    StmtKind::Delete
}
