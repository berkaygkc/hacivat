//! `cargo xtask bench-ide [--check-budget] [--out <file>] [--only <crate>]` (M5 Task 43): runs the
//! M5 perf tests as subprocesses (`HACIVAT_PERF=1 cargo test --release -p <crate> --test <file>
//! -- --ignored --nocapture --test-threads 1`; xtask takes no SQL crate, T1a I3), collects every
//! `bench-ide: {json}` line they print (`sql_testkit::perf::emit`) and writes them as one JSON
//! report, by default `target/bench-ide.json`.
//!
//! The suites ([`SUITES`]): P1 and P6 over `MemCatalog`, P3/P4 (the engine's part) and the
//! title job (`sql-ide`), P1/P6 over M4's `SnapshotView` (`hacivat-sql-editor`), P5
//! (`sql-sema`'s counting allocator), P7 (`sql-parser`), P8/P8b (`sql-safety`), P13 (`sql-fmt`),
//! P9/P11/P12 and P3 with wrap (`hacivat-ui-editor`).
//!
//! Without `--check-budget` the report is a relative signal (hosted CI, L2): a test that fails
//! its budget still leaves its line, and the command succeeds. With `--check-budget` (the
//! nightly and the gate on the PO's Mac) it fails when any suite failed or any line says
//! `"pass":false`.
//!
//! ## m5-t01a-seams: a new command beside `bench-sql` (M3's SQL text benches) rather than an
//! extension of it: the M5 budgets and report rows are Task 43's own.

use std::path::PathBuf;
use std::process::{Command, ExitCode};

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};

/// The prefix of a result line.
pub(crate) const PREFIX: &str = "bench-ide: ";

/// The report's format version.
const SCHEMA: u32 = 1;

/// The perf suites: (package, test file, extra cargo arguments).
pub(crate) const SUITES: &[(&str, &str, &[&str])] = &[
    ("sql-parser", "perf_m5", &[]),
    ("sql-safety", "perf_m5", &[]),
    ("sql-fmt", "perf_m5", &[]),
    ("sql-sema", "memory", &[]),
    ("sql-ide", "perf_m5", &[]),
    ("hacivat-sql-editor", "perf_m5", &[]),
    ("hacivat-ui-editor", "perf_m5", &[]),
    ("hacivat-ui-editor", "completion_popup", &[]),
];

/// The command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Args {
    pub check_budget: bool,
    pub out: Option<PathBuf>,
    pub only: Option<String>,
}

pub(crate) fn parse(args: &[String]) -> Result<Args> {
    let mut out = Args {
        check_budget: false,
        out: None,
        only: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--check-budget" => out.check_budget = true,
            "--out" => out.out = Some(PathBuf::from(it.next().context("--out needs a path")?)),
            "--only" => out.only = Some(it.next().context("--only needs a crate")?.clone()),
            other => bail!(
                "unknown argument {other:?} (usage: bench-ide [--check-budget] [--out <file>] [--only <crate>])"
            ),
        }
    }
    Ok(out)
}

pub fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(2).collect();
    match parse(&args).and_then(run_inner) {
        Ok((path, ok)) => {
            println!("bench-ide: wrote {}", path.display());
            if ok {
                ExitCode::SUCCESS
            } else {
                eprintln!("xtask bench-ide: a budget was missed (see the report)");
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("xtask bench-ide: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_inner(args: Args) -> Result<(PathBuf, bool)> {
    let root = crate::workspace_root();
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| root.join("target").join("bench-ide.json"));
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut results = Vec::new();
    let mut suites = Vec::new();
    for (package, test, extra) in SUITES {
        if args.only.as_deref().is_some_and(|o| o != *package) {
            continue;
        }
        println!("bench-ide: {package} --test {test}");
        let output = Command::new(&cargo)
            .current_dir(&root)
            .args(["test", "--release", "--locked", "-p", package, "--test", test])
            .args(*extra)
            .args(["--", "--ignored", "--nocapture", "--test-threads", "1"])
            .env("HACIVAT_PERF", "1")
            .output()
            .with_context(|| format!("running {package} --test {test}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let lines = collect(&stdout)?;
        if !output.status.success() {
            eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        }
        suites.push(json!({
            "package": package,
            "test": test,
            "ok": output.status.success(),
            "results": lines.len(),
        }));
        results.extend(lines);
    }
    if results.is_empty() {
        bail!("no suite printed a result (was HACIVAT_PERF=1 passed?)");
    }
    let commit = Command::new("git")
        .current_dir(&root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    let report = report(suites, results, commit.as_deref());
    crate::bench_sql::write_report(&out, &report)?;
    Ok((out, !args.check_budget || all_pass(&report)))
}

/// Every result line of a suite's output, parsed; an error for a line that does not parse or
/// has no name. A suite may print none (a test that failed before its line).
pub(crate) fn collect(stdout: &str) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let Some(body) = line.trim_start().strip_prefix(PREFIX) else {
            continue;
        };
        let v: Value =
            serde_json::from_str(body).with_context(|| format!("a result line: {line:?}"))?;
        if v.get("name").and_then(Value::as_str).is_none() {
            bail!("a result without a name: {line:?}");
        }
        out.push(v);
    }
    Ok(out)
}

/// The report: format version, tool, commit when known, the suites and the results in order.
pub(crate) fn report(suites: Vec<Value>, results: Vec<Value>, commit: Option<&str>) -> Value {
    json!({
        "schema": SCHEMA,
        "tool": "bench-ide",
        "commit": commit,
        "note": "budgets as in plan-m5 Task 43 (P1-P13); hosted CI is a relative signal only (L2)",
        "suites": suites,
        "results": results,
    })
}

/// Whether every suite passed and no result line missed its budget.
pub(crate) fn all_pass(report: &Value) -> bool {
    let suites_ok = report["suites"]
        .as_array()
        .is_some_and(|s| s.iter().all(|x| x["ok"] == Value::Bool(true)));
    let lines_ok = report["results"]
        .as_array()
        .is_some_and(|r| r.iter().all(|x| x["pass"] != Value::Bool(false)));
    suites_ok && lines_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: &str = "\
running 2 tests
bench-ide: {\"id\":\"P1\",\"name\":\"completion_1mb_pg_playground\",\"n\":1000,\"best_ms\":0.5,\"p50_ms\":1.0,\"p95_ms\":3.2,\"p99_ms\":4.0,\"max_ms\":9.0,\"stat\":\"p95\",\"budget_ms\":20.0,\"pass\":true,\"bytes\":1048600}
noise
bench-ide: {\"id\":\"P7\",\"name\":\"parser_throughput\",\"value\":61.2,\"unit\":\"MB/s\",\"max\":null,\"pass\":true}
test completion ... ok
";

    #[test]
    fn bench_ide_collects_lines_and_writes_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("bench-ide.json");
        let results = collect(OUTPUT).unwrap();
        assert_eq!(results.len(), 2);
        let suites = vec![json!({"package": "sql-ide", "test": "perf_m5", "ok": true, "results": 2})];
        let r = report(suites, results, Some("abc"));
        crate::bench_sql::write_report(&path, &r).unwrap();
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back["tool"], "bench-ide");
        assert_eq!(back["commit"], "abc");
        assert_eq!(back["results"][0]["id"], "P1");
        assert_eq!(back["results"][1]["unit"], "MB/s");
        assert!(all_pass(&back));
    }

    #[test]
    fn the_budget_check_fails_on_a_missed_line_or_a_failed_suite() {
        let ok = vec![json!({"package": "p", "test": "t", "ok": true, "results": 1})];
        let bad = vec![json!({"package": "p", "test": "t", "ok": false, "results": 1})];
        let pass = vec![json!({"name": "a", "pass": true})];
        let miss = vec![json!({"name": "a", "pass": false})];
        assert!(all_pass(&report(ok.clone(), pass.clone(), None)));
        assert!(!all_pass(&report(ok, miss, None)));
        assert!(!all_pass(&report(bad, pass, None)));
        assert!(collect("bench-ide: {not json}\n").is_err());
        assert!(collect("bench-ide: {\"id\":\"P1\"}\n").is_err());
        assert!(collect("nothing\n").unwrap().is_empty());
    }

    #[test]
    fn arguments_parse() {
        let a = |s: &[&str]| parse(&s.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(
            a(&["--check-budget", "--only", "sql-ide"]).unwrap(),
            Args {
                check_budget: true,
                out: None,
                only: Some("sql-ide".into()),
            }
        );
        assert_eq!(a(&["--out", "x.json"]).unwrap().out, Some(PathBuf::from("x.json")));
        assert!(a(&["--frobnicate"]).is_err());
        assert!(a(&["--out"]).is_err());
        // Every suite names a perf test file that exists.
        let root = crate::workspace_root();
        for (package, test, _) in SUITES {
            let dir = match *package {
                "hacivat-sql-editor" => "crates/app/hacivat-sql-editor".to_string(),
                "hacivat-ui-editor" => "crates/ui/hacivat-ui-editor".to_string(),
                p => format!("crates/sql/{p}"),
            };
            let f = root.join(dir).join("tests").join(format!("{test}.rs"));
            assert!(f.is_file(), "{}", f.display());
        }
    }
}
