//! M5 Task 30: the shared harness of the formatter tests: split a text as the editor does,
//! parse each statement (Tolerant, as the editor's worker does), `format_range` over the whole
//! text on a 16 MiB thread (R-M5-25) and apply the edits.

#![allow(dead_code)]

use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::{FormatOptions, ParsedStmt, SkipReason, format_range};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_text::{TextEdit, TextRange, TextSize};

pub fn size(n: usize) -> TextSize {
    TextSize::try_from(n).expect("a test text is far below 4 GiB")
}

/// `text` with `edits` applied; panics on overlapping or misaligned edits (format_range
/// promises edits that never touch, in order).
pub fn apply(text: &str, edits: &[TextEdit]) -> String {
    for w in edits.windows(2) {
        assert!(
            w[0].delete.end() < w[1].delete.start(),
            "edits touch or overlap: {:?} {:?}",
            w[0],
            w[1]
        );
    }
    let mut out = text.to_owned();
    for e in edits.iter().rev() {
        e.apply(&mut out).expect("an edit inside the text");
    }
    out
}

/// What formatting `text` answered.
#[derive(Debug, Clone)]
pub struct Formatted {
    pub output: String,
    /// `(statement index, reason)` of each statement left verbatim.
    pub skipped: Vec<(usize, SkipReason)>,
    pub edits: Vec<TextEdit>,
}

/// Formats the whole of `text` in `ctx` with `opts`, the statements split as the editor does.
pub fn format_in(text: &str, ctx: DialectCtx, opts: &FormatOptions) -> Formatted {
    format_range_in(text, ctx, opts, None)
}

/// Formats the statements `range` touches (`None`: all of `text`).
pub fn format_range_in(
    text: &str,
    ctx: DialectCtx,
    opts: &FormatOptions,
    range: Option<TextRange>,
) -> Formatted {
    let text = text.to_owned();
    let opts = opts.clone();
    let thread = sql_text::stack::spawn_big_stack("fmt-test".into(), move || {
        let ranges = sql_testkit::golden::ide::statements(&text, &ctx);
        let parses: Vec<_> = ranges
            .iter()
            .map(|r| parse_statement(&text[r.clone()], &ctx, ParseMode::Tolerant, Limits::EDITOR))
            .collect();
        let stmts: Vec<ParsedStmt<'_>> = ranges
            .iter()
            .zip(&parses)
            .map(|(r, parse)| ParsedStmt {
                range: TextRange::new(size(r.start), size(r.end)),
                parse,
            })
            .collect();
        let range = range.unwrap_or_else(|| TextRange::up_to(size(text.len())));
        let r = format_range(&text, &stmts, range, &opts, &ctx);
        let skipped = r
            .skipped
            .iter()
            .map(|(range, why)| {
                let i = stmts
                    .iter()
                    .position(|s| s.range == *range)
                    .expect("a skipped range is a statement");
                (i, *why)
            })
            .collect();
        Formatted {
            output: apply(&text, &r.edits),
            skipped,
            edits: r.edits,
        }
    })
    .expect("a thread");
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

pub fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

pub fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, None)
}

pub fn mariadb() -> DialectCtx {
    DialectCtx::new(DialectId::MariaDb, None)
}

/// The Default preset at `width` columns.
pub fn width(width: u16) -> FormatOptions {
    FormatOptions {
        line_width: width,
        ..FormatOptions::default()
    }
}

/// Formats `text` and asserts every statement was formatted, the result is idempotent and
/// passes `verify::check` against the input; returns the output.
pub fn formats(text: &str, ctx: DialectCtx, opts: &FormatOptions) -> String {
    let f = format_in(text, ctx, opts);
    assert_eq!(f.skipped, [], "statements left verbatim in {text:?}");
    let again = format_in(&f.output, ctx, opts);
    assert_eq!(again.output, f.output, "not idempotent");
    let ctx2 = ctx;
    let (a, b) = (text.to_owned(), f.output.clone());
    let ok = sql_text::stack::spawn_big_stack("fmt-check".into(), move || {
        sql_fmt::verify::check(&a, &b, &ctx2, sql_fmt::AllowedChanges::KeywordCaseOnly)
    })
    .expect("a thread")
    .join()
    .expect("no panic");
    assert_eq!(ok, Ok(()), "{text:?} → {:?}", f.output);
    f.output
}
