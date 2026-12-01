//! The SQLite statement dispatch table (Task 1a rows; each grammar task replaces only its
//! own rows' `parse`, named in its task: T17).

use sql_syntax::StmtKind;

use super::{StmtEntry, unknown_stmt};

pub(crate) static STMT_TABLE: [StmtEntry; 30] = [
    StmtEntry {
        first: "SELECT",
        second: None,
        kind: StmtKind::Select,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "WITH",
        second: None,
        kind: StmtKind::Select,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "VALUES",
        second: None,
        kind: StmtKind::Values,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "INSERT",
        second: None,
        kind: StmtKind::Insert,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "REPLACE",
        second: None,
        kind: StmtKind::Replace,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "UPDATE",
        second: None,
        kind: StmtKind::Update,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "DELETE",
        second: None,
        kind: StmtKind::Delete,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TABLE"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TEMP"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TEMPORARY"),
        kind: StmtKind::CreateTable,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("VIRTUAL"),
        kind: StmtKind::CreateVirtualTable,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "PRAGMA",
        second: None,
        kind: StmtKind::Pragma,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "ATTACH",
        second: None,
        kind: StmtKind::Attach,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "DETACH",
        second: None,
        kind: StmtKind::Detach,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "VACUUM",
        second: None,
        kind: StmtKind::Vacuum,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "REINDEX",
        second: None,
        kind: StmtKind::Reindex,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "END",
        second: None,
        kind: StmtKind::Commit,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        parse: unknown_stmt,
    }, // T17
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        parse: unknown_stmt,
    }, // T17
];
