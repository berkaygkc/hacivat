// ## m5-t36-usage
//! Completion usage (R-M5-15, R-M5-47; `history::usage`): recording, the 14-day half-life,
//! ranking, the private console and "do not record history", clearing on its own and with the
//! query history (one transaction), byte-exact names, and that nothing but kinds and names is
//! stored.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hacivat_exec::history::usage::{self, UsageItem, UsageKind};
use hacivat_exec::{HistoryConfig, HistoryError, HistoryMeta, HistoryOrigin, HistoryStore};
use hacivat_proto::ProfileId;
use rusqlite::Connection;
use rusqlite::types::Value;

/// A fixed "now" (Unix milliseconds; 2027-01-15): the usage calls take the time as an input.
const T0: i64 = 1_800_000_000_000;
const DAY: i64 = 24 * 60 * 60 * 1000;

fn pid(n: u32) -> ProfileId {
    format!("00000000-0000-4000-8000-{n:012}").parse().unwrap()
}

fn meta(profile: ProfileId) -> HistoryMeta {
    HistoryMeta {
        profile,
        console: 1,
        private: false,
        origin: HistoryOrigin::Console,
    }
}

fn item(kind: UsageKind, name: &str) -> UsageItem {
    UsageItem {
        kind,
        name: Arc::from(name),
    }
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

async fn open(path: &Path) -> Arc<HistoryStore> {
    HistoryStore::open(path.to_path_buf(), HistoryConfig::default())
        .await
        .expect("open")
}

async fn rec(store: &HistoryStore, profile: ProfileId, kind: UsageKind, name: &str, at: i64) {
    assert_eq!(
        usage::record(store, &meta(profile), item(kind, name), at).await,
        Ok(())
    );
}

/// `top` as (kind, name, score).
async fn top(
    store: &HistoryStore,
    profile: ProfileId,
    kind: Option<UsageKind>,
    n: u32,
    now: i64,
) -> Vec<(UsageKind, String, f64)> {
    usage::top(store, profile, kind, n, now)
        .await
        .expect("top")
        .into_iter()
        .map(|s| (s.item.kind, s.item.name.to_string(), s.score))
        .collect()
}

/// Every `completion_usage` row, every column, in key order (a second connection; WAL).
fn usage_rows(path: &Path) -> Vec<Vec<Value>> {
    let c = Connection::open(path).unwrap();
    let mut st = c
        .prepare("SELECT * FROM completion_usage ORDER BY data_source_id, kind, name")
        .unwrap();
    let n = st.column_count();
    st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn count(path: &Path, sql: &str) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

fn close_to(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[tokio::test]
async fn record_then_top_answers_the_item_with_score_one() {
    let t = tmp();
    let store = open(&t.path).await;
    rec(&store, pid(1), UsageKind::Table, "public.orders", T0).await;
    assert_eq!(
        top(&store, pid(1), None, 10, T0).await,
        [(UsageKind::Table, "public.orders".to_owned(), 1.0)]
    );
    // Another profile sees nothing of it.
    assert!(top(&store, pid(2), None, 10, T0).await.is_empty());
    store.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn repeated_uses_rank_higher_and_n_limits_the_answer() {
    let t = tmp();
    let store = open(&t.path).await;
    rec(&store, pid(1), UsageKind::Table, "a_once", T0).await;
    for _ in 0..3 {
        rec(&store, pid(1), UsageKind::Table, "z_thrice", T0).await;
    }
    for _ in 0..2 {
        rec(&store, pid(1), UsageKind::Table, "m_twice", T0).await;
    }
    let got = top(&store, pid(1), None, 10, T0).await;
    let names: Vec<&str> = got.iter().map(|(_, n, _)| n.as_str()).collect();
    assert_eq!(names, ["z_thrice", "m_twice", "a_once"]);
    assert!(close_to(got[0].2, 3.0), "{got:?}");
    assert_eq!(top(&store, pid(1), None, 2, T0).await.len(), 2);
    assert!(top(&store, pid(1), None, 0, T0).await.is_empty());
    store.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn a_use_fourteen_days_older_counts_half() {
    let t = tmp();
    let store = open(&t.path).await;
    // One use 14 days before "now": half.
    rec(&store, pid(1), UsageKind::Column, "old", T0 - 14 * DAY).await;
    let got = top(&store, pid(1), None, 10, T0).await;
    assert!(close_to(got[0].2, 0.5), "{got:?}");
    // 28 days: a quarter; at the time of the use: 1.
    assert!(close_to(
        top(&store, pid(1), None, 10, T0 + 14 * DAY).await[0].2,
        0.25
    ));
    assert!(close_to(
        top(&store, pid(1), None, 10, T0 - 14 * DAY).await[0].2,
        1.0
    ));
    // Asked before the use: never more than 1.
    assert!(close_to(
        top(&store, pid(1), None, 10, T0 - 20 * DAY).await[0].2,
        1.0
    ));

    // A use now and one 14 days ago: 1.5, whichever arrives first.
    rec(&store, pid(1), UsageKind::Column, "in_order", T0 - 14 * DAY).await;
    rec(&store, pid(1), UsageKind::Column, "in_order", T0).await;
    rec(&store, pid(1), UsageKind::Column, "out_of_order", T0).await;
    rec(
        &store,
        pid(1),
        UsageKind::Column,
        "out_of_order",
        T0 - 14 * DAY,
    )
    .await;
    let got = top(&store, pid(1), None, 10, T0).await;
    assert_eq!(got[0].1, "in_order");
    assert!(close_to(got[0].2, 1.5), "{got:?}");
    assert_eq!(got[1].1, "out_of_order");
    assert!(close_to(got[1].2, 1.5), "{got:?}");
    assert_eq!(got[2].1, "old");
    // A once-used item recently beats a twice-used one long ago.
    rec(&store, pid(1), UsageKind::Table, "stale", T0 - 60 * DAY).await;
    rec(&store, pid(1), UsageKind::Table, "stale", T0 - 60 * DAY).await;
    rec(&store, pid(1), UsageKind::Table, "fresh", T0).await;
    let tables = top(&store, pid(1), Some(UsageKind::Table), 10, T0).await;
    assert_eq!(tables[0].1, "fresh");
    assert!(
        close_to(tables[1].2, 2.0 * 0.5f64.powf(60.0 / 14.0)),
        "{tables:?}"
    );
    store.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn the_kind_filter_answers_only_that_kind_and_equal_scores_order_by_name_then_kind() {
    let t = tmp();
    let store = open(&t.path).await;
    rec(&store, pid(1), UsageKind::Table, "orders", T0).await;
    rec(&store, pid(1), UsageKind::Column, "orders", T0).await;
    rec(&store, pid(1), UsageKind::Column, "amount", T0).await;
    rec(&store, pid(1), UsageKind::Function, "now", T0).await;
    assert_eq!(
        top(&store, pid(1), Some(UsageKind::Column), 10, T0).await,
        [
            (UsageKind::Column, "amount".to_owned(), 1.0),
            (UsageKind::Column, "orders".to_owned(), 1.0),
        ]
    );
    assert!(
        top(&store, pid(1), Some(UsageKind::View), 10, T0)
            .await
            .is_empty()
    );
    // All equal: by name, then by kind text ("column" < "table").
    assert_eq!(
        top(&store, pid(1), None, 10, T0).await,
        [
            (UsageKind::Column, "amount".to_owned(), 1.0),
            (UsageKind::Function, "now".to_owned(), 1.0),
            (UsageKind::Column, "orders".to_owned(), 1.0),
            (UsageKind::Table, "orders".to_owned(), 1.0),
        ]
    );
    store.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn a_private_console_records_nothing() {
    let t = tmp();
    let store = open(&t.path).await;
    let private = HistoryMeta {
        private: true,
        ..meta(pid(1))
    };
    assert_eq!(
        usage::record(&store, &private, item(UsageKind::Table, "secret_t"), T0).await,
        Ok(())
    );
    assert!(top(&store, pid(1), None, 10, T0).await.is_empty());
    store.shutdown(Duration::from_secs(5)).await;
    assert!(usage_rows(&t.path).is_empty());
}

#[tokio::test]
async fn a_profile_marked_do_not_record_records_nothing() {
    let t = tmp();
    let store = open(&t.path).await;
    store.set_do_not_record(pid(1), true);
    rec(&store, pid(1), UsageKind::Table, "hidden", T0).await;
    rec(&store, pid(2), UsageKind::Table, "shown", T0).await;
    assert!(top(&store, pid(1), None, 10, T0).await.is_empty());
    assert_eq!(top(&store, pid(2), None, 10, T0).await.len(), 1);
    // Off again: recorded from then on (what was dropped stays dropped).
    store.set_do_not_record(pid(1), false);
    rec(&store, pid(1), UsageKind::Table, "later", T0).await;
    assert_eq!(
        top(&store, pid(1), None, 10, T0).await,
        [(UsageKind::Table, "later".to_owned(), 1.0)]
    );
    store.shutdown(Duration::from_secs(5)).await;
    assert_eq!(usage_rows(&t.path).len(), 2);
}

#[tokio::test]
async fn clear_removes_only_that_profiles_rows_or_all_and_answers_the_count() {
    let t = tmp();
    let store = open(&t.path).await;
    for name in ["a", "b", "c"] {
        rec(&store, pid(1), UsageKind::Table, name, T0).await;
    }
    rec(&store, pid(1), UsageKind::Table, "a", T0).await;
    rec(&store, pid(2), UsageKind::Column, "x", T0).await;
    rec(&store, pid(3), UsageKind::Column, "y", T0).await;
    assert_eq!(usage::clear(&store, Some(pid(1))).await, Ok(3));
    assert!(top(&store, pid(1), None, 10, T0).await.is_empty());
    assert_eq!(top(&store, pid(2), None, 10, T0).await.len(), 1);
    assert_eq!(usage::clear(&store, Some(pid(1))).await, Ok(0));
    assert_eq!(usage::clear(&store, None).await, Ok(2));
    assert!(top(&store, pid(2), None, 10, T0).await.is_empty());
    assert!(top(&store, pid(3), None, 10, T0).await.is_empty());
    assert!(usage_rows(&t.path).is_empty());
    store.shutdown(Duration::from_secs(5)).await;
}

/// Puts `n` statements of `profile` into the history (a second connection; the store's writer
/// reads them like its own).
fn add_history(path: &Path, profile: ProfileId, n: u32) {
    let c = Connection::open(path).unwrap();
    c.busy_timeout(Duration::from_secs(5)).unwrap();
    for i in 0..n {
        let text = format!("select {i} from t_{profile}");
        c.execute(
            "INSERT INTO history(ts_start, last_run_ts, data_source_id, statement_text,
               search_key, text_hash, outcome)
             VALUES (?1, ?1, ?2, ?3, ?3, ?4, 'ok')",
            rusqlite::params![T0, profile.to_string(), text, text.as_bytes()],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn clearing_the_query_history_clears_the_profiles_usage_in_the_same_transaction() {
    let t = tmp();
    let store = open(&t.path).await;
    add_history(&t.path, pid(1), 2);
    add_history(&t.path, pid(2), 1);
    rec(&store, pid(1), UsageKind::Table, "orders", T0).await;
    rec(&store, pid(1), UsageKind::Column, "id", T0).await;
    rec(&store, pid(2), UsageKind::Table, "kept", T0).await;

    // A delete of usage rows that fails rolls the history delete back with it: one
    // transaction (R-M5-47).
    Connection::open(&t.path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER usage_block BEFORE DELETE ON completion_usage
             BEGIN SELECT RAISE(ABORT, 'usage delete blocked'); END;",
        )
        .unwrap();
    let err = store.clear(pid(1)).await.expect_err("the trigger aborts");
    assert!(
        matches!(&err, HistoryError::Io(m) if m.contains("usage delete blocked")),
        "{err:?}"
    );
    let hist = "SELECT count(*) FROM history";
    assert_eq!(
        count(&t.path, hist),
        3,
        "the history delete was rolled back"
    );
    assert_eq!(top(&store, pid(1), None, 10, T0).await.len(), 2);
    Connection::open(&t.path)
        .unwrap()
        .execute_batch("DROP TRIGGER usage_block")
        .unwrap();

    // The answer is still the number of history entries deleted.
    assert_eq!(store.clear(pid(1)).await, Ok(2));
    assert!(top(&store, pid(1), None, 10, T0).await.is_empty());
    assert_eq!(
        top(&store, pid(2), None, 10, T0).await,
        [(UsageKind::Table, "kept".to_owned(), 1.0)]
    );
    assert_eq!(count(&t.path, hist), 1);
    // A profile with usage but no history: its usage goes, the answer is 0.
    rec(&store, pid(3), UsageKind::Table, "only_usage", T0).await;
    assert_eq!(store.clear(pid(3)).await, Ok(0));
    assert!(top(&store, pid(3), None, 10, T0).await.is_empty());
    store.shutdown(Duration::from_secs(5)).await;
    assert_eq!(usage_rows(&t.path).len(), 1);
}

#[tokio::test]
async fn names_are_byte_exact() {
    let t = tmp();
    let store = open(&t.path).await;
    // Turkish dotted/dotless I and ASCII case are different names; nothing is folded.
    let names = ["İşlem", "işlem", "ISLEM", "ıd", "id", "ID", "İd"];
    for name in names {
        rec(&store, pid(1), UsageKind::Column, name, T0).await;
    }
    rec(&store, pid(1), UsageKind::Column, "ıd", T0).await;
    let got = top(&store, pid(1), None, 10, T0).await;
    assert_eq!(got.len(), names.len(), "{got:?}");
    assert_eq!(got[0], (UsageKind::Column, "ıd".to_owned(), 2.0));
    let rest: Vec<&str> = got[1..].iter().map(|(_, n, _)| n.as_str()).collect();
    let mut want: Vec<&str> = names.iter().copied().filter(|n| *n != "ıd").collect();
    want.sort_unstable();
    // Equal scores order by the names' bytes.
    assert_eq!(rest, want);
    store.shutdown(Duration::from_secs(5)).await;
    let stored: Vec<Vec<u8>> = usage_rows(&t.path)
        .into_iter()
        .map(|r| match &r[2] {
            Value::Text(s) => s.as_bytes().to_vec(),
            v => panic!("name is not text: {v:?}"),
        })
        .collect();
    let mut expected: Vec<Vec<u8>> = names.iter().map(|n| n.as_bytes().to_vec()).collect();
    expected.sort_unstable();
    assert_eq!(stored, expected);
}

#[tokio::test]
async fn only_the_profile_kind_name_score_and_time_are_stored() {
    let t = tmp();
    let store = open(&t.path).await;
    rec(&store, pid(1), UsageKind::Column, "şehir", T0 - DAY).await;
    rec(&store, pid(1), UsageKind::Column, "şehir", T0).await;
    store.shutdown(Duration::from_secs(5)).await;
    let rows = usage_rows(&t.path);
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!(
        r.len(),
        5,
        "data_source_id, kind, name, score, last_used_ts"
    );
    assert_eq!(r[0], Value::Text(pid(1).to_string()));
    assert_eq!(r[1], Value::Text("column".into()));
    assert_eq!(r[2], Value::Text("şehir".into()));
    match r[3] {
        Value::Real(s) => assert!(close_to(s, 1.0 + 0.5f64.powf(1.0 / 14.0)), "{s}"),
        ref v => panic!("score is not real: {v:?}"),
    }
    assert_eq!(r[4], Value::Integer(T0));
    // Usage writes nothing into the query history.
    assert_eq!(count(&t.path, "SELECT count(*) FROM history"), 0);
}

#[tokio::test]
async fn after_shutdown_the_calls_answer_disabled() {
    let t = tmp();
    let store = open(&t.path).await;
    store.shutdown(Duration::from_secs(5)).await;
    assert_eq!(
        usage::record(&store, &meta(pid(1)), item(UsageKind::Table, "t"), T0).await,
        Err(HistoryError::Disabled)
    );
    assert_eq!(
        usage::top(&store, pid(1), None, 10, T0).await,
        Err(HistoryError::Disabled)
    );
    assert_eq!(
        usage::clear(&store, None).await,
        Err(HistoryError::Disabled)
    );
}
