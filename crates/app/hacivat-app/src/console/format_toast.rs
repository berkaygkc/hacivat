// ## m5-t01b-seams
//! The format toast (Task 40): "Formatted N statements · M skipped", the statement left as it
//! was when verification refused it, and the key that undoes the format (the mocks' surface 7).
// ## m5-t40-format
//!
//! Task 40 (NOTES surface 8): an answer whose edits landed, or that skipped something, is said
//! with a toast.
//! - Everything formatted: "Formatted 3 statements" and the key that undoes it; it goes after
//!   the default time.
//! - Something skipped: the toast stays until dismissed and says the first statement left as it
//!   was and why (a syntax error; or "Formatting would have changed what it does, so nothing in
//!   it changed", and "The other statements are formatted." only when some were).
//! - Keyword case only (`editor.keyword_case`, or a reformat on SQLite): "Keyword case changed
//!   in N statements", and on SQLite the note that it has no formatter yet.
//! - Nothing to change: no toast (the editor's status message says "Already formatted").
//! - An answer for an older text was not applied: no toast (the editor said why).
//!
//! ## m5-t40-fr1 (m7): the toast's lines are Fluent at render time (a language switch while it
//! shows re-localises it), and a toast with no second line has no empty body: its one line is
//! the body. (m4, m6): a skipped statement whose place is not known (index 0) is "a
//! statement", never "statement 1"; the verification note says the others were formatted only
//! when some were.

use std::rc::Rc;

use hacivat_l10n::ArgValue;
use hacivat_ui::text::TextFn;
use hacivat_ui::toast::{Toast, ToastKind, ToastQueue};
use hacivat_ui_core::gpui_surface::{App, SharedString};
use hacivat_ui_editor::{FormatOutcome, SkipKind};

use crate::explorer::live::text;

/// One toast line: a Fluent id and its arguments, rendered when drawn.
#[derive(Clone)]
struct Line {
    id: &'static str,
    args: Vec<(&'static str, ArgValue)>,
}

impl Line {
    fn new(id: &'static str, args: Vec<(&'static str, ArgValue)>) -> Line {
        Line { id, args }
    }

    fn render(&self, cx: &App) -> SharedString {
        text(cx, self.id, self.args.clone())
    }

    fn text_fn(self) -> TextFn {
        Rc::new(move |cx: &App| self.render(cx))
    }
}

/// The title line (`None`: no toast: nothing changed and nothing was skipped).
fn title(outcome: &FormatOutcome) -> Option<Line> {
    if outcome.edits.is_empty() && outcome.skipped.is_empty() {
        return None;
    }
    let n = ArgValue::Count(u64::from(outcome.formatted));
    Some(if outcome.keyword_case_only {
        Line::new("hv-format-keyword-case", vec![("n", n)])
    } else {
        match outcome.skipped.first() {
            Some(first) if first.kind == SkipKind::Verification && first.index > 0 => Line::new(
                "hv-format-left-as-is",
                vec![("index", ArgValue::Count(u64::from(first.index)))],
            ),
            Some(first) if first.kind == SkipKind::Verification => {
                Line::new("hv-format-left-as-is-unplaced", Vec::new())
            }
            _ => Line::new("hv-format-done", vec![("n", n)]),
        }
    })
}

/// The second line: why the first skipped statement was left (with how many were), the undo
/// key, or the SQLite note.
fn body(outcome: &FormatOutcome, sqlite: bool, cx: &App) -> Option<Line> {
    if outcome.keyword_case_only {
        return sqlite.then(|| Line::new("hv-format-sqlite-note", Vec::new()));
    }
    let Some(first) = outcome.skipped.first() else {
        let key = cx
            .try_global::<hacivat_ui_editor::commands::ShortcutHints>()
            .and_then(|h| (h.0)(cx, "editor.undo"))?;
        return Some(Line::new(
            "hv-format-undo-hint",
            vec![("key", ArgValue::Text(key.to_string()))],
        ));
    };
    let count = ArgValue::Count(outcome.skipped.len() as u64);
    let index = ArgValue::Count(u64::from(first.index));
    let placed = first.index > 0;
    Some(match first.kind {
        SkipKind::Verification if outcome.formatted > 0 => {
            Line::new("hv-format-verify-note", Vec::new())
        }
        SkipKind::Verification => Line::new("hv-format-verify-note-none", Vec::new()),
        SkipKind::SyntaxError if placed => Line::new(
            "hv-format-skipped-syntax",
            vec![("n", count), ("index", index)],
        ),
        SkipKind::NotImplemented if placed => Line::new(
            "hv-format-skipped-unsupported",
            vec![("n", count), ("index", index)],
        ),
        SkipKind::SyntaxError | SkipKind::NotImplemented => {
            Line::new("hv-format-skipped-count", vec![("n", count)])
        }
    })
}

/// The toast's title for a format answer whose edits landed or that skipped something.
/// `None`: no toast (nothing changed and nothing was skipped).
pub fn toast_text(outcome: &FormatOutcome, cx: &App) -> Option<SharedString> {
    title(outcome).map(|l| l.render(cx))
}

/// The second line: why the first skipped statement was left, the undo key, or the SQLite
/// note (`None`: none).
pub fn toast_body(outcome: &FormatOutcome, sqlite: bool, cx: &App) -> Option<SharedString> {
    body(outcome, sqlite, cx).map(|l| l.render(cx))
}

/// Says a format answer (module docs). `applied`: its edits landed; `sqlite`: the document is
/// SQLite (the keyword-case note).
pub fn show(outcome: &FormatOutcome, applied: bool, sqlite: bool, cx: &mut App) {
    let landed = applied || (outcome.edits.is_empty() && !outcome.skipped.is_empty());
    if !landed {
        return;
    }
    let Some(title) = title(outcome) else {
        return;
    };
    let toast = match body(outcome, sqlite, cx) {
        Some(body) => {
            let mut t = Toast::new(ToastKind::Info, body.text_fn());
            t.title = Some(title.text_fn());
            t
        }
        None => Toast::new(ToastKind::Info, title.text_fn()),
    };
    let mut toast = toast;
    toast.wide = true;
    toast.sticky = !outcome.skipped.is_empty();
    ToastQueue::push(cx, toast);
}
