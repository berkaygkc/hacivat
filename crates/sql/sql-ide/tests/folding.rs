//! M5 Task 24: parser fold candidates (UI-EDIT-10 step 1).

use sql_dialect::{DialectCtx, DialectId};
use sql_ide::{FoldCandidateKind as K, folding_ranges};
use sql_parser::{Limits, ParseMode, parse_statement};

/// The candidates of `text` under `d`, as `(folded text, kind)`.
fn folds(d: DialectId, text: &str) -> Vec<(String, K)> {
    let p = parse_statement(
        text,
        &DialectCtx::new(d, None),
        ParseMode::Tolerant,
        Limits::EDITOR,
    );
    folding_ranges(&p)
        .into_iter()
        .map(|c| {
            let r = usize::from(c.range.start())..usize::from(c.range.end());
            (text[r].to_owned(), c.kind)
        })
        .collect()
}

/// `INSERT … VALUES` rows fold as one list, from the first row to the end of the last; each
/// row and the column list are groups of their own.
#[test]
fn values_rows_fold() {
    let text = "INSERT INTO t (a, b) VALUES\n  (1, 2),\n  (3, 4),\n  (5, 6)";
    let f = folds(DialectId::Postgres, text);
    assert!(
        f.contains(&("(1, 2),\n  (3, 4),\n  (5, 6)".to_owned(), K::ValuesRows)),
        "{f:?}"
    );
    assert!(f.contains(&("(a, b".to_owned(), K::ColumnList)), "{f:?}");
    assert!(f.contains(&("(3, 4".to_owned(), K::Parens)), "{f:?}");
    // MySQL's `VALUE` and SQLite read the same list.
    for d in [DialectId::MySql, DialectId::Sqlite] {
        let f = folds(d, "INSERT INTO t VALUES (1),\n(2)");
        assert!(
            f.contains(&("(1),\n(2)".to_owned(), K::ValuesRows)),
            "{d:?}: {f:?}"
        );
    }
    // One row is no list.
    let f = folds(DialectId::Postgres, "INSERT INTO t VALUES (1,\n2)");
    assert!(f.iter().all(|(_, k)| *k != K::ValuesRows), "{f:?}");
}

/// A MySQL procedure written under a client `DELIMITER` (the editor split hands its strict text,
/// `END` without the `$$`): the `BEGIN … END` body folds to before its `END`, and so do the
/// loop and the `IF` inside it.
#[test]
fn delimiter_procedure_folds() {
    let text = "CREATE PROCEDURE p(IN n INT)\nBEGIN\n  l1: LOOP\n    IF n > 0 THEN\n      \
                LEAVE l1;\n    END IF;\n  END LOOP l1;\n  SELECT CASE WHEN n THEN 1\n    \
                ELSE 2 END;\nEND";
    let f = folds(DialectId::MySql, text);
    let body = &text[text.find("BEGIN").unwrap()..text.rfind("END").unwrap()];
    assert!(f.contains(&(body.to_owned(), K::Block)), "{f:?}");
    let lp = &text[text.find("LOOP").unwrap()..text.find("END LOOP").unwrap()];
    assert!(f.contains(&(lp.to_owned(), K::Block)), "{f:?}");
    let iff = &text[text.find("IF n").unwrap()..text.find("END IF").unwrap()];
    assert!(f.contains(&(iff.to_owned(), K::Block)), "{f:?}");
    let case = &text[text.find("CASE").unwrap()..text.find("END;\nEND").unwrap()];
    assert!(f.contains(&(case.to_owned(), K::CaseExpr)), "{f:?}");
    // A transaction's `BEGIN` is no block.
    assert!(folds(DialectId::MySql, "BEGIN").is_empty());
}

/// Subqueries, CTE bodies and `CASE` expressions fold from their opening token.
#[test]
fn subqueries_and_case_fold() {
    let text = "WITH c AS (\n  SELECT 1\n)\nSELECT CASE WHEN a\n  THEN 1 END\nFROM (\n  \
                SELECT 2\n) s WHERE a IN (SELECT\n 3)";
    let f = folds(DialectId::Postgres, text);
    assert!(
        f.contains(&("(\n  SELECT 1\n".to_owned(), K::Subquery)),
        "{f:?}"
    );
    assert!(
        f.contains(&("(\n  SELECT 2\n".to_owned(), K::Subquery)),
        "{f:?}"
    );
    assert!(
        f.contains(&("(SELECT\n 3".to_owned(), K::Subquery)),
        "{f:?}"
    );
    assert!(
        f.contains(&("CASE WHEN a\n  THEN 1 ".to_owned(), K::CaseExpr)),
        "{f:?}"
    );
    // Sorted by start.
    let p = parse_statement(
        text,
        &DialectCtx::new(DialectId::Postgres, None),
        ParseMode::Tolerant,
        Limits::EDITOR,
    );
    let c = folding_ranges(&p);
    assert!(
        c.windows(2)
            .all(|w| w[0].range.start() <= w[1].range.start())
    );
    // An unclosed group folds nothing.
    let f = folds(DialectId::Postgres, "SELECT (a,\n b");
    assert!(f.is_empty(), "{f:?}");
}
