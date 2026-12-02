//! The v1 rules: correctness 1-10 (Task 31), the rest (Task 32). Each file is its task's.

pub mod correctness;
pub mod correctness_more;
pub mod destructive;
pub mod style;
pub mod suspicious;

// ## m5-t31-registry: the rules the engine runs, in priority order (when two fixes overlap the
// earlier rule's wins). Task 32 appends its modules' rules here.
use crate::engine::Rule;

/// Every registered rule.
pub fn registry() -> &'static [&'static dyn Rule] {
    correctness::RULES
}
