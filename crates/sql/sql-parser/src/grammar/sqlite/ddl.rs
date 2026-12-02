//! SQLite DDL (M5 Task 17): `CREATE [TEMP] TABLE` (column definitions with their constraints,
//! generated columns, table constraints, `WITHOUT ROWID`, `STRICT`, `AS select`), `CREATE [TEMP]
//! VIEW`, `CREATE [UNIQUE] INDEX … [WHERE …]`, `CREATE [TEMP] TRIGGER … BEGIN stmt; … END` (the
//! statements are child statement nodes, so the classifier sees them), `CREATE VIRTUAL TABLE …
//! USING module(args)` (the arguments opaque), `ALTER TABLE` (`RENAME TO`, `RENAME [COLUMN]`,
//! `ADD [COLUMN]`, `DROP [COLUMN]`) and `DROP TABLE|VIEW|INDEX|TRIGGER`.

use sql_dialect::kw;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::dml::{delete_rest, insert_rest, update_rest};
use super::expr::{at_type_word, signed_number, type_ref};
use super::select::{expr_clause, name_list, query_and_tail, select_stmt_node};
use super::{at_word, expect_nm, expect_qualified_nm, nm_node, nth_is_nm, qualified_nm};
use crate::ParseErrorCode as E;
use crate::grammar::core::{at_op, atom, expect_r_paren, expr_or_missing, finish_statement};
use crate::parser::Parser;

/// Every `CREATE` row: `CREATE [TEMP|TEMPORARY]` then `TABLE`, `VIEW`, `TRIGGER`, or (without
/// `TEMP`) `[UNIQUE] INDEX`, `VIRTUAL TABLE`.
pub(crate) fn create_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    let temp = p.at_kw(kw::TEMP) || p.at_kw(kw::TEMPORARY);
    if temp {
        p.bump();
    }
    let kind = if p.at_kw(kw::TABLE) {
        create_table(p)
    } else if p.at_kw(kw::VIEW) {
        create_view(p);
        StmtKind::CreateView
    } else if p.at_kw(kw::TRIGGER) {
        create_trigger(p);
        StmtKind::CreateTrigger
    } else if p.at_kw(kw::INDEX) || p.at_kw(kw::UNIQUE) {
        if temp {
            p.error(E::UnexpectedToken);
        }
        create_index(p);
        StmtKind::CreateIndex
    } else if p.at_kw(kw::VIRTUAL) {
        if temp {
            p.error(E::UnexpectedToken);
        }
        create_virtual_table(p);
        StmtKind::CreateVirtualTable
    } else {
        p.error(E::UnexpectedToken);
        StmtKind::Unknown
    };
    finish_statement(p);
    kind
}

/// `IF_NOT_EXISTS { 'IF' 'NOT' 'EXISTS' }` when the current word is `IF` (the server's parser
/// always takes `IF` there: `CREATE TABLE if (…)` is an error).
fn opt_if_not_exists(p: &mut Parser<'_>) {
    if !p.at_kw(kw::IF) {
        return;
    }
    let m = p.start();
    p.bump(); // IF
    if p.expect_kw(kw::NOT) {
        p.expect_kw(kw::EXISTS);
    }
    m.complete(p, K::IF_NOT_EXISTS);
}

/// `IF_EXISTS { 'IF' 'EXISTS' }` when the current word is `IF`.
fn opt_if_exists(p: &mut Parser<'_>) {
    if !p.at_kw(kw::IF) {
        return;
    }
    let m = p.start();
    p.bump(); // IF
    p.expect_kw(kw::EXISTS);
    m.complete(p, K::IF_EXISTS);
}

/// The object's `[schema.]name`, or an empty `QUALIFIED_NAME` with `ExpectedIdentifier` (a
/// placeholder: the positional readers, `CreateTriggerStmt::table`, never shift; Strict rejects
/// it).
fn object_name(p: &mut Parser<'_>) {
    if nth_is_nm(p, 0) {
        qualified_nm(p);
    } else {
        p.error(E::ExpectedIdentifier);
        let m = p.start();
        m.complete(p, K::QUALIFIED_NAME);
    }
}

/// `CREATE … TABLE [IF NOT EXISTS] name (TABLE_ELEMENT_LIST) [TABLE_OPTIONS] | AS select`;
/// answers `CreateTable` or `CreateTableAs`.
fn create_table(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // TABLE
    opt_if_not_exists(p);
    object_name(p);
    if p.at_kw(kw::AS) {
        let m = p.start();
        p.bump(); // AS
        select_stmt_node(p);
        m.complete(p, K::CREATE_TABLE_AS);
        return StmtKind::CreateTableAs;
    }
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return StmtKind::CreateTable;
    }
    table_elements(p);
    if at_word(p, "WITHOUT") || at_word(p, "STRICT") {
        table_options(p);
    }
    StmtKind::CreateTable
}

/// Whether a table constraint starts here.
fn at_table_constraint(p: &Parser<'_>) -> bool {
    p.at_kw(kw::CONSTRAINT)
        || p.at_kw(kw::PRIMARY)
        || p.at_kw(kw::UNIQUE)
        || p.at_kw(kw::CHECK)
        || p.at_kw(kw::FOREIGN)
}

/// `TABLE_ELEMENT_LIST { '(' COLUMN_DEF (',' COLUMN_DEF)* (','? TABLE_CONSTRAINT)* ')' }`: the
/// columns first (at least one), then the table constraints (their commas optional).
fn table_elements(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        let mut constraints = false;
        let mut columns = 0usize;
        loop {
            if at_table_constraint(p) {
                if columns == 0 {
                    // A table needs a column before its constraints.
                    p.error(E::ExpectedIdentifier);
                }
                constraints = true;
                table_constraint(p);
            } else if !constraints && nth_is_nm(p, 0) {
                column_def(p);
                columns += 1;
            } else {
                p.err_recover(
                    E::ExpectedIdentifier,
                    &crate::grammar::core::recovery::COLUMN_DEF_TOKENS,
                    &crate::grammar::core::recovery::COLUMN_DEF_KWS,
                );
                if !(p.at(K::COMMA) || at_table_constraint(p)) {
                    break;
                }
            }
            if p.eat(K::COMMA) {
                continue;
            }
            if constraints && at_table_constraint(p) {
                continue;
            }
            break;
        }
        expect_r_paren(p);
    });
    m.complete(p, K::TABLE_ELEMENT_LIST);
}

/// `COLUMN_DEF { NAME TYPE_REF? COLUMN_CONSTRAINT* }`.
fn column_def(p: &mut Parser<'_>) {
    let m = p.start();
    nm_node(p, K::NAME);
    if at_type_word(p) {
        type_ref(p);
    }
    while at_column_constraint(p) {
        column_constraint(p);
    }
    m.complete(p, K::COLUMN_DEF);
}

/// Whether a column constraint starts here.
fn at_column_constraint(p: &Parser<'_>) -> bool {
    p.at_kw(kw::CONSTRAINT)
        || p.at_kw(kw::PRIMARY)
        || p.at_kw(kw::NOT)
        || p.at_kw(kw::NULL)
        || p.at_kw(kw::UNIQUE)
        || p.at_kw(kw::CHECK)
        || p.at_kw(kw::DEFAULT)
        || p.at_kw(kw::COLLATE)
        || p.at_kw(kw::REFERENCES)
        || p.at_kw(kw::GENERATED)
        || p.at_kw(kw::AS)
        || p.at_kw(kw::DEFERRABLE)
}

/// `COLUMN_CONSTRAINT { ('CONSTRAINT' NAME)? ColumnConstraintKind }`.
fn column_constraint(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::CONSTRAINT) {
        p.bump();
        expect_nm(p, K::NAME);
    }
    let k = p.start();
    let kind = if p.at_kw(kw::PRIMARY) {
        p.bump();
        p.expect_kw(kw::KEY);
        if p.at_kw(kw::ASC) || p.at_kw(kw::DESC) {
            p.bump();
        }
        opt_conflict_clause(p);
        p.eat_kw(kw::AUTOINCREMENT);
        Some(K::PRIMARY_KEY_CONSTRAINT)
    } else if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL) {
        p.bump();
        p.bump();
        opt_conflict_clause(p);
        Some(K::NOT_NULL_CONSTRAINT)
    } else if p.at_kw(kw::NULL) {
        p.bump();
        Some(K::NULL_CONSTRAINT)
    } else if p.at_kw(kw::UNIQUE) {
        p.bump();
        opt_conflict_clause(p);
        Some(K::UNIQUE_CONSTRAINT)
    } else if p.at_kw(kw::CHECK) {
        check(p);
        Some(K::CHECK_CONSTRAINT)
    } else if p.at_kw(kw::DEFAULT) {
        p.bump();
        default_term(p);
        Some(K::DEFAULT_CONSTRAINT)
    } else if p.at_kw(kw::COLLATE) {
        collate(p);
        Some(K::COLLATE_CONSTRAINT)
    } else if p.at_kw(kw::REFERENCES) {
        let f = p.start();
        foreign_key_clause(p);
        f.complete(p, K::FOREIGN_KEY_CLAUSE);
        Some(K::REFERENCES_CONSTRAINT)
    } else if p.at_kw(kw::GENERATED) || p.at_kw(kw::AS) {
        generated(p);
        Some(K::GENERATED_CONSTRAINT)
    } else {
        // `DEFERRABLE` alone, or `CONSTRAINT name` with nothing after it.
        p.error(E::UnexpectedToken);
        if p.at_kw(kw::DEFERRABLE) {
            p.bump();
        }
        None
    };
    match kind {
        Some(kind) => {
            k.complete(p, kind);
        }
        None => k.abandon(p),
    }
    m.complete(p, K::COLUMN_CONSTRAINT);
}

/// `SQLITE_CONFLICT_CLAUSE { 'ON' 'CONFLICT' ('ROLLBACK' | 'ABORT' | 'FAIL' | 'IGNORE' |
/// 'REPLACE') }` when one is here.
fn opt_conflict_clause(p: &mut Parser<'_>) {
    if !(p.at_kw(kw::ON) && p.nth_at_kw(1, kw::CONFLICT)) {
        return;
    }
    let m = p.start();
    p.bump();
    p.bump();
    if p.at_kw(kw::ROLLBACK)
        || p.at_kw(kw::ABORT)
        || p.at_kw(kw::FAIL)
        || p.at_kw(kw::IGNORE)
        || p.at_kw(kw::REPLACE)
    {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::SQLITE_CONFLICT_CLAUSE);
}

/// `CHECK_CONSTRAINT`'s children: `'CHECK' '(' Expr ')'`.
fn check(p: &mut Parser<'_>) {
    p.bump(); // CHECK
    if p.at(K::L_PAREN) {
        let _ = p.nest(|p| {
            p.bump(); // (
            expr_or_missing(p);
            expect_r_paren(p);
        });
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// `COLLATE_CONSTRAINT`'s children: `'COLLATE' QUALIFIED_NAME { NAME_REF }` (one name).
fn collate(p: &mut Parser<'_>) {
    p.bump(); // COLLATE
    if super::nth_is_id(p, 0) {
        let q = p.start();
        nm_node(p, K::NAME_REF);
        q.complete(p, K::QUALIFIED_NAME);
    } else {
        p.error(E::ExpectedIdentifier);
    }
}

/// A `DEFAULT`'s term: `(expr)`, a signed number, a literal (`NULL`, a number, a string, a
/// blob, `CURRENT_TIME|DATE|TIMESTAMP`, `TRUE`, `FALSE`). Never a full expression: `DEFAULT 0
/// NOT NULL` is a default and a constraint. A bare name (which the server takes as a string)
/// is an error here (fail closed).
fn default_term(p: &mut Parser<'_>) {
    if p.at(K::L_PAREN) {
        atom::paren(p);
        return;
    }
    if (at_op(p, "+") || at_op(p, "-")) || p.at(K::NUMBER) {
        signed_number(p);
        return;
    }
    let literal_word = [
        "NULL",
        "TRUE",
        "FALSE",
        "CURRENT_TIME",
        "CURRENT_DATE",
        "CURRENT_TIMESTAMP",
    ]
    .iter()
    .any(|w| at_word(p, w));
    if matches!(p.current(), K::STRING | K::HEX_STRING) || literal_word {
        let m = p.start();
        p.bump();
        m.complete(p, K::LITERAL);
        return;
    }
    crate::grammar::core::missing_expr(p);
}

/// `GENERATED_CONSTRAINT`'s children: `['GENERATED' 'ALWAYS'] 'AS' '(' Expr ')' ['STORED' |
/// 'VIRTUAL']`.
fn generated(p: &mut Parser<'_>) {
    if p.at_kw(kw::GENERATED) {
        p.bump();
        p.expect_kw(kw::ALWAYS);
    }
    p.expect_kw(kw::AS);
    if p.at(K::L_PAREN) {
        let _ = p.nest(|p| {
            p.bump(); // (
            expr_or_missing(p);
            expect_r_paren(p);
        });
    } else {
        p.error(E::UnexpectedToken);
    }
    if at_word(p, "STORED") || at_word(p, "VIRTUAL") {
        p.bump();
    }
}

/// `FOREIGN_KEY_CLAUSE`'s children: `'REFERENCES' QUALIFIED_NAME { NAME_REF } COLUMN_LIST?
/// ('MATCH' name)? REFERENTIAL_ACTION* DEFERRABLE?` (SQLite's `refargs`; `MATCH` takes `FULL`,
/// `PARTIAL` or `SIMPLE`, and `ON INSERT` is an error: fail closed).
fn foreign_key_clause(p: &mut Parser<'_>) {
    p.expect_kw(kw::REFERENCES);
    if nth_is_nm(p, 0) {
        let q = p.start();
        nm_node(p, K::NAME_REF);
        q.complete(p, K::QUALIFIED_NAME);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if p.at(K::L_PAREN) {
        name_list(p, K::COLUMN_LIST, K::NAME_REF);
    }
    loop {
        if p.at_kw(kw::MATCH) {
            p.bump();
            if at_word(p, "FULL") || at_word(p, "PARTIAL") || at_word(p, "SIMPLE") {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
        } else if p.at_kw(kw::ON) && (p.nth_at_kw(1, kw::DELETE) || p.nth_at_kw(1, kw::UPDATE)) {
            referential_action(p);
        } else {
            break;
        }
    }
    if p.at_kw(kw::DEFERRABLE) || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::DEFERRABLE)) {
        let d = p.start();
        p.eat_kw(kw::NOT);
        p.bump(); // DEFERRABLE
        if p.at_kw(kw::INITIALLY) {
            p.bump();
            if p.at_kw(kw::DEFERRED) || p.at_kw(kw::IMMEDIATE) {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
        }
        d.complete(p, K::DEFERRABLE);
    }
}

/// `REFERENTIAL_ACTION { 'ON' ('DELETE' | 'UPDATE') ('CASCADE' | 'RESTRICT' | 'NO' 'ACTION' |
/// 'SET' ('NULL' | 'DEFAULT')) }`.
fn referential_action(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ON
    p.bump(); // DELETE | UPDATE
    if p.at_kw(kw::CASCADE) || p.at_kw(kw::RESTRICT) {
        p.bump();
    } else if p.at_kw(kw::NO) {
        p.bump();
        p.expect_kw(kw::ACTION);
    } else if p.at_kw(kw::SET) {
        p.bump();
        if p.at_kw(kw::NULL) || p.at_kw(kw::DEFAULT) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::REFERENTIAL_ACTION);
}

/// `TABLE_CONSTRAINT { ('CONSTRAINT' NAME)? TableConstraintKind }`: `PRIMARY KEY (…)`,
/// `UNIQUE (…)` (each with a conflict clause), `CHECK (…)`, `FOREIGN KEY (…) REFERENCES …`.
fn table_constraint(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::CONSTRAINT) {
        p.bump();
        expect_nm(p, K::NAME);
    }
    if p.at_kw(kw::PRIMARY) {
        let k = p.start();
        p.bump();
        p.expect_kw(kw::KEY);
        index_columns(p);
        opt_conflict_clause(p);
        k.complete(p, K::TABLE_PRIMARY_KEY);
    } else if p.at_kw(kw::UNIQUE) {
        let k = p.start();
        p.bump();
        index_columns(p);
        opt_conflict_clause(p);
        k.complete(p, K::TABLE_UNIQUE);
    } else if p.at_kw(kw::CHECK) {
        let k = p.start();
        let c = p.start();
        check(p);
        c.complete(p, K::CHECK_CONSTRAINT);
        k.complete(p, K::TABLE_CHECK);
    } else if p.at_kw(kw::FOREIGN) {
        let k = p.start();
        p.bump();
        p.expect_kw(kw::KEY);
        if p.at(K::L_PAREN) {
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        } else {
            p.error(E::UnexpectedToken);
        }
        let f = p.start();
        foreign_key_clause(p);
        f.complete(p, K::FOREIGN_KEY_CLAUSE);
        k.complete(p, K::TABLE_FOREIGN_KEY);
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::TABLE_CONSTRAINT);
}

/// `INDEX_COLUMN_LIST { '(' INDEX_COLUMN (',' INDEX_COLUMN)* ')' }`, each `INDEX_COLUMN { Expr
/// ('ASC' | 'DESC')? ('NULLS' ('FIRST' | 'LAST'))? }` (SQLite's `sortlist`), one nesting level.
fn index_columns(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let c = p.start();
            expr_or_missing(p);
            if p.at_kw(kw::ASC) || p.at_kw(kw::DESC) {
                p.bump();
            }
            if p.at_kw(kw::NULLS) {
                p.bump();
                if p.at_kw(kw::FIRST) || p.at_kw(kw::LAST) {
                    p.bump();
                } else {
                    p.expect_kw(kw::LAST);
                }
            }
            c.complete(p, K::INDEX_COLUMN);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::INDEX_COLUMN_LIST);
}

/// `TABLE_OPTIONS { TABLE_OPTION (',' TABLE_OPTION)* }`, each `TABLE_OPTION { 'WITHOUT' 'ROWID'
/// | 'STRICT' }` (any other option is an error).
fn table_options(p: &mut Parser<'_>) {
    let m = p.start();
    loop {
        let o = p.start();
        if at_word(p, "WITHOUT") {
            p.bump();
            if at_word(p, "ROWID") {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
        } else if at_word(p, "STRICT") {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        o.complete(p, K::TABLE_OPTION);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::TABLE_OPTIONS);
}

/// `CREATE … VIEW [IF NOT EXISTS] name [(names)] AS select`.
fn create_view(p: &mut Parser<'_>) {
    p.bump(); // VIEW
    opt_if_not_exists(p);
    object_name(p);
    if p.at(K::L_PAREN) {
        name_list(p, K::COLUMN_ALIAS_LIST, K::NAME);
    }
    if p.expect_kw(kw::AS) {
        select_stmt_node(p);
    }
}

/// `CREATE [UNIQUE] INDEX [IF NOT EXISTS] name ON table (columns) [WHERE expr]` (the index
/// name is one name here: a schema-qualified index name is an error, fail closed; the table is
/// never qualified).
fn create_index(p: &mut Parser<'_>) {
    p.eat_kw(kw::UNIQUE);
    p.expect_kw(kw::INDEX);
    opt_if_not_exists(p);
    if nth_is_nm(p, 0) && !p.at_kw(kw::ON) {
        nm_node(p, K::NAME);
        if p.at(K::DOT) {
            p.err_and_bump(E::UnsupportedFeature);
            if nth_is_nm(p, 0) {
                nm_node(p, K::NAME);
            }
        }
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if p.expect_kw(kw::ON) {
        if nth_is_nm(p, 0) {
            let q = p.start();
            nm_node(p, K::NAME_REF);
            q.complete(p, K::QUALIFIED_NAME);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    }
    index_columns(p);
    if p.at_kw(kw::WHERE) {
        expr_clause(p, K::WHERE_CLAUSE);
    }
}

/// `CREATE … TRIGGER [IF NOT EXISTS] name [BEFORE | AFTER | INSTEAD OF] (DELETE | INSERT |
/// UPDATE [OF cols]) ON table [FOR EACH ROW] [WHEN expr] TRIGGER_ACTION { TRIGGER_BODY }`.
fn create_trigger(p: &mut Parser<'_>) {
    p.bump(); // TRIGGER
    opt_if_not_exists(p);
    object_name(p);
    if p.at_kw(kw::BEFORE) || p.at_kw(kw::AFTER) || p.at_kw(kw::INSTEAD) {
        let m = p.start();
        if p.eat_kw(kw::INSTEAD) {
            p.expect_kw(kw::OF);
        } else {
            p.bump();
        }
        m.complete(p, K::TRIGGER_TIMING);
    }
    let e = p.start();
    if p.at_kw(kw::DELETE) || p.at_kw(kw::INSERT) {
        p.bump();
    } else if p.at_kw(kw::UPDATE) {
        p.bump();
        if p.at_kw(kw::OF) {
            p.bump();
            loop {
                expect_nm(p, K::NAME_REF);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
    } else {
        p.error(E::UnexpectedToken);
    }
    e.complete(p, K::TRIGGER_EVENT);
    if p.expect_kw(kw::ON) {
        object_name(p);
    }
    if p.at_kw(kw::FOR) {
        p.bump();
        if p.expect_kw(kw::EACH) {
            p.expect_kw(kw::ROW);
        }
    }
    if p.at_kw(kw::WHEN) {
        p.bump();
        expr_or_missing(p);
    }
    let a = p.start();
    trigger_body(p);
    a.complete(p, K::TRIGGER_ACTION);
}

/// `TRIGGER_BODY { 'BEGIN' (Stmt ';')+ 'END' }`: each statement (`INSERT`, `REPLACE`,
/// `UPDATE`, `DELETE`, `SELECT`, `VALUES`; trigger-program rules) is a child statement node
/// with its `;` after it.
fn trigger_body(p: &mut Parser<'_>) {
    let m = p.start();
    if !p.expect_kw(kw::BEGIN) {
        m.complete(p, K::TRIGGER_BODY);
        return;
    }
    let mut count = 0usize;
    loop {
        if p.at_kw(kw::END) || p.at_eof() {
            break;
        }
        trigger_statement(p);
        count += 1;
        if !p.expect(K::SEMICOLON, E::UnexpectedToken) {
            // Leftovers up to the next `;` (never past it).
            if !p.at_eof() && !p.at_kw(kw::END) {
                let x = p.start();
                while !matches!(p.current(), K::EOF | K::SEMICOLON) {
                    p.bump();
                }
                x.complete(p, K::ERROR);
                p.eat(K::SEMICOLON);
            } else {
                break;
            }
        }
    }
    if count == 0 {
        p.error(E::ExpectedKeyword);
    }
    if !p.eat_kw(kw::END) {
        p.error(E::MissingEnd);
    }
    m.complete(p, K::TRIGGER_BODY);
}

/// One trigger-program statement as its statement node.
fn trigger_statement(p: &mut Parser<'_>) {
    let m = p.start();
    let kind = if p.at_kw(kw::INSERT) || p.at_kw(kw::REPLACE) {
        insert_rest(p, true).node_kind()
    } else if p.at_kw(kw::UPDATE) {
        update_rest(p, true);
        K::UPDATE_STMT
    } else if p.at_kw(kw::DELETE) {
        delete_rest(p, true);
        K::DELETE_STMT
    } else if p.at_kw(kw::SELECT) || p.at_kw(kw::VALUES) {
        query_and_tail(p);
        K::SELECT_STMT
    } else {
        // Nothing else belongs in a trigger program (`WITH` included).
        p.error(E::UnexpectedToken);
        while !matches!(p.current(), K::EOF | K::SEMICOLON) {
            p.bump();
        }
        K::ERROR
    };
    m.complete(p, kind);
}

/// `CREATE VIRTUAL TABLE [IF NOT EXISTS] name USING module [MODULE_ARG_LIST]`.
fn create_virtual_table(p: &mut Parser<'_>) {
    p.bump(); // VIRTUAL
    p.expect_kw(kw::TABLE);
    opt_if_not_exists(p);
    object_name(p);
    if p.expect_kw(kw::USING) {
        expect_nm(p, K::NAME);
    }
    if p.at(K::L_PAREN) {
        module_args(p);
    }
}

/// `MODULE_ARG_LIST { '(' MODULE_ARG? (',' MODULE_ARG?)* ')' }`: opaque arguments, each a run
/// of tokens (words as `IDENT`) with balanced parentheses, split at the commas outside them. No
/// recursion: a counter tracks the parentheses.
fn module_args(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // (
    loop {
        let mut depth = 0u32;
        let a = p.start();
        let mut any = false;
        loop {
            match p.current() {
                K::EOF | K::SEMICOLON => break,
                K::COMMA | K::R_PAREN if depth == 0 => break,
                K::L_PAREN => depth += 1,
                K::R_PAREN => depth -= 1,
                _ => {}
            }
            if p.current() == K::WORD {
                p.bump_remap(K::IDENT);
            } else {
                p.bump();
            }
            any = true;
        }
        if any {
            a.complete(p, K::MODULE_ARG);
        } else {
            a.abandon(p);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
    if !p.eat(K::R_PAREN) {
        p.error(E::MissingRParen);
    }
    m.complete(p, K::MODULE_ARG_LIST);
}

/// The `ALTER TABLE` row: `ALTER TABLE [schema.]t` then one action: `RENAME TO name`, `RENAME
/// [COLUMN] old TO new`, `ADD [COLUMN] column-def`, `DROP [COLUMN] name`.
pub(crate) fn alter_table_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // ALTER
    p.bump(); // TABLE
    expect_qualified_nm(p);
    let m = p.start();
    if p.at_kw(kw::RENAME) && p.nth_at_kw(1, kw::TO) {
        p.bump();
        p.bump();
        if nth_is_nm(p, 0) {
            let q = p.start();
            nm_node(p, K::NAME_REF);
            q.complete(p, K::QUALIFIED_NAME);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        m.complete(p, K::RENAME_TABLE);
    } else if p.at_kw(kw::RENAME) {
        p.bump();
        // Fix round 1: `COLUMN` is always the keyword here (the server's parser shifts it).
        p.eat_kw(kw::COLUMN);
        expect_nm(p, K::NAME_REF);
        if p.expect_kw(kw::TO) {
            expect_nm(p, K::NAME);
        }
        m.complete(p, K::RENAME_COLUMN);
    } else if p.at_kw(kw::ADD) {
        p.bump();
        // Fix round 1: `COLUMN` is always the keyword here (the server's parser shifts it).
        p.eat_kw(kw::COLUMN);
        if nth_is_nm(p, 0) && !p.at_kw(kw::CONSTRAINT) {
            column_def(p);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        m.complete(p, K::ADD_COLUMN);
    } else if p.at_kw(kw::DROP) {
        p.bump();
        // Fix round 1: `COLUMN` is always the keyword here (the server's parser shifts it).
        p.eat_kw(kw::COLUMN);
        expect_nm(p, K::NAME_REF);
        m.complete(p, K::DROP_COLUMN);
    } else {
        p.error(E::UnexpectedToken);
        m.abandon(p);
    }
    finish_statement(p);
    StmtKind::AlterTable
}

/// The `DROP` row: `DROP TABLE|VIEW|INDEX|TRIGGER [IF EXISTS] [schema.]name` (`OBJECT_KIND`
/// holds the object word as `IDENT`, as `core.ungram`'s rule reads it).
pub(crate) fn drop_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // DROP
    let object =
        p.at_kw(kw::TABLE) || p.at_kw(kw::VIEW) || p.at_kw(kw::INDEX) || p.at_kw(kw::TRIGGER);
    if object {
        let k = p.start();
        p.bump_remap(K::IDENT);
        k.complete(p, K::OBJECT_KIND);
        opt_if_exists(p);
        let t = p.start();
        object_name(p);
        t.complete(p, K::DROP_TARGET);
    } else {
        p.error(E::UnexpectedToken);
    }
    finish_statement(p);
    StmtKind::Drop
}
