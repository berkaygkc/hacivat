//! ## m5-sec1: the client character set the server lexes in (`hacivat_driver_mysql::charset`,
//! ADR 0005 `## m5-sec1`), against the scripted in-process server (`support`). No Docker; the
//! Docker half is `hacivat-exec`'s `docker_sec1_client_encoding`.
//!
//! - Every connection's setup pins `SET NAMES utf8mb4`, and so does `COM_RESET_CONNECTION`'s
//!   replay.
//! - Text sent over `COM_QUERY` (a `SET`, Run as one, the 1295 fallback, a `batch`) that may
//!   change the character set (`charset::may_change`: a byte outside ASCII or a word such a
//!   change needs) leaves the connection unverified; the next `execute`, `batch` or typed
//!   `query` reads `@@SESSION.character_set_client` first and pins it again unless it lexes as
//!   UTF-8, before anything of its own is sent. Other text, and every prepared statement, leave
//!   it verified (no read: it would reset `ROW_COUNT()` and the diagnostics, and take a one-shot
//!   `SET TRANSACTION`). A refused read is answered by the pin; a refused pin refuses the send.

#![allow(
    clippy::result_large_err,
    reason = "RawError is a fixed interface; one per failed call"
)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hacivat_driver::{ExecOpts, Protocol, QueryEvent, RawConn, RawErrorKind};
use hacivat_driver_mysql::MySqlConn;
use hacivat_driver_mysql::charset::{PIN_SQL, PROBE_SQL};
use hacivat_values::ValueRef;
use support::*;

/// The probe's answer, every one of the three variables `name`.
fn charset_row(name: &str) -> Vec<Step> {
    charsets_row(Some(name), Some(name), Some(name))
}

/// The probe's answer: `character_set_client`, `_connection`, `_results` (`None`: NULL).
fn charsets_row(
    client: Option<&str>,
    connection: Option<&str>,
    results: Option<&str>,
) -> Vec<Step> {
    let mut steps = header(&[
        text_col("@@SESSION.character_set_client"),
        text_col("@@SESSION.character_set_connection"),
        text_col("@@SESSION.character_set_results"),
    ]);
    steps.push(Step::Packet(text_row(&[
        client.map(str::as_bytes),
        connection.map(str::as_bytes),
        results.map(str::as_bytes),
    ])));
    steps.push(Step::Packet(terminator(AUTOCOMMIT, 0)));
    steps
}

/// A server whose session reads `charset` (or refuses the read, `None`); every prepared
/// statement is a column-less one that answers OK.
async fn server(charset: Option<&'static str>) -> (MySqlConn, Server, usize) {
    scripted(false, move |cmd| match cmd.code {
        COM_QUERY if cmd.text() == PROBE_SQL => Some(match charset {
            Some(name) => charset_row(name),
            None => packets(vec![err_packet(1227, "42000", "Access denied")]),
        }),
        // `EXECUTE` cannot be prepared: `ER_UNSUPPORTED_PS`, then text.
        COM_STMT_PREPARE if cmd.text().starts_with("EXECUTE") => {
            Some(packets(vec![err_packet(1295, "HY000", "not supported")]))
        }
        COM_STMT_PREPARE => Some(prepare_ok(&[], 0)),
        COM_STMT_EXECUTE => Some(packets(vec![ok_packet(0, AUTOCOMMIT, 0)])),
        _ => None,
    })
    .await
}

fn extended() -> ExecOpts {
    ExecOpts {
        max_rows: 10,
        protocol: Protocol::Extended,
    }
}

fn simple() -> ExecOpts {
    ExecOpts {
        max_rows: 10,
        protocol: Protocol::Simple,
    }
}

/// What the server received from `from` on: `Q:<text>` for a `COM_QUERY`, `P:<text>` for a
/// prepare, `X` for an execute, `R` for a reset (closes and pings left out).
fn sent(server: &Server, from: usize) -> Vec<String> {
    server.commands()[from..]
        .iter()
        .filter_map(|c| match c.code {
            COM_QUERY => Some(format!("Q:{}", c.text())),
            COM_STMT_PREPARE => Some(format!("P:{}", c.text())),
            COM_STMT_EXECUTE => Some("X".to_string()),
            COM_RESET_CONNECTION => Some("R".to_string()),
            _ => None,
        })
        .collect()
}

fn q(sql: &str) -> String {
    format!("Q:{sql}")
}

fn p(sql: &str) -> String {
    format!("P:{sql}")
}

/// Runs a typed query to its end.
async fn query_to_end(c: &mut MySqlConn, sql: &str) {
    c.query(spec(sql, false, 10)).await.unwrap();
    loop {
        match c.next_event().await {
            Ok(QueryEvent::Done(_)) => break,
            Ok(_) => {}
            Err(e) => panic!("next_event: {:?}", e.kind),
        }
    }
}

#[tokio::test]
async fn every_connection_and_every_reset_pins_utf8mb4() {
    let (mut c, server, setup) = server(Some("utf8mb4")).await;
    assert!(
        sent(&server, 0).contains(&q(PIN_SQL)),
        "{:?}",
        sent(&server, 0)
    );
    let at = server.count();
    c.reset().await.unwrap();
    assert_eq!(sent(&server, at), ["R".to_string(), q(PIN_SQL)]);
    // Nothing unverified: a statement goes out alone.
    let at = server.count();
    c.execute("SELECT 1", extended()).await.unwrap();
    assert_eq!(sent(&server, at), [p("SELECT 1"), "X".to_string()]);
    assert!(setup > 0);
}

/// The reviewer's path: a `SET` (sent as text) may have changed the character set; the next
/// statement is preceded by the read, and by the pin when the session reads `gbk`.
#[tokio::test]
async fn after_a_set_the_next_send_reads_and_pins_again() {
    let (mut c, server, setup) = server(Some("gbk")).await;
    c.execute("SET NAMES gbk", extended()).await.unwrap();
    assert_eq!(sent(&server, setup), [q("SET NAMES gbk")], "no read before");
    let at = server.count();
    c.execute("SELECT 1", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), q(PIN_SQL), p("SELECT 1"), "X".to_string()]
    );
    // Prepared statements leave it verified.
    let at = server.count();
    c.execute("SELECT 2", extended()).await.unwrap();
    assert_eq!(sent(&server, at), [p("SELECT 2"), "X".to_string()]);
}

#[tokio::test]
async fn a_utf8_session_is_read_but_not_pinned() {
    for name in ["utf8mb4", "utf8mb3", "utf8", "UTF8MB4"] {
        let (mut c, server, _) = server(Some(name)).await;
        c.execute("SET @a = 'ş'", extended()).await.unwrap();
        let at = server.count();
        c.execute("SELECT 1", extended()).await.unwrap();
        assert_eq!(
            sent(&server, at),
            [q(PROBE_SQL), p("SELECT 1"), "X".to_string()],
            "{name}"
        );
    }
}

#[tokio::test]
async fn every_other_answer_is_pinned() {
    for name in [
        "gbk", "big5", "sjis", "cp932", "gb18030", "latin1", "swe7", "",
    ] {
        let (mut c, server, _) = server(Some(name)).await;
        c.execute("SELECT '丁'; SELECT 2", simple()).await.unwrap();
        let at = server.count();
        c.execute("SELECT 1", extended()).await.unwrap();
        assert_eq!(
            sent(&server, at),
            [q(PROBE_SQL), q(PIN_SQL), p("SELECT 1"), "X".to_string()],
            "{name:?}"
        );
    }
}

/// Run as one (`Protocol::Simple`) and the typed path mark and check too; so does a typed
/// query after an `execute`.
#[tokio::test]
async fn the_typed_path_marks_and_checks() {
    let (mut c, server, setup) = server(Some("big5")).await;
    query_to_end(&mut c, "SET CHARACTER SET big5").await;
    assert_eq!(sent(&server, setup), [q("SET CHARACTER SET big5")]);
    let at = server.count();
    query_to_end(&mut c, "SELECT 1").await;
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), q(PIN_SQL), p("SELECT 1"), "X".to_string()]
    );
    // A typed Run as one marks; the `execute` after it checks.
    let mut one = spec("SELECT 'ş'; SELECT 2", false, 10);
    one.protocol = Protocol::Simple;
    c.query(one).await.unwrap();
    loop {
        if matches!(c.next_event().await, Ok(QueryEvent::Done(_)) | Err(_)) {
            break;
        }
    }
    let at = server.count();
    c.execute("SELECT 3", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), q(PIN_SQL), p("SELECT 3"), "X".to_string()]
    );
}

/// `batch` checks first and marks like any text.
#[tokio::test]
async fn batch_checks_and_marks() {
    let (mut c, server, setup) = server(Some("sjis")).await;
    c.batch("ROLLBACK").await.unwrap();
    c.batch("SET SESSION collation_connection = sjis_bin")
        .await
        .unwrap();
    assert_eq!(
        sent(&server, setup),
        [
            q("ROLLBACK"),
            q("SET SESSION collation_connection = sjis_bin")
        ]
    );
    let at = server.count();
    c.batch("ROLLBACK").await.unwrap();
    c.batch("COMMIT").await.unwrap();
    c.execute("SELECT 1", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [
            q(PROBE_SQL),
            q(PIN_SQL),
            q("ROLLBACK"),
            q("COMMIT"),
            p("SELECT 1"),
            "X".to_string()
        ]
    );
}

/// A read the server refuses is answered by the pin, which decides by itself: the statement
/// goes out after it. A pin the server refuses too refuses the send: the statement never goes
/// out, and the next send checks again.
#[tokio::test]
async fn a_refused_read_is_answered_by_the_pin() {
    let (mut c, server, _) = server(None).await;
    c.execute("SET NAMES gbk", extended()).await.unwrap();
    let at = server.count();
    c.execute("SELECT 1", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), q(PIN_SQL), p("SELECT 1"), "X".to_string()]
    );
}

#[tokio::test]
async fn a_refused_pin_refuses_the_send() {
    let armed = Arc::new(AtomicBool::new(false));
    let refuse = armed.clone();
    let (mut c, server, _) =
        scripted(false, move |cmd| match cmd.code {
            COM_QUERY if cmd.text() == PROBE_SQL => Some(charset_row("gbk")),
            COM_QUERY if cmd.text() == PIN_SQL && refuse.load(Ordering::SeqCst) => Some(packets(
                vec![err_packet(1115, "42000", "Unknown character set")],
            )),
            COM_STMT_PREPARE => Some(prepare_ok(&[], 0)),
            COM_STMT_EXECUTE => Some(packets(vec![ok_packet(0, AUTOCOMMIT, 0)])),
            _ => None,
        })
        .await;
    armed.store(true, Ordering::SeqCst);
    c.execute("SET NAMES gbk", extended()).await.unwrap();
    let at = server.count();
    let e = c.execute("SELECT 1", extended()).await.unwrap_err();
    assert_eq!(e.kind, RawErrorKind::Db);
    assert_eq!(vendor(&e), Some(1115));
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), q(PIN_SQL)],
        "the SELECT never went out"
    );
    let at = server.count();
    assert_eq!(
        c.query(spec("SELECT 1", false, 10)).await.unwrap_err().kind,
        RawErrorKind::Db
    );
    assert_eq!(sent(&server, at), [q(PROBE_SQL), q(PIN_SQL)]);
    let at = server.count();
    assert!(c.batch("COMMIT").await.is_err());
    assert_eq!(sent(&server, at), [q(PROBE_SQL), q(PIN_SQL)]);
}

/// The setup runs the pin first (before `SET SESSION TRANSACTION READ ONLY`), at connect and
/// in a reset's replay; a reset whose replay fails leaves the connection unverified, so the
/// next send checks.
#[tokio::test]
async fn the_pin_runs_first_and_a_failed_replay_stays_unverified() {
    let armed = Arc::new(AtomicBool::new(false));
    let refuse = armed.clone();
    let (mut c, server, _) = scripted(true, move |cmd| match cmd.code {
        COM_QUERY if cmd.text() == PROBE_SQL => Some(charset_row("utf8mb4")),
        COM_QUERY
            if cmd.text() == "SET SESSION TRANSACTION READ ONLY"
                && refuse.load(Ordering::SeqCst) =>
        {
            Some(packets(vec![err_packet(1227, "42000", "Access denied")]))
        }
        COM_STMT_PREPARE => Some(prepare_ok(&[], 0)),
        COM_STMT_EXECUTE => Some(packets(vec![ok_packet(0, AUTOCOMMIT, 0)])),
        _ => None,
    })
    .await;
    let setup: Vec<String> = sent(&server, 0)
        .into_iter()
        .filter(|s| s.starts_with("Q:SET "))
        .collect();
    assert_eq!(
        setup,
        [q(PIN_SQL), q("SET SESSION TRANSACTION READ ONLY")],
        "the pin runs first"
    );
    let at = server.count();
    c.reset().await.unwrap();
    assert_eq!(
        sent(&server, at),
        [
            "R".to_string(),
            q(PIN_SQL),
            q("SET SESSION TRANSACTION READ ONLY")
        ]
    );
    let at = server.count();
    c.execute("SELECT 1", extended()).await.unwrap();
    assert_eq!(sent(&server, at), [p("SELECT 1"), "X".to_string()]);
    armed.store(true, Ordering::SeqCst);
    assert!(c.reset().await.is_err(), "the replay failed");
    let at = server.count();
    c.execute("SELECT 2", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), p("SELECT 2"), "X".to_string()],
        "unverified after a failed replay"
    );
}

/// `EXECUTE` (a prepared `SET NAMES`, say) cannot be prepared: its text fallback marks.
#[tokio::test]
async fn the_1295_fallback_marks() {
    let (mut c, server, setup) = server(Some("gbk")).await;
    c.execute("EXECUTE s", extended()).await.unwrap();
    assert_eq!(sent(&server, setup), [p("EXECUTE s"), q("EXECUTE s")]);
    let at = server.count();
    query_to_end(&mut c, "SELECT 1").await;
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), q(PIN_SQL), p("SELECT 1"), "X".to_string()]
    );
    // The typed path's fallback too.
    query_to_end(&mut c, "EXECUTE s").await;
    let at = server.count();
    c.execute("SELECT 2", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), q(PIN_SQL), p("SELECT 2"), "X".to_string()]
    );
}

/// Text that cannot change the character set never pays for the read: a user variable, a
/// one-shot `SET TRANSACTION` (an autocommit read in between would take its characteristics),
/// ASCII Run as one, Hacivat's transaction statements.
#[tokio::test]
async fn other_text_never_reads() {
    let (mut c, server, setup) = server(Some("gbk")).await;
    c.execute("SET @a = 1", extended()).await.unwrap();
    c.execute("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE", extended())
        .await
        .unwrap();
    c.batch("START TRANSACTION").await.unwrap();
    c.execute("SELECT 1; SELECT 2", simple()).await.unwrap();
    c.batch("SET time_zone = '+00:00'").await.unwrap();
    query_to_end(&mut c, "SET @b = 2").await;
    c.batch("COMMIT").await.unwrap();
    c.execute("SELECT 3", extended()).await.unwrap();
    assert!(
        !sent(&server, setup).contains(&q(PROBE_SQL)),
        "{:?}",
        sent(&server, setup)
    );
}

/// The probe reads all three variables: a session whose client set is UTF-8 but whose
/// results (or connection) set is not, or whose results set is NULL (no conversion), is
/// pinned too.
#[tokio::test]
async fn every_one_of_the_three_must_be_utf8() {
    for (client, connection, results) in [
        (Some("utf8mb4"), Some("utf8mb4"), Some("gbk")),
        (Some("utf8mb4"), Some("latin1"), Some("utf8mb4")),
        (Some("utf8mb4"), Some("utf8mb4"), None),
        (Some("big5"), Some("utf8mb4"), Some("utf8mb4")),
    ] {
        let (mut c, server, _) = scripted(false, move |cmd| match cmd.code {
            COM_QUERY if cmd.text() == PROBE_SQL => Some(charsets_row(client, connection, results)),
            COM_STMT_PREPARE => Some(prepare_ok(&[], 0)),
            COM_STMT_EXECUTE => Some(packets(vec![ok_packet(0, AUTOCOMMIT, 0)])),
            _ => None,
        })
        .await;
        c.execute("SET NAMES gbk", extended()).await.unwrap();
        let at = server.count();
        c.execute("SELECT 1", extended()).await.unwrap();
        assert_eq!(
            sent(&server, at),
            [q(PROBE_SQL), q(PIN_SQL), p("SELECT 1"), "X".to_string()],
            "{client:?} {connection:?} {results:?}"
        );
    }
}

/// A `CALL` leaves the connection unverified (a routine's `SET NAMES` outlives it in
/// `character_set_results`), over `execute` and the typed path, prepared as it is.
#[tokio::test]
async fn a_call_marks() {
    let (mut c, server, setup) = server(Some("gbk")).await;
    c.execute("CALL p()", extended()).await.unwrap();
    assert_eq!(sent(&server, setup), [p("CALL p()"), "X".to_string()]);
    let at = server.count();
    query_to_end(&mut c, "CALL p()").await;
    // (`mysql_async` may execute its cached statement without preparing it again.)
    let typed = sent(&server, at);
    assert_eq!(typed[..2], [q(PROBE_SQL), q(PIN_SQL)], "{typed:?}");
    assert_eq!(typed.last().map(String::as_str), Some("X"), "{typed:?}");
    let at = server.count();
    c.execute("SELECT 1", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), q(PIN_SQL), p("SELECT 1"), "X".to_string()]
    );
}

/// A result whose text comes in another character set (a function's or a trigger's
/// `SET NAMES`, which no text shows) is never read as UTF-8 text: the typed path keeps the
/// bytes, `execute` refuses the summary, and either leaves the connection unverified.
#[tokio::test]
async fn a_result_in_another_character_set_is_never_read_as_utf8() {
    const GBK_CHINESE_CI: u16 = 28;
    let gbk_result = || {
        let mut steps = header(&[column_def("s", T_VAR_STRING, 0, GBK_CHINESE_CI, 40, 0)]);
        // `丁` in gbk; `你` (`C4 E3`) would even be valid UTF-8 prefix bytes elsewhere.
        steps.push(Step::Packet(text_row(&[Some(&[0xB6, 0xA1])])));
        steps.push(Step::Packet(terminator(AUTOCOMMIT, 0)));
        steps
    };
    let (mut c, server, _) = scripted(false, move |cmd| match cmd.code {
        COM_QUERY if cmd.text() == PROBE_SQL => Some(charset_row("utf8mb4")),
        COM_QUERY if cmd.text().starts_with("SELECT s") => Some(gbk_result()),
        COM_STMT_PREPARE => Some(prepare_ok(&[], 0)),
        COM_STMT_EXECUTE => Some(packets(vec![ok_packet(0, AUTOCOMMIT, 0)])),
        _ => None,
    })
    .await;
    let mut one = spec("SELECT s FROM t", false, 10);
    one.protocol = Protocol::Simple;
    c.query(one).await.unwrap();
    assert!(matches!(event(&mut c).await, QueryEvent::ResultStart(_)));
    let chunk = rows_of(event(&mut c).await);
    assert_eq!(chunk.cell(0, 0), ValueRef::Bytes(&[0xB6, 0xA1]));
    loop {
        if matches!(c.next_event().await, Ok(QueryEvent::Done(_)) | Err(_)) {
            break;
        }
    }
    let at = server.count();
    c.execute("SELECT 1", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), p("SELECT 1"), "X".to_string()]
    );
    // `execute`: refused, the next send checks.
    let e = c.execute("SELECT s FROM t", simple()).await.unwrap_err();
    assert_eq!(e.kind, RawErrorKind::Unsupported);
    let at = server.count();
    c.execute("SELECT 2", extended()).await.unwrap();
    assert_eq!(
        sent(&server, at),
        [q(PROBE_SQL), p("SELECT 2"), "X".to_string()]
    );
}

/// Collation IDs: the UTF-8 ones and `binary` are read as they are; every other classic ID is
/// another character set; MariaDB's `NO PAD` (1024 + n) and `uca1400` (2048–2559) IDs follow;
/// an ID nobody knows only makes the connection check again.
#[test]
fn collation_ids_by_character_set() {
    use hacivat_driver_mysql::decode::{ResultCharset as R, result_charset};
    for id in [
        33, 45, 46, 63, 76, 83, 192, 215, 223, 224, 247, 255, 309, 323, 1069, 1070, 2304,
    ] {
        assert_eq!(result_charset(id), R::Utf8, "{id}");
    }
    // big5, latin1, sjis, gbk, gbk_bin, ucs2_bin, cp932, gb18030, latin1 nopad (MariaDB).
    for id in [1, 8, 13, 28, 87, 90, 95, 248, 250, 1032] {
        assert_eq!(result_charset(id), R::Foreign, "{id}");
    }
    for id in [0, 324, 576, 1023, 1279, 2047, 2560, u16::MAX] {
        assert_eq!(result_charset(id), R::Unknown, "{id}");
    }
}
