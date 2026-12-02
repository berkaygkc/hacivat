//! Hostile review of M5 Task 4a (reviewer-written; adopted in fix round 1, with the
//! expectations of the fixes: M1 root tokens, I2 and the requirement check, R-M5-54's tree cap
//! on a half-used 512 KiB thread, M4's real stack room, M2's one-statement rule, M3's bounds).

#[path = "support/toy_grammar.rs"]
mod toy_grammar;

use std::hash::{Hash, Hasher};

use rowan::{GreenNodeBuilder, Language};
use sql_dialect::{DialectCtx, DialectId};
use sql_parser::parser::{Parser, parse_with};
use sql_parser::{Limits, Parse, ParseMode, parse_statement, validate_strict};
use sql_syntax::{SqlLanguage, StmtKind, SyntaxKind as K, SyntaxNode};
use toy_grammar::parse_toy;

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

fn big<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    sql_text::stack::spawn_big_stack("rev".into(), f)
        .unwrap()
        .join()
        .unwrap()
}

// ## m5-ci-5
/// The smallest thread the product drops, hashes or compares a tree on: 512 KiB (a GCD worker on
/// macOS), 1 MiB on Windows, whose GPUI threads (the process thread pool, the main thread) have
/// the executable's 1 MiB reserve and whose MSVC x64 frames are larger (`tests/limits.rs`
/// `SMALL_THREAD`; ADR 0010 `m5-ci-5`). `h5` keeps 512 KiB everywhere: it parses, and the
/// parse's stack guard measures by addresses.
const SMALL_THREAD: usize = if cfg!(windows) { 1 << 20 } else { 512 << 10 };

#[inline(never)]
fn here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

/// Burns about `bytes` of stack (measured by addresses from the first call, so debug builds'
/// larger frames do not overshoot), then runs `f`.
fn burn<R>(bytes: usize, f: &mut dyn FnMut() -> R) -> R {
    let top = {
        let x = 0u8;
        std::hint::black_box(&raw const x).addr()
    };
    burn_from(top, bytes, f)
}

#[inline(never)]
fn burn_from<R>(top: usize, bytes: usize, f: &mut dyn FnMut() -> R) -> R {
    let buf = std::hint::black_box([1u8; 1024]);
    let here = std::hint::black_box(&raw const buf).addr();
    if top.saturating_sub(here) + 2048 >= bytes {
        return f();
    }
    let r = burn_from(top, bytes, f);
    std::hint::black_box(&buf);
    r
}

/// (1) A root-level significant token outside every statement node: a forged/spliced tree
/// `SOURCE_FILE { WORD "DROP", …, SELECT_STMT {...} }`. Fixed (M1): Strict rejects any root
/// token that is not trivia or `;`.
#[test]
fn h1_root_level_significant_token_is_rejected_by_strict() {
    let clean = big(|| parse_toy("SELECT a", ParseMode::Strict, Limits::STRICT));
    assert_eq!(validate_strict(&clean, &pg()), Ok(StmtKind::Select));
    let raw = SqlLanguage::kind_to_raw;
    let mut b = GreenNodeBuilder::new();
    b.start_node(raw(K::SOURCE_FILE));
    b.token(raw(K::WORD), "DROP");
    b.token(raw(K::WHITESPACE), " ");
    b.token(raw(K::WORD), "TABLE");
    b.token(raw(K::WHITESPACE), " ");
    b.token(raw(K::WORD), "t");
    b.token(raw(K::SEMICOLON), ";");
    b.token(raw(K::WHITESPACE), " ");
    b.finish_node();
    // After the root tokens, the toy's own clean (Strict-accepted) statement node.
    let stmt = SyntaxNode::new_root(clean.green.clone())
        .first_child()
        .unwrap();
    let mut children: Vec<rowan::NodeOrToken<rowan::GreenNode, rowan::GreenToken>> =
        b.finish().children().map(|c| c.to_owned()).collect();
    children.push(rowan::NodeOrToken::Node(stmt.green().to_owned()));
    let forged = Parse {
        green: rowan::GreenNode::new(raw(K::SOURCE_FILE), children),
        ..clean
    };
    assert_eq!(
        SyntaxNode::new_root(forged.green.clone())
            .text()
            .to_string(),
        "DROP TABLE t; SELECT a"
    );
    let v = validate_strict(&forged, &pg());
    println!("HOSTILE h1 verdict on root-level `DROP TABLE t;` + SELECT: {v:?}");
    assert_eq!(
        v,
        Err(sql_parser::StrictParseError::Unparsed {
            range: sql_text::TextRange::new(0.into(), 4.into())
        }),
        "Strict accepted a root-level significant token"
    );
}

/// (2) A rule that answers the wrong kind. Fixed: the requirement check rejects the tree, and
/// through the dispatch the row's kind is checked (I2).
#[test]
fn h2_a_rule_answering_the_wrong_kind_is_rejected_by_strict() {
    fn lying(p: &mut Parser<'_>) -> StmtKind {
        while !p.at_eof() && !p.at(K::SEMICOLON) {
            p.bump();
        }
        StmtKind::Select
    }
    let p = big(|| {
        parse_with(
            "DROP TABLE t",
            &pg(),
            ParseMode::Strict,
            Limits::STRICT,
            lying,
        )
    });
    let v = validate_strict(&p, &pg());
    println!("HOSTILE h2 verdict on `DROP TABLE t` answered as Select: {v:?}");
    // The SELECT_STMT node does not meet `SelectStmt`'s requirements (no query body). Through
    // the dispatch the row's kind is checked too (the unit test of `parser.rs`).
    assert!(v.is_err(), "{v:?}");
}

/// (3) Drop / Eq / Hash / Debug of a tree at MAX_TREE_DEPTH on a 512 KiB thread with some of
/// it already used (a GPUI executor thread is 524 KiB on macOS). Adopted: every op, with 256 KiB
/// used in release and 128 KiB in debug (R-M5-54; debug's rowan frames are larger, see
/// `tests/limits.rs`); `HOSTILE_OP`/`HOSTILE_PRE_KIB` still pick one by hand. On Windows the
/// thread is 1 MiB ([`SMALL_THREAD`]).
#[test]
fn h3_capped_tree_on_a_512k_thread() {
    let ops: Vec<String> = match std::env::var("HOSTILE_OP") {
        Ok(op) => vec![op],
        Err(_) => ["drop", "eq", "hash", "red", "debug"]
            .map(String::from)
            .to_vec(),
    };
    for op in ops {
        h3_one(op);
    }
}

fn h3_one(what: String) {
    let text = format!("SELECT {}1", "1 + ".repeat(20_000));
    let t2 = text.clone();
    let a = big(move || parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR));
    let b = big(move || parse_toy(&t2, ParseMode::Tolerant, Limits::EDITOR));
    let pre: usize = std::env::var("HOSTILE_PRE_KIB")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(if cfg!(debug_assertions) { 128 } else { 256 })
        << 10;
    println!(
        "HOSTILE h3 op={what} pre={}KiB thread={}KiB",
        pre >> 10,
        SMALL_THREAD >> 10
    );
    std::thread::Builder::new()
        .stack_size(SMALL_THREAD)
        .spawn(move || {
            // `slot` holds the only reference to tree A; `b` is an independently built tree.
            let mut slot = Some(a);
            burn(pre, &mut || match what.as_str() {
                "eq" => {
                    let a = slot.as_ref().unwrap();
                    let same = *a == b;
                    println!("HOSTILE h3 eq={same}");
                }
                "hash" => {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    slot.as_ref().unwrap().hash(&mut h);
                    println!("HOSTILE h3 hash={}", h.finish());
                }
                "debug" => {
                    let s = format!("{:?}", slot.as_ref().unwrap().green);
                    println!("HOSTILE h3 debug_len={}", s.len());
                }
                "red" => {
                    let only = slot.take().unwrap();
                    let root = SyntaxNode::new_root(only.green.clone());
                    let leaf = root.last_token().unwrap();
                    drop(root);
                    drop(only);
                    drop(leaf);
                    println!("HOSTILE h3 red ok");
                }
                _ => {
                    drop(slot.take());
                    println!("HOSTILE h3 drop ok");
                }
            });
            // Leftover trees go back to the (big) caller, so only the op ran on 512 KiB.
            (slot, b)
        })
        .unwrap()
        .join()
        .map(|x| big(move || drop(x)))
        .unwrap();
}

/// (4) A big-stack caller that used more than "the other half" and then parses inline. Fixed
/// (M4): the budget is capped by the room really left on the thread.
#[test]
fn h4_inline_parse_after_the_caller_used_more_than_half() {
    let pre: usize = std::env::var("HOSTILE_PRE_KIB")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(9 * 1024)
        << 10;
    let text = format!("SELECT {}1", "[".repeat(400_000));
    let r = big(move || {
        let top = here();
        burn(pre, &mut || {
            println!(
                "HOSTILE h4 really used before the parse: {} KiB",
                (top - here()) >> 10
            );
            let p = parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR);
            p.limits_hit
        })
    });
    println!("HOSTILE h4 pre={}KiB survived: {r:?}", pre >> 10);
    assert_eq!(r, Some(sql_parser::LimitKind::TooDeep));
}

/// (5) A plain 512 KiB thread already half used (the case `SMALL_STACK_BUDGET`'s doc names).
/// Fixed: the small budget is 128 KiB.
#[test]
fn h5_small_budget_on_a_half_used_512k_thread() {
    let pre: usize = std::env::var("HOSTILE_PRE_KIB")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(256)
        << 10;
    let text = format!("SELECT {}1", "[".repeat(200_000));
    let r = std::thread::Builder::new()
        .stack_size(512 << 10)
        .spawn(move || {
            burn(pre, &mut || {
                parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR).limits_hit
            })
        })
        .unwrap()
        .join()
        .unwrap();
    println!("HOSTILE h5 pre={}KiB survived: {r:?}", pre >> 10);
    assert_eq!(r, Some(sql_parser::LimitKind::TooDeep));
}

/// (6) A stuck rule that opens markers in a loop under the editor's limits: time and events.
#[test]
// Fixed (M3): the event bound and the sentinel markers keep it fast (about 250 ms in debug).
fn h6_stuck_start_loop_under_editor_limits() {
    fn opener(p: &mut Parser<'_>) -> StmtKind {
        loop {
            let m = p.start();
            m.abandon(p);
        }
    }
    fn spin(p: &mut Parser<'_>) -> StmtKind {
        loop {
            let _ = p.current();
        }
    }
    for (name, rule) in [
        ("opener", opener as fn(&mut Parser<'_>) -> StmtKind),
        ("spin", spin),
    ] {
        let t = std::time::Instant::now();
        let p =
            big(move || parse_with("SELECT 1", &pg(), ParseMode::Tolerant, Limits::EDITOR, rule));
        println!(
            "HOSTILE h6 {name}: {:?} in {} ms",
            p.limits_hit,
            t.elapsed().as_millis()
        );
        assert_eq!(p.limits_hit, Some(sql_parser::LimitKind::ParserStuck));
    }
}

/// (7) The unknown-statement rule vs sql-split: multi-line statements that sql-split keeps as
/// one (its `prev_exceptions` / head continuations) become several statement nodes here.
#[test]
fn h7_unknown_statement_splits_multiline_statements() {
    for text in [
        "UPDATE t\nSET a = 1\nWHERE b",
        "INSERT INTO t (a)\nSELECT 1",
        "CREATE VIEW v AS\nSELECT 1",
        "WITH x AS (SELECT 1)\nSELECT * FROM x",
        "SELECT a FROM t\nUNION ALL\nSELECT b FROM u",
        "FOOBAR x\nDELETE FROM t",
    ] {
        let t = text.to_string();
        let p = big(move || parse_statement(&t, &pg(), ParseMode::Tolerant, Limits::EDITOR));
        let root = SyntaxNode::new_root(p.green.clone());
        let n = root.children().count();
        println!(
            "HOSTILE h7 {text:?}: {n} statement nodes, kinds {:?}",
            p.stmt_kinds
        );
        // Fixed (M2): one statement in, one statement node out.
        assert_eq!(n, 1, "{text:?}");
    }
}

/// (8) A HardStop payload caught by an inner catch_unwind in a grammar rule: the rule
/// swallows it and keeps going; does the parse still terminate?
#[test]
fn h8_rule_that_catches_the_hard_stop() {
    fn swallow(p: &mut Parser<'_>) -> StmtKind {
        for _ in 0..5 {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                loop {
                    let _ = p.current();
                }
            }));
        }
        // keep going after the swallowed stops: bump what is left
        while !p.at_eof() {
            p.bump();
        }
        StmtKind::Select
    }
    let limits = Limits {
        max_steps: 10_000,
        ..Limits::STRICT
    };
    let p = big(move || parse_with("SELECT 1, 2", &pg(), ParseMode::Strict, limits, swallow));
    let root = SyntaxNode::new_root(p.green.clone());
    assert_eq!(root.text().to_string(), "SELECT 1, 2");
    println!(
        "HOSTILE h8 limits={:?} strict={:?}",
        p.limits_hit,
        validate_strict(&p, &pg())
    );
    assert_eq!(p.limits_hit, Some(sql_parser::LimitKind::ParserStuck));
    assert!(validate_strict(&p, &pg()).is_err());
}
