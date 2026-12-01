//! M5 Task 1a: the classifier's M5 seams fail closed (F31), nothing new reaches the plan before
//! Task 26, and no `sqlparser` or `salsa` type appears in the public API.

use std::path::Path;

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, PgWireFlavor, lex_profile};
use sql_lexer::{LexState, Lexed, lex};
use sql_safety::second_opinion;
use sql_safety::{
    ClassifyCtx, CoarseClass, EffectSet, Expect, ReasonCode, RiskFlags, classify,
    own_backend_classify,
};

fn ctx(d: DialectId) -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(d, None),
        ClientFlavor::None,
        Expect::SingleStatement,
    )
}

fn lexed(d: &DialectCtx, text: &str) -> Lexed {
    lex(
        text,
        lex_profile(d).unwrap(),
        LexModes::default_for(d.id),
        &LexState::Initial,
    )
}

#[test]
fn stub_own_backend_is_unknown() {
    for d in [
        DialectId::MySql,
        DialectId::MariaDb,
        DialectId::Sqlite,
        DialectId::Postgres,
    ] {
        let r = own_backend_classify("SELECT 1", &ctx(d));
        assert_eq!(r.request_class, CoarseClass::Unknown, "{d:?}");
        assert!(r.items.is_empty());
        let reasons = r.pre_decision.expect("pre-decided");
        assert!(reasons.iter().any(|x| x.code == ReasonCode::NotImplemented));
        assert!(r.request_effects.contains(EffectSet::UNKNOWN));
    }
}

#[test]
fn stub_second_opinion_fails_closed() {
    for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite] {
        let dc = DialectCtx::new(d, None);
        let o = second_opinion::opinion(&dc, "SELECT 1", &lexed(&dc, "SELECT 1"));
        assert!(
            !o.parsed && o.kind.is_none() && o.token_agreement.is_err(),
            "{d:?}"
        );
        assert_eq!(o.effects, EffectSet::all());
        assert!(o.effects.contains(EffectSet::UNKNOWN));
        assert_eq!(o.flags, RiskFlags::all());
        assert!(
            o.reasons
                .iter()
                .any(|r| r.code == ReasonCode::NotImplemented)
        );
    }
}

/// `plan_for` is crate-private; its plan is observable as the backends a report records. The
/// switch to the own parser is Task 26 only.
#[test]
fn plan_for_is_unchanged_by_the_seams() {
    let names = |d| {
        classify("SELECT 1", &ctx(d))
            .backends
            .iter()
            .map(|b| b.name)
            .collect::<Vec<_>>()
    };
    for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite] {
        assert_eq!(names(d), ["sqlparser", "lexer-prescan"], "{d:?}");
    }
    for d in [
        DialectId::Postgres,
        DialectId::PgWire(PgWireFlavor::Cockroach),
    ] {
        assert_eq!(names(d), ["libpg_query"], "{d:?}");
    }
    for d in [DialectId::Generic, DialectId::SqlServer] {
        assert!(names(d).is_empty(), "{d:?}");
    }
    // The interim path still reads a plain SELECT as a read.
    assert_eq!(
        classify("SELECT 1", &ctx(DialectId::MySql)).request_class,
        CoarseClass::Read
    );
}

fn rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Public items and their full headers (a signature over several lines included): the text from
/// a line starting `pub ` up to its `{`, `;` or `=`; a one-line `pub field: Type,` ends at its
/// comma.
fn public_headers(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for line in src.lines() {
        let l = line.trim();
        let starts = cur.is_none() && l.starts_with("pub ");
        if starts {
            cur = Some(String::new());
        }
        if let Some(h) = cur.as_mut() {
            h.push_str(l);
            h.push(' ');
            let field = starts && l.ends_with(',') && !l.contains("fn ");
            if field || l.contains('{') || l.ends_with(';') || l.contains(" = ") {
                out.push(cur.take().unwrap());
            }
        }
    }
    out.extend(cur);
    out
}

#[test]
fn no_sqlparser_or_salsa_type_in_sql_safety_public_api() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rs_files(&src, &mut files);
    assert!(files.len() > 10);
    let mut leaks = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for h in public_headers(&text) {
            if h.contains("sqlparser") || h.contains("salsa") {
                leaks.push(format!("{}: {h}", f.display()));
            }
        }
    }
    assert!(
        leaks.is_empty(),
        "public items naming a backend: {leaks:#?}"
    );
    // The second opinion's fields are this crate's own types.
    let so = std::fs::read_to_string(src.join("second_opinion.rs")).unwrap();
    assert!(!so.contains("use sqlparser"));
    // The scan is multi-line aware: a backend type on a continuation line is seen.
    let hostile = "pub fn f(\n    sql: &str,\n) -> sqlparser::ast::Statement {\n";
    assert!(
        public_headers(hostile)
            .iter()
            .any(|h| h.contains("sqlparser"))
    );
    let field = "pub struct S {\n    pub inner: sqlparser::ast::Expr,\n}\n";
    assert!(
        public_headers(field)
            .iter()
            .any(|h| h.contains("sqlparser"))
    );
}

/// `own_backend_classify` is a test hook: no production source in the workspace calls it (the
/// re-export line in `sql-safety/src/lib.rs` is the only mention outside tests).
#[test]
fn own_backend_hook_is_test_only() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut files = Vec::new();
    for layer in [
        "crates/core",
        "crates/sql",
        "crates/app",
        "crates/ui",
        "crates/bin",
    ] {
        let Ok(crates) = std::fs::read_dir(root.join(layer)) else {
            continue;
        };
        for c in crates.flatten() {
            let src = c.path().join("src");
            if src.is_dir() {
                rs_files(&src, &mut files);
            }
        }
    }
    assert!(files.len() > 100);
    let mentions: Vec<String> = files
        .iter()
        .filter(|f| std::fs::read_to_string(f).is_ok_and(|t| t.contains("own_backend_classify")))
        .map(|f| f.display().to_string())
        .collect();
    assert_eq!(mentions.len(), 1, "{mentions:?}");
    assert!(
        mentions[0].ends_with("sql-safety/src/lib.rs"),
        "{mentions:?}"
    );
}
