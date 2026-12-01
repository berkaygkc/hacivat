//! The PostgreSQL (and PG-wire) statement dispatch table (Task 1a rows; each grammar task replaces only its
//! own rows' `parse`, named in its task: T13, T14a, T14b).

use sql_syntax::StmtKind;

use super::{StmtEntry, unknown_stmt};

pub(crate) static STMT_TABLE: [StmtEntry; 72] = [
    StmtEntry {
        first: "SELECT",
        second: None,
        kind: StmtKind::Select,
        parse: unknown_stmt,
    }, // T13
    StmtEntry {
        first: "WITH",
        second: None,
        kind: StmtKind::Select,
        parse: unknown_stmt,
    }, // T13
    StmtEntry {
        first: "VALUES",
        second: None,
        kind: StmtKind::Values,
        parse: unknown_stmt,
    }, // T13
    StmtEntry {
        first: "TABLE",
        second: None,
        kind: StmtKind::Table,
        parse: unknown_stmt,
    }, // T13
    StmtEntry {
        first: "(",
        second: None,
        kind: StmtKind::Select,
        parse: unknown_stmt,
    }, // T13
    StmtEntry {
        first: "INSERT",
        second: None,
        kind: StmtKind::Insert,
        parse: unknown_stmt,
    }, // T14a
    StmtEntry {
        first: "UPDATE",
        second: None,
        kind: StmtKind::Update,
        parse: unknown_stmt,
    }, // T14a
    StmtEntry {
        first: "DELETE",
        second: None,
        kind: StmtKind::Delete,
        parse: unknown_stmt,
    }, // T14a
    StmtEntry {
        first: "MERGE",
        second: None,
        kind: StmtKind::Merge,
        parse: unknown_stmt,
    }, // T14a
    StmtEntry {
        first: "CREATE",
        second: Some("TABLE"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("TEMP"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("TEMPORARY"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("UNLOGGED"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("OR"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("RECURSIVE"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("MATERIALIZED"),
        kind: StmtKind::CreateMaterializedView,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("SCHEMA"),
        kind: StmtKind::CreateSchema,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("SEQUENCE"),
        kind: StmtKind::CreateSequence,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("TYPE"),
        kind: StmtKind::CreateEnumType,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("DOMAIN"),
        kind: StmtKind::CreateDomain,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("FUNCTION"),
        kind: StmtKind::CreateFunction,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("PROCEDURE"),
        kind: StmtKind::CreateProcedure,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("CONSTRAINT"),
        kind: StmtKind::CreateTrigger,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("EXTENSION"),
        kind: StmtKind::CreateExtension,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("POLICY"),
        kind: StmtKind::CreatePolicy,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("ROLE"),
        kind: StmtKind::CreateRole,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CREATE",
        second: Some("USER"),
        kind: StmtKind::CreateUser,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ALTER",
        second: Some("SEQUENCE"),
        kind: StmtKind::AlterSequence,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ALTER",
        second: None,
        kind: StmtKind::AlterOther,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "TRUNCATE",
        second: None,
        kind: StmtKind::Truncate,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "COMMENT",
        second: None,
        kind: StmtKind::Comment,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "GRANT",
        second: None,
        kind: StmtKind::Grant,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "REVOKE",
        second: None,
        kind: StmtKind::Revoke,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "SET",
        second: None,
        kind: StmtKind::Set,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "RESET",
        second: None,
        kind: StmtKind::Reset,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "SHOW",
        second: None,
        kind: StmtKind::Show,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "START",
        second: None,
        kind: StmtKind::Begin,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "END",
        second: None,
        kind: StmtKind::Commit,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ABORT",
        second: None,
        kind: StmtKind::Rollback,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "COPY",
        second: None,
        kind: StmtKind::Copy,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CALL",
        second: None,
        kind: StmtKind::Call,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DO",
        second: None,
        kind: StmtKind::Do,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "LOCK",
        second: None,
        kind: StmtKind::Lock,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "VACUUM",
        second: None,
        kind: StmtKind::Vacuum,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "ANALYSE",
        second: None,
        kind: StmtKind::Analyze,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "REINDEX",
        second: None,
        kind: StmtKind::Reindex,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "PREPARE",
        second: None,
        kind: StmtKind::Prepare,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "EXECUTE",
        second: None,
        kind: StmtKind::Execute,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DEALLOCATE",
        second: None,
        kind: StmtKind::Deallocate,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DECLARE",
        second: None,
        kind: StmtKind::DeclareCursor,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "FETCH",
        second: None,
        kind: StmtKind::Fetch,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "MOVE",
        second: None,
        kind: StmtKind::Fetch,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CLOSE",
        second: None,
        kind: StmtKind::ClosePortal,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "LISTEN",
        second: None,
        kind: StmtKind::Listen,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "UNLISTEN",
        second: None,
        kind: StmtKind::Unlisten,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "NOTIFY",
        second: None,
        kind: StmtKind::Notify,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "DISCARD",
        second: None,
        kind: StmtKind::Discard,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "REFRESH",
        second: None,
        kind: StmtKind::RefreshMaterializedView,
        parse: unknown_stmt,
    }, // T14b
    StmtEntry {
        first: "CHECKPOINT",
        second: None,
        kind: StmtKind::Checkpoint,
        parse: unknown_stmt,
    }, // T14b
];
