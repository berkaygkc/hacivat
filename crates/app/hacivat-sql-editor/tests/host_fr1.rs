//! ## m5-t36-fr1: the review's fixes. Chunked passes never starve each other or store an empty
//! list (I1, the reviewer's hostile probes kept); a dropped service frees its files (I3); a
//! panicking write resets the host instead of ending it; a closed document gets nothing; a
//! completion answer survives an edit far from its replace range.

mod support;

use std::sync::Arc;
// ## m5-t39 (named exception): the readers take the document\'s libpg_query oracle.
use sql_ide::diagnostics::PgFirstError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui::TestAppContext;
use hacivat_sql_editor::{
    AnalysisHost, CatalogSource, ConnectionBinding, Readers, SqlLanguageService,
};
use hacivat_ui_editor::{DocId, LanguageService};
use sql_catalog::lookup::Lookup;
use sql_catalog::types::{
    ColumnInfo, FkEdge, FnSig, Name, RelInfo, RelRef, SchemaInfo, SettingInfo, TypeInfo,
};
use sql_catalog::{CatalogView, EmptyCatalog};
use sql_ide::Trigger;
use sql_ident::key::{DialectId, IdentCtx, IdentKey};
use sql_sema::{Analysis, Cancelled, FileId};
use sql_syntax::Diag;
use sql_text::TextRange;
use support::lang::{
    LDoc, ident_completion, pass_fake, replies, span, wait_until, word_diagnostics,
};
use support::pg;

/// A chunk read that takes ~40 ms and checks salsa's cancellation while it works (as a real
/// sema pass over 2,000 statements does). The reviewer's probe.
fn slow_diagnostics(
    a: &Analysis,
    f: FileId,
    range: TextRange,
    _: Option<&dyn PgFirstError>,
) -> Result<Vec<Diag>, Cancelled> {
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(5));
        a.statement_ranges(f)?;
    }
    word_diagnostics(a, f, range, None)
}

fn count(d: &LDoc, code: &str) -> usize {
    d.diags().iter().filter(|(_, c)| c == code).count()
}

/// I1: three chunked passes (15,000 and twice 9,000 statements, both stages each) on the app's
/// 4-thread host: every sweep waits until no reader is in flight, so no chunk is cancelled by
/// another pass's sweep, and every document ends with all its diagnostics (never an empty
/// list from a pass that gave up).
#[gpui::test]
fn concurrent_chunked_passes_end_with_full_diagnostics(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(4));
    let svc = SqlLanguageService::with_host(host.clone());
    svc.set_fast_budget(Duration::MAX);
    svc.set_readers(Readers {
        diagnostics: slow_diagnostics,
        ..Readers::default()
    });
    let text = |n: usize| -> String { (0..n).map(|i| format!("SELECT bad{i} oops;\n")).collect() };
    let docs = [
        LDoc::open_on(cx, svc.clone(), DocId(7), &text(15_000), pg(), |_| {}),
        LDoc::open_on(cx, svc.clone(), DocId(8), &text(9_000), pg(), |_| {}),
        LDoc::open_on(cx, svc.clone(), DocId(9), &text(9_000), pg(), |_| {}),
    ];
    let want = [15_000, 9_000, 9_000];
    let until = Instant::now() + Duration::from_secs(120);
    // ## m5-t36-fr2 (9): which stages of which document landed in full so far.
    let mut full = [[false; 2]; 3];
    loop {
        pass_fake(cx, 20);
        let got: Vec<(usize, usize)> = docs
            .iter()
            .map(|d| (count(d, "fake.bad"), count(d, "fake.oops")))
            .collect();
        // Never an empty (or smaller) list once a stage landed in full.
        for (i, (g, w)) in got.iter().zip(want).enumerate() {
            for (k, n) in [g.0, g.1].into_iter().enumerate() {
                assert!(
                    !full[i][k] || n == w,
                    "document {i} stage {k} fell from {w} to {n}"
                );
                full[i][k] |= n == w;
            }
        }
        if got.iter().zip(want).all(|(g, w)| *g == (w, w)) {
            break;
        }
        assert!(
            Instant::now() < until,
            "diagnostics never landed in full: {got:?}, reads {:?}, sweeps {}",
            host.reads(),
            host.sweeps()
        );
    }
    assert!(host.sweeps() >= 6, "the passes swept between their chunks");
    assert_eq!(
        host.reads().1,
        0,
        "no chunk was cancelled by another pass's sweep (no edits were made)"
    );
    assert_eq!(host.gave_up(), 0);
}

/// I1: a pass that gives up (cancelled by writes again and again) keeps what is shown.
#[gpui::test]
fn a_pass_that_gives_up_keeps_the_shown_diagnostics(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(2));
    let d = LDoc::open(cx, &host, "SELECT bad FROM t;", pg());
    d.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    d.wait_diags(cx, "shown", |x| x.len() == 1);
    // Every later pass is cancelled by writes: a panicking-free reader that always answers
    // `PendingWrite` stands for that.
    fn always_cancelled(
        _: &Analysis,
        _: FileId,
        _: TextRange,
        _: Option<&dyn PgFirstError>,
    ) -> Result<Vec<Diag>, Cancelled> {
        Err(Cancelled::PendingWrite)
    }
    d.svc.set_readers(Readers {
        diagnostics: always_cancelled,
        ..Readers::default()
    });
    let (_, retries) = host.reads();
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    wait_until(cx, "the passes gave up", || host.reads().1 >= retries + 10);
    pass_fake(cx, 1_000);
    assert_eq!(d.diags().len(), 1, "what was shown stays: {:?}", d.diags());
    // ## m5-t36-fr2 (9): the re-asks stop after `DIAG_RETRIES` (3) per stage: each pass is
    // one read and 5 re-issues, so both stages make 2 x (1 + 3) passes, 48 reads in all.
    let (reads, _) = host.reads();
    pass_fake(cx, 2_000);
    assert_eq!(host.reads().0, reads, "no more re-asks");
    assert_eq!(
        host.gave_up(),
        8,
        "two stages, the first pass and three re-asks each"
    );
    // An edit starts the count again (8).
    let mut d = d;
    d.edit(cx, 0..0, " ");
    wait_until(cx, "the edit's passes gave up too", || host.gave_up() >= 16);
}

/// I3: a dropped service closes its documents on the host and ends their bindings.
#[gpui::test]
fn dropping_a_service_frees_its_files(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(2));
    for round in 0..3 {
        let svc = SqlLanguageService::with_host(host.clone());
        let a = LDoc::open_on(cx, svc.clone(), DocId(1), "SELECT 1;", pg(), |_| {});
        let s = svc.clone();
        let b = LDoc::open_on(cx, svc.clone(), DocId(2), "SELECT 2;", pg(), move |cx| {
            let binding = ConnectionBinding {
                profile: Arc::from("p"),
                source: CatalogSource::Fixed(Arc::new(EmptyCatalog::new(IdentCtx::new(
                    DialectId::Postgres,
                )))),
                session: None,
            };
            s.set_connection(DocId(2), Some(binding), cx);
        });
        wait_until(cx, "both open", || host.open_files() == 2);
        drop((a, b, svc));
        cx.run_until_parked();
        wait_until(cx, "the files are closed", || host.open_files() == 0);
        assert_eq!(host.open_files(), 0, "round {round}");
        // ## m5-t36-fr2 (9): and the binding is released.
        wait_until(cx, "the binding is released", || host.open_bridges() == 0);
    }
}

/// A view whose `generation` panics once when armed: the host's next catalog write panics.
struct Trap {
    inner: EmptyCatalog,
    armed: AtomicBool,
    generation: u64,
}

impl CatalogView for Trap {
    fn generation(&self) -> u64 {
        if self.armed.swap(false, Ordering::SeqCst) {
            panic!("a catalog that panics in a write");
        }
        self.generation
    }
    fn ident_ctx(&self) -> &IdentCtx {
        self.inner.ident_ctx()
    }
    fn schemas(&self) -> Lookup<Arc<[SchemaInfo]>> {
        self.inner.schemas()
    }
    fn relation(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<RelInfo> {
        self.inner.relation(schema, name)
    }
    fn relations(&self, schema: &IdentKey) -> Lookup<Arc<[RelInfo]>> {
        self.inner.relations(schema)
    }
    fn columns(&self, rel: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        self.inner.columns(rel)
    }
    fn functions(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        self.inner.functions(schema, name)
    }
    fn functions_in(&self, schema: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        self.inner.functions_in(schema)
    }
    fn types(&self, schema: &IdentKey) -> Lookup<Arc<[TypeInfo]>> {
        self.inner.types(schema)
    }
    fn foreign_keys(&self, rel: &RelRef) -> Lookup<Arc<[FkEdge]>> {
        self.inner.foreign_keys(rel)
    }
    fn virtual_fks(&self, rel: &RelRef) -> Arc<[FkEdge]> {
        self.inner.virtual_fks(rel)
    }
    fn databases(&self) -> Lookup<Arc<[Name]>> {
        self.inner.databases()
    }
    fn settings(&self) -> Lookup<Arc<[SettingInfo]>> {
        self.inner.settings()
    }
    fn row_estimate(&self, rel: &RelRef) -> Option<u64> {
        self.inner.row_estimate(rel)
    }
}

/// A catalog that panics when bound fails its binding; the host and the reads go on.
#[gpui::test]
fn a_catalog_that_panics_when_bound_fails_its_binding(cx: &mut TestAppContext) {
    hacivat_sql_editor::install_quiet_panic_hook();
    let host = Arc::new(AnalysisHost::new(2));
    let d = LDoc::open(cx, &host, "SELECT bad FROM t;", pg());
    d.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    d.wait_diags(cx, "before", |x| x.len() == 1);
    let bind = |generation: u64, armed: bool| ConnectionBinding {
        profile: Arc::from("p"),
        source: CatalogSource::Fixed(Arc::new(Trap {
            inner: EmptyCatalog::new(IdentCtx::new(DialectId::Postgres)),
            armed: AtomicBool::new(armed),
            generation,
        })),
        session: None,
    };
    cx.update(|cx| d.svc.set_connection(d.doc, Some(bind(1, true)), cx));
    // ## m5-t36-fr2 (1, 9): the binding that panicked is lost and says so; the file is kept.
    wait_until(cx, "the binding failed", || {
        d.svc.status(d.doc).catalog == hacivat_ui_editor::CatalogFreshness::Failed
    });
    // ## m5-t36-fr3 (minor 2, named change): the catalog panicked while its view was read,
    // before the database was touched: the binding fails and nothing is made again (the
    // reset after a panicking write is `host_fr3`'s `an_open_that_always_panics_…` and
    // `host_fr2`'s `a_rebuild_failure_drops_only_what_panics`).
    assert_eq!(host.resets(), 0);
    assert_eq!(host.open_bridges(), 0);
    assert_eq!(host.open_files(), 1);
    // The host lives on: an edit and a new pass land.
    let mut d = d;
    d.edit(cx, 0..0, "SELECT bad;\n");
    d.wait_diags(cx, "after", |x| x.len() == 2);
    assert_eq!(host.open_files(), 1);
}

/// A request for a document closed before its answer lands: no listener call, nothing left.
/// (The reviewer's probe.)
#[gpui::test]
fn a_closed_document_gets_nothing(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(2));
    let svc = SqlLanguageService::with_host(host.clone());
    svc.set_fast_budget(Duration::MAX);
    svc.set_readers(Readers {
        diagnostics: slow_diagnostics,
        ..Readers::default()
    });
    let a = LDoc::open_on(cx, svc.clone(), DocId(7), "SELECT bad;", pg(), |_| {});
    let called = std::rc::Rc::new(std::cell::Cell::new(0));
    let c = called.clone();
    svc.on_diagnostics(a.doc, std::rc::Rc::new(move |_| c.set(c.get() + 1)));
    pass_fake(cx, 2);
    svc.close(a.doc);
    pass_fake(cx, 400);
    assert_eq!(called.get(), 0);
    assert!(a.diags().is_empty());
    wait_until(cx, "closed on the host", || host.open_files() == 0);
}

/// UI-EDIT-03 test 6: an edit away from the replace range keeps a completion answer (mapped);
/// an edit inside it drops it.
#[gpui::test]
fn a_far_edit_keeps_the_completion_answer(cx: &mut TestAppContext) {
    let text = "SELECT * FROM us;\nSELECT 2;";
    let host = Arc::new(AnalysisHost::new(2));
    let mut d = LDoc::open(cx, &host, text, pg());
    d.svc.set_readers(Readers {
        completion: ident_completion,
        ..Readers::default()
    });
    let got = replies();
    let g = got.clone();
    let v0 = d.version();
    cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v0,
            16,
            Trigger::Typing,
            Box::new(move |a, _| g.borrow_mut().push(a)),
            cx,
        )
    });
    std::thread::sleep(Duration::from_millis(300));
    // Far below the replace range (14..16).
    let end = d.text().len();
    d.edit(cx, end..end, " -- later");
    wait_until(cx, "the mapped answer", || !got.borrow().is_empty());
    let a = got.borrow()[0].clone();
    assert_eq!(a.version, d.version());
    assert_eq!(span(a.list.replace_range), 14..16);
    // An edit inside the range drops a later answer.
    let got = replies();
    let g = got.clone();
    let v1 = d.version();
    cx.update(|cx| {
        d.svc.complete(
            d.doc,
            v1,
            16,
            Trigger::Typing,
            Box::new(move |a, _| g.borrow_mut().push(a)),
            cx,
        )
    });
    std::thread::sleep(Duration::from_millis(300));
    d.edit(cx, 15..15, "x");
    pass_fake(cx, 100);
    assert!(got.borrow().is_empty(), "{:?}", got.borrow());
}
