//! The `rowan` language of SQL trees, and the aliases every other crate uses instead of naming
//! `rowan` (`rowan` is allowed only in `crates/sql`, `RowanOutsideSql`).

use crate::SyntaxKind;

/// The SQL language of `rowan` trees. Uninhabited: only its type is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SqlLanguage {}

impl rowan::Language for SqlLanguage {
    type Kind = SyntaxKind;

    /// A raw kind no `SyntaxKind` has, or a category kind (never a tree kind), reads as
    /// `ERROR`, so a foreign tree never passes for a valid one (fail closed).
    fn kind_from_raw(raw: rowan::SyntaxKind) -> SyntaxKind {
        SyntaxKind::from_raw(raw.0)
            .filter(|k| !k.is_category())
            .unwrap_or(SyntaxKind::ERROR)
    }

    fn kind_to_raw(kind: SyntaxKind) -> rowan::SyntaxKind {
        debug_assert!(
            !kind.is_category(),
            "{kind:?} is a category, never a tree kind"
        );
        rowan::SyntaxKind(kind as u16)
    }
}

/// A node of a SQL tree (red layer).
pub type SyntaxNode = rowan::SyntaxNode<SqlLanguage>;
/// A token of a SQL tree.
pub type SyntaxToken = rowan::SyntaxToken<SqlLanguage>;
/// A node or a token.
pub type SyntaxElement = rowan::SyntaxElement<SqlLanguage>;
/// A node's kind and range, to find it again in a newer tree of the same text.
pub type SyntaxNodePtr = rowan::ast::SyntaxNodePtr<SqlLanguage>;
/// The immutable, shareable green tree the parser produces (`Parse::green`).
pub type GreenNode = rowan::GreenNode;
/// `rowan`'s node-or-token, re-exported so callers can match on [`SyntaxElement`].
pub use rowan::NodeOrToken;

#[cfg(test)]
mod tests {
    use super::*;
    use rowan::Language;

    #[test]
    fn every_kind_round_trips_through_its_raw_value() {
        for k in SyntaxKind::ALL {
            if k.is_category() {
                // A raw category value (a foreign tree) reads as ERROR.
                let back = SqlLanguage::kind_from_raw(rowan::SyntaxKind(k as u16));
                assert_eq!(back, SyntaxKind::ERROR, "{k:?}");
            } else {
                assert_eq!(SqlLanguage::kind_from_raw(SqlLanguage::kind_to_raw(k)), k);
            }
        }
        assert_eq!(
            SqlLanguage::kind_from_raw(rowan::SyntaxKind(u16::MAX)),
            SyntaxKind::ERROR
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "never a tree kind")]
    fn a_category_is_never_written_into_a_tree() {
        let _ = SqlLanguage::kind_to_raw(SyntaxKind::EXPR);
    }
}
