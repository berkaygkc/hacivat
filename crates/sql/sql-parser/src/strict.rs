//! Strict validation (alg/11 PARSE-02 step 4; SQL-SAFE-02's own parser). The classifier, M6,
//! M7 and M8 read a tree only through [`validate`]: it accepts exactly one statement that
//! Tolerant mode did not have to repair, and fails closed on anything it cannot vouch for.
//!
//! In order: a `NotImplemented` error (a grammar not written yet) → `NotImplemented`; a limit
//! hit → `Limit`; a lexer error → `LexError`; then **the first line of defence**, one iterative
//! walk (rowan's preorder) over the whole tree: a root that is not `SOURCE_FILE`, a token kind used
//! as a node or the other way round (a raw kind no `SyntaxKind` has reads as `ERROR`), any
//! `ERROR` or `UNKNOWN_STMT` at any depth → `Unparsed`; any other placeholder (`MISSING_EXPR`,
//! `UNKNOWN_ALTER_ACTION`) → `MissingChild`; a token of the root that is neither trivia nor `;`
//! (fix round 1, M1: a statement must be a node) → `Unparsed`. A construct the classifier does
//! not support → `ClassifierUnsupported`; any recorded parse error → `Unparsed` at it. Then **the
//! second line**: every node must meet its rule's requirements (`sql_syntax::meets_requirements`,
//! Task 3: some reading is an ordered subsequence of its direct children, placeholders never
//! count; fix round 1) → else `MissingChild`. Last: anything but one statement →
//! `NotOneStatement`, and a statement whose node is not its recorded kind's → `Unparsed`.

use sql_dialect::DialectCtx;
use sql_syntax::{NodeOrToken, StmtKind, SyntaxKind, SyntaxNode, meets_requirements};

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
    // The first line: the parse's own record of what it could not read.
    for e in root.descendants_with_tokens() {
        match e {
            NodeOrToken::Node(n) => match n.kind() {
                SyntaxKind::ERROR | SyntaxKind::UNKNOWN_STMT => {
                    return Err(StrictParseError::Unparsed {
                        range: n.text_range(),
                    });
                }
                k if k.is_token() => {
                    return Err(StrictParseError::Unparsed {
                        range: n.text_range(),
                    });
                }
                k if k.is_placeholder() => {
                    let parent = n.parent().map_or(SyntaxKind::SOURCE_FILE, |p| p.kind());
                    return Err(StrictParseError::MissingChild {
                        parent,
                        range: n.text_range(),
                    });
                }
                _ => {}
            },
            NodeOrToken::Token(t) => {
                let k = t.kind();
                let at_root = t.parent().is_some_and(|p| p == root);
                if !k.is_token()
                    || matches!(k, SyntaxKind::TOMBSTONE | SyntaxKind::EOF)
                    || (at_root && !k.is_trivia() && k != SyntaxKind::SEMICOLON)
                {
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
    // The second line: every node meets its rule's requirements.
    for n in root.descendants() {
        if !meets_requirements(&n) {
            return Err(StrictParseError::MissingChild {
                parent: n.kind(),
                range: n.text_range(),
            });
        }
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
