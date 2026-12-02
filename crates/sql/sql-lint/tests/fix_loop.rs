//! M5 Task 31: fixes (`alg/13` SQL-LINT-01 step 5; R-M5-77). A fix is one of its rule's closed
//! forms, proven with the formatter's verification against the declared substitution
//! (`sql_fmt::verify::check_at` at `OraclePriority::FixVerify`, the comments, the statement
//! boundaries, no new parse error) and applied through `sql_fmt::verified_edits`; anything else
//! leaves the text unchanged with a reason. The bounded loop runs at most 10 rounds.

mod support;

use std::sync::Arc;

use smallvec::smallvec;
use sql_dialect::DialectCtx;
use sql_fmt::AllowedChanges;
use sql_lint::{FixEnv, FixError, FixPick, LintConfig, apply_fixes, apply_fixes_in, fix_loop};
use sql_syntax::{Diag, DiagSource, Fix, Severity};
use sql_text::{TextEdit, TextRange, TextSize};
use support::{big, found, lint_text, mariadb, mysql, of_rule, pg, pg_at, seed, small, sqlite};

/// Lints `text` over the seed (PostgreSQL) and applies `pick`.
fn fix_pg(
    d: DialectCtx,
    text: &'static str,
    pick: FixPick,
) -> (Vec<Diag>, Result<String, FixError>) {
    big(move || {
        let cat = seed();
        let diags = lint_text(&d, text, Some(&cat), &LintConfig::default());
        let env = FixEnv {
            catalog: Some(&cat),
            ..FixEnv::default()
        };
        let fixed = apply_fixes_in(text, &diags, pick, &d, &env);
        (diags, fixed)
    })
}

fn range(text: &str, needle: &str) -> TextRange {
    let at = text.find(needle).expect("the needle");
    TextRange::at(
        TextSize::from(at as u32),
        TextSize::from(needle.len() as u32),
    )
}

fn diag_with(code: &str, range: TextRange, fix_code: &str, edits: Vec<TextEdit>) -> Diag {
    Diag {
        range,
        severity: Severity::Warning,
        source: DiagSource::Lint,
        code: Arc::from(code),
        args: smallvec![],
        fixes: smallvec![Fix {
            code: Arc::from(fix_code),
            edits,
        }],
    }
}

#[test]
fn null_comparison_fix_is_safe_and_verified() {
    let text = "SELECT a FROM t WHERE b = NULL";
    let (diags, fixed) = fix_pg(pg(), text, FixPick::All);
    let null = of_rule(&diags, "correctness.null-comparison");
    assert_eq!(null.len(), 1);
    assert_eq!(&*null[0].fixes[0].code, "null-comparison.is-null");
    assert_eq!(fixed.as_deref(), Ok("SELECT a FROM t WHERE b IS NULL"));
    // The fixed text keeps everything but the declared substitution: what the formatter's
    // token check sees, once the operator is replaced.
    let fixed = fixed.expect("fixed");
    sql_fmt::verify::token_equivalent(
        "SELECT a FROM t WHERE b IS NULL",
        &fixed,
        &pg(),
        AllowedChanges::WhitespaceOnly,
    )
    .expect("token equivalent");
    // `<>` and `!=` become IS NOT NULL; a NULL on the left reports without a fix.
    let (_, ne) = fix_pg(
        pg(),
        "SELECT 1 FROM t WHERE b <> NULL AND c != NULL",
        FixPick::All,
    );
    assert_eq!(
        ne.as_deref(),
        Ok("SELECT 1 FROM t WHERE b IS NOT NULL AND c IS NOT NULL")
    );
    let (diags, left) = fix_pg(pg(), "SELECT 1 FROM t WHERE NULL = b", FixPick::All);
    assert_eq!(of_rule(&diags, "correctness.null-comparison").len(), 1);
    assert!(diags.iter().all(|d| d.fixes.is_empty()));
    assert_eq!(left, Err(FixError::NoFix));
}

#[test]
fn a_glued_comparison_gets_its_blanks() {
    let (_, fixed) = fix_pg(pg(), "SELECT 1 FROM t WHERE b=NULL", FixPick::All);
    assert_eq!(fixed.as_deref(), Ok("SELECT 1 FROM t WHERE b IS NULL"));
    // MySQL: the same with `!=`.
    let text = "SELECT 1 FROM t WHERE a!=NULL";
    let fixed = big(move || {
        let d = mysql();
        let cat = small(d.id);
        let diags = lint_text(&d, text, Some(&cat), &LintConfig::default());
        apply_fixes(text, &diags, FixPick::All, &d)
    });
    assert_eq!(fixed.as_deref(), Ok("SELECT 1 FROM t WHERE a IS NOT NULL"));
}

#[test]
fn derived_alias_fix_adds_an_alias_and_verifies() {
    let text = "SELECT * FROM (SELECT 1 AS t1) WHERE 1 = 1";
    let (diags, fixed) = fix_pg(pg_at(15), text, FixPick::All);
    let d = of_rule(&diags, "correctness.derived-table-alias");
    assert_eq!(d.len(), 1);
    assert_eq!(&*d[0].fixes[0].code, "derived-table-alias.add-alias");
    // `t1` is taken by a name in the statement: the alias is the next free one.
    assert_eq!(
        fixed.as_deref(),
        Ok("SELECT * FROM (SELECT 1 AS t1) AS t2 WHERE 1 = 1")
    );
    // The fixed statement no longer reports.
    let again = fixed.expect("fixed");
    let left = big(move || {
        let cat = seed();
        found(
            &again,
            &lint_text(&pg_at(15), &again, Some(&cat), &LintConfig::default()),
        )
    });
    assert_eq!(left, Vec::<(String, String)>::new());
    // An aliased derived table has nothing to fix (MySQL).
    let text = "SELECT * FROM (SELECT 1)x";
    let fixed = big(move || {
        let d = mysql();
        let cat = small(d.id);
        let diags = lint_text(&d, text, Some(&cat), &LintConfig::default());
        (diags.len(), apply_fixes(text, &diags, FixPick::All, &d))
    });
    assert_eq!(fixed, (0, Err(FixError::NoFix)));
}

#[test]
fn fix_loop_converges_in_two_rounds_and_passes_fmt02() {
    // Three fixable issues in two statements, with comments that must survive.
    let text = "-- three fixes\nSELECT * FROM (SELECT 1) /* keep */ WHERE x = NULL;\n\
                SELECT 2 FROM customers WHERE city<>NULL; -- tail";
    let out = big(move || {
        let d = pg_at(15);
        let cat = seed();
        fix_loop(text, &d, 10, |t| {
            lint_text(&d, t, Some(&cat), &LintConfig::default())
        })
    });
    assert_eq!(
        out.text,
        "-- three fixes\nSELECT * FROM (SELECT 1) AS t1 /* keep */ WHERE x IS NULL;\n\
         SELECT 2 FROM customers WHERE city IS NOT NULL; -- tail"
    );
    // Round 1 applies the three fixes, round 2 finds nothing left: converged.
    assert_eq!(out.rounds, 2);
    assert_eq!(out.applied, 3);
    assert!(out.refused.is_empty(), "{:?}", out.refused);
    // SQL-FMT-02 over the whole result: the comments are the original's, and the tokens are
    // the original's with exactly the declared substitutions.
    sql_fmt::verify::comments_equal(text, &out.text, &pg_at(15)).expect("comments kept");
    sql_fmt::verify::token_equivalent(
        "-- three fixes\nSELECT * FROM (SELECT 1) AS t1 /* keep */ WHERE x IS NULL;\n\
         SELECT 2 FROM customers WHERE city IS NOT NULL; -- tail",
        &out.text,
        &pg_at(15),
        AllowedChanges::WhitespaceOnly,
    )
    .expect("tokens");
    // Idempotent: a second run changes nothing and stops after one round.
    let first = out.text.clone();
    let again = big(move || {
        let d = pg_at(15);
        let cat = seed();
        fix_loop(&first, &d, 10, |t| {
            lint_text(&d, t, Some(&cat), &LintConfig::default())
        })
    });
    assert_eq!(again.text, out.text);
    assert_eq!((again.rounds, again.applied), (1, 0));
}

#[test]
fn the_fix_loop_is_bounded() {
    // A linter that reports one comparison per round: five need five rounds; three are run.
    let text = "SELECT 1 FROM t WHERE a = NULL AND b = NULL AND c = NULL AND d = NULL AND e = NULL";
    let (out, calls) = big(move || {
        let d = pg();
        let mut calls = 0;
        let out = fix_loop(text, &d, 3, |t| {
            calls += 1;
            let mut diags = lint_text(&d, t, None, &LintConfig::default());
            diags.truncate(1);
            diags
        });
        (out, calls)
    });
    assert_eq!(calls, 3);
    assert_eq!((out.rounds, out.applied), (3, 3));
    assert_eq!(
        out.text,
        "SELECT 1 FROM t WHERE a IS NULL AND b IS NULL AND c IS NULL AND d = NULL AND e = NULL"
    );
}

#[test]
fn a_fix_outside_its_rule_s_closed_forms_is_refused() {
    let text = "SELECT a FROM t WHERE b = NULL";
    let d = pg();
    // A null-comparison fix that rewrites something other than the operator.
    let forged = diag_with(
        "lint.correctness.null-comparison",
        range(text, "b = NULL"),
        "null-comparison.is-null",
        vec![TextEdit {
            delete: range(text, "a"),
            insert: "IS".into(),
        }],
    );
    assert_eq!(
        apply_fixes(text, std::slice::from_ref(&forged), FixPick::One(0), &d),
        Err(FixError::NotAllowed)
    );
    // A semantic change disguised as the declared one (`IS NULL` plus more).
    let sneaky = diag_with(
        "lint.correctness.null-comparison",
        range(text, "b = NULL"),
        "null-comparison.is-null",
        vec![TextEdit {
            delete: range(text, "="),
            insert: "IS NULL OR TRUE OR b IS".into(),
        }],
    );
    assert_eq!(
        apply_fixes(text, std::slice::from_ref(&sneaky), FixPick::One(0), &d),
        Err(FixError::NotAllowed)
    );
    // An unknown fix code.
    let unknown = diag_with(
        "lint.style.keyword-case",
        range(text, "SELECT"),
        "upper",
        vec![TextEdit {
            delete: range(text, "SELECT"),
            insert: "select".into(),
        }],
    );
    assert_eq!(
        apply_fixes(text, std::slice::from_ref(&unknown), FixPick::One(0), &d),
        Err(FixError::UnknownFix)
    );
    // An alias that would change how a name resolves (it is a name of the statement).
    let text2 = "SELECT t1 FROM (SELECT 1 AS t1)";
    let clash = diag_with(
        "lint.correctness.derived-table-alias",
        range(text2, "(SELECT 1 AS t1)"),
        "derived-table-alias.add-alias",
        vec![TextEdit {
            delete: TextRange::empty(TextSize::from(text2.len() as u32)),
            insert: " AS t1".into(),
        }],
    );
    assert_eq!(
        apply_fixes(
            text2,
            std::slice::from_ref(&clash),
            FixPick::One(0),
            &pg_at(15)
        ),
        Err(FixError::NotAllowed)
    );
}

#[test]
fn a_fix_that_would_glue_tokens_is_refused_by_verification() {
    // A hand-built fix without the blanks the applier would add: `bIS NULL` is one word.
    let text = "SELECT 1 FROM t WHERE b=NULL";
    let glued = diag_with(
        "lint.correctness.null-comparison",
        range(text, "b=NULL"),
        "null-comparison.is-null",
        vec![TextEdit {
            delete: range(text, "="),
            insert: "IS".into(),
        }],
    );
    assert_eq!(
        apply_fixes(text, std::slice::from_ref(&glued), FixPick::One(0), &pg()),
        Err(FixError::VerifyFailed)
    );
}

#[test]
fn ambiguous_column_fixes_wait_for_a_choice() {
    let text = "SELECT id FROM customers c, orders o";
    let (diags, all) = fix_pg(pg(), text, FixPick::All);
    let amb = of_rule(&diags, "correctness.ambiguous-column");
    assert_eq!(amb.len(), 1);
    // One fix per candidate, each a qualifier T21 resolves to that candidate.
    let mut offered: Vec<String> = amb[0]
        .fixes
        .iter()
        .map(|f| {
            assert_eq!(&*f.code, "ambiguous-column.qualify");
            f.edits[0].insert.clone()
        })
        .collect();
    offered.sort();
    assert_eq!(offered, vec!["c.".to_owned(), "o.".to_owned()]);
    // "All" never picks a candidate for the user.
    assert_eq!(all, Err(FixError::NoFix));
    // The user's pick is applied and verified.
    let at = diags
        .iter()
        .position(|d| &*d.code == "lint.correctness.ambiguous-column")
        .expect("the diagnostic");
    let (_, one) = fix_pg(pg(), text, FixPick::One(at));
    let one = one.expect("applied");
    assert!(
        one == "SELECT c.id FROM customers c, orders o"
            || one == "SELECT o.id FROM customers c, orders o",
        "{one}"
    );
}

#[test]
fn overlapping_fixes_keep_the_first_rule_s() {
    let text = "SELECT 1 FROM t WHERE b = NULL";
    let d = pg();
    let one = diag_with(
        "lint.correctness.null-comparison",
        range(text, "b = NULL"),
        "null-comparison.is-null",
        vec![TextEdit {
            delete: range(text, "="),
            insert: "IS".into(),
        }],
    );
    let two = one.clone();
    assert_eq!(
        apply_fixes(text, &[one, two], FixPick::All, &d).as_deref(),
        Ok("SELECT 1 FROM t WHERE b IS NULL")
    );
}

#[test]
fn a_fix_never_moves_a_statement_boundary() {
    // A forged alias fix whose insertion would end the statement early is refused before
    // anything is written.
    let text = "SELECT * FROM (SELECT 1) WHERE 1 = 1";
    let at = TextSize::from(text.find(" WHERE").expect("WHERE") as u32);
    let forged = diag_with(
        "lint.correctness.derived-table-alias",
        range(text, "(SELECT 1)"),
        "derived-table-alias.add-alias",
        vec![TextEdit {
            delete: TextRange::empty(at),
            insert: " AS t1;".into(),
        }],
    );
    assert_eq!(
        apply_fixes(
            text,
            std::slice::from_ref(&forged),
            FixPick::One(0),
            &pg_at(15)
        ),
        Err(FixError::NotAllowed)
    );
    // A real fix next to a statement end keeps both statements.
    let (_, fixed) = fix_pg(pg_at(15), "SELECT * FROM (SELECT 1);SELECT 2", FixPick::All);
    assert_eq!(
        fixed.as_deref(),
        Ok("SELECT * FROM (SELECT 1) AS t1;SELECT 2")
    );
}

#[test]
fn a_fix_index_without_a_fix_is_refused() {
    let text = "SELECT 1";
    let mut d = diag_with(
        "lint.correctness.null-comparison",
        range(text, "1"),
        "null-comparison.is-null",
        Vec::new(),
    );
    d.fixes.clear();
    assert_eq!(
        apply_fixes(text, std::slice::from_ref(&d), FixPick::One(0), &pg()),
        Err(FixError::NoFix)
    );
    assert_eq!(
        apply_fixes(text, std::slice::from_ref(&d), FixPick::One(7), &pg()),
        Err(FixError::NoFix)
    );
}

#[test]
fn fixes_keep_the_comments_around_them() {
    let (_, fixed) = fix_pg(pg(), "SELECT 1 FROM t WHERE a =/* c */NULL", FixPick::All);
    assert_eq!(
        fixed.as_deref(),
        Ok("SELECT 1 FROM t WHERE a IS /* c */NULL")
    );
    let (_, fixed) = fix_pg(pg(), "SELECT 1 FROM t WHERE a =-- c\nNULL", FixPick::All);
    assert_eq!(
        fixed.as_deref(),
        Ok("SELECT 1 FROM t WHERE a IS -- c\nNULL")
    );
    // MySQL's `#` comment right after the literal.
    let text = "SELECT 1 FROM t WHERE a=NULL# c";
    let fixed = big(move || {
        let d = mysql();
        let cat = small(d.id);
        let diags = lint_text(&d, text, Some(&cat), &LintConfig::default());
        apply_fixes(text, &diags, FixPick::All, &d)
    });
    assert_eq!(fixed.as_deref(), Ok("SELECT 1 FROM t WHERE a IS NULL# c"));
}

#[test]
fn a_qualifier_is_inserted_as_written() {
    let text = "SELECT id FROM customers \"C\", orders o WHERE o.id = 1";
    let (diags, _) = fix_pg(pg(), text, FixPick::All);
    let amb = of_rule(&diags, "correctness.ambiguous-column");
    assert_eq!(amb.len(), 1);
    let mut offered: Vec<String> = amb[0]
        .fixes
        .iter()
        .map(|f| f.edits[0].insert.clone())
        .collect();
    offered.sort();
    assert_eq!(offered, vec!["\"C\".".to_owned(), "o.".to_owned()]);
    let quoted = amb[0]
        .fixes
        .iter()
        .position(|f| f.edits[0].insert == "\"C\".")
        .expect("the quoted alias");
    // M3: the user's candidate by its index; M4: proven again over the catalog, and refused
    // without it.
    let one = amb[0].clone();
    let pick = FixPick::Fix {
        diag: 0,
        fix: quoted,
    };
    let fixed = big(move || {
        let cat = seed();
        let env = FixEnv {
            catalog: Some(&cat),
            ..FixEnv::default()
        };
        apply_fixes_in(text, std::slice::from_ref(&one), pick, &pg(), &env)
    });
    assert_eq!(
        fixed.as_deref(),
        Ok("SELECT \"C\".id FROM customers \"C\", orders o WHERE o.id = 1")
    );
    assert_eq!(
        apply_fixes(text, std::slice::from_ref(&amb[0].clone()), pick, &pg()),
        Err(FixError::Unproven)
    );
    // A qualifier that names no FROM item of the column's query is no fix form.
    let mut stray = amb[0].clone();
    stray.fixes.truncate(1);
    stray.fixes[0].edits[0].insert = "x.".into();
    assert_eq!(
        apply_fixes(text, std::slice::from_ref(&stray), FixPick::One(0), &pg()),
        Err(FixError::NotAllowed)
    );
}

// ## m5-t31-fr1

/// A NULL-comparison fix built by hand for `op` in `text` (offsets of `op`'s first match).
fn null_fix(text: &str, op: &str, code: &str) -> Diag {
    diag_with(
        "lint.correctness.null-comparison",
        range(text, op),
        code,
        vec![TextEdit {
            delete: range(text, op),
            insert: if code.ends_with("not-null") {
                "IS NOT"
            } else {
                "IS"
            }
            .into(),
        }],
    )
}

#[test]
fn double_equals_is_equality_only_in_sqlite() {
    // C1: PostgreSQL's `==` is a user operator (or an error); MySQL/MariaDB have none.
    for d in [pg(), mysql(), mariadb()] {
        let text = "SELECT 1 FROM t WHERE a == NULL";
        let got = big(move || lint_text(&d, text, None, &LintConfig::default()));
        assert!(
            of_rule(&got, "correctness.null-comparison").is_empty(),
            "{:?}",
            d.id
        );
        let forged = null_fix(text, "==", "null-comparison.is-null");
        assert!(
            matches!(
                apply_fixes(text, std::slice::from_ref(&forged), FixPick::One(0), &d),
                Err(FixError::NotAllowed)
            ),
            "{:?}",
            d.id
        );
    }
    let text = "SELECT 1 FROM t WHERE a == NULL";
    let fixed = big(move || {
        let d = sqlite();
        let diags = lint_text(&d, text, None, &LintConfig::default());
        apply_fixes(text, &diags, FixPick::All, &d)
    });
    assert_eq!(fixed.as_deref(), Ok("SELECT 1 FROM t WHERE a IS NULL"));
}

#[test]
fn a_mode_dependent_pipe_next_to_the_null_needs_the_sql_mode() {
    // I2: `||` is OR by default, concatenation under PIPES_AS_CONCAT / ANSI / MariaDB ORACLE.
    for text in [
        "SELECT * FROM t WHERE a = NULL || 'x'",
        "SELECT * FROM t WHERE 'x' || a = NULL",
    ] {
        for d in [mysql(), mariadb()] {
            let (diags, with_mode) = big(move || {
                let diags = lint_text(&d, text, None, &LintConfig::default());
                let known = LintConfig {
                    sql_mode_known: true,
                    ..LintConfig::default()
                };
                (diags, lint_text(&d, text, None, &known))
            });
            let null = of_rule(&diags, "correctness.null-comparison");
            assert_eq!(null.len(), 1, "{text}");
            assert!(null[0].fixes.is_empty(), "no fix offered: {text}");
            let known = of_rule(&with_mode, "correctness.null-comparison");
            assert_eq!(known[0].fixes.len(), 1, "{text}");
            // A forged fix is refused unless the sql_mode is known.
            let forged = null_fix(text, "=", "null-comparison.is-null");
            assert_eq!(
                apply_fixes(text, std::slice::from_ref(&forged), FixPick::One(0), &d),
                Err(FixError::Unproven)
            );
            let env = FixEnv {
                sql_mode_known: true,
                ..FixEnv::default()
            };
            assert!(
                apply_fixes_in(
                    text,
                    std::slice::from_ref(&forged),
                    FixPick::One(0),
                    &d,
                    &env
                )
                .is_ok(),
                "{text}"
            );
        }
    }
    // PostgreSQL and SQLite: `||` is always concatenation; the tree is the server's.
    let text = "SELECT * FROM t WHERE a = NULL || 'x'";
    let got = big(move || lint_text(&pg(), text, None, &LintConfig::default()));
    assert!(of_rule(&got, "correctness.null-comparison").is_empty());
}

#[test]
fn derived_table_aliases_in_one_statement_get_distinct_names() {
    // I1: one alias per statement per round; the next round picks the next free name. The
    // last three are REL_17_2 statements where both aliases were `t1`.
    let cases: [(&'static str, &'static str); 4] = [
        (
            "SELECT * FROM (SELECT 1) JOIN (SELECT 2) ON true",
            "SELECT * FROM (SELECT 1) AS t1 JOIN (SELECT 2) AS t2 ON true",
        ),
        (
            "SELECT * FROM ((SELECT 1 AS x)), ((SELECT * FROM ((SELECT 2 AS y))))",
            "",
        ),
        (
            "SELECT * FROM (SELECT * FROM int4_tbl), (VALUES (123456)) WHERE f1 = column1",
            "SELECT * FROM (SELECT * FROM int4_tbl) AS t1, (VALUES (123456)) AS t2 WHERE f1 = column1",
        ),
        (
            "CREATE VIEW view_unnamed_ss AS\nSELECT * FROM (SELECT * FROM (SELECT abs(f1) AS a1 FROM int4_tbl)),\n              (SELECT * FROM int8_tbl)\n  WHERE a1 < 10 AND q1 > a1 ORDER BY q1, q2",
            "",
        ),
    ];
    for (text, want) in cases {
        let out = big(move || {
            let d = pg_at(15);
            fix_loop(text, &d, 10, |t| {
                lint_text(&d, t, None, &LintConfig::default())
            })
        });
        let aliases: Vec<&str> = out
            .text
            .match_indices(" AS t")
            .map(|(i, _)| {
                let rest = &out.text[i + 4..];
                &rest[..rest
                    .find(|c: char| !c.is_ascii_alphanumeric())
                    .unwrap_or(rest.len())]
            })
            .collect();
        let mut unique = aliases.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), aliases.len(), "{}", out.text);
        assert!(!aliases.is_empty(), "{}", out.text);
        assert!(out.refused.is_empty(), "{:?}", out.refused);
        if !want.is_empty() {
            assert_eq!(out.text, want);
        }
        // Nothing left to fix.
        let left = big({
            let t = out.text.clone();
            move || {
                let d = pg_at(15);
                found(&t, &lint_text(&d, &t, None, &LintConfig::default()))
            }
        });
        assert!(
            !left
                .iter()
                .any(|(r, _)| r == "correctness.derived-table-alias"),
            "{left:?}"
        );
    }
}

#[test]
fn a_qualifier_is_proven_again_where_it_is_applied() {
    // M4: `w.id` names a FROM item, but `warehouses` has no `id`: the producer's word is not
    // enough.
    let text = "SELECT id FROM customers c, orders o, warehouses w";
    let (diags, _) = fix_pg(pg(), text, FixPick::All);
    let amb = of_rule(&diags, "correctness.ambiguous-column");
    assert_eq!(amb.len(), 1);
    let mut forged = amb[0].clone();
    forged.fixes.truncate(1);
    forged.fixes[0].edits[0].insert = "w.".into();
    let got = big(move || {
        let cat = seed();
        let env = FixEnv {
            catalog: Some(&cat),
            ..FixEnv::default()
        };
        apply_fixes_in(
            text,
            std::slice::from_ref(&forged),
            FixPick::One(0),
            &pg(),
            &env,
        )
    });
    assert_eq!(got, Err(FixError::Unproven));
}
