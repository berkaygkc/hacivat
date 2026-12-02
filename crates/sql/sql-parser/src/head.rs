//! Statement heads for M7's source edits (P-3): `CREATE [OR REPLACE] VIEW/FUNCTION/PROCEDURE/
//! TRIGGER` read without the body. PG rows: Task 14b; MySQL/MariaDB: Task 16; SQLite: Task 17.
//!
//! **Stub (Task 1a):** `None` for the dialects whose rows have not landed, so M7 keeps its
//! token-head scanner for them (fail closed). ## m5-t17: SQLite's rows
//! (`grammar::sqlite::head`). ## m5-t14b: PostgreSQL's (`grammar::pg::head`). ## m5-t16:
//! MySQL's and MariaDB's (`grammar::mysql::head`).

use sql_dialect::DialectCtx;
use sql_ident::QualifiedName;
use sql_syntax::StmtKind;
use sql_text::TextRange;

/// A routine parameter's mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamMode {
    In,
    Out,
    InOut,
    Variadic,
}

/// One parameter of a function or procedure head.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HeadArg {
    pub name: Option<sql_ident::Ident>,
    /// The type as written (verbatim source range).
    pub type_text: TextRange,
    pub mode: Option<ParamMode>,
}

/// The head of one `CREATE [OR REPLACE] VIEW|FUNCTION|PROCEDURE|TRIGGER` statement.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StmtHead {
    pub kind: StmtKind,
    pub or_replace: bool,
    pub name: QualifiedName,
    pub args: Vec<HeadArg>,
    /// The `RETURNS …` clause's range, when there is one.
    pub returns: Option<TextRange>,
    /// A trigger's `ON <table>`.
    pub trigger_table: Option<QualifiedName>,
}

/// The head of `text` when it is exactly one `CREATE [OR REPLACE] VIEW/FUNCTION/PROCEDURE/
/// TRIGGER`, else `None`. Callers hop to the parse pool first.
pub fn statement_head(text: &str, ctx: &DialectCtx) -> Option<StmtHead> {
    match ctx.id {
        // ## m5-t17
        sql_dialect::DialectId::Sqlite => crate::grammar::sqlite::head::statement_head(text, ctx),
        // ## m5-t14b
        sql_dialect::DialectId::Postgres | sql_dialect::DialectId::PgWire(_) => {
            crate::grammar::pg::head::statement_head(text, ctx)
        }
        // ## m5-t16
        sql_dialect::DialectId::MySql | sql_dialect::DialectId::MariaDb => {
            crate::grammar::mysql::head::statement_head(text, ctx)
        }
        _ => None,
    }
}
