//! sqlparser-rs as the second opinion for MySQL, MariaDB and SQLite (R-M5-7, controller ruling
//! C2; Task 23 moves the interim walk here). The only way other crates reach `sqlparser`: the
//! MySQL/SQLite differential (Task 20) calls [`opinion`], never `sqlparser` itself. No
//! `sqlparser` type crosses this module.
//!
//! **Stub (Task 1a):** fails closed: `parsed = false`, `kind = None`, every effect and risk flag,
//! a `NotImplemented` reason and `token_agreement = Err(NotImplemented)`. A caller that reads it
//! denies.

use smallvec::{SmallVec, smallvec};
use sql_dialect::DialectCtx;
use sql_lexer::Lexed;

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

/// sqlparser's opinion of `view` (already lexed as `lexed`) under `d`.
pub fn opinion(d: &DialectCtx, view: &str, lexed: &Lexed) -> SecondOpinion {
    let _ = (d, view, lexed);
    SecondOpinion {
        parsed: false,
        kind: None,
        effects: EffectSet::all(),
        flags: RiskFlags::all(),
        reasons: smallvec![Reason::new(ReasonCode::NotImplemented)],
        token_agreement: Err(ReasonCode::NotImplemented),
    }
}
