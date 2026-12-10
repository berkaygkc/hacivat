//! The grammar's required-child metadata as Strict reads it (alg/11 :108; R-M5-26 fix round 1
//! of Task 3).
//!
//! `cargo xtask gen-syntax` expands every node rule into its readings
//! ([`SyntaxKind::required_alternatives`]): each an ordered list of required elements (node
//! kinds, categories and token sets, keywords included). [`meets_requirements`] accepts a node
//! when **one** reading is an ordered subsequence of its direct children (greedy leftmost, which
//! is exact for an ordered subsequence). Placeholder nodes (`MISSING_EXPR`, `UNKNOWN_STMT`,
//! `UNKNOWN_ALTER_ACTION`) never satisfy a requirement.

use rowan::Language as _;

use crate::{NodeOrToken, SqlLanguage, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

// ## m5-t43-perf (R-M5-93): the green-tree forms. Strict reads every node of a parse through
// these; the red forms below delegate to them, so both read a tree the same way by
// construction. A green child's kind is read as the red tree reads it
// (`SqlLanguage::kind_from_raw`: an unknown raw kind or a category is `ERROR`).

/// A green node (`rowan::GreenNodeData`): the borrowed form of [`crate::GreenNode`].
pub type GreenNodeData = rowan::GreenNodeData;
/// A green token (`rowan::GreenTokenData`).
pub type GreenTokenData = rowan::GreenTokenData;

/// The kind a red node or token over a green element of raw kind `raw` reports.
pub fn green_kind(raw: rowan::SyntaxKind) -> SyntaxKind {
    SqlLanguage::kind_from_raw(raw)
}

/// One non-trivia direct child, as the checks read it: a node's kind, or a token's kind and
/// text.
#[derive(Clone, Copy)]
enum El<'a> {
    Node(SyntaxKind),
    Token(SyntaxKind, &'a str),
}

/// The non-trivia direct children of `node`, read as the red tree reads them.
fn elements(node: &GreenNodeData) -> impl Iterator<Item = El<'_>> + Clone {
    node.children().filter_map(|c| match c {
        NodeOrToken::Node(n) => Some(El::Node(green_kind(n.kind()))),
        NodeOrToken::Token(t) => {
            let k = green_kind(t.kind());
            (!k.is_trivia()).then(|| El::Token(k, t.text()))
        }
    })
}

/// One required element of a reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Req {
    /// A direct child node this kind or category covers ([`SyntaxKind::covers`]), not a
    /// placeholder.
    Node(SyntaxKind),
    /// A direct child token from this set.
    Token(TokenReq),
}

/// A set of tokens: kinds (punctuation, generic tokens), `WORD`s spelling a keyword (ASCII
/// case-insensitively; never re-cased with locale rules) or `OP`s with an exact text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenReq {
    pub kinds: &'static [SyntaxKind],
    pub keywords: &'static [&'static str],
    pub ops: &'static [&'static str],
}

impl TokenReq {
    /// The set of `kinds`, `keywords` and `ops`.
    pub const fn new(
        kinds: &'static [SyntaxKind],
        keywords: &'static [&'static str],
        ops: &'static [&'static str],
    ) -> TokenReq {
        TokenReq {
            kinds,
            keywords,
            ops,
        }
    }

    /// Whether `t` is in the set.
    pub fn matches(&self, t: &SyntaxToken) -> bool {
        token_matches(t, self.kinds, self.keywords, self.ops)
    }

    /// Whether a token of kind `k` and text `text` is in the set.
    pub fn matches_kind_text(&self, k: SyntaxKind, text: &str) -> bool {
        kind_text_matches(k, text, self.kinds, self.keywords, self.ops)
    }
}

/// Whether `t` is one of `kinds`, a `WORD` spelling one of `keywords` or an `OP` spelling one
/// of `ops`.
pub(crate) fn token_matches(
    t: &SyntaxToken,
    kinds: &[SyntaxKind],
    keywords: &[&str],
    ops: &[&str],
) -> bool {
    kind_text_matches(t.kind(), t.text(), kinds, keywords, ops)
}

/// [`token_matches`] for a token's kind and text.
fn kind_text_matches(
    k: SyntaxKind,
    text: &str,
    kinds: &[SyntaxKind],
    keywords: &[&str],
    ops: &[&str],
) -> bool {
    kinds.contains(&k)
        || (k == SyntaxKind::WORD && keywords.iter().any(|w| text.eq_ignore_ascii_case(w)))
        || (k == SyntaxKind::OP && ops.contains(&text))
}

impl Req {
    /// Whether the direct child `e` satisfies this element.
    pub fn matches(&self, e: &SyntaxElement) -> bool {
        match e {
            NodeOrToken::Node(n) => self.matches_el(El::Node(n.kind())),
            NodeOrToken::Token(t) => self.matches_el(El::Token(t.kind(), t.text())),
        }
    }

    fn matches_el(&self, e: El<'_>) -> bool {
        match (self, e) {
            (Req::Node(k), El::Node(n)) => !n.is_placeholder() && k.covers(n),
            (Req::Token(t), El::Token(k, text)) => t.matches_kind_text(k, text),
            _ => false,
        }
    }
}

/// See [`SyntaxKind::required_alternatives`].
pub fn required_alternatives(kind: SyntaxKind) -> &'static [&'static [Req]] {
    kind.required_alternatives()
}

/// Whether `node` meets its rule's requirements: some reading is an ordered subsequence of its
/// non-trivia direct children. A kind without a rule (`ERROR`, a statement declared ahead
/// without a fragment rule) has no reading and never meets requirements; Strict rejects it.
pub fn meets_requirements(node: &SyntaxNode) -> bool {
    meets_requirements_green(node.green())
}

/// [`meets_requirements`] over a green node (Strict's walk; no red node is built).
pub fn meets_requirements_green(node: &GreenNodeData) -> bool {
    let children = elements(node);
    green_kind(node.kind())
        .required_alternatives()
        .iter()
        .any(|reading| is_subsequence(reading, children.clone()))
}

// ## m5-t04b (named exception, carry M-c from Task 4a's fix round 2): the closed set of
// children. `meets_requirements` checks that a rule's required children are there; this checks
// that nothing else is: a node holding a child its rule never mentions (a `WORD` `DROP` in a
// `SELECT_CORE`, a `DELETE_STMT` under a `WHERE_CLAUSE`) is not its rule's, so Strict rejects
// it.

/// Every direct child a node kind's rule allows: node kinds (typed enums flattened) and one
/// token set over the rule's token literals (`SyntaxKind::allowed_children`, generated).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllowedChildren {
    pub nodes: &'static [SyntaxKind],
    pub tokens: TokenReq,
}

/// Whether every non-trivia direct child of `node` is one its rule allows. A kind without a
/// rule allows nothing (it never passes).
pub fn children_allowed(node: &SyntaxNode) -> bool {
    children_allowed_with(node, &[])
}

/// [`children_allowed`], also allowing the tokens of `extra` (a statement's own `;`).
pub fn children_allowed_with(node: &SyntaxNode, extra: &[SyntaxKind]) -> bool {
    children_allowed_with_green(node.green(), extra)
}

/// [`children_allowed_with`] over a green node (Strict's walk; no red node is built).
pub fn children_allowed_with_green(node: &GreenNodeData, extra: &[SyntaxKind]) -> bool {
    let Some(allowed) = green_kind(node.kind()).allowed_children() else {
        return false;
    };
    elements(node).all(|e| match e {
        El::Node(k) => allowed.nodes.contains(&k),
        El::Token(k, text) => allowed.tokens.matches_kind_text(k, text) || extra.contains(&k),
    })
}

/// Greedy leftmost: each element takes the first child after the previous match it accepts.
fn is_subsequence<'a>(reading: &[Req], mut rest: impl Iterator<Item = El<'a>>) -> bool {
    reading.iter().all(|req| rest.any(|c| req.matches_el(c)))
}
