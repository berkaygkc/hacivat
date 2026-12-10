//! ## m5-t43-perf: P8, the switched classifier per 10 KB unit, per dialect (R-M3-53's 1 ms spec,
//! R-M5-21's 2 ms interim, R-M5-93's current ≤ 5 ms best bound). `#[ignore = "perf"]`, run with
//! `HACIVAT_PERF=1` in `--release` (`cargo xtask bench-ide`). Each dialect prints one
//! `bench-ide:` line (best/p50/p95/p99/max per 10 KB, the bound it is judged on) and the
//! assertion comes after every dialect is printed. P8b (the same unit while a 2 MB PostgreSQL
//! file is reformatted) lives in `sql-fmt/tests/perf_m5.rs`: this crate cannot reach the
//! formatter (no manifest change), the formatter's tests reach the classifier through
//! `sql-sema`.

use std::time::{Duration, Instant};

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes};
use sql_safety::{ClassifyCtx, CoarseClass, Expect, classify};
use sql_testkit::perf::{Budget, Stats, emit, perf_enabled};

/// One dense ~10 KB read unit (as `tests/classify.rs`'s budget test and `bench_sql.rs`).
fn ten_kb_unit() -> String {
    let mut cols = Vec::new();
    let mut k = 0;
    while cols.iter().map(|c: &String| c.len() + 2).sum::<usize>() < 10_000 {
        cols.push(format!(
            "CASE WHEN o.id > {k} THEN UPPER(c.full_name) ELSE LOWER(c.email) END AS c{k}"
        ));
        k += 1;
    }
    format!(
        "SELECT {} FROM customers c JOIN orders o ON o.customer_id = c.id WHERE c.city = 'İstanbul'",
        cols.join(", ")
    )
}

/// R-M5-93: the switched classifier's bound, on the best run (classification runs on the pool,
/// never on the UI thread).
const SWITCHED_BOUND_MS: f64 = 5.0;
/// R-M5-21's interim and R-M3-53's spec, printed beside it.
const INTERIM_MS: f64 = 2.0;
const SPEC_MS: f64 = 1.0;
const RUNS: usize = 300;

/// `d`'s context as Run classifies a unit: one statement, the lexing modes known.
fn run_ctx(d: DialectId) -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(d, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    )
    .with_known_modes(LexModes::default_for(d))
}

/// `RUNS` classifications of `unit`, each scaled to 10 KB (10,240 bytes).
fn per_10kb(unit: &str, ctx: &ClassifyCtx) -> Vec<Duration> {
    let scale = 10_240.0 / unit.len() as f64;
    // Warm the tables and the thread's caches first.
    for _ in 0..20 {
        std::hint::black_box(classify(unit, ctx));
    }
    (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(classify(unit, ctx));
            t.elapsed().mul_f64(scale)
        })
        .collect()
}

#[test]
#[ignore = "perf"]
fn classify_10kb_per_dialect() {
    if !perf_enabled() {
        return;
    }
    let over = sql_safety::spawn_classifier_thread("t43-classify".to_string(), || {
        let unit = ten_kb_unit();
        let mut over = Vec::new();
        for (name, d) in [
            ("pg", DialectId::Postgres),
            ("mysql", DialectId::MySql),
            ("mariadb", DialectId::MariaDb),
            ("sqlite", DialectId::Sqlite),
        ] {
            let ctx = run_ctx(d);
            let r = classify(&unit, &ctx);
            assert_eq!(r.request_class, CoarseClass::Read, "{d:?}");
            assert!(
                r.backends.iter().any(|b| b.name == "sql-parser"),
                "{d:?}: the switched plan"
            );
            let s = Stats::of(&mut per_10kb(&unit, &ctx));
            let extra = format!(
                "\"dialect\":\"{name}\",\"bytes\":{},\"interim_ms\":{INTERIM_MS},\"spec_ms\":{SPEC_MS},\"best_within_interim\":{},\"best_within_spec\":{},\"p95_within_interim\":{}",
                unit.len(),
                s.best <= INTERIM_MS,
                s.best <= SPEC_MS,
                s.p95 <= INTERIM_MS
            );
            let ok = emit(
                "P8",
                &format!("classify_10kb_per_dialect/{name}"),
                &s,
                Some(Budget {
                    stat: "best",
                    ms: SWITCHED_BOUND_MS,
                }),
                &extra,
            );
            if !ok {
                over.push(format!("{name}: best {:.3} ms per 10 KB", s.best));
            }
        }
        over
    })
    .unwrap()
    .join()
    .unwrap();
    assert!(
        over.is_empty(),
        "over R-M5-93's {SWITCHED_BOUND_MS} ms: {over:?}"
    );
}
