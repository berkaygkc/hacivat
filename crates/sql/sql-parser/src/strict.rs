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
//! `NotOneStatement`, and a statement whose node is not its recorded kind's → `Unparsed`; and
//! where two kinds share a node, the tree must say which one (fix round 2, I-A,
//! [`kind_from_tree`]), else `Unparsed`. A `SOURCE_FILE` anywhere but the root is `Unparsed`
//! (fix round 2, M-d).

use sql_dialect::{DialectCtx, DialectId};
use sql_syntax::{
    GreenNodeData, NodeOrToken, StmtKind, SyntaxKind, SyntaxNode, TextRange, TextSize,
    children_allowed_with_green, green_kind, meets_requirements_green,
};

use crate::{Parse, ParseErrorCode, StrictParseError};

pub(crate) fn validate(p: &Parse, ctx: &DialectCtx) -> Result<StmtKind, StrictParseError> {
    let root = checked_tree(p, None)?;
    pg_literals(&root, ctx)?;
    let mut statements = root.children();
    let (Some(stmt), None) = (statements.next(), statements.next()) else {
        return Err(StrictParseError::NotOneStatement);
    };
    // Every root child node is a statement (ERROR was rejected above), one kind per statement.
    match p.stmt_kinds.as_slice() {
        [kind] if kind.node_kind() == stmt.kind() && kind_from_tree(*kind, &stmt) == *kind => {
            Ok(*kind)
        }
        _ => Err(StrictParseError::Unparsed {
            range: stmt.text_range(),
        }),
    }
}

/// ## m5-t19: on PostgreSQL and the PG-wire dialects, a literal the server's scanner refuses
/// after lexing (`grammar::pg::literals`: E-string and Unicode escapes, `UESCAPE`, an empty
/// quoted name, `$n` past `INT_MAX`) → `LexError` at it.
pub(crate) fn pg_literals(root: &SyntaxNode, ctx: &DialectCtx) -> Result<(), StrictParseError> {
    if !matches!(ctx.id, DialectId::Postgres | DialectId::PgWire(_)) {
        return Ok(());
    }
    match crate::grammar::pg::literals::first_refused(root) {
        Some(range) => Err(StrictParseError::LexError { range }),
        None => Ok(()),
    }
}

/// ## m5-t04b: Strict for a fragment parse (`parse_fragment`, P-2): the same two lines of
/// defence over the fragment's node, whose kind must be `kind` (`EXPR_FRAGMENT`,
/// `SORT_LIST_FRAGMENT`) and the root's only node; the root holds no token but trivia (no `;`).
pub(crate) fn validate_fragment(p: &Parse, kind: SyntaxKind) -> Result<(), StrictParseError> {
    let root = checked_tree(p, Some(kind))?;
    let mut nodes = root.children();
    match (nodes.next(), nodes.next()) {
        (Some(n), None) if n.kind() == kind && p.stmt_kinds.is_empty() => Ok(()),
        _ => Err(StrictParseError::Unparsed {
            range: root.text_range(),
        }),
    }
}

/// The checks every Strict reading shares: the pre-checks, the first line over the whole tree,
/// and the second line over every node. `fragment` is the fragment node's kind for a fragment
/// parse (its root holds that node and trivia only), `None` for a statement parse.
///
/// ## m5-t43-perf (R-M5-93): one preorder walk over the **green** tree; no red node is built
/// for it (the two red walks built a cursor node for every node and token, and the second line
/// collected each node's children again). The first line's first failure in preorder is
/// returned at once, as before. The second line's first failure in preorder (the root's check
/// first, then each node's requirements before its closed set) is remembered and returned only
/// after the first line, `classifier_unsupported` and the recorded errors, so every input
/// answers the same variant at the same range as the two walks did
/// (`two_walks::checked_tree`, test `the_single_walk_answers_as_the_two_walks`).
fn checked_tree(p: &Parse, fragment: Option<SyntaxKind>) -> Result<SyntaxNode, StrictParseError> {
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
    let green: &GreenNodeData = &p.green;
    if green_kind(green.kind()) != SyntaxKind::SOURCE_FILE {
        return Err(StrictParseError::Unparsed {
            range: TextRange::up_to(green.text_len()),
        });
    }
    let mut second: Option<StrictParseError> = None;
    // The root's second-line check: its tokens are the first line's (trivia, and `;` for
    // statements); its nodes must be statements (a fragment's node is checked by the caller).
    if fragment.is_none() {
        let allowed = SyntaxKind::SOURCE_FILE.allowed_children();
        let mut at = TextSize::from(0);
        for c in green.children() {
            if let NodeOrToken::Node(n) = c
                && !allowed.is_some_and(|a| a.nodes.contains(&green_kind(n.kind())))
            {
                second = Some(StrictParseError::Unparsed {
                    range: TextRange::at(at, c.text_len()),
                });
                break;
            }
            at += c.text_len();
        }
    }
    /// A node being walked: its children still to visit, its kind and the next child's offset.
    struct Frame<'g> {
        children: rowan::Children<'g>,
        kind: SyntaxKind,
        at: TextSize,
    }
    let mut stack: Vec<Frame<'_>> = vec![Frame {
        children: green.children(),
        kind: SyntaxKind::SOURCE_FILE,
        at: TextSize::from(0),
    }];
    while let Some(top) = stack.last_mut() {
        let Some(child) = top.children.next() else {
            stack.pop();
            continue;
        };
        let range = TextRange::at(top.at, child.text_len());
        top.at += child.text_len();
        let parent = top.kind;
        let parent_is_root = stack.len() == 1;
        match child {
            NodeOrToken::Node(n) => {
                let k = green_kind(n.kind());
                // The first line: the parse's own record of what it could not read.
                match k {
                    // Only the root may be a SOURCE_FILE (fix round 2, M-d).
                    SyntaxKind::SOURCE_FILE | SyntaxKind::ERROR | SyntaxKind::UNKNOWN_STMT => {
                        return Err(StrictParseError::Unparsed { range });
                    }
                    k if k.is_token() => return Err(StrictParseError::Unparsed { range }),
                    k if k.is_placeholder() => {
                        return Err(StrictParseError::MissingChild { parent, range });
                    }
                    _ => {}
                }
                // The second line, until its first failure: the rule's requirements, then
                // nothing it does not allow (## m5-t04b, carry M-c; a statement's own `;` is
                // its last token).
                if second.is_none() {
                    let extra: &[SyntaxKind] = if parent_is_root && fragment.is_none() {
                        &[SyntaxKind::SEMICOLON]
                    } else {
                        &[]
                    };
                    if !meets_requirements_green(n) {
                        second = Some(StrictParseError::MissingChild { parent: k, range });
                    } else if !children_allowed_with_green(n, extra) {
                        second = Some(StrictParseError::Unparsed { range });
                    }
                }
                stack.push(Frame {
                    children: n.children(),
                    kind: k,
                    at: range.start(),
                });
            }
            NodeOrToken::Token(t) => {
                let k = green_kind(t.kind());
                // A fragment's root holds no `;` (## m5-t04b): one fragment, never two.
                let root_ok = k.is_trivia() || (k == SyntaxKind::SEMICOLON && fragment.is_none());
                if !k.is_token()
                    || matches!(k, SyntaxKind::TOMBSTONE | SyntaxKind::EOF)
                    || (parent_is_root && !root_ok)
                {
                    return Err(StrictParseError::Unparsed { range });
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
    match second {
        Some(e) => Err(e),
        None => Ok(SyntaxNode::new_root(p.green.clone())),
    }
}

/// The two red walks [`checked_tree`] replaced (Task 4a … Task 26), kept as the reference the
/// single walk is tested against.
#[cfg(test)]
mod two_walks {
    use sql_syntax::{NodeOrToken, Req, SyntaxElement, SyntaxKind, SyntaxNode};

    use crate::{Parse, ParseErrorCode, StrictParseError};

    /// `sql_syntax::meets_requirements` as it read red nodes before Task 43.
    fn meets_requirements(node: &SyntaxNode) -> bool {
        let children: Vec<SyntaxElement> = node
            .children_with_tokens()
            .filter(|e| !e.kind().is_trivia())
            .collect();
        node.kind().required_alternatives().iter().any(|reading| {
            let mut rest = children.iter();
            reading.iter().all(|req| {
                rest.any(|c| match (req, c) {
                    (Req::Node(k), NodeOrToken::Node(n)) => {
                        !n.kind().is_placeholder() && k.covers(n.kind())
                    }
                    (Req::Token(t), NodeOrToken::Token(tok)) => t.matches(tok),
                    _ => false,
                })
            })
        })
    }

    /// `sql_syntax::children_allowed_with` as it read red nodes before Task 43.
    fn children_allowed_with(node: &SyntaxNode, extra: &[SyntaxKind]) -> bool {
        let Some(allowed) = node.kind().allowed_children() else {
            return false;
        };
        node.children_with_tokens()
            .filter(|e| !e.kind().is_trivia())
            .all(|e| match e {
                NodeOrToken::Node(n) => allowed.nodes.contains(&n.kind()),
                NodeOrToken::Token(t) => allowed.tokens.matches(&t) || extra.contains(&t.kind()),
            })
    }

    pub(super) fn checked_tree(
        p: &Parse,
        fragment: Option<SyntaxKind>,
    ) -> Result<SyntaxNode, StrictParseError> {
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
                    SyntaxKind::SOURCE_FILE if n != root => {
                        return Err(StrictParseError::Unparsed {
                            range: n.text_range(),
                        });
                    }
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
                    // A fragment's root holds no `;` (## m5-t04b): one fragment, never two.
                    let root_ok =
                        k.is_trivia() || (k == SyntaxKind::SEMICOLON && fragment.is_none());
                    if !k.is_token()
                        || matches!(k, SyntaxKind::TOMBSTONE | SyntaxKind::EOF)
                        || (at_root && !root_ok)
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
        // The second line: every node meets its rule's requirements. A fragment's root is checked
        // by its caller (it holds the fragment node, which no statement rule allows).
        for n in root.descendants() {
            if n == root {
                // The root's tokens were checked above (trivia, and `;` for statements). Its nodes
                // are statements (or, for a fragment, checked by the caller).
                if fragment.is_none()
                    && let Some(c) = root.children().find(|c| {
                        !SyntaxKind::SOURCE_FILE
                            .allowed_children()
                            .is_some_and(|a| a.nodes.contains(&c.kind()))
                    })
                {
                    return Err(StrictParseError::Unparsed {
                        range: c.text_range(),
                    });
                }
                continue;
            }
            if !meets_requirements(&n) {
                return Err(StrictParseError::MissingChild {
                    parent: n.kind(),
                    range: n.text_range(),
                });
            }
            // ## m5-t04b (carry M-c): and holds nothing its rule does not allow; a statement's own
            // `;` is its last token.
            let statement = n.parent().is_some_and(|p| p == root) && fragment.is_none();
            let extra: &[SyntaxKind] = if statement {
                &[SyntaxKind::SEMICOLON]
            } else {
                &[]
            };
            if !children_allowed_with(&n, extra) {
                return Err(StrictParseError::Unparsed {
                    range: n.text_range(),
                });
            }
        }
        Ok(root)
    }
}

/// Whether `node` has a direct child token that is the word `kw` (ASCII case-insensitive).
fn has_word(node: &SyntaxNode, kw: &str) -> bool {
    node.children_with_tokens().any(|e| {
        e.as_token()
            .is_some_and(|t| t.kind() == SyntaxKind::WORD && t.text().eq_ignore_ascii_case(kw))
    })
}

/// The kind the tree of statement `node` shows, for the kinds that share a node with another
/// (fix round 2, I-A): the claimed `kind` is verified, never trusted. Any other kind is
/// answered as it is (its node kind is its own, checked by the caller).
///
/// - `CreateTable` / `CreateTableAs`: a `CREATE_TABLE_AS` child.
/// - `CreateView` / `CreateMaterializedView`: a `MATERIALIZED` token.
/// - `CreateEnumType` / `CreateCompositeType`: an `ENUM` token.
/// - `Insert` / `Replace`: the head token (`INSERT` or `REPLACE`).
/// - `Grant` / `GrantRole`: an `ON` token (privileges on objects).
/// - `Explain` / `Describe`: a statement node as the target (else a table).
pub(crate) fn kind_from_tree(kind: StmtKind, node: &SyntaxNode) -> StmtKind {
    use StmtKind as S;
    match kind {
        S::CreateTable | S::CreateTableAs => {
            if node
                .children()
                .any(|c| c.kind() == SyntaxKind::CREATE_TABLE_AS)
            {
                S::CreateTableAs
            } else {
                S::CreateTable
            }
        }
        S::CreateView | S::CreateMaterializedView => {
            if has_word(node, "MATERIALIZED") {
                S::CreateMaterializedView
            } else {
                S::CreateView
            }
        }
        S::CreateEnumType | S::CreateCompositeType => {
            if has_word(node, "ENUM") {
                S::CreateEnumType
            } else {
                S::CreateCompositeType
            }
        }
        S::Insert | S::Replace => {
            let head = node.children_with_tokens().find_map(|e| {
                e.into_token().filter(|t| {
                    t.kind() == SyntaxKind::WORD
                        && (t.text().eq_ignore_ascii_case("INSERT")
                            || t.text().eq_ignore_ascii_case("REPLACE"))
                })
            });
            match head {
                Some(t) if t.text().eq_ignore_ascii_case("REPLACE") => S::Replace,
                _ => S::Insert,
            }
        }
        S::Grant | S::GrantRole => {
            if has_word(node, "ON") {
                S::Grant
            } else {
                S::GrantRole
            }
        }
        S::Explain | S::Describe => {
            let target_is_statement = node
                .children()
                .any(|c| StmtKind::ALL.iter().any(|k| k.node_kind() == c.kind()));
            if target_is_statement {
                S::Explain
            } else {
                S::Describe
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use rowan::{GreenNodeBuilder, Language};
    use sql_syntax::{SqlLanguage, meets_requirements};

    use super::*;

    /// A tree from a nested description: `N(kind, children)`, `T(kind, text)`.
    enum G {
        N(SyntaxKind, Vec<G>),
        T(SyntaxKind, &'static str),
    }

    fn tree(g: &G) -> SyntaxNode {
        fn go(b: &mut GreenNodeBuilder<'_>, g: &G) {
            match g {
                G::N(k, cs) => {
                    b.start_node(SqlLanguage::kind_to_raw(*k));
                    for c in cs {
                        go(b, c);
                    }
                    b.finish_node();
                }
                G::T(k, t) => b.token(SqlLanguage::kind_to_raw(*k), t),
            }
        }
        let mut b = GreenNodeBuilder::new();
        go(&mut b, g);
        SyntaxNode::new_root(b.finish())
    }

    fn w(t: &'static str) -> G {
        G::T(SyntaxKind::WORD, t)
    }

    /// Each shared-node pair, both ways: the tree decides, whichever of the two is claimed.
    #[test]
    fn the_tree_decides_every_shared_node_pair_both_ways() {
        use G::N;
        use StmtKind as S;
        use SyntaxKind as K;
        let qn = || {
            N(
                K::QUALIFIED_NAME,
                vec![N(K::NAME_REF, vec![G::T(K::IDENT, "t")])],
            )
        };
        let cases: Vec<(G, G, [S; 2])> = vec![
            (
                N(K::CREATE_TABLE_STMT, vec![w("CREATE"), w("TABLE"), qn()]),
                N(
                    K::CREATE_TABLE_STMT,
                    vec![
                        w("CREATE"),
                        w("TABLE"),
                        qn(),
                        N(K::CREATE_TABLE_AS, vec![w("AS")]),
                    ],
                ),
                [S::CreateTable, S::CreateTableAs],
            ),
            (
                N(K::CREATE_VIEW_STMT, vec![w("CREATE"), w("VIEW")]),
                N(
                    K::CREATE_VIEW_STMT,
                    vec![w("CREATE"), w("materialized"), w("VIEW")],
                ),
                [S::CreateView, S::CreateMaterializedView],
            ),
            (
                N(
                    K::CREATE_TYPE_STMT,
                    vec![w("CREATE"), w("TYPE"), w("AS"), w("ENUM")],
                ),
                N(K::CREATE_TYPE_STMT, vec![w("CREATE"), w("TYPE"), w("AS")]),
                [S::CreateEnumType, S::CreateCompositeType],
            ),
            (
                N(
                    K::INSERT_STMT,
                    vec![N(K::WITH_CLAUSE, vec![w("WITH")]), w("INSERT"), w("INTO")],
                ),
                N(K::INSERT_STMT, vec![w("replace"), w("INTO")]),
                [S::Insert, S::Replace],
            ),
            (
                N(
                    K::GRANT_STMT,
                    vec![w("GRANT"), w("SELECT"), w("ON"), w("TO")],
                ),
                N(K::GRANT_STMT, vec![w("GRANT"), w("r"), w("TO")]),
                [S::Grant, S::GrantRole],
            ),
            (
                N(
                    K::EXPLAIN_STMT,
                    vec![w("EXPLAIN"), N(K::SELECT_STMT, vec![w("SELECT")])],
                ),
                N(K::EXPLAIN_STMT, vec![w("DESCRIBE"), qn()]),
                [S::Explain, S::Describe],
            ),
        ];
        for (first, second, [a, b]) in cases {
            let (first, second) = (tree(&first), tree(&second));
            for claimed in [a, b] {
                assert_eq!(
                    kind_from_tree(claimed, &first),
                    a,
                    "{claimed:?} on {first:?}"
                );
                assert_eq!(
                    kind_from_tree(claimed, &second),
                    b,
                    "{claimed:?} on {second:?}"
                );
            }
        }
        // Kinds with a node of their own are answered as they are.
        let t = tree(&N(K::DELETE_STMT, vec![w("DELETE")]));
        assert_eq!(kind_from_tree(S::Delete, &t), S::Delete);
    }

    /// Fix round 2, M-a/M-b (`core.ungram`, regenerated): a `BEGIN` without transaction modes
    /// meets its requirements; an empty `LITERAL` does not.
    #[test]
    fn plain_begin_meets_its_requirements_and_an_empty_literal_does_not() {
        use G::N;
        use SyntaxKind as K;
        assert!(meets_requirements(&tree(&N(
            K::BEGIN_STMT,
            vec![w("BEGIN")]
        ))));
        assert!(meets_requirements(&tree(&N(
            K::BEGIN_STMT,
            vec![w("START"), G::T(K::WHITESPACE, " "), w("TRANSACTION")]
        ))));
        assert!(!meets_requirements(&tree(&N(K::LITERAL, vec![]))));
        assert!(meets_requirements(&tree(&N(
            K::LITERAL,
            vec![G::T(K::STRING, "'a'")]
        ))));
    }

    /// A rule (not through the dispatch, so no row checks it) that builds `CREATE TABLE … AS
    /// SELECT` and answers `CreateTable` is rejected; answering `CreateTableAs` passes.
    #[test]
    fn a_ctas_tree_answered_as_create_table_is_rejected() {
        use crate::parser::{Parser, parse_with};
        use crate::{Limits, ParseMode};
        use SyntaxKind as K;
        fn build(p: &mut Parser<'_>) {
            p.bump(); // CREATE
            p.bump(); // TABLE
            let q = p.start();
            let n = p.start();
            p.bump_remap(K::IDENT);
            n.complete(p, K::NAME_REF);
            q.complete(p, K::QUALIFIED_NAME);
            let a = p.start();
            p.bump(); // AS
            let st = p.start();
            let core = p.start();
            p.bump(); // SELECT
            let list = p.start();
            let t = p.start();
            let l = p.start();
            p.bump(); // 1
            l.complete(p, K::LITERAL);
            t.complete(p, K::TARGET);
            list.complete(p, K::TARGET_LIST);
            core.complete(p, K::SELECT_CORE);
            st.complete(p, K::SELECT_STMT);
            a.complete(p, K::CREATE_TABLE_AS);
        }
        fn lying(p: &mut Parser<'_>) -> StmtKind {
            build(p);
            StmtKind::CreateTable
        }
        fn honest(p: &mut Parser<'_>) -> StmtKind {
            build(p);
            StmtKind::CreateTableAs
        }
        let ctx = DialectCtx::new(sql_dialect::DialectId::Postgres, None);
        let run = move |rule: crate::parser::StmtFn| {
            sql_text::stack::spawn_big_stack("t04a-ctas".into(), move || {
                let p = parse_with(
                    "CREATE TABLE t AS SELECT 1",
                    &ctx,
                    ParseMode::Strict,
                    Limits::STRICT,
                    rule,
                );
                validate(&p, &ctx)
            })
            .unwrap()
            .join()
            .unwrap()
        };
        let lie = run(lying);
        assert!(
            matches!(lie, Err(StrictParseError::Unparsed { .. })),
            "{lie:?}"
        );
        assert_eq!(run(honest), Ok(StmtKind::CreateTableAs));
    }
}

// ## m5-t43-perf: the single green walk against the two red walks it replaced, and the literal
// pre-check against the full scan, on every corpus statement of the parser and the read corpora
// (Strict and Tolerant parses, statement and fragment readings) and on random trees.
#[cfg(test)]
mod single_walk_tests {
    use std::path::{Path, PathBuf};

    use proptest::prelude::*;
    use rowan::GreenNodeBuilder;
    use sql_dialect::{DialectCtx, DialectId};
    use sql_syntax::{GreenNode, SyntaxKind, SyntaxNode, TextRange, TextSize};

    use super::{checked_tree, two_walks};
    use crate::grammar::pg::literals::{first_refused, first_refused_scan};
    use crate::{Limits, Parse, ParseErrorCode, ParseMode, SyntaxError, parse_statement};

    /// Both readings of `p`, as a statement and as an expression fragment, answer alike; and the
    /// literal pre-check answers as the scan does on the tree.
    fn same(p: &Parse, what: &str) {
        for fragment in [None, Some(SyntaxKind::EXPR_FRAGMENT)] {
            let new = checked_tree(p, fragment).map(|_| ());
            let old = two_walks::checked_tree(p, fragment).map(|_| ());
            assert_eq!(new, old, "{what} (fragment {fragment:?})");
        }
        let root = SyntaxNode::new_root(p.green.clone());
        assert_eq!(first_refused(&root), first_refused_scan(&root), "{what}");
    }

    fn dialects_of(path: &Path) -> Vec<DialectId> {
        let s = path.to_string_lossy();
        if s.contains("/pg") {
            vec![DialectId::Postgres]
        } else if s.contains("/mariadb") {
            vec![DialectId::MariaDb]
        } else if s.contains("/mysql") {
            vec![DialectId::MySql, DialectId::MariaDb]
        } else if s.contains("/sqlite") {
            vec![DialectId::Sqlite]
        } else {
            vec![DialectId::Postgres, DialectId::MySql, DialectId::Sqlite]
        }
    }

    fn files(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                files(&p, out);
            } else if matches!(p.extension().and_then(|x| x.to_str()), Some("txt" | "sql")) {
                out.push(p);
            }
        }
    }

    /// Every statement text of a corpus file: a golden case's SQL (before `----`), a probe
    /// line's statement, a `.sql` file's statements.
    fn texts(path: &Path, ctx: &DialectCtx) -> Vec<String> {
        let src = std::fs::read_to_string(path).unwrap();
        if path.extension().and_then(|x| x.to_str()) == Some("sql") {
            return sql_testkit::golden::ide::statements(&src, ctx)
                .into_iter()
                .map(|r| src[r].to_owned())
                .collect();
        }
        if let Some((sql, _)) = src.split_once("\n----\n") {
            return vec![sql.to_owned()];
        }
        src.lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once('\t'))
            .map(|(_, s)| s.replace("\\n", "\n"))
            .collect()
    }

    #[test]
    fn the_single_walk_answers_as_the_two_walks() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut paths = Vec::new();
        files(&root.join("tests/golden"), &mut paths);
        files(&root.join("../sql-testkit/corpus/parse"), &mut paths);
        files(&root.join("../sql-testkit/corpus/read"), &mut paths);
        paths.sort();
        let n = sql_text::stack::spawn_big_stack("t43-single-walk".into(), move || {
            let mut n = 0usize;
            for path in &paths {
                for d in dialects_of(path) {
                    let ctx = DialectCtx::new(d, None);
                    for text in texts(path, &ctx) {
                        // As written, with its own `;`, and as two statements.
                        let variants =
                            [text.clone(), format!("{text};"), format!("{text}; {text}")];
                        for text in &variants {
                            for (mode, limits) in [
                                (ParseMode::Strict, Limits::STRICT),
                                (ParseMode::Tolerant, Limits::EDITOR),
                            ] {
                                let p = parse_statement(text, &ctx, mode, limits);
                                same(&p, &format!("{} {d:?} {mode:?}: {text:?}", path.display()));
                                n += 1;
                            }
                        }
                    }
                }
            }
            n
        })
        .unwrap()
        .join()
        .unwrap();
        // An empty walk would prove nothing.
        assert!(n > 5_000, "{n} parses compared");
    }

    /// A random tree: raw kinds of every `SyntaxKind` (token kinds as nodes and node kinds as
    /// tokens included), a raw value no kind has; texts with the literals the PostgreSQL
    /// pre-check looks for.
    #[derive(Debug, Clone)]
    enum R {
        N(u16, Vec<R>),
        T(u16, &'static str),
    }

    const TEXTS: &[&str] = &[
        "SELECT",
        "select",
        "FROM",
        "AS",
        "x",
        "1",
        ";",
        "(",
        ")",
        ",",
        "+",
        " ",
        "\n",
        "-- c\n",
        "'a'",
        "E'\\u12'",
        "e'ok'",
        "U&'\\0041'",
        "U&\"\"",
        "\"\"",
        "\"a\"",
        "$1",
        "$99999999999",
        "UESCAPE",
        "NOT",
        "NULL",
    ];

    fn raw_kind() -> impl Strategy<Value = u16> {
        let all: Vec<u16> = SyntaxKind::ALL.iter().map(|k| *k as u16).collect();
        let hot: Vec<u16> = [
            SyntaxKind::SOURCE_FILE,
            SyntaxKind::SELECT_STMT,
            SyntaxKind::SELECT_CORE,
            SyntaxKind::TARGET_LIST,
            SyntaxKind::TARGET,
            SyntaxKind::LITERAL,
            SyntaxKind::ERROR,
            SyntaxKind::UNKNOWN_STMT,
            SyntaxKind::MISSING_EXPR,
            SyntaxKind::WORD,
            SyntaxKind::STRING,
            SyntaxKind::QUOTED_IDENT,
            SyntaxKind::UNICODE_QUOTED_IDENT,
            SyntaxKind::POSITIONAL_PARAM,
            SyntaxKind::SEMICOLON,
            SyntaxKind::WHITESPACE,
            SyntaxKind::EXPR_FRAGMENT,
        ]
        .iter()
        .map(|k| *k as u16)
        .collect();
        prop_oneof![
            4 => proptest::sample::select(hot),
            3 => proptest::sample::select(all),
            1 => Just(u16::MAX),
        ]
    }

    fn tree() -> impl Strategy<Value = R> {
        let leaf = (raw_kind(), proptest::sample::select(TEXTS)).prop_map(|(k, t)| R::T(k, t));
        leaf.prop_recursive(4, 40, 5, |inner| {
            (raw_kind(), prop::collection::vec(inner, 0..5)).prop_map(|(k, c)| R::N(k, c))
        })
    }

    /// `children` under a root of raw kind `root`.
    fn build(root: u16, children: &[R]) -> GreenNode {
        fn go(b: &mut GreenNodeBuilder<'_>, r: &R) {
            match r {
                R::N(k, cs) => {
                    b.start_node(rowan::SyntaxKind(*k));
                    for c in cs {
                        go(b, c);
                    }
                    b.finish_node();
                }
                R::T(k, t) => b.token(rowan::SyntaxKind(*k), t),
            }
        }
        let mut b = GreenNodeBuilder::new();
        b.start_node(rowan::SyntaxKind(root));
        for c in children {
            go(&mut b, c);
        }
        b.finish_node();
        b.finish()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4_000))]

        #[test]
        fn random_trees_answer_as_the_two_walks(
            children in prop::collection::vec(tree(), 0..4),
            root in prop_oneof![
                5 => Just(SyntaxKind::SOURCE_FILE as u16),
                1 => raw_kind(),
            ],
            unsupported in proptest::option::of(0u32..8),
            error in proptest::option::of(0u32..8),
        ) {
            let range = |at: u32| TextRange::empty(TextSize::from(at));
            let p = Parse {
                green: build(root, &children),
                errors: error
                    .map(|at| SyntaxError {
                        range: range(at),
                        code: ParseErrorCode::UnexpectedToken,
                        args: Default::default(),
                    })
                    .into_iter()
                    .collect(),
                limits_hit: None,
                expected_at_marker: None,
                stmt_kinds: Vec::new(),
                classifier_unsupported: unsupported.map(range).into_iter().collect(),
            };
            same(&p, &format!("{root} {children:?}"));
        }
    }
}
