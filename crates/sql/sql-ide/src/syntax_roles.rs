//! L2 syntax roles from the own tree (UI-EDIT-11 step 2; Task 24).
//!
//! The lexer (L1) colours a token by what it is alone; the tree knows where it stands. A role is
//! given to a token whose place the tree knows:
//!
//! - [`SyntaxRole::Error`]: every significant token inside an `ERROR` node (the subtle
//!   error-token style; squiggles are diagnostics, UI-EDIT-18). It wins over every other role.
//! - [`SyntaxRole::Function`]: the name of a call (`count(…)`, the `f` of `s.f(…)`).
//! - [`SyntaxRole::Type`]: a type name (`CAST(x AS text)`, `x::int`, a column's type): its
//!   names and keywords, not its modifiers (`numeric(10, 2)`'s numbers keep their class).
//! - [`SyntaxRole::Cte`]: a CTE's name where it is defined.
//! - [`SyntaxRole::Alias`]: an alias where it is defined (`AS x`, `s(v)`'s column names).
//! - [`SyntaxRole::Label`]: a stored program's label (`l1:`, `LEAVE l1`, `END LOOP l1`).
//! - [`SyntaxRole::KeywordAsIdentifier`]: any other unquoted word the tree reads as a name that
//!   is a keyword of the dialect (PostgreSQL's non-reserved `name`, `type`, `value`).
//! - [`SyntaxRole::Name`]: any other unquoted word the tree reads as a name (`INSERT INTO t(a)`:
//!   `t` is no call, whatever the `(` after it suggests to the lexer).
//!
//! A quoted name takes a role only from its place (call, type, CTE, alias, label): it is never
//! [`SyntaxRole::KeywordAsIdentifier`] or [`SyntaxRole::Name`]. Trivia take no role.
//!
//! **Walk.** One pre-order walk of the tree (iterative: `rowan`'s event iterator), the `ERROR`
//! depth counted on the way; a token's other roles come from at most three of its ancestors.
//! O(tokens). The caller runs it on a parser stack (R-M5-25).

use sql_dialect::DialectCtx;
use sql_dialect::keywords::keyword_lookup_at;
use sql_parser::Parse;
use sql_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use sql_text::TextRange;

/// A role the tree knows and the lexer does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SyntaxRole {
    /// A table name (L3, semantic; not given by the tree).
    Table,
    /// A column name (L3, semantic; not given by the tree).
    Column,
    /// An alias where it is defined.
    Alias,
    /// The name of a call.
    Function,
    /// A type name.
    Type,
    /// A parameter (L3, semantic; not given by the tree).
    Parameter,
    /// A keyword the tree reads as a name.
    KeywordAsIdentifier,
    // ## m5-t24: the roles the tree gives beside T1a's.
    /// A CTE's name where it is defined.
    Cte,
    /// A stored program's label.
    Label,
    /// A token inside an `ERROR` node.
    Error,
    /// Any other unquoted word the tree reads as a name.
    Name,
}

/// The roles of `p`'s tokens that touch `range` (offsets of `p`'s text), in order.
pub fn syntax_roles(p: &Parse, ctx: &DialectCtx, range: TextRange) -> Vec<(TextRange, SyntaxRole)> {
    syntax_roles_in(&SyntaxNode::new_root(p.green.clone()), ctx, range)
}

/// The roles of the tokens under `root` that touch `range` (offsets of `root`'s tree), in
/// order: [`syntax_roles`] over a tree the caller holds (the editor's statement trees).
pub fn syntax_roles_in(
    root: &SyntaxNode,
    ctx: &DialectCtx,
    range: TextRange,
) -> Vec<(TextRange, SyntaxRole)> {
    let mut out = Vec::new();
    let mut in_error = 0u32;
    for event in root.preorder_with_tokens() {
        let el = match event {
            rowan::WalkEvent::Enter(el) => el,
            rowan::WalkEvent::Leave(NodeOrToken::Node(n)) => {
                if n.kind() == SyntaxKind::ERROR {
                    in_error -= 1;
                }
                continue;
            }
            rowan::WalkEvent::Leave(NodeOrToken::Token(_)) => continue,
        };
        let t = match el {
            NodeOrToken::Node(n) => {
                if n.kind() == SyntaxKind::ERROR {
                    in_error += 1;
                }
                continue;
            }
            NodeOrToken::Token(t) => t,
        };
        let r = t.text_range();
        let touches = r.start() < range.end() && range.start() < r.end();
        if t.kind().is_trivia() || r.is_empty() || !touches {
            continue;
        }
        let role = if in_error > 0 {
            Some(SyntaxRole::Error)
        } else {
            role_of(&t, ctx)
        };
        if let Some(role) = role {
            out.push((r, role));
        }
    }
    out
}

/// Whether `t` is a quoted name (`"x"`, `` `x` ``, `[x]`).
fn quoted(t: &SyntaxToken) -> bool {
    matches!(t.text().as_bytes().first(), Some(b'"' | b'`' | b'['))
        || matches!(
            t.kind(),
            SyntaxKind::QUOTED_IDENT | SyntaxKind::UNICODE_QUOTED_IDENT
        )
}

/// The role of a token outside every `ERROR` node, from its place.
fn role_of(t: &SyntaxToken, ctx: &DialectCtx) -> Option<SyntaxRole> {
    let parent = t.parent()?;
    let grand = parent.parent();
    let kind = |n: &Option<SyntaxNode>| n.as_ref().map(SyntaxNode::kind);
    match t.kind() {
        // The keywords a type name is spelled with (`DOUBLE PRECISION`, `WITH TIME ZONE`,
        // `UNSIGNED`): words straight under the type.
        SyntaxKind::WORD => (parent.kind() == SyntaxKind::TYPE_REF).then_some(SyntaxRole::Type),
        SyntaxKind::IDENT | SyntaxKind::QUOTED_IDENT | SyntaxKind::UNICODE_QUOTED_IDENT => {
            let by_place = match (parent.kind(), kind(&grand)) {
                // `IDENT` straight under the type: SQLite's `UNSIGNED BIG INT`.
                (SyntaxKind::TYPE_REF, _) => Some(SyntaxRole::Type),
                (SyntaxKind::NAME_REF, Some(SyntaxKind::QUALIFIED_NAME)) => {
                    let qualified = grand.as_ref()?;
                    match qualified.parent().map(|n| n.kind()) {
                        Some(SyntaxKind::TYPE_REF) => Some(SyntaxRole::Type),
                        // The last part of a call's name is the function; the ones before it
                        // are its schema (and database).
                        Some(SyntaxKind::CALL_EXPR)
                            if qualified
                                .children()
                                .filter(|c| c.kind() == SyntaxKind::NAME_REF)
                                .last()
                                .as_ref()
                                == Some(&parent) =>
                        {
                            Some(SyntaxRole::Function)
                        }
                        _ => None,
                    }
                }
                (SyntaxKind::NAME, Some(SyntaxKind::COMMON_TABLE_EXPR)) => Some(SyntaxRole::Cte),
                (SyntaxKind::NAME, Some(SyntaxKind::ALIAS | SyntaxKind::ROW_ALIAS)) => {
                    Some(SyntaxRole::Alias)
                }
                (SyntaxKind::NAME, Some(SyntaxKind::COLUMN_ALIAS_LIST))
                    if grand
                        .as_ref()
                        .and_then(SyntaxNode::parent)
                        .is_some_and(|n| n.kind() == SyntaxKind::ALIAS) =>
                {
                    Some(SyntaxRole::Alias)
                }
                (SyntaxKind::NAME, Some(SyntaxKind::BLOCK_LABEL)) => Some(SyntaxRole::Label),
                (
                    SyntaxKind::NAME_REF,
                    Some(
                        SyntaxKind::LEAVE_STMT
                        | SyntaxKind::ITERATE_STMT
                        | SyntaxKind::COMPOUND_STMT
                        | SyntaxKind::LOOP_STMT
                        | SyntaxKind::WHILE_STMT
                        | SyntaxKind::REPEAT_STMT,
                    ),
                ) => Some(SyntaxRole::Label),
                _ => None,
            };
            if by_place.is_some() || quoted(t) {
                return by_place;
            }
            Some(
                if keyword_lookup_at(ctx.id, ctx.version, t.text()).is_some() {
                    SyntaxRole::KeywordAsIdentifier
                } else {
                    SyntaxRole::Name
                },
            )
        }
        _ => None,
    }
}
