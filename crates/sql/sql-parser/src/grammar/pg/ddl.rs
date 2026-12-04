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
/// ## m5-t14c: PG 16's role-grant options (`WITH INHERIT|SET|ADMIN TRUE|FALSE`, `REVOKE INHERIT
/// OPTION FOR`).
const PG16: ServerVersion = ServerVersion::new(16, 0, 0);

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
    // ## m5-t14c-fr1: the server's `RoleSpec` refuses `none` ("role name \"none\" is reserved"),
    // quoted or not (a Unicode-quoted name is not decoded: fail closed).
    let none = names::folded_name(p.current_text()).is_none_or(|n| n == "none");
    if !special && nth_is_name(p, 0) && none {
        p.error(E::ReservedWordAsIdentifier);
        ident_token(p);
        return false;
    }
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
        // ## m5-t14c-fr1: a word the server's lexer turns into a look-ahead token is no word.
        K::WORD if names::nth_lookahead_token(p, n) => false,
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
    } else if p.at_kw(kw::EXECUTE) {
        // ## m5-t14c: `AS EXECUTE name [(args)]`: the prepared statement it runs is an
        // `EXECUTE_STMT` child (the server's `CreateTableAsStmt.query`).
        let e = p.start();
        super::utility::execute_children(p);
        e.complete(p, K::EXECUTE_STMT);
    } else {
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
    with_options_of(p, true);
}

/// [`with_options`]; `dots`: qualified names allowed (`reloptions`, not `definition`).
fn with_options_of(p: &mut Parser<'_>, dots: bool) {
    let m = p.start();
    p.bump(); // WITH
    rel_options(p, dots);
    m.complete(p, K::TABLE_OPTION);
}

/// ## m5-t14c: `'(' reloption (',' reloption)* ')'` as tokens and nodes of the caller's node:
/// each a `ColLabel` `NAME`, optionally `'.' NAME` (`toast.fillfactor`), then `= value` (a
/// constant or a word: the server's `def_arg`); `values` false: names only (`RESET (…)`).
pub(crate) fn rel_options_list(p: &mut Parser<'_>, values: bool, dots: bool) {
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            if nth_is_name(p, 0) {
                names::name_node(p, K::NAME, Pos::ColLabel);
                if p.at(K::DOT) {
                    if !dots {
                        // `definition` (an index constraint's `WITH (…)`) takes one-part names.
                        p.error(E::UnexpectedToken);
                    }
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

/// `REL_OPTIONS { '(' … ')' }` at `(` ([`rel_options_list`] with values and qualified names).
fn rel_options_node(p: &mut Parser<'_>) {
    let m = p.start();
    rel_options_list(p, true, true);
    m.complete(p, K::REL_OPTIONS);
}

fn rel_options(p: &mut Parser<'_>, dots: bool) {
    rel_options_list(p, true, dots);
}

/// ## m5-t14c (fr1): a storage parameter's, an operator class option's or a constraint
/// `definition`'s value: the server's `def_arg` (`func_type | reserved_keyword | qual_all_Op |
/// NumericOnly | Sconst | NONE`), one token of it (a type name of several tokens is not read):
/// a constant (`Sconst`, a signed number, `TRUE`/`FALSE`) as an expression; a word as an `IDENT`
/// token (never a column): any reserved keyword, a `type_function_name`, a quoted name, `NONE`,
/// or a column-name keyword that is a whole type name by itself (`int`, `boolean`, `interval`,
/// …; `coalesce`, `values`, `setof` are not); an operator as its `'op'` token.
fn option_value(p: &mut Parser<'_>) {
    /// The column-name keywords that are a complete type name alone (`SimpleTypename`), and
    /// `NONE`.
    const KEYWORD_TYPES: &[&str] = &[
        "BIGINT",
        "BIT",
        "BOOLEAN",
        "CHAR",
        "CHARACTER",
        "DEC",
        "DECIMAL",
        "FLOAT",
        "INT",
        "INTEGER",
        "INTERVAL",
        "JSON",
        "NCHAR",
        "NUMERIC",
        "REAL",
        "SMALLINT",
        "TIME",
        "TIMESTAMP",
        "VARCHAR",
        "NONE",
    ];
    let one_token = !matches!(p.nth(1), K::DOT | K::L_PAREN | K::L_BRACK);
    if p.at_kw(kw::TRUE) || p.at_kw(kw::FALSE) {
        option_constant(p);
    } else if p.at(K::WORD) && one_token {
        let ok = !names::nth_lookahead_token(p, 0)
            && match names::nth_category(p, 0) {
                Some(sql_dialect::KwCategory::ColName) => {
                    KEYWORD_TYPES.iter().any(|w| nth_word(p, 0, w))
                }
                _ => true,
            };
        if !ok {
            p.error(E::UnexpectedToken);
        }
        ident_token(p);
    } else if matches!(p.current(), K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT) && one_token {
        ident_token(p);
    } else if p.at(K::OP)
        && !matches!(p.current_text(), "::" | ":" | ":=" | "=>")
        && !((at_op(p, "+") || at_op(p, "-")) && p.nth(1) == K::NUMBER)
    {
        // `qual_all_Op`: an operator (`==`, `<>`).
        p.bump();
    } else {
        option_constant(p);
    }
}

/// A constant option value as an expression: a string, a number (signed), `TRUE`/`FALSE`; else
/// an error.
fn option_constant(p: &mut Parser<'_>) {
    // ## m5-t14c-fr1: `Sconst` (a dollar string too; never a national `N'…'`, which the server
    // reads as the type `NCHAR` and a string).
    let national = p.at(K::STRING) && p.current_text().starts_with(['N', 'n']);
    let sconst = (p.at(K::STRING) && !national) || p.at(K::DOLLAR_STRING);
    if sconst || p.at(K::NUMBER) || p.at_kw(kw::TRUE) || p.at_kw(kw::FALSE) {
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
                opclass(p, false);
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
fn opclass(p: &mut Parser<'_>, options: bool) {
    let reserved_here =
        p.at_kw(kw::ASC) || p.at_kw(kw::DESC) || p.at_kw(kw::NULLS) || p.at_kw(kw::COLLATE);
    if nth_is_name(p, 0) && !reserved_here && nth_name_ok(p, 0, Pos::ColId) {
        if p.nth(1) == K::DOT || (p.nth(1) == K::L_PAREN && !options) {
            // A qualified operator class, or parameters where none are read.
            p.error(E::UnsupportedFeature);
        }
        names::name_node(p, K::NAME_REF, Pos::ColId);
        if options && p.at(K::L_PAREN) {
            // ## m5-t14c: `opclass (name = value, …)` (`index_elem_options`' `reloptions`).
            rel_options_node(p);
        }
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
            // ## m5-t14c: a typed element list is never empty (`TypedTableElementList`).
            if matches!(mode, ElementMode::Returns | ElementMode::Typed) {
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
            ElementMode::Table => {
                storage_compression(p);
                column_constraints(p);
            }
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
    (p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL))
        || p.at_kw(kw::CONSTRAINT)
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
/// ColumnConstraintKind }` while one starts here; ## m5-t14c: a constraint attribute (`ConstraintAttr`:
/// `[NOT] DEFERRABLE`, `INITIALLY …`, `[NOT] ENFORCED`; `NO INHERIT` right after `NOT NULL`) is a
/// `COLUMN_CONSTRAINT { CONSTRAINT_ATTRIBUTE }` item of its own, as in the server's list.
fn column_constraints(p: &mut Parser<'_>) {
    let mut collate = false;
    let mut after_not_null = false;
    loop {
        if p.at_kw(kw::COLLATE) {
            if collate {
                // The server's grammar: "multiple COLLATE clauses not allowed".
                p.error(E::UnexpectedToken);
            }
            collate = true;
        }
        if at_column_attribute(p, after_not_null) {
            let m = p.start();
            if p.at_kw(kw::NO) {
                // PG 18's `NOT NULL NO INHERIT`.
                since(p, PG18);
            }
            constraint_attribute(p);
            m.complete(p, K::COLUMN_CONSTRAINT);
            after_not_null = false;
            continue;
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
        after_not_null = p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL);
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
}

/// Whether a column-level constraint attribute (`ConstraintAttr`) starts here; `NO INHERIT` only
/// right after `NOT NULL` (`NOT NULL opt_no_inherit`).
fn at_column_attribute(p: &Parser<'_>, after_not_null: bool) -> bool {
    p.at_kw(kw::DEFERRABLE)
        || (p.at_kw(kw::NOT) && (p.nth_at_kw(1, kw::DEFERRABLE) || p.nth_at_kw(1, kw::ENFORCED)))
        || (p.at_kw(kw::INITIALLY)
            && (p.nth_at_kw(1, kw::DEFERRED) || p.nth_at_kw(1, kw::IMMEDIATE)))
        || p.at_kw(kw::ENFORCED)
        || (after_not_null && p.at_kw(kw::NO) && p.nth_at_kw(1, kw::INHERIT))
}

/// The `ConstraintAttributeElem` at the current token, as its bit, or `None`.
fn attribute_bit(p: &Parser<'_>) -> Option<u8> {
    Some(if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::DEFERRABLE) {
        cas::NOT_DEFERRABLE
    } else if p.at_kw(kw::DEFERRABLE) {
        cas::DEFERRABLE
    } else if p.at_kw(kw::INITIALLY) && p.nth_at_kw(1, kw::IMMEDIATE) {
        cas::INITIALLY_IMMEDIATE
    } else if p.at_kw(kw::INITIALLY) && p.nth_at_kw(1, kw::DEFERRED) {
        cas::INITIALLY_DEFERRED
    } else if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::VALID) {
        cas::NOT_VALID
    } else if p.at_kw(kw::NO) && p.nth_at_kw(1, kw::INHERIT) {
        cas::NO_INHERIT
    } else if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::ENFORCED) {
        cas::NOT_ENFORCED
    } else if p.at_kw(kw::ENFORCED) {
        cas::ENFORCED
    } else {
        return None;
    })
}

/// The server's `CAS_*` bits (`ConstraintAttributeSpec`).
mod cas {
    pub(super) const NOT_DEFERRABLE: u8 = 1;
    pub(super) const DEFERRABLE: u8 = 2;
    pub(super) const INITIALLY_IMMEDIATE: u8 = 4;
    pub(super) const INITIALLY_DEFERRED: u8 = 8;
    pub(super) const NOT_VALID: u8 = 16;
    pub(super) const NO_INHERIT: u8 = 32;
    pub(super) const NOT_ENFORCED: u8 = 64;
    pub(super) const ENFORCED: u8 = 128;
}

/// `CONSTRAINT_ATTRIBUTE { … }` over the attribute at the current token (the caller checked
/// [`attribute_bit`]); PG 18's `[NOT] ENFORCED` is gated.
fn constraint_attribute(p: &mut Parser<'_>) {
    let m = p.start();
    let two =
        (p.at_kw(kw::NOT) || p.at_kw(kw::NO) || p.at_kw(kw::INITIALLY)) && !p.at_kw(kw::ENFORCED);
    if p.at_kw(kw::ENFORCED) || p.nth_at_kw(1, kw::ENFORCED) {
        since(p, PG18);
    }
    p.bump();
    if two {
        p.bump();
    }
    m.complete(p, K::CONSTRAINT_ATTRIBUTE);
}

/// What a table constraint's attributes belong to (the arguments the server's grammar passes
/// to `processCASbits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CasFor {
    Check,
    NotNull,
    /// `UNIQUE`, `PRIMARY KEY`, `EXCLUDE`.
    Index,
    ForeignKey,
    /// `ALTER CONSTRAINT name …` (no `NOT VALID`).
    AlterConstraint,
}

/// ## m5-t14c: a table constraint's `ConstraintAttributeSpec` as `CONSTRAINT_ATTRIBUTE` nodes,
/// with the server's grammar checks: conflicting attributes ("conflicting constraint
/// properties", "constraint declared INITIALLY DEFERRED must be DEFERRABLE") and the ones a
/// constraint type cannot take (`processCASbits`: "%s constraints cannot be marked …").
fn constraint_attributes(p: &mut Parser<'_>, of: CasFor) {
    use cas::*;
    let mut bits = 0u8;
    while let Some(bit) = attribute_bit(p) {
        let new = bits | bit;
        let conflict = new & (NOT_DEFERRABLE | INITIALLY_DEFERRED)
            == NOT_DEFERRABLE | INITIALLY_DEFERRED
            || new & (NOT_DEFERRABLE | DEFERRABLE) == NOT_DEFERRABLE | DEFERRABLE
            || new & (INITIALLY_IMMEDIATE | INITIALLY_DEFERRED)
                == INITIALLY_IMMEDIATE | INITIALLY_DEFERRED
            || new & (NOT_ENFORCED | ENFORCED) == NOT_ENFORCED | ENFORCED;
        let refused = match of {
            CasFor::Check => DEFERRABLE | INITIALLY_DEFERRED,
            CasFor::NotNull => DEFERRABLE | INITIALLY_DEFERRED | NOT_ENFORCED | ENFORCED,
            CasFor::Index => NOT_VALID | NO_INHERIT | NOT_ENFORCED | ENFORCED,
            CasFor::ForeignKey => NO_INHERIT,
            CasFor::AlterConstraint => NOT_VALID,
        };
        if conflict || bit & refused != 0 {
            p.error(E::UnexpectedToken);
        }
        if bit == NO_INHERIT && matches!(of, CasFor::NotNull | CasFor::AlterConstraint) {
            since(p, PG18);
        }
        constraint_attribute(p);
        bits = new;
    }
}

/// One `ColumnConstraintKind` node (the caller checked [`at_column_constraint`]).
fn column_constraint_kind(p: &mut Parser<'_>) {
    if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL) {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, K::NOT_NULL_CONSTRAINT);
    } else if p.at_kw(kw::NULL) {
        let m = p.start();
        p.bump();
        m.complete(p, K::NULL_CONSTRAINT);
    } else if p.at_kw(kw::CHECK) {
        check_constraint(p, false);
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
        column_index_params(p);
        m.complete(p, K::UNIQUE_CONSTRAINT);
    } else if p.at_kw(kw::PRIMARY) {
        let m = p.start();
        p.bump(); // PRIMARY
        p.expect_kw(kw::KEY);
        column_index_params(p);
        m.complete(p, K::PRIMARY_KEY_CONSTRAINT);
    } else if p.at_kw(kw::REFERENCES) {
        let m = p.start();
        foreign_key_clause(p);
        m.complete(p, K::REFERENCES_CONSTRAINT);
    } else {
        collate_constraint(p);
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

/// ## m5-t14c: a column `UNIQUE`/`PRIMARY KEY`'s `opt_definition OptConsTableSpace` as an
/// `INDEX_PARAMETERS` node (no `INCLUDE`: an error).
fn column_index_params(p: &mut Parser<'_>) {
    if p.at_kw(kw::INCLUDE) {
        p.error(E::UnexpectedToken);
    }
    index_parameters(p, true);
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

/// `CHECK_CONSTRAINT { 'CHECK' '(' Expr ')' ('NO' 'INHERIT')? ('NOT'? 'ENFORCED')? }`
/// (## m5-t14c: `table`: a table constraint's attributes are its `CONSTRAINT_ATTRIBUTE`s, read
/// by the caller).
fn check_constraint(p: &mut Parser<'_>, table: bool) {
    let m = p.start();
    p.bump(); // CHECK
    paren_expr_children(p);
    if !table {
        if p.at_kw(kw::NO) && p.nth_at_kw(1, kw::INHERIT) {
            p.bump();
            p.bump();
        }
        enforced(p);
    }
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

/// `GENERATED_CONSTRAINT { 'GENERATED' ('ALWAYS' | 'BY' 'DEFAULT') 'AS' ('IDENTITY'
/// IDENTITY_OPTIONS? | '(' Expr ')' ('STORED' | 'VIRTUAL')?) }`; an expression is `ALWAYS` only;
/// before 18 it must be `STORED`.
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
            // ## m5-t14c: the identity sequence's options, read.
            identity_options(p);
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
/// REFERENTIAL_ACTION* }` at `REFERENCES` (## m5-t14c: its attributes, `DEFERRABLE` and the rest,
/// are the caller's: a column's attribute items or a table constraint's `CONSTRAINT_ATTRIBUTE`s).
fn foreign_key_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // REFERENCES
    relation_name(p);
    if p.at(K::L_PAREN) {
        fk_column_list(p);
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
    m.complete(p, K::FOREIGN_KEY_CLAUSE);
}

/// `COLUMN_LIST { '(' NAME_REF (',' 'PERIOD'? NAME_REF)* ')' }` of a foreign key (## m5-t14c:
/// PG 18's `PERIOD col` as the last column, `optionalPeriodName`).
fn fk_column_list(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // (
    let mut first = true;
    loop {
        let period = !first && p.at_kw(kw::PERIOD) && nth_is_name(p, 1) && p.nth(2) == K::R_PAREN;
        if period {
            since(p, PG18);
            p.bump();
        }
        if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
            names::name_node(p, K::NAME_REF, Pos::ColId);
        } else {
            p.err_recover(E::ExpectedIdentifier, &LIST_TOKENS, &CLAUSE_KWS);
        }
        first = false;
        if period || !p.eat(K::COMMA) {
            break;
        }
    }
    expect_r_paren(p);
    m.complete(p, K::COLUMN_LIST);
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

/// `TABLE_CONSTRAINT { ('CONSTRAINT' NAME)? TableConstraintKind CONSTRAINT_ATTRIBUTE* }` (the
/// caller checked [`at_table_constraint`]; ## m5-t14c: PG 18's `NOT NULL col`, `UNIQUE|PRIMARY
/// KEY USING INDEX i`, `EXCLUDE`, `WITHOUT OVERLAPS`, and the attributes with the server's
/// checks).
fn table_constraint(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::CONSTRAINT) {
        p.bump();
        name_at(p, K::NAME, Pos::ColId);
    }
    let of = if p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL) {
        let c = p.start();
        since(p, PG18);
        p.bump();
        p.bump();
        name_at(p, K::NAME_REF, Pos::ColId);
        c.complete(p, K::TABLE_NOT_NULL);
        CasFor::NotNull
    } else if p.at_kw(kw::CHECK) {
        let c = p.start();
        check_constraint(p, true);
        c.complete(p, K::TABLE_CHECK);
        CasFor::Check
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
            index_parameters(p, true);
        } else if p.at_kw(kw::USING) && p.nth_at_kw(1, kw::INDEX) {
            // `ExistingIndex` (ALTER TABLE … ADD).
            p.bump();
            p.bump();
            name_at(p, K::NAME_REF, Pos::ColId);
        } else {
            p.error(E::UnexpectedToken);
        }
        c.complete(
            p,
            if unique {
                K::TABLE_UNIQUE
            } else {
                K::TABLE_PRIMARY_KEY
            },
        );
        CasFor::Index
    } else if p.at_kw(kw::FOREIGN) {
        let c = p.start();
        p.bump(); // FOREIGN
        p.expect_kw(kw::KEY);
        if p.at(K::L_PAREN) {
            fk_column_list(p);
        } else {
            p.error(E::UnexpectedToken);
        }
        if p.at_kw(kw::REFERENCES) {
            foreign_key_clause(p);
        } else {
            p.expect_kw(kw::REFERENCES);
        }
        c.complete(p, K::TABLE_FOREIGN_KEY);
        CasFor::ForeignKey
    } else if p.at_kw(kw::EXCLUDE) {
        exclude_constraint(p);
        CasFor::Index
    } else {
        // A lone `CONSTRAINT name`.
        p.error(E::UnexpectedToken);
        m.complete(p, K::TABLE_CONSTRAINT);
        return;
    };
    constraint_attributes(p, of);
    m.complete(p, K::TABLE_CONSTRAINT);
}

/// `TABLE_EXCLUDE { 'EXCLUDE' ('USING' NAME)? '(' EXCLUDE_ELEM (',' EXCLUDE_ELEM)* ')'
/// INDEX_PARAMETERS? WHERE_CLAUSE? }` (the server's `EXCLUDE access_method_clause '('
/// ExclusionConstraintList ')' opt_c_include opt_definition OptConsTableSpace OptWhereClause`),
/// each `EXCLUDE_ELEM { INDEX_COLUMN 'WITH' ('op' | OPERATOR_NAME) }`; the predicate is `WHERE
/// (e)`.
fn exclude_constraint(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // EXCLUDE
    if p.at_kw(kw::USING) {
        p.bump();
        name_at(p, K::NAME, Pos::ColId);
    }
    if p.at(K::L_PAREN) {
        let _ = p.nest(|p| {
            p.bump(); // (
            loop {
                let e = p.start();
                index_column(p);
                if p.expect_kw(kw::WITH) {
                    if super::expr::operator_name_len(p, 0).is_some() {
                        super::expr::operator_name(p);
                    } else if p.at(K::OP) && !matches!(p.current_text(), "::" | ":" | ":=" | "=>") {
                        p.bump();
                    } else {
                        p.error(E::UnexpectedToken);
                    }
                }
                e.complete(p, K::EXCLUDE_ELEM);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
            expect_r_paren(p);
        });
    } else {
        p.error(E::UnexpectedToken);
    }
    index_parameters(p, true);
    if p.at_kw(kw::WHERE) {
        let w = p.start();
        p.bump(); // WHERE
        if p.at(K::L_PAREN) {
            let c = super::expr::paren(p);
            if c.kind() != K::PAREN_EXPR {
                p.error(E::UnexpectedToken);
            }
        } else {
            p.error(E::UnexpectedToken);
        }
        w.complete(p, K::WHERE_CLAUSE);
    }
    m.complete(p, K::TABLE_EXCLUDE);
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
        if p.at_kw(kw::WITHOUT) && p.nth_at_kw(1, kw::OVERLAPS) {
            // ## m5-t14c: PG 18's `WITHOUT OVERLAPS` on the last column.
            since(p, PG18);
            p.bump();
            p.bump();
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
        p.at_kw(kw::TABLESPACE) || p.at_kw(kw::NULLS)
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
        // ## m5-t14c: `CREATE INDEX … NULLS [NOT] DISTINCT` (`opt_unique_null_treatment`).
        nulls_distinct(p);
    }
    if p.at_kw(kw::WITH) && p.nth(1) == K::L_PAREN {
        // A constraint's `opt_definition` (one-part names); an index's `opt_reloptions`.
        with_options_of(p, !constraint);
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
        // ## m5-t14c: the access method, `'USING' NAME`.
        p.bump();
        name_at(p, K::NAME, Pos::ColId);
    }
    if p.at_kw(kw::WITH) && p.nth(1) == K::L_PAREN {
        with_options(p);
    }
    if p.at_kw(kw::TABLESPACE) {
        // A materialized view's tablespace has no place in the tree.
        p.error(E::NotModelled);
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
            p.error(E::NotModelled);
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
            index_column(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::INDEX_COLUMN_LIST);
}

/// One `INDEX_COLUMN { Expr NAME_REF? ('ASC' | 'DESC')? ('NULLS' ('FIRST' | 'LAST'))? }` (the
/// server's `index_elem`).
fn index_column(p: &mut Parser<'_>) {
    let c = p.start();
    index_elem(p);
    opclass(p, true);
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
            p.error(E::NotModelled);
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
        } else if p.at(K::STRING) {
            // ## m5-t14c: `LANGUAGE 'sql'` (`NonReservedWord_or_Sconst`), a `'string'` token.
            p.bump();
        } else {
            p.error(E::ExpectedIdentifier);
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
        _ => alter_relation(p, 1, AlterOf::Table),
    };
    finish_statement(p);
    kind
}

/// The `ALTER` row (every other kind): `ALTER VIEW|MATERIALIZED VIEW|INDEX|SCHEMA|TYPE|DOMAIN|
/// FOREIGN TABLE … RENAME …` (`RENAME_STMT`), `ALTER VIEW|MATERIALIZED VIEW|TYPE|DOMAIN|FOREIGN
/// TABLE … SET SCHEMA s` (`ALTER_STMT`) and (## m5-t14c) the subcommands of `ALTER
/// INDEX|VIEW|MATERIALIZED VIEW|FOREIGN TABLE` and `ALTER TYPE … ADD|DROP|ALTER ATTRIBUTE`
/// (`ALTER_TABLE_STMT`, the server's `AlterTableStmt`); any other `ALTER` is an `UNKNOWN_STMT`.
pub(crate) fn alter_statement(p: &mut Parser<'_>) -> StmtKind {
    if let Some((len, naming, exact)) = rename_object_form(p) {
        if !exact {
            p.skip_unknown_statement();
            return StmtKind::Unknown;
        }
        let kind = rename_object(p, len, naming);
        finish_statement(p);
        return kind;
    }
    // (kind words, column renames, SET SCHEMA, IF EXISTS on RENAME/SET SCHEMA, relation_expr,
    // what its subcommands alter)
    let (kind_len, column_rename, set_schema, if_exists_ok, relation, of) =
        if nth_word(p, 1, "VIEW") {
            (1, true, true, true, false, Some(AlterOf::View))
        } else if nth_word(p, 1, "MATERIALIZED") && nth_word(p, 2, "VIEW") {
            (2, true, true, true, false, Some(AlterOf::View))
        } else if nth_word(p, 1, "FOREIGN") && nth_word(p, 2, "TABLE") {
            (2, true, true, true, true, Some(AlterOf::ForeignTable))
        } else if nth_word(p, 1, "INDEX") {
            (1, false, false, true, false, Some(AlterOf::Index))
        } else if nth_word(p, 1, "SCHEMA") {
            (1, false, false, false, false, None)
        } else if nth_word(p, 1, "TYPE") {
            (1, false, true, false, false, Some(AlterOf::Type))
        } else if nth_word(p, 1, "DOMAIN") {
            (1, false, true, false, false, None)
        } else {
            p.skip_unknown_statement();
            return StmtKind::Unknown;
        };
    if nth_word(p, 1 + kind_len, "ALL") && nth_word(p, 2 + kind_len, "IN") {
        // `ALTER INDEX|MATERIALIZED VIEW ALL IN TABLESPACE …` (`AlterTableMoveAllStmt`).
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    let has_if = p.nth_at_kw(1 + kind_len, kw::IF);
    let form = alter_target_form(p, 1 + kind_len, relation);
    let kind = match form {
        AlterForm::Rename | AlterForm::SetSchema if has_if && !if_exists_ok => None,
        AlterForm::Rename => {
            // Only a relation renames a column or a constraint; a schema's name is one part.
            let at = rename_word_at(p, 1 + kind_len);
            let rel = if column_rename {
                RenameOf::View
            } else if nth_word(p, 1, "TYPE") {
                RenameOf::Type
            } else if nth_word(p, 1, "DOMAIN") {
                RenameOf::Domain
            } else {
                RenameOf::Object
            };
            let what_ok = column_rename
                || nth_word(p, at + 1, "TO")
                || (rel == RenameOf::Type && nth_word(p, at + 1, "ATTRIBUTE"))
                || (rel == RenameOf::Domain && nth_word(p, at + 1, "CONSTRAINT"));
            let schema_one_part = !nth_word(p, 1, "SCHEMA") || qualified_len(p, 1 + kind_len) == 1;
            (what_ok && schema_one_part).then(|| rename(p, 1 + kind_len, relation, rel))
        }
        AlterForm::SetSchema if set_schema => Some(set_schema_stmt(p, 1 + kind_len)),
        AlterForm::Other | AlterForm::SetSchema => match of {
            Some(AlterOf::Type) => {
                // Only the attribute subcommands are `AlterTableStmt` (`ADD VALUE`, `OWNER TO`,
                // `SET (…)` are other statements).
                let at = rename_word_at(p, 1 + kind_len);
                let attr =
                    (nth_word(p, at, "ADD") || nth_word(p, at, "DROP") || nth_word(p, at, "ALTER"))
                        && nth_word(p, at + 1, "ATTRIBUTE");
                (attr && !has_if).then(|| alter_relation(p, kind_len, AlterOf::Type))
            }
            Some(of) => Some(alter_relation(p, kind_len, of)),
            None => None,
        },
        AlterForm::Missing => None,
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
    /// ## m5-t14c: a type: an attribute (`RENAME ATTRIBUTE a TO b [CASCADE|RESTRICT]`).
    Type,
    /// ## m5-t14c: a domain: a constraint (`RENAME CONSTRAINT a TO b`).
    Domain,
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
    let mut attribute = false;
    if !p.at_kw(kw::TO) {
        let constraint = p.at_kw(kw::CONSTRAINT);
        attribute = p.at_kw(kw::ATTRIBUTE);
        let ok = match of {
            RenameOf::Table => !attribute,
            RenameOf::View => !attribute && !constraint,
            RenameOf::Type => attribute,
            RenameOf::Domain => constraint,
            RenameOf::Object => false,
        };
        if !ok {
            p.error(E::UnexpectedToken);
        }
        if p.at_kw(kw::COLUMN) || constraint || attribute {
            p.bump();
        }
        name_at(p, K::NAME_REF, Pos::ColId);
    }
    if p.expect_kw(kw::TO) {
        name_at(p, K::NAME, Pos::ColId);
    }
    if attribute {
        drop_behavior(p);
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

/// ## m5-t14c: what an `ALTER_TABLE_STMT` alters (the server's `AlterTableStmt` productions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlterOf {
    /// `ALTER TABLE` (`relation_expr`; `partition_cmd`).
    Table,
    /// `ALTER INDEX` (`index_partition_cmd`).
    Index,
    /// `ALTER VIEW`, `ALTER MATERIALIZED VIEW`.
    View,
    /// `ALTER FOREIGN TABLE` (`relation_expr`).
    ForeignTable,
    /// `ALTER TYPE … ADD|DROP|ALTER ATTRIBUTE` (`AlterCompositeTypeStmt`, `alter_type_cmd`).
    Type,
}

/// `ALTER_TABLE_STMT { 'ALTER' kind IF_EXISTS? 'ONLY'? QUALIFIED_NAME '*'? AlterAction (','
/// AlterAction)* }` over the `kind_len` kind words after `ALTER` (## m5-t14c: every kind of the
/// server's `AlterTableStmt`; a partition command stands alone).
fn alter_relation(p: &mut Parser<'_>, kind_len: usize, of: AlterOf) -> StmtKind {
    p.bump(); // ALTER
    for _ in 0..kind_len {
        p.bump();
    }
    let ife = if_exists(p);
    let relation = matches!(of, AlterOf::Table | AlterOf::ForeignTable);
    let only = relation && p.eat_kw(kw::ONLY);
    relation_name(p);
    if relation && at_op(p, "*") {
        if only {
            // ## m5-t14b-fr1: `ONLY t *` is not a `relation_expr`.
            p.error(E::UnexpectedToken);
        }
        p.bump();
    }
    let attach = p.at_kw(kw::ATTACH) && p.nth_at_kw(1, kw::PARTITION);
    let detach = p.at_kw(kw::DETACH) && p.nth_at_kw(1, kw::PARTITION);
    if (of == AlterOf::Table && (attach || detach)) || (of == AlterOf::Index && attach) {
        if of == AlterOf::Index && ife {
            // The server's `index_partition_cmd` has no `IF EXISTS` form.
            p.error(E::UnexpectedToken);
        }
        partition_cmd(p, of == AlterOf::Table);
        return StmtKind::AlterTable;
    }
    loop {
        if of == AlterOf::Type {
            alter_type_action(p);
        } else {
            alter_action(p);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
    StmtKind::AlterTable
}

/// `ALTER_TABLE_CMD { 'ATTACH' 'PARTITION' QUALIFIED_NAME PARTITION_BOUND? | 'DETACH' 'PARTITION'
/// QUALIFIED_NAME ('CONCURRENTLY' | 'FINALIZE')? }` (`table`: a bound is required on attach;
/// an index attaches without one).
fn partition_cmd(p: &mut Parser<'_>, table: bool) {
    let m = p.start();
    let attach = p.at_kw(kw::ATTACH);
    p.bump();
    p.bump(); // PARTITION
    relation_name(p);
    if attach {
        if table {
            partition_bound(p);
        }
    } else if p.at_kw(kw::CONCURRENTLY) || p.at_kw(kw::FINALIZE) {
        p.bump();
    }
    m.complete(p, K::ALTER_TABLE_CMD);
}

/// One `alter_type_cmd`: `ALTER_TABLE_CMD { 'ADD' 'ATTRIBUTE' COLUMN_DEF ('CASCADE' |
/// 'RESTRICT')? | 'DROP' 'ATTRIBUTE' IF_EXISTS? NAME_REF … | 'ALTER' 'ATTRIBUTE' NAME_REF ('SET'
/// 'DATA')? 'TYPE' TYPE_REF COLLATE_CONSTRAINT? … }`.
fn alter_type_action(p: &mut Parser<'_>) {
    let m = p.start();
    let verb_ok = (p.at_kw(kw::ADD) || p.at_kw(kw::DROP) || p.at_kw(kw::ALTER))
        && p.nth_at_kw(1, kw::ATTRIBUTE);
    if !verb_ok {
        p.error(E::UnexpectedToken);
        m.complete(p, K::ALTER_TABLE_CMD);
        return;
    }
    if p.at_kw(kw::ADD) {
        p.bump();
        p.bump(); // ATTRIBUTE
        // `TableFuncElement`: a name, a type, an optional `COLLATE`.
        let c = p.start();
        name_at(p, K::NAME, Pos::ColId);
        type_ref(p);
        if p.at_kw(kw::COLLATE) {
            let cc = p.start();
            collate_constraint(p);
            cc.complete(p, K::COLUMN_CONSTRAINT);
        }
        c.complete(p, K::COLUMN_DEF);
    } else if p.at_kw(kw::DROP) {
        p.bump();
        p.bump(); // ATTRIBUTE
        if_exists(p);
        name_at(p, K::NAME_REF, Pos::ColId);
    } else {
        p.bump();
        p.bump(); // ATTRIBUTE
        name_at(p, K::NAME_REF, Pos::ColId);
        if p.at_kw(kw::SET) && p.nth_at_kw(1, kw::DATA) {
            p.bump();
            p.bump();
        }
        if p.expect_kw(kw::TYPE) {
            type_ref(p);
        }
        if p.at_kw(kw::COLLATE) {
            collate_constraint(p);
        }
    }
    drop_behavior(p);
    m.complete(p, K::ALTER_TABLE_CMD);
}

/// One `ALTER TABLE` subcommand: `ADD_COLUMN`, `ADD_CONSTRAINT`, `DROP_COLUMN`,
/// `DROP_CONSTRAINT`, `ALTER_COLUMN`, `OWNER_TO`, `ALTER_TABLE_CMD` (## m5-t14c: the rest of the
/// server's `alter_table_cmd`), or an `UNKNOWN_ALTER_ACTION` (every token to the next `,` at this
/// level; Strict rejects it).
fn alter_action(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::ADD) {
        p.bump();
        let column_kw = p.at_kw(kw::COLUMN);
        if !column_kw && at_table_constraint(p) {
            table_constraint(p);
            m.complete(p, K::ADD_CONSTRAINT);
            return;
        }
        p.eat_kw(kw::COLUMN);
        if_not_exists(p);
        column_def(p);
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
    if p.at_kw(kw::ALTER) && !p.nth_at_kw(1, kw::CONSTRAINT) {
        let col = usize::from(p.nth_at_kw(1, kw::COLUMN));
        let n = 2 + col;
        let named = nth_is_name(p, 1 + col) && nth_name_ok(p, 1 + col, Pos::ColId);
        let number = p.nth(1 + col) == K::NUMBER;
        if named && column_action_known(p, n) {
            p.bump(); // ALTER
            p.eat_kw(kw::COLUMN);
            names::name_node(p, K::NAME_REF, Pos::ColId);
            if column_action_core(p, 0) {
                alter_column_action(p);
            } else {
                alter_column_cmd(p, false);
            }
            m.complete(p, K::ALTER_COLUMN);
            return;
        }
        if number && nth_word(p, n, "SET") && nth_word(p, n + 1, "STATISTICS") {
            // `ALTER [COLUMN] n SET STATISTICS v` (an index column by number, 1..=32767).
            p.bump(); // ALTER
            p.eat_kw(kw::COLUMN);
            let ok = fits_int4(p.current_text())
                && p.current_text()
                    .parse::<u32>()
                    .is_ok_and(|v| (1..=32767).contains(&v));
            if !ok {
                p.error(E::UnexpectedToken);
            }
            p.bump();
            alter_column_cmd(p, true);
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
    if alter_table_cmd(p) {
        m.complete(p, K::ALTER_TABLE_CMD);
        return;
    }
    // Anything else.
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

/// `COLUMN_DEF { NAME TYPE_REF ('STORAGE' …)? ('COMPRESSION' …)? COLUMN_CONSTRAINT* }` (the
/// server's `columnDef`: `ColId Typename opt_column_storage opt_column_compression
/// create_generic_options ColQualList`).
fn column_def(p: &mut Parser<'_>) {
    let c = p.start();
    name_at(p, K::NAME, Pos::ColId);
    type_ref(p);
    storage_compression(p);
    column_constraints(p);
    c.complete(p, K::COLUMN_DEF);
}

/// ## m5-t14c: a column's `STORAGE ColId|DEFAULT` then `COMPRESSION ColId|DEFAULT`, when here
/// (tokens of the caller's `COLUMN_DEF`).
fn storage_compression(p: &mut Parser<'_>) {
    for w in [kw::STORAGE, kw::COMPRESSION] {
        if p.at_kw(w) {
            p.bump();
            word_or_default(p);
        }
    }
}

/// A `ColId` as an `IDENT` token, or `DEFAULT` (`column_storage`, `column_compression`,
/// `set_access_method_name`).
fn word_or_default(p: &mut Parser<'_>) {
    if p.at_kw(kw::DEFAULT) {
        p.bump();
    } else if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
        ident_token(p);
    } else {
        p.error(E::ExpectedIdentifier);
    }
}

/// Whether the core `ALTER_COLUMN_ACTION` reads the column subcommand at `n` (`TYPE`, `SET DATA
/// TYPE`, `SET|DROP DEFAULT`, `SET|DROP NOT NULL`); `n` is relative to the subcommand.
fn column_action_core(p: &Parser<'_>, n: usize) -> bool {
    let w = |k: usize, s: &str| nth_word(p, n + k, s);
    w(0, "TYPE")
        || (w(0, "SET") && w(1, "DATA") && w(2, "TYPE"))
        || (w(0, "SET") && w(1, "DEFAULT"))
        || (w(0, "DROP") && w(1, "DEFAULT"))
        || ((w(0, "SET") || w(0, "DROP")) && w(1, "NOT") && w(2, "NULL"))
}

/// Whether a column subcommand the tree reads starts at the token `n` ahead.
fn column_action_known(p: &Parser<'_>, n: usize) -> bool {
    let w = |k: usize, s: &str| nth_word(p, n + k, s);
    column_action_core(p, n)
        || (w(0, "SET")
            && (w(1, "EXPRESSION")
                || w(1, "STATISTICS")
                || w(1, "STORAGE")
                || w(1, "COMPRESSION")
                || w(1, "GENERATED")
                || p.nth(n + 1) == K::L_PAREN
                || seq_option_word(p, n + 1)))
        || (w(0, "RESET") && p.nth(n + 1) == K::L_PAREN)
        || (w(0, "DROP") && (w(1, "EXPRESSION") || w(1, "IDENTITY")))
        || (w(0, "ADD") && w(1, "GENERATED"))
        || w(0, "RESTART")
        || (w(0, "OPTIONS") && p.nth(n + 1) == K::L_PAREN)
}

/// Whether a sequence option (`SeqOptElem`) starts at `n`.
fn seq_option_word(p: &Parser<'_>, n: usize) -> bool {
    let w = |s: &str| nth_word(p, n, s);
    w("AS")
        || w("CACHE")
        || w("MAXVALUE")
        || w("MINVALUE")
        || w("INCREMENT")
        || w("START")
        || w("RESTART")
        || w("CYCLE")
        || (w("NO")
            && (nth_word(p, n + 1, "CYCLE")
                || nth_word(p, n + 1, "MAXVALUE")
                || nth_word(p, n + 1, "MINVALUE")))
        || (w("OWNED") && nth_word(p, n + 1, "BY"))
}

/// ## m5-t14c: `ALTER_COLUMN_CMD`, the other column subcommands (`statistics_only`: after a
/// column number, only `SET STATISTICS`).
fn alter_column_cmd(p: &mut Parser<'_>, statistics_only: bool) {
    let m = p.start();
    let w = |p: &Parser<'_>, k: usize, s: &str| nth_word(p, k, s);
    if w(p, 0, "SET") && w(p, 1, "STATISTICS") {
        p.bump();
        p.bump();
        if p.at_kw(kw::DEFAULT) {
            p.bump();
        } else {
            signed_iconst(p);
        }
    } else if statistics_only {
        p.error(E::UnexpectedToken);
    } else if w(p, 0, "SET") && w(p, 1, "EXPRESSION") {
        p.bump();
        p.bump();
        p.expect_kw(kw::AS);
        paren_expr_children(p);
    } else if w(p, 0, "DROP") && (w(p, 1, "EXPRESSION") || w(p, 1, "IDENTITY")) {
        p.bump();
        p.bump();
        if_exists(p);
    } else if (w(p, 0, "SET") || w(p, 0, "RESET")) && p.nth(1) == K::L_PAREN {
        p.bump();
        rel_options_node(p);
    } else if w(p, 0, "SET") && (w(p, 1, "STORAGE") || w(p, 1, "COMPRESSION")) {
        p.bump();
        p.bump();
        word_or_default(p);
    } else if w(p, 0, "ADD") && w(p, 1, "GENERATED") {
        p.bump();
        p.bump();
        generated_when(p);
        p.expect_kw(kw::AS);
        p.expect_kw(kw::IDENTITY);
        if p.at(K::L_PAREN) {
            identity_options(p);
        }
    } else if w(p, 0, "OPTIONS") {
        p.bump();
        generic_options(p);
    } else {
        // `alter_identity_column_option_list`: one or more.
        let mut any = false;
        while identity_alter_option(p) {
            any = true;
        }
        if !any {
            p.error(E::UnexpectedToken);
        }
    }
    m.complete(p, K::ALTER_COLUMN_CMD);
}

/// `ALWAYS` or `BY DEFAULT` (`generated_when`), or an error.
fn generated_when(p: &mut Parser<'_>) {
    if p.at_kw(kw::ALWAYS) {
        p.bump();
    } else if p.at_kw(kw::BY) && p.nth_at_kw(1, kw::DEFAULT) {
        p.bump();
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// A `SignedIconst` as a `SIGNED_NUMBER` (an `int4`), or an error.
fn signed_iconst(p: &mut Parser<'_>) {
    let n = usize::from(at_op(p, "+") || at_op(p, "-"));
    if p.nth(n) == K::NUMBER && fits_int4(p.nth_text(n)) {
        signed_number(p, true);
    } else {
        p.error(E::ExpectedExpression);
    }
}

/// `IDENTITY_ALTER_OPTION { 'SET' 'GENERATED' … | 'RESTART' ('WITH'? SIGNED_NUMBER)? | 'SET'
/// SEQUENCE_OPTION }` when one is here (the server refuses `SET AS|RESTART|OWNED BY`: "sequence
/// option … not supported here").
fn identity_alter_option(p: &mut Parser<'_>) -> bool {
    let m = p.start();
    if p.at_kw(kw::RESTART) {
        p.bump();
        if p.eat_kw(kw::WITH) || nth_signed_number(p, 0) {
            signed_number(p, false);
        }
    } else if p.at_kw(kw::SET) && p.nth_at_kw(1, kw::GENERATED) {
        p.bump();
        p.bump();
        generated_when(p);
    } else if p.at_kw(kw::SET) && seq_option_word(p, 1) {
        p.bump();
        if p.at_kw(kw::AS) || p.at_kw(kw::RESTART) || p.at_kw(kw::OWNED) {
            p.error(E::UnexpectedToken);
        }
        sequence_option(p);
    } else {
        m.abandon(p);
        return false;
    }
    m.complete(p, K::IDENTITY_ALTER_OPTION);
    true
}

/// `IDENTITY_OPTIONS { '(' SEQUENCE_OPTION+ ')' }` at `(` (`OptParenthesizedSeqOptList`).
fn identity_options(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        let mut any = false;
        while sequence_option(p) {
            any = true;
        }
        if !any {
            p.error(E::UnexpectedToken);
        }
        expect_r_paren(p);
    });
    m.complete(p, K::IDENTITY_OPTIONS);
}

/// `GENERIC_OPTIONS { '(' ('ADD' | 'SET' | 'DROP')? NAME 'string'? (',' …)* ')' }` at `(` (the
/// server's `alter_generic_option_list`: `DROP name`, else a name and a string).
fn generic_options(p: &mut Parser<'_>) {
    let m = p.start();
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        m.complete(p, K::GENERIC_OPTIONS);
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let verb =
                (p.at_kw(kw::ADD) || p.at_kw(kw::SET) || p.at_kw(kw::DROP)) && nth_is_name(p, 1);
            let drop = verb && p.at_kw(kw::DROP);
            if verb {
                p.bump();
            }
            if nth_is_name(p, 0) {
                names::name_node(p, K::NAME, Pos::ColLabel);
            } else {
                p.error(E::ExpectedIdentifier);
                break;
            }
            if !drop {
                if p.at(K::STRING) {
                    p.bump();
                } else {
                    p.error(E::UnexpectedToken);
                }
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::GENERIC_OPTIONS);
}

/// ## m5-t14c: the rest of the server's `alter_table_cmd` as `ALTER_TABLE_CMD`'s children when
/// one starts here (the caller completes the node); `false`, nothing read, otherwise.
fn alter_table_cmd(p: &mut Parser<'_>) -> bool {
    let w = |p: &Parser<'_>, k: usize, s: &str| nth_word(p, k, s);
    let rls = |p: &Parser<'_>, k: usize| {
        w(p, k, "ROW") && w(p, k + 1, "LEVEL") && w(p, k + 2, "SECURITY")
    };
    if (w(p, 0, "ENABLE") || w(p, 0, "DISABLE") || w(p, 0, "FORCE")) && rls(p, 1) {
        for _ in 0..4 {
            p.bump();
        }
    } else if w(p, 0, "NO") && w(p, 1, "FORCE") && rls(p, 2) {
        for _ in 0..5 {
            p.bump();
        }
    } else if w(p, 0, "ENABLE") || w(p, 0, "DISABLE") {
        let enable = w(p, 0, "ENABLE");
        let mode = enable && (w(p, 1, "ALWAYS") || w(p, 1, "REPLICA"));
        let at = 1 + usize::from(mode);
        let trigger = w(p, at, "TRIGGER");
        if !(trigger || w(p, at, "RULE")) {
            return false;
        }
        for _ in 0..=at {
            p.bump();
        }
        // `TRIGGER ALL|USER` (not after ALWAYS|REPLICA); a rule is named.
        if trigger && !mode && (p.at_kw(kw::ALL) || p.at_kw(kw::USER)) {
            p.bump();
        } else {
            name_at(p, K::NAME_REF, Pos::ColId);
        }
    } else if w(p, 0, "REPLICA") && w(p, 1, "IDENTITY") {
        p.bump();
        p.bump();
        if p.at_kw(kw::NOTHING) || p.at_kw(kw::FULL) || p.at_kw(kw::DEFAULT) {
            p.bump();
        } else if p.at_kw(kw::USING) && p.nth_at_kw(1, kw::INDEX) {
            p.bump();
            p.bump();
            name_at(p, K::NAME_REF, Pos::ColId);
        } else {
            p.error(E::UnexpectedToken);
        }
    } else if w(p, 0, "SET") && (w(p, 1, "LOGGED") || w(p, 1, "UNLOGGED")) {
        p.bump();
        p.bump();
    } else if w(p, 0, "SET") && w(p, 1, "WITHOUT") && (w(p, 2, "OIDS") || w(p, 2, "CLUSTER")) {
        for _ in 0..3 {
            p.bump();
        }
    } else if w(p, 0, "SET") && w(p, 1, "ACCESS") && w(p, 2, "METHOD") {
        for _ in 0..3 {
            p.bump();
        }
        if p.at_kw(kw::DEFAULT) {
            p.bump();
        } else {
            name_at(p, K::NAME, Pos::ColId);
        }
    } else if w(p, 0, "SET") && w(p, 1, "TABLESPACE") {
        p.bump();
        p.bump();
        name_at(p, K::NAME, Pos::ColId);
    } else if (w(p, 0, "SET") || w(p, 0, "RESET")) && p.nth(1) == K::L_PAREN {
        p.bump();
        rel_options_node(p);
    } else if w(p, 0, "CLUSTER") && w(p, 1, "ON") {
        p.bump();
        p.bump();
        name_at(p, K::NAME_REF, Pos::ColId);
    } else if w(p, 0, "INHERIT") || (w(p, 0, "NO") && w(p, 1, "INHERIT")) {
        p.eat_kw(kw::NO);
        p.bump(); // INHERIT
        relation_name(p);
    } else if w(p, 0, "OF") {
        p.bump();
        if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
            names::qualified_name(p, Pos::ColId);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    } else if w(p, 0, "NOT") && w(p, 1, "OF") {
        p.bump();
        p.bump();
    } else if w(p, 0, "VALIDATE") && w(p, 1, "CONSTRAINT") {
        p.bump();
        p.bump();
        name_at(p, K::NAME_REF, Pos::ColId);
    } else if w(p, 0, "ALTER") && w(p, 1, "CONSTRAINT") {
        p.bump();
        p.bump();
        name_at(p, K::NAME_REF, Pos::ColId);
        if p.at_kw(kw::INHERIT) {
            // ## m5-t14c-fr1: PG 18's, as `NO INHERIT` is.
            since(p, PG18);
            p.bump();
        } else {
            constraint_attributes(p, CasFor::AlterConstraint);
        }
    } else if w(p, 0, "OPTIONS") && p.nth(1) == K::L_PAREN {
        p.bump();
        generic_options(p);
    } else {
        return false;
    }
    true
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

/// How a dropped, commented or renamed object is named.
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
    /// ## m5-t14c: `name (args | * | [args] ORDER BY args)` (`aggregate_with_argtypes`).
    Aggregate,
    /// ## m5-t14c: `op (type | NONE, type | NONE)` (`operator_with_argtypes`).
    Operator,
    /// ## m5-t14c: `name USING method` (`OPERATOR CLASS|FAMILY`).
    OpClass,
    /// ## m5-t14c: `(type AS type)` (`CAST`).
    Cast,
    /// ## m5-t14c: `FOR type LANGUAGE name` (`TRANSFORM`).
    Transform,
    /// ## m5-t14c: `LARGE OBJECT n` (a number).
    LargeObject,
    /// ## m5-t14c: a role (`RoleId`: `ALTER ROLE|USER|GROUP … RENAME`).
    Role,
}

/// Which statement reads an object kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KindsOf {
    Drop,
    Comment,
    Rename,
}

/// The object kind words at `n` (`TABLE`, `MATERIALIZED VIEW`, `OPERATOR CLASS`, …) the `DROP`,
/// `COMMENT` and `ALTER … RENAME` rules read, with their count and naming; `None` for any other
/// (## m5-t14c: every kind of the server's `DropStmt`, `CommentStmt` and `RenameStmt`).
fn object_kind_at(p: &Parser<'_>, n: usize, of: KindsOf) -> Option<(usize, Naming)> {
    let w = |k: usize, s: &str| nth_word(p, n + k, s);
    let comment = of == KindsOf::Comment;
    let rename = of == KindsOf::Rename;
    Some(
        if (w(0, "MATERIALIZED") && w(1, "VIEW")) || (w(0, "FOREIGN") && w(1, "TABLE")) {
            (2, Naming::Any)
        } else if w(0, "FOREIGN") && w(1, "DATA") && w(2, "WRAPPER") {
            (3, Naming::Plain)
        } else if w(0, "TEXT")
            && w(1, "SEARCH")
            && (w(2, "PARSER") || w(2, "DICTIONARY") || w(2, "TEMPLATE") || w(2, "CONFIGURATION"))
        {
            (3, Naming::Any)
        } else if (w(0, "ACCESS") && w(1, "METHOD"))
            || (w(0, "EVENT") && w(1, "TRIGGER"))
            || (w(0, "PROCEDURAL") && w(1, "LANGUAGE"))
        {
            (2, Naming::Plain)
        } else if w(0, "OPERATOR") && (w(1, "CLASS") || w(1, "FAMILY")) {
            (2, Naming::OpClass)
        } else if w(0, "TABLE")
            || w(0, "VIEW")
            || w(0, "INDEX")
            || w(0, "SEQUENCE")
            || w(0, "TYPE")
            || w(0, "DOMAIN")
            || w(0, "COLLATION")
            || w(0, "CONVERSION")
            || w(0, "STATISTICS")
        {
            (1, Naming::Any)
        } else if w(0, "SCHEMA")
            || w(0, "EXTENSION")
            || w(0, "LANGUAGE")
            || w(0, "PUBLICATION")
            || w(0, "SERVER")
        {
            (1, Naming::Plain)
        } else if w(0, "FUNCTION") || w(0, "PROCEDURE") || w(0, "ROUTINE") {
            (1, Naming::Routine)
        } else if w(0, "AGGREGATE") {
            (1, Naming::Aggregate)
        } else if w(0, "OPERATOR") {
            (1, Naming::Operator)
        } else if w(0, "CAST") && !rename {
            (1, Naming::Cast)
        } else if w(0, "TRANSFORM") && !rename {
            (1, Naming::Transform)
        } else if w(0, "TRIGGER") || w(0, "POLICY") || w(0, "RULE") {
            (1, Naming::OnTable)
        } else if comment && w(0, "COLUMN") {
            (1, Naming::Column)
        } else if comment && w(0, "CONSTRAINT") {
            (1, Naming::OnTable)
        } else if comment && w(0, "LARGE") && w(1, "OBJECT") {
            (2, Naming::LargeObject)
        } else if ((comment || rename)
            && (w(0, "DATABASE") || w(0, "SUBSCRIPTION") || w(0, "TABLESPACE")))
            || (comment && w(0, "ROLE"))
        {
            (1, Naming::Plain)
        } else if rename && (w(0, "ROLE") || w(0, "USER") || w(0, "GROUP")) {
            (1, Naming::Role)
        } else {
            return None;
        },
    )
}

/// Whether a `DROP` of `naming` takes a list of objects.
fn drops_a_list(naming: Naming) -> bool {
    matches!(
        naming,
        Naming::Any | Naming::Plain | Naming::Routine | Naming::Aggregate | Naming::Operator
    )
}

/// The `DROP` row: `DROP_STMT { 'DROP' OBJECT_KIND 'CONCURRENTLY'? IF_EXISTS? DROP_TARGET (','
/// DROP_TARGET)* ('ON' QUALIFIED_NAME)? ('CASCADE' | 'RESTRICT')? }` for the kinds of
/// [`object_kind_at`]; any other `DROP` (`DATABASE`, `ROLE`, `OWNED`, …: other statements) is
/// an `UNKNOWN_STMT`.
pub(crate) fn drop_statement(p: &mut Parser<'_>) -> StmtKind {
    let Some((len, naming)) = object_kind_at(p, 1, KindsOf::Drop) else {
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
        if !drops_a_list(naming) || !p.eat(K::COMMA) {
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

// ## m5-t26 (R-M5-92, named exception)
/// The `DROP OWNED` row: `DROP_OWNED_STMT { 'DROP' 'OWNED' 'BY' NAME (',' NAME)* ('CASCADE' |
/// 'RESTRICT')? }`, each role a `RoleSpec` (`CURRENT_ROLE`, `CURRENT_USER`, `SESSION_USER` or a
/// non-reserved word; never `none`). `DROP OWNED` without `BY` is an `UNKNOWN_STMT`.
pub(crate) fn drop_owned_statement(p: &mut Parser<'_>) -> StmtKind {
    if !nth_word(p, 2, "BY") {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump(); // DROP
    p.bump(); // OWNED
    p.bump(); // BY
    loop {
        if !role_spec(p) || !p.eat(K::COMMA) {
            break;
        }
    }
    drop_behavior(p);
    finish_statement(p);
    StmtKind::DropOwned
}

/// `DROP_TARGET { QUALIFIED_NAME PARAM_LIST? | OBJECT_SIGNATURE }`.
fn drop_target(p: &mut Parser<'_>, naming: Naming) {
    let m = p.start();
    object_ref(p, naming);
    m.complete(p, K::DROP_TARGET);
}

/// One object of `naming` as children of the caller's node: a `QUALIFIED_NAME` (a routine's
/// with its `PARAM_LIST`), or (## m5-t14c) an `OBJECT_SIGNATURE` for aggregates, operators,
/// operator classes and families, casts and transforms, or a large object's number. `name ON
/// table`'s `ON table` is the caller's.
fn object_ref(p: &mut Parser<'_>, naming: Naming) {
    match naming {
        Naming::Any | Naming::Column => {
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
                names::qualified_name(p, Pos::ColId);
            } else {
                p.error(E::ExpectedIdentifier);
            }
        }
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
        }
        Naming::Role => {
            let q = p.start();
            role_id(p, K::NAME_REF);
            q.complete(p, K::QUALIFIED_NAME);
        }
        Naming::LargeObject => {
            if !signed_number(p, false) {
                p.error(E::ExpectedExpression);
            }
        }
        Naming::Aggregate
        | Naming::Operator
        | Naming::OpClass
        | Naming::Cast
        | Naming::Transform => object_signature(p, naming),
    }
}

/// ## m5-t14c: a role name for `RoleId`: a `NonReservedWord` other than `public` and `none` (the
/// server's grammar: "role name … is reserved"), as a `kind` node.
fn role_id(p: &mut Parser<'_>, kind: K) {
    let reserved =
        names::folded_name(p.current_text()).is_none_or(|n| n == "public" || n == "none");
    if non_reserved_word(p, 0) && !(p.at(K::WORD) && reserved) {
        let m = p.start();
        ident_token(p);
        m.complete(p, kind);
    } else {
        p.error(E::ExpectedIdentifier);
    }
}

/// ## m5-t14c: `OBJECT_SIGNATURE { … }` for `naming` (the server's `aggregate_with_argtypes`,
/// `operator_with_argtypes`, `any_name USING name`, `'(' Typename AS Typename ')'`, `FOR
/// Typename LANGUAGE name`).
fn object_signature(p: &mut Parser<'_>, naming: Naming) {
    let m = p.start();
    match naming {
        Naming::Aggregate => {
            routine_name(p);
            aggregate_args(p);
        }
        Naming::Operator => {
            // `any_operator`: `(ColId '.')* op`.
            while nth_is_name(p, 0) && p.nth(1) == K::DOT {
                names::name_node(p, K::NAME_REF, Pos::ColId);
                p.bump(); // .
            }
            if p.at(K::OP) && !matches!(p.current_text(), "::" | ":" | ":=" | "=>") {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
            operator_args(p);
        }
        Naming::OpClass => {
            if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
                names::qualified_name(p, Pos::ColId);
            } else {
                p.error(E::ExpectedIdentifier);
            }
            if p.expect_kw(kw::USING) {
                name_at(p, K::NAME, Pos::ColId);
            }
        }
        Naming::Cast => {
            if p.at(K::L_PAREN) {
                let _ = p.nest(|p| {
                    p.bump(); // (
                    type_ref(p);
                    if p.expect_kw(kw::AS) {
                        type_ref(p);
                    }
                    expect_r_paren(p);
                });
            } else {
                p.error(E::UnexpectedToken);
            }
        }
        _ => {
            // `FOR Typename LANGUAGE name`.
            if p.expect_kw(kw::FOR) {
                type_ref(p);
            }
            if p.expect_kw(kw::LANGUAGE) {
                name_at(p, K::NAME, Pos::ColId);
            }
        }
    }
    m.complete(p, K::OBJECT_SIGNATURE);
}

/// `'(' ('*' | PARAM, … [ORDER BY PARAM, …] | ORDER BY PARAM, …) ')'` (`aggr_args`).
fn aggregate_args(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        if at_op(p, "*") {
            p.bump();
        } else {
            let mut direct = Vec::new();
            if !(p.at_kw(kw::ORDER) && p.nth_at_kw(1, kw::BY)) {
                direct = aggregate_params(p);
            }
            if p.at_kw(kw::ORDER) && p.nth_at_kw(1, kw::BY) {
                p.bump();
                p.bump();
                let ordered = aggregate_params(p);
                // `makeOrderedSetArgs`: after a VARIADIC direct argument, exactly one VARIADIC
                // aggregated argument of the same type (compared by its spelling: fail closed).
                if let Some(last) = direct.last()
                    && last.iter().take(2).any(|w| w == "variadic")
                    && !(ordered.len() == 1 && ordered[0] == *last)
                {
                    p.error(E::UnexpectedToken);
                }
            }
        }
        expect_r_paren(p);
    });
}

/// `PARAM (',' PARAM)*` (`aggr_args_list`: `func_arg`s, no defaults; the server's grammar refuses
/// `OUT`/`INOUT`: "aggregates cannot have output arguments"); answers each parameter's tokens
/// (words in lower case), as [`aggregate_params`]' ordered-set check compares them.
fn aggregate_params(p: &mut Parser<'_>) -> Vec<Vec<String>> {
    let mut all = Vec::new();
    loop {
        let mut words = Vec::new();
        let mut n = 0;
        let mut depth = 0u32;
        while n < 256 {
            match p.nth(n) {
                K::EOF | K::SEMICOLON => break,
                // ## m5-t14c-fr1: a `]` at the parameter's level ends the scan too (it was a
                // `u32` underflow: a panic in debug builds).
                K::COMMA | K::R_PAREN | K::R_BRACK if depth == 0 => break,
                K::WORD
                    if depth == 0 && p.nth_at_kw(n, kw::ORDER) && p.nth_at_kw(n + 1, kw::BY) =>
                {
                    break;
                }
                K::L_PAREN | K::L_BRACK => depth += 1,
                K::R_PAREN | K::R_BRACK => depth = depth.saturating_sub(1),
                _ => {}
            }
            let t = p.nth_text(n);
            words.push(if p.nth(n) == K::WORD {
                t.to_ascii_lowercase()
            } else {
                t.to_string()
            });
            n += 1;
        }
        if param(p, false) {
            p.error(E::UnexpectedToken);
        }
        all.push(words);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    all
}

/// `'(' (Typename | NONE) ',' (Typename | NONE) ')'` (`oper_argtypes`: two types, `NONE` for
/// at most one; the one-type form is an error in the server's grammar).
fn operator_args(p: &mut Parser<'_>) {
    if !p.at(K::L_PAREN) {
        p.error(E::UnexpectedToken);
        return;
    }
    let _ = p.nest(|p| {
        p.bump(); // (
        let mut nones = 0;
        for i in 0..2 {
            if i == 1 && !p.expect(K::COMMA, E::UnexpectedToken) {
                break;
            }
            if p.at_kw(kw::NONE) && matches!(p.nth(1), K::COMMA | K::R_PAREN) {
                nones += 1;
                p.bump();
            } else {
                type_ref(p);
            }
        }
        if nones == 2 {
            p.error(E::UnexpectedToken);
        }
        expect_r_paren(p);
    });
}

/// The `TRUNCATE` row: `TRUNCATE_STMT { 'TRUNCATE' 'TABLE'? ('ONLY'? QUALIFIED_NAME '*'?) (','
/// …)* (('RESTART' | 'CONTINUE') 'IDENTITY')? ('CASCADE' | 'RESTRICT')? }`.
pub(crate) fn truncate_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // TRUNCATE
    p.eat_kw(kw::TABLE);
    loop {
        let only = p.eat_kw(kw::ONLY);
        if only && p.at(K::L_PAREN) {
            p.error(E::NotModelled);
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

/// The `COMMENT` row: `COMMENT_STMT { 'COMMENT' 'ON' OBJECT_KIND (QUALIFIED_NAME PARAM_LIST? |
/// OBJECT_SIGNATURE | SIGNED_NUMBER) ('ON' 'DOMAIN'? QUALIFIED_NAME)? 'IS' ('string' | 'NULL')
/// }` for the kinds of [`object_kind_at`]; any other is an `UNKNOWN_STMT`.
pub(crate) fn comment_statement(p: &mut Parser<'_>) -> StmtKind {
    let found = nth_word(p, 1, "ON")
        .then(|| object_kind_at(p, 2, KindsOf::Comment))
        .flatten();
    let Some((len, naming)) = found else {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    p.bump(); // COMMENT
    p.bump(); // ON
    let constraint = nth_word(p, 0, "CONSTRAINT");
    object_kind(p, len);
    object_ref(p, naming);
    if naming == Naming::OnTable && p.expect_kw(kw::ON) {
        if constraint && p.at_kw(kw::DOMAIN) {
            // `COMMENT ON CONSTRAINT c ON DOMAIN d`.
            p.bump();
        }
        relation_name(p);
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

/// ## m5-t14c: the token count of a balanced `( … )` at the token `n` ahead (bounded), or `None`.
fn balanced_len(p: &Parser<'_>, n: usize) -> Option<usize> {
    if p.nth(n) != K::L_PAREN {
        return None;
    }
    let mut depth = 0u32;
    let mut i = n;
    while i < n + 4096 {
        match p.nth(i) {
            K::EOF | K::SEMICOLON => return None,
            K::L_PAREN => depth += 1,
            K::R_PAREN => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i + 1 - n);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// ## m5-t14c: the token count of an object reference of `naming` at the token `n` ahead (as
/// [`object_ref`] and `ON table` read it), looked at without reading; 0 when none is there.
fn object_ref_len(p: &Parser<'_>, n: usize, naming: Naming) -> usize {
    match naming {
        Naming::Any | Naming::Column => qualified_len(p, n),
        Naming::Plain | Naming::Role => usize::from(nth_is_name(p, n)),
        Naming::Routine | Naming::Aggregate => {
            let len = qualified_len(p, n);
            if len == 0 {
                return 0;
            }
            len + balanced_len(p, n + len).unwrap_or(0)
        }
        Naming::OnTable => {
            if nth_is_name(p, n) && nth_word(p, n + 1, "ON") {
                let t = qualified_len(p, n + 2);
                if t > 0 { 2 + t } else { 0 }
            } else {
                0
            }
        }
        Naming::OpClass => {
            let len = qualified_len(p, n);
            if len > 0 && nth_word(p, n + len, "USING") && nth_is_name(p, n + len + 1) {
                len + 2
            } else {
                0
            }
        }
        Naming::Operator => {
            let mut i = n;
            while nth_is_name(p, i) && p.nth(i + 1) == K::DOT {
                i += 2;
            }
            if p.nth(i) != K::OP {
                return 0;
            }
            i += 1;
            balanced_len(p, i).map_or(0, |l| i + l - n)
        }
        Naming::Cast | Naming::Transform | Naming::LargeObject => 0,
    }
}

/// ## m5-t14c: `ALTER kind name … RENAME TO new` for the kinds the `ALTER` row reads no other
/// form of (`AGGREGATE`, `COLLATION`, `CONVERSION`, `DATABASE`, `FOREIGN DATA WRAPPER`,
/// `FUNCTION`, `PROCEDURE`, `ROUTINE`, `[PROCEDURAL] LANGUAGE`, `OPERATOR CLASS|FAMILY`,
/// `POLICY`, `PUBLICATION`, `SERVER`, `SUBSCRIPTION`, `RULE`, `TRIGGER`, `EVENT TRIGGER`,
/// `ROLE`, `USER`, `GROUP`, `TABLESPACE`, `STATISTICS`, `TEXT SEARCH …`): the kind and whether
/// the statement is exactly that form; `None` when the kind is another.
fn rename_object_form(p: &Parser<'_>) -> Option<(usize, Naming, bool)> {
    let (len, naming) = object_kind_at(p, 1, KindsOf::Rename)?;
    // `EXTENSION` and `ACCESS METHOD` have no `RENAME` form in the server's grammar.
    let handled_elsewhere = [
        "TABLE",
        "VIEW",
        "INDEX",
        "SEQUENCE",
        "TYPE",
        "DOMAIN",
        "SCHEMA",
        "EXTENSION",
        "ACCESS",
    ]
    .iter()
    .any(|w| nth_word(p, 1, w))
        || (nth_word(p, 1, "MATERIALIZED")
            || (nth_word(p, 1, "FOREIGN") && nth_word(p, 2, "TABLE")))
        || naming == Naming::Operator;
    if handled_elsewhere {
        return None;
    }
    let mut n = 1 + len;
    if nth_word(p, 1, "POLICY") && p.nth_at_kw(n, kw::IF) && p.nth_at_kw(n + 1, kw::EXISTS) {
        n += 2;
    }
    let r = object_ref_len(p, n, naming);
    let exact = r > 0 && nth_word(p, n + r, "RENAME") && nth_word(p, n + r + 1, "TO");
    Some((len, naming, exact))
}

/// `RENAME_STMT { 'ALTER' OBJECT_KIND IF_EXISTS? (QUALIFIED_NAME PARAM_LIST? | OBJECT_SIGNATURE)
/// ('ON' QUALIFIED_NAME)? 'RENAME' 'TO' NAME }` (the caller checked [`rename_object_form`]).
fn rename_object(p: &mut Parser<'_>, len: usize, naming: Naming) -> StmtKind {
    p.bump(); // ALTER
    let policy = nth_word(p, 0, "POLICY");
    object_kind(p, len);
    if policy {
        if_exists(p);
    }
    object_ref(p, naming);
    if naming == Naming::OnTable && p.expect_kw(kw::ON) {
        relation_name(p);
    }
    p.bump(); // RENAME
    p.bump(); // TO
    if naming == Naming::Role {
        role_id(p, K::NAME);
    } else {
        name_at(p, K::NAME, Pos::ColId);
    }
    StmtKind::Rename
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
    // ## m5-t14c-fr1: `WITH TIME|ORDINALITY` is the lexer's `WITH_LA`, never an option list.
    if p.at_kw(kw::WITH) && names::nth_lookahead_token(p, 0) {
        p.error(E::UnexpectedToken);
    } else if p.at_kw(kw::WITH) {
        if on {
            // ## m5-t14b-fr1: `WITH GRANT OPTION` for privileges.
            if p.nth_at_kw(1, kw::GRANT) && p.nth_at_kw(2, kw::OPTION) {
                p.bump();
                p.bump();
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
        } else {
            role_grant_options(p);
        }
    }
    granted_by(p);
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
    // ## m5-t14c: `REVOKE ColId OPTION FOR roles` (`ADMIN`, PG 16's `INHERIT`, `SET`).
    let role_option = !p.at_kw(kw::GRANT) && nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId);
    let option_for = (p.at_kw(kw::GRANT) || role_option)
        && p.nth_at_kw(1, kw::OPTION)
        && p.nth_at_kw(2, kw::FOR);
    let admin = option_for && !p.at_kw(kw::GRANT);
    if option_for {
        if admin && !p.at_kw(kw::ADMIN) {
            since(p, PG16);
            ident_token(p);
        } else {
            p.bump();
        }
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
    granted_by(p);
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
    let (mut items, mut all) = (0usize, false);
    loop {
        items += 1;
        all |= p.at_kw(kw::ALL);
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
    if all && items > 1 {
        // ## m5-t14c-fr1: `ALL [PRIVILEGES]` stands alone (`privileges: ALL … | privilege_list`).
        p.error(E::UnexpectedToken);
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
    } else if w(p, "FOREIGN") && nth_word(p, 1, "DATA") && nth_word(p, 2, "WRAPPER") {
        // ## m5-t14c: `FOREIGN DATA WRAPPER name, …`.
        for _ in 0..3 {
            ident_token(p);
        }
        plain = true;
    } else if w(p, "FOREIGN") && nth_word(p, 1, "SERVER") {
        ident_token(p);
        ident_token(p);
        plain = true;
    } else if w(p, "LARGE") && nth_word(p, 1, "OBJECT") {
        // ## m5-t14c: `LARGE OBJECT n, …` (`NumericOnly_list`).
        ident_token(p);
        ident_token(p);
        loop {
            signed_number(p, false);
            if !p.eat(K::COMMA) {
                return;
            }
        }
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
                // ## m5-t14c: the argument types (`function_with_argtypes`).
                param_list(p, false);
            }
        } else {
            relation_name(p);
        }
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

/// ## m5-t14c: `GRANTED BY RoleSpec` when it is here (tokens and a `NAME` of the statement).
fn granted_by(p: &mut Parser<'_>) {
    if p.at_kw(kw::GRANTED) && p.nth_at_kw(1, kw::BY) {
        p.bump();
        p.bump();
        role_spec(p);
    }
}

/// ## m5-t14c: a role grant's `WITH option value, …` (`grant_role_opt_list`: a `ColLabel`, then
/// `OPTION`, `TRUE` or `FALSE`; PG 16's form but `ADMIN OPTION`), at `WITH`.
fn role_grant_options(p: &mut Parser<'_>) {
    p.bump(); // WITH
    loop {
        if !nth_is_name(p, 0) || names::nth_lookahead_token(p, 0) {
            p.error(E::ExpectedIdentifier);
            return;
        }
        let admin_option = p.at_kw(kw::ADMIN) && p.nth_at_kw(1, kw::OPTION);
        if !admin_option {
            since(p, PG16);
        }
        if p.at_kw(kw::ADMIN) {
            p.bump();
        } else {
            ident_token(p);
        }
        if p.at_kw(kw::OPTION) || p.at_kw(kw::TRUE) || p.at_kw(kw::FALSE) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        if !p.eat(K::COMMA) {
            return;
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
