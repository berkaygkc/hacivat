//! M5 Task 47a (HV-EXEC-13; R-M5-37; fix round 1: C1, R-M5-39; fix round 2: I-1, R-M5-39a):
//! explain plans on real servers. On every server line of the active set a console sends the
//! checked `EXPLAIN` through `ExplainCommand::send` (one atomic session request: the
//! rolled-back envelope around the `EXPLAIN`):
//!
//! - the plan of a join normalizes into a tree that names both tables; where the dialect has
//!   `ANALYZE` (PostgreSQL, MySQL 8.0.18+) the analysed plan carries actuals; after the steps
//!   the envelope is closed and the session's lock timeout is back;
//! - `EXPLAIN ANALYZE` of a write is refused before anything is sent, and the side channel sees
//!   every row still there (`alg/20`: "`EXPLAIN ANALYZE DELETE FROM t` on PG → rows still
//!   exist afterwards");
//! - R-M5-39: the plain `EXPLAIN` of a bounded `INSERT`, `UPDATE`, `DELETE` is built (on the
//!   named versions) and sent in its envelope; afterwards the rows, the trigger log and (on
//!   PostgreSQL) the sequence are unchanged, and the console holds no lock (the side channel's
//!   `ALTER TABLE` gets its exclusive lock within a short timeout).
//!
//! SQLite runs in process in the unit tests (`explain::tests::sqlite_explain_query_plan_runs_
//! and_normalizes`). Run with `<main>/target/docker/run-docker-tests.sh --set pr|full -p
//! hacivat-exec --test docker_explain` (CI's `docker-pr`/`docker-full`). Fixture objects are
//! `hv_t31_t47a_*`, unique to the process; the admin's sweep drops another process's leftovers.

mod common;

use common::matrix::{Console, Opts, Record, Side, admin, assert_every_line_ran, docker_enabled};
use common::matrix::{server_lines, unique};
use hacivat_driver::TxStatus;
use hacivat_exec::explain::{
    Actor, EnvelopeShape, ExplainCommand, ExplainMode, ExplainOptions, ExplainRefusal, OpenTx,
    Plan, PlanFormat, PlanTree, explain_command,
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
    t.nodes()
        .iter()
        .filter_map(|n| n.relation().map(|r| r.name.to_string()))
        .collect()
}

/// Sends `cmd` on the console's session: one atomic `Request::Explain` (fix round 2, I-1).
async fn send(console: &Console, cmd: ExplainCommand) -> Plan {
    let id = &console.line.id;
    cmd.send(&console.s)
        .await
        .unwrap_or_else(|e| panic!("{id}: the envelope failed: {e:?}"))
}

/// The envelope is closed: the lock timeout is `lock` again (PostgreSQL's `SET LOCAL` ended
/// with the transaction; MySQL's was restored), and on PostgreSQL the session is out of the
/// read-only transaction. (MySQL shows no per-transaction read-only flag; the side channel's
/// lock check covers it.)
async fn assert_envelope_closed(console: &Console, lock: &Option<String>) {
    let id = &console.line.id;
    let timeout = if console.line.engine == DbmsKind::Postgres {
        let ro = console
            .internal("SELECT current_setting('transaction_read_only')")
            .await
            .unwrap_or_default();
        assert_eq!(ro, "off", "{id}: still in the read-only envelope");
        "SELECT current_setting('lock_timeout')"
    } else {
        "SELECT @@SESSION.lock_wait_timeout"
    };
    assert_eq!(
        &console.internal(timeout).await,
        lock,
        "{id}: lock timeout restored"
    );
    // Fix round 3 (M5): MySQL's `max_execution_time` (lowered under ANALYZE) is restored.
    if console.line.engine == DbmsKind::MySql {
        assert_eq!(
            console
                .internal("SELECT @@SESSION.max_execution_time")
                .await
                .as_deref(),
            Some("0"),
            "{id}: max_execution_time restored"
        );
    }
}

/// The server's count of prepared statements (MySQL family), read on the side channel. It is
/// the global count, not the read-only console's own: the console's connection id cannot be
/// read (a read-only console's internal statements go through the guard's count-only
/// extended protocol, so `SELECT CONNECTION_ID()` answers no value), and `SHOW SESSION STATUS`
/// on that connection is not possible mid-guard. The side's own reads are text queries (no
/// prepare), and this test binary runs one test, so the delta is the console's EXPLAIN.
///
/// Read with `SHOW GLOBAL STATUS` (its `Value` column): it needs no grant on
/// `performance_schema` (CI run on `bd857438`: the test user read no row from
/// `performance_schema.global_status` on mysql80). Panics with the line, the statement and
/// what came back when the counter cannot be read.
async fn prepare_count(side: &mut Side, id: &str) -> u64 {
    const SQL: &str = "SHOW GLOBAL STATUS LIKE 'Com_stmt_prepare'";
    let row = side
        .first_row(SQL)
        .await
        .unwrap_or_else(|code| panic!("{id}: `{SQL}` failed: {code}"));
    match row.as_slice() {
        [Some(name), Some(value)] if name.eq_ignore_ascii_case("Com_stmt_prepare") => value
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("{id}: `{SQL}`: the Value `{value}` is not a whole number")),
        other => panic!("{id}: `{SQL}`: no readable (Variable_name, Value) row: {other:?}"),
    }
}

/// The side channel gets an exclusive lock on `table` within a short timeout: the console
/// holds none.
async fn assert_no_lock_held(side: &mut Side, engine: DbmsKind, table: &str) {
    if engine == DbmsKind::Postgres {
        side.batch("SET lock_timeout = '3s'").await;
    } else {
        side.batch("SET SESSION lock_wait_timeout = 3").await;
    }
    side.batch(&format!("ALTER TABLE {table} ADD COLUMN hv_zz INT"))
        .await;
    side.batch(&format!("ALTER TABLE {table} DROP COLUMN hv_zz"))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker"]
async fn explain_plans_normalize_in_their_envelope_and_analyze_of_a_write_is_never_sent() {
    if !docker_enabled() {
        return;
    }
    let record = Record::new();
    let lines = server_lines();
    for line in &lines {
        let id = &line.id;
        let pg = line.engine == DbmsKind::Postgres;
        let (t, u) = (unique("hv_t31_t47a_t"), unique("hv_t31_t47a_u"));
        let (w, log) = (unique("hv_t31_t47a_w"), unique("hv_t31_t47a_l"));
        let mut side = admin(line).await;
        for sql in [
            format!("CREATE TABLE {t} (id INT PRIMARY KEY, a INT, b VARCHAR(20))"),
            format!("CREATE TABLE {u} (id INT PRIMARY KEY, a INT, c VARCHAR(20))"),
            format!("CREATE INDEX {u}_a ON {u} (a)"),
            format!("INSERT INTO {t} VALUES (1, 1, 'x'), (2, 2, 'y'), (3, 3, 'z')"),
            format!("INSERT INTO {u} VALUES (1, 1, 'p'), (2, 2, 'q'), (3, 3, 'r')"),
            format!("CREATE TABLE {log} (n INT)"),
        ] {
            side.batch(&sql).await;
        }
        if pg {
            side.batch(&format!(
                "CREATE TABLE {w} (id SERIAL PRIMARY KEY, b VARCHAR(20))"
            ))
            .await;
            side.batch(&format!(
                "CREATE FUNCTION {log}_f() RETURNS trigger LANGUAGE plpgsql AS \
                 $$BEGIN INSERT INTO {log} VALUES (1); RETURN NULL; END$$"
            ))
            .await;
            side.batch(&format!(
                "CREATE TRIGGER {log}_tr AFTER INSERT OR UPDATE OR DELETE ON {w} \
                 FOR EACH STATEMENT EXECUTE PROCEDURE {log}_f()"
            ))
            .await;
        } else {
            side.batch(&format!(
                "CREATE TABLE {w} (id INT AUTO_INCREMENT PRIMARY KEY, b VARCHAR(20))"
            ))
            .await;
            for (name, event) in [("i", "INSERT"), ("u", "UPDATE"), ("d", "DELETE")] {
                side.batch(&format!(
                    "CREATE TRIGGER {log}_{name} AFTER {event} ON {w} FOR EACH ROW \
                     INSERT INTO {log} VALUES (1)"
                ))
                .await;
            }
        }
        side.batch(&format!("INSERT INTO {w} (b) VALUES ('k')"))
            .await;
        side.batch(&format!("DELETE FROM {log}")).await;
        let seq = if pg {
            side.scalar(&format!(
                "SELECT last_value || '/' || is_called FROM {w}_id_seq"
            ))
            .await
        } else {
            String::new()
        };

        let console = Console::dev(line).await;
        // M-c: the generation is read with the context the EXPLAIN is classified in.
        let generation = console
            .s
            .run_context()
            .await
            .1
            .expect("a context generation");
        let opts = ExplainOptions::new(Actor::Human, OpenTx::None, generation);
        let ctx = ClassifyCtx::new(console.ctx, ClientFlavor::None, Expect::SingleStatement)
            .with_known_modes(console.ctx.modes);
        let lock = console
            .internal(if pg {
                "SELECT current_setting('lock_timeout')"
            } else {
                "SELECT @@SESSION.lock_wait_timeout"
            })
            .await;
        let join = format!("SELECT {t}.b, {u}.c FROM {t} JOIN {u} ON {u}.a = {t}.a ORDER BY {t}.b");

        // The plan of a read, in its envelope, normalized into a tree.
        let plan_cmd = explain_command(&join, ExplainMode::Plan, &ctx, &opts)
            .unwrap_or_else(|e| panic!("{id}: the plan of a read is refused: {e:?}"));
        assert!(plan_cmd.enveloped(), "{id}");
        let plan = send(&console, plan_cmd).await;
        assert_envelope_closed(&console, &lock).await;
        let Plan::Tree(tree) = &plan else {
            panic!("{id}: the plan is not normalized: {plan:?}");
        };
        let found = names(tree);
        assert!(
            found.contains(&t) && found.contains(&u),
            "{id}: both tables are in the tree: {found:?}"
        );
        assert!(tree.timings().is_none(), "{id}: a plan has no actuals");

        // Fix round 3 (M5, Q4): inside the user's transaction PostgreSQL plans the read in a
        // read-only savepoint, rolled back to: the user's transaction stays open and writable.
        if pg {
            console.internal("BEGIN").await;
            let in_tx = ExplainOptions::new(Actor::Human, OpenTx::Open, generation);
            let cmd = explain_command(&join, ExplainMode::Plan, &ctx, &in_tx)
                .unwrap_or_else(|e| panic!("{id}: the savepoint plan is refused: {e:?}"));
            assert_eq!(cmd.shape(), EnvelopeShape::Savepoint, "{id}");
            let plan = send(&console, cmd).await;
            assert!(plan.tree().is_some(), "{id}: {plan:?}");
            assert_eq!(
                console
                    .internal("SELECT current_setting('transaction_read_only')")
                    .await
                    .as_deref(),
                Some("off"),
                "{id}: the user's transaction is writable again"
            );
            assert_eq!(console.snap().tx.status, TxStatus::InTx, "{id}: still open");
            console.internal("ROLLBACK").await;
        }

        // Fix round 4 (I-C): a read-only console sends the plan through its guard, as one
        // prepared statement (MySQL family: the server's `Com_stmt_prepare` moves).
        {
            let ro = Console::open(
                line,
                Opts {
                    read_only: true,
                    ..Opts::dev()
                },
            )
            .await;
            let ro_ctx = ClassifyCtx::new(ro.ctx, ClientFlavor::None, Expect::SingleStatement)
                .with_known_modes(ro.ctx.modes);
            let g = ro.s.run_context().await.1.expect("a context generation");
            let prepares = if pg {
                None
            } else {
                Some(prepare_count(&mut side, id).await)
            };
            let cmd = explain_command(
                &join,
                ExplainMode::Plan,
                &ro_ctx,
                &ExplainOptions::new(Actor::Human, OpenTx::None, g),
            )
            .unwrap_or_else(|e| panic!("{id}: the read-only plan is refused: {e:?}"));
            let plan = send(&ro, cmd).await;
            assert!(plan.tree().is_some(), "{id}: read-only: {plan:?}");
            if let Some(before) = prepares {
                let after = prepare_count(&mut side, id).await;
                assert!(
                    after > before,
                    "{id}: the EXPLAIN was prepared ({before} → {after})"
                );
            }
            assert_eq!(ro.snap().tx.status, TxStatus::Idle, "{id}: the guard ended");
            ro.shutdown().await;
        }

        // ANALYZE of the read, where the dialect has it.
        let analyzed = match explain_command(&join, ExplainMode::Analyze, &ctx, &opts) {
            Ok(cmd) => {
                assert!(cmd.enveloped(), "{id}");
                let plan = send(&console, cmd).await;
                assert_envelope_closed(&console, &lock).await;
                let tree = plan
                    .tree()
                    .unwrap_or_else(|| panic!("{id}: not normalized: {plan:?}"));
                let root = tree.node(tree.root());
                assert!(root.actual().is_some(), "{id}: the root ran: {root:?}");
                assert!(tree.timings().is_some(), "{id}: actual times");
                let expected = if pg {
                    PlanFormat::PgJson
                } else {
                    PlanFormat::MySqlTree
                };
                assert_eq!(tree.format(), expected, "{id}");
                format!("{} nodes", tree.len())
            }
            Err(ExplainRefusal::Unsupported { dialect, .. }) => {
                let old_mysql = dialect == DialectId::MySql
                    && console
                        .version
                        .as_ref()
                        .is_none_or(|v| (v.major, v.minor, v.patch) < (8, 0, 18));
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
            let got = explain_command(&write, ExplainMode::Analyze, &ctx, &opts);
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

        // R-M5-39: the plain EXPLAIN of bounded DML, in its envelope, changes nothing.
        let dml_versions = console.version.as_ref().is_some_and(|v| match line.engine {
            DbmsKind::Postgres => true,
            DbmsKind::MySql => v.major >= 8,
            DbmsKind::MariaDb => (v.major, v.minor) >= (10, 6),
            _ => false,
        });
        let mut dml_plans = 0;
        for dml in [
            format!("INSERT INTO {w} (b) VALUES ('n')"),
            format!("UPDATE {w} SET b = 'm' WHERE id = 1"),
            format!("DELETE FROM {w} WHERE id = 1"),
        ] {
            match explain_command(&dml, ExplainMode::Plan, &ctx, &opts) {
                Ok(cmd) => {
                    assert!(
                        dml_versions,
                        "{id}: `{dml}` built outside R-M5-39's versions"
                    );
                    assert!(cmd.enveloped(), "{id}");
                    let plan = send(&console, cmd).await;
                    assert_envelope_closed(&console, &lock).await;
                    assert!(plan.tree().is_some(), "{id}: `{dml}`: {plan:?}");
                    dml_plans += 1;
                }
                Err(e) => {
                    assert!(!dml_versions, "{id}: `{dml}` refused: {e:?}");
                }
            }
        }
        assert_eq!(
            side.count(&format!("SELECT COUNT(*) FROM {w}")).await,
            1,
            "{id}"
        );
        assert_eq!(
            side.scalar(&format!("SELECT b FROM {w} WHERE id = 1"))
                .await,
            "k",
            "{id}"
        );
        assert_eq!(
            side.count(&format!("SELECT COUNT(*) FROM {log}")).await,
            0,
            "{id}: no trigger fired"
        );
        if pg {
            assert_eq!(
                side.scalar(&format!(
                    "SELECT last_value || '/' || is_called FROM {w}_id_seq"
                ))
                .await,
                seq,
                "{id}: the sequence did not move"
            );
        }
        assert_no_lock_held(&mut side, line.engine, &w).await;

        fact!(
            "HV-FACT t47a target={id} plan_nodes={} plan_format={:?} analyze={analyzed} analyze_writes=refused dml_plans={dml_plans} rows_unchanged=true trigger_log=0 locks_released=true",
            tree.len(),
            tree.format()
        );
        record.add(
            line,
            console.version.as_ref(),
            "explain plan, analyze and plain DML in the envelope",
            &format!(
                "plan {} nodes, analyze {analyzed}, dml plans {dml_plans}",
                tree.len()
            ),
        );
        console.shutdown().await;
        for name in [&w, &log, &u, &t] {
            side.batch(&format!("DROP TABLE {name}")).await;
        }
        if pg {
            side.batch(&format!("DROP FUNCTION {log}_f()")).await;
        }
        side.close().await;
    }
    assert_every_line_ran(&record, &lines);
    record.write("t47a-explain");
}
