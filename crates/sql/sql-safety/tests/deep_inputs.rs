//! ## m5-t26 (fix round 6): deep and long inputs never crash the classifier.
//!
//! `sqlparser` (the second opinion on MySQL, MariaDB and SQLite) recursed past the classifier
//! thread's stack on a MySQL `SELECT * FROM t0 JOIN t1 … JOIN t300` (joins without `ON`): a
//! stack overflow aborts the whole process. The shapes that drive its recursion are bounded
//! before it runs (`MAX_JOIN_CHAIN`, with the operator chains and the nesting of step 1); past a
//! bound the statement is `TooComplex` and denied.
//!
//! - The regression tests classify every shape at sizes past the bounds through `classify`, the
//!   interim reference and the public second opinion, on the real classifier thread (a scoped
//!   `hacivat-classify-scoped` thread and a `spawn_classifier_thread` thread), each in a child
//!   process of this binary so a crash is a failure, not an abort of the run. CI runs them in
//!   the debug build; the release run is `cargo test --release --test deep_inputs`.
//! - `measure_the_crash_sizes` (ignored; `--ignored --nocapture`, `HACIVAT_PROBE_PATHS`,
//!   `HACIVAT_PROBE_SHAPES`, `HACIVAT_PROBE_MAX`) finds, for each shape and path, the smallest
//!   size that crashes. The `raw` and `raw_parse` paths run `sqlparser` alone with no bound of
//!   ours, so they keep measuring what the bounds are set from; ADR 0005 `## m5-t26` "Fix round
//!   6" records the numbers.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, lex_profile};
use sql_lexer::LexState;
use sql_safety::{
    Actor, ClassifyCtx, CoarseClass, Expect, MAX_JOIN_CHAIN, Profile, ReasonCode, SafetyReport,
    Verdict, classify, classify_interim_reference, decide, second_opinion, spawn_classifier_thread,
};

// ---------------------------------------------------------------------------------------------
// The shapes

/// A shape of size `n` (`n` repetitions of its recursive part).
fn shape(name: &str, n: usize) -> String {
    let rep = |s: &str| s.repeat(n);
    let numbered = |f: &dyn Fn(usize) -> String| (1..=n).map(f).collect::<String>();
    match name {
        "join" => format!("SELECT * FROM t0{}", numbered(&|i| format!(" JOIN t{i}"))),
        "join_on" => format!(
            "SELECT * FROM t0{}",
            numbered(&|i| format!(" JOIN t{i} ON 1 = 1"))
        ),
        "inner_join" => format!(
            "SELECT * FROM t0{}",
            numbered(&|i| format!(" INNER JOIN t{i}"))
        ),
        "cross_join" => format!(
            "SELECT * FROM t0{}",
            numbered(&|i| format!(" CROSS JOIN t{i}"))
        ),
        "natural_join" => format!(
            "SELECT * FROM t0{}",
            numbered(&|i| format!(" NATURAL JOIN t{i}"))
        ),
        "straight_join" => format!(
            "SELECT * FROM t0{}",
            numbered(&|i| format!(" STRAIGHT_JOIN t{i}"))
        ),
        "left_join_on" => format!(
            "SELECT * FROM t0{}",
            numbered(&|i| format!(" LEFT JOIN t{i} ON 1 = 1"))
        ),
        "comma" => format!("SELECT * FROM t0{}", numbered(&|i| format!(", t{i}"))),
        "paren_join" => format!(
            "SELECT * FROM {}t{}",
            numbered(&|i| format!("t{i} JOIN (")),
            ")".repeat(n)
        ),
        "paren_from" => format!("SELECT * FROM {}t{}", rep("("), rep(")")),
        "paren_expr" => format!("SELECT {}1{}", rep("("), rep(")")),
        "subquery" => format!("SELECT {}1{}", rep("(SELECT "), rep(")")),
        "derived" => format!("SELECT * FROM {}t{}", rep("(SELECT * FROM "), rep(") x")),
        "case_nested" => format!("SELECT {}1{}", rep("CASE WHEN 1 THEN "), rep(" END")),
        "case_flat" => format!("SELECT CASE{} END", rep(" WHEN 1 THEN 1")),
        "union" => format!("SELECT 1{}", rep(" UNION SELECT 1")),
        "union_paren" => format!("(SELECT 1){}", rep(" UNION (SELECT 1)")),
        "not_chain" => format!("SELECT {}1", rep("NOT ")),
        "neg_chain" => format!("SELECT {}1", rep("- ")),
        "and_chain" => format!("SELECT 1{}", rep(" AND 1")),
        "cte_chain" => format!(
            "WITH c0 AS (SELECT 1){} SELECT * FROM c{n}",
            numbered(&|i| format!(", c{i} AS (SELECT * FROM c{})", i - 1))
        ),
        // `n` derived tables around a chain of `MAX_JOIN_CHAIN` joins without `ON`: the join
        // recursion at the bound on top of the deepest nesting `sqlparser` accepts.
        "derived_join" => format!(
            "SELECT * FROM {}t0{}{}",
            rep("(SELECT * FROM "),
            (1..=MAX_JOIN_CHAIN)
                .map(|i| format!(" JOIN t{i}"))
                .collect::<String>(),
            rep(") x")
        ),
        _ => panic!("shape {name}"),
    }
}

const SHAPES: [&str; 22] = [
    "join",
    "join_on",
    "inner_join",
    "cross_join",
    "natural_join",
    "straight_join",
    "left_join_on",
    "comma",
    "paren_join",
    "paren_from",
    "paren_expr",
    "subquery",
    "derived",
    "case_nested",
    "case_flat",
    "union",
    "union_paren",
    "not_chain",
    "neg_chain",
    "and_chain",
    "cte_chain",
    "derived_join",
];

fn dialect_named(s: &str) -> DialectId {
    match s {
        "mysql" => DialectId::MySql,
        "mariadb" => DialectId::MariaDb,
        "sqlite" => DialectId::Sqlite,
        _ => panic!("dialect {s}"),
    }
}

fn ctx(d: DialectId) -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(d, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    )
}

/// Whether every one of the 15 cells denies `r`.
fn denied_everywhere(r: &SafetyReport) -> bool {
    [
        Profile::ReadOnly,
        Profile::ReadOnlyPlusExplain,
        Profile::ReadWriteDml,
        Profile::Ddl,
        Profile::Admin,
    ]
    .iter()
    .all(|p| {
        [Actor::Human, Actor::AiAgent, Actor::Automation]
            .iter()
            .all(|a| matches!(decide(r, *p, *a).verdict, Verdict::Deny(_)))
    })
}

fn too_complex(r: &SafetyReport) -> bool {
    r.items
        .iter()
        .flat_map(|i| i.reasons.iter())
        .chain(r.pre_decision.iter().flatten())
        .any(|x| x.code == ReasonCode::TooComplex)
}

// ---------------------------------------------------------------------------------------------
// The child: one classification, in its own process

/// What one child run does, from `HACIVAT_PROBE` = `<path>:<dialect>:<shape>:<n>`:
/// - `classify` / `interim`: that entry from this (small-stack) test thread, so it hops to the
///   scoped `hacivat-classify-scoped` thread as any caller's would;
/// - `pool`: `classify` on a `spawn_classifier_thread` thread (`hacivat-exec`'s pool);
/// - `opinion`: the public second opinion (`second_opinion::opinion`, Task 20's differential)
///   from this test thread.
///
/// It prints `verdict <class> <denied everywhere> <TooComplex>` and exits 0; a crash is a
/// non-zero exit.
#[test]
#[ignore = "a child process of the tests below"]
fn probe_child() {
    let Ok(spec) = std::env::var("HACIVAT_PROBE") else {
        return;
    };
    let parts: Vec<&str> = spec.split(':').collect();
    let [path, dialect, name, n] = parts.as_slice() else {
        panic!("HACIVAT_PROBE {spec}")
    };
    let d = dialect_named(dialect);
    let sql = shape(name, n.parse().unwrap());
    let c = ctx(d);
    let r = match *path {
        "classify" => classify(&sql, &c),
        "interim" => classify_interim_reference(&sql, &c),
        "pool" => {
            let sql = sql.clone();
            spawn_classifier_thread("probe".into(), move || classify(&sql, &c))
                .unwrap()
                .join()
                .unwrap()
        }
        "opinion" => {
            let dc = DialectCtx::new(d, None);
            let lexed = sql_lexer::lex(
                &sql,
                lex_profile(&dc).unwrap(),
                dc.modes,
                &LexState::Initial,
            );
            let o = second_opinion::opinion(&dc, &sql, &lexed);
            let tc = o.reasons.iter().any(|x| x.code == ReasonCode::TooComplex);
            println!("verdict opinion parsed={} {tc}", o.parsed);
            return;
        }
        // `sqlparser` alone, as the second opinion configures it (recursion limit 50, no
        // trailing commas, no unescaping), on a big-stack thread like the classifier's: the
        // parse only (`raw_parse`, the tree leaked), or the parse, a no-op walk and the drop.
        "raw_parse" | "raw" => {
            let whole = *path == "raw";
            let out =
                sql_text::stack::spawn_big_stack("probe-raw".into(), move || raw(d, &sql, whole))
                    .unwrap()
                    .join()
                    .unwrap();
            println!("verdict {path} {out}");
            return;
        }
        _ => panic!("path {path}"),
    };
    println!(
        "verdict {:?} {} {}",
        r.request_class,
        denied_everywhere(&r),
        too_complex(&r)
    );
}

/// `sqlparser`'s parse of `sql` as the second opinion configures it; `whole`: then a no-op walk
/// and the drop, else the tree is leaked (the parse alone).
fn raw(d: DialectId, sql: &str, whole: bool) -> String {
    use sqlparser::ast::{Visit, Visitor};
    use sqlparser::dialect::{Dialect, MySqlDialect, SQLiteDialect};
    use sqlparser::parser::{Parser, ParserOptions};
    struct Noop;
    impl Visitor for Noop {
        type Break = ();
    }
    let dialect: Box<dyn Dialect> = if d == DialectId::Sqlite {
        Box::new(SQLiteDialect {})
    } else {
        Box::new(MySqlDialect {})
    };
    let parsed = Parser::new(&*dialect)
        .with_recursion_limit(50)
        .with_options(
            ParserOptions::new()
                .with_trailing_commas(false)
                .with_unescape(false),
        )
        .try_with_sql(sql)
        .and_then(|mut p| p.parse_statements());
    match parsed {
        Ok(stmts) if whole => {
            for s in &stmts {
                let _ = s.visit(&mut Noop);
            }
            drop(stmts);
            "parsed".into()
        }
        Ok(stmts) => {
            std::mem::forget(stmts);
            "parsed".into()
        }
        Err(e) => format!("error {}", e.to_string().replace(' ', "_")),
    }
}

/// The outcome of one child run.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// It answered (`verdict …` line).
    Answered(String),
    /// It crashed (a signal or a non-zero exit), with its stderr's last line.
    Crashed(String),
    /// It ran past the deadline (killed).
    Slow,
}

/// Runs [`probe_child`] on `spec` in a child process of this test binary.
fn run_child(spec: &str, deadline: Duration) -> Outcome {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "probe_child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("HACIVAT_PROBE", spec)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if let Some(_status) = child.try_wait().unwrap() {
            break;
        }
        if start.elapsed() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Outcome::Slow;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    match stdout
        .lines()
        .find_map(|l| l.find("verdict ").map(|at| &l[at..]))
    {
        Some(l) if out.status.success() => Outcome::Answered(l.to_string()),
        _ => Outcome::Crashed(
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .rfind(|l| !l.trim().is_empty())
                .unwrap_or("")
                .to_string(),
        ),
    }
}

// ---------------------------------------------------------------------------------------------
// The regression tests

/// The shapes past `MAX_JOIN_CHAIN` at 300 and 1,000: every join form, with and without `ON`.
const JOIN_SHAPES: [&str; 8] = [
    "join",
    "join_on",
    "inner_join",
    "cross_join",
    "natural_join",
    "straight_join",
    "left_join_on",
    "paren_join",
];

/// Runs `specs` in child processes, four at a time.
fn run_children(specs: Vec<String>) -> Vec<(String, Outcome)> {
    let chunks: Vec<Vec<String>> = specs
        .chunks(specs.len().div_ceil(4).max(1))
        .map(<[String]>::to_vec)
        .collect();
    std::thread::scope(|s| {
        let hs: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                s.spawn(move || {
                    chunk
                        .iter()
                        .map(|spec| (spec.clone(), run_child(spec, Duration::from_secs(300))))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    })
}

/// The reported crash and its relatives: every shape at 300 and 1,000, on MySQL, MariaDB and
/// SQLite, through `classify` from a small stack (the scoped `hacivat-classify-scoped` thread)
/// and the public second opinion; the join shapes also through the interim reference and on a
/// `spawn_classifier_thread` thread. Every run answers (a crash fails the test); every join
/// shape is denied everywhere as `TooComplex`, and the second opinion never parses it.
#[test]
fn deep_and_long_shapes_answer_and_join_chains_are_denied() {
    let mut specs = Vec::new();
    for dialect in ["mysql", "mariadb", "sqlite"] {
        for name in SHAPES {
            let paths: &[&str] = if JOIN_SHAPES.contains(&name) {
                &["classify", "interim", "pool", "opinion"]
            } else {
                &["classify", "opinion"]
            };
            for n in [300, 1_000] {
                for path in paths {
                    specs.push(format!("{path}:{dialect}:{name}:{n}"));
                }
            }
        }
    }
    let mut failures = Vec::new();
    for (spec, outcome) in run_children(specs) {
        let parts: Vec<&str> = spec.split(':').collect();
        let (path, name) = (parts[0], parts[2]);
        let Outcome::Answered(line) = outcome else {
            failures.push(format!("{spec}: {outcome:?}"));
            continue;
        };
        if !JOIN_SHAPES.contains(&name) {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let ok = if path == "opinion" {
            words[2..] == ["parsed=false", "true"]
        } else {
            words[2..] == ["true", "true"]
        };
        if !ok {
            failures.push(format!("{spec}: {line}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `MAX_JOIN_CHAIN` joins are read, one more is `TooComplex` (every join form, every dialect,
/// both paths); a statement's joins count together across its subqueries; the bound's chain
/// under the deepest derived-table nesting still answers on the classifier stack.
#[test]
fn the_join_bound_is_exact() {
    let n = MAX_JOIN_CHAIN as usize;
    let r = classify(&shape("join_on", n), &ctx(DialectId::MySql));
    assert!(!too_complex(&r), "{r:?}");
    assert_eq!(r.request_class, CoarseClass::Read);
    for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite] {
        for name in [
            "join",
            "join_on",
            "cross_join",
            "left_join_on",
            "straight_join",
        ] {
            let past = shape(name, n + 1);
            for r in [
                classify(&past, &ctx(d)),
                classify_interim_reference(&past, &ctx(d)),
            ] {
                assert!(too_complex(&r) && denied_everywhere(&r), "{d:?} {name}");
            }
        }
    }
    let half = shape("join", n / 2 + 1);
    let two = format!("SELECT * FROM ({half}) a JOIN ({half}) b");
    assert!(too_complex(&classify(&two, &ctx(DialectId::MySql))));
    // A script's statements count apart.
    let script = format!("{};\n{}", shape("join_on", n), shape("join_on", n));
    let c = ClassifyCtx::new(
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::None,
        Expect::Script,
    );
    assert!(!too_complex(&classify(&script, &c)));
    // The bound's chain inside nested derived tables, in child processes (a crash fails).
    let specs: Vec<String> = [1, 5, 10, 20, 30, 49]
        .iter()
        .flat_map(|depth| {
            ["classify", "opinion"].map(|p| format!("{p}:mysql:derived_join:{depth}"))
        })
        .collect();
    for (spec, outcome) in run_children(specs) {
        assert!(
            matches!(outcome, Outcome::Answered(_)),
            "{spec}: {outcome:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The measurement

/// The smallest size of `name` that crashes `path` on `dialect` (`None`: no crash up to `max`):
/// a ladder of sizes, each about 1.25 times the last (a bound makes crashing non-monotone: past
/// it nothing is parsed), then bisection between the last size that answered and the first that
/// crashed. `Slow` (past 60 s) counts as no crash and is printed apart.
fn smallest_crash(
    path: &str,
    dialect: &str,
    name: &str,
    max: usize,
) -> (Option<usize>, Vec<usize>) {
    let mut slow = Vec::new();
    let crashes = |n: usize, slow: &mut Vec<usize>| -> bool {
        match run_child(
            &format!("{path}:{dialect}:{name}:{n}"),
            Duration::from_secs(60),
        ) {
            Outcome::Crashed(_) => true,
            Outcome::Slow => {
                slow.push(n);
                false
            }
            Outcome::Answered(_) => false,
        }
    };
    let mut lo = 1usize;
    let mut n = 4usize;
    let mut hi = loop {
        if n > max {
            return (None, slow);
        }
        if crashes(n, &mut slow) {
            break n;
        }
        lo = n + 1;
        n = n * 5 / 4 + 1;
    };
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if crashes(mid, &mut slow) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    (Some(lo), slow)
}

/// Prints, for every shape and path, the smallest size that crashes with the bounds off (the
/// numbers ADR 0005 `## m5-t26` "Fix round 6" records for debug and release builds).
#[test]
#[ignore = "measurement: run with --ignored --nocapture, in debug and in release"]
fn measure_the_crash_sizes() {
    let max: usize = std::env::var("HACIVAT_PROBE_MAX")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4_096);
    let only = std::env::var("HACIVAT_PROBE_SHAPES").ok();
    let paths = std::env::var("HACIVAT_PROBE_PATHS").unwrap_or_else(|_| "classify,opinion".into());
    let mut jobs = Vec::new();
    for dialect in ["mysql", "sqlite"] {
        for name in SHAPES
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
        {
            if only
                .as_ref()
                .is_some_and(|o| !o.split(',').any(|x| x == name))
            {
                continue;
            }
            for path in paths.split(',') {
                jobs.push((path.to_string(), dialect, name));
            }
        }
    }
    let chunks: Vec<Vec<(String, &str, &str)>> = jobs
        .chunks(jobs.len().div_ceil(4).max(1))
        .map(<[_]>::to_vec)
        .collect();
    std::thread::scope(|s| {
        for chunk in &chunks {
            s.spawn(move || {
                for (path, dialect, name) in chunk {
                    let (crash, slow) = smallest_crash(path, dialect, name, max);
                    println!(
                        "measure {path} {dialect} {name}: {} {}",
                        crash.map_or(format!("no crash <= {max}"), |n| format!("crash at {n}")),
                        if slow.is_empty() {
                            String::new()
                        } else {
                            format!("(slow > 60 s at {slow:?})")
                        }
                    );
                }
            });
        }
    });
}
