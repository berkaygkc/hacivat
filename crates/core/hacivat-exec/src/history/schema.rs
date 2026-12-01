// ## m3b-t01c-core-seams
//! The history database's schema and its migrations (Task 17): the statements table, the
//! FTS5 index (`unicode61 remove_diacritics 2` over the Turkish pre-fold) and the pins.
// ## m3b-t17-history
//!
//! `alg/20` HV-EXEC-12's schema, version 1 (`PRAGMA user_version`). The file is created
//! owner-only (`0600` on Unix, before SQLite opens it; SQLite gives the `-wal` and `-shm` files
//! the database file's mode) and a wider mode found on an existing file is tightened. The
//! directory is the app's (`LocalPaths::history_db()`'s parent, created private by the app;
//! T1a review M7). Opening runs `PRAGMA quick_check`: a file SQLite reports as not a database or
//! corrupt is renamed `history.sqlite.corrupt-<unix seconds>` (with its `-wal` and `-shm`, so
//! an old log is never replayed into the new file; the log is moved first) and a fresh file
//! takes its place. Nothing is deleted. A busy or unreadable file is an error, never a
//! rotation. Another process that still has the corrupt file open keeps writing to the moved
//! file (its own handle), not to the fresh one, until it reopens.
// ## m5-t01c-core
//!
//! **Migrations (M5 Task 1c: the first one).** [`MIGRATIONS`] lists every schema step, oldest
//! first; step `n` takes a file from version `n - 1` to `n`. Version 1 is the M3b–M4b schema
//! (`history`, its full-text index and triggers); version 2 adds `completion_usage` (R-M5-15).
//!
//! - **One transaction.** A file older than [`SCHEMA_VERSION`] is migrated inside one
//!   `BEGIN IMMEDIATE` transaction: the version is read again under the lock (another process
//!   may have migrated it meanwhile), the pending steps run in order and `user_version` is set
//!   last. A failure rolls everything back; a crash before `COMMIT` leaves only uncommitted
//!   log frames, which SQLite ignores on the next open. Either way the file stays a readable v1
//!   file and the next open migrates it again.
//! - **No data loss.** Steps only add (`CREATE … IF NOT EXISTS`); no step rewrites, moves or
//!   drops a row. A file is set aside only when SQLite reports it damaged, as before.
//! - **Idempotent.** A shipped step is never edited (step 1's text is pinned by a test); every
//!   statement in a step is `IF NOT EXISTS`, so a step that runs on a file that already has its
//!   objects changes nothing. A file at this build's version takes no transaction at all.
//! - **Downgrade.** A build that writes an older version refuses a newer file ("history schema
//!   2 is newer than this build's 1" from M3b–M4b) without touching it: the history is
//!   unavailable in that build, nothing is set aside or lost, and opening the file with this
//!   build again works. This build refuses a version 3 file the same way. Because version 2
//!   only adds a table, an older build could be given the file back by hand with
//!   `PRAGMA user_version = 1`; a later open by this build then finds the table and keeps its
//!   rows.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, ErrorCode, OpenFlags};

use super::HistoryError;

/// The schema this build writes.
// ## m5-t01c-core: 1 → 2 (`completion_usage`).
pub(crate) const SCHEMA_VERSION: i64 = 2;

/// How long a write waits for another connection's lock (another window's process).
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

// ## m5-t01c-core
/// One schema step: the statements that take a file from version `to - 1` to `to`.
pub(crate) struct Step {
    pub(crate) to: i64,
    pub(crate) sql: &'static str,
}

/// Every schema step, oldest first (the module docs). Append only.
pub(crate) const MIGRATIONS: &[Step] = &[Step { to: 1, sql: DDL_V1 }, Step { to: 2, sql: DDL_V2 }];

/// Version 2 (R-M5-15): accepted completion items per connection profile; names and kinds only,
/// never values. `score` is the decayed use count as of `last_used_ts` (Unix milliseconds).
const DDL_V2: &str = "
CREATE TABLE IF NOT EXISTS completion_usage(
  data_source_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  score REAL NOT NULL,
  last_used_ts INTEGER NOT NULL,
  PRIMARY KEY(data_source_id, kind, name)) WITHOUT ROWID;
";

/// Version 1 (M3b Task 17): never edited (the module docs).
const DDL_V1: &str = "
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

/// An open, checked database and, when the file at the path was corrupt, where it went.
pub(crate) struct Opened {
    pub conn: Connection,
    pub recovered: Option<PathBuf>,
}

enum Fail {
    Corrupt,
    Other(HistoryError),
}

/// Opens (creating or migrating) the history at `path`; a corrupt file is moved aside.
pub(crate) fn open(path: &Path) -> Result<Opened, HistoryError> {
    prepare_file(path).map_err(io)?;
    match try_open(path) {
        Ok(conn) => Ok(Opened {
            conn,
            recovered: None,
        }),
        Err(Fail::Other(e)) => Err(e),
        Err(Fail::Corrupt) => {
            let moved = rotate(path).map_err(io)?;
            prepare_file(path).map_err(io)?;
            match try_open(path) {
                Ok(conn) => Ok(Opened {
                    conn,
                    recovered: Some(moved),
                }),
                Err(Fail::Corrupt) => Err(HistoryError::Corrupt),
                Err(Fail::Other(e)) => Err(e),
            }
        }
    }
}

pub(crate) fn io(e: std::io::Error) -> HistoryError {
    HistoryError::Io(e.to_string())
}

pub(crate) fn sql(e: rusqlite::Error) -> HistoryError {
    if is_corrupt(&e) {
        HistoryError::Corrupt
    } else {
        HistoryError::Io(e.to_string())
    }
}

/// SQLite says the file is not a database or is damaged.
pub(crate) fn is_corrupt(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
    )
}

fn classify(e: rusqlite::Error) -> Fail {
    if is_corrupt(&e) {
        Fail::Corrupt
    } else {
        Fail::Other(sql(e))
    }
}

fn try_open(path: &Path) -> Result<Connection, Fail> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).map_err(classify)?;
    conn.busy_timeout(BUSY_TIMEOUT).map_err(classify)?;
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(classify)?;
    if check != "ok" {
        return Err(Fail::Corrupt);
    }
    let version = user_version(&conn).map_err(classify)?;
    if version > SCHEMA_VERSION {
        return Err(Fail::Other(newer(version)));
    }
    if version == 0 {
        // Before the first table: lets retention give pages back to the file system.
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL")
            .map_err(classify)?;
    }
    conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
        .map_err(classify)?;
    // Large sorts stay in memory: no (redacted) text spills into the temporary directory.
    conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA temp_store = MEMORY")
        .map_err(classify)?;
    // ## m5-t01c-core: the migration list (the module docs).
    if version < SCHEMA_VERSION {
        migrate(&conn, MIGRATIONS, SCHEMA_VERSION, &mut |_| {})?;
    }
    // ## m4-t32-shots (fix round 1, review I-1; named exception): a deleted statement is
    // overwritten, not just unlinked ("Clear query history" deletes it from this computer):
    // SQLite zeroes freed content on this connection, and the full-text index drops a deleted
    // row's tokens from its segments (persistent; FTS5 `secure-delete`, SQLite 3.42+).
    conn.execute_batch(
        "PRAGMA secure_delete = ON; \
         INSERT INTO history_fts(history_fts, rank) VALUES('secure-delete', 1);",
    )
    .map_err(classify)?;
    Ok(conn)
}

// ## m5-t01c-core
fn user_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

fn newer(version: i64) -> HistoryError {
    HistoryError::Io(format!(
        "history schema {version} is newer than this build's {SCHEMA_VERSION}"
    ))
}

/// Takes the file to `target` with the `steps` it has not had, in one `BEGIN IMMEDIATE`
/// transaction (the module docs); `after_step` runs after each step's statements, before the
/// commit (tests stop the process there).
fn migrate(
    conn: &Connection,
    steps: &[Step],
    target: i64,
    after_step: &mut dyn FnMut(i64),
) -> Result<(), Fail> {
    conn.execute_batch("BEGIN IMMEDIATE").map_err(classify)?;
    let applied = (|| {
        // Again under the lock: another process may have migrated the file since it was read.
        let version = user_version(conn).map_err(classify)?;
        if version > target {
            return Err(Fail::Other(newer(version)));
        }
        for step in steps.iter().filter(|s| s.to > version && s.to <= target) {
            conn.execute_batch(step.sql).map_err(classify)?;
            after_step(step.to);
        }
        if version < target {
            conn.execute_batch(&format!("PRAGMA user_version = {target}"))
                .map_err(classify)?;
        }
        Ok(())
    })();
    let done = applied.and_then(|()| conn.execute_batch("COMMIT").map_err(classify));
    if done.is_err() && !conn.is_autocommit() {
        // Nothing of the failed migration stays; the error is the one that stopped it.
        let _ = conn.execute_batch("ROLLBACK");
    }
    done
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Creates the file owner-only, or tightens an existing one (and its `-wal`/`-shm`).
fn prepare_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        for p in [
            path.to_path_buf(),
            sibling(path, "-wal"),
            sibling(path, "-shm"),
        ] {
            if let Ok(m) = std::fs::metadata(&p)
                && m.permissions().mode() & 0o077 != 0
            {
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
            }
        }
    }
    #[cfg(not(unix))]
    {
        // The per-user application-data folder is owner-only on Windows.
        let _ = path;
    }
    Ok(())
}

// ## m4-t33b-carries (named exception; T32 carry: rotated corrupt files keep old history;
// fix round 1, review 3 and 5)
/// The damaged copies [`rotate`] set aside next to `path`, one entry per copy: its stem
/// `<name>.corrupt-<secs>[-<n>]`, also when only its `-wal` or `-shm` is left (a crash between
/// the renames: the log goes first). Only names of exactly that pattern count. No directory:
/// none.
pub(crate) fn damaged_backups(path: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut stems: Vec<PathBuf> = backup_files(path)?
        .into_iter()
        .map(|(stem, _)| stem)
        .collect();
    stems.sort();
    stems.dedup();
    Ok(stems)
}

/// Deletes the damaged copies `copies` (stems as [`damaged_backups`] listed them) with their
/// `-wal` and `-shm`; answers how many of them had a file deleted. A path that is not a backup
/// stem of `path` is skipped; the live file and anything set aside since are never touched.
pub(crate) fn delete_damaged_backups(path: &Path, copies: &[PathBuf]) -> std::io::Result<u64> {
    let mut deleted = 0;
    for (stem, files) in group_by_stem(backup_files(path)?) {
        if !copies.contains(&stem) {
            continue;
        }
        let mut any = false;
        for file in files {
            match std::fs::remove_file(&file) {
                Ok(()) => any = true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        if any {
            deleted += 1;
        }
    }
    Ok(deleted)
}

fn group_by_stem(files: Vec<(PathBuf, PathBuf)>) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut out: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for (stem, file) in files {
        match out.iter_mut().find(|(s, _)| *s == stem) {
            Some((_, f)) => f.push(file),
            None => out.push((stem, vec![file])),
        }
    }
    out
}

/// The stem of `file_name` when it is a backup of `name` (`<name>.corrupt-<digits>[-<digits>]`
/// plus an optional `-wal`/`-shm`).
fn backup_stem(name: &str, file_name: &str) -> Option<String> {
    let rest = file_name.strip_prefix(name)?.strip_prefix(".corrupt-")?;
    let core = rest
        .strip_suffix("-wal")
        .or_else(|| rest.strip_suffix("-shm"))
        .unwrap_or(rest);
    let mut parts = core.splitn(2, '-');
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let secs = parts.next()?;
    let ok = digits(secs) && parts.next().is_none_or(digits);
    ok.then(|| format!("{name}.corrupt-{core}"))
}

/// Every backup file next to `path`, with its stem's path.
fn backup_files(path: &Path) -> std::io::Result<Vec<(PathBuf, PathBuf)>> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return Ok(Vec::new());
    };
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(stem) = file_name.to_str().and_then(|f| backup_stem(name, f)) else {
            continue;
        };
        out.push((dir.join(stem), entry.path()));
    }
    Ok(out)
}

/// Renames the corrupt file (and its `-wal`, `-shm`) to `<name>.corrupt-<unix seconds>[-n]`.
fn rotate(path: &Path) -> std::io::Result<PathBuf> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut target = sibling(path, &format!(".corrupt-{secs}"));
    let mut n = 1u32;
    while target.exists() {
        target = sibling(path, &format!(".corrupt-{secs}-{n}"));
        n += 1;
    }
    // The log first: a crash between the renames must never leave an old `-wal` beside a
    // fresh file (SQLite would replay it into the new database).
    for suffix in ["-wal", "-shm"] {
        let from = sibling(path, suffix);
        if from.exists() {
            std::fs::rename(&from, sibling(&target, suffix))?;
        }
    }
    std::fs::rename(path, &target)?;
    Ok(target)
}

// ## m5-t01c-core: the migration's safety (the module docs). The open path through the public
// store is `tests/usage_stub.rs`.
#[cfg(test)]
mod tests {
    use rusqlite::types::Value;
    use sha2::{Digest, Sha256};

    use super::*;

    /// The child process of [`a_crash_mid_migration_leaves_a_readable_v1_store`] finds the file
    /// here.
    const CRASH_ENV: &str = "HACIVAT_T01C_CRASH_HISTORY";
    /// Its exit status when it stops itself inside the migration.
    const CRASH_EXIT: i32 = 86;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        (dir, path)
    }

    fn open_ok(path: &Path) -> Opened {
        match open(path) {
            Ok(o) => o,
            Err(e) => panic!("open: {e:?}"),
        }
    }

    /// A version 1 file as M3b–M4b wrote it (step 1 alone, the same pragmas), with three
    /// statements; closed.
    fn v1_file(path: &Path) {
        let c = Connection::open(path).unwrap();
        c.execute_batch("PRAGMA auto_vacuum = INCREMENTAL").unwrap();
        c.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
            .unwrap();
        assert!(migrate(&c, &MIGRATIONS[..1], 1, &mut |_| {}).is_ok());
        for i in 0..3_i64 {
            let text = format!("select {i} from şehirler");
            c.execute(
                "INSERT INTO history(ts_start, last_run_ts, data_source_id, statement_text,
                   search_key, text_hash, pinned) VALUES (?1, ?1, 'p', ?2, ?2, ?3, ?4)",
                rusqlite::params![1_000 + i, text, Sha256::digest(&text).to_vec(), i % 2],
            )
            .unwrap();
        }
    }

    /// Everything a reader of the file sees: the version, the schema objects and every row.
    #[derive(Debug, PartialEq)]
    struct Seen {
        version: i64,
        objects: Vec<(String, String)>,
        rows: Vec<Vec<Value>>,
        usage_rows: Option<i64>,
    }

    fn seen(path: &Path) -> Seen {
        let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let ok: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
        assert_eq!(ok, "ok");
        let objects = c
            .prepare("SELECT type, name FROM sqlite_master ORDER BY type, name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect::<Vec<(String, String)>>();
        let mut st = c.prepare("SELECT * FROM history ORDER BY id").unwrap();
        let n = st.column_count();
        let rows = st
            .query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let usage_rows = objects
            .iter()
            .any(|(_, name)| name == "completion_usage")
            .then(|| {
                c.query_row("SELECT count(*) FROM completion_usage", [], |r| r.get(0))
                    .unwrap()
            });
        Seen {
            version: user_version(&c).unwrap(),
            objects,
            rows,
            usage_rows,
        }
    }

    #[test]
    fn the_steps_are_consecutive_and_step_one_is_frozen() {
        let tos: Vec<i64> = MIGRATIONS.iter().map(|s| s.to).collect();
        assert_eq!(tos, (1..=SCHEMA_VERSION).collect::<Vec<_>>());
        // The M3b–M4b DDL, byte for byte (`359d686b`, `history/schema.rs` `DDL`).
        assert_eq!(
            hex(&Sha256::digest(MIGRATIONS[0].sql.as_bytes())),
            "865e6179f3cc39cc61614086afed754be09f16255c2cce5ff7e73969b5b74713"
        );
        // Every statement of every step can run twice.
        for step in MIGRATIONS {
            for stmt in step
                .sql
                .split(';')
                .map(str::trim)
                .filter(|s| s.starts_with("CREATE"))
            {
                assert!(stmt.contains("IF NOT EXISTS"), "step {}: {stmt}", step.to);
            }
        }
    }

    #[test]
    fn forward_migration_keeps_every_row_of_a_v1_file() {
        let (_dir, path) = tmp();
        v1_file(&path);
        let before = seen(&path);
        assert_eq!((before.version, before.usage_rows), (1, None));
        assert_eq!(before.rows.len(), 3);
        assert!(open_ok(&path).recovered.is_none());
        let mut after = seen(&path);
        assert_eq!((after.version, after.usage_rows), (2, Some(0)));
        let usage = ("table".to_owned(), "completion_usage".to_owned());
        assert!(after.objects.contains(&usage));
        after.objects.retain(|o| *o != usage);
        assert_eq!(after.objects, before.objects);
        assert_eq!(after.rows, before.rows);
    }

    #[test]
    fn migration_is_idempotent() {
        let (_dir, path) = tmp();
        v1_file(&path);
        drop(open_ok(&path));
        let once = seen(&path);
        // Opening a current file again changes nothing.
        drop(open_ok(&path));
        assert_eq!(seen(&path), once);
        // Every step again over a current file (as if its version had been lost) changes
        // nothing either, and keeps a usage row.
        let c = Connection::open(&path).unwrap();
        c.execute(
            "INSERT INTO completion_usage VALUES ('p', 'table', 'public.orders', 1.5, 7)",
            [],
        )
        .unwrap();
        c.execute_batch("PRAGMA user_version = 0").unwrap();
        assert!(migrate(&c, MIGRATIONS, SCHEMA_VERSION, &mut |_| {}).is_ok());
        drop(c);
        let again = seen(&path);
        assert_eq!((again.version, again.usage_rows), (2, Some(1)));
        assert_eq!(again.objects, once.objects);
        assert_eq!(again.rows, once.rows);
    }

    #[test]
    fn a_file_handed_back_to_an_older_build_and_opened_again_keeps_its_usage_rows() {
        let (_dir, path) = tmp();
        v1_file(&path);
        drop(open_ok(&path));
        let c = Connection::open(&path).unwrap();
        c.execute(
            "INSERT INTO completion_usage VALUES ('p', 'column', 'şehir', 2.0, 9)",
            [],
        )
        .unwrap();
        // The documented manual downgrade.
        c.execute_batch("PRAGMA user_version = 1").unwrap();
        drop(c);
        drop(open_ok(&path));
        let s = seen(&path);
        assert_eq!((s.version, s.usage_rows), (2, Some(1)));
    }

    #[test]
    fn a_failed_step_rolls_the_whole_migration_back() {
        let (_dir, path) = tmp();
        v1_file(&path);
        let before = seen(&path);
        let broken = [
            Step { to: 1, sql: DDL_V1 },
            Step {
                to: 2,
                sql: "CREATE TABLE IF NOT EXISTS completion_usage(x); \
                      CREATE TABLE IF NOT EXISTS half_done(y); \
                      SELECT no_such_function();",
            },
        ];
        let c = Connection::open(&path).unwrap();
        let mut ran = Vec::new();
        let r = migrate(&c, &broken, 2, &mut |to| ran.push(to));
        assert!(matches!(r, Err(Fail::Other(_))));
        assert!(ran.is_empty(), "step 2 never finished: {ran:?}");
        assert!(c.is_autocommit(), "no transaction left open");
        drop(c);
        // Still the v1 file, every row and object as it was, and it migrates normally later.
        assert_eq!(seen(&path), before);
        drop(open_ok(&path));
        let s = seen(&path);
        assert_eq!((s.version, s.usage_rows), (2, Some(0)));
        assert_eq!(s.rows, before.rows);
    }

    // ## m5-t01c fix round 1 (M8)
    #[test]
    fn a_migration_another_connection_made_after_the_first_read_is_seen_under_the_lock() {
        // ## fix round 2 (M-f): the other connection holds the write lock and migrates while
        // this one waits for it on the busy timeout.
        let (_dir, path) = tmp();
        v1_file(&path);
        // Another window's open has taken the lock and is migrating (not committed yet).
        let other = Connection::open(&path).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        other.execute_batch(DDL_V2).unwrap();
        other
            .execute(
                "INSERT INTO completion_usage VALUES ('p', 'table', 'public.orders', 1.0, 7)",
                [],
            )
            .unwrap();
        other.execute_batch("PRAGMA user_version = 2").unwrap();
        let (read_tx, read_rx) = std::sync::mpsc::channel();
        let late_path = path.clone();
        let late = std::thread::spawn(move || {
            let late = Connection::open(&late_path).unwrap();
            late.busy_timeout(BUSY_TIMEOUT).unwrap();
            // `try_open`'s first read: the committed file is still version 1.
            let first = user_version(&late).unwrap();
            read_tx.send(first).unwrap();
            let mut ran = Vec::new();
            let started = std::time::Instant::now();
            let r = migrate(&late, MIGRATIONS, SCHEMA_VERSION, &mut |to| ran.push(to));
            (r.is_ok(), ran, started.elapsed(), late.is_autocommit())
        });
        assert_eq!(read_rx.recv().unwrap(), 1, "read before the other commit");
        // Long enough for `late` to be waiting in BEGIN IMMEDIATE.
        std::thread::sleep(Duration::from_millis(300));
        other.execute_batch("COMMIT").unwrap();
        drop(other);
        let (ok, ran, waited, idle) = late.join().unwrap();
        assert!(ok);
        // Under the lock it read version 2 again: step 2 did not run a second time.
        assert!(ran.is_empty(), "steps ran again: {ran:?}");
        assert!(
            waited >= Duration::from_millis(100),
            "it waited: {waited:?}"
        );
        assert!(idle, "no transaction left open");
        let s = seen(&path);
        assert_eq!((s.version, s.usage_rows, s.rows.len()), (2, Some(1), 3));
    }

    #[test]
    fn a_newer_file_is_refused_inside_the_lock_too() {
        // Read as v1, then taken to v3 by another build before this one took the lock.
        let (_dir, path) = tmp();
        v1_file(&path);
        let c = Connection::open(&path).unwrap();
        c.execute_batch("PRAGMA user_version = 3").unwrap();
        let r = migrate(&c, MIGRATIONS, SCHEMA_VERSION, &mut |_| {});
        assert!(matches!(&r, Err(Fail::Other(HistoryError::Io(m))) if m.contains("newer")));
        assert!(c.is_autocommit());
        drop(c);
        let s = seen(&path);
        assert_eq!((s.version, s.usage_rows), (3, None));
    }

    #[test]
    fn a_crash_mid_migration_leaves_a_readable_v1_store() {
        let (_dir, path) = tmp();
        v1_file(&path);
        let before = seen(&path);
        let wal = sibling(&path, "-wal");
        assert!(!wal.exists() || std::fs::metadata(&wal).unwrap().len() == 0);
        // A real process dies inside the migration: after step 2's statements, before COMMIT.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "history::schema::tests::migration_crash_child",
                "--test-threads=1",
            ])
            .env(CRASH_ENV, &path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert_eq!(
            status.code(),
            Some(CRASH_EXIT),
            "the child stopped mid-migration"
        );
        // Its uncommitted pages reached the log, so recovery really had to ignore them.
        assert!(std::fs::metadata(&wal).unwrap().len() > 0);
        // A reader sees the v1 file, whole; the next open migrates it.
        assert_eq!(seen(&path), before);
        drop(open_ok(&path));
        let s = seen(&path);
        assert_eq!((s.version, s.usage_rows), (2, Some(0)));
        assert_eq!(s.rows, before.rows);
    }

    /// Not a test of its own: the process [`a_crash_mid_migration_leaves_a_readable_v1_store`]
    /// starts. It migrates the file named by [`CRASH_ENV`] and exits inside the transaction,
    /// after step 2's statements ran and before the commit.
    #[test]
    #[ignore = "the child process of a_crash_mid_migration_leaves_a_readable_v1_store"]
    fn migration_crash_child() {
        let Some(path) = std::env::var_os(CRASH_ENV) else {
            return;
        };
        let conn = Connection::open(PathBuf::from(path)).unwrap();
        // A small cache, and a few MB written into the new table before the exit: changed
        // pages spill into the log before any commit.
        conn.execute_batch("PRAGMA cache_size = 10").unwrap();
        let _ = migrate(&conn, MIGRATIONS, SCHEMA_VERSION, &mut |to| {
            if to == SCHEMA_VERSION {
                conn.execute_batch(
                    "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
                     INSERT INTO completion_usage
                       SELECT 'p', 'table', printf('%0200d', i), 1.0, i FROM n",
                )
                .unwrap();
                std::process::exit(CRASH_EXIT);
            }
        });
        panic!("the migration finished without reaching step {SCHEMA_VERSION}");
    }
}
