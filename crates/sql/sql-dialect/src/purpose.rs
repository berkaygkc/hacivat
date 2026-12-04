//! Parser backend selection per (dialect, purpose) (SQL-PARSE-01): the shared table that
//! `sql-safety` and `sql-ide` read, through [`parse_plan`] (named apart from the classifier's
//! crate-private `sql_safety::backend::plan::plan_for`, which stays the one switch of what
//! classifies; nothing new is wired into it before Task 26). Data only.
//!
//! Task 1a records the **current phase**: the editor reads the lexer and splitter; the
//! classifier runs libpg_query for PG and the interim `sqlparser` path with the lexer pre-scan
//! for MySQL, MariaDB and SQLite; every other dialect denies. The own parser joins a row only
//! when its task lands (Tasks 23, 26, 33a, 35, 46), each as a named exception. ## m5-t26: the
//! classifier rows are the switch's (libpg_query with our Strict cross-check for PG; our Strict
//! parser, `sqlparser` and the pre-scan for MySQL, MariaDB and SQLite).

use crate::DialectId;

/// What a parse is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Purpose {
    /// Highlighting, bracket matching, folding, syntax-only tokens: never block on parsing.
    Highlight,
    /// The editor's statement split (SPLIT-03).
    SplitForEditor,
    Completion,
    Hover,
    Format,
    Lint,
    Diagnostics,
    /// The safety classifier (Karagöz authoritative; Hacivat advisory).
    SafetyClassify,
}

/// One parser backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Backend {
    OwnLexer,
    OwnLexerPreScan,
    OwnSplitter,
    /// The own parser, Tolerant.
    OwnTolerant,
    /// The own parser, Strict.
    OwnStrict,
    LibPgQuery,
    LibPgQueryParseCheck,
    SqlparserRs,
}

/// How a plan's backends combine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Combine {
    /// The first backend answers.
    First,
    /// The first is authoritative; the rest cross-check (a kind disagreement denies).
    AuthoritativeThenCrossCheck,
    /// The most dangerous reading of all wins; with `deny_if_any_fails`, any failure denies.
    MostDangerousOfAll { deny_if_any_fails: bool },
}

/// A parse plan. No backend means the purpose has no reader for the dialect (for
/// `SafetyClassify`: deny).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParsePlan {
    pub backends: &'static [Backend],
    pub combine: Combine,
}

const LEXER: ParsePlan = ParsePlan {
    backends: &[Backend::OwnLexer],
    combine: Combine::First,
};
const SPLITTER: ParsePlan = ParsePlan {
    backends: &[Backend::OwnSplitter],
    combine: Combine::First,
};
const PG_SPLITTER: ParsePlan = ParsePlan {
    backends: &[Backend::OwnSplitter, Backend::LibPgQueryParseCheck],
    combine: Combine::First,
};
const PG_DIAGNOSTICS: ParsePlan = ParsePlan {
    backends: &[Backend::LibPgQuery],
    combine: Combine::First,
};
// ## m5-t26 (named exception; ADR 0005 `## m5-t26`): the classifier switch. PostgreSQL:
// libpg_query authoritative, our Strict parse the kind cross-check (R-M5-6). MySQL, MariaDB,
// SQLite: our Strict parser, the `sqlparser` second opinion and the lexer pre-scan, the most
// dangerous reading of all, any failure denying (R-M5-7). `sql_safety`'s `plan_for` is the
// switch itself; this row records it.
const PG_CLASSIFY: ParsePlan = ParsePlan {
    backends: &[Backend::LibPgQuery, Backend::OwnStrict],
    combine: Combine::AuthoritativeThenCrossCheck,
};
const OWN_CLASSIFY: ParsePlan = ParsePlan {
    backends: &[
        Backend::OwnStrict,
        Backend::SqlparserRs,
        Backend::OwnLexerPreScan,
    ],
    combine: Combine::MostDangerousOfAll {
        deny_if_any_fails: true,
    },
};
const NONE: ParsePlan = ParsePlan {
    backends: &[],
    combine: Combine::First,
};

/// The plan for `purpose` on `d`, as of the current phase.
pub fn parse_plan(d: DialectId, purpose: Purpose) -> ParsePlan {
    let pg = matches!(d, DialectId::Postgres | DialectId::PgWire(_));
    let interim = matches!(d, DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite);
    match purpose {
        Purpose::Highlight
        | Purpose::Completion
        | Purpose::Hover
        | Purpose::Format
        | Purpose::Lint => LEXER,
        Purpose::SplitForEditor if pg => PG_SPLITTER,
        Purpose::SplitForEditor => SPLITTER,
        Purpose::Diagnostics if pg => PG_DIAGNOSTICS,
        Purpose::Diagnostics => NONE,
        Purpose::SafetyClassify if pg => PG_CLASSIFY,
        Purpose::SafetyClassify if interim => OWN_CLASSIFY,
        Purpose::SafetyClassify => NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_rows_are_the_current_phase_and_unknown_dialects_deny() {
        // ## m5-t26 (named exception): the switch.
        let pg = parse_plan(DialectId::Postgres, Purpose::SafetyClassify);
        assert_eq!(pg.backends, [Backend::LibPgQuery, Backend::OwnStrict]);
        assert_eq!(pg.combine, Combine::AuthoritativeThenCrossCheck);
        for d in [DialectId::MySql, DialectId::MariaDb, DialectId::Sqlite] {
            let p = parse_plan(d, Purpose::SafetyClassify);
            assert_eq!(
                p.backends,
                [
                    Backend::OwnStrict,
                    Backend::SqlparserRs,
                    Backend::OwnLexerPreScan
                ]
            );
            assert_eq!(
                p.combine,
                Combine::MostDangerousOfAll {
                    deny_if_any_fails: true
                }
            );
        }
        for d in [
            DialectId::Generic,
            DialectId::SqlServer,
            DialectId::ClickHouse,
            DialectId::Oracle,
        ] {
            assert!(
                parse_plan(d, Purpose::SafetyClassify).backends.is_empty(),
                "{d:?}"
            );
        }
        // No purpose reads the own parser before its task lands (## m5-t26: the classifier's
        // has, above).
        for d in [DialectId::Postgres, DialectId::MySql, DialectId::Sqlite] {
            for p in [
                Purpose::Highlight,
                Purpose::SplitForEditor,
                Purpose::Completion,
                Purpose::Hover,
                Purpose::Format,
                Purpose::Lint,
                Purpose::Diagnostics,
            ] {
                let b = parse_plan(d, p).backends;
                assert!(
                    !b.contains(&Backend::OwnStrict) && !b.contains(&Backend::OwnTolerant),
                    "{d:?} {p:?}"
                );
            }
        }
    }
}
