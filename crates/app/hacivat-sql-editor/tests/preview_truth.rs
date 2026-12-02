//! The Run preview tells the truth (UI-EDIT-21; R-M3-8, R-M3-24; Task 24): it answers only at
//! exactly the editor's version, shows a range as runnable only when Run sends exactly that
//! range, and draws everything Run refuses as uncertain.

mod support;

use std::cell::Cell;
use std::rc::Rc;

use gpui::TestAppContext;
use hacivat_sql_editor::{exec_points, preview_of, statement_spans};
// ## m3b-t24-exec-ui (named exception)
use hacivat_sql_editor::{InsideChoice, RunPolicy, preview_with, run_policy};
use hacivat_ui_editor::{
    Confidence, DocContext, ExecAction, ExecAt, LanguageService, PreviewState, Tier,
};
use proptest::prelude::*;
use smallvec::smallvec;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_split::exec_range::SelectionPolicy;
use sql_split::exec_range::{
    CandidateKind, CaretOrSelection, ExecPolicy, InsidePolicy, RangeResolution, TextRange,
    TextSize, UnitKind, UnitSpan, resolve,
};
use sql_split::{SplitMode, SqlDocument};
use support::{DOC, Doc, caret, mysql, pg, selection};
// ## m4b-demofix-6 (F13)
use hacivat_ui_editor::preview::holds_at;

// ## m4b-demofix-6 fix round 2 (R-DF-11): a document under the same-frame cap answers its
// current version before the worker's analysis lands (from the UI-thread copy), the same
// answer; another version still never.
#[gpui::test]
fn stale_snapshot_never_yields_a_preview(cx: &mut TestAppContext) {
    let mut d = Doc::open(cx, "SELECT 1;\nSELECT 2;", Some(pg()));
    let early = d.preview(&caret(3), ExecAction::Execute1);
    assert!(early.is_some(), "the same-frame copy, before any analysis");
    cx.run_until_parked();
    assert_eq!(
        d.preview(&caret(3), ExecAction::Execute1),
        early,
        "the worker's analysis answers the same"
    );
    d.edit(cx, 0..0, "\n");
    let early = d.preview(&caret(3), ExecAction::Execute1);
    assert!(
        early.is_some(),
        "the copy is at the new version, the analysis behind"
    );
    let v = d.version();
    for wrong in [v.wrapping_sub(1), v + 1, 7] {
        assert!(
            d.svc
                .exec_preview(DOC, wrong, &caret(3), ExecAction::Execute1)
                .is_none()
        );
    }
    cx.run_until_parked();
    let p = d.preview(&caret(3), ExecAction::Execute1).expect("current");
    assert_eq!(
        Some(&p),
        early.as_ref(),
        "the same answer once the analysis lands"
    );
    assert_eq!(p.state, PreviewState::AskPreselected);
    assert_eq!(d.texts(&p), ["SELECT 1"]);
}

/// D-011: one candidate runs directly, so the preview is `Units`, not a chooser.
#[gpui::test]
fn single_candidate_preview_is_units(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "-- title\nSELECT 1;", pg());
    let p = d.preview(&caret(12), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::Units);
    assert_eq!(d.texts(&p), ["SELECT 1"], "no terminator, no title comment");
}

#[gpui::test]
fn ask_previews_the_preselected_candidate(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1;\nSELECT 2;", pg());
    let p = d.preview(&caret(13), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::AskPreselected);
    assert_eq!(d.texts(&p), ["SELECT 2"]);
    // The console's remembered kind is where the chooser opens, so the preview follows it.
    cx.update(|cx| {
        d.svc
            .set_remembered_kind(DOC, Some(CandidateKind::WholeScript), cx)
    });
    let p = d.preview(&caret(13), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::AskPreselected);
    assert_eq!(d.texts(&p), ["SELECT 1", "SELECT 2"]);
}

/// Counts the notifier's calls (the editor's repaint and band refresh).
fn counting(d: &Doc) -> Rc<Cell<u32>> {
    let n = Rc::new(Cell::new(0));
    let seen = n.clone();
    d.svc.on_update(
        DOC,
        Rc::new(move |_: &mut gpui::App| seen.set(seen.get() + 1)),
    );
    n
}

/// A new SQL context tells the editor at once (deferred, never re-entrant), and the answer
/// drawn under the old context is gone: ## m4b-demofix-6 fix round 2 (R-DF-11) the preview is
/// the new context's at once (the same-frame copy is rebuilt under it), the one its analysis
/// gives when it lands.
#[gpui::test]
fn a_context_change_notifies_and_no_old_answer_survives(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1;", pg());
    let calls = counting(&d);
    assert_eq!(
        d.preview(&caret(2), ExecAction::Execute1).unwrap().state,
        PreviewState::Units
    );
    let (ctx, flavor) = mysql();
    cx.update(|cx| {
        d.svc.set_sql_context(DOC, ctx, flavor, cx);
        assert_eq!(calls.get(), 0, "never notified inside the call");
    });
    assert_eq!(calls.get(), 1, "notified once the update ends");
    let early = d.preview(&caret(2), ExecAction::Execute1);
    let mysql_doc = SqlDocument::new("SELECT 1;".to_owned(), ctx, flavor).snapshot();
    assert_eq!(
        early,
        Some(preview_of(
            &mysql_doc,
            &caret(2),
            ExecAction::Execute1,
            true,
            None
        )),
        "the new context's answer"
    );
    cx.run_until_parked();
    assert_eq!(calls.get(), 2, "and again when the new analysis lands");
    assert_eq!(d.preview(&caret(2), ExecAction::Execute1), early);
    // The same context again changes nothing and tells nobody.
    cx.update(|cx| d.svc.set_sql_context(DOC, ctx, flavor, cx));
    cx.run_until_parked();
    assert_eq!(calls.get(), 2);
    assert!(d.preview(&caret(2), ExecAction::Execute1).is_some());
}

/// The chooser's remembered kind moves the preselected candidate, and the editor is told.
#[gpui::test]
fn a_remembered_kind_change_notifies_and_moves_the_preselection(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1;\nSELECT 2;", pg());
    let calls = counting(&d);
    let p = d.preview(&caret(13), ExecAction::Execute1).unwrap();
    assert_eq!(d.texts(&p), ["SELECT 2"]);
    cx.update(|cx| {
        d.svc
            .set_remembered_kind(DOC, Some(CandidateKind::WholeScript), cx)
    });
    assert_eq!(calls.get(), 1);
    let p = d.preview(&caret(13), ExecAction::Execute1).unwrap();
    assert_eq!(d.texts(&p), ["SELECT 1", "SELECT 2"]);
    cx.update(|cx| {
        d.svc
            .set_remembered_kind(DOC, Some(CandidateKind::WholeScript), cx)
    });
    assert_eq!(calls.get(), 1, "unchanged: no notification");
}

/// A long text for the selection tests: `n` statements of about 50 bytes.
fn long_text(n: usize) -> String {
    (0..n)
        .map(|i| format!("SELECT {i}, 'müşteri' FROM orders WHERE id = {i};\n"))
        .collect()
}

/// I1 (R-M3-22): a selection longer than the synchronous limit is never lexed on the UI thread.
/// Its preview is `None` at first, computed by the document's worker, then served from the
/// cache for exactly that version, context, place, action and remembered kind.
#[gpui::test]
fn a_large_selection_is_previewed_off_the_ui_thread(cx: &mut TestAppContext) {
    let text = long_text(3_000);
    assert!(text.len() > hacivat_sql_editor::SYNC_SELECTION_LIMIT);
    let mut d = Doc::analysed(cx, &text, pg());
    let calls = counting(&d);
    let all = selection(0..text.len());
    let analyses = d.svc.analyses();
    assert!(
        d.preview(&all, ExecAction::Execute1).is_none(),
        "not on the UI thread"
    );
    assert_eq!(calls.get(), 0);
    cx.run_until_parked();
    assert_eq!(calls.get(), 1, "the editor is told when it lands");
    assert_eq!(d.svc.analyses(), analyses, "no re-analysis for a preview");
    let p = d
        .preview(&all, ExecAction::Execute1)
        .expect("computed by the worker");
    let doc = d.svc.doc_snapshot(DOC, d.version()).unwrap();
    assert_eq!(p, preview_of(&doc, &all, ExecAction::Execute1, true, None));
    assert_eq!((p.state, p.ranges.len()), (PreviewState::Units, 3_000));

    // Another action or remembered kind is another question.
    assert!(d.preview(&all, ExecAction::Execute3).is_none());
    cx.run_until_parked();
    assert!(d.preview(&all, ExecAction::Execute3).is_some());

    // Offline, the cached answer is drawn neutral.
    let offline = DocContext {
        connected: false,
        tier: Tier::Full,
    };
    cx.update(|cx| d.svc.set_context(DOC, offline, cx));
    let p = d.preview(&all, ExecAction::Execute3).unwrap();
    assert_eq!(p.state, PreviewState::NoConnection);
    cx.update(|cx| d.svc.set_context(DOC, support::connected(), cx));

    // An edit makes it stale.
    d.edit(cx, 0..0, " ");
    let all = selection(0..text.len() + 1);
    assert!(d.preview(&all, ExecAction::Execute1).is_none());
    cx.run_until_parked();
    // The new analysis landed; the question goes to the worker again.
    assert!(d.preview(&all, ExecAction::Execute1).is_none());
    cx.run_until_parked();
    assert!(d.preview(&all, ExecAction::Execute1).is_some());

    // A small selection still answers at once.
    let small = selection(1..60);
    assert!(d.preview(&small, ExecAction::Execute1).is_some());
}

#[gpui::test]
fn run_2_and_run_3_use_their_policies(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1;\nSELECT 2;", pg());
    let p = d.preview(&caret(13), ExecAction::Execute2).unwrap();
    assert_eq!(
        (p.state, d.texts(&p)),
        (PreviewState::Units, vec!["SELECT 2".into()])
    );
    let p = d.preview(&caret(13), ExecAction::Execute3).unwrap();
    assert_eq!(p.state, PreviewState::Units);
    assert_eq!(d.texts(&p), ["SELECT 1", "SELECT 2"]);
    let p = d.preview(&caret(9), ExecAction::Execute2).unwrap();
    assert_eq!(
        d.texts(&p),
        ["SELECT 1"],
        "a caret after `;` means that statement"
    );
}

#[gpui::test]
fn a_selection_previews_its_units_or_is_uncertain(cx: &mut TestAppContext) {
    let text = "SELECT 1; SELECT 'a;b'; SELECT 3;";
    let d = Doc::analysed(cx, text, pg());
    let p = d
        .preview(&selection(0..text.len()), ExecAction::Execute1)
        .unwrap();
    assert_eq!(p.state, PreviewState::Units);
    assert_eq!(d.texts(&p), ["SELECT 1", "SELECT 'a;b'", "SELECT 3"]);
    // Starting inside the string: the server would read its rest as code.
    let inside = text.find("a;b").unwrap() + 2;
    let p = d
        .preview(&selection(inside..text.len()), ExecAction::Execute1)
        .unwrap();
    assert_eq!(p.state, PreviewState::Uncertain);
    let nothing = d.preview(&selection(9..10), ExecAction::Execute1).unwrap();
    assert_eq!(nothing.state, PreviewState::Nothing);
    assert!(nothing.ranges.is_empty());
}

/// R-M3-24: a heuristic boundary is drawn uncertain, never as a range Run sends.
#[gpui::test]
fn heuristic_boundary_previews_uncertain(cx: &mut TestAppContext) {
    // A `;` inside an executable comment.
    let d = Doc::analysed(cx, "SELECT /*! ; */ 1;", mysql());
    let p = d.preview(&caret(2), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::Uncertain);
    assert!(!p.ranges.is_empty(), "the uncertain range is drawn");

    // The editor's missing-semicolon guess.
    let d = Doc::analysed(cx, "SELECT 1\nSELECT 2;", pg());
    let p = d.preview(&caret(2), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::Uncertain);

    // An unterminated string after a good statement: the statement still runs; the tail and
    // the whole script do not.
    let d = Doc::analysed(cx, "SELECT 1;\nSELECT 'x", pg());
    assert_eq!(
        d.preview(&caret(2), ExecAction::Execute1).unwrap().state,
        PreviewState::Units
    );
    assert_eq!(
        d.preview(&caret(14), ExecAction::Execute1).unwrap().state,
        PreviewState::Uncertain
    );
    assert_eq!(
        d.preview(&caret(2), ExecAction::Execute3).unwrap().state,
        PreviewState::Uncertain
    );
}

/// What M3a does not send is never drawn as runnable: a client command Hacivat does not run,
/// and `COPY … FROM STDIN`.
#[gpui::test]
fn unsupported_commands_and_copy_never_preview_as_runnable(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "\\echo hi\nSELECT 1;", pg());
    let p = d.preview(&caret(2), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::Uncertain);
    assert_eq!(d.texts(&p), ["\\echo hi"]);
    let p = d.preview(&caret(12), ExecAction::Execute3).unwrap();
    assert_eq!(
        p.state,
        PreviewState::Uncertain,
        "the script spans the command"
    );

    let d = Doc::analysed(cx, "COPY t FROM STDIN;\n1\n\\.\n", pg());
    let p = d.preview(&caret(2), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::Uncertain);
    assert_eq!(d.texts(&p), ["COPY t FROM STDIN"]);
}

#[gpui::test]
fn a_disconnected_console_previews_no_connection(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1;", pg());
    let offline = DocContext {
        connected: false,
        tier: Tier::Full,
    };
    cx.update(|cx| d.svc.set_context(DOC, offline, cx));
    let p = d.preview(&caret(2), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::NoConnection);
    assert_eq!(d.texts(&p), ["SELECT 1"], "the same geometry, neutral");

    // Before the console's SQL context is known: no preview while connected (the dialect
    // decides the split), `NoConnection` while disconnected.
    let d = Doc::open(cx, "SELECT 1;", None);
    cx.run_until_parked();
    assert!(d.preview(&caret(2), ExecAction::Execute1).is_none());
    cx.update(|cx| d.svc.set_context(DOC, offline, cx));
    let p = d.preview(&caret(2), ExecAction::Execute1).unwrap();
    assert_eq!(p.state, PreviewState::NoConnection);
}

// -------------------------------------------------------------------------------------------
// Statements (the gutter's spans)

/// `(strict text, confidence)` of the statements in view of `r` at the editor's version.
fn statements(d: &Doc, r: std::ops::Range<usize>) -> Vec<(String, Confidence)> {
    let text = d.text();
    d.svc
        .statements(DOC, d.version(), r)
        .iter()
        .map(|s| (text[s.strict.clone()].to_owned(), s.confidence))
        .collect()
}

/// A statement is `Exact` only where Run would send it as it is.
#[gpui::test]
fn statements_are_exact_only_where_run_sends_them(cx: &mut TestAppContext) {
    let text = "SELECT 1;\nSELECT 2\nSELECT 3;";
    let d = Doc::analysed(cx, text, pg());
    let all = statements(&d, 0..text.len());
    assert_eq!(all[0], ("SELECT 1".into(), Confidence::Exact));
    assert!(
        all[1..].iter().all(|(_, c)| *c == Confidence::Heuristic),
        "{all:?}"
    );
    // Only the statements in view.
    assert_eq!(
        statements(&d, 0..4),
        [("SELECT 1".into(), Confidence::Exact)]
    );
    let s = &d.svc.statements(DOC, d.version(), 0..4)[0];
    assert_eq!((s.smart.clone(), s.header), (0..9, 0));

    let d = Doc::analysed(cx, "SELECT /*! ; */ 1;\nSELECT 2;", mysql());
    let all = statements(&d, 0..30);
    assert_eq!(all[0].1, Confidence::Heuristic, "{all:?}");
    assert_eq!(all.last().unwrap(), &("SELECT 2".into(), Confidence::Exact));
}

/// When the editor is ahead, statements are mapped through the changes as containers, and every
/// one from the earliest change on is `Heuristic` until the next analysis.
#[gpui::test]
fn statements_are_rebased_and_touched_ones_turn_heuristic(cx: &mut TestAppContext) {
    let mut d = Doc::analysed(cx, "SELECT 1;\n\nSELECT 2;", pg());
    d.edit(cx, 0..0, "  ");
    let all = statements(&d, 0..d.text().len());
    assert_eq!(
        all,
        [
            ("  SELECT 1".into(), Confidence::Heuristic),
            ("SELECT 2".into(), Confidence::Heuristic)
        ],
        "an insertion at the edge grows the first statement; it and every later one are marked"
    );
    d.edit(cx, 16..16, "X");
    assert_eq!(d.text(), "  SELECT 1;\n\nSELXECT 2;");
    let all = statements(&d, 0..d.text().len());
    assert_eq!(all[1], ("SELXECT 2".into(), Confidence::Heuristic));
    cx.run_until_parked();
    let all = statements(&d, 0..d.text().len());
    assert_eq!(
        all,
        [
            ("SELECT 1".into(), Confidence::Exact),
            ("SELXECT 2".into(), Confidence::Exact)
        ]
    );

    // A new SQL context: nothing is certain until it is analysed.
    let (ctx, flavor) = mysql();
    cx.update(|cx| d.svc.set_sql_context(DOC, ctx, flavor, cx));
    let all = statements(&d, 0..d.text().len());
    assert!(
        all.iter().all(|(_, c)| *c == Confidence::Heuristic),
        "{all:?}"
    );
    cx.run_until_parked();
    let all = statements(&d, 0..d.text().len());
    assert!(all.iter().all(|(_, c)| *c == Confidence::Exact), "{all:?}");

    // Older than the changes known: nothing rather than a wrong range.
    for _ in 0..300 {
        d.edit(cx, 0..0, " ");
    }
    assert!(statements(&d, 0..d.text().len()).is_empty());
}

/// Lexer state flows forward: a quote typed above untouched statements may turn them into
/// string text, so none of them stays `Exact` until the next analysis (review M2).
#[gpui::test]
fn an_edit_above_demotes_every_later_statement(cx: &mut TestAppContext) {
    let mut d = Doc::analysed(cx, "SELECT 1;\n\nSELECT 2;\n\nSELECT 3;", pg());
    d.edit(cx, 10..10, "'");
    let all = statements(&d, 0..d.text().len());
    assert_eq!(
        all[0],
        ("SELECT 1".into(), Confidence::Exact),
        "before the edit"
    );
    assert!(
        all[1..].iter().all(|(_, c)| *c == Confidence::Heuristic),
        "{all:?}"
    );
    assert_eq!(all.len(), 3);
}

// -------------------------------------------------------------------------------------------
// The truth property (R-M3-8)

/// Pieces of scripts per dialect, chosen to make every kind of boundary: certain statements,
/// quotes holding `;`, unterminated constructs, executable comments, client commands, `COPY`
/// data, blocks and missing semicolons.
fn pieces(id: DialectId) -> &'static [&'static str] {
    match id {
        DialectId::Postgres => &[
            "SELECT 1;",
            "SELECT 'a;b';",
            "SELECT $$ x; y $$;",
            "\nSELECT 2\n",
            "-- c ;\n",
            "/* x; */",
            "SELECT \"q;\" FROM t;",
            "COPY t FROM STDIN;\na\tb\n\\.\n",
            "\\set x 1\n",
            "\\echo hi\n",
            "BEGIN;",
            "END;",
            "SELECT E'\\';';",
            "'",
            "$$",
            "(",
            ")",
            ";",
            " ",
            "\n\n",
            "CREATE FUNCTION f() RETURNS int AS $f$ SELECT 1; $f$ LANGUAGE sql;",
            "WITH a AS (SELECT 1) SELECT * FROM a;",
            "müşteri",
            "/*",
            "BEGIN ",
            "CASE WHEN x THEN 1 END",
            "END ",
            // ## m4b-demofix-6 fix round 1 (M7)
            "\t",
            "\r\n",
            "\r",
        ],
        DialectId::MySql => &[
            "SELECT 1;",
            "/*!50000 SELECT 2 */;",
            "SELECT /*! ; */ 1;",
            "DELIMITER $$\n",
            "DELIMITER ;\n",
            "CREATE PROCEDURE p() BEGIN SELECT 1; END$$\n",
            "SELECT `a;b`;",
            "# c\n",
            "SELECT 'x\\';y';",
            "\nSELECT 3\n",
            "/*",
            "BEGIN ",
            "END ",
            "'",
            ";",
            " ",
            "\n",
            // ## m4b-demofix-6 fix round 1 (M7)
            "\t",
            "\r\n",
            "\r",
        ],
        _ => &[
            "SELECT 1;",
            ".mode csv\n",
            "CREATE TRIGGER t AFTER INSERT ON x BEGIN SELECT 1; END;",
            "SELECT [a;b];",
            "SELECT 'a;b';",
            "\nSELECT 2\n",
            "'",
            ";",
            " ",
            // ## m4b-demofix-6 fix round 1 (M7)
            "\t",
            "\r\n",
            "\r",
        ],
    }
}

fn sql_docs() -> impl Strategy<Value = (DialectId, ClientFlavor, String)> {
    prop_oneof![
        Just((DialectId::Postgres, ClientFlavor::Psql)),
        Just((DialectId::MySql, ClientFlavor::MySqlCli)),
        Just((DialectId::Sqlite, ClientFlavor::Sqlite3)),
    ]
    .prop_flat_map(|(id, flavor)| {
        let n = pieces(id).len();
        proptest::collection::vec(0..n, 0..12)
            .prop_map(move |ix| (id, flavor, ix.iter().map(|&i| pieces(id)[i]).collect()))
    })
}

/// Where Run is asked, as fractions of the text: a caret, a selection, or several carets.
#[derive(Debug, Clone)]
enum At {
    Caret(u16),
    Selection(u16, u16),
    Carets(u16, u16),
}

fn carets() -> impl Strategy<Value = At> {
    prop_oneof![
        any::<u16>().prop_map(At::Caret),
        (any::<u16>(), any::<u16>()).prop_map(|(a, b)| At::Selection(a, b)),
        (any::<u16>(), any::<u16>()).prop_map(|(a, b)| At::Carets(a, b)),
    ]
}

fn offset(text: &str, f: u16) -> usize {
    let mut at = text.len() * usize::from(f) / usize::from(u16::MAX);
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The editor's `ExecAt` and the same place as `exec_range` points.
fn place(text: &str, at: &At) -> (ExecAt, Vec<CaretOrSelection>) {
    let size = |n: usize| TextSize::from(u32::try_from(n).unwrap());
    match *at {
        At::Caret(f) => {
            let c = offset(text, f);
            (
                ExecAt::Carets(smallvec![c]),
                vec![CaretOrSelection::Caret(size(c))],
            )
        }
        At::Carets(f, g) => {
            let (a, b) = (offset(text, f), offset(text, g));
            (
                ExecAt::Carets(smallvec![a, b]),
                vec![
                    CaretOrSelection::Caret(size(a)),
                    CaretOrSelection::Caret(size(b)),
                ],
            )
        }
        At::Selection(f, g) => {
            let (a, b) = (offset(text, f), offset(text, g));
            let (a, b) = (a.min(b), a.max(b));
            (
                ExecAt::Selections(smallvec![a..b]),
                vec![CaretOrSelection::Selection(TextRange::new(
                    size(a),
                    size(b),
                ))],
            )
        }
    }
}

/// Run's policy for each action (`hacivat_exec::policy_for`).
fn policy(action: ExecAction) -> ExecPolicy {
    match action {
        ExecAction::Execute1 => ExecPolicy::default(),
        ExecAction::Execute2 => ExecPolicy::largest(),
        ExecAction::Execute3 => ExecPolicy::whole_script(),
    }
}

/// Units M3a sends as they are (not `COPY … FROM STDIN`, not a verbatim selection).
// ## m3a-f1-followups: nor another streaming `COPY` (the splitter's `CopyStream`, F1-a).
fn sent(units: &[UnitSpan]) -> bool {
    units.iter().all(|u| {
        !matches!(
            u.kind,
            UnitKind::CopyIn { .. } | UnitKind::CopyStream | UnitKind::Verbatim
        )
    })
}

fn ranges(units: &[UnitSpan]) -> Vec<std::ops::Range<usize>> {
    units
        .iter()
        .map(|u| usize::from(u.range.start())..usize::from(u.range.end()))
        .collect()
}

/// One case: the preview against what execution resolves for the same place.
fn preview_matches_resolve(
    (id, flavor, text): &(DialectId, ClientFlavor, String),
    at: &At,
    remembered: Option<CandidateKind>,
) -> Result<(), TestCaseError> {
    let doc = SqlDocument::new(text.clone(), DialectCtx::new(*id, None), *flavor).snapshot();
    let (exec_at, points) = place(text, at);
    // Run converts the editor's place with the same function (review M5).
    prop_assert_eq!(exec_points(&exec_at), points.clone());
    for action in [
        ExecAction::Execute1,
        ExecAction::Execute2,
        ExecAction::Execute3,
    ] {
        let p = preview_of(&doc, &exec_at, action, true, remembered);
        let run = resolve(
            &doc,
            &points,
            &policy(action),
            SplitMode::Execution,
            None,
            remembered,
        );
        match &run {
            RangeResolution::Units(u) if sent(u) => {
                prop_assert_eq!(p.state, PreviewState::Units, "{:?}", run);
                prop_assert_eq!(p.ranges.to_vec(), ranges(u));
            }
            RangeResolution::Ask {
                candidates,
                preselect,
            } if sent(&candidates[*preselect].units) => {
                prop_assert_eq!(p.state, PreviewState::AskPreselected, "{:?}", run);
                prop_assert_eq!(p.ranges.to_vec(), ranges(&candidates[*preselect].units));
            }
            RangeResolution::NothingToRun => {
                prop_assert_eq!(p.state, PreviewState::Nothing);
                prop_assert!(p.ranges.is_empty());
            }
            // Run sends nothing: the preview never says it does.
            _ => prop_assert_eq!(p.state, PreviewState::Uncertain, "{:?}", run),
        }
        // Exact items: the editor-mode answer is the same (Task 13's agreement, through the
        // adapter's mapping).
        if matches!(p.state, PreviewState::Units | PreviewState::AskPreselected) {
            let editor = resolve(
                &doc,
                &points,
                &policy(action),
                SplitMode::Editor,
                None,
                remembered,
            );
            prop_assert_eq!(&editor, &run);
        }
        // Non-empty selections have one answer in both modes, so the preview draws a refused
        // selection from execution's answer without lexing it again.
        if let ExecAt::Selections(s) = &exec_at
            && s.iter().all(|r| !r.is_empty())
        {
            let editor = resolve(
                &doc,
                &points,
                &policy(action),
                SplitMode::Editor,
                None,
                remembered,
            );
            prop_assert_eq!(&editor, &run);
        }
        // Offline: the same geometry, never a runnable state.
        let offline = preview_of(&doc, &exec_at, action, false, remembered);
        prop_assert_eq!(offline.state, PreviewState::NoConnection);
        prop_assert_eq!(offline.ranges, p.ranges);
    }
    Ok(())
}

/// 512 cases by default; `PROPTEST_CASES` raises it for a long run.
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(512)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn preview_equals_execution_for_exact_items(doc in sql_docs(), c in carets()) {
        preview_matches_resolve(&doc, &c, None)?;
    }

    /// The gutter's `Exact` is a promise: Run at that statement sends exactly its strict range.
    #[test]
    fn exact_statement_spans_are_what_execution_runs((id, flavor, text) in sql_docs()) {
        let doc = SqlDocument::new(text.clone(), DialectCtx::new(id, None), flavor).snapshot();
        let smallest = ExecPolicy {
            inside: InsidePolicy::SmallestStatement,
            ..ExecPolicy::default()
        };
        for s in statement_spans(&doc) {
            if s.confidence != Confidence::Exact {
                continue;
            }
            // A caret inside the statement (its start may touch the one before).
            let inside = text[s.strict.clone()]
                .chars()
                .next()
                .map_or(s.strict.start, |c| s.strict.start + c.len_utf8())
                .min(s.strict.end);
            let at = [CaretOrSelection::Caret(TextSize::from(u32::try_from(inside).unwrap()))];
            let run = resolve(&doc, &at, &smallest, SplitMode::Execution, None, None);
            let RangeResolution::Units(u) = &run else {
                return Err(TestCaseError::fail(format!("{s:?} is Exact but Run answers {run:?}")));
            };
            prop_assert_eq!(ranges(u), vec![s.strict.clone()], "{:?}", s);
        }
    }

    #[test]
    fn preview_follows_the_remembered_kind(
        doc in sql_docs(),
        c in carets(),
        kind in prop_oneof![
            Just(CandidateKind::Statement),
            Just(CandidateKind::FromCaret),
            Just(CandidateKind::WholeScript),
        ],
    ) {
        preview_matches_resolve(&doc, &c, Some(kind))?;
    }
}

// ## m3a-f1-followups
/// Follow-up F1-a: the preview reads a `COPY` from the splitter's kinds, as Run does. `)COPY`
/// is no `COPY` (the server rejects it as a syntax error), so it is drawn as the statement Run
/// sends; a streaming `COPY` the splitter names is uncertain, whatever its rows.
#[gpui::test]
fn the_preview_reads_copy_from_the_splitter(cx: &mut TestAppContext) {
    let text = "SELECT 1;)COPY t FROM STDIN;\na\tb\n\\.\nSELECT 1;";
    let d = Doc::analysed(cx, text, pg());
    let p = d.preview(&caret(10), ExecAction::Execute2).unwrap();
    assert_eq!(p.state, PreviewState::Units);
    assert_eq!(d.texts(&p), [")COPY t FROM STDIN"]);
    // Its "rows" are never drawn as runnable (the `\.` line is a client command).
    let p = d.preview(&caret(30), ExecAction::Execute2).unwrap();
    assert_eq!(p.state, PreviewState::Uncertain);

    for text in ["COPY t TO STDOUT;", "/* c */ COPY t FROM STDIN"] {
        let d = Doc::analysed(cx, text, pg());
        let p = d.preview(&caret(10), ExecAction::Execute1).unwrap();
        assert_eq!(p.state, PreviewState::Uncertain, "{text}");
    }
}

// ## m3a-f1-followups
/// Follow-up F1-a, the second failing input Task 32's run found (its proptest `cc` line was not
/// handed over, so the input is pinned here as it shrank): `)COPY t FROM STDIN;` at the text's
/// start, caret 0, remembered kind Statement. The preview said Uncertain where execution sends
/// the one statement `0..18`.
#[test]
fn a_leading_paren_copy_previews_what_execution_sends() {
    let doc = (
        DialectId::Postgres,
        ClientFlavor::Psql,
        ")COPY t FROM STDIN;\na\tb\n\\.\n".to_string(),
    );
    for remembered in [Some(CandidateKind::Statement), None] {
        preview_matches_resolve(&doc, &At::Caret(0), remembered)
            .unwrap_or_else(|e| panic!("{remembered:?}: {e}"));
    }
    let snap = SqlDocument::new(doc.2.clone(), DialectCtx::new(doc.0, None), doc.1).snapshot();
    let p = preview_of(
        &snap,
        &ExecAt::Carets(smallvec![0]),
        ExecAction::Execute1,
        true,
        Some(CandidateKind::Statement),
    );
    assert_eq!(p.state, PreviewState::Units);
    assert_eq!(p.ranges.len(), 1);
    assert_eq!(p.ranges[0], 0..18);
}

// ## m3a-f1-followups
/// Follow-up F1-a, the third failing input the coordinator routed (its `cc` line was not
/// handed over either): `)COPY` after a comment that holds a `;`, two carets. Same mismatch:
/// T33's text-based reading took `)COPY t FROM STDIN` for a `COPY`, the splitter does not.
#[test]
fn a_paren_copy_after_a_comment_previews_what_execution_sends() {
    let doc = (
        DialectId::Postgres,
        ClientFlavor::Psql,
        "BEGIN;/* x; */)COPY t FROM STDIN;\na\tb\n\\.\n".to_string(),
    );
    for remembered in [Some(CandidateKind::Statement), None] {
        preview_matches_resolve(&doc, &At::Carets(11189, 0), remembered)
            .unwrap_or_else(|e| panic!("{remembered:?}: {e}"));
    }
}

// ## m3b-t24-exec-ui (named exception: the preview_truth rule extended to the console's run
// policy, CHOOSE-06, and to a selection run as one, R-M3-60)

/// What the console's policy sends: a verbatim selection runs as one when the policy says so,
/// as `hacivat_exec::units` sends it (`Verbatim` → one unit); `COPY` streams never.
fn sent_under(units: &[UnitSpan], as_one: bool) -> bool {
    units.iter().all(|u| match u.kind {
        UnitKind::CopyIn { .. } | UnitKind::CopyStream => false,
        UnitKind::Verbatim => as_one,
        _ => true,
    })
}

/// One case: the preview under `custom` against what execution resolves under the same
/// policy table (`run_policy`, the one Run calls).
fn preview_matches_policy(
    (id, flavor, text): &(DialectId, ClientFlavor, String),
    at: &At,
    custom: &RunPolicy,
) -> Result<(), TestCaseError> {
    let doc = SqlDocument::new(text.clone(), DialectCtx::new(*id, None), *flavor).snapshot();
    let (exec_at, points) = place(text, at);
    for action in [
        ExecAction::Execute1,
        ExecAction::Execute2,
        ExecAction::Execute3,
    ] {
        let policy = run_policy(action, custom);
        let as_one = policy.selection == SelectionPolicy::AsOne;
        let p = preview_with(&doc, &exec_at, action, true, None, custom);
        let run = resolve(&doc, &points, &policy, SplitMode::Execution, None, None);
        match &run {
            RangeResolution::Units(u) if sent_under(u, as_one) => {
                prop_assert_eq!(p.state, PreviewState::Units, "{:?}", run);
                prop_assert_eq!(p.ranges.to_vec(), ranges(u));
                // A (non-empty) selection run as one is exactly one unit; an empty one is a
                // caret.
                if as_one
                    && let ExecAt::Selections(s) = &exec_at
                    && s.iter().all(|r| !r.is_empty())
                {
                    prop_assert!(u.len() <= 1, "{:?}", u);
                }
            }
            RangeResolution::Ask {
                candidates,
                preselect,
            } if sent_under(&candidates[*preselect].units, as_one) => {
                prop_assert_eq!(p.state, PreviewState::AskPreselected, "{:?}", run);
                prop_assert_eq!(p.ranges.to_vec(), ranges(&candidates[*preselect].units));
            }
            RangeResolution::NothingToRun => {
                prop_assert_eq!(p.state, PreviewState::Nothing);
            }
            _ => prop_assert_eq!(p.state, PreviewState::Uncertain, "{:?}", run),
        }
    }
    // The default policy is M3a's: the same answers as `preview_of`.
    if *custom == RunPolicy::default() {
        for action in [ExecAction::Execute1, ExecAction::Execute3] {
            prop_assert_eq!(
                preview_with(&doc, &exec_at, action, true, None, custom),
                preview_of(&doc, &exec_at, action, true, None)
            );
        }
    }
    Ok(())
}

fn run_policies() -> impl Strategy<Value = RunPolicy> {
    (
        prop_oneof![
            Just(InsideChoice::Ask),
            Just(InsideChoice::Smallest),
            Just(InsideChoice::Largest),
            Just(InsideChoice::Whole),
        ],
        any::<bool>(),
    )
        .prop_map(|(inside, selection_as_one)| RunPolicy {
            inside,
            selection_as_one,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    /// CHOOSE-06 and R-M3-60: under any console policy the band shows a range as runnable only
    /// when Run under that policy sends exactly it, and a selection run as one is one unit.
    #[test]
    fn preview_equals_execution_under_the_console_policy(
        doc in sql_docs(),
        c in carets(),
        custom in run_policies(),
    ) {
        preview_matches_policy(&doc, &c, &custom)?;
    }
}

/// A selection of two statements previews as one unit when the console runs selections as
/// one, and as two units otherwise.
#[test]
fn a_selection_previews_as_one_unit_under_as_one() {
    let text = "SELECT 1; SELECT 2;";
    let snap = SqlDocument::new(
        text.to_string(),
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::None,
    )
    .snapshot();
    let at = ExecAt::Selections(smallvec![0..text.len()]);
    let separate = preview_of(&snap, &at, ExecAction::Execute1, true, None);
    assert_eq!(separate.state, PreviewState::Units);
    assert_eq!(separate.ranges.len(), 2);
    let as_one = RunPolicy {
        selection_as_one: true,
        ..RunPolicy::default()
    };
    let one = preview_with(&snap, &at, ExecAction::Execute1, true, None, &as_one);
    assert_eq!(one.state, PreviewState::Units);
    assert_eq!(
        one.ranges.to_vec(),
        vec![0..text.len()],
        "one unit: the selection as written"
    );
}

// ## m3c-t34-editor (named exception, the T24/T29 carry): the band's "as one · n statements".
/// A selection previewed as one unit says how many statements it holds; run as separate
/// statements, or at a caret, it says nothing of the kind.
#[test]
fn an_as_one_preview_counts_its_statements() {
    let text = "SELECT 1; SELECT 2;\nSELECT 3;";
    let snap = SqlDocument::new(
        text.to_string(),
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::None,
    )
    .snapshot();
    let at = ExecAt::Selections(smallvec![0..text.len()]);
    let as_one = RunPolicy {
        selection_as_one: true,
        ..RunPolicy::default()
    };
    let one = preview_with(&snap, &at, ExecAction::Execute1, true, None, &as_one);
    assert_eq!((one.ranges.len(), one.as_one), (1, 3));
    let separate = preview_of(&snap, &at, ExecAction::Execute1, true, None);
    assert_eq!(separate.as_one, 0);
    let caret = ExecAt::Carets(smallvec![3]);
    let at_caret = preview_with(&snap, &caret, ExecAction::Execute1, true, None, &as_one);
    assert_eq!(at_caret.as_one, 0);
}

// ## m4b-demofix-6 (F13): the band carries an answer from one caret to another only where Run
// answers the same (R-M3-8), by the splitter's own caret rule (`caret_statement`).

/// Every caret of the same text the band draws the answer of the caret at `f` at
/// (`preview::holds_at`) is a caret where Run answers exactly that.
fn carried_answer_is_the_answer(
    text: &str,
    id: DialectId,
    flavor: ClientFlavor,
    f: u16,
) -> Result<(), TestCaseError> {
    let doc = SqlDocument::new(text.to_string(), DialectCtx::new(id, None), flavor).snapshot();
    let buf = hacivat_text::TextBuffer::from_str(text);
    let c0 = offset(text, f);
    let at = |c: usize| ExecAt::Carets(smallvec![c]);
    for remembered in [
        None,
        Some(CandidateKind::FromCaret),
        Some(CandidateKind::WholeScript),
    ] {
        let p0 = preview_of(&doc, &at(c0), ExecAction::Execute1, true, remembered);
        if p0.state == PreviewState::Nothing {
            continue;
        }
        // ## m4b-demofix-6 fix round 1 (M6): the statement it names is the one Run sends at
        // the caret (one of the units lies in it).
        if let (Some(r), PreviewState::Units | PreviewState::AskPreselected) = (&p0.reach, p0.state)
        {
            prop_assert!(
                p0.ranges
                    .iter()
                    .any(|u| r.smart.start <= u.start && u.end <= r.smart.end),
                "{:?} at {}: {:?} names a statement none of its units is in",
                text,
                c0,
                p0
            );
        }
        for c in (0..=text.len()).filter(|&c| text.is_char_boundary(c)) {
            if !holds_at(&p0, &buf, c) {
                continue;
            }
            let p = preview_of(&doc, &at(c), ExecAction::Execute1, true, remembered);
            prop_assert_eq!(
                &p,
                &p0,
                "{:?}: the answer at {} is drawn at {}, where Run answers otherwise",
                text,
                c0,
                c
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn an_answer_is_drawn_at_another_caret_only_where_run_answers_the_same(
        (id, flavor, text) in sql_docs(),
        f in any::<u16>(),
    ) {
        carried_answer_is_the_answer(&text, id, flavor, f)?;
    }

    // ## m4b-demofix-6 fix round 3 (I1): sequences of up to three edits, every caret after.
    #[test]
    fn a_carried_answer_is_drawn_after_edits_only_where_run_answers_the_same(
        (id, flavor, text) in sql_docs(),
        f in any::<u16>(),
        edits in proptest::collection::vec(
            (any::<bool>(), any::<u16>(), any::<prop::sample::Index>()),
            1..4,
        ),
    ) {
        let c0 = offset(&text, f);
        let edits: Vec<(bool, u16, &str)> = edits
            .iter()
            .map(|&(at_caret, g, k)| (at_caret, g, pieces(id)[k.index(pieces(id).len())]))
            .collect();
        // Bare words are left out (the function's docs).
        let bare_word = |piece: &str| {
            !piece.trim().is_empty()
                && piece
                    .trim()
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == ' ')
        };
        if !edits.iter().any(|(_, _, p)| bare_word(p)) {
            carried_through_edits(&text, id, flavor, c0, &edits)?;
            // ## m5-t00a fix round 2 (m): and with the SQL context unknown (every reading).
            carried_through_edits_under(&text, id, flavor, c0, &edits, true)?;
        }
    }
}

// ## m5-t46 fix round 1 (m1, C-M5-2)
/// Letters and string prefixes typed right before every quote of texts full of quoting traps
/// (doubled quotes, escapes, prefixed strings, quoted identifiers, dollar and bracket quotes),
/// in PostgreSQL, MySQL and SQLite, with the context known and unknown: wherever the carried
/// band still draws, Run answers the same at every caret ([`carried_through_edits_under`]). The
/// closing quotes the service names are among them, so the exemption is checked, not skipped.
#[test]
fn letters_before_closing_quotes_keep_the_band_only_where_run_agrees() {
    let cases: &[(DialectId, &str)] = &[
        (
            DialectId::Postgres,
            "select 'a''b', E'c\\'d', U&'x', B'101', X'ff' from t;\nselect \"c\"\"x\" from t",
        ),
        (
            DialectId::Postgres,
            "select $$a'b$$, 'x'\nselect 'y' 'z' from t",
        ),
        (
            DialectId::MySql,
            "select 'a\\'b', \"c\", _utf8mb4'x', N'y' from t; select `a'b`, 'it''s' from t",
        ),
        (
            DialectId::Sqlite,
            "select 'a''b', \"c\"\"d\", x'ff' from t; select [a'b], 'z' from t",
        ),
    ];
    let typed: &[&[&str]] = &[
        &["x"],
        &["E"],
        &["N"],
        &["B"],
        &["X"],
        &["U&"],
        &["_utf8mb4"],
        &["a", "b"],
    ];
    let mut exempt = 0;
    for &(id, text) in cases {
        let doc = SqlDocument::new(
            text.to_string(),
            DialectCtx::new(id, None),
            ClientFlavor::None,
        )
        .snapshot();
        for (q, _) in text.char_indices().filter(|(_, c)| matches!(c, '\'' | '"')) {
            let p = preview_with(
                &doc,
                &ExecAt::Carets(smallvec![q]),
                ExecAction::Execute1,
                true,
                None,
                &RunPolicy::default(),
            );
            if p.reach.is_some_and(|r| r.closing_quotes.contains(&q)) {
                exempt += 1;
            }
            for pieces in typed {
                let edits: Vec<(bool, u16, &str)> = pieces.iter().map(|p| (true, 0, *p)).collect();
                for readings in [false, true] {
                    carried_through_edits_under(text, id, ClientFlavor::None, q, &edits, readings)
                        .unwrap_or_else(|e| {
                            panic!("{id:?} {text:?}: {pieces:?} before {q} ({readings}): {e}")
                        });
                }
            }
        }
    }
    assert!(exempt >= 10, "{exempt} closing quotes named");
}

// ## m4b-demofix-6 fix round 1 (I3)
/// A unit as Run reads it: without the blanks and one `;` at its end.
fn trimmed(text: &str, r: &std::ops::Range<usize>) -> std::ops::Range<usize> {
    let t = text[r.clone()].trim_end();
    let t = t.strip_suffix(';').unwrap_or(t).trim_end();
    r.start..r.start + t.len()
}

/// The answer at the caret at `c0` of `text`, carried through the real band (`answered`,
/// `carry_band`, `plan`) over a sequence of edits typed or pasted (each a piece inserted at the
/// caret, or elsewhere, the caret after it; carried after each, as the editor does per
/// commit): then, at every caret of the new text where the band draws, Run answers the same
/// state over the same units (modulo a trailing `;`).
///
/// The pieces are every one of the generator's (terminators, quotes, dollar quotes, comments,
/// brackets, client commands, line breaks, tabs, CR) but the bare words: the carry reads
/// characters, not keywords, so a word typed or pasted inside a statement is carried as
/// demofix-3 carried typing (until the next answer), even where it changes what the
/// statement's keywords make it (`BEGIN`/`END` blocks, `COPY … STDIN` made `…müşteriSTDIN`).
/// Its first word is the exception the carry does see (text typed into it or before it
/// withdraws the band). Under the same-frame cap the band does not carry at all (round 2);
/// this is its fallback.
fn carried_through_edits(
    text: &str,
    id: DialectId,
    flavor: ClientFlavor,
    c0: usize,
    edits: &[(bool, u16, &str)],
) -> Result<(), TestCaseError> {
    carried_through_edits_under(text, id, flavor, c0, edits, false)
}

// ## m5-t00a fix round 2 (m): `readings`, the console's SQL context unknown: the answers are
// asked under every reading of the dialect's modes (`preview_alike`), before and after.
/// [`carried_through_edits`], with the context unknown when `readings`.
fn carried_through_edits_under(
    text: &str,
    id: DialectId,
    flavor: ClientFlavor,
    c0: usize,
    edits: &[(bool, u16, &str)],
    readings: bool,
) -> Result<(), TestCaseError> {
    carried_through_edits_asked(text, id, flavor, c0, edits, readings, None)
}

// ## m5-t28: `subquery`, the subquery oracle on (its remembered chooser kind): the answers are
// asked with it (`preview_with_oracle`, parsing as Run does), before and after.
/// [`carried_through_edits_under`], with the subquery oracle on when `subquery` is given.
fn carried_through_edits_asked(
    text: &str,
    id: DialectId,
    flavor: ClientFlavor,
    c0: usize,
    edits: &[(bool, u16, &str)],
    readings: bool,
    subquery: Option<Option<CandidateKind>>,
) -> Result<(), TestCaseError> {
    use hacivat_text::{
        Annotations, Bias, ChangeSet, EditorModel, ModelConfig, Origin, SelectionRange,
        SelectionSet, Snapshot, Transaction, UserEvent,
    };
    use hacivat_ui_editor::preview::{BandStyle, answered, carry_band, plan};
    let ctx = DialectCtx::new(id, None);
    let others = if readings {
        other_readings(&ctx)
    } else {
        Vec::new()
    };
    let analyse = |text: &str| {
        let doc = SqlDocument::new(text.to_string(), ctx, flavor).snapshot();
        let variants: Vec<_> = others
            .iter()
            .map(|v| SqlDocument::new(text.to_string(), *v, flavor).snapshot())
            .collect();
        (doc, variants)
    };
    let ask = |(doc, variants): &(sql_split::DocSnapshot, Vec<sql_split::DocSnapshot>),
               c: usize| {
        if let Some(remembered) = subquery {
            return oracle_preview(doc, &ExecAt::Carets(smallvec![c]), remembered);
        }
        hacivat_sql_editor::preview_alike(
            doc,
            variants,
            &ExecAt::Carets(smallvec![c]),
            ExecAction::Execute1,
            true,
            None,
            &RunPolicy::default(),
        )
    };
    let p0 = ask(&analyse(text), c0);
    if p0.state == PreviewState::Nothing {
        return Ok(());
    }
    let single = |c: usize| {
        SelectionSet::single(SelectionRange {
            anchor: c,
            head: c,
            goal_x: None,
            assoc: Bias::After,
        })
    };
    let tr = |len: usize, edits: Vec<(std::ops::Range<usize>, std::sync::Arc<str>)>, c: usize| {
        Transaction {
            changes: ChangeSet::from_edits(len, edits).expect("the edit fits the text"),
            selection: Some(single(c)),
            ann: Annotations {
                user_event: UserEvent::InputType,
                add_to_history: false,
                time: std::time::Instant::now(),
                origin: Origin::User,
            },
        }
    };
    let mut model = EditorModel::new(text, ModelConfig::default());
    model
        .dispatch(tr(text.len(), Vec::new(), c0))
        .expect("the caret moves");
    let snap0 = model.snapshot();
    let mut band = answered(p0.clone(), &snap0);
    let mut caret = c0;
    let mut done = Vec::new();
    for &(at_caret, g, piece) in edits {
        let current = model.buffer().to_string_with_bom();
        let i = if at_caret { caret } else { offset(&current, g) };
        caret = i + piece.len();
        model
            .dispatch(tr(
                current.len(),
                vec![(i..i, std::sync::Arc::from(piece))],
                caret,
            ))
            .expect("the edit applies");
        let snap = model.snapshot();
        carry_band(&mut band, model.changelog(), &snap.buffer, snap.version);
        done.push((piece, i));
    }
    let snap1 = model.snapshot();
    let new = snap1.buffer.to_string_with_bom();
    let docs1 = analyse(&new);
    let units = |r: &[std::ops::Range<usize>]| -> Vec<std::ops::Range<usize>> {
        r.iter()
            .filter(|r| !r.is_empty())
            .map(|r| trimmed(&new, r))
            .collect()
    };
    for c in (0..=new.len()).filter(|&c| new.is_char_boundary(c)) {
        let at = Snapshot {
            buffer: snap1.buffer.clone(),
            selection: single(c),
            version: snap1.version,
        };
        let Some(drawn) = plan(&band, &at) else {
            continue;
        };
        let p1 = ask(&docs1, c);
        let style = match p1.state {
            PreviewState::Units | PreviewState::AskPreselected => Some(BandStyle::Run),
            PreviewState::Uncertain => Some(BandStyle::Uncertain),
            PreviewState::NoConnection => Some(BandStyle::Offline),
            PreviewState::Nothing => None,
        };
        prop_assert_eq!(
            (Some(drawn.style), units(&drawn.units)),
            (style, units(&p1.ranges)),
            "{:?} at {}: {:?} (piece, at) give {:?}: at caret {} the band draws {:?}, Run \
             answers {:?}",
            text,
            c0,
            done,
            new,
            c,
            drawn,
            p1
        );
    }
    Ok(())
}

/// PO demo F13 through the real service and view: typing the demo's statement by hand (each
/// space and the next word's first letter, the terminator, spaces after it), then moving the
/// caret along the line, keeps the band in every frame once the first answer is in, whether a
/// frame comes before the new text's analysis lands, after it, or after the 50 ms ask.
#[gpui::test]
#[allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]
fn typing_the_demo_statement_keeps_the_band_in_every_frame(cx: &mut TestAppContext) {
    use gpui::{EntityInputHandler as _, VisualTestContext};
    use hacivat_sql_editor::SqlLanguageService;
    use hacivat_ui_editor::preview::{PREVIEW_DELAY, current};
    use hacivat_ui_editor::{EditorConfig, EditorView};
    let svc = SqlLanguageService::new();
    // ## m4b-demofix-6 fix round 4 (m3)
    svc.set_fast_budget(std::time::Duration::MAX);
    let (ctx, flavor) = pg();
    cx.update(|cx| svc.set_sql_context(DOC, ctx, flavor, cx));
    let service: Rc<dyn LanguageService> = svc.clone();
    let (editor, vcx) = cx.add_window_view(move |window, cx| {
        EditorView::new(
            DOC,
            "",
            EditorConfig::default(),
            service,
            Rc::new(|_: &gpui::App| "Console 1".into()),
            window,
            cx,
        )
    });
    let vcx: &mut VisualTestContext = vcx;
    editor.update(vcx, |v, cx| v.set_doc_context(support::connected(), cx));
    vcx.run_until_parked();
    let units = |vcx: &mut VisualTestContext| {
        editor.read_with(vcx, |v, _| current(v).map(|p| p.units.to_vec()))
    };
    let line = "select ad, nufus from sehir where ad like 'İ%';";
    let typed = format!("{line}   ");
    let mut started = false;
    for (i, ch) in typed.char_indices() {
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, &ch.to_string(), window, cx);
        });
        let what = format!("{:?}", &typed[..i + ch.len_utf8()]);
        for frame in ["the keystroke", "the analysis landed", "the 50 ms ask"] {
            match frame {
                "the analysis landed" => vcx.run_until_parked(),
                "the 50 ms ask" => {
                    vcx.executor().advance_clock(PREVIEW_DELAY);
                    vcx.run_until_parked();
                }
                _ => {}
            }
            let band = units(vcx);
            // ## m4b-demofix-6 fix round 2 (R-DF-11): the same-frame answer leaves no gap, the
            // quotes included.
            if started {
                assert!(band.is_some(), "{what}: no band at {frame}");
            }
            started |= band.is_some();
        }
    }
    assert!(started);
    let end = line.len();
    assert_eq!(
        units(vcx),
        Some(vec![0..end - 1]),
        "the answer at the line's end"
    );
    // The caret moves along the line: the band holds at once, before any ask.
    for at in [20, end, end + 2, 5, end + 3, end - 1] {
        editor.update(vcx, |v, cx| v.select_range(at..at, cx));
        assert_eq!(units(vcx), Some(vec![0..end - 1]), "moved to {at}");
        vcx.executor().advance_clock(PREVIEW_DELAY);
        vcx.run_until_parked();
        assert_eq!(units(vcx), Some(vec![0..end - 1]), "asked at {at}");
    }
}

// ## m5-t00a fix round 1 (I2, R-DF-11)
/// Every other reading of a MySQL console's unknown modes (`ANSI_QUOTES` ×
/// `NO_BACKSLASH_ESCAPES`), as the app passes them.
fn mysql_readings() -> (DialectCtx, ClientFlavor, Vec<DialectCtx>) {
    let (ctx, flavor) = mysql();
    (ctx, flavor, other_readings(&ctx))
}

// ## m5-t00a fix round 2 (m)
/// The readings of `ctx`'s modes other than `ctx` itself, as the app's `context::variants`
/// gives them for an unknown context (PostgreSQL `standard_conforming_strings`; MySQL
/// `ANSI_QUOTES` × `NO_BACKSLASH_ESCAPES`; MariaDB also its Oracle mode); none for a dialect
/// whose modes do not change how it splits.
fn other_readings(ctx: &DialectCtx) -> Vec<DialectCtx> {
    let with = |modes: sql_dialect::LexModes| DialectCtx { modes, ..*ctx };
    let all: Vec<DialectCtx> = match ctx.id {
        DialectId::Postgres | DialectId::PgWire(_) => [true, false]
            .into_iter()
            .map(|scs| {
                with(sql_dialect::LexModes {
                    standard_conforming_strings: scs,
                    ..ctx.modes
                })
            })
            .collect(),
        DialectId::MySql | DialectId::MariaDb => {
            let oracle: &[bool] = if ctx.id == DialectId::MariaDb {
                &[false, true]
            } else {
                &[false]
            };
            let mut out = Vec::new();
            for ansi in [false, true] {
                for nbe in [false, true] {
                    for &ora in oracle {
                        out.push(with(sql_dialect::LexModes {
                            ansi_quotes: ansi,
                            no_backslash_escapes: nbe,
                            mariadb_oracle_mode: ora,
                            ..ctx.modes
                        }));
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    };
    all.into_iter().filter(|v| v != ctx).collect()
}

// ## m5-t00a fix round 1 (I2, R-DF-11)
/// An editor over the real service with the console's SQL context unknown (every reading of
/// MySQL's modes), connected.
fn unknown_mysql_editor(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<hacivat_ui_editor::EditorView>,
    &mut gpui::VisualTestContext,
) {
    let (ctx, flavor, readings) = mysql_readings();
    let (_, editor, vcx) = service_editor(cx, std::time::Duration::MAX, move |svc, cx| {
        svc.set_sql_context_unknown(DOC, ctx, &readings, flavor, cx)
    });
    (editor, vcx)
}

// ## m5-t00a fix round 2
/// An editor over the real service, its SQL context set by `context`, the same-frame budget
/// `budget`, connected.
fn service_editor(
    cx: &mut TestAppContext,
    budget: std::time::Duration,
    context: impl FnOnce(&hacivat_sql_editor::SqlLanguageService, &mut gpui::App),
) -> (
    Rc<hacivat_sql_editor::SqlLanguageService>,
    gpui::Entity<hacivat_ui_editor::EditorView>,
    &mut gpui::VisualTestContext,
) {
    use hacivat_sql_editor::SqlLanguageService;
    use hacivat_ui_editor::{EditorConfig, EditorView};
    let svc = SqlLanguageService::new();
    svc.set_fast_budget(budget);
    cx.update(|cx| context(&svc, cx));
    let service: Rc<dyn LanguageService> = svc.clone();
    let (editor, vcx) = cx.add_window_view(move |window, cx| {
        EditorView::new(
            DOC,
            "",
            EditorConfig::default(),
            service,
            Rc::new(|_: &gpui::App| "Console 1".into()),
            window,
            cx,
        )
    });
    editor.update(vcx, |v, cx| v.set_doc_context(support::connected(), cx));
    vcx.run_until_parked();
    (svc, editor, vcx)
}

/// `text` padded past the same-frame cap with a trailing comment line.
fn over_the_cap(text: &str) -> String {
    format!(
        "{text}\n-- {}",
        "x".repeat(hacivat_sql_editor::FAST_PREVIEW_CAP)
    )
}

/// Fix round 2 (I-1): with the context unknown and the text over the same-frame cap, a short
/// keyboard selection is not lexed under every reading on the UI thread: its frame draws no
/// band, and the preview worker's answer lands after.
#[gpui::test]
fn an_unknown_context_over_the_cap_answers_a_selection_from_the_worker(cx: &mut TestAppContext) {
    use hacivat_ui_editor::preview::current;
    let (editor, vcx) = unknown_mysql_editor(cx);
    let units = |vcx: &mut gpui::VisualTestContext| {
        editor.read_with(vcx, |v, _| current(v).map(|p| p.units.to_vec()))
    };
    let text = over_the_cap("select 1; select 2;");
    editor.update(vcx, |v, cx| v.set_text(&text, cx));
    vcx.run_until_parked();
    editor.update(vcx, |v, cx| v.select_range(0..19, cx));
    assert_eq!(
        units(vcx),
        None,
        "nothing answered in the selection's frame"
    );
    wait_for(vcx, |vcx| units(vcx).is_some());
    assert_eq!(units(vcx), Some(vec![0..8, 10..18]), "the worker's answer");
}

/// Waits (the clock moving) until `done`.
fn wait_for(
    vcx: &mut gpui::VisualTestContext,
    mut done: impl FnMut(&mut gpui::VisualTestContext) -> bool,
) {
    for _ in 0..200 {
        if done(vcx) {
            return;
        }
        vcx.executor()
            .advance_clock(hacivat_ui_editor::preview::PREVIEW_DELAY);
        vcx.run_until_parked();
    }
    assert!(done(vcx), "timed out");
}

/// Fix round 2: a word character typed right before a quote may make a string's prefix: on a
/// known PostgreSQL console (standard_conforming_strings on) over the cap, `E` typed before
/// `'a\'` makes the string run on past its second quote, so the carried band is dropped in that
/// keystroke's frame (truth before stillness) instead of drawing the old statement.
#[gpui::test]
#[allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]
fn a_letter_typed_before_a_quote_drops_the_carried_band(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    use hacivat_ui_editor::preview::current;
    let (ctx, flavor) = pg();
    let (_, editor, vcx) = service_editor(cx, std::time::Duration::MAX, move |svc, cx| {
        svc.set_sql_context(DOC, ctx, flavor, cx)
    });
    let units = |vcx: &mut gpui::VisualTestContext| {
        editor.read_with(vcx, |v, _| current(v).map(|p| p.units.to_vec()))
    };
    let text = over_the_cap("select 'a\\'; select 1;'");
    editor.update(vcx, |v, cx| v.set_text(&text, cx));
    vcx.run_until_parked();
    editor.update(vcx, |v, cx| v.select_range(7..7, cx));
    wait_for(vcx, |vcx| units(vcx).is_some());
    assert_eq!(units(vcx), Some(vec![0..11]), "`select 'a\\'` with scs on");
    editor.update_in(vcx, |v, window, cx| {
        v.replace_text_in_range(None, "E", window, cx);
    });
    assert_eq!(
        units(vcx),
        None,
        "the carried band is dropped in the keystroke's frame"
    );
}

// ## m5-t46 (C-M5-2)
/// Over the cap, a letter typed right before a string's **closing** quote is inside the
/// string: the carried band stays in that keystroke's frame, grown over the letter (no flicker),
/// and the worker's answer agrees. Before the **opening** quote a letter may make a prefix
/// (`E'…'`), so the carried band is still dropped there.
#[gpui::test]
#[allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]
fn a_letter_typed_before_a_closing_quote_keeps_the_carried_band(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    use hacivat_ui_editor::preview::current;
    let (ctx, flavor) = pg();
    let (_, editor, vcx) = service_editor(cx, std::time::Duration::MAX, move |svc, cx| {
        svc.set_sql_context(DOC, ctx, flavor, cx)
    });
    let units = |vcx: &mut gpui::VisualTestContext| {
        editor.read_with(vcx, |v, _| current(v).map(|p| p.units.to_vec()))
    };
    let text = over_the_cap("select 'ab' from t;");
    editor.update(vcx, |v, cx| v.set_text(&text, cx));
    vcx.run_until_parked();
    editor.update(vcx, |v, cx| v.select_range(10..10, cx));
    wait_for(vcx, |vcx| units(vcx).is_some());
    assert_eq!(units(vcx), Some(vec![0..18]));
    for (i, letter) in ["c", "d"].into_iter().enumerate() {
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, letter, window, cx);
        });
        assert_eq!(
            units(vcx),
            Some(vec![0..19 + i]),
            "{letter:?}: the carried band stays in the keystroke's frame"
        );
    }
    wait_for(vcx, |vcx| units(vcx) == Some(vec![0..20]));
    editor.update(vcx, |v, cx| v.select_range(7..7, cx));
    wait_for(vcx, |vcx| units(vcx).is_some());
    editor.update_in(vcx, |v, window, cx| {
        v.replace_text_in_range(None, "E", window, cx);
    });
    assert_eq!(
        units(vcx),
        None,
        "before the opening quote: dropped in the keystroke's frame"
    );
}

/// Fix round 2 (m): several readings whose summed same-frame work goes over the budget demote
/// the document to the worker path: typing keeps a band once one is in (the carried answer,
/// then the worker's), and the worker's answer lands.
#[gpui::test]
#[allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]
fn several_readings_over_the_budget_demote_without_a_blank_frame(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    use hacivat_ui_editor::preview::{PREVIEW_DELAY, current};
    let (ctx, flavor, readings) = mysql_readings();
    let (svc, editor, vcx) = service_editor(cx, std::time::Duration::ZERO, move |svc, cx| {
        svc.set_sql_context_unknown(DOC, ctx, &readings, flavor, cx)
    });
    let units = |vcx: &mut gpui::VisualTestContext| {
        editor.read_with(vcx, |v, _| current(v).map(|p| p.units.to_vec()))
    };
    let line = "select ad from sehir";
    let mut started = false;
    for (i, ch) in line.char_indices() {
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, &ch.to_string(), window, cx);
        });
        let what = format!("{:?}", &line[..i + ch.len_utf8()]);
        for frame in ["the keystroke", "the analysis landed", "the 50 ms ask"] {
            match frame {
                "the analysis landed" => vcx.run_until_parked(),
                "the 50 ms ask" => {
                    vcx.executor().advance_clock(PREVIEW_DELAY);
                    vcx.run_until_parked();
                }
                _ => {}
            }
            let band = units(vcx);
            if started {
                assert!(band.is_some(), "{what}: no band at {frame}");
            }
            started |= band.is_some();
        }
    }
    assert!(started);
    assert!(
        !LanguageService::preview_now(&*svc, DOC),
        "commits over the budget demoted the document"
    );
    wait_for(vcx, |vcx| units(vcx) == Some(vec![0..line.len()]));
}

/// Fix round 1 (I2): with the SQL context unknown, typing a statement and spaces after it keeps
/// the band in every frame once the first answer is in, as with a known context: the
/// same-frame copies hold every reading, and the readings name the same statement at the caret.
#[gpui::test]
#[allow(clippy::single_range_in_vec_init, reason = "byte ranges as data")]
fn an_unknown_context_keeps_the_band_in_every_frame(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    use hacivat_ui_editor::preview::{PREVIEW_DELAY, current};
    let (editor, vcx) = unknown_mysql_editor(cx);
    let units = |vcx: &mut gpui::VisualTestContext| {
        editor.read_with(vcx, |v, _| current(v).map(|p| p.units.to_vec()))
    };
    let line = "select ad, nufus from sehir where ad like 'I%';";
    let typed = format!("{line}  ");
    let mut started = false;
    for (i, ch) in typed.char_indices() {
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, &ch.to_string(), window, cx);
        });
        let what = format!("{:?}", &typed[..i + ch.len_utf8()]);
        for frame in ["the keystroke", "the analysis landed", "the 50 ms ask"] {
            match frame {
                "the analysis landed" => vcx.run_until_parked(),
                "the 50 ms ask" => {
                    vcx.executor().advance_clock(PREVIEW_DELAY);
                    vcx.run_until_parked();
                }
                _ => {}
            }
            let band = units(vcx);
            if started {
                assert!(band.is_some(), "{what}: no band at {frame}");
            }
            started |= band.is_some();
        }
    }
    assert!(started);
    assert_eq!(units(vcx), Some(vec![0..line.len() - 1]));
}

/// Fix round 1 (I2): a keyboard selection on an unknown context is answered in its own frame
/// under every reading: a statement every reading splits alike shows its band at once, and a
/// selection whose statements the readings split differently (`\'` closes the string only
/// under `NO_BACKSLASH_ESCAPES`) draws none.
#[gpui::test]
fn an_unknown_context_answers_a_selection_in_its_frame(cx: &mut TestAppContext) {
    use hacivat_ui_editor::preview::current;
    let (editor, vcx) = unknown_mysql_editor(cx);
    let units = |vcx: &mut gpui::VisualTestContext| {
        editor.read_with(vcx, |v, _| current(v).map(|p| p.units.to_vec()))
    };
    editor.update(vcx, |v, cx| v.set_text("select 1; select 2;", cx));
    vcx.run_until_parked();
    editor.update(vcx, |v, cx| v.select_range(0..19, cx));
    assert_eq!(
        units(vcx),
        Some(vec![0..8, 10..18]),
        "both statements, in the selection's frame"
    );
    let split = "select 'a\\'; select 2;";
    editor.update(vcx, |v, cx| v.set_text(split, cx));
    vcx.run_until_parked();
    editor.update(vcx, |v, cx| v.select_range(0..split.len(), cx));
    vcx.run_until_parked();
    assert_eq!(units(vcx), None, "the readings disagree: no band");
}

/// The PO demo's line: the answer holds from its first character to the end of its line
/// (after the terminator, among the blanks before the line break), never on the blank line
/// after it, in the next statement, or where a statement starts right after another.
#[test]
fn the_band_holds_after_the_terminator_and_before_the_line_break() {
    let line = "select ad, nufus from sehir where ad like 'İ%';";
    let text = format!("{line}   \n\nselect 2;select 3;");
    let doc = SqlDocument::new(
        text.clone(),
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::Psql,
    )
    .snapshot();
    let buf = hacivat_text::TextBuffer::from_str(&text);
    let at = |c: usize| ExecAt::Carets(smallvec![c]);
    let preview = |c: usize| preview_of(&doc, &at(c), ExecAction::Execute1, true, None);
    let end = line.len();
    let p = preview(3);
    assert_eq!(p.ranges.to_vec(), vec![0..end - 1]);
    assert_eq!(
        p.reach.as_ref().map(|r| r.smart.clone()),
        Some(0..end),
        "the smart range, its terminator in it"
    );
    for c in [0, 20, end - 1, end, end + 1, end + 3] {
        assert!(holds_at(&p, &buf, c), "at {c}");
        assert_eq!(preview(c), p, "Run at {c}");
    }
    let second = end + 5;
    for c in [end + 4, second, second + 3, second + 9] {
        assert!(!holds_at(&p, &buf, c), "at {c}");
    }
    // Where two touch, the caret between them means the earlier one.
    let third = second + "select 2;".len();
    let p3 = preview(third + 2);
    assert_eq!(
        p3.reach.as_ref().map(|r| r.smart.clone()),
        Some(third..third + 9)
    );
    assert!(!holds_at(&p3, &buf, third));
    assert!(holds_at(&preview(second + 2), &buf, third));
    // A selection's answer names no statement.
    let s = preview_of(
        &doc,
        &ExecAt::Selections(smallvec![0..5]),
        ExecAction::Execute1,
        true,
        None,
    );
    assert_eq!(s.reach, None);
}

// ## m4b-demofix-6 fix round 2 (R-DF-11): the same-frame Run preview.

/// An editor over `text` with the real SQL service (PostgreSQL, connected), its first analysis
/// landed.
fn real_editor<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (
    gpui::Entity<hacivat_ui_editor::EditorView>,
    &'a mut gpui::VisualTestContext,
    Rc<hacivat_sql_editor::SqlLanguageService>,
) {
    real_editor_in(cx, text, pg())
}

// ## m4b-demofix-6 fix round 3 (M6)
fn real_editor_in<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    (ctx, flavor): (DialectCtx, ClientFlavor),
) -> (
    gpui::Entity<hacivat_ui_editor::EditorView>,
    &'a mut gpui::VisualTestContext,
    Rc<hacivat_sql_editor::SqlLanguageService>,
) {
    use hacivat_ui_editor::{EditorConfig, EditorView};
    let svc = hacivat_sql_editor::SqlLanguageService::new();
    // ## m4b-demofix-6 fix round 4 (m3): a slow test machine never demotes the copy here.
    svc.set_fast_budget(std::time::Duration::MAX);
    cx.update(|cx| svc.set_sql_context(DOC, ctx, flavor, cx));
    let service: Rc<dyn LanguageService> = svc.clone();
    let text = text.to_string();
    let (editor, vcx) = cx.add_window_view(move |window, cx| {
        EditorView::new(
            DOC,
            &text,
            EditorConfig::default(),
            service,
            Rc::new(|_: &gpui::App| "Console 1".into()),
            window,
            cx,
        )
    });
    editor.update(vcx, |v, cx| v.set_doc_context(support::connected(), cx));
    vcx.run_until_parked();
    (editor, vcx, svc)
}

/// The band at the editor's text and caret, against Run's answer there: equal (the same
/// style over the same units, nothing when Run runs nothing), while the worker's analysis of
/// that version has not landed (the executor never ran since the edit).
fn band_is_the_truth(
    editor: &gpui::Entity<hacivat_ui_editor::EditorView>,
    vcx: &mut gpui::VisualTestContext,
    svc: &hacivat_sql_editor::SqlLanguageService,
    what: &str,
) {
    band_is_the_truth_in(editor, vcx, svc, what, pg());
}

// ## m4b-demofix-6 fix round 3 (M6)
fn band_is_the_truth_in(
    editor: &gpui::Entity<hacivat_ui_editor::EditorView>,
    vcx: &mut gpui::VisualTestContext,
    svc: &hacivat_sql_editor::SqlLanguageService,
    what: &str,
    (ctx, flavor): (DialectCtx, ClientFlavor),
) {
    use hacivat_ui_editor::preview::{BandStyle, current};
    let (band, snap) = editor.read_with(vcx, |v, _| (current(v), v.snapshot()));
    assert!(
        svc.doc_snapshot(DOC, snap.version).is_none(),
        "{what}: the worker's analysis is held back"
    );
    let text = snap.buffer.to_string_with_bom();
    let doc = SqlDocument::new(text.clone(), ctx, flavor).snapshot();
    let caret = snap.selection.main().head;
    // ## m4b-demofix-6 fix round 4: at a selection, its preview.
    let main = snap.selection.main();
    let at = if main.is_empty() {
        ExecAt::Carets(smallvec![caret])
    } else {
        ExecAt::Selections(smallvec![main.range()])
    };
    let run = preview_of(&doc, &at, ExecAction::Execute1, true, None);
    let style = match run.state {
        PreviewState::Units | PreviewState::AskPreselected => Some(BandStyle::Run),
        PreviewState::Uncertain => Some(BandStyle::Uncertain),
        PreviewState::NoConnection => Some(BandStyle::Offline),
        PreviewState::Nothing => None,
    };
    let units: Vec<_> = run
        .ranges
        .iter()
        .filter(|r| !r.is_empty())
        .cloned()
        .collect();
    let want = style.map(|s| (s, units));
    assert_eq!(
        band.map(|p| (p.style, p.units.to_vec())),
        want,
        "{what}: {text:?} at {caret}"
    );
}

/// PO demo F13, round 2 (R-DF-11): the PO's line typed key by key with the analysis worker
/// held back (the executor never runs) shows Run's answer in every keystroke's frame, both
/// quotes included; so do Enter inside a statement, typing in its first word, deleting its
/// `;`, and caret moves. Nothing is carried: the band is the answer for that very text.
#[gpui::test]
fn the_band_is_the_truth_in_every_keystroke_s_frame(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let (editor, vcx, svc) = real_editor(cx, "select 0;\n\n");
    assert!(svc.preview_now(DOC), "under the cap");
    editor.update(vcx, |v, cx| v.select_range(11..11, cx));
    let ty = |vcx: &mut gpui::VisualTestContext, s: &str| {
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, s, window, cx);
        });
    };
    let line = "select ad, nufus from sehir where ad like 'İ%';  ";
    for (i, ch) in line.char_indices() {
        ty(vcx, &ch.to_string());
        band_is_the_truth(
            &editor,
            vcx,
            &svc,
            &format!("{:?}", &line[..i + ch.len_utf8()]),
        );
        assert!(
            !editor.read_with(vcx, |v, _| {
                let b = hacivat_ui_editor::preview::state(v);
                b.is_pending() || b.carried
            }),
            "answered in the commit: no timer, nothing carried"
        );
    }
    // Enter inside the statement, then the line goes on.
    editor.update(vcx, |v, cx| v.select_range(27..27, cx));
    band_is_the_truth(&editor, vcx, &svc, "a caret move");
    for s in ["\n", " ", "x"] {
        ty(vcx, s);
        band_is_the_truth(&editor, vcx, &svc, &format!("{s:?} inside"));
    }
    // Typing in the first word, and before it.
    editor.update(vcx, |v, cx| v.select_range(13..13, cx));
    for s in ["x", "\u{8}"] {
        if s == "\u{8}" {
            editor.update(vcx, |v, cx| v.select_range(13..14, cx));
            ty(vcx, "");
        } else {
            ty(vcx, s);
        }
        band_is_the_truth(&editor, vcx, &svc, &format!("{s:?} in the first word"));
    }
    // Deleting the `;`, typing after the statement, typing it again.
    let semi = editor.read_with(vcx, |v, _| {
        v.snapshot().buffer.to_string_with_bom().rfind(';').unwrap()
    });
    editor.update(vcx, |v, cx| v.select_range(semi..semi + 1, cx));
    ty(vcx, "");
    band_is_the_truth(&editor, vcx, &svc, "the `;` deleted");
    for s in [" ", "or", " ", "x", ";", " ", "s"] {
        ty(vcx, s);
        band_is_the_truth(&editor, vcx, &svc, &format!("{s:?} after it"));
    }
    // The worker lands later with the same answer.
    vcx.run_until_parked();
    band_is_the_truth_after_landing(&editor, vcx);
}

/// Once the worker's analysis lands, the band is still the answer it was.
fn band_is_the_truth_after_landing(
    editor: &gpui::Entity<hacivat_ui_editor::EditorView>,
    vcx: &mut gpui::VisualTestContext,
) {
    use hacivat_ui_editor::preview::current;
    let before = editor.read_with(vcx, |v, _| current(v));
    vcx.executor()
        .advance_clock(hacivat_ui_editor::preview::PREVIEW_DELAY);
    vcx.run_until_parked();
    assert_eq!(editor.read_with(vcx, |v, _| current(v)), before);
}

/// Over the cap the service does not answer in the commit: the band asks after its timer, and
/// the carried band (round 1's rules) bridges the gap.
#[gpui::test]
fn over_the_cap_the_band_falls_back_to_the_timer(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let big = "SELECT 1;\n".repeat(hacivat_sql_editor::FAST_PREVIEW_CAP / 10 + 1);
    let (editor, vcx, svc) = real_editor(cx, &big);
    assert!(!svc.preview_now(DOC), "over the cap");
    let end = big.len();
    editor.update(vcx, |v, cx| v.select_range(end - 2..end - 2, cx));
    vcx.executor()
        .advance_clock(hacivat_ui_editor::preview::PREVIEW_DELAY);
    vcx.run_until_parked();
    assert!(
        editor
            .read_with(vcx, |v, _| hacivat_ui_editor::preview::current(v))
            .is_some()
    );
    editor.update_in(vcx, |v, window, cx| {
        v.replace_text_in_range(None, "0", window, cx);
    });
    assert!(editor.read_with(vcx, |v, _| {
        let b = hacivat_ui_editor::preview::state(v);
        b.is_pending() && b.carried
    }));
    assert!(
        editor
            .read_with(vcx, |v, _| hacivat_ui_editor::preview::current(v))
            .is_some()
    );
}

// ## m4b-demofix-6 fix round 3 (M6): the same-frame answer through several carets, undo and
// redo, the cap crossed both ways, a new context mid-typing, and MySQL's `DELIMITER`.
#[gpui::test]
fn the_band_is_the_truth_through_carets_undo_the_cap_and_a_new_context(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    use hacivat_text::{SelectionRange, SelectionSet};
    let (editor, vcx, svc) = real_editor(cx, "select 1;\nselect 2;\n");
    let ty = |vcx: &mut gpui::VisualTestContext, s: &str| {
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, s, window, cx);
        });
    };
    // Two carets, the main one (the last) in the second statement.
    editor.update(vcx, |v, cx| {
        let set =
            SelectionSet::normalized([SelectionRange::new(8, 8), SelectionRange::new(18, 18)], 1);
        v.select_ranges(set, cx)
    });
    for s in ["0", " ", "'", "x", "'", ";"] {
        ty(vcx, s);
        band_is_the_truth(&editor, vcx, &svc, &format!("{s:?} at two carets"));
    }
    // Undo and redo.
    for id in ["editor.undo", "editor.undo", "editor.redo"] {
        editor.update_in(vcx, |v, window, cx| v.run_command(id, window, cx));
        band_is_the_truth(&editor, vcx, &svc, id);
    }
    // Over the cap and back: the timer path, then the same-frame answer again.
    let end = editor.read_with(vcx, |v, _| v.snapshot().buffer.len_bytes());
    editor.update(vcx, |v, cx| v.select_range(end..end, cx));
    ty(
        vcx,
        &"SELECT 9;\n".repeat(hacivat_sql_editor::FAST_PREVIEW_CAP / 10 + 1),
    );
    assert!(!svc.preview_now(DOC), "over the cap");
    editor.update_in(vcx, |v, window, cx| {
        v.run_command("editor.undo", window, cx)
    });
    assert!(svc.preview_now(DOC), "back under it");
    band_is_the_truth(&editor, vcx, &svc, "back under the cap");
    ty(vcx, "select 3");
    band_is_the_truth(&editor, vcx, &svc, "typing under the cap again");
    // A new SQL context mid-typing: the next keystrokes answer under it at once.
    let (ctx, flavor) = mysql();
    vcx.update(|_, cx| svc.set_sql_context(DOC, ctx, flavor, cx));
    band_is_the_truth_in(&editor, vcx, &svc, "the new context", (ctx, flavor));
    for s in [" from `a;b`", " #c", "\n", ";"] {
        ty(vcx, s);
        band_is_the_truth_in(
            &editor,
            vcx,
            &svc,
            &format!("{s:?} under MySQL"),
            (ctx, flavor),
        );
    }
}

/// MySQL's `DELIMITER` and a compound body typed key by key: in every keystroke's frame the
/// band is Run's answer under the delimiter in force.
#[gpui::test]
fn the_band_is_the_truth_under_mysql_delimiter(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let (editor, vcx, svc) = real_editor_in(cx, "", mysql());
    let body = "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END//\nDELIMITER ;\nSELECT 3;";
    for (i, ch) in body.char_indices() {
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, &ch.to_string(), window, cx);
        });
        band_is_the_truth_in(
            &editor,
            vcx,
            &svc,
            &format!("{:?}", &body[..i + ch.len_utf8()]),
            mysql(),
        );
    }
}

/// A version gap (the service hears a version that does not follow the last): the copy is
/// built afresh for it, and answers as Run does.
#[gpui::test]
fn a_version_gap_builds_the_copy_afresh(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1;", pg());
    let snap = d.snap();
    let gap = hacivat_text::Snapshot {
        buffer: hacivat_text::TextBuffer::from_str("SELECT 2; SELECT 3;"),
        selection: snap.selection.clone(),
        version: snap.version + 3,
    };
    let desc = hacivat_text::ChangeSet::from_edits(9, [(9..9, std::sync::Arc::from(" x"))])
        .unwrap()
        .desc();
    cx.update(|cx| d.svc.change(DOC, &gap, &desc, cx));
    assert!(d.svc.preview_now(DOC));
    let got = d
        .svc
        .exec_preview(DOC, gap.version, &caret(13), ExecAction::Execute1);
    let fresh = SqlDocument::new(
        "SELECT 2; SELECT 3;".to_owned(),
        DialectCtx::new(DialectId::Postgres, None),
        ClientFlavor::Psql,
    )
    .snapshot();
    assert_eq!(
        got,
        Some(preview_of(
            &fresh,
            &caret(13),
            ExecAction::Execute1,
            true,
            None
        ))
    );
}

/// Two updates over the time budget in a row demote the document to the timer path (I2):
/// no same-frame answer, the band asks after its timer.
#[gpui::test]
fn a_slow_copy_demotes_the_document_to_the_timer(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let (editor, vcx, svc) = real_editor(cx, "select 1");
    svc.set_fast_budget(std::time::Duration::ZERO);
    let end = 8;
    editor.update(vcx, |v, cx| v.select_range(end..end, cx));
    for s in ["0", "0"] {
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, s, window, cx);
        });
    }
    assert!(!svc.preview_now(DOC), "demoted");
    editor.update_in(vcx, |v, window, cx| {
        v.replace_text_in_range(None, "0", window, cx);
    });
    assert!(
        editor.read_with(vcx, |v, _| hacivat_ui_editor::preview::state(v)
            .is_pending()),
        "the timer path"
    );
}

// ## m4b-demofix-6 fix round 4 (I): a keyboard selection is asked in the same frame too.
/// Shift+Down step by step with the worker held back: every step's frame shows the band of
/// the selection (Run's preview of that selection), never a gap; Shift+Up back to a caret too.
#[gpui::test]
fn shift_arrows_show_the_band_in_every_frame(cx: &mut TestAppContext) {
    let (editor, vcx, svc) = real_editor(cx, "select 1;\nselect 2;\nselect 3;\nselect 4;\n");
    // A new version the worker has not analysed (the executor never runs from here on).
    let end = editor.read_with(vcx, |v, _| v.snapshot().buffer.len_bytes());
    editor.update(vcx, |v, cx| v.select_range(end..end, cx));
    editor.update_in(vcx, |v, window, cx| {
        gpui::EntityInputHandler::replace_text_in_range(v, None, "\n", window, cx);
    });
    editor.update(vcx, |v, cx| v.select_range(3..3, cx));
    band_is_the_truth(&editor, vcx, &svc, "the caret");
    for (i, id) in [
        "editor.select_down",
        "editor.select_down",
        "editor.select_down",
    ]
    .into_iter()
    .chain(["editor.select_up"; 3])
    .enumerate()
    {
        editor.update_in(vcx, |v, window, cx| v.run_command(id, window, cx));
        band_is_the_truth(&editor, vcx, &svc, &format!("step {i}: {id}"));
        assert!(
            editor
                .read_with(vcx, |v, _| hacivat_ui_editor::preview::current(v))
                .is_some(),
            "step {i}: a band"
        );
        assert!(
            !editor.read_with(vcx, |v, _| hacivat_ui_editor::preview::state(v)
                .is_pending()),
            "step {i}: answered in the step's own frame"
        );
    }
}

// ## m4b-demofix-6 fix round 4 (m4): the fallback carry's own regression, word for word.
/// `select 1`, Enter, `from t` (and with a trailing comment): carried through those edits, the
/// band draws nothing at any caret where Run answers otherwise (the next line makes one
/// statement of both).
#[test]
fn a_statement_continued_on_the_next_line_is_never_drawn_short() {
    for text in ["select 1", "select 1 -- c"] {
        let end = text.len();
        let edits: [(bool, u16, &str); 2] = [(true, 0, "\n"), (true, 0, "from t")];
        carried_through_edits(text, DialectId::Postgres, ClientFlavor::Psql, end, &edits)
            .unwrap_or_else(|e| panic!("{text:?}: {e}"));
        carried_through_edits(text, DialectId::Postgres, ClientFlavor::Psql, 3, &edits)
            .unwrap_or_else(|e| panic!("{text:?} asked inside: {e}"));
    }
}

// ## m5-t28 (R-M5-27, R-M5-34; GC "The band truth rule"): the preview with the subquery oracle
// on. Run resolves with the oracle that parses (`MapOracle::new(_, true)`); the band's oracle
// reads the worker's map and, without it, answers only where no subquery can be named.

use hacivat_sql_editor::preview_with_oracle;
use sql_resolve::subquery::{MapOracle, TreeSubqueryOracle};

/// Run's answer with the subquery oracle (it parses what it needs), as a preview.
fn oracle_preview(
    doc: &sql_split::DocSnapshot,
    at: &ExecAt,
    remembered: Option<CandidateKind>,
) -> hacivat_ui_editor::ExecPreview {
    preview_with_oracle(
        doc,
        at,
        ExecAction::Execute1,
        true,
        remembered,
        &RunPolicy::default(),
        &MapOracle::new(None, true),
    )
    .expect("an oracle that parses always answers")
}

fn subquery_pieces(id: DialectId) -> &'static [&'static str] {
    match id {
        DialectId::Postgres => &[
            "SELECT * FROM (SELECT 1) s;",
            "SELECT (SELECT 2) AS x FROM t;",
            "WITH a AS (SELECT 1 AS x), b AS (SELECT x FROM a) SELECT * FROM b;",
            "SELECT * FROM t WHERE a IN (SELECT b FROM u);",
            "SELECT * FROM t WHERE EXISTS (SELECT 1 FROM u WHERE u.a = t.a);",
            "SELECT 'x (SELECT 1)';",
            "(SELECT 4) UNION (SELECT 5);",
            "\nSELECT 3\n",
            "(",
            ")",
            "'",
            " ",
        ],
        DialectId::MySql => &[
            "SELECT * FROM (SELECT 1) s;",
            "SELECT (SELECT 2) AS x FROM t;",
            "SELECT * FROM t WHERE a IN (SELECT b FROM u);",
            "INSERT INTO t VALUES ((SELECT max(id) FROM u));",
            "SELECT `(SELECT 1)`;",
            "\nSELECT 3\n",
            "(",
            ")",
            " ",
        ],
        _ => &[
            "SELECT * FROM (SELECT 1) s;",
            "SELECT (SELECT 2) AS x FROM t;",
            "WITH a AS (SELECT 1 AS x) SELECT * FROM a;",
            "SELECT [(SELECT 1)];",
            "\nSELECT 3\n",
            "(",
            ")",
            " ",
        ],
    }
}

fn subquery_docs() -> impl Strategy<Value = (DialectId, ClientFlavor, String)> {
    prop_oneof![
        Just((DialectId::Postgres, ClientFlavor::Psql)),
        Just((DialectId::MySql, ClientFlavor::MySqlCli)),
        Just((DialectId::Sqlite, ClientFlavor::Sqlite3)),
    ]
    .prop_flat_map(|(id, flavor)| {
        let n = subquery_pieces(id).len();
        proptest::collection::vec(0..n, 1..6).prop_map(move |ix| {
            (
                id,
                flavor,
                ix.iter().map(|&i| subquery_pieces(id)[i]).collect(),
            )
        })
    })
}

const REMEMBERED: [Option<CandidateKind>; 4] = [
    None,
    Some(CandidateKind::Subquery),
    Some(CandidateKind::FromCaret),
    Some(CandidateKind::WholeScript),
];

/// The preview with the oracle against what execution resolves with it, at one place.
fn oracle_preview_matches_resolve(
    (id, flavor, text): &(DialectId, ClientFlavor, String),
    at: &At,
    remembered: Option<CandidateKind>,
) -> Result<(), TestCaseError> {
    let doc = SqlDocument::new(text.clone(), DialectCtx::new(*id, None), *flavor).snapshot();
    let (exec_at, points) = place(text, at);
    let p = oracle_preview(&doc, &exec_at, remembered);
    let run = resolve(
        &doc,
        &points,
        &ExecPolicy::default(),
        SplitMode::Execution,
        Some(&TreeSubqueryOracle),
        remembered,
    );
    match &run {
        RangeResolution::Units(u) if sent(u) => {
            prop_assert_eq!(p.state, PreviewState::Units, "{:?}", run);
            prop_assert_eq!(p.ranges.to_vec(), ranges(u));
        }
        RangeResolution::Ask {
            candidates,
            preselect,
        } if sent(&candidates[*preselect].units) => {
            prop_assert_eq!(p.state, PreviewState::AskPreselected, "{:?}", run);
            prop_assert_eq!(p.ranges.to_vec(), ranges(&candidates[*preselect].units));
            prop_assert_eq!(p.choices as usize, candidates.len());
        }
        RangeResolution::NothingToRun => prop_assert_eq!(p.state, PreviewState::Nothing),
        _ => prop_assert_eq!(p.state, PreviewState::Uncertain, "{:?}", run),
    }
    Ok(())
}

/// The M3 property with the oracle on, through the real service: once a document's syntax
/// (and its subquery map) landed, the band's answer at every caret, under every remembered
/// chooser kind, is what Run resolves with the oracle there. Then the pure adapter, over
/// random subquery-bearing scripts of the three dialects.
#[gpui::test]
fn preview_truth_with_the_subquery_oracle(cx: &mut TestAppContext) {
    for text in [
        "SELECT * FROM (SELECT 1) s;\nSELECT x FROM t WHERE a IN (SELECT b FROM u) AND EXISTS (SELECT 1 FROM v WHERE v.a = t.a);\n",
        "WITH a AS (SELECT 1 AS x), b AS (SELECT x FROM a) SELECT (SELECT 2), x FROM b;",
    ] {
        let d = Doc::open(cx, text, Some(pg()));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !d.svc.syntax_settled(DOC) {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(2));
            cx.run_until_parked();
            assert!(std::time::Instant::now() < until, "the syntax settles");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let doc = SqlDocument::new(text.to_string(), pg().0, pg().1).snapshot();
        let mut subqueries = 0;
        for remembered in REMEMBERED {
            cx.update(|cx| d.svc.set_remembered_kind(DOC, remembered, cx));
            for c in (0..=text.len()).filter(|&c| text.is_char_boundary(c)) {
                let p = d
                    .preview(&caret(c), ExecAction::Execute1)
                    .unwrap_or_else(|| panic!("{text:?} at {c}: no answer with the map landed"));
                let want = oracle_preview(&doc, &caret(c), remembered);
                assert_eq!(p, want, "{text:?} at {c}, {remembered:?}");
                subqueries += usize::from(
                    remembered == Some(CandidateKind::Subquery)
                        && p.ranges
                            .iter()
                            .any(|r| r.start > 0 && text[..r.start].ends_with('(')),
                );
            }
        }
        assert!(subqueries > 0, "{text:?}: a subquery was offered");
    }
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(cases()));
    runner
        .run(&(subquery_docs(), carets()), |(doc, at)| {
            for remembered in REMEMBERED {
                oracle_preview_matches_resolve(&doc, &at, remembered)?;
            }
            Ok(())
        })
        .unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    /// R-M5-34: under both oracle policies, at every caret, an answer given without the map
    /// (the same-frame copy, a version whose map has not landed) is the oracle's answer: the
    /// band never claims a statement the oracle would narrow.
    #[test]
    fn fast_preview_never_claims_a_statement_the_oracle_would_narrow(
        (id, flavor, text) in subquery_docs(),
    ) {
        let doc = SqlDocument::new(text.clone(), DialectCtx::new(id, None), flavor).snapshot();
        let narrow = ExecPolicy {
            inside: InsidePolicy::SmallestSubqueryOrStatement,
            ..ExecPolicy::default()
        };
        let mut answered = 0;
        for c in (0..=text.len()).filter(|&c| text.is_char_boundary(c)) {
            let at = ExecAt::Carets(smallvec![c]);
            for remembered in REMEMBERED {
                let fast = MapOracle::new(None, false);
                if let Some(p) = preview_with_oracle(
                    &doc,
                    &at,
                    ExecAction::Execute1,
                    true,
                    remembered,
                    &RunPolicy::default(),
                    &fast,
                ) {
                    answered += 1;
                    // ## m5-t28-fr1 (I1 c): without the map the chooser's count may be left
                    // out (0, no hint), never wrong; everything else is the oracle's answer.
                    let mut want = oracle_preview(&doc, &at, remembered);
                    if p.choices == 0 {
                        want.choices = 0;
                    }
                    prop_assert_eq!(p, want, "{:?} at {}", text, c);
                }
            }
            let points = [CaretOrSelection::Caret(TextSize::from(c as u32))];
            let fast = MapOracle::new(None, false);
            let got = resolve(&doc, &points, &narrow, SplitMode::Execution, Some(&fast), None);
            if !fast.missed() {
                let want = resolve(
                    &doc,
                    &points,
                    &narrow,
                    SplitMode::Execution,
                    Some(&TreeSubqueryOracle),
                    None,
                );
                prop_assert_eq!(got, want, "{:?} at {}", text, c);
            }
        }
        prop_assert!(answered > 0);
    }

    /// The band carries an oracle answer from one caret to another only where Run answers the
    /// same (the zone of its innermost subquery), under every remembered kind.
    #[test]
    fn an_oracle_answer_is_drawn_at_another_caret_only_where_run_answers_the_same(
        (id, flavor, text) in subquery_docs(),
        f in any::<u16>(),
    ) {
        let doc = SqlDocument::new(text.clone(), DialectCtx::new(id, None), flavor).snapshot();
        let buf = hacivat_text::TextBuffer::from_str(&text);
        let c0 = offset(&text, f);
        for remembered in REMEMBERED {
            let p0 = oracle_preview(&doc, &ExecAt::Carets(smallvec![c0]), remembered);
            if p0.state == PreviewState::Nothing {
                continue;
            }
            for c in (0..=text.len()).filter(|&c| text.is_char_boundary(c)) {
                if holds_at(&p0, &buf, c) {
                    let p = oracle_preview(&doc, &ExecAt::Carets(smallvec![c]), remembered);
                    prop_assert_eq!(&p, &p0, "{:?}: the answer at {} drawn at {}", text, c0, c);
                }
            }
        }
    }

    /// The same after up to three edits (typed or pasted pieces, bare words aside), with the
    /// oracle on, the chooser remembering nothing or the subquery.
    #[test]
    fn a_carried_oracle_answer_is_drawn_after_edits_only_where_run_answers_the_same(
        (id, flavor, text) in subquery_docs(),
        f in any::<u16>(),
        edits in proptest::collection::vec(
            (any::<bool>(), any::<u16>(), any::<prop::sample::Index>()),
            1..4,
        ),
    ) {
        let c0 = offset(&text, f);
        let edits: Vec<(bool, u16, &str)> = edits
            .iter()
            .map(|&(at_caret, g, k)| {
                (at_caret, g, subquery_pieces(id)[k.index(subquery_pieces(id).len())])
            })
            .collect();
        for remembered in [None, Some(CandidateKind::Subquery)] {
            carried_through_edits_asked(&text, id, flavor, c0, &edits, false, Some(remembered))?;
        }
    }
}

/// R-M5-34 / GC "Threading and stacks": the same-frame copy never parses. Typing into and
/// around a subquery under the cap, and asking the band at every caret in the keystroke's
/// frame (the copy) and after the analysis landed, runs no parse on the UI thread: the
/// parser's record of the last parse on this thread stays empty.
#[gpui::test]
fn fast_path_never_parses(cx: &mut TestAppContext) {
    assert_eq!(sql_parser::limits::last_parse_stack().entry, 0);
    let text = "SELECT * FROM (SELECT 1 FROM t) s WHERE a IN (SELECT b FROM u);\n";
    let mut d = Doc::analysed(cx, text, pg());
    for (i, piece) in ["x", " ", "y", "'", "(", ")", "z"].into_iter().enumerate() {
        let at = if i % 2 == 0 {
            d.text().find(" FROM t").expect("the subquery")
        } else {
            d.text().len() - 2
        };
        d.edit(cx, at..at, piece);
        let now = d.text();
        assert!(d.svc.preview_now(DOC));
        for c in (0..=now.len()).filter(|&c| now.is_char_boundary(c)) {
            let _ = d.preview(&caret(c), ExecAction::Execute1);
        }
        let doc = SqlDocument::new(now.clone(), pg().0, pg().1).snapshot();
        let _ = preview_with(
            &doc,
            &caret(3),
            ExecAction::Execute1,
            true,
            None,
            &RunPolicy::default(),
        );
        cx.run_until_parked();
        for c in (0..=now.len()).filter(|&c| now.is_char_boundary(c)) {
            let _ = d.preview(&caret(c), ExecAction::Execute1);
        }
        assert_eq!(
            sql_parser::limits::last_parse_stack().entry,
            0,
            "a parse ran on the UI thread after {piece:?}"
        );
    }
}

/// GC "The band truth rule" with the oracle on, frame by frame (the PO's band flicker): a
/// statement with a subquery typed key by key, then caret moves into and out of the subquery,
/// with the chooser remembering nothing and then the subquery. In every frame (the keystroke's,
/// after the analysis landed, after the 50 ms ask) the band draws nothing or exactly Run's
/// answer for that text and caret (never the statement where Run would offer the subquery
/// first, nor the reverse); after the 50 ms ask it is drawn once it has started; a caret moved
/// into the subquery gets the subquery in that very frame.
#[gpui::test]
fn typing_a_subquery_keeps_the_band_true_in_every_frame(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    use hacivat_ui_editor::preview::{BandStyle, PREVIEW_DELAY, current};
    for remembered in [None, Some(CandidateKind::Subquery)] {
        let (editor, vcx, svc) = real_editor(cx, "");
        vcx.update(|_, cx| svc.set_remembered_kind(DOC, remembered, cx));
        vcx.run_until_parked();
        let truth = |vcx: &mut gpui::VisualTestContext| {
            let (text, at) = editor.read_with(vcx, |v, _| {
                let s = v.snapshot();
                (s.buffer.to_string_with_bom(), s.selection.main().head)
            });
            let doc = SqlDocument::new(text.clone(), pg().0, pg().1).snapshot();
            let p = oracle_preview(&doc, &caret(at), remembered);
            let style = match p.state {
                PreviewState::Units | PreviewState::AskPreselected => Some(BandStyle::Run),
                PreviewState::Uncertain => Some(BandStyle::Uncertain),
                PreviewState::NoConnection => Some(BandStyle::Offline),
                PreviewState::Nothing => None,
            };
            let units: Vec<_> = p
                .ranges
                .iter()
                .filter(|r| !r.is_empty())
                .map(|r| trimmed(&text, r))
                .collect();
            (text, style.map(|s| (s, units)))
        };
        let band = |vcx: &mut gpui::VisualTestContext, text: &str| {
            editor.read_with(vcx, |v, _| {
                current(v).map(|p| {
                    let units: Vec<_> = p.units.iter().map(|r| trimmed(text, r)).collect();
                    (p.style, units)
                })
            })
        };
        let line = "select ad from sehir where id in (select id from t where x = 'İ') ;";
        let mut started = false;
        for (i, ch) in line.char_indices() {
            editor.update_in(vcx, |v, window, cx| {
                v.replace_text_in_range(None, &ch.to_string(), window, cx);
            });
            let what = format!("{remembered:?} {:?}", &line[..i + ch.len_utf8()]);
            for frame in ["the keystroke", "the analysis landed", "the 50 ms ask"] {
                match frame {
                    "the analysis landed" => vcx.run_until_parked(),
                    "the 50 ms ask" => {
                        vcx.executor().advance_clock(PREVIEW_DELAY);
                        vcx.run_until_parked();
                    }
                    _ => {}
                }
                // ## m5-t28-fr1: a remembered subquery waits for the map of the new text (the
                // pool runs in real time, the clock is fake): then the band is back.
                if frame == "the 50 ms ask" && remembered.is_some() {
                    let (text, _) = truth(vcx);
                    if band(vcx, &text).is_none() {
                        settle_syntax(vcx, &svc);
                    }
                }
                let (text, want) = truth(vcx);
                match band(vcx, &text) {
                    Some(drawn) => {
                        assert_eq!(Some(drawn), want, "{what}: the band at {frame}");
                        started = true;
                    }
                    None => assert!(
                        !started || (remembered.is_some() && frame != "the 50 ms ask"),
                        "{what}: no band after the 50 ms ask"
                    ),
                }
            }
        }
        assert!(started);
        // ## m5-t28-fr1: the map of the last version landed (the pool's threads run in real
        // time).
        settle_syntax(vcx, &svc);
        // Into the subquery, and out of it: the answer in the move's own frame.
        let inner = line.find("id from t").expect("the subquery");
        for at in [inner, 3, inner + 5, line.len() - 2] {
            editor.update(vcx, |v, cx| v.select_range(at..at, cx));
            let (text, want) = truth(vcx);
            assert!(want.is_some());
            assert_eq!(band(vcx, &text), want, "{remembered:?}: moved to {at}");
        }
    }
}

// ## m5-t28-fr1 (C1, I1, I3)

/// Lets the worker's syntax (and its subquery map) of the editor's version land: the pool's
/// threads run in real time while the test's clock is fake (at most a minute).
fn settle_syntax(vcx: &mut gpui::VisualTestContext, svc: &hacivat_sql_editor::SqlLanguageService) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !svc.syntax_settled(DOC) {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(2));
        vcx.run_until_parked();
        assert!(std::time::Instant::now() < until, "the syntax settles");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// What the band draws over the editor's text: its style, its units (as Run reads them), the
/// state of the answer drawn and its chooser count; `None`: no band.
#[allow(clippy::type_complexity)]
fn drawn_band(
    editor: &gpui::Entity<hacivat_ui_editor::EditorView>,
    vcx: &mut gpui::VisualTestContext,
    text: &str,
) -> Option<(
    hacivat_ui_editor::preview::BandStyle,
    Vec<std::ops::Range<usize>>,
    PreviewState,
    u32,
)> {
    use hacivat_ui_editor::preview::{current, state};
    editor.read_with(vcx, |v, _| {
        let plan = current(v)?;
        let st = state(v).last.as_ref().map(|p| p.state)?;
        let units = plan.units.iter().map(|r| trimmed(text, r)).collect();
        Some((plan.style, units, st, plan.choices))
    })
}

/// Run's answer at the editor's text and caret (the oracle parsing what it needs), as the band
/// would draw it.
#[allow(clippy::type_complexity)]
fn run_answer(
    editor: &gpui::Entity<hacivat_ui_editor::EditorView>,
    vcx: &mut gpui::VisualTestContext,
    remembered: Option<CandidateKind>,
) -> (
    String,
    Option<(
        hacivat_ui_editor::preview::BandStyle,
        Vec<std::ops::Range<usize>>,
        PreviewState,
        u32,
    )>,
) {
    use hacivat_ui_editor::preview::BandStyle;
    let (text, at) = editor.read_with(vcx, |v, _| {
        let s = v.snapshot();
        (s.buffer.to_string_with_bom(), s.selection.main().head)
    });
    let doc = SqlDocument::new(text.clone(), pg().0, pg().1).snapshot();
    let p = oracle_preview(&doc, &caret(at), remembered);
    let style = match p.state {
        PreviewState::Units | PreviewState::AskPreselected => Some(BandStyle::Run),
        PreviewState::Uncertain => Some(BandStyle::Uncertain),
        PreviewState::NoConnection => Some(BandStyle::Offline),
        PreviewState::Nothing => None,
    };
    let units: Vec<_> = p
        .ranges
        .iter()
        .filter(|r| !r.is_empty())
        .map(|r| trimmed(&text, r))
        .collect();
    let choices = if p.state == PreviewState::AskPreselected {
        p.choices
    } else {
        0
    };
    let answer = style.map(|s| (s, units, p.state, choices));
    (text, answer)
}

/// C1 frame by frame, with a subquery that really runs alone (qualified names) in a `DELETE`:
/// typed key by key, the caret moved into the subquery, then ` AND t.y = 2` pasted into it (it
/// becomes correlated: Run then sends the whole `DELETE`, at once, without a chooser) and more
/// typed. In every frame the band draws nothing or exactly what Run does there (range, state,
/// chooser count), so it never shows the subquery while Run would delete. With nothing
/// remembered (R-M5-79) no frame is blank once the band started; with the subquery remembered
/// the band is back by the 50 ms ask. The blank frames are counted (the report).
#[gpui::test]
fn a_subquery_band_never_hides_the_statement_run_sends(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    use hacivat_ui_editor::preview::PREVIEW_DELAY;
    let frames = ["the keystroke", "the analysis landed", "the 50 ms ask"];
    for remembered in [None, Some(CandidateKind::Subquery)] {
        let (editor, vcx, svc) = real_editor(cx, "");
        vcx.update(|_, cx| svc.set_remembered_kind(DOC, remembered, cx));
        vcx.run_until_parked();
        let mut blanks = [0usize; 3];
        let mut late = 0usize;
        let mut steps = 0;
        let mut started = false;
        let mut subquery_drawn = false;
        let mut check = |vcx: &mut gpui::VisualTestContext, what: &str| {
            steps += 1;
            for (f, frame) in frames.iter().enumerate() {
                match f {
                    1 => vcx.run_until_parked(),
                    2 => {
                        vcx.executor().advance_clock(PREVIEW_DELAY);
                        vcx.run_until_parked();
                        // The pool runs in real time, the clock is fake: a remembered subquery
                        // waits for the map of the new text (counted as a late frame).
                        let (text, _) = run_answer(&editor, vcx, remembered);
                        if remembered.is_some() && drawn_band(&editor, vcx, &text).is_none() {
                            late += 1;
                            settle_syntax(vcx, &svc);
                        }
                    }
                    _ => {}
                }
                let (text, want) = run_answer(&editor, vcx, remembered);
                match drawn_band(&editor, vcx, &text) {
                    Some(drawn) => {
                        assert_eq!(Some(drawn.clone()), want, "{what}: the band at {frame}");
                        started = true;
                        subquery_drawn |= drawn.1.first().is_some_and(|r| r.start > 0);
                    }
                    None if started => {
                        blanks[f] += 1;
                        assert!(
                            remembered.is_some() && f < 2,
                            "{remembered:?} {what}: no band at {frame}"
                        );
                    }
                    None => {}
                }
            }
        };
        let line = "delete from t where id in (select u.id from u where u.x = 1);";
        for (i, ch) in line.char_indices() {
            editor.update_in(vcx, |v, window, cx| {
                v.replace_text_in_range(None, &ch.to_string(), window, cx);
            });
            check(vcx, &format!("{:?}", &line[..i + ch.len_utf8()]));
        }
        settle_syntax(vcx, &svc);
        let inside = line.find(" = 1").expect("the subquery") + 4;
        editor.update(vcx, |v, cx| v.select_range(inside..inside, cx));
        check(vcx, "the caret moved into the subquery");
        editor.update_in(vcx, |v, window, cx| {
            v.replace_text_in_range(None, " AND t.y = 2", window, cx);
        });
        check(vcx, "pasted ` AND t.y = 2`");
        for ch in [" ", "+", "1"] {
            editor.update_in(vcx, |v, window, cx| {
                v.replace_text_in_range(None, ch, window, cx);
            });
            check(vcx, &format!("typed {ch:?} after the paste"));
        }
        assert!(started);
        assert_eq!(
            subquery_drawn,
            remembered == Some(CandidateKind::Subquery),
            "{remembered:?}: the subquery drawn only when remembered"
        );
        println!(
            "{remembered:?}: blank frames {blanks:?} (late at the 50 ms ask: {late}) of {steps} steps"
        );
    }
}

// ## m5-t28-fr2
/// The chooser's count left out while the map is missing (I1 c) fills in when the map lands:
/// in a two-statement document, a caret moved into a runnable subquery before its map landed
/// draws the statement with no count; the map's landing asks again (no caret move, no timer),
/// and the band then shows Run's chooser count (subquery, statement, whole script).
#[gpui::test]
fn the_choices_hint_fills_in_when_the_map_lands(cx: &mut TestAppContext) {
    use hacivat_ui_editor::{EditorConfig, EditorView};
    let text = "SELECT * FROM (SELECT 1 FROM t) s;\nSELECT 2;\n";
    let svc = hacivat_sql_editor::SqlLanguageService::new();
    svc.set_fast_budget(std::time::Duration::MAX);
    // The parse passes wait: no map lands before the caret moves.
    svc.hold_parse_passes(true);
    let (ctx, flavor) = pg();
    cx.update(|cx| svc.set_sql_context(DOC, ctx, flavor, cx));
    let service: Rc<dyn LanguageService> = svc.clone();
    let (editor, vcx) = cx.add_window_view(move |window, cx| {
        EditorView::new(
            DOC,
            text,
            EditorConfig::default(),
            service,
            Rc::new(|_: &gpui::App| "Console 1".into()),
            window,
            cx,
        )
    });
    editor.update(vcx, |v, cx| v.set_doc_context(support::connected(), cx));
    vcx.run_until_parked();
    let inside = text.find("1 FROM t").expect("the subquery");
    editor.update(vcx, |v, cx| v.select_range(inside..inside, cx));
    let (_, want) = run_answer(&editor, vcx, None);
    let want = want.expect("Run runs or asks here");
    assert_eq!(want.2, PreviewState::AskPreselected);
    assert_eq!(
        want.3, 3,
        "the subquery, the statement and the whole script"
    );
    let before = drawn_band(&editor, vcx, text).expect("a band without the map");
    assert_eq!((&before.1, before.2, before.3), (&want.1, want.2, 0));
    svc.hold_parse_passes(false);
    settle_syntax(vcx, &svc);
    let after = drawn_band(&editor, vcx, text).expect("a band once the map landed");
    assert_eq!(after, want, "the hint is Run's chooser count");
}
