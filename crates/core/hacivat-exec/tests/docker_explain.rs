//! M5 Task 47a (HV-EXEC-13; R-M5-37): explain plans on real servers. On every server line of
//! the active set, a read-only console (the session's read-only transaction, as the feature
//! runs) sends the checked `EXPLAIN` of a join and its output normalizes into a tree that names
//! both tables; where the dialect has `ANALYZE` (PostgreSQL, MySQL 8.0.18+) the analysed plan
//! carries actuals. `EXPLAIN ANALYZE` of a write is refused before anything is sent, and the
//! side channel sees every row still there (`alg/20`: "`EXPLAIN ANALYZE DELETE FROM t` on PG →
//! rows still exist afterwards"). SQLite runs in process in the unit tests
//! (`explain::tests::sqlite_explain_query_plan_runs_and_normalizes`).
//!
//! Run with `<main>/target/docker/run-docker-tests.sh --set pr|full -p hacivat-exec --test
//! docker_explain` (CI's `docker-pr`/`docker-full`). Fixture tables are `hv_t31_t47a_*`, unique
//! to the process; the admin's sweep drops another process's leftovers.

mod common;

use common::matrix::{Console, Opts, Record, admin, assert_every_line_ran, docker_enabled};
use common::matrix::{server_lines, unique};
use hacivat_exec::explain::{
    Actor, ExplainMode, ExplainRefusal, Plan, PlanFormat, PlanTree, explain_command,
};
use hacivat_exec::{ClassifyCtx, Expect};
use hacivat_proto::DbmsKind;
use sql_dialect::{ClientFlavor, DialectId};

/// Prints one `HV-FACT …` line to the process's stdout (libtest captures only `print!`).
macro_rules! fact {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let line = format!($($arg)*).replace('\n', " ");
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }};
}

fn names(t: &PlanTree) -> Vec<String> {
    t.nodes
        .iter()
        .filter_map(|n| n.relation.as_ref().map(|r| r.name.to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker"]
async fn explain_plans_normalize_and_analyze_of_a_write_is_never_sent() {
    if !docker_enabled() {
        return;
    }
    let record = Record::new();
    let lines = server_lines();
    for line in &lines {
        let id = &line.id;
        let (t, u) = (unique("hv_t31_t47a_t"), unique("hv_t31_t47a_u"));
        let mut side = admin(line).await;
        side.batch(&format!(
            "CREATE TABLE {t} (id INT PRIMARY KEY, a INT, b VARCHAR(20))"
        ))
        .await;
        side.batch(&format!(
            "CREATE TABLE {u} (id INT PRIMARY KEY, a INT, c VARCHAR(20))"
        ))
        .await;
        side.batch(&format!("CREATE INDEX {u}_a ON {u} (a)")).await;
        side.batch(&format!(
            "INSERT INTO {t} VALUES (1, 1, 'x'), (2, 2, 'y'), (3, 3, 'z')"
        ))
        .await;
        side.batch(&format!(
            "INSERT INTO {u} VALUES (1, 1, 'p'), (2, 2, 'q'), (3, 3, 'r')"
        ))
        .await;

        let console = Console::open(
            line,
            Opts {
                read_only: true,
                ..Opts::dev()
            },
        )
        .await;
        let ctx = ClassifyCtx::new(console.ctx, ClientFlavor::None, Expect::SingleStatement)
            .with_known_modes(console.ctx.modes);
        let join = format!("SELECT {t}.b, {u}.c FROM {t} JOIN {u} ON {u}.a = {t}.a ORDER BY {t}.b");

        // The plan: built, sent on the read-only session, normalized into a tree.
        let plan_cmd = explain_command(&join, ExplainMode::Plan, &ctx, Actor::Human)
            .unwrap_or_else(|e| panic!("{id}: the plan of a read is refused: {e:?}"));
        let raw = console
            .internal(plan_cmd.text())
            .await
            .unwrap_or_else(|| panic!("{id}: no plan output"));
        let plan = plan_cmd.plan(&["QUERY PLAN".into()], &[vec![Some(raw)]]);
        let Plan::Tree(tree) = &plan else {
            panic!("{id}: the plan is not normalized: {plan:?}");
        };
        let found = names(tree);
        assert!(
            found.contains(&t) && found.contains(&u),
            "{id}: both tables are in the tree: {found:?}"
        );
        assert!(tree.timings().is_none(), "{id}: a plan has no actuals");

        // ANALYZE of the read, where the dialect has it.
        let analyzed = match explain_command(&join, ExplainMode::Analyze, &ctx, Actor::Human) {
            Ok(cmd) => {
                let raw = console
                    .internal(cmd.text())
                    .await
                    .unwrap_or_else(|| panic!("{id}: no analyzed output"));
                let plan = cmd.plan(&["QUERY PLAN".into()], &[vec![Some(raw)]]);
                let tree = plan
                    .tree()
                    .unwrap_or_else(|| panic!("{id}: not normalized: {plan:?}"));
                let root = tree.node(tree.root);
                assert!(root.actual.is_some(), "{id}: the root ran: {root:?}");
                assert!(tree.timings().is_some(), "{id}: actual times");
                let expected = if line.engine == DbmsKind::Postgres {
                    PlanFormat::PgJson
                } else {
                    PlanFormat::MySqlTree
                };
                assert_eq!(tree.format, expected, "{id}");
                format!("{} nodes", tree.len())
            }
            Err(ExplainRefusal::Unsupported { dialect, .. }) => {
                let old_mysql = dialect == DialectId::MySql
                    && console
                        .version
                        .as_ref()
                        .is_some_and(|v| (v.major, v.minor, v.patch) < (8, 0, 18));
                assert!(
                    dialect == DialectId::MariaDb || old_mysql,
                    "{id}: ANALYZE unsupported on {dialect:?}"
                );
                "unsupported".to_string()
            }
            Err(e) => panic!("{id}: ANALYZE of a read refused: {e:?}"),
        };

        // ANALYZE of a write: refused before anything is sent; every row is still there.
        for write in [
            format!("DELETE FROM {t}"),
            format!("DELETE FROM {t} WHERE id = 1"),
            format!("UPDATE {t} SET b = 'w' WHERE id = 2"),
            format!("INSERT INTO {t} VALUES (9, 9, 'n')"),
        ] {
            let got = explain_command(&write, ExplainMode::Analyze, &ctx, Actor::Human);
            assert!(got.is_err(), "{id}: `{write}` was built: {got:?}");
        }
        assert_eq!(
            side.count(&format!("SELECT COUNT(*) FROM {t}")).await,
            3,
            "{id}"
        );
        assert_eq!(
            side.scalar(&format!("SELECT b FROM {t} WHERE id = 2"))
                .await,
            "y",
            "{id}"
        );

        fact!(
            "HV-FACT t47a target={id} plan_nodes={} plan_format={:?} analyze={analyzed} analyze_writes=refused",
            tree.len(),
            tree.format
        );
        record.add(
            line,
            console.version.as_ref(),
            "explain plan and analyze",
            &format!("plan {} nodes, analyze {analyzed}", tree.len()),
        );
        console.shutdown().await;
        side.batch(&format!("DROP TABLE {u}")).await;
        side.batch(&format!("DROP TABLE {t}")).await;
        side.close().await;
    }
    assert_every_line_ran(&record, &lines);
    record.write("t47a-explain");
}
