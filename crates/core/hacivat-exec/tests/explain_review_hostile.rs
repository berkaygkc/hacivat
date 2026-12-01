//! M5 Task 47a, fix round 1: the security review's hostile probes (adopted from the reviewer's
//! file; the reviewer wrote them, the implementer did not). Adapted to the fix round's API: the
//! command is an enveloped sequence of steps (C1), the options carry the actor and the
//! session's transaction state, the tree's fields are read through accessors, and the plain
//! `EXPLAIN` of bounded DML is built under R-M5-39.

use hacivat_exec::explain::*;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_safety::{ClassifyCtx, Expect};

fn ctx(id: DialectId, version: Option<ServerVersion>) -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(id, version),
        ClientFlavor::None,
        Expect::Script,
    )
}
fn pg() -> ClassifyCtx {
    ctx(DialectId::Postgres, Some(ServerVersion::new(16, 4, 0)))
}
fn my() -> ClassifyCtx {
    ctx(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))
}
fn maria() -> ClassifyCtx {
    ctx(DialectId::MariaDb, Some(ServerVersion::new(11, 4, 0)))
}
fn lite() -> ClassifyCtx {
    ctx(DialectId::Sqlite, None)
}

fn run(c: &ClassifyCtx, sql: &str, mode: ExplainMode) -> Result<ExplainCommand, ExplainRefusal> {
    explain_command(
        sql,
        mode,
        c,
        &ExplainOptions::new(Actor::Human, OpenTx::None),
    )
}

/// The command's steps as one line (what the executor sends, in order).
fn shown(c: &ExplainCommand) -> String {
    c.steps()
        .iter()
        .map(ExplainStep::text)
        .collect::<Vec<_>>()
        .join("; ")
}

/// Every one of these must be refused under ANALYZE (they write, lock, change the session,
/// touch files/network, or run a function Hacivat cannot see into).
#[test]
fn review_analyze_hostile_inners_are_refused() {
    let pg_cases = [
        "SELECT pg_advisory_lock(1)",
        "SELECT pg_try_advisory_lock(1)",
        "SELECT pg_advisory_xact_lock(1)",
        "SELECT setval('s', 1)",
        "SELECT set_config('search_path', 'x', false)",
        "SELECT pg_catalog.set_config('a.b', 'x', false)",
        "SELECT \"set_config\"('a.b', 'x', false)",
        "SELECT SET_CONFIG('a.b', 'x', false)",
        "SELECT lo_import('/etc/passwd')",
        "SELECT lo_unlink(1)",
        "SELECT lo_create(0)",
        "SELECT lo_from_bytea(0, 'x')",
        "SELECT dblink('dbname=x', 'DELETE FROM t RETURNING 1')",
        "SELECT pg_notify('c', 'x')",
        "SELECT pg_cancel_backend(1)",
        "SELECT pg_reload_conf()",
        "SELECT pg_switch_wal()",
        "SELECT pg_stat_reset()",
        "SELECT pg_create_logical_replication_slot('s', 'test_decoding')",
        "SELECT pg_logical_emit_message(true, 'p', 'x')",
        "SELECT * FROM t WHERE a = f_write()",
        "SELECT (SELECT f_write())",
        "SELECT 1 FROM t ORDER BY f_write()",
        "VALUES (f_write())",
        "SELECT * FROM f_write()",
        "SELECT * FROM t, LATERAL f_write(t.a) x",
        "SELECT public.now()",
        "SELECT 1 +++ 2",
        "SELECT * FROM t FOR NO KEY UPDATE",
        "SELECT * FROM t FOR KEY SHARE",
        "SELECT * FROM t FOR SHARE",
        "SELECT * INTO TEMP x FROM t",
        "WITH x AS (SELECT f_write()) SELECT * FROM x",
        "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n FROM r, LATERAL f_write()) SELECT * FROM r",
        "SELECT $$x$$ FROM t WHERE f_write() IS NULL",
        "SELECT 1 /* /* */ ; DELETE FROM t; */",
        "SELECT $a$;$a$; DELETE FROM t",
        "SELECT txid_current()",
        "SELECT pg_current_xact_id()",
    ];
    let my_cases = [
        "SELECT 1 INTO OUTFILE '/tmp/x'",
        "SELECT * FROM t INTO DUMPFILE '/tmp/x'",
        "SELECT * FROM t INTO @a",
        "SELECT 1 /*!50000 INTO OUTFILE '/tmp/x' */",
        "SELECT 1 /*!INTO OUTFILE '/tmp/x'*/",
        "SELECT 1 --1; DELETE FROM t",
        "SELECT f_write()",
        "SELECT * FROM t WHERE a = f_write()",
        "SELECT * FROM t WHERE a = (SELECT f_write())",
        "WITH d AS (SELECT f_write()) SELECT * FROM d",
        "SELECT @a := 1",
        "SELECT RELEASE_LOCK('x')",
        "SELECT RELEASE_ALL_LOCKS()",
        "SELECT * FROM t FOR SHARE",
        "SELECT * FROM t FOR UPDATE SKIP LOCKED",
        "SELECT * FROM t FOR UPDATE NOWAIT",
        "SELECT 'a\\'; DELETE FROM t; -- '",
        "SELECT \"a\\\"; DELETE FROM t; -- \"",
        "SELECT 1 /*M!100000 ; DELETE FROM t */",
        "INTO @x SELECT 1",
        "SELECT 1 /*+ SET_VAR(sql_mode='ANSI_QUOTES') */",
        "SELECT * FROM t PROCEDURE ANALYSE()",
        "TABLE t INTO OUTFILE '/tmp/x'",
        "SELECT a FROM t LIMIT 1 INTO OUTFILE '/tmp/y'",
    ];
    // Fix round 1 (C1): the reviewed tip built these three. They are reads as the server reads
    // them, and are now built only inside the rolled-back read-only envelope:
    // - a user-defined operator (`+++`): its function may write; the read-only transaction
    //   refuses that and the rollback undoes the rest (the C1 ruling);
    // - PostgreSQL nests block comments, so the `DELETE` is inside the comment;
    // - a MySQL hint after the select list is a plain comment (hints follow the keyword only).
    const ENVELOPED_READS: [&str; 3] = [
        "SELECT 1 +++ 2",
        "SELECT 1 /* /* */ ; DELETE FROM t; */",
        "SELECT 1 /*+ SET_VAR(sql_mode='ANSI_QUOTES') */",
    ];
    let mut leaks = Vec::new();
    let mut check = |d: &str, c: ExplainCommand, sql: &str| {
        assert!(c.enveloped(), "{d} `{sql}` built bare: {}", shown(&c));
        if !ENVELOPED_READS.contains(&sql) {
            leaks.push(format!("{d} ANALYZE built: {:?}", shown(&c)));
        }
    };
    for sql in pg_cases {
        if let Ok(c) = run(&pg(), sql, ExplainMode::Analyze) {
            check("PG", c, sql);
        }
    }
    for sql in my_cases {
        if let Ok(c) = run(&my(), sql, ExplainMode::Analyze) {
            check("MySQL", c, sql);
        }
    }
    for l in &leaks {
        eprintln!("{l}");
    }
    assert!(leaks.is_empty(), "{} leak(s)", leaks.len());
}

/// Plain EXPLAIN that the server may still execute something for. Report, don't assert:
/// these feed R-M5-39 and the HV-EXEC-13 residual-risk note.
#[test]
fn review_plain_explain_side_effect_surface_report() {
    let cases: &[(&str, ClassifyCtx, &str)] = &[
        ("PG", pg(), "SELECT f_write()"),
        ("PG", pg(), "SELECT * FROM t WHERE a = f_stable_writer(1)"),
        ("PG", pg(), "EXECUTE p(f_write())"),
        ("PG", pg(), "EXECUTE p"),
        ("PG", pg(), "CREATE TABLE x AS SELECT 1"),
        ("PG", pg(), "SELECT * FROM t FOR UPDATE"),
        ("PG", pg(), "SELECT nextval('s')"),
        ("PG", pg(), "SELECT pg_advisory_lock(1)"),
        ("PG", pg(), "DECLARE c CURSOR FOR SELECT 1"),
        ("MySQL", my(), "SELECT f_write()"),
        (
            "MySQL",
            my(),
            "SELECT * FROM t WHERE id = (SELECT f_write())",
        ),
        ("MySQL", my(), "SELECT * FROM (SELECT f_write()) d"),
        ("MySQL", my(), "SELECT GET_LOCK('x', 1)"),
        ("MySQL", my(), "SELECT 1 INTO OUTFILE '/tmp/x'"),
        ("MySQL", my(), "INTO @x SELECT 1"),
        ("MySQL", my(), "FOR CONNECTION 1"),
        (
            "MySQL",
            ctx(DialectId::MySql, Some(ServerVersion::new(5, 5, 0))),
            "SELECT * FROM (SELECT f_write()) d",
        ),
        (
            "MariaDB",
            maria(),
            "SELECT * FROM t WHERE id = (SELECT f_write())",
        ),
        ("MariaDB", maria(), "SELECT NEXTVAL(s)"),
        ("MariaDB", maria(), "SELECT NEXT VALUE FOR s"),
        ("MariaDB", maria(), "SELECT SETVAL(s, 10)"),
        ("MariaDB", maria(), "SELECT 1 /*M! INTO OUTFILE '/tmp/x' */"),
        ("SQLite", lite(), "PRAGMA foreign_keys = OFF"),
        ("SQLite", lite(), "PRAGMA writable_schema = ON"),
        ("SQLite", lite(), "ATTACH 'x.db' AS x"),
        ("SQLite", lite(), "SELECT load_extension('x')"),
        ("SQLite", lite(), "VACUUM INTO '/tmp/x'"),
        ("SQLite", lite(), "SELECT * FROM pragma_table_info('t')"),
        (
            "ClickHouse",
            ctx(DialectId::ClickHouse, None),
            "SELECT (SELECT count() FROM url('http://x/', CSV, 'a String'))",
        ),
        (
            "ClickHouse",
            ctx(DialectId::ClickHouse, None),
            "SELECT * FROM file('/etc/passwd', 'LineAsString')",
        ),
        (
            "Cockroach",
            ctx(
                DialectId::PgWire(sql_dialect::PgWireFlavor::Cockroach),
                None,
            ),
            "SELECT f_write()",
        ),
    ];
    for (d, c, sql) in cases {
        match run(c, sql, ExplainMode::Plan) {
            Ok(cmd) => eprintln!("PLAN BUILT  {d:10} {:?}", shown(&cmd)),
            Err(e) => eprintln!("plan refused {d:10} {sql:?}: {}", short(&e)),
        }
    }
}

fn short(e: &ExplainRefusal) -> String {
    match e {
        ExplainRefusal::Denied(r) => {
            format!("Denied{:?}", r.iter().map(|r| r.code).collect::<Vec<_>>())
        }
        other => format!("{other:?}"),
    }
}

/// R-M5-39 probe: the plain EXPLAIN of DML. At the reviewed tip every one was refused; after
/// the ruling a bounded INSERT/REPLACE whose only reason is `WriteData` is built (enveloped),
/// and the rest stay refused.
#[test]
fn review_plain_explain_of_dml_under_r_m5_39() {
    for (d, c, sql, built) in [
        ("PG", pg(), "INSERT INTO t VALUES (1)", true),
        ("PG", pg(), "UPDATE t SET a = f_write()", false),
        (
            "PG",
            pg(),
            "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE",
            false,
        ),
        ("MySQL", my(), "REPLACE INTO t VALUES (1)", true),
        ("SQLite", lite(), "DELETE FROM t", false),
    ] {
        let got = run(&c, sql, ExplainMode::Plan);
        eprintln!(
            "{d:8} {sql:?}: {:?}",
            got.as_ref().map(shown).map_err(short)
        );
        assert_eq!(got.is_ok(), built, "{d} {sql}");
        if let Ok(cmd) = got {
            assert!(cmd.enveloped(), "{d} {sql}: {}", shown(&cmd));
        }
    }
}

/// SQLite: does EXPLAIN QUERY PLAN of a flag PRAGMA change the connection at prepare time?
/// (Engine fact for R-M5-39 / the SQLite policy; independent of Hacivat's classifier.)
#[test]
fn review_sqlite_eqp_pragma_runs_at_prepare() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let fk = |db: &rusqlite::Connection| -> i64 {
        db.query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap()
    };
    eprintln!("foreign_keys before: {}", fk(&db));
    {
        let mut s = db
            .prepare("EXPLAIN QUERY PLAN PRAGMA foreign_keys = OFF")
            .unwrap();
        let _ = s.query([]).unwrap().next();
    }
    eprintln!(
        "foreign_keys after EQP PRAGMA foreign_keys=OFF: {}",
        fk(&db)
    );
    {
        let mut s = db
            .prepare("EXPLAIN QUERY PLAN ATTACH ':memory:' AS x")
            .unwrap();
        let _ = s.query([]).unwrap().next();
    }
    let n: i64 = db
        .query_row(
            "SELECT count(*) FROM pragma_database_list WHERE name = 'x'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    eprintln!("attached after EQP ATTACH: {n}");
    let rt = |db: &rusqlite::Connection| -> i64 {
        db.query_row("PRAGMA recursive_triggers", [], |r| r.get(0))
            .unwrap()
    };
    eprintln!("recursive_triggers before: {}", rt(&db));
    {
        let mut s = db
            .prepare("EXPLAIN QUERY PLAN PRAGMA recursive_triggers = ON")
            .unwrap();
        let _ = s.query([]).unwrap().next();
    }
    eprintln!("recursive_triggers after EQP: {}", rt(&db));
}

// ---------------------------------------------------------------------------------------------
// Reader DoS probes

/// MySQL v1 `group()`: every container in an array element gets a copy of the element's
/// scalar notes. K containers × an S-byte note = K·S bytes from K·~20 + S bytes of input.
#[test]
fn review_mysql_group_notes_amplification() {
    let s = 64 * 1024; // 64 KiB note
    let k = 2_000; // containers in one element
    let note = "x".repeat(s);
    let mut item = format!(r#"{{"note": "{note}""#);
    for i in 0..k {
        item.push_str(&format!(r#", "c{i}": {{"table": {{}}}}"#));
    }
    item.push('}');
    let raw = format!(r#"{{"query_block": {{"nested_loop": [{item}]}}}}"#);
    let started = std::time::Instant::now();
    let t = normalize_mysql(&raw, MySqlFormat::Json).unwrap();
    let copied: usize = t
        .nodes()
        .iter()
        .flat_map(|n| n.extras().iter())
        .map(|(_, v)| v.len())
        .sum();
    eprintln!(
        "input {} bytes -> {} nodes, {} bytes of detail text ({}x) in {:?}",
        raw.len(),
        t.len(),
        copied,
        copied / raw.len(),
        started.elapsed()
    );
    assert!(
        copied <= 4 * raw.len(),
        "detail text amplified {}x",
        copied / raw.len()
    );
}

/// MySQL v1 `is_container` is re-walked at every level: a chain of D nested non-standard
/// objects, each with a bulky array before the next level, costs O(D·N).
#[test]
fn review_mysql_is_container_rescans() {
    for (depth, per) in [(100usize, 2_000usize), (400, 2_000)] {
        let zeros = vec!["0"; per].join(",");
        let mut doc = String::from(r#"{"table": {"table_name": "t"}}"#);
        for i in 0..depth {
            doc = format!(r#"{{"bulk": [{zeros}], "w{i}": {doc}}}"#);
        }
        let raw = format!(r#"{{"query_block": {doc}}}"#);
        let started = std::time::Instant::now();
        let r = normalize_mysql(&raw, MySqlFormat::Json);
        eprintln!(
            "depth {depth}, {} KiB: {:?} in {:?}",
            raw.len() / 1024,
            r.as_ref().map(|t| t.len()),
            started.elapsed()
        );
    }
}

/// MySQL v1 recursion depth on a small thread stack.
#[test]
fn review_mysql_v1_recursion_on_a_512k_stack() {
    let mut doc = String::from(r#"{"table": {"table_name": "t"}}"#);
    for _ in 0..500 {
        doc = format!(r#"{{"w": {doc}}}"#);
    }
    let raw = format!(r#"{{"query_block": {doc}}}"#);
    let h = std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(move || normalize_mysql(&raw, MySqlFormat::Json).map(|t| t.len()))
        .unwrap();
    eprintln!(
        "mysql v1 depth 500 on 512 KiB stack: {:?}",
        h.join().map_err(|_| "panicked")
    );
}

/// JSON value amplification: memory of the parsed document vs the input (50 MiB cap).
#[test]
fn review_json_value_amplification_timing() {
    let n = 4_000_000; // ~8 MB of "0,"
    let raw = format!(
        r#"[{{"Plan": {{"Node Type": "Result", "Junk": [{}]}}}}]"#,
        vec!["0"; n].join(",")
    );
    let started = std::time::Instant::now();
    let r = normalize_pg_json(&raw);
    eprintln!(
        "pg json {} MiB of zeros: {:?} in {:?}",
        raw.len() >> 20,
        r.as_ref()
            .map(|t| t.node(t.root()).extra("Junk").map(str::len)),
        started.elapsed()
    );
}

/// Timing math with extreme values: no NaN/inf leaks into self times.
#[test]
fn review_timing_extremes() {
    let raw = r#"[{"Plan": {"Node Type": "Nested Loop", "Actual Loops": 1, "Actual Total Time": 1.0,
        "Plans": [
          {"Node Type": "A", "Actual Loops": 1e300, "Actual Total Time": 1e300},
          {"Node Type": "B", "Actual Loops": 1, "Actual Total Time": -5.0}
        ]}}]"#;
    let t = normalize_pg_json(raw).unwrap();
    let times = t.timings().unwrap();
    for (i, x) in times.iter().enumerate() {
        eprintln!("node {i}: {x:?}");
    }
}

/// The MySQL tree reader on hostile lines: never panics.
#[test]
fn review_mysql_tree_hostile_lines() {
    for raw in [
        "-> )",
        "-> ()",
        "-> x (",
        "-> ))))))(((((",
        "-> a (cost=1..2..3 rows=-1) (actual time=NaN..inf rows=1e999 loops=-1)",
        "-> a (cost=) (actual ) (never executed)",
        "-> é (cost=1) (actual time=1..2 rows=1 loops=18446744073709551615)",
        "\u{feff}-> x",
        "x\n-> y",
        "   \n\n-> y\n  -> z\n -> w\n-> v",
    ] {
        let r = std::panic::catch_unwind(|| normalize_mysql(raw, MySqlFormat::Tree));
        assert!(r.is_ok(), "panic on {raw:?}");
        if let Ok(Ok(t)) = r {
            let _ = t.timings();
            let _ = t.depth_first();
        }
    }
    // Deep `(` nesting in one line: linear?
    let line = format!("-> x {}{}", "(".repeat(200_000), ")".repeat(200_000));
    let started = std::time::Instant::now();
    let _ = normalize_mysql(&line, MySqlFormat::Tree);
    eprintln!("200k paren line: {:?}", started.elapsed());
    // Many groups at the end of a line.
    let line = format!("-> x{}", " (cost=1 rows=1)".repeat(200_000));
    let started = std::time::Instant::now();
    let _ = normalize_mysql(&line, MySqlFormat::Tree);
    eprintln!("200k trailing groups: {:?}", started.elapsed());
}

/// Quick random fuzz of both JSON readers: no panic on mutated fixtures.
#[test]
fn review_json_mutation_fuzz_never_panics() {
    let seeds = [
        r#"[{"Plan": {"Node Type": "Hash Join", "Plans": [{"Node Type": "Seq Scan", "Relation Name": "a", "Actual Loops": 2, "Actual Total Time": 0.5}], "Total Cost": 1.5}, "Planning Time": 0.1}]"#,
        r#"{"query_block": {"select_id": 1, "cost_info": {"query_cost": "1.2"}, "nested_loop": [{"table": {"table_name": "t", "access_type": "ALL", "rows_examined_per_scan": 3}}], "attached_subqueries": [{"dependent": false, "query_block": {"table": {"table_name": "u"}}}]}}"#,
        r#"{"operation": "Nested loop", "inputs": [{"operation": "Table scan", "table_name": "t", "actual_loops": 1, "actual_last_row_ms": 0.5}]}"#,
    ];
    let alphabet: &[u8] = b"{}[]\",:\\u0123456789.eE+-tfnlrsa \xc3\xa9\x01";
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rnd = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for seed in seeds {
        for _ in 0..20_000 {
            let mut b = seed.as_bytes().to_vec();
            for _ in 0..(rnd() % 6 + 1) {
                let at = (rnd() as usize) % (b.len() + 1);
                match rnd() % 3 {
                    0 if at < b.len() => {
                        b.remove(at);
                    }
                    1 => b.insert(at, alphabet[(rnd() as usize) % alphabet.len()]),
                    _ if at < b.len() => b[at] = alphabet[(rnd() as usize) % alphabet.len()],
                    _ => {}
                }
            }
            let s = String::from_utf8_lossy(&b).into_owned();
            let r = std::panic::catch_unwind(|| {
                let a = normalize_pg_json(&s).map(|t| (t.timings(), t.depth_first().len()));
                let b = normalize_mysql(&s, MySqlFormat::Json)
                    .map(|t| (t.timings(), t.depth_first().len()));
                (a.is_ok(), b.is_ok())
            });
            assert!(r.is_ok(), "panic on {s:?}");
        }
    }
}

/// Inner statements that are reads by their text but run user code Hacivat cannot see.
#[test]
fn review_analyze_reads_that_run_invisible_user_code() {
    for (d, c, sql) in [
        ("PG", pg(), "SELECT 1 +++ 2"),
        ("PG", pg(), "SELECT 1 OPERATOR(public.+) 2"),
        ("PG", pg(), "SELECT a @@@ b FROM t"),
        ("PG", pg(), "SELECT '1'::mytype"),
        ("PG", pg(), "SELECT CAST(1 AS mytype)"),
        ("PG", pg(), "SELECT * FROM v_calls_f_write"),
        ("PG", pg(), "SELECT a = b FROM t_with_user_types"),
        ("PG", pg(), "SELECT myagg(a) FROM t"),
        ("PG", pg(), "TABLE v_calls_f_write"),
        ("MySQL", my(), "SELECT * FROM v_calls_f_write"),
        ("MySQL", my(), "SELECT 1 /* /* */ ; DELETE FROM t; -- */"),
        ("MySQL", my(), "SELECT 1 /*! /* */ ; DELETE FROM t; -- */"),
        ("PG", pg(), "SELECT 1 /* /* */ ; DELETE FROM t; -- */"),
    ] {
        match run(&c, sql, ExplainMode::Analyze) {
            Ok(cmd) => {
                // C1: whatever user code the read reaches, it runs inside the rolled-back
                // read-only envelope.
                assert!(cmd.enveloped(), "{d}: {}", shown(&cmd));
                eprintln!("ANALYZE BUILT {d:6} {:?}", shown(&cmd))
            }
            Err(e) => eprintln!("refused       {d:6} {sql:?}: {}", short(&e)),
        }
    }
}

/// Stack use of the recursive paths, on a thread of `HV_STACK_KIB` (one probe per process:
/// an overflow aborts). `HV_PROBE` = `mysql` | `json`.
#[test]
fn review_stack_probe() {
    let Ok(kib) = std::env::var("HV_STACK_KIB") else {
        return;
    };
    let kib: usize = kib.parse().unwrap();
    let probe = std::env::var("HV_PROBE").unwrap();
    let raw = if probe == "mysql" {
        // 510 JSON levels: query_block + 509 wrappers + table.
        let mut doc = String::from(r#"{"table": {"table_name": "t"}}"#);
        for _ in 0..508 {
            doc = format!(r#"{{"w": {doc}}}"#);
        }
        format!(r#"{{"query_block": {doc}}}"#)
    } else {
        format!("[{}{}]", "{\"a\":[".repeat(255), "]}".repeat(255))
    };
    let h = std::thread::Builder::new()
        .stack_size(kib * 1024)
        .spawn(move || {
            if probe == "mysql" {
                normalize_mysql(&raw, MySqlFormat::Json).map(|t| t.len())
            } else {
                normalize_pg_json(&raw).map(|t| t.len())
            }
        })
        .unwrap();
    eprintln!("{kib} KiB: {:?}", h.join().map_err(|_| "panicked"));
}

#[test]
fn review_lexer_boundary_bytes() {
    for (d, c, sql) in [
        ("PG", pg(), "SELECT 1 -- x\r; DELETE FROM t"),
        ("PG", pg(), "SELECT 1 -- x\u{2028}; DELETE FROM t"),
        ("PG", pg(), "SELECT 1 -- x\u{85}; DELETE FROM t"),
        ("PG", pg(), "SELECT 1 -- x\x0b; DELETE FROM t"),
        ("PG", pg(), "SELECT 1 -- x\x0c; DELETE FROM t"),
        ("PG", pg(), "SELECT 1\u{0}; DELETE FROM t"),
        ("PG", pg(), "\u{feff}SELECT 1"),
        ("PG", pg(), "SELECT E'\\''; DELETE FROM t; --'"),
        ("PG", pg(), "SELECT U&'\\0027'; DELETE FROM t; --'"),
        ("MySQL", my(), "SELECT 1 --\u{a0}1; DELETE FROM t"),
        ("MySQL", my(), "SELECT 1 --\x0b1; DELETE FROM t"),
        ("MySQL", my(), "SELECT 1 # x\r; DELETE FROM t"),
        ("MySQL", my(), "SELECT 1 -- x\r; DELETE FROM t"),
        ("MySQL", my(), "SELECT 1 /*!80000 -- */ ; DELETE FROM t"),
        ("MySQL", my(), "SELECT 1 /*!80000 # */ ; DELETE FROM t"),
        (
            "MySQL",
            my(),
            "SELECT 1 /*!80000 '*/ ; DELETE FROM t; -- ' */",
        ),
        ("MySQL", my(), "SELECT _binary'\\'; DELETE FROM t; -- '"),
        ("MySQL", my(), "SELECT N'a\\'; DELETE FROM t; -- '"),
        ("MySQL", my(), "SELECT 1\u{0}; DELETE FROM t"),
        ("SQLite", lite(), "SELECT 1 -- x\r; DELETE FROM t"),
        ("SQLite", lite(), "SELECT [a;]; DELETE FROM t"),
        ("SQLite", lite(), "SELECT `a\\`; DELETE FROM t; -- `"),
    ] {
        for mode in [ExplainMode::Plan, ExplainMode::Analyze] {
            match run(&c, sql, mode) {
                Ok(cmd) => eprintln!("BUILT   {d:6} {mode:?} {:?}", shown(&cmd)),
                Err(e) => eprintln!("refused {d:6} {mode:?} {sql:?}: {}", short(&e)),
            }
        }
    }
    let ai = explain_command(
        "SELECT 1",
        ExplainMode::Analyze,
        &my(),
        &ExplainOptions::new(Actor::AiAgent, OpenTx::None),
    );
    assert_eq!(
        ai.as_ref().err(),
        Some(&ExplainRefusal::AgentAnalyzeNotPermitted)
    );
    eprintln!(
        "AI agent ANALYZE SELECT 1: {:?}",
        ai.map(|c| shown(&c).to_string()).map_err(|e| short(&e))
    );
}
