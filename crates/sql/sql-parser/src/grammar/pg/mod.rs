//! The PostgreSQL (and PG-wire) statement dispatch table (Task 1a rows; each grammar task replaces only its
//! own rows' `parse`, named in its task: T13, T14a, T14b).

use sql_syntax::StmtKind;

use super::{StmtEntry, unknown_stmt};

// ## m5-t14a: the PostgreSQL DML grammar (INSERT, UPDATE, DELETE, MERGE).
pub(crate) mod dml;
// ## m5-t13: the PostgreSQL query grammar (queries, expressions, type names, name positions).
pub(crate) mod expr;
pub(crate) mod names;
pub(crate) mod select;
pub(crate) mod types;

pub(crate) static STMT_TABLE: [StmtEntry; 72] = [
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
        parse: unknown_stmt,
    }, // T14b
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
        parse: unknown_stmt,
    }, // T14b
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
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("UNLOGGED"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateSequence,
        ],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: unknown_stmt,
    }, // T14b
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
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("RECURSIVE"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("MATERIALIZED"),
        kind: StmtKind::CreateMaterializedView,
        kinds: &[StmtKind::CreateMaterializedView],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("SCHEMA"),
        kind: StmtKind::CreateSchema,
        kinds: &[StmtKind::CreateSchema],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("SEQUENCE"),
        kind: StmtKind::CreateSequence,
        kinds: &[StmtKind::CreateSequence],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("TYPE"),
        kind: StmtKind::CreateEnumType,
        kinds: &[StmtKind::CreateEnumType, StmtKind::CreateCompositeType],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("DOMAIN"),
        kind: StmtKind::CreateDomain,
        kinds: &[StmtKind::CreateDomain],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("FUNCTION"),
        kind: StmtKind::CreateFunction,
        kinds: &[StmtKind::CreateFunction],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("PROCEDURE"),
        kind: StmtKind::CreateProcedure,
        kinds: &[StmtKind::CreateProcedure],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        kinds: &[StmtKind::CreateTrigger],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("CONSTRAINT"),
        kind: StmtKind::CreateTrigger,
        kinds: &[StmtKind::CreateTrigger],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("EXTENSION"),
        kind: StmtKind::CreateExtension,
        kinds: &[StmtKind::CreateExtension],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("POLICY"),
        kind: StmtKind::CreatePolicy,
        kinds: &[StmtKind::CreatePolicy],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("ROLE"),
        kind: StmtKind::CreateRole,
        kinds: &[StmtKind::CreateRole],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("USER"),
        kind: StmtKind::CreateUser,
        kinds: &[StmtKind::CreateUser],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        kinds: &[StmtKind::AlterTable, StmtKind::Rename],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ALTER",
        second: Some("SEQUENCE"),
        kind: StmtKind::AlterSequence,
        kinds: &[StmtKind::AlterSequence, StmtKind::Rename],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ALTER",
        second: None,
        kind: StmtKind::AlterOther,
        kinds: &[StmtKind::AlterOther, StmtKind::AlterTable, StmtKind::Rename],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        kinds: &[StmtKind::Drop],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "TRUNCATE",
        second: None,
        kind: StmtKind::Truncate,
        kinds: &[StmtKind::Truncate],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "COMMENT",
        second: None,
        kind: StmtKind::Comment,
        kinds: &[StmtKind::Comment],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "GRANT",
        second: None,
        kind: StmtKind::Grant,
        kinds: &[StmtKind::Grant, StmtKind::GrantRole],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "REVOKE",
        second: None,
        kind: StmtKind::Revoke,
        kinds: &[StmtKind::Revoke],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "SET",
        second: None,
        kind: StmtKind::Set,
        kinds: &[StmtKind::Set],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "RESET",
        second: None,
        kind: StmtKind::Reset,
        kinds: &[StmtKind::Reset],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "SHOW",
        second: None,
        kind: StmtKind::Show,
        kinds: &[StmtKind::Show],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "START",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "END",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        kinds: &[StmtKind::Rollback],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ABORT",
        second: None,
        kind: StmtKind::Rollback,
        kinds: &[StmtKind::Rollback],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        kinds: &[StmtKind::Savepoint],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        kinds: &[StmtKind::Release],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        kinds: &[StmtKind::Explain],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "COPY",
        second: None,
        kind: StmtKind::Copy,
        kinds: &[StmtKind::Copy],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CALL",
        second: None,
        kind: StmtKind::Call,
        kinds: &[StmtKind::Call],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DO",
        second: None,
        kind: StmtKind::Do,
        kinds: &[StmtKind::Do],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "LOCK",
        second: None,
        kind: StmtKind::Lock,
        kinds: &[StmtKind::Lock],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "VACUUM",
        second: None,
        kind: StmtKind::Vacuum,
        kinds: &[StmtKind::Vacuum],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        kinds: &[StmtKind::Analyze],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ANALYSE",
        second: None,
        kind: StmtKind::Analyze,
        kinds: &[StmtKind::Analyze],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "REINDEX",
        second: None,
        kind: StmtKind::Reindex,
        kinds: &[StmtKind::Reindex],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "PREPARE",
        second: None,
        kind: StmtKind::Prepare,
        kinds: &[StmtKind::Prepare],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "EXECUTE",
        second: None,
        kind: StmtKind::Execute,
        kinds: &[StmtKind::Execute],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DEALLOCATE",
        second: None,
        kind: StmtKind::Deallocate,
        kinds: &[StmtKind::Deallocate],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DECLARE",
        second: None,
        kind: StmtKind::DeclareCursor,
        kinds: &[StmtKind::DeclareCursor],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "FETCH",
        second: None,
        kind: StmtKind::Fetch,
        kinds: &[StmtKind::Fetch],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "MOVE",
        second: None,
        kind: StmtKind::Fetch,
        kinds: &[StmtKind::Fetch],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CLOSE",
        second: None,
        kind: StmtKind::ClosePortal,
        kinds: &[StmtKind::ClosePortal],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "LISTEN",
        second: None,
        kind: StmtKind::Listen,
        kinds: &[StmtKind::Listen],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "UNLISTEN",
        second: None,
        kind: StmtKind::Unlisten,
        kinds: &[StmtKind::Unlisten],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "NOTIFY",
        second: None,
        kind: StmtKind::Notify,
        kinds: &[StmtKind::Notify],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DISCARD",
        second: None,
        kind: StmtKind::Discard,
        kinds: &[StmtKind::Discard],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "REFRESH",
        second: None,
        kind: StmtKind::RefreshMaterializedView,
        kinds: &[StmtKind::RefreshMaterializedView],
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CHECKPOINT",
        second: None,
        kind: StmtKind::Checkpoint,
        kinds: &[StmtKind::Checkpoint],
        parse: unknown_stmt,
    }, // T14b
];
