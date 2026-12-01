//! `SyntaxKind`'s predicates. The enum itself, its tables (`ALL`, `DECLARED_AHEAD`,
//! `CATEGORIES`), `from_raw`, `from_token`, `required_children` and `category_members` are
//! generated from the grammar (`generated/kinds.rs`, `cargo xtask gen-syntax`, M5 Task 3); the
//! names are Task 1a's (test `generated_kinds_equal_the_t1a_names`).

use crate::SyntaxKind;

impl SyntaxKind {
    /// Whether this is a token kind.
    pub fn is_token(self) -> bool {
        self <= Self::LAST_TOKEN
    }

    /// Whether this is a category kind: a typed enum's "any member" in the required-child
    /// metadata, never the kind of a node in a tree.
    pub fn is_category(self) -> bool {
        self >= Self::FIRST_CATEGORY
    }

    /// Whether this is a node kind (`ERROR` included): neither a token nor a category.
    pub fn is_node(self) -> bool {
        !self.is_token() && !self.is_category()
    }

    /// Whether this token is trivia (whitespace, newlines, comments; hints are trivia too and
    /// attach to their keyword, Task 15).
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            SyntaxKind::WHITESPACE
                | SyntaxKind::NEWLINE
                | SyntaxKind::LINE_COMMENT
                | SyntaxKind::BLOCK_COMMENT
                | SyntaxKind::HINT_COMMENT
        )
    }

    /// Whether a node of kind `kind` satisfies a required child of kind `self`: a category
    /// covers its typed enum's members (nested enums flattened), any other kind only itself.
    pub fn covers(self, kind: SyntaxKind) -> bool {
        if self.is_category() {
            self.category_members().contains(&kind)
        } else {
            self == kind
        }
    }
}

/// The node children every reading of `kind`'s rule requires (node kinds and categories), in
/// order, a kind repeated as often as it is required: a summary for display and diagnostics
/// ("a WHERE needs an expression"). Strict checks the full per-reading metadata, keywords and
/// order included, with [`crate::meets_requirements`]. See [`SyntaxKind::required_children`].
pub fn required_children(kind: SyntaxKind) -> &'static [SyntaxKind] {
    kind.required_children()
}
