//! M5 Task 43: the completion engine's gates over `MemCatalog` (P1, P6) and the engine's share of
//! opening and typing in a 2 MB file (P4, P3). `#[ignore = "perf"]`, run with `HACIVAT_PERF=1`
//! in `--release` (`cargo xtask bench-ide`); every measure prints a `bench-ide:` line before its
//! assertion.
//!
//! **P1** (spec §3.3, `alg/10` P2 exit): keystroke → `CompletionList`, p95 over 1,000 requests at
//! random identifier positions of a 1 MB seed-schema file (mixed DQL/DML/DDL,
//! `sql_testkit::perf::seed_workload`), against 160,000 columns, < 20 ms. A request is what the
//! analysis host does for a keystroke inside a name: the edit is written (the name cut after the
//! typed character: the text the user has so far), a snapshot is taken and completion runs at the
//! caret. Between requests the original text is written back and split untimed, so each request
//! changes one statement of an analysed revision, as a keystroke does.
//!
//! **P6** (HV-MODEL-03): from nothing to the first completion list with a cached 160k-column
//! catalog (the catalog read from its JSON form, a database, the file opened) < 1 s.
//!
//! **P4** (alg/25 §2.1, the engine's part): the full trees and folds of a 2 MB file, from open,
//! ≤ 600 ms. **P3** (the engine's part): a keystroke's analysis in that file (the edit written,
//! the edited statement's diagnostics, completion armed at the caret), p95 ≤ 16 ms, so the
//! analysis keeps up with one keystroke a frame; the frame itself is the app bench's.

#[path = "../../sql-lexer/tests/support/gen_sql.rs"]
mod gen_sql;

use std::sync::Arc;
use std::time::Instant;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::{CompletionConfig, Trigger, completions, diagnostics, folding_ranges};
use sql_resolve::ResolveMode;
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_testkit::perf::{Budget, Rng, Stats, catalog_json, emit, perf_enabled, seed_workload};
use sql_text::{TextRange, TextSize};

const F: FileId = FileId(0);
const C: ConnId = ConnId(0);
/// P1's budget.
const P1: Budget = Budget {
    stat: "p95",
    ms: 20.0,
};

fn big<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack(name.into(), f)
        .unwrap()
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn ctx(d: DialectId) -> (DialectCtx, ClientFlavor) {
    match d {
        DialectId::Postgres => (
            DialectCtx::new(d, Some(ServerVersion::new(16, 0, 0))),
            ClientFlavor::Psql,
        ),
        DialectId::MySql => (
            DialectCtx::new(d, Some(ServerVersion::new(8, 0, 36))),
            ClientFlavor::MySqlCli,
        ),
        _ => (DialectCtx::new(d, None), ClientFlavor::None),
    }
}

fn config(mode: ResolveMode) -> FileConfig {
    FileConfig {
        connection: Some(C),
        mode,
        ..FileConfig::default()
    }
}

fn ts(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap())
}

/// P1 for one dialect and mode: 1,000 keystroke → list requests; answers the statistics.
fn completion_p95(d: DialectId, mode: ResolveMode, name: &'static str) {
    if !perf_enabled() {
        return;
    }
    let (stats, extra) = big(name, move || {
        let catalog = Arc::new(MemCatalog::from_json(&catalog_json(d, 16_000, 10)).unwrap());
        let w = seed_workload(d, 1 << 20, 43);
        let (dctx, flavor) = ctx(d);
        let mut db = SqlDb::new();
        db.set_catalog(C, catalog);
        let base: Arc<str> = Arc::from(w.text.as_str());
        db.open(F, base.clone(), dctx, flavor, &config(mode));
        let cfg = CompletionConfig::default();
        // Warm: every statement's analysis once (a file open since a while).
        {
            let a = db.analysis();
            let n = a.statement_count(F).unwrap();
            let _ = sql_ide::diagnostics(&a, F, TextRange::up_to(ts(base.len()))).unwrap();
            assert!(n > 2_000, "{n} statements");
        }
        let mut rng = Rng::new(0x7443);
        let mut times = Vec::with_capacity(1_000);
        let mut empty = 0usize;
        for _ in 0..1_000 {
            let (at, len) = w.idents[rng.below(w.idents.len())];
            let k = 1 + rng.below(len);
            let mut edited = String::with_capacity(w.text.len());
            edited.push_str(&w.text[..at + k]);
            edited.push_str(&w.text[at + len..]);
            let edited: Arc<str> = Arc::from(edited);
            let started = Instant::now();
            db.set_text(F, edited);
            let a = db.analysis();
            let list = completions(&a, F, ts(at + k), Trigger::Invoked, &cfg).unwrap();
            times.push(started.elapsed());
            empty += usize::from(list.items.is_empty());
            drop(a);
            // Back to the file as it was, analysed as the host analyses every revision it
            // shows (the split's side cache then holds it: the next request is one edit away).
            db.set_text(F, base.clone());
            let _ = db.analysis().statement_count(F).unwrap();
        }
        (
            Stats::of(&mut times),
            format!(
                "\"bytes\":{},\"statements\":{},\"columns\":160000,\"empty_lists\":{empty}",
                w.text.len(),
                w.statements
            ),
        )
    });
    let ok = emit("P1", name, &stats, Some(P1), &extra);
    assert!(ok, "{name}: p95 {:.2} ms over the 20 ms budget", stats.p95);
}

#[test]
#[ignore = "perf"]
fn completion_p95_under_20ms_on_1mb_pg_playground() {
    completion_p95(
        DialectId::Postgres,
        ResolveMode::Playground,
        "completion_1mb_pg_playground",
    );
}

#[test]
#[ignore = "perf"]
fn completion_p95_under_20ms_on_1mb_pg_script() {
    completion_p95(
        DialectId::Postgres,
        ResolveMode::Script,
        "completion_1mb_pg_script",
    );
}

#[test]
#[ignore = "perf"]
fn completion_p95_under_20ms_on_1mb_mysql_playground() {
    completion_p95(
        DialectId::MySql,
        ResolveMode::Playground,
        "completion_1mb_mysql_playground",
    );
}

#[test]
#[ignore = "perf"]
fn completion_p95_under_20ms_on_1mb_mysql_script() {
    completion_p95(
        DialectId::MySql,
        ResolveMode::Script,
        "completion_1mb_mysql_script",
    );
}

#[test]
#[ignore = "perf"]
fn completion_p95_under_20ms_on_1mb_sqlite_playground() {
    completion_p95(
        DialectId::Sqlite,
        ResolveMode::Playground,
        "completion_1mb_sqlite_playground",
    );
}

#[test]
#[ignore = "perf"]
fn completion_p95_under_20ms_on_1mb_sqlite_script() {
    completion_p95(
        DialectId::Sqlite,
        ResolveMode::Script,
        "completion_1mb_sqlite_script",
    );
}

/// P6: nothing → the first completion list, with the cached catalog's JSON in memory (the read
/// from disk is the app's; `hacivat-sql-editor`'s `completion_p95_over_snapshot_view` measures
/// M4's snapshot). Five cold starts, each a new database and a new parse of the catalog.
#[test]
#[ignore = "perf"]
fn warm_completion_after_cold_start() {
    if !perf_enabled() {
        return;
    }
    let stats = big("p6", || {
        let json = catalog_json(DialectId::Postgres, 16_000, 10);
        let text = "SELECT c.full_name FROM customers c JOIN orders o ON o.customer_id = c.id WHERE o.";
        let mut times = Vec::new();
        for _ in 0..5 {
            let started = Instant::now();
            let catalog = Arc::new(MemCatalog::from_json(&json).unwrap());
            let mut db = SqlDb::new();
            db.set_catalog(C, catalog);
            let (dctx, flavor) = ctx(DialectId::Postgres);
            db.open(
                F,
                Arc::from(text),
                dctx,
                flavor,
                &config(ResolveMode::Playground),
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
        "warm_completion_after_cold_start",
        &stats,
        Some(Budget {
            stat: "max",
            ms: 1_000.0,
        }),
        "\"columns\":160000",
    );
    assert!(ok, "P6: {:.1} ms", stats.max);
}

/// The Task 41 carry (ADR 0010 `## m5-t41`): Run's result-title job, one extra Strict parse per
/// unit on the pool (`touched_objects_for_text` with no catalog, as `results::titles` calls it).
/// Reported per unit for a typical one-line query and for the 10 KB classifier unit, beside
/// the classifier's own figures (P8): the job runs beside the classification, never before it
/// (`orchestrator::TITLE_WAIT`).
#[test]
#[ignore = "perf"]
fn title_job_cost_report() {
    if !perf_enabled() {
        return;
    }
    let ten_kb = {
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
    };
    let pool = sql_parser::pool::ParsePool::new(1);
    let pinned = sql_resolve::PinnedSession::unknown();
    let d = DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)));
    for (name, text) in [
        ("title_job_one_line", "SELECT * FROM orders WHERE status = 'paid'"),
        ("title_job_10kb", ten_kb.as_str()),
    ] {
        let mut times = Vec::new();
        for _ in 0..200 {
            let started = Instant::now();
            let t = sql_resolve::touched_objects_for_text(text, &d, &pinned, None, &pool).unwrap();
            times.push(started.elapsed());
            std::hint::black_box(t);
        }
        emit(
            "T41",
            name,
            &Stats::of(&mut times),
            None,
            &format!("\"bytes\":{}", text.len()),
        );
    }
}

/// The ADR 0010 `## m5-t25`/`## m5-t36` carries: a keystroke in a 16,000-statement Script file
/// (the full tier's last statement count, R-M5-82), with the edit's analysis read as completion
/// reads it: `split` (O(n) a keystroke), `script_effects` and, when the edit changes an effect
/// (a DDL statement), `contexts` (an O(n + k) fold, then every later statement's `scopes`).
/// Reported for an edit inside a DML statement and inside a DDL one; the budget it informs is
/// P1's 20 ms.
#[test]
#[ignore = "perf"]
fn script_keystroke_16k_statements_report() {
    if !perf_enabled() {
        return;
    }
    big("t25", || {
        let mut text = String::new();
        let mut dml = Vec::new();
        let mut ddl = Vec::new();
        for i in 0..16_000usize {
            if i % 6 == 0 {
                ddl.push(text.len() + "CREATE TABLE t".len());
                text.push_str(&format!("CREATE TABLE t{i} (id bigint PRIMARY KEY, n int);\n"));
            } else {
                text.push_str("SELECT id, n FROM t");
                dml.push(text.len() - 1);
                text.push_str(&format!("{} WHERE n > {i};\n", i / 6 * 6));
            }
        }
        let base: Arc<str> = Arc::from(text.as_str());
        let mut db = SqlDb::new();
        let (dctx, flavor) = ctx(DialectId::Postgres);
        db.open(F, base.clone(), dctx, flavor, &config(ResolveMode::Script));
        {
            let a = db.analysis();
            assert_eq!(a.statement_count(F).unwrap(), 16_000);
            assert!(!a.is_large(F).unwrap(), "the full tier");
            let _ = diagnostics(&a, F, TextRange::up_to(ts(base.len()))).unwrap();
        }
        let mut rng = Rng::new(0x25);
        for (name, places) in [
            ("script_keystroke_16k_dml", &dml),
            ("script_keystroke_16k_ddl", &ddl),
        ] {
            let mut times = Vec::new();
            for _ in 0..200 {
                let at = places[rng.below(places.len())];
                let mut edited = String::with_capacity(text.len() + 1);
                edited.push_str(&text[..at]);
                edited.push('x');
                edited.push_str(&text[at..]);
                let started = Instant::now();
                db.set_text(F, Arc::from(edited));
                let a = db.analysis();
                let _ = completions(&a, F, ts(at + 1), Trigger::Typing, &CompletionConfig::default())
                    .unwrap();
                times.push(started.elapsed());
                drop(a);
                db.set_text(F, base.clone());
                let _ = db.analysis().statement_count(F).unwrap();
            }
            emit(
                "T25",
                name,
                &Stats::of(&mut times),
                None,
                &format!("\"bytes\":{},\"statements\":16000,\"mode\":\"Script\"", text.len()),
            );
        }
    });
}

/// The ADR 0010 `## m5-t33a` carry: completion at the end of one 50,000-item select list
/// (1.2 MB, one statement): the marker parse reparses the whole statement. Reported in release
/// (the carry measured ~4.8 s in a debug build).
#[test]
#[ignore = "perf"]
fn completion_in_a_huge_statement_report() {
    if !perf_enabled() {
        return;
    }
    big("t33a", || {
        let mut text = String::from("SELECT ");
        for i in 0..50_000 {
            text.push_str(&format!("customer_column_{i:05}, "));
        }
        text.push_str("c");
        let mut db = SqlDb::new();
        let (dctx, flavor) = ctx(DialectId::Postgres);
        db.open(
            F,
            Arc::from(text.as_str()),
            dctx,
            flavor,
            &FileConfig::default(),
        );
        let mut times = Vec::new();
        for k in 0..5 {
            // A keystroke: the last name grows by one character.
            let t = format!("{text}{}", "x".repeat(k));
            let started = Instant::now();
            db.set_text(F, Arc::from(t.as_str()));
            let a = db.analysis();
            let _ = completions(&a, F, TextSize::of(t.as_str()), Trigger::Typing, &CompletionConfig::default())
                .unwrap();
            times.push(started.elapsed());
            drop(a);
        }
        emit(
            "T33a",
            "completion_in_a_huge_statement",
            &Stats::of(&mut times),
            None,
            &format!("\"bytes\":{},\"items\":50000", text.len()),
        );
    });
}

/// The 2 MB reference file (the B3 fixture, `gen-sql --lines 50000`).
fn two_mb() -> String {
    let t = gen_sql::gen_sql(50_000);
    assert!((3 << 19..5 << 19).contains(&t.len()), "{} bytes", t.len());
    t
}

/// P4, the engine's part: open → every statement's tree and the folds, one thread, fresh caches.
#[test]
#[ignore = "perf"]
fn open_2mb_full_tree_600ms() {
    if !perf_enabled() {
        return;
    }
    let (stats, extra) = big("p4", || {
        let text: Arc<str> = Arc::from(two_mb());
        let mut times = Vec::new();
        let mut folds = 0usize;
        let mut statements = 0usize;
        for _ in 0..5 {
            let started = Instant::now();
            let mut db = SqlDb::new();
            let (dctx, flavor) = ctx(DialectId::Postgres);
            db.open(
                F,
                text.clone(),
                dctx,
                flavor,
                &FileConfig::default(),
            );
            let a = db.analysis();
            statements = a.statement_count(F).unwrap();
            folds = 0;
            for i in 0..statements {
                let p = a.parse(F, u32::try_from(i).unwrap()).unwrap().unwrap();
                folds += folding_ranges(&p.parse).len();
            }
            times.push(started.elapsed());
            drop(a);
            drop(db);
        }
        (
            Stats::of(&mut times),
            format!(
                "\"bytes\":{},\"statements\":{statements},\"folds\":{folds},\"threads\":1",
                text.len()
            ),
        )
    });
    let ok = emit(
        "P4",
        "open_2mb_full_tree_600ms",
        &stats,
        Some(Budget {
            stat: "max",
            ms: 600.0,
        }),
        &extra,
    );
    assert!(ok, "P4: full tree + folds {:.1} ms", stats.max);
}

/// P3, the engine's part: 500 keystrokes at random places of the 2 MB file (a character typed,
/// then erased untimed); each writes the text, reads the edited statement's diagnostics and
/// completes at the caret (`Trigger::Typing`).
#[test]
#[ignore = "perf"]
fn typing_p95_with_analysis() {
    if !perf_enabled() {
        return;
    }
    let (stats, extra) = big("p3", || {
        let text = two_mb();
        let catalog = Arc::new(
            MemCatalog::from_json(&catalog_json(DialectId::Postgres, 16_000, 10)).unwrap(),
        );
        let mut db = SqlDb::new();
        db.set_catalog(C, catalog);
        let base: Arc<str> = Arc::from(text.as_str());
        let (dctx, flavor) = ctx(DialectId::Postgres);
        db.open(F, base.clone(), dctx, flavor, &config(ResolveMode::Playground));
        {
            let a = db.analysis();
            let _ = diagnostics(&a, F, TextRange::up_to(ts(base.len()))).unwrap();
        }
        let mut rng = Rng::new(0x7443_0003);
        let mut times = Vec::new();
        for _ in 0..500 {
            let mut at = rng.below(text.len());
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            let mut edited = String::with_capacity(text.len() + 1);
            edited.push_str(&text[..at]);
            edited.push('x');
            edited.push_str(&text[at..]);
            let started = Instant::now();
            db.set_text(F, Arc::from(edited));
            let a = db.analysis();
            let caret = ts(at + 1);
            let _ = diagnostics(&a, F, TextRange::empty(caret)).unwrap();
            let _ = completions(&a, F, caret, Trigger::Typing, &CompletionConfig::default())
                .unwrap();
            times.push(started.elapsed());
            drop(a);
            db.set_text(F, base.clone());
            let _ = db.analysis().statement_count(F).unwrap();
        }
        (
            Stats::of(&mut times),
            format!("\"bytes\":{},\"keystrokes\":500", text.len()),
        )
    });
    let ok = emit(
        "P3",
        "typing_p95_with_analysis_engine",
        &stats,
        Some(Budget {
            stat: "p95",
            ms: 16.0,
        }),
        &extra,
    );
    assert!(ok, "P3 (engine): p95 {:.2} ms", stats.p95);
}
