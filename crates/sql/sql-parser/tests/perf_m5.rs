//! ## m5-t43-perf: P7, the parser's throughput (alg/11 PARSE-02's 50–100 MB/s target, reported),
//! and the Strict reading of the classifier's 10 KB unit split into its parse and
//! `validate_strict` (the R-M5-93 carry's component). `#[ignore = "perf"]`, run with
//! `HACIVAT_PERF=1` in `--release` (`cargo xtask bench-ide`); every figure is a `bench-ide:` line.
//! Nothing here is a budget: P7 is a report row and the 10 KB unit's budget is the whole
//! classifier's (`sql-safety/tests/perf_m5.rs`).

#[path = "../../sql-lexer/tests/support/gen_sql.rs"]
mod gen_sql;

use std::time::{Duration, Instant};

use sql_dialect::{DialectCtx, DialectId};
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_testkit::perf::{Stats, emit, emit_value, perf_enabled, seed_workload};

/// Runs `f` on a big-stack thread, as every parse runs (R-M5-25).
fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("t43-parser-perf".into(), f)
        .unwrap()
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// The best of `rounds` timings of parsing every statement of `text` (as the editor's worker
/// does: one parse per statement), and the bytes parsed.
fn parse_all(text: &str, ctx: &DialectCtx, mode: ParseMode, rounds: usize) -> (Duration, usize) {
    let ranges = sql_testkit::golden::ide::statements(text, ctx);
    let bytes = ranges.iter().map(|r| r.len()).sum();
    let limits = match mode {
        ParseMode::Strict => Limits::STRICT,
        _ => Limits::EDITOR,
    };
    let mut best = Duration::MAX;
    for _ in 0..rounds {
        let t = Instant::now();
        for r in &ranges {
            let p = parse_statement(&text[r.clone()], ctx, mode, limits);
            if matches!(mode, ParseMode::Strict) {
                let _ = std::hint::black_box(validate_strict(&p, ctx));
            }
            std::hint::black_box(p);
        }
        best = best.min(t.elapsed());
    }
    (best, bytes)
}

fn mb_per_s(bytes: usize, d: Duration) -> f64 {
    bytes as f64 / (1024.0 * 1024.0) / d.as_secs_f64()
}

#[test]
#[ignore = "perf"]
fn parser_throughput_report() {
    if !perf_enabled() {
        return;
    }
    on_big_stack(|| {
        for (name, d) in [
            ("pg", DialectId::Postgres),
            ("mysql", DialectId::MySql),
            ("sqlite", DialectId::Sqlite),
        ] {
            let ctx = DialectCtx::new(d, None);
            let w = seed_workload(d, 1 << 20, 43);
            let (t, bytes) = parse_all(&w.text, &ctx, ParseMode::Tolerant, 5);
            emit_value(
                "P7",
                &format!("parser_throughput/tolerant-1mb-seed/{name}"),
                mb_per_s(bytes, t),
                "MB/s",
                None,
                &format!(
                    "\"bytes\":{bytes},\"statements\":{},\"best_ms\":{:.3},\"target\":\"50-100 MB/s\"",
                    w.statements,
                    t.as_secs_f64() * 1e3
                ),
            );
            let (t, bytes) = parse_all(&w.text, &ctx, ParseMode::Strict, 5);
            emit_value(
                "P7",
                &format!("parser_throughput/strict-validate-1mb-seed/{name}"),
                mb_per_s(bytes, t),
                "MB/s",
                None,
                &format!("\"bytes\":{bytes},\"best_ms\":{:.3}", t.as_secs_f64() * 1e3),
            );
        }
        // The 2 MB B3 fixture (`gen-sql --lines 50000`), PostgreSQL.
        let ctx = DialectCtx::new(DialectId::Postgres, None);
        let text = gen_sql::gen_sql(50_000);
        let (t, bytes) = parse_all(&text, &ctx, ParseMode::Tolerant, 3);
        emit_value(
            "P7",
            "parser_throughput/tolerant-2mb-gen-sql/pg",
            mb_per_s(bytes, t),
            "MB/s",
            None,
            &format!(
                "\"bytes\":{bytes},\"file_bytes\":{},\"best_ms\":{:.3},\"target\":\"50-100 MB/s\"",
                text.len(),
                t.as_secs_f64() * 1e3
            ),
        );
    });
}

/// One dense ~10 KB read unit (`sql-safety`'s budget unit).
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

/// The classifier unit's Strict parse and `validate_strict`, each per 10 KB (10,240 bytes), per
/// dialect: the parts of P8 this crate owns.
#[test]
#[ignore = "perf"]
fn validate_strict_10kb() {
    if !perf_enabled() {
        return;
    }
    on_big_stack(|| {
        const RUNS: usize = 300;
        let unit = ten_kb_unit();
        let scale = 10_240.0 / unit.len() as f64;
        for (name, d) in [
            ("pg", DialectId::Postgres),
            ("mysql", DialectId::MySql),
            ("mariadb", DialectId::MariaDb),
            ("sqlite", DialectId::Sqlite),
        ] {
            let ctx = DialectCtx::new(d, None);
            let p = parse_statement(&unit, &ctx, ParseMode::Strict, Limits::STRICT);
            assert!(validate_strict(&p, &ctx).is_ok(), "{d:?}");
            let mut parse_t = Vec::with_capacity(RUNS);
            let mut validate_t = Vec::with_capacity(RUNS);
            for _ in 0..RUNS {
                let t = Instant::now();
                let p = parse_statement(&unit, &ctx, ParseMode::Strict, Limits::STRICT);
                parse_t.push(t.elapsed().mul_f64(scale));
                let t = Instant::now();
                let _ = std::hint::black_box(validate_strict(&p, &ctx));
                validate_t.push(t.elapsed().mul_f64(scale));
                std::hint::black_box(p);
            }
            let extra = format!("\"dialect\":\"{name}\",\"bytes\":{}", unit.len());
            emit(
                "P8",
                &format!("strict_parse_10kb/{name}"),
                &Stats::of(&mut parse_t),
                None,
                &extra,
            );
            emit(
                "P8",
                &format!("validate_strict_10kb/{name}"),
                &Stats::of(&mut validate_t),
                None,
                &extra,
            );
        }
    });
}
