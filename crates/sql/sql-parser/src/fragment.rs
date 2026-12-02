//! The fragment entry (P-2: M6's `ExprValidator` for WHERE / ORDER BY text; M5 Task 4b).
//!
//! [`parse_fragment`] reads the text as one fragment: `SOURCE_FILE { EXPR_FRAGMENT { Expr } }`
//! for [`Fragment::Expr`] (the dialect's expression rule, `crate::expr`), `SOURCE_FILE {
//! SORT_LIST_FRAGMENT { SORT_ITEM (',' SORT_ITEM)* } }` for [`Fragment::SortList`] (the ORDER
//! BY item list without its keywords). There is no statement list: anything the rule leaves
//! over, a `;` included, is one `ERROR` node with `UnexpectedToken`, so a fragment never holds a
//! second statement (`a = 1; DROP TABLE t` is an error, not two statements).
//!
//! [`validate_fragment`] is the fragment's Strict check: the statement checks' two lines of
//! defence (no `ERROR`, placeholder or recorded error; every node meets its rule), the root's
//! one node is the fragment's, and the root holds no `;`. It also rejects a line comment that
//! no line feed (`\n`) follows (fix round 1, M2: a lone `\r` is a line end to some lexers
//! only), and a block comment left open at the end (SQLite's lexer takes one): a caller splices the fragment into a statement (`WHERE <fragment> LIMIT 100`),
//! and such a comment would hide what follows it. It checks syntax
//! only: a fragment may hold subqueries and function calls, which the caller's classifier
//! judges. `validate_strict` rejects a fragment parse (it is not a statement).

use sql_dialect::DialectCtx;
use sql_syntax::{SyntaxKind, SyntaxNode};

use crate::grammar::core::{expr_or_missing, select};
use crate::parser::{Parser, parse_fragment_with};
use crate::{Limits, Parse, ParseMode, StrictParseError};

/// What a fragment is parsed as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fragment {
    /// One expression (a `WHERE` filter).
    Expr,
    /// A sort list (an `ORDER BY` without the keywords).
    SortList,
}

impl Fragment {
    /// The node a fragment of this kind is under the root.
    pub fn node_kind(self) -> SyntaxKind {
        match self {
            Fragment::Expr => SyntaxKind::EXPR_FRAGMENT,
            Fragment::SortList => SyntaxKind::SORT_LIST_FRAGMENT,
        }
    }
}

/// Parses `text` as `frag`. Callers hop to the parse pool first.
pub fn parse_fragment(
    text: &str,
    frag: Fragment,
    ctx: &DialectCtx,
    mode: ParseMode,
    limits: Limits,
) -> Parse {
    let rule = match frag {
        Fragment::Expr => expr_fragment as fn(&mut Parser<'_>),
        Fragment::SortList => sort_list_fragment,
    };
    parse_fragment_with(text, ctx, mode, limits, rule)
}

fn expr_fragment(p: &mut Parser<'_>) {
    let m = p.start();
    expr_or_missing(p);
    m.complete(p, SyntaxKind::EXPR_FRAGMENT);
}

fn sort_list_fragment(p: &mut Parser<'_>) {
    let m = p.start();
    select::sort_items(p);
    m.complete(p, SyntaxKind::SORT_LIST_FRAGMENT);
}

/// Whether the text right after the comment `t` starts with a line feed (`\n` or `\r\n`, in
/// one newline token or a `\r` token then a `\n` one).
fn line_feed_follows(t: &sql_syntax::SyntaxToken) -> bool {
    let Some(n) = t.next_token().filter(|n| n.kind() == SyntaxKind::NEWLINE) else {
        return false;
    };
    let text = n.text();
    if text.starts_with('\n') || text.starts_with("\r\n") {
        return true;
    }
    text == "\r"
        && n.next_token()
            .is_some_and(|m| m.kind() == SyntaxKind::NEWLINE && m.text().starts_with('\n'))
}

/// Whether `p` (from [`parse_fragment`] with `frag`) is a fragment the Strict reader accepts.
pub fn validate_fragment(
    p: &Parse,
    frag: Fragment,
    ctx: &DialectCtx,
) -> Result<(), StrictParseError> {
    crate::strict::validate_fragment(p, frag.node_kind())?;
    // ## m5-t19: the scanner's literal checks (PostgreSQL), as for a statement.
    crate::strict::pg_literals(&SyntaxNode::new_root(p.green.clone()), ctx)?;
    // A line comment no line feed follows (a lone `\r` ends one for some lexers only: ##
    // m5-t04b-fr1, M2), or a block comment left open at its end (SQLite's lexer accepts one),
    // would hide what a caller splices after the fragment.
    let root = SyntaxNode::new_root(p.green.clone());
    for t in root
        .descendants_with_tokens()
        .filter_map(sql_syntax::NodeOrToken::into_token)
    {
        let hides = match t.kind() {
            SyntaxKind::LINE_COMMENT => !line_feed_follows(&t),
            SyntaxKind::BLOCK_COMMENT | SyntaxKind::HINT_COMMENT => {
                t.text().len() < 4 || !t.text().ends_with("*/")
            }
            _ => false,
        };
        if hides {
            return Err(StrictParseError::Unparsed {
                range: t.text_range(),
            });
        }
    }
    Ok(())
}
