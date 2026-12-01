//! The build phase (alg/11 PARSE-02 step 3): events to a lossless green tree, with the trivia
//! rules.
//!
//! - The root is `SOURCE_FILE`. A node starts and ends at a significant token: trivia before a
//!   node's first token or after its last one belongs to the parent, and trivia inside a node
//!   stays between its children (the formatter attaches comments itself, SQL-FMT-01).
//! - **Statements** (the root's child nodes, `ERROR` excepted) take two kinds of trivia:
//!   comments directly above them (a run of comments with no blank line between them and the
//!   statement; the whitespace and line breaks inside the run come along), and the comments on
//!   the line of their last token (`;` or not) when nothing but trivia follows on that line.
//! - Trivia after the last significant token is the root's.
//! - Significant tokens the events left (a guard's abort, a hard stop) are one `ERROR` node in
//!   the root; trivia is never dropped. A token event over several joint tokens is one green
//!   token.
//! - **Tree depth backstop:** no tree is deeper than `limits::MAX_TREE_DEPTH` nodes. A node that would
//!   be deeper is not opened (its children go to the deepest open node, so the text stays
//!   whole) and the parse reports `TooDeep`. rowan drops a green tree recursively, one frame per
//!   level, wherever its last reference goes (measured on `m5-t04a`: about 365 bytes a level in
//!   debug, about 78 in release), so a 100,000-deep left-associative chain would overflow any
//!   thread when it is dropped; at 4,096 levels a tree drops on a 2 MiB thread in debug and on a
//!   512 KiB one in release.

use rowan::{GreenNode, GreenToken, Language, NodeOrToken};
use smallvec::SmallVec;
use sql_syntax::{SqlLanguage, SyntaxKind};
use sql_text::{TextRange, TextSize};

use crate::event::{Event, NO_ARGS};
use crate::limits::MAX_TREE_DEPTH;
use crate::parser::{Input, ParserOutput, limit_code};
use crate::{LimitKind, Parse, ParseErrorCode, SyntaxError};

/// Builds green nodes directly (`GreenNode::new`), without `rowan::GreenNodeBuilder`'s node
/// cache: that cache hashes a cached node (three children or fewer) recursively over its subtree
/// and rehashes every cached node when its table grows, so a deep `a+a+a…` chain costs time
/// quadratic in its depth and recursion as deep as the tree (Task 3's finding, ADR 0010
/// `m5-t03`). Nothing here recurses; identical subtrees are simply not shared.
#[derive(Default)]
struct TreeBuilder {
    stack: Vec<(rowan::SyntaxKind, Vec<NodeOrToken<GreenNode, GreenToken>>)>,
    root: Option<GreenNode>,
}

impl TreeBuilder {
    fn start_node(&mut self, kind: rowan::SyntaxKind) {
        self.stack.push((kind, Vec::new()));
    }

    fn token(&mut self, kind: rowan::SyntaxKind, text: &str) {
        if let Some((_, children)) = self.stack.last_mut() {
            children.push(NodeOrToken::Token(GreenToken::new(kind, text)));
        }
    }

    fn finish_node(&mut self) {
        let Some((kind, children)) = self.stack.pop() else {
            return;
        };
        let node = GreenNode::new(kind, children);
        match self.stack.last_mut() {
            Some((_, parent)) => parent.push(NodeOrToken::Node(node)),
            None => self.root = Some(node),
        }
    }

    /// The finished root (an empty `SOURCE_FILE` if none was finished, which the callers never
    /// leave).
    fn finish(mut self) -> GreenNode {
        while !self.stack.is_empty() {
            self.finish_node();
        }
        self.root
            .unwrap_or_else(|| GreenNode::new(raw(SyntaxKind::SOURCE_FILE), Vec::new()))
    }
}

fn raw(kind: SyntaxKind) -> rowan::SyntaxKind {
    SqlLanguage::kind_to_raw(kind)
}

fn is_comment(k: SyntaxKind) -> bool {
    matches!(
        k,
        SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT | SyntaxKind::HINT_COMMENT
    )
}

/// The number of line breaks in a newline token (`\r\n` is one).
fn line_breaks(text: &str) -> usize {
    let b = text.as_bytes();
    b.iter()
        .enumerate()
        .filter(|&(i, &c)| c == b'\n' || (c == b'\r' && b.get(i + 1) != Some(&b'\n')))
        .count()
}

struct Builder<'a, 't> {
    input: &'a Input<'t>,
    b: TreeBuilder,
    /// The next raw token to emit.
    next_raw: usize,
    /// The next significant token to emit.
    next_sig: usize,
    /// The open nodes (the root is not in it): their kind, and whether the node was really
    /// opened (`false`: skipped by the depth backstop).
    open: Vec<(SyntaxKind, bool)>,
    /// How many of `open` were really opened.
    real_depth: usize,
    /// Where the depth backstop first skipped a node (a significant position).
    too_deep_at: Option<usize>,
}

impl Builder<'_, '_> {
    /// The raw index of the next significant token (the raw length when none is left).
    fn next_sig_raw(&self) -> usize {
        self.input
            .sig
            .get(self.next_sig)
            .map_or(self.input.raw_len(), |&r| r as usize)
    }

    fn emit_raw(&mut self, i: usize) {
        let kind = self.input.raw_kinds[i];
        let text = &self.input.text[self.input.raw_range(i)];
        self.b.token(raw(kind), text);
    }

    /// Emits the raw tokens up to (not including) `to` into the current node.
    fn emit_raw_until(&mut self, to: usize) {
        while self.next_raw < to {
            self.emit_raw(self.next_raw);
            self.next_raw += 1;
        }
    }

    /// The first raw index of the comment run directly above the next significant token, or the
    /// token's own index when there is none (a blank line ends the run).
    fn header_start(&self) -> usize {
        let to = self.next_sig_raw();
        let mut attach = to;
        let mut breaks = 0;
        let mut j = to;
        while j > self.next_raw {
            j -= 1;
            let k = self.input.raw_kinds[j];
            if k == SyntaxKind::NEWLINE {
                breaks += line_breaks(&self.input.text[self.input.raw_range(j)]);
                if breaks >= 2 {
                    break;
                }
            } else if is_comment(k) {
                attach = j;
                breaks = 0;
            } else if k != SyntaxKind::WHITESPACE {
                break;
            }
        }
        attach
    }

    fn open_nodes(&mut self, kinds: &[SyntaxKind]) {
        let Some(&outer) = kinds.first() else { return };
        let more_tokens = self.next_sig < self.input.sig_len();
        if more_tokens {
            if self.open.is_empty() && outer != SyntaxKind::ERROR {
                // A statement: its header comments come inside.
                let attach = self.header_start();
                self.emit_raw_until(attach);
            } else {
                self.emit_raw_until(self.next_sig_raw());
            }
        }
        // At the end of the input the trailing trivia stays for the root.
        for &k in kinds {
            // The root is one level; `real_depth` more are open.
            if self.real_depth + 1 < MAX_TREE_DEPTH {
                self.b.start_node(raw(k));
                self.open.push((k, true));
                self.real_depth += 1;
            } else {
                self.too_deep_at.get_or_insert(self.next_sig);
                self.open.push((k, false));
            }
        }
    }

    fn close_node(&mut self) {
        let Some((kind, real)) = self.open.pop() else {
            return;
        };
        if !real {
            return;
        }
        self.real_depth -= 1;
        if self.open.is_empty() && kind != SyntaxKind::ERROR {
            // A statement: the comments on the line of its last token come inside, when
            // nothing significant follows on that line.
            let mut j = self.next_raw;
            let mut last_comment = None;
            while j < self.input.raw_len() {
                let k = self.input.raw_kinds[j];
                if is_comment(k) {
                    last_comment = Some(j);
                } else if k != SyntaxKind::WHITESPACE {
                    break;
                }
                j += 1;
            }
            let line_ends =
                j >= self.input.raw_len() || self.input.raw_kinds[j] == SyntaxKind::NEWLINE;
            if let Some(c) = last_comment.filter(|_| line_ends) {
                self.emit_raw_until(c + 1);
            }
        }
        self.b.finish_node();
    }

    fn emit_token(&mut self, remap: Option<SyntaxKind>, n_raw: u8) {
        let n = usize::from(n_raw.max(1));
        if self.next_sig + n > self.input.sig_len() {
            return;
        }
        let first = self.input.sig[self.next_sig] as usize;
        let last = self.input.sig[self.next_sig + n - 1] as usize;
        self.emit_raw_until(first);
        if n == 1 && remap.is_none() {
            self.emit_raw(first);
        } else {
            // Joint tokens: consecutive raw tokens (the parser checked), one green token.
            let range = TextRange::new(
                self.input.raw_range(first).start(),
                self.input.raw_range(last).end(),
            );
            let kind = remap.unwrap_or(self.input.raw_kinds[first]);
            self.b.token(raw(kind), &self.input.text[range]);
        }
        self.next_raw = last + 1;
        self.next_sig += n;
    }
}

/// Builds the tree of a parse.
pub(crate) fn build(input: &Input<'_>, mut events: Vec<Event>, out: ParserOutput) -> Parse {
    let mut errors = Vec::new();
    let mut bld = Builder {
        input,
        b: TreeBuilder::default(),
        next_raw: 0,
        next_sig: 0,
        open: Vec::new(),
        real_depth: 0,
        too_deep_at: None,
    };
    bld.b.start_node(raw(SyntaxKind::SOURCE_FILE));
    let mut chain: Vec<SyntaxKind> = Vec::new();
    for i in 0..events.len() {
        match std::mem::replace(&mut events[i], Event::TOMBSTONE) {
            Event::Start {
                kind,
                forward_parent,
            } => {
                // `precede` chains: open the outermost parent first; forwarded parents are
                // consumed here (their own event is a tombstone by the time it comes).
                chain.clear();
                if kind != SyntaxKind::TOMBSTONE {
                    chain.push(kind);
                }
                let mut at = i;
                let mut fp = forward_parent;
                while let Some(off) = fp {
                    at += off as usize;
                    match events
                        .get_mut(at)
                        .map(|e| std::mem::replace(e, Event::TOMBSTONE))
                    {
                        Some(Event::Start {
                            kind,
                            forward_parent,
                        }) => {
                            if kind != SyntaxKind::TOMBSTONE {
                                chain.push(kind);
                            }
                            fp = forward_parent;
                        }
                        _ => fp = None,
                    }
                }
                chain.reverse();
                let kinds = std::mem::take(&mut chain);
                bld.open_nodes(&kinds);
                chain = kinds;
            }
            Event::Finish => bld.close_node(),
            Event::Token { remap, n_raw } => bld.emit_token(remap, n_raw),
            Event::Error { code, args } => errors.push(SyntaxError {
                range: input.error_range(bld.next_sig),
                code,
                args: if args == NO_ARGS {
                    SmallVec::new()
                } else {
                    out.args.get(args as usize).cloned().unwrap_or_default()
                },
            }),
        }
    }
    // A hard stop leaves nodes open: close them.
    while !bld.open.is_empty() {
        bld.close_node();
    }
    // Significant tokens left over: one ERROR node in the root.
    if bld.next_sig < input.sig_len() {
        let first = input.sig[bld.next_sig] as usize;
        let last = *input.sig.last().unwrap_or(&0) as usize;
        bld.emit_raw_until(first);
        bld.b.start_node(raw(SyntaxKind::ERROR));
        bld.emit_raw_until(last + 1);
        bld.b.finish_node();
        if out.abort.is_none() {
            errors.push(SyntaxError {
                range: input.error_range(bld.next_sig),
                code: ParseErrorCode::UnexpectedToken,
                args: SmallVec::new(),
            });
        }
        bld.next_sig = input.sig_len();
    }
    // Trailing trivia: the root's.
    bld.emit_raw_until(input.raw_len());
    bld.b.finish_node();

    if let Some((kind, pos)) = out.abort {
        errors.push(SyntaxError {
            range: input.error_range(pos),
            code: limit_code(kind),
            args: SmallVec::new(),
        });
    }
    let mut limits_hit = out.limit_hit;
    if let Some(pos) = bld.too_deep_at {
        limits_hit.get_or_insert(LimitKind::TooDeep);
        errors.push(SyntaxError {
            range: input.error_range(pos),
            code: ParseErrorCode::TooDeep,
            args: SmallVec::new(),
        });
    }
    if input.no_lexer {
        errors.push(SyntaxError {
            range: TextRange::up_to(input.len),
            code: ParseErrorCode::NotImplemented,
            args: SmallVec::new(),
        });
    }
    errors.extend(input.lex_errors.iter().cloned());
    errors.sort_by_key(|e| (e.range.start(), e.range.end()));
    Parse {
        green: bld.b.finish(),
        errors,
        limits_hit,
        expected_at_marker: out.expected,
        stmt_kinds: out.stmt_kinds,
        classifier_unsupported: out.unsupported,
    }
}

/// The parse of a text over a size limit: `SOURCE_FILE { ERROR { … } }` with the limit's error
/// over the whole text. Over `max_bytes` the text is not even lexed (one `UNKNOWN` token).
pub(crate) fn whole_text_error(text: &str, input: Option<&Input<'_>>, kind: LimitKind) -> Parse {
    let mut b = TreeBuilder::default();
    b.start_node(raw(SyntaxKind::SOURCE_FILE));
    if !text.is_empty() {
        b.start_node(raw(SyntaxKind::ERROR));
        match input {
            Some(input) => {
                for i in 0..input.raw_len() {
                    b.token(raw(input.raw_kinds[i]), &text[input.raw_range(i)]);
                }
            }
            None => b.token(raw(SyntaxKind::UNKNOWN), text),
        }
        b.finish_node();
    }
    b.finish_node();
    let len = TextSize::try_from(text.len()).unwrap_or(TextSize::from(u32::MAX));
    Parse {
        green: b.finish(),
        errors: vec![SyntaxError {
            range: TextRange::up_to(len),
            code: limit_code(kind),
            args: SmallVec::new(),
        }],
        limits_hit: Some(kind),
        expected_at_marker: None,
        stmt_kinds: Vec::new(),
        classifier_unsupported: Vec::new(),
    }
}
