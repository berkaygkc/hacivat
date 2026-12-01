//! M5 Task 1a: the IDE seams fail closed (F31) until Tasks 24, 33a-35.

use sql_dialect::{DialectCtx, DialectId};
use sql_ide::{
    CompletionConfig, Trigger, ValidFor, completions, diagnostics, folding_ranges, hover,
    syntax_roles,
};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_sema::{FileId, SqlDb};
use sql_text::{TextRange, TextSize};

#[test]
fn stub_completion_is_empty_and_complete() {
    let db = SqlDb::new();
    let a = db.analysis();
    for trigger in [Trigger::Invoked, Trigger::Typing, Trigger::Character('.')] {
        let at = TextSize::from(7);
        let l = completions(&a, FileId(0), at, trigger, &CompletionConfig::default()).unwrap();
        assert!(l.items.is_empty());
        assert!(!l.is_incomplete);
        assert_eq!(l.replace_range, TextRange::empty(at));
        assert_eq!(l.valid_for, ValidFor::Nothing);
    }
}

#[test]
fn stub_hover_and_diagnostics_answer_nothing() {
    let a = SqlDb::new().analysis();
    assert_eq!(hover(&a, FileId(0), TextSize::from(0)), Ok(None));
    assert_eq!(
        diagnostics(&a, FileId(0), TextRange::up_to(TextSize::from(10))),
        Ok(Vec::new())
    );
}

#[test]
fn stub_roles_and_folds_are_empty() {
    let p = parse_statement(
        "SELECT a FROM t",
        &DialectCtx::new(DialectId::Postgres, None),
        ParseMode::Tolerant,
        Limits::EDITOR,
    );
    assert!(syntax_roles(&p, TextRange::up_to(TextSize::from(15))).is_empty());
    assert!(folding_ranges(&p).is_empty());
}
