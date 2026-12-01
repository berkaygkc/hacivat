//! The MySQL/MariaDB statement dispatch table (Task 1a rows; each grammar task replaces only its
//! own rows' `parse`, named in its task: T15, T16).

use sql_syntax::StmtKind;

use super::{StmtEntry, unknown_stmt};

pub(crate) static STMT_TABLE: [StmtEntry; 67] = [
    StmtEntry {
        first: "SELECT",
        second: None,
        kind: StmtKind::Select,
        kinds: &[StmtKind::Select],
        parse: super::core::select_statement,
    }, // T15 (## m5-t04b: the core grammar until T15)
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
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "VALUES",
        second: None,
        kind: StmtKind::Values,
        kinds: &[StmtKind::Values],
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "TABLE",
        second: None,
        kind: StmtKind::Table,
        kinds: &[StmtKind::Table],
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "(",
        second: None,
        kind: StmtKind::Select,
        kinds: &[StmtKind::Select],
        parse: super::core::select_statement,
    }, // T15 (## m5-t04b: the core grammar until T15)
    StmtEntry {
        first: "INSERT",
        second: None,
        kind: StmtKind::Insert,
        kinds: &[StmtKind::Insert],
        parse: super::core::insert_statement,
    }, // T15 (## m5-t04b: the core grammar until T15)
    StmtEntry {
        first: "REPLACE",
        second: None,
        kind: StmtKind::Replace,
        kinds: &[StmtKind::Replace],
        parse: unknown_stmt,
    }, // T15
    StmtEntry {
        first: "UPDATE",
        second: None,
        kind: StmtKind::Update,
        kinds: &[StmtKind::Update],
        parse: super::core::update_statement,
    }, // T15 (## m5-t04b: the core grammar until T15)
    StmtEntry {
        first: "DELETE",
        second: None,
        kind: StmtKind::Delete,
        kinds: &[StmtKind::Delete],
        parse: super::core::delete_statement,
    }, // T15 (## m5-t04b: the core grammar until T15)
    StmtEntry {
        first: "CREATE",
        second: Some("TABLE"),
        kind: StmtKind::CreateTable,
        kinds: &[StmtKind::CreateTable, StmtKind::CreateTableAs],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("TEMPORARY"),
        kind: StmtKind::CreateTable,
        kinds: &[StmtKind::CreateTable, StmtKind::CreateTableAs],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: unknown_stmt,
    }, // T16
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
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("ALGORITHM"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: unknown_stmt,
    }, // T16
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
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("SQL"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("FULLTEXT"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("SPATIAL"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("DATABASE"),
        kind: StmtKind::CreateSchema,
        kinds: &[StmtKind::CreateSchema],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("SCHEMA"),
        kind: StmtKind::CreateSchema,
        kinds: &[StmtKind::CreateSchema],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("FUNCTION"),
        kind: StmtKind::CreateFunction,
        kinds: &[StmtKind::CreateFunction],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("AGGREGATE"),
        kind: StmtKind::CreateFunction,
        kinds: &[StmtKind::CreateFunction],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("PROCEDURE"),
        kind: StmtKind::CreateProcedure,
        kinds: &[StmtKind::CreateProcedure],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        kinds: &[StmtKind::CreateTrigger],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("EVENT"),
        kind: StmtKind::CreateEvent,
        kinds: &[StmtKind::CreateEvent],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("SEQUENCE"),
        kind: StmtKind::CreateSequence,
        kinds: &[StmtKind::CreateSequence],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("USER"),
        kind: StmtKind::CreateUser,
        kinds: &[StmtKind::CreateUser],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CREATE",
        second: Some("ROLE"),
        kind: StmtKind::CreateRole,
        kinds: &[StmtKind::CreateRole],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        kinds: &[StmtKind::AlterTable],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ALTER",
        second: Some("SEQUENCE"),
        kind: StmtKind::AlterSequence,
        kinds: &[StmtKind::AlterSequence],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ALTER",
        second: None,
        kind: StmtKind::AlterOther,
        kinds: &[StmtKind::AlterOther],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "RENAME",
        second: None,
        kind: StmtKind::Rename,
        kinds: &[StmtKind::Rename],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        kinds: &[StmtKind::Drop],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "TRUNCATE",
        second: None,
        kind: StmtKind::Truncate,
        kinds: &[StmtKind::Truncate],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "GRANT",
        second: None,
        kind: StmtKind::Grant,
        kinds: &[StmtKind::Grant],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "REVOKE",
        second: None,
        kind: StmtKind::Revoke,
        kinds: &[StmtKind::Revoke],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "SET",
        second: None,
        kind: StmtKind::Set,
        kinds: &[StmtKind::Set],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "RESET",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "SHOW",
        second: None,
        kind: StmtKind::Show,
        kinds: &[StmtKind::Show],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "USE",
        second: None,
        kind: StmtKind::Use,
        kinds: &[StmtKind::Use],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin, StmtKind::Compound],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "START",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        kinds: &[StmtKind::Rollback],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        kinds: &[StmtKind::Savepoint],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        kinds: &[StmtKind::Release],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "XA",
        second: None,
        kind: StmtKind::Xa,
        kinds: &[StmtKind::Xa],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        kinds: &[StmtKind::Explain, StmtKind::Describe],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DESCRIBE",
        second: None,
        kind: StmtKind::Describe,
        kinds: &[StmtKind::Describe, StmtKind::Explain],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DESC",
        second: None,
        kind: StmtKind::Describe,
        kinds: &[StmtKind::Describe, StmtKind::Explain],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "LOCK",
        second: None,
        kind: StmtKind::Lock,
        kinds: &[StmtKind::Lock],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "UNLOCK",
        second: None,
        kind: StmtKind::Unlock,
        kinds: &[StmtKind::Unlock],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "HANDLER",
        second: None,
        kind: StmtKind::Handler,
        kinds: &[StmtKind::Handler],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "PREPARE",
        second: None,
        kind: StmtKind::Prepare,
        kinds: &[StmtKind::Prepare],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "EXECUTE",
        second: None,
        kind: StmtKind::Execute,
        kinds: &[StmtKind::Execute],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DEALLOCATE",
        second: None,
        kind: StmtKind::Deallocate,
        kinds: &[StmtKind::Deallocate],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "CALL",
        second: None,
        kind: StmtKind::Call,
        kinds: &[StmtKind::Call],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "DO",
        second: None,
        kind: StmtKind::Do,
        kinds: &[StmtKind::Do],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "LOAD",
        second: None,
        kind: StmtKind::LoadData,
        kinds: &[StmtKind::LoadData],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        kinds: &[StmtKind::Analyze],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "KILL",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "FLUSH",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "PURGE",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "INSTALL",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: unknown_stmt,
    }, // T16
    StmtEntry {
        first: "UNINSTALL",
        second: None,
        kind: StmtKind::Admin,
        kinds: &[StmtKind::Admin],
        parse: unknown_stmt,
    }, // T16
];
