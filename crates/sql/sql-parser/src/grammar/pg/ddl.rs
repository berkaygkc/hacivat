//! PostgreSQL DDL (M5 Task 14b; SQL-PARSE-02 PG, R-M5-10): the `CREATE`, `ALTER`, `DROP`,
//! `TRUNCATE`, `COMMENT`, `GRANT` and `REVOKE` rows of the dispatch, as the server's grammar
//! reads them (libpg_query, PG 18):
//!
//! - `CREATE [TEMP|UNLOGGED] TABLE [IF NOT EXISTS] t (columns, constraints, LIKE …) [INHERITS
//!   (…)] [PARTITION BY RANGE|LIST|HASH (…)] [WITH (…)] [ON COMMIT …] [TABLESPACE t]` and `… AS
//!   query [WITH [NO] DATA]` (`CreateStmt`, `CreateTableAsStmt`); column constraints `NOT
//!   NULL`, `NULL`, `CHECK`, `DEFAULT` (a `b_expr`), `GENERATED … AS IDENTITY | AS (e)`,
//!   `UNIQUE`, `PRIMARY KEY`, `REFERENCES`, `COLLATE`; table constraints `CHECK`, `UNIQUE`,
//!   `PRIMARY KEY`, `FOREIGN KEY`;
//! - `CREATE [OR REPLACE] [TEMP] [RECURSIVE] VIEW`, `CREATE MATERIALIZED VIEW` (`ViewStmt`;
//!   `CreateTableAsStmt`), `CREATE [UNIQUE] INDEX [CONCURRENTLY]` (`IndexStmt`), `CREATE SCHEMA`
//!   with its elements as child statements (`CreateSchemaStmt`), `CREATE SEQUENCE`/`ALTER
//!   SEQUENCE`, `CREATE TYPE … AS ENUM | AS (…)`, `CREATE DOMAIN`, `CREATE EXTENSION`, `CREATE
//!   POLICY`, `CREATE [OR REPLACE] FUNCTION|PROCEDURE` (the body one string token, D-04),
//!   `CREATE [OR REPLACE] [CONSTRAINT] TRIGGER`;
//! - `ALTER TABLE` with the common subcommands (`ADD|DROP|ALTER [COLUMN]`, `ADD|DROP
//!   CONSTRAINT`, `OWNER TO`; any other is an `UNKNOWN_ALTER_ACTION`, which Strict rejects),
//!   `ALTER … RENAME` (`RenameStmt`), `ALTER … SET SCHEMA` (`AlterObjectSchemaStmt`,
//!   `AlterOther`);
//! - `DROP kind [IF EXISTS] names [CASCADE|RESTRICT]` (`DropStmt`), `TRUNCATE`, `COMMENT ON`,
//!   `GRANT`/`REVOKE` (privileges, `GrantStmt`; roles, `GrantRoleStmt`).
//!
//! A head outside this list (`CREATE SUBSCRIPTION`, `ALTER ROLE`, `DROP DATABASE`, `CREATE OR
//! REPLACE RULE`, …) is an `UNKNOWN_STMT`, decided before anything is read; a form of a listed
//! head that the tree has no place for (`EXCLUDE`, identity options, `BEGIN ATOMIC`, …) is an
//! `UnsupportedFeature` error (Strict rejects: F31).

use sql_dialect::{ServerVersion, kw};
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::dml::{index_elem, since};
use super::names::{self, Pos, nth_name_ok, qualified_len};
use super::select::{name_list, relation_name, select_stmt_node};
use super::types::{multi_word_len, type_ref};
use crate::ParseErrorCode as E;
use crate::grammar::core::recovery::{CLAUSE_KWS, LIST_TOKENS};
use crate::grammar::core::{
    at_op, expect_r_paren, expr_or_missing, finish_statement, missing_expr, nth_is_name,
    nth_starts_query,
};
use crate::marker::Marker;
use crate::parser::Parser;

/// `GENERATED ALWAYS AS (e)` without `STORED` (a virtual column) and `[NOT] ENFORCED` (18).
const PG18: ServerVersion = ServerVersion::new(18, 0, 0);

// ---------------------------------------------------------------- shared helpers

/// Whether the token `n` ahead is the word `w` (ASCII case-insensitive).
pub(crate) fn nth_word(p: &Parser<'_>, n: usize, w: &str) -> bool {
    p.nth(n) == K::WORD && p.nth_text(n).eq_ignore_ascii_case(w)
}

/// A name for `pos` as a `kind` node, or `ExpectedIdentifier` (nothing consumed).
pub(crate) fn name_at(p: &mut Parser<'_>, kind: K, pos: Pos) -> bool {
    if nth_is_name(p, 0) && nth_name_ok(p, 0, pos) {
        names::name_node(p, kind, pos);
        true
    } else {
        p.error(E::ExpectedIdentifier);
        false
    }
}

/// A role (`RoleSpec`: a `NonReservedWord`, `CURRENT_ROLE`, `CURRENT_USER`, `SESSION_USER`) as
/// a `NAME`, or `ExpectedIdentifier`.
pub(crate) fn role_spec(p: &mut Parser<'_>) -> bool {
    let special = ["CURRENT_ROLE", "CURRENT_USER", "SESSION_USER"]
        .iter()
        .any(|w| nth_word(p, 0, w));
    if special || (nth_is_name(p, 0) && non_reserved_word(p, 0)) {
        let m = p.start();
        ident_token(p);
        m.complete(p, K::NAME);
        true
    } else {
        p.error(E::ExpectedIdentifier);
        false
    }
}

/// Whether the token `n` ahead is a `NonReservedWord` (an identifier or any keyword but a
/// reserved one).
pub(crate) fn non_reserved_word(p: &Parser<'_>, n: usize) -> bool {
    match p.nth(n) {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => !matches!(
            names::nth_category(p, n),
            Some(sql_dialect::KwCategory::Reserved)
        ),
        _ => false,
    }
}

/// `IF_NOT_EXISTS { 'IF' 'NOT' 'EXISTS' }` when it is here.
pub(crate) fn if_not_exists(p: &mut Parser<'_>) -> bool {
    if p.at_kw(kw::IF) && p.nth_at_kw(1, kw::NOT) && p.nth_at_kw(2, kw::EXISTS) {
        let m = p.start();
        p.bump();
        p.bump();
        p.bump();
        m.complete(p, K::IF_NOT_EXISTS);
        true
    } else {
        false
    }
}

/// `IF_EXISTS { 'IF' 'EXISTS' }` when it is here.
pub(crate) fn if_exists(p: &mut Parser<'_>) -> bool {
    if p.at_kw(kw::IF) && p.nth_at_kw(1, kw::EXISTS) {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::IF_EXISTS);
        true
    } else {
        false
    }
}

/// One name token as an `IDENT`: a word is remapped, a quoted identifier keeps its kind.
pub(crate) fn ident_token(p: &mut Parser<'_>) {
    if p.at(K::WORD) {
        p.bump_remap(K::IDENT);
    } else {
        p.bump();
    }
}

/// `OBJECT_KIND { 'ident' 'ident'* }` over the next `n` words (remapped to `IDENT`).
pub(crate) fn object_kind(p: &mut Parser<'_>, n: usize) {
    let m = p.start();
    for _ in 0..n {
        ident_token(p);
    }
    m.complete(p, K::OBJECT_KIND);
}

/// `SIGNED_NUMBER { 'op'? 'number' }` (`NumericOnly`; `integer`: `SignedIconst`), or an error.
pub(crate) fn signed_number(p: &mut Parser<'_>, integer: bool) -> bool {
    let signed = (at_op(p, "+") || at_op(p, "-")) && p.nth(1) == K::NUMBER;
    if !(signed || p.at(K::NUMBER)) {
        p.error(E::ExpectedExpression);
        return false;
    }
    let m = p.start();
    if signed {
        p.bump();
    }
    if integer && !super::types::is_integer(p.current_text()) {
        p.error(E::UnexpectedToken);
    }
    p.bump();
    m.complete(p, K::SIGNED_NUMBER);
    true
}

/// Whether a signed number starts at the token `n` ahead.
pub(crate) fn nth_signed_number(p: &Parser<'_>, n: usize) -> bool {
    p.nth(n) == K::NUMBER
        || (p.nth(n) == K::OP && matches!(p.nth_text(n), "+" | "-") && p.nth(n + 1) == K::NUMBER)
}

/// `CASCADE` or `RESTRICT` when one is here.
pub(crate) fn drop_behavior(p: &mut Parser<'_>) {
    if p.at_kw(kw::CASCADE) || p.at_kw(kw::RESTRICT) {
        p.bump();
    }
}

/// The token count of the relation expression at `n` (`[ONLY] name [*]`), 0 if none.
fn relation_expr_len(p: &Parser<'_>, n: usize) -> usize {
    let only = usize::from(p.nth_kw(n) == Some(kw::ONLY));
    let len = qualified_len(p, n + only);
    if len == 0 {
        return 0;
    }
    let star = usize::from(p.nth(n + only + len) == K::OP && p.nth_text(n + only + len) == "*");
    only + len + star
}

/// A required expression in parentheses (`CHECK (…)`, `USING (…)`, `WHEN (…)`), one nesting
/// level: the `(`, the expression, the `)` as children of the caller's node.
fn paren_expr_children(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::ExpectedExpression);
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        expr_or_missing(p);
        expect_r_paren(p);
    });
}

/// Reads the statement `kind` the caller's marker `m` stands for (a schema element), or an
/// `ERROR`.
fn complete_stmt(p: &mut Parser<'_>, m: Marker, kind: StmtKind) {
    if kind == StmtKind::Unknown {
        m.complete(p, K::ERROR);
    } else {
        m.complete(p, kind.node_kind());
    }
}

// ---------------------------------------------------------------- CREATE

/// What a `CREATE` head creates (decided before anything is read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Obj {
    Table,
    View,
    MatView,
    Index,
    Schema,
    Sequence,
    Type,
    Domain,
    Extension,
    Policy,
    Function,
    Procedure,
    Trigger,
}

/// The object of the `CREATE` statement at the current token, by its words (`OR REPLACE`,
/// `TEMP`, `UNLOGGED`, `RECURSIVE`, `MATERIALIZED`, `UNIQUE`, `CONSTRAINT` in the server's
/// order and combinations), or `None` (an `UNKNOWN_STMT`).
fn create_object(p: &Parser<'_>) -> Option<Obj> {
    let mut n = 1;
    let or_replace = nth_word(p, n, "OR") && nth_word(p, n + 1, "REPLACE");
    if or_replace {
        n += 2;
    }
    let temp = nth_word(p, n, "TEMP") || nth_word(p, n, "TEMPORARY");
    let unlogged = nth_word(p, n, "UNLOGGED");
    if temp || unlogged {
        n += 1;
    }
    let word = |w: &str| nth_word(p, n, w);
    let obj = if word("TABLE") {
        Obj::Table
    } else if word("VIEW") || (word("RECURSIVE") && nth_word(p, n + 1, "VIEW")) {
        Obj::View
    } else if word("MATERIALIZED") && nth_word(p, n + 1, "VIEW") {
        Obj::MatView
    } else if word("INDEX") || (word("UNIQUE") && nth_word(p, n + 1, "INDEX")) {
        Obj::Index
    } else if word("SCHEMA") {
        Obj::Schema
    } else if word("SEQUENCE") {
        Obj::Sequence
    } else if word("TYPE") {
        Obj::Type
    } else if word("DOMAIN") {
        Obj::Domain
    } else if word("EXTENSION") {
        Obj::Extension
    } else if word("POLICY") {
        Obj::Policy
    } else if word("FUNCTION") {
        Obj::Function
    } else if word("PROCEDURE") {
        Obj::Procedure
    } else if word("TRIGGER") || (word("CONSTRAINT") && nth_word(p, n + 1, "TRIGGER")) {
        Obj::Trigger
    } else {
        return None;
    };
    let ok = match obj {
        Obj::Table | Obj::Sequence => !or_replace,
        Obj::View => !unlogged,
        Obj::Function | Obj::Procedure | Obj::Trigger => !(temp || unlogged),
        _ => !(or_replace || temp || unlogged),
    };
    if !ok {
        return None;
    }
    if obj == Obj::Type && !create_type_supported(p, n + 1) {
        return None;
    }
    Some(obj)
}

/// `CREATE TYPE name AS ENUM (…)` or `AS (…)` (the other `CREATE TYPE` forms are other
/// statements: `DefineStmt`, `CreateRangeStmt`).
fn create_type_supported(p: &Parser<'_>, n: usize) -> bool {
    let len = qualified_len(p, n);
    len > 0
        && nth_word(p, n + len, "AS")
        && (nth_word(p, n + len + 1, "ENUM") || p.nth(n + len + 1) == K::L_PAREN)
}

/// Every `CREATE` row: the object's rule, or an `UNKNOWN_STMT` for an object outside the list.
pub(crate) fn create_statement(p: &mut Parser<'_>) -> StmtKind {
    let Some(obj) = create_object(p) else {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    let kind = create(p, obj);
    finish_statement(p);
    kind
}

/// The `CREATE` statement of `obj`, without the statement's end (a schema element ends where
/// the next one starts).
fn create(p: &mut Parser<'_>, obj: Obj) -> StmtKind {
    match obj {
        Obj::Table => create_table(p),
        Obj::View => create_view(p),
        Obj::MatView => create_matview(p),
        Obj::Index => create_index(p),
        Obj::Schema => create_schema(p),
        Obj::Sequence => create_sequence(p),
        Obj::Type => create_type(p),
        Obj::Domain => create_domain(p),
        Obj::Extension => create_extension(p),
        Obj::Policy => create_policy(p),
        Obj::Function => create_routine(p, false),
        Obj::Procedure => create_routine(p, true),
        Obj::Trigger => create_trigger(p),
    }
}

/// `OR_REPLACE { 'OR' 'REPLACE' }` when it is here.
fn or_replace(p: &mut Parser<'_>) -> bool {
    if p.at_kw(kw::OR) && p.nth_at_kw(1, kw::REPLACE) {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::OR_REPLACE);
        true
    } else {
        false
    }
}

/// `TEMP`, `TEMPORARY` or `UNLOGGED` when one is here (a token of the statement).
fn persistence(p: &mut Parser<'_>) {
    if p.at_kw(kw::TEMP) || p.at_kw(kw::TEMPORARY) || p.at_kw(kw::UNLOGGED) {
        p.bump();
    }
}

// ---------------------------------------------------------------- CREATE TABLE

/// What a table element list held.
#[derive(Debug, Clone, Copy, Default)]
struct Elements {
    /// A column with a type, a constraint or a `LIKE` (not a CTAS column-name list).
    defined: bool,
    /// A column without a type.
    untyped: bool,
    empty: bool,
}

/// `CREATE_TABLE_STMT { 'CREATE' ('TEMP' | 'TEMPORARY' | 'UNLOGGED')? 'TABLE' IF_NOT_EXISTS?
/// QUALIFIED_NAME TABLE_ELEMENT_LIST? INHERITS_CLAUSE? PARTITION_SPEC? TABLE_OPTIONS?
/// ON_COMMIT_CLAUSE? TABLESPACE_CLAUSE? CREATE_TABLE_AS? }`.
fn create_table(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    persistence(p);
    p.bump(); // TABLE
    if_not_exists(p);
    relation_name(p);
    // ## m5-t14c: a partition (`PARTITION OF parent [(…)] bound`) or a typed table (`OF type
    // [(…)]`): column options and constraints, then the key, the options; never a CTAS.
    if (p.at_kw(kw::PARTITION) && p.nth_at_kw(1, kw::OF)) || p.at_kw(kw::OF) {
        if p.at_kw(kw::PARTITION) {
            partition_of(p);
        } else {
            of_type(p);
        }
        if p.at_kw(kw::PARTITION) && p.nth_at_kw(1, kw::BY) {
            partition_spec(p);
        }
        table_tail(p);
        return StmtKind::CreateTable;
    }
    let mut els = None;
    if p.at(K::L_PAREN) {
        els = Some(table_elements(p, ElementMode::Table));
    }
    let ctas = p.at_kw(kw::AS) || table_options_then_as(p);
    if ctas {
        if let Some(e) = els
            && (e.defined || e.empty)
        {
            // `CREATE TABLE t (a int) AS …`: a CTAS column list is names only.
            p.error(E::UnexpectedToken);
        }
    } else {
        if els.is_none() {
            p.expect(K::L_PAREN, E::UnexpectedToken);
        }
        if let Some(e) = els
            && e.untyped
        {
            // A column of a plain table needs a type.
            p.error(E::UnexpectedToken);
        }
        if p.at_kw(kw::INHERITS) {
            inherits(p);
        }
        if p.at_kw(kw::PARTITION) && p.nth_at_kw(1, kw::BY) {
            partition_spec(p);
        }
    }
    table_tail(p);
    if ctas {
        if p.at_kw(kw::AS) {
            ctas_query(p);
        } else {
            p.expect_kw(kw::AS);
        }
        return StmtKind::CreateTableAs;
    }
    StmtKind::CreateTable
}

/// Whether the table's options (`USING m`, `WITH (…)`, `WITHOUT OIDS`, `ON COMMIT …`,
/// `TABLESPACE t`) are followed by `AS` (a CTAS without a column list), looked at without
/// reading: each option's tokens, a `WITH (…)` list skipped to its `)` (bounded).
fn table_options_then_as(p: &Parser<'_>) -> bool {
    let mut n = 0;
    loop {
        if nth_word(p, n, "AS") {
            return true;
        } else if nth_word(p, n, "USING")
            || nth_word(p, n, "TABLESPACE")
            || (nth_word(p, n, "WITHOUT") && nth_word(p, n + 1, "OIDS"))
        {
            n += 2;
        } else if nth_word(p, n, "ON") && nth_word(p, n + 1, "COMMIT") {
            n += if nth_word(p, n + 2, "DROP") { 3 } else { 4 };
        } else if nth_word(p, n, "WITH") && p.nth(n + 1) == K::L_PAREN {
            n += 2;
            let mut depth = 1u32;
            while depth > 0 {
                match p.nth(n) {
                    K::EOF | K::SEMICOLON => return false,
                    K::L_PAREN => depth += 1,
                    K::R_PAREN => depth -= 1,
                    _ => {}
                }
                n += 1;
                if n > 512 {
                    return false;
                }
            }
        } else {
            return false;
        }
    }
}

/// `CREATE_TABLE_AS { 'AS' SELECT_STMT ('WITH' 'NO'? 'DATA')? }` at `AS` (the query at the top
/// level: a data-modifying CTE is the server's to run, as for `EXPLAIN`).
fn ctas_query(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // AS
    if starts_select(p) {
        select_stmt_node(p);
    } else {
        // `AS EXECUTE name` and anything else.
        p.error(E::UnsupportedFeature);
    }
    with_data(p);
    m.complete(p, K::CREATE_TABLE_AS);
}

/// Whether a `SelectStmt` starts here: `SELECT`, `VALUES`, `TABLE`, `WITH` or `(`.
pub(crate) fn starts_select(p: &Parser<'_>) -> bool {
    p.at(K::L_PAREN) || nth_starts_query(p, 0)
}

/// `WITH [NO] DATA` when it is here (tokens of the caller's node).
pub(crate) fn with_data(p: &mut Parser<'_>) {
    if p.at_kw(kw::WITH)
        && (p.nth_at_kw(1, kw::DATA) || (p.nth_at_kw(1, kw::NO) && p.nth_at_kw(2, kw::DATA)))
    {
        p.bump(); // WITH
        p.eat_kw(kw::NO);
        p.bump(); // DATA
    }
}

/// A table's options: `USING m` (an error), `TABLE_OPTIONS { TABLE_OPTION }` for `WITH (…)`,
/// `ON_COMMIT_CLAUSE`, `TABLESPACE_CLAUSE`.
fn table_tail(p: &mut Parser<'_>) {
    if p.at_kw(kw::USING) {
        // ## m5-t14c: the table access method, `'USING' NAME` (the server's
        // `table_access_method_clause`: a `name`).
        p.bump();
        name_at(p, K::NAME, Pos::ColId);
    }
    if p.at_kw(kw::WITH) && p.nth(1) == K::L_PAREN {
        let m = p.start();
        with_options(p);
        m.complete(p, K::TABLE_OPTIONS);
    } else if p.at_kw(kw::WITHOUT) && p.nth_at_kw(1, kw::OIDS) {
        // ## m5-t14c: `WITHOUT OIDS` (accepted and ignored by the server), `TABLE_OPTION {
        // 'WITHOUT' 'OIDS' }`.
        let m = p.start();
        let o = p.start();
        p.bump();
        p.bump();
        o.complete(p, K::TABLE_OPTION);
        m.complete(p, K::TABLE_OPTIONS);
    }
    if p.at_kw(kw::ON) && p.nth_at_kw(1, kw::COMMIT) {
        let m = p.start();
        p.bump(); // ON
        p.bump(); // COMMIT
        if p.at_kw(kw::DROP) {
            p.bump();
        } else if (p.at_kw(kw::PRESERVE) || p.at_kw(kw::DELETE)) && p.nth_at_kw(1, kw::ROWS) {
            p.bump();
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        m.complete(p, K::ON_COMMIT_CLAUSE);
    }
    if p.at_kw(kw::TABLESPACE) {
        tablespace(p);
    }
}

/// `TABLESPACE_CLAUSE { 'TABLESPACE' NAME }` at `TABLESPACE`.
fn tablespace(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // TABLESPACE
    name_at(p, K::NAME, Pos::ColId);
    m.complete(p, K::TABLESPACE_CLAUSE);
}

/// `TABLE_OPTION { 'WITH' '(' NAME ('.' NAME)? ('=' (Expr | 'ident'))? (',' …)* ')' }` at
/// `WITH (` (storage parameters, the server's `reloptions`).
fn with_options(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // WITH
    rel_options(p);
    m.complete(p, K::TABLE_OPTION);
}

/// ## m5-t14c: `'(' reloption (',' reloption)* ')'` as tokens and nodes of the caller's node:
/// each a `ColLabel` `NAME`, optionally `'.' NAME` (`toast.fillfactor`), then `= value` (a
/// constant or a word: the server's `def_arg`); `values` false: names only (`RESET (…)`).
pub(crate) fn rel_options_list(p: &mut Parser<'_>, values: bool) {
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            if nth_is_name(p, 0) {
                names::name_node(p, K::NAME, Pos::ColLabel);
                if p.at(K::DOT) {
                    p.bump();
                    if nth_is_name(p, 0) {
                        names::name_node(p, K::NAME, Pos::ColLabel);
                    } else {
                        p.error(E::ExpectedIdentifier);
                    }
                }
            } else {
                p.error(E::ExpectedIdentifier);
                break;
            }
            if values && at_op(p, "=") {
                p.bump();
                option_value(p);
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
}

fn rel_options(p: &mut Parser<'_>) {
    rel_options_list(p, true);
}

/// ## m5-t14c: a storage parameter's value (the server's `def_arg` as reloptions use it): a
/// constant (a string, a signed number, `TRUE`/`FALSE`) as an expression, or one word (`off`,
/// `on`, a quoted name: an `IDENT` token, never a column).
fn option_value(p: &mut Parser<'_>) {
    let word = (p.at(K::WORD) && !p.at_kw(kw::TRUE) && !p.at_kw(kw::FALSE))
        || p.at(K::QUOTED_IDENT);
    if word && !matches!(p.nth(1), K::DOT | K::L_PAREN | K::L_BRACK) {
        ident_token(p);
    } else {
        option_constant(p);
    }
}

/// A constant option value as an expression: a string, a number (signed), `TRUE`/`FALSE`; else
/// an error.
fn option_constant(p: &mut Parser<'_>) {
    if p.at(K::STRING) || p.at(K::NUMBER) || p.at_kw(kw::TRUE) || p.at_kw(kw::FALSE) {
        let m = p.start();
        p.bump();
        m.complete(p, K::LITERAL);
    } else if (at_op(p, "+") || at_op(p, "-")) && p.nth(1) == K::NUMBER {
        let m = p.start();
        p.bump();
        let l = p.start();
        p.bump();
        l.complete(p, K::LITERAL);
        m.complete(p, K::PREFIX_EXPR);
    } else {
        p.error(E::UnsupportedFeature);
        missing_expr(p);
    }
}

/// ## m5-t14c: `PARTITION_OF { 'PARTITION' 'OF' QUALIFIED_NAME TABLE_ELEMENT_LIST?
/// PARTITION_BOUND }` at `PARTITION OF` (the server's `PARTITION OF qualified_name
/// OptTypedTableElementList PartitionBoundSpec`).
fn partition_of(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // PARTITION
    p.bump(); // OF
    relation_name(p);
    if p.at(K::L_PAREN) {
        table_elements(p, ElementMode::Typed);
    }
    partition_bound(p);
    m.complete(p, K::PARTITION_OF);
}

/// ## m5-t14c: `OF_TYPE { 'OF' QUALIFIED_NAME TABLE_ELEMENT_LIST? }` at `OF` (a typed table:
/// `OF any_name OptTypedTableElementList`).
fn of_type(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // OF
    if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
        names::qualified_name(p, Pos::ColId);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    if p.at(K::L_PAREN) {
        table_elements(p, ElementMode::Typed);
    }
    m.complete(p, K::OF_TYPE);
}

/// ## m5-t14c: `PARTITION_BOUND { 'FOR' 'VALUES' ('IN' '(' Expr (',' Expr)* ')' | 'FROM' '('
/// datum, … ')' 'TO' '(' datum, … ')' | 'WITH' '(' 'ident' 'number' (',' …)* ')') | 'DEFAULT' }`
/// (the server's `PartitionBoundSpec`): every value an expression node (a range datum's bare
/// `MINVALUE`/`MAXVALUE` its keyword); a hash bound names `MODULUS` and `REMAINDER` once each
/// with an integer (the server's grammar refuses anything else).
pub(crate) fn partition_bound(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::DEFAULT) {
        p.bump();
    } else if p.at_kw(kw::FOR) && p.nth_at_kw(1, kw::VALUES) {
        p.bump(); // FOR
        p.bump(); // VALUES
        if p.eat_kw(kw::IN) {
            bound_values(p, false);
        } else if p.eat_kw(kw::FROM) {
            bound_values(p, true);
            if p.expect_kw(kw::TO) {
                bound_values(p, true);
            }
        } else if p.eat_kw(kw::WITH) {
            hash_bound(p);
        } else {
            p.error(E::UnexpectedToken);
        }
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::PARTITION_BOUND);
}

/// `'(' value (',' value)* ')'` of a partition bound (`range`: a bare `MINVALUE`/`MAXVALUE`
/// is its keyword token), one nesting level.
fn bound_values(p: &mut Parser<'_>, range: bool) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let bare = (p.at_kw(kw::MINVALUE) || p.at_kw(kw::MAXVALUE))
                && matches!(p.nth(1), K::COMMA | K::R_PAREN);
            if range && bare {
                p.bump();
            } else {
                expr_or_missing(p);
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
}

/// `'(' NonReservedWord Iconst (',' …)* ')'` of a hash bound: `MODULUS` and `REMAINDER`, each
/// exactly once (the server's grammar: "unrecognized hash partition bound specification",
/// "… provided more than once", "… must be specified").
fn hash_bound(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        let (mut modulus, mut remainder) = (false, false);
        loop {
            if !non_reserved_word(p, 0) {
                p.error(E::ExpectedIdentifier);
                break;
            }
            let name = names::folded_name(p.current_text());
            let seen = match name.as_deref() {
                Some("modulus") => std::mem::replace(&mut modulus, true),
                Some("remainder") => std::mem::replace(&mut remainder, true),
                _ => true,
            };
            if seen {
                p.error(E::UnexpectedToken);
            }
            ident_token(p);
            if p.at(K::NUMBER) && fits_int4(p.current_text()) {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        if !(modulus && remainder) {
            p.error(E::UnexpectedToken);
        }
        expect_r_paren(p);
    });
}

/// Whether a number token is the server's `ICONST` (an integer the scanner keeps as an `int4`;
/// a larger one lexes as a numeric constant).
pub(crate) fn fits_int4(text: &str) -> bool {
    if !super::types::is_integer(text) {
        return false;
    }
    let t: String = text.chars().filter(|c| *c != '_').collect();
    let b = t.as_bytes();
    let (radix, digits) = if b.len() > 2 && b[0] == b'0' {
        match b[1] {
            b'x' | b'X' => (16, &t[2..]),
            b'o' | b'O' => (8, &t[2..]),
            b'b' | b'B' => (2, &t[2..]),
            _ => (10, t.as_str()),
        }
    } else {
        (10, t.as_str())
    };
    i64::from_str_radix(digits, radix).is_ok_and(|v| v <= i64::from(i32::MAX))
}

/// `INHERITS_CLAUSE { 'INHERITS' '(' QUALIFIED_NAME (',' QUALIFIED_NAME)* ')' }`.
fn inherits(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // INHERITS
    if p.at(K::L_PAREN) {
        p.bump();
        loop {
            if !relation_name(p) {
                break;
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::INHERITS_CLAUSE);
}

/// `PARTITION_SPEC { 'PARTITION' 'BY' 'ident' '(' PARTITION_ELEM (',' PARTITION_ELEM)* ')' }`,
/// the strategy `RANGE`, `LIST` or `HASH` (the server's grammar takes any word; its analysis
/// refuses others: an error here).
fn partition_spec(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // PARTITION
    p.bump(); // BY
    if ["RANGE", "LIST", "HASH"].iter().any(|w| nth_word(p, 0, w)) {
        ident_token(p);
    } else {
        p.error(E::UnexpectedToken);
    }
    if p.at(K::L_PAREN) {
        let _ = p.nest(|p| {
            p.bump(); // (
            loop {
                let e = p.start();
                index_elem(p);
                opclass(p);
                e.complete(p, K::PARTITION_ELEM);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
            expect_r_paren(p);
        });
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::PARTITION_SPEC);
}

/// An operator class name (`NAME_REF`, one part) after an index element, when one is here.
fn opclass(p: &mut Parser<'_>) {
    let reserved_here =
        p.at_kw(kw::ASC) || p.at_kw(kw::DESC) || p.at_kw(kw::NULLS) || p.at_kw(kw::COLLATE);
    if nth_is_name(p, 0) && !reserved_here && nth_name_ok(p, 0, Pos::ColId) {
        if p.nth(1) == K::DOT || p.nth(1) == K::L_PAREN {
            // A qualified operator class or one with parameters.
            p.error(E::UnsupportedFeature);
        }
        names::name_node(p, K::NAME_REF, Pos::ColId);
    }
}

/// How a table element list is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ElementMode {
    /// `CREATE TABLE`: columns, constraints, `LIKE` (or a CTAS's names).
    Table,
    /// `CREATE TYPE … AS (…)`: attributes with a type and an optional `COLLATE`.
    Composite,
    /// `RETURNS TABLE (…)`: names and types.
    Returns,
    /// ## m5-t14c: a partition's or a typed table's `(…)` (`TypedTableElement`): constraints,
    /// and columns without a type (`c [WITH OPTIONS] constraints`).
    Typed,
}

/// `TABLE_ELEMENT_LIST { '(' (TableElement (',' TableElement)*)? ')' }` at `(`, one nesting
/// level.
fn table_elements(p: &mut Parser<'_>, mode: ElementMode) -> Elements {
    let m = p.start();
    let mut els = Elements::default();
    let _ = p.nest(|p| {
        p.bump(); // (
        if p.at(K::R_PAREN) {
            els.empty = true;
            if mode == ElementMode::Returns {
                p.error(E::ExpectedIdentifier);
            }
        } else {
            loop {
                table_element(p, mode, &mut els);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::TABLE_ELEMENT_LIST);
    els
}

/// One element: a `LIKE_TABLE`, a `TABLE_CONSTRAINT` or a `COLUMN_DEF`.
fn table_element(p: &mut Parser<'_>, mode: ElementMode, els: &mut Elements) {
    if mode == ElementMode::Typed {
        if at_table_constraint(p) {
            table_constraint(p);
            return;
        }
        let m = p.start();
        if !name_at(p, K::NAME, Pos::ColId) {
            p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
        }
        if p.at_kw(kw::WITH) && p.nth_at_kw(1, kw::OPTIONS) {
            p.bump();
            p.bump();
        }
        column_constraints(p);
        m.complete(p, K::COLUMN_DEF);
        return;
    }
    if mode == ElementMode::Table {
        if p.at_kw(kw::LIKE) {
            els.defined = true;
            like_table(p);
            return;
        }
        if at_table_constraint(p) {
            els.defined = true;
            table_constraint(p);
            return;
        }
    }
    let m = p.start();
    if !name_at(p, K::NAME, Pos::ColId) {
        p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
    }
    let typed = !(p.at(K::COMMA) || p.at(K::R_PAREN) || p.at_eof());
    if typed {
        els.defined = true;
        type_ref(p);
        match mode {
            ElementMode::Table => column_constraints(p),
            ElementMode::Composite => {
                if p.at_kw(kw::COLLATE) {
                    let c = p.start();
                    collate_constraint(p);
                    c.complete(p, K::COLUMN_CONSTRAINT);
                }
            }
            ElementMode::Returns | ElementMode::Typed => {}
        }
    } else {
        els.untyped = true;
        if mode != ElementMode::Table {
            p.error(E::ExpectedIdentifier);
        }
    }
    m.complete(p, K::COLUMN_DEF);
}

/// Whether a table constraint starts here (`CONSTRAINT`, `CHECK`, `UNIQUE`, `PRIMARY KEY`,
/// `FOREIGN KEY`, `EXCLUDE (`/`EXCLUDE USING`).
fn at_table_constraint(p: &Parser<'_>) -> bool {
    p.at_kw(kw::CONSTRAINT)
        || p.at_kw(kw::CHECK)
        || p.at_kw(kw::UNIQUE)
        || p.at_kw(kw::PRIMARY)
        || p.at_kw(kw::FOREIGN)
        || (p.at_kw(kw::EXCLUDE) && (p.nth(1) == K::L_PAREN || p.nth_at_kw(1, kw::USING)))
}

/// `LIKE_TABLE { 'LIKE' QUALIFIED_NAME LIKE_OPTION* }`, each option `LIKE_OPTION { ('INCLUDING'
/// | 'EXCLUDING') 'ident' }`.
fn like_table(p: &mut Parser<'_>) {
    const OPTIONS: &[&str] = &[
        "COMMENTS",
        "COMPRESSION",
        "CONSTRAINTS",
        "DEFAULTS",
        "GENERATED",
        "IDENTITY",
        "INDEXES",
        "STATISTICS",
        "STORAGE",
        "ALL",
    ];
    let m = p.start();
    p.bump(); // LIKE
    relation_name(p);
    while p.at_kw(kw::INCLUDING) || p.at_kw(kw::EXCLUDING) {
        let o = p.start();
        p.bump();
        if OPTIONS.iter().any(|w| nth_word(p, 0, w)) {
            ident_token(p);
        } else {
            p.error(E::UnexpectedToken);
        }
        o.complete(p, K::LIKE_OPTION);
    }
    m.complete(p, K::LIKE_TABLE);
}

/// A column's constraints (`ColQualList`): `COLUMN_CONSTRAINT { ('CONSTRAINT' NAME)?
/// ColumnConstraintKind }` while one starts here.
fn column_constraints(p: &mut Parser<'_>) {
    let mut collate = false;
    loop {
        if p.at_kw(kw::COLLATE) {
            if collate {
                // The server's grammar: "multiple COLLATE clauses not allowed".
                p.error(E::UnexpectedToken);
            }
            collate = true;
        }
        let named = p.at_kw(kw::CONSTRAINT);
        if !(named || at_column_constraint(p)) {
            return;
        }
        let m = p.start();
        if named {
            p.bump(); // CONSTRAINT
            name_at(p, K::NAME, Pos::ColId);
            if p.at_kw(kw::COLLATE) || !at_column_constraint(p) {
                // `CONSTRAINT c COLLATE x` is not a constraint; a name with nothing after it.
                p.error(E::UnexpectedToken);
                m.complete(p, K::COLUMN_CONSTRAINT);
                return;
            }
        }
        column_constraint_kind(p);
        m.complete(p, K::COLUMN_CONSTRAINT);
    }
}

fn at_column_constraint(p: &Parser<'_>) -> bool {
    (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL))
        || p.at_kw(kw::NULL)
        || p.at_kw(kw::CHECK)
        || p.at_kw(kw::DEFAULT)
        || p.at_kw(kw::GENERATED)
        || p.at_kw(kw::UNIQUE)
        || p.at_kw(kw::PRIMARY)
        || p.at_kw(kw::REFERENCES)
        || p.at_kw(kw::COLLATE)
        || p.at_kw(kw::DEFERRABLE)
        || p.at_kw(kw::INITIALLY)
        || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::DEFERRABLE))
}

/// One `ColumnConstraintKind` node (the caller checked [`at_column_constraint`]).
fn column_constraint_kind(p: &mut Parser<'_>) {
    if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL) {
        let m = p.start();
        p.bump();
        p.bump();
        if p.at_kw(kw::NO) && p.nth_at_kw(1, kw::INHERIT) {
            // PG 18's `NOT NULL NO INHERIT` has no place in the tree.
            p.error(E::UnsupportedFeature);
        }
        m.complete(p, K::NOT_NULL_CONSTRAINT);
    } else if p.at_kw(kw::NULL) {
        let m = p.start();
        p.bump();
        m.complete(p, K::NULL_CONSTRAINT);
    } else if p.at_kw(kw::CHECK) {
        check_constraint(p);
    } else if p.at_kw(kw::DEFAULT) {
        let m = p.start();
        p.bump(); // DEFAULT
        // `DEFAULT b_expr`: a constraint keyword after it is the next constraint.
        if crate::expr::restricted_expr_bp(p, 0).is_none() {
            missing_expr(p);
        }
        m.complete(p, K::DEFAULT_CONSTRAINT);
    } else if p.at_kw(kw::GENERATED) {
        generated(p);
    } else if p.at_kw(kw::UNIQUE) {
        let m = p.start();
        p.bump(); // UNIQUE
        nulls_distinct(p);
        index_params_unsupported(p);
        m.complete(p, K::UNIQUE_CONSTRAINT);
    } else if p.at_kw(kw::PRIMARY) {
        let m = p.start();
        p.bump(); // PRIMARY
        p.expect_kw(kw::KEY);
        index_params_unsupported(p);
        m.complete(p, K::PRIMARY_KEY_CONSTRAINT);
    } else if p.at_kw(kw::REFERENCES) {
        let m = p.start();
        foreign_key_clause(p);
        m.complete(p, K::REFERENCES_CONSTRAINT);
    } else if p.at_kw(kw::COLLATE) {
        collate_constraint(p);
    } else {
        // `DEFERRABLE`/`INITIALLY` after a constraint that has no place for them.
        p.error(E::UnsupportedFeature);
        while p.at_kw(kw::NOT)
            || p.at_kw(kw::DEFERRABLE)
            || p.at_kw(kw::INITIALLY)
            || p.at_kw(kw::DEFERRED)
            || p.at_kw(kw::IMMEDIATE)
        {
            p.bump();
        }
    }
}

/// `COLLATE_CONSTRAINT { 'COLLATE' QUALIFIED_NAME }` at `COLLATE`.
fn collate_constraint(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // COLLATE
    if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
        names::qualified_name(p, Pos::ColId);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    m.complete(p, K::COLLATE_CONSTRAINT);
}

/// `UNIQUE`/`PRIMARY KEY` index parameters on a column (`WITH (…)`, `USING INDEX TABLESPACE`)
/// and constraint attributes have no place in the column's node: an error.
fn index_params_unsupported(p: &mut Parser<'_>) {
    if (p.at_kw(kw::WITH) && p.nth(1) == K::L_PAREN)
        || (p.at_kw(kw::USING) && p.nth_at_kw(1, kw::INDEX))
        || p.at_kw(kw::DEFERRABLE)
        || p.at_kw(kw::INITIALLY)
        || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::DEFERRABLE))
    {
        p.error(E::UnsupportedFeature);
    }
}

/// `NULLS [NOT] DISTINCT` when it is here (tokens of the caller's node).
fn nulls_distinct(p: &mut Parser<'_>) {
    if p.at_kw(kw::NULLS)
        && (p.nth_at_kw(1, kw::DISTINCT)
            || (p.nth_at_kw(1, kw::NOT) && p.nth_at_kw(2, kw::DISTINCT)))
    {
        p.bump();
        p.eat_kw(kw::NOT);
        p.bump();
    }
}

/// `CHECK_CONSTRAINT { 'CHECK' '(' Expr ')' ('NO' 'INHERIT')? ('NOT'? 'ENFORCED')? }`.
fn check_constraint(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // CHECK
    paren_expr_children(p);
    if p.at_kw(kw::NO) && p.nth_at_kw(1, kw::INHERIT) {
        p.bump();
        p.bump();
    }
    enforced(p);
    m.complete(p, K::CHECK_CONSTRAINT);
}

/// PG 18's `[NOT] ENFORCED` when it is here (a known older server: an error).
fn enforced(p: &mut Parser<'_>) {
    let not = p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::ENFORCED);
    if not || p.at_kw(kw::ENFORCED) {
        since(p, PG18);
        if not {
            p.bump();
        }
        p.bump();
    }
}

/// `GENERATED_CONSTRAINT { 'GENERATED' ('ALWAYS' | 'BY' 'DEFAULT') 'AS' ('IDENTITY' | '('
/// Expr ')' ('STORED' | 'VIRTUAL')?) }`. Identity options have no place in the tree (an
/// error); an expression is `ALWAYS` only; before 18 it must be `STORED`.
fn generated(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // GENERATED
    let always = p.eat_kw(kw::ALWAYS);
    if !always {
        if p.at_kw(kw::BY) && p.nth_at_kw(1, kw::DEFAULT) {
            p.bump();
            p.bump();
        } else {
            p.expect_kw(kw::ALWAYS);
        }
    }
    p.expect_kw(kw::AS);
    if p.at_kw(kw::IDENTITY) {
        p.bump();
        if p.at(K::L_PAREN) {
            p.error(E::UnsupportedFeature);
            let _ = p.nest(|p| {
                p.bump();
                crate::grammar::core::finish_group(p);
                expect_r_paren(p);
            });
        }
    } else if p.at(K::L_PAREN) {
        if !always {
            p.error(E::UnexpectedToken);
        }
        paren_expr_children(p);
        if p.at_kw(kw::STORED) {
            p.bump();
        } else {
            if p.at_kw(kw::VIRTUAL) {
                p.bump();
            }
            since(p, PG18);
        }
    } else {
        p.error(E::ExpectedExpression);
    }
    m.complete(p, K::GENERATED_CONSTRAINT);
}

/// `FOREIGN_KEY_CLAUSE { 'REFERENCES' QUALIFIED_NAME COLUMN_LIST? ('MATCH' …)?
/// REFERENTIAL_ACTION* DEFERRABLE? }` at `REFERENCES`.
fn foreign_key_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // REFERENCES
    relation_name(p);
    if p.at(K::L_PAREN) {
        name_list(p, K::COLUMN_LIST, K::NAME_REF);
    }
    if p.at_kw(kw::MATCH) {
        p.bump();
        if p.at_kw(kw::FULL) || p.at_kw(kw::PARTIAL) || p.at_kw(kw::SIMPLE) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    let (mut delete, mut update) = (false, false);
    while p.at_kw(kw::ON) && (p.nth_at_kw(1, kw::DELETE) || p.nth_at_kw(1, kw::UPDATE)) {
        let on_delete = p.nth_at_kw(1, kw::DELETE);
        if (on_delete && delete) || (!on_delete && update) {
            p.error(E::UnexpectedToken);
        }
        delete |= on_delete;
        update |= !on_delete;
        referential_action(p, on_delete);
    }
    if p.at_kw(kw::DEFERRABLE) || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::DEFERRABLE)) {
        deferrable(p);
    } else if p.at_kw(kw::INITIALLY) {
        // `INITIALLY …` without `DEFERRABLE` has no place in the tree.
        p.error(E::UnsupportedFeature);
    }
    if p.at_kw(kw::ENFORCED) || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::ENFORCED)) {
        p.error(E::UnsupportedFeature);
    }
    m.complete(p, K::FOREIGN_KEY_CLAUSE);
}

/// `DEFERRABLE { 'NOT'? 'DEFERRABLE' ('INITIALLY' ('DEFERRED' | 'IMMEDIATE'))? }` at `[NOT]
/// DEFERRABLE`; `NOT DEFERRABLE INITIALLY DEFERRED` is an error (the server's grammar:
/// "constraint declared INITIALLY DEFERRED must be DEFERRABLE").
fn deferrable(p: &mut Parser<'_>) {
    let d = p.start();
    let not = p.eat_kw(kw::NOT);
    p.bump(); // DEFERRABLE
    if p.at_kw(kw::INITIALLY) {
        p.bump();
        if p.at_kw(kw::DEFERRED) {
            if not {
                p.error(E::UnexpectedToken);
            }
            p.bump();
        } else if p.at_kw(kw::IMMEDIATE) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    d.complete(p, K::DEFERRABLE);
}

/// `REFERENTIAL_ACTION { 'ON' ('DELETE' | 'UPDATE') ('CASCADE' | 'RESTRICT' | 'NO' 'ACTION' |
/// 'SET' ('NULL' | 'DEFAULT') COLUMN_LIST?) }` (a column list on `ON DELETE` only).
fn referential_action(p: &mut Parser<'_>, on_delete: bool) {
    let m = p.start();
    p.bump(); // ON
    p.bump(); // DELETE | UPDATE
    if p.at_kw(kw::CASCADE) || p.at_kw(kw::RESTRICT) {
        p.bump();
    } else if p.at_kw(kw::NO) {
        p.bump();
        p.expect_kw(kw::ACTION);
    } else if p.at_kw(kw::SET) && (p.nth_at_kw(1, kw::NULL) || p.nth_at_kw(1, kw::DEFAULT)) {
        p.bump();
        p.bump();
        if p.at(K::L_PAREN) {
            if !on_delete {
                p.error(E::UnexpectedToken);
            }
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        }
    } else {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::REFERENTIAL_ACTION);
}

/// `TABLE_CONSTRAINT { ('CONSTRAINT' NAME)? TableConstraintKind }` (the caller checked
/// [`at_table_constraint`]).
fn table_constraint(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::CONSTRAINT) {
        p.bump();
        name_at(p, K::NAME, Pos::ColId);
    }
    if p.at_kw(kw::CHECK) {
        let c = p.start();
        check_constraint(p);
        if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::VALID) {
            // `NOT VALID` belongs to `ALTER TABLE … ADD`'s node.
            c.complete(p, K::TABLE_CHECK);
            m.complete(p, K::TABLE_CONSTRAINT);
            return;
        }
        c.complete(p, K::TABLE_CHECK);
    } else if p.at_kw(kw::UNIQUE) || p.at_kw(kw::PRIMARY) {
        let unique = p.at_kw(kw::UNIQUE);
        let c = p.start();
        p.bump();
        if unique {
            nulls_distinct(p);
        } else {
            p.expect_kw(kw::KEY);
        }
        if p.at(K::L_PAREN) {
            column_index_list(p);
        } else {
            // `UNIQUE USING INDEX i` (ALTER only) and anything else.
            p.error(E::UnsupportedFeature);
        }
        index_parameters(p, true);
        if p.at_kw(kw::DEFERRABLE)
            || p.at_kw(kw::INITIALLY)
            || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::DEFERRABLE))
        {
            p.error(E::UnsupportedFeature);
        }
        c.complete(
            p,
            if unique {
                K::TABLE_UNIQUE
            } else {
                K::TABLE_PRIMARY_KEY
            },
        );
    } else if p.at_kw(kw::FOREIGN) {
        let c = p.start();
        p.bump(); // FOREIGN
        p.expect_kw(kw::KEY);
        if p.at(K::L_PAREN) {
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        } else {
            p.error(E::UnexpectedToken);
        }
        if p.at_kw(kw::REFERENCES) {
            foreign_key_clause(p);
        } else {
            p.expect_kw(kw::REFERENCES);
        }
        c.complete(p, K::TABLE_FOREIGN_KEY);
    } else {
        // `EXCLUDE …` (its operators have no place in the tree) or a lone `CONSTRAINT name`.
        p.error(E::UnsupportedFeature);
        if p.at_kw(kw::EXCLUDE) {
            p.bump();
            while !matches!(p.current(), K::EOF | K::SEMICOLON | K::COMMA | K::R_PAREN) {
                if p.at(K::L_PAREN) {
                    let _ = p.nest(|p| {
                        p.bump();
                        crate::grammar::core::finish_group(p);
                        expect_r_paren(p);
                    });
                } else {
                    p.bump();
                }
            }
        }
    }
    m.complete(p, K::TABLE_CONSTRAINT);
}

/// `INDEX_COLUMN_LIST { '(' INDEX_COLUMN (',' INDEX_COLUMN)* ')' }` of plain column names (a
/// `UNIQUE`/`PRIMARY KEY` constraint's `columnList`).
fn column_index_list(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let c = p.start();
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
                let r = p.start();
                let q = p.start();
                names::name_node(p, K::NAME_REF, Pos::ColId);
                q.complete(p, K::QUALIFIED_NAME);
                r.complete(p, K::COLUMN_REF);
            } else {
                missing_expr(p);
            }
            c.complete(p, K::INDEX_COLUMN);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        if p.at_kw(kw::WITHOUT) {
            // PG 18's `WITHOUT OVERLAPS`.
            p.error(E::UnsupportedFeature);
        }
        expect_r_paren(p);
    });
    m.complete(p, K::INDEX_COLUMN_LIST);
}

/// `INDEX_PARAMETERS { INCLUDE_CLAUSE? TABLE_OPTION? ('USING' 'INDEX' TABLESPACE_CLAUSE |
/// TABLESPACE_CLAUSE)? }` when any is here (`constraint`: a table constraint's `USING INDEX
/// TABLESPACE`; else `CREATE INDEX`'s `TABLESPACE`).
fn index_parameters(p: &mut Parser<'_>, constraint: bool) {
    let include = p.at_kw(kw::INCLUDE);
    let with = p.at_kw(kw::WITH) && p.nth(1) == K::L_PAREN;
    let ts = if constraint {
        p.at_kw(kw::USING) && p.nth_at_kw(1, kw::INDEX) && p.nth_at_kw(2, kw::TABLESPACE)
    } else {
        p.at_kw(kw::TABLESPACE)
    };
    if !(include || with || ts) {
        return;
    }
    let m = p.start();
    if p.at_kw(kw::INCLUDE) {
        let i = p.start();
        p.bump(); // INCLUDE
        if p.at(K::L_PAREN) {
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        } else {
            p.error(E::UnexpectedToken);
        }
        i.complete(p, K::INCLUDE_CLAUSE);
    }
    if !constraint && p.at_kw(kw::NULLS) {
        // `CREATE INDEX … NULLS [NOT] DISTINCT` has no place in the tree.
        p.error(E::UnsupportedFeature);
        nulls_distinct(p);
    }
    if p.at_kw(kw::WITH) && p.nth(1) == K::L_PAREN {
        with_options(p);
    }
    if constraint {
        if p.at_kw(kw::USING) && p.nth_at_kw(1, kw::INDEX) && p.nth_at_kw(2, kw::TABLESPACE) {
            p.bump();
            p.bump();
            tablespace(p);
        }
    } else if p.at_kw(kw::TABLESPACE) {
        tablespace(p);
    }
    m.complete(p, K::INDEX_PARAMETERS);
}

// ---------------------------------------------------------------- views

/// `CREATE_VIEW_STMT { 'CREATE' OR_REPLACE? ('TEMP' | 'TEMPORARY')? 'RECURSIVE'? 'VIEW'
/// QUALIFIED_NAME COLUMN_ALIAS_LIST? TABLE_OPTION? 'AS' SELECT_STMT CHECK_OPTION? }`.
fn create_view(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    or_replace(p);
    persistence(p);
    let recursive = p.eat_kw(kw::RECURSIVE);
    p.bump(); // VIEW
    relation_name(p);
    if p.at(K::L_PAREN) {
        name_list(p, K::COLUMN_ALIAS_LIST, K::NAME);
    } else if recursive {
        // `CREATE RECURSIVE VIEW` needs its column list.
        p.error(E::UnexpectedToken);
    }
    if p.at_kw(kw::WITH) && p.nth(1) == K::L_PAREN {
        with_options(p);
    }
    view_query(p);
    if p.at_kw(kw::WITH)
        && (p.nth_at_kw(1, kw::CHECK) || p.nth_at_kw(1, kw::CASCADED) || p.nth_at_kw(1, kw::LOCAL))
    {
        let m = p.start();
        p.bump(); // WITH
        if p.at_kw(kw::CASCADED) || p.at_kw(kw::LOCAL) {
            p.bump();
        }
        p.expect_kw(kw::CHECK);
        p.expect_kw(kw::OPTION);
        m.complete(p, K::CHECK_OPTION);
        if recursive {
            // ## m5-t14b-fr1: the server's grammar refuses a check option on a recursive view
            // ("WITH CHECK OPTION not supported on recursive views").
            p.error(E::UnsupportedFeature);
        }
    }
    StmtKind::CreateView
}

/// `'AS' SELECT_STMT` of a view or a materialized view: the server refuses a data-modifying
/// CTE in it ("views must not contain data-modifying statements in WITH"), so none is read at
/// any level (the parser's base is `None`).
fn view_query(p: &mut Parser<'_>) {
    if !p.expect_kw(kw::AS) {
        return;
    }
    if !starts_select(p) {
        p.error(E::UnexpectedToken);
        return;
    }
    let base = p.modifying_cte_base();
    p.set_modifying_cte_base(None);
    select_stmt_node(p);
    p.set_modifying_cte_base(base);
}

/// `CREATE_VIEW_STMT { 'CREATE' 'MATERIALIZED' 'VIEW' IF_NOT_EXISTS? QUALIFIED_NAME
/// COLUMN_ALIAS_LIST? TABLE_OPTION? 'AS' SELECT_STMT ('WITH' 'NO'? 'DATA')? }`.
fn create_matview(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    p.bump(); // MATERIALIZED
    p.bump(); // VIEW
    if_not_exists(p);
    relation_name(p);
    if p.at(K::L_PAREN) {
        name_list(p, K::COLUMN_ALIAS_LIST, K::NAME);
    }
    if p.at_kw(kw::USING) {
        p.error(E::UnsupportedFeature);
        p.bump();
        if nth_is_name(p, 0) {
            p.bump();
        }
    }
    if p.at_kw(kw::WITH) && p.nth(1) == K::L_PAREN {
        with_options(p);
    }
    if p.at_kw(kw::TABLESPACE) {
        // A materialized view's tablespace has no place in the tree.
        p.error(E::UnsupportedFeature);
        p.bump();
        if nth_is_name(p, 0) {
            p.bump();
        }
    }
    view_query(p);
    with_data(p);
    StmtKind::CreateMaterializedView
}

// ---------------------------------------------------------------- CREATE INDEX

/// `CREATE_INDEX_STMT { 'CREATE' 'UNIQUE'? 'INDEX' 'CONCURRENTLY'? IF_NOT_EXISTS? NAME? 'ON'
/// 'ONLY'? QUALIFIED_NAME ('USING' NAME)? INDEX_COLUMN_LIST INDEX_PARAMETERS? WHERE_CLAUSE? }`.
fn create_index(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    p.eat_kw(kw::UNIQUE);
    p.bump(); // INDEX
    p.eat_kw(kw::CONCURRENTLY);
    let ine = if_not_exists(p);
    if !p.at_kw(kw::ON) {
        name_at(p, K::NAME, Pos::ColId);
    } else if ine {
        // `IF NOT EXISTS` needs a name.
        p.error(E::ExpectedIdentifier);
    }
    if p.expect_kw(kw::ON) {
        if p.eat_kw(kw::ONLY) && p.at(K::L_PAREN) {
            p.error(E::UnsupportedFeature);
        }
        relation_name(p);
    }
    if p.at_kw(kw::USING) {
        p.bump();
        name_at(p, K::NAME, Pos::ColId);
    }
    if p.at(K::L_PAREN) {
        index_elements(p);
    } else {
        p.error(E::UnexpectedToken);
    }
    index_parameters(p, false);
    if p.at_kw(kw::WHERE) {
        super::select::expr_clause(p, K::WHERE_CLAUSE);
    }
    StmtKind::CreateIndex
}

/// `INDEX_COLUMN_LIST { '(' INDEX_COLUMN (',' INDEX_COLUMN)* ')' }`, each `INDEX_COLUMN { Expr
/// NAME_REF? ('ASC' | 'DESC')? ('NULLS' ('FIRST' | 'LAST'))? }` (`index_elem`: a column, a
/// windowless call or a parenthesised expression, with `COLLATE` in it, an operator class and
/// the ordering).
fn index_elements(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let c = p.start();
            index_elem(p);
            opclass(p);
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

// ---------------------------------------------------------------- CREATE SCHEMA

/// `CREATE_SCHEMA_STMT { 'CREATE' 'SCHEMA' IF_NOT_EXISTS? NAME? ('AUTHORIZATION' NAME)? Stmt*
/// }`: the elements (`CREATE TABLE|VIEW|INDEX|SEQUENCE|TRIGGER`, `GRANT`) are child statement
/// nodes, read one after the other (no `;` between them).
fn create_schema(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    p.bump(); // SCHEMA
    let ine = if_not_exists(p);
    let mut named = false;
    if !p.at_kw(kw::AUTHORIZATION) {
        named = name_at(p, K::NAME, Pos::ColId);
    }
    if p.at_kw(kw::AUTHORIZATION) {
        p.bump();
        role_spec(p);
    } else if !named {
        p.error(E::ExpectedIdentifier);
    }
    let mut elements = 0;
    while p.at_kw(kw::CREATE) || p.at_kw(kw::GRANT) {
        let m = p.start();
        let kind = if p.at_kw(kw::GRANT) {
            let kind = grant(p);
            if kind == StmtKind::GrantRole {
                // A schema element grants privileges (`GrantStmt`), never roles.
                p.error(E::UnexpectedToken);
            }
            kind
        } else {
            match create_object(p) {
                Some(
                    obj @ (Obj::Table | Obj::View | Obj::Index | Obj::Sequence | Obj::Trigger),
                ) => {
                    let kind = create(p, obj);
                    if kind == StmtKind::CreateTableAs {
                        // `CREATE TABLE … AS` is not a schema element.
                        p.error(E::UnexpectedToken);
                    }
                    kind
                }
                _ => {
                    p.error(E::UnexpectedToken);
                    p.bump(); // CREATE
                    StmtKind::Unknown
                }
            }
        };
        complete_stmt(p, m, kind);
        elements += 1;
    }
    if ine && elements > 0 {
        // The server's grammar: "CREATE SCHEMA IF NOT EXISTS cannot include schema elements".
        p.error(E::UnexpectedToken);
    }
    StmtKind::CreateSchema
}

// ---------------------------------------------------------------- sequences

/// `CREATE_SEQUENCE_STMT { 'CREATE' ('TEMP' | 'TEMPORARY' | 'UNLOGGED')? 'SEQUENCE'
/// IF_NOT_EXISTS? QUALIFIED_NAME SEQUENCE_OPTION* }`.
fn create_sequence(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    persistence(p);
    p.bump(); // SEQUENCE
    if_not_exists(p);
    relation_name(p);
    sequence_options(p);
    StmtKind::CreateSequence
}

/// `SEQUENCE_OPTION`s while one starts here; answers how many.
fn sequence_options(p: &mut Parser<'_>) -> usize {
    let mut n = 0;
    while sequence_option(p) {
        n += 1;
    }
    n
}

/// One `SEQUENCE_OPTION` (`SeqOptElem`) when one starts here.
fn sequence_option(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    if p.at_kw(kw::AS) {
        p.bump();
        type_ref(p);
    } else if p.at_kw(kw::CACHE) || p.at_kw(kw::MAXVALUE) || p.at_kw(kw::MINVALUE) {
        p.bump();
        signed_number(p, false);
    } else if p.at_kw(kw::INCREMENT) {
        p.bump();
        p.eat_kw(kw::BY);
        signed_number(p, false);
    } else if p.at_kw(kw::START) {
        p.bump();
        p.eat_kw(kw::WITH);
        signed_number(p, false);
    } else if p.at_kw(kw::RESTART) {
        p.bump();
        if p.eat_kw(kw::WITH) || nth_signed_number(p, 0) {
            signed_number(p, false);
        }
    } else if p.at_kw(kw::NO)
        && (p.nth_at_kw(1, kw::CYCLE)
            || p.nth_at_kw(1, kw::MAXVALUE)
            || p.nth_at_kw(1, kw::MINVALUE))
    {
        p.bump();
        p.bump();
    } else if p.at_kw(kw::CYCLE) {
        p.bump();
    } else if p.at_kw(kw::OWNED) && p.nth_at_kw(1, kw::BY) {
        p.bump();
        p.bump();
        if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
            names::qualified_name(p, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    } else {
        m.abandon(p);
        if p.at_kw(kw::LOGGED)
            || p.at_kw(kw::UNLOGGED)
            || (p.at_kw(kw::SEQUENCE) && p.nth_at_kw(1, kw::NAME))
        {
            // Options the tree has no place for.
            p.error(E::UnsupportedFeature);
        }
        return false;
    }
    m.complete(p, K::SEQUENCE_OPTION);
    true
}

/// The `ALTER SEQUENCE` row: `ALTER_SEQUENCE_STMT { 'ALTER' 'SEQUENCE' IF_EXISTS?
/// QUALIFIED_NAME SEQUENCE_OPTION+ }`, `RENAME_STMT` or `ALTER_STMT` (`SET SCHEMA`); any
/// other form (`OWNER TO`, `SET LOGGED`: the server's `AlterTableStmt`) is an `UNKNOWN_STMT`.
pub(crate) fn alter_sequence_statement(p: &mut Parser<'_>) -> StmtKind {
    let kind = match alter_target_form(p, 2, false) {
        AlterForm::Rename => rename(p, 2, false, RenameOf::Object),
        AlterForm::SetSchema => set_schema_stmt(p, 2),
        AlterForm::Other if sequence_option_ahead(p) => {
            p.bump(); // ALTER
            p.bump(); // SEQUENCE
            if_exists(p);
            relation_name(p);
            if sequence_options(p) == 0 {
                p.error(E::UnexpectedToken);
            }
            StmtKind::AlterSequence
        }
        _ => {
            p.skip_unknown_statement();
            return StmtKind::Unknown;
        }
    };
    finish_statement(p);
    kind
}

/// Whether `ALTER SEQUENCE [IF EXISTS] name` is followed by a sequence option.
fn sequence_option_ahead(p: &Parser<'_>) -> bool {
    let mut n = 2;
    if p.nth_at_kw(n, kw::IF) && p.nth_at_kw(n + 1, kw::EXISTS) {
        n += 2;
    }
    n += qualified_len(p, n);
    let w = |w: &str| nth_word(p, n, w);
    w("AS")
        || w("CACHE")
        || w("MAXVALUE")
        || w("MINVALUE")
        || w("INCREMENT")
        || w("START")
        || w("RESTART")
        || w("NO")
        || w("CYCLE")
        || (w("OWNED") && nth_word(p, n + 1, "BY"))
}

// ---------------------------------------------------------------- types, domains

/// `CREATE_TYPE_STMT { 'CREATE' 'TYPE' QUALIFIED_NAME 'AS' ('ENUM' ENUM_VALUE_LIST |
/// TABLE_ELEMENT_LIST) }`.
fn create_type(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    p.bump(); // TYPE
    relation_name(p);
    p.expect_kw(kw::AS);
    if p.at_kw(kw::ENUM) {
        p.bump();
        let m = p.start();
        if p.eat(K::L_PAREN) {
            if !p.at(K::R_PAREN) {
                loop {
                    if p.at(K::STRING) {
                        p.bump();
                    } else {
                        p.error(E::UnexpectedToken);
                        break;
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
        m.complete(p, K::ENUM_VALUE_LIST);
        StmtKind::CreateEnumType
    } else {
        if p.at(K::L_PAREN) {
            table_elements(p, ElementMode::Composite);
        } else {
            p.error(E::UnexpectedToken);
        }
        StmtKind::CreateCompositeType
    }
}

/// `CREATE_DOMAIN_STMT { 'CREATE' 'DOMAIN' QUALIFIED_NAME 'AS'? TYPE_REF COLUMN_CONSTRAINT* }`
/// (the constraints a domain takes: `COLLATE`, `DEFAULT`, `NOT NULL`, `NULL`, `CHECK`).
fn create_domain(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    p.bump(); // DOMAIN
    relation_name(p);
    p.eat_kw(kw::AS);
    type_ref(p);
    let mut collate = false;
    loop {
        if p.at_kw(kw::COLLATE) {
            if collate {
                // The server's grammar: "multiple COLLATE clauses not allowed".
                p.error(E::UnexpectedToken);
            }
            collate = true;
        }
        let named = p.at_kw(kw::CONSTRAINT);
        let n = usize::from(named) * 2;
        let at = |p: &Parser<'_>, k| p.nth_at_kw(n, k);
        let ok = (at(p, kw::NOT) && p.nth_at_kw(n + 1, kw::NULL))
            || at(p, kw::NULL)
            || at(p, kw::CHECK)
            || (!named && (at(p, kw::DEFAULT) || at(p, kw::COLLATE)));
        if !ok {
            if named || at_column_constraint(p) {
                p.error(E::UnsupportedFeature);
            }
            break;
        }
        let m = p.start();
        if named {
            p.bump();
            name_at(p, K::NAME, Pos::ColId);
        }
        column_constraint_kind(p);
        m.complete(p, K::COLUMN_CONSTRAINT);
    }
    StmtKind::CreateDomain
}

// ---------------------------------------------------------------- extensions, policies

/// `CREATE_EXTENSION_STMT { 'CREATE' 'EXTENSION' IF_NOT_EXISTS? NAME 'WITH'?
/// EXTENSION_OPTION* }`.
fn create_extension(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    p.bump(); // EXTENSION
    if_not_exists(p);
    name_at(p, K::NAME, Pos::ColId);
    p.eat_kw(kw::WITH);
    loop {
        let m = p.start();
        if p.at_kw(kw::SCHEMA) {
            p.bump();
            name_at(p, K::NAME, Pos::ColId);
        } else if p.at_kw(kw::VERSION) {
            p.bump();
            if p.at(K::STRING) {
                p.bump();
            } else if nth_is_name(p, 0) && non_reserved_word(p, 0) {
                ident_token(p);
            } else {
                p.error(E::UnexpectedToken);
            }
        } else if p.at_kw(kw::CASCADE) {
            p.bump();
        } else {
            m.abandon(p);
            break;
        }
        m.complete(p, K::EXTENSION_OPTION);
    }
    StmtKind::CreateExtension
}

/// `CREATE_POLICY_STMT { 'CREATE' 'POLICY' NAME 'ON' QUALIFIED_NAME ('AS' 'ident')? ('FOR' …)?
/// ('TO' GRANTEE (',' GRANTEE)*)? POLICY_USING? POLICY_CHECK? }` (`AS PERMISSIVE|RESTRICTIVE`:
/// the server's grammar refuses any other word).
fn create_policy(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    p.bump(); // POLICY
    name_at(p, K::NAME, Pos::ColId);
    if p.expect_kw(kw::ON) {
        relation_name(p);
    }
    if p.at_kw(kw::AS) {
        p.bump();
        if nth_word(p, 0, "PERMISSIVE") || nth_word(p, 0, "RESTRICTIVE") {
            ident_token(p);
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    if p.at_kw(kw::FOR) {
        p.bump();
        if p.at_kw(kw::ALL)
            || p.at_kw(kw::SELECT)
            || p.at_kw(kw::INSERT)
            || p.at_kw(kw::UPDATE)
            || p.at_kw(kw::DELETE)
        {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    if p.at_kw(kw::TO) {
        p.bump();
        grantees(p);
    }
    if p.at_kw(kw::USING) {
        let m = p.start();
        p.bump();
        paren_expr_children(p);
        m.complete(p, K::POLICY_USING);
    }
    if p.at_kw(kw::WITH) && p.nth_at_kw(1, kw::CHECK) {
        let m = p.start();
        p.bump();
        p.bump();
        paren_expr_children(p);
        m.complete(p, K::POLICY_CHECK);
    }
    StmtKind::CreatePolicy
}

// ---------------------------------------------------------------- functions, procedures

/// `CREATE_FUNCTION_STMT { 'CREATE' OR_REPLACE? 'FUNCTION' QUALIFIED_NAME PARAM_LIST
/// RETURNS_CLAUSE? (ROUTINE_OPTION | ROUTINE_BODY)* }` and `CREATE_PROCEDURE_STMT` (no
/// `RETURNS`). The body is one string token (`AS '…'`, `AS $$…$$`, D-04) or `RETURN e`;
/// `BEGIN ATOMIC … END` has no place in the tree (an error).
fn create_routine(p: &mut Parser<'_>, procedure: bool) -> StmtKind {
    p.bump(); // CREATE
    or_replace(p);
    p.bump(); // FUNCTION | PROCEDURE
    routine_name(p);
    let mut outputs = false;
    if p.at(K::L_PAREN) {
        outputs = param_list(p, true);
    } else {
        p.error(E::UnexpectedToken);
    }
    if !procedure && p.at_kw(kw::RETURNS) && returns_clause(p) && outputs {
        // ## m5-t14b-fr1: the server's grammar ("OUT and INOUT arguments aren't allowed in TABLE
        // functions").
        p.error(E::UnexpectedToken);
    }
    let mut body = false;
    loop {
        if p.at_kw(kw::AS) || p.at_kw(kw::RETURN) {
            if body {
                p.error(E::UnexpectedToken);
            }
            body = true;
            routine_body(p);
        } else if p.at_kw(kw::BEGIN) && p.nth_at_kw(1, kw::ATOMIC) {
            p.error(E::UnsupportedFeature);
            p.skip_unknown_statement();
            break;
        } else if !routine_option(p) {
            break;
        }
    }
    if procedure {
        StmtKind::CreateProcedure
    } else {
        StmtKind::CreateFunction
    }
}

/// A routine's name (`func_name`: a `type_function_name`, or a qualified `ColId`).
fn routine_name(p: &mut Parser<'_>) {
    let len = qualified_len(p, 0);
    if len == 0 {
        p.error(E::ExpectedIdentifier);
        return;
    }
    names::qualified_name(p, if len == 1 { Pos::TypeFunc } else { Pos::ColId });
}

/// `PARAM_LIST { '(' (PARAM (',' PARAM)*)? ')' }` at `(`, one nesting level (`defaults`: a
/// parameter may have `DEFAULT e` or `= e`); answers whether a parameter is an output (`OUT`,
/// `INOUT`, `IN OUT`).
pub(crate) fn param_list(p: &mut Parser<'_>, defaults: bool) -> bool {
    let m = p.start();
    let mut outputs = false;
    let _ = p.nest(|p| {
        p.bump(); // (
        if !p.at(K::R_PAREN) {
            loop {
                outputs |= param(p, defaults);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::PARAM_LIST);
    outputs
}

/// Whether the token `n` ahead is a parameter mode word (`IN`, `OUT`, `INOUT`, `VARIADIC`).
fn nth_mode(p: &Parser<'_>, n: usize) -> bool {
    ["IN", "OUT", "INOUT", "VARIADIC"]
        .iter()
        .any(|w| nth_word(p, n, w))
}

/// The mode words at the current token (`IN [OUT]`, `OUT`, `INOUT`, `VARIADIC`): `None` when
/// none, else whether the mode is an output.
fn param_mode(p: &mut Parser<'_>) -> Option<bool> {
    if !nth_mode(p, 0) {
        return None;
    }
    let in_ = nth_word(p, 0, "IN");
    let mut output = nth_word(p, 0, "OUT") || nth_word(p, 0, "INOUT");
    p.bump();
    if in_ && nth_word(p, 0, "OUT") {
        output = true;
        p.bump();
    }
    Some(output)
}

/// `PARAM { mode? NAME? mode? TYPE_REF PARAM_DEFAULT? }` (`func_arg`: `[mode] [name] type`
/// or `name mode type`): a name is a `type_function_name` followed by the start of a type.
fn param(p: &mut Parser<'_>, defaults: bool) -> bool {
    let m = p.start();
    let mut mode = param_mode(p);
    if param_name_ahead(p) {
        names::name_node(p, K::NAME, Pos::TypeFunc);
        if mode.is_none() {
            mode = param_mode(p);
        }
    }
    type_ref(p);
    if defaults && (p.at_kw(kw::DEFAULT) || at_op(p, "=")) {
        let d = p.start();
        p.bump();
        expr_or_missing(p);
        d.complete(p, K::PARAM_DEFAULT);
    }
    m.complete(p, K::PARAM);
    mode == Some(true)
}

/// Whether a parameter name starts here: a name, then a type's first word (not a type of
/// several keywords such as `double precision`, `character varying`, `timestamp with time
/// zone`) or a mode word.
fn param_name_ahead(p: &Parser<'_>) -> bool {
    if !nth_is_name(p, 0) || multi_word_len(p) > 0 {
        return false;
    }
    if nth_mode(p, 1) {
        return true;
    }
    match p.nth(1) {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => !matches!(
            names::nth_category(p, 1),
            Some(sql_dialect::KwCategory::Reserved)
        ),
        _ => false,
    }
}

/// `RETURNS_CLAUSE { 'RETURNS' ('SETOF'? TYPE_REF | 'TABLE' TABLE_ELEMENT_LIST) }`.
/// Answers whether it is `RETURNS TABLE (…)`.
fn returns_clause(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    p.bump(); // RETURNS
    let table = p.at_kw(kw::TABLE) && p.nth(1) == K::L_PAREN;
    if table {
        p.bump();
        table_elements(p, ElementMode::Returns);
    } else {
        p.eat_kw(kw::SETOF);
        type_ref(p);
    }
    m.complete(p, K::RETURNS_CLAUSE);
    table
}

/// `ROUTINE_BODY { 'AS' 'string' (',' 'string')? | 'RETURN' Expr }` (one string token, D-04).
fn routine_body(p: &mut Parser<'_>) {
    let m = p.start();
    if p.eat_kw(kw::RETURN) {
        expr_or_missing(p);
    } else {
        p.bump(); // AS
        if matches!(p.current(), K::STRING | K::DOLLAR_STRING) {
            p.bump();
            if p.eat(K::COMMA) {
                if matches!(p.current(), K::STRING | K::DOLLAR_STRING) {
                    p.bump();
                } else {
                    p.error(E::UnexpectedToken);
                }
            }
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    m.complete(p, K::ROUTINE_BODY);
}

/// One `ROUTINE_OPTION` when one starts here (`createfunc_opt_item`, `common_func_opt_item`).
fn routine_option(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    let w = |p: &Parser<'_>, s: &str| nth_word(p, 0, s);
    if p.at_kw(kw::LANGUAGE) {
        p.bump();
        if nth_is_name(p, 0) && non_reserved_word(p, 0) {
            let n = p.start();
            ident_token(p);
            n.complete(p, K::NAME);
        } else {
            // `LANGUAGE 'sql'`, a string: no place in the tree.
            p.error(E::UnsupportedFeature);
            if p.at(K::STRING) {
                p.bump();
            }
        }
    } else if [
        "IMMUTABLE",
        "STABLE",
        "VOLATILE",
        "STRICT",
        "LEAKPROOF",
        "WINDOW",
    ]
    .iter()
    .any(|s| w(p, s))
    {
        ident_token(p);
    } else if w(p, "NOT") && nth_word(p, 1, "LEAKPROOF") {
        ident_token(p);
        ident_token(p);
    } else if w(p, "CALLED") {
        // CALLED ON NULL INPUT
        ident_token(p);
        words_or_error(p, &["ON", "NULL", "INPUT"]);
    } else if w(p, "RETURNS") && nth_word(p, 1, "NULL") {
        // RETURNS NULL ON NULL INPUT
        ident_token(p);
        words_or_error(p, &["NULL", "ON", "NULL", "INPUT"]);
    } else if w(p, "EXTERNAL") || w(p, "SECURITY") {
        if w(p, "EXTERNAL") {
            ident_token(p);
        }
        if w(p, "SECURITY") {
            ident_token(p);
            if w(p, "DEFINER") || w(p, "INVOKER") {
                ident_token(p);
            } else {
                p.error(E::UnexpectedToken);
            }
        } else {
            p.error(E::UnexpectedToken);
        }
    } else if w(p, "PARALLEL") {
        ident_token(p);
        if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
            ident_token(p);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    } else if w(p, "COST") || w(p, "ROWS") {
        p.bump();
        if p.at(K::NUMBER) {
            p.bump();
        } else {
            p.error(E::UnsupportedFeature);
        }
    } else if w(p, "SUPPORT") {
        ident_token(p);
        if nth_is_name(p, 0) && p.nth(1) != K::DOT && nth_name_ok(p, 0, Pos::ColId) {
            ident_token(p);
        } else {
            p.error(E::UnsupportedFeature);
        }
    } else if p.at_kw(kw::SET) {
        p.bump();
        super::utility::set_assignment(p, true);
    } else if w(p, "RESET") {
        ident_token(p);
        if p.at_kw(kw::ALL)
            || (nth_is_name(p, 0) && p.nth(1) != K::DOT && nth_name_ok(p, 0, Pos::ColId))
        {
            ident_token(p);
        } else {
            p.error(E::UnsupportedFeature);
        }
    } else {
        m.abandon(p);
        if w(p, "TRANSFORM") {
            p.error(E::UnsupportedFeature);
        }
        return false;
    }
    m.complete(p, K::ROUTINE_OPTION);
    true
}

/// The words `ws` in order as `IDENT`s; the first missing one is an error.
fn words_or_error(p: &mut Parser<'_>, ws: &[&str]) {
    for w in ws {
        if nth_word(p, 0, w) {
            ident_token(p);
        } else {
            p.error(E::UnexpectedToken);
            return;
        }
    }
}

// ---------------------------------------------------------------- triggers

/// `CREATE_TRIGGER_STMT { 'CREATE' OR_REPLACE? 'CONSTRAINT'? 'TRIGGER' QUALIFIED_NAME
/// TRIGGER_TIMING TRIGGER_EVENT ('OR' TRIGGER_EVENT)* 'ON' QUALIFIED_NAME ('FROM'
/// QUALIFIED_NAME)? DEFERRABLE? REFERENCING_CLAUSE? ('FOR' 'EACH'? ('ROW' | 'STATEMENT'))?
/// ('WHEN' '(' Expr ')')? TRIGGER_ACTION }`. A constraint trigger is `AFTER … FOR EACH ROW`
/// with no `REFERENCING`; a plain one has no `FROM` and no deferrable clause (the server's
/// grammar). A missing name keeps an empty `QUALIFIED_NAME` placeholder, so the table is never
/// read in its place (T3 carry M3).
fn create_trigger(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CREATE
    let replace = or_replace(p);
    if replace && p.at_kw(kw::CONSTRAINT) {
        // The server's grammar: "CREATE OR REPLACE CONSTRAINT TRIGGER is not supported".
        p.error(E::UnsupportedFeature);
    }
    let constraint = p.eat_kw(kw::CONSTRAINT);
    p.bump(); // TRIGGER
    if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) && p.nth(1) != K::DOT {
        let q = p.start();
        names::name_node(p, K::NAME_REF, Pos::ColId);
        q.complete(p, K::QUALIFIED_NAME);
    } else {
        p.error(E::ExpectedIdentifier);
        let q = p.start();
        q.complete(p, K::QUALIFIED_NAME);
    }
    // Timing.
    let t = p.start();
    let after = p.at_kw(kw::AFTER);
    if p.at_kw(kw::BEFORE) || after {
        p.bump();
        t.complete(p, K::TRIGGER_TIMING);
    } else if p.at_kw(kw::INSTEAD) && p.nth_at_kw(1, kw::OF) {
        p.bump();
        p.bump();
        t.complete(p, K::TRIGGER_TIMING);
    } else {
        t.abandon(p);
        p.expect_kw(kw::BEFORE);
    }
    if constraint && !after {
        p.error(E::UnexpectedToken);
    }
    // Events (each at most once: the server's grammar refuses "duplicate trigger events").
    let mut seen: Vec<&'static str> = Vec::new();
    loop {
        let event = ["INSERT", "DELETE", "TRUNCATE", "UPDATE"]
            .into_iter()
            .find(|w| nth_word(p, 0, w));
        if let Some(e) = event {
            if seen.contains(&e) {
                p.error(E::UnexpectedToken);
            }
            seen.push(e);
        }
        trigger_event(p);
        if !p.eat_kw(kw::OR) {
            break;
        }
    }
    if p.expect_kw(kw::ON) {
        relation_name(p);
    }
    if constraint {
        if p.at_kw(kw::FROM) {
            p.bump();
            relation_name(p);
        }
        if p.at_kw(kw::DEFERRABLE) || (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::DEFERRABLE)) {
            deferrable(p);
        } else if p.at_kw(kw::INITIALLY) {
            p.error(E::UnsupportedFeature);
        }
    } else if p.at_kw(kw::REFERENCING) {
        referencing(p);
    }
    let mut each_row = false;
    if p.at_kw(kw::FOR) {
        p.bump();
        p.eat_kw(kw::EACH);
        if p.at_kw(kw::ROW) {
            each_row = true;
            p.bump();
        } else if p.at_kw(kw::STATEMENT) {
            p.bump();
        } else {
            p.expect_kw(kw::ROW);
        }
    }
    if constraint && !each_row {
        // A constraint trigger is `FOR EACH ROW`.
        p.error(E::UnexpectedToken);
    }
    if p.at_kw(kw::WHEN) {
        p.bump();
        paren_expr_children(p);
    }
    trigger_action(p);
    StmtKind::CreateTrigger
}

/// `TRIGGER_EVENT { 'INSERT' | 'DELETE' | 'TRUNCATE' | 'UPDATE' ('OF' NAME_REF (',' NAME_REF)*)? }`.
fn trigger_event(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::INSERT) || p.at_kw(kw::DELETE) || p.at_kw(kw::TRUNCATE) {
        p.bump();
    } else if p.at_kw(kw::UPDATE) {
        p.bump();
        if p.eat_kw(kw::OF) {
            loop {
                name_at(p, K::NAME_REF, Pos::ColId);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
    } else {
        m.abandon(p);
        p.expect_kw(kw::INSERT);
        return;
    }
    m.complete(p, K::TRIGGER_EVENT);
}

/// `REFERENCING_CLAUSE { 'REFERENCING' (('OLD' | 'NEW') 'TABLE' 'AS'? NAME)+ }` (`ROW` has no
/// place in the tree: an error).
fn referencing(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // REFERENCING
    let mut any = false;
    while p.at_kw(kw::OLD) || p.at_kw(kw::NEW) {
        any = true;
        p.bump();
        if p.at_kw(kw::TABLE) {
            p.bump();
        } else {
            p.error(E::UnsupportedFeature);
            p.eat_kw(kw::ROW);
        }
        p.eat_kw(kw::AS);
        name_at(p, K::NAME, Pos::ColId);
    }
    if !any {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::REFERENCING_CLAUSE);
}

/// `TRIGGER_ACTION { 'EXECUTE' ('FUNCTION' | 'PROCEDURE') CALL_EXPR }`, the call's arguments
/// constants or words (`TriggerFuncArgs`: an integer, a decimal, a string or a `ColLabel`).
fn trigger_action(p: &mut Parser<'_>) {
    let m = p.start();
    if !p.expect_kw(kw::EXECUTE) {
        m.abandon(p);
        return;
    }
    if p.at_kw(kw::FUNCTION) || p.at_kw(kw::PROCEDURE) {
        p.bump();
    } else {
        p.expect_kw(kw::FUNCTION);
    }
    let c = p.start();
    routine_name(p);
    let a = p.start();
    if p.at(K::L_PAREN) {
        let _ = p.nest(|p| {
            p.bump(); // (
            if !p.at(K::R_PAREN) {
                loop {
                    let arg = p.start();
                    match p.current() {
                        K::NUMBER | K::STRING => {
                            let l = p.start();
                            p.bump();
                            l.complete(p, K::LITERAL);
                        }
                        K::WORD | K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => {
                            let r = p.start();
                            let q = p.start();
                            let n = p.start();
                            ident_token(p);
                            n.complete(p, K::NAME_REF);
                            q.complete(p, K::QUALIFIED_NAME);
                            r.complete(p, K::COLUMN_REF);
                        }
                        _ => {
                            missing_expr(p);
                        }
                    }
                    arg.complete(p, K::ARG);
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
    a.complete(p, K::ARG_LIST);
    c.complete(p, K::CALL_EXPR);
    m.complete(p, K::TRIGGER_ACTION);
}

// ---------------------------------------------------------------- ALTER

/// What an `ALTER kind [IF EXISTS] [ONLY] name [*]` continues with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlterForm {
    Rename,
    SetSchema,
    /// `SET SCHEMA` after `ONLY` or `*` (no place in the tree).
    Other,
    /// No name after the kind.
    Missing,
}

/// The form of `ALTER` + `kind_len` kind words: `RENAME`, `SET SCHEMA` or anything else.
fn alter_target_form(p: &Parser<'_>, kind_len: usize, relation: bool) -> AlterForm {
    let mut n = kind_len;
    if p.nth_at_kw(n, kw::IF) && p.nth_at_kw(n + 1, kw::EXISTS) {
        n += 2;
    }
    let len = if relation {
        relation_expr_len(p, n)
    } else {
        qualified_len(p, n)
    };
    if len == 0 {
        return AlterForm::Missing;
    }
    let plain = len == qualified_len(p, n);
    n += len;
    if nth_word(p, n, "RENAME") {
        AlterForm::Rename
    } else if plain && nth_word(p, n, "SET") && nth_word(p, n + 1, "SCHEMA") {
        AlterForm::SetSchema
    } else {
        AlterForm::Other
    }
}

/// The `ALTER TABLE` row: `ALTER_TABLE_STMT`, `RENAME_STMT` or `ALTER_STMT` (`SET SCHEMA`).
pub(crate) fn alter_table_statement(p: &mut Parser<'_>) -> StmtKind {
    if nth_word(p, 2, "ALL") && nth_word(p, 3, "IN") {
        // `ALTER TABLE ALL IN TABLESPACE …` (`AlterTableMoveAllStmt`).
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    let kind = match alter_target_form(p, 2, true) {
        AlterForm::Rename => rename(p, 2, true, RenameOf::Table),
        AlterForm::SetSchema => set_schema_stmt(p, 2),
        _ => alter_table(p),
    };
    finish_statement(p);
    kind
}

/// The `ALTER` row (every other kind): `ALTER VIEW|MATERIALIZED VIEW|INDEX|SCHEMA|TYPE|DOMAIN
/// … RENAME …` (`RENAME_STMT`) and `ALTER VIEW|MATERIALIZED VIEW|TYPE|DOMAIN … SET SCHEMA s`
/// (`ALTER_STMT`); any other `ALTER` is an `UNKNOWN_STMT`.
pub(crate) fn alter_statement(p: &mut Parser<'_>) -> StmtKind {
    let (kind_len, column_rename, set_schema, if_exists_ok) = if nth_word(p, 1, "VIEW") {
        (1, true, true, true)
    } else if nth_word(p, 1, "MATERIALIZED") && nth_word(p, 2, "VIEW") {
        (2, true, true, true)
    } else if nth_word(p, 1, "INDEX") {
        (1, false, false, true)
    } else if nth_word(p, 1, "SCHEMA") {
        (1, false, false, false)
    } else if nth_word(p, 1, "TYPE") || nth_word(p, 1, "DOMAIN") {
        (1, false, true, false)
    } else {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    let has_if = p.nth_at_kw(1 + kind_len, kw::IF);
    let form = alter_target_form(p, 1 + kind_len, false);
    let kind = match form {
        _ if has_if && !if_exists_ok => None,
        AlterForm::Rename => {
            // Only a relation renames a column or a constraint; a schema's name is one part.
            let at = rename_word_at(p, 1 + kind_len);
            let what_ok = column_rename || nth_word(p, at + 1, "TO");
            let schema_one_part = !nth_word(p, 1, "SCHEMA") || qualified_len(p, 1 + kind_len) == 1;
            let of = if column_rename {
                RenameOf::View
            } else {
                RenameOf::Object
            };
            (what_ok && schema_one_part).then(|| rename(p, 1 + kind_len, false, of))
        }
        AlterForm::SetSchema if set_schema => Some(set_schema_stmt(p, 1 + kind_len)),
        _ => None,
    };
    let Some(kind) = kind else {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    finish_statement(p);
    kind
}

/// The position of `RENAME` after `ALTER` + kind words + `[IF EXISTS]` + a name.
fn rename_word_at(p: &Parser<'_>, kind_end: usize) -> usize {
    let mut n = kind_end;
    if p.nth_at_kw(n, kw::IF) && p.nth_at_kw(n + 1, kw::EXISTS) {
        n += 2;
    }
    n + qualified_len(p, n)
}

/// What an `ALTER … RENAME` may rename besides the object itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameOf {
    /// A table: a column or a constraint.
    Table,
    /// A view or a materialized view: a column.
    View,
    /// Anything else: only the object (`RENAME TO`).
    Object,
}

/// `RENAME_STMT { 'ALTER' OBJECT_KIND IF_EXISTS? 'ONLY'? QUALIFIED_NAME '*'? 'RENAME'
/// (('COLUMN' | 'CONSTRAINT')? NAME_REF)? 'TO' NAME }` (`kind_end`: the position after the
/// kind words; `relation`: `ONLY` and `*` allowed, as `ALTER TABLE`'s `relation_expr`).
fn rename(p: &mut Parser<'_>, kind_end: usize, relation: bool, of: RenameOf) -> StmtKind {
    p.bump(); // ALTER
    object_kind(p, kind_end - 1);
    if_exists(p);
    let only = relation && p.eat_kw(kw::ONLY);
    relation_name(p);
    if relation && at_op(p, "*") {
        if only {
            // ## m5-t14b-fr1: `ONLY t *` is not a `relation_expr`.
            p.error(E::UnexpectedToken);
        }
        p.bump();
    }
    p.bump(); // RENAME
    if !p.at_kw(kw::TO) {
        let constraint = p.at_kw(kw::CONSTRAINT);
        if (constraint && of != RenameOf::Table) || of == RenameOf::Object {
            p.error(E::UnexpectedToken);
        }
        if p.at_kw(kw::COLUMN) || constraint {
            p.bump();
        }
        name_at(p, K::NAME_REF, Pos::ColId);
    }
    if p.expect_kw(kw::TO) {
        name_at(p, K::NAME, Pos::ColId);
    }
    StmtKind::Rename
}

/// `ALTER_STMT { 'ALTER' OBJECT_KIND IF_EXISTS? QUALIFIED_NAME SET_SCHEMA }`.
fn set_schema_stmt(p: &mut Parser<'_>, kind_end: usize) -> StmtKind {
    p.bump(); // ALTER
    object_kind(p, kind_end - 1);
    if_exists(p);
    relation_name(p);
    let m = p.start();
    p.bump(); // SET
    p.bump(); // SCHEMA
    name_at(p, K::NAME, Pos::ColId);
    m.complete(p, K::SET_SCHEMA);
    StmtKind::AlterOther
}

/// `ALTER_TABLE_STMT { 'ALTER' 'TABLE' IF_EXISTS? 'ONLY'? QUALIFIED_NAME '*'? AlterAction (','
/// AlterAction)* }`.
fn alter_table(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // ALTER
    p.bump(); // TABLE
    if_exists(p);
    let only = p.eat_kw(kw::ONLY);
    relation_name(p);
    if at_op(p, "*") {
        if only {
            // ## m5-t14b-fr1: `ONLY t *` is not a `relation_expr`.
            p.error(E::UnexpectedToken);
        }
        p.bump();
    }
    loop {
        alter_action(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    StmtKind::AlterTable
}

/// One `ALTER TABLE` subcommand: `ADD_COLUMN`, `ADD_CONSTRAINT`, `DROP_COLUMN`,
/// `DROP_CONSTRAINT`, `ALTER_COLUMN`, `OWNER_TO`, or an `UNKNOWN_ALTER_ACTION` (every token to
/// the next `,` at this level; Strict rejects it).
fn alter_action(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::ADD) {
        p.bump();
        let column_kw = p.at_kw(kw::COLUMN);
        if !column_kw && at_table_constraint(p) {
            let named = usize::from(p.at_kw(kw::CONSTRAINT)) * 2;
            let validatable = p.nth_at_kw(named, kw::CHECK) || p.nth_at_kw(named, kw::FOREIGN);
            table_constraint(p);
            if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::VALID) {
                if !validatable {
                    // The server's grammar: only CHECK and FOREIGN KEY constraints are `NOT
                    // VALID` ("… constraints cannot be marked NOT VALID").
                    p.error(E::UnexpectedToken);
                }
                p.bump();
                p.bump();
            }
            m.complete(p, K::ADD_CONSTRAINT);
            return;
        }
        p.eat_kw(kw::COLUMN);
        if_not_exists(p);
        let c = p.start();
        name_at(p, K::NAME, Pos::ColId);
        type_ref(p);
        column_constraints(p);
        c.complete(p, K::COLUMN_DEF);
        m.complete(p, K::ADD_COLUMN);
        return;
    }
    if p.at_kw(kw::DROP) {
        if p.nth_at_kw(1, kw::CONSTRAINT) {
            p.bump();
            p.bump();
            if_exists(p);
            name_at(p, K::NAME_REF, Pos::ColId);
            drop_behavior(p);
            m.complete(p, K::DROP_CONSTRAINT);
            return;
        }
        let col = usize::from(p.nth_at_kw(1, kw::COLUMN));
        let ife = p.nth_at_kw(1 + col, kw::IF) && p.nth_at_kw(2 + col, kw::EXISTS);
        let name_at_n = 1 + col + 2 * usize::from(ife);
        if nth_is_name(p, name_at_n) && nth_name_ok(p, name_at_n, Pos::ColId) {
            p.bump(); // DROP
            p.eat_kw(kw::COLUMN);
            if_exists(p);
            names::name_node(p, K::NAME_REF, Pos::ColId);
            drop_behavior(p);
            m.complete(p, K::DROP_COLUMN);
            return;
        }
    }
    if p.at_kw(kw::ALTER) {
        let col = usize::from(p.nth_at_kw(1, kw::COLUMN));
        let n = 2 + col;
        let w = |s: &str| nth_word(p, n, s);
        let known = w("TYPE")
            || (w("SET") && nth_word(p, n + 1, "DATA") && nth_word(p, n + 2, "TYPE"))
            || (w("SET") && nth_word(p, n + 1, "DEFAULT"))
            || (w("DROP") && nth_word(p, n + 1, "DEFAULT"))
            || ((w("SET") || w("DROP")) && nth_word(p, n + 1, "NOT") && nth_word(p, n + 2, "NULL"));
        if known && nth_is_name(p, 1 + col) && nth_name_ok(p, 1 + col, Pos::ColId) {
            p.bump(); // ALTER
            p.eat_kw(kw::COLUMN);
            names::name_node(p, K::NAME_REF, Pos::ColId);
            alter_column_action(p);
            m.complete(p, K::ALTER_COLUMN);
            return;
        }
    }
    if p.at_kw(kw::OWNER) && p.nth_at_kw(1, kw::TO) {
        p.bump();
        p.bump();
        role_spec(p);
        m.complete(p, K::OWNER_TO);
        return;
    }
    // Anything else (`SET TABLESPACE`, `ENABLE TRIGGER`, `ATTACH PARTITION`, …).
    let mut level = 0u32;
    let from = p.pos();
    loop {
        match p.current() {
            K::EOF | K::SEMICOLON => break,
            K::COMMA | K::R_PAREN if level == 0 => break,
            K::L_PAREN => level += 1,
            K::R_PAREN => level -= 1,
            _ => {}
        }
        p.bump();
    }
    if p.pos() == from {
        p.error(E::UnexpectedToken);
    }
    m.complete(p, K::UNKNOWN_ALTER_ACTION);
}

/// `ALTER_COLUMN_ACTION { ('SET' 'DATA')? 'TYPE' TYPE_REF COLLATE_CONSTRAINT? ('USING' Expr)? |
/// 'SET' 'DEFAULT' Expr | 'DROP' 'DEFAULT' | ('SET' | 'DROP') 'NOT' 'NULL' }`.
fn alter_column_action(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::TYPE) || p.nth_at_kw(1, kw::DATA) {
        if p.at_kw(kw::SET) {
            p.bump();
            p.bump();
        }
        p.bump(); // TYPE
        type_ref(p);
        if p.at_kw(kw::COLLATE) {
            collate_constraint(p);
        }
        if p.eat_kw(kw::USING) {
            expr_or_missing(p);
        }
    } else if p.nth_at_kw(1, kw::DEFAULT) {
        let set = p.at_kw(kw::SET);
        p.bump();
        p.bump();
        if set {
            expr_or_missing(p);
        }
    } else {
        p.bump(); // SET | DROP
        p.bump(); // NOT
        p.bump(); // NULL
    }
    m.complete(p, K::ALTER_COLUMN_ACTION);
}

// ---------------------------------------------------------------- DROP, TRUNCATE, COMMENT

/// How a dropped or commented object is named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Naming {
    /// A qualified name (`any_name`).
    Any,
    /// One `ColId` (`name`).
    Plain,
    /// A routine with its argument types (`function_with_argtypes`).
    Routine,
    /// `name ON table` (`TRIGGER`, `POLICY`, `RULE`, `CONSTRAINT`).
    OnTable,
    /// `COLUMN table.column`.
    Column,
}

/// The object kind words at `n` (`TABLE`, `MATERIALIZED VIEW`, …) the `DROP` and `COMMENT`
/// rules read, with their count and naming; `None` for any other.
fn object_kind_at(p: &Parser<'_>, n: usize, comment: bool) -> Option<(usize, Naming)> {
    let w = |s: &str| nth_word(p, n, s);
    Some(if w("MATERIALIZED") && nth_word(p, n + 1, "VIEW") {
        (2, Naming::Any)
    } else if w("TABLE") || w("VIEW") || w("INDEX") || w("SEQUENCE") || w("TYPE") || w("DOMAIN") {
        (1, Naming::Any)
    } else if w("SCHEMA") || w("EXTENSION") {
        (1, Naming::Plain)
    } else if w("FUNCTION") || w("PROCEDURE") || w("ROUTINE") {
        (1, Naming::Routine)
    } else if w("TRIGGER") || w("POLICY") || w("RULE") {
        (1, Naming::OnTable)
    } else if comment && w("COLUMN") {
        (1, Naming::Column)
    } else if comment && w("CONSTRAINT") {
        (1, Naming::OnTable)
    } else if comment && (w("DATABASE") || w("ROLE")) {
        (1, Naming::Plain)
    } else {
        return None;
    })
}

/// The `DROP` row: `DROP_STMT { 'DROP' OBJECT_KIND 'CONCURRENTLY'? IF_EXISTS? DROP_TARGET (','
/// DROP_TARGET)* ('ON' QUALIFIED_NAME)? ('CASCADE' | 'RESTRICT')? }` for the kinds of
/// [`object_kind_at`]; any other `DROP` (`DATABASE`, `ROLE`, `OWNED`, …: other statements) is
/// an `UNKNOWN_STMT`.
pub(crate) fn drop_statement(p: &mut Parser<'_>) -> StmtKind {
    let Some((len, naming)) = object_kind_at(p, 1, false) else {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    p.bump(); // DROP
    let index = nth_word(p, 0, "INDEX");
    object_kind(p, len);
    let concurrently = index && p.eat_kw(kw::CONCURRENTLY);
    if_exists(p);
    let mut targets = 0;
    loop {
        drop_target(p, naming);
        targets += 1;
        if naming == Naming::OnTable || !p.eat(K::COMMA) {
            break;
        }
    }
    if naming == Naming::OnTable && p.expect_kw(kw::ON) {
        relation_name(p);
    }
    if concurrently && (targets > 1 || p.at_kw(kw::CASCADE)) {
        // The server's grammar: one index, no CASCADE.
        p.error(E::UnexpectedToken);
    }
    drop_behavior(p);
    finish_statement(p);
    StmtKind::Drop
}

/// `DROP_TARGET { QUALIFIED_NAME PARAM_LIST? }`.
fn drop_target(p: &mut Parser<'_>, naming: Naming) {
    let m = p.start();
    match naming {
        Naming::Any | Naming::Routine | Naming::Column => {
            if naming == Naming::Routine {
                routine_name(p);
            } else {
                relation_name(p);
            }
            if naming == Naming::Routine && p.at(K::L_PAREN) {
                param_list(p, false);
            }
        }
        Naming::Plain | Naming::OnTable => {
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) && p.nth(1) != K::DOT {
                let q = p.start();
                names::name_node(p, K::NAME_REF, Pos::ColId);
                q.complete(p, K::QUALIFIED_NAME);
            } else {
                p.error(E::ExpectedIdentifier);
            }
        }
    }
    m.complete(p, K::DROP_TARGET);
}

/// The `TRUNCATE` row: `TRUNCATE_STMT { 'TRUNCATE' 'TABLE'? ('ONLY'? QUALIFIED_NAME '*'?) (','
/// …)* (('RESTART' | 'CONTINUE') 'IDENTITY')? ('CASCADE' | 'RESTRICT')? }`.
pub(crate) fn truncate_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // TRUNCATE
    p.eat_kw(kw::TABLE);
    loop {
        let only = p.eat_kw(kw::ONLY);
        if only && p.at(K::L_PAREN) {
            p.error(E::UnsupportedFeature);
        }
        relation_name(p);
        if !only && at_op(p, "*") {
            p.bump();
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
    if (p.at_kw(kw::RESTART) || p.at_kw(kw::CONTINUE)) && p.nth_at_kw(1, kw::IDENTITY) {
        p.bump();
        p.bump();
    }
    drop_behavior(p);
    finish_statement(p);
    StmtKind::Truncate
}

/// The `COMMENT` row: `COMMENT_STMT { 'COMMENT' 'ON' OBJECT_KIND QUALIFIED_NAME PARAM_LIST?
/// ('ON' QUALIFIED_NAME)? 'IS' ('string' | 'NULL') }` for the kinds of [`object_kind_at`];
/// any other is an `UNKNOWN_STMT`.
pub(crate) fn comment_statement(p: &mut Parser<'_>) -> StmtKind {
    let found = nth_word(p, 1, "ON")
        .then(|| object_kind_at(p, 2, true))
        .flatten();
    let Some((len, naming)) = found else {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    p.bump(); // COMMENT
    p.bump(); // ON
    object_kind(p, len);
    match naming {
        Naming::Routine => {
            routine_name(p);
            if p.at(K::L_PAREN) {
                param_list(p, false);
            }
        }
        Naming::Plain | Naming::OnTable => {
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) && p.nth(1) != K::DOT {
                let q = p.start();
                names::name_node(p, K::NAME_REF, Pos::ColId);
                q.complete(p, K::QUALIFIED_NAME);
            } else {
                p.error(E::ExpectedIdentifier);
            }
            if naming == Naming::OnTable && p.expect_kw(kw::ON) {
                relation_name(p);
            }
        }
        Naming::Any | Naming::Column => {
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
                names::qualified_name(p, Pos::ColId);
            } else {
                p.error(E::ExpectedIdentifier);
            }
        }
    }
    if p.expect_kw(kw::IS) {
        if p.at(K::STRING) || p.at_kw(kw::NULL) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    finish_statement(p);
    StmtKind::Comment
}

// ---------------------------------------------------------------- GRANT, REVOKE

/// The `GRANT` row: privileges `ON` objects (`Grant`) or roles (`GrantRole`).
pub(crate) fn grant_statement(p: &mut Parser<'_>) -> StmtKind {
    let kind = grant(p);
    finish_statement(p);
    kind
}

/// `GRANT_STMT { 'GRANT' PRIVILEGE_LIST ('ON' 'ident'* QUALIFIED_NAME (',' QUALIFIED_NAME)*)?
/// 'TO' GRANTEE (',' GRANTEE)* ('WITH' ('GRANT' | 'ADMIN') 'OPTION')? }`.
fn grant(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // GRANT
    let (on, roles) = privileges(p);
    if !on && !roles {
        // A role grant names roles only (`GRANT ALL TO r` is an error on the server).
        p.error(E::UnexpectedToken);
    }
    if on {
        privilege_target(p);
    }
    if p.expect_kw(kw::TO) {
        grantees(p);
    }
    if p.at_kw(kw::WITH) {
        // ## m5-t14b-fr1: the word is `GRANT` for privileges, `ADMIN` for roles (`WITH OPTION
        // OPTION` is an error on the server).
        let word_ok = if on {
            p.nth_at_kw(1, kw::GRANT)
        } else {
            p.nth_at_kw(1, kw::ADMIN)
        };
        if word_ok && p.nth_at_kw(2, kw::OPTION) {
            p.bump();
            p.bump();
            p.bump();
        } else {
            // PG 16's `WITH INHERIT|SET …` role options and anything else.
            p.error(E::UnsupportedFeature);
        }
    }
    if p.at_kw(kw::GRANTED) {
        p.error(E::UnsupportedFeature);
    }
    if on {
        StmtKind::Grant
    } else {
        StmtKind::GrantRole
    }
}

/// The `REVOKE` row: `REVOKE_STMT { 'REVOKE' (('GRANT' | 'ADMIN') 'OPTION' 'FOR')?
/// PRIVILEGE_LIST ('ON' …)? 'FROM' GRANTEE (',' GRANTEE)* ('CASCADE' | 'RESTRICT')? }`.
pub(crate) fn revoke_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // REVOKE
    let option_for = (p.at_kw(kw::GRANT) || p.at_kw(kw::ADMIN))
        && p.nth_at_kw(1, kw::OPTION)
        && p.nth_at_kw(2, kw::FOR);
    let admin = option_for && p.at_kw(kw::ADMIN);
    if option_for {
        p.bump();
        p.bump();
        p.bump();
    }
    let (on, roles) = privileges(p);
    if !on && !roles {
        p.error(E::UnexpectedToken);
    }
    if on {
        if admin {
            p.error(E::UnexpectedToken);
        }
        privilege_target(p);
    } else if option_for && !admin {
        p.error(E::UnexpectedToken);
    }
    if p.expect_kw(kw::FROM) {
        grantees(p);
    }
    if p.at_kw(kw::GRANTED) {
        p.error(E::UnsupportedFeature);
    }
    drop_behavior(p);
    finish_statement(p);
    StmtKind::Revoke
}

/// `PRIVILEGE_LIST { PRIVILEGE (',' PRIVILEGE)* }`, each `PRIVILEGE { 'ident' 'ident'*
/// COLUMN_LIST? }` (`ALL [PRIVILEGES]`, `SELECT`, `ALTER SYSTEM`, a role name, …); answers
/// whether `ON` follows (privileges on objects; else role names) and whether every item could
/// be a role name (a plain `ColId`, no column list).
fn privileges(p: &mut Parser<'_>) -> (bool, bool) {
    let m = p.start();
    let mut roles = true;
    loop {
        let item = p.start();
        let plain = !(p.at_kw(kw::ALL)
            || p.at_kw(kw::SELECT)
            || p.at_kw(kw::REFERENCES)
            || p.at_kw(kw::CREATE)
            || (p.at_kw(kw::ALTER) && p.nth_at_kw(1, kw::SYSTEM)));
        roles &= plain;
        if p.at_kw(kw::ALL) {
            ident_token(p);
            if p.at_kw(kw::PRIVILEGES) {
                ident_token(p);
            }
        } else if p.at_kw(kw::ALTER) && p.nth_at_kw(1, kw::SYSTEM) {
            ident_token(p);
            ident_token(p);
        } else if p.at_kw(kw::SELECT)
            || p.at_kw(kw::REFERENCES)
            || p.at_kw(kw::CREATE)
            || (nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId))
        {
            ident_token(p);
        } else {
            p.error(E::ExpectedIdentifier);
            item.abandon(p);
            break;
        }
        if p.at(K::L_PAREN) {
            roles = false;
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        }
        item.complete(p, K::PRIVILEGE);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::PRIVILEGE_LIST);
    (p.at_kw(kw::ON), roles)
}

/// `'ON' 'ident'* QUALIFIED_NAME (',' QUALIFIED_NAME)*` (`privilege_target`): tables (with or
/// without `TABLE`), `SEQUENCE`, `DATABASE`, `SCHEMA`, `DOMAIN`, `TYPE`, `LANGUAGE`,
/// `TABLESPACE`, `FUNCTION|PROCEDURE|ROUTINE` without argument types, `ALL TABLES|SEQUENCES|
/// FUNCTIONS|PROCEDURES|ROUTINES IN SCHEMA`; anything else is an error.
fn privilege_target(p: &mut Parser<'_>) {
    p.bump(); // ON
    let w = |p: &Parser<'_>, s: &str| nth_word(p, 0, s);
    let mut plain = false;
    let mut routine = false;
    if w(p, "ALL") {
        let ok = ["TABLES", "SEQUENCES", "FUNCTIONS", "PROCEDURES", "ROUTINES"]
            .iter()
            .any(|s| nth_word(p, 1, s))
            && nth_word(p, 2, "IN")
            && nth_word(p, 3, "SCHEMA");
        if !ok {
            p.error(E::UnsupportedFeature);
            return;
        }
        for _ in 0..4 {
            ident_token(p);
        }
        plain = true;
    } else if ["TABLE", "SEQUENCE", "DOMAIN", "TYPE"]
        .iter()
        .any(|s| w(p, s))
    {
        ident_token(p);
    } else if ["DATABASE", "SCHEMA", "LANGUAGE", "TABLESPACE"]
        .iter()
        .any(|s| w(p, s))
    {
        ident_token(p);
        plain = true;
    } else if ["FUNCTION", "PROCEDURE", "ROUTINE"].iter().any(|s| w(p, s)) {
        ident_token(p);
        routine = true;
    } else if ["FOREIGN", "LARGE", "PARAMETER"].iter().any(|s| w(p, s)) {
        p.error(E::UnsupportedFeature);
        return;
    }
    loop {
        if plain {
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) && p.nth(1) != K::DOT {
                let q = p.start();
                names::name_node(p, K::NAME_REF, Pos::ColId);
                q.complete(p, K::QUALIFIED_NAME);
            } else {
                p.error(E::ExpectedIdentifier);
            }
        } else if routine {
            routine_name(p);
            if p.at(K::L_PAREN) {
                // Argument types have no place in the tree.
                p.error(E::UnsupportedFeature);
            }
        } else {
            relation_name(p);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// `GRANTEE { 'GROUP'? NAME }` (`RoleSpec`, `PUBLIC` included) `(',' GRANTEE)*`.
pub(crate) fn grantees(p: &mut Parser<'_>) {
    loop {
        let m = p.start();
        p.eat_kw(kw::GROUP);
        role_spec(p);
        m.complete(p, K::GRANTEE);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}
