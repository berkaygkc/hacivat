//! MySQL/MariaDB DDL (M5 Task 16; SQL-PARSE-02 MySQL, P3), as the MySQL 8.0/8.4 Reference
//! Manual and the MariaDB Knowledge Base describe it (Inferred; Task 20's differential checks):
//!
//! - every `CREATE` row: `TABLE` (column definitions with their own data-type rule, column
//!   attributes, table constraints with index options, table options, `PARTITION BY …` as one
//!   opaque clause, `LIKE t`, `[IGNORE | REPLACE] [AS] query`), `VIEW` (`ALGORITHM`, `DEFINER`,
//!   `SQL SECURITY`, `WITH CHECK OPTION`), `INDEX`, `DATABASE|SCHEMA`, `PROCEDURE`, `FUNCTION`,
//!   `TRIGGER` and `EVENT` (their bodies a statement node: `compound`), `USER` and `ROLE` (the
//!   secrets in `SECRET_VALUE` nodes), MariaDB's `OR REPLACE` objects;
//! - `ALTER TABLE` (the common subcommands; anything else an `UNKNOWN_ALTER_ACTION`), `DROP`,
//!   `TRUNCATE`.
//!
//! Every construct the rules do not read is an error (Tolerant repairs, Strict rejects: fail
//! closed).

use sql_dialect::kw;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::compound::{routine_body, sp_body_statement};
use super::select::{charset_clause, select_stmt_node};
use super::{
    at_word, expect_name, expect_qualified_name, is_mariadb, name, name_list_in_parens,
    nth_name_ok, nth_reserved, nth_word, oracle_mode_unsupported, qualified_name,
};
use crate::ParseErrorCode as E;
use crate::grammar::core::{
    at_op, expect_r_paren, finish_statement, missing_expr, name_node, nth_is_name, stops_name,
};
use crate::parser::{Parser, StoredProgram};

// ---------------------------------------------------------------- CREATE

/// Every `CREATE` row: the prefix (`OR REPLACE`, `TEMPORARY`, `ALGORITHM = …`, `DEFINER = …`,
/// `SQL SECURITY …`, `UNIQUE|FULLTEXT|SPATIAL`, `AGGREGATE`), then the object; answers the
/// object's kind.
pub(crate) fn create_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // CREATE
    let or_replace = if p.at_kw(kw::OR) && p.nth_at_kw(1, kw::REPLACE) {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::OR_REPLACE);
        true
    } else {
        false
    };
    // The prefixes a view, a routine, a trigger and an event take, in the server's order.
    let mut view_only = false;
    if at_word(p, "ALGORITHM") {
        view_only = true;
        view_algorithm(p);
    }
    let definer = p.at_kw(kw::DEFINER);
    if definer {
        definer_clause(p);
    }
    if p.at_kw(kw::SQL) && p.nth_at_kw(1, kw::SECURITY) {
        view_only = true;
        sql_security(p);
    }
    let temporary = p.at_kw(kw::TEMPORARY);
    if temporary {
        p.bump();
    }
    let kind = if p.at_kw(kw::VIEW) {
        create_view(p);
        StmtKind::CreateView
    } else if view_only {
        p.error(E::UnexpectedToken);
        StmtKind::Unknown
    } else if p.at_kw(kw::TABLE) && !definer {
        create_table(p)
    } else if temporary && !p.at_kw(kw::SEQUENCE) {
        p.error(E::UnexpectedToken);
        StmtKind::Unknown
    } else if p.at_kw(kw::SPATIAL) && nth_word(p, 1, "REFERENCE") {
        // ## m5-t16c (the Task 35 carry): MySQL 8's `CREATE [OR REPLACE] SPATIAL REFERENCE SYSTEM
        // [IF NOT EXISTS] srid attribute …` is a statement of its own, never `CREATE SPATIAL
        // INDEX`: no statement kind models it (a server-wide catalog object), so it is one
        // not-modelled statement (a note at its head, `UNKNOWN_STMT`; Strict fails closed), not a
        // run of syntax errors.
        p.error(E::NotModelled);
        StmtKind::Unknown
    } else if (p.at_kw(kw::INDEX)
        || p.at_kw(kw::UNIQUE)
        || p.at_kw(kw::FULLTEXT)
        || p.at_kw(kw::SPATIAL))
        && !definer
    {
        create_index(p);
        StmtKind::CreateIndex
    } else if (p.at_kw(kw::DATABASE) || p.at_kw(kw::SCHEMA)) && !definer {
        create_database(p);
        StmtKind::CreateSchema
    } else if p.at_kw(kw::PROCEDURE) {
        create_procedure(p);
        StmtKind::CreateProcedure
    } else if p.at_kw(kw::FUNCTION) || p.at_kw(kw::AGGREGATE) {
        create_function(p, definer);
        StmtKind::CreateFunction
    } else if p.at_kw(kw::TRIGGER) {
        create_trigger(p);
        StmtKind::CreateTrigger
    } else if p.at_kw(kw::EVENT) {
        create_event(p);
        StmtKind::CreateEvent
    } else if p.at_kw(kw::USER) && !definer {
        create_user(p);
        StmtKind::CreateUser
    } else if p.at_kw(kw::ROLE) && !definer {
        create_role(p);
        StmtKind::CreateRole
    } else if p.at_kw(kw::SEQUENCE) && !definer {
        create_sequence(p);
        StmtKind::CreateSequence
    } else {
        // `CREATE SEQUENCE` (MariaDB), `CREATE TABLESPACE`, `CREATE SERVER`, … are not read here.
        p.error(E::NotModelled);
        StmtKind::Unknown
    };
    // MySQL has `OR REPLACE` for views only; MariaDB for every object here but a role's
    // `IF NOT EXISTS` combination (checked by the server).
    if or_replace && !is_mariadb(p) && kind != StmtKind::CreateView {
        p.error(E::UnsupportedFeature);
    }
    if kind == StmtKind::Unknown {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    finish_statement(p);
    kind
}

/// `VIEW_ALGORITHM { 'ALGORITHM' '=' ('UNDEFINED' | 'MERGE' | 'TEMPTABLE') }`.
fn view_algorithm(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ALGORITHM
    expect_eq(p);
    if at_word(p, "UNDEFINED") || at_word(p, "MERGE") || at_word(p, "TEMPTABLE") {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::VIEW_ALGORITHM);
}

/// `=` (required).
fn expect_eq(p: &mut Parser<'_>) {
    if at_op(p, "=") {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// An optional `=`.
fn opt_eq(p: &mut Parser<'_>) {
    if at_op(p, "=") {
        p.bump();
    }
}

/// `DEFINER_CLAUSE { 'DEFINER' '=' USER_NAME }`.
pub(crate) fn definer_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // DEFINER
    expect_eq(p);
    user_name(p);
    m.complete(p, K::DEFINER_CLAUSE);
}

/// `SQL_SECURITY { 'SQL' 'SECURITY' ('DEFINER' | 'INVOKER') }`.
fn sql_security(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // SQL
    p.bump(); // SECURITY
    if p.at_kw(kw::DEFINER) || p.at_kw(kw::INVOKER) {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::SQL_SECURITY);
}

/// `IF_NOT_EXISTS { 'IF' 'NOT' 'EXISTS' }` when `IF NOT` is here.
fn opt_if_not_exists(p: &mut Parser<'_>) {
    if p.at_kw(kw::IF) && p.nth_at_kw(1, kw::NOT) {
        let m = p.start();
        p.bump();
        p.bump();
        p.expect_kw(kw::EXISTS);
        m.complete(p, K::IF_NOT_EXISTS);
    }
}

/// `IF_EXISTS { 'IF' 'EXISTS' }` when `IF EXISTS` is here.
fn opt_if_exists(p: &mut Parser<'_>) {
    if p.at_kw(kw::IF) && p.nth_at_kw(1, kw::EXISTS) {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::IF_EXISTS);
    }
}

/// An object's `[db.]name` (at most `max` parts), or an empty `QUALIFIED_NAME` placeholder with
/// `ExpectedIdentifier` (the positional readers, `CreateTriggerStmt::table`, never shift;
/// Strict rejects it).
fn object_name(p: &mut Parser<'_>, max: usize) {
    if expect_qualified_name(p, max).is_none() {
        let m = p.start();
        m.complete(p, K::QUALIFIED_NAME);
    }
}

// ---------------------------------------------------------------- accounts

/// `USER_NAME`: `user`, `'user'@'host'`, `` `u`@`h` ``, `user@host` (`@host` lexes as a user
/// variable), `CURRENT_USER[()]`.
pub(crate) fn user_name(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    if p.at_kw(kw::CURRENT_USER) {
        p.bump();
        if p.at(K::L_PAREN) && p.nth(1) == K::R_PAREN {
            p.bump();
            p.bump();
        }
        m.complete(p, K::USER_NAME);
        return true;
    }
    match p.current() {
        K::STRING | K::QUOTED_IDENT => p.bump(),
        K::WORD if !nth_reserved(p, 0) => p.bump_remap(K::IDENT),
        _ => {
            p.error(E::ExpectedIdentifier);
            m.complete(p, K::USER_NAME);
            return false;
        }
    }
    if at_op(p, "@") {
        p.bump();
        match p.current() {
            K::STRING | K::QUOTED_IDENT => p.bump(),
            K::WORD => p.bump_remap(K::IDENT),
            _ => p.error(E::ExpectedIdentifier),
        }
    } else if p.at(K::USER_VAR) {
        p.bump();
    }
    m.complete(p, K::USER_NAME);
    true
}

/// `SECRET_VALUE { 'string' | ('PASSWORD' | 'OLD_PASSWORD') '(' 'string' ')' }`: a password, an
/// authentication string or a hash (what history redaction must mask).
pub(crate) fn secret_value(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at(K::STRING) {
        p.bump();
    } else if (p.at_kw(kw::PASSWORD) || at_word(p, "OLD_PASSWORD")) && p.nth(1) == K::L_PAREN {
        // ## m5-t20-fr2: MySQL 8 removed the `PASSWORD()` function (`SET PASSWORD … =
        // PASSWORD('x')` answers 1064 on 8.0 and 8.4 in Task 20's differential); MariaDB's.
        super::only_on(p, true);
        p.bump();
        p.bump(); // (
        p.expect(K::STRING, E::UnexpectedToken);
        expect_r_paren(p);
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::SECRET_VALUE);
}

/// `AUTH_OPTION` at `IDENTIFIED` or `DISCARD OLD PASSWORD`: `IDENTIFIED BY 'pw' | BY RANDOM
/// PASSWORD | BY PASSWORD 'hash'`, `IDENTIFIED WITH|VIA plugin [BY 'pw' | AS 'hash' | USING
/// 'auth' | BY RANDOM PASSWORD]`; then (`alter`) `REPLACE 'current'`, `RETAIN CURRENT PASSWORD`.
pub(crate) fn auth_option(p: &mut Parser<'_>, alter: bool) {
    let m = p.start();
    if p.at_kw(kw::DISCARD) {
        p.bump();
        p.expect_kw(kw::OLD);
        p.expect_kw(kw::PASSWORD);
        m.complete(p, K::AUTH_OPTION);
        return;
    }
    p.bump(); // IDENTIFIED
    if p.at_kw(kw::WITH) || at_word(p, "VIA") {
        if at_word(p, "VIA") && !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        p.bump();
        plugin_name(p);
        if p.at_kw(kw::BY) {
            // ## m5-t20-fr2: `IDENTIFIED WITH plugin BY 'pw'` is MySQL's (1064 on MariaDB 10.6,
            // 10.11 and 11.4; MariaDB takes `USING|AS`).
            super::only_on(p, false);
            p.bump();
            by_value(p);
        } else if p.at_kw(kw::AS) || p.at_kw(kw::USING) {
            p.bump();
            secret_value(p);
        }
        if at_word(p, "OR") && is_mariadb(p) {
            // MariaDB's `VIA a OR b`: not read (fail closed).
            p.error(E::NotModelled);
        }
    } else if p.expect_kw(kw::BY) {
        by_value(p);
    }
    // ## m5-t20-fr2: `REPLACE 'current'` and `RETAIN CURRENT PASSWORD` are MySQL's (1064 on
    // MariaDB 10.6, 10.11 and 11.4).
    if alter && p.at_kw(kw::REPLACE) {
        super::only_on(p, false);
        p.bump();
        secret_value(p);
    }
    if alter && at_word(p, "RETAIN") {
        super::only_on(p, false);
        p.bump();
        p.expect_kw(kw::CURRENT);
        p.expect_kw(kw::PASSWORD);
    }
    m.complete(p, K::AUTH_OPTION);
}

/// After `BY`: `'pw'`, `RANDOM PASSWORD` (MySQL 8.0.18), MariaDB's `PASSWORD 'hash'`.
fn by_value(p: &mut Parser<'_>) {
    // ## m5-t20-fr2 (Task 20's differential, 1064 on the other product's lines): `RANDOM
    // PASSWORD` is MySQL's, `PASSWORD 'hash'` (removed in MySQL 8) MariaDB's.
    if at_word(p, "RANDOM") {
        super::only_on(p, false);
        p.bump();
        p.expect_kw(kw::PASSWORD);
    } else if p.at_kw(kw::PASSWORD) && p.nth(1) == K::STRING {
        super::only_on(p, true);
        p.bump();
        secret_value(p);
    } else if p.at_kw(kw::PASSWORD) && p.nth(1) == K::L_PAREN {
        // ## m5-t16-fr1: `IDENTIFIED BY PASSWORD('pw')` is no syntax (a hash follows `BY
        // PASSWORD`); the secret stays marked.
        p.error(E::UnexpectedToken);
        secret_value(p);
    } else {
        secret_value(p);
    }
}

/// An authentication plugin's name (`NAME`): a word or a quoted name or string.
fn plugin_name(p: &mut Parser<'_>) {
    match p.current() {
        K::WORD | K::QUOTED_IDENT => {
            name_node(p, K::NAME, false);
        }
        K::STRING => {
            let m = p.start();
            p.err_and_bump(E::UnsupportedFeature);
            m.complete(p, K::NAME);
        }
        _ => p.error(E::ExpectedIdentifier),
    }
}

/// `USER_SPEC { USER_NAME AUTH_OPTION? }`.
pub(crate) fn user_spec(p: &mut Parser<'_>, alter: bool) {
    let m = p.start();
    user_name(p);
    if p.at_kw(kw::IDENTIFIED) || (alter && p.at_kw(kw::DISCARD)) {
        auth_option(p, alter);
    }
    m.complete(p, K::USER_SPEC);
}

/// `CREATE [OR REPLACE] USER [IF NOT EXISTS] USER_SPEC, … USER_OPTION*`.
fn create_user(p: &mut Parser<'_>) {
    p.bump(); // USER
    opt_if_not_exists(p);
    loop {
        user_spec(p, false);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    user_options(p);
}

/// The account options (`USER_OPTION`s) of `CREATE USER` / `ALTER USER`.
pub(crate) fn user_options(p: &mut Parser<'_>) {
    loop {
        let m = p.start();
        // ## m5-t20-fr2: `DEFAULT ROLE`, `FAILED_LOGIN_ATTEMPTS`, `PASSWORD_LOCK_TIME`, `COMMENT`
        // and `ATTRIBUTE` account options are MySQL's (1064 on MariaDB 10.6, 10.11 and 11.4).
        if (p.at_kw(kw::DEFAULT) && p.nth_at_kw(1, kw::ROLE))
            || ["FAILED_LOGIN_ATTEMPTS", "PASSWORD_LOCK_TIME", "ATTRIBUTE"]
                .iter()
                .any(|w| at_word(p, w))
            || p.at_kw(kw::COMMENT)
        {
            super::only_on(p, false);
        }
        if p.at_kw(kw::DEFAULT) && p.nth_at_kw(1, kw::ROLE) {
            p.bump();
            p.bump();
            loop {
                user_name(p);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        } else if p.at_kw(kw::REQUIRE) {
            p.bump();
            if at_word(p, "NONE") {
                p.bump();
            } else {
                let mut any = false;
                loop {
                    if !tls_option(p) {
                        break;
                    }
                    any = true;
                    p.eat_kw(kw::AND);
                }
                if !any {
                    p.error(E::UnexpectedToken);
                }
            }
        } else if p.at_kw(kw::WITH) {
            p.bump();
            let mut any = false;
            while resource_option(p) {
                any = true;
            }
            if !any {
                p.error(E::UnexpectedToken);
            }
        } else if p.at_kw(kw::PASSWORD) {
            p.bump();
            password_option(p);
        } else if at_word(p, "FAILED_LOGIN_ATTEMPTS") {
            p.bump();
            p.expect(K::NUMBER, E::UnexpectedToken);
        } else if at_word(p, "PASSWORD_LOCK_TIME") {
            p.bump();
            if at_word(p, "UNBOUNDED") {
                p.bump();
            } else {
                p.expect(K::NUMBER, E::UnexpectedToken);
            }
        } else if at_word(p, "ACCOUNT") {
            p.bump();
            if p.at_kw(kw::LOCK) || p.at_kw(kw::UNLOCK) {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
        } else if p.at_kw(kw::COMMENT) || at_word(p, "ATTRIBUTE") {
            p.bump();
            p.expect(K::STRING, E::UnexpectedToken);
        } else {
            m.abandon(p);
            return;
        }
        m.complete(p, K::USER_OPTION);
    }
}

/// `PASSWORD EXPIRE …`, `PASSWORD HISTORY …`, `PASSWORD REUSE INTERVAL …`, `PASSWORD REQUIRE
/// CURRENT …`, after `PASSWORD`.
fn password_option(p: &mut Parser<'_>) {
    if at_word(p, "EXPIRE") {
        p.bump();
        if p.at_kw(kw::DEFAULT) || at_word(p, "NEVER") {
            p.bump();
        } else if p.at_kw(kw::INTERVAL) {
            p.bump();
            p.expect(K::NUMBER, E::UnexpectedToken);
            p.expect_kw(kw::DAY);
        }
    } else if at_word(p, "HISTORY") {
        p.bump();
        if p.at_kw(kw::DEFAULT) {
            p.bump();
        } else {
            p.expect(K::NUMBER, E::UnexpectedToken);
        }
    } else if at_word(p, "REUSE") {
        p.bump();
        p.expect_kw(kw::INTERVAL);
        if p.at_kw(kw::DEFAULT) {
            p.bump();
        } else {
            p.expect(K::NUMBER, E::UnexpectedToken);
            p.expect_kw(kw::DAY);
        }
    } else if p.at_kw(kw::REQUIRE) {
        p.bump();
        p.expect_kw(kw::CURRENT);
        if p.at_kw(kw::DEFAULT) || at_word(p, "OPTIONAL") {
            p.bump();
        }
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// `TLS_OPTION { 'SSL' | 'X509' | ('ISSUER' | 'SUBJECT' | 'CIPHER') 'string' }`, if one is here.
fn tls_option(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    if at_word(p, "SSL") || at_word(p, "X509") {
        p.bump();
    } else if at_word(p, "ISSUER") || at_word(p, "SUBJECT") || at_word(p, "CIPHER") {
        p.bump();
        p.expect(K::STRING, E::UnexpectedToken);
    } else {
        m.abandon(p);
        return false;
    }
    m.complete(p, K::TLS_OPTION);
    true
}

/// `RESOURCE_OPTION { name 'number' }`, if one is here.
fn resource_option(p: &mut Parser<'_>) -> bool {
    const NAMES: &[&str] = &[
        "MAX_QUERIES_PER_HOUR",
        "MAX_UPDATES_PER_HOUR",
        "MAX_CONNECTIONS_PER_HOUR",
        "MAX_USER_CONNECTIONS",
        "MAX_STATEMENT_TIME",
    ];
    if !NAMES.iter().any(|w| at_word(p, w)) {
        return false;
    }
    if at_word(p, "MAX_STATEMENT_TIME") && !is_mariadb(p) {
        p.error(E::UnsupportedFeature);
    }
    let m = p.start();
    p.bump();
    p.expect(K::NUMBER, E::UnexpectedToken);
    m.complete(p, K::RESOURCE_OPTION);
    true
}

/// `CREATE [OR REPLACE] ROLE [IF NOT EXISTS] role, … [WITH ADMIN account]`.
fn create_role(p: &mut Parser<'_>) {
    p.bump(); // ROLE
    opt_if_not_exists(p);
    let mut roles = 0;
    let mut host = false;
    loop {
        // A role with a host part (`'w'@'%'`: an `@` operator or a `@host` variable token).
        host |= p.nth(1) == K::USER_VAR || (p.nth(1) == K::OP && p.nth_text(1) == "@");
        user_name(p);
        roles += 1;
        if !p.at(K::COMMA) {
            break;
        }
        p.bump();
    }
    // ## m5-t20-fr2: `CREATE ROLE r, 'w'@'%'` answers 1064 on MariaDB 10.6, 10.11 and 11.4.
    // ## m5-t16c: but `CREATE ROLE IF NOT EXISTS reader, writer` reads there (Task 20's
    // differential, CI run 46968950308): MariaDB's role list takes plain names only.
    if is_mariadb(p) && roles > 1 && host {
        p.error(E::UnsupportedFeature);
    }
    if p.at_kw(kw::WITH) && p.nth_at_kw(1, kw::ADMIN) {
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        p.bump();
        p.bump();
        if p.at_kw(kw::CURRENT_ROLE) {
            let m = p.start();
            p.bump_remap(K::IDENT);
            m.complete(p, K::USER_NAME);
        } else {
            user_name(p);
        }
    }
}

// ---------------------------------------------------------------- CREATE TABLE

/// `CREATE [OR REPLACE] [TEMPORARY] TABLE [IF NOT EXISTS] name …`: `LIKE t`, `(LIKE t)`, or
/// `[(elements)] [table options] [PARTITION BY …] [[IGNORE | REPLACE] [AS] query]`; answers
/// `CreateTable` or `CreateTableAs` (a query is a `CREATE_TABLE_AS`).
fn create_table(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // TABLE
    opt_if_not_exists(p);
    object_name(p, 2);
    if p.at_kw(kw::LIKE) {
        like_table(p);
        return StmtKind::CreateTable;
    }
    if p.at(K::L_PAREN) && p.nth_at_kw(1, kw::LIKE) {
        let m = p.start();
        p.bump(); // (
        like_table(p);
        expect_r_paren(p);
        m.complete(p, K::TABLE_ELEMENT_LIST);
        return StmtKind::CreateTable;
    }
    let elements = p.at(K::L_PAREN) && !query_in_parens(p);
    if elements {
        table_elements(p);
    }
    table_options(p);
    if p.at_kw(kw::IGNORE) || p.at_kw(kw::REPLACE) || p.at_kw(kw::AS) || starts_query(p) {
        let m = p.start();
        if p.at_kw(kw::IGNORE) || p.at_kw(kw::REPLACE) {
            p.bump();
        }
        p.eat_kw(kw::AS);
        if starts_query(p) {
            select_stmt_node(p);
        } else {
            p.error(E::ExpectedKeyword);
        }
        m.complete(p, K::CREATE_TABLE_AS);
        return StmtKind::CreateTableAs;
    }
    // ## m5-t16c: `CREATE TABLE t` alone is read by both servers (every line of Task 20's
    // differential answered a privilege error after the parse; "A table must have at least 1
    // column" comes later still), so it is no syntax error here.
    StmtKind::CreateTable
}

/// Whether a query starts here (`SELECT`, `WITH`, `VALUES`, `TABLE`, `(` before one).
fn starts_query(p: &Parser<'_>) -> bool {
    p.at_kw(kw::SELECT)
        || p.at_kw(kw::WITH)
        || p.at_kw(kw::VALUES)
        || p.at_kw(kw::TABLE)
        || query_in_parens(p)
}

/// Whether a `(` here opens a query (a run of `(` then a query keyword; bounded look ahead).
fn query_in_parens(p: &Parser<'_>) -> bool {
    let mut n = 0;
    while n < 32 && p.nth(n) == K::L_PAREN {
        n += 1;
    }
    n > 0
        && matches!(p.nth_kw(n), Some(k) if k == kw::SELECT || k == kw::WITH || k == kw::VALUES || k == kw::TABLE)
}

/// `LIKE_TABLE { 'LIKE' QUALIFIED_NAME }`.
fn like_table(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // LIKE
    object_name(p, 2);
    m.complete(p, K::LIKE_TABLE);
}

/// `TABLE_ELEMENT_LIST { '(' TABLE_ELEMENT (',' TABLE_ELEMENT)* ')' }`: column definitions and
/// table constraints in any order (MySQL's `table_element_list`).
fn table_elements(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            // A `TableElement` (a typed enum: the element's own node).
            if at_table_constraint(p) {
                table_constraint(p);
            } else if nth_is_name(p, 0) {
                column_def(p);
            } else {
                p.error(E::ExpectedIdentifier);
                break;
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::TABLE_ELEMENT_LIST);
}

/// Whether a table constraint starts here (every word that starts one is reserved, so a column
/// with such a name is quoted).
fn at_table_constraint(p: &Parser<'_>) -> bool {
    p.at_kw(kw::CONSTRAINT)
        || p.at_kw(kw::PRIMARY)
        || p.at_kw(kw::UNIQUE)
        || p.at_kw(kw::FOREIGN)
        || p.at_kw(kw::CHECK)
        || p.at_kw(kw::INDEX)
        || p.at_kw(kw::KEY)
        || p.at_kw(kw::FULLTEXT)
        || p.at_kw(kw::SPATIAL)
}

/// `COLUMN_DEF { NAME TYPE_REF COLUMN_CONSTRAINT* }`.
fn column_def(p: &mut Parser<'_>) {
    let m = p.start();
    name(p, K::NAME);
    data_type(p);
    column_attributes(p);
    m.complete(p, K::COLUMN_DEF);
}

/// The data-type names of a column, a routine parameter, a function's `RETURNS` and a stored
/// program's variable (the manual's "Data Types"; MariaDB's `INET4`, `INET6`, `UUID`, `VECTOR`).
const TYPE_NAMES: &[&str] = &[
    "BIT",
    "TINYINT",
    "SMALLINT",
    "MEDIUMINT",
    "MIDDLEINT",
    "INT",
    "INTEGER",
    "INT1",
    "INT2",
    "INT3",
    "INT4",
    "INT8",
    "BIGINT",
    "SERIAL",
    "BOOL",
    "BOOLEAN",
    "DECIMAL",
    "DEC",
    "NUMERIC",
    "FIXED",
    "FLOAT",
    "FLOAT4",
    "FLOAT8",
    "DOUBLE",
    "REAL",
    "DATE",
    "DATETIME",
    "TIMESTAMP",
    "TIME",
    "YEAR",
    "CHAR",
    "CHARACTER",
    "NCHAR",
    "VARCHAR",
    "VARCHARACTER",
    "NVARCHAR",
    "BINARY",
    "VARBINARY",
    "TINYBLOB",
    "BLOB",
    "MEDIUMBLOB",
    "LONGBLOB",
    "TINYTEXT",
    "TEXT",
    "MEDIUMTEXT",
    "LONGTEXT",
    "LONG",
    "ENUM",
    "SET",
    "JSON",
    "GEOMETRY",
    "POINT",
    "LINESTRING",
    "POLYGON",
    "MULTIPOINT",
    "MULTILINESTRING",
    "MULTIPOLYGON",
    "GEOMETRYCOLLECTION",
    "GEOMCOLLECTION",
    "NATIONAL",
];

/// MariaDB-only type names.
const MARIADB_TYPE_NAMES: &[&str] = &["INET4", "INET6", "UUID", "VECTOR"];

/// The integer types (display width, `UNSIGNED`, `ZEROFILL`).
const INTEGER_TYPES: &[&str] = &[
    "TINYINT",
    "SMALLINT",
    "MEDIUMINT",
    "MIDDLEINT",
    "INT",
    "INTEGER",
    "INT1",
    "INT2",
    "INT3",
    "INT4",
    "INT8",
    "BIGINT",
];

/// The other numeric types (`(M, D)`, `UNSIGNED`, `ZEROFILL`).
const DECIMAL_TYPES: &[&str] = &[
    "DECIMAL", "DEC", "NUMERIC", "FIXED", "FLOAT", "FLOAT4", "FLOAT8", "DOUBLE", "REAL",
];

/// The types whose length is required.
const VAR_TYPES: &[&str] = &["VARCHAR", "VARCHARACTER", "NVARCHAR", "VARBINARY"];

/// The character types (`CHARACTER SET`).
const CHAR_TYPES: &[&str] = &[
    "CHAR",
    "CHARACTER",
    "NCHAR",
    "VARCHAR",
    "VARCHARACTER",
    "NVARCHAR",
    "TINYTEXT",
    "TEXT",
    "MEDIUMTEXT",
    "LONGTEXT",
    "LONG",
    "ENUM",
    "SET",
    "NATIONAL",
];

fn listed(list: &[&str], w: &str) -> bool {
    list.iter().any(|x| x.eq_ignore_ascii_case(w))
}

/// A data type (MySQL's `type`, the column rule Task 15's `cast_type` is not): `TYPE_REF {
/// QUALIFIED_NAME 'ident'* TYPE_MODIFIERS? ('UNSIGNED' | 'SIGNED')? 'ZEROFILL'?
/// CHARACTER_SET_CLAUSE? }`, or the `DOUBLE PRECISION` / `[NATIONAL] CHAR|CHARACTER VARYING`
/// keywords. An unknown name is `UnsupportedFeature` (fail closed).
pub(crate) fn data_type(p: &mut Parser<'_>) {
    let m = p.start();
    let w = if p.at(K::WORD) {
        p.current_text().to_ascii_uppercase()
    } else {
        String::new()
    };
    let known = listed(TYPE_NAMES, &w) || (is_mariadb(p) && listed(MARIADB_TYPE_NAMES, &w));
    // The type's class, by its last name word.
    let mut class = w.clone();
    if w == "DOUBLE" && nth_word(p, 1, "PRECISION") {
        p.bump();
        p.bump();
    } else if (w == "CHAR" || w == "CHARACTER") && nth_word(p, 1, "VARYING") {
        p.bump();
        p.bump();
        class = "VARCHAR".into();
    } else if w == "NATIONAL"
        && (nth_word(p, 1, "CHAR") || nth_word(p, 1, "CHARACTER"))
        && nth_word(p, 2, "VARYING")
    {
        p.bump();
        p.bump();
        p.bump();
        class = "VARCHAR".into();
    } else if w == "NATIONAL" && (nth_word(p, 1, "CHAR") || nth_word(p, 1, "CHARACTER")) {
        p.bump();
        p.bump();
        class = "CHAR".into();
    } else if known {
        let q = p.start();
        name_node(p, K::NAME_REF, false);
        q.complete(p, K::QUALIFIED_NAME);
        // `NATIONAL VARCHAR`, `NCHAR VARYING`, `LONG VARCHAR|VARBINARY`.
        if (w == "NATIONAL" && (at_word(p, "VARCHAR") || at_word(p, "NCHAR")))
            || (w == "NCHAR" && at_word(p, "VARYING"))
            || (w == "LONG" && (at_word(p, "VARCHAR") || at_word(p, "VARBINARY")))
        {
            class = if at_word(p, "VARBINARY") {
                "LONGBLOB".into()
            } else if w == "LONG" {
                "LONG".into()
            } else {
                "VARCHAR".into()
            };
            p.bump_remap(K::IDENT);
        } else if w == "NATIONAL" {
            p.error(E::UnexpectedToken);
        }
    } else {
        p.error(E::UnsupportedFeature);
        if nth_is_name(p, 0) && !nth_reserved(p, 0) {
            let q = p.start();
            name(p, K::NAME_REF);
            q.complete(p, K::QUALIFIED_NAME);
        }
    }
    // Modifiers: `(M)`, `(M, D)`, `ENUM('a', …)`; required for the VARCHAR family.
    if p.at(K::L_PAREN) {
        type_modifiers(p, class == "ENUM" || class == "SET");
    } else if listed(VAR_TYPES, &class) || class == "ENUM" || class == "SET" {
        p.error(E::UnexpectedToken);
    }
    let numeric = listed(INTEGER_TYPES, &class) || listed(DECIMAL_TYPES, &class);
    if numeric && (p.at_kw(kw::UNSIGNED) || p.at_kw(kw::SIGNED)) {
        p.bump();
    }
    if numeric && p.at_kw(kw::ZEROFILL) {
        p.bump();
    }
    if (listed(CHAR_TYPES, &class) || class == "VARCHAR")
        && ((p.at_kw(kw::CHARACTER) && p.nth_at_kw(1, kw::SET)) || p.at_kw(kw::CHARSET))
    {
        charset_clause(p);
    }
    m.complete(p, K::TYPE_REF);
}

/// `TYPE_MODIFIERS { '(' LITERAL (',' LITERAL)* ')' }`: integers, or strings (`ENUM`, `SET`).
fn type_modifiers(p: &mut Parser<'_>, strings: bool) {
    let t = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let ok = if strings {
                p.at(K::STRING)
            } else {
                p.at(K::NUMBER) && p.current_text().bytes().all(|b| b.is_ascii_digit())
            };
            if ok {
                let l = p.start();
                p.bump();
                l.complete(p, K::LITERAL);
            } else {
                missing_expr(p);
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    t.complete(p, K::TYPE_MODIFIERS);
}

/// The column attributes (`COLUMN_CONSTRAINT`s), in any order (MySQL's `column_attribute_list`).
fn column_attributes(p: &mut Parser<'_>) {
    loop {
        let m = p.start();
        if p.at_kw(kw::CONSTRAINT) {
            p.bump();
            if nth_name_ok(p, 0) && !p.at_kw(kw::CHECK) {
                name(p, K::NAME);
            }
            if !p.at_kw(kw::CHECK) {
                p.error(E::ExpectedKeyword);
                m.complete(p, K::COLUMN_CONSTRAINT);
                return;
            }
        }
        if !column_attribute(p) {
            m.abandon(p);
            return;
        }
        m.complete(p, K::COLUMN_CONSTRAINT);
    }
}

/// One `ColumnConstraintKind` node, if one starts here.
fn column_attribute(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    let kind = if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL) {
        p.bump();
        p.bump();
        K::NOT_NULL_CONSTRAINT
    } else if p.at_kw(kw::NULL) {
        p.bump();
        K::NULL_CONSTRAINT
    } else if p.at_kw(kw::DEFAULT) {
        p.bump();
        default_value(p);
        K::DEFAULT_CONSTRAINT
    } else if p.at_kw(kw::AUTO_INCREMENT) {
        p.bump();
        K::AUTO_INCREMENT
    } else if p.at_kw(kw::UNIQUE) {
        p.bump();
        p.eat_kw(kw::KEY);
        K::UNIQUE_CONSTRAINT
    } else if p.at_kw(kw::PRIMARY) {
        p.bump();
        p.expect_kw(kw::KEY);
        K::PRIMARY_KEY_CONSTRAINT
    } else if p.at_kw(kw::COMMENT) {
        p.bump();
        p.expect(K::STRING, E::UnexpectedToken);
        K::COMMENT_CONSTRAINT
    } else if p.at_kw(kw::COLLATE) {
        p.bump();
        collation_name(p);
        K::COLLATE_CONSTRAINT
    } else if p.at_kw(kw::GENERATED) || p.at_kw(kw::AS) {
        generated(p);
        K::GENERATED_CONSTRAINT
    } else if p.at_kw(kw::ON) && p.nth_at_kw(1, kw::UPDATE) {
        p.bump();
        p.bump();
        on_update_value(p);
        K::ON_UPDATE_CONSTRAINT
    } else if p.at_kw(kw::CHECK) {
        check(p);
        K::CHECK_CONSTRAINT
    } else if p.at_kw(kw::REFERENCES) {
        foreign_key_clause(p);
        K::REFERENCES_CONSTRAINT
    } else if at_word(p, "VISIBLE") || at_word(p, "INVISIBLE") {
        p.bump();
        K::VISIBILITY_CONSTRAINT
    } else {
        m.abandon(p);
        return false;
    };
    m.complete(p, kind);
    true
}

/// A column's `DEFAULT` value: MySQL's `now_or_signed_literal | (expr)`; MariaDB's one primary
/// too (## m5-t20-fr2: `DEFAULT 1 + 1` and `DEFAULT a + 1` answer 1064 on MariaDB 10.6, 10.11
/// and 11.4 in Task 20's differential; MariaDB's primary may be any call or name). Never a bare
/// query in the parentheses (`DEFAULT (SELECT 1)`: 1064 on MySQL 8.0 and 8.4, refused before
/// its parse ends on MariaDB).
fn default_value(p: &mut Parser<'_>) {
    let maria = is_mariadb(p);
    if !maria && !default_literal_ahead(p) {
        p.error(E::UnsupportedFeature);
    }
    if p.at(K::L_PAREN)
        && [kw::SELECT, kw::WITH, kw::VALUES, kw::TABLE]
            .iter()
            .any(|k| p.nth_at_kw(1, *k))
    {
        p.error(E::UnsupportedFeature);
    }
    // One primary (a literal, a signed number, `NOW()`, a parenthesised expression).
    let bp = u8::MAX;
    if crate::expr::expr_at(p, bp).is_none() {
        missing_expr(p);
    }
}

/// Whether MySQL's `DEFAULT` value form starts here: `(`, a literal, a signed number, `NULL`,
/// `TRUE`/`FALSE`, a charset introducer, `CURRENT_TIMESTAMP`/`NOW`/`LOCALTIME[STAMP]`.
fn default_literal_ahead(p: &Parser<'_>) -> bool {
    match p.current() {
        K::L_PAREN | K::NUMBER | K::STRING | K::HEX_STRING | K::BIT_STRING => true,
        K::OP => matches!(p.current_text(), "+" | "-") && p.nth(1) == K::NUMBER,
        K::WORD => {
            p.at_kw(kw::NULL)
                || p.at_kw(kw::TRUE)
                || p.at_kw(kw::FALSE)
                || now_ahead(p)
                || (p.current_text().starts_with('_') && p.nth(1) == K::STRING)
        }
        _ => false,
    }
}

/// `CURRENT_TIMESTAMP`, `NOW(…)`, `LOCALTIME`, `LOCALTIMESTAMP` (with or without precision).
fn now_ahead(p: &Parser<'_>) -> bool {
    p.at_kw(kw::CURRENT_TIMESTAMP)
        || p.at_kw(kw::LOCALTIME)
        || p.at_kw(kw::LOCALTIMESTAMP)
        || (at_word(p, "NOW") && p.nth(1) == K::L_PAREN)
}

/// `ON UPDATE CURRENT_TIMESTAMP[(n)]` (or `NOW(…)`, `LOCALTIME…`).
fn on_update_value(p: &mut Parser<'_>) {
    if !now_ahead(p) {
        p.error(E::UnsupportedFeature);
    }
    if crate::expr::expr_at(p, super::expr::bit_expr_bp()).is_none() {
        missing_expr(p);
    }
}

/// A collation name after `COLLATE` (`QUALIFIED_NAME { NAME_REF }`): a word (`binary` too) or a
/// quoted name; a string is not read (fail closed).
fn collation_name(p: &mut Parser<'_>) {
    if !super::expr::collation(p) {
        let q = p.start();
        q.complete(p, K::QUALIFIED_NAME);
    }
}

/// `GENERATED_CONSTRAINT { ['GENERATED' 'ALWAYS'] 'AS' '(' Expr ')' ('VIRTUAL' | 'STORED' |
/// 'PERSISTENT')? }`.
fn generated(p: &mut Parser<'_>) {
    if p.at_kw(kw::GENERATED) {
        p.bump();
        p.expect_kw(kw::ALWAYS);
    }
    p.expect_kw(kw::AS);
    paren_expr_part(p);
    if at_word(p, "VIRTUAL") || at_word(p, "STORED") {
        p.bump();
    } else if at_word(p, "PERSISTENT") {
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        p.bump();
    }
}

/// `'(' Expr ')'` as tokens of the current node.
fn paren_expr_part(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        crate::grammar::core::expr_or_missing(p);
        expect_r_paren(p);
    });
}

/// `CHECK_CONSTRAINT { 'CHECK' '(' Expr ')' ('NOT'? 'ENFORCED')? }` (MySQL's `ENFORCED`).
fn check(p: &mut Parser<'_>) {
    p.bump(); // CHECK
    paren_expr_part(p);
    if at_word(p, "ENFORCED") || (p.at_kw(kw::NOT) && nth_word(p, 1, "ENFORCED")) {
        if is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        p.eat_kw(kw::NOT);
        p.bump();
    }
}

/// `FOREIGN_KEY_CLAUSE { 'REFERENCES' QUALIFIED_NAME COLUMN_LIST? ('MATCH' …)?
/// REFERENTIAL_ACTION* }`.
fn foreign_key_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // REFERENCES
    object_name(p, 2);
    if p.at(K::L_PAREN) {
        let c = p.start();
        name_list_in_parens(p, K::NAME_REF, false);
        c.complete(p, K::COLUMN_LIST);
    }
    if p.at_kw(kw::MATCH) {
        p.bump();
        if p.at_kw(kw::FULL) || p.at_kw(kw::PARTIAL) || p.at_kw(kw::SIMPLE) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    while p.at_kw(kw::ON) && (p.nth_at_kw(1, kw::DELETE) || p.nth_at_kw(1, kw::UPDATE)) {
        let a = p.start();
        p.bump();
        p.bump();
        if p.at_kw(kw::CASCADE) || p.at_kw(kw::RESTRICT) {
            p.bump();
        } else if p.at_kw(kw::NO) {
            p.bump();
            p.expect_kw(kw::ACTION);
        } else if p.at_kw(kw::SET) && (p.nth_at_kw(1, kw::NULL) || p.nth_at_kw(1, kw::DEFAULT)) {
            p.bump();
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        a.complete(p, K::REFERENTIAL_ACTION);
    }
    m.complete(p, K::FOREIGN_KEY_CLAUSE);
}

/// `TABLE_CONSTRAINT { ('CONSTRAINT' NAME?)? TableConstraintKind }`: `PRIMARY KEY`, `UNIQUE
/// [INDEX|KEY] [name]`, `FOREIGN KEY [name]`, `CHECK`, `INDEX|KEY [name]`, `FULLTEXT|SPATIAL
/// INDEX|KEY [name]`, each with its key parts and index options.
fn table_constraint(p: &mut Parser<'_>) {
    let m = p.start();
    let named = p.at_kw(kw::CONSTRAINT);
    if named {
        p.bump();
        if nth_name_ok(p, 0)
            && !(p.at_kw(kw::PRIMARY)
                || p.at_kw(kw::UNIQUE)
                || p.at_kw(kw::FOREIGN)
                || p.at_kw(kw::CHECK))
        {
            name(p, K::NAME);
        }
    }
    let k = p.start();
    let kind = if p.at_kw(kw::PRIMARY) {
        p.bump();
        p.expect_kw(kw::KEY);
        key_parts(p);
        index_options(p);
        K::TABLE_PRIMARY_KEY
    } else if p.at_kw(kw::UNIQUE) {
        p.bump();
        if p.at_kw(kw::INDEX) || p.at_kw(kw::KEY) {
            p.bump();
        }
        opt_index_name(p);
        key_parts(p);
        index_options(p);
        K::TABLE_UNIQUE
    } else if p.at_kw(kw::FOREIGN) {
        p.bump();
        p.expect_kw(kw::KEY);
        opt_index_name(p);
        if p.at(K::L_PAREN) {
            let c = p.start();
            name_list_in_parens(p, K::NAME_REF, false);
            c.complete(p, K::COLUMN_LIST);
        } else {
            p.error(E::UnexpectedToken);
        }
        if p.at_kw(kw::REFERENCES) {
            foreign_key_clause(p);
        } else {
            p.error(E::ExpectedKeyword);
        }
        K::TABLE_FOREIGN_KEY
    } else if p.at_kw(kw::CHECK) && !named || p.at_kw(kw::CHECK) {
        let c = p.start();
        check(p);
        c.complete(p, K::CHECK_CONSTRAINT);
        K::TABLE_CHECK
    } else if !named && (p.at_kw(kw::INDEX) || p.at_kw(kw::KEY)) {
        p.bump();
        opt_index_name(p);
        key_parts(p);
        index_options(p);
        K::TABLE_INDEX
    } else if !named && (p.at_kw(kw::FULLTEXT) || p.at_kw(kw::SPATIAL)) {
        p.bump();
        if p.at_kw(kw::INDEX) || p.at_kw(kw::KEY) {
            p.bump();
        } else {
            // `FULLTEXT name (…)` without `INDEX|KEY`: not read (the core node needs it).
            p.error(E::ExpectedKeyword);
        }
        opt_index_name(p);
        key_parts(p);
        index_options(p);
        K::TABLE_INDEX
    } else {
        p.error(E::ExpectedKeyword);
        k.abandon(p);
        m.complete(p, K::TABLE_CONSTRAINT);
        return;
    };
    k.complete(p, kind);
    m.complete(p, K::TABLE_CONSTRAINT);
}

/// An index's optional name before its key parts (`NAME`).
fn opt_index_name(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) && !p.at_kw(kw::USING) && nth_is_name(p, 0) {
        name(p, K::NAME);
    }
}

/// `INDEX_COLUMN_LIST { '(' INDEX_COLUMN (',' INDEX_COLUMN)* ')' }`: `col [(len)] [ASC|DESC]`
/// or `(expr) [ASC|DESC]`.
fn key_parts(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let c = p.start();
            if p.at(K::L_PAREN) {
                // A functional key part: `PAREN_EXPR`. ## m5-t20-fr2: MySQL's (8.0.13+;
                // `CREATE INDEX i ON t ((a + 1))` answers 1064 on MariaDB 10.6, 10.11 and 11.4).
                super::only_on(p, false);
                if crate::expr::expr_at(p, u8::MAX).is_none() {
                    missing_expr(p);
                }
            } else if nth_is_name(p, 0) && !stops_name(p) {
                let r = p.start();
                qualified_name(p, 1, true);
                r.complete(p, K::COLUMN_REF);
                if p.at(K::L_PAREN) {
                    type_modifiers(p, false);
                }
            } else {
                missing_expr(p);
            }
            if p.at_kw(kw::ASC) || p.at_kw(kw::DESC) {
                p.bump();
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

/// The index options after the key parts (`INDEX_OPTION`s): `USING BTREE|HASH`, `KEY_BLOCK_SIZE
/// [=] n`, `WITH PARSER p`, `COMMENT 's'`, `VISIBLE`, `INVISIBLE`.
fn index_options(p: &mut Parser<'_>) {
    loop {
        let m = p.start();
        if p.at_kw(kw::USING) {
            p.bump();
            index_type(p);
        } else if at_word(p, "KEY_BLOCK_SIZE") {
            p.bump();
            opt_eq(p);
            p.expect(K::NUMBER, E::UnexpectedToken);
        } else if p.at_kw(kw::WITH) && nth_word(p, 1, "PARSER") {
            p.bump();
            p.bump();
            expect_name(p, K::NAME);
        } else if p.at_kw(kw::COMMENT) {
            p.bump();
            p.expect(K::STRING, E::UnexpectedToken);
        } else if at_word(p, "VISIBLE") || at_word(p, "INVISIBLE") {
            p.bump();
        } else if is_mariadb(p)
            && (at_word(p, "IGNORED") || (p.at_kw(kw::NOT) && nth_word(p, 1, "IGNORED")))
        {
            // ## m5-t16c: MariaDB 10.6+'s `[NOT] IGNORED` (`CREATE INDEX i ON t (a) IGNORED`
            // reads on 10.6, 10.11 and 11.4 in Task 20's differential, CI run 46968950308).
            let gate = super::mariadb_since(p, 10, 6, 0);
            if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
                super::apply_gate(p, gate);
            }
            p.eat_kw(kw::NOT);
            p.bump();
        } else {
            m.abandon(p);
            return;
        }
        m.complete(p, K::INDEX_OPTION);
    }
}

/// `BTREE` or `HASH` (`NAME`).
fn index_type(p: &mut Parser<'_>) {
    if at_word(p, "BTREE") || at_word(p, "HASH") || at_word(p, "RTREE") {
        name_node(p, K::NAME, false);
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// The table options names MySQL and MariaDB read as `name [=] value` (`TABLE_OPTION { NAME '='?
/// Expr }`, the value one literal, word or `DEFAULT`).
const TABLE_OPTION_NAMES: &[&str] = &[
    "ENGINE",
    "AUTO_INCREMENT",
    "AVG_ROW_LENGTH",
    "CHECKSUM",
    "TABLE_CHECKSUM",
    "COMMENT",
    "COMPRESSION",
    "DELAY_KEY_WRITE",
    "ENCRYPTION",
    "INSERT_METHOD",
    "KEY_BLOCK_SIZE",
    "MAX_ROWS",
    "MIN_ROWS",
    "PACK_KEYS",
    "ROW_FORMAT",
    "STATS_AUTO_RECALC",
    "STATS_PERSISTENT",
    "STATS_SAMPLE_PAGES",
    "AUTOEXTEND_SIZE",
    "PAGE_CHECKSUM",
    "TRANSACTIONAL",
    // ## m5-t16c: MariaDB's data-at-rest encryption options (`ENCRYPTED = YES ENCRYPTION_KEY_ID = 1`
    // reads on 10.6, 10.11 and 11.4 in Task 20's differential, CI run 46968950308).
    "ENCRYPTED",
    "ENCRYPTION_KEY_ID",
];

/// The table options after the elements (`TABLE_OPTIONS { TABLE_OPTION (','? TABLE_OPTION)* }`),
/// with `PARTITION BY …` last; nothing when none is here.
fn table_options(p: &mut Parser<'_>) {
    if !at_table_option(p) {
        return;
    }
    let m = p.start();
    loop {
        table_option(p, false);
        if p.at(K::COMMA) {
            // A comma between two options.
            p.bump();
            if !at_table_option(p) {
                p.error(E::UnexpectedToken);
                break;
            }
        } else if !at_table_option(p) {
            break;
        }
    }
    m.complete(p, K::TABLE_OPTIONS);
}

/// Whether a table option starts here.
fn at_table_option(p: &Parser<'_>) -> bool {
    p.at(K::WORD)
        && (TABLE_OPTION_NAMES.iter().any(|w| at_word(p, w))
            || charset_option_ahead(p)
            || (p.at_kw(kw::PARTITION) && p.nth_at_kw(1, kw::BY)))
}

/// `[DEFAULT] CHARACTER SET | CHARSET | COLLATE` here.
fn charset_option_ahead(p: &Parser<'_>) -> bool {
    let n = usize::from(p.at_kw(kw::DEFAULT));
    (p.nth_at_kw(n, kw::CHARACTER) && p.nth_at_kw(n + 1, kw::SET))
        || p.nth_at_kw(n, kw::CHARSET)
        || p.nth_at_kw(n, kw::COLLATE)
}

/// One `TABLE_OPTION` (`alter`: also `ALGORITHM [=] x` and `LOCK [=] x`); answers whether one
/// was read.
pub(crate) fn table_option(p: &mut Parser<'_>, alter: bool) -> bool {
    let m = p.start();
    if p.at_kw(kw::PARTITION) && p.nth_at_kw(1, kw::BY) {
        partition_options(p);
    } else if charset_option_ahead(p) {
        p.eat_kw(kw::DEFAULT);
        if p.at_kw(kw::CHARACTER) {
            p.bump();
            p.bump(); // SET
        } else {
            p.bump(); // CHARSET | COLLATE
        }
        opt_eq(p);
        if matches!(p.current(), K::WORD | K::QUOTED_IDENT) {
            name_node(p, K::NAME, false);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    } else if TABLE_OPTION_NAMES.iter().any(|w| at_word(p, w))
        || (alter && (at_word(p, "ALGORITHM") || p.at_kw(kw::LOCK)))
    {
        // ## m5-t20-fr2: `PAGE_CHECKSUM` and `TRANSACTIONAL` are MariaDB's (Aria) table
        // options (1064 on MySQL 8.0 and 8.4 in Task 20's differential).
        if [
            "PAGE_CHECKSUM",
            "TRANSACTIONAL",
            "ENCRYPTED",
            "ENCRYPTION_KEY_ID",
        ]
        .iter()
        .any(|w| at_word(p, w))
        {
            super::only_on(p, true);
        }
        name_node(p, K::NAME, false);
        opt_eq(p);
        option_value(p);
    } else {
        m.abandon(p);
        return false;
    }
    m.complete(p, K::TABLE_OPTION);
    true
}

/// A table option's value: a number, a string, a word (`InnoDB`, `DYNAMIC`) or `DEFAULT`.
fn option_value(p: &mut Parser<'_>) {
    let v = p.start();
    match p.current() {
        K::NUMBER | K::STRING => {
            p.bump();
            v.complete(p, K::LITERAL);
        }
        K::WORD if p.at_kw(kw::DEFAULT) => {
            p.bump();
            v.complete(p, K::DEFAULT_EXPR);
        }
        K::WORD | K::QUOTED_IDENT => {
            let q = p.start();
            name_node(p, K::NAME_REF, false);
            q.complete(p, K::QUALIFIED_NAME);
            v.complete(p, K::COLUMN_REF);
        }
        _ => {
            v.abandon(p);
            missing_expr(p);
        }
    }
}

/// `PARTITION_OPTIONS { 'PARTITION' 'BY' token* }`: one opaque clause (the plan's scope): its
/// words become `IDENT`s, parentheses balance by a counter (no recursion); it ends at the
/// statement's end or, at the outer level, at a query (`AS`, `SELECT`, `IGNORE`, `REPLACE`, a
/// `(` that opens a query). A token the rule does not list (an executable comment, `{`) ends it
/// (Strict rejects what is left).
fn partition_options(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // PARTITION
    p.bump(); // BY
    // ## m5-t20-fr2: `PARTITION BY SYSTEM_TIME` is MariaDB's (1064 on MySQL 8.0 and 8.4).
    if at_word(p, "SYSTEM_TIME") {
        super::only_on(p, true);
    }
    let mut level = 0u32;
    // ## m5-t16-fr1: whether the last token was a word (`HASH(`, `KEY(`, `RANGE (`: the `(` is
    // the partitioning function's, never a query's).
    let mut after_word = false;
    loop {
        let word = p.at(K::WORD);
        match p.current() {
            K::EOF | K::SEMICOLON => break,
            K::L_PAREN => {
                if level == 0 && !after_word && query_in_parens(p) {
                    break;
                }
                level += 1;
                p.bump();
            }
            K::R_PAREN => {
                if level == 0 {
                    break;
                }
                level -= 1;
                p.bump();
            }
            K::WORD => {
                if level == 0
                    && (p.at_kw(kw::AS)
                        || p.at_kw(kw::SELECT)
                        || p.at_kw(kw::WITH)
                        || p.at_kw(kw::IGNORE)
                        || p.at_kw(kw::REPLACE)
                        // ## m5-t16-fr1 (I1): a partition definition's `VALUES LESS THAN` /
                        // `VALUES IN` only stands inside its parentheses: at the outer level
                        // `VALUES` always starts the query (`… HASH(a) VALUES ROW(…)` is a CTAS).
                        || p.at_kw(kw::VALUES)
                        || p.at_kw(kw::TABLE))
                {
                    break;
                }
                if p.at_kw(kw::SELECT)
                    || p.at_kw(kw::WITH)
                    || p.at_kw(kw::TABLE)
                    || (p.at_kw(kw::VALUES)
                        && !(p.nth_at_kw(1, kw::LESS) || p.nth_at_kw(1, kw::IN)))
                {
                    // A query inside the opaque clause would be hidden from the tree: the server
                    // takes none in a partitioning expression (fail closed). ## m5-t16-fr1: `TABLE`,
                    // and `VALUES` but a definition's `VALUES LESS THAN|IN`, too.
                    p.error(E::UnsupportedFeature);
                }
                p.bump_remap(K::IDENT);
            }
            K::QUOTED_IDENT | K::STRING | K::NUMBER | K::OP | K::COMMA | K::DOT => p.bump(),
            _ => break,
        }
        after_word = word;
    }
    if level > 0 {
        p.error(E::MissingRParen);
    }
    m.complete(p, K::PARTITION_OPTIONS);
}

// ---------------------------------------------------------------- VIEW, INDEX, DATABASE

/// `… VIEW [IF NOT EXISTS] name [(cols)] AS query [WITH [CASCADED | LOCAL] CHECK OPTION]`.
fn create_view(p: &mut Parser<'_>) {
    p.bump(); // VIEW
    if p.at_kw(kw::IF) {
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        opt_if_not_exists(p);
    }
    object_name(p, 2);
    if p.at(K::L_PAREN) {
        let c = p.start();
        name_list_in_parens(p, K::NAME, false);
        c.complete(p, K::COLUMN_ALIAS_LIST);
    }
    if p.expect_kw(kw::AS) {
        select_stmt_node(p);
    }
    if p.at_kw(kw::WITH) {
        let m = p.start();
        p.bump();
        if p.at_kw(kw::CASCADED) || p.at_kw(kw::LOCAL) {
            p.bump();
        }
        p.expect_kw(kw::CHECK);
        p.expect_kw(kw::OPTION);
        m.complete(p, K::CHECK_OPTION);
    }
}

/// `… [UNIQUE | FULLTEXT | SPATIAL] INDEX [IF NOT EXISTS] name [USING type] ON t (key parts)
/// [index options] [ALGORITHM [=] x] [LOCK [=] x]`.
fn create_index(p: &mut Parser<'_>) {
    if !p.at_kw(kw::INDEX) {
        p.bump(); // UNIQUE | FULLTEXT | SPATIAL
    }
    p.expect_kw(kw::INDEX);
    if p.at_kw(kw::IF) {
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        opt_if_not_exists(p);
    }
    expect_name(p, K::NAME);
    if p.at_kw(kw::USING) {
        p.bump();
        index_type(p);
    }
    if p.expect_kw(kw::ON) {
        object_name(p, 2);
    }
    key_parts(p);
    // ## m5-t16c: MariaDB's `WAIT n | NOWAIT` (`CREATE INDEX i ON t (a) WAIT 5` reads on 10.6,
    // 10.11 and 11.4 in Task 20's differential, CI run 46968950308).
    ddl_wait(p);
    index_options(p);
    // `ALGORITHM [=] x`, `LOCK [=] x` (`INDEX_OPTION { ('ALGORITHM' | 'LOCK') '='? NAME }`).
    while at_word(p, "ALGORITHM") || p.at_kw(kw::LOCK) {
        let m = p.start();
        p.bump();
        opt_eq(p);
        if matches!(p.current(), K::WORD | K::QUOTED_IDENT) {
            name_node(p, K::NAME, false);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        m.complete(p, K::INDEX_OPTION);
    }
}

/// `… DATABASE | SCHEMA [IF NOT EXISTS] name [option …]` (options as `TABLE_OPTION`s).
fn create_database(p: &mut Parser<'_>) {
    p.bump(); // DATABASE | SCHEMA
    opt_if_not_exists(p);
    expect_name(p, K::NAME);
    database_options(p);
}

/// A database's options: `[DEFAULT] CHARACTER SET|CHARSET|COLLATE [=] x`, `[DEFAULT] ENCRYPTION
/// [=] 'Y'`, MariaDB's `COMMENT [=] 's'`.
pub(crate) fn database_options(p: &mut Parser<'_>) {
    loop {
        if charset_option_ahead(p) {
            table_option(p, false);
        } else if at_word(p, "ENCRYPTION") || (p.at_kw(kw::DEFAULT) && nth_word(p, 1, "ENCRYPTION"))
        {
            let m = p.start();
            if p.at_kw(kw::DEFAULT) {
                // `DEFAULT ENCRYPTION`: not in the shared node's shape (fail closed).
                p.err_and_bump(E::NotModelled);
            }
            name_node(p, K::NAME, false);
            opt_eq(p);
            option_value(p);
            m.complete(p, K::TABLE_OPTION);
        } else if p.at_kw(kw::COMMENT) && is_mariadb(p) {
            let m = p.start();
            name_node(p, K::NAME, false);
            opt_eq(p);
            option_value(p);
            m.complete(p, K::TABLE_OPTION);
        } else {
            return;
        }
    }
}

// ---------------------------------------------------------------- routines, triggers, events

/// `… PROCEDURE [IF NOT EXISTS] name (params) characteristics body`.
fn create_procedure(p: &mut Parser<'_>) {
    p.bump(); // PROCEDURE
    if p.at_kw(kw::IF) {
        mysql_if_not_exists_gate(p);
        opt_if_not_exists(p);
    }
    object_name(p, 2);
    param_list(p, true);
    routine_options(p);
    routine_body(p, StoredProgram::Procedure);
}

/// ## m5-t16c: `IF NOT EXISTS` on a MySQL procedure or trigger is 8.0.29+ (MySQL 8.0 and 8.4
/// read both in Task 20's differential, CI run 46968950308); MariaDB has had it since 10.1.
fn mysql_if_not_exists_gate(p: &mut Parser<'_>) {
    if is_mariadb(p) {
        return;
    }
    let gate = super::mysql_since(p, 8, 0, 29);
    if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
        super::apply_gate(p, gate);
    }
}

/// `… [AGGREGATE] FUNCTION [IF NOT EXISTS] name (params) RETURNS type characteristics body`.
/// ## m5-t16c: a loadable function, `… [AGGREGATE] FUNCTION [IF NOT EXISTS] name RETURNS
/// STRING|INTEGER|REAL|DECIMAL SONAME 'lib'` (no parameter list, a one-part name; both servers
/// read it: every line of Task 20's differential), is `CREATE_FUNCTION_STMT { … RETURNS_CLAUSE
/// 'SONAME' 'string' }`. ## m5-t16c-fr1: unlike a stored function it loads native code from a
/// shared library into the server process: the classifier must read the `SONAME` form as process
/// execution (`PROCESS_EXEC`), never as a plain schema change (Task 26 owns that classifier
/// change).
fn create_function(p: &mut Parser<'_>, definer: bool) {
    let aggregate = p.at_kw(kw::AGGREGATE);
    if aggregate {
        p.bump();
    }
    p.expect_kw(kw::FUNCTION);
    if p.at_kw(kw::IF) {
        opt_if_not_exists(p);
    }
    let parts = super::name_parts(p, 2);
    object_name(p, 2);
    if p.at_kw(kw::RETURNS) {
        // No `DEFINER` before a loadable function (the server's grammar has none: Inferred);
        // ## m5-t16c-fr1: its name is one part (the server's `udf_tail` takes an `ident`).
        if definer || parts != 1 {
            p.error(E::UnexpectedToken);
        }
        loadable_function(p);
        return;
    }
    if aggregate && !is_mariadb(p) {
        // MariaDB's stored aggregate functions (10.3); MySQL's `AGGREGATE` is a loadable one.
        p.error(E::NotModelled);
    }
    if !p.at(K::L_PAREN) {
        p.error(E::NotModelled);
        return;
    }
    param_list(p, false);
    if p.at_kw(kw::RETURNS) {
        let m = p.start();
        p.bump();
        data_type(p);
        m.complete(p, K::RETURNS_CLAUSE);
    } else {
        p.error(E::ExpectedKeyword);
    }
    routine_options(p);
    let saved = p.aggregate_function();
    p.set_aggregate_function(aggregate);
    routine_body(p, StoredProgram::Function);
    p.set_aggregate_function(saved);
}

/// ## m5-t16c: a loadable function's `RETURNS STRING|INTEGER|REAL|DECIMAL SONAME 'lib'`, at
/// `RETURNS`: `RETURNS_CLAUSE { 'RETURNS' TYPE_REF }` then `SONAME` and the library's string.
fn loadable_function(p: &mut Parser<'_>) {
    let r = p.start();
    p.bump(); // RETURNS
    let t = p.start();
    if ["STRING", "INTEGER", "REAL", "DECIMAL"]
        .iter()
        .any(|w| at_word(p, w))
    {
        let q = p.start();
        name_node(p, K::NAME_REF, false);
        q.complete(p, K::QUALIFIED_NAME);
    } else {
        p.error(E::UnexpectedToken);
    }
    t.complete(p, K::TYPE_REF);
    r.complete(p, K::RETURNS_CLAUSE);
    if at_word(p, "SONAME") {
        p.bump();
        p.expect(K::STRING, E::UnexpectedToken);
    } else {
        p.error(E::ExpectedKeyword);
    }
}

/// `PARAM_LIST { '(' (PARAM (',' PARAM)*)? ')' }`: `[IN | OUT | INOUT] name type` (a
/// procedure's), `name type` (a function's).
fn param_list(p: &mut Parser<'_>, modes: bool) {
    let m = p.start();
    if !p.expect(K::L_PAREN, E::UnexpectedToken) {
        m.complete(p, K::PARAM_LIST);
        return;
    }
    if !p.at(K::R_PAREN) {
        loop {
            let a = p.start();
            if modes && (p.at_kw(kw::IN) || p.at_kw(kw::OUT) || p.at_kw(kw::INOUT)) {
                p.bump();
            }
            expect_name(p, K::NAME);
            data_type(p);
            a.complete(p, K::PARAM);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    expect_r_paren(p);
    m.complete(p, K::PARAM_LIST);
}

/// The characteristics (`ROUTINE_OPTION`s): `COMMENT 's'`, `LANGUAGE SQL`, `[NOT] DETERMINISTIC`,
/// `CONTAINS SQL | NO SQL | READS SQL DATA | MODIFIES SQL DATA`, `SQL SECURITY DEFINER|INVOKER`.
pub(crate) fn routine_options(p: &mut Parser<'_>) {
    loop {
        let m = p.start();
        if p.at_kw(kw::COMMENT) {
            p.bump();
            p.expect(K::STRING, E::UnexpectedToken);
        } else if p.at_kw(kw::LANGUAGE) {
            p.bump();
            if p.at_kw(kw::SQL) {
                name_node(p, K::NAME, false);
            } else {
                p.error(E::UnexpectedToken);
            }
        } else if p.at_kw(kw::DETERMINISTIC)
            || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::DETERMINISTIC))
        {
            p.eat_kw(kw::NOT);
            p.bump();
        } else if (p.at_kw(kw::CONTAINS) || p.at_kw(kw::NO)) && p.nth_at_kw(1, kw::SQL) {
            p.bump();
            p.bump();
        } else if (p.at_kw(kw::READS) || p.at_kw(kw::MODIFIES)) && p.nth_at_kw(1, kw::SQL) {
            p.bump();
            p.bump();
            p.expect_kw(kw::DATA);
        } else if p.at_kw(kw::SQL) && p.nth_at_kw(1, kw::SECURITY) {
            sql_security(p);
        } else {
            m.abandon(p);
            return;
        }
        m.complete(p, K::ROUTINE_OPTION);
    }
}

/// `… TRIGGER [IF NOT EXISTS] name BEFORE|AFTER INSERT|UPDATE|DELETE ON t FOR EACH ROW
/// [FOLLOWS|PRECEDES other] body`: the body a `TRIGGER_ACTION { Stmt }`.
fn create_trigger(p: &mut Parser<'_>) {
    p.bump(); // TRIGGER
    if p.at_kw(kw::IF) {
        mysql_if_not_exists_gate(p);
        opt_if_not_exists(p);
    }
    object_name(p, 2);
    let t = p.start();
    if p.at_kw(kw::BEFORE) || p.at_kw(kw::AFTER) {
        p.bump();
    } else {
        p.error(E::ExpectedKeyword);
    }
    t.complete(p, K::TRIGGER_TIMING);
    let e = p.start();
    if p.at_kw(kw::INSERT) || p.at_kw(kw::UPDATE) || p.at_kw(kw::DELETE) {
        p.bump();
    } else {
        p.error(E::ExpectedKeyword);
    }
    e.complete(p, K::TRIGGER_EVENT);
    if p.expect_kw(kw::ON) {
        object_name(p, 2);
    } else {
        let m = p.start();
        m.complete(p, K::QUALIFIED_NAME);
    }
    if p.expect_kw(kw::FOR) && p.expect_kw(kw::EACH) {
        p.expect_kw(kw::ROW);
    }
    if at_word(p, "FOLLOWS") || at_word(p, "PRECEDES") {
        let m = p.start();
        p.bump();
        expect_name(p, K::NAME_REF);
        m.complete(p, K::TRIGGER_ORDER);
    }
    let a = p.start();
    let saved = p.stored_program();
    p.set_stored_program(Some(StoredProgram::Trigger));
    sp_body_statement(p);
    p.set_stored_program(saved);
    a.complete(p, K::TRIGGER_ACTION);
}

/// `… EVENT [IF NOT EXISTS] name ON SCHEDULE schedule [ON COMPLETION [NOT] PRESERVE] [ENABLE |
/// DISABLE [ON SLAVE|REPLICA]] [COMMENT 's'] DO body`.
fn create_event(p: &mut Parser<'_>) {
    p.bump(); // EVENT
    opt_if_not_exists(p);
    object_name(p, 2);
    if p.expect_kw(kw::ON) {
        p.expect_kw(kw::SCHEDULE);
    }
    event_schedule(p);
    event_options(p);
    if p.expect_kw(kw::DO) {
        let saved = p.stored_program();
        p.set_stored_program(Some(StoredProgram::Event));
        sp_body_statement(p);
        p.set_stored_program(saved);
    }
}

/// `EVENT_SCHEDULE { 'AT' Expr | 'EVERY' Expr INTERVAL_UNIT ('STARTS' Expr)? ('ENDS' Expr)? }`.
pub(crate) fn event_schedule(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::AT) {
        p.bump();
        crate::grammar::core::expr_or_missing(p);
    } else if at_word(p, "EVERY") {
        p.bump();
        // The quantity: a `bit_expr` (the unit follows it).
        if crate::expr::expr_at(p, super::expr::bit_expr_bp()).is_none() {
            missing_expr(p);
        }
        interval_unit(p);
        if at_word(p, "STARTS") {
            p.bump();
            crate::grammar::core::expr_or_missing(p);
        }
        if at_word(p, "ENDS") {
            p.bump();
            crate::grammar::core::expr_or_missing(p);
        }
    } else {
        p.error(E::ExpectedKeyword);
    }
    m.complete(p, K::EVENT_SCHEDULE);
}

/// The interval units an event's `EVERY` takes (`INTERVAL_UNIT { 'ident' }`).
fn interval_unit(p: &mut Parser<'_>) {
    const UNITS: &[&str] = &[
        "YEAR",
        "QUARTER",
        "MONTH",
        "DAY",
        "HOUR",
        "MINUTE",
        "WEEK",
        "SECOND",
        "YEAR_MONTH",
        "DAY_HOUR",
        "DAY_MINUTE",
        "DAY_SECOND",
        "HOUR_MINUTE",
        "HOUR_SECOND",
        "MINUTE_SECOND",
    ];
    if UNITS.iter().any(|u| at_word(p, u)) {
        let m = p.start();
        p.bump_remap(K::IDENT);
        m.complete(p, K::INTERVAL_UNIT);
    } else {
        p.error(E::ExpectedKeyword);
    }
}

/// `EVENT_OPTION`s in the server's order: `ON COMPLETION [NOT] PRESERVE`, `ENABLE | DISABLE [ON
/// SLAVE|REPLICA]`, `COMMENT 's'`.
pub(crate) fn event_options(p: &mut Parser<'_>) {
    if p.at_kw(kw::ON) && nth_word(p, 1, "COMPLETION") {
        let m = p.start();
        p.bump();
        p.bump();
        p.eat_kw(kw::NOT);
        if at_word(p, "PRESERVE") {
            p.bump();
        } else {
            p.error(E::ExpectedKeyword);
        }
        m.complete(p, K::EVENT_OPTION);
    }
    if at_word(p, "ENABLE") || at_word(p, "DISABLE") {
        let m = p.start();
        let disable = at_word(p, "DISABLE");
        p.bump();
        if disable && p.at_kw(kw::ON) {
            p.bump();
            if at_word(p, "SLAVE") || at_word(p, "REPLICA") {
                p.bump();
            } else {
                p.error(E::ExpectedKeyword);
            }
        }
        m.complete(p, K::EVENT_OPTION);
    }
    if p.at_kw(kw::COMMENT) {
        let m = p.start();
        p.bump();
        p.expect(K::STRING, E::UnexpectedToken);
        m.complete(p, K::EVENT_OPTION);
    }
}

// ---------------------------------------------------------------- ALTER TABLE, DROP, TRUNCATE

/// The `ALTER TABLE` row: `ALTER TABLE [IF EXISTS] t action, … [PARTITION BY …]`. Actions: `ADD
/// [COLUMN] [IF NOT EXISTS] def [FIRST | AFTER c]`, `ADD constraint`, `DROP [COLUMN] [IF EXISTS]
/// c`, `DROP INDEX|KEY|PRIMARY KEY|FOREIGN KEY|CHECK|CONSTRAINT …`, `ALTER [COLUMN] c SET
/// DEFAULT … | DROP DEFAULT`, `MODIFY [COLUMN] def …`, `CHANGE [COLUMN] old def …`, `RENAME
/// COLUMN a TO b`, `RENAME [TO | AS] t`, table options, `ALGORITHM [=] x`, `LOCK [=] x`. Every
/// other subcommand (partition operations, `ORDER BY`, `CONVERT TO`, `FORCE`, …) is an
/// `UNKNOWN_ALTER_ACTION` with `UnsupportedFeature` (fail closed).
pub(crate) fn alter_table_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // ALTER
    p.bump(); // TABLE
    if p.at_kw(kw::IF) {
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        opt_if_exists(p);
    }
    object_name(p, 2);
    // ## m5-t16c: MariaDB's `WAIT n | NOWAIT` (MariaDB 10.6, 10.11 and 11.4 read `ALTER TABLE t
    // WAIT 5 ADD COLUMN c INT` in Task 20's differential, CI run 46968950308).
    ddl_wait(p);
    // ## m5-t16c: `ALTER TABLE t` with no action is a no-op both servers read (every line of
    // Task 20's differential).
    if !(p.at(K::EOF) || p.at(K::SEMICOLON)) {
        loop {
            alter_action(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    finish_statement(p);
    StmtKind::AlterTable
}

/// ## m5-t16c: MariaDB's DDL lock wait `WAIT n | NOWAIT` (the Knowledge Base's "WAIT and
/// NOWAIT": `ALTER TABLE`, `CREATE INDEX`, `DROP TABLE`, …), at the word: the keyword and a whole
/// number. MySQL has none (`UnsupportedFeature`).
pub(crate) fn ddl_wait(p: &mut Parser<'_>) {
    let wait = at_word(p, "WAIT") && p.nth(1) == K::NUMBER;
    if !(wait || p.at_kw(kw::NOWAIT)) {
        return;
    }
    if !is_mariadb(p) {
        p.error(E::UnsupportedFeature);
    }
    p.bump(); // WAIT | NOWAIT
    if wait {
        if !p.current_text().bytes().all(|b| b.is_ascii_digit()) {
            p.error(E::UnexpectedToken);
        }
        p.bump();
    }
}

/// One `AlterAction` node.
fn alter_action(p: &mut Parser<'_>) {
    let m = p.start();
    let kind = if p.at_kw(kw::ADD) {
        p.bump();
        let column = p.eat_kw(kw::COLUMN);
        if !column && (at_table_constraint(p)) {
            table_constraint(p);
            K::ADD_CONSTRAINT
        } else if p.at(K::L_PAREN) || p.at_kw(kw::PARTITION) {
            unknown_action(p)
        } else {
            if p.at_kw(kw::IF) {
                if !is_mariadb(p) {
                    p.error(E::UnsupportedFeature);
                }
                opt_if_not_exists(p);
            }
            column_def(p);
            column_position(p);
            K::ADD_COLUMN
        }
    } else if p.at_kw(kw::DROP) {
        p.bump();
        if p.at_kw(kw::PRIMARY) {
            p.bump();
            p.expect_kw(kw::KEY);
            K::DROP_CONSTRAINT
        } else if p.at_kw(kw::FOREIGN) {
            p.bump();
            p.expect_kw(kw::KEY);
            opt_if_exists_maria(p);
            expect_name(p, K::NAME_REF);
            K::DROP_CONSTRAINT
        } else if p.at_kw(kw::INDEX)
            || p.at_kw(kw::KEY)
            || p.at_kw(kw::CHECK)
            || p.at_kw(kw::CONSTRAINT)
        {
            // ## m5-t20-fr2: `DROP CHECK c` is MySQL's (8.0.16+; 1064 on MariaDB 10.6, 10.11
            // and 11.4, which drops a check with `DROP CONSTRAINT`).
            if p.at_kw(kw::CHECK) {
                super::only_on(p, false);
            }
            p.bump();
            opt_if_exists_maria(p);
            expect_name(p, K::NAME_REF);
            K::DROP_CONSTRAINT
        } else if p.at_kw(kw::PARTITION) {
            // ## m5-t16c: `DROP PARTITION p, …`.
            p.bump();
            partition_names(p, false);
            K::ALTER_TABLE_CMD
        } else if at_word(p, "DEFAULT") {
            unknown_action(p)
        } else {
            p.eat_kw(kw::COLUMN);
            opt_if_exists_maria(p);
            expect_name(p, K::NAME_REF);
            if p.at_kw(kw::RESTRICT) || p.at_kw(kw::CASCADE) {
                p.bump();
            }
            K::DROP_COLUMN
        }
    } else if p.at_kw(kw::ALTER)
        && (p.nth_at_kw(1, kw::INDEX)
            || p.nth_at_kw(1, kw::KEY)
            || p.nth_at_kw(1, kw::CHECK)
            || p.nth_at_kw(1, kw::CONSTRAINT))
    {
        alter_index_or_check(p)
    } else if p.at_kw(kw::ALTER) {
        p.bump();
        p.eat_kw(kw::COLUMN);
        expect_name(p, K::NAME_REF);
        let a = p.start();
        if p.at_kw(kw::SET) && p.nth_at_kw(1, kw::DEFAULT) {
            p.bump();
            p.bump();
            default_value(p);
            a.complete(p, K::ALTER_COLUMN_ACTION);
            K::ALTER_COLUMN
        } else if p.at_kw(kw::DROP) && p.nth_at_kw(1, kw::DEFAULT) {
            p.bump();
            p.bump();
            a.complete(p, K::ALTER_COLUMN_ACTION);
            K::ALTER_COLUMN
        } else {
            a.abandon(p);
            unknown_action(p)
        }
    } else if p.at_kw(kw::MODIFY) {
        p.bump();
        p.eat_kw(kw::COLUMN);
        if p.at_kw(kw::IF) && is_mariadb(p) {
            // `MODIFY [COLUMN] IF EXISTS`: not in the shared node (fail closed).
            p.error(E::NotModelled);
        }
        column_def(p);
        column_position(p);
        K::MODIFY_COLUMN
    } else if p.at_kw(kw::CHANGE) {
        p.bump();
        p.eat_kw(kw::COLUMN);
        expect_name(p, K::NAME_REF);
        column_def(p);
        column_position(p);
        K::CHANGE_COLUMN
    } else if p.at_kw(kw::RENAME) {
        if p.nth_at_kw(1, kw::COLUMN) {
            p.bump();
            p.bump();
            expect_name(p, K::NAME_REF);
            p.expect_kw(kw::TO);
            expect_name(p, K::NAME);
            K::RENAME_COLUMN
        } else if p.nth_at_kw(1, kw::INDEX) || p.nth_at_kw(1, kw::KEY) {
            // ## m5-t16c: `RENAME INDEX|KEY i TO j`.
            p.bump();
            p.bump();
            expect_name(p, K::NAME_REF);
            p.expect_kw(kw::TO);
            expect_name(p, K::NAME);
            K::ALTER_TABLE_CMD
        } else {
            p.bump();
            if p.at_kw(kw::TO) || p.at_kw(kw::AS) {
                p.bump();
            }
            object_name(p, 2);
            K::RENAME_TABLE
        }
    } else if at_table_option(p) || at_word(p, "ALGORITHM") || p.at_kw(kw::LOCK) {
        m.abandon(p);
        table_option(p, true);
        return;
    } else if let Some(kind) = alter_table_cmd(p) {
        kind
    } else {
        unknown_action(p)
    };
    m.complete(p, kind);
}

/// ## m5-t16c: MySQL's and MariaDB's subcommands with no column definition or constraint, as
/// `ALTER_TABLE_CMD` (`pg_stmt.ungram`'s node, its MySQL alternatives; server evidence: Task
/// 20's differential, CI run 46968950308, every MySQL and MariaDB line): `TRUNCATE PARTITION`,
/// `DISCARD|IMPORT [PARTITION …] TABLESPACE`, `COALESCE PARTITION n`, `REMOVE PARTITIONING`,
/// `EXCHANGE PARTITION p WITH TABLE t [WITH|WITHOUT VALIDATION]`, `ENABLE|DISABLE KEYS`,
/// `FORCE`, `ORDER BY col, …`, `CONVERT TO CHARACTER SET cs [COLLATE c]`. `None` (nothing read)
/// for any other word.
fn alter_table_cmd(p: &mut Parser<'_>) -> Option<K> {
    let w = |p: &Parser<'_>, s: &str| at_word(p, s);
    if (w(p, "TRUNCATE") || w(p, "COALESCE")) && p.nth_at_kw(1, kw::PARTITION) {
        let coalesce = w(p, "COALESCE");
        p.bump();
        p.bump(); // PARTITION
        if coalesce {
            if p.at(K::NUMBER) && p.current_text().bytes().all(|b| b.is_ascii_digit()) {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
        } else {
            partition_names(p, true);
        }
    } else if (w(p, "DISCARD") || w(p, "IMPORT"))
        && (p.nth_at_kw(1, kw::TABLESPACE) || p.nth_at_kw(1, kw::PARTITION))
    {
        p.bump();
        if p.eat_kw(kw::PARTITION) {
            partition_names(p, true);
        }
        p.expect_kw(kw::TABLESPACE);
    } else if w(p, "REMOVE") && nth_word(p, 1, "PARTITIONING") {
        p.bump();
        p.bump();
    } else if w(p, "EXCHANGE") && p.nth_at_kw(1, kw::PARTITION) {
        p.bump();
        p.bump(); // PARTITION
        expect_name(p, K::NAME_REF);
        p.expect_kw(kw::WITH);
        p.expect_kw(kw::TABLE);
        object_name(p, 2);
        if (p.at_kw(kw::WITH) || w(p, "WITHOUT")) && nth_word(p, 1, "VALIDATION") {
            p.bump();
            p.bump();
        }
    } else if (w(p, "ENABLE") || w(p, "DISABLE")) && nth_word(p, 1, "KEYS") {
        p.bump();
        p.bump();
    } else if w(p, "FORCE") && matches!(p.nth(1), K::EOF | K::SEMICOLON | K::COMMA) {
        p.bump();
    } else if p.at_kw(kw::ORDER) && p.nth_at_kw(1, kw::BY) {
        alter_order_by(p);
    } else if p.at_kw(kw::CONVERT) && p.nth_at_kw(1, kw::TO) {
        p.bump();
        p.bump(); // TO
        if p.at_kw(kw::CHARSET) {
            p.bump();
        } else if p.at_kw(kw::CHARACTER) && p.nth_at_kw(1, kw::SET) {
            p.bump();
            p.bump();
        } else {
            p.expect_kw(kw::CHARACTER);
        }
        if p.at_kw(kw::DEFAULT) {
            p.bump();
        } else if p.at_kw(kw::BINARY) {
            name_node(p, K::NAME, false);
        } else {
            expect_name(p, K::NAME);
        }
        if p.at_kw(kw::COLLATE) {
            p.bump();
            expect_name(p, K::NAME);
        }
    } else {
        return None;
    }
    Some(K::ALTER_TABLE_CMD)
}

/// ## m5-t16c-fr1: `ALTER TABLE … ORDER BY col [ASC | DESC], …` as an `ORDER_BY_CLAUSE` whose
/// every `SORT_ITEM` is a column name (`COLUMN_REF { QUALIFIED_NAME }`, at most `db.t.col`):
/// both servers read `simple_ident_nospvar` items only, never an expression (`ORDER BY f(a)`,
/// `ORDER BY (SELECT …)` are errors), at `ORDER`.
fn alter_order_by(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // ORDER
    p.bump(); // BY
    loop {
        let item = p.start();
        let c = p.start();
        // ## m5-t16c-fr2: the stop sets' words the server does not reserve are column names here
        // too (`offset`, `returning` on MySQL, `window` on MariaDB, `full` on both).
        let unreserved =
            super::expr::unreserved_name_word(p, 0) || (p.at_kw(kw::FULL) && !nth_reserved(p, 0));
        let named = nth_is_name(p, 0) && (!stops_name(p) || unreserved) && p.nth(1) != K::L_PAREN;
        if named {
            qualified_name(p, 3, true);
            c.complete(p, K::COLUMN_REF);
        } else {
            c.abandon(p);
            p.error(E::ExpectedIdentifier);
            missing_expr(p);
        }
        if p.at_kw(kw::ASC) || p.at_kw(kw::DESC) {
            p.bump();
        }
        item.complete(p, K::SORT_ITEM);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::ORDER_BY_CLAUSE);
}

/// ## m5-t16c: a partition list `p, …` (`all`: or `ALL`), each a `NAME_REF`.
fn partition_names(p: &mut Parser<'_>, all: bool) {
    if all && p.at_kw(kw::ALL) {
        p.bump();
        return;
    }
    loop {
        expect_name(p, K::NAME_REF);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// ## m5-t16c: `ALTER INDEX|KEY i VISIBLE|INVISIBLE` (MySQL 8.0+), `ALTER INDEX|KEY i [NOT]
/// IGNORED` (MariaDB 10.6+), `ALTER CHECK|CONSTRAINT c [NOT] ENFORCED` (MySQL 8.0.16+), as
/// `ALTER_TABLE_CMD`; any other shape is not read (`UNKNOWN_ALTER_ACTION`).
fn alter_index_or_check(p: &mut Parser<'_>) -> K {
    let index = p.nth_at_kw(1, kw::INDEX) || p.nth_at_kw(1, kw::KEY);
    let at = |p: &Parser<'_>, n: usize, s: &str| nth_word(p, n, s);
    let mariadb = if index {
        if at(p, 3, "VISIBLE") || at(p, 3, "INVISIBLE") {
            Some(false)
        } else if at(p, 3, "IGNORED") || (at(p, 3, "NOT") && at(p, 4, "IGNORED")) {
            Some(true)
        } else {
            None
        }
    } else if at(p, 3, "ENFORCED") || (at(p, 3, "NOT") && at(p, 4, "ENFORCED")) {
        Some(false)
    } else {
        None
    };
    let Some(mariadb) = mariadb else {
        return unknown_action(p);
    };
    super::only_on(p, mariadb);
    let gate = if mariadb {
        super::mariadb_since(p, 10, 6, 0)
    } else if index {
        super::mysql_since(p, 8, 0, 0)
    } else if p.nth_at_kw(1, kw::CHECK) {
        super::mysql_since(p, 8, 0, 16)
    } else {
        super::mysql_since(p, 8, 0, 19)
    };
    if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
        super::apply_gate(p, gate);
    }
    p.bump(); // ALTER
    p.bump(); // INDEX | KEY | CHECK | CONSTRAINT
    expect_name(p, K::NAME_REF);
    p.eat_kw(kw::NOT);
    p.bump(); // VISIBLE | INVISIBLE | IGNORED | ENFORCED
    K::ALTER_TABLE_CMD
}

/// MariaDB's `IF EXISTS` in an `ALTER TABLE … DROP` (MySQL has none).
fn opt_if_exists_maria(p: &mut Parser<'_>) {
    if p.at_kw(kw::IF) && p.nth_at_kw(1, kw::EXISTS) {
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        opt_if_exists(p);
    }
}

/// A subcommand not read: `UnsupportedFeature`, then its tokens up to the next top-level `,` or
/// the statement's end (`UNKNOWN_ALTER_ACTION`, a placeholder Strict rejects).
fn unknown_action(p: &mut Parser<'_>) -> K {
    p.error(E::NotModelled);
    let mut level = 0u32;
    loop {
        match p.current() {
            K::EOF | K::SEMICOLON => break,
            K::COMMA if level == 0 => break,
            K::R_PAREN if level == 0 => break,
            K::L_PAREN => level += 1,
            K::R_PAREN => level -= 1,
            _ => {}
        }
        p.bump();
    }
    K::UNKNOWN_ALTER_ACTION
}

/// `COLUMN_POSITION { 'FIRST' | 'AFTER' NAME_REF }` when one is here.
fn column_position(p: &mut Parser<'_>) {
    if p.at_kw(kw::FIRST) || p.at_kw(kw::AFTER) {
        let m = p.start();
        if p.eat_kw(kw::AFTER) {
            expect_name(p, K::NAME_REF);
        } else {
            p.bump();
        }
        m.complete(p, K::COLUMN_POSITION);
    }
}

/// The `DROP` row: `DROP [TEMPORARY] TABLE [IF EXISTS] t, … [RESTRICT | CASCADE]`, `DROP
/// DATABASE|SCHEMA [IF EXISTS] d`, `DROP VIEW [IF EXISTS] v, …`, `DROP INDEX i ON t`, `DROP
/// PROCEDURE|FUNCTION|TRIGGER|EVENT [IF EXISTS] name`, `DROP USER|ROLE [IF EXISTS] account, …`
/// (`OBJECT_KIND`'s words are `IDENT`s). Anything else is `UnsupportedFeature`.
pub(crate) fn drop_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    if p.nth_at_kw(1, kw::PREPARE) {
        super::utility::deallocate_children(p);
        finish_statement(p);
        return StmtKind::Deallocate;
    }
    p.bump(); // DROP
    let temporary = p.at_kw(kw::TEMPORARY);
    if temporary {
        p.bump();
    }
    #[derive(PartialEq)]
    enum Obj {
        Table,
        View,
        Database,
        Index,
        Routine,
        Account,
    }
    let obj = if p.at_kw(kw::TABLE) || p.at_kw(kw::TABLES) {
        Obj::Table
    } else if temporary {
        p.error(E::UnexpectedToken);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    } else if p.at_kw(kw::VIEW) {
        Obj::View
    } else if p.at_kw(kw::DATABASE) || p.at_kw(kw::SCHEMA) {
        Obj::Database
    } else if p.at_kw(kw::INDEX) {
        Obj::Index
    } else if p.at_kw(kw::PROCEDURE)
        || p.at_kw(kw::FUNCTION)
        || p.at_kw(kw::TRIGGER)
        || p.at_kw(kw::EVENT)
    {
        Obj::Routine
    } else if p.at_kw(kw::USER) || p.at_kw(kw::ROLE) {
        Obj::Account
    } else if p.at_kw(kw::SEQUENCE) && is_mariadb(p) {
        Obj::Table
    } else {
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    let k = p.start();
    p.bump_remap(K::IDENT);
    k.complete(p, K::OBJECT_KIND);
    if obj == Obj::Index && p.at_kw(kw::IF) && !is_mariadb(p) {
        p.error(E::UnsupportedFeature);
    }
    opt_if_exists(p);
    loop {
        let t = p.start();
        match obj {
            Obj::Account => {
                user_name(p);
            }
            Obj::Database | Obj::Index => {
                if nth_is_name(p, 0) && !stops_name(p) {
                    let q = p.start();
                    name(p, K::NAME_REF);
                    q.complete(p, K::QUALIFIED_NAME);
                } else {
                    p.error(E::ExpectedIdentifier);
                }
            }
            _ => object_name(p, 2),
        }
        t.complete(p, K::DROP_TARGET);
        if matches!(obj, Obj::Database | Obj::Index | Obj::Routine) || !p.eat(K::COMMA) {
            break;
        }
    }
    // ## m5-t16c: MariaDB's `DROP TABLE … WAIT n | NOWAIT` (`DROP TABLE t NOWAIT` and `DROP TABLE
    // IF EXISTS t WAIT 5` read on 10.6, 10.11 and 11.4 in Task 20's differential, CI run
    // 46968950308).
    if obj == Obj::Table {
        ddl_wait(p);
    }
    if obj == Obj::Index {
        if p.expect_kw(kw::ON) {
            object_name(p, 2);
        }
    } else if matches!(obj, Obj::Table | Obj::View)
        && (p.at_kw(kw::RESTRICT) || p.at_kw(kw::CASCADE))
    {
        p.bump();
    }
    finish_statement(p);
    StmtKind::Drop
}

/// The `TRUNCATE` row: `TRUNCATE [TABLE] t`.
pub(crate) fn truncate_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // TRUNCATE
    p.eat_kw(kw::TABLE);
    object_name(p, 2);
    finish_statement(p);
    StmtKind::Truncate
}

// ---------------------------------------------------------------- RENAME, SEQUENCE, ALTER

/// The `RENAME` row: `RENAME_STMT { 'RENAME' ('TABLE' | 'TABLES' | 'USER') RENAME_PAIR (','
/// RENAME_PAIR)* }` (`a TO b`: tables, or accounts).
pub(crate) fn rename_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // RENAME
    let user = p.at_kw(kw::USER);
    if p.at_kw(kw::TABLE) || p.at_kw(kw::TABLES) || user {
        p.bump();
        // ## m5-t16c: MariaDB's `RENAME TABLE IF EXISTS a TO b` (10.6, 10.11 and 11.4 read it in
        // Task 20's differential, CI run 46968950308; MariaDB 10.5.2+).
        if !user && p.at_kw(kw::IF) && p.nth_at_kw(1, kw::EXISTS) {
            super::only_on(p, true);
            opt_if_exists(p);
        }
    } else {
        p.error(E::UnsupportedFeature);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    loop {
        let m = p.start();
        if user {
            user_name(p);
            p.expect_kw(kw::TO);
            user_name(p);
        } else {
            object_name(p, 2);
            p.expect_kw(kw::TO);
            object_name(p, 2);
        }
        m.complete(p, K::RENAME_PAIR);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    finish_statement(p);
    StmtKind::Rename
}

/// MariaDB's `… [TEMPORARY] SEQUENCE [IF NOT EXISTS] name [option …]` (MySQL has none).
fn create_sequence(p: &mut Parser<'_>) {
    if !is_mariadb(p) {
        p.error(E::UnsupportedFeature);
    }
    p.bump(); // SEQUENCE
    opt_if_not_exists(p);
    object_name(p, 2);
    sequence_options(p, false);
}

/// MariaDB's sequence options (`SEQUENCE_OPTION`s): `INCREMENT [BY | =] n`, `MINVALUE [=] n | NO
/// MINVALUE | NOMINVALUE`, `MAXVALUE …`, `START [WITH | =] n`, `CACHE [=] n | NOCACHE`, `[NO]
/// CYCLE | NOCYCLE`, and (`alter`) `RESTART [[WITH | =] n]`.
fn sequence_options(p: &mut Parser<'_>, alter: bool) -> usize {
    let mut n = 0;
    loop {
        let m = p.start();
        if at_word(p, "INCREMENT") || p.at_kw(kw::START) || (alter && at_word(p, "RESTART")) {
            let restart = at_word(p, "RESTART");
            p.bump();
            if at_op(p, "=") || p.at_kw(kw::BY) || p.at_kw(kw::WITH) {
                p.bump();
                signed_number(p);
            } else if !restart || at_number_ahead(p) {
                signed_number(p);
            }
        } else if at_word(p, "MINVALUE") || at_word(p, "MAXVALUE") || at_word(p, "CACHE") {
            p.bump();
            if at_op(p, "=") {
                p.bump();
            }
            signed_number(p);
        } else if p.at_kw(kw::NO)
            && (nth_word(p, 1, "MINVALUE") || nth_word(p, 1, "MAXVALUE") || nth_word(p, 1, "CYCLE"))
        {
            p.bump();
            p.bump();
        } else if at_word(p, "NOMINVALUE")
            || at_word(p, "NOMAXVALUE")
            || at_word(p, "NOCACHE")
            || at_word(p, "NOCYCLE")
            || at_word(p, "CYCLE")
        {
            p.bump();
        } else {
            m.abandon(p);
            return n;
        }
        m.complete(p, K::SEQUENCE_OPTION);
        n += 1;
    }
}

fn at_number_ahead(p: &Parser<'_>) -> bool {
    p.at(K::NUMBER)
        || (p.at(K::OP) && matches!(p.current_text(), "+" | "-") && p.nth(1) == K::NUMBER)
}

/// `SIGNED_NUMBER { 'op'? 'number' }`.
fn signed_number(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at(K::OP) && matches!(p.current_text(), "+" | "-") {
        p.bump();
    }
    p.expect(K::NUMBER, E::UnexpectedToken);
    m.complete(p, K::SIGNED_NUMBER);
}

/// The `ALTER SEQUENCE` row: MariaDB's `ALTER SEQUENCE [IF EXISTS] name option …`.
pub(crate) fn alter_sequence_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    if !is_mariadb(p) {
        p.error(E::UnsupportedFeature);
    }
    p.bump(); // ALTER
    p.bump(); // SEQUENCE
    opt_if_exists(p);
    object_name(p, 2);
    if sequence_options(p, true) == 0 {
        p.error(E::ExpectedKeyword);
    }
    finish_statement(p);
    StmtKind::AlterSequence
}

/// The `ALTER` row (every head but `ALTER TABLE` and `ALTER SEQUENCE`): `ALTER_STMT` for `ALTER
/// DATABASE|SCHEMA [db] option …`, `ALTER USER [IF EXISTS] account [auth], … [option …]` (its
/// secrets in `SECRET_VALUE`s; `REPLACE 'current'`, `RETAIN CURRENT PASSWORD`), `ALTER
/// [ALGORITHM = …] [DEFINER = …] [SQL SECURITY …] VIEW v [(cols)] AS query [WITH CHECK OPTION]`,
/// `ALTER PROCEDURE|FUNCTION name characteristic …`, `ALTER [DEFINER = …] EVENT name …` (its body
/// a statement node). Every other `ALTER` head is `UnsupportedFeature`.
pub(crate) fn alter_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // ALTER
    let mut view_only = false;
    if at_word(p, "ALGORITHM") {
        view_only = true;
        view_algorithm(p);
    }
    let definer = p.at_kw(kw::DEFINER);
    if definer {
        definer_clause(p);
    }
    if p.at_kw(kw::SQL) && p.nth_at_kw(1, kw::SECURITY) {
        view_only = true;
        sql_security(p);
    }
    if p.at_kw(kw::VIEW) {
        if p.stored_program().is_some() {
            // ## m5-t16-fr1: "ALTER VIEW is not allowed in stored procedures".
            p.error(E::UnsupportedFeature);
        }
        p.bump();
        object_name(p, 2);
        if p.at(K::L_PAREN) {
            let c = p.start();
            name_list_in_parens(p, K::NAME, false);
            c.complete(p, K::COLUMN_ALIAS_LIST);
        }
        if p.expect_kw(kw::AS) {
            select_stmt_node(p);
        }
        check_option(p);
    } else if p.at_kw(kw::EVENT) && !view_only {
        p.bump();
        object_name(p, 2);
        if p.at_kw(kw::ON) && p.nth_at_kw(1, kw::SCHEDULE) {
            p.bump();
            p.bump();
            event_schedule(p);
        }
        event_options(p);
        if p.at_kw(kw::RENAME) {
            p.bump();
            p.expect_kw(kw::TO);
            object_name(p, 2);
        }
        event_options(p);
        if p.at_kw(kw::DO) {
            if p.stored_program().is_some() {
                // ## m5-t16-fr1: an event body inside a stored program ("Recursion of EVENT DDL
                // statements is forbidden when body is present").
                p.error(E::UnsupportedFeature);
            }
            p.bump();
            let saved = p.stored_program();
            p.set_stored_program(Some(StoredProgram::Event));
            sp_body_statement(p);
            p.set_stored_program(saved);
        }
    } else if view_only || definer {
        p.error(E::UnexpectedToken);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    } else if p.at_kw(kw::DATABASE) || p.at_kw(kw::SCHEMA) {
        p.bump();
        if nth_name_ok(p, 0) && !charset_option_ahead(p) && !at_word(p, "ENCRYPTION") {
            name(p, K::NAME);
        }
        let before = p.pos();
        database_options(p);
        if p.pos() == before {
            p.error(E::ExpectedKeyword);
        }
    } else if p.at_kw(kw::USER) {
        p.bump();
        opt_if_exists(p);
        if p.at_kw(kw::USER) && p.nth(1) == K::L_PAREN {
            // ## m5-t16c: MySQL's `ALTER USER USER() IDENTIFIED BY 'pw' [REPLACE 'current']
            // [RETAIN CURRENT PASSWORD] | DISCARD OLD PASSWORD` (the session's own account; MySQL
            // 8.0 and 8.4 read it in Task 20's differential, CI run 46968950308):
            // `USER_SPEC { USER_NAME { 'USER' '(' ')' } AUTH_OPTION }`, nothing after it.
            super::only_on(p, false);
            let s = p.start();
            let n = p.start();
            p.bump(); // USER
            p.bump(); // (
            p.expect(K::R_PAREN, E::UnexpectedToken);
            n.complete(p, K::USER_NAME);
            // ## m5-t16c-fr1: the server's `user_func` takes `IDENTIFIED BY 'pw' | BY RANDOM
            // PASSWORD` (then `REPLACE`/`RETAIN`) or `DISCARD OLD PASSWORD` only: no `WITH
            // plugin` here.
            if p.at_kw(kw::IDENTIFIED) && !p.nth_at_kw(1, kw::BY) {
                p.error(E::UnexpectedToken);
            }
            if p.at_kw(kw::IDENTIFIED) || p.at_kw(kw::DISCARD) {
                auth_option(p, true);
            } else {
                p.error(E::ExpectedKeyword);
            }
            s.complete(p, K::USER_SPEC);
        } else {
            loop {
                user_spec(p, true);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
            user_options(p);
        }
    } else if p.at_kw(kw::PROCEDURE) || p.at_kw(kw::FUNCTION) {
        p.bump();
        object_name(p, 2);
        routine_options(p);
    } else {
        // `ALTER TABLESPACE|SERVER|INSTANCE|LOGFILE GROUP|RESOURCE GROUP|…`, MariaDB's `ALTER
        // ONLINE|IGNORE TABLE`: not read (fail closed).
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    finish_statement(p);
    StmtKind::AlterOther
}

/// `CHECK_OPTION { 'WITH' ('CASCADED' | 'LOCAL')? 'CHECK' 'OPTION' }` when `WITH` is here.
fn check_option(p: &mut Parser<'_>) {
    if p.at_kw(kw::WITH) {
        let m = p.start();
        p.bump();
        if p.at_kw(kw::CASCADED) || p.at_kw(kw::LOCAL) {
            p.bump();
        }
        p.expect_kw(kw::CHECK);
        p.expect_kw(kw::OPTION);
        m.complete(p, K::CHECK_OPTION);
    }
}
