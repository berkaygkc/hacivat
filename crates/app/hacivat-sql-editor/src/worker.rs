//! The per-document worker on the GPUI background executor (R-M3-22; Task 24).
//!
//! The UI thread only puts the latest [`Job`] (the snapshot's version, an O(1) clone of its
//! rope, the console's SQL context) into a `tokio::sync::watch`. The worker loop takes the
//! newest job, brings the `SqlDocument` it kept from the previous job up to the job's text with
//! `SqlDocument::apply` (one edit: the bytes between the two texts' common prefix and suffix;
//! M3b Task 5, R-M3-65) or builds a fresh one under a new SQL context (the text is copied here,
//! off the UI thread), computes the execution split and what highlighting and the gutter need,
//! and publishes an [`Analysis`] on a second `watch`. One analysis runs at a time;
//! jobs that arrive meanwhile collapse into the newest, so a burst of keystrokes costs one
//! analysis (latest wins).
//!
//! ## m5-t18 (named lines; SQL-PARSE-04, R-M5-5, R-M5-25): after publishing a version's
//! analysis, the worker brings its [`DocSyntax`] up to that version: the statement parses are
//! queued on the service's parse pool (big-stack threads; never this GPUI executor thread, nor
//! the UI thread); the worker waits for the next job and looks for their reply on a timer (fix
//! round 1, I1: a newer job is taken at once, never behind a parse), and the syntax is
//! published on its own channel, after the analysis, so parsing never delays what the band and
//! Run read. The viewport's statements go first; then the rest, unless the document is large (R-M5-16: viewport only). A newer job
//! cancels the parsing between two statements. Trees are dropped on big stacks only
//! (`DropOnPool`, R-M5-54).
//!
//! ## m5-t24 (named lines): each pass also reads the version's L2 from its trees, on the pool
//! (`highlight::syntax_l2`: the roles and parser folds of each statement, reused for a tree the
//! previous pass had), and publishes it with the syntax; the UI thread walks no tree.
//!
//! ## m5-t28 (named lines; R-M5-27, R-M5-34): each pass also brings the subquery oracle's map
//! up to its syntax (`subquery_map`, on the pool: the runnable subqueries of every parsed
//! statement with a parenthesised query, read from its tree), published with the syntax; and
//! each analysis lists its statements' parenthesised queries (`Analysis::holds`), so the Run
//! preview knows without scanning where no subquery can be named.

use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(feature = "test-support")]
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use hacivat_ui_core::gpui_surface::Task;

use futures::channel::oneshot;
use futures::future::{Either, select};
use hacivat_text::TextBuffer;
use hacivat_ui_editor::{ExecPreview, HighlightClass, StatementSpan};
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_parser::incremental::{
    DocSyntax, GreenCache, ParseScope, ReparseStats, reparse_document, viewport_only,
};
use sql_parser::pool::{DropOnPool, ParsePool, on_big_stack};
use sql_split::{DocSnapshot, SqlDocument};
use sql_text::{TextEdit, TextRange, TextSize};
use tokio::sync::watch;

use crate::chunks::RopeChunks;
// ## m5-t28
use sql_resolve::subquery::{
    RunnableSubquery, SubqueryMap, document_query_holds, subqueries_of_tree,
};
use sql_split::exec_range::{QUERY_HOLD_SCAN, query_holds};
use sql_syntax::SyntaxNode;
// ## m3b-t24-exec-ui (named exception): under the console's run policy (CHOOSE-06).
use crate::preview::{PreviewKey, preview_alike};
use crate::{highlight, statements};
// ## m5-t24
use crate::highlight::SyntaxL2;
use hacivat_text::FoldRange;

/// What to analyse: one editor version under one SQL context.
#[derive(Debug, Clone)]
pub(crate) struct Job {
    pub version: u64,
    /// The service's context generation when the job was made (bumped by every
    /// `set_sql_context`), so an analysis under an older dialect is never served as current.
    pub generation: u64,
    pub buffer: TextBuffer,
    pub ctx: DialectCtx,
    pub flavor: ClientFlavor,
    // ## m5-t00a (PF-6)
    /// With the console's SQL context unknown, the other readings of its lexing modes (none
    /// when it is known): the text is split under each too, for the band (`preview_alike`).
    pub variants: Arc<[DialectCtx]>,
    // ## m5-t18
    /// The range the editor last asked statements for (its viewport): parsed first.
    pub viewport: Option<Range<usize>>,
    /// The editor shows the document in a reduced tier: only the viewport is parsed (R-M5-16).
    pub reduced: bool,
}

/// One version's analysis: the document snapshot (its execution split already computed) and
/// what the highlighter and the gutter read from it.
#[derive(Debug)]
pub(crate) struct Analysis {
    pub version: u64,
    pub generation: u64,
    pub doc: DocSnapshot,
    // ## m5-t00a (PF-6)
    /// The text under each of the job's `variants`, split (empty with a known context).
    pub variants: Arc<[DocSnapshot]>,
    /// Client commands and `COPY … FROM STDIN` data (and its `\.`), sorted, not overlapping:
    /// painted as commands and data whatever the whole-text lexing says inside them.
    pub regions: Vec<(Range<usize>, HighlightClass)>,
    /// The tokens inside every running executable comment, sorted, not overlapping.
    pub exec_inner: Vec<(Range<usize>, HighlightClass)>,
    /// The editor-mode statements, `Exact` only when execution would send them as they are.
    pub statements: Vec<StatementSpan>,
    // ## m3c-t32-fold (named exception)
    /// The foldable ranges (`folds::folding_ranges`).
    pub folds: Arc<[hacivat_text::FoldRange]>,
    // ## m5-t28
    /// The parenthesised queries of every statement
    /// (`sql_resolve::subquery::document_query_holds`): a caret in none of them has no
    /// subquery candidate.
    pub holds: Arc<[TextRange]>,
}

// ## m3b-t05-incremental (named lines): the worker keeps its document between jobs and brings
// it up to each job's text with `SqlDocument::apply` (R-M3-65) instead of rebuilding it; the
// analysis stays off the UI thread (R-M3-22).
/// The document the worker keeps between jobs, and the context generation it was built under.
pub(crate) struct Kept {
    doc: SqlDocument,
    generation: u64,
    // ## m5-t00a fix round 1 (I2): the document under each other reading of an unknown
    // context, in the job's order, kept and brought up to date the same way.
    variants: Vec<SqlDocument>,
}

/// Analyses `job` (on the worker; never on the UI thread) from the document kept from the
/// previous job (relexed and resplit incrementally when the context is the same), and returns
/// the document to keep.
pub(crate) fn analyse_from(kept: Option<Kept>, job: &Job) -> (Analysis, Kept) {
    // ## m3c-t44: the worker's relex timer (feature `bench` only).
    #[cfg(feature = "bench")]
    let started = std::time::Instant::now();
    #[cfg(feature = "bench")]
    crate::bench::note_diff(std::time::Duration::ZERO);
    #[cfg_attr(not(feature = "bench"), allow(unused_variables))]
    let (doc, built, kept_variants) = document(kept, job);
    #[cfg(feature = "bench")]
    let relex = started.elapsed();
    let snap = doc.snapshot();
    // Computed here, once, for every reader: the preview and Run's reuse never build it on the
    // UI thread.
    let _ = snap.execution_split();
    // ## m5-t00a (PF-6): an unknown context's other readings, off the UI thread like the main
    // one; fix round 1 (I2): each kept between jobs and brought up to date incrementally.
    let variants: Arc<[DocSnapshot]> = kept_variants
        .iter()
        .map(|d| {
            let v = d.snapshot();
            let _ = v.execution_split();
            v
        })
        .collect();
    let analysis = Analysis {
        version: job.version,
        generation: job.generation,
        variants,
        regions: highlight::regions(&snap),
        exec_inner: highlight::exec_inner(&snap),
        statements: statements::spans(&snap),
        // ## m3c-t32-fold (named exception)
        folds: crate::folds::folding_ranges(&snap).into(),
        // ## m5-t28
        holds: document_query_holds(&snap).into(),
        doc: snap,
    };
    // ## m3c-t44: the worker's relex timer (feature `bench` only).
    #[cfg(feature = "bench")]
    {
        let diff = crate::bench::noted_diff().min(relex);
        crate::bench::record(crate::bench::WorkerSample {
            kind: match built {
                Built::Applied => crate::bench::Built::Incremental,
                Built::Unchanged => crate::bench::Built::Unchanged,
                Built::Fresh => crate::bench::Built::Fresh,
            },
            diff,
            apply: relex - diff,
            analysis: started.elapsed(),
        });
    }
    (
        analysis,
        Kept {
            doc,
            generation: job.generation,
            variants: kept_variants,
        },
    )
}

/// `job`'s document, and its document under each of the job's other readings: the kept ones
/// with the change to the job's text applied, or fresh ones (no document kept, another SQL
/// context, or a change one cannot apply).
// ## m3c-t44 (named lines): `document` also says how it was built (the bench's relex timer).
// ## m5-t00a fix round 1 (I2): and brings the readings' documents up too.
fn document(kept: Option<Kept>, job: &Job) -> (SqlDocument, Built, Vec<SqlDocument>) {
    let (doc, variants) = match kept {
        Some(k) if k.generation == job.generation => (Some(k.doc), k.variants),
        _ => (None, Vec::new()),
    };
    let (doc, built) = bring(doc, job, job.ctx, true);
    let mut kept_variants = variants.into_iter();
    let variants = job
        .variants
        .iter()
        .map(|ctx| bring(kept_variants.next(), job, *ctx, false).0)
        .collect();
    (doc, built, variants)
}

/// `doc` (kept from the previous job) brought to `job`'s text under `ctx`, or a fresh one.
/// `timed`: the bench's relex timer notes the scan (the context's document only).
#[cfg_attr(not(feature = "bench"), allow(unused_variables))]
fn bring(
    doc: Option<SqlDocument>,
    job: &Job,
    ctx: DialectCtx,
    timed: bool,
) -> (SqlDocument, Built) {
    if let Some(mut doc) = doc
        && *doc.snapshot().ctx() == ctx
        && doc.snapshot().flavor() == job.flavor
    {
        // ## m3c-t44 (fix round 2, M1): the scan for the one edit is timed on its own.
        #[cfg(feature = "bench")]
        let scan = std::time::Instant::now();
        let change = change_between(doc.text(), &job.buffer);
        #[cfg(feature = "bench")]
        if timed {
            crate::bench::note_diff(scan.elapsed());
        }
        let built = match change {
            None => Some(Built::Unchanged),
            Some(edit) => doc
                .apply(std::slice::from_ref(&edit))
                .is_ok()
                .then_some(Built::Applied),
        };
        if let Some(built) = built {
            return (doc, built);
        }
    }
    (
        SqlDocument::from_chunks(&RopeChunks(job.buffer.clone()), ctx, job.flavor),
        Built::Fresh,
    )
}

// ## m3c-t44
/// How [`document`] brought the document to the job's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Built {
    /// The kept document took the one edit (the incremental relex and resplit).
    Applied,
    /// The kept document already had the job's text.
    Unchanged,
    /// A fresh document was built.
    Fresh,
}

/// The one edit that turns `old` into `new`'s text: the bytes between their common prefix and
/// suffix (moved to character boundaries); `None` when they are equal. Compares the texts once,
/// chunk by chunk, without copying the rope.
pub(crate) fn change_between(old: &str, new: &TextBuffer) -> Option<TextEdit> {
    let chunks: Vec<&str> = new.chunks_in(0..new.len_bytes()).collect();
    let (ob, new_len) = (old.as_bytes(), new.len_bytes());
    let mut p = 0;
    for c in &chunks {
        let cb = c.as_bytes();
        let n = ob[p..].iter().zip(cb).take_while(|(x, y)| x == y).count();
        p += n;
        if n < cb.len() {
            break;
        }
    }
    let p = p.min(ob.len()).min(new_len);
    if p == ob.len() && p == new_len {
        return None;
    }
    let max = (ob.len() - p).min(new_len - p);
    let mut s = 0;
    for c in chunks.iter().rev() {
        let cb = c.as_bytes();
        let n = ob[..ob.len() - s]
            .iter()
            .rev()
            .zip(cb.iter().rev())
            .take_while(|(x, y)| x == y)
            .count()
            .min(max - s);
        s += n;
        if n < cb.len() || s == max {
            break;
        }
    }
    // Equal bytes before `p` and from the suffix on: a character boundary in the old text is
    // one in the new text there too.
    let mut p = p;
    while !old.is_char_boundary(p) {
        p -= 1;
    }
    while !old.is_char_boundary(ob.len() - s) {
        s -= 1;
    }
    let delete = TextRange::new(size(p), size(ob.len() - s));
    Some(TextEdit {
        delete,
        insert: new.slice(p..new_len - s).into_owned(),
    })
}

fn size(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// Panics the workers contained, and a test hook that makes the next worker step panic.
#[derive(Debug, Default)]
pub(crate) struct Faults {
    pub panics: AtomicUsize,
    pub inject: AtomicBool,
}

/// Runs `f`, containing a panic (review M1): the GPUI background executor catches none, and an
/// unwinding lexer or splitter bug would take the app, and the console's unsaved text, down
/// with it. `None` after a panic, which is counted (never logged with text).
pub(crate) fn contained<R>(faults: &Faults, f: impl FnOnce() -> R) -> Option<R> {
    quiet_hook();
    CONTAINED.with(|c| c.set(c.get() + 1));
    let out = catch_unwind(AssertUnwindSafe(|| {
        if faults.inject.swap(false, Ordering::Relaxed) {
            panic!("injected worker panic (test hook)");
        }
        f()
    }));
    CONTAINED.with(|c| c.set(c.get() - 1));
    if out.is_err() {
        faults.panics.fetch_add(1, Ordering::Relaxed);
    }
    out.ok()
}

// ## m4b-demofix-6 fix round 3 (M5): a contained panic writes no text to stderr.
thread_local! {
    /// How many `contained` calls this thread is inside.
    static CONTAINED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Installs, once, a panic hook that reports a panic inside `contained` by its place only,
/// never its message (a lexer's message may quote the user's SQL); every other panic goes to
/// the hook that was there before. The app's `main` installs it (fix round 4, m6) after every
/// other hook: a hook set later replaces it, and would print a contained panic's message.
/// `contained` installs it too, for tests and tools that never ran `main`.
pub fn install_quiet_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if CONTAINED.with(std::cell::Cell::get) > 0 {
                use std::io::Write as _;
                let place = info
                    .location()
                    .map(|l| format!(" at {}:{}", l.file(), l.line()))
                    .unwrap_or_default();
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "hacivat-sql-editor: an analysis panicked{place} and was contained"
                );
            } else {
                previous(info);
            }
        }));
    });
}

fn quiet_hook() {
    install_quiet_panic_hook();
}

/// The worker loop: analyses the newest job whenever one arrives, until either channel closes
/// (the document was closed). `count` counts analyses (tests). A job whose analysis panics
/// publishes nothing: that version has no preview and no `doc_snapshot` (fail closed), and
/// highlighting keeps the previous analysis, rebased.
///
/// ## m5-t18: then the version's syntax ([`Passes::run`]), published on `syntax_out` after the
/// analysis. A job for the version already analysed (the editor's viewport or tier moved) only
/// parses.
pub(crate) async fn run(
    mut jobs: watch::Receiver<Option<Job>>,
    out: watch::Sender<Option<Arc<Analysis>>>,
    count: Arc<AtomicUsize>,
    faults: Arc<Faults>,
    // ## m5-t18
    passes: Passes,
) {
    let mut syntax = Arc::new(DropOnPool::new(DocSyntax::default(), passes.pool.clone()));
    // ## m5-t24: the L2 of `syntax`, and the fold candidates of the last published analysis.
    let mut l2 = Arc::new(SyntaxL2::default());
    let mut folds: Arc<[FoldRange]> = Arc::from([]);
    // ## m5-t28: the subquery oracle's map of the last pass.
    let mut subqueries = Arc::new(SubqueryMap::default());
    // The version and context generation of the last published analysis.
    let mut analysed: Option<(u64, u64)> = None;
    // ## m3b-t05-incremental: the document kept between jobs (dropped after a panic: the next
    // job builds a fresh one).
    let mut kept: Option<Kept> = None;
    loop {
        let job = jobs.borrow_and_update().clone();
        // ## m5-t18-fr1 (I1): a newer job arrived while a pass was awaited.
        let mut woke = false;
        if let Some(job) = job {
            // ## m5-t18: this version's analysis is out already (only the viewport or the tier
            // moved): parse only.
            let doc = match &kept {
                Some(k) if analysed == Some((job.version, job.generation)) => {
                    Some(k.doc.snapshot())
                }
                _ => {
                    analysed = None;
                    let previous = kept.take();
                    match contained(&faults, || analyse_from(previous, &job)) {
                        Some((analysis, doc)) => {
                            kept = Some(doc);
                            count.fetch_add(1, Ordering::Relaxed);
                            let snap = analysis.doc.clone();
                            // ## m5-t24
                            folds = analysis.folds.clone();
                            if out.send(Some(Arc::new(analysis))).is_err() {
                                return;
                            }
                            #[cfg(feature = "test-support")]
                            passes.parsing.note(SyntaxEvent::Analysed {
                                version: job.version,
                            });
                            analysed = Some((job.version, job.generation));
                            Some(snap)
                        }
                        None => None,
                    }
                }
            };
            // ## m5-t18: the syntax, after the analysis. ## m5-t18-fr1 (I1): waited for beside
            // the next job, never blocking this executor thread.
            if let Some(doc) = doc {
                match passes
                    .run(
                        &mut jobs,
                        (&mut syntax, &mut l2, &mut subqueries),
                        &doc,
                        &job,
                        &folds,
                    )
                    .await
                {
                    // ## m5-t39: then the editor items' boundary refinement.
                    PassEnd::Done => match passes.refine(&mut jobs, &doc, &job).await {
                        PassEnd::Done => {}
                        PassEnd::NewJob => woke = true,
                        PassEnd::Closed => return,
                    },
                    PassEnd::NewJob => woke = true,
                    PassEnd::Closed => return,
                }
            }
        }
        if !woke && jobs.changed().await.is_err() {
            return;
        }
    }
}

// ## m5-t18-fr1 (I1)
/// How a version's parse passes ended.
enum PassEnd {
    /// Every pass ran (or one failed); wait for the next job.
    Done,
    /// A newer job arrived (already seen by `changed`): take it now.
    NewJob,
    /// A channel closed: the document is gone.
    Closed,
}

// ## m5-t18-fr1 (I1)
/// The service's parse pool size: `min(4, cores / 2)`, at least one (R-M5-25).
pub(crate) fn pool_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 4))
}

// ## m5-t18
/// One version's syntax, published after its analysis. ## m5-t18-fr1: its landing is not ordered
/// with the analysis' (two foreground tasks): it can land before its version's analysis.
pub(crate) struct Syntax {
    pub version: u64,
    pub generation: u64,
    /// Only the viewport is parsed (R-M5-16).
    pub viewport_only: bool,
    /// The viewport this version's passes parsed first. It is the range the editor asked for
    /// in the frame before the job (its offsets may be one edit behind this version's).
    pub viewport: Option<Range<usize>>,
    /// ## m5-t18-fr1: the version's last planned pass ran to its end (not cancelled).
    /// ## m5-t39: carried into the refinement's publication.
    pub complete: bool,
    /// The trees (dropped on the pool, R-M5-54). ## m5-t39: carried into the refinement's
    /// publication.
    pub syntax: Arc<DropOnPool<DocSyntax>>,
    // ## m5-t24
    /// The trees' L2 (roles and parser folds), read on the pool; it holds no tree.
    pub l2: Arc<SyntaxL2>,
    // ## m5-t28
    /// The subquery oracle's map of the parsed statements (no trees).
    pub subqueries: Arc<SubqueryMap>,
    // ## m5-t39
    /// The editor items' boundary refinement of this version (SPLIT-03 steps 4-5), once it
    /// ran; `None` before (or when there was nothing to judge).
    pub refined: Option<Arc<Refinement>>,
}

// ## m5-t39 (Task 46's wiring, R-M5-30)
/// The refined editor statements of one version: the spans the gutter and the hold read, and
/// the confirmed cuts (a `MissingSemicolonSuspected` hint each). Never read by Run, the band or
/// the same-frame copy (SPLIT-03 step 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refinement {
    pub version: u64,
    pub generation: u64,
    pub spans: Vec<StatementSpan>,
    /// The confirmed cuts (the start word's bytes).
    pub confirmed: Vec<Range<usize>>,
}

impl Syntax {
    /// Whether the statements of `range` were in the parsed viewport.
    pub fn covers(&self, range: &Range<usize>) -> bool {
        self.viewport
            .as_ref()
            .is_some_and(|v| v.start <= range.start && range.end <= v.end)
    }

    /// The test summary ([`SyntaxSummary`]).
    #[cfg(feature = "test-support")]
    pub fn summary(&self) -> SyntaxSummary {
        SyntaxSummary {
            version: self.version,
            viewport_only: self.viewport_only,
            complete: self.complete,
            items: self
                .syntax
                .items
                .iter()
                .map(|it| SyntaxItemSummary {
                    range: usize::from(it.range.start())..usize::from(it.range.end()),
                    parsed: it.green.is_some(),
                    errors: it.errors.iter().map(|e| e.code).collect(),
                })
                .collect(),
        }
    }
}

/// What the syntax of a version holds, without its trees (feature `test-support`).
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxSummary {
    pub version: u64,
    pub viewport_only: bool,
    /// The version's last pass ran to its end.
    pub complete: bool,
    pub items: Vec<SyntaxItemSummary>,
}

/// One statement of a [`SyntaxSummary`] (feature `test-support`).
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxItemSummary {
    /// Its strict range in the document.
    pub range: Range<usize>,
    /// It has a tree.
    pub parsed: bool,
    /// Its parse's error codes.
    pub errors: Vec<sql_parser::ParseErrorCode>,
}

/// What the workers did, in order (feature `test-support`): recorded only once a test asked for
/// it (`SqlLanguageService::trace_syntax`), at most [`TRACE_LIMIT`] events.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyntaxEvent {
    /// The analysis of `version` was published.
    Analysed { version: u64 },
    /// A parse pass for `version` ran on `thread`.
    Pass {
        version: u64,
        thread: std::thread::ThreadId,
        big_stack: bool,
        stats: ReparseStats,
    },
    /// The syntax of `version` was published.
    Published { version: u64 },
}

/// The most events a trace keeps (later ones are dropped).
#[cfg(feature = "test-support")]
pub const TRACE_LIMIT: usize = 100_000;

/// The parse side's contained panics (and, for tests, its trace and a gate that holds every
/// pass), shared by a service's workers.
#[derive(Debug, Default)]
pub(crate) struct Parsing {
    /// Panics contained in parse passes (apart from the analyses'), and their test hook.
    pub faults: Faults,
    #[cfg(feature = "test-support")]
    trace: Mutex<Option<Vec<SyntaxEvent>>>,
    #[cfg(feature = "test-support")]
    held: Mutex<bool>,
    #[cfg(feature = "test-support")]
    released: std::sync::Condvar,
}

#[cfg(feature = "test-support")]
impl Parsing {
    /// Starts recording [`SyntaxEvent`]s.
    pub fn trace(&self) {
        let mut t = self.trace.lock().unwrap_or_else(PoisonError::into_inner);
        t.get_or_insert_with(Vec::new);
    }

    /// The events recorded so far.
    pub fn events(&self) -> Vec<SyntaxEvent> {
        let t = self.trace.lock().unwrap_or_else(PoisonError::into_inner);
        t.clone().unwrap_or_default()
    }

    fn note(&self, e: SyntaxEvent) {
        let mut t = self.trace.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(t) = t.as_mut().filter(|t| t.len() < TRACE_LIMIT) {
            t.push(e);
        }
    }

    /// Holds every pass at its start (`true`) until released (`false`).
    pub fn hold(&self, on: bool) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = on;
        self.released.notify_all();
    }

    /// Waits while passes are held (at most a minute: a failed test never hangs the suite).
    fn wait_if_held(&self) {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let _unused = self
            .released
            .wait_timeout_while(held, std::time::Duration::from_secs(60), |h| *h)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// What a worker's parse passes use (the service hands it to `run`).
pub(crate) struct Passes {
    /// Where the syntax is published.
    pub out: watch::Sender<Option<Arc<Syntax>>>,
    pub parsing: Arc<Parsing>,
    pub green: Arc<DropOnPool<GreenCache>>,
    /// ## m5-t18-fr1 (I1): the service's parse pool (Task 36 hands the app's over).
    pub pool: Arc<ParsePool>,
    pub wait: Wait,
    // ## m5-t39
    /// The document's coalescing id and its current editor version (the UI thread stores
    /// every version): a refinement asked at an older one is dropped.
    pub refine: Option<(u64, Arc<std::sync::atomic::AtomicU64>)>,
    /// Refinement runs (the service's switch; on unless a test turns it off).
    pub refine_on: Arc<AtomicBool>,
}

// ## m5-t18-fr1 (I1)
/// A timer of the GPUI background executor the worker runs on (fake time in tests).
pub(crate) type Wait = Box<dyn Fn(Duration) -> Task<()> + Send + Sync>;

/// How often a worker looks for its pass's reply: a pass's syntax lands at most this late.
pub(crate) const PASS_POLL: Duration = Duration::from_millis(2);

/// What a pass job sends back: the new syntax (dropped on the pool wherever its last holder
/// lets go), ## m5-t24: its L2, and what the pass did; `None` after a contained panic.
/// ## m5-t28: and the subquery map of the new syntax.
type PassResult = Option<(
    Arc<DropOnPool<DocSyntax>>,
    Arc<SyntaxL2>,
    ReparseStats,
    Arc<SubqueryMap>,
)>;

// ## m5-t28 (R-M5-27, R-M5-34; the Task 18 carry: the oracle runs in a worker pass on the pool)
/// The runnable subqueries of every parsed statement of `syntax` (brought up to `doc`) that
/// has a parenthesised query, or is too long for the preview to scan (`QUERY_HOLD_SCAN`), by
/// key and text: kept from `prev` for a statement whose text and context are the same, else
/// read from its tree (syntax only: `sql_resolve::subquery`). Runs on the pool: it walks trees.
pub(crate) fn subquery_map(
    doc: &DocSnapshot,
    syntax: &DocSyntax,
    prev: &SubqueryMap,
) -> SubqueryMap {
    debug_assert!(on_big_stack(), "a tree walk off the big stack (R-M5-25)");
    let mut map = SubqueryMap::new(*doc.ctx());
    let same = prev.ctx() == Some(doc.ctx());
    for it in &syntax.items {
        let (Some(green), Some(source)) = (&it.green, &it.source) else {
            continue;
        };
        if query_holds(doc, it.range, QUERY_HOLD_SCAN).is_some_and(|h| h.is_empty()) {
            continue;
        }
        if same && let Some((source, subs)) = prev.get(it.key, source) {
            map.insert(it.key, source, subs);
            continue;
        }
        let root = SyntaxNode::new_root(green.clone());
        let at = it.range.start();
        let subs: Arc<[RunnableSubquery]> =
            subqueries_of_tree(doc, it.range, &root, it.errors.is_empty())
                .into_iter()
                .map(|s| RunnableSubquery {
                    hold: s.hold - at,
                    unit: s.unit - at,
                })
                .collect();
        map.insert(it.key, source.clone(), subs);
    }
    map
}

impl Passes {
    /// Brings `syntax` up to `doc` (the analysis of `job`) in up to two passes, each published:
    /// the viewport's statements, then (unless the document is large, R-M5-16) every statement.
    ///
    /// ## m5-t18-fr1 (I1): each pass is queued on the pool (`ParsePool::spawn`); its reply is
    /// looked for every [`PASS_POLL`] while the worker waits for the next job, so this executor
    /// thread never waits on a parse: a newer job ends the wait at once ([`PassEnd::NewJob`]) and its analysis starts; the pass,
    /// which asks the jobs channel before each parse, stops at its next statement, and its
    /// result is dropped on the pool.
    ///
    /// ## m5-t24: `l2` follows `syntax`; `folds` are the analysis's of this version (the token
    /// rules' candidates the parser's replace statement by statement).
    async fn run(
        &self,
        jobs: &mut watch::Receiver<Option<Job>>,
        (syntax, l2, subqueries): (
            &mut Arc<DropOnPool<DocSyntax>>,
            &mut Arc<SyntaxL2>,
            &mut Arc<SubqueryMap>,
        ),
        doc: &DocSnapshot,
        job: &Job,
        folds: &Arc<[FoldRange]>,
    ) -> PassEnd {
        let len = doc.text().len();
        let viewport = job.viewport.as_ref().map(|r| {
            let start = r.start.min(len);
            start..r.end.clamp(start, len)
        });
        let only = viewport_only(len, doc.editor_split().statements().count(), job.reduced);
        let mut scopes = Vec::with_capacity(2);
        if let Some(v) = &viewport {
            scopes.push(ParseScope::Within(TextRange::new(
                size(v.start),
                size(v.end),
            )));
        }
        if !only {
            scopes.push(ParseScope::All);
        } else if scopes.is_empty() {
            // A large document before the editor asked for a viewport: the items still follow
            // the split (trees kept), nothing is parsed.
            scopes.push(ParseScope::Nothing);
        }
        let last = scopes.len() - 1;
        for (i, scope) in scopes.into_iter().enumerate() {
            // A newer job is waiting: its analysis goes first (the band reads it).
            match jobs.has_changed() {
                Ok(false) => {}
                Ok(true) => return PassEnd::NewJob,
                Err(_) => return PassEnd::Closed,
            }
            let (tx, rx) = oneshot::channel::<PassResult>();
            let cancel = jobs.clone();
            let old = syntax.clone();
            // ## m5-t24
            let (old_l2, folds) = (l2.clone(), folds.clone());
            // ## m5-t28
            let old_map = subqueries.clone();
            let (doc, cache) = (doc.clone(), self.green.clone());
            let (parsing, pool) = (self.parsing.clone(), self.pool.clone());
            #[cfg(feature = "test-support")]
            let version = job.version;
            let spawned = self.pool.spawn(Box::new(move || {
                debug_assert!(on_big_stack(), "a parse off the big stack (R-M5-25)");
                #[cfg(feature = "test-support")]
                parsing.wait_if_held();
                // Superseded while queued: nothing to do (the worker is not waiting).
                if cancel.has_changed().unwrap_or(true) {
                    return;
                }
                let mut next = DocSyntax::clone(&old);
                // ## m5-t24: `old` (its trees alive) until the L2 is read: a kept tree keeps its
                // L2 by the tree's address.
                let done = contained(&parsing.faults, || {
                    let cancelled = || cancel.has_changed().unwrap_or(true);
                    let stats = reparse_document(&mut next, &doc, &cache, scope, &cancelled);
                    let l2 = highlight::syntax_l2(&doc, &next, &old, &old_l2, &folds);
                    // ## m5-t28: the subquery map, in the same contained step.
                    let map = subquery_map(&doc, &next, &old_map);
                    (stats, l2, map)
                });
                drop(old);
                drop(old_l2);
                let (stats, new_l2) = match done {
                    Some((stats, l2, map)) => (Some(stats), Some((l2, map))),
                    None => (None, None),
                };
                #[cfg(feature = "test-support")]
                if let Some(stats) = stats {
                    parsing.note(SyntaxEvent::Pass {
                        version,
                        thread: std::thread::current().id(),
                        big_stack: on_big_stack(),
                        stats,
                    });
                }
                let result = stats.zip(new_l2).map(|(stats, (l2, map))| {
                    (
                        Arc::new(DropOnPool::new(next, pool)),
                        Arc::new(l2),
                        stats,
                        Arc::new(map),
                    )
                });
                // With the worker gone on, the result comes back here and is dropped on this
                // (big) stack.
                drop(tx.send(result));
            }));
            if spawned.is_err() {
                return PassEnd::Done;
            }
            // The reply is looked at every `PASS_POLL` (`try_recv` registers no waker), never
            // awaited: a pool thread then never wakes a GPUI task (GPUI's test scheduler refuses a
            // wake from a thread it does not drive, which every app test that opens a console
            // would hit). A newer job ends the wait at once.
            let mut rx = rx;
            let reply = loop {
                let tick = (self.wait)(PASS_POLL);
                let changed = std::pin::pin!(jobs.changed());
                match select(tick, changed).await {
                    Either::Left(((), _)) => {}
                    Either::Right((Ok(()), _)) => return PassEnd::NewJob,
                    Either::Right((Err(_), _)) => return PassEnd::Closed,
                }
                match rx.try_recv() {
                    Ok(Some(reply)) => break Ok(reply),
                    Ok(None) => {}
                    Err(oneshot::Canceled) => break Err(oneshot::Canceled),
                }
            };
            let (next, next_l2, stats, next_map) = match reply {
                Ok(Some(done)) => done,
                // A contained panic: nothing is published, and the next pass starts from no
                // trees.
                Ok(None) => {
                    *syntax = Arc::new(DropOnPool::new(DocSyntax::default(), self.pool.clone()));
                    // ## m5-t24
                    *l2 = Arc::new(SyntaxL2::default());
                    // ## m5-t28
                    *subqueries = Arc::new(SubqueryMap::default());
                    return PassEnd::Done;
                }
                // The job saw a newer job before it started: the worker takes it next.
                Err(oneshot::Canceled) => return PassEnd::Done,
            };
            *syntax = next;
            // ## m5-t24
            *l2 = next_l2;
            // ## m5-t28
            *subqueries = next_map;
            // ## m5-t24-fr1: a cancelled pass is kept for the next one, never published: its
            // unparsed statements would drop their roles until the next syntax lands (a newer
            // job is waiting, whose passes publish).
            if stats.cancelled {
                break;
            }
            let published = Syntax {
                version: job.version,
                generation: job.generation,
                viewport_only: only,
                viewport: viewport.clone(),
                complete: i == last && !stats.cancelled,
                syntax: syntax.clone(),
                // ## m5-t24
                l2: l2.clone(),
                // ## m5-t28
                subqueries: subqueries.clone(),
                // ## m5-t39: refined after the passes (`Passes::refine`).
                refined: None,
            };
            if self.out.send(Some(Arc::new(published))).is_err() {
                return PassEnd::Closed;
            }
            #[cfg(feature = "test-support")]
            self.parsing.note(SyntaxEvent::Published {
                version: job.version,
            });
            if stats.cancelled {
                break;
            }
        }
        PassEnd::Done
    }
}

// ## m5-t39-fr1 (I2)
/// A refinement job (run on the refinement thread).
type RefineJob = Box<dyn FnOnce() + Send + 'static>;

/// The process's refinement thread: one big-stack thread that runs the editor-boundary
/// refinements in order (`Passes::refine`). A PostgreSQL check waits there on libpg_query's
/// thread and an own-Strict check parses there (inline: it is a big stack), so no parse-pool
/// thread is ever held by a refinement, and completion, hover and the counted diagnostics lane
/// keep the pool. A stale job answers at once (its version gate), so the queue does not grow
/// behind a busy oracle for long.
fn submit_refinement(job: RefineJob) -> Result<(), ()> {
    type Queue = std::sync::Mutex<std::sync::mpsc::Sender<RefineJob>>;
    static QUEUE: std::sync::OnceLock<Queue> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<RefineJob>();
        // Without the thread every send fails and nothing is refined (fail closed: the
        // provisional split stands).
        let _ = sql_text::stack::spawn_big_stack("hacivat-refine".into(), move || {
            while let Ok(job) = rx.recv() {
                // ## m5-t39-fr2 (F3): a panicking job ends only itself (its answer's sender
                // drops: the refinement fails closed, the provisional split stands); the
                // thread lives on for every later refinement of the process.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            }
        });
        std::sync::Mutex::new(tx)
    });
    queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .send(job)
        .map_err(|_| ())
}

// ## m5-t39 (Task 46's wiring; SPLIT-03 steps 4-5, R-M5-30)
impl Passes {
    /// Refines the editor items' heuristic boundaries of `doc` (the analysis of `job`) when its
    /// editor split has any (`sql_split::refine`), on the pool: libpg_query on PostgreSQL with
    /// `standard_conforming_strings` on (the `## m5-t46-fr1` m4 carry: off, it answers
    /// `Unavailable` itself), the own Strict parser on MySQL, MariaDB and SQLite. The answer is
    /// published (with the version's last syntax) only while the job's version is current
    /// (`Refined::if_current`) and no newer job waits; the worker never waits on it (polled as
    /// a pass is).
    async fn refine(
        &self,
        jobs: &mut watch::Receiver<Option<Job>>,
        doc: &DocSnapshot,
        job: &Job,
    ) -> PassEnd {
        let Some((document, current)) = self.refine.clone() else {
            return PassEnd::Done;
        };
        if !self.refine_on.load(Ordering::Relaxed) {
            return PassEnd::Done;
        }
        let cuts = doc
            .editor_split()
            .diagnostics
            .iter()
            .any(|d| d.code == sql_split::DiagCode::MissingSemicolonSuspected);
        let base = self.out.borrow().clone();
        let Some(base) =
            base.filter(|b| (b.version, b.generation) == (job.version, job.generation))
        else {
            return PassEnd::Done;
        };
        if !cuts {
            // Nothing to judge: a refinement of an older version no longer stands.
            return PassEnd::Done;
        }
        let ctx = *doc.ctx();
        let pg = matches!(ctx.id, sql_dialect::DialectId::Postgres);
        if pg && !ctx.modes.standard_conforming_strings {
            return PassEnd::Done;
        }
        if !pg
            && !matches!(
                ctx.id,
                sql_dialect::DialectId::MySql
                    | sql_dialect::DialectId::MariaDb
                    | sql_dialect::DialectId::Sqlite
            )
        {
            return PassEnd::Done;
        }
        let (tx, rx) = oneshot::channel::<Option<Refinement>>();
        let (snap, pool, version, generation) =
            (doc.clone(), self.pool.clone(), job.version, job.generation);
        let parsing = self.parsing.clone();
        // ## m5-t39-fr1 (I2): on the refinement thread, never a pool thread (a PG check waits on
        // libpg_query's thread, outside the host's counted Background lane).
        let spawned = submit_refinement(Box::new(move || {
            debug_assert!(on_big_stack(), "a refinement off the big stack (R-M5-25)");
            let at = sql_split::refine::DocVersion {
                current: current.clone(),
                version,
            };
            if at.is_stale() {
                return;
            }
            let done = contained(&parsing.faults, || {
                let refined = if pg {
                    let oracle = sql_oracle_pg::split_check::PgSplitOracle::new(document, at);
                    sql_split::refine::refine(&snap, version, &oracle)
                } else {
                    let oracle =
                        sql_parser::split_check::OwnStrictOracle::new(ctx, &pool).at_version(at);
                    sql_split::refine::refine(&snap, version, &oracle)
                };
                let current = current.load(std::sync::atomic::Ordering::SeqCst);
                refined.if_current(current).map(|r| Refinement {
                    version,
                    generation,
                    spans: statements::spans_of(&snap, &r.items),
                    confirmed: r
                        .confirmed
                        .iter()
                        .map(|c| usize::from(c.start())..usize::from(c.end()))
                        .collect(),
                })
            });
            drop(tx.send(done.flatten()));
        }));
        if spawned.is_err() {
            return PassEnd::Done;
        }
        let mut rx = rx;
        let reply = loop {
            let tick = (self.wait)(PASS_POLL);
            let changed = std::pin::pin!(jobs.changed());
            match select(tick, changed).await {
                Either::Left(((), _)) => {}
                Either::Right((Ok(()), _)) => return PassEnd::NewJob,
                Either::Right((Err(_), _)) => return PassEnd::Closed,
            }
            match rx.try_recv() {
                Ok(Some(reply)) => break reply,
                Ok(None) => {}
                Err(oneshot::Canceled) => return PassEnd::Done,
            }
        };
        // Only for the version still current, with no newer job waiting.
        let Some(refined) = reply else {
            return PassEnd::Done;
        };
        match jobs.has_changed() {
            Ok(false) => {}
            Ok(true) => return PassEnd::NewJob,
            Err(_) => return PassEnd::Closed,
        }
        let published = Syntax {
            version: base.version,
            generation: base.generation,
            viewport_only: base.viewport_only,
            viewport: base.viewport.clone(),
            complete: base.complete,
            syntax: base.syntax.clone(),
            l2: base.l2.clone(),
            subqueries: base.subqueries.clone(),
            refined: Some(Arc::new(refined)),
        };
        if self.out.send(Some(Arc::new(published))).is_err() {
            return PassEnd::Closed;
        }
        PassEnd::Done
    }
}

/// A selection preview too long to resolve on the UI thread (review I1): the question, and the
/// analysis it is asked of.
#[derive(Debug, Clone)]
pub(crate) struct PreviewJob {
    pub key: PreviewKey,
    pub doc: DocSnapshot,
    // ## m5-t00a (PF-6)
    /// The analysis's other readings (an unknown context; else empty).
    pub variants: Arc<[DocSnapshot]>,
}

/// The preview loop: answers the newest preview job (latest wins) until either channel closes.
/// The answer is the connected one; the service draws it neutral when offline.
pub(crate) async fn previews(
    mut jobs: watch::Receiver<Option<PreviewJob>>,
    out: watch::Sender<Option<(PreviewKey, ExecPreview)>>,
    faults: Arc<Faults>,
) {
    loop {
        let job = jobs.borrow_and_update().clone();
        if let Some(job) = job {
            let k = &job.key;
            // ## m5-t00a (PF-6): every reading of an unknown context must agree.
            let answer = contained(&faults, || {
                preview_alike(
                    &job.doc,
                    &job.variants,
                    &k.at,
                    k.action,
                    true,
                    k.remembered,
                    &k.policy,
                )
            });
            if let Some(answer) = answer
                && out.send(Some((job.key.clone(), answer))).is_err()
            {
                return;
            }
        }
        if jobs.changed().await.is_err() {
            return;
        }
    }
}

// ## m3b-t05-incremental fix round 1 (M2): the worker's incremental path, directly.
#[cfg(test)]
mod tests {
    use sql_dialect::DialectId;

    use super::*;

    // ## m5-t39-fr2 (F3)
    /// A panicking refinement job ends only itself: the refinement thread runs the next one.
    #[test]
    fn a_panicking_refinement_job_leaves_the_thread_running() {
        assert!(
            submit_refinement(Box::new(|| panic!("a refinement job panics (scripted)"))).is_ok()
        );
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(
            submit_refinement(Box::new(move || {
                let _ = tx.send(on_big_stack());
            }))
            .is_ok(),
            "the queue still takes jobs"
        );
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(30)),
            Ok(true),
            "the next job ran, on the big stack"
        );
    }

    fn apply(old: &str, edit: &TextEdit) -> String {
        let mut s = old.to_owned();
        edit.apply(&mut s).unwrap();
        s
    }

    /// The edit `change_between` finds turns `old` into `new`, on character boundaries.
    fn check(old: &str, new: &str) {
        let buffer = TextBuffer::from_str(new);
        match change_between(old, &buffer) {
            None => assert_eq!(old, new),
            Some(e) => assert_eq!(apply(old, &e), new, "{e:?}"),
        }
    }

    #[test]
    fn change_between_finds_the_one_changed_range() {
        check("", "");
        check("SELECT 1;", "SELECT 1;");
        assert!(change_between("SELECT 1;", &TextBuffer::from_str("SELECT 1;")).is_none());
        check("", "SELECT 1;");
        check("SELECT 1;", "");
        check("SELECT 1;", "DROP TABLE t;");
        let e = change_between("SELECT 1;", &TextBuffer::from_str("SELECT 12;")).unwrap();
        assert_eq!(
            (e.delete, e.insert.as_str()),
            (TextRange::new(size(8), size(8)), "2")
        );
        // A change between two multi-byte characters that share their lead byte stays on
        // character boundaries.
        check("'ş'", "'ğ'");
        check("ş", "ğ");
    }

    #[test]
    fn change_between_over_a_rope_of_many_chunks() {
        // Multi-byte characters everywhere, so chunk edges fall next to them; edits, then the
        // undo that brings the text back.
        let base: String = (0..4_000)
            .map(|i| format!("SELECT 'çğİş{i}' AS ı;\n"))
            .collect();
        let buffer = TextBuffer::from_str(&base);
        assert!(buffer.chunks_in(0..buffer.len_bytes()).count() > 8);
        let mut seed = 7u64;
        let mut next = |n: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as usize) % n.max(1)
        };
        for _ in 0..200 {
            let mut a = next(base.len());
            while !base.is_char_boundary(a) {
                a -= 1;
            }
            let mut b = (a + next(40)).min(base.len());
            while !base.is_char_boundary(b) {
                b -= 1;
            }
            let ins = ["", "x", "ç", "İı", "\n", "'"][next(6)];
            let new = format!("{}{ins}{}", &base[..a], &base[b..]);
            check(&base, &new);
            check(&new, &base);
        }
    }

    fn job(version: u64, generation: u64, text: &str) -> Job {
        Job {
            version,
            generation,
            buffer: TextBuffer::from_str(text),
            ctx: DialectCtx::new(DialectId::Postgres, None),
            flavor: ClientFlavor::Psql,
            variants: Arc::from([]),
            // ## m5-t18
            viewport: None,
            reduced: false,
        }
    }

    #[test]
    fn the_kept_document_is_brought_up_to_each_job() {
        let texts = [
            "SELECT 1;\nSELECT 2;\n".repeat(300),
            format!("{}SELECT 3;\n", "SELECT 1;\nSELECT 2;\n".repeat(300)),
            format!(
                "\\set x 'a\n{}SELECT 3;\n",
                "SELECT 1;\nSELECT 2;\n".repeat(300)
            ),
            "SELECT 'open\n".to_owned(),
        ];
        let mut kept = None;
        for (i, text) in texts.iter().enumerate() {
            // The context generation changes once, before the last job.
            let generation = u64::from(i == texts.len() - 1);
            let (a, k) = analyse_from(kept, &job(i as u64, generation, text));
            let fresh = SqlDocument::new(text.clone(), *a.doc.ctx(), a.doc.flavor());
            assert_eq!(a.doc.text(), text.as_str());
            assert_eq!(a.doc.lexed(), fresh.lexed());
            assert_eq!(a.doc.editor_split(), fresh.snapshot().editor_split());
            assert_eq!(a.doc.execution_split(), fresh.snapshot().execution_split());
            // Applied (a later revision), not rebuilt, while the generation is the same.
            let applied = i > 0 && i < texts.len() - 1;
            assert_eq!(k.doc.revision() > 0, applied, "job {i}");
            kept = Some(k);
        }
    }
}
