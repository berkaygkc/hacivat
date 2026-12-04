//! Which backend and pre-scan the orchestrator runs for a dialect (`alg/13` SQL-SAFE-02 step 5;
//! Task 14; ## m5-t26 the switch, ADR 0005 `## m5-t26`).
//!
//! - PostgreSQL and the PostgreSQL-wire flavours: libpg_query through `sql-oracle-pg` (Task 9),
//!   the authority, every parser call on the oracle's one serial 16 MiB thread; our Strict parse
//!   cross-checks each statement's kind (R-M5-6: two known kinds that differ deny, our own gap
//!   is recorded in `SafetyReport.own_parser_gap` and never denies).
//! - MySQL, MariaDB and SQLite: our Strict parser and its walk, the `sqlparser` second opinion
//!   and the lexer pre-scan with the executable-comment threshold views, `MostDangerousOfAll {
//!   deny_if_any_fails: true }` (R-M5-7, Task 23's `OwnBackend`).
//! - Every other dialect: no backend; the request is `Unknown` with `UnsupportedDialect`
//!   (fail closed).
//!
//! No engine stays on the interim path (P-5). The pre-switch plans ([`Plan::Pg`] alone and
//! [`Plan::Interim`]) are only the reference that `classify_interim_reference` runs for the
//! switch's monotonicity property (R-M5-26); [`plan_for`] never answers them. Task 45 deletes
//! them with the interim orchestration.

use smallvec::{SmallVec, smallvec};
use sql_dialect::DialectId;

use crate::backend::Backend;
use crate::backend::interim::{InterimBackend, SQLPARSER};
use crate::backend::own::{OWN_PARSER, OwnBackend, PRESCAN};
use crate::backend::pg::{self, PgBackend, PgCrossChecked};
use crate::report::BackendVersion;

/// The orchestrator's plan for one dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    /// libpg_query, authoritative, with our Strict parse as the kind cross-check (R-M5-6).
    PgWithCrossCheck,
    /// Our Strict parser, the `sqlparser` second opinion and the lexer pre-scan (R-M5-7).
    OwnPlusSecondOpinion,
    /// No backend: `UnsupportedDialect`.
    Unsupported,
    /// The reference only (pre-switch): libpg_query alone (Task 9).
    Pg,
    /// The reference only (pre-switch): `sqlparser` and the lexer pre-scan (Task 10).
    Interim,
}

/// The plan for `d`. `DialectId` is `#[non_exhaustive]`, so a dialect added later has no
/// backend until it is placed here (fail closed).
pub(crate) fn plan_for(d: DialectId) -> Plan {
    match d {
        DialectId::Postgres | DialectId::PgWire(_) => Plan::PgWithCrossCheck,
        DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite => Plan::OwnPlusSecondOpinion,
        _ => Plan::Unsupported,
    }
}

/// The pre-switch plan for `d` (the interim reference, R-M5-26): what `plan_for` answered before
/// Task 26. Only `classify_interim_reference` reads it.
pub(crate) fn reference_plan_for(d: DialectId) -> Plan {
    match plan_for(d) {
        Plan::PgWithCrossCheck => Plan::Pg,
        Plan::OwnPlusSecondOpinion => Plan::Interim,
        other => other,
    }
}

impl Plan {
    /// The backend this plan runs, `None` for [`Plan::Unsupported`].
    pub(crate) fn backend(self) -> Option<&'static dyn Backend> {
        match self {
            Plan::PgWithCrossCheck => Some(&PgCrossChecked),
            Plan::OwnPlusSecondOpinion => Some(&OwnBackend),
            Plan::Pg => Some(&PgBackend),
            Plan::Interim => Some(&InterimBackend),
            Plan::Unsupported => None,
        }
    }

    // ## m5-t26 (CI 47230034461: the `classify_switch_monotone` crash)
    /// Whether a report this plan pre-decides after its backend has read the text keeps that
    /// reading's evidence (effects, flags, and every item's reasons after the deciding one), so
    /// the switched report always holds the interim one (R-M5-26). The reference plans keep the
    /// frozen pre-switch shape (an `UNKNOWN` report naming the deciding reason alone): the
    /// golden is theirs.
    pub(crate) fn keeps_evidence(self) -> bool {
        matches!(self, Plan::PgWithCrossCheck | Plan::OwnPlusSecondOpinion)
    }

    /// Whether libpg_query reads the text (the PostgreSQL rules of the orchestrator apply).
    pub(crate) fn is_pg(self) -> bool {
        matches!(self, Plan::PgWithCrossCheck | Plan::Pg)
    }

    /// Whether `sqlparser` reads the text (its operator-chain and cloning bounds apply first).
    pub(crate) fn bounds_operator_chains(self) -> bool {
        matches!(self, Plan::OwnPlusSecondOpinion | Plan::Interim)
    }

    /// The backends `SafetyReport.backends` records for this plan.
    pub(crate) fn versions(self) -> SmallVec<[BackendVersion; 3]> {
        match self {
            Plan::PgWithCrossCheck => smallvec![pg::BACKEND, OWN_PARSER],
            Plan::OwnPlusSecondOpinion => smallvec![OWN_PARSER, SQLPARSER, PRESCAN],
            Plan::Pg => smallvec![pg::BACKEND],
            Plan::Interim => smallvec![SQLPARSER, PRESCAN],
            Plan::Unsupported => SmallVec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use sql_dialect::PgWireFlavor;

    use super::*;

    const ALL: [DialectId; 13] = [
        DialectId::Postgres,
        DialectId::PgWire(PgWireFlavor::Redshift),
        DialectId::PgWire(PgWireFlavor::Cockroach),
        DialectId::PgWire(PgWireFlavor::Yugabyte),
        DialectId::PgWire(PgWireFlavor::Timescale),
        DialectId::PgWire(PgWireFlavor::Other),
        DialectId::MySql,
        DialectId::MariaDb,
        DialectId::Sqlite,
        DialectId::Generic,
        DialectId::SqlServer,
        DialectId::ClickHouse,
        DialectId::Oracle,
    ];

    /// ## m5-t26: the switch (R-M5-6, R-M5-7, P-5).
    #[test]
    fn plan_for_after_the_switch() {
        assert_eq!(plan_for(DialectId::MySql), Plan::OwnPlusSecondOpinion);
        assert_eq!(plan_for(DialectId::Postgres), Plan::PgWithCrossCheck);
        for d in ALL {
            let want = match d {
                DialectId::Postgres | DialectId::PgWire(_) => Plan::PgWithCrossCheck,
                DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite => {
                    Plan::OwnPlusSecondOpinion
                }
                _ => Plan::Unsupported,
            };
            let p = plan_for(d);
            assert_eq!(p, want, "{d:?}");
            // No engine stays on the interim path (P-5).
            assert!(!matches!(p, Plan::Pg | Plan::Interim), "{d:?}");
            assert_eq!(p.backend().is_some(), p != Plan::Unsupported, "{d:?}");
            assert_eq!(p.versions().is_empty(), p == Plan::Unsupported, "{d:?}");
        }
        let names = |p: Plan| p.versions().iter().map(|b| b.name).collect::<Vec<_>>();
        assert_eq!(
            names(Plan::OwnPlusSecondOpinion),
            ["sql-parser", "sqlparser", "lexer-prescan"]
        );
        assert_eq!(names(Plan::PgWithCrossCheck), ["libpg_query", "sql-parser"]);
        assert!(
            Plan::OwnPlusSecondOpinion.bounds_operator_chains()
                && !Plan::PgWithCrossCheck.bounds_operator_chains()
        );
        assert!(Plan::PgWithCrossCheck.is_pg() && !Plan::OwnPlusSecondOpinion.is_pg());
    }

    /// The reference is the plan Task 14 shipped (Task 45 deletes it).
    #[test]
    fn the_reference_is_the_pre_switch_plan() {
        for d in ALL {
            let want = match d {
                DialectId::Postgres | DialectId::PgWire(_) => Plan::Pg,
                DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite => Plan::Interim,
                _ => Plan::Unsupported,
            };
            assert_eq!(reference_plan_for(d), want, "{d:?}");
        }
        let names = |p: Plan| p.versions().iter().map(|b| b.name).collect::<Vec<_>>();
        assert_eq!(names(Plan::Interim), ["sqlparser", "lexer-prescan"]);
        assert_eq!(names(Plan::Pg), ["libpg_query"]);
        assert!(Plan::Interim.bounds_operator_chains() && Plan::Pg.is_pg());
    }
}
