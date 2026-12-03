//! M5 Task 1a: the classifier's M5 seams fail closed (F31), nothing new reaches the plan before
//! Task 26, and no `sqlparser` or `salsa` type appears in the public API. (## m5-t23: the own
//! backend and the second opinion are no longer stubs; their fail-closed contracts stay.)

use std::path::Path;

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes, PgWireFlavor, lex_profile};
use sql_lexer::{LexState, Lexed, lex};
use sql_safety::second_opinion;
use sql_safety::{
    ClassifyCtx, CoarseClass, EffectSet, Expect, ReasonCode, RiskFlags, own_backend_classify,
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

// ## m5-t23 (named exception): Task 23 replaces the two stubs; their fail-closed contracts stay,
// now on what each backend cannot read.
/// The own backend (Task 23) reads what both parsers read, and fails closed on the rest: a
/// statement our parser and sqlparser refuse is `Unknown` with `ParseError`; a dialect it does
/// not serve is pre-decided `Unknown` with `UnsupportedDialect`.
#[test]
fn own_backend_fails_closed_on_what_it_cannot_read() {
    for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite] {
        assert_eq!(
            own_backend_classify("SELECT 1", &ctx(d)).request_class,
            CoarseClass::Read,
            "{d:?}"
        );
        let r = own_backend_classify("SELEC 1", &ctx(d));
        assert_eq!(r.request_class, CoarseClass::Unknown, "{d:?}");
        assert!(r.request_effects.contains(EffectSet::UNKNOWN));
        assert!(
            r.items
                .iter()
                .flat_map(|i| &i.reasons)
                .any(|x| x.code == ReasonCode::ParseError),
            "{d:?}"
        );
    }
    for d in [DialectId::Postgres, DialectId::Generic] {
        let r = own_backend_classify("SELECT 1", &ctx(d));
        assert_eq!(r.request_class, CoarseClass::Unknown, "{d:?}");
        assert!(r.items.is_empty());
        let reasons = r.pre_decision.expect("pre-decided");
        assert!(
            reasons
                .iter()
                .any(|x| x.code == ReasonCode::UnsupportedDialect)
        );
        assert!(r.request_effects.contains(EffectSet::UNKNOWN));
    }
}

/// The second opinion (Task 23) fails closed on what sqlparser cannot read: `parsed = false`,
/// `kind = None`, `UNKNOWN` with `ParseError`; a dialect it does not serve is
/// `UnsupportedDialect` with `token_agreement` an error. It reads `SELECT 1` as a read.
#[test]
fn second_opinion_fails_closed_on_what_it_cannot_read() {
    for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite] {
        let dc = DialectCtx::new(d, None);
        let o = second_opinion::opinion(&dc, "SELECT 1", &lexed(&dc, "SELECT 1"));
        assert!(o.parsed && o.token_agreement.is_ok(), "{d:?}: {o:?}");
        assert_eq!(o.effects, EffectSet::READ);
        assert_eq!(o.flags, RiskFlags::empty());
        let o = second_opinion::opinion(&dc, "SELEC 1", &lexed(&dc, "SELEC 1"));
        assert!(!o.parsed && o.kind.is_none(), "{d:?}");
        assert!(o.effects.contains(EffectSet::UNKNOWN));
        assert!(o.reasons.iter().any(|r| r.code == ReasonCode::ParseError));
    }
    let dc = DialectCtx::new(DialectId::Postgres, None);
    let o = second_opinion::opinion(&dc, "SELECT 1", &lexed(&dc, "SELECT 1"));
    assert!(!o.parsed && o.kind.is_none() && o.token_agreement.is_err());
    assert!(o.effects.contains(EffectSet::UNKNOWN));
    assert!(
        o.reasons
            .iter()
            .any(|r| r.code == ReasonCode::UnsupportedDialect)
    );
}

/// `plan_for` is crate-private; its plan is observable as the backends a report records. The
/// switch to the own parser is Task 26 only.
// ## m5-t26 (named exception): since the switch, the plan the seams left is the reference's
// (`classify_interim_reference`, the pre-switch orchestration); `switch_props.rs`
// `plan_for_after_the_switch` pins `classify`'s.
#[test]
fn plan_for_is_unchanged_by_the_seams() {
    use sql_safety::classify_interim_reference as classify;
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

/// The public surface of a source file, as text items to search for a backend type: every
/// `pub` item's header (a signature over several lines included), the whole body of every `pub
/// enum` (variant payloads) and `pub trait` (method signatures), and every `impl` header
/// (`impl From<backend::T> for Ours`). Line comments are dropped first.
fn public_surface(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    // A `pub enum`/`pub trait` body is read to its closing brace.
    let mut block_depth: Option<i32> = None;
    for raw in src.lines() {
        let l = raw.split("//").next().unwrap_or("").trim();
        if let Some(depth) = block_depth.as_mut() {
            let h = cur.as_mut().expect("a block has an item");
            h.push_str(l);
            h.push(' ');
            *depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
            if *depth <= 0 {
                out.push(cur.take().unwrap());
                block_depth = None;
            }
            continue;
        }
        let starts = cur.is_none() && (l.starts_with("pub ") || l.starts_with("impl"));
        if starts {
            cur = Some(String::new());
        }
        if let Some(h) = cur.as_mut() {
            h.push_str(l);
            h.push(' ');
            let block = h.starts_with("pub enum ") || h.starts_with("pub trait ");
            let field = starts && l.ends_with(',') && !l.contains("fn ");
            if block && l.contains('{') {
                let depth = l.matches('{').count() as i32 - l.matches('}').count() as i32;
                if depth > 0 {
                    block_depth = Some(depth);
                } else {
                    out.push(cur.take().unwrap());
                }
            } else if !block && (field || l.contains('{') || l.ends_with(';') || l.contains(" = "))
            {
                out.push(cur.take().unwrap());
            }
        }
    }
    out.extend(cur);
    out
}

/// The scanner sees each hiding place the review named (fix round 2, N5).
fn assert_scanner_sees(backend: &str) {
    let cases = [
        format!("pub fn f(\n    x: u8,\n) -> {backend}::T {{\n"),
        format!("pub struct S {{\n    pub inner: {backend}::T,\n}}\n"),
        format!("pub enum E {{\n    A,\n    B({backend}::T),\n}}\n"),
        format!("pub enum E {{\n    C {{\n        x: {backend}::T,\n    }},\n}}\n"),
        format!("pub trait Tr {{\n    fn get(&self) -> {backend}::T;\n}}\n"),
        format!("impl From<{backend}::T> for Ours {{\n    fn from(t: T) -> Self {{ Ours }}\n}}\n"),
    ];
    for c in &cases {
        assert!(
            public_surface(c).iter().any(|h| h.contains(backend)),
            "missed: {c}"
        );
    }
    // A private item and a comment are not the surface.
    let private = format!("fn f() -> {backend}::T {{}}\n// pub fn g() -> {backend}::T\n");
    assert!(!public_surface(&private).iter().any(|h| h.contains(backend)));
}

#[test]
fn no_sqlparser_or_salsa_type_in_sql_safety_public_api() {
    assert_scanner_sees("sqlparser");
    assert_scanner_sees("salsa");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rs_files(&src, &mut files);
    assert!(files.len() > 10);
    let mut leaks = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for h in public_surface(&text) {
            // `sqlparser::` paths and the crate's own name in a `use`/type position.
            if h.contains("sqlparser::") || h.contains("salsa::") || h.contains("use sqlparser") {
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
    // ## m5-ci-3: compared as `Path` components, so `\` and `/` separators (and the `..` walk's
    // mixed spelling on Windows) do not matter.
    let mentions: Vec<&std::path::PathBuf> = files
        .iter()
        .filter(|f| std::fs::read_to_string(f).is_ok_and(|t| t.contains("own_backend_classify")))
        .collect();
    assert_eq!(mentions.len(), 1, "{mentions:?}");
    assert!(
        mentions[0].ends_with(Path::new("sql-safety").join("src").join("lib.rs")),
        "{mentions:?}"
    );
}
