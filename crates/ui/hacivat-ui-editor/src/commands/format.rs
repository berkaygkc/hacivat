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
        let selection = mapped_selection(v.model.selection(), &edits);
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
        // Nothing to change: the status bar says so (NOTES surface 8: no toast).
        let text = super::message(cx, "hv-format-already", &[]);
        super::say(v, text, cx);
    }
    cx.emit(EditorEvent::Formatted { outcome, applied });
}

/// `set` after `edits` (sorted, not overlapping, offsets of the text before them), each caret
/// kept by its anchor (module docs).
fn mapped_selection(set: &SelectionSet, edits: &[(Range<usize>, Arc<str>)]) -> SelectionSet {
    let ranges: Vec<SelectionRange> = set
        .ranges()
        .iter()
        .map(|r| {
            let anchor = map_offset(r.anchor, edits);
            let head = map_offset(r.head, edits);
            SelectionRange::new(anchor, head)
        })
        .collect();
    SelectionSet::normalized(ranges, set.main_index())
}

/// Offset `p` of the old text in the new one.
pub(crate) fn map_offset(p: usize, edits: &[(Range<usize>, Arc<str>)]) -> usize {
    let mut delta: isize = 0;
    for (range, text) in edits {
        let new_len = text.len();
        if range.end < p || (range.end == p && range.start < p) {
            // Wholly before `p` (an insertion exactly at `p` stays after it).
            delta += new_len as isize - range.len() as isize;
            continue;
        }
        if range.start < p && p < range.end {
            // Inside a replaced range: the same column in a same-length rewrite (a re-cased
            // word), else the end of the new text.
            let start = (range.start as isize + delta).max(0) as usize;
            let offset = p - range.start;
            return if new_len == range.len() {
                start + offset
            } else {
                start + new_len
            };
        }
        break;
    }
    (p as isize + delta).max(0) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(r: Range<usize>, t: &str) -> (Range<usize>, Arc<str>) {
        (r, Arc::from(t))
    }

    #[test]
    fn a_caret_keeps_its_column_in_a_recased_word() {
        // "select  a" -> "SELECT a": the caret in "sel|ect" stays there.
        let edits = [e(0..6, "SELECT"), e(6..8, " ")];
        assert_eq!(map_offset(3, &edits), 3);
        assert_eq!(map_offset(9, &edits), 8);
        // In the blanks: their end.
        assert_eq!(map_offset(7, &edits), 7);
        // An insertion at the caret stays after it.
        let ins = [e(4..4, "\n  ")];
        assert_eq!(map_offset(4, &ins), 4);
        assert_eq!(map_offset(5, &ins), 8);
    }
}
