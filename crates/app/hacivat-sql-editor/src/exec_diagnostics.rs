// ## m5-t01b-seams
//! Execution-error diagnostics (UI-EDIT-18 app half; Task 39): a server error mapped to the
//! bytes that were sent, kept as a stale diagnostic once the text is edited. Empty until Task
//! 39.
// ## m5-t39
//!
//! **Task 39** (ADR 0010 `## m5-t39`; UI-EDIT-18 step 4). Where in the document a failed unit's
//! server error is, from data the app hands over (this crate has no `hacivat-exec` edge):
//!
//! - **PostgreSQL** reports `P`, a 1-based position in the text sent, counted in characters of
//!   the server encoding (Unicode characters on UTF8, bytes under `SQL_ASCII`; ADR 0010
//!   `## m5-t37-fr1` I3). It is converted to a byte of the sent text, then through the unit's
//!   sent-text → document map (a prepared unit's rewrite), and the squiggle covers the word
//!   (or the one character) there, clamped to the unit.
//! - **MySQL and MariaDB** name the text after the error: `… near '<fragment>' at line N`. A
//!   fragment found exactly once in the sent text is underlined; an empty fragment (the error
//!   is at the end) is an empty range at the unit's end; otherwise the whole unit.
//! - **SQLite** (and any other engine, or no position) → the whole unit.
//!
//! The range is anchored to the unit (the push's scope), goes stale when the unit is edited
//! and is replaced by the unit's next run (the editor's field does both).

use std::ops::Range;

/// The engine a unit ran on, as far as error positions go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExecEngine {
    /// PostgreSQL and its wire-compatible forks (`P`).
    Postgres,
    /// MySQL and MariaDB (`near '…'`).
    MySql,
    /// SQLite and anything else: the whole unit.
    Other,
}

/// Where the server put the error, as the app knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerPosition {
    /// None reported.
    None,
    /// Already a document offset (`hacivat_exec::ErrorView::doc_offset`, characters of a UTF8
    /// server mapped through the unit's offsets).
    Doc(usize),
    /// A 1-based position in characters of the sent text (a UTF8 server's `P`).
    Chars(u32),
    /// A 1-based position in bytes of the sent text (`P` of a `SQL_ASCII` server).
    Bytes(u32),
}

/// One failed unit.
pub struct ExecFailure<'a> {
    pub engine: ExecEngine,
    /// The unit's range in the document, at the version the run started from.
    pub unit: Range<usize>,
    /// The text sent (its offsets are what the server counts in).
    pub sent: &'a str,
    /// A byte of `sent` → the document offset (identity plus the unit's start when the text
    /// was sent as written).
    pub to_doc: &'a dyn Fn(usize) -> usize,
    pub position: ServerPosition,
    /// The server's message, verbatim.
    pub message: &'a str,
}

/// The document range the squiggle of `f` covers (module docs), always inside `f.unit`.
pub fn error_range(f: &ExecFailure<'_>) -> Range<usize> {
    let whole = f.unit.clone();
    let clamp = |r: Range<usize>| -> Range<usize> {
        let s = r.start.clamp(whole.start, whole.end);
        let e = r.end.clamp(s, whole.end);
        s..e
    };
    match f.engine {
        ExecEngine::Postgres => {
            let at = match f.position {
                ServerPosition::None => return whole,
                ServerPosition::Doc(at) => {
                    // The word there, read from the document side: find the sent byte that
                    // maps to it (the map is monotone).
                    let Some(b) = (0..=f.sent.len())
                        .filter(|&b| f.sent.is_char_boundary(b))
                        .find(|&b| (f.to_doc)(b) >= at)
                    else {
                        return clamp(at..at);
                    };
                    if (f.to_doc)(b) != at {
                        return clamp(at..at);
                    }
                    b
                }
                ServerPosition::Chars(p) => match char_byte(f.sent, p) {
                    Some(b) => b,
                    None => return whole,
                },
                ServerPosition::Bytes(p) => match byte_pos(f.sent, p) {
                    Some(b) => b,
                    None => return whole,
                },
            };
            let end = word_end(f.sent, at);
            clamp((f.to_doc)(at)..(f.to_doc)(end))
        }
        ExecEngine::MySql => match near_fragment(f.message) {
            Some("") => clamp(whole.end..whole.end),
            Some(frag) => {
                let mut hits = f.sent.match_indices(frag);
                match (hits.next(), hits.next()) {
                    (Some((at, _)), None) => clamp((f.to_doc)(at)..(f.to_doc)(at + frag.len())),
                    _ => whole,
                }
            }
            None => whole,
        },
        ExecEngine::Other => whole,
    }
}

/// The byte of the `p`-th character (1-based) of `s`; `None` for 0 or past the end (a cursor
/// right after the last character is the end).
fn char_byte(s: &str, p: u32) -> Option<usize> {
    let i = usize::try_from(p.checked_sub(1)?).ok()?;
    if i == s.chars().count() {
        return Some(s.len());
    }
    s.char_indices().nth(i).map(|(b, _)| b)
}

/// The byte of the `p`-th byte (1-based), snapped back to a character boundary.
fn byte_pos(s: &str, p: u32) -> Option<usize> {
    let mut b = usize::try_from(p.checked_sub(1)?).ok()?;
    if b > s.len() {
        return None;
    }
    while !s.is_char_boundary(b) {
        b -= 1;
    }
    Some(b)
}

/// The end of the word starting at `at` (letters, digits, `_`, `$`, any non-ASCII letter), or
/// of the one character there; `at` itself at the end of the text.
fn word_end(s: &str, at: usize) -> usize {
    let rest = &s[at..];
    let mut chars = rest.char_indices();
    let Some((_, first)) = chars.next() else {
        return at;
    };
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    if !word(first) {
        return at + first.len_utf8();
    }
    for (i, c) in chars {
        if !word(c) {
            return at + i;
        }
    }
    s.len()
}

/// The fragment of a MySQL or MariaDB syntax error (`… near '<fragment>' at line N`), as the
/// server quoted it: from the first `near '` to the last `' at line`.
pub fn near_fragment(message: &str) -> Option<&str> {
    let start = message.find("near '")? + "near '".len();
    let end = message.rfind("' at line")?;
    (end >= start).then(|| &message[start..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pg(sent: &str, unit_start: usize, position: ServerPosition) -> Range<usize> {
        let map = move |b: usize| unit_start + b;
        error_range(&ExecFailure {
            engine: ExecEngine::Postgres,
            unit: unit_start..unit_start + sent.len(),
            sent,
            to_doc: &map,
            position,
            message: "",
        })
    }

    #[test]
    fn pg_p_counts_characters() {
        let sent = "SELECT 'ü', * FROM t WHERE x = 'a' + 1";
        // The 30th character is `=`: byte 30 (the `ü` takes two bytes).
        assert_eq!(pg(sent, 0, ServerPosition::Chars(30)), 30..31);
        assert_eq!(&sent[30..31], "=");
        // Bytes (SQL_ASCII): the 30th byte is the space before it.
        assert_eq!(pg(sent, 0, ServerPosition::Bytes(30)), 29..30);
        // A word is underlined whole; the unit's start moves it.
        assert_eq!(pg(sent, 10, ServerPosition::Chars(15)), 25..29);
        // Past the end, or 0: the whole unit.
        assert_eq!(pg(sent, 0, ServerPosition::Chars(500)), 0..sent.len());
        assert_eq!(pg(sent, 0, ServerPosition::Chars(0)), 0..sent.len());
        assert_eq!(pg(sent, 0, ServerPosition::None), 0..sent.len());
    }

    #[test]
    fn a_document_offset_takes_its_word() {
        let sent = "SELECT nope FROM t";
        assert_eq!(pg(sent, 100, ServerPosition::Doc(107)), 107..111);
    }

    fn my(sent: &str, message: &str) -> Range<usize> {
        let map = |b: usize| b;
        error_range(&ExecFailure {
            engine: ExecEngine::MySql,
            unit: 0..sent.len(),
            sent,
            to_doc: &map,
            position: ServerPosition::None,
            message,
        })
    }

    #[test]
    fn mysql_near_is_underlined_only_when_unique() {
        let sent = "SELECT * FORM t";
        let msg = "You have an error in your SQL syntax; check the manual that corresponds to \
                   your MySQL server version for the right syntax to use near 'FORM t' at line 1";
        assert_eq!(my(sent, msg), 9..15);
        // Twice in the unit: the whole unit.
        let twice = "SELECT t FROM t";
        assert_eq!(my(twice, "… near 't' at line 1"), 0..twice.len());
        // At the end: an empty range at the unit's end.
        assert_eq!(my(sent, "… near '' at line 1"), sent.len()..sent.len());
        // No fragment: the whole unit.
        assert_eq!(my(sent, "Unknown column"), 0..sent.len());
        // A fragment holding a quote.
        let q = "SELECT 'it''s' FRM";
        assert_eq!(my(q, "near ''it''s' FRM' at line 1"), 7..18);
    }

    #[test]
    fn sqlite_is_the_whole_unit() {
        let map = |b: usize| b + 3;
        let r = error_range(&ExecFailure {
            engine: ExecEngine::Other,
            unit: 3..13,
            sent: "SELECT 1 x",
            to_doc: &map,
            position: ServerPosition::Chars(2),
            message: "near \"x\": syntax error",
        });
        assert_eq!(r, 3..13);
    }
}
