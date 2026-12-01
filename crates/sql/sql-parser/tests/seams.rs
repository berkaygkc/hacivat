//! M5 Task 1a: the parser seams fail closed (F31) until Tasks 4a/4b and 13-17 land, the parse
//! pool runs every job on a big stack (R-M5-25), and `core.ungram` declares every dialect's
//! optional children up front (GC "Grammar sources").

use std::collections::BTreeMap;
use std::sync::mpsc;

use sql_dialect::{DialectCtx, DialectId, LexModes};
use sql_parser::incremental::{CachedParse, GreenCache, GreenKey};
use sql_parser::pool::{self, PARSER_STACK_BYTES, ParsePool};
use sql_parser::split_check::OwnStrictOracle;
use sql_parser::{
    Fragment, LimitKind, Limits, ParseErrorCode, ParseMode, StrictParseError, parse_fragment,
    parse_statement, statement_head, validate_strict,
};
use sql_split::refine::{FragmentOracle, FragmentVerdict};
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
    let p = parse_statement("SELECT 1", &pg(), ParseMode::Tolerant, Limits::EDITOR);
    let root = SyntaxNode::new_root(p.green.clone());
    assert_eq!(root.text().to_string(), "SELECT 1");
    assert_eq!(root.kind(), SyntaxKind::UNKNOWN_STMT);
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
                assert!(validate_strict(&p, &ctx).is_err());
                assert!(p.expected_at_marker.is_none());
            }
        }
    }
}

#[test]
fn stub_strict_rejects() {
    let p = parse_statement("SELECT 1", &pg(), ParseMode::Strict, Limits::STRICT);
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
        (1000, 15_000_000, u32::MAX, u32::MAX)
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
    assert!(statement_head("CREATE VIEW v AS SELECT 1", &mysql()).is_none());
    assert!(statement_head("CREATE OR REPLACE FUNCTION f() RETURNS int AS $$ $$", &pg()).is_none());
    assert!(
        statement_head(
            "CREATE TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; END",
            &sqlite()
        )
        .is_none()
    );
}

#[test]
fn stub_fragment_is_one_error_node_and_strict_rejects_it() {
    for frag in [Fragment::Expr, Fragment::SortList] {
        let p = parse_fragment("a = 1", frag, &pg(), ParseMode::Strict, Limits::STRICT);
        let root = SyntaxNode::new_root(p.green.clone());
        assert_eq!(root.kind(), SyntaxKind::ERROR);
        assert_eq!(root.text().to_string(), "a = 1");
        assert!(
            p.errors
                .iter()
                .any(|e| e.code == ParseErrorCode::NotImplemented)
        );
        assert!(validate_strict(&p, &pg()).is_err());
    }
}

#[test]
fn stub_own_strict_oracle_is_unavailable() {
    let v = OwnStrictOracle.check("SELECT 1; SELECT 2", &[TextRange::new(0.into(), 8.into())]);
    assert_eq!(v, FragmentVerdict::Unavailable);
}

#[test]
fn parse_pool_threads_have_the_big_stack() {
    let pool = ParsePool::new(2);
    assert_eq!(pool.threads(), 2);
    assert!(pool.run_blocking(pool::on_big_stack));
    assert!(
        !pool::on_big_stack(),
        "the test thread is not a big-stack thread"
    );
    // Spawned jobs run on the pool's marked threads too.
    let (tx, rx) = mpsc::channel();
    for _ in 0..4 {
        let tx = tx.clone();
        pool.spawn(Box::new(move || {
            let name = std::thread::current().name().map(str::to_owned);
            tx.send((pool::on_big_stack(), name)).unwrap();
        }));
    }
    for _ in 0..4 {
        let (big, name) = rx.recv().unwrap();
        assert!(big);
        assert!(name.unwrap_or_default().starts_with("hacivat-parse-"));
    }
}

#[test]
fn pool_threads_really_have_sixteen_mib() {
    // Recursion that needs at least 4 MiB of stack completes on the pool (a default 2 MiB std
    // thread would overflow and abort); each level holds a 64 KiB local, and debug builds may
    // double the frame, so a quarter of the stack is used at most.
    fn deep(n: u32) -> u32 {
        let buf = std::hint::black_box([n as u8; 64 * 1024]);
        if n == 0 {
            u32::from(buf[0])
        } else {
            deep(n - 1).wrapping_add(u32::from(buf[1]))
        }
    }
    let levels = u32::try_from(PARSER_STACK_BYTES / (64 * 1024) / 4).unwrap();
    let pool = ParsePool::new(1);
    let _ = pool.run_blocking(move || deep(levels));
}

#[test]
fn run_blocking_on_a_pool_thread_runs_inline() {
    let pool = std::sync::Arc::new(ParsePool::new(1));
    let (tx, rx) = mpsc::channel();
    let inner = std::sync::Arc::clone(&pool);
    pool.spawn(Box::new(move || {
        // With one thread, a nested wait on the same pool would deadlock; it runs inline.
        let here = std::thread::current().id();
        let same = inner.run_blocking(|| std::thread::current().id() == here);
        tx.send(same).unwrap();
    }));
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true)
    );
}

#[test]
fn a_panicking_job_does_not_kill_the_pool_thread() {
    let pool = ParsePool::new(1);
    pool.spawn(Box::new(|| panic!("job panics")));
    let (tx, rx) = mpsc::channel();
    pool.spawn(Box::new(move || tx.send(pool::on_big_stack()).unwrap()));
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true)
    );
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.run_blocking(|| -> u8 { panic!("blocking job panics") })
    }));
    assert!(r.is_err(), "the panic reaches the caller of run_blocking");
}

#[test]
fn green_keys_never_share_across_dialects_or_modes() {
    let pg_modes = LexModes::default_for(DialectId::Postgres);
    let a = GreenKey::new(DialectId::Postgres, pg_modes, "SELECT 1");
    assert_eq!(a, GreenKey::new(DialectId::Postgres, pg_modes, "SELECT 1"));
    assert_ne!(a, GreenKey::new(DialectId::MySql, pg_modes, "SELECT 1"));
    let other = LexModes {
        standard_conforming_strings: !pg_modes.standard_conforming_strings,
        ..pg_modes
    };
    assert_ne!(a, GreenKey::new(DialectId::Postgres, other, "SELECT 1"));
    assert_ne!(a, GreenKey::new(DialectId::Postgres, pg_modes, "SELECT 2"));

    let cache = GreenCache::new(1);
    let p = parse_statement("SELECT 1", &pg(), ParseMode::Tolerant, Limits::EDITOR);
    let cached = CachedParse {
        green: p.green.clone(),
        errors: p.errors.clone(),
    };
    cache.insert(a, cached.clone());
    assert_eq!(cache.get(&a), Some(cached));
    let b = GreenKey::new(DialectId::Postgres, pg_modes, "SELECT 2");
    cache.insert(
        b,
        CachedParse {
            green: p.green,
            errors: Vec::new(),
        },
    );
    assert_eq!(cache.get(&a), None, "capacity 1 evicts the older entry");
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
            "PartitionByClause?",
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

#[test]
fn every_core_rule_is_referenced_or_a_root_and_defined_before_use() {
    let rules = core_rules();
    for (name, body) in &rules {
        for word in body.split(|c: char| !c.is_ascii_alphanumeric()) {
            let is_rule_ref = word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && word.chars().any(|c| c.is_ascii_lowercase());
            if is_rule_ref {
                assert!(
                    rules.contains_key(word),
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
