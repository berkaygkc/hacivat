//! ## m5-t43-perf: P13, the whole-file reformat of a 2 MB PostgreSQL file (R-M5-29, reported),
//! with the split-shape round of ADR 0010 `## m5-t29`'s cost carry (each round splits and lexes
//! the whole edited text twice); and P8b (R-M5-28), the classifier per 10 KB **while that file
//! is being reformatted** on another thread. `#[ignore = "perf"]`, run with `HACIVAT_PERF=1` in
//! `--release` (`cargo xtask bench-ide`); every figure is a `bench-ide:` line.
//!
//! P8b lives here because `sql-safety` cannot reach the formatter (no manifest change): the
//! formatter's tests reach the classifier through `sql-sema`'s `safety` query (`classify` of one
//! statement, the badge's reading: lexing modes unknown, so on a plain unit one reading). The
//! same unit is measured the same way without the load first, so the load's own cost is the
//! difference of the two lines; the plain classifier figure is P8 (`sql-safety`).

#[path = "../../sql-lexer/tests/support/gen_sql.rs"]
mod gen_sql;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_fmt::verify::SplitShape;
use sql_fmt::{FormatOptions, ParsedStmt, format_range};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_sema::{FileConfig, FileId, SqlDb};
use sql_testkit::perf::{Budget, Stats, emit, emit_value, perf_enabled};
use sql_text::{TextRange, TextSize};

fn size(n: usize) -> TextSize {
    TextSize::try_from(n).unwrap()
}

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

/// The 2 MB PostgreSQL file: the B3 fixture (`gen-sql --lines 50000`).
fn two_mb() -> String {
    gen_sql::gen_sql(50_000)
}

/// Runs `f` on a big-stack thread (R-M5-25).
fn on_big_stack<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack(name.into(), f)
        .unwrap()
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// One whole-file reformat as the editor's `format_job` does it for the document scope: split,
/// a Tolerant parse per statement, `format_range` over the whole text. Returns the parse time,
/// the format time, the edits and how many statements were left verbatim.
fn reformat(
    text: &str,
    ctx: &DialectCtx,
    opts: &FormatOptions,
) -> (Duration, Duration, usize, usize) {
    let t = Instant::now();
    let ranges = sql_testkit::golden::ide::statements(text, ctx);
    let parses: Vec<_> = ranges
        .iter()
        .map(|r| parse_statement(&text[r.clone()], ctx, ParseMode::Tolerant, Limits::EDITOR))
        .collect();
    let parse_t = t.elapsed();
    let stmts: Vec<ParsedStmt<'_>> = ranges
        .iter()
        .zip(&parses)
        .map(|(r, parse)| ParsedStmt {
            range: TextRange::new(size(r.start), size(r.end)),
            parse,
        })
        .collect();
    let t = Instant::now();
    let r = format_range(text, &stmts, TextRange::up_to(size(text.len())), opts, ctx);
    let format_t = t.elapsed();
    (parse_t, format_t, r.edits.len(), r.skipped.len())
}

#[test]
#[ignore = "perf"]
fn reformat_2mb_pg_report() {
    if !perf_enabled() {
        return;
    }
    on_big_stack("t43-reformat", || {
        let text = two_mb();
        let ctx = pg();
        let opts = FormatOptions::default();
        let mut whole = Vec::new();
        let mut format_only = Vec::new();
        let mut last = (0, 0);
        for _ in 0..3 {
            let (p, f, edits, skipped) = reformat(&text, &ctx, &opts);
            whole.push(p + f);
            format_only.push(f);
            last = (edits, skipped);
        }
        let extra = format!(
            "\"bytes\":{},\"edits\":{},\"skipped\":{}",
            text.len(),
            last.0,
            last.1
        );
        emit(
            "P13",
            "reformat_2mb_pg/whole",
            &Stats::of(&mut whole),
            None,
            &extra,
        );
        emit(
            "P13",
            "reformat_2mb_pg/format_range",
            &Stats::of(&mut format_only),
            None,
            &extra,
        );
        // The split-shape round (`## m5-t29` cost carry): the shape of the text before, of the
        // edited text, and their differences; the formatter runs one per round, one round is
        // the norm.
        let mut round = Vec::new();
        for _ in 0..3 {
            let t = Instant::now();
            let before = SplitShape::of(&text, &ctx);
            let after = SplitShape::of(&text, &ctx);
            std::hint::black_box(before.differences(&after, &[]));
            round.push(t.elapsed());
        }
        emit(
            "P13",
            "reformat_2mb_pg/split_shape_round",
            &Stats::of(&mut round),
            None,
            &format!("\"bytes\":{}", text.len()),
        );
    });
}

/// One dense ~10 KB read unit (`sql-safety`'s budget unit), made distinct per run by `n` (the
/// `safety` query is memoised by text).
fn ten_kb_unit(n: usize) -> String {
    let mut cols = Vec::new();
    let mut k = 0;
    while cols.iter().map(|c: &String| c.len() + 2).sum::<usize>() < 10_000 {
        cols.push(format!(
            "CASE WHEN o.id > {k} THEN UPPER(c.full_name) ELSE LOWER(c.email) END AS c{k}"
        ));
        k += 1;
    }
    format!(
        "SELECT {} FROM customers c JOIN orders o ON o.customer_id = c.id WHERE c.city = 'İstanbul' AND o.id <> {n}",
        cols.join(", ")
    )
}

/// `runs` classifications of the 10 KB unit through `sql-sema`'s `safety` query, each scaled to
/// 10 KB; the split is computed before the timing, so a timing is the classification.
fn classify_runs(runs: usize, offset: usize) -> Vec<Duration> {
    let mut db = SqlDb::new();
    let file = FileId(0);
    db.open(
        file,
        Arc::from(ten_kb_unit(offset)),
        pg(),
        ClientFlavor::None,
        &FileConfig::default(),
    );
    let mut out = Vec::with_capacity(runs);
    for i in 0..runs {
        let unit = ten_kb_unit(offset + i + 1);
        let scale = 10_240.0 / unit.len() as f64;
        db.set_text(file, Arc::from(unit));
        let a = db.analysis();
        assert_eq!(a.statement_count(file).unwrap(), 1);
        let t = Instant::now();
        let r = a.safety(file, 0).unwrap().unwrap();
        out.push(t.elapsed().mul_f64(scale));
        assert_eq!(format!("{:?}", r.request_class), "Read");
        drop(a);
    }
    out
}

/// R-M5-93: the switched classifier's bound (best run).
const SWITCHED_BOUND_MS: f64 = 5.0;

#[test]
#[ignore = "perf"]
fn classify_while_reformatting_2mb_pg() {
    if !perf_enabled() {
        return;
    }
    const RUNS: usize = 300;
    // Without the load first.
    let mut idle = on_big_stack("t43-classify-idle", || {
        let _ = classify_runs(20, 1_000_000);
        classify_runs(RUNS, 0)
    });
    let stop = Arc::new(AtomicBool::new(false));
    let reformats = Arc::new(AtomicUsize::new(0));
    let load = {
        let (stop, reformats) = (stop.clone(), reformats.clone());
        sql_text::stack::spawn_big_stack("t43-reformat-load".into(), move || {
            let text = two_mb();
            let ctx = pg();
            let opts = FormatOptions::default();
            while !stop.load(Ordering::Relaxed) {
                std::hint::black_box(reformat(&text, &ctx, &opts));
                reformats.fetch_add(1, Ordering::Relaxed);
            }
        })
        .unwrap()
    };
    // Let the reformat start (its first statements reach the oracle).
    std::thread::sleep(Duration::from_millis(300));
    let mut busy = on_big_stack("t43-classify-busy", || classify_runs(RUNS, 2_000_000));
    let during = reformats.load(Ordering::Relaxed);
    stop.store(true, Ordering::Relaxed);
    load.join().unwrap();
    let idle = Stats::of(&mut idle);
    let busy = Stats::of(&mut busy);
    let budget = Some(Budget {
        stat: "best",
        ms: SWITCHED_BOUND_MS,
    });
    emit(
        "P8b",
        "classify_while_reformatting_2mb_pg/idle",
        &idle,
        budget,
        "\"path\":\"sql-sema safety\",\"interim_ms\":2,\"spec_ms\":1",
    );
    let ok = emit(
        "P8b",
        "classify_while_reformatting_2mb_pg/reformatting",
        &busy,
        budget,
        &format!(
            "\"path\":\"sql-sema safety\",\"interim_ms\":2,\"spec_ms\":1,\"reformats_finished_during\":{during},\"p95_over_idle\":{:.3}",
            busy.p95 / idle.p95
        ),
    );
    emit_value(
        "P8b",
        "classify_while_reformatting_2mb_pg/p95_delta",
        busy.p95 - idle.p95,
        "ms",
        None,
        "",
    );
    assert!(ok, "P8b over R-M5-93's {SWITCHED_BOUND_MS} ms: {busy:?}");
}
