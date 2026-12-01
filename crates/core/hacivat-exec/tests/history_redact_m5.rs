// ## m5-t48-redact
//! M5 Task 48 (PF-11; R-M5-36): the history redaction pass, end to end through the store. Dynamic
//! SQL bodies, Unicode-space separators, a lone CR in a psql meta line, `Bearer` and a tab, and
//! assignments to secret-named columns and settings never reach the history file (statement,
//! error message or parameter text), and the script workspace's spans cover what the history
//! masks (one scan, R-M4b-28).
//!
//! Fixture secrets are built from parts (R-C0-4); each is asserted absent from the database files.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hacivat_exec::HistoryOrigin;
use hacivat_exec::history::{SecretSpanKind, secret_spans};
use hacivat_exec::{HistoryConfig, HistoryQuery, HistoryRecord, HistoryStore, Outcome};
use hacivat_proto::ProfileId;
use hacivat_session::session::{RunId, TxMode};

/// A fixture secret, built from parts (R-C0-4).
fn fx(tag: &str) -> String {
    ["Hv", tag, "q", "z"].concat()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn rec(sql: &str, error: Option<String>, params: Option<String>) -> HistoryRecord {
    HistoryRecord {
        ts_start_ms: now_ms(),
        duration_ms: 7,
        profile: "00000000-0000-4000-8000-000000000001"
            .parse::<ProfileId>()
            .unwrap(),
        database: Some("db".into()),
        schema: Some("public".into()),
        console: 3,
        origin: HistoryOrigin::Console,
        statement_masked: Arc::from(sql),
        text_hash: [0; 32],
        fingerprint: 0,
        params_masked: params,
        outcome: if error.is_some() {
            Outcome::Failed
        } else {
            Outcome::Ok
        },
        rows_affected: None,
        rows_fetched: Some(1),
        error_code: error.as_ref().map(|_| "42601".to_owned()),
        error_message: error,
        tx_mode: TxMode::Auto,
        run: Some(RunId(9)),
        redacted: false,
    }
}

/// Every file of the database (the main file, the WAL and the shared memory).
fn db_bytes(path: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let p = PathBuf::from(format!("{}{suffix}", path.display()));
        if let Ok(b) = std::fs::read(&p) {
            out.extend(b);
        }
    }
    out
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// The M5 forms with their secret: (statement, secret, whether the save warning fires).
fn corpus() -> Vec<(String, String, bool)> {
    let s = fx("48s");
    vec![
        (
            format!("BEGIN EXECUTE IMMEDIATE 'CREATE USER u IDENTIFIED BY {s}'; END;"),
            s.clone(),
            true,
        ),
        (
            format!("PREPARE st FROM 'ALTER USER u IDENTIFIED BY ''{s}'''"),
            s.clone(),
            true,
        ),
        (
            format!("PREPARE st FROM 'CREATE USER u IDENTIFIED BY \\'{s}\\''"),
            s.clone(),
            true,
        ),
        (
            format!("DO $$ BEGIN EXECUTE 'SET app.api_token = ''{s}'''; END $$"),
            s.clone(),
            true,
        ),
        (format!("ALTER ROLE r PASSWORD\u{a0}'{s}'"), s.clone(), true),
        (
            format!("CREATE USER u IDENTIFIED\u{3000}BY\u{2009}{s}"),
            s.clone(),
            true,
        ),
        (format!("SET @pw\u{a0}:= '{s}'"), s.clone(), true),
        (format!("-- password\u{a0}{s}\nSELECT 1"), s.clone(), false),
        (format!("\\connect\rpassword={s}"), s.clone(), true),
        (format!("\\set pw\r{s}"), s.clone(), false),
        (
            format!("SELECT http_get('https://h', 'Authorization: Bearer\t{s}')"),
            s.clone(),
            true,
        ),
        (format!("UPDATE t SET dbpassword = '{s}'"), s.clone(), true),
        (format!("SET sslpassword TO '{s}'"), s.clone(), true),
        (
            format!("ALTER SYSTEM SET app.dbpassword = '{s}'"),
            s.clone(),
            true,
        ),
    ]
}

/// `masked` is `original` changed only inside `spans`: the text outside the spans' union
/// survives, in order, with only masks between its pieces.
fn changes_only_inside(
    original: &str,
    masked: &str,
    spans: &[(Range<usize>, SecretSpanKind)],
) -> bool {
    let mut union: Vec<Range<usize>> = spans.iter().map(|(r, _)| r.clone()).collect();
    union.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for r in union {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    let mut kept = Vec::new();
    let mut at = 0;
    for r in &merged {
        kept.push(&original[at..r.start]);
        at = r.end;
    }
    kept.push(&original[at..]);
    if kept.len() == 1 {
        return masked == original;
    }
    let (first, last) = (kept[0], kept[kept.len() - 1]);
    if masked.len() < first.len() + last.len()
        || !masked.starts_with(first)
        || !masked.ends_with(last)
    {
        return false;
    }
    let mut rest = &masked[first.len()..masked.len() - last.len()];
    for piece in &kept[1..kept.len() - 1] {
        match rest.find(piece) {
            Some(p) => rest = &rest[p + piece.len()..],
            None => return false,
        }
    }
    true
}

#[tokio::test]
async fn m5_secret_forms_never_reach_the_history_file() {
    for (sql, s, _) in corpus() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let store = HistoryStore::open(path.clone(), HistoryConfig::default())
            .await
            .expect("history opens");
        // The server echoes the statement in its error, and the parameter text quotes it.
        let error = Some(format!("syntax error at or near \"{s}\""));
        let params = Some(format!("$1 = '{s}'"));
        store
            .sink()
            .send(Arc::new(rec(&sql, error, params)))
            .await
            .unwrap();
        let mut hits = store
            .search(HistoryQuery {
                limit: 10,
                ..HistoryQuery::default()
            })
            .await
            .expect("search answers");
        assert_eq!(hits.len(), 1, "{sql:?}");
        let h = hits.pop().unwrap();
        let stored = &*h.record.statement_masked;
        assert!(h.record.redacted, "{sql:?}");
        assert!(!stored.contains(s.as_str()), "{sql:?} → {stored:?}");
        // The history changes the statement only inside the script workspace's spans.
        assert!(
            changes_only_inside(&sql, stored, &secret_spans(&sql)),
            "{sql:?} → {stored:?}: {:?}",
            secret_spans(&sql)
        );
        let error = h.record.error_message.as_deref().unwrap_or_default();
        assert!(!error.contains(s.as_str()), "{sql:?}: error {error:?}");
        let params = h.record.params_masked.as_deref().unwrap_or_default();
        assert!(!params.contains(s.as_str()), "{sql:?}: params {params:?}");
        store.shutdown(Duration::from_secs(2)).await;
        let bytes = db_bytes(&path);
        assert!(!bytes.is_empty());
        assert!(
            !contains(&bytes, &s),
            "{sql:?}: the secret is in the database file"
        );
    }
}

#[test]
fn m5_spans_cover_what_the_history_masks_and_warn_on_values() {
    for (sql, s, warns) in corpus() {
        let spans = secret_spans(&sql);
        for (at, _) in sql.match_indices(&s) {
            assert!(
                spans
                    .iter()
                    .any(|(r, _)| r.start <= at && at + s.len() <= r.end),
                "{sql:?}: {at} outside {spans:?}"
            );
        }
        let warned = spans
            .iter()
            .any(|(r, k)| *k != SecretSpanKind::Armed && sql[r.clone()].contains(&s));
        assert_eq!(warned, warns, "{sql:?}: {spans:?}");
    }
}

// ## m5-t48-redact (fix round 2, M6)
/// The error scrub reads a bounded window of a huge server message (4 times the 4 KiB cap plus
/// the longest secret), and a secret that crosses the cap is still removed whole.
#[tokio::test]
async fn a_huge_error_is_scrubbed_in_a_bounded_window() {
    let s = fx("48z");
    let sql = format!("ALTER ROLE r PASSWORD '{s}'");
    for at in [4_090usize, 4_094, 4_096, 20_000] {
        let mut error = "x".repeat(at);
        error.push(' ');
        error.push_str(&s);
        error.push(' ');
        error.push_str(&"y".repeat(8 << 20));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let store = HistoryStore::open(path.clone(), HistoryConfig::default())
            .await
            .expect("history opens");
        store
            .sink()
            .send(Arc::new(rec(&sql, Some(error), None)))
            .await
            .unwrap();
        let hits = store
            .search(HistoryQuery {
                limit: 10,
                ..HistoryQuery::default()
            })
            .await
            .expect("search answers");
        let kept = hits[0].record.error_message.clone().unwrap_or_default();
        assert!(kept.len() <= 4 << 10, "{at}: {}", kept.len());
        assert!(!kept.contains("Hv"), "{at}: a part of the secret is kept");
        store.shutdown(Duration::from_secs(2)).await;
        assert!(!contains(&db_bytes(&path), &s), "{at}");
    }
}
// ## m5-t48-redact
