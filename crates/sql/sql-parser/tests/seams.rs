//! M5 Task 1a: the parser seams fail closed (F31) until Tasks 4a/4b and 13-17 land, the parse
//! pool runs every job on a big stack (R-M5-25), and `core.ungram` declares every dialect's
//! optional children up front (GC "Grammar sources").

use std::collections::BTreeMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, mpsc};

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, ServerVersion};
use sql_parser::incremental::{CachedParse, GreenCache, GreenKey};
use sql_parser::pool::{self, PARSER_STACK_BYTES, ParsePool, PoolError};
use sql_parser::split_check::OwnStrictOracle;
use sql_parser::{
    Fragment, LimitKind, Limits, ParseErrorCode, ParseMode, StrictParseError, parse_fragment,
    parse_statement, statement_head, validate_strict,
};
use sql_split::refine::{DocVersion, FragmentOracle, FragmentVerdict, refine};
use sql_split::{Item, SqlDocument};
use sql_syntax::{SyntaxKind, SyntaxNode};
use sql_text::{TextRange, TextSize};

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, None)
}

fn sqlite() -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, None)
}

#[test]
fn stub_parse_is_lossless_unknown() {
    // ## m5-t04b (named exception): `SELECT` runs Task 4b's core grammar now. ## m5-t13 (named
    // exception): PostgreSQL's `VALUES` row is Task 13's grammar; `CHECKPOINT` is still the stub.
    let p = parse_statement("CHECKPOINT (1)", &pg(), ParseMode::Tolerant, Limits::EDITOR);
    let root = SyntaxNode::new_root(p.green.clone());
    assert_eq!(root.text().to_string(), "CHECKPOINT (1)");
    // ## m5-t04a: the engine's root is the file; the one statement is still `UNKNOWN_STMT`
    // (every dispatch row but the core's is the stub until Tasks 13-17).
    assert_eq!(root.kind(), SyntaxKind::SOURCE_FILE);
    let stmts: Vec<_> = root.children().collect();
    assert_eq!(stmts.len(), 1);
    assert_eq!(stmts[0].kind(), SyntaxKind::UNKNOWN_STMT);
    assert_eq!(stmts[0].text().to_string(), "CHECKPOINT (1)");
    assert!(
        p.errors
            .iter()
            .any(|e| e.code == ParseErrorCode::NotImplemented)
    );
    assert!(p.limits_hit.is_none());
}

#[test]
fn stub_parse_is_lossless_for_hostile_input_in_every_dialect_and_mode() {
    let inputs = [
        String::new(),
        "\0SELECT\0".to_string(),
        "SELECT\u{a0}1 /* unterminated".to_string(),
        "SELECT 'PG_READ_F\u{130}LE'".to_string(),
        format!("SELECT {}1", "(".repeat(10_000)),
        "a: :int; $$ x $$; `q` \"d\" [b]".to_string(),
    ];
    let modes = [
        ParseMode::Tolerant,
        ParseMode::Strict,
        ParseMode::Probe {
            marker: TextSize::from(3),
        },
    ];
    for ctx in [
        pg(),
        mysql(),
        sqlite(),
        DialectCtx::new(DialectId::MariaDb, None),
        DialectCtx::new(DialectId::SqlServer, None),
    ] {
        for text in &inputs {
            for mode in modes {
                let p = parse_statement(text, &ctx, mode, Limits::EDITOR);
                let root = SyntaxNode::new_root(p.green.clone());
                assert_eq!(root.text().to_string(), *text, "{:?} {mode:?}", ctx.id);
                // ## m5-t04b (named exception): the core grammar reads `SELECT 'PG_READ_FİLE'`
                // cleanly; Strict rejects every parse that has an error or hit a limit.
                if !p.errors.is_empty() || p.limits_hit.is_some() {
                    assert!(validate_strict(&p, &ctx).is_err());
                }
                if !matches!(mode, ParseMode::Probe { .. }) {
                    assert!(p.expected_at_marker.is_none());
                }
            }
        }
    }
}

#[test]
fn stub_strict_rejects() {
    // ## m5-t04b (named exception): a head still on the stub (## m5-t13: `CHECKPOINT`).
    let p = parse_statement("CHECKPOINT", &pg(), ParseMode::Strict, Limits::STRICT);
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::NotImplemented)
    );
    assert!(validate_strict(&p, &mysql()).is_err());
}

#[test]
fn stub_over_the_byte_limit_reports_too_large_and_stays_lossless() {
    let text = format!("SELECT '{}'", "x".repeat(1 << 20));
    let p = parse_statement(&text, &pg(), ParseMode::Strict, Limits::STRICT);
    assert_eq!(p.limits_hit, Some(LimitKind::TooLarge));
    assert_eq!(
        SyntaxNode::new_root(p.green).text().len(),
        TextSize::of(&*text)
    );
}

#[test]
fn limits_are_the_alg11_values() {
    assert_eq!(
        (
            Limits::EDITOR.max_depth,
            Limits::EDITOR.max_steps,
            Limits::EDITOR.max_tokens,
            Limits::EDITOR.max_bytes
        ),
        // ## m5-t04b-fr1 (named exception): R-M5-64 lowers alg/11's 1000 to 768.
        (768, 15_000_000, u32::MAX, u32::MAX)
    );
    assert_eq!(
        (
            Limits::STRICT.max_depth,
            Limits::STRICT.max_steps,
            Limits::STRICT.max_tokens,
            Limits::STRICT.max_bytes
        ),
        (256, 2_000_000, 200_000, 1 << 20)
    );
}

#[test]
fn stub_statement_head_is_none() {
    // ## m5-t16 (named exception): MySQL's/MariaDB's rows answer (`tests/mysql_head.rs`); a
    // dialect without a grammar stays the stub.
    assert!(statement_head("CREATE VIEW v AS SELECT 1", &mysql()).is_some());
    assert!(
        statement_head(
            "CREATE VIEW v AS SELECT 1",
            &sql_dialect::DialectCtx::new(sql_dialect::DialectId::SqlServer, None)
        )
        .is_none()
    );
    // ## m5-t14b (named exception): PostgreSQL's rows answer (`tests/pg_head.rs`).
    assert!(statement_head("CREATE OR REPLACE FUNCTION f() RETURNS int AS $$ $$", &pg()).is_some());
    // ## m5-t17 (named exception): SQLite's rows answer (`tests/sqlite_head.rs`).
    assert!(
        statement_head(
            "CREATE TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; END",
            &sqlite()
        )
        .is_some()
    );
}

#[test]
fn stub_fragment_is_one_error_node_and_strict_rejects_it() {
    // ## m5-t04b (named exception): the fragment entry is written (`tests/fragment.rs`); a
    // fragment is never a statement to `validate_strict`, and only `validate_fragment` with
    // its own kind accepts it.
    for frag in [Fragment::Expr, Fragment::SortList] {
        let p = parse_fragment("a = 1", frag, &pg(), ParseMode::Strict, Limits::STRICT);
        let root = SyntaxNode::new_root(p.green.clone());
        assert_eq!(root.kind(), SyntaxKind::SOURCE_FILE);
        assert_eq!(root.text().to_string(), "a = 1");
        assert!(
            !p.errors
                .iter()
                .any(|e| e.code == ParseErrorCode::NotImplemented)
        );
        assert!(validate_strict(&p, &pg()).is_err());
    }
    let p = parse_fragment(
        "a = 1",
        Fragment::Expr,
        &pg(),
        ParseMode::Strict,
        Limits::STRICT,
    );
    assert!(sql_parser::validate_fragment(&p, Fragment::Expr, &pg()).is_ok());
}

// ## m5-t46: the own Strict refinement oracle replaces Task 1a's stub (which answered
// `Unavailable`); what it cannot judge still answers `Unavailable`.
#[test]
fn own_strict_oracle_judges_fragments() {
    let pool = ParsePool::new(1);
    let r = |a: u32, b: u32| TextRange::new(a.into(), b.into());
    let at = TextSize::from(0);
    for ctx in [mysql(), DialectCtx::new(DialectId::MariaDb, None), sqlite()] {
        let id = ctx.id;
        let o = OwnStrictOracle::new(ctx, &pool);
        assert_eq!(
            o.check(
                at,
                "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x",
                &[r(0, 35), r(37, 52)]
            ),
            FragmentVerdict::WholeParses,
            "{id:?}"
        );
        assert_eq!(
            o.check(at, "select * from t\n\nselect 1", &[r(0, 15), r(17, 25)]),
            FragmentVerdict::WholeFailsPiecesParse,
            "{id:?}"
        );
        assert_eq!(
            o.check(
                at,
                "select * from t\n\nselect 1 from",
                &[r(0, 15), r(17, 30)]
            ),
            FragmentVerdict::Neither,
            "{id:?}"
        );
        assert_eq!(
            o.check(at, "select 1", &[r(0, 4), r(2, 99)]),
            FragmentVerdict::Unavailable,
            "{id:?}: a piece outside the fragment"
        );
    }
    // Task 16's MySQL `EXPLAIN` grammar: the whole parses.
    let o = OwnStrictOracle::new(mysql(), &pool);
    assert_eq!(
        o.check(
            at,
            "EXPLAIN\nINSERT INTO t\nSELECT 1",
            &[r(0, 21), r(22, 30)]
        ),
        FragmentVerdict::WholeParses
    );
    // A limit proves nothing (`Limits::STRICT`: 1 MiB).
    let big = format!("select '{}'\nselect 1", "x".repeat(1 << 20));
    let n = u32::try_from(big.len()).unwrap();
    assert_eq!(
        o.check(at, &big, &[r(0, n - 9), r(n - 8, n)]),
        FragmentVerdict::Unavailable
    );
    // PostgreSQL asks libpg_query, never this oracle.
    let o = OwnStrictOracle::new(pg(), &pool);
    assert_eq!(
        o.check(at, "select 1\nselect 2", &[r(0, 8), r(9, 17)]),
        FragmentVerdict::Unavailable
    );
    // A stale document version: nothing is parsed.
    let current = Arc::new(AtomicU64::new(2));
    let o = OwnStrictOracle::new(mysql(), &pool).at_version(DocVersion {
        current,
        version: 1,
    });
    assert_eq!(
        o.check(at, "select * from t\n\nselect 1", &[r(0, 15), r(17, 25)]),
        FragmentVerdict::Unavailable
    );
}

// ## m5-t46 (SPLIT-03, R-M5-30)
#[test]
fn mysql_insert_then_blank_line_select_merges_with_own_strict() {
    let pool = ParsePool::new(1);
    let refined = |text: &str| {
        let doc = SqlDocument::new(text.to_string(), mysql(), ClientFlavor::None).snapshot();
        let r = refine(&doc, 0, &OwnStrictOracle::new(mysql(), &pool));
        let stmts: Vec<String> = r
            .items
            .iter()
            .filter_map(Item::statement)
            .map(|s| text[s.strict].to_string())
            .collect();
        (doc.editor_split().statements().count(), stmts, r)
    };
    // The plan's text: the splitter keeps it whole already (`INSERT` continues one start word).
    let text = "INSERT INTO t\n\nSELECT * FROM s";
    assert_eq!(refined(text).1, [text]);
    // Cut by the splitter (two start words), whole to the Strict parser: merged back.
    let text = "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x";
    let (cut, stmts, r) = refined(text);
    assert_eq!(cut, 2);
    assert_eq!(stmts, [text]);
    assert_eq!(r.merged, [TextRange::new(37.into(), 43.into())]);
    // A missing `;` (a client parameter in it, normalised to `?`): confirmed.
    let (_, stmts, r) = refined("select * from t where a = :id\n\nselect 1");
    assert_eq!(stmts, ["select * from t where a = :id", "select 1"]);
    assert_eq!(r.confirmed, [TextRange::new(31.into(), 37.into())]);
}

#[test]
fn parse_pool_threads_have_the_big_stack() {
    let pool = ParsePool::new(2);
    assert_eq!(pool.threads(), 2);
    assert_eq!(pool.run(pool::on_big_stack), Ok(true));
    assert_eq!(pool.run_blocking(pool::on_big_stack), Ok(true));
    assert!(
        !pool::on_big_stack(),
        "the test thread is not a big-stack thread"
    );
    // `run` and `spawn` use the pool's own threads.
    let name = pool
        .run(|| std::thread::current().name().map(str::to_owned))
        .unwrap()
        .unwrap_or_default();
    assert!(
        name.starts_with("hacivat-parse-") && !name.contains("blocking"),
        "{name}"
    );
    let (tx, rx) = mpsc::channel();
    for _ in 0..4 {
        let tx = tx.clone();
        pool.spawn(Box::new(move || {
            let name = std::thread::current().name().map(str::to_owned);
            tx.send((pool::on_big_stack(), name)).unwrap();
        }))
        .unwrap();
    }
    for _ in 0..4 {
        let (big, name) = rx.recv().unwrap();
        assert!(big);
        assert!(name.unwrap_or_default().starts_with("hacivat-parse-"));
    }
}

/// Recursion that needs at least 4 MiB of stack: each level holds a 64 KiB local, and debug
/// builds may double the frame, so a quarter of the 16 MiB is used at most. A default 2 MiB std
/// thread (or the 512 KiB GPUI worker on macOS) would overflow and abort the process.
fn deep(n: u32) -> u32 {
    let buf = std::hint::black_box([n as u8; 64 * 1024]);
    if n == 0 {
        u32::from(buf[0])
    } else {
        deep(n - 1).wrapping_add(u32::from(buf[1]))
    }
}

fn deep_levels() -> u32 {
    u32::try_from(PARSER_STACK_BYTES / (64 * 1024) / 4).unwrap()
}

#[test]
fn pool_threads_really_have_sixteen_mib() {
    let pool = ParsePool::new(1);
    let (tx, rx) = mpsc::channel();
    let levels = deep_levels();
    // On the pool's own thread, through the queue.
    pool.spawn(Box::new(move || {
        let name = std::thread::current().name().map(str::to_owned);
        tx.send((deep(levels), name)).unwrap();
    }))
    .unwrap();
    let (_, name) = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    assert_eq!(name.as_deref(), Some("hacivat-parse-0"));
    // And on `run_blocking`'s scoped thread.
    assert!(pool.run_blocking(move || deep(levels)).is_ok());
}

/// Release builds keep each level near its 64 KiB local, so about 12 MiB of frames run on a pool
/// thread: room a 2 MiB thread does not have, with a quarter of the 16 MiB left over (fix round
/// 2, N9). Debug builds may double the frames, so this variant is release-only (CI runs the
/// release suite).
#[cfg(not(debug_assertions))]
#[test]
fn twelve_mib_of_frames_fit_a_pool_thread_in_release() {
    let levels = u32::try_from(12 * 1024 * 1024 / (64 * 1024)).unwrap();
    let pool = ParsePool::new(1);
    assert!(pool.run(move || deep(levels)).is_ok());
}

#[test]
fn run_blocking_on_a_pool_thread_runs_inline() {
    let pool = std::sync::Arc::new(ParsePool::new(1));
    let (tx, rx) = mpsc::channel();
    let inner = std::sync::Arc::clone(&pool);
    pool.spawn(Box::new(move || {
        // With one thread, a nested wait on the same pool would deadlock; both forms run inline.
        let here = std::thread::current().id();
        let borrowed = inner.run_blocking(|| std::thread::current().id() == here);
        let owned = inner.run(move || std::thread::current().id() == here);
        tx.send((borrowed, owned)).unwrap();
    }))
    .unwrap();
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)),
        Ok((Ok(true), Ok(true)))
    );
}

#[test]
fn a_panicking_job_is_an_error_not_a_dead_thread() {
    let pool = ParsePool::new(1);
    pool.spawn(Box::new(|| panic!("job panics"))).unwrap();
    let (tx, rx) = mpsc::channel();
    pool.spawn(Box::new(move || tx.send(pool::on_big_stack()).unwrap()))
        .unwrap();
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true)
    );
    assert_eq!(
        pool.run(|| -> u8 { panic!("owned job panics") }),
        Err(PoolError::JobPanicked)
    );
    assert_eq!(
        pool.run_blocking(|| -> u8 { panic!("blocking job panics") }),
        Err(PoolError::JobPanicked)
    );
    // The single pool thread still serves.
    assert_eq!(pool.run(|| 7), Ok(7));
}

#[test]
fn green_keys_separate_everything_a_parse_depends_on() {
    let ctx = pg();
    let t = ParseMode::Tolerant;
    let e = Limits::EDITOR;
    let a = GreenKey::new(&ctx, t, e, "SELECT 1");
    assert_eq!(a, GreenKey::new(&ctx, t, e, "SELECT 1"));
    assert_ne!(a, GreenKey::new(&mysql(), t, e, "SELECT 1"), "dialect");
    let mut other_modes = ctx;
    other_modes.modes = LexModes {
        standard_conforming_strings: !ctx.modes.standard_conforming_strings,
        ..ctx.modes
    };
    assert_ne!(
        a,
        GreenKey::new(&other_modes, t, e, "SELECT 1"),
        "lex modes"
    );
    let v17 = DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(17, 0, 0)));
    let v18 = DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(18, 0, 0)));
    assert_ne!(
        GreenKey::new(&v17, t, e, "SELECT 1"),
        GreenKey::new(&v18, t, e, "SELECT 1"),
        "server version"
    );
    assert_ne!(
        a,
        GreenKey::new(&ctx, ParseMode::Strict, e, "SELECT 1"),
        "mode"
    );
    assert_ne!(
        GreenKey::new(&ctx, ParseMode::Probe { marker: 1.into() }, e, "SELECT 1"),
        GreenKey::new(&ctx, ParseMode::Probe { marker: 2.into() }, e, "SELECT 1"),
        "probe marker"
    );
    assert_ne!(
        a,
        GreenKey::new(&ctx, t, Limits::STRICT, "SELECT 1"),
        "limits"
    );
    assert_ne!(a, GreenKey::new(&ctx, t, e, "SELECT 2"), "text");

    // A cached entry is the whole parse, limit hit included.
    let cache = GreenCache::new(1);
    let mut p: CachedParse = parse_statement("SELECT 1", &ctx, t, e);
    p.limits_hit = Some(LimitKind::TooDeep);
    cache.insert(a, "SELECT 1", p.clone());
    assert_eq!(cache.get(&a, "SELECT 1"), Some(p.clone()));
    let b = GreenKey::new(&ctx, t, e, "SELECT 2");
    cache.insert(b, "SELECT 2", p);
    assert_eq!(
        cache.get(&a, "SELECT 1"),
        None,
        "capacity 1 evicts the older entry"
    );
}

#[test]
fn a_hash_collision_is_a_miss_not_another_statements_tree() {
    let ctx = pg();
    let (t, e) = (ParseMode::Tolerant, Limits::EDITOR);
    // Two texts forced onto one key (same context, mode, limits and hash).
    let key = GreenKey::with_hash(&ctx, t, e, 42);
    let cache = GreenCache::new(4);
    let p = parse_statement("SELECT 1", &ctx, t, e);
    cache.insert(key, "SELECT 1", p.clone());
    assert_eq!(cache.get(&key, "SELECT 1"), Some(p));
    // Same length, other bytes; and another length.
    assert_eq!(cache.get(&key, "DELETE 1"), None);
    assert_eq!(cache.get(&key, "SELECT 11"), None);
    assert_eq!(cache.get(&key, ""), None);
}

/// The rules of `core.ungram`, comments removed: rule name to body.
fn core_rules() -> BTreeMap<String, String> {
    let src = include_str!("../grammar/core.ungram");
    let text: String = src
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let mut rules = BTreeMap::new();
    let mut name: Option<String> = None;
    let mut body = String::new();
    for line in text.lines() {
        let head = line.split_once('=').filter(|(n, _)| {
            !line.starts_with(char::is_whitespace)
                && !n.trim().is_empty()
                && n.trim().chars().all(|c| c.is_ascii_alphanumeric())
        });
        if let Some((n, rest)) = head {
            if let Some(prev) = name.take() {
                rules.insert(prev, std::mem::take(&mut body));
            }
            name = Some(n.trim().to_string());
            body.push_str(rest);
        } else {
            body.push(' ');
            body.push_str(line);
        }
    }
    if let Some(prev) = name {
        rules.insert(prev, body);
    }
    rules
}

#[test]
fn core_ungram_declares_every_dialects_optional_children() {
    let rules = core_rules();
    let has = |rule: &str, needles: &[&str]| {
        let body = rules
            .get(rule)
            .unwrap_or_else(|| panic!("core.ungram has no rule {rule}"));
        for n in needles {
            assert!(body.contains(n), "{rule} lacks {n}: {body}");
        }
    };
    // PG `DISTINCT ON`, MySQL `DISTINCTROW` and `STRAIGHT_JOIN` (modifier and join).
    has(
        "DistinctClause",
        &["'DISTINCT' DistinctOn?", "'DISTINCTROW'"],
    );
    has("DistinctOn", &["'ON'"]);
    has(
        "SelectModifiers",
        &["'STRAIGHT_JOIN'", "'SQL_CALC_FOUND_ROWS'"],
    );
    has("JoinType", &["'STRAIGHT_JOIN'", "'NATURAL'"]);
    // MySQL `INTO OUTFILE|DUMPFILE|@v`, PG `INTO [TEMP] TABLE`.
    has(
        "IntoTarget",
        &["IntoTable", "IntoOutfile", "IntoDumpfile", "IntoVars"],
    );
    has("IntoOutfile", &["'OUTFILE'"]);
    has("SelectCore", &["IntoClause?"]);
    // Table references: PG `ONLY`/`TABLESAMPLE`, MySQL index hints and partitions, SQLite
    // `INDEXED BY`/`NOT INDEXED`, MariaDB `FOR SYSTEM_TIME`.
    has(
        "TableRef",
        &[
            "'ONLY'?",
            "TableSample?",
            "IndexHint*",
            "IndexedBy?",
            "PartitionList?",
            "SystemTimeClause?",
        ],
    );
    has("IndexedBy", &["'INDEXED' 'BY'", "'NOT' 'INDEXED'"]);
    has("IndexHint", &["'USE'", "'FORCE'", "'IGNORE'"]);
    has("SubqueryRef", &["'LATERAL'?"]);
    // Locking: PG strengths with NOWAIT/SKIP LOCKED, MySQL `LOCK IN SHARE MODE`.
    has(
        "LockingClause",
        &["'NOWAIT'", "'SKIP' 'LOCKED'", "'LOCK' 'IN' 'SHARE' 'MODE'"],
    );
    has("LockStrength", &["'NO' 'KEY' 'UPDATE'", "'KEY' 'SHARE'"]);
    has(
        "SelectStmt",
        &["LockingClause*", "FetchClause?", "LimitClause?"],
    );
    has("GroupByClause", &["'WITH' 'ROLLUP'"]);
    has("FetchClause", &["'WITH' 'TIES'"]);
    // RETURNING on PG, MariaDB, SQLite (INSERT, UPDATE, DELETE, MERGE), PG 18 OLD/NEW.
    for stmt in ["InsertStmt", "UpdateStmt", "DeleteStmt", "MergeStmt"] {
        has(stmt, &["ReturningClause?", "WithClause?"]);
    }
    has("ReturningClause", &["ReturningWith?"]);
    // Upserts and conflict resolution: PG/SQLite ON CONFLICT, MySQL ON DUPLICATE KEY, SQLite
    // `OR <action>`, MySQL INSERT … SET and priorities, PG OVERRIDING.
    has(
        "InsertStmt",
        &[
            "'REPLACE'",
            "ConflictResolution?",
            "OnConflictClause*",
            "OnDuplicateKeyClause?",
            "OverridingClause?",
            "InsertPriority?",
            "'IGNORE'?",
            "RowAlias?",
        ],
    );
    has("InsertSource", &["InsertSetList", "DefaultValues"]);
    has(
        "UpdateStmt",
        &[
            "ConflictResolution?",
            "FromClause?",
            "OrderByClause?",
            "LimitClause?",
            "WhereCurrentOf",
        ],
    );
    has(
        "DeleteStmt",
        &[
            "DeleteUsing?",
            "DeleteTargets?",
            "OrderByClause?",
            "LimitClause?",
        ],
    );
    has("MergeWhen", &["'SOURCE'", "'TARGET'"]);
    // DDL: PG PARTITION BY/INHERITS/LIKE, MySQL table options, SQLite WITHOUT ROWID/STRICT.
    has(
        "CreateTableStmt",
        &[
            // ## m5-t14b (named exception): PostgreSQL's `PARTITION BY RANGE|LIST|HASH (…)` is
            // `pg_stmt.ungram`'s `PartitionSpec`.
            "(PartitionByClause | PartitionSpec)?",
            "InheritsClause?",
            "TableOptions?",
            "CreateTableAs?",
            "IfNotExists?",
        ],
    );
    has("TableOption", &["'WITHOUT' 'ROWID'", "'STRICT'"]);
    has(
        "ColumnConstraintKind",
        &["GeneratedConstraint", "AutoIncrement", "OnUpdateConstraint"],
    );
    has("PrimaryKeyConstraint", &["'AUTOINCREMENT'?"]);
    has(
        "CreateIndexStmt",
        &["'CONCURRENTLY'?", "WhereClause?", "'FULLTEXT'"],
    );
    has(
        "CreateViewStmt",
        &[
            "OrReplace?",
            "ViewAlgorithm?",
            "DefinerClause?",
            "'MATERIALIZED'?",
            "CheckOption?",
        ],
    );
    has(
        "CreateTriggerStmt",
        &["TriggerTiming", "'ON'", "TriggerOrder?", "TriggerAction"],
    );
    has(
        "AlterAction",
        &["ModifyColumn", "ChangeColumn", "RenameColumn"],
    );
    has("ExplainStmt", &["'QUERY' 'PLAN'", "'DESCRIBE'"]);
    has("BeginStmt", &["'DEFERRED'", "'IMMEDIATE'", "'EXCLUSIVE'"]);
    // Expressions: PG `::`, subscripts, ARRAY, OPERATOR(), AT TIME ZONE; MySQL REGEXP, SOUNDS
    // LIKE, MEMBER OF, DIV, XOR; SQLite GLOB, MATCH; MariaDB NEXT VALUE FOR.
    has("CastExpr", &["'::'"]);
    has(
        "LikeExpr",
        &["'ILIKE'", "'SIMILAR' 'TO'", "'REGEXP'", "'GLOB'", "'MATCH'"],
    );
    has(
        "BinOp",
        &[
            "OperatorName",
            "'SOUNDS' 'LIKE'",
            "'MEMBER' 'OF'",
            "'DIV'",
            "'XOR'",
        ],
    );
    has("IsExpr", &["'DISTINCT' 'FROM'"]);
    has(
        "Expr",
        &[
            "ArrayExpr",
            "IndexExpr",
            "AtTimeZoneExpr",
            "NextValueExpr",
            "MissingExpr",
        ],
    );
    has(
        "CallExpr",
        &["WithinGroupClause?", "FilterClause?", "OverClause?"],
    );
    has("WithClause", &["'RECURSIVE'?"]);
    has(
        "CommonTableExpr",
        &["Materialized?", "SearchClause?", "CycleClause?"],
    );
}

/// ## m5-t17 (named exception): the shared `Stmt` and `Expr` enums name the statements and
/// expressions a dialect fragment defines (`sqlite_stmt.ungram`: `PragmaStmt`, …, `RaiseExpr`).
const FRAGMENT_RULES_NAMED_BY_CORE: &[&str] = &[
    "PragmaStmt",
    "AttachStmt",
    "DetachStmt",
    "VacuumStmt",
    "ReindexStmt",
    "AnalyzeStmt",
    "CreateVirtualTableStmt",
    "RaiseExpr",
    // ## m5-t14b: PostgreSQL's statements and `CreateTableStmt`'s partition key (`pg_stmt.ungram`).
    "CreateSequenceStmt",
    "AlterSequenceStmt",
    "CreateTypeStmt",
    "CreateDomainStmt",
    "CreateExtensionStmt",
    "CreatePolicyStmt",
    "AlterStmt",
    "RenameStmt",
    "CommentStmt",
    "ResetStmt",
    "CopyStmt",
    "CallStmt",
    "DoStmt",
    "LockStmt",
    "PrepareStmt",
    "ExecuteStmt",
    "DeallocateStmt",
    "DeclareCursorStmt",
    "FetchStmt",
    "CloseStmt",
    "ListenStmt",
    "UnlistenStmt",
    "NotifyStmt",
    "DiscardStmt",
    "RefreshMatviewStmt",
    // ## m5-t26 (R-M5-92, named exception): `DROP OWNED BY`.
    "DropOwnedStmt",
    "PartitionSpec",
    // ## m5-t14c: PostgreSQL's DDL nodes core names (`pg_stmt.ungram`).
    "OfType",
    "ConstraintAttribute",
    "TableNotNull",
    "ExcludeElem",
    "AlterTableCmd",
    "AlterColumnCmd",
    "SequenceOption",
    "RelOptions",
    "ObjectSignature",
    "SignedNumber",
    // ## m5-t14c: PostgreSQL's expression and table-function nodes (`pg_expr.ungram`).
    "PgFuncCall",
    "JsonTable",
    "XmlTable",
    "OverlapsExpr",
    "ColumnTarget",
    "RowsFrom",
    // ## m5-t15 (named exception): `mysql_query.ungram`'s `MatchExpr`, `DualTable`.
    "MatchExpr",
    "DualTable",
    // ## m5-t16: MySQL's/MariaDB's statements and the parts core names (`mysql_stmt.ungram`).
    "CreateEventStmt",
    "CreateUserStmt",
    "CreateRoleStmt",
    "UseStmt",
    "XaStmt",
    "LoadDataStmt",
    "UnlockStmt",
    "HandlerStmt",
    "AdminStmt",
    "CompoundStmt",
    "IfStmt",
    "CaseStmt",
    "LoopStmt",
    "WhileStmt",
    "RepeatStmt",
    "LeaveStmt",
    "IterateStmt",
    "ReturnStmt",
    "DeclareStmt",
    "DeclareHandlerStmt",
    "OpenStmt",
    "FetchCursorStmt",
    "CloseCursorStmt",
    "SignalStmt",
    "GetDiagnosticsStmt",
    "UserName",
    "UserSpec",
    "SetPassword",
    "PrivLevel",
    "PartitionOptions",
    "ShowFrom",
    // ## m5-t16b (named exception): `SHOW COUNT(*)` (`mysql_stmt.ungram`).
    "ShowCount",
];

#[test]
fn every_core_rule_is_referenced_or_a_root_and_defined_before_use() {
    let rules = core_rules();
    let fragments: String = [
        "../grammar/sqlite_stmt.ungram",
        // ## m5-t15 (named exception).
        "../grammar/mysql_query.ungram",
        // ## m5-t14b (named exception).
        "../grammar/pg_stmt.ungram",
        // ## m5-t14c (named exception).
        "../grammar/pg_expr.ungram",
        // ## m5-t16 (named exception).
        "../grammar/mysql_stmt.ungram",
    ]
    .iter()
    .map(|f| {
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join(f),
        )
        .unwrap()
    })
    .collect();
    for name in FRAGMENT_RULES_NAMED_BY_CORE {
        assert!(
            fragments
                .lines()
                .any(|l| l.starts_with(&format!("{name} ="))),
            "{name} is defined by a fragment"
        );
    }
    for (name, body) in &rules {
        for word in body.split(|c: char| !c.is_ascii_alphanumeric()) {
            let is_rule_ref = word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && word.chars().any(|c| c.is_ascii_lowercase());
            if is_rule_ref {
                assert!(
                    rules.contains_key(word) || FRAGMENT_RULES_NAMED_BY_CORE.contains(&word),
                    "{name} names undefined rule {word}"
                );
            }
        }
    }
    for name in rules.keys() {
        let referenced = rules.values().any(|b| {
            b.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w == name)
        });
        assert!(referenced || name == "SourceFile", "unused rule {name}");
    }
}
