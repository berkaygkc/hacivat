//! Completion (SQL-COMPL-01..05): context (Task 33a), keywords and providers (Task 33a),
//! aliases and verified insertion (Task 33b), JOIN/ON, ranking and the function catalog
//! (Task 34). Each submodule is its task's file.
//!
//! **Stub (Task 1a):** [`completions`] answers an empty list with `is_incomplete = false`.

use std::sync::Arc;

use sql_sema::{Analysis, Cancelled, FileId};
use sql_text::{TextRange, TextSize};

use crate::Msg;

pub mod alias;
pub mod context;
pub mod functions;
pub mod insert;
pub mod joins;
pub mod keywords;
pub mod providers;
pub mod rank;

pub use context::CompletionContext;

/// What opened the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    /// The explicit invoke command.
    Invoked,
    /// Typing an identifier character.
    Typing,
    /// A trigger character (`.`, space after a relation keyword, …).
    Character(char),
}

/// The settings completion reads (D-071, Task 1c's `[completion]` keys).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompletionConfig {
    /// Offer relations right after a relation keyword (`FROM `, `JOIN `).
    pub after_relation_keyword: bool,
    /// The most items returned (the rest makes the list incomplete).
    pub max_items: usize,
}

impl Default for CompletionConfig {
    fn default() -> Self {
        CompletionConfig {
            after_relation_keyword: true,
            max_items: 200,
        }
    }
}

/// What an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ItemKind {
    Keyword,
    Schema,
    Database,
    Table,
    View,
    Column,
    Alias,
    Cte,
    Function,
    Procedure,
    Type,
    Join,
    Parameter,
    Variable,
}

/// How an item matched the typed prefix (UI-EDIT-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchTier {
    Exact,
    Prefix,
    CaseInsensitivePrefix,
    WordBoundary,
    Fuzzy,
}

/// The text an accepted item inserts, and where the caret lands (an offset into `text`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InsertText {
    pub text: Arc<str>,
    pub caret: Option<TextSize>,
}

/// Which further typing keeps a result valid without a new request (UI-EDIT-16 step 6).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ValidFor {
    /// Identifier characters extending the prefix.
    IdentifierPrefix,
    /// Nothing: any edit re-requests.
    Nothing,
}

/// One completion item.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompletionItem {
    pub label: Arc<str>,
    pub kind: ItemKind,
    pub detail: Option<Msg>,
    pub insert: InsertText,
    pub sort_score: i32,
    pub tier: MatchTier,
    pub preselect: bool,
    pub filter_key: Arc<str>,
}

/// A completion answer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompletionList {
    pub items: Vec<CompletionItem>,
    pub replace_range: TextRange,
    pub valid_for: ValidFor,
    pub is_incomplete: bool,
}

/// The completion items at `at` in `file`.
pub fn completions(
    a: &Analysis,
    file: FileId,
    at: TextSize,
    trigger: Trigger,
    cfg: &CompletionConfig,
) -> Result<CompletionList, Cancelled> {
    let _ = (a, file, trigger, cfg);
    Ok(CompletionList {
        items: Vec::new(),
        replace_range: TextRange::empty(at),
        valid_for: ValidFor::Nothing,
        is_incomplete: false,
    })
}
