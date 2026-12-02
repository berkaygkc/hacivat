// ## m5-t42-settings
//! Settings › Lint (M5 Task 42; `design/m5-language` surface 7): the rule table (`sql_lint`'s
//! registry, each rule titled by `lint-<id>.title`, T32 carry), a severity per rule
//! (`lint.rules.<id>`), the fix each rule offers, the SQLite switch of
//! `correctness.missing-group-by` (`lint.missing_group_by_on_sqlite`, R-M5-80; a PO question,
//! on by default) and the project file's note.
//!
//! - **Severity.** The choices are Error, Warning, Info and Off; the rule's own severity is
//!   pressed while the user set none. Choosing the rule's own severity removes its row from the
//!   file (`LintLevel::Default`), so a later build's default reaches it. A hand-edited
//!   `weak_warning` shows as one more choice, Hint, while it is set.
//! - **The project file** (`.hacivat/sql.toml`, R-M5-35) is read by Task 40's lint wiring, as
//!   untrusted library content, and handed here with [`set_project_lint`] for the library of
//!   the script tab in front. Its keys (a rule id, a group or `all`; the most specific wins, as
//!   `sql_lint::LintConfig` reads them) override the user's for that library's scripts, so a
//!   rule it sets shows the file's severity, "set in .hacivat/sql.toml", and no choices; a
//!   notice above the table says how many rules it sets and that Hacivat never writes it.

use hacivat_l10n::{ArgValue, MsgRef, NoArgs, ids};
use hacivat_settings::{LINT_RULE_IDS, LintLevel, Settings};
use hacivat_ui_core::gpui_surface::{App, Global, SharedString};
use sql_lint::{FixSafety, RuleGroup, RuleLevel};
use sql_syntax::Severity;

use super::rows::{Choice, msg, on_off, on_off_choices};
use crate::l10n_global::tr;
use crate::shell::update_settings;

/// The prefix of a rule's row key (`lint.rules.<rule id>`).
pub const RULE_PREFIX: &str = "lint.rules.";
/// The SQLite switch.
pub const SQLITE: &str = "lint.missing_group_by_on_sqlite";

const ERROR: &str = "error";
const WARNING: &str = "warning";
const INFO: &str = "info";
const HINT: &str = "weak_warning";
const OFF: &str = "off";

/// The rule id of row `key`, when it is a rule's row.
pub fn rule_id(key: &str) -> Option<&str> {
    key.strip_prefix(RULE_PREFIX)
        .filter(|id| LINT_RULE_IDS.contains(id))
}

/// A rule's own severity, as its choices store it.
fn default_value(id: &str) -> &'static str {
    match sql_lint::rule_meta(id).map(|m| m.default_severity) {
        Some(Severity::Error) => ERROR,
        Some(Severity::Info) => INFO,
        _ => WARNING,
    }
}

fn level_value(level: LintLevel, id: &str) -> &'static str {
    match level {
        LintLevel::Default => default_value(id),
        LintLevel::Off => OFF,
        LintLevel::Error => ERROR,
        LintLevel::Warning => WARNING,
        LintLevel::WeakWarning => HINT,
        LintLevel::Info => INFO,
    }
}

/// The choices of a lint row (`None`: not a lint row).
pub(super) fn choices(cx: &App, key: &str) -> Option<Vec<Choice>> {
    if key == SQLITE {
        return Some(on_off_choices());
    }
    let id = rule_id(key)?;
    let mut out = vec![
        msg(ERROR, ids::hv::SETTINGS_LINT_ERROR),
        msg(WARNING, ids::hv::SETTINGS_LINT_WARNING),
        msg(INFO, ids::hv::SETTINGS_LINT_INFO),
    ];
    let hint = cx
        .try_global::<crate::AppState>()
        .is_some_and(|s| s.settings.lint.level(id) == LintLevel::WeakWarning);
    if hint {
        out.push(msg(HINT, ids::hv::SETTINGS_LINT_HINT));
    }
    out.push(msg(OFF, ids::hv::SETTINGS_LINT_OFF));
    Some(out)
}

/// The stored value of lint row `key` (`None`: not a lint row).
pub(super) fn current(settings: &Settings, key: &str) -> Option<String> {
    if key == SQLITE {
        return Some(on_off(settings.lint.missing_group_by_on_sqlite));
    }
    let id = rule_id(key)?;
    Some(level_value(settings.lint.level(id), id).to_string())
}

/// Applies `value` to lint row `key`; `false` when `key` is not one.
pub(super) fn apply(cx: &mut App, key: &str, value: &str) -> bool {
    if key == SQLITE {
        let on = value == super::rows::ON;
        update_settings(cx, |s| s.lint.missing_group_by_on_sqlite = on);
        return true;
    }
    let Some(id) = rule_id(key) else {
        return false;
    };
    let level = if value == default_value(id) {
        LintLevel::Default
    } else {
        match value {
            ERROR => LintLevel::Error,
            WARNING => LintLevel::Warning,
            INFO => LintLevel::Info,
            HINT => LintLevel::WeakWarning,
            _ => LintLevel::Off,
        }
    };
    let id = id.to_string();
    update_settings(cx, move |s| match level {
        LintLevel::Default => {
            s.lint.rules.remove(&id);
        }
        level => {
            s.lint.rules.insert(id, level);
        }
    });
    true
}

/// What the fix column says for rule `id` (`None`: the rule offers no fix).
pub(super) fn fix_label(id: &str) -> Option<MsgRef<NoArgs>> {
    match sql_lint::rule_meta(id)?.fix {
        FixSafety::Safe => Some(ids::hv::SETTINGS_LINT_FIX_SAFE),
        FixSafety::Unsafe => Some(ids::hv::SETTINGS_LINT_FIX_UNSAFE),
        FixSafety::None => None,
    }
}

/// The group heading that row `key` starts, when it is the first rule of its group (in `keys`,
/// the rows shown, in order).
pub(super) fn group_heading(keys: &[&str], at: usize) -> Option<MsgRef<NoArgs>> {
    let group = |k: &str| rule_id(k).and_then(sql_lint::rule_meta).map(|m| m.group);
    let this = group(keys.get(at)?)?;
    let before = keys[..at].iter().rev().find_map(|k| group(k));
    (before != Some(this)).then_some(match this {
        RuleGroup::Correctness => ids::hv::SETTINGS_LINT_GROUP_CORRECTNESS,
        RuleGroup::Destructive => ids::hv::SETTINGS_LINT_GROUP_DESTRUCTIVE,
        RuleGroup::Suspicious => ids::hv::SETTINGS_LINT_GROUP_SUSPICIOUS,
        _ => ids::hv::SETTINGS_LINT_GROUP_STYLE,
    })
}

// ---- the project file -------------------------------------------------------------------------

/// The lint levels a script library's project file sets (Task 40 reads the file, R-M5-35).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectLint {
    /// The file's path in the library, as shown (`.hacivat/sql.toml`).
    pub file: SharedString,
    /// The library's name.
    pub library: SharedString,
    /// Its keys: a rule id, a group or `all`, each with its level.
    pub levels: Vec<(String, RuleLevel)>,
}

struct ProjectLintGlobal(Option<ProjectLint>);

impl Global for ProjectLintGlobal {}

/// Hands the page the project file of the library in front (`None`: no library, or its
/// library has no file). Task 40 calls it.
pub fn set_project_lint(project: Option<ProjectLint>, cx: &mut App) {
    cx.set_global(ProjectLintGlobal(project));
    cx.refresh_windows();
}

/// The project file in force, if any.
pub fn project(cx: &App) -> Option<&ProjectLint> {
    cx.try_global::<ProjectLintGlobal>()?.0.as_ref()
}

/// How `key` (a rule id, a group or `all`) covers rule `id`: exactly, through its group, or as
/// `all` (higher is more specific), as `sql_lint::LintConfig` reads a layer.
fn covers(key: &str, id: &str) -> Option<u8> {
    if key == id {
        Some(2)
    } else if key == "all" {
        Some(0)
    } else if id
        .strip_prefix(key)
        .is_some_and(|rest| rest.starts_with('.'))
    {
        Some(1)
    } else {
        None
    }
}

/// The level the project file sets for rule `id`, if it sets one.
pub fn project_level(p: &ProjectLint, id: &str) -> Option<RuleLevel> {
    p.levels
        .iter()
        .filter_map(|(k, v)| covers(k, id).map(|rank| (rank, *v)))
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, v)| v)
}

/// The notice above the table: how many rules the file sets, for which library.
pub(super) fn project_notice(p: &ProjectLint, cx: &App) -> SharedString {
    let n = LINT_RULE_IDS
        .iter()
        .filter(|id| project_level(p, id).is_some())
        .count();
    crate::explorer::live::text(
        cx,
        "hv-settings-lint-project",
        vec![
            ("file", ArgValue::Text(p.file.to_string())),
            ("n", ArgValue::Count(n as u64)),
            ("library", ArgValue::Text(p.library.to_string())),
        ],
    )
}

/// What a rule the file sets shows in place of its choices.
pub(super) fn set_in_text(p: &ProjectLint, level: RuleLevel, cx: &App) -> SharedString {
    let word = tr(
        cx,
        match level {
            RuleLevel::Error => ids::hv::SETTINGS_LINT_ERROR,
            RuleLevel::Warning => ids::hv::SETTINGS_LINT_WARNING,
            RuleLevel::Info => ids::hv::SETTINGS_LINT_INFO,
            RuleLevel::Off => ids::hv::SETTINGS_LINT_OFF,
        },
        NoArgs,
    );
    crate::explorer::live::text(
        cx,
        "hv-settings-lint-set-in",
        vec![
            ("level", ArgValue::Text(word.to_string())),
            ("file", ArgValue::Text(p.file.to_string())),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_follow_the_registry_and_the_settings_ids() {
        let registry: Vec<&str> = sql_lint::rules::registry()
            .iter()
            .map(|r| r.meta().id)
            .collect();
        assert_eq!(registry, LINT_RULE_IDS);
        let rows: Vec<&str> = super::super::settings_rows()
            .iter()
            .filter_map(|r| rule_id(r.key))
            .collect();
        assert_eq!(rows, LINT_RULE_IDS);
    }

    #[test]
    fn the_most_specific_project_key_wins() {
        let p = ProjectLint {
            file: ".hacivat/sql.toml".into(),
            library: "lib".into(),
            levels: vec![
                ("all".into(), RuleLevel::Info),
                ("destructive".into(), RuleLevel::Off),
                ("destructive.join-without-on".into(), RuleLevel::Error),
            ],
        };
        assert_eq!(
            project_level(&p, "destructive.join-without-on"),
            Some(RuleLevel::Error)
        );
        assert_eq!(
            project_level(&p, "destructive.delete-without-where"),
            Some(RuleLevel::Off)
        );
        assert_eq!(
            project_level(&p, "style.identifier-needs-quoting"),
            Some(RuleLevel::Info)
        );
        // `destructiv` is no group of `destructive.*`.
        let q = ProjectLint {
            levels: vec![("destructiv".into(), RuleLevel::Off)],
            ..p
        };
        assert_eq!(project_level(&q, "destructive.join-without-on"), None);
    }
}
