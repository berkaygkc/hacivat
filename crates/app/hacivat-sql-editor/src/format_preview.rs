// ## m5-t42 (named exception: a new module of this crate, ADR 0010 `## m5-t42`)
//! The formatter preview of Settings › Formatting (`design/m5-language` surface 7): a fixed
//! PostgreSQL sample ([`SAMPLE`]: the PO's Q2 example and a three-row `VALUES` list) formatted
//! with the page's options, and its tokens classed for painting.
//!
//! Splitting, parsing and formatting never run on the UI thread (R-M5-25): [`PreviewRunner`]
//! runs each request on a big-stack thread of its own (`PARSER_STACK_BYTES`, as the parse
//! pool's one-off fallback does; a request is one click, never a stream) and answers on a
//! channel. It needs no pool or host, so the Settings page starts none. ## m5-t43-perf: when
//! the app holds the analysis host, the request runs on its parse pool instead.
//! [`format_options`] maps the `[format]` settings (`hacivat-settings`' `FormatSettings`: the
//! preset, then each option the user set) onto `sql_fmt::FormatOptions`; Task 40's commands use
//! the same mapping.

use std::ops::Range;

use futures::channel::oneshot;
use hacivat_settings::{
    CaseStyle, CommaStyle, FormatIndent, FormatPreset, FormatSettings, LogicalOperatorStyle,
};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_fmt::{FormatOptions, Indent, KeywordCase, ParsedStmt, Preset, format_range};
use sql_lexer::{LexState, TokenClass, token_class};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_split::{SplitMode, SplitStart};
use sql_text::{TextRange, TextSize};

/// The sample the preview formats (PostgreSQL), as a user might type it: one line per
/// statement, keywords in lower case.
pub const SAMPLE: &str = "select c.full_name, count(*) as orders from customers c join orders o \
on o.customer_id = c.id where c.city = 'İzmir' and o.created_at > now() - interval '30 days' \
group by c.full_name;\n\
insert into cities (id, name, plate) values (35, 'İzmir', '35'), (6, 'Ankara', '06'), \
(34, 'İstanbul', '34');\n";

/// The formatter's options for the `[format]` settings: the preset's, then every option the
/// user set (`None` keeps the preset's value).
pub fn format_options(s: &FormatSettings) -> FormatOptions {
    let mut o = FormatOptions::preset(match s.preset {
        FormatPreset::Default => Preset::Default,
        FormatPreset::Compact => Preset::Compact,
        FormatPreset::Aligned => Preset::Aligned,
    });
    let case = |c: CaseStyle| match c {
        CaseStyle::Upper => KeywordCase::Upper,
        CaseStyle::Lower => KeywordCase::Lower,
        CaseStyle::Preserve => KeywordCase::Preserve,
    };
    if let Some(w) = s.line_width {
        o.line_width = w.get();
    }
    if let Some(i) = s.indent {
        o.indent = match i {
            FormatIndent::Spaces(n) => Indent::Spaces(n.get()),
            FormatIndent::Tab => Indent::Tab,
        };
    }
    if let Some(c) = s.keyword_case {
        o.keyword_case = case(c);
    }
    if let Some(c) = s.type_case {
        o.type_case = case(c);
    }
    if let Some(c) = s.function_case {
        o.function_case = case(c);
    }
    if let Some(c) = s.literal_case {
        o.literal_case = Some(case(c));
    }
    // `identifier_case`: `Preserve` is the only value (v1 never re-cases a name).
    if let Some(c) = s.comma {
        o.comma = match c {
            CommaStyle::Trailing => sql_fmt::CommaStyle::Trailing,
            CommaStyle::Leading => sql_fmt::CommaStyle::Leading,
        };
    }
    if let Some(l) = s.logical_operator {
        o.logical_operator = match l {
            LogicalOperatorStyle::Before => sql_fmt::LogicalOperatorStyle::Before,
            LogicalOperatorStyle::After => sql_fmt::LogicalOperatorStyle::After,
        };
    }
    let flags = [
        (s.align_aliases, &mut o.align_aliases),
        (s.align_column_defs, &mut o.align_column_defs),
        (s.align_assignments, &mut o.align_assignments),
        (s.values_matrix, &mut o.values_matrix),
        (s.semicolon_newline, &mut o.semicolon_newline),
        (s.final_newline, &mut o.final_newline),
    ];
    for (set, field) in flags {
        if let Some(v) = set {
            *field = v;
        }
    }
    if let Some(n) = s.blank_lines_between_statements {
        o.blank_lines_between_statements = n.get();
    }
    o
}

/// How a piece of the preview is painted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewClass {
    Keyword,
    String,
    Number,
    Comment,
    Plain,
}

/// The formatted sample and its painted pieces (byte ranges of `text`, in order, tiling it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub text: String,
    pub spans: Vec<(Range<usize>, PreviewClass)>,
    /// Statements the formatter left as written (0 for the shipped sample).
    pub skipped: usize,
}

/// Formats the preview off the calling thread, each request on a big-stack thread of its own.
#[derive(Debug, Default)]
pub struct PreviewRunner;

impl PreviewRunner {
    pub fn new() -> Self {
        PreviewRunner
    }

    /// [`SAMPLE`] formatted with `opts`. The answer arrives on the receiver; it is cancelled
    /// (never answered) when the thread could not start or the job panicked.
    pub fn format(&self, opts: FormatOptions) -> oneshot::Receiver<Preview> {
        self.run(move || preview(SAMPLE, &opts))
    }

    // ## m5-t42 fix round 1 (M4)
    /// Runs `job` on a big-stack thread of its own and answers its preview; the receiver is
    /// cancelled when the thread could not start or `job` panicked (the app's tests make it
    /// panic to check the "preview unavailable" path).
    pub fn run(
        &self,
        job: impl FnOnce() -> Preview + Send + 'static,
    ) -> oneshot::Receiver<Preview> {
        let (tx, rx) = oneshot::channel();
        let job = move || {
            let _ = tx.send(job());
        };
        // ## m5-t43-perf (the `## m5-t42` deviation 5 carry): on the analysis host's parse pool
        // when the app holds one (`AnalysisHost::current`, which never starts a host, so a
        // Settings page alone still starts none); else a big-stack thread of its own. A job
        // that panics drops `tx` either way (the pool's workers catch it): the receiver is
        // cancelled.
        match crate::host::AnalysisHost::current() {
            Some(host) => {
                let _ = host.pool().spawn(Box::new(job));
            }
            None => {
                let _ = sql_text::stack::spawn_big_stack("hacivat-format-preview".into(), job);
            }
        }
        rx
    }
}

fn size(n: usize) -> TextSize {
    TextSize::try_from(n).unwrap_or(TextSize::from(u32::MAX))
}

/// `text` formatted with `opts` on PostgreSQL, split as the editor splits it (psql), each
/// statement parsed Tolerant as the worker does. On a big stack only.
pub fn preview(text: &str, opts: &FormatOptions) -> Preview {
    debug_assert!(sql_text::stack::on_big_stack());
    let ctx = DialectCtx::new(DialectId::Postgres, None);
    let split = sql_split::split_from(
        text,
        &ctx,
        ClientFlavor::Psql,
        SplitMode::Editor,
        &SplitStart::default(),
    );
    let ranges: Vec<Range<usize>> = split
        .statements()
        .map(|s| usize::from(s.strict.start())..usize::from(s.strict.end()))
        .collect();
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
    let result = format_range(text, &stmts, TextRange::up_to(size(text.len())), opts, &ctx);
    let mut out = text.to_owned();
    // `format_range`'s edits are in order and never touch: applied from the last.
    for e in result.edits.iter().rev() {
        if e.apply(&mut out).is_err() {
            // An edit outside the text cannot come from `format_range`; show the sample as is.
            out = text.to_owned();
            break;
        }
    }
    let spans = classes(&out, &ctx);
    Preview {
        text: out,
        spans,
        skipped: result.skipped.len(),
    }
}

/// `text`'s tokens as painted pieces, neighbours of one class merged.
fn classes(text: &str, ctx: &DialectCtx) -> Vec<(Range<usize>, PreviewClass)> {
    let profile = crate::highlight::profile(ctx);
    let lexed = sql_lexer::lex(text, profile, ctx.modes, &LexState::Initial);
    let mut out: Vec<(Range<usize>, PreviewClass)> = Vec::new();
    for i in 0..lexed.len() {
        let r = lexed.range(i);
        let r = usize::from(r.start())..usize::from(r.end());
        let class = match token_class(lexed.kind(i), lexed.flags(i), lexed.keyword(i)) {
            TokenClass::Keyword => PreviewClass::Keyword,
            TokenClass::String | TokenClass::DollarTag => PreviewClass::String,
            TokenClass::Number => PreviewClass::Number,
            TokenClass::Comment => PreviewClass::Comment,
            _ => PreviewClass::Plain,
        };
        match out.last_mut() {
            Some((last, c)) if *c == class && last.end == r.start => last.end = r.end,
            _ => out.push((r, class)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hacivat_settings::{FormatSettings, LineWidth};

    fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
        sql_text::stack::spawn_big_stack("preview-test".into(), f)
            .expect("a thread")
            .join()
            .expect("no panic")
    }

    #[test]
    fn the_sample_formats_whole_with_every_preset() {
        for preset in [
            FormatPreset::Default,
            FormatPreset::Compact,
            FormatPreset::Aligned,
        ] {
            let opts = format_options(&FormatSettings {
                preset,
                ..FormatSettings::default()
            });
            let p = on_big_stack(move || preview(SAMPLE, &opts));
            assert_eq!(p.skipped, 0, "{preset:?}: {}", p.text);
            assert!(p.text.starts_with("SELECT"), "{preset:?}: {}", p.text);
            assert!(p.text.contains("'İzmir'"), "{}", p.text);
            assert!(p.text.lines().count() > 2, "{}", p.text);
            // The pieces tile the text.
            let mut at = 0;
            for (r, _) in &p.spans {
                assert_eq!(r.start, at);
                at = r.end;
            }
            assert_eq!(at, p.text.len());
            assert!(
                p.spans.iter().any(|(r, c)| {
                    *c == PreviewClass::Keyword && &p.text[r.clone()] == "SELECT"
                })
            );
            assert!(
                p.spans
                    .iter()
                    .any(|(r, c)| *c == PreviewClass::String && &p.text[r.clone()] == "'Ankara'")
            );
        }
    }

    #[test]
    fn the_settings_reach_the_options() {
        let s = FormatSettings {
            keyword_case: Some(CaseStyle::Lower),
            line_width: LineWidth::new(40),
            comma: Some(CommaStyle::Leading),
            indent: Some(FormatIndent::Tab),
            ..FormatSettings::default()
        };
        let o = format_options(&s);
        assert_eq!(o.keyword_case, KeywordCase::Lower);
        assert_eq!(o.line_width, 40);
        assert_eq!(o.comma, sql_fmt::CommaStyle::Leading);
        assert_eq!(o.indent, Indent::Tab);
        // Unset: the preset's.
        assert_eq!(
            format_options(&FormatSettings::default()),
            FormatOptions::default()
        );
        let p = on_big_stack(move || preview(SAMPLE, &o));
        assert!(p.text.starts_with("select"), "{}", p.text);
        assert!(
            p.text.contains("\n\t, count(*)") || p.text.contains("\n, count(*)"),
            "{}",
            p.text
        );
    }

    #[test]
    fn the_runner_answers_off_the_calling_thread() {
        let runner = PreviewRunner::new();
        let rx = runner.format(FormatOptions::default());
        let p = futures::executor::block_on(rx).expect("an answer");
        assert!(p.text.starts_with("SELECT"));
        // ## m5-t42 fix round 1 (M4): a job that panics answers nothing (the receiver is
        // cancelled), it never hangs.
        let rx = runner.run(|| panic!("a failing preview job"));
        assert!(futures::executor::block_on(rx).is_err());
    }

    // ## m5-t43-perf
    /// With the app's host held, a preview runs on its parse pool (a `hacivat-parse-*`
    /// thread), answers, and a panicking job still cancels the receiver and leaves the pool
    /// working.
    #[test]
    fn the_runner_uses_the_hosts_pool_when_the_app_holds_one() {
        let host = crate::host::AnalysisHost::shared();
        let runner = PreviewRunner::new();
        let rx = runner.run(|| Preview {
            text: std::thread::current().name().unwrap_or("").to_owned(),
            spans: Vec::new(),
            skipped: 0,
        });
        let name = futures::executor::block_on(rx).expect("an answer").text;
        assert!(name.starts_with("hacivat-parse-"), "{name}");
        let rx = runner.run(|| panic!("a failing preview job"));
        assert!(futures::executor::block_on(rx).is_err());
        let p = futures::executor::block_on(runner.format(FormatOptions::default()))
            .expect("the pool still answers");
        assert!(p.text.starts_with("SELECT"));
        drop(host);
    }
}
