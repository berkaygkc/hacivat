//! The MySQL/MariaDB statement dispatch table (Task 1a rows; each grammar task replaces only its
//! own rows' `parse`, named in its task: T15, T16).

use sql_syntax::StmtKind;

use super::{StmtEntry, unknown_stmt};

pub(crate) static STMT_TABLE: [StmtEntry; 67] = [
    StmtEntry {
        first: "SELECT",
        second: None,
        kind: StmtKind::Select,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "WITH",
        second: None,
        kind: StmtKind::Select,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "VALUES",
        second: None,
        kind: StmtKind::Values,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "TABLE",
        second: None,
        kind: StmtKind::Table,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "(",
        second: None,
        kind: StmtKind::Select,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "INSERT",
        second: None,
        kind: StmtKind::Insert,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "REPLACE",
        second: None,
        kind: StmtKind::Replace,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "UPDATE",
        second: None,
        kind: StmtKind::Update,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "DELETE",
        second: None,
        kind: StmtKind::Delete,
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "CREATE",
        second: Some("TABLE"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("TEMPORARY"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("OR"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("ALGORITHM"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("DEFINER"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("SQL"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("FULLTEXT"),
        kind: StmtKind::CreateIndex,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("SPATIAL"),
        kind: StmtKind::CreateIndex,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("DATABASE"),
        kind: StmtKind::CreateSchema,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("SCHEMA"),
        kind: StmtKind::CreateSchema,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("FUNCTION"),
        kind: StmtKind::CreateFunction,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("AGGREGATE"),
        kind: StmtKind::CreateFunction,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("PROCEDURE"),
        kind: StmtKind::CreateProcedure,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("EVENT"),
        kind: StmtKind::CreateEvent,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("SEQUENCE"),
        kind: StmtKind::CreateSequence,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("USER"),
        kind: StmtKind::CreateUser,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("ROLE"),
        kind: StmtKind::CreateRole,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ALTER",
        second: Some("SEQUENCE"),
        kind: StmtKind::AlterSequence,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ALTER",
        second: None,
        kind: StmtKind::AlterOther,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "RENAME",
        second: None,
        kind: StmtKind::Rename,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "TRUNCATE",
        second: None,
        kind: StmtKind::Truncate,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "GRANT",
        second: None,
        kind: StmtKind::Grant,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "REVOKE",
        second: None,
        kind: StmtKind::Revoke,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "SET",
        second: None,
        kind: StmtKind::Set,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "RESET",
        second: None,
        kind: StmtKind::Admin,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "SHOW",
        second: None,
        kind: StmtKind::Show,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "USE",
        second: None,
        kind: StmtKind::Use,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "START",
        second: None,
        kind: StmtKind::Begin,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "XA",
        second: None,
        kind: StmtKind::Xa,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DESCRIBE",
        second: None,
        kind: StmtKind::Describe,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DESC",
        second: None,
        kind: StmtKind::Describe,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "LOCK",
        second: None,
        kind: StmtKind::Lock,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "UNLOCK",
        second: None,
        kind: StmtKind::Unlock,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "HANDLER",
        second: None,
        kind: StmtKind::Handler,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "PREPARE",
        second: None,
        kind: StmtKind::Prepare,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "EXECUTE",
        second: None,
        kind: StmtKind::Execute,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DEALLOCATE",
        second: None,
        kind: StmtKind::Deallocate,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CALL",
        second: None,
        kind: StmtKind::Call,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DO",
        second: None,
        kind: StmtKind::Do,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "LOAD",
        second: None,
        kind: StmtKind::LoadData,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "KILL",
        second: None,
        kind: StmtKind::Admin,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "FLUSH",
        second: None,
        kind: StmtKind::Admin,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "PURGE",
        second: None,
        kind: StmtKind::Admin,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "INSTALL",
        second: None,
        kind: StmtKind::Admin,
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "UNINSTALL",
        second: None,
        kind: StmtKind::Admin,
        parse: unknown_stmt,
    }, // T16
];
