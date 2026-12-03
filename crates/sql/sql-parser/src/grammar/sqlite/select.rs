//! SQLite queries (M5 Task 17): `[WITH [RECURSIVE] cte, …] select-core (compound select-core)*
//! [ORDER BY …] [LIMIT …]`. A select core is `SELECT [DISTINCT|ALL] targets [FROM …] [WHERE …]
//! [GROUP BY …] [HAVING …] [WINDOW …]` or `VALUES (…), …`; compounds (`UNION [ALL]`,
//! `INTERSECT`, `EXCEPT`) share one precedence level and build one flat `SET_OPERATION`
//! (R-M5-53). SQLite has no parenthesised query operand. `FROM` takes tables with `INDEXED BY`
//! / `NOT INDEXED`, table-valued functions, subqueries, parenthesised from-items and joins
//! (`NATURAL`, `LEFT|RIGHT|FULL [OUTER]`, `INNER`, `CROSS`; `ON` or `USING` on any join).
//!
//! Every subquery (an expression's, a derived table's, a CTE's, `INSERT … SELECT`'s) is this
//! grammar: `grammar::core::select::select_stmt_node` hands SQLite here (## m5-t17 hook).

use sql_dialect::kw;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::{expect_nm, nm_node, nth_is_id, nth_is_nm, qualified_nm};
use crate::ParseErrorCode as E;
use crate::grammar::core::recovery::{ALIAS_STOP, CLAUSE_KWS, LIST_TOKENS};
use crate::grammar::core::{expect_r_paren, expr_or_missing, finish_statement, select::sort_items};
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// The `SELECT` row.
pub(crate) fn select_statement(p: &mut Parser<'_>) -> StmtKind {
    select_stmt_children(p);
    finish_statement(p);
    StmtKind::Select
}

/// What a query's last compound operand was: SQLite's `ORDER BY` and `LIMIT` belong to a
/// select core (`oneselect ::= SELECT … orderby_opt limit_opt`), never to `VALUES` (fix round 1:
/// `VALUES (1) ORDER BY 1` and `SELECT 1 UNION VALUES (2) LIMIT 1` are syntax errors there).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// A `VALUES` operand.
    Values,
    /// A select core.
    Core,
    /// A select core whose last clause is `FROM` (the upsert's parsing ambiguity).
    CoreFrom,
}

/// The `VALUES` row: `VALUES_STMT` alone; a query (`SELECT_STMT { SET_OPERATION { VALUES_STMT
/// … } … }`) when a compound continues it (its `ORDER BY` and `LIMIT` only after a select core).
pub(crate) fn values_statement(p: &mut Parser<'_>) -> StmtKind {
    let m = p.start();
    values_rows(p);
    if !at_compound(p) {
        m.abandon(p);
        finish_statement(p);
        return StmtKind::Values;
    }
    let first = m.complete(p, K::VALUES_STMT);
    if compound_from(p, first) != Some(Tail::Values) {
        order_and_limit(p);
    }
    finish_statement(p);
    StmtKind::Select
}

/// `SELECT_STMT { … }` as a node (a subquery, a derived table, a CTE body, `INSERT … SELECT`).
pub(crate) fn select_stmt_node(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    select_stmt_children(p);
    m.complete(p, K::SELECT_STMT)
}

/// The children of a `SELECT_STMT`; answers whether it ends with a `FROM` clause (no clause
/// after the last core's `FROM`), where SQLite reads a following `ON` as a join constraint (the
/// upsert's parsing ambiguity).
pub(crate) fn select_stmt_children(p: &mut Parser<'_>) -> bool {
    if p.at_kw(kw::WITH) {
        with_clause(p);
    }
    query_and_tail(p)
}

/// A query after its `WITH`: the compound body, then `ORDER BY` and `LIMIT` when the last
/// operand is a select core; answers its `FROM` tail (see [`select_stmt_children`]).
pub(crate) fn query_and_tail(p: &mut Parser<'_>) -> bool {
    let tail = match query_primary(p) {
        Some((first, tail)) => compound_from(p, first).unwrap_or(tail),
        None => {
            p.expect_kw(kw::SELECT);
            Tail::Core
        }
    };
    if tail == Tail::Values {
        return false;
    }
    !order_and_limit(p) && tail == Tail::CoreFrom
}

/// At `VALUES` (an `INSERT`'s source): `VALUES_STMT` alone, or `SELECT_STMT { SET_OPERATION … }`
/// when a compound continues it; answers the query's `FROM` tail.
pub(crate) fn values_or_query(p: &mut Parser<'_>) -> bool {
    let outer = p.start();
    let inner = p.start();
    values_rows(p);
    let first = inner.complete(p, K::VALUES_STMT);
    if !at_compound(p) {
        outer.abandon(p);
        return false;
    }
    let tail = compound_from(p, first).unwrap_or(Tail::Values);
    let from_tail = tail != Tail::Values && !order_and_limit(p) && tail == Tail::CoreFrom;
    outer.complete(p, K::SELECT_STMT);
    from_tail
}

/// `ORDER BY` and `LIMIT` after a query body; answers whether there was either.
fn order_and_limit(p: &mut Parser<'_>) -> bool {
    let mut any = false;
    if p.at_kw(kw::ORDER) {
        order_by(p);
        any = true;
    }
    if p.at_kw(kw::LIMIT) {
        limit_clause(p);
        any = true;
    }
    any
}

/// Whether a compound operator starts here.
fn at_compound(p: &Parser<'_>) -> bool {
    p.at_kw(kw::UNION) || p.at_kw(kw::INTERSECT) || p.at_kw(kw::EXCEPT)
}

/// The compound run after `first`, one flat `SET_OPERATION` (every SQLite compound operator has
/// one precedence, left to right); answers the last operand's [`Tail`], `None` when there is no
/// compound.
fn compound_from(p: &mut Parser<'_>, first: CompletedMarker) -> Option<Tail> {
    if !at_compound(p) {
        return None;
    }
    let m = first.precede(p);
    let mut tail = Tail::Core;
    while at_compound(p) {
        let union = p.at_kw(kw::UNION);
        p.bump();
        if union && p.at_kw(kw::ALL) {
            p.bump();
        }
        tail = match query_primary(p) {
            Some((_, t)) => t,
            None => {
                p.expect_kw(kw::SELECT);
                Tail::Core
            }
        };
    }
    m.complete(p, K::SET_OPERATION);
    Some(tail)
}

/// One compound operand: a `SELECT_CORE` or a `VALUES_STMT`, with its [`Tail`].
fn query_primary(p: &mut Parser<'_>) -> Option<(CompletedMarker, Tail)> {
    if p.at_kw(kw::SELECT) {
        let (m, from) = select_core(p);
        return Some((m, if from { Tail::CoreFrom } else { Tail::Core }));
    }
    if p.at_kw(kw::VALUES) {
        let m = p.start();
        values_rows(p);
        return Some((m.complete(p, K::VALUES_STMT), Tail::Values));
    }
    None
}

/// `'VALUES' VALUES_ROW (',' VALUES_ROW)*`, each row `VALUES_ROW { '(' Expr (',' Expr)* ')' }`
/// (one nesting level; SQLite has no `DEFAULT` in a row and no empty row).
fn values_rows(p: &mut Parser<'_>) {
    p.bump(); // VALUES
    loop {
        let r = p.start();
        if p.at(K::L_PAREN) {
            let _ = p.nest(|p| {
                p.bump(); // (
                expr_list(p);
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

/// `Expr (',' Expr)*` (at least one).
pub(crate) fn expr_list(p: &mut Parser<'_>) {
    loop {
        expr_or_missing(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `SELECT_CORE { 'SELECT' DISTINCT_CLAUSE? TARGET_LIST FROM_CLAUSE? WHERE_CLAUSE?
/// GROUP_BY_CLAUSE? HAVING_CLAUSE? WINDOW_CLAUSE? }`, with its `FROM` tail.
fn select_core(p: &mut Parser<'_>) -> (CompletedMarker, bool) {
    let m = p.start();
    p.bump(); // SELECT
    if p.at_kw(kw::DISTINCT) || p.at_kw(kw::ALL) {
        let d = p.start();
        p.bump();
        d.complete(p, K::DISTINCT_CLAUSE);
    }
    target_list(p, false);
    let tail = core_clauses(p);
    (m.complete(p, K::SELECT_CORE), tail)
}

/// The clauses after the target list; answers whether `FROM` was the last.
fn core_clauses(p: &mut Parser<'_>) -> bool {
    let mut tail = false;
    if p.at_kw(kw::FROM) {
        from_clause(p);
        tail = true;
    }
    if p.at_kw(kw::WHERE) {
        expr_clause(p, K::WHERE_CLAUSE);
        tail = false;
    }
    if p.at_kw(kw::GROUP) {
        group_by(p);
        tail = false;
    }
    if p.at_kw(kw::HAVING) {
        expr_clause(p, K::HAVING_CLAUSE);
        tail = false;
    }
    if p.at_kw(kw::WINDOW) && super::nth_is_window_name(p, 1) && p.nth_at_kw(2, kw::AS) {
        window_clause(p);
        tail = false;
    }
    tail
}

/// `TARGET_LIST { TARGET (',' TARGET)* }` (`selcollist`; also a `RETURNING` list when
/// `returning`).
pub(crate) fn target_list(p: &mut Parser<'_>, returning: bool) {
    let m = p.start();
    loop {
        target(p, returning);
        if !p.at(K::COMMA) {
            break;
        }
        // A comma before the end of the list (`SELECT a, FROM t`; a clause word that falls back
        // to a name, `window` or `offset`, is a column).
        if matches!(p.nth(1), K::EOF | K::SEMICOLON | K::R_PAREN)
            || (p.nth_kw(1).is_some_and(|k| CLAUSE_KWS.contains(k))
                && super::reserved(p.nth_text(1)))
        {
            p.error(E::TrailingComma);
        }
        p.bump(); // ,
    }
    m.complete(p, K::TARGET_LIST);
}

/// `TARGET { STAR | Expr ALIAS? }`: `*`, `nm.*` (one qualifier) or an expression with an
/// optional alias (`AS nm`, or a bare `id`).
fn target(p: &mut Parser<'_>, returning: bool) {
    let m = p.start();
    let star_here = p.at(K::OP) && p.current_text() == "*";
    let qualified_star =
        nth_is_nm(p, 0) && p.nth(1) == K::DOT && p.nth(2) == K::OP && p.nth_text(2) == "*";
    if star_here || (qualified_star && !returning) {
        let s = p.start();
        if qualified_star {
            let q = p.start();
            nm_node(p, K::NAME_REF);
            q.complete(p, K::QUALIFIED_NAME);
            p.bump(); // .
        }
        p.bump(); // *
        s.complete(p, K::STAR);
    } else {
        expr_or_missing(p);
        opt_alias(p, false);
    }
    m.complete(p, K::TARGET);
}

/// Whether a bare alias (`as ::= ids`, `ids ::= ID | STRING`) may start here: a string, or an
/// `id` that is not a clause, join or operator word (stricter than the server, which also reads
/// some of them as aliases: fail closed). ## m5-t16d: the words SQLite's tokenizer reads as
/// keywords only in their own places are aliases elsewhere (`tokenize.c`'s
/// `analyzeOverKeyword`/`analyzeFilterKeyword`/`analyzeWindowKeyword`): `OVER` and `FILTER`
/// unless a `(` follows (the server reads `OVER` as a keyword only after `)` before `(` or a
/// name, `FILTER` after `)` before `(`; an alias before `(` is a syntax error either way),
/// `WINDOW` unless `name AS` follows (fail closed: the server also wants a name there), and
/// `END` (a keyword that falls back to a name, no `CASE` being open at an alias).
fn bare_alias_ok(p: &Parser<'_>) -> bool {
    if p.at(K::STRING) {
        return true;
    }
    if !nth_is_id(p, 0) {
        return false;
    }
    match p.nth_kw(0) {
        Some(k) if k == kw::END => true,
        Some(k) if k == kw::OVER || k == kw::FILTER => p.nth(1) != K::L_PAREN,
        Some(k) if k == kw::WINDOW => !p.nth_at_kw(2, kw::AS),
        Some(k) => !(CLAUSE_KWS.contains(k) || ALIAS_STOP.contains(k)),
        None => true,
    }
}

/// `ALIAS { 'AS'? (NAME | 'string') }` when one is here: `AS nm`, or a bare `ids` unless
/// `as_only` (a DML target, `xfullname ::= nm AS nm`). SQLite has no column alias lists.
/// ## m5-t16d: `nm` and `ids` take a string (`SELECT a AS 'x'`, `SELECT a 'x'`, `FROM t 'x'`):
/// the `ALIAS`'s own `STRING` token, a name, never an expression.
pub(crate) fn opt_alias(p: &mut Parser<'_>, as_only: bool) {
    let has_as = p.at_kw(kw::AS);
    if !has_as && (as_only || !bare_alias_ok(p)) {
        return;
    }
    let m = p.start();
    if has_as {
        p.bump();
    }
    if p.at(K::STRING) {
        p.bump();
    } else if has_as {
        expect_nm(p, K::NAME);
    } else {
        nm_node(p, K::NAME);
    }
    m.complete(p, K::ALIAS);
}

/// `kind { 'KW' Expr }` (`WHERE`, `HAVING`), at the keyword.
pub(crate) fn expr_clause(p: &mut Parser<'_>, kind: K) {
    let m = p.start();
    p.bump();
    expr_or_missing(p);
    m.complete(p, kind);
}

/// `FROM_CLAUSE { 'FROM' FromItem (',' FromItem)* }`. ## m5-t16d: SQLite's comma is a join
/// operator (`joinop ::= COMMA | JOIN`), so `ON` or `USING` may follow the table after it (`FROM
/// t, u ON t.a = u.a`): then the comma is that join's `JOIN_TYPE { ',' }` (`JOIN_EXPR { lhs
/// JOIN_TYPE rhs JoinConstraint }`, the joins after it continuing the item); a plain comma list
/// stays one.
pub(crate) fn from_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // FROM
    let mut last = from_item(p);
    if last.is_none() {
        p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
    }
    while p.at(K::COMMA) {
        if let Some(lhs) = last
            && constraint_after_comma(p)
        {
            let j = lhs.precede(p);
            let t = p.start();
            p.bump(); // ,
            t.complete(p, K::JOIN_TYPE);
            if from_primary(p).is_none() {
                p.error(E::ExpectedIdentifier);
            }
            join_constraint(p);
            let joined = j.complete(p, K::JOIN_EXPR);
            last = Some(joins_after(p, joined));
            continue;
        }
        p.bump(); // ,
        last = from_item(p);
        if last.is_none() {
            p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
        }
    }
    m.complete(p, K::FROM_CLAUSE);
}

/// ## m5-t16d: at `,`, whether `ON` or `USING (` follows the table after it (a bounded look
/// ahead over the table: a bracket group, or `[schema.]name` with a table function's
/// arguments; then at most four words or strings, its alias and `INDEXED BY i` / `NOT
/// INDEXED`). A miss reads the comma as a list separator (the constraint is then an error:
/// fail closed).
fn constraint_after_comma(p: &Parser<'_>) -> bool {
    let mut n = 1;
    if p.nth(n) == K::L_PAREN {
        match skip_group(p, n) {
            Some(after) => n = after,
            None => return false,
        }
    } else if nth_is_nm(p, n) {
        n += 1;
        if p.nth(n) == K::DOT && nth_is_nm(p, n + 1) {
            n += 2;
        }
        if p.nth(n) == K::L_PAREN {
            match skip_group(p, n) {
                Some(after) => n = after,
                None => return false,
            }
        }
    } else {
        return false;
    }
    for _ in 0..5 {
        if p.nth_at_kw(n, kw::ON) || (p.nth_at_kw(n, kw::USING) && p.nth(n + 1) == K::L_PAREN) {
            return true;
        }
        // An alias (`AS`, a name or a string) and `INDEXED BY i` / `NOT INDEXED` are words; a
        // clause or a join operator ends the table.
        let word = match p.nth(n) {
            K::WORD => !p.nth_kw(n).is_some_and(|k| {
                CLAUSE_KWS.contains(k)
                    || [
                        kw::JOIN,
                        kw::INNER,
                        kw::LEFT,
                        kw::RIGHT,
                        kw::FULL,
                        kw::CROSS,
                        kw::NATURAL,
                    ]
                    .contains(&k)
            }),
            K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT | K::STRING => true,
            _ => false,
        };
        if !word {
            return false;
        }
        n += 1;
    }
    false
}

/// The token after the bracket group opening at `n` (balanced, at most 4,096 tokens ahead), or
/// `None`.
fn skip_group(p: &Parser<'_>, n: usize) -> Option<usize> {
    let mut depth = 0usize;
    for i in n..n + 4096 {
        match p.nth(i) {
            K::L_PAREN => depth += 1,
            K::R_PAREN => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            K::EOF | K::SEMICOLON => return None,
            _ => {}
        }
    }
    None
}

/// Whether a join operator starts here (`JOIN`, or a join keyword).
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

/// A from-item with its joins: `JOIN_EXPR { lhs JOIN_TYPE rhs JoinConstraint? }`, left-deep (a
/// loop through `precede`).
fn from_item(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let lhs = from_primary(p)?;
    Some(joins_after(p, lhs))
}

/// The joins after `lhs` (left-deep).
fn joins_after(p: &mut Parser<'_>, mut lhs: CompletedMarker) -> CompletedMarker {
    while at_join(p) {
        let m = lhs.precede(p);
        join_type(p);
        if from_primary(p).is_none() {
            p.error(E::ExpectedIdentifier);
        }
        join_constraint(p);
        lhs = m.complete(p, K::JOIN_EXPR);
    }
    lhs
}

/// `ON expr` or `USING (names)`, on any join (SQLite needs none).
fn join_constraint(p: &mut Parser<'_>) {
    if p.at_kw(kw::ON) {
        let c = p.start();
        p.bump();
        expr_or_missing(p);
        c.complete(p, K::ON_CONSTRAINT);
    } else if p.at_kw(kw::USING) {
        let c = p.start();
        p.bump();
        if p.at(K::L_PAREN) {
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        } else {
            p.error(E::UnexpectedToken);
        }
        c.complete(p, K::USING_CONSTRAINT);
    }
}

/// `JOIN_TYPE { 'NATURAL'? ('INNER' | 'CROSS' | ('LEFT' | 'RIGHT' | 'FULL') 'OUTER'?)? 'JOIN' }`.
fn join_type(p: &mut Parser<'_>) {
    let m = p.start();
    p.eat_kw(kw::NATURAL);
    if !(p.eat_kw(kw::INNER) || p.eat_kw(kw::CROSS))
        && (p.at_kw(kw::LEFT) || p.at_kw(kw::RIGHT) || p.at_kw(kw::FULL))
    {
        p.bump();
        p.eat_kw(kw::OUTER);
    }
    p.expect_kw(kw::JOIN);
    m.complete(p, K::JOIN_TYPE);
}

/// One table source: `TABLE_REF { QUALIFIED_NAME ALIAS? INDEXED_BY? }`, `FUNCTION_REF {
/// CALL_EXPR ALIAS? }` (a table-valued function), `SUBQUERY_REF { '(' SELECT_STMT ')' ALIAS? }`
/// or `PAREN_FROM_ITEM { '(' FromItem ')' }`.
fn from_primary(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    if p.at(K::L_PAREN) {
        let query =
            p.nth_at_kw(1, kw::SELECT) || p.nth_at_kw(1, kw::VALUES) || p.nth_at_kw(1, kw::WITH);
        let m = p.start();
        // A derived table opens a query: two depth units (R-M5-65, `nest_query`).
        let inside = |p: &mut Parser<'_>| {
            p.bump(); // (
            if query {
                select_stmt_node(p);
            } else if from_item(p).is_none() {
                p.error(E::ExpectedIdentifier);
            }
            expect_r_paren(p);
        };
        let _ = if query {
            p.nest_query(inside)
        } else {
            p.nest(inside)
        };
        if query {
            opt_alias(p, false);
            return Some(m.complete(p, K::SUBQUERY_REF));
        }
        return Some(m.complete(p, K::PAREN_FROM_ITEM));
    }
    if !nth_is_nm(p, 0) {
        return None;
    }
    let m = p.start();
    let call = p.start();
    qualified_nm(p);
    if p.at(K::L_PAREN) {
        arg_list(p);
        call.complete(p, K::CALL_EXPR);
        opt_alias(p, false);
        return Some(m.complete(p, K::FUNCTION_REF));
    }
    call.abandon(p);
    opt_alias(p, false);
    opt_indexed_by(p);
    Some(m.complete(p, K::TABLE_REF))
}

/// ## m5-t16d: the operand of `x [NOT] IN [schema.]table` (`expr in_op nm dbnm
/// paren_exprlist`): `TABLE_REF { QUALIFIED_NAME }`, a relation the statement reads, or
/// `FUNCTION_REF { CALL_EXPR { QUALIFIED_NAME ARG_LIST } }` for a table-valued function (its
/// arguments may be empty). At a name ([`nth_is_nm`]; a string names a table there on the
/// server, not read: fail closed).
pub(crate) fn in_table(p: &mut Parser<'_>) {
    let m = p.start();
    let call = p.start();
    qualified_nm(p);
    if p.at(K::L_PAREN) {
        arg_list(p);
        call.complete(p, K::CALL_EXPR);
        m.complete(p, K::FUNCTION_REF);
    } else {
        call.abandon(p);
        m.complete(p, K::TABLE_REF);
    }
}

/// `ARG_LIST { '(' (ARG (',' ARG)*)? ')' }` of a table-valued function (`exprlist`, may be
/// empty), one nesting level.
fn arg_list(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        if !p.at(K::R_PAREN) {
            loop {
                let a = p.start();
                expr_or_missing(p);
                a.complete(p, K::ARG);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::ARG_LIST);
}

/// `INDEXED_BY { 'INDEXED' 'BY' NAME | 'NOT' 'INDEXED' }` when one is here.
pub(crate) fn opt_indexed_by(p: &mut Parser<'_>) {
    if p.at_kw(kw::INDEXED) {
        let m = p.start();
        p.bump();
        if p.expect_kw(kw::BY) {
            expect_nm(p, K::NAME);
        }
        m.complete(p, K::INDEXED_BY);
    } else if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::INDEXED) {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::INDEXED_BY);
    }
}

/// `kind { '(' item (',' item)* ')' }` of SQLite names (`COLUMN_LIST` of `NAME_REF`s,
/// `COLUMN_ALIAS_LIST` of `NAME`s), at `(`; never empty.
pub(crate) fn name_list(p: &mut Parser<'_>, kind: K, item: K) -> CompletedMarker {
    let m = p.start();
    p.bump(); // (
    loop {
        if nth_is_nm(p, 0) {
            nm_node(p, item);
        } else {
            p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
    expect_r_paren(p);
    m.complete(p, kind)
}

/// `GROUP_BY_CLAUSE { 'GROUP' 'BY' Expr (',' Expr)* }`.
fn group_by(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // GROUP
    if p.expect_kw(kw::BY) {
        expr_list(p);
    }
    m.complete(p, K::GROUP_BY_CLAUSE);
}

/// `ORDER_BY_CLAUSE { 'ORDER' 'BY' SORT_ITEM (',' SORT_ITEM)* }` (each `Expr [ASC|DESC]
/// [NULLS FIRST|LAST]`, the core's sort items).
pub(crate) fn order_by(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ORDER
    if p.expect_kw(kw::BY) {
        sort_items(p);
    }
    m.complete(p, K::ORDER_BY_CLAUSE);
}

/// `LIMIT_CLAUSE { 'LIMIT' Expr ((',' | 'OFFSET') Expr)? }`.
fn limit_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // LIMIT
    expr_or_missing(p);
    if p.at_kw(kw::OFFSET) || p.at(K::COMMA) {
        p.bump();
        expr_or_missing(p);
    }
    m.complete(p, K::LIMIT_CLAUSE);
}

/// `WITH_CLAUSE { 'WITH' 'RECURSIVE'? COMMON_TABLE_EXPR (',' COMMON_TABLE_EXPR)* }`, each
/// `COMMON_TABLE_EXPR { NAME COLUMN_ALIAS_LIST? 'AS' MATERIALIZED? '(' SELECT_STMT ')' }`.
pub(crate) fn with_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // WITH
    p.eat_kw(kw::RECURSIVE);
    loop {
        let c = p.start();
        expect_nm(p, K::NAME);
        if p.at(K::L_PAREN) {
            name_list(p, K::COLUMN_ALIAS_LIST, K::NAME);
        }
        p.expect_kw(kw::AS);
        if p.at_kw(kw::MATERIALIZED) || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::MATERIALIZED)) {
            let mm = p.start();
            p.eat_kw(kw::NOT);
            p.bump();
            mm.complete(p, K::MATERIALIZED);
        }
        if p.at(K::L_PAREN) {
            // A CTE body opens a query (R-M5-65).
            let _ = p.nest_query(|p| {
                p.bump(); // (
                select_stmt_node(p);
                expect_r_paren(p);
            });
        } else {
            p.error(E::UnexpectedToken);
        }
        c.complete(p, K::COMMON_TABLE_EXPR);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::WITH_CLAUSE);
}

/// `WINDOW_CLAUSE { 'WINDOW' NAMED_WINDOW (',' NAMED_WINDOW)* }`, each `NAMED_WINDOW { NAME
/// 'AS' WINDOW_SPEC }`.
fn window_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // WINDOW
    loop {
        let w = p.start();
        if super::nth_is_window_name(p, 0) {
            nm_node(p, K::NAME);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        p.expect_kw(kw::AS);
        if p.at(K::L_PAREN) {
            window_spec(p);
        } else {
            p.error(E::UnexpectedToken);
        }
        w.complete(p, K::NAMED_WINDOW);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::WINDOW_CLAUSE);
}

/// `WINDOW_SPEC { '(' NAME_REF? PARTITION_BY_CLAUSE? ORDER_BY_CLAUSE? FRAME_CLAUSE? ')' }`, at
/// `(`, one nesting level.
pub(crate) fn window_spec(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        let frame_word =
            |p: &Parser<'_>| p.at_kw(kw::RANGE) || p.at_kw(kw::ROWS) || p.at_kw(kw::GROUPS);
        if super::nth_is_window_name(p, 0) && !p.at_kw(kw::PARTITION) && !frame_word(p) {
            nm_node(p, K::NAME_REF);
        }
        if p.at_kw(kw::PARTITION) {
            let pb = p.start();
            p.bump();
            if p.expect_kw(kw::BY) {
                expr_list(p);
            }
            pb.complete(p, K::PARTITION_BY_CLAUSE);
        }
        if p.at_kw(kw::ORDER) {
            order_by(p);
        }
        if frame_word(p) {
            frame_clause(p);
        }
        expect_r_paren(p);
    });
    m.complete(p, K::WINDOW_SPEC);
}

/// `FRAME_CLAUSE { ('RANGE' | 'ROWS' | 'GROUPS') (FRAME_BOUND | 'BETWEEN' FRAME_BOUND 'AND'
/// FRAME_BOUND) FRAME_EXCLUSION? }`.
fn frame_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // RANGE | ROWS | GROUPS
    if p.at_kw(kw::BETWEEN) {
        p.bump();
        frame_bound(p, true);
        p.expect_kw(kw::AND);
        frame_bound(p, false);
    } else {
        frame_bound(p, true);
    }
    if p.at_kw(kw::EXCLUDE) {
        let x = p.start();
        p.bump();
        if p.at_kw(kw::NO) {
            p.bump();
            p.expect_kw(kw::OTHERS);
        } else if p.at_kw(kw::CURRENT) {
            p.bump();
            p.expect_kw(kw::ROW);
        } else if p.at_kw(kw::GROUP) || p.at_kw(kw::TIES) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        x.complete(p, K::FRAME_EXCLUSION);
    }
    m.complete(p, K::FRAME_CLAUSE);
}

/// `FRAME_BOUND { 'UNBOUNDED' ('PRECEDING' | 'FOLLOWING') | 'CURRENT' 'ROW' | Expr ('PRECEDING'
/// | 'FOLLOWING') }`; a start bound is never `UNBOUNDED FOLLOWING`, an end bound never
/// `UNBOUNDED PRECEDING`.
fn frame_bound(p: &mut Parser<'_>, start: bool) {
    let m = p.start();
    if p.at_kw(kw::UNBOUNDED) {
        p.bump();
        if start {
            p.expect_kw(kw::PRECEDING);
        } else {
            p.expect_kw(kw::FOLLOWING);
        }
    } else if p.at_kw(kw::CURRENT) && p.nth_at_kw(1, kw::ROW) {
        p.bump();
        p.bump();
    } else {
        expr_or_missing(p);
        if !(p.eat_kw(kw::PRECEDING) || p.eat_kw(kw::FOLLOWING)) {
            p.expect_kw(kw::PRECEDING);
        }
    }
    m.complete(p, K::FRAME_BOUND);
}
