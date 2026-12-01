//! Tokens and the lexed struct of arrays (Task 4).

use std::ops::Range;

use sql_dialect::{ClientFlavor, KwEntry};
use sql_text::{TextRange, TextSize};

use crate::state::LexState;

/// What a token is.
#[repr(u8)]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Whitespace,
    Newline,
    LineComment,
    BlockComment,
    HintComment,
    /// MySQL/MariaDB `/*! … */`, with its version gate (`exec_comment_gate`).
    ExecutableComment,
    Word,
    QuotedIdent,
    UnicodeQuotedIdent,
    String,
    DollarString,
    Number,
    BitString,
    HexString,
    /// psql `COPY … FROM STDIN` data up to `\.`.
    InlineData,
    PositionalParam,
    QuestionParam,
    NamedParam,
    UserVar,
    SystemVar,
    ClientVar,
    Op,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Semicolon,
    Dot,
    /// psql `\cmd`, mysql `DELIMITER`, sqlite3 `.cmd`.
    ClientCommand,
    Unknown,
}

// ## m5-t03-token-kinds (named exception): every kind, for the tables that mirror the lexer
// (`sql_syntax::SyntaxKind::from_token`, test `token_kinds_mirror_the_lexer`). The enum is
// `#[non_exhaustive]`, so other crates cannot list it themselves.
impl TokenKind {
    /// Every kind, in declaration order (`ALL[k as usize] == k`).
    pub const ALL: [TokenKind; 33] = [
        TokenKind::Whitespace,
        TokenKind::Newline,
        TokenKind::LineComment,
        TokenKind::BlockComment,
        TokenKind::HintComment,
        TokenKind::ExecutableComment,
        TokenKind::Word,
        TokenKind::QuotedIdent,
        TokenKind::UnicodeQuotedIdent,
        TokenKind::String,
        TokenKind::DollarString,
        TokenKind::Number,
        TokenKind::BitString,
        TokenKind::HexString,
        TokenKind::InlineData,
        TokenKind::PositionalParam,
        TokenKind::QuestionParam,
        TokenKind::NamedParam,
        TokenKind::UserVar,
        TokenKind::SystemVar,
        TokenKind::ClientVar,
        TokenKind::Op,
        TokenKind::LParen,
        TokenKind::RParen,
        TokenKind::LBracket,
        TokenKind::RBracket,
        TokenKind::LBrace,
        TokenKind::RBrace,
        TokenKind::Comma,
        TokenKind::Semicolon,
        TokenKind::Dot,
        TokenKind::ClientCommand,
        TokenKind::Unknown,
    ];

    /// Every kind, in declaration order.
    pub fn all() -> impl Iterator<Item = TokenKind> {
        Self::ALL.into_iter()
    }

    /// The kind's position in [`TokenKind::ALL`]; exhaustive, so a new kind fails to build
    /// here until it is placed (and `all_lists_every_kind_once` checks `ALL` agrees).
    const fn position(self) -> usize {
        match self {
            TokenKind::Whitespace => 0,
            TokenKind::Newline => 1,
            TokenKind::LineComment => 2,
            TokenKind::BlockComment => 3,
            TokenKind::HintComment => 4,
            TokenKind::ExecutableComment => 5,
            TokenKind::Word => 6,
            TokenKind::QuotedIdent => 7,
            TokenKind::UnicodeQuotedIdent => 8,
            TokenKind::String => 9,
            TokenKind::DollarString => 10,
            TokenKind::Number => 11,
            TokenKind::BitString => 12,
            TokenKind::HexString => 13,
            TokenKind::InlineData => 14,
            TokenKind::PositionalParam => 15,
            TokenKind::QuestionParam => 16,
            TokenKind::NamedParam => 17,
            TokenKind::UserVar => 18,
            TokenKind::SystemVar => 19,
            TokenKind::ClientVar => 20,
            TokenKind::Op => 21,
            TokenKind::LParen => 22,
            TokenKind::RParen => 23,
            TokenKind::LBracket => 24,
            TokenKind::RBracket => 25,
            TokenKind::LBrace => 26,
            TokenKind::RBrace => 27,
            TokenKind::Comma => 28,
            TokenKind::Semicolon => 29,
            TokenKind::Dot => 30,
            TokenKind::ClientCommand => 31,
            TokenKind::Unknown => 32,
        }
    }
}

// `ALL` agrees with the exhaustive `position` at compile time.
const _: () = {
    let mut i = 0;
    while i < TokenKind::ALL.len() {
        assert!(TokenKind::ALL[i].position() == i);
        i += 1;
    }
};

#[cfg(test)]
mod all_tests {
    use super::TokenKind;

    #[test]
    fn all_lists_every_kind_once() {
        for (i, k) in TokenKind::ALL.iter().enumerate() {
            assert_eq!(k.position(), i, "{k:?}");
            assert_eq!(*k as usize, i, "{k:?}");
        }
        assert_eq!(TokenKind::all().count(), TokenKind::ALL.len());
        // The largest position is the last index: no kind sits past the end of `ALL`.
        assert_eq!(TokenKind::Unknown.position(), TokenKind::ALL.len() - 1);
    }
}

bitflags::bitflags! {
    /// What a token carries besides its kind.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct TokenFlags: u8 {
        /// A string, comment, dollar string, quoted identifier or `COPY` data block that never
        /// closed: it runs to the end of the text.
        const UNTERMINATED = 1;
        /// A number or `$n` parameter directly followed by an identifier, which the server
        /// rejects ("trailing junk": PostgreSQL 15 and later, SQLite); the identifier is the
        /// next token.
        const JUNK = 2;
        /// `_` digit separators in a number (PostgreSQL 16, SQLite 3.46).
        const HAS_SEPARATORS = 4;
        /// A UTF-8 byte-order mark read as whitespace.
        const BOM = 8;
        /// A token the server rejects or reads in a way the lexer cannot pin down: an unknown
        /// character, an operator of 64 bytes or more, a `U&''` string without
        /// `standard_conforming_strings`, a malformed SQLite blob or variable, an executable
        /// comment or hint whose end depends on how the server reads it.
        const ERROR = 16;
    }
}

/// A lexing error over one token's range. Every token flagged `ERROR` or `JUNK` has one, and
/// so does every `UNTERMINATED` token except an SQLite block comment (the server accepts it)
/// and `COPY` data without its `\.` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LexError {
    pub range: TextRange,
    pub code: LexErrorCode,
}

/// Why a range did not lex cleanly.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LexErrorCode {
    UnterminatedString,
    UnterminatedComment,
    UnterminatedDollar,
    UnterminatedQuotedIdent,
    /// A PostgreSQL `U&''` string with `standard_conforming_strings` off.
    InvalidEscape,
    /// A NUL byte.
    Nul,
    /// A character that starts no token in this dialect (`Unknown`; NUL is `Nul`).
    UnknownCharacter,
    /// An identifier directly after a number or `$n` parameter (`JUNK`).
    TrailingJunk,
    /// A PostgreSQL operator of 64 bytes or more (`NAMEDATALEN`).
    OperatorTooLong,
    /// A malformed SQLite blob (`X'…'` with an odd or non-hex digit count) or variable (a
    /// `(…)` suffix that does not close before whitespace).
    InvalidLiteral,
    /// A MySQL/MariaDB executable comment or optimizer hint whose end depends on how the
    /// server reads its body: read as a skipped comment it ends at the token's `*/`, read as
    /// running code (quotes, identifiers and line comments honoured) it ends elsewhere or
    /// never. The token keeps the skipped reading's extent; a statement holding it has no
    /// exact boundary (Task 8: `Ambiguous`, so Run asks and never sends it).
    AmbiguousCommentEnd,
}

impl LexErrorCode {
    /// The code names a construct that ran to the end of the text.
    pub fn is_unterminated(self) -> bool {
        matches!(
            self,
            LexErrorCode::UnterminatedString
                | LexErrorCode::UnterminatedComment
                | LexErrorCode::UnterminatedDollar
                | LexErrorCode::UnterminatedQuotedIdent
        )
    }
}

/// A lexed text: token kinds, sorted start offsets, flags and keywords, one entry per token;
/// the tokens tile the text without gaps (lossless).
///
/// Two lexings are equal when their tokens, errors, states and client are: the checkpoints
/// are a lookup aid (any set of exact restart points serves), and an incremental relex keeps a
/// different but equally valid set than a fresh lex (`incremental`).
#[derive(Debug)]
pub struct Lexed {
    pub(crate) kinds: Vec<TokenKind>,
    pub(crate) starts: Vec<TextSize>,
    pub(crate) flags: Vec<TokenFlags>,
    pub(crate) keywords: Vec<Option<KwEntry>>,
    pub(crate) errors: Vec<LexError>,
    pub(crate) end_state: LexState,
    /// The text's length (the end of the last token).
    pub(crate) len: TextSize,
    // ## m3b-t05-incremental: what an incremental relex needs (SQL-LEX-03).
    /// The state lexing began in, at offset 0.
    pub(crate) start: LexState,
    /// The client whose backslash commands are `ClientCommand` tokens (`ClientFlavor::None`:
    /// none).
    pub(crate) client: ClientFlavor,
    /// Exact restart points (`checkpoint_before`): token starts at a line start, lexed in
    /// `Initial`, not at a byte-order mark; about every `CHECKPOINT_BYTES`.
    pub(crate) checkpoints: Vec<TextSize>,
}

// ## m3b-t05-incremental: `clone_from` reuses the target's arrays, so a document that copies a
// revision's lexing before relexing it (a snapshot still holds the old one) writes into warm
// memory instead of fresh pages.
impl Clone for Lexed {
    fn clone(&self) -> Lexed {
        Lexed {
            kinds: self.kinds.clone(),
            starts: self.starts.clone(),
            flags: self.flags.clone(),
            keywords: self.keywords.clone(),
            errors: self.errors.clone(),
            end_state: self.end_state.clone(),
            len: self.len,
            start: self.start.clone(),
            client: self.client,
            checkpoints: self.checkpoints.clone(),
        }
    }

    fn clone_from(&mut self, source: &Lexed) {
        self.kinds.clone_from(&source.kinds);
        self.starts.clone_from(&source.starts);
        self.flags.clone_from(&source.flags);
        self.keywords.clone_from(&source.keywords);
        self.errors.clone_from(&source.errors);
        self.end_state.clone_from(&source.end_state);
        self.len = source.len;
        self.start.clone_from(&source.start);
        self.client = source.client;
        self.checkpoints.clone_from(&source.checkpoints);
    }
}

impl PartialEq for Lexed {
    fn eq(&self, other: &Lexed) -> bool {
        self.kinds == other.kinds
            && self.starts == other.starts
            && self.flags == other.flags
            && self.keywords == other.keywords
            && self.errors == other.errors
            && self.end_state == other.end_state
            && self.len == other.len
            && self.start == other.start
            && self.client == other.client
    }
}

impl Eq for Lexed {}

impl Lexed {
    /// The client whose backslash commands this lexing reads as `ClientCommand` tokens.
    pub fn client(&self) -> ClientFlavor {
        self.client
    }

    /// The state lexing began in.
    pub fn start_state(&self) -> &LexState {
        &self.start
    }

    /// Every checkpoint (`checkpoint_before`), in text order: the invariant checks of the
    /// incremental tests read them (fix round 1, C1).
    #[doc(hidden)]
    pub fn checkpoints(&self) -> &[TextSize] {
        &self.checkpoints
    }

    /// The number of tokens.
    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    pub fn kind(&self, i: usize) -> TokenKind {
        self.kinds[i]
    }

    /// Token `i`'s range: from its start to the next token's (or the text's end).
    pub fn range(&self, i: usize) -> TextRange {
        let end = self.starts.get(i + 1).copied().unwrap_or(self.len);
        TextRange::new(self.starts[i], end)
    }

    pub fn flags(&self, i: usize) -> TokenFlags {
        self.flags[i]
    }

    pub fn keyword(&self, i: usize) -> Option<KwEntry> {
        self.keywords[i]
    }

    /// Whitespace, newlines and comments (an executable comment is not trivia).
    pub fn is_trivia(&self, i: usize) -> bool {
        matches!(
            self.kinds[i],
            TokenKind::Whitespace
                | TokenKind::Newline
                | TokenKind::LineComment
                | TokenKind::BlockComment
                | TokenKind::HintComment
        )
    }

    /// Every error, in token order (a token may have two: an unterminated executable comment
    /// whose end is also ambiguous). Empty means every token lexed cleanly: no token is flagged
    /// `ERROR` or `JUNK`, and none ran unterminated except where the server accepts it.
    pub fn errors(&self) -> &[LexError] {
        &self.errors
    }

    /// The state lexing ended in (an unterminated construct), to resume from.
    pub fn end_state(&self) -> &LexState {
        &self.end_state
    }

    /// The token containing `at` (the last token for the text's end); O(log n).
    pub fn token_at(&self, at: TextSize) -> Option<usize> {
        self.token_at_probed(at).0
    }

    /// [`Lexed::token_at`] and the number of offsets its binary search compared (the
    /// complexity tests read it).
    #[doc(hidden)]
    pub fn token_at_probed(&self, at: TextSize) -> (Option<usize>, u32) {
        if self.kinds.is_empty() || at > self.len {
            return (None, 0);
        }
        let (after, probes) = partition(&self.starts, |s| s <= at);
        (Some(after.saturating_sub(1)), probes)
    }

    /// The tokens overlapping `r`; O(log n).
    pub fn tokens_in(&self, r: TextRange) -> Range<usize> {
        self.tokens_in_probed(r).0
    }

    /// [`Lexed::tokens_in`] and the number of offsets its binary searches compared.
    #[doc(hidden)]
    pub fn tokens_in_probed(&self, r: TextRange) -> (Range<usize>, u32) {
        let (after_start, first_probes) = partition(&self.starts, |s| s <= r.start());
        let (last, last_probes) = partition(&self.starts, |s| s < r.end());
        let first = after_start.saturating_sub(1);
        (first.min(last)..last, first_probes + last_probes)
    }

    /// The deepest parenthesis nesting inside `tokens` (R-M3-35).
    pub fn max_paren_depth(&self, tokens: Range<usize>) -> u16 {
        let (mut depth, mut max) = (0u16, 0u16);
        for kind in &self.kinds[tokens] {
            match kind {
                TokenKind::LParen => {
                    depth = depth.saturating_add(1);
                    max = max.max(depth);
                }
                TokenKind::RParen => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        max
    }

    /// An empty lexing of a `len`-byte text, with room for `tokens` tokens.
    pub(crate) fn with_capacity(tokens: usize, len: TextSize) -> Lexed {
        Lexed {
            kinds: Vec::with_capacity(tokens),
            starts: Vec::with_capacity(tokens),
            flags: Vec::with_capacity(tokens),
            keywords: Vec::with_capacity(tokens),
            errors: Vec::new(),
            end_state: LexState::Initial,
            len,
            start: LexState::Initial,
            client: ClientFlavor::None,
            checkpoints: Vec::new(),
        }
    }

    /// Appends a token starting at `start` (after every token pushed so far).
    pub(crate) fn push(
        &mut self,
        start: TextSize,
        kind: TokenKind,
        flags: TokenFlags,
        keyword: Option<KwEntry>,
    ) {
        debug_assert!(self.starts.last().is_none_or(|s| *s < start));
        self.kinds.push(kind);
        self.starts.push(start);
        self.flags.push(flags);
        self.keywords.push(keyword);
    }

    /// Records an error over `range`.
    pub(crate) fn push_error(&mut self, range: TextRange, code: LexErrorCode) {
        self.errors.push(LexError { range, code });
    }

    /// Sets the state lexing ended in.
    pub(crate) fn set_end_state(&mut self, state: LexState) {
        self.end_state = state;
    }
}

/// The number of leading `starts` for which `below` holds (they are sorted, so `below` holds
/// for a prefix), and how many it compared: a binary search, O(log n).
fn partition(starts: &[TextSize], below: impl Fn(TextSize) -> bool) -> (usize, u32) {
    let (mut lo, mut hi, mut probes) = (0, starts.len(), 0);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        probes += 1;
        if below(starts[mid]) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (lo, probes)
}
