//! M5 Task 31: the lint engine (`alg/13` SQL-LINT-01 steps 1 and 3): the active rule set
//! (defaults < user settings < `.hacivat/sql.toml` < the file's `-- hacivat-ignore-all`), the
//! analysis levels (Catalog rules off without a snapshot), statements with errors, node-kind
//! subscriptions and the per-rule time budget.

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use sql_dialect::DialectCtx;
use sql_lint::{
    AnalysisLevel, FixSafety, LintConfig, LintCtx, Rule, RuleGroup, RuleLevel, RuleMeta, Sink,
    lint_statement, lint_statement_with, rule_ids, rule_meta,
};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{NoCatalog, ScopeTree, StmtContext, build_scopes};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{Diag, Severity, SyntaxKind, SyntaxNode};
use support::{big, found, lint_text, pairs, pg, seed};

/// The statement of `text` and its parse, scopes over no catalog.
fn with_stmt<T>(d: &DialectCtx, text: &str, f: impl FnOnce(&Stmt, &LintCtx<'_>) -> T) -> T {
    let parse = parse_statement(text, d, ParseMode::Tolerant, Limits::EDITOR);
    let root = SyntaxNode::new_root(parse.green.clone());
    let stmt = root
        .first_child()
        .and_then(Stmt::cast)
        .expect("a statement");
    let scopes = build_scopes(&stmt, d, &NoCatalog::new(d.id));
    let ctx = StmtContext::unknown();
    let cx = LintCtx {
        dialect: d,
        parse: &parse,
        scopes: &scopes,
        context: &ctx,
        catalog: None,
    };
    f(&stmt, &cx)
}

fn codes(diags: &[Diag]) -> Vec<String> {
    let mut out: Vec<String> = diags.iter().map(|d| d.code.to_string()).collect();
    out.sort();
    out
}

#[test]
fn the_registry_holds_rules_one_to_ten_with_their_defaults() {
    let want = [
        (
            "correctness.unknown-relation",
            AnalysisLevel::Catalog,
            Severity::Error,
            FixSafety::None,
        ),
        (
            "correctness.unknown-column",
            AnalysisLevel::Catalog,
            Severity::Error,
            FixSafety::None,
        ),
        (
            "correctness.ambiguous-column",
            AnalysisLevel::Semantic,
            Severity::Error,
            FixSafety::Safe,
        ),
        (
            "correctness.null-comparison",
            AnalysisLevel::Syntax,
            Severity::Warning,
            FixSafety::Safe,
        ),
        (
            "correctness.insert-values-count",
            AnalysisLevel::Catalog,
            Severity::Error,
            FixSafety::None,
        ),
        (
            "correctness.null-into-not-null",
            AnalysisLevel::Catalog,
            Severity::Warning,
            FixSafety::None,
        ),
        (
            "correctness.insert-into-generated",
            AnalysisLevel::Catalog,
            Severity::Warning,
            FixSafety::None,
        ),
        (
            "correctness.missing-group-by",
            AnalysisLevel::Semantic,
            Severity::Warning,
            FixSafety::None,
        ),
        (
            "correctness.derived-table-alias",
            AnalysisLevel::Syntax,
            Severity::Error,
            FixSafety::Safe,
        ),
        (
            "correctness.set-op-column-count",
            AnalysisLevel::Semantic,
            Severity::Error,
            FixSafety::None,
        ),
    ];
    for (id, level, severity, fix) in want {
        let m = rule_meta(id).unwrap_or_else(|| panic!("{id} is registered"));
        assert_eq!(
            (m.level, m.default_severity, m.fix),
            (level, severity, fix),
            "{id}"
        );
        assert_eq!(m.group, RuleGroup::Correctness, "{id}");
    }
    let ids = rule_ids();
    for meta in [
        "meta.unused-suppression",
        "meta.unknown-rule",
        "meta.rule-budget",
    ] {
        assert!(ids.contains(&meta), "{meta}");
    }
}

#[test]
fn settings_layers_override_defaults_in_order() {
    let mut user = LintConfig::default();
    user.set("correctness", RuleLevel::Off);
    user.set("correctness.null-comparison", RuleLevel::Error);
    let mut project = LintConfig::default();
    project.set("correctness.unknown-column", RuleLevel::Info);
    let merged = LintConfig::layered(&user, &project);
    let level = |cfg: &LintConfig, id: &str| cfg.level_of(rule_meta(id).expect("a rule"));
    // The user's rule id beats the user's group; the project's rule id beats the user's group.
    assert_eq!(
        level(&merged, "correctness.null-comparison"),
        RuleLevel::Error
    );
    assert_eq!(
        level(&merged, "correctness.unknown-column"),
        RuleLevel::Info
    );
    assert_eq!(
        level(&merged, "correctness.unknown-relation"),
        RuleLevel::Off
    );
    // A higher layer's group setting overrides a lower layer's rule setting.
    let mut off = LintConfig::default();
    off.set("correctness", RuleLevel::Off);
    let merged = LintConfig::layered(&user, &off);
    assert_eq!(
        level(&merged, "correctness.null-comparison"),
        RuleLevel::Off
    );
    // Nothing set: the rule's default.
    assert_eq!(
        level(&LintConfig::default(), "correctness.null-comparison"),
        RuleLevel::Warning
    );
    assert_eq!(RuleLevel::parse("warning"), Some(RuleLevel::Warning));
    assert_eq!(RuleLevel::parse("loud"), None);
}

#[test]
fn a_level_setting_changes_the_severity_or_silences() {
    let text = "SELECT * FROM customers WHERE city = NULL";
    let run = |cfg: LintConfig| {
        big(move || {
            let cat = seed();
            lint_text(&pg(), text, Some(&cat), &cfg)
        })
    };
    let mut err = LintConfig::default();
    err.set("correctness.null-comparison", RuleLevel::Error);
    let got = run(err);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].severity, Severity::Error);
    let mut off = LintConfig::default();
    off.set("correctness.null-comparison", RuleLevel::Off);
    assert!(run(off).is_empty());
}

#[test]
fn catalog_rules_are_off_without_a_snapshot() {
    let text = "SELECT nope FROM nope_table";
    let with = big(move || {
        let cat = seed();
        found(
            text,
            &lint_text(&pg(), text, Some(&cat), &LintConfig::default()),
        )
    });
    assert_eq!(
        with,
        pairs(&[("correctness.unknown-relation", "nope_table")])
    );
    let without = big(move || found(text, &lint_text(&pg(), text, None, &LintConfig::default())));
    assert_eq!(without, Vec::<(String, String)>::new());
}

#[test]
fn statements_with_parse_errors_and_unknown_statements_are_skipped() {
    big(|| {
        let d = pg();
        // A parse error in the statement: rules that do not accept error nodes stay silent.
        let broken = with_stmt(&d, "SELECT * FROM t WHERE a = NULL AND (", |s, cx| {
            assert!(!cx.parse.errors.is_empty());
            lint_statement(s, cx, &LintConfig::default())
        });
        assert_eq!(codes(&broken), Vec::<String>::new());
        let unknown = with_stmt(&d, "FROBNICATE a = NULL", |s, cx| {
            assert_eq!(s.syntax().kind(), SyntaxKind::UNKNOWN_STMT);
            lint_statement(s, cx, &LintConfig::default())
        });
        assert_eq!(codes(&unknown), Vec::<String>::new());
        // The same comparison in a clean statement reports.
        let clean = with_stmt(&d, "SELECT * FROM t WHERE a = NULL", |s, cx| {
            lint_statement(s, cx, &LintConfig::default())
        });
        assert_eq!(
            codes(&clean),
            vec!["lint.correctness.null-comparison".to_owned()]
        );
    });
}

static COUNT_META: RuleMeta = RuleMeta {
    id: "test.count-literals",
    group: RuleGroup::Suspicious,
    level: AnalysisLevel::Syntax,
    default_severity: Severity::Info,
    fix: FixSafety::None,
    accepts_error_nodes: false,
};

/// Counts the nodes it is shown and reports each literal.
struct CountLiterals(AtomicUsize);

impl Rule for CountLiterals {
    fn meta(&self) -> &'static RuleMeta {
        &COUNT_META
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::LITERAL]
    }
    fn check(&self, node: &SyntaxNode, _cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        assert_eq!(
            node.kind(),
            SyntaxKind::LITERAL,
            "only subscribed kinds are dispatched"
        );
        self.0.fetch_add(1, Ordering::Relaxed);
        sink.report(node.text_range(), Default::default(), Default::default());
    }
}

static SLOW_META: RuleMeta = RuleMeta {
    id: "test.slow",
    group: RuleGroup::Suspicious,
    level: AnalysisLevel::Syntax,
    default_severity: Severity::Warning,
    fix: FixSafety::None,
    accepts_error_nodes: false,
};

/// Takes 15 ms per literal (three times the 5 ms budget) and reports each one.
struct Slow(AtomicUsize);

impl Rule for Slow {
    fn meta(&self) -> &'static RuleMeta {
        &SLOW_META
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::LITERAL]
    }
    fn check(&self, node: &SyntaxNode, _cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        self.0.fetch_add(1, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(15));
        sink.report(node.text_range(), Default::default(), Default::default());
    }
}

#[test]
fn node_kind_subscriptions_dispatch_only_their_kinds() {
    big(|| {
        let d = pg();
        let rule = CountLiterals(AtomicUsize::new(0));
        let roomy = LintConfig {
            budget: Duration::from_secs(60),
            ..LintConfig::default()
        };
        let got = with_stmt(&d, "SELECT 1, 'a', b, 2 + 3 FROM t", |s, cx| {
            lint_statement_with(&[&rule], s, cx, &roomy)
        });
        assert_eq!(rule.0.load(Ordering::Relaxed), 4);
        assert_eq!(got.len(), 4);
        assert!(got.iter().all(|d| &*d.code == "lint.test.count-literals"));
    });
}

#[test]
fn rule_budget_is_enforced() {
    big(|| {
        let d = pg();
        let slow = Slow(AtomicUsize::new(0));
        let text = "SELECT 1, 2, 3, 4, 5, 6, 7, 8";
        let cfg = LintConfig {
            budget: Duration::from_millis(5),
            ..LintConfig::default()
        };
        let got = with_stmt(&d, text, |s, cx| lint_statement_with(&[&slow], s, cx, &cfg));
        // The slow rule ran once, went over 5 ms and was stopped for this statement: none of
        // its findings is reported (a partial answer could be wrong), the budget note is.
        assert_eq!(slow.0.load(Ordering::Relaxed), 1);
        assert!(!got.iter().any(|d| &*d.code == "lint.test.slow"));
        let note: Vec<&Diag> = got
            .iter()
            .filter(|d| &*d.code == "lint.meta.rule-budget")
            .collect();
        assert_eq!(note.len(), 1);
        assert_eq!(note[0].severity, Severity::Info);
        assert_eq!(
            note[0].args.first(),
            Some(&sql_syntax::DiagArg::Sql("test.slow".into()))
        );
        assert_eq!(usize::from(note[0].range.end()), text.len());
        // The default budget is 5 ms per rule per statement.
        assert_eq!(LintConfig::default().budget, Duration::from_millis(5));
        // A rule with a budget it does not reach reports everything.
        let roomy = LintConfig {
            budget: Duration::from_secs(60),
            ..LintConfig::default()
        };
        let fast = CountLiterals(AtomicUsize::new(0));
        let got = with_stmt(&d, text, |s, cx| {
            lint_statement_with(&[&fast], s, cx, &roomy)
        });
        assert_eq!(got.len(), 8);
    });
}

#[test]
fn an_empty_scope_tree_reports_no_semantic_finding() {
    big(|| {
        let d = pg();
        let parse = parse_statement(
            "SELECT id FROM customers, orders",
            &d,
            ParseMode::Tolerant,
            Limits::EDITOR,
        );
        let root = SyntaxNode::new_root(parse.green.clone());
        let stmt = root
            .first_child()
            .and_then(Stmt::cast)
            .expect("a statement");
        let cat = seed();
        let ctx = StmtContext::unknown();
        let cx = LintCtx {
            dialect: &d,
            parse: &parse,
            scopes: &ScopeTree::default(),
            context: &ctx,
            catalog: Some(&cat),
        };
        assert!(lint_statement(&stmt, &cx, &LintConfig::default()).is_empty());
    });
}
