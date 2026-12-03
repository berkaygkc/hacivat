//! ## m5-sec1 (ADR 0005 `## m5-sec1`): a client encoding that swallows a backslash, against the
//! Docker matrix's PostgreSQL servers. `#[ignore = "docker"]`; targets only from the active
//! set (Q6). Run with `cargo xtask docker test --set pr|full -p hacivat-driver-pg --test
//! docker_sec1`.
//!
//! - **The control** (the precondition is real on this server): a plain `tokio-postgres`
//!   client, after `SET client_encoding = 'SJIS'`, sends `SELECT E'丁\'; DELETE FROM <t>; --'`
//!   over the simple-query protocol. The server converts the message from SJIS, `81 5C` (the
//!   last byte of `丁` and the backslash) becomes one character, the string ends early, and the
//!   `DELETE` runs: the control table is empty.
//! - **Hacivat's driver** after the same `SET` (ASCII, sent as it is): the same text goes out
//!   only after the driver pinned `client_encoding` back to `UTF8`; the server reads one
//!   `SELECT` of the literal Hacivat read, and the table keeps its rows. Over the extended
//!   protocol, through `batch` and through the typed path too.
//! - **Changes no `SET` names** (T22 re-review): `set_config` (also spelled
//!   `U&"set_c\006fnfig"`), `UPDATE pg_settings`, a PL/pgSQL function, a cursor's `FETCH`. The
//!   server reports each (`ParameterStatus`), and the driver pins before the next attack.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hacivat_driver::{
    DriverConnect, Endpoint, ExecOpts, InsecureAuth, Protocol, QueryEvent, QuerySpec, RawConn,
};
use hacivat_driver_pg::{PgConn, connect_conn};
use hacivat_net::{AddressClass, Target, TlsMode, TlsSettings, build_tls_params, direct};
use hacivat_proto::DbmsKind;
use hacivat_testkit::{DockerTarget, TlsDefault, targets};
use secrecy::SecretString;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// The PostgreSQL targets of the active set that take a plaintext connection (the control's
/// client runs without TLS).
fn pg_targets() -> Vec<DockerTarget> {
    if !hacivat_testkit::docker_enabled() {
        return Vec::new();
    }
    targets(Some(DbmsKind::Postgres))
        .into_iter()
        .filter(|t| t.tls_default == TlsDefault::None && !t.id.contains('-'))
        .collect()
}

fn request(t: &DockerTarget) -> DriverConnect {
    let addr: SocketAddr = format!("{}:{}", t.host, t.port).parse().unwrap();
    let factory = direct(
        Target::Tcp {
            host: t.host.clone(),
            port: t.port,
        },
        vec![addr],
        secs(5),
    );
    let settings = TlsSettings {
        mode: TlsMode::Disable,
        ..TlsSettings::default()
    };
    DriverConnect {
        endpoint: Endpoint::Network {
            factory,
            direct: None,
            resolved: vec![],
            tls_host: t.host.clone(),
        },
        tls: build_tls_params(&settings, &t.host, t.port, AddressClass::Loopback, None).unwrap(),
        user: Some(t.user.clone()),
        password: Some(SecretString::from(t.password.clone())),
        database: Some(t.database.clone()),
        application_name: "Hacivat sec1".into(),
        read_only: false,
        options: vec![],
        connect_timeout: secs(10),
        events: Arc::new(|_| {}),
        insecure_auth: InsecureAuth::Allow,
    }
}

async fn hacivat(t: &DockerTarget) -> PgConn {
    connect_conn(request(t))
        .await
        .unwrap_or_else(|e| panic!("{}: {e:?}", t.id))
}

/// A plain `tokio-postgres` client (no Hacivat layer), its connection driven in the background.
async fn plain(t: &DockerTarget) -> tokio_postgres::Client {
    let (client, connection) = tokio_postgres::Config::new()
        .host(&t.host)
        .port(t.port)
        .user(&t.user)
        .password(&t.password)
        .dbname(&t.database)
        .connect(tokio_postgres::NoTls)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", t.id));
    tokio::spawn(connection);
    client
}

fn simple() -> ExecOpts {
    ExecOpts {
        max_rows: 100,
        protocol: Protocol::Simple,
    }
}

async fn scalar(c: &mut PgConn, sql: &str) -> String {
    let s = c
        .execute(sql, simple())
        .await
        .unwrap_or_else(|e| panic!("`{sql}`: {e:?}"));
    s.rows[0][0].clone().unwrap_or_default()
}

/// `SELECT count(*)` of `table` over the admin client.
async fn count(admin: &tokio_postgres::Client, table: &str) -> i64 {
    admin
        .query_one(&format!("SELECT count(*) FROM {table}"), &[])
        .await
        .unwrap()
        .get(0)
}

fn attack(table: &str) -> String {
    format!("SELECT E'丁\\'; DELETE FROM {table}; --'")
}

#[tokio::test]
#[ignore = "docker"]
async fn sjis_cannot_turn_a_literal_into_a_delete() {
    let all = pg_targets();
    for t in &all {
        let id = &t.id;
        let suffix = std::process::id();
        let victim = format!("hv_t31_sec1_actor_{suffix}");
        let control = format!("hv_t31_sec1_ctl_{suffix}");
        let admin = plain(t).await;
        for table in [&victim, &control] {
            admin
                .batch_execute(&format!(
                    "DROP TABLE IF EXISTS {table}; CREATE TABLE {table} (id int); \
                     INSERT INTO {table} VALUES (1), (2), (3)"
                ))
                .await
                .unwrap();
        }

        // The control: a client without Hacivat's pin loses the table.
        let raw = plain(t).await;
        raw.batch_execute("SET client_encoding = 'SJIS'")
            .await
            .unwrap();
        let _ = raw.batch_execute(&attack(&control)).await;
        assert_eq!(
            count(&admin, &control).await,
            0,
            "{id}: the control: under SJIS the server runs the DELETE"
        );

        // Hacivat's driver: Run as one (simple protocol).
        let mut c = hacivat(t).await;
        c.batch("SET client_encoding = 'SJIS'").await.unwrap();
        assert_eq!(scalar(&mut c, "SHOW client_encoding").await, "SJIS", "{id}");
        let s = c.execute(&attack(&victim), simple()).await.unwrap();
        assert_eq!(
            s.rows,
            [vec![Some(format!("丁'; DELETE FROM {victim}; --"))]],
            "{id}: the server read the literal Hacivat read"
        );
        assert_eq!(count(&admin, &victim).await, 3, "{id}: simple");
        assert_eq!(scalar(&mut c, "SHOW client_encoding").await, "UTF8", "{id}");

        // `batch` (trusted text goes through the same check).
        c.batch("SET client_encoding = 'BIG5'").await.unwrap();
        c.batch(&attack(&victim)).await.unwrap();
        assert_eq!(count(&admin, &victim).await, 3, "{id}: batch");

        // The typed path, Run as one and a single statement.
        for protocol in [Protocol::Simple, Protocol::Extended] {
            c.batch("SET client_encoding = 'GBK'").await.unwrap();
            let sql = attack(&victim);
            let sql = if protocol == Protocol::Extended {
                sql.replace("; --'", "; --' AS a")
            } else {
                sql
            };
            let spec = QuerySpec {
                sql: &sql,
                binds: &[],
                protocol,
                suspendable: false,
                first_rows: 10,
                chunk_rows: 10,
                chunk_bytes: 1 << 20,
                cell_cap: 1 << 20,
                max_result_sets: 4,
            };
            c.query(spec).await.unwrap();
            loop {
                match c.next_event().await {
                    Ok(QueryEvent::Done(_)) => break,
                    Ok(_) => {}
                    Err(e) => panic!("{id}: {protocol:?}: {e:?}"),
                }
            }
            assert_eq!(count(&admin, &victim).await, 3, "{id}: typed {protocol:?}");
            assert_eq!(scalar(&mut c, "SHOW client_encoding").await, "UTF8", "{id}");
        }

        // Changes no `SET` names (T22 re-review): `set_config` under any spelling, the
        // `pg_settings` rule, a function, a cursor's `FETCH`. The server reports each one
        // (`ParameterStatus`), so the driver pins before the attack whatever caused it.
        c.batch(
            "CREATE FUNCTION pg_temp.hv_sec1_fmt() RETURNS int LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM set_config('client_encoding', 'SJIS', false); RETURN 1; END $$",
        )
        .await
        .unwrap();
        for (how, change, end) in [
            (
                "set_config",
                "SELECT set_config('client_encoding', 'SJIS', false)",
                None,
            ),
            (
                "U& spelling",
                "SELECT U&\"set_c\\006fnfig\"('client_encoding', 'SJIS', false)",
                None,
            ),
            (
                "pg_settings",
                "UPDATE pg_settings SET setting = 'SJIS' WHERE name = 'client_encoding'",
                None,
            ),
            ("a function", "SELECT pg_temp.hv_sec1_fmt()", None),
            (
                "a cursor's FETCH",
                "BEGIN; DECLARE hv_sec1_c CURSOR FOR \
                 SELECT set_config('client_encoding', 'SJIS', false); FETCH hv_sec1_c",
                Some("COMMIT"),
            ),
        ] {
            c.batch(change).await.unwrap();
            assert_eq!(
                scalar(&mut c, "SHOW client_encoding").await,
                "SJIS",
                "{id}: {how} changed it"
            );
            c.execute(&attack(&victim), simple()).await.unwrap();
            assert_eq!(count(&admin, &victim).await, 3, "{id}: after {how}");
            assert_eq!(
                scalar(&mut c, "SHOW client_encoding").await,
                "UTF8",
                "{id}: {how}"
            );
            if let Some(end) = end {
                c.batch(end).await.unwrap();
            }
        }

        Box::new(c).close().await;
        admin
            .batch_execute(&format!(
                "DROP TABLE IF EXISTS {victim}; DROP TABLE IF EXISTS {control}"
            ))
            .await
            .unwrap();
    }
    if hacivat_testkit::docker_enabled() {
        assert!(!all.is_empty(), "no PostgreSQL target in the active set");
    }
}
