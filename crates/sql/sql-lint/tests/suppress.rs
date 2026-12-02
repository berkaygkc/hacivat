//! M5 Task 31: suppression comments (`alg/13` SQL-LINT-01 step 2 and step 4): the next
//! statement, the same line, `-start`/`-end` ranges, the file-level `-ignore-all`, the `used`
//! flags (`meta.unused-suppression`) and unknown rule names (`meta.unknown-rule`).

mod support;

use sql_lint::LintConfig;
use support::{big, found, lint_text, pairs, pg, seed};

/// `found` over the seed catalog in PostgreSQL 16.
fn lint(text: &'static str) -> Vec<(String, String)> {
    big(move || {
        let cat = seed();
        found(
            text,
            &lint_text(&pg(), text, Some(&cat), &LintConfig::default()),
        )
    })
}

#[test]
fn suppression_comment_silences_the_next_statement() {
    let text = "-- hacivat-ignore correctness.null-comparison: legacy\n\
                SELECT * FROM customers WHERE city = NULL;\n\
                SELECT * FROM customers WHERE city = NULL;";
    // Only the second statement reports; the comment was used (no meta warning).
    assert_eq!(
        lint(text),
        pairs(&[("correctness.null-comparison", "city = NULL")])
    );
    let got = big(move || {
        let cat = seed();
        lint_text(&pg(), text, Some(&cat), &LintConfig::default())
    });
    assert_eq!(got.len(), 1);
    assert!(usize::from(got[0].range.start()) > text.find(";\n").unwrap());
}

#[test]
fn a_suppression_inside_a_statement_silences_the_rest_of_it() {
    let text = "SELECT * FROM customers WHERE email = NULL\n\
                -- hacivat-ignore correctness.null-comparison\n\
                AND city = NULL;\n\
                SELECT * FROM customers WHERE city = NULL;";
    assert_eq!(
        lint(text),
        pairs(&[
            ("correctness.null-comparison", "city = NULL"),
            ("correctness.null-comparison", "email = NULL"),
        ])
    );
    // The comparison before the comment and the next statement still report.
    let got = big(move || {
        let cat = seed();
        lint_text(&pg(), text, Some(&cat), &LintConfig::default())
    });
    assert_eq!(got.len(), 2);
    assert!(usize::from(got[1].range.start()) > text.find(";\n").unwrap());
}

#[test]
fn trailing_suppression_applies_to_its_own_line() {
    let text = "SELECT * FROM customers WHERE city = NULL; -- hacivat-ignore correctness.null-comparison\n\
                SELECT * FROM customers WHERE city <> NULL;";
    assert_eq!(
        lint(text),
        pairs(&[("correctness.null-comparison", "city <> NULL")])
    );
}

#[test]
fn unused_suppression_warns() {
    let text = "-- hacivat-ignore correctness.null-comparison\nSELECT * FROM customers;";
    let got = big(move || {
        let cat = seed();
        lint_text(&pg(), text, Some(&cat), &LintConfig::default())
    });
    assert_eq!(
        found(text, &got),
        pairs(&[("meta.unused-suppression", "correctness.null-comparison")])
    );
    assert_eq!(got[0].severity, sql_syntax::Severity::Warning);
}

#[test]
fn unknown_rule_in_suppression_warns() {
    let text = "-- hacivat-ignore correctness.no-such-rule, correctness.null-comparison\n\
                SELECT * FROM customers WHERE city = NULL;";
    let got = big(move || {
        let cat = seed();
        lint_text(&pg(), text, Some(&cat), &LintConfig::default())
    });
    // The unknown name warns (and is not also "unused"); the known one silences the statement.
    assert_eq!(
        found(text, &got),
        pairs(&[("meta.unknown-rule", "correctness.no-such-rule")])
    );
    assert_eq!(got[0].severity, sql_syntax::Severity::Warning);
}

#[test]
fn a_group_name_silences_every_rule_of_the_group() {
    let text = "-- hacivat-ignore correctness\nSELECT nope FROM customers WHERE city = NULL;";
    assert_eq!(lint(text), Vec::<(String, String)>::new());
}

#[test]
fn start_end_ranges_silence_only_what_they_enclose() {
    let text = "SELECT * FROM customers WHERE city = NULL;\n\
                -- hacivat-ignore-start correctness.null-comparison\n\
                SELECT * FROM customers WHERE city = NULL;\n\
                SELECT * FROM customers WHERE email = NULL;\n\
                -- hacivat-ignore-end correctness.null-comparison\n\
                SELECT * FROM customers WHERE full_name = NULL;";
    assert_eq!(
        lint(text),
        pairs(&[
            ("correctness.null-comparison", "city = NULL"),
            ("correctness.null-comparison", "full_name = NULL"),
        ])
    );
}

#[test]
fn ignore_all_before_the_first_statement_turns_a_rule_off_for_the_file() {
    let text = "-- hacivat-ignore-all correctness.null-comparison\n\
                SELECT * FROM customers WHERE city = NULL;\n\
                SELECT nope FROM customers WHERE city = NULL;";
    assert_eq!(lint(text), pairs(&[("correctness.unknown-column", "nope")]));
    // `all` turns every rule off.
    let all = "-- hacivat-ignore-all all\nSELECT nope FROM customers WHERE city = NULL;";
    assert_eq!(lint(all), Vec::<(String, String)>::new());
}

#[test]
fn ignore_all_after_the_first_statement_is_not_file_level() {
    let text = "SELECT * FROM customers WHERE city = NULL;\n\
                -- hacivat-ignore-all correctness.null-comparison\n\
                SELECT * FROM customers WHERE city <> NULL;";
    assert_eq!(
        lint(text),
        pairs(&[
            ("correctness.null-comparison", "city <> NULL"),
            ("correctness.null-comparison", "city = NULL"),
            ("meta.unused-suppression", "correctness.null-comparison"),
        ])
    );
}

#[test]
fn a_suppression_inside_a_string_is_text() {
    let text = "SELECT '-- hacivat-ignore correctness.null-comparison' FROM customers\n\
                WHERE city = NULL;";
    assert_eq!(
        lint(text),
        pairs(&[("correctness.null-comparison", "city = NULL")])
    );
}

#[test]
fn a_suppression_of_a_rule_that_did_not_run_is_not_unused() {
    // Without a catalog the Catalog-level rules are off: naming one is not "unused".
    let text = "-- hacivat-ignore correctness.unknown-column\nSELECT nope FROM customers;";
    let got = big(move || lint_text(&pg(), text, None, &LintConfig::default()));
    assert_eq!(found(text, &got), Vec::<(String, String)>::new());
}

// ## m5-t31-fr1

#[test]
fn names_split_on_blanks_and_commas_and_stop_at_the_reason() {
    // M1.
    let text = "-- hacivat-ignore correctness.null-comparison correctness.unknown-column: legacy, ok\n\
                SELECT nope FROM customers WHERE city = NULL;";
    assert_eq!(lint(text), Vec::<(String, String)>::new());
    // A names-less -ignore-all with a reason means every rule.
    let all =
        "-- hacivat-ignore-all: generated file\nSELECT nope FROM customers WHERE city = NULL;";
    assert_eq!(lint(all), Vec::<(String, String)>::new());
    // A names-less -ignore names nothing: a note, and the statement still reports.
    let none = "-- hacivat-ignore: why\nSELECT * FROM customers WHERE city = NULL;";
    assert_eq!(
        lint(none),
        pairs(&[
            ("correctness.null-comparison", "city = NULL"),
            ("meta.unknown-rule", "-- hacivat-ignore: why"),
        ])
    );
}

#[test]
fn a_trailing_suppression_covers_only_what_starts_on_its_line() {
    // M7: the comparison starts on the line before the comment.
    let text = "SELECT * FROM customers WHERE city\n\
                = NULL; -- hacivat-ignore correctness.null-comparison";
    assert_eq!(
        lint(text),
        pairs(&[
            ("correctness.null-comparison", "city\n= NULL"),
            ("meta.unused-suppression", "correctness.null-comparison"),
        ])
    );
}
