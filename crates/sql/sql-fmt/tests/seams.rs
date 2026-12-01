//! M5 Task 1a: the formatter seams fail closed (F31) until Tasks 29 and 30.

use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::verify::check;
use sql_fmt::{
    AllowedChanges, FormatOptions, KeywordCase, ParsedStmt, SkipReason, VerifyError, format_range,
    normalize_keywords,
};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_text::{TextRange, TextSize};

#[test]
fn stub_format_leaves_everything_verbatim() {
    let d = DialectCtx::new(DialectId::Postgres, None);
    let text = "select  1;\nselect 2;";
    let p1 = parse_statement("select  1;", &d, ParseMode::Tolerant, Limits::EDITOR);
    let p2 = parse_statement("select 2;", &d, ParseMode::Tolerant, Limits::EDITOR);
    let r1 = TextRange::new(TextSize::from(0), TextSize::from(10));
    let r2 = TextRange::new(TextSize::from(11), TextSize::from(20));
    let stmts = [
        ParsedStmt {
            range: r1,
            parse: &p1,
        },
        ParsedStmt {
            range: r2,
            parse: &p2,
        },
    ];
    let all = format_range(
        text,
        &stmts,
        TextRange::up_to(TextSize::from(20)),
        &FormatOptions::default(),
        &d,
    );
    assert!(all.edits.is_empty());
    assert_eq!(
        all.skipped,
        [
            (r1, SkipReason::NotImplemented),
            (r2, SkipReason::NotImplemented)
        ]
    );
    let first = format_range(
        text,
        &stmts,
        TextRange::up_to(TextSize::from(3)),
        &FormatOptions::default(),
        &d,
    );
    assert_eq!(first.skipped, [(r1, SkipReason::NotImplemented)]);
}

#[test]
fn stub_verification_refuses_even_an_identical_text() {
    let d = DialectCtx::new(DialectId::MySql, None);
    for allowed in [
        AllowedChanges::WhitespaceOnly,
        AllowedChanges::KeywordCaseOnly,
    ] {
        assert_eq!(
            check("SELECT 1", "SELECT 1", &d, allowed),
            Err(VerifyError::NotImplemented)
        );
        assert!(check("SELECT 1 - -1", "SELECT 1 --1", &d, allowed).is_err());
    }
}

#[test]
fn stub_keyword_case_changes_nothing() {
    let d = DialectCtx::new(DialectId::Postgres, None);
    for case in [
        KeywordCase::Upper,
        KeywordCase::Lower,
        KeywordCase::Preserve,
    ] {
        assert!(
            normalize_keywords(
                "select ıd from t",
                TextRange::up_to(TextSize::from(17)),
                case,
                &d
            )
            .is_empty()
        );
    }
}
