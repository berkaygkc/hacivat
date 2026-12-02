//! The lint engine (Task 31; `alg/13` SQL-LINT-01 steps 1 and 3).
//!
//! [`lint_statement`] runs the registered rules over one statement's tree:
//! 1. **Which rules:** a rule runs when its level is not `Off` ([`LintConfig::level_of`]), its
//!    dialect condition holds ([`Rule::applies_to`]) and its analysis level is available:
//!    `Syntax` always, `Semantic` always (an empty [`ScopeTree`] answers `Unknown`, so such a
//!    rule stays silent), `Catalog` only with a catalog snapshot.
//! 2. **Which statements:** never an `UNKNOWN_STMT`; a statement with parse errors only for the
//!    rules that declare `accepts_error_nodes` (none of rules 1-10).
//! 3. **Dispatch:** one iterative preorder walk; each node goes to the rules subscribed to its
//!    kind ([`Rule::subscribe`]). ## m5-t32 (R-M5-84): then the rules that read the classifier
//!    ([`Rule::uses_safety`]: `destructive.*`, `suspicious.read-only-side-effect`) get its report
//!    of the statement, classified once and only when one of them runs.
//! 4. **Budget:** a rule may spend [`LintConfig::budget`] (5 ms) on one statement. Past it the
//!    rule gets no further node, its findings for the statement are dropped (a partial answer
//!    could be wrong) and an Info `meta.rule-budget` diagnostic names it.
//! 5. **Certainty:** rules report only what is certain (SQL-LINT-01 step 3): an `Unknown`
//!    resolution keeps a rule silent, and "unknown X" comes only from a `Missing` lookup.
//!
//! Messages are `(code, args)`: the code is `lint.<rule id>`, the args SQL text verbatim
//! (spec §3.4). Ranges are relative to the statement's own parse; [`shifted`] moves a
//! diagnostic (and its fixes) to file offsets.

use std::time::{Duration, Instant};

use rowan::WalkEvent;
use smallvec::{SmallVec, smallvec};
use sql_catalog::CatalogView;
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_parser::Parse;
use sql_resolve::{ScopeTree, StmtContext};
use sql_safety::{ClassifyCtx, Expect, SafetyReport};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{Diag, DiagArg, DiagSource, Fix, Severity, SyntaxKind, SyntaxNode};
use sql_text::{TextRange, TextSize};

use crate::config::{LintConfig, RuleLevel};
use crate::rules;

/// What a rule reads about one statement.
pub struct LintCtx<'a> {
    pub dialect: &'a DialectCtx,
    pub parse: &'a Parse,
    pub scopes: &'a ScopeTree,
    pub context: &'a StmtContext,
    pub catalog: Option<&'a dyn CatalogView>,
}

/// What a rule needs to run (`alg/13` SQL-LINT-01 step 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AnalysisLevel {
    /// The statement's tree.
    Syntax,
    /// The tree and the scopes (resolution).
    Semantic,
    /// The catalog snapshot (off without one).
    Catalog,
}

/// A rule's group (the first part of its id).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleGroup {
    Correctness,
    Destructive,
    Suspicious,
    Migration,
    Style,
    /// The engine's own notes (`meta.*`).
    Meta,
}

/// Whether a rule's fix may be applied without asking (`Safe`: it never changes what the
/// statement means beyond its declared substitution, and is verified) or only on request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixSafety {
    None,
    Safe,
    Unsafe,
}

/// A rule's description.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RuleMeta {
    /// `group.name`, ASCII, never localized (`lint-<id>` is its Fluent message).
    pub id: &'static str,
    pub group: RuleGroup,
    pub level: AnalysisLevel,
    pub default_severity: Severity,
    pub fix: FixSafety,
    /// Whether the rule also runs on statements with parse errors.
    pub accepts_error_nodes: bool,
}

/// One lint rule.
pub trait Rule: Send + Sync {
    fn meta(&self) -> &'static RuleMeta;
    /// Whether the rule applies to the dialect (and its version) at all.
    fn applies_to(&self, _d: &DialectCtx) -> bool {
        true
    }
    /// The node kinds the rule is shown.
    fn subscribe(&self) -> &'static [SyntaxKind];
    /// Checks one node of a subscribed kind.
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, cfg: &LintConfig, sink: &mut Sink);

    // ## m5-t32 (R-M5-84): rules over the classifier's reading of the statement.
    /// Whether the rule reads the classifier's report ([`Rule::check_safety`]); the engine
    /// classifies a statement once, and only when such a rule runs on it.
    fn uses_safety(&self) -> bool {
        false
    }
    /// Checks the statement `stmt` with the classifier's `report` of its text (ranges in the
    /// report are relative to `stmt`'s start). Called once per statement, after the walk.
    fn check_safety(
        &self,
        _stmt: &SyntaxNode,
        _report: &SafetyReport,
        _cx: &LintCtx<'_>,
        _cfg: &LintConfig,
        _sink: &mut Sink,
    ) {
    }
}

/// The classifier's report of `stmt`'s text, read as T25's `safety` query reads it (syntax only:
/// no catalog, unknown lexing modes, one statement expected; R-M5-84).
fn classify_statement(stmt: &SyntaxNode, d: &DialectCtx) -> SafetyReport {
    let ctx = ClassifyCtx::new(*d, ClientFlavor::None, Expect::SingleStatement);
    sql_safety::classify(&stmt.text().to_string(), &ctx)
}

/// One finding of a rule, before the engine gives it its code and severity.
#[derive(Debug, Clone)]
struct Finding {
    range: TextRange,
    args: SmallVec<[DiagArg; 2]>,
    fixes: SmallVec<[Fix; 1]>,
}

/// Where a rule reports.
#[derive(Debug, Default)]
pub struct Sink {
    found: Vec<Finding>,
}

impl Sink {
    /// Reports `range` (statement offsets) with its message arguments and fixes.
    pub fn report(
        &mut self,
        range: TextRange,
        args: SmallVec<[DiagArg; 2]>,
        fixes: SmallVec<[Fix; 1]>,
    ) {
        self.found.push(Finding { range, args, fixes });
    }
}

// ---------------------------------------------------------------------------------------------
// The engine's own notes.

pub(crate) static UNUSED_SUPPRESSION: RuleMeta = RuleMeta {
    id: "meta.unused-suppression",
    group: RuleGroup::Meta,
    level: AnalysisLevel::Syntax,
    default_severity: Severity::Warning,
    fix: FixSafety::None,
    accepts_error_nodes: true,
};

pub(crate) static UNKNOWN_RULE: RuleMeta = RuleMeta {
    id: "meta.unknown-rule",
    group: RuleGroup::Meta,
    level: AnalysisLevel::Syntax,
    default_severity: Severity::Warning,
    fix: FixSafety::None,
    accepts_error_nodes: true,
};

pub(crate) static RULE_BUDGET: RuleMeta = RuleMeta {
    id: "meta.rule-budget",
    group: RuleGroup::Meta,
    level: AnalysisLevel::Syntax,
    default_severity: Severity::Info,
    fix: FixSafety::None,
    accepts_error_nodes: true,
};

const META: [&RuleMeta; 3] = [&UNUSED_SUPPRESSION, &UNKNOWN_RULE, &RULE_BUDGET];

/// The description of the rule `id` (a registered rule or a `meta.*` note).
pub fn rule_meta(id: &str) -> Option<&'static RuleMeta> {
    rules::registry()
        .iter()
        .map(|r| r.meta())
        .chain(META)
        .find(|m| m.id == id)
}

/// Every rule id the engine knows, the `meta.*` notes included.
pub fn rule_ids() -> Vec<&'static str> {
    rules::registry()
        .iter()
        .map(|r| r.meta().id)
        .chain(META.iter().map(|m| m.id))
        .collect()
}

/// Whether `name` (in a suppression or a setting) names a rule, a group of rules or `all`.
pub(crate) fn is_known_name(name: &str) -> bool {
    name == "all"
        || rule_ids()
            .iter()
            .any(|id| *id == name || id.strip_prefix(name).is_some_and(|r| r.starts_with('.')))
}

/// The diagnostic code of a rule id.
pub(crate) fn code_of(id: &str) -> std::sync::Arc<str> {
    std::sync::Arc::from(format!("lint.{id}"))
}

/// Whether the rule `meta` can run for this statement's context and configuration (its level
/// is on and its analysis level is available).
pub(crate) fn can_run(meta: &RuleMeta, cx_has_catalog: bool, cfg: &LintConfig) -> bool {
    cfg.level_of(meta) != RuleLevel::Off && (meta.level != AnalysisLevel::Catalog || cx_has_catalog)
}

/// The lint diagnostics of `stmt` (offsets of its own parse) from the registered rules.
pub fn lint_statement(stmt: &Stmt, cx: &LintCtx<'_>, cfg: &LintConfig) -> Vec<Diag> {
    lint_statement_with(rules::registry(), stmt, cx, cfg)
}

/// [`lint_statement`] with the given rules (tests, and rules a caller adds).
pub fn lint_statement_with(
    rules: &[&dyn Rule],
    stmt: &Stmt,
    cx: &LintCtx<'_>,
    cfg: &LintConfig,
) -> Vec<Diag> {
    let node = stmt.syntax();
    if node.kind() == SyntaxKind::UNKNOWN_STMT {
        return Vec::new();
    }
    let has_errors = !cx.parse.errors.is_empty() || has_error_node(node);
    let active: Vec<&dyn Rule> = rules
        .iter()
        .copied()
        .filter(|r| {
            let m = r.meta();
            can_run(m, cx.catalog.is_some(), cfg)
                && (!has_errors || m.accepts_error_nodes)
                && r.applies_to(cx.dialect)
        })
        .collect();
    if active.is_empty() {
        return Vec::new();
    }
    let mut state: Vec<RuleRun> = active.iter().map(|_| RuleRun::default()).collect();
    for ev in node.preorder() {
        let WalkEvent::Enter(n) = ev else { continue };
        let kind = n.kind();
        for (i, rule) in active.iter().enumerate() {
            let run = &mut state[i];
            if run.over || !rule.subscribe().contains(&kind) {
                continue;
            }
            let start = Instant::now();
            rule.check(&n, cx, cfg, &mut run.sink);
            run.spent += start.elapsed();
            if run.spent > cfg.budget {
                run.over = true;
            }
        }
    }
    // ## m5-t32 (R-M5-84): the classifier's report, computed once and only when a rule that
    // reads it is active. Its own time is the classifier's (bounded by its limits), not a
    // rule's: the budget counts each rule's own check.
    if active.iter().any(|r| r.uses_safety()) {
        let report = classify_statement(node, cx.dialect);
        for (i, rule) in active.iter().enumerate() {
            let run = &mut state[i];
            if run.over || !rule.uses_safety() {
                continue;
            }
            let start = Instant::now();
            rule.check_safety(node, &report, cx, cfg, &mut run.sink);
            run.spent += start.elapsed();
            if run.spent > cfg.budget {
                run.over = true;
            }
        }
    }
    let mut out = Vec::new();
    for (rule, run) in active.iter().zip(state) {
        let meta = rule.meta();
        if run.over {
            if let Some(severity) = cfg.level_of(&RULE_BUDGET).severity() {
                out.push(Diag {
                    range: node.text_range(),
                    severity,
                    source: DiagSource::Lint,
                    code: code_of(RULE_BUDGET.id),
                    args: smallvec![DiagArg::Sql(meta.id.into())],
                    fixes: SmallVec::new(),
                });
            }
            continue;
        }
        let Some(severity) = cfg.level_of(meta).severity() else {
            continue;
        };
        let code = code_of(meta.id);
        out.extend(run.sink.found.into_iter().map(|f| Diag {
            range: f.range,
            severity,
            source: DiagSource::Lint,
            code: code.clone(),
            args: f.args,
            fixes: if meta.fix == FixSafety::None {
                SmallVec::new()
            } else {
                f.fixes
            },
        }));
    }
    out.sort_by(|a, b| {
        (a.range.start(), a.range.end(), &a.code).cmp(&(b.range.start(), b.range.end(), &b.code))
    });
    out
}

#[derive(Default)]
struct RuleRun {
    sink: Sink,
    spent: Duration,
    over: bool,
}

/// Whether `n` holds an `ERROR` node.
fn has_error_node(n: &SyntaxNode) -> bool {
    n.descendants().any(|c| c.kind() == SyntaxKind::ERROR)
}

/// `diag` (and its fixes' edits) moved by `by` bytes: statement offsets to file offsets.
pub fn shifted(mut diag: Diag, by: TextSize) -> Diag {
    diag.range += by;
    for fix in &mut diag.fixes {
        for e in &mut fix.edits {
            e.delete += by;
        }
    }
    diag
}
