//! M5 Task 4a: Strict validation (alg/11 PARSE-02 step 4). Whatever Tolerant mode had to repair
//! is rejected: any `ERROR` or `UNKNOWN_STMT` node at any depth, any lexer error, any parse
//! error, any limit hit, any construct marked classifier-unsupported, a `MISSING_EXPR` slot, and
//! anything but exactly one statement.

#[path = "support/toy_grammar.rs"]
mod toy_grammar;

use proptest::prelude::*;
use rowan::{GreenNodeBuilder, Language};
use sql_dialect::{DialectCtx, DialectId};
use sql_parser::{
    LimitKind, Limits, Parse, ParseMode, StrictParseError, parse_statement, validate_strict,
};
use sql_syntax::{GreenNode, SqlLanguage, StmtKind, SyntaxKind as K, SyntaxNode};
use sql_text::{TextRange, TextSize};
use toy_grammar::parse_toy;

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

fn big<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    sql_text::stack::spawn_big_stack("t04a-strict".into(), f)
        .unwrap()
        .join()
        .unwrap()
}

fn strict_toy(text: &str) -> Parse {
    let text = text.to_owned();
    big(move || parse_toy(&text, ParseMode::Strict, Limits::STRICT))
}

fn r(a: u32, b: u32) -> TextRange {
    TextRange::new(TextSize::from(a), TextSize::from(b))
}

#[test]
fn strict_rejects_error_and_unknown_nodes() {
    // A clean statement passes, with its kind.
    let p = strict_toy("SELECT a, b + 1 FROM t;");
    assert_eq!(validate_strict(&p, &pg()), Ok(StmtKind::Select));

    // An ERROR node nested in a list.
    let p = strict_toy("SELECT a, 'x', b");
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::Unparsed { range: r(10, 13) })
    );

    // An unknown statement head.
    let p = big(|| parse_statement("SELEC a", &pg(), ParseMode::Strict, Limits::STRICT));
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::Unparsed { range: r(0, 7) })
    );

    // A head whose grammar is not written yet stays fail-closed (F31). ## m5-t04b (named
    // exception): `SELECT` runs the core grammar now. ## m5-t13 (named exception): `VALUES` is
    // Task 13's grammar; `CHECKPOINT` is still the stub.
    let p = big(|| parse_statement("CHECKPOINT", &pg(), ParseMode::Strict, Limits::STRICT));
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::NotImplemented)
    );
}

#[test]
fn strict_rejects_a_repair_that_left_no_error_node() {
    // `SELECT a, , b`: the missing target is an error without an ERROR node.
    let p = strict_toy("SELECT a, , b");
    assert!(
        !SyntaxNode::new_root(p.green.clone())
            .descendants()
            .any(|n| n.kind() == K::ERROR)
    );
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::Unparsed { range: r(10, 11) })
    );
}

#[test]
fn strict_rejects_lexer_errors_limits_and_unsupported_constructs() {
    assert_eq!(
        validate_strict(&strict_toy("SELECT a FROM \"t"), &pg()),
        Err(StrictParseError::LexError { range: r(14, 16) })
    );
    let deep = format!("SELECT {}1{}", "(".repeat(300), ")".repeat(300));
    assert_eq!(
        validate_strict(&strict_toy(&deep), &pg()),
        Err(StrictParseError::Limit(LimitKind::TooDeep))
    );
    let p = strict_toy("SELECT UNSUPPORTED FROM t");
    assert!(
        p.errors.is_empty(),
        "Tolerant sees no error: {:?}",
        p.errors
    );
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::ClassifierUnsupported { range: r(7, 18) })
    );
}

#[test]
fn strict_wants_exactly_one_statement() {
    for text in ["SELECT 1; SELECT 2", "", ";", "-- nothing"] {
        assert_eq!(
            validate_strict(&strict_toy(text), &pg()),
            Err(StrictParseError::NotOneStatement),
            "{text:?}"
        );
    }
    // Empty statements around the one statement are fine.
    assert_eq!(
        validate_strict(&strict_toy(";SELECT 1;;"), &pg()),
        Ok(StmtKind::Select)
    );
}

/// `parse` with its tree replaced by `green` (a forged or foreign tree).
fn forged(parse: &Parse, green: GreenNode) -> Parse {
    Parse {
        green,
        ..parse.clone()
    }
}

/// Builds a green tree from a nested description: `(kind, children)` nodes and `(kind, text)`
/// tokens.
enum G {
    N(K, Vec<G>),
    T(K, &'static str),
    Raw(u16, &'static str),
    RawN(u16, Vec<G>),
}

fn green(g: &G) -> GreenNode {
    fn go(b: &mut GreenNodeBuilder<'_>, g: &G) {
        match g {
            G::N(k, children) => {
                b.start_node(SqlLanguage::kind_to_raw(*k));
                for c in children {
                    go(b, c);
                }
                b.finish_node();
            }
            G::T(k, text) => b.token(SqlLanguage::kind_to_raw(*k), text),
            G::Raw(raw, text) => b.token(rowan::SyntaxKind(*raw), text),
            G::RawN(raw, children) => {
                b.start_node(rowan::SyntaxKind(*raw));
                for c in children {
                    go(b, c);
                }
                b.finish_node();
            }
        }
    }
    let mut b = GreenNodeBuilder::new();
    go(&mut b, g);
    b.finish()
}

#[test]
fn strict_finds_an_error_node_however_deep_even_without_an_error_entry() {
    use G::{N, Raw, RawN, T};
    let clean = strict_toy("SELECT a, b");
    assert_eq!(validate_strict(&clean, &pg()), Ok(StmtKind::Select));
    let stmt = |inner: G| {
        N(
            K::SOURCE_FILE,
            vec![N(
                K::SELECT_STMT,
                vec![
                    T(K::WORD, "SELECT"),
                    T(K::WHITESPACE, " "),
                    N(
                        K::TARGET_LIST,
                        vec![
                            N(K::TARGET, vec![N(K::COLUMN_REF, vec![T(K::IDENT, "a")])]),
                            T(K::COMMA, ","),
                            T(K::WHITESPACE, " "),
                            N(K::TARGET, vec![inner]),
                        ],
                    ),
                ],
            )],
        )
    };
    // An ERROR deep inside a list, with an empty error list: still rejected.
    let p = forged(
        &clean,
        green(&stmt(N(
            K::BIN_EXPR,
            vec![
                N(K::COLUMN_REF, vec![T(K::IDENT, "b")]),
                N(K::ERROR, vec![T(K::OP, "+")]),
            ],
        ))),
    );
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::Unparsed { range: r(11, 12) })
    );
    // A missing expression slot.
    let p = forged(&clean, green(&stmt(N(K::MISSING_EXPR, vec![]))));
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::MissingChild {
            parent: K::TARGET,
            range: r(10, 10)
        })
    );
    // A raw kind no `SyntaxKind` has reads as ERROR (a foreign tree fails closed).
    let p = forged(&clean, green(&stmt(Raw(u16::MAX, "b"))));
    assert!(validate_strict(&p, &pg()).is_err());
    let p = forged(
        &clean,
        green(&N(
            K::SOURCE_FILE,
            vec![N(K::SELECT_STMT, vec![RawN(u16::MAX, vec![])])],
        )),
    );
    assert!(validate_strict(&p, &pg()).is_err());
    // Fix round 2, M-d: a SOURCE_FILE anywhere but the root.
    let p = forged(
        &clean,
        green(&N(K::SOURCE_FILE, vec![stmt(N(K::MISSING_EXPR, vec![]))])),
    );
    assert_eq!(
        validate_strict(&p, &pg()),
        Err(StrictParseError::Unparsed { range: r(0, 10) })
    );
    // A node kind used for a token, or a token kind used for a node.
    let p = forged(&clean, green(&stmt(T(K::COLUMN_REF, "b"))));
    assert!(validate_strict(&p, &pg()).is_err());
    let p = forged(&clean, green(&stmt(N(K::IDENT, vec![T(K::IDENT, "b")]))));
    assert!(validate_strict(&p, &pg()).is_err());
    // A root that is not a file, or a statement whose node does not match its recorded kind.
    let p = forged(
        &clean,
        green(&N(K::SELECT_STMT, vec![T(K::WORD, "SELECT")])),
    );
    assert!(validate_strict(&p, &pg()).is_err());
    let p = forged(
        &clean,
        green(&N(
            K::SOURCE_FILE,
            vec![N(K::DELETE_STMT, vec![T(K::WORD, "DELETE")])],
        )),
    );
    assert!(validate_strict(&p, &pg()).is_err());
}

/// Small soups that the toy grammar sometimes accepts.
fn soup() -> impl Strategy<Value = String> {
    let piece = prop::sample::select(vec![
        "SELECT",
        "FROM",
        "WHERE",
        "a",
        "b",
        "1",
        "'x'",
        "(",
        ")",
        "[",
        "]",
        ",",
        ";",
        "+",
        "=",
        "UNSUPPORTED",
        " ",
        "\n",
        "--c\n",
    ]);
    prop::collection::vec(piece, 0..16).prop_map(|v| v.join(" "))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: if cfg!(feature = "fuzz-props") { 4096 } else { 512 },
        ..ProptestConfig::default()
    })]

    /// Every repaired tree is rejected: a Tolerant parse with an error, an ERROR or
    /// `UNKNOWN_STMT` node or a limit hit never passes Strict.
    #[test]
    fn strict_rejects_every_repaired_toy_tree(text in soup()) {
        let p = {
            let text = text.clone();
            big(move || parse_toy(&text, ParseMode::Tolerant, Limits::STRICT))
        };
        let root = SyntaxNode::new_root(p.green.clone());
        let repaired = !p.errors.is_empty()
            || p.limits_hit.is_some()
            || root
                .descendants()
                .any(|n| matches!(n.kind(), K::ERROR | K::UNKNOWN_STMT | K::MISSING_EXPR));
        if repaired {
            prop_assert!(validate_strict(&p, &pg()).is_err());
        }
        if validate_strict(&p, &pg()).is_ok() {
            prop_assert_eq!(p.stmt_kinds.as_slice(), &[StmtKind::Select]);
            prop_assert!(p.classifier_unsupported.is_empty());
        }
    }
}
