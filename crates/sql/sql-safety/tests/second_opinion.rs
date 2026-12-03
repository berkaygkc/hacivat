//! M5 Task 23: the interim golden and the sqlparser second opinion (R-M5-7, R-M5-26).
//!
//! - `interim_verdicts_unchanged_after_the_move`: the interim path (## m5-t26: the reference,
//!   `classify_interim_reference`; MySQL, MariaDB and SQLite on the interim plan, PostgreSQL
//!   on libpg_query) gives the golden frozen before the code move
//!   (`tests/data/interim_verdicts.tsv`), byte for byte.
//! - The second opinion (`second_opinion::opinion`, the moved interim reading) and the own
//!   backend's combiner (R-M5-7): a second-opinion failure, a kind disagreement and a token
//!   disagreement each deny; the second opinion's effects reach the union.
//!
//! Wording (Review Focus, CL-31): `Unknown` with `ParseError` / `ParserDisagreement` is what
//! "denies" means; every profile denies it.

#[path = "support/golden.rs"]
mod golden;

use std::path::{Path, PathBuf};

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, lex_profile};
use sql_lexer::{LexState, Lexed, lex};
use sql_safety::own_backend_hooks::{OwnWalkStub, classify_own_stubbed};
use sql_safety::second_opinion::{self, SecondOpinion};
use sql_safety::{
    ClassifyCtx, CoarseClass, EffectSet, Expect, ReasonCode, SafetyReport, StmtKind, Verdict,
    decide, own_backend_classify,
};

fn ctx(d: DialectId, modes: Option<LexModes>) -> ClassifyCtx {
    let mut dialect = DialectCtx::new(d, None);
    if let Some(m) = modes {
        dialect.modes = m;
    }
    ClassifyCtx::new(dialect, ClientFlavor::None, Expect::SingleStatement)
}

fn opinion(d: DialectId, view: &str) -> SecondOpinion {
    let dc = DialectCtx::new(d, None);
    let lexed: Lexed = lex(
        view,
        lex_profile(&dc).unwrap(),
        dc.modes,
        &LexState::Initial,
    );
    second_opinion::opinion(&dc, view, &lexed)
}

fn codes(r: &SafetyReport) -> Vec<ReasonCode> {
    r.items
        .iter()
        .flat_map(|i| i.reasons.iter().map(|x| x.code))
        .chain(r.pre_decision.iter().flatten().map(|x| x.code))
        .collect()
}

/// `decide` denies `r` in all 15 `Profile` x `Actor` cells.
fn denied_everywhere(r: &SafetyReport) -> bool {
    golden::PROFILES.iter().all(|p| {
        golden::ACTORS
            .iter()
            .all(|a| matches!(decide(r, *p, *a).verdict, Verdict::Deny(_)))
    })
}

// ## m5-t26 (named exception): since the switch `classify` is not the interim path; the
// golden is the interim reference's (`classify_interim_reference`, the pre-switch
// orchestration), so a regeneration can never write a post-switch verdict.
// ## m5-t26 (fix round 3, review 1): the writer is append-only. `HACIVAT_GOLDEN_WRITE=1` adds
// only the rows whose id the golden lacks (a statement a grammar task added to Task 20's corpora)
// and refuses to run when an existing row would change; rows are compared by id, so appended
// rows sit after the frozen ones.
#[test]
fn interim_verdicts_unchanged_after_the_move() {
    use std::collections::{BTreeMap, BTreeSet};
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(golden::GOLDEN);
    let live = golden::render(sql_safety::classify_interim_reference);
    let rows = |text: &str| -> Vec<(String, String)> {
        text.lines()
            .skip(2)
            .map(|l| (l.split('\t').next().unwrap().to_string(), l.to_string()))
            .collect()
    };
    let read = || std::fs::read_to_string(&path).unwrap_or_default();
    let frozen_text = read();
    let frozen: BTreeMap<String, String> = rows(&frozen_text).into_iter().collect();
    let live_rows = rows(&live);
    let changed: Vec<String> = live_rows
        .iter()
        .filter_map(|(id, l)| match frozen.get(id) {
            Some(f) if f != l => Some(format!("golden: {f}\n  live: {l}")),
            _ => None,
        })
        .collect();
    assert!(
        changed.is_empty(),
        "the live path differs from the frozen golden in {} rows (the writer never changes a \
         row):\n{}",
        changed.len(),
        changed
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    let missing: Vec<&(String, String)> = live_rows
        .iter()
        .filter(|(id, _)| !frozen.contains_key(id))
        .collect();
    if std::env::var_os("HACIVAT_GOLDEN_WRITE").is_some() && !missing.is_empty() {
        let mut text = frozen_text.clone();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        for (_, l) in &missing {
            text.push_str(l);
            text.push('\n');
        }
        std::fs::write(&path, text).unwrap();
    } else {
        assert!(
            missing.is_empty(),
            "{} cases have no golden row: append them with HACIVAT_GOLDEN_WRITE=1 (it adds \
             missing rows only): {:?}",
            missing.len(),
            missing
                .iter()
                .take(10)
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        );
    }
    // The header is the frozen one; a row whose case is gone is only one of Task 20's content
    // ids (a grammar task edited its statement).
    let frozen_text = read();
    assert_eq!(
        frozen_text.lines().take(2).collect::<Vec<_>>(),
        live.lines().take(2).collect::<Vec<_>>()
    );
    let ids: BTreeSet<&str> = live_rows.iter().map(|(id, _)| id.as_str()).collect();
    let gone: Vec<String> = rows(&frozen_text)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| !ids.contains(id.as_str()))
        .collect();
    assert!(gone.iter().all(|id| id.starts_with("t20:")), "{gone:?}");
    // Every corpus is there, and the ids are unique.
    assert_eq!(ids.len(), live.lines().count() - 2);
    // ## m5-t26: Task 20's parse corpora (`t20:`), on every dialect of the family.
    for prefix in [
        "safe06:",
        "safe06i:",
        "read:",
        "gap:",
        "seed:",
        "t20:mysql:",
        "t20:mariadb:",
        "t20:sqlite:",
    ] {
        assert!(
            ids.iter().filter(|i| i.starts_with(prefix)).count() >= 20,
            "{prefix}"
        );
    }
}

/// The second opinion reads what `sqlparser` parses with the moved walk's effects and the
/// statement table's kind, and its tokens agree with ours.
#[test]
fn second_opinion_reads_with_the_moved_walk() {
    let o = opinion(DialectId::MySql, "SELECT 1");
    assert!(o.parsed);
    assert_eq!(o.kind, Some(StmtKind::Select));
    assert_eq!(o.effects, EffectSet::READ);
    assert_eq!(o.token_agreement, Ok(()));
    assert!(o.reasons.is_empty(), "{o:?}");
    let o = opinion(DialectId::MySql, "SELECT * FROM t FOR UPDATE");
    assert!(o.effects.contains(EffectSet::LOCK_ROW));
    assert!(
        o.reasons
            .iter()
            .any(|r| r.code == ReasonCode::LockingClause)
    );
    let o = opinion(DialectId::Sqlite, "INSERT INTO t VALUES (1)");
    assert_eq!(o.kind, Some(StmtKind::Insert));
    assert!(o.effects.contains(EffectSet::WRITE_DATA));
    // `WITH … DELETE` is a DELETE (the moved walk's rule).
    let o = opinion(DialectId::MySql, "WITH x AS (SELECT 1) DELETE FROM t");
    assert_eq!(o.kind, Some(StmtKind::Delete));
    // A dialect it does not serve.
    let o = opinion(DialectId::Postgres, "SELECT 1");
    assert!(!o.parsed && o.kind.is_none());
    assert!(o.effects.contains(EffectSet::UNKNOWN));
    assert_eq!(o.token_agreement, Err(ReasonCode::UnsupportedDialect));
}

/// A view `sqlparser` cannot parse: the opinion fails closed, and the own backend's request
/// is `Unknown` with `ParseError`, denied in all 15 cells, though our parser reads it.
#[test]
fn second_opinion_failure_is_unknown() {
    let sql = "SELECT n FROM numbers WHERE n MOD 2 = 0";
    let o = opinion(DialectId::MySql, sql);
    assert!(!o.parsed && o.kind.is_none(), "{o:?}");
    assert!(o.effects.contains(EffectSet::UNKNOWN));
    assert!(o.reasons.iter().any(|r| r.code == ReasonCode::ParseError));
    let r = own_backend_classify(sql, &ctx(DialectId::MySql, None));
    assert_eq!(r.request_class, CoarseClass::Unknown);
    assert!(codes(&r).contains(&ReasonCode::ParseError), "{r:?}");
    assert!(denied_everywhere(&r));
    // The same query with `%`, which both parsers read, is a read: the denial above is the
    // second opinion's failure, not our reading.
    let r = own_backend_classify(
        "SELECT n FROM numbers WHERE n % 2 = 0",
        &ctx(DialectId::MySql, None),
    );
    assert_eq!(r.request_class, CoarseClass::Read);
}

/// Our kind and the second opinion's differ: `Unknown` with `ParserDisagreement`, denied in all
/// 15 cells. The stub stands in for our walk (our kind `Select`, sqlparser's `Insert`).
#[test]
fn kind_disagreement_denies() {
    let sql = "INSERT INTO t VALUES (1)";
    let c = ctx(DialectId::MySql, None);
    let agreed = own_backend_classify(sql, &c);
    assert_eq!(agreed.request_class, CoarseClass::Write);
    assert!(!codes(&agreed).contains(&ReasonCode::ParserDisagreement));
    let stub = OwnWalkStub {
        kind: Some(StmtKind::Select),
        ..OwnWalkStub::default()
    };
    let r = classify_own_stubbed(sql, &c, &stub);
    assert_eq!(r.request_class, CoarseClass::Unknown);
    assert!(codes(&r).contains(&ReasonCode::ParserDisagreement), "{r:?}");
    assert!(denied_everywhere(&r));
}

/// M3's `token_disagreement_denies` case in the own plan: with `NO_BACKSLASH_ESCAPES` the server
/// reads `'a\'` as a string and runs `SLEEP`; `sqlparser` reads one string to the last quote.
/// The token-class check keeps M3's reason.
#[test]
fn token_disagreement_denies_in_the_own_plan() {
    let nbe = LexModes::from_mysql_sql_mode("NO_BACKSLASH_ESCAPES");
    let r = own_backend_classify(
        r"SELECT 'a\' , SLEEP(1) -- '",
        &ctx(DialectId::MySql, Some(nbe)),
    );
    assert_eq!(r.request_class, CoarseClass::Unknown);
    assert!(codes(&r).contains(&ReasonCode::ParserDisagreement), "{r:?}");
    assert!(denied_everywhere(&r));
}

/// Our walk stubbed to miss an effect the second opinion's walk finds: the request is not a
/// read (the union holds). The same stub on a read changes nothing.
#[test]
fn second_opinion_effects_reach_the_union() {
    let c = ctx(DialectId::MySql, None);
    let missing = OwnWalkStub {
        effects: Some(EffectSet::READ),
        ..OwnWalkStub::default()
    };
    for (sql, effect) in [
        ("INSERT INTO t VALUES (1)", EffectSet::WRITE_DATA),
        ("CREATE TABLE t2 AS SELECT * FROM t", EffectSet::DDL),
        ("UPDATE t SET a = 1 WHERE b = 2", EffectSet::WRITE_DATA),
    ] {
        // The second opinion alone sees the effect.
        assert!(
            opinion(DialectId::MySql, sql).effects.contains(effect),
            "{sql}"
        );
        let r = classify_own_stubbed(sql, &c, &missing);
        assert!(r.request_effects.contains(effect), "{sql}: {r:?}");
        assert_ne!(r.request_class, CoarseClass::Read, "{sql}");
    }
    let r = classify_own_stubbed("SELECT a FROM t", &c, &missing);
    assert_eq!(r.request_class, CoarseClass::Read);
}

/// No `sqlparser` type in the public API of the files Task 23 wrote or moved: `second_opinion`,
/// `views` and the own backend (its harness and hooks) do not name it at all. The private
/// `backend::second_opinion` names it (with the interim orchestration).
#[test]
fn no_sqlparser_type_in_the_public_api() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in ["second_opinion.rs", "views.rs", "backend/own.rs"] {
        let text = std::fs::read_to_string(src.join(file)).unwrap();
        for l in text.lines() {
            let code = l.split("//").next().unwrap_or("");
            assert!(!code.contains("sqlparser"), "{file}: {l}");
        }
    }
    let lib = std::fs::read_to_string(src.join("lib.rs")).unwrap();
    assert!(lib.lines().any(|l| l == "mod backend;"));
    let backend = std::fs::read_to_string(src.join("backend/mod.rs")).unwrap();
    assert!(backend.contains("pub(crate) mod second_opinion;"));
}
