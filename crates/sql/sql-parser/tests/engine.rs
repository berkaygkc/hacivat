//! M5 Task 4a: the event parser, the statement dispatch and the build phase's trivia rules
//! (SQL-PARSE-02 engine; alg/11 PARSE-02 steps 1-3, test cases 3, 5, 6).

#[path = "support/toy_grammar.rs"]
mod toy_grammar;

use sql_dialect::{DialectCtx, DialectId};
use sql_parser::parser::parse_with;
use sql_parser::{Limits, Parse, ParseErrorCode, ParseMode, parse_statement};
use sql_syntax::{NodeOrToken, StmtKind, SyntaxKind as K, SyntaxNode, SyntaxToken};
use sql_text::{TextRange, TextSize};
use toy_grammar::{joint_parens, parse_toy};

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

/// Runs `f` on a big-stack thread (every parse does, R-M5-25).
fn big<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    sql_text::stack::spawn_big_stack("t04a-engine".into(), f)
        .unwrap()
        .join()
        .unwrap()
}

fn pg_parse(text: &str) -> Parse {
    let text = text.to_owned();
    big(move || parse_statement(&text, &pg(), ParseMode::Tolerant, Limits::EDITOR))
}

fn toy(text: &str) -> Parse {
    let text = text.to_owned();
    big(move || parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR))
}

fn root(p: &Parse) -> SyntaxNode {
    SyntaxNode::new_root(p.green.clone())
}

fn r(a: u32, b: u32) -> TextRange {
    TextRange::new(TextSize::from(a), TextSize::from(b))
}

/// The statement nodes (the root's child nodes), as (kind, range).
fn statements(p: &Parse) -> Vec<(K, TextRange)> {
    root(p)
        .children()
        .map(|n| (n.kind(), n.text_range()))
        .collect()
}

fn tokens(p: &Parse) -> Vec<SyntaxToken> {
    root(p)
        .descendants_with_tokens()
        .filter_map(NodeOrToken::into_token)
        .collect()
}

fn token_of(p: &Parse, kind: K) -> SyntaxToken {
    tokens(p)
        .into_iter()
        .find(|t| t.kind() == kind)
        .unwrap_or_else(|| panic!("no {kind:?} token"))
}

#[test]
fn unknown_head_becomes_unknown_stmt() {
    // alg/11 PARSE-02 test case 3: the unknown head never swallows the next statement. Until
    // Task 13 the `SELECT` row is the fail-closed stub, which is an `UNKNOWN_STMT` too, with
    // `NotImplemented` on its head.
    let text = "SELEC a FROM t; SELECT 1;";
    let p = pg_parse(text);
    let root = root(&p);
    assert_eq!(root.kind(), K::SOURCE_FILE);
    assert_eq!(root.text().to_string(), text);
    assert_eq!(
        statements(&p),
        vec![(K::UNKNOWN_STMT, r(0, 15)), (K::UNKNOWN_STMT, r(16, 25))]
    );
    assert_eq!(p.stmt_kinds, vec![StmtKind::Unknown, StmtKind::Unknown]);
    // An unknown head is not an error in Tolerant mode (Strict rejects it); the stub row is.
    let codes: Vec<_> = p.errors.iter().map(|e| (e.code, e.range)).collect();
    assert_eq!(codes, vec![(ParseErrorCode::NotImplemented, r(16, 22))]);
    assert!(p.limits_hit.is_none());
}

/// Fix round 1, M2: `parse_statement` gets one statement from `sql-split`, so an unknown
/// statement ends only at `;` or EOF, never at a statement head on a new line.
#[test]
fn unknown_stmt_ends_only_at_a_semicolon_or_eof() {
    let text = "FOO a (\nSELECT 1)\nINSERT INTO t VALUES (1)";
    let p = pg_parse(text);
    assert_eq!(root(&p).text().to_string(), text);
    assert_eq!(statements(&p), vec![(K::UNKNOWN_STMT, r(0, 42))]);
    let p = pg_parse("FOO SELECT 1");
    assert_eq!(statements(&p), vec![(K::UNKNOWN_STMT, r(0, 12))]);
}

#[test]
fn semicolons_end_statements_even_inside_parens_and_stray_ones_stay_at_the_root() {
    let p = pg_parse("FOO (a; b);;");
    assert_eq!(root(&p).text().to_string(), "FOO (a; b);;");
    assert_eq!(
        statements(&p),
        vec![(K::UNKNOWN_STMT, r(0, 7)), (K::UNKNOWN_STMT, r(8, 11))]
    );
    // The second `;` of `;;` is an empty statement: a token of the root.
    let last = root(&p).last_token().unwrap();
    assert_eq!(last.kind(), K::SEMICOLON);
    assert_eq!(last.parent().unwrap().kind(), K::SOURCE_FILE);
}

#[test]
fn comments_keep_exact_offsets() {
    // alg/11 PARSE-02 test case 5, through the stub dispatch and through the toy grammar's
    // nested nodes.
    let text = "SELECT -- c\n a /* d */ FROM t";
    for p in [pg_parse(text), toy(text)] {
        assert_eq!(root(&p).text().to_string(), text);
        let line = token_of(&p, K::LINE_COMMENT);
        assert_eq!((line.text(), line.text_range()), ("-- c", r(7, 11)));
        let block = token_of(&p, K::BLOCK_COMMENT);
        assert_eq!((block.text(), block.text_range()), ("/* d */", r(15, 22)));
        // Every token keeps its offset: the tokens tile the text in order.
        let mut at = TextSize::from(0);
        for t in tokens(&p) {
            assert_eq!(t.text_range().start(), at);
            at = t.text_range().end();
        }
        assert_eq!(at, TextSize::of(text));
    }
    // Inside the toy tree the comments sit between the children: a node starts and ends at a
    // significant token, so trivia before its first token or after its last one is its
    // parent's.
    let p = toy(text);
    assert_eq!(
        token_of(&p, K::LINE_COMMENT).parent().unwrap().kind(),
        K::SELECT_CORE
    );
    assert_eq!(
        token_of(&p, K::BLOCK_COMMENT).parent().unwrap().kind(),
        K::SELECT_CORE
    );
    let list = root(&p)
        .descendants()
        .find(|n| n.kind() == K::TARGET_LIST)
        .unwrap();
    assert_eq!(list.text_range(), r(13, 14));
}

fn parent_of(p: &Parse, kind: K, nth: usize) -> K {
    tokens(p)
        .into_iter()
        .filter(|t| t.kind() == kind)
        .nth(nth)
        .unwrap_or_else(|| panic!("no {kind:?} #{nth}"))
        .parent()
        .unwrap()
        .kind()
}

#[test]
fn header_comment_attaches_unless_blank_line() {
    // alg/11 PARSE-02 test case 6.
    let p = toy("/* header */\nSELECT 1;");
    assert_eq!(statements(&p), vec![(K::SELECT_STMT, r(0, 22))]);
    assert_eq!(parent_of(&p, K::BLOCK_COMMENT, 0), K::SELECT_STMT);

    let p = toy("/* header */\n\nSELECT 1;");
    assert_eq!(statements(&p), vec![(K::SELECT_STMT, r(14, 23))]);
    assert_eq!(parent_of(&p, K::BLOCK_COMMENT, 0), K::SOURCE_FILE);

    // A blank line made of whitespace and two line breaks is still a blank line.
    let p = toy("-- a\n  \n-- b\nSELECT 1;");
    assert_eq!(parent_of(&p, K::LINE_COMMENT, 0), K::SOURCE_FILE);
    assert_eq!(parent_of(&p, K::LINE_COMMENT, 1), K::SELECT_STMT);
    assert_eq!(statements(&p), vec![(K::SELECT_STMT, r(8, 22))]);

    // A run of comments with no blank line attaches whole; CRLF counts one break per line.
    let p = toy("-- a\r\n-- b\r\nSELECT 1;");
    assert_eq!(statements(&p), vec![(K::SELECT_STMT, r(0, 21))]);

    // Leading whitespace with no comment stays outside.
    let p = toy("  \n  SELECT 1;");
    assert_eq!(statements(&p), vec![(K::SELECT_STMT, r(5, 14))]);

    // The same rules hold for the stub statements.
    let p = pg_parse("-- a\nFOO;\n\n-- b\n\nBAR;");
    assert_eq!(
        statements(&p),
        vec![(K::UNKNOWN_STMT, r(0, 9)), (K::UNKNOWN_STMT, r(17, 21))]
    );
}

#[test]
fn same_line_trailing_comment_attaches_to_the_statement() {
    let p = toy("SELECT 1; -- t\nSELECT 2;");
    assert_eq!(
        statements(&p),
        vec![(K::SELECT_STMT, r(0, 14)), (K::SELECT_STMT, r(15, 24))]
    );
    // Several comments on the line all attach.
    let p = toy("SELECT 1; /* a */ -- b\nSELECT 2;");
    assert_eq!(
        statements(&p),
        vec![(K::SELECT_STMT, r(0, 22)), (K::SELECT_STMT, r(23, 32))]
    );
    // A comment followed by code on the same line leads the next statement instead.
    let p = toy("SELECT 1; /* x */ SELECT 2;");
    assert_eq!(
        statements(&p),
        vec![(K::SELECT_STMT, r(0, 9)), (K::SELECT_STMT, r(10, 27))]
    );
    // A comment on the next line is not trailing.
    let p = toy("SELECT 1;\n-- next\n\nSELECT 2;");
    assert_eq!(parent_of(&p, K::LINE_COMMENT, 0), K::SOURCE_FILE);
    // Without a `;` the same line still belongs to the statement.
    let p = toy("SELECT 1 -- t");
    assert_eq!(statements(&p), vec![(K::SELECT_STMT, r(0, 13))]);
}

#[test]
fn trivia_at_eof_goes_to_the_root_and_is_never_lost() {
    for text in [
        "SELECT 1;  \n-- end\n",
        "SELECT (1 + \n /* x */ ",
        "SELECT a FROM ",
        "   ",
        "-- only a comment",
        "",
        "SELECT 'unterminated",
        "SELECT 1 /* unterminated",
    ] {
        let p = toy(text);
        assert_eq!(root(&p).text().to_string(), text, "{text:?}");
        let last = root(&p).last_token();
        if let Some(last) = last.filter(|t| t.kind().is_trivia()) {
            // Trailing trivia on its own line hangs off the root.
            if text.ends_with('\n') || text.trim().is_empty() || text.ends_with("comment") {
                assert_eq!(last.parent().unwrap().kind(), K::SOURCE_FILE, "{text:?}");
            }
        }
    }
    let p = toy("SELECT 1;  \n-- end\n");
    assert_eq!(parent_of(&p, K::LINE_COMMENT, 0), K::SOURCE_FILE);
    assert_eq!(statements(&p), vec![(K::SELECT_STMT, r(0, 9))]);
}

#[test]
fn markers_and_precede_build_left_associative_chains_without_recursion() {
    let p = toy("SELECT 1 + 2 * 3");
    let root = root(&p);
    let target = root.descendants().find(|n| n.kind() == K::TARGET).unwrap();
    let outer = target.first_child().unwrap();
    assert_eq!(outer.kind(), K::BIN_EXPR);
    assert_eq!(outer.text().to_string(), "1 + 2 * 3");
    let inner = outer.first_child().unwrap();
    assert_eq!(inner.kind(), K::BIN_EXPR);
    assert_eq!(inner.text().to_string(), "1 + 2");
    assert!(p.errors.is_empty(), "{:?}", p.errors);

    // An 800-operator chain is iterative: parsed on a plain 2 MiB thread, whose small stack
    // budget (128 KiB) a recursion per operator would exceed, it hits no limit. (Its tree is
    // about 800 levels deep; `limits.rs` has the tree depth backstop for longer chains.)
    let text = format!("SELECT {}1", "1 + ".repeat(800));
    let p = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn({
            let text = text.clone();
            move || parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR)
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(p.limits_hit.is_none());
    assert!(p.errors.is_empty());
    assert_eq!(
        SyntaxNode::new_root(p.green).text().len(),
        TextSize::of(&*text)
    );
}

#[test]
fn recovery_sets_keep_the_tree() {
    // A missing target before FROM: an error, no token eaten, FROM still parsed.
    let p = toy("SELECT a, FROM t;");
    let root = root(&p);
    assert!(root.descendants().any(|n| n.kind() == K::FROM_CLAUSE));
    assert_eq!(
        p.errors
            .iter()
            .map(|e| (e.code, e.range))
            .collect::<Vec<_>>(),
        vec![(ParseErrorCode::ExpectedExpression, r(10, 14))]
    );
    // A token outside the recovery set is wrapped in ERROR, inside the list.
    let p = toy("SELECT a, 'x', b");
    let error = SyntaxNode::new_root(p.green.clone())
        .descendants()
        .find(|n| n.kind() == K::ERROR)
        .unwrap();
    assert_eq!(error.text_range(), r(10, 13));
    assert_eq!(error.parent().unwrap().kind(), K::TARGET);
    assert_eq!(
        error.ancestors().map(|n| n.kind()).collect::<Vec<_>>(),
        vec![
            K::ERROR,
            K::TARGET,
            K::TARGET_LIST,
            K::SELECT_CORE,
            K::SELECT_STMT,
            K::SOURCE_FILE
        ]
    );
    // An error at the end of the input sits right after the last token, not after trivia.
    let p = toy("SELECT a WHERE   \n");
    assert_eq!(
        p.errors
            .iter()
            .map(|e| (e.code, e.range))
            .collect::<Vec<_>>(),
        vec![(ParseErrorCode::ExpectedExpression, r(14, 14))]
    );
}

#[test]
fn joint_tokens_merge_into_one_green_token() {
    let run = |text: &'static str| {
        big(move || {
            parse_with(
                text,
                &pg(),
                ParseMode::Tolerant,
                Limits::EDITOR,
                joint_parens,
            )
        })
    };
    let p = run("f() ( )");
    let toks: Vec<_> = tokens(&p)
        .into_iter()
        .filter(|t| !t.kind().is_trivia())
        .map(|t| (t.kind(), t.text().to_owned()))
        .collect();
    assert_eq!(
        toks,
        vec![
            (K::WORD, "f".to_owned()),
            (K::OP, "()".to_owned()),
            (K::L_PAREN, "(".to_owned()),
            (K::R_PAREN, ")".to_owned()),
        ]
    );
    assert_eq!(root(&p).text().to_string(), "f() ( )");
}

#[test]
fn a_dialect_without_a_lexer_is_one_unknown_statement_marked_not_implemented() {
    let ctx = DialectCtx::new(DialectId::SqlServer, None);
    let p = big(move || parse_statement("SELECT 1; GO", &ctx, ParseMode::Tolerant, Limits::EDITOR));
    assert_eq!(root(&p).text().to_string(), "SELECT 1; GO");
    assert_eq!(statements(&p), vec![(K::UNKNOWN_STMT, r(0, 12))]);
    assert!(
        p.errors
            .iter()
            .any(|e| e.code == ParseErrorCode::NotImplemented)
    );
}

#[test]
fn lexer_errors_are_copied_into_the_parse() {
    let p = toy("SELECT 'abc");
    assert_eq!(
        p.errors
            .iter()
            .filter(|e| e.code == ParseErrorCode::LexError)
            .map(|e| e.range)
            .collect::<Vec<_>>(),
        vec![r(7, 11)]
    );
    assert_eq!(root(&p).text().to_string(), "SELECT 'abc");
}
