//! The completion context (SQL-COMPL-01; Task 33a fills it, Task 33b consumes it): the
//! syntactic role at the caret, the clause, the qualifier path, the replace range and the scope.

use sql_resolve::{LevelId, NamePart};
use sql_text::TextRange;

/// What the caret position expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Role {
    Keyword,
    Relation,
    Column,
    Function,
    Alias,
    Unknown,
}

/// The clause the caret is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Clause {
    Select,
    From,
    Join,
    On,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Set,
    Values,
    Other,
}

/// Where completion stands (Task 33a fills every field).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionContext {
    pub role: Role,
    pub clause: Clause,
    /// The written qualifier before the caret (`s.` / `t.`), outermost first.
    pub qualifier: Vec<NamePart>,
    pub replace_range: TextRange,
    /// The query block the caret is in.
    pub scope: Option<LevelId>,
}
