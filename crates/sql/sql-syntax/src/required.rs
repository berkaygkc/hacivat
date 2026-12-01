//! The grammar's required-child metadata as Strict reads it (alg/11 :108; R-M5-26 fix round 1
//! of Task 3).
//!
//! `cargo xtask gen-syntax` expands every node rule into its readings
//! ([`SyntaxKind::required_alternatives`]): each an ordered list of required elements (node
//! kinds, categories and token sets, keywords included). [`meets_requirements`] accepts a node
//! when **one** reading is an ordered subsequence of its direct children (greedy leftmost, which
//! is exact for an ordered subsequence). Placeholder nodes (`MISSING_EXPR`, `UNKNOWN_STMT`,
//! `UNKNOWN_ALTER_ACTION`) never satisfy a requirement.

use crate::{NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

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
}

/// Whether `t` is one of `kinds`, a `WORD` spelling one of `keywords` or an `OP` spelling one
/// of `ops`.
pub(crate) fn token_matches(
    t: &SyntaxToken,
    kinds: &[SyntaxKind],
    keywords: &[&str],
    ops: &[&str],
) -> bool {
    let k = t.kind();
    kinds.contains(&k)
        || (k == SyntaxKind::WORD && keywords.iter().any(|w| t.text().eq_ignore_ascii_case(w)))
        || (k == SyntaxKind::OP && ops.contains(&t.text()))
}

impl Req {
    /// Whether the direct child `e` satisfies this element.
    pub fn matches(&self, e: &SyntaxElement) -> bool {
        match (self, e) {
            (Req::Node(k), NodeOrToken::Node(n)) => {
                !n.kind().is_placeholder() && k.covers(n.kind())
            }
            (Req::Token(t), NodeOrToken::Token(tok)) => t.matches(tok),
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
    let children: Vec<SyntaxElement> = node
        .children_with_tokens()
        .filter(|e| !e.kind().is_trivia())
        .collect();
    node.kind()
        .required_alternatives()
        .iter()
        .any(|reading| is_subsequence(reading, &children))
}

/// Greedy leftmost: each element takes the first child after the previous match it accepts.
fn is_subsequence(reading: &[Req], children: &[SyntaxElement]) -> bool {
    let mut rest = children.iter();
    reading.iter().all(|req| rest.any(|c| req.matches(c)))
}
