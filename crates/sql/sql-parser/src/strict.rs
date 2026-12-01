//! Strict validation (alg/11 PARSE-02 step 4; SQL-SAFE-02's own parser). The classifier, M6,
//! M7 and M8 read a tree only through [`validate`]: it accepts exactly one statement that
//! Tolerant mode did not have to repair, and fails closed on anything it cannot vouch for.
//!
//! In order: a `NotImplemented` error (a grammar not written yet) → `NotImplemented`; a limit
//! hit → `Limit`; a lexer error → `LexError`; a tree that is not a `SOURCE_FILE` of well-formed
//! elements (a token kind used as a node or the other way round, a raw kind no `SyntaxKind` has,
//! which reads as `ERROR`), any `ERROR` or `UNKNOWN_STMT` at any depth → `Unparsed`; a
//! `MISSING_EXPR` slot → `MissingChild`; a construct the classifier does not support →
//! `ClassifierUnsupported`; any other parse error → `Unparsed` at it; then anything but one
//! statement → `NotOneStatement`, and a statement whose node is not its recorded kind's →
//! `Unparsed`. The walk is iterative (rowan's preorder), so a deep tree cannot overflow it.
//!
//! The first line of defence is the parse's own record: any `MISSING_EXPR` placeholder and any
//! recorded parse error reject. **The second line is a seam (`required_children`):** Task 4b,
//! once Task 3 lands, checks every node's direct children against the generated
//! `required_alternatives` with Task 3's ordered-subsequence matcher (placeholders excluded,
//! entries matched with `SyntaxKind::covers`) and answers `MissingChild`. Until then it accepts,
//! and every missing required child must come with a parse error, which the first line rejects.

use sql_dialect::DialectCtx;
use sql_syntax::{NodeOrToken, StmtKind, SyntaxKind, SyntaxNode};

use crate::{Parse, ParseErrorCode, StrictParseError};

pub(crate) fn validate(p: &Parse, ctx: &DialectCtx) -> Result<StmtKind, StrictParseError> {
    let _ = ctx;
    if p.errors
        .iter()
        .any(|e| e.code == ParseErrorCode::NotImplemented)
    {
        return Err(StrictParseError::NotImplemented);
    }
    if let Some(limit) = p.limits_hit {
        return Err(StrictParseError::Limit(limit));
    }
    if let Some(e) = p.errors.iter().find(|e| e.code == ParseErrorCode::LexError) {
        return Err(StrictParseError::LexError { range: e.range });
    }
    let root = SyntaxNode::new_root(p.green.clone());
    if root.kind() != SyntaxKind::SOURCE_FILE {
        return Err(StrictParseError::Unparsed {
            range: root.text_range(),
        });
    }
    for e in root.descendants_with_tokens() {
        match e {
            NodeOrToken::Node(n) => match n.kind() {
                SyntaxKind::ERROR | SyntaxKind::UNKNOWN_STMT => {
                    return Err(StrictParseError::Unparsed {
                        range: n.text_range(),
                    });
                }
                SyntaxKind::MISSING_EXPR => {
                    let parent = n.parent().map_or(SyntaxKind::SOURCE_FILE, |p| p.kind());
                    return Err(StrictParseError::MissingChild {
                        parent,
                        range: n.text_range(),
                    });
                }
                k if k.is_token() => {
                    return Err(StrictParseError::Unparsed {
                        range: n.text_range(),
                    });
                }
                _ => required_children(&n)?,
            },
            NodeOrToken::Token(t) => {
                let k = t.kind();
                if !k.is_token() || matches!(k, SyntaxKind::TOMBSTONE | SyntaxKind::EOF) {
                    return Err(StrictParseError::Unparsed {
                        range: t.text_range(),
                    });
                }
            }
        }
    }
    if let Some(&range) = p.classifier_unsupported.first() {
        return Err(StrictParseError::ClassifierUnsupported { range });
    }
    if let Some(e) = p.errors.first() {
        return Err(StrictParseError::Unparsed { range: e.range });
    }
    let mut statements = root.children();
    let (Some(stmt), None) = (statements.next(), statements.next()) else {
        return Err(StrictParseError::NotOneStatement);
    };
    // Every root child node is a statement (ERROR was rejected above), one kind per statement.
    match p.stmt_kinds.as_slice() {
        [kind] if kind.node_kind() == stmt.kind() => Ok(*kind),
        _ => Err(StrictParseError::Unparsed {
            range: stmt.text_range(),
        }),
    }
}

/// The second line of defence (a seam until Task 3's metadata lands; Task 4b wires it): `n`'s
/// direct children against the grammar's required alternatives. Accepts for now.
fn required_children(n: &SyntaxNode) -> Result<(), StrictParseError> {
    let _ = n;
    Ok(())
}
