//! M5 Task 1a: the lint seams fail closed (F31) until Tasks 31 and 32.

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

#[test]
fn stub_never_applies_a_fix() {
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
    for pick in [FixPick::One(0), FixPick::All] {
        assert_eq!(
            apply_fixes("select 1", std::slice::from_ref(&diag), pick, &d),
            Err(FixError::NotImplemented)
        );
    }
}
