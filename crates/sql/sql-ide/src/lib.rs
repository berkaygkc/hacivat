//! IDE features over `sql-sema` (SQL-COMPL-01..05, hover, diagnostics aggregation, syntax roles,
//! folding); byte offsets in and out, no `lsp-types`. Machine text only: every message is a
//! [`Msg`] `(code, args)` the app renders with Fluent (spec §3.4).
//!
//! Owners: completion (Tasks 33a, 33b, 34), [`hover`] and [`diagnostics`] (Task 35),
//! [`syntax_roles`] and [`folding`] (Task 24).
//!
//! **Fail closed until then (F31):** [`completions`] answers an empty, complete list;
//! [`hover`] answers `None`; [`diagnostics`] answers nothing; [`syntax_roles`] and
//! [`folding_ranges`] answer nothing (the lexical L1 highlight and M3's folds stay).

use std::sync::Arc;

use smallvec::SmallVec;
use sql_syntax::DiagArg;

pub mod completion;
pub mod diagnostics;
pub mod folding;
pub mod hover;
pub mod syntax_roles;

pub use completion::{
    CompletionConfig, CompletionContext, CompletionItem, CompletionList, InsertText, ItemKind,
    MatchTier, Trigger, ValidFor, completions,
};
pub use diagnostics::diagnostics;
pub use folding::{FoldCandidate, FoldCandidateKind, folding_ranges};
pub use hover::{HoverInfo, hover};
pub use syntax_roles::{SyntaxRole, syntax_roles};

/// A machine message: a code (`compl.detail.column`, …) and its arguments.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Msg {
    pub code: Arc<str>,
    pub args: SmallVec<[DiagArg; 2]>,
}
