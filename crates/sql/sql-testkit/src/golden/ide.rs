//! The IDE goldens (M5 Task 10, ALG-TEST-01): the COMPL, JOIN, ALIAS, QUAL, INSP and FMT
//! families of `docs/research/datagrip/13-behavioral-test-corpus.md` §3.11–§3.13 as
//! `corpus/datagrip/{compl,join,alias,qual,insp,fmt}.toml`.
//!
//! Clean room (ALG-TEST-01, R-M5-9): a row takes its *scenario* (input, caret, settings) from
//! that Hacivat-authored document and its *expectation* from Hacivat's specs (`alg/12`,
//! `alg/13`, the plan's fixed values, R-M5-19, R-M5-24), never from the document's "Expected
//! hint" column. Its "Observed" column is empty, so `datagrip_observed` stays empty.
//!
//! This crate is below the IDE crates (they dev-depend on it), so it owns the data, the checks
//! and the bookkeeping, and each crate's `tests/corpus.rs` owns the call into its feature:
//! `sql-ide` answers [`CaseKind::Completion`] rows with a [`CompletionOut`], `sql-lint`
//! [`CaseKind::Lint`] rows with a [`LintOut`], `sql-fmt` [`CaseKind::Format`] and
//! [`CaseKind::KeywordCase`] rows with a [`FormatOut`]. [`run_active`] runs every `active` row
//! of the families it is given and fails naming every row that does not hold.
//!
//! A row:
//! - `id` (`COMPL-05`), `kind` (`completion`, `lint`, `format`, `keyword_case`);
//! - `status`: `pending` (runnable, waiting for its feature task), `active` (flipped by that
//!   task: it runs), `skipped` (with `skip`, the reason), `divergent` (registered in
//!   `divergences.toml` with its reason and sources; it does not run);
//! - `flip`: the task that flips a runnable row (`T33a`); the plan lists each task's ids;
//! - `dialect` (default `postgres`), `version` (`major.minor.patch`; default: PostgreSQL
//!   `16.0.0`, the corpus environment of §3.1.1), `mode` (`playground`, the console default
//!   D-055, or `script`), `catalog` (a file of `corpus/catalog/`, without `.json`; default
//!   `seed`, Task 5's seed fixture; `none`: no catalog; format rows take none);
//! - the text: `input` (completion: one `┃` caret), `fixture = "FX-…"` (verbatim from
//!   `corpus/fixtures/`), or `generate` (FMT-13's 1,200-row INSERT);
//! - `settings`: overrides of Task 1c's keys ([`SETTING_KEYS`]);
//! - `expect` ([`IdeExpect`]), `control` (a row whose fail-closed answer is the expected one
//!   names a sibling row, flipped by the same task, that a fail-closed answer fails), `sources`,
//!   `note`.
//!
//! Completion rows record the first labels in order (`top`, up to three: ALG-TEST-01's edge
//! case leaves the order beyond that to ranking tuning, and fewer where `alg/12` does not fix
//! the order; `note` says why), the preselected item and the document after accepting the
//! first item (`inserts`, with `┃` where the caret lands). Lint rows record each diagnostic's
//! rule, severity and range. Format rows record the output: exactly, where the spec fixes it,
//! or as a text-dump golden (`output_golden`) the flipping task writes with `HACIVAT_BLESS=1`
//! and its review checks.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::PathBuf;

use serde::Deserialize;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, KwCategory, keyword_lookup};
use sql_lexer::TokenKind;
use sql_split::SplitMode;

use super::corpus;
use super::markers::{CARET, extract};
use crate::lex::{dialect_ctx, lex_in, texts_of};
use crate::split::fixture;

/// The families of this file, as their file names.
pub const FAMILIES: [&str; 6] = ["compl", "join", "alias", "qual", "insp", "fmt"];

/// The settings a row may override, with the values each takes (Task 1c's keys, R-M5-19,
/// R-M5-24; `completion.custom_aliases`, `completion.suggest_scope` and `connection.read_only`
/// are the inputs of `alg/12` COMPL-03 step 1, COMPL-04 step 2 and `alg/13` LINT-02 row 17).
pub const SETTING_KEYS: &[&str] = &[
    "completion.aliases",
    "completion.join_operand_order",
    "completion.name_heuristics",
    "completion.qualify.database",
    "completion.qualify.schema",
    "completion.qualify.table",
    "completion.custom_aliases",
    "completion.suggest_scope",
    "connection.read_only",
    "format.preset",
    "format.keyword_case",
    "format.comma",
    "format.logical_operator",
    "format.indent",
];

/// Where a row stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Runnable; waits for the task named in `flip`.
    Pending,
    /// Flipped by its task: it runs.
    Active,
    /// Does not run: `skip` says why.
    Skipped,
    /// Hacivat differs on purpose: registered in `divergences.toml`.
    Divergent,
}

/// What a row exercises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseKind {
    /// `sql_ide::completions` at the caret, and the text after accepting an item.
    Completion,
    /// `sql_lint` over every statement.
    Lint,
    /// `sql_fmt::format_range` over the whole text.
    Format,
    /// `sql_fmt::normalize_keywords` (SQL-FMT-03) over the whole text.
    KeywordCase,
}

/// A generated text.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generate {
    /// `insert into numbers(n,h) values (1,'x'),(2,'x'),…;` with this many rows (FMT-13).
    pub insert_values_rows: usize,
}

/// An expected completion item, anywhere in the list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemSpec {
    pub label: String,
    /// The text the item inserts.
    #[serde(default)]
    pub insert: Option<String>,
    /// Whether it is marked as a column of an outer query level (COMPL-15).
    #[serde(default)]
    pub outer: Option<bool>,
}

/// An expected lint diagnostic: its rule, severity and range (the `occurrence`-th, 1-based,
/// occurrence of `at` in the text).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagSpec {
    pub rule: String,
    /// `error`, `warning` or `info` (`alg/13`'s "weak warning").
    pub severity: String,
    pub at: String,
    #[serde(default)]
    pub occurrence: Option<usize>,
}

/// What a row expects. The fields a kind reads are listed by kind; the meta-test refuses the
/// others.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdeExpect {
    // ---- completion ----
    /// The first labels, in order.
    #[serde(default)]
    pub top: Option<Vec<String>>,
    /// The preselected item's label; `""`: nothing preselected.
    #[serde(default)]
    pub preselect: Option<String>,
    /// The label of the item to accept (default: the first item).
    #[serde(default)]
    pub accept: Option<String>,
    /// The text after accepting, with `┃` where the caret lands.
    #[serde(default)]
    pub inserts: Option<String>,
    #[serde(default)]
    pub includes: Vec<String>,
    #[serde(default)]
    pub excludes: Vec<String>,
    /// Every label, in any order.
    #[serde(default)]
    pub exactly: Option<Vec<String>>,
    #[serde(default)]
    pub items: Vec<ItemSpec>,
    /// Item kinds that must not appear (`join`).
    #[serde(default)]
    pub absent_kinds: Vec<String>,
    /// Pairs `[a, b]`: label `a` comes before label `b`.
    #[serde(default)]
    pub order: Vec<[String; 2]>,
    /// No item at all.
    #[serde(default)]
    pub empty: bool,
    // ---- lint ----
    /// The diagnostics of the rules they name, exactly (other rules are not compared).
    #[serde(default)]
    pub diagnostics: Option<Vec<DiagSpec>>,
    /// Rules that must report nothing on the text (fr1, R-M5-57; such a row names a
    /// `control`).
    #[serde(default)]
    pub absent_rules: Vec<String>,
    // ---- format and keyword_case ----
    /// The whole output.
    #[serde(default)]
    pub output: Option<String>,
    /// A text-dump golden under `corpus/datagrip/` (`fmt/FMT-01.sql`).
    #[serde(default)]
    pub output_golden: Option<String>,
    /// The indices of the statements left verbatim.
    #[serde(default)]
    pub skipped: Option<Vec<usize>>,
    /// Formatting the output again changes nothing (SQL-FMT-02 step 6).
    #[serde(default)]
    pub idempotent: bool,
    /// Texts the output carries byte for byte (dollar bodies).
    #[serde(default)]
    pub unchanged: Vec<String>,
    /// No line pads with two spaces after its indentation (no alignment).
    #[serde(default)]
    pub no_padding: bool,
    /// No line is wider than this, in chars (the corpus texts are ASCII or Latin, where chars
    /// are display columns; East Asian widths are `sql-fmt`'s own tests).
    #[serde(default)]
    pub max_width: Option<usize>,
    /// Every reserved word (`KwCategory::Reserved`) of the output is in this case: `upper`
    /// or `lower` (SQL-FMT-01 step 4).
    #[serde(default)]
    pub keyword_case: Option<String>,
    /// Indentation is spaces only and its smallest step is this many (FMT-06).
    #[serde(default)]
    pub indent_unit: Option<usize>,
    /// Some line starts with `,` and none ends with one (FMT-04, leading commas).
    #[serde(default)]
    pub leading_commas: bool,
    /// No line starts with `AND`/`OR`; a broken chain ends its lines with them (FMT-05).
    #[serde(default)]
    pub operators_after: bool,
    /// Between two statements exactly one blank line (R-M5-19 Default).
    #[serde(default)]
    pub one_blank_line_between_statements: bool,
}

/// One row.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdeCase {
    pub id: String,
    pub kind: CaseKind,
    pub status: Status,
    #[serde(default)]
    pub flip: Option<String>,
    #[serde(default)]
    pub skip: Option<String>,
    #[serde(default)]
    pub dialect: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub catalog: Option<String>,
    #[serde(default)]
    pub input: Option<String>,
    #[serde(default)]
    pub fixture: Option<String>,
    #[serde(default)]
    pub generate: Option<Generate>,
    #[serde(default)]
    pub settings: BTreeMap<String, toml::Value>,
    #[serde(default)]
    pub expect: Option<IdeExpect>,
    #[serde(default)]
    pub control: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// Empty unless a black-box observation is ever recorded (ALG-TEST-01); never an
    /// expectation.
    #[serde(default)]
    pub datagrip_observed: Option<String>,
}

impl IdeCase {
    /// The row's family: its ID without the number (`COMPL`).
    pub fn family(&self) -> &str {
        self.id.rsplit_once('-').map_or(&self.id, |(f, _)| f)
    }

    /// Whether the row runs once flipped (neither skipped nor divergent).
    pub fn runnable(&self) -> bool {
        matches!(self.status, Status::Pending | Status::Active)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseFile {
    case: Vec<IdeCase>,
}

/// The rows of `corpus/datagrip/<family>.toml` (`compl`).
///
/// # Panics
/// When the file is missing, malformed or holds no row.
pub fn load(family: &str) -> Vec<IdeCase> {
    let path = corpus(&format!("datagrip/{family}.toml"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let file: CaseFile =
        toml::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(!file.case.is_empty(), "{}: no row", path.display());
    file.case
}

/// Every row of [`FAMILIES`].
pub fn load_all() -> Vec<IdeCase> {
    FAMILIES.iter().flat_map(|f| load(f)).collect()
}

/// How a row's text is resolved (SQL-RES-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolveMode {
    Playground,
    Script,
}

/// A row ready for an engine: its text without markers, the caret, and its context.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub text: String,
    /// The caret (completion rows).
    pub caret: Option<usize>,
    pub ctx: DialectCtx,
    pub mode: ResolveMode,
    /// The catalog fixture's path (`corpus/catalog/<name>.json`); `None`: no catalog.
    pub catalog: Option<PathBuf>,
    pub settings: BTreeMap<String, toml::Value>,
}

impl Prepared {
    /// A string setting, if the row overrides it.
    ///
    /// # Panics
    /// When the value is not a string.
    pub fn setting_str(&self, key: &str) -> Option<&str> {
        self.settings.get(key).map(|v| {
            v.as_str()
                .unwrap_or_else(|| panic!("setting {key}: not a string: {v}"))
        })
    }

    /// The byte ranges of the text's statements (`sql-split`, editor mode), without their
    /// terminators.
    pub fn statements(&self) -> Vec<Range<usize>> {
        statements(&self.text, &self.ctx)
    }
}

/// The byte ranges of `text`'s statements in `ctx` (`sql-split`, editor mode), without their
/// terminators. ## m5-t30-fr1 (named): split with the dialect's client (psql for PostgreSQL and
/// PG-wire, the mysql client for MySQL/MariaDB), as the editor does, so `COPY … FROM STDIN`
/// data, `\g` and `DELIMITER` read as they do there.
pub fn statements(text: &str, ctx: &DialectCtx) -> Vec<Range<usize>> {
    let client = match ctx.id {
        DialectId::Postgres | DialectId::PgWire(_) => ClientFlavor::Psql,
        DialectId::MySql | DialectId::MariaDb => ClientFlavor::MySqlCli,
        _ => ClientFlavor::None,
    };
    sql_split::split_from(
        text,
        ctx,
        client,
        SplitMode::Editor,
        &sql_split::SplitStart::default(),
    )
    .statements()
    .map(|s| usize::from(s.strict.start())..usize::from(s.strict.end()))
    .collect()
}

fn generated(g: &Generate) -> String {
    let rows: Vec<String> = (1..=g.insert_values_rows)
        .map(|n| format!("({n},'x')"))
        .collect();
    format!("insert into numbers(n,h) values {};\n", rows.join(","))
}

/// The row's text with its markers removed, and its context.
///
/// # Errors
/// A row without exactly one text, a caret where none belongs (or none where one does), an
/// unknown mode or catalog name.
pub fn prepare(case: &IdeCase) -> Result<Prepared, String> {
    let raw = match (&case.input, &case.fixture, &case.generate) {
        (Some(i), None, None) => i.clone(),
        (None, Some(f), None) => fixture(f),
        (None, None, Some(g)) => generated(g),
        _ => return Err("exactly one of `input`, `fixture` and `generate`".into()),
    };
    let m = extract(&raw)?;
    if !m.selections.is_empty() {
        return Err("a selection marker: IDE rows have none".into());
    }
    let caret = match (case.kind, m.carets.as_slice()) {
        (CaseKind::Completion, [c]) => Some(*c),
        (CaseKind::Completion, _) => return Err(format!("needs exactly one {CARET} caret")),
        (_, []) => None,
        (_, _) => return Err(format!("only completion rows carry a {CARET} caret")),
    };
    let dialect = case.dialect.as_deref().unwrap_or("postgres");
    let version = match (&case.version, dialect) {
        (Some(v), _) => Some(v.as_str()),
        (None, "postgres") => Some("16.0.0"),
        (None, _) => None,
    };
    let ctx = dialect_ctx(dialect, version);
    let mode = match case.mode.as_deref() {
        None | Some("playground") => ResolveMode::Playground,
        Some("script") => ResolveMode::Script,
        Some(other) => return Err(format!("unknown mode {other:?}")),
    };
    let catalog = match (case.kind, case.catalog.as_deref()) {
        (CaseKind::Format | CaseKind::KeywordCase, None) => None,
        (CaseKind::Format | CaseKind::KeywordCase, Some(_)) => {
            return Err("format rows take no catalog".into());
        }
        (_, Some("none")) => None,
        (_, name) => Some(corpus(&format!("catalog/{}.json", name.unwrap_or("seed")))),
    };
    for key in case.settings.keys() {
        if !SETTING_KEYS.contains(&key.as_str()) {
            return Err(format!("unknown setting {key:?}"));
        }
    }
    Ok(Prepared {
        text: m.text,
        caret,
        ctx,
        mode,
        catalog,
        settings: case.settings.clone(),
    })
}

// ---------------------------------------------------------------------------------------------
// Completion

/// One completion item, as the engine answers it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemOut {
    pub label: String,
    /// `ItemKind` in snake case (`table`, `column`, `join`, `keyword`, `alias`, …).
    pub kind: String,
    /// The text accepting it inserts over the list's replace range.
    pub insert: String,
    /// Where the caret lands, as a byte offset into `insert` (`None`: after it).
    pub caret: Option<usize>,
    /// Marked as a column of an outer query level.
    pub outer: bool,
    pub preselect: bool,
}

/// A completion answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompletionOut {
    pub items: Vec<ItemOut>,
    /// The bytes an accepted item replaces.
    pub replace: Range<usize>,
}

/// The text after accepting `item`, with `┃` at the caret.
fn accepted(text: &str, replace: &Range<usize>, item: &ItemOut) -> Result<String, String> {
    if replace.start > replace.end
        || replace.end > text.len()
        || !text.is_char_boundary(replace.start)
        || !text.is_char_boundary(replace.end)
    {
        return Err(format!("replace range {replace:?} does not fit the text"));
    }
    let caret = item.caret.unwrap_or(item.insert.len());
    if caret > item.insert.len() || !item.insert.is_char_boundary(caret) {
        return Err(format!("caret {caret} does not fit {:?}", item.insert));
    }
    let mut out = String::with_capacity(text.len() + item.insert.len() + 3);
    out.push_str(&text[..replace.start]);
    out.push_str(&item.insert[..caret]);
    out.push(CARET);
    out.push_str(&item.insert[caret..]);
    out.push_str(&text[replace.end..]);
    Ok(out)
}

/// Checks a completion answer against the row.
///
/// # Errors
/// Names the first expectation that does not hold.
pub fn check_completion(case: &IdeCase, p: &Prepared, out: &CompletionOut) -> Result<(), String> {
    let e = case.expect.as_ref().ok_or("no expectation")?;
    let labels: Vec<&str> = out.items.iter().map(|i| i.label.as_str()).collect();
    let pos = |l: &str| labels.iter().position(|x| *x == l);
    if e.empty && !out.items.is_empty() {
        return Err(format!("expected no item, got {labels:?}"));
    }
    if let Some(top) = &e.top
        && (labels.len() < top.len() || labels[..top.len()] != top[..])
    {
        return Err(format!(
            "expected the list to start {top:?}, got {labels:?}"
        ));
    }
    if let Some(pre) = &e.preselect {
        let got: Vec<&str> = out
            .items
            .iter()
            .filter(|i| i.preselect)
            .map(|i| i.label.as_str())
            .collect();
        let want: Vec<&str> = if pre.is_empty() {
            Vec::new()
        } else {
            vec![pre.as_str()]
        };
        if got != want || (!pre.is_empty() && !out.items[0].preselect) {
            return Err(format!(
                "expected the first item preselected as {want:?}, got {got:?}"
            ));
        }
    }
    for l in &e.includes {
        if pos(l).is_none() {
            return Err(format!("expected {l:?} among {labels:?}"));
        }
    }
    for l in &e.excludes {
        if pos(l).is_some() {
            return Err(format!("{l:?} must not be offered: {labels:?}"));
        }
    }
    if let Some(all) = &e.exactly {
        let want: BTreeSet<&str> = all.iter().map(String::as_str).collect();
        let got: BTreeSet<&str> = labels.iter().copied().collect();
        if want != got || labels.len() != all.len() {
            return Err(format!("expected exactly {want:?}, got {labels:?}"));
        }
    }
    for spec in &e.items {
        let hit = out.items.iter().any(|i| {
            i.label == spec.label
                && spec.insert.as_ref().is_none_or(|t| *t == i.insert)
                && spec.outer.is_none_or(|o| o == i.outer)
        });
        if !hit {
            return Err(format!("no item {spec:?} among {:?}", out.items));
        }
    }
    for k in &e.absent_kinds {
        if let Some(i) = out.items.iter().find(|i| i.kind == *k) {
            return Err(format!("no {k} item expected, got {:?}", i.label));
        }
    }
    for [a, b] in &e.order {
        match (pos(a), pos(b)) {
            (Some(x), Some(y)) if x < y => {}
            _ => return Err(format!("expected {a:?} before {b:?} in {labels:?}")),
        }
    }
    if let Some(want) = &e.inserts {
        let item = match &e.accept {
            Some(l) => out
                .items
                .iter()
                .find(|i| i.label == *l)
                .ok_or_else(|| format!("no item {l:?} to accept among {labels:?}"))?,
            None => out.items.first().ok_or("no item to accept")?,
        };
        let got = accepted(&p.text, &out.replace, item)?;
        if got != *want {
            return Err(format!(
                "accepting {:?} gives {got:?}, expected {want:?}",
                item.label
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Lint

/// One lint diagnostic, as the engine answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagOut {
    /// The rule id (`correctness.unknown-column`).
    pub rule: String,
    /// `error`, `warning` or `info`.
    pub severity: String,
    /// Bytes of the whole text.
    pub range: Range<usize>,
}

/// A lint answer: every diagnostic of every statement.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LintOut {
    pub diags: Vec<DiagOut>,
}

fn nth(text: &str, needle: &str, occurrence: usize) -> Result<Range<usize>, String> {
    if needle.is_empty() || occurrence == 0 {
        return Err("an empty anchor or occurrence 0".into());
    }
    let start = text
        .match_indices(needle)
        .nth(occurrence - 1)
        .map(|(i, _)| i)
        .ok_or_else(|| format!("{needle:?} does not occur {occurrence} time(s)"))?;
    Ok(start..start + needle.len())
}

/// Checks a lint answer against the row: the diagnostics of the rules the row names, exactly.
///
/// # Errors
/// Names what differs.
pub fn check_lint(case: &IdeCase, p: &Prepared, out: &LintOut) -> Result<(), String> {
    let e = case.expect.as_ref().ok_or("no expectation")?;
    let specs = e.diagnostics.as_deref().unwrap_or_default();
    if specs.is_empty() && e.absent_rules.is_empty() {
        return Err("neither `diagnostics` nor `absent_rules`".into());
    }
    for rule in &e.absent_rules {
        if let Some(d) = out.diags.iter().find(|d| d.rule == *rule) {
            return Err(format!("{rule} must report nothing, got {d:?}"));
        }
    }
    let mut want = Vec::with_capacity(specs.len());
    for s in specs {
        want.push(DiagOut {
            rule: s.rule.clone(),
            severity: s.severity.clone(),
            range: nth(&p.text, &s.at, s.occurrence.unwrap_or(1))?,
        });
    }
    let rules: BTreeSet<&str> = specs.iter().map(|s| s.rule.as_str()).collect();
    let mut got: Vec<DiagOut> = out
        .diags
        .iter()
        .filter(|d| rules.contains(d.rule.as_str()))
        .cloned()
        .collect();
    let key = |d: &DiagOut| {
        (
            d.rule.clone(),
            d.severity.clone(),
            d.range.start,
            d.range.end,
        )
    };
    want.sort_by_key(key);
    got.sort_by_key(key);
    if got != want {
        return Err(format!("expected {want:?}, got {got:?}"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Format

/// A format answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FormatOut {
    pub output: String,
    /// The indices (into [`Prepared::statements`]) of the statements left verbatim.
    pub skipped: Vec<usize>,
}

/// Which words may change ASCII case under [`token_equivalent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaseRelax {
    /// Any keyword of the dialect (a reformat: SQL-FMT-01 step 4 re-cases parser-classified
    /// keywords).
    Keywords,
    /// Only `KwCategory::Reserved` words (the keyword-case normaliser, SQL-FMT-03 step 1).
    Reserved,
}

fn is_reserved(ctx: &DialectCtx, word: &str) -> bool {
    keyword_lookup(ctx.id, word).is_some_and(|k| k.category == KwCategory::Reserved)
}

/// Whether `output` keeps `input`'s tokens (SQL-FMT-02 steps 2-4, re-specified here so the
/// corpus does not trust the formatter's own check): the same non-trivia tokens with the same
/// texts, except the words `relax` allows, compared ASCII-case-insensitively; the same
/// comments (a block comment's lines compared without their trailing spaces, step 3; a line
/// comment without its trailing spaces, which the printer trims, SQL-FMT-01 step 6); on
/// PostgreSQL two adjacent string literals separated by a newline stay so (step 4: the
/// newline makes them one continued literal). Step 4's other checks follow from the token
/// comparison (a line comment that lost its newline swallows the next tokens).
///
/// # Errors
/// Names the first token that differs.
pub fn token_equivalent(
    input: &str,
    output: &str,
    ctx: &DialectCtx,
    relax: CaseRelax,
) -> Result<(), String> {
    /// Each code token (kind, text, whether a newline precedes it among the trivia) and the
    /// sorted comments of a text.
    type Split = (Vec<(TokenKind, String, bool)>, Vec<String>);
    let split = |text: &str| -> Result<Split, String> {
        let lexed = lex_in(ctx, text);
        if !lexed.errors().is_empty() {
            return Err(format!("lexer errors in {text:?}"));
        }
        let mut code = Vec::new();
        let mut comments = Vec::new();
        let mut newline = false;
        for (i, t) in texts_of(text, &lexed).into_iter().enumerate() {
            match lexed.kind(i) {
                TokenKind::Whitespace => {}
                TokenKind::Newline => newline = true,
                TokenKind::LineComment => comments.push(t.trim_end().to_owned()),
                TokenKind::BlockComment => {
                    let lines: Vec<&str> = t.split('\n').map(str::trim_end).collect();
                    comments.push(lines.join("\n"));
                    newline |= t.contains('\n');
                }
                k => {
                    code.push((k, t.to_owned(), newline));
                    newline = false;
                }
            }
        }
        comments.sort();
        Ok((code, comments))
    };
    let (a, ca) = split(input)?;
    let (b, cb) = split(output)?;
    if ca != cb {
        return Err(format!("comments differ: {ca:?} vs {cb:?}"));
    }
    if a.len() != b.len() {
        return Err(format!("{} tokens became {}", a.len(), b.len()));
    }
    let mut prev_string = false;
    for ((ka, ta, nla), (kb, tb, nlb)) in a.iter().zip(&b) {
        let relaxed = match relax {
            CaseRelax::Keywords => keyword_lookup(ctx.id, ta).is_some(),
            CaseRelax::Reserved => is_reserved(ctx, ta),
        };
        let same = ka == kb
            && (ta == tb || (*ka == TokenKind::Word && ta.eq_ignore_ascii_case(tb) && relaxed));
        if !same {
            return Err(format!("{ka:?} {ta:?} became {kb:?} {tb:?}"));
        }
        let string = *ka == TokenKind::String;
        if ctx.id == DialectId::Postgres && prev_string && string && *nla && !*nlb {
            return Err(format!(
                "the newline before the continued literal {ta:?} was lost"
            ));
        }
        prev_string = string;
    }
    Ok(())
}

/// Whether text-dump goldens are (re)written instead of compared (`HACIVAT_BLESS=1`).
fn bless() -> bool {
    std::env::var_os("HACIVAT_BLESS").is_some_and(|v| v == "1")
}

fn check_golden(rel: &str, output: &str) -> Result<(), String> {
    let path = corpus(&format!("datagrip/{rel}"));
    match std::fs::read_to_string(&path) {
        Ok(want) if want == output => Ok(()),
        _ if bless() => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, output).map_err(|e| e.to_string())
        }
        Ok(want) => Err(format!(
            "output differs from {}:\n{output}\n---- expected ----\n{want}",
            path.display()
        )),
        Err(_) => Err(format!(
            "no golden at {}: write it with HACIVAT_BLESS=1 and have it reviewed",
            path.display()
        )),
    }
}

/// The spec-fixed layout properties of a format answer.
fn check_layout(e: &IdeExpect, p: &Prepared, output: &str) -> Result<(), String> {
    let mut indents = Vec::new();
    for line in output.lines() {
        let body = line.trim_start();
        if e.no_padding && body.contains("  ") {
            return Err(format!("a padded line: {line:?}"));
        }
        if let Some(w) = e.max_width
            && line.chars().count() > w
        {
            return Err(format!("a line wider than {w}: {line:?}"));
        }
        let indent = &line[..line.len() - body.len()];
        if !body.is_empty() && !indent.is_empty() {
            indents.push(indent);
        }
        if e.operators_after {
            let head = body.split(' ').next().unwrap_or("");
            if head.eq_ignore_ascii_case("AND") || head.eq_ignore_ascii_case("OR") {
                return Err(format!("a line starts with {head}: {line:?}"));
            }
        }
        if e.leading_commas && body.trim_end().ends_with(',') {
            return Err(format!("a trailing comma with leading commas on: {line:?}"));
        }
    }
    if e.leading_commas && !output.lines().any(|l| l.trim_start().starts_with(',')) {
        return Err("no line starts with a comma".into());
    }
    if let Some(unit) = e.indent_unit {
        if let Some(tab) = indents.iter().find(|i| i.contains('\t')) {
            return Err(format!("a tab in the indentation {tab:?}"));
        }
        let smallest = indents.iter().map(|i| i.len()).min();
        if smallest != Some(unit) {
            return Err(format!(
                "the smallest indentation is {smallest:?}, expected {unit}"
            ));
        }
    }
    if let Some(case) = &e.keyword_case {
        let lexed = lex_in(&p.ctx, output);
        for (i, t) in texts_of(output, &lexed).into_iter().enumerate() {
            if lexed.kind(i) != TokenKind::Word || !is_reserved(&p.ctx, t) {
                continue;
            }
            let ok = match case.as_str() {
                "upper" => t == t.to_ascii_uppercase(),
                "lower" => t == t.to_ascii_lowercase(),
                other => return Err(format!("unknown keyword case {other:?}")),
            };
            if !ok {
                return Err(format!("the reserved word {t:?} is not {case} case"));
            }
        }
    }
    if e.one_blank_line_between_statements {
        let ranges = statements(output, &p.ctx);
        for pair in ranges.windows(2) {
            let gap = &output[pair[0].end..pair[1].start];
            let lines: Vec<&str> = gap.split('\n').collect();
            let blank = lines.len().saturating_sub(2);
            let all_blank = lines[1..lines.len() - 1]
                .iter()
                .all(|l| l.trim().is_empty());
            if blank != 1 || !all_blank {
                return Err(format!("not one blank line between statements: {gap:?}"));
            }
        }
    }
    Ok(())
}

fn check_format_inner(
    case: &IdeCase,
    p: &Prepared,
    out: &FormatOut,
    again: impl Fn(&str) -> FormatOut,
    goldens: bool,
) -> Result<(), String> {
    let e = case.expect.as_ref().ok_or("no expectation")?;
    if let Some(want) = &e.skipped
        && out.skipped != *want
    {
        return Err(format!(
            "statements left verbatim: {:?}, expected {want:?}",
            out.skipped
        ));
    }
    let relax = match case.kind {
        CaseKind::KeywordCase => CaseRelax::Reserved,
        _ => CaseRelax::Keywords,
    };
    token_equivalent(&p.text, &out.output, &p.ctx, relax)?;
    if let Some(want) = &e.output
        && out.output != *want
    {
        return Err(format!("output {:?}, expected {want:?}", out.output));
    }
    for u in &e.unchanged {
        if !out.output.contains(u.as_str()) {
            return Err(format!("{u:?} is not in the output byte for byte"));
        }
    }
    check_layout(e, p, &out.output)?;
    if e.idempotent {
        let twice = again(&out.output);
        if twice.output != out.output {
            return Err(format!(
                "not idempotent: formatting the output again gives {:?}",
                twice.output
            ));
        }
    }
    if goldens && let Some(rel) = &e.output_golden {
        check_golden(rel, &out.output)?;
    }
    Ok(())
}

/// Checks a format answer against the row; `again` formats a text again (idempotency).
///
/// # Errors
/// Names what differs.
pub fn check_format(
    case: &IdeCase,
    p: &Prepared,
    out: &FormatOut,
    again: impl Fn(&str) -> FormatOut,
) -> Result<(), String> {
    check_format_inner(case, p, out, again, true)
}

/// The answers of a fail-closed seam (F31): no completion, no diagnostic, every statement
/// verbatim and skipped; for format rows also the unchanged text claimed as formatted. Every
/// runnable row must fail on each of them, or name a `control` row that does. Format rows are
/// judged without their text-dump goldens, so what the spec fixes must catch them alone.
///
/// # Errors
/// The first of those answers the row accepts, by name.
pub fn fail_closed_check(case: &IdeCase) -> Result<(), String> {
    let p = prepare(case)?;
    let fails = |r: Result<(), String>, what: &str| match r {
        Ok(()) => Err(format!("accepts {what}")),
        Err(_) => Ok(()),
    };
    match case.kind {
        CaseKind::Completion => fails(
            check_completion(
                case,
                &p,
                &CompletionOut {
                    items: Vec::new(),
                    replace: p.caret.unwrap_or(0)..p.caret.unwrap_or(0),
                },
            ),
            "an empty list",
        ),
        CaseKind::Lint => fails(check_lint(case, &p, &LintOut::default()), "no diagnostic"),
        CaseKind::Format | CaseKind::KeywordCase => {
            let verbatim = |t: &str| FormatOut {
                output: t.to_owned(),
                skipped: (0..statements(t, &p.ctx).len()).collect(),
            };
            let identity = |t: &str| FormatOut {
                output: t.to_owned(),
                skipped: Vec::new(),
            };
            fails(
                check_format_inner(case, &p, &verbatim(&p.text), verbatim, false),
                "every statement verbatim and skipped",
            )?;
            fails(
                check_format_inner(case, &p, &identity(&p.text), identity, false),
                "the unchanged text as formatted",
            )
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Running

/// What a run saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    pub ran: usize,
    pub pending: usize,
    pub skipped: usize,
    pub divergent: usize,
}

/// Runs every `active` row of `families` whose kind is in `kinds` through `run` (which calls
/// the feature and checks its answer), and counts the others.
///
/// # Panics
/// Naming every row that fails, after running them all.
pub fn run_active(
    families: &[&str],
    kinds: &[CaseKind],
    mut run: impl FnMut(&IdeCase, &Prepared) -> Result<(), String>,
) -> Tally {
    let mut tally = Tally::default();
    let mut failures = Vec::new();
    for family in families {
        for case in load(family) {
            if !kinds.contains(&case.kind) {
                continue;
            }
            match case.status {
                Status::Pending => tally.pending += 1,
                Status::Skipped => tally.skipped += 1,
                Status::Divergent => tally.divergent += 1,
                Status::Active => {
                    tally.ran += 1;
                    if let Err(e) = prepare(&case).and_then(|p| run(&case, &p)) {
                        failures.push(format!("{}: {e}", case.id));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} corpus row(s) fail:\n{}",
        failures.len(),
        failures.join("\n")
    );
    tally
}

/// The pending rows of `families` (the M5 gate E3 requires none).
pub fn pending(families: &[&str]) -> Vec<String> {
    families
        .iter()
        .flat_map(|f| load(f))
        .filter(|c| c.status == Status::Pending)
        .map(|c| c.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::golden::{divergences, ids};

    fn rows(family: &str) -> Vec<IdeCase> {
        load(family)
    }

    fn with_status(family: &str, status: Status) -> Vec<String> {
        rows(family)
            .into_iter()
            .filter(|c| c.status == status)
            .map(|c| c.id)
            .collect()
    }

    fn range_ids(prefix: &str, list: &[u32]) -> Vec<String> {
        list.iter().map(|n| format!("{prefix}-{n:02}")).collect()
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    fn flipped_by(task: &str) -> Vec<String> {
        sorted(
            load_all()
                .into_iter()
                .filter(|c| c.flip.as_deref() == Some(task))
                .map(|c| c.id)
                .collect(),
        )
    }

    /// The plan's meta-test (Task 10): every corpus ID is a row, and the counts, skips,
    /// divergences and flip owners are the plan's (R-M5-9; Tasks 29-34).
    #[test]
    fn corpus_meta_counts_ids_skips_and_divergences() {
        for family in FAMILIES {
            let got: Vec<String> = rows(family).into_iter().map(|c| c.id).collect();
            assert_eq!(got, ids(family), "{family}: rows vs ids/{family}.txt");
        }
        let total = |f: &str| rows(f).len();
        let runnable = |f: &str| rows(f).iter().filter(|c| c.runnable()).count();

        // COMPL 50: 3 skipped, 5 divergent, 42 run (R-M5-9).
        assert_eq!(total("compl"), 50);
        assert_eq!(
            with_status("compl", Status::Skipped),
            range_ids("COMPL", &[43, 44, 45])
        );
        assert_eq!(
            with_status("compl", Status::Divergent),
            range_ids("COMPL", &[7, 10, 17, 22, 48])
        );
        assert_eq!(runnable("compl"), 42);
        // JOIN 17: 7 divergent, 10 run.
        assert_eq!(total("join"), 17);
        assert_eq!(
            with_status("join", Status::Divergent),
            range_ids("JOIN", &[10, 11, 12, 13, 15, 16, 17])
        );
        assert_eq!(runnable("join"), 10);
        // ALIAS 8: 1 divergent.
        assert_eq!(total("alias"), 8);
        assert_eq!(with_status("alias", Status::Divergent), ["ALIAS-08"]);
        assert_eq!(runnable("alias"), 7);
        // QUAL 6: QUAL-06 runs only if M4's explorer offers a drag source; it offers none
        // (`hacivat-app/src/explorer/**` at 110aa56d), so it is a divergence.
        assert_eq!(total("qual"), 6);
        assert_eq!(with_status("qual", Status::Divergent), ["QUAL-06"]);
        assert_eq!(runnable("qual"), 5);
        // INSP 30: the parity rows of the 20 v1 rules run (`alg/13` SQL-LINT-02), the rest
        // are `v1.x-rule` skips.
        assert_eq!(total("insp"), 30);
        assert_eq!(
            sorted(
                rows("insp")
                    .into_iter()
                    .filter(|c| c.runnable())
                    .map(|c| c.id)
                    .collect()
            ),
            range_ids("INSP", &[1, 2, 3, 4, 5, 6, 7, 8, 12, 13, 14, 26])
        );
        for c in rows("insp").iter().filter(|c| c.status == Status::Skipped) {
            assert_eq!(c.skip.as_deref(), Some("v1.x-rule"), "{}", c.id);
        }
        // FMT 15: FMT-15 skipped `dialect:mssql`.
        assert_eq!(total("fmt"), 15);
        assert_eq!(with_status("fmt", Status::Skipped), ["FMT-15"]);
        assert_eq!(with_status("fmt", Status::Divergent), Vec::<String>::new());
        assert_eq!(runnable("fmt"), 14);

        // Who flips what (the named exceptions of Tasks 29-34).
        let compl = |l: &[u32]| range_ids("COMPL", l);
        let mut t33a = compl(&[1, 2, 3, 4, 8, 9, 11, 12, 13, 14, 15, 16, 18, 19, 20, 21]);
        t33a.extend(compl(&[23, 24, 26, 29, 30, 31, 33, 34, 35, 36, 37, 38]));
        t33a.extend(compl(&[40, 41, 42, 46, 49, 50]));
        assert_eq!(t33a.len(), 34);
        assert_eq!(flipped_by("T33a"), sorted(t33a));
        let mut t33b = compl(&[25, 27, 39]);
        t33b.extend(range_ids("ALIAS", &[1, 2, 3, 4, 5, 6, 7]));
        t33b.extend(range_ids("QUAL", &[1, 2, 3, 4, 5]));
        assert_eq!(t33b.len(), 15);
        assert_eq!(flipped_by("T33b"), sorted(t33b));
        let mut t34 = range_ids("JOIN", &[1, 2, 3, 4, 5, 6, 7, 8, 9, 14]);
        t34.extend(compl(&[5, 6, 28, 32, 47]));
        assert_eq!(t34.len(), 15);
        assert_eq!(flipped_by("T34"), sorted(t34));
        assert_eq!(
            flipped_by("T31"),
            range_ids("INSP", &[1, 2, 3, 5, 6, 7, 12, 13])
        );
        assert_eq!(flipped_by("T32"), range_ids("INSP", &[4, 8, 14, 26]));
        assert_eq!(flipped_by("T29"), range_ids("FMT", &[8, 10]));
        assert_eq!(
            flipped_by("T30"),
            range_ids("FMT", &[1, 2, 3, 4, 5, 6, 7, 9, 11, 12, 13, 14])
        );

        for c in load_all() {
            assert_eq!(
                c.flip.is_some(),
                c.runnable(),
                "{}: `flip` iff runnable",
                c.id
            );
            assert_eq!(
                c.skip.is_some(),
                c.status == Status::Skipped,
                "{}: `skip` iff skipped",
                c.id
            );
            assert!(c.datagrip_observed.is_none(), "{}: no observation", c.id);
            assert!(!c.sources.is_empty(), "{}: no source", c.id);
        }
    }

    #[test]
    fn every_divergence_names_a_reason_and_sources() {
        let register = divergences();
        let mut seen = BTreeSet::new();
        for d in &register {
            assert!(seen.insert(d.id.clone()), "{} registered twice", d.id);
            assert!(
                !d.what.trim().is_empty() && !d.reason.trim().is_empty(),
                "{}: what and reason",
                d.id
            );
            assert!(
                !d.sources.is_empty() && d.sources.iter().all(|s| !s.trim().is_empty()),
                "{}: sources",
                d.id
            );
        }
        let all = load_all();
        for c in &all {
            assert_eq!(
                register.iter().any(|d| d.id == c.id),
                c.status == Status::Divergent,
                "{}: registered iff divergent",
                c.id
            );
            if c.status == Status::Divergent {
                assert!(c.expect.is_none(), "{}: a divergent row runs nothing", c.id);
            }
        }
        // Every divergence of R-M5-9 cites it.
        for d in register.iter().filter(|d| all.iter().any(|c| c.id == d.id)) {
            assert!(
                d.sources.iter().any(|s| s.contains("R-M5-9")),
                "{}: cite R-M5-9",
                d.id
            );
        }
    }

    #[test]
    fn every_runnable_row_is_well_formed() {
        for c in load_all() {
            if !c.runnable() {
                assert!(c.expect.is_none(), "{}: only runnable rows expect", c.id);
                continue;
            }
            let p = prepare(&c).unwrap_or_else(|e| panic!("{}: {e}", c.id));
            let e = c
                .expect
                .as_ref()
                .unwrap_or_else(|| panic!("{}: no expectation", c.id));
            let completion = e.top.is_some()
                || e.preselect.is_some()
                || e.accept.is_some()
                || e.inserts.is_some()
                || !e.includes.is_empty()
                || !e.excludes.is_empty()
                || e.exactly.is_some()
                || !e.items.is_empty()
                || !e.absent_kinds.is_empty()
                || !e.order.is_empty()
                || e.empty;
            let format = e.output.is_some()
                || e.output_golden.is_some()
                || e.skipped.is_some()
                || e.idempotent
                || !e.unchanged.is_empty()
                || e.no_padding
                || e.max_width.is_some()
                || e.keyword_case.is_some()
                || e.indent_unit.is_some()
                || e.leading_commas
                || e.operators_after
                || e.one_blank_line_between_statements;
            let lint = e.diagnostics.is_some() || !e.absent_rules.is_empty();
            let (want_c, want_l, want_f) = match c.kind {
                CaseKind::Completion => (true, false, false),
                CaseKind::Lint => (false, true, false),
                CaseKind::Format | CaseKind::KeywordCase => (false, false, true),
            };
            assert_eq!(
                (completion, lint, format),
                (want_c, want_l, want_f),
                "{}: fields of another kind",
                c.id
            );
            if let Some(top) = &e.top {
                assert!(
                    (1..=3).contains(&top.len()),
                    "{}: top holds 1 to 3 labels",
                    c.id
                );
            }
            if let Some(t) = &e.inserts {
                assert_eq!(
                    t.matches(CARET).count(),
                    1,
                    "{}: one caret in `inserts`",
                    c.id
                );
            }
            if c.status == Status::Active
                && let Some(cat) = &p.catalog
            {
                assert!(
                    cat.exists(),
                    "{}: an active row needs {}",
                    c.id,
                    cat.display()
                );
            }
            if c.kind == CaseKind::Lint {
                // A row that expects no diagnostic (R-M5-57) leans on a control row.
                let none = e.diagnostics.as_ref().is_none_or(Vec::is_empty);
                assert!(
                    !none || (!e.absent_rules.is_empty() && c.control.is_some()),
                    "{}: a lint row expects a diagnostic, or names absent rules and a control",
                    c.id
                );
            }
            if let Some(ds) = &e.diagnostics {
                for d in ds {
                    assert!(
                        matches!(d.severity.as_str(), "error" | "warning" | "info"),
                        "{}: severity {:?}",
                        c.id,
                        d.severity
                    );
                    nth(&p.text, &d.at, d.occurrence.unwrap_or(1))
                        .unwrap_or_else(|err| panic!("{}: {err}", c.id));
                }
            }
            if let Some(s) = &e.skipped {
                let n = p.statements().len();
                assert!(s.iter().all(|i| *i < n), "{}: {n} statements", c.id);
            }
        }
    }

    /// F31: no runnable row passes on a fail-closed seam's answers, unless it names a control
    /// row, flipped by the same task, that does not.
    #[test]
    fn fail_closed_answers_fail_every_runnable_row() {
        let all = load_all();
        for c in all.iter().filter(|c| c.runnable()) {
            if matches!(c.kind, CaseKind::Format | CaseKind::KeywordCase) {
                // Format rows have no control: each must fail on both answers itself.
                assert_eq!(fail_closed_check(c), Ok(()), "{}", c.id);
                assert!(
                    c.control.is_none(),
                    "{}: a format row takes no control",
                    c.id
                );
                continue;
            }
            if fail_closed_check(c).is_err() {
                let ctl = c
                    .control
                    .as_deref()
                    .unwrap_or_else(|| panic!("{}: passes on a fail-closed answer", c.id));
                let ctl = all
                    .iter()
                    .find(|x| x.id == ctl)
                    .unwrap_or_else(|| panic!("{}: control {ctl} is no row", c.id));
                assert!(
                    ctl.runnable() && ctl.flip == c.flip,
                    "{}: control flips with it",
                    c.id
                );
                assert!(
                    fail_closed_check(ctl).is_ok(),
                    "{}: its control {} passes too",
                    c.id,
                    ctl.id
                );
            } else {
                assert!(c.control.is_none(), "{}: a control it does not need", c.id);
            }
        }
    }

    fn row(id: &str) -> IdeCase {
        load_all().into_iter().find(|c| c.id == id).unwrap()
    }

    fn item(label: &str, kind: &str, insert: &str) -> ItemOut {
        ItemOut {
            label: label.into(),
            kind: kind.into(),
            insert: insert.into(),
            ..ItemOut::default()
        }
    }

    #[test]
    fn the_completion_check_accepts_the_spec_answer_and_names_a_wrong_one() {
        // COMPL-04: `SELECT * FROM cus┃` → `customers c`, preselected (`alg/12` COMPL-05).
        let c = row("COMPL-04");
        let p = prepare(&c).unwrap();
        let mut first = item("customers", "table", "customers c");
        first.preselect = true;
        let good = CompletionOut {
            items: vec![first],
            replace: 14..17,
        };
        assert_eq!(check_completion(&c, &p, &good), Ok(()));
        // Without the alias (R-M5-24), the inserted text differs.
        let mut bad = good.clone();
        bad.items[0].insert = "customers".into();
        assert!(
            check_completion(&c, &p, &bad)
                .unwrap_err()
                .contains("accepting")
        );
        // Not preselected.
        let mut bad = good.clone();
        bad.items[0].preselect = false;
        assert!(
            check_completion(&c, &p, &bad)
                .unwrap_err()
                .contains("preselected")
        );
        // A snippet caret lands inside the insertion (COMPL-27's `OVER (┃)`).
        let c27 = row("COMPL-27");
        let p27 = prepare(&c27).unwrap();
        let mut rn = item("row_number", "function", "row_number() OVER ()");
        rn.caret = Some(19);
        rn.preselect = true;
        let out = CompletionOut {
            items: vec![rn],
            replace: 7..14,
        };
        assert_eq!(check_completion(&c27, &p27, &out), Ok(()));
    }

    #[test]
    fn the_lint_check_compares_the_named_rules_exactly() {
        let c = row("INSP-01");
        let p = prepare(&c).unwrap();
        let hit = DiagOut {
            rule: "correctness.unknown-column".into(),
            severity: "error".into(),
            range: 7..11,
        };
        let other = DiagOut {
            rule: "style.something-else".into(),
            severity: "info".into(),
            range: 0..6,
        };
        let out = LintOut {
            diags: vec![other.clone(), hit.clone()],
        };
        assert_eq!(check_lint(&c, &p, &out), Ok(()));
        // A second diagnostic of the same rule is one too many.
        let out = LintOut {
            diags: vec![hit.clone(), hit.clone()],
        };
        assert!(check_lint(&c, &p, &out).is_err());
        // The wrong severity.
        let mut warn = hit;
        warn.severity = "warning".into();
        assert!(check_lint(&c, &p, &LintOut { diags: vec![warn] }).is_err());

        // INSP-03 (R-M5-57): the rule must stay silent; other rules are not compared.
        let c3 = row("INSP-03");
        let p3 = prepare(&c3).unwrap();
        assert_eq!(
            check_lint(&c3, &p3, &LintOut { diags: vec![other] }),
            Ok(())
        );
        let count = DiagOut {
            rule: "correctness.insert-values-count".into(),
            severity: "error".into(),
            range: 30..35,
        };
        assert!(check_lint(&c3, &p3, &LintOut { diags: vec![count] }).is_err());
    }

    #[test]
    fn the_format_check_holds_for_the_spec_answer() {
        // FMT-09: `select ıd from customers` → `SELECT ıd FROM customers` (plan, `alg/13`).
        let c = row("FMT-09");
        let p = prepare(&c).unwrap();
        let fmt = |t: &str| FormatOut {
            output: t.replace("select", "SELECT").replace("from", "FROM"),
            skipped: Vec::new(),
        };
        assert_eq!(check_format(&c, &p, &fmt(&p.text), fmt), Ok(()));
        // Re-casing the identifier (Turkish dotless ı → ASCII) breaks token equivalence.
        let bad = FormatOut {
            output: "SELECT ID FROM customers".into(),
            skipped: Vec::new(),
        };
        assert!(check_format(&c, &p, &bad, fmt).is_err());
    }

    #[test]
    fn token_equivalence_is_strict_where_the_spec_is() {
        let pg = dialect_ctx("postgres", Some("16.0.0"));
        let kw = |a: &str, b: &str| token_equivalent(a, b, &pg, CaseRelax::Keywords);
        assert_eq!(kw("select a from t", "SELECT a\nFROM t"), Ok(()));
        // `- -1` must never become a comment (SQL-FMT-02 edge case).
        assert!(kw("SELECT 1 - -1", "SELECT 1 --1").is_err());
        // Identifiers keep their case; only keywords may change it.
        assert!(kw("SELECT ıd FROM t", "SELECT ID FROM t").is_err());
        assert!(kw("SELECT col FROM t", "SELECT COL FROM t").is_err());
        // A dropped comment is caught; a block comment's trailing spaces are not (step 3).
        assert!(kw("SELECT 1 /* a */", "SELECT 1").is_err());
        assert_eq!(kw("SELECT 1 /* a  \n b */", "SELECT 1 /* a\n b */"), Ok(()));
        // PG adjacent literals across a newline are one continued literal (step 4).
        assert_eq!(kw("SELECT 'a'\n'b'", "SELECT 'a'\n    'b'"), Ok(()));
        assert!(kw("SELECT 'a'\n'b'", "SELECT 'a' 'b'").is_err());
        // The normaliser (SQL-FMT-03) may re-case only Reserved words: `join` is
        // type_func_name in PostgreSQL's kwlist.
        let reserved = |a: &str, b: &str| token_equivalent(a, b, &pg, CaseRelax::Reserved);
        assert_eq!(reserved("select a from t", "SELECT a from t"), Ok(()));
        assert!(
            reserved(
                "select * from a join b on true",
                "select * from a JOIN b on true"
            )
            .is_err()
        );
        assert_eq!(
            kw(
                "select * from a join b on true",
                "select * from a JOIN b on true"
            ),
            Ok(())
        );
    }

    #[test]
    fn the_layout_checks_catch_their_violations() {
        let p = prepare(&row("FMT-06")).unwrap();
        let e = |f: fn(&mut IdeExpect)| {
            let mut e = IdeExpect::default();
            f(&mut e);
            e
        };
        let indent2 = e(|e| e.indent_unit = Some(2));
        assert_eq!(check_layout(&indent2, &p, "SELECT\n  a,\n    b"), Ok(()));
        assert!(check_layout(&indent2, &p, "SELECT\n    a").is_err());
        assert!(check_layout(&indent2, &p, "SELECT\n\ta").is_err());
        let leading = e(|e| e.leading_commas = true);
        assert_eq!(check_layout(&leading, &p, "SELECT a\n, b"), Ok(()));
        assert!(check_layout(&leading, &p, "SELECT a,\nb").is_err());
        let after = e(|e| e.operators_after = true);
        assert_eq!(check_layout(&after, &p, "WHERE a AND\n  b"), Ok(()));
        assert!(check_layout(&after, &p, "WHERE a\n  AND b").is_err());
        let lower = e(|e| e.keyword_case = Some("lower".into()));
        assert_eq!(check_layout(&lower, &p, "select a from t"), Ok(()));
        assert!(check_layout(&lower, &p, "select a FROM t").is_err());
        let blank = e(|e| e.one_blank_line_between_statements = true);
        assert_eq!(check_layout(&blank, &p, "SELECT 1;\n\nSELECT 2;\n"), Ok(()));
        assert!(check_layout(&blank, &p, "SELECT 1;\nSELECT 2;\n").is_err());
        assert!(check_layout(&blank, &p, "SELECT 1;\n\n\nSELECT 2;\n").is_err());
    }

    #[test]
    fn the_fixed_keyword_case_golden_is_the_fixture_with_reserved_words_upper() {
        // FMT-08's output (SQL-FMT-03 over FX-FMT-01) keeps every byte but the re-cased
        // reserved words, so it is token-equivalent to the fixture and equal ignoring ASCII
        // case.
        let c = row("FMT-08");
        let p = prepare(&c).unwrap();
        let want = c.expect.as_ref().unwrap().output.as_ref().unwrap();
        assert_eq!(
            token_equivalent(&p.text, want, &p.ctx, CaseRelax::Reserved),
            Ok(())
        );
        assert!(p.text.eq_ignore_ascii_case(want));
        assert_ne!(&p.text, want);
    }

    #[test]
    fn generated_text_and_statements() {
        let c = row("FMT-13");
        let p = prepare(&c).unwrap();
        assert!(
            p.text
                .starts_with("insert into numbers(n,h) values (1,'x'),(2,'x'),")
        );
        assert!(p.text.ends_with(",(1200,'x');\n"));
        assert_eq!(p.statements().len(), 1);
        let ctx = dialect_ctx("postgres", Some("16.0.0"));
        assert_eq!(statements("select 1;\n\nselect 2;", &ctx), [0..8, 11..19]);
    }
}
