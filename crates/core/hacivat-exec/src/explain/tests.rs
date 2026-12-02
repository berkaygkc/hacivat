//! Task 47a: the plan model, the three normalizers, the raw fallback and the checked `EXPLAIN`
//! command (`alg/20` HV-EXEC-13 test cases). Every fixture is written by us.

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_safety::{ClassifyCtx, Expect, GateClass};

use super::*;

const PG_HASH_JOIN: &str = include_str!("fixtures/pg_hash_join_analyze.json");
const PG_NESTED_LOOP: &str = include_str!("fixtures/pg_nested_loop_inconsistent.json");
const PG_PLAN_ONLY: &str = include_str!("fixtures/pg_plan_only.json");
const PG_NEVER: &str = include_str!("fixtures/pg_never_executed.json");
const PG_GATHER: &str = include_str!("fixtures/pg_gather.json");
const MYSQL_V1: &str = include_str!("fixtures/mysql_v1.json");
const MYSQL_V2: &str = include_str!("fixtures/mysql_v2.json");
const MYSQL_TREE: &str = include_str!("fixtures/mysql_analyze_tree.txt");

fn ops(t: &PlanTree) -> Vec<&str> {
    t.nodes.iter().map(|n| &*n.op).collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn rel(n: &PlanNode) -> Option<&str> {
    n.relation.as_ref().map(|r| &*r.name)
}

// ---------------------------------------------------------------------------------------------
// PostgreSQL JSON

#[test]
fn pg_hash_join_over_two_seq_scans_reads_every_node_and_self_times_add_up_to_the_root() {
    let t = normalize_pg_json(PG_HASH_JOIN).unwrap();
    assert_eq!(ops(&t), ["Hash Join", "Seq Scan", "Hash", "Seq Scan"]);
    assert_eq!(t.root, NodeId(0));
    assert_eq!(t.node(t.root).children, [NodeId(1), NodeId(2)]);
    assert_eq!(t.node(NodeId(2)).children, [NodeId(3)]);
    assert_eq!(t.dialect, DialectId::Postgres);
    assert_eq!(t.format, PlanFormat::PgJson);
    assert_eq!(
        &*t.raw, PG_HASH_JOIN,
        "the raw view is the server's text, verbatim"
    );

    let orders = t.node(NodeId(1));
    assert_eq!(
        orders.relation,
        Some(ObjectName {
            schema: Some("public".into()),
            name: "orders".into(),
            alias: Some("a".into()),
        })
    );
    let root = t.node(t.root);
    assert_eq!(root.est_rows, Some(3.0));
    assert_eq!(
        root.est_cost,
        Some(Cost {
            startup: Some(1.07),
            total: Some(2.15)
        })
    );
    assert_eq!(
        root.actual,
        Some(Actual {
            startup_ms: Some(0.05),
            total_ms: Some(0.09),
            rows: Some(3.0),
            loops: 1
        })
    );
    assert_eq!(root.extra("Hash Cond"), Some("(a.id = b.a_id)"));
    assert_eq!(root.extra("Output"), Some("a.id, b.v"));
    assert_eq!(root.extra("Join Type"), Some("Inner"));
    assert_eq!(
        root.extra("Node Type"),
        None,
        "read into the model, not repeated"
    );
    assert_eq!(root.extra("Plans"), None);
    assert_eq!(t.summary("Execution Time"), Some("0.130"));
    assert_eq!(t.summary("Planning Time"), Some("0.210"));

    let times = t.timings().unwrap();
    let sum: f64 = times.iter().map(|x| x.self_ms).sum();
    assert!(
        close(sum, times[0].total_ms),
        "{sum} vs {}",
        times[0].total_ms
    );
    assert!(close(times[0].total_ms, 0.09));
    assert!(close(times[0].self_ms, 0.04));
    assert!(times.iter().all(|x| !x.inconsistent));
}

#[test]
fn pg_nested_loop_with_a_thousand_inner_loops_clamps_the_parent_and_flags_it() {
    let t = normalize_pg_json(PG_NESTED_LOOP).unwrap();
    let inner = t.node(NodeId(2));
    assert_eq!(&*inner.op, "Index Scan");
    assert_eq!(inner.index.as_deref(), Some("small_pkey"));
    assert_eq!(inner.extra("Index Cond"), Some("(s.id = big.small_id)"));
    let times = t.timings().unwrap();
    // Per-loop times: 0.01 ms × 1,000 loops.
    assert!(close(times[2].total_ms, 10.0), "{}", times[2].total_ms);
    assert!(times[2].total_ms > times[0].total_ms);
    assert_eq!(times[0].self_ms, 0.0, "clamped at 0");
    assert!(times[0].inconsistent, "timing inconsistency flagged");
    assert!(!times[1].inconsistent && !times[2].inconsistent);
}

#[test]
fn pg_plan_without_analyze_has_estimates_details_and_settings_but_no_timings() {
    let t = normalize_pg_json(PG_PLAN_ONLY).unwrap();
    assert_eq!(ops(&t), ["Sort", "Seq Scan"]);
    assert!(
        t.nodes
            .iter()
            .all(|n| n.actual.is_none() && !n.never_executed)
    );
    assert_eq!(t.timings(), None);
    assert_eq!(t.node(t.root).extra("Sort Key"), Some("t.name, t.id DESC"));
    assert_eq!(
        t.node(NodeId(1)).extra("Filter"),
        Some("(t.name <> 'x\"y')")
    );
    // Alias equal to the name is not repeated.
    assert_eq!(t.node(NodeId(1)).relation.as_ref().unwrap().alias, None);
    assert_eq!(
        t.summary("Settings"),
        Some(r#"{"search_path":"\"$user\", public"}"#)
    );
    assert!(!t.estimate_off(t.root), "no actual rows: no flag");
}

#[test]
fn pg_never_executed_node_has_no_actuals_and_counts_zero_time() {
    let t = normalize_pg_json(PG_NEVER).unwrap();
    let p2 = t.node(NodeId(2));
    assert_eq!(rel(p2), Some("p2"));
    assert!(p2.never_executed);
    assert_eq!(p2.actual, None);
    assert!(!t.node(NodeId(1)).never_executed);
    let times = t.timings().unwrap();
    assert_eq!(times[2].total_ms, 0.0);
    assert!(close(times[0].self_ms, 0.015 - 0.008));
}

#[test]
fn pg_gather_combines_its_workers_in_parallel_and_flags_a_bad_estimate() {
    let t = normalize_pg_json(PG_GATHER).unwrap();
    assert_eq!(t.combine_kind(t.root), CombineKind::Parallel);
    assert_eq!(t.combine_kind(NodeId(1)), CombineKind::Sequential);
    let times = t.timings().unwrap();
    // max(40, 25), not 65: self 2 ms, consistent.
    assert!(close(times[0].self_ms, 2.0), "{}", times[0].self_ms);
    assert!(!times[0].inconsistent);
    assert_eq!(t.node(t.root).extra("Workers Launched"), Some("2"));
    assert!(t.estimate_off(NodeId(2)), "10 estimated, 33,333 returned");
    assert!(
        !t.estimate_off(NodeId(1)),
        "41,667 estimated, 33,333 returned"
    );
}

#[test]
fn pg_output_with_more_than_one_plan_shows_the_first_and_warns() {
    let one = r#"{"Plan": {"Node Type": "Result", "Total Cost": 0.01}}"#;
    let t = normalize_pg_json(&format!("[{one}, {one}, {one}]")).unwrap();
    assert_eq!(ops(&t), ["Result"]);
    assert_eq!(t.warnings, [PlanWarning::ExtraPlans(2)]);
    // A bare object (no array) is read too.
    assert_eq!(ops(&normalize_pg_json(one).unwrap()), ["Result"]);
}

#[test]
fn pg_output_that_is_not_a_plan_is_an_error_never_a_panic() {
    let cases: &[(&str, PlanError)] = &[
        ("", PlanError::Empty),
        ("   \n", PlanError::Empty),
        ("[]", PlanError::NotAPlan),
        ("42", PlanError::NotAPlan),
        (r#"[{"x": 1}]"#, PlanError::NotAPlan),
        (r#"[{"Plan": {"Total Cost": 1}}]"#, PlanError::NotAPlan),
        (r#"[{"Plan": {"Node Type": 7}}]"#, PlanError::NotAPlan),
        (
            r#"[{"Plan": {"Node Type": "Result", "Plans": {"Node Type": "X"}}}]"#,
            PlanError::NotAPlan,
        ),
        (
            r#"[{"Plan": {"Node Type": "Result", "Plans": [1]}}]"#,
            PlanError::NotAPlan,
        ),
        (
            "QUERY PLAN\n Seq Scan on t",
            PlanError::Malformed { offset: 0 },
        ),
    ];
    for (raw, want) in cases {
        assert_eq!(normalize_pg_json(raw).as_ref().err(), Some(want), "{raw:?}");
    }
}

#[test]
fn pg_hostile_numbers_are_unknown_and_negative_loops_never_ran() {
    let raw = r#"[{"Plan": {"Node Type": "Result", "Plan Rows": 1e999, "Total Cost": "x",
        "Actual Loops": -3, "Actual Total Time": 1.0}}]"#;
    let t = normalize_pg_json(raw).unwrap();
    let n = t.node(t.root);
    assert_eq!(n.est_rows, None, "infinite is not a number of rows");
    assert_eq!(n.est_cost, None);
    assert!(n.never_executed);
    assert_eq!(n.actual, None);
}

#[test]
fn pg_plan_nested_past_the_reader_s_depth_is_shown_raw() {
    let mut raw = String::from(r#"{"Node Type": "Leaf"}"#);
    for _ in 0..400 {
        raw = format!(r#"{{"Node Type": "Materialize", "Plans": [{raw}]}}"#);
    }
    let raw = format!(r#"[{{"Plan": {raw}}}]"#);
    assert_eq!(normalize_pg_json(&raw), Err(PlanError::TooDeep));
    let plan = normalize_rows(
        PlanFormat::PgJson,
        DialectId::Postgres,
        &["QUERY PLAN".into()],
        &[vec![Some(raw.clone())]],
    );
    assert_eq!(
        plan,
        Plan::Raw(RawPlan {
            text: raw.as_str().into(),
            dialect: DialectId::Postgres,
            why: RawWhy::Failed(PlanError::TooDeep),
        })
    );
    // A deep plan within the limit is read, iteratively.
    let mut ok = String::from(r#"{"Node Type": "Leaf"}"#);
    for _ in 0..200 {
        ok = format!(r#"{{"Node Type": "Materialize", "Plans": [{ok}]}}"#);
    }
    let t = normalize_pg_json(&format!("[{{\"Plan\": {ok}}}]")).unwrap();
    assert_eq!(t.len(), 201);
    assert_eq!(t.depth_first().last(), Some(&(NodeId(200), 200)));
}

#[test]
fn output_over_the_size_limit_is_shown_raw() {
    let big = " ".repeat(MAX_PLAN_BYTES) + "[]";
    assert_eq!(
        normalize_pg_json(&big),
        Err(PlanError::TooLarge { bytes: big.len() })
    );
    assert_eq!(
        normalize_mysql(&big, MySqlFormat::Tree),
        Err(PlanError::TooLarge { bytes: big.len() })
    );
}

#[test]
fn a_thousand_node_plan_is_read_in_order() {
    let kid = r#"{"Node Type": "Seq Scan", "Relation Name": "p", "Total Cost": 1.0}"#;
    let kids = vec![kid; 999].join(",");
    let raw = format!(r#"[{{"Plan": {{"Node Type": "Append", "Plans": [{kids}]}}}}]"#);
    let started = std::time::Instant::now();
    let t = normalize_pg_json(&raw).unwrap();
    let took = started.elapsed();
    assert_eq!(t.len(), 1000);
    assert_eq!(t.node(t.root).children.len(), 999);
    assert_eq!(t.node(t.root).children[998], NodeId(999));
    // `alg/20` budget: ≤ 20 ms for 1,000 nodes, measured in a release build.
    if std::env::var_os("HACIVAT_PERF").is_some() && !cfg!(debug_assertions) {
        assert!(took.as_millis() <= 20, "{took:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// MySQL

#[test]
fn mysql_json_v1_turns_blocks_wrappers_loops_and_subqueries_into_nodes() {
    let t = normalize_mysql(MYSQL_V1, MySqlFormat::Json).unwrap();
    assert_eq!(
        ops(&t),
        [
            "query_block",
            "ordering_operation",
            "nested_loop",
            "ALL",
            "ref",
            "attached_subqueries",
            "query_block",
            "index",
        ]
    );
    let depths: Vec<usize> = t.depth_first().iter().map(|(_, d)| *d).collect();
    assert_eq!(depths, [0, 1, 2, 3, 3, 1, 2, 3]);
    assert_eq!(t.format, PlanFormat::MySqlJson);
    assert!(!t.times_per_loop);
    assert_eq!(t.summary("query_cost"), Some("4.95"));

    let root = t.node(t.root);
    assert_eq!(root.est_cost.and_then(|c| c.total), Some(4.95));
    assert_eq!(root.extra("select_id"), Some("1"));
    let sort = t.node(NodeId(1));
    assert_eq!(sort.extra("using_filesort"), Some("true"));
    assert_eq!(sort.extra("sort_cost"), Some("9.00"));

    let t1 = t.node(NodeId(3));
    assert_eq!(rel(t1), Some("t1"));
    assert_eq!(t1.index, None);
    assert_eq!(t1.est_rows, Some(3.0));
    assert_eq!(t1.est_cost.and_then(|c| c.total), Some(0.55));
    assert_eq!(
        t1.extra("attached_condition"),
        Some("(`db`.`t1`.`a` is not null)")
    );
    assert_eq!(t1.extra("possible_keys"), Some("PRIMARY"));
    assert_eq!(
        t1.extra("read_cost"),
        Some("0.25"),
        "cost_info is flattened"
    );
    assert_eq!(t1.extra("table_name"), None);

    let t2 = t.node(NodeId(4));
    assert_eq!((rel(t2), t2.index.as_deref()), (Some("t2"), Some("idx_a")));
    assert_eq!(t2.est_rows, Some(9.0), "rows produced per join");

    let sub = t.node(NodeId(6));
    assert_eq!(sub.extra("dependent"), Some("false"));
    assert_eq!(sub.extra("cacheable"), Some("true"));
    assert_eq!(t.timings(), None);
}

#[test]
fn mysql_json_v2_reads_operations_and_inputs() {
    let t = normalize_mysql(MYSQL_V2, MySqlFormat::Json).unwrap();
    assert_eq!(
        ops(&t),
        [
            "Nested loop inner join",
            "Table scan on t1",
            "Index lookup on t2 using idx_a (a = t1.a)",
        ]
    );
    let root = t.node(t.root);
    assert_eq!(
        root.est_cost,
        Some(Cost {
            startup: Some(0.55),
            total: Some(4.95)
        })
    );
    assert_eq!(root.extra("join_algorithm"), Some("nested_loop"));
    assert_eq!(root.extra("inputs"), None, "inputs are children");
    let t2 = t.node(NodeId(2));
    assert_eq!(t2.relation.as_ref().unwrap().schema.as_deref(), Some("db"));
    assert_eq!(t2.index.as_deref(), Some("idx_a"));
    assert_eq!(t2.extra("key_columns"), Some("a"));
    assert!(t.summary("query").unwrap().starts_with("/* select#1 */"));
}

#[test]
fn mariadb_json_wrappers_that_hold_tables_deeper_down_are_nodes_too() {
    let raw = r#"{"query_block": {"select_id": 1, "filesort": {"sort_key": "t.b",
        "temporary_table": {"nested_loop": [
            {"table": {"table_name": "t", "access_type": "ALL", "rows": 3}},
            {"block-nl-join": {"table": {"table_name": "u", "access_type": "ALL", "rows": 3},
                "buffer_type": "flat", "join_type": "BNL"}}]}}}}"#;
    let t = normalize_mysql(raw, MySqlFormat::Json).unwrap();
    assert_eq!(
        ops(&t),
        [
            "query_block",
            "filesort",
            "temporary_table",
            "nested_loop",
            "ALL",
            "block-nl-join",
            "ALL"
        ]
    );
    assert_eq!(t.node(NodeId(1)).extra("sort_key"), Some("t.b"));
    assert_eq!(t.node(NodeId(5)).extra("join_type"), Some("BNL"));
    assert_eq!(rel(t.node(NodeId(6))), Some("u"));
    assert_eq!(t.node(NodeId(6)).est_rows, Some(3.0), "MariaDB's `rows`");
}

#[test]
fn mysql_json_that_is_neither_version_is_not_a_plan() {
    for raw in [
        r#"{"x": 1}"#,
        "[]",
        r#"{"query_block": 3}"#,
        r#"{"operation": 3}"#,
    ] {
        assert_eq!(
            normalize_mysql(raw, MySqlFormat::Json),
            Err(PlanError::NotAPlan),
            "{raw}"
        );
    }
}

#[test]
fn mysql_analyze_tree_reads_estimates_actuals_objects_and_never_executed() {
    let t = normalize_mysql(MYSQL_TREE, MySqlFormat::Tree).unwrap();
    assert_eq!(t.len(), 7);
    let depths: Vec<usize> = t.depth_first().iter().map(|(_, d)| *d).collect();
    assert_eq!(depths, [0, 1, 2, 3, 4, 3, 2]);
    assert_eq!(&*t.node(t.root).op, "Sort: t1.b");
    assert_eq!(t.node(t.root).est_cost, None);
    assert!(t.times_per_loop);

    let filter = t.node(NodeId(3));
    assert_eq!(
        &*filter.op, "Filter: (t1.a is not null)",
        "a condition stays in the label"
    );
    assert_eq!(filter.relation, None);
    assert_eq!(filter.est_rows, Some(3.0));

    let scan = t.node(NodeId(4));
    assert_eq!(&*scan.op, "Table scan on t1");
    assert_eq!(rel(scan), Some("t1"));
    assert_eq!(
        scan.est_cost,
        Some(Cost {
            startup: None,
            total: Some(0.55)
        })
    );

    let lookup = t.node(NodeId(5));
    assert_eq!(
        (rel(lookup), lookup.index.as_deref()),
        (Some("t2"), Some("idx_a"))
    );
    assert_eq!(
        lookup.actual,
        Some(Actual {
            startup_ms: Some(0.009),
            total_ms: Some(0.012),
            rows: Some(3.0),
            loops: 3
        })
    );

    let never = t.node(NodeId(6));
    assert!(never.never_executed);
    assert_eq!(never.actual, None);
    assert_eq!(never.est_rows, Some(1.0));
    assert_eq!(
        (rel(never), never.index.as_deref()),
        (Some("t4"), Some("PRIMARY"))
    );

    let times = t.timings().unwrap();
    assert!(close(times[5].total_ms, 0.036), "per loop × loops");
    assert_eq!(times[6].total_ms, 0.0);
}

#[test]
fn mysql_tree_text_keeps_lines_it_cannot_read_and_rejects_text_that_is_no_tree() {
    let raw = "-> Limit: 1 row(s)  (cost=0.35 rows=1)\n    an unexpected line\n    -> Rows fetched before execution  (cost=0..0 rows=1)\n";
    let t = normalize_mysql(raw, MySqlFormat::Tree).unwrap();
    assert_eq!(
        ops(&t),
        ["Limit: 1 row(s)", "Rows fetched before execution"]
    );
    assert_eq!(t.node(t.root).extra("detail"), Some("an unexpected line"));
    assert_eq!(t.warnings, [PlanWarning::UnreadLines(1)]);
    assert_eq!(
        t.node(NodeId(1)).est_cost,
        Some(Cost {
            startup: Some(0.0),
            total: Some(0.0)
        })
    );
    for bad in ["id\tselect_type\n1\tSIMPLE", "", "\n\n"] {
        assert!(normalize_mysql(bad, MySqlFormat::Tree).is_err(), "{bad:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// SQLite

#[test]
fn sqlite_eqp_rows_become_a_tree_with_tables_and_indexes() {
    // `alg/20`: (2,0,"SCAN t"), (3,2,"SEARCH u USING INDEX …") → a tree of 2 nodes.
    let rows = [
        EqpRow::new(2, 0, "SCAN t"),
        EqpRow::new(3, 2, "SEARCH u USING INDEX u_a (a=?)"),
    ];
    let t = normalize_sqlite_eqp(&rows).unwrap();
    assert_eq!(t.len(), 2);
    assert_eq!(ops(&t), ["SCAN", "SEARCH"]);
    assert_eq!(t.node(t.root).children, [NodeId(1)]);
    assert_eq!(rel(t.node(t.root)), Some("t"));
    let search = t.node(NodeId(1));
    assert_eq!(
        (rel(search), search.index.as_deref()),
        (Some("u"), Some("u_a"))
    );
    assert_eq!(
        search.extra("detail"),
        Some("SEARCH u USING INDEX u_a (a=?)")
    );
    assert_eq!(&*t.raw, "2|0|SCAN t\n3|2|SEARCH u USING INDEX u_a (a=?)\n");
    assert_eq!(t.timings(), None);
}

#[test]
fn sqlite_several_top_level_rows_get_a_query_plan_root_and_orphans_go_under_it() {
    let rows = [
        EqpRow::new(2, 0, "SCAN TABLE t AS x"),
        EqpRow::new(5, 0, "USE TEMP B-TREE FOR ORDER BY"),
        EqpRow::new(7, 99, "SEARCH TABLE u USING COVERING INDEX u_b (b=?)"),
        EqpRow::new(8, 8, "SCAN v"),
    ];
    let t = normalize_sqlite_eqp(&rows).unwrap();
    assert_eq!(&*t.node(t.root).op, EQP_ROOT);
    assert_eq!(
        ops(&t),
        [
            EQP_ROOT,
            "SCAN",
            "USE TEMP B-TREE FOR ORDER BY",
            "SEARCH",
            "SCAN"
        ]
    );
    assert_eq!(t.node(t.root).children.len(), 4);
    assert_eq!(t.warnings, [PlanWarning::OrphanRows(2)]);
    let x = t.node(NodeId(1)).relation.clone().unwrap();
    assert_eq!((&*x.name, x.alias.as_deref()), ("t", Some("x")));
    assert_eq!(t.node(NodeId(3)).index.as_deref(), Some("u_b"));
    assert_eq!(normalize_sqlite_eqp(&[]), Err(PlanError::Empty));
}

#[test]
fn too_many_nodes_is_an_error_not_an_unbounded_tree() {
    let rows: Vec<EqpRow> = (1..=MAX_PLAN_NODES as i64)
        .map(|i| EqpRow::new(i, 0, "SCAN t"))
        .collect();
    assert_eq!(normalize_sqlite_eqp(&rows), Err(PlanError::TooManyNodes));
}

#[test]
fn sqlite_rows_by_column_name_and_without_ids() {
    let cols: Vec<String> = ["id", "parent", "notused", "detail"]
        .map(String::from)
        .into();
    let rows = vec![
        vec![
            Some("2".into()),
            Some("0".into()),
            Some("0".into()),
            Some("SCAN t".into()),
        ],
        vec![
            Some("4".into()),
            Some("2".into()),
            Some("0".into()),
            Some("SCAN u".into()),
        ],
    ];
    let plan = normalize_rows(PlanFormat::SqliteEqp, DialectId::Sqlite, &cols, &rows);
    assert_eq!(plan.tree().unwrap().node(NodeId(0)).children, [NodeId(1)]);
    // SQLite before 3.24: no id/parent, every row on its own.
    let old: Vec<String> = ["selectid", "order", "from", "detail"]
        .map(String::from)
        .into();
    let plan = normalize_rows(PlanFormat::SqliteEqp, DialectId::Sqlite, &old, &rows);
    let t = plan.tree().unwrap();
    assert_eq!(ops(t), [EQP_ROOT, "SCAN", "SCAN"]);
}

// ---------------------------------------------------------------------------------------------
// The raw fallback

#[test]
fn a_dialect_without_a_normalizer_is_raw_only() {
    let rows = vec![
        vec![Some("Seq Scan on t".into()), None],
        vec![Some("  Filter: (a > 1)".into()), Some("x".into())],
    ];
    let plan = normalize_rows(
        PlanFormat::Raw,
        DialectId::Generic,
        &["QUERY PLAN".into(), "b".into()],
        &rows,
    );
    assert_eq!(
        plan,
        Plan::Raw(RawPlan {
            text: "Seq Scan on t\t\n  Filter: (a > 1)\tx".into(),
            dialect: DialectId::Generic,
            why: RawWhy::NoNormalizer,
        })
    );
    assert_eq!(plan.tree(), None);
}

#[test]
fn output_a_normalizer_cannot_read_is_kept_verbatim() {
    let text = "{\"query_block\": [not json";
    let plan = normalize_rows(
        PlanFormat::MySqlJson,
        DialectId::MySql,
        &["EXPLAIN".into()],
        &[vec![Some(text.into())]],
    );
    assert_eq!(plan.raw(), text);
    assert!(matches!(
        plan,
        Plan::Raw(RawPlan {
            why: RawWhy::Failed(PlanError::Malformed { .. }),
            ..
        })
    ));
    let none = normalize_rows(PlanFormat::PgJson, DialectId::Postgres, &[], &[]);
    assert_eq!(
        none,
        Plan::Raw(RawPlan {
            text: "".into(),
            dialect: DialectId::Postgres,
            why: RawWhy::Failed(PlanError::Empty),
        })
    );
}

#[test]
fn mariadb_json_is_read_with_the_mysql_reader_and_keeps_its_dialect() {
    let plan = normalize_rows(
        PlanFormat::MySqlJson,
        DialectId::MariaDb,
        &["EXPLAIN".into()],
        &[vec![Some(MYSQL_V1.into())]],
    );
    assert_eq!(plan.tree().unwrap().dialect, DialectId::MariaDb);
}

// ---------------------------------------------------------------------------------------------
// The command and its refusals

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

fn mysql() -> ClassifyCtx {
    ctx(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))
}

fn human() -> ExplainOptions {
    ExplainOptions::new(Actor::Human, OpenTx::None, 0)
}

fn cmd(sql: &str, mode: ExplainMode, c: &ClassifyCtx) -> Result<ExplainCommand, ExplainRefusal> {
    explain_command(sql, mode, c, &human())
}

/// The `EXPLAIN` text (crate-private: no public API answers it).
fn explain_text(c: &ExplainCommand) -> &str {
    &c.explain
}

/// Hacivat's rolled-back transaction (C1); its statements are the session's
/// (`tests/explain_send.rs` checks them over a fake driver). Read-only, except MySQL/MariaDB's
/// plain `EXPLAIN` of DML (R-M5-39a).
fn assert_enveloped(c: &ExplainCommand) {
    assert_eq!(c.shape(), EnvelopeShape::Transaction, "{c:?}");
    assert!(c.enveloped());
    let dml_on_mysql = c.mode() == ExplainMode::Plan
        && matches!(c.dialect(), DialectId::MySql | DialectId::MariaDb)
        && ["INSERT", "UPDATE", "DELETE", "REPLACE", "MERGE"]
            .iter()
            .any(|k| explain_text(c).contains(&format!("JSON {k} ")));
    let want = if dml_on_mysql {
        EnvelopeAccess::ReadWrite
    } else {
        EnvelopeAccess::ReadOnly
    };
    assert_eq!(c.access(), want, "{c:?}");
}

#[test]
fn the_command_per_dialect_is_the_matrix_s_and_its_text_is_prefix_plus_the_statement() {
    let sql = "SELECT a FROM t WHERE b = 1";
    let cases = [
        (
            pg(),
            ExplainMode::Plan,
            "EXPLAIN (FORMAT JSON, VERBOSE, SETTINGS)",
            PlanFormat::PgJson,
        ),
        (
            ctx(DialectId::Postgres, None),
            ExplainMode::Plan,
            "EXPLAIN (FORMAT JSON, VERBOSE)",
            PlanFormat::PgJson,
        ),
        (
            ctx(DialectId::Postgres, Some(ServerVersion::new(11, 22, 0))),
            ExplainMode::Plan,
            "EXPLAIN (FORMAT JSON, VERBOSE)",
            PlanFormat::PgJson,
        ),
        (
            pg(),
            ExplainMode::Analyze,
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON, VERBOSE)",
            PlanFormat::PgJson,
        ),
        (
            mysql(),
            ExplainMode::Plan,
            "EXPLAIN FORMAT=JSON",
            PlanFormat::MySqlJson,
        ),
        (
            mysql(),
            ExplainMode::Analyze,
            "EXPLAIN ANALYZE",
            PlanFormat::MySqlTree,
        ),
        (
            ctx(DialectId::MariaDb, None),
            ExplainMode::Plan,
            "EXPLAIN FORMAT=JSON",
            PlanFormat::MySqlJson,
        ),
        (
            ctx(DialectId::Sqlite, None),
            ExplainMode::Plan,
            "EXPLAIN QUERY PLAN",
            PlanFormat::SqliteEqp,
        ),
    ];
    for (c, mode, prefix, format) in cases {
        let got = cmd(sql, mode, &c).unwrap_or_else(|e| panic!("{prefix}: {e:?}"));
        assert_eq!(explain_text(&got), format!("{prefix} {sql}\n"));
        assert_enveloped(&got);
        assert_eq!(got.format(), format);
        assert_eq!(got.mode(), mode);
        assert_eq!(got.dialect(), c.dialect.id);
    }
}

#[test]
fn a_dialect_without_the_mode_is_refused() {
    let sql = "SELECT 1";
    for (c, mode) in [
        (ctx(DialectId::Sqlite, None), ExplainMode::Analyze),
        (ctx(DialectId::MariaDb, None), ExplainMode::Analyze),
        (ctx(DialectId::SqlServer, None), ExplainMode::Plan),
        (ctx(DialectId::Oracle, None), ExplainMode::Plan),
        (ctx(DialectId::Generic, None), ExplainMode::Plan),
        (
            ctx(DialectId::MySql, Some(ServerVersion::new(8, 0, 17))),
            ExplainMode::Analyze,
        ),
        (
            ctx(DialectId::MySql, Some(ServerVersion::new(5, 7, 44))),
            ExplainMode::Analyze,
        ),
        // Fix round 1: an unknown MySQL version gets no ANALYZE (fail closed).
        (ctx(DialectId::MySql, None), ExplainMode::Analyze),
        (
            ctx(
                DialectId::PgWire(sql_dialect::PgWireFlavor::Cockroach),
                None,
            ),
            ExplainMode::Analyze,
        ),
        (ctx(DialectId::ClickHouse, None), ExplainMode::Analyze),
    ] {
        assert_eq!(
            cmd(sql, mode, &c),
            Err(ExplainRefusal::Unsupported {
                dialect: c.dialect.id,
                mode
            }),
            "{:?}",
            c.dialect
        );
    }
}

/// `EXPLAIN ANALYZE` runs the statement: no write of any kind is ever built.
#[test]
fn analyze_of_anything_but_a_read_is_never_built() {
    let pg_writes = [
        "DELETE FROM t WHERE id = 1",
        "DELETE FROM t",
        "UPDATE t SET a = 1 WHERE id = 1",
        "INSERT INTO t VALUES (1)",
        "INSERT INTO t SELECT * FROM t",
        "MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN DELETE",
        "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
        "CREATE TABLE t2 AS SELECT 1",
        "SELECT 1 INTO t3",
        "SELECT * FROM t FOR UPDATE",
        "SELECT nextval('s')",
        "SELECT f_write()",
        "SELECT pg_terminate_backend(1)",
        "SELECT dblink_exec('dbname=x', 'DELETE FROM t')",
        "CALL p()",
        "EXECUTE stmt",
        "DECLARE c CURSOR FOR SELECT * FROM t FOR UPDATE",
        "CREATE MATERIALIZED VIEW mv AS SELECT 1",
    ];
    for sql in pg_writes {
        let got = cmd(sql, ExplainMode::Analyze, &pg());
        assert!(
            matches!(
                got,
                Err(ExplainRefusal::AnalyzeNotRead(_) | ExplainRefusal::Denied(_))
            ),
            "PG `{sql}`: {got:?}"
        );
    }
    let mysql_writes = [
        "DELETE FROM t WHERE id = 1",
        "UPDATE t SET a = 1",
        "UPDATE t1 JOIN t2 ON t1.id = t2.id SET t1.a = 1",
        "DELETE t1 FROM t1 JOIN t2 ON t1.id = t2.id",
        "INSERT INTO t VALUES (1)",
        "REPLACE INTO t VALUES (1)",
        "SELECT * FROM t FOR UPDATE",
        "SELECT * FROM t LOCK IN SHARE MODE",
        "SELECT a INTO @x FROM t",
        "SELECT GET_LOCK('x', 1)",
        "SELECT SLEEP(10)",
        "CALL p()",
    ];
    for sql in mysql_writes {
        let got = cmd(sql, ExplainMode::Analyze, &mysql());
        assert!(
            matches!(
                got,
                Err(ExplainRefusal::AnalyzeNotRead(_) | ExplainRefusal::Denied(_))
            ),
            "MySQL `{sql}`: {got:?}"
        );
    }
    // The classes are named.
    assert_eq!(
        cmd("DELETE FROM t WHERE id = 1", ExplainMode::Analyze, &pg()),
        Err(ExplainRefusal::AnalyzeNotRead(GateClass::Dml))
    );
    // A read is built.
    assert!(
        cmd(
            "SELECT * FROM t JOIN u USING (id)",
            ExplainMode::Analyze,
            &pg()
        )
        .is_ok()
    );
    assert!(cmd("SELECT * FROM t", ExplainMode::Analyze, &mysql()).is_ok());
}

fn sqlite_known() -> ClassifyCtx {
    ctx(DialectId::Sqlite, Some(ServerVersion::new(3, 45, 0)))
}

fn maria(minor: u16) -> ClassifyCtx {
    ctx(DialectId::MariaDb, Some(ServerVersion::new(10, minor, 0)))
}

/// R-M5-39: the plain `EXPLAIN` of a bounded DML statement is built when `WriteData` is the
/// only reason against it, on the named dialects with a known version, always in the envelope.
#[test]
fn a_plain_explain_of_dml_is_built_only_when_write_data_is_the_only_reason() {
    for (c, sql) in [
        (pg(), "DELETE FROM t WHERE id = 1"),
        (pg(), "INSERT INTO t VALUES (1)"),
        (pg(), "UPDATE t SET a = 1 WHERE id = 1"),
        (mysql(), "UPDATE t SET a = 1 WHERE id = 1"),
        (mysql(), "REPLACE INTO t VALUES (1)"),
        (mysql(), "INSERT INTO t VALUES (1)"),
        (maria(6), "DELETE FROM t WHERE id = 1"),
        (sqlite_known(), "DELETE FROM t WHERE id = 1"),
    ] {
        let got = cmd(sql, ExplainMode::Plan, &c)
            .unwrap_or_else(|e| panic!("{:?} `{sql}`: {e:?}", c.dialect.id));
        assert_enveloped(&got);
        assert!(explain_text(&got).ends_with(&format!("{sql}\n")));
        assert_eq!(got.mode(), ExplainMode::Plan);
    }
}

#[test]
fn a_plain_explain_of_dml_with_any_other_reason_or_outside_the_named_versions_is_refused() {
    let other_reasons = [
        (pg(), "UPDATE t SET a = f_write() WHERE id = 1"),
        (pg(), "INSERT INTO t VALUES (nextval('s'))"),
        (pg(), "DELETE FROM t"),
        (pg(), "UPDATE t SET a = 1"),
        (pg(), "DELETE FROM t WHERE 1 = 1"),
        (
            pg(),
            "WITH d AS (DELETE FROM t RETURNING *) INSERT INTO u SELECT * FROM d",
        ),
        (pg(), "INSERT INTO t SELECT pg_advisory_lock(1)"),
        (pg(), "DELETE FROM t WHERE id = (SELECT f_write())"),
        (pg(), "CREATE TABLE x AS SELECT 1"),
        (pg(), "SELECT 1 INTO x"),
        (pg(), "EXECUTE p"),
        (pg(), "COPY t FROM '/tmp/x'"),
        (pg(), "TRUNCATE t"),
        (pg(), "SELECT * FROM t FOR UPDATE"),
        (pg(), "SELECT nextval('s')"),
        (mysql(), "DELETE FROM t"),
        (mysql(), "UPDATE t SET a = f_write() WHERE id = 1"),
        (mysql(), "INSERT INTO t SELECT GET_LOCK('x', 1)"),
        (mysql(), "LOAD DATA INFILE '/tmp/x' INTO TABLE t"),
        (mysql(), "SELECT 1 INTO OUTFILE '/tmp/x'"),
        (sqlite_known(), "PRAGMA foreign_keys = OFF"),
        (sqlite_known(), "ATTACH 'x.db' AS x"),
        (sqlite_known(), "DELETE FROM t"),
    ];
    for (c, sql) in other_reasons {
        let got = cmd(sql, ExplainMode::Plan, &c);
        assert!(
            matches!(&got, Err(ExplainRefusal::Denied(r)) if !r.is_empty())
                // Not explainable at all (`COPY`): the composed command is no EXPLAIN.
                || matches!(got, Err(ExplainRefusal::NotTheExplainBuilt)),
            "{:?} `{sql}`: {got:?}",
            c.dialect.id
        );
    }
    // Only the named dialects, at the named versions, with a known version.
    for c in [
        ctx(DialectId::Postgres, None),
        ctx(DialectId::MySql, None),
        ctx(DialectId::MySql, Some(ServerVersion::new(5, 7, 44))),
        maria(5),
        ctx(DialectId::MariaDb, None),
        ctx(DialectId::Sqlite, None),
        ctx(
            DialectId::PgWire(sql_dialect::PgWireFlavor::Cockroach),
            None,
        ),
        ctx(
            DialectId::PgWire(sql_dialect::PgWireFlavor::Cockroach),
            Some(ServerVersion::new(24, 1, 0)),
        ),
        ctx(DialectId::ClickHouse, Some(ServerVersion::new(24, 1, 0))),
    ] {
        let got = cmd("DELETE FROM t WHERE id = 1", ExplainMode::Plan, &c);
        assert!(
            matches!(&got, Err(ExplainRefusal::Denied(r)) if !r.is_empty()),
            "{:?}: {got:?}",
            c.dialect
        );
    }
}

/// C1, R-M5-39: what needs the envelope is refused inside an open user transaction; the plan
/// of a read there is the bare `EXPLAIN`.
#[test]
fn inside_an_open_transaction_only_the_plan_of_a_read_is_built_and_it_is_bare() {
    let open = ExplainOptions::new(Actor::Human, OpenTx::Open, 0);
    for (c, sql, mode) in [
        (pg(), "SELECT 1", ExplainMode::Analyze),
        (mysql(), "SELECT 1", ExplainMode::Analyze),
        (pg(), "DELETE FROM t WHERE id = 1", ExplainMode::Plan),
        (
            mysql(),
            "UPDATE t SET a = 1 WHERE id = 1",
            ExplainMode::Plan,
        ),
        (
            sqlite_known(),
            "DELETE FROM t WHERE id = 1",
            ExplainMode::Plan,
        ),
    ] {
        assert_eq!(
            explain_command(sql, mode, &c, &open),
            Err(ExplainRefusal::InOpenTransaction),
            "{:?} {mode:?} `{sql}`",
            c.dialect.id
        );
    }
    // Q4: PostgreSQL (and its planners) plan a read in a read-only savepoint rolled back to;
    // elsewhere the bare EXPLAIN, never for an AI agent.
    for c in [
        pg(),
        ctx(
            DialectId::PgWire(sql_dialect::PgWireFlavor::Timescale),
            Some(ServerVersion::new(16, 0, 0)),
        ),
    ] {
        let got = explain_command("SELECT 1", ExplainMode::Plan, &c, &open).unwrap();
        assert_eq!(got.shape(), EnvelopeShape::Savepoint);
        assert!(got.enveloped());
    }
    let agent_open = ExplainOptions::new(Actor::AiAgent, OpenTx::Open, 0);
    for c in [mysql(), sqlite_known()] {
        let got = explain_command("SELECT 1", ExplainMode::Plan, &c, &open).unwrap();
        assert_eq!(got.shape(), EnvelopeShape::Bare);
        assert!(!got.enveloped());
        assert_eq!(
            explain_command("SELECT 1", ExplainMode::Plan, &c, &agent_open),
            Err(ExplainRefusal::InOpenTransaction)
        );
    }
    assert_eq!(
        explain_command("SELECT 1", ExplainMode::Plan, &pg(), &agent_open).map(|c| c.shape()),
        Ok(EnvelopeShape::Savepoint)
    );
    // A write is refused for what it is, open transaction or not.
    assert_eq!(
        explain_command(
            "DELETE FROM t WHERE id = 1",
            ExplainMode::Analyze,
            &pg(),
            &open
        ),
        Err(ExplainRefusal::AnalyzeNotRead(GateClass::Dml))
    );
}

/// C1: every `ANALYZE` that is built, for any input, carries the envelope; the limits are the
/// options'.
#[test]
fn every_analyze_built_carries_the_rolled_back_read_only_envelope() {
    let inputs = [
        "SELECT 1",
        "SELECT 1 +++ 2",
        "SELECT 1 OPERATOR(public.+) 2",
        "SELECT a @@@ b FROM t",
        "SELECT '1'::mytype",
        "SELECT * FROM v_calls_f_write",
        "TABLE v_calls_f_write",
        "SELECT myagg(a) FROM t",
        "SELECT * FROM t JOIN u USING (id) ORDER BY 1",
        "SELECT 1 /* /* */ ; DELETE FROM t; -- */",
        "WITH x AS (SELECT 1) SELECT * FROM x",
        "VALUES (1), (2)",
    ];
    let agent = ExplainOptions {
        agent_may_analyze: true,
        ..ExplainOptions::new(Actor::AiAgent, OpenTx::None, 0)
    };
    let mut built = 0;
    for c in [pg(), mysql()] {
        for sql in inputs {
            for opts in [human(), agent] {
                if let Ok(got) = explain_command(sql, ExplainMode::Analyze, &c, &opts) {
                    assert_enveloped(&got);
                    built += 1;
                }
            }
        }
    }
    assert!(built >= 4, "the plain reads are built: {built}");
    // M6: Timescale and Yugabyte plan as PostgreSQL: its form and its envelope.
    for flavor in [
        sql_dialect::PgWireFlavor::Timescale,
        sql_dialect::PgWireFlavor::Yugabyte,
    ] {
        let c = ctx(
            DialectId::PgWire(flavor),
            Some(ServerVersion::new(15, 0, 0)),
        );
        for mode in [ExplainMode::Plan, ExplainMode::Analyze] {
            let got = cmd("SELECT 1", mode, &c).unwrap_or_else(|e| panic!("{flavor:?}: {e:?}"));
            assert_eq!(got.format(), PlanFormat::PgJson);
            assert_enveloped(&got);
        }
    }
}

/// M5: a refusal names the reasons against the statement and against the `EXPLAIN`.
#[test]
fn a_refusal_names_the_reasons_of_the_statement_and_the_explain() {
    use sql_safety::{Profile, Verdict, classify, decide};
    let reasons_of = |text: &str, c: &ClassifyCtx| {
        let mut c = c.clone();
        c.expect = Expect::SingleStatement;
        match decide(
            &classify(text, &c),
            Profile::ReadOnlyPlusExplain,
            Actor::Human,
        )
        .verdict
        {
            Verdict::Allow => Vec::new(),
            Verdict::Deny(r) | Verdict::Confirm(r) => r,
        }
    };
    for sql in [
        "SELECT f_write()",
        "SELECT nextval('s')",
        "UPDATE t SET a = f_write() WHERE id = 1",
        "SELECT pg_advisory_lock(1)",
    ] {
        let Err(ExplainRefusal::Denied(got)) = cmd(sql, ExplainMode::Plan, &pg()) else {
            panic!("`{sql}` not denied");
        };
        let composed = format!("EXPLAIN (FORMAT JSON, VERBOSE, SETTINGS) {sql}\n");
        for r in reasons_of(sql, &pg())
            .iter()
            .chain(&reasons_of(&composed, &pg()))
        {
            assert!(got.contains(r), "`{sql}`: {r:?} missing from {got:?}");
        }
        for (i, r) in got.iter().enumerate() {
            assert!(!got[..i].contains(r), "`{sql}`: {r:?} repeated");
        }
    }
}

#[test]
fn text_that_smuggles_a_second_statement_or_an_analyze_is_refused() {
    let smuggled = [
        (pg(), "SELECT 1; DELETE FROM t"),
        (pg(), "SELECT 1; EXPLAIN ANALYZE DELETE FROM t"),
        (pg(), "ANALYZE t"),
        (pg(), "ANALYZE DELETE FROM t"),
        (pg(), "(ANALYZE) DELETE FROM t"),
        (pg(), ""),
        (pg(), "  -- only a comment"),
        (mysql(), "SELECT 1; DELETE FROM t"),
        (mysql(), "ANALYZE SELECT 1"),
        (mysql(), "ANALYZE DELETE FROM t"),
        (mysql(), "/*!80018 ANALYZE */ DELETE FROM t"),
        (mysql(), "SELECT 1 /*!; DELETE FROM t */"),
        (mysql(), "FOR CONNECTION 5"),
        (pg(), "(FORMAT TEXT, ANALYZE) DELETE FROM t"),
        (ctx(DialectId::Sqlite, None), "SELECT 1; DELETE FROM t"),
    ];
    for (c, sql) in &smuggled {
        for mode in [ExplainMode::Plan, ExplainMode::Analyze] {
            let got = cmd(sql, mode, c);
            assert!(
                matches!(
                    got,
                    Err(ExplainRefusal::NotOneStatement
                        | ExplainRefusal::NotTheExplainBuilt
                        | ExplainRefusal::Denied(_)
                        | ExplainRefusal::AnalyzeNotRead(_)
                        | ExplainRefusal::Unsupported { .. })
                ),
                "{:?} {mode:?} `{sql}`: {got:?}",
                c.dialect.id
            );
        }
    }
    // A trailing comment or semicolon is still one statement.
    assert!(cmd("SELECT 1 -- note", ExplainMode::Plan, &pg()).is_ok());
    assert!(cmd("SELECT 1;", ExplainMode::Analyze, &pg()).is_ok());
}

#[test]
fn explain_of_an_explain_is_refused() {
    for (c, sql) in [
        (pg(), "EXPLAIN SELECT 1"),
        (pg(), "EXPLAIN ANALYZE SELECT 1"),
        (pg(), "EXPLAIN (FORMAT JSON) SELECT 1"),
        (mysql(), "EXPLAIN SELECT 1"),
        (mysql(), "EXPLAIN FORMAT=JSON SELECT 1"),
        (mysql(), "DESCRIBE SELECT 1"),
        (ctx(DialectId::Sqlite, None), "EXPLAIN QUERY PLAN SELECT 1"),
    ] {
        for mode in [ExplainMode::Plan, ExplainMode::Analyze] {
            let got = cmd(sql, mode, &c);
            assert!(
                matches!(
                    got,
                    Err(ExplainRefusal::AlreadyExplain | ExplainRefusal::Unsupported { .. })
                ),
                "{:?} {mode:?} `{sql}`: {got:?}",
                c.dialect.id
            );
        }
    }
}

#[test]
fn an_ai_agent_is_held_to_its_own_rules() {
    // An executable comment is never allowed an AI agent (`alg/13` SAFE-04 step 5).
    let agent = ExplainOptions::new(Actor::AiAgent, OpenTx::None, 0);
    let sql = "SELECT /*!50000 1 */ FROM t";
    assert!(matches!(
        explain_command(sql, ExplainMode::Plan, &mysql(), &agent),
        Err(ExplainRefusal::Denied(_))
    ));
    assert!(explain_command("SELECT 1", ExplainMode::Plan, &mysql(), &agent).is_ok());
    // Fix round 1: no ANALYZE for an agent without the explicit permission.
    for c in [pg(), mysql()] {
        assert_eq!(
            explain_command("SELECT 1", ExplainMode::Analyze, &c, &agent),
            Err(ExplainRefusal::AgentAnalyzeNotPermitted)
        );
    }
    let permitted = ExplainOptions {
        agent_may_analyze: true,
        ..agent
    };
    let got = explain_command("SELECT 1", ExplainMode::Analyze, &pg(), &permitted).unwrap();
    assert_enveloped(&got);
    // The permission does not reach writes.
    assert!(matches!(
        explain_command(
            "DELETE FROM t WHERE id = 1",
            ExplainMode::Analyze,
            &pg(),
            &permitted
        ),
        Err(ExplainRefusal::AnalyzeNotRead(_))
    ));
}

/// SQLite end to end, in process: the command as built runs on a real engine and its rows
/// normalize into the tree.
#[test]
fn sqlite_explain_query_plan_runs_and_normalizes() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE t (id INTEGER PRIMARY KEY, a INT, b TEXT);
         CREATE TABLE u (id INTEGER PRIMARY KEY, a INT, c TEXT);
         CREATE INDEX u_a ON u (a);",
    )
    .unwrap();
    let c = sqlite_known();
    let sql = "SELECT t.b, u.c FROM t JOIN u ON u.a = t.a ORDER BY t.b";
    let command = cmd(sql, ExplainMode::Plan, &c).unwrap();
    assert_enveloped(&command);
    // The session's SQLite envelope (`BEGIN`, the EXPLAIN, `ROLLBACK`; `tests/explain_send.rs`
    // runs it through the real session).
    db.execute_batch("BEGIN").unwrap();
    let (columns, rows) = sqlite_rows(&db, explain_text(&command));
    db.execute_batch("ROLLBACK").unwrap();
    assert!(db.is_autocommit(), "the envelope is closed");
    let plan = command.plan(&columns, &rows);
    let t = plan.tree().unwrap_or_else(|| panic!("{plan:?}"));
    assert_eq!(t.format, PlanFormat::SqliteEqp);
    let scan = t.nodes.iter().find(|n| &*n.op == "SCAN").expect("a scan");
    assert_eq!(rel(scan), Some("t"));
    let search = t
        .nodes
        .iter()
        .find(|n| &*n.op == "SEARCH")
        .expect("a search");
    assert_eq!(
        (rel(search), search.index.as_deref()),
        (Some("u"), Some("u_a"))
    );
    assert!(
        t.nodes.iter().any(|n| n.op.contains("TEMP B-TREE")),
        "{:?}",
        ops(t)
    );
    // And the table is untouched: a plan, not a run.
    let count: i64 = db
        .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);

    // R-M5-39 in process: the plan of a DELETE, in its envelope, deletes nothing.
    db.execute_batch("INSERT INTO t VALUES (1, 1, 'x'), (2, 2, 'y')")
        .unwrap();
    let command = cmd("DELETE FROM t WHERE id = 1", ExplainMode::Plan, &c).unwrap();
    assert_enveloped(&command);
    db.execute_batch("BEGIN").unwrap();
    let (columns, rows) = sqlite_rows(&db, explain_text(&command));
    assert!(command.plan(&columns, &rows).tree().is_some());
    db.execute_batch("ROLLBACK").unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);
    assert!(db.is_autocommit());
}

/// The rows of `sql` as text.
fn sqlite_rows(db: &rusqlite::Connection, sql: &str) -> (Vec<String>, Vec<Vec<Option<String>>>) {
    let mut stmt = db.prepare(sql).unwrap();
    let columns: Vec<String> = stmt.column_names().map(String::from).collect();
    let n = columns.len();
    let rows: Vec<Vec<Option<String>>> = stmt
        .query_map([], |r| {
            (0..n)
                .map(|i| {
                    let v: rusqlite::types::Value = r.get(i)?;
                    Ok(match v {
                        rusqlite::types::Value::Null => None,
                        rusqlite::types::Value::Integer(i) => Some(i.to_string()),
                        rusqlite::types::Value::Text(s) => Some(s),
                        other => Some(format!("{other:?}")),
                    })
                })
                .collect()
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    (columns, rows)
}

// ---------------------------------------------------------------------------------------------
// Fix round 1: the readers' bounds

/// I1: an element's notes go to its first node only, and details stay within twice the
/// output's size (the reviewer's amplification input).
#[test]
fn mysql_element_notes_are_attached_once_and_details_stay_within_budget() {
    let note = "x".repeat(64 * 1024);
    let mut item = format!(r#"{{"note": "{note}""#);
    for i in 0..2_000 {
        item.push_str(&format!(r#", "c{i}": {{"table": {{}}}}"#));
    }
    item.push('}');
    let raw = format!(r#"{{"query_block": {{"nested_loop": [{item}]}}}}"#);
    let t = normalize_mysql(&raw, MySqlFormat::Json).unwrap();
    let detail_bytes: usize = t
        .nodes
        .iter()
        .flat_map(|n| n.extra.iter())
        .map(|(k, v)| k.len() + v.len())
        .sum();
    assert!(
        detail_bytes <= 2 * raw.len(),
        "{detail_bytes} > 2 × {}",
        raw.len()
    );
    let noted = t.nodes.iter().filter(|n| n.extra("note").is_some()).count();
    assert_eq!(noted, 1, "the note is attached once");
    // query_block, nested_loop, and per element member its wrapper and its table.
    assert_eq!(t.len(), 2 + 2 * 2_000);
}

#[test]
fn details_beyond_the_budget_are_left_out_and_flagged() {
    // A tree whose details (100 copies of one long line) outgrow twice the output.
    let long = "y".repeat(1_000);
    let mut b = super::model::Builder::new(10_000);
    let mut n = PlanNode::new("Result");
    for _ in 0..100 {
        b.detail(&mut n, "k", long.clone());
    }
    b.push(None, n).unwrap();
    let t = b
        .finish("raw", DialectId::Postgres, PlanFormat::PgJson)
        .unwrap();
    assert_eq!(
        t.node(t.root).extra.len(),
        19,
        "19 × 1,001 bytes fit in 20,000"
    );
    assert_eq!(t.warnings, [PlanWarning::DetailsTruncated]);
}

fn mysql_wrapped(depth: usize) -> String {
    let mut doc = String::from(r#"{"table": {"table_name": "t"}}"#);
    for _ in 0..depth {
        doc = format!(r#"{{"w": {doc}}}"#);
    }
    format!(r#"{{"query_block": {doc}}}"#)
}

/// I3: the MySQL walk is iterative: 510 levels of JSON on a 256 KiB thread.
#[test]
fn mysql_v1_at_depth_510_fits_a_256_kib_thread() {
    let raw = mysql_wrapped(508);
    let h = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || normalize_mysql(&raw, MySqlFormat::Json).map(|t| t.len()))
        .unwrap();
    // query_block, 508 wrappers, the table.
    assert_eq!(h.join().expect("no overflow"), Ok(510));
    let pg = format!(
        "[{{\"Plan\": {}{}}}]",
        "{\"Node Type\": \"M\", \"Plans\": [".repeat(254),
        "{\"Node Type\": \"L\"}".to_string() + &"]}".repeat(254)
    );
    let h = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || normalize_pg_json(&pg).map(|t| t.len()))
        .unwrap();
    assert_eq!(h.join().expect("no overflow"), Ok(255));
}

/// I4: which objects are structural is decided in one pass that visits each value once.
#[test]
fn the_structural_pass_visits_each_value_once() {
    let zeros = vec!["0"; 2_000].join(",");
    let mut doc = String::from(r#"{"table": {"table_name": "t"}}"#);
    for i in 0..400 {
        doc = format!(r#"{{"bulk": [{zeros}], "w{i}": {doc}}}"#);
    }
    let raw = format!(r#"{{"query_block": {doc}}}"#);
    let (json, values) = super::json::parse_counted(&raw).unwrap();
    let visits = super::mysql::shape_visits(&json);
    assert_eq!(visits, values);
    let t = normalize_mysql(&raw, MySqlFormat::Json).unwrap();
    assert_eq!(t.len(), 402, "query_block, 400 wrappers, the table");
}

/// Minor: timing math is finite and ≥ 0 whatever the numbers.
#[test]
fn timings_are_finite_and_never_negative() {
    let raw = r#"[{"Plan": {"Node Type": "Nested Loop", "Actual Loops": 1, "Actual Total Time": 1.0,
        "Plans": [
          {"Node Type": "A", "Actual Loops": 1e300, "Actual Total Time": 1e300},
          {"Node Type": "B", "Actual Loops": 1, "Actual Total Time": -5.0},
          {"Node Type": "C", "Actual Loops": 18446744073709551615, "Actual Total Time": 1e15}
        ]}}]"#;
    let t = normalize_pg_json(raw).unwrap();
    for x in t.timings().unwrap() {
        assert!(x.total_ms.is_finite() && x.total_ms >= 0.0, "{x:?}");
        assert!(x.self_ms.is_finite() && x.self_ms >= 0.0, "{x:?}");
        assert!(x.total_ms <= MAX_NODE_MS);
    }
    assert!(t.timings().unwrap()[0].inconsistent);
}

/// Minor: sizes are checked before the text is built.
#[test]
fn oversized_row_output_is_refused_before_it_is_joined() {
    let rows: Vec<Vec<Option<String>>> = (0..=MAX_PLAN_NODES)
        .map(|i| vec![Some(i.to_string()), Some("0".into()), Some("SCAN t".into())])
        .collect();
    let cols: Vec<String> = ["id", "parent", "detail"].map(String::from).into();
    let plan = normalize_rows(PlanFormat::SqliteEqp, DialectId::Sqlite, &cols, &rows);
    assert!(matches!(
        plan,
        Plan::Raw(RawPlan {
            why: RawWhy::Failed(PlanError::TooManyNodes),
            ..
        })
    ));
    let big = "z".repeat(MAX_PLAN_BYTES / 2 + 1);
    let rows = vec![vec![Some(big.clone())], vec![Some(big)]];
    let plan = normalize_rows(PlanFormat::PgJson, DialectId::Postgres, &cols, &rows);
    match plan {
        Plan::Raw(RawPlan {
            text,
            why: RawWhy::Failed(PlanError::TooLarge { bytes }),
            ..
        }) => {
            assert!(bytes > MAX_PLAN_BYTES);
            assert_eq!(text.len(), MAX_PLAN_BYTES, "cut at the limit");
        }
        other => panic!("{:?}", other.tree().map(PlanTree::len)),
    }
}

/// The external API: a tree's ids are its own, and `get` answers `None` for others.
#[test]
fn a_tree_answers_only_its_own_ids() {
    let t = normalize_pg_json(PG_PLAN_ONLY).unwrap();
    assert_eq!(t.nodes().len(), 2);
    assert_eq!(t.root(), NodeId(0));
    assert!(t.get(NodeId(1)).is_some());
    assert!(t.get(NodeId(2)).is_none());
    for (id, _) in t.depth_first() {
        assert!(t.get(id).is_some());
    }
    let n = t.node(NodeId(1));
    assert_eq!(n.op(), "Seq Scan");
    assert_eq!(n.relation().map(|r| &*r.name), Some("t"));
    assert_eq!(n.est_rows(), Some(1200.0));
    assert!(n.children().is_empty());
    assert!(!n.extras().is_empty());
}

/// A statement that ends in a line comment cannot reach past its step: the `EXPLAIN` step ends
/// with a newline, which was classified with it.
#[test]
fn the_explain_step_ends_any_line_comment() {
    for (c, sql) in [
        (pg(), "SELECT 1 -- note"),
        (pg(), "SELECT 1 -- x\u{2028}tail"),
        (mysql(), "SELECT 1 # note"),
        (mysql(), "SELECT 1 -- note"),
        (sqlite_known(), "SELECT 1 -- note"),
    ] {
        for mode in [ExplainMode::Plan, ExplainMode::Analyze] {
            if let Ok(got) = cmd(sql, mode, &c) {
                assert!(explain_text(&got).ends_with('\n'), "{got:?}");
                assert_enveloped(&got);
            }
        }
    }
}

mod fuzz {
    use proptest::prelude::*;

    use super::super::*;

    const SEEDS: [&str; 4] = [
        r#"[{"Plan": {"Node Type": "Hash Join", "Plans": [{"Node Type": "Seq Scan", "Relation Name": "a", "Actual Loops": 2, "Actual Total Time": 0.5}], "Total Cost": 1.5}, "Planning Time": 0.1}]"#,
        r#"{"query_block": {"select_id": 1, "cost_info": {"query_cost": "1.2"}, "nested_loop": [{"table": {"table_name": "t", "access_type": "ALL", "rows_examined_per_scan": 3}}], "attached_subqueries": [{"dependent": false, "query_block": {"table": {"table_name": "u"}}}]}}"#,
        r#"{"operation": "Nested loop", "inputs": [{"operation": "Table scan", "table_name": "t", "actual_loops": 1, "actual_last_row_ms": 0.5}]}"#,
        "-> Nested loop  (cost=1 rows=2) (actual time=0.1..0.2 rows=2 loops=1)\n    -> Table scan on t  (cost=0.5 rows=1)\n",
    ];
    const ALPHABET: &[u8] = b"{}[]\",:\\u0123456789.eE+-tfnlrsa ()>\n\xc3\xa9\x01";

    proptest! {
        // The reviewer's 60k mutations, as a property: no reader panics on mutated plans.
        #![proptest_config(ProptestConfig { cases: 60_000, failure_persistence: None, ..ProptestConfig::default() })]
        #[test]
        fn mutated_plans_never_panic(
            seed in 0usize..SEEDS.len(),
            edits in proptest::collection::vec((any::<usize>(), 0u8..3, any::<usize>()), 1..7),
        ) {
            let mut b = SEEDS[seed].as_bytes().to_vec();
            for (at, op, pick) in edits {
                let at = at % (b.len() + 1);
                let byte = ALPHABET[pick % ALPHABET.len()];
                match op {
                    0 if at < b.len() => { b.remove(at); }
                    1 => b.insert(at, byte),
                    _ if at < b.len() => b[at] = byte,
                    _ => {}
                }
            }
            let s = String::from_utf8_lossy(&b);
            for t in [
                normalize_pg_json(&s),
                normalize_mysql(&s, MySqlFormat::Json),
                normalize_mysql(&s, MySqlFormat::Tree),
            ].into_iter().flatten() {
                let _ = t.timings();
                prop_assert_eq!(t.depth_first().len(), t.len());
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// ## m5-t47b-explain-gate (named exception, Task 47b): Run's gate over the composed `EXPLAIN`.

mod run_gate {
    use hacivat_driver::TxStatus;
    use hacivat_proto::{DbmsKind, EnvTag};
    use hacivat_session::session::{TxMode, TxOwner, UnitVerdict};

    use super::{ExplainMode, cmd, pg};
    use crate::gate::{ConnSafety, GateDecision};
    use crate::suppress::SuppressSet;

    fn conn(env: Option<EnvTag>, read_only: bool) -> ConnSafety {
        ConnSafety {
            engine: DbmsKind::Postgres,
            env,
            read_only,
            tx_status: TxStatus::Idle,
            tx_owner: TxOwner::User,
            tx_mode: TxMode::default(),
            confirm_unsafe_where: true,
        }
    }

    #[test]
    fn the_plan_of_a_write_is_refused_on_a_read_only_connection_as_run_refuses_it() {
        // R-M5-39 builds the plain EXPLAIN of a bounded UPDATE (only `WriteData` against it)...
        let c = cmd("UPDATE t SET a = 1 WHERE id = 1", ExplainMode::Plan, &pg()).unwrap();
        // ...but Run's read-only rows refuse that text on a read-only connection.
        let item = c.gate(&conn(None, true), &SuppressSet::default(), 1);
        match item.decision {
            GateDecision::Deny(r) => assert_eq!(r.fluent_id, "exec-gate-read-only"),
            other => panic!("not refused: {other:?}"),
        }
        // The plan of a read passes the same rows.
        let c = cmd("SELECT * FROM t", ExplainMode::Plan, &pg()).unwrap();
        let item = c.gate(&conn(None, true), &SuppressSet::default(), 1);
        assert_eq!(item.decision, GateDecision::Run);
        assert_eq!(item.verdict, UnitVerdict::Read);
    }

    #[test]
    fn explain_analyze_of_a_read_meets_production_s_rows_and_runs_as_a_read() {
        let c = cmd("SELECT * FROM t", ExplainMode::Analyze, &pg()).unwrap();
        let item = c.gate(
            &conn(Some(EnvTag::Production), false),
            &SuppressSet::default(),
            1,
        );
        assert_eq!(item.decision, GateDecision::Run);
        assert_eq!(item.verdict, UnitVerdict::Read);
        assert_eq!(item.class, sql_safety::GateClass::Read);
    }
}
