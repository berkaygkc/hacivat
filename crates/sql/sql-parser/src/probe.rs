//! Probe mode (alg/11 PARSE-02 "Probe mode", SQL-COMPL-01). The marker is a text offset; the
//! **probe token** is the first significant token that starts at or after it (EOF when none
//! does). Completion inserts its marker word at the caret (or passes the start of the
//! identifier being typed), so the probe token is the one the caret is on.
//!
//! Every `at`-family test (`at`, `nth_at(0, …)`, `at_kw`, `at_ts`, `at_kws`, `eat`, `expect`)
//! made while the parser stands on the probe token is recorded, and so are the statement heads
//! when the probe token starts a statement. Lookahead that only skips (`current`, `nth`, the
//! unknown-statement loop, the recovery checks of `err_recover`) is not a test and is not
//! recorded. Recording stops when the first statement that reached the probe token ends (a
//! marker word the grammar left over must not report the next statement's heads), and after a
//! guard aborts the parse.
//!
//! `Parse::expected_at_marker` is `None` when nothing was recorded (the marker sits inside an
//! unknown statement or a token, or past every test), and the sorted, de-duplicated set
//! otherwise.

use sql_text::TextSize;

use crate::ExpectedSet;
use crate::parser::Input;

pub(crate) struct Probe {
    /// The significant index of the probe token (`sig_len` for EOF).
    at: usize,
    set: ExpectedSet,
    recorded: bool,
    frozen: bool,
}

impl Probe {
    pub(crate) fn new(input: &Input<'_>, marker: TextSize) -> Probe {
        // ## m5-t04b (named exception): a marker past the end of the text is no position at
        // all (the core grammar tests at EOF, which a marker at the very end does mean).
        let at = if marker > input.len {
            usize::MAX
        } else {
            input
                .sig
                .partition_point(|&raw| input.raw_starts[raw as usize] < marker)
        };
        Probe {
            at,
            set: ExpectedSet::default(),
            recorded: false,
            frozen: false,
        }
    }

    /// Whether significant position `pos` is the probe token.
    pub(crate) fn at(&self, pos: usize) -> bool {
        !self.frozen && pos == self.at
    }

    /// Records what `f` adds when the parser stands on the probe token.
    pub(crate) fn record(&mut self, pos: usize, f: impl FnOnce(&mut ExpectedSet)) {
        if self.at(pos) {
            f(&mut self.set);
            self.recorded = true;
        }
    }

    /// A statement ended: if it recorded anything, the set is final.
    pub(crate) fn statement_done(&mut self) {
        if self.recorded {
            self.frozen = true;
        }
    }

    pub(crate) fn into_set(self) -> Option<ExpectedSet> {
        if !self.recorded {
            return None;
        }
        let mut set = self.set;
        set.kinds.sort_unstable();
        set.kinds.dedup();
        set.keywords.sort_unstable();
        set.keywords.dedup();
        Some(set)
    }
}
