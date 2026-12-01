//! The typed AST over [`SyntaxNode`] (rust-analyzer `ungrammar` style, P-01).
//!
//! `cargo xtask gen-syntax` (M5 Task 3) generates one struct per node kind and one enum per
//! typed-enum rule (`generated/nodes.rs`, re-exported here), with accessors that answer
//! `Option` (or an iterator) so a tolerant tree with missing clauses reads safely. This file
//! holds the trait, the accessor helpers and a few hand-written conveniences.

use crate::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

pub use crate::nodes_generated::*;

/// A typed view of one node kind (or of a typed enum's member kinds).
pub trait AstNode {
    /// Whether a node of `kind` casts to this type.
    fn can_cast(kind: SyntaxKind) -> bool
    where
        Self: Sized;
    /// `Some` when `n`'s kind casts to this type.
    fn cast(n: SyntaxNode) -> Option<Self>
    where
        Self: Sized;
    /// The underlying node.
    fn syntax(&self) -> &SyntaxNode;
}

/// The direct children of a node that cast to `N`, in order.
#[derive(Debug, Clone)]
pub struct AstChildren<N> {
    inner: rowan::SyntaxNodeChildren<crate::SqlLanguage>,
    ph: std::marker::PhantomData<N>,
}

impl<N> AstChildren<N> {
    fn new(parent: &SyntaxNode) -> Self {
        AstChildren {
            inner: parent.children(),
            ph: std::marker::PhantomData,
        }
    }
}

impl<N: AstNode> Iterator for AstChildren<N> {
    type Item = N;
    fn next(&mut self) -> Option<N> {
        self.inner.by_ref().find_map(N::cast)
    }
}

/// A typed node of the generated table [`NODES`]: its name, its kind and its cast check.
#[derive(Debug, Clone, Copy)]
pub struct NodeInfo {
    /// The struct's name (`SelectStmt`).
    pub name: &'static str,
    /// Its node kind.
    pub kind: SyntaxKind,
    /// `<T as AstNode>::can_cast`.
    pub can_cast: fn(SyntaxKind) -> bool,
}

/// A typed enum of the generated table [`ENUMS`]: its name, its category kind and its cast
/// check.
#[derive(Debug, Clone, Copy)]
pub struct EnumInfo {
    /// The enum's name (`Expr`).
    pub name: &'static str,
    /// Its category kind (`SyntaxKind::EXPR`), which never appears in a tree.
    pub category: SyntaxKind,
    /// `<T as AstNode>::can_cast`.
    pub can_cast: fn(SyntaxKind) -> bool,
}

/// The accessor helpers the generated code calls.
pub(crate) mod support {
    use super::*;

    /// The first direct child that casts to `N`.
    pub(crate) fn child<N: AstNode>(parent: &SyntaxNode) -> Option<N> {
        parent.children().find_map(N::cast)
    }

    /// Every direct child that casts to `N`.
    pub(crate) fn children<N: AstNode>(parent: &SyntaxNode) -> AstChildren<N> {
        AstChildren::new(parent)
    }

    /// The `n`-th direct child that casts to `N` (a labelled child, read by position).
    pub(crate) fn nth_child<N: AstNode>(parent: &SyntaxNode, n: usize) -> Option<N> {
        parent.children().filter_map(N::cast).nth(n)
    }

    /// Whether `t` is one of `kinds`, a `WORD` spelling one of `keywords` (ASCII
    /// case-insensitively; keywords are never re-cased with locale rules) or an `OP` spelling
    /// one of `ops`.
    fn matches(t: &SyntaxToken, kinds: &[SyntaxKind], keywords: &[&str], ops: &[&str]) -> bool {
        let k = t.kind();
        kinds.contains(&k)
            || (k == SyntaxKind::WORD && keywords.iter().any(|w| t.text().eq_ignore_ascii_case(w)))
            || (k == SyntaxKind::OP && ops.contains(&t.text()))
    }

    /// The first direct child token that [`matches`].
    pub(crate) fn token(
        parent: &SyntaxNode,
        kinds: &[SyntaxKind],
        keywords: &[&str],
        ops: &[&str],
    ) -> Option<SyntaxToken> {
        parent
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| matches(t, kinds, keywords, ops))
    }

    /// The first direct child that is a matching token or a node one of `casts` takes.
    pub(crate) fn element(
        parent: &SyntaxNode,
        kinds: &[SyntaxKind],
        keywords: &[&str],
        ops: &[&str],
        casts: &[fn(SyntaxKind) -> bool],
    ) -> Option<SyntaxElement> {
        parent.children_with_tokens().find(|e| match e {
            rowan::NodeOrToken::Token(t) => matches(t, kinds, keywords, ops),
            rowan::NodeOrToken::Node(n) => casts.iter().any(|c| c(n.kind())),
        })
    }
}

impl SourceFile {
    /// The file's statements, in order (the generated `stmts()`; Task 1a's name).
    pub fn statements(&self) -> AstChildren<Stmt> {
        self.stmts()
    }
}

impl SelectStmt {
    /// The query body when it is a plain `SELECT` core (not a set operation, a parenthesised
    /// query, `VALUES` or `TABLE`).
    pub fn core(&self) -> Option<SelectCore> {
        match self.body()? {
            QueryBody::SelectCore(c) => Some(c),
            _ => None,
        }
    }

    /// The `FROM` clause of a plain `SELECT` core; `None` when there is none or the body is not
    /// a plain core.
    pub fn from_clause(&self) -> Option<FromClause> {
        self.core()?.from_clause()
    }

    /// The `WHERE` clause of a plain `SELECT` core; `None` when there is none or the body is
    /// not a plain core.
    pub fn where_clause(&self) -> Option<WhereClause> {
        self.core()?.where_clause()
    }
}
