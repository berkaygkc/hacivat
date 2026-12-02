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
//!
//! ## m5-t32: INSP-04, -08, -14 and -26 run too: Script mode (INSP-14) folds the earlier
//! statements' effects over the catalog's overlay, and `connection.read_only` (INSP-26) is the
//! connection's policy profile (R-M5-84).

use sql_catalog::{CatalogView, MemCatalog};
use sql_dialect::DialectCtx;
use sql_lint::{LintConfig, LintCtx, apply_suppressions, lint_statement, shifted};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_safety::Profile;
use std::sync::Arc;

use sql_resolve::{
    CatalogLookup, NoCatalog, PinnedSession, ResolveMode, StmtContext, StmtEffects, build_scopes,
    fold_effects, overlay_view, stmt_effects,
};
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
    // ## m5-t32: `connection.read_only` (INSP-26) is the connection's policy profile
    // (`LintConfig::connection_profile`, R-M5-84); any other setting is not wired.
    let mut profile = None;
    for (key, value) in &p.settings {
        match (key.as_str(), value.as_bool()) {
            ("connection.read_only", Some(true)) => profile = Some(Profile::ReadOnly),
            ("connection.read_only", Some(false)) => profile = Some(Profile::ReadWriteDml),
            _ => return Err(format!("setting {key} is not wired into LintCtx yet")),
        }
    }
    // ## m5-t32: Script mode (INSP-14) as `sql-sema` reads a script: each statement's context
    // is the earlier statements' effects folded in (`fold_effects`), over the catalog with the
    // file's deltas on top (`overlay_view`).
    let script = p.mode == sql_testkit::golden::ide::ResolveMode::Script;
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
        connection_profile: profile,
        ..LintConfig::default()
    };
    let start = StmtContext::from_session(PinnedSession::unknown());
    let base: Option<Arc<dyn CatalogView>> =
        catalog.clone().map(|c| Arc::new(c) as Arc<dyn CatalogView>);
    let mut effects: Vec<Arc<StmtEffects>> = Vec::new();
    let ranges = p.statements();
    let mut all = Vec::new();
    for range in &ranges {
        let context = if script {
            fold_effects(&start, &effects, ResolveMode::Script)
        } else {
            start.clone()
        };
        let overlay = match (&base, script) {
            (Some(b), true) => Some(overlay_view(b.clone(), &context)),
            _ => None,
        };
        let view: Option<&dyn CatalogView> = match &overlay {
            Some(o) => Some(o as &dyn CatalogView),
            None => view,
        };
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
        let scopes = match (&overlay, view) {
            (Some(o), _) => build_scopes(&stmt, ctx, &CatalogLookup::overlay(o, &context)),
            (None, Some(v)) => build_scopes(&stmt, ctx, &CatalogLookup::new(v, &context)),
            (None, None) => build_scopes(&stmt, ctx, &NoCatalog::new(ctx.id)),
        };
        effects.push(Arc::new(stmt_effects(&stmt, ctx)));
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
    // ## m5-t32: and INSP-04, -08, -14 and -26: all twelve.
    assert_eq!(tally.ran, 12, "{tally:?}");
}

/// The M5 gate: every INSP parity row is flipped and runs.
#[test]
#[ignore = "M5 gate: no pending INSP row"]
fn no_pending_insp_rows_at_the_gate() {
    assert_eq!(pending(&FAMILIES), Vec::<String>::new());
}
