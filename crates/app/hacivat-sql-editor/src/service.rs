//! `SqlLanguageService` (Task 24): one per app, every console document's analysis.
//!
//! **Threading (R-M3-22).** Per document, [`open`](LanguageService::open) starts two tasks: the
//! worker on the GPUI background executor (`worker::run`), fed by a `tokio::sync::watch` of the
//! latest job, and a foreground task that awaits each published analysis, stores it and calls
//! the editor's `on_update` notifier (from its own task, never inside another call of the
//! trait). `change` records the change and replaces the job: an O(1) rope clone and a channel
//! write. Closing a document drops both tasks. ## m4b-demofix-6 fix round 2 (R-DF-11, named
//! exception to "nothing lexed on the UI thread"): a document under [`crate::FAST_PREVIEW_CAP`]
//! also brings its same-frame copy up to the new version in `change` (`fast`: the incremental
//! relex of the edit; p99 under 1 ms at the cap, measured), for the Run preview only.
//!
//! **Which analysis answers what.**
//! - Highlighting and statements use the latest analysis, rebased to the editor's version.
//! - The token oracle, the Run preview and [`SqlLanguageService::doc_snapshot`] use only an
//!   analysis of exactly the editor's version made under the console's current SQL context
//!   ([`SqlLanguageService::set_sql_context`]; until it is set a connected console has no
//!   preview and Run analyses its own snapshot).
//! - ## m4b-demofix-6 fix round 2 (R-DF-11): the Run preview of a document under
//!   [`crate::FAST_PREVIEW_CAP`] also has the UI-thread copy `change` brings up to each version
//!   in the commit path (`fast`), so it answers in the keystroke's own frame
//!   (`LanguageService::preview_now`).
//! - ## m5-t28 (R-M5-34): the Run preview asks with the subquery oracle over the newest
//!   subquery map the worker published (`DocShared::subqueries`; never a parse here). Where the
//!   map lacks the caret's statement and the caret is inside one of its parenthesised queries,
//!   the answer the oracle would change is not given (`crate::preview::preview_with_oracle`);
//!   the landing of the next map then tells the editor.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hacivat_text::changelog::CHANGE_LOG_LEN;
use hacivat_text::{ChangeDesc, Snapshot, TokenOracle};
use hacivat_ui_core::gpui_surface::{App, Task};
use hacivat_ui_editor::{
    DecorationSource, DocContext, DocId, ExecAction, ExecAt, ExecPreview, InvalidateFn,
    LanguageService, NoTokens, PreviewState, StatementSpan,
};
use smallvec::SmallVec;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_split::DocSnapshot;
use sql_split::exec_range::CandidateKind;
use tokio::sync::watch;

use crate::highlight::HighlightSource;
use crate::preview::{PreviewKey, off_thread};
// ## m3b-t24-exec-ui (named exception)
use crate::preview::RunPolicy;
// ## m5-t00a (PF-6)
use crate::preview::preview_alike;
use crate::statements;
use crate::words::TokenWords;
use crate::worker::{self, Analysis, Faults, Job, PreviewJob};
// ## m5-t18
use crate::worker::{Parsing, Syntax};
use hacivat_ui_editor::Tier;
use sql_parser::incremental::GreenCache;
use sql_parser::pool::{DropOnPool, ParsePool};
// ## m4b-demofix-6 fix round 2 (R-DF-11)
use crate::fast::{FAST_BUDGET, FastState, Under};
// ## m5-t28
use crate::preview::preview_with_oracle;
use sql_resolve::subquery::{MapOracle, SubqueryMap};

/// The client flavor a document is analysed with: the dialect's own client whenever it has one
/// (`alg/10` SPLIT-01: PostgreSQL and its wire-compatible servers → psql, MySQL/MariaDB →
/// mysql, SQLite → sqlite3), whatever `flavor` says (review M3: another client's rules are
/// never applied); `flavor` for the other dialects. A PostgreSQL console never splits without
/// psql's rules: with them a pg_dump `COPY` row such as `DROP TABLE users` is data; without them
/// it would be a certain statement. Run must use the same flavor (Task 33).
pub fn effective_flavor(ctx: &DialectCtx, flavor: ClientFlavor) -> ClientFlavor {
    match ctx.id {
        DialectId::Postgres | DialectId::PgWire(_) => ClientFlavor::Psql,
        DialectId::MySql | DialectId::MariaDb => ClientFlavor::MySqlCli,
        DialectId::Sqlite => ClientFlavor::Sqlite3,
        _ => flavor,
    }
}

/// One document's state, shared by the service, its highlight source, its token oracle and its
/// foreground task (UI thread only).
pub(crate) struct DocShared {
    /// The editor's version, as the last `open` or `change` said.
    editor_version: Cell<u64>,
    /// The newest analysis that landed.
    latest: RefCell<Option<Arc<Analysis>>>,
    /// The changes after `latest`'s version, `(the version each made, the change)`, consecutive.
    pending: RefCell<VecDeque<(u64, ChangeDesc)>>,
    /// Bumped by every change of the SQL context.
    generation: Cell<u64>,
    /// The console's SQL context has been set.
    sql_set: Cell<bool>,
    doc_ctx: Cell<DocContext>,
    remembered: Cell<Option<CandidateKind>>,
    notify: RefCell<Option<InvalidateFn>>,
    statements: RefCell<Option<StatementsCache>>,
    /// The last worker-computed selection preview (review I1), for exactly its key.
    selection: RefCell<Option<(PreviewKey, ExecPreview)>>,
    /// The key last handed to the preview worker (asked once, not per frame).
    asked: RefCell<Option<PreviewKey>>,
    // ## m3b-t24-exec-ui (named exception: CHOOSE-06)
    /// The console's run policy ("Customize…"): the preview asks Run's question under it.
    policy: Cell<RunPolicy>,
    // ## m4b-demofix-3 fix round 1 (I2)
    /// Bumped by every change of the SQL context, the remembered kind or the run policy
    /// (`LanguageService::preview_epoch`).
    epoch: Cell<u64>,
    // ## m4b-demofix-6 fix round 2 (R-DF-11)
    /// The same-frame preview's UI-thread copy (`fast`), under the cap.
    fast: RefCell<FastState>,
    // ## m5-t18
    /// The newest syntax that landed. ## m5-t24: highlighting paints its L2 and the folds read
    /// its candidates; landing it calls `repaint` (never the analysis notifier).
    syntax: RefCell<Option<Arc<Syntax>>>,
    /// The range the editor last asked statements for (its viewport).
    viewport: RefCell<Option<Range<usize>>>,
    /// The viewport last handed to the worker for a large document (asked once).
    asked_viewport: RefCell<Option<Range<usize>>>,
    // ## m5-t24
    /// The editor's repaint for a landed syntax (`LanguageService::on_repaint`).
    repaint: RefCell<Option<InvalidateFn>>,
    // ## m5-t24-fr1 (I1, I2): R-M5-13's timing for the error style (`highlight::ErrorHold`).
    /// The text changed since the document opened.
    edited: Cell<bool>,
    /// `PARSE_IDLE` passed since the last edit.
    idle: Cell<bool>,
    /// Some error span waits (the idle timer then repaints).
    any_held: Cell<bool>,
    /// The idle timer, re-armed by every edit.
    idle_task: RefCell<Option<Task<()>>>,
    // ## m5-t28
    /// The newest subquery map that landed (it answers by statement text and context, so for
    /// every version that keeps a statement's text).
    subqueries: RefCell<Option<Arc<SubqueryMap>>>,
    /// A preview went unanswered for want of the map: the next map that lands tells the
    /// editor.
    wants_subqueries: Cell<bool>,
}

struct StatementsCache {
    analysis: Arc<Analysis>,
    version: u64,
    range: Range<usize>,
    spans: Arc<[StatementSpan]>,
}

impl DocShared {
    fn new() -> Self {
        DocShared {
            editor_version: Cell::new(0),
            latest: RefCell::new(None),
            pending: RefCell::new(VecDeque::new()),
            generation: Cell::new(0),
            sql_set: Cell::new(false),
            doc_ctx: Cell::new(DocContext::default()),
            remembered: Cell::new(None),
            notify: RefCell::new(None),
            statements: RefCell::new(None),
            selection: RefCell::new(None),
            asked: RefCell::new(None),
            policy: Cell::new(RunPolicy::default()),
            epoch: Cell::new(0),
            fast: RefCell::new(FastState::default()),
            // ## m5-t18
            syntax: RefCell::new(None),
            viewport: RefCell::new(None),
            asked_viewport: RefCell::new(None),
            // ## m5-t24
            repaint: RefCell::new(None),
            // ## m5-t24-fr1
            edited: Cell::new(false),
            idle: Cell::new(false),
            any_held: Cell::new(false),
            idle_task: RefCell::new(None),
            // ## m5-t28
            subqueries: RefCell::new(None),
            wants_subqueries: Cell::new(false),
        }
    }

    // ## m5-t24-fr1
    /// Nothing waits: no edit since the document opened, or `PARSE_IDLE` passed since the last.
    pub(crate) fn errors_free(&self) -> bool {
        !self.edited.get() || self.idle.get()
    }

    /// Whether some error span waits (the idle timer repaints only then).
    pub(crate) fn note_held(&self, held: bool) {
        self.any_held.set(held);
    }

    /// An edit: the error style's idle release waits `PARSE_IDLE` again, then repaints when
    /// something waits.
    fn arm_idle(self: &Rc<Self>, cx: &mut App) {
        self.edited.set(true);
        self.idle.set(false);
        let timer = cx
            .background_executor()
            .timer(hacivat_ui_editor::diagnostics::PARSE_IDLE);
        let weak = Rc::downgrade(self);
        *self.idle_task.borrow_mut() = Some(cx.spawn(async move |cx| {
            timer.await;
            let Some(sh) = weak.upgrade() else {
                return;
            };
            sh.idle.set(true);
            let repaint = sh
                .any_held
                .get()
                .then(|| sh.repaint.borrow().clone())
                .flatten();
            drop(sh);
            if let Some(repaint) = repaint {
                cx.update(|cx| repaint(cx));
            }
        }));
    }

    // ## m5-t18
    /// Stores a landed syntax (never an older version's, or an older context generation's, than
    /// stored). ## m5-t24: returns the editor's repaint (`on_repaint`, never the analysis
    /// notifier: the band is not asked, R-DF-11) when what it paints may change: a new version
    /// or context, other fold candidates, or other L2 in the editor's viewport (a later pass of
    /// the same version that only parsed statements out of view repaints nothing).
    // ## m5-t28: with the notifier to call when a Run preview waited for this syntax's
    // subquery map (the band asks again).
    fn land_syntax(&self, s: Arc<Syntax>) -> (Option<InvalidateFn>, Option<InvalidateFn>) {
        let mut slot = self.syntax.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|old| (old.version, old.generation) > (s.version, s.generation))
        {
            return (None, None);
        }
        // ## m5-t28
        *self.subqueries.borrow_mut() = Some(s.subqueries.clone());
        let ask = if self.wants_subqueries.replace(false) {
            self.notifier()
        } else {
            None
        };
        let changed = slot.as_ref().is_none_or(|old| {
            (old.version, old.generation) != (s.version, s.generation)
                || !Arc::ptr_eq(&old.l2.folds, &s.l2.folds)
                || visible_l2_differs(&old.l2, &s.l2, self.viewport.borrow().as_ref())
        });
        let version = s.version;
        // The one it replaces is dropped here; its trees go to the pool (`DropOnPool`).
        *slot = Some(s);
        drop(slot);
        // ## m5-t24: the changes since the older of the analysis and the syntax stay known.
        let floor = self.latest().map_or(version, |a| a.version.min(version));
        self.pending.borrow_mut().retain(|(v, _)| *v > floor);
        let repaint = if changed {
            self.repaint.borrow().clone()
        } else {
            None
        };
        (repaint, ask)
    }

    // ## m5-t24
    /// The newest landed syntax (its L2: highlighting and folds).
    pub(crate) fn syntax(&self) -> Option<Arc<Syntax>> {
        self.syntax.borrow().clone()
    }

    fn notifier(&self) -> Option<InvalidateFn> {
        self.notify.borrow().clone()
    }

    /// Stores a worker-computed preview when it still answers the editor's version under the
    /// current context; returns the notifier to call then.
    fn land_preview(&self, key: PreviewKey, p: ExecPreview) -> Option<InvalidateFn> {
        if self.asked.borrow().as_ref() == Some(&key) {
            *self.asked.borrow_mut() = None;
        }
        if key.version != self.editor_version.get() || key.generation != self.generation.get() {
            return None;
        }
        *self.selection.borrow_mut() = Some((key, p));
        self.notifier()
    }

    pub(crate) fn latest(&self) -> Option<Arc<Analysis>> {
        self.latest.borrow().clone()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.get()
    }

    /// The analysis of exactly the editor's version, under the current SQL context generation.
    pub(crate) fn current(&self) -> Option<Arc<Analysis>> {
        self.latest().filter(|a| {
            a.version == self.editor_version.get() && a.generation == self.generation.get()
        })
    }

    /// `f` over the changes that made versions `from + 1 ..= to`, oldest first; `None` when
    /// they are not all known.
    pub(crate) fn with_descs<R>(
        &self,
        from: u64,
        to: u64,
        f: impl FnOnce(&[&ChangeDesc]) -> R,
    ) -> Option<R> {
        let pending = self.pending.borrow();
        let descs: Vec<&ChangeDesc> = pending
            .iter()
            .filter(|(v, _)| *v > from && *v <= to)
            .map(|(_, d)| d)
            .collect();
        let first = pending.iter().find(|(v, _)| *v > from).map(|(v, _)| *v);
        let whole = u64::try_from(descs.len()).ok() == to.checked_sub(from)
            && (descs.is_empty() || first == Some(from + 1));
        whole.then(|| f(&descs))
    }

    pub(crate) fn cached_statements(
        &self,
        a: &Arc<Analysis>,
        version: u64,
        range: &Range<usize>,
    ) -> Option<Arc<[StatementSpan]>> {
        let c = self.statements.borrow();
        let c = c.as_ref()?;
        // A new SQL context clears the cache (its answer demotes to `Heuristic`).
        (Arc::ptr_eq(&c.analysis, a) && c.version == version && c.range == *range)
            .then(|| c.spans.clone())
    }

    pub(crate) fn cache_statements(
        &self,
        analysis: Arc<Analysis>,
        version: u64,
        range: Range<usize>,
        spans: Arc<[StatementSpan]>,
    ) {
        *self.statements.borrow_mut() = Some(StatementsCache {
            analysis,
            version,
            range,
            spans,
        });
    }

    /// Records a change that made `version` (from the editor's previous version).
    fn record(&self, version: u64, desc: &ChangeDesc) {
        let prev = self.editor_version.replace(version);
        let mut pending = self.pending.borrow_mut();
        if version == prev + 1 {
            pending.push_back((version, desc.clone()));
            if pending.len() > CHANGE_LOG_LEN {
                pending.pop_front();
            }
        } else {
            // A gap: the chain from the analysis is unknown until the next one lands.
            pending.clear();
        }
    }

    /// Stores a landed analysis (never an older one than stored) and returns the notifier to
    /// call once every borrow is released.
    fn land(&self, a: Arc<Analysis>) -> Option<InvalidateFn> {
        if self
            .latest
            .borrow()
            .as_ref()
            .is_some_and(|old| old.version > a.version)
        {
            return None;
        }
        // ## m5-t24: the changes since the older of the analysis and the syntax stay known (the
        // syntax's folds are mapped through them).
        let floor = self
            .syntax
            .borrow()
            .as_ref()
            .map_or(a.version, |s| s.version.min(a.version));
        self.pending.borrow_mut().retain(|(v, _)| *v > floor);
        *self.latest.borrow_mut() = Some(a);
        *self.statements.borrow_mut() = None;
        self.notify.borrow().clone()
    }
}

// ## m5-t24
/// Whether the L2 of the statements touching `viewport` (the editor's, in its offsets of the
/// frame before) differs between `old` and `new`: other ranges, or another statement L2.
fn visible_l2_differs(
    old: &crate::highlight::SyntaxL2,
    new: &crate::highlight::SyntaxL2,
    viewport: Option<&Range<usize>>,
) -> bool {
    let Some(v) = viewport else {
        return true;
    };
    let shown = |l2: &crate::highlight::SyntaxL2| {
        let from = l2.items.partition_point(|(r, _)| r.end < v.start);
        let to = l2.items.partition_point(|(r, _)| r.start <= v.end);
        l2.items[from..to.max(from)]
            .iter()
            .map(|(r, l2)| (r.clone(), l2.as_ref().map(Arc::as_ptr)))
            .collect::<Vec<_>>()
    };
    shown(old) != shown(new)
}

/// The running worker of an open document.
struct Worker {
    jobs: watch::Sender<Option<Job>>,
    /// Selection previews too long for the UI thread (review I1).
    previews: watch::Sender<Option<PreviewJob>>,
    /// The analysis worker, the preview worker, and the foreground tasks that land their
    /// results (## m5-t18: the syntax too); dropping them stops all five.
    _tasks: [Task<()>; 5],
}

/// One document: its shared state, its sources, its SQL context and its worker once opened.
struct DocEntry {
    shared: Rc<DocShared>,
    highlight: Rc<HighlightSource>,
    words: Rc<TokenWords>,
    ctx: DialectCtx,
    flavor: ClientFlavor,
    // ## m5-t00a (PF-6)
    /// The other readings of an unknown SQL context's lexing modes (empty: the context is
    /// known); the worker splits the text under each, and the band agrees with Run's refusal
    /// where they disagree (`preview_alike`).
    variants: Arc<[DialectCtx]>,
    worker: Option<Worker>,
}

impl DocEntry {
    fn new() -> Self {
        let shared = Rc::new(DocShared::new());
        DocEntry {
            highlight: Rc::new(HighlightSource::new(shared.clone())),
            words: Rc::new(TokenWords::new(shared.clone())),
            shared,
            // Until the console's context is set: the generic dialect, for highlighting only.
            ctx: DialectCtx::new(DialectId::Generic, None),
            flavor: ClientFlavor::None,
            // ## m5-t00a (PF-6)
            variants: Arc::from([]),
            worker: None,
        }
    }

    // ## m4b-demofix-6 fix round 2 (R-DF-11)
    /// What the same-frame copy is analysed under: the worker's context.
    fn under(&self) -> Under {
        Under {
            generation: self.shared.generation.get(),
            ctx: self.ctx,
            flavor: self.flavor,
        }
    }

    // ## m5-t00a fix round 1 (I2)
    /// What the same-frame copies are analysed under: the context first, then each other
    /// reading of an unknown context's modes (the same flavor: one dialect).
    fn unders(&self) -> Vec<Under> {
        let main = self.under();
        std::iter::once(main)
            .chain(self.variants.iter().map(|ctx| Under { ctx: *ctx, ..main }))
            .collect()
    }

    fn job(&self, snap: &Snapshot) -> Job {
        Job {
            version: snap.version,
            generation: self.shared.generation.get(),
            buffer: snap.buffer.clone(),
            ctx: self.ctx,
            flavor: self.flavor,
            // ## m5-t00a (PF-6)
            variants: self.variants.clone(),
            // ## m5-t18
            viewport: self.shared.viewport.borrow().clone(),
            reduced: self.shared.doc_ctx.get().tier != Tier::Full,
        }
    }

    // ## m5-t18
    /// Records the range the editor asks statements for (its viewport). For a document whose
    /// syntax covers only the viewport (R-M5-16), a viewport outside the parsed one is handed to
    /// the worker, which then parses it (no analysis: the version is the same).
    fn note_viewport(&self, range: &Range<usize>) {
        let sh = &self.shared;
        if sh.viewport.borrow().as_ref() != Some(range) {
            *sh.viewport.borrow_mut() = Some(range.clone());
        }
        let wants = sh
            .syntax
            .borrow()
            .as_ref()
            .is_some_and(|s| s.viewport_only && !s.covers(range));
        if !wants || sh.asked_viewport.borrow().as_ref() == Some(range) {
            return;
        }
        if let Some(w) = &self.worker {
            *sh.asked_viewport.borrow_mut() = Some(range.clone());
            w.jobs.send_modify(|job| {
                if let Some(job) = job {
                    job.viewport = Some(range.clone());
                }
            });
        }
    }
}

/// The SQL language service: one per app, every console's documents.
#[derive(Default)]
pub struct SqlLanguageService {
    docs: RefCell<HashMap<DocId, DocEntry>>,
    /// Documents closed and not opened again: calls for them are ignored (review M6).
    closed: RefCell<HashSet<DocId>>,
    analyses: Arc<AtomicUsize>,
    faults: Arc<Faults>,
    // ## m4b-demofix-6 fix round 2 (R-DF-11)
    /// Panics contained in the same-frame copy (`fast`), apart from the workers'.
    fast_faults: Faults,
    /// The same-frame copy's time budget (`fast::FAST_BUDGET`; tests lower it).
    fast_budget: Cell<Option<std::time::Duration>>,
    // ## m5-t01b-seams (R-M5-35)
    /// Where each open document's text comes from ([`SqlLanguageService::set_origin`]).
    origins: RefCell<HashMap<DocId, crate::DocOrigin>>,
    // ## m5-t18
    /// The parse side's contained panics and test trace.
    parsing: Arc<Parsing>,
    /// The app's shared green cache (R-M5-5): every document's statement parses.
    green: SharedGreen,
    // ## m5-t18-fr1 (I1)
    /// The service's parse pool (`min(4, cores / 2)` big-stack threads, taken at the first
    /// `open`), shared by every document's worker: bounded parallelism when many documents
    /// open at once. Task 36 hands the app's pool over. ## m5-ci-7: the process's pool
    /// ([`shared_pool`]), shared with every other service.
    pool: std::cell::OnceCell<Arc<ParsePool>>,
}

// ## m5-ci-7
/// The parse pool every service shares. The app makes a service per console and per DDL view,
/// so a pool per service started `min(4, cores / 2)` threads for each one (CI run 46845177202:
/// the shots run's live threads grew by the pool's size with every console shot). The first
/// service to open a document starts it; it stops (its threads end) when its last holder
/// drops it, and the next `open` starts a new one. Never more than one at a time.
fn shared_pool() -> Arc<ParsePool> {
    static SHARED: std::sync::Mutex<std::sync::Weak<ParsePool>> =
        std::sync::Mutex::new(std::sync::Weak::new());
    let mut shared = SHARED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(pool) = shared.upgrade() {
        return pool;
    }
    let pool = Arc::new(ParsePool::new(worker::pool_threads()));
    *shared = Arc::downgrade(&pool);
    pool
}

// ## m5-t18
/// The service's [`GreenCache`], dropped on a big stack (R-M5-54).
struct SharedGreen(Arc<DropOnPool<GreenCache>>);

impl Default for SharedGreen {
    fn default() -> Self {
        SharedGreen(Arc::new(DropOnPool::without_pool(GreenCache::default())))
    }
}

impl fmt::Debug for SqlLanguageService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqlLanguageService")
            .field("docs", &self.docs.borrow().len())
            .field("analyses", &self.analyses())
            .finish_non_exhaustive()
    }
}

impl SqlLanguageService {
    pub fn new() -> Rc<Self> {
        Rc::new(SqlLanguageService::default())
    }

    // ## m5-t01b-seams (R-M5-35)
    /// Records where `doc`'s text comes from (a console or a library file); the app tells it
    /// when it opens the document (Task 36 wires the call). Nothing reads it before Task 36 and
    /// Task 40; it is forgotten when the document closes. Ignored for a closed document.
    ///
    /// ## m5-t01b fix round 1 (M4): call it after `open`. A call for a `DocId` that was closed
    /// and not opened again is dropped, so one made before re-opening a closed id is lost; tell
    /// the origin again after `open`, and again whenever it changes (a renamed or moved file, a
    /// library re-rooted; Task 36's carry, ADR 0007 `## m5-t01b`).
    pub fn set_origin(&self, doc: DocId, origin: crate::DocOrigin) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        self.origins.borrow_mut().insert(doc, origin);
    }

    // ## m5-t01b-seams (R-M5-35)
    /// Where `doc`'s text comes from, as last told (`None`: not told, or closed).
    pub fn origin(&self, doc: DocId) -> Option<crate::DocOrigin> {
        self.origins.borrow().get(&doc).cloned()
    }

    /// The dialect and client flavor `doc` is analysed with: the console's SQL context
    /// (R-M3-39). `ClientFlavor::None` takes the dialect's own client ([`effective_flavor`]).
    /// A new context re-analyses the document; until that analysis lands, no preview, token
    /// words or `doc_snapshot` come from the old one. May be called before `open`.
    ///
    /// A change tells the editor (its `on_update` notifier, deferred to the end of the current
    /// update, never called inside this one; review I2), so a band drawn under the old context
    /// is asked again and finds no preview until the new analysis lands. Ignored for a closed
    /// document.
    pub fn set_sql_context(&self, doc: DocId, ctx: DialectCtx, flavor: ClientFlavor, cx: &mut App) {
        self.set_sql_context_with(doc, ctx, &[], flavor, cx);
    }

    // ## m5-t00a (PF-6; R-M3-8, R-M3-39)
    /// [`Self::set_sql_context`] for a console whose context is **unknown**: the text is
    /// analysed under `ctx` (the dialect's defaults) and under each of `variants` (every other
    /// reading of the unknown lexing modes), by the worker and, under the cap, by the
    /// same-frame copies (fix round 1, I2: one copy per reading); the band then draws a range
    /// only where every reading resolves alike, as Run sends only then
    /// ([`crate::preview::preview_alike`]). A change of the variants is a context change.
    pub fn set_sql_context_unknown(
        &self,
        doc: DocId,
        ctx: DialectCtx,
        variants: &[DialectCtx],
        flavor: ClientFlavor,
        cx: &mut App,
    ) {
        self.set_sql_context_with(doc, ctx, variants, flavor, cx);
    }

    fn set_sql_context_with(
        &self,
        doc: DocId,
        ctx: DialectCtx,
        variants: &[DialectCtx],
        flavor: ClientFlavor,
        cx: &mut App,
    ) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        let flavor = effective_flavor(&ctx, flavor);
        // ## m5-t00a (PF-6): the readings other than `ctx`, once each.
        let mut others: Vec<DialectCtx> = Vec::new();
        for v in variants {
            if *v != ctx && !others.contains(v) {
                others.push(*v);
            }
        }
        let mut docs = self.docs.borrow_mut();
        let e = docs.entry(doc).or_insert_with(DocEntry::new);
        if e.shared.sql_set.get()
            && e.ctx == ctx
            && e.flavor == flavor
            && *e.variants == *others.as_slice()
        {
            return;
        }
        if let Some(notify) = e.shared.notifier() {
            cx.defer(move |cx| notify(cx));
        }
        e.ctx = ctx;
        e.flavor = flavor;
        e.variants = Arc::from(others);
        e.shared.sql_set.set(true);
        // ## m4b-demofix-3 fix round 1 (I2)
        e.shared.epoch.set(e.shared.epoch.get() + 1);
        let generation = e.shared.generation.get() + 1;
        e.shared.generation.set(generation);
        *e.shared.statements.borrow_mut() = None;
        // ## m4b-demofix-6 fix round 2 (R-DF-11): the copy is built again, under the new
        // context, on the next ask.
        e.shared.fast.borrow_mut().recontext();
        if let Some(w) = &e.worker {
            let variants = e.variants.clone();
            w.jobs.send_modify(|job| {
                if let Some(job) = job {
                    job.ctx = ctx;
                    job.flavor = flavor;
                    job.generation = generation;
                    // ## m5-t00a (PF-6)
                    job.variants = variants;
                }
            });
        }
    }

    /// The chooser kind the console remembers (R-M3-36): Run's chooser opens on it, so the
    /// preview shows that candidate. May be called before `open`; ignored for a closed
    /// document. A change tells the editor, deferred like [`Self::set_sql_context`]'s.
    pub fn set_remembered_kind(&self, doc: DocId, kind: Option<CandidateKind>, cx: &mut App) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        let mut docs = self.docs.borrow_mut();
        let e = docs.entry(doc).or_insert_with(DocEntry::new);
        if e.shared.remembered.replace(kind) != kind {
            // ## m4b-demofix-3 fix round 1 (I2)
            e.shared.epoch.set(e.shared.epoch.get() + 1);
            if let Some(notify) = e.shared.notifier() {
                cx.defer(move |cx| notify(cx));
            }
        }
    }

    // ## m3b-t24-exec-ui (named exception: CHOOSE-06)
    /// The console's run policy (`RunPolicy`, "Customize…"): the preview resolves under it, as
    /// Run does. May be called before `open`; ignored for a closed document. A change tells the
    /// editor, deferred like [`Self::set_remembered_kind`]'s.
    pub fn set_run_policy(&self, doc: DocId, policy: RunPolicy, cx: &mut App) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        let mut docs = self.docs.borrow_mut();
        let e = docs.entry(doc).or_insert_with(DocEntry::new);
        if e.shared.policy.replace(policy) != policy {
            // ## m4b-demofix-3 fix round 1 (I2)
            e.shared.epoch.set(e.shared.epoch.get() + 1);
            if let Some(notify) = e.shared.notifier() {
                cx.defer(move |cx| notify(cx));
            }
        }
    }

    /// How many analyses the workers have run (tests: `open` and `change` analyse nothing on
    /// the calling thread).
    #[doc(hidden)]
    pub fn analyses(&self) -> usize {
        self.analyses.load(Ordering::Relaxed)
    }

    /// Test hook: the next worker step (an analysis or a preview) panics (review M1).
    #[doc(hidden)]
    pub fn inject_worker_panic(&self) {
        self.faults.inject.store(true, Ordering::Relaxed);
    }

    /// How many worker panics were contained.
    #[doc(hidden)]
    pub fn worker_panics(&self) -> usize {
        self.faults.panics.load(Ordering::Relaxed)
    }

    // ## m4b-demofix-6 fix round 2 (R-DF-11)
    /// Test hook: the next update of a same-frame copy panics (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn inject_fast_panic(&self) {
        self.fast_faults.inject.store(true, Ordering::Relaxed);
    }

    /// How many panics of the same-frame copy were contained (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn fast_panics(&self) -> usize {
        self.fast_faults.panics.load(Ordering::Relaxed)
    }

    /// Test hook: the same-frame copy's time budget (default `FAST_BUDGET`; feature
    /// `test-support`).
    #[cfg(feature = "test-support")]
    pub fn set_fast_budget(&self, budget: std::time::Duration) {
        self.fast_budget.set(Some(budget));
    }

    fn budget(&self) -> std::time::Duration {
        self.fast_budget.get().unwrap_or(FAST_BUDGET)
    }

    // ## m5-t18; fix round 1: the hooks are `test-support` only (m4b-demofix-6 m7 precedent).
    /// Test hook: the next parse pass panics (contained; nothing is published for it).
    #[cfg(feature = "test-support")]
    pub fn inject_parse_panic(&self) {
        self.parsing.faults.inject.store(true, Ordering::Relaxed);
    }

    /// How many parse-pass panics were contained (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn parse_panics(&self) -> usize {
        self.parsing.faults.panics.load(Ordering::Relaxed)
    }

    /// Test hook: from now on the workers record what they do ([`Self::syntax_trace`]).
    #[cfg(feature = "test-support")]
    pub fn trace_syntax(&self) {
        self.parsing.trace();
    }

    /// What the workers did since [`Self::trace_syntax`], in order (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn syntax_trace(&self) -> Vec<crate::worker::SyntaxEvent> {
        self.parsing.events()
    }

    /// The syntax that landed for `doc`, without its trees (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn syntax_summary(&self, doc: DocId) -> Option<crate::worker::SyntaxSummary> {
        let docs = self.docs.borrow();
        let s = docs.get(&doc)?.shared.syntax.borrow().clone()?;
        Some(s.summary())
    }

    // ## m5-t18-fr1 (I1)
    /// Whether `doc`'s syntax landed for the editor's version under the current SQL context
    /// and its last pass ran to its end: tests wait for it, as parses run on the pool's own
    /// threads (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn syntax_settled(&self, doc: DocId) -> bool {
        let docs = self.docs.borrow();
        let Some(e) = docs.get(&doc) else {
            return false;
        };
        let sh = &e.shared;
        sh.syntax.borrow().as_ref().is_some_and(|s| {
            s.complete
                && s.version == sh.editor_version.get()
                && s.generation == sh.generation.get()
        })
    }

    // ## m5-t18-fr1 (I1)
    /// Test hook: holds every parse pass at its start (`true`) until released (`false`).
    #[cfg(feature = "test-support")]
    pub fn hold_parse_passes(&self, on: bool) {
        self.parsing.hold(on);
    }

    // ## m5-ci-7
    /// Test hook: the parse pool this service's workers use (`None` before its first `open`).
    #[cfg(feature = "test-support")]
    pub fn parse_pool(&self) -> Option<Arc<ParsePool>> {
        self.pool.get().cloned()
    }

    /// How many documents the service holds state for (tests: none after `close`).
    #[doc(hidden)]
    pub fn open_documents(&self) -> usize {
        self.docs.borrow().len()
    }

    // ## m5-t28
    /// The newest subquery map of `doc` (Run's oracle reads it before it parses: the same
    /// answers as the preview's, `sql_resolve::subquery::MapOracle`).
    pub fn subquery_map(&self, doc: DocId) -> Option<Arc<SubqueryMap>> {
        let docs = self.docs.borrow();
        docs.get(&doc)?.shared.subqueries.borrow().clone()
    }

    /// The analysis of `doc` at exactly `version` under the console's current SQL context, if
    /// there is one (Run reuses it; R-M3-22). `None` before the context is set.
    pub fn doc_snapshot(&self, doc: DocId, version: u64) -> Option<DocSnapshot> {
        let docs = self.docs.borrow();
        let sh = &docs.get(&doc)?.shared;
        let a = sh.latest()?;
        (sh.sql_set.get() && a.version == version && a.generation == sh.generation.get())
            .then(|| a.doc.clone())
    }
}

/// The next analysis the worker publishes, stored; the notifier to call for it. `None` when
/// the worker or the document is gone.
async fn next_landed(
    results: &mut watch::Receiver<Option<Arc<Analysis>>>,
    shared: &Weak<DocShared>,
) -> Option<Option<InvalidateFn>> {
    results.changed().await.ok()?;
    let a = results.borrow_and_update().clone();
    let sh = shared.upgrade()?;
    Some(a.and_then(|a| sh.land(a)))
}

/// The next selection preview the preview worker publishes, stored when it is still current;
/// the notifier to call for it. `None` when the worker or the document is gone.
async fn next_preview(
    results: &mut watch::Receiver<Option<(PreviewKey, ExecPreview)>>,
    shared: &Weak<DocShared>,
) -> Option<Option<InvalidateFn>> {
    results.changed().await.ok()?;
    let answer = results.borrow_and_update().clone();
    let sh = shared.upgrade()?;
    Some(answer.and_then(|(key, p)| sh.land_preview(key, p)))
}

// ## m5-t18
/// The next syntax the worker publishes, stored. `None` when the worker or the document is
/// gone. ## m5-t24: and the repaint to call for it.
async fn next_syntax(
    results: &mut watch::Receiver<Option<Arc<Syntax>>>,
    shared: &Weak<DocShared>,
) -> Option<(Option<InvalidateFn>, Option<InvalidateFn>)> {
    results.changed().await.ok()?;
    let s = results.borrow_and_update().clone();
    let sh = shared.upgrade()?;
    // ## m5-t28: the repaint, and the notifier when a preview waited for the subquery map.
    Some(s.map_or((None, None), |s| sh.land_syntax(s)))
}

impl LanguageService for SqlLanguageService {
    fn open(&self, doc: DocId, snap: &Snapshot, ctx: DocContext, cx: &mut App) {
        self.closed.borrow_mut().remove(&doc);
        let mut docs = self.docs.borrow_mut();
        let e = docs.entry(doc).or_insert_with(DocEntry::new);
        let sh = &e.shared;
        sh.editor_version.set(snap.version);
        sh.doc_ctx.set(ctx);
        sh.pending.borrow_mut().clear();
        *sh.latest.borrow_mut() = None;
        *sh.statements.borrow_mut() = None;
        *sh.selection.borrow_mut() = None;
        *sh.asked.borrow_mut() = None;
        // ## m4b-demofix-6 fix round 2 (R-DF-11): built on the first ask, not here (fix round
        // 3, M8: restoring tabs lexes nothing on the UI thread).
        sh.fast.borrow_mut().open(snap.version, &snap.buffer);
        // ## m5-t18
        *sh.syntax.borrow_mut() = None;
        *sh.asked_viewport.borrow_mut() = None;
        // ## m5-t28
        *sh.subqueries.borrow_mut() = None;
        sh.wants_subqueries.set(false);
        // ## m5-t24-fr1: an opened document's errors show at once.
        sh.edited.set(false);
        sh.idle.set(false);
        *sh.idle_task.borrow_mut() = None;
        let (jobs, job_rx) = watch::channel(Some(e.job(snap)));
        let (out, results) = watch::channel(None);
        // ## m5-t18: the worker's syntax, landed by its own foreground task.
        let (syntax_out, syntax_results) = watch::channel(None);
        let executor = cx.background_executor().clone();
        let passes = worker::Passes {
            out: syntax_out,
            parsing: self.parsing.clone(),
            green: self.green.0.clone(),
            // ## m5-t18-fr1 (I1): taken once, at the service's first `open`. ## m5-ci-7: the
            // process's shared pool.
            pool: self.pool.get_or_init(shared_pool).clone(),
            wait: Box::new(move |d| executor.timer(d)),
        };
        let analysis = cx.background_executor().spawn(worker::run(
            job_rx,
            out,
            self.analyses.clone(),
            self.faults.clone(),
            passes,
        ));
        let (previews, preview_rx) = watch::channel(None);
        let (preview_out, preview_results) = watch::channel(None);
        let preview = cx.background_executor().spawn(worker::previews(
            preview_rx,
            preview_out,
            self.faults.clone(),
        ));
        // The foreground halves: land each result and call the notifier from their own task,
        // outside every borrow and outside any other call of the trait.
        let weak = Rc::downgrade(sh);
        let mut results = results;
        let landing = cx.spawn(async move |cx| {
            while let Some(notify) = next_landed(&mut results, &weak).await {
                if let Some(notify) = notify {
                    cx.update(|cx| notify(cx));
                }
            }
        });
        let weak = Rc::downgrade(sh);
        let mut preview_results = preview_results;
        let preview_landing = cx.spawn(async move |cx| {
            while let Some(notify) = next_preview(&mut preview_results, &weak).await {
                if let Some(notify) = notify {
                    cx.update(|cx| notify(cx));
                }
            }
        });
        // ## m5-t18: the syntax lands on its own task. ## m5-t24: it calls the editor's repaint
        // (`on_repaint`, never the analysis notifier, so the band is not asked), from this
        // task, outside every borrow.
        let weak = Rc::downgrade(sh);
        let mut syntax_results = syntax_results;
        let syntax_landing = cx.spawn(async move |cx| {
            while let Some((repaint, ask)) = next_syntax(&mut syntax_results, &weak).await {
                if let Some(repaint) = repaint {
                    cx.update(|cx| repaint(cx));
                }
                // ## m5-t28
                if let Some(ask) = ask {
                    cx.update(|cx| ask(cx));
                }
            }
        });
        e.worker = Some(Worker {
            jobs,
            previews,
            _tasks: [analysis, preview, landing, preview_landing, syntax_landing],
        });
    }

    fn set_context(&self, doc: DocId, ctx: DocContext, cx: &mut App) {
        let _ = cx;
        if let Some(e) = self.docs.borrow().get(&doc) {
            let old = e.shared.doc_ctx.replace(ctx);
            // ## m5-t18: a new tier changes what is parsed (R-M5-16); the worker parses again
            // without analysing (the version is the same).
            let reduced = ctx.tier != Tier::Full;
            if (old.tier != Tier::Full) != reduced
                && let Some(w) = &e.worker
            {
                w.jobs.send_modify(|job| {
                    if let Some(job) = job {
                        job.reduced = reduced;
                    }
                });
            }
        }
    }

    fn change(&self, doc: DocId, snap: &Snapshot, changes: &ChangeDesc, cx: &mut App) {
        let docs = self.docs.borrow();
        let Some(e) = docs.get(&doc) else {
            return;
        };
        let Some(w) = &e.worker else {
            return;
        };
        e.shared.record(snap.version, changes);
        // ## m5-t24-fr1: the error style's idle release (R-M5-13).
        e.shared.arm_idle(cx);
        // ## m4b-demofix-6 fix round 2 (R-DF-11): the same-frame copy, in the commit path.
        // ## m5-t00a fix round 1 (I2): every reading's copy.
        e.shared.fast.borrow_mut().change_all(
            snap.version,
            &snap.buffer,
            changes,
            &e.unders(),
            &self.fast_faults,
            self.budget(),
        );
        // The worker takes the newest job when it is free (latest wins).
        w.jobs.send_replace(Some(e.job(snap)));
    }

    fn close(&self, doc: DocId) {
        self.closed.borrow_mut().insert(doc);
        // ## m5-t01b-seams (R-M5-35)
        self.origins.borrow_mut().remove(&doc);
        let entry = self.docs.borrow_mut().remove(&doc);
        if let Some(e) = entry {
            // Sources the editor still holds paint nothing from here on.
            *e.shared.latest.borrow_mut() = None;
            e.shared.pending.borrow_mut().clear();
            *e.shared.selection.borrow_mut() = None;
            e.shared.fast.borrow_mut().close();
            // ## m5-t18: its trees go to the pool (`DropOnPool`).
            *e.shared.syntax.borrow_mut() = None;
            // ## m5-t28
            *e.shared.subqueries.borrow_mut() = None;
            // ## m5-t24
            *e.shared.repaint.borrow_mut() = None;
            // ## m5-t24-fr1
            *e.shared.idle_task.borrow_mut() = None;
            drop(e);
        }
    }

    fn on_update(&self, doc: DocId, notify: InvalidateFn) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        let mut docs = self.docs.borrow_mut();
        let e = docs.entry(doc).or_insert_with(DocEntry::new);
        *e.shared.notify.borrow_mut() = Some(notify);
    }

    // ## m5-t24
    fn on_repaint(&self, doc: DocId, repaint: InvalidateFn) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        let mut docs = self.docs.borrow_mut();
        let e = docs.entry(doc).or_insert_with(DocEntry::new);
        *e.shared.repaint.borrow_mut() = Some(repaint);
    }

    fn statements(&self, doc: DocId, version: u64, range: Range<usize>) -> Arc<[StatementSpan]> {
        let sh = match self.docs.borrow().get(&doc) {
            Some(e) => {
                // ## m5-t18: the viewport the syntax is parsed around.
                e.note_viewport(&range);
                e.shared.clone()
            }
            None => return Arc::from(Vec::new()),
        };
        statements::at(&sh, version, range)
    }

    fn exec_preview(
        &self,
        doc: DocId,
        version: u64,
        at: &ExecAt,
        action: ExecAction,
    ) -> Option<ExecPreview> {
        let docs = self.docs.borrow();
        let e = docs.get(&doc)?;
        let sh = &e.shared;
        if version != sh.editor_version.get() {
            return None;
        }
        // ## m4b-demofix-6 fix round 2 (R-DF-11): the worker's analysis of this version under
        // the current context, else the same-frame copy (the same split, the same answer),
        // else the worker's under another context (read only when disconnected, below).
        // Built here on the first ask (fix round 3, M8).
        let current = sh.generation.get();
        let worker = sh.latest().filter(|a| a.version == version);
        // ## m5-t00a (PF-6): with the context unknown, the band needs the text under every
        // reading of its modes. Fix round 1 (I2, R-DF-11): the same-frame copies hold them all
        // under the cap, as the worker's analysis does, so nothing blinks.
        let fast = || -> Option<(DocSnapshot, Arc<[DocSnapshot]>)> {
            let mut f = sh.fast.borrow_mut();
            if !f.ensure_all(version, &e.unders(), &self.fast_faults, self.budget()) {
                return None;
            }
            let mut snaps = f.snapshots().into_iter();
            let main = snaps.next()?;
            Some((main, snaps.collect()))
        };
        // ## m5-t28: and the worker's lexical query holds of that very analysis (the same-frame
        // copy has none: the oracle scans its short statements).
        let (doc, generation, variants, holds) = match worker {
            Some(a) if a.generation == current => (
                a.doc.clone(),
                a.generation,
                a.variants.clone(),
                Some(a.holds.clone()),
            ),
            other => match (fast(), other) {
                (Some((f, v)), _) => (f, current, v, None),
                (None, Some(a)) => (
                    a.doc.clone(),
                    a.generation,
                    a.variants.clone(),
                    Some(a.holds.clone()),
                ),
                (None, None) => return None,
            },
        };
        let connected = sh.doc_ctx.get().connected;
        // Connected, the split must be the console's dialect's: no preview until it is.
        if connected && !(sh.sql_set.get() && generation == current) {
            return None;
        }
        // ## m5-t00a fix round 1 (I2); fix round 2 (I-1): under several readings a selection
        // lexes its text once per reading, so it is answered here only while the same-frame
        // copies serve the document (under the cap, not demoted), where that work counts
        // against their budget (below). Over the cap, or demoted, the preview worker answers
        // it. A caret, or a known context, is answered here as before.
        let in_frame = variants.is_empty()
            || matches!(at, ExecAt::Carets(_))
            || sh.fast.borrow().ready(version);
        if !off_thread(at) && in_frame {
            let started = std::time::Instant::now();
            // ## m3b-t24-exec-ui (named exception): under the console's run policy.
            // ## m5-t00a (PF-6): and alike under every reading of an unknown context.
            // ## m5-t28 (R-M5-34): with the subquery oracle over the newest map when Run asks
            // with it (`preview::subquery_oracle_on`); an answer the map it lacks would change
            // is not given (the band keeps its carried one until the map lands).
            let p = if crate::preview::subquery_oracle_on(variants.len()) {
                let map = sh.subqueries.borrow().clone();
                let oracle = MapOracle::new(map.as_deref(), false);
                let oracle = match &holds {
                    Some(h) => oracle.with_holds(h),
                    None => oracle,
                };
                let answer = preview_with_oracle(
                    &doc,
                    at,
                    action,
                    connected,
                    sh.remembered.get(),
                    &sh.policy.get(),
                    &oracle,
                );
                // ## m5-t28-fr2: any miss (no answer, or one with the chooser count left out)
                // asks again when the map lands, so the hint fills in.
                if oracle.missed() {
                    sh.wants_subqueries.set(true);
                }
                answer?
            } else {
                preview_alike(
                    &doc,
                    &variants,
                    at,
                    action,
                    connected,
                    sh.remembered.get(),
                    &sh.policy.get(),
                )
            };
            // ## m4b-demofix-6 fix round 4: a selection the band asks for in the same frame
            // (a keyboard selection under the cap) lexes and splits its text: it counts
            // against the same budget as the copy.
            if matches!(at, ExecAt::Selections(_)) {
                let mut f = sh.fast.borrow_mut();
                if f.ready(version) {
                    f.note_selection(started.elapsed(), self.budget());
                }
            }
            return Some(p);
        }
        // A long selection is lexed and split by the preview worker, never here (review I1):
        // `None` (no band) until its answer for exactly this question lands.
        let key = PreviewKey {
            version,
            generation,
            at: at.clone(),
            action,
            remembered: sh.remembered.get(),
            // ## m3b-t24-exec-ui (named exception)
            policy: sh.policy.get(),
        };
        if let Some((k, p)) = sh.selection.borrow().as_ref()
            && *k == key
        {
            let mut p = p.clone();
            if !connected {
                p.state = PreviewState::NoConnection;
            }
            return Some(p);
        }
        if sh.asked.borrow().as_ref() != Some(&key)
            && let Some(w) = &e.worker
        {
            *sh.asked.borrow_mut() = Some(key.clone());
            w.previews
                .send_replace(Some(PreviewJob { key, doc, variants }));
        }
        None
    }

    fn token_oracle(&self, doc: DocId) -> Rc<dyn TokenOracle> {
        match self.docs.borrow().get(&doc) {
            Some(e) => e.words.clone(),
            None => Rc::new(NoTokens),
        }
    }

    // ## m3c-t34-editor (named exception, fix round 1 M9): MySQL and MariaDB need the space
    // after `--`; every other dialect reads SQL's `--` and `/* */`.
    fn comment_tokens(&self, doc: DocId) -> hacivat_ui_editor::CommentTokens {
        let mysql = self
            .docs
            .borrow()
            .get(&doc)
            .is_some_and(|e| matches!(e.ctx.id, DialectId::MySql | DialectId::MariaDb));
        if mysql {
            hacivat_ui_editor::CommentTokens::MYSQL
        } else {
            hacivat_ui_editor::CommentTokens::SQL
        }
    }

    // ## m3c-t32-fold (named exception)
    fn folding_ranges(&self, doc: DocId, version: u64) -> Arc<[hacivat_text::FoldRange]> {
        match self.docs.borrow().get(&doc) {
            Some(e) => crate::folds::at(&e.shared, version),
            None => Arc::from([]),
        }
    }

    // ## m4b-demofix-6 fix round 2 (R-DF-11)
    fn preview_now(&self, doc: DocId) -> bool {
        self.docs.borrow().get(&doc).is_some_and(|e| {
            let sh = &e.shared;
            sh.fast.borrow().ready(sh.editor_version.get())
        })
    }

    // ## m4b-demofix-3 fix round 1 (I2)
    fn preview_epoch(&self, doc: DocId) -> u64 {
        self.docs
            .borrow()
            .get(&doc)
            .map_or(0, |e| e.shared.epoch.get())
    }

    fn decoration_sources(&self, doc: DocId) -> SmallVec<[Rc<dyn DecorationSource>; 2]> {
        let mut out: SmallVec<[Rc<dyn DecorationSource>; 2]> = SmallVec::new();
        if let Some(e) = self.docs.borrow().get(&doc) {
            out.push(e.highlight.clone());
        }
        out
    }
}

// ## m5-ci-7
#[cfg(test)]
mod tests {
    use super::*;

    /// Every caller gets the one pool while anyone holds it; with its last holder gone it is
    /// dropped (its threads end) and the next caller starts a new one. (No other test of this
    /// binary takes the shared pool.)
    #[test]
    fn the_shared_pool_is_one_and_ends_with_its_last_holder() {
        let a = shared_pool();
        let b = shared_pool();
        assert!(Arc::ptr_eq(&a, &b), "one pool while it is held");
        assert!(a.threads() >= 1);
        let gone = Arc::downgrade(&a);
        drop((a, b));
        assert!(gone.upgrade().is_none(), "dropped with its last holder");
        let c = shared_pool();
        assert!(c.threads() >= 1, "a new pool, with threads of its own");
        assert_eq!(c.run(|| 7), Ok(7));
    }
}
