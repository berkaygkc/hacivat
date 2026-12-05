//! MySQL/MariaDB utility statements (M5 Task 16), as the manuals describe them (Inferred; Task
//! 20 checks): `SET` (variables at every scope, `NAMES`, `CHARACTER SET`, `TRANSACTION`,
//! `PASSWORD`), `SHOW` (every form one `SHOW_STMT` whose leading words name its kind:
//! [`ShowKind`]), `USE`, `START TRANSACTION`, `COMMIT`, `ROLLBACK`, `SAVEPOINT`, `RELEASE
//! SAVEPOINT`, `XA`, `EXPLAIN`/`DESCRIBE` (the explained statement a child statement node),
//! `UNLOCK`, `HANDLER`, `LOAD DATA` (a file read: `LOCAL` and the file name stay in the node),
//! `GRANT`/`REVOKE` (privilege levels `*`, `*.*`, `db.*`; accounts; MariaDB's `IDENTIFIED BY`
//! secrets), and the admin heads `KILL`, `FLUSH`, `RESET`, `PURGE`, `INSTALL`, `UNINSTALL`, read
//! for their kind only.

use sql_dialect::kw;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::ddl::{secret_value, user_name};
use super::select::{charset_clause, expr_clause, limit_clause};
use super::{
    STMT_TABLE, at_word, expect_name, expect_qualified_name, is_mariadb, name, nth_name_ok,
    nth_word, oracle_mode_unsupported,
};
use crate::ParseErrorCode as E;
use crate::grammar::core::{
    at_op, expect_r_paren, expr_or_missing, finish_statement, missing_expr, name_node, nth_is_name,
    stops_name,
};
use crate::grammar::find_row;
use crate::parser::Parser;

// ---------------------------------------------------------------- child statements

/// The statement at the current token, read by its own dispatch row's rule as a child statement
/// node of the caller's (its kind checked against the row's and against `allowed`); answers its
/// kind, or `Unknown` with an `ERROR` node and an error.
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
    let row = find_row(&STMT_TABLE, first, second)
        .filter(|r| r.kinds.iter().any(|k| allowed.contains(k)));
    let m = p.start();
    let Some(row) = row else {
        p.error(E::UnexpectedToken);
        p.skip_unknown_statement();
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

// ---------------------------------------------------------------- SET

/// The `SET` row: `SET_STMT { 'SET' SET_ASSIGNMENT (',' SET_ASSIGNMENT)* }`, or `SET PASSWORD
/// …` alone. `SET ROLE`, `SET DEFAULT ROLE`, `SET RESOURCE GROUP` and MariaDB's `SET STATEMENT …
/// FOR stmt` are not read (fail closed).
pub(crate) fn set_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // SET
    if p.at_kw(kw::PASSWORD)
        && (at_op_n(p, 1, "=")
            || at_op_n(p, 1, ":=")
            || p.nth_at_kw(1, kw::FOR)
            || p.nth_at_kw(1, kw::TO))
    {
        let m = p.start();
        set_password(p);
        m.complete(p, K::SET_ASSIGNMENT);
        finish_statement(p);
        return StmtKind::Set;
    }
    if p.at_kw(kw::ROLE)
        || (p.at_kw(kw::DEFAULT) && p.nth_at_kw(1, kw::ROLE))
        || (at_word(p, "RESOURCE") && nth_word(p, 1, "GROUP"))
        || (at_word(p, "STATEMENT") && is_mariadb(p))
    {
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    loop {
        set_assignment(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    finish_statement(p);
    StmtKind::Set
}

fn at_op_n(p: &Parser<'_>, n: usize, op: &str) -> bool {
    p.nth(n) == K::OP && p.nth_text(n) == op
}

/// `SET_PASSWORD { 'PASSWORD' ('FOR' USER_NAME)? ('=' SECRET_VALUE | 'TO' 'RANDOM') ('REPLACE'
/// SECRET_VALUE)? ('RETAIN' 'CURRENT' 'PASSWORD')? }`.
fn set_password(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // PASSWORD
    if p.at_kw(kw::FOR) {
        p.bump();
        user_name(p);
    }
    // ## m5-t16-fr1 (I2): `:=` too (the server's `SET PASSWORD` takes either).
    if at_op(p, "=") || at_op(p, ":=") {
        p.bump();
        secret_value(p);
    } else if p.at_kw(kw::TO) && at_word_n(p, 1, "RANDOM") {
        p.bump();
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    // ## m5-t20-fr2: `REPLACE 'current'` and `RETAIN CURRENT PASSWORD` are MySQL's (1064 on
    // MariaDB 10.6, 10.11 and 11.4 in Task 20's differential).
    if p.at_kw(kw::REPLACE) {
        super::only_on(p, false);
        p.bump();
        secret_value(p);
    }
    if at_word(p, "RETAIN") {
        super::only_on(p, false);
        p.bump();
        p.expect_kw(kw::CURRENT);
        p.expect_kw(kw::PASSWORD);
    }
    m.complete(p, K::SET_PASSWORD);
}

fn at_word_n(p: &Parser<'_>, n: usize, w: &str) -> bool {
    nth_word(p, n, w)
}

/// One `SET_ASSIGNMENT`: `NAMES cs [COLLATE c]`, `CHARACTER SET cs | CHARSET cs`, `[GLOBAL |
/// SESSION] TRANSACTION mode, …`, `@v = e`, `@@[scope.]v = e`, `[GLOBAL | SESSION | LOCAL |
/// PERSIST | PERSIST_ONLY] name = value` (a system variable, or a stored program's local one).
fn set_assignment(p: &mut Parser<'_>) {
    let m = p.start();
    if password_item_ahead(p) {
        // ## m5-t16-fr1 (I2): `PASSWORD = …` later in a list is a password change, never a
        // variable: MariaDB reads it as one (its secret a `SECRET_VALUE`); MySQL takes `SET
        // PASSWORD` alone (an error, the secret still marked).
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        set_password(p);
        m.complete(p, K::SET_ASSIGNMENT);
        return;
    }
    if at_word(p, "NAMES") {
        p.bump();
        charset_value(p);
        if p.at_kw(kw::COLLATE) {
            let c = p.start();
            p.bump();
            if p.at_kw(kw::DEFAULT) || p.at(K::STRING) {
                // `COLLATE DEFAULT` / `COLLATE 'name'`: not in the shared node (fail closed).
                p.err_and_bump(E::NotModelled);
            } else if !super::expr::collation(p) {
                let q = p.start();
                q.complete(p, K::QUALIFIED_NAME);
            }
            c.complete(p, K::COLLATE_CONSTRAINT);
        }
    } else if ((p.at_kw(kw::CHARACTER) && p.nth_at_kw(1, kw::SET)) || p.at_kw(kw::CHARSET))
        && p.nth_at_kw(if p.at_kw(kw::CHARSET) { 1 } else { 2 }, kw::DEFAULT)
    {
        // ## m5-t16c: `SET CHARACTER SET DEFAULT | CHARSET DEFAULT` (both servers: every line
        // of Task 20's differential, CI run 46968950308).
        let c = p.start();
        p.bump();
        if !p.at_kw(kw::DEFAULT) {
            p.bump(); // SET
        }
        p.bump(); // DEFAULT
        c.complete(p, K::CHARACTER_SET_CLAUSE);
    } else if (p.at_kw(kw::CHARACTER) && p.nth_at_kw(1, kw::SET)) || p.at_kw(kw::CHARSET) {
        charset_clause(p);
    } else if p.at_kw(kw::TRANSACTION)
        || ((p.at_kw(kw::GLOBAL) || p.at_kw(kw::SESSION)) && p.nth_at_kw(1, kw::TRANSACTION))
    {
        if !p.at_kw(kw::TRANSACTION) {
            p.bump();
        }
        p.bump(); // TRANSACTION
        loop {
            transaction_mode(p, true);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    } else if p.at(K::USER_VAR) || p.at(K::SYSTEM_VAR) {
        // `VAR_EXPR '=' Expr`.
        let v = p.start();
        let system = p.at(K::SYSTEM_VAR);
        let scoped =
            system && p.is_joint(0) && p.nth(1) == K::DOT && p.is_joint(1) && nth_is_name(p, 2);
        // The system variable's name: `@@x` or `@@scope.x`.
        let var = if scoped {
            p.nth_text(2).to_string()
        } else {
            p.current_text().trim_start_matches('@').to_string()
        };
        p.bump();
        if scoped {
            p.bump();
            name_node(p, K::NAME_REF, false);
        }
        v.complete(p, K::VAR_EXPR);
        let password = system && unquoted(&var).eq_ignore_ascii_case("password");
        if system {
            check_set_variable(p, &var);
        }
        assign_op(p);
        if password {
            // ## m5-t16-fr1 (I2): `@@password = …`: never a variable (an error), its value
            // marked as a secret.
            secret_value(p);
        } else {
            set_expr(p);
        }
    } else {
        let mysql_only = p.at_kw(kw::PERSIST) || at_word(p, "PERSIST_ONLY");
        if p.at_kw(kw::GLOBAL) || p.at_kw(kw::SESSION) || p.at_kw(kw::LOCAL) || mysql_only {
            if mysql_only && is_mariadb(p) {
                p.error(E::UnsupportedFeature);
            }
            p.bump();
        }
        if p.at_kw(kw::PASSWORD) && password_item_ahead(p) {
            // ## m5-t16-fr1 (I2): `SET SESSION PASSWORD = …`: not a variable (an error), its
            // secret still marked.
            p.error(E::UnsupportedFeature);
            set_password(p);
            m.complete(p, K::SET_ASSIGNMENT);
            return;
        }
        if nth_is_name(p, 0) && !stops_name(p) {
            let name = p.current_text().to_string();
            super::qualified_name(p, 2, false);
            check_set_variable(p, &name);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        assign_op(p);
        let v = p.start();
        set_expr(p);
        v.complete(p, K::SET_VALUE);
    }
    m.complete(p, K::SET_ASSIGNMENT);
}

/// ## m5-t16-fr1 (I2): whether `PASSWORD` here starts a password change (`PASSWORD =`, `:=`,
/// `FOR`, `TO RANDOM`).
fn password_item_ahead(p: &Parser<'_>) -> bool {
    p.at_kw(kw::PASSWORD)
        && (at_op_n(p, 1, "=")
            || at_op_n(p, 1, ":=")
            || p.nth_at_kw(1, kw::FOR)
            || p.nth_at_kw(1, kw::TO))
}

/// A name without its backquotes.
fn unquoted(s: &str) -> &str {
    s.strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .unwrap_or(s)
}

/// ## m5-t16-fr1: a variable the server refuses to set here: `password` as a variable (it is
/// `SET PASSWORD`), `autocommit` in a stored function or trigger ("Not allowed to set
/// autocommit from a stored function or trigger").
fn check_set_variable(p: &mut Parser<'_>, name: &str) {
    let name = unquoted(name);
    let in_function = matches!(
        p.stored_program(),
        Some(crate::parser::StoredProgram::Function | crate::parser::StoredProgram::Trigger)
    );
    if name.eq_ignore_ascii_case("password")
        || (in_function && name.eq_ignore_ascii_case("autocommit"))
    {
        p.error(E::UnsupportedFeature);
    }
}

/// `=` or `:=`.
fn assign_op(p: &mut Parser<'_>) {
    if at_op(p, "=") || at_op(p, ":=") {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// A `SET` value: `DEFAULT`, `ON` (a word the server takes as a value), or an expression.
fn set_expr(p: &mut Parser<'_>) {
    if p.at_kw(kw::DEFAULT) && p.nth(1) != K::L_PAREN {
        let d = p.start();
        p.bump();
        d.complete(p, K::DEFAULT_EXPR);
    } else if p.at_kw(kw::ON) {
        p.bump();
    } else {
        expr_or_missing(p);
    }
}

/// `SET NAMES`' character set: a word (`LITERAL`-free `COLUMN_REF`), a string (`LITERAL`) or
/// `DEFAULT` (`DEFAULT_EXPR`).
fn charset_value(p: &mut Parser<'_>) {
    let v = p.start();
    match p.current() {
        K::STRING => {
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

/// One `TRANSACTION_MODE`: `ISOLATION LEVEL READ UNCOMMITTED | READ COMMITTED | REPEATABLE READ
/// | SERIALIZABLE`, `READ WRITE | READ ONLY`, and (`!set`) `WITH CONSISTENT SNAPSHOT`.
fn transaction_mode(p: &mut Parser<'_>, set: bool) {
    let m = p.start();
    if p.at_kw(kw::ISOLATION) {
        p.bump();
        p.expect_kw(kw::LEVEL);
        if (p.at_kw(kw::READ) && (nth_word(p, 1, "UNCOMMITTED") || nth_word(p, 1, "COMMITTED")))
            || (at_word(p, "REPEATABLE") && p.nth_at_kw(1, kw::READ))
        {
            p.bump_remap(K::IDENT);
            p.bump_remap(K::IDENT);
        } else if at_word(p, "SERIALIZABLE") {
            p.bump_remap(K::IDENT);
        } else {
            p.error(E::UnexpectedToken);
        }
    } else if p.at_kw(kw::READ) && (p.nth_at_kw(1, kw::WRITE) || p.nth_at_kw(1, kw::ONLY)) {
        p.bump();
        p.bump();
    } else if !set && p.at_kw(kw::WITH) && nth_word(p, 1, "CONSISTENT") {
        p.bump();
        p.bump();
        p.expect_kw(kw::SNAPSHOT);
    } else {
        p.error(E::UnexpectedToken);
        m.abandon(p);
        return;
    }
    m.complete(p, K::TRANSACTION_MODE);
}

// ---------------------------------------------------------------- transactions

/// The `START` row: `START TRANSACTION [mode, …]` (`BEGIN_STMT`). `START SLAVE|REPLICA|
/// GROUP_REPLICATION` is not read (fail closed).
pub(crate) fn start_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    if !p.nth_at_kw(1, kw::TRANSACTION) {
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump(); // START
    p.bump(); // TRANSACTION
    if p.at_kw(kw::READ) || p.at_kw(kw::WITH) {
        loop {
            transaction_mode(p, false);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    finish_statement(p);
    StmtKind::Begin
}

/// `[AND [NO] CHAIN] [[NO] RELEASE]`.
fn chain_release(p: &mut Parser<'_>) {
    if p.at_kw(kw::AND) {
        p.bump();
        p.eat_kw(kw::NO);
        p.expect_kw(kw::CHAIN);
    }
    if p.at_kw(kw::RELEASE) || (p.at_kw(kw::NO) && p.nth_at_kw(1, kw::RELEASE)) {
        p.eat_kw(kw::NO);
        p.bump();
    }
}

/// The `COMMIT` row: `COMMIT [WORK] [AND [NO] CHAIN] [[NO] RELEASE]`.
pub(crate) fn commit_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump();
    p.eat_kw(kw::WORK);
    chain_release(p);
    finish_statement(p);
    StmtKind::Commit
}

/// The `ROLLBACK` row: `ROLLBACK [WORK] TO [SAVEPOINT] s`, `ROLLBACK [WORK] [AND [NO] CHAIN]`.
pub(crate) fn rollback_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump();
    p.eat_kw(kw::WORK);
    if p.at_kw(kw::TO) {
        p.bump();
        p.eat_kw(kw::SAVEPOINT);
        expect_name(p, K::NAME);
    } else {
        chain_release(p);
    }
    finish_statement(p);
    StmtKind::Rollback
}

/// The `SAVEPOINT` row: `SAVEPOINT s`.
pub(crate) fn savepoint_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump();
    expect_name(p, K::NAME);
    finish_statement(p);
    StmtKind::Savepoint
}

/// The `RELEASE` row: `RELEASE SAVEPOINT s` (MySQL requires `SAVEPOINT`).
pub(crate) fn release_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump();
    p.expect_kw(kw::SAVEPOINT);
    expect_name(p, K::NAME);
    finish_statement(p);
    StmtKind::Release
}

/// The `XA` row: `XA_STMT { 'XA' verb XA_ID? option? }`.
pub(crate) fn xa_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // XA
    let verb = p.current_text().to_ascii_uppercase();
    match verb.as_str() {
        "START" | "BEGIN" => {
            p.bump();
            xa_id(p);
            if at_word(p, "JOIN") || at_word(p, "RESUME") {
                p.bump();
            }
        }
        "END" => {
            p.bump();
            xa_id(p);
            if at_word(p, "SUSPEND") {
                p.bump();
                if p.at_kw(kw::FOR) {
                    p.bump();
                    if at_word(p, "MIGRATE") {
                        p.bump();
                    } else {
                        p.error(E::ExpectedKeyword);
                    }
                }
            }
        }
        "PREPARE" | "ROLLBACK" => {
            p.bump();
            xa_id(p);
        }
        "COMMIT" => {
            p.bump();
            xa_id(p);
            if at_word(p, "ONE") {
                p.bump();
                if at_word(p, "PHASE") {
                    p.bump();
                } else {
                    p.error(E::ExpectedKeyword);
                }
            }
        }
        "RECOVER" => {
            p.bump();
            if at_word(p, "CONVERT") {
                // ## m5-t20-fr2: MySQL's (1064 on MariaDB 10.6, 10.11 and 11.4).
                super::only_on(p, false);
                p.bump();
                if at_word(p, "XID") {
                    p.bump();
                } else {
                    p.error(E::ExpectedKeyword);
                }
            }
        }
        _ => p.error(E::ExpectedKeyword),
    }
    finish_statement(p);
    StmtKind::Xa
}

/// `XA_ID { ('string' | 'number') (',' ('string' | 'number') (',' 'number')?)? }`.
fn xa_id(p: &mut Parser<'_>) {
    let m = p.start();
    let part = |p: &mut Parser<'_>| {
        if matches!(
            p.current(),
            K::STRING | K::HEX_STRING | K::BIT_STRING | K::NUMBER
        ) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    };
    part(p);
    if p.eat(K::COMMA) {
        part(p);
        if p.eat(K::COMMA) {
            p.expect(K::NUMBER, E::UnexpectedToken);
        }
    }
    m.complete(p, K::XA_ID);
}

// ---------------------------------------------------------------- SHOW

/// What a `SHOW` statement shows (its form: `sql_parser::mysql_readers::show_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ShowKind {
    Tables,
    Columns,
    Index,
    /// `SHOW CREATE <object>`.
    Create,
    Variables,
    Status,
    Processlist,
    Databases,
    Grants,
    Engine,
    Engines,
    Warnings,
    Errors,
    BinaryLogs,
    BinlogEvents,
    RelaylogEvents,
    BinlogStatus,
    ReplicaStatus,
    ReplicaHosts,
    TableStatus,
    OpenTables,
    Triggers,
    Events,
    RoutineStatus,
    RoutineCode,
    Charset,
    Collation,
    Plugins,
    Privileges,
    Profiles,
    /// ## m5-t16b: `SHOW COUNT(*) WARNINGS` (the `warning_count` variable).
    WarningCount,
    /// ## m5-t16b: `SHOW COUNT(*) ERRORS` (the `error_count` variable).
    ErrorCount,
    /// ## m5-t16b: MariaDB `SHOW AUTHORS`.
    Authors,
    /// ## m5-t16b: MariaDB `SHOW CONTRIBUTORS`.
    Contributors,
    /// ## m5-t16b: MariaDB `SHOW LOCALES` (the LOCALES plugin's table).
    Locales,
    /// ## m5-t16d: `SHOW PROFILE [types] [FOR QUERY n] [LIMIT …]` (`SHOW PROFILES` is
    /// [`ShowKind::Profiles`]).
    Profile,
    /// ## m5-t16d: MariaDB `SHOW TABLE_STATISTICS` (the userstat table).
    TableStatistics,
    /// ## m5-t16d: MariaDB `SHOW INDEX_STATISTICS` (the userstat table).
    IndexStatistics,
    /// ## m5-t16d: MariaDB `SHOW CLIENT_STATISTICS` (the userstat table).
    ClientStatistics,
    /// ## m5-t16d: MariaDB `SHOW USER_STATISTICS` (the userstat table).
    UserStatistics,
    /// ## m5-t16d: MariaDB `SHOW EXPLAIN [FORMAT=JSON] FOR n` (another connection's plan).
    Explain,
    /// ## m5-t16d: MariaDB `SHOW ANALYZE [FORMAT=JSON] FOR n` (10.9+).
    Analyze,
}

/// What follows a `SHOW` form's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    /// Nothing.
    Nothing,
    /// `[{FROM | IN} db] [LIKE 'p' | WHERE e]`.
    FromDbFilter,
    /// `{FROM | IN} t [{FROM | IN} db] [LIKE 'p' | WHERE e]`.
    FromTableFilter,
    /// `[LIKE 'p' | WHERE e]`.
    Filter,
    /// `[{FROM | IN} t] [{FROM | IN} db] [WHERE e]` (an index list: `FROM` required).
    FromTableWhere,
    /// An object's `[db.]name`.
    Object,
    /// An account.
    Account,
    /// `[FOR account]`.
    ForAccount,
    /// `[LIMIT [o,] n]`.
    Limit,
    /// `[IN 'log'] [FROM pos] [LIMIT [o,] n]`.
    Events,
    /// An engine's name, then `STATUS | MUTEX | LOGS`.
    EngineName,
    /// ## m5-t16d: `[type [, type] …] [FOR QUERY n] [LIMIT [o,] n | LIMIT n OFFSET o]`.
    Profile,
    /// ## m5-t16d: `[FOR CHANNEL ch]`.
    ForChannel,
    /// ## m5-t16d: MariaDB's `[FORMAT = JSON] FOR n`.
    ExplainFor,
}

/// One `SHOW` form: its words (`|` alternatives, a `?` suffix an optional word), its kind and
/// what follows.
type ShowForm = (&'static [&'static str], ShowKind, After);

/// The forms read (the manual's "SHOW Statements"; MariaDB's `SHOW CREATE SEQUENCE`). Matched in
/// order, the longest form of a family first.
const SHOW_FORMS: &[ShowForm] = &[
    (
        &["EXTENDED?", "FULL?", "COLUMNS|FIELDS"],
        ShowKind::Columns,
        After::FromTableFilter,
    ),
    (
        &["EXTENDED?", "INDEX|INDEXES|KEYS"],
        ShowKind::Index,
        After::FromTableWhere,
    ),
    (&["FULL?", "TABLES"], ShowKind::Tables, After::FromDbFilter),
    (
        &[
            "CREATE",
            "TABLE|VIEW|PROCEDURE|FUNCTION|TRIGGER|EVENT|DATABASE|SCHEMA",
        ],
        ShowKind::Create,
        After::Object,
    ),
    (&["CREATE", "USER"], ShowKind::Create, After::Account),
    (
        &["GLOBAL|SESSION|LOCAL?", "VARIABLES"],
        ShowKind::Variables,
        After::Filter,
    ),
    (
        &["GLOBAL|SESSION|LOCAL?", "STATUS"],
        ShowKind::Status,
        After::Filter,
    ),
    (
        &["FULL?", "PROCESSLIST"],
        ShowKind::Processlist,
        After::Nothing,
    ),
    (&["DATABASES|SCHEMAS"], ShowKind::Databases, After::Filter),
    (&["GRANTS"], ShowKind::Grants, After::ForAccount),
    (&["ENGINE"], ShowKind::Engine, After::EngineName),
    (&["STORAGE?", "ENGINES"], ShowKind::Engines, After::Nothing),
    (&["WARNINGS"], ShowKind::Warnings, After::Limit),
    (&["ERRORS"], ShowKind::Errors, After::Limit),
    (
        &["BINARY|MASTER", "LOGS"],
        ShowKind::BinaryLogs,
        After::Nothing,
    ),
    (&["BINLOG", "EVENTS"], ShowKind::BinlogEvents, After::Events),
    (
        &["RELAYLOG", "EVENTS"],
        ShowKind::RelaylogEvents,
        After::Events,
    ),
    (
        &["MASTER", "STATUS"],
        ShowKind::BinlogStatus,
        After::Nothing,
    ),
    (
        &["BINARY", "LOG", "STATUS"],
        ShowKind::BinlogStatus,
        After::Nothing,
    ),
    (
        &["SLAVE|REPLICA", "STATUS"],
        ShowKind::ReplicaStatus,
        After::ForChannel,
    ),
    // ## m5-t16d: MariaDB's multi-source form (`SHOW ALL SLAVES STATUS` reads on 10.6, 10.11 and
    // 11.4 in Task 20's differential, CI run 46968950308).
    (
        &["ALL", "SLAVES", "STATUS"],
        ShowKind::ReplicaStatus,
        After::Nothing,
    ),
    (&["SLAVE", "HOSTS"], ShowKind::ReplicaHosts, After::Nothing),
    (&["REPLICAS"], ShowKind::ReplicaHosts, After::Nothing),
    (
        &["TABLE", "STATUS"],
        ShowKind::TableStatus,
        After::FromDbFilter,
    ),
    (
        &["OPEN", "TABLES"],
        ShowKind::OpenTables,
        After::FromDbFilter,
    ),
    (&["TRIGGERS"], ShowKind::Triggers, After::FromDbFilter),
    (&["EVENTS"], ShowKind::Events, After::FromDbFilter),
    (
        &["PROCEDURE|FUNCTION", "STATUS"],
        ShowKind::RoutineStatus,
        After::Filter,
    ),
    (
        &["PROCEDURE|FUNCTION", "CODE"],
        ShowKind::RoutineCode,
        After::Object,
    ),
    (&["CHARACTER", "SET"], ShowKind::Charset, After::Filter),
    (&["CHARSET"], ShowKind::Charset, After::Filter),
    (&["COLLATION"], ShowKind::Collation, After::Filter),
    (&["PLUGINS"], ShowKind::Plugins, After::Nothing),
    (&["PRIVILEGES"], ShowKind::Privileges, After::Nothing),
    (&["PROFILES"], ShowKind::Profiles, After::Nothing),
    // ## m5-t16d: both products (`SHOW PROFILE` and `SHOW PROFILE CPU FOR QUERY 1` read on every
    // MySQL and MariaDB line of Task 20's differential, CI run 46968950308).
    (&["PROFILE"], ShowKind::Profile, After::Profile),
    // ## m5-t16b: MariaDB only (`MARIADB_ONLY_SHOW_FORMS`); no filter follows them.
    (&["AUTHORS"], ShowKind::Authors, After::Nothing),
    (&["CONTRIBUTORS"], ShowKind::Contributors, After::Nothing),
    (&["LOCALES"], ShowKind::Locales, After::Nothing),
    // ## m5-t16d: MariaDB only, the userstat tables with an optional filter (`SHOW
    // TABLE_STATISTICS`, `SHOW INDEX_STATISTICS` read on MariaDB 10.6, 10.11 and 11.4 in Task
    // 20's differential, CI run 46968950308; `IDENT_sys wild_and_where` in its grammar).
    (
        &["TABLE_STATISTICS"],
        ShowKind::TableStatistics,
        After::Filter,
    ),
    (
        &["INDEX_STATISTICS"],
        ShowKind::IndexStatistics,
        After::Filter,
    ),
    (
        &["CLIENT_STATISTICS"],
        ShowKind::ClientStatistics,
        After::Filter,
    ),
    (
        &["USER_STATISTICS"],
        ShowKind::UserStatistics,
        After::Filter,
    ),
    // ## m5-t16d: MariaDB only (`SHOW EXPLAIN FOR 1` reads on 10.6, 10.11 and 11.4, `SHOW
    // EXPLAIN FORMAT=JSON FOR 1` and `SHOW ANALYZE FOR 1` on 10.11 and 11.4: 10.9's forms).
    (&["EXPLAIN"], ShowKind::Explain, After::ExplainFor),
    (&["ANALYZE"], ShowKind::Analyze, After::ExplainFor),
];

/// ## m5-t20-fr2: the `SHOW` forms one product or version has, at the form's first word (server
/// evidence, Task 20's differential: 1064 elsewhere): `SHOW BINARY LOG STATUS` is MySQL 8.2+;
/// MySQL 8.4 removed `SHOW MASTER STATUS` and `SHOW SLAVE STATUS` (MariaDB keeps them); `SHOW
/// EXTENDED …` and `SHOW REPLICAS` (8.0.22+) are MySQL's.
fn show_product_gates(p: &mut Parser<'_>, words: &[&str]) {
    let at = |n: usize, s: &str| words.get(n).is_some_and(|w| w.eq_ignore_ascii_case(s));
    if at(0, "BINARY") && at(1, "LOG") && at(2, "STATUS") {
        let gate = super::mysql_since(p, 8, 2, 0);
        super::apply_gate(p, gate);
    } else if (at(0, "MASTER") || at(0, "SLAVE")) && at(1, "STATUS") {
        let gate = super::mysql_before(p, 8, 4, 0);
        super::apply_gate(p, gate);
    } else if at(0, "EXTENDED") {
        super::only_on(p, false);
    } else if at(0, "ALL") && is_mariadb(p) {
        // ## m5-t16d: `SHOW ALL SLAVES STATUS` is MariaDB's (MySQL has no `ALL` form).
    } else if at(0, "ALL") {
        p.error(E::UnsupportedFeature);
    } else if at(0, "ANALYZE") && is_mariadb(p) {
        // ## m5-t16d: MariaDB 10.9's `SHOW ANALYZE` (1064 on 10.6, read on 10.11 and 11.4).
        let gate = super::mariadb_since(p, 10, 9, 0);
        if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
            super::apply_gate(p, gate);
        }
    } else if at(0, "REPLICAS") {
        let gate = super::mysql_since(p, 8, 0, 22);
        super::apply_gate(p, gate);
    } else if at(0, "LOCALES") && is_mariadb(p) {
        // ## m5-t20-fr4 (named exception; server evidence, Task 20's differential, CI run 46928437175): MariaDB 10.6, 10.11 and 11.4 answer 1064
        // (the LOCALES plugin is not installed by default): refused, fail closed (MySQL never
        // had it, `MARIADB_ONLY_SHOW_FORMS`).
        p.error(E::UnsupportedFeature);
    }
}

/// ## m5-t16b: the forms only MariaDB has (the Knowledge Base's "SHOW AUTHORS", "SHOW
/// CONTRIBUTORS", "SHOW LOCALES"; MySQL removed the first two in 5.6.8 and never had the third):
/// `UnsupportedFeature` on MySQL. `SHOW LOCALES` needs MariaDB's LOCALES plugin; without it the
/// server answers a syntax error (no effect), so reading it is the plugin's server's verdict.
const MARIADB_ONLY_SHOW_FORMS: &[ShowKind] = &[
    ShowKind::Authors,
    ShowKind::Contributors,
    ShowKind::Locales,
    ShowKind::TableStatistics,
    ShowKind::IndexStatistics,
    ShowKind::ClientStatistics,
    ShowKind::UserStatistics,
    ShowKind::Explain,
    ShowKind::Analyze,
];

/// ## m5-t16b: `SHOW COUNT(*) WARNINGS | ERRORS` starts here: `COUNT` touching its `(` (the
/// server reads `COUNT` as the function word only when `(` follows at once; with `IGNORE_SPACE`,
/// which is not modelled, a space would do too: a gap, fail closed), then `*` and `)`.
fn at_show_count(p: &Parser<'_>) -> bool {
    at_word(p, "COUNT") && p.nth(1) == K::L_PAREN && p.is_joint(0)
}

/// `SHOW_STMT { 'SHOW' SHOW_COUNT { 'COUNT' '(' '*' ')' } ('WARNINGS' | 'ERRORS') }` after
/// `SHOW`, at `COUNT (` (both servers; no `LIMIT`, no filter: the manual's syntax block). The
/// last word is an `IDENT` (as every `SHOW` form's words); `show_kind` reads it.
fn show_count(p: &mut Parser<'_>) -> StmtKind {
    let c = p.start();
    p.bump(); // COUNT
    p.bump(); // (
    if at_op(p, "*") {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
    expect_r_paren(p);
    c.complete(p, K::SHOW_COUNT);
    if at_word(p, "WARNINGS") || at_word(p, "ERRORS") {
        p.bump_remap(K::IDENT);
    } else {
        p.error(E::ExpectedKeyword);
    }
    finish_statement(p);
    StmtKind::Show
}

/// Whether `word` matches one form part (`A|B`, an optional `A?`).
fn part_matches(part: &str, word: &str) -> bool {
    part.trim_end_matches('?')
        .split('|')
        .any(|w| w.eq_ignore_ascii_case(word))
}

/// The form `words` starts with, and how many of them it takes (`words` are the `SHOW`'s leading
/// words, upper or lower case).
pub(crate) fn match_show_form(words: &[&str]) -> Option<(ShowKind, usize, usize)> {
    'forms: for (i, (parts, kind, _)) in SHOW_FORMS.iter().enumerate() {
        let mut at = 0;
        for part in parts.iter() {
            let optional = part.ends_with('?');
            match words.get(at) {
                Some(w) if part_matches(part, w) => at += 1,
                _ if optional => {}
                _ => continue 'forms,
            }
        }
        return Some((*kind, at, i));
    }
    None
}

/// The `SHOW` row: `SHOW_STMT { 'SHOW' 'ident'+ (QUALIFIED_NAME | USER_NAME)? SHOW_FROM* ('LIKE'
/// Expr | WHERE_CLAUSE)? LIMIT_CLAUSE? }`: the form's words become `IDENT`s; a form not listed is
/// `UnsupportedFeature` (fail closed).
pub(crate) fn show_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // SHOW
    if at_show_count(p) {
        return show_count(p);
    }
    let mut words: Vec<String> = Vec::new();
    for n in 0..3 {
        if p.nth(n) == K::WORD {
            words.push(p.nth_text(n).to_string());
        } else {
            break;
        }
    }
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    let Some((_, taken, index)) = match_show_form(&refs) else {
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    let (_, kind, after) = SHOW_FORMS[index];
    if MARIADB_ONLY_SHOW_FORMS.contains(&kind) && !is_mariadb(p) {
        p.error(E::UnsupportedFeature);
    }
    show_product_gates(p, &refs);
    for _ in 0..taken {
        p.bump_remap(K::IDENT);
    }
    match after {
        After::Nothing => {}
        After::Object => {
            // ## m5-t16c: `SHOW CREATE DATABASE|SCHEMA IF NOT EXISTS db` (both servers: every
            // line of Task 20's differential, CI run 46968950308); the three words are `IDENT`s.
            let database = refs.get(1).is_some_and(|w| {
                w.eq_ignore_ascii_case("DATABASE") || w.eq_ignore_ascii_case("SCHEMA")
            });
            if database && p.at_kw(kw::IF) && p.nth_at_kw(1, kw::NOT) && p.nth_at_kw(2, kw::EXISTS)
            {
                for _ in 0..3 {
                    p.bump_remap(K::IDENT);
                }
            }
            if expect_qualified_name(p, 2).is_none() {
                let m = p.start();
                m.complete(p, K::QUALIFIED_NAME);
            }
        }
        After::Account => {
            user_name(p);
        }
        After::ForAccount => {
            if p.at_kw(kw::FOR) {
                p.bump_remap(K::IDENT);
                user_name(p);
            }
        }
        After::EngineName => {
            if nth_is_name(p, 0) {
                p.bump_remap(K::IDENT);
            } else {
                p.error(E::ExpectedIdentifier);
            }
            if at_word(p, "STATUS") || at_word(p, "MUTEX") || at_word(p, "LOGS") {
                p.bump_remap(K::IDENT);
            } else {
                p.error(E::ExpectedKeyword);
            }
        }
        After::Limit => {
            if p.at_kw(kw::LIMIT) {
                limit_clause(p, true);
            }
        }
        After::Profile => show_profile_tail(p),
        After::ForChannel => for_channel(p),
        After::ExplainFor => explain_for(p),
        After::Events => {
            if p.at_kw(kw::IN) {
                show_from(p, ShowFromValue::String);
            }
            if p.at_kw(kw::FROM) {
                show_from(p, ShowFromValue::Number);
            }
            if p.at_kw(kw::LIMIT) {
                limit_clause(p, true);
            }
            // ## m5-t16d: `SHOW RELAYLOG EVENTS … FOR CHANNEL ch`.
            if refs
                .first()
                .is_some_and(|w| w.eq_ignore_ascii_case("RELAYLOG"))
            {
                for_channel(p);
            }
        }
        After::FromDbFilter | After::FromTableFilter | After::Filter | After::FromTableWhere => {
            let froms = match after {
                After::FromDbFilter => 1,
                After::Filter => 0,
                _ => 2,
            };
            for i in 0..froms {
                if p.at_kw(kw::FROM) || p.at_kw(kw::IN) {
                    let max = if after == After::FromDbFilter || i == 1 {
                        1
                    } else {
                        2
                    };
                    show_from(p, ShowFromValue::Name(max));
                } else if i == 0 && matches!(after, After::FromTableFilter | After::FromTableWhere)
                {
                    p.error(E::ExpectedKeyword);
                }
            }
            if p.at_kw(kw::LIKE) && after != After::FromTableWhere {
                p.bump();
                if p.at(K::STRING) {
                    let l = p.start();
                    p.bump();
                    l.complete(p, K::LITERAL);
                } else {
                    missing_expr(p);
                }
            } else if p.at_kw(kw::WHERE) {
                // ## m5-t16d-fr1 (F1): a userstat form's `WHERE` holds no query (fail closed:
                // the second opinion reads none of these forms, so a query there would be read by
                // our walk alone).
                if STATISTICS_SHOW_FORMS.contains(&kind) && query_word_ahead(p) {
                    p.error(E::UnsupportedFeature);
                }
                expr_clause(p, K::WHERE_CLAUSE);
            }
        }
    }
    finish_statement(p);
    StmtKind::Show
}

/// ## m5-t16d-fr1 (F1): MariaDB's userstat `SHOW` forms, whose filter takes no query.
const STATISTICS_SHOW_FORMS: &[ShowKind] = &[
    ShowKind::TableStatistics,
    ShowKind::IndexStatistics,
    ShowKind::ClientStatistics,
    ShowKind::UserStatistics,
];

/// ## m5-t16d-fr1 (F1): whether a word that starts a query (`SELECT`, `WITH`, `VALUES`, `TABLE`)
/// follows before the statement's end.
fn query_word_ahead(p: &Parser<'_>) -> bool {
    let mut n = 1;
    loop {
        match p.nth(n) {
            K::EOF | K::SEMICOLON => return false,
            K::WORD
                if [kw::SELECT, kw::WITH, kw::VALUES, kw::TABLE]
                    .iter()
                    .any(|k| p.nth_at_kw(n, *k)) =>
            {
                return true;
            }
            _ => n += 1,
        }
    }
}

/// ## m5-t16d: `SHOW PROFILE`'s tail (both products' `opt_profile_defs opt_profile_args
/// opt_limit_clause`): `type [, type] …` (`ALL`, `BLOCK IO`, `CONTEXT SWITCHES`, `CPU`, `IPC`,
/// `MEMORY`, `PAGE FAULTS`, `SOURCE`, `SWAPS`), then `FOR QUERY n` (a whole number), then a
/// `LIMIT_CLAUSE`; the words and `n` are the `SHOW_STMT`'s own tokens (`IDENT`s, commas, the
/// number).
fn show_profile_tail(p: &mut Parser<'_>) {
    const ONE: &[&str] = &["ALL", "CPU", "IPC", "MEMORY", "SOURCE", "SWAPS"];
    const TWO: &[(&str, &str)] = &[("BLOCK", "IO"), ("CONTEXT", "SWITCHES"), ("PAGE", "FAULTS")];
    let profile_type = |p: &mut Parser<'_>| -> bool {
        if ONE.iter().any(|w| at_word(p, w)) {
            p.bump_remap(K::IDENT);
            return true;
        }
        if let Some((_, second)) = TWO.iter().find(|(first, _)| at_word(p, first)) {
            p.bump_remap(K::IDENT);
            if at_word(p, second) {
                p.bump_remap(K::IDENT);
            } else {
                p.error(E::ExpectedKeyword);
            }
            return true;
        }
        false
    };
    if profile_type(p) {
        while p.at(K::COMMA) {
            p.bump();
            if !profile_type(p) {
                p.error(E::ExpectedKeyword);
                break;
            }
        }
    }
    if p.at_kw(kw::FOR) {
        p.bump_remap(K::IDENT);
        if at_word(p, "QUERY") {
            p.bump_remap(K::IDENT);
        } else {
            p.error(E::ExpectedKeyword);
        }
        if p.at(K::NUMBER) && p.current_text().bytes().all(|b| b.is_ascii_digit()) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    if p.at_kw(kw::LIMIT) {
        limit_clause(p, true);
    }
}

/// ## m5-t16d: the statements MariaDB's `ANALYZE` runs and reports (`explainable_command`).
const ANALYZE_RUNS: &[StmtKind] = &[
    StmtKind::Select,
    StmtKind::Insert,
    StmtKind::Replace,
    StmtKind::Update,
    StmtKind::Delete,
];

/// ## m5-t16d: at MariaDB's `ANALYZE`, whether `[FORMAT = word] SELECT|WITH|INSERT|REPLACE|UPDATE|
/// DELETE` follows (the statement form, not `ANALYZE TABLE`).
fn analyze_runs_a_statement(p: &Parser<'_>) -> bool {
    let at = if nth_word(p, 1, "FORMAT") && at_op_n(p, 2, "=") {
        4
    } else {
        1
    };
    [
        kw::SELECT,
        kw::WITH,
        kw::INSERT,
        kw::REPLACE,
        kw::UPDATE,
        kw::DELETE,
    ]
    .iter()
    .any(|k| p.nth_at_kw(at, *k))
}

/// ## m5-t16d: MariaDB's `ANALYZE [FORMAT=JSON] statement` (the Knowledge Base's "ANALYZE
/// Statement": it runs the statement and reports its plan with the real counts; `ANALYZE DELETE
/// FROM t WHERE a > 0` deletes). The statement is the inner statement's own node and kind, so the
/// classifier reads it exactly as the bare statement (Task 26's `docker_m3b_matrix` ruling: gated
/// like the bare DML): `DELETE_STMT { EXPLAIN_OPTIONS { EXPLAIN_FLAG { 'ANALYZE' } EXPLAIN_FLAG {
/// 'FORMAT' '=' NAME }? } 'DELETE' … }` (`SELECT_STMT`, `INSERT_STMT`, `UPDATE_STMT` alike). Only
/// `FORMAT=JSON` is read (fail closed); the inner statement is one of [`ANALYZE_RUNS`] (a `WITH`
/// statement too), parsed by its own row.
fn analyze_statement_run(p: &mut Parser<'_>) -> StmtKind {
    let o = p.start();
    let f = p.start();
    p.bump(); // ANALYZE
    f.complete(p, K::EXPLAIN_FLAG);
    if at_word(p, "FORMAT") {
        let f = p.start();
        p.bump();
        p.bump(); // =
        if at_word(p, "JSON") {
            name_node(p, K::NAME, false);
        } else {
            p.error(E::UnexpectedToken);
        }
        f.complete(p, K::EXPLAIN_FLAG);
    }
    o.complete(p, K::EXPLAIN_OPTIONS);
    let first = p.current_text();
    let second = if p.nth(1) == K::WORD {
        p.nth_text(1)
    } else {
        ""
    };
    let Some(row) = find_row(&STMT_TABLE, first, second) else {
        p.error(E::UnexpectedToken);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    };
    let kind = (row.parse)(p);
    if !ANALYZE_RUNS.contains(&kind) {
        if kind != StmtKind::Unknown {
            p.error(E::UnexpectedToken);
        }
        return StmtKind::Unknown;
    }
    kind
}

/// ## m5-t16d: `FOR CHANNEL ch` after `SHOW REPLICA|SLAVE STATUS` and `SHOW RELAYLOG EVENTS …`,
/// when one is here (MySQL; MariaDB 10.7+: `SHOW REPLICA STATUS FOR CHANNEL 'c'` reads on
/// MySQL 8.0/8.4 and MariaDB 10.11/11.4, answers 1064 on MariaDB 10.6 in Task 20's
/// differential): the words `IDENT`s, the channel a plain string or a name (the `SHOW_STMT`'s
/// token).
fn for_channel(p: &mut Parser<'_>) {
    if !(p.at_kw(kw::FOR) && nth_word(p, 1, "CHANNEL")) {
        return;
    }
    if is_mariadb(p) {
        let gate = super::mariadb_since(p, 10, 7, 0);
        if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
            super::apply_gate(p, gate);
        }
    }
    p.bump_remap(K::IDENT); // FOR
    p.bump_remap(K::IDENT); // CHANNEL
    if super::expr::plain_string(p, 0) {
        p.bump();
    } else if nth_name_ok(p, 0) || p.at(K::QUOTED_IDENT) {
        p.bump_remap(K::IDENT);
    } else {
        p.error(E::ExpectedIdentifier);
    }
}

/// ## m5-t16d: MariaDB's `SHOW EXPLAIN|ANALYZE [FORMAT = JSON] FOR n` tail: `FORMAT = JSON`
/// (10.9+) then `FOR` and a whole number (the connection's id; the server takes an expression
/// there: fail closed), the words `IDENT`s, `=` an `OP`, the number the `SHOW_STMT`'s token.
fn explain_for(p: &mut Parser<'_>) {
    if at_word(p, "FORMAT") {
        let gate = super::mariadb_since(p, 10, 9, 0);
        if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
            super::apply_gate(p, gate);
        }
        p.bump_remap(K::IDENT);
        if at_op(p, "=") {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        if at_word(p, "JSON") {
            p.bump_remap(K::IDENT);
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    if p.at_kw(kw::FOR) {
        p.bump_remap(K::IDENT);
    } else {
        p.error(E::ExpectedKeyword);
    }
    if p.at(K::NUMBER) && p.current_text().bytes().all(|b| b.is_ascii_digit()) {
        p.bump();
    } else {
        p.error(E::UnexpectedToken);
    }
}

/// What a `SHOW_FROM` holds.
enum ShowFromValue {
    Name(usize),
    String,
    Number,
}

/// `SHOW_FROM { ('FROM' | 'IN') (QUALIFIED_NAME | 'string' | 'number') }`.
fn show_from(p: &mut Parser<'_>, value: ShowFromValue) {
    let m = p.start();
    p.bump(); // FROM | IN
    match value {
        ShowFromValue::Name(max) => {
            expect_qualified_name(p, max);
        }
        ShowFromValue::String => {
            p.expect(K::STRING, E::UnexpectedToken);
        }
        ShowFromValue::Number => {
            p.expect(K::NUMBER, E::UnexpectedToken);
        }
    }
    m.complete(p, K::SHOW_FROM);
}

// ---------------------------------------------------------------- USE, EXPLAIN, DESCRIBE

/// The `USE` row: `USE_STMT { 'USE' NAME }`.
pub(crate) fn use_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump();
    expect_name(p, K::NAME);
    finish_statement(p);
    StmtKind::Use
}

/// ## m5-t16-fr1: the statements `EXPLAIN ANALYZE` takes here. ## m5-t26b (R-M5-99, supersedes
/// m5-t16-fr1's query-only list): also `UPDATE` and `DELETE`, single- and multi-table. The
/// servers answered for the single-table forms only (MySQL 8.0.46 and 8.4.13 parse them: Task
/// 20's 1142 answers); the multi-table forms, a `WITH` before the write and `DESCRIBE|DESC
/// ANALYZE` (one rule with `EXPLAIN`) are read from the manual (Inferred) and not yet confirmed
/// by any server: the docker oracle corpus holds no row for them (T45 carry: add them so
/// docker-full covers them; ## m5-t26b fix round 1, F3/F5). The classifier reads the
/// inner write under the `ANALYZE` flag (`Explain { analyze: true }` with the inner statement's
/// effects), so the `Explain` never hides it. `INSERT`/`REPLACE` stay unread (fail closed).
const ANALYZABLE: &[StmtKind] = &[
    StmtKind::Select,
    StmtKind::Table,
    StmtKind::Update,
    StmtKind::Delete,
];

/// The statements `EXPLAIN` takes (`explainable_stmt`).
const EXPLAINABLE: &[StmtKind] = &[
    StmtKind::Select,
    StmtKind::Table,
    StmtKind::Values,
    StmtKind::Insert,
    StmtKind::Replace,
    StmtKind::Update,
    StmtKind::Delete,
];

/// The `EXPLAIN`, `DESCRIBE` and `DESC` rows: `EXPLAIN_STMT { head EXPLAIN_OPTIONS? (Stmt |
/// QUALIFIED_NAME (NAME_REF | 'string')?) }`: `[ANALYZE] [FORMAT = x] statement` (the statement
/// a child statement node: `Explain`) or `table [column | 'pattern']` (`Describe`).
pub(crate) fn explain_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // EXPLAIN | DESCRIBE | DESC
    let options = p.at_kw(kw::ANALYZE) || (at_word(p, "FORMAT") && at_op_n(p, 1, "="));
    let analyze = p.at_kw(kw::ANALYZE);
    if options {
        let o = p.start();
        if p.at_kw(kw::ANALYZE) {
            if is_mariadb(p) {
                // MariaDB's statement is `ANALYZE stmt` (Inferred).
                p.error(E::UnsupportedFeature);
            }
            let f = p.start();
            p.bump();
            f.complete(p, K::EXPLAIN_FLAG);
        }
        if at_word(p, "FORMAT") {
            let f = p.start();
            p.bump();
            if at_op(p, "=") {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
            if at_word(p, "TRADITIONAL") || at_word(p, "JSON") || at_word(p, "TREE") {
                name_node(p, K::NAME, false);
            } else {
                p.error(E::UnexpectedToken);
            }
            f.complete(p, K::EXPLAIN_FLAG);
        }
        o.complete(p, K::EXPLAIN_OPTIONS);
    } else if at_word(p, "EXTENDED") || at_word(p, "PARTITIONS") {
        // MySQL 5.7's / MariaDB's `EXPLAIN EXTENDED|PARTITIONS`: not read (fail closed).
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    } else if p.at_kw(kw::FOR) {
        // `EXPLAIN FOR CONNECTION n`: not read.
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    let statement = p.at(K::L_PAREN)
        || [
            kw::SELECT,
            kw::WITH,
            kw::TABLE,
            kw::VALUES,
            kw::INSERT,
            kw::REPLACE,
            kw::UPDATE,
            kw::DELETE,
        ]
        .iter()
        .any(|k| p.at_kw(*k));
    let kind = if statement {
        // ## m5-t26b: `EXPLAIN ANALYZE` runs a query (`SELECT`, `TABLE`) or an `UPDATE`/`DELETE`
        // (single- or multi-table); `INSERT`/`REPLACE` under it are not read (fail closed).
        child_statement(p, if analyze { ANALYZABLE } else { EXPLAINABLE });
        StmtKind::Explain
    } else {
        if options {
            // `ANALYZE` and `FORMAT` explain a statement, never a table.
            p.error(E::UnexpectedToken);
        }
        if expect_qualified_name(p, 2).is_none() {
            p.skip_unknown_statement();
            return StmtKind::Unknown;
        }
        match p.current() {
            K::STRING => p.bump(),
            K::WORD | K::QUOTED_IDENT if nth_name_ok(p, 0) || p.at(K::QUOTED_IDENT) => {
                name(p, K::NAME_REF);
            }
            _ => {}
        }
        StmtKind::Describe
    };
    finish_statement(p);
    kind
}

// ---------------------------------------------------------------- UNLOCK, HANDLER, LOAD DATA

/// The `UNLOCK` row: `UNLOCK TABLES|TABLE` (MySQL also `UNLOCK INSTANCE`).
pub(crate) fn unlock_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump();
    if p.at_kw(kw::TABLES) || p.at_kw(kw::TABLE) || (at_word(p, "INSTANCE") && !is_mariadb(p)) {
        p.bump();
    } else {
        p.error(E::ExpectedKeyword);
    }
    finish_statement(p);
    StmtKind::Unlock
}

/// The `HANDLER` row: `HANDLER t OPEN [[AS] a]`, `HANDLER t READ … [WHERE e] [LIMIT …]`,
/// `HANDLER t CLOSE`.
pub(crate) fn handler_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // HANDLER
    if expect_qualified_name(p, 2).is_none() {
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    if at_word(p, "OPEN") {
        p.bump();
        if p.at_kw(kw::AS) || (nth_name_ok(p, 0) && !p.at(K::SEMICOLON)) {
            let a = p.start();
            p.eat_kw(kw::AS);
            expect_name(p, K::NAME);
            a.complete(p, K::ALIAS);
        }
    } else if p.at_kw(kw::CLOSE) {
        p.bump();
    } else if p.at_kw(kw::READ) {
        p.bump();
        handler_read(p);
        if p.at_kw(kw::WHERE) {
            expr_clause(p, K::WHERE_CLAUSE);
        }
        if p.at_kw(kw::LIMIT) {
            limit_clause(p, true);
        }
    } else {
        p.error(E::ExpectedKeyword);
    }
    finish_statement(p);
    StmtKind::Handler
}

/// `HANDLER_READ { NAME_REF? ('FIRST' | 'NEXT' | 'PREV' | 'LAST') | NAME_REF op '(' Expr (','
/// Expr)* ')' }`.
fn handler_read(p: &mut Parser<'_>) {
    let m = p.start();
    let direction = |p: &Parser<'_>| {
        p.at_kw(kw::FIRST) || p.at_kw(kw::NEXT) || at_word(p, "PREV") || p.at_kw(kw::LAST)
    };
    if direction(p) {
        p.bump();
    } else {
        expect_name(p, K::NAME_REF);
        if direction(p) {
            p.bump();
        } else if p.at(K::OP) && matches!(p.current_text(), "=" | "<=" | ">=" | "<" | ">") {
            p.bump();
            if p.at(K::L_PAREN) {
                let _ = p.nest(|p| {
                    p.bump();
                    loop {
                        expr_or_missing(p);
                        if !p.eat(K::COMMA) {
                            break;
                        }
                    }
                    expect_r_paren(p);
                });
            } else {
                p.error(E::UnexpectedToken);
            }
        } else {
            p.error(E::ExpectedKeyword);
        }
    }
    m.complete(p, K::HANDLER_READ);
}

/// The `LOAD` row: `LOAD DATA [LOW_PRIORITY | CONCURRENT] [LOCAL] INFILE 'file' [REPLACE |
/// IGNORE] INTO TABLE t [PARTITION (…)] [CHARACTER SET cs] [FIELDS …] [LINES …] [IGNORE n
/// LINES|ROWS] [(col | @var, …)] [SET col = e, …]` (`LOAD XML`, `LOAD INDEX` are not read).
pub(crate) fn load_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    if !p.nth_at_kw(1, kw::DATA) {
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump(); // LOAD
    p.bump(); // DATA
    if p.at_kw(kw::LOW_PRIORITY) || at_word(p, "CONCURRENT") {
        p.bump();
    }
    p.eat_kw(kw::LOCAL);
    p.expect_kw(kw::INFILE);
    p.expect(K::STRING, E::UnexpectedToken);
    if p.at_kw(kw::REPLACE) || p.at_kw(kw::IGNORE) {
        p.bump();
    }
    p.expect_kw(kw::INTO);
    p.expect_kw(kw::TABLE);
    if expect_qualified_name(p, 2).is_none() {
        let m = p.start();
        m.complete(p, K::QUALIFIED_NAME);
    }
    if p.at_kw(kw::PARTITION) {
        super::select::partition_list(p);
    }
    if (p.at_kw(kw::CHARACTER) && p.nth_at_kw(1, kw::SET)) || p.at_kw(kw::CHARSET) {
        charset_clause(p);
    }
    super::select::export_options(p);
    if p.at_kw(kw::IGNORE) {
        let m = p.start();
        p.bump();
        p.expect(K::NUMBER, E::UnexpectedToken);
        if p.at_kw(kw::LINES) || p.at_kw(kw::ROWS) {
            p.bump();
        } else {
            p.error(E::ExpectedKeyword);
        }
        m.complete(p, K::LOAD_IGNORE_ROWS);
    }
    if p.at(K::L_PAREN) {
        let m = p.start();
        p.bump();
        if !p.at(K::R_PAREN) {
            loop {
                if p.at(K::USER_VAR) {
                    p.bump();
                } else {
                    expect_name(p, K::NAME_REF);
                }
                if !p.eat(K::COMMA) {
                    break;
                }
            }
        }
        expect_r_paren(p);
        m.complete(p, K::LOAD_COLUMN_LIST);
    }
    if p.at_kw(kw::SET) {
        let m = p.start();
        p.bump();
        super::dml::set_items(p);
        m.complete(p, K::LOAD_SET_LIST);
    }
    finish_statement(p);
    StmtKind::LoadData
}

// ---------------------------------------------------------------- GRANT, REVOKE

/// The `GRANT` row: `GRANT privileges ON [TABLE | FUNCTION | PROCEDURE] level TO account, …
/// [WITH GRANT OPTION]` (`Grant`), or `GRANT role, … TO account, … [WITH ADMIN OPTION]`
/// (`GrantRole`). `GRANT PROXY`, `REQUIRE`, resource limits and `AS user` are not read.
pub(crate) fn grant_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // GRANT
    if at_word(p, "PROXY") {
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    // ## m5-t20-fr2: MariaDB grants one role at a time (`GRANT r1, r2 TO u` answers 1064 on
    // MariaDB 10.6, 10.11 and 11.4): a role grant (no `ON`) with a comma before `TO`.
    let several_roles = is_mariadb(p) && role_list_ahead(p);
    privileges(p);
    let on = p.at_kw(kw::ON);
    if on {
        priv_on(p);
    } else if several_roles {
        p.error(E::UnsupportedFeature);
    }
    p.expect_kw(kw::TO);
    loop {
        grantee(p, true);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    if p.at_kw(kw::WITH) && (p.nth_at_kw(1, kw::GRANT) || p.nth_at_kw(1, kw::ADMIN)) {
        p.bump();
        p.bump();
        p.expect_kw(kw::OPTION);
    }
    finish_statement(p);
    if on {
        StmtKind::Grant
    } else {
        StmtKind::GrantRole
    }
}

/// ## m5-t20-fr2: whether the words before `TO` hold a comma outside parentheses and no `ON`
/// (a list of roles), a bounded look ahead.
fn role_list_ahead(p: &Parser<'_>) -> bool {
    let mut depth = 0u32;
    let mut comma = false;
    for n in 0..256 {
        match p.nth(n) {
            K::EOF | K::SEMICOLON => return false,
            K::L_PAREN => depth += 1,
            K::R_PAREN => depth = depth.saturating_sub(1),
            K::COMMA if depth == 0 => comma = true,
            K::WORD if depth == 0 && p.nth_at_kw(n, kw::ON) => return false,
            K::WORD if depth == 0 && p.nth_at_kw(n, kw::TO) => return comma,
            _ => {}
        }
    }
    false
}

/// The `REVOKE` row: `REVOKE privileges ON level FROM account, …`, `REVOKE ALL [PRIVILEGES],
/// GRANT OPTION FROM account, …`, `REVOKE role, … FROM account, …` (`Revoke`).
pub(crate) fn revoke_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // REVOKE
    if p.at_kw(kw::IF) || at_word(p, "PROXY") {
        // `REVOKE IF EXISTS` (MySQL 8.0.30), `REVOKE PROXY`: not read.
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    privileges(p);
    if p.at_kw(kw::ON) {
        priv_on(p);
    }
    p.expect_kw(kw::FROM);
    loop {
        grantee(p, false);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    finish_statement(p);
    StmtKind::Revoke
}

/// `PRIVILEGE_LIST { PRIVILEGE (',' PRIVILEGE)* }`, each `PRIVILEGE { 'ident'+ COLUMN_LIST? }`
/// (`SELECT (a, b)`, `ALL PRIVILEGES`, `CREATE ROUTINE`, `GRANT OPTION`, a role's name).
fn privileges(p: &mut Parser<'_>) {
    let m = p.start();
    loop {
        let r = p.start();
        let mut words = 0;
        while matches!(p.current(), K::WORD | K::QUOTED_IDENT)
            && !(p.at_kw(kw::ON) || p.at_kw(kw::TO) || p.at_kw(kw::FROM))
        {
            p.bump_remap(K::IDENT);
            words += 1;
        }
        if words == 0 {
            p.error(E::ExpectedIdentifier);
        }
        if p.at(K::L_PAREN) {
            let c = p.start();
            super::name_list_in_parens(p, K::NAME_REF, false);
            c.complete(p, K::COLUMN_LIST);
        }
        r.complete(p, K::PRIVILEGE);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::PRIVILEGE_LIST);
}

/// `'ON' ['TABLE' | 'FUNCTION' | 'PROCEDURE'] (QUALIFIED_NAME | PRIV_LEVEL)`.
fn priv_on(p: &mut Parser<'_>) {
    p.bump(); // ON
    if (p.at_kw(kw::TABLE) || p.at_kw(kw::FUNCTION) || p.at_kw(kw::PROCEDURE))
        && (p.nth(1) != K::DOT && !at_op_n(p, 1, "*") || p.nth(1) == K::OP)
    {
        p.bump_remap(K::IDENT);
    }
    if at_op(p, "*") {
        let m = p.start();
        p.bump();
        if p.at(K::DOT) {
            p.bump();
            if at_op(p, "*") {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
        }
        m.complete(p, K::PRIV_LEVEL);
    } else if nth_is_name(p, 0) && p.nth(1) == K::DOT && at_op_n(p, 2, "*") {
        let m = p.start();
        name(p, K::NAME_REF);
        p.bump(); // .
        p.bump(); // *
        m.complete(p, K::PRIV_LEVEL);
    } else if expect_qualified_name(p, 2).is_none() {
        let m = p.start();
        m.complete(p, K::QUALIFIED_NAME);
    }
}

/// `GRANTEE { USER_SPEC }`: an account; MariaDB's `GRANT … TO u IDENTIFIED BY …` (`grant`) gives
/// it a password (MySQL 8 removed it: an error there).
fn grantee(p: &mut Parser<'_>, grant: bool) {
    let m = p.start();
    let s = p.start();
    user_name(p);
    if p.at_kw(kw::IDENTIFIED) {
        if !(grant && is_mariadb(p)) {
            p.error(E::UnsupportedFeature);
        }
        super::ddl::auth_option(p, false);
    }
    s.complete(p, K::USER_SPEC);
    m.complete(p, K::GRANTEE);
}

// ---------------------------------------------------------------- admin heads

/// The `KILL`, `FLUSH`, `RESET`, `PURGE`, `INSTALL` and `UNINSTALL` rows: `ADMIN_STMT { head
/// token* }`, read for its kind only (the plan's scope): the arguments are one run of words
/// (`IDENT`s), strings, numbers, operators, variables, commas, dots and parentheses; anything else
/// ends it (an error: Strict rejects). At least one argument.
pub(crate) fn admin_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    admin_product_gates(p);
    // ## m5-t16c: `KILL [CONNECTION | QUERY] (expr)`: the thread id an expression (`KILL (SELECT
    // id FROM t LIMIT 1)`, `KILL (TABLE u)` read on MySQL 8.0 and 8.4, the `SELECT`/`WITH` forms
    // on MariaDB 10.6, 10.11 and 11.4 too: Task 20's differential, CI run 46968950308), its query
    // a `SUBQUERY_EXPR` node (supersedes ## m5-t16-fr1 (I1)'s refusal for this form).
    let kill = at_word(p, "KILL");
    let option = usize::from(nth_word(p, 1, "CONNECTION") || nth_word(p, 1, "QUERY"));
    if kill && p.nth(1 + option) == K::L_PAREN {
        p.bump(); // KILL
        if option == 1 {
            p.bump_remap(K::IDENT);
        }
        crate::grammar::core::expr_or_missing(p);
        finish_statement(p);
        return StmtKind::Admin;
    }
    p.bump(); // the head
    let mut n = 0usize;
    let mut after_paren = false;
    loop {
        let paren = p.at(K::L_PAREN);
        match p.current() {
            K::WORD => {
                // A query would be hidden in the opaque run (`KILL (SELECT …)`, `KILL (TABLE
                // u)`): fail closed. ## m5-t16-fr1 (I1): `SELECT` and `VALUES` anywhere, `TABLE`
                // and `WITH` where a query starts (after `(`; `FLUSH TABLE t` and `FLUSH TABLES
                // WITH READ LOCK` stay readable).
                if p.at_kw(kw::SELECT)
                    || p.at_kw(kw::VALUES)
                    || (after_paren && (p.at_kw(kw::TABLE) || p.at_kw(kw::WITH)))
                {
                    p.error(E::UnsupportedFeature);
                }
                p.bump_remap(K::IDENT);
            }
            K::QUOTED_IDENT
            | K::UNICODE_QUOTED_IDENT
            | K::STRING
            | K::HEX_STRING
            | K::BIT_STRING
            | K::NUMBER
            | K::OP
            | K::USER_VAR
            | K::SYSTEM_VAR
            | K::COMMA
            | K::DOT
            | K::L_PAREN
            | K::R_PAREN => p.bump(),
            _ => break,
        }
        after_paren = paren;
        n += 1;
    }
    if n == 0 {
        p.error(E::ExpectedKeyword);
    }
    finish_statement(p);
    StmtKind::Admin
}
/// ## m5-t20-fr2: the administrative forms one product has (their arguments are opaque, so the
/// head's next words decide), at the head. Server evidence (Task 20's differential, 1064 on the
/// other product's lines): `KILL HARD|SOFT|USER …` and `KILL QUERY ID n`, `FLUSH
/// USER_STATISTICS` (MariaDB's `*_STATISTICS` family), `INSTALL|UNINSTALL SONAME` and `RESET
/// QUERY CACHE` are MariaDB's; `INSTALL|UNINSTALL COMPONENT` and `RESET PERSIST` are MySQL's;
/// MySQL 8.4 removed `RESET MASTER` and `PURGE MASTER LOGS` (MariaDB keeps them).
fn admin_product_gates(p: &mut Parser<'_>) {
    let w = |n: usize, s: &str| nth_word(p, n, s);
    let head = p.current_text().to_ascii_uppercase();
    let maria_only = match head.as_str() {
        "KILL" => w(1, "HARD") || w(1, "SOFT") || w(1, "USER") || (w(1, "QUERY") && w(2, "ID")),
        "FLUSH" => [
            "USER_STATISTICS",
            "CLIENT_STATISTICS",
            "INDEX_STATISTICS",
            "TABLE_STATISTICS",
        ]
        .iter()
        .any(|s| w(1, s)),
        "INSTALL" | "UNINSTALL" => w(1, "SONAME"),
        "RESET" => w(1, "QUERY") && w(2, "CACHE"),
        _ => false,
    };
    let mysql_only = match head.as_str() {
        "INSTALL" | "UNINSTALL" => w(1, "COMPONENT"),
        "RESET" => w(1, "PERSIST"),
        _ => false,
    };
    let removed_in_8_4 = matches!(head.as_str(), "RESET" | "PURGE") && w(1, "MASTER");
    if maria_only {
        super::only_on(p, true);
    } else if mysql_only {
        super::only_on(p, false);
    }
    if removed_in_8_4 {
        let gate = super::mysql_before(p, 8, 4, 0);
        super::apply_gate(p, gate);
    }
}

// ---------------------------------------------------------------- CALL, DO, LOCK, PREPARE, ANALYZE

/// The `CALL` row: `CALL_STMT { 'CALL' CALL_EXPR | 'CALL' QUALIFIED_NAME }` (`CALL p(args)`,
/// `CALL db.p`, `CALL p`).
pub(crate) fn call_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // CALL
    let parts = super::name_parts(p, 2);
    if parts == 0 || parts > 2 {
        p.error(E::ExpectedIdentifier);
    } else if p.nth(2 * parts - 1) == K::L_PAREN {
        // A call: the expression grammar's `CALL_EXPR` (nothing after it: the statement ends).
        match crate::expr::expr_at(p, u8::MAX) {
            Some(c) if c.kind() == K::CALL_EXPR => {}
            _ => p.error(E::UnexpectedToken),
        }
    } else {
        super::qualified_name(p, 2, true);
    }
    finish_statement(p);
    StmtKind::Call
}

/// The `DO` row: `DO_STMT { 'DO' Expr (',' Expr)* }` (evaluates the expressions: `DO
/// SLEEP(1)`, `DO RELEASE_LOCK('x')`).
pub(crate) fn do_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // DO
    loop {
        expr_or_missing(p);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    finish_statement(p);
    StmtKind::Do
}

/// The `LOCK` row: `LOCK_STMT { 'LOCK' ('TABLES' | 'TABLE') LOCK_TABLES_ITEM (','
/// LOCK_TABLES_ITEM)* }`, each `LOCK_TABLES_ITEM { TABLE_REF { QUALIFIED_NAME ALIAS? } ('READ'
/// 'LOCAL'? | 'LOW_PRIORITY'? 'WRITE') }`; MySQL's `LOCK INSTANCE FOR BACKUP`.
pub(crate) fn lock_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // LOCK
    if at_word(p, "INSTANCE") {
        if is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        p.bump();
        p.expect_kw(kw::FOR);
        if at_word(p, "BACKUP") {
            p.bump();
        } else {
            p.error(E::ExpectedKeyword);
        }
        finish_statement(p);
        return StmtKind::Lock;
    }
    if p.at_kw(kw::TABLES) || p.at_kw(kw::TABLE) {
        p.bump();
    } else {
        p.error(E::ExpectedKeyword);
    }
    loop {
        let m = p.start();
        let t = p.start();
        if expect_qualified_name(p, 2).is_none() {
            let q = p.start();
            q.complete(p, K::QUALIFIED_NAME);
        }
        super::select::table_alias(p, false);
        t.complete(p, K::TABLE_REF);
        if p.at_kw(kw::READ) {
            p.bump();
            p.eat_kw(kw::LOCAL);
        } else {
            if p.at_kw(kw::LOW_PRIORITY) {
                // ## m5-t20-fr2: MySQL 8.4 removed `LOW_PRIORITY WRITE` (1064 on 8.4.13;
                // 8.0 and MariaDB read it).
                let gate = super::mysql_before(p, 8, 4, 0);
                super::apply_gate(p, gate);
                p.bump();
            }
            p.expect_kw(kw::WRITE);
        }
        m.complete(p, K::LOCK_TABLES_ITEM);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    finish_statement(p);
    StmtKind::Lock
}

/// The `PREPARE` row: `PREPARE_STMT { 'PREPARE' NAME 'FROM' ('string' | 'var') }`. The text is
/// dynamic SQL: no statement node holds it (the classifier cannot see what it does).
pub(crate) fn prepare_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    p.bump(); // PREPARE
    expect_name(p, K::NAME);
    if p.expect_kw(kw::FROM) {
        if p.at(K::STRING) || p.at(K::USER_VAR) {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
    }
    finish_statement(p);
    StmtKind::Prepare
}

/// The `EXECUTE` row: `EXECUTE_STMT { 'EXECUTE' NAME ('USING' 'var' (',' 'var')*)? }`.
/// MariaDB's `EXECUTE IMMEDIATE …` (dynamic SQL run at once) is not read (fail closed).
pub(crate) fn execute_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    if nth_word(p, 1, "IMMEDIATE") {
        p.error(E::NotModelled);
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump(); // EXECUTE
    expect_name(p, K::NAME);
    if p.at_kw(kw::USING) {
        p.bump();
        loop {
            p.expect(K::USER_VAR, E::UnexpectedToken);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    finish_statement(p);
    StmtKind::Execute
}

/// `DEALLOCATE_STMT { ('DEALLOCATE' | 'DROP') 'PREPARE' NAME }` (the `DEALLOCATE` row, and the
/// `DROP` row's `DROP PREPARE`).
pub(crate) fn deallocate_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    deallocate_children(p);
    finish_statement(p);
    StmtKind::Deallocate
}

/// The children of a `DEALLOCATE_STMT`.
pub(crate) fn deallocate_children(p: &mut Parser<'_>) {
    p.bump(); // DEALLOCATE | DROP
    p.expect_kw(kw::PREPARE);
    expect_name(p, K::NAME);
}

/// ## m5-t16c: MySQL's `UPDATE HISTOGRAM ON col, … [WITH n BUCKETS | USING DATA 'json']` and
/// `DROP HISTOGRAM ON col, …` after one table (MySQL 8.0 and 8.4 read them in Task 20's
/// differential, CI run 46968950308; `USING DATA` is 8.0.31+), at `UPDATE|DROP`; MariaDB has
/// none (`UnsupportedFeature`).
fn histogram(p: &mut Parser<'_>, tables: usize) {
    super::only_on(p, false);
    if tables != 1 {
        p.error(E::UnexpectedToken);
    }
    let update = p.at_kw(kw::UPDATE);
    p.bump(); // UPDATE | DROP
    p.bump(); // HISTOGRAM
    p.expect_kw(kw::ON);
    loop {
        expect_name(p, K::NAME_REF);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    if !update {
        return;
    }
    if p.at_kw(kw::WITH) && p.nth(1) == K::NUMBER && nth_word(p, 2, "BUCKETS") {
        p.bump();
        p.bump();
        p.bump();
    } else if p.at_kw(kw::USING) && nth_word(p, 1, "DATA") {
        let gate = super::mysql_since(p, 8, 0, 31);
        if matches!(gate, super::Gate::No | super::Gate::Older(..)) {
            super::apply_gate(p, gate);
        }
        p.bump();
        p.bump();
        p.expect(K::STRING, E::UnexpectedToken);
    }
}

/// The `ANALYZE` row: `ANALYZE_STMT { 'ANALYZE' ('NO_WRITE_TO_BINLOG' | 'LOCAL')? ('TABLE' |
/// 'TABLES') QUALIFIED_NAME (',' QUALIFIED_NAME)* }`. MySQL's histogram forms and `PERSISTENT
/// FOR …` are not read (fail closed). ## m5-t16d: MariaDB's `ANALYZE [FORMAT=JSON] statement`
/// is read ([`analyze_statement_run`]).
pub(crate) fn analyze_statement(p: &mut Parser<'_>) -> StmtKind {
    if oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    if is_mariadb(p) && analyze_runs_a_statement(p) {
        return analyze_statement_run(p);
    }
    p.bump(); // ANALYZE
    if p.at_kw(kw::NO_WRITE_TO_BINLOG) || p.at_kw(kw::LOCAL) {
        p.bump();
    }
    if !(p.at_kw(kw::TABLE) || p.at_kw(kw::TABLES)) {
        // ## m5-t35-fr1 (R-M5-88): a MariaDB `ANALYZE stmt` this grammar does not read (## m5-t16d:
        // it reads `SELECT`, `WITH`, `INSERT`, `REPLACE`, `UPDATE` and `DELETE`); MySQL has none.
        if is_mariadb(p) {
            p.error(E::NotModelled);
        } else {
            p.error(E::UnsupportedFeature);
        }
        p.skip_unknown_statement();
        return StmtKind::Unknown;
    }
    p.bump();
    let mut tables = 0;
    loop {
        tables += 1;
        if expect_qualified_name(p, 2).is_none() || !p.eat(K::COMMA) {
            break;
        }
    }
    if (p.at_kw(kw::UPDATE) || p.at_kw(kw::DROP)) && nth_word(p, 1, "HISTOGRAM") {
        histogram(p, tables);
    }
    if !(p.at(K::SEMICOLON) || p.at_eof()) {
        // `UPDATE HISTOGRAM …`, `DROP HISTOGRAM …`, `PERSISTENT FOR …`. ## m5-t35-fr1: not read
        // (one note; the rest an `ERROR` node without a second error).
        crate::grammar::core::finish_not_modelled(p);
    }
    finish_statement(p);
    StmtKind::Analyze
}
