//! PostgreSQL queries (M5 Task 13; SQL-PARSE-02 PG): the `SELECT`, `WITH`, `VALUES`, `TABLE`
//! and `(` rows of the dispatch, and every query a PostgreSQL statement holds (subqueries,
//! derived tables, CTE bodies), as the server's grammar reads them (`select_no_parens`,
//! `simple_select`, `table_ref`, `with_clause`):
//!
//! - `SELECT_STMT { WITH_CLAUSE? QueryBody ORDER_BY_CLAUSE? (LIMIT_CLAUSE | FETCH_CLAUSE)?
//!   OFFSET_CLAUSE? LOCKING_CLAUSE* }`, the limit and the locking clauses in either order (as
//!   the server allows), and its checks on a parenthesised body (`(SELECT … ORDER BY 1) ORDER BY
//!   1` is "multiple ORDER BY clauses"; the same for `LIMIT`/`OFFSET`/`FETCH` and `WITH`);
//!   `LIMIT m, n` is an error; `WITH TIES` needs an `ORDER BY`;
//! - `SELECT_CORE { 'SELECT' DISTINCT_CLAUSE? TARGET_LIST? INTO_CLAUSE? FROM_CLAUSE?
//!   WHERE_CLAUSE? GROUP_BY_CLAUSE? HAVING_CLAUSE? WINDOW_CLAUSE? }` (`DISTINCT ON (…)`; no target
//!   list only without `DISTINCT`; `SELECT … INTO t` creates a table, so it is marked
//!   classifier-unsupported and Strict rejects it);
//! - set operations, flat per level (R-M5-53; `INTERSECT` binds tighter);
//! - `FROM` items: tables (`ONLY t`, `t *`, aliases with column lists, `TABLESAMPLE`), derived
//!   tables, `LATERAL` subqueries and functions, functions `WITH ORDINALITY`, joins (`USING (…)
//!   AS j`), parenthesised joins;
//! - `GROUP BY [ALL | DISTINCT]` with `ROLLUP`, `CUBE`, `GROUPING SETS` and `()`; `WINDOW`;
//!   `ORDER BY … USING op`;
//! - `WITH [RECURSIVE]` with `[NOT] MATERIALIZED`, `SEARCH` and `CYCLE`, and data-modifying
//!   CTE bodies: an `INSERT`, `UPDATE`, `DELETE` or `MERGE` body runs **its dispatch row's rule**
//!   (Task 14a's, `dml.rs`), so it is parsed exactly as the statement would be.
//!
//! Every nested query, parenthesised query and grouping set goes through `Parser::nest`.

use sql_dialect::kw;
use sql_dialect::prec::prec_table;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::expr::{call_tail, window_spec};
use super::names::{self, Pos, nth_name_ok, qualified_len};
use crate::ParseErrorCode as E;
use crate::grammar::core::recovery::{CLAUSE_KWS, LIST_TOKENS};
use crate::grammar::core::{
    at_clause_end, at_op, atom, expect_r_paren, expr_or_default, expr_or_missing, finish_statement,
    nth_is_name, nth_starts_query, stops_name,
};
use crate::grammar::find_row;
use crate::marker::CompletedMarker;
use crate::parser::Parser;

// ---------------------------------------------------------------- the dispatch rows

/// The `SELECT` and `(` rows.
pub(crate) fn select_statement(p: &mut Parser<'_>) -> StmtKind {
    select_stmt_children(p);
    finish_statement(p);
    StmtKind::Select
}

/// The `WITH` row: the WITH clause, then a query (`Select`) or a data-modifying statement whose
/// own dispatch row's rule reads the rest (`Insert`, `Update`, `Delete`, `Merge`).
pub(crate) fn with_statement(p: &mut Parser<'_>) -> StmtKind {
    let kind = with_then_statement(p);
    finish_statement(p);
    kind
}

/// The `VALUES` row: `Values`, or `Select` when a set operation or a query clause follows the
/// rows (`VALUES (1) UNION VALUES (2)`, `VALUES (1) ORDER BY 1`).
pub(crate) fn values_statement(p: &mut Parser<'_>) -> StmtKind {
    let m = p.start();
    values_children(p);
    let kind = if query_continues(p) {
        let lhs = m.complete(p, K::VALUES_STMT);
        continue_body(p, lhs);
        StmtKind::Select
    } else {
        m.abandon(p);
        StmtKind::Values
    };
    finish_statement(p);
    kind
}

/// The `TABLE` row: `Table`, or `Select` when a set operation or a query clause follows.
pub(crate) fn table_statement(p: &mut Parser<'_>) -> StmtKind {
    let m = p.start();
    table_children(p);
    let kind = if query_continues(p) {
        let lhs = m.complete(p, K::TABLE_STMT);
        continue_body(p, lhs);
        StmtKind::Select
    } else {
        m.abandon(p);
        StmtKind::Table
    };
    finish_statement(p);
    kind
}

/// After a `VALUES_STMT`/`TABLE_STMT` that a query continues: the set operations and clauses,
/// the statement's children (its node is `SELECT_STMT`).
pub(crate) fn continue_body(p: &mut Parser<'_>, lhs: CompletedMarker) {
    query_expr(p, u8::MAX, Some(lhs), &mut Clauses::default());
    trailing(p, Clauses::default(), false);
}

/// The WITH clause, then what follows it, as the children of the statement node the caller
/// opened (a statement, or a CTE body); answers the statement's kind.
fn with_then_statement(p: &mut Parser<'_>) -> StmtKind {
    with_clause(p);
    if starts_query_body(p) {
        let mut inner = Clauses::default();
        if query_expr(p, u8::MAX, None, &mut inner).is_some() {
            finish_query(p, inner, true);
        } else {
            p.expect_kw(kw::SELECT);
        }
        return StmtKind::Select;
    }
    match dml_head(p) {
        Some(rule) => rule(p),
        None => {
            p.expect_kw(kw::SELECT);
            StmtKind::Select
        }
    }
}

/// The dispatch row's rule of a data-modifying statement at the current token (`INSERT`,
/// `UPDATE`, `DELETE`, `MERGE`: Task 14a's `dml.rs`); a CTE body and a statement after
/// `WITH` reach them through the table, never through a rule of their own.
fn dml_head(p: &Parser<'_>) -> Option<crate::parser::StmtFn> {
    // `at_kw`: Probe mode offers the heads after a WITH clause.
    if !(p.at_kw(kw::INSERT) || p.at_kw(kw::UPDATE) || p.at_kw(kw::DELETE) || p.at_kw(kw::MERGE)) {
        return None;
    }
    let second = if p.nth(1) == K::WORD {
        p.nth_text(1)
    } else {
        ""
    };
    find_row(&super::STMT_TABLE, p.current_text(), second).map(|row| row.parse)
}

/// Whether a query body starts here: `SELECT`, `VALUES`, `TABLE` or `(`.
fn starts_query_body(p: &Parser<'_>) -> bool {
    p.at(K::L_PAREN) || p.at_kw(kw::SELECT) || p.at_kw(kw::VALUES) || p.at_kw(kw::TABLE)
}

// ---------------------------------------------------------------- queries

/// The clauses a query held, for the server's checks on a parenthesised body
/// (`insertSelectOptions`: "multiple ORDER BY / LIMIT / OFFSET / WITH clauses not allowed").
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Clauses {
    with: bool,
    order: bool,
    limit: bool,
    /// ## m5-t13-fr1 (review M4): `FETCH … WITH TIES` and `SKIP LOCKED` never go together.
    ties: bool,
    skip_locked: bool,
}

/// `SELECT_STMT { … }` as a node (a subquery, a derived table, a CTE body).
pub(crate) fn select_stmt_node(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    select_stmt_children(p);
    m.complete(p, K::SELECT_STMT)
}

/// The children of a `SELECT_STMT`: `WITH`, the body, the ordering, limit and locking clauses;
/// answers the clauses it held.
pub(crate) fn select_stmt_children(p: &mut Parser<'_>) -> Clauses {
    let with = p.at_kw(kw::WITH);
    if with {
        with_clause(p);
    }
    let mut inner = Clauses::default();
    if query_expr(p, u8::MAX, None, &mut inner).is_none() {
        p.expect_kw(kw::SELECT);
        inner = Clauses::default();
    }
    finish_query(p, inner, with)
}

/// After a query's body: the server's check that a parenthesised body and its query do not both
/// have a WITH clause ("multiple WITH clauses"), then [`trailing`].
fn finish_query(p: &mut Parser<'_>, inner: Clauses, with: bool) -> Clauses {
    if with && inner.with {
        p.error(E::UnexpectedToken);
    }
    trailing(p, inner, with)
}

/// Whether a set operation or a query clause continues a query here.
pub(crate) fn query_continues(p: &Parser<'_>) -> bool {
    peek_set_op(p).is_some()
        || p.at_kw(kw::ORDER)
        || p.at_kw(kw::LIMIT)
        || p.at_kw(kw::OFFSET)
        || p.at_kw(kw::FETCH)
        || p.at_kw(kw::FOR)
}

/// After a `PAREN_QUERY` in an expression (`((SELECT 1) UNION (SELECT 2))`): the set operations
/// and clauses, wrapped with it in a `SELECT_STMT`; `inner` is what the parenthesised query held
/// (`((SELECT 1 ORDER BY 1) ORDER BY 1)` is "multiple ORDER BY clauses").
pub(crate) fn continue_query(p: &mut Parser<'_>, paren: CompletedMarker, inner: Clauses) {
    let mut inner = inner;
    let body = query_expr(p, u8::MAX, Some(paren), &mut inner).unwrap_or(paren);
    let s = body.precede(p);
    trailing(p, inner, false);
    s.complete(p, K::SELECT_STMT);
}

/// `SELECT_STMT { … }` as a node, and the clauses it held.
pub(crate) fn select_stmt_node_clauses(p: &mut Parser<'_>) -> Clauses {
    let m = p.start();
    let c = select_stmt_children(p);
    m.complete(p, K::SELECT_STMT);
    c
}

/// `ORDER BY`, then the limit and the locking clauses in either order (the server's
/// `select_no_parens`): `inner` is what a sole parenthesised body held, `with` whether this
/// query has a WITH clause.
fn trailing(p: &mut Parser<'_>, inner: Clauses, with: bool) -> Clauses {
    let mut c = Clauses {
        with: with || inner.with,
        ..inner
    };
    if p.at_kw(kw::ORDER) {
        if c.order {
            p.error(E::UnexpectedToken);
        }
        order_by(p);
        c.order = true;
    }
    if p.at_kw(kw::FOR) {
        c.skip_locked |= locking_clauses(p);
        select_limit(p, &mut c);
    } else {
        let limited = select_limit(p, &mut c);
        if limited {
            c.skip_locked |= locking_clauses(p);
        }
    }
    if c.ties && c.skip_locked {
        // "SKIP LOCKED and WITH TIES options cannot be used together".
        p.error(E::UnexpectedToken);
    }
    c
}

/// The server's `select_limit`: `LIMIT`/`FETCH` then an optional `OFFSET`, or `OFFSET` then an
/// optional `LIMIT`/`FETCH`; answers whether one was read.
fn select_limit(p: &mut Parser<'_>, c: &mut Clauses) -> bool {
    let at_limit = |p: &Parser<'_>| p.at_kw(kw::LIMIT) || p.at_kw(kw::FETCH);
    if !(at_limit(p) || p.at_kw(kw::OFFSET)) {
        return false;
    }
    if c.limit {
        // A parenthesised body already had one: "multiple LIMIT/OFFSET clauses".
        p.error(E::UnexpectedToken);
    }
    if at_limit(p) {
        limit_or_fetch(p, c);
        if p.at_kw(kw::OFFSET) {
            offset_clause(p);
        }
    } else {
        offset_clause(p);
        if at_limit(p) {
            limit_or_fetch(p, c);
        }
    }
    c.limit = true;
    true
}

fn limit_or_fetch(p: &mut Parser<'_>, c: &mut Clauses) {
    if p.at_kw(kw::LIMIT) {
        limit_clause(p);
    } else {
        c.ties |= fetch_clause(p, c.order);
    }
}

/// The set-operation level of the current word in PostgreSQL (`UNION`, `INTERSECT`, `EXCEPT`).
fn peek_set_op(p: &Parser<'_>) -> Option<u8> {
    if p.current() != K::WORD {
        return None;
    }
    prec_table(p.ctx().id)?.set_op_level(p.current_text())
}

/// Consumes a set operator and its `ALL`/`DISTINCT`.
fn bump_set_op(p: &mut Parser<'_>) {
    p.bump();
    if p.at_kw(kw::ALL) || p.at_kw(kw::DISTINCT) {
        p.bump();
    }
}

/// A query body with set operations (flat per level, R-M5-53), after `read` when it was read
/// already; `inner` keeps what a sole parenthesised body held (reset when set operations
/// follow). One small function, so a set-operation level costs little stack (R-M5-64).
fn query_expr(
    p: &mut Parser<'_>,
    max_level: u8,
    read: Option<CompletedMarker>,
    inner: &mut Clauses,
) -> Option<CompletedMarker> {
    let first = match read {
        Some(m) => m,
        None => query_primary(p, inner)?,
    };
    let mut lhs = first;
    while let Some(level) = peek_set_op(p) {
        if level > max_level {
            break;
        }
        let m = lhs.precede(p);
        while peek_set_op(p) == Some(level) {
            bump_set_op(p);
            if query_expr(p, level - 1, None, &mut Clauses::default()).is_none() {
                p.expect_kw(kw::SELECT);
            }
        }
        lhs = m.complete(p, K::SET_OPERATION);
    }
    if lhs != first {
        *inner = Clauses::default();
    }
    Some(lhs)
}

/// One operand of a query: `SELECT_CORE`, `VALUES_STMT`, `TABLE_STMT` or `PAREN_QUERY`.
fn query_primary(p: &mut Parser<'_>, inner: &mut Clauses) -> Option<CompletedMarker> {
    if p.at_kw(kw::SELECT) {
        return Some(select_core(p));
    }
    if p.at(K::L_PAREN) {
        return Some(paren_query(p, inner));
    }
    let values = p.at_kw(kw::VALUES);
    if !(values || p.at_kw(kw::TABLE)) {
        return None;
    }
    let m = p.start();
    if values {
        values_children(p);
        Some(m.complete(p, K::VALUES_STMT))
    } else {
        table_children(p);
        Some(m.complete(p, K::TABLE_STMT))
    }
}

/// `PAREN_QUERY { '(' SELECT_STMT ')' }` at `(`, one nesting level; `inner` gets what the
/// query held.
fn paren_query(p: &mut Parser<'_>, inner: &mut Clauses) -> CompletedMarker {
    let m = p.start();
    // ## m5-t13-fr1, R-M5-65: a query level.
    if let Some(c) = p.nest_query(|p| {
        p.bump(); // (
        let c = select_stmt_node_clauses(p);
        expect_r_paren(p);
        c
    }) {
        *inner = c;
    }
    m.complete(p, K::PAREN_QUERY)
}

/// `'VALUES' VALUES_ROW (',' VALUES_ROW)*`, each row `VALUES_ROW { '(' Expr (',' Expr)* ')' }`
/// (one nesting level; `DEFAULT` allowed; an empty row is an error).
pub(crate) fn values_children(p: &mut Parser<'_>) {
    p.bump(); // VALUES
    loop {
        let r = p.start();
        if p.at(K::L_PAREN) {
            let _ = p.nest(|p| {
                p.bump(); // (
                if p.at(K::R_PAREN) {
                    p.error(E::ExpectedExpression);
                } else {
                    loop {
                        expr_or_default(p);
                        if !p.eat(K::COMMA) {
                            break;
                        }
                    }
                }
                expect_r_paren(p);
            });
        } else {
            p.error(E::UnexpectedToken);
        }
        r.complete(p, K::VALUES_ROW);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `'TABLE' 'ONLY'? QUALIFIED_NAME '*'?`.
fn table_children(p: &mut Parser<'_>) {
    p.bump(); // TABLE
    let only = p.eat_kw(kw::ONLY);
    relation_name(p);
    if !only && at_op(p, "*") {
        p.bump();
    }
}

/// A relation's `QUALIFIED_NAME` (a `ColId` first), or `ExpectedIdentifier`.
pub(crate) fn relation_name(p: &mut Parser<'_>) -> bool {
    if nth_is_name(p, 0) && !stops_name(p) {
        relation_qualified_name(p);
        true
    } else {
        p.error(E::ExpectedIdentifier);
        false
    }
}

/// A relation's `QUALIFIED_NAME` (a `ColId` first) at a name: `db.schema.table` at most
/// (## m5-t13-fr1, review M3: the server's "improper qualified name (too many dotted
/// names)").
fn relation_qualified_name(p: &mut Parser<'_>) {
    if qualified_len(p, 0) > 5 {
        p.error(E::UnexpectedToken);
    }
    names::qualified_name(p, Pos::ColId);
}

/// `SELECT_CORE { … }` at `SELECT`.
fn select_core(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(); // SELECT
    let distinct = (p.at_kw(kw::DISTINCT) || p.at_kw(kw::ALL)) && distinct_clause(p);
    target_list(p, distinct);
    if p.at_kw(kw::INTO) {
        into_clause(p);
    }
    if p.at_kw(kw::FROM) {
        from_clause(p);
    }
    if p.at_kw(kw::WHERE) {
        expr_clause(p, K::WHERE_CLAUSE);
    }
    if p.at_kw(kw::GROUP) {
        group_by(p);
    }
    if p.at_kw(kw::HAVING) {
        expr_clause(p, K::HAVING_CLAUSE);
    }
    if p.at_kw(kw::WINDOW) {
        window_clause(p);
    }
    m.complete(p, K::SELECT_CORE)
}

/// `DISTINCT_CLAUSE { 'ALL' | 'DISTINCT' DISTINCT_ON? }` at `ALL` or `DISTINCT`; answers
/// whether it is `DISTINCT` (a target list is then required).
fn distinct_clause(p: &mut Parser<'_>) -> bool {
    let d = p.start();
    let distinct = p.at_kw(kw::DISTINCT);
    p.bump();
    if distinct && p.at_kw(kw::ON) {
        let o = p.start();
        p.bump(); // ON
        let _ = p.nest(|p| {
            if p.expect(K::L_PAREN, E::UnexpectedToken) {
                loop {
                    expr_or_missing(p);
                    if !p.eat(K::COMMA) {
                        break;
                    }
                }
                expect_r_paren(p);
            }
        });
        o.complete(p, K::DISTINCT_ON);
    }
    d.complete(p, K::DISTINCT_CLAUSE);
    distinct
}

/// `TARGET_LIST { TARGET (',' TARGET)* }`; none at all is allowed unless `DISTINCT` came first
/// (`SELECT FROM t`, `SELECT;`). A comma before the end of the list is `TrailingComma`.
pub(crate) fn target_list(p: &mut Parser<'_>, required: bool) {
    // ## m5-t14c: `INSERT … SELECT RETURNING …` (an empty target list before the INSERT's
    // `RETURNING`, a reserved word).
    if at_clause_end(p) || p.at_kw(kw::INTO) || p.at_kw(kw::RETURNING) {
        if required {
            p.error(E::ExpectedExpression);
        }
        return;
    }
    let m = p.start();
    loop {
        target(p);
        if !p.at(K::COMMA) {
            break;
        }
        if nth_ends_clause(p, 1) {
            p.error(E::TrailingComma);
        }
        p.bump(); // ,
    }
    m.complete(p, K::TARGET_LIST);
}

/// `TARGET { STAR | Expr ALIAS? }`: `AS` any word (`ColLabel`), or a bare label.
fn target(p: &mut Parser<'_>) {
    let m = p.start();
    if atom::star_ahead(p) && !super::expr::qualified_star_in_expr(p) {
        star(p);
    } else {
        expr_or_missing(p);
        target_alias(p);
    }
    m.complete(p, K::TARGET);
}

/// `STAR { (QUALIFIED_NAME '.')? '*' }` (`t.*`: the name a `ColId`).
pub(crate) fn star(p: &mut Parser<'_>) {
    let m = p.start();
    if !at_op(p, "*") {
        names::qualified_name(p, Pos::ColId);
        p.bump(); // .
    }
    p.bump(); // *
    m.complete(p, K::STAR);
}

/// A target's `ALIAS { 'AS'? NAME }`. After `AS` any word is the label; a clause keyword is
/// the label only when the target ends after it (`SELECT 1 AS from`, but `SELECT a AS FROM t` is
/// a missing label: completion's `SELECT a AS |FROM t`). Without `AS`, a bare label.
fn target_alias(p: &mut Parser<'_>) {
    if p.at_kw(kw::AS) {
        let m = p.start();
        p.bump();
        let clause = stops_name(p);
        if nth_is_name(p, 0) && (!clause || nth_ends_clause(p, 1) || p.nth_at_kw(1, kw::INTO)) {
            names::name_node(p, K::NAME, Pos::ColLabel);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        m.complete(p, K::ALIAS);
        return;
    }
    let bare = match p.current() {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => nth_name_ok(p, 0, Pos::BareLabel) && !stops_name(p),
        _ => false,
    };
    if bare {
        let m = p.start();
        names::name_node(p, K::NAME, Pos::BareLabel);
        m.complete(p, K::ALIAS);
    }
}

/// `INTO_CLAUSE { 'INTO' INTO_TABLE }`: `SELECT … INTO [TEMP | TEMPORARY | UNLOGGED] [TABLE] t`
/// creates a table, so the clause is marked classifier-unsupported (Strict rejects it; the
/// classifier must never read it as a plain query).
fn into_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.flag_classifier_unsupported();
    p.bump(); // INTO
    let t = p.start();
    if p.at_kw(kw::LOCAL) || p.at_kw(kw::GLOBAL) {
        p.err_and_bump(E::UnsupportedFeature);
    }
    if p.at_kw(kw::TEMPORARY) || p.at_kw(kw::TEMP) || p.at_kw(kw::UNLOGGED) {
        p.bump();
    }
    p.eat_kw(kw::TABLE);
    relation_name(p);
    t.complete(p, K::INTO_TABLE);
    m.complete(p, K::INTO_CLAUSE);
}

/// `kind { 'KW' Expr }` (`WHERE`, `HAVING`), at the keyword.
pub(crate) fn expr_clause(p: &mut Parser<'_>, kind: K) {
    let m = p.start();
    p.bump();
    expr_or_missing(p);
    m.complete(p, kind);
}

// ---------------------------------------------------------------- FROM

/// `FROM_CLAUSE { 'FROM' FromItem (',' FromItem)* }`.
pub(crate) fn from_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // FROM
    loop {
        if from_item(p).is_none() {
            p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::FROM_CLAUSE);
}

/// Whether a join operator starts here.
fn at_join(p: &Parser<'_>) -> bool {
    let Some(k) = p.nth_kw(0) else { return false };
    k == kw::JOIN
        || k == kw::INNER
        || k == kw::LEFT
        || k == kw::RIGHT
        || k == kw::FULL
        || k == kw::CROSS
        || k == kw::NATURAL
}

/// A `FromItem` with its joins: `JOIN_EXPR { lhs JOIN_TYPE rhs JoinConstraint? }`, left-deep;
/// every join but `CROSS` and `NATURAL` needs `ON` or `USING`, and those two take none.
pub(crate) fn from_item(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    from_item_flagged(p).map(|(m, _)| m)
}

/// [`from_item`], also answering whether the item is a parenthesised join with an alias and no
/// join after it (the server's `table_ref`, never a `joined_table`).
fn from_item_flagged(p: &mut Parser<'_>) -> Option<(CompletedMarker, bool)> {
    let (lhs, aliased) = from_primary(p)?;
    if !at_join(p) {
        return Some((lhs, aliased));
    }
    Some((joins(p, lhs), false))
}

/// The joins after `lhs`, left-deep. ## m5-t14c: a qualified join whose right side is followed
/// by another join before its `ON`/`USING` nests that join on the right (`a JOIN b JOIN c ON x
/// ON y` is `a JOIN (b JOIN c ON x) ON y`, the server's `table_ref: joined_table`), one nesting
/// level each.
fn joins(p: &mut Parser<'_>, mut lhs: CompletedMarker) -> CompletedMarker {
    while at_join(p) {
        let m = lhs.precede(p);
        let unconstrained = join_type(p);
        match from_primary(p) {
            Some((rhs, _)) if !unconstrained && at_join(p) => {
                let _ = p.nest(|p| joins(p, rhs));
            }
            Some(_) => {}
            None => p.error(E::ExpectedIdentifier),
        }
        if !unconstrained {
            if p.at_kw(kw::ON) {
                let c = p.start();
                p.bump();
                expr_or_missing(p);
                c.complete(p, K::ON_CONSTRAINT);
            } else if p.at_kw(kw::USING) && p.nth(1) == K::L_PAREN {
                let c = p.start();
                p.bump();
                name_list(p, K::COLUMN_LIST, K::NAME_REF);
                if p.at_kw(kw::AS) {
                    p.bump();
                    if nth_is_name(p, 0) {
                        names::name_node(p, K::NAME, Pos::ColId);
                    } else {
                        p.error(E::ExpectedIdentifier);
                    }
                }
                c.complete(p, K::USING_CONSTRAINT);
            } else {
                p.expect_kw(kw::ON);
            }
        }
        lhs = m.complete(p, K::JOIN_EXPR);
    }
    lhs
}

/// `JOIN_TYPE { 'NATURAL'? ('INNER' | 'CROSS' | ('LEFT' | 'RIGHT' | 'FULL') 'OUTER'?)? 'JOIN'
/// }`; answers whether the join takes no condition (`CROSS`, `NATURAL`).
fn join_type(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    let natural = p.eat_kw(kw::NATURAL);
    let inner = p.eat_kw(kw::INNER);
    let cross = !natural && !inner && p.eat_kw(kw::CROSS);
    if !inner && !cross && (p.at_kw(kw::LEFT) || p.at_kw(kw::RIGHT) || p.at_kw(kw::FULL)) {
        p.bump();
        p.eat_kw(kw::OUTER);
    }
    p.expect_kw(kw::JOIN);
    m.complete(p, K::JOIN_TYPE);
    natural || cross
}

/// One table source: `TABLE_REF`, `FUNCTION_REF`, `SUBQUERY_REF` or `PAREN_FROM_ITEM` (a
/// parenthesised join: the server's grammar has no parenthesised single table); answers whether
/// it is a parenthesised join with an alias (## m5-t14c).
fn from_primary(p: &mut Parser<'_>) -> Option<(CompletedMarker, bool)> {
    let mut aliased = false;
    let m = from_primary_inner(p, &mut aliased)?;
    Some((m, aliased))
}

fn from_primary_inner(p: &mut Parser<'_>, aliased: &mut bool) -> Option<CompletedMarker> {
    if p.at(K::L_PAREN) {
        // A derived table when a query starts after the run of `(` (a bounded look ahead).
        let mut n = 1;
        while n < 32 && p.nth(n) == K::L_PAREN {
            n += 1;
        }
        // ## m5-t14c: `((SELECT …) a JOIN …)` is a parenthesised join whose first item is a
        // derived table, not a derived table.
        let query = nth_starts_query(p, n) && !(n > 1 && paren_join_after_group(p));
        let m = p.start();
        let inside = |p: &mut Parser<'_>| {
            p.bump(); // (
            if query {
                select_stmt_node(p);
                expect_r_paren(p);
                K::SUBQUERY_REF
            } else {
                match from_item_flagged(p) {
                    // ## m5-t14c: an aliased parenthesised join is a `table_ref`, not a
                    // `joined_table` (`((a JOIN b) x)` is an error).
                    Some((inner, false))
                        if matches!(inner.kind(), K::JOIN_EXPR | K::PAREN_FROM_ITEM) => {}
                    Some(_) => p.error(E::UnexpectedToken),
                    None => p.error(E::ExpectedIdentifier),
                }
                expect_r_paren(p);
                K::PAREN_FROM_ITEM
            }
        };
        // ## m5-t13-fr1, R-M5-65: a derived table is a query level.
        let kind = if query {
            p.nest_query(inside)
        } else {
            p.nest(inside)
        };
        let kind = kind.unwrap_or(K::PAREN_FROM_ITEM);
        if kind == K::SUBQUERY_REF {
            table_alias(p);
        } else if at_table_alias(p) {
            // ## m5-t14c: `'(' joined_table ')' alias_clause`.
            table_alias(p);
            *aliased = true;
        }
        return Some(m.complete(p, kind));
    }
    // ## m5-t14c: `[LATERAL] JSON_TABLE (…)`, `[LATERAL] XMLTABLE (…)`.
    if super::special::at_table_function(p, 0)
        || (p.at_kw(kw::LATERAL) && super::special::at_table_function(p, 1))
    {
        return Some(super::special::table_function(p));
    }
    if p.at_kw(kw::LATERAL) {
        let m = p.start();
        p.bump(); // LATERAL
        if p.at(K::L_PAREN) {
            // ## m5-t13-fr1, R-M5-65: a query level.
            let _ = p.nest_query(|p| {
                p.bump(); // (
                select_stmt_node(p);
                expect_r_paren(p);
            });
            table_alias(p);
            return Some(m.complete(p, K::SUBQUERY_REF));
        }
        if p.at_kw(kw::ROWS) && p.nth_at_kw(1, kw::FROM) && p.nth(2) == K::L_PAREN {
            rows_from(p);
            ordinality(p);
            func_alias(p);
            return Some(m.complete(p, K::FUNCTION_REF));
        }
        if nth_is_name(p, 0) && p.nth(qualified_len(p, 0)) == K::L_PAREN {
            function_call(p);
            ordinality(p);
            func_alias(p);
            return Some(m.complete(p, K::FUNCTION_REF));
        }
        p.error(E::UnexpectedToken);
        return Some(m.complete(p, K::SUBQUERY_REF));
    }
    if p.at_kw(kw::ROWS) && p.nth_at_kw(1, kw::FROM) && p.nth(2) == K::L_PAREN {
        // ## m5-t14c: `ROWS FROM (f(…) [AS (…)], …) [WITH ORDINALITY] [alias]`.
        let m = p.start();
        rows_from(p);
        ordinality(p);
        func_alias(p);
        return Some(m.complete(p, K::FUNCTION_REF));
    }
    if p.at_kw(kw::ONLY) {
        let m = p.start();
        p.bump(); // ONLY
        // `ONLY (t)` has no place in the tree. ## m5-t35-fr2: not read, its brackets taken (one
        // note, no follow-on error).
        let paren = p.at(K::L_PAREN);
        if paren {
            p.err_and_bump(E::NotModelled);
        }
        relation_name(p);
        if paren {
            p.eat(K::R_PAREN);
        }
        table_alias(p);
        table_sample(p);
        return Some(m.complete(p, K::TABLE_REF));
    }
    if nth_is_name(p, 0) && !stops_name(p) {
        if p.nth(qualified_len(p, 0)) == K::L_PAREN {
            let m = p.start();
            function_call(p);
            ordinality(p);
            func_alias(p);
            return Some(m.complete(p, K::FUNCTION_REF));
        }
        let m = p.start();
        relation_qualified_name(p);
        if at_op(p, "*") {
            p.bump();
        }
        table_alias(p);
        table_sample(p);
        return Some(m.complete(p, K::TABLE_REF));
    }
    None
}

/// A function in `FROM`: `CALL_EXPR { QUALIFIED_NAME ARG_LIST }` (no `FILTER`, `OVER` or
/// `WITHIN GROUP`: the server's `func_expr_windowless`).
fn function_call(p: &mut Parser<'_>) {
    let m = p.start();
    let len = qualified_len(p, 0);
    names::qualified_name(p, if len == 1 { Pos::TypeFunc } else { Pos::ColId });
    call_tail(p, false);
    m.complete(p, K::CALL_EXPR);
}

/// `WITH ORDINALITY` after a function.
fn ordinality(p: &mut Parser<'_>) {
    if p.at_kw(kw::WITH) && p.nth_at_kw(1, kw::ORDINALITY) {
        p.bump();
        p.bump();
    }
}

/// ## m5-t14c: whether the group the token 1 ahead opens (a `(`) is followed by an alias or a
/// join inside the current `(`: then that `(` holds a join (a bounded look ahead of 4,096).
fn paren_join_after_group(p: &Parser<'_>) -> bool {
    let mut level = 0u32;
    let mut n = 1;
    while n < 4096 {
        match p.nth(n) {
            K::EOF | K::SEMICOLON => return false,
            K::L_PAREN => level += 1,
            K::R_PAREN => {
                // ## m5-t14c-fr1: never below zero (an unmatched closer ends the look ahead).
                level = level.saturating_sub(1);
                if level == 0 {
                    let after = n + 1;
                    return p.nth_at_kw(after, kw::AS)
                        || p.nth_at_kw(after, kw::JOIN)
                        || p.nth_at_kw(after, kw::INNER)
                        || p.nth_at_kw(after, kw::LEFT)
                        || p.nth_at_kw(after, kw::RIGHT)
                        || p.nth_at_kw(after, kw::FULL)
                        || p.nth_at_kw(after, kw::CROSS)
                        || p.nth_at_kw(after, kw::NATURAL)
                        || (nth_is_name(p, after)
                            && nth_name_ok(p, after, Pos::ColId)
                            && !p.nth_at_kw(after, kw::UNION)
                            && !p.nth_at_kw(after, kw::EXCEPT)
                            && !p.nth_at_kw(after, kw::INTERSECT)
                            && !p.nth_at_kw(after, kw::ORDER)
                            && !p.nth_at_kw(after, kw::LIMIT)
                            && !p.nth_at_kw(after, kw::OFFSET)
                            && !p.nth_at_kw(after, kw::FETCH)
                            && !p.nth_at_kw(after, kw::FOR)
                            && !p.nth_at_kw(after, kw::WITH));
                }
            }
            _ => {}
        }
        n += 1;
    }
    false
}

/// ## m5-t14c: `ROWS_FROM { 'ROWS' 'FROM' '(' ROWS_FROM_ITEM (',' …)* ')' }`, each
/// `ROWS_FROM_ITEM { CALL_EXPR ('AS' TABLE_ELEMENT_LIST)? }` (`rowsfrom_item: func_expr_windowless
/// opt_col_def_list`), at `ROWS FROM (`; one nesting level.
fn rows_from(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ROWS
    p.bump(); // FROM
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let i = p.start();
            if nth_is_name(p, 0) && p.nth(qualified_len(p, 0)) == K::L_PAREN {
                function_call(p);
            } else {
                p.error(E::ExpectedIdentifier);
            }
            if p.at_kw(kw::AS) && p.nth(1) == K::L_PAREN {
                p.bump(); // AS
                column_defs(p);
            }
            i.complete(p, K::ROWS_FROM_ITEM);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::ROWS_FROM);
}

/// ## m5-t14c: a function's `func_alias_clause`: a table alias, `AS (column definitions)`, or an
/// alias with column definitions (`AS t (a int, b text)`, `t (a int)`) as a `TABLE_ELEMENT_LIST`
/// after the `ALIAS`.
fn func_alias(p: &mut Parser<'_>) {
    if p.at_kw(kw::AS) && p.nth(1) == K::L_PAREN {
        p.bump(); // AS
        column_defs(p);
        return;
    }
    table_alias_with(p, true);
}

/// Whether the `(` at the token `n` ahead opens column definitions (`(a int, …)`), not names.
fn column_defs_at(p: &Parser<'_>, n: usize) -> bool {
    p.nth(n) == K::L_PAREN
        && nth_is_name(p, n + 1)
        && !matches!(p.nth(n + 2), K::COMMA | K::R_PAREN)
}

/// `TABLE_ELEMENT_LIST { '(' COLUMN_DEF (',' COLUMN_DEF)* ')' }` of `name type [COLLATE c]`
/// (`TableFuncElementList`), at `(`, one nesting level.
fn column_defs(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let c = p.start();
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
                names::name_node(p, K::NAME, Pos::ColId);
            } else {
                p.error(E::ExpectedIdentifier);
            }
            super::types::type_ref(p);
            if p.at_kw(kw::COLLATE) {
                let k = p.start();
                let cc = p.start();
                p.bump(); // COLLATE
                if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
                    names::qualified_name(p, Pos::ColId);
                } else {
                    p.error(E::ExpectedIdentifier);
                }
                cc.complete(p, K::COLLATE_CONSTRAINT);
                k.complete(p, K::COLUMN_CONSTRAINT);
            }
            c.complete(p, K::COLUMN_DEF);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::TABLE_ELEMENT_LIST);
}

/// ## m5-t14c: whether a table alias starts here (`AS`, or a bare `ColId` that does not continue
/// the `FROM` clause).
fn at_table_alias(p: &Parser<'_>) -> bool {
    p.at_kw(kw::AS)
        || match p.current() {
            K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
            K::WORD => nth_name_ok(p, 0, Pos::ColId) && !stops_name(p),
            _ => false,
        }
}

/// A table's `ALIAS { 'AS'? NAME COLUMN_ALIAS_LIST? }`: a `ColId` with or without `AS`, never a
/// word that can continue the `FROM` clause.
pub(crate) fn table_alias(p: &mut Parser<'_>) {
    table_alias_with(p, false);
}

/// [`table_alias`]; `coldefs`: a `(` that opens column definitions ends the `ALIAS` and is read
/// as a `TABLE_ELEMENT_LIST` after it (a function's alias).
fn table_alias_with(p: &mut Parser<'_>, coldefs: bool) {
    let has_as = p.at_kw(kw::AS);
    let bare_ok = match p.current() {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => nth_name_ok(p, 0, Pos::ColId) && !stops_name(p),
        _ => false,
    };
    if !has_as && !bare_ok {
        return;
    }
    let m = p.start();
    if has_as {
        p.bump();
        if nth_is_name(p, 0) && !(p.current() == K::WORD && stops_name(p)) {
            names::name_node(p, K::NAME, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    } else {
        names::name_node(p, K::NAME, Pos::ColId);
    }
    if coldefs && column_defs_at(p, 0) {
        m.complete(p, K::ALIAS);
        column_defs(p);
        return;
    }
    if p.at(K::L_PAREN) {
        name_list(p, K::COLUMN_ALIAS_LIST, K::NAME);
    }
    m.complete(p, K::ALIAS);
}

/// `kind { '(' item (',' item)* ')' }` of `ColId` names (`COLUMN_LIST` of `NAME_REF`s,
/// `COLUMN_ALIAS_LIST` of `NAME`s), at `(`; an empty list is an error.
pub(crate) fn name_list(p: &mut Parser<'_>, kind: K, item: K) {
    let m = p.start();
    p.bump(); // (
    loop {
        if nth_is_name(p, 0) && !(p.current() == K::WORD && stops_name(p)) {
            names::name_node(p, item, Pos::ColId);
        } else {
            p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
    expect_r_paren(p);
    m.complete(p, kind);
}

/// `TABLE_SAMPLE { 'TABLESAMPLE' NAME_REF '(' Expr (',' Expr)* ')' ('REPEATABLE' '(' Expr ')')?
/// }`.
fn table_sample(p: &mut Parser<'_>) {
    if !p.at_kw(kw::TABLESAMPLE) {
        return;
    }
    let m = p.start();
    p.bump(); // TABLESAMPLE
    if nth_is_name(p, 0) && p.nth(1) == K::L_PAREN {
        names::name_node(p, K::NAME_REF, Pos::TypeFunc);
        let _ = p.nest(|p| {
            p.bump(); // (
            if p.at(K::R_PAREN) {
                p.error(E::ExpectedExpression);
            } else {
                loop {
                    expr_or_missing(p);
                    if !p.eat(K::COMMA) {
                        break;
                    }
                }
            }
            expect_r_paren(p);
        });
        if p.at_kw(kw::REPEATABLE) {
            p.bump();
            let _ = p.nest(|p| {
                if p.expect(K::L_PAREN, E::UnexpectedToken) {
                    expr_or_missing(p);
                    expect_r_paren(p);
                }
            });
        }
    } else {
        p.error(E::ExpectedIdentifier);
    }
    m.complete(p, K::TABLE_SAMPLE);
}

// ---------------------------------------------------------------- GROUP BY, WINDOW, ORDER BY

/// `GROUP_BY_CLAUSE { 'GROUP' 'BY' ('ALL' | 'DISTINCT')? GroupingElement (',' GroupingElement)*
/// }`.
fn group_by(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // GROUP
    if p.expect_kw(kw::BY) {
        if p.at_kw(kw::ALL) || p.at_kw(kw::DISTINCT) {
            p.bump();
        }
        loop {
            grouping_element(p, true);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    m.complete(p, K::GROUP_BY_CLAUSE);
}

/// One `GroupingElement`: `EMPTY_GROUPING_SET { '(' ')' }`, `GROUPING_SETS { ('ROLLUP' |
/// 'CUBE' | 'GROUPING' 'SETS') '(' … ')' }` (`ROLLUP`/`CUBE` hold expressions, `GROUPING SETS`
/// elements; neither is empty) or an expression. `sets`: grouping sets may appear (not inside
/// `ROLLUP`/`CUBE`).
fn grouping_element(p: &mut Parser<'_>, sets: bool) {
    if sets && p.at(K::L_PAREN) && p.nth(1) == K::R_PAREN {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::EMPTY_GROUPING_SET);
        return;
    }
    let rollup = (p.at_kw(kw::ROLLUP) || p.at_kw(kw::CUBE)) && p.nth(1) == K::L_PAREN;
    let grouping_sets = p.at_kw(kw::GROUPING) && p.nth_at_kw(1, kw::SETS) && p.nth(2) == K::L_PAREN;
    if sets && (rollup || grouping_sets) {
        let m = p.start();
        p.bump();
        if grouping_sets {
            p.bump(); // SETS
        }
        let _ = p.nest(|p| {
            p.bump(); // (
            if p.at(K::R_PAREN) {
                p.error(E::ExpectedExpression);
            } else {
                loop {
                    if grouping_sets {
                        grouping_element(p, true);
                    } else {
                        expr_or_missing(p);
                    }
                    if !p.eat(K::COMMA) {
                        break;
                    }
                }
            }
            expect_r_paren(p);
        });
        m.complete(p, K::GROUPING_SETS);
        return;
    }
    expr_or_missing(p);
}

/// `WINDOW_CLAUSE { 'WINDOW' NAMED_WINDOW (',' NAMED_WINDOW)* }`, each `NAMED_WINDOW { NAME
/// 'AS' WINDOW_SPEC }`.
fn window_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // WINDOW
    loop {
        let w = p.start();
        if nth_is_name(p, 0) {
            names::name_node(p, K::NAME, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        if p.expect_kw(kw::AS) {
            if p.at(K::L_PAREN) {
                window_spec(p);
            } else {
                p.error(E::UnexpectedToken);
            }
        }
        w.complete(p, K::NAMED_WINDOW);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::WINDOW_CLAUSE);
}

/// `ORDER_BY_CLAUSE { 'ORDER' 'BY' SORT_ITEM (',' SORT_ITEM)* }`, at `ORDER`.
pub(crate) fn order_by(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ORDER
    if p.expect_kw(kw::BY) {
        // ## m5-t14c-fr1 (review I3): the sort items read here, two frames fewer a level for an
        // `ORDER BY` inside a call or a window (the expression is the only recursion).
        loop {
            let s = p.start();
            expr_or_missing(p);
            sort_item_tail(p);
            s.complete(p, K::SORT_ITEM);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    m.complete(p, K::ORDER_BY_CLAUSE);
}

/// `SORT_ITEM (',' SORT_ITEM)*`.
pub(crate) fn sort_items(p: &mut Parser<'_>) {
    loop {
        sort_item(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `SORT_ITEM { Expr ('ASC' | 'DESC' | 'USING' 'op')? ('NULLS' ('FIRST' | 'LAST'))? }`
/// (`USING OPERATOR(…)` has no place in the tree: an error).
fn sort_item(p: &mut Parser<'_>) {
    let m = p.start();
    expr_or_missing(p);
    sort_item_tail(p);
    m.complete(p, K::SORT_ITEM);
}

/// A sort item's ordering after its expression: `ASC|DESC|USING op`, `NULLS FIRST|LAST`.
#[inline(never)]
fn sort_item_tail(p: &mut Parser<'_>) {
    if p.at_kw(kw::ASC) || p.at_kw(kw::DESC) {
        p.bump();
    } else if p.at_kw(kw::USING) {
        p.bump();
        if p.at(K::OP) && !matches!(p.current_text(), "::" | ":" | ":=" | "=>") {
            p.bump();
        } else {
            p.error(E::UnsupportedFeature);
        }
    }
    if p.at_kw(kw::NULLS) {
        p.bump();
        if p.at_kw(kw::FIRST) || p.at_kw(kw::LAST) {
            p.bump();
        } else {
            p.expect_kw(kw::LAST);
        }
    }
}

// ---------------------------------------------------------------- LIMIT, OFFSET, FETCH, FOR

/// `LIMIT_CLAUSE { 'LIMIT' (Expr | 'ALL') }`; `LIMIT m, n` is an error (the server: "LIMIT #,#
/// syntax is not supported").
fn limit_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // LIMIT
    if p.at_kw(kw::ALL) {
        p.bump();
    } else {
        expr_or_missing(p);
    }
    if p.at(K::COMMA) {
        p.error(E::UnsupportedFeature);
        p.bump();
        expr_or_missing(p);
    }
    m.complete(p, K::LIMIT_CLAUSE);
}

/// `OFFSET_CLAUSE { 'OFFSET' Expr ('ROW' | 'ROWS')? }`; with `ROW`/`ROWS` the count is the
/// server's `select_fetch_first_value` (a constant, a name, a parameter or a parenthesised
/// expression, optionally signed), else any expression.
fn offset_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // OFFSET
    let count = expr_or_missing(p);
    if p.at_kw(kw::ROW) || p.at_kw(kw::ROWS) {
        if !fetch_value_kind(count.kind()) {
            p.error(E::UnexpectedToken);
        }
        p.bump();
    }
    m.complete(p, K::OFFSET_CLAUSE);
}

/// Whether an expression of this kind is a `select_fetch_first_value` (`c_expr`, or a signed
/// constant: the prefix case is checked where it is read).
fn fetch_value_kind(k: K) -> bool {
    matches!(
        k,
        K::LITERAL
            | K::COLUMN_REF
            | K::PARAM_EXPR
            | K::PAREN_EXPR
            | K::SUBQUERY_EXPR
            | K::CALL_EXPR
            | K::CASE_EXPR
            | K::INDEX_EXPR
            | K::FIELD_EXPR
            | K::ARRAY_EXPR
            | K::ROW_EXPR
            | K::EXISTS_EXPR
            | K::SPECIAL_FORM_CALL
            | K::TYPED_LITERAL
    )
}

/// `FETCH_CLAUSE { 'FETCH' ('FIRST' | 'NEXT') Expr? ('ROW' | 'ROWS') ('ONLY' | 'WITH' 'TIES')
/// }`: the count is a primary or a signed number; `WITH TIES` needs an `ORDER BY`.
fn fetch_clause(p: &mut Parser<'_>, ordered: bool) -> bool {
    let m = p.start();
    let mut ties = false;
    p.bump(); // FETCH
    if p.at_kw(kw::FIRST) || p.at_kw(kw::NEXT) {
        p.bump();
    } else {
        p.expect_kw(kw::FIRST);
    }
    if !(p.at_kw(kw::ROW) || p.at_kw(kw::ROWS)) {
        if (at_op(p, "+") || at_op(p, "-")) && p.nth(1) == K::NUMBER {
            let s = p.start();
            p.bump();
            let l = p.start();
            p.bump();
            l.complete(p, K::LITERAL);
            s.complete(p, K::PREFIX_EXPR);
        } else if super::expr::primary(p).is_none() {
            crate::grammar::core::missing_expr(p);
        }
    }
    if p.at_kw(kw::ROW) || p.at_kw(kw::ROWS) {
        p.bump();
    } else {
        p.expect_kw(kw::ROWS);
    }
    if p.at_kw(kw::ONLY) {
        p.bump();
    } else if p.at_kw(kw::WITH) && p.nth_at_kw(1, kw::TIES) {
        if !ordered {
            // "WITH TIES cannot be specified without ORDER BY clause".
            p.error(E::UnexpectedToken);
        }
        p.bump();
        p.bump();
        ties = true;
    } else {
        p.expect_kw(kw::ONLY);
    }
    m.complete(p, K::FETCH_CLAUSE);
    ties
}

/// `LOCKING_CLAUSE { 'FOR' LOCK_STRENGTH ('OF' QUALIFIED_NAME (',' QUALIFIED_NAME)*)?
/// ('NOWAIT' | 'SKIP' 'LOCKED')? }*`, each with its `LOCK_STRENGTH { 'UPDATE' | 'NO' 'KEY'
/// 'UPDATE' | 'SHARE' | 'KEY' 'SHARE' }`. `FOR READ ONLY` has no place in the tree: an error.
/// Answers whether one of them is `SKIP LOCKED`.
fn locking_clauses(p: &mut Parser<'_>) -> bool {
    let mut skip_locked = false;
    while p.at_kw(kw::FOR) {
        let m = p.start();
        p.bump(); // FOR
        let s = p.start();
        if p.at_kw(kw::UPDATE) || p.at_kw(kw::SHARE) {
            p.bump();
        } else if p.at_kw(kw::NO) && p.nth_at_kw(1, kw::KEY) && p.nth_at_kw(2, kw::UPDATE) {
            p.bump();
            p.bump();
            p.bump();
        } else if p.at_kw(kw::KEY) && p.nth_at_kw(1, kw::SHARE) {
            p.bump();
            p.bump();
        } else {
            p.error(E::UnsupportedFeature);
        }
        s.complete(p, K::LOCK_STRENGTH);
        if p.eat_kw(kw::OF) {
            loop {
                relation_name(p);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        if p.at_kw(kw::NOWAIT) {
            p.bump();
        } else if p.at_kw(kw::SKIP) && p.nth_at_kw(1, kw::LOCKED) {
            p.bump();
            p.bump();
            skip_locked = true;
        }
        m.complete(p, K::LOCKING_CLAUSE);
    }
    skip_locked
}

// ---------------------------------------------------------------- WITH

/// `WITH_CLAUSE { 'WITH' 'RECURSIVE'? COMMON_TABLE_EXPR (',' COMMON_TABLE_EXPR)* }`, at `WITH`.
fn with_clause(p: &mut Parser<'_>) {
    let m = p.start();
    // ## m5-t14c-fr1: `WITH time|ordinality AS …` is the lexer's `WITH_LA`, which the server's
    // grammar takes as a WITH clause too (`with_clause: … | WITH_LA cte_list`).
    p.bump(); // WITH
    p.eat_kw(kw::RECURSIVE);
    loop {
        cte(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::WITH_CLAUSE);
}

/// `COMMON_TABLE_EXPR { NAME COLUMN_ALIAS_LIST? 'AS' MATERIALIZED? '(' Stmt ')' SEARCH_CLAUSE?
/// CYCLE_CLAUSE? }`.
fn cte(p: &mut Parser<'_>) {
    let m = p.start();
    if nth_is_name(p, 0) {
        names::name_node(p, K::NAME, Pos::ColId);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if p.at(K::L_PAREN) {
        name_list(p, K::COLUMN_ALIAS_LIST, K::NAME);
    }
    if p.expect_kw(kw::AS) {
        if p.at_kw(kw::MATERIALIZED) || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::MATERIALIZED)) {
            let mat = p.start();
            p.eat_kw(kw::NOT);
            p.bump(); // MATERIALIZED
            mat.complete(p, K::MATERIALIZED);
        }
        if p.at(K::L_PAREN) {
            // ## m5-t13-fr1, R-M5-65: a CTE body is a query level.
            let _ = p.nest_query(|p| {
                p.bump(); // (
                cte_body(p);
                expect_r_paren(p);
            });
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    if p.at_kw(kw::SEARCH) {
        search_clause(p);
    }
    if p.at_kw(kw::CYCLE) {
        cycle_clause(p);
    }
    m.complete(p, K::COMMON_TABLE_EXPR);
}

/// A CTE's body: a statement node (`SELECT_STMT`, or the node of the data-modifying statement
/// its dispatch row's rule read; `UNKNOWN_STMT` for a head whose grammar is not written yet).
fn cte_body(p: &mut Parser<'_>) {
    let starts = starts_query_body(p) || p.at_kw(kw::WITH) || dml_head(p).is_some();
    if !starts {
        p.expect_kw(kw::SELECT);
        return;
    }
    // ## m5-t14a: a data-modifying body only in the WITH clause of a statement at the top level
    // (a CTE body costs `QUERY_DEPTH_UNITS`): in a subquery, a nested WITH or an expression the
    // server's analysis rejects it ("WITH clause containing a data-modifying statement must be
    // at the top level"), so Strict does too (fail closed; libpg_query's raw parse accepts it).
    // ## m5-t14b: the top level is the parser's base (a `COPY (…)` query is analysed as a
    // top-level statement; a view's, a materialized view's or a cursor's query never takes one).
    let nested = p
        .modifying_cte_base()
        .is_none_or(|base| p.depth() > base + crate::limits::QUERY_DEPTH_UNITS);
    if nested && dml_head(p).is_some() {
        p.error(E::UnsupportedFeature);
    }
    let m = p.start();
    let kind = if p.at_kw(kw::WITH) {
        let kind = with_then_statement(p);
        if nested && kind != StmtKind::Select {
            p.error(E::UnsupportedFeature);
        }
        kind
    } else if starts_query_body(p) {
        select_stmt_children(p);
        StmtKind::Select
    } else {
        match dml_head(p) {
            Some(rule) => rule(p),
            None => StmtKind::Unknown,
        }
    };
    let node = match kind {
        StmtKind::Select
        | StmtKind::Insert
        | StmtKind::Update
        | StmtKind::Delete
        | StmtKind::Merge
        | StmtKind::Unknown => kind.node_kind(),
        _ => {
            p.error(E::UnexpectedToken);
            K::ERROR
        }
    };
    m.complete(p, node);
}

/// `SEARCH_CLAUSE { 'SEARCH' ('DEPTH' | 'BREADTH') 'FIRST' 'BY' NAME_REF (',' NAME_REF)* 'SET'
/// NAME }`.
fn search_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // SEARCH
    if p.at_kw(kw::DEPTH) || p.at_kw(kw::BREADTH) {
        p.bump();
    } else {
        p.expect_kw(kw::DEPTH);
    }
    if p.expect_kw(kw::FIRST) && p.expect_kw(kw::BY) {
        column_refs(p);
    }
    if p.expect_kw(kw::SET) {
        set_name(p);
    }
    m.complete(p, K::SEARCH_CLAUSE);
}

/// `CYCLE_CLAUSE { 'CYCLE' NAME_REF (',' NAME_REF)* 'SET' NAME ('TO' Expr 'DEFAULT' Expr)?
/// 'USING' NAME }` (the marks are constants).
fn cycle_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // CYCLE
    column_refs(p);
    if p.expect_kw(kw::SET) {
        set_name(p);
    }
    if p.eat_kw(kw::TO) {
        cycle_mark(p);
        if p.expect_kw(kw::DEFAULT) {
            cycle_mark(p);
        }
    }
    if p.expect_kw(kw::USING) {
        set_name(p);
    }
    m.complete(p, K::CYCLE_CLAUSE);
}

/// A cycle mark value: a constant (the server's `AexprConst`).
fn cycle_mark(p: &mut Parser<'_>) {
    match super::expr::primary(p) {
        Some(c) if matches!(c.kind(), K::LITERAL | K::TYPED_LITERAL | K::INTERVAL_EXPR) => {}
        Some(_) => p.error(E::UnexpectedToken),
        None => {
            crate::grammar::core::missing_expr(p);
        }
    }
}

/// `NAME_REF (',' NAME_REF)*` of `ColId`s.
fn column_refs(p: &mut Parser<'_>) {
    loop {
        if nth_is_name(p, 0) {
            names::name_node(p, K::NAME_REF, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// A `NAME` (`ColId`) after `SET` or `USING`.
fn set_name(p: &mut Parser<'_>) {
    if nth_is_name(p, 0) {
        names::name_node(p, K::NAME, Pos::ColId);
    } else {
        p.error(E::ExpectedIdentifier);
    }
}

/// Whether the token `n` ahead ends a clause: `;`, EOF, `)` or a clause keyword.
fn nth_ends_clause(p: &Parser<'_>, n: usize) -> bool {
    matches!(p.nth(n), K::EOF | K::SEMICOLON | K::R_PAREN | K::COMMA)
        || p.nth_kw(n).is_some_and(|k| CLAUSE_KWS.contains(k))
}
