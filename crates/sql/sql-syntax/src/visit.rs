//! The own-tree visitors (R-M5-32). Task 3's `xtask gen-syntax` replaces this file with
//! `generated/visit.rs`: `Visit` gets one method per node kind with a walk-through default
//! body; `VisitExhaustive` gets one method per node kind and **no** default bodies, so a new
//! node kind breaks the build of every exhaustive visitor (`sql-safety`'s) until it is handled.
//!
//! Task 1a's seam: one generic method each, with the same contract.

use crate::{SyntaxKind, SyntaxNode};

/// A visitor with walk-through defaults (resolve, lint, IDE).
pub trait Visit {
    /// Visits `node`; the default walks its child nodes in order.
    fn visit_node(&mut self, node: &SyntaxNode) {
        walk(self, node);
    }
}

/// Visits every child node of `node` in order (the default body of every [`Visit`] method).
pub fn walk<V: Visit + ?Sized>(v: &mut V, node: &SyntaxNode) {
    for child in node.children() {
        v.visit_node(&child);
    }
}

/// A visitor with no default bodies (the classifier's own-tree walk, Task 23): an implementer
/// handles every kind it is given, and a kind it does not know must fail closed.
pub trait VisitExhaustive {
    /// Visits `node` of `kind` (Task 3: one required method per node kind).
    fn visit_kind(&mut self, kind: SyntaxKind, node: &SyntaxNode);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SqlLanguage;
    use rowan::{GreenNodeBuilder, Language};

    struct Count(Vec<SyntaxKind>);
    impl Visit for Count {
        fn visit_node(&mut self, node: &SyntaxNode) {
            self.0.push(node.kind());
            walk(self, node);
        }
    }

    #[test]
    fn walk_reaches_nested_nodes_in_order() {
        let mut b = GreenNodeBuilder::new();
        let raw = SqlLanguage::kind_to_raw;
        b.start_node(raw(SyntaxKind::SOURCE_FILE));
        b.start_node(raw(SyntaxKind::SELECT_STMT));
        b.start_node(raw(SyntaxKind::SELECT_CORE));
        b.token(raw(SyntaxKind::WORD), "SELECT");
        b.finish_node();
        b.finish_node();
        b.start_node(raw(SyntaxKind::UNKNOWN_STMT));
        b.token(raw(SyntaxKind::WORD), "x");
        b.finish_node();
        b.finish_node();
        let root = SyntaxNode::new_root(b.finish());
        let mut c = Count(Vec::new());
        c.visit_node(&root);
        assert_eq!(
            c.0,
            [
                SyntaxKind::SOURCE_FILE,
                SyntaxKind::SELECT_STMT,
                SyntaxKind::SELECT_CORE,
                SyntaxKind::UNKNOWN_STMT
            ]
        );
    }
}
