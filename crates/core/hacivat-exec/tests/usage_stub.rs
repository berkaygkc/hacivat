//! ## m5-t01c-core: the completion-usage seam (R-M5-15) and the history file's first migration
//! (schema version 1 → 2, the `completion_usage` table). The migration's crash and rollback
//! cases are unit tests in `src/history/schema.rs` (they need the migration's internals).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hacivat_exec::history::usage::{self, UsageItem, UsageKind};
use hacivat_exec::{
    HistoryConfig, HistoryError, HistoryMeta, HistoryOrigin, HistoryQuery, HistoryStore,
};
use hacivat_proto::ProfileId;
use rusqlite::Connection;
use rusqlite::types::Value;
use sha2::{Digest, Sha256};

fn pid(n: u32) -> ProfileId {
    format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()
}

struct Tmp {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

fn tmp() -> Tmp {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.sqlite");
    Tmp { _dir: dir, path }
}

async fn open(path: &Path) -> Result<Arc<HistoryStore>, HistoryError> {
    HistoryStore::open(path.to_path_buf(), HistoryConfig::default()).await
}

fn user_version(c: &Connection) -> i64 {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

fn has_table(c: &Connection, name: &str) -> bool {
    c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        == 1
}

/// Every row of `history`, every column, by id.
fn history_rows(c: &Connection) -> Vec<Vec<Value>> {
    let mut st = c.prepare("SELECT * FROM history ORDER BY id").unwrap();
    let n = st.column_count();
    st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The history schema of M3b–M4b (`SCHEMA_VERSION = 1`), byte for byte as the M4b build
/// (`359d686b`, `history/schema.rs` `DDL`) wrote it; its SHA-256 is pinned below.
const M4B_DDL: &str = "
CREATE TABLE IF NOT EXISTS history(
  id INTEGER PRIMARY KEY,
  ts_start INTEGER,
  last_run_ts INTEGER,
  duration_ms INTEGER,
  data_source_id TEXT NOT NULL,
  database TEXT,
  schema TEXT,
  client_id INTEGER,
  file_path TEXT,
  origin TEXT,
  statement_text TEXT NOT NULL,
  search_key TEXT NOT NULL,
  text_hash BLOB NOT NULL,
  fingerprint BLOB,
  params_json TEXT,
  outcome TEXT,
  rows_affected INTEGER,
  rows_fetched INTEGER,
  error_code TEXT,
  error_message TEXT,
  error_key TEXT,
  tx_mode TEXT,
  run_count INTEGER NOT NULL DEFAULT 1,
  pinned INTEGER NOT NULL DEFAULT 0,
  redacted INTEGER NOT NULL DEFAULT 0,
  script_run_id INTEGER,
  UNIQUE(data_source_id, text_hash));
CREATE VIRTUAL TABLE IF NOT EXISTS history_fts USING fts5(
  search_key, error_key, content='history', content_rowid='id',
  tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS history_ai AFTER INSERT ON history BEGIN
  INSERT INTO history_fts(rowid, search_key, error_key)
    VALUES (new.id, new.search_key, new.error_key);
END;
CREATE TRIGGER IF NOT EXISTS history_ad AFTER DELETE ON history BEGIN
  INSERT INTO history_fts(history_fts, rowid, search_key, error_key)
    VALUES ('delete', old.id, old.search_key, old.error_key);
END;
CREATE TRIGGER IF NOT EXISTS history_au AFTER UPDATE OF search_key, error_key ON history BEGIN
  INSERT INTO history_fts(history_fts, rowid, search_key, error_key)
    VALUES ('delete', old.id, old.search_key, old.error_key);
  INSERT INTO history_fts(rowid, search_key, error_key)
    VALUES (new.id, new.search_key, new.error_key);
END;
CREATE INDEX IF NOT EXISTS history_ds_recent ON history(data_source_id, last_run_ts DESC);
CREATE INDEX IF NOT EXISTS history_fp ON history(fingerprint);
CREATE INDEX IF NOT EXISTS history_age ON history(pinned, last_run_ts);
";

/// Writes an M4b history file at `path` the way the M4b build opened a new one (incremental
/// auto-vacuum before the first table, WAL, the DDL and `user_version = 1` in one
/// transaction) with three statements of two profiles, one pinned, and closes it.
fn write_m4b_file(path: &Path, now_ms: i64) {
    assert_eq!(
        hex(&Sha256::digest(M4B_DDL.as_bytes())),
        "865e6179f3cc39cc61614086afed754be09f16255c2cce5ff7e73969b5b74713",
        "the fixture's DDL is not the M4b schema"
    );
    let c = Connection::open(path).unwrap();
    c.execute_batch("PRAGMA auto_vacuum = INCREMENTAL").unwrap();
    c.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
        .unwrap();
    c.execute_batch(&format!(
        "BEGIN IMMEDIATE; {M4B_DDL} PRAGMA user_version = 1; COMMIT;"
    ))
    .unwrap();
    for (i, (profile, text, pinned)) in [
        (1, "select * from müşteriler where şehir = 'İzmir'", 0),
        (1, "update orders set status = 'shipped' where id = 7", 1),
        (2, "select count(*) from orders", 0),
    ]
    .into_iter()
    .enumerate()
    {
        c.execute(
            "INSERT INTO history(ts_start, last_run_ts, duration_ms, data_source_id, database,
               schema, client_id, origin, statement_text, search_key, text_hash, fingerprint,
               outcome, rows_fetched, tx_mode, run_count, pinned)
             VALUES (?1, ?1, 5, ?2, 'db', 'public', 3, 'console', ?3, ?3, ?4, ?5, 'ok', 1,
               'auto', ?6, ?7)",
            rusqlite::params![
                now_ms - i64::try_from(i).unwrap() * 1000,
                pid(profile).to_string(),
                text,
                Sha256::digest(text.as_bytes()).to_vec(),
                vec![u8::try_from(i).unwrap(); 8],
                i64::try_from(i).unwrap() + 1,
                pinned,
            ],
        )
        .unwrap();
    }
    drop(c);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

// ## m5-t36-usage (F31): this test was `usage_stub_records_nothing` (Task 1c: the stub recorded
// nothing, `top` answered no items, `clear` answered 0). Task 36 wrote the bodies, so it now
// checks the opposite on a new v2 file: the uses are stored, ranked and cleared. The other
// behaviour tests (half-life, kind filter, private console, "do not record", clearing with the
// query history, byte-exact names) are in `tests/usage.rs`.
#[tokio::test]
async fn usage_is_recorded_ranked_and_cleared_in_a_new_history_file() {
    let t = tmp();
    let store = open(&t.path).await.expect("open");
    let meta = HistoryMeta {
        profile: pid(1),
        console: 1,
        private: false,
        origin: HistoryOrigin::Console,
    };
    let now = now_ms();
    for (kind, name) in [
        (UsageKind::Table, "public.customers"),
        (UsageKind::Column, "şehir"),
        (UsageKind::Keyword, "SELECT"),
        (UsageKind::Column, "şehir"),
    ] {
        let item = UsageItem {
            kind,
            name: Arc::from(name),
        };
        assert_eq!(usage::record(&store, &meta, item, now).await, Ok(()));
    }
    let top = usage::top(&store, pid(1), None, 10, now)
        .await
        .expect("top");
    let got: Vec<(UsageKind, &str, f64)> = top
        .iter()
        .map(|s| (s.item.kind, &*s.item.name, s.score))
        .collect();
    assert_eq!(
        got,
        [
            (UsageKind::Column, "şehir", 2.0),
            (UsageKind::Keyword, "SELECT", 1.0),
            (UsageKind::Table, "public.customers", 1.0),
        ]
    );
    let tables = usage::top(&store, pid(1), Some(UsageKind::Table), 10, now)
        .await
        .expect("top");
    assert_eq!(tables.len(), 1);
    assert_eq!(&*tables[0].item.name, "public.customers");
    assert_eq!(usage::top(&store, pid(2), None, 10, now).await, Ok(vec![]));
    store.shutdown(Duration::from_secs(5)).await;
    drop(store);
    // The rows are in the new file's v2 table: profile, kind, name, score, last use.
    {
        let c = Connection::open(&t.path).unwrap();
        assert_eq!(user_version(&c), 2);
        let rows: i64 = c
            .query_row("SELECT count(*) FROM completion_usage", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 3);
    }
    let store = open(&t.path).await.expect("reopen");
    assert_eq!(usage::clear(&store, Some(pid(1))).await, Ok(3));
    assert_eq!(usage::clear(&store, None).await, Ok(0));
    assert_eq!(usage::top(&store, pid(1), None, 10, now).await, Ok(vec![]));
    store.shutdown(Duration::from_secs(5)).await;
    assert_eq!(usage::HALF_LIFE_DAYS, 14);
}

#[tokio::test]
async fn usage_migration_adds_the_table_to_an_m4b_history_file() {
    let t = tmp();
    let now = now_ms();
    write_m4b_file(&t.path, now);
    let before = {
        let c = Connection::open(&t.path).unwrap();
        assert_eq!(user_version(&c), 1);
        assert!(!has_table(&c, "completion_usage"));
        history_rows(&c)
    };
    assert_eq!(before.len(), 3);

    let store = open(&t.path).await.expect("an M4b file opens");
    assert!(store.recovered_from().is_none(), "never set aside");
    // The M4b statements answer through this build: full text (Turkish-tolerant), pins, counts.
    let hits = store
        .search(HistoryQuery {
            text: Some("musteriler sehir".into()),
            ..HistoryQuery::default()
        })
        .await
        .expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].run_count, 1);
    let all = store.search(HistoryQuery::default()).await.expect("search");
    assert_eq!(all.len(), 3);
    assert_eq!(all.iter().filter(|h| h.pinned).count(), 1);
    store.shutdown(Duration::from_secs(5)).await;
    drop(store);

    let c = Connection::open(&t.path).unwrap();
    assert_eq!(user_version(&c), 2);
    assert!(has_table(&c, "completion_usage"));
    let cols: Vec<String> = c
        .prepare("SELECT name FROM pragma_table_info('completion_usage') ORDER BY cid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        cols,
        ["data_source_id", "kind", "name", "score", "last_used_ts"]
    );
    // No row of the M4b file changed.
    assert_eq!(history_rows(&c), before);
    let ok: String = c
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
    c.execute(
        "INSERT INTO history_fts(history_fts) VALUES('integrity-check')",
        [],
    )
    .expect("the full-text index matches the table");
    let vacuum: i64 = c.query_row("PRAGMA auto_vacuum", [], |r| r.get(0)).unwrap();
    assert_eq!(vacuum, 2, "still incremental");
    drop(c);

    // A second open changes nothing.
    let store = open(&t.path).await.expect("reopen");
    store.shutdown(Duration::from_secs(5)).await;
    drop(store);
    let c = Connection::open(&t.path).unwrap();
    assert_eq!(user_version(&c), 2);
    assert_eq!(history_rows(&c), before);
}

#[tokio::test]
async fn a_history_file_newer_than_this_build_is_refused_and_left_as_it_was() {
    let t = tmp();
    write_m4b_file(&t.path, now_ms());
    {
        let c = Connection::open(&t.path).unwrap();
        c.execute_batch("PRAGMA user_version = 3").unwrap();
    }
    let bytes = std::fs::read(&t.path).unwrap();
    let err = open(&t.path)
        .await
        .expect_err("a v3 file is not this build's");
    assert!(
        matches!(&err, HistoryError::Io(m) if m.contains("newer than this build")),
        "{err:?}"
    );
    assert_eq!(std::fs::read(&t.path).unwrap(), bytes, "untouched");
    let siblings: Vec<String> = std::fs::read_dir(t.path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("corrupt"))
        .collect();
    assert!(siblings.is_empty(), "never set aside: {siblings:?}");
}
