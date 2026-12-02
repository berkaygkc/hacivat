//! The limit guards (alg/11 PARSE-02 "Guards", R-M5-25).
//!
//! - **Steps:** every lookahead counts one step, and so does every call that makes no progress
//!   (`start`, `error`, `nest`, a bump at EOF, a refused joint bump, a classifier flag); a bump
//!   resets the count. More than `Limits::max_steps` steps without a bump is `ParserStuck`.
//! - **Depth:** `Parser::nest` counts one level of prefix recursion (parentheses, subqueries,
//!   `CASE`, function arguments); past `Limits::max_depth` it is `TooDeep`, and the group is one
//!   `ERROR` node up to its closer.
//! - **Stack:** every step also compares the address of a local with the parse's entry. Past
//!   the budget the parse is `TooDeep`: recursion a grammar forgot to count still never
//!   overflows. On a big-stack thread the budget is [`STACK_BUDGET`], capped by the room really
//!   left below the parse's entry (`sql_text::stack::stack_room`, less [`STACK_MARGIN`]), so a
//!   caller that already used more than half the stack still cannot be overflowed; elsewhere it
//!   is [`SMALL_STACK_BUDGET`].
//!
//! - **Tree depth:** the build phase opens no node deeper than [`MAX_TREE_DEPTH`] (the text
//!   stays whole) and reports `TooDeep`: rowan drops, hashes and compares a tree recursively,
//!   wherever that happens, so an iterative chain must not become an arbitrarily deep tree.
//!
//! `ParserStuck` and the stack guard *abort* the parse: from then on every lookahead answers
//! `EOF` and nothing is consumed or reported, so the grammar's rules unwind on their own, and the
//! tokens left over become one `ERROR` node. A rule that ignores `EOF` (it loops or recurses
//! without looking for it) is ended by a **hard stop**: another `max_steps` steps after the
//! abort, or a stack past the budget by another sixteenth, unwind to `parse_with` with a private
//! payload (`resume_unwind`, which runs no panic hook), and the build phase closes what was
//! open. Under `panic = "abort"` (a fuzz build) the hard stop aborts the process instead, which
//! is the report such a grammar bug deserves. Neither guard ever panics.

use std::cell::Cell;

use crate::pool::PARSER_STACK_BYTES;

/// How much stack one parse may use on a big-stack thread: half the parser stack, less 1 MiB of
/// margin for the frames below the last check and the build phase. The other half is the
/// caller's (ADR 0010 `m5-t01a` "Inline nesting headroom").
pub const STACK_BUDGET: usize = PARSER_STACK_BYTES / 2 - (1 << 20);

/// How much stack one parse may use on any other thread (a thread the parser did not start may
/// be a 512 KiB GCD worker that is already half used). No parse belongs there (GC "Threading
/// and stacks"); this only turns a mistake into `TooDeep` instead of an abort.
pub const SMALL_STACK_BUDGET: usize = 128 << 10;

/// What a parse on a big-stack thread leaves unused of the room it finds: the frames above the
/// thread's recorded top, the hard stop's sixteenth, the frames below the last check and the
/// build phase.
pub const STACK_MARGIN: usize = 512 << 10;

/// ## m5-t13-fr1, R-M5-65 (controller): the depth units a group that opens a query costs
/// (`Parser::nest_query`); every other nesting level costs one. A query level holds the most
/// stack a nesting level can (its clause and set-operation frames on top of a full operator
/// ladder), so `Limits::EDITOR.max_depth` (768) stays and every shape keeps at least 512 KiB
/// under the stack guard's budget (`tests/stack_depth.rs`).
pub const QUERY_DEPTH_UNITS: u32 = 2;

/// The deepest a green tree may be, the root included: the build phase's backstop (`build`).
/// R-M5-54 (controller, fix round 1): 1,024, because Task 4b builds long same-precedence,
/// set-operation and dot chains flat (R-M5-53), so only genuinely nested shapes count. rowan
/// drops, hashes and compares a tree recursively wherever that happens (dropping measured on
/// `m5-t04a` at about 365 bytes a level in debug and 78 in release); a tree this deep is dropped,
/// hashed and compared on a 512 KiB thread that already used 256 KiB (`tests/limits.rs`; 1 MiB
/// on Windows, the smallest GPUI thread there, whose MSVC frames are larger: ADR 0010 `m5-ci-5`).
pub const MAX_TREE_DEPTH: usize = 1024;

/// Where the last parse on this thread started and the deepest frame its guards saw (stack
/// addresses; the stack grows down on every supported target).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StackUse {
    /// The address of a local in `parse_with`'s frame.
    pub entry: usize,
    /// The lowest address a guard check saw.
    pub deepest: usize,
}

impl StackUse {
    /// The bytes of stack the parse used below its entry.
    pub fn bytes(&self) -> usize {
        self.entry.saturating_sub(self.deepest)
    }
}

thread_local! {
    static LAST_PARSE: Cell<StackUse> = const {
        Cell::new(StackUse { entry: 0, deepest: 0 })
    };
}

/// The stack use of the last parse that finished on this thread (the measurement behind
/// `Limits::EDITOR.max_depth`, R-M5-25; the T1a carry N1 test reads it). Hidden: a test hook,
/// not an API.
#[doc(hidden)]
pub fn last_parse_stack() -> StackUse {
    LAST_PARSE.with(Cell::get)
}

pub(crate) fn record_last_parse(used: StackUse) {
    LAST_PARSE.with(|c| c.set(used));
}

/// The address of a local in the caller's frame.
#[inline(always)]
pub(crate) fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

/// The stack budget of a parse starting on this thread.
pub(crate) fn budget_here() -> usize {
    match sql_text::stack::stack_room() {
        // The budget and the hard stop's sixteenth fit in the room left, less the margin.
        Some(room) => STACK_BUDGET.min(room.saturating_sub(STACK_MARGIN) / 17 * 16),
        None => SMALL_STACK_BUDGET,
    }
}

/// The payload of a hard stop (never seen outside `parse_with`).
pub(crate) struct HardStop;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_leaves_the_caller_half_the_stack() {
        const { assert!(STACK_BUDGET + STACK_BUDGET / 16 < PARSER_STACK_BYTES / 2) };
        const { assert!(SMALL_STACK_BUDGET + SMALL_STACK_BUDGET / 16 < 512 << 10) };
        assert_eq!(
            StackUse {
                entry: 10,
                deepest: 4
            }
            .bytes(),
            6
        );
        assert_eq!(
            StackUse {
                entry: 4,
                deepest: 10
            }
            .bytes(),
            0
        );
    }
}
