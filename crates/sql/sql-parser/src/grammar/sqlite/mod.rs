//! The SQLite statement dispatch table (Task 1a rows; each grammar task replaces only its
//! own rows' `parse`, named in its task: T17).

use sql_syntax::StmtKind;

use super::{StmtEntry, unknown_stmt};

pub(crate) static STMT_TABLE: [StmtEntry; 30] = [
    StmtEntry {
        first: "SELECT",
        second: None,
        kind: StmtKind::Select,
        kinds: &[StmtKind::Select],
        parse: super::core::select_statement,
    }, // T17 (## m5-t04b: the core grammar until T17)
    StmtEntry {
        first: "WITH",
        second: None,
        kind: StmtKind::Select,
        kinds: &[
            StmtKind::Select,
            StmtKind::Insert,
            StmtKind::Replace,
            StmtKind::Update,
            StmtKind::Delete,
        ],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "VALUES",
        second: None,
        kind: StmtKind::Values,
        kinds: &[StmtKind::Values],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "INSERT",
        second: None,
        kind: StmtKind::Insert,
        kinds: &[StmtKind::Insert],
        parse: super::core::insert_statement,
    }, // T17 (## m5-t04b: the core grammar until T17)
    StmtEntry {
        first: "REPLACE",
        second: None,
        kind: StmtKind::Replace,
        kinds: &[StmtKind::Replace],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "UPDATE",
        second: None,
        kind: StmtKind::Update,
        kinds: &[StmtKind::Update],
        parse: super::core::update_statement,
    }, // T17 (## m5-t04b: the core grammar until T17)
    StmtEntry {
        first: "DELETE",
        second: None,
        kind: StmtKind::Delete,
        kinds: &[StmtKind::Delete],
        parse: super::core::delete_statement,
    }, // T17 (## m5-t04b: the core grammar until T17)
    StmtEntry {
        first: "CREATE",
        second: Some("TABLE"),
        kind: StmtKind::CreateTable,
        kinds: &[StmtKind::CreateTable, StmtKind::CreateTableAs],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TEMP"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateView,
            StmtKind::CreateTrigger,
        ],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TEMPORARY"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateView,
            StmtKind::CreateTrigger,
        ],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        kinds: &[StmtKind::CreateTrigger],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("VIRTUAL"),
        kind: StmtKind::CreateVirtualTable,
        kinds: &[StmtKind::CreateVirtualTable],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        kinds: &[StmtKind::AlterTable],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        kinds: &[StmtKind::Drop],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "PRAGMA",
        second: None,
        kind: StmtKind::Pragma,
        kinds: &[StmtKind::Pragma],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "ATTACH",
        second: None,
        kind: StmtKind::Attach,
        kinds: &[StmtKind::Attach],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "DETACH",
        second: None,
        kind: StmtKind::Detach,
        kinds: &[StmtKind::Detach],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "VACUUM",
        second: None,
        kind: StmtKind::Vacuum,
        kinds: &[StmtKind::Vacuum],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "REINDEX",
        second: None,
        kind: StmtKind::Reindex,
        kinds: &[StmtKind::Reindex],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        kinds: &[StmtKind::Analyze],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "END",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        kinds: &[StmtKind::Rollback],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        kinds: &[StmtKind::Savepoint],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        kinds: &[StmtKind::Release],
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        kinds: &[StmtKind::Explain],
        parse: unknown_stmt,
    }, // T17
];
