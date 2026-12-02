//! Parser fold candidates (UI-EDIT-10 step 1; Task 24): the blocks of a statement's tree.
//!
//! - **Parenthesised groups:** a `(` and the `)` that closes it among the same node's children
//!   (`ARG_LIST`, `COLUMN_LIST`, a subquery, `CAST(…)`, a `VALUES` row, …). The candidate runs
//!   from the `(` to the start of the `)`, so the closing line stays visible. A `(` the tree
//!   left unclosed folds nothing. [`FoldCandidateKind::Subquery`] when the group holds a query,
//!   [`FoldCandidateKind::ColumnList`] for column and table-element lists, else
//!   [`FoldCandidateKind::Parens`].
//! - **`CASE … END`** (the expression and the stored-program statement): from `CASE` to the
//!   start of its `END`.
//! - **Compound blocks:** `BEGIN … END` (MySQL/MariaDB stored programs, also under a client
//!   `DELIMITER`; SQLite trigger bodies; any node with a `BEGIN` and its `END` among its
//!   children), `IF … END IF`, `LOOP`, `WHILE`, `REPEAT`: from the opening keyword (after a
//!   label) to the start of the `END`.
//! - **`VALUES` rows:** a `VALUES` list of at least two rows, from the first row's start to the
//!   last row's end (an `INSERT … VALUES` dump folds to its first row).
//!
//! Ranges are offsets of the tree's text. Whether a candidate spans enough lines to fold
//! (`MIN_FOLD_LINES`, R-DF-9) is the editor's question: these are structural candidates. The
//! walk is iterative (`rowan`'s descendants), O(nodes); the caller runs it on a parser stack.

use sql_parser::Parse;
use sql_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use sql_text::TextRange;

/// What a fold candidate covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FoldCandidateKind {
    /// A parenthesised query.
    Subquery,
    /// `CASE … END`.
    CaseExpr,
    /// A column or table-element list.
    ColumnList,
    /// A `VALUES` list's rows.
    ValuesRows,
    /// A compound block (`BEGIN … END`, `IF … END IF`, `LOOP`, `WHILE`, `REPEAT`).
    Block,
    // ## m5-t24
    /// Any other parenthesised group.
    Parens,
}

/// One fold candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FoldCandidate {
    pub range: TextRange,
    pub kind: FoldCandidateKind,
}

/// The fold candidates of `p`, sorted by start (the outer one first on a shared start).
pub fn folding_ranges(p: &Parse) -> Vec<FoldCandidate> {
    folding_ranges_in(&SyntaxNode::new_root(p.green.clone()))
}

/// The fold candidates of the tree under `root` (its offsets): [`folding_ranges`] over a tree
/// the caller holds (the editor's statement trees).
pub fn folding_ranges_in(root: &SyntaxNode) -> Vec<FoldCandidate> {
    let mut out = Vec::new();
    for node in root.descendants() {
        node_candidates(&node, &mut out);
    }
    out.sort_by(|a, b| {
        a.range
            .start()
            .cmp(&b.range.start())
            .then(b.range.end().cmp(&a.range.end()))
    });
    out.dedup_by(|b, a| a.range == b.range);
    out
}

fn word_is(t: &SyntaxToken, w: &str) -> bool {
    t.kind() == SyntaxKind::WORD && t.text().eq_ignore_ascii_case(w)
}

/// The kind of a parenthesised group of `node`'s children.
fn paren_kind(node: &SyntaxNode, open: &SyntaxToken) -> FoldCandidateKind {
    match node.kind() {
        SyntaxKind::COLUMN_LIST
        | SyntaxKind::COLUMN_ALIAS_LIST
        | SyntaxKind::TABLE_ELEMENT_LIST => {
            return FoldCandidateKind::ColumnList;
        }
        _ => {}
    }
    // A query right after the `(`: `(SELECT …)`, `IN (SELECT …)`, a CTE's body.
    let query = open
        .siblings_with_tokens(rowan::Direction::Next)
        .skip(1)
        .find(|el| !el.kind().is_trivia())
        .and_then(NodeOrToken::into_node)
        .is_some_and(|n| {
            matches!(
                n.kind(),
                SyntaxKind::SELECT_STMT
                    | SyntaxKind::VALUES_STMT
                    | SyntaxKind::PAREN_QUERY
                    | SyntaxKind::SET_OPERATION
            )
        });
    if query {
        FoldCandidateKind::Subquery
    } else {
        FoldCandidateKind::Parens
    }
}

fn push(out: &mut Vec<FoldCandidate>, start: TextRange, end: TextRange, kind: FoldCandidateKind) {
    if start.start() < end.start() {
        out.push(FoldCandidate {
            range: TextRange::new(start.start(), end.start()),
            kind,
        });
    }
}

/// The candidates made by `node`'s own children.
fn node_candidates(node: &SyntaxNode, out: &mut Vec<FoldCandidate>) {
    let tokens: Vec<SyntaxToken> = node
        .children_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| !t.kind().is_trivia())
        .collect();
    // Parenthesised groups among the node's own children.
    let mut open: Vec<&SyntaxToken> = Vec::new();
    for t in &tokens {
        match t.kind() {
            SyntaxKind::L_PAREN => open.push(t),
            SyntaxKind::R_PAREN => {
                if let Some(o) = open.pop() {
                    push(out, o.text_range(), t.text_range(), paren_kind(node, o));
                }
            }
            _ => {}
        }
    }
    let last_end = || tokens.iter().rev().find(|t| word_is(t, "END"));
    match node.kind() {
        SyntaxKind::CASE_EXPR | SyntaxKind::CASE_STMT => {
            if let (Some(case), Some(end)) =
                (tokens.iter().find(|t| word_is(t, "CASE")), last_end())
            {
                push(
                    out,
                    case.text_range(),
                    end.text_range(),
                    FoldCandidateKind::CaseExpr,
                );
            }
        }
        SyntaxKind::IF_STMT
        | SyntaxKind::LOOP_STMT
        | SyntaxKind::WHILE_STMT
        | SyntaxKind::REPEAT_STMT => {
            let opener = match node.kind() {
                SyntaxKind::IF_STMT => "IF",
                SyntaxKind::LOOP_STMT => "LOOP",
                SyntaxKind::WHILE_STMT => "WHILE",
                _ => "REPEAT",
            };
            if let (Some(o), Some(end)) = (tokens.iter().find(|t| word_is(t, opener)), last_end()) {
                push(
                    out,
                    o.text_range(),
                    end.text_range(),
                    FoldCandidateKind::Block,
                );
            }
        }
        SyntaxKind::VALUES_STMT => {
            let rows: Vec<SyntaxNode> = node
                .children()
                .filter(|c| c.kind() == SyntaxKind::VALUES_ROW)
                .collect();
            if let [first, .., last] = rows.as_slice() {
                out.push(FoldCandidate {
                    range: TextRange::new(first.text_range().start(), last.text_range().end()),
                    kind: FoldCandidateKind::ValuesRows,
                });
            }
        }
        _ => {
            // `BEGIN … END` among the node's own children: a compound statement, a SQLite
            // trigger body, PostgreSQL's `BEGIN ATOMIC … END`.
            if let (Some(begin), Some(end)) =
                (tokens.iter().find(|t| word_is(t, "BEGIN")), last_end())
                && begin.text_range().start() < end.text_range().start()
            {
                push(
                    out,
                    begin.text_range(),
                    end.text_range(),
                    FoldCandidateKind::Block,
                );
            }
        }
    }
}
