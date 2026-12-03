//! MySQL/MariaDB queries (M5 Task 15; SQL-PARSE-02 MySQL, P3): the `SELECT`, `WITH`, `VALUES`,
//! `TABLE` and `(` rows of the dispatch, and every query a MySQL statement holds (subqueries,
//! derived tables, CTE bodies, `INSERT … SELECT`), as the MySQL 8.0/8.4 Reference Manual and the
//! MariaDB Knowledge Base describe them (Inferred; Task 20's differential checks them):
//!
//! - `SELECT_STMT { WITH_CLAUSE? QueryBody ORDER_BY_CLAUSE? LIMIT_CLAUSE? (MariaDB:
//!   OFFSET_CLAUSE? FETCH_CLAUSE?) (INTO_CLAUSE | LOCKING_CLAUSE)* }`;
//! - `SELECT_CORE { 'SELECT' (SELECT_MODIFIERS | DISTINCT_CLAUSE)* TARGET_LIST INTO_CLAUSE?
//!   FROM_CLAUSE? WHERE_CLAUSE? GROUP_BY_CLAUSE? HAVING_CLAUSE? WINDOW_CLAUSE? }`, the options
//!   in any order as the server takes them; `FROM DUAL`; string aliases (`AS 'x'`);
//! - set operations flat per level (R-M5-53; `INTERSECT` binds tighter), `VALUES ROW(…)`
//!   (MySQL) / `VALUES (…)` (MariaDB), `TABLE t` (MySQL);
//! - `FROM` items: tables with `PARTITION (…)`, MariaDB `FOR SYSTEM_TIME …` (parsed, then marked
//!   classifier-unsupported: P-M3b-8), aliases and index hints (`USE|FORCE|IGNORE INDEX|KEY [FOR
//!   …] (…)`); derived tables (MySQL `LATERAL`); joins (`[INNER|CROSS] JOIN`, `STRAIGHT_JOIN`,
//!   `LEFT|RIGHT [OUTER] JOIN`, `NATURAL …`): a comma binds looser than a join (`a, b JOIN c ON
//!   …`: the `ON` sees `b` and `c` only, alg/12 RES-01's matrix);
//! - `INTO @v, …` / `INTO OUTFILE 'f' …` / `INTO DUMPFILE 'f'` only in the statement's own query
//!   (never in a subquery, a CTE, an `INSERT … SELECT` or a set-operation operand): it sets
//!   variables or writes a file, and the tree shows it as an `INTO_CLAUSE`;
//! - locking clauses `FOR UPDATE|SHARE [OF …] [NOWAIT | SKIP LOCKED]`, `LOCK IN SHARE MODE`.
//!
//! Every nested query goes through `Parser::nest_query` (R-M5-65), every other group through
//! `Parser::nest`.

use sql_dialect::kw;
use sql_dialect::prec::prec_table;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::{
    Gate, at_word, expect_name, expect_qualified_name, is_mariadb, mariadb_since, mysql_since,
    name, name_list_in_parens, nth_name_ok, nth_word, oracle_mode_unsupported, qualified_name,
};
use crate::ParseErrorCode as E;
use crate::grammar::core::recovery::{CLAUSE_KWS, LIST_TOKENS};
use crate::grammar::core::{
    at_op, atom, expect_r_paren, expr_or_missing, finish_statement, nth_is_name, nth_starts_query,
    stops_name,
};
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// Where a query stands: the statement's own query may hold `INTO`; a nested one may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Top,
    Nested,
}

// ---------------------------------------------------------------- the dispatch rows

/// The `SELECT` and `(` rows.
pub(crate) fn select_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    select_stmt_children(p, Level::Top);
    finish_statement(p);
    StmtKind::Select
}

/// The `WITH` row: the WITH clause, then a query (`Select`), or an `UPDATE`/`DELETE` read by
/// its own rule (MySQL; MariaDB's WITH takes a query only). `WITH … INSERT|REPLACE` is an error
/// (MySQL puts the WITH clause inside: `INSERT … WITH … SELECT`); the statement is still read.
pub(crate) fn with_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    let kind = with_then_statement(p);
    finish_statement(p);
    kind
}

fn with_then_statement(p: &mut Parser<'_>) -> StmtKind {
    with_clause(p);
    if starts_query_body(p) {
        let body = query_expr(p, u8::MAX, Level::Top, None);
        if body.is_none() {
            p.expect_kw(kw::SELECT);
        }
        trailing(p, Level::Top, body.is_some_and(|b| b.1));
        return StmtKind::Select;
    }
    if p.at_kw(kw::UPDATE) || p.at_kw(kw::DELETE) {
        if is_mariadb(p) {
            // MariaDB's WITH clause precedes a SELECT only (Inferred; Task 20 checks).
            p.error(E::UnsupportedFeature);
        }
        return if p.at_kw(kw::UPDATE) {
            super::dml::update_children(p);
            StmtKind::Update
        } else {
            super::dml::delete_children(p);
            StmtKind::Delete
        };
    }
    if p.at_kw(kw::INSERT) || p.at_kw(kw::REPLACE) {
        p.error(E::UnsupportedFeature);
        return super::dml::insert_children(p);
    }
    p.expect_kw(kw::SELECT);
    StmtKind::Select
}

/// The `VALUES` row: `Values`, or `Select` when a set operation or a query clause follows.
/// ## m5-t16c (supersedes ## m5-t15-fr1's "no `INTO`"): on MySQL a statement that starts with
/// `VALUES` or `TABLE` takes the trailing `INTO` of its own query (`TABLE t INTO @x`, `TABLE t
/// ORDER BY a INTO @x`, `VALUES ROW(1) ORDER BY 1 INTO @x` read on MySQL 8.0 and 8.4 in Task 20's
/// differential, CI run 46968950308): a `Select` with its `INTO_CLAUSE`. MariaDB: no evidence,
/// still an error.
pub(crate) fn values_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    let m = p.start();
    values_children(p, false);
    let kind = if query_continues(p) || mysql_into_follows(p) {
        let first = m.complete(p, K::VALUES_STMT);
        let body = query_expr(p, u8::MAX, Level::Top, Some(first));
        trailing(p, own_query_level(p), body.is_some_and(|b| b.1));
        StmtKind::Select
    } else {
        m.abandon(p);
        StmtKind::Values
    };
    finish_statement(p);
    kind
}

/// The `TABLE` row (MySQL 8.0.19+; MariaDB has no `TABLE` statement): `Table`, or `Select` when
/// a set operation or a query clause follows.
pub(crate) fn table_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    let m = p.start();
    table_children(p);
    let kind = if query_continues(p) || mysql_into_follows(p) {
        let first = m.complete(p, K::TABLE_STMT);
        let body = query_expr(p, u8::MAX, Level::Top, Some(first));
        trailing(p, own_query_level(p), body.is_some_and(|b| b.1));
        StmtKind::Select
    } else {
        m.abandon(p);
        StmtKind::Table
    };
    finish_statement(p);
    kind
}

/// ## m5-t16c: MySQL's `INTO` right after a `VALUES` or `TABLE` statement's body.
fn mysql_into_follows(p: &Parser<'_>) -> bool {
    !is_mariadb(p) && p.at_kw(kw::INTO)
}

/// ## m5-t16c: the level of a `VALUES` or `TABLE` statement's own query: MySQL's may hold the
/// trailing `INTO` (`Top`), MariaDB's may not.
fn own_query_level(p: &Parser<'_>) -> Level {
    if is_mariadb(p) {
        Level::Nested
    } else {
        Level::Top
    }
}

/// Whether a query body starts here: `SELECT`, `VALUES`, `TABLE` or `(`.
fn starts_query_body(p: &Parser<'_>) -> bool {
    p.at(K::L_PAREN) || p.at_kw(kw::SELECT) || p.at_kw(kw::VALUES) || p.at_kw(kw::TABLE)
}

/// Whether a set operation or a query clause continues a query here.
fn query_continues(p: &Parser<'_>) -> bool {
    peek_set_op(p).is_some()
        || p.at_kw(kw::ORDER)
        || p.at_kw(kw::LIMIT)
        || (is_mariadb(p) && (p.at_kw(kw::OFFSET) || p.at_kw(kw::FETCH)))
}

// ---------------------------------------------------------------- queries

/// `SELECT_STMT { … }` as a node (a subquery, a derived table, a CTE body, an INSERT's source).
pub(crate) fn select_stmt_node(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    select_stmt_children(p, Level::Nested);
    m.complete(p, K::SELECT_STMT)
}

/// The children of a `SELECT_STMT`: `WITH`, the body, the trailing clauses.
pub(crate) fn select_stmt_children(p: &mut Parser<'_>, level: Level) {
    if p.at_kw(kw::WITH) {
        with_clause(p);
    }
    let body = query_expr(p, u8::MAX, level, None);
    if body.is_none() {
        p.expect_kw(kw::SELECT);
    }
    trailing(p, level, body.is_some_and(|b| b.1));
}

/// The set-operation level of the current word (`UNION`, `INTERSECT`, `EXCEPT`).
fn peek_set_op(p: &Parser<'_>) -> Option<u8> {
    if p.current() != K::WORD {
        return None;
    }
    prec_table(p.ctx().id)?.set_op_level(p.current_text())
}

/// A query body with set operations, flat per level (R-M5-53), after `read` when its first
/// operand was read already. Answers the body and whether it holds an `INTO` (only a sole
/// `SELECT_CORE` of the statement's own query may). An `INTO` in a set operation's operand is
/// an error (at the operator: "Misplaced INTO clause").
fn query_expr(
    p: &mut Parser<'_>,
    max_level: u8,
    level: Level,
    read: Option<CompletedMarker>,
) -> Option<(CompletedMarker, bool)> {
    let (first, mut into) = match read {
        Some(m) => (m, false),
        None => query_primary(p, level)?,
    };
    let mut lhs = first;
    while let Some(op_level) = peek_set_op(p) {
        if op_level > max_level {
            break;
        }
        if into {
            p.error(E::UnexpectedToken);
            into = false;
        }
        let m = lhs.precede(p);
        while peek_set_op(p) == Some(op_level) {
            if into {
                p.error(E::UnexpectedToken);
                into = false;
            }
            p.bump();
            if p.at_kw(kw::ALL) || p.at_kw(kw::DISTINCT) {
                p.bump();
            }
            // ## m5-t16c: on MySQL the statement's own query may hold its `INTO` in the last
            // operand of a set operation (`SELECT a FROM t UNION SELECT b INTO @x FROM u` reads
            // on MySQL 8.0 and 8.4 in Task 20's differential, CI run 46968950308; deprecated): the
            // operand reads it, and another operator after it is an error (above).
            let operand = if level == Level::Top && !is_mariadb(p) {
                Level::Top
            } else {
                Level::Nested
            };
            match query_expr(p, op_level - 1, operand, None) {
                None => {
                    p.expect_kw(kw::SELECT);
                }
                Some((_, operand_into)) => into = operand_into,
            }
        }
        lhs = m.complete(p, K::SET_OPERATION);
    }
    Some((lhs, into))
}

/// One operand of a query: `SELECT_CORE`, `VALUES_STMT`, `TABLE_STMT` or `PAREN_QUERY`; answers
/// whether it read an `INTO`.
fn query_primary(p: &mut Parser<'_>, level: Level) -> Option<(CompletedMarker, bool)> {
    if p.at_kw(kw::SELECT) {
        return Some(select_core(p, level));
    }
    if p.at_kw(kw::VALUES) {
        return Some((values(p, false), false));
    }
    if p.at_kw(kw::TABLE) {
        return Some((table(p), false));
    }
    if p.at(K::L_PAREN) {
        let m = p.start();
        // ## m5-t13-fr1, R-M5-65: a query level.
        let _ = p.nest_query(|p| {
            p.bump(); // (
            select_stmt_node(p);
            expect_r_paren(p);
        });
        return Some((m.complete(p, K::PAREN_QUERY), false));
    }
    None
}

/// `VALUES_STMT { 'VALUES' VALUES_ROW (',' VALUES_ROW)* }` at `VALUES` (or `VALUE` in an
/// INSERT). A query's rows are `ROW(…)` on MySQL (the manual: "ROW() is required" outside
/// INSERT) and `(…)` on MariaDB, never empty; an INSERT's (`insert`) take either form on MySQL,
/// may be empty (`VALUES ()`) and hold `DEFAULT`. ## m5-t16d: MySQL's `ROW()` may be empty in a
/// query too (`VALUES ROW()` answers 3942 after the parse on MySQL 8.0 and 8.4 in Task 20's
/// differential, CI run 46968950308: `opt_values` is empty in the grammar).
pub(crate) fn values(p: &mut Parser<'_>, insert: bool) -> CompletedMarker {
    let m = p.start();
    values_children(p, insert);
    m.complete(p, K::VALUES_STMT)
}

/// The children of a `VALUES_STMT` (see [`values`]).
fn values_children(p: &mut Parser<'_>, insert: bool) {
    p.bump(); // VALUES | VALUE
    loop {
        let r = p.start();
        let row_kw = p.at_kw(kw::ROW) && p.nth(1) == K::L_PAREN;
        if row_kw {
            if is_mariadb(p) {
                p.error(E::UnsupportedFeature);
            }
            p.bump(); // ROW
        } else if !insert && !is_mariadb(p) && p.at(K::L_PAREN) {
            // MySQL's VALUES statement needs `ROW(…)`.
            p.error(E::ExpectedKeyword);
        }
        if p.at(K::L_PAREN) {
            let _ = p.nest(|p| {
                p.bump(); // (
                if p.at(K::R_PAREN) {
                    if !insert && !row_kw {
                        p.error(E::ExpectedExpression);
                    }
                } else {
                    loop {
                        crate::grammar::core::expr_or_default(p);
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

/// `TABLE_STMT { 'TABLE' QUALIFIED_NAME }` at `TABLE` (MySQL 8.0.19+; an error on MariaDB).
fn table(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    table_children(p);
    m.complete(p, K::TABLE_STMT)
}

fn table_children(p: &mut Parser<'_>) {
    if is_mariadb(p) {
        p.error(E::UnsupportedFeature);
    } else {
        // ## m5-t16c-fr1: the `TABLE` statement is MySQL 8.0.19+ (a version gate on a known
        // older server; R-M5-88).
        let gate = mysql_since(p, 8, 0, 19);
        if matches!(gate, Gate::No | Gate::Older(..)) {
            super::apply_gate(p, gate);
        }
    }
    p.bump(); // TABLE
    expect_qualified_name(p, 2);
}

/// After a query's body: `ORDER BY`, the limit (MariaDB also `OFFSET … ROWS` / `FETCH …`), then
/// `INTO` and the locking clauses in either order (the manual's positions: an `INTO` before or
/// after the locking clauses). `into` says whether the body already held one.
fn trailing(p: &mut Parser<'_>, level: Level, into: bool) {
    if p.at_kw(kw::ORDER) {
        order_by(p);
    }
    if p.at_kw(kw::LIMIT) {
        limit_clause(p, true);
    } else if is_mariadb(p) && (p.at_kw(kw::OFFSET) || p.at_kw(kw::FETCH)) {
        offset_fetch(p);
    }
    let mut into = into;
    let mut locks = 0u32;
    loop {
        if p.at_kw(kw::INTO) {
            if into {
                p.error(E::UnexpectedToken);
            }
            into_clause(p, level == Level::Top);
            into = true;
        } else if (p.at_kw(kw::FOR) && !nth_word(p, 1, "SYSTEM_TIME"))
            || (p.at_kw(kw::LOCK) && p.nth_at_kw(1, kw::IN))
        {
            if locks > 0 && is_mariadb(p) {
                // MariaDB takes one locking clause.
                p.error(E::UnexpectedToken);
            }
            locking_clause(p);
            locks += 1;
        } else {
            break;
        }
    }
}

/// `SELECT_CORE { … }` at `SELECT`; answers whether it read an `INTO` (allowed only in the
/// statement's own query).
fn select_core(p: &mut Parser<'_>, level: Level) -> (CompletedMarker, bool) {
    let m = p.start();
    p.bump(); // SELECT (an optimizer hint after it is trivia in this node, right after it)
    select_options(p);
    target_list(p);
    let into = p.at_kw(kw::INTO);
    if into {
        into_clause(p, level == Level::Top);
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
    (m.complete(p, K::SELECT_CORE), into)
}

/// Whether the current word is a select option other than `ALL`/`DISTINCT`/`DISTINCTROW`.
fn at_select_modifier(p: &Parser<'_>) -> bool {
    p.at_kw(kw::HIGH_PRIORITY)
        || p.at_kw(kw::STRAIGHT_JOIN)
        || p.at_kw(kw::SQL_SMALL_RESULT)
        || p.at_kw(kw::SQL_BIG_RESULT)
        || p.at_kw(kw::SQL_BUFFER_RESULT)
        || p.at_kw(kw::SQL_NO_CACHE)
        || p.at_kw(kw::SQL_CALC_FOUND_ROWS)
        || at_word(p, "SQL_CACHE")
}

/// The select options, in any order (the server's `select_option_list`): `ALL`, `DISTINCT`,
/// `DISTINCTROW` as `DISTINCT_CLAUSE`s (one only: "Incorrect usage of ALL and DISTINCT"), the
/// others as runs in `SELECT_MODIFIERS` (## m5-t16c: MySQL 8.0/8.4 still read `SQL_CACHE`, a
/// deprecated no-op: `SELECT SQL_CACHE a FROM t` reads on both in Task 20's differential).
fn select_options(p: &mut Parser<'_>) {
    // ## m5-t16c: `DISTINCT` and `DISTINCTROW` may repeat (`SELECT DISTINCT DISTINCT a` reads on
    // MySQL 8.0/8.4 and MariaDB 10.6/10.11/11.4: Task 20's differential, CI run 46968950308);
    // `ALL` with either is the server's "Incorrect usage of ALL and DISTINCT" (MySQL 1221 after
    // its parse, a syntax error on MariaDB), `ALL` twice is not read (no evidence).
    let (mut all, mut distinct) = (false, false);
    // ## m5-t20-fr3: `SQL_CACHE` with `SQL_NO_CACHE` is ER_WRONG_USAGE (1221) on MariaDB 10.6,
    // 10.11 and 11.4 (Task 20's differential, CI run 46892724060; a refusal its twin cannot see).
    let (mut cache, mut no_cache) = (false, false);
    loop {
        if p.at_kw(kw::DISTINCT) || p.at_kw(kw::ALL) || p.at_kw(kw::DISTINCTROW) {
            let is_all = p.at_kw(kw::ALL);
            if all || (is_all && distinct) {
                p.error(E::UnexpectedToken);
            }
            all |= is_all;
            distinct |= !is_all;
            let d = p.start();
            p.bump();
            d.complete(p, K::DISTINCT_CLAUSE);
        } else if at_select_modifier(p) {
            let m = p.start();
            while at_select_modifier(p) {
                cache |= at_word(p, "SQL_CACHE");
                no_cache |= p.at_kw(kw::SQL_NO_CACHE);
                if cache && no_cache {
                    p.error(E::UnexpectedToken);
                }
                p.bump();
            }
            m.complete(p, K::SELECT_MODIFIERS);
        } else {
            break;
        }
    }
}

/// `TARGET_LIST { TARGET (',' TARGET)* }`; a bare `*` only first (`SELECT a, *` is a syntax
/// error on both servers).
fn target_list(p: &mut Parser<'_>) {
    let m = p.start();
    let mut first = true;
    loop {
        let t = p.start();
        if atom::star_ahead(p) {
            if !first && at_op(p, "*") {
                p.error(E::UnexpectedToken);
            }
            star(p);
        } else {
            expr_or_missing(p);
            select_alias(p);
        }
        t.complete(p, K::TARGET);
        first = false;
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

/// MariaDB's `RETURNING` list: a `TARGET_LIST` of select items.
pub(crate) fn returning_targets(p: &mut Parser<'_>) {
    target_list(p);
}

/// `STAR { (QUALIFIED_NAME '.')? '*' }` (`*`, `t.*`, `db.t.*`).
fn star(p: &mut Parser<'_>) {
    let m = p.start();
    if !at_op(p, "*") {
        qualified_name(p, 2, true);
        p.bump(); // .
    }
    p.bump(); // *
    m.complete(p, K::STAR);
}

/// A select item's alias: `ALIAS { 'AS'? (NAME | 'string') }` (MySQL's `select_alias`: an
/// identifier or a string, with or without `AS`; a reserved word is an error after `AS` too).
/// ## m5-t16d: the string is a plain `'…'`/`"…"` one (`TEXT_STRING_sys`): an `N'…'` string is
/// no alias on either product (`SELECT _utf8mb4'a' N'b'` is an error, not an alias).
fn select_alias(p: &mut Parser<'_>) {
    let has_as = p.at_kw(kw::AS);
    if !has_as && !(super::expr::plain_string(p, 0) || nth_name_ok(p, 0)) {
        return;
    }
    let m = p.start();
    if has_as {
        p.bump();
    }
    if super::expr::plain_string(p, 0) {
        p.bump();
    } else if has_as
        && !(nth_is_name(p, 0) && !stops_name(p))
        // ## m5-t16c: `SELECT a AS offset`, `AS returning` (MySQL), `AS window` (MariaDB).
        && !super::expr::unreserved_name_word(p, 0)
    {
        p.error(E::ExpectedIdentifier);
    } else {
        name(p, K::NAME);
    }
    m.complete(p, K::ALIAS);
}

/// A table alias: `ALIAS { 'AS'? NAME COLUMN_ALIAS_LIST? }` (an identifier only; the column
/// list on a derived table, `with_columns`).
// ## m5-t16: `pub(crate)` (`LOCK TABLES`).
pub(crate) fn table_alias(p: &mut Parser<'_>, with_columns: bool) {
    let has_as = p.at_kw(kw::AS);
    // ## m5-t16c: neither server reserves `FULL` (there is no full join): `FROM a FULL JOIN b ON
    // …` is `a` aliased `full`, then an inner join (MySQL 8.0/8.4 and MariaDB 10.6/10.11/11.4 in
    // Task 20's differential, CI run 46968950308).
    let full = p.at_kw(kw::FULL) && !super::nth_reserved(p, 0);
    if !has_as && !(full || nth_name_ok(p, 0)) {
        return;
    }
    let m = p.start();
    if has_as {
        p.bump();
        expect_name(p, K::NAME);
    } else {
        name(p, K::NAME);
    }
    if with_columns && p.at(K::L_PAREN) {
        let c = p.start();
        name_list_in_parens(p, K::NAME, false);
        c.complete(p, K::COLUMN_ALIAS_LIST);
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

/// `FROM_CLAUSE { 'FROM' FromItem (',' FromItem)* }`, or `FROM_CLAUSE { 'FROM' DUAL_TABLE }`.
fn from_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // FROM
    if p.at_kw(kw::DUAL) {
        let d = p.start();
        p.bump();
        d.complete(p, K::DUAL_TABLE);
    } else {
        from_items(p);
    }
    m.complete(p, K::FROM_CLAUSE);
}

/// `FromItem (',' FromItem)*` (a comma binds looser than a join: each item holds its joins).
/// Answers whether the list is one plain table (`TABLE_REF`, with its partitions, alias and
/// index hints: no join, no comma, no derived table): an UPDATE's single-table form (## m5-t15-fr1,
/// read from what was parsed, never from a look ahead).
pub(crate) fn from_items(p: &mut Parser<'_>) -> bool {
    let mut n = 0;
    let mut single = false;
    loop {
        match from_item(p) {
            Some(m) => single = n == 0 && m.kind() == K::TABLE_REF,
            None => p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS),
        }
        n += 1;
        if !p.eat(K::COMMA) {
            break;
        }
    }
    single && n == 1
}

/// Whether a join operator starts here (no `FULL`: MySQL has no full join, and `full` is a name).
fn at_join(p: &Parser<'_>) -> bool {
    p.at_kw(kw::JOIN)
        || p.at_kw(kw::INNER)
        || p.at_kw(kw::CROSS)
        || p.at_kw(kw::LEFT)
        || p.at_kw(kw::RIGHT)
        || p.at_kw(kw::NATURAL)
        || p.at_kw(kw::STRAIGHT_JOIN)
}

/// A `FromItem` with its joins: `JOIN_EXPR { lhs JOIN_TYPE rhs JoinConstraint? }`, left-deep.
/// An outer join needs a condition, a natural join takes none, an inner join (`JOIN`,
/// `INNER`, `CROSS`, `STRAIGHT_JOIN`) may have one. ## m5-t16d: the servers' right-nested
/// joins (`t JOIN u JOIN v ON c1 ON c2` is `t JOIN (u JOIN v ON c1) ON c2`; see
/// [`joins_after`]).
pub(crate) fn from_item(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let lhs = from_primary(p)?;
    Some(joins_after(p, lhs))
}

/// The joins after `lhs`. ## m5-t16d: both products' grammars shift a join operator that
/// follows a join's right table (`%left CONDITIONLESS_JOIN` below the join words), so the right
/// operand of `JOIN`, `INNER JOIN`, `CROSS JOIN` and `LEFT|RIGHT [OUTER] JOIN` is itself a join
/// then (`t JOIN u JOIN v ON c1 ON c2`, `t LEFT JOIN u JOIN v ON c1 ON c2`: every MySQL and
/// MariaDB line of Task 20's differential reads them, CI run 46968950308), its own joins read
/// one nesting level deeper. An outer join's right operand nests whenever a join follows its
/// table (it needs its condition after it). An inner join's nests only when the servers give
/// that join a condition later ([`simulate_join_chain`]); otherwise the servers re-associate
/// the conditionless join to the left (`add_cross_join`) and the tree stays left-deep, as
/// before. Not nested (fail closed): a `NATURAL` join's or `STRAIGHT_JOIN`'s right operand (a
/// table factor in MariaDB's grammar), and `USING` after a nested outer join's right operand
/// (likewise).
fn joins_after(p: &mut Parser<'_>, mut lhs: CompletedMarker) -> CompletedMarker {
    while at_join(p) {
        // ## m5-t16d-fr1 (F2): one simulation per chain, its answers kept by token index.
        let op_at = p.pos();
        if p.join_condition(op_at).is_none() {
            simulate_join_chain(p);
        }
        let m = lhs.precede(p);
        let straight = p.at_kw(kw::STRAIGHT_JOIN);
        let (natural, outer) = join_type(p);
        let rhs = from_primary(p);
        if rhs.is_none() {
            p.error(E::ExpectedIdentifier);
        }
        let mut nested = false;
        if let Some(r) = rhs
            && !natural
            && !straight
            && at_join(p)
            && (outer || p.join_condition(op_at).unwrap_or(false))
        {
            let _ = p.nest(|p| joins_after(p, r));
            nested = true;
        }
        if nested && outer && p.at_kw(kw::USING) {
            p.error(E::UnsupportedFeature);
        }
        // ## m5-t16d: a natural join takes no condition; an `ON` after its table is the
        // enclosing join's (`t RIGHT JOIN u NATURAL JOIN v ON c`) or an error.
        let constrained = if natural {
            false
        } else if p.at_kw(kw::ON) {
            let c = p.start();
            p.bump();
            expr_or_missing(p);
            c.complete(p, K::ON_CONSTRAINT);
            true
        } else if p.at_kw(kw::USING) && p.nth(1) == K::L_PAREN {
            let c = p.start();
            p.bump(); // USING
            let l = p.start();
            name_list_in_parens(p, K::NAME_REF, false);
            l.complete(p, K::COLUMN_LIST);
            c.complete(p, K::USING_CONSTRAINT);
            true
        } else {
            false
        };
        if outer && !natural && !constrained {
            p.expect_kw(kw::ON);
        }
        lhs = m.complete(p, K::JOIN_EXPR);
    }
    lhs
}

/// ## m5-t16d-fr1 (F2; supersedes `condition_comes_back`, which ran up to 512 tokens for every
/// join): at a chain's first join operator, one run of the servers' shift/reduce choice over the
/// whole chain, recording for every join operator (by its first token's index) whether the
/// servers' grammar hands that join a condition. Every join operator but a natural one opens a
/// join that may take a condition; an `ON` or `USING (` closes the innermost open one (a natural
/// join takes none); what ends the chain (`,`, `)`, a clause word, the end) leaves the open ones
/// conditionless; a bracket group is one step. A join's answer depends only on what follows it,
/// so the run starts at the chain's first join and costs one pass over the chain. Past
/// [`JOIN_CHAIN_BUDGET`] tokens the open joins are answered no (left-deep: a nested form then
/// fails to parse, fail closed).
fn simulate_join_chain(p: &mut Parser<'_>) {
    let start = p.pos();
    let mut answers: Vec<(usize, bool)> = Vec::new();
    // The open joins, as indices into `answers`.
    let mut open: Vec<usize> = Vec::new();
    let mut n = 0usize;
    'chain: while n < JOIN_CHAIN_BUDGET {
        if let Some((len, natural)) = join_operator_at(p, n) {
            if !natural {
                open.push(answers.len());
            }
            answers.push((start + n, false));
            n += len;
        } else if condition_at(p, n) {
            match open.pop() {
                Some(i) => answers[i].1 = true,
                None => break,
            }
            n += 1;
        } else {
            break;
        }
        // The table, the condition: up to the next join operator, `ON`, `USING (` or the end.
        loop {
            if n >= JOIN_CHAIN_BUDGET || join_operator_at(p, n).is_some() || condition_at(p, n) {
                break;
            }
            match p.nth(n) {
                K::EOF | K::SEMICOLON | K::COMMA | K::R_PAREN => break 'chain,
                K::L_PAREN => {
                    let mut depth = 0usize;
                    loop {
                        match p.nth(n) {
                            K::L_PAREN => depth += 1,
                            K::R_PAREN => depth -= 1,
                            K::EOF | K::SEMICOLON => break 'chain,
                            _ => {}
                        }
                        n += 1;
                        if depth == 0 || n >= JOIN_CHAIN_BUDGET {
                            break;
                        }
                    }
                    continue;
                }
                K::WORD if p.nth_at_kw(n, kw::FOR) => {
                    // An index hint's `FOR JOIN|ORDER BY|GROUP BY`; any other `FOR` ends it.
                    if p.nth_at_kw(n + 1, kw::JOIN) {
                        n += 2;
                        continue;
                    }
                    if (p.nth_at_kw(n + 1, kw::ORDER) || p.nth_at_kw(n + 1, kw::GROUP))
                        && p.nth_at_kw(n + 2, kw::BY)
                    {
                        n += 3;
                        continue;
                    }
                    break 'chain;
                }
                K::WORD
                    if p.nth_kw(n).is_some_and(|k| {
                        CLAUSE_KWS.contains(k)
                            || [kw::INTO, kw::SET, kw::RETURNING, kw::LOCK, kw::PROCEDURE]
                                .contains(&k)
                    }) =>
                {
                    break 'chain;
                }
                _ => n += 1,
            }
        }
    }
    p.record_join_conditions(answers, n);
}

/// ## m5-t16d-fr1 (F2): the tokens one join-chain simulation steps over at most.
const JOIN_CHAIN_BUDGET: usize = 16_384;

/// ## m5-t16d: whether a join condition starts at token `n` (`ON`, not `ON DUPLICATE KEY`;
/// `USING (`).
fn condition_at(p: &Parser<'_>, n: usize) -> bool {
    (p.nth_at_kw(n, kw::ON) && !nth_word(p, n + 1, "DUPLICATE"))
        || (p.nth_at_kw(n, kw::USING) && p.nth(n + 1) == K::L_PAREN)
}

/// ## m5-t16d: the join operator at token `n` (`[NATURAL] [LEFT|RIGHT [OUTER] | INNER | CROSS]
/// JOIN`, `STRAIGHT_JOIN`): its length and whether it is natural. `LEFT (`/`RIGHT (` are calls.
fn join_operator_at(p: &Parser<'_>, n: usize) -> Option<(usize, bool)> {
    let mut i = n;
    let natural = p.nth_at_kw(i, kw::NATURAL);
    if natural {
        i += 1;
    }
    if !natural && p.nth_at_kw(i, kw::STRAIGHT_JOIN) {
        return Some((1, false));
    }
    if (p.nth_at_kw(i, kw::LEFT) || p.nth_at_kw(i, kw::RIGHT)) && p.nth(i + 1) != K::L_PAREN {
        i += 1;
        if p.nth_at_kw(i, kw::OUTER) {
            i += 1;
        }
    } else if p.nth_at_kw(i, kw::INNER) || (!natural && p.nth_at_kw(i, kw::CROSS)) {
        i += 1;
    }
    if p.nth_at_kw(i, kw::JOIN) {
        Some((i + 1 - n, natural))
    } else {
        None
    }
}

/// `JOIN_TYPE { … }`; answers (natural, outer).
fn join_type(p: &mut Parser<'_>) -> (bool, bool) {
    let m = p.start();
    let natural = p.eat_kw(kw::NATURAL);
    let mut outer = false;
    let mut straight = false;
    if p.at_kw(kw::LEFT) || p.at_kw(kw::RIGHT) {
        p.bump();
        p.eat_kw(kw::OUTER);
        outer = true;
    } else if p.at_kw(kw::INNER) {
        // ## m5-t16c: MariaDB reads `NATURAL INNER JOIN` too (10.6, 10.11 and 11.4 in Task 20's
        // differential, CI run 46968950308; the Knowledge Base's syntax omits it).
        p.bump();
    } else if !natural && p.at_kw(kw::CROSS) {
        p.bump();
    } else if !natural && p.at_kw(kw::STRAIGHT_JOIN) {
        p.bump();
        straight = true;
    }
    if !straight {
        p.expect_kw(kw::JOIN);
    }
    m.complete(p, K::JOIN_TYPE);
    (natural, outer)
}

/// One table factor: `TABLE_REF`, a derived table (`SUBQUERY_REF`, MySQL `LATERAL`), or
/// `PAREN_FROM_ITEM { '(' FromItem ')' }` (MySQL's `(a, b)` list is not read: fail closed).
fn from_primary(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let lateral = p.at_kw(kw::LATERAL) && p.nth(1) == K::L_PAREN;
    if lateral || p.at(K::L_PAREN) {
        // A derived table when a query starts after the run of `(` (a bounded look ahead).
        let skip = usize::from(lateral);
        let mut n = skip + 1;
        while n < skip + 32 && p.nth(n) == K::L_PAREN {
            n += 1;
        }
        let query = nth_starts_query(p, n);
        let m = p.start();
        if lateral {
            // MySQL 8.0.14+; MariaDB has no LATERAL.
            if is_mariadb(p) {
                p.error(E::UnsupportedFeature);
            }
            p.bump();
            if !query {
                p.error(E::UnexpectedToken);
            }
        }
        if query || lateral {
            // ## m5-t13-fr1, R-M5-65: a derived table is a query level.
            let _ = p.nest_query(|p| {
                p.bump(); // (
                select_stmt_node(p);
                expect_r_paren(p);
            });
            // ## m5-t20-fr2: MariaDB's derived table needs an alias and takes no column list
            // (`FROM (SELECT 1)` and `FROM (SELECT 1, 2) AS d (a, b)` answer 1064 on MariaDB
            // 10.6, 10.11 and 11.4 in Task 20's differential; MySQL reads both, the first
            // refused after its parse).
            if is_mariadb(p) {
                let has_as = p.at_kw(kw::AS);
                let alias = has_as || nth_name_ok(p, 0);
                let columns = alias && p.nth(if has_as { 2 } else { 1 }) == K::L_PAREN;
                if !alias || columns {
                    p.error(E::UnsupportedFeature);
                }
            }
            table_alias(p, true);
            return Some(m.complete(p, K::SUBQUERY_REF));
        }
        let _ = p.nest(|p| {
            p.bump(); // (
            match from_item(p) {
                None => p.error(E::ExpectedIdentifier),
                // ## m5-t16b-fr1: a lone table function in brackets (`(JSON_TABLE(…) AS jt)`):
                // MySQL's bracketed table factors are one table, a join or a comma list, never
                // a table function alone (Inferred; MariaDB's Task 20 checks): fail closed.
                Some(c) if c.kind() == K::JSON_TABLE => p.error(E::UnsupportedFeature),
                Some(_) => {}
            }
            expect_r_paren(p);
        });
        return Some(m.complete(p, K::PAREN_FROM_ITEM));
    }
    if p.at_kw(kw::JSON_TABLE) && p.nth(1) == K::L_PAREN {
        // ## m5-t16b: the table function with its own column grammar (Task 15's gap).
        return Some(json_table(p));
    }
    if nth_is_name(p, 0) && !stops_name(p) {
        return Some(table_ref(p));
    }
    None
}

/// `TABLE_REF { QUALIFIED_NAME PARTITION_LIST? SYSTEM_TIME_CLAUSE? ALIAS? INDEX_HINT* }`.
fn table_ref(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    qualified_name(p, 2, true);
    if p.at_kw(kw::PARTITION) && p.nth(1) == K::L_PAREN {
        partition_list(p);
    }
    if p.at_kw(kw::FOR) && nth_word(p, 1, "SYSTEM_TIME") {
        system_time(p);
    }
    table_alias(p, false);
    while (p.at_kw(kw::USE) || p.at_kw(kw::FORCE) || p.at_kw(kw::IGNORE))
        && (p.nth_at_kw(1, kw::INDEX) || p.nth_at_kw(1, kw::KEY))
    {
        index_hint(p);
    }
    m.complete(p, K::TABLE_REF)
}

// ---------------------------------------------------------------- ## m5-t16b: JSON_TABLE

/// `JSON_TABLE { 'JSON_TABLE' '(' Expr ',' Expr 'COLUMNS' JSON_TABLE_COLUMNS ')' ALIAS }` (the
/// node Task 14c's PostgreSQL grammar reads, `pg_expr.ungram`'s `JsonTable`: MySQL's form is a
/// subset of it, ## m5-t16b), at `JSON_TABLE (` (R-M5-75; MySQL 8.0.4+ and MariaDB 10.6+, the manuals' "JSON Table
/// Functions" / "JSON_TABLE"; Inferred). A known older server is `UnsupportedFeature` at the
/// word (the word is no keyword there: a syntax error); an unknown version reads it (a read
/// either way, nothing for the classifier to know). The document is any expression (a subquery
/// stays a `SUBQUERY_EXPR`, a call a `CALL_EXPR`); the path is one string literal
/// ([`json_string`]); the alias is required ("The alias is required"; MariaDB's
/// `ER_JSON_TABLE_ALIAS_REQUIRED`), checked after the parse (## m5-t16c: read without one), and
/// takes no column list. No `LATERAL`, partition list or
/// index hint follows a table function (`from_item` leaves them to the caller: an error).
fn json_table(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    let gate = if is_mariadb(p) {
        mariadb_since(p, 10, 6, 0)
    } else {
        mysql_since(p, 8, 0, 4)
    };
    // ## m5-t35-fr1 (R-M5-88): a known older server is a version gate.
    if matches!(gate, Gate::No | Gate::Older(..)) {
        super::apply_gate(p, gate);
    }
    p.bump(); // JSON_TABLE
    let _ = p.nest(|p| {
        p.bump(); // (
        expr_or_missing(p);
        p.expect(K::COMMA, E::UnexpectedToken);
        json_table_path(p);
        if p.expect_kw(kw::COLUMNS) {
            json_table_columns(p);
        }
        expect_r_paren(p);
    });
    // ## m5-t16c: the alias is required, but by a check after the parse (MySQL 8.0/8.4 answer
    // 3667, MariaDB 10.6/10.11/11.4 4177 after reading the whole statement in Task 20's
    // differential, CI run 46968950308): the grammar reads a table function without one.
    if p.at_kw(kw::AS) || nth_name_ok(p, 0) {
        table_alias(p, false);
    }
    m.complete(p, K::JSON_TABLE)
}

/// `JSON_TABLE_COLUMNS { '(' JSON_TABLE_COLUMN (',' JSON_TABLE_COLUMN)* ')' }` after
/// `COLUMNS`, one nesting level (`Parser::nest`, R-M5-65): a `NESTED` column holds the next
/// level, so a deep `NESTED … COLUMNS (NESTED …` chain is bounded by the depth guard. The list
/// is never empty.
fn json_table_columns(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            json_table_column(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::JSON_TABLE_COLUMNS);
}

/// One `JSON_TABLE_COLUMN`: `name FOR ORDINALITY`; `name type [EXISTS] PATH 'path'
/// [response ON EMPTY] [response ON ERROR]` (no response after `EXISTS PATH`: neither manual
/// has one there); `NESTED PATH 'path' COLUMNS (…)` (## m5-t20-fr4 (named exception; server evidence, Task 20's differential, CI run 46928437175): `PATH` is
/// required on MySQL too, `NESTED '…'` answers 1064 on 8.0.46 and 8.4.13). `NESTED` always starts a nested column (a column named `nested` on MySQL, where the
/// word is not reserved, is a gap: fail closed).
fn json_table_column(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::NESTED) {
        p.bump();
        if p.at_kw(kw::PATH) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        json_column_path(p);
        if p.expect_kw(kw::COLUMNS) {
            json_table_columns(p);
        }
    } else if expect_name(p, K::NAME) {
        if p.at_kw(kw::FOR) {
            p.bump();
            p.expect_kw(kw::ORDINALITY);
        } else {
            json_column_type(p);
            let exists = p.eat_kw(kw::EXISTS);
            if p.expect_kw(kw::PATH) {
                json_column_path(p);
            }
            json_responses(p, exists);
        }
    }
    m.complete(p, K::JSON_TABLE_COLUMN);
}

/// The type names a `JSON_TABLE` column does not take here (`UnsupportedFeature`, fail closed):
/// the manuals give the column a scalar type; MySQL's grammar may still take `ENUM`/`SET` (a
/// gap); the spatial types and MariaDB's plugin types are not in MariaDB's JSON_TABLE type list.
const JSON_COLUMN_TYPES_NOT_READ: &[&str] = &[
    "ENUM",
    "SET",
    "GEOMETRY",
    "POINT",
    "LINESTRING",
    "POLYGON",
    "MULTIPOINT",
    "MULTILINESTRING",
    "MULTIPOLYGON",
    "GEOMETRYCOLLECTION",
    "GEOMCOLLECTION",
    "INET4",
    "INET6",
    "UUID",
    "VECTOR",
];

/// A `JSON_TABLE` column's type: Task 16's data-type rule (`TYPE_REF`; an unknown name is
/// `UnsupportedFeature` there), without the types [`JSON_COLUMN_TYPES_NOT_READ`] lists. A
/// `COLLATE` or `BINARY` after the type is not read (MySQL's grammar may take them: a gap).
fn json_column_type(p: &mut Parser<'_>) {
    // ## m5-t16d: MySQL's `jt_column` takes a full data type, `ENUM`/`SET` included (`v ENUM('a',
    // 'b') PATH '$'` reads on MySQL 8.0 and 8.4 in Task 20's differential, CI run 46968950308;
    // MariaDB answers 1064).
    let enum_or_set = p.at(K::WORD)
        && (p.current_text().eq_ignore_ascii_case("ENUM")
            || p.current_text().eq_ignore_ascii_case("SET"));
    if enum_or_set && !is_mariadb(p) {
        super::ddl::data_type(p);
        return;
    }
    if p.at(K::WORD)
        && JSON_COLUMN_TYPES_NOT_READ
            .iter()
            .any(|t| p.current_text().eq_ignore_ascii_case(t))
    {
        p.error(E::NotModelled);
    }
    super::ddl::data_type(p);
}

/// The responses of a `PATH` column: `JSON_BEHAVIOR { ('NULL' | 'ERROR' | 'DEFAULT' Expr) 'ON'
/// ('EMPTY' | 'ERROR') }` (Task 14c's node; MySQL's responses are a subset), `ON EMPTY` and `ON
/// ERROR` each at most once, in either order (## m5-t16c: the servers read `ON ERROR … ON
/// EMPTY`). A response after `EXISTS PATH` is an error on MariaDB (## m5-t16c: MySQL reads it);
/// it is read anyway so a `DEFAULT (subquery)` stays a node in the tree.
fn json_responses(p: &mut Parser<'_>, exists: bool) {
    let (mut empty, mut error) = (false, false);
    while p.at_kw(kw::NULL) || p.at_kw(kw::ERROR) || p.at_kw(kw::DEFAULT) {
        // ## m5-t16c: MySQL 8.0 and 8.4 read a response after `EXISTS PATH` (`b INT EXISTS PATH
        // '$' NULL ON EMPTY` in Task 20's differential, CI run 46968950308); MariaDB does not.
        if exists && is_mariadb(p) {
            p.error(E::UnexpectedToken);
        }
        let r = p.start();
        if p.eat_kw(kw::DEFAULT) {
            // ## m5-t16c: a whole number as the default (`DEFAULT 0 ON EMPTY` reads on every
            // MySQL and MariaDB line of Task 20's differential, CI run 46968950308; MySQL refuses
            // it after the parse).
            if p.at(K::NUMBER)
                && p.current_text().bytes().all(|b| b.is_ascii_digit())
                && p.nth_at_kw(1, kw::ON)
            {
                let l = p.start();
                p.bump();
                l.complete(p, K::LITERAL);
            } else {
                json_string(p);
            }
        } else {
            p.bump(); // NULL | ERROR
        }
        if p.expect_kw(kw::ON) {
            if p.at_kw(kw::EMPTY) {
                // ## m5-t16c: `… ON ERROR … ON EMPTY` reads on every MySQL and MariaDB line of
                // Task 20's differential (CI run 46968950308; MySQL warns it is deprecated).
                if empty {
                    p.error(E::UnexpectedToken);
                }
                empty = true;
                p.bump();
            } else if p.at_kw(kw::ERROR) {
                if error {
                    p.error(E::UnexpectedToken);
                }
                error = true;
                p.bump();
            } else {
                p.error(E::ExpectedKeyword);
            }
        }
        r.complete(p, K::JSON_BEHAVIOR);
    }
}

/// A column's or a nested list's path: the `'string'` token of `JSON_TABLE_COLUMN` when it is one
/// plain `'…'`/`"…"` string followed by what may follow a path (`,`, `)`, a response,
/// `COLUMNS`); anything else is read as [`json_string`] reads it (an error, the value visible as
/// its node).
fn json_column_path(p: &mut Parser<'_>) {
    let plain =
        p.at(K::STRING) && matches!(p.current_text().as_bytes().first(), Some(b'\'' | b'"'));
    let follows = matches!(p.nth(1), K::COMMA | K::R_PAREN)
        || p.nth_at_kw(1, kw::NULL)
        || p.nth_at_kw(1, kw::ERROR)
        || p.nth_at_kw(1, kw::DEFAULT)
        || p.nth_at_kw(1, kw::COLUMNS);
    if plain && follows {
        p.bump();
    } else {
        json_string(p);
    }
}

/// ## m5-t16d: the table's path: MySQL's is a `text_literal`, so plain strings continue it (`'$'
/// '[*]'` reads on MySQL 8.0 and 8.4 in Task 20's differential, CI run 46968950308; MariaDB
/// answers 1064): `LITERAL { 'string' 'string'+ }`; anything else as [`json_string`] reads it.
fn json_table_path(p: &mut Parser<'_>) {
    let mut run = 0;
    while super::expr::plain_string(p, run) {
        run += 1;
    }
    if run > 1 && !is_mariadb(p) {
        let l = p.start();
        for _ in 0..run {
            p.bump();
        }
        l.complete(p, K::LITERAL);
    } else {
        json_string(p);
    }
}

/// One string literal where both servers take one (a `JSON_TABLE` path, a `DEFAULT` value):
/// read as an expression at `bit_expr` level, so whatever stands there is its node (a subquery
/// a `SUBQUERY_EXPR` with its query, a call a `CALL_EXPR`), and anything but one plain `'…'` or
/// `"…"` string (`LITERAL { STRING }`) is `UnsupportedFeature`: a placeholder, a variable, an
/// expression, an introducer or `N'…'` string, adjacent strings, a `COLLATE`. The servers reject
/// most of these; the rest (MySQL's `text_literal` forms, its `DEFAULT <number>`) is a gap, fail
/// closed. With `ANSI_QUOTES` a `"…"` is an identifier (the lexer's): an error, as on the server.
fn json_string(p: &mut Parser<'_>) {
    let plain =
        p.at(K::STRING) && matches!(p.current_text().as_bytes().first(), Some(b'\'' | b'"'));
    // ## m5-t16b-fr1 (C1): at what follows the value (`COLUMNS (`, `ON EMPTY|ERROR`, a bracket,
    // a comma, the end) the value is missing: never read the word as an expression (`COLUMNS`
    // and `ON` are names to the expression grammar, so `PATH COLUMNS COLUMNS (…)` once passed).
    // Anything else that is not one plain string is an error before it is read.
    if matches!(p.current(), K::R_PAREN | K::COMMA | K::SEMICOLON | K::EOF)
        || p.at_kw(kw::COLUMNS)
        || p.at_kw(kw::ON)
    {
        crate::grammar::core::missing_expr(p);
        return;
    }
    if !plain {
        p.error(E::UnsupportedFeature);
    }
    let start = p.pos();
    match crate::expr::expr_at(p, super::expr::bit_expr_bp()) {
        None => {
            crate::grammar::core::missing_expr(p);
        }
        Some(c) if plain && (c.kind() != K::LITERAL || p.pos() != start + 1) => {
            p.error(E::UnsupportedFeature);
        }
        Some(_) => {}
    }
}

/// `PARTITION_LIST { 'PARTITION' '(' NAME (',' NAME)* ')' }`, at `PARTITION (`.
pub(crate) fn partition_list(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // PARTITION
    name_list_in_parens(p, K::NAME, false);
    m.complete(p, K::PARTITION_LIST);
}

/// MariaDB's `SYSTEM_TIME_CLAUSE { 'FOR' 'SYSTEM_TIME' ('ALL' | 'AS' 'OF' Expr | 'BETWEEN' Expr
/// 'AND' Expr | 'FROM' Expr 'TO' Expr) }`, at `FOR SYSTEM_TIME`: a system-versioned table's
/// history. Read (Tolerant shows it), then marked classifier-unsupported (P-M3b-8: the
/// classifier denies). MySQL has no system versioning: an error there.
fn system_time(p: &mut Parser<'_>) {
    let m = p.start();
    if is_mariadb(p) {
        p.flag_classifier_unsupported();
    } else {
        p.error(E::UnsupportedFeature);
    }
    p.bump(); // FOR
    p.bump(); // SYSTEM_TIME
    if p.at_kw(kw::ALL) {
        p.bump();
    } else if p.at_kw(kw::AS) && p.nth_at_kw(1, kw::OF) {
        p.bump();
        p.bump();
        bit_operand(p);
    } else if p.at_kw(kw::BETWEEN) {
        p.bump();
        bit_operand(p);
        if p.expect_kw(kw::AND) {
            bit_operand(p);
        }
    } else if p.at_kw(kw::FROM) {
        p.bump();
        bit_operand(p);
        if p.expect_kw(kw::TO) {
            bit_operand(p);
        }
    } else {
        p.expect_kw(kw::ALL);
    }
    m.complete(p, K::SYSTEM_TIME_CLAUSE);
}

/// An operand read at the server's `bit_expr` level (no predicate, comparison or logical
/// operator: `BETWEEN a AND b`, `FROM a TO b`), or the empty slot.
pub(crate) fn bit_operand(p: &mut Parser<'_>) {
    if crate::expr::expr_at(p, super::expr::bit_expr_bp()).is_none() {
        crate::grammar::core::missing_expr(p);
    }
}

/// `INDEX_HINT { ('USE' | 'FORCE' | 'IGNORE') ('INDEX' | 'KEY') ('FOR' ('JOIN' | 'ORDER' 'BY' |
/// 'GROUP' 'BY'))? '(' (NAME (',' NAME)*)? ')' }`: `USE` may name no index, `FORCE` and
/// `IGNORE` need one; `PRIMARY` names the primary key.
fn index_hint(p: &mut Parser<'_>) {
    let m = p.start();
    let empty_ok = p.at_kw(kw::USE);
    p.bump(); // USE | FORCE | IGNORE
    p.bump(); // INDEX | KEY
    if p.at_kw(kw::FOR) {
        p.bump();
        if p.at_kw(kw::JOIN) {
            p.bump();
        } else if p.at_kw(kw::ORDER) || p.at_kw(kw::GROUP) {
            p.bump();
            p.expect_kw(kw::BY);
        } else {
            p.expect_kw(kw::JOIN);
        }
    }
    if p.at(K::L_PAREN) {
        p.bump(); // (
        if p.at(K::R_PAREN) {
            if !empty_ok {
                p.error(E::ExpectedIdentifier);
            }
        } else {
            loop {
                if p.at_kw(kw::PRIMARY) {
                    crate::grammar::core::name_node(p, K::NAME, false);
                } else if !expect_name(p, K::NAME) {
                    p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
                }
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        expect_r_paren(p);
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::INDEX_HINT);
}

/// `GROUP_BY_CLAUSE { 'GROUP' 'BY' Expr (',' Expr)* ('WITH' 'ROLLUP')? }`.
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
        if p.at_kw(kw::WITH) && p.nth_at_kw(1, kw::ROLLUP) {
            // ## m5-t16d (supersedes ## m5-t20-fr3): MariaDB's grammar reads `WITH ROLLUP` with
            // an `ORDER BY` of the same query and refuses it after its parse (ER_WRONG_USAGE,
            // 1221, its twin answering 1064 on 10.6, 10.11 and 11.4 in Task 20's differential,
            // CI run 46968950308): a read the server never runs. MySQL 8.0.12+ runs it.
            p.bump();
            p.bump();
        }
    }
    m.complete(p, K::GROUP_BY_CLAUSE);
}

/// `WINDOW_CLAUSE { 'WINDOW' NAMED_WINDOW (',' NAMED_WINDOW)* }`, each `NAMED_WINDOW { NAME
/// 'AS' WINDOW_SPEC }`.
fn window_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // WINDOW
    loop {
        let w = p.start();
        expect_name(p, K::NAME);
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

/// `WINDOW_SPEC { '(' NAME_REF? PARTITION_BY_CLAUSE? ORDER_BY_CLAUSE? FRAME_CLAUSE? ')' }`, at
/// `(`, one nesting level. Frames are `ROWS` or `RANGE` (no `GROUPS`, no `EXCLUDE`).
pub(crate) fn window_spec(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        let clause = |p: &Parser<'_>| {
            p.at_kw(kw::PARTITION)
                || p.at_kw(kw::ORDER)
                || p.at_kw(kw::ROWS)
                || p.at_kw(kw::RANGE)
                || p.at_kw(kw::GROUPS)
        };
        if nth_is_name(p, 0) && !clause(p) && !p.at(K::R_PAREN) {
            name(p, K::NAME_REF);
        }
        if p.at_kw(kw::PARTITION) {
            let c = p.start();
            p.bump();
            if p.expect_kw(kw::BY) {
                loop {
                    expr_or_missing(p);
                    if !p.eat(K::COMMA) {
                        break;
                    }
                }
            }
            c.complete(p, K::PARTITION_BY_CLAUSE);
        }
        if p.at_kw(kw::ORDER) {
            order_by(p);
        }
        if p.at_kw(kw::ROWS) || p.at_kw(kw::RANGE) || p.at_kw(kw::GROUPS) {
            frame(p);
        }
        expect_r_paren(p);
    });
    m.complete(p, K::WINDOW_SPEC);
}

/// `FRAME_CLAUSE { ('ROWS' | 'RANGE') (FRAME_BOUND | 'BETWEEN' FRAME_BOUND 'AND' FRAME_BOUND) }`.
fn frame(p: &mut Parser<'_>) {
    let m = p.start();
    // ## m5-t16c: MySQL 8.0/8.4 read a `GROUPS` frame (and refuse it after the parse: 1146 came
    // first in Task 20's differential); MariaDB has none.
    if p.at_kw(kw::GROUPS) && is_mariadb(p) {
        p.error(E::UnsupportedFeature);
    }
    p.bump(); // ROWS | RANGE | GROUPS
    if p.at_kw(kw::BETWEEN) {
        p.bump();
        frame_bound(p);
        if p.expect_kw(kw::AND) {
            frame_bound(p);
        }
    } else {
        frame_bound(p);
    }
    if p.at_kw(kw::EXCLUDE) {
        p.error(E::UnsupportedFeature);
    }
    m.complete(p, K::FRAME_CLAUSE);
}

/// `FRAME_BOUND { 'UNBOUNDED' ('PRECEDING' | 'FOLLOWING') | 'CURRENT' 'ROW' | Expr ('PRECEDING'
/// | 'FOLLOWING') }` (the expression a count or `INTERVAL n unit`).
fn frame_bound(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::UNBOUNDED) {
        p.bump();
        if !(p.eat_kw(kw::PRECEDING) || p.eat_kw(kw::FOLLOWING)) {
            p.expect_kw(kw::PRECEDING);
        }
    } else if p.at_kw(kw::CURRENT) && p.nth_at_kw(1, kw::ROW) {
        p.bump();
        p.bump();
    } else {
        // ## m5-t20-fr2: `RANGE INTERVAL 1 DAY PRECEDING` (see `check_interval_place`).
        if p.at_kw(kw::INTERVAL) {
            p.allow_interval();
        }
        bit_operand(p);
        let _ = p.take_interval_ok(); // never past the bound
        if !(p.eat_kw(kw::PRECEDING) || p.eat_kw(kw::FOLLOWING)) {
            p.expect_kw(kw::PRECEDING);
        }
    }
    m.complete(p, K::FRAME_BOUND);
}

/// `ORDER_BY_CLAUSE { 'ORDER' 'BY' SORT_ITEM (',' SORT_ITEM)* }` (`ASC`/`DESC`; no `NULLS`).
pub(crate) fn order_by(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ORDER
    if p.expect_kw(kw::BY) {
        crate::grammar::core::select::sort_items(p);
    }
    m.complete(p, K::ORDER_BY_CLAUSE);
}

/// `LIMIT_CLAUSE { 'LIMIT' Expr ((',' | 'OFFSET') Expr)? }`: each a `limit_option` (an
/// unsigned integer, a `?` parameter, or a stored program's variable name). `offset_ok`: the
/// two-number forms (queries; UPDATE and DELETE take `LIMIT n` only).
pub(crate) fn limit_clause(p: &mut Parser<'_>, offset_ok: bool) {
    let m = p.start();
    p.bump(); // LIMIT
    // ## m5-t16c: MariaDB's `LIMIT [n [, m]] ROWS EXAMINED k` on a query (`offset_ok`; MariaDB
    // 10.6, 10.11 and 11.4 read `LIMIT ROWS EXAMINED 100` and `LIMIT 1 ROWS EXAMINED 100` in Task
    // 20's differential, CI run 46968950308): it stops the query, never changes what it reads.
    let examined = |p: &Parser<'_>| {
        offset_ok && is_mariadb(p) && p.at_kw(kw::ROWS) && nth_word(p, 1, "EXAMINED")
    };
    if !examined(p) {
        limit_option(p);
        if p.at(K::COMMA) || p.at_kw(kw::OFFSET) {
            if !offset_ok {
                p.error(E::UnexpectedToken);
            }
            p.bump();
            limit_option(p);
        }
    }
    if examined(p) {
        p.bump(); // ROWS
        p.bump(); // EXAMINED
        limit_option(p);
    }
    m.complete(p, K::LIMIT_CLAUSE);
}

/// One `limit_option`: `LITERAL { number }` (digits only), `PARAM_EXPR { '?' }` or `COLUMN_REF {
/// QUALIFIED_NAME { NAME_REF } }` (a name: a stored program's local variable; at the top level
/// the server reports it undeclared). Anything else is `ExpectedExpression` with the empty slot.
fn limit_option(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at(K::NUMBER) && p.current_text().bytes().all(|b| b.is_ascii_digit()) {
        p.bump();
        m.complete(p, K::LITERAL);
    } else if p.at(K::QUESTION_PARAM) {
        p.bump();
        m.complete(p, K::PARAM_EXPR);
    } else if nth_name_ok(p, 0) && p.nth(1) != K::DOT {
        qualified_name(p, 1, true);
        m.complete(p, K::COLUMN_REF);
    } else {
        m.abandon(p);
        crate::grammar::core::missing_expr(p);
        // Skip what the server would not take here (`LIMIT 1 + 1`, `LIMIT @v`, `LIMIT -1`) up
        // to the clause's end, inside the clause.
        if !(crate::grammar::core::at_clause_end(p) || p.at(K::COMMA) || p.at_kw(kw::OFFSET)) {
            crate::grammar::core::expr_or_missing(p);
        }
    }
}

/// MariaDB 10.6+: `OFFSET_CLAUSE { 'OFFSET' Expr ('ROW' | 'ROWS')? }` and `FETCH_CLAUSE {
/// 'FETCH' ('FIRST' | 'NEXT') Expr? ('ROW' | 'ROWS') ('ONLY' | 'WITH' 'TIES') }`.
fn offset_fetch(p: &mut Parser<'_>) {
    // ## m5-t35-fr1 (R-M5-88): a known older server is a version gate.
    let gate = mariadb_since(p, 10, 6, 0);
    if matches!(gate, Gate::No | Gate::Older(..)) {
        super::apply_gate(p, gate);
    }
    if p.at_kw(kw::OFFSET) {
        let m = p.start();
        p.bump();
        limit_option(p);
        if !(p.eat_kw(kw::ROW) || p.eat_kw(kw::ROWS)) {
            p.expect_kw(kw::ROWS);
        }
        m.complete(p, K::OFFSET_CLAUSE);
    }
    if p.at_kw(kw::FETCH) {
        let m = p.start();
        p.bump();
        if !(p.eat_kw(kw::FIRST) || p.eat_kw(kw::NEXT)) {
            p.expect_kw(kw::FIRST);
        }
        if !(p.at_kw(kw::ROW) || p.at_kw(kw::ROWS)) {
            limit_option(p);
        }
        if !(p.eat_kw(kw::ROW) || p.eat_kw(kw::ROWS)) {
            p.expect_kw(kw::ROWS);
        }
        if p.at_kw(kw::WITH) && p.nth_at_kw(1, kw::TIES) {
            p.bump();
            p.bump();
        } else {
            p.expect_kw(kw::ONLY);
        }
        m.complete(p, K::FETCH_CLAUSE);
    }
}

/// `LOCKING_CLAUSE { 'FOR' LOCK_STRENGTH ('OF' QUALIFIED_NAME (',' QUALIFIED_NAME)*)? ('NOWAIT'
/// | 'SKIP' 'LOCKED')? | 'LOCK' 'IN' 'SHARE' 'MODE' … }`: MySQL `FOR UPDATE|SHARE [OF t, …]
/// [NOWAIT | SKIP LOCKED]` and `LOCK IN SHARE MODE`; MariaDB `FOR UPDATE` and `LOCK IN SHARE
/// MODE`, each with `NOWAIT` or `SKIP LOCKED` (its `WAIT n` is not read: fail closed).
fn locking_clause(p: &mut Parser<'_>) {
    let m = p.start();
    let maria = is_mariadb(p);
    if p.at_kw(kw::LOCK) {
        p.bump(); // LOCK
        p.bump(); // IN
        p.expect_kw(kw::SHARE);
        p.expect_kw(kw::MODE);
        if maria {
            lock_wait(p);
        }
        m.complete(p, K::LOCKING_CLAUSE);
        return;
    }
    p.bump(); // FOR
    let s = p.start();
    if p.at_kw(kw::UPDATE) {
        p.bump();
    } else if p.at_kw(kw::SHARE) {
        if maria {
            p.error(E::UnsupportedFeature);
        }
        p.bump();
    } else {
        p.expect_kw(kw::UPDATE);
    }
    s.complete(p, K::LOCK_STRENGTH);
    if p.at_kw(kw::OF) {
        if maria {
            p.error(E::UnsupportedFeature);
        }
        p.bump();
        loop {
            expect_qualified_name(p, 2);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    lock_wait(p);
    m.complete(p, K::LOCKING_CLAUSE);
}

/// `NOWAIT` or `SKIP LOCKED`; ## m5-t16c: MariaDB's `WAIT n` (a whole number of seconds; MariaDB
/// 10.6, 10.11 and 11.4 read `FOR UPDATE WAIT 1` in Task 20's differential, CI run
/// 46968950308), an error on MySQL.
fn lock_wait(p: &mut Parser<'_>) {
    if p.at_kw(kw::NOWAIT) {
        p.bump();
    } else if p.at_kw(kw::SKIP) && p.nth_at_kw(1, kw::LOCKED) {
        p.bump();
        p.bump();
    } else if at_word(p, "WAIT") {
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        p.bump(); // WAIT
        if p.at(K::NUMBER) && p.current_text().bytes().all(|b| b.is_ascii_digit()) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
}

/// `INTO_CLAUSE { 'INTO' (INTO_OUTFILE | INTO_DUMPFILE | INTO_VARS) }`, at `INTO`: `OUTFILE
/// 'file' [CHARACTER SET cs] [FIELDS …] [LINES …]` writes a file on the server, `DUMPFILE
/// 'file'` writes one row to a file, `@a, @b` sets user variables. `ok`: the statement's own
/// query (elsewhere an error: "Misplaced INTO clause"). A plain name (a stored program's local
/// variable) is not read here (fail closed; Task 16's compound statements). ## m5-t16: inside a
/// stored program's body a name is a local variable (`INTO_VARS { ('var' | NAME_REF) … }`).
fn into_clause(p: &mut Parser<'_>, ok: bool) {
    let m = p.start();
    if !ok {
        p.error(E::UnsupportedFeature);
    }
    p.bump(); // INTO
    if p.at_kw(kw::OUTFILE) {
        let t = p.start();
        p.bump();
        p.expect(K::STRING, E::UnexpectedToken);
        if p.at_kw(kw::CHARACTER) && p.nth_at_kw(1, kw::SET) || p.at_kw(kw::CHARSET) {
            charset_clause(p);
        }
        export_options(p);
        t.complete(p, K::INTO_OUTFILE);
    } else if p.at_kw(kw::DUMPFILE) {
        let t = p.start();
        p.bump();
        p.expect(K::STRING, E::UnexpectedToken);
        t.complete(p, K::INTO_DUMPFILE);
    } else if p.at(K::USER_VAR) || (p.stored_program().is_some() && nth_name_ok(p, 0)) {
        let t = p.start();
        let locals = p.stored_program().is_some();
        loop {
            if locals && !p.at(K::USER_VAR) && nth_name_ok(p, 0) {
                name(p, K::NAME_REF);
            } else {
                p.expect(K::USER_VAR, E::UnexpectedToken);
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        t.complete(p, K::INTO_VARS);
    } else {
        p.error(E::UnsupportedFeature);
    }
    m.complete(p, K::INTO_CLAUSE);
}

/// `CHARACTER_SET_CLAUSE { ('CHARACTER' 'SET' | 'CHARSET') NAME }` (a name, a string or
/// `BINARY`).
pub(crate) fn charset_clause(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::CHARSET) {
        p.bump();
    } else {
        p.bump();
        p.bump();
    }
    if p.at_kw(kw::BINARY) {
        crate::grammar::core::name_node(p, K::NAME, false);
    } else {
        expect_name(p, K::NAME);
    }
    m.complete(p, K::CHARACTER_SET_CLAUSE);
}

/// `EXPORT_OPTIONS { EXPORT_OPTION* }`: `{FIELDS | COLUMNS} [TERMINATED BY s] [[OPTIONALLY]
/// ENCLOSED BY c] [ESCAPED BY c]` then `LINES [STARTING BY s] [TERMINATED BY s]`, each group one
/// `EXPORT_OPTION` (its keywords and strings in order).
// ## m5-t16: `pub(crate)` (`LOAD DATA`).
pub(crate) fn export_options(p: &mut Parser<'_>) {
    if !(p.at_kw(kw::FIELDS) || p.at_kw(kw::COLUMNS) || p.at_kw(kw::LINES)) {
        return;
    }
    let m = p.start();
    if p.at_kw(kw::FIELDS) || p.at_kw(kw::COLUMNS) {
        let o = p.start();
        p.bump();
        let mut any = false;
        loop {
            if p.at_kw(kw::TERMINATED) || p.at_kw(kw::ESCAPED) {
                p.bump();
            } else if p.at_kw(kw::OPTIONALLY) && p.nth_at_kw(1, kw::ENCLOSED) {
                p.bump();
                p.bump();
            } else if p.at_kw(kw::ENCLOSED) {
                p.bump();
            } else {
                break;
            }
            export_string(p);
            any = true;
        }
        if !any {
            p.expect_kw(kw::TERMINATED);
        }
        o.complete(p, K::EXPORT_OPTION);
    }
    if p.at_kw(kw::LINES) {
        let o = p.start();
        p.bump();
        let mut any = false;
        while p.at_kw(kw::STARTING) || p.at_kw(kw::TERMINATED) {
            p.bump();
            export_string(p);
            any = true;
        }
        if !any {
            p.expect_kw(kw::TERMINATED);
        }
        o.complete(p, K::EXPORT_OPTION);
    }
    m.complete(p, K::EXPORT_OPTIONS);
}

/// `BY 'string'` of an export option.
fn export_string(p: &mut Parser<'_>) {
    p.expect_kw(kw::BY);
    if matches!(p.current(), K::STRING | K::HEX_STRING | K::BIT_STRING) {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// `WITH_CLAUSE { 'WITH' 'RECURSIVE'? COMMON_TABLE_EXPR (',' COMMON_TABLE_EXPR)* }`, each
/// `COMMON_TABLE_EXPR { NAME COLUMN_ALIAS_LIST? 'AS' '(' SELECT_STMT ')' }` (a query body only).
fn with_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // WITH
    p.eat_kw(kw::RECURSIVE);
    loop {
        let c = p.start();
        expect_name(p, K::NAME);
        if p.at(K::L_PAREN) {
            let l = p.start();
            name_list_in_parens(p, K::NAME, false);
            l.complete(p, K::COLUMN_ALIAS_LIST);
        }
        if p.expect_kw(kw::AS) {
            if p.at(K::L_PAREN) {
                // ## m5-t13-fr1, R-M5-65: a CTE body is a query level.
                let _ = p.nest_query(|p| {
                    p.bump(); // (
                    select_stmt_node(p);
                    expect_r_paren(p);
                });
            } else {
                p.error(E::UnexpectedToken);
            }
        }
        c.complete(p, K::COMMON_TABLE_EXPR);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::WITH_CLAUSE);
}

/// Whether the token `n` ahead ends a clause: `;`, EOF, `)` or a clause keyword.
fn nth_ends_clause(p: &Parser<'_>, n: usize) -> bool {
    matches!(p.nth(n), K::EOF | K::SEMICOLON | K::R_PAREN)
        || p.nth_kw(n).is_some_and(|k| CLAUSE_KWS.contains(k))
}
