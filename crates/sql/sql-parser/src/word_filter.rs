//! ## m5-t43-perf (R-M5-93): a fast "certainly not one of these words" test for the parser's
//! linear word lists (the precedence table's spellings, MariaDB's reserved words), asked for
//! nearly every word the parser looks at.
//!
//! The filter keys a word by its ASCII-lowercased first byte and its length: two words that are
//! equal ASCII-case-insensitively (`str::eq_ignore_ascii_case`) have the same length and the
//! same lowercased first byte, so a word the filter refuses equals none of the list's words, and
//! the caller's answer for it (a linear `eq_ignore_ascii_case` scan) is "none" without the scan.
//! A word it lets through is looked up as before.

/// The (first byte, length) keys of a word list.
#[derive(Debug, Clone)]
pub(crate) struct WordFilter {
    /// Per lowercased first byte, a bit per length (bit 63: 63 bytes or more).
    by_first: [u64; 256],
    /// The list holds the empty word.
    empty: bool,
}

impl WordFilter {
    /// The filter of `words`.
    pub(crate) fn of<'a>(words: impl IntoIterator<Item = &'a str>) -> WordFilter {
        let mut f = WordFilter {
            by_first: [0; 256],
            empty: false,
        };
        for w in words {
            match key(w) {
                Some((i, bit)) => f.by_first[i] |= bit,
                None => f.empty = true,
            }
        }
        f
    }

    /// Whether `word` may equal one of the list's words, ASCII case-insensitively (`false`:
    /// certainly none).
    pub(crate) fn may(&self, word: &str) -> bool {
        match key(word) {
            Some((i, bit)) => self.by_first[i] & bit != 0,
            None => self.empty,
        }
    }
}

fn key(word: &str) -> Option<(usize, u64)> {
    let b = *word.as_bytes().first()?;
    Some((usize::from(b.to_ascii_lowercase()), 1 << word.len().min(63)))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::WordFilter;

    #[test]
    fn listed_words_pass_in_any_case_and_others_mostly_do_not() {
        let f = WordFilter::of(["AND", "IS", "NOT", "BETWEEN", "İ"]);
        for w in ["and", "And", "AND", "is", "not", "between", "İ"] {
            assert!(f.may(w), "{w}");
        }
        for w in ["FROM", "as", "x", "", "ANDY", "i"] {
            assert!(!f.may(w), "{w}");
        }
        assert!(WordFilter::of([""]).may(""));
    }

    proptest! {
        /// The filter never refuses a word that equals a listed one (its soundness).
        #[test]
        fn never_refuses_a_listed_word(
            words in prop::collection::vec("[a-zA-Z_İı0-9]{0,70}", 0..20),
            probe in "[a-zA-Z_İı0-9]{0,70}",
        ) {
            let f = WordFilter::of(words.iter().map(String::as_str));
            if words.iter().any(|w| w.eq_ignore_ascii_case(&probe)) {
                prop_assert!(f.may(&probe));
            }
            for w in &words {
                prop_assert!(f.may(&w.to_ascii_uppercase()));
                prop_assert!(f.may(&w.to_ascii_lowercase()));
            }
        }
    }
}
