//! M5 Task 1a: the hand-written `SyntaxKind` mirrors the lexer, fits the token-set width, and
//! names every rule of `core.ungram` that is a node (Task 3's generator must produce the same).

use std::collections::BTreeSet;

use sql_lexer::TokenKind;
use sql_syntax::{StmtKind, SyntaxKind};

/// Every `sql_lexer::TokenKind` (the enum is `#[non_exhaustive]`; a kind added there must be
/// added here and to `SyntaxKind`).
const LEXER_KINDS: [TokenKind; 33] = [
    TokenKind::Whitespace,
    TokenKind::Newline,
    TokenKind::LineComment,
    TokenKind::BlockComment,
    TokenKind::HintComment,
    TokenKind::ExecutableComment,
    TokenKind::Word,
    TokenKind::QuotedIdent,
    TokenKind::UnicodeQuotedIdent,
    TokenKind::String,
    TokenKind::DollarString,
    TokenKind::Number,
    TokenKind::BitString,
    TokenKind::HexString,
    TokenKind::InlineData,
    TokenKind::PositionalParam,
    TokenKind::QuestionParam,
    TokenKind::NamedParam,
    TokenKind::UserVar,
    TokenKind::SystemVar,
    TokenKind::ClientVar,
    TokenKind::Op,
    TokenKind::LParen,
    TokenKind::RParen,
    TokenKind::LBracket,
    TokenKind::RBracket,
    TokenKind::LBrace,
    TokenKind::RBrace,
    TokenKind::Comma,
    TokenKind::Semicolon,
    TokenKind::Dot,
    TokenKind::ClientCommand,
    TokenKind::Unknown,
];

#[test]
fn token_kinds_mirror_the_lexer() {
    let mut seen = BTreeSet::new();
    for k in LEXER_KINDS {
        let s = SyntaxKind::from_token(k).unwrap_or_else(|| panic!("{k:?} has no kind"));
        assert!(s.is_token(), "{k:?}");
        assert!(seen.insert(s), "{k:?} shares {s:?}");
    }
    assert!(
        SyntaxKind::from_token(TokenKind::Whitespace)
            .unwrap()
            .is_trivia()
    );
    assert!(!SyntaxKind::from_token(TokenKind::Word).unwrap().is_trivia());
}

#[test]
fn kinds_fit_the_token_set_width_and_round_trip() {
    assert!(SyntaxKind::LAST_TOKEN as u16 <= 255);
    for (i, k) in SyntaxKind::ALL.iter().enumerate() {
        assert_eq!(*k as usize, i);
        assert_eq!(SyntaxKind::from_raw(i as u16), Some(*k));
    }
    assert_eq!(SyntaxKind::from_raw(SyntaxKind::ALL.len() as u16), None);
    assert!(SyntaxKind::IDENT.is_token());
    assert!(!SyntaxKind::ERROR.is_token());
}

/// The node rules of the grammar files (`core.ungram` and, ## m5-t04b named exception, every
/// fragment `*.ungram` beside it, such as Task 4b's `fragment.ungram`): every rule but those
/// whose body is only an alternation of other rules (typed enums, no kind).
fn ungram_node_kinds() -> BTreeSet<String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-parser/grammar");
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "ungram"))
        .collect();
    files.sort();
    assert!(files.iter().any(|p| p.ends_with("core.ungram")));
    let src: String = files
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let text: String = src
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    let mut rules: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let head = line.split_once('=').filter(|(n, _)| {
            !line.starts_with(char::is_whitespace)
                && !n.trim().is_empty()
                && n.trim().chars().all(|c| c.is_ascii_alphanumeric())
        });
        match head {
            Some((n, rest)) => rules.push((n.trim().to_string(), rest.to_string())),
            None => {
                if let Some(last) = rules.last_mut() {
                    last.1.push(' ');
                    last.1.push_str(line);
                }
            }
        }
    }
    let is_rule = |a: &str| {
        a.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && a.chars().all(|c| c.is_ascii_alphanumeric())
            && a.chars().any(|c| c.is_ascii_lowercase())
    };
    rules
        .into_iter()
        .filter(|(_, body)| {
            let alts: Vec<&str> = body.split('|').map(str::trim).collect();
            !(alts.len() > 1 && alts.iter().all(|a| is_rule(a)))
        })
        .map(|(name, _)| {
            let mut out = String::new();
            for (i, c) in name.chars().enumerate() {
                if i > 0 && c.is_ascii_uppercase() {
                    out.push('_');
                }
                out.push(c.to_ascii_uppercase());
            }
            out
        })
        .collect()
}

#[test]
fn node_kinds_equal_the_core_ungram_rules_plus_the_declared_ahead_statements() {
    let from_grammar = ungram_node_kinds();
    let ahead: BTreeSet<String> = SyntaxKind::DECLARED_AHEAD
        .iter()
        .map(|k| format!("{k:?}"))
        .collect();
    let nodes: BTreeSet<String> = SyntaxKind::ALL
        .iter()
        // Task 3: the category kinds of the typed enums are not node kinds.
        .filter(|k| k.is_node() && **k != SyntaxKind::ERROR)
        .map(|k| format!("{k:?}"))
        .collect();
    let expected: BTreeSet<String> = from_grammar.union(&ahead).cloned().collect();
    assert_eq!(nodes, expected);
    // ## m5-t17 (named exception): a dialect fragment defines the statements declared ahead
    // for it (`sqlite_stmt.ungram`'s `PragmaStmt`, …); `core.ungram` never defines one.
    let core = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-parser/grammar/core.ungram"),
    )
    .unwrap();
    for k in &ahead {
        let camel: String = k
            .split('_')
            .map(|w| {
                let (h, t) = w.split_at(1);
                format!("{h}{}", t.to_ascii_lowercase())
            })
            .collect();
        assert!(
            !core.lines().any(|l| l.starts_with(&format!("{camel} ="))),
            "core.ungram defines {camel}"
        );
    }
    assert!(from_grammar.contains("PRAGMA_STMT"));
    assert!(from_grammar.contains("SOURCE_FILE") && from_grammar.contains("UNKNOWN_STMT"));
}

#[test]
fn every_statement_kind_names_a_declared_statement_node() {
    let names: BTreeSet<&str> = StmtKind::ALL.iter().map(|k| k.name()).collect();
    assert_eq!(names.len(), StmtKind::ALL.len());
    for k in StmtKind::ALL {
        assert!(SyntaxKind::ALL.contains(&k.node_kind()), "{k:?}");
    }
}
