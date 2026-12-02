//! M5 Task 1a: the lint seams fail closed (F31) until Tasks 31 and 32 (## m5-t31: the fix seam
//! now refuses what is not a closed fix form).

use std::sync::Arc;

use smallvec::smallvec;
use sql_dialect::{DialectCtx, DialectId};
use sql_lint::{FixError, FixPick, LintConfig, LintCtx, apply_fixes, lint_statement};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{ScopeTree, StmtContext};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{Diag, DiagSource, Fix, Severity, SyntaxNode};
use sql_text::{TextEdit, TextRange, TextSize};

#[test]
fn stub_lint_reports_nothing() {
    let d = DialectCtx::new(DialectId::Postgres, None);
    let p = parse_statement("DELETE FROM t", &d, ParseMode::Tolerant, Limits::EDITOR);
    // ## m5-t04a: the parse's root is the file; its one statement is the first child.
    let stmt = SyntaxNode::new_root(p.green.clone())
        .first_child()
        .and_then(Stmt::cast)
        .expect("the stub's UNKNOWN_STMT");
    let cx = LintCtx {
        dialect: &d,
        parse: &p,
        scopes: &ScopeTree::default(),
        context: &StmtContext::unknown(),
        catalog: None,
    };
    assert!(lint_statement(&stmt, &cx, &LintConfig::default()).is_empty());
}

/// ## m5-t31: the stub's "never applies" became "never applies a fix outside the closed forms"
/// (R-M5-77): a keyword-case fix is no lint fix form, so it is refused and nothing is written.
#[test]
fn a_fix_outside_the_closed_forms_is_never_applied() {
    let d = DialectCtx::new(DialectId::Postgres, None);
    let diag = Diag {
        range: TextRange::up_to(TextSize::from(6)),
        severity: Severity::Warning,
        source: DiagSource::Lint,
        code: Arc::from("lint.style.keyword-case"),
        args: smallvec![],
        fixes: smallvec![Fix {
            code: Arc::from("upper"),
            edits: vec![TextEdit {
                delete: TextRange::up_to(TextSize::from(6)),
                insert: "SELECT".into(),
            }],
        }],
    };
    // Picked by the user: refused as no fix form. "All" takes only the safe fixes of known
    // rules, so it finds nothing to apply.
    for (pick, why) in [
        (FixPick::One(0), FixError::UnknownFix),
        (FixPick::All, FixError::NoFix),
    ] {
        assert_eq!(
            apply_fixes("select 1", std::slice::from_ref(&diag), pick, &d),
            Err(why)
        );
    }
}
