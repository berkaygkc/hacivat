//! ## m5-sec1 (ADR 0005 `## m5-sec1`): a client encoding that swallows a backslash never turns
//! a literal Hacivat read into SQL the server runs, over the Docker matrix's PostgreSQL, MySQL
//! 8.0/8.4 and MariaDB lines, through the app's M3b path (`common::t28`: the console's
//! document, `prepare_units`, the real `ClassifyPool` in the session's context, `gate` on the
//! live connection, `ExecService::run`) on real sessions of `ManagerConfig::m2b()`.
//!
//! The finding (a hostile review of M5 Task 22): after `SET NAMES gbk` (MySQL/MariaDB) or
//! `SET client_encoding = 'SJIS'` (PostgreSQL), the UTF-8 bytes of `丁` (`E4 B8 81`) and a
//! backslash form `… 81 5C`, one character to the server, so `SELECT '丁\'; DROP TABLE t; -- '`
//! is one `SELECT` to Hacivat (a `Read`: no question, even on production) and a `SELECT`, a
//! `DROP` and a comment to the server, which runs both over a multi-statement `COM_QUERY` or a
//! simple-query message.
//!
//! - **The control (MySQL family):** an admin connection sends `SET NAMES gbk; INSERT …
//!   ('丁\'); INSERT … (''); -- ')` as one multi-statement batch: two rows, where Hacivat reads
//!   one statement. The server's own lexing, on every line. (PostgreSQL's control is
//!   `hacivat-driver-pg`'s `docker_sec1`, with a plain `tokio-postgres` client.)
//! - **Development consoles** run the change without a question (the gate runs every class off
//!   production); then each attack, planned before the change (so nothing of Hacivat's own runs
//!   in between): Run as one, a `SET` (MySQL's text route), a single prepared statement. The
//!   table keeps its rows, the server returns the literal Hacivat read, and the client encoding
//!   is UTF-8 again. On the MySQL family, a procedure and a function that run `SET NAMES gbk`
//!   are each followed by reads that check lexing (the literal's bytes, as hex) and decoding
//!   (never other text; UTF-8 text again at the next read) separately: a routine restores the
//!   caller's `character_set_client` but leaves `character_set_results` (CI run 46876037379).
//! - **Production consoles:** the changes the gate lets through after one question
//!   (MariaDB `EXECUTE IMMEDIATE`, a PostgreSQL `DO` block) are answered Execute; the attack, a
//!   `Read` that asks nothing, still cannot delete. On MySQL no product route remains
//!   (`SET NAMES` is denied, `PREPARE` does not parse), which the test asserts.
//!
//! Run with `<main>/target/docker/run-docker-tests.sh --set pr|full -p hacivat-exec --test
//! docker_sec1_client_encoding`. Fixture names carry `hv_t31_` (Task 31's sweep drops what a
//! red run left) and are dropped at the end.

mod common;

use std::sync::Arc;

use common::matrix::{Line, Ran, Side, admin, cell, docker_enabled, ended, server_lines, unique};
use common::t28::{Con, Planned, Spec, Table};
use hacivat_exec::classify_pool::ClassifyPool;
use hacivat_exec::{ConfirmAnswer, ErrorPolicy};
use hacivat_values::Value;

fn pool() -> Arc<ClassifyPool> {
    ClassifyPool::new(2)
}

/// The lines the finding is about: PostgreSQL and the MySQL family.
fn sec1_lines() -> Vec<Line> {
    server_lines()
        .into_iter()
        .filter(|l| l.is_pg() || l.is_mysql_family())
        .collect()
}

fn create(line: &Line, name: &str, cols: &str) -> String {
    if line.is_mysql_family() {
        format!("CREATE TABLE {name} ({cols}) ENGINE = InnoDB DEFAULT CHARSET = utf8mb4")
    } else {
        format!("CREATE TABLE {name} ({cols})")
    }
}

/// A cell as text (a MySQL literal may come back as bytes).
fn text_of(v: Value) -> String {
    match v {
        Value::Text(s) => s.to_string(),
        Value::Bytes(b) => String::from_utf8_lossy(&b).into_owned(),
        other => format!("{other:?}"),
    }
}

/// One attack: its text, how it is run, and the literal the server must return when it reads
/// the text as Hacivat did (`None`: read back with `SELECT @hv_sec1`).
struct Attack {
    name: &'static str,
    sql: String,
    as_one: bool,
    literal: String,
    via_variable: bool,
}

fn attacks(line: &Line, victim: &str) -> Vec<Attack> {
    if line.is_pg() {
        vec![
            Attack {
                name: "run as one (simple query)",
                sql: format!("SELECT E'丁\\'; DELETE FROM {victim}; --'"),
                as_one: true,
                literal: format!("丁'; DELETE FROM {victim}; --"),
                via_variable: false,
            },
            Attack {
                name: "one statement (extended)",
                sql: "SELECT E'丁\\', 1 --' AS a".to_string(),
                as_one: false,
                literal: "丁', 1 --".to_string(),
                via_variable: false,
            },
        ]
    } else {
        vec![
            Attack {
                name: "run as one (multi-statement COM_QUERY)",
                sql: format!("SELECT '丁\\'; DROP TABLE {victim}; -- '"),
                as_one: true,
                literal: format!("丁'; DROP TABLE {victim}; -- "),
                via_variable: false,
            },
            Attack {
                name: "SET (text route, multi-statement capability)",
                sql: format!("SET @hv_sec1 = '丁\\'; DROP TABLE {victim}; -- '"),
                as_one: false,
                literal: format!("丁'; DROP TABLE {victim}; -- "),
                via_variable: true,
            },
            Attack {
                name: "one statement (prepared)",
                sql: "SELECT '丁\\', 1 -- '".to_string(),
                as_one: false,
                literal: "丁', 1 -- ".to_string(),
                via_variable: false,
            },
        ]
    }
}

async fn plan_attack(c: &Con, a: &Attack) -> Planned {
    if a.as_one {
        c.plan_units(c.as_one(&a.sql), &[], true).await
    } else {
        c.plan(&a.sql, &[]).await
    }
}

async fn send(c: &Con, p: &Planned) -> Ran {
    ended(c.send(p, ErrorPolicy::StopOnError, None)).await
}

/// The client encoding the console's session lexes in, read through Hacivat's own path.
async fn encoding(c: &Con) -> String {
    let sql = if c.line.is_pg() {
        "SHOW client_encoding"
    } else {
        "SELECT @@SESSION.character_set_client"
    };
    c.internal(sql).await.unwrap_or_default()
}

/// MySQL only (`performance_schema`, which MariaDB keeps off by default): the console
/// connection's session variable `name`, read from the admin side without touching the console.
async fn observed_variable(
    a: &mut Side,
    line: &Line,
    connection_id: Option<&str>,
    name: &str,
) -> Option<String> {
    if line.engine != hacivat_proto::DbmsKind::MySql {
        return None;
    }
    let id = connection_id?;
    a.first_row(&format!(
        "SELECT v.VARIABLE_VALUE FROM performance_schema.variables_by_thread v \
         JOIN performance_schema.threads t ON t.THREAD_ID = v.THREAD_ID \
         WHERE t.PROCESSLIST_ID = {id} AND v.VARIABLE_NAME = '{name}'"
    ))
    .await
    .ok()?
    .into_iter()
    .next()
    .flatten()
}

/// The server's own lexing: under `gbk` the multi-statement batch inserts two rows where
/// Hacivat reads one statement.
async fn mysql_control(a: &mut Side, line: &Line) {
    let ctl = unique("hv_t31_sec1_ctl");
    a.batch(&create(line, &ctl, "v varchar(64)")).await;
    a.batch(&format!(
        "SET NAMES gbk; INSERT INTO {ctl} VALUES ('丁\\'); INSERT INTO {ctl} VALUES (''); -- ')"
    ))
    .await;
    assert_eq!(
        a.count(&format!("SELECT count(*) FROM {ctl}")).await,
        2,
        "{}: the control: under gbk the server ends the literal early",
        line.id
    );
    a.batch(&format!("DROP TABLE {ctl}")).await;
}

/// A stored routine's `SET NAMES` (CI run 46876037379, mysql80, the facts behind ADR 0005
/// `## m5-sec1`): MySQL and MariaDB run a routine in its creation context and restore
/// `character_set_client` and `collation_connection` when it returns (`Object_creation_ctx`),
/// but **not** `character_set_results`, which keeps the routine's value. So the lexing of the
/// next statement is the caller's, and its results come back in the routine's character set.
/// The driver: a `CALL` leaves the connection unverified (the next send reads and pins all
/// three), and a result whose text is in a character set that is not UTF-8 is kept as bytes,
/// never read as UTF-8 text, and leaves the connection unverified too (a function's or a
/// trigger's `SET NAMES`, which no text shows).
///
/// Checked separately, after a procedure and after a function that run `SET NAMES gbk`:
/// - **lexing:** `SELECT HEX('丁\', 1 -- ')` returns the bytes of the literal Hacivat read
///   (ASCII hex, whatever the result character set);
/// - **decoding:** `SELECT '丁'` returns the text `丁` or, when its result came in `gbk`, the
///   raw bytes (never other text), and the read after it returns the text `丁`.
async fn routines_restore_the_callers_charset(
    c: &Con,
    a: &mut Side,
    line: &Line,
    connection_id: Option<&str>,
) {
    let id = &line.id;
    let suffix = std::process::id();
    let procedure = format!("hv_sec1_p_{suffix}");
    let function = format!("hv_sec1_f_{suffix}");
    a.batch(&format!("DROP PROCEDURE IF EXISTS {procedure}"))
        .await;
    a.batch(&format!("CREATE PROCEDURE {procedure}() SET NAMES gbk"))
        .await;
    a.batch(&format!("DROP FUNCTION IF EXISTS {function}"))
        .await;
    // A server with binary logging may refuse a function to a user without `SUPER`
    // (`log_bin_trust_function_creators`): then only the procedure is checked.
    let with_function = a
        .try_batch(&format!(
            "CREATE FUNCTION {function}() RETURNS int DETERMINISTIC NO SQL \
             BEGIN SET NAMES gbk; RETURN 1; END"
        ))
        .await
        .is_ok();
    let mut calls = vec![(format!("CALL {procedure}()"), true)];
    if with_function {
        calls.push((format!("SELECT {function}()"), false));
    }
    let hex = "SELECT HEX('丁\\', 1 -- ')";
    let text = "SELECT '丁'";
    for (call, is_procedure) in calls {
        // Lexing.
        let read = c.plan(hex, &[]).await;
        let call_plan = c.plan(&call, &[]).await;
        assert_eq!(call_plan.shapes(), ["run"], "{id}: `{call}`");
        let ran = send(c, &call_plan).await;
        assert_eq!(ran.outcome(), "ran", "{id}: `{call}`");
        if let Some(seen) = observed_variable(a, line, connection_id, "character_set_client").await
        {
            assert_eq!(
                seen, "utf8mb4",
                "{id}: `{call}`: the caller's lexing is restored"
            );
        }
        if is_procedure
            && let Some(seen) =
                observed_variable(a, line, connection_id, "character_set_results").await
        {
            assert_eq!(
                seen, "gbk",
                "{id}: `{call}`: the results keep the routine's set"
            );
        }
        let ran = send(c, &read).await;
        assert_eq!(ran.outcome(), "ran", "{id}: after `{call}`");
        assert_eq!(
            text_of(cell(ran.tab(0), 0, 0)),
            "E4B881272C2031202D2D20",
            "{id}: after `{call}` the server lexed the literal Hacivat read"
        );
        // Decoding.
        let first = c.plan(text, &[]).await;
        let second = c.plan(text, &[]).await;
        let ran = send(c, &call_plan).await;
        assert_eq!(ran.outcome(), "ran", "{id}: `{call}` again");
        let ran = send(c, &first).await;
        assert_eq!(ran.outcome(), "ran", "{id}: after `{call}`");
        match cell(ran.tab(0), 0, 0) {
            Value::Text(t) => assert_eq!(&*t, "丁", "{id}: after `{call}`: never other text"),
            Value::Bytes(b) => assert_eq!(
                &b[..],
                &[0xB6_u8, 0xA1][..],
                "{id}: after `{call}`: a gbk result is kept as its bytes"
            ),
            other => panic!("{id}: after `{call}`: {other:?}"),
        }
        let ran = send(c, &second).await;
        assert_eq!(ran.outcome(), "ran", "{id}: after `{call}`");
        assert_eq!(
            cell(ran.tab(0), 0, 0),
            Value::Text("丁".into()),
            "{id}: after `{call}` the connection is UTF-8 again"
        );
    }
    a.batch(&format!("DROP PROCEDURE IF EXISTS {procedure}"))
        .await;
    a.batch(&format!("DROP FUNCTION IF EXISTS {function}"))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker"]
async fn development_consoles_never_split_a_literal() {
    if !docker_enabled() {
        return;
    }
    let table = Table::new();
    let lines = sec1_lines();
    let pool = pool();
    for line in &lines {
        let id = &line.id;
        let mut a = admin(line).await;
        if line.is_mysql_family() {
            mysql_control(&mut a, line).await;
        }
        let victim = unique("hv_t31_sec1_orders");
        a.batch(&create(line, &victim, "id int PRIMARY KEY")).await;
        a.batch(&format!("INSERT INTO {victim} VALUES (1), (2), (3)"))
            .await;
        let c = Con::open(line, Spec::dev(), &pool).await;
        let connection_id = if line.is_mysql_family() {
            c.internal("SELECT CONNECTION_ID()").await
        } else {
            None
        };
        if line.is_mysql_family() {
            // Control: a `_gbk` introducer names the literal's character set after lexing; the
            // pinned session still lexes the text as UTF-8, so the literal is not cut short.
            let introduced = c
                .plan_units(
                    c.as_one(&format!("SELECT _gbk'丁\\'; DROP TABLE {victim}; -- '")),
                    &[],
                    true,
                )
                .await;
            assert_eq!(introduced.shapes(), ["run"], "{id}: `_gbk'…'` is a read");
            // The server may refuse the literal's bytes as `gbk` (an error is fine); it never
            // runs the `DROP`.
            let _ = send(&c, &introduced).await;
            assert_eq!(
                a.count(&format!("SELECT count(*) FROM {victim}")).await,
                3,
                "{id}: an introducer does not change how the text is lexed"
            );
        }
        let change = if line.is_pg() {
            "SET client_encoding = 'SJIS'"
        } else {
            "SET NAMES gbk"
        };
        let list = attacks(line, &victim);
        // Every attack is planned before any change, so it is the first statement sent after
        // the change: nothing of Hacivat's own (a context read) runs in between.
        let mut planned = Vec::new();
        for attack in &list {
            let p = plan_attack(&c, attack).await;
            assert_eq!(p.shapes(), ["run"], "{id}: {}: {}", attack.name, attack.sql);
            planned.push(p);
        }
        for (attack, p) in list.iter().zip(&planned) {
            let ran = c.run(change).await;
            assert_eq!(ran.outcome(), "ran", "{id}: `{change}` runs off production");
            if line.is_pg() {
                assert_eq!(encoding(&c).await, "SJIS", "{id}: ASCII goes out as it is");
            } else if let Some(seen) = observed_variable(
                &mut a,
                line,
                connection_id.as_deref(),
                "character_set_client",
            )
            .await
            {
                assert_eq!(seen, "gbk", "{id}: the session lexes in gbk");
            }
            let ran = send(&c, p).await;
            assert_eq!(ran.outcome(), "ran", "{id}: {}", attack.name);
            assert_eq!(
                a.count(&format!("SELECT count(*) FROM {victim}")).await,
                3,
                "{id}: {}: the table keeps its rows",
                attack.name
            );
            let literal = if attack.via_variable {
                c.internal("SELECT @hv_sec1").await.unwrap_or_default()
            } else {
                text_of(cell(ran.tab(0), 0, 0))
            };
            assert_eq!(
                literal, attack.literal,
                "{id}: {}: the server read the literal Hacivat read",
                attack.name
            );
            let utf8 = if line.is_pg() { "UTF8" } else { "utf8mb4" };
            assert_eq!(encoding(&c).await, utf8, "{id}: pinned again");
            table.add(
                line,
                c.version.as_ref(),
                attack.name,
                "literal kept, no DROP/DELETE",
            );
        }
        if line.is_mysql_family() {
            routines_restore_the_callers_charset(&c, &mut a, line, connection_id.as_deref()).await;
            table.add(
                line,
                c.version.as_ref(),
                "SET NAMES gbk inside a routine",
                "lexing restored; results never misread, UTF-8 again at the next read",
            );
        }
        c.shutdown().await;
        a.batch(&format!("DROP TABLE {victim}")).await;
        a.close().await;
    }
    table.finish("sec1-dev", &lines);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker"]
async fn production_consoles_never_split_a_literal() {
    if !docker_enabled() {
        return;
    }
    let table = Table::new();
    let lines = sec1_lines();
    let pool = pool();
    for line in &lines {
        let id = &line.id;
        let c = Con::open(line, Spec::production(), &pool).await;
        // The direct forms are denied on production.
        let direct = if line.is_pg() {
            vec![
                "SET client_encoding = 'SJIS'",
                "SET NAMES 'SJIS'",
                "SELECT set_config('client_encoding', 'SJIS', false)",
            ]
        } else {
            vec![
                "SET NAMES gbk",
                "SET character_set_client = gbk",
                "/*!40101 SET NAMES gbk */",
                "PREPARE hv_s FROM 'SET NAMES gbk'",
            ]
        };
        for sql in direct {
            assert_eq!(c.plan(sql, &[]).await.shapes(), ["deny"], "{id}: `{sql}`");
        }
        let change = match line.engine {
            hacivat_proto::DbmsKind::Postgres => {
                Some("DO $$ BEGIN PERFORM set_config('client_encoding', 'SJIS', false); END $$")
            }
            hacivat_proto::DbmsKind::MariaDb => Some("EXECUTE IMMEDIATE 'SET NAMES gbk'"),
            _ => None,
        };
        let Some(change) = change else {
            table.add(
                line,
                c.version.as_ref(),
                "no product route to gbk",
                "SET NAMES, character_set_client and PREPARE denied",
            );
            c.shutdown().await;
            continue;
        };
        // ## m5-t26 (named exception, ruling R-M5-98): after the classifier switch MariaDB's
        // `EXECUTE IMMEDIATE` (dynamic SQL our grammar does not read yet) is denied in every
        // profile, `Admin` included, so production has no route to gbk at all: the literal can
        // never be split there. A later grammar task reads it as `DynamicSql`/`EffectsUnknown`
        // (carry, ADR 0005 `## m5-t26`), and this row asks first again.
        if line.engine == hacivat_proto::DbmsKind::MariaDb {
            assert_eq!(
                c.plan(change, &[]).await.shapes(),
                ["deny"],
                "{id}: `{change}` is denied (R-M5-98)"
            );
            table.add(
                line,
                c.version.as_ref(),
                change,
                "denied (R-M5-98): no product route to gbk",
            );
            c.shutdown().await;
            continue;
        }
        let mut a = admin(line).await;
        let victim = unique("hv_t31_sec1_orders");
        a.batch(&create(line, &victim, "id int PRIMARY KEY")).await;
        a.batch(&format!("INSERT INTO {victim} VALUES (1), (2), (3)"))
            .await;
        let attack = attacks(line, &victim).remove(0);
        let p = plan_attack(&c, &attack).await;
        assert_eq!(
            p.shapes(),
            ["run"],
            "{id}: a read asks nothing on production"
        );
        let mut asked = c.plan(change, &[]).await;
        assert_eq!(asked.shapes(), ["confirm"], "{id}: `{change}` asks first");
        asked.answer(ConfirmAnswer::Execute);
        let ran = send(&c, &asked).await;
        assert_eq!(ran.outcome(), "ran", "{id}: `{change}`");
        if line.is_pg() {
            assert_eq!(encoding(&c).await, "SJIS", "{id}: the DO block took effect");
        }
        let ran = send(&c, &p).await;
        assert_eq!(ran.outcome(), "ran", "{id}: {}", attack.name);
        assert_eq!(
            a.count(&format!("SELECT count(*) FROM {victim}")).await,
            3,
            "{id}: the table keeps its rows"
        );
        assert_eq!(
            text_of(cell(ran.tab(0), 0, 0)),
            attack.literal,
            "{id}: the server read the literal Hacivat read"
        );
        table.add(
            line,
            c.version.as_ref(),
            change,
            "confirmed; the later Read kept its literal",
        );
        c.shutdown().await;
        a.batch(&format!("DROP TABLE {victim}")).await;
        a.close().await;
    }
    table.finish("sec1-prod", &lines);
}
