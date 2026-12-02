// ## m5-t47b (HV-EXEC-13 views; R-M5-37; design/m5-language NOTES surface 9)
//! The Plan tab of a console's results (Task 47b): the last plan an explain fetched for the
//! console (`exec_ui::explain` sends it), shown as a tree, a table or the server's text.
//!
//! - **The tab** follows Output in the results strip (`list-tree`), once an explain opened it
//!   ([`begin`]). A new explain replaces the plan; the tab stays until the console closes.
//! - **The toolbar** (34 px, the Overflow Rule bar): the view switch **Tree · Table · Raw
//!   text** (one Tab stop, ← and → move and press, Enter and Space press); the note ("Estimated
//!   plan · the statement did not run", or "Ran with ANALYZE in a read-only transaction, then
//!   rolled back · 41.9 ms"); at the right the engine (mono, connection data) and Copy (a Tool
//!   button: the server's plan text). The engine leaves first, then Copy moves into ⋯; the
//!   note wraps last.
//! - **Tree**: the M4 tree widget (`hacivat_ui::tree::TreeView`, ADR 0007 `## m4-t08`) over the
//!   normalized plan, so its keyboard, scroll anchoring and accessibility are the explorer's:
//!   ↑/↓, → expands or enters, ← collapses or leaves, Home/End, PageUp/PageDown. A row is the
//!   operation (an engine term, untranslated), the object and condition (mono, `text-2`) and
//!   the estimates at the right (rows, cost, and with ANALYZE the time). A step that never ran
//!   is dimmed. **Still Focus (R-DF-8):** expanding a node grows the tree downward from it; the
//!   rows above keep their place (the widget anchors its first visible row by key).
//! - **Table**: one row per step in tree order (the operation indented by depth), Object,
//!   Est. rows, Cost, Rows, Time, Loops; numbers right-aligned mono in the format locale, "—"
//!   where the engine gave none (SQLite). Each row takes the focus in turn (the table is one
//!   Tab stop: the cursor row's), and the body is a [`FollowFocus`] container, so the focused
//!   row is shown by the least scroll and never moves otherwise. With ANALYZE the time carries
//!   a 56 × 6 neutral bar, the step's own share of the statement's time (`text-2` on
//!   `seam-soft`): **Hue Is Meaning**, the costliest step is never red.
//! - **Raw text**: the server's plan verbatim in mono, wrapped, scrolled by the keyboard while
//!   it has the focus. A plan Hacivat could not read opens here with Tree and Table disabled and
//!   a note saying why: its format (`Plan::Raw`), or its size (`TooLarge`, `TooManyRows`: never
//!   read, never parsed). The first [`RAW_MAX_LINES`] lines are drawn; Copy copies it all.
//! - **States**: while the `EXPLAIN` is on its way the tab says so with the static amber run
//!   marker (Stop cancels it through the request's number, `exec_ui::explain`); a stop, a
//!   refusal by the server (its message verbatim under a translated caption) and a lost
//!   connection each say what happened.
//!
//! Plans are untrusted server output, already bounded by the readers (`hacivat_exec::explain`):
//! names and conditions are drawn as data, never translated or re-cased.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use hacivat_exec::explain::{
    ExplainMode, MAX_PLAN_BYTES, MAX_PLAN_NODES, NodeId, NodeTiming, Plan, PlanError, PlanNode,
    PlanTree, RawWhy,
};
use hacivat_l10n::{ArgValue, ExactDecimal, L10n};
use hacivat_ui::button::{Button, ButtonKind};
use hacivat_ui::follow::{FollowFocus, focus_probe};
use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::popover::{A11yNode, Declare as _, Tip};
use hacivat_ui::step_trail::run_marker;
use hacivat_ui::text::{Label, TextFn, TextSource, paragraph, scroll_viewport};
use hacivat_ui::toolbar::{Toolbar, ToolbarItem, Wrap};
use hacivat_ui::tree::{ChildState, TreeKey, TreeModel, TreeRowData, TreeView};
use hacivat_ui_core::gpui_surface::{
    AnyElement, App, AppContext as _, ClipboardItem, Entity, FocusHandle, Focusable as _, Global,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Point, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Window, accesskit,
    div, px,
};
use hacivat_ui_core::theme::{Theme, ThemeMode, focus_outline};

use crate::console::{ConsoleId, Consoles};
use crate::exec_ui::marks::message;
use crate::l10n_global::L10nGlobal;

/// The plan table's row height (NOTES surface 9: 21 px rows, a 30 px header).
pub const TABLE_ROW_PX: f32 = 21.0;
/// The plan table's header height.
pub const TABLE_HEADER_PX: f32 = 30.0;
/// Rows built beyond the ones on screen, above and below.
const TABLE_OVERSCAN: usize = 4;
/// The indent of one plan level in the table's Operation column.
const INDENT_PX: f32 = 14.0;
/// The share bar (NOTES surface 9: 56 × 6, neutral).
const SHARE_W_PX: f32 = 56.0;
const SHARE_H_PX: f32 = 6.0;
/// The most lines of the server's text the Raw view draws (Copy copies them all).
pub const RAW_MAX_LINES: usize = 1_000;
/// The most bytes of the server's text the Raw view draws.
const RAW_MAX_BYTES: usize = 256 << 10;
/// Expanding every node of a plan larger than this would hide its shape: deeper levels start
/// collapsed.
const EXPAND_ALL_MAX: usize = 2_000;
/// The levels expanded at first in a larger plan.
const EXPAND_LEVELS: usize = 3;
/// The width of the table's numeric columns and of its Object column.
const NUM_W_PX: f32 = 76.0;
const OBJ_W_PX: f32 = 190.0;
/// The details that hold a step's condition, in the order they are shown (engine terms).
const CONDITION_KEYS: [&str; 9] = [
    "Hash Cond",
    "Merge Cond",
    "Index Cond",
    "Recheck Cond",
    "Join Filter",
    "Filter",
    "attached_condition",
    "condition",
    "detail",
];

/// Which view the Plan tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PlanView {
    #[default]
    Tree,
    Table,
    Raw,
}

const VIEWS: [PlanView; 3] = [PlanView::Tree, PlanView::Table, PlanView::Raw];

/// Where a console's plan is.
#[derive(Debug, Clone)]
pub enum PlanStatus {
    /// The `EXPLAIN` is on its way: `seq` names the session request once it is sent (a stop
    /// cancels that request).
    Running { seq: Option<u64> },
    /// The plan arrived: a tree, or the server's text.
    Ready(Arc<Plan>),
    /// The user stopped it: there is no plan.
    Stopped,
    /// No plan: why (a Fluent ID), and the server's own message when it refused.
    Failed {
        why: &'static str,
        server: Option<Arc<str>>,
    },
}

/// A console's Plan tab.
pub struct PlanSlot {
    /// Which explain this is: a late answer to an older one is dropped.
    token: u64,
    mode: ExplainMode,
    /// The connection's engine and version (connection data, drawn mono).
    engine: SharedString,
    status: PlanStatus,
    view: PlanView,
    /// The statement's time with ANALYZE (ms): the root's measured time, else the wall clock.
    elapsed_ms: Option<f64>,
    tree: Option<Entity<TreeView<PlanModel>>>,
    /// The catalog the tree's texts were formatted with (a language switch rebuilds them).
    tree_l10n: Option<Arc<L10n>>,
    table: TableState,
    raw: RawState,
    switch: [FocusHandle; 3],
}

/// The table's keyboard row, its rows' focus, and its following scroll.
struct TableState {
    rows: Arc<[(NodeId, usize)]>,
    cursor: usize,
    handles: HashMap<usize, FocusHandle>,
    follow: FollowFocus,
    focus: FocusHandle,
}

/// The Raw view's focus and scroll.
struct RawState {
    focus: FocusHandle,
    scroll: ScrollHandle,
}

/// Every console's Plan tab.
#[derive(Default)]
struct ExplainPlans {
    slots: HashMap<ConsoleId, PlanSlot>,
    next_token: u64,
    /// Consoles whose explain is being prepared (resolved, classified, gated, maybe asking):
    /// a second one waits, as Run does.
    preparing: std::collections::HashSet<ConsoleId>,
    // ## m5-t47b fix round 1 (I-2)
    /// The stop of each explain not sent yet (a Stop before the send drops it: nothing is
    /// submitted, and no other request is cancelled).
    stops: HashMap<ConsoleId, tokio::sync::watch::Sender<bool>>,
}

impl Global for ExplainPlans {}

fn plans(cx: &App) -> Option<&ExplainPlans> {
    cx.try_global::<ExplainPlans>()
}

fn slot(console: ConsoleId, cx: &App) -> Option<&PlanSlot> {
    plans(cx)?.slots.get(&console)
}

fn slot_mut(console: ConsoleId, cx: &mut App) -> Option<&mut PlanSlot> {
    cx.default_global::<ExplainPlans>().slots.get_mut(&console)
}

/// Repaints console `console`'s results tile (it observes the results).
fn repaint(console: ConsoleId, cx: &mut App) {
    if let Some(results) = Consoles::get(cx, console).and_then(|s| s.results.clone()) {
        results.update(cx, |_, cx| cx.notify());
    }
}

// ---- the explain's progress (`exec_ui::explain`) --------------------------------------------

/// Opens console `console`'s Plan tab for an explain in `mode` on `engine` (it replaces the
/// last plan) and shows it. The answer must come back with the token this returns.
pub(crate) fn begin(
    console: ConsoleId,
    mode: ExplainMode,
    engine: SharedString,
    cx: &mut App,
) -> u64 {
    let switch = [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()];
    let table = TableState {
        rows: Arc::from(Vec::new()),
        cursor: 0,
        handles: HashMap::new(),
        follow: FollowFocus::new(),
        focus: cx.focus_handle(),
    };
    let raw = RawState {
        focus: cx.focus_handle().tab_stop(true),
        scroll: ScrollHandle::new(),
    };
    let live = Consoles::ids(cx);
    let plans = cx.default_global::<ExplainPlans>();
    // The plans of consoles that closed go with them.
    plans.slots.retain(|c, _| live.contains(c));
    plans.next_token += 1;
    let token = plans.next_token;
    plans.slots.insert(
        console,
        PlanSlot {
            token,
            mode,
            engine,
            status: PlanStatus::Running { seq: None },
            view: PlanView::Tree,
            elapsed_ms: None,
            tree: None,
            tree_l10n: None,
            table,
            raw,
            switch,
        },
    );
    if let Some(results) = Consoles::get(cx, console).and_then(|s| s.results.clone()) {
        results.update(cx, |r, cx| r.show_plan(cx));
    }
    token
}

/// The explain `token` of console `console` was sent as session request `seq`.
pub(crate) fn sent(console: ConsoleId, token: u64, seq: u64, cx: &mut App) {
    if let Some(s) = slot_mut(console, cx).filter(|s| s.token == token) {
        s.status = PlanStatus::Running { seq: Some(seq) };
    }
    repaint(console, cx);
}

/// The explain `token` of console `console` ended with `status`; `wall_ms` is how long it took
/// end to end (the ANALYZE note's time when the plan carries none).
pub(crate) fn finish(
    console: ConsoleId,
    token: u64,
    status: PlanStatus,
    wall_ms: f64,
    cx: &mut App,
) {
    let Some(s) = slot_mut(console, cx).filter(|s| s.token == token) else {
        return;
    };
    if let PlanStatus::Ready(plan) = &status {
        let tree = plan.tree();
        s.view = if tree.is_some() {
            PlanView::Tree
        } else {
            PlanView::Raw
        };
        if let Some(tree) = tree {
            s.table.rows = Arc::from(tree.depth_first());
            let timed = tree
                .timings()
                .and_then(|t| t.get(tree.root().index()).map(|r| r.total_ms));
            s.elapsed_ms = Some(timed.unwrap_or(wall_ms));
        } else {
            s.elapsed_ms = Some(wall_ms);
        }
    }
    s.status = status;
    s.tree = None;
    s.tree_l10n = None;
    repaint(console, cx);
}

/// The session request console `console`'s explain runs as, while it runs (Stop cancels it).
pub fn in_flight(console: ConsoleId, cx: &App) -> Option<u64> {
    match slot(console, cx)?.status {
        PlanStatus::Running { seq } => seq,
        _ => None,
    }
}

/// Whether console `console` has an explain on its way (sent or not yet).
pub fn running(console: ConsoleId, cx: &App) -> bool {
    plans(cx).is_some_and(|p| p.preparing.contains(&console))
        || slot(console, cx).is_some_and(|s| matches!(s.status, PlanStatus::Running { .. }))
}

/// Marks console `console`'s explain as being prepared (`exec_ui::explain`); the receiver
/// turns `true` when the user stops it before it is sent ([`stop_unsent`]).
pub(crate) fn start_preparing(
    console: ConsoleId,
    cx: &mut App,
) -> tokio::sync::watch::Receiver<bool> {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let plans = cx.default_global::<ExplainPlans>();
    plans.preparing.insert(console);
    plans.stops.insert(console, tx);
    rx
}

/// Console `console`'s explain is done with (sent and answered, refused or stopped).
pub(crate) fn end_preparing(console: ConsoleId, cx: &mut App) {
    let plans = cx.default_global::<ExplainPlans>();
    plans.preparing.remove(&console);
    plans.stops.remove(&console);
}

// ## m5-t47b fix round 1 (I-2)
/// Whether console `console` has an explain that is not sent yet (being prepared, or waiting
/// for its session to be free).
pub fn waiting(console: ConsoleId, cx: &App) -> bool {
    plans(cx).is_some_and(|p| p.preparing.contains(&console)) && in_flight(console, cx).is_none()
}

// ## m5-t47b fix round 1 (I-2)
/// Stop on console `console`'s explain that is not sent yet: it is dropped where it is and
/// never submitted. `false` when there is none (a sent one is cancelled by its number).
pub(crate) fn stop_unsent(console: ConsoleId, cx: &mut App) -> bool {
    if !waiting(console, cx) {
        return false;
    }
    if let Some(tx) = plans(cx).and_then(|p| p.stops.get(&console)) {
        let _ = tx.send(true);
    }
    true
}

// ---- what tests and the tile read ---------------------------------------------------------------

/// Console `console`'s plan once it arrived.
pub fn plan_of(console: ConsoleId, cx: &App) -> Option<Arc<Plan>> {
    match &slot(console, cx)?.status {
        PlanStatus::Ready(plan) => Some(plan.clone()),
        _ => None,
    }
}

/// Where console `console`'s plan is.
pub fn status_of(console: ConsoleId, cx: &App) -> Option<PlanStatus> {
    slot(console, cx).map(|s| s.status.clone())
}

/// The mode console `console`'s last explain was asked in.
pub fn mode_of(console: ConsoleId, cx: &App) -> Option<ExplainMode> {
    slot(console, cx).map(|s| s.mode)
}

/// The view console `console`'s Plan tab shows.
pub fn view_of(console: ConsoleId, cx: &App) -> Option<PlanView> {
    slot(console, cx).map(|s| s.view)
}

/// The plan tree's view of console `console`, once the Tree view was drawn.
pub fn tree_of(console: ConsoleId, cx: &App) -> Option<Entity<TreeView<PlanModel>>> {
    slot(console, cx)?.tree.clone()
}

/// The plan table's keyboard row of console `console`.
pub fn table_cursor(console: ConsoleId, cx: &App) -> Option<usize> {
    slot(console, cx).map(|s| s.table.cursor)
}

/// The focus of the plan table's row `ix` of console `console`, once it was drawn.
pub fn table_row_focus(console: ConsoleId, ix: usize, cx: &App) -> Option<FocusHandle> {
    slot(console, cx)?.table.handles.get(&ix).cloned()
}

/// The plan table's scroll handle of console `console`.
pub fn table_scroll(console: ConsoleId, cx: &App) -> Option<ScrollHandle> {
    slot(console, cx).map(|s| s.table.follow.scroll_handle().clone())
}

/// The view switch's segment focus handles of console `console` (Tree, Table, Raw text).
pub fn switch_focus(console: ConsoleId, cx: &App) -> Option<[FocusHandle; 3]> {
    slot(console, cx).map(|s| s.switch.clone())
}

/// The Raw view's focus of console `console`.
pub fn raw_focus(console: ConsoleId, cx: &App) -> Option<FocusHandle> {
    slot(console, cx).map(|s| s.raw.focus.clone())
}

/// Where the keyboard lands in console `console`'s Plan tab: the view shown (the tree, the
/// table's cursor row, the text), else nothing (the tile's root).
pub(crate) fn landing(console: ConsoleId, cx: &App) -> Option<FocusHandle> {
    let s = slot(console, cx)?;
    if !matches!(s.status, PlanStatus::Ready(_)) {
        return None;
    }
    match s.view {
        PlanView::Tree => s.tree.as_ref().map(|t| t.read(cx).focus_handle(cx)),
        PlanView::Table => Some(
            s.table
                .handles
                .get(&s.table.cursor)
                .cloned()
                .unwrap_or_else(|| s.table.focus.clone()),
        ),
        PlanView::Raw => Some(s.raw.focus.clone()),
    }
}

/// Shows `view` in console `console`'s Plan tab (the switch; a view the plan cannot show is
/// refused).
pub fn set_view(console: ConsoleId, view: PlanView, cx: &mut App) {
    let Some(s) = slot_mut(console, cx) else {
        return;
    };
    let readable = matches!(&s.status, PlanStatus::Ready(p) if p.tree().is_some());
    if view != PlanView::Raw && !readable {
        return;
    }
    if s.view != view {
        s.view = view;
        repaint(console, cx);
    }
}

// ## m5-t47b fix round 1 (M5)
/// Whether the shown console's Plan tab is active with a plan (`results.copy` copies its text).
pub(crate) fn shown_plan_copyable(cx: &App) -> bool {
    super::view::shown_results(cx).is_some_and(|(console, results)| {
        results.read(cx).active() == super::ActiveResult::Plan && plan_of(console, cx).is_some()
    })
}

// ## m5-t47b fix round 1 (M5)
/// `results.copy` on the Plan tab of the console `window` shows: copies the plan's text (the
/// server's, whatever the view). `false` when that tab is not shown with a plan.
pub(crate) fn copy_shown_plan(window: &Window, cx: &mut App) -> bool {
    let Some((console, results)) = super::view::console_in(window, cx) else {
        return false;
    };
    if results.read(cx).active() != super::ActiveResult::Plan {
        return false;
    }
    let Some(plan) = plan_of(console, cx) else {
        return false;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(plan.raw().to_string()));
    true
}

// ---- numbers -----------------------------------------------------------------------------------

/// `x` as an exact decimal's text: whole numbers as they are, others to `places` decimals with
/// trailing zeros dropped. Non-finite values never reach here (the readers bound them).
fn decimal(x: f64, places: usize) -> String {
    if !x.is_finite() {
        return "0".to_string();
    }
    if x.fract() == 0.0 && x.abs() < 1e15 {
        return format!("{x:.0}");
    }
    let s = format!("{x:.places$}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn dec(id: &'static str, var: &'static str, x: f64, places: usize, l10n: &L10n) -> String {
    l10n.t_dynamic(
        id,
        vec![(var, ArgValue::Decimal(ExactDecimal(decimal(x, places))))],
    )
}

/// The table's text for an optional number (`hv-plan-num`), "—" (`hv-plan-none`) without one.
fn num_or_none(x: Option<f64>, places: usize, l10n: &L10n) -> String {
    match x {
        Some(x) => dec("hv-plan-num", "n", x, places, l10n),
        None => l10n.t_dynamic("hv-plan-none", Vec::new()),
    }
}

// ---- the tree's model -------------------------------------------------------------------------

/// The plan as the tree widget reads it: one row per step, keys made of the plan's salt and
/// the step's index. Texts are formatted when a row is drawn (only the rows on screen).
pub struct PlanModel {
    tree: Arc<Plan>,
    /// Each step's id by its index (`NodeId` is the reader's own).
    ids: Arc<[NodeId]>,
    timings: Option<Arc<[NodeTiming]>>,
    l10n: Option<Arc<L10n>>,
    salt: u64,
}

impl PlanModel {
    fn new(plan: Arc<Plan>, l10n: Option<Arc<L10n>>, salt: u64) -> Option<Self> {
        let tree = plan.tree()?;
        let mut ids = vec![tree.root(); tree.len()];
        for (id, _) in tree.depth_first() {
            if let Some(slot) = ids.get_mut(id.index()) {
                *slot = id;
            }
        }
        let timings = tree.timings().map(Arc::from);
        Some(PlanModel {
            ids: Arc::from(ids),
            timings,
            l10n,
            salt,
            tree: plan,
        })
    }

    fn plan(&self) -> &PlanTree {
        // Built only from a plan with a tree (`new`).
        self.tree.tree().expect("a plan model holds a tree")
    }

    /// The key of step `id`.
    pub fn key(&self, id: NodeId) -> TreeKey {
        TreeKey((u128::from(self.salt) << 64) | id.index() as u128)
    }

    /// The step `key` names, when it is one of this plan's.
    pub fn id(&self, key: TreeKey) -> Option<NodeId> {
        if (key.0 >> 64) as u64 != self.salt {
            return None;
        }
        self.ids.get(usize::try_from(key.0 as u64).ok()?).copied()
    }

    /// The root step's key.
    pub fn root_key(&self) -> TreeKey {
        self.key(self.plan().root())
    }
}

// ## m5-t47b fix round 1 (M1, M2)
/// The most bytes of one piece of server text a plan row, cell or tooltip draws (the whole
/// plan is on Copy).
pub const PLAN_TEXT_MAX: usize = 2 << 10;

/// Server text as a plan row shows it (M1, M2): cut at [`PLAN_TEXT_MAX`] bytes with an
/// ellipsis, every control and bidi override made visible as the grid shows them
/// (`truncate::display_text`), and wrapped in a first-strong isolate so a right-to-left name
/// never reorders the row around it.
pub fn shown(text: &str) -> String {
    let mut end = text.len().min(PLAN_TEXT_MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + 8);
    out.push('\u{2068}');
    out.push_str(&hacivat_ui_grid::element::truncate::display_text(
        &text[..end],
    ));
    if end < text.len() {
        out.push('…');
    }
    out.push('\u{2069}');
    out
}

/// What a step reads (`orders o · orders_pkey`), drawn as data.
fn object_text(n: &PlanNode) -> Option<String> {
    let mut out = String::new();
    if let Some(r) = n.relation() {
        out.push_str(&r.name);
        if let Some(alias) = r.alias.as_deref().filter(|a| *a != &*r.name) {
            out.push(' ');
            out.push_str(alias);
        }
    }
    if let Some(ix) = n.index() {
        if !out.is_empty() {
            out.push_str(" · ");
        }
        out.push_str(ix);
    }
    (!out.is_empty()).then_some(out)
}

/// A step's condition, verbatim (the first of [`CONDITION_KEYS`] it has).
fn condition(n: &PlanNode) -> Option<&str> {
    CONDITION_KEYS.iter().find_map(|k| n.extra(k))
}

/// The meta of a tree row: rows, cost and (ANALYZE) the time, or "never executed".
fn meta_text(n: &PlanNode, timing: Option<&NodeTiming>, l10n: &L10n) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(rows) = n.est_rows() {
        parts.push(dec("hv-plan-meta-rows", "n", rows, 2, l10n));
    }
    if let Some(cost) = n.est_cost().and_then(|c| c.total) {
        parts.push(dec("hv-plan-meta-cost", "n", cost, 2, l10n));
    }
    if n.never_executed() {
        parts.push(l10n.t_dynamic("hv-plan-never", Vec::new()));
    } else if let Some(t) = timing.filter(|_| n.actual().is_some()) {
        parts.push(dec("hv-plan-ms", "ms", t.total_ms, 3, l10n));
    }
    parts.join(" · ")
}

impl TreeModel for PlanModel {
    fn roots(&self) -> Arc<[TreeKey]> {
        Arc::from(vec![self.root_key()])
    }

    fn row(&self, key: TreeKey) -> Option<TreeRowData> {
        let id = self.id(key)?;
        let tree = self.plan();
        let n = tree.get(id)?;
        let mut row = TreeRowData::new(SharedString::from(shown(n.op())), TextSource::Data);
        let object = object_text(n).map(|o| shown(&o));
        let cond = condition(n).map(shown);
        row.type_text = match (&object, &cond) {
            (Some(o), Some(c)) => Some(format!("{o}  {c}").into()),
            (Some(o), None) => Some(o.clone().into()),
            (None, Some(c)) => Some(c.clone().into()),
            (None, None) => None,
        };
        if let Some(l10n) = &self.l10n {
            let timing = self.timings.as_ref().and_then(|t| t.get(id.index()));
            let meta = meta_text(n, timing, l10n);
            if !meta.is_empty() {
                row.a11y_description = Some(meta.clone().into());
                row.meta = Some(meta.into());
            }
        }
        row.tooltip = cond.map(SharedString::from);
        row.dim = n.never_executed();
        Some(row)
    }

    fn children(&self, key: TreeKey) -> ChildState {
        let Some(n) = self.id(key).and_then(|id| self.plan().get(id)) else {
            return ChildState::Leaf;
        };
        if n.children().is_empty() {
            ChildState::Leaf
        } else {
            ChildState::Loaded(n.children().iter().map(|c| self.key(*c)).collect())
        }
    }

    fn generation(&self) -> u64 {
        1
    }
}

/// The keys expanded at first: every step with children in a plan of up to
/// [`EXPAND_ALL_MAX`] steps, else the first [`EXPAND_LEVELS`] levels.
fn initial_expansion(model: &PlanModel) -> Vec<TreeKey> {
    let tree = model.plan();
    let all = tree.len() <= EXPAND_ALL_MAX;
    tree.depth_first()
        .into_iter()
        .filter(|(id, depth)| {
            !tree.node(*id).children().is_empty() && (all || *depth < EXPAND_LEVELS)
        })
        .map(|(id, _)| model.key(id))
        .collect()
}

/// Builds (or rebuilds after a language switch) console `console`'s plan tree.
fn ensure_tree(console: ConsoleId, cx: &mut App) -> Option<Entity<TreeView<PlanModel>>> {
    let l10n = cx.try_global::<L10nGlobal>().map(|g| g.l10n.clone());
    let s = slot(console, cx)?;
    let PlanStatus::Ready(plan) = &s.status else {
        return None;
    };
    let current = match (&s.tree_l10n, &l10n) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if let (Some(tree), true) = (&s.tree, current) {
        return Some(tree.clone());
    }
    let (plan, token, old) = (plan.clone(), s.token, s.tree.clone());
    let model = PlanModel::new(plan, l10n.clone(), token)?;
    let tree = match old {
        // A language switch: the same view, new texts (expansion and cursor kept by key).
        Some(tree) => {
            tree.update(cx, |t, cx| t.set_model(model, cx));
            tree
        }
        None => {
            let expanded = initial_expansion(&model);
            let root = model.root_key();
            let label: TextFn = Rc::new(|cx: &App| message(cx, "hv-plan-steps", Vec::new()));
            cx.new(|cx| {
                let mut t = TreeView::new(model, cx);
                t.set_a11y_label(label);
                t.set_expanded_keys(expanded, cx);
                t.select(root, cx);
                t
            })
        }
    };
    if let Some(s) = slot_mut(console, cx) {
        s.tree = Some(tree.clone());
        s.tree_l10n = l10n;
    }
    Some(tree)
}

// ---- drawing -----------------------------------------------------------------------------------

/// Console `console`'s Plan tab: its toolbar and the view shown, and where the keyboard lands
/// in it (`None`: the tile's root).
pub(crate) fn render(
    console: ConsoleId,
    window: &mut Window,
    cx: &mut App,
) -> (AnyElement, Option<FocusHandle>) {
    let Some(s) = slot(console, cx) else {
        return (div().into_any_element(), None);
    };
    match s.status.clone() {
        PlanStatus::Running { .. } => {
            let id = if s.mode == ExplainMode::Analyze {
                "hv-plan-analyzing"
            } else {
                "hv-plan-running"
            };
            (state_body(id, true, None, cx), None)
        }
        PlanStatus::Stopped => (state_body("hv-plan-stopped", false, None, cx), None),
        PlanStatus::Failed { why, server } => (state_body(why, false, server, cx), None),
        PlanStatus::Ready(plan) => {
            let mut view = s.view;
            if plan.tree().is_none() {
                view = PlanView::Raw;
            }
            let bar = toolbar(console, &plan, view, window, cx);
            let (body, focus) = match view {
                PlanView::Tree => match ensure_tree(console, cx) {
                    Some(tree) => {
                        let focus = tree.read(cx).focus_handle(cx);
                        (
                            div()
                                .id("plan-tree")
                                .debug_selector(|| "plan-tree".to_string())
                                .flex_1()
                                .min_h_0()
                                .child(tree)
                                .into_any_element(),
                            Some(focus),
                        )
                    }
                    None => (raw_body(console, &plan, window, cx), raw_focus(console, cx)),
                },
                PlanView::Table => table_body(console, &plan, window, cx),
                PlanView::Raw => (raw_body(console, &plan, window, cx), raw_focus(console, cx)),
            };
            (
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(bar)
                    .child(body)
                    .into_any_element(),
                focus,
            )
        }
    }
}

/// The tab's body while there is no plan: a sentence (with the run marker while running), and
/// the server's message verbatim under its caption.
fn state_body(id: &'static str, running: bool, server: Option<Arc<str>>, cx: &App) -> AnyElement {
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = t.colors;
    let mut line = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(7.0))
        .px(px(12.0))
        .py(px(10.0));
    if running {
        line = line.child(run_marker(&theme));
    }
    line = line.child(
        paragraph(
            message(cx, id, Vec::new()),
            TextSource::Fluent,
            t.type_ramp.body,
            c.text.to_hsla(),
        )
        .id("plan-state"),
    );
    let mut body = div()
        .id("plan-state-body")
        .debug_selector(|| "plan-state-body".to_string())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(line);
    if let Some(server) = server {
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .px(px(12.0))
                .child(paragraph(
                    message(cx, "hv-plan-server-message", Vec::new()),
                    TextSource::Fluent,
                    t.type_ramp.caption,
                    c.text_2.to_hsla(),
                ))
                .child(
                    div()
                        .p(px(8.0))
                        .rounded(px(t.radii.sm))
                        .bg(c.head.to_hsla())
                        .child(
                            paragraph(
                                SharedString::from(raw_display(&server)),
                                TextSource::Data,
                                t.type_ramp.mono_data,
                                c.text.to_hsla(),
                            )
                            .id("plan-server-message"),
                        ),
                ),
        );
    }
    body.into_any_element()
}

/// The plan's toolbar: the view switch, the note, the engine and Copy.
fn toolbar(
    console: ConsoleId,
    plan: &Arc<Plan>,
    view: PlanView,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let _ = window;
    let Some(s) = slot(console, cx) else {
        return div().into_any_element();
    };
    let raw_only = plan.tree().is_none();
    let handles = s.switch.clone();
    let note = note_text(s, plan, cx);
    let engine = s.engine.clone();
    let label: TextFn = Rc::new(|cx: &App| message(cx, "hv-plan-view-label", Vec::new()));
    let (h1, h2) = (handles.clone(), handles);
    let switch = ToolbarItem::pinned(
        Rc::new(move |window, cx| view_switch(console, view, raw_only, &h1, true, window, cx)),
        label,
    )
    .compact(Rc::new(move |window, cx| {
        view_switch(console, view, raw_only, &h2, false, window, cx)
    }));
    let note_label: TextFn = {
        let note = note.clone();
        Rc::new(move |_| note.clone())
    };
    let analyzed = matches!(
        slot(console, cx).map(|s| s.mode),
        Some(ExplainMode::Analyze)
    ) && !raw_only;
    let (n1, n2) = (note.clone(), note.clone());
    let note_item = ToolbarItem::pinned(
        Rc::new(move |_, cx| note_element(n1.clone(), analyzed, false, cx)),
        note_label,
    )
    .wraps(Wrap {
        text: note.clone(),
        style: Theme::get(cx).tokens.type_ramp.body,
        element: Rc::new(move |_, cx| note_element(n2.clone(), analyzed, true, cx)),
    });
    let engine_label: TextFn = {
        let engine = engine.clone();
        Rc::new(move |_| engine.clone())
    };
    let engine_item = ToolbarItem::new(
        5,
        Rc::new(move |_, cx| {
            let t = Theme::get(cx).tokens;
            Label::new(
                engine.clone(),
                TextSource::Data,
                t.type_ramp.mono_kbd,
                t.colors.text_2.to_hsla(),
            )
            .id("plan-engine")
            .into_any_element()
        }),
        engine_label,
    );
    let raw: Arc<str> = Arc::from(plan.raw());
    let copy_text = raw.clone();
    let copy_label: TextFn = Rc::new(|cx: &App| message(cx, "hv-plan-copy", Vec::new()));
    let copy_item = ToolbarItem::new(
        200,
        Rc::new(move |_, cx| {
            let tip = message(cx, "hv-plan-copy", Vec::new());
            let text = raw.clone();
            Button::new("plan-copy", tip.clone())
                .kind(ButtonKind::Tool)
                .icon(IconName::Copy)
                .icon_only(true)
                .tab_stop(false)
                .a11y_name(tip)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                })
                .into_any_element()
        }),
        copy_label,
    )
    .on_choose(move |_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.to_string()));
    });
    Toolbar::new("plan-toolbar")
        .item(switch)
        .item(note_item)
        .trailing(engine_item)
        .trailing(copy_item)
        .into_any_element()
}

/// The toolbar's note: why a plan is shown raw, else estimated or analyzed (with its time).
fn note_text(s: &PlanSlot, plan: &Plan, cx: &App) -> SharedString {
    if let Plan::Raw(raw) = plan {
        return match &raw.why {
            RawWhy::Failed(PlanError::TooLarge { .. }) => message(
                cx,
                "hv-plan-raw-large",
                vec![("mb", ArgValue::Count((MAX_PLAN_BYTES >> 20) as u64))],
            ),
            RawWhy::Failed(PlanError::TooManyRows { .. }) => message(
                cx,
                "hv-plan-raw-rows",
                vec![("max", ArgValue::Count(MAX_PLAN_NODES as u64))],
            ),
            _ => message(cx, "hv-plan-raw-note", Vec::new()),
        };
    }
    match s.mode {
        ExplainMode::Plan => message(cx, "hv-plan-estimated", Vec::new()),
        ExplainMode::Analyze => message(
            cx,
            "hv-plan-analyzed",
            vec![(
                "ms",
                ArgValue::Decimal(ExactDecimal(decimal(s.elapsed_ms.unwrap_or(0.0), 1))),
            )],
        ),
    }
}

/// The note as drawn (`wrapped`: its sentence wraps in the room it has).
fn note_element(note: SharedString, analyzed: bool, wrapped: bool, cx: &App) -> AnyElement {
    let t = Theme::get(cx).tokens;
    let c = t.colors;
    let mut row = div().flex().flex_row().items_center().gap(px(6.0));
    if wrapped {
        row = row.flex_1().min_w_0();
    }
    if analyzed {
        row = row.child(
            Icon::new(IconName::Check)
                .size(IconSize::Chrome)
                .color(c.text_2.to_hsla()),
        );
    }
    if wrapped {
        row.child(
            paragraph(
                note,
                TextSource::Fluent,
                t.type_ramp.body,
                c.text_2.to_hsla(),
            )
            .id("plan-note"),
        )
        .into_any_element()
    } else {
        row.child(
            Label::new(
                note,
                TextSource::Fluent,
                t.type_ramp.body,
                c.text_2.to_hsla(),
            )
            .id("plan-note"),
        )
        .into_any_element()
    }
}

/// The view switch (`words`: with the segments' words): one Tab stop (the pressed segment), ←
/// and → move and press, Enter and Space press. Tree and Table are disabled for a plan shown
/// raw.
fn view_switch(
    console: ConsoleId,
    shown: PlanView,
    raw_only: bool,
    handles: &[FocusHandle; 3],
    words: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = t.colors;
    let mut group = div()
        .id("plan-view-switch")
        .debug_selector(|| "plan-view-switch".to_string())
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .h(px(26.0))
        .border_1()
        .border_color(c.seam_strong.to_hsla())
        .rounded(px(t.radii.sm))
        .overflow_hidden();
    let segments = [
        (IconName::ListTree, "hv-plan-view-tree", "tree"),
        (IconName::Table2, "hv-plan-view-table", "table"),
        (IconName::AlignLeft, "hv-plan-view-raw", "raw"),
    ];
    let stop = VIEWS.iter().position(|v| *v == shown).unwrap_or(0);
    let off = |ix: usize| raw_only && VIEWS[ix] != PlanView::Raw;
    for (ix, (icon, msg, name)) in segments.into_iter().enumerate() {
        if ix > 0 {
            group = group.child(div().w(px(1.0)).h_full().bg(c.seam_strong.to_hsla()));
        }
        let view = VIEWS[ix];
        let pressed = view == shown;
        let disabled = off(ix);
        let ink = if disabled {
            c.text_3
        } else if pressed {
            c.text
        } else {
            c.text_2
        };
        let fill = match theme.mode {
            ThemeMode::Dark => c.raised,
            ThemeMode::Light => c.panel,
        };
        let title = message(cx, msg, Vec::new());
        let tip = if disabled {
            message(cx, "hv-plan-view-off", Vec::new())
        } else {
            title.clone()
        };
        let handle = handles[ix].clone().tab_stop(ix == stop);
        let focused = handle.is_focused(window) && window.last_input_was_keyboard();
        let roving = handles.clone();
        let mut seg = div()
            .id(("plan-view", ix))
            .debug_selector(move || format!("plan-view-{name}"))
            .track_focus(&handle)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .h_full()
            .px(px(7.0))
            .tooltip(move |_, cx| Tip::view(tip.clone(), cx))
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                if k.modifiers.modified() {
                    return;
                }
                let next = match k.key.as_str() {
                    "enter" | "space" => {
                        if !disabled {
                            set_view(console, view, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    "right" => (1..=3)
                        .map(|d| (ix + d) % 3)
                        .find(|&j| !(raw_only && VIEWS[j] != PlanView::Raw)),
                    "left" => (1..=3)
                        .map(|d| (ix + 3 - d) % 3)
                        .find(|&j| !(raw_only && VIEWS[j] != PlanView::Raw)),
                    _ => return,
                };
                cx.stop_propagation();
                if let Some(next) = next {
                    window.focus(&roving[next], cx);
                    set_view(console, VIEWS[next], cx);
                }
            })
            .child(Icon::new(icon).size(IconSize::Chrome).color(ink.to_hsla()));
        if words {
            seg = seg.child(Label::new(
                title.clone(),
                TextSource::Fluent,
                t.type_ramp.caption,
                ink.to_hsla(),
            ));
        }
        if pressed {
            seg = seg.bg(fill.to_hsla());
        }
        if !disabled {
            seg = seg
                .cursor_pointer()
                .on_click(move |_, _, cx| set_view(console, view, cx));
        }
        group = group.child(focus_outline(
            seg.declare(Role::RadioButton, title, Some(pressed))
                .aria_toggled(accesskit::Toggled::from(pressed)),
            &theme,
            focused,
        ));
    }
    A11yNode::new(
        "plan-view-switch-node",
        Role::RadioGroup,
        message(cx, "hv-plan-view-label", Vec::new()),
        false,
        group,
    )
    .into_any_element()
}

// ---- the table ---------------------------------------------------------------------------------

/// Moves console `console`'s table cursor to `to` (clamped) and focuses its row.
fn move_table_cursor(console: ConsoleId, to: usize, window: &mut Window, cx: &mut App) {
    let handle = {
        let Some(s) = slot(console, cx) else {
            return;
        };
        let len = s.table.rows.len();
        if len == 0 {
            return;
        }
        let to = to.min(len - 1);
        let existing = s.table.handles.get(&to).cloned();
        let handle = existing.unwrap_or_else(|| cx.focus_handle());
        if let Some(s) = slot_mut(console, cx) {
            s.table.cursor = to;
            s.table.handles.entry(to).or_insert_with(|| handle.clone());
        }
        handle
    };
    window.focus(&handle, cx);
    repaint(console, cx);
}

/// The table's view: the header and the following, virtualized body.
fn table_body(
    console: ConsoleId,
    plan: &Arc<Plan>,
    window: &mut Window,
    cx: &mut App,
) -> (AnyElement, Option<FocusHandle>) {
    let Some(tree) = plan.tree() else {
        return (raw_body(console, plan, window, cx), raw_focus(console, cx));
    };
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = t.colors;
    let Some(l10n) = cx.try_global::<L10nGlobal>().map(|g| g.l10n.clone()) else {
        return (div().into_any_element(), None);
    };
    let timings = tree.timings();
    let root_total = timings
        .as_ref()
        .and_then(|t| t.get(tree.root().index()))
        .map(|r| r.total_ms)
        .filter(|t| *t > 0.0);
    // Which rows to build: the ones on screen ± overscan, and the cursor's.
    let (rows, cursor, scroll, follow, table_focus) = {
        let Some(s) = slot(console, cx) else {
            return (div().into_any_element(), None);
        };
        (
            s.table.rows.clone(),
            s.table.cursor.min(s.table.rows.len().saturating_sub(1)),
            s.table.follow.scroll_handle().clone(),
            s.table.follow.clone(),
            s.table.focus.clone(),
        )
    };
    let top = -f32::from(scroll.offset().y);
    let view_h = f32::from(scroll.bounds().size.height).max(TABLE_ROW_PX * 24.0);
    let first = ((top / TABLE_ROW_PX).floor().max(0.0) as usize).saturating_sub(TABLE_OVERSCAN);
    let last = (((top + view_h) / TABLE_ROW_PX).ceil() as usize + TABLE_OVERSCAN).min(rows.len());
    let mut drawn: Vec<usize> = (first..last.max(first)).collect();
    if cursor < rows.len() && !drawn.contains(&cursor) {
        drawn.push(cursor);
        drawn.sort_unstable();
    }
    // Each drawn row's focus; the others' are dropped.
    let handles: Vec<(usize, FocusHandle)> = drawn
        .iter()
        .map(|ix| {
            let existing = slot(console, cx).and_then(|s| s.table.handles.get(ix).cloned());
            (*ix, existing.unwrap_or_else(|| cx.focus_handle()))
        })
        .collect();
    if let Some(s) = slot_mut(console, cx) {
        s.table.handles = handles.iter().cloned().collect();
    }
    let cursor_focus = handles
        .iter()
        .find(|(ix, _)| *ix == cursor)
        .map(|(_, h)| h.clone());
    let mut body = div()
        .child(follow.scope_start())
        .on_children_prepainted({
            let end = follow.clone();
            move |_, window, cx| end.scope_end(window, cx)
        })
        .id("plan-table-body")
        .debug_selector(|| "plan-table-body".to_string())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(follow.scroll_handle())
        .child(scroll_viewport());
    let mut next = 0usize;
    let total = rows.len();
    for (ix, handle) in handles {
        if ix > next {
            body = body.child(div().flex_none().h(px((ix - next) as f32 * TABLE_ROW_PX)));
        }
        next = ix + 1;
        let Some(&(id, depth)) = rows.get(ix) else {
            continue;
        };
        let n = tree.node(id);
        let timing = timings.as_ref().and_then(|t| t.get(id.index()));
        body = body.child(table_row(
            console,
            ix,
            total,
            n,
            depth,
            timing,
            root_total,
            handle.tab_stop(ix == cursor),
            &l10n,
            window,
            cx,
        ));
    }
    if total > next {
        body = body.child(
            div()
                .flex_none()
                .h(px((total - next) as f32 * TABLE_ROW_PX)),
        );
    }
    let keys = {
        let c2 = console;
        move |ev: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            let k = &ev.keystroke;
            if k.modifiers.modified() {
                return;
            }
            let Some(s) = slot(c2, cx) else {
                return;
            };
            let (cur, len) = (s.table.cursor, s.table.rows.len());
            if len == 0 {
                return;
            }
            let page = (f32::from(s.table.follow.scroll_handle().bounds().size.height)
                / TABLE_ROW_PX)
                .floor()
                .max(2.0) as usize
                - 1;
            let to = match k.key.as_str() {
                "up" => cur.saturating_sub(1),
                "down" => (cur + 1).min(len - 1),
                "home" => 0,
                "end" => len - 1,
                "pageup" => cur.saturating_sub(page),
                "pagedown" => (cur + page).min(len - 1),
                _ => return,
            };
            cx.stop_propagation();
            move_table_cursor(c2, to, window, cx);
        }
    };
    let header = table_header(cx);
    let table = div()
        .id("plan-table")
        .debug_selector(|| "plan-table".to_string())
        // The table's own focus (not a Tab stop): where the keyboard lands before a row is
        // drawn; its keys move to the rows.
        .track_focus(&table_focus)
        .declare(Role::Table, message(cx, "hv-plan-steps", Vec::new()), None)
        .on_key_down(keys)
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .bg(c.panel.to_hsla())
        .child(header)
        .child(body);
    (table.into_any_element(), cursor_focus)
}

/// The table's header (30 px).
fn table_header(cx: &App) -> AnyElement {
    let t = Theme::get(cx).tokens;
    let c = t.colors;
    let head = |id: &'static str, cell: &'static str, w: Option<f32>, right: bool| {
        let mut d = div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .px(px(8.0))
            .overflow_hidden();
        d = match w {
            Some(w) => d.flex_none().w(px(w)),
            None => d.flex_1().min_w_0(),
        };
        if right {
            d = d.justify_end();
        }
        d.child(
            Label::new(
                message(cx, id, Vec::new()),
                TextSource::Fluent,
                t.type_ramp.caption,
                c.text_2.to_hsla(),
            )
            .truncate(true)
            .id(cell),
        )
    };
    div()
        .flex()
        .flex_row()
        .flex_none()
        .h(px(TABLE_HEADER_PX))
        .border_b_1()
        .border_color(c.seam.to_hsla())
        .bg(c.head.to_hsla())
        .child(head("hv-plan-col-op", "plan-col-op", None, false))
        .child(head(
            "hv-plan-col-obj",
            "plan-col-obj",
            Some(OBJ_W_PX),
            false,
        ))
        .child(head(
            "hv-plan-col-rows",
            "plan-col-rows",
            Some(NUM_W_PX),
            true,
        ))
        .child(head(
            "hv-plan-col-cost",
            "plan-col-cost",
            Some(NUM_W_PX),
            true,
        ))
        .child(head(
            "hv-plan-col-actual",
            "plan-col-actual",
            Some(NUM_W_PX),
            true,
        ))
        .child(head(
            "hv-plan-col-time",
            "plan-col-time",
            Some(NUM_W_PX + SHARE_W_PX + 8.0),
            true,
        ))
        .child(head(
            "hv-plan-col-loops",
            "plan-col-loops",
            Some(NUM_W_PX),
            true,
        ))
        .into_any_element()
}

/// One table row (21 px, a `seam-soft` line under it).
#[allow(clippy::too_many_arguments)]
fn table_row(
    console: ConsoleId,
    ix: usize,
    total: usize,
    n: &PlanNode,
    depth: usize,
    timing: Option<&NodeTiming>,
    root_total: Option<f64>,
    handle: FocusHandle,
    l10n: &L10n,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = t.colors;
    let focused = handle.is_focused(window);
    let ink = if n.never_executed() { c.text_3 } else { c.text };
    let num = |text: String, w: f32, id: String| {
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_end()
            .w(px(w))
            .h_full()
            .px(px(8.0))
            .overflow_hidden()
            .child(
                Label::new(text, TextSource::Data, t.type_ramp.mono_kbd, ink.to_hsla())
                    .truncate(true)
                    .id(id),
            )
    };
    let actual = n.actual();
    let ran = actual.is_some() && !n.never_executed();
    let time_text = match timing.filter(|_| ran) {
        Some(tm) => dec("hv-plan-ms", "ms", tm.total_ms, 3, l10n),
        None => l10n.t_dynamic("hv-plan-none", Vec::new()),
    };
    let share = match (timing.filter(|_| ran), root_total) {
        (Some(tm), Some(all)) => Some((tm.self_ms / all).clamp(0.0, 1.0)),
        _ => None,
    };
    let mut time_cell = div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .justify_end()
        .gap(px(8.0))
        .w(px(NUM_W_PX + SHARE_W_PX + 8.0))
        .h_full()
        .px(px(8.0))
        .overflow_hidden()
        .child(
            Label::new(
                time_text,
                TextSource::Data,
                t.type_ramp.mono_kbd,
                ink.to_hsla(),
            )
            .truncate(true)
            .id(format!("plan-time-{ix}")),
        );
    if let Some(share) = share {
        let pct = (share * 100.0).round() as u64;
        let tip = SharedString::from(
            l10n.t_dynamic("hv-plan-share", vec![("pct", ArgValue::Count(pct))]),
        );
        time_cell = time_cell.child(
            div()
                .id(("plan-share", ix))
                .debug_selector(move || format!("plan-share-{ix}"))
                .flex_none()
                .w(px(SHARE_W_PX))
                .h(px(SHARE_H_PX))
                .bg(c.seam_soft.to_hsla())
                .tooltip(move |_, cx| Tip::view(tip.clone(), cx))
                .child(
                    div()
                        .h_full()
                        .w(px((SHARE_W_PX * share as f32).max(0.0)))
                        .bg(c.text_2.to_hsla()),
                ),
        );
    }
    let loops = actual.filter(|_| ran).map(|a| a.loops as f64);
    let op = SharedString::from(shown(n.op()));
    let object = object_text(n).map(|o| SharedString::from(shown(&o)));
    let name = SharedString::from(match &object {
        Some(o) => format!("{op} {o}"),
        None => op.to_string(),
    });
    let mut row = div()
        .id(("plan-row", ix))
        .debug_selector(move || format!("plan-row-{ix}"))
        .track_focus(&handle)
        .declare(Role::Row, name, Some(focused))
        .aria_position_in_set(ix + 1)
        .aria_size_of_set(total)
        .relative()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .h(px(TABLE_ROW_PX))
        .border_b_1()
        .border_color(c.seam_soft.to_hsla())
        .cursor_pointer()
        .on_click(move |_, window, cx| move_table_cursor(console, ix, window, cx))
        .child(focus_probe(handle.clone()))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w_0()
                .h_full()
                .pl(px(8.0 + INDENT_PX * depth as f32))
                .pr(px(8.0))
                .overflow_hidden()
                .child(
                    Label::new(op, TextSource::Data, t.type_ramp.body_strong, ink.to_hsla())
                        .truncate(true)
                        .id(format!("plan-op-{ix}")),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_none()
                .w(px(OBJ_W_PX))
                .h_full()
                .px(px(8.0))
                .overflow_hidden()
                .child(
                    Label::new(
                        object.unwrap_or_default(),
                        TextSource::Data,
                        t.type_ramp.mono_kbd,
                        c.text_2.to_hsla(),
                    )
                    .truncate(true)
                    .id(format!("plan-obj-{ix}")),
                ),
        )
        .child(num(
            num_or_none(n.est_rows(), 2, l10n),
            NUM_W_PX,
            format!("plan-est-{ix}"),
        ))
        .child(num(
            num_or_none(n.est_cost().and_then(|c| c.total), 2, l10n),
            NUM_W_PX,
            format!("plan-cost-{ix}"),
        ))
        .child(num(
            num_or_none(actual.filter(|_| ran).and_then(|a| a.rows), 2, l10n),
            NUM_W_PX,
            format!("plan-actual-{ix}"),
        ))
        .child(time_cell)
        .child(num(
            num_or_none(loops, 0, l10n),
            NUM_W_PX,
            format!("plan-loops-{ix}"),
        ));
    if focused {
        row = row.bg(c.blue_tint.to_hsla()).child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(1.0))
                .h_full()
                .bg(c.blue.to_hsla()),
        );
    } else {
        row = row.hover(|s| s.bg(c.hover.to_hsla()));
    }
    row.into_any_element()
}

// ---- the raw text ------------------------------------------------------------------------------

/// The server's text as drawn: at most [`RAW_MAX_LINES`] lines and [`RAW_MAX_BYTES`] bytes,
/// and whether it was cut.
fn raw_shown(text: &str) -> (String, bool) {
    let mut end = text.len().min(RAW_MAX_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if let Some((at, _)) = text[..end].match_indices('\n').nth(RAW_MAX_LINES - 1) {
        end = at;
    }
    (text[..end].to_string(), end < text.len())
}

// ## m5-t47b fix round 1 (M1)
/// The server's text as the Raw view draws it: each line's controls and bidi overrides made
/// visible (the grid's chips), each line isolated; the lines themselves kept.
fn raw_display(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            format!(
                "\u{2068}{}\u{2069}",
                hacivat_ui_grid::element::truncate::display_text(line.trim_end_matches('\r'))
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Scrolls console `console`'s raw text by `dy` px (negative: up).
fn scroll_raw(console: ConsoleId, dy: f32, to_end: Option<bool>, cx: &mut App) {
    let Some(s) = slot(console, cx) else {
        return;
    };
    let scroll = s.raw.scroll.clone();
    let max = f32::from(scroll.max_offset().y);
    let mut offset: Point<Pixels> = scroll.offset();
    let y = match to_end {
        Some(true) => -max,
        Some(false) => 0.0,
        None => (f32::from(offset.y) - dy).clamp(-max.max(0.0), 0.0),
    };
    offset.y = px(y);
    scroll.set_offset(offset);
    repaint(console, cx);
}

/// The Raw view: the note when the plan could not be read, and the server's text.
fn raw_body(console: ConsoleId, plan: &Arc<Plan>, window: &mut Window, cx: &mut App) -> AnyElement {
    let _ = window;
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = t.colors;
    let Some(s) = slot(console, cx) else {
        return div().into_any_element();
    };
    let (focus, scroll) = (s.raw.focus.clone(), s.raw.scroll.clone());
    let (shown, cut) = raw_shown(plan.raw());
    let line_h = t.type_ramp.mono_data.line_height;
    let text: AnyElement = if shown.is_empty() {
        paragraph(
            message(cx, "hv-plan-raw-empty", Vec::new()),
            TextSource::Fluent,
            t.type_ramp.body,
            c.text_2.to_hsla(),
        )
        .id("plan-raw-empty")
        .into_any_element()
    } else {
        paragraph(
            SharedString::from(raw_display(&shown)),
            TextSource::Data,
            t.type_ramp.mono_data,
            c.text.to_hsla(),
        )
        .id("plan-raw-text")
        .into_any_element()
    };
    let mut col = div()
        .id("plan-raw")
        .debug_selector(|| "plan-raw".to_string())
        .track_focus(&focus)
        .declare(
            Role::Document,
            message(cx, "hv-plan-raw-label", Vec::new()),
            None,
        )
        .on_key_down(move |ev: &KeyDownEvent, _, cx| {
            let k = &ev.keystroke;
            if k.modifiers.modified() {
                return;
            }
            let page = f32::from(scroll.bounds().size.height) - line_h;
            match k.key.as_str() {
                "up" => scroll_raw(console, -line_h, None, cx),
                "down" => scroll_raw(console, line_h, None, cx),
                "pageup" => scroll_raw(console, -page, None, cx),
                "pagedown" => scroll_raw(console, page, None, cx),
                "home" => scroll_raw(console, 0.0, Some(false), cx),
                "end" => scroll_raw(console, 0.0, Some(true), cx),
                _ => return,
            }
            cx.stop_propagation();
        })
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&s.raw.scroll)
        .child(scroll_viewport())
        .px(px(12.0))
        .py(px(8.0))
        .gap(px(6.0));
    if cut {
        col = col.child(
            paragraph(
                message(
                    cx,
                    "hv-plan-raw-cut",
                    vec![("n", ArgValue::Count(RAW_MAX_LINES as u64))],
                ),
                TextSource::Fluent,
                t.type_ramp.caption,
                c.text_2.to_hsla(),
            )
            .id("plan-raw-cut"),
        );
    }
    let focused = focus.is_focused(window) && window.last_input_was_keyboard();
    focus_outline(col.child(text), &theme, focused).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_keep_whole_numbers_and_drop_trailing_zeros() {
        assert_eq!(decimal(3.0, 2), "3");
        assert_eq!(decimal(1200.0, 2), "1200");
        assert_eq!(decimal(2.15, 2), "2.15");
        assert_eq!(decimal(0.5, 2), "0.5");
        assert_eq!(decimal(0.0901, 3), "0.09");
        assert_eq!(decimal(41.94, 1), "41.9");
        assert_eq!(decimal(0.0004, 3), "0");
        assert_eq!(decimal(f64::NAN, 2), "0");
    }

    // ## m5-t47b fix round 1 (M1, M2)
    #[test]
    fn server_text_is_isolated_its_controls_shown_and_capped() {
        let rlo = "orders\u{202e}gnp.exe";
        let got = shown(rlo);
        assert!(got.starts_with('\u{2068}') && got.ends_with('\u{2069}'));
        assert!(
            !got.contains('\u{202e}'),
            "the override is never applied: {got}"
        );
        assert!(got.contains("⟨RLO⟩"));
        assert_eq!(shown("a\tb\u{1}"), "\u{2068}a→b\u{2401}\u{2069}");
        let long = "x".repeat(PLAN_TEXT_MAX * 3);
        let got = shown(&long);
        // The two isolates and the ellipsis, three bytes each.
        assert!(got.len() <= PLAN_TEXT_MAX + 9);
        assert!(got.ends_with("…\u{2069}"));
        let raw = raw_display("Seq Scan\u{202e}\nFilter: x");
        assert_eq!(raw.lines().count(), 2, "the lines stay");
        assert!(!raw.contains('\u{202e}'));
    }

    #[test]
    fn the_raw_view_draws_at_most_its_lines_and_bytes() {
        let small = "a\nb\nc";
        assert_eq!(raw_shown(small), (small.to_string(), false));
        let many: String = (0..RAW_MAX_LINES + 5).map(|i| format!("{i}\n")).collect();
        let (shown, cut) = raw_shown(&many);
        assert!(cut);
        assert_eq!(shown.lines().count(), RAW_MAX_LINES);
        let wide = "é".repeat(RAW_MAX_BYTES);
        let (shown, cut) = raw_shown(&wide);
        assert!(cut);
        assert!(shown.len() <= RAW_MAX_BYTES);
    }
}
