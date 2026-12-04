//! The editor's commands (UI-EDIT-05, -06, -13; Task 25): every one goes through
//! `EditorModel::dispatch` with its `UserEvent`, never through `on_key_down`. Keys reach them
//! as keymap data (context `Editor`, Task 1b's rows); the app registers each as an `ActionDef`
//! (Task 32). Titles are `hv-cmd-editor-*` (Task 25's FTL block).
//!
//! **One path for every edit.** A command builds a `Transaction` and hands it to
//! `EditorView::commit` (`ImeCore::dispatch`, then `EditorView::apply_committed`), so an open
//! IME composition is committed first and the edit never joins its undo group. Undo and redo
//! have no transaction of their own: they end the composition (`ImeCore::unmark`, as the IME
//! core's contract says), ask the model, and hand its `Committed` to `apply_committed`. Nothing
//! here calls `EditorModel::dispatch` itself.
//!
//! **Read-only.** `EditorConfig::read_only` is the view's, not a model filter, so every command
//! that edits refuses by itself ([`change`], undo, redo, cut, paste). Moving, selecting, copy
//! and Run still work.
//!
//! **Several carets (Task 31).** Moves, edits and the clipboard act at every range, as one
//! transaction (one undo group); Run follows the main caret (controller ruling 2).
//!
//! What the host reads (Tasks 32 and 34), all from this module: [`CommandState`]
//! (`tab_moves_focus`, [`CommandState::menu_open`]), [`status_message`] (the sentence of
//! Describe execution range and of the Tab mode, for the status bar's transient message, on
//! `EditorEvent::StatusChanged`), [`escape_released`] (an Escape that collapsed nothing was not
//! consumed), [`can_undo`] and [`can_redo`] (the Edit menu), [`ShortcutHints`] (the context
//! menu's key hints, which only the app's keymap knows).

mod edit;
// ## m5-t40-format
mod format;
// ## m3b-t01b-seams: find (Task 33), lines (Task 34), multi-cursor (Task 31).
mod find;
mod lines;
mod menu;
mod movement;
mod multi;
mod run;
mod selection;

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use hacivat_text::{
    ChangeSet, Origin, SelectionRange, SelectionSet, TokenOracle, Transaction, UserEvent,
};
use hacivat_ui::l10n::{UiArg, UiText};
use hacivat_ui_core::gpui_surface::{AnyElement, App, Context, SharedString, Window};

use crate::view::{EditorEvent, EditorView};

pub use edit::{can_redo, can_undo, redo_kind, undo_kind};
pub use menu::{ShortcutHints, context_menu_entries};
pub use selection::{double_click_range, escape_released};

pub(crate) use selection::double_click;
// ## m3c-t34-editor (named exception): the fan-out's line-ending hooks.
pub(crate) use lines::{after_commit as lines_after_commit, opened as lines_opened};
// ## m5-t12a (named exception): `editor.replace` seeds as `editor.find` does.
pub(crate) use find::seed as find_seed;

/// One editor command.
#[derive(Clone, Copy)]
pub struct EditorCommand {
    /// `editor.*`, as the keymap names it.
    pub id: &'static str,
    /// Its title message (`hv-cmd-editor-*`).
    pub title_id: &'static str,
    pub run: fn(&mut EditorView, &mut Window, &mut Context<EditorView>),
    /// Running it closes the open undo group (Run, select all, …).
    pub seals_history: bool,
    // ## m3b-t01b-seams (fix round 2, I3)
    /// A stub that does nothing until its task fills it: the app registers it disabled, so the
    /// palette does not list it and its key passes through. The filling task clears it.
    pub stub: bool,
}

impl std::fmt::Debug for EditorCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditorCommand")
            .field("id", &self.id)
            .field("title_id", &self.title_id)
            .field("seals_history", &self.seals_history)
            .field("stub", &self.stub)
            .finish_non_exhaustive()
    }
}

/// Where the editor was when something was noted (an Escape's release, a sentence, a double
/// click): the note holds only while the text and the main selection are still these.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Moment {
    version: u64,
    selection: SelectionRange,
}

impl Moment {
    pub(crate) fn of(v: &EditorView) -> Self {
        Moment {
            version: v.model.version(),
            selection: *v.model.selection().main(),
        }
    }
}

/// The commands' module-owned state in `EditorView` (P11): `EditorView::command_state` reads it
/// by reference, the bodies write it.
#[derive(Debug, Default)]
pub struct CommandState {
    /// `editor.toggle_tab_moves_focus` (Ctrl+M): Tab and Shift+Tab move the focus instead of
    /// indenting (UI-EDIT-13).
    pub tab_moves_focus: bool,
    /// The open context menu.
    pub(crate) menu: Option<menu::OpenMenu>,
    /// An Escape that had nothing to collapse: the next Tab leaves the editor.
    pub(crate) released: Option<Moment>,
    /// The last sentence said, and when.
    pub(crate) said: Option<(Moment, SharedString)>,
    /// The string whose content the last double click selected (text version, content bytes):
    /// the next double click in it selects it with its quotes.
    pub(crate) string_content: Option<(u64, Range<usize>)>,
    // ## m3c-t31-multi
    /// The last sentence holds while the composition is open (the IME fallback).
    pub(crate) said_composing: bool,
    /// The model's commit count right after an occurrence search that began at a caret moved
    /// the selection: while it is still the count, the search matches whole words (M10).
    pub(crate) whole_word_at: Option<u64>,
    // ## m3c-t34-editor (named exception): the line commands' state (line endings, recall).
    pub(crate) lines: lines::LineState,
}

impl CommandState {
    /// The context menu is open (it has the focus until it closes).
    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }
}

/// The commands' overlay, drawn by the view over the text: `editor.context_menu`'s `PopupMenu`
/// (Cut, Copy, Paste, Select all · Run, Describe execution range), embedded in
/// `deferred(anchored(..))` (the `Select` pattern) at the pointer or under the caret.
pub fn overlay(v: &EditorView, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    menu::overlay(v, window, cx)
}

/// The transient sentence for the status bar ("Run executes lines 12–14: …", the Tab mode),
/// until the text or the selection changes. The host reads it on `EditorEvent::StatusChanged`.
pub fn status_message(v: &EditorView) -> Option<SharedString> {
    let (at, text) = v.commands.said.as_ref()?;
    // ## m3c-t31-multi: the IME fallback's sentence holds while its composition is open.
    let holds = *at == Moment::of(v) || (v.commands.said_composing && v.ime.is_composing());
    holds.then(|| text.clone())
}

/// Says `text`: a polite announcement, and the status bar's transient message.
pub(crate) fn say(v: &mut EditorView, text: SharedString, cx: &mut Context<EditorView>) {
    v.announce(text.clone(), cx); // ## m3a-t29-a11y-tiers: `announce` takes `cx`.
    v.commands.said = Some((Moment::of(v), text));
    v.commands.said_composing = false;
    cx.emit(EditorEvent::StatusChanged);
    cx.notify();
}

// ## m3c-t31-multi
/// [`say`], the sentence holding while the open composition lasts (the IME fallback, R-M3-64).
pub(crate) fn say_while_composing(
    v: &mut EditorView,
    text: SharedString,
    cx: &mut Context<EditorView>,
) {
    say(v, text, cx);
    v.commands.said_composing = true;
}

/// The message `id` with `args` from the installed provider (`id` itself when there is none).
pub(crate) fn message(cx: &App, id: &'static str, args: &[(&'static str, UiArg)]) -> SharedString {
    match cx.try_global::<UiText>() {
        Some(provider) => provider.0.text(id, args),
        None => SharedString::from(id),
    }
}

/// The language service's words (tokens when it has them, else character classes).
pub(crate) fn words(v: &EditorView) -> Rc<dyn TokenOracle> {
    v.service.token_oracle(v.doc)
}

/// A command acted: notes that held only until the next command go (the double click's
/// string), whatever the command changed.
fn acted(v: &mut EditorView) {
    v.commands.string_content = None;
}

/// Makes `range` the selection (one range), as `event`; nothing when it already is.
pub(crate) fn select(
    v: &mut EditorView,
    range: SelectionRange,
    event: UserEvent,
    cx: &mut Context<EditorView>,
) {
    acted(v);
    let now = v.model.selection();
    if now.ranges().len() == 1 && *now.main() == range {
        return;
    }
    let len = v.model.buffer().len_bytes();
    let ann = v.annotations(event, Origin::User, cx);
    v.commit(
        Transaction {
            changes: ChangeSet::identity(len),
            selection: Some(SelectionSet::single(range)),
            ann,
        },
        cx,
    );
}

// ## m3c-t31-multi
/// Makes `set` the selection, as `event`; nothing when it already is.
pub(crate) fn select_set(
    v: &mut EditorView,
    set: SelectionSet,
    event: UserEvent,
    cx: &mut Context<EditorView>,
) {
    acted(v);
    if *v.model.selection() == set {
        return;
    }
    let len = v.model.buffer().len_bytes();
    let ann = v.annotations(event, Origin::User, cx);
    v.commit(
        Transaction {
            changes: ChangeSet::identity(len),
            selection: Some(set),
            ann,
        },
        cx,
    );
}

/// Every range of the selection through `f`, the main one kept: a per-caret move.
pub(crate) fn map_ranges(
    v: &EditorView,
    mut f: impl FnMut(&SelectionRange) -> SelectionRange,
) -> SelectionSet {
    let sel = v.model.selection();
    if sel.ranges().len() == 1 {
        return SelectionSet::single(f(sel.main()));
    }
    SelectionSet::normalized(sel.ranges().iter().map(&mut f), sel.main_index())
}

/// Applies `edits` as one transaction of `event`, with `selection` after it (`None`: the
/// selection mapped through the edits). Refused on a read-only editor; nothing when there is no
/// edit. `true` when it committed.
pub(crate) fn change(
    v: &mut EditorView,
    edits: Vec<(Range<usize>, Arc<str>)>,
    selection: Option<SelectionSet>,
    event: UserEvent,
    cx: &mut Context<EditorView>,
) -> bool {
    acted(v);
    if v.config.read_only || edits.is_empty() {
        return false;
    }
    let len = v.model.buffer().len_bytes();
    let Ok(changes) = ChangeSet::from_edits(len, edits) else {
        return false;
    };
    let ann = v.annotations(event, Origin::User, cx);
    v.commit(
        Transaction {
            changes,
            selection,
            ann,
        },
        cx,
    )
    .is_some()
}

const fn command(
    id: &'static str,
    title_id: &'static str,
    run: fn(&mut EditorView, &mut Window, &mut Context<EditorView>),
    seals_history: bool,
) -> EditorCommand {
    EditorCommand {
        id,
        title_id,
        run,
        seals_history,
        stub: false,
    }
}

// ## m3b-t01b-seams (fix round 2, I3)
/// A stub row: no-op body, no history seal, disabled in the app until its task fills it.
// ## m3c-t34-editor (named exception): Task 34 filled the last editor stubs; the constructor
// stays for a later seam.
// ## m5-t01b-seams: M5's rows use it again.
// ## m5-t40-format: Task 40 filled the last M5 stubs; the constructor stays for a later seam.
#[allow(dead_code)]
const fn stub(
    id: &'static str,
    title_id: &'static str,
    run: fn(&mut EditorView, &mut Window, &mut Context<EditorView>),
) -> EditorCommand {
    EditorCommand {
        id,
        title_id,
        run,
        seals_history: false,
        stub: true,
    }
}

// ## m5-t01b-seams
/// The body of an M5 stub row: nothing (the app registers the row disabled, so its key passes
/// through and the palette does not list it).
#[allow(dead_code)]
fn not_yet(_: &mut EditorView, _: &mut Window, _: &mut Context<EditorView>) {}

// ## m5-t07-completion
/// The completion rows' bodies (`completion::state`): each acts only when the popup's state
/// enables it (`EditorView::command_enabled`), so a stale context never makes one act.
mod completion {
    use hacivat_ui_core::gpui_surface::{Context, Window};

    use crate::completion::state;
    use crate::view::EditorView;

    pub(super) fn complete(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
        super::acted(v);
        state::invoke(v, cx);
    }

    pub(super) fn accept(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
        state::accept(v, false, cx);
    }

    pub(super) fn accept_replace(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
        state::accept(v, true, cx);
    }

    pub(super) fn dismiss(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
        state::close(v, cx);
    }

    pub(super) fn select_next(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
        state::select_step(v, false, cx);
    }

    pub(super) fn select_prev(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
        state::select_step(v, true, cx);
    }
}

// ## m5-t08-diagnostics
/// The problem rows' bodies (`diagnostics::step`, the hover card's `show_info`/`show_problem`).
mod problems {
    use hacivat_ui_core::gpui_surface::{Context, Window};

    use crate::view::EditorView;

    pub(super) fn next_problem(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
        super::acted(v);
        crate::diagnostics::step(v, false, cx);
    }

    pub(super) fn prev_problem(v: &mut EditorView, _: &mut Window, cx: &mut Context<EditorView>) {
        super::acted(v);
        crate::diagnostics::step(v, true, cx);
    }

    pub(super) fn show_info(v: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
        crate::hover::show_info(v, window, cx);
    }

    pub(super) fn show_problem(
        v: &mut EditorView,
        window: &mut Window,
        cx: &mut Context<EditorView>,
    ) {
        crate::hover::show_problem(v, window, cx);
    }
}

/// Every editor command, in palette order.
#[rustfmt::skip]
static COMMANDS: [EditorCommand; 85] = [
    command("editor.move_left", "hv-cmd-editor-move-left", movement::move_left, false),
    command("editor.move_right", "hv-cmd-editor-move-right", movement::move_right, false),
    command("editor.move_up", "hv-cmd-editor-move-up", movement::move_up, false),
    command("editor.move_down", "hv-cmd-editor-move-down", movement::move_down, false),
    command("editor.select_left", "hv-cmd-editor-select-left", movement::select_left, false),
    command("editor.select_right", "hv-cmd-editor-select-right", movement::select_right, false),
    command("editor.select_up", "hv-cmd-editor-select-up", movement::select_up, false),
    command("editor.select_down", "hv-cmd-editor-select-down", movement::select_down, false),
    command("editor.move_word_left", "hv-cmd-editor-move-word-left", movement::move_word_left, false),
    command("editor.move_word_right", "hv-cmd-editor-move-word-right", movement::move_word_right, false),
    command("editor.select_word_left", "hv-cmd-editor-select-word-left", movement::select_word_left, false),
    command("editor.select_word_right", "hv-cmd-editor-select-word-right", movement::select_word_right, false),
    command("editor.move_line_start", "hv-cmd-editor-move-line-start", movement::move_line_start, false),
    command("editor.move_line_end", "hv-cmd-editor-move-line-end", movement::move_line_end, false),
    command("editor.select_line_start", "hv-cmd-editor-select-line-start", movement::select_line_start, false),
    command("editor.select_line_end", "hv-cmd-editor-select-line-end", movement::select_line_end, false),
    command("editor.move_document_start", "hv-cmd-editor-move-document-start", movement::move_document_start, false),
    command("editor.move_document_end", "hv-cmd-editor-move-document-end", movement::move_document_end, false),
    command("editor.select_document_start", "hv-cmd-editor-select-document-start", movement::select_document_start, false),
    command("editor.select_document_end", "hv-cmd-editor-select-document-end", movement::select_document_end, false),
    command("editor.page_up", "hv-cmd-editor-page-up", movement::page_up, false),
    command("editor.page_down", "hv-cmd-editor-page-down", movement::page_down, false),
    command("editor.select_page_up", "hv-cmd-editor-select-page-up", movement::select_page_up, false),
    command("editor.select_page_down", "hv-cmd-editor-select-page-down", movement::select_page_down, false),
    command("editor.newline", "hv-cmd-editor-newline", edit::newline, false),
    command("editor.tab", "hv-cmd-editor-tab", edit::tab, false),
    command("editor.outdent", "hv-cmd-editor-outdent", edit::outdent, false),
    command("editor.delete_backward", "hv-cmd-editor-delete-backward", edit::delete_backward, false),
    command("editor.delete_forward", "hv-cmd-editor-delete-forward", edit::delete_forward, false),
    command("editor.delete_word_backward", "hv-cmd-editor-delete-word-backward", edit::delete_word_backward, false),
    command("editor.delete_word_forward", "hv-cmd-editor-delete-word-forward", edit::delete_word_forward, false),
    command("editor.delete_to_line_start", "hv-cmd-editor-delete-to-line-start", edit::delete_to_line_start, false),
    command("editor.select_all", "hv-cmd-editor-select-all", selection::select_all, true),
    command("editor.undo", "hv-cmd-editor-undo", edit::undo, true),
    command("editor.redo", "hv-cmd-editor-redo", edit::redo, true),
    command("editor.copy", "hv-cmd-editor-copy", edit::copy, false),
    command("editor.cut", "hv-cmd-editor-cut", edit::cut, true),
    command("editor.paste", "hv-cmd-editor-paste", edit::paste, true),
    command("editor.escape", "hv-cmd-editor-escape", selection::escape, false),
    command("editor.toggle_tab_moves_focus", "hv-cmd-editor-toggle-tab-moves-focus", selection::toggle_tab_moves_focus, false),
    command("editor.context_menu", "hv-cmd-editor-context-menu", menu::context_menu, false),
    command("editor.run", "hv-cmd-editor-run", run::run, true),
    command("editor.run_2", "hv-cmd-editor-run-2", run::run_2, true),
    command("editor.run_3", "hv-cmd-editor-run-3", run::run_3, true),
    command("editor.describe_exec_range", "hv-cmd-editor-describe-exec-range", run::describe_exec_range, false),
    // ## m3b-t01b-seams: the M3b rows, stubs until the named task fills them (fix round 2, I3:
    // `stub` rows are disabled in the app, out of the palette; none seals the history). The
    // filling task turns its rows into `command(..)` rows, a named exception.
    // Task 31: multi-cursor.
    // ## m3c-t31-multi (named exception): the Task 31 rows are commands now.
    command("editor.add_caret_above", "hv-cmd-editor-add-caret-above", multi::add_caret_above, false),
    command("editor.add_caret_below", "hv-cmd-editor-add-caret-below", multi::add_caret_below, false),
    command("editor.select_next_occurrence", "hv-cmd-editor-select-next-occurrence", multi::select_next_occurrence, false),
    command("editor.select_all_occurrences", "hv-cmd-editor-select-all-occurrences", multi::select_all_occurrences, false),
    command("editor.split_selection_into_lines", "hv-cmd-editor-split-selection-into-lines", multi::split_selection_into_lines, false),
    command("editor.undo_selection", "hv-cmd-editor-undo-selection", multi::undo_selection, false),
    command("editor.redo_selection", "hv-cmd-editor-redo-selection", multi::redo_selection, false),
    // Task 32: folding.
    // ## m3c-t32-fold (named exception): the Task 32 rows are commands now (palette only: no
    // default chord, controller ruling 7).
    command("editor.fold", "hv-cmd-editor-fold", crate::fold_gutter::fold, false),
    command("editor.unfold", "hv-cmd-editor-unfold", crate::fold_gutter::unfold, false),
    command("editor.fold_all", "hv-cmd-editor-fold-all", crate::fold_gutter::fold_all, false),
    command("editor.unfold_all", "hv-cmd-editor-unfold-all", crate::fold_gutter::unfold_all, false),
    // Task 33: find.
    // ## m3c-t33-find (named exception): the Task 33 rows are commands now.
    command("editor.find", "hv-cmd-editor-find", find::find, false),
    command("editor.find_next", "hv-cmd-editor-find-next", find::find_next, false),
    command("editor.find_prev", "hv-cmd-editor-find-prev", find::find_prev, false),
    command("editor.find_close", "hv-cmd-editor-find-close", find::find_close, false),
    // ## m3c-po (named exception; PO M3c-08): macOS ⌘E; palette-only elsewhere.
    command("editor.use_selection_for_find", "hv-cmd-editor-use-selection-for-find", find::use_selection_for_find, false),
    // Task 34: lines and history recall.
    // ## m3c-t34-editor (named exception): the Task 34 rows are commands now.
    command("editor.toggle_comment", "hv-cmd-editor-toggle-comment", lines::toggle_comment, false),
    command("editor.duplicate_line", "hv-cmd-editor-duplicate-line", lines::duplicate_line, false),
    command("editor.delete_line", "hv-cmd-editor-delete-line", lines::delete_line, false),
    command("editor.move_line_up", "hv-cmd-editor-move-line-up", lines::move_line_up, false),
    command("editor.move_line_down", "hv-cmd-editor-move-line-down", lines::move_line_down, false),
    command("editor.normalize_line_endings", "hv-cmd-editor-normalize-line-endings", lines::normalize_line_endings, false),
    command("editor.history_prev", "hv-cmd-editor-history-prev", lines::history_prev, false),
    command("editor.history_next", "hv-cmd-editor-history-next", lines::history_next, false),
    // ## m5-t01b-seams: the M5 rows (R-M5-18), stubs until the named task fills them (it turns
    // its rows into `command(..)` rows, a named exception).
    // Task 7: completion (the popup's keys act in `CompletionOpen`/`CompletionSelected`).
    // ## m5-t07-completion (named exception): Task 7 fills the six completion rows.
    command("editor.complete", "hv-cmd-editor-complete", completion::complete, false),
    command("editor.complete_accept", "hv-cmd-editor-complete-accept", completion::accept, false),
    command("editor.complete_accept_replace", "hv-cmd-editor-complete-accept-replace", completion::accept_replace, false),
    command("editor.complete_dismiss", "hv-cmd-editor-complete-dismiss", completion::dismiss, false),
    command("editor.complete_select_next", "hv-cmd-editor-complete-select-next", completion::select_next, false),
    command("editor.complete_select_prev", "hv-cmd-editor-complete-select-prev", completion::select_prev, false),
    // Task 8: problems and the hover card by keyboard.
    // ## m5-t08-diagnostics (named exception): Task 8 fills its four rows.
    command("editor.next_problem", "hv-cmd-editor-next-problem", problems::next_problem, false),
    command("editor.prev_problem", "hv-cmd-editor-prev-problem", problems::prev_problem, false),
    command("editor.show_info", "hv-cmd-editor-show-info", problems::show_info, false),
    command("editor.show_problem", "hv-cmd-editor-show-problem", problems::show_problem, false),
    // Task 12a: replace (`editor.replace_all` in the find bar's `FindBar` context).
    // ## m5-t12a (named exception): the Task 12a rows are commands now. Each seals nothing
    // itself: the replace module seals around the edit it lands.
    command("editor.replace", "hv-cmd-editor-replace", crate::replace::replace_command, false),
    command("editor.replace_all", "hv-cmd-editor-replace-all", crate::replace::replace_all_command, false),
    // Task 12b: soft wrap.
    // ## m5-t12b (named exception): a command now (per editor; it seals nothing).
    command("editor.toggle_soft_wrap", "hv-cmd-editor-toggle-soft-wrap", crate::wrap::toggle, false),
    // Task 40: format (palette: "Reformat file" and keyword case; mocks, PO-approved).
    // ## m5-t40-format (named exception): commands now. Each seals nothing itself: its answer
    // lands later, sealed on both sides (`format.rs`).
    command("editor.reformat", "hv-cmd-editor-reformat", format::reformat, false),
    command("editor.reformat_file", "hv-cmd-editor-reformat-file", format::reformat_file, false),
    command("editor.keyword_case", "hv-cmd-editor-keyword-case", format::keyword_case, false),
];

/// Every editor command (the app registers them; the keymap's `editor.*` rows name them).
pub fn commands() -> &'static [EditorCommand] {
    &COMMANDS
}

/// The command `id`, if it is one.
pub fn command_by_id(id: &str) -> Option<&'static EditorCommand> {
    COMMANDS.iter().find(|c| c.id == id)
}
