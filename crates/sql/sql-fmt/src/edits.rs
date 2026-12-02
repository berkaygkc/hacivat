//! Minimal edits (SQL-FMT-01 step 9; Task 29): a verified formatted text becomes the few edits
//! that turn the original into it, touching only whitespace runs and the case of keyword
//! tokens, so undo groups and carets elsewhere stay put.
//!
//! The two texts are aligned on their code tokens (they are token-equivalent). A code token
//! whose text differs (a keyword's case) is one edit. Between two code tokens, where the
//! trivia differ: if both hold the same comments in the same order, each whitespace run that
//! differs is one edit, trimmed to the part that differs; otherwise the whole stretch of trivia
//! is one edit (a comment moved).

use sql_dialect::DialectCtx;
use sql_lexer::Lexed;
use sql_text::{TextEdit, TextRange, TextSize};

use crate::verify::{AllowedChanges, VerifyError, check, is_trivia, lex_for};

/// [`check`], then [`minimal_edits`]: the edits that safely turn `original` into `formatted`.
pub fn verified_edits(
    original: &str,
    formatted: &str,
    ctx: &DialectCtx,
    allowed: AllowedChanges,
) -> Result<Vec<TextEdit>, VerifyError> {
    check(original, formatted, ctx, allowed)?;
    minimal_edits(original, formatted, ctx)
}

/// The edits (offsets into `original`, in order, not overlapping) that turn `original` into
/// `formatted`. `formatted` must hold the same code tokens up to keyword case; otherwise
/// [`VerifyError::NotTokenEquivalent`]. Crate-private (## m5-t29-fr1): callers go through
/// [`verified_edits`], so no edit is made from a text [`check`] has not proven.
pub(crate) fn minimal_edits(
    original: &str,
    formatted: &str,
    ctx: &DialectCtx,
) -> Result<Vec<TextEdit>, VerifyError> {
    let a = Pieces::of(original, ctx)?;
    let b = Pieces::of(formatted, ctx)?;
    if a.code.len() != b.code.len() {
        return Err(VerifyError::NotTokenEquivalent {
            at: a.code.first().map_or(0, |r| u32::from(r.start())),
        });
    }
    let mut edits = Vec::new();
    for i in 0..=a.code.len() {
        diff_gap(original, formatted, &a.gaps[i], &b.gaps[i], &mut edits);
        if let (Some(ra), Some(rb)) = (a.code.get(i), b.code.get(i)) {
            let (ta, tb) = (slice(original, *ra), slice(formatted, *rb));
            if ta != tb {
                if !ta.eq_ignore_ascii_case(tb) {
                    return Err(VerifyError::NotTokenEquivalent {
                        at: u32::from(ra.start()),
                    });
                }
                edits.push(TextEdit {
                    delete: *ra,
                    insert: tb.to_owned(),
                });
            }
        }
    }
    Ok(edits)
}

fn slice(text: &str, r: TextRange) -> &str {
    &text[usize::from(r.start())..usize::from(r.end())]
}

/// One stretch of trivia: whitespace runs and comments, in order.
#[derive(Debug)]
struct Gap {
    /// Where the gap starts: the end of the code token before it (0 for the first gap).
    at: TextSize,
    range: Option<TextRange>,
    /// `(is_comment, range)`, whitespace runs merged.
    parts: Vec<(bool, TextRange)>,
}

struct Pieces {
    code: Vec<TextRange>,
    /// `code.len() + 1` gaps: before the first code token, between, after the last.
    gaps: Vec<Gap>,
}

impl Pieces {
    fn of(text: &str, ctx: &DialectCtx) -> Result<Self, VerifyError> {
        let lexed: Lexed = lex_for(text, ctx)?;
        let mut code = Vec::new();
        let gap = |at| Gap {
            at,
            range: None,
            parts: Vec::new(),
        };
        let mut gaps = vec![gap(TextSize::from(0))];
        for i in 0..lexed.len() {
            let r = lexed.range(i);
            if !is_trivia(&lexed, i) {
                code.push(r);
                gaps.push(gap(r.end()));
                continue;
            }
            let comment = matches!(
                lexed.kind(i),
                sql_lexer::TokenKind::LineComment | sql_lexer::TokenKind::BlockComment
            );
            let Some(gap) = gaps.last_mut() else { continue };
            gap.range = Some(gap.range.map_or(r, |g| g.cover(r)));
            match gap.parts.last_mut() {
                Some((false, run)) if !comment => *run = run.cover(r),
                _ => gap.parts.push((comment, r)),
            }
        }
        Ok(Pieces { code, gaps })
    }
}

fn diff_gap(original: &str, formatted: &str, a: &Gap, b: &Gap, edits: &mut Vec<TextEdit>) {
    let text_a = a.range.map_or("", |r| slice(original, r));
    let text_b = b.range.map_or("", |r| slice(formatted, r));
    if text_a == text_b {
        return;
    }
    let same_shape = a.parts.len() == b.parts.len()
        && a.parts.iter().zip(&b.parts).all(|((ca, ra), (cb, rb))| {
            ca == cb && (!ca || slice(original, *ra) == slice(formatted, *rb))
        });
    if same_shape {
        for ((comment, ra), (_, rb)) in a.parts.iter().zip(&b.parts) {
            if !comment {
                push_trimmed(*ra, slice(original, *ra), slice(formatted, *rb), edits);
            }
        }
        return;
    }
    match a.range {
        Some(r) => push_trimmed(r, text_a, text_b, edits),
        // An empty gap gains trivia: inserted where the gap is.
        None => edits.push(TextEdit {
            delete: TextRange::empty(a.at),
            insert: text_b.to_owned(),
        }),
    }
}

/// One edit replacing `range` (whose text is `from`) by `to`, without the common prefix and
/// suffix.
fn push_trimmed(range: TextRange, from: &str, to: &str, edits: &mut Vec<TextEdit>) {
    if from == to {
        return;
    }
    let prefix: usize = from
        .chars()
        .zip(to.chars())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum();
    let (from_rest, to_rest) = (&from[prefix..], &to[prefix..]);
    let suffix: usize = from_rest
        .chars()
        .rev()
        .zip(to_rest.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum();
    let del_start = usize::from(range.start()) + prefix;
    let del_end = usize::from(range.end()) - suffix;
    let size = |n: usize| TextSize::try_from(n).unwrap_or(TextSize::from(u32::MAX));
    edits.push(TextEdit {
        delete: TextRange::new(size(del_start), size(del_end)),
        insert: to_rest[..to_rest.len() - suffix].to_owned(),
    });
}
