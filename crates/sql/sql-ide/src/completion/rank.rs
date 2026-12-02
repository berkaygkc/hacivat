//! Ranking (Task 34; alg/12 SQL-COMPL-05).
//!
//! 1. **Hard filters** are the providers' (a position offers only its roles' kinds, a written
//!    qualifier only the members it names); here an item that does not match the typed prefix
//!    is dropped.
//! 2. **Match tiers** on folded labels ([`fold_label`]: ASCII lowercase, and Unicode's simple
//!    lowercase for other letters, so `İ` → `i` and `ı` stays `ı`; never a locale rule):
//!    [`MatchTier::Exact`] > `Prefix` > `WordPrefix` (the typed text spelled by the starts of the
//!    label's words, the first word first: `ui` → `user_id`, `oi` → `order_items`) >
//!    `Substring` > `Fuzzy` (a subsequence) > `Folded` (the Turkish-tolerant, accent-insensitive
//!    key of ALG-I18N-06, [`tolerant_key`]: `mus` ~ `müşteri`, `ıd` ~ `id`). An empty prefix
//!    matches everything in the Prefix tier. Keywords match in the Exact and Prefix tiers only
//!    (a keyword is never offered for a fragment inside it).
//! 3. **Scores** (integers, additive): the tier base (Exact 1000, Prefix 800, WordPrefix 600,
//!    Substring 400, Fuzzy 200 + fuzzy / 4, Folded 150), the providers' step 3 terms
//!    ([`super::Candidate::bonus`]: role fit, scope, schema, CTE, NOT NULL in WHERE, not yet
//!    mentioned, the JOIN tiers and distance of [`super::joins`], `*` in `count(`), and the
//!    usage term `min(30, 10·log2(1 + n))` of the item's decayed use count ([`UsageStats`]).
//! 4. **Sort** by `(score desc, label length in bytes, folded label, label (bytes), kind order,
//!    insertion text, deferred relation (schema, name))`: candidates equal under every key are
//!    the same item, so equal inputs give equal lists, also through the unstable selection
//!    of the kept items (no locale collation).
//! 5. **Presentation:** the first item is preselected only at a tier ≥ Prefix with a lead ≥ 50
//!    over the second (or alone); at most `max` items, the rest make the list incomplete.
//!
//! **Large candidate sets** (more than [`LARGE`]): a typed prefix is matched in the prefix-like
//! tiers only (Exact, Prefix, WordPrefix, the Folded prefix), after a first-character check
//! that needs no allocation; Substring and Fuzzy are left out there. Only the kept items are
//! sorted (a selection of the best `max` first). The loops read the request's snapshot every
//! [`CHECK_EVERY`] candidates (a cancellation point).

use std::collections::BTreeMap;
use std::sync::Arc;

use sql_sema::Cancelled;

use super::insert::Deferred;
use super::{Candidate, CompletionItem, ItemKind, MatchTier};

/// Above this many candidates the prefix prefilter of the module docs applies.
pub const LARGE: usize = 10_000;

/// Candidates matched between two cancellation checks.
const CHECK_EVERY: usize = 1024;

/// The longest typed prefix the word matcher reads (longer prefixes skip WordPrefix).
const MAX_WORD_PREFIX: usize = 64;

/// The most words of a label the word matcher reads.
const MAX_WORDS: usize = 32;

// --- usage -----------------------------------------------------------------------------------

/// How often items were accepted (R-M5-15): per (kind, label), a use count decayed with a
/// 14-day half-life, kept in millionths so the settings stay comparable and hashable. The app
/// fills it from its history store (`UsageSink::top`'s decayed scores); a fresh profile has
/// none (the corpus' A1: no usage score).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct UsageStats {
    /// Per kind (its sort order), per name: no key is built to look one up (## m5-t34-fr1).
    counts: BTreeMap<u8, BTreeMap<Arc<str>, u64>>,
}

/// The half-life of a use (R-M5-15).
pub const HALF_LIFE_DAYS: f64 = 14.0;

impl UsageStats {
    /// Adds one use of `name` as `kind`, `age_days` ago.
    pub fn record(&mut self, kind: ItemKind, name: &str, age_days: f64) {
        self.add_decayed(kind, name, 0.5f64.powf(age_days.max(0.0) / HALF_LIFE_DAYS));
    }

    /// Adds an already decayed use count (the store's score).
    pub fn add_decayed(&mut self, kind: ItemKind, name: &str, count: f64) {
        if !count.is_finite() || count <= 0.0 {
            return;
        }
        let micro = (count * 1e6).round().min(u64::MAX as f64 / 2.0) as u64;
        let names = self.counts.entry(super::kind_order(kind)).or_default();
        let e = match names.get_mut(name) {
            Some(e) => e,
            None => names.entry(Arc::from(name)).or_insert(0),
        };
        *e = e.saturating_add(micro);
    }

    /// The step 3 usage term of `name` as `kind`: `min(30, 10·log2(1 + n))`, rounded down.
    pub fn bonus(&self, kind: ItemKind, name: &str) -> i32 {
        let Some(names) = self.counts.get(&super::kind_order(kind)) else {
            return 0;
        };
        match names.get(name) {
            Some(&micro) => {
                let n = micro as f64 / 1e6;
                ((10.0 * (1.0 + n).log2()).floor() as i32).clamp(0, 30)
            }
            None => 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
}

// --- folding ---------------------------------------------------------------------------------

/// The label a match and the sort read: ASCII lowercase, and Unicode's simple lowercase for
/// every other character (`İ` → `i`, its UnicodeData mapping; `ı` stays `ı`). Locale-free.
pub fn fold_label(s: &str) -> String {
    s.chars().map(simple_lower).collect()
}

/// The folded label shared with `label` when folding changes nothing (no allocation).
fn folded_arc(label: &Arc<str>) -> Arc<str> {
    if label
        .chars()
        .all(|c| c.is_ascii() && !c.is_ascii_uppercase())
    {
        label.clone()
    } else {
        Arc::from(fold_label(label))
    }
}

/// One character's simple lowercase (UnicodeData field 13): one character always
/// (## m5-t33b merge: the one implementation, `alias::simple_lowercase`).
fn simple_lower(c: char) -> char {
    super::alias::simple_lowercase(c)
}

/// The Turkish-tolerant, accent-insensitive key of the Folded tier (ALG-I18N-06, a fixed
/// table): the folded label with `ı` → `i`, `ş` → `s`, `ğ` → `g`, `ç` → `c`, `ö` → `o`,
/// `ü` → `u`, the common Latin accents dropped and combining marks removed.
pub fn tolerant_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().map(simple_lower) {
        let t = match c {
            'ı' => 'i',
            'ş' | 'ś' | 'š' => 's',
            'ğ' => 'g',
            'ç' | 'ć' | 'č' => 'c',
            'ö' | 'ó' | 'ò' | 'ô' | 'õ' | 'ø' => 'o',
            'ü' | 'ú' | 'ù' | 'û' => 'u',
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            '\u{300}'..='\u{36F}' => continue,
            c => c,
        };
        out.push(t);
    }
    out
}

/// The words of a label (alg/12 SQL-COMPL-05 step 2's "initials across `_`/camel"): split at
/// `_ - . $` and spaces, at a lower-to-upper case change and between letters and digits;
/// each word passed through `fold`.
fn words(label: &str, fold: impl Fn(&str) -> String) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for c in label.chars() {
        if matches!(c, '_' | '-' | '.' | '$' | ' ') {
            if !cur.is_empty() {
                out.push(fold(&std::mem::take(&mut cur)));
            }
            prev = None;
            continue;
        }
        let boundary = prev.is_some_and(|p| {
            (p.is_lowercase() && c.is_uppercase()) || (p.is_ascii_digit() != c.is_ascii_digit())
        });
        if boundary && !cur.is_empty() {
            out.push(fold(&std::mem::take(&mut cur)));
        }
        cur.push(c);
        prev = Some(c);
        if out.len() >= MAX_WORDS {
            break;
        }
    }
    if !cur.is_empty() && out.len() < MAX_WORDS {
        out.push(fold(&cur));
    }
    out
}

/// Whether `p` is spelled by non-empty prefixes of `words` in order, the first word first
/// (later words may be skipped). Memoised over (position in `p`, next word).
fn word_prefix(words: &[String], p: &[char]) -> bool {
    if p.is_empty() || words.is_empty() || p.len() > MAX_WORD_PREFIX {
        return false;
    }
    let w: Vec<Vec<char>> = words.iter().map(|s| s.chars().collect()).collect();
    let mut memo = vec![None::<bool>; (p.len() + 1) * (w.len() + 1)];
    fn go(
        w: &[Vec<char>],
        p: &[char],
        pi: usize,
        wi: usize,
        first: bool,
        memo: &mut [Option<bool>],
    ) -> bool {
        if pi == p.len() {
            return true;
        }
        let idx = pi * (w.len() + 1) + wi;
        if !first && let Some(v) = memo[idx] {
            return v;
        }
        let last = if first { wi + 1 } else { w.len() };
        let mut found = false;
        'words: for j in wi..last.min(w.len()) {
            let word = &w[j];
            let mut k = 0;
            while k < word.len() && pi + k < p.len() && word[k] == p[pi + k] {
                k += 1;
                if go(w, p, pi + k, j + 1, false, memo) {
                    found = true;
                    break 'words;
                }
            }
        }
        if !first {
            memo[idx] = Some(found);
        }
        found
    }
    go(&w, p, 0, 0, true, &mut memo)
}

/// A subsequence match: `Some(fuzzy)` in 0..=100 (100 for one contiguous run, 10 less per
/// extra run).
fn fuzzy(label: &str, p: &str) -> Option<i32> {
    let mut runs = 0;
    let mut adjacent = false;
    let mut want = p.chars().peekable();
    for c in label.chars() {
        match want.peek() {
            Some(&w) if w == c => {
                if !adjacent {
                    runs += 1;
                }
                adjacent = true;
                want.next();
            }
            Some(_) => adjacent = false,
            None => break,
        }
    }
    if want.peek().is_some() {
        return None;
    }
    Some((100 - 10 * (runs - 1)).max(0))
}

/// The tier of `label` for the typed `prefix` (alg/12 SQL-COMPL-05 step 2), or `None` when it
/// does not match. An empty prefix matches every label in the Prefix tier.
pub fn match_tier(label: &str, prefix: &str) -> Option<MatchTier> {
    matcher(label, &fold_label(prefix), false).map(|(t, _)| t)
}

/// The tier and the fuzzy score of `label` for the folded prefix `fp`; `prefix_like`: only the
/// Exact, Prefix, WordPrefix and Folded-prefix tiers.
fn matcher(label: &str, fp: &str, prefix_like: bool) -> Option<(MatchTier, i32)> {
    if fp.is_empty() {
        return Some((MatchTier::Prefix, 0));
    }
    if label.is_ascii() && fp.is_ascii() {
        return ascii_matcher(label.as_bytes(), fp.as_bytes(), prefix_like);
    }
    unicode_matcher(label, fp, prefix_like)
}

/// [`matcher`] for any text.
fn unicode_matcher(label: &str, fp: &str, prefix_like: bool) -> Option<(MatchTier, i32)> {
    let fl = fold_label(label);
    if fl == fp {
        return Some((MatchTier::Exact, 0));
    }
    if fl.starts_with(fp) {
        return Some((MatchTier::Prefix, 0));
    }
    let pc: Vec<char> = fp.chars().collect();
    if word_prefix(&words(label, fold_label), &pc) {
        return Some((MatchTier::WordPrefix, 0));
    }
    if !prefix_like {
        if fl.contains(fp) {
            return Some((MatchTier::Substring, 0));
        }
        if let Some(f) = fuzzy(&fl, fp) {
            return Some((MatchTier::Fuzzy, f));
        }
    }
    let tl = tolerant_key(label);
    let tp = tolerant_key(fp);
    let tpc: Vec<char> = tp.chars().collect();
    let folded = tl.starts_with(&tp)
        || word_prefix(&words(label, tolerant_key), &tpc)
        || (!prefix_like && tl.contains(&tp));
    folded.then_some((MatchTier::Folded, 0))
}

/// [`matcher`] for an ASCII label and an ASCII folded prefix `p`, without allocating
/// (## m5-t34-fr1 I8). The Folded tier adds nothing there: the tolerant key of ASCII text is
/// its lowercase, so it matches only where an earlier tier did.
fn ascii_matcher(l: &[u8], p: &[u8], prefix_like: bool) -> Option<(MatchTier, i32)> {
    if l.len() == p.len() && l.eq_ignore_ascii_case(p) {
        return Some((MatchTier::Exact, 0));
    }
    if l.len() > p.len() && l[..p.len()].eq_ignore_ascii_case(p) {
        return Some((MatchTier::Prefix, 0));
    }
    if ascii_word_prefix(l, p) {
        return Some((MatchTier::WordPrefix, 0));
    }
    if prefix_like {
        return None;
    }
    if l.len() > p.len() && l.windows(p.len()).any(|w| w.eq_ignore_ascii_case(p)) {
        return Some((MatchTier::Substring, 0));
    }
    // A subsequence (as `fuzzy`).
    let (mut runs, mut adjacent, mut pi) = (0, false, 0);
    for &b in l {
        if pi == p.len() {
            break;
        }
        if b.to_ascii_lowercase() == p[pi] {
            if !adjacent {
                runs += 1;
            }
            adjacent = true;
            pi += 1;
        } else {
            adjacent = false;
        }
    }
    (pi == p.len()).then(|| (MatchTier::Fuzzy, (100 - 10 * (runs - 1)).max(0)))
}

/// [`word_prefix`] over an ASCII label's words (the same boundaries as [`words`]), with its
/// memo in two bitsets on the stack.
fn ascii_word_prefix(l: &[u8], p: &[u8]) -> bool {
    const W: usize = MAX_WORDS;
    let mut words = [(0usize, 0usize); W];
    let mut n = 0;
    let mut start: Option<usize> = None;
    let mut prev: Option<u8> = None;
    for (i, &c) in l.iter().enumerate() {
        if matches!(c, b'_' | b'-' | b'.' | b'$' | b' ') {
            if let Some(s) = start.take() {
                if n == W {
                    break;
                }
                words[n] = (s, i);
                n += 1;
            }
            prev = None;
            continue;
        }
        let boundary = prev.is_some_and(|q| {
            (q.is_ascii_lowercase() && c.is_ascii_uppercase())
                || (q.is_ascii_digit() != c.is_ascii_digit())
        });
        if boundary && let Some(s) = start.take() {
            if n == W {
                break;
            }
            words[n] = (s, i);
            n += 1;
        }
        start.get_or_insert(i);
        prev = Some(c);
    }
    if let Some(s) = start
        && n < W
    {
        words[n] = (s, l.len());
        n += 1;
    }
    let words = &words[..n];
    // The first word must start the prefix (a cheap rejection of most labels).
    match words.first() {
        Some(&(s, _)) if !p.is_empty() && p.len() <= MAX_WORD_PREFIX => {
            if l[s].to_ascii_lowercase() != p[0] {
                return false;
            }
        }
        _ => return false,
    }
    let mut seen = [0u64; 34];
    let mut ok = [0u64; 34];
    #[allow(clippy::too_many_arguments)]
    fn go(
        l: &[u8],
        w: &[(usize, usize)],
        p: &[u8],
        pi: usize,
        wi: usize,
        first: bool,
        seen: &mut [u64; 34],
        ok: &mut [u64; 34],
    ) -> bool {
        if pi == p.len() {
            return true;
        }
        let bit = pi * (MAX_WORDS + 1) + wi;
        let (slot, mask) = (bit / 64, 1u64 << (bit % 64));
        if !first && seen[slot] & mask != 0 {
            return ok[slot] & mask != 0;
        }
        let last = if first { wi + 1 } else { w.len() };
        let mut found = false;
        'words: for (j, &(s, e)) in w.iter().enumerate().take(last.min(w.len())).skip(wi) {
            let mut k = 0;
            while s + k < e && pi + k < p.len() && l[s + k].to_ascii_lowercase() == p[pi + k] {
                k += 1;
                if go(l, w, p, pi + k, j + 1, false, seen, ok) {
                    found = true;
                    break 'words;
                }
            }
        }
        if !first {
            seen[slot] |= mask;
            if found {
                ok[slot] |= mask;
            }
        }
        found
    }
    go(l, words, p, 0, 0, true, &mut seen, &mut ok)
}

fn tier_base(t: MatchTier, fuzzy: i32) -> i32 {
    match t {
        MatchTier::Exact => 1000,
        MatchTier::Prefix => 800,
        MatchTier::WordPrefix => 600,
        MatchTier::Substring => 400,
        MatchTier::Fuzzy => 200 + fuzzy / 4,
        MatchTier::Folded => 150,
    }
}

/// Whether the first character of `label` can start a prefix-like match of `first` (the
/// folded prefix's first character): the large-set prefilter, without allocating.
fn may_start(label: &str, first: char) -> bool {
    let fits = |c: char| {
        let l = simple_lower(c);
        l == first || !l.is_ascii() || !first.is_ascii()
    };
    // The label's first character (a typed `_` finds `_prisma_migrations` by Prefix), or the
    // first one after the word separators (`_tmp` is WordPrefix for `t`; ## m5-t34-fr2).
    label.chars().next().is_some_and(fits)
        || label
            .chars()
            .find(|c| !matches!(c, '_' | '-' | '.' | '$' | ' '))
            .is_some_and(fits)
}

struct Ranked {
    score: i32,
    tier: MatchTier,
    key: Arc<str>,
    c: Candidate,
}

fn order(a: &Ranked, b: &Ranked) -> std::cmp::Ordering {
    b.score
        .cmp(&a.score)
        .then(a.c.label.len().cmp(&b.c.label.len()))
        .then_with(|| a.key.cmp(&b.key))
        .then_with(|| a.c.label.cmp(&b.c.label))
        .then(super::kind_order(a.c.kind).cmp(&super::kind_order(b.c.kind)))
        .then_with(|| a.c.insert.text.cmp(&b.c.insert.text))
        // A deferred insertion is not rendered yet: its relation tells two same-named
        // relations of different schemas apart, its column position two same-named columns.
        .then_with(|| defer_key(a).cmp(&defer_key(b)))
}

/// The deferred insertion's identity (## m5-t33b: `insert::Deferred`).
type DeferKey<'a> = (Option<(&'a str, &'a str)>, Option<(usize, usize, usize)>);

fn defer_key(r: &Ranked) -> DeferKey<'_> {
    match &r.c.defer {
        Some(Deferred::Relation(rel)) => (Some((&*rel.schema, &*rel.name)), None),
        Some(Deferred::Column {
            level,
            item,
            column,
            ..
        }) => (None, Some((*level, *item, *column))),
        None => (None, None),
    }
}

/// Ranks `cands` for the typed `prefix` (module docs): at most `max` items, and whether any
/// were cut. `render` gives each kept item its insertion (a deferred one is rendered only
/// here); `false` drops the item (## m5-t33b: no text names it at the caret, SQL-COMPL-04
/// step 4) and the next one takes its slot. The preselection is decided on the items kept, and
/// never falls on one whose detail is `-unverified`. `check` is the cancellation point.
pub(crate) fn rank(
    prefix: &str,
    cands: Vec<Candidate>,
    max: usize,
    usage: &UsageStats,
    mut check: impl FnMut() -> Result<(), Cancelled>,
    mut render: impl FnMut(&mut Candidate) -> bool,
) -> Result<(Vec<CompletionItem>, bool), Cancelled> {
    let fp = fold_label(prefix);
    let large = cands.len() > LARGE && !fp.is_empty();
    let first = fp.chars().next();
    let mut ranked: Vec<Ranked> = Vec::with_capacity(if large { 256 } else { cands.len() });
    for (i, c) in cands.into_iter().enumerate() {
        if i > 0 && i % CHECK_EVERY == 0 {
            check()?;
        }
        if large && first.is_some_and(|f| !may_start(&c.label, f)) {
            continue;
        }
        let Some((tier, fz)) = matcher(&c.label, &fp, large) else {
            continue;
        };
        if c.kind == ItemKind::Keyword && tier > MatchTier::Prefix {
            continue;
        }
        let score = tier_base(tier, fz) + c.bonus + usage.bonus(c.kind, &c.label);
        ranked.push(Ranked {
            score,
            tier,
            key: folded_arc(&c.label),
            c,
        });
    }
    let mut items: Vec<CompletionItem> = Vec::with_capacity(max.min(ranked.len()));
    let mut cut = false;
    // The best `max` first, sorted; a dropped item's slot is refilled from the next best batch.
    let mut rest = ranked;
    'fill: while !rest.is_empty() {
        let n = max.saturating_sub(items.len()).max(1).min(rest.len());
        // The best `n` go to the end (worst first), so only they are split off: the rest is
        // never copied.
        let mut batch = if n < rest.len() {
            let k = rest.len() - n;
            rest.select_nth_unstable_by(k, |a, b| order(b, a));
            rest.split_off(k)
        } else {
            std::mem::take(&mut rest)
        };
        batch.sort_by(order);
        for mut r in batch {
            if items.len() == max {
                cut = true;
                break 'fill;
            }
            if !render(&mut r.c) {
                continue;
            }
            items.push(CompletionItem {
                insert: r.c.insert,
                sort_score: r.score,
                label: r.c.label,
                kind: r.c.kind,
                detail: r.c.detail,
                tier: r.tier,
                preselect: false,
                filter_key: r.key,
            });
        }
    }
    let unverified = |i: &CompletionItem| {
        i.detail
            .as_ref()
            .is_some_and(|m| m.code.ends_with("-unverified"))
    };
    let preselect = match items.as_slice() {
        [only] => only.tier <= MatchTier::Prefix && !unverified(only),
        [a, b, ..] => {
            a.tier <= MatchTier::Prefix && a.sort_score - b.sort_score >= 50 && !unverified(a)
        }
        [] => false,
    };
    if let Some(first) = items.first_mut() {
        first.preselect = preselect;
    }
    Ok((items, cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_follow_step_two() {
        assert_eq!(match_tier("users", "us"), Some(MatchTier::Prefix));
        assert_eq!(match_tier("users", "USERS"), Some(MatchTier::Exact));
        assert_eq!(match_tier("user_id", "ui"), Some(MatchTier::WordPrefix));
        assert_eq!(match_tier("user_id", "uid"), Some(MatchTier::WordPrefix));
        assert_eq!(
            match_tier("order_line_items", "oi"),
            Some(MatchTier::WordPrefix)
        );
        assert_eq!(match_tier("pg_user", "us"), Some(MatchTier::Substring));
        assert_eq!(match_tier("customers", "cms"), Some(MatchTier::Fuzzy));
        assert_eq!(match_tier("customers", "xyz"), None);
        assert_eq!(match_tier("anything", ""), Some(MatchTier::Prefix));
        // The Turkish prefix tier (COMPL-32's carry, R-M5-58): `şeh` → şehir is a Prefix match;
        // a US keyboard's `seh` finds it Turkish-tolerantly.
        assert_eq!(match_tier("şehir", "şeh"), Some(MatchTier::Prefix));
        assert_eq!(match_tier("şehir", "seh"), Some(MatchTier::Folded));
        assert_eq!(match_tier("İşlem", "iş"), Some(MatchTier::Prefix));
        assert_eq!(match_tier("ıd", "id"), Some(MatchTier::Folded));
    }

    #[test]
    fn ascii_matcher_agrees_with_the_unicode_one() {
        let labels = [
            "user_id",
            "uid_legacy",
            "UserId",
            "order_items",
            "OrderLineItems",
            "pg_user",
            "_tmp_report",
            "t12345",
            "a1b2c3",
            "x",
            "ID",
            "customers",
            "select",
            "MixedCase",
            "a.b-c$d e",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "Order Details",
        ];
        let prefixes = [
            "u", "ui", "uid", "us", "oi", "oli", "tr", "t1", "t1x", "abc", "x", "id", "cms", "sel",
            "mc", "abcde", "aaaaaaaa", "od", "zz",
        ];
        for l in labels {
            for p in prefixes {
                let fp = fold_label(p);
                for prefix_like in [false, true] {
                    assert_eq!(
                        ascii_matcher(l.as_bytes(), fp.as_bytes(), prefix_like),
                        unicode_matcher(l, &fp, prefix_like),
                        "{l} / {p} / {prefix_like}"
                    );
                }
            }
        }
    }

    #[test]
    fn fuzzy_prefers_contiguous_runs() {
        assert_eq!(fuzzy("abc", "abc"), Some(100));
        assert_eq!(fuzzy("axbxc", "abc"), Some(80));
        assert_eq!(fuzzy("ab", "abc"), None);
    }

    #[test]
    fn usage_bonus_is_capped_and_decays() {
        let mut u = UsageStats::default();
        u.record(ItemKind::Table, "t", 0.0);
        assert_eq!(u.bonus(ItemKind::Table, "t"), 10);
        u.record(ItemKind::Table, "t", 0.0);
        u.record(ItemKind::Table, "t", 0.0);
        assert_eq!(u.bonus(ItemKind::Table, "t"), 20);
        let mut old = UsageStats::default();
        old.record(ItemKind::Table, "t", 14.0);
        assert_eq!(
            old.bonus(ItemKind::Table, "t"),
            5,
            "half a use: 10·log2(1.5)"
        );
        assert_eq!(old.bonus(ItemKind::View, "t"), 0);
    }
}
