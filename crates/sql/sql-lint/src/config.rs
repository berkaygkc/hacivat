//! Lint configuration (Task 31): per-rule levels from settings and the project file
//! (`.hacivat/sql.toml`, read as untrusted data by the app, R-M5-35), the per-rule time budget
//! and the server facts a rule needs that the dialect context does not carry.
//!
//! **The active rule set** (`alg/13` SQL-LINT-01 step 1): the rule's default < the user's
//! settings < the project file < the file's `-- hacivat-ignore-all` (applied by
//! [`crate::apply_suppressions`]). One layer's keys are a rule id (`correctness.null-comparison`),
//! a group (`correctness`) or `all`; within a layer the most specific key wins. Between layers
//! the higher layer wins: [`LintConfig::layered`] drops every lower key the higher layer's keys
//! cover, so a project's `correctness = "off"` turns off a rule the user raised to `error`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use sql_safety::Profile;
use sql_syntax::Severity;

use crate::engine::RuleMeta;

/// A rule's level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleLevel {
    Off,
    Info,
    Warning,
    Error,
}

impl RuleLevel {
    /// The level a setting spells (`off`, `info`, `warning`, `error`; ASCII case-insensitive);
    /// `None` for anything else.
    pub fn parse(text: &str) -> Option<RuleLevel> {
        [
            ("off", RuleLevel::Off),
            ("info", RuleLevel::Info),
            ("warning", RuleLevel::Warning),
            ("error", RuleLevel::Error),
        ]
        .into_iter()
        .find(|(name, _)| text.eq_ignore_ascii_case(name))
        .map(|(_, level)| level)
    }

    /// The level of a default severity.
    pub fn of(severity: Severity) -> RuleLevel {
        match severity {
            Severity::Info => RuleLevel::Info,
            Severity::Warning => RuleLevel::Warning,
            Severity::Error => RuleLevel::Error,
        }
    }

    /// The severity it reports at; `None` when off.
    pub fn severity(self) -> Option<Severity> {
        match self {
            RuleLevel::Off => None,
            RuleLevel::Info => Some(Severity::Info),
            RuleLevel::Warning => Some(Severity::Warning),
            RuleLevel::Error => Some(Severity::Error),
        }
    }
}

/// The per-rule-per-statement time budget (`alg/13` SQL-LINT-01 step 3).
pub const RULE_BUDGET: Duration = Duration::from_millis(5);

/// Rule ids, groups or `all` to levels, the time budget and the server facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintConfig {
    /// Keys: a rule id, a group name or `all`; a rule not covered keeps its default.
    pub levels: BTreeMap<Arc<str>, RuleLevel>,
    /// The time one rule may spend on one statement ([`RULE_BUDGET`]); over it, the rule's
    /// findings for that statement are dropped and `meta.rule-budget` says so.
    pub budget: Duration,
    /// MySQL/MariaDB: whether the session's `sql_mode` holds `ONLY_FULL_GROUP_BY` (`None`: not
    /// known, so `correctness.missing-group-by` stays silent there).
    pub only_full_group_by: Option<bool>,
    /// SQLite: whether `correctness.missing-group-by` reports a bare column beside an
    /// aggregate (SQLite defines the query; SQL-LINT-02 lists the rule for every dialect, so on
    /// by default). A PO question (R-M5-80 ruling): one switch to turn it off.
    pub missing_group_by_on_sqlite: bool,
    /// MySQL/MariaDB: whether the session's `sql_mode` is known, so the dialect context's
    /// modes (`PIPES_AS_CONCAT`, `ANSI`, MariaDB `ORACLE`) are the server's (## m5-t31-fr1 I2:
    /// otherwise no fix next to a mode-dependent `||`).
    pub sql_mode_known: bool,
    /// MySQL/MariaDB: whether the session is in strict mode (`STRICT_TRANS_TABLES` or
    /// `STRICT_ALL_TABLES`); `None`: not known (## m5-t31-fr1 I3: a multi-row insert of NULL into
    /// a NOT NULL column is refused only in strict mode).
    pub strict_mode: Option<bool>,
    // ## m5-t32 (R-M5-84)
    /// The connection's policy profile, when the app knows it: `suspicious.read-only-side-effect`
    /// reports only on a read-only one (`None`: silent).
    pub connection_profile: Option<Profile>,
}

impl Default for LintConfig {
    fn default() -> Self {
        LintConfig {
            levels: BTreeMap::new(),
            budget: RULE_BUDGET,
            only_full_group_by: None,
            missing_group_by_on_sqlite: true,
            sql_mode_known: false,
            strict_mode: None,
            connection_profile: None,
        }
    }
}

/// How a key covers a rule id: exactly, through its group, or as `all`.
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

impl LintConfig {
    /// Sets `key` (a rule id, a group or `all`) to `level` in this layer.
    pub fn set(&mut self, key: &str, level: RuleLevel) {
        self.levels.insert(Arc::from(key), level);
    }

    /// `lower` overridden by `higher` (defaults < user < project): every key of `lower` that a
    /// key of `higher` covers is dropped first. The budget and server facts are `higher`'s
    /// where it differs from the default, else `lower`'s.
    pub fn layered(lower: &LintConfig, higher: &LintConfig) -> LintConfig {
        let mut levels: BTreeMap<Arc<str>, RuleLevel> = lower
            .levels
            .iter()
            .filter(|(k, _)| !higher.levels.keys().any(|h| covers(h, k).is_some()))
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        levels.extend(higher.levels.iter().map(|(k, v)| (k.clone(), *v)));
        let base = LintConfig::default();
        LintConfig {
            levels,
            budget: if higher.budget != base.budget {
                higher.budget
            } else {
                lower.budget
            },
            only_full_group_by: higher.only_full_group_by.or(lower.only_full_group_by),
            missing_group_by_on_sqlite: if higher.missing_group_by_on_sqlite
                != base.missing_group_by_on_sqlite
            {
                higher.missing_group_by_on_sqlite
            } else {
                lower.missing_group_by_on_sqlite
            },
            sql_mode_known: higher.sql_mode_known || lower.sql_mode_known,
            strict_mode: higher.strict_mode.or(lower.strict_mode),
            connection_profile: higher.connection_profile.or(lower.connection_profile),
        }
    }

    /// The level of the rule `meta` describes: the most specific key that covers it, else its
    /// default.
    pub fn level_of(&self, meta: &RuleMeta) -> RuleLevel {
        self.levels
            .iter()
            .filter_map(|(k, v)| covers(k, meta.id).map(|rank| (rank, *v)))
            .max_by_key(|(rank, _)| *rank)
            .map_or(RuleLevel::of(meta.default_severity), |(_, v)| v)
    }
}
