//! The PostgreSQL (and PG-wire) statement dispatch table (Task 1a rows; each grammar task replaces only its
//! own rows' `parse`, named in its task: T13, T14a, T14b).

use sql_syntax::StmtKind;

use super::{StmtEntry, unknown_stmt};

// ## m5-t14b: the PostgreSQL DDL and utility statements, and the statement heads (P-3).
pub(crate) mod ddl;
// ## m5-t14a: the PostgreSQL DML grammar (INSERT, UPDATE, DELETE, MERGE).
pub(crate) mod dml;
pub(crate) mod head;
pub(crate) mod utility;
// ## m5-t19: the scanner's literal checks for Strict (escapes, empty quoted names, `$n`).
pub(crate) mod literals;
// ## m5-t13: the PostgreSQL query grammar (queries, expressions, type names, name positions).
pub(crate) mod expr;
pub(crate) mod names;
pub(crate) mod select;
// ## m5-t14c: the SQL/JSON and XML forms, `JSON_TABLE`, `XMLTABLE`, the `IS JSON` tails.
pub(crate) mod special;
pub(crate) mod types;

pub(crate) static STMT_TABLE: [StmtEntry; 73] = [
    StmtEntry {
        first: "SELECT",
        second: None,
        kind: StmtKind::Select,
        kinds: &[StmtKind::Select],
        parse: select::select_statement,
    }, // T13 (## m5-t13)
    StmtEntry {
        first: "WITH",
        second: None,
        kind: StmtKind::Select,
        kinds: &[
            StmtKind::Select,
            StmtKind::Insert,
            StmtKind::Update,
            StmtKind::Delete,
            StmtKind::Merge,
        ],
        parse: select::with_statement,
    }, // T13 (## m5-t13: a data-modifying statement after WITH runs its own row's rule)
    StmtEntry {
        first: "VALUES",
        second: None,
        kind: StmtKind::Values,
        kinds: &[StmtKind::Values, StmtKind::Select],
        parse: select::values_statement,
    }, // T13 (## m5-t13: `VALUES … UNION …`, `VALUES … ORDER BY` are a SELECT_STMT)
    StmtEntry {
        first: "TABLE",
        second: None,
        kind: StmtKind::Table,
        kinds: &[StmtKind::Table, StmtKind::Select],
        parse: select::table_statement,
    }, // T13 (## m5-t13: `TABLE t UNION …`, `TABLE t ORDER BY` are a SELECT_STMT)
    StmtEntry {
        first: "(",
        second: None,
        kind: StmtKind::Select,
        kinds: &[StmtKind::Select],
        parse: select::select_statement,
    }, // T13 (## m5-t13)
    StmtEntry {
        first: "INSERT",
        second: None,
        kind: StmtKind::Insert,
        kinds: &[StmtKind::Insert],
        parse: dml::insert_statement,
    }, // T14a (## m5-t14a)
    StmtEntry {
        first: "UPDATE",
        second: None,
        kind: StmtKind::Update,
        kinds: &[StmtKind::Update],
        parse: dml::update_statement,
    }, // T14a (## m5-t14a)
    StmtEntry {
        first: "DELETE",
        second: None,
        kind: StmtKind::Delete,
        kinds: &[StmtKind::Delete],
        parse: dml::delete_statement,
    }, // T14a (## m5-t14a)
    StmtEntry {
        first: "MERGE",
        second: None,
        kind: StmtKind::Merge,
        kinds: &[StmtKind::Merge],
        parse: dml::merge_statement,
    }, // T14a (## m5-t14a)
    StmtEntry {
        first: "CREATE",
        second: Some("TABLE"),
        kind: StmtKind::CreateTable,
        kinds: &[StmtKind::CreateTable, StmtKind::CreateTableAs],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("TEMP"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateView,
            StmtKind::CreateSequence,
        ],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("TEMPORARY"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateView,
            StmtKind::CreateSequence,
        ],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("UNLOGGED"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateSequence,
        ],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("OR"),
        kind: StmtKind::CreateView,
        kinds: &[
            StmtKind::CreateView,
            StmtKind::CreateFunction,
            StmtKind::CreateProcedure,
            StmtKind::CreateTrigger,
        ],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("RECURSIVE"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("MATERIALIZED"),
        kind: StmtKind::CreateMaterializedView,
        kinds: &[StmtKind::CreateMaterializedView],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("SCHEMA"),
        kind: StmtKind::CreateSchema,
        kinds: &[StmtKind::CreateSchema],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("SEQUENCE"),
        kind: StmtKind::CreateSequence,
        kinds: &[StmtKind::CreateSequence],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("TYPE"),
        kind: StmtKind::CreateEnumType,
        kinds: &[StmtKind::CreateEnumType, StmtKind::CreateCompositeType],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("DOMAIN"),
        kind: StmtKind::CreateDomain,
        kinds: &[StmtKind::CreateDomain],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("FUNCTION"),
        kind: StmtKind::CreateFunction,
        kinds: &[StmtKind::CreateFunction],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("PROCEDURE"),
        kind: StmtKind::CreateProcedure,
        kinds: &[StmtKind::CreateProcedure],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        kinds: &[StmtKind::CreateTrigger],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("CONSTRAINT"),
        kind: StmtKind::CreateTrigger,
        kinds: &[StmtKind::CreateTrigger],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("EXTENSION"),
        kind: StmtKind::CreateExtension,
        kinds: &[StmtKind::CreateExtension],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("POLICY"),
        kind: StmtKind::CreatePolicy,
        kinds: &[StmtKind::CreatePolicy],
        parse: ddl::create_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CREATE",
        second: Some("ROLE"),
        kind: StmtKind::CreateRole,
        kinds: &[StmtKind::CreateRole],
        parse: unknown_stmt,
    }, // T14b: outside R-M5-10's list (the fail-closed stub)
    StmtEntry {
        first: "CREATE",
        second: Some("USER"),
        kind: StmtKind::CreateUser,
        kinds: &[StmtKind::CreateUser],
        parse: unknown_stmt,
    }, // T14b: outside R-M5-10's list (the fail-closed stub)
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        kinds: &[StmtKind::AlterTable, StmtKind::Rename, StmtKind::AlterOther],
        parse: ddl::alter_table_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "ALTER",
        second: Some("SEQUENCE"),
        kind: StmtKind::AlterSequence,
        kinds: &[
            StmtKind::AlterSequence,
            StmtKind::Rename,
            StmtKind::AlterOther,
        ],
        parse: ddl::alter_sequence_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "ALTER",
        second: None,
        kind: StmtKind::AlterOther,
        kinds: &[StmtKind::AlterOther, StmtKind::AlterTable, StmtKind::Rename],
        parse: ddl::alter_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        kinds: &[StmtKind::Drop],
        parse: ddl::drop_statement,
    }, // T14b (## m5-t14b)
    // ## m5-t26 (R-M5-92, named exception): `DROP OWNED BY`, a statement of its own.
    StmtEntry {
        first: "DROP",
        second: Some("OWNED"),
        kind: StmtKind::DropOwned,
        kinds: &[StmtKind::DropOwned],
        parse: ddl::drop_owned_statement,
    },
    StmtEntry {
        first: "TRUNCATE",
        second: None,
        kind: StmtKind::Truncate,
        kinds: &[StmtKind::Truncate],
        parse: ddl::truncate_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "COMMENT",
        second: None,
        kind: StmtKind::Comment,
        kinds: &[StmtKind::Comment],
        parse: ddl::comment_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "GRANT",
        second: None,
        kind: StmtKind::Grant,
        kinds: &[StmtKind::Grant, StmtKind::GrantRole],
        parse: ddl::grant_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "REVOKE",
        second: None,
        kind: StmtKind::Revoke,
        kinds: &[StmtKind::Revoke],
        parse: ddl::revoke_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "SET",
        second: None,
        kind: StmtKind::Set,
        kinds: &[StmtKind::Set],
        parse: utility::set_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "RESET",
        second: None,
        kind: StmtKind::Reset,
        kinds: &[StmtKind::Reset],
        parse: utility::reset_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "SHOW",
        second: None,
        kind: StmtKind::Show,
        kinds: &[StmtKind::Show],
        parse: utility::show_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin],
        parse: utility::begin_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "START",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin],
        parse: utility::begin_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: utility::commit_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "END",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: utility::commit_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        kinds: &[StmtKind::Rollback],
        parse: utility::rollback_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "ABORT",
        second: None,
        kind: StmtKind::Rollback,
        kinds: &[StmtKind::Rollback],
        parse: utility::rollback_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        kinds: &[StmtKind::Savepoint],
        parse: utility::savepoint_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        kinds: &[StmtKind::Release],
        parse: utility::release_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        kinds: &[StmtKind::Explain],
        parse: utility::explain_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "COPY",
        second: None,
        kind: StmtKind::Copy,
        kinds: &[StmtKind::Copy],
        parse: utility::copy_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CALL",
        second: None,
        kind: StmtKind::Call,
        kinds: &[StmtKind::Call],
        parse: utility::call_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "DO",
        second: None,
        kind: StmtKind::Do,
        kinds: &[StmtKind::Do],
        parse: utility::do_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "LOCK",
        second: None,
        kind: StmtKind::Lock,
        kinds: &[StmtKind::Lock],
        parse: utility::lock_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "VACUUM",
        second: None,
        kind: StmtKind::Vacuum,
        kinds: &[StmtKind::Vacuum],
        parse: utility::vacuum_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        kinds: &[StmtKind::Analyze],
        parse: utility::analyze_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "ANALYSE",
        second: None,
        kind: StmtKind::Analyze,
        kinds: &[StmtKind::Analyze],
        parse: utility::analyze_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "REINDEX",
        second: None,
        kind: StmtKind::Reindex,
        kinds: &[StmtKind::Reindex],
        parse: unknown_stmt,
    }, // T14b: outside R-M5-10's list (the fail-closed stub)
    StmtEntry {
        first: "PREPARE",
        second: None,
        kind: StmtKind::Prepare,
        kinds: &[StmtKind::Prepare],
        parse: utility::prepare_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "EXECUTE",
        second: None,
        kind: StmtKind::Execute,
        kinds: &[StmtKind::Execute],
        parse: utility::execute_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "DEALLOCATE",
        second: None,
        kind: StmtKind::Deallocate,
        kinds: &[StmtKind::Deallocate],
        parse: utility::deallocate_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "DECLARE",
        second: None,
        kind: StmtKind::DeclareCursor,
        kinds: &[StmtKind::DeclareCursor],
        parse: utility::declare_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "FETCH",
        second: None,
        kind: StmtKind::Fetch,
        kinds: &[StmtKind::Fetch],
        parse: utility::fetch_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "MOVE",
        second: None,
        kind: StmtKind::Fetch,
        kinds: &[StmtKind::Fetch],
        parse: utility::fetch_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CLOSE",
        second: None,
        kind: StmtKind::ClosePortal,
        kinds: &[StmtKind::ClosePortal],
        parse: utility::close_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "LISTEN",
        second: None,
        kind: StmtKind::Listen,
        kinds: &[StmtKind::Listen],
        parse: utility::listen_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "UNLISTEN",
        second: None,
        kind: StmtKind::Unlisten,
        kinds: &[StmtKind::Unlisten],
        parse: utility::unlisten_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "NOTIFY",
        second: None,
        kind: StmtKind::Notify,
        kinds: &[StmtKind::Notify],
        parse: utility::notify_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "DISCARD",
        second: None,
        kind: StmtKind::Discard,
        kinds: &[StmtKind::Discard],
        parse: utility::discard_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "REFRESH",
        second: None,
        kind: StmtKind::RefreshMaterializedView,
        kinds: &[StmtKind::RefreshMaterializedView],
        parse: utility::refresh_statement,
    }, // T14b (## m5-t14b)
    StmtEntry {
        first: "CHECKPOINT",
        second: None,
        kind: StmtKind::Checkpoint,
        kinds: &[StmtKind::Checkpoint],
        parse: unknown_stmt,
    }, // T14b: outside R-M5-10's list (the fail-closed stub)
];
