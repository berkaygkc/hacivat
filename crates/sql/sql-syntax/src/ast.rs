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

    fn matches(t: &SyntaxToken, kinds: &[SyntaxKind], keywords: &[&str], ops: &[&str]) -> bool {
        crate::required::token_matches(t, kinds, keywords, ops)
    }

    /// The first direct child token that is one of `kinds`, a `WORD` spelling one of
    /// `keywords` (ASCII case-insensitively) or an `OP` spelling one of `ops`.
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

// ## m5-t04b-chains (named exception, R-M5-53): the flat chains' readers. A run of one
// precedence level's operators, a run of set operations of one level and a qualified name are
// one node each (`a + b - c`, `a UNION b EXCEPT c`, `a.b.c`), so a reader walks its operands and
// operators in source order instead of a nested `lhs`/`rhs` pair; the chain is
// left-associative.

impl BinExpr {
    /// The operands in source order (at least two in a complete chain; a missing one is a
    /// `MissingExpr`).
    pub fn operands(&self) -> AstChildren<Expr> {
        self.exprs()
    }

    /// The operators in source order: the i-th joins the first i + 1 operands (already
    /// combined, left to right) and operand i + 1.
    pub fn operators(&self) -> AstChildren<BinOp> {
        self.bin_ops()
    }
}

/// One operator of a set-operation chain: its keyword and its quantifier (`ALL`/`DISTINCT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetOperator {
    pub op: SyntaxToken,
    pub quantifier: Option<SyntaxToken>,
}

impl SetOperation {
    /// The operands in source order.
    pub fn operands(&self) -> AstChildren<QueryBody> {
        self.query_bodies()
    }

    /// The operators in source order, each with its quantifier.
    pub fn operators(&self) -> Vec<SetOperator> {
        let is = |t: &SyntaxToken, words: &[&str]| {
            t.kind() == SyntaxKind::WORD && words.iter().any(|w| t.text().eq_ignore_ascii_case(w))
        };
        let mut out: Vec<SetOperator> = Vec::new();
        for t in self
            .syntax()
            .children_with_tokens()
            .filter_map(|e| e.into_token())
        {
            if is(&t, &["UNION", "INTERSECT", "EXCEPT", "MINUS"]) {
                out.push(SetOperator {
                    op: t,
                    quantifier: None,
                });
            } else if is(&t, &["ALL", "DISTINCT"])
                && let Some(last) = out.last_mut()
                && last.quantifier.is_none()
            {
                last.quantifier = Some(t);
            }
        }
        out
    }
}

impl QualifiedName {
    /// The name's parts in source order (`a.b.c`: `a`, `b`, `c`).
    pub fn parts(&self) -> AstChildren<NameRef> {
        self.name_refs()
    }
}

// ## m5-t15 (named exception): the targets of MySQL/MariaDB's multi-table UPDATE and DELETE.
// Every form is the shared `UpdateStmt`/`DeleteStmt` node; these readers say which tables a
// statement may write, whatever its form (a classifier reads them, Task 26).

impl UpdateStmt {
    /// The table references before `SET`, in order: every table they name may be written
    /// (PostgreSQL and SQLite have one; MySQL's multi-table form has a comma list or joins, and
    /// its `SET` targets say which tables are written).
    pub fn target_items(&self) -> Vec<FromItem> {
        let mut out = Vec::new();
        for e in self.syntax().children_with_tokens() {
            match e {
                rowan::NodeOrToken::Token(t)
                    if t.kind() == SyntaxKind::WORD && t.text().eq_ignore_ascii_case("SET") =>
                {
                    break;
                }
                rowan::NodeOrToken::Node(n) => {
                    if let Some(item) = FromItem::cast(n) {
                        out.push(item);
                    }
                }
                rowan::NodeOrToken::Token(_) => {}
            }
        }
        out
    }
}

impl DeleteStmt {
    /// The tables a DELETE removes rows from, as written: `DELETE t1, t2 FROM …` (MySQL) names
    /// them in `DELETE_TARGETS`; `DELETE FROM t1, t2 USING …` (MySQL) and the one-table forms
    /// name them after `FROM` (each a `TABLE_REF`; a `JOIN_EXPR` there, a tolerant tree only,
    /// gives nothing). The `USING` items of `DELETE … USING` are sources, never targets.
    ///
    /// ## m5-t15-fr1: in the multi-table forms a name may be an **alias** of a table in the
    /// `FROM`/`USING` references (`DELETE x FROM t AS x JOIN u …` deletes from `t`): resolve each
    /// name against those references (Task 21) before any allowlist or protected-table check
    /// (Task 26); never compare the written name with a table name directly.
    pub fn deleted_tables(&self) -> Vec<QualifiedName> {
        if let Some(targets) = self.delete_targets() {
            return targets.qualified_names().collect();
        }
        self.syntax()
            .children()
            .filter_map(TableRef::cast)
            .filter_map(|t| t.qualified_name())
            .collect()
    }
}
