//! The typed AST over [`SyntaxNode`] (M5 Task 1a: the trait, the file and the statement layer;
//! Task 3 generates every node's struct and its `Option` accessors from the grammar).

use crate::{SyntaxKind, SyntaxNode};

/// A typed view of one node kind.
pub trait AstNode {
    /// `Some` when `n` is this node's kind.
    fn cast(n: SyntaxNode) -> Option<Self>
    where
        Self: Sized;
    /// The underlying node.
    fn syntax(&self) -> &SyntaxNode;
}

macro_rules! ast_nodes {
    ($($(#[$doc:meta])* $name:ident => $kind:ident,)*) => {$(
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(SyntaxNode);

        impl AstNode for $name {
            fn cast(n: SyntaxNode) -> Option<Self> {
                (n.kind() == SyntaxKind::$kind).then_some($name(n))
            }
            fn syntax(&self) -> &SyntaxNode {
                &self.0
            }
        }
    )*};
}

ast_nodes! {
    /// The root of a document parse.
    SourceFile => SOURCE_FILE,
    SelectStmt => SELECT_STMT,
    ValuesStmt => VALUES_STMT,
    TableStmt => TABLE_STMT,
    InsertStmt => INSERT_STMT,
    UpdateStmt => UPDATE_STMT,
    DeleteStmt => DELETE_STMT,
    MergeStmt => MERGE_STMT,
    CreateTableStmt => CREATE_TABLE_STMT,
    CreateViewStmt => CREATE_VIEW_STMT,
    CreateIndexStmt => CREATE_INDEX_STMT,
    CreateSchemaStmt => CREATE_SCHEMA_STMT,
    CreateFunctionStmt => CREATE_FUNCTION_STMT,
    CreateProcedureStmt => CREATE_PROCEDURE_STMT,
    CreateTriggerStmt => CREATE_TRIGGER_STMT,
    AlterTableStmt => ALTER_TABLE_STMT,
    DropStmt => DROP_STMT,
    TruncateStmt => TRUNCATE_STMT,
    BeginStmt => BEGIN_STMT,
    CommitStmt => COMMIT_STMT,
    RollbackStmt => ROLLBACK_STMT,
    SavepointStmt => SAVEPOINT_STMT,
    ReleaseStmt => RELEASE_STMT,
    SetStmt => SET_STMT,
    ShowStmt => SHOW_STMT,
    ExplainStmt => EXPLAIN_STMT,
    GrantStmt => GRANT_STMT,
    RevokeStmt => REVOKE_STMT,
    /// Tolerant mode's statement for an unknown or unsupported head (Strict rejects it).
    UnknownStmt => UNKNOWN_STMT,
}

impl SourceFile {
    /// The file's statements, in order.
    pub fn statements(&self) -> impl Iterator<Item = Stmt> + '_ {
        self.0.children().filter_map(Stmt::cast)
    }
}

/// One statement of the shared grammar (`core.ungram`'s `Stmt`). The dialect statements of
/// Tasks 13-17 join it as named exceptions (Task 3 regenerates it); until a kind has a variant,
/// [`Stmt::cast`] answers `None` for it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Stmt {
    Select(SelectStmt),
    Values(ValuesStmt),
    Table(TableStmt),
    Insert(InsertStmt),
    Update(UpdateStmt),
    Delete(DeleteStmt),
    Merge(MergeStmt),
    CreateTable(CreateTableStmt),
    CreateView(CreateViewStmt),
    CreateIndex(CreateIndexStmt),
    CreateSchema(CreateSchemaStmt),
    CreateFunction(CreateFunctionStmt),
    CreateProcedure(CreateProcedureStmt),
    CreateTrigger(CreateTriggerStmt),
    AlterTable(AlterTableStmt),
    Drop(DropStmt),
    Truncate(TruncateStmt),
    Begin(BeginStmt),
    Commit(CommitStmt),
    Rollback(RollbackStmt),
    Savepoint(SavepointStmt),
    Release(ReleaseStmt),
    Set(SetStmt),
    Show(ShowStmt),
    Explain(ExplainStmt),
    Grant(GrantStmt),
    Revoke(RevokeStmt),
    Unknown(UnknownStmt),
}

impl AstNode for Stmt {
    fn cast(n: SyntaxNode) -> Option<Self> {
        use SyntaxKind as K;
        Some(match n.kind() {
            K::SELECT_STMT => Stmt::Select(SelectStmt(n)),
            K::VALUES_STMT => Stmt::Values(ValuesStmt(n)),
            K::TABLE_STMT => Stmt::Table(TableStmt(n)),
            K::INSERT_STMT => Stmt::Insert(InsertStmt(n)),
            K::UPDATE_STMT => Stmt::Update(UpdateStmt(n)),
            K::DELETE_STMT => Stmt::Delete(DeleteStmt(n)),
            K::MERGE_STMT => Stmt::Merge(MergeStmt(n)),
            K::CREATE_TABLE_STMT => Stmt::CreateTable(CreateTableStmt(n)),
            K::CREATE_VIEW_STMT => Stmt::CreateView(CreateViewStmt(n)),
            K::CREATE_INDEX_STMT => Stmt::CreateIndex(CreateIndexStmt(n)),
            K::CREATE_SCHEMA_STMT => Stmt::CreateSchema(CreateSchemaStmt(n)),
            K::CREATE_FUNCTION_STMT => Stmt::CreateFunction(CreateFunctionStmt(n)),
            K::CREATE_PROCEDURE_STMT => Stmt::CreateProcedure(CreateProcedureStmt(n)),
            K::CREATE_TRIGGER_STMT => Stmt::CreateTrigger(CreateTriggerStmt(n)),
            K::ALTER_TABLE_STMT => Stmt::AlterTable(AlterTableStmt(n)),
            K::DROP_STMT => Stmt::Drop(DropStmt(n)),
            K::TRUNCATE_STMT => Stmt::Truncate(TruncateStmt(n)),
            K::BEGIN_STMT => Stmt::Begin(BeginStmt(n)),
            K::COMMIT_STMT => Stmt::Commit(CommitStmt(n)),
            K::ROLLBACK_STMT => Stmt::Rollback(RollbackStmt(n)),
            K::SAVEPOINT_STMT => Stmt::Savepoint(SavepointStmt(n)),
            K::RELEASE_STMT => Stmt::Release(ReleaseStmt(n)),
            K::SET_STMT => Stmt::Set(SetStmt(n)),
            K::SHOW_STMT => Stmt::Show(ShowStmt(n)),
            K::EXPLAIN_STMT => Stmt::Explain(ExplainStmt(n)),
            K::GRANT_STMT => Stmt::Grant(GrantStmt(n)),
            K::REVOKE_STMT => Stmt::Revoke(RevokeStmt(n)),
            K::UNKNOWN_STMT => Stmt::Unknown(UnknownStmt(n)),
            _ => return None,
        })
    }

    fn syntax(&self) -> &SyntaxNode {
        match self {
            Stmt::Select(s) => s.syntax(),
            Stmt::Values(s) => s.syntax(),
            Stmt::Table(s) => s.syntax(),
            Stmt::Insert(s) => s.syntax(),
            Stmt::Update(s) => s.syntax(),
            Stmt::Delete(s) => s.syntax(),
            Stmt::Merge(s) => s.syntax(),
            Stmt::CreateTable(s) => s.syntax(),
            Stmt::CreateView(s) => s.syntax(),
            Stmt::CreateIndex(s) => s.syntax(),
            Stmt::CreateSchema(s) => s.syntax(),
            Stmt::CreateFunction(s) => s.syntax(),
            Stmt::CreateProcedure(s) => s.syntax(),
            Stmt::CreateTrigger(s) => s.syntax(),
            Stmt::AlterTable(s) => s.syntax(),
            Stmt::Drop(s) => s.syntax(),
            Stmt::Truncate(s) => s.syntax(),
            Stmt::Begin(s) => s.syntax(),
            Stmt::Commit(s) => s.syntax(),
            Stmt::Rollback(s) => s.syntax(),
            Stmt::Savepoint(s) => s.syntax(),
            Stmt::Release(s) => s.syntax(),
            Stmt::Set(s) => s.syntax(),
            Stmt::Show(s) => s.syntax(),
            Stmt::Explain(s) => s.syntax(),
            Stmt::Grant(s) => s.syntax(),
            Stmt::Revoke(s) => s.syntax(),
            Stmt::Unknown(s) => s.syntax(),
        }
    }
}
