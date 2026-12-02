//! M5 Task 1a: the IDE seams fail closed (F31) until Tasks 24, 33a-35.
//! ## m5-t24: roles and folds are Task 24's (the last test).

use sql_dialect::{DialectCtx, DialectId};
use sql_ide::{
    CompletionConfig, Trigger, ValidFor, completions, diagnostics, folding_ranges, hover,
    syntax_roles,
};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_sema::{FileId, SqlDb};
use sql_text::{TextRange, TextSize};

// ## m5-t33a: completion is implemented (`tests/completion_context.rs`, the corpus); a file the
// database does not hold still answers an empty, complete list.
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

// ## m5-t35: hover and diagnostics are implemented (`tests/{hover,diagnostics}.rs`); a file the
// database does not hold still answers nothing.
#[test]
fn unknown_file_hover_and_diagnostics_answer_nothing() {
    let a = SqlDb::new().analysis();
    assert_eq!(hover(&a, FileId(0), TextSize::from(0)), Ok(None));
    assert_eq!(
        diagnostics(&a, FileId(0), TextRange::up_to(TextSize::from(10))),
        Ok(Vec::new())
    );
}

// ## m5-t24: the roles and fold seams are implemented (`tests/{syntax_roles,folding}.rs`); a
// statement with nothing to say still answers nothing.
#[test]
fn roles_and_folds_of_a_bare_statement_are_empty() {
    let ctx = DialectCtx::new(DialectId::Postgres, None);
    let p = parse_statement("SELECT 1", &ctx, ParseMode::Tolerant, Limits::EDITOR);
    assert!(syntax_roles(&p, &ctx, TextRange::up_to(TextSize::from(8))).is_empty());
    assert!(folding_ranges(&p).is_empty());
}
