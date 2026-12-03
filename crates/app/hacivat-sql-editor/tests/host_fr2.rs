//! ## m5-t36-fr2: the re-review's probes as tests. A rebuild that panics drops only what
//! panics (a failed catalog says so; files are kept or opened again); while a sweep is
//! pending no read starts, so a stream of hovers never postpones it (R-M5-89); an explicit
//! completion whose reads give up still answers.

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
use sql_ide::{CompletionConfig, CompletionList, HoverInfo, Trigger};
use sql_ident::key::{DialectId, IdentCtx, IdentKey};
use sql_sema::{Analysis, Cancelled, FileId};
use sql_text::TextSize;
use support::lang::{LDoc, pass_fake, replies, wait_until, word_diagnostics};
use support::pg;

struct Trap {
    inner: EmptyCatalog,
    armed: Arc<AtomicBool>,
    generation: u64,
}

impl CatalogView for Trap {
    fn generation(&self) -> u64 {
        if self.armed.swap(false, Ordering::SeqCst) {
            panic!("probe: a catalog that panics in a write");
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

fn bind(armed: Arc<AtomicBool>, generation: u64) -> ConnectionBinding {
    ConnectionBinding {
        profile: Arc::from("p"),
        source: CatalogSource::Fixed(Arc::new(Trap {
            inner: EmptyCatalog::new(IdentCtx::new(DialectId::Postgres)),
            armed,
            generation,
        })),
        session: None,
    }
}

/// The reviewer's probe 1: a rebuild that panics (a bound catalog that panics when it is written
/// again) drops that binding only; every console's file is kept, and an unrelated, unbound
/// console gets its diagnostics after the reset.
#[gpui::test]
fn a_rebuild_failure_drops_only_what_panics(cx: &mut TestAppContext) {
    hacivat_sql_editor::install_quiet_panic_hook();
    let host = Arc::new(AnalysisHost::new(2));
    let mut b = LDoc::open(cx, &host, "SELECT bad FROM t;", pg());
    b.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    cx.update(|cx| b.svc.refresh(b.doc, cx));
    b.wait_diags(cx, "b shown", |x| x.len() == 1);

    let a = LDoc::open(cx, &host, "SELECT 1;", pg());
    let a_arm = Arc::new(AtomicBool::new(false));
    cx.update(|cx| {
        a.svc
            .set_connection(a.doc, Some(bind(a_arm.clone(), 1)), cx)
    });
    pass_fake(cx, 50);
    // A's catalog misbehaves from now on (its next write panics).
    a_arm.store(true, Ordering::SeqCst);

    let c = LDoc::open(cx, &host, "SELECT 2;", pg());
    cx.update(|cx| {
        c.svc
            .set_connection(c.doc, Some(bind(Arc::new(AtomicBool::new(true)), 2)), cx)
    });
    // ## m5-t36-fr3 (minor 2, named change): C's catalog panics while its view is read,
    // before the database is touched: its binding fails without a reset. A reset is made by a
    // file whose open panics (it is the one file lost); its rebuild meets A's catalog.
    host.panic_on_open(Some("PANIC_ON_OPEN"));
    let x = LDoc::open(cx, &host, "SELECT 3; -- PANIC_ON_OPEN", pg());
    wait_until(cx, "reset", || host.resets() >= 1);
    pass_fake(cx, 100);
    assert_eq!(host.open_files(), 3, "every other console's file is kept");
    // Both bindings that panicked failed (A's when the rebuild wrote it, C's when bound).
    for d in [&a, &c] {
        wait_until(cx, "the binding failed", || {
            d.svc.status(d.doc).catalog == hacivat_ui_editor::CatalogFreshness::Failed
        });
    }
    assert_eq!(host.open_bridges(), 0);
    b.edit(cx, 0..0, "SELECT bad;\n");
    b.wait_diags(cx, "B's new diagnostics land", |x| x.len() == 2);
    drop((a, c, x));
}

/// A bind whose catalog panics when it is first written: the binding fails (`Failed`), the
/// host lives on and the document keeps its diagnostics.
#[gpui::test]
fn a_bind_that_panics_ends_failed(cx: &mut TestAppContext) {
    hacivat_sql_editor::install_quiet_panic_hook();
    let host = Arc::new(AnalysisHost::new(2));
    let mut d = LDoc::open(cx, &host, "SELECT bad FROM t;", pg());
    d.svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        ..Readers::default()
    });
    cx.update(|cx| {
        d.svc
            .set_connection(d.doc, Some(bind(Arc::new(AtomicBool::new(true)), 1)), cx)
    });
    wait_until(cx, "Failed", || {
        d.svc.status(d.doc).catalog == hacivat_ui_editor::CatalogFreshness::Failed
    });
    assert_eq!(host.open_bridges(), 0);
    assert_eq!(host.open_files(), 1);
    d.edit(cx, 0..0, "SELECT bad;\n");
    d.wait_diags(cx, "diagnostics after the failed bind", |x| x.len() == 2);
}

fn slow_hover(
    a: &Analysis,
    f: FileId,
    _at: TextSize,
    _: Option<&dyn PgFirstError>,
) -> Result<Option<HoverInfo>, Cancelled> {
    // ~40 ms, checking cancellation like a real reader.
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(5));
        a.statement_ranges(f)?;
    }
    Ok(None)
}

/// The reviewer's probe 2 (R-M5-89): a steady stream of hover requests (one every ~20 ms, each
/// read ~40 ms) on one document; while a sweep is pending no read starts, so the chunked pass
/// of a 3,000-statement document lands while the stream still runs.
#[gpui::test]
fn a_hover_stream_never_postpones_the_sweep(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(4));
    let svc = SqlLanguageService::with_host(host.clone());
    svc.set_fast_budget(Duration::MAX);
    svc.set_readers(Readers {
        diagnostics: word_diagnostics,
        hover: slow_hover,
        ..Readers::default()
    });
    let h = LDoc::open_on(cx, svc.clone(), DocId(1), "SELECT a FROM t;", pg(), |_| {});
    pass_fake(cx, 50);
    let text: String = (0..3_000).map(|i| format!("SELECT bad{i};\n")).collect();
    let mut d: Option<LDoc> = None;
    let until = Instant::now() + Duration::from_secs(3);
    let mut sweeps_during = 0;
    let mut i = 0;
    while Instant::now() < until {
        let v = h.version();
        cx.update(|cx| {
            svc.hover_info(h.doc, v, 8, Box::new(|_, _| {}), cx);
        });
        if i == 5 {
            d = Some(LDoc::open_on(
                cx,
                svc.clone(),
                DocId(2),
                &text,
                pg(),
                |_| {},
            ));
            sweeps_during = host.sweeps();
        }
        i += 1;
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    let d = d.expect("opened");
    let during = d.diags().iter().filter(|(_, c)| c == "fake.bad").count();
    assert!(
        host.sweeps() > sweeps_during,
        "a sweep ran during the stream"
    );
    assert_eq!(
        during, 3_000,
        "the chunked pass landed during the hover stream"
    );
}

fn gives_up(
    _: &Analysis,
    _: FileId,
    _: TextSize,
    _: Trigger,
    _: &CompletionConfig,
) -> Result<CompletionList, Cancelled> {
    Err(Cancelled::PendingWrite)
}

/// An explicit invoke whose reads give up answers as a timeout does ("No suggestions (timed
/// out)"); typing gets no answer.
#[gpui::test]
fn an_invoked_completion_that_gives_up_still_answers(cx: &mut TestAppContext) {
    let host = Arc::new(AnalysisHost::new(2));
    let d = LDoc::open(cx, &host, "SELECT * FROM us", pg());
    d.svc.set_readers(Readers {
        completion: gives_up,
        ..Readers::default()
    });
    pass_fake(cx, 50);
    for (trigger, answered) in [(Trigger::Invoked, true), (Trigger::Typing, false)] {
        let got = replies();
        let g = got.clone();
        let v = d.version();
        let gave_up = host.gave_up();
        cx.update(|cx| {
            d.svc.complete(
                d.doc,
                v,
                16,
                trigger,
                Box::new(move |a, _| g.borrow_mut().push(a)),
                cx,
            )
        });
        wait_until(cx, "the reads gave up", || host.gave_up() > gave_up);
        pass_fake(cx, 20);
        assert_eq!(!got.borrow().is_empty(), answered, "{trigger:?}");
        if answered {
            let a = got.borrow()[0].clone();
            assert!(a.timed_out && a.list.items.is_empty(), "{a:?}");
        }
    }
}
