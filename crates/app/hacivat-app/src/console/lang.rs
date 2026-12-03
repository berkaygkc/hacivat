// ## m5-t39
//! The language service's diagnostics and hover in a console's editor (UI-EDIT-18 app half;
//! ADR 0010 `## m5-t39`).
//!
//! - **Diagnostics.** The service calls the console's listener (`on_diagnostics`, never the
//!   editor's own notifier: the band is not asked) whenever a stage's diagnostics land, the
//!   viewport tier's included (ADR 0010 `## m5-t36-fr2` 7). [`feed`] reads them at the editor's
//!   version, renders each `(code, args)` with Fluent ([`render`]) and pushes them as three
//!   whole-document pushes: syntax (ours and libpg_query's, plus the boundary refinement's
//!   `MissingSemicolonSuspected` hints) as the editor's `Parse` source (R-M5-13's hold),
//!   resolution as `Semantic`, lint as `Lint`. A whole-document push replaces everything its
//!   source had, so items computed under an older catalog never outlive the recomputation
//!   after a refresh.
//! - **Hover.** [`AppPresenter`] renders the service's `HoverInfo` into the card's symbol
//!   part. The card's diagnostic part stays the editor's own (the drawn item at the offset:
//!   the same aggregated diagnostics, and execution errors the service does not know).
//! - **Execution errors** ([`run_started`], [`unit_ended`]): a failed unit's server error is
//!   placed by `hacivat_sql_editor::error_range` and pushed with the unit as its scope (stale on
//!   edit, replaced by the unit's next run, whatever its outcome).
//! - **Machine text is locale-free** (spec §3.4): SQL, names and server messages travel
//!   verbatim; bidirectional control characters in them are drawn as visible `<U+202E>` marks
//!   ([`visible_bidi`]) so they cannot reorder the card or the list.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use hacivat_exec::UnitStatus;
use hacivat_exec::status::UnitStatusEntry;
use hacivat_l10n::ArgValue;
use hacivat_proto::DbmsKind;
use hacivat_session::session::RunId;
use hacivat_sql_editor::{ExecEngine, ExecFailure, Presenter, ServerPosition, error_range};
use hacivat_ui_core::gpui_surface::{App, Entity, Global, SharedString};
use hacivat_ui_editor::{
    DiagSource, DiagnosticsPush, DocId, EditorDiagnostic, EditorView, HoverContent, HoverPart,
    HoverRow, Severity,
};
use smallvec::SmallVec;
use sql_dialect::{DialectCtx, DialectId};
use sql_ide::HoverInfo;
use sql_ide::hover::HoverValue;
use sql_syntax::{Diag, DiagArg};

use crate::console::{ConsoleId, Consoles};
use crate::l10n_global::L10nGlobal;

/// Wires console `console`'s editor to its language service: the hover presenter and the
/// diagnostics listener (`exec_ui::attach`, once per console).
pub(crate) fn attach(console: ConsoleId, editor: &Entity<EditorView>, cx: &mut App) {
    let Some(service) = Consoles::get(cx, console).and_then(|s| s.service.clone()) else {
        return;
    };
    let doc = editor.read(cx).doc();
    service.set_presenter(Rc::new(AppPresenter));
    service.on_diagnostics(doc, Rc::new(move |cx: &mut App| feed(console, cx)));
}

/// Pushes console `console`'s diagnostics at its editor's version (module docs).
pub(crate) fn feed(console: ConsoleId, cx: &mut App) {
    let Some(state) = Consoles::get(cx, console) else {
        return;
    };
    let (Some(editor), Some(service)) = (state.editor.clone(), state.service.clone()) else {
        return;
    };
    let snap = editor.read(cx).snapshot();
    let doc = editor.read(cx).doc();
    let version = snap.version;
    let dialect = service.dialect_of(doc);
    let diags = service.all_diagnostics(doc, version);
    let hints = service.refinement_hints(doc, version);
    let text = |r: Range<usize>| -> String {
        let end = r.end.min(snap.buffer.len_bytes());
        let start = r.start.min(end);
        snap.buffer.slice(start..end).into_owned()
    };
    let mut pushes: [Vec<EditorDiagnostic>; 3] = Default::default();
    for d in diags.iter() {
        let (slot, item) = render(d, dialect.as_ref(), &text, cx);
        pushes[slot].push(item);
    }
    for h in hints {
        pushes[0].push(EditorDiagnostic {
            range: h,
            severity: Severity::Hint,
            source: DiagSource::Parse,
            message: message(cx, "hv-diag-missing-semicolon", Vec::new()),
            code: None,
            fixes: SmallVec::new(),
            stale: false,
        });
    }
    let problems = pushes
        .iter()
        .flatten()
        .filter(|d| d.severity >= Severity::Warning)
        .count();
    let [parse, semantic, lint] = pushes;
    editor.update(cx, |e, cx| {
        for (source, items) in [
            (DiagSource::Parse, parse),
            (DiagSource::Semantic, semantic),
            (DiagSource::Lint, lint),
        ] {
            e.push_diagnostics(
                DiagnosticsPush {
                    source,
                    version,
                    scope: None,
                    items,
                },
                cx,
            );
        }
    });
    crate::results::problems::changed(console, problems, cx);
}

/// Renders `message` id with `args` for the UI.
pub(crate) fn message(cx: &App, id: &str, args: Vec<(&'static str, ArgValue)>) -> SharedString {
    match cx.try_global::<L10nGlobal>() {
        Some(g) => g.l10n.t_dynamic(id, args).into(),
        None => SharedString::from(id.to_string()),
    }
}

/// The Fluent variable names of `code`'s message, in argument order: `sql-ide`'s own codes,
/// its hover codes, and lint's (`sql_lint::rules::message_args`, the 3 `meta.*` notes
/// included).
fn arg_names(code: &str) -> &'static [&'static str] {
    sql_ide::diagnostics::message_args(code)
        .or_else(|| sql_ide::hover::message_args(code))
        .unwrap_or(&[])
}

/// Argument `i` of a message as variable `i` (the T32/T35 carries).
fn fluent_args(code: &str, args: &[DiagArg]) -> Vec<(&'static str, ArgValue)> {
    arg_names(code)
        .iter()
        .zip(args)
        .map(|(name, a)| {
            let v = match a {
                DiagArg::Sql(s) => ArgValue::Text(visible_bidi(s).into_owned()),
                DiagArg::Int(n) => match u64::try_from(*n) {
                    Ok(n) => ArgValue::Count(n),
                    Err(_) => ArgValue::Text(n.to_string()),
                },
                DiagArg::Kind(k) => ArgValue::Text(format!("{k:?}")),
            };
            (*name, v)
        })
        .collect()
}

/// The message of `code` with `args`.
pub(crate) fn code_message(cx: &App, code: &str, args: &[DiagArg]) -> SharedString {
    message(
        cx,
        &sql_ide::diagnostics::fluent_id(code),
        fluent_args(code, args),
    )
}

/// The push slot (0 syntax, 1 semantic, 2 lint) and the editor's item for `d`. `text` reads the
/// document at the editor's version.
fn render(
    d: &Diag,
    dialect: Option<&DialectCtx>,
    text: &dyn Fn(Range<usize>) -> String,
    cx: &App,
) -> (usize, EditorDiagnostic) {
    let range = usize::from(d.range.start())..usize::from(d.range.end());
    let (slot, source) = match d.source {
        sql_syntax::DiagSource::Parse | sql_syntax::DiagSource::PgOracle => (0, DiagSource::Parse),
        sql_syntax::DiagSource::Lint => (2, DiagSource::Lint),
        sql_syntax::DiagSource::Resolve => (1, DiagSource::Semantic),
        sql_syntax::DiagSource::Execution => (1, DiagSource::Execution),
    };
    let mut severity = match d.severity {
        sql_syntax::Severity::Error => Severity::Error,
        sql_syntax::Severity::Warning => Severity::Warning,
        sql_syntax::Severity::Info => Severity::Info,
    };
    // C-M5-10 (SQLite DQS): a double-quoted word that names no column is read by SQLite as a
    // string constant, so it is not certainly an error.
    let dqs = dialect.is_some_and(|c| c.id == DialectId::Sqlite)
        && matches!(
            &*d.code,
            "resolve.missing-column" | "lint.correctness.unknown-column"
        )
        && text(range.clone()).starts_with('"');
    let message = if dqs {
        severity = severity.min(Severity::Warning);
        let name = d
            .args
            .first()
            .map(|a| match a {
                DiagArg::Sql(s) => visible_bidi(s).into_owned(),
                other => format!("{other:?}"),
            })
            .unwrap_or_default();
        self::message(
            cx,
            "hv-diag-sqlite-dqs",
            vec![("name", ArgValue::Text(name))],
        )
    } else {
        code_message(cx, &d.code, &d.args)
    };
    let code = d
        .code
        .strip_prefix("lint.")
        .map(|rule| SharedString::from(rule.to_string()));
    (
        slot,
        EditorDiagnostic {
            range,
            severity,
            source,
            message,
            code,
            // ## m5-t39: Apply fix (`apply_fix`, a verified Safe fix) is Task 40's; none is
            // offered before it can be applied.
            fixes: SmallVec::new(),
            stale: false,
        },
    )
}

/// `s` with every bidirectional control character (embeddings, overrides, isolates, marks)
/// drawn as a visible `<U+XXXX>`, so verbatim SQL, server text and comments cannot reorder the
/// text around them (the `## m5-t35-fr1` carry).
pub fn visible_bidi(s: &str) -> Cow<'_, str> {
    let bidi = |c: char| {
        matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
    };
    if !s.chars().any(bidi) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        if bidi(c) {
            out.push_str(&format!("<U+{:04X}>", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

// ---- hover -------------------------------------------------------------------------------------

/// Renders the service's hover answers (the app's Fluent).
pub(crate) struct AppPresenter;

impl Presenter for AppPresenter {
    fn hover(&self, _doc: DocId, info: &HoverInfo, cx: &App) -> Option<HoverContent> {
        hover_content(info, cx)
    }
}

/// The card for `info`: its symbol part (the module docs say why the diagnostic part is the
/// editor's own). `None` for a card that would only repeat a problem.
pub fn hover_content(info: &HoverInfo, cx: &App) -> Option<HoverContent> {
    if info.kind == sql_ide::hover::HoverKind::Problem {
        return None;
    }
    let mut rows: Vec<HoverRow> = info
        .rows
        .iter()
        .map(|r| {
            let label = code_message(cx, &r.label, &[]);
            let (value, code) = match &r.value {
                HoverValue::Sql(s) => (SharedString::from(visible_bidi(s).into_owned()), true),
                HoverValue::Int(n) => (
                    match u64::try_from(*n) {
                        Ok(n) => message(cx, "hv-hover-number", vec![("n", ArgValue::Count(n))]),
                        Err(_) => SharedString::from(n.to_string()),
                    },
                    false,
                ),
                HoverValue::Msg(m) => (code_message(cx, &m.code, &m.args), false),
            };
            HoverRow { label, value, code }
        })
        .collect();
    let count = info
        .signatures_msg()
        .map(|m| code_message(cx, &m.code, &m.args));
    for (i, sig) in info.signatures.iter().enumerate() {
        let label = if i == 0 {
            count
                .clone()
                .unwrap_or_else(|| message(cx, "hv-hover-signature", Vec::new()))
        } else {
            SharedString::default()
        };
        rows.push(HoverRow {
            label,
            value: SharedString::from(visible_bidi(sig).into_owned()),
            code: true,
        });
    }
    let part = HoverPart {
        severity: None,
        stale: false,
        title: code_message(cx, &info.title.code, &info.title.args),
        rows,
        source: info.source().map(|m| code_message(cx, &m.code, &m.args)),
        verbatim: info
            .comment
            .as_ref()
            .map(|c| SharedString::from(visible_bidi(c).into_owned())),
        action: None,
    };
    let range = usize::from(info.range.start())..usize::from(info.range.end());
    let mut parts = SmallVec::new();
    parts.push(part);
    Some(HoverContent { range, parts })
}

// ---- execution errors --------------------------------------------------------------------------

/// The editor version each run of a console started from (its units' ranges are at it).
#[derive(Default)]
struct Runs {
    started: HashMap<RunId, (ConsoleId, u64)>,
}

impl Global for Runs {}

/// Run `run` of console `console` starts from the editor's `version` (`orchestrator`, named
/// line).
pub(crate) fn run_started(console: ConsoleId, run: RunId, version: u64, cx: &mut App) {
    let runs = &mut cx.default_global::<Runs>().started;
    runs.retain(|_, (c, _)| *c != console);
    runs.insert(run, (console, version));
}

/// The engine `kind` speaks, for error positions.
fn engine_of(kind: DbmsKind) -> ExecEngine {
    match kind {
        DbmsKind::Postgres
        | DbmsKind::Redshift
        | DbmsKind::Cockroach
        | DbmsKind::Yugabyte
        | DbmsKind::Timescale => ExecEngine::Postgres,
        DbmsKind::MySql | DbmsKind::MariaDb => ExecEngine::MySql,
        _ => ExecEngine::Other,
    }
}

/// Unit `entry` of console `console`'s run reached a final status (`exec_ui::marks`, named
/// line): a failure is pushed as its unit's execution error; any other outcome of a unit that
/// ran removes the unit's old one.
pub(crate) fn unit_ended(console: ConsoleId, entry: &UnitStatusEntry, cx: &mut App) {
    let Some(&(_, version)) = cx
        .try_global::<Runs>()
        .and_then(|r| r.started.get(&entry.unit.run))
    else {
        return;
    };
    let items = match &entry.status {
        UnitStatus::Failed(view) => {
            let Some(item) = execution_item(console, entry, view, cx) else {
                return;
            };
            vec![item]
        }
        UnitStatus::Succeeded(_) | UnitStatus::Cancelled | UnitStatus::Suspended { .. } => {
            Vec::new()
        }
        _ => return,
    };
    let Some(editor) = Consoles::get(cx, console).and_then(|s| s.editor.clone()) else {
        return;
    };
    let problems = items.len();
    editor.update(cx, |e, cx| {
        e.push_diagnostics(
            DiagnosticsPush {
                source: DiagSource::Execution,
                version,
                scope: Some(entry.doc_range.clone()),
                items,
            },
            cx,
        );
    });
    crate::results::problems::changed(console, problems, cx);
}

/// The execution error of a failed unit (`None` for a refusal that never reached a server:
/// the gutter's mark says those).
fn execution_item(
    console: ConsoleId,
    entry: &UnitStatusEntry,
    view: &hacivat_exec::ErrorView,
    cx: &App,
) -> Option<EditorDiagnostic> {
    let server = view.server_text.as_deref()?;
    let engine = crate::exec_ui::orchestrator::profile_of(cx, console)
        .map_or(ExecEngine::Other, |p| engine_of(p.engine));
    let unit = entry.doc_range.clone();
    let prepared = crate::exec_ui::orchestrator::prepared_unit(console, entry.unit, cx);
    let (sent, map): (Cow<'_, str>, Box<dyn Fn(usize) -> usize>) = match &prepared {
        Some(p) => {
            let offsets = p.offsets.clone();
            (
                Cow::Owned(p.final_text.to_string()),
                Box::new(move |b| offsets.to_doc(b)),
            )
        }
        None => {
            let start = unit.start;
            (Cow::Owned(String::new()), Box::new(move |b| start + b))
        }
    };
    // `ErrorView::doc_offset` is the server's `P` read as characters and mapped through the
    // unit's offsets (`hacivat_exec::doc_offset_of`). The session does not report
    // `server_encoding` (ADR 0010 `## m5-t39`: a `SQL_ASCII` server's `P` counts bytes).
    let position = view
        .doc_offset
        .map_or(ServerPosition::None, ServerPosition::Doc);
    let range = error_range(&ExecFailure {
        engine,
        unit,
        sent: &sent,
        to_doc: &map,
        position,
        message: server,
    });
    let text = visible_bidi(server).into_owned();
    let message = match view.code.as_deref() {
        Some(state) => self::message(
            cx,
            "hv-diag-server-error",
            vec![
                ("sqlstate", ArgValue::Text(state.to_string())),
                ("message", ArgValue::Text(text)),
            ],
        ),
        None => self::message(
            cx,
            "hv-diag-server-error-plain",
            vec![("message", ArgValue::Text(text))],
        ),
    };
    Some(EditorDiagnostic {
        range,
        severity: Severity::Error,
        source: DiagSource::Execution,
        message,
        code: view
            .code
            .as_deref()
            .map(|c| SharedString::from(c.to_string())),
        fixes: SmallVec::new(),
        stale: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bidi_controls_are_drawn_visibly() {
        assert_eq!(visible_bidi("users"), Cow::Borrowed("users"));
        assert_eq!(
            visible_bidi("a\u{202E}cba\u{202C}b"),
            "a<U+202E>cba<U+202C>b"
        );
        assert_eq!(visible_bidi("\u{2067}x\u{2069}"), "<U+2067>x<U+2069>");
        assert_eq!(visible_bidi("\u{200F}"), "<U+200F>");
        // Letters of right-to-left scripts stay as they are.
        assert_eq!(visible_bidi("שלום"), Cow::Borrowed("שלום"));
    }

    #[test]
    fn lint_meta_notes_take_their_argument_names() {
        assert_eq!(arg_names("lint.meta.unknown-rule"), ["name"]);
        assert_eq!(arg_names("lint.meta.rule-budget"), ["rule"]);
        assert_eq!(
            arg_names("lint.correctness.ambiguous-column"),
            ["name", "count"]
        );
        assert_eq!(arg_names("parse.pg-oracle"), ["detail"]);
        assert_eq!(arg_names("hover.signatures"), ["shown", "total"]);
        let args = fluent_args(
            "lint.correctness.ambiguous-column",
            &[DiagArg::Sql("id".into()), DiagArg::Int(2)],
        );
        assert_eq!(
            args,
            vec![
                ("name", ArgValue::Text("id".into())),
                ("count", ArgValue::Count(2))
            ]
        );
    }
}
