//! The INSERT/UPDATE/DELETE core (SQL-PARSE-02 core; M5 Task 4b): the forms every dialect
//! shares. Dialect clauses (`ON CONFLICT`, `ON DUPLICATE KEY UPDATE`, `RETURNING`, `UPDATE …
//! FROM`, `DELETE … USING`, multi-table forms, `ORDER BY … LIMIT`, conflict resolutions) are
//! Tasks 14a, 15 and 17's; here they are left over and reported (Strict rejects them).

use sql_dialect::kw;
use sql_syntax::SyntaxKind as K;

use super::select::{dml_table, expr_clause, select_stmt_node, values};
use super::{at_op, column_name_list, expect_qualified_name, expr_or_default, nth_starts_query};
use crate::ParseErrorCode as E;
use crate::parser::Parser;

/// `INSERT_STMT { 'INSERT' 'INTO' QUALIFIED_NAME COLUMN_LIST? InsertSource }`, the source being
/// a `SELECT_STMT`, a `VALUES_STMT` or `DEFAULT_VALUES` (PostgreSQL, SQLite).
pub(crate) fn insert(p: &mut Parser<'_>) {
    p.bump(); // INSERT
    p.expect_kw(kw::INTO);
    expect_qualified_name(p);
    // A column list never starts with `(` (`INSERT INTO t ((SELECT 1))` is a query; ##
    // m5-t04b-fr1, M5).
    if p.at(K::L_PAREN) && !nth_starts_query(p, 1) && p.nth(1) != K::L_PAREN {
        column_name_list(p, K::COLUMN_LIST, K::NAME_REF);
    }
    if p.at_kw(kw::VALUES) {
        values(p);
    } else if p.at_kw(kw::SELECT) || p.at(K::L_PAREN) {
        select_stmt_node(p);
    } else if p.at_kw(kw::DEFAULT) && p.nth_at_kw(1, kw::VALUES) && !super::is_mysql(p) {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::DEFAULT_VALUES);
    } else {
        p.expect_kw(kw::VALUES);
    }
}

/// `UPDATE_STMT { 'UPDATE' TABLE_REF 'SET' SET_ITEM (',' SET_ITEM)* WHERE_CLAUSE? }`.
pub(crate) fn update(p: &mut Parser<'_>) {
    p.bump(); // UPDATE
    dml_table(p, true);
    if p.expect_kw(kw::SET) {
        loop {
            set_item(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    if p.at_kw(kw::WHERE) {
        expr_clause(p, K::WHERE_CLAUSE);
    }
}

/// `SET_ITEM { QUALIFIED_NAME '=' Expr }` (`DEFAULT` allowed as the value).
fn set_item(p: &mut Parser<'_>) {
    let m = p.start();
    expect_qualified_name(p);
    if at_op(p, "=") {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    expr_or_default(p);
    m.complete(p, K::SET_ITEM);
}

/// `DELETE_STMT { 'DELETE' 'FROM' TABLE_REF WHERE_CLAUSE? }`.
pub(crate) fn delete(p: &mut Parser<'_>) {
    p.bump(); // DELETE
    if p.expect_kw(kw::FROM) {
        dml_table(p, true);
    }
    if p.at_kw(kw::WHERE) {
        expr_clause(p, K::WHERE_CLAUSE);
    }
}
