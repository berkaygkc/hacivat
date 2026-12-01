//! M5 Task 10: the INSP corpus rows (`sql-testkit`'s `corpus/datagrip/insp.toml`, ALG-TEST-01)
//! through `sql_lint::lint_statement`: the parity rows of the 20 v1 rules (`alg/13`
//! SQL-LINT-02).
//!
//! A row runs once its task (T31, T32) flips it from `pending` to `active`; the flipping task
//! also wires here what the row needs and the seam cannot take yet (the seed catalog through
//! Task 5's loader, the scopes and statement context from `sql-sema`, the read-only
//! connection of INSP-26). Until then an active row fails (F31): the seam reports nothing,
//! which fails every row.

use sql_dialect::DialectCtx;
use sql_lint::{LintConfig, LintCtx, lint_statement};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{ScopeTree, StmtContext};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{Severity, SyntaxNode};
use sql_testkit::golden::ide::{
    CaseKind, DiagOut, IdeCase, LintOut, Prepared, check_lint, pending, run_active,
};

const FAMILIES: [&str; 1] = ["insp"];

fn severity(s: Severity) -> String {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
    }
    .to_owned()
}

/// The lint diagnostics of every statement of the row's text.
fn lint(_case: &IdeCase, p: &Prepared) -> Result<LintOut, String> {
    if let Some(key) = p.settings.keys().next() {
        return Err(format!("setting {key} is not wired into LintCtx yet"));
    }
    let ctx: &DialectCtx = &p.ctx;
    let mut diags = Vec::new();
    for range in p.statements() {
        let parse = parse_statement(
            &p.text[range.clone()],
            ctx,
            ParseMode::Tolerant,
            Limits::EDITOR,
        );
        let stmt = Stmt::cast(SyntaxNode::new_root(parse.green.clone()))
            .ok_or("the statement's root is not a statement")?;
        // Task 31 builds the scopes, the statement context and the seed catalog here.
        let cx = LintCtx {
            dialect: ctx,
            parse: &parse,
            scopes: &ScopeTree::default(),
            context: &StmtContext::unknown(),
            catalog: None,
        };
        for d in lint_statement(&stmt, &cx, &LintConfig::default()) {
            let rule = d.code.strip_prefix("lint.").unwrap_or(&d.code).to_owned();
            diags.push(DiagOut {
                rule,
                severity: severity(d.severity),
                range: range.start + usize::from(d.range.start())
                    ..range.start + usize::from(d.range.end()),
            });
        }
    }
    Ok(LintOut { diags })
}

/// `f` on a 16 MiB thread, as every parse runs (R-M5-25).
fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let thread = sql_text::stack::spawn_big_stack("insp-corpus".into(), f).expect("a thread");
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

#[test]
fn insp_cases_for_the_twenty_rules() {
    let tally = on_big_stack(|| {
        run_active(&FAMILIES, &[CaseKind::Lint], |case, p| {
            let out = lint(case, p)?;
            check_lint(case, p, &out)
        })
    });
    // INSP 30: the 12 parity rows of the v1 rules run, 18 are `v1.x-rule` skips.
    assert_eq!(tally.skipped, 18);
    assert_eq!(tally.divergent, 0);
    assert_eq!(tally.ran + tally.pending, 12);
}

/// The M5 gate: every INSP parity row is flipped and runs.
#[test]
#[ignore = "M5 gate: no pending INSP row"]
fn no_pending_insp_rows_at_the_gate() {
    assert_eq!(pending(&FAMILIES), Vec::<String>::new());
}
