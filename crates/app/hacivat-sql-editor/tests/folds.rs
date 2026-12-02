//! M3c Task 32: the foldable ranges of a script from its split (UI-EDIT-10 candidates; NOTES
//! surface 15): statements, blocks, block comments and `-- region` markers, each spanning at
//! least two lines and hiding one (PO ruling R-DF-9, which replaced M3c-43's three).

mod support;

use gpui::TestAppContext;
use hacivat_sql_editor::folding_ranges;
use hacivat_text::{FoldKind, FoldRange};
use hacivat_ui_editor::LanguageService as _;
use sql_split::SqlDocument;
use support::{DOC, Doc, mysql, pg};

fn ranges(
    text: &str,
    (ctx, flavor): (sql_dialect::DialectCtx, sql_dialect::ClientFlavor),
) -> Vec<FoldRange> {
    let doc = SqlDocument::new(text.to_string(), ctx, flavor).snapshot();
    folding_ranges(&doc)
}

/// The kinds and texts of the ranges.
fn texts(text: &str, r: &[FoldRange]) -> Vec<(FoldKind, String)> {
    r.iter()
        .map(|f| (f.kind, text[f.range.clone()].to_string()))
        .collect()
}

fn at(text: &str, needle: &str) -> usize {
    text.find(needle).unwrap_or_else(|| panic!("{needle:?}"))
}

#[test]
fn sql_folding_ranges_from_the_split() {
    let text = "\
-- region totals
SELECT id,
  total
FROM orders;
SELECT 1;
SELECT a
FROM b;
-- endregion
/* one
   two
   three */
SELECT *
FROM (
  SELECT 1
  FROM u
) s
WHERE x
  AND y;
/* a
   b */
";
    let r = ranges(text, pg());
    let got = texts(text, &r);
    // Sorted by start, the outer one first on a shared start.
    let starts: Vec<usize> = r.iter().map(|f| f.range.start).collect();
    let mut sorted = starts.clone();
    sorted.sort_unstable();
    assert_eq!(starts, sorted);
    assert!(
        got.contains(&(
            FoldKind::Region,
            text[at(text, "-- region")..at(text, "-- endregion") + "-- endregion".len()]
                .to_string()
        )),
        "{got:#?}"
    );
    // The 3-line statement folds from its first token to its terminator.
    assert!(
        got.contains(&(
            FoldKind::Statement,
            "SELECT id,\n  total\nFROM orders;".to_string()
        )),
        "{got:#?}"
    );
    // A statement of one line does not fold; one of two lines does (## m4b-demofix-8, F26,
    // R-DF-9).
    assert!(!got.iter().any(|(_, t)| t.starts_with("SELECT 1;")));
    assert!(
        got.contains(&(FoldKind::Statement, "SELECT a\nFROM b;".to_string())),
        "{got:#?}"
    );
    // Block comments of three lines and of two lines fold.
    assert!(got.contains(&(FoldKind::Comment, "/* one\n   two\n   three */".to_string())));
    assert!(got.contains(&(FoldKind::Comment, "/* a\n   b */".to_string())));
    // The subquery's block: from its `(` to before its `)` (the closing line stays visible).
    let open = at(text, "FROM (") + 5;
    let close = at(text, ") s");
    assert!(
        r.contains(&FoldRange {
            range: open..close,
            kind: FoldKind::Block
        }),
        "{got:#?}"
    );
    // The statement around it folds too.
    assert!(got.contains(&(
        FoldKind::Statement,
        text[at(text, "SELECT *")..at(text, "AND y;") + 6].to_string()
    )));
    // Every range spans at least two lines.
    for f in &r {
        let lines = text[f.range.clone()].matches('\n').count() + 1;
        assert!(lines >= 2, "{f:?}");
    }
}

#[test]
fn begin_end_case_and_dollar_bodies_are_blocks() {
    let text = "\
CREATE FUNCTION f() RETURNS int AS $$
BEGIN
  RETURN 1;
END
$$ LANGUAGE plpgsql;
SELECT CASE
  WHEN a THEN 1
  ELSE 2
END
FROM t;
";
    let got = texts(text, &ranges(text, pg()));
    // The dollar-quoted body.
    assert!(
        got.iter()
            .any(|(k, t)| *k == FoldKind::Block && t.starts_with("$$\nBEGIN")),
        "{got:#?}"
    );
    // CASE … END: from CASE to before the END line.
    assert!(
        got.iter()
            .any(|(k, t)| *k == FoldKind::Block && t.starts_with("CASE\n  WHEN")),
        "{got:#?}"
    );

    let my = "\
CREATE PROCEDURE p()
BEGIN
  SELECT 1;
  SELECT 2;
END;
";
    let got = texts(my, &ranges(my, mysql()));
    assert!(
        got.iter()
            .any(|(k, t)| *k == FoldKind::Block && t.starts_with("BEGIN\n")),
        "{got:#?}"
    );
}

#[test]
fn an_unclosed_region_or_paren_folds_nothing() {
    let text = "-- region open\nSELECT 1;\nSELECT 2;\nSELECT 3;\nSELECT (\n1\n,\n2;\n";
    let got = texts(text, &ranges(text, pg()));
    assert!(!got.iter().any(|(k, _)| *k == FoldKind::Region), "{got:#?}");
    assert!(!got.iter().any(|(_, t)| t.starts_with("(")), "{got:#?}");
}

/// Through the service: the analysis's ranges at its version, mapped through the edits since
/// while the editor is ahead of it.
#[gpui::test]
fn the_service_answers_the_ranges_at_the_editors_version(cx: &mut TestAppContext) {
    let text = "SELECT a,\n  b\nFROM t;\n";
    let mut d = Doc::analysed(cx, text, pg());
    let now = d.svc.folding_ranges(DOC, d.version());
    assert_eq!(
        now.iter()
            .map(|f| (f.range.clone(), f.kind))
            .collect::<Vec<_>>(),
        vec![(0..text.len() - 1, FoldKind::Statement)]
    );
    // Typed at its start, before the next analysis lands: mapped as the editor maps a fold,
    // the new line above it (fix round 1, M10).
    d.edit(cx, 0..0, "-- x\n");
    let mapped = d.svc.folding_ranges(DOC, d.version());
    assert_eq!(mapped[0].range, 5..text.len() + 4);
    // The next analysis has the statement from its first token.
    cx.run_until_parked();
    let fresh = d.svc.folding_ranges(DOC, d.version());
    assert_eq!(fresh[0].range, 5..text.len() + 4);
}

/// Fix round 1 (I4): a blank line ends a run of `--` comment lines, whatever the lexer folds
/// into one break token.
#[test]
fn a_blank_line_ends_a_run_of_comment_lines() {
    for nl in ["\n", "\r\n"] {
        let text = ["-- a", "-- b", "", "-- c", "-- d", "-- e", "SELECT 1;", ""].join(nl);
        let got = texts(&text, &ranges(&text, pg()));
        let comments: Vec<&String> = got
            .iter()
            .filter(|(k, _)| *k == FoldKind::Comment)
            .map(|(_, t)| t)
            .collect();
        // Two runs: the two-line one folds too (R-DF-9).
        assert_eq!(
            comments,
            vec![
                &["-- a", "-- b"].join(nl),
                &["-- c", "-- d", "-- e"].join(nl)
            ],
            "{nl:?}: {got:#?}"
        );
    }
}

/// Fix round 1 (M12): a `CASE` left open at a `;` never pairs with a later plain `END`.
#[test]
fn an_unclosed_case_never_pairs_with_a_later_end() {
    let text = "SELECT CASE\n  WHEN a THEN 1\n;\nSELECT 2;\nEND;\n";
    let got = texts(text, &ranges(text, pg()));
    assert!(
        !got.iter()
            .any(|(k, t)| *k == FoldKind::Block && t.starts_with("CASE")),
        "{got:#?}"
    );
}

/// Fix round 1 (M6): the blocks inside a dollar-quoted body fold too, and `IF … END IF`
/// and `LOOP … END LOOP` are blocks; `IF EXISTS` and `IF(` are not.
#[test]
fn blocks_inside_dollar_bodies_and_if_and_loop_blocks() {
    let text = "\
CREATE FUNCTION f() RETURNS int AS $$
BEGIN
  IF x THEN
    RETURN 1;
    RETURN 2;
  END IF;
  LOOP
    EXIT;
    EXIT;
  END LOOP;
  RETURN 3;
END
$$ LANGUAGE plpgsql;
DROP TABLE IF EXISTS t;
SELECT IF(a,
  1,
  2);
";
    let got = texts(text, &ranges(text, pg()));
    let blocks: Vec<&str> = got
        .iter()
        .filter(|(k, _)| *k == FoldKind::Block)
        .map(|(_, t)| t.as_str())
        .collect();
    assert!(
        blocks.iter().any(|t| t.starts_with("BEGIN\n  IF")),
        "{blocks:#?}"
    );
    assert!(
        blocks.iter().any(|t| t.starts_with("IF x THEN")),
        "{blocks:#?}"
    );
    assert!(
        blocks.iter().any(|t| t.starts_with("LOOP\n")),
        "{blocks:#?}"
    );
    assert!(
        !blocks.iter().any(|t| t.starts_with("IF EXISTS")),
        "{blocks:#?}"
    );
    // The `IF(` call's parentheses fold as a group, never as an IF block.
    assert!(!blocks.iter().any(|t| t.starts_with("IF(")), "{blocks:#?}");
    let all = ranges(text, pg());
    for f in &all {
        assert!(f.range.end <= text.len());
        assert!(text.is_char_boundary(f.range.start) && text.is_char_boundary(f.range.end));
    }
}

/// ## m4b-demofix-8 (F26, R-DF-9): PO demo F26. Two two-line statements both fold (Fold all
/// folded only the first, and the second showed no chevron); a two-line `--` run folds; a
/// block whose `)` starts its second line hides nothing and is no range; one line never folds.
#[test]
fn two_line_ranges_fold_one_line_ranges_do_not() {
    let text = "\
select *
from demo_sehir;
select count(*)
from demo_sehir;
-- one
-- two
select (
) s;
select 1;
";
    let got = texts(text, &ranges(text, pg()));
    for stmt in [
        "select *\nfrom demo_sehir;",
        "select count(*)\nfrom demo_sehir;",
    ] {
        assert!(
            got.contains(&(FoldKind::Statement, stmt.to_string())),
            "{stmt:?}: {got:#?}"
        );
    }
    assert!(
        got.contains(&(FoldKind::Comment, "-- one\n-- two".to_string())),
        "{got:#?}"
    );
    assert!(
        !got.iter()
            .any(|(k, t)| *k == FoldKind::Block && t.starts_with('(')),
        "{got:#?}"
    );
    assert!(
        !got.iter().any(|(_, t)| t.starts_with("select 1")),
        "{got:#?}"
    );
    // Every range hides a line as the editor reads it.
    let buf = hacivat_text::TextBuffer::from_str(text);
    for f in ranges(text, pg()) {
        assert!(hacivat_text::fold::can_fold(&buf, &f.range), "{f:?}");
    }
}

// ## m5-t24: parser folds (UI-EDIT-10 candidates).

/// The service's ranges at the editor's version, as `(kind, text)`.
fn service_texts(d: &Doc) -> Vec<(FoldKind, String)> {
    let text = d.text();
    texts(&text, &d.svc.folding_ranges(DOC, d.version()))
}

/// R-DF-9 with parser folds: once the trees land, the two-line statements and the two-line
/// `--` run still fold, a `(` whose `)` starts the second line is still no range, a one-line
/// statement still never folds, and every range hides a line as the editor reads it.
#[gpui::test]
fn parser_folds_keep_two_line_folds(cx: &mut TestAppContext) {
    let text = "\
select *
from demo_sehir;
select count(*)
from demo_sehir;
-- one
-- two
select (
) s;
select 1;
";
    let d = Doc::analysed(cx, text, pg());
    support::settle_syntax(cx, &d);
    let got = service_texts(&d);
    for stmt in [
        "select *\nfrom demo_sehir;",
        "select count(*)\nfrom demo_sehir;",
    ] {
        assert!(
            got.contains(&(FoldKind::Statement, stmt.to_string())),
            "{stmt:?}: {got:#?}"
        );
    }
    assert!(
        got.contains(&(FoldKind::Comment, "-- one\n-- two".to_string())),
        "{got:#?}"
    );
    assert!(
        !got.iter()
            .any(|(k, t)| *k == FoldKind::Block && t.starts_with('(')),
        "{got:#?}"
    );
    assert!(
        !got.iter().any(|(_, t)| t.starts_with("select 1")),
        "{got:#?}"
    );
    let buf = hacivat_text::TextBuffer::from_str(text);
    for f in d.svc.folding_ranges(DOC, d.version()).iter() {
        assert!(hacivat_text::fold::can_fold(&buf, &f.range), "{f:?}");
    }
}

/// The parser's candidates replace the token rules' blocks where a tree exists: `INSERT …
/// VALUES` rows and a MySQL procedure's `BEGIN … END` under a client `DELIMITER` fold (the
/// token rules fold neither); a dollar-quoted body and the PL/pgSQL blocks inside it keep the
/// token rules' folds (the tree does not read them).
#[gpui::test]
fn values_rows_and_a_delimiter_procedure_fold_once_the_trees_land(cx: &mut TestAppContext) {
    let text = "\
INSERT INTO t (a, b) VALUES
  (1, 'a'),
  (2, 'b'),
  (3, 'c');
DELIMITER $$
CREATE PROCEDURE p()
BEGIN
  SELECT 1;
  SELECT 2;
END$$
DELIMITER ;
";
    let rows = "(1, 'a'),\n  (2, 'b'),\n  (3, 'c')";
    let body = "BEGIN\n  SELECT 1;\n  SELECT 2;\n";
    let d = Doc::analysed(cx, text, mysql());
    let token = service_texts(&d);
    assert!(
        !token.iter().any(|(_, t)| t == rows || t == body),
        "the token rules fold neither: {token:#?}"
    );
    support::settle_syntax(cx, &d);
    let got = service_texts(&d);
    assert!(
        got.contains(&(FoldKind::Block, rows.to_string())),
        "{got:#?}"
    );
    assert!(
        got.contains(&(FoldKind::Block, body.to_string())),
        "{got:#?}"
    );

    let text = "\
CREATE FUNCTION f() RETURNS int AS $$
BEGIN
  IF x THEN
    RETURN 1;
  END IF;
END
$$ LANGUAGE plpgsql;
";
    let d = Doc::analysed(cx, text, pg());
    let token = service_texts(&d);
    support::settle_syntax(cx, &d);
    let got = service_texts(&d);
    for f in &token {
        assert!(got.contains(f), "{f:?} kept: {got:#?}");
    }
    assert!(
        got.iter()
            .any(|(k, t)| *k == FoldKind::Block && t.starts_with("IF x")),
        "{got:#?}"
    );
}

/// A statement without a tree keeps the token rules' candidates: in the reduced tier only the
/// viewport's statements are parsed (R-M5-16), so of two equal `INSERT … VALUES` statements the
/// one in view folds its rows and the other does not, and both keep their statement folds.
#[gpui::test]
fn statement_without_tree_keeps_token_folds(cx: &mut TestAppContext) {
    use hacivat_ui_editor::{DocContext, Tier};
    let one = "INSERT INTO t (a) VALUES\n  (1),\n  (2);\n";
    let text = format!("{one}{}{one}", "SELECT 1;\n".repeat(50));
    let d = Doc::open(cx, &text, Some(pg()));
    cx.update(|cx| {
        d.svc.set_context(
            DOC,
            DocContext {
                connected: true,
                tier: Tier::Reduced,
            },
            cx,
        )
    });
    support::settle_syntax(cx, &d);
    let rows = |d: &Doc| -> Vec<usize> {
        d.svc
            .folding_ranges(DOC, d.version())
            .iter()
            .filter(|f| d.text()[f.range.clone()] == *"(1),\n  (2)")
            .map(|f| f.range.start)
            .collect()
    };
    assert!(
        rows(&d).is_empty(),
        "no viewport yet: no tree, no rows fold"
    );
    // The gutter asks statements for the first lines only.
    d.svc.statements(DOC, d.version(), 0..one.len());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while rows(&d).is_empty() {
        support::step(cx, 2);
        assert!(std::time::Instant::now() < until, "the viewport's tree");
    }
    assert_eq!(rows(&d), [one.find("(1)").unwrap()], "only the parsed one");
    let statements: Vec<_> = d
        .svc
        .folding_ranges(DOC, d.version())
        .iter()
        .filter(|f| f.kind == FoldKind::Statement)
        .map(|f| d.text()[f.range.clone()].to_string())
        .collect();
    assert_eq!(statements, [one.trim_end(), one.trim_end()]);
}

/// An editor over the service, as the console builds it.
fn real_editor<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    sql: (sql_dialect::DialectCtx, sql_dialect::ClientFlavor),
) -> (
    gpui::Entity<hacivat_ui_editor::EditorView>,
    &'a mut gpui::VisualTestContext,
    std::rc::Rc<hacivat_sql_editor::SqlLanguageService>,
) {
    use hacivat_ui_editor::{EditorConfig, EditorView, LanguageService};
    let svc = hacivat_sql_editor::SqlLanguageService::new();
    svc.set_fast_budget(std::time::Duration::MAX);
    cx.update(|cx| svc.set_sql_context(DOC, sql.0, sql.1, cx));
    let service: std::rc::Rc<dyn LanguageService> = svc.clone();
    let text = text.to_string();
    let (editor, vcx) = cx.add_window_view(move |window, cx| {
        EditorView::new(
            DOC,
            &text,
            EditorConfig::default(),
            service,
            std::rc::Rc::new(|_: &gpui::App| "Console 1".into()),
            window,
            cx,
        )
    });
    editor.update(vcx, |v, cx| v.set_doc_context(support::connected(), cx));
    vcx.run_until_parked();
    (editor, vcx, svc)
}

/// Waits until the editor's syntax settled, moving the fake clock.
fn settle_editor(vcx: &mut gpui::VisualTestContext, svc: &hacivat_sql_editor::SqlLanguageService) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !svc.syntax_settled(DOC) {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(2));
        vcx.run_until_parked();
        assert!(std::time::Instant::now() < until, "the syntax settles");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// The parser's answer reaches the editor without an edit (its own repaint asks the ranges
/// again), and never moves the band; a fold the user's edit dropped is not restored by a
/// parser answer that lands later, and a landing never moves the caret, the folds or the view
/// (the Still Focus Rule, R-DF-8).
#[gpui::test]
fn late_parser_answer_never_restores_a_dropped_fold(cx: &mut TestAppContext) {
    use hacivat_ui_editor::preview::current;
    let text = "INSERT INTO t (a) VALUES\n  (1),\n  (2),\n  (3);\nSELECT a,\n  b\nFROM t;\n";
    let (editor, vcx, svc) = real_editor(cx, text, pg());
    // Line 1 heads the rows fold, which only the parser gives.
    assert!(
        !editor.update(vcx, |v, cx| v.toggle_fold_at(1, cx)),
        "no tree yet: no rows fold"
    );
    let caret = text.find("SELECT a").unwrap();
    editor.update(vcx, |v, cx| v.select_range(caret..caret, cx));
    vcx.executor()
        .advance_clock(hacivat_ui_editor::preview::PREVIEW_DELAY);
    vcx.run_until_parked();
    let band = editor.read_with(vcx, |v, _| current(v));
    assert!(band.is_some(), "the band shows the statement");
    settle_editor(vcx, &svc);
    assert_eq!(
        editor.read_with(vcx, |v, _| current(v)),
        band,
        "a landed syntax never moves the band"
    );
    assert!(
        editor.update(vcx, |v, cx| v.toggle_fold_at(1, cx)),
        "the landed tree's rows fold, without an edit"
    );
    // Folded: the rows, and the third statement's own fold.
    assert!(editor.update(vcx, |v, cx| v.toggle_fold_at(4, cx)));
    let folded = |vcx: &mut gpui::VisualTestContext| {
        editor.read_with(vcx, |v, _| v.folds().folded().to_vec())
    };
    assert_eq!(folded(vcx).len(), 2);
    // The passes held: deleting the second fold's header's first character drops it.
    svc.hold_parse_passes(true);
    let at = text.find("SELECT a").unwrap();
    editor.update(vcx, |v, cx| v.select_range(at..at + 1, cx));
    editor.update_in(vcx, |v, window, cx| {
        use gpui::EntityInputHandler as _;
        v.replace_text_in_range(None, "", window, cx);
    });
    let after_edit = folded(vcx);
    assert_eq!(after_edit.len(), 1, "the edit dropped the statement's fold");
    vcx.executor()
        .advance_clock(hacivat_ui_editor::preview::PREVIEW_DELAY);
    vcx.run_until_parked();
    let (caret, bounds) = editor.read_with(vcx, |v, _| {
        (v.snapshot().selection.main().head, v.caret_bounds())
    });
    // The parser's answer for the edited text lands late.
    svc.hold_parse_passes(false);
    settle_editor(vcx, &svc);
    assert_eq!(folded(vcx), after_edit, "the dropped fold stays dropped");
    assert_eq!(
        editor.read_with(vcx, |v, _| (
            v.snapshot().selection.main().head,
            v.caret_bounds()
        )),
        (caret, bounds),
        "the caret and the view did not move"
    );
}

// ## m5-t24-fr1
/// A new SQL context (a connect) keeps the older context's parser candidates until the new
/// syntax lands: the `VALUES` rows fold stays while the new context's analysis has landed and
/// its parse passes are held.
#[gpui::test]
fn a_new_context_keeps_the_parser_folds_until_its_syntax_lands(cx: &mut TestAppContext) {
    let text = "INSERT INTO t (a) VALUES\n  (1),\n  (2);\n";
    let rows = "(1),\n  (2)";
    let d = Doc::analysed(cx, text, pg());
    support::settle_syntax(cx, &d);
    let has_rows = |d: &Doc| service_texts(d).iter().any(|(_, t)| t == rows);
    assert!(has_rows(&d));
    d.svc.hold_parse_passes(true);
    let v = sql_dialect::ServerVersion {
        major: 16,
        minor: 2,
        patch: 0,
    };
    cx.update(|cx| {
        d.svc.set_sql_context(
            DOC,
            sql_dialect::DialectCtx::new(sql_dialect::DialectId::Postgres, Some(v)),
            sql_dialect::ClientFlavor::Psql,
            cx,
        )
    });
    support::step(cx, 4);
    assert!(
        d.svc.doc_snapshot(DOC, d.version()).is_some(),
        "the new context's analysis landed"
    );
    assert!(!d.svc.syntax_settled(DOC), "its syntax did not");
    assert!(has_rows(&d), "the older context's candidates stay");
    d.svc.hold_parse_passes(false);
    support::settle_syntax(cx, &d);
    assert!(has_rows(&d));
}
