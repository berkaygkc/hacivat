//! PostgreSQL utility statements (M5 Task 14b; SQL-PARSE-02 PG, R-M5-10), as the server's
//! grammar reads them (libpg_query, PG 18):
//!
//! - `SET [SESSION|LOCAL] name TO|= value, … | DEFAULT`, `… FROM CURRENT`, `SET TIME ZONE …`,
//!   `SET ROLE …`, `SET SESSION AUTHORIZATION …`, `SET SCHEMA '…'`, `SET NAMES '…'`, `SET
//!   TRANSACTION …`; `RESET …`; `SHOW …` (`VariableSetStmt`, `VariableShowStmt`);
//! - `BEGIN`, `START TRANSACTION`, `COMMIT`/`END`, `ROLLBACK`/`ABORT`, `SAVEPOINT`, `RELEASE`
//!   (`TransactionStmt`);
//! - `EXPLAIN [ANALYZE] [VERBOSE] | (option [value], …) statement`: the explained statement is
//!   a child statement node read by its own dispatch row (the classifier sees what `EXPLAIN
//!   ANALYZE` runs), one of the server's `ExplainableStmt`s, at the top level (a data-modifying
//!   CTE in it is the server's to run);
//! - `COPY table [(cols)] FROM|TO …` and `COPY (query) TO …` (the query a child statement node,
//!   analysed by the server as a top-level statement);
//! - `CALL`, `DO` (the code one string token, D-04), `LOCK`, `VACUUM`, `ANALYZE`;
//! - `PREPARE name [(types)] AS statement` (a child statement node at the top level), `EXECUTE`,
//!   `DEALLOCATE`; `DECLARE … CURSOR FOR query` (no data-modifying CTE: the server refuses it),
//!   `FETCH`/`MOVE`, `CLOSE`; `LISTEN`, `UNLISTEN`, `NOTIFY`; `DISCARD`; `REFRESH MATERIALIZED
//!   VIEW`.
//!
//! A form the list does not hold (`SET CONSTRAINTS`, `PREPARE TRANSACTION`, `COMMIT PREPARED`,
//! `REFRESH COLLATION`, …: other statements) is an `UNKNOWN_STMT`, decided before anything is
//! read.

use sql_dialect::{ServerVersion, kw};
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::ddl::{
    ident_token, name_at, non_reserved_word, nth_signed_number, nth_word, signed_number,
    starts_select, with_data,
};
use super::dml::since;
use super::names::{self, Pos, nth_name_ok, qualified_len};
use super::select::{name_list, relation_name, select_stmt_node};
use super::types::type_ref;
use crate::ParseErrorCode as E;
use crate::grammar::core::{
    at_op, expect_r_paren, expr_or_missing, finish_group, finish_statement, missing_expr,
    nth_is_name, nth_starts_query,
};
use crate::grammar::find_row;
use crate::parser::Parser;

/// `MERGE` as a `PreparableStmt` (`PREPARE … AS MERGE`, `COPY (MERGE …)`): PostgreSQL 17.
const MERGE_PREPARABLE: ServerVersion = ServerVersion::new(17, 0, 0);

/// The statements `EXPLAIN` takes (`ExplainableStmt`).
const EXPLAINABLE: &[StmtKind] = &[
    StmtKind::Select,
    StmtKind::Values,
    StmtKind::Table,
    StmtKind::Insert,
    StmtKind::Update,
    StmtKind::Delete,
    StmtKind::Merge,
    StmtKind::DeclareCursor,
    StmtKind::CreateTableAs,
    StmtKind::CreateMaterializedView,
    StmtKind::RefreshMaterializedView,
    StmtKind::Execute,
];

/// The statements `PREPARE … AS` and `COPY (…)` take (`PreparableStmt`).
const PREPARABLE: &[StmtKind] = &[
    StmtKind::Select,
    StmtKind::Values,
    StmtKind::Table,
    StmtKind::Insert,
    StmtKind::Update,
    StmtKind::Delete,
    StmtKind::Merge,
];

// ---------------------------------------------------------------- child statements

/// The statement at the current token, read by its own dispatch row's rule as a child
/// statement node of the caller's (its kind checked against the row's and against `allowed`);
/// answers its kind, or `Unknown` with an `ERROR` node and an error.
fn child_statement(p: &mut Parser<'_>, allowed: &[StmtKind]) -> StmtKind {
    let first = match p.current() {
        K::L_PAREN => "(",
        K::WORD => p.current_text(),
        _ => "",
    };
    let second = if p.nth(1) == K::WORD {
        p.nth_text(1)
    } else {
        ""
    };
    let row = find_row(&super::STMT_TABLE, first, second)
        .filter(|r| r.kinds.iter().any(|k| allowed.contains(k)));
    let m = p.start();
    let Some(row) = row else {
        p.error(E::UnexpectedToken);
        if p.depth() == 0 {
            p.skip_unknown_statement();
        } else {
            finish_group(p);
        }
        m.complete(p, K::ERROR);
        return StmtKind::Unknown;
    };
    let kind = (row.parse)(p);
    if kind != StmtKind::Unknown && row.kinds.contains(&kind) && allowed.contains(&kind) {
        m.complete(p, kind.node_kind());
        kind
    } else {
        p.error(E::UnexpectedToken);
        m.complete(p, K::ERROR);
        StmtKind::Unknown
    }
}

// ---------------------------------------------------------------- SET, RESET, SHOW

/// The `SET` row: `SET_STMT { 'SET' SET_ASSIGNMENT }` (one assignment: `SET a = 1, b = 2` is
/// an error on the server). `SET CONSTRAINTS` (`ConstraintsSetStmt`) and `SET SESSION
/// CHARACTERISTICS` are `UNKNOWN_STMT`s.
pub(crate) fn set_statement(p: &mut Parser<'_>) -> StmtKind {
    let prefix = usize::from(nth_word(p, 1, "SESSION") || nth_word(p, 1, "LOCAL"));
    if nth_word(p, 1, "CONSTRAINTS")
        || (nth_word(p, 1 + prefix, "SESSION") && nth_word(p, 2 + prefix, "CHARACTERISTICS"))
    {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump(); // SET
    set_assignment(p, false);
    finish_statement(p);
    StmtKind::Set
}

/// `SET_ASSIGNMENT` (the server's `set_rest`; `routine`: a routine's `SET` option, which takes
/// `set_rest_more` only).
pub(crate) fn set_assignment(p: &mut Parser<'_>, routine: bool) {
    let m = p.start();
    if !routine
        && ((p.at_kw(kw::SESSION) && !p.nth_at_kw(1, kw::AUTHORIZATION)) || p.at_kw(kw::LOCAL))
    {
        p.bump();
    }
    let value_follows = |p: &Parser<'_>| matches!(p.nth(1), K::OP) && p.nth_text(1) == "=";
    if p.at_kw(kw::TRANSACTION) && !value_follows(p) && !p.nth_at_kw(1, kw::TO) {
        p.bump(); // TRANSACTION
        if routine || p.at_kw(kw::SNAPSHOT) {
            p.error(E::UnsupportedFeature);
        }
        transaction_modes(p, true);
    } else if p.at_kw(kw::TIME) && p.nth_at_kw(1, kw::ZONE) {
        p.bump();
        p.bump();
        zone_value(p);
    } else if p.at_kw(kw::ROLE) && !value_follows(p) && !p.nth_at_kw(1, kw::TO) {
        p.bump();
        set_value(p, Value::WordOrString);
    } else if p.at_kw(kw::SESSION) && p.nth_at_kw(1, kw::AUTHORIZATION) {
        p.bump();
        p.bump();
        set_value(p, Value::WordOrStringOrDefault);
    } else if p.at_kw(kw::SCHEMA) && p.nth(1) == K::STRING {
        p.bump();
        set_value(p, Value::String);
    } else if p.at_kw(kw::NAMES) && p.nth(1) == K::STRING {
        p.bump();
        let l = p.start();
        p.bump();
        l.complete(p, K::LITERAL);
    } else if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
        var_name(p);
        if p.at_kw(kw::FROM) && p.nth_at_kw(1, kw::CURRENT) {
            p.bump();
            p.bump();
        } else if p.at_kw(kw::TO) || at_op(p, "=") {
            p.bump();
            set_value(p, Value::List);
        } else {
            p.expect_kw(kw::TO);
        }
    } else {
        p.error(E::ExpectedIdentifier);
    }
    m.complete(p, K::SET_ASSIGNMENT);
}

/// A configuration parameter's name (`var_name`: `ColId ('.' ColId)*`) as a `QUALIFIED_NAME`.
fn var_name(p: &mut Parser<'_>) {
    let m = p.start();
    names::name_node(p, K::NAME_REF, Pos::ColId);
    while p.at(K::DOT) {
        p.bump();
        name_at(p, K::NAME_REF, Pos::ColId);
    }
    m.complete(p, K::QUALIFIED_NAME);
}

/// What a `SET_VALUE` may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    /// `var_list | DEFAULT`: constants, words, `ON`.
    List,
    /// `NonReservedWord_or_Sconst`.
    WordOrString,
    /// `NonReservedWord_or_Sconst | DEFAULT`.
    WordOrStringOrDefault,
    /// `Sconst`.
    String,
}

/// `SET_VALUE { 'DEFAULT' | item (',' item)* }`, each item a constant (`LITERAL`, a signed
/// number), a word (`IDENT`) or `ON`.
fn set_value(p: &mut Parser<'_>, what: Value) {
    let m = p.start();
    let default_ok = matches!(what, Value::List | Value::WordOrStringOrDefault);
    if default_ok && p.at_kw(kw::DEFAULT) {
        p.bump();
    } else {
        loop {
            match what {
                Value::String => {
                    if p.at(K::STRING) {
                        literal(p);
                    } else {
                        p.error(E::UnexpectedToken);
                    }
                }
                Value::WordOrString | Value::WordOrStringOrDefault => {
                    if p.at(K::STRING) {
                        literal(p);
                    } else if !word_value(p) {
                        p.error(E::UnexpectedToken);
                    }
                }
                Value::List => {
                    if !value_item(p) {
                        p.error(E::ExpectedExpression);
                    }
                }
            }
            if what != Value::List || !p.eat(K::COMMA) {
                break;
            }
        }
    }
    m.complete(p, K::SET_VALUE);
}

/// `LITERAL { token }` over the current token.
fn literal(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump();
    m.complete(p, K::LITERAL);
}

/// A word value (`NonReservedWord`): an `IDENT` (a quoted identifier stays one).
fn word_value(p: &mut Parser<'_>) -> bool {
    match p.current() {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => {
            p.bump();
            true
        }
        K::WORD if non_reserved_word(p, 0) => {
            ident_token(p);
            true
        }
        _ => false,
    }
}

/// One `var_value`/option value: a string, a number (signed), `TRUE`/`FALSE` (a `LITERAL`),
/// `ON` (the keyword) or a word.
fn value_item(p: &mut Parser<'_>) -> bool {
    if p.at(K::STRING) || p.at(K::NUMBER) || p.at_kw(kw::TRUE) || p.at_kw(kw::FALSE) {
        literal(p);
        true
    } else if (at_op(p, "+") || at_op(p, "-")) && p.nth(1) == K::NUMBER {
        let m = p.start();
        p.bump();
        literal(p);
        m.complete(p, K::PREFIX_EXPR);
        true
    } else if p.at_kw(kw::ON) {
        p.bump();
        true
    } else {
        word_value(p)
    }
}

/// `SET TIME ZONE`'s value (`zone_value`): `DEFAULT`, `LOCAL`, a string, a signed number, an
/// identifier (not a keyword) or an interval literal.
fn zone_value(p: &mut Parser<'_>) {
    let m = p.start();
    if p.at_kw(kw::DEFAULT) {
        p.bump();
    } else if p.at_kw(kw::LOCAL) {
        ident_token(p);
    } else if p.at_kw(kw::INTERVAL) {
        // ## m5-t14b-fr1: the server's grammar takes `INTERVAL 'v'`, `INTERVAL 'v' HOUR`,
        // `INTERVAL 'v' HOUR TO MINUTE` and `INTERVAL(p) 'v'` only ("time zone interval must be
        // HOUR or HOUR TO MINUTE").
        let fields = if p.nth(1) == K::STRING { 2 } else { usize::MAX };
        let field =
            |w: &str| p.nth(fields) == K::WORD && p.nth_text(fields).eq_ignore_ascii_case(w);
        let any_field = ["YEAR", "MONTH", "DAY", "HOUR", "MINUTE", "SECOND"]
            .iter()
            .any(|w| field(w));
        if fields != usize::MAX && any_field {
            let to =
                p.nth(fields + 1) == K::WORD && p.nth_text(fields + 1).eq_ignore_ascii_case("TO");
            let minute = p.nth(fields + 2) == K::WORD
                && p.nth_text(fields + 2).eq_ignore_ascii_case("MINUTE");
            if !(field("HOUR") && (!to || minute)) {
                p.error(E::UnexpectedToken);
            }
        }
        match super::expr::primary(p) {
            Some(c) if c.kind() == K::TYPED_LITERAL || c.kind() == K::INTERVAL_EXPR => {}
            Some(_) => p.error(E::UnexpectedToken),
            None => {
                missing_expr(p);
            }
        }
    } else if p.at(K::STRING) || nth_signed_number(p, 0) {
        value_item(p);
    } else if p.at(K::QUOTED_IDENT) || (p.at(K::WORD) && names::nth_category(p, 0).is_none()) {
        word_value(p);
    } else {
        p.error(E::ExpectedExpression);
    }
    m.complete(p, K::SET_VALUE);
}

/// `TRANSACTION_MODE`s (`transaction_mode_list`, comma- or space-separated); `required`: at
/// least one.
fn transaction_modes(p: &mut Parser<'_>, required: bool) {
    let mut any = false;
    loop {
        if any && p.at(K::COMMA) && at_transaction_mode(p, 1) {
            p.bump();
        }
        if !at_transaction_mode(p, 0) {
            break;
        }
        let m = p.start();
        if p.at_kw(kw::ISOLATION) {
            p.bump();
            p.expect_kw(kw::LEVEL);
            isolation_level(p);
        } else if p.at_kw(kw::READ) {
            p.bump();
            p.bump(); // ONLY | WRITE
        } else {
            p.eat_kw(kw::NOT);
            p.bump(); // DEFERRABLE
        }
        m.complete(p, K::TRANSACTION_MODE);
        any = true;
    }
    if required && !any {
        p.error(E::UnexpectedToken);
    }
}

/// Whether a transaction mode starts at the token `n` ahead.
fn at_transaction_mode(p: &Parser<'_>, n: usize) -> bool {
    (p.nth_at_kw(n, kw::ISOLATION) && p.nth_at_kw(n + 1, kw::LEVEL))
        || (p.nth_at_kw(n, kw::READ)
            && (p.nth_at_kw(n + 1, kw::ONLY) || p.nth_at_kw(n + 1, kw::WRITE)))
        || p.nth_at_kw(n, kw::DEFERRABLE)
        || (p.nth_at_kw(n, kw::NOT) && p.nth_at_kw(n + 1, kw::DEFERRABLE))
}

/// `SERIALIZABLE | REPEATABLE READ | READ COMMITTED | READ UNCOMMITTED` as `IDENT`s.
fn isolation_level(p: &mut Parser<'_>) {
    let two = (nth_word(p, 0, "REPEATABLE") && nth_word(p, 1, "READ"))
        || (nth_word(p, 0, "READ")
            && (nth_word(p, 1, "COMMITTED") || nth_word(p, 1, "UNCOMMITTED")));
    if two {
        ident_token(p);
        ident_token(p);
    } else if nth_word(p, 0, "SERIALIZABLE") {
        ident_token(p);
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// The `RESET` row: `RESET_STMT { 'RESET' ('ALL' | 'TIME' 'ZONE' | 'SESSION' 'AUTHORIZATION' |
/// 'TRANSACTION' 'ISOLATION' 'LEVEL' | QUALIFIED_NAME) }`.
pub(crate) fn reset_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // RESET
    let words: &[&[&str]] = &[
        &["ALL"],
        &["TIME", "ZONE"],
        &["SESSION", "AUTHORIZATION"],
        &["TRANSACTION", "ISOLATION", "LEVEL"],
    ];
    if let Some(ws) = words
        .iter()
        .find(|ws| ws.iter().enumerate().all(|(i, w)| nth_word(p, i, w)))
    {
        for _ in 0..ws.len() {
            p.bump();
        }
    } else if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
        var_name(p);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    finish_statement(p);
    StmtKind::Reset
}

/// The `SHOW` row: `SHOW_STMT { 'SHOW' 'ident'+ }` (`ALL`, `TIME ZONE`, `TRANSACTION ISOLATION
/// LEVEL`, `SESSION AUTHORIZATION` or one parameter name; a qualified name has no place in
/// the tree).
pub(crate) fn show_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // SHOW
    let words: &[&[&str]] = &[
        &["ALL"],
        &["TIME", "ZONE"],
        &["SESSION", "AUTHORIZATION"],
        &["TRANSACTION", "ISOLATION", "LEVEL"],
    ];
    if let Some(ws) = words
        .iter()
        .find(|ws| ws.iter().enumerate().all(|(i, w)| nth_word(p, i, w)))
    {
        for _ in 0..ws.len() {
            ident_token(p);
        }
    } else if nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId) {
        if p.nth(1) == K::DOT {
            p.error(E::UnsupportedFeature);
        }
        ident_token(p);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    finish_statement(p);
    StmtKind::Show
}

// ---------------------------------------------------------------- transactions

/// The `BEGIN` and `START` rows: `BEGIN_STMT { ('BEGIN' 'WORK'|'TRANSACTION'? | 'START'
/// 'TRANSACTION') TRANSACTION_MODE (','? TRANSACTION_MODE)* }`.
pub(crate) fn begin_statement(p: &mut Parser<'_>) -> StmtKind {
    let start = p.at_kw(kw::START);
    p.bump(); // BEGIN | START
    if start {
        p.expect_kw(kw::TRANSACTION);
    } else if p.at_kw(kw::WORK) || p.at_kw(kw::TRANSACTION) {
        p.bump();
    }
    transaction_modes(p, false);
    finish_statement(p);
    StmtKind::Begin
}

/// `AND [NO] CHAIN` when it is here.
fn and_chain(p: &mut Parser<'_>) {
    if p.at_kw(kw::AND)
        && (p.nth_at_kw(1, kw::CHAIN) || (p.nth_at_kw(1, kw::NO) && p.nth_at_kw(2, kw::CHAIN)))
    {
        p.bump();
        p.eat_kw(kw::NO);
        p.bump();
    }
}

/// The `COMMIT` and `END` rows: `COMMIT_STMT { ('COMMIT' | 'END') ('WORK' | 'TRANSACTION')?
/// ('AND' 'NO'? 'CHAIN')? }`; `COMMIT PREPARED` is an `UNKNOWN_STMT`.
pub(crate) fn commit_statement(p: &mut Parser<'_>) -> StmtKind {
    if nth_word(p, 1, "PREPARED") {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump(); // COMMIT | END
    if p.at_kw(kw::WORK) || p.at_kw(kw::TRANSACTION) {
        p.bump();
    }
    and_chain(p);
    finish_statement(p);
    StmtKind::Commit
}

/// The `ROLLBACK` and `ABORT` rows: `ROLLBACK_STMT { ('ROLLBACK' | 'ABORT') ('WORK' |
/// 'TRANSACTION')? ('TO' 'SAVEPOINT'? NAME)? ('AND' 'NO'? 'CHAIN')? }` (`TO` after `ROLLBACK`
/// only); `ROLLBACK PREPARED` is an `UNKNOWN_STMT`.
pub(crate) fn rollback_statement(p: &mut Parser<'_>) -> StmtKind {
    if nth_word(p, 1, "PREPARED") {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    let rollback = p.at_kw(kw::ROLLBACK);
    p.bump(); // ROLLBACK | ABORT
    if p.at_kw(kw::WORK) || p.at_kw(kw::TRANSACTION) {
        p.bump();
    }
    if rollback && p.at_kw(kw::TO) {
        p.bump();
        p.eat_kw(kw::SAVEPOINT);
        name_at(p, K::NAME, Pos::ColId);
    } else {
        and_chain(p);
    }
    finish_statement(p);
    StmtKind::Rollback
}

/// The `SAVEPOINT` row: `SAVEPOINT_STMT { 'SAVEPOINT' NAME }`.
pub(crate) fn savepoint_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // SAVEPOINT
    name_at(p, K::NAME, Pos::ColId);
    finish_statement(p);
    StmtKind::Savepoint
}

/// The `RELEASE` row: `RELEASE_STMT { 'RELEASE' 'SAVEPOINT'? NAME }`.
pub(crate) fn release_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // RELEASE
    p.eat_kw(kw::SAVEPOINT);
    name_at(p, K::NAME, Pos::ColId);
    finish_statement(p);
    StmtKind::Release
}

// ---------------------------------------------------------------- EXPLAIN

/// The `EXPLAIN` row: `EXPLAIN_STMT { 'EXPLAIN' EXPLAIN_OPTIONS? Stmt }`: `EXPLAIN_OPTIONS {
/// EXPLAIN_FLAG+ }` for `ANALYZE [VERBOSE]` / `VERBOSE`, or `EXPLAIN_OPTIONS { '('
/// EXPLAIN_OPTION (',' EXPLAIN_OPTION)* ')' }`; the statement a child node (one of
/// `ExplainableStmt`), read at the top level.
pub(crate) fn explain_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // EXPLAIN
    // `(` opens the option list unless a parenthesised query starts there (`EXPLAIN (SELECT 1)`:
    // a reserved word is never an option name).
    if p.at(K::L_PAREN) && !nth_starts_query(p, 1) && p.nth(1) != K::L_PAREN {
        utility_options(p);
    } else if p.at_kw(kw::ANALYZE) || p.at_kw(kw::ANALYSE) || p.at_kw(kw::VERBOSE) {
        let m = p.start();
        let analyze = !p.at_kw(kw::VERBOSE);
        let f = p.start();
        p.bump();
        f.complete(p, K::EXPLAIN_FLAG);
        if analyze && p.at_kw(kw::VERBOSE) {
            let f = p.start();
            p.bump();
            f.complete(p, K::EXPLAIN_FLAG);
        }
        m.complete(p, K::EXPLAIN_OPTIONS);
    }
    child_statement(p, EXPLAINABLE);
    finish_statement(p);
    StmtKind::Explain
}

/// `EXPLAIN_OPTIONS { '(' EXPLAIN_OPTION (',' EXPLAIN_OPTION)* ')' }` at `(` (the server's
/// `utility_option_list`, also `VACUUM`'s and `ANALYZE`'s), one nesting level; each
/// `EXPLAIN_OPTION { NAME ('ident' | 'ON' | Expr)? }`: a name (a `NonReservedWord`,
/// `ANALYZE`, `ANALYSE`), then a constant, a word or `ON` (`ANALYZE true|on|1|yes`).
pub(crate) fn utility_options(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let o = p.start();
            if p.at_kw(kw::FORMAT) && names::nth_lookahead_token(p, 0) {
                // ## m5-t14c-fr1: `utility_option_name: … | FORMAT_LA` (`FORMAT json`).
                let n = p.start();
                p.bump_remap(K::IDENT);
                n.complete(p, K::NAME);
            } else if p.at_kw(kw::ANALYZE) || p.at_kw(kw::ANALYSE) || non_reserved_word(p, 0) {
                names::name_node(p, K::NAME, Pos::ColLabel);
            } else {
                p.error(E::ExpectedIdentifier);
            }
            if !(p.at(K::COMMA) || p.at(K::R_PAREN)) && !value_item(p) {
                p.error(E::UnexpectedToken);
            }
            o.complete(p, K::EXPLAIN_OPTION);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::EXPLAIN_OPTIONS);
}

// ---------------------------------------------------------------- COPY

/// The `COPY` row: `COPY_STMT { 'COPY' (QUALIFIED_NAME COLUMN_LIST? | '(' Stmt ')') ('FROM' |
/// 'TO') ('PROGRAM'? 'string' | 'STDIN' | 'STDOUT') 'WITH'? COPY_OPTIONS? WHERE_CLAUSE? }`. The
/// query is a query level whose statement the server analyses at the top level (a
/// data-modifying CTE in it is allowed: the parser's base is the query's depth); a query copies
/// `TO` only, and `WHERE` filters a `FROM` only.
pub(crate) fn copy_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // COPY
    if p.at_kw(kw::BINARY) {
        // The old `COPY BINARY t` has no place in the tree.
        p.error(E::UnsupportedFeature);
        p.bump();
    }
    let query = p.at(K::L_PAREN);
    if query {
        let _ = p.nest_query(|p| {
            p.bump(); // (
            let base = p.modifying_cte_base();
            p.set_modifying_cte_base(Some(p.depth()));
            let kind = child_statement(p, PREPARABLE);
            p.set_modifying_cte_base(base);
            if kind == StmtKind::Merge {
                since(p, MERGE_PREPARABLE);
            }
            expect_r_paren(p);
        });
    } else {
        relation_name(p);
        if p.at(K::L_PAREN) {
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        }
    }
    let from = p.at_kw(kw::FROM);
    if from || p.at_kw(kw::TO) {
        if from && query {
            p.error(E::UnexpectedToken);
        }
        p.bump();
        if p.at_kw(kw::PROGRAM) {
            p.bump();
            p.expect(K::STRING, E::UnexpectedToken);
        } else if p.at(K::STRING) || (from && p.at_kw(kw::STDIN)) || (!from && p.at_kw(kw::STDOUT))
        {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    } else {
        p.expect_kw(kw::TO);
    }
    if p.at_kw(kw::USING) || p.at_kw(kw::DELIMITERS) {
        p.error(E::UnsupportedFeature);
    }
    let with = p.eat_kw(kw::WITH);
    if p.at(K::L_PAREN) {
        copy_generic_options(p);
    } else if at_old_copy_option(p) {
        let m = p.start();
        while at_old_copy_option(p) {
            old_copy_option(p);
        }
        m.complete(p, K::COPY_OPTIONS);
    } else if with {
        p.error(E::UnexpectedToken);
    }
    if p.at_kw(kw::WHERE) {
        if !from {
            p.error(E::UnexpectedToken);
        }
        super::select::expr_clause(p, K::WHERE_CLAUSE);
    }
    finish_statement(p);
    StmtKind::Copy
}

/// `COPY_OPTIONS { '(' COPY_OPTION (',' COPY_OPTION)* ')' }` at `(` (`copy_generic_opt_list`):
/// each a name and an optional value (a constant, a word, `ON`, `DEFAULT`, `*`, a name list).
fn copy_generic_options(p: &mut Parser<'_>) {
    let m = p.start();
    let _ = p.nest(|p| {
        p.bump(); // (
        loop {
            let o = p.start();
            if nth_is_name(p, 0) {
                names::name_node(p, K::NAME, Pos::ColLabel);
            } else {
                p.error(E::ExpectedIdentifier);
            }
            if p.at(K::COMMA) || p.at(K::R_PAREN) {
            } else if p.at_kw(kw::DEFAULT) || at_op(p, "*") {
                p.bump();
            } else if p.at(K::L_PAREN) {
                name_list(p, K::COLUMN_LIST, K::NAME_REF);
            } else if !value_item(p) {
                p.error(E::UnexpectedToken);
            }
            o.complete(p, K::COPY_OPTION);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        expect_r_paren(p);
    });
    m.complete(p, K::COPY_OPTIONS);
}

/// Whether an old-style COPY option starts here (`copy_opt_item`).
fn at_old_copy_option(p: &Parser<'_>) -> bool {
    [
        "BINARY",
        "FREEZE",
        "CSV",
        "HEADER",
        "DELIMITER",
        "NULL",
        "QUOTE",
        "ESCAPE",
        "ENCODING",
        "FORCE",
    ]
    .iter()
    .any(|w| nth_word(p, 0, w))
}

/// `COPY_OPTION { NAME ('AS'? Expr)? }`: `BINARY`, `FREEZE`, `CSV`, `HEADER`, or `DELIMITER |
/// NULL | QUOTE | ESCAPE | ENCODING [AS] 'string'`; `FORCE …` has no place in the tree.
fn old_copy_option(p: &mut Parser<'_>) {
    let m = p.start();
    let with_value = ["DELIMITER", "NULL", "QUOTE", "ESCAPE", "ENCODING"]
        .iter()
        .any(|w| nth_word(p, 0, w));
    let force = nth_word(p, 0, "FORCE");
    let encoding = nth_word(p, 0, "ENCODING");
    names::name_node(p, K::NAME, Pos::ColLabel);
    if force {
        p.error(E::UnsupportedFeature);
    } else if with_value {
        if p.at_kw(kw::AS) && !encoding {
            p.bump();
        }
        if p.at(K::STRING) {
            literal(p);
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    m.complete(p, K::COPY_OPTION);
}

// ---------------------------------------------------------------- CALL, DO, LOCK

/// The `CALL` row: `CALL_STMT { 'CALL' CALL_EXPR }` (`func_application`: a name and its
/// arguments; no `FILTER`, `OVER` or `WITHIN GROUP`).
pub(crate) fn call_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CALL
    let len = qualified_len(p, 0);
    if len > 0 && p.nth(len) == K::L_PAREN {
        let m = p.start();
        names::qualified_name(p, if len == 1 { Pos::TypeFunc } else { Pos::ColId });
        super::expr::call_tail(p, false);
        m.complete(p, K::CALL_EXPR);
    } else {
        p.error(E::ExpectedIdentifier);
    }
    finish_statement(p);
    StmtKind::Call
}

/// The `DO` row: `DO_STMT { 'DO' ('LANGUAGE' NAME)? 'string' ('LANGUAGE' NAME)? }`: the code is
/// one string token (D-04), the language a word (a string language has no place in the tree).
pub(crate) fn do_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // DO
    let (mut body, mut language) = (false, false);
    loop {
        if p.at_kw(kw::LANGUAGE) {
            if language {
                p.error(E::UnexpectedToken);
            }
            language = true;
            p.bump();
            if nth_is_name(p, 0) && non_reserved_word(p, 0) {
                let m = p.start();
                ident_token(p);
                m.complete(p, K::NAME);
            } else {
                p.error(E::UnsupportedFeature);
                if p.at(K::STRING) {
                    p.bump();
                }
            }
        } else if matches!(p.current(), K::STRING | K::DOLLAR_STRING) {
            if body {
                p.error(E::UnexpectedToken);
            }
            body = true;
            p.bump();
        } else {
            break;
        }
    }
    if !body {
        p.error(E::UnexpectedToken);
    }
    finish_statement(p);
    StmtKind::Do
}

/// The `LOCK` row: `LOCK_STMT { 'LOCK' 'TABLE'? TABLE_REF (',' TABLE_REF)* LOCK_MODE? 'NOWAIT'?
/// }`, each `TABLE_REF { 'ONLY'? QUALIFIED_NAME '*'? }`, `LOCK_MODE { 'IN' 'ident'+ 'MODE' }`.
pub(crate) fn lock_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // LOCK
    p.eat_kw(kw::TABLE);
    loop {
        let m = p.start();
        let only = p.eat_kw(kw::ONLY);
        if only && p.at(K::L_PAREN) {
            p.error(E::UnsupportedFeature);
        }
        relation_name(p);
        if !only && at_op(p, "*") {
            p.bump();
        }
        m.complete(p, K::TABLE_REF);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    if p.at_kw(kw::IN) {
        const MODES: &[&[&str]] = &[
            &["SHARE", "UPDATE", "EXCLUSIVE"],
            &["SHARE", "ROW", "EXCLUSIVE"],
            &["ACCESS", "SHARE"],
            &["ROW", "SHARE"],
            &["ROW", "EXCLUSIVE"],
            &["ACCESS", "EXCLUSIVE"],
            &["SHARE"],
            &["EXCLUSIVE"],
        ];
        let m = p.start();
        p.bump(); // IN
        let mode = MODES
            .iter()
            .find(|ws| ws.iter().enumerate().all(|(i, w)| nth_word(p, i, w)));
        match mode {
            Some(ws) => {
                for _ in 0..ws.len() {
                    ident_token(p);
                }
            }
            None => p.error(E::UnexpectedToken),
        }
        p.expect_kw(kw::MODE);
        m.complete(p, K::LOCK_MODE);
    }
    p.eat_kw(kw::NOWAIT);
    finish_statement(p);
    StmtKind::Lock
}

// ---------------------------------------------------------------- VACUUM, ANALYZE

/// The `VACUUM` row: `VACUUM_STMT { 'VACUUM' (EXPLAIN_OPTIONS | 'FULL'? 'FREEZE'? 'VERBOSE'?
/// ('ANALYZE' | 'ANALYSE')?) (VACUUM_TARGET (',' VACUUM_TARGET)*)? }`.
pub(crate) fn vacuum_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // VACUUM
    if p.at(K::L_PAREN) {
        utility_options(p);
    } else {
        p.eat_kw(kw::FULL);
        p.eat_kw(kw::FREEZE);
        p.eat_kw(kw::VERBOSE);
        if p.at_kw(kw::ANALYZE) || p.at_kw(kw::ANALYSE) {
            p.bump();
        }
    }
    vacuum_targets(p);
    finish_statement(p);
    StmtKind::Vacuum
}

/// The `ANALYZE` and `ANALYSE` rows: `ANALYZE_STMT { ('ANALYZE' | 'ANALYSE') (EXPLAIN_OPTIONS |
/// 'VERBOSE')? (VACUUM_TARGET (',' VACUUM_TARGET)*)? }`.
pub(crate) fn analyze_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // ANALYZE | ANALYSE
    if p.at(K::L_PAREN) {
        utility_options(p);
    } else {
        p.eat_kw(kw::VERBOSE);
    }
    vacuum_targets(p);
    finish_statement(p);
    StmtKind::Analyze
}

/// `VACUUM_TARGET { QUALIFIED_NAME COLUMN_LIST? }` (`vacuum_relation`) `(',' …)*` when a name
/// is here.
fn vacuum_targets(p: &mut Parser<'_>) {
    if !(nth_is_name(p, 0) && nth_name_ok(p, 0, Pos::ColId)) {
        if p.at_kw(kw::ONLY) {
            // PG 18's `VACUUM ONLY t` has no place in the tree.
            p.error(E::UnsupportedFeature);
        }
        return;
    }
    loop {
        let m = p.start();
        relation_name(p);
        if p.at(K::L_PAREN) {
            name_list(p, K::COLUMN_LIST, K::NAME_REF);
        }
        m.complete(p, K::VACUUM_TARGET);
        if !p.eat(K::COMMA) {
            break;
        }
    }
}

// ---------------------------------------------------------------- prepared statements

/// The `PREPARE` row: `PREPARE_STMT { 'PREPARE' NAME ('(' TYPE_REF (',' TYPE_REF)* ')')? 'AS'
/// Stmt }`, the statement a child node (`PreparableStmt`) read at the top level; `PREPARE
/// TRANSACTION 'id'` (`TransactionStmt`) is an `UNKNOWN_STMT`.
pub(crate) fn prepare_statement(p: &mut Parser<'_>) -> StmtKind {
    if nth_word(p, 1, "TRANSACTION") && p.nth(2) == K::STRING {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump(); // PREPARE
    name_at(p, K::NAME, Pos::ColId);
    if p.at(K::L_PAREN) {
        let _ = p.nest(|p| {
            p.bump(); // (
            loop {
                type_ref(p);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
            expect_r_paren(p);
        });
    }
    if p.expect_kw(kw::AS) {
        let kind = child_statement(p, PREPARABLE);
        if kind == StmtKind::Merge {
            since(p, MERGE_PREPARABLE);
        }
    }
    finish_statement(p);
    StmtKind::Prepare
}

/// The `EXECUTE` row: `EXECUTE_STMT { 'EXECUTE' NAME ('(' Expr (',' Expr)* ')')? }`.
pub(crate) fn execute_statement(p: &mut Parser<'_>) -> StmtKind {
    execute_children(p);
    finish_statement(p);
    StmtKind::Execute
}

/// ## m5-t14c: `'EXECUTE' NAME ('(' Expr (',' Expr)* ')')?` as the caller's children (the
/// statement, or `CREATE TABLE … AS EXECUTE`'s child statement).
pub(crate) fn execute_children(p: &mut Parser<'_>) {
    p.bump(); // EXECUTE
    name_at(p, K::NAME, Pos::ColId);
    if p.at(K::L_PAREN) {
        let _ = p.nest(|p| {
            p.bump(); // (
            loop {
                expr_or_missing(p);
                if !p.eat(K::COMMA) {
                    break;
                }
            }
            expect_r_paren(p);
        });
    }
}

/// The `DEALLOCATE` row: `DEALLOCATE_STMT { 'DEALLOCATE' 'PREPARE'? (NAME | 'ALL') }`.
pub(crate) fn deallocate_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // DEALLOCATE
    p.eat_kw(kw::PREPARE);
    if !p.eat_kw(kw::ALL) {
        name_at(p, K::NAME, Pos::ColId);
    }
    finish_statement(p);
    StmtKind::Deallocate
}

// ---------------------------------------------------------------- cursors

/// The `DECLARE` row: `DECLARE_CURSOR_STMT { 'DECLARE' NAME ('BINARY' | 'ASENSITIVE' |
/// 'INSENSITIVE' | 'NO' | 'SCROLL')* 'CURSOR' (('WITH' | 'WITHOUT') 'HOLD')? 'FOR' SELECT_STMT
/// }`; the server refuses a data-modifying CTE in a cursor's query, so none is read.
pub(crate) fn declare_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // DECLARE
    name_at(p, K::NAME, Pos::ColId);
    loop {
        if p.at_kw(kw::BINARY)
            || p.at_kw(kw::ASENSITIVE)
            || p.at_kw(kw::INSENSITIVE)
            || p.at_kw(kw::SCROLL)
        {
            p.bump();
        } else if p.at_kw(kw::NO) && p.nth_at_kw(1, kw::SCROLL) {
            p.bump();
            p.bump();
        } else {
            break;
        }
    }
    p.expect_kw(kw::CURSOR);
    if (p.at_kw(kw::WITH) || p.at_kw(kw::WITHOUT)) && p.nth_at_kw(1, kw::HOLD) {
        p.bump();
        p.bump();
    }
    if p.expect_kw(kw::FOR) {
        if starts_select(p) {
            let base = p.modifying_cte_base();
            p.set_modifying_cte_base(None);
            select_stmt_node(p);
            p.set_modifying_cte_base(base);
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    finish_statement(p);
    StmtKind::DeclareCursor
}

/// The `FETCH` and `MOVE` rows: `FETCH_STMT { ('FETCH' | 'MOVE') FETCH_DIRECTION? ('FROM' |
/// 'IN')? NAME_REF }` (`fetch_args`).
pub(crate) fn fetch_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // FETCH | MOVE
    // A direction word is one only when something follows it; `FETCH next` reads a cursor
    // named `next` (the server's grammar).
    let follows = |p: &Parser<'_>, n: usize| {
        p.nth_at_kw(n, kw::FROM) || p.nth_at_kw(n, kw::IN) || nth_is_name(p, n)
    };
    let w = |p: &Parser<'_>, s: &str| nth_word(p, 0, s);
    let m = p.start();
    let mut direction = true;
    if (w(p, "NEXT") || w(p, "PRIOR") || w(p, "FIRST") || w(p, "LAST")) && follows(p, 1) {
        p.bump();
    } else if (w(p, "ABSOLUTE") || w(p, "RELATIVE")) && nth_signed_number(p, 1) {
        p.bump();
        signed_number(p, true);
    } else if nth_signed_number(p, 0) {
        signed_number(p, true);
    } else if w(p, "ALL") {
        p.bump();
    } else if (w(p, "FORWARD") || w(p, "BACKWARD"))
        && (follows(p, 1) || nth_signed_number(p, 1) || p.nth_at_kw(1, kw::ALL))
    {
        p.bump();
        if nth_signed_number(p, 0) {
            signed_number(p, true);
        } else {
            p.eat_kw(kw::ALL);
        }
    } else {
        direction = false;
    }
    if direction {
        m.complete(p, K::FETCH_DIRECTION);
    } else {
        m.abandon(p);
    }
    if p.at_kw(kw::FROM) || p.at_kw(kw::IN) {
        p.bump();
    }
    name_at(p, K::NAME_REF, Pos::ColId);
    finish_statement(p);
    StmtKind::Fetch
}

/// The `CLOSE` row: `CLOSE_STMT { 'CLOSE' (NAME_REF | 'ALL') }`.
pub(crate) fn close_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // CLOSE
    if !p.eat_kw(kw::ALL) {
        name_at(p, K::NAME_REF, Pos::ColId);
    }
    finish_statement(p);
    StmtKind::ClosePortal
}

// ---------------------------------------------------------------- notifications, DISCARD, REFRESH

/// The `LISTEN` row: `LISTEN_STMT { 'LISTEN' NAME }`.
pub(crate) fn listen_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // LISTEN
    name_at(p, K::NAME, Pos::ColId);
    finish_statement(p);
    StmtKind::Listen
}

/// The `UNLISTEN` row: `UNLISTEN_STMT { 'UNLISTEN' (NAME | '*') }`.
pub(crate) fn unlisten_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // UNLISTEN
    if at_op(p, "*") {
        p.bump();
    } else {
        name_at(p, K::NAME, Pos::ColId);
    }
    finish_statement(p);
    StmtKind::Unlisten
}

/// The `NOTIFY` row: `NOTIFY_STMT { 'NOTIFY' NAME (',' 'string')? }`.
pub(crate) fn notify_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // NOTIFY
    name_at(p, K::NAME, Pos::ColId);
    if p.eat(K::COMMA) {
        p.expect(K::STRING, E::UnexpectedToken);
    }
    finish_statement(p);
    StmtKind::Notify
}

/// The `DISCARD` row: `DISCARD_STMT { 'DISCARD' ('ALL' | 'PLANS' | 'SEQUENCES' | 'TEMP' |
/// 'TEMPORARY') }`.
pub(crate) fn discard_statement(p: &mut Parser<'_>) -> StmtKind {
    p.bump(); // DISCARD
    if p.at_kw(kw::ALL)
        || p.at_kw(kw::PLANS)
        || p.at_kw(kw::SEQUENCES)
        || p.at_kw(kw::TEMP)
        || p.at_kw(kw::TEMPORARY)
    {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    finish_statement(p);
    StmtKind::Discard
}

/// The `REFRESH` row: `REFRESH_MATVIEW_STMT { 'REFRESH' 'MATERIALIZED' 'VIEW' 'CONCURRENTLY'?
/// QUALIFIED_NAME ('WITH' 'NO'? 'DATA')? }`; `REFRESH COLLATION VERSION` and the like are
/// `UNKNOWN_STMT`s.
pub(crate) fn refresh_statement(p: &mut Parser<'_>) -> StmtKind {
    if !(nth_word(p, 1, "MATERIALIZED") && nth_word(p, 2, "VIEW")) {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump(); // REFRESH
    p.bump(); // MATERIALIZED
    p.bump(); // VIEW
    p.eat_kw(kw::CONCURRENTLY);
    relation_name(p);
    with_data(p);
    finish_statement(p);
    StmtKind::RefreshMaterializedView
}
