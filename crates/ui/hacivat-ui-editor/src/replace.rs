// ## m5-t01b-seams
//! Replace (UI-EDIT-22 replace half; Task 12a): replace next and replace all as one undo group
//! over M3c's find, regex groups in regex mode only, refused in a read-only editor. Commands
//! `editor.replace` and `editor.replace_all` (context `FindBar`, R-M5-18) are stub rows until
//! Task 12a fills this module.
//!
//! ## m5-t12a
//!
//! **The seam.** The host (the app's find bar) gives the editor the find query as before
//! (`EditorView::set_find`, a compiled [`FindMatcher`]) and, for each replace, a [`Replacer`]:
//! the text that replaces one match, read from the original text around it (so a regular
//! expression's groups `$1` are expanded there, in regex mode only, and Preserve case can look
//! at the matched text). The editor never parses a pattern or a template; the matching rules
//! (Turkish-tolerant classes per D-074, whole words, Match case) are the find's own, because
//! the matches are the find's matcher's.
//!
//! **Read-only editors refuse** ([`ReplaceRefused::ReadOnly`]): `EditorConfig::read_only` (a
//! DDL view's text, a T2 preview), never the connection's read-only state, which is the
//! server's business. A job that was started on a writable editor lands nothing if the editor
//! became read-only meanwhile.
//!
//! **Nothing searches or edits the text on the UI thread.**
//! - **Replace all** ([`replace_all`]): the background executor flattens the text (or reuses
//!   the count's), walks every match in order (the kept cap of 100,000 does not apply), asks
//!   the replacer for each, builds one change set from the sorted edits (ALG UI-EDIT-22 step 8:
//!   no O(n²) mapping), applies it to a copy of the rope and measures the new text's longest
//!   line. The UI thread swaps the new text in (`EditorView::commit_prebuilt`, the reload's
//!   landing), as **one transaction, one undo group** (`UserEvent::Command("replace_all")`,
//!   sealed on both sides so it never joins typing). Its carets map through the change. A
//!   replacement that makes new matches is not searched again (ALG edge case). When the text
//!   changed while the job ran (typing, an undo), the job runs again over the new text: Replace
//!   all always replaces what is on screen when it lands.
//! - **Replace** ([`replace_next`]): when the main selection is a match, the background checks
//!   it with the matcher and asks the replacer; the UI thread replaces it (its own undo group,
//!   `UserEvent::Command("replace")`), puts the caret after the new text and steps to the next
//!   match (find's own step, so it wraps). When the selection is not a match, it only steps
//!   (VS Code's first press). It lands only while the text and the selection are the ones it
//!   was asked for.
//! - **What the host reads:** [`ReplaceStatus`] ("Replaced 5", valid while the text is the one
//!   Replace all made, so an undo or an edit takes the note away; `running` while a job runs).
//!   Every change of it emits `EditorEvent::FindChanged`.
//!
//! ## m5-t12a fix round 1
//!
//! - **"Replaced n" only for a commit** (`done` is set only when `commit_prebuilt` answers
//!   `Some`). A Replace all that changes nothing (no match, only zero-length matches, every
//!   replacement equal to its match) leaves the history alone and notes
//!   [`ReplaceNote::Unchanged`]; one whose change cannot be built or is vetoed notes
//!   [`ReplaceNote::Failed`]; one that gave up after [`MAX_RETRIES`] reruns notes
//!   [`ReplaceNote::GaveUp`]. A note holds while the text is the one it was made for.
//! - **One job at a time, by kind:** Replace (next) while a Replace all runs is refused
//!   ([`ReplaceRefused::Busy`]); a new query (`set_find`, closing the bar) drops a running job.
//! - **Several carets:** Replace (next) only steps (the step selects one match), decided when it
//!   is asked.
//! - Zero-length matches are passed over, as find passes them (a `^` query replaces nothing).

use std::ops::Range;
use std::sync::Arc;

use hacivat_text::{
    ChangeSet, Origin, SelectionRange, SelectionSet, TextBuffer, Transaction, UserEvent,
};
use hacivat_ui_core::gpui_surface::{Context, Task};

use crate::commands;
use crate::find::{self, FindMatcher};
use crate::ime;
use crate::view::{EditorEvent, EditorView};

/// The text that replaces one match of the find query (built by the host over the original
/// text: a regular expression's groups, Preserve case). Called on the background executor,
/// once per match, with the whole text as `hay`.
pub trait Replacer: Send + Sync {
    /// The text that replaces the match `m` of `hay` (`&hay[m]` is the matched text). `None`
    /// to leave that match as it is (the host's query does not match there, e.g. a regular
    /// expression's groups cannot be read at `m`); it is not counted.
    fn replacement(&self, hay: &str, m: Range<usize>) -> Option<String>;
}

/// Why a replace did nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceRefused {
    /// The editor is read-only (`EditorConfig::read_only`).
    ReadOnly,
    /// No find query is set (`EditorView::set_find`).
    NoQuery,
    // ## m5-t12a fix round 1
    /// A Replace all runs; Replace (next) waits for it (nothing is cancelled).
    Busy,
}

// ## m5-t12a fix round 1
/// What a Replace all that replaced nothing says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceNote {
    /// No match would change: none, only zero-length ones, or every replacement equals its
    /// match. Nothing was edited and nothing can be undone.
    Unchanged,
    /// The change could not be built or applied; the text is as it was.
    Failed,
    /// The text kept changing while it ran ([`MAX_RETRIES`] reruns); it stopped.
    GaveUp,
}

/// What the host's replace row shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReplaceStatus {
    /// A replace runs on the background executor.
    pub running: bool,
    /// Replace all replaced this many matches (one undo group), and the text is still the one
    /// it made.
    pub done: Option<u32>,
    // ## m5-t12a fix round 1
    /// What a Replace all that replaced nothing says, while the text is the one it saw.
    pub note: Option<ReplaceNote>,
}

/// How many times a Replace all whose text changed under it runs again before it gives up.
pub const MAX_RETRIES: u8 = 8;

/// The replace module's state in `EditorView` (P11).
#[derive(Default)]
pub struct ReplaceState {
    /// The running job (a newer replace drops the older one; dropping it cancels it).
    job: Option<Task<()>>,
    /// Replace all's count, and the text version it made.
    done: Option<(u64, u32)>,
    // ## m5-t12a fix round 1
    /// The running job is a Replace all.
    all: bool,
    /// The last Replace all's note, and the text version it is for.
    note: Option<(u64, ReplaceNote)>,
}

impl std::fmt::Debug for ReplaceState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplaceState")
            .field("running", &self.job.is_some())
            .field("done", &self.done)
            .field("all", &self.all)
            .field("note", &self.note)
            .finish()
    }
}

/// The background half of Replace all, ready to land.
pub struct Built {
    /// Matches the replacer replaced (identical replacements included).
    count: u32,
    /// The change and the text it makes.
    plan: Plan,
    /// The new text's longest line, in bytes.
    longest: u64,
}

impl std::fmt::Debug for Built {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Built")
            .field("count", &self.count)
            .field("changes", &matches!(self.plan, Plan::Change(..)))
            .finish_non_exhaustive()
    }
}

// ## m5-t12a fix round 1
/// What the background half made.
enum Plan {
    /// Nothing changes.
    Unchanged,
    /// The change could not be built (a matcher answered a match before where it was asked).
    Failed,
    /// The change and the text it makes.
    Change(ChangeSet, TextBuffer),
}

/// The longest line of `buf`, in bytes (O(lines · log n): the background's).
fn longest_line(buf: &TextBuffer) -> u64 {
    (0..buf.len_lines())
        .map(|l| buf.line_range(l, false).len() as u64)
        .max()
        .unwrap_or(0)
}

/// Replace all over `old` (its text `ready` when a count already flattened it): every match of
/// `m` in order, each replaced with `r`'s text. O(document); the background executor's.
fn build_all(
    m: &dyn FindMatcher,
    r: &dyn Replacer,
    old: TextBuffer,
    ready: Option<Arc<str>>,
) -> Built {
    let hay = ready.unwrap_or_else(|| find::flatten(&old));
    let mut edits: Vec<(Range<usize>, Arc<str>)> = Vec::new();
    let mut count = 0u32;
    let mut at = 0;
    let mut broken = false;
    while let Some(found) = find::next_match(m, &hay, at) {
        // A matcher that answers a match before where it was asked would loop or overlap: the
        // change is not built (fix round 1).
        if found.start < at
            || !hay.is_char_boundary(found.start)
            || !hay.is_char_boundary(found.end)
        {
            broken = true;
            break;
        }
        at = found.end;
        let Some(text) = r.replacement(&hay, found.clone()) else {
            continue;
        };
        count = count.saturating_add(1);
        if hay.get(found.clone()) != Some(text.as_str()) {
            edits.push((found, Arc::from(text)));
        }
    }
    drop(hay);
    let plan = if broken {
        Plan::Failed
    } else if edits.is_empty() {
        Plan::Unchanged
    } else {
        // The matches are in order and never overlap (each search starts at the last end).
        match ChangeSet::from_edits(old.len_bytes(), edits) {
            Ok(changes) => {
                let mut after = old;
                changes.apply(&mut after);
                Plan::Change(changes, after)
            }
            Err(_) => Plan::Failed,
        }
    };
    let longest = match &plan {
        Plan::Change(_, after) => longest_line(after),
        _ => 0,
    };
    Built {
        count,
        plan,
        longest,
    }
}

/// The refusals every replace shares.
fn check(v: &EditorView) -> Result<Arc<dyn FindMatcher>, ReplaceRefused> {
    if v.config.read_only {
        return Err(ReplaceRefused::ReadOnly);
    }
    v.find.matcher.clone().ok_or(ReplaceRefused::NoQuery)
}

/// Replaces every match of the find query with `r`'s text, as one undo group, off the UI
/// thread (module docs). `Ok(())`: started; the text changes when it lands.
pub(crate) fn replace_all(
    v: &mut EditorView,
    r: Arc<dyn Replacer>,
    cx: &mut Context<EditorView>,
) -> Result<(), ReplaceRefused> {
    let m = check(v)?;
    v.replace.note = None;
    spawn_all(v, m, r, 0, cx);
    cx.emit(EditorEvent::FindChanged);
    cx.notify();
    Ok(())
}

/// Starts (or restarts, `tries` times so far) Replace all's background half over the current
/// version.
fn spawn_all(
    v: &mut EditorView,
    m: Arc<dyn FindMatcher>,
    r: Arc<dyn Replacer>,
    tries: u8,
    cx: &mut Context<EditorView>,
) {
    let version = v.model.version();
    let ready = find::text_ready(v);
    let old = v.model.buffer().clone();
    let (m2, r2) = (m.clone(), r.clone());
    v.replace.all = true;
    v.replace.job = Some(cx.spawn(async move |this, cx| {
        let built = cx
            .background_executor()
            .spawn(async move { build_all(m2.as_ref(), r2.as_ref(), old, ready) })
            .await;
        let _ = this.update(cx, |v, cx| {
            v.replace.job = None;
            v.replace.all = false;
            if v.model.version() != version || ime::must_hold(v) {
                // The text moved under the job: it runs again over what is on screen now, at
                // most `MAX_RETRIES` times; then it stops and says so.
                if !v.config.read_only {
                    if tries < MAX_RETRIES {
                        spawn_all(v, m, r, tries + 1, cx);
                    } else {
                        v.replace.note = Some((v.model.version(), ReplaceNote::GaveUp));
                    }
                }
                cx.emit(EditorEvent::FindChanged);
                cx.notify();
                return;
            }
            land_all(v, built, cx);
        });
    }));
}

/// The UI half of Replace all: swaps the new text in as one transaction (one undo group) and
/// notes the count. O(sections + carets): the text was built and measured off the UI thread.
pub(crate) fn land_all(v: &mut EditorView, built: Built, cx: &mut Context<EditorView>) {
    if v.config.read_only {
        cx.emit(EditorEvent::FindChanged);
        return;
    }
    let Built {
        count,
        plan,
        longest,
    } = built;
    let (changes, after) = match plan {
        Plan::Change(changes, after) => (changes, after),
        Plan::Unchanged => return note(v, ReplaceNote::Unchanged, cx),
        Plan::Failed => return note(v, ReplaceNote::Failed, cx),
    };
    if changes.len_old() != v.model.buffer().len_bytes() {
        return note(v, ReplaceNote::Failed, cx);
    }
    // Its own undo group: whatever came before is sealed, and so is the group itself.
    v.model.seal_history();
    let (was_longest, was_measured) = (v.longest_line, v.longest_measured);
    // As the reload's landing: the longest line is the new text's (measured off the UI
    // thread, so the fan-out scans nothing), and the width is measured again.
    v.longest_line = longest;
    v.longest_measured = true;
    // The old text's last handle goes to the background, so the pieces the change replaced
    // are freed there, not here.
    let old = v.model.buffer().clone();
    let ann = v.annotations(UserEvent::Command("replace_all"), Origin::User, cx);
    let committed = v.commit_prebuilt(
        Transaction {
            changes,
            selection: None,
            ann,
        },
        after,
        cx,
    );
    v.longest_measured = false;
    v.model.seal_history();
    cx.background_executor()
        .spawn(async move { drop(old) })
        .detach();
    // Fix round 1 (I1): "Replaced n" only for a commit; a vetoed change is a failure.
    match committed {
        Some(c) => {
            v.scroll.known_width = 0.0;
            v.replace.done = Some((c.version, count));
        }
        None => {
            (v.longest_line, v.longest_measured) = (was_longest, was_measured);
            return note(v, ReplaceNote::Failed, cx);
        }
    }
    cx.emit(EditorEvent::FindChanged);
    cx.notify();
}

// ## m5-t12a fix round 1
/// Notes what a Replace all that replaced nothing says (for the current text).
fn note(v: &mut EditorView, note: ReplaceNote, cx: &mut Context<EditorView>) {
    v.replace.note = Some((v.model.version(), note));
    cx.emit(EditorEvent::FindChanged);
    cx.notify();
}

/// Replaces the main selection when it is a match of the find query, then steps to the next
/// match; else only steps (module docs). Off the UI thread; `Ok(())`: started.
pub(crate) fn replace_next(
    v: &mut EditorView,
    r: Arc<dyn Replacer>,
    cx: &mut Context<EditorView>,
) -> Result<(), ReplaceRefused> {
    let m = check(v)?;
    // ## m5-t12a fix round 1: a running Replace all is never cancelled by Replace.
    if v.replace.all && v.replace.job.is_some() {
        return Err(ReplaceRefused::Busy);
    }
    // With several carets, Replace only steps (the step selects one match), decided now.
    if v.model.selection().ranges().len() > 1 {
        v.replace.job = None;
        find::find_step(v, false, cx);
        cx.emit(EditorEvent::FindChanged);
        return Ok(());
    }
    let version = v.model.version();
    let main = v.model.selection().main().range();
    let ready = find::text_ready(v);
    let old = v.model.buffer().clone();
    v.replace.job = Some(cx.spawn(async move |this, cx| {
        let probe = main.clone();
        let text = cx
            .background_executor()
            .spawn(async move {
                if probe.is_empty() {
                    return None;
                }
                let hay = ready.unwrap_or_else(|| find::flatten(&old));
                // The selection is a match when the search from its start finds it exactly.
                (find::next_match(m.as_ref(), &hay, probe.start).as_ref() == Some(&probe))
                    .then(|| r.replacement(&hay, probe))
                    .flatten()
            })
            .await;
        let _ = this.update(cx, |v, cx| {
            v.replace.job = None;
            let same = v.model.version() == version
                && v.model.selection().main().range() == main
                && v.model.selection().ranges().len() == 1;
            if same && !v.config.read_only {
                land_next(v, main, text, cx);
            }
            cx.emit(EditorEvent::FindChanged);
        });
    }));
    cx.emit(EditorEvent::FindChanged);
    cx.notify();
    Ok(())
}

/// The UI half of Replace: replaces `main` with `text` (its own undo group), then steps.
fn land_next(
    v: &mut EditorView,
    main: Range<usize>,
    text: Option<String>,
    cx: &mut Context<EditorView>,
) {
    if let Some(text) = text {
        let caret = main.start + text.len();
        v.model.seal_history();
        commands::change(
            v,
            vec![(main, Arc::from(text))],
            Some(SelectionSet::single(SelectionRange::new(caret, caret))),
            UserEvent::Command("replace"),
            cx,
        );
        v.model.seal_history();
    }
    find::find_step(v, false, cx);
}

/// What the host's replace row shows.
pub(crate) fn status(v: &EditorView) -> ReplaceStatus {
    ReplaceStatus {
        running: v.replace.job.is_some(),
        done: v
            .replace
            .done
            .filter(|(at, _)| *at == v.model.version())
            .map(|(_, n)| n),
        note: v
            .replace
            .note
            .filter(|(at, _)| *at == v.model.version())
            .map(|(_, n)| n),
    }
}

// ## m5-t12a fix round 1
/// A new query (or none: the bar closed) drops a running replace job: it was asked for the old
/// query's matches.
pub(crate) fn on_query_changed(v: &mut EditorView) {
    v.replace.job = None;
    v.replace.all = false;
}

// ---- the commands ------------------------------------------------------------------------------

/// `editor.replace` (⌥⌘F / Ctrl+H): asks the host for its find bar with the replace row,
/// seeded as `editor.find` seeds it (`EditorEvent::ReplaceRequested`). A read-only editor asks
/// too: the host shows the row disabled with the reason.
pub(crate) fn replace_command(
    v: &mut EditorView,
    _: &mut hacivat_ui_core::gpui_surface::Window,
    cx: &mut Context<EditorView>,
) {
    let seed = commands::find_seed(v);
    cx.emit(EditorEvent::ReplaceRequested { seed, all: false });
}

/// `editor.replace_all` (the find bar's ⌥⌘↵ / Ctrl+Alt+Enter, and the palette): asks the
/// host to replace every match with its replace field's text (`all: true`); the host opens the
/// row when it is not shown.
pub(crate) fn replace_all_command(
    v: &mut EditorView,
    _: &mut hacivat_ui_core::gpui_surface::Window,
    cx: &mut Context<EditorView>,
) {
    let _ = v;
    cx.emit(EditorEvent::ReplaceRequested {
        seed: None,
        all: true,
    });
}

// ---- test seams (`test-support`) ---------------------------------------------------------------

/// Replace all's two halves apart, for the perf test that times the UI thread's share of the
/// landing without the background's (`tests/replace.rs`).
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod seam {
    use super::*;

    /// Replace all's background half over the current text, run here. `None` when replace
    /// would refuse.
    pub fn build(v: &EditorView, r: &dyn Replacer) -> Option<Built> {
        let m = check(v).ok()?;
        Some(build_all(
            m.as_ref(),
            r,
            v.model.buffer().clone(),
            find::text_ready(v),
        ))
    }

    /// Replace all's UI half: lands `built` (made by [`build`] at the current version).
    pub fn land(v: &mut EditorView, built: Built, cx: &mut Context<EditorView>) {
        land_all(v, built, cx);
    }
}
