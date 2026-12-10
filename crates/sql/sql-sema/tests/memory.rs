//! M5 Task 25: the memory a 2 MB script holds once analysed (alg/25 §2.1: under 64 MB), measured
//! with a counting allocator (live bytes: allocations minus frees, every thread).

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};

use sql_dialect::ClientFlavor;
use sql_sema::SqlDb;
use support::*;

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn grew(by: usize) {
    let now = LIVE.fetch_add(by as isize, Ordering::Relaxed) + by as isize;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

fn shrank(by: usize) {
    LIVE.fetch_sub(by as isize, Ordering::Relaxed);
}

// A test-only exception to the workspace's `unsafe_code = "deny"`, as Task 5's counting
// allocator (R-M5-51, ADR 0010 `## m5-t05`): every method forwards to `System` unchanged.
// SAFETY: forwarding with the caller's arguments; the counters are atomics that never allocate.
#[expect(
    unsafe_code,
    reason = "test-only counting allocator (R-M5-51 precedent, ADR 0010 m5-t25); forwards to System"
)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: forwarded with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        shrank(layout.size());
        // SAFETY: forwarded with the caller's pointer and layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: forwarded with the caller's layout.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        grew(new_size);
        shrank(layout.size());
        // SAFETY: forwarded with the caller's arguments.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// alg/25 §2.1's reference document: a 50,000-line, ~2 MB script (ADR 0001 B3), written as
/// scripts are: formatted statements of several lines (tables, multi-row inserts, joined
/// queries, updates), with comments. About 5,000 statements, one in five DDL.
fn reference_2mb() -> String {
    let mut s = String::new();
    let mut i = 0usize;
    while s.len() < 2 << 20 {
        let t = i / 5 * 5;
        s.push_str(&match i % 5 {
            0 => format!(
                "-- step {i}: the staging table for the nightly customer import\n\
                 CREATE TABLE staging_customer_import_{i} (\n    \
                 import_row_id bigint PRIMARY KEY,\n    \
                 customer_display_name text NOT NULL,\n    \
                 loyalty_points_balance int,\n    \
                 free_text_import_note text\n);\n"
            ),
            1 => format!(
                "INSERT INTO staging_customer_import_{t}\n    \
                 (import_row_id, customer_display_name, loyalty_points_balance)\n\
                 VALUES ({i}, 'imported customer number {i}', {i}),\n       \
                 ({i} + 1, 'imported customer, second row', 1),\n       \
                 ({i} + 2, 'imported customer, third row', 2);\n"
            ),
            2 => format!(
                "/* the paid orders of customer {i}, newest first, for the report */\n\
                 SELECT c.id, c.email, c.full_name, c.city,\n       \
                 o.status, o.ordered_at, o.note\n  \
                 FROM customers AS c\n  \
                 JOIN orders AS o ON o.customer_id = c.id\n \
                 WHERE c.id = {i} AND o.status = 'paid'\n \
                 ORDER BY o.ordered_at DESC, o.id DESC;\n"
            ),
            3 => format!(
                "UPDATE staging_customer_import_{t}\n   \
                 SET loyalty_points_balance = loyalty_points_balance + 1\n \
                 WHERE import_row_id = {i};\n"
            ),
            _ => format!(
                "SELECT customer_display_name, loyalty_points_balance\n  \
                 FROM staging_customer_import_{t}\n \
                 WHERE loyalty_points_balance > {i}\n \
                 ORDER BY customer_display_name;\n"
            ),
        });
        i += 1;
    }
    s
}

/// The dense case: as many one-line statements as fit in 2 MB (a dump of short inserts and
/// queries), one in six DDL. Its memory is salsa's per-statement bookkeeping (every query's memo
/// and key, about 2.5 KB a statement), recorded here, not bounded (ADR 0010 `## m5-t25`).
fn dense_2mb() -> String {
    let mut s = String::new();
    let mut i = 0usize;
    while s.len() < 2 << 20 {
        s.push_str(&match i % 6 {
            0 => format!("CREATE TABLE t{i} (id bigint PRIMARY KEY, name text NOT NULL, n int);\n"),
            1 => format!("INSERT INTO t{} (id, name, n) VALUES ({i}, 'row {i}', {i});\n", i - 1),
            2 => format!(
                "SELECT c.id, c.email, o.status -- order {i}\n  FROM customers AS c\n  JOIN orders AS o ON o.customer_id = c.id\n WHERE c.id = {i};\n"
            ),
            3 => format!("UPDATE t{} SET n = n + 1 WHERE id = {i};\n", i - 3),
            4 => format!("SELECT name, n FROM t{} WHERE n > {i} ORDER BY name;\n", i - 4),
            _ => format!("/* step {i} */ DELETE FROM t{} WHERE id = {i};\n", i - 5),
        });
        i += 1;
    }
    s
}

/// Analyses `text` (Script mode, the seed catalog) as a reader does, whole: every statement's
/// diagnostics and lint. Answers the bytes held once the LRU limits applied, and the peak.
fn analysed(name: &str, text: &str) -> (isize, isize) {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let mut db = SqlDb::new();
    db.set_catalog(C, Arc::new(seed()));
    db.open(F, Arc::from(text), pg(), ClientFlavor::None, &script());
    let a = db.analysis();
    let statements = a.statement_count(F).expect("ok");
    let started = std::time::Instant::now();
    let d = a.diagnostics(F, everything()).expect("ok");
    let l = a.lint(F, everything()).expect("ok");
    let took = started.elapsed();
    drop(a);
    drop((d, l));
    let unswept = LIVE.load(Ordering::Relaxed) - base;
    // The LRU limits apply at the next revision (an edit, or the host's idle sweep).
    db.sweep();
    let held = LIVE.load(Ordering::Relaxed) - base;
    let peak = PEAK.load(Ordering::Relaxed) - base;
    println!(
        "HV-FACT T25 memory_{name} bytes={} lines={} statements={statements} held={held} \
         before_sweep={unswept} peak={peak} analyse_ms={}",
        text.len(),
        text.lines().count(),
        took.as_millis()
    );
    drop(db);
    (held, peak)
}

/// The held-memory estimate of ruling R-M5-82: `6.8 MB + 1.79 KB × statements + 6.4 × bytes`.
fn estimate(statements: usize, bytes: usize) -> f64 {
    6.8e6 + 1.79e3 * statements as f64 + 6.4 * bytes as f64
}

const BUDGET: isize = 64 << 20;

// ## m5-t43-perf
/// P5 (alg/25 §2.1): the memory a 2 MB file costs, rope + trees + salsa + caches, ≤ 64 MB. Sema's
/// share is measured (the held bytes after the sweep: its text, every statement's tree, salsa's
/// memos and the shared green cache); the editor's rope and its line index are counted as
/// 1.5 × the text (ropey's chunks are at most half empty; the line index is a `u32` a line),
/// a bound rather than a measure. The editor's GPU texture footprint is not heap memory (PF-20:
/// reported beside P5 by the app bench, not here).
#[test]
#[ignore = "perf"]
fn memory_2mb_under_64mb() {
    if !sql_testkit::perf::perf_enabled() {
        return;
    }
    big(|| {
        let text = reference_2mb();
        let (held, peak) = analysed("p5", &text);
        let rope = text.len() * 3 / 2 + 4 * text.lines().count();
        let total = held as f64 + rope as f64;
        let mb = |b: f64| b / f64::from(1 << 20);
        let ok = sql_testkit::perf::emit_value(
            "P5",
            "memory_2mb_under_64mb",
            mb(total),
            "MiB",
            Some(64.0),
            &format!(
                "\"bytes\":{},\"sema_held_mib\":{:.2},\"sema_peak_mib\":{:.2},\"rope_bound_mib\":{:.2}",
                text.len(),
                mb(held as f64),
                mb(peak as f64),
                mb(rope as f64)
            ),
        );
        assert!(ok, "{:.1} MiB for a 2 MB file", mb(total));
    });
}

#[test]
#[ignore = "perf"]
fn memory_for_a_2mb_file_is_under_64mb() {
    big(|| {
        // R-M5-82: sema's full tier ends at 16,000 statements or 4 MiB; the estimate at that
        // corner is inside the budget.
        let corner = estimate(16_000, 4 << 20);
        println!("HV-FACT T25 memory_estimate_at_tier_corner={corner:.0}");
        assert!(corner < BUDGET as f64, "{corner}");
        let text = reference_2mb();
        assert!(
            text.lines().count() >= 45_000,
            "{} lines",
            text.lines().count()
        );
        let (held, _) = analysed("2mb", &text);
        assert!(held < BUDGET, "{held} bytes held for a 2 MB script");
        // The full tier follows the estimate (within 10 %).
        let est = estimate(text.matches(';').count(), text.len());
        println!("HV-FACT T25 memory_2mb_estimate={est:.0}");
        assert!(
            (held as f64) < est * 1.1,
            "{held} bytes held, estimate {est:.0}"
        );
        // The dense case (about 29,500 statements): over 16,000 statements, so the
        // viewport-only tier (R-M5-82), and inside the budget even when every statement is
        // asked for.
        let dense = dense_2mb();
        let (held, _) = analysed("2mb_dense", &dense);
        assert!(held < BUDGET, "{held} bytes held for the dense 2 MB script");
    });
}

/// I1 (## m5-t25-fr1): closing a file frees what its places and file-level queries held, and
/// open/close cycles do not grow.
#[test]
#[ignore = "perf"]
fn closing_a_file_frees_its_memory() {
    big(|| {
        let dense = dense_2mb();
        let mut db = SqlDb::new();
        db.set_catalog(C, Arc::new(seed()));
        let other = sql_sema::FileId(9);
        db.open(
            other,
            Arc::from("SELECT 1;"),
            pg(),
            ClientFlavor::None,
            &script(),
        );
        let base = LIVE.load(Ordering::Relaxed);
        let mut after_close = Vec::new();
        for round in 0..3u32 {
            db.open(
                F,
                Arc::from(dense.as_str()),
                pg(),
                ClientFlavor::None,
                &script(),
            );
            let a = db.analysis();
            let _ = a.diagnostics(F, everything()).expect("ok");
            let _ = a.lint(F, everything()).expect("ok");
            drop(a);
            db.sweep();
            let open = LIVE.load(Ordering::Relaxed) - base;
            db.close(F);
            // A few more revisions: reads of another file.
            for k in 0..6 {
                db.set_text(other, Arc::from(format!("SELECT {k};")));
                let a = db.analysis();
                let _ = a.diagnostics(other, everything()).expect("ok");
                drop(a);
                db.sweep();
            }
            let closed = LIVE.load(Ordering::Relaxed) - base;
            println!("HV-FACT T25 close round={round} open_held={open} closed_held={closed}");
            after_close.push(closed);
        }
        // What the file's places, split, effects and contexts held is gone. What stays is keyed
        // by statement text until salsa reuses those keys (the interned `StmtText`, its evicted
        // `parse` memo, the text: about 0.6 KB a statement) and the shared green cache (2,048
        // parses at most): ADR 0010 `## m5-t25-fr1`.
        let statements = dense.matches(';').count() as isize;
        let residue = 1024 * statements + (6 << 20);
        assert!(
            after_close[0] < residue,
            "{} bytes held after closing the dense file (bound {residue})",
            after_close[0]
        );
        // Open/close cycles do not grow (the first reopen settles the free lists).
        assert!(
            after_close[1] <= after_close[0] + (4 << 20)
                && after_close[2] <= after_close[1] + (1 << 20),
            "open/close cycles grow: {after_close:?}"
        );
    });
}
