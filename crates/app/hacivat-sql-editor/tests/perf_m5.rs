//! M5 Task 43, P1 over M4's `SnapshotView` (A-22, CL-22): keystroke → `CompletionList`, p95
//! over 1,000 requests at random identifier positions of the 1 MB seed-schema PostgreSQL file,
//! against a 160,000-column catalog published into `hacivat_meta::snapshot::Catalog` and read
//! through `SnapshotView` exactly as the catalog bridge builds it (`CatalogSource::Live`), in
//! Playground and Script mode. < 20 ms. The request is `sql-ide`'s `perf_m5` one (the edit
//! written, a snapshot, completion at the caret; the original text written back and split
//! untimed).
//!
//! P6 over the same catalog: from the published snapshot to the first completion list < 1 s.
//! `#[ignore = "perf"]`, `HACIVAT_PERF=1`, `--release`.

#[path = "../../../sql/sql-testkit/src/perf.rs"]
#[allow(dead_code, reason = "the shared perf helpers; this file uses some")]
mod perf;

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use hacivat_meta::ids::NsKey;
use hacivat_meta::kind::ObjectKind;
use hacivat_meta::name::{DialectId as MetaDialect, FoldRule, IdentCtx, Name};
use hacivat_meta::namespace::{Level, NamespaceSnapshot, NsMeta, Obj, Subtree, Watermark};
use hacivat_meta::props::{ColumnProps, Props, TableProps};
use hacivat_meta::search_path::SearchPath;
use hacivat_meta::snapshot::{Catalog, CatalogChange, ContainerKey, Flavor, LoadState, ServerFacts};
use hacivat_meta::view::SnapshotView;
use perf::{Budget, Rng, SEED_TABLES, Stats, emit, perf_enabled, seed_workload};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::{CompletionConfig, Trigger, completions};
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_text::{TextRange, TextSize};

const F: FileId = FileId(0);
const C: ConnId = ConnId(0);
const DB: &str = "app";

fn loaded(level: Level) -> LoadState {
    LoadState::Loaded {
        level,
        at: SystemTime::UNIX_EPOCH,
        watermark: Watermark::None,
        stale: false,
    }
}

fn table(name: &str, columns: &[String]) -> Subtree {
    let root =
        Obj::new(ObjectKind::Table, name).with_props(Props::Table(Arc::new(TableProps::default())));
    let raw_type: Name = Arc::from("integer");
    let mut t = Subtree::with_capacity(root, columns.len() + 1);
    for (i, c) in columns.iter().enumerate() {
        t.add(
            t.root(),
            Obj::new(ObjectKind::Column, c.as_str()).with_props(Props::Column(Arc::new(
                ColumnProps {
                    ordinal: i as u32 + 1,
                    raw_type: raw_type.clone(),
                    nullable: true,
                    ..Default::default()
                },
            ))),
        );
    }
    t
}

/// `app.public`: the seed tables and 16,000 tables of 10 columns (160,000 columns), published
/// at `Structure`, and the view the bridge reads it through.
fn snapshot_view() -> SnapshotView {
    let ctx = IdentCtx {
        encoding: Some(Arc::from("UTF8")),
        ..IdentCtx::new(MetaDialect::Postgres)
    };
    let catalog = Catalog::new(Arc::new(ServerFacts::new(Flavor::Postgres, ctx)));
    let publisher = catalog.publisher().expect("the writer");
    let mut tree = Subtree::new(Obj::new(ObjectKind::Schema, "public"));
    for (t, cols) in SEED_TABLES {
        let cols: Vec<String> = cols.iter().map(|c| (*c).to_string()).collect();
        let r = tree.root();
        tree.graft_under(r, table(t, &cols));
    }
    for t in 0..16_000usize {
        let cols: Vec<String> = (0..10)
            .map(|c| match c {
                0 => "id".to_string(),
                1 => format!("t{}_id", (t + 1) % 16_000),
                _ => format!("c{c}_of_{t}"),
            })
            .collect();
        let r = tree.root();
        tree.graft_under(r, table(&format!("t{t}"), &cols));
    }
    let key = NsKey::schema([DB, "public"]);
    let ns = NamespaceSnapshot::build(
        key.clone(),
        Flavor::Postgres,
        FoldRule::Exact,
        NsMeta::default(),
        tree,
    )
    .expect("a valid namespace");
    publisher
        .publish(vec![
            CatalogChange::SetState(ContainerKey::Namespace(key.clone()), loaded(Level::Structure)),
            CatalogChange::Put(Arc::new(ns)),
            CatalogChange::SetState(ContainerKey::schema_list(None), loaded(Level::Names)),
        ])
        .expect("published");
    SnapshotView::new(catalog.current())
        .with_search_path(SearchPath::exact(Some(Name::from(DB)), [key]))
}

fn big<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack(name.into(), f)
        .unwrap()
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn ts(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap())
}

fn over_snapshot_view(mode: ResolveMode, name: &'static str) {
    let (stats, extra) = big(name, move || {
        let view = Arc::new(snapshot_view());
        let w = seed_workload(DialectId::Postgres, 1 << 20, 43);
        let mut db = SqlDb::new();
        db.set_catalog(C, view);
        let base: Arc<str> = Arc::from(w.text.as_str());
        db.open(
            F,
            base.clone(),
            DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0))),
            ClientFlavor::Psql,
            &FileConfig {
                connection: Some(C),
                mode,
                ..FileConfig::default()
            },
        );
        {
            let a = db.analysis();
            let _ = sql_ide::diagnostics(&a, F, TextRange::up_to(ts(base.len()))).unwrap();
        }
        let cfg = CompletionConfig::default();
        let mut rng = Rng::new(0x7443);
        let mut times = Vec::with_capacity(1_000);
        let mut empty = 0usize;
        for _ in 0..1_000 {
            let (at, len) = w.idents[rng.below(w.idents.len())];
            let k = 1 + rng.below(len);
            let mut edited = String::with_capacity(w.text.len());
            edited.push_str(&w.text[..at + k]);
            edited.push_str(&w.text[at + len..]);
            let started = Instant::now();
            db.set_text(F, Arc::from(edited));
            let a = db.analysis();
            let list = completions(&a, F, ts(at + k), Trigger::Invoked, &cfg).unwrap();
            times.push(started.elapsed());
            empty += usize::from(list.items.is_empty());
            drop(a);
            db.set_text(F, base.clone());
            let _ = db.analysis().statement_count(F).unwrap();
        }
        (
            Stats::of(&mut times),
            format!(
                "\"bytes\":{},\"statements\":{},\"columns\":160000,\"catalog\":\"SnapshotView\",\"empty_lists\":{empty}",
                w.text.len(),
                w.statements
            ),
        )
    });
    let ok = emit(
        "P1",
        name,
        &stats,
        Some(Budget {
            stat: "p95",
            ms: 20.0,
        }),
        &extra,
    );
    assert!(ok, "{name}: p95 {:.2} ms over the 20 ms budget", stats.p95);
}

#[test]
#[ignore = "perf"]
fn completion_p95_over_snapshot_view() {
    if !perf_enabled() {
        return;
    }
    over_snapshot_view(ResolveMode::Playground, "completion_1mb_pg_playground_snapshot_view");
    over_snapshot_view(ResolveMode::Script, "completion_1mb_pg_script_snapshot_view");
}

/// P6 over M4's model: the 160k-column namespace built and published (what loading the cached
/// catalog ends with), then a database, the file opened and the first completion list.
#[test]
#[ignore = "perf"]
fn warm_completion_after_cold_start_over_snapshot_view() {
    if !perf_enabled() {
        return;
    }
    let stats = big("p6-snapshot", || {
        let text = "SELECT c.full_name FROM customers c JOIN orders o ON o.customer_id = c.id WHERE o.";
        let mut times = Vec::new();
        for _ in 0..5 {
            let started = Instant::now();
            let view = Arc::new(snapshot_view());
            let mut db = SqlDb::new();
            db.set_catalog(C, view);
            db.open(
                F,
                Arc::from(text),
                DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0))),
                ClientFlavor::Psql,
                &FileConfig {
                    connection: Some(C),
                    ..FileConfig::default()
                },
            );
            let a = db.analysis();
            let list = completions(
                &a,
                F,
                TextSize::of(text),
                Trigger::Character('.'),
                &CompletionConfig::default(),
            )
            .unwrap();
            times.push(started.elapsed());
            assert!(
                list.items.iter().any(|i| &*i.label == "status"),
                "{:?}",
                list.items.iter().map(|i| &*i.label).collect::<Vec<_>>()
            );
            drop(a);
            drop(db);
        }
        Stats::of(&mut times)
    });
    let ok = emit(
        "P6",
        "warm_completion_after_cold_start_snapshot_view",
        &stats,
        Some(Budget {
            stat: "max",
            ms: 1_000.0,
        }),
        "\"columns\":160000,\"catalog\":\"SnapshotView\"",
    );
    assert!(ok, "P6: {:.1} ms", stats.max);
}
