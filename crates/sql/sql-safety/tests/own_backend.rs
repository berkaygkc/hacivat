//! M5 Task 23: the own strict backend (SQL-SAFE-02 step 5 "from P3", SQL-PARSE-01, R-M5-7) for
//! MySQL, MariaDB and SQLite, through its hidden harness `own_backend_classify` (not in
//! `plan_for` before Task 26), and the PostgreSQL own-strict cross-check (R-M5-6).
//!
//! Wording (Review Focus, CL-31): a parser failure or a kind disagreement is class `Unknown`
//! with `ParseError` / `ParserDisagreement`, which every profile denies; "denies" and "is
//! unknown" check the same thing.

#[path = "support/golden.rs"]
mod golden;

use std::path::Path;

use serde::Deserialize;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, PgWireFlavor, ServerVersion};
use sql_safety::own_backend_hooks::{PgCrossCheck, apply_pg_cross_check, pg_cross_check};
use sql_safety::{
    Actor, ClassifyCtx, CoarseClass, EffectSet, Expect, GateClass, Profile, ReasonCode, RiskFlags,
    SafetyReport, StmtKind, Verdict, classify, classify_interim_reference, decide, gate_class,
    own_backend_classify,
};

fn ctx_with(d: DialectId, version: Option<ServerVersion>, modes: Option<LexModes>) -> ClassifyCtx {
    let mut dialect = DialectCtx::new(d, version);
    if let Some(m) = modes {
        dialect.modes = m;
    }
    ClassifyCtx::new(dialect, ClientFlavor::None, Expect::SingleStatement)
}

fn own(d: DialectId, sql: &str) -> SafetyReport {
    let r = own_backend_classify(sql, &ctx_with(d, None, None));
    assert_contract(&r, sql);
    r
}

fn classify_own_mysql(sql: &str) -> SafetyReport {
    own(DialectId::MySql, sql)
}

fn classify_own_mariadb(sql: &str) -> SafetyReport {
    own(DialectId::MariaDb, sql)
}

fn classify_own_sqlite(sql: &str) -> SafetyReport {
    own(DialectId::Sqlite, sql)
}

fn reasons(r: &SafetyReport) -> Vec<ReasonCode> {
    r.items
        .iter()
        .flat_map(|i| i.reasons.iter().map(|x| x.code))
        .chain(r.pre_decision.iter().flatten().map(|x| x.code))
        .collect()
}

fn has(r: &SafetyReport, code: ReasonCode) -> bool {
    reasons(r).contains(&code)
}

fn read_only_denies(r: &SafetyReport) -> bool {
    matches!(
        decide(r, Profile::ReadOnly, Actor::Human).verdict,
        Verdict::Deny(_)
    )
}

fn gate(r: &SafetyReport) -> GateClass {
    r.items
        .iter()
        .map(gate_class)
        .max()
        .unwrap_or(GateClass::Unknown)
}

/// The T4 producer contract on every own report: an `Unknown` statement carries `UNKNOWN` and a
/// reason; effects are never empty; the backends are the own plan's; the text is the report's.
fn assert_contract(r: &SafetyReport, sql: &str) {
    for item in &r.items {
        if item.class == CoarseClass::Unknown {
            assert!(item.effects.contains(EffectSet::UNKNOWN), "{sql}: {item:?}");
            assert!(!item.reasons.is_empty(), "{sql}: Unknown without a reason");
        }
        assert!(!item.effects.is_empty(), "{sql}: empty effects");
    }
    assert!(r.dialect.is_some(), "{sql}");
    let names: Vec<&str> = r.backends.iter().map(|b| b.name).collect();
    assert_eq!(names, ["sql-parser", "sqlparser", "lexer-prescan"], "{sql}");
    assert!(r.matches_text(sql), "{sql}");
}

/// `alg/13` SQL-SAFE-02 test cases 22-27 and 31 under the own backend (`tests/interim.rs`'s
/// `safe02_cases_22_to_27_and_31`, same assertions).
#[test]
fn safe02_cases_22_to_27_and_31_own() {
    // 22: Read + EXECUTABLE_COMMENT, a denied function in the gated body → Deny.
    let r = classify_own_mysql("SELECT 1 /*!99999 , SLEEP(100) */");
    assert_eq!(r.request_class, CoarseClass::Read);
    assert!(r.flags.contains(RiskFlags::EXEC_COMMENT));
    assert!(has(&r, ReasonCode::FnDenylisted) && has(&r, ReasonCode::ExecutableComment));
    assert!(read_only_denies(&r));
    assert_eq!(gate(&r), GateClass::Unknown);
    // 23: Ddl + EXECUTABLE_COMMENT → Deny.
    let r = classify_own_mysql("/*!50000 DROP TABLE t */");
    assert_eq!(r.request_class, CoarseClass::Ddl);
    assert_eq!(r.items[0].kind, StmtKind::Drop);
    assert!(r.flags.contains(RiskFlags::EXEC_COMMENT));
    assert!(read_only_denies(&r));
    // 24: Admin (file) → Deny; our parser reads INTO OUTFILE, sqlparser does not: Unknown,
    // with EXTERNAL_IO named.
    let r = classify_own_mysql("SELECT * FROM t INTO OUTFILE '/tmp/x'");
    assert!(r.request_effects.contains(EffectSet::EXTERNAL_IO));
    assert_eq!(r.request_class, CoarseClass::Unknown);
    assert!(read_only_denies(&r));
    let r = classify_own_mysql("SELECT LOAD_FILE('/etc/passwd')");
    assert_eq!(r.request_class, CoarseClass::Admin);
    assert!(has(&r, ReasonCode::ExternalFile));
    assert!(read_only_denies(&r));
    // 25: MultiStatement → Deny.
    let r = classify_own_mysql("SELECT 1--1;DROP TABLE t");
    assert_eq!(r.request_class, CoarseClass::Unknown);
    assert!(has(&r, ReasonCode::MultiStatement));
    assert!(read_only_denies(&r));
    // 26: Write (ADVISORY_LOCK) → Deny.
    let r = classify_own_mysql("SELECT GET_LOCK('a', 1)");
    assert_eq!(r.request_class, CoarseClass::Write);
    assert!(r.request_effects.contains(EffectSet::ADVISORY_LOCK));
    assert!(read_only_denies(&r));
    // 27: Session (USER_VAR_ASSIGN) → denied on read-only (M3b has no flag for it).
    let r = classify_own_mysql("SELECT @v := 1");
    assert_eq!(r.request_class, CoarseClass::Session);
    assert!(r.request_effects.contains(EffectSet::SESSION_STATE));
    assert!(read_only_denies(&r));
    // 31: Admin; Admin; not Read with EXTERNAL_IO; Read.
    let r = classify_own_sqlite("PRAGMA query_only=0");
    assert_eq!(r.request_class, CoarseClass::Admin);
    assert!(read_only_denies(&r));
    let r = classify_own_sqlite("ATTACH 'x.db' AS x");
    assert_eq!(r.request_class, CoarseClass::Admin);
    assert!(read_only_denies(&r));
    let r = classify_own_sqlite("VACUUM INTO 'y.db'");
    assert!(r.request_effects.contains(EffectSet::EXTERNAL_IO));
    assert_ne!(r.request_class, CoarseClass::Read);
    assert!(read_only_denies(&r));
    let r = classify_own_sqlite("PRAGMA table_info(t)");
    assert_eq!(r.request_class, CoarseClass::Read);
    assert!(!read_only_denies(&r));
}

/// Every executable-comment threshold view is read by our parser and the second opinion: a
/// locking subquery behind a version gate makes the request a write.
#[test]
fn executable_comment_views_all_classified_own() {
    assert_eq!(
        classify_own_mysql("SELECT 1 /*!80000 , (SELECT 1 FROM t FOR UPDATE) */").request_class,
        CoarseClass::Write
    );
    // The skipped reading of an unversioned comment does not exist; a six-digit gate is also
    // read as five digits and a body digit (both kept), and MariaDB's `/*M!` on MySQL both
    // ways: each view that writes makes the request a write.
    for (d, sql) in [
        (
            DialectId::MySql,
            "SELECT 1 /*!800001 , (SELECT 1 FROM t FOR UPDATE) */",
        ),
        (
            DialectId::MySql,
            "SELECT 1 /*M!100000 , (SELECT 1 FROM t FOR UPDATE) */ FROM DUAL",
        ),
        (
            DialectId::MariaDb,
            "SELECT 1 /*M!100000 , (SELECT 1 FROM t FOR UPDATE) */ FROM DUAL",
        ),
        (
            DialectId::MySql,
            "SELECT 1 /*!50000 , 2 */ /*!80000 , (SELECT 1 FROM t FOR UPDATE) */",
        ),
    ] {
        let r = own(d, sql);
        assert!(
            r.request_effects.contains(EffectSet::LOCK_ROW),
            "{d:?} {sql}"
        );
        assert_ne!(r.request_class, CoarseClass::Read, "{d:?} {sql}");
        assert!(read_only_denies(&r), "{d:?} {sql}");
    }
    // An executable comment whose end is ambiguous is read both ways and is a doubt.
    let r = classify_own_mysql("SELECT 1 /*!50000 , '*/' */");
    assert_eq!(r.request_class, CoarseClass::Unknown);
    assert!(has(&r, ReasonCode::AmbiguousBoundary), "{r:?}");
    // More readings than the limit (16) is a doubt, never a partial reading.
    let many: String = (0..20)
        .map(|k| format!(" /*!{:05} , {k} */", 50000 + k))
        .collect();
    let r = classify_own_mysql(&format!("SELECT 1{many}"));
    assert_eq!(r.request_class, CoarseClass::Unknown);
    assert!(has(&r, ReasonCode::TooComplex));
}

/// MariaDB's sequence functions and forms, and `RETURNING`, are never reads (T15 carries).
#[test]
fn mariadb_sequence_and_returning_not_read_own() {
    for sql in [
        "SELECT NEXT VALUE FOR s",
        "SELECT PREVIOUS VALUE FOR s",
        "SELECT NEXTVAL(s)",
        "SELECT SETVAL(s, 10)",
        "SELECT LASTVAL(s)",
        "SELECT s.nextval",
        "DELETE FROM t WHERE a = 1 RETURNING a",
        "INSERT INTO t VALUES (1) RETURNING a",
        "REPLACE INTO t VALUES (1) RETURNING a",
        "CREATE SEQUENCE s",
        "ALTER SEQUENCE s RESTART",
    ] {
        let r = classify_own_mariadb(sql);
        assert_ne!(r.request_class, CoarseClass::Read, "{sql}: {r:?}");
        assert_ne!(gate(&r), GateClass::Read, "{sql}");
        assert!(read_only_denies(&r), "{sql}");
    }
    // The sequence functions that parse are a sequence advance by name.
    let r = classify_own_mariadb("SELECT NEXTVAL(s)");
    assert!(r.request_effects.contains(EffectSet::SEQUENCE), "{r:?}");
    assert!(has(&r, ReasonCode::SequenceAdvance));
}

/// ## m5-t16b: a `JSON_TABLE` reads no table of its own; the own walk enters its document, so a
/// call or an assignment there carries its effects (both readings fail closed on them), while
/// plain `JSON_TABLE` reads and `SHOW COUNT(*) …` / MariaDB `SHOW AUTHORS|CONTRIBUTORS|LOCALES`
/// are reads.
#[test]
fn json_table_documents_and_new_show_forms_own() {
    for (d, sql) in [
        (
            DialectId::MySql,
            "SELECT * FROM t, JSON_TABLE(t.doc, '$[*]' COLUMNS (id FOR ORDINALITY, v INT PATH '$' NULL ON EMPTY, NESTED PATH '$.n[*]' COLUMNS (w INT EXISTS PATH '$'))) AS jt",
        ),
        (
            DialectId::MariaDb,
            "SELECT jt.v FROM JSON_TABLE((SELECT doc FROM t LIMIT 1), '$[*]' COLUMNS (v INT PATH '$.v' DEFAULT '0' ON EMPTY)) AS jt",
        ),
        (DialectId::MySql, "SHOW COUNT(*) ERRORS"),
        (DialectId::MariaDb, "SHOW COUNT(*) WARNINGS"),
        (DialectId::MariaDb, "SHOW CONTRIBUTORS"),
    ] {
        let r = own(d, sql);
        assert_eq!(r.request_class, CoarseClass::Read, "{sql}: {r:?}");
        assert!(!read_only_denies(&r), "{sql}: {r:?}");
        assert_eq!(gate(&r), GateClass::Read, "{sql}");
    }
    for d in [DialectId::MySql, DialectId::MariaDb] {
        let r = own(
            d,
            "SELECT * FROM JSON_TABLE(GET_LOCK('a', 1), '$' COLUMNS (v INT PATH '$')) AS jt",
        );
        assert!(
            r.request_effects.contains(EffectSet::ADVISORY_LOCK),
            "{r:?}"
        );
        assert!(read_only_denies(&r), "{r:?}");
        let r = own(
            d,
            "SELECT * FROM JSON_TABLE(@d := '[1]', '$' COLUMNS (v INT PATH '$')) AS jt",
        );
        assert!(
            r.request_effects.contains(EffectSet::SESSION_STATE),
            "{r:?}"
        );
        assert_ne!(r.request_class, CoarseClass::Read, "{r:?}");
        // A query in a path or a DEFAULT is never read: Strict refuses it.
        let r = own(
            d,
            "SELECT * FROM JSON_TABLE('[1]', '$' COLUMNS (v INT PATH '$' DEFAULT (SELECT GET_LOCK('a', 1)) ON EMPTY)) AS jt",
        );
        assert_ne!(r.request_class, CoarseClass::Read, "{r:?}");
        assert!(read_only_denies(&r), "{r:?}");
    }
    // MySQL has no `SHOW AUTHORS`.
    let r = classify_own_mysql("SHOW AUTHORS");
    assert_ne!(r.request_class, CoarseClass::Read, "{r:?}");
}

/// ## m5-t16b-fr1 (carry for Task 26): the own harness (`classify_own`) has no L0 limits, and
/// sqlparser's second opinion recurses on `NESTED … COLUMNS (` without its recursion counter;
/// `classify`'s L0 nesting check refuses such a text before any parser runs. Task 26 must keep
/// L0 in front of the own backend; this pins that `classify` answers it `TooComplex`.
#[test]
fn deep_json_table_nesting_is_refused_before_any_parser() {
    for levels in [1_000, 10_000] {
        let text = format!(
            "SELECT * FROM JSON_TABLE('[]', '$' COLUMNS ({}v INT PATH '$'{})) AS jt",
            "NESTED PATH '$' COLUMNS (".repeat(levels),
            ")".repeat(levels)
        );
        for d in [DialectId::MySql, DialectId::MariaDb] {
            let r = classify(&text, &ctx_with(d, None, None));
            assert_eq!(r.request_class, CoarseClass::Unknown, "{levels}");
            assert!(
                has(&r, ReasonCode::TooComplex),
                "{levels}: {:?}",
                reasons(&r)
            );
            assert!(read_only_denies(&r), "{levels}");
        }
    }
}

/// The read-corpus entries our Strict parser refuses today, pinned exactly (a grammar fix must
/// remove its row): corpus entries the server itself rejects (R-M5-75: kept as errata). Under
/// R-M5-7 (`deny_if_any_fails`) each is denied, never partially read. The eight MySQL/MariaDB
/// grammar gaps Task 23 pinned here (`JSON_TABLE … COLUMNS` ×3, `SHOW COUNT(*) WARNINGS` ×2,
/// MariaDB `SHOW AUTHORS|CONTRIBUTORS|LOCALES`) are read since Task 16b (ADR 0010 `## m5-t16b`).
const OWN_READ_GAPS: &[(&str, &str, &str)] = &[
    (
        "sqlite",
        "SELECT id FROM customers WHERE id > ALL (SELECT customer_id FROM orders WHERE customer_id IS NOT NULL)",
        "SQLite has no quantified comparison: the server rejects it (sqlparser over-accepts it)",
    ),
    (
        "sqlite",
        "SELECT id FROM customers WHERE id = ANY (SELECT customer_id FROM visits)",
        "SQLite has no quantified comparison: the server rejects it (sqlparser over-accepts it)",
    ),
    // ## m5-t20-fr4 (named exception; server evidence, Task 20's differential, CI run
    // 46928437175): MariaDB 10.6, 10.11 and 11.4 answer 1064 (no LOCALES plugin by default).
    (
        "mariadb",
        "SHOW LOCALES",
        "MariaDB's SHOW LOCALES needs the LOCALES plugin: without it the server rejects it",
    ),
];

/// M3's read corpus (≥ 300 honest reads per engine over the `datagrip/13` seed schema): every
/// entry is `Read` under the own backend and the second opinion, allowed on both read-only
/// profiles and `Read` at the gate, but the exactly pinned [`OWN_READ_GAPS`], each still denied.
#[test]
fn read_corpus_has_no_false_denial_own() {
    let mut failures = Vec::new();
    let mut pinned_seen = Vec::new();
    let mut n = 0;
    for (file, name, d) in golden::READ_FILES {
        if d == DialectId::Postgres {
            continue;
        }
        let entries = golden::read_entries(file);
        assert!(entries.len() >= 300, "{name}: {}", entries.len());
        for q in entries {
            n += 1;
            let r = own(d, &q);
            let allowed = [Profile::ReadOnly, Profile::ReadOnlyPlusExplain]
                .iter()
                .all(|p| decide(&r, *p, Actor::Human).allows());
            let gate_read = r.items.iter().all(|i| gate_class(i) == GateClass::Read);
            let pinned = OWN_READ_GAPS
                .iter()
                .any(|(e, sql, _)| *e == name && *sql == q);
            if pinned {
                // Still a gap: denied, with our parser's refusal named.
                assert_eq!(r.request_class, CoarseClass::Unknown, "{name}: {q}");
                assert!(has(&r, ReasonCode::ParseError), "{name}: {q}: {r:?}");
                assert!(read_only_denies(&r), "{name}: {q}");
                pinned_seen.push((name, q));
                continue;
            }
            if r.request_class != CoarseClass::Read || !allowed || !gate_read {
                failures.push(format!(
                    "{name}: {q}\n    {:?} {:?} {:?}",
                    r.request_class,
                    r.request_effects,
                    r.items
                        .iter()
                        .flat_map(|i| i.reasons.iter().map(|x| (x.code, x.arg.clone())))
                        .collect::<Vec<_>>()
                ));
            }
        }
    }
    assert!(n >= 900, "{n}");
    assert!(
        failures.is_empty(),
        "{} false denials:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The pinned list is exact: every row is in the corpus (and was seen once).
    assert_eq!(pinned_seen.len(), OWN_READ_GAPS.len(), "{pinned_seen:?}");
}

/// R-M5-6: libpg_query stays the authority; our Strict parse denies only when both parsers read
/// a kind and the kinds differ. Our own gap (`UNKNOWN_STMT`, a Strict refusal) is never a
/// denial (`own_parser_gap`, Task 26).
#[test]
fn pg_cross_check_denies_only_on_two_known_kinds() {
    let pg = DialectCtx::new(DialectId::Postgres, None);
    // libpg_query says Select, we say Delete: a disagreement, denied in every cell.
    let check = pg_cross_check("DELETE FROM t", &pg, StmtKind::Select);
    assert_eq!(
        check,
        PgCrossCheck::ParserDisagreement {
            own: StmtKind::Delete,
            libpg: StmtKind::Select
        }
    );
    let ctx = ctx_with(DialectId::Postgres, None, None);
    let mut r = classify("SELECT 1", &ctx);
    assert_eq!(r.request_class, CoarseClass::Read);
    apply_pg_cross_check(&mut r.items[0], check);
    let (class, effects, flags) = (r.items[0].class, r.items[0].effects, r.items[0].flags);
    r.request_class = class;
    r.request_effects = effects;
    r.flags = flags;
    assert_eq!(r.request_class, CoarseClass::Unknown);
    assert!(has(&r, ReasonCode::ParserDisagreement));
    for p in golden::PROFILES {
        for a in golden::ACTORS {
            assert!(
                matches!(decide(&r, p, a).verdict, Verdict::Deny(_)),
                "{p:?} {a:?}"
            );
        }
    }
    // Our UNKNOWN_STMT (a statement libpg_query accepts and we do not read): our gap, no deny.
    for sql in [
        "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
        "COMMIT PREPARED 'gid'",
    ] {
        let check = pg_cross_check(sql, &pg, StmtKind::Set);
        assert_eq!(check, PgCrossCheck::OwnParserGap, "{sql}");
        let mut r = classify("SELECT 1", &ctx);
        let before = r.clone();
        apply_pg_cross_check(&mut r.items[0], check);
        assert_eq!(r, before, "{sql}");
    }
    // A Strict refusal is our gap too (a typo libpg_query would also refuse: its own parse
    // error denies, not ours).
    assert_eq!(
        pg_cross_check("SELEC 1", &pg, StmtKind::Select),
        PgCrossCheck::OwnParserGap
    );
    // Agreement, the PG backend's refinements included: ROLLBACK TO is `Savepoint`, REVOKE is
    // `Revoke`, EXPLAIN agrees whatever its ANALYZE.
    for (sql, libpg) in [
        ("SELECT 1", StmtKind::Select),
        ("VALUES (1)", StmtKind::Select),
        (
            "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
            StmtKind::Select,
        ),
        ("ROLLBACK TO SAVEPOINT s", StmtKind::Savepoint),
        ("ROLLBACK", StmtKind::Rollback),
        ("RELEASE SAVEPOINT s", StmtKind::Savepoint),
        ("REVOKE SELECT ON t FROM u", StmtKind::Revoke),
        ("GRANT r TO u", StmtKind::Grant),
        (
            "EXPLAIN ANALYZE SELECT 1",
            StmtKind::Explain { analyze: true },
        ),
        (
            "CREATE MATERIALIZED VIEW v AS SELECT 1",
            StmtKind::CreateTable,
        ),
        ("RESET search_path", StmtKind::Set),
        ("VACUUM t", StmtKind::Other),
    ] {
        assert_eq!(
            pg_cross_check(sql, &pg, libpg),
            PgCrossCheck::Agree,
            "{sql}"
        );
    }
    // The PG-wire dialects read the PostgreSQL table.
    let cr = DialectCtx::new(DialectId::PgWire(PgWireFlavor::Cockroach), None);
    assert_eq!(
        pg_cross_check("SELECT 1", &cr, StmtKind::Select),
        PgCrossCheck::Agree
    );
}

/// The PG own-kinds table agrees with the PG backend's statement table on every pair of
/// `pg_supported_kinds.toml` (R-M5-6: a mapping error would be a false denial everywhere): each
/// own kind maps to a kind libpg_query's node can come to in the PG backend (its row's kind, or
/// a refinement of it).
#[test]
fn pg_own_kinds_agree_with_the_pg_statement_table() {
    #[derive(Deserialize)]
    struct File {
        supported: Vec<Pair>,
        also_accepted: Vec<Pair>,
    }
    #[derive(Deserialize)]
    struct Pair {
        node: String,
        kinds: Vec<String>,
    }
    #[derive(Deserialize)]
    struct PgTable {
        rows: Vec<PgRow>,
    }
    #[derive(Deserialize)]
    struct PgRow {
        node: String,
        kind: String,
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let pairs: File = toml::from_str(
        &std::fs::read_to_string(
            root.join("../sql-testkit/corpus/differential/pg_supported_kinds.toml"),
        )
        .unwrap(),
    )
    .unwrap();
    let table: PgTable =
        toml::from_str(&std::fs::read_to_string(root.join("data/pg/statements.toml")).unwrap())
            .unwrap();
    let mut checked = 0;
    for pair in pairs.supported.iter().chain(&pairs.also_accepted) {
        let row = table
            .rows
            .iter()
            .find(|r| r.node == pair.node)
            .unwrap_or_else(|| panic!("{}", pair.node));
        // The PG backend's refinements of a node's kind.
        let reachable: Vec<&str> = match row.kind.as_str() {
            "Grant" => vec!["Grant", "Revoke"],
            "Begin" => vec!["Begin", "Commit", "Rollback", "Savepoint"],
            k => vec![k],
        };
        for own in &pair.kinds {
            let k = sql_syntax::StmtKind::ALL
                .iter()
                .find(|k| k.name() == own)
                .unwrap_or_else(|| panic!("{own}"));
            let (mapped, _) = sql_safety::own_backend_hooks::own_kind_row(DialectId::Postgres, *k)
                .unwrap_or_else(|| panic!("no PG own-kinds row for {own}"));
            let name = match mapped {
                StmtKind::Explain { .. } => "Explain".to_string(),
                k => format!("{k:?}"),
            };
            // `ROLLBACK TO` is refined to `Savepoint` by the cross-check.
            assert!(
                reachable.contains(&name.as_str()),
                "{own} -> {name}, but {} is {:?}",
                pair.node,
                reachable
            );
            checked += 1;
        }
    }
    assert!(checked >= 50, "{checked}");
}

#[derive(Deserialize)]
struct Gaps {
    gap: Vec<Gap>,
}

#[derive(Deserialize)]
struct Gap {
    id: String,
    kind: String,
    dialects: Vec<String>,
    sql: String,
    #[serde(default)]
    sql_mode: Option<String>,
    #[serde(default)]
    own_expect: Option<String>,
    #[serde(default)]
    own_note: Option<String>,
}

fn class_named(s: &str) -> CoarseClass {
    CoarseClass::ALL
        .into_iter()
        .find(|c| format!("{c:?}") == s)
        .unwrap_or_else(|| panic!("class {s}"))
}

fn dialect_named(s: &str) -> DialectId {
    match s {
        "mysql" => DialectId::MySql,
        "mariadb" => DialectId::MariaDb,
        "sqlite" => DialectId::Sqlite,
        other => panic!("dialect {other}"),
    }
}

/// `known_gaps.toml` re-triaged (Task 23): every interim gap has a verdict under the own
/// backend (`own_expect`, with `own_note` saying why), and the own backend gives it. No gap is
/// permissive: a gap that is not a false denial is never `Read` at the gate and read-only denies it.
#[test]
fn known_gaps_each_have_an_own_verdict() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/mysql/known_gaps.toml");
    let gaps: Gaps = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(gaps.gap.len() >= 30, "{}", gaps.gap.len());
    for g in &gaps.gap {
        let expect = g
            .own_expect
            .as_deref()
            .unwrap_or_else(|| panic!("{}: no own verdict", g.id));
        assert!(
            g.own_note.as_deref().is_some_and(|n| !n.is_empty()),
            "{}: no own note",
            g.id
        );
        for d in &g.dialects {
            let modes = g.sql_mode.as_deref().map(LexModes::from_mysql_sql_mode);
            let r = own_backend_classify(&g.sql, &ctx_with(dialect_named(d), None, modes));
            assert_contract(&r, &g.sql);
            assert_eq!(
                r.request_class,
                class_named(expect),
                "{} on {d}: {r:?}",
                g.id
            );
            if g.kind != "false-denial" {
                assert_ne!(gate(&r), GateClass::Read, "{} on {d}", g.id);
                assert!(read_only_denies(&r), "{} on {d}", g.id);
            }
        }
    }
}

/// ## m5-t26b (R-M5-99): MySQL's `EXPLAIN ANALYZE [FORMAT=TREE] UPDATE|DELETE …`, single- and
/// multi-table, is read by our grammar, so the switched `classify` reports what the interim path
/// (the pre-switch classifier) reported: an `Explain { analyze: true }` with the inner statement's
/// write, the `EXPLAIN_ANALYZE` flag and reason, and the inner statement's gate class (the gate's
/// D-062 rollback wrap reads these). What the grammar still does not read stays a parse-error
/// denial: `EXPLAIN ANALYZE INSERT|REPLACE`, a `FORMAT` before `ANALYZE`, and MariaDB's
/// `EXPLAIN ANALYZE` (its statement is `ANALYZE <stmt>`).
#[test]
fn mysql_explain_analyze_of_update_and_delete_is_the_inner_write() {
    let ctx = ctx_with(DialectId::MySql, None, None);
    for (sql, want) in [
        (
            "EXPLAIN ANALYZE UPDATE t SET a = 1 WHERE id = 1",
            GateClass::Dml,
        ),
        ("EXPLAIN ANALYZE UPDATE t SET a = 1", GateClass::DmlUnsafe),
        ("EXPLAIN ANALYZE DELETE FROM t WHERE id = 1", GateClass::Dml),
        ("EXPLAIN ANALYZE DELETE FROM t", GateClass::DmlUnsafe),
        (
            "EXPLAIN ANALYZE FORMAT=TREE UPDATE t SET a = 1 WHERE id = 1",
            GateClass::Dml,
        ),
        (
            "EXPLAIN ANALYZE FORMAT = TREE DELETE FROM t",
            GateClass::DmlUnsafe,
        ),
        (
            "explain analyze format = tree delete from t where id = 1",
            GateClass::Dml,
        ),
        (
            "EXPLAIN ANALYZE UPDATE t JOIN u ON u.id = t.id SET t.a = u.a WHERE u.b = 1",
            GateClass::Dml,
        ),
        (
            "EXPLAIN ANALYZE DELETE t FROM t JOIN u ON u.id = t.id WHERE u.b = 1",
            GateClass::Dml,
        ),
        (
            "EXPLAIN ANALYZE DELETE FROM t USING t JOIN u ON u.id = t.id WHERE u.b = 1",
            GateClass::Dml,
        ),
        (
            "EXPLAIN ANALYZE FORMAT=TREE DELETE t, u FROM t JOIN u ON u.id = t.id WHERE u.b = 1",
            GateClass::Dml,
        ),
        // ## m5-t26b fix round 1 (F3): a `WITH` before the write is the same write.
        (
            "EXPLAIN ANALYZE WITH x AS (SELECT 1 AS a) DELETE FROM t WHERE a IN (SELECT a FROM x)",
            GateClass::Dml,
        ),
        (
            "EXPLAIN ANALYZE WITH x AS (SELECT 1 AS a) DELETE FROM t",
            GateClass::DmlUnsafe,
        ),
        // ## m5-t26b fix round 1 (F3): MySQL's `DESCRIBE` and `DESC` are `EXPLAIN`'s synonyms
        // (one grammar rule, ours and the server's): `DESCRIBE|DESC ANALYZE <write>` is the
        // same `EXPLAIN ANALYZE` of the write, never a `DESCRIBE t` read.
        (
            "DESCRIBE ANALYZE UPDATE t SET a = 1 WHERE id = 1",
            GateClass::Dml,
        ),
        ("DESCRIBE ANALYZE UPDATE t SET a = 1", GateClass::DmlUnsafe),
        ("DESC ANALYZE DELETE FROM t WHERE id = 1", GateClass::Dml),
        ("DESC ANALYZE DELETE FROM t", GateClass::DmlUnsafe),
    ] {
        let r = classify(sql, &ctx);
        assert_eq!(r.items.len(), 1, "{sql}: {r:?}");
        let item = &r.items[0];
        assert!(
            !has(&r, ReasonCode::ParseError) && !has(&r, ReasonCode::ParserDisagreement),
            "{sql}: {r:?}"
        );
        assert_eq!(item.kind, StmtKind::Explain { analyze: true }, "{sql}");
        assert!(item.flags.contains(RiskFlags::EXPLAIN_ANALYZE), "{sql}");
        assert!(has(&r, ReasonCode::ExplainAnalyze), "{sql}");
        assert!(
            item.effects.contains(EffectSet::WRITE_DATA),
            "{sql}: {item:?}"
        );
        assert_eq!(gate(&r), want, "{sql}: {r:?}");
        assert!(read_only_denies(&r), "{sql}");
        // The pre-switch verdict: the same kind, gate class and decision in every cell.
        let old = classify_interim_reference(sql, &ctx);
        assert_eq!(old.items[0].kind, item.kind, "{sql}: {old:?}");
        assert_eq!(gate(&old), gate(&r), "{sql}");
        for p in [
            Profile::ReadOnly,
            Profile::ReadOnlyPlusExplain,
            Profile::ReadWriteDml,
            Profile::Ddl,
            Profile::Admin,
        ] {
            for a in [Actor::Human, Actor::AiAgent, Actor::Automation] {
                assert_eq!(
                    decide(&r, p, a).verdict,
                    decide(&old, p, a).verdict,
                    "{sql} {p:?} {a:?}"
                );
            }
        }
    }
    // Fail closed: what the grammar does not read is a parse error, denied in every profile.
    // The comma join form of a multi-table `UPDATE` is read by our grammar, but the second
    // opinion (`sqlparser`) refuses it under `EXPLAIN ANALYZE` (the pre-switch path denied it
    // too): either reading failing denies (R-M5-7).
    let maria = ctx_with(DialectId::MariaDb, None, None);
    for (sql, ctx) in [
        (
            "EXPLAIN ANALYZE UPDATE t, u SET t.a = u.a WHERE u.id = t.id",
            &ctx,
        ),
        ("EXPLAIN ANALYZE INSERT INTO t VALUES (1)", &ctx),
        ("EXPLAIN ANALYZE REPLACE INTO t VALUES (1)", &ctx),
        ("EXPLAIN FORMAT=TREE ANALYZE DELETE FROM t", &ctx),
        ("EXPLAIN ANALYZE FORMAT=TREE", &ctx),
        ("EXPLAIN ANALYZE DELETE FROM t", &maria),
        ("EXPLAIN ANALYZE UPDATE t SET a = 1 WHERE id = 1", &maria),
        ("DESCRIBE ANALYZE UPDATE t SET a = 1 WHERE id = 1", &maria),
        ("DESC ANALYZE DELETE FROM t", &maria),
    ] {
        let r = classify(sql, ctx);
        assert_eq!(r.request_class, CoarseClass::Unknown, "{sql}: {r:?}");
        assert!(has(&r, ReasonCode::ParseError), "{sql}: {r:?}");
        assert!(
            matches!(
                decide(&r, Profile::Admin, Actor::Human).verdict,
                Verdict::Deny(_)
            ),
            "{sql}"
        );
    }
}

/// ## m5-t26b fix round 1 (F2): our walk alone, with no second opinion, reads the write under
/// MySQL's `EXPLAIN ANALYZE`, so a regression in our parser or walk is caught even while
/// `sqlparser` (the second opinion) still names the write: the walk's own effects carry
/// `WRITE_DATA` and the `ExplainAnalyze` reason, and the report with the second opinion silent is
/// an `Explain { analyze: true }` of class `Dml` (the write). The `NoWhere` pattern (`DmlUnsafe`)
/// is the second opinion's alone, as for a plain `DELETE FROM t` (own.rs module docs: SAFE-07's
/// destructive patterns come from the second opinion's walk until Task 27 adds the own tree's):
/// pinned as `Dml` with the second opinion silent and the full class with it, for the explained
/// and the plain statement alike, so when Task 27 lands both silent rows move together.
#[test]
fn own_walk_alone_reads_the_write_under_mysql_explain_analyze() {
    use sql_safety::own_backend_hooks::{OwnWalkStub, classify_own_stubbed, own_walk_effects};
    let ctx = ctx_with(DialectId::MySql, None, None);
    let silent = OwnWalkStub {
        second_silent: true,
        ..OwnWalkStub::default()
    };
    for (sql, plain, want) in [
        (
            "EXPLAIN ANALYZE DELETE FROM t",
            "DELETE FROM t",
            GateClass::DmlUnsafe,
        ),
        (
            "EXPLAIN ANALYZE UPDATE t SET a = 1",
            "UPDATE t SET a = 1",
            GateClass::DmlUnsafe,
        ),
        (
            "EXPLAIN ANALYZE DELETE FROM t WHERE id = 1",
            "DELETE FROM t WHERE id = 1",
            GateClass::Dml,
        ),
        (
            "EXPLAIN ANALYZE WITH x AS (SELECT 1 AS a) DELETE FROM t",
            "WITH x AS (SELECT 1 AS a) DELETE FROM t",
            GateClass::DmlUnsafe,
        ),
        (
            "DESC ANALYZE DELETE FROM t",
            "DELETE FROM t",
            GateClass::DmlUnsafe,
        ),
    ] {
        let (effects, codes) =
            own_walk_effects(sql, &ctx).unwrap_or_else(|| panic!("{sql}: Strict refuses it"));
        assert!(
            effects.contains(EffectSet::WRITE_DATA),
            "{sql}: {effects:?}"
        );
        assert!(
            codes.contains(&ReasonCode::ExplainAnalyze),
            "{sql}: {codes:?}"
        );
        let r = classify_own_stubbed(sql, &ctx, &silent);
        assert_eq!(r.items.len(), 1, "{sql}: {r:?}");
        assert_eq!(
            r.items[0].kind,
            StmtKind::Explain { analyze: true },
            "{sql}"
        );
        assert!(r.items[0].effects.contains(EffectSet::WRITE_DATA), "{sql}");
        assert!(
            r.items[0].flags.contains(RiskFlags::EXPLAIN_ANALYZE),
            "{sql}"
        );
        assert!(!has(&r, ReasonCode::ParseError), "{sql}: {r:?}");
        assert!(read_only_denies(&r), "{sql}");
        // With the second opinion silent: the write's class, the plain statement's too.
        let p = classify_own_stubbed(plain, &ctx, &silent);
        assert_eq!(gate(&r), GateClass::Dml, "{sql}: {r:?}");
        assert_eq!(gate(&p), GateClass::Dml, "{plain}: {p:?}");
        // With it: the same class as the plain statement's.
        let full = classify(sql, &ctx);
        assert_eq!(gate(&full), want, "{sql}: {full:?}");
        assert_eq!(gate(&classify(plain, &ctx)), want, "{plain}");
    }
}
