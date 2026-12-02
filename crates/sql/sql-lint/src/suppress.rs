//! Suppression comments (Task 31; `alg/13` SQL-LINT-01 steps 1, 2 and 4; the syntax mirrors
//! pgls's `-- pgls-ignore`, re-specified):
//!
//! - `-- hacivat-ignore <name>[, <name>…] [: reason]` on a line of its own silences the next
//!   statement (inside a statement: the rest of it); after code on the same line (trailing),
//!   that line.
//! - `-- hacivat-ignore-start <name>[, …]` … `-- hacivat-ignore-end <name>[, …]`: the text
//!   between them (an unclosed start runs to the end of the text). A start pairs with the first
//!   later end that shares one of its names (exactly, not by group), or the first later end
//!   without names; the end's own names only pair it.
//! - Names are separated by white space and commas; a `:` starts the reason. A names-less
//!   `-ignore-all` means `all`; any other names-less form (`-end` aside) warns
//!   `meta.unknown-rule`.
//! - `-- hacivat-ignore-all <name>[, …]` before the first statement: the whole file (the top of
//!   the active rule set). Anywhere else it does nothing, and says so (unused).
//!
//! A name is a rule id, a group (`correctness`) or `all`. Each name records whether it silenced
//! anything: an unused name warns `meta.unused-suppression`, unless none of the rules it names
//! could run here (a Catalog rule without a snapshot, a rule turned off, a rule for another
//! dialect); a name that is no rule warns `meta.unknown-rule` instead. Only line comments are
//! read (the lexer's comments, so a string that looks like one is text), and `meta.*` notes are
//! never silenced by a comment (their level is a setting like any rule's).

use smallvec::{SmallVec, smallvec};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, lex_profile};
use sql_lexer::{LexState, TokenKind, lex_with_client};
use sql_syntax::{Diag, DiagArg, DiagSource};
use sql_text::{TextRange, TextSize};

use crate::config::LintConfig;
use crate::engine::{RuleGroup, UNKNOWN_RULE, UNUSED_SUPPRESSION, can_run, code_of, is_known_name};
use crate::rules;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Next,
    Start,
    End,
    All,
}

/// One name of one suppression comment.
#[derive(Debug, Clone)]
struct Name {
    text: String,
    range: TextRange,
    used: bool,
}

#[derive(Debug, Clone)]
struct Comment {
    form: Form,
    names: Vec<Name>,
    /// The comment's own range.
    range: TextRange,
    /// Code before it on its line: it silences that line.
    trailing: bool,
    line: TextRange,
}

/// The client whose commands a text of the dialect may hold (as the formatter reads it).
pub(crate) fn client_for(d: DialectId) -> ClientFlavor {
    match d {
        DialectId::Postgres | DialectId::PgWire(_) => ClientFlavor::Psql,
        DialectId::MySql | DialectId::MariaDb => ClientFlavor::MySqlCli,
        _ => ClientFlavor::None,
    }
}

/// The suppression comments of `text`.
fn scan(text: &str, ctx: &DialectCtx) -> Vec<Comment> {
    let Ok(profile) = lex_profile(ctx) else {
        return Vec::new();
    };
    let lexed = lex_with_client(
        text,
        profile,
        ctx.modes,
        &LexState::Initial,
        client_for(ctx.id),
    );
    let mut out = Vec::new();
    for i in 0..lexed.len() {
        if lexed.kind(i) != TokenKind::LineComment {
            continue;
        }
        let range = lexed.range(i);
        let start = usize::from(range.start());
        let body = &text[start..usize::from(range.end())];
        let Some(rest) = body.strip_prefix("--") else {
            continue;
        };
        if let Some(c) = parse_comment(text, start + 2, rest, range) {
            out.push(c);
        }
    }
    out
}

/// One comment's form and names; `None` when it is no suppression. `at` is the offset of
/// `rest` in `text`.
fn parse_comment(text: &str, at: usize, rest: &str, range: TextRange) -> Option<Comment> {
    let lead = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let word = &rest[lead..];
    let (form, after) = [
        ("hacivat-ignore-start", Form::Start),
        ("hacivat-ignore-end", Form::End),
        ("hacivat-ignore-all", Form::All),
        ("hacivat-ignore", Form::Next),
    ]
    .into_iter()
    .find_map(|(prefix, form)| {
        let tail = word.strip_prefix(prefix)?;
        (tail.is_empty() || tail.starts_with([' ', '\t', ':'])).then_some((form, prefix.len()))
    })?;
    let names_at = at + lead + after;
    // ## m5-t31-fr1 (M1): names are separated by white space and commas; a `:` starts the
    // reason.
    let list = &text[names_at..usize::from(range.end())];
    let list = list.split(':').next().unwrap_or_default();
    let mut names = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in list
        .char_indices()
        .chain(std::iter::once((list.len(), ' ')))
    {
        let sep = c.is_whitespace() || c == ',';
        match (sep, start) {
            (false, None) => start = Some(i),
            (true, Some(s0)) => {
                names.push(Name {
                    text: list[s0..i].to_owned(),
                    range: TextRange::new(
                        TextSize::from((names_at + s0) as u32),
                        TextSize::from((names_at + i) as u32),
                    ),
                    used: false,
                });
                start = None;
            }
            _ => {}
        }
    }
    if names.is_empty() && form != Form::End {
        // A names-less `-ignore-all` means every rule; any other names-less form but `-end` names
        // nothing, which `meta.unknown-rule` says (an empty name).
        let directive = TextRange::new(
            TextSize::from((at + lead) as u32),
            TextSize::from(names_at as u32),
        );
        names.push(Name {
            text: if form == Form::All { "all" } else { "" }.to_owned(),
            range: if form == Form::All { directive } else { range },
            used: false,
        });
    }
    let start = usize::from(range.start());
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    let trailing = !text[line_start..start].trim().is_empty();
    Some(Comment {
        form,
        names,
        range,
        trailing,
        line: TextRange::new(
            TextSize::from(line_start as u32),
            TextSize::from(line_end as u32),
        ),
    })
}

/// Whether the suppression name `name` covers the rule `id`.
fn covers(name: &str, id: &str) -> bool {
    name == "all" || name == id || id.strip_prefix(name).is_some_and(|r| r.starts_with('.'))
}

/// `diags` (file offsets) without what the file's suppression comments silence, plus the
/// `meta.unused-suppression` and `meta.unknown-rule` notes. `statements` are the file's
/// statement ranges in order; `has_catalog` says whether Catalog rules could run.
pub fn apply_suppressions(
    text: &str,
    ctx: &DialectCtx,
    cfg: &LintConfig,
    has_catalog: bool,
    statements: &[TextRange],
    diags: Vec<Diag>,
) -> Vec<Diag> {
    let mut comments = scan(text, ctx);
    if comments.is_empty() {
        return diags;
    }
    let first_stmt = statements.first().map(|r| r.start());
    // What each comment silences.
    let regions: Vec<Option<TextRange>> = comments
        .iter()
        .enumerate()
        .map(|(ci, c)| match c.form {
            Form::Next if c.trailing => Some(c.line),
            // Inside a statement (on a line of its own): the rest of that statement.
            Form::Next => match statements.iter().find(|s| s.contains_range(c.range)) {
                Some(s) => Some(TextRange::new(c.range.end(), s.end())),
                None => statements
                    .iter()
                    .find(|s| s.start() >= c.range.end())
                    .copied(),
            },
            Form::All => first_stmt
                .is_none_or(|s| c.range.end() <= s)
                .then(|| TextRange::new(TextSize::from(0), TextSize::from(text.len() as u32))),
            Form::Start => {
                let end = comments[ci + 1..]
                    .iter()
                    .find(|e| {
                        e.form == Form::End
                            && (e.names.is_empty()
                                || e.names
                                    .iter()
                                    .any(|en| c.names.iter().any(|sn| sn.text == en.text)))
                    })
                    .map_or(TextSize::from(text.len() as u32), |e| e.range.start());
                Some(TextRange::new(c.range.end(), end))
            }
            Form::End => None,
        })
        .collect();
    let mut kept = Vec::with_capacity(diags.len());
    'diag: for d in diags {
        let Some(id) = d.code.strip_prefix("lint.") else {
            kept.push(d);
            continue;
        };
        if id.starts_with("meta.") {
            kept.push(d);
            continue;
        }
        for (c, region) in comments.iter_mut().zip(&regions) {
            let Some(region) = region else { continue };
            let inside = match c.form {
                // M7: a trailing comment covers what starts on its line.
                Form::Next if c.trailing => region.contains_inclusive(d.range.start()),
                _ => region.contains_range(d.range),
            };
            if !inside {
                continue;
            }
            if let Some(n) = c.names.iter_mut().find(|n| covers(&n.text, id)) {
                n.used = true;
                continue 'diag;
            }
        }
        kept.push(d);
    }
    // The notes.
    let could_run = |name: &str| {
        rules::registry().iter().any(|r| {
            let m = r.meta();
            m.group != RuleGroup::Meta
                && covers(name, m.id)
                && can_run(m, has_catalog, cfg)
                && r.applies_to(ctx)
        })
    };
    let note = |meta: &'static crate::engine::RuleMeta, n: &Name| -> Option<Diag> {
        let severity = cfg.level_of(meta).severity()?;
        Some(Diag {
            range: n.range,
            severity,
            source: DiagSource::Lint,
            code: code_of(meta.id),
            args: smallvec![DiagArg::Sql(n.text.as_str().into())] as SmallVec<[DiagArg; 2]>,
            fixes: SmallVec::new(),
        })
    };
    for c in &comments {
        for n in &c.names {
            if !is_known_name(&n.text) {
                kept.extend(note(&UNKNOWN_RULE, n));
            } else if c.form != Form::End && !n.used && could_run(&n.text) {
                kept.extend(note(&UNUSED_SUPPRESSION, n));
            }
        }
    }
    kept.sort_by(|a, b| {
        (a.range.start(), a.range.end(), &a.code).cmp(&(b.range.start(), b.range.end(), &b.code))
    });
    kept
}
