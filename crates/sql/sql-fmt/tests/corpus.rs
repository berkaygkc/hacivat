//! M5 Task 10: the FMT corpus rows (`sql-testkit`'s `corpus/datagrip/fmt.toml`, ALG-TEST-01)
//! through `sql_fmt::format_range` (reformat rows) and `sql_fmt::normalize_keywords` (the
//! keyword-case rows, SQL-FMT-03).
//!
//! A row runs once its task (T29, T30) flips it from `pending` to `active`; the flipping task
//! also wires here the options the seam cannot take yet ([`options`]). Until then an active
//! row fails (F31): the seam leaves every statement verbatim and skipped, which fails every
//! row. Text-dump goldens (`corpus/datagrip/fmt/*.sql`) are written with `HACIVAT_BLESS=1`.

use sql_fmt::{FormatOptions, KeywordCase, ParsedStmt, format_range, normalize_keywords};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_testkit::golden::ide::{
    CaseKind, FormatOut, IdeCase, Prepared, check_format, pending, run_active, statements,
};
use sql_text::{TextEdit, TextRange, TextSize};

const FAMILIES: [&str; 1] = ["fmt"];

fn size(n: usize) -> TextSize {
    TextSize::try_from(n).expect("a corpus text is far below 4 GiB")
}

/// `text` with `edits` applied (they do not overlap; applied back to front).
fn apply(text: &str, mut edits: Vec<TextEdit>) -> Result<String, String> {
    edits.sort_by_key(|e| std::cmp::Reverse(e.delete.start()));
    let mut out = text.to_owned();
    for e in &edits {
        e.apply(&mut out)
            .map_err(|m| format!("misaligned edit {m:?}"))?;
    }
    Ok(out)
}

/// The formatter options of a row. An option the seam cannot take yet fails the row.
fn options(p: &Prepared) -> Result<FormatOptions, String> {
    let mut opts = FormatOptions::default();
    for (key, value) in &p.settings {
        match (key.as_str(), value.as_str()) {
            // Task 30 makes `FormatOptions::default()` R-M5-19's Default preset.
            ("format.preset", Some("default")) => {}
            ("format.keyword_case", Some(case)) => opts.keyword_case = keyword_case(case)?,
            _ => return Err(format!("setting {key} = {value} is not wired yet")),
        }
    }
    Ok(opts)
}

fn keyword_case(name: &str) -> Result<KeywordCase, String> {
    Ok(match name {
        "upper" => KeywordCase::Upper,
        "lower" => KeywordCase::Lower,
        "preserve" => KeywordCase::Preserve,
        other => return Err(format!("unknown keyword case {other:?}")),
    })
}

/// Formats `text` as the row asks.
fn format(case: &IdeCase, p: &Prepared, text: &str) -> Result<FormatOut, String> {
    let opts = options(p)?;
    let whole = TextRange::up_to(size(text.len()));
    let ranges = statements(text, &p.ctx);
    if case.kind == CaseKind::KeywordCase {
        let edits = normalize_keywords(text, whole, opts.keyword_case, &p.ctx);
        return Ok(FormatOut {
            output: apply(text, edits)?,
            skipped: Vec::new(),
        });
    }
    let parses: Vec<_> = ranges
        .iter()
        .map(|r| {
            parse_statement(
                &text[r.clone()],
                &p.ctx,
                ParseMode::Tolerant,
                Limits::EDITOR,
            )
        })
        .collect();
    let stmts: Vec<ParsedStmt<'_>> = ranges
        .iter()
        .zip(&parses)
        .map(|(r, parse)| ParsedStmt {
            range: TextRange::new(size(r.start), size(r.end)),
            parse,
        })
        .collect();
    let result = format_range(text, &stmts, whole, &opts, &p.ctx);
    let mut skipped = Vec::new();
    for (range, _reason) in &result.skipped {
        let i = stmts
            .iter()
            .position(|s| s.range == *range)
            .ok_or_else(|| format!("a skipped range {range:?} that is no statement"))?;
        skipped.push(i);
    }
    Ok(FormatOut {
        output: apply(text, result.edits)?,
        skipped,
    })
}

/// `f` on a 16 MiB thread, as every parse runs (R-M5-25).
fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let thread = sql_text::stack::spawn_big_stack("fmt-corpus".into(), f).expect("a thread");
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[test]
fn fmt_cases() {
    let tally = on_big_stack(|| {
        run_active(
            &FAMILIES,
            &[CaseKind::Format, CaseKind::KeywordCase],
            |case, p| {
                let out = format(case, p, &p.text)?;
                check_format(case, p, &out, |again| {
                    format(case, p, again).unwrap_or_else(|e| FormatOut {
                        output: format!("<{e}>"),
                        skipped: Vec::new(),
                    })
                })
            },
        )
    });
    // FMT 15: FMT-15 skipped `dialect:mssql`, 14 run.
    assert_eq!(tally.skipped, 1);
    assert_eq!(tally.divergent, 0);
    assert_eq!(tally.ran + tally.pending, 14);
}

/// The M5 gate: every FMT row is flipped and runs.
#[test]
#[ignore = "M5 gate: no pending FMT row"]
fn no_pending_fmt_rows_at_the_gate() {
    assert_eq!(pending(&FAMILIES), Vec::<String>::new());
}
