//! M5 Task 35: diagnostics aggregation (alg/25 UI-EDIT-18 steps 1, 3, 7; PARSE-01 step 4;
//! R-M5-13, R-M5-28, R-M5-85): our syntax errors ∪ libpg_query's first error per statement
//! (authoritative within that statement) ∪ certain misses ∪ lint, deduplicated by (range,
//! code), in a stable order, capped per document, as `(code, args)` only.
//!
//! libpg_query is reached through [`PgFirstError`], which the app implements over
//! `sql-oracle-pg`'s diagnostics lane (`hacivat-sql-editor`, Tasks 36/39: `sql-ide` has no
//! edge to the oracle crate). The oracles here answer as that implementation does; the texts
//! of their messages are libpg_query's own wording for the inputs.

use std::cell::RefCell;
use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::diagnostics;
use sql_ide::diagnostics::{
    DocDiagnostics, MAX_PER_DOCUMENT, PG_ORACLE_CODE, PgFirstError, PgStatement, PgVerdict,
    asks_pg_oracle, diagnostics_with, fluent_id, is_syntax, message_args,
};
use sql_lint::LintConfig;
use sql_resolve::ResolveMode;
use sql_sema::{Cancelled, ConnId, FileConfig, FileId, SqlDb};
use sql_syntax::{Diag, DiagArg, DiagSource, Severity};
use sql_text::{TextRange, TextSize};

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");
const EN: &str = include_str!("../../../../locales/en/hacivat-core.ftl");
const TR: &str = include_str!("../../../../locales/tr/hacivat-core.ftl");

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)))
}

fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))
}

/// `f` on a 16 MiB thread (a parse-pool thread's stack).
fn big<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("diag-test".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

fn db(catalog: Option<&str>, d: DialectCtx, flavor: ClientFlavor, text: &str) -> SqlDb {
    let mut db = SqlDb::new();
    let connection = catalog.map(|json| {
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(json).unwrap()));
        ConnId(0)
    });
    let config = FileConfig {
        connection,
        mode: ResolveMode::Playground,
        // A roomy lint budget: the 5 ms per-rule budget is wall-clock time, and a
        // loaded machine must not add a `meta.rule-budget` note to one run only (as
        // `sql-sema`'s tests, ## m5-t32-fu).
        lint: Arc::new(LintConfig {
            budget: std::time::Duration::from_secs(10),
            ..LintConfig::default()
        }),
        ..FileConfig::default()
    };
    db.open(FileId(0), Arc::from(text), d, flavor, &config);
    db
}

fn everything(text: &str) -> TextRange {
    TextRange::up_to(TextSize::of(text))
}

/// Every diagnostic of `text` (no oracle).
fn diags(catalog: Option<&'static str>, d: DialectCtx, text: &str) -> Vec<Diag> {
    let text = text.to_owned();
    big(move || {
        let db = db(catalog, d, ClientFlavor::None, &text);
        diagnostics(&db.analysis(), FileId(0), everything(&text)).expect("not cancelled")
    })
}

/// A scripted libpg_query: the verdict for each statement text, and the statements asked.
struct Scripted {
    answers: Vec<(&'static str, PgVerdict)>,
    asked: RefCell<Asked>,
}

impl Scripted {
    fn new(answers: Vec<(&'static str, PgVerdict)>) -> Self {
        Scripted {
            answers,
            asked: RefCell::new(Vec::new()),
        }
    }
}

/// What a scripted oracle was asked: (index, range, text) per statement.
type Asked = Vec<(u32, TextRange, String)>;

impl PgFirstError for Scripted {
    fn first_error(&self, stmt: &PgStatement<'_>) -> PgVerdict {
        self.asked
            .borrow_mut()
            .push((stmt.index, stmt.range, stmt.text.to_owned()));
        self.answers
            .iter()
            .find(|(t, _)| *t == stmt.text)
            .map_or(PgVerdict::Unavailable, |(_, v)| v.clone())
    }
}

fn with_oracle(
    d: DialectCtx,
    flavor: ClientFlavor,
    text: &str,
    answers: Vec<(&'static str, PgVerdict)>,
) -> (Result<DocDiagnostics, Cancelled>, Asked) {
    let text = text.to_owned();
    big(move || {
        let db = db(None, d, flavor, &text);
        let oracle = Scripted::new(answers);
        let out = diagnostics_with(&db.analysis(), FileId(0), everything(&text), Some(&oracle));
        (out, oracle.asked.into_inner())
    })
}

fn rejects(message: &str, at: Option<u32>) -> PgVerdict {
    PgVerdict::Rejects {
        message: Arc::from(message),
        at: at.map(TextSize::from),
    }
}

fn at(text: &str, needle: &str) -> TextRange {
    let s = text.find(needle).expect("needle");
    TextRange::at(TextSize::from(s as u32), TextSize::of(needle))
}

fn codes(ds: &[Diag]) -> Vec<&str> {
    ds.iter().map(|d| &*d.code).collect()
}

#[test]
fn pg_first_error_supersedes_ours_in_that_statement() {
    let text = "SELECT 1;\nSELECT * FRM t;\nSELECT (1;\nSELECT 2 +;\n";
    let (out, asked) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        text,
        vec![
            ("SELECT 1", PgVerdict::Accepts),
            // libpg_query: `syntax error at or near "FRM"`, cursor at `FRM` (byte 9).
            (
                "SELECT * FRM t",
                rejects("syntax error at or near \"FRM\"", Some(9)),
            ),
            // The parser thread refused: our own errors stand. (The open parenthesis keeps the
            // `;` inside the statement.)
            ("SELECT (1;", PgVerdict::Unavailable),
            // The server's grammar is the authority (R-M5-6): when it accepts, our own syntax
            // errors in that statement are our grammar's gaps and are not shown.
            ("SELECT 2 +", PgVerdict::Accepts),
        ],
    );
    let out = out.expect("not cancelled");
    // Every statement was asked once, with its index, its document range and its exact text.
    assert_eq!(
        asked,
        vec![
            (0, at(text, "SELECT 1"), "SELECT 1".to_owned()),
            (1, at(text, "SELECT * FRM t"), "SELECT * FRM t".to_owned()),
            (2, at(text, "SELECT (1;"), "SELECT (1;".to_owned()),
            (3, at(text, "SELECT 2 +"), "SELECT 2 +".to_owned()),
        ]
    );
    assert_eq!(out.statements.len(), 4);
    assert!(out.statements[0].items.is_empty());
    // Statement 1: only libpg_query's error, on the token its cursor names.
    let s1 = &out.statements[1].items;
    assert_eq!(s1.len(), 1, "{s1:?}");
    assert_eq!(&*s1[0].code, PG_ORACLE_CODE);
    assert_eq!(s1[0].source, DiagSource::PgOracle);
    assert_eq!(s1[0].severity, Severity::Error);
    assert_eq!(s1[0].range, at(text, "FRM"));
    assert!(is_syntax(&s1[0]));
    // Statement 2: libpg_query could not answer, so ours stand (the own parser's source).
    let s2 = &out.statements[2].items;
    assert!(!s2.is_empty());
    assert!(s2.iter().all(|d| d.source == DiagSource::Parse), "{s2:?}");
    assert!(s2.iter().all(is_syntax));
    // The same statement without any oracle reports the same own errors.
    let own = diags(None, pg(), text);
    let own_2: Vec<&Diag> = own
        .iter()
        .filter(|d| at(text, "SELECT (1;").contains_range(d.range))
        .collect();
    assert_eq!(s2.iter().collect::<Vec<_>>(), own_2);
    // Without the oracle, statements 1 and 3 have our own errors; with it, 3 has none of them,
    // only the note that our reading stopped (## m5-t35-fr1 I3).
    assert!(
        own.iter()
            .any(|d| at(text, "SELECT 2 +").contains_range(d.range))
    );
    assert_eq!(
        codes(&out.statements[3].items),
        ["parse.not-fully-checked"],
        "{:?}",
        out.statements[3]
    );

    // A stale answer (the document moved on) makes the whole read stale, never a mix.
    let (stale, _) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        text,
        vec![("SELECT (1;", PgVerdict::Stale)],
    );
    assert_eq!(stale.err(), Some(Cancelled::PendingWrite));
}

#[test]
fn pg_oracle_is_asked_only_where_its_grammar_is_the_servers() {
    let text = "SELECT * FRM t;";
    // MySQL, and PostgreSQL with standard_conforming_strings off (libpg_query reads strings
    // with it on), never ask.
    let (_, asked) = with_oracle(mysql(), ClientFlavor::MySqlCli, text, Vec::new());
    assert!(asked.is_empty());
    let mut off = pg();
    off.modes.standard_conforming_strings = false;
    assert!(!asks_pg_oracle(&off));
    assert!(asks_pg_oracle(&pg()));
    let (_, asked) = with_oracle(off, ClientFlavor::Psql, text, Vec::new());
    assert!(asked.is_empty());
    // A psql variable is substituted by the client before the server parses the text.
    let (out, asked) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        "SELECT * FROM t WHERE id = :id;\nSELECT 1;",
        vec![("SELECT 1", PgVerdict::Accepts)],
    );
    assert_eq!(
        asked.iter().map(|a| a.2.as_str()).collect::<Vec<_>>(),
        ["SELECT 1"]
    );
    assert!(out.unwrap().statements.iter().all(|s| s.items.is_empty()));
}

#[test]
fn server_text_is_a_verbatim_detail_never_a_message() {
    // A server with lc_messages = tr_TR: the message comes back as the server wrote it.
    let message = "\"FRM\" yakınında sözdizimi hatası  İ";
    let text = "SELECT * FRM t;";
    let (out, _) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        text,
        vec![("SELECT * FRM t", rejects(message, None))],
    );
    let items: Vec<Diag> = out.unwrap().into_items();
    assert_eq!(items.len(), 1);
    let d = &items[0];
    assert_eq!(&*d.code, PG_ORACLE_CODE);
    assert_eq!(d.args.as_slice(), [DiagArg::Sql(Arc::from(message))]);
    assert_eq!(message_args(PG_ORACLE_CODE), Some(&["detail"][..]));
    // No cursor: the whole statement.
    assert_eq!(d.range, at(text, "SELECT * FRM t"));
    assert!(d.code.is_ascii() && !d.code.contains(' '));

    // A cursor past the statement (it never should be) is clamped to its end.
    let (out, _) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        text,
        vec![(
            "SELECT * FRM t",
            rejects("syntax error at end of input", Some(400)),
        )],
    );
    let items = out.unwrap().into_items();
    let end = at(text, "SELECT * FRM t").end();
    assert_eq!(items[0].range, TextRange::empty(end));
}

#[test]
fn unknown_is_silent_missing_reports() {
    // `public` is loaded in the seed; `pg_catalog` is not.
    let ds = diags(Some(SEED), pg(), "SELECT * FROM nope");
    assert_eq!(codes(&ds), ["resolve.missing-relation"]);
    assert_eq!(ds[0].args.as_slice(), [DiagArg::Sql(Arc::from("nope"))]);
    assert_eq!(ds[0].source, DiagSource::Resolve);
    assert!(!is_syntax(&ds[0]));
    let ds = diags(Some(SEED), pg(), "SELECT nope FROM customers");
    assert_eq!(codes(&ds), ["resolve.missing-column"]);
    // Unknown: an unloaded schema, no catalog at all, and PostgreSQL's attribute notation
    // (`c.nope` may be the call `nope(c)` while pg_catalog's functions are unknown, T21 C1).
    for (catalog, text) in [
        (Some(SEED), "SELECT * FROM pg_catalog.pg_class"),
        (None, "SELECT * FROM nope"),
        (None, "SELECT nope FROM customers"),
        (Some(SEED), "SELECT c.nope FROM customers c"),
        (Some(SEED), "SELECT now()"),
    ] {
        assert!(diags(catalog, pg(), text).is_empty(), "{text}");
    }
    // R-M5-85: one source per unknown name, never the lint rule's "unknown" beside it.
    let ds = diags(
        Some(SEED),
        pg(),
        "SELECT nope FROM customers c;\nSELECT * FROM nada n;",
    );
    assert_eq!(
        codes(&ds),
        ["resolve.missing-column", "resolve.missing-relation"],
        "{ds:?}"
    );
}

#[test]
fn not_implemented_is_never_shown_and_limits_are_notes() {
    // `CREATE ROLE` is outside R-M5-10's kinds: our grammar does not read it (an UNKNOWN_STMT
    // with `parse.not-implemented`), which is our gap, not the user's error. ## m5-t35-r87
    // (R-M5-87): a known head we do not model is an `Info` note, never an error.
    let ds = diags(None, pg(), "CREATE ROLE alice LOGIN;");
    assert_eq!(codes(&ds), ["parse.not-checked"], "{ds:?}");
    assert_eq!(ds[0].severity, Severity::Info);
    // An error in a statement our grammar reads is still an error.
    let ds = diags(None, pg(), "SELECT * FRM t;");
    assert!(!ds.is_empty());
    assert!(ds.iter().all(|d| d.severity == Severity::Error), "{ds:?}");
    // The parser's limits say the analysis stopped, not that the SQL is wrong.
    let deep = format!("SELECT {}1{};", "(".repeat(3000), ")".repeat(3000));
    let ds = diags(None, pg(), &deep);
    assert!(ds.iter().any(|d| &*d.code == "parse.too-deep"), "{ds:?}");
    assert!(
        ds.iter()
            .filter(|d| &*d.code == "parse.too-deep")
            .all(|d| d.severity == Severity::Info)
    );
}

#[test]
fn diagnostics_are_deduplicated_ordered_and_capped() {
    // alg/25 UI-EDIT-18 test 5: 5,000 lint warnings → 1,000 kept, "4,000 more".
    let one = "SELECT 1 FROM t WHERE a = NULL;\n";
    let text = one.repeat(5_000);
    let out = big(move || {
        let db = db(None, pg(), ClientFlavor::Psql, &text);
        diagnostics_with(&db.analysis(), FileId(0), everything(&text), None).unwrap()
    });
    let items: Vec<&Diag> = out.items().collect();
    assert_eq!(items.len(), MAX_PER_DOCUMENT);
    assert_eq!(out.omitted, 4_000);
    // The ones kept are the first in the text, in text order.
    assert!(
        items
            .windows(2)
            .all(|w| w[0].range.start() < w[1].range.start())
    );
    assert_eq!(items[0].range, at(one, "a = NULL"));
    assert_eq!(&*items[0].code, "lint.correctness.null-comparison");

    // The most severe survive a cap: errors first, then text order.
    let mut text = one.repeat(MAX_PER_DOCUMENT);
    text.push_str("SELECT * FRM t;\n");
    let out = big(move || {
        let db = db(None, pg(), ClientFlavor::Psql, &text);
        diagnostics_with(&db.analysis(), FileId(0), everything(&text), None).unwrap()
    });
    assert!(out.omitted >= 1);
    assert!(out.items().any(|d| d.severity == Severity::Error));
    let last = out.statements.last().unwrap();
    assert!(!last.items.is_empty());

    // Stable: the same input gives the same output, item for item.
    let text = "SELECT * FRM t;\nSELECT 1 FROM t WHERE a = NULL AND b = NULL;\nSELECT (1;";
    let a = diags(None, pg(), text);
    let b = diags(None, pg(), text);
    assert_eq!(a, b);
    let mut sorted = a.clone();
    sorted.sort_by(|x, y| {
        let key = |d: &Diag| {
            (
                d.range.start(),
                d.range.end(),
                std::cmp::Reverse(d.severity),
                d.source,
                d.code.clone(),
            )
        };
        key(x).cmp(&key(y))
    });
    assert_eq!(a, sorted);
    // No two items share a range and a code.
    let mut keys: Vec<(TextRange, &str)> = a.iter().map(|d| (d.range, &*d.code)).collect();
    let n = keys.len();
    keys.sort_by_key(|k| (k.0.start(), k.0.end(), k.1.to_owned()));
    keys.dedup();
    assert_eq!(keys.len(), n);
}

#[test]
fn merge_keeps_one_item_per_range_and_code() {
    use sql_ide::diagnostics::{Oracle, StmtFindings, aggregate};
    let r = TextRange::new(7.into(), 11.into());
    let diag = |source, severity, code: &str, name: &str| Diag {
        range: r,
        severity,
        source,
        code: Arc::from(code),
        args: [DiagArg::Sql(Arc::from(name))].into_iter().collect(),
        fixes: Default::default(),
    };
    let findings = StmtFindings {
        index: 0,
        range: TextRange::up_to(20.into()),
        own: vec![
            diag(DiagSource::Lint, Severity::Warning, "lint.x.y", "a"),
            diag(DiagSource::Lint, Severity::Error, "lint.x.y", "a"),
            diag(
                DiagSource::Resolve,
                Severity::Error,
                "resolve.missing-column",
                "n o",
            ),
            // R-M5-85: the same name at the same range as a certain miss.
            diag(
                DiagSource::Lint,
                Severity::Error,
                "lint.correctness.unknown-column",
                "no",
            ),
        ],
        oracle: Oracle::NotAsked,
    };
    let out = aggregate(vec![findings]);
    let items: Vec<&Diag> = out.items().collect();
    assert_eq!(
        items
            .iter()
            .map(|d| (&*d.code, d.severity))
            .collect::<Vec<_>>(),
        // Same range and severity: the source orders them (resolution before lint).
        [
            ("resolve.missing-column", Severity::Error),
            ("lint.x.y", Severity::Error)
        ]
    );
    assert_eq!(out.omitted, 0);
}

/// Every code the aggregation emits is a machine id with a message in both catalogs.
fn assert_rendered(d: &Diag) {
    let code = &*d.code;
    assert!(
        code.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'),
        "{code}"
    );
    let vars: Vec<&str> = match code.strip_prefix("lint.") {
        Some(rule) => sql_lint::rules::message_args(rule).expect(code).to_vec(),
        None => message_args(code).expect(code).to_vec(),
    };
    assert_eq!(vars.len(), d.args.len(), "{code}: {:?}", d.args);
    let id = fluent_id(code);
    for (lang, ftl) in [("en", EN), ("tr", TR)] {
        assert!(
            ftl.lines().any(|l| l.starts_with(&format!("{id} ="))),
            "{lang}: {id}"
        );
    }
}

#[test]
fn diagnostics_are_codes_and_args_only() {
    // No English in sql-ide's output: codes, and arguments that are SQL text from the
    // document (verbatim), numbers, or a machine word the message selects on.
    let cases: [(Option<&'static str>, DialectCtx, &str); 9] = [
        (
            Some(SEED),
            pg(),
            "SELECT * FROM nope; SELECT nope FROM customers;",
        ),
        (None, pg(), "SELECT * FRM t; SELECT (1; SELECT 'abc;"),
        (
            None,
            pg(),
            "SELECT 1 FROM t WHERE a = NULL; SELECT a, b FROM t GROUP BY a;",
        ),
        (None, pg(), "DELETE FROM t; UPDATE t SET a = 1;"),
        (None, mysql(), "SELECT * FRM t; SELECT `a FROM t;"),
        (None, mysql(), "CREATE TABLE select (a int);"),
        (
            None,
            DialectCtx::new(DialectId::Sqlite, None),
            "SELECT * FRM t; SELECT 1 FROM t WHERE a = NULL;",
        ),
        (None, pg(), "WITH x AS (SELECT 1) SELECT 2;"),
        (
            None,
            pg(),
            "SELECT * FROM (SELECT 1); INSERT INTO t (a, b) VALUES (1);",
        ),
    ];
    let mut seen = 0;
    for (catalog, d, text) in cases {
        for diag in diags(catalog, d, text) {
            assert_rendered(&diag);
            for a in &diag.args {
                if let DiagArg::Sql(s) = a {
                    assert!(
                        text.contains(&**s)
                            || s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'),
                        "{text}: {s}"
                    );
                }
            }
            seen += 1;
        }
    }
    assert!(seen >= 12, "{seen}");
    // The oracle's error too.
    let (out, _) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        "SELECT * FRM t;",
        vec![(
            "SELECT * FRM t",
            rejects("syntax error at or near \"FRM\"", Some(9)),
        )],
    );
    for diag in out.unwrap().items() {
        assert_rendered(diag);
    }
    // Every code the aggregation knows has a message with exactly its variables.
    for code in sql_ide::diagnostics::CODES {
        let id = fluent_id(code);
        for (lang, ftl) in [("en", EN), ("tr", TR)] {
            let msg = message_text(ftl, &id).unwrap_or_else(|| panic!("{lang}: {id}"));
            for v in message_args(code).unwrap() {
                assert!(msg.contains(&format!("${v}")), "{lang}: {id} lacks ${v}");
            }
            assert_eq!(
                msg.matches('$').count(),
                message_args(code).unwrap().len(),
                "{lang}: {id}"
            );
        }
    }
}

/// The text of message `id` (its value line and continuation lines).
fn message_text(ftl: &str, id: &str) -> Option<String> {
    let mut lines = ftl
        .lines()
        .skip_while(|l| !l.starts_with(&format!("{id} =")));
    let first = lines.next()?;
    let mut out = first.to_owned();
    for l in lines {
        if l.starts_with(' ') {
            out.push('\n');
            out.push_str(l);
        } else {
            break;
        }
    }
    Some(out)
}

// ## m5-t35-r87 ---------------------------------------------------------------------------------

fn sqlite() -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, None)
}

fn mariadb() -> DialectCtx {
    DialectCtx::new(DialectId::MariaDb, None)
}

/// R-M5-87: an UNKNOWN_STMT whose first word is no statement head of the dialect is a
/// `Warning` on that word; a head the dialect has but Hacivat does not model is an `Info`;
/// never an `Error` (the server may accept it).
#[test]
fn unknown_statement_heads_are_warnings_and_unmodelled_ones_notes() {
    for d in [pg(), mysql(), mariadb(), sqlite()] {
        let text = "SELECT 1;\nSELEC 1;\n";
        let ds = diags(None, d, text);
        assert_eq!(codes(&ds), ["parse.unknown-statement"], "{d:?} {ds:?}");
        assert_eq!(ds[0].severity, Severity::Warning);
        assert_eq!(ds[0].source, DiagSource::Parse);
        let s = text.find("SELEC 1").unwrap() as u32;
        assert_eq!(ds[0].range, TextRange::at(s.into(), 5.into()));
        assert_eq!(ds[0].args.as_slice(), [DiagArg::Sql(Arc::from("SELEC"))]);
        // Case does not matter; a known statement is silent.
        assert!(diags(None, d, "select 1;").is_empty(), "{d:?}");
        assert_eq!(
            codes(&diags(None, d, "frob the table;")),
            ["parse.unknown-statement"],
            "{d:?}"
        );
    }
    // A keyword of the dialect the statement table does not list may head a statement the
    // server takes (PostgreSQL CLUSTER): a note, never "unknown".
    // So is any keyword (the keyword tables carry no "starts a statement" mark).
    for text in ["CLUSTER t;", "FROM t;"] {
        let ds = diags(None, pg(), text);
        assert_eq!(codes(&ds), ["parse.not-checked"], "{text}: {ds:?}");
        assert_eq!(ds[0].severity, Severity::Info);
    }
    // MySQL's HANDLER is modelled (Task 16): nothing, or at most a note.
    for d in [mysql(), mariadb()] {
        let ds = diags(None, d, "HANDLER t OPEN;");
        assert!(
            ds.iter().all(|x| x.severity <= Severity::Info),
            "{d:?} {ds:?}"
        );
    }
    // Real statements of each dialect are never warned about (the dialect's statement heads).
    let real: [(DialectCtx, &[&str]); 4] = [
        (
            pg(),
            &[
                "CREATE ROLE alice",
                "REINDEX TABLE t",
                "CHECKPOINT",
                "ANALYZE t",
                "VACUUM t",
                "CLUSTER t",
                "LOAD 'x'",
                "REASSIGN OWNED BY a TO b",
                "IMPORT FOREIGN SCHEMA s FROM SERVER x INTO t",
                "SECURITY LABEL ON TABLE t IS 'x'",
            ],
        ),
        (
            mysql(),
            &[
                "HANDLER t OPEN",
                "HELP 'contents'",
                "XA START 'x'",
                "CHECKSUM TABLE t",
                "KILL 1",
                "USE db",
                "DO 1",
                "CALL p()",
                "SHUTDOWN",
                "PURGE BINARY LOGS TO 'x'",
                "INSTALL PLUGIN p SONAME 'x'",
                "CACHE INDEX t IN c",
                "SIGNAL SQLSTATE '45000'",
            ],
        ),
        (
            mariadb(),
            &["HANDLER t OPEN", "HELP 'contents'", "BACKUP STAGE START"],
        ),
        (
            sqlite(),
            &[
                "PRAGMA foreign_keys",
                "VACUUM",
                "ATTACH 'x' AS y",
                "DETACH y",
                "REINDEX",
                "ANALYZE",
                "SAVEPOINT a",
                "RELEASE a",
            ],
        ),
    ];
    for (d, stmts) in real {
        for s in stmts {
            let ds = diags(None, d, s);
            assert!(
                ds.iter().all(|x| &*x.code != "parse.unknown-statement"),
                "{d:?} {s}: {ds:?}"
            );
            assert!(
                ds.iter()
                    .filter(|x| &*x.code == "parse.not-checked")
                    .all(|x| x.severity == Severity::Info),
                "{d:?} {s}"
            );
        }
    }
    // Never for client lines (a DELIMITER line read as SQL) or executable comments.
    for (d, text) in [
        (mysql(), "DELIMITER //\nSELECT 1//\nDELIMITER ;\n"),
        (mariadb(), "delimiter $$\n"),
        (
            mysql(),
            "/*!40101 SET NAMES utf8 */;\n/*!50003 FROB 1 */;\n",
        ),
        (mysql(), "/*!40101 FROB */ x;"),
    ] {
        let ds = diags(None, d, text);
        assert!(
            ds.iter()
                .all(|x| !matches!(&*x.code, "parse.unknown-statement" | "parse.not-checked")),
            "{d:?} {text:?}: {ds:?}"
        );
    }
    // PostgreSQL: the oracle's verdict decides.
    let text = "SELEC 1;\nCREATE ROLE alice;";
    let (out, _) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        text,
        vec![
            (
                "SELEC 1",
                rejects("syntax error at or near \"SELEC\"", Some(0)),
            ),
            ("CREATE ROLE alice", PgVerdict::Accepts),
        ],
    );
    let items = out.unwrap().into_items();
    // ## m5-t35-fr1 (I3): where libpg_query accepts what our grammar does not read, one note
    // says the statement was not fully checked.
    assert_eq!(
        codes(&items),
        [PG_ORACLE_CODE, "parse.not-fully-checked"],
        "{items:?}"
    );
    assert_eq!(items[1].severity, Severity::Info);
    // Without an answer, ours stand.
    let (out, _) = with_oracle(pg(), ClientFlavor::Psql, text, Vec::new());
    assert_eq!(
        codes(&out.unwrap().into_items()),
        ["parse.unknown-statement", "parse.not-checked"]
    );
}

// ## m5-t35-fr1 ---------------------------------------------------------------------------------

fn pg_at(major: u16) -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(major, 0, 0)))
}

fn sql_args(d: &Diag) -> Vec<&str> {
    d.args
        .iter()
        .map(|a| match a {
            DiagArg::Sql(s) => &**s,
            other => panic!("{other:?}"),
        })
        .collect()
}

/// R-M5-88 (I2): statements and subcommands of MySQL and MariaDB this grammar does not read
/// are `Info` notes, never errors; a construct the dialect lacks stays an error.
#[test]
fn vendor_statements_we_do_not_read_are_notes_never_errors() {
    let maria114 = DialectCtx::new(DialectId::MariaDb, Some(ServerVersion::new(11, 4, 0)));
    let cases: [(DialectCtx, &str); 18] = [
        (mysql(), "SET ROLE r"),
        (mysql(), "SET DEFAULT ROLE r TO u"),
        (mysql(), "SET RESOURCE GROUP g"),
        (mysql(), "START REPLICA"),
        (mysql(), "START SLAVE"),
        (mysql(), "START GROUP_REPLICATION"),
        (mysql(), "LOAD XML INFILE 'x' INTO TABLE t"),
        (mysql(), "LOAD INDEX INTO CACHE t"),
        (mysql(), "ALTER INSTANCE ROTATE INNODB MASTER KEY"),
        // ## m5-t16d (named exception): MariaDB's `SHOW EXPLAIN FOR 1` is read now; another
        // unread `SHOW` form stands in.
        (mariadb(), "SHOW SLAVE 'c' STATUS"),
        (mariadb(), "EXECUTE IMMEDIATE 'SELECT 1'"),
        (mariadb(), "START SLAVE"),
        (mariadb(), "SET STATEMENT max_statement_time=1 FOR SELECT 1"),
        (mariadb(), "SET ROLE r"),
        (mariadb(), "ANALYZE TABLE t PERSISTENT FOR ALL"),
        (maria114, "EXECUTE IMMEDIATE 'SELECT 1'"),
        (maria114, "SET STATEMENT max_statement_time=1 FOR SELECT 1"),
        // ## m5-t16d (named exception): MariaDB's `ANALYZE SELECT 1` is read now (the statement's
        // own kind); a form still not read stands in for it.
        (maria114, "ANALYZE TABLE t PERSISTENT FOR ALL"),
    ];
    for (d, text) in cases {
        let ds = diags(None, d, text);
        assert!(
            ds.iter().all(|x| x.severity <= Severity::Info),
            "{d:?} {text}: {ds:?}"
        );
        // ## m5-t35-fr2 (I5): a statement's head note, or the note on a part of it.
        assert!(
            ds.iter()
                .any(|x| matches!(&*x.code, "parse.not-checked" | "parse.not-modelled")),
            "{d:?} {text}: {ds:?}"
        );
        assert_eq!(ds.len(), 1, "{d:?} {text}: one note: {ds:?}");
        // One item per token.
        let mut ranges: Vec<TextRange> = ds.iter().map(|x| x.range).collect();
        let n = ranges.len();
        ranges.dedup();
        assert_eq!(ranges.len(), n, "{text}: {ds:?}");
    }
    // The word as written is the note's argument.
    let ds = diags(None, mysql(), "start replica");
    assert_eq!(codes(&ds), ["parse.not-checked"]);
    assert_eq!(sql_args(&ds[0]), ["start"]);
    // MariaDB has no TABLE statement: still an error.
    let ds = diags(None, mariadb(), "TABLE t");
    assert!(
        ds.iter()
            .any(|x| &*x.code == "parse.unsupported-feature" && x.severity == Severity::Error),
        "{ds:?}"
    );
}

/// R-M5-88: a construct a newer server has is an error naming the product and the version.
#[test]
fn version_gates_name_the_version_they_need() {
    let cases: [(DialectCtx, &str, [&str; 2]); 4] = [
        (
            DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 0, 18))),
            "INSERT INTO t (a, b) VALUES (1, 2) AS new ON DUPLICATE KEY UPDATE b = new.b",
            ["MySQL", "8.0.19"],
        ),
        (
            DialectCtx::new(DialectId::Sqlite, Some(ServerVersion::new(3, 34, 1))),
            "DELETE FROM t RETURNING a",
            ["SQLite", "3.35"],
        ),
        (
            pg_at(14),
            "MERGE INTO customers c USING orders o ON c.id = o.customer_id WHEN MATCHED THEN DELETE",
            ["PostgreSQL", "15"],
        ),
        (
            DialectCtx::new(DialectId::MariaDb, Some(ServerVersion::new(10, 5, 9))),
            "SELECT * FROM t ORDER BY a OFFSET 1 ROWS",
            ["MariaDB", "10.6"],
        ),
    ];
    for (d, text, want) in cases {
        let ds = diags(None, d, text);
        let gates: Vec<&Diag> = ds
            .iter()
            .filter(|x| &*x.code == "parse.version-gate")
            .collect();
        assert_eq!(gates.len(), 1, "{text}: {ds:?}");
        assert_eq!(gates[0].severity, Severity::Error);
        assert_eq!(sql_args(gates[0]), want, "{text}");
    }
}

/// fr1 I1: libpg_query reads PostgreSQL 18's grammar, so it accepts what an older server in
/// force refuses: the version gate stays under its `Accepts`.
#[test]
fn version_gates_survive_the_oracles_accepts() {
    let cases: [(u16, &'static str); 3] = [
        (
            14,
            "MERGE INTO customers c USING orders o ON c.id = o.customer_id WHEN MATCHED THEN DELETE",
        ),
        (15, "SELECT JSON_OBJECT('a': 1)"),
        (
            15,
            "SELECT * FROM JSON_TABLE('[]', '$[*]' COLUMNS (a int PATH '$.a')) j",
        ),
    ];
    for (major, text) in cases {
        let (out, _) = with_oracle(
            pg_at(major),
            ClientFlavor::Psql,
            text,
            vec![(text, PgVerdict::Accepts)],
        );
        let items = out.unwrap().into_items();
        assert!(
            items
                .iter()
                .any(|x| &*x.code == "parse.version-gate" && x.severity == Severity::Error),
            "PG {major} {text}: {items:?}"
        );
        // A server that has it: nothing.
        let (out, _) = with_oracle(
            pg_at(18),
            ClientFlavor::Psql,
            text,
            vec![(text, PgVerdict::Accepts)],
        );
        let items = out.unwrap().into_items();
        assert!(items.is_empty(), "PG 18 {text}: {items:?}");
    }
}

/// fr1 I3: where libpg_query accepts a statement our grammar did not fully read, one `Info`
/// note says so (the lint's destructive rules skip statements with syntax errors).
#[test]
fn accepted_but_not_fully_read_statements_carry_one_note() {
    let text = "DELETE FROM customers RETURNING 1::int ARRAY";
    let (out, _) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        text,
        vec![(text, PgVerdict::Accepts)],
    );
    let items = out.unwrap().into_items();
    assert_eq!(codes(&items), ["parse.not-fully-checked"], "{items:?}");
    assert_eq!(items[0].severity, Severity::Info);
    assert!(text[usize::from(items[0].range.start())..].starts_with("ARRAY"));
    // Without an answer: our note on what we do not read, never an error.
    let ds = diags(None, pg(), text);
    assert!(ds.iter().all(|x| x.severity <= Severity::Info), "{ds:?}");
    assert!(
        ds.iter().any(|x| &*x.code == "parse.not-modelled"),
        "{ds:?}"
    );
    // A statement we read fully: the lint runs, no note.
    let text = "DELETE FROM customers";
    let (out, _) = with_oracle(
        pg(),
        ClientFlavor::Psql,
        text,
        vec![(text, PgVerdict::Accepts)],
    );
    assert_eq!(
        codes(&out.unwrap().into_items()),
        ["lint.destructive.delete-without-where"]
    );
}

/// fr1 minor: MariaDB's (and MySQL's in programs) labelled compound statements are no
/// unknown heads, nor is the `END …` tail the split leaves.
#[test]
fn labelled_compound_statements_are_not_unknown_heads() {
    // ## m5-t16c (C-M5-12, named exception): the parser reads a labelled MariaDB block as one
    // statement now. `lbl: BEGIN NOT ATOMIC … END lbl` is a `Compound` (no note); a top-level
    // `lbl: LOOP …` is one not-modelled statement: one "not fully checked" note at its head,
    // never an unknown head, and no note on an `END …` piece (there is none).
    let text = "lbl: BEGIN NOT ATOMIC SELECT 1; END lbl";
    let ds = diags(None, mariadb(), text);
    assert!(
        ds.iter()
            .all(|x| !matches!(&*x.code, "parse.unknown-statement" | "parse.not-checked")),
        "{text}: {ds:?}"
    );
    let text = "lbl: LOOP SELECT 1; END LOOP lbl";
    let ds = diags(None, mariadb(), text);
    assert!(
        ds.iter().all(|x| &*x.code != "parse.unknown-statement"),
        "{text}: {ds:?}"
    );
    let notes: Vec<_> = ds
        .iter()
        .filter(|x| &*x.code == "parse.not-checked")
        .collect();
    assert_eq!(notes.len(), 1, "{text}: {ds:?}");
    assert_eq!(u32::from(notes[0].range.start()), 0, "{text}: {ds:?}");
}

/// Every `sql-*` message of the catalogs is a code's (the reverse of
/// `diagnostics_are_codes_and_args_only`).
#[test]
fn every_sql_message_is_a_code() {
    let known: Vec<String> = sql_ide::diagnostics::CODES
        .iter()
        .chain(sql_ide::hover::CODES.iter())
        .map(|c| fluent_id(c))
        .collect();
    for (lang, ftl) in [("en", EN), ("tr", TR)] {
        let mut seen = 0;
        for l in ftl.lines() {
            let Some((id, _)) = l.split_once(" =") else {
                continue;
            };
            if id.starts_with("sql-") && !id.contains(' ') {
                assert!(known.iter().any(|k| k == id), "{lang}: {id} is no code");
                seen += 1;
            }
        }
        assert_eq!(seen, known.len(), "{lang}");
    }
}

// ## m5-t35-fr2 ---------------------------------------------------------------------------------

/// I5: what the grammar does not read is `parse.not-checked` on a statement's first word (its
/// word as the argument) and `parse.not-modelled` (no argument) anywhere else; a part inside a
/// statement whose head already has a note adds nothing; never an empty word.
#[test]
fn not_modelled_parts_and_heads_get_one_note_each() {
    let part = |d: DialectCtx, text: &str, at: &str| {
        let ds = diags(None, d, text);
        assert_eq!(codes(&ds), ["parse.not-modelled"], "{text}: {ds:?}");
        assert_eq!(ds[0].severity, Severity::Info);
        assert!(ds[0].args.is_empty());
        let s = text.find(at).unwrap();
        assert_eq!(usize::from(ds[0].range.start()), s, "{text}");
    };
    part(pg(), "SELECT 1::int ARRAY", "ARRAY");
    part(pg(), "SELECT * FROM ONLY (t)", "(");
    part(mysql(), "SET NAMES utf8mb4 COLLATE DEFAULT", "DEFAULT");
    // A head we do not read: one note, on the head, whatever is inside.
    for d in [mysql(), mariadb()] {
        let ds = diags(None, d, "SET ROLE r");
        assert_eq!(ds.len(), 1, "{d:?}: {ds:?}");
        assert_eq!(ds[0].severity, Severity::Info);
    }
    let ds = diags(None, mysql(), "START REPLICA");
    assert_eq!(codes(&ds), ["parse.not-checked"]);
    assert_eq!(sql_args(&ds[0]), ["START"]);
    // At the end of the text there is no word: the part note, never an empty argument.
    let ds = diags(None, mysql(), "CREATE FUNCTION f");
    assert!(
        ds.iter().any(|x| &*x.code == "parse.not-modelled"),
        "{ds:?}"
    );
    for x in &ds {
        for a in &x.args {
            assert!(!matches!(a, DiagArg::Sql(s) if s.is_empty()), "{ds:?}");
        }
    }
}

/// Minors: MySQL/MariaDB `SHOW <not a keyword>` is a warning like an unknown head; a label is
/// only `name:` before a compound statement's keyword.
#[test]
fn show_forms_and_labels() {
    for d in [mysql(), mariadb()] {
        let ds = diags(None, d, "SHOW frobs");
        assert_eq!(codes(&ds), ["parse.unknown-statement"], "{d:?}: {ds:?}");
        assert_eq!(ds[0].severity, Severity::Warning);
        assert_eq!(sql_args(&ds[0]), ["frobs"]);
        assert!(diags(None, d, "SHOW TABLES").is_empty(), "{d:?}");
        // `SELEC: 1` is no label.
        let ds = diags(None, d, "SELEC: 1");
        assert!(
            ds.iter().any(|x| &*x.code == "parse.unknown-statement"),
            "{d:?}: {ds:?}"
        );
    }
}
