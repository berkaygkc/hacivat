// ## m5-t07-completion
//! The popup's local matcher (UI-EDIT-16 step 5): the typed prefix against each item's
//! `filter_key`, in tiers Exact > Prefix > WordPrefix (initials across `_` and camelCase) >
//! Substring > Fuzzy, then the **tolerant** tier (`ı İ I i` one letter, Latin diacritics
//! ignored) for items no exact-script tier took. Ties go to the service's `sort_score`, then to
//! the service's order.
//!
//! Matching folds case per character with Unicode's *simple lowercase mapping* (a character
//! whose lower case is one character; close to, not exactly, simple case folding: `ς` stays
//! `ς`), never a Turkic rule: `I` matches `i`, `İ` only itself, `ı` only itself. The tolerant tier is where `ı` finds `id` and `musteri` finds `müşteri_id`, below
//! every exact-script match. Nothing here is shown to the user: labels are drawn as the service
//! sent them, byte-exact.

use std::ops::Range;

use smallvec::SmallVec;

use super::{MatchTier, PopupItem};

/// The most items the popup keeps from one answer (UI-EDIT-16 step 7, ALG-SQL-COMP-03).
pub const MAX_ITEMS: usize = 200;

/// One item that matched: its index in the answer, its tier and the byte ranges of its key the
/// prefix matched (empty in the tolerant tier, whose letters differ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matched {
    pub index: usize,
    pub tier: MatchTier,
    pub ranges: SmallVec<[Range<usize>; 2]>,
}

/// An item's key, folded once per answer.
#[derive(Debug, Clone)]
pub(crate) struct Prepared {
    /// `(byte offset in the key, folded char)` per character.
    chars: Vec<(usize, char)>,
    /// The key's length in bytes.
    len: usize,
    /// The indices (into `chars`) where a word starts: the first character, one after `_`,
    /// an upper-case letter after a lower-case one or a digit.
    starts: SmallVec<[usize; 4]>,
    /// The tolerant key, folded.
    tolerant: String,
}

/// The simple lowercase mapping of one character: its lower case when that is one character,
/// else the character itself (`İ` lowers to two characters, so it stays `İ`; `I` is `i`, `ı`
/// is `ı`).
#[expect(
    clippy::disallowed_methods,
    reason = "UI-EDIT-16 step 5: Unicode simple lowercase mapping of identifiers for matching only (never \
              displayed, never stored); a one-character result keeps İ and ı in their own class, so \
              no Turkic or locale rule applies (sql-tooling-04 §6)"
)]
fn fold_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// The letters that fold to each ASCII base letter in the tolerant key: the Turkish letters and
/// the Latin-1 / Latin Extended-A accents, both cases (the grid's Go to column table).
const FOLDS: &[(char, &str)] = &[
    ('a', "àáâãäåāăąÀÁÂÃÄÅĀĂĄ"),
    ('c', "çćĉċčÇĆĈĊČ"),
    ('d', "ďđĎĐ"),
    ('e', "èéêëēĕėęěÈÉÊËĒĔĖĘĚ"),
    ('g', "ĝğġģĜĞĠĢ"),
    ('h', "ĥħĤĦ"),
    ('i', "ıìíîïĩīĭįİÌÍÎÏĨĪĬĮ"),
    ('j', "ĵĴ"),
    ('k', "ķĶ"),
    ('l', "ĺļľŀłĹĻĽĿŁ"),
    ('n', "ñńņňÑŃŅŇ"),
    ('o', "òóôõöøōŏőÒÓÔÕÖØŌŎŐ"),
    ('r', "ŕŗřŔŖŘ"),
    ('s', "śŝşšŚŜŞŠ"),
    ('t', "ţťŧŢŤŦ"),
    ('u', "ùúûüũūŭůűųÙÚÛÜŨŪŬŮŰŲ"),
    ('w', "ŵŴ"),
    ('y', "ýÿŷÝŸŶ"),
    ('z', "źżžŹŻŽ"),
];

/// The tolerant fold (the popup's lower tier, UI-EDIT-16 step 5): `ı İ I i` are one letter
/// (`i`), the Latin accents fold to their base letter (`ş` → `s`, `ü` → `u`), combining accents
/// (U+0300–U+036F) are dropped, and every other character folds as the exact tiers do. A
/// service may fill `PopupItem::tolerant_key` with it; the popup folds the key again (the fold
/// is idempotent), so a key folded by other rules still matches.
pub fn tolerant_fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if ('\u{300}'..='\u{36F}').contains(&c) {
            continue;
        }
        match FOLDS.iter().find(|(_, set)| set.contains(c)) {
            Some((base, _)) => out.push(*base),
            None => out.push(fold_char(c)),
        }
    }
    out
}

impl Prepared {
    pub(crate) fn new(item: &PopupItem) -> Prepared {
        let key = item.filter_key.as_ref();
        let mut chars = Vec::with_capacity(key.len());
        let mut starts = SmallVec::new();
        let mut prev: Option<char> = None;
        for (i, c) in key.char_indices() {
            let at = chars.len();
            let start = match prev {
                None => true,
                Some('_') => c != '_',
                // m-8: a capital after a lower-case letter or a digit (`col1Name`).
                Some(p) => (p.is_lowercase() || p.is_numeric()) && c.is_uppercase(),
            };
            if start {
                starts.push(at);
            }
            chars.push((i, fold_char(c)));
            prev = Some(c);
        }
        let tolerant_src = if item.tolerant_key.is_empty() {
            key
        } else {
            item.tolerant_key.as_ref()
        };
        Prepared {
            chars,
            len: key.len(),
            starts,
            tolerant: tolerant_fold(tolerant_src),
        }
    }

    fn byte(&self, ci: usize) -> usize {
        self.chars.get(ci).map_or(self.len, |(b, _)| *b)
    }

    fn span(&self, from: usize, to: usize) -> Range<usize> {
        self.byte(from)..self.byte(to)
    }

    /// The best exact-script tier of `q` (folded) in this key, with its ranges.
    fn exact(&self, q: &[char]) -> Option<(MatchTier, SmallVec<[Range<usize>; 2]>)> {
        let k: Vec<char> = self.chars.iter().map(|(_, c)| *c).collect();
        let one = |r: Range<usize>| {
            let mut v = SmallVec::new();
            if !r.is_empty() {
                v.push(r);
            }
            v
        };
        if q.is_empty() {
            return Some((MatchTier::Prefix, SmallVec::new()));
        }
        if k == q {
            return Some((MatchTier::Exact, one(0..self.len)));
        }
        if k.starts_with(q) {
            return Some((MatchTier::Prefix, one(self.span(0, q.len()))));
        }
        if let Some(ranges) = self.word_prefix(&k, q) {
            return Some((MatchTier::WordPrefix, ranges));
        }
        if let Some(at) = k.windows(q.len()).position(|w| w == q) {
            return Some((MatchTier::Substring, one(self.span(at, at + q.len()))));
        }
        self.fuzzy(&k, q).map(|r| (MatchTier::Fuzzy, r))
    }

    /// `q` as pieces, each a non-empty prefix of a word of the key, words in order (initials:
    /// `us` in `user_settings`, `uSet` in `userSettings`).
    fn word_prefix(&self, k: &[char], q: &[char]) -> Option<SmallVec<[Range<usize>; 2]>> {
        /// The search, with the states known to fail memoized (m-5): `(characters of q left,
        /// first word)` fails or not whatever path led there, so each is tried once and a key
        /// like `a_a_a_…` against `aaa…b` stays O(|q| × words × word length).
        fn go(
            p: &Prepared,
            k: &[char],
            q: &[char],
            word: usize,
            out: &mut SmallVec<[Range<usize>; 2]>,
            failed: &mut [bool],
        ) -> bool {
            if q.is_empty() {
                return true;
            }
            let state = q.len() * (p.starts.len() + 1) + word;
            if failed[state] {
                return false;
            }
            for w in word..p.starts.len() {
                let s = p.starts[w];
                let end = p.starts.get(w + 1).copied().unwrap_or(k.len());
                // The longest piece first, so `user_settings` takes `use` + `s`.
                let most = (end - s).min(q.len());
                for n in (1..=most).rev() {
                    if k[s..s + n] == q[..n] {
                        out.push(p.span(s, s + n));
                        if go(p, k, &q[n..], w + 1, out, failed) {
                            return true;
                        }
                        out.pop();
                    }
                }
            }
            failed[state] = true;
            false
        }
        let mut out = SmallVec::new();
        let mut failed = vec![false; (q.len() + 1) * (self.starts.len() + 1)];
        // Only a match over more than one word is a word-prefix match (one word is Prefix).
        (go(self, k, q, 0, &mut out, &mut failed) && out.len() > 1).then_some(out)
    }

    /// `q` as a subsequence of the key (adjacent matched characters joined into one range).
    fn fuzzy(&self, k: &[char], q: &[char]) -> Option<SmallVec<[Range<usize>; 2]>> {
        let mut out: SmallVec<[Range<usize>; 2]> = SmallVec::new();
        let mut qi = 0;
        for (ki, c) in k.iter().enumerate() {
            if qi < q.len() && *c == q[qi] {
                let r = self.span(ki, ki + 1);
                match out.last_mut() {
                    Some(last) if last.end == r.start => last.end = r.end,
                    _ => out.push(r),
                }
                qi += 1;
            }
        }
        (qi == q.len()).then_some(out)
    }

    /// Whether the tolerant key holds the folded prefix (a prefix of it, or inside it).
    fn tolerant(&self, tq: &str) -> bool {
        !tq.is_empty() && self.tolerant.contains(tq)
    }
}

/// The prefix to match: `typed` without an opening quote the key does not start with.
fn query(typed: &str, key_quoted: bool) -> &str {
    match typed.chars().next() {
        Some(q @ ('"' | '`' | '[')) if !key_quoted => &typed[q.len_utf8()..],
        _ => typed,
    }
}

/// The items `typed` matches, best first: by tier, then `sort_score` (higher first), then the
/// service's order.
pub(crate) fn filter(items: &[PopupItem], prepared: &[Prepared], typed: &str) -> Vec<Matched> {
    let mut out = Vec::new();
    for (index, (item, p)) in items.iter().zip(prepared).enumerate() {
        let quoted = item
            .filter_key
            .chars()
            .next()
            .is_some_and(|c| matches!(c, '"' | '`' | '['));
        let q = query(typed, quoted);
        let folded: Vec<char> = q.chars().map(fold_char).collect();
        if let Some((tier, ranges)) = p.exact(&folded) {
            out.push(Matched {
                index,
                tier,
                ranges,
            });
        } else if p.tolerant(&tolerant_fold(q)) {
            out.push(Matched {
                index,
                tier: MatchTier::Tolerant,
                ranges: SmallVec::new(),
            });
        }
    }
    out.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then(items[b.index].sort_score.cmp(&items[a.index].sort_score))
            .then(a.index.cmp(&b.index))
    });
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::completion::{ItemEdit, ItemKind};

    fn it(label: &str) -> PopupItem {
        PopupItem {
            label: label.to_string().into(),
            kind: ItemKind::Field,
            detail: None,
            insert: ItemEdit {
                text: label.to_string().into(),
                caret: None,
                additional: Arc::from([]),
            },
            sort_score: 0,
            preselect: false,
            filter_key: label.to_string().into(),
            tolerant_key: "".into(),
        }
    }

    fn run(labels: &[&str], typed: &str) -> Vec<(String, MatchTier)> {
        let items: Vec<PopupItem> = labels.iter().map(|l| it(l)).collect();
        let prepared: Vec<Prepared> = items.iter().map(Prepared::new).collect();
        filter(&items, &prepared, typed)
            .into_iter()
            .map(|m| (labels[m.index].to_string(), m.tier))
            .collect()
    }

    #[test]
    fn tiers_rank_exact_prefix_word_substring_fuzzy_then_tolerant() {
        let got = run(
            &[
                "xuser",
                "user_settings",
                "user",
                "users",
                "u_s_er",
                "mustafa_user",
                "ışık",
            ],
            "user",
        );
        assert_eq!(
            got,
            [
                ("user".into(), MatchTier::Exact),
                ("user_settings".into(), MatchTier::Prefix),
                ("users".into(), MatchTier::Prefix),
                ("u_s_er".into(), MatchTier::WordPrefix),
                ("xuser".into(), MatchTier::Substring),
                ("mustafa_user".into(), MatchTier::Substring),
            ]
        );
        assert_eq!(
            run(&["max_id"], "xi"),
            [("max_id".into(), MatchTier::Fuzzy)]
        );
        assert_eq!(
            run(&["user_settings"], "us"),
            [("user_settings".into(), MatchTier::Prefix)]
        );
        assert_eq!(
            run(&["order_settings"], "os"),
            [("order_settings".into(), MatchTier::WordPrefix)]
        );
        assert_eq!(
            run(&["userSettings"], "uset"),
            [("userSettings".into(), MatchTier::WordPrefix)]
        );
    }

    /// m-5: a key of many one-letter words against a prefix that almost matches them all is
    /// decided at once (failed states are memoized; without it this search is exponential).
    #[test]
    fn word_prefix_search_is_bounded_on_a_a_a_keys() {
        let key = vec!["a"; 60].join("_");
        let typed = format!("{}b", "a".repeat(40));
        let started = std::time::Instant::now();
        assert_eq!(run(&[key.as_str()], &typed), []);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        // The same key still matches its initials.
        assert_eq!(run(&[key.as_str()], "aaa")[0].1, MatchTier::WordPrefix);
    }

    /// m-8: a capital after a digit starts a word (`col1Name`).
    #[test]
    fn a_capital_after_a_digit_starts_a_word() {
        assert_eq!(
            run(&["col1Name"], "cona"),
            [("col1Name".into(), MatchTier::WordPrefix)]
        );
    }

    #[test]
    fn exact_tiers_fold_simple_case_never_turkic() {
        // ASCII case folds.
        assert_eq!(run(&["id"], "ID"), [("id".into(), MatchTier::Exact)]);
        // `ı` is not `i` in the exact tiers; it is in the tolerant one.
        assert_eq!(run(&["id"], "ıd"), [("id".into(), MatchTier::Tolerant)]);
        // `İ` folds to itself, never to `i`.
        assert_eq!(run(&["İşlem", "islem"], "İş")[0].1, MatchTier::Prefix);
        assert_eq!(run(&["İşlem", "islem"], "İş")[1].1, MatchTier::Tolerant);
        assert_eq!(fold_char('İ'), 'İ');
        assert_eq!(fold_char('I'), 'i');
        assert_eq!(fold_char('Ş'), 'ş');
    }

    #[test]
    fn the_tolerant_tier_never_outranks_an_exact_script_match() {
        let got = run(&["müşteri_id", "musteri_log", "zmusteri"], "musteri");
        assert_eq!(
            got,
            [
                ("musteri_log".into(), MatchTier::Prefix),
                ("zmusteri".into(), MatchTier::Substring),
                ("müşteri_id".into(), MatchTier::Tolerant),
            ]
        );
    }

    #[test]
    fn an_opening_quote_matches_unquoted_keys() {
        assert_eq!(
            run(&["UserArchive"], "\"Us"),
            [("UserArchive".into(), MatchTier::Prefix)]
        );
        assert_eq!(
            run(&["\"user\""], "\"us"),
            [("\"user\"".into(), MatchTier::Prefix)]
        );
    }

    #[test]
    fn ties_follow_the_service_score() {
        let mut items: Vec<PopupItem> = ["users", "usage"].iter().map(|l| it(l)).collect();
        items[1].sort_score = 5;
        let prepared: Vec<Prepared> = items.iter().map(Prepared::new).collect();
        let got: Vec<usize> = filter(&items, &prepared, "us")
            .into_iter()
            .map(|m| m.index)
            .collect();
        assert_eq!(got, [1, 0]);
    }

    #[test]
    fn ranges_are_bytes_of_the_key() {
        let items = vec![it("müşteri")];
        let prepared: Vec<Prepared> = items.iter().map(Prepared::new).collect();
        let m = filter(&items, &prepared, "MÜŞ");
        assert_eq!(m[0].tier, MatchTier::Prefix);
        assert_eq!(m[0].ranges.len(), 1);
        assert_eq!(m[0].ranges[0], 0.."müş".len());
    }
}
