//! Helpers for Task 4b's core-grammar tests: dialect contexts, big-stack parsing, a compact
//! s-expression printer for expressions and an indented tree dump.
#![allow(dead_code)]

use rowan::WalkEvent;
use sql_dialect::{DialectCtx, DialectId, LexModes};
use sql_parser::{
    Fragment, Limits, Parse, ParseErrorCode, ParseMode, parse_fragment, parse_statement,
};
use sql_syntax::{NodeOrToken, SyntaxKind as K, SyntaxNode};

pub fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

pub fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, None)
}

pub fn mariadb() -> DialectCtx {
    DialectCtx::new(DialectId::MariaDb, None)
}

pub fn sqlite() -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, None)
}

/// MySQL with session modes.
pub fn mysql_with(pipes_as_concat: bool, high_not_precedence: bool) -> DialectCtx {
    DialectCtx {
        modes: LexModes {
            pipes_as_concat,
            high_not_precedence,
            ..LexModes::default_for(DialectId::MySql)
        },
        ..mysql()
    }
}

/// Runs `f` on a big-stack thread (every parse belongs on one, R-M5-25).
pub fn big<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    sql_text::stack::spawn_big_stack("t04b-test".into(), f)
        .unwrap()
        .join()
        .unwrap()
}

/// `parse_statement` on a big-stack thread.
pub fn parse_on(text: &str, ctx: DialectCtx, mode: ParseMode, limits: Limits) -> Parse {
    let text = text.to_string();
    big(move || parse_statement(&text, &ctx, mode, limits))
}

/// A Tolerant editor parse on a big-stack thread.
pub fn tolerant(text: &str, ctx: DialectCtx) -> Parse {
    parse_on(text, ctx, ParseMode::Tolerant, Limits::EDITOR)
}

/// A Strict parse with Strict limits on a big-stack thread.
pub fn strict(text: &str, ctx: DialectCtx) -> Parse {
    parse_on(text, ctx, ParseMode::Strict, Limits::STRICT)
}

/// `parse_fragment` on a big-stack thread.
pub fn fragment(text: &str, frag: Fragment, ctx: DialectCtx, mode: ParseMode) -> Parse {
    let text = text.to_string();
    let limits = match mode {
        ParseMode::Strict => Limits::STRICT,
        _ => Limits::EDITOR,
    };
    big(move || parse_fragment(&text, frag, &ctx, mode, limits))
}

pub fn root(p: &Parse) -> SyntaxNode {
    SyntaxNode::new_root(p.green.clone())
}

/// The tree keeps every byte.
pub fn assert_lossless(p: &Parse, text: &str) {
    assert!(root(p).text() == text, "the tree lost or changed text");
}

pub fn has_error(p: &Parse, code: ParseErrorCode) -> bool {
    p.errors.iter().any(|e| e.code == code)
}

pub fn codes(p: &Parse) -> Vec<ParseErrorCode> {
    p.errors.iter().map(|e| e.code).collect()
}

/// The text of the error `code` (the token it sits on; empty at the end).
pub fn error_text(p: &Parse, text: &str, code: ParseErrorCode) -> Option<String> {
    p.errors
        .iter()
        .find(|e| e.code == code)
        .map(|e| text[usize::from(e.range.start())..usize::from(e.range.end())].to_string())
}

/// The first descendant of kind `k`.
pub fn find(node: &SyntaxNode, k: K) -> Option<SyntaxNode> {
    node.descendants().find(|n| n.kind() == k)
}

/// Every descendant of kind `k`.
pub fn find_all(node: &SyntaxNode, k: K) -> Vec<SyntaxNode> {
    node.descendants().filter(|n| n.kind() == k).collect()
}

/// The node's text with runs of whitespace collapsed.
pub fn compact(n: &SyntaxNode) -> String {
    n.text()
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_expr_kind(k: K) -> bool {
    K::EXPR.covers(k)
}

/// The direct expression children of `n`.
pub fn expr_children(n: &SyntaxNode) -> Vec<SyntaxNode> {
    n.children().filter(|c| is_expr_kind(c.kind())).collect()
}

/// The node's direct word and operator tokens, words in upper case, joined by spaces.
fn direct_tokens(n: &SyntaxNode) -> String {
    n.children_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .filter(|t| matches!(t.kind(), K::WORD | K::OP))
        .map(|t| t.text().to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A compact s-expression of an expression tree: `+(1,*(2,^(3,2)))`, `AND(NOT(=(a,b)),c)`,
/// `CAST(x,int)`, `BETWEEN(a,1,2)`, `IN(a,1,2)`, `LIKE(a,b)`, `IS NULL(a)`, `ISNULL(x)`,
/// `COLLATE(x,c)`, `(x)`, `<missing>`; a flat chain with mixed operators is `+|-(a,b,c)`.
pub fn sexpr(n: &SyntaxNode) -> String {
    let args = |n: &SyntaxNode| {
        expr_children(n)
            .iter()
            .map(sexpr)
            .collect::<Vec<_>>()
            .join(",")
    };
    match n.kind() {
        K::BIN_EXPR => {
            let ops: Vec<String> = n
                .children()
                .filter(|c| c.kind() == K::BIN_OP)
                .map(|o| direct_tokens(&o))
                .collect();
            let mut uniq = ops.clone();
            uniq.dedup();
            let label = if uniq.len() == 1 {
                uniq[0].clone()
            } else {
                ops.join("|")
            };
            format!("{label}({})", args(n))
        }
        K::PREFIX_EXPR => format!("{}({})", direct_tokens(n), args(n)),
        K::PAREN_EXPR => format!("({})", args(n)),
        K::ROW_EXPR => format!("ROW({})", args(n)),
        K::CAST_EXPR => {
            let types: Vec<String> = n
                .children()
                .filter(|c| c.kind() == K::TYPE_REF)
                .map(|t| compact(&t))
                .collect();
            format!("CAST({},{})", args(n), types.join(","))
        }
        K::BETWEEN_EXPR | K::LIKE_EXPR | K::IN_EXPR | K::IS_EXPR | K::POSTFIX_EXPR => {
            let mut label = direct_tokens(n);
            if n.kind() == K::BETWEEN_EXPR {
                label = label.replace(" AND", "");
            }
            let mut parts: Vec<String> = expr_children(n).iter().map(sexpr).collect();
            if n.kind() == K::IN_EXPR {
                // The list's tokens are the IN_EXPR's own; a subquery is one child.
                if let Some(s) = n.children().find(|c| c.kind() == K::SUBQUERY_EXPR) {
                    parts.push(format!("({})", compact(&s)));
                }
            }
            if n.kind() == K::LIKE_EXPR && label.contains("ESCAPE") {
                label = label.replace(" ESCAPE", "");
                let e = parts.pop().unwrap_or_default();
                parts.push(format!("ESCAPE {e}"));
            }
            format!("{label}({})", parts.join(","))
        }
        K::COLLATE_EXPR => {
            let names: Vec<String> = n
                .children()
                .filter(|c| c.kind() == K::QUALIFIED_NAME)
                .map(|c| compact(&c))
                .collect();
            format!("COLLATE({},{})", args(n), names.join(","))
        }
        K::MISSING_EXPR => "<missing>".to_string(),
        K::QUANTIFIED_EXPR => {
            let op = n
                .children()
                .find(|c| c.kind() == K::BIN_OP)
                .map(|o| direct_tokens(&o))
                .unwrap_or_default();
            format!("{op} QUANT({})", args(n))
        }
        _ => compact(n),
    }
}

/// The first target expression of the first statement (`SELECT <expr>`).
pub fn target_expr(p: &Parse) -> SyntaxNode {
    let target = find(&root(p), K::TARGET).expect("a target");
    target
        .children()
        .find(|c| is_expr_kind(c.kind()))
        .expect("an expression")
}

/// `SELECT <expr>` parsed in `ctx` and printed with [`sexpr`]; errors are appended as
/// ` !Code` so a test sees them.
pub fn shape(expr: &str, ctx: DialectCtx) -> String {
    let p = tolerant(&format!("SELECT {expr}"), ctx);
    let mut s = sexpr(&target_expr(&p));
    for e in &p.errors {
        s.push_str(&format!(" !{:?}", e.code));
    }
    s
}

/// An indented dump of the tree (kinds and tokens), for failure messages.
pub fn dump(n: &SyntaxNode) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for e in n.preorder_with_tokens() {
        match e {
            WalkEvent::Enter(NodeOrToken::Node(n)) => {
                out.push_str(&format!("{}{:?}\n", "  ".repeat(depth), n.kind()));
                depth += 1;
            }
            WalkEvent::Enter(NodeOrToken::Token(t)) => {
                if !t.kind().is_trivia() {
                    out.push_str(&format!(
                        "{}{:?} {:?}\n",
                        "  ".repeat(depth),
                        t.kind(),
                        t.text()
                    ));
                }
            }
            WalkEvent::Leave(NodeOrToken::Node(_)) => depth -= 1,
            WalkEvent::Leave(NodeOrToken::Token(_)) => {}
        }
    }
    out
}

/// The tree's depth (nodes, root included), walked iteratively.
pub fn tree_depth(p: &Parse) -> usize {
    let (mut depth, mut max) = (0usize, 0usize);
    for e in root(p).preorder() {
        match e {
            WalkEvent::Enter(_) => {
                depth += 1;
                max = max.max(depth);
            }
            WalkEvent::Leave(_) => depth -= 1,
        }
    }
    max
}
