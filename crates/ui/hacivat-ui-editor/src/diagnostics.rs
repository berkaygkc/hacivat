// ## m5-t01b-seams
//! Diagnostics (UI-EDIT-18 editor half): the generic diagnostic the service pushes and the
//! editor draws (squiggles, the gutter column, scrollbar marks; R-M5-41: each severity has its
//! hue and always a distinct shape too). No language concept: the message and code arrive
//! rendered.
//!
//! Task 1b: types only. Task 8 owns the field (`DiagnosticsField`, content anchors, the typing
//! deferral of R-M5-13) and its drawing; Task 39 wires the real service.
//!
//! ## m5-t08-diagnostics (ADR 0007 `## m5-t08`)
//!
//! - **The field.** [`DiagnosticsField`] keeps one [`AnchorSet`] per [`DiagSource`] (indexed by
//!   `source as usize`; two anchors per item, its ends, mapped `TrackDel`) and the items by
//!   [`DiagId`]. A push ([`DiagnosticsPush`], `EditorView::push_diagnostics`) replaces one
//!   source's items in one statement (`scope`; `None`: the whole document), rebased from the
//!   version it was computed for through the change log (a push the log no longer reaches is
//!   dropped: the service sends a fresh one). An item whose text an edit deleted goes.
//! - **Timing (R-M5-13).** A parse error in the statement that holds the main caret is held
//!   (not drawn) until the caret leaves that statement or 1,000 ms pass with no edit; elsewhere
//!   it shows at once. A parse error already on screen stays drawn when a push repeats it (same
//!   range, severity, message and code): typing elsewhere in its statement does not hide it.
//!   Only an exact repeat is kept; an error whose range or text changed is a new one and waits
//!   like any other (fix round 1 wording). Semantic and
//!   lint pushes are debounced 150 ms; safety and execution pushes apply at once.
//! - **Stale.** An edit inside or at the edge of an execution error's statement (the push's
//!   scope, a container range) marks it stale: drawn `text_3`, "Edited since it ran". The
//!   host's next push for the statement (a re-run) removes it.
//! - **Limits.** At most [`MAX_DRAWN`] items are drawn (the most severe first, then in text
//!   order; a push keeps at most that many of its own) and [`MAX_RUNS_PER_LINE`] squiggles per
//!   line.
//! - **Drawing.** Errors a red wavy underline, warnings amber wavy, info 1 × 1 blue dots every
//!   2 px, hints three 2 × 2 `text_2` dots under the range start, stale `text_3` wavy; a
//!   zero-length range one cell. The gutter's diagnostics column (x 22–34, beside the mark
//!   column and the numbers) shows each row's most severe item (a folded header: of the lines
//!   it hides too) as a 12 px glyph: `circle-x` red, `triangle-alert` amber, `info` blue; never
//!   for hints, stale items or execution errors (the M3c failed mark says those). The
//!   scrollbar's 8 px track gets a 3 px mark per item across it, in its hue (stale `text_3`, none
//!   for hints). A folded header's inlay gains an error badge (`fold_gutter.rs`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hacivat_text::{AnchorSet, Bias, ChangeDesc, Committed, MapMode, RangeKind, Rebased};
use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::l10n::UiArg;
use hacivat_ui::popover::{A11yDecl, Declare as _};
use hacivat_ui::text::{TextSource, paragraph};
use hacivat_ui_core::gpui_surface::{
    AnyElement, AnyView, App, AppContext as _, AvailableSpace, Bounds, ContentMask, Context, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, UnderlineStyle, Window, div, fill, point,
    px, size,
};
use hacivat_ui_core::theme::{Theme, ThemeMode, popover_surface};
use smallvec::SmallVec;

use crate::element::FrameLayout;
use crate::gutter::GutterCtx;
use crate::hover::{HoverAction, HoverPart, HoverRow, HoverTarget};
use crate::view::EditorView;

/// How bad a diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    /// Hints draw no gutter glyph and no scrollbar mark.
    Hint,
    Info,
    Warning,
    Error,
}

/// Who found a diagnostic. The field replaces one source's set per push, so sources never
/// clear each other's marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DiagSource {
    /// The parser (syntax).
    Parse,
    /// Name resolution and other meaning checks.
    Semantic,
    /// The safety classifier.
    Safety,
    /// Lint rules.
    Lint,
    /// The server, after a run.
    Execution,
}

impl DiagSource {
    /// How many sources there are (the field keeps one set per source, indexed by
    /// `source as usize`).
    pub const COUNT: usize = 5;

    // ## m5-t01b fix round 1 (M5)
    /// Every source, in index order: `ALL[i] as usize == i` (`seams_m5` ties it to the variants).
    pub const ALL: [DiagSource; DiagSource::COUNT] = [
        DiagSource::Parse,
        DiagSource::Semantic,
        DiagSource::Safety,
        DiagSource::Lint,
        DiagSource::Execution,
    ];
}

/// A fix the service can apply (`LanguageService::apply_fix`); opaque to the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FixId(pub u64);

/// One diagnostic, as the service pushes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorDiagnostic {
    /// Bytes of the version it was computed for.
    pub range: Range<usize>,
    pub severity: Severity,
    pub source: DiagSource,
    /// Rendered by the service (machine text goes through Fluent in the app, spec §3.4).
    pub message: SharedString,
    /// A rule or error code, shown verbatim.
    pub code: Option<SharedString>,
    /// The fixes offered (only verified, safe ones are applied in one click).
    ///
    /// ## m5-t08 fix round 1: the hover card offers Apply fix for the first one, so a service
    /// lists only `Safe` fixes here (R-M5-12; Task 40's contract).
    pub fixes: SmallVec<[FixId; 1]>,
    /// The text changed under it since it was found (an execution error edited since it ran):
    /// drawn dimmed.
    pub stale: bool,
}

// ## m5-t08-diagnostics ------------------------------------------------------------------------

/// The most diagnostics drawn in one document (the most severe first, then in text order).
pub const MAX_DRAWN: usize = 1000;
/// The most squiggles drawn on one line (the most severe first).
pub const MAX_RUNS_PER_LINE: usize = 20;
/// A parse error in the caret's statement shows after this much time with no edit (R-M5-13).
pub const PARSE_IDLE: Duration = Duration::from_millis(1000);
/// Semantic and lint pushes wait this long (R-M5-13); every new one restarts the wait.
pub const DEBOUNCE: Duration = Duration::from_millis(150);

/// The gutter's diagnostics column: its x in the gutter and its glyph's width (NOTES
/// cross-cutting 9: range bar 4, mark column 8–20, diagnostics column 22–34, the numbers, the
/// fold column in the last 14 px).
pub(crate) const COLUMN_X: f32 = 22.0;
pub(crate) const GLYPH_W: f32 = 12.0;
/// The wavy and dotted marks sit this far under the baseline.
const UNDER_GAP: f32 = 2.0;
/// The wavy line's thickness.
const WAVY: f32 = 1.0;
/// The gutter glyph's tooltip width (the gutter tooltip anatomy).
const TIP_W: f32 = 300.0;
/// The gutter glyph's tooltip lists this many messages at most.
const TIP_MAX: usize = 3;

/// An item of the field (a slot of the plan's `SlotMap`: a plain map keyed by a counter, since
/// the editor's manifest has no slot-map crate and M5 adds none).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DiagId(pub u64);

/// One push: `source`'s diagnostics in `scope` (bytes at `version`; `None`: the whole
/// document), replacing what that source had there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsPush {
    pub source: DiagSource,
    pub version: u64,
    /// The statement the items belong to (a container range; an execution error goes stale
    /// when an edit touches it).
    pub scope: Option<Range<usize>>,
    pub items: Vec<EditorDiagnostic>,
}

/// How many items the field holds, draws, and holds back (R-M5-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiagnosticsSummary {
    pub stored: usize,
    pub drawn: usize,
    pub held: usize,
}

/// An item of the field.
#[derive(Debug, Clone)]
struct Entry {
    /// Its range is the current text's.
    diag: EditorDiagnostic,
    /// Not drawn yet (R-M5-13).
    held: bool,
    /// The push's scope, mapped as a container range (the execution error's statement).
    unit: Option<Range<usize>>,
}

/// One drawn item (the frame's view of the field).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Drawn {
    pub id: DiagId,
    pub range: Range<usize>,
    pub severity: Severity,
    pub source: DiagSource,
    pub stale: bool,
}

/// The field (P11: the module's state in `EditorView`).
pub struct DiagnosticsField {
    /// Both ends of every item, by source (`source as usize`).
    by_source: [AnchorSet<DiagId>; DiagSource::COUNT],
    items: HashMap<DiagId, Entry>,
    next: u64,
    /// Bumped by every change of what is drawn (the drawn list is cached by it).
    generation: u64,
    drawn: RefCell<Option<(u64, Arc<[Drawn]>)>>,
    /// Semantic and lint pushes waiting out [`DEBOUNCE`].
    pending: Vec<DiagnosticsPush>,
    debounce: Option<Task<()>>,
    /// Releases the held parse errors after [`PARSE_IDLE`].
    idle: Option<Task<()>>,
    /// When the text last changed (`None`: not since the editor opened).
    last_edit: Option<Instant>,
    /// The rows whose glyph the last frame drew.
    pub(crate) rows: Vec<u32>,
}

impl Default for DiagnosticsField {
    fn default() -> Self {
        DiagnosticsField {
            by_source: std::array::from_fn(|_| AnchorSet::default()),
            items: HashMap::new(),
            next: 0,
            generation: 0,
            drawn: RefCell::new(None),
            pending: Vec::new(),
            debounce: None,
            idle: None,
            last_edit: None,
            rows: Vec::new(),
        }
    }
}

impl std::fmt::Debug for DiagnosticsField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiagnosticsField")
            .field("items", &self.items.len())
            .field("pending", &self.pending.len())
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

/// The key a repeated diagnostic keeps (a push that repeats a shown one keeps it shown).
fn same(a: &EditorDiagnostic, b: &EditorDiagnostic) -> bool {
    a.range == b.range && a.severity == b.severity && a.message == b.message && a.code == b.code
}

/// Ranks by severity, then text order.
fn rank(a: &EditorDiagnostic) -> (std::cmp::Reverse<Severity>, usize, usize) {
    (std::cmp::Reverse(a.severity), a.range.start, a.range.end)
}

impl DiagnosticsField {
    fn touch(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    fn insert(&mut self, diag: EditorDiagnostic, held: bool, unit: Option<Range<usize>>) {
        self.next += 1;
        let id = DiagId(self.next);
        let r = diag.range.clone();
        let set = &mut self.by_source[diag.source as usize];
        set.insert(r.start, Bias::After, MapMode::TrackDel, id);
        let end_bias = if r.is_empty() {
            Bias::After
        } else {
            Bias::Before
        };
        set.insert(r.end, end_bias, MapMode::TrackDel, id);
        self.items.insert(id, Entry { diag, held, unit });
    }

    /// Removes `ids` (their anchors too).
    fn remove(&mut self, ids: &[DiagId]) {
        if ids.is_empty() {
            return;
        }
        for id in ids {
            self.items.remove(id);
        }
        let items = &self.items;
        for set in &mut self.by_source {
            set.retain(|id| items.contains_key(id));
        }
    }

    /// Maps every item through `desc`: execution errors whose statement it touched go stale;
    /// an item whose text it deleted goes.
    fn map(&mut self, desc: &ChangeDesc) {
        if self.items.is_empty() {
            return;
        }
        let edits: Vec<Range<usize>> = desc.replaced().map(|(old, _)| old).collect();
        for e in self.items.values_mut() {
            // ## m5-t39x-fr1 (M5): a fix belongs to the version it was offered at; a mapped
            // item offers none (no Apply fix) until the next push brings the new version's.
            e.diag.fixes.clear();
            if let Some(unit) = e.unit.clone() {
                if e.diag.source == DiagSource::Execution
                    && edits
                        .iter()
                        .any(|r| r.start <= unit.end && r.end >= unit.start)
                {
                    e.diag.stale = true;
                }
                e.unit = desc.map_range(unit, RangeKind::Container);
            }
        }
        for set in &mut self.by_source {
            if !set.is_empty() {
                set.map(desc);
            }
        }
        let mut ends: HashMap<DiagId, (usize, usize, u8)> = HashMap::new();
        for set in &self.by_source {
            for (at, id) in set.iter() {
                let e = ends.entry(*id).or_insert((at, at, 0));
                e.0 = e.0.min(at);
                e.1 = e.1.max(at);
                e.2 += 1;
            }
        }
        self.items.retain(|id, e| match ends.get(id) {
            Some(&(s, end, 2)) => {
                // The text it marked is gone: the item goes with it.
                if !e.diag.range.is_empty() && s == end {
                    return false;
                }
                e.diag.range = s..end;
                true
            }
            _ => false,
        });
        let items = &self.items;
        for set in &mut self.by_source {
            set.retain(|id| items.contains_key(id));
        }
        self.touch();
    }

    /// The drawn items: not held, at most [`MAX_DRAWN`] (the most severe first, then in text
    /// order), in text order. Cached until the field changes.
    pub(crate) fn drawn(&self) -> Arc<[Drawn]> {
        if let Some((g, d)) = self.drawn.borrow().as_ref()
            && *g == self.generation
        {
            return d.clone();
        }
        let mut all: Vec<(&DiagId, &Entry)> = self.items.iter().filter(|(_, e)| !e.held).collect();
        all.sort_by(|a, b| rank(&a.1.diag).cmp(&rank(&b.1.diag)).then(a.0.cmp(b.0)));
        all.truncate(MAX_DRAWN);
        let mut out: Vec<Drawn> = all
            .into_iter()
            .map(|(id, e)| Drawn {
                id: *id,
                range: e.diag.range.clone(),
                severity: e.diag.severity,
                source: e.diag.source,
                stale: e.diag.stale,
            })
            .collect();
        out.sort_by(|a, b| {
            (
                a.range.start,
                a.range.end,
                std::cmp::Reverse(a.severity),
                a.id,
            )
                .cmp(&(
                    b.range.start,
                    b.range.end,
                    std::cmp::Reverse(b.severity),
                    b.id,
                ))
        });
        let out: Arc<[Drawn]> = Arc::from(out);
        *self.drawn.borrow_mut() = Some((self.generation, out.clone()));
        out
    }

    /// The item `id` (its range at the current text).
    fn get(&self, id: DiagId) -> Option<&EditorDiagnostic> {
        self.items.get(&id).map(|e| &e.diag)
    }

    fn any_held(&self) -> bool {
        self.items.values().any(|e| e.held)
    }
}

fn now(cx: &App) -> Instant {
    cx.background_executor().now()
}

/// The statement that holds the main caret (the language's statements, the first one whose
/// range holds the caret, ends included); without one, the caret's line.
fn caret_statement(v: &EditorView) -> Range<usize> {
    let snap = v.model.snapshot();
    let head = snap.selection.main().head;
    let spans = v.service.statements(v.doc, snap.version, head..head);
    if let Some(s) = spans
        .iter()
        .find(|s| s.smart.start <= head && head <= s.smart.end)
    {
        return s.smart.clone();
    }
    let buf = &snap.buffer;
    buf.line_range(buf.byte_to_line(head.min(buf.len_bytes())), false)
}

/// Whether an item belongs to a push's `scope`: its start inside the half-open range (an item
/// at the scope's end is the next statement's), or a zero-length item right at its end (a
/// missing token at the statement's end; ## m5-t08 fix round 1).
fn in_scope(item: &Range<usize>, scope: &Range<usize>) -> bool {
    (scope.start <= item.start && item.start < scope.end)
        || (item.is_empty() && item.start == scope.end)
}

fn in_range(item: &Range<usize>, stmt: &Range<usize>) -> bool {
    item.start <= stmt.end && item.end >= stmt.start
}

/// A push from the host or the service (`EditorView::push_diagnostics`): semantic and lint
/// pushes wait out [`DEBOUNCE`] (a newer one restarts the wait); the others apply now.
pub(crate) fn push(v: &mut EditorView, push: DiagnosticsPush, cx: &mut Context<EditorView>) {
    if matches!(push.source, DiagSource::Semantic | DiagSource::Lint) {
        // ## m5-t08 fix round 1: only the latest push of a source for a statement waits (a
        // whole-document push supersedes every waiting one of its source).
        v.diagnostics
            .pending
            .retain(|p| p.source != push.source || (push.scope.is_some() && p.scope != push.scope));
        v.diagnostics.pending.push(push);
        let timer = cx.background_executor().timer(DEBOUNCE);
        v.diagnostics.debounce = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |v, cx| {
                v.diagnostics.debounce = None;
                let pending = std::mem::take(&mut v.diagnostics.pending);
                for p in pending {
                    apply(v, p, cx);
                }
                cx.notify();
            });
        }));
        return;
    }
    apply(v, push, cx);
    cx.notify();
}

/// Applies a push: rebases it to the current text, replaces the source's items in its scope
/// and decides which parse errors wait.
fn apply(v: &mut EditorView, mut push: DiagnosticsPush, cx: &mut Context<EditorView>) {
    let snap = v.model.snapshot();
    let current = snap.version;
    let len = snap.buffer.len_bytes();
    // Keep the most severe of a huge push only: no more than that can be drawn.
    if push.items.len() > MAX_DRAWN {
        push.items.sort_by_key(rank);
        push.items.truncate(MAX_DRAWN);
    }
    let mut stale_from_log = false;
    let (scope, items) = if push.version == current {
        (push.scope.clone(), push.items)
    } else {
        let log = v.model.changelog();
        let scope = match push.scope.clone() {
            None => None,
            Some(s) => match log.rebase(push.version, s, RangeKind::Container) {
                Rebased::Mapped(r) => Some(r),
                Rebased::Deleted | Rebased::TooOld => return,
            },
        };
        let Some(descs) = log.descs_since(push.version) else {
            return;
        };
        let descs: Vec<&ChangeDesc> = descs.collect();
        // The execution error's statement was edited since it ran.
        if let Some(mut unit) = push.scope.clone() {
            for d in &descs {
                if d.replaced()
                    .any(|(old, _)| old.start <= unit.end && old.end >= unit.start)
                {
                    stale_from_log = true;
                }
                match d.map_range(unit, RangeKind::Container) {
                    Some(r) => unit = r,
                    None => break,
                }
            }
        }
        let mut set: AnchorSet<usize> = AnchorSet::default();
        for (i, d) in push.items.iter().enumerate() {
            set.insert(d.range.start, Bias::After, MapMode::TrackDel, i);
            let b = if d.range.is_empty() {
                Bias::After
            } else {
                Bias::Before
            };
            set.insert(d.range.end, b, MapMode::TrackDel, i);
        }
        for d in &descs {
            set.map(d);
        }
        let mut ends: Vec<(usize, usize, u8)> = vec![(usize::MAX, 0, 0); push.items.len()];
        for (at, i) in set.iter() {
            let e = &mut ends[*i];
            e.0 = e.0.min(at);
            e.1 = e.1.max(at);
            e.2 += 1;
        }
        let items = push
            .items
            .into_iter()
            .zip(ends)
            .filter_map(|(mut d, (s, e, n))| {
                (n == 2 && !(s == e && !d.range.is_empty())).then(|| {
                    d.range = s..e;
                    // ## m5-t39x-fr1 (M5): an older version's fixes are not offered.
                    d.fixes.clear();
                    d
                })
            })
            .collect();
        (scope, items)
    };
    let source = push.source;
    // What the source had in the scope goes; a shown parse error a push repeats stays shown.
    let gone: Vec<DiagId> = v
        .diagnostics
        .items
        .iter()
        .filter(|(_, e)| {
            e.diag.source == source && scope.as_ref().is_none_or(|s| in_scope(&e.diag.range, s))
        })
        .map(|(id, _)| *id)
        .collect();
    let shown: Vec<EditorDiagnostic> = gone
        .iter()
        .filter_map(|id| v.diagnostics.items.get(id))
        .filter(|e| !e.held)
        .map(|e| e.diag.clone())
        .collect();
    v.diagnostics.remove(&gone);
    let idle_passed = v
        .diagnostics
        .last_edit
        .is_none_or(|t| now(cx).saturating_duration_since(t) >= PARSE_IDLE);
    let stmt = (source == DiagSource::Parse && !idle_passed).then(|| caret_statement(v));
    let mut held_any = false;
    for mut d in items {
        if d.range.end > len || d.range.start > d.range.end {
            continue;
        }
        d.source = source;
        d.stale |= stale_from_log && source == DiagSource::Execution;
        let held = stmt
            .as_ref()
            .is_some_and(|s| in_range(&d.range, s) && !shown.iter().any(|o| same(o, &d)));
        held_any |= held;
        v.diagnostics.insert(d, held, scope.clone());
    }
    v.diagnostics.touch();
    if held_any {
        arm_idle(v, cx);
    }
    // ## m5-t08 fix round 1: an open card shows the field's diagnostic as it is now.
    crate::hover::diagnostics_changed(v, cx);
}

/// (Re)arms the idle release: [`PARSE_IDLE`] after the last edit.
fn arm_idle(v: &mut EditorView, cx: &mut Context<EditorView>) {
    let at = now(cx);
    let since = v
        .diagnostics
        .last_edit
        .map_or(PARSE_IDLE, |t| at.saturating_duration_since(t));
    let timer = cx
        .background_executor()
        .timer(PARSE_IDLE.saturating_sub(since));
    v.diagnostics.idle = Some(cx.spawn(async move |this, cx| {
        timer.await;
        let _ = this.update(cx, |v, cx| {
            v.diagnostics.idle = None;
            if release(v, None) {
                crate::hover::diagnostics_changed(v, cx);
                cx.notify();
            }
        });
    }));
}

/// Releases the held items outside `stmt` (`None`: all of them); `true` when any was.
fn release(v: &mut EditorView, stmt: Option<&Range<usize>>) -> bool {
    let mut any = false;
    for e in v.diagnostics.items.values_mut() {
        if e.held && stmt.is_none_or(|s| !in_range(&e.diag.range, s)) {
            e.held = false;
            any = true;
        }
    }
    if any {
        v.diagnostics.touch();
    }
    any
}

/// Every commit, from the fan-out: the items follow the text (execution errors whose statement
/// an edit touched go stale), and a held parse error shows when the caret left its statement.
pub(crate) fn on_commit(
    v: &mut EditorView,
    committed: &Committed,
    text_changed: bool,
    cx: &mut Context<EditorView>,
) {
    if text_changed {
        v.diagnostics.last_edit = Some(now(cx));
        v.diagnostics.map(&committed.desc);
    }
    if v.diagnostics.any_held() {
        let stmt = caret_statement(v);
        release(v, Some(&stmt));
        if text_changed && v.diagnostics.any_held() {
            arm_idle(v, cx);
        }
    }
}

/// The drawn items as diagnostics, at the current text, in text order
/// (`EditorView::drawn_diagnostics`).
pub(crate) fn drawn_diagnostics(v: &EditorView) -> Vec<EditorDiagnostic> {
    let f = &v.diagnostics;
    f.drawn()
        .iter()
        .filter_map(|d| f.get(d.id).cloned())
        .collect()
}

// ## m5-t39x-fr1 (M3)
/// Hands `f` the drawn items in text order, in place (`EditorView::with_drawn_diagnostics`).
pub(crate) fn with_drawn<'v, R>(
    v: &'v EditorView,
    f: impl FnOnce(&mut dyn Iterator<Item = &'v EditorDiagnostic>) -> R,
) -> R {
    let field = &v.diagnostics;
    let drawn = field.drawn();
    let mut items = drawn.iter().filter_map(|d| field.get(d.id));
    f(&mut items)
}

/// How many items the field holds, draws and holds back.
pub(crate) fn summary(v: &EditorView) -> DiagnosticsSummary {
    let f = &v.diagnostics;
    DiagnosticsSummary {
        stored: f.items.len(),
        drawn: f.drawn().len(),
        held: f.items.values().filter(|e| e.held).count(),
    }
}

// ---- hues and words -------------------------------------------------------------------------

/// The inks of one frame (Hue Is Meaning, R-M5-41: red only for errors).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Hues {
    pub red: Hsla,
    pub amber: Hsla,
    pub blue: Hsla,
    pub text_2: Hsla,
    pub text_3: Hsla,
}

impl Hues {
    pub(crate) fn of(cx: &App) -> Hues {
        let theme = cx
            .try_global::<Theme>()
            .copied()
            .unwrap_or_else(|| Theme::new(ThemeMode::Dark));
        let c = &theme.tokens.colors;
        Hues {
            red: c.red.to_hsla(),
            amber: c.amber.to_hsla(),
            blue: c.blue.to_hsla(),
            text_2: c.text_2.to_hsla(),
            text_3: c.text_3.to_hsla(),
        }
    }

    /// A severity's ink (`stale`: `text_3`; a hint: `text_2`).
    pub(crate) fn of_severity(&self, severity: Severity, stale: bool) -> Hsla {
        if stale {
            return self.text_3;
        }
        match severity {
            Severity::Error => self.red,
            Severity::Warning => self.amber,
            Severity::Info => self.blue,
            Severity::Hint => self.text_2,
        }
    }
}

/// A severity's glyph (the gutter, the card): the shape always carries it too.
pub(crate) fn glyph(severity: Severity) -> IconName {
    match severity {
        Severity::Error => IconName::CircleX,
        Severity::Warning => IconName::TriangleAlert,
        // `lightbulb` is not bundled (ADR 0007 `## m5-t08`); a hint never reaches the gutter.
        Severity::Info | Severity::Hint => IconName::Info,
    }
}

/// The severity's word as `hv-diag-a11y`'s selector.
fn severity_key(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Hint => "hint",
    }
}

/// "Warning: Comparing with = NULL is never true" (the glyph's name, the editor's
/// description, the F8 announcement).
pub(crate) fn spoken(cx: &App, d: &EditorDiagnostic) -> SharedString {
    crate::commands::message(
        cx,
        "hv-diag-a11y",
        &[
            ("severity", UiArg::Text(severity_key(d.severity).into())),
            ("message", UiArg::Text(d.message.clone())),
        ],
    )
}

// ---- the squiggles ---------------------------------------------------------------------------

/// Paints the squiggles of the painted rows (the text area's mask): each row's drawn items, the
/// most severe [`MAX_RUNS_PER_LINE`].
pub(crate) fn paint_squiggles(v: &EditorView, layout: &FrameLayout, window: &mut Window, cx: &App) {
    let drawn = v.diagnostics.drawn();
    if drawn.is_empty() || layout.lines.is_empty() {
        return;
    }
    let hues = Hues::of(cx);
    let lh = layout.rows().line_height;
    let advance = layout.advance;
    let area = layout.rows().bounds;
    // ## m5-t08 fix round 1 (I3): every mark is clipped to the visible text area before it is
    // painted (a long line's run, a statement-wide info), and a row's dotted runs are merged, so
    // a frame paints at most one dot per 2 px of the visible width per row.
    let (left, right) = (f32::from(area.left()), f32::from(area.right()));
    // Fix round 1 (minor): one sweep over the rows (the items are in text order), not a scan of
    // every earlier item per row.
    let mut next = 0;
    let mut active: Vec<&Drawn> = Vec::new();
    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
        for row in &layout.lines {
            let lb = row.line_bytes.clone();
            while next < drawn.len() && drawn[next].range.start <= lb.end {
                active.push(&drawn[next]);
                next += 1;
            }
            active.retain(|d| d.range.end >= lb.start);
            let mut on_row: SmallVec<[(Severity, bool, usize, usize); 8]> = SmallVec::new();
            for d in active.iter() {
                if d.range.is_empty() {
                    if lb.start <= d.range.start && d.range.start <= lb.end {
                        on_row.push((d.severity, d.stale, d.range.start, d.range.start));
                    }
                    continue;
                }
                let s = d.range.start.max(lb.start);
                let e = d.range.end.min(lb.end);
                if s < e {
                    on_row.push((d.severity, d.stale, s, e));
                }
            }
            if on_row.is_empty() {
                continue;
            }
            on_row.sort_by_key(|r| std::cmp::Reverse(r.0));
            on_row.truncate(MAX_RUNS_PER_LINE);
            // ## m5-t12b (named lines; ADR 0007 `## m5-t12b`): a wrapped line draws each item
            // on every visual row it covers, under that row's baseline; a zero-length item at
            // a wrap point on the row it starts (where the caret there is drawn).
            let below = crate::paint::baseline(row, lh) - row.top + px(UNDER_GAP);
            for k in 0..row.subs.len().max(1) {
                let sub = row.sub_bytes(k);
                let y = row.sub_top(k, lh) + below;
                let mut dotted: SmallVec<[(f32, f32); 8]> = SmallVec::new();
                for &(severity, stale, s0, e0) in &on_row {
                    let (s, e) = if e0 > s0 {
                        let (a, b) = (s0.max(sub.start), e0.min(sub.end));
                        if a >= b {
                            continue;
                        }
                        (a, b)
                    } else {
                        if row.sub_of(s0) != k {
                            continue;
                        }
                        (s0, e0)
                    };
                    let x0 = crate::paint::wx(layout, row.vx(k, layout.row_x(row, s)));
                    let x1 = crate::paint::wx(layout, row.vx(k, layout.row_x(row, e)));
                    // A zero-length range (an error at the end) is one cell.
                    let w = if e > s { (x1 - x0).max(1.0) } else { advance };
                    let (c0, c1) = (x0.max(left), (x0 + w).min(right));
                    if c1 <= c0 {
                        continue;
                    }
                    let color = hues.of_severity(severity, stale);
                    match (severity, stale) {
                        (Severity::Hint, false) => {
                            // The dots sit at the range's start: drawn only when it is in view
                            // (## m5-t12b: on the row holding the start).
                            if x0 < left || row.sub_of(s0) != k {
                                continue;
                            }
                            for i in 0..3 {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(x0 + 4.0 * i as f32), y),
                                        size(px(2.0), px(2.0)),
                                    ),
                                    color,
                                ));
                            }
                        }
                        (Severity::Info, false) => dotted.push((c0, c1)),
                        _ => window.paint_underline(
                            point(px(c0), y),
                            px(c1 - c0),
                            &UnderlineStyle {
                                thickness: px(WAVY),
                                color: Some(color),
                                wavy: true,
                            },
                        ),
                    }
                }
                if dotted.is_empty() {
                    continue;
                }
                dotted.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut merged: SmallVec<[(f32, f32); 8]> = SmallVec::new();
                for (a, b) in dotted {
                    match merged.last_mut() {
                        Some(last) if a <= last.1 => last.1 = last.1.max(b),
                        _ => merged.push((a, b)),
                    }
                }
                for (a, b) in merged {
                    let mut x = a;
                    while x < b {
                        window.paint_quad(fill(
                            Bounds::new(point(px(x), y + px(1.0)), size(px(1.0), px(1.0))),
                            hues.blue,
                        ));
                        x += 2.0;
                    }
                }
            }
        }
    });
}

// ---- the gutter column -----------------------------------------------------------------------

/// One frame's diagnostics glyphs (laid out in [`prepaint_gutter`], painted by
/// [`paint_gutter`]).
#[derive(Default)]
pub(crate) struct GlyphFrame {
    elements: RefCell<Vec<AnyElement>>,
    pub rows: Vec<u32>,
}

impl std::fmt::Debug for GlyphFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlyphFrame")
            .field("rows", &self.rows)
            .finish_non_exhaustive()
    }
}

/// The glyph rows of the painted rows: each row (a folded header: with the lines it hides) and
/// the items that give it its glyph, most severe first.
fn glyph_rows(v: &EditorView, g: &GutterCtx<'_>) -> Vec<(u32, Vec<EditorDiagnostic>)> {
    let drawn = v.diagnostics.drawn();
    if drawn.is_empty() {
        return Vec::new();
    }
    let buf = &g.snapshot.buffer;
    let mut out: Vec<(u32, Vec<EditorDiagnostic>)> = Vec::new();
    for d in drawn.iter() {
        if d.severity == Severity::Hint || d.stale || d.source == DiagSource::Execution {
            continue;
        }
        let own =
            u32::try_from(buf.byte_to_line(d.range.start.min(buf.len_bytes()))).unwrap_or(u32::MAX);
        let Some(row) = g.overlay.row_showing(own) else {
            continue;
        };
        let Some(diag) = v.diagnostics.get(d.id).cloned() else {
            continue;
        };
        // The items come in text order, so their rows do too (fix round 1: no search).
        match out.last_mut() {
            Some((l, list)) if *l == row.line => list.push(diag),
            _ => out.push((row.line, vec![diag])),
        }
    }
    for (_, list) in &mut out {
        list.sort_by_key(rank);
    }
    out.sort_by_key(|(l, _)| *l);
    out
}

/// Lays out the diagnostics column's glyphs (prepaint): at x = 22 of the gutter, 12 px, in
/// the row's most severe hue; each an image named for its first item, with a tooltip listing
/// the row's messages.
pub(crate) fn prepaint_gutter(
    v: &EditorView,
    g: &GutterCtx<'_>,
    window: &mut Window,
    cx: &mut App,
) -> GlyphFrame {
    let mut out = GlyphFrame::default();
    let hues = Hues::of(cx);
    for (line, list) in glyph_rows(v, g) {
        let Some(first) = list.first() else {
            continue;
        };
        let top = g.top_of(line);
        let name = spoken(cx, first);
        let tip = DiagTip {
            lines: list
                .iter()
                .take(TIP_MAX)
                .map(|d| (d.severity, d.message.clone(), d.code.clone()))
                .collect(),
            more: list.len().saturating_sub(TIP_MAX),
        };
        let ink = hues.of_severity(first.severity, false);
        let icon = glyph(first.severity);
        let mut el = div()
            .id(("hv-diag-glyph", u64::from(line)))
            .debug_selector(move || format!("diag-glyph-{line}"))
            .w(px(GLYPH_W))
            .h(g.line_height)
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(icon).size(IconSize::Chrome).color(ink))
            .tooltip(move |_, cx| tip.clone().view(cx))
            .declare_full(A11yDecl::new(Role::Image, name))
            .into_any_element();
        el.prepaint_as_root(
            point(g.bounds.left() + px(COLUMN_X), top),
            size(
                AvailableSpace::Definite(px(GLYPH_W)),
                AvailableSpace::Definite(g.line_height),
            ),
            window,
            cx,
        );
        out.elements.borrow_mut().push(el);
        out.rows.push(line);
    }
    out
}

/// Paints the glyphs laid out by [`prepaint_gutter`].
pub(crate) fn paint_gutter(f: &GlyphFrame, window: &mut Window, cx: &mut App) {
    for el in f.elements.borrow_mut().iter_mut() {
        el.paint(window, cx);
    }
}

/// A glyph's tooltip: the row's messages (at most three, each with its glyph and code), then
/// "n more".
#[derive(Clone)]
struct DiagTip {
    lines: Vec<(Severity, SharedString, Option<SharedString>)>,
    more: usize,
}

impl DiagTip {
    fn view(self, cx: &mut App) -> AnyView {
        cx.new(|_| self).into()
    }
}

impl Render for DiagTip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let hues = Hues::of(cx);
        let (ink, dim) = (t.colors.text.to_hsla(), t.colors.text_2.to_hsla());
        let mut col = popover_surface(&theme)
            .w(px(TIP_W))
            .px(px(8.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(4.0));
        for (severity, message, code) in &self.lines {
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(6.0))
                    .child(
                        div().flex_none().pt(px(2.0)).child(
                            Icon::new(glyph(*severity))
                                .size(IconSize::Chrome)
                                .color(hues.of_severity(*severity, false)),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(paragraph(
                                message.clone(),
                                TextSource::Data,
                                t.type_ramp.body_sm,
                                ink,
                            ))
                            .children(code.clone().map(|c| {
                                paragraph(c, TextSource::Data, t.type_ramp.mono_micro, dim)
                            })),
                    ),
            );
        }
        if self.more > 0 {
            col = col.child(paragraph(
                crate::commands::message(
                    cx,
                    "hv-diag-tip-more",
                    &[("n", UiArg::Count(self.more as u64))],
                ),
                TextSource::Fluent,
                t.type_ramp.caption,
                dim,
            ));
        }
        col
    }
}

// ---- the scrollbar and the folded headers ----------------------------------------------------

/// One scrollbar mark: the lines (end exclusive), its severity's rank and its ink.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackMark {
    pub lines: Range<u32>,
    pub rank: u8,
    pub color: Hsla,
}

/// The scrollbar marks of the drawn items (no hints), in text order.
pub(crate) fn track_marks(v: &EditorView, cx: &App) -> Vec<TrackMark> {
    let drawn = v.diagnostics.drawn();
    if drawn.is_empty() {
        return Vec::new();
    }
    let hues = Hues::of(cx);
    let buf = v.model.buffer();
    let line = |b: usize| u32::try_from(buf.byte_to_line(b.min(buf.len_bytes()))).unwrap_or(0);
    drawn
        .iter()
        .filter(|d| d.severity != Severity::Hint)
        .map(|d| TrackMark {
            lines: line(d.range.start)..line(d.range.start) + 1,
            rank: if d.stale { 0 } else { d.severity as u8 + 1 },
            color: hues.of_severity(d.severity, d.stale),
        })
        .collect()
}

/// The errors drawn on lines `first..=last` (a fold's hidden lines; stale ones not counted).
pub(crate) fn errors_on(v: &EditorView, first: u32, last: u32) -> usize {
    let drawn = v.diagnostics.drawn();
    if drawn.is_empty() || first > last {
        return 0;
    }
    let buf = v.model.buffer();
    let lo = buf.line_to_byte(first as usize);
    let hi = buf.line_range(last as usize, true).end;
    drawn
        .iter()
        .filter(|d| {
            d.severity == Severity::Error && !d.stale && lo <= d.range.start && d.range.start < hi
        })
        .count()
}

/// From a folded header's inlay to its error badge.
pub(crate) const BADGE_GAP: f32 = 6.0;

/// A folded header's error badge (NOTES surface 3): `circle-x` 12 px red and the count of the
/// errors on the lines the fold hides (`header` is the fold's first line, `last` its last),
/// mono 11 in ink; its tooltip "n errors inside the fold". `None` when there is none.
pub(crate) fn fold_badge(v: &EditorView, header: u32, last: u32, cx: &App) -> Option<AnyElement> {
    let n = errors_on(v, header + 1, last);
    if n == 0 {
        return None;
    }
    let theme = cx
        .try_global::<Theme>()
        .copied()
        .unwrap_or_else(|| Theme::new(ThemeMode::Dark));
    let t = theme.tokens;
    let tip = crate::commands::message(cx, "hv-diag-fold-badge", &[("n", UiArg::Count(n as u64))]);
    let name = tip.clone();
    Some(
        div()
            .id(("hv-fold-badge", u64::from(header)))
            .debug_selector(move || format!("fold-badge-{header}"))
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(3.0))
            .h(px(14.0))
            .child(
                Icon::new(IconName::CircleX)
                    .size(IconSize::Chrome)
                    .color(t.colors.red.to_hsla()),
            )
            .child(hacivat_ui::text::Label::new(
                SharedString::from(n.to_string()),
                TextSource::Data,
                t.type_ramp.mono_micro,
                t.colors.text.to_hsla(),
            ))
            .tooltip(move |_, cx| hacivat_ui::popover::Tip::view(tip.clone(), cx))
            .declare_full(A11yDecl::new(Role::Image, name))
            .into_any_element(),
    )
}

// ---- navigation, the card's part, the description --------------------------------------------

/// The drawn problems (no hints), in text order.
fn problems(v: &EditorView) -> Vec<Drawn> {
    v.diagnostics
        .drawn()
        .iter()
        .filter(|d| d.severity != Severity::Hint)
        .cloned()
        .collect()
}

/// `editor.next_problem` (`back`: `prev_problem`): the caret to the next (previous) problem's
/// start in text order, wrapping; the fold hiding it opens (the commit's reveal), its line is
/// centred when it is out of view, the focus stays, and the problem is announced.
pub(crate) fn step(v: &mut EditorView, back: bool, cx: &mut Context<EditorView>) {
    let list = problems(v);
    if list.is_empty() {
        return;
    }
    let head = v.model.selection().main().head;
    let target = if back {
        list.iter()
            .rev()
            .find(|d| d.range.start < head)
            .or(list.last())
    } else {
        list.iter().find(|d| d.range.start > head).or(list.first())
    };
    let Some(target) = target.cloned() else {
        return;
    };
    let at = target.range.start;
    v.scroll.center = true;
    crate::commands::select(
        v,
        hacivat_text::SelectionRange {
            anchor: at,
            head: at,
            goal_x: None,
            assoc: Bias::After,
        },
        hacivat_text::UserEvent::Move,
        cx,
    );
    // The caret was already there (one problem, wrapping onto itself): no reveal follows, and
    // the centring must not wait for an unrelated one.
    if !v.scroll.reveal {
        v.scroll.center = false;
    }
    if let Some(d) = v.diagnostics.get(target.id).cloned() {
        let line = v.model.buffer().byte_to_line(at) as u64 + 1;
        let text = crate::commands::message(
            cx,
            "hv-diag-at-line",
            &[
                ("text", UiArg::Text(spoken(cx, &d))),
                ("line", UiArg::Count(line)),
            ],
        );
        crate::commands::say(v, text, cx);
    }
}

/// The most severe drawn item at `offset` (its range holds it, ends included).
pub(crate) fn at_offset(v: &EditorView, offset: usize) -> Option<EditorDiagnostic> {
    let f = &v.diagnostics;
    f.drawn()
        .iter()
        .filter(|d| d.range.start <= offset && offset <= d.range.end)
        .filter_map(|d| f.get(d.id))
        .min_by_key(|d| rank(d))
        .cloned()
}

/// The card's diagnostic part for the item at `offset`: its message, its code, "Edited since it
/// ran" when stale, and Apply fix for its first fix.
pub(crate) fn hover_part(
    v: &EditorView,
    offset: usize,
    cx: &App,
) -> Option<(Range<usize>, HoverPart)> {
    let d = at_offset(v, offset)?;
    let mut rows = Vec::new();
    if let Some(code) = &d.code {
        rows.push(HoverRow {
            label: SharedString::default(),
            value: code.clone(),
            code: true,
        });
    }
    if d.stale {
        rows.push(HoverRow {
            label: SharedString::default(),
            value: crate::commands::message(cx, "hv-diag-stale", &[]),
            code: false,
        });
    }
    let action = d.fixes.first().map(|fix| HoverAction {
        label: crate::commands::message(cx, "hv-hover-apply", &[]),
        target: HoverTarget::Fix(*fix),
    });
    Some((
        d.range.clone(),
        HoverPart {
            severity: Some(d.severity),
            stale: d.stale,
            title: d.message.clone(),
            rows,
            source: None,
            verbatim: None,
            action,
        },
    ))
}

/// The editor's accessible description: the diagnostic under the main caret, if any.
pub(crate) fn caret_description(v: &EditorView, cx: &App) -> Option<SharedString> {
    let head = v.model.selection().main().head;
    at_offset(v, head).map(|d| spoken(cx, &d))
}
