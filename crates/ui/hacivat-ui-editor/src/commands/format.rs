// ## m5-t40-format
//! `editor.reformat`, `editor.reformat_file` and `editor.keyword_case` (Task 40; SQL-FMT in the
//! editor, R-M5-18). Each asks the language service (`LanguageService::format` or
//! `::keyword_case`) and lands its answer later:
//!
//! - **Scope.** A selection formats the statements it intersects (every non-empty range of a
//!   multi-caret selection); no selection formats the statement at the main caret;
//!   `editor.reformat_file` formats the whole document.
//! - **One undo group.** The answer's edits land as one transaction, sealed on both sides, so
//!   one undo takes the whole format back and it never joins typing.
//! - **Only for the asked text.** An answer computed for another version than the editor's
//!   (the user typed meanwhile) changes nothing; the user hears why.
//! - **Carets kept by anchors.** Each caret keeps its place in the text around it: a caret
//!   inside a re-cased keyword keeps its column in the word (the edit has the word's length),
//!   one in re-flowed blanks goes to their end, one elsewhere moves with its text.
//! - **Read-only.** A read-only editor asks nothing (every editing command refuses itself).
//!
//! The host says what happened from [`EditorEvent::Formatted`] (the format toast); an answer
//! with nothing to change is said here ("Already formatted", the status bar's transient
//! message).

use std::ops::Range;
use std::sync::Arc;

use hacivat_text::{SelectionRange, SelectionSet, UserEvent};
use hacivat_ui_core::gpui_surface::{App, Context, Window};
use smallvec::SmallVec;

use crate::service::{FormatOutcome, FormatReply, FormatScope};
use crate::view::{EditorEvent, EditorView};

/// What the command asks of the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Format,
    KeywordCase,
}

/// The scope of the selection: the non-empty ranges, else the main caret.
pub(crate) fn selection_scope(set: &SelectionSet) -> FormatScope {
    let ranges: SmallVec<[Range<usize>; 1]> = set
        .ranges()
        .iter()
        .filter(|r| !r.is_empty())
        .map(SelectionRange::range)
        .collect();
    if ranges.is_empty() {
        FormatScope::Caret(set.main().head)
    } else {
        FormatScope::Selections(ranges)
    }
}

pub(super) fn reformat(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
    let scope = selection_scope(v.model.selection());
    ask(v, Ask::Format, scope, cx);
}

pub(super) fn reformat_file(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
    ask(v, Ask::Format, FormatScope::Document, cx);
}

pub(super) fn keyword_case(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
    let scope = selection_scope(v.model.selection());
    ask(v, Ask::KeywordCase, scope, cx);
}

fn ask(v: &mut EditorView, what: Ask, scope: FormatScope, cx: &mut Context<EditorView>) {
    if v.config.read_only {
        return;
    }
    let version = v.model.version();
    let weak = cx.entity().downgrade();
    let reply: FormatReply = Box::new(move |outcome, cx: &mut App| {
        cx.defer(move |cx| {
            let _ = weak.update(cx, |v, cx| landed(v, version, outcome, cx));
        });
    });
    let service = v.service.clone();
    let _ = match what {
        Ask::Format => service.format(v.doc, version, scope, reply, cx),
        Ask::KeywordCase => service.keyword_case(v.doc, version, scope, reply, cx),
    };
}

/// A format answer: its edits as one undo group when the text is still the one asked for;
/// otherwise nothing changes and the user hears why. The host is told either way.
fn landed(v: &mut EditorView, asked: u64, outcome: FormatOutcome, cx: &mut Context<EditorView>) {
    let current = outcome.version == asked && asked == v.model.version();
    let mut applied = false;
    if current && !outcome.edits.is_empty() && !v.config.read_only {
        let edits: Vec<(Range<usize>, Arc<str>)> = outcome.edits.to_vec();
        let buffer = v.model.buffer();
        let olds: Vec<String> = edits
            .iter()
            .map(|(r, _)| {
                if r.end <= buffer.len_bytes() {
                    buffer.slice(r.clone()).into_owned()
                } else {
                    String::new()
                }
            })
            .collect();
        let selection = mapped_selection(v.model.selection(), &edits, &olds);
        v.model.seal_history();
        applied = super::change(
            v,
            edits,
            Some(selection),
            UserEvent::Command("input.reformat"),
            cx,
        );
        v.model.seal_history();
    }
    if !current {
        let text = super::message(cx, "hv-format-not-applied", &[]);
        v.announce(text, cx);
    } else if outcome.edits.is_empty() && outcome.skipped.is_empty() {
        // Nothing to change: the status bar says so (NOTES surface 8: no toast). ## m5-t40-fr1
        // (m5): "Already formatted" only when a statement was formatted; with none in the scope
        // (a caret between statements, a `-- hacivat-format: off` region) it says so instead.
        // ## m5-t40-fr2: by the scope (keyword case on upper-case text is "already").
        let id = if outcome.selected > 0 {
            "hv-format-already"
        } else {
            "hv-format-nothing"
        };
        let text = super::message(cx, id, &[]);
        super::say(v, text, cx);
    }
    cx.emit(EditorEvent::Formatted { outcome, applied });
}

/// `set` after `edits` (sorted, not overlapping, offsets of the text before them), each caret
/// kept by its anchor (module docs).
fn mapped_selection(
    set: &SelectionSet,
    edits: &[(Range<usize>, Arc<str>)],
    olds: &[String],
) -> SelectionSet {
    let ranges: Vec<SelectionRange> = set
        .ranges()
        .iter()
        .map(|r| {
            let anchor = map_offset(r.anchor, edits, olds);
            let head = map_offset(r.head, edits, olds);
            SelectionRange::new(anchor, head)
        })
        .collect();
    SelectionSet::normalized(ranges, set.main_index())
}

/// Offset `p` of the old text in the new one; `olds[i]` is the old text `edits[i]` replaces.
///
/// ## m5-t40-fr1 (I2): inside a replaced range the caret keeps its anchor by the count of
/// non-blank characters before it in that range. A formatter edit only re-cases words and
/// re-flows blanks, and the real one coalesces a re-cased keyword with the blank run next to
/// it into one edit of another length (`select   a` → `SELECT a`), so a column or "the end
/// of the new text" would move a caret out of the word.
pub(crate) fn map_offset(p: usize, edits: &[(Range<usize>, Arc<str>)], olds: &[String]) -> usize {
    let mut delta: isize = 0;
    for (i, (range, text)) in edits.iter().enumerate() {
        let new_len = text.len();
        if range.end < p || (range.end == p && range.start < p) {
            // Wholly before `p` (an insertion exactly at `p` stays after it).
            delta += new_len as isize - range.len() as isize;
            continue;
        }
        if range.start < p && p < range.end {
            let start = (range.start as isize + delta).max(0) as usize;
            let old = olds.get(i).map_or("", String::as_str);
            let before = old
                .get(..p - range.start)
                .map_or(0, |b| b.chars().filter(|c| !c.is_whitespace()).count());
            // ## m5-t40-fr2: a caret right before a word stays right before it.
            let on_word = old
                .get(p - range.start..)
                .and_then(|r| r.chars().next())
                .is_some_and(|c| !c.is_whitespace());
            return start
                + if on_word {
                    before_nonblank(text, before)
                } else {
                    after_nonblank(text, before)
                };
        }
        break;
    }
    (p as isize + delta).max(0) as usize
}

/// The byte offset in `text` of its non-blank character after `n` others (past its last: its
/// end).
fn before_nonblank(text: &str, n: usize) -> usize {
    text.char_indices()
        .filter(|(_, c)| !c.is_whitespace())
        .nth(n)
        .map_or(text.len(), |(i, _)| i)
}

/// The byte offset in `text` just after its `n`-th non-blank character (0: its start; past
/// its last: its end).
fn after_nonblank(text: &str, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    let mut seen = 0;
    for (i, c) in text.char_indices() {
        if !c.is_whitespace() {
            seen += 1;
            if seen == n {
                return i + c.len_utf8();
            }
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(r: Range<usize>, t: &str) -> (Range<usize>, Arc<str>) {
        (r, Arc::from(t))
    }

    fn map(p: usize, edits: &[(Range<usize>, Arc<str>)], old: &str) -> usize {
        let olds: Vec<String> = edits
            .iter()
            .map(|(r, _)| old[r.clone()].to_owned())
            .collect();
        map_offset(p, edits, &olds)
    }

    #[test]
    fn a_caret_keeps_its_anchor_in_a_recased_word() {
        // "select  a" -> "SELECT a": the caret in "sel|ect" stays there.
        let old = "select  a";
        let edits = [e(0..6, "SELECT"), e(6..8, " ")];
        assert_eq!(map(3, &edits, old), 3);
        assert_eq!(map(9, &edits, old), 8);
        // In the blanks: after the word before them.
        assert_eq!(map(7, &edits, old), 6);
        // An insertion at the caret stays after it.
        let ins = [e(4..4, "\n  ")];
        assert_eq!(map(4, &ins, "abcdefgh"), 4);
        assert_eq!(map(5, &ins, "abcdefgh"), 8);
    }

    /// ## m5-t40-fr1 (I2; the review's probe 1): the real formatter's coalesced edit (keyword
    /// and the blank run after it, another length) keeps a caret inside the keyword.
    #[test]
    fn a_coalesced_keyword_and_blank_edit_keeps_the_caret_in_the_word() {
        let old = "select   a from t";
        let edits = [e(0..9, "SELECT "), e(11..15, "FROM")];
        assert_eq!(map(3, &edits, old), 3);
        assert_eq!(map(13, &edits, old), 11);
        // A line break in the new text: "select a\n    from t" -> "SELECT a\nFROM t".
        let old = "select a\n    from t";
        let edits = [e(0..6, "SELECT"), e(8..18, "\nFROM")];
        assert_eq!(map(16, &edits, old), 12);
    }

    /// ## m5-t40-fr2 (the re-review's probe): the real formatter's `select\ta\tfrom\tt` edits;
    /// the caret right before `from` stays right before `FROM`.
    #[test]
    fn probe_caret_right_before_a_keyword_in_a_coalesced_edit() {
        let old = "select\ta\tfrom\tt";
        let edits = [e(0..7, "SELECT "), e(8..14, " FROM ")];
        assert_eq!(map(9, &edits, old), 9);
    }
}
