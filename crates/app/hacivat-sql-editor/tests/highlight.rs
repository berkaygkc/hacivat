//! Lexical highlighting through the language service (UI-EDIT-11 L1; Task 24): token classes,
//! dollar tags, executable comments, client and `COPY` regions, rebasing through the editor's
//! change log, and the token words for movement.

mod support;

use gpui::TestAppContext;
use hacivat_ui_editor::HighlightClass as H;
use support::{Doc, mysql, mysql_at, pg};

/// UI-EDIT-11 case 1: `SELECT "select" FROM t` → the first `SELECT` a keyword, `"select"` a
/// quoted identifier.
#[gpui::test]
fn ui_edit_11_cases_1_and_3(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT \"select\" FROM t", pg());
    assert_eq!(d.classes_of("SELECT", 0), [H::Keyword]);
    assert_eq!(d.classes_of("\"select\"", 0), [H::QuotedIdent]);
    assert_eq!(d.classes_of("FROM", 0), [H::Keyword]);
    assert_eq!(d.classes_of("t", 1), [H::Ident]);

    // Case 3: MySQL `SELECT 1 /*!80000 , 2 */` → `, 2` is code on the executable-comment
    // well: the whole comment carries `ExecComment` (the well), its tokens their own classes,
    // and its delimiters no token class (they take the well's comment ink, not italic).
    let d = Doc::analysed(cx, "SELECT 1 /*!80000 , 2 */", mysql());
    assert_eq!(d.classes_of("/*!80000 , 2 */", 0), [H::ExecComment]);
    assert_eq!(d.classes_of(",", 0), [H::Punct]);
    assert_eq!(d.classes_of("2", 0), [H::Number]);
    assert!(d.classes_of("/*!80000", 0).is_empty());
    assert!(d.classes_of("*/", 0).is_empty());
    assert_eq!(d.classes_of("1", 0), [H::Number]);
}

#[gpui::test]
fn dollar_strings_split_their_tags_and_e_strings_are_one_string(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT $fn$ it's; $x$ $fn$, E'it\\'s', 'a''b';", pg());
    assert_eq!(d.classes_of("$fn$", 0), [H::DollarTag]);
    assert_eq!(d.classes_of(" it's; $x$ ", 0), [H::String]);
    assert_eq!(d.classes_of("$fn$", 1), [H::DollarTag]);
    assert_eq!(d.classes_of("E'it\\'s'", 0), [H::String]);
    assert_eq!(d.classes_of("'a''b'", 0), [H::String]);
    // Nothing inside the dollar body is lexed as code.
    let body = d.text().find(" it's;").unwrap()..d.text().find(" $fn$,").unwrap();
    let inside: Vec<_> = d
        .all_marks()
        .into_iter()
        .filter(|(r, _)| body.start < r.start && r.start < body.end)
        .collect();
    assert!(inside.is_empty(), "{inside:?}");

    // An empty tag and an unterminated dollar string (its colour shows how far it runs).
    let d = Doc::analysed(cx, "SELECT $$x$$; SELECT $t$ open", pg());
    assert_eq!(d.classes_of("$$", 0), [H::DollarTag]);
    assert_eq!(d.classes_of("x", 0), [H::String]);
    assert_eq!(d.classes_of("$$", 1), [H::DollarTag]);
    assert_eq!(d.classes_of("$t$", 0), [H::DollarTag]);
    assert_eq!(d.classes_of(" open", 0), [H::String]);
}

#[gpui::test]
fn functions_params_hints_and_errors_get_their_classes(cx: &mut TestAppContext) {
    let d = Doc::analysed(
        cx,
        "SELECT count(*), coalesce(a, $1) FROM t WHERE b IN(1) AND c = 1abc",
        pg(),
    );
    assert_eq!(d.classes_of("count", 0), [H::Function]);
    // A non-reserved keyword directly before `(` is a function name; a reserved one is not.
    assert_eq!(d.classes_of("coalesce", 0), [H::Function]);
    assert_eq!(d.classes_of("IN", 0), [H::Keyword]);
    assert_eq!(d.classes_of("$1", 0), [H::Param]);
    assert_eq!(d.classes_of("(", 0), [H::Punct]);
    assert_eq!(d.classes_of("=", 0), [H::Operator]);
    // `1abc`: trailing junk the server rejects.
    assert_eq!(d.classes_of("1", 2), [H::ErrorToken]);

    let d = Doc::analysed(cx, "SELECT /*+ BKA(t) */ a FROM t -- note\n", mysql());
    assert_eq!(d.classes_of("/*+ BKA(t) */", 0), [H::Hint]);
    assert_eq!(d.classes_of("-- note", 0), [H::Comment]);
    assert_eq!(d.classes_of("a", 0), [H::Ident]);
}

/// The gate decides: a version the server is below makes the body a plain comment; an
/// unversioned or unknown-gate comment runs, so it is code on the well.
#[gpui::test]
fn an_inactive_executable_comment_is_a_comment(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1 /*!80000 , 2 */", mysql_at(5, 7, 44));
    assert_eq!(d.classes_of("/*!80000 , 2 */", 0), [H::Comment]);
    assert!(d.classes_of("2", 0).is_empty());

    let d = Doc::analysed(
        cx,
        "SELECT 1 /*!80000 , 2 */ /*! , 3 */",
        mysql_at(8, 0, 36),
    );
    assert_eq!(d.classes_of("/*!80000 , 2 */", 0), [H::ExecComment]);
    assert_eq!(d.classes_of("/*! , 3 */", 0), [H::ExecComment]);
    assert_eq!(d.classes_of("3", 0), [H::Number]);
}

/// Client commands paint as commands and `COPY … FROM STDIN` rows as data (the ledger's T24
/// rule): a quote in the rows colours nothing inside them as SQL.
#[gpui::test]
fn client_and_copy_regions_paint_as_command_and_data(cx: &mut TestAppContext) {
    let text = "\\set x 1\nCOPY t FROM STDIN;\na'b\tSELECT\n\\.\n";
    let d = Doc::analysed(cx, text, pg());
    assert_eq!(d.classes_of("\\set x 1", 0), [H::MetaCommand]);
    assert_eq!(d.classes_of("a'b\tSELECT\n", 0), [H::String]);
    assert_eq!(d.classes_of("\\.", 0), [H::MetaCommand]);
    assert_eq!(d.classes_of("COPY", 0), [H::Keyword]);
    let rows = text.find("a'b").unwrap()..text.find("\\.").unwrap();
    let marks = d.all_marks();
    let inside: Vec<_> = marks
        .iter()
        .filter(|(r, _)| r.start < rows.end && rows.start < r.end && *r != rows)
        .collect();
    assert!(
        inside.is_empty(),
        "only the data class over the rows: {inside:?}"
    );
    // The marks never overlap one another outside the executable-comment well.
    for w in marks.windows(2) {
        assert!(w[0].0.end <= w[1].0.start, "{marks:?}");
    }
}

/// R-M3-22: marks of an older analysis are rebased through the editor's change log; a token
/// an edit touched paints plain until the next analysis lands.
#[gpui::test]
fn touched_range_paints_plain_until_the_next_analysis(cx: &mut TestAppContext) {
    let mut d = Doc::analysed(cx, "SELECT 1;", pg());
    let before = d.svc.analyses();
    d.edit(cx, 3..3, "X");
    assert_eq!(d.text(), "SELXECT 1;");
    // Nothing was analysed for the edit yet.
    assert_eq!(d.svc.analyses(), before);
    let marks = d.all_marks();
    assert!(
        marks.iter().all(|(r, _)| r.start >= 7),
        "the touched word is plain: {marks:?}"
    );
    assert_eq!(d.classes_of("1", 0), [H::Number]);
    assert_eq!(d.classes_of(";", 0), [H::Punct]);

    // An insertion above shifts the untouched tokens.
    d.edit(cx, 0..0, "-- c\n");
    assert_eq!(d.classes_of("-- c", 0), Vec::<H>::new());
    assert_eq!(d.classes_of("1", 0), [H::Number]);

    cx.run_until_parked();
    assert_eq!(d.classes_of("SELXECT", 0), [H::Ident]);
    assert_eq!(d.classes_of("-- c", 0), [H::Comment]);
}

/// An analysis older than the editor's change log cannot be rebased: nothing is painted rather
/// than a wrong colour.
#[gpui::test]
fn an_analysis_older_than_the_log_paints_nothing(cx: &mut TestAppContext) {
    let mut d = Doc::analysed(cx, "SELECT 1;", pg());
    for _ in 0..300 {
        d.edit(cx, 0..0, " ");
    }
    assert!(d.all_marks().is_empty());
    cx.run_until_parked();
    assert_eq!(d.classes_of("SELECT", 0), [H::Keyword]);
}

/// The token oracle (UI-EDIT-06 words): one word per token at the current version, a string or
/// dollar-quoted body whole (Task 25's double click reads its quotes), comments left to the
/// character classes; `None` while the analysis is stale.
#[gpui::test]
fn token_words_come_from_the_current_analysis(cx: &mut TestAppContext) {
    let mut d = Doc::analysed(
        cx,
        "SELECT 'a b', \"x y\", $q$ z $q$::text -- c d\nFROM t",
        pg(),
    );
    assert_eq!(
        d.words(0).unwrap(),
        [
            "SELECT",
            "'a b'",
            ",",
            "\"x y\"",
            ",",
            "$q$ z $q$",
            "::",
            "text"
        ]
    );
    assert_eq!(d.words(1).unwrap(), ["FROM", "t"]);
    d.edit(cx, 0..0, "\n");
    assert_eq!(d.words(1), None, "stale: the character classes apply");
    cx.run_until_parked();
    assert_eq!(d.words(2).unwrap(), ["FROM", "t"]);

    let d = Doc::analysed(cx, "SELECT /*!80000 1, 2 */ x", mysql());
    assert_eq!(
        d.words(0).unwrap(),
        ["SELECT", "/*!80000", "1", ",", "2", "*/", "x"]
    );
}

// ## m3c-t31-multi (named exception): the token oracle's plain-text check for the IME
// (R-M3-64): inside a string or a comment, at the end of a line comment or of an unterminated
// string; a quoted identifier is plain text; a stale analysis does not know.
#[gpui::test]
fn the_oracle_knows_strings_and_comments(cx: &mut TestAppContext) {
    use hacivat_ui_editor::LanguageService as _;
    let mut d = Doc::analysed(cx, "SELECT 'a b', \"x\" -- c\nFROM t /* d */ 'open", pg());
    let at = |d: &Doc, at: usize| d.svc.token_oracle(support::DOC).in_string_or_comment(at);
    for (pos, inside) in [
        (7, false),
        (9, true),
        (12, false),
        (15, false),
        (21, true),
        (22, true),
        (28, false),
        (33, true),
        (37, false),
        (43, true),
    ] {
        assert_eq!(at(&d, pos), Some(inside), "at {pos}");
    }
    d.edit(cx, 0..0, " ");
    assert_eq!(at(&d, 10), None, "stale: not known");
    cx.run_until_parked();
    assert_eq!(at(&d, 10), Some(true));
}

// ## m5-t24: L2, the syntactic roles (UI-EDIT-11 step 2).

/// UI-EDIT-11 test 2 through the service: once the statement's tree lands, PostgreSQL's
/// non-reserved `name`, `type` and `value` used as columns paint as identifiers; a cast's type
/// paints as a keyword, a call's name as a function, a name before `(` that is no call as an
/// identifier, a token of an `ERROR` node in the subtle error style; a quoted name keeps its
/// class.
#[gpui::test]
fn keywords_used_as_names_paint_as_identifiers_once_the_tree_lands(cx: &mut TestAppContext) {
    let text = "SELECT name, type, value, \"select\", x::jsonb, count(*) FROM settings;\n\
                INSERT INTO tbl(a) VALUES (1);\nSELECT a FROM t WHERE x = 1 ORDE;\n";
    let d = Doc::analysed(cx, text, pg());
    // L1 alone: the lexer reads keywords.
    assert_eq!(d.classes_of("name", 0), [H::Keyword]);
    assert_eq!(
        d.classes_of("tbl", 0),
        [H::Function],
        "L1's guess: a word before `(`"
    );
    support::settle_syntax(cx, &d);
    for col in ["name", "type", "value"] {
        assert_eq!(d.classes_of(col, 0), [H::Ident], "{col}");
    }
    assert_eq!(d.classes_of("\"select\"", 0), [H::QuotedIdent]);
    assert_eq!(d.classes_of("jsonb", 0), [H::Keyword]);
    assert_eq!(d.classes_of("count", 0), [H::Function]);
    assert_eq!(d.classes_of("tbl", 0), [H::Ident]);
    assert_eq!(d.classes_of("ORDE", 0), [H::ErrorToken]);
    // The keywords stay keywords.
    assert_eq!(d.classes_of("SELECT", 0), [H::Keyword]);
    assert_eq!(d.classes_of("FROM", 0), [H::Keyword]);
}

/// The PO's flicker rule, frame by frame: once the tree landed, typing never lets the untouched
/// keywords-used-as-names fall back to their L1 colour: not in the keystroke's own frame, not
/// in any frame while the analysis and the syntax of the new text land (in either order), not
/// while the parse passes are held back (the analyses land, no syntax does).
#[gpui::test]
fn l2_never_flashes_back_to_l1_in_any_frame(cx: &mut TestAppContext) {
    let text = "SELECT name, type, value FROM settings;\nSELECT 1;\n";
    let mut d = Doc::analysed(cx, text, pg());
    support::settle_syntax(cx, &d);
    let columns_are_names = |d: &Doc, what: &str| {
        for col in ["name", "type", "value"] {
            assert_eq!(
                d.classes_of(col, 0),
                [H::Ident],
                "{what}: {col} in {:?}",
                d.text()
            );
        }
    };
    columns_are_names(&d, "settled");
    let mut at = text.find(';').unwrap();
    let mut frames = 0;
    for ch in " WHERE value > 0 ORDER BY name".chars() {
        d.edit(cx, at..at, &ch.to_string());
        at += ch.len_utf8();
        columns_are_names(&d, "the keystroke's frame");
        // Every state the source can paint until this version's syntax settles.
        while !d.svc.syntax_settled(support::DOC) {
            support::step(cx, 1);
            columns_are_names(&d, "a frame after the keystroke");
            frames += 1;
            assert!(frames < 100_000, "the syntax never settled");
        }
    }
    // The names just typed paint as identifiers too, once their tree landed.
    assert_eq!(d.classes_of("value", 1), [H::Ident]);
    assert_eq!(d.classes_of("name", 1), [H::Ident]);
    // The passes held: every analysis lands, no syntax does; the older roles stay, mapped.
    d.svc.hold_parse_passes(true);
    for ch in " DESC".chars() {
        d.edit(cx, at..at, &ch.to_string());
        at += ch.len_utf8();
        columns_are_names(&d, "held, the keystroke's frame");
        support::step(cx, 4);
        assert!(
            d.svc.doc_snapshot(support::DOC, d.version()).is_some(),
            "the analysis landed"
        );
        assert!(!d.svc.syntax_settled(support::DOC), "no syntax landed");
        columns_are_names(&d, "held, the analysis landed");
    }
    d.svc.hold_parse_passes(false);
    support::settle_syntax(cx, &d);
    columns_are_names(&d, "released");
}

/// UI-EDIT-11's budget with L2 on: on a 1.2 MB script whose trees have landed, a keystroke's
/// frame (the service's `change`, the viewport's decorations with the rebased roles, its
/// statements and the fold candidates) stays within 16 ms (p95); no tree is walked on the UI
/// thread.
#[gpui::test]
#[ignore = "perf"]
fn l2_never_blocks_typing(cx: &mut TestAppContext) {
    if std::env::var_os("HACIVAT_PERF").is_none_or(|v| v != "1") {
        return;
    }
    let mut text = String::with_capacity(1_300_000);
    let mut i = 0;
    while text.len() < 1_200_000 {
        text.push_str(&format!(
            "SELECT name, type, value, count(*) AS n, x::text\n  FROM settings s\n  \
             WHERE s.id = {i} AND CASE WHEN a THEN 1\n    ELSE 2 END > 0;\n\
             INSERT INTO t(a, b) VALUES\n  ({i}, 'a'),\n  ({i}, 'b');\n"
        ));
        i += 1;
    }
    let mut d = Doc::analysed(cx, &text, pg());
    support::settle_syntax(cx, &d);
    let mid = d.model.buffer().len_lines() / 2;
    let view = d.model.buffer().line_to_byte(mid)..d.model.buffer().line_to_byte(mid + 60);
    assert_eq!(
        d.classes_of("name", 0),
        [H::Ident],
        "L2 is on: the trees landed"
    );
    let mut frames = Vec::with_capacity(400);
    for k in 0..400 {
        let at = view.start + 7 + (k % 40) * 3;
        let at = d.model.buffer().snap(at, hacivat_text::Bias::Before);
        let tr = hacivat_text::Transaction {
            changes: hacivat_text::ChangeSet::from_edits(
                d.model.buffer().len_bytes(),
                [(at..at, std::sync::Arc::from("x"))],
            )
            .unwrap(),
            selection: None,
            ann: hacivat_text::Annotations {
                user_event: hacivat_text::UserEvent::InputType,
                add_to_history: false,
                time: std::time::Instant::now(),
                origin: hacivat_text::Origin::User,
            },
        };
        let committed = d.model.dispatch(tr).unwrap();
        let snap = d.model.snapshot();
        let svc = d.svc.clone();
        let log = d.model.changelog().clone();
        let r = view.start..view.end + k + 1;
        frames.push(cx.update(|cx| {
            use hacivat_ui_editor::LanguageService as _;
            let t = std::time::Instant::now();
            svc.change(support::DOC, &snap, &committed.desc, cx);
            for s in svc.decoration_sources(support::DOC) {
                let _ = s.decorations(&snap, &log, r.clone());
            }
            let _ = svc.statements(support::DOC, snap.version, r.clone());
            let _ = svc.folding_ranges(support::DOC, snap.version);
            t.elapsed().as_secs_f64() * 1e3
        }));
        if k % 20 == 19 {
            support::settle_syntax(cx, &d);
        }
    }
    let max = frames.iter().copied().fold(0.0_f64, f64::max);
    frames.sort_by(f64::total_cmp);
    let p95 = frames[frames.len() * 95 / 100];
    println!(
        "L2 keystroke frame on {} bytes: p95 {p95:.3} ms, max {max:.3} ms",
        text.len()
    );
    // p95, as the other budget tests: a loaded machine's scheduler spikes are not the frame's.
    assert!(
        p95 <= 16.0,
        "keystroke frames p95 {p95:.3} ms (max {max:.3} ms)"
    );
}

/// A landed syntax asks the editor for its own repaint (`on_repaint`), never the analysis
/// notifier (which asks the Run preview again, R-DF-11); and only when what is painted may
/// change: a later pass of the same version that parsed only statements out of view and
/// changed no fold candidate repaints nothing.
#[gpui::test]
fn a_landed_syntax_repaints_through_its_own_hook_only_for_what_is_in_view(cx: &mut TestAppContext) {
    use hacivat_ui_editor::LanguageService as _;
    use std::cell::Cell;
    use std::rc::Rc;
    let text = format!("SELECT name FROM t;\n{}", "SELECT 1;\n".repeat(100));
    let mut d = Doc::analysed(cx, &text, pg());
    support::settle_syntax(cx, &d);
    let (updates, repaints) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let (u, r) = (updates.clone(), repaints.clone());
    d.svc.on_update(
        support::DOC,
        Rc::new(move |_: &mut gpui::App| u.set(u.get() + 1)),
    );
    d.svc.on_repaint(
        support::DOC,
        Rc::new(move |_: &mut gpui::App| r.set(r.get() + 1)),
    );
    // The editor shows the first lines.
    d.svc.statements(support::DOC, d.version(), 0..20);
    d.svc.trace_syntax();
    d.edit(cx, 7..7, "x");
    support::settle_syntax(cx, &d);
    let published = d
        .svc
        .syntax_trace()
        .iter()
        .filter(|e| matches!(e, hacivat_sql_editor::SyntaxEvent::Published { .. }))
        .count();
    assert_eq!(published, 2, "the viewport's pass, then every statement's");
    assert_eq!(updates.get(), 1, "the analysis landed once");
    assert_eq!(repaints.get(), 1, "the second pass changed nothing in view");
    assert_eq!(d.classes_of("xname", 0), [H::Ident]);
}

/// The error style waits while the main caret is in its statement (R-M5-13's rule for parse
/// errors: the statement being typed never blinks with it) and shows once the caret leaves.
#[gpui::test]
fn the_error_style_waits_while_the_caret_is_in_its_statement(cx: &mut TestAppContext) {
    let text = "SELECT a FROM t WHERE x = 1 ORDE;\nSELECT 2;\n";
    let mut d = Doc::analysed(cx, text, pg());
    d.caret_to(3);
    support::settle_syntax(cx, &d);
    assert_eq!(
        d.classes_of("ORDE", 0),
        [H::Ident],
        "the caret is in its statement"
    );
    d.caret_to(text.find("2;").unwrap());
    assert_eq!(
        d.classes_of("ORDE", 0),
        [H::ErrorToken],
        "the caret left it"
    );
    // Typing in the other statement keeps it shown, through the edit and the landing.
    let at = text.find("2;").unwrap();
    d.edit(cx, at..at, "1");
    assert_eq!(d.classes_of("ORDE", 0), [H::ErrorToken]);
    support::settle_syntax(cx, &d);
    assert_eq!(d.classes_of("ORDE", 0), [H::ErrorToken]);
    // Back into the statement: it waits again.
    d.caret_to(text.find("ORDE").unwrap() + 2);
    assert_eq!(d.classes_of("ORDE", 0), [H::Ident]);
}
