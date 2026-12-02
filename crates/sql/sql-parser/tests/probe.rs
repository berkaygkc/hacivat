//! M5 Task 4a: Probe mode (alg/11 PARSE-02 "Probe mode", SQL-COMPL-01): every `at`-family check
//! made while the parser stands on the marker's token lands in `Parse::expected_at_marker`.
//! Probe is Tolerant otherwise.

#[path = "support/toy_grammar.rs"]
mod toy_grammar;

use sql_dialect::{DialectCtx, DialectId, kw};
use sql_parser::{ExpectedSet, Limits, Parse, ParseMode, parse_statement};
use sql_syntax::SyntaxKind as K;
use sql_text::TextSize;
use toy_grammar::parse_toy;

const MARK: &str = "hacivat_c0mpl3t10n_mark";

fn big<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    sql_text::stack::spawn_big_stack("t04a-probe".into(), f)
        .unwrap()
        .join()
        .unwrap()
}

/// `before` + the marker word + `after`, probed at the marker.
fn probe_toy(before: &str, after: &str) -> Parse {
    let text = format!("{before}{MARK}{after}");
    let marker = TextSize::of(before);
    big(move || parse_toy(&text, ParseMode::Probe { marker }, Limits::EDITOR))
}

fn expected(p: &Parse) -> ExpectedSet {
    p.expected_at_marker
        .clone()
        .expect("the parser tested the marker")
}

#[test]
fn probe_records_expected_keywords_at_the_marker() {
    // After a target: a field, another operator, another target, or a clause. The marker word is then
    // left over (the toy has no aliases) and starts another statement, whose tests are not
    // recorded: the set is the first statement's that reached the marker.
    let p = probe_toy("SELECT a ", "");
    let e = expected(&p);
    assert_eq!(e.kinds, vec![K::OP, K::COMMA, K::DOT]);
    assert_eq!(e.keywords, vec![kw::FROM, kw::WHERE]);

    // After FROM: a name (the marker is a word, so the toy's `at(WORD) || at(QUOTED_IDENT)`
    // stops at the first test; only tests actually made are recorded).
    let p = probe_toy("SELECT a FROM ", "");
    let e = expected(&p);
    assert_eq!(e.kinds, vec![K::WORD]);
    assert!(e.keywords.is_empty());
    // With nothing at the caret (the end of the text), the same position is EOF.
    let p = big(|| {
        parse_toy(
            "SELECT a FROM ",
            ParseMode::Probe {
                marker: TextSize::from(14),
            },
            Limits::EDITOR,
        )
    });
    assert_eq!(expected(&p).kinds, vec![K::WORD, K::QUOTED_IDENT]);

    // In a target position: every atom test, and the clause keywords the atom refuses. The set
    // is sorted (kinds by kind, keywords by id) and has no duplicates.
    let p = probe_toy("SELECT a, ", " FROM t");
    let e = expected(&p);
    assert_eq!(e.kinds, vec![K::WORD, K::NUMBER, K::L_PAREN, K::L_BRACK]);
    assert_eq!(e.keywords, vec![kw::FROM, kw::WHERE]);
}

#[test]
fn probe_records_statement_heads_at_a_statement_start() {
    for before in ["", "SELECT 1;\n"] {
        let text = format!("{before}{MARK}");
        let marker = TextSize::of(before);
        let p = big(move || {
            parse_statement(
                &text,
                &DialectCtx::new(DialectId::Postgres, None),
                ParseMode::Probe { marker },
                Limits::EDITOR,
            )
        });
        let e = expected(&p);
        for k in [
            kw::SELECT,
            kw::WITH,
            kw::INSERT,
            kw::UPDATE,
            kw::DELETE,
            kw::CREATE,
            kw::DROP,
        ] {
            assert!(e.keywords.contains(&k), "{k:?} in {e:?}");
        }
        assert!(e.kinds.contains(&K::L_PAREN), "a parenthesised query");
    }
    // At the second word of a two-word head: the second words of the rows that start with it.
    let text = format!("CREATE {MARK}");
    let p = big(move || {
        parse_statement(
            &text,
            &DialectCtx::new(DialectId::Postgres, None),
            ParseMode::Probe {
                marker: TextSize::from(7),
            },
            Limits::EDITOR,
        )
    });
    let e = expected(&p);
    for k in [kw::TABLE, kw::VIEW, kw::INDEX, kw::SCHEMA] {
        assert!(e.keywords.contains(&k), "{k:?} in {e:?}");
    }
    assert!(!e.keywords.contains(&kw::SELECT));
}

#[test]
fn probe_is_tolerant_apart_from_the_expected_set() {
    for (before, after) in [("SELECT a ", ""), ("SELECT (1 + ", ") FROM t"), ("", "")] {
        let probe = probe_toy(before, after);
        let text = format!("{before}{MARK}{after}");
        let tolerant = big(move || parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR));
        assert_eq!(probe.green, tolerant.green);
        assert_eq!(probe.errors, tolerant.errors);
        assert_eq!(probe.limits_hit, tolerant.limits_hit);
        assert_eq!(tolerant.expected_at_marker, None);
    }
}

#[test]
fn a_marker_the_parser_never_tested_is_none() {
    // Inside an unknown statement the skip loop tests nothing; a marker in the middle of a
    // token, or past the end, is no token's start.
    let cases: [(&str, u32); 4] = [
        ("FOO hacivat_c0mpl3t10n_mark", 4),
        // ## m5-t04b: a head still on the stub (the core grammar now tests at `SELECT`'s end).
        // ## m5-t13: `VALUES` is Task 13's grammar; `CHECKPOINT` is still the stub.
        ("CHECKPOINT", 3),
        ("SELECT 1", 30),
        ("", 3),
    ];
    for (text, at) in cases {
        let p = big(move || {
            parse_statement(
                text,
                &DialectCtx::new(DialectId::Postgres, None),
                ParseMode::Probe {
                    marker: TextSize::from(at),
                },
                Limits::EDITOR,
            )
        });
        assert_eq!(p.expected_at_marker, None, "{text:?} at {at}");
    }
}
