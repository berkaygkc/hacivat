//! M5 Task 46: editor boundary refinement (SPLIT-03 steps 4-5, R-M5-30). `alg/10` SQL-SPLIT-03's
//! test cases as goldens over the PostgreSQL oracle (libpg_query, a dev edge of this crate),
//! and the refinement's rules with scripted oracles. The MySQL/MariaDB/SQLite goldens over the
//! own Strict parser are `sql-parser`'s (`tests/seams.rs`) and `sql-testkit`'s
//! (`tests/split03_goldens.rs`): this crate cannot reach the parser.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_oracle_pg::split_check::PgSplitOracle;
use sql_split::exec_range::{CaretOrSelection, ExecPolicy, caret_statement, resolve};
use sql_split::refine::{
    DocVersion, FragmentOracle, FragmentVerdict, Refined, normalise_params, refine,
};
use sql_split::{
    AmbiguityReason, Confidence, DiagCode, DocSnapshot, Item, SplitMode, SqlDocument, StmtKey,
};
use sql_text::{TextRange, TextSize};

fn snap(d: DialectId, text: &str) -> DocSnapshot {
    SqlDocument::new(
        text.to_string(),
        DialectCtx::new(d, None),
        ClientFlavor::None,
    )
    .snapshot()
}

fn pg(text: &str) -> DocSnapshot {
    snap(DialectId::Postgres, text)
}

fn r(a: u32, b: u32) -> TextRange {
    TextRange::new(a.into(), b.into())
}

/// The refined statements' strict texts and confidences.
fn stmts<'a>(text: &'a str, refined: &Refined) -> Vec<(&'a str, Confidence)> {
    refined
        .items
        .iter()
        .filter_map(Item::statement)
        .map(|s| (&text[s.strict], s.confidence))
        .collect()
}

fn refine_pg(text: &str) -> (DocSnapshot, Refined) {
    let s = pg(text);
    let refined = refine(&s, 7, &PgSplitOracle::default());
    (s, refined)
}

/// An oracle that answers `f(fragment, pieces)` and records every question.
struct Script<F: Fn(&str, &[TextRange]) -> FragmentVerdict> {
    f: F,
    asked: RefCell<Vec<(TextSize, String, Vec<TextRange>)>>,
}

impl<F: Fn(&str, &[TextRange]) -> FragmentVerdict> Script<F> {
    fn new(f: F) -> Self {
        Script {
            f,
            asked: RefCell::new(Vec::new()),
        }
    }
}

impl<F: Fn(&str, &[TextRange]) -> FragmentVerdict> FragmentOracle for Script<F> {
    fn check(&self, at: TextSize, fragment: &str, pieces: &[TextRange]) -> FragmentVerdict {
        self.asked
            .borrow_mut()
            .push((at, fragment.to_string(), pieces.to_vec()));
        (self.f)(fragment, pieces)
    }
}

// ---- alg/10 SQL-SPLIT-03 test cases --------------------------------------------------------

#[test]
fn dbeaver_34731_is_one_statement() {
    let text = "select *\nfrom (values(random())\n   \n) as s(v)\nwhere s.v is not null\n";
    let (_, refined) = refine_pg(text);
    assert_eq!(
        stmts(text, &refined),
        [(text.trim_end(), Confidence::Exact)],
        "a blank line inside parentheses never splits"
    );
    assert!(!refined.changed);
}

#[test]
fn dbeaver_34815_is_two() {
    let text = "select *\nfrom film_actor\n\nshow search_path;";
    let (_, refined) = refine_pg(text);
    assert_eq!(
        stmts(text, &refined),
        [
            ("select *\nfrom film_actor", Confidence::Heuristic),
            ("show search_path", Confidence::Heuristic),
        ]
    );
    assert_eq!(
        refined.confirmed,
        [r(26, 30)],
        "libpg_query: whole fails, pieces parse"
    );
    assert!(refined.merged.is_empty());
}

#[test]
fn dbeaver_26843_caret_in_first_part() {
    let text = "SELECT *\nFROM foo\nWHERE 1=1;\n\nAND bar=1";
    let (_, refined) = refine_pg(text);
    let at = TextSize::from(12);
    let s = refined
        .items
        .iter()
        .filter_map(Item::statement)
        .find(|s| s.smart.contains_inclusive(at))
        .expect("a statement at the caret");
    assert_eq!(&text[s.strict], "SELECT *\nFROM foo\nWHERE 1=1");
    assert_eq!(stmts(text, &refined).len(), 2, "never merged across a `;`");
}

#[test]
fn pg_missing_semicolon_is_confirmed_by_the_oracle() {
    let text = "select * from t\n\nselect 1";
    let (s, refined) = refine_pg(text);
    assert_eq!(
        stmts(text, &refined),
        [
            ("select * from t", Confidence::Heuristic),
            ("select 1", Confidence::Heuristic),
        ]
    );
    assert_eq!(refined.confirmed, [r(17, 23)]);
    assert!(!refined.changed);
    assert_eq!(refined.items, s.editor_split().items, "the split stands");
    assert_eq!(
        refined.diagnostics,
        s.editor_split().diagnostics,
        "and its hint"
    );
}

#[test]
fn pg_whole_parses_merges_back() {
    // The plan's two texts: the splitter already keeps both whole (D-05 and its head rules),
    // and refinement keeps them so.
    for text in [
        "select a,\n\n b from t",
        "WITH x AS (SELECT 1)\n\nSELECT * FROM x",
    ] {
        let (_, refined) = refine_pg(text);
        assert_eq!(
            stmts(text, &refined),
            [(text, Confidence::Exact)],
            "{text:?}"
        );
    }
    // Cut by the splitter (its head rules continue one start word, not two), whole by the
    // oracle: merged back, still `Heuristic` (execution keeps the boundary uncertain).
    for (text, cut) in [
        (
            "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x",
            r(37, 43),
        ),
        (
            "WITH a AS (SELECT 1)\nINSERT INTO t\nSELECT * FROM a",
            r(35, 41),
        ),
        ("EXPLAIN\nINSERT INTO t\nSELECT 1", r(22, 28)),
        (
            "CREATE VIEW v AS\nWITH x AS (SELECT 1)\nSELECT * FROM x",
            r(38, 44),
        ),
        (
            "CREATE SCHEMA s\nCREATE TABLE a (x int)\nCREATE TABLE b (y int)",
            r(39, 45),
        ),
    ] {
        let (s, refined) = refine_pg(text);
        assert_eq!(s.editor_split().statements().count(), 2, "{text:?} is cut");
        assert_eq!(
            stmts(text, &refined),
            [(text, Confidence::Heuristic)],
            "{text:?}"
        );
        assert_eq!(refined.merged, [cut], "{text:?}");
        assert!(refined.changed);
        assert!(
            refined
                .diagnostics
                .iter()
                .all(|d| d.code != DiagCode::MissingSemicolonSuspected),
            "{text:?}: no missing-`;` hint where the whole parses"
        );
        let merged = refined.items[0].statement().copied().unwrap();
        assert_eq!(merged.smart, r(0, u32::try_from(text.len()).unwrap()));
        assert_eq!(
            merged.key,
            StmtKey::of(s.ctx(), None, text),
            "{text:?}: the merged text's key"
        );
        let exec = s.execution_split().statements().next().copied().unwrap();
        assert_eq!(
            (merged.strict, merged.key, merged.confidence),
            (exec.strict, exec.key, exec.confidence),
            "{text:?}: the merged item is the execution statement"
        );
    }
}

#[test]
fn split_pg_10_editor_two_execution_ambiguous() {
    let text = "SELECT 1\nSELECT 2";
    let (s, refined) = refine_pg(text);
    assert_eq!(
        stmts(text, &refined),
        [
            ("SELECT 1", Confidence::Heuristic),
            ("SELECT 2", Confidence::Heuristic),
        ]
    );
    assert_eq!(refined.confirmed, [r(9, 15)]);
    let exec = s.execution_split();
    assert_eq!(exec.statements().count(), 1);
    assert_eq!(
        exec.runnable().count(),
        0,
        "execution: ambiguous, never runnable"
    );
    assert!(
        exec.ambiguous
            .iter()
            .any(|a| a.reason == AmbiguityReason::MissingSemicolon && a.at == r(9, 15))
    );
}

#[test]
fn named_params_are_normalised_before_libpg_query() {
    let ctx = DialectCtx::new(DialectId::Postgres, None);
    assert_eq!(normalise_params("$name", &ctx).text, "$1");
    // Fix round 1 (m3): `:name` and psql's quoted forms are libpg_query's to normalise (it
    // tells them from array slices), so they are left as written here.
    assert_eq!(
        normalise_params("select :a, :'b', $c, ':d', $1 from t", &ctx).text,
        "select :a, :'b', $1, ':d', $1 from t"
    );
    assert_eq!(
        normalise_params("select arr[1:n], arr[:n] from t", &ctx).text,
        "select arr[1:n], arr[:n] from t"
    );
    assert_eq!(normalise_params("select :{?v}", &ctx).text, "select $1");
    assert_eq!(
        normalise_params("select x$name", &ctx).text,
        "select x$name",
        "a `$` inside a word is the word's"
    );
    let mysql = DialectCtx::new(DialectId::MySql, None);
    assert_eq!(
        normalise_params("select :id, @v", &mysql).text,
        "select ?, @v"
    );

    // The oracle reads the normalised fragment, with the pieces moved accordingly.
    let text = "select * from t where id = :id\n\nselect $name";
    let s = pg(text);
    let script = Script::new(|_, _| FragmentVerdict::Neither);
    refine(&s, 0, &script);
    let asked = script.asked.borrow();
    assert_eq!(
        asked[0],
        (
            TextSize::from(0),
            "select * from t where id = :id\n\nselect $1".to_string(),
            vec![r(0, 30), r(32, 41)]
        )
    );
    // libpg_query confirms the split only on the normalised text (`select $name` alone is a
    // syntax error: a lone `$`).
    let (_, refined) = refine_pg(text);
    assert_eq!(refined.confirmed, [r(32, 38)]);
    // An array slice stays a slice: the whole fails, both pieces parse.
    let (_, refined) = refine_pg("select arr[1:n] from t\n\nselect 1");
    assert_eq!(refined.confirmed, [r(24, 30)]);
}

/// Fix round 1 (m5): a run with a client command between its lines is not SQL to any oracle.
#[test]
fn a_run_holding_a_client_command_is_never_refined() {
    let text = "select * from t\n\\echo hi\nselect 1";
    let s = SqlDocument::new(
        text.to_string(),
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::Psql,
    )
    .snapshot();
    let split = s.editor_split();
    assert!(!split.client.is_empty(), "a psql command");
    assert!(
        split
            .diagnostics
            .iter()
            .any(|d| d.code == DiagCode::MissingSemicolonSuspected),
        "a cut across it"
    );
    let script = Script::new(|_, _| FragmentVerdict::WholeParses);
    let refined = refine(&s, 0, &script);
    assert!(script.asked.borrow().is_empty());
    assert_eq!(refined.items, split.items);
}

#[test]
fn unavailable_oracle_keeps_the_heuristic_split() {
    for text in [
        "select * from t\n\nselect 1",
        "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x",
        "EXPLAIN\nWITH x AS (SELECT 1)\nSELECT * FROM x\nSELECT 2",
    ] {
        let s = pg(text);
        let unavailable = Script::new(|_, _| FragmentVerdict::Unavailable);
        let refined = refine(&s, 3, &unavailable);
        assert_eq!(refined.items, s.editor_split().items, "{text:?}");
        assert_eq!(refined.diagnostics, s.editor_split().diagnostics);
        assert!(!refined.changed && refined.confirmed.is_empty() && refined.merged.is_empty());
        // A stale document version: libpg_query is never asked, the split stays.
        let current = Arc::new(AtomicU64::new(4));
        let stale = PgSplitOracle::new(
            1,
            DocVersion {
                current,
                version: 3,
            },
        );
        let refined = refine(&s, 3, &stale);
        assert_eq!(refined.items, s.editor_split().items, "{text:?}");
        assert!(refined.confirmed.is_empty() && refined.merged.is_empty());
    }
}

#[test]
fn execution_mode_items_are_unchanged_by_refinement() {
    for text in [
        "select * from t\n\nselect 1",
        "SELECT 1\nSELECT 2",
        "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x",
        "EXPLAIN\nWITH x AS (SELECT 1)\nSELECT * FROM x\nSELECT 2;\nselect 3",
    ] {
        let s = pg(text);
        let before = s.execution_split().clone();
        for oracle in [
            &PgSplitOracle::default() as &dyn FragmentOracle,
            &Script::new(|_, _| FragmentVerdict::WholeParses),
            &Script::new(|_, _| FragmentVerdict::WholeFailsPiecesParse),
        ] {
            let refined = refine(&s, 0, oracle);
            assert_eq!(s.execution_split(), &before, "{text:?}");
            // Every refined statement that holds an uncertain boundary is still `Heuristic`,
            // and execution never runs it.
            for st in refined.items.iter().filter_map(Item::statement) {
                if before.ambiguities_in(st.strict).next().is_some() {
                    assert_eq!(st.confidence, Confidence::Heuristic, "{text:?}");
                    assert!(!before.runnable().any(|x| x.strict == st.strict));
                }
            }
        }
        assert!(
            before
                .ambiguous
                .iter()
                .any(|a| a.reason == AmbiguityReason::MissingSemicolon),
            "{text:?}: Run still asks"
        );
    }
}

/// v3 (M4-12): refined items never reach `exec_preview`, the same-frame copy or
/// `caret_statement`. Refinement is a pure function of a snapshot: whatever it answers, every
/// caret resolves as before, in both modes.
#[test]
fn refined_items_never_reach_the_preview_or_the_fast_copy() {
    let text = "INSERT INTO t\n\nWITH x AS (SELECT 1)\n\nSELECT * FROM x\nselect 2;\nselect 3";
    let s = pg(text);
    let at = |c: usize| {
        [CaretOrSelection::Caret(TextSize::from(
            u32::try_from(c).unwrap(),
        ))]
    };
    let policy = ExecPolicy::default();
    let ask = |c: usize| {
        (
            resolve(&s, &at(c), &policy, SplitMode::Execution, None, None),
            resolve(&s, &at(c), &policy, SplitMode::Editor, None, None),
            caret_statement(&s, TextSize::from(u32::try_from(c).unwrap())),
        )
    };
    let before: Vec<_> = (0..=text.len()).map(ask).collect();
    let editor = s.editor_split().clone();
    let merging = Script::new(|_, _| FragmentVerdict::WholeParses);
    let refined = refine(&s, 0, &merging);
    assert!(
        refined.changed,
        "the refinement does change the editor items"
    );
    assert_ne!(refined.items, editor.items);
    let after: Vec<_> = (0..=text.len()).map(ask).collect();
    assert_eq!(before, after);
    assert_eq!(
        s.editor_split(),
        &editor,
        "the snapshot's own split is untouched"
    );
}

// ---- the refinement's rules --------------------------------------------------------------

#[test]
fn a_run_of_more_than_two_pieces_is_judged_by_its_parts() {
    let text = "EXPLAIN\nWITH x AS (SELECT 1)\nSELECT * FROM x\nSELECT 2";
    let (s, refined) = refine_pg(text);
    assert_eq!(s.editor_split().statements().count(), 3);
    assert_eq!(
        stmts(text, &refined),
        [
            (
                "EXPLAIN\nWITH x AS (SELECT 1)\nSELECT * FROM x",
                Confidence::Heuristic
            ),
            ("SELECT 2", Confidence::Heuristic),
        ]
    );
    assert_eq!(refined.merged, [r(29, 35)]);
    assert_eq!(refined.confirmed, [r(45, 51)]);
}

#[test]
fn neither_keeps_the_provisional_split_unconfirmed() {
    // The second piece is being typed: the whole fails and so does a piece.
    let text = "select * from t\n\nselect 1 from";
    let (s, refined) = refine_pg(text);
    assert_eq!(refined.items, s.editor_split().items);
    assert!(refined.confirmed.is_empty() && refined.merged.is_empty());
}

#[test]
fn the_stability_rule_items_are_never_joined() {
    // After an unterminated quote the rest is split again provisionally: no oracle joins
    // across that boundary, whatever it says.
    let text = "select 1\nselect 'abc\nselect 2";
    let s = pg(text);
    let merging = Script::new(|_, _| FragmentVerdict::WholeParses);
    let refined = refine(&s, 0, &merging);
    let asked = merging.asked.borrow();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, "select 1\nselect 'abc");
    assert_eq!(
        stmts(text, &refined),
        [
            ("select 1\nselect 'abc", Confidence::Heuristic),
            ("select 2", Confidence::Heuristic),
        ]
    );
}

#[test]
fn a_refinement_applies_only_at_its_version() {
    let s = pg("select * from t\n\nselect 1");
    let refined = refine(&s, 41, &PgSplitOracle::default());
    assert_eq!(refined.version, 41);
    assert!(
        refined.clone().if_current(42).is_none(),
        "the document moved on"
    );
    assert_eq!(refined.clone().if_current(41), Some(refined));
}

#[test]
fn statements_without_a_cut_are_never_asked_about() {
    let text = "select 1;\nselect a,\n\n b from t;\n\nshow x";
    let s = pg(text);
    let script = Script::new(|_, _| FragmentVerdict::WholeParses);
    let refined = refine(&s, 0, &script);
    assert!(script.asked.borrow().is_empty());
    assert_eq!(refined.items, s.editor_split().items);
}

#[test]
fn a_long_run_is_judged_whole_only() {
    let text = (0..10)
        .map(|i| format!("select {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let s = pg(&text);
    assert_eq!(s.editor_split().statements().count(), 10);
    // Fix round 1 (m6): more than eight pieces are only asked whether they parse whole (one
    // parse, never one per piece): not merged, not confirmed.
    let (_, refined) = refine_pg(&text);
    assert_eq!(refined.items, s.editor_split().items);
    assert!(refined.confirmed.is_empty());
    let script = Script::new(|_, _| FragmentVerdict::Neither);
    refine(&s, 0, &script);
    let asked = script.asked.borrow();
    assert_eq!(asked.len(), 1, "no checks by parts past 8 pieces");
    assert_eq!(
        asked[0].2,
        [r(0, u32::try_from(text.len()).unwrap())],
        "the whole only"
    );
    drop(asked);
    let merging = Script::new(|_, _| FragmentVerdict::WholeParses);
    assert!(
        refine(&s, 0, &merging).changed,
        "merged when the whole parses"
    );
    // Three pieces over 64 KiB: judged whole only too.
    let big = format!(
        "select 1\nselect '{}'\nselect 3",
        "x".repeat(sql_split::refine::MAX_PARTS_BYTES)
    );
    let s = pg(&big);
    assert_eq!(s.editor_split().statements().count(), 3);
    let script = Script::new(|_, _| FragmentVerdict::Neither);
    refine(&s, 0, &script);
    assert_eq!(
        script.asked.borrow().len(),
        1,
        "no checks by parts past 64 KiB"
    );
    let script = Script::new(|_, _| FragmentVerdict::Neither);
    refine(&pg("select 1\nselect 2\nselect 3"), 0, &script);
    assert_eq!(
        script.asked.borrow().len(),
        6,
        "the whole, then 2 + 3 segments"
    );
}
