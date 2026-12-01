//! M5 Task 4a: the limit guards (alg/11 PARSE-02 "Guards", R-M5-25). `steps` counts every
//! lookahead and resets on a bump; `depth` counts prefix recursion through `Parser::nest`; a stack
//! guard catches recursion that does not count depth; a limit hit is never a panic or a crash,
//! and the tree stays lossless.

#[path = "support/toy_grammar.rs"]
mod toy_grammar;

use proptest::prelude::*;
use rowan::WalkEvent;
use sql_parser::limits::{MAX_TREE_DEPTH, last_parse_stack};
use sql_parser::pool::{PARSER_STACK_BYTES, ParsePool};
use sql_parser::{LimitKind, Limits, Parse, ParseErrorCode, ParseMode};
use sql_syntax::{SyntaxKind as K, SyntaxNode};
use toy_grammar::parse_toy;

fn big<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    sql_text::stack::spawn_big_stack("t04a-limits".into(), f)
        .unwrap()
        .join()
        .unwrap()
}

fn toy_on_big_stack(text: String, limits: Limits) -> Parse {
    big(move || parse_toy(&text, ParseMode::Tolerant, limits))
}

fn assert_lossless(p: &Parse, text: &str) {
    let root = SyntaxNode::new_root(p.green.clone());
    assert_eq!(root.kind(), K::SOURCE_FILE);
    assert!(root.text() == text, "the tree lost or changed text");
}

fn has_error(p: &Parse, code: ParseErrorCode) -> bool {
    p.errors.iter().any(|e| e.code == code)
}

const fn steps(max_steps: u32) -> Limits {
    Limits {
        max_steps,
        ..Limits::EDITOR
    }
}

#[test]
fn depth_guard_reports_too_deep() {
    // `(` × 10,000 through the toy grammar: TooDeep at level 1,001, no stack overflow.
    let text = format!("SELECT {}1", "(".repeat(10_000));
    let p = toy_on_big_stack(text.clone(), Limits::EDITOR);
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert!(has_error(&p, ParseErrorCode::TooDeep));
    assert_lossless(&p, &text);
    // Strict's 256 levels, the same way.
    let p = toy_on_big_stack(text.clone(), Limits::STRICT);
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert_lossless(&p, &text);
}

#[test]
fn too_deep_wraps_the_group_up_to_its_closer_and_parsing_goes_on() {
    let text = format!("SELECT {}1{} FROM t", "(".repeat(300), ")".repeat(300));
    let p = toy_on_big_stack(text.clone(), Limits::STRICT);
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert_lossless(&p, &text);
    let root = SyntaxNode::new_root(p.green.clone());
    // The group past level 256 is one ERROR node, from its `(` to its matching `)`.
    let errors: Vec<_> = root
        .descendants()
        .filter(|n| n.kind() == K::ERROR)
        .collect();
    assert_eq!(errors.len(), 1);
    let inner = 300 - 256;
    assert_eq!(
        errors[0].text().to_string(),
        format!("{}1{}", "(".repeat(inner), ")".repeat(inner))
    );
    // Every level below it closed normally, and the FROM clause after it parsed.
    assert!(!has_error(&p, ParseErrorCode::MissingRParen));
    assert!(root.descendants().any(|n| n.kind() == K::FROM_CLAUSE));
}

#[test]
fn nesting_at_exactly_max_depth_is_not_a_limit() {
    for (limits, depth) in [(Limits::EDITOR, 1000), (Limits::STRICT, 256)] {
        let ok = format!("SELECT {}1{}", "(".repeat(depth), ")".repeat(depth));
        let p = toy_on_big_stack(ok.clone(), limits);
        assert_eq!(p.limits_hit, None, "depth {depth}");
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        let over = format!("SELECT {}1{}", "(".repeat(depth + 1), ")".repeat(depth + 1));
        let p = toy_on_big_stack(over, limits);
        assert_eq!(
            p.limits_hit,
            Some(LimitKind::TooDeep),
            "depth {}",
            depth + 1
        );
    }
}

/// The address of a local in the caller's frame (the stack grows down on every target).
#[inline(always)]
fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

/// T1a carry N1: measured, not assumed. On a pool job, the distance from a local at the job's
/// entry to the deepest frame of a `Limits::EDITOR.max_depth` parse is at most half the parser
/// stack, so a caller that nests `run`/`run_blocking` inline keeps the other half (ADR 0010
/// `m5-t01a`). Debug and release (CI runs both); the per-level frame size is printed as an
/// `HV-FACT` line for ADR 0010 `m5-t04a` (R-M5-25).
#[test]
fn max_depth_parse_fits_half_the_parser_stack_measured_by_addresses() {
    let pool = ParsePool::new(1);
    let measure = |depth: usize| {
        pool.run(move || {
            let entry = stack_here();
            let text = format!("SELECT {}1{}", "(".repeat(depth), ")".repeat(depth));
            let p = parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR);
            let used = last_parse_stack();
            assert!(used.entry <= entry, "the parse's entry is below the job's");
            (p.limits_hit, entry - used.deepest, used.bytes())
        })
        .unwrap()
    };
    let max = Limits::EDITOR.max_depth as usize;
    let (hit, from_job, _) = measure(max);
    assert_eq!(hit, None);
    assert!(
        from_job <= PARSER_STACK_BYTES / 2,
        "a max-depth parse used {from_job} bytes of the {PARSER_STACK_BYTES}-byte stack"
    );
    let (_, _, at_100) = measure(100);
    let (_, _, at_max) = measure(max);
    let per_level = (at_max - at_100) / (max - 100);
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "HV-FACT m5-t04a toy_frame_bytes_per_level_{profile}={per_level} \
         toy_max_depth_stack_bytes_{profile}={at_max}"
    );
    assert!(per_level > 0);
}

#[test]
fn recursion_that_does_not_count_depth_is_stopped_by_the_stack_guard() {
    // `[` recursion is not counted by the toy grammar: only the stack guard stops it, as
    // TooDeep, long before a 16 MiB stack overflows.
    let text = format!("SELECT {}1", "[".repeat(200_000));
    let p = toy_on_big_stack(text.clone(), Limits::EDITOR);
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert!(has_error(&p, ParseErrorCode::TooDeep));
    assert_lossless(&p, &text);
    let used = big(move || {
        let _ = parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR);
        last_parse_stack().bytes()
    });
    assert!(used <= PARSER_STACK_BYTES / 2, "{used}");

    // Recursion without a bump and without depth (`SINK`): stopped too, and the parse returns.
    let p = toy_on_big_stack("SELECT SINK FROM t".into(), Limits::EDITOR);
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert_lossless(&p, "SELECT SINK FROM t");
}

#[test]
fn a_small_stack_gets_a_small_budget_instead_of_an_overflow() {
    // A thread the parser does not know (a plain 2 MiB std thread, the size of a test thread):
    // the guard uses a small budget, so deep input is TooDeep, never an abort.
    let text = format!("SELECT {}1", "[".repeat(200_000));
    let p = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn({
            let text = text.clone();
            move || parse_toy(&text, ParseMode::Tolerant, Limits::EDITOR)
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert_lossless(&p, &text);
}

/// The tree's depth, walked iteratively.
fn tree_depth(p: &Parse) -> usize {
    let (mut depth, mut max) = (0usize, 0usize);
    for e in SyntaxNode::new_root(p.green.clone()).preorder() {
        match e {
            WalkEvent::Enter(_) => {
                depth += 1;
                max = max.max(depth);
            }
            WalkEvent::Leave(_) => depth -= 1,
        }
    }
    max
}

#[test]
fn deep_trees_are_capped_so_any_thread_can_drop_them() {
    // A 100,000-operator left-associative chain parses iteratively, but as nested BIN_EXPRs it
    // would be a 100,000-deep tree, and rowan drops a tree recursively (about 365 bytes a level
    // in debug): dropping it would overflow even a 16 MiB stack. The build phase caps the
    // depth, keeps every byte, and reports TooDeep.
    let text = format!("SELECT {}1", "1 + ".repeat(100_000));
    let p = toy_on_big_stack(text.clone(), Limits::EDITOR);
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert!(has_error(&p, ParseErrorCode::TooDeep));
    assert_lossless(&p, &text);
    assert_eq!(tree_depth(&p), MAX_TREE_DEPTH);
    // The capped tree drops on a 2 MiB thread (a test thread; debug's frames are the larger).
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || drop(p))
        .unwrap()
        .join()
        .unwrap();
    // The same without spaces (`a+a+a…`: three-child BIN_EXPRs, the shape rowan's node cache
    // would hash recursively; the engine builds without that cache, Task 3's finding), 200,000
    // operators deep: built in linear time, capped, and dropped on a 2 MiB thread.
    let text = format!("SELECT {}a", "a+".repeat(200_000));
    let started = std::time::Instant::now();
    let p = toy_on_big_stack(text.clone(), Limits::EDITOR);
    println!(
        "HV-FACT m5-t04a chain_200k_no_spaces_parse_ms={}",
        started.elapsed().as_millis()
    );
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert_lossless(&p, &text);
    assert_eq!(tree_depth(&p), MAX_TREE_DEPTH);
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || drop(p))
        .unwrap()
        .join()
        .unwrap();
    // A space-free field chain `a.a.a…` (QualifiedName-like, joint tokens), the same way.
    let text = format!("SELECT {}a", "a.".repeat(200_000));
    let p = toy_on_big_stack(text.clone(), Limits::EDITOR);
    assert_eq!(p.limits_hit, Some(LimitKind::TooDeep));
    assert_lossless(&p, &text);
    assert_eq!(tree_depth(&p), MAX_TREE_DEPTH);
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || drop(p))
        .unwrap()
        .join()
        .unwrap();
    // Just under the cap is not a limit.
    let text = format!("SELECT {}1", "1 + ".repeat(MAX_TREE_DEPTH - 6));
    let p = toy_on_big_stack(text.clone(), Limits::EDITOR);
    assert_eq!(p.limits_hit, None);
    assert!(tree_depth(&p) < MAX_TREE_DEPTH);
}

#[test]
fn a_loop_that_never_bumps_is_parser_stuck() {
    // `SPINEOF` looks ahead forever without bumping but stops at EOF: the steps guard makes
    // every lookahead EOF, and the parse returns with ParserStuck.
    for limits in [steps(10_000), Limits::STRICT] {
        let p = toy_on_big_stack("SELECT a, SPINEOF FROM t".into(), limits);
        assert_eq!(p.limits_hit, Some(LimitKind::ParserStuck));
        assert!(has_error(&p, ParseErrorCode::ParserStuck));
        assert_lossless(&p, "SELECT a, SPINEOF FROM t");
        // The rest of the statement is one ERROR node.
        let root = SyntaxNode::new_root(p.green.clone());
        let errors: Vec<_> = root
            .descendants()
            .filter(|n| n.kind() == K::ERROR)
            .collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].text().to_string(), "SPINEOF FROM t");
    }
    // `SPIN` ignores EOF as well: the engine's hard stop ends it.
    for limits in [steps(10_000), Limits::STRICT] {
        let p = toy_on_big_stack("SELECT SPIN; SELECT 2".into(), limits);
        assert_eq!(p.limits_hit, Some(LimitKind::ParserStuck));
        assert_lossless(&p, "SELECT SPIN; SELECT 2");
    }
}

#[test]
fn steps_reset_on_every_bump() {
    // A long statement takes far more lookaheads than `max_steps` in total, but never that many
    // without a bump, so it is not stuck.
    let text = format!("SELECT {}1", "1 + ".repeat(3_000));
    let p = toy_on_big_stack(text.clone(), steps(64));
    assert_eq!(p.limits_hit, None);
    assert!(p.errors.is_empty());
}

#[test]
fn too_many_tokens_is_one_error_node() {
    let limits = Limits {
        max_tokens: 3,
        ..Limits::STRICT
    };
    let p = toy_on_big_stack("SELECT 1, 2".into(), limits);
    assert_eq!(p.limits_hit, Some(LimitKind::TooManyTokens));
    assert!(has_error(&p, ParseErrorCode::TooManyTokens));
    assert_lossless(&p, "SELECT 1, 2");
    let p = toy_on_big_stack(
        "SELECT 1, 2".into(),
        Limits {
            max_tokens: 4,
            ..limits
        },
    );
    assert_eq!(p.limits_hit, None);
}

#[test]
fn too_large_is_checked_before_lexing() {
    let limits = Limits {
        max_bytes: 8,
        ..Limits::STRICT
    };
    let p = toy_on_big_stack("SELECT 123".into(), limits);
    assert_eq!(p.limits_hit, Some(LimitKind::TooLarge));
    assert!(has_error(&p, ParseErrorCode::TooLarge));
    assert_lossless(&p, "SELECT 123");
}

/// Adversarial token soup: words, keywords, the toy's uncounted recursion, brackets, operators,
/// literals, comments and separators in any order. (`SPINEOF` is left to its own test: under
/// `Limits::EDITOR` each one costs 15 million lookaheads.)
fn soup() -> impl Strategy<Value = String> {
    let piece = prop::sample::select(vec![
        "SELECT", "FROM", "WHERE", "SINK", "a", "1", "'x'", "'open", "(", ")", "[", "]", ",", ";",
        "+", "*", "=", "--c\n", "/*c*/", "\n\n", " ", "$$", "\"q", "::", "\0",
    ]);
    prop::collection::vec(piece, 0..120).prop_map(|v| v.join(" "))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: if cfg!(feature = "fuzz-props") { 2048 } else { 128 },
        ..ProptestConfig::default()
    })]

    /// The plan's `steps_guard_never_panics`: whatever the soup, through the toy grammar under
    /// the release limits and a tight steps limit, a parse returns a lossless tree; a stuck or
    /// too-deep parse says so.
    #[test]
    fn steps_guard_never_panics(text in soup()) {
        for limits in [Limits::EDITOR, Limits::STRICT, steps(500)] {
            let p = toy_on_big_stack(text.clone(), limits);
            assert_lossless(&p, &text);
            if p.limits_hit == Some(LimitKind::ParserStuck) {
                prop_assert!(p.errors.iter().any(|e| e.code == ParseErrorCode::ParserStuck));
            }
            for e in &p.errors {
                prop_assert!(u32::from(e.range.end()) as usize <= text.len());
            }
        }
    }
}
