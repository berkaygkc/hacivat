//! Expression primaries (SQL-PARSE-03 step 1, the core part): literals, parameters, variables,
//! names and calls, parenthesised expressions, row lists and subqueries, `CASE`, `CAST`,
//! `EXISTS`, and the type names `CAST` and `::` read. Every primary that holds another
//! expression goes through `Parser::nest`.

use sql_dialect::kw;
use sql_syntax::SyntaxKind as K;

use super::recovery::{ALIAS_STOP, EXPR_KWS, LIST_TOKENS, STATEMENT_KWS};
use super::{
    at_op, expect_r_paren, expr_or_missing, is_mysql, is_pg, is_sqlite, name_node, nth_is_name,
    nth_starts_query, qualified_name, select,
};
use crate::ParseErrorCode as E;
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// One primary, or `None` when the current token cannot start one (the caller reports the
/// missing expression).
pub(crate) fn primary(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    // ## m5-t13: PostgreSQL's primaries (typed literals, string continuation, `ARRAY`, special
    // forms, calls with `FILTER`/`OVER`/`WITHIN GROUP`, keyword positions).
    if is_pg(p) {
        return crate::grammar::pg::expr::primary(p);
    }
    // ## m5-t15: MySQL's primaries (introducers, `@v :=`, JSON paths, special forms, calls with
    // `OVER`, `MATCH … AGAINST`, name rules).
    if is_mysql(p) {
        return crate::grammar::mysql::expr::primary(p);
    }
    match p.current() {
        K::NUMBER | K::STRING | K::DOLLAR_STRING | K::BIT_STRING | K::HEX_STRING => {
            let m = p.start();
            p.bump();
            Some(m.complete(p, K::LITERAL))
        }
        K::POSITIONAL_PARAM | K::QUESTION_PARAM | K::NAMED_PARAM => {
            let m = p.start();
            p.bump();
            Some(m.complete(p, K::PARAM_EXPR))
        }
        K::USER_VAR | K::SYSTEM_VAR => {
            let m = p.start();
            p.bump();
            Some(m.complete(p, K::VAR_EXPR))
        }
        K::L_PAREN => Some(paren(p)),
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => Some(name_or_call(p)),
        K::WORD => word(p),
        _ => None,
    }
}

/// A primary that starts with a word.
fn word(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let call_follows = p.nth(1) == K::L_PAREN;
    // The structural words are matched by spelling: a dialect's keyword table need not list
    // them (MySQL's has no `CAST`).
    let w = p.current_text();
    let is = |s: &str| w.eq_ignore_ascii_case(s);
    if !call_follows
        && [
            "NULL",
            "TRUE",
            "FALSE",
            "CURRENT_DATE",
            "CURRENT_TIME",
            "CURRENT_TIMESTAMP",
            "LOCALTIME",
            "LOCALTIMESTAMP",
        ]
        .iter()
        .any(|s| is(s))
    {
        let m = p.start();
        p.bump();
        return Some(m.complete(p, K::LITERAL));
    }
    if is("CASE") {
        return Some(case(p));
    }
    if is("CAST") && call_follows {
        return Some(cast_call(p));
    }
    if is("EXISTS") && call_follows {
        return Some(exists(p));
    }
    // ## m5-t17: SQLite's `RAISE(…)`.
    if is("RAISE") && call_follows && is_sqlite(p) {
        return Some(crate::grammar::sqlite::expr::raise(p));
    }
    // ## m5-t04b-fr1 (review M1): `ROW(…)` is a row constructor on PostgreSQL and MySQL.
    if is("ROW") && call_follows && (is_pg(p) || is_mysql(p)) {
        return Some(row(p));
    }
    // A clause or expression-structure keyword never starts an expression (it ends the missing
    // one); neither does a word the dialect reads as an operator, nor a join, clause or
    // statement word, even before `(` (`SELECT(1)`, `INTO(1)`, `LATERAL(1)`), unless the
    // dialect has a function of that name (`left(s, 2)`, `replace(…)`, MySQL `IF(…)`).
    // ## m5-t17: at an expression's start SQLite's parser takes every keyword that falls back to
    // an identifier as a name (`end`, `glob`, `left`, `indexed`, …); a reserved word goes on to
    // the core's rules below (a clause word ends the expression, another is
    // `ReservedWordAsIdentifier`). `CAST`, `RAISE` and `CURRENT_DATE|TIME|TIMESTAMP` are no
    // names there (the parser has an action for them: `CAST(`, `RAISE(`, the bare literal).
    if is_sqlite(p) && !crate::grammar::sqlite::reserved(w) {
        let ctime = ["CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP"]
            .iter()
            .any(|s| is(s));
        if is("CAST") || is("RAISE") || ctime {
            return None;
        }
        return Some(name_or_call(p));
    }
    let callable = call_follows && callable_reserved(p, w);
    if let Some(k) = p.nth_kw(0)
        && (EXPR_KWS.contains(k)
            || (ALIAS_STOP.contains(k) && !callable)
            || (call_follows && STATEMENT_KWS.contains(k) && !callable))
    {
        return None;
    }
    if !callable && crate::expr::is_operator_word(p, p.current_text()) {
        return None;
    }
    Some(name_or_call(p))
}

/// `COLUMN_REF { QUALIFIED_NAME }` or `CALL_EXPR { QUALIFIED_NAME ARG_LIST }`. A reserved word
/// read as a column is `ReservedWordAsIdentifier` (Tolerant remaps it); a function name may be
/// one (`left(…)`, MySQL `IF(…)`, `REPLACE(…)`).
fn name_or_call(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    // A call when the name (all its parts) is followed by `(`.
    let mut n = 1;
    while n < 64 && p.nth(n) == K::DOT && nth_is_name(p, n + 1) {
        n += 2;
    }
    let is_call = p.nth(n) == K::L_PAREN;
    // A reserved word names a function only where the dialect has one (## m5-t04b-fr1, M1).
    let check_reserved = !is_call || (n == 1 && !callable_reserved(p, p.current_text()));
    // ## m5-t17: a SQLite function name is one name (`main.f(…)` is a syntax error there).
    if is_call && n > 1 && is_sqlite(p) {
        p.error(E::UnexpectedToken);
    }
    qualified_name(p, check_reserved);
    if is_call && p.at(K::L_PAREN) {
        let ordered = arg_list(p);
        // ## m5-t17: SQLite's `FILTER (WHERE …)` and `OVER …` after a call.
        if is_sqlite(p) {
            crate::grammar::sqlite::expr::call_suffix(p, ordered);
        }
        m.complete(p, K::CALL_EXPR)
    } else {
        m.complete(p, K::COLUMN_REF)
    }
}

/// Reserved words every core dialect has a function of (PostgreSQL's `current_timestamp(3)`
/// precision form included).
const CALLABLE: &[&str] = &[
    "LEFT",
    "RIGHT",
    "REPLACE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "LOCALTIME",
    "LOCALTIMESTAMP",
];

/// MySQL/MariaDB functions whose names the server reserves (the manual's "Keywords and
/// Reserved Words" notes and the function reference; Task 15 extends the list).
const CALLABLE_MYSQL: &[&str] = &[
    "IF",
    "INSERT",
    "MOD",
    "CHAR",
    "CONVERT",
    "DATABASE",
    "SCHEMA",
    "REPEAT",
    "DEFAULT",
    "CURRENT_DATE",
    "CURRENT_USER",
    "UTC_DATE",
    "UTC_TIME",
    "UTC_TIMESTAMP",
];

/// Whether `word`, reserved or a statement/clause keyword, names a function in this dialect.
fn callable_reserved(p: &Parser<'_>, word: &str) -> bool {
    let is = |list: &[&str]| list.iter().any(|w| w.eq_ignore_ascii_case(word));
    is(CALLABLE) || (is_mysql(p) && is(CALLABLE_MYSQL))
}

/// `ROW_EXPR { 'ROW' '(' (Expr (',' Expr)*)? ')' }`, at `ROW` before `(`, one nesting level.
pub(crate) fn row(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // ROW
        p.bump(); // (
        if !p.at(K::R_PAREN) {
            loop {
                expr_or_missing(p);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::ROW_EXPR)
}

/// Whether a `Star` starts here: `*`, or `name(.name)*.*` (a bounded look ahead of eight parts).
pub(crate) fn star_ahead(p: &Parser<'_>) -> bool {
    if p.current() == K::OP && p.current_text() == "*" {
        return true;
    }
    let mut n = 0;
    while n < 16 && nth_is_name(p, n) && p.nth(n + 1) == K::DOT {
        if p.nth(n + 2) == K::OP && p.nth_text(n + 2) == "*" {
            return true;
        }
        n += 2;
    }
    false
}

/// `STAR { (QUALIFIED_NAME '.')? '*' }`, where [`star_ahead`] said so.
pub(crate) fn star(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    if !at_op(p, "*") {
        qualified_name(p, false);
        p.bump(); // .
    }
    p.bump(); // *
    m.complete(p, K::STAR)
}

/// `ARG_LIST { '(' ('DISTINCT' | 'ALL')? (ARG (',' ARG)*)? ORDER_BY_CLAUSE? ')' }`, at `(`, one
/// nesting level; answers whether it holds an `ORDER BY`. ## m5-t16d: SQLite 3.44's aggregate
/// `ORDER BY` after at least one argument expression (`idj LP distinct exprlist ORDER BY
/// sortlist RP`; never after `*`), its sort expressions walked like any other.
fn arg_list(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    let mut ordered = false;
    let _ = p.nest(|p| {
        p.bump(); // (
        let quantified = p.at_kw(kw::DISTINCT) || p.at_kw(kw::ALL);
        if quantified {
            p.bump();
        }
        // ## m5-t17: SQLite takes a star only as `f(*)` (no `t.*`, no other argument, no
        // `DISTINCT`).
        let mut first = true;
        let mut exprs = false;
        if !p.at(K::R_PAREN) {
            loop {
                let a = p.start();
                let star_here = if is_sqlite(p) {
                    first && !quantified && at_op(p, "*") && p.nth(1) == K::R_PAREN
                } else {
                    star_ahead(p)
                };
                first = false;
                if star_here {
                    star(p);
                } else {
                    expr_or_missing(p);
                    exprs = true;
                }
                a.complete(p, K::ARG);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        if exprs && is_sqlite(p) && p.at_kw(kw::ORDER) && p.nth_at_kw(1, kw::BY) {
            crate::grammar::sqlite::gate(p, crate::grammar::sqlite::AGGREGATE_ORDER_BY_SINCE);
            crate::grammar::sqlite::select::order_by(p);
            ordered = true;
        }
        expect_r_paren(p);
    });
    m.complete(p, K::ARG_LIST);
    ordered
}

/// At `(`: `SUBQUERY_EXPR { '(' SELECT_STMT ')' }` when a query starts inside, else
/// `PAREN_EXPR { '(' Expr ')' }` or `ROW_EXPR { '(' Expr (',' Expr)* ')' }`. One nesting level
/// (past `max_depth` the group is one `ERROR` node inside the node).
pub(crate) fn paren(p: &mut Parser<'_>) -> CompletedMarker {
    if nth_starts_query(p, 1) {
        return subquery(p);
    }
    let m = p.start();
    let kind = p.nest(|p| {
        p.bump(); // (
        expr_or_missing(p);
        if p.at(K::COMMA) {
            while p.eat(K::COMMA) {
                expr_or_missing(p);
            }
            expect_r_paren(p);
            K::ROW_EXPR
        } else {
            expect_r_paren(p);
            K::PAREN_EXPR
        }
    });
    m.complete(p, kind.unwrap_or(K::PAREN_EXPR))
}

/// At `(` before a subquery: `SUBQUERY_EXPR { '(' SELECT_STMT ')' }` (an `IN` or a quantified
/// comparison's operand), one query nesting level (## m5-t13-fr1, R-M5-65: `nest_query`).
pub(crate) fn subquery(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let _ = p.nest_query(|p| {
        p.bump(); // (
        select::select_stmt_node(p);
        expect_r_paren(p);
    });
    m.complete(p, K::SUBQUERY_EXPR)
}

/// `CASE_EXPR { 'CASE' Expr? CASE_WHEN* CASE_ELSE? 'END' }`, one nesting level.
pub(crate) fn case(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // CASE
        if !p.at_kw(kw::WHEN) {
            expr_or_missing(p);
        }
        if !p.at_kw(kw::WHEN) {
            p.expect_kw(kw::WHEN);
        }
        while p.at_kw(kw::WHEN) {
            let w = p.start();
            p.bump();
            expr_or_missing(p);
            if p.expect_kw(kw::THEN) {
                expr_or_missing(p);
            } else {
                // The arm keeps its result slot so the next WHEN is not read as it.
                super::missing_expr(p);
            }
            w.complete(p, K::CASE_WHEN);
        }
        if p.at_kw(kw::ELSE) {
            let e = p.start();
            p.bump();
            expr_or_missing(p);
            e.complete(p, K::CASE_ELSE);
        }
        if !p.eat_kw(kw::END) {
            p.error(E::MissingEnd);
        }
    });
    m.complete(p, K::CASE_EXPR)
}

/// `CAST_EXPR { 'CAST' '(' Expr 'AS' TYPE_REF ')' }`, one nesting level.
pub(crate) fn cast_call(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // CAST
        p.bump(); // (
        expr_or_missing(p);
        // ## m5-t16c: MySQL 8.0.22+'s `CAST(ts AT TIME ZONE [INTERVAL] '+00:00' AS DATETIME[(n)])`.
        let at_time_zone =
            is_mysql(p) && p.at_kw(kw::AT) && p.nth_at_kw(1, kw::TIME) && p.nth_at_kw(2, kw::ZONE);
        if at_time_zone {
            crate::grammar::mysql::expr::cast_at_time_zone(p);
        }
        if p.expect_kw(kw::AS) {
            if at_time_zone && !p.at_kw(kw::DATETIME) {
                p.error(E::UnexpectedToken);
            }
            type_ref(p);
            if is_mysql(p) {
                crate::grammar::mysql::expr::cast_array(p);
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::CAST_EXPR)
}

/// `EXISTS_EXPR { 'EXISTS' '(' SELECT_STMT ')' }`, one nesting level.
pub(crate) fn exists(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    // ## m5-t13-fr1, R-M5-65: a query level.
    let _ = p.nest_query(|p| {
        p.bump(); // EXISTS
        p.bump(); // (
        select::select_stmt_node(p);
        expect_r_paren(p);
    });
    m.complete(p, K::EXISTS_EXPR)
}

/// `TYPE_REF { QUALIFIED_NAME TYPE_MODIFIERS? }` (the core's type names: a name and its
/// modifiers, `varchar(20)`, `numeric(10, 2)`; multi-word and array types are the dialect
/// tasks'). Any word is a type name (`int`, `char`, `date` are keywords).
pub(crate) fn type_ref(p: &mut Parser<'_>) {
    // ## m5-t17: SQLite's type names (a run of names, signed modifiers).
    if is_sqlite(p) {
        crate::grammar::sqlite::expr::type_ref(p);
        return;
    }
    // ## m5-t13: PostgreSQL's type names (multi-word names, modifiers, time zones, arrays).
    if is_pg(p) {
        crate::grammar::pg::types::type_ref(p);
        return;
    }
    // ## m5-t15: MySQL's cast types (Task 16 widens them for column definitions).
    if is_mysql(p) {
        crate::grammar::mysql::expr::cast_type(p);
        return;
    }
    let m = p.start();
    if nth_is_name(p, 0) {
        qualified_name(p, false);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if p.at(K::L_PAREN) {
        let t = p.start();
        let _ = p.nest(|p| {
            p.bump(); // (
            if !p.at(K::R_PAREN) {
                loop {
                    expr_or_missing(p);
                    if !p.eat(K::COMMA) {
                        break;
                    }
                }
            }
            expect_r_paren(p);
        });
        t.complete(p, K::TYPE_MODIFIERS);
    }
    m.complete(p, K::TYPE_REF);
}

/// `x IN (…)`'s list after `IN`: at `(`, the subquery or the parenthesised list (the tokens of
/// the `IN_EXPR` itself), one nesting level.
pub(crate) fn in_list(p: &mut Parser<'_>) {
    // ## m5-t16d: SQLite's `x IN [schema.]table` and `x IN [schema.]f(args)`.
    if is_sqlite(p) && crate::grammar::sqlite::nth_is_nm(p, 0) {
        crate::grammar::sqlite::select::in_table(p);
        return;
    }
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    if nth_starts_query(p, 1) {
        subquery(p);
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        if p.at(K::R_PAREN) {
            // `IN ()`: SQLite only.
            if !super::is_sqlite(p) {
                p.error(E::ExpectedExpression);
            }
        } else {
            loop {
                if crate::expr::expr(p).is_none() {
                    p.err_recover(E::ExpectedExpression, &LIST_TOKENS, &EXPR_KWS);
                }
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        expect_r_paren(p);
    });
}

/// Whether a quantified comparison follows the operator (`= ANY (…)`, `> ALL (…)`, `SOME`):
/// PostgreSQL (any operator, an array or a subquery) and MySQL/MariaDB (a subquery).
pub(crate) fn quantifier_ahead(p: &Parser<'_>, after: usize) -> bool {
    if !(is_pg(p) || is_mysql(p)) {
        return false;
    }
    let q = p.nth_kw(after);
    let quant = q == Some(kw::ANY) || q == Some(kw::ALL) || q == Some(kw::SOME);
    quant && p.nth(after + 1) == K::L_PAREN && (is_pg(p) || nth_starts_query(p, after + 2))
}

/// The `( SELECT_STMT | Expr )` of a quantified comparison, after its `ANY`/`ALL`/`SOME` (the
/// tokens of the `QUANTIFIED_EXPR` itself), one nesting level.
pub(crate) fn quantified_operand(p: &mut Parser<'_>) {
    // ## m5-t13-fr1, R-M5-65: a subquery is a query level.
    if nth_starts_query(p, 1) {
        let _ = p.nest_query(|p| {
            p.bump(); // (
            select::select_stmt_node(p);
            expect_r_paren(p);
        });
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        expr_or_missing(p);
        expect_r_paren(p);
    });
}

/// A name where the grammar needs one after `.` in a `FieldExpr`, or `*`.
pub(crate) fn field_part(p: &mut Parser<'_>) {
    if at_op(p, "*") {
        let m = p.start();
        p.bump();
        m.complete(p, K::STAR);
    } else if nth_is_name(p, 0) {
        name_node(p, K::NAME_REF, false);
    } else {
        p.error(E::ExpectedIdentifier);
    }
}
