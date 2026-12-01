//! Lint configuration (Task 31): per-rule levels from settings and the project file
//! (`.hacivat/sql.toml`, read as untrusted data by the app, R-M5-35).

use std::collections::BTreeMap;
use std::sync::Arc;

/// A rule's level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleLevel {
    Off,
    Info,
    Warning,
    Error,
}

/// Rule ids (`correctness.missing-where`, …) to levels; a rule not listed keeps its default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LintConfig {
    pub levels: BTreeMap<Arc<str>, RuleLevel>,
}
