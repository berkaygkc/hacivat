//! SQLite DML (M5 Task 17): `[WITH …] INSERT [OR action] | REPLACE INTO [schema.]t [AS alias]
//! [(cols)] (select | VALUES … | DEFAULT VALUES) [upsert …] [RETURNING …]`, `[WITH …] UPDATE [OR
//! action] [schema.]t [AS alias] [INDEXED BY i | NOT INDEXED] SET … [FROM …] [WHERE …]
//! [RETURNING …]`, `[WITH …] DELETE FROM [schema.]t [AS alias] [INDEXED BY …] [WHERE …]
//! [RETURNING …]`. `RETURNING` needs 3.35 and `UPDATE … FROM` 3.33 (`super::gate`).
//!
//! **Trigger programs** (`in_trigger`): the same statements without `WITH`, `RETURNING`, a
//! schema-qualified target or `INDEXED BY` on the target (the server's trigger grammar and its
//! checks); each is an error there.

use sql_dialect::kw;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::select::{
    expr_list, from_clause, name_list, opt_alias, opt_indexed_by, query_and_tail, target_list,
    values_or_query, with_clause,
};
use super::{RETURNING_SINCE, UPDATE_FROM_SINCE, gate, nm_node, nth_is_nm, qualified_nm};
use crate::ParseErrorCode as E;
use crate::grammar::core::{at_op, expect_r_paren, expr_or_missing, finish_statement};
use crate::parser::Parser;

/// The `WITH` row: the CTEs, then the statement they belong to (`SELECT`/`VALUES`, `INSERT`,
/// `REPLACE`, `UPDATE`, `DELETE`); its node holds the `WITH_CLAUSE`.
pub(crate) fn with_statement(p: &mut Parser<'_>) -> StmtKind {
    with_clause(p);
    let kind = if p.at_kw(kw::INSERT) || p.at_kw(kw::REPLACE) {
        insert_rest(p, false)
    } else if p.at_kw(kw::UPDATE) {
        update_rest(p, false);
        StmtKind::Update
    } else if p.at_kw(kw::DELETE) {
        delete_rest(p, false);
        StmtKind::Delete
    } else {
        query_and_tail(p);
        StmtKind::Select
    };
    finish_statement(p);
    kind
}

/// The `INSERT` and `REPLACE` rows.
pub(crate) fn insert_statement(p: &mut Parser<'_>) -> StmtKind {
    let kind = insert_rest(p, false);
    finish_statement(p);
    kind
}

/// The `UPDATE` row.
pub(crate) fn update_statement(p: &mut Parser<'_>) -> StmtKind {
    update_rest(p, false);
    finish_statement(p);
    StmtKind::Update
}

/// The `DELETE` row.
pub(crate) fn delete_statement(p: &mut Parser<'_>) -> StmtKind {
    delete_rest(p, false);
    finish_statement(p);
    StmtKind::Delete
}

/// `CONFLICT_RESOLUTION { 'OR' ('ROLLBACK' | 'ABORT' | 'REPLACE' | 'FAIL' | 'IGNORE') }` when
/// one is here.
fn opt_conflict_resolution(p: &mut Parser<'_>) {
    if !p.at_kw(kw::OR) {
        return;
    }
    let m = p.start();
    p.bump(); // OR
    if p.at_kw(kw::ROLLBACK)
        || p.at_kw(kw::ABORT)
        || p.at_kw(kw::REPLACE)
        || p.at_kw(kw::FAIL)
        || p.at_kw(kw::IGNORE)
    {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::CONFLICT_RESOLUTION);
}

/// The DML target's name: `[schema.]name`, or (in a trigger program) one name, a qualified
/// one being an error.
fn target_name(p: &mut Parser<'_>, in_trigger: bool) -> bool {
    if !nth_is_nm(p, 0) {
        p.error(E::ExpectedIdentifier);
        return false;
    }
    if in_trigger && p.nth(1) == K::DOT {
        // "qualified table names are not allowed on INSERT, UPDATE, and DELETE statements
        // within triggers".
        p.error(E::UnsupportedFeature);
    }
    qualified_nm(p);
    true
}

/// The DML target as a `TABLE_REF { QUALIFIED_NAME ALIAS? INDEXED_BY? }` (`xfullname
/// indexed_opt`; the alias needs `AS`).
fn dml_table(p: &mut Parser<'_>, in_trigger: bool, indexed: bool) {
    let m = p.start();
    if !target_name(p, in_trigger) {
        m.abandon(p);
        return;
    }
    opt_alias(p, true);
    if indexed {
        if in_trigger && (p.at_kw(kw::INDEXED) || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::INDEXED)))
        {
            // "the INDEXED BY clause is not allowed on UPDATE or DELETE statements within
            // triggers".
            p.error(E::UnsupportedFeature);
        }
        opt_indexed_by(p);
    }
    m.complete(p, K::TABLE_REF);
}

/// `RETURNING_CLAUSE { 'RETURNING' TARGET_LIST }` when one is here (3.35; never in a trigger
/// program).
fn opt_returning(p: &mut Parser<'_>, in_trigger: bool) {
    if !p.at_kw(kw::RETURNING) {
        return;
    }
    if in_trigger {
        p.error(E::UnsupportedFeature);
    } else {
        gate(p, RETURNING_SINCE);
    }
    let m = p.start();
    p.bump(); // RETURNING
    target_list(p, true);
    m.complete(p, K::RETURNING_CLAUSE);
}

/// The children of an `INSERT_STMT` from its head (`INSERT` or `REPLACE`); answers `Insert` or
/// `Replace`.
pub(crate) fn insert_rest(p: &mut Parser<'_>, in_trigger: bool) -> StmtKind {
    let kind = if p.at_kw(kw::REPLACE) {
        p.bump();
        StmtKind::Replace
    } else {
        p.bump(); // INSERT
        opt_conflict_resolution(p);
        StmtKind::Insert
    };
    p.expect_kw(kw::INTO);
    if target_name(p, in_trigger) {
        opt_alias(p, true);
    }
    if p.at(K::L_PAREN) {
        name_list(p, K::COLUMN_LIST, K::NAME_REF);
    }
    let from_tail = if p.at_kw(kw::DEFAULT) && p.nth_at_kw(1, kw::VALUES) {
        if in_trigger {
            // Fix round 1: a trigger program's INSERT takes a select only (`trigger_cmd ::= …
            // insert_cmd INTO xfullname idlist_opt select upsert`).
            p.error(E::UnsupportedFeature);
        }
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::DEFAULT_VALUES);
        opt_returning(p, in_trigger);
        return kind;
    } else if p.at_kw(kw::VALUES) {
        values_or_query(p)
    } else if p.at_kw(kw::SELECT) || p.at_kw(kw::WITH) {
        if in_trigger && p.at_kw(kw::WITH) {
            p.error(E::UnsupportedFeature);
        }
        let m = p.start();
        let tail = super::select::select_stmt_children(p);
        m.complete(p, K::SELECT_STMT);
        tail
    } else {
        p.expect_kw(kw::VALUES);
        false
    };
    upsert_clauses(p, from_tail);
    opt_returning(p, in_trigger);
    kind
}

/// `ON_CONFLICT_CLAUSE*`: `ON CONFLICT [(target) [WHERE …]] DO NOTHING | DO UPDATE SET …
/// [WHERE …]`; only the last may omit its target. After a `SELECT` that ends with a `FROM`
/// clause, SQLite reads `ON` as a join constraint: an error (its "parsing ambiguity").
fn upsert_clauses(p: &mut Parser<'_>, from_tail: bool) {
    let mut untargeted = false;
    while p.at_kw(kw::ON) && p.nth_at_kw(1, kw::CONFLICT) {
        if from_tail || untargeted {
            p.error(E::UnexpectedToken);
        }
        let m = p.start();
        p.bump(); // ON
        p.bump(); // CONFLICT
        if p.at(K::L_PAREN) {
            let t = p.start();
            let _ = p.nest(|p| {
                p.bump(); // (
                expr_list(p);
                expect_r_paren(p);
            });
            if p.at_kw(kw::WHERE) {
                super::select::expr_clause(p, K::WHERE_CLAUSE);
            }
            t.complete(p, K::CONFLICT_TARGET);
        } else {
            untargeted = true;
        }
        p.expect_kw(kw::DO);
        let a = p.start();
        if p.at_kw(kw::NOTHING) {
            p.bump();
        } else if p.expect_kw(kw::UPDATE) && p.expect_kw(kw::SET) {
            set_items(p);
            if p.at_kw(kw::WHERE) {
                super::select::expr_clause(p, K::WHERE_CLAUSE);
            }
        }
        a.complete(p, K::CONFLICT_ACTION);
        m.complete(p, K::ON_CONFLICT_CLAUSE);
    }
}

/// `SET_ITEM (',' SET_ITEM)*`, each `SET_ITEM { (QUALIFIED_NAME | COLUMN_LIST) '=' Expr }`
/// (`nm = expr` or `(names) = expr`; `==` is `=` to SQLite's tokenizer).
fn set_items(p: &mut Parser<'_>) {
    loop {
        let m = p.start();
        if p.at(K::L_PAREN) {
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        } else if nth_is_nm(p, 0) {
            let q = p.start();
            nm_node(p, K::NAME_REF);
            q.complete(p, K::QUALIFIED_NAME);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        if at_op(p, "=") || at_op(p, "==") {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        expr_or_missing(p);
        m.complete(p, K::SET_ITEM);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// The children of an `UPDATE_STMT` from `UPDATE`.
pub(crate) fn update_rest(p: &mut Parser<'_>, in_trigger: bool) {
    p.bump(); // UPDATE
    opt_conflict_resolution(p);
    dml_table(p, in_trigger, true);
    if p.expect_kw(kw::SET) {
        set_items(p);
    }
    if p.at_kw(kw::FROM) {
        gate(p, UPDATE_FROM_SINCE);
        from_clause(p);
    }
    if p.at_kw(kw::WHERE) {
        super::select::expr_clause(p, K::WHERE_CLAUSE);
    }
    opt_returning(p, in_trigger);
}

/// The children of a `DELETE_STMT` from `DELETE`.
pub(crate) fn delete_rest(p: &mut Parser<'_>, in_trigger: bool) {
    p.bump(); // DELETE
    if p.expect_kw(kw::FROM) {
        dml_table(p, in_trigger, true);
    }
    if p.at_kw(kw::WHERE) {
        super::select::expr_clause(p, K::WHERE_CLAUSE);
    }
    opt_returning(p, in_trigger);
}
