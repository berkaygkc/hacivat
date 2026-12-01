//! M5 Task 4a: the lossless property (alg/11 PARSE-02 test case 11): the green tree's text is
//! the input, byte for byte, for any input, in every dialect, every mode and every limits
//! profile, through the statement dispatch and through the toy grammar's recovery paths.
//! `--features fuzz-props` runs many more cases (GC "Full test set").

#[path = "support/toy_grammar.rs"]
mod toy_grammar;

use proptest::prelude::*;
use sql_dialect::{DialectCtx, DialectId, PgWireFlavor};
use sql_parser::parser::parse_with;
use sql_parser::{Limits, Parse, ParseMode, parse_statement};
use sql_syntax::{NodeOrToken, SyntaxKind as K, SyntaxNode};
use sql_text::TextSize;

const DIALECTS: [DialectId; 7] = [
    DialectId::Postgres,
    DialectId::PgWire(PgWireFlavor::Redshift),
    DialectId::MySql,
    DialectId::MariaDb,
    DialectId::Sqlite,
    DialectId::Generic,
    DialectId::SqlServer,
];

const TINY: Limits = Limits {
    max_depth: 3,
    max_steps: 40,
    max_tokens: 12,
    max_bytes: 96,
};

/// No depth and no steps at all: the first lookahead aborts and the next one hard-stops.
const ZERO: Limits = Limits {
    max_depth: 0,
    max_steps: 0,
    max_tokens: u32::MAX,
    max_bytes: u32::MAX,
};

const PROFILES: [Limits; 4] = [Limits::EDITOR, Limits::STRICT, TINY, ZERO];

fn check(p: &Parse, text: &str) -> Result<(), TestCaseError> {
    let root = SyntaxNode::new_root(p.green.clone());
    prop_assert_eq!(root.kind(), K::SOURCE_FILE);
    prop_assert_eq!(root.text().to_string(), text);
    // The tokens tile the text in order (no token moved), and every token is a token kind.
    let mut at = TextSize::from(0);
    for e in root.descendants_with_tokens() {
        match e {
            NodeOrToken::Token(t) => {
                prop_assert!(t.kind().is_token());
                prop_assert_eq!(t.text_range().start(), at);
                at = t.text_range().end();
            }
            NodeOrToken::Node(n) => prop_assert!(!n.kind().is_token()),
        }
    }
    prop_assert_eq!(at, TextSize::of(text));
    for e in &p.errors {
        prop_assert!(e.range.end() <= TextSize::of(text));
    }
    Ok(())
}

fn modes(len: usize, marker: usize) -> [ParseMode; 3] {
    [
        ParseMode::Tolerant,
        ParseMode::Strict,
        ParseMode::Probe {
            marker: TextSize::try_from(marker % (len + 1)).unwrap(),
        },
    ]
}

/// SQL-shaped text: the characters every lexer branch starts on.
fn sqlish() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(vec![
            "SELECT",
            "select",
            "FROM",
            "WITH",
            "CREATE",
            "TABLE",
            "(",
            ")",
            "[",
            "]",
            "{",
            "}",
            ",",
            ";",
            ".",
            ":",
            "::",
            "'",
            "\"",
            "`",
            "$$",
            "$1",
            "?",
            ":n",
            "@v",
            "@@g",
            "--",
            "/*",
            "*/",
            "/*!50000",
            "#",
            "\n",
            "\r\n",
            " ",
            "\t",
            "\\",
            "\\d",
            "x'",
            "E'",
            "U&'",
            "1e5",
            "0x1F",
            "İ",
            "\u{a0}",
            "\0",
            "DELIMITER",
            "+",
            "-",
            "*",
            "/",
            "<=",
            "a",
            "b",
        ]),
        0..80,
    )
    .prop_map(|v| v.concat())
}

/// Any byte string, read as UTF-8 with replacement (the editor's text is UTF-8).
fn bytes() -> impl Strategy<Value = String> {
    prop::collection::vec(any::<u8>(), 0..200)
        .prop_map(|v| String::from_utf8_lossy(&v).into_owned())
}

fn run_all(text: &str, marker: usize) -> Result<(), TestCaseError> {
    for id in DIALECTS {
        let ctx = DialectCtx::new(id, None);
        for limits in PROFILES {
            for mode in modes(text.len(), marker) {
                check(&parse_statement(text, &ctx, mode, limits), text)?;
            }
        }
    }
    // The toy grammar's markers, precede, recovery and depth paths (PostgreSQL's lexer).
    let ctx = toy_grammar::pg();
    for limits in PROFILES {
        for mode in modes(text.len(), marker) {
            check(
                &parse_with(text, &ctx, mode, limits, toy_grammar::statement),
                text,
            )?;
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: if cfg!(feature = "fuzz-props") { 4096 } else { 256 },
        ..ProptestConfig::default()
    })]

    /// The plan's `lossless_property`: `concat(green) == input` for any byte string, every
    /// dialect, every mode.
    #[test]
    fn lossless_property(text in bytes(), marker in any::<usize>()) {
        run_all(&text, marker)?;
    }

    #[test]
    fn lossless_property_on_sql_shaped_text(text in sqlish(), marker in any::<usize>()) {
        run_all(&text, marker)?;
    }
}
