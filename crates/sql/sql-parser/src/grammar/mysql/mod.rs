//! The MySQL/MariaDB statement dispatch table (Task 1a rows; each grammar task replaces only its
//! own rows' `parse`, named in its task: T15, T16).
//!
//! ## m5-t15: the query and DML grammar (`select`, `expr`, `dml`), the optimizer-hint reader
//! (`hints`), and what they share: the dialect checks, the version gates, the reserved words
//! (MariaDB's own list, version-aware) and the name rules (a word after a `.` is always a name).

use sql_dialect::{DialectId, KwCategory, ServerVersion, keywords::keyword_lookup_at};
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::StmtEntry;
use crate::ParseErrorCode as E;
use crate::grammar::core::{name_node, nth_is_name, stops_name};
use crate::marker::CompletedMarker;
use crate::parser::Parser;

pub(crate) mod compound;
pub(crate) mod ddl;
pub(crate) mod dml;
pub(crate) mod expr;
pub(crate) mod head;
pub mod hints;
pub mod readers;
pub(crate) mod select;
pub(crate) mod utility;

pub(crate) static STMT_TABLE: [StmtEntry; 67] = [
    StmtEntry {
        first: "SELECT",
        second: None,
        kind: StmtKind::Select,
        kinds: &[StmtKind::Select],
        parse: select::select_statement,
    }, // T15 (## m5-t15)
    StmtEntry {
        first: "WITH",
        second: None,
        kind: StmtKind::Select,
        kinds: &[
            StmtKind::Select,
            StmtKind::Insert,
            StmtKind::Update,
            StmtKind::Delete,
        ],
        parse: select::with_statement,
    }, // T15 (## m5-t15: UPDATE and DELETE after WITH run their own rules; INSERT is an error)
    StmtEntry {
        first: "VALUES",
        second: None,
        kind: StmtKind::Values,
        kinds: &[StmtKind::Values, StmtKind::Select],
        parse: select::values_statement,
    }, // T15 (## m5-t15: `VALUES … UNION …`, `VALUES … ORDER BY` are a SELECT_STMT)
    StmtEntry {
        first: "TABLE",
        second: None,
        kind: StmtKind::Table,
        kinds: &[StmtKind::Table, StmtKind::Select],
        parse: select::table_statement,
    }, // T15 (## m5-t15: `TABLE t UNION …`, `TABLE t ORDER BY` are a SELECT_STMT)
    StmtEntry {
        first: "(",
        second: None,
        kind: StmtKind::Select,
        kinds: &[StmtKind::Select],
        parse: select::select_statement,
    }, // T15 (## m5-t15)
    StmtEntry {
        first: "INSERT",
        second: None,
        kind: StmtKind::Insert,
        kinds: &[StmtKind::Insert],
        parse: dml::insert_statement,
    }, // T15 (## m5-t15)
    StmtEntry {
        first: "REPLACE",
        second: None,
        kind: StmtKind::Replace,
        kinds: &[StmtKind::Replace],
        parse: dml::insert_statement,
    }, // T15 (## m5-t15)
    StmtEntry {
        first: "UPDATE",
        second: None,
        kind: StmtKind::Update,
        kinds: &[StmtKind::Update],
        parse: dml::update_statement,
    }, // T15 (## m5-t15)
    StmtEntry {
        first: "DELETE",
        second: None,
        kind: StmtKind::Delete,
        kinds: &[StmtKind::Delete],
        parse: dml::delete_statement,
    }, // T15 (## m5-t15)
    StmtEntry {
        first: "CREATE",
        second: Some("TABLE"),
        kind: StmtKind::CreateTable,
        kinds: &[StmtKind::CreateTable, StmtKind::CreateTableAs],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("TEMPORARY"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateSequence, // ## m5-t16: MariaDB `CREATE TEMPORARY SEQUENCE`
        ],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("OR"),
        kind: StmtKind::CreateView,
        kinds: &[
            StmtKind::CreateView,
            StmtKind::CreateFunction,
            StmtKind::CreateProcedure,
            StmtKind::CreateTrigger,
            StmtKind::CreateEvent,
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateSchema,
            StmtKind::CreateIndex,
            StmtKind::CreateSequence,
            StmtKind::CreateUser,
            StmtKind::CreateRole,
        ],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("ALGORITHM"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("DEFINER"),
        kind: StmtKind::CreateView,
        kinds: &[
            StmtKind::CreateView,
            StmtKind::CreateProcedure,
            StmtKind::CreateFunction,
            StmtKind::CreateTrigger,
            StmtKind::CreateEvent,
        ],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("SQL"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("FULLTEXT"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("SPATIAL"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("DATABASE"),
        kind: StmtKind::CreateSchema,
        kinds: &[StmtKind::CreateSchema],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("SCHEMA"),
        kind: StmtKind::CreateSchema,
        kinds: &[StmtKind::CreateSchema],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("FUNCTION"),
        kind: StmtKind::CreateFunction,
        kinds: &[StmtKind::CreateFunction],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("AGGREGATE"),
        kind: StmtKind::CreateFunction,
        kinds: &[StmtKind::CreateFunction],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("PROCEDURE"),
        kind: StmtKind::CreateProcedure,
        kinds: &[StmtKind::CreateProcedure],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        kinds: &[StmtKind::CreateTrigger],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("EVENT"),
        kind: StmtKind::CreateEvent,
        kinds: &[StmtKind::CreateEvent],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("SEQUENCE"),
        kind: StmtKind::CreateSequence,
        kinds: &[StmtKind::CreateSequence],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("USER"),
        kind: StmtKind::CreateUser,
        kinds: &[StmtKind::CreateUser],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CREATE",
        second: Some("ROLE"),
        kind: StmtKind::CreateRole,
        kinds: &[StmtKind::CreateRole],
        parse: ddl::create_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        kinds: &[StmtKind::AlterTable],
        parse: ddl::alter_table_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "ALTER",
        second: Some("SEQUENCE"),
        kind: StmtKind::AlterSequence,
        kinds: &[StmtKind::AlterSequence],
        parse: ddl::alter_sequence_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "ALTER",
        second: None,
        kind: StmtKind::AlterOther,
        kinds: &[StmtKind::AlterOther],
        parse: ddl::alter_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "RENAME",
        second: None,
        kind: StmtKind::Rename,
        kinds: &[StmtKind::Rename],
        parse: ddl::rename_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        kinds: &[StmtKind::Drop, StmtKind::Deallocate], // ## m5-t16: `DROP PREPARE s`
        parse: ddl::drop_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "TRUNCATE",
        second: None,
        kind: StmtKind::Truncate,
        kinds: &[StmtKind::Truncate],
        parse: ddl::truncate_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "GRANT",
        second: None,
        kind: StmtKind::Grant,
        kinds: &[StmtKind::Grant, StmtKind::GrantRole], // ## m5-t16: `GRANT role TO u`
        parse: utility::grant_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "REVOKE",
        second: None,
        kind: StmtKind::Revoke,
        kinds: &[StmtKind::Revoke],
        parse: utility::revoke_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "SET",
        second: None,
        kind: StmtKind::Set,
        kinds: &[StmtKind::Set],
        parse: utility::set_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "RESET",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: utility::admin_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "SHOW",
        second: None,
        kind: StmtKind::Show,
        kinds: &[StmtKind::Show],
        parse: utility::show_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "USE",
        second: None,
        kind: StmtKind::Use,
        kinds: &[StmtKind::Use],
        parse: utility::use_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin, StmtKind::Compound],
        parse: compound::begin_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "START",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin],
        parse: utility::start_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: utility::commit_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        kinds: &[StmtKind::Rollback],
        parse: utility::rollback_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        kinds: &[StmtKind::Savepoint],
        parse: utility::savepoint_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        kinds: &[StmtKind::Release],
        parse: utility::release_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "XA",
        second: None,
        kind: StmtKind::Xa,
        kinds: &[StmtKind::Xa],
        parse: utility::xa_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        kinds: &[StmtKind::Explain, StmtKind::Describe],
        parse: utility::explain_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "DESCRIBE",
        second: None,
        kind: StmtKind::Describe,
        kinds: &[StmtKind::Describe, StmtKind::Explain],
        parse: utility::explain_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "DESC",
        second: None,
        kind: StmtKind::Describe,
        kinds: &[StmtKind::Describe, StmtKind::Explain],
        parse: utility::explain_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "LOCK",
        second: None,
        kind: StmtKind::Lock,
        kinds: &[StmtKind::Lock],
        parse: utility::lock_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "UNLOCK",
        second: None,
        kind: StmtKind::Unlock,
        kinds: &[StmtKind::Unlock],
        parse: utility::unlock_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "HANDLER",
        second: None,
        kind: StmtKind::Handler,
        kinds: &[StmtKind::Handler],
        parse: utility::handler_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "PREPARE",
        second: None,
        kind: StmtKind::Prepare,
        kinds: &[StmtKind::Prepare],
        parse: utility::prepare_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "EXECUTE",
        second: None,
        kind: StmtKind::Execute,
        kinds: &[StmtKind::Execute],
        parse: utility::execute_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "DEALLOCATE",
        second: None,
        kind: StmtKind::Deallocate,
        kinds: &[StmtKind::Deallocate],
        parse: utility::deallocate_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "CALL",
        second: None,
        kind: StmtKind::Call,
        kinds: &[StmtKind::Call],
        parse: utility::call_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "DO",
        second: None,
        kind: StmtKind::Do,
        kinds: &[StmtKind::Do],
        parse: utility::do_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "LOAD",
        second: None,
        kind: StmtKind::LoadData,
        kinds: &[StmtKind::LoadData],
        parse: utility::load_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        // ## m5-t16d: MariaDB's `ANALYZE statement` is the statement's own kind.
        kinds: &[
            StmtKind::Analyze,
            StmtKind::Select,
            StmtKind::Insert,
            StmtKind::Replace,
            StmtKind::Update,
            StmtKind::Delete,
        ],
        parse: utility::analyze_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "KILL",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: utility::admin_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "FLUSH",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: utility::admin_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "PURGE",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: utility::admin_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "INSTALL",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: utility::admin_statement,
    }, // T16 (## m5-t16)
    StmtEntry {
        first: "UNINSTALL",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: utility::admin_statement,
    }, // T16 (## m5-t16)
];

// ---------------------------------------------------------------- ## m5-t15: shared rules

/// Whether the parse is MariaDB's (MySQL's otherwise; the rules here run for both).
pub(crate) fn is_mariadb(p: &Parser<'_>) -> bool {
    p.ctx().id == DialectId::MariaDb
}

/// Whether a construct a server version gates is available.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gate {
    Yes,
    /// The other product, or a known older version.
    No,
    /// The product has it from some version on, and the server's version is unknown.
    Unknown,
    // ## m5-t35-fr1 (R-M5-88)
    /// The product has it from this version on, and the server is a known older one.
    Older(DialectId, ServerVersion),
}

fn since(p: &Parser<'_>, product: DialectId, at: ServerVersion) -> Gate {
    if p.ctx().id != product {
        return Gate::No;
    }
    match p.ctx().version {
        None => Gate::Unknown,
        Some(v) if v >= at => Gate::Yes,
        Some(_) => Gate::Older(product, at),
    }
}

/// MySQL from `major.minor.patch` (never MariaDB).
pub(crate) fn mysql_since(p: &Parser<'_>, major: u16, minor: u16, patch: u16) -> Gate {
    since(p, DialectId::MySql, ServerVersion::new(major, minor, patch))
}

/// MariaDB from `major.minor.patch` (never MySQL).
pub(crate) fn mariadb_since(p: &Parser<'_>, major: u16, minor: u16, patch: u16) -> Gate {
    since(
        p,
        DialectId::MariaDb,
        ServerVersion::new(major, minor, patch),
    )
}

/// ## m5-t20-fr2: a construct MySQL removed in `major.minor.patch` (MariaDB keeps it): MySQL
/// before that version, or MariaDB.
pub(crate) fn mysql_before(p: &Parser<'_>, major: u16, minor: u16, patch: u16) -> Gate {
    if is_mariadb(p) {
        return Gate::Yes;
    }
    match p.ctx().version {
        None => Gate::Unknown,
        Some(v) if v < ServerVersion::new(major, minor, patch) => Gate::Yes,
        Some(_) => Gate::No,
    }
}

/// ## m5-t20-fr2: a construct only one product has, whatever its version (`mariadb`: MariaDB's;
/// otherwise MySQL's). The other product's parse is `UnsupportedFeature` at the current token.
pub(crate) fn only_on(p: &mut Parser<'_>, mariadb: bool) {
    if is_mariadb(p) != mariadb {
        p.error(E::UnsupportedFeature);
    }
}

/// Applies a gate at the construct's first token, before it is read (fail closed): a server
/// without it is `UnsupportedFeature` there; an unknown version marks it classifier-unsupported,
/// so Tolerant shows no error and Strict rejects (the construct's meaning depends on the
/// version). The construct is read either way (one tree in every mode).
pub(crate) fn apply_gate(p: &mut Parser<'_>, gate: Gate) {
    match gate {
        Gate::Yes => {}
        Gate::No => p.error(E::UnsupportedFeature),
        Gate::Older(product, at) => crate::grammar::version_gate(p, product, at),
        Gate::Unknown => p.flag_classifier_unsupported(),
    }
}

/// MariaDB's `sql_mode=ORACLE` reads another grammar (PL/SQL-like): every statement is
/// unsupported (Task 16's scope names it; the T15 rows apply it too). Answers whether the
/// statement was consumed as an `UNKNOWN_STMT`.
pub(crate) fn oracle_mode_unsupported(p: &mut Parser<'_>) -> bool {
    if !(is_mariadb(p) && p.ctx().modes.mariadb_oracle_mode) {
        return false;
    }
    p.error(E::NotModelled);
    if p.depth() == 0 {
        p.skip_unknown_statement();
    } else {
        crate::grammar::core::finish_group(p);
    }
    true
}

/// MariaDB's reserved words (the MariaDB Knowledge Base, "Reserved Words"; Inferred, data),
/// with the version they became reserved in or stopped being reserved in. MariaDB's keyword
/// table carries no reservation flag (`INFORMATION_SCHEMA.KEYWORDS` has none), and MySQL 8's
/// categories reserve words MariaDB does not (`RANK`, `LAG`, `SYSTEM`, `CUME_DIST`, `GROUPS`,
/// …), so MariaDB reads this list. Oracle-mode extras are not here (that mode is unsupported).
/// `(word, reserved from (major, minor), reserved before (major, minor))`.
#[rustfmt::skip]
const MARIADB_RESERVED: &[(&str, Bound, Bound)] = &[
    ("ACCESSIBLE", None, Some((12, 0))), ("ADD", None, None), ("ALL", None, None),
    ("ALTER", None, None), ("ANALYZE", None, None), ("AND", None, None), ("AS", None, None),
    ("ASC", None, None), ("ASENSITIVE", None, None), ("BEFORE", None, None),
    ("BETWEEN", None, None), ("BIGINT", None, None), ("BINARY", None, None),
    ("BLOB", None, None), ("BOTH", None, None), ("BY", None, None), ("CALL", None, None),
    ("CASCADE", None, None), ("CASE", None, None), ("CHANGE", None, None), ("CHAR", None, None),
    ("CHARACTER", None, None), ("CHECK", None, None), ("COLLATE", None, None),
    ("COLUMN", None, None), ("CONDITION", None, None), ("CONSTRAINT", None, None),
    ("CONTINUE", None, None), ("CONVERSION", Some((12, 3)), None), ("CONVERT", None, None),
    ("CREATE", None, None), ("CROSS", None, None), ("CURRENT_DATE", None, None),
    ("CURRENT_PATH", Some((12, 3)), None), ("CURRENT_ROLE", None, None),
    ("CURRENT_TIME", None, None), ("CURRENT_TIMESTAMP", None, None),
    ("CURRENT_USER", None, None), ("CURSOR", None, None), ("DATABASES", None, None),
    ("DAY_HOUR", None, None), ("DAY_MICROSECOND", None, None), ("DAY_MINUTE", None, None),
    ("DAY_SECOND", None, None), ("DEC", None, None), ("DECIMAL", None, None),
    ("DECLARE", None, None), ("DEFAULT", None, None), ("DELAYED", None, None),
    ("DELETE", None, None), ("DELETE_DOMAIN_ID", None, None), ("DESC", None, None),
    ("DESCRIBE", None, None), ("DETERMINISTIC", None, None), ("DISTINCT", None, None),
    ("DISTINCTROW", None, None), ("DIV", None, None), ("DO_DOMAIN_IDS", None, None),
    ("DOUBLE", None, None), ("DROP", None, None), ("DUAL", None, None), ("EACH", None, None),
    ("ELSE", None, None), ("ELSEIF", None, None), ("ENCLOSED", None, None),
    ("ESCAPED", None, None), ("EXCEPT", None, None), ("EXISTS", None, None),
    ("EXIT", None, None), ("EXPLAIN", None, None), ("FALSE", None, None), ("FETCH", None, None),
    ("FLOAT", None, None), ("FLOAT4", None, None), ("FLOAT8", None, None), ("FOR", None, None),
    ("FORCE", None, None), ("FOREIGN", None, None), ("FROM", None, None),
    ("FULLTEXT", None, None), ("GRANT", None, None), ("GROUP", None, None),
    ("HAVING", None, None), ("HIGH_PRIORITY", None, None), ("HOUR_MICROSECOND", None, None),
    ("HOUR_MINUTE", None, None), ("HOUR_SECOND", None, None), ("IF", None, None),
    ("IGNORE", None, None), ("IGNORE_DOMAIN_IDS", None, None), ("IN", None, None),
    ("INDEX", None, None), ("INFILE", None, None), ("INNER", None, None), ("INOUT", None, None),
    ("INSENSITIVE", None, None), ("INSERT", None, None), ("INT", None, None),
    ("INT1", None, None), ("INT2", None, None), ("INT3", None, None), ("INT4", None, None),
    ("INT8", None, None), ("INTEGER", None, None), ("INTERSECT", None, None),
    ("INTERVAL", None, None), ("INTO", None, None), ("IS", None, None), ("ITERATE", None, None),
    ("JOIN", None, None), ("KEY", None, None), ("KEYS", None, None), ("KILL", None, None),
    ("LEADING", None, None), ("LEAVE", None, None), ("LEFT", None, None), ("LIKE", None, None),
    ("LIMIT", None, None), ("LINEAR", None, None), ("LINES", None, None), ("LOAD", None, None),
    ("LOCALTIME", None, None), ("LOCALTIMESTAMP", None, None), ("LOCK", None, None),
    ("LONG", None, None), ("LONGBLOB", None, None), ("LONGTEXT", None, None),
    ("LOOP", None, None), ("LOW_PRIORITY", None, None),
    ("MASTER_DEMOTE_TO_REPLICA", Some((10, 10)), None),
    ("MASTER_DEMOTE_TO_SLAVE", Some((10, 10)), None),
    ("MASTER_SSL_VERIFY_SERVER_CERT", None, Some((11, 8))), ("MATCH", None, None),
    ("MAXVALUE", None, None), ("MEDIUMBLOB", None, None), ("MEDIUMINT", None, None),
    ("MEDIUMTEXT", None, None), ("MIDDLEINT", None, None), ("MINUTE_MICROSECOND", None, None),
    ("MINUTE_SECOND", None, None), ("MOD", None, None), ("MODIFIES", None, None),
    ("NATURAL", None, None), ("NOT", None, None), ("NO_WRITE_TO_BINLOG", None, None),
    ("NULL", None, None), ("NUMERIC", None, None), ("OFFSET", Some((10, 6)), None),
    ("ON", None, None), ("OPTIMIZE", None, None), ("OPTIONALLY", None, None), ("OR", None, None),
    ("ORDER", None, None), ("OUT", None, None), ("OUTER", None, None), ("OUTFILE", None, None),
    ("OVER", None, None), ("PAGE_CHECKSUM", None, None), ("PARSE_VCOL_EXPR", None, None),
    ("PARTITION", None, None), ("PORTION", None, None), ("PRECISION", None, None),
    ("PRIMARY", None, None), ("PROCEDURE", None, None), ("PURGE", None, None),
    ("RANGE", None, None), ("READ", None, None), ("READS", None, None),
    ("READ_WRITE", None, None), ("REAL", None, None), ("RECURSIVE", None, None),
    ("REF_SYSTEM_ID", None, None), ("REFERENCES", None, None), ("REGEXP", None, None),
    ("RELEASE", None, None), ("RENAME", None, None), ("REPEAT", None, None),
    ("REPLACE", None, None), ("REQUIRE", None, None), ("RESIGNAL", None, None),
    ("RESTRICT", None, None), ("RETURN", None, None), ("RETURNING", None, None),
    ("REVOKE", None, None), ("RIGHT", None, None), ("RLIKE", None, None),
    ("ROW_NUMBER", Some((10, 7)), None), ("ROWS", None, None), ("SCHEMAS", None, None),
    ("SECOND_MICROSECOND", None, None), ("SELECT", None, None), ("SENSITIVE", None, None),
    ("SEPARATOR", None, None), ("SET", None, None), ("SHOW", None, None),
    ("SIGNAL", None, None), ("SMALLINT", None, None), ("SPATIAL", None, None),
    ("SPECIFIC", None, None), ("SQL", None, None), ("SQL_AFTER_GTIDS", Some((11, 3)), None),
    ("SQL_BEFORE_GTIDS", Some((11, 3)), None), ("SQLEXCEPTION", None, None),
    ("SQLSTATE", None, None), ("SQLWARNING", None, None), ("SQL_BIG_RESULT", None, None),
    ("SQL_CALC_FOUND_ROWS", None, None), ("SQL_SMALL_RESULT", None, None),
    ("SSL", None, None), ("STARTING", None, None), ("STATS_AUTO_RECALC", None, None),
    ("STATS_PERSISTENT", None, None), ("STATS_SAMPLE_PAGES", None, None),
    ("STRAIGHT_JOIN", None, None), ("TABLE", None, None), ("TERMINATED", None, None),
    ("THEN", None, None), ("TINYBLOB", None, None), ("TINYINT", None, None),
    ("TINYTEXT", None, None), ("TO", None, None), ("TO_DATE", Some((12, 3)), None),
    ("TRAILING", None, None), ("TRIGGER", None, None), ("TRUE", None, None),
    ("UNDO", None, None), ("UNION", None, None), ("UNIQUE", None, None), ("UNLOCK", None, None),
    ("UNSIGNED", None, None), ("UPDATE", None, None), ("USAGE", None, None), ("USE", None, None),
    ("USING", None, None), ("UTC_DATE", None, None), ("UTC_TIME", None, None),
    ("UTC_TIMESTAMP", None, None), ("VALUES", None, None), ("VARBINARY", None, None),
    ("VARCHAR", None, None), ("VARCHARACTER", None, None), ("VARYING", None, None),
    ("VECTOR", Some((11, 7)), None), ("WHEN", None, None), ("WHERE", None, None),
    ("WHILE", None, None), ("WITH", None, None), ("WRITE", None, None), ("XOR", None, None),
    ("YEAR_MONTH", None, None), ("ZEROFILL", None, None),
];

/// A `(major, minor)` version bound of `MARIADB_RESERVED`.
type Bound = Option<(u16, u16)>;

/// Whether MariaDB reserves `word` at `version` (ASCII case-insensitive). An unknown version
/// reads the newest list (as the keyword tables do).
pub(crate) fn mariadb_reserved(word: &str, version: Option<ServerVersion>) -> bool {
    // ## m5-t43-perf (R-M5-93): a word no entry can equal skips the scan (`WordFilter`).
    static WORDS: std::sync::OnceLock<crate::word_filter::WordFilter> = std::sync::OnceLock::new();
    let words = WORDS.get_or_init(|| {
        crate::word_filter::WordFilter::of(MARIADB_RESERVED.iter().map(|(w, _, _)| *w))
    });
    if !words.may(word) {
        return false;
    }
    MARIADB_RESERVED.iter().any(|(w, from, before)| {
        w.eq_ignore_ascii_case(word)
            && match version {
                None => before.is_none(),
                Some(v) => {
                    from.is_none_or(|(a, b)| v >= ServerVersion::new(a, b, 0))
                        && before.is_none_or(|(a, b)| v < ServerVersion::new(a, b, 0))
                }
            }
    })
}

/// Whether MySQL (at the parse's version) or MariaDB reserves the word `n` ahead.
pub(crate) fn nth_reserved(p: &Parser<'_>, n: usize) -> bool {
    if p.nth(n) != K::WORD {
        return false;
    }
    let word = p.nth_text(n);
    let ctx = p.ctx();
    match ctx.id {
        DialectId::MariaDb => mariadb_reserved(word, ctx.version),
        _ => keyword_lookup_at(DialectId::MySql, ctx.version, word)
            .is_some_and(|e| e.category == KwCategory::Reserved),
    }
}

/// Whether the token `n` ahead can be a name where a clause may also continue: a quoted
/// identifier, or a word that is not reserved and not a clause, join or operator word
/// (`recovery::ALIAS_STOP`).
pub(crate) fn nth_name_ok(p: &Parser<'_>, n: usize) -> bool {
    match p.nth(n) {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => {
            !nth_reserved(p, n)
                && !p.nth_kw(n).is_some_and(|k| {
                    crate::grammar::core::recovery::CLAUSE_KWS.contains(k)
                        || crate::grammar::core::recovery::ALIAS_STOP.contains(k)
                })
        }
        _ => false,
    }
}

/// How many name parts start here (`a`, `a.b`, `a.b.c`, …; at most `limit + 1` are counted):
/// names ([`nth_is_name`]) joined by `.`.
pub(crate) fn name_parts(p: &Parser<'_>, limit: usize) -> usize {
    if !nth_is_name(p, 0) {
        return 0;
    }
    let mut parts = 1;
    while parts <= limit && p.nth(2 * parts - 1) == K::DOT && nth_is_name(p, 2 * parts) {
        parts += 1;
    }
    parts
}

/// Reports `ReservedWordAsIdentifier` when the current token is a reserved word.
fn report_reserved(p: &mut Parser<'_>) {
    if p.current() == K::WORD && nth_reserved(p, 0) {
        let word = p.current_text().to_string();
        p.error_with(
            E::ReservedWordAsIdentifier,
            smallvec::SmallVec::from_iter([sql_syntax::DiagArg::Sql(word.into())]),
        );
    }
}

/// `QUALIFIED_NAME { NAME_REF ('.' NAME_REF)* }` at a name, at most `max` parts (a column
/// `db.t.c`, a table `db.t`, a function `db.f`). A reserved first part is
/// `ReservedWordAsIdentifier` when `check_first` (Tolerant remaps it); a word after a `.` is
/// always a name (the manual: "a word that follows a period in a qualified name must be an
/// identifier"). A part past `max` is `UnexpectedToken` at its `.` (it stays in the node). Stops
/// before a `.` that leads to `*`.
pub(crate) fn qualified_name(p: &mut Parser<'_>, max: usize, check_first: bool) -> CompletedMarker {
    let m = p.start();
    if check_first {
        report_reserved(p);
    }
    name_node(p, K::NAME_REF, false);
    let mut parts = 1;
    while p.at(K::DOT) && !(p.nth(1) == K::OP && p.nth_text(1) == "*") {
        if parts == max {
            p.error(E::UnexpectedToken);
        }
        p.bump(); // .
        if nth_is_name(p, 0) {
            name_node(p, K::NAME_REF, false);
            parts += 1;
        } else {
            p.error(E::ExpectedIdentifier);
            break;
        }
    }
    m.complete(p, K::QUALIFIED_NAME)
}

/// A required qualified name of at most `max` parts, or `ExpectedIdentifier`.
pub(crate) fn expect_qualified_name(p: &mut Parser<'_>, max: usize) -> Option<CompletedMarker> {
    if nth_is_name(p, 0) && !stops_name(p) {
        Some(qualified_name(p, max, true))
    } else {
        p.error(E::ExpectedIdentifier);
        None
    }
}

/// `NAME` or `NAME_REF` over one name token, a reserved word reported
/// (`ReservedWordAsIdentifier`).
pub(crate) fn name(p: &mut Parser<'_>, kind: K) -> CompletedMarker {
    report_reserved(p);
    name_node(p, kind, false)
}

/// A required name (`NAME` or `NAME_REF`): a quoted identifier or a word that does not end the
/// clause, else `ExpectedIdentifier`.
pub(crate) fn expect_name(p: &mut Parser<'_>, kind: K) -> bool {
    if nth_is_name(p, 0) && !stops_name(p) {
        name(p, kind);
        true
    } else {
        p.error(E::ExpectedIdentifier);
        false
    }
}

/// `'(' item (',' item)* ')'` of names (the tokens of a `COLUMN_LIST`, `COLUMN_ALIAS_LIST`,
/// `PARTITION_LIST`, `INDEX_HINT`), at `(`; `empty_ok` allows `()`.
pub(crate) fn name_list_in_parens(p: &mut Parser<'_>, item: K, empty_ok: bool) {
    p.bump(); // (
    if p.at(K::R_PAREN) {
        if !empty_ok {
            p.error(E::ExpectedIdentifier);
        }
    } else {
        loop {
            if !expect_name(p, item) {
                p.err_recover(
                    E::ExpectedIdentifier,
                    &crate::grammar::core::recovery::LIST_TOKENS,
                    &crate::grammar::core::recovery::CLAUSE_KWS,
                );
            }
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    crate::grammar::core::expect_r_paren(p);
}

/// Whether the current word is `w` (ASCII case-insensitive; for words a keyword table may not
/// hold). Not recorded by Probe mode.
pub(crate) fn at_word(p: &Parser<'_>, w: &str) -> bool {
    p.current() == K::WORD && p.current_text().eq_ignore_ascii_case(w)
}

/// Whether the word `n` ahead is `w`.
pub(crate) fn nth_word(p: &Parser<'_>, n: usize, w: &str) -> bool {
    p.nth(n) == K::WORD && p.nth_text(n).eq_ignore_ascii_case(w)
}
