//! M5 Task 32: rules 11-20 (`alg/13` SQL-LINT-02 rows 11-20): goldens per rule per dialect
//! (positives and negatives), the two new fix forms (`unused-cte.remove`, Unsafe;
//! `identifier-needs-quoting.quote`, Safe), the registry, and the EN/TR rule docs and Fluent
//! messages.

mod support;

use std::collections::BTreeSet;
use std::path::PathBuf;

use sql_catalog::{CatalogView, MemCatalog};
use sql_dialect::ClientFlavor;
use sql_dialect::DialectCtx;
use sql_lint::rules::{FIX_CODES, message_args, registry};
use sql_lint::{
    FixEnv, FixError, FixPick, FixSafety, LintConfig, RuleGroup, apply_fixes, apply_fixes_in,
    fix_loop, rule_ids, rule_meta,
};
use sql_safety::{ClassifyCtx, DestructiveKind, Expect, Profile, classify};
use sql_syntax::{Diag, Severity};
use support::{big, found, lint_text, mariadb, mysql, of_rule, pg, pg_at, seed, small, sqlite};

/// A dialect context maker.
type Dialect = fn() -> DialectCtx;

#[derive(Clone, Copy)]
enum Cat {
    Seed,
    Small,
    None,
    /// ## m5-t32-fr1: an empty PostgreSQL catalog whose server encoding is LATIN5.
    Latin5,
    /// ## m5-t32-fr1: SQLite `t(id, all, x)`, `u(id)`, `select(id)`.
    SqliteAll,
}

const LATIN5: &str = r#"{ "dialect": "postgres", "encoding": "LATIN5", "search_path": ["public"],
    "schemas": [ { "name": "public", "relations": [] } ] }"#;

const SQLITE_ALL: &str = r#"{ "dialect": "sqlite", "search_path": ["main"],
    "schemas": [ { "name": "main", "relations": [
      { "name": "t", "kind": "table", "columns": [
          { "name": "id", "type": "integer", "pk": true },
          { "name": "all", "type": "int" },
          { "name": "x", "type": "int" } ] },
      { "name": "u", "kind": "table", "columns": [
          { "name": "id", "type": "integer", "pk": true } ] },
      { "name": "select", "kind": "table", "columns": [
          { "name": "id", "type": "integer", "pk": true } ] } ] } ] }"#;

fn view_of(cat: Cat, d: &DialectCtx) -> Option<MemCatalog> {
    match cat {
        Cat::Seed => Some(seed()),
        Cat::Small => Some(small(d.id)),
        Cat::None => None,
        Cat::Latin5 => Some(support::catalog(LATIN5)),
        Cat::SqliteAll => Some(support::catalog(SQLITE_ALL)),
    }
}

/// The findings of rules in `group.` for `text`, as `(rule, covered text)`.
fn findings(
    d: DialectCtx,
    cat: Cat,
    cfg: LintConfig,
    text: &'static str,
    prefix: &'static str,
) -> Vec<(String, String)> {
    big(move || {
        let view = view_of(cat, &d);
        let v = view.as_ref().map(|c| c as &dyn CatalogView);
        found(text, &lint_text(&d, text, v, &cfg))
            .into_iter()
            .filter(|(rule, _)| rule.starts_with(prefix))
            .collect()
    })
}

/// One golden: the dialect, its catalog, the text and the findings of one rule.
struct Golden {
    d: fn() -> DialectCtx,
    cat: Cat,
    text: &'static str,
    want: &'static [&'static str],
}

const fn g(
    d: fn() -> DialectCtx,
    cat: Cat,
    text: &'static str,
    want: &'static [&'static str],
) -> Golden {
    Golden { d, cat, text, want }
}

/// Checks that `rule` reports exactly the covered texts `want` on each golden.
fn check(rule: &'static str, goldens: &[Golden], cfg: &LintConfig) {
    let mut failures = Vec::new();
    for case in goldens {
        let got: Vec<String> = findings((case.d)(), case.cat, cfg.clone(), case.text, rule)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        let mut want: Vec<String> = case.want.iter().map(|t| (*t).to_owned()).collect();
        want.sort();
        if got != want {
            failures.push(format!(
                "{rule} {:?} {:?}\n  want {want:?}\n  got  {got:?}",
                (case.d)().id,
                case.text
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn lint_with(d: DialectCtx, cat: Cat, text: &'static str) -> Vec<Diag> {
    big(move || {
        let view = view_of(cat, &d);
        lint_text(
            &d,
            text,
            view.as_ref().map(|c| c as &dyn CatalogView),
            &LintConfig::default(),
        )
    })
}

// ---------------------------------------------------------------------------------------------
// The registry.

/// SQL-LINT-02's table, rows 1-20, in order.
const TABLE: [&str; 20] = [
    "correctness.unknown-relation",
    "correctness.unknown-column",
    "correctness.ambiguous-column",
    "correctness.null-comparison",
    "correctness.insert-values-count",
    "correctness.null-into-not-null",
    "correctness.insert-into-generated",
    "correctness.missing-group-by",
    "correctness.derived-table-alias",
    "correctness.set-op-column-count",
    "correctness.alias-in-where",
    "correctness.identifier-too-long",
    "destructive.delete-without-where",
    "destructive.update-without-where",
    "destructive.always-true-where",
    "destructive.join-without-on",
    "suspicious.read-only-side-effect",
    "suspicious.unused-cte",
    "suspicious.implicit-cross-join",
    "style.identifier-needs-quoting",
];

#[test]
fn twenty_rules_exactly() {
    assert_eq!(registry().len(), 20);
    let ids: Vec<&str> = registry().iter().map(|r| r.meta().id).collect();
    assert_eq!(ids, TABLE);
}

#[test]
fn rules_11_to_20_have_the_table_s_metadata() {
    use sql_lint::AnalysisLevel as L;
    let rows: [(&str, RuleGroup, L, Severity, FixSafety); 10] = [
        (
            TABLE[10],
            RuleGroup::Correctness,
            L::Semantic,
            Severity::Error,
            FixSafety::None,
        ),
        (
            TABLE[11],
            RuleGroup::Correctness,
            L::Syntax,
            Severity::Warning,
            FixSafety::None,
        ),
        (
            TABLE[12],
            RuleGroup::Destructive,
            L::Syntax,
            Severity::Warning,
            FixSafety::None,
        ),
        (
            TABLE[13],
            RuleGroup::Destructive,
            L::Syntax,
            Severity::Warning,
            FixSafety::None,
        ),
        (
            TABLE[14],
            RuleGroup::Destructive,
            L::Syntax,
            Severity::Warning,
            FixSafety::None,
        ),
        (
            TABLE[15],
            RuleGroup::Destructive,
            L::Syntax,
            Severity::Warning,
            FixSafety::None,
        ),
        (
            TABLE[16],
            RuleGroup::Suspicious,
            L::Syntax,
            Severity::Error,
            FixSafety::None,
        ),
        (
            TABLE[17],
            RuleGroup::Suspicious,
            L::Semantic,
            Severity::Warning,
            FixSafety::Unsafe,
        ),
        // "Weak warning": `Info`, the weakest level `Severity` has.
        (
            TABLE[18],
            RuleGroup::Suspicious,
            L::Semantic,
            Severity::Info,
            FixSafety::None,
        ),
        (
            TABLE[19],
            RuleGroup::Style,
            L::Syntax,
            Severity::Warning,
            FixSafety::Safe,
        ),
    ];
    for (id, group, level, sev, fix) in rows {
        let m = rule_meta(id).unwrap_or_else(|| panic!("{id} registered"));
        assert_eq!(
            (m.group, m.level, m.default_severity, m.fix),
            (group, level, sev, fix),
            "{id}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// 11. correctness.alias-in-where

#[test]
fn rule_11_alias_in_where() {
    const R: &str = "correctness.alias-in-where";
    check(
        R,
        &[
            // The seed's `customers(id, email, full_name, city, …)`: `n` is no input column.
            g(
                pg,
                Cat::Seed,
                "SELECT full_name AS n FROM customers WHERE n = 'x'",
                &["n"],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT full_name AS \"N\" FROM customers WHERE \"N\" = 'x'",
                &["\"N\""],
            ),
            // Folding: `N` unquoted is `n`.
            g(
                pg,
                Cat::Seed,
                "SELECT full_name AS n FROM customers WHERE N = 'x'",
                &["N"],
            ),
            // An input column of the name wins: no error on the server.
            g(
                pg,
                Cat::Seed,
                "SELECT city AS email FROM customers WHERE email = 'x'",
                &[],
            ),
            // ORDER BY may use it; a subquery's WHERE is its own level.
            g(
                pg,
                Cat::Seed,
                "SELECT full_name AS n FROM customers ORDER BY n",
                &[],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT full_name AS n FROM customers WHERE id IN (SELECT id FROM customers WHERE n = 1)",
                &[],
            ),
            // No catalog: the input's columns are unknown, so the rule is silent.
            g(
                pg,
                Cat::None,
                "SELECT full_name AS n FROM customers WHERE n = 'x'",
                &[],
            ),
            // A derived table's columns are known without a catalog.
            g(
                pg,
                Cat::None,
                "SELECT a AS b FROM (SELECT 1 AS a) s WHERE b = 1",
                &["b"],
            ),
            g(
                mysql,
                Cat::Small,
                "SELECT a AS x FROM t WHERE x = 1",
                &["x"],
            ),
            g(
                mariadb,
                Cat::Small,
                "SELECT a AS x FROM t WHERE x = 1",
                &["x"],
            ),
            g(mysql, Cat::Small, "SELECT a AS x FROM t WHERE a = 1", &[]),
            // SQLite reads select aliases in WHERE.
            g(sqlite, Cat::Small, "SELECT a AS x FROM t WHERE x = 1", &[]),
        ],
        &LintConfig::default(),
    );
}

// ---------------------------------------------------------------------------------------------
// 12. correctness.identifier-too-long

#[test]
fn rule_12_identifier_too_long() {
    const R: &str = "correctness.identifier-too-long";
    // 64 and 63 ASCII bytes; 32 two-byte letters (64 bytes).
    const L64: &str =
        "SELECT 1 AS a234567890123456789012345678901234567890123456789012345678901234";
    const L63: &str = "SELECT 1 AS a23456789012345678901234567890123456789012345678901234567890123";
    check(
        R,
        &[
            g(
                pg,
                Cat::None,
                L64,
                &["a234567890123456789012345678901234567890123456789012345678901234"],
            ),
            g(pg, Cat::None, L63, &[]),
            // ## m5-t32-fr1: bytes in the server encoding. UTF-8 (the seed): two per `ş`.
            g(
                pg,
                Cat::Seed,
                "SELECT * FROM \"şşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşş\"",
                &["\"şşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşş\""],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT * FROM \"şşşşşşşşşşşşşşşşşşşşşşşşşşşşşşş\"",
                &[],
            ),
            // An unknown encoding: a non-ASCII name's length is not known.
            g(
                pg,
                Cat::None,
                "SELECT * FROM \"şşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşş\"",
                &[],
            ),
            // LATIN5: one byte per character, so 32 `ş` are short; 64 are long (quoted), and
            // an unquoted one folds by the server's locale (silent).
            g(
                pg,
                Cat::Latin5,
                "SELECT * FROM \"şşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşş\"",
                &[],
            ),
            g(
                pg,
                Cat::Latin5,
                "SELECT * FROM \"şşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşş\"",
                &["\"şşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşş\""],
            ),
            g(
                pg,
                Cat::Latin5,
                "SELECT * FROM şşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşşş",
                &[],
            ),
            // The quotes are not part of the name; doubled quotes count once.
            g(
                pg,
                Cat::None,
                "SELECT 1 AS \"a2345678901234567890123456789012345678901234567890123456789\"\"23\"",
                &[],
            ),
            // PostgreSQL only.
            g(mysql, Cat::None, L64, &[]),
            g(sqlite, Cat::None, L64, &[]),
        ],
        &LintConfig::default(),
    );
    // The message names the shortened form PostgreSQL uses.
    let diags = lint_with(pg(), Cat::None, L64);
    let d = of_rule(&diags, R);
    assert_eq!(d.len(), 1);
    assert_eq!(
        d[0].args[1],
        sql_syntax::DiagArg::Sql(
            "a23456789012345678901234567890123456789012345678901234567890123".into()
        )
    );
}

// ---------------------------------------------------------------------------------------------
// 18. suspicious.unused-cte

#[test]
fn rule_18_unused_cte() {
    const R: &str = "suspicious.unused-cte";
    let mut cases = Vec::new();
    for d in [pg as fn() -> DialectCtx, mysql, mariadb, sqlite] {
        cases.extend([
            // INSP-08.
            g(d, Cat::None, "WITH x AS (SELECT 1) SELECT 2", &["x"]),
            g(d, Cat::None, "WITH x AS (SELECT 1) SELECT * FROM x", &[]),
            g(
                d,
                Cat::None,
                "WITH x AS (SELECT 1), y AS (SELECT * FROM x) SELECT * FROM y",
                &[],
            ),
            g(
                d,
                Cat::None,
                "WITH x AS (SELECT 1), y AS (SELECT 2) SELECT * FROM x",
                &["y"],
            ),
            // A case-different reference may be the CTE (MySQL's rules can make it so).
            g(d, Cat::None, "WITH x AS (SELECT 1) SELECT * FROM X", &[]),
            // Any other spelling of the name may be a use (a qualifier, a nested query).
            g(
                d,
                Cat::None,
                "WITH x AS (SELECT 1 AS a) SELECT (SELECT x.a FROM x) AS b",
                &[],
            ),
        ]);
    }
    cases.extend([
        // A recursive CTE that only reads itself is unused.
        g(
            pg,
            Cat::None,
            "WITH RECURSIVE r AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM r WHERE n < 3) SELECT 1",
            &["r"],
        ),
        // A data-modifying CTE runs anyway: never "unused".
        g(
            pg,
            Cat::Seed,
            "WITH d AS (DELETE FROM customers RETURNING id) SELECT 1",
            &[],
        ),
        // An inner CTE of the same name shadows the outer one.
        g(
            pg,
            Cat::None,
            "WITH x AS (SELECT 1) SELECT * FROM (WITH x AS (SELECT 2) SELECT * FROM x) s",
            &["x"],
        ),
    ]);
    check(R, &cases, &LintConfig::default());
}

#[test]
fn unused_cte_fix_is_unsafe_and_never_auto_applied() {
    let cases: [(&str, &str); 4] = [
        ("WITH x AS (SELECT 1) SELECT 2", "SELECT 2"),
        (
            "WITH x AS (SELECT 1), y AS (SELECT 2) SELECT * FROM y",
            "WITH y AS (SELECT 2) SELECT * FROM y",
        ),
        (
            "WITH y AS (SELECT 2), x AS (SELECT 1) SELECT * FROM y",
            "WITH y AS (SELECT 2) SELECT * FROM y",
        ),
        (
            "SELECT * FROM (WITH RECURSIVE x AS (SELECT 1)\n  SELECT 3) s",
            "SELECT * FROM (SELECT 3) s",
        ),
    ];
    for (text, want) in cases {
        let (diags, all, one, looped) = big(move || {
            let d = pg();
            let diags = lint_text(&d, text, None, &LintConfig::default());
            let all = apply_fixes(text, &diags, FixPick::All, &d);
            let i = diags
                .iter()
                .position(|x| &*x.code == "lint.suspicious.unused-cte")
                .expect("an unused CTE");
            let one = apply_fixes(text, &diags, FixPick::One(i), &d);
            let looped = fix_loop(text, &d, 10, |t| {
                lint_text(&d, t, None, &LintConfig::default())
            });
            (diags, all, one, looped)
        });
        let unused = of_rule(&diags, "suspicious.unused-cte");
        assert_eq!(unused.len(), 1, "{text}");
        assert_eq!(&*unused[0].fixes[0].code, "unused-cte.remove");
        // "All" and the loop take Safe fixes only.
        assert_eq!(all, Err(FixError::NoFix), "{text}");
        assert_eq!(looped.text, text);
        assert_eq!(looped.applied, 0);
        // The user's pick removes it, verified.
        assert_eq!(one.as_deref(), Ok(want), "{text}");
    }
}

#[test]
fn unused_cte_fix_is_proven_again_and_keeps_comments() {
    // Remove a CTE that the text now uses: refused (the stale diagnostic's span is still a CTE).
    let fixed = big(|| {
        let d = pg();
        let before = "WITH x AS (SELECT 1) SELECT 2";
        let diags = lint_text(&d, before, None, &LintConfig::default());
        let after = "WITH x AS (SELECT 1) SELECT * FROM x";
        apply_fixes(after, &diags, FixPick::One(0), &d)
    });
    assert_eq!(fixed, Err(FixError::Unproven));
    // A comment inside the CTE: reported, but no fix is offered (the fix never drops one).
    let diags = lint_with(pg(), Cat::None, "WITH x AS (SELECT /* keep */ 1) SELECT 2");
    let unused = of_rule(&diags, "suspicious.unused-cte");
    assert_eq!(unused.len(), 1);
    assert!(unused[0].fixes.is_empty());
    // Against a catalog, a reference the resolver places elsewhere is no use; the fix proves
    // the same with the catalog it is given.
    let (diags, fixed) = big(|| {
        let d = pg();
        let cat = seed();
        let text = "SELECT * FROM customers WHERE id IN (WITH customers2 AS (SELECT 1) SELECT 1)";
        let diags = lint_text(&d, text, Some(&cat), &LintConfig::default());
        let env = FixEnv {
            catalog: Some(&cat),
            ..FixEnv::default()
        };
        let fixed = apply_fixes_in(text, &diags, FixPick::One(0), &d, &env);
        (diags, fixed)
    });
    assert_eq!(of_rule(&diags, "suspicious.unused-cte").len(), 1);
    assert_eq!(
        fixed.as_deref(),
        Ok("SELECT * FROM customers WHERE id IN (SELECT 1)")
    );
}

// ---------------------------------------------------------------------------------------------
// 19. suspicious.implicit-cross-join

#[test]
fn rule_19_implicit_cross_join() {
    const R: &str = "suspicious.implicit-cross-join";
    let mut cases = Vec::new();
    for d in [pg as fn() -> DialectCtx, mysql, mariadb, sqlite] {
        cases.extend([
            g(d, Cat::None, "SELECT * FROM a, b", &["b"]),
            g(d, Cat::None, "SELECT * FROM a, b WHERE a.id = b.id", &[]),
            g(
                d,
                Cat::None,
                "SELECT * FROM a x, b y WHERE x.id = y.id",
                &[],
            ),
            g(d, Cat::None, "SELECT * FROM a, b WHERE a.id = 1", &["b"]),
            g(
                d,
                Cat::None,
                "SELECT * FROM a, b, c WHERE a.id = b.id",
                &["c"],
            ),
            g(
                d,
                Cat::None,
                "SELECT * FROM a, b, c WHERE a.id = b.id AND (c.k = b.k)",
                &[],
            ),
            // An explicit join is not implicit.
            g(d, Cat::None, "SELECT * FROM a CROSS JOIN b", &[]),
            g(
                d,
                Cat::None,
                "SELECT * FROM a JOIN b ON a.id = b.id, c WHERE c.id = a.id",
                &[],
            ),
            // An unqualified column nobody can place may connect them.
            g(d, Cat::None, "SELECT * FROM a, b WHERE x = y", &[]),
            // One OR operand linking them is enough to stay silent.
            g(
                d,
                Cat::None,
                "SELECT * FROM a, b WHERE a.id = b.id OR a.id = 1",
                &[],
            ),
        ]);
    }
    cases.extend([
        // LATERAL and table functions may read the other items.
        g(
            pg,
            Cat::None,
            "SELECT * FROM a, LATERAL (SELECT * FROM b WHERE b.id = a.id) s",
            &[],
        ),
        g(
            pg,
            Cat::None,
            "SELECT * FROM a, generate_series(1, 3) g",
            &[],
        ),
        // Unqualified columns placed by the catalog.
        g(
            pg,
            Cat::Seed,
            "SELECT * FROM customers, orders WHERE customer_id = 1",
            &["orders"],
        ),
        g(
            pg,
            Cat::Seed,
            "SELECT * FROM customers c, orders WHERE customer_id = c.id",
            &[],
        ),
    ]);
    check(R, &cases, &LintConfig::default());
    // A weak warning: Info.
    let diags = lint_with(pg(), Cat::None, "SELECT * FROM a, b");
    assert_eq!(
        of_rule(&diags, R)
            .iter()
            .map(|d| d.severity)
            .collect::<Vec<_>>(),
        [Severity::Info]
    );
}

/// ## m5-t32-fr1 (I1): a non-ASCII name may fold alike on a server (MySQL with an unknown
/// `lower_case_table_names`, PostgreSQL on a single-byte or unknown encoding), so an ASCII-only
/// loose mismatch is not "certainly another name".
#[test]
fn non_ascii_names_that_may_fold_alike_count_as_the_same() {
    check(
        "suspicious.unused-cte",
        &[
            g(
                mysql,
                Cat::None,
                "WITH ÇTE AS (SELECT 1) SELECT * FROM çte",
                &[],
            ),
            g(
                mysql,
                Cat::None,
                "WITH İl AS (SELECT 1) SELECT * FROM il",
                &[],
            ),
            g(
                mariadb,
                Cat::None,
                "WITH İl AS (SELECT 1) SELECT * FROM il",
                &[],
            ),
            g(
                pg,
                Cat::None,
                "WITH ÇTE AS (SELECT 1) SELECT * FROM çte",
                &[],
            ),
            // Still certain where no fold can make them equal.
            g(
                mysql,
                Cat::None,
                "WITH ÇTE AS (SELECT 1) SELECT * FROM xyz",
                &["ÇTE"],
            ),
            g(
                mysql,
                Cat::None,
                "WITH ÇTE AS (SELECT 1) SELECT 2",
                &["ÇTE"],
            ),
        ],
        &LintConfig::default(),
    );
    check(
        "suspicious.implicit-cross-join",
        &[
            g(
                pg,
                Cat::None,
                "SELECT * FROM Şehir, b WHERE şehir.id = b.id",
                &[],
            ),
            g(
                mysql,
                Cat::None,
                "SELECT * FROM Şehir, b WHERE şehir.id = b.id",
                &[],
            ),
            g(
                pg,
                Cat::None,
                "SELECT * FROM Şehir, b WHERE xyzab.id = b.id",
                &["b"],
            ),
        ],
        &LintConfig::default(),
    );
}

/// ## m5-t32-fr1: items of a correlated subquery tied to the same outer value are joined
/// through it; tied to different outer values, or to none, they are not.
#[test]
fn rule_19_correlated_items_tied_to_one_outer_value() {
    check(
        "suspicious.implicit-cross-join",
        &[
            g(
                pg,
                Cat::None,
                "SELECT * FROM o WHERE EXISTS (SELECT 1 FROM a, b WHERE a.x = o.id AND b.y = o.id)",
                &[],
            ),
            g(
                pg,
                Cat::None,
                "SELECT * FROM o WHERE EXISTS (SELECT 1 FROM a, b WHERE a.x = o.id AND b.y = o.k)",
                &["b"],
            ),
            g(
                pg,
                Cat::None,
                "SELECT * FROM o WHERE EXISTS (SELECT 1 FROM a, b WHERE a.x = o.id)",
                &["b"],
            ),
        ],
        &LintConfig::default(),
    );
}

/// ## m5-t32-fr1: MySQL/MariaDB read `_rowid` as the integer primary key.
#[test]
fn rule_11_is_silent_on_rowid() {
    check(
        "correctness.alias-in-where",
        &[
            g(
                mysql,
                Cat::Small,
                "SELECT a AS _rowid FROM t WHERE _rowid = 1",
                &[],
            ),
            g(
                mariadb,
                Cat::Small,
                "SELECT a AS _ROWID FROM t WHERE _ROWID = 1",
                &[],
            ),
            g(
                pg,
                Cat::Seed,
                "SELECT email AS _rowid FROM customers WHERE _rowid = 1",
                &["_rowid"],
            ),
        ],
        &LintConfig::default(),
    );
}

// ---------------------------------------------------------------------------------------------
// 20. style.identifier-needs-quoting

#[test]
fn select_quoted_table_needs_quoting() {
    // INSP-14: the second `select` is the unquoted reference.
    let text = "CREATE TABLE \"select\"(id int); SELECT * FROM select;";
    let (diags, fixed) = big(move || {
        let d = pg();
        let diags = lint_text(&d, text, None, &LintConfig::default());
        let fixed = apply_fixes(text, &diags, FixPick::All, &d);
        (diags, fixed)
    });
    let hits: Vec<(String, String)> = found(text, &diags);
    assert_eq!(
        hits,
        [(
            "style.identifier-needs-quoting".to_owned(),
            "select".to_owned()
        )]
    );
    let at = text.rfind("select").expect("the reference");
    assert_eq!(usize::from(diags[0].range.start()), at);
    assert_eq!(diags[0].severity, Severity::Warning);
    // The Safe fix quotes it, verified.
    assert_eq!(
        fixed.as_deref(),
        Ok("CREATE TABLE \"select\"(id int); SELECT * FROM \"select\";")
    );
}

#[test]
fn rule_20_identifier_needs_quoting() {
    const R: &str = "style.identifier-needs-quoting";
    check(
        R,
        &[
            g(pg, Cat::None, "SELECT * FROM select", &["select"]),
            g(pg, Cat::None, "SELECT * FROM \"select\"", &[]),
            g(pg, Cat::None, "SELECT * FROM customers", &[]),
            g(pg, Cat::None, "INSERT INTO table VALUES (1)", &["table"]),
            g(mysql, Cat::None, "SELECT * FROM select", &["select"]),
            g(mysql, Cat::None, "SELECT * FROM `select`", &[]),
            g(mariadb, Cat::None, "SELECT * FROM select", &["select"]),
            g(sqlite, Cat::None, "SELECT * FROM select", &["select"]),
            g(sqlite, Cat::None, "SELECT * FROM \"select\"", &[]),
            // A reserved word the grammar reads as something else is not a name.
            g(pg, Cat::None, "SELECT * FROM t ORDER BY 1", &[]),
        ],
        &LintConfig::default(),
    );
}

/// ## m5-t32-fr1 (R-M5-86): SQLite reads a `"…"` naming no column as a string, so
/// `WHERE "all" <> 1` would keep (and delete) every row. The quote fix is offered and applied
/// only when the catalog proves the quoted name resolves.
#[test]
fn sqlite_quote_fix_needs_the_catalog() {
    const R: &str = "style.identifier-needs-quoting";
    let run = |cat: Cat, text: &'static str| {
        big(move || {
            let d = sqlite();
            let view = view_of(cat, &d);
            let v = view.as_ref().map(|c| c as &dyn CatalogView);
            let diags = lint_text(&d, text, v, &LintConfig::default());
            let env = FixEnv {
                catalog: v,
                ..FixEnv::default()
            };
            let picked = diags
                .iter()
                .position(|x| &*x.code == "lint.style.identifier-needs-quoting");
            let fixes: Vec<usize> = diags
                .iter()
                .filter(|x| &*x.code == "lint.style.identifier-needs-quoting")
                .map(|x| x.fixes.len())
                .collect();
            let all = apply_fixes_in(text, &diags, FixPick::All, &d, &env);
            // The same diagnostics applied without the catalog: never proven.
            let bare = picked.map(|i| apply_fixes(text, &diags, FixPick::One(i), &d));
            (fixes, all, bare)
        })
    };
    let del = "DELETE FROM t WHERE all <> 1";
    // No catalog: reported, no fix.
    let (fixes, all, _) = run(Cat::None, del);
    assert_eq!(fixes, [0], "{R}");
    assert_eq!(all, Err(FixError::NoFix));
    // A catalog without the column: reported, no fix.
    let (fixes, _, _) = run(Cat::SqliteAll, "DELETE FROM u WHERE all <> 1");
    assert_eq!(fixes, [0]);
    // A catalog with the column `all`: fixed, and only with that catalog.
    let (fixes, all, bare) = run(Cat::SqliteAll, del);
    assert_eq!(fixes, [1]);
    assert_eq!(all.as_deref(), Ok("DELETE FROM t WHERE \"all\" <> 1"));
    assert_eq!(bare, Some(Err(FixError::Unproven)));
    // A table name in FROM: proven by the catalog too.
    let (fixes, all, _) = run(Cat::SqliteAll, "SELECT * FROM select");
    assert_eq!(fixes, [1]);
    assert_eq!(all.as_deref(), Ok("SELECT * FROM \"select\""));
    let (fixes, _, _) = run(Cat::SqliteAll, "SELECT * FROM table");
    assert_eq!(fixes, [0]);
}

#[test]
fn quote_fix_spells_the_server_s_name() {
    // SQLite needs the catalog (R-M5-86): `sqlite_quote_fix_needs_the_catalog`.
    let cases: [(Dialect, &str, &str); 4] = [
        // PostgreSQL folds the bare word first.
        (pg, "SELECT * FROM SELECT", "SELECT * FROM \"select\""),
        (pg, "SELECT * FROM select", "SELECT * FROM \"select\""),
        (mysql, "SELECT * FROM Select", "SELECT * FROM `Select`"),
        (mariadb, "SELECT * FROM select", "SELECT * FROM `select`"),
    ];
    for (d, text, want) in cases {
        let fixed = big(move || {
            let d = d();
            fix_loop(text, &d, 10, |t| {
                lint_text(&d, t, None, &LintConfig::default())
            })
        });
        assert_eq!(fixed.text, want, "{text} {:?}", fixed.refused);
        assert_eq!(fixed.applied, 1, "{text}");
    }
}

#[test]
fn a_forged_quote_fix_is_refused() {
    // The edit quotes a word the parser does not report, or spells another name.
    let refused = big(|| {
        let d = pg();
        let text = "SELECT * FROM select";
        let mut diags = lint_text(&d, text, None, &LintConfig::default());
        diags[0].fixes[0].edits[0].insert = "\"SELECT\"".into();
        let wrong_name = apply_fixes(text, &diags, FixPick::One(0), &d);
        let text2 = "SELECT * FROM t";
        let mut forged = diags.clone();
        forged[0].fixes[0].edits[0] = sql_text::TextEdit {
            delete: sql_text::TextRange::new(14.into(), 15.into()),
            insert: "\"t\"".into(),
        };
        let not_reported = apply_fixes(text2, &forged, FixPick::One(0), &d);
        (wrong_name, not_reported)
    });
    assert_eq!(refused.0, Err(FixError::NotAllowed));
    assert_eq!(refused.1, Err(FixError::NotAllowed));
}

// ---------------------------------------------------------------------------------------------
// 13-16. destructive.* (R-M5-84: the classifier's SAFE-07 reasons)

/// The lint rule SAFE-07's reason `kind` maps to, for a statement whose DML is `delete`.
fn rule_of_reason(kind: DestructiveKind, delete: bool) -> Option<&'static str> {
    match kind {
        DestructiveKind::NoWhere if delete => Some("destructive.delete-without-where"),
        DestructiveKind::NoWhere => Some("destructive.update-without-where"),
        DestructiveKind::AlwaysTrue => Some("destructive.always-true-where"),
        DestructiveKind::JoinWithoutOn => Some("destructive.join-without-on"),
        _ => None,
    }
}

/// UNSAFE-01..10 (`alg/13` SAFE-07) and more, per dialect.
const DESTRUCTIVE: [(Dialect, &str); 22] = [
    (pg, "DELETE FROM audit_log"),
    (pg, "UPDATE customers SET city='x' WHERE 1=1"),
    (pg, "UPDATE customers SET city='x' WHERE true"),
    (pg, "WITH x AS (SELECT 1) DELETE FROM audit_log"),
    (pg, "DELETE FROM audit_log WHERE NULL IS NULL"),
    (pg, "UPDATE customers SET city = NULL WHERE id = 1"),
    (pg, "TRUNCATE audit_log"),
    (
        pg,
        "CREATE FUNCTION f() RETURNS void AS $$ DELETE FROM t $$ LANGUAGE sql",
    ),
    (pg, "WITH d AS (DELETE FROM audit_log) SELECT 1"),
    (pg, "DELETE FROM t USING u"),
    (pg, "UPDATE t SET a = 1 FROM u WHERE u.x = 1"),
    (pg, "UPDATE t SET a = 1 FROM u WHERE u.x = t.x"),
    (pg, "DELETE FROM audit_log WHERE actor = 'x' OR 1 = 1"),
    (mysql, "DELETE o FROM orders o JOIN customers c"),
    (mysql, "DELETE FROM audit_log"),
    (
        mysql,
        "DELETE o FROM orders o JOIN customers c ON c.id = o.customer_id WHERE c.id = 1",
    ),
    (mysql, "UPDATE customers SET city='x' WHERE 1=1"),
    (mariadb, "UPDATE customers SET city='x'"),
    (mariadb, "DELETE FROM audit_log WHERE id = 3"),
    (sqlite, "DELETE FROM audit_log"),
    (sqlite, "UPDATE t SET a = 1 FROM u"),
    (sqlite, "UPDATE t SET a = 1 WHERE b = 2"),
];

#[test]
fn delete_without_where_matches_safe07_code() {
    // INSP-04 and the SQL-LINT-01 test case.
    let diags = lint_with(pg(), Cat::None, "DELETE FROM audit_log;");
    assert_eq!(
        found("DELETE FROM audit_log;", &diags),
        [(
            "destructive.delete-without-where".to_owned(),
            "DELETE FROM audit_log".to_owned()
        )]
    );
    assert_eq!(diags[0].severity, Severity::Warning);
    assert_eq!(
        diags[0].args.as_slice(),
        [sql_syntax::DiagArg::Sql("audit_log".into())]
    );
    // On every statement, the `destructive.*` findings are exactly the classifier's SAFE-07
    // reasons, mapped by code: never weaker, never more.
    let mut failures = Vec::new();
    for (d, text) in DESTRUCTIVE {
        let (want, got) = big(move || {
            let d = d();
            let report = classify(
                text,
                &ClassifyCtx::new(d, ClientFlavor::None, Expect::SingleStatement),
            );
            let mut want: Vec<String> = report
                .items
                .iter()
                .flat_map(|it| {
                    it.destructive.iter().filter_map(|r| {
                        // The DML the reason's target belongs to.
                        let before = text[..usize::from(r.range.start())].to_ascii_uppercase();
                        let delete = before.rfind("DELETE").unwrap_or(0)
                            >= before.rfind("UPDATE").unwrap_or(0)
                            && before.contains("DELETE");
                        rule_of_reason(r.kind, delete).map(str::to_owned)
                    })
                })
                .collect();
            want.sort();
            let mut got: Vec<String> = lint_text(&d, text, None, &LintConfig::default())
                .iter()
                .filter_map(|x| x.code.strip_prefix("lint."))
                .filter(|c| c.starts_with("destructive."))
                .map(str::to_owned)
                .collect();
            got.sort();
            (want, got)
        });
        if want != got {
            failures.push(format!("{text}\n  safe07 {want:?}\n  lint   {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// ## m5-t32-fr1: rules 13-16 are silent where our tree reads no statement (the ADR lists the
/// forms; the gate still classifies and confirms them at Run): MySQL executable comments, and
/// a statement with parse errors.
#[test]
fn destructive_rules_are_silent_where_no_statement_is_read() {
    for (d, text) in [
        (mysql as Dialect, "/*! DELETE FROM t */"),
        (mysql, "/*!80000 DELETE FROM t */"),
        (pg, "DELETE FROM t WHERE"),
    ] {
        let got: Vec<String> = found(text, &lint_with(d(), Cat::None, text))
            .into_iter()
            .map(|(r, _)| r)
            .filter(|r| r.starts_with("destructive."))
            .collect();
        assert!(got.is_empty(), "{text}: {got:?}");
    }
}

#[test]
fn delete_without_where_is_silenced_by_its_suppression() {
    // SQL-LINT-01's test cases: suppressed; and unused when nothing is reported.
    let silenced = "-- hacivat-ignore destructive.delete-without-where\nDELETE FROM t;";
    assert_eq!(
        found(silenced, &lint_with(pg(), Cat::None, silenced)),
        Vec::<(String, String)>::new()
    );
    let unused = "-- hacivat-ignore destructive.delete-without-where\nDELETE FROM t WHERE a = 1;";
    let got: Vec<String> = found(unused, &lint_with(pg(), Cat::None, unused))
        .into_iter()
        .map(|(r, _)| r)
        .collect();
    assert_eq!(got, ["meta.unused-suppression"]);
}

#[test]
fn rules_13_to_16_destructive() {
    // Positives and negatives per dialect; the range is the UPDATE or DELETE.
    check(
        "destructive.delete-without-where",
        &[
            g(
                pg,
                Cat::None,
                "DELETE FROM audit_log",
                &["DELETE FROM audit_log"],
            ),
            g(
                pg,
                Cat::None,
                "DELETE FROM audit_log WHERE actor = 'x'",
                &[],
            ),
            // UNSAFE-05: a CTE-wrapped DELETE.
            g(
                pg,
                Cat::None,
                "WITH x AS (SELECT 1) DELETE FROM audit_log",
                &["WITH x AS (SELECT 1) DELETE FROM audit_log"],
            ),
            // UNSAFE-10: inside a routine body nothing runs now.
            g(
                pg,
                Cat::None,
                "CREATE FUNCTION f() RETURNS void AS $$ DELETE FROM t $$ LANGUAGE sql",
                &[],
            ),
            g(
                mysql,
                Cat::None,
                "DELETE FROM audit_log",
                &["DELETE FROM audit_log"],
            ),
            g(
                mariadb,
                Cat::None,
                "DELETE FROM audit_log",
                &["DELETE FROM audit_log"],
            ),
            g(
                sqlite,
                Cat::None,
                "DELETE FROM audit_log",
                &["DELETE FROM audit_log"],
            ),
            g(
                sqlite,
                Cat::None,
                "DELETE FROM audit_log WHERE rowid = 1",
                &[],
            ),
        ],
        &LintConfig::default(),
    );
    check(
        "destructive.update-without-where",
        &[
            g(pg, Cat::None, "UPDATE t SET a = 1", &["UPDATE t SET a = 1"]),
            // UNSAFE-09.
            g(
                pg,
                Cat::None,
                "UPDATE customers SET city = NULL WHERE id = 1",
                &[],
            ),
            g(
                mysql,
                Cat::None,
                "UPDATE t SET a = 1",
                &["UPDATE t SET a = 1"],
            ),
            g(
                mariadb,
                Cat::None,
                "UPDATE t SET a = 1",
                &["UPDATE t SET a = 1"],
            ),
            g(
                sqlite,
                Cat::None,
                "UPDATE t SET a = 1",
                &["UPDATE t SET a = 1"],
            ),
            g(sqlite, Cat::None, "UPDATE t SET a = 1 WHERE b = 2", &[]),
        ],
        &LintConfig::default(),
    );
    check(
        "destructive.always-true-where",
        &[
            // UNSAFE-02, -03, -06.
            g(
                pg,
                Cat::None,
                "UPDATE customers SET city='x' WHERE 1=1",
                &["UPDATE customers SET city='x' WHERE 1=1"],
            ),
            g(
                pg,
                Cat::None,
                "UPDATE customers SET city='x' WHERE true",
                &["UPDATE customers SET city='x' WHERE true"],
            ),
            g(
                pg,
                Cat::None,
                "DELETE FROM audit_log WHERE NULL IS NULL",
                &["DELETE FROM audit_log WHERE NULL IS NULL"],
            ),
            g(
                pg,
                Cat::None,
                "UPDATE customers SET city='x' WHERE id = 1",
                &[],
            ),
            g(
                mysql,
                Cat::None,
                "UPDATE customers SET city='x' WHERE 1=1",
                &["UPDATE customers SET city='x' WHERE 1=1"],
            ),
            g(
                sqlite,
                Cat::None,
                "DELETE FROM audit_log WHERE 1",
                &["DELETE FROM audit_log WHERE 1"],
            ),
        ],
        &LintConfig::default(),
    );
    check(
        "destructive.join-without-on",
        &[
            // UNSAFE-04.
            g(
                mysql,
                Cat::None,
                "DELETE o FROM orders o JOIN customers c",
                &["DELETE o FROM orders o JOIN customers c"],
            ),
            g(
                mysql,
                Cat::None,
                "DELETE o FROM orders o JOIN customers c ON c.id = o.customer_id WHERE c.id = 1",
                &[],
            ),
            g(
                pg,
                Cat::None,
                "UPDATE t SET a = 1 FROM u WHERE u.x = 1",
                &["UPDATE t SET a = 1 FROM u WHERE u.x = 1"],
            ),
            g(
                pg,
                Cat::None,
                "UPDATE t SET a = 1 FROM u WHERE u.x = t.x",
                &[],
            ),
        ],
        &LintConfig::default(),
    );
    // A data-modifying CTE's DELETE is reported at that DELETE.
    let text = "WITH d AS (DELETE FROM audit_log) SELECT 1";
    assert_eq!(
        found(text, &lint_with(pg(), Cat::None, text))
            .into_iter()
            .filter(|(r, _)| r.starts_with("destructive."))
            .collect::<Vec<_>>(),
        [(
            "destructive.delete-without-where".to_owned(),
            "DELETE FROM audit_log".to_owned()
        )]
    );
}

// ---------------------------------------------------------------------------------------------
// 17. suspicious.read-only-side-effect (R-M5-84: the classifier's class and the policy)

fn read_only(profile: Option<Profile>) -> LintConfig {
    LintConfig {
        connection_profile: profile,
        ..LintConfig::default()
    }
}

#[test]
fn read_only_side_effect_uses_the_classifier() {
    const R: &str = "suspicious.read-only-side-effect";
    let ro = read_only(Some(Profile::ReadOnly));
    // INSP-26.
    check(
        R,
        &[
            g(
                pg,
                Cat::Seed,
                "UPDATE customers SET city='x' WHERE id=1",
                &["UPDATE customers SET city='x' WHERE id=1"],
            ),
            // The parser calls it a SELECT; the classifier knows `nextval` writes.
            g(
                pg,
                Cat::None,
                "SELECT nextval('s')",
                &["SELECT nextval('s')"],
            ),
            g(pg, Cat::None, "SELECT * FROM customers", &[]),
            // The harmless SET the read-only profile allows (the policy, not the class).
            g(pg, Cat::None, "SET search_path = public", &[]),
            g(
                pg,
                Cat::None,
                "CREATE TABLE t(a int)",
                &["CREATE TABLE t(a int)"],
            ),
            g(
                mysql,
                Cat::None,
                "DELETE FROM t WHERE a = 1",
                &["DELETE FROM t WHERE a = 1"],
            ),
            g(mysql, Cat::None, "SELECT 1", &[]),
            g(
                mariadb,
                Cat::None,
                "INSERT INTO t VALUES (1)",
                &["INSERT INTO t VALUES (1)"],
            ),
            g(
                sqlite,
                Cat::None,
                "INSERT INTO t VALUES (1)",
                &["INSERT INTO t VALUES (1)"],
            ),
            g(sqlite, Cat::None, "SELECT 1", &[]),
        ],
        &ro,
    );
    // Not read-only, or not known: silent.
    for cfg in [
        read_only(None),
        read_only(Some(Profile::ReadWriteDml)),
        read_only(Some(Profile::Admin)),
    ] {
        check(
            R,
            &[g(
                pg,
                Cat::None,
                "UPDATE customers SET city='x' WHERE id=1",
                &[],
            )],
            &cfg,
        );
    }
    // `ReadOnlyPlusExplain` allows EXPLAIN ANALYZE of a read; `ReadOnly` does not.
    const EXPLAIN: &str = "EXPLAIN ANALYZE SELECT 1";
    let text = EXPLAIN;
    check(
        R,
        &[g(pg, Cat::None, text, &[EXPLAIN])],
        &read_only(Some(Profile::ReadOnly)),
    );
    check(
        R,
        &[g(pg, Cat::None, text, &[])],
        &read_only(Some(Profile::ReadOnlyPlusExplain)),
    );
    // The class is the argument (the message selects on it).
    let diags = big(|| {
        lint_text(
            &pg(),
            "UPDATE t SET a = 1 WHERE b = 2",
            None,
            &read_only(Some(Profile::ReadOnly)),
        )
    });
    let hit = of_rule(&diags, R);
    assert_eq!(hit.len(), 1);
    assert_eq!(
        hit[0].args.as_slice(),
        [sql_syntax::DiagArg::Sql("write".into())]
    );
    assert_eq!(hit[0].severity, Severity::Error);
}

#[test]
fn the_classifier_runs_only_for_its_rules() {
    // Rules 13-17 off: the statement is never classified (its rules see nothing), and the
    // other rules still run.
    let mut cfg = read_only(Some(Profile::ReadOnly));
    cfg.set("destructive", sql_lint::RuleLevel::Off);
    cfg.set("suspicious.read-only-side-effect", sql_lint::RuleLevel::Off);
    let text = "WITH x AS (SELECT 1) DELETE FROM audit_log";
    let got = big(move || found(text, &lint_text(&pg(), text, None, &cfg)));
    assert_eq!(got, [("suspicious.unused-cte".to_owned(), "x".to_owned())]);
}

// ---------------------------------------------------------------------------------------------
// R-M5-57: rules built on resolution never fire on `Unknown`.

#[test]
fn unknown_lookup_never_reports_for_rules_11_to_20() {
    // The schema is not loaded: every relation and column lookup is `Unknown`.
    let unloaded = r#"{ "dialect": "postgres", "search_path": ["public"],
        "schemas": [ { "name": "public", "loaded": false, "relations": [] } ] }"#;
    let texts: [&'static str; 4] = [
        // Rule 11: `n` might be an input column.
        "SELECT full_name AS n FROM customers WHERE n = 'x'",
        // Rule 18: `x` might be the CTE (an unknown relation lookup).
        "WITH x AS (SELECT 1) SELECT * FROM (SELECT * FROM X) s",
        // Rule 19: the unqualified columns cannot be placed.
        "SELECT * FROM customers, orders WHERE customer_id = id",
        "SELECT * FROM customers c, orders WHERE customer_id = c.id",
    ];
    for text in texts {
        let got = big(move || {
            let c = support::catalog(unloaded);
            found(
                text,
                &lint_text(&pg(), text, Some(&c), &LintConfig::default()),
            )
        });
        assert_eq!(got, Vec::<(String, String)>::new(), "{text}");
    }
    // Without scopes (an empty tree) the semantic rules 11, 18 and 19 know nothing.
    for text in [
        "WITH x AS (SELECT 1) SELECT 2",
        "SELECT * FROM a, b",
        "SELECT a AS b FROM (SELECT 1 AS a) s WHERE b = 1",
    ] {
        let got = big(move || {
            use sql_lint::{LintCtx, lint_statement};
            use sql_parser::{Limits, ParseMode, parse_statement};
            use sql_syntax::SyntaxNode;
            use sql_syntax::ast::{AstNode, Stmt};
            let d = pg();
            let parse = parse_statement(text, &d, ParseMode::Tolerant, Limits::EDITOR);
            let stmt = SyntaxNode::new_root(parse.green.clone())
                .first_child()
                .and_then(Stmt::cast)
                .expect("a statement");
            let ctx = sql_resolve::StmtContext::unknown();
            let cx = LintCtx {
                dialect: &d,
                parse: &parse,
                scopes: &sql_resolve::ScopeTree::default(),
                context: &ctx,
                catalog: None,
            };
            lint_statement(&stmt, &cx, &LintConfig::default())
        });
        assert!(got.is_empty(), "{text}: {got:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// Docs and Fluent messages.

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// The message ids of an FTL file with the variables each one's value and attributes use.
fn ftl_messages(path: &PathBuf) -> Vec<(String, BTreeSet<String>)> {
    let text = std::fs::read_to_string(path).expect("the catalog");
    let mut out: Vec<(String, BTreeSet<String>)> = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if let Some((id, _)) = line.split_once(" =")
            && !line.starts_with(' ')
            && !id.contains(' ')
        {
            out.push((id.to_owned(), BTreeSet::new()));
        }
        if let Some((_, vars)) = out.last_mut() {
            let mut rest = line;
            while let Some(i) = rest.find("{ $") {
                let tail = &rest[i + 3..];
                let end = tail
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                    .unwrap_or(tail.len());
                vars.insert(tail[..end].to_owned());
                rest = &tail[end..];
            }
        }
    }
    out
}

/// The message ids of an FTL file that carry a `.title` attribute.
fn ftl_titled(path: &PathBuf) -> BTreeSet<String> {
    let text = std::fs::read_to_string(path).expect("the catalog");
    let mut out = BTreeSet::new();
    let mut current: Option<&str> = None;
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(' ')
            && let Some((id, _)) = line.split_once(" =")
        {
            current = Some(id);
        } else if line.trim_start().starts_with(".title =")
            && let Some(id) = current
        {
            out.insert(id.to_owned());
        }
    }
    out
}

/// The Fluent id of a rule id or fix code: `lint-` (or `lint-fix-`) and the id with `.` as `-`.
fn fluent_id(prefix: &str, id: &str) -> String {
    format!("{prefix}{}", id.replace('.', "-"))
}

#[test]
fn every_rule_has_en_and_tr_docs_and_fluent_ids() {
    let mut failures = Vec::new();
    for lang in ["en", "tr"] {
        let msgs = ftl_messages(&repo().join(format!("locales/{lang}/hacivat-core.ftl")));
        let find = |id: &str| msgs.iter().find(|(m, _)| m == id).map(|(_, v)| v.clone());
        // Every rule and engine note: its message, with exactly its arguments' variables.
        for id in rule_ids() {
            let want: BTreeSet<String> = message_args(id)
                .unwrap_or_else(|| panic!("{id} has argument names"))
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            match find(&fluent_id("lint-", id)) {
                Some(vars) if vars == want => {}
                Some(vars) => {
                    failures.push(format!("{lang} {id}: variables {vars:?}, want {want:?}"))
                }
                None => failures.push(format!("{lang} {id}: no message")),
            }
        }
        for code in FIX_CODES {
            if find(&fluent_id("lint-fix-", code)).is_none() {
                failures.push(format!("{lang} fix {code}: no label"));
            }
        }
        // ## m5-t32-fr1: the l10n check exempts the `lint-*` family from "unused" (L025), so
        // this test is where an orphan id or a missing `.title` is caught.
        let expected: BTreeSet<String> = rule_ids()
            .into_iter()
            .map(|id| fluent_id("lint-", id))
            .chain(FIX_CODES.iter().map(|c| fluent_id("lint-fix-", c)))
            .collect();
        for (id, _) in msgs.iter().filter(|(id, _)| id.starts_with("lint-")) {
            if !expected.contains(id) {
                failures.push(format!("{lang} {id}: names no rule, note or fix"));
            }
        }
        let titled = ftl_titled(&repo().join(format!("locales/{lang}/hacivat-core.ftl")));
        for id in rule_ids() {
            if !titled.contains(&fluent_id("lint-", id)) {
                failures.push(format!("{lang} {id}: no .title"));
            }
        }
        // Every registered rule: its long doc, with the facts SQL-LINT-01 asks for.
        for rule in registry() {
            let m = rule.meta();
            let path = repo().join(format!("locales/{lang}/docs/lints/{}.md", m.id));
            let Ok(doc) = std::fs::read_to_string(&path) else {
                failures.push(format!("{lang} {}: no doc", m.id));
                continue;
            };
            let group = m.id.split('.').next().unwrap_or_default();
            let checks = [
                ("title", doc.starts_with(&format!("# `{}`", m.id))),
                ("group", doc.contains(&format!("`{group}`"))),
                (
                    "severity",
                    doc.contains(match m.default_severity {
                        Severity::Error => "`error`",
                        Severity::Warning => "`warning`",
                        Severity::Info => "`info`",
                    }),
                ),
                ("example", doc.contains("```sql")),
                (
                    "suppression",
                    doc.contains(&format!("hacivat-ignore {}", m.id)),
                ),
                // A rule with fixes names each of its fix codes.
                (
                    "fix",
                    FIX_CODES
                        .iter()
                        .filter(|c| c.split('.').next() == m.id.split_once('.').map(|x| x.1))
                        .all(|c| doc.contains(&format!("`{c}`")))
                        && (m.fix == FixSafety::None
                            || FIX_CODES.iter().any(|c| doc.contains(&format!("`{c}`")))),
                ),
            ];
            for (what, ok) in checks {
                if !ok {
                    failures.push(format!("{lang} {}: doc lacks the {what}", m.id));
                }
            }
        }
    }
    // No doc for a rule that does not exist.
    for lang in ["en", "tr"] {
        let dir = repo().join(format!("locales/{lang}/docs/lints"));
        for e in std::fs::read_dir(&dir).expect("the docs folder").flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.trim_end_matches(".md");
            if registry().iter().all(|r| r.meta().id != id) {
                failures.push(format!("{lang}: {name} documents no rule"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_rule_and_note_has_argument_names() {
    for id in rule_ids() {
        assert!(message_args(id).is_some(), "{id}");
    }
    assert_eq!(message_args("correctness.nope"), None);
}

/// The argument count each rule reports matches its named arguments (spot checks over the
/// goldens above, one statement per rule that fires).
#[test]
fn reported_arguments_match_their_names() {
    let cases: [(Dialect, Cat, &str); 6] = [
        (
            pg,
            Cat::Seed,
            "SELECT full_name AS n FROM customers WHERE n = 'x'",
        ),
        (
            pg,
            Cat::None,
            "SELECT 1 AS a234567890123456789012345678901234567890123456789012345678901234",
        ),
        (pg, Cat::None, "WITH x AS (SELECT 1) SELECT 2"),
        (pg, Cat::None, "SELECT * FROM a, b"),
        (pg, Cat::None, "SELECT * FROM select"),
        (
            pg_at_16,
            Cat::Seed,
            "SELECT * FROM customers WHERE id = NULL",
        ),
    ];
    for (d, cat, text) in cases {
        for diag in lint_with(d(), cat, text) {
            let id = diag.code.strip_prefix("lint.").unwrap_or(&diag.code);
            let names = message_args(id).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(diag.args.len(), names.len(), "{id} in {text}");
        }
    }
}

fn pg_at_16() -> DialectCtx {
    pg_at(16)
}
