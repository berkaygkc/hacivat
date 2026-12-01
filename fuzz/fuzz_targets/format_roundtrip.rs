//! Fuzz target `format_roundtrip` (M5 Task 1a skeleton; Task 30 fills the formatter): formatting
//! never panics, never edits a statement it reports skipped, and every change it makes passes
//! the safety verification (FMT-02: token equivalence, comments kept, idempotent). The seeded
//! PR form is `sql-fmt`'s corpus and `pg_regress_formats_idempotently` (Tasks 29, 30).

#![no_main]

use libfuzzer_sys::fuzz_target;
use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::verify::check;
use sql_fmt::{AllowedChanges, FormatOptions, ParsedStmt, format_range};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_syntax::{TextRange, TextSize};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(len) = TextSize::try_from(text.len()) else {
        return;
    };
    let all = TextRange::up_to(len);
    for d in [DialectId::Postgres, DialectId::MySql, DialectId::MariaDb] {
        let ctx = DialectCtx::new(d, None);
        let p = parse_statement(text, &ctx, ParseMode::Tolerant, Limits::EDITOR);
        let stmts = [ParsedStmt { range: all, parse: &p }];
        let r = format_range(text, &stmts, all, &FormatOptions::default(), &ctx);
        if r.skipped.iter().any(|(range, _)| *range == all) {
            assert!(r.edits.is_empty(), "{d:?}: a skipped statement was edited");
            continue;
        }
        let mut out = text.to_string();
        let mut edits = r.edits.clone();
        edits.sort_by_key(|e| std::cmp::Reverse(e.delete.start()));
        for e in &edits {
            out.replace_range(std::ops::Range::<usize>::from(e.delete), &e.insert);
        }
        if out != text {
            assert!(
                check(text, &out, &ctx, AllowedChanges::KeywordCaseOnly).is_ok(),
                "{d:?}: an unverified change"
            );
        }
    }
});
