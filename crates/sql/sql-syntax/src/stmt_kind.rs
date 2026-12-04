//! `StmtKind`: every statement head M5's grammars parse, listed up front (R-M5-10's PG list and
//! Tasks 15-17's MySQL/MariaDB and SQLite scopes). Shared with `sql-safety`'s
//! `data/<dialect>/own_kinds.toml` (Task 23); an extra kind later is a named exception.

use crate::SyntaxKind;

macro_rules! stmt_kinds {
    ($($(#[$doc:meta])* $kind:ident => $node:ident,)*) => {
        /// A statement's kind, as the own parser recognised its head.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[non_exhaustive]
        pub enum StmtKind {
            $($(#[$doc])* $kind,)*
        }

        impl StmtKind {
            /// Every kind, `Unknown` last.
            pub const ALL: &'static [StmtKind] = &[$(StmtKind::$kind,)*];

            /// The node kind of a statement of this kind.
            pub fn node_kind(self) -> SyntaxKind {
                match self {
                    $(StmtKind::$kind => SyntaxKind::$node,)*
                }
            }

            /// The kind's name as `own_kinds.toml` and the differential reports spell it.
            pub fn name(self) -> &'static str {
                match self {
                    $(StmtKind::$kind => stringify!($kind),)*
                }
            }
        }
    };
}

stmt_kinds! {
    // Queries.
    /// `SELECT`, `WITH … SELECT`, set operations (PG `SelectStmt`).
    Select => SELECT_STMT,
    /// `VALUES …` on its own.
    Values => VALUES_STMT,
    /// `TABLE t`.
    Table => TABLE_STMT,
    // DML.
    Insert => INSERT_STMT,
    /// MySQL/MariaDB and SQLite `REPLACE [INTO]` (an `INSERT_STMT` node with `REPLACE`).
    Replace => INSERT_STMT,
    Update => UPDATE_STMT,
    Delete => DELETE_STMT,
    Merge => MERGE_STMT,
    // DDL.
    CreateTable => CREATE_TABLE_STMT,
    /// `CREATE TABLE … AS query` (PG `CreateTableAsStmt`).
    CreateTableAs => CREATE_TABLE_STMT,
    CreateView => CREATE_VIEW_STMT,
    CreateMaterializedView => CREATE_VIEW_STMT,
    CreateIndex => CREATE_INDEX_STMT,
    /// `CREATE SCHEMA`; MySQL `CREATE DATABASE|SCHEMA`.
    CreateSchema => CREATE_SCHEMA_STMT,
    CreateSequence => CREATE_SEQUENCE_STMT,
    AlterSequence => ALTER_SEQUENCE_STMT,
    /// PG `CREATE TYPE … AS ENUM` (`CreateEnumStmt`).
    CreateEnumType => CREATE_TYPE_STMT,
    /// PG `CREATE TYPE … AS (…)` (`CompositeTypeStmt`).
    CreateCompositeType => CREATE_TYPE_STMT,
    CreateDomain => CREATE_DOMAIN_STMT,
    CreateFunction => CREATE_FUNCTION_STMT,
    CreateProcedure => CREATE_PROCEDURE_STMT,
    CreateTrigger => CREATE_TRIGGER_STMT,
    /// MySQL/MariaDB `CREATE EVENT`.
    CreateEvent => CREATE_EVENT_STMT,
    CreateExtension => CREATE_EXTENSION_STMT,
    CreatePolicy => CREATE_POLICY_STMT,
    /// SQLite `CREATE VIRTUAL TABLE`.
    CreateVirtualTable => CREATE_VIRTUAL_TABLE_STMT,
    CreateUser => CREATE_USER_STMT,
    CreateRole => CREATE_ROLE_STMT,
    AlterTable => ALTER_TABLE_STMT,
    /// Every other `ALTER` head (view, index, schema, database, function, …).
    AlterOther => ALTER_STMT,
    /// PG `ALTER … RENAME` (`RenameStmt`); MySQL `RENAME TABLE|USER`.
    Rename => RENAME_STMT,
    Drop => DROP_STMT,
    /// ## m5-t26 (R-M5-92): PG `DROP OWNED BY role, …` (`DropOwnedStmt`).
    DropOwned => DROP_OWNED_STMT,
    Truncate => TRUNCATE_STMT,
    Comment => COMMENT_STMT,
    Grant => GRANT_STMT,
    /// PG `GRANT role TO …` (`GrantRoleStmt`).
    GrantRole => GRANT_STMT,
    Revoke => REVOKE_STMT,
    // Session and transactions.
    Set => SET_STMT,
    Reset => RESET_STMT,
    Show => SHOW_STMT,
    /// MySQL/MariaDB `USE db`.
    Use => USE_STMT,
    /// `BEGIN`, `START TRANSACTION`.
    Begin => BEGIN_STMT,
    /// `COMMIT`, `END`.
    Commit => COMMIT_STMT,
    Rollback => ROLLBACK_STMT,
    Savepoint => SAVEPOINT_STMT,
    Release => RELEASE_STMT,
    /// MySQL `XA …`.
    Xa => XA_STMT,
    // Utility.
    Explain => EXPLAIN_STMT,
    /// MySQL `DESCRIBE|DESC t` (a table, not a statement).
    Describe => EXPLAIN_STMT,
    Copy => COPY_STMT,
    /// MySQL/MariaDB `LOAD DATA`.
    LoadData => LOAD_DATA_STMT,
    Call => CALL_STMT,
    Do => DO_STMT,
    Lock => LOCK_STMT,
    /// MySQL `UNLOCK TABLES`.
    Unlock => UNLOCK_STMT,
    /// PG `VACUUM`; SQLite `VACUUM [INTO]`.
    Vacuum => VACUUM_STMT,
    Analyze => ANALYZE_STMT,
    Reindex => REINDEX_STMT,
    /// SQLite `PRAGMA` (read and assignment forms).
    Pragma => PRAGMA_STMT,
    Attach => ATTACH_STMT,
    Detach => DETACH_STMT,
    Prepare => PREPARE_STMT,
    Execute => EXECUTE_STMT,
    Deallocate => DEALLOCATE_STMT,
    DeclareCursor => DECLARE_CURSOR_STMT,
    Fetch => FETCH_STMT,
    /// PG `CLOSE cursor` (`ClosePortalStmt`).
    ClosePortal => CLOSE_STMT,
    Listen => LISTEN_STMT,
    Unlisten => UNLISTEN_STMT,
    Notify => NOTIFY_STMT,
    Discard => DISCARD_STMT,
    RefreshMaterializedView => REFRESH_MATVIEW_STMT,
    /// MySQL `HANDLER`.
    Handler => HANDLER_STMT,
    /// MySQL/MariaDB admin heads parsed for their kind only: `KILL`, `FLUSH`, `PURGE`,
    /// `INSTALL`, `UNINSTALL` (Task 16).
    Admin => ADMIN_STMT,
    /// PG `CHECKPOINT`.
    Checkpoint => CHECKPOINT_STMT,
    /// MySQL/MariaDB compound `BEGIN … END`, MariaDB `BEGIN NOT ATOMIC` (procedural code).
    Compound => COMPOUND_STMT,
    /// Not recognised, or not yet supported: an `UNKNOWN_STMT` node (Strict rejects it).
    Unknown => UNKNOWN_STMT,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_names_a_statement_node() {
        for k in StmtKind::ALL {
            let n = k.node_kind();
            assert!(!n.is_token(), "{k:?}");
            assert!(format!("{n:?}").ends_with("_STMT"), "{k:?} -> {n:?}");
        }
        assert_eq!(StmtKind::ALL.last(), Some(&StmtKind::Unknown));
        assert_eq!(StmtKind::Unknown.node_kind(), SyntaxKind::UNKNOWN_STMT);
    }
}
