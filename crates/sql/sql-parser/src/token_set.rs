//! Token and keyword sets (alg/11 PARSE-02 data structures): `TokenSet` over token kinds (they
//! fit 256 bits, `SyntaxKind::LAST_TOKEN`), `KwSet` over keyword ids. Both are built in `const`
//! context, so grammar recovery sets are statics with no runtime cost.

use sql_dialect::KeywordId;
use sql_syntax::SyntaxKind;

/// A set of token kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TokenSet([u64; 4]);

impl TokenSet {
    /// The empty set.
    pub const EMPTY: TokenSet = TokenSet([0; 4]);

    /// The set of `kinds`. A node kind or a kind past 255 is a compile-time error in `const`
    /// context (and a panic otherwise): only token kinds are tested by the parser.
    pub const fn new(kinds: &[SyntaxKind]) -> TokenSet {
        let mut bits = [0u64; 4];
        let mut i = 0;
        while i < kinds.len() {
            let k = kinds[i] as u16;
            assert!(
                k <= SyntaxKind::LAST_TOKEN as u16 && k < 256,
                "TokenSet holds token kinds only"
            );
            bits[(k / 64) as usize] |= 1 << (k % 64);
            i += 1;
        }
        TokenSet(bits)
    }

    /// The union of two sets.
    pub const fn union(self, other: TokenSet) -> TokenSet {
        TokenSet([
            self.0[0] | other.0[0],
            self.0[1] | other.0[1],
            self.0[2] | other.0[2],
            self.0[3] | other.0[3],
        ])
    }

    /// Whether `kind` is in the set (a node kind never is).
    pub const fn contains(&self, kind: SyntaxKind) -> bool {
        let k = kind as u16;
        k < 256 && self.0[(k / 64) as usize] & (1 << (k % 64)) != 0
    }

    /// The kinds in the set, in kind order.
    pub fn iter(&self) -> impl Iterator<Item = SyntaxKind> + '_ {
        (0u16..256)
            .filter(|k| self.0[usize::from(k / 64)] & (1 << (k % 64)) != 0)
            .filter_map(SyntaxKind::from_raw)
    }
}

/// How many keyword ids a [`KwSet`] can hold. The shared id space has about 1,040 words today
/// (`sql_dialect`'s generated `keywords_ids.rs`); `KwSet::new` refuses an id past this at compile
/// time, and a test pins that every keyword fits.
pub const KW_SET_CAPACITY: usize = 2048;

const KW_WORDS: usize = KW_SET_CAPACITY / 64;

/// A set of keywords.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KwSet([u64; KW_WORDS]);

impl Default for KwSet {
    fn default() -> Self {
        KwSet::EMPTY
    }
}

impl KwSet {
    /// The empty set.
    pub const EMPTY: KwSet = KwSet([0; KW_WORDS]);

    /// The set of `kws`.
    pub const fn new(kws: &[KeywordId]) -> KwSet {
        let mut bits = [0u64; KW_WORDS];
        let mut i = 0;
        while i < kws.len() {
            let k = kws[i].0 as usize;
            assert!(k < KW_SET_CAPACITY, "keyword id past KwSet's capacity");
            bits[k / 64] |= 1 << (k % 64);
            i += 1;
        }
        KwSet(bits)
    }

    /// The union of two sets.
    pub const fn union(self, other: KwSet) -> KwSet {
        let mut bits = self.0;
        let mut i = 0;
        while i < KW_WORDS {
            bits[i] |= other.0[i];
            i += 1;
        }
        KwSet(bits)
    }

    /// Whether `kw` is in the set.
    pub const fn contains(&self, kw: KeywordId) -> bool {
        let k = kw.0 as usize;
        k < KW_SET_CAPACITY && self.0[k / 64] & (1 << (k % 64)) != 0
    }

    /// The keywords in the set, in id order.
    pub fn iter(&self) -> impl Iterator<Item = KeywordId> + '_ {
        (0..KW_SET_CAPACITY)
            .filter(|k| self.0[k / 64] & (1 << (k % 64)) != 0)
            .map(|k| KeywordId(k as u16))
    }
}

#[cfg(test)]
mod tests {
    use sql_dialect::{keyword_text, kw};

    use super::*;

    #[test]
    fn token_sets_hold_exactly_their_kinds() {
        const S: TokenSet = TokenSet::new(&[SyntaxKind::COMMA, SyntaxKind::IDENT]);
        assert!(S.contains(SyntaxKind::COMMA));
        assert!(S.contains(SyntaxKind::IDENT));
        assert!(!S.contains(SyntaxKind::SEMICOLON));
        assert!(!S.contains(SyntaxKind::SOURCE_FILE));
        assert_eq!(
            S.iter().collect::<Vec<_>>(),
            [SyntaxKind::COMMA, SyntaxKind::IDENT]
        );
        let u = S.union(TokenSet::new(&[SyntaxKind::SEMICOLON]));
        assert!(u.contains(SyntaxKind::SEMICOLON) && u.contains(SyntaxKind::COMMA));
        assert!(SyntaxKind::LAST_TOKEN as u16 <= 255);
    }

    #[test]
    #[should_panic(expected = "token kinds only")]
    fn a_node_kind_is_refused() {
        let _ = TokenSet::new(&[SyntaxKind::SELECT_STMT]);
    }

    #[test]
    fn every_keyword_fits_a_kw_set() {
        // The id space ends where `keyword_text` stops answering.
        let ids = (0..=u16::MAX).take_while(|&i| !keyword_text(KeywordId(i)).is_empty());
        let last = ids.last().unwrap();
        assert!(usize::from(last) < KW_SET_CAPACITY, "{last}");
        assert!(keyword_text(KeywordId(KW_SET_CAPACITY as u16 - 1)).is_empty());
        const S: KwSet = KwSet::new(&[kw::FROM, kw::WHERE]);
        assert!(S.contains(kw::FROM) && S.contains(kw::WHERE) && !S.contains(kw::SELECT));
        assert_eq!(S.iter().collect::<Vec<_>>(), [kw::FROM, kw::WHERE]);
        assert!(!S.contains(KeywordId(u16::MAX)));
        assert!(S.union(KwSet::new(&[kw::SELECT])).contains(kw::SELECT));
    }
}
