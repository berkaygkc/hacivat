//! Lint rules `destructive` (Task 32; `alg/13` SQL-LINT-02 rows 13-16; R-M5-84).
//!
//! These rules are the classifier's SAFE-07 reasons (`sql_safety::StmtReport::destructive`) as
//! lint diagnostics, so they carry the same codes by construction and are never weaker than
//! what Run will ask about:
//!
//! | SAFE-07 reason | rule |
//! |---|---|
//! | `NoWhere` on a `DELETE` | 13 `delete-without-where` |
//! | `NoWhere` on an `UPDATE` | 14 `update-without-where` |
//! | `AlwaysTrue` | 15 `always-true-where` |
//! | `JoinWithoutOn` | 16 `join-without-on` |
//!
//! The engine classifies the statement once (T25's syntax-only reading: no catalog, unknown
//! lexing modes, one statement), only when one of these rules (or rule 17) runs. The range is
//! the `UPDATE` or `DELETE` the reason's target belongs to in our tree (a data-modifying CTE's
//! own `DELETE`, the whole statement otherwise); the argument is the target as written.

use smallvec::{SmallVec, smallvec};
use sql_safety::{DestructiveKind, DestructiveReason, SafetyReport, StmtKind};
use sql_syntax::{DiagArg, Severity, SyntaxKind, SyntaxNode};
use sql_text::{TextRange, TextSize};

use crate::config::LintConfig;
use crate::engine::{AnalysisLevel, FixSafety, LintCtx, Rule, RuleGroup, RuleMeta, Sink};

/// Rules 13-16, in SQL-LINT-02's order.
pub static RULES: &[&dyn Rule] = &[
    &Destructive(Which::DeleteWithoutWhere),
    &Destructive(Which::UpdateWithoutWhere),
    &Destructive(Which::AlwaysTrueWhere),
    &Destructive(Which::JoinWithoutOn),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    DeleteWithoutWhere,
    UpdateWithoutWhere,
    AlwaysTrueWhere,
    JoinWithoutOn,
}

const fn meta(id: &'static str) -> RuleMeta {
    RuleMeta {
        id,
        group: RuleGroup::Destructive,
        level: AnalysisLevel::Syntax,
        default_severity: Severity::Warning,
        fix: FixSafety::None,
        accepts_error_nodes: false,
    }
}

static DELETE_WITHOUT_WHERE: RuleMeta = meta("destructive.delete-without-where");
static UPDATE_WITHOUT_WHERE: RuleMeta = meta("destructive.update-without-where");
static ALWAYS_TRUE_WHERE: RuleMeta = meta("destructive.always-true-where");
static JOIN_WITHOUT_ON: RuleMeta = meta("destructive.join-without-on");

struct Destructive(Which);

/// The trimmed range of `n` (its first to its last code token).
fn trimmed_range(n: &SyntaxNode) -> TextRange {
    let mut toks = n
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia());
    match toks.next() {
        Some(a) => {
            let end = toks.last().unwrap_or_else(|| a.clone()).text_range().end();
            TextRange::new(a.text_range().start(), end)
        }
        None => n.text_range(),
    }
}

/// The `UPDATE` or `DELETE` node of our tree holding `at` (statement-relative offset).
fn dml_at(stmt: &SyntaxNode, at: TextSize) -> Option<SyntaxNode> {
    let tok = stmt
        .token_at_offset(stmt.text_range().start() + at)
        .right_biased()?;
    tok.parent_ancestors()
        .take_while(|a| stmt.text_range().contains_range(a.text_range()))
        .find(|a| matches!(a.kind(), SyntaxKind::DELETE_STMT | SyntaxKind::UPDATE_STMT))
}

/// The rule a SAFE-07 reason is, and the node it covers.
fn place(
    stmt: &SyntaxNode,
    kind: StmtKind,
    r: &DestructiveReason,
) -> Option<(Which, Option<SyntaxNode>)> {
    let dml = dml_at(stmt, r.range.start());
    let which = match r.kind {
        DestructiveKind::NoWhere => {
            let delete = match &dml {
                Some(n) => n.kind() == SyntaxKind::DELETE_STMT,
                None => kind != StmtKind::Update,
            };
            if delete {
                Which::DeleteWithoutWhere
            } else {
                Which::UpdateWithoutWhere
            }
        }
        DestructiveKind::AlwaysTrue => Which::AlwaysTrueWhere,
        DestructiveKind::JoinWithoutOn => Which::JoinWithoutOn,
        _ => return None,
    };
    Some((which, dml))
}

/// The reason's target as written (the text at its range), else its name.
fn target_text(stmt_text: &str, r: &DestructiveReason) -> String {
    let written = stmt_text
        .get(usize::from(r.range.start())..usize::from(r.range.end()))
        .unwrap_or_default()
        .trim();
    if !written.is_empty() {
        return written.to_owned();
    }
    r.target
        .as_ref()
        .map(|t| {
            t.name
                .parts
                .iter()
                .map(|p| p.text.as_ref())
                .collect::<Vec<_>>()
                .join(".")
        })
        .unwrap_or_default()
}

impl Rule for Destructive {
    fn meta(&self) -> &'static RuleMeta {
        match self.0 {
            Which::DeleteWithoutWhere => &DELETE_WITHOUT_WHERE,
            Which::UpdateWithoutWhere => &UPDATE_WITHOUT_WHERE,
            Which::AlwaysTrueWhere => &ALWAYS_TRUE_WHERE,
            Which::JoinWithoutOn => &JOIN_WITHOUT_ON,
        }
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[]
    }
    fn check(&self, _node: &SyntaxNode, _cx: &LintCtx<'_>, _cfg: &LintConfig, _sink: &mut Sink) {}
    fn uses_safety(&self) -> bool {
        true
    }
    fn check_safety(
        &self,
        stmt: &SyntaxNode,
        report: &SafetyReport,
        _cx: &LintCtx<'_>,
        _cfg: &LintConfig,
        sink: &mut Sink,
    ) {
        let text = stmt.text().to_string();
        let mut seen: Vec<TextRange> = Vec::new();
        for item in &report.items {
            for r in &item.destructive {
                let Some((which, dml)) = place(stmt, item.kind, r) else {
                    continue;
                };
                if which != self.0 {
                    continue;
                }
                let range = trimmed_range(dml.as_ref().unwrap_or(stmt));
                // Several readings (lexing modes) may give the same reason.
                if seen.contains(&range) {
                    continue;
                }
                seen.push(range);
                sink.report(
                    range,
                    smallvec![DiagArg::Sql(target_text(&text, r).into())],
                    SmallVec::new(),
                );
            }
        }
    }
}
