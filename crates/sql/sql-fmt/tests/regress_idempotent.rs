//! M5 Task 30: the PostgreSQL regression corpus through the formatter (E4, R-M5-29).
//!
//! Every statement of the REL_17_2 regression scripts (split as the editor splits a psql
//! script) that our Strict parser accepts is formatted alone with the Default preset: it must
//! be formatted (≥ 95 % of them, R-M5-29) or skipped for an enumerated reason, and every
//! formatted one must pass `verify::check` (tokens, comments, libpg_query's fingerprint) and
//! format again to itself. A verification failure outside "verbatim by design" fails the test
//! and is listed.
//!
//! Needs the corpus (network once; pinned by digest, re-checked here):
//!
//! ```text
//! cargo xtask fetch-pg-regress --tag REL_17_2
//! cargo test --release -p sql-fmt --test regress_idempotent -- --ignored
//! ```
//!
//! **Deviation (ADR 0010 `## m5-t30`):** the plan gates this test on a `differential` feature,
//! which `sql-fmt`'s manifest does not have (no manifest edits in Task 30); it is `#[ignore]`d
//! instead and runs in the gate's `--ignored` line and the nightly `sql-differential` job.

use std::collections::BTreeMap;
use std::path::Path;

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_fmt::{FormatOptions, ParsedStmt, Preset, SkipReason, format_range};
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_split::{SplitMode, SplitStart, split_from};
use sql_text::{TextRange, TextSize};

/// FNV-1a 64 of the REL_17_2 `sql/` files (`sql_testkit::differential::CORPUS_FNV`, which this
/// crate cannot name without the `differential` feature): names and bytes, each NUL-ended.
const CORPUS_FNV: u64 = 0x554f_b3ec_6a78_0bf3;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn corpus() -> Vec<(String, Vec<u8>)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target-pg-regress/REL_17_2/sql");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| {
            panic!(
                "{}: {e}; run `cargo xtask fetch-pg-regress --tag REL_17_2`",
                dir.display()
            )
        })
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".sql"))
        .collect();
    names.sort();
    let files: Vec<(String, Vec<u8>)> = names
        .into_iter()
        .map(|n| {
            let b = std::fs::read(dir.join(&n)).expect("a corpus file");
            (n, b)
        })
        .collect();
    let mut stream = Vec::new();
    for (n, b) in &files {
        stream.extend_from_slice(n.as_bytes());
        stream.push(0);
        stream.extend_from_slice(b);
        stream.push(0);
    }
    assert_eq!(fnv1a(&stream), CORPUS_FNV, "the corpus is not REL_17_2's");
    files
}

fn size(n: usize) -> TextSize {
    TextSize::try_from(n).expect("a statement below 4 GiB")
}

#[derive(Default)]
struct Tally {
    accepted: usize,
    formatted: usize,
    /// Formatted with at least one edit.
    changed: usize,
    skipped: BTreeMap<String, usize>,
    failures: Vec<String>,
}

/// One Strict-accepted statement formatted alone.
fn one(stmt: &str, ctx: &DialectCtx, opts: &FormatOptions, t: &mut Tally, at: &str) {
    let whole = TextRange::up_to(size(stmt.len()));
    let p = parse_statement(stmt, ctx, ParseMode::Tolerant, Limits::EDITOR);
    let stmts = [ParsedStmt {
        range: whole,
        parse: &p,
    }];
    let r = format_range(stmt, &stmts, whole, opts, ctx);
    if let Some((_, why)) = r.skipped.first() {
        *t.skipped.entry(format!("{why:?}")).or_default() += 1;
        if matches!(
            why,
            SkipReason::VerifyFailed | SkipReason::CommentUnplaceable
        ) {
            t.failures.push(format!("{at}: {why:?}: {}", head(stmt)));
        }
        return;
    }
    t.formatted += 1;
    t.changed += usize::from(!r.edits.is_empty());
    let mut out = stmt.to_owned();
    for e in r.edits.iter().rev() {
        e.apply(&mut out).expect("an edit inside the statement");
    }
    if let Err(e) =
        sql_fmt::verify::check(stmt, &out, ctx, sql_fmt::AllowedChanges::KeywordCaseOnly)
    {
        t.failures
            .push(format!("{at}: check {e:?}: {}", head(stmt)));
        return;
    }
    let p2 = parse_statement(&out, ctx, ParseMode::Tolerant, Limits::EDITOR);
    let whole2 = TextRange::up_to(size(out.len()));
    let again = format_range(
        &out,
        &[ParsedStmt {
            range: whole2,
            parse: &p2,
        }],
        whole2,
        opts,
        ctx,
    );
    if !again.edits.is_empty() || !again.skipped.is_empty() {
        t.failures
            .push(format!("{at}: not idempotent: {}", head(stmt)));
    }
}

fn head(s: &str) -> String {
    let mut end = s.len().min(100);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].replace('\n', "⏎")
}

/// The Strict-accepted statements of the corpus formatted with `opts`.
fn run(opts: FormatOptions) -> Tally {
    let thread = sql_text::stack::spawn_big_stack("fmt-regress".into(), move || {
        let ctx = DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(17, 2, 0)));
        let mut t = Tally::default();
        for (name, bytes) in corpus() {
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            let split = split_from(
                text,
                &ctx,
                ClientFlavor::Psql,
                SplitMode::Editor,
                &SplitStart::default(),
            );
            for s in split.statements() {
                let stmt = &text[s.strict];
                let strict = parse_statement(stmt, &ctx, ParseMode::Strict, Limits::EDITOR);
                if validate_strict(&strict, &ctx).is_err() {
                    continue;
                }
                t.accepted += 1;
                let at = format!("{name}@{}", u32::from(s.strict.start()));
                one(stmt, &ctx, &opts, &mut t, &at);
            }
        }
        t
    })
    .expect("a thread");
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[test]
#[ignore = "needs the fetched PG regression corpus (cargo xtask fetch-pg-regress); the gate and the nightly job run it with --ignored"]
fn pg_regress_formats_idempotently() {
    // Default for the floor (R-M5-29); Compact and Aligned at a narrow width for the failures
    // only (they break and align far more).
    let narrow = |preset| FormatOptions {
        line_width: 60,
        ..FormatOptions::preset(preset)
    };
    let runs = [
        ("default", FormatOptions::default()),
        ("compact-60", narrow(Preset::Compact)),
        ("aligned-60", narrow(Preset::Aligned)),
    ];
    let mut failures = 0;
    let mut floor = None;
    for (label, opts) in runs {
        let t = run(opts);
        println!(
            "HV-FACT m5-t30 pg_regress[{label}] strict_accepted={} formatted={} ({:.1} %) changed={} skipped={:?}",
            t.accepted,
            t.formatted,
            100.0 * t.formatted as f64 / t.accepted.max(1) as f64,
            t.changed,
            t.skipped
        );
        for f in &t.failures {
            println!("HV-FAIL [{label}] {f}");
        }
        failures += t.failures.len();
        floor.get_or_insert((t.formatted, t.accepted));
    }
    let (formatted, accepted) = floor.expect("the default run");
    assert!(accepted > 1000, "too few accepted statements: {accepted}");
    assert_eq!(
        failures, 0,
        "verification failures outside verbatim by design (listed above)"
    );
    // R-M5-29: ≥ 95 % of the Strict-accepted statements formatted, not skipped.
    assert!(
        formatted * 100 >= accepted * 95,
        "{formatted} of {accepted} formatted"
    );
}
