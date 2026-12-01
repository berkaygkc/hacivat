//! L2 syntax roles from the own tree (UI-EDIT-10/11; Task 24).
//!
//! **Stub (Task 1a):** nothing; the lexical L1 highlight stays.

use sql_parser::Parse;
use sql_text::TextRange;

/// A role the tree knows and the lexer does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SyntaxRole {
    Table,
    Column,
    Alias,
    Function,
    Type,
    Parameter,
    KeywordAsIdentifier,
}

/// The roles of `p`'s tokens inside `range`.
pub fn syntax_roles(p: &Parse, range: TextRange) -> Vec<(TextRange, SyntaxRole)> {
    let _ = (p, range);
    Vec::new()
}
