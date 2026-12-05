// ## m5-t40-format
//! M5 Task 40 through the real service: `format`, `keyword_case` and `apply_fix` read the
//! analysis host's snapshot of exactly the asked version on the parse pool; a statement that
//! does not parse is left verbatim and reported; SQLite is keyword case only; a one-click fix is
//! offered only for a fresh `Safe` lint diagnostic, re-verified against the current text, and
//! never applied unverified (the PG oracle busy or unavailable).

mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::TestAppContext;
use hacivat_ui_editor::{
    FixId, FixOutcome, FormatOutcome, FormatScope, LanguageService, Refusal, RequestId, SkipKind,
};
use sql_syntax::Diag;
use support::lang::{LDoc, private_host, replies, wait_until};
use support::{pg, sqlite};

fn applied(text: &str, edits: &[(std::ops::Range<usize>, Arc<str>)]) -> String {
    let mut out = text.to_owned();
    for (r, t) in edits.iter().rev() {
        out.replace_range(r.clone(), t);
    }
    out
}

fn format(
    cx: &mut TestAppContext,
    d: &LDoc,
    scope: FormatScope,
    keyword_case: bool,
) -> FormatOutcome {
    let got = replies::<FormatOutcome>();
    let sink = got.clone();
    let id = cx.update(|cx| {
        let reply = Box::new(move |o, _: &mut gpui::App| sink.borrow_mut().push(o));
        if keyword_case {
            d.svc.keyword_case(d.doc, d.version(), scope, reply, cx)
        } else {
            d.svc.format(d.doc, d.version(), scope, reply, cx)
        }
    });
    assert_ne!(id, RequestId::NONE);
    wait_until(cx, "a format answer", || !got.borrow().is_empty());
    got.borrow()[0].clone()
}

#[gpui::test]
fn reformat_formats_the_statement_at_the_caret_only(cx: &mut TestAppContext) {
    let host = private_host();
    let text = "select a from t;\nselect   b   from   u;\n";
    let d = LDoc::open(cx, &host, text, pg());
    let o = format(cx, &d, FormatScope::Caret(20), false);
    assert_eq!(o.version, d.version());
    assert!(!o.keyword_case_only);
    assert_eq!((o.formatted, o.skipped.len()), (1, 0));
    let after = applied(text, &o.edits);
    assert!(after.starts_with("select a from t;\nSELECT"), "{after}");
    assert!(after.contains("FROM u"), "{after}");
    assert!(o.edits.iter().all(|(r, _)| r.start >= 17), "{:?}", o.edits);
}

#[gpui::test]
fn a_statement_with_a_syntax_error_is_left_verbatim(cx: &mut TestAppContext) {
    let host = private_host();
    let text = "select   1;\nselect from from;\n";
    let d = LDoc::open(cx, &host, text, pg());
    let o = format(cx, &d, FormatScope::Document, false);
    assert_eq!(o.formatted, 1);
    assert_eq!(o.skipped.len(), 1);
    assert_eq!(
        (o.skipped[0].index, o.skipped[0].kind),
        (2, SkipKind::SyntaxError)
    );
    let after = applied(text, &o.edits);
    assert!(after.contains("select from from;"), "{after}");
    assert!(after.starts_with("SELECT 1;"), "{after}");
}

#[gpui::test]
fn sqlite_reformat_changes_keyword_case_only(cx: &mut TestAppContext) {
    let host = private_host();
    let text = "select   a ,b from   t where a = 1;";
    let d = LDoc::open(cx, &host, text, sqlite());
    let o = format(cx, &d, FormatScope::Document, false);
    assert!(o.keyword_case_only);
    let after = applied(text, &o.edits);
    assert_eq!(after, "SELECT   a ,b FROM   t WHERE a = 1;");
    assert_eq!(o.formatted, 1);
}

#[gpui::test]
fn keyword_case_upper_cases_the_selection_statements(cx: &mut TestAppContext) {
    let host = private_host();
    let text = "select 1;\nselect ıd from t;\nselect 3;";
    let d = LDoc::open(cx, &host, text, pg());
    let o = format(
        cx,
        &d,
        FormatScope::Selections(std::iter::once(12..14).collect()),
        true,
    );
    assert!(o.keyword_case_only);
    // Only the selection's statement; the Turkish name keeps its letters.
    assert_eq!(
        applied(text, &o.edits),
        "select 1;\nSELECT ıd FROM t;\nselect 3;"
    );
}

#[gpui::test]
fn a_request_for_an_older_version_is_declined(cx: &mut TestAppContext) {
    let host = private_host();
    let mut d = LDoc::open(cx, &host, "select 1", pg());
    let old = d.version();
    d.edit(cx, 8..8, " ");
    let id = cx.update(|cx| {
        d.svc.format(
            d.doc,
            old,
            FormatScope::Document,
            Box::new(|_, _| panic!("no reply")),
            cx,
        )
    });
    assert_eq!(id, RequestId::NONE);
}

/// The lint diagnostics of `code` at the editor's version, once they landed.
fn lint_diag(cx: &mut TestAppContext, d: &LDoc, code: &str) -> Diag {
    let code = code.to_owned();
    d.wait_diags(cx, "the lint diagnostic", |ds| {
        ds.iter().any(|(_, c)| *c == code)
    });
    d.svc
        .analysis_diagnostics(d.doc, d.version(), 0..usize::MAX)
        .into_iter()
        .find(|x| *x.code == *code)
        .expect("the diagnostic")
}

fn fix(cx: &mut TestAppContext, d: &LDoc, id: FixId) -> FixOutcome {
    let got = replies::<FixOutcome>();
    let sink = got.clone();
    cx.update(|cx| {
        d.svc.apply_fix(
            d.doc,
            d.version(),
            id,
            Box::new(move |o, _| sink.borrow_mut().push(o)),
            cx,
        )
    });
    wait_until(cx, "a fix answer", || !got.borrow().is_empty());
    got.borrow()[0].clone()
}

const NULL_CMP: &str = "lint.correctness.null-comparison";

#[gpui::test]
fn a_safe_fix_is_offered_verified_and_applied(cx: &mut TestAppContext) {
    let host = private_host();
    let text = "SELECT * FROM t WHERE a = NULL;";
    let d = LDoc::open(cx, &host, text, pg());
    let diag = lint_diag(cx, &d, NULL_CMP);
    let ids = d.svc.fix_ids(d.doc, d.version(), &diag);
    assert_eq!(ids.len(), 1);
    // The same diagnostic asked again keeps its id.
    assert_eq!(d.svc.fix_ids(d.doc, d.version(), &diag), ids);
    match fix(cx, &d, ids[0]) {
        FixOutcome::Edits { version, edits } => {
            assert_eq!(version, d.version());
            assert_eq!(applied(text, &edits), "SELECT * FROM t WHERE a IS NULL;");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn an_unsafe_fix_gets_no_id(cx: &mut TestAppContext) {
    let host = private_host();
    let d = LDoc::open(cx, &host, "WITH u AS (SELECT 1) SELECT 2;", pg());
    let diag = lint_diag(cx, &d, "lint.suspicious.unused-cte");
    assert!(!diag.fixes.is_empty(), "the rule offers its (Unsafe) fix");
    assert!(d.svc.fix_ids(d.doc, d.version(), &diag).is_empty());
}

/// C-M5-9: after an edit, a diagnostic is mapped (no fix) and an id given before is stale.
#[gpui::test]
fn a_fix_of_an_older_text_is_never_applied(cx: &mut TestAppContext) {
    let host = private_host();
    let mut d = LDoc::open(cx, &host, "SELECT * FROM t WHERE a = NULL;", pg());
    let diag = lint_diag(cx, &d, NULL_CMP);
    let ids = d.svc.fix_ids(d.doc, d.version(), &diag);
    assert_eq!(ids.len(), 1);
    d.edit(cx, 0..0, "  ");
    let mapped = d
        .svc
        .analysis_diagnostics(d.doc, d.version(), 0..usize::MAX)
        .into_iter()
        .find(|x| *x.code == *NULL_CMP);
    if let Some(m) = mapped
        && m.fixes.is_empty()
    {
        assert!(d.svc.fix_ids(d.doc, d.version(), &m).is_empty());
    }
    // The old diagnostic at the new version: not fresh.
    assert!(d.svc.fix_ids(d.doc, d.version(), &diag).is_empty());
    assert_eq!(fix(cx, &d, ids[0]), FixOutcome::Refused(Refusal::Stale));
    assert_eq!(d.text(), "  SELECT * FROM t WHERE a = NULL;");
}

#[gpui::test]
fn a_fix_is_refused_when_the_oracle_is_unavailable(cx: &mut TestAppContext) {
    let host = private_host();
    let d = LDoc::open(cx, &host, "SELECT * FROM t WHERE a = NULL;", pg());
    let diag = lint_diag(cx, &d, NULL_CMP);
    let ids = d.svc.fix_ids(d.doc, d.version(), &diag);
    d.svc.simulate_oracle_unavailable(true);
    assert_eq!(
        fix(cx, &d, ids[0]),
        FixOutcome::Refused(Refusal::NotVerified)
    );
    d.svc.simulate_oracle_unavailable(false);
    assert!(matches!(fix(cx, &d, ids[0]), FixOutcome::Edits { .. }));
}

/// R-M5-28: with 200 diagnostics jobs queued on libpg_query's thread, the fix's verification
/// (`FixVerify`) overtakes them: its answer lands while most are still queued.
#[gpui::test]
fn a_fix_overtakes_queued_diagnostics_jobs(cx: &mut TestAppContext) {
    let host = private_host();
    let d = LDoc::open(cx, &host, "SELECT * FROM t WHERE a = NULL;", pg());
    let diag = lint_diag(cx, &d, NULL_CMP);
    let ids = d.svc.fix_ids(d.doc, d.version(), &diag);
    let load = hacivat_sql_editor::OracleLoad::new(200, Duration::from_millis(10));
    let outcome = fix(cx, &d, ids[0]);
    let left = hacivat_sql_editor::OracleLoad::queued();
    drop(load);
    assert!(matches!(outcome, FixOutcome::Edits { .. }), "{outcome:?}");
    assert!(
        left > 100,
        "the fix waited for the diagnostics jobs: {left} left"
    );
}

// ## m5-t40-fr1 ------------------------------------------------------------------------------

/// A diagnostics reader: one `lint.correctness.null-comparison` on each `= NULL`, with two
/// candidate fixes (a Safe rule's diagnostic the user must pick from: never one click).
fn two_fix_diagnostics(
    a: &sql_sema::Analysis,
    f: sql_sema::FileId,
    _range: sql_text::TextRange,
    // ## m5-t39x (merge, named exception): the T39 reader shape (the PG oracle).
    _oracle: Option<&dyn sql_ide::diagnostics::PgFirstError>,
) -> Result<Vec<Diag>, sql_sema::Cancelled> {
    let text = a.text(f)?.unwrap_or_else(|| Arc::from(""));
    let mut out = Vec::new();
    for (at, _) in text.match_indices("= NULL") {
        let r = sql_text::TextRange::new(
            sql_text::TextSize::from(at as u32),
            sql_text::TextSize::from(at as u32 + 1),
        );
        let fix = |words: &str| sql_syntax::Fix {
            code: Arc::from("null-comparison.is-null"),
            edits: vec![sql_text::TextEdit {
                delete: r,
                insert: words.to_owned(),
            }],
        };
        out.push(Diag {
            range: r,
            severity: sql_syntax::Severity::Warning,
            source: sql_syntax::DiagSource::Lint,
            code: Arc::from(NULL_CMP),
            args: Default::default(),
            fixes: [fix("IS"), fix("IS NOT")].into_iter().collect(),
        });
    }
    Ok(out)
}

/// I4a: a Safe rule's diagnostic with several candidate fixes gets no one-click id.
#[gpui::test]
fn a_diagnostic_with_several_candidate_fixes_gets_no_id(cx: &mut TestAppContext) {
    let host = private_host();
    let d = LDoc::open(cx, &host, "SELECT * FROM t WHERE a = NULL;", pg());
    d.svc.set_readers(hacivat_sql_editor::Readers {
        diagnostics: two_fix_diagnostics,
        ..hacivat_sql_editor::Readers::default()
    });
    cx.update(|cx| d.svc.refresh(d.doc, cx));
    let diag = lint_diag(cx, &d, NULL_CMP);
    assert_eq!(diag.fixes.len(), 2);
    assert!(d.svc.fix_ids(d.doc, d.version(), &diag).is_empty());
    // As the editor draws it: no Apply fix.
    let drawn = d
        .svc
        .editor_diagnostics(d.doc, d.version(), 0..usize::MAX, &|x| {
            x.code.to_string().into()
        });
    assert!(!drawn.is_empty());
    assert!(drawn.iter().all(|e| e.fixes.is_empty()), "{drawn:?}");
}

/// I4d (data half): the editor's diagnostics carry the one-click fix of a Safe diagnostic and
/// none of an Unsafe one, and the id they carry applies as verified edits.
#[gpui::test]
fn editor_diagnostics_carry_exactly_the_one_click_fixes(cx: &mut TestAppContext) {
    let host = private_host();
    let text = "WITH u AS (SELECT 1) SELECT * FROM t WHERE a = NULL;";
    let d = LDoc::open(cx, &host, text, pg());
    lint_diag(cx, &d, NULL_CMP);
    lint_diag(cx, &d, "lint.suspicious.unused-cte");
    let drawn = d
        .svc
        .editor_diagnostics(d.doc, d.version(), 0..usize::MAX, &|x| {
            x.code.to_string().into()
        });
    let of = |code: &str| {
        drawn
            .iter()
            .find(|e| e.code.as_deref() == Some(code))
            .unwrap_or_else(|| panic!("{code} in {drawn:?}"))
            .clone()
    };
    let null = of(NULL_CMP);
    assert_eq!(null.fixes.len(), 1);
    assert_eq!(null.source, hacivat_ui_editor::DiagSource::Lint);
    assert!(of("lint.suspicious.unused-cte").fixes.is_empty());
    match fix(cx, &d, null.fixes[0]) {
        FixOutcome::Edits { edits, .. } => assert_eq!(
            applied(text, &edits),
            "WITH u AS (SELECT 1) SELECT * FROM t WHERE a IS NULL;"
        ),
        other => panic!("{other:?}"),
    }
}

/// I4b (C-M5-9, the second line of defence): at an unchanged version, a fix whose diagnostic
/// text is not the remembered one is refused by the job's own text check.
#[gpui::test]
fn the_fix_job_rechecks_the_diagnostic_text(cx: &mut TestAppContext) {
    let host = private_host();
    let d = LDoc::open(cx, &host, "SELECT * FROM t WHERE a = NULL;", pg());
    let diag = lint_diag(cx, &d, NULL_CMP);
    let id = d.svc.fix_ids(d.doc, d.version(), &diag)[0];
    d.svc.set_fix_expected_text(d.doc, id, "<>");
    assert_eq!(fix(cx, &d, id), FixOutcome::Refused(Refusal::Stale));
}

/// I3, ## m5-t40-fr2: keyword case over the whole document (and a SQLite reformat, which is
/// keyword case) makes one `normalize_keywords` call per run of at most 2,000 statements (each
/// call splits the whole text, so one per statement was quadratic), counted, not timed.
#[gpui::test]
fn keyword_case_scales_linearly(cx: &mut TestAppContext) {
    let host = private_host();
    for (n, runs) in [(500usize, 1usize), (2000, 1), (4500, 3)] {
        let text: String = (0..n)
            .map(|i| format!("select c{i} from t where a = {i};\n"))
            .collect();
        let d = LDoc::open(cx, &host, &text, sqlite());
        let o = format(cx, &d, FormatScope::Document, false);
        assert_eq!((o.formatted as usize, o.selected as usize), (n, n));
        assert_eq!(d.svc.normalize_calls(), runs, "sqlite, {n} statements");
        let d = LDoc::open(cx, &host, &text, pg());
        let o = format(cx, &d, FormatScope::Document, true);
        assert_eq!(o.formatted as usize, n);
        assert_eq!(
            d.svc.normalize_calls(),
            runs,
            "pg keyword case, {n} statements"
        );
    }
}

/// ## m5-t40-fr2: keyword case on text already in upper case changes nothing, but its scope
/// held a statement ("Already formatted", not "No statement to format here"); a caret between
/// statements selects none.
#[gpui::test]
fn the_scope_says_already_formatted_or_nothing_here(cx: &mut TestAppContext) {
    let host = private_host();
    let text = "SELECT a FROM t;\n\nSELECT b FROM u;";
    let d = LDoc::open(cx, &host, text, pg());
    let o = format(cx, &d, FormatScope::Caret(3), true);
    assert!(o.edits.is_empty());
    assert_eq!((o.formatted, o.selected), (0, 1));
    let o = format(cx, &d, FormatScope::Caret(17), true);
    assert_eq!(o.selected, 0);
}

// ## m5-t39x-fr1 (M2)
/// A push's fix ids are found in one pass over hashed lookups: 1000 fresh one-click findings
/// get 1000 distinct ids in bounded time (twice: the second time all are found), the same as
/// asked one by one, and a finding repeated in the batch shares its id.
#[gpui::test]
fn the_fix_ids_of_a_large_push_take_one_pass(cx: &mut TestAppContext) {
    const N: usize = 1000;
    let host = private_host();
    let text: String = (0..N)
        .map(|i| format!("SELECT * FROM t WHERE a{i} = NULL;\n"))
        .collect();
    let d = LDoc::open(cx, &host, &text, pg());
    d.wait_diags(cx, "the lint diagnostics of every statement", |ds| {
        ds.iter().filter(|(_, c)| *c == NULL_CMP).count() == N
    });
    let diags: Vec<Diag> = d
        .svc
        .analysis_diagnostics(d.doc, d.version(), 0..usize::MAX)
        .into_iter()
        .filter(|x| *x.code == *NULL_CMP)
        .collect();
    assert_eq!(diags.len(), N);
    let started = std::time::Instant::now();
    let ids = d.svc.fix_ids_of(d.doc, d.version(), &diags);
    let again = d.svc.fix_ids_of(d.doc, d.version(), &diags);
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(2),
        "two passes over {N} took {took:?}"
    );
    let distinct: std::collections::HashSet<FixId> = ids
        .iter()
        .map(|i| {
            assert_eq!(i.len(), 1);
            i[0]
        })
        .collect();
    assert_eq!(distinct.len(), N);
    assert_eq!(ids, again);
    assert_eq!(d.svc.fix_ids(d.doc, d.version(), &diags[N / 2]), ids[N / 2]);
    let twice = d
        .svc
        .fix_ids_of(d.doc, d.version(), &[diags[1].clone(), diags[1].clone()]);
    assert_eq!(twice, vec![ids[1].clone(), ids[1].clone()]);
}
