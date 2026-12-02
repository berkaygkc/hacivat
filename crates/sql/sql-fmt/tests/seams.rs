//! M5 Task 1a: the formatter seam. Task 29 replaced the verification and keyword-case stubs
//! (`tests/{verify,token_case}.rs`); Task 30 replaced `format_range`'s fail-closed stub with the
//! builders (`tests/{pg,mysql,presets,regress_idempotent}.rs`). What stays here: the seam's
//! contract on statements and ranges.

use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::{FormatOptions, ParsedStmt, SkipReason, format_range};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_text::{TextRange, TextSize};

fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("fmt-seams".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[test]
fn format_range_formats_the_statements_the_range_touches() {
    on_big_stack(|| {
        let d = DialectCtx::new(DialectId::Postgres, None);
        let text = "select  1;\nselect 2 +;";
        let p1 = parse_statement("select  1", &d, ParseMode::Tolerant, Limits::EDITOR);
        let p2 = parse_statement("select 2 +", &d, ParseMode::Tolerant, Limits::EDITOR);
        let r1 = TextRange::new(TextSize::from(0), TextSize::from(9));
        let r2 = TextRange::new(TextSize::from(11), TextSize::from(21));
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
            TextRange::up_to(TextSize::from(22)),
            &FormatOptions::default(),
            &d,
        );
        // The first is formatted (no `NotImplemented` any more), the second has errors.
        assert!(!all.edits.is_empty());
        assert!(all.edits.iter().all(|e| r1.contains_range(e.delete)));
        assert_eq!(all.skipped, [(r2, SkipReason::ParseError)]);
        // A range touching only the second statement formats nothing.
        let second = format_range(
            text,
            &stmts,
            TextRange::new(TextSize::from(12), TextSize::from(13)),
            &FormatOptions::default(),
            &d,
        );
        assert!(second.edits.is_empty());
        assert_eq!(second.skipped, [(r2, SkipReason::ParseError)]);
    });
}

#[test]
fn dialects_without_builders_get_keyword_case_only() {
    on_big_stack(|| {
        let d = DialectCtx::new(DialectId::Sqlite, None);
        let text = "select   a from t";
        let p = parse_statement(text, &d, ParseMode::Tolerant, Limits::EDITOR);
        let r = TextRange::up_to(TextSize::of(text));
        let out = format_range(
            text,
            &[ParsedStmt {
                range: r,
                parse: &p,
            }],
            r,
            &FormatOptions::default(),
            &d,
        );
        assert!(out.skipped.is_empty());
        let mut s = text.to_owned();
        for e in out.edits.iter().rev() {
            e.apply(&mut s).expect("an edit inside the text");
        }
        // SQL-FMT-03: keywords re-cased, the layout untouched.
        assert_eq!(s, "SELECT   a FROM t");
    });
}
