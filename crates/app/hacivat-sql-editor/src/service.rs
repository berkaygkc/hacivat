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
// ## m4b-demofix-6 fix round 2 (R-DF-11)
use crate::fast::{FAST_BUDGET, FastState, Under};
// ## m5-t28
use crate::preview::preview_with_oracle;
use sql_resolve::subquery::{MapOracle, SubqueryMap};
// ## m5-t36
use crate::catalog_bridge::{CatalogSource, ConnState};
use crate::host::{
    AnalysisHost, Cmd, DiagAnswer, DiagPass, Outcome, PointRead, Readers, Slot, Stage, Ticket,
};
use crate::usage::{NoUsage, UsageEntry, UsageScore, UsageSink};
use hacivat_settings::schema::{ResolveModeSetting, ResolveModeSettings};
use hacivat_text::TextBuffer;
use hacivat_text::change::RangeKind;
use hacivat_ui_editor::{CatalogFreshness, LanguageStatus, Reduction, RequestId};
use sql_ide::{CompletionConfig, CompletionList, HoverInfo, Trigger};
use sql_resolve::{PinnedSession, ResolveMode};
use sql_sema::{ConnId, FileConfig, FileId};
use sql_syntax::Diag;
use sql_text::{TextRange, TextSize};
// ## m5-t40-format
use crate::format::{FixAnswer, FixAsk, FormatAnswer};
use hacivat_settings::FormatSettings;
use hacivat_ui_editor::{
    FixId, FixOutcome, FixReply, FormatOutcome, FormatReply, FormatScope, Refusal,
};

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
    // ## m5-t36
    /// The language side of the document (the analysis host's file, requests, diagnostics).
    lang: RefCell<Lang>,
    // ## m5-t39
    /// libpg_query's diagnostics side of the document (its version and verdicts).
    pg: Arc<crate::diagnostics::PgShared>,
    /// A boundary refinement landed since the diagnostics listener was last told.
    refine_landed: Cell<bool>,
    // ## m5-t39-fr1 (I4, test hook)
    /// The versions of the refinements that landed, in order (at most the last 64).
    refine_log: RefCell<VecDeque<u64>>,
}

// ## m5-t36
/// One document's state on the analysis host's side (UI thread).
#[derive(Default)]
struct Lang {
    /// The host's file (`None`: not opened yet).
    file: Option<FileId>,
    /// The editor's newest text (an O(1) rope clone: completion's prefix check reads it).
    buffer: Option<TextBuffer>,
    /// The requests in flight, at most one per kind (a newer one cancels the older).
    inflight: HashMap<ReqKind, InFlight>,
    /// The newest diagnostics of each stage, with the version they were computed for.
    diags: HashMap<Stage, (u64, Arc<[Diag]>)>,
    /// Told when diagnostics land (Task 39 wires it; the editor's notifier is never called for
    /// them, so the band is never asked again by a diagnostic).
    on_diagnostics: Option<InvalidateFn>,
    /// The semantic stage's 150 ms debounce.
    semantic_timer: Option<Task<()>>,
    /// sema's viewport-only tier (R-M5-16, R-M5-82), as the last diagnostics pass found it.
    large: bool,
    /// The resolve mode chosen for this document (the status-bar toggle); `None`: by origin.
    mode: Option<ResolveMode>,
    /// The connection bound (`set_connection`).
    binding: Option<Bound>,
    /// Accepted completions of this document may be counted (`set_usage_recording`: the app
    /// says so for a console with history on that is not private, D-061). Off until told.
    record_usage: bool,
    // ## m5-t38-fr1 (M3)
    /// Told (from a later task) when the bound catalog's subscription closed, so the app binds
    /// again at once rather than at its next sync.
    on_catalog_failed: Option<InvalidateFn>,
    // ## m5-t36-fr1
    /// The diagnostics of both stages mapped to one version (computed once per version, not
    /// per frame).
    mapped: Option<(u64, Arc<[Diag]>)>,
    /// Passes asked again in a row after a timeout or a pass that gave up (at most
    /// `DIAG_RETRIES` per stage).
    retries: HashMap<Stage, u8>,
    /// The viewport the last passes read (the viewport-only tier asks again when it moves).
    read_viewport: Option<Range<usize>>,
    /// Watches the bound connection's catalog: a new generation asks the diagnostics again
    /// (UI-EDIT-15 step 5).
    watch: Option<Task<()>>,
    // ## m5-t36-fr2
    /// The catalog generation the newest diagnostics request was sent at (the watcher asks
    /// again only for a newer one, 6).
    asked_generation: u64,
    /// In sema's viewport-only tier: asks the diagnostics again when the viewport moves, from a
    /// task that lands them with the listener (7).
    viewport_watch: Option<Task<()>>,
    /// What the host was told of the file (sent again when the host lost it, 1).
    opened: Option<Opened>,
    // ## m5-t36-fr3
    /// The editor version the file was last opened again for (at most once per version).
    reopened_at: Option<u64>,
    /// `statements()` was called since the viewport watch last looked.
    viewport_touched: bool,
    /// The parked viewport watch's wake (it parks after 2 s without `statements()`).
    viewport_wake: Option<futures::channel::oneshot::Sender<()>>,
    // ## m5-t41-fr1 (I2)
    /// Told (deferred, never inside a call) when what `status()` answers may have changed: a
    /// configuration change (mode, origin defaults, tier, binding), the catalog loading,
    /// publishing or failing, a diagnostics pass finding the file large or not.
    on_status: Option<InvalidateFn>,
    // ## m5-t40-lint-config
    /// The lint configuration the document's file is analysed with (settings, the project
    /// file, the session's facts; `set_lint_config`). `None`: `sql_lint`'s defaults.
    lint: Option<Arc<sql_lint::LintConfig>>,
    // ## m5-t40-format
    /// The one-click fixes offered at the document's current version (`fix_ids`): id → the
    /// version and what the fix needs. Entries of another version are refused (`Stale`).
    fixes: HashMap<FixId, (u64, crate::format::FixAsk)>,
}

// ## m5-t36-fr2 (1)
/// What `Open` told the host, kept to tell it again.
#[derive(Clone)]
struct Opened {
    ctx: DialectCtx,
    flavor: ClientFlavor,
    config: FileConfig,
}

/// A bound connection.
struct Bound {
    conn: ConnId,
    profile: Arc<str>,
    state: Arc<ConnState>,
    live: bool,
}

/// What a request is for (one in flight per kind per document, UI-EDIT-15 step 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ReqKind {
    Completion,
    Hover,
    Diagnostics(Stage),
    // ## m5-t40-format
    Format,
    Fix,
    // ## m5-t40-fr1 (m10): a keyword-case request never cancels a reformat's (nor the reverse).
    KeywordCase,
}

/// A request in flight: cancelling the ticket stops its read; dropping the task drops its
/// reply.
struct InFlight {
    id: RequestId,
    ticket: Arc<Ticket>,
    _poll: Task<()>,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.ticket.cancel();
    }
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
            // ## m5-t36
            lang: RefCell::new(Lang::default()),
            // ## m5-t39
            pg: crate::diagnostics::PgShared::new(),
            refine_landed: Cell::new(false),
            refine_log: RefCell::new(VecDeque::new()),
        }
    }

    // ## m5-t36
    /// The oldest version whose changes must stay known: the analysis', the syntax's and the
    /// stored diagnostics' (each is mapped through the changes after it).
    fn floor(&self, newest: u64) -> u64 {
        let mut floor = newest;
        if let Some(a) = self.latest.borrow().as_ref() {
            floor = floor.min(a.version);
        }
        if let Some(s) = self.syntax.borrow().as_ref() {
            floor = floor.min(s.version);
        }
        for (v, _) in self.lang.borrow().diags.values() {
            floor = floor.min(*v);
        }
        floor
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
        // ## m5-t39: a refinement changes the statements (the cache goes) and the hints (the
        // diagnostics listener is told).
        let refined = slot.as_ref().map(|o| o.refined.clone()) != Some(s.refined.clone());
        if refined {
            *self.statements.borrow_mut() = None;
            self.refine_landed.set(true);
            // ## m5-t39-fr1 (I4)
            if let Some(r) = &s.refined {
                let mut log = self.refine_log.borrow_mut();
                if log.len() >= 64 {
                    log.pop_front();
                }
                log.push_back(r.version);
            }
        }
        let changed = refined
            || slot.as_ref().is_none_or(|old| {
                (old.version, old.generation) != (s.version, s.generation)
                    || !Arc::ptr_eq(&old.l2.folds, &s.l2.folds)
                    || visible_l2_differs(&old.l2, &s.l2, self.viewport.borrow().as_ref())
            });
        let version = s.version;
        // The one it replaces is dropped here; its trees go to the pool (`DropOnPool`).
        *slot = Some(s);
        drop(slot);
        // ## m5-t24: the changes since the older of the analysis and the syntax stay known.
        // ## m5-t36: and since the stored diagnostics.
        let floor = self.floor(version);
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
        // ## m5-t39: libpg_query's jobs asked at an older version are stale now.
        self.pg.set_version(version);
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
        // syntax's folds are mapped through them). ## m5-t36: and the stored diagnostics'.
        let version = a.version;
        *self.latest.borrow_mut() = Some(a);
        let floor = self.floor(version);
        self.pending.borrow_mut().retain(|(v, _)| *v > floor);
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
    // ## m5-t36 (replaces `## m5-t18`'s `green` and `## m5-t18-fr1`/`## m5-ci-7`'s `pool`, the
    // process-wide `shared_pool()`): the app's analysis host, handed over
    // ([`SqlLanguageService::with_host`]) or, for a service made with `new`, the process's
    // ([`AnalysisHost::shared`], taken at the first `open`). Its parse pool runs every
    // document's worker passes and every reader; its green cache is the one the workers and
    // salsa share (R-M5-5).
    host: std::cell::OnceCell<Arc<AnalysisHost>>,
    /// The `sql-ide` entries the readers call (tests swap them).
    readers: Cell<Readers>,
    /// The last request id given out (ids start at 1).
    requests: Cell<u64>,
    /// Where accepted completions are counted (R-M5-15; `NoUsage` until the app hands its).
    usage: RefCell<Rc<dyn UsageSink>>,
    /// The resolve mode a document starts in by its origin (`editor.resolve_mode`, D-055).
    resolve_defaults: Cell<ResolveModeSettings>,
    /// What completion reads of the settings.
    completion: RefCell<CompletionConfig>,
    // ## m5-t39
    /// Renders hover answers into the editor's card (the app's Fluent); `None`: hovers are
    /// declined.
    presenter: RefCell<Option<Rc<dyn crate::diagnostics::Presenter>>>,
    /// The editor items' boundary refinement runs (`set_refinement`).
    refine_on: Arc<std::sync::atomic::AtomicBool>,
    // ## m5-t40-format
    /// The `[format]` settings the reformat commands use (`format_preview::format_options`).
    format: Cell<FormatSettings>,
    /// The last fix id given out (ids start at 1).
    fix_ids: Cell<u64>,
    /// Test hook: fix verification finds the PG oracle unavailable.
    fix_oracle_down: Arc<std::sync::atomic::AtomicBool>,
    // ## m5-t40-fr2
    /// How many `normalize_keywords` calls this service's jobs made (a test reads it).
    normalize_calls: Arc<AtomicUsize>,
    // ## m5-t38-completion
    /// The service's own `Rc` (set by its constructors), for replies that outlive a call.
    this: RefCell<Weak<SqlLanguageService>>,
}

// ## m5-t36
/// How often a request's poller looks for its outcome (fake time in tests). Nothing on the
/// pool wakes a GPUI task (ADR 0010 `m5-t18-fr1` I1), so the reply lands at most this late.
pub(crate) const READ_POLL: std::time::Duration = std::time::Duration::from_millis(2);
/// UI-EDIT-15 step 6: completion gives up after 2 s ("No suggestions (timed out)").
pub(crate) const COMPLETION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// UI-EDIT-15 step 6: every other request is dropped silently after 5 s.
pub(crate) const OTHER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// UI-EDIT-15 step 3: semantic diagnostics wait 150 ms after the last edit.
pub(crate) const SEMANTIC_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);
// ## m5-t36-fr1 (I1)
/// How often a diagnostics pass that timed out or gave up is asked again in a row (its stored
/// diagnostics stay meanwhile).
pub(crate) const DIAG_RETRIES: u8 = 3;
// ## m5-t36-fr2 (7)
/// How often the viewport-only tier looks whether the viewport moved.
pub(crate) const VIEWPORT_POLL: std::time::Duration = std::time::Duration::from_millis(50);
// ## m5-t36-fr3 (minor 4)
/// The viewport watch parks after this long without `statements()`.
pub(crate) const VIEWPORT_IDLE: std::time::Duration = std::time::Duration::from_secs(2);

// ## m5-t36
/// A completion answer of the analysis host (`sql-ide`'s list, offsets in `version`'s text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionAnswer {
    pub version: u64,
    pub list: CompletionList,
    /// No answer within 2 s (UI-EDIT-15 step 6): the list is empty.
    pub timed_out: bool,
}

/// A hover answer of the analysis host (offsets in `version`'s text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverAnswer {
    pub version: u64,
    pub info: HoverInfo,
}

/// The reply to [`SqlLanguageService::complete`] (at most once, on the UI thread, from a
/// later task).
pub type CompletionAnswerReply = Box<dyn FnOnce(CompletionAnswer, &mut App)>;
/// The reply to [`SqlLanguageService::hover_info`].
pub type HoverAnswerReply = Box<dyn FnOnce(HoverAnswer, &mut App)>;

/// A connection a document resolves against.
#[derive(Debug, Clone)]
pub struct ConnectionBinding {
    /// The connection profile, as the app names it (the usage counts' key, R-M5-15).
    pub profile: Arc<str>,
    pub source: CatalogSource,
    /// The session's pinned state (search path, current database); `None`: unknown.
    pub session: Option<PinnedSession>,
}

impl Default for SqlLanguageService {
    fn default() -> Self {
        SqlLanguageService {
            docs: RefCell::default(),
            closed: RefCell::default(),
            analyses: Arc::default(),
            faults: Arc::default(),
            fast_faults: Faults::default(),
            fast_budget: Cell::default(),
            origins: RefCell::default(),
            parsing: Arc::default(),
            host: std::cell::OnceCell::new(),
            readers: Cell::new(Readers::default()),
            requests: Cell::new(0),
            usage: RefCell::new(Rc::new(NoUsage)),
            resolve_defaults: Cell::new(ResolveModeSettings::default()),
            completion: RefCell::new(CompletionConfig::default()),
            // ## m5-t39
            presenter: RefCell::new(None),
            refine_on: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            // ## m5-t40-format
            format: Cell::new(FormatSettings::default()),
            fix_ids: Cell::new(0),
            fix_oracle_down: Arc::default(),
            normalize_calls: Arc::default(),
            this: RefCell::new(Weak::new()),
        }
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
        // ## m5-t38-completion: it knows its own `Rc`.
        let s = Rc::new(SqlLanguageService::default());
        *s.this.borrow_mut() = Rc::downgrade(&s);
        s
    }

    // ## m5-t36
    /// A service over `host` (the app hands every service its one host, ADR 0010 `## m5-t36`).
    pub fn with_host(host: Arc<AnalysisHost>) -> Rc<Self> {
        let s = SqlLanguageService::default();
        let _ = s.host.set(host);
        // ## m5-t38-completion
        let s = Rc::new(s);
        *s.this.borrow_mut() = Rc::downgrade(&s);
        s
    }

    // ## m5-t38-completion
    fn self_weak(&self) -> Weak<SqlLanguageService> {
        self.this.borrow().clone()
    }

    /// The analysis host (the process's, at the first use, when none was handed over).
    pub fn host(&self) -> &Arc<AnalysisHost> {
        self.host.get_or_init(AnalysisHost::shared)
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
    ///
    /// ## m5-t41-fr2: `cx` (named exception): a changed origin may change the mode `status()`
    /// answers (a console saved into a library), so the status listener is told.
    pub fn set_origin(&self, doc: DocId, origin: crate::DocOrigin, cx: &mut App) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        // ## m5-t36: the origin chooses the resolve mode (D-055); an open document's host file
        // is reconfigured (its diagnostics follow on the next edit or refresh).
        let changed = self.origins.borrow_mut().insert(doc, origin.clone()) != Some(origin);
        let sh = self.docs.borrow().get(&doc).map(|e| e.shared.clone());
        if changed && let Some(sh) = sh {
            self.send_config(doc, &sh);
            // ## m5-t41-fr2
            status_changed(&sh, cx);
        }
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
        // ## m5-t36: the host's file reads under the new context; its diagnostics are asked
        // again at once (a context change, UI-EDIT-15 step 5).
        let file = e.shared.lang.borrow().file;
        if let (Some(file), Some(host)) = (file, self.host.get()) {
            if let Some(o) = e.shared.lang.borrow_mut().opened.as_mut() {
                o.ctx = ctx;
                o.flavor = flavor;
            }
            host.send(Cmd::Dialect { file, ctx, flavor });
            let sh = e.shared.clone();
            drop(docs);
            self.diagnose(doc, &sh, true, cx);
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
    pub fn parse_pool(&self) -> Option<Arc<sql_parser::pool::ParsePool>> {
        // ## m5-t36: the host's pool.
        self.host.get().map(|h| h.pool().clone())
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

// ## m5-t36: the analysis host's side of the service (UI-EDIT-15).
impl SqlLanguageService {
    fn next_id(&self) -> RequestId {
        let n = self.requests.get() + 1;
        self.requests.set(n);
        RequestId::new(n)
    }

    fn shared_of(&self, doc: DocId) -> Option<Rc<DocShared>> {
        self.docs.borrow().get(&doc).map(|e| e.shared.clone())
    }

    /// The resolve mode `doc` reads in: the one chosen for it, else its origin's default
    /// (D-055: a console Playground, a library file Script, per `editor.resolve_mode`).
    pub fn resolve_mode(&self, doc: DocId) -> ResolveMode {
        match self.shared_of(doc) {
            Some(sh) => self.mode_of(doc, &sh),
            None => self.default_mode(doc),
        }
    }

    fn default_mode(&self, doc: DocId) -> ResolveMode {
        let d = self.resolve_defaults.get();
        let setting = match self.origins.borrow().get(&doc) {
            Some(crate::DocOrigin::LibraryFile { .. }) => d.file,
            Some(crate::DocOrigin::Console) | None => d.console,
        };
        match setting {
            ResolveModeSetting::Playground => ResolveMode::Playground,
            ResolveModeSetting::Script => ResolveMode::Script,
        }
    }

    fn mode_of(&self, doc: DocId, sh: &DocShared) -> ResolveMode {
        let chosen = sh.lang.borrow().mode;
        chosen.unwrap_or_else(|| self.default_mode(doc))
    }

    /// The modes new documents start in (`editor.resolve_mode`, D-055); open documents
    /// without a chosen mode follow.
    pub fn set_resolve_defaults(&self, defaults: ResolveModeSettings, cx: &mut App) {
        if self.resolve_defaults.replace(defaults) == defaults {
            return;
        }
        let open: Vec<(DocId, Rc<DocShared>)> = self
            .docs
            .borrow()
            .iter()
            .map(|(d, e)| (*d, e.shared.clone()))
            .collect();
        for (doc, sh) in open {
            self.reconfigure(doc, &sh, cx);
        }
    }

    /// Chooses `doc`'s resolve mode (the status-bar toggle, Task 41); `None`: by its origin.
    pub fn set_resolve_mode(&self, doc: DocId, mode: Option<ResolveMode>, cx: &mut App) {
        let Some(sh) = self.shared_of(doc) else {
            return;
        };
        let old = std::mem::replace(&mut sh.lang.borrow_mut().mode, mode);
        if old != mode {
            self.reconfigure(doc, &sh, cx);
        }
    }

    /// What completion reads of the settings (`[completion]`).
    pub fn set_completion_config(&self, config: CompletionConfig) {
        *self.completion.borrow_mut() = config;
    }

    // ## m5-t38-fr1 (test hook)
    /// What completion reads of the settings now.
    #[doc(hidden)]
    pub fn completion_settings(&self) -> CompletionConfig {
        self.completion.borrow().clone()
    }

    fn send_config(&self, doc: DocId, sh: &DocShared) {
        let file = sh.lang.borrow().file;
        if let (Some(file), Some(host)) = (file, self.host.get()) {
            let config = config_of(sh, self.mode_of(doc, sh));
            if let Some(o) = sh.lang.borrow_mut().opened.as_mut() {
                o.config = config.clone();
            }
            host.send(Cmd::Config { file, config });
        }
    }

    /// A configuration change: the host's file is reconfigured and its diagnostics asked again
    /// at once (UI-EDIT-15 step 5).
    fn reconfigure(&self, doc: DocId, sh: &Rc<DocShared>, cx: &mut App) {
        self.send_config(doc, sh);
        self.diagnose(doc, sh, true, cx);
        // ## m5-t41-fr1 (I2): the mode, the tier or the binding may show differently.
        status_changed(sh, cx);
    }

    // ## m5-t41-fr1 (I2)
    /// Calls `listener` (deferred, never inside a call) whenever what [`LanguageService::status`]
    /// answers for `doc` may have changed (the status bar's language parts follow it). One
    /// listener per document; a later call replaces it.
    pub fn on_status(&self, doc: DocId, listener: InvalidateFn) {
        if let Some(sh) = self.shared_of(doc) {
            sh.lang.borrow_mut().on_status = Some(listener);
        }
    }

    /// Binds `doc` to a connection (`None`: no connection, every catalog name `Unknown`): its
    /// catalog through the bridge, its session, its profile for usage counts. The document's
    /// diagnostics are asked again at once (a connection switch, UI-EDIT-15 case 4). May be
    /// called before `open`; ignored for a closed document.
    pub fn set_connection(&self, doc: DocId, binding: Option<ConnectionBinding>, cx: &mut App) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        let sh = {
            let mut docs = self.docs.borrow_mut();
            docs.entry(doc).or_insert_with(DocEntry::new).shared.clone()
        };
        let host = self.host().clone();
        let old = {
            let mut lang = sh.lang.borrow_mut();
            // ## m5-t36-fr3: generations are per catalog; a new binding starts from none.
            lang.asked_generation = 0;
            lang.binding.take()
        };
        if let Some(b) = old {
            host.unbind(b.conn);
        }
        if let Some(b) = binding {
            let conn = host.conn_id();
            let state = Arc::new(ConnState::default());
            let live = matches!(b.source, CatalogSource::Live { .. });
            host.send(Cmd::Bind {
                conn,
                source: b.source,
                state: state.clone(),
            });
            if let Some(session) = b.session {
                host.send(Cmd::Session { conn, session });
            }
            // ## m5-t36-fr1 (minor, UI-EDIT-15 step 5): a new catalog generation the bridge
            // wrote asks the diagnostics again (polled: nothing on the host wakes a GPUI task).
            let weak = Rc::downgrade(&sh);
            let readers = self.readers.get();
            let watched = state.clone();
            let watch_host = host.clone();
            let ex = cx.background_executor().clone();
            // ## m5-t36-fr2 (6): only a generation newer than the one the newest request was
            // sent at asks again (binding writes the first one; the bind's own request reads it).
            let watch = cx.spawn(async move |cx| {
                // ## m5-t41-fr1 (I2): the freshness `status()` answers, as last told.
                let mut told = freshness_key(&watched, live);
                loop {
                    ex.timer(crate::host::BRIDGE_POLL).await;
                    let now = watched.generation.load(Ordering::Relaxed);
                    let Some(sh) = weak.upgrade() else {
                        return;
                    };
                    // ## m5-t41-fr1 (I2): loading, read or failed changed: the status bar
                    // follows without waiting for an editor event.
                    let key = freshness_key(&watched, live);
                    if key != told {
                        told = key;
                        cx.update(|cx| status_changed(&sh, cx));
                    }
                    // ## m5-t38-fr1 (M3): a closed subscription ends the watch and tells the
                    // app (deferred: the listener binds again, which replaces this task).
                    if watched.closed.load(Ordering::Relaxed) {
                        let listener = sh.lang.borrow().on_catalog_failed.clone();
                        if let Some(l) = listener {
                            cx.update(|cx| cx.defer(move |cx| l(cx)));
                        }
                        return;
                    }
                    let asked = sh.lang.borrow().asked_generation;
                    if now <= asked || watched.writes.load(Ordering::Relaxed) <= 1 {
                        continue;
                    }
                    cx.update(|cx| {
                        request_diagnostics(&sh, &watch_host, readers, Stage::Parse, false, cx);
                        request_diagnostics(&sh, &watch_host, readers, Stage::Semantic, false, cx);
                    });
                }
            });
            let mut lang = sh.lang.borrow_mut();
            lang.binding = Some(Bound {
                conn,
                profile: b.profile,
                state,
                live,
            });
            lang.watch = Some(watch);
        } else {
            let old = sh.lang.borrow_mut().watch.take();
            drop(old);
        }
        self.reconfigure(doc, &sh, cx);
    }

    // ## m5-t38-fr1 (M3)
    /// Calls `listener` (from a later task) when `doc`'s bound catalog subscription closes
    /// (`CatalogFreshness::Failed`): the app binds again.
    pub fn on_catalog_failed(&self, doc: DocId, listener: InvalidateFn) {
        if let Some(sh) = self.shared_of(doc) {
            sh.lang.borrow_mut().on_catalog_failed = Some(listener);
        }
    }

    /// Test hook: marks `doc`'s bound catalog subscription closed, as the bridge does when the
    /// catalog goes (feature `test-support`).
    #[doc(hidden)]
    pub fn close_catalog_for_test(&self, doc: DocId) {
        if let Some(sh) = self.shared_of(doc)
            && let Some(b) = sh.lang.borrow().binding.as_ref()
        {
            b.state.closed.store(true, Ordering::Relaxed);
        }
    }

    /// The bound connection's session changed (a `SET search_path`, a `USE`).
    pub fn set_session(&self, doc: DocId, session: PinnedSession, cx: &mut App) {
        let Some(sh) = self.shared_of(doc) else {
            return;
        };
        let conn = sh.lang.borrow().binding.as_ref().map(|b| b.conn);
        if let (Some(conn), Some(host)) = (conn, self.host.get()) {
            host.send(Cmd::Session { conn, session });
            self.diagnose(doc, &sh, true, cx);
        }
    }

    /// The app saw a catalog change for `doc`'s connection (or wants its results again): the
    /// host drains its bridges first, then the diagnostics are asked again at once.
    pub fn refresh(&self, doc: DocId, cx: &mut App) {
        let Some(sh) = self.shared_of(doc) else {
            return;
        };
        if let Some(host) = self.host.get() {
            host.send(Cmd::Poll);
        }
        self.diagnose(doc, &sh, true, cx);
    }

    /// Asks the diagnostics of `doc` again: the parse stage at once, the semantic stage after
    /// 150 ms of no edit (at once with `now`). A newer pass of a stage cancels the older.
    fn diagnose(&self, doc: DocId, sh: &Rc<DocShared>, now: bool, cx: &mut App) {
        let _ = doc;
        let Some(host) = self.host.get().cloned() else {
            return;
        };
        if sh.lang.borrow().file.is_none() {
            return;
        }
        let readers = self.readers.get();
        request_diagnostics(sh, &host, readers, Stage::Parse, false, cx);
        if now {
            sh.lang.borrow_mut().semantic_timer = None;
            request_diagnostics(sh, &host, readers, Stage::Semantic, false, cx);
            return;
        }
        let timer = cx.background_executor().timer(SEMANTIC_DEBOUNCE);
        let weak = Rc::downgrade(sh);
        let task = cx.spawn(async move |cx| {
            timer.await;
            let Some(sh) = weak.upgrade() else {
                return;
            };
            cx.update(|cx| request_diagnostics(&sh, &host, readers, Stage::Semantic, false, cx));
        });
        // The older timer is dropped (cancelled) here, after the borrow.
        let old = sh.lang.borrow_mut().semantic_timer.replace(task);
        drop(old);
    }

    /// The diagnostics of `doc` that touch `range`, as of the editor's `version`: each stage's
    /// newest, mapped through the edits since it was computed (an item whose text was edited
    /// inside is dropped, UI-EDIT-15 case 2; a mapped item offers no fix until it is computed
    /// again). Document offsets; `(code, args)` only.
    pub fn analysis_diagnostics(&self, doc: DocId, version: u64, range: Range<usize>) -> Vec<Diag> {
        let Some(sh) = self.shared_of(doc) else {
            return Vec::new();
        };
        if version != sh.editor_version.get() {
            return Vec::new();
        }
        let all = sh.mapped_diagnostics(version);
        all.iter()
            .filter(|d| {
                usize::from(d.range.start()) <= range.end
                    && range.start <= usize::from(d.range.end())
            })
            .cloned()
            .collect()
    }

    /// Calls `listener` (from a later task, never inside a call) whenever diagnostics of `doc`
    /// land. The editor's own notifier is never called for them (the band is not asked).
    pub fn on_diagnostics(&self, doc: DocId, listener: InvalidateFn) {
        if let Some(sh) = self.shared_of(doc) {
            sh.lang.borrow_mut().on_diagnostics = Some(listener);
        }
    }

    // ## m5-t39
    /// Turns the editor items' boundary refinement (SPLIT-03 steps 4-5) on or off for the
    /// versions analysed from now on (on by default; the app tests compare Run's answers
    /// with and without it).
    #[doc(hidden)]
    pub fn set_refinement(&self, on: bool) {
        self.refine_on.store(on, Ordering::Relaxed);
    }

    // ## m5-t39
    /// Renders hover answers for the editor's card (the app's Fluent). Until one is set the
    /// trait's `hover` declines (fail closed).
    pub fn set_presenter(&self, presenter: Rc<dyn crate::diagnostics::Presenter>) {
        *self.presenter.borrow_mut() = Some(presenter);
    }

    // ## m5-t39
    /// The diagnostics of `doc` at the editor's `version` over the whole text (both stages,
    /// mapped), `(code, args)` only: what the app renders and pushes into the editor.
    pub fn all_diagnostics(&self, doc: DocId, version: u64) -> Arc<[Diag]> {
        let Some(sh) = self.shared_of(doc) else {
            return Arc::from([]);
        };
        if version != sh.editor_version.get() {
            return Arc::from([]);
        }
        sh.mapped_diagnostics(version)
    }

    /// The confirmed statement boundaries of `doc`'s boundary refinement at the editor's
    /// `version` (each the start word of a statement that follows one missing its `;`): the
    /// `MissingSemicolonSuspected` hints (SPLIT-03, Task 46's wiring). Empty until the version's
    /// refinement landed.
    pub fn refinement_hints(&self, doc: DocId, version: u64) -> Vec<Range<usize>> {
        let Some(sh) = self.shared_of(doc) else {
            return Vec::new();
        };
        if version != sh.editor_version.get() {
            return Vec::new();
        }
        sh.syntax()
            .and_then(|s| s.refined.clone())
            .filter(|f| f.version == version && f.generation == sh.generation())
            .map(|f| f.confirmed.clone())
            .unwrap_or_default()
    }

    /// Every statement span of `doc` at the editor's `version` (the problems panel's groups),
    /// without telling the worker a viewport (`statements` does).
    pub fn all_statements(&self, doc: DocId, version: u64) -> Vec<StatementSpan> {
        match self.shared_of(doc) {
            Some(sh) => {
                // The editor's text length (a range past it would not map back through an
                // edit that shortened the text).
                let len = sh
                    .lang
                    .borrow()
                    .buffer
                    .as_ref()
                    .map_or(0, |b| b.len_bytes());
                statements::uncached(&sh, version, 0..len.max(1))
            }
            None => Vec::new(),
        }
    }

    // ## m5-t39-fr1 (I4, test hook)
    /// The versions of `doc`'s boundary refinements that landed, in order (the last 64).
    #[doc(hidden)]
    pub fn refinements_landed(&self, doc: DocId) -> Vec<u64> {
        self.shared_of(doc)
            .map(|sh| sh.refine_log.borrow().iter().copied().collect())
            .unwrap_or_default()
    }

    /// The SQL context `doc` is read under (`None` before the console's context is set).
    pub fn dialect_of(&self, doc: DocId) -> Option<DialectCtx> {
        let sh = self.shared_of(doc)?;
        let lang = sh.lang.borrow();
        lang.opened.as_ref().map(|o| o.ctx)
    }

    /// Asks the completions at `offset` of `doc` at the editor's `version` (immediate lane; a
    /// newer completion request of the document cancels this one). `reply` is called at most
    /// once, from a later task: with the list (at the editor's version, or mapped to it when
    /// only identifier characters were typed at its end since, UI-EDIT-16 step 6), with an
    /// empty list after a contained panic, or empty and `timed_out` after 2 s. An answer for an
    /// older version after any other edit is dropped (the editor asks again). Declined
    /// (`RequestId::NONE`) for a document that is not open or a version that is not the
    /// editor's.
    pub fn complete(
        &self,
        doc: DocId,
        version: u64,
        offset: usize,
        trigger: Trigger,
        reply: CompletionAnswerReply,
        cx: &mut App,
    ) -> RequestId {
        let Some((sh, host, file)) = self.readable(doc, version) else {
            return RequestId::NONE;
        };
        let id = self.next_id();
        let readers = self.readers.get();
        let mut cfg = self.completion.borrow().clone();
        // ## m5-t38-completion: the profile's accepted items rank this request (R-M5-15; the
        // app's sink answers a cached list, never blocking, and none while ranking or history
        // is off).
        cfg.usage =
            crate::completion::usage_stats(&self.usage_top(doc, crate::completion::USAGE_TOP));
        let at = TextSize::from(u32::try_from(offset).unwrap_or(u32::MAX));
        let slot = Slot::new();
        let ticket = Arc::new(Ticket::default());
        host.send(Cmd::Read(Box::new(PointRead {
            file,
            version,
            entry: "completions",
            read: Box::new(move |a, f| (readers.completion)(a, f, at, trigger, &cfg)),
            slot: slot.clone(),
            ticket: ticket.clone(),
            stats: host.stats.clone(),
            tries: 0,
        })));
        let weak = Rc::downgrade(&sh);
        let ex = cx.background_executor().clone();
        let t = ticket.clone();
        let reopen_host = host.clone();
        let poll = cx.spawn(async move |cx| {
            let wait = move |d| ex.timer(d);
            let answer = match wait_outcome(&slot, COMPLETION_TIMEOUT, &wait).await {
                None => {
                    t.cancel();
                    Some(CompletionAnswer {
                        version,
                        list: empty_list(at),
                        timed_out: true,
                    })
                }
                Some(Outcome::Ready { version: v, value }) => {
                    let Some(sh) = weak.upgrade() else {
                        return;
                    };
                    accept_completion(&sh, v, value)
                }
                Some(Outcome::Empty) => Some(CompletionAnswer {
                    version,
                    list: empty_list(at),
                    timed_out: false,
                }),
                // ## m5-t36-fr2 (5): an explicit invoke gets the timeout's answer ("No suggestions
                // (timed out)"); typing stays silent (the next keystroke asks again).
                Some(o @ (Outcome::GaveUp | Outcome::NotOpen | Outcome::OpenFailed(_))) => {
                    if let Some(sh) = weak.upgrade() {
                        match o {
                            Outcome::NotOpen => {
                                let _ = reopen_for(&sh, &reopen_host, None);
                            }
                            Outcome::OpenFailed(v) => {
                                let _ = reopen_for(&sh, &reopen_host, Some(v));
                            }
                            _ => {}
                        }
                    }
                    (trigger == Trigger::Invoked).then(|| CompletionAnswer {
                        version,
                        list: empty_list(at),
                        timed_out: true,
                    })
                }
                Some(Outcome::Stale) => None,
            };
            if let Some(answer) = answer {
                cx.update(|cx| reply(answer, cx));
            }
        });
        let old = sh.lang.borrow_mut().inflight.insert(
            ReqKind::Completion,
            InFlight {
                id,
                ticket,
                _poll: poll,
            },
        );
        drop(old);
        id
    }

    /// Asks what the text at `offset` of `doc` is (immediate lane; a newer hover request
    /// cancels this one). `reply` is called at most once, from a later task, with the answer
    /// (mapped to the editor's version when the edits since did not touch its range); never
    /// after a panic, a drop or 5 s.
    pub fn hover_info(
        &self,
        doc: DocId,
        version: u64,
        offset: usize,
        reply: HoverAnswerReply,
        cx: &mut App,
    ) -> RequestId {
        let Some((sh, host, file)) = self.readable(doc, version) else {
            return RequestId::NONE;
        };
        let id = self.next_id();
        let readers = self.readers.get();
        let at = TextSize::from(u32::try_from(offset).unwrap_or(u32::MAX));
        let slot = Slot::new();
        let ticket = Arc::new(Ticket::default());
        // ## m5-t39
        let pg = sh.pg.clone();
        host.send(Cmd::Read(Box::new(PointRead {
            file,
            version,
            entry: "hover",
            // ## m5-t39: the card's problems with the document's libpg_query verdicts
            // (`hover_with`, ADR 0010 `## m5-t35-fr1` I4).
            read: Box::new(move |a, f| {
                let oracle = pg.cached_at(version);
                (readers.hover)(a, f, at, Some(&oracle))
            }),
            slot: slot.clone(),
            ticket: ticket.clone(),
            stats: host.stats.clone(),
            tries: 0,
        })));
        let weak = Rc::downgrade(&sh);
        let ex = cx.background_executor().clone();
        let t = ticket.clone();
        let reopen_host = host.clone();
        let poll = cx.spawn(async move |cx| {
            let wait = move |d| ex.timer(d);
            let Some(outcome) = wait_outcome(&slot, OTHER_TIMEOUT, &wait).await else {
                t.cancel();
                return;
            };
            if let Some(sh) = weak.upgrade() {
                // ## m5-t36-fr2 (1), fr3 (minor 1)
                match outcome {
                    Outcome::NotOpen => {
                        let _ = reopen_for(&sh, &reopen_host, None);
                    }
                    Outcome::OpenFailed(v) => {
                        let _ = reopen_for(&sh, &reopen_host, Some(v));
                    }
                    _ => {}
                }
            }
            let Outcome::Ready {
                version: v,
                value: Some(info),
            } = outcome
            else {
                return;
            };
            let Some(sh) = weak.upgrade() else {
                return;
            };
            let answer = accept_hover(&sh, v, info);
            drop(sh);
            if let Some(answer) = answer {
                cx.update(|cx| reply(answer, cx));
            }
        });
        let old = sh.lang.borrow_mut().inflight.insert(
            ReqKind::Hover,
            InFlight {
                id,
                ticket,
                _poll: poll,
            },
        );
        drop(old);
        id
    }

    /// The document, its host and its file when a read at `version` can be asked.
    fn readable(
        &self,
        doc: DocId,
        version: u64,
    ) -> Option<(Rc<DocShared>, Arc<AnalysisHost>, FileId)> {
        if self.closed.borrow().contains(&doc) {
            return None;
        }
        let sh = self.shared_of(doc)?;
        if version != sh.editor_version.get() {
            return None;
        }
        let file = sh.lang.borrow().file?;
        let host = self.host.get()?.clone();
        Some((sh, host, file))
    }

    // ## m5-t36: usage (R-M5-15). The app's sink owns "nothing when history is disabled or the
    // console is private" (D-061).
    /// Where accepted completions are counted (the app's history-backed sink).
    pub fn set_usage_sink(&self, sink: Rc<dyn UsageSink>) {
        *self.usage.borrow_mut() = sink;
    }

    /// Whether accepted completions of `doc` may be counted: the app turns it on for a
    /// document whose history is on and that is not a private console (R-M5-15, D-061), and
    /// off again when either changes. Off until told (fail closed): the sink only sees a
    /// profile, so the per-console rule is kept here, where the document is known.
    pub fn set_usage_recording(&self, doc: DocId, on: bool) {
        if let Some(sh) = self.shared_of(doc) {
            sh.lang.borrow_mut().record_usage = on;
        }
    }

    /// Counts an accepted completion item of `doc` under its connection's profile (nothing
    /// without a bound connection, or while recording is off for it).
    pub fn record_accepted(&self, doc: DocId, kind: hacivat_ui_editor::ItemKind, name: &str) {
        let Some(sh) = self.shared_of(doc) else {
            return;
        };
        let profile = {
            let lang = sh.lang.borrow();
            lang.binding
                .as_ref()
                .filter(|_| lang.record_usage)
                .map(|b| b.profile.clone())
        };
        if let Some(profile) = profile {
            let sink = self.usage.borrow().clone();
            sink.record(UsageEntry {
                profile,
                kind,
                name: Arc::from(name),
            });
        }
    }

    // ## m5-t38-completion
    /// Whether `doc` is bound to a catalog whose subscription still runs: an incomplete answer
    /// then waits for names to load.
    fn loads_names(&self, doc: DocId) -> bool {
        self.shared_of(doc).is_some_and(|sh| {
            sh.lang
                .borrow()
                .binding
                .as_ref()
                .is_some_and(|b| !b.state.closed.load(Ordering::Relaxed))
        })
    }

    /// The best-used names of `doc`'s profile, best first (none without a bound connection).
    pub fn usage_top(&self, doc: DocId, limit: usize) -> Vec<UsageScore> {
        let Some(sh) = self.shared_of(doc) else {
            return Vec::new();
        };
        let profile = sh.lang.borrow().binding.as_ref().map(|b| b.profile.clone());
        let sink = self.usage.borrow().clone();
        profile.map_or_else(Vec::new, |p| sink.top(&p, limit))
    }

    /// Test hook: the `sql-ide` entries the readers call (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn set_readers(&self, readers: Readers) {
        self.readers.set(readers);
    }

    /// The catalog generation the host wrote for `doc`'s connection (`None`: not bound). A
    /// test hook.
    #[doc(hidden)]
    pub fn catalog_generation(&self, doc: DocId) -> Option<u64> {
        let sh = self.shared_of(doc)?;
        let lang = sh.lang.borrow();
        let b = lang.binding.as_ref()?;
        Some(b.state.generation.load(Ordering::Relaxed))
    }

    /// How many snapshots the bridge wrote for `doc`'s connection (`None`: not bound). A test
    /// hook.
    #[doc(hidden)]
    pub fn catalog_writes(&self, doc: DocId) -> Option<u64> {
        let sh = self.shared_of(doc)?;
        let lang = sh.lang.borrow();
        let b = lang.binding.as_ref()?;
        Some(b.state.writes.load(Ordering::Relaxed))
    }

    /// Test hook: whether `doc`'s viewport watch runs and whether it is parked (feature
    /// `test-support`).
    #[cfg(feature = "test-support")]
    pub fn viewport_watch(&self, doc: DocId) -> (bool, bool) {
        let Some(sh) = self.shared_of(doc) else {
            return (false, false);
        };
        let lang = sh.lang.borrow();
        (lang.viewport_watch.is_some(), lang.viewport_wake.is_some())
    }

    /// Test hook: the host's file of `doc` (feature `test-support`).
    #[cfg(feature = "test-support")]
    pub fn host_file(&self, doc: DocId) -> Option<FileId> {
        self.shared_of(doc)?.lang.borrow().file
    }
}

// ## m5-t36-fr1 (I3): a dropped service closes its documents on the host (their texts,
// memos and catalog bindings go), as `close` does.
// ## m5-t40-format, m5-t40-lint-config: format, keyword case, one-click fixes, lint settings.
/// A format or keyword-case request may take this long (a whole file on the pool) before it
/// is given up (nothing changes).
pub(crate) const FORMAT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// A fix is verified within this long (it may wait for the PG oracle's queue, R-M5-28), else
/// it is refused (never applied unverified).
pub(crate) const FIX_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Runs `f` on this pool thread, as if libpg_query's thread were unavailable while `down`
/// (the test hook [`SqlLanguageService::simulate_oracle_unavailable`]).
fn with_oracle<R>(down: &std::sync::atomic::AtomicBool, f: impl FnOnce() -> R) -> R {
    let simulate = down.load(Ordering::SeqCst);
    if simulate {
        sql_oracle_pg::stack::simulate_unavailable_on_this_thread(true);
    }
    let r = f();
    if simulate {
        sql_oracle_pg::stack::simulate_unavailable_on_this_thread(false);
    }
    r
}

/// A point read's body (`host::PointRead::read`).
type ReadFn<T> = Box<dyn Fn(&sql_sema::Analysis, FileId) -> Result<T, sql_sema::Cancelled> + Send>;

impl SqlLanguageService {
    /// The `[format]` settings the reformat commands use (the app hands them at start and on
    /// change); the options are `format_preview::format_options` of them.
    pub fn set_format_settings(&self, settings: FormatSettings) {
        self.format.set(settings);
    }

    /// The `[format]` settings in force.
    pub fn format_settings(&self) -> FormatSettings {
        self.format.get()
    }

    /// The lint configuration `doc` is analysed with (`lint_config::lint_config` of the
    /// settings, the project file and the session's facts). A change reconfigures the host's
    /// file and asks the diagnostics again at once. May be called before `open`; ignored for a
    /// closed document.
    pub fn set_lint_config(&self, doc: DocId, config: sql_lint::LintConfig, cx: &mut App) {
        if self.closed.borrow().contains(&doc) {
            return;
        }
        let sh = {
            let mut docs = self.docs.borrow_mut();
            docs.entry(doc).or_insert_with(DocEntry::new).shared.clone()
        };
        let same = sh
            .lang
            .borrow()
            .lint
            .as_deref()
            .is_some_and(|c| *c == config);
        if same {
            return;
        }
        sh.lang.borrow_mut().lint = Some(Arc::new(config));
        self.reconfigure(doc, &sh, cx);
    }

    /// The lint configuration `doc` is analysed with (`sql_lint`'s defaults until the app
    /// sets one).
    pub fn lint_config(&self, doc: DocId) -> Arc<sql_lint::LintConfig> {
        self.shared_of(doc)
            .and_then(|sh| sh.lang.borrow().lint.clone())
            .unwrap_or_default()
    }

    /// The one-click fixes `diag` offers at the editor's `version` (R-M5-12): one id for a
    /// fresh lint diagnostic of a rule with `Safe` fixes and exactly one fix
    /// (`format::offers_one_click`); none for a mapped diagnostic (it was computed for an older
    /// version: ADR 0010 `## m5-t36`, C-M5-9), an `Unsafe` or a multi-candidate fix, or any
    /// other version. The diagnostics renderer lists these in `EditorDiagnostic::fixes`, so the
    /// hover card and the problems panel show Apply fix for exactly them. The same diagnostic
    /// asked again at the same version gets the same id.
    pub fn fix_ids(&self, doc: DocId, version: u64, diag: &Diag) -> SmallVec<[FixId; 1]> {
        self.fix_ids_of(doc, version, std::slice::from_ref(diag))
            .pop()
            .unwrap_or_default()
    }

    // ## m5-t39x-fr1 (M2)
    /// [`Self::fix_ids`] of every item of `diags` at once (a push): the fresh diagnostics and
    /// the fixes already asked are hashed once, so a push of N items costs O(N) on the UI
    /// thread, not O(N²). The same diagnostic twice in `diags` gets the same id.
    pub fn fix_ids_of(
        &self,
        doc: DocId,
        version: u64,
        diags: &[Diag],
    ) -> Vec<SmallVec<[FixId; 1]>> {
        let none = || vec![SmallVec::new(); diags.len()];
        let Some(sh) = self.shared_of(doc) else {
            return none();
        };
        if version != sh.editor_version.get() {
            return none();
        }
        let mut guard = sh.lang.borrow_mut();
        let lang = &mut *guard;
        lang.fixes.retain(|_, (v, _)| *v == version);
        let sql_mode_known = lang.lint.as_ref().is_some_and(|c| c.sql_mode_known);
        let mut minted: Vec<(FixId, FixAsk)> = Vec::new();
        let out = {
            let fresh: HashSet<&Diag> = lang
                .diags
                .values()
                .filter(|(v, _)| *v == version)
                .flat_map(|(_, ds)| ds.iter())
                .collect();
            let asked: HashMap<&Diag, FixId> = lang
                .fixes
                .iter()
                .map(|(id, (_, a))| (&a.diag, *id))
                .collect();
            let mut new_ids: HashMap<&Diag, FixId> = HashMap::new();
            let buffer = lang.buffer.as_ref();
            diags
                .iter()
                .map(|diag| {
                    if !crate::format::offers_one_click(diag) || !fresh.contains(diag) {
                        return SmallVec::new();
                    }
                    if let Some(id) = asked.get(diag).or_else(|| new_ids.get(diag)) {
                        return SmallVec::from_buf([*id]);
                    }
                    let Some(buffer) = buffer else {
                        return SmallVec::new();
                    };
                    let r = usize::from(diag.range.start())..usize::from(diag.range.end());
                    if r.end > buffer.len_bytes() {
                        return SmallVec::new();
                    }
                    let expected: Arc<str> = Arc::from(buffer.slice(r).into_owned());
                    let n = self.fix_ids.get() + 1;
                    self.fix_ids.set(n);
                    let id = FixId(n);
                    new_ids.insert(diag, id);
                    minted.push((
                        id,
                        FixAsk {
                            diag: diag.clone(),
                            expected,
                            sql_mode_known,
                        },
                    ));
                    SmallVec::from_buf([id])
                })
                .collect()
        };
        for (id, ask) in minted {
            lang.fixes.insert(id, (version, ask));
        }
        out
    }

    // ## m5-t40-fr1 (I4d)
    /// The diagnostics of `doc` that touch `range` at the editor's `version`, as the editor
    /// draws them: severity and source mapped, `message` rendered by the caller (Fluent, the
    /// app's), and **`fixes` filled from [`Self::fix_ids`]** — so the hover card and the
    /// problems panel offer Apply fix for exactly the one-click fixes, and for no mapped
    /// diagnostic. ## m5-t39x: [`Self::editor_diagnostics_with`] with only the message set.
    pub fn editor_diagnostics(
        &self,
        doc: DocId,
        version: u64,
        range: Range<usize>,
        message: &dyn Fn(&Diag) -> hacivat_ui_core::gpui_surface::SharedString,
    ) -> Vec<hacivat_ui_editor::EditorDiagnostic> {
        self.editor_diagnostics_with(doc, version, range, &|d, item| item.message = message(d))
    }

    // ## m5-t39x
    /// [`Self::editor_diagnostics`] with the whole item handed to `render` (the app's
    /// [`crate::Presenter::diagnostic`]: the message, and its own severity and shown code where
    /// its wording says so). Each item is built first with the range, the mapped severity and
    /// source, the full code and the one-click fixes of [`Self::fix_ids`]. At most
    /// `MAX_DRAWN` items, the most severe first, then in text order (the editor draws no more;
    /// only those are rendered). Empty for a version that is not the editor's.
    pub fn editor_diagnostics_with(
        &self,
        doc: DocId,
        version: u64,
        range: Range<usize>,
        render: &dyn Fn(&Diag, &mut hacivat_ui_editor::EditorDiagnostic),
    ) -> Vec<hacivat_ui_editor::EditorDiagnostic> {
        use hacivat_ui_editor::{DiagSource as Src, Severity as Sev};
        let mut diags = self.analysis_diagnostics(doc, version, range);
        if diags.len() > hacivat_ui_editor::MAX_DRAWN {
            diags.sort_by_key(|d| {
                (
                    std::cmp::Reverse(d.severity),
                    d.range.start(),
                    d.range.end(),
                )
            });
            diags.truncate(hacivat_ui_editor::MAX_DRAWN);
        }
        // ## m5-t39x-fr1 (M2): the fix ids of the whole push at once.
        let fixes = self.fix_ids_of(doc, version, &diags);
        diags
            .iter()
            .zip(fixes)
            .map(|(d, fixes)| {
                let mut item = hacivat_ui_editor::EditorDiagnostic {
                    range: usize::from(d.range.start())..usize::from(d.range.end()),
                    severity: match d.severity {
                        sql_syntax::Severity::Info => Sev::Info,
                        sql_syntax::Severity::Warning => Sev::Warning,
                        sql_syntax::Severity::Error => Sev::Error,
                    },
                    source: match d.source {
                        sql_syntax::DiagSource::Parse | sql_syntax::DiagSource::PgOracle => {
                            Src::Parse
                        }
                        sql_syntax::DiagSource::Resolve => Src::Semantic,
                        sql_syntax::DiagSource::Lint => Src::Lint,
                        sql_syntax::DiagSource::Execution => Src::Execution,
                    },
                    message: hacivat_ui_core::gpui_surface::SharedString::from(d.code.to_string()),
                    code: Some(hacivat_ui_core::gpui_surface::SharedString::from(
                        d.code.to_string(),
                    )),
                    fixes,
                    stale: false,
                };
                render(d, &mut item);
                item
            })
            .collect()
    }

    // ## m5-t39x
    /// The text of `range` of `doc` as the editor last handed it (clamped; empty before
    /// `open`).
    fn editor_text(&self, doc: DocId, range: Range<usize>) -> String {
        let Some(sh) = self.shared_of(doc) else {
            return String::new();
        };
        let lang = sh.lang.borrow();
        let Some(buffer) = lang.buffer.as_ref() else {
            return String::new();
        };
        let end = range.end.min(buffer.len_bytes());
        let start = range.start.min(end);
        buffer.slice(start..end).into_owned()
    }

    // ## m5-t40-fr2
    /// Test hook: how many `normalize_keywords` calls this service's keyword-case jobs made
    /// (one per run of at most `MAX_RUN` statements).
    #[doc(hidden)]
    pub fn normalize_calls(&self) -> usize {
        self.normalize_calls.load(Ordering::Relaxed)
    }

    // ## m5-t40-fr1 (I4b)
    /// Test hook: the text fix `fix` remembers for its diagnostic's range becomes `text`, so a
    /// test reaches `fix_job`'s second line of defence (C-M5-9: the range's text in the asked
    /// version must still be the remembered one) without changing the version.
    #[cfg(feature = "test-support")]
    pub fn set_fix_expected_text(&self, doc: DocId, fix: FixId, text: &str) {
        if let Some(sh) = self.shared_of(doc)
            && let Some((_, ask)) = sh.lang.borrow_mut().fixes.get_mut(&fix)
        {
            ask.expected = Arc::from(text);
        }
    }

    /// Test hook: while on, format and fix jobs run as if libpg_query's thread could not be
    /// reached (`sql_oracle_pg::stack::simulate_unavailable_on_this_thread` on the pool job):
    /// a PostgreSQL fix must be refused, and a statement whose fingerprint cannot be checked is
    /// left as it was.
    #[doc(hidden)]
    pub fn simulate_oracle_unavailable(&self, on: bool) {
        self.fix_oracle_down.store(on, Ordering::SeqCst);
    }

    /// Sends a point read of `kind` at `version` and polls it; `land` gets its outcome (`None`
    /// after `timeout`) on the UI thread, from a later task. A newer request of the same kind
    /// cancels this one.
    #[allow(clippy::too_many_arguments)]
    fn point_job<T: Send + 'static>(
        &self,
        sh: &Rc<DocShared>,
        host: &Arc<AnalysisHost>,
        file: FileId,
        version: u64,
        kind: ReqKind,
        entry: &'static str,
        read: ReadFn<T>,
        timeout: std::time::Duration,
        land: impl FnOnce(Option<Outcome<T>>, &mut App) + 'static,
        cx: &mut App,
    ) -> RequestId {
        let id = self.next_id();
        let slot = Slot::new();
        let ticket = Arc::new(Ticket::default());
        host.send(Cmd::Read(Box::new(PointRead {
            file,
            version,
            entry,
            read,
            slot: slot.clone(),
            ticket: ticket.clone(),
            stats: host.stats.clone(),
            tries: 0,
        })));
        let weak = Rc::downgrade(sh);
        let ex = cx.background_executor().clone();
        let t = ticket.clone();
        let reopen_host = host.clone();
        let poll = cx.spawn(async move |cx| {
            let wait = move |d| ex.timer(d);
            let outcome = wait_outcome(&slot, timeout, &wait).await;
            if outcome.is_none() {
                t.cancel();
            }
            if let Some(sh) = weak.upgrade() {
                match &outcome {
                    Some(Outcome::NotOpen) => {
                        let _ = reopen_for(&sh, &reopen_host, None);
                    }
                    Some(Outcome::OpenFailed(v)) => {
                        let _ = reopen_for(&sh, &reopen_host, Some(*v));
                    }
                    _ => {}
                }
            }
            cx.update(|cx| land(outcome, cx));
        });
        let old = sh.lang.borrow_mut().inflight.insert(
            kind,
            InFlight {
                id,
                ticket,
                _poll: poll,
            },
        );
        drop(old);
        id
    }

    /// `format` and `keyword_case`'s request.
    fn format_request(
        &self,
        doc: DocId,
        version: u64,
        scope: FormatScope,
        keyword_case: bool,
        reply: FormatReply,
        cx: &mut App,
    ) -> RequestId {
        let Some((sh, host, file)) = self.readable(doc, version) else {
            return RequestId::NONE;
        };
        let opts = crate::format_preview::format_options(&self.format.get());
        let down = self.fix_oracle_down.clone();
        let calls = self.normalize_calls.clone();
        let read: ReadFn<FormatAnswer> = Box::new(move |a, f| {
            with_oracle(&down, || {
                if keyword_case {
                    // The command is "Keyword case: UPPER" (`hv-cmd-editor-keyword-case`).
                    crate::format::keyword_case_job(
                        a,
                        f,
                        &scope,
                        sql_fmt::KeywordCase::Upper,
                        &calls,
                    )
                } else {
                    crate::format::format_job(a, f, &scope, &opts, &calls)
                }
            })
        });
        let entry = if keyword_case {
            "keyword_case"
        } else {
            "format"
        };
        let kind = if keyword_case {
            ReqKind::KeywordCase
        } else {
            ReqKind::Format
        };
        self.point_job(
            &sh,
            &host,
            file,
            version,
            kind,
            entry,
            read,
            FORMAT_TIMEOUT,
            move |outcome, cx| {
                // Only an answer for the asked text lands (the editor checks the version too);
                // anything else changes nothing and is not answered.
                if let Some(Outcome::Ready { version: v, value }) = outcome
                    && v == version
                {
                    reply(
                        FormatOutcome {
                            version,
                            edits: Arc::from(value.edits),
                            formatted: value.formatted,
                            skipped: value.skipped,
                            keyword_case_only: value.keyword_case_only,
                            selected: value.selected,
                        },
                        cx,
                    );
                }
            },
            cx,
        )
    }
}

impl Drop for SqlLanguageService {
    fn drop(&mut self) {
        let Some(host) = self.host.get() else {
            return;
        };
        for (_, e) in self.docs.get_mut().drain() {
            let lang = std::mem::take(&mut *e.shared.lang.borrow_mut());
            if let Some(file) = lang.file {
                host.send(Cmd::Close { file });
            }
            if let Some(b) = &lang.binding {
                host.unbind(b.conn);
            }
        }
    }
}

// ## m5-t36
/// The host configuration of a document.
fn config_of(sh: &DocShared, mode: ResolveMode) -> FileConfig {
    let lang = sh.lang.borrow();
    let mut config = FileConfig {
        connection: lang.binding.as_ref().map(|b| b.conn),
        mode,
        reduced_tier: sh.doc_ctx.get().tier != Tier::Full,
        ..FileConfig::default()
    };
    // ## m5-t40-lint-config: the document's lint configuration (Task 36's carry).
    if let Some(lint) = &lang.lint {
        config.lint = lint.clone();
    }
    config
}

fn text_range(r: &Range<usize>) -> TextRange {
    let n = |x: usize| TextSize::from(u32::try_from(x).unwrap_or(u32::MAX));
    TextRange::new(n(r.start), n(r.end))
}

fn empty_list(at: TextSize) -> CompletionList {
    CompletionList {
        items: Vec::new(),
        replace_range: TextRange::empty(at),
        valid_for: sql_ide::ValidFor::Nothing,
        is_incomplete: false,
        // ## m5-t38-completion
        unavailable: false,
    }
}

/// Waits for a read's outcome, looking every [`READ_POLL`]; `None` after `timeout`.
async fn wait_outcome<T>(
    slot: &Slot<T>,
    timeout: std::time::Duration,
    wait: &dyn Fn(std::time::Duration) -> Task<()>,
) -> Option<Outcome<T>> {
    let mut waited = std::time::Duration::ZERO;
    loop {
        if let Some(o) = slot.take() {
            return Some(o);
        }
        if waited >= timeout {
            return None;
        }
        wait(READ_POLL).await;
        waited += READ_POLL;
    }
}

/// Starts a diagnostics pass of `stage` over `sh`'s file at the editor's version; it replaces
/// (cancels) the stage's pass in flight. Its outcome is stored when it lands.
fn request_diagnostics(
    sh: &Rc<DocShared>,
    host: &Arc<AnalysisHost>,
    readers: Readers,
    stage: Stage,
    retry: bool,
    cx: &mut App,
) {
    let Some(file) = sh.lang.borrow().file else {
        return;
    };
    {
        let mut lang = sh.lang.borrow_mut();
        // ## m5-t36-fr2 (8): an edit or a context change starts the count of re-asks again.
        if !retry {
            lang.retries.remove(&stage);
        }
        // ## m5-t36-fr2 (6): the catalog generation this request reads (at least).
        if let Some(b) = &lang.binding {
            let g = b.state.generation.load(Ordering::Relaxed);
            lang.asked_generation = lang.asked_generation.max(g);
        }
    }
    let version = sh.editor_version.get();
    let viewport = sh.viewport.borrow().as_ref().map(text_range);
    let slot = Slot::new();
    let ticket = Arc::new(Ticket::default());
    host.send(Cmd::Read(Box::new(DiagPass {
        file,
        stage,
        read: readers.diagnostics,
        // ## m5-t39
        pg: Some(sh.pg.clone()),
        viewport,
        slot: slot.clone(),
        ticket: ticket.clone(),
        stats: host.stats.clone(),
        tries: 0,
        at: None,
        next: 0,
        acc: Vec::new(),
    })));
    sh.lang.borrow_mut().read_viewport = sh.viewport.borrow().clone();
    let weak = Rc::downgrade(sh);
    let ex = cx.background_executor().clone();
    let t = ticket.clone();
    let again_host = host.clone();
    let poll = cx.spawn(async move |cx| {
        let wait = move |d| ex.timer(d);
        let outcome = wait_outcome(&slot, OTHER_TIMEOUT, &wait).await;
        let Some(sh) = weak.upgrade() else {
            return;
        };
        match outcome {
            Some(o @ (Outcome::Ready { .. } | Outcome::Empty)) => {
                // ## m5-t41-fr1 (I2): "Reduced analysis" follows the pass's finding.
                let was_large = sh.lang.borrow().large;
                let listener = sh.land_diagnostics(stage, version, o);
                if sh.lang.borrow().large != was_large {
                    cx.update(|cx| status_changed(&sh, cx));
                }
                // ## m5-t36-fr2 (7): the viewport-only tier asks again when the viewport moves.
                let large = sh.lang.borrow().large;
                let watching = sh.lang.borrow().viewport_watch.is_some();
                if large && !watching {
                    let task = cx.update(|cx| watch_viewport(&sh, &again_host, readers, cx));
                    sh.lang.borrow_mut().viewport_watch = Some(task);
                } else if !large && watching {
                    let old = sh.lang.borrow_mut().viewport_watch.take();
                    drop(old);
                }
                drop(sh);
                if let Some(listener) = listener {
                    cx.update(|cx| listener(cx));
                }
            }
            Some(Outcome::Stale) => {}
            // ## m5-t36-fr1 (I1): timed out (5 s, UI-EDIT-15 step 6) or gave up: what is shown
            // stays, and the pass is asked again on the next idle (a few times in a row).
            // ## m5-t36-fr2 (1): the host lost the file: it is opened again first.
            None | Some(Outcome::GaveUp | Outcome::NotOpen | Outcome::OpenFailed(_)) => {
                t.cancel();
                // ## m5-t36-fr3 (minor 1): an open that failed for this version is final until
                // the next edit (no re-ask, no more resets).
                let opened = match outcome {
                    Some(Outcome::NotOpen) => Some(reopen_for(&sh, &again_host, None)),
                    Some(Outcome::OpenFailed(v)) => Some(reopen_for(&sh, &again_host, Some(v))),
                    _ => None,
                };
                if opened == Some(Reopen::Failed) {
                    return;
                }
                if !sh.note_retry(stage) {
                    return;
                }
                drop(sh);
                wait(SEMANTIC_DEBOUNCE).await;
                let Some(sh) = weak.upgrade() else {
                    return;
                };
                cx.update(|cx| request_diagnostics(&sh, &again_host, readers, stage, true, cx));
            }
        }
    });
    let old = sh.lang.borrow_mut().inflight.insert(
        ReqKind::Diagnostics(stage),
        InFlight {
            id: RequestId::NONE,
            ticket,
            _poll: poll,
        },
    );
    drop(old);
}

// ## m5-t36-fr3 (minor 1)
/// Opens the document again on the host for a `NotOpen` (lost in a reset) or an
/// `OpenFailed(v)` older than the editor's version, at most once per editor version (## m5-t36-fr4:
/// a three-way answer, [`Reopen`]).
fn reopen_for(sh: &DocShared, host: &AnalysisHost, failed_at: Option<u64>) -> Reopen {
    let now = sh.editor_version.get();
    if failed_at.is_some_and(|v| v >= now) {
        return Reopen::Failed;
    }
    if sh.lang.borrow().reopened_at == Some(now) {
        return Reopen::Already;
    }
    sh.lang.borrow_mut().reopened_at = Some(now);
    reopen(sh, host);
    Reopen::Opened
}

// ## m5-t36-fr4
/// What `reopen_for` did. A read is asked again after `Opened` and `Already` (another stage
/// re-opened the file for this version), never after `Failed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reopen {
    /// Sent `Open` again now.
    Opened,
    /// Already sent for this editor version (by another request).
    Already,
    /// The open failed for this version: final until the next edit.
    Failed,
}

// ## m5-t36-fr2 (1)
/// Tells the host the document again (it lost the file in a reset): its newest text, context
/// and configuration.
fn reopen(sh: &DocShared, host: &AnalysisHost) {
    let lang = sh.lang.borrow();
    let (Some(file), Some(buffer), Some(o)) = (lang.file, lang.buffer.clone(), lang.opened.clone())
    else {
        return;
    };
    drop(lang);
    host.send(Cmd::Open {
        file,
        buffer,
        version: sh.editor_version.get(),
        ctx: o.ctx,
        flavor: o.flavor,
        config: o.config,
    });
}

// ## m5-t36-fr2 (7)
/// In sema's viewport-only tier: looks at the editor's viewport every `VIEWPORT_POLL` and asks
/// both stages again when it moved off the one read last (their landing calls the listener).
fn watch_viewport(
    sh: &Rc<DocShared>,
    host: &Arc<AnalysisHost>,
    readers: Readers,
    cx: &mut App,
) -> Task<()> {
    let weak = Rc::downgrade(sh);
    let host = host.clone();
    let ex = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        let mut idle = std::time::Duration::ZERO;
        loop {
            ex.timer(VIEWPORT_POLL).await;
            let Some(sh) = weak.upgrade() else {
                return;
            };
            // ## m5-t36-fr3 (minor 4): no `statements()` for 2 s (hidden or idle): park until
            // the next call wakes it, so an idle editor has no 20 Hz wakeups.
            let touched = std::mem::take(&mut sh.lang.borrow_mut().viewport_touched);
            idle = if touched {
                std::time::Duration::ZERO
            } else {
                idle + VIEWPORT_POLL
            };
            if idle >= VIEWPORT_IDLE {
                let (tx, rx) = futures::channel::oneshot::channel();
                sh.lang.borrow_mut().viewport_wake = Some(tx);
                drop(sh);
                if rx.await.is_err() {
                    return;
                }
                idle = std::time::Duration::ZERO;
                continue;
            }
            let moved = {
                let lang = sh.lang.borrow();
                lang.large && *sh.viewport.borrow() != lang.read_viewport
            };
            if moved {
                cx.update(|cx| {
                    request_diagnostics(&sh, &host, readers, Stage::Parse, false, cx);
                    request_diagnostics(&sh, &host, readers, Stage::Semantic, false, cx);
                });
            }
        }
    })
}

/// A completion answer for `v` accepted at the editor's version: as it is when `v` is the
/// editor's. ## m5-t36-fr1: otherwise only when its `valid_for` allows typing and every edit
/// since either typed identifier characters at the end of its replace range (UI-EDIT-16 step 6)
/// or lay away from that range (mapped; UI-EDIT-03 test 6). Any edit touching the range
/// otherwise drops it (`None`).
fn accept_completion(sh: &DocShared, v: u64, mut list: CompletionList) -> Option<CompletionAnswer> {
    let cur = sh.editor_version.get();
    if v == cur {
        return Some(CompletionAnswer {
            version: v,
            list,
            timed_out: false,
        });
    }
    if list.valid_for == sql_ide::ValidFor::Nothing {
        return None;
    }
    let buffer = sh.lang.borrow().buffer.clone()?;
    let start = usize::from(list.replace_range.start());
    let end = usize::from(list.replace_range.end());
    let typed_from = end - start;
    let r = sh
        .with_descs(v, cur, |descs| {
            let mut r = start..end;
            for d in descs {
                let edits: Vec<_> = d.replaced().collect();
                if let [(old, new)] = edits.as_slice()
                    && old.is_empty()
                    && old.start == r.end
                {
                    r.end += new.len();
                    continue;
                }
                if edits
                    .iter()
                    .any(|(old, _)| old.start <= r.end && r.start <= old.end)
                {
                    return None;
                }
                r = d.map_range(r, RangeKind::Content)?;
            }
            Some(r)
        })
        .flatten()?;
    let typed = buffer.slice(r.start + typed_from..r.end);
    if !typed
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    {
        return None;
    }
    list.replace_range = text_range(&r);
    Some(CompletionAnswer {
        version: cur,
        list,
        timed_out: false,
    })
}

/// A hover answer for `v` at the editor's version: mapped through the edits since when none
/// touched its range, dropped otherwise.
fn accept_hover(sh: &DocShared, v: u64, mut info: HoverInfo) -> Option<HoverAnswer> {
    let cur = sh.editor_version.get();
    if v != cur {
        let r = usize::from(info.range.start())..usize::from(info.range.end());
        let r = sh
            .with_descs(v, cur, |descs| {
                descs
                    .iter()
                    .try_fold(r, |r, c| c.map_range(r, RangeKind::Content))
            })
            .flatten()?;
        info.range = text_range(&r);
    }
    Some(HoverAnswer { version: cur, info })
}

impl DocShared {
    // ## m5-t36
    /// Stores a landed diagnostics pass of `stage` (never older than the stored one); an empty
    /// outcome (a panic, a pass that gave up) stores nothing found at the asked version. Returns
    /// the listener to call.
    fn land_diagnostics(
        &self,
        stage: Stage,
        asked: u64,
        outcome: Outcome<DiagAnswer>,
    ) -> Option<InvalidateFn> {
        let (version, answer) = match outcome {
            Outcome::Ready { version, value } => (version, value),
            // A panic: an empty result (UI-EDIT-15 step 7).
            Outcome::Empty => (asked, DiagAnswer::default()),
            // ## m5-t36-fr1 (I1): never stored (what is shown stays).
            Outcome::Stale | Outcome::GaveUp | Outcome::NotOpen | Outcome::OpenFailed(_) => {
                return None;
            }
        };
        let mut lang = self.lang.borrow_mut();
        if lang.diags.get(&stage).is_some_and(|(v, _)| *v > version) {
            return None;
        }
        lang.large = answer.large;
        lang.retries.remove(&stage);
        lang.mapped = None;
        lang.diags.insert(stage, (version, Arc::from(answer.diags)));
        lang.on_diagnostics.clone()
    }

    // ## m5-t36-fr1 (minor): mapped once per version.
    /// Both stages' diagnostics mapped to `version` (the editor's), sorted.
    fn mapped_diagnostics(&self, version: u64) -> Arc<[Diag]> {
        if let Some((v, all)) = self.lang.borrow().mapped.as_ref()
            && *v == version
        {
            return all.clone();
        }
        let mut out: Vec<Diag> = Vec::new();
        {
            let lang = self.lang.borrow();
            for stage in [Stage::Parse, Stage::Semantic] {
                let Some((at, diags)) = lang.diags.get(&stage) else {
                    continue;
                };
                if *at == version {
                    out.extend(diags.iter().cloned());
                    continue;
                }
                let mapped = self.with_descs(*at, version, |descs| {
                    diags
                        .iter()
                        .filter_map(|d| {
                            let mut r = usize::from(d.range.start())..usize::from(d.range.end());
                            for c in descs {
                                r = c.map_range(r, RangeKind::Content)?;
                            }
                            let mut d = d.clone();
                            d.range = text_range(&r);
                            d.fixes.clear();
                            Some(d)
                        })
                        .collect::<Vec<_>>()
                });
                out.extend(mapped.unwrap_or_default());
            }
        }
        out.sort_by_key(|d| (d.range.start(), d.range.end()));
        let all: Arc<[Diag]> = Arc::from(out);
        self.lang.borrow_mut().mapped = Some((version, all.clone()));
        all
    }

    // ## m5-t36-fr1 (I1)
    /// Counts one more ask of `stage` after a timeout or a pass that gave up; `false` once
    /// [`DIAG_RETRIES`] were asked in a row.
    fn note_retry(&self, stage: Stage) -> bool {
        let mut lang = self.lang.borrow_mut();
        let n = lang.retries.entry(stage).or_insert(0);
        *n += 1;
        *n <= DIAG_RETRIES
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
        // ## m5-t39
        sh.pg.set_version(snap.version);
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
        // ## m5-t36: the host's green cache and parse pool (the app's, handed over).
        let host = self.host().clone();
        let passes = worker::Passes {
            out: syntax_out,
            parsing: self.parsing.clone(),
            green: host.green().clone(),
            pool: host.pool().clone(),
            wait: Box::new(move |d| executor.timer(d)),
            // ## m5-t39
            refine: Some((sh.pg.refine_document(), sh.pg.current())),
            refine_on: self.refine_on.clone(),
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
                // ## m5-t39: a refinement's hints reach the diagnostics listener.
                let told = weak.upgrade().and_then(|sh| {
                    sh.refine_landed
                        .replace(false)
                        .then(|| sh.lang.borrow().on_diagnostics.clone())
                        .flatten()
                });
                if let Some(told) = told {
                    cx.update(|cx| told(cx));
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
        // ## m5-t36: the analysis host opens the file (its text is made there), and the
        // diagnostics passes start.
        let mode = self.mode_of(doc, sh);
        let file = {
            let mut lang = sh.lang.borrow_mut();
            for (_, f) in lang.inflight.drain() {
                drop(f);
            }
            lang.diags.clear();
            lang.semantic_timer = None;
            lang.large = false;
            // ## m5-t36-fr2 (10): nothing of an earlier open stays.
            lang.mapped = None;
            lang.retries.clear();
            lang.read_viewport = None;
            lang.viewport_watch = None;
            lang.buffer = Some(snap.buffer.clone());
            *lang.file.get_or_insert_with(|| host.file_id())
        };
        let config = config_of(sh, mode);
        sh.lang.borrow_mut().opened = Some(Opened {
            ctx: e.ctx,
            flavor: e.flavor,
            config: config.clone(),
        });
        host.send(Cmd::Open {
            file,
            buffer: snap.buffer.clone(),
            version: snap.version,
            ctx: e.ctx,
            flavor: e.flavor,
            config,
        });
        let sh = sh.clone();
        drop(docs);
        self.diagnose(doc, &sh, true, cx);
    }

    fn set_context(&self, doc: DocId, ctx: DocContext, cx: &mut App) {
        // ## m5-t36: a tier change is a configuration change of the host's file.
        let mut tier_changed = None;
        if let Some(e) = self.docs.borrow().get(&doc) {
            let old = e.shared.doc_ctx.replace(ctx);
            if old.tier != ctx.tier {
                tier_changed = Some(e.shared.clone());
            }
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
        // ## m5-t36
        if let Some(sh) = tier_changed {
            self.reconfigure(doc, &sh, cx);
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
        // ## m5-t36: the host gets the text (an O(1) rope clone; the string is made on the
        // host thread), and the diagnostics passes follow (parse at once, the rest after
        // 150 ms). Nothing else happens here: no lex, no parse, no read.
        let file = {
            let mut lang = e.shared.lang.borrow_mut();
            lang.buffer = Some(snap.buffer.clone());
            lang.file
        };
        if let (Some(file), Some(host)) = (file, self.host.get()) {
            host.send(Cmd::Text {
                file,
                buffer: snap.buffer.clone(),
                version: snap.version,
            });
        }
        let sh = e.shared.clone();
        drop(docs);
        self.diagnose(doc, &sh, false, cx);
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
            // ## m5-t36: every request in flight is cancelled (its reply is never called), the
            // host closes the file and the connection's binding ends.
            let lang = std::mem::take(&mut *e.shared.lang.borrow_mut());
            if let Some(host) = self.host.get() {
                if let Some(file) = lang.file {
                    host.send(Cmd::Close { file });
                }
                if let Some(b) = &lang.binding {
                    host.unbind(b.conn);
                }
            }
            drop(lang);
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
                // ## m5-t36-fr3 (minor 4): the viewport watch is told (woken when parked).
                let wake = {
                    let mut lang = e.shared.lang.borrow_mut();
                    lang.viewport_touched = true;
                    lang.viewport_wake.take()
                };
                if let Some(wake) = wake {
                    let _ = wake.send(());
                }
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

    // ## m5-t38-completion (UI-EDIT-16 with the real service)
    fn request_completion(
        &self,
        req: hacivat_ui_editor::CompletionRequest,
        reply: hacivat_ui_editor::CompletionReply,
        cx: &mut App,
    ) -> RequestId {
        let doc = req.doc;
        let weak = self.self_weak();
        let answer: CompletionAnswerReply = Box::new(move |answer, cx| {
            let bound = weak
                .upgrade()
                .is_some_and(|service| service.loads_names(doc));
            let response = crate::completion::response(&answer, bound, cx);
            reply(response, cx);
        });
        self.complete(
            doc,
            req.version,
            req.offset,
            crate::completion::trigger_of(req.trigger),
            answer,
            cx,
        )
    }

    // ## m5-t38-completion
    fn completion_triggers(&self, doc: DocId) -> hacivat_ui_editor::CompletionTriggers {
        let dialect = self
            .docs
            .borrow()
            .get(&doc)
            .map_or(DialectId::Postgres, |e| e.ctx.id);
        crate::completion::triggers(dialect)
    }

    // ## m5-t38-completion (R-M5-15)
    fn completion_accepted(&self, doc: DocId, item: &hacivat_ui_editor::PopupItem) {
        if crate::completion::counts(item.kind) {
            self.record_accepted(doc, item.kind, &item.label);
        }
    }

    // ## m5-t36
    // ## m5-t39 (the `## m5-t36` carry): the card from `hover_info`, rendered by the app's
    // presenter.
    // ## m5-t39x (the `## m5-t40-fr1` I4d blocking carry)
    /// The editor's diagnostics of `doc` touching `range` at the editor's `version`: every
    /// analysis diagnostic (syntax, libpg_query's, resolution, lint) as
    /// [`SqlLanguageService::editor_diagnostics_with`] builds it — the one-click fixes of
    /// `fix_ids` filled — rendered by the app's presenter (Fluent; never the raw code), then
    /// the boundary refinement's `MissingSemicolonSuspected` hints. Without a presenter: none
    /// (no unrendered text is ever drawn). The app's console feeds its editor from this
    /// (`console::lang::feed`).
    fn diagnostics(
        &self,
        doc: DocId,
        version: u64,
        range: Range<usize>,
    ) -> Arc<[hacivat_ui_editor::EditorDiagnostic]> {
        let Some(presenter) = self.presenter.borrow().clone() else {
            return Arc::from([]);
        };
        let dialect = self.dialect_of(doc);
        let text = |r: Range<usize>| self.editor_text(doc, r);
        let read = crate::diagnostics::DiagRead {
            dialect: dialect.as_ref(),
            text: &text,
        };
        let mut items = self.editor_diagnostics_with(doc, version, range.clone(), &|d, item| {
            presenter.diagnostic(doc, d, &read, item)
        });
        let hints: Vec<Range<usize>> = self
            .refinement_hints(doc, version)
            .into_iter()
            .filter(|h| h.start <= range.end && range.start <= h.end)
            .collect();
        if !hints.is_empty() {
            let message = presenter.missing_semicolon(doc);
            items.extend(
                hints
                    .into_iter()
                    .map(|h| hacivat_ui_editor::EditorDiagnostic {
                        range: h,
                        severity: hacivat_ui_editor::Severity::Hint,
                        source: hacivat_ui_editor::DiagSource::Parse,
                        message: message.clone(),
                        code: None,
                        fixes: SmallVec::new(),
                        stale: false,
                    }),
            );
        }
        items.into()
    }

    fn hover(
        &self,
        doc: DocId,
        version: u64,
        offset: usize,
        reply: hacivat_ui_editor::HoverReply,
        cx: &mut App,
    ) -> RequestId {
        let Some(presenter) = self.presenter.borrow().clone() else {
            drop(reply);
            return RequestId::NONE;
        };
        self.hover_info(
            doc,
            version,
            offset,
            Box::new(move |answer: HoverAnswer, cx: &mut App| {
                let content = presenter.hover(doc, &answer.info, cx);
                reply(content, cx);
            }),
            cx,
        )
    }

    fn cancel(&self, doc: DocId, id: RequestId) {
        if id == RequestId::NONE {
            return;
        }
        let Some(sh) = self.shared_of(doc) else {
            return;
        };
        let gone = {
            let mut lang = sh.lang.borrow_mut();
            let kind = lang
                .inflight
                .iter()
                .find(|(_, f)| f.id == id)
                .map(|(k, _)| *k);
            kind.and_then(|k| lang.inflight.remove(&k))
        };
        // Its ticket is cancelled and its reply dropped, after the borrow.
        drop(gone);
    }

    // ## m5-t36
    // ## m5-t40-format
    fn format(
        &self,
        doc: DocId,
        version: u64,
        scope: FormatScope,
        reply: FormatReply,
        cx: &mut App,
    ) -> RequestId {
        self.format_request(doc, version, scope, false, reply, cx)
    }

    // ## m5-t40-format
    fn keyword_case(
        &self,
        doc: DocId,
        version: u64,
        scope: FormatScope,
        reply: FormatReply,
        cx: &mut App,
    ) -> RequestId {
        self.format_request(doc, version, scope, true, reply, cx)
    }

    // ## m5-t40-format (R-M5-12)
    /// Verifies fix `fix` (an id `fix_ids` gave for this version) on the pool and answers its
    /// edits, or why not: `Stale` for another version or a fix not offered at it, `NotVerified`
    /// for any refusal of the verification (the PG oracle unavailable or too slow included).
    /// Never applied unverified.
    fn apply_fix(
        &self,
        doc: DocId,
        version: u64,
        fix: FixId,
        reply: FixReply,
        cx: &mut App,
    ) -> RequestId {
        let refuse = |why: Refusal, reply: FixReply, cx: &mut App| {
            cx.spawn(async move |cx| {
                cx.update(|cx| reply(FixOutcome::Refused(why), cx));
            })
            .detach();
        };
        let Some((sh, host, file)) = self.readable(doc, version) else {
            if self.shared_of(doc).is_some() {
                refuse(Refusal::Stale, reply, cx);
                return self.next_id();
            }
            return RequestId::NONE;
        };
        let ask = sh
            .lang
            .borrow()
            .fixes
            .get(&fix)
            .filter(|(v, _)| *v == version)
            .map(|(_, a)| a.clone());
        let Some(ask) = ask else {
            refuse(Refusal::Stale, reply, cx);
            return self.next_id();
        };
        let down = self.fix_oracle_down.clone();
        let read: ReadFn<FixAnswer> =
            Box::new(move |a, f| with_oracle(&down, || crate::format::fix_job(a, f, &ask)));
        self.point_job(
            &sh,
            &host,
            file,
            version,
            ReqKind::Fix,
            "fix",
            read,
            FIX_TIMEOUT,
            move |outcome, cx| {
                let answer = match outcome {
                    Some(Outcome::Ready {
                        version: v,
                        value: Ok(edits),
                    }) if v == version && !edits.is_empty() => FixOutcome::Edits {
                        version,
                        edits: Arc::from(edits),
                    },
                    Some(Outcome::Stale)
                    | Some(Outcome::Ready {
                        value: Err(Refusal::Stale),
                        ..
                    }) => FixOutcome::Refused(Refusal::Stale),
                    _ => FixOutcome::Refused(Refusal::NotVerified),
                };
                reply(answer, cx);
            },
            cx,
        )
    }

    fn status(&self, doc: DocId) -> LanguageStatus {
        let Some(sh) = self.shared_of(doc) else {
            return LanguageStatus::default();
        };
        let mode = match self.mode_of(doc, &sh) {
            ResolveMode::Playground => "hv-status-resolve-playground",
            ResolveMode::Script => "hv-status-resolve-script",
        };
        let lang = sh.lang.borrow();
        let reduction = if sh.doc_ctx.get().tier != Tier::Full {
            Reduction::Reduced
        } else if lang.large {
            Reduction::ReducedAnalysis
        } else {
            Reduction::Full
        };
        let catalog = match &lang.binding {
            None => CatalogFreshness::None,
            // ## m5-t36-fr1: a closed subscription (the catalog went) is a failed one.
            Some(b) if b.state.closed.load(Ordering::Relaxed) => CatalogFreshness::Failed,
            Some(b) => {
                let generation = b.state.generation.load(Ordering::Relaxed);
                match b.state.age_secs() {
                    Some(age_secs) if !(b.live && generation == 0) => {
                        CatalogFreshness::Read { age_secs }
                    }
                    _ => CatalogFreshness::Loading,
                }
            }
        };
        LanguageStatus {
            mode: Some(mode),
            reduction,
            catalog,
        }
    }
}

// ## m5-t41-fr1 (I2)
/// Tells `sh`'s status listener, deferred (it reads the service and the editor).
fn status_changed(sh: &DocShared, cx: &mut App) {
    if let Some(listener) = sh.lang.borrow().on_status.clone() {
        cx.defer(move |cx| listener(cx));
    }
}

/// What `status()` answers of a bound catalog's freshness, as a key: failed, loading, read.
fn freshness_key(state: &ConnState, live: bool) -> u8 {
    if state.closed.load(Ordering::Relaxed) {
        0
    } else if state.age_secs().is_none() || (live && state.generation.load(Ordering::Relaxed) == 0)
    {
        1
    } else {
        2
    }
}

// ## m5-ci-7
#[cfg(test)]
mod tests {
    use super::*;

    /// Every caller gets the one pool while anyone holds it; with its last holder gone it is
    /// dropped (its threads end) and the next caller starts a new one. (No other test of this
    /// binary takes the shared pool.) ## m5-t36: the pool is the shared analysis host's
    /// (`shared_pool()` is gone); the host's thread holds it too, so its end also proves that
    /// the host thread ended.
    #[test]
    fn the_shared_pool_is_one_and_ends_with_its_last_holder() {
        let a = AnalysisHost::shared();
        let b = AnalysisHost::shared();
        assert!(Arc::ptr_eq(&a, &b), "one host while it is held");
        assert!(Arc::ptr_eq(a.pool(), b.pool()), "one pool while it is held");
        assert!(a.pool().threads() >= 1);
        let gone = Arc::downgrade(a.pool());
        let host = Arc::downgrade(&a);
        drop((a, b));
        assert!(
            host.upgrade().is_none(),
            "the host dropped with its last holder"
        );
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while gone.upgrade().is_some() {
            assert!(
                std::time::Instant::now() < until,
                "the pool goes when the host thread ends"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let c = AnalysisHost::shared();
        assert!(
            c.pool().threads() >= 1,
            "a new pool, with threads of its own"
        );
        assert_eq!(c.pool().run(|| 7), Ok(7));
    }
}
