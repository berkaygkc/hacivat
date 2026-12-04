// ## m5-t01b-seams
//! Lint configuration (Task 40): Settings rows and a library's `.hacivat/sql.toml`, read
//! only, as untrusted library content (R-M5-35; never written).
// ## m5-t40-lint-config
//!
//! **Layers** (`alg/13` SQL-LINT-01 step 1; `sql_lint::LintConfig::layered`): each rule's
//! default < the user's settings ([`user_layer`]: `lint.rules` and
//! `lint.missing_group_by_on_sqlite`) < the library's project file ([`ProjectLintFile`], for a
//! script of that library only) < the file's own `-- hacivat-ignore-all` (the engine's). The
//! session's facts ([`SessionFacts`]: `sql_mode`, the connection's policy profile) are not
//! levels: [`lint_config`] sets them on the result, so neither layer can change them.
//!
//! **The project file** (R-M5-35) is read through `hacivat-scripts`
//! (`manifest::read_project_lint`: directory handles, no link followed, at most 64 KiB, never a
//! dataless file) and parsed here with a fixed schema:
//!
//! ```toml
//! [lint.rules]
//! all = "warning"                       # every rule
//! correctness = "error"                 # a group
//! "style.identifier-needs-quoting" = "off"   # a rule (a quoted key)
//! ```
//!
//! Keys are a rule id, a group or `all`; values `off`, `info`, `warning`, `error` (and
//! `weak_warning`, read as `info` as the settings do). Nothing else is read: an unknown table,
//! key or value is left out with a [`ProjectDiag`] (names escaped and cut, never a value), so
//! the file can set no path, no safety, read-only or connection setting, and no session fact.

use std::sync::Arc;

use hacivat_settings::{LintLevel, LintSettings};
use sql_dialect::DialectId;
use sql_lint::{LintConfig, RuleLevel, rule_ids};
use sql_safety::Profile;

/// The largest project file parsed (as the manifest, `MANIFEST_MAX_BYTES`).
pub const PROJECT_FILE_MAX_BYTES: usize = hacivat_scripts::manifest::MANIFEST_MAX_BYTES;
/// The most diagnostics one project file gives (the rest are counted).
pub const MAX_PROJECT_DIAGS: usize = 32;
/// How much of an unknown key a diagnostic keeps, in characters.
const KEY_SHOWN_CHARS: usize = 64;
/// The deepest table nesting a project file needs (`lint.rules.<group>.<rule>` as dotted keys).
const MAX_NESTING: usize = 8;

/// The user's layer: `lint.rules` (each row the user set; `Default` rows are absent) and
/// `lint.missing_group_by_on_sqlite` (ADR 0010 `## m5-t42-fr1`'s carry). `weak_warning` is
/// read as `Info`, the nearest level `sql_lint` has.
pub fn user_layer(s: &LintSettings) -> LintConfig {
    let mut cfg = LintConfig {
        missing_group_by_on_sqlite: s.missing_group_by_on_sqlite,
        ..LintConfig::default()
    };
    for (rule, level) in &s.rules {
        if let Some(level) = level_of_setting(*level) {
            cfg.set(rule, level);
        }
    }
    cfg
}

/// The level a `lint.rules` row sets (`None`: the rule's own default).
pub fn level_of_setting(level: LintLevel) -> Option<RuleLevel> {
    match level {
        LintLevel::Default => None,
        LintLevel::Off => Some(RuleLevel::Off),
        LintLevel::Error => Some(RuleLevel::Error),
        LintLevel::Warning => Some(RuleLevel::Warning),
        LintLevel::WeakWarning | LintLevel::Info => Some(RuleLevel::Info),
    }
}

/// Facts of the console's session the lint reads (ADR 0010 `## m5-t31-fr1` M8, `## m5-t32`'s
/// rule 17): never from a settings layer or the project file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionFacts {
    /// MySQL/MariaDB `@@SESSION.sql_mode` holds `ONLY_FULL_GROUP_BY` (`None`: not known).
    pub only_full_group_by: Option<bool>,
    /// The session's `sql_mode` was read, so the dialect context's modes are the server's.
    pub sql_mode_known: bool,
    /// MySQL/MariaDB strict mode (`STRICT_TRANS_TABLES` or `STRICT_ALL_TABLES`).
    pub strict_mode: Option<bool>,
    /// The connection's policy profile (`None`: no connection, or not known).
    pub connection_profile: Option<Profile>,
}

impl SessionFacts {
    /// The facts a MySQL/MariaDB `sql_mode` value gives (its comma-separated words, ASCII
    /// case-insensitive). Any other dialect: no `sql_mode` facts.
    pub fn from_sql_mode(dialect: DialectId, sql_mode: &str) -> SessionFacts {
        if !matches!(dialect, DialectId::MySql | DialectId::MariaDb) {
            return SessionFacts::default();
        }
        let has = |word: &str| {
            sql_mode
                .split(',')
                .any(|w| w.trim().eq_ignore_ascii_case(word))
        };
        SessionFacts {
            only_full_group_by: Some(has("ONLY_FULL_GROUP_BY")),
            sql_mode_known: true,
            strict_mode: Some(has("STRICT_TRANS_TABLES") || has("STRICT_ALL_TABLES")),
            connection_profile: None,
        }
    }

    /// These facts with the connection's policy profile: a read-only session's (`ReadOnly`,
    /// as Run's gate reads it: it refuses EXPLAIN there too; ## m5-t40-fr1 m1) or a
    /// read-write one's (`Admin`); `None`: no session, nothing known.
    pub fn with_session(self, read_only: Option<bool>) -> SessionFacts {
        SessionFacts {
            connection_profile: read_only.map(|ro| {
                if ro {
                    Profile::ReadOnly
                } else {
                    Profile::Admin
                }
            }),
            ..self
        }
    }
}

/// The configuration a document lints with: `user` under `project` (when the document is a
/// script of a library with a project file), with the session's facts set last.
pub fn lint_config(
    user: &LintConfig,
    project: Option<&LintConfig>,
    facts: &SessionFacts,
) -> LintConfig {
    let mut cfg = match project {
        Some(p) => LintConfig::layered(user, p),
        None => user.clone(),
    };
    cfg.only_full_group_by = facts.only_full_group_by;
    cfg.sql_mode_known = facts.sql_mode_known;
    cfg.strict_mode = facts.strict_mode;
    cfg.connection_profile = facts.connection_profile;
    cfg
}

/// Why part of a project file was not read (shown escaped; never a value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectDiag {
    /// The file could not be read safely (a link, not a file, too large, unreadable).
    Unreadable(hacivat_scripts::manifest::Diag),
    TooLarge,
    NotUtf8,
    /// Tables nested deeper than the schema needs; not parsed.
    TooDeep,
    InvalidToml,
    /// A key outside `[lint.rules]` (a table or a key the schema does not have).
    UnknownKey(String),
    /// A `[lint.rules]` key that names no rule, group or `all`.
    UnknownRule(String),
    /// A `[lint.rules]` value that is no level.
    BadLevel(String),
    /// How many more diagnostics there were.
    More(usize),
}

/// What a project file sets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectLintFile {
    /// Its keys (a rule id, a group or `all`), each with its level, in file order.
    pub levels: Vec<(String, RuleLevel)>,
    pub diags: Vec<ProjectDiag>,
}

impl ProjectLintFile {
    /// The project layer ([`LintConfig::levels`] only).
    pub fn layer(&self) -> LintConfig {
        let mut cfg = LintConfig::default();
        for (key, level) in &self.levels {
            cfg.set(key, *level);
        }
        cfg
    }

    fn diag(&mut self, d: ProjectDiag) {
        self.diags.push(d);
    }

    fn finish(mut self) -> Self {
        if self.diags.len() > MAX_PROJECT_DIAGS {
            let more = self.diags.len() - MAX_PROJECT_DIAGS;
            self.diags.truncate(MAX_PROJECT_DIAGS);
            self.diags.push(ProjectDiag::More(more));
        }
        self
    }
}

/// Reads `<library_dir>/.hacivat/sql.toml` (`None`: the library has no such file). Blocking
/// file I/O: never on the UI thread.
pub fn read_project_file(library_dir: &std::path::Path) -> Option<ProjectLintFile> {
    match hacivat_scripts::manifest::read_project_lint(library_dir) {
        Ok(None) => None,
        Ok(Some(bytes)) => Some(parse_project_file(&bytes)),
        Err(d) => Some(ProjectLintFile {
            levels: Vec::new(),
            diags: vec![ProjectDiag::Unreadable(d)],
        }),
    }
}

/// Parses a project file's bytes with the fixed schema (module docs). Never panics.
pub fn parse_project_file(bytes: &[u8]) -> ProjectLintFile {
    let mut out = ProjectLintFile::default();
    if bytes.len() > PROJECT_FILE_MAX_BYTES {
        out.diag(ProjectDiag::TooLarge);
        return out;
    }
    let bytes = bytes.strip_prefix("\u{FEFF}".as_bytes()).unwrap_or(bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        out.diag(ProjectDiag::NotUtf8);
        return out;
    };
    // ## m5-t40-fr1 (m3): the manifest's scanner (multi-line strings, comments, a BOM).
    if hacivat_scripts::manifest::nesting_depth(text) > MAX_NESTING {
        out.diag(ProjectDiag::TooDeep);
        return out;
    }
    let Ok(table) = text.parse::<toml::Table>() else {
        out.diag(ProjectDiag::InvalidToml);
        return out;
    };
    for (key, value) in &table {
        if key != "lint" {
            out.diag(ProjectDiag::UnknownKey(shown(key)));
            continue;
        }
        let toml::Value::Table(lint) = value else {
            out.diag(ProjectDiag::UnknownKey(shown(key)));
            continue;
        };
        for (k, v) in lint {
            match (k.as_str(), v) {
                ("rules", toml::Value::Table(rules)) => read_rules(&mut out, "", rules),
                _ => out.diag(ProjectDiag::UnknownKey(shown(&format!("lint.{k}")))),
            }
        }
    }
    out.finish()
}

/// The `[lint.rules]` rows under `prefix` (dotted keys make nested tables).
fn read_rules(out: &mut ProjectLintFile, prefix: &str, rules: &toml::Table) {
    for (k, v) in rules {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match v {
            toml::Value::Table(t) => read_rules(out, &key, t),
            toml::Value::String(s) => {
                if !known_name(&key) {
                    out.diag(ProjectDiag::UnknownRule(shown(&key)));
                    continue;
                }
                match project_level(s) {
                    Some(level) => out.levels.push((key, level)),
                    None => out.diag(ProjectDiag::BadLevel(shown(&key))),
                }
            }
            _ => out.diag(ProjectDiag::BadLevel(shown(&key))),
        }
    }
}

/// A project file's level word (ASCII case-insensitive).
fn project_level(word: &str) -> Option<RuleLevel> {
    if word.eq_ignore_ascii_case("weak_warning") {
        return Some(RuleLevel::Info);
    }
    RuleLevel::parse(word)
}

/// Whether `name` names a rule, a group of rules or `all` (`sql_lint`'s rule for suppressions
/// and settings).
fn known_name(name: &str) -> bool {
    name == "all"
        || rule_ids()
            .iter()
            .any(|id| *id == name || id.strip_prefix(name).is_some_and(|r| r.starts_with('.')))
}

/// An untrusted key as shown: escaped and cut.
fn shown(key: &str) -> String {
    hacivat_scripts::names::escape_untrusted(key, KEY_SHOWN_CHARS)
}

/// A shared, immutable configuration (what `FileConfig.lint` holds).
pub fn shared(cfg: LintConfig) -> Arc<LintConfig> {
    Arc::new(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_reads_rules_groups_and_all() {
        let f = parse_project_file(
            b"[lint.rules]\nall = \"warning\"\ncorrectness = \"error\"\n\
              \"style.identifier-needs-quoting\" = \"off\"\n\
              suspicious.unused-cte = \"weak_warning\"\n",
        );
        assert!(f.diags.is_empty(), "{:?}", f.diags);
        let mut levels = f.levels.clone();
        levels.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            levels,
            vec![
                ("all".to_owned(), RuleLevel::Warning),
                ("correctness".to_owned(), RuleLevel::Error),
                ("style.identifier-needs-quoting".to_owned(), RuleLevel::Off),
                ("suspicious.unused-cte".to_owned(), RuleLevel::Info),
            ]
        );
    }

    #[test]
    fn unknown_keys_and_values_are_diagnostics_never_levels() {
        let f = parse_project_file(
            b"read_only = true\n[connection]\nhost = \"x\"\n[lint]\nprofile = \"Unrestricted\"\n\
              [lint.rules]\nnot-a-rule = \"off\"\ncorrectness.null-comparison = \"loud\"\n\
              style = 3\n",
        );
        assert!(f.levels.is_empty(), "{:?}", f.levels);
        assert!(
            f.diags
                .contains(&ProjectDiag::UnknownKey("read_only".into()))
        );
        assert!(
            f.diags
                .contains(&ProjectDiag::UnknownKey("connection".into()))
        );
        assert!(
            f.diags
                .contains(&ProjectDiag::UnknownKey("lint.profile".into()))
        );
        assert!(
            f.diags
                .contains(&ProjectDiag::UnknownRule("not-a-rule".into()))
        );
        assert!(
            f.diags
                .contains(&ProjectDiag::BadLevel("correctness.null-comparison".into()))
        );
        assert!(f.diags.contains(&ProjectDiag::BadLevel("style".into())));
    }

    #[test]
    fn hostile_files_are_refused_whole() {
        assert_eq!(
            parse_project_file(&vec![b'#'; PROJECT_FILE_MAX_BYTES + 1]).diags,
            vec![ProjectDiag::TooLarge]
        );
        assert_eq!(
            parse_project_file(b"\xff\xfe").diags,
            vec![ProjectDiag::NotUtf8]
        );
        let deep = format!("x = {}{}", "[".repeat(5_000), "]".repeat(5_000));
        assert_eq!(
            parse_project_file(deep.as_bytes()).diags,
            vec![ProjectDiag::TooDeep]
        );
        assert_eq!(
            parse_project_file(b"[lint.rules\n").diags,
            vec![ProjectDiag::InvalidToml]
        );
        // Diagnostics are bounded; keys are escaped and cut.
        let many: String = (0..100).map(|i| format!("k{i} = 1\n")).collect();
        let f = parse_project_file(many.as_bytes());
        assert_eq!(f.diags.len(), MAX_PROJECT_DIAGS + 1);
        assert_eq!(
            f.diags.last(),
            Some(&ProjectDiag::More(100 - MAX_PROJECT_DIAGS))
        );
        let f = parse_project_file("\"a\u{202E}b\" = 1\n".as_bytes());
        assert_eq!(f.diags, vec![ProjectDiag::UnknownKey("a<U+202E>b".into())]);
    }

    // ## m5-t40-fr1 (m3; the review's probe 3): a nesting hidden after a multi-line string is
    // still counted, so a hostile file never reaches the recursive parser deep, even on a
    // 512 KiB thread (a GCD worker's size).
    #[test]
    fn hidden_nesting_is_refused_on_a_small_stack() {
        let depth = 79;
        let text = format!(
            "[lint.rules]\nx = [ \"\"\"a\n\"\"\", {}{} ]\n",
            "[".repeat(depth),
            "]".repeat(depth)
        );
        let f = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || parse_project_file(text.as_bytes()))
            .unwrap()
            .join()
            .expect("no overflow");
        assert_eq!(f.diags, vec![ProjectDiag::TooDeep]);
    }

    #[test]
    fn the_project_layer_wins_and_facts_come_last() {
        let mut settings = LintSettings::default();
        settings
            .rules
            .insert("correctness.null-comparison".into(), LintLevel::Error);
        settings.rules.insert(
            "style.identifier-needs-quoting".into(),
            LintLevel::WeakWarning,
        );
        settings.missing_group_by_on_sqlite = false;
        let user = user_layer(&settings);
        assert_eq!(
            user.levels.get("style.identifier-needs-quoting").copied(),
            Some(RuleLevel::Info)
        );
        assert!(!user.missing_group_by_on_sqlite);
        let project = parse_project_file(b"[lint.rules]\ncorrectness = \"off\"\n").layer();
        let facts = SessionFacts {
            connection_profile: Some(Profile::ReadOnly),
            ..SessionFacts::from_sql_mode(
                DialectId::MySql,
                "STRICT_TRANS_TABLES,only_full_group_by",
            )
        };
        let cfg = lint_config(&user, Some(&project), &facts);
        // The project's group key drops the user's rule key under it.
        assert_eq!(cfg.levels.get("correctness.null-comparison"), None);
        assert_eq!(cfg.levels.get("correctness").copied(), Some(RuleLevel::Off));
        assert!(!cfg.missing_group_by_on_sqlite);
        assert_eq!(
            (cfg.only_full_group_by, cfg.sql_mode_known, cfg.strict_mode),
            (Some(true), true, Some(true))
        );
        assert_eq!(cfg.connection_profile, Some(Profile::ReadOnly));
        // ## m5-t40-fr1 (I4c): the session's profile mapping.
        assert_eq!(
            SessionFacts::default()
                .with_session(Some(true))
                .connection_profile,
            Some(Profile::ReadOnly)
        );
        assert_eq!(
            SessionFacts::default()
                .with_session(Some(false))
                .connection_profile,
            Some(Profile::Admin)
        );
        assert_eq!(
            SessionFacts::default()
                .with_session(None)
                .connection_profile,
            None
        );
        // Not MySQL: no sql_mode facts.
        assert_eq!(
            SessionFacts::from_sql_mode(DialectId::Postgres, "ONLY_FULL_GROUP_BY"),
            SessionFacts::default()
        );
    }
}
