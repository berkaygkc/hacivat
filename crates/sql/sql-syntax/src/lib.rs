//! SQL syntax trees (SQL-PARSE-02 data; M5 Task 1a seams, Task 3 bodies).
//!
//! - [`SyntaxKind`]: the token kinds (the lexer's kinds plus the parser's `IDENT` remap) and the
//!   node kinds of `crates/sql/sql-parser/grammar/core.ungram`, plus the dialect statement nodes
//!   declared ahead for Tasks 13-17. Hand-written by Task 1a; Task 3 generates the same names.
//! - [`SqlLanguage`] and the tree aliases [`SyntaxNode`], [`SyntaxToken`], [`SyntaxElement`]:
//!   lossless `rowan` trees, wrapped so no other crate names `rowan` for them.
//! - [`ast`]: the typed layer ([`ast::AstNode`], [`ast::SourceFile`], [`ast::Stmt`]); Task 3
//!   generates every node's accessors.
//! - [`StmtKind`]: every statement head M5 parses, shared with `sql-safety`'s `own_kinds.toml`.
//! - [`visit`]: the own-tree visitors of R-M5-32 (`Visit` with walk-through defaults,
//!   `VisitExhaustive` with none); Task 3 generates one method per node kind.
//! - [`diag`]: the machine diagnostic every SQL analysis reports: `(code, args)` and a range,
//!   never English (spec §3.4).
//!
//! Salsa-free, tokio-free, l10n-free (§5.1 rule 3).

pub mod ast;
pub mod diag;
mod kinds;
mod language;
mod stmt_kind;
pub mod visit;

pub use diag::{Diag, DiagArg, DiagSource, Fix, Severity};
pub use kinds::SyntaxKind;
pub use language::{
    GreenNode, NodeOrToken, SqlLanguage, SyntaxElement, SyntaxNode, SyntaxNodePtr, SyntaxToken,
};
pub use sql_text::{TextRange, TextSize};
pub use stmt_kind::StmtKind;
