//! M5 Task 19: the PostgreSQL accept/reject and kind differential against libpg_query (P1 exit,
//! spec §6 M5 exit 4, E5; R-M5-6, R-M5-10). `sql_testkit::differential::accept` says how
//! statements are compared and bucketed; `sql_testkit::accept_rates` holds the arithmetic.
//!
//! Needs both corpora (network once; pinned by digest, re-checked here):
//!
//! ```text
//! cargo xtask fetch-pg-regress --tag REL_17_2
//! cargo xtask fetch-pg-regress --tag REL_18_6
//! cargo test -p sql-testkit --features differential --test pg_accept_differential
//! ```
//!
//! R-M5-71 (controller): the two ≥ 980 ‰ gate tests (`pg_accept_reject_matches_libpg_query`,
//! `pg18_corpus_too`) are `#[ignore]`d until Task 14c (PG grammar completeness) closes the gap
//! the listings name; the M5 gate runs them with `-- --ignored`. The gate value is unchanged.
//!
//! It runs with the `differential` feature in the nightly `sql-differential` job and at the
//! gate. libpg_query runs in child processes of this test binary (C-M5-4: its
//! assertion-checking debug build aborts the process on some inputs), started through the
//! `differential::libpg_query_worker` test below. `HACIVAT_DIFFERENTIAL_WRITE=1` rewrites the
//! pinned listings (after a reviewed grammar change) and prints the corpus digests. Without the
//! feature only the arithmetic's unit test is built.

use sql_testkit::accept_rates::{Counted, NotComparable, Scope, Tally, Verdict};

/// The arithmetic (no corpus): the supported rate leaves out only the unsupported statements
/// (an also-accepted pair among them) and the not-comparable ones; the all-statements rate
/// leaves out nothing; the kind agreement counts every agree-accept statement, supported or not.
#[test]
fn rate_definition_excludes_only_unsupported_and_not_comparable() {
    let c = |scope, verdict, kinds_agree| Counted {
        scope,
        verdict,
        kinds_agree,
    };
    let mut t = Tally::default();
    let add = |t: &mut Tally, n: usize, x: Counted| (0..n).for_each(|_| t.add(x));
    // Supported: 970 agree-accept, 10 agree-reject, 15 we-reject-they-accept, 5 dangerous.
    add(
        &mut t,
        970,
        c(Scope::Supported, Some(Verdict::AgreeAccept), Some(true)),
    );
    add(
        &mut t,
        10,
        c(Scope::Supported, Some(Verdict::AgreeReject), None),
    );
    add(
        &mut t,
        15,
        c(Scope::Supported, Some(Verdict::WeRejectTheyAccept), None),
    );
    add(
        &mut t,
        5,
        c(Scope::Supported, Some(Verdict::WeAcceptTheyReject), None),
    );
    // Unsupported: 300 we-reject-they-accept, 100 agree-reject, 20 also-accepted agree-accepts
    // (one with a kind mismatch: it counts against the kind agreement although unsupported).
    let unsupported = Scope::Unsupported {
        also_accepted: false,
    };
    let also = Scope::Unsupported {
        also_accepted: true,
    };
    add(
        &mut t,
        300,
        c(unsupported, Some(Verdict::WeRejectTheyAccept), None),
    );
    add(
        &mut t,
        100,
        c(unsupported, Some(Verdict::AgreeReject), None),
    );
    add(&mut t, 19, c(also, Some(Verdict::AgreeAccept), Some(true)));
    add(&mut t, 1, c(also, Some(Verdict::AgreeAccept), Some(false)));
    // Not comparable: 80 psql variables, 3 aborts, 17 limits.
    for (n, why) in [
        (80, NotComparable::ClientVariable),
        (3, NotComparable::OracleAborted),
        (17, NotComparable::OracleLimit),
    ] {
        add(&mut t, n, c(Scope::NotComparable(why), None, None));
    }
    assert_eq!(t.statements, 1_520);
    assert_eq!(
        t.supported, 1_000,
        "the denominator: supported statements only"
    );
    assert_eq!(
        (t.unsupported, t.also_accepted, t.not_comparable),
        (420, 20, 100)
    );
    assert_eq!(t.rate_supported_permille(), 980, "{}", t.summary());
    // (970 + 10 + 20 + 100) / 1,520 = 723.68…
    assert_eq!(t.rate_all_permille(), 723);
    assert_eq!((t.kind_agreed, t.kind_checked), (989, 990));
    assert_eq!(t.kind_agreement_permille(), 998);
    assert_eq!(t.we_accept_they_reject, 5);
    let s = t.summary();
    assert!(
        s.contains("supported denominator 1000") && s.contains("rate_all 723 per mille"),
        "{s}"
    );
    // One more supported disagreement drops the rate below the gate (rounded down).
    t.add(c(Scope::Supported, Some(Verdict::WeRejectTheyAccept), None));
    assert_eq!(t.rate_supported_permille(), 979);
    // An empty run is not a failure of the arithmetic.
    assert_eq!(Tally::default().rate_supported_permille(), 1000);
}

#[cfg(feature = "differential")]
mod differential {
    use std::sync::OnceLock;

    use sql_testkit::differential::accept::{
        Report, TAG_17, TAG_18, Theirs, Worker, check_listings, oracle_verdicts, run_safe06,
        run_tag, serve_worker,
    };

    /// The worker: when this binary is started as a libpg_query worker (the environment
    /// variable [`Worker::ENV`] set), it answers libpg_query verdicts on stdin/stdout until
    /// stdin closes; in a plain run it does nothing.
    #[test]
    fn libpg_query_worker() {
        if std::env::var_os(Worker::ENV).is_some() {
            serve_worker(std::io::stdin().lock(), std::io::stdout().lock());
        }
    }

    fn worker() -> Worker {
        Worker::this_test_binary("differential::libpg_query_worker")
    }

    /// One run per corpus for every test of this binary.
    fn run(tag: &str) -> &'static Report {
        static R17: OnceLock<Report> = OnceLock::new();
        static R18: OnceLock<Report> = OnceLock::new();
        let cell = if tag == TAG_17 { &R17 } else { &R18 };
        cell.get_or_init(|| {
            let r = run_tag(tag, &worker());
            eprintln!("{}", r.summary());
            r
        })
    }

    fn safe06() -> &'static Report {
        static R: OnceLock<Report> = OnceLock::new();
        R.get_or_init(|| {
            let r = run_safe06(&worker());
            eprintln!("{}", r.summary());
            r
        })
    }

    #[test]
    #[ignore = "M5 gate: re-enabled by T14c (R-M5-71)"]
    fn pg_accept_reject_matches_libpg_query() {
        let r = run(TAG_17);
        assert!(r.rate_supported_permille() >= 980, "{}", r.summary());
        assert!(r.dangerous().is_empty(), "{}", r.summary());
        assert!(r.tally.supported >= 30_000, "{}", r.summary());
    }

    #[test]
    #[ignore = "M5 gate: re-enabled by T14c (R-M5-71)"]
    fn pg18_corpus_too() {
        let r = run(TAG_18);
        assert!(r.rate_supported_permille() >= 980, "{}", r.summary());
        assert!(r.dangerous().is_empty(), "{}", r.summary());
        assert!(r.tally.supported >= 30_000, "{}", r.summary());
    }

    /// R-M5-71: while the two rate gates above are ignored, the safety half runs in every
    /// nightly: no statement of either corpus that Strict accepts and libpg_query refuses.
    #[test]
    fn the_dangerous_bucket_is_empty_on_both_tags() {
        for r in [run(TAG_17), run(TAG_18)] {
            let d: Vec<String> = r
                .dangerous()
                .iter()
                .map(|row| {
                    format!(
                        "{} {:?} {:?}",
                        row.entry.file, row.entry.range, row.entry.head
                    )
                })
                .collect();
            assert!(d.is_empty(), "{}:\n  {}", r.summary(), d.join("\n  "));
            assert!(r.tally.supported >= 30_000, "{}", r.summary());
        }
    }

    /// SAFE-06's PostgreSQL rows (`bypass/pg.toml`, as the classifier sees them: no client
    /// flavour, the server version unknown): never a statement we accept and libpg_query
    /// refuses, and every accepted one of the same kind (`alg/11` PARSE-02 test 10).
    #[test]
    fn we_never_accept_what_libpg_rejects_on_safe06() {
        let r = safe06();
        assert!(r.tally.statements >= 130, "{}", r.summary());
        assert!(r.dangerous().is_empty(), "{}", r.summary());
        assert!(r.kind_mismatches().is_empty(), "{}", r.summary());
        assert_eq!(r.tally.we_accept_they_reject, 0, "{}", r.summary());
    }

    /// R-M5-6/E5: 100 % kind agreement over every agree-accept statement of both tags (and
    /// SAFE-06): the TOML pair, the folded sub-kind, the CTE bodies, the inner statements and
    /// every statement node at any depth. Each exception is fixed in the grammar before Task 26
    /// starts; the listing must be empty.
    #[test]
    fn kinds_agree_on_every_agree_accept_statement() {
        for r in [run(TAG_17), run(TAG_18), safe06()] {
            assert!(r.tally.kind_checked > 0, "{}", r.summary());
            assert!(
                r.kind_mismatches().is_empty(),
                "{}:\n  {}",
                r.summary(),
                r.kind_mismatches().join("\n  ")
            );
            assert_eq!(r.tally.kind_agreement_permille(), 1000, "{}", r.summary());
        }
    }

    /// Every disagreeing and every not-comparable statement is pinned (file, byte range,
    /// FNV-1a; no corpus text): a statement that moves into or out of a bucket fails, named.
    #[test]
    fn disagreement_listings_are_pinned() {
        let mut errors = Vec::new();
        for r in [run(TAG_17), run(TAG_18), safe06()] {
            if let Err(e) = check_listings(r) {
                errors.push(e);
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }

    #[test]
    fn report_shows_the_supported_denominator_and_rate_all() {
        for r in [run(TAG_17), run(TAG_18)] {
            let s = r.summary();
            let t = &r.tally;
            for want in [
                format!("supported denominator {}", t.supported),
                format!("rate_all {} per mille", t.rate_all_permille()),
                format!("rate_supported {} per mille", t.rate_supported_permille()),
                format!("{} statements", t.statements),
                r.tag.clone(),
            ] {
                assert!(s.contains(&want), "{want:?} not in {s:?}");
            }
            assert!(t.statements > t.supported && t.supported > 0, "{s}");
        }
    }

    /// C-M5-4: an input that makes libpg_query's assertion-checking build abort kills only a
    /// worker; it is recorded as such, and the inputs after it are still answered.
    #[test]
    fn an_aborting_input_is_isolated_and_recorded() {
        let texts = [
            "SELECT 1",
            "(SELECT 1 LIMIT 1) OFFSET 1",
            "SELEC 1",
            "COMMIT",
        ]
        .map(str::to_string);
        let v = oracle_verdicts(&worker(), &texts);
        assert_eq!(v.len(), 4);
        assert!(matches!(&v[0], Theirs::Accept(s) if s.len() == 1 && s[0].node == "SelectStmt"));
        if cfg!(debug_assertions) {
            assert_eq!(v[1], Theirs::Aborted, "{v:?}");
        } else {
            assert!(
                matches!(&v[1], Theirs::Accept(_) | Theirs::Aborted),
                "{v:?}"
            );
        }
        assert_eq!(v[2], Theirs::Reject);
        assert!(matches!(&v[3], Theirs::Accept(s) if s[0].node == "TransactionStmt"));
    }
}
