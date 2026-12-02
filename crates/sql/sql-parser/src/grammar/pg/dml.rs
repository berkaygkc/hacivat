//! PostgreSQL DML (M5 Task 14a; SQL-PARSE-02 PG): the `INSERT`, `UPDATE`, `DELETE` and `MERGE`
//! rows of the dispatch, which a statement after `WITH` and a data-modifying CTE body reach
//! through the table (Task 13), as the server's grammar reads them (`InsertStmt`, `UpdateStmt`,
//! `DeleteStmt`, `MergeStmt`, PG 18):
//!
//! - `INSERT_STMT { WITH_CLAUSE? 'INSERT' 'INTO' QUALIFIED_NAME ALIAS? COLUMN_LIST?
//!   OVERRIDING_CLAUSE? (SELECT_STMT | VALUES_STMT | DEFAULT_VALUES) ON_CONFLICT_CLAUSE?
//!   RETURNING_CLAUSE? }`: the alias only with `AS`; the source a whole query (`VALUES … UNION
//!   …`, `(SELECT …)`, `TABLE t`, `WITH …`), or `DEFAULT VALUES` alone; one `ON CONFLICT
//!   [(index_elem, …) [WHERE …] | ON CONSTRAINT c] DO NOTHING | DO UPDATE SET … [WHERE …]`,
//!   an `index_elem` being a column, a windowless call or a parenthesised expression with one
//!   `COLLATE` (an opclass or an ordering has no place in the tree: an error, F31);
//! - `UPDATE_STMT { WITH_CLAUSE? 'UPDATE' TABLE_REF 'SET' SET_ITEM (',' SET_ITEM)* FROM_CLAUSE?
//!   (WHERE_CLAUSE | WHERE_CURRENT_OF)? RETURNING_CLAUSE? }`;
//! - `DELETE_STMT { WITH_CLAUSE? 'DELETE' 'FROM' TABLE_REF DELETE_USING? (WHERE_CLAUSE |
//!   WHERE_CURRENT_OF)? RETURNING_CLAUSE? }`, the target `TABLE_REF { 'ONLY'? QUALIFIED_NAME
//!   '*'? ALIAS? }` (`relation_expr_opt_alias`: no column aliases, no `ONLY t *`);
//! - `MERGE_STMT { WITH_CLAUSE? 'MERGE' 'INTO' 'ONLY'? QUALIFIED_NAME ALIAS? 'USING' FromItem
//!   'ON' Expr MERGE_WHEN+ RETURNING_CLAUSE? }`, each `MERGE_WHEN { 'WHEN' 'NOT'? 'MATCHED'
//!   ('BY' 'SOURCE' | 'BY' 'TARGET')? ('AND' Expr)? 'THEN' MERGE_ACTION }`: a matched branch
//!   (`MATCHED`, `NOT MATCHED BY SOURCE`) takes UPDATE, DELETE or DO NOTHING, a not-matched
//!   one (`NOT MATCHED [BY TARGET]`) INSERT or DO NOTHING; `INSERT` takes one `VALUES` row or
//!   `DEFAULT VALUES` (alone);
//! - `SET_ITEM { (QUALIFIED_NAME | COLUMN_LIST) '=' Expr }`: `DEFAULT` only for a single
//!   target, a subscripted target (`a[1]`) has no place in the tree (an error);
//! - `RETURNING_CLAUSE { 'RETURNING' RETURNING_WITH? TARGET_LIST }`.
//!
//! **Version gates** (a PostgreSQL server only; a PG-wire product's version is not
//! PostgreSQL's, so it counts as unknown). A known older server is an `UnsupportedFeature`
//! error at the construct's keyword: `MERGE` (15), `BY SOURCE|TARGET`, a MERGE's `RETURNING` and
//! a MERGE CTE body (17), `RETURNING WITH (OLD|NEW AS …)` (18). An unknown version reads them,
//! except PG 18's `OLD`/`NEW`: the `WITH (…)` clause and any `old`/`new` row reference in a
//! `RETURNING` list are marked classifier-unsupported (Tolerant reads them, Strict rejects:
//! before 18 the same words name a relation, so the statement's meaning depends on the
//! version).
//!
//! Every rule ends with `core::finish_statement`, which stops at the `)` of a CTE body (Task
//! 13's carry), so leftovers stay inside the body.

use sql_dialect::{DialectId, ServerVersion, kw};
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::names::{self, Pos, nth_name_ok, qualified_len};
use super::select::{
    expr_clause, from_clause, from_item, query_continues, relation_name, select_stmt_node,
    target_list, values_children,
};
use crate::ParseErrorCode as E;
use crate::grammar::core::recovery::{CLAUSE_KWS, LIST_TOKENS};
use crate::grammar::core::{
    at_op, expect_r_paren, expr_or_default, expr_or_missing, finish_statement, missing_expr,
    nth_is_name, nth_starts_query, stops_name,
};
use crate::parser::Parser;

/// `MERGE` (PostgreSQL 15).
const MERGE_SINCE: ServerVersion = ServerVersion::new(15, 0, 0);
/// `WHEN NOT MATCHED BY SOURCE|TARGET`, a MERGE's `RETURNING`, a MERGE CTE body (17).
const MERGE_17_SINCE: ServerVersion = ServerVersion::new(17, 0, 0);
/// `RETURNING WITH (OLD AS o, NEW AS n)` and the `old`/`new` row references (18).
const OLD_NEW_SINCE: ServerVersion = ServerVersion::new(18, 0, 0);

// ---------------------------------------------------------------- the dispatch rows

/// The `INSERT` row.
pub(crate) fn insert_statement(p: &mut Parser<'_>) -> StmtKind {
    insert(p);
    finish_statement(p);
    StmtKind::Insert
}

/// The `UPDATE` row.
pub(crate) fn update_statement(p: &mut Parser<'_>) -> StmtKind {
    update(p);
    finish_statement(p);
    StmtKind::Update
}

/// The `DELETE` row.
pub(crate) fn delete_statement(p: &mut Parser<'_>) -> StmtKind {
    delete(p);
    finish_statement(p);
    StmtKind::Delete
}

/// The `MERGE` row.
pub(crate) fn merge_statement(p: &mut Parser<'_>) -> StmtKind {
    merge(p);
    finish_statement(p);
    StmtKind::Merge
}

// ---------------------------------------------------------------- version gates

/// The PostgreSQL server's version (`None`: unknown, or a PG-wire product whose version is its
/// own).
pub(crate) fn pg_version(p: &Parser<'_>) -> Option<ServerVersion> {
    if p.ctx().id == DialectId::Postgres {
        p.ctx().version
    } else {
        None
    }
}

/// A construct from `since` on, at the current token: a known older server is
/// `UnsupportedFeature`; an unknown version reads it (the server decides).
pub(crate) fn since(p: &mut Parser<'_>, since: ServerVersion) {
    if pg_version(p).is_some_and(|v| v < since) {
        crate::grammar::version_gate(p, DialectId::Postgres, since);
    }
}

/// PG 18's `OLD`/`NEW`, at the current token: a known older server is `UnsupportedFeature`; an
/// unknown version marks the token classifier-unsupported (Strict rejects: fail closed).
fn old_new_gate(p: &mut Parser<'_>) {
    match pg_version(p) {
        Some(v) if v >= OLD_NEW_SINCE => {}
        Some(_) => crate::grammar::version_gate(p, DialectId::Postgres, OLD_NEW_SINCE),
        None => p.flag_classifier_unsupported(),
    }
}

// ---------------------------------------------------------------- INSERT

fn insert(p: &mut Parser<'_>) {
    p.bump(); // INSERT
    p.expect_kw(kw::INTO);
    // `insert_target`: a qualified name, an alias only after `AS`.
    relation_name(p);
    if p.at_kw(kw::AS) {
        let a = p.start();
        p.bump();
        if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
            names::name_node(p, K::NAME, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        a.complete(p, K::ALIAS);
    }
    // A column list never starts with `(` or a query (`INSERT INTO t (SELECT 1)`).
    let columns = p.at(K::L_PAREN) && !nth_starts_query(p, 1) && p.nth(1) != K::L_PAREN;
    if columns {
        column_targets(p);
    }
    let overriding = p.at_kw(kw::OVERRIDING);
    if overriding {
        overriding_clause(p);
    }
    if p.at_kw(kw::DEFAULT) && p.nth_at_kw(1, kw::VALUES) {
        // `insert_rest: DEFAULT VALUES` stands alone.
        if columns || overriding {
            p.error(E::UnexpectedToken);
        }
        default_values(p);
    } else if p.at_kw(kw::VALUES) {
        values_source(p);
    } else if p.at_kw(kw::SELECT) || p.at_kw(kw::WITH) || p.at_kw(kw::TABLE) || p.at(K::L_PAREN) {
        select_stmt_node(p);
    } else {
        p.expect_kw(kw::VALUES);
    }
    if p.at_kw(kw::ON) && p.nth_at_kw(1, kw::CONFLICT) {
        on_conflict(p);
    }
    if p.at_kw(kw::RETURNING) {
        returning(p);
    }
}

/// `VALUES_STMT`, or a `SELECT_STMT` over it when a set operation or a query clause continues
/// it (`VALUES (1) UNION SELECT 2`: the source is a whole query).
fn values_source(p: &mut Parser<'_>) {
    let s = p.start();
    let m = p.start();
    values_children(p);
    let values = m.complete(p, K::VALUES_STMT);
    if query_continues(p) {
        super::select::continue_body(p, values);
        s.complete(p, K::SELECT_STMT);
    } else {
        s.abandon(p);
    }
}

/// `DEFAULT_VALUES { 'DEFAULT' 'VALUES' }`.
fn default_values(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // DEFAULT
    p.bump(); // VALUES
    m.complete(p, K::DEFAULT_VALUES);
}

/// `OVERRIDING_CLAUSE { 'OVERRIDING' ('SYSTEM' | 'USER') 'VALUE' }`.
fn overriding_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // OVERRIDING
    if p.at_kw(kw::SYSTEM) || p.at_kw(kw::USER) {
        p.bump();
    } else {
        p.expect_kw(kw::SYSTEM);
    }
    p.expect_kw(kw::VALUE);
    m.complete(p, K::OVERRIDING_CLAUSE);
}

/// `ON_CONFLICT_CLAUSE { 'ON' 'CONFLICT' CONFLICT_TARGET? 'DO' CONFLICT_ACTION }`, at `ON
/// CONFLICT` (one clause: a second is a leftover).
fn on_conflict(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ON
    p.bump(); // CONFLICT
    if p.at(K::L_PAREN) || p.at_kw(kw::ON) {
        conflict_target(p);
    }
    if p.expect_kw(kw::DO) {
        let a = p.start();
        if p.at_kw(kw::NOTHING) {
            p.bump();
            a.complete(p, K::CONFLICT_ACTION);
        } else if p.at_kw(kw::UPDATE) {
            p.bump();
            if p.expect_kw(kw::SET) {
                set_items(p);
            }
            if p.at_kw(kw::WHERE) {
                expr_clause(p, K::WHERE_CLAUSE);
            }
            a.complete(p, K::CONFLICT_ACTION);
        } else {
            p.expect_kw(kw::NOTHING);
            a.abandon(p);
        }
    }
    m.complete(p, K::ON_CONFLICT_CLAUSE);
}

/// `CONFLICT_TARGET { '(' Expr (',' Expr)* ')' WHERE_CLAUSE? | 'ON' 'CONSTRAINT' NAME_REF }`
/// (the server's `opt_conf_expr`; the list is one nesting level).
fn conflict_target(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::ON) {
        p.bump(); // ON
        if p.expect_kw(kw::CONSTRAINT) {
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) && !stops_name(p) {
                names::name_node(p, K::NAME_REF, Pos::ColId);
            } else {
                p.error(E::ExpectedIdentifier);
            }
        }
    } else {
        let _ = p.nest(|p| {
            p.bump(); // (
            loop {
                index_elem(p);
                // ## m5-t14c: an operator class (`index_elem`'s `opt_qualified_name`, one part
                // here); `ASC`/`DESC`, `NULLS` and a qualified or parameterised class are not read.
                let order = p.at_kw(kw::ASC) || p.at_kw(kw::DESC) || p.at_kw(kw::NULLS);
                if nth_is_name(p, 0)
                    && !order
                    && nth_name_ok(p, 0, Pos::ColId)
                    && !matches!(p.nth(1), K::DOT | K::L_PAREN)
                {
                    names::name_node(p, K::NAME_REF, Pos::ColId);
                }
                if nth_is_name(p, 0) {
                    // `ASC`/`DESC`, `NULLS FIRST|LAST`, a second name.
                    p.error(E::UnsupportedFeature);
                }
                if !p.eat(K::COMMA) {
                    break;
                }
            }
            expect_r_paren(p);
        });
        if p.at_kw(kw::WHERE) {
            expr_clause(p, K::WHERE_CLAUSE);
        }
    }
    m.complete(p, K::CONFLICT_TARGET);
}

/// One `index_elem` of a conflict target (and, ## m5-t14b, of `CREATE INDEX` and a partition
/// key): a column (`COLUMN_REF` of one `ColId`), a call without `FILTER`/`OVER`/`WITHIN GROUP`
/// (`func_expr_windowless`, the special forms `COALESCE`, `CAST`, `EXTRACT`, `current_date`,
/// … included: ## m5-t14b, the T14a review's carry) or a parenthesised expression
/// (`PAREN_EXPR`), then at most one `COLLATE` (`COLLATE_EXPR`). What may follow (an opclass,
/// `ASC`/`DESC`, `NULLS`) is the caller's: a conflict target has no place for it
/// (`UnsupportedFeature`).
pub(crate) fn index_elem(p: &mut Parser<'_>) {
    let named = nth_is_name(p, 0) && !stops_name(p);
    let lhs = if p.at(K::WORD) && super::special::at_pg_func(p) {
        // ## m5-t14c: the SQL/JSON and XML forms (`func_expr_windowless`: an aggregate's
        // `FILTER`/`OVER` is not read here).
        super::special::pg_func_call(p, false)
    } else if p.at(K::WORD) && special_function_word(p) {
        match super::expr::primary(p) {
            Some(c) => {
                // These forms take plain arguments (no `FILTER`/`OVER`: what follows is the
                // caller's).
                if !matches!(
                    c.kind(),
                    K::CALL_EXPR | K::CAST_EXPR | K::SPECIAL_FORM_CALL | K::LITERAL
                ) {
                    p.error(E::UnexpectedToken);
                }
                c
            }
            None => {
                missing_expr(p);
                return;
            }
        }
    } else if p.at(K::L_PAREN) {
        let c = super::expr::paren(p);
        if c.kind() != K::PAREN_EXPR {
            // A subquery or a row is not `'(' a_expr ')'`.
            p.error(E::UnexpectedToken);
        }
        c
    } else if named && p.nth(qualified_len(p, 0)) == K::L_PAREN {
        let m = p.start();
        let len = qualified_len(p, 0);
        names::qualified_name(p, if len == 1 { Pos::TypeFunc } else { Pos::ColId });
        super::expr::call_tail(p, false);
        m.complete(p, K::CALL_EXPR)
    } else if named {
        let m = p.start();
        let q = p.start();
        names::name_node(p, K::NAME_REF, Pos::ColId);
        q.complete(p, K::QUALIFIED_NAME);
        m.complete(p, K::COLUMN_REF)
    } else {
        missing_expr(p);
        return;
    };
    if p.at_kw(kw::COLLATE) {
        let m = lhs.precede(p);
        p.bump(); // COLLATE
        if nth_is_name(p, 0) {
            names::qualified_name(p, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        m.complete(p, K::COLLATE_EXPR);
    }
}

/// ## m5-t14b: whether the current word starts one of `func_expr_common_subexpr`'s forms that
/// `func_expr_windowless` takes (the column-name keywords with a call form of their own, the
/// special forms and the SQL value functions).
fn special_function_word(p: &Parser<'_>) -> bool {
    const WORDS: &[&str] = &[
        "COALESCE",
        "GREATEST",
        "LEAST",
        "NULLIF",
        "NORMALIZE",
        "MERGE_ACTION",
        "CAST",
        "EXTRACT",
        "SUBSTRING",
        "TRIM",
        "POSITION",
        "OVERLAY",
        "CURRENT_DATE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "LOCALTIME",
        "LOCALTIMESTAMP",
        "CURRENT_ROLE",
        "CURRENT_USER",
        "SESSION_USER",
        "SYSTEM_USER",
        "USER",
        "CURRENT_CATALOG",
        "CURRENT_SCHEMA",
    ];
    let w = p.current_text();
    WORDS.iter().any(|x| x.eq_ignore_ascii_case(w))
}

// ---------------------------------------------------------------- UPDATE and DELETE

fn update(p: &mut Parser<'_>) {
    p.bump(); // UPDATE
    dml_target(p);
    if p.expect_kw(kw::SET) {
        set_items(p);
    }
    if p.at_kw(kw::FROM) {
        from_clause(p);
    }
    where_or_current_of(p);
    if p.at_kw(kw::RETURNING) {
        returning(p);
    }
}

fn delete(p: &mut Parser<'_>) {
    p.bump(); // DELETE
    if p.expect_kw(kw::FROM) {
        dml_target(p);
    }
    if p.at_kw(kw::USING) {
        let m = p.start();
        p.bump(); // USING
        loop {
            if from_item(p).is_none() {
                p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        m.complete(p, K::DELETE_USING);
    }
    where_or_current_of(p);
    if p.at_kw(kw::RETURNING) {
        returning(p);
    }
}

/// The target of UPDATE and DELETE (`relation_expr_opt_alias`): `TABLE_REF { 'ONLY'?
/// QUALIFIED_NAME '*'? ALIAS? }`. `ONLY t *`, `ONLY (t)` and a column alias list are errors.
fn dml_target(p: &mut Parser<'_>) {
    let m = p.start();
    let from = p.pos();
    let only = p.eat_kw(kw::ONLY);
    // `ONLY (t)` has no place in the tree (as in `FROM`, Task 13). ## m5-t35-fr2: not read, its
    // brackets taken (one note, no follow-on error).
    let paren = only && p.at(K::L_PAREN);
    if paren {
        p.err_and_bump(E::NotModelled);
    }
    relation_name(p);
    if paren {
        p.eat(K::R_PAREN);
    }
    if !only && at_op(p, "*") {
        p.bump();
    }
    target_alias(p);
    if p.pos() == from {
        m.abandon(p);
    } else {
        m.complete(p, K::TABLE_REF);
    }
}

/// A DML target's `ALIAS { 'AS'? NAME }` (a `ColId`; no column list). Without `AS`, never a word
/// that continues the statement (`SET`, `USING`, `WHERE`, `RETURNING`: the server reduces
/// `UPDATE t set SET …` to no alias).
fn target_alias(p: &mut Parser<'_>) {
    let has_as = p.at_kw(kw::AS);
    let bare = match p.current() {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => nth_name_ok(p, 0, Pos::ColId) && !stops_name(p),
        _ => false,
    };
    if !has_as && !bare {
        return;
    }
    let a = p.start();
    if has_as {
        p.bump(); // AS
        // ## m5-t14b (the T14a review's carry): after `AS` any `ColId` is the alias, a clause
        // word included (`UPDATE t AS set SET …`, as the server reads `relation_expr AS ColId`).
        if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
            names::name_node(p, K::NAME, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    } else {
        names::name_node(p, K::NAME, Pos::ColId);
    }
    a.complete(p, K::ALIAS);
}

/// `WHERE_CURRENT_OF { 'WHERE' 'CURRENT' 'OF' NAME_REF }` or `WHERE_CLAUSE`, when a `WHERE` is
/// here (`WHERE current OF c` is always the cursor form, as in the server's grammar).
fn where_or_current_of(p: &mut Parser<'_>) {
    if !p.at_kw(kw::WHERE) {
        return;
    }
    if p.nth_at_kw(1, kw::CURRENT) && p.nth_at_kw(2, kw::OF) {
        let m = p.start();
        p.bump(); // WHERE
        p.bump(); // CURRENT
        p.bump(); // OF
        if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) && !stops_name(p) {
            names::name_node(p, K::NAME_REF, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        m.complete(p, K::WHERE_CURRENT_OF);
    } else {
        expr_clause(p, K::WHERE_CLAUSE);
    }
}

/// `SET_ITEM (',' SET_ITEM)*` (UPDATE, `ON CONFLICT DO UPDATE`, MERGE's UPDATE).
fn set_items(p: &mut Parser<'_>) {
    loop {
        set_item(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `SET_ITEM { QUALIFIED_NAME '=' Expr }` (a column, its later parts field names) or `SET_ITEM {
/// COLUMN_LIST '=' Expr }`; `DEFAULT` stands for a single column's value only.
fn set_item(p: &mut Parser<'_>) {
    let m = p.start();
    let multi = p.at(K::L_PAREN);
    if multi {
        column_targets(p);
    } else if nth_is_name(p, 0) && !stops_name(p) {
        if p.nth(qualified_len(p, 0)) == K::L_BRACK {
            // ## m5-t14c: `SET a[1] = …`, `SET f[5].q2 = …`.
            column_target(p);
        } else {
            names::qualified_name(p, Pos::ColId);
        }
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if at_op(p, "=") {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    if multi {
        expr_or_missing(p);
    } else {
        expr_or_default(p);
    }
    m.complete(p, K::SET_ITEM);
}

/// ## m5-t14c: `COLUMN_LIST { '(' (NAME_REF | COLUMN_TARGET) (',' …)* ')' }` of an INSERT, a
/// MERGE INSERT or a multi-column SET (`insert_column_item`, `set_target`: `ColId
/// opt_indirection`): a plain column is a `NAME_REF`, one with indirection a `COLUMN_TARGET`; an
/// empty list is an error.
fn column_targets(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // (
    loop {
        if nth_is_name(p, 0) && !(p.current() == K::WORD && stops_name(p)) {
            if matches!(p.nth(1), K::DOT | K::L_BRACK) {
                column_target(p);
            } else {
                names::name_node(p, K::NAME_REF, Pos::ColId);
            }
        } else {
            p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
    expect_r_paren(p);
    m.complete(p, K::COLUMN_LIST);
}

/// ## m5-t14c: `COLUMN_TARGET { NAME_REF ('.' NAME_REF | '[' Expr? (':' Expr?)? ']')+ }` at a
/// name followed by `.` or `[`: a field (`ColLabel`) or a subscript or slice (each one nesting
/// level; `a[]` and a psql variable as a slice bound are errors, as in expressions).
fn column_target(p: &mut Parser<'_>) {
    let m = p.start();
    names::name_node(p, K::NAME_REF, Pos::ColId);
    loop {
        if p.at(K::DOT) {
            p.bump();
            if nth_is_name(p, 0) {
                names::name_node(p, K::NAME_REF, Pos::ColLabel);
            } else {
                p.error(E::ExpectedIdentifier);
                break;
            }
        } else if p.at(K::L_BRACK) {
            let _ = p.nest(target_subscript);
        } else {
            break;
        }
    }
    m.complete(p, K::COLUMN_TARGET);
}

/// One `'[' Expr? (':' Expr?)? ']'` of a target (at `[`).
fn target_subscript(p: &mut Parser<'_>) {
    p.bump(); // [
    let colon = |p: &Parser<'_>| p.at(K::OP) && p.current_text() == ":";
    if p.at(K::R_BRACK) || p.at(K::NAMED_PARAM) {
        p.error(E::ExpectedExpression);
    }
    if !colon(p) && !p.at(K::R_BRACK) {
        expr_or_missing(p);
    }
    if colon(p) {
        p.bump();
        if p.at(K::NAMED_PARAM) {
            p.error(E::UnexpectedToken);
        }
        if !p.at(K::R_BRACK) {
            expr_or_missing(p);
        }
    } else if p.at(K::NAMED_PARAM) {
        p.error(E::UnexpectedToken);
    }
    if !p.eat(K::R_BRACK) {
        p.error(E::UnexpectedToken);
    }
}

// ---------------------------------------------------------------- MERGE

fn merge(p: &mut Parser<'_>) {
    since(p, MERGE_SINCE);
    if p.depth() > 0 {
        // A MERGE CTE body (PostgreSQL 17's `PreparableStmt`).
        since(p, MERGE_17_SINCE);
    }
    p.bump(); // MERGE
    p.expect_kw(kw::INTO);
    let only = p.eat_kw(kw::ONLY);
    if only && p.at(K::L_PAREN) {
        p.error(E::NotModelled);
    }
    relation_name(p);
    if at_op(p, "*") {
        // `MERGE INTO t *`: the target is a name in the tree, with no place for `*`.
        p.err_and_bump(E::NotModelled);
    }
    target_alias(p);
    if p.expect_kw(kw::USING) && from_item(p).is_none() {
        p.error(E::ExpectedIdentifier);
    }
    if p.expect_kw(kw::ON) {
        expr_or_missing(p);
    }
    if !p.at_kw(kw::WHEN) {
        p.expect_kw(kw::WHEN);
    }
    while p.at_kw(kw::WHEN) {
        merge_when(p);
    }
    if p.at_kw(kw::RETURNING) {
        since(p, MERGE_17_SINCE);
        returning(p);
    }
}

/// `MERGE_WHEN { 'WHEN' 'NOT'? 'MATCHED' ('BY' ('SOURCE' | 'TARGET'))? ('AND' Expr)? 'THEN'
/// MERGE_ACTION }`, at `WHEN`.
fn merge_when(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // WHEN
    let not = p.eat_kw(kw::NOT);
    p.expect_kw(kw::MATCHED);
    let mut by_source = false;
    if p.at_kw(kw::BY) {
        since(p, MERGE_17_SINCE);
        p.bump(); // BY
        if p.at_kw(kw::SOURCE) || p.at_kw(kw::TARGET) {
            // `WHEN MATCHED BY …` is not the server's.
            if !not {
                p.error(E::UnexpectedToken);
            }
            by_source = p.at_kw(kw::SOURCE);
            p.bump();
        } else {
            p.expect_kw(kw::SOURCE);
        }
    }
    let matched = !not || by_source;
    if p.at_kw(kw::AND) {
        p.bump();
        expr_or_missing(p);
    }
    if p.expect_kw(kw::THEN) {
        merge_action(p, matched);
    }
    m.complete(p, K::MERGE_WHEN);
}

/// `MERGE_ACTION { 'DELETE' | 'DO' 'NOTHING' | 'UPDATE' 'SET' SET_ITEM (',' SET_ITEM)* | 'INSERT'
/// COLUMN_LIST? OVERRIDING_CLAUSE? ('VALUES' VALUES_ROW | DEFAULT_VALUES) }`; UPDATE and DELETE
/// only in a matched branch, INSERT only in a not-matched one.
fn merge_action(p: &mut Parser<'_>, matched: bool) {
    let m = p.start();
    if p.at_kw(kw::DELETE) || p.at_kw(kw::UPDATE) {
        if !matched {
            p.error(E::UnexpectedToken);
        }
        let update = p.at_kw(kw::UPDATE);
        p.bump();
        if update && p.expect_kw(kw::SET) {
            set_items(p);
        }
    } else if p.at_kw(kw::DO) {
        p.bump(); // DO
        p.expect_kw(kw::NOTHING);
    } else if p.at_kw(kw::INSERT) {
        if matched {
            p.error(E::UnexpectedToken);
        }
        merge_insert(p);
    } else {
        p.expect_kw(kw::DO);
        m.abandon(p);
        return;
    }
    m.complete(p, K::MERGE_ACTION);
}

/// A MERGE's `INSERT [(cols)] [OVERRIDING …] VALUES (…)` (one row) or `INSERT DEFAULT VALUES`
/// (alone), at `INSERT`.
fn merge_insert(p: &mut Parser<'_>) {
    p.bump(); // INSERT
    let columns = p.at(K::L_PAREN);
    if columns {
        column_targets(p);
    }
    let overriding = p.at_kw(kw::OVERRIDING);
    if overriding {
        overriding_clause(p);
    }
    if p.at_kw(kw::DEFAULT) && p.nth_at_kw(1, kw::VALUES) {
        if columns || overriding {
            p.error(E::UnexpectedToken);
        }
        default_values(p);
    } else if p.expect_kw(kw::VALUES) {
        values_row(p);
    }
}

/// `VALUES_ROW { '(' Expr (',' Expr)* ')' }` (one nesting level; `DEFAULT` allowed; an empty
/// row is an error).
fn values_row(p: &mut Parser<'_>) {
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
        r.complete(p, K::VALUES_ROW);
    } else {
        p.error(E::UnexpectedToken);
        r.abandon(p);
    }
}

// ---------------------------------------------------------------- RETURNING

/// `RETURNING_CLAUSE { 'RETURNING' RETURNING_WITH? TARGET_LIST }`, at `RETURNING` (a target
/// list of at least one target). With an unknown server version, a name in the list that starts
/// with `old` or `new` (PG 18's row references, at any depth of the list) is marked
/// classifier-unsupported by `names::qualified_name` (`Parser::old_new_refs`).
fn returning(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // RETURNING
    if p.at_kw(kw::WITH) {
        returning_with(p);
    }
    let outer = p.old_new_refs();
    p.set_old_new_refs(pg_version(p).is_none());
    target_list(p, true);
    p.set_old_new_refs(outer);
    m.complete(p, K::RETURNING_CLAUSE);
}

/// `RETURNING_WITH { 'WITH' '(' ('OLD' | 'NEW') 'AS' NAME (',' ('OLD' | 'NEW') 'AS' NAME)* ')'
/// }` (PostgreSQL 18), at `WITH`.
fn returning_with(p: &mut Parser<'_>) {
    let m = p.start();
    old_new_gate(p);
    p.bump(); // WITH
    if p.expect(K::L_PAREN, E::UnexpectedToken) {
        loop {
            if p.at_kw(kw::OLD) || p.at_kw(kw::NEW) {
                p.bump();
            } else {
                p.expect_kw(kw::OLD);
            }
            if p.expect_kw(kw::AS) {
                if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
                    names::name_node(p, K::NAME, Pos::ColId);
                } else {
                    p.error(E::ExpectedIdentifier);
                }
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    }
    m.complete(p, K::RETURNING_WITH);
}
