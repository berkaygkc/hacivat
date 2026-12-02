//! M5 Task 10: the INSP corpus rows (`sql-testkit`'s `corpus/datagrip/insp.toml`, ALG-TEST-01)
//! through `sql_lint::lint_statement`: the parity rows of the 20 v1 rules (`alg/13`
//! SQL-LINT-02).
//!
//! A row runs once its task (T31, T32) flips it from `pending` to `active`; the flipping task
//! also wires here what the row needs and the seam cannot take yet (the read-only connection
//! of INSP-26, Task 32). Until then an active row fails (F31).
//!
//! ## m5-t31: the eight T31 rows run as the editor does: the seed catalog through Task 5's
//! loader, each statement's scopes over it in a Playground context (`sql-resolve`, as
//! `sql-sema` builds them), the engine per statement, then the file's suppressions.

use sql_catalog::{CatalogView, MemCatalog};
use sql_dialect::DialectCtx;
use sql_lint::{LintConfig, LintCtx, apply_suppressions, lint_statement, shifted};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{CatalogLookup, NoCatalog, PinnedSession, StmtContext, build_scopes};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{Severity, SyntaxNode, TextRange, TextSize};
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
    if p.mode != sql_testkit::golden::ide::ResolveMode::Playground {
        return Err("Script mode is not wired into LintCtx yet".into());
    }
    let ctx: &DialectCtx = &p.ctx;
    let catalog: Option<MemCatalog> = match &p.catalog {
        Some(path) => {
            let json = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            Some(MemCatalog::from_json(&json).map_err(|e| format!("{e:?}"))?)
        }
        None => None,
    };
    let view = catalog.as_ref().map(|c| c as &dyn CatalogView);
    // Every rule at its default; the time budget roomy (a loaded test machine must not cut a
    // rule; `engine.rs` tests the budget).
    let cfg = LintConfig {
        budget: std::time::Duration::from_secs(10),
        ..LintConfig::default()
    };
    let context = StmtContext::from_session(PinnedSession::unknown());
    let ranges = p.statements();
    let mut all = Vec::new();
    for range in &ranges {
        let parse = parse_statement(
            &p.text[range.clone()],
            ctx,
            ParseMode::Tolerant,
            Limits::EDITOR,
        );
        // ## m5-t04a: the parse's root is the file; its one statement is the first child.
        let stmt = SyntaxNode::new_root(parse.green.clone())
            .first_child()
            .and_then(Stmt::cast)
            .ok_or("the statement's root holds no statement")?;
        let scopes = match view {
            Some(v) => build_scopes(&stmt, ctx, &CatalogLookup::new(v, &context)),
            None => build_scopes(&stmt, ctx, &NoCatalog::new(ctx.id)),
        };
        let cx = LintCtx {
            dialect: ctx,
            parse: &parse,
            scopes: &scopes,
            context: &context,
            catalog: view,
        };
        let at = TextSize::from(range.start as u32);
        all.extend(
            lint_statement(&stmt, &cx, &cfg)
                .into_iter()
                .map(|d| shifted(d, at)),
        );
    }
    let stmts: Vec<TextRange> = ranges
        .iter()
        .map(|r| TextRange::new(TextSize::from(r.start as u32), TextSize::from(r.end as u32)))
        .collect();
    let diags = apply_suppressions(&p.text, ctx, &cfg, view.is_some(), &stmts, all)
        .into_iter()
        .map(|d| DiagOut {
            rule: d.code.strip_prefix("lint.").unwrap_or(&d.code).to_owned(),
            severity: severity(d.severity),
            range: usize::from(d.range.start())..usize::from(d.range.end()),
        })
        .collect();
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
    // ## m5-t31: INSP-01, -02, -03, -05, -06, -07, -12 and -13 run.
    assert!(tally.ran >= 8, "{tally:?}");
}

/// The M5 gate: every INSP parity row is flipped and runs.
#[test]
#[ignore = "M5 gate: no pending INSP row"]
fn no_pending_insp_rows_at_the_gate() {
    assert_eq!(pending(&FAMILIES), Vec::<String>::new());
}
