//! The parser's events (alg/11 PARSE-02 step 2): the parse phase writes a flat list of them and
//! the build phase ([`crate::build`]) turns it into a green tree, so the grammar never touches
//! trivia and a node can be wrapped after the fact (`CompletedMarker::precede`).

use sql_syntax::SyntaxKind;

use crate::ParseErrorCode;

/// "No arguments" in [`Event::Error`].
pub(crate) const NO_ARGS: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    /// Opens a node. `kind` is `TOMBSTONE` while the marker is open, and stays so when it is
    /// abandoned or forwarded. `forward_parent` is the offset (in events) of the `Start` that
    /// `precede` made this node's parent.
    Start {
        kind: SyntaxKind,
        forward_parent: Option<u32>,
    },
    /// Closes the innermost open node.
    Finish,
    /// The next `n_raw` significant tokens as one green token (more than one only when they are
    /// joint, i.e. written with no trivia between), of kind `remap` or their own kind.
    Token {
        remap: Option<SyntaxKind>,
        n_raw: u8,
    },
    /// An error at the next significant token (at the end of the last one when none is left).
    /// `args` indexes the parser's argument table, or is [`NO_ARGS`].
    Error { code: ParseErrorCode, args: u32 },
}

impl Event {
    pub(crate) const TOMBSTONE: Event = Event::Start {
        kind: SyntaxKind::TOMBSTONE,
        forward_parent: None,
    };
}
