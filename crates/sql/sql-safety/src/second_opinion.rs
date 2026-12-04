//! sqlparser-rs as the second opinion for MySQL, MariaDB and SQLite (R-M5-7, controller ruling
//! C2). The only way other crates reach `sqlparser`: the MySQL/SQLite differential (Task 20)
//! calls [`opinion`], never `sqlparser` itself. No `sqlparser` type crosses this module.
//!
//! Task 23 moved the interim backend's `sqlparser` reading (its `Walk`, `agreement()`,
//! `mysql_dml_as_parsed`, the statement tables and `kind_named`) into the private
//! `backend::second_opinion` (only the backends name `sqlparser`, R-M3-54); [`opinion`] is that
//! reading of one view. It fails closed: a view `sqlparser` does not parse is `parsed = false`,
//! `kind = None`, `UNKNOWN` with `ParseError` (`TooComplex` at its recursion limit); a dialect
//! it does not serve is `UnsupportedDialect`; a view our lexer could not read is `LexError`.

use smallvec::SmallVec;
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_lexer::Lexed;

use crate::classify::{ClassifyCtx, Expect};

use crate::effects::{EffectSet, RiskFlags};
use crate::reason::{Reason, ReasonCode};
use crate::report::StmtKind;

/// sqlparser's full reading of one statement view (one per view, R-M5-7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondOpinion {
    /// Whether sqlparser parsed the view.
    pub parsed: bool,
    /// The statement kind it read, if it parsed: this crate's classifier kind
    /// (`report::StmtKind`), mapped from sqlparser's `Statement` variant by the same table the
    /// interim backend uses today (`backend/interim.rs`, moved here by Task 23, C2). The own
    /// parser's `sql_syntax::StmtKind` maps onto the same type through
    /// `data/<dialect>/own_kinds.toml` (Task 23), so the two opinions compare kind to kind
    /// (`kind_disagreement_denies`).
    pub kind: Option<StmtKind>,
    pub effects: EffectSet,
    pub flags: RiskFlags,
    pub reasons: SmallVec<[Reason; 2]>,
    /// Whether sqlparser's tokens agree with our lexer's over the view (`Err` names why not).
    pub token_agreement: Result<(), ReasonCode>,
}

/// sqlparser's opinion of `view` (already lexed as `lexed`, from `LexState::Initial` with
/// `d`'s profile and modes) under `d`: what its parse and the moved walk read, in the default
/// classification context (no function allowlist, no catalog, no search path).
///
/// ## m5-t26 (fix round 6): it runs on a classifier stack (here on a classifier thread, else on
/// a scoped one, as `classify` does): `sqlparser` recurses through what it parses, and a caller's
/// small stack overflowed at 18 nested parentheses in a debug build. A view over the statement
/// bounds (`MAX_JOIN_CHAIN`, the operator chains) is never parsed (`TooComplex`); a thread that
/// cannot start or panics is an unparsed `EffectsUnknown` opinion.
pub fn opinion(d: &DialectCtx, view: &str, lexed: &Lexed) -> SecondOpinion {
    let ctx = ClassifyCtx::new(*d, ClientFlavor::None, Expect::SingleStatement);
    crate::classify::on_classifier_stack(
        || crate::backend::second_opinion::read(view, lexed, &ctx).opinion,
        || SecondOpinion {
            parsed: false,
            kind: None,
            effects: EffectSet::UNKNOWN,
            flags: RiskFlags::empty(),
            reasons: smallvec::smallvec![Reason::new(ReasonCode::EffectsUnknown)],
            token_agreement: Err(ReasonCode::EffectsUnknown),
        },
    )
}
