//! The SELECT core (SQL-PARSE-02 core; M5 Task 4b): `SELECT_STMT { QueryBody ORDER_BY_CLAUSE?
//! LIMIT_CLAUSE? OFFSET_CLAUSE? }` with set operations built flat per precedence level
//! (R-M5-53), the `SELECT_CORE` clauses (target list, `FROM` with joins and derived tables,
//! `WHERE`, `GROUP BY`, `HAVING`), `ORDER BY`, `LIMIT`/`OFFSET`, and `VALUES` rows.

use sql_dialect::kw;
use sql_dialect::prec::prec_table;
use sql_syntax::SyntaxKind as K;

use super::atom::{star, star_ahead};
use super::recovery::{CLAUSE_KWS, LIST_TOKENS};
use super::{
    at_clause_end, column_name_list, expect_qualified_name, expect_r_paren, expr_or_default,
    expr_or_missing, is_mysql, is_pg, nth_starts_query, opt_alias,
};
use crate::ParseErrorCode as E;
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// `SELECT_STMT { … }` as a node (a subquery, a derived table, an `INSERT … SELECT`).
pub(crate) fn select_stmt_node(p: &mut Parser<'_>) -> CompletedMarker {
    // ## m5-t17: every SQLite query (subqueries, `EXISTS`, `IN`) is SQLite's grammar.
    if super::is_sqlite(p) {
        return crate::grammar::sqlite::select::select_stmt_node(p);
    }
    // ## m5-t13: every PostgreSQL query (subqueries, `EXISTS`, `IN`, `INSERT … SELECT`) is
    // PostgreSQL's grammar.
    if is_pg(p) {
        return crate::grammar::pg::select::select_stmt_node(p);
    }
    // ## m5-t15: every MySQL/MariaDB query is MySQL's grammar.
    if is_mysql(p) {
        return crate::grammar::mysql::select::select_stmt_node(p);
    }
    let m = p.start();
    select_stmt_children(p);
    m.complete(p, K::SELECT_STMT)
}

/// The children of a `SELECT_STMT`: the query body, then `ORDER BY`, `LIMIT` and `OFFSET`.
pub(crate) fn select_stmt_children(p: &mut Parser<'_>) {
    if query_expr(p, u8::MAX).is_none() {
        p.expect_kw(kw::SELECT);
    }
    if p.at_kw(kw::ORDER) {
        order_by(p);
    }
    // PostgreSQL takes LIMIT and OFFSET in either order; MySQL and SQLite only LIMIT [OFFSET].
    let mut limit = false;
    let mut offset = false;
    loop {
        if !limit && p.at_kw(kw::LIMIT) {
            limit_clause(p);
            limit = true;
        } else if !offset && is_pg(p) && p.at_kw(kw::OFFSET) {
            offset_clause(p);
            offset = true;
        } else {
            break;
        }
    }
}

/// The set-operation level of the current word (`UNION`, `INTERSECT`, `EXCEPT`) in this
/// dialect, and how many tokens its operator takes (`ALL`/`DISTINCT` included).
fn peek_set_op(p: &Parser<'_>) -> Option<(u8, usize)> {
    if p.current() != K::WORD {
        return None;
    }
    let level = prec_table(p.ctx().id)?.set_op_level(p.current_text())?;
    let q = p.nth_kw(1);
    let tokens = if q == Some(kw::ALL) || q == Some(kw::DISTINCT) {
        2
    } else {
        1
    };
    Some((level, tokens))
}

/// A query body with set operations, Pratt-style over set-operation levels (1 is the
/// tightest): operators of one level are one flat `SET_OPERATION` (left-associative), a
/// tighter level is a nested operand. Only levels at most `max_level` are read here.
fn query_expr(p: &mut Parser<'_>, max_level: u8) -> Option<CompletedMarker> {
    let mut lhs = query_primary(p)?;
    while let Some((level, _)) = peek_set_op(p) {
        if level > max_level {
            break;
        }
        let m = lhs.precede(p);
        // Every operator of this level continues the run; the right operands read only
        // tighter levels (a bounded recursion: there are at most two levels).
        while let Some((next, tokens)) = peek_set_op(p)
            && next == level
        {
            for _ in 0..tokens {
                p.bump();
            }
            if query_expr(p, level - 1).is_none() {
                p.expect_kw(kw::SELECT);
            }
        }
        lhs = m.complete(p, K::SET_OPERATION);
    }
    Some(lhs)
}

/// One operand of a query: a `SELECT_CORE`, a `PAREN_QUERY` or a `VALUES_STMT`.
fn query_primary(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    if p.at_kw(kw::SELECT) {
        return Some(select_core(p));
    }
    if p.at_kw(kw::VALUES) {
        return Some(values(p));
    }
    if p.at(K::L_PAREN) {
        let m = p.start();
        // ## m5-t13-fr1, R-M5-65: a query level.
        let _ = p.nest_query(|p| {
            p.bump(); // (
            select_stmt_node(p);
            expect_r_paren(p);
        });
        return Some(m.complete(p, K::PAREN_QUERY));
    }
    None
}

/// `SELECT_CORE { 'SELECT' DISTINCT_CLAUSE? TARGET_LIST? FROM_CLAUSE? WHERE_CLAUSE?
/// GROUP_BY_CLAUSE? HAVING_CLAUSE? }`.
fn select_core(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(); // SELECT
    if p.at_kw(kw::DISTINCT) || p.at_kw(kw::ALL) {
        let d = p.start();
        p.bump();
        d.complete(p, K::DISTINCT_CLAUSE);
    }
    target_list(p);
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
    m.complete(p, K::SELECT_CORE)
}

/// `TARGET_LIST { TARGET (',' TARGET)* }`. PostgreSQL allows none (`SELECT FROM t`, `SELECT;`);
/// elsewhere a missing first target is an empty slot with `ExpectedExpression`. A comma
/// followed by the end of the list is `TrailingComma` at the comma and an empty slot.
fn target_list(p: &mut Parser<'_>) {
    if at_clause_end(p) && is_pg(p) {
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

/// `TARGET { STAR | Expr ALIAS? }`.
fn target(p: &mut Parser<'_>) {
    let m = p.start();
    if star_ahead(p) {
        star(p);
    } else {
        expr_or_missing(p);
        opt_alias(p, false);
    }
    m.complete(p, K::TARGET);
}

/// `kind { 'KW' Expr }` (`WHERE`, `HAVING`), at the keyword.
pub(crate) fn expr_clause(p: &mut Parser<'_>, kind: K) {
    let m = p.start();
    p.bump();
    expr_or_missing(p);
    m.complete(p, kind);
}

/// `FROM_CLAUSE { 'FROM' FromItem (',' FromItem)* }`.
fn from_clause(p: &mut Parser<'_>) {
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
        || (k == kw::STRAIGHT_JOIN && is_mysql(p))
}

/// A `FromItem` with its joins: `JOIN_EXPR { lhs JOIN_TYPE rhs JoinConstraint? }`,
/// left-deep (a loop through `precede`; each join is one level of the tree).
fn from_item(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let mut lhs = from_primary(p)?;
    while at_join(p) {
        let m = lhs.precede(p);
        let (natural, cross, outer_kind) = join_type(p);
        if from_primary(p).is_none() {
            p.error(E::ExpectedIdentifier);
        }
        let constrained = if p.at_kw(kw::ON) {
            let c = p.start();
            p.bump();
            expr_or_missing(p);
            c.complete(p, K::ON_CONSTRAINT);
            true
        } else if p.at_kw(kw::USING) && p.nth(1) == K::L_PAREN {
            let c = p.start();
            p.bump();
            column_name_list(p, K::COLUMN_LIST, K::NAME_REF);
            c.complete(p, K::USING_CONSTRAINT);
            true
        } else {
            false
        };
        // A join that needs a condition: on PostgreSQL every join but CROSS and NATURAL, on
        // MySQL/MariaDB the outer ones; on SQLite none (an inner join without one is a cross
        // join, an outer one keeps every left row).
        let needs = !natural && !cross && (is_pg(p) || (is_mysql(p) && outer_kind));
        if needs && !constrained {
            p.expect_kw(kw::ON);
        }
        lhs = m.complete(p, K::JOIN_EXPR);
    }
    Some(lhs)
}

/// `JOIN_TYPE { 'NATURAL'? ('INNER' | 'CROSS' | ('LEFT' | 'RIGHT' | 'FULL') 'OUTER'?)?
/// ('JOIN' | 'STRAIGHT_JOIN') }`; answers (natural, cross, an outer join).
fn join_type(p: &mut Parser<'_>) -> (bool, bool, bool) {
    let m = p.start();
    let natural = p.eat_kw(kw::NATURAL);
    let inner = p.eat_kw(kw::INNER);
    let cross = !inner && p.eat_kw(kw::CROSS);
    let outer = !inner && !cross && (p.at_kw(kw::LEFT) || p.at_kw(kw::RIGHT) || p.at_kw(kw::FULL));
    if outer {
        p.bump();
        p.eat_kw(kw::OUTER);
    }
    // MySQL's `STRAIGHT_JOIN` stands alone as a join operator.
    let plain = !natural && !inner && !cross && !outer;
    if !(p.eat_kw(kw::JOIN) || (is_mysql(p) && plain && p.eat_kw(kw::STRAIGHT_JOIN))) {
        p.expect_kw(kw::JOIN);
    }
    m.complete(p, K::JOIN_TYPE);
    (natural, cross, outer)
}

/// One table source: `TABLE_REF { QUALIFIED_NAME ALIAS? }`, `SUBQUERY_REF { '(' SELECT_STMT ')'
/// ALIAS? }` or `PAREN_FROM_ITEM { '(' FromItem ')' }`.
fn from_primary(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    if p.at(K::L_PAREN) {
        // A derived table when a query starts after the run of `(` (a bounded look ahead).
        let mut n = 1;
        while n < 32 && p.nth(n) == K::L_PAREN {
            n += 1;
        }
        let query = nth_starts_query(p, n);
        let m = p.start();
        let inside = |p: &mut Parser<'_>| {
            p.bump(); // (
            if query {
                // `((SELECT …) UNION …)`: a parenthesised query is the statement's body.
                select_stmt_node(p);
                expect_r_paren(p);
                K::SUBQUERY_REF
            } else {
                if from_item(p).is_none() {
                    p.error(E::ExpectedIdentifier);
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
            opt_alias(p, true);
        }
        return Some(m.complete(p, kind));
    }
    if super::nth_is_name(p, 0) && !super::stops_name(p) {
        let m = p.start();
        super::qualified_name(p, true);
        opt_alias(p, true);
        return Some(m.complete(p, K::TABLE_REF));
    }
    None
}

/// A table named by a DML statement: `TABLE_REF { QUALIFIED_NAME ALIAS? }` (`UPDATE t`,
/// `DELETE FROM t`); `alias` allows the alias.
pub(crate) fn dml_table(p: &mut Parser<'_>, alias: bool) -> Option<CompletedMarker> {
    let m = p.start();
    if expect_qualified_name(p).is_none() {
        m.abandon(p);
        return None;
    }
    if alias {
        opt_alias(p, false);
    }
    Some(m.complete(p, K::TABLE_REF))
}

/// `GROUP_BY_CLAUSE { 'GROUP' 'BY' Expr (',' Expr)* }`.
fn group_by(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // GROUP
    if p.expect_kw(kw::BY) {
        loop {
            expr_or_missing(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    m.complete(p, K::GROUP_BY_CLAUSE);
}

/// `ORDER_BY_CLAUSE { 'ORDER' 'BY' SORT_ITEM (',' SORT_ITEM)* }`.
fn order_by(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ORDER
    if p.expect_kw(kw::BY) {
        sort_items(p);
    }
    m.complete(p, K::ORDER_BY_CLAUSE);
}

/// `SORT_ITEM (',' SORT_ITEM)*`.
pub(crate) fn sort_items(p: &mut Parser<'_>) {
    // ## m5-t13: PostgreSQL's sort items (`USING op`), the fragment entry's too.
    if is_pg(p) {
        crate::grammar::pg::select::sort_items(p);
        return;
    }
    loop {
        sort_item(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `SORT_ITEM { Expr ('ASC' | 'DESC')? ('NULLS' ('FIRST' | 'LAST'))? }` (`NULLS` on
/// PostgreSQL and SQLite).
fn sort_item(p: &mut Parser<'_>) {
    let m = p.start();
    expr_or_missing(p);
    if p.at_kw(kw::ASC) || p.at_kw(kw::DESC) {
        p.bump();
    }
    if !is_mysql(p) && p.at_kw(kw::NULLS) {
        p.bump();
        if p.at_kw(kw::FIRST) || p.at_kw(kw::LAST) {
            p.bump();
        } else {
            p.expect_kw(kw::LAST);
        }
    }
    m.complete(p, K::SORT_ITEM);
}

/// `LIMIT_CLAUSE { 'LIMIT' (Expr | 'ALL') ((',' | 'OFFSET') Expr)? }` (`ALL` on PostgreSQL,
/// `LIMIT m, n` on MySQL and SQLite).
fn limit_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // LIMIT
    if is_pg(p) && p.at_kw(kw::ALL) {
        p.bump();
    } else {
        expr_or_missing(p);
    }
    // MySQL and SQLite: `LIMIT n OFFSET m` and `LIMIT m, n` (PostgreSQL's OFFSET is a clause
    // of its own).
    if !is_pg(p) && (p.at_kw(kw::OFFSET) || p.at(K::COMMA)) {
        p.bump();
        expr_or_missing(p);
    }
    m.complete(p, K::LIMIT_CLAUSE);
}

/// `OFFSET_CLAUSE { 'OFFSET' Expr ('ROW' | 'ROWS')? }` (PostgreSQL).
fn offset_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // OFFSET
    expr_or_missing(p);
    if p.at_kw(kw::ROW) || p.at_kw(kw::ROWS) {
        p.bump();
    }
    m.complete(p, K::OFFSET_CLAUSE);
}

/// `VALUES_STMT { 'VALUES' VALUES_ROW (',' VALUES_ROW)* }`, each row `VALUES_ROW { '(' (Expr
/// (',' Expr)*)? ')' }` (one nesting level; `DEFAULT` allowed in a row).
pub(crate) fn values(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    p.bump(); // VALUES
    loop {
        let r = p.start();
        if p.at(K::L_PAREN) {
            let _ = p.nest(|p| {
                p.bump(); // (
                if !p.at(K::R_PAREN) {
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
    m.complete(p, K::VALUES_STMT)
}

/// Whether the token `n` ahead ends a clause: `;`, EOF, `)` or a clause keyword.
fn nth_ends_clause(p: &Parser<'_>, n: usize) -> bool {
    matches!(p.nth(n), K::EOF | K::SEMICOLON | K::R_PAREN)
        || p.nth_kw(n).is_some_and(|k| CLAUSE_KWS.contains(k))
}
