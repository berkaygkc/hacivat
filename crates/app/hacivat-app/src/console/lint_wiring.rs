// ## m5-t40-lint-config
//! What each console's language service formats and lints with (M5 Task 40; ADR 0010
//! `## m5-t40`):
//!
//! - **`[format]`** (`hacivat_sql_editor::SqlLanguageService::set_format_settings`): the
//!   reformat commands map it with `format_preview::format_options`, as the Settings preview
//!   does.
//! - **Lint** (`set_lint_config`, the host file's `FileConfig.lint`):
//!   `lint_config::lint_config(user, project, facts)` of
//!   - the user's settings (`lint.rules`, `lint.missing_group_by_on_sqlite`);
//!   - for a script tab, its library's `.hacivat/sql.toml` (R-M5-35: read once per tab on the
//!     background executor through `hacivat-scripts`, untrusted, never written), above them;
//!   - the session's facts, set last: the MySQL/MariaDB `sql_mode` the console's context probe
//!     read (`ONLY_FULL_GROUP_BY`, strict mode) and the connection's policy profile
//!     (`ReadOnlyPlusExplain` for a read-only session, `Admin` otherwise; none without a
//!     session).
//! - **The Settings page** (`settings_ui::lint::set_project_lint`): the project file of the
//!   console in front (the last focused editor; `None` for a console of its own).
//!
//! Settings changes reach every console (an `AppState` observer, `install`).

use std::collections::HashMap;

use hacivat_scripts::LibraryId;
use hacivat_sql_editor::lint_config::{
    ProjectLintFile, SessionFacts, lint_config, read_project_file, user_layer,
};
use hacivat_ui_core::gpui_surface::{App, Global, SharedString};

use crate::AppState;
use crate::console::{ConsoleId, Consoles};
use crate::settings_ui::lint::{ProjectLint, set_project_lint};

/// The project file's path in a library, as shown.
const PROJECT_FILE: &str = ".hacivat/sql.toml";

/// A console's lint inputs beside the settings.
#[derive(Debug, Clone, Default)]
struct PerConsole {
    /// The project file read for it (`None`: none, or not read yet).
    project: Option<(ProjectLintFile, SharedString)>,
    facts: SessionFacts,
}

/// Every console's lint inputs (a global).
#[derive(Debug, Default)]
pub(crate) struct LintWiring {
    per: HashMap<ConsoleId, PerConsole>,
}

impl Global for LintWiring {}

/// Settings changes reach every console. Called once from `console::install`.
pub(crate) fn install(cx: &mut App) {
    cx.default_global::<LintWiring>();
    cx.observe_global::<AppState>(|cx| {
        let ids: Vec<ConsoleId> = Consoles::ids(cx);
        for id in ids {
            apply(id, cx);
        }
    })
    .detach();
}

/// A console's editor opened: its format and lint configuration are set now, and a script
/// tab's project file is read (`script`: its library and the connection it is opened under).
pub(crate) fn attach(
    console: ConsoleId,
    script: Option<(LibraryId, Option<hacivat_proto::ProfileId>)>,
    cx: &mut App,
) {
    // The session's facts may have come first (a probe that answered before the editor).
    cx.default_global::<LintWiring>()
        .per
        .entry(console)
        .or_default()
        .project = None;
    apply(console, cx);
    let Some((library, profile)) = script else {
        return;
    };
    let Some((root, name)) = crate::scripts::projection::library_root(library, profile, cx) else {
        return;
    };
    let read = cx
        .background_executor()
        .spawn(async move { read_project_file(&root) });
    cx.spawn(async move |cx| {
        let file = read.await;
        cx.update(|cx| {
            let Some(file) = file else {
                return;
            };
            if !file.diags.is_empty() {
                tracing::info!(
                    diagnostics = file.diags.len(),
                    "project lint file: parts were not read"
                );
            }
            let Some(per) = cx.default_global::<LintWiring>().per.get_mut(&console) else {
                return;
            };
            per.project = Some((file, SharedString::from(name)));
            apply(console, cx);
            if Consoles::focused(cx) == Some(console) {
                front(Some(console), cx);
            }
        });
    })
    .detach();
}

/// The console's context probe started, answered or could not run (`exec_ui::context`):
/// the session's facts are set again. `sql_mode` is the MySQL/MariaDB `@@SESSION.sql_mode` the
/// probe read; it counts only while the console's SQL context is `Known` (the context the
/// probe's answer set), so the facts are unknown from the start of a probe until its answer is
/// set, and stay unknown after an answer with no value (## m5-t40-fr1 I1). `read_only`: the
/// session's state (`None`: no session).
pub(crate) fn on_probe(
    console: ConsoleId,
    sql_mode: Option<&str>,
    read_only: Option<bool>,
    cx: &mut App,
) {
    let known = crate::exec_ui::console_exec(cx, console).and_then(|e| match e.context {
        crate::exec_ui::context::SqlContext::Known(ctx) => Some(ctx.id),
        _ => None,
    });
    let facts = match (known, sql_mode) {
        (Some(dialect), Some(m)) => SessionFacts::from_sql_mode(dialect, m),
        _ => SessionFacts::default(),
    }
    .with_session(read_only);
    cx.default_global::<LintWiring>()
        .per
        .entry(console)
        .or_default()
        .facts = facts;
    apply(console, cx);
}

/// The console in front changed: the Settings page shows its library's project file.
pub(crate) fn front(console: Option<ConsoleId>, cx: &mut App) {
    let project = console
        .and_then(|c| cx.try_global::<LintWiring>()?.per.get(&c).cloned())
        .and_then(|p| p.project)
        .map(|(file, library)| ProjectLint {
            file: SharedString::new_static(PROJECT_FILE),
            library,
            levels: file.levels.clone(),
        });
    let same = crate::settings_ui::lint::project(cx).map(|p| (&p.library, &p.levels))
        == project.as_ref().map(|p| (&p.library, &p.levels));
    if !same {
        set_project_lint(project, cx);
    }
}

/// The console is gone.
pub(crate) fn detach(console: ConsoleId, cx: &mut App) {
    if let Some(w) = cx.try_global::<LintWiring>()
        && w.per.contains_key(&console)
    {
        cx.global_mut::<LintWiring>().per.remove(&console);
    }
}

/// Sets console `console`'s format settings and lint configuration on its service.
fn apply(console: ConsoleId, cx: &mut App) {
    let Some(state) = Consoles::get(cx, console) else {
        return;
    };
    let (Some(service), Some(editor)) = (state.service.clone(), state.editor.clone()) else {
        return;
    };
    let Some(settings) = cx.try_global::<AppState>().map(|s| s.settings.clone()) else {
        return;
    };
    let per = cx
        .try_global::<LintWiring>()
        .and_then(|w| w.per.get(&console).cloned())
        .unwrap_or_default();
    let doc = editor.read(cx).doc();
    service.set_format_settings(settings.format);
    let user = user_layer(&settings.lint);
    let project = per.project.as_ref().map(|(f, _)| f.layer());
    let config = lint_config(&user, project.as_ref(), &per.facts);
    service.set_lint_config(doc, config, cx);
}
