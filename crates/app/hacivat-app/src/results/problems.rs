// ## m5-t01b-seams (R-M5-23, R-M5-38)
//! The Problems tab of a console's results tile, beside Output (`ActiveResult::Problems`):
//! every error and warning the language service found in the console's SQL, one list that keeps
//! its focused row still while diagnostics stream in (Task 39).
//!
//! `console.toggle_resolve_mode` is registered here too (Task 41 gives it its status segment
//! and its body).
//!
//! ## m5-t39 (R-M5-23; ADR 0010 `## m5-t39`)
//!
//! - **What it lists.** The editor's drawn diagnostics (the same items the squiggles show,
//!   execution errors included; a syntax error held while the caret is in its statement is not
//!   listed until it is drawn, R-M5-13), hints left out, grouped by statement ("Statement N ·
//!   line L"), in text order. The editor draws at most `MAX_DRAWN`; the rest is "N more".
//! - **The tab.** It joins the strip, right after Output, the first time the console has an
//!   error or a warning, or when Show problems (⇧⌘M / Ctrl+Shift+M) opens it, and then stays:
//!   the strip never shifts while typing. Its title carries the count of errors and warnings.
//!   A console that never ran shows it only when Show problems opened it.
//! - **Filters.** Errors, warnings and notes each have a toggle with their count.
//! - **Keys.** ## m5-t39-fr1 (M3): keymap commands of the `Problems` context, rebindable and in
//!   the palette: `problems.next` / `problems.prev` (F8 / ⇧F8; the DataGrip preset's F2 / ⇧F2;
//!   on macOS also ⌃⌥⌘↓ / ⌃⌥⌘↑) select the next / previous problem and move the editor's caret
//!   there while the list keeps the focus; `problems.open` (Enter) reveals the problem and
//!   focuses the editor. ↑/↓ move the selection (the list's own keys, as the log's). F8 / ⇧F8
//!   also work in the editor without the tab (`editor.next_problem`). (I5) The list scrolls to
//!   the selected row's line: group headers and the "N more" line count.
//! - **Filters** are tab stops; Space or Enter toggles one (M4).
//! - **Stillness.** The selection is kept by the problem's place and message across updates;
//!   nothing scrolls unless the selection moves (the Still Focus Rule).
//! - **Accessibility.** A `List` named "Problems in this console's SQL"; each row a `ListItem`
//!   named "Warning: …, line 12, column 8", with its position in the list; the selected one is
//!   `selected` and the list's active descendant (M4).
//! - **Redraws** (M2): the tile follows the editor entity (an observer compares the field's
//!   counts and the text version), not timers.
//!
//! ## m5-t39x (ADR 0010 `## m5-t39x-integration`)
//!
//! - **Apply fix.** A row whose problem has a one-click fix (`EditorDiagnostic::fixes`: only
//!   verified `Safe` fixes, the service's `fix_ids`) draws an Apply fix button;
//!   `problems.apply_fix` (Alt+Enter, context `Problems`; enabled only while the selected row
//!   has a fix) runs the selected row's. Both go through the editor's own Apply path
//!   (`EditorView::apply_fix`, the hover card's): verified at the editor's version, one undo
//!   group, a fix of an older version refused. The list keeps the focus.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use hacivat_l10n::{ArgValue, ids};
use hacivat_ui::actions::{ActionDef, ActionRegistry};
use hacivat_ui::button::{Button, ButtonKind};
use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::popover::{A11yDecl, Declare as _};
use hacivat_ui::text::{Label, TextSource};
use hacivat_ui_core::gpui_surface::{
    AnyElement, App, FocusHandle, Global, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, Role, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, UniformListScrollHandle, Window, div, px,
    uniform_list,
};
use hacivat_ui_core::theme::Theme;
use hacivat_ui_editor::{DiagnosticsSummary, EditorDiagnostic, FixId, Severity, StatementSpan};
use smallvec::SmallVec;

use crate::console::{ConsoleId, Consoles};
use crate::results::tabs::ActiveResult;

/// The key context of the Problems list while it has the focus (Task 39).
pub const PROBLEMS_CONTEXT: &str = "Problems";

/// Shows the focused console's Problems tab and focuses its list (⇧⌘M / Ctrl+Shift+M).
pub const SHOW_PROBLEMS: &str = "console.show_problems";
/// Switches the focused document between the Playground and Script resolve modes (D-055;
/// palette and the status segment).
pub const TOGGLE_RESOLVE_MODE: &str = "console.toggle_resolve_mode";

/// The M5 console commands that are still stubs (registered disabled). A task that fills one
/// removes it here (and lowers the count in `tests/seams_m5.rs`, a named exception).
/// ## m5-t39: Show problems is filled.
// ## m5-t41: `console.toggle_resolve_mode` is filled (`console::status`).
// ## m5-t39x-fr1: both merged, none left.
pub const STUB_COMMANDS: [&str; 0] = [];

// ## m5-t39-fr1 (M3)
/// Selects the next problem and moves the editor's caret there (F8; DataGrip F2).
pub const NEXT: &str = "problems.next";
/// Selects the previous problem (⇧F8; DataGrip ⇧F2).
pub const PREV: &str = "problems.prev";
/// Reveals the selected problem in the editor and focuses it (Enter).
pub const OPEN: &str = "problems.open";
// ## m5-t39x
/// Applies the selected problem's one-click fix (Alt+Enter); the list keeps the focus.
pub const APPLY_FIX: &str = "problems.apply_fix";

/// A list row's height.
const ROW_PX: f32 = 22.0;

/// A stub command is never enabled.
fn not_yet(_: &App) -> bool {
    false
}

/// Registers the M5 console commands (one line in `results::install`).
pub(crate) fn register(cx: &mut App) {
    let reg = cx.default_global::<ActionRegistry>();
    // ## m5-t39
    let _ = reg.register(ActionDef {
        id: SHOW_PROBLEMS,
        title_id: ids::hv::CMD_CONSOLE_SHOW_PROBLEMS.id,
        context: "Workspace",
        run: Rc::new(|window, cx| {
            if let Some(console) = Consoles::focused(cx) {
                open(console, window, cx);
            }
        }),
        enabled: |cx| Consoles::focused(cx).is_some(),
    });
    // ## m5-t39-fr1 (M3): the list's commands (context `Problems`).
    for (id, title_id, step) in [
        (NEXT, "hv-cmd-problems-next", Some(true)),
        (PREV, "hv-cmd-problems-prev", Some(false)),
        (OPEN, "hv-cmd-problems-open", None),
    ] {
        let _ = reg.register(ActionDef {
            id,
            title_id,
            context: PROBLEMS_CONTEXT,
            run: Rc::new(move |window, cx| {
                let Some(console) = Consoles::focused(cx) else {
                    return;
                };
                match step {
                    Some(forward) => navigate(console, forward, cx),
                    None => {
                        if let Some(row) = selected(console, cx) {
                            activate(console, &row, window, cx);
                        }
                    }
                }
            }),
            enabled: |cx| Consoles::focused(cx).is_some(),
        });
    }
    // ## m5-t39x: Apply fix on the selected row (context `Problems`).
    let _ = reg.register(ActionDef {
        id: APPLY_FIX,
        title_id: "hv-cmd-problems-apply-fix",
        context: PROBLEMS_CONTEXT,
        run: Rc::new(|_, cx| {
            if let Some(console) = Consoles::focused(cx) {
                apply_fix(console, cx);
            }
        }),
        enabled: |cx| Consoles::focused(cx).is_some_and(|c| selected_fix(c, cx).is_some()),
    });
    // A duplicate keeps the first definition (the filling task registers first).
    let _ = reg.register(ActionDef {
        id: TOGGLE_RESOLVE_MODE,
        title_id: ids::hv::CMD_CONSOLE_TOGGLE_RESOLVE_MODE.id,
        context: "Workspace",
        run: Rc::new(|_, _| {}),
        enabled: not_yet,
    });
}

// ## m5-t39 ----------------------------------------------------------------------------------

/// One listed problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProblemRow {
    /// Bytes of the editor's current text.
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: SharedString,
    pub code: Option<SharedString>,
    /// Its line and column, from 1 (the column counts characters).
    pub line: usize,
    pub column: usize,
    /// The statement it is in (from 0; its group).
    pub statement: usize,
    /// An execution error edited since it ran.
    pub stale: bool,
    // ## m5-t39x
    /// Its one-click fixes (the editor's item's: verified `Safe` fixes only); Apply fix runs
    /// the first.
    pub fixes: SmallVec<[FixId; 1]>,
}

/// How many problems of each kind the console has, and how many the editor does not draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProblemCounts {
    pub errors: usize,
    pub warnings: usize,
    pub infos: usize,
    pub more: usize,
}

/// A severity's filter slot.
fn slot(s: Severity) -> Option<usize> {
    match s {
        Severity::Error => Some(0),
        Severity::Warning => Some(1),
        Severity::Info => Some(2),
        Severity::Hint => None,
    }
}

/// One console's list state.
struct Panel {
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// Errors, warnings, notes shown.
    show: [bool; 3],
    /// The selected problem, by its place and message (kept across updates).
    selected: Option<(usize, SharedString)>,
    /// The statements at a version (asked once per version).
    statements: Option<(u64, Rc<[StatementSpan]>)>,
    // ## m5-t39-fr1
    /// The filter toggles' focus (tab stops, M4).
    filters: [FocusHandle; 3],
    /// The line the list last scrolled to (I5; tests read it).
    scrolled: Option<usize>,
    /// What the editor's field held when the observer last looked (M2).
    seen: Option<(DiagnosticsSummary, u64)>,
}

#[derive(Default)]
struct Panels(HashMap<ConsoleId, Panel>);

impl Global for Panels {}

fn panel(console: ConsoleId, cx: &mut App) -> &mut Panel {
    let known = cx
        .try_global::<Panels>()
        .is_some_and(|p| p.0.contains_key(&console));
    if !known {
        let focus = cx.focus_handle();
        // ## m5-t39-fr1 (M3): the list's keymap context (its commands resolve while it has
        // the focus).
        crate::shell::register_focus_context(cx, focus.clone(), PROBLEMS_CONTEXT);
        let filters = [
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
        ];
        cx.default_global::<Panels>().0.insert(
            console,
            Panel {
                focus,
                scroll: UniformListScrollHandle::new(),
                show: [true; 3],
                selected: None,
                statements: None,
                filters,
                scrolled: None,
                seen: None,
            },
        );
    }
    cx.default_global::<Panels>()
        .0
        .get_mut(&console)
        .expect("made above")
}

/// The focus of console `console`'s Problems list, once the list was made.
pub(crate) fn existing_focus(console: ConsoleId, cx: &App) -> Option<FocusHandle> {
    cx.try_global::<Panels>()?
        .0
        .get(&console)
        .map(|p| p.focus.clone())
}

/// The focus of console `console`'s Problems list.
pub(crate) fn focus_of(console: ConsoleId, cx: &mut App) -> FocusHandle {
    panel(console, cx).focus.clone()
}

/// Every problem of console `console` (filters not applied), in text order, and how many the
/// editor does not draw.
fn all_rows(console: ConsoleId, cx: &mut App) -> (Vec<ProblemRow>, usize) {
    let Some(state) = Consoles::get(cx, console) else {
        return (Vec::new(), 0);
    };
    let (Some(editor), service) = (state.editor.clone(), state.service.clone()) else {
        return (Vec::new(), 0);
    };
    let e = editor.read(cx);
    let drawn: Vec<EditorDiagnostic> = e.drawn_diagnostics();
    let summary = e.diagnostics_summary();
    let snap = e.snapshot();
    let doc = e.doc();
    let version = snap.version;
    let more = summary
        .stored
        .saturating_sub(summary.drawn)
        .saturating_sub(summary.held);
    let statements: Rc<[StatementSpan]> = {
        let cached = panel(console, cx)
            .statements
            .as_ref()
            .filter(|(v, _)| *v == version)
            .map(|(_, s)| s.clone());
        match cached {
            Some(s) => s,
            None => {
                let spans: Rc<[StatementSpan]> = service
                    .map(|s| s.all_statements(doc, version))
                    .unwrap_or_default()
                    .into();
                panel(console, cx).statements = Some((version, spans.clone()));
                spans
            }
        }
    };
    let buf = &snap.buffer;
    let rows = drawn
        .into_iter()
        .filter(|d| slot(d.severity).is_some())
        .map(|d| {
            let at = d.range.start.min(buf.len_bytes());
            let line = buf.byte_to_line(at);
            let line_start = buf.line_to_byte(line);
            let column = buf.char_count(line_start..at) + 1;
            let statement = statements.partition_point(|s| s.smart.end < at);
            ProblemRow {
                range: d.range,
                severity: d.severity,
                message: d.message,
                code: d.code,
                line: line + 1,
                column,
                statement,
                stale: d.stale,
                fixes: d.fixes,
            }
        })
        .collect();
    (rows, more)
}

/// The problems console `console`'s list shows (its filters applied), in text order.
pub fn rows(console: ConsoleId, cx: &mut App) -> Vec<ProblemRow> {
    let show = panel(console, cx).show;
    all_rows(console, cx)
        .0
        .into_iter()
        .filter(|r| slot(r.severity).is_some_and(|i| show[i]))
        .collect()
}

/// Console `console`'s counts (filters not applied).
pub fn counts(console: ConsoleId, cx: &mut App) -> ProblemCounts {
    let (rows, more) = all_rows(console, cx);
    let mut c = ProblemCounts {
        more,
        ..ProblemCounts::default()
    };
    for r in rows {
        match r.severity {
            Severity::Error => c.errors += 1,
            Severity::Warning => c.warnings += 1,
            Severity::Info => c.infos += 1,
            Severity::Hint => {}
        }
    }
    c
}

/// The tab's title: "Problems" with the count of errors and warnings.
pub(crate) fn tab_title(console: ConsoleId, cx: &mut App) -> SharedString {
    let c = counts(console, cx);
    let n = c.errors + c.warnings;
    if n == 0 {
        crate::console::lang::message(cx, "hv-problems-tab", Vec::new())
    } else {
        crate::console::lang::message(
            cx,
            "hv-problems-tab-count",
            vec![("n", ArgValue::Count(n as u64))],
        )
    }
}

/// Console `console`'s diagnostics changed (`console::lang`): `problems` errors and warnings
/// were pushed. The tab joins the strip at the first one (quietly: typing never notifies the
/// results model); the tiles draw what the editor applies through [`editor_changed`].
pub(crate) fn changed(console: ConsoleId, problems: usize, cx: &mut App) {
    let Some(results) = Consoles::get(cx, console).and_then(|s| s.results.clone()) else {
        return;
    };
    if problems > 0 && !results.read(cx).has_problems() {
        results.update(cx, |r, _| r.note_problems());
        redraw_tiles(cx);
    }
}

// ## m5-t39-fr1 (M2)
/// Console `console`'s editor notified (`console::lang` observes it): when its diagnostics field
/// or its text changed since the last look and the strip holds the Problems tab, the tiles
/// draw again (the title's count, the list). A caret blink changes neither and draws nothing.
pub(crate) fn editor_changed(console: ConsoleId, cx: &mut App) {
    let Some(state) = Consoles::get(cx, console) else {
        return;
    };
    let (Some(editor), Some(results)) = (state.editor.clone(), state.results.clone()) else {
        return;
    };
    let now = {
        let e = editor.read(cx);
        (e.diagnostics_summary(), e.snapshot().version)
    };
    let p = panel(console, cx);
    if p.seen == Some(now) {
        return;
    }
    p.seen = Some(now);
    if results.read(cx).has_problems() {
        redraw_tiles(cx);
    }
}

/// Every results tile draws again (the Problems tab's title and list read the editor).
fn redraw_tiles(cx: &mut App) {
    for host in crate::results::view::hosts(cx) {
        host.update(cx, |_, cx| cx.notify());
    }
}

/// Shows console `console`'s Problems tab and focuses its list (Show problems).
pub fn open(console: ConsoleId, window: &mut Window, cx: &mut App) {
    let Some(results) = Consoles::get(cx, console).and_then(|s| s.results.clone()) else {
        return;
    };
    results.update(cx, |r, cx| r.show_problems(true, cx));
    let focus = focus_of(console, cx);
    window.focus(&focus, cx);
}

/// Shows or hides `severity`'s problems in console `console`'s list.
pub fn set_filter(console: ConsoleId, severity: Severity, on: bool, cx: &mut App) {
    if let Some(i) = slot(severity) {
        panel(console, cx).show[i] = on;
    }
    notify_results(console, cx);
}

fn notify_results(console: ConsoleId, cx: &mut App) {
    let _ = console;
    redraw_tiles(cx);
}

/// The selected row's index in `rows`.
fn selected_in(console: ConsoleId, rows: &[ProblemRow], cx: &mut App) -> Option<usize> {
    let (at, message) = panel(console, cx).selected.clone()?;
    find_selected(at, rows.iter().enumerate(), |(_, r)| {
        (r.range.start, r.message == message)
    })
    .map(|(i, _)| i)
}

// ## m5-t39x-fr1 (M3)
/// The selection's item among `items` (text order), in one pass: the one at `at` whose
/// message is the selected one (`place` gives an item's start and whether its message is),
/// else the first at or after `at` (the selected problem went: its place is kept).
fn find_selected<T>(
    at: usize,
    items: impl Iterator<Item = T>,
    place: impl Fn(&T) -> (usize, bool),
) -> Option<T> {
    let mut after = None;
    for item in items {
        let (start, same) = place(&item);
        if start == at && same {
            return Some(item);
        }
        if after.is_none() && start >= at {
            after = Some(item);
        }
    }
    after
}

// ## m5-t39-fr1 (I5)
/// The list line of row `ix` of `rows`: each statement's group header comes before its rows.
pub fn line_of(rows: &[ProblemRow], ix: usize) -> usize {
    let mut headers = 0;
    let mut group = None;
    for r in &rows[..=ix.min(rows.len().saturating_sub(1))] {
        if group != Some(r.statement) {
            group = Some(r.statement);
            headers += 1;
        }
    }
    ix + headers
}

/// The list line console `console`'s list last scrolled to (tests).
pub fn scrolled_line(console: ConsoleId, cx: &mut App) -> Option<usize> {
    panel(console, cx).scrolled
}

/// Scrolls console `console`'s list to row `ix` of `rows`.
fn scroll_to_row(console: ConsoleId, rows: &[ProblemRow], ix: usize, cx: &mut App) {
    let line = line_of(rows, ix);
    let p = panel(console, cx);
    p.scrolled = Some(line);
    p.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
}

/// The selected problem of console `console`'s list.
pub fn selected(console: ConsoleId, cx: &mut App) -> Option<ProblemRow> {
    let rows = rows(console, cx);
    let i = selected_in(console, &rows, cx)?;
    rows.get(i).cloned()
}

fn select(console: ConsoleId, row: &ProblemRow, cx: &mut App) {
    panel(console, cx).selected = Some((row.range.start, row.message.clone()));
}

/// Selects the next (`forward`) or previous problem of console `console`'s list, wrapping, and
/// moves the editor's caret to its start (F8 / ⇧F8 in the list); the focus stays.
pub fn navigate(console: ConsoleId, forward: bool, cx: &mut App) {
    let rows = rows(console, cx);
    if rows.is_empty() {
        return;
    }
    let next = match selected_in(console, &rows, cx) {
        None if forward => 0,
        None => rows.len() - 1,
        Some(i) if forward => (i + 1) % rows.len(),
        Some(i) => (i + rows.len() - 1) % rows.len(),
    };
    let row = rows[next].clone();
    select(console, &row, cx);
    reveal(console, &row, cx);
    scroll_to_row(console, &rows, next, cx);
    notify_results(console, cx);
}

/// Puts console `console`'s editor caret at `row`'s start.
fn reveal(console: ConsoleId, row: &ProblemRow, cx: &mut App) {
    let Some(editor) = Consoles::get(cx, console).and_then(|s| s.editor.clone()) else {
        return;
    };
    let at = row.range.start;
    editor.update(cx, |e, cx| e.select_range(at..at, cx));
}

// ## m5-t39x
/// The first fix of console `console`'s selected row, read without making the panel (the
/// command's `enabled`): the row is found among the editor's drawn items as [`selected_in`]
/// finds it among the rows (## m5-t39x-fr1 (M3): the same [`find_selected`], over the drawn
/// items in place, nothing copied).
fn selected_fix(console: ConsoleId, cx: &App) -> Option<FixId> {
    let p = cx.try_global::<Panels>()?.0.get(&console)?;
    let (at, message) = p.selected.as_ref()?;
    let editor = Consoles::get(cx, console)?.editor.clone()?;
    editor.read(cx).with_drawn_diagnostics(|drawn| {
        let shown = drawn.filter(|d| slot(d.severity).is_some_and(|i| p.show[i]));
        find_selected(*at, shown, |d| (d.range.start, d.message == *message))
            .and_then(|d| d.fixes.first().copied())
    })
}

// ## m5-t39x
/// Applies the first fix of console `console`'s selected row through the editor's Apply path
/// (`EditorView::apply_fix`); `false` when the row has none. The list keeps the focus.
pub fn apply_fix(console: ConsoleId, cx: &mut App) -> bool {
    let Some(row) = selected(console, cx) else {
        return false;
    };
    apply_row_fix(console, &row, cx)
}

/// Applies `row`'s first fix (its button, or [`apply_fix`]).
fn apply_row_fix(console: ConsoleId, row: &ProblemRow, cx: &mut App) -> bool {
    let Some(fix) = row.fixes.first().copied() else {
        return false;
    };
    let Some(editor) = Consoles::get(cx, console).and_then(|s| s.editor.clone()) else {
        return false;
    };
    select(console, row, cx);
    editor.update(cx, |e, cx| {
        let _ = e.apply_fix(fix, cx);
    });
    notify_results(console, cx);
    true
}

/// Moves the selection one row (↑/↓), no wrap.
fn step(console: ConsoleId, down: bool, cx: &mut App) {
    let rows = rows(console, cx);
    if rows.is_empty() {
        return;
    }
    let next = match selected_in(console, &rows, cx) {
        None => 0,
        Some(i) if down => (i + 1).min(rows.len() - 1),
        Some(i) => i.saturating_sub(1),
    };
    let row = rows[next].clone();
    select(console, &row, cx);
    scroll_to_row(console, &rows, next, cx);
    notify_results(console, cx);
}

/// Enter on a row: the editor shows the problem and takes the focus.
fn activate(console: ConsoleId, row: &ProblemRow, window: &mut Window, cx: &mut App) {
    select(console, row, cx);
    reveal(console, row, cx);
    if let Some(editor) = Consoles::get(cx, console).and_then(|s| s.editor.clone()) {
        let focus = hacivat_ui_core::gpui_surface::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&focus, cx);
    }
}

/// The list's own keys: ↑/↓ (F8, ⇧F8 and Enter are keymap commands, M3).
fn on_key(console: ConsoleId, event: &KeyDownEvent, cx: &mut App) -> bool {
    let k = &event.keystroke;
    let m = &k.modifiers;
    let plain = !m.control && !m.alt && !m.platform && !m.function && !m.shift;
    match k.key.as_str() {
        "down" if plain => step(console, true, cx),
        "up" if plain => step(console, false, cx),
        _ => return false,
    }
    true
}

/// A severity's glyph and hue.
fn glyph(s: Severity, stale: bool, cx: &App) -> Icon {
    let c = Theme::get(cx).tokens.colors;
    let (name, hue) = match s {
        Severity::Error => (IconName::CircleX, c.red),
        Severity::Warning => (IconName::TriangleAlert, c.amber),
        Severity::Info | Severity::Hint => (IconName::Info, c.blue),
    };
    let hue = if stale { c.text_3 } else { hue };
    Icon::new(name).size(IconSize::Chrome).color(hue.to_hsla())
}

fn severity_word(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Hint => "hint",
    }
}

/// What a drawn list row is.
enum Line {
    Header(SharedString),
    /// A row: the problem, selected, its accessible name, its Apply fix button's (m5-t39x-fr1).
    Problem(ProblemRow, bool, SharedString, Option<SharedString>),
}

/// The Problems view of console `console` (its filters, its list) and the focus it lands on.
pub(crate) fn render(
    console: ConsoleId,
    window: &mut Window,
    cx: &mut App,
) -> (AnyElement, FocusHandle) {
    let _ = window;
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = t.colors;
    let focus = focus_of(console, cx);
    let counts = counts(console, cx);
    let show = panel(console, cx).show;
    let rows = rows(console, cx);
    let selected = selected_in(console, &rows, cx);
    let filter_focus = panel(console, cx).filters.clone();
    // The filter toggles.
    let mut bar = div()
        .id("problems-filters")
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .px(px(8.0))
        .h(px(t.spacing.panel_header_height))
        .flex_none()
        .border_b_1()
        .border_color(c.seam.to_hsla());
    for (i, (sev, id, n)) in [
        (Severity::Error, "hv-problems-errors", counts.errors),
        (Severity::Warning, "hv-problems-warnings", counts.warnings),
        (Severity::Info, "hv-problems-infos", counts.infos),
    ]
    .into_iter()
    .enumerate()
    {
        let label = crate::console::lang::message(cx, id, vec![("n", ArgValue::Count(n as u64))]);
        let on = show[i];
        // ## m5-t39-fr1 (M4): a tab stop; Space or Enter toggles it.
        let own = filter_focus[i].clone();
        bar = bar.child(
            div()
                .id(("problems-filter", i))
                .debug_selector(move || format!("problems-filter-{i}"))
                .track_focus(&filter_focus[i])
                .on_key_down(move |event, window, cx| {
                    let k = &event.keystroke;
                    if own.is_focused(window)
                        && matches!(k.key.as_str(), "space" | "enter")
                        && !k.modifiers.modified()
                    {
                        set_filter(console, sev, !on, cx);
                        cx.stop_propagation();
                    }
                })
                .declare_full(A11yDecl::new(Role::CheckBox, label.clone()).toggled(on))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .px(px(6.0))
                .h(px(20.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .when_some_bg(on.then(|| c.blue_tint.to_hsla()))
                .hover(|s| s.bg(c.hover.to_hsla()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| set_filter(console, sev, !on, cx))
                .child(glyph(sev, false, cx))
                .child(Label::new(
                    label,
                    TextSource::Fluent,
                    t.type_ramp.body,
                    if on { c.text } else { c.text_2 }.to_hsla(),
                )),
        );
    }
    // The list: group headers and rows.
    let mut lines: Vec<Line> = Vec::with_capacity(rows.len() + 8);
    let apply_key = crate::shell::keymap_state::shortcut_label(cx, APPLY_FIX);
    let mut group: Option<usize> = None;
    let statements = panel(console, cx)
        .statements
        .as_ref()
        .map(|(_, s)| s.clone());
    for (i, r) in rows.iter().enumerate() {
        if group != Some(r.statement) {
            group = Some(r.statement);
            let line = statements
                .as_ref()
                .and_then(|s| s.get(r.statement))
                .map_or(r.line, |s| {
                    Consoles::get(cx, console)
                        .and_then(|st| st.editor.clone())
                        .map_or(r.line, |e| {
                            let snap = e.read(cx).snapshot();
                            snap.buffer
                                .byte_to_line(s.strict.start.min(snap.buffer.len_bytes()))
                                + 1
                        })
                });
            lines.push(Line::Header(crate::console::lang::message(
                cx,
                "hv-problems-statement",
                vec![
                    ("n", ArgValue::Count(r.statement as u64 + 1)),
                    ("line", ArgValue::Count(line as u64)),
                ],
            )));
        }
        let said = crate::console::lang::message(
            cx,
            "hv-diag-a11y",
            vec![
                ("severity", ArgValue::Text(severity_word(r.severity).into())),
                ("message", ArgValue::Text(r.message.to_string())),
            ],
        );
        let name = crate::console::lang::message(
            cx,
            "hv-problems-row-a11y",
            vec![
                ("text", ArgValue::Text(said.to_string())),
                ("line", ArgValue::Count(r.line as u64)),
                ("column", ArgValue::Count(r.column as u64)),
            ],
        );
        // ## m5-t39x-fr1 (I3): a row with a one-click fix says so, with the key that applies it.
        let name = if r.fixes.is_empty() {
            name
        } else {
            let row = ("row", ArgValue::Text(name.to_string()));
            match &apply_key {
                Some(key) => crate::console::lang::message(
                    cx,
                    "hv-problems-row-fix-a11y",
                    vec![row, ("key", ArgValue::Text(key.clone()))],
                ),
                None => {
                    crate::console::lang::message(cx, "hv-problems-row-fix-a11y-unbound", vec![row])
                }
            }
        };
        let apply_name = (!r.fixes.is_empty()).then(|| {
            crate::console::lang::message(
                cx,
                "hv-problems-apply-fix-a11y",
                vec![("message", ArgValue::Text(r.message.to_string()))],
            )
        });
        lines.push(Line::Problem(
            r.clone(),
            selected == Some(i),
            name,
            apply_name,
        ));
    }
    if counts.more > 0 {
        lines.push(Line::Header(crate::console::lang::message(
            cx,
            "hv-problems-more",
            vec![("n", ArgValue::Count(counts.more as u64))],
        )));
    }
    let empty = if counts.errors + counts.warnings + counts.infos == 0 {
        Some(crate::console::lang::message(
            cx,
            "hv-problems-empty",
            Vec::new(),
        ))
    } else if rows.is_empty() {
        Some(crate::console::lang::message(
            cx,
            "hv-problems-filtered",
            Vec::new(),
        ))
    } else {
        None
    };
    let at: Vec<SharedString> = rows
        .iter()
        .map(|r| {
            crate::console::lang::message(
                cx,
                "hv-problems-at",
                vec![
                    ("line", ArgValue::Count(r.line as u64)),
                    ("column", ArgValue::Count(r.column as u64)),
                ],
            )
        })
        .collect();
    let glyphs: Vec<Option<Icon>> = lines
        .iter()
        .map(|l| match l {
            Line::Problem(r, _, _, _) => Some(glyph(r.severity, r.stale, cx)),
            Line::Header(_) => None,
        })
        .collect();
    let lines = Rc::new(lines);
    let glyphs = Rc::new(std::cell::RefCell::new(glyphs));
    let at = Rc::new(at);
    let scroll = panel(console, cx).scroll.clone();
    // ## m5-t39x
    let apply_label = crate::console::lang::message(cx, "hv-problems-apply-fix", Vec::new());
    let count = lines.len();
    let total = rows.len();
    let list = uniform_list("problems-rows", count, {
        let lines = lines.clone();
        move |range, _window, _cx| {
            let mut row_ix = lines[..range.start]
                .iter()
                .filter(|l| matches!(l, Line::Problem(..)))
                .count();
            range
                .map(|ix| match &lines[ix] {
                    Line::Header(text) => div()
                        .id(("problems-line", ix))
                        .h(px(ROW_PX))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .child(Label::new(
                            text.clone(),
                            TextSource::Fluent,
                            t.type_ramp.micro,
                            c.text_2.to_hsla(),
                        ))
                        .into_any_element(),
                    Line::Problem(r, selected, name, apply_name) => {
                        let where_at = at.get(row_ix).cloned().unwrap_or_default();
                        row_ix += 1;
                        let glyph = glyphs.borrow_mut()[ix].take();
                        let row = r.clone();
                        // ## m5-t39-fr1 (M4): its place in the list; the selected row is the
                        // list's active descendant.
                        let mut decl =
                            A11yDecl::new(Role::ListItem, name.clone()).selected(Some(*selected));
                        decl.position = Some((row_ix, total));
                        if *selected {
                            decl = decl.active_descendant();
                        }
                        div()
                            .id(("problems-line", ix))
                            .debug_selector(move || format!("problems-row-{ix}"))
                            .declare_full(decl)
                            .h(px(ROW_PX))
                            .px(px(8.0))
                            .pl(px(20.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .when_some_bg(selected.then(|| c.blue_tint.to_hsla()))
                            .hover(|s| s.bg(c.hover.to_hsla()))
                            .cursor_pointer()
                            .on_click(move |_, window, cx| activate(console, &row, window, cx))
                            .children(glyph)
                            .child(
                                div().flex_1().min_w_0().overflow_hidden().child(
                                    Label::new(
                                        r.message.clone(),
                                        TextSource::Fluent,
                                        t.type_ramp.body,
                                        if r.stale { c.text_2 } else { c.text }.to_hsla(),
                                    )
                                    .truncate(true),
                                ),
                            )
                            .children(r.code.clone().map(|code| {
                                Label::new(
                                    code,
                                    TextSource::Data,
                                    t.type_ramp.mono_micro,
                                    c.text_2.to_hsla(),
                                )
                            }))
                            .child(Label::new(
                                where_at,
                                TextSource::Fluent,
                                t.type_ramp.mono_micro,
                                c.text_2.to_hsla(),
                            ))
                            // ## m5-t39x: Apply fix on a row with a one-click fix (the
                            // keyboard's is Alt+Enter on the selected row; the button is no
                            // tab stop, the list keeps the focus).
                            // ## m5-t39x-fr1 (I1): the click stays the button's (the row's
                            // own click would reveal the problem and focus the editor), and
                            // the focus its press took goes back to the list. (I3) Its name
                            // says which problem it fixes.
                            .children(apply_name.clone().map(|apply_name| {
                                let fixing = r.clone();
                                div()
                                    .debug_selector(move || format!("problems-apply-{ix}"))
                                    .child(
                                        Button::new(("problems-apply", ix), apply_label.clone())
                                            .kind(ButtonKind::Ghost)
                                            .compact(true)
                                            .tab_stop(false)
                                            .a11y_name(apply_name)
                                            .on_click(move |_, window, cx| {
                                                cx.stop_propagation();
                                                apply_row_fix(console, &fixing, cx);
                                                let list = focus_of(console, cx);
                                                window.focus(&list, cx);
                                            }),
                                    )
                            }))
                            .into_any_element()
                    }
                })
                .collect()
        }
    })
    .track_scroll(&scroll)
    .flex_1()
    .min_h_0();
    let name = crate::console::lang::message(cx, "hv-problems-list", Vec::new());
    let keys = focus.clone();
    let body = div()
        .id("problems-list")
        .debug_selector(|| "problems-list".to_string())
        .key_context(PROBLEMS_CONTEXT)
        .track_focus(&focus)
        .declare(Role::List, name, None)
        .on_key_down(move |event, window, cx| {
            if keys.is_focused(window) && on_key(console, event, cx) {
                cx.stop_propagation();
            }
        })
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_hidden();
    let body = match empty {
        Some(text) => body.child(div().p(px(12.0)).child(Label::new(
            text,
            TextSource::Fluent,
            t.type_ramp.body,
            c.text_2.to_hsla(),
        ))),
        None => body.child(list),
    };
    let view = div()
        .id("problems")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(bar)
        .child(body)
        .into_any_element();
    (view, focus)
}

/// A conditional background (`None`: none).
trait WhenSomeBg: Sized {
    fn when_some_bg(self, bg: Option<hacivat_ui_core::gpui_surface::Hsla>) -> Self;
}

impl<E: hacivat_ui_core::gpui_surface::Styled> WhenSomeBg for E {
    fn when_some_bg(self, bg: Option<hacivat_ui_core::gpui_surface::Hsla>) -> Self {
        match bg {
            Some(bg) => self.bg(bg),
            None => self,
        }
    }
}

/// The focus of console `console`'s Problems list (tests).
pub fn list_focus(console: ConsoleId, cx: &mut App) -> FocusHandle {
    focus_of(console, cx)
}

/// The Problems tab's title as the strip draws it (tests).
pub fn title(console: ConsoleId, cx: &mut App) -> SharedString {
    tab_title(console, cx)
}

/// Whether the console's results show the Problems tab (tests).
pub fn shown(console: ConsoleId, cx: &App) -> bool {
    Consoles::get(cx, console)
        .and_then(|s| s.results.clone())
        .is_some_and(|r| r.read(cx).active() == ActiveResult::Problems)
}
