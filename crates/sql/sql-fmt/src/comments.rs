//! Comment attachment (SQL-FMT-01 step 2; Task 30) and `-- hacivat-format: off/on` regions
//! (step 1).
//!
//! The builders lay a node out as a sequence of **elements** (its child nodes and code tokens);
//! every comment lies in the **gap** between two code tokens. A comment is attached to the gap
//! of the shallowest node in which it lies between two elements: a comment before a node's
//! first code token (or after its last) belongs to the parent's gap, and so on up, so each
//! comment is emitted exactly once, by the node whose two elements it separates. In alg/13's
//! terms a gap's comments are:
//!
//! - **Trailing** (of the element before): the comments on the same line as that element's last
//!   token, up to the first comment that starts a line. A trailing line comment is a line
//!   suffix (printed just before the next line break) and breaks every enclosing group, so the
//!   next line break comes right after it; a trailing block comment stays inline.
//! - **Leading** (of the element after): the rest, from the first comment that starts its own
//!   line. They are printed on their own lines before the element, a blank line before them
//!   kept (at most one).
//! - **Dangling** (inside an otherwise empty construct, `f(/* none */)`): a gap between the
//!   construct's brackets, so the same two rules.
//!
//! A comment no gap holds (before a statement's first code token or after its last, which a
//! statement range cannot hold) is unplaceable: the builder counts the comments it emitted and
//! refuses the statement (`CommentUnplaceable`, left verbatim) when one is missing, rather than
//! dropping it (pgls).
//!
//! Optimizer hints (`/*+ … */`) are trivia in the tree but code for verification. A hint first
//! in its gap (right after its keyword, read by the server) is printed inline after the element
//! before it, even when it was on the next line, so it stays next to its keyword (alg/13
//! SQL-FMT-01 per-dialect hazards). A hint after a comment (ignored by the server) keeps its
//! place after that comment, on its own line when it started one (## m5-t30-fr1, C2): comments
//! and hints never change order within a gap, and `verify` refuses any change in whether a hint
//! is read.

use sql_dialect::DialectCtx;
use sql_lexer::TokenKind;
use sql_syntax::{SyntaxKind, SyntaxToken};
use sql_text::{TextRange, TextSize};

use crate::verify::lex_for;

/// One comment of a gap.
#[derive(Debug, Clone)]
pub(crate) struct Cmt {
    pub token: SyntaxToken,
    /// A line break lies between the code (or comment) before it and it.
    pub own_line: bool,
    /// A blank line lies before it.
    pub blank_before: bool,
    /// A line break lies between it and what follows it.
    pub newline_after: bool,
}

impl Cmt {
    pub fn is_line(&self) -> bool {
        self.token.kind() == SyntaxKind::LINE_COMMENT
    }

    pub fn is_hint(&self) -> bool {
        self.token.kind() == SyntaxKind::HINT_COMMENT
    }
}

/// Whether `kind` is a comment token of the tree (optimizer hints included).
pub(crate) fn is_comment(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT | SyntaxKind::HINT_COMMENT
    )
}

/// The comments between `prev` (a code token, or the start when `None`) and `next` (a code
/// token after it), in order.
pub(crate) fn between(prev: Option<&SyntaxToken>, next: &SyntaxToken) -> Vec<Cmt> {
    // Walk back from `next` to `prev`, collecting the trivia in between.
    let mut trivia = Vec::new();
    let mut cur = next.prev_token();
    while let Some(t) = cur {
        if prev.is_some_and(|p| *p == t) || !t.kind().is_trivia() {
            break;
        }
        cur = t.prev_token();
        trivia.push(t);
    }
    trivia.reverse();
    let mut out = Vec::new();
    // Line breaks since the last code token or comment.
    let mut newlines = 0usize;
    for t in &trivia {
        match t.kind() {
            SyntaxKind::NEWLINE => {
                // A token may hold several line breaks (## m5-t30-fr1: `\n\n` is one token, so
                // the blank line before a comment was lost); a lone `\r` counts too.
                let text = t.text();
                let breaks = text.matches('\n').count() + text.matches('\r').count()
                    - text.matches("\r\n").count();
                if newlines == 0
                    && breaks > 0
                    && let Some(c) = out.last_mut()
                {
                    let c: &mut Cmt = c;
                    c.newline_after = true;
                }
                newlines += breaks.max(1);
            }
            k if is_comment(k) => {
                out.push(Cmt {
                    token: t.clone(),
                    own_line: newlines > 0,
                    blank_before: newlines > 1,
                    newline_after: false,
                });
                newlines = 0;
            }
            _ => {}
        }
    }
    out
}

/// The comments in the subtree of `first..=last` (code tokens) that lie strictly inside it:
/// what a verbatim stretch carries along.
pub(crate) fn count_inside(first: &SyntaxToken, last: &SyntaxToken) -> usize {
    let mut n = 0;
    let mut cur = first.next_token();
    while let Some(t) = cur {
        if t == *last {
            break;
        }
        if is_comment(t.kind()) {
            n += 1;
        }
        cur = t.next_token();
    }
    n
}

/// The `-- hacivat-format: off` … `-- hacivat-format: on` regions of `text` (SQL-FMT-01 step 1):
/// from an `off` line comment to the end of the next `on` comment (or the end of the text). A
/// statement that overlaps one is left verbatim. The marker is a line comment whose body is
/// `hacivat-format: off` (or `on`), ASCII case and blanks around it ignored; `#` comments
/// (MySQL) count too. A text the dialect cannot lex has no region (its statements are not
/// formatted anyway).
pub(crate) fn format_off_regions(text: &str, ctx: &DialectCtx) -> Vec<TextRange> {
    let Ok(lexed) = lex_for(text, ctx) else {
        return Vec::new();
    };
    let marker = |i: usize| -> Option<bool> {
        if lexed.kind(i) != TokenKind::LineComment {
            return None;
        }
        let r = lexed.range(i);
        let body = &text[usize::from(r.start())..usize::from(r.end())];
        let body = body
            .strip_prefix("--")
            .or_else(|| body.strip_prefix('#'))
            .unwrap_or(body)
            .trim();
        let (key, value) = body.split_once(':')?;
        if !key.trim().eq_ignore_ascii_case("hacivat-format") {
            return None;
        }
        match value.trim() {
            v if v.eq_ignore_ascii_case("off") => Some(false),
            v if v.eq_ignore_ascii_case("on") => Some(true),
            _ => None,
        }
    };
    let mut out = Vec::new();
    let mut open: Option<TextSize> = None;
    for i in 0..lexed.len() {
        match (marker(i), open) {
            (Some(false), None) => open = Some(lexed.range(i).start()),
            (Some(true), Some(start)) => {
                out.push(TextRange::new(start, lexed.range(i).end()));
                open = None;
            }
            _ => {}
        }
    }
    if let Some(start) = open {
        let end = TextSize::try_from(text.len()).unwrap_or(TextSize::from(u32::MAX));
        out.push(TextRange::new(start, end));
    }
    out
}
