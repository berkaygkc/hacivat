//! M5 Task 1a: the formatter seam fails closed (F31) until Task 30. (Task 29 replaced the
//! verification and keyword-case stubs: `tests/{verify,token_case}.rs`.)

use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::{FormatOptions, ParsedStmt, SkipReason, format_range};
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
