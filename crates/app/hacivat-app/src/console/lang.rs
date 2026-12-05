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
//!   ## m5-t39x: the items are the service's `LanguageService::diagnostics` (its
//!   `editor_diagnostics`: the one-click fixes of `fix_ids` filled, so the hover card and the
//!   Problems list offer Apply fix for exactly those), rendered by [`AppPresenter`].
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
use std::rc::Rc;
use std::sync::Arc;

use hacivat_exec::UnitStatus;
use hacivat_exec::status::UnitStatusEntry;
use hacivat_l10n::{ArgValue, L10n};
use hacivat_proto::DbmsKind;
use hacivat_session::session::{RunId, SessionId};
use hacivat_sql_editor::{
    DiagRead, ExecEngine, ExecFailure, Presenter, ServerPosition, error_range,
};
use hacivat_ui_core::gpui_surface::{App, Entity, Global, SharedString};
use hacivat_ui_editor::{
    DiagSource, DiagnosticsPush, DocId, EditorDiagnostic, EditorView, HoverContent, HoverPart,
    HoverRow, LanguageService, Severity,
};
use smallvec::SmallVec;
use sql_dialect::DialectId;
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
    // ## m5-t39x: the presenter renders diagnostics too, from the service's
    // `LanguageService::diagnostics` (no `cx` there): it holds the app's `L10n`, whose runtime
    // a language switch swaps in place.
    service.set_presenter(Rc::new(AppPresenter {
        l10n: cx.try_global::<L10nGlobal>().map(|g| g.l10n.clone()),
    }));
    service.on_diagnostics(doc, Rc::new(move |cx: &mut App| feed(console, cx)));
    // ## m5-t39-fr1 (M2): the Problems tab follows the editor's field.
    cx.observe(editor, move |_, cx| {
        crate::results::problems::editor_changed(console, cx);
    })
    .detach();
}

/// Pushes console `console`'s diagnostics at its editor's version (module docs).
///
/// ## m5-t39x: they are the service's `LanguageService::diagnostics` (its
/// `editor_diagnostics`, rendered by [`AppPresenter`], the one-click fixes filled, the
/// refinement hints added), split by source into the three whole-document pushes.
pub(crate) fn feed(console: ConsoleId, cx: &mut App) {
    let Some(state) = Consoles::get(cx, console) else {
        return;
    };
    let (Some(editor), Some(service)) = (state.editor.clone(), state.service.clone()) else {
        return;
    };
    let (doc, version, len) = {
        let e = editor.read(cx);
        let snap = e.snapshot();
        (e.doc(), snap.version, snap.buffer.len_bytes())
    };
    let items = LanguageService::diagnostics(&*service, doc, version, 0..len);
    let mut pushes: [Vec<EditorDiagnostic>; 3] = Default::default();
    for item in items.iter() {
        let slot = match item.source {
            DiagSource::Semantic | DiagSource::Execution | DiagSource::Safety => 1,
            DiagSource::Lint => 2,
            DiagSource::Parse => 0,
        };
        pushes[slot].push(item.clone());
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
    message_in(cx.try_global::<L10nGlobal>().map(|g| &*g.l10n), id, args)
}

// ## m5-t39x
/// [`message`] with `l10n` (the id itself without one).
fn message_in(l10n: Option<&L10n>, id: &str, args: Vec<(&'static str, ArgValue)>) -> SharedString {
    match l10n {
        Some(l) => l.t_dynamic(id, args).into(),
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
    code_message_in(cx.try_global::<L10nGlobal>().map(|g| &*g.l10n), code, args)
}

// ## m5-t39x
/// [`code_message`] with `l10n`.
fn code_message_in(l10n: Option<&L10n>, code: &str, args: &[DiagArg]) -> SharedString {
    message_in(
        l10n,
        &sql_ide::diagnostics::fluent_id(code),
        fluent_args(code, args),
    )
}

// ## m5-t39x (supersedes `## m5-t39`'s `render`: the service builds the item, fixes included)
/// Renders `d` into `item` (the service's item for it: range, severity, source, fixes): its
/// Fluent message, the SQLite DQS wording (C-M5-10), and the shown code (a lint rule's id, no
/// `lint.` prefix; nothing for the other codes).
fn render(l10n: Option<&L10n>, d: &Diag, read: &DiagRead<'_>, item: &mut EditorDiagnostic) {
    let range = item.range.clone();
    // C-M5-10 (SQLite DQS): a double-quoted word that names no column is read by SQLite as a
    // string constant, so it is not certainly an error.
    // ## m5-t39-fr1 (I1): only a one-part name written as one quoted identifier (`"nope"`); a
    // qualified one (`"t".nope`, `"t"."nope"`) is a column reference whatever its quotes.
    let before = range
        .start
        .checked_sub(1)
        .map(|b| (read.text)(b..range.start))
        .and_then(|t| t.chars().last());
    let dqs = read.dialect.is_some_and(|c| c.id == DialectId::Sqlite)
        && is_sqlite_dqs(&d.code, &(read.text)(range.clone()), before);
    item.message = if dqs {
        item.severity = item.severity.min(Severity::Warning);
        let name = d
            .args
            .first()
            .map(|a| match a {
                DiagArg::Sql(s) => visible_bidi(s).into_owned(),
                other => format!("{other:?}"),
            })
            .unwrap_or_default();
        message_in(
            l10n,
            "hv-diag-sqlite-dqs",
            vec![("name", ArgValue::Text(name))],
        )
    } else {
        code_message_in(l10n, &d.code, &d.args)
    };
    item.code = d
        .code
        .strip_prefix("lint.")
        .map(|rule| SharedString::from(rule.to_string()));
}

// ## m5-t39-fr1 (I1)
/// Whether a SQLite missing-column item over `written` (the item's text; `before`, the
/// character before it) is a double-quoted word SQLite would read as a string (C-M5-10): one
/// name part, written as one quoted identifier, not after a `.`.
pub fn is_sqlite_dqs(code: &str, written: &str, before: Option<char>) -> bool {
    if !matches!(
        code,
        "resolve.missing-column" | "lint.correctness.unknown-column"
    ) || before == Some('.')
    {
        return false;
    }
    let Some(inner) = written.strip_prefix('"').and_then(|w| w.strip_suffix('"')) else {
        return false;
    };
    // Inside, a quote only as a doubled `""`: otherwise the text is several parts.
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '"' && chars.next() != Some('"') {
            return false;
        }
    }
    true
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

/// Renders the service's hover answers and diagnostics (the app's Fluent).
pub(crate) struct AppPresenter {
    // ## m5-t39x
    /// The app's localisation (`None` without one: ids are shown).
    l10n: Option<Arc<L10n>>,
}

impl Presenter for AppPresenter {
    fn hover(&self, _doc: DocId, info: &HoverInfo, cx: &App) -> Option<HoverContent> {
        hover_content(info, cx)
    }

    // ## m5-t39x
    fn diagnostic(&self, _doc: DocId, d: &Diag, read: &DiagRead<'_>, item: &mut EditorDiagnostic) {
        render(self.l10n.as_deref(), d, read, item);
    }

    // ## m5-t39x
    fn missing_semicolon(&self, _doc: DocId) -> SharedString {
        message_in(
            self.l10n.as_deref(),
            "hv-diag-missing-semicolon",
            Vec::new(),
        )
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
    // ## m5-t39-fr1: a PostgreSQL `P` is read in the server's encoding (`SQL_ASCII`: bytes).
    let bytes = server_bytes(console, cx);
    let items = match &entry.status {
        UnitStatus::Failed(view) => {
            let Some(item) = execution_item(console, entry, view, bytes == Some(true), cx) else {
                return;
            };
            if bytes.is_none() && view.doc_offset.is_some() && is_pg(console, cx) {
                ask_server_encoding(console, version, entry.clone(), view.clone(), cx);
            }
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

// ## m5-t39-fr1 (the `## m5-t37-fr1` I3 carry)
/// Each console's PostgreSQL `server_encoding` as far as positions go, for the session it was
/// asked on. ## m5-t39-fr2 (F1): keyed by that session (a rebind to another server asks
/// again), and latched only by a real answer: a refused `SHOW` (25P02 inside a failed
/// transaction, a lost connection) clears the entry, so a later positioned error asks again.
#[derive(Default)]
struct Encodings(HashMap<ConsoleId, (SessionId, Encoding)>);

impl Global for Encodings {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Encoding {
    /// `SHOW server_encoding` sent, no answer yet: characters meanwhile, not asked again.
    Asking,
    /// `P` counts characters (UTF8 and every other encoding but `SQL_ASCII`).
    Chars,
    /// `P` counts bytes (`SQL_ASCII`).
    Bytes,
}

fn session_id(console: ConsoleId, cx: &App) -> Option<SessionId> {
    Some(Consoles::get(cx, console)?.session.as_ref()?.id())
}

/// The entry of `console`'s current session (an entry of an earlier session is none).
fn encoding_of(console: ConsoleId, cx: &App) -> Option<Encoding> {
    let (asked_on, encoding) = *cx.try_global::<Encodings>()?.0.get(&console)?;
    (Some(asked_on) == session_id(console, cx)).then_some(encoding)
}

/// `Some(true)` when the console's current session counts `P` in bytes, `Some(false)` for
/// characters (an answer still on its way included); `None` until asked on this session.
fn server_bytes(console: ConsoleId, cx: &App) -> Option<bool> {
    encoding_of(console, cx).map(|e| e == Encoding::Bytes)
}

/// What [`ask_server_encoding`] holds for `console`'s current session: `"asking"`,
/// `"chars"`, `"bytes"`, or `None` (nothing latched).
#[doc(hidden)]
pub fn server_encoding_state(console: ConsoleId, cx: &App) -> Option<&'static str> {
    encoding_of(console, cx).map(|e| match e {
        Encoding::Asking => "asking",
        Encoding::Chars => "chars",
        Encoding::Bytes => "bytes",
    })
}

fn is_pg(console: ConsoleId, cx: &App) -> bool {
    crate::exec_ui::orchestrator::profile_of(cx, console)
        .is_some_and(|p| engine_of(p.engine) == ExecEngine::Postgres)
}

/// The console's session is asked `SHOW server_encoding` after the first PostgreSQL error
/// with a position (an internal statement, never at connect: most consoles never need it).
/// Under `SQL_ASCII` the error just pushed is placed again with `P` as bytes. An answer
/// without a value keeps characters; a refusal latches nothing (the next positioned error
/// asks again).
fn ask_server_encoding(
    console: ConsoleId,
    version: u64,
    entry: UnitStatusEntry,
    view: hacivat_exec::ErrorView,
    cx: &mut App,
) {
    use hacivat_session::session::{ExecOrigin, Request};
    let Some(session) = crate::exec_ui::orchestrator::live_session(cx, console) else {
        return;
    };
    let asked_on = session.id();
    // Later errors wait for this answer with characters (asked once per answer).
    cx.default_global::<Encodings>()
        .0
        .insert(console, (asked_on, Encoding::Asking));
    let ticket = session.submit(Request::Exec {
        sql: "SHOW server_encoding".to_string(),
        opts: hacivat_driver::ExecOpts::values(1),
        origin: ExecOrigin::Internal { idempotent: true },
    });
    cx.spawn(async move |cx| {
        // `None`: refused (no answer); `Some(None)`: answered without a value.
        let answer = match ticket.reply.await {
            Ok(Ok(summary)) => Some(
                summary
                    .rows
                    .first()
                    .and_then(|r| r.first())
                    .cloned()
                    .flatten(),
            ),
            _ => None,
        };
        cx.update(|cx| {
            let encodings = &mut cx.default_global::<Encodings>().0;
            // Only this ask's own entry moves (a rebind since owns the console's entry).
            if encodings.get(&console) != Some(&(asked_on, Encoding::Asking)) {
                return;
            }
            let Some(value) = answer else {
                encodings.remove(&console);
                return;
            };
            let bytes = value.is_some_and(|v| v.eq_ignore_ascii_case("SQL_ASCII"));
            let encoding = if bytes {
                Encoding::Bytes
            } else {
                Encoding::Chars
            };
            encodings.insert(console, (asked_on, encoding));
            if !bytes {
                return;
            }
            let Some(item) = execution_item(console, &entry, &view, true, cx) else {
                return;
            };
            let Some(editor) = Consoles::get(cx, console).and_then(|s| s.editor.clone()) else {
                return;
            };
            editor.update(cx, |e, cx| {
                e.push_diagnostics(
                    DiagnosticsPush {
                        source: DiagSource::Execution,
                        version,
                        scope: Some(entry.doc_range.clone()),
                        items: vec![item],
                    },
                    cx,
                );
            });
        });
    })
    .detach();
}

/// The execution error of a failed unit (`None` for a refusal that never reached a server:
/// the gutter's mark says those).
fn execution_item(
    console: ConsoleId,
    entry: &UnitStatusEntry,
    view: &hacivat_exec::ErrorView,
    bytes: bool,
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
    // unit's offsets (`hacivat_exec::doc_offset_of`). ## m5-t39-fr1: under `SQL_ASCII` the same
    // `P` counts bytes: it is recovered from the sent text (the characters before the mapped
    // byte, plus one) and read as bytes there.
    let position = match view.doc_offset {
        None => ServerPosition::None,
        Some(at) if bytes && engine == ExecEngine::Postgres => (0..=sent.len())
            .filter(|&b| sent.is_char_boundary(b))
            .find(|&b| map(b) == at)
            .and_then(|b| u32::try_from(sent[..b].chars().count() + 1).ok())
            .map_or(ServerPosition::Doc(at), ServerPosition::Bytes),
        Some(at) => ServerPosition::Doc(at),
    };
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
        // ## m5-t39-fr1 (M5): the code is server text too.
        Some(state) => self::message(
            cx,
            "hv-diag-server-error",
            vec![
                ("sqlstate", ArgValue::Text(visible_bidi(state).into_owned())),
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
            .map(|c| SharedString::from(visible_bidi(c).into_owned())),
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
        // ## m5-t39-fr1 (M5): the whole set.
        for c in ['\u{061C}', '\u{200E}', '\u{200F}']
            .into_iter()
            .chain('\u{202A}'..='\u{202E}')
            .chain('\u{2066}'..='\u{2069}')
        {
            assert_eq!(
                visible_bidi(&format!("a{c}b")),
                format!("a<U+{:04X}>b", u32::from(c)),
                "U+{:04X}",
                u32::from(c)
            );
        }
        // Neighbours that are no controls stay.
        for c in ['\u{200D}', '\u{2028}', '\u{202F}', '\u{206A}'] {
            let t = format!("a{c}b");
            assert_eq!(visible_bidi(&t), t);
        }
        // Letters of right-to-left scripts stay as they are.
        assert_eq!(visible_bidi("שלום"), Cow::Borrowed("שלום"));
    }

    // ## m5-t39-fr1 (I1; C-M5-10)
    #[test]
    fn sqlite_dqs_is_only_a_one_part_quoted_name() {
        let code = "resolve.missing-column";
        assert!(is_sqlite_dqs(code, "\"nope\"", Some(' ')));
        assert!(is_sqlite_dqs(
            "lint.correctness.unknown-column",
            "\"a\"\"b\"",
            Some(' ')
        ));
        assert!(!is_sqlite_dqs(code, "\"t\".nope", Some(' ')));
        assert!(!is_sqlite_dqs(code, "\"t\".\"nope\"", Some(' ')));
        // A last part alone (a range on the column part of a qualified name).
        assert!(!is_sqlite_dqs(code, "\"nope\"", Some('.')));
        assert!(!is_sqlite_dqs(code, "nope", Some(' ')));
        assert!(!is_sqlite_dqs(
            "resolve.missing-relation",
            "\"nope\"",
            Some(' ')
        ));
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
