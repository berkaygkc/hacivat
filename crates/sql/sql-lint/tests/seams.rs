//! M5 Task 1a: the lint seams fail closed (F31) until Tasks 31 and 32 (## m5-t31: the fix seam
//! now refuses what is not a closed fix form; ## m5-t32: `DELETE FROM t` now reports rule 13).

use std::sync::Arc;

use smallvec::smallvec;
use sql_dialect::{DialectCtx, DialectId};
use sql_lint::{FixError, FixPick, LintConfig, LintCtx, apply_fixes, lint_statement};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{ScopeTree, StmtContext};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{Diag, DiagSource, Fix, Severity, SyntaxNode};
use sql_text::{TextEdit, TextRange, TextSize};

/// ## m5-t32: the stub's "reports nothing" became the SQL-LINT-01 test case: `DELETE FROM t`
/// is exactly `destructive.delete-without-where` (rule 13), over the whole statement.
#[test]
fn delete_from_t_is_delete_without_where() {
    let d = DialectCtx::new(DialectId::Postgres, None);
    let p = parse_statement("DELETE FROM t", &d, ParseMode::Tolerant, Limits::EDITOR);
    // ## m5-t04a: the parse's root is the file; its one statement is the first child.
    let stmt = SyntaxNode::new_root(p.green.clone())
        .first_child()
        .and_then(Stmt::cast)
        .expect("a statement");
    let cx = LintCtx {
        dialect: &d,
        parse: &p,
        scopes: &ScopeTree::default(),
        context: &StmtContext::unknown(),
        catalog: None,
    };
    let diags = lint_statement(&stmt, &cx, &LintConfig::default());
    let got: Vec<(&str, TextRange, Severity)> = diags
        .iter()
        .map(|x| (&*x.code, x.range, x.severity))
        .collect();
    assert_eq!(
        got,
        [(
            "lint.destructive.delete-without-where",
            TextRange::up_to(TextSize::from(13)),
            Severity::Warning
        )]
    );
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
