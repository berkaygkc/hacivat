//! ## m5-t19: the PostgreSQL scanner's and `base_yylex`'s literal checks, for Strict (a named
//! exception in Task 13's grammar directory). libpg_query refuses these after lexing — in its
//! scanner (`scan.l`: E-string escapes, zero-length quoted identifiers, `$n` past `INT_MAX`) or
//! in `parser.c`'s `str_udeescape` (the Unicode escapes of `U&'…'` and `U&"…"`, the `UESCAPE`
//! clause) — where our lexer reads only the token's extent. Found by Task 19's differential (the
//! dangerous bucket: the regression corpus's `strings.sql` "wrong:" cases and `numerology.sql`'s
//! `$2147483648`) and Task 13's carry M6 (a NUL escape in `U&'…'` and `E'…'`, a bare `UESCAPE`).
//!
//! Strict only (the editor's Tolerant tree is unchanged); every check fails closed:
//!
//! - **`E'…'`**, with the plain segments that continue it across a line break (the scanner stays
//!   in its `xe` state): a `u` escape takes exactly 4 hex digits and a `U` escape 8 (fewer is an
//!   error); the value must be in `1..=0x10FFFF`; a UTF-16 high surrogate must be followed at
//!   once by a low one (a `u` or `U` escape), and a lone low one is an error; a backslash and 1-3
//!   octal digits, or `x` and 1-2 hex digits, is a byte (`& 0xFF`); a backslash and any other byte
//!   is that byte. The literal's bytes must be UTF-8 with no NUL (`pg_verifymbstr`; libpg_query's
//!   server encoding is UTF-8). A continuation segment with a backslash is refused: the scanner
//!   reads it in `xe` (a backslash escapes a quote), our lexer as a plain string, so the two may
//!   end it at different quotes.
//! - **`U&'…'`** (its continuation segments decoded with it, as one) and **`U&"…"`**: a
//!   `UESCAPE` word after the literal is refused here (fail closed: our grammar does not read the
//!   clause, so a valid one is only a we-reject); a doubled backslash is a backslash; a backslash
//!   and 4 hex digits, or `+` and 6, must be in `1..=0x10FFFF` with surrogates paired, high then
//!   low; a backslash followed by anything else (the end included) is an error.
//! - **`""`** and **`U&""`**: a zero-length delimited identifier is an error.
//! - **`$n`**: `n` must fit a 32-bit signed integer (leading zeros are fine).

use sql_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextRange};

/// The first literal of `root` the server's scanner or `base_yylex` would refuse.
///
/// ## m5-t43-perf (R-M5-93): the scan below builds a red token for every token of the tree; it
/// runs only when the green tree holds a token it could refuse ([`may_refuse`]: an `E'…'` or
/// `U&'…'` string, a `U&"…"` identifier, an empty `""` identifier, a `$n` past `INT_MAX`), so
/// a tree without one answers `None` without it, as the scan would.
pub(crate) fn first_refused(root: &SyntaxNode) -> Option<TextRange> {
    if !may_refuse(root.green()) {
        return None;
    }
    first_refused_scan(root)
}

/// Whether some token of `node` is one [`first_refused_scan`] can refuse. The scan refuses only
/// at a token it looks at, of these kinds and with these predicates (a plain `'…'` string, and
/// the continuation segments it skips, never are), so `false` means it answers `None`.
fn may_refuse(node: &sql_syntax::GreenNodeData) -> bool {
    let mut stack = vec![node.children()];
    while let Some(top) = stack.last_mut() {
        let Some(child) = top.next() else {
            stack.pop();
            continue;
        };
        match child {
            rowan::NodeOrToken::Node(n) => stack.push(n.children()),
            rowan::NodeOrToken::Token(t) => {
                let text = t.text();
                let possible = match sql_syntax::green_kind(t.kind()) {
                    SyntaxKind::STRING => starts_with_ci(text, "E'") || starts_with_ci(text, "U&'"),
                    SyntaxKind::UNICODE_QUOTED_IDENT => true,
                    SyntaxKind::QUOTED_IDENT => {
                        text.starts_with('"') && quoted_body(text.as_bytes(), b'"').is_empty()
                    }
                    SyntaxKind::POSITIONAL_PARAM => text
                        .strip_prefix('$')
                        .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()) && !fits_i32(n)),
                    _ => false,
                };
                if possible {
                    return true;
                }
            }
        }
    }
    false
}

/// The scan [`first_refused`] runs (every token of `root`, in order).
pub(crate) fn first_refused_scan(root: &SyntaxNode) -> Option<TextRange> {
    let tokens: Vec<SyntaxToken> = root
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .collect();
    let mut i = 0;
    while i < tokens.len() {
        let t = &tokens[i];
        let text = t.text();
        let refused = match t.kind() {
            SyntaxKind::STRING => {
                let (segments, next) = continuation(&tokens, i);
                let bad = if starts_with_ci(text, "E'") {
                    !e_string_ok(&segments)
                } else if starts_with_ci(text, "U&'") {
                    uescape_follows(&tokens, next) || !unicode_ok(&joined(&segments))
                } else {
                    false
                };
                if bad {
                    return Some(t.text_range());
                }
                i = next;
                continue;
            }
            SyntaxKind::UNICODE_QUOTED_IDENT => {
                let body = quoted_body(text.get(2..).unwrap_or_default().as_bytes(), b'"');
                body.is_empty() || uescape_follows(&tokens, i + 1) || !unicode_ok(&body)
            }
            SyntaxKind::QUOTED_IDENT => {
                text.starts_with('"') && quoted_body(text.as_bytes(), b'"').is_empty()
            }
            SyntaxKind::POSITIONAL_PARAM => text
                .strip_prefix('$')
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()) && !fits_i32(n)),
            _ => false,
        };
        if refused {
            return Some(t.text_range());
        }
        i += 1;
    }
    None
}

fn starts_with_ci(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Whether a run of decimal digits is at most `i32::MAX` (`pg_strtoint32_safe`).
fn fits_i32(digits: &str) -> bool {
    let trimmed = digits.trim_start_matches('0');
    trimmed.len() <= 10
        && trimmed
            .parse::<u64>()
            .map_or(trimmed.is_empty(), |n| n <= i32::MAX as u64)
}

/// The raw bodies (between the quotes; quotes still doubled or escaped) of the string at
/// `tokens[at]` and of the plain `'…'` strings that continue it across a line break (only
/// whitespace, line breaks and line comments between, at least one line break: the scanner's
/// `quotecontinue`), and the index after the last one.
fn continuation(tokens: &[SyntaxToken], at: usize) -> (Vec<Vec<u8>>, usize) {
    let body = |text: &str| -> Vec<u8> {
        let b = text.as_bytes();
        let open = b
            .iter()
            .position(|&c| c == b'\'')
            .map_or(b.len(), |q| q + 1);
        let close = if b.len() > open && b[b.len() - 1] == b'\'' {
            b.len() - 1
        } else {
            b.len()
        };
        b[open.min(close)..close].to_vec()
    };
    let mut segments = vec![body(tokens[at].text())];
    let mut next = at + 1;
    loop {
        let mut j = next;
        let mut newline = false;
        while let Some(t) = tokens.get(j) {
            match t.kind() {
                SyntaxKind::NEWLINE => newline = true,
                SyntaxKind::WHITESPACE | SyntaxKind::LINE_COMMENT => {
                    newline |= t.text().contains(['\n', '\r']);
                }
                _ => break,
            }
            j += 1;
        }
        match tokens.get(j) {
            Some(t) if newline && t.kind() == SyntaxKind::STRING && t.text().starts_with('\'') => {
                segments.push(body(t.text()));
                next = j + 1;
            }
            _ => return (segments, next),
        }
    }
}

/// Whether the first token from `tokens[from]` on that is not trivia is the word `UESCAPE`.
fn uescape_follows(tokens: &[SyntaxToken], from: usize) -> bool {
    tokens
        .get(from..)
        .unwrap_or_default()
        .iter()
        .find(|t| {
            !matches!(
                t.kind(),
                SyntaxKind::WHITESPACE
                    | SyntaxKind::NEWLINE
                    | SyntaxKind::LINE_COMMENT
                    | SyntaxKind::BLOCK_COMMENT
            )
        })
        .is_some_and(|t| t.text().eq_ignore_ascii_case("UESCAPE"))
}

/// The body of a token quoted with `quote` (`b` from its opening quote; the closing one may be
/// missing), doubled quotes undone.
fn quoted_body(b: &[u8], quote: u8) -> Vec<u8> {
    let inner = match b {
        [q, rest @ .., last] if *q == quote && *last == quote => rest,
        [_, rest @ ..] => rest,
        [] => &[],
    };
    undouble(inner, quote)
}

fn undouble(inner: &[u8], quote: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(inner.len());
    let mut k = 0;
    while k < inner.len() {
        out.push(inner[k]);
        k += if inner[k] == quote && inner.get(k + 1) == Some(&quote) {
            2
        } else {
            1
        };
    }
    out
}

/// The segments of a standard-conforming literal joined, doubled quotes undone.
fn joined(segments: &[Vec<u8>]) -> Vec<u8> {
    segments.iter().flat_map(|s| undouble(s, b'\'')).collect()
}

fn hex(b: u8) -> Option<u32> {
    char::from(b).to_digit(16)
}

/// `n` hex digits of `b` from `from`, as a number.
fn hex_run(b: &[u8], from: usize, n: usize) -> Option<u32> {
    b.get(from..from + n)?
        .iter()
        .try_fold(0u32, |acc, x| Some(acc * 16 + hex(*x)?))
}

/// PostgreSQL's `is_valid_unicode_codepoint`.
fn valid_codepoint(c: u32) -> bool {
    c > 0 && c <= 0x10FFFF
}

fn high_surrogate(c: u32) -> bool {
    (0xD800..=0xDBFF).contains(&c)
}

fn low_surrogate(c: u32) -> bool {
    (0xDC00..=0xDFFF).contains(&c)
}

/// `str_udeescape` with the escape `\`: whether every escape decodes.
fn unicode_ok(body: &[u8]) -> bool {
    let mut pair_first = false;
    let mut k = 0;
    while k < body.len() {
        if body[k] != b'\\' {
            if pair_first {
                return false;
            }
            k += 1;
            continue;
        }
        if body.get(k + 1) == Some(&b'\\') {
            if pair_first {
                return false;
            }
            k += 2;
            continue;
        }
        let (c, len) = if let Some(c) = hex_run(body, k + 1, 4) {
            (c, 5)
        } else if body.get(k + 1) == Some(&b'+') {
            match hex_run(body, k + 2, 6) {
                Some(c) => (c, 8),
                None => return false,
            }
        } else {
            return false;
        };
        if !valid_codepoint(c) {
            return false;
        }
        if pair_first {
            if !low_surrogate(c) {
                return false;
            }
            pair_first = false;
        } else if low_surrogate(c) {
            return false;
        } else if high_surrogate(c) {
            pair_first = true;
        }
        k += len;
    }
    !pair_first
}

/// The scanner's `xe` state over an E-string's segments: whether every escape is accepted and
/// the literal's bytes are UTF-8 with no NUL.
fn e_string_ok(segments: &[Vec<u8>]) -> bool {
    let mut buf: Vec<u8> = Vec::new();
    // The scanner reads a continuation segment in `xe` too, where a backslash escapes a quote;
    // our lexer read it as a plain string, so with a backslash in it the two may cut the text
    // differently: refused (fail closed).
    if segments.iter().skip(1).any(|s| s.contains(&b'\\')) {
        return false;
    }
    for b in segments {
        let mut pending_high: Option<u32> = None;
        let mut k = 0;
        while k < b.len() {
            let c = b[k];
            let next = b.get(k + 1).copied();
            // After a high surrogate only a `u`/`U` escape may come (`xeu`).
            if pending_high.is_some() && !(c == b'\\' && matches!(next, Some(b'u' | b'U'))) {
                return false;
            }
            if c != b'\\' {
                // A doubled quote is one quote.
                buf.push(c);
                k += if c == b'\'' && next == Some(b'\'') {
                    2
                } else {
                    1
                };
                continue;
            }
            let Some(e) = next else {
                return false;
            };
            match e {
                b'u' | b'U' => {
                    let n = if e == b'u' { 4 } else { 8 };
                    let Some(v) = hex_run(b, k + 2, n) else {
                        return false;
                    };
                    k += 2 + n;
                    if let Some(high) = pending_high.take() {
                        if !low_surrogate(v) {
                            return false;
                        }
                        push_char(&mut buf, 0x10000 + ((high - 0xD800) << 10) + (v - 0xDC00));
                    } else if high_surrogate(v) {
                        pending_high = Some(v);
                    } else if low_surrogate(v) || !valid_codepoint(v) {
                        return false;
                    } else {
                        push_char(&mut buf, v);
                    }
                }
                b'0'..=b'7' => {
                    let mut v = 0u32;
                    let mut n = 0;
                    while n < 3 {
                        match b.get(k + 1 + n) {
                            Some(d @ b'0'..=b'7') => v = v * 8 + u32::from(d - b'0'),
                            _ => break,
                        }
                        n += 1;
                    }
                    buf.push((v & 0xFF) as u8);
                    k += 1 + n;
                }
                b'x' if b.get(k + 2).copied().and_then(hex).is_some() => {
                    let mut v = 0u32;
                    let mut n = 0;
                    while n < 2 {
                        match b.get(k + 2 + n).copied().and_then(hex) {
                            Some(d) => v = v * 16 + d,
                            None => break,
                        }
                        n += 1;
                    }
                    buf.push((v & 0xFF) as u8);
                    k += 2 + n;
                }
                other => {
                    buf.push(match other {
                        b'b' => 0x08,
                        b'f' => 0x0C,
                        b'n' => b'\n',
                        b'r' => b'\r',
                        b't' => b'\t',
                        o => o,
                    });
                    k += 2;
                }
            }
        }
        // The segment ended (its closing quote) inside `xeu`.
        if pending_high.is_some() {
            return false;
        }
    }
    !buf.contains(&0) && std::str::from_utf8(&buf).is_ok()
}

fn push_char(buf: &mut Vec<u8>, cp: u32) {
    match char::from_u32(cp) {
        Some(ch) => {
            let mut tmp = [0u8; 4];
            buf.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
        }
        // Unreachable for a checked code point; an invalid byte fails the UTF-8 check.
        None => buf.push(0xFF),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(s: &str) -> Vec<Vec<u8>> {
        vec![s.as_bytes().to_vec()]
    }

    #[test]
    fn parameter_numbers_fit_a_signed_32_bit_integer() {
        assert!(fits_i32("2147483647") && fits_i32("0002147483647") && fits_i32("0"));
        assert!(!fits_i32("2147483648") && !fits_i32("99999999999999999999999"));
    }

    #[test]
    fn e_string_escapes_follow_the_scanner() {
        let bs = "\\";
        let ok = |s: &str| e_string_ok(&seg(&s.replace('|', bs)));
        // Octal and hex bytes that form UTF-8 are fine; a NUL or a stray high byte is not.
        assert!(ok("|303|251") && ok("|xc3|xa9") && ok("|x") && ok("|q") && ok("||"));
        assert!(!ok("|0") && !ok("|x0") && !ok("|377") && !ok("|777") && !ok("|xff"));
        // A `u` escape takes exactly 4 digits and pairs surrogates; `U` takes 8.
        assert!(ok("|u00e9") && ok("|U0001F600") && ok("|ud83d|ude00") && ok("|ud83d|U0000de00"));
        assert!(!ok("|u12") && !ok("|U0061") && !ok("|u0000") && !ok("|U00110000"));
        assert!(!ok("|ud83d") && !ok("|ude00") && !ok("|ud83dx") && !ok("|ud83d|u0061"));
        // A quote escaped or doubled is one quote; a lone trailing backslash cannot be.
        assert!(ok("a|'b") && ok("a''b") && !ok("a|"));
        // A continuation segment with a backslash is refused (the two lexers may differ).
        assert!(!e_string_ok(&[b"a".to_vec(), b"b\\\\c".to_vec()]));
        assert!(e_string_ok(&[b"a".to_vec(), b"bc".to_vec()]));
        assert!(!e_string_ok(&[b"a".to_vec(), b"\\0".to_vec()]));
    }

    #[test]
    fn unicode_escapes_follow_str_udeescape() {
        let bs = "\\";
        let ok = |s: &str| unicode_ok(s.replace('|', bs).as_bytes());
        assert!(ok("d|0061t") && ok("||") && ok("|+000061") && ok("|d83d|de00") && ok(""));
        assert!(!ok("|") && !ok("a|") && !ok("|0000") && !ok("|+110000") && !ok("|00g1"));
        assert!(!ok("|d83d") && !ok("|de00") && !ok("|d83dx") && !ok("|d83d||"));
        // Doubled quotes are undone before decoding, and segments decode as one.
        assert_eq!(joined(&[b"a''".to_vec(), b"b".to_vec()]), b"a'b");
        assert!(unicode_ok(&joined(&[
            format!("{bs}00").into_bytes(),
            b"61".to_vec()
        ])));
        assert_eq!(quoted_body(b"\"a\"\"b\"", b'"'), b"a\"b");
        assert!(quoted_body(b"\"\"", b'"').is_empty());
    }
}
