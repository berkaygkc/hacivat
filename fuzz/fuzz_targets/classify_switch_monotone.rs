//! Fuzz target `classify_switch_monotone` (M5 Task 26, R-M5-26; nightly in `m5-fuzz` from Task
//! 26's merge until the gate): on any text, the switched `sql_safety::classify` (our Strict
//! parser with the `sqlparser` second opinion and the pre-scan for MySQL, MariaDB and SQLite;
//! libpg_query with our Strict cross-check for PostgreSQL) is at least as strict as the interim
//! reference (`classify_interim_reference`, the pre-switch orchestration): class ⊒, effects ⊇,
//! flags ⊇, reason codes ⊇, and `decide` non-decreasing in all 15 `Profile` × `Actor` cells
//! (`Confirm` reasons ⊇), with the lexing modes unknown and known, for one statement and a
//! script. `relaxed.toml` admits no fuzz input: any weakening is a finding. The seeded PR form is
//! `sql-safety/tests/switch_props.rs` (`switch_is_monotone_on_the_full_report`) and
//! `tests/mutation_props.rs` (`mutation_props_hold_after_the_switch`); the run uses the
//! dialects' parser dictionaries and `dictionaries/classify_switch_monotone.dict` (## m5-t26 fix
//! round 6: the shapes that drive `sqlparser`'s recursion, seeded past their bounds).

#![no_main]

use libfuzzer_sys::fuzz_target;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes};
use sql_safety::{
    Actor, ClassifyCtx, Expect, Profile, SafetyReport, Verdict, classify,
    classify_interim_reference, decide, spawn_classifier_thread,
};

const PROFILES: [Profile; 5] = [
    Profile::ReadOnly,
    Profile::ReadOnlyPlusExplain,
    Profile::ReadWriteDml,
    Profile::Ddl,
    Profile::Admin,
];
const ACTORS: [Actor; 3] = [Actor::Human, Actor::AiAgent, Actor::Automation];

fn codes(r: &SafetyReport) -> std::collections::BTreeSet<String> {
    r.items
        .iter()
        .flat_map(|i| i.reasons.iter())
        .chain(r.pre_decision.iter().flatten())
        .map(|x| format!("{:?}", x.code))
        .collect()
}

// ## m5-t26 (fix round 3): the reason arguments, each destructive pattern's kind and target, and
// the written objects, compared too.
fn args(r: &SafetyReport) -> std::collections::BTreeSet<String> {
    r.items
        .iter()
        .flat_map(|i| i.reasons.iter())
        .chain(r.pre_decision.iter().flatten())
        .filter_map(|x| x.arg.as_deref().map(|a| format!("{:?}={a}", x.code)))
        .collect()
}

fn name(o: &sql_safety::ObjectRef) -> String {
    o.name
        .parts
        .iter()
        .map(|p| p.text.to_string())
        .collect::<Vec<_>>()
        .join(".")
}

fn destructive(r: &SafetyReport) -> std::collections::BTreeSet<String> {
    r.items
        .iter()
        .flat_map(|i| i.destructive.iter())
        .map(|d| {
            format!(
                "{:?}@{}",
                d.kind,
                d.target.as_ref().map_or("-".into(), name)
            )
        })
        .collect()
}

fn writes(r: &SafetyReport) -> std::collections::BTreeSet<String> {
    r.items
        .iter()
        .flat_map(|i| i.touched.writes.iter())
        .map(name)
        .collect()
}

fn rank(v: &Verdict) -> (u8, std::collections::BTreeSet<String>) {
    match v {
        Verdict::Allow => (0, Default::default()),
        Verdict::Confirm(rs) => (1, rs.iter().map(|x| format!("{:?}", x.code)).collect()),
        Verdict::Deny(_) => (2, Default::default()),
    }
}

fn check(text: &str) {
    for d in [
        DialectId::Postgres,
        // ## m5-t26 (fix round 3): a PG-wire flavour (R-M5-92: our gap denies there).
        DialectId::PgWire(sql_dialect::PgWireFlavor::Redshift),
        DialectId::MySql,
        DialectId::MariaDb,
        DialectId::Sqlite,
    ] {
        for expect in [Expect::SingleStatement, Expect::Script] {
            let unknown = ClassifyCtx::new(DialectCtx::new(d, None), ClientFlavor::None, expect);
            let known = unknown.clone().with_known_modes(LexModes::default_for(d));
            for ctx in [unknown, known] {
                let new = classify(text, &ctx);
                let old = classify_interim_reference(text, &ctx);
                assert!(
                    new.request_class >= old.request_class,
                    "{d:?}: class {:?} → {:?}",
                    old.request_class,
                    new.request_class
                );
                assert!(
                    new.request_effects.contains(old.request_effects),
                    "{d:?}: effects {:?} → {:?}",
                    old.request_effects,
                    new.request_effects
                );
                assert!(
                    new.flags.contains(old.flags),
                    "{d:?}: flags {:?} → {:?}",
                    old.flags,
                    new.flags
                );
                let (oc, nc) = (codes(&old), codes(&new));
                assert!(oc.is_subset(&nc), "{d:?}: reasons {oc:?} → {nc:?}");
                let (oa, na) = (args(&old), args(&new));
                assert!(oa.is_subset(&na), "{d:?}: reason args {oa:?} → {na:?}");
                // Items only when the new report has them (a pre-decided report denies).
                if !new.items.is_empty() {
                    let (od, nd) = (destructive(&old), destructive(&new));
                    assert!(od.is_subset(&nd), "{d:?}: destructive {od:?} → {nd:?}");
                    let (ow, nw) = (writes(&old), writes(&new));
                    assert!(ow.is_subset(&nw), "{d:?}: writes {ow:?} → {nw:?}");
                }
                for p in PROFILES {
                    for a in ACTORS {
                        let (o, n) = (
                            rank(&decide(&old, p, a).verdict),
                            rank(&decide(&new, p, a).verdict),
                        );
                        assert!(n.0 >= o.0, "{d:?} {p:?}/{a:?}: {} → {}", o.0, n.0);
                        if n.0 == 1 && o.0 == 1 {
                            assert!(
                                o.1.is_subset(&n.1),
                                "{d:?} {p:?}/{a:?}: {:?} → {:?}",
                                o.1,
                                n.1
                            );
                        }
                    }
                }
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let text = text.to_owned();
    // The classifier's own stack (16 MiB), as the pool runs it.
    let h = spawn_classifier_thread("fuzz-switch".to_string(), move || check(&text))
        .expect("a classifier thread");
    if let Err(p) = h.join() {
        std::panic::resume_unwind(p);
    }
});
