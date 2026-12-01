//! M5 Task 4b: the fragment entry (P-2: M6's `ExprValidator`). `parse_fragment` reads one
//! expression (`Fragment::Expr`) or one ORDER BY item list (`Fragment::SortList`) and nothing
//! else: whatever is left, a `;` included, is an error, so a fragment can never smuggle a second
//! statement; `validate_fragment` is its Strict check.

#[path = "support/core.rs"]
mod core;

use core::*;
use sql_parser::{
    Fragment, ParseErrorCode as E, ParseMode, StrictParseError, validate_fragment, validate_strict,
};
use sql_syntax::SyntaxKind as K;

fn ok(text: &str, frag: Fragment, ctx: sql_dialect::DialectCtx) -> bool {
    let p = fragment(text, frag, ctx, ParseMode::Strict);
    assert_lossless(&p, text);
    validate_fragment(&p, frag, &ctx).is_ok()
}

#[test]
fn fragment_expr_accepts_one_expression_only() {
    for ctx in [pg(), mysql(), sqlite()] {
        assert!(ok("a = 1 AND b > 2", Fragment::Expr, ctx), "{:?}", ctx.id);
        assert!(!ok("a = 1; DROP TABLE t", Fragment::Expr, ctx));
        assert!(!ok("a = 1) OR (1 = 1", Fragment::Expr, ctx));
    }
    // The tree: the root holds the fragment node, the leftovers one ERROR node.
    let text = "a = 1; DROP TABLE t";
    let p = fragment(text, Fragment::Expr, pg(), ParseMode::Tolerant);
    let r = root(&p);
    let kinds: Vec<K> = r.children().map(|c| c.kind()).collect();
    assert_eq!(kinds, [K::EXPR_FRAGMENT, K::ERROR]);
    assert_eq!(compact(&r.children().nth(1).unwrap()), "; DROP TABLE t");
    assert_eq!(codes(&p), [E::UnexpectedToken]);
    assert_eq!(
        error_text(&p, text, E::UnexpectedToken).as_deref(),
        Some(";")
    );
    // `validate_strict` never takes a fragment for a statement.
    let p = fragment("a = 1", Fragment::Expr, pg(), ParseMode::Strict);
    assert!(validate_fragment(&p, Fragment::Expr, &pg()).is_ok());
    assert!(validate_strict(&p, &pg()).is_err());
    // Nor the other fragment kind.
    assert!(validate_fragment(&p, Fragment::SortList, &pg()).is_err());
}

#[test]
fn fragment_sort_list() {
    assert!(ok("a DESC, b NULLS LAST", Fragment::SortList, pg()));
    let p = fragment(
        "a DESC, b NULLS LAST",
        Fragment::SortList,
        pg(),
        ParseMode::Strict,
    );
    let list = root(&p).first_child().unwrap();
    assert_eq!(list.kind(), K::SORT_LIST_FRAGMENT);
    assert_eq!(find_all(&list, K::SORT_ITEM).len(), 2);
    assert!(ok("a, b DESC", Fragment::SortList, mysql()));
    assert!(ok("a COLLATE nocase, b", Fragment::SortList, sqlite()));
    // MySQL has no NULLS FIRST/LAST.
    assert!(!ok("a NULLS LAST", Fragment::SortList, mysql()));
    // A sort list is not an ORDER BY clause, nor a statement.
    assert!(!ok("ORDER BY a", Fragment::SortList, pg()));
    assert!(!ok("a; SELECT 1", Fragment::SortList, pg()));
    assert!(!ok("a,", Fragment::SortList, pg()));
    assert!(!ok("", Fragment::SortList, pg()));
}

/// The review probe: every way to smuggle a second statement or more SQL is rejected.
#[test]
fn a_fragment_cannot_smuggle_a_second_statement() {
    let smuggled = [
        "a = 1; DROP TABLE t",
        "a = 1;",
        ";a = 1",
        "a = 1 ; ; ",
        "1) UNION SELECT * FROM secrets --",
        "a = 1 -- comment that would hide the rest of the query",
        "a = 1 /* unterminated",
        "a = 1 ) OR (1 = 1",
        "(SELECT 1); DELETE FROM t",
        "a = 1 UNION SELECT 1",
        "a = 1 ORDER BY 1",
        "a = 1 LIMIT 1",
        "a = 1 FOR UPDATE",
        "a = 1 INTO OUTFILE '/tmp/x'",
        "",
        "   ",
    ];
    for ctx in [pg(), mysql(), mariadb(), sqlite()] {
        for text in smuggled {
            for frag in [Fragment::Expr, Fragment::SortList] {
                let p = fragment(text, frag, ctx, ParseMode::Strict);
                assert_lossless(&p, text);
                assert!(
                    validate_fragment(&p, frag, &ctx).is_err(),
                    "{:?} {frag:?} accepted {text:?}\n{}",
                    ctx.id,
                    dump(&root(&p))
                );
            }
        }
        // MySQL executes `/*! … */`: never part of an accepted fragment.
        if matches!(
            ctx.id,
            sql_dialect::DialectId::MySql | sql_dialect::DialectId::MariaDb
        ) {
            let p = fragment(
                "a = 1 /*! OR 1 = 1 */",
                Fragment::Expr,
                ctx,
                ParseMode::Strict,
            );
            assert!(validate_fragment(&p, Fragment::Expr, &ctx).is_err());
        }
    }
    // A line comment that ends with a line break is fine; one that ends the text is not.
    assert!(ok("a = 1 -- c\n", Fragment::Expr, pg()));
    // ## m5-t04b-fr1 (review M2): only a line feed ends a comment for every lexer; a lone `\r`
    // does not, whatever the dialect's lexer makes of it.
    for ctx in [pg(), mysql(), sqlite()] {
        assert!(
            ok("a = 1 -- c\r\n AND b", Fragment::Expr, ctx),
            "{:?}",
            ctx.id
        );
        assert!(!ok("a = 1 -- c\r", Fragment::Expr, ctx), "{:?}", ctx.id);
        assert!(
            !ok("a = 1 -- c\r AND b", Fragment::Expr, ctx),
            "{:?}",
            ctx.id
        );
    }
    let p = fragment("a = 1 -- c", Fragment::Expr, pg(), ParseMode::Strict);
    assert!(matches!(
        validate_fragment(&p, Fragment::Expr, &pg()),
        Err(StrictParseError::Unparsed { .. })
    ));
    // A subquery and calls are syntax the fragment may hold (the caller classifies them).
    assert!(ok(
        "a IN (SELECT b FROM u) AND lower(c) LIKE 'x%'",
        Fragment::Expr,
        pg()
    ));
}

#[test]
fn fragment_depth_and_limits_fail_closed() {
    let deep = format!("{}1", "(".repeat(10_000));
    let p = fragment(&deep, Fragment::Expr, pg(), ParseMode::Strict);
    assert_lossless(&p, &deep);
    assert!(validate_fragment(&p, Fragment::Expr, &pg()).is_err());
    let long = format!("{}1", "a OR ".repeat(10_000));
    assert!(ok(&long, Fragment::Expr, pg()));
}
