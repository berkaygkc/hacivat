//! MySQL/MariaDB DML (M5 Task 15; SQL-PARSE-02 MySQL, alg/11's DML row): the `INSERT`,
//! `REPLACE`, `UPDATE` and `DELETE` rows, from the MySQL 8.0/8.4 Reference Manual and the
//! MariaDB Knowledge Base (Inferred; Task 20's differential checks them):
//!
//! - `INSERT_STMT { ('INSERT' | 'REPLACE') INSERT_PRIORITY? 'IGNORE'? 'INTO'? QUALIFIED_NAME
//!   PARTITION_LIST? COLUMN_LIST? (VALUES_STMT | SELECT_STMT | INSERT_SET_LIST) ROW_ALIAS?
//!   ON_DUPLICATE_KEY_CLAUSE? RETURNING_CLAUSE? }`: `VALUES`/`VALUE` rows (MySQL also
//!   `ROW(…)`, empty rows, `DEFAULT`), a query (`SELECT`, `(SELECT …)`, `WITH … SELECT`, MySQL
//!   `TABLE t`), or `SET a = 1, …`; the row alias `AS new [(a, b)]` after `VALUES`/`SET` (MySQL
//!   8.0.19+, gated); `ON DUPLICATE KEY UPDATE` (not on REPLACE); MariaDB's `RETURNING`
//!   (10.5+, gated). `REPLACE` takes no `IGNORE`, no `HIGH_PRIORITY` and no `ON DUPLICATE KEY`.
//! - `UPDATE_STMT { 'UPDATE' 'LOW_PRIORITY'? 'IGNORE'? FromItem (',' FromItem)* 'SET' SET_ITEM
//!   (',' SET_ITEM)* WHERE_CLAUSE? ORDER_BY_CLAUSE? LIMIT_CLAUSE? }`: one table, or several
//!   (joins or a comma list: the multi-table form, no `ORDER BY`/`LIMIT`). Every `FromItem`
//!   before `SET` may be written (`UpdateStmt::target_items`); the `SET` targets say which.
//! - `DELETE_STMT`, three forms: one table `DELETE … FROM t [[AS] a] [PARTITION (…)] [WHERE]
//!   [ORDER BY] [LIMIT n] [RETURNING …]` (the `TABLE_REF` after `FROM` is the target);
//!   `DELETE t1, t2 FROM refs [WHERE]` (`DELETE_TARGETS` are the targets, `FROM` the sources);
//!   `DELETE FROM t1, t2 USING refs [WHERE]` (the `FROM` names are the targets, `DELETE_USING`
//!   the sources). `DeleteStmt::deleted_tables` reads the targets of each form. `t.*` targets
//!   are not read (fail closed).
//!
//! Optimizer hints (`INSERT /*+ … */`) are trivia right after their keyword, in the statement
//! node (`grammar::mysql::hints`).

use sql_dialect::kw;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::select::{
    expr_clause, from_items, limit_clause, order_by, partition_list, select_stmt_node, values,
};
use super::{
    Gate, apply_gate, expect_name, expect_qualified_name, is_mariadb, mariadb_since, mysql_since,
    name_list_in_parens, name_parts, nth_name_ok, nth_word, oracle_mode_unsupported,
};
use crate::ParseErrorCode as E;
use crate::grammar::core::{
    at_op, expr_or_default, finish_statement, nth_is_name, nth_starts_query,
};
use crate::parser::Parser;

// ---------------------------------------------------------------- the dispatch rows

/// The `INSERT` and `REPLACE` rows: `Insert` or `Replace`.
pub(crate) fn insert_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    let kind = insert_children(p);
    finish_statement(p);
    kind
}

/// The `UPDATE` row.
pub(crate) fn update_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    update_children(p);
    finish_statement(p);
    StmtKind::Update
}

/// The `DELETE` row.
pub(crate) fn delete_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    delete_children(p);
    finish_statement(p);
    StmtKind::Delete
}

// ---------------------------------------------------------------- INSERT and REPLACE

/// The children of an `INSERT_STMT` from its `INSERT`/`REPLACE`; answers the kind.
pub(crate) fn insert_children(p: &mut Parser<'_>) -> StmtKind {
    let replace = p.at_kw(kw::REPLACE);
    p.bump(); // INSERT | REPLACE (an optimizer hint after it is trivia right after it)
    if p.at_kw(kw::LOW_PRIORITY) || p.at_kw(kw::DELAYED) || (!replace && p.at_kw(kw::HIGH_PRIORITY))
    {
        let m = p.start();
        p.bump();
        m.complete(p, K::INSERT_PRIORITY);
    }
    if !replace && p.at_kw(kw::IGNORE) {
        p.bump();
    }
    p.eat_kw(kw::INTO);
    expect_qualified_name(p, 2);
    if p.at_kw(kw::PARTITION) && p.nth(1) == K::L_PAREN {
        partition_list(p);
    }
    // A column list never starts with `(` or a query (`INSERT INTO t (SELECT …)` is a query).
    let columns = p.at(K::L_PAREN) && !nth_starts_query(p, 1) && p.nth(1) != K::L_PAREN;
    if columns {
        let m = p.start();
        name_list_in_parens(p, K::NAME_REF, true);
        m.complete(p, K::COLUMN_LIST);
    }
    // The source.
    let mut rows_or_set = false;
    if p.at_kw(kw::VALUES) || p.at_kw(kw::VALUE) {
        values(p, true);
        rows_or_set = true;
    } else if p.at_kw(kw::SET) {
        if columns {
            p.error(E::UnexpectedToken);
        }
        let m = p.start();
        p.bump(); // SET
        set_items(p);
        m.complete(p, K::INSERT_SET_LIST);
        rows_or_set = true;
    } else if p.at_kw(kw::SELECT) || p.at_kw(kw::WITH) || p.at_kw(kw::TABLE) || p.at(K::L_PAREN) {
        select_stmt_node(p);
    } else {
        p.expect_kw(kw::VALUES);
    }
    // The row alias (MySQL 8.0.19+): `AS new [(a, b)]` after VALUES or SET.
    if p.at_kw(kw::AS) {
        if !rows_or_set {
            p.error(E::UnexpectedToken);
        }
        apply_gate(p, mysql_since(p, 8, 0, 19));
        let m = p.start();
        p.bump(); // AS
        expect_name(p, K::NAME);
        if p.at(K::L_PAREN) {
            let l = p.start();
            name_list_in_parens(p, K::NAME, false);
            l.complete(p, K::COLUMN_ALIAS_LIST);
        }
        m.complete(p, K::ROW_ALIAS);
    }
    if p.at_kw(kw::ON) && p.nth_at_kw(1, kw::DUPLICATE) {
        if replace {
            p.error(E::UnexpectedToken);
        }
        let m = p.start();
        p.bump(); // ON
        p.bump(); // DUPLICATE
        p.expect_kw(kw::KEY);
        if p.expect_kw(kw::UPDATE) {
            set_items(p);
        }
        m.complete(p, K::ON_DUPLICATE_KEY_CLAUSE);
    }
    if p.at_kw(kw::RETURNING) {
        // MariaDB 10.5+ (INSERT and REPLACE); MySQL has no RETURNING.
        returning(p, mariadb_since(p, 10, 5, 0));
    }
    if replace {
        StmtKind::Replace
    } else {
        StmtKind::Insert
    }
}

/// `SET_ITEM (',' SET_ITEM)*`, each `SET_ITEM { QUALIFIED_NAME ('=' | ':=') Expr }` (a column,
/// at most `db.t.c`; `DEFAULT` allowed as the value).
fn set_items(p: &mut Parser<'_>) {
    loop {
        let m = p.start();
        expect_qualified_name(p, 3);
        if at_op(p, "=") || at_op(p, ":=") {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        expr_or_default(p);
        m.complete(p, K::SET_ITEM);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// MariaDB's `RETURNING_CLAUSE { 'RETURNING' TARGET_LIST }`, at `RETURNING` (gated by `gate`:
/// MySQL has none, an older MariaDB is `UnsupportedFeature`, an unknown version marks it
/// classifier-unsupported). The targets are select items (`*`, `t.*`, expressions with
/// aliases).
fn returning(p: &mut Parser<'_>, gate: Gate) {
    apply_gate(p, gate);
    let m = p.start();
    p.bump(); // RETURNING
    super::select::returning_targets(p);
    m.complete(p, K::RETURNING_CLAUSE);
}

// ---------------------------------------------------------------- UPDATE

/// The children of an `UPDATE_STMT` from its `UPDATE`.
pub(crate) fn update_children(p: &mut Parser<'_>) {
    p.bump(); // UPDATE
    p.eat_kw(kw::LOW_PRIORITY);
    p.eat_kw(kw::IGNORE);
    let single = single_table_ahead(p);
    from_items(p);
    if p.expect_kw(kw::SET) {
        set_items(p);
    }
    if p.at_kw(kw::WHERE) {
        expr_clause(p, K::WHERE_CLAUSE);
    }
    order_limit(p, single);
}

/// Whether a single table (`[db.]t [[AS] a] …` with no join and no comma) starts here: a bounded
/// look ahead over the name, an alias, index hints are not counted (they make it a table
/// reference all the same). Only the multi-table forms lack `ORDER BY`/`LIMIT`.
fn single_table_ahead(p: &Parser<'_>) -> bool {
    let parts = name_parts(p, 2);
    if parts == 0 {
        return false;
    }
    let mut n = 2 * parts - 1;
    if p.nth_at_kw(n, kw::AS) {
        n += 2;
    } else if p.nth(n) == K::WORD && !p.nth_at_kw(n, kw::SET) && nth_name_ok(p, n) {
        n += 1;
    }
    // A join or a comma after the table (index hints aside) makes it multi-table.
    !(p.nth(n) == K::COMMA
        || p.nth_at_kw(n, kw::JOIN)
        || p.nth_at_kw(n, kw::INNER)
        || p.nth_at_kw(n, kw::CROSS)
        || p.nth_at_kw(n, kw::LEFT)
        || p.nth_at_kw(n, kw::RIGHT)
        || p.nth_at_kw(n, kw::NATURAL)
        || p.nth_at_kw(n, kw::STRAIGHT_JOIN))
}

/// `ORDER BY …` and `LIMIT n` of a single-table UPDATE or DELETE (errors on a multi-table one:
/// "Incorrect usage of UPDATE/DELETE and ORDER BY/LIMIT").
fn order_limit(p: &mut Parser<'_>, single: bool) {
    if p.at_kw(kw::ORDER) {
        if !single {
            p.error(E::UnexpectedToken);
        }
        order_by(p);
    }
    if p.at_kw(kw::LIMIT) {
        if !single {
            p.error(E::UnexpectedToken);
        }
        limit_clause(p, false);
    }
}

// ---------------------------------------------------------------- DELETE

/// The children of a `DELETE_STMT` from its `DELETE` (the three forms in the module's doc).
pub(crate) fn delete_children(p: &mut Parser<'_>) {
    p.bump(); // DELETE
    loop {
        if p.at_kw(kw::LOW_PRIORITY) || p.at_kw(kw::QUICK) || p.at_kw(kw::IGNORE) {
            p.bump();
        } else {
            break;
        }
    }
    if is_mariadb(p) && nth_word(p, 0, "HISTORY") && p.nth_at_kw(1, kw::FROM) {
        // `DELETE HISTORY FROM t [BEFORE SYSTEM_TIME …]` removes a system-versioned table's
        // history: not read (fail closed), never a multi-table DELETE of a table `history`.
        p.error(E::UnsupportedFeature);
    }
    if !p.at_kw(kw::FROM) {
        // `DELETE t1, t2 FROM refs [WHERE]`.
        let m = p.start();
        loop {
            delete_target(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        m.complete(p, K::DELETE_TARGETS);
        if p.expect_kw(kw::FROM) {
            from_items(p);
        }
        where_order_limit(p, false);
        return;
    }
    p.bump(); // FROM
    if delete_using_ahead(p) {
        // `DELETE FROM t1, t2 USING refs [WHERE]`: the targets are plain names.
        loop {
            let m = p.start();
            delete_target(p);
            m.complete(p, K::TABLE_REF);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        let m = p.start();
        p.bump(); // USING
        from_items(p);
        m.complete(p, K::DELETE_USING);
        where_order_limit(p, false);
        return;
    }
    // One table: `TABLE_REF { QUALIFIED_NAME ALIAS? }` (the alias MySQL 8.0.16+), then the
    // partitions.
    let m = p.start();
    if expect_qualified_name(p, 2).is_some() && (p.at_kw(kw::AS) || nth_name_ok(p, 0)) {
        if is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        } else {
            apply_gate(p, mysql_delete_alias(p));
        }
        let a = p.start();
        if p.eat_kw(kw::AS) {
            expect_name(p, K::NAME);
        } else {
            super::name(p, K::NAME);
        }
        a.complete(p, K::ALIAS);
    }
    m.complete(p, K::TABLE_REF);
    if p.at_kw(kw::PARTITION) && p.nth(1) == K::L_PAREN {
        partition_list(p);
    }
    where_order_limit(p, true);
    if p.at_kw(kw::RETURNING) {
        // MariaDB 10.0.5+ (one table); MySQL has no RETURNING.
        returning(p, mariadb_since(p, 10, 0, 5));
    }
}

/// The single-table DELETE's alias: MySQL 8.0.16+ (an alias is otherwise a syntax error).
/// Known older is an error; unknown is read (an alias changes no effect, so no mark).
fn mysql_delete_alias(p: &Parser<'_>) -> Gate {
    match mysql_since(p, 8, 0, 16) {
        Gate::No => Gate::No,
        _ => Gate::Yes,
    }
}

/// A multi-table DELETE's target: `QUALIFIED_NAME` (at most `db.t`; `t.*` is not read).
fn delete_target(p: &mut Parser<'_>) {
    if expect_qualified_name(p, 2).is_some() && p.at(K::DOT) {
        // `t.*`: the same target (not read here: fail closed).
        p.error(E::UnsupportedFeature);
    }
}

/// After `DELETE … FROM`: whether the names here are the targets of the `USING` form (a comma
/// or `USING` after the first name; a bounded look ahead).
fn delete_using_ahead(p: &Parser<'_>) -> bool {
    if !nth_is_name(p, 0) {
        return false;
    }
    let parts = name_parts(p, 2);
    let mut n = 2 * parts - 1;
    // `t.*`
    if p.nth(n) == K::DOT && p.nth(n + 1) == K::OP && p.nth_text(n + 1) == "*" {
        n += 2;
    }
    p.nth(n) == K::COMMA || p.nth_at_kw(n, kw::USING)
}

fn where_order_limit(p: &mut Parser<'_>, single: bool) {
    if p.at_kw(kw::WHERE) {
        expr_clause(p, K::WHERE_CLAUSE);
    }
    order_limit(p, single);
}
