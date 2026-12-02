//! The trivia-free projection of a statement's tree (`ast_shape`) and the name positions
//! `resolve` answers for.
//!
//! **Why a projection.** A comment or whitespace edit gives the statement a new text, so a new
//! interned `StmtText` and a new parse. Resolution does not read trivia, so the queries keyed by
//! the statement's place in the file read its **canonical tree** instead: an equal canonical
//! tree backdates, and `resolve` is not run again (alg/11 SEM-01 step 4).
//!
//! **The canonical tree** is the parse's green tree with every trivia token's text replaced by
//! one canonical text per kind (whitespace `" "`, a line break `"\n"`, a line comment `"--"`, a
//! block comment `"/**/"`); nodes, significant tokens and the number and kinds of trivia tokens
//! are kept. So a comment or indentation edit gives an identical tree (same text, same ranges),
//! while the gaps the resolver's readers treat as separators (`compact_text`) and the line
//! breaks PostgreSQL's string continuation needs are still there. MySQL optimizer hints
//! (`HINT_COMMENT`) are trivia to the parser but are read (Task 26 reads `SET_VAR`): kept
//! verbatim. Subtrees whose trivia are already canonical are shared with the parse, not copied.
//!
//! Salsa keeps the **new** value of a backdated query (only its change revision is the old
//! one): because equal canonical trees are identical, scopes built over either have the same
//! ranges, so a memo built over the old one stays valid for the new one.
//!
//! **Names.** `resolve` answers one entry per name position, in preorder, with no range: the
//! entry list of one tree is valid for every tree of the same shape. A name position is a
//! `COLUMN_REF`, `TABLE_REF` or `CALL_EXPR` node with a `QUALIFIED_NAME` child (Task 21's own
//! enumeration); readers find the ranges in their own tree with [`name_positions`].
//!
//! Every walk here is iterative (rowan's preorder), so a deep tree costs no stack (R-M5-25).

use rowan::{GreenNode as Green, GreenToken, NodeOrToken as NoT, WalkEvent};
use sql_dialect::DialectId;
use sql_ident::Ident;
use sql_resolve::NameKind;
use sql_syntax::ast::{self, AstNode};
use sql_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// A statement's canonical tree (module docs). Cloning is shallow.
#[derive(Debug, Clone)]
pub(crate) struct AstShape {
    pub(crate) green: GreenNode,
}

impl AstShape {
    /// The shape of a parse root (`SOURCE_FILE`).
    pub(crate) fn of(green: &GreenNode) -> AstShape {
        AstShape {
            green: canonical(green),
        }
    }

    /// The canonical root, at offset 0.
    pub(crate) fn root(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }
}

impl PartialEq for AstShape {
    fn eq(&self, other: &Self) -> bool {
        // The same green node (a memo hit, a green-cache hit): equal without a walk.
        let same: *const _ = &*self.green;
        let theirs: *const _ = &*other.green;
        std::ptr::eq(same, theirs) || same_tree(&self.root(), &other.root())
    }
}

impl Eq for AstShape {}

/// The canonical text of a trivia token of `kind`, or `None` to keep the text.
fn canonical_text(kind: SyntaxKind) -> Option<&'static str> {
    match kind {
        SyntaxKind::WHITESPACE => Some(" "),
        SyntaxKind::NEWLINE => Some("\n"),
        SyntaxKind::LINE_COMMENT => Some("--"),
        SyntaxKind::BLOCK_COMMENT => Some("/**/"),
        _ => None,
    }
}

/// The canonical tree of `green` (module docs). Iterative; a subtree with nothing to change is
/// the original green node.
pub(crate) fn canonical(green: &GreenNode) -> GreenNode {
    struct Frame {
        node: SyntaxNode,
        children: Vec<NoT<Green, GreenToken>>,
        changed: bool,
    }
    let root = SyntaxNode::new_root(green.clone());
    let mut stack: Vec<Frame> = Vec::new();
    let mut done: Option<GreenNode> = None;
    for ev in root.preorder_with_tokens() {
        match ev {
            WalkEvent::Enter(NodeOrToken::Node(n)) => stack.push(Frame {
                node: n,
                children: Vec::new(),
                changed: false,
            }),
            WalkEvent::Enter(NodeOrToken::Token(t)) => {
                let Some(top) = stack.last_mut() else {
                    continue;
                };
                match canonical_text(t.kind()) {
                    Some(c) if t.text() != c => {
                        top.changed = true;
                        top.children
                            .push(NoT::Token(GreenToken::new(t.green().kind(), c)));
                    }
                    _ => top.children.push(NoT::Token(t.green().to_owned())),
                }
            }
            WalkEvent::Leave(NodeOrToken::Token(_)) => {}
            WalkEvent::Leave(NodeOrToken::Node(_)) => {
                let Some(f) = stack.pop() else { continue };
                let g = if f.changed {
                    Green::new(f.node.green().kind(), f.children)
                } else {
                    f.node.green().to_owned()
                };
                match stack.last_mut() {
                    Some(parent) => {
                        parent.changed |= f.changed;
                        parent.children.push(NoT::Node(g));
                    }
                    None => done = Some(g),
                }
            }
        }
    }
    done.unwrap_or_else(|| green.clone())
}

/// One step of a tree's preorder walk.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Enter(SyntaxKind),
    Leave,
    Token(SyntaxKind),
}

/// Whether two trees are equal: the same nodes and tokens, in order, token texts included.
/// Iterative (a deep tree's derived equality would recurse, R-M5-54).
pub(crate) fn same_tree(a: &SyntaxNode, b: &SyntaxNode) -> bool {
    let step = |ev: WalkEvent<NodeOrToken<SyntaxNode, SyntaxToken>>| match ev {
        WalkEvent::Enter(NodeOrToken::Node(n)) => (Step::Enter(n.kind()), None),
        WalkEvent::Leave(NodeOrToken::Node(_)) => (Step::Leave, None),
        WalkEvent::Enter(NodeOrToken::Token(t)) => (Step::Token(t.kind()), Some(t)),
        WalkEvent::Leave(NodeOrToken::Token(t)) => (Step::Leave, Some(t)),
    };
    if a.text_range().len() != b.text_range().len() {
        return false;
    }
    let mut x = a.preorder_with_tokens().map(step);
    let mut y = b.preorder_with_tokens().map(step);
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some((p, s)), Some((q, t))) => {
                if p != q || s.as_ref().map(SyntaxToken::text) != t.as_ref().map(SyntaxToken::text)
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// One name position of a statement (module docs): its kind, the `QUALIFIED_NAME` node, and the
/// written path (`None` when a part cannot be read).
pub(crate) struct NamePos {
    pub(crate) kind: NameKind,
    pub(crate) name: SyntaxNode,
    pub(crate) path: Option<Vec<Ident>>,
}

/// The name positions under `root`, in preorder (iterative).
pub(crate) fn name_positions(root: &SyntaxNode, d: DialectId) -> Vec<NamePos> {
    let mut out = Vec::new();
    for n in root.descendants() {
        let kind = match n.kind() {
            SyntaxKind::COLUMN_REF => NameKind::Column,
            SyntaxKind::TABLE_REF => NameKind::Relation,
            SyntaxKind::CALL_EXPR => NameKind::Function,
            _ => continue,
        };
        let Some(q) = n.children().find_map(ast::QualifiedName::cast) else {
            continue;
        };
        out.push(NamePos {
            kind,
            path: path_of(d, &q),
            name: q.syntax().clone(),
        });
    }
    out
}

/// A written qualified name's parts (`sql-resolve`'s own reading: the first significant token of
/// each part, quotes undone); `None` when a part is unreadable.
pub(crate) fn path_of(d: DialectId, q: &ast::QualifiedName) -> Option<Vec<Ident>> {
    let parts: Option<Vec<Ident>> = q
        .parts()
        .map(|p| {
            p.syntax()
                .children_with_tokens()
                .filter_map(NodeOrToken::into_token)
                .find(|t| !t.kind().is_trivia())
                .and_then(|t| ident_of_token(d, &t))
        })
        .collect();
    parts.filter(|p| !p.is_empty())
}

/// One identifier token as written, quotes undone; `None` for a token the dialect does not
/// delimit as one name (PostgreSQL's `U&"…"`, a MySQL `"…"` string).
fn ident_of_token(d: DialectId, tok: &SyntaxToken) -> Option<Ident> {
    match tok.kind() {
        SyntaxKind::IDENT | SyntaxKind::WORD | SyntaxKind::QUOTED_IDENT => {
            let q = sql_ident::parse_qualified(d, tok.text())?;
            if q.parts.len() == 1 {
                q.parts.into_iter().next()
            } else {
                None
            }
        }
        _ => None,
    }
}
