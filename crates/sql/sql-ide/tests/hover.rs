//! M5 Task 35: hover (alg/25 UI-EDIT-18 step 5, R-M5-14 content): what a name is, with its
//! source layer (RES-03), signatures from the filled `FnSig`s or Task 34's curated rows, a
//! verbatim comment, Safe fixes, and never a certainty the resolution does not have (`Unknown`
//! says why; `Missing` says so).

use std::sync::Arc;

use sql_catalog::MemCatalog;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_ide::hover::{
    HoverInfo, HoverKind, HoverValue, MAX_COMMENT_LINES, MAX_SIGNATURES, message_args,
};
use sql_ide::{Msg, hover};
use sql_lint::LintConfig;
use sql_resolve::{NameKind, ResolveMode, SourceLayer};
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_syntax::DiagArg;
use sql_text::TextSize;

const SEED: &str = include_str!("../../sql-testkit/corpus/catalog/seed.json");
const EN: &str = include_str!("../../../../locales/en/hacivat-core.ftl");
const TR: &str = include_str!("../../../../locales/tr/hacivat-core.ftl");

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(16, 0, 0)))
}

fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))
}

fn big<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("hover-test".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// The hover at `┃` in `text` (the marker removed), in `mode`, against `catalog` when given.
fn hover_in(
    catalog: Option<&str>,
    d: DialectCtx,
    mode: ResolveMode,
    text: &str,
) -> Option<HoverInfo> {
    let at = text.find('┃').expect("a caret");
    let clean = text.replacen('┃', "", 1);
    let catalog = catalog.map(str::to_owned);
    big(move || {
        let mut db = SqlDb::new();
        let connection = catalog.map(|json| {
            db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(&json).unwrap()));
            ConnId(0)
        });
        let config = FileConfig {
            connection,
            mode,
            // A roomy lint budget: the 5 ms per-rule budget is wall-clock time, and a
            // loaded machine must not add a `meta.rule-budget` note to one run only (as
            // `sql-sema`'s tests, ## m5-t32-fu).
            lint: Arc::new(LintConfig {
                budget: std::time::Duration::from_secs(10),
                ..LintConfig::default()
            }),
            ..FileConfig::default()
        };
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            d,
            ClientFlavor::None,
            &config,
        );
        hover(&db.analysis(), FileId(0), TextSize::from(at as u32)).expect("not cancelled")
    })
}

fn seed(text: &str) -> HoverInfo {
    hover_in(Some(SEED), pg(), ResolveMode::Playground, text).expect("a hover")
}

fn sql(s: &str) -> HoverValue {
    HoverValue::Sql(Arc::from(s))
}

fn row<'h>(h: &'h HoverInfo, label: &str) -> Option<&'h HoverValue> {
    h.rows.iter().find(|r| &*r.label == label).map(|r| &r.value)
}

fn title_args(h: &HoverInfo) -> Vec<&str> {
    h.title
        .args
        .iter()
        .map(|a| match a {
            DiagArg::Sql(s) => &**s,
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn hover_on_column_shows_type_nullability_and_source_table() {
    let h = seed("SELECT c.em┃ail, c.city FROM customers c");
    assert_eq!(h.kind, HoverKind::Column);
    assert_eq!(&*h.title.code, "hover.title.column");
    assert_eq!(title_args(&h), ["email"]);
    assert_eq!(row(&h, "hover.row.type"), Some(&sql("text")));
    assert_eq!(row(&h, "hover.row.null"), Some(&sql("NOT NULL")));
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.customers")));
    assert_eq!(h.source_layer, Some(SourceLayer::Snapshot));
    // The range is the hovered part of the name.
    let text = "SELECT c.email, c.city FROM customers c";
    let s = text.find("email").unwrap() as u32;
    assert_eq!(h.range.start(), TextSize::from(s));
    assert_eq!(h.range.end(), TextSize::from(s + 5));

    // A nullable column, unqualified.
    let h = seed("SELECT ci┃ty FROM customers");
    assert_eq!(row(&h, "hover.row.null"), Some(&sql("NULL")));
    assert_eq!(row(&h, "hover.row.type"), Some(&sql("text")));
    // The default as the server stores it, verbatim.
    let h = seed("SELECT created_a┃t FROM customers");
    assert_eq!(row(&h, "hover.row.default"), Some(&sql("now()")));
    assert_eq!(
        row(&h, "hover.row.type"),
        Some(&sql("timestamp with time zone"))
    );

    // The qualifier is the alias: its relation.
    let h = seed("SELECT ┃c.email FROM customers c");
    assert_eq!(h.kind, HoverKind::Alias);
    assert_eq!(title_args(&h), ["c"]);
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.customers")));
    // The relation itself, and an alias where it is defined.
    let h = seed("SELECT 1 FROM custo┃mers c");
    assert_eq!(h.kind, HoverKind::Table);
    assert_eq!(title_args(&h), ["public.customers"]);
    let h = seed("SELECT 1 FROM customers ┃c");
    assert_eq!(h.kind, HoverKind::Alias);
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.customers")));
}

#[test]
fn hover_shows_the_source_layer() {
    // COMPL-49's table: created above in the file, read in Script mode.
    let text = "CREATE TABLE tmp_x(a int);\nSELECT a FROM tmp_┃x;";
    let h = hover_in(Some(SEED), pg(), ResolveMode::Script, text).expect("a hover");
    assert_eq!(h.kind, HoverKind::Table);
    assert_eq!(h.source_layer, Some(SourceLayer::FileDdl));
    let source = h.source().expect("a source line");
    assert_eq!(&*source.code, "hover.layer.file-ddl");
    assert!(source.args.is_empty());
    let h = hover_in(
        Some(SEED),
        pg(),
        ResolveMode::Script,
        "CREATE TABLE tmp_x(a int);\nSELECT ┃a FROM tmp_x;",
    )
    .expect("a hover");
    assert_eq!(h.kind, HoverKind::Column);
    assert_eq!(row(&h, "hover.row.type"), Some(&sql("int")));
    assert_eq!(h.source_layer, Some(SourceLayer::FileDdl));
    // COMPL-50: Playground ignores the file's DDL, and `public` is loaded: certainly missing.
    let h = hover_in(Some(SEED), pg(), ResolveMode::Playground, text).expect("a hover");
    assert_eq!(h.kind, HoverKind::Missing(NameKind::Relation));
    assert_eq!(&*h.title.code, "hover.missing.relation");
    assert_eq!(h.source_layer, None);
    // The snapshot's own table.
    let h = seed("SELECT 1 FROM ┃customers");
    assert_eq!(
        h.source().map(|m| m.code),
        Some(Arc::from("hover.layer.snapshot"))
    );
    // A CTE is the statement's own.
    let h = seed("WITH x AS (SELECT 1 AS k) SELECT k FROM ┃x");
    assert_eq!(h.kind, HoverKind::Cte);
    assert_eq!(h.source_layer, Some(SourceLayer::Local));
    let h = seed("WITH ┃x AS (SELECT 1 AS k) SELECT k FROM x");
    assert_eq!(h.kind, HoverKind::Cte);
}

#[test]
fn unknown_is_never_shown_as_an_object() {
    // pg_catalog is not loaded in the seed: no certainty, and the reason.
    let h = seed("SELECT * FROM pg_catalog.pg_cl┃ass");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Relation));
    assert_eq!(&*h.title.code, "hover.unknown.relation");
    assert_eq!(title_args(&h), ["pg_catalog.pg_class"]);
    assert_eq!(
        row(&h, "hover.row.reason"),
        Some(&HoverValue::Msg(Msg {
            code: Arc::from("hover.reason.not-loaded"),
            args: Default::default(),
        }))
    );
    assert_eq!(h.source_layer, None);
    assert!(h.signatures.is_empty());
    // No catalog at all.
    let h = hover_in(
        None,
        pg(),
        ResolveMode::Playground,
        "SELECT * FROM custo┃mers",
    )
    .expect("a hover");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Relation));
    // A certain miss says so.
    let h = seed("SELECT * FROM no┃pe");
    assert_eq!(h.kind, HoverKind::Missing(NameKind::Relation));
    assert_eq!(title_args(&h), ["nope"]);
    let h = seed("SELECT no┃pe FROM customers");
    assert_eq!(h.kind, HoverKind::Missing(NameKind::Column));
    // PostgreSQL attribute notation (T21 C1): `c.nope` may be the call `nope(c)`.
    let h = seed("SELECT c.no┃pe FROM customers c");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Column));
    assert_eq!(row(&h, "hover.row.possible-call"), Some(&sql("nope(c)")));
    // An unqualified call while pg_catalog's functions are not loaded.
    let h = seed("SELECT no┃w()");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Function));
    // Nothing to say about a keyword or a literal.
    assert!(hover_in(Some(SEED), pg(), ResolveMode::Playground, "SEL┃ECT 1").is_none());
    assert!(hover_in(Some(SEED), pg(), ResolveMode::Playground, "SELECT 1┃2").is_none());
}

/// A MySQL 8.4 snapshot as M4 reads it: the built-in names without arguments (R-M4-33).
const MYSQL_84: &str = r#"{ "dialect": "mysql", "lower_case_table_names": 0,
  "databases": ["hv"], "search_path": ["hv"],
  "schemas": [ { "name": "hv",
    "relations": [ { "name": "t", "columns": [ { "name": "d", "type": "datetime" } ] } ],
    "functions": [ { "name": "DATE_FORMAT", "kind": "function", "builtin": true },
                   { "name": "NOW", "kind": "function", "builtin": true } ] } ] }"#;

#[test]
fn mysql_builtin_hover_has_a_signature_offline() {
    let text = "SELECT DATE_FO┃RMAT(d, '%Y') FROM t";
    let expect = "DATE_FORMAT(date DATETIME, format VARCHAR) RETURNS VARCHAR";
    // The snapshot names it; the curated row fills the signature (T34's carry).
    let h = hover_in(Some(MYSQL_84), mysql(), ResolveMode::Playground, text).expect("a hover");
    assert_eq!(h.kind, HoverKind::Function);
    assert_eq!(h.source_layer, Some(SourceLayer::Builtin));
    assert_eq!(h.signatures, [Arc::from(expect)]);
    assert_eq!(h.signature_count, 1);
    // No connection at all: the curated row alone (a built-in wins an unqualified call on
    // MySQL, so this is a fact without a catalog).
    let h = hover_in(None, mysql(), ResolveMode::Playground, text).expect("a hover");
    assert_eq!(h.kind, HoverKind::Function);
    assert_eq!(h.source_layer, Some(SourceLayer::Builtin));
    assert_eq!(h.signatures, [Arc::from(expect)]);
    // A qualified call is a stored routine's: never the built-in.
    let h = hover_in(
        None,
        mysql(),
        ResolveMode::Playground,
        "SELECT hv.DATE_FO┃RMAT(d) FROM t",
    )
    .expect("a hover");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Function));
    assert!(h.signatures.is_empty());
}

#[test]
fn signatures_are_capped_and_counted() {
    let overloads: Vec<String> = (0..7)
        .map(|i| {
            let args: Vec<String> = (0..i)
                .map(|k| format!(r#"{{ "name": "a{k}", "type": "int" }}"#))
                .collect();
            format!(
                r#"{{ "name": "f", "kind": "function", "args": [{}], "returns": "int" }}"#,
                args.join(", ")
            )
        })
        .collect();
    let catalog = format!(
        r#"{{ "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
          "search_path": ["public"],
          "schemas": [ {{ "name": "public",
            "relations": [ {{ "name": "t", "comment": "line 1\nline 2\nline 3\nline 4\nline 5",
              "columns": [ {{ "name": "a", "type": "int" }} ] }} ],
            "functions": [ {} ] }} ] }}"#,
        overloads.join(", ")
    );
    let h = hover_in(
        Some(&catalog),
        pg(),
        ResolveMode::Playground,
        "SELECT ┃f(1)",
    )
    .expect("a hover");
    assert_eq!(h.kind, HoverKind::Function);
    assert_eq!(h.signatures.len(), MAX_SIGNATURES);
    assert_eq!(h.signature_count, 7);
    // ## m5-t35-fr1: the form `f(1)` fits comes first, then the others in catalog order.
    assert_eq!(&*h.signatures[0], "f(a0 int) RETURNS int");
    assert_eq!(&*h.signatures[1], "f() RETURNS int");
    let m = h.signatures_msg().expect("a count");
    assert_eq!(&*m.code, "hover.signatures");
    assert_eq!(m.args.as_slice(), [DiagArg::Int(5), DiagArg::Int(7)]);
    // The comment, verbatim, at most three lines.
    let h = hover_in(
        Some(&catalog),
        pg(),
        ResolveMode::Playground,
        "SELECT a FROM ┃t",
    )
    .expect("a hover");
    assert_eq!(h.comment.as_deref(), Some("line 1\nline 2\nline 3"));
    assert_eq!(MAX_COMMENT_LINES, 3);
}

#[test]
fn hover_offers_safe_fixes_only() {
    let h = hover_in(
        Some(SEED),
        pg(),
        ResolveMode::Playground,
        "SELECT 1 FROM customers WHERE city = NU┃LL",
    )
    .expect("a hover");
    // No name there: the card is the problem itself, with its Safe fix.
    assert_eq!(h.kind, HoverKind::Problem);
    assert_eq!(&*h.title.code, "lint.correctness.null-comparison");
    assert_eq!(h.problems.len(), 1);
    assert_eq!(h.fixes.len(), 1, "{:?}", h.fixes);
    assert_eq!(&*h.fixes[0].code, "null-comparison.is-null");
    // The unused CTE's removal is Unsafe: never offered in one click.
    let h = hover_in(
        Some(SEED),
        pg(),
        ResolveMode::Playground,
        "WITH ┃x AS (SELECT 1) SELECT 2",
    )
    .expect("a hover");
    assert_eq!(h.kind, HoverKind::Cte);
    assert_eq!(h.problems.len(), 1);
    assert_eq!(&*h.problems[0].code, "lint.suspicious.unused-cte");
    assert!(h.fixes.is_empty());
    assert!(h.problems[0].fixes.is_empty());
}

/// Every message a hover card names has a Fluent message in EN and TR with its variables.
fn assert_msg(m: &Msg) {
    let vars = message_args(&m.code).unwrap_or_else(|| panic!("{}", m.code));
    assert_eq!(vars.len(), m.args.len(), "{}", m.code);
    let id = sql_ide::diagnostics::fluent_id(&m.code);
    for (lang, ftl) in [("en", EN), ("tr", TR)] {
        assert!(
            ftl.lines().any(|l| l.starts_with(&format!("{id} ="))),
            "{lang}: {id}"
        );
    }
}

#[test]
fn hover_is_codes_and_args_only() {
    let cases = [
        "SELECT c.em┃ail FROM customers c",
        "SELECT ┃c.email FROM customers c",
        "SELECT * FROM pg_catalog.pg_cl┃ass",
        "SELECT * FROM no┃pe",
        "SELECT c.no┃pe FROM customers c",
        "SELECT no┃w()",
        "WITH x AS (SELECT 1 AS k) SELECT ┃k FROM x",
        "SELECT ┃d.k FROM (SELECT 1 AS k) d",
    ];
    for text in cases {
        let h = seed(text);
        assert_msg(&h.title);
        for r in &h.rows {
            let label = Msg {
                code: r.label.clone(),
                args: Default::default(),
            };
            assert_msg(&label);
            if let HoverValue::Msg(m) = &r.value {
                assert_msg(m);
            }
        }
        if let Some(m) = h.source() {
            assert_msg(&m);
        }
    }
    for code in sql_ide::hover::CODES {
        let id = sql_ide::diagnostics::fluent_id(code);
        for ftl in [EN, TR] {
            assert!(
                ftl.lines().any(|l| l.starts_with(&format!("{id} ="))),
                "{id}"
            );
        }
    }
}

// ## m5-t35-fr1 ---------------------------------------------------------------------------------

/// A libpg_query that answers one verdict for every statement.
struct Always(sql_ide::diagnostics::PgVerdict);

impl sql_ide::diagnostics::PgFirstError for Always {
    fn first_error(
        &self,
        _: &sql_ide::diagnostics::PgStatement<'_>,
    ) -> sql_ide::diagnostics::PgVerdict {
        self.0.clone()
    }
}

/// The hover at `┃` with libpg_query answering `verdict`, and the diagnostics holding the
/// caret from the same aggregation.
fn hover_and_diags(
    text: &str,
    verdict: Option<sql_ide::diagnostics::PgVerdict>,
) -> (Option<HoverInfo>, Vec<sql_syntax::Diag>) {
    let at = text.find('┃').expect("a caret");
    let clean = text.replacen('┃', "", 1);
    big(move || {
        let mut db = SqlDb::new();
        db.set_catalog(ConnId(0), Arc::new(MemCatalog::from_json(SEED).unwrap()));
        let config = FileConfig {
            connection: Some(ConnId(0)),
            lint: Arc::new(LintConfig {
                budget: std::time::Duration::from_secs(10),
                ..LintConfig::default()
            }),
            ..FileConfig::default()
        };
        db.open(
            FileId(0),
            Arc::from(clean.as_str()),
            pg(),
            ClientFlavor::Psql,
            &config,
        );
        let a = db.analysis();
        let oracle = verdict.map(Always);
        let pg = oracle
            .as_ref()
            .map(|o| o as &dyn sql_ide::diagnostics::PgFirstError);
        let at = TextSize::from(at as u32);
        let h = sql_ide::hover::hover_with(&a, FileId(0), at, pg).expect("not cancelled");
        let all = sql_ide::diagnostics::diagnostics_with(
            &a,
            FileId(0),
            sql_text::TextRange::up_to(TextSize::of(clean.as_str())),
            pg,
        )
        .expect("not cancelled")
        .into_items();
        let mut here: Vec<sql_syntax::Diag> = all
            .into_iter()
            .filter(|d| d.range.contains_inclusive(at))
            .collect();
        here.sort_by_key(|d| std::cmp::Reverse(d.severity));
        (h, here)
    })
}

/// fr1 I4: the card's problems are the squiggles' (the same aggregation, libpg_query's verdict
/// included), under `Accepts` and `Rejects`.
#[test]
fn hover_problems_agree_with_the_diagnostics() {
    use sql_ide::diagnostics::PgVerdict;
    let text = "DELETE FROM customers RETURNING 1::int ┃ARRAY";
    let (h, here) = hover_and_diags(text, Some(PgVerdict::Accepts));
    let h = h.expect("a card");
    assert_eq!(h.problems, here);
    assert_eq!(
        h.problems.iter().map(|d| &*d.code).collect::<Vec<_>>(),
        ["parse.not-fully-checked"]
    );
    // Without libpg_query, our own note.
    let (h, here) = hover_and_diags(text, None);
    let h = h.expect("a card");
    assert_eq!(h.problems, here);
    assert!(h.problems.iter().any(|d| &*d.code == "parse.not-modelled"));
    // Rejects: libpg_query's error is the card's problem, ours are gone.
    let text = "SELECT * ┃FRM t";
    let (h, here) = hover_and_diags(
        text,
        Some(PgVerdict::Rejects {
            message: Arc::from("syntax error at or near \"FRM\""),
            at: Some(TextSize::from(9)),
        }),
    );
    let h = h.expect("a card");
    assert_eq!(h.problems, here);
    assert_eq!(
        h.problems.iter().map(|d| &*d.code).collect::<Vec<_>>(),
        ["parse.pg-oracle"]
    );
    // Accepts there: no problem at all.
    let (h, here) = hover_and_diags(text, Some(PgVerdict::Accepts));
    assert!(
        here.iter()
            .all(|d| d.severity == sql_syntax::Severity::Info)
    );
    if let Some(h) = h {
        assert_eq!(h.problems, here);
    }
}

/// fr1 minors: a CTE of another query is not in scope; an alias of a CTE names a CTE.
#[test]
fn cte_scope_and_cte_aliases() {
    // The second `d` is the derived table; the CTE `d` belongs to the scalar subquery only.
    let h = seed("SELECT (WITH d AS (SELECT 1 AS k) SELECT k FROM d), ┃d.k FROM (SELECT 2 AS k) d");
    assert_eq!(h.kind, HoverKind::DerivedTable);
    let h = seed("WITH d AS (SELECT 1 AS k) SELECT ┃d.k FROM d");
    assert_eq!(h.kind, HoverKind::Cte);
    // `FROM x a`: an alias of the CTE `x`.
    let h = seed("WITH x AS (SELECT 1 AS k) SELECT a.k FROM x ┃a");
    assert_eq!(h.kind, HoverKind::Alias);
    assert_eq!(row(&h, "hover.row.cte"), Some(&sql("x")));
    assert_eq!(row(&h, "hover.row.table"), None);
}

/// fr1 minors: the forms the call's argument count fits come first; comments break at every
/// line end and long lines are cut.
#[test]
fn fitting_overloads_first_and_comment_lines_clipped() {
    let overloads: Vec<String> = (0..7)
        .map(|i| {
            let args: Vec<String> = (0..i)
                .map(|k| format!(r#"{{ "name": "a{k}", "type": "int" }}"#))
                .collect();
            format!(
                r#"{{ "name": "f", "kind": "function", "args": [{}], "returns": "int" }}"#,
                args.join(", ")
            )
        })
        .collect();
    let long = "x".repeat(300);
    let catalog = format!(
        r#"{{ "dialect": "postgres", "encoding": "UTF8", "databases": ["postgres"],
          "search_path": ["public"],
          "schemas": [ {{ "name": "public",
            "relations": [ {{ "name": "t", "comment": "a\r\nb\rc d",
              "columns": [ {{ "name": "a", "type": "int" }} ] }},
              {{ "name": "u", "comment": "{long} y",
              "columns": [ {{ "name": "a", "type": "int" }} ] }} ] ,
            "functions": [ {} ] }} ] }}"#,
        overloads.join(", ")
    );
    let h = hover_in(
        Some(&catalog),
        pg(),
        ResolveMode::Playground,
        "SELECT ┃f(1, 2)",
    )
    .expect("a hover");
    assert_eq!(&*h.signatures[0], "f(a0 int, a1 int) RETURNS int");
    assert_eq!(h.signature_count, 7);
    let h = hover_in(
        Some(&catalog),
        pg(),
        ResolveMode::Playground,
        "SELECT ┃f(1, 2, 3, 4, 5, 6)",
    )
    .expect("a hover");
    assert_eq!(
        &*h.signatures[0],
        "f(a0 int, a1 int, a2 int, a3 int, a4 int, a5 int) RETURNS int"
    );
    let h = hover_in(
        Some(&catalog),
        pg(),
        ResolveMode::Playground,
        "SELECT a FROM ┃t",
    )
    .expect("a hover");
    assert_eq!(h.comment.as_deref(), Some("a\nb\nc"));
    let h = hover_in(
        Some(&catalog),
        pg(),
        ResolveMode::Playground,
        "SELECT a FROM ┃u",
    )
    .expect("a hover");
    let c = h.comment.expect("a comment");
    let first = c.split('\n').next().unwrap();
    assert_eq!(
        first.chars().count(),
        sql_ide::hover::MAX_COMMENT_LINE_CHARS + 1
    );
    assert!(first.ends_with('…'));
    assert!(c.ends_with("\ny"));
}

// ## m5-t35-fr2 ---------------------------------------------------------------------------------

/// Minors: a `FROM` subquery alias shadowing a CTE of the same query is the derived table; a
/// name libpg_query's rejected statement holds is not claimed missing.
#[test]
fn shadowing_aliases_and_misses_in_rejected_statements() {
    let h = seed("WITH d AS (SELECT 1 AS k) SELECT ┃d.k FROM (SELECT 2 AS k) d");
    assert_eq!(h.kind, HoverKind::DerivedTable);
    let h = seed("WITH d AS (SELECT 1 AS k) SELECT ┃d.k FROM d");
    assert_eq!(h.kind, HoverKind::Cte);

    use sql_ide::diagnostics::PgVerdict;
    let text = "SELECT no┃pe FROM customers";
    let (h, _) = hover_and_diags(text, None);
    assert_eq!(
        h.expect("a card").kind,
        HoverKind::Missing(NameKind::Column)
    );
    let (h, _) = hover_and_diags(text, Some(PgVerdict::Accepts));
    assert_eq!(
        h.expect("a card").kind,
        HoverKind::Missing(NameKind::Column)
    );
    let (h, here) = hover_and_diags(
        text,
        Some(PgVerdict::Rejects {
            message: Arc::from("syntax error"),
            at: None,
        }),
    );
    let h = h.expect("a card");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Column));
    assert!(here.iter().all(|d| !d.code.starts_with("resolve.missing")));
}

// ## m5-t39 (hover on DML target columns) ------------------------------------------------------
// The carry of `## m5-t35-fr1`: INSERT column lists and the targets of UPDATE `SET`, MySQL
// `INSERT … SET` / `ON DUPLICATE KEY UPDATE` and PostgreSQL `ON CONFLICT … DO UPDATE SET` had no
// card, because the resolver resolves them as target columns, not as name positions.

/// A MySQL 8.4 catalog with two tables `t (id, n)` and `u (id, n)`, for the MySQL-only forms.
const MYSQL_T: &str = r#"{ "dialect": "mysql", "lower_case_table_names": 0,
  "databases": ["hv"], "search_path": ["hv"],
  "schemas": [ { "name": "hv",
    "relations": [ { "name": "t", "columns": [ { "name": "id", "type": "int", "nullable": false },
                                               { "name": "n", "type": "int" } ] },
                   { "name": "u", "columns": [ { "name": "id", "type": "int" },
                                               { "name": "n", "type": "bigint" } ] } ] } ] }"#;

fn my(text: &str) -> HoverInfo {
    hover_in(Some(MYSQL_T), mysql(), ResolveMode::Playground, text).expect("a hover")
}

#[test]
fn insert_column_list_names_the_target_tables_column() {
    let text = "INSERT INTO customers (id, em┃ail) VALUES (1, 'a')";
    let h = seed(text);
    assert_eq!(h.kind, HoverKind::Column);
    assert_eq!(title_args(&h), ["email"]);
    assert_eq!(row(&h, "hover.row.type"), Some(&sql("text")));
    assert_eq!(row(&h, "hover.row.null"), Some(&sql("NOT NULL")));
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.customers")));
    assert_eq!(h.source_layer, Some(SourceLayer::Snapshot));
    // The range is the written name.
    let s = text.find("em┃ail").unwrap() as u32;
    assert_eq!(h.range.start(), TextSize::from(s));
    assert_eq!(h.range.end(), TextSize::from(s + 5));
    // The source query cannot see the target: its own names resolve as before.
    let h = seed("INSERT INTO orders (customer_id) SELECT i┃d FROM customers");
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.customers")));
    // A column the loaded table does not have is a certain miss.
    let h = seed("INSERT INTO customers (no┃pe) VALUES (1)");
    assert_eq!(h.kind, HoverKind::Missing(NameKind::Column));
    assert_eq!(title_args(&h), ["nope"]);
}

#[test]
fn update_set_target_is_the_target_tables_column_not_a_from_tables() {
    // `id` is a column of both `orders` (the target) and `customers` (FROM): the target wins.
    let h = seed("UPDATE orders SET i┃d = c.id FROM customers c WHERE c.id = orders.customer_id");
    assert_eq!(h.kind, HoverKind::Column);
    assert_eq!(title_args(&h), ["id"]);
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.orders")));
    assert!(row(&h, "hover.row.ambiguous").is_none(), "{h:?}");
    // The value side still reads the FROM table.
    let h = seed("UPDATE orders SET id = c.i┃d FROM customers c WHERE c.id = orders.customer_id");
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.customers")));
    // A column list target.
    let h = seed("UPDATE orders SET (status, no┃te) = ('a', 'b')");
    assert_eq!(title_args(&h), ["note"]);
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.orders")));
    // A certain miss.
    let h = seed("UPDATE customers SET no┃pe = 1");
    assert_eq!(h.kind, HoverKind::Missing(NameKind::Column));
}

#[test]
fn on_conflict_do_update_set_target_is_the_tables_column() {
    let h = seed(
        "INSERT INTO customers (id, email) VALUES (1, 'a') \
         ON CONFLICT (id) DO UPDATE SET ema┃il = excluded.email",
    );
    assert_eq!(h.kind, HoverKind::Column);
    assert_eq!(title_args(&h), ["email"]);
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("public.customers")));
}

#[test]
fn mysql_set_forms_name_the_target_tables_column() {
    // ON DUPLICATE KEY UPDATE.
    let h = my("INSERT INTO t (id, n) VALUES (1, 2) ON DUPLICATE KEY UPDATE ┃n = n + 1");
    assert_eq!(h.kind, HoverKind::Column);
    assert_eq!(title_args(&h), ["n"]);
    assert_eq!(row(&h, "hover.row.type"), Some(&sql("int")));
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("hv.t")));
    // INSERT … SET.
    let h = my("INSERT INTO t SET ┃n = 1");
    assert_eq!(title_args(&h), ["n"]);
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("hv.t")));
    // A multi-table UPDATE's qualified target: the table it names.
    // Every table of the comma list is in scope (the second one was a false certain miss, with
    // a `resolve.missing-column` error, before Task 39).
    let h = my("UPDATE t, u SET u.n = t.n WHERE t.id = u.i┃d");
    assert_eq!(h.kind, HoverKind::Column, "{h:?}");
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("hv.u")));
    assert!(h.problems.is_empty(), "{:?}", h.problems);
    let h = my("UPDATE t, u SET u.┃n = t.n WHERE t.id = u.id");
    assert_eq!(row(&h, "hover.row.type"), Some(&sql("bigint")), "{h:?}");
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("hv.u")));
    // The column list of an INSERT.
    let h = my("INSERT INTO t (i┃d) VALUES (1)");
    assert_eq!(row(&h, "hover.row.table"), Some(&sql("hv.t")));
}

#[test]
fn an_unknown_target_table_gives_no_object_card() {
    // No catalog: the target column is unknown, never an object.
    let h = hover_in(
        None,
        pg(),
        ResolveMode::Playground,
        "INSERT INTO customers (em┃ail) VALUES ('a')",
    )
    .expect("a hover");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Column));
    assert_eq!(title_args(&h), ["email"]);
    assert!(row(&h, "hover.row.table").is_none());
    let h = hover_in(
        None,
        pg(),
        ResolveMode::Playground,
        "UPDATE customers SET ema┃il = 'a'",
    )
    .expect("a hover");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Column));
    // An unloaded schema: unknown, not missing.
    let h = seed("UPDATE pg_catalog.pg_class SET relna┃me = 'x'");
    assert_eq!(h.kind, HoverKind::Unknown(NameKind::Column));
}
