// ## m5-t00b-pass-one-context
//! M5 Task 0b (plan PF-10, the M4b T12 re-review's n2; ADR 0009 `m5-t00b`): a run's units
//! classified in batches with one [`UnitsCarry`] get exactly the reports one
//! [`classify_units`] call over all of them gives, wherever the batches are cut: the search
//! path a literal `SET search_path` / `USE` sets, and the stale mark after any other context
//! change, cross the cuts. "Run as script" classifies its pass 1 per 64 KiB chunk this way.

use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_safety::{
    Actor, ClassifyCtx, CoarseClass, Expect, Profile, SafetyReport, UnitsCarry, classify_units,
    classify_units_carried, decide,
};

fn pg() -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::Psql,
        Expect::SingleStatement,
    )
}

fn mysql() -> ClassifyCtx {
    ClassifyCtx::new(
        DialectCtx::new(DialectId::MySql, None),
        ClientFlavor::MySqlCli,
        Expect::SingleStatement,
    )
}

/// `units` classified in batches cut at the set bits of `cuts` (bit `i`: a cut after unit `i`),
/// one carry across them.
fn batched(units: &[&str], ctx: &ClassifyCtx, cuts: u32) -> Vec<SafetyReport> {
    let mut carry = UnitsCarry::default();
    let mut out = Vec::new();
    let mut from = 0;
    for i in 0..units.len() {
        if i + 1 == units.len() || cuts & (1 << i) != 0 {
            out.extend(classify_units_carried(&units[from..=i], ctx, &mut carry));
            from = i + 1;
        }
    }
    out
}

fn read_only_allows(r: &SafetyReport) -> bool {
    decide(r, Profile::ReadOnlyPlusExplain, Actor::Human).allows()
}

/// Every way of cutting the runs into batches gives the one-call reports.
#[test]
fn batches_with_one_carry_equal_one_call_wherever_they_are_cut() {
    let runs: [(&[&str], ClassifyCtx); 3] = [
        (
            &[
                "SELECT lower('a')",
                "SET search_path TO app, pg_catalog",
                "SELECT lower('a')",
                "SELECT 1",
                "SET ROLE admin",
                "SELECT lower('a')",
                "SELECT 2",
            ],
            pg(),
        ),
        (
            &[
                "SET search_path TO DEFAULT",
                "SELECT 1",
                "SET search_path TO app",
                "SELECT lower('a')",
            ],
            pg(),
        ),
        (
            &[
                "USE shop",
                "SELECT * FROM threads",
                "SET SESSION sql_mode = 'ANSI_QUOTES'",
                "SELECT 1",
                "SELECT 2",
            ],
            mysql(),
        ),
    ];
    for (units, ctx) in &runs {
        let whole = classify_units(units, ctx);
        for cuts in 0..(1u32 << (units.len() - 1)) {
            assert_eq!(
                batched(units, ctx, cuts),
                whole,
                "{units:?} cut at {cuts:#b}"
            );
        }
    }
}

/// The n2 shape: a literal switch in one batch and a builtin in the next is read in the
/// switched path (not an unknown context), and after a change that is not literal the next
/// batch is stale (the read-only profiles deny it), as in one call.
#[test]
fn pass_one_context_crosses_chunk_boundaries() {
    let ctx = pg();
    let mut carry = UnitsCarry::default();
    classify_units_carried(&["SET search_path TO pg_catalog, app"], &ctx, &mut carry);
    let after = classify_units_carried(&["SELECT lower('a')"], &ctx, &mut carry);
    assert!(read_only_allows(&after[0]), "{:?}", after[0]);
    assert!(!carry.is_stale());
    // With `app` first, `app.lower` may shadow the builtin: unknown, in the next batch too.
    classify_units_carried(&["SET search_path TO app, pg_catalog"], &ctx, &mut carry);
    let after = classify_units_carried(&["SELECT lower('a')"], &ctx, &mut carry);
    assert!(!read_only_allows(&after[0]), "{:?}", after[0]);
    // An `Unknown` unit may change the context itself: what follows it is stale.
    assert!(carry.is_stale());

    let mut carry = UnitsCarry::default();
    classify_units_carried(&["SET search_path TO DEFAULT"], &ctx, &mut carry);
    assert!(carry.is_stale());
    let after = classify_units_carried(&["SELECT 1"], &ctx, &mut carry);
    assert_eq!(
        after[0].request_class,
        CoarseClass::Unknown,
        "{:?}",
        after[0]
    );
    assert!(!read_only_allows(&after[0]));
    // A fresh carry is the run's start.
    let fresh = classify_units_carried(&["SELECT 1"], &ctx, &mut UnitsCarry::default());
    assert!(read_only_allows(&fresh[0]));
}
// ## end m5-t00b-pass-one-context
