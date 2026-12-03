//! The per-document worker (R-M3-22; Task 24): `change()` only hands the snapshot over, the
//! newest snapshot alone is analysed on the background executor, the result equals a fresh
//! document, and Run's `doc_snapshot` answers only at the exact version under the console's
//! own SQL context.

mod support;

use std::rc::Rc;

use gpui::{TestAppContext, VisualTestContext};
use hacivat_sql_editor::{RopeChunks, SqlLanguageService, effective_flavor};
// ## m5-t18
use hacivat_sql_editor::SyntaxEvent;
use hacivat_text::TextBuffer;
// ## m5-t18-fr1
use hacivat_text::{EditorModel, ModelConfig};
use hacivat_ui_editor::{
    DocId, EditorConfig, EditorView, ExecAction, LanguageService, PreviewState,
};
// ## m5-t18
use hacivat_ui_editor::{DocContext, Tier};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_parser::ParseErrorCode;
use sql_split::SqlDocument;
use sql_text::TextChunks;
use support::{DOC, Doc, Rng, caret, mysql, pg, sqlite};

/// Pieces the random edits insert: statements, quotes, dollar quotes, comments, client
/// commands, `COPY` data and non-ASCII text, so the edits cut through every construct.
const PIECES: &[&str] = &[
    "SELECT 1;",
    " ",
    "\n",
    ";",
    "'",
    "\"",
    "$$",
    "$f$",
    "--",
    "/*",
    "*/",
    "/*!50000 ",
    "\\set x 1\n",
    "COPY t FROM STDIN;\n",
    "\\.\n",
    "BEGIN ",
    "END;",
    "DELIMITER $$\n",
    "(",
    ")",
    "müşteri",
    "İ",
    "SELECT 'a;b' FROM t WHERE x = $1;\n",
];

fn random_edit(d: &mut Doc, cx: &mut TestAppContext, rng: &mut Rng) {
    let text = d.text();
    let snap = |mut at: usize| {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let a = snap(rng.below(text.len() + 1));
    let b = if rng.below(3) == 0 {
        snap((a + rng.below(24)).min(text.len()))
    } else {
        a
    };
    // Keep the text from growing without bound: delete more once it is long.
    let insert = if text.len() > 4_000 && rng.below(2) == 0 {
        ""
    } else {
        PIECES[rng.below(PIECES.len())]
    };
    let (a, b) = if text.len() > 4_000 && insert.is_empty() {
        (a, snap((a + 200).min(text.len())))
    } else {
        (a, b)
    };
    d.edit(cx, a..b, insert);
}

fn assert_equals_fresh(d: &Doc, ctx: DialectCtx, flavor: ClientFlavor) {
    let text = d.text();
    let got = d
        .svc
        .doc_snapshot(DOC, d.version())
        .expect("an analysis at the editor's version");
    let fresh = SqlDocument::new(text.clone(), ctx, flavor).snapshot();
    assert_eq!(got.text(), text);
    assert_eq!(got.lexed(), fresh.lexed(), "lexing of {text:?}");
    assert_eq!(
        got.editor_split(),
        fresh.editor_split(),
        "editor split of {text:?}"
    );
    assert_eq!(
        got.execution_split(),
        fresh.execution_split(),
        "execution split of {text:?}"
    );
    assert_eq!(*got.ctx(), ctx);
    assert_eq!(got.flavor(), flavor);
}

/// 10⁴ random edits through the service, the executor run at random points: whenever it has
/// run, the analysis at the editor's version equals `SqlDocument::new` of the editor's text.
#[gpui::test]
fn worker_result_equals_a_fresh_document_after_random_edits(cx: &mut TestAppContext) {
    for (seed, (ctx, flavor), edits) in [
        (1u64, pg(), 10_000),
        (2, mysql(), 2_000),
        (3, sqlite(), 2_000),
    ] {
        let mut d = Doc::open(cx, "SELECT 1;\n", Some((ctx, flavor)));
        let mut rng = Rng(seed.wrapping_mul(6_364_136_223_846_793_005) | 1);
        let mut checks = 0;
        for _ in 0..edits {
            random_edit(&mut d, cx, &mut rng);
            if rng.below(40) == 0 {
                cx.run_until_parked();
                assert_equals_fresh(&d, ctx, flavor);
                checks += 1;
            }
        }
        cx.run_until_parked();
        assert_equals_fresh(&d, ctx, flavor);
        assert!(checks > edits / 80, "checked {checks} times");
    }
}

/// R-M3-22: `open` and `change` never analyse on the calling thread; only the newest snapshot
/// is analysed once the executor runs.
#[gpui::test]
fn change_never_lexes_on_the_calling_thread(cx: &mut TestAppContext) {
    let mut d = Doc::open(cx, "SELECT 1;", Some(pg()));
    assert_eq!(d.svc.analyses(), 0, "open analysed on the calling thread");
    cx.run_until_parked();
    assert_eq!(d.svc.analyses(), 1);
    for i in 0..50 {
        d.edit(cx, i..i, "x");
        assert_eq!(d.svc.analyses(), 1, "change analysed on the calling thread");
    }
    assert!(d.svc.doc_snapshot(DOC, d.version()).is_none());
    cx.run_until_parked();
    assert_eq!(d.svc.analyses(), 2, "only the newest snapshot is analysed");
    assert!(d.svc.doc_snapshot(DOC, d.version()).is_some());
}

/// Run reuses the analysis only at the exact version and only under the console's own SQL
/// context: never one made under another dialect, or before the context was set.
#[gpui::test]
fn doc_snapshot_is_exact_and_under_the_consoles_context(cx: &mut TestAppContext) {
    let mut d = Doc::open(cx, "SELECT `a;b`;", None);
    cx.run_until_parked();
    assert!(
        d.svc.doc_snapshot(DOC, d.version()).is_none(),
        "no SQL context yet: Run analyses its own snapshot"
    );
    let (my, my_flavor) = mysql();
    cx.update(|cx| d.svc.set_sql_context(DOC, my, my_flavor, cx));
    assert!(d.svc.doc_snapshot(DOC, d.version()).is_none());
    cx.run_until_parked();
    let s = d.svc.doc_snapshot(DOC, d.version()).expect("analysed");
    assert_eq!(s.ctx().id, DialectId::MySql);
    assert_eq!(s.flavor(), ClientFlavor::MySqlCli);

    let old = d.version();
    d.edit(cx, 0..0, " ");
    assert!(d.svc.doc_snapshot(DOC, d.version()).is_none(), "stale");
    assert!(d.svc.doc_snapshot(DOC, old + 7).is_none());
    cx.run_until_parked();
    assert_eq!(
        d.svc.doc_snapshot(DOC, d.version()).unwrap().text(),
        " SELECT `a;b`;"
    );

    // A new context: the analysis under the old one is never served again.
    let (p, f) = pg();
    cx.update(|cx| d.svc.set_sql_context(DOC, p, f, cx));
    assert!(d.svc.doc_snapshot(DOC, d.version()).is_none());
    cx.run_until_parked();
    assert_eq!(
        d.svc.doc_snapshot(DOC, d.version()).unwrap().ctx().id,
        DialectId::Postgres
    );
}

/// The ledger's T24 rule: a PostgreSQL console never splits with `ClientFlavor::None` (with
/// it a pg_dump `COPY` row such as `DROP TABLE users` would become a certain statement).
#[gpui::test]
fn postgres_never_analyses_without_its_client_flavor(cx: &mut TestAppContext) {
    let pg_ctx = DialectCtx::new(DialectId::Postgres, None);
    assert_eq!(
        effective_flavor(&pg_ctx, ClientFlavor::None),
        ClientFlavor::Psql
    );
    let my = DialectCtx::new(DialectId::MySql, None);
    assert_eq!(
        effective_flavor(&my, ClientFlavor::None),
        ClientFlavor::MySqlCli
    );
    let lite = DialectCtx::new(DialectId::Sqlite, None);
    assert_eq!(
        effective_flavor(&lite, ClientFlavor::None),
        ClientFlavor::Sqlite3
    );
    assert_eq!(
        effective_flavor(&pg_ctx, ClientFlavor::Psql),
        ClientFlavor::Psql
    );
    // A client that is not the dialect's own never applies (review M3): PostgreSQL with the
    // mysql or sqlite3 rules would read pg_dump `COPY` rows as statements.
    for wrong in [ClientFlavor::MySqlCli, ClientFlavor::Sqlite3] {
        assert_eq!(effective_flavor(&pg_ctx, wrong), ClientFlavor::Psql);
    }
    let pgwire = DialectCtx::new(
        DialectId::PgWire(sql_dialect::PgWireFlavor::Cockroach),
        None,
    );
    assert_eq!(
        effective_flavor(&pgwire, ClientFlavor::Sqlite3),
        ClientFlavor::Psql
    );
    for wrong in [
        ClientFlavor::Psql,
        ClientFlavor::Sqlite3,
        ClientFlavor::None,
    ] {
        assert_eq!(effective_flavor(&my, wrong), ClientFlavor::MySqlCli);
    }
    let maria = DialectCtx::new(DialectId::MariaDb, None);
    assert_eq!(
        effective_flavor(&maria, ClientFlavor::Psql),
        ClientFlavor::MySqlCli
    );
    for wrong in [ClientFlavor::Psql, ClientFlavor::MySqlCli] {
        assert_eq!(effective_flavor(&lite, wrong), ClientFlavor::Sqlite3);
    }

    let text = "COPY users FROM STDIN;\nDROP TABLE users\n\\.\n";
    let d = Doc::open(cx, text, Some((pg_ctx, ClientFlavor::None)));
    cx.run_until_parked();
    let s = d.svc.doc_snapshot(DOC, d.version()).expect("analysed");
    assert_eq!(s.flavor(), ClientFlavor::Psql);
    let row = text.find("DROP").unwrap() + 2;
    let p = d
        .preview(&caret(row), ExecAction::Execute1)
        .expect("a preview");
    assert!(
        !matches!(p.state, PreviewState::Units | PreviewState::AskPreselected),
        "a COPY row never previews as runnable: {p:?}"
    );
}

/// Closing a document stops its worker: later calls for it are ignored, nothing is analysed.
#[gpui::test]
fn close_stops_the_worker(cx: &mut TestAppContext) {
    let mut d = Doc::analysed(cx, "SELECT 1;", pg());
    d.svc.close(DOC);
    let n = d.svc.analyses();
    d.edit(cx, 0..0, " ");
    cx.run_until_parked();
    assert_eq!(d.svc.analyses(), n);
    assert!(d.svc.doc_snapshot(DOC, d.version()).is_none());
    assert!(d.svc.decoration_sources(DOC).is_empty());
}

/// A closed document leaves nothing behind: the setters and `on_update` that arrive after
/// `close` re-create no entry (review M6).
#[gpui::test]
fn closed_documents_leave_no_entry(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1;", pg());
    assert_eq!(d.svc.open_documents(), 1);
    d.svc.close(DOC);
    assert_eq!(d.svc.open_documents(), 0);
    let (ctx, flavor) = mysql();
    cx.update(|cx| {
        d.svc.set_sql_context(DOC, ctx, flavor, cx);
        d.svc.set_remembered_kind(DOC, None, cx);
    });
    d.svc.on_update(DOC, Rc::new(|_: &mut gpui::App| {}));
    assert_eq!(d.svc.open_documents(), 0);
    assert!(d.svc.decoration_sources(DOC).is_empty());
    // Opening it again works as a first open.
    let snap = d.snap();
    cx.update(|cx| d.svc.open(DOC, &snap, support::connected(), cx));
    cx.run_until_parked();
    assert_eq!(d.svc.open_documents(), 1);
    assert!(
        d.svc.doc_snapshot(DOC, d.version()).is_none(),
        "the context set after close was ignored"
    );
    cx.update(|cx| d.svc.set_sql_context(DOC, ctx, flavor, cx));
    cx.run_until_parked();
    assert_eq!(
        d.svc.doc_snapshot(DOC, d.version()).unwrap().ctx().id,
        DialectId::MySql
    );
}

/// A panic inside an analysis is contained (review M1): nothing is published for that
/// version (no `doc_snapshot`; no preview but the same-frame copy's), the worker lives on,
/// and the next edit is analysed.
#[gpui::test]
fn a_worker_panic_publishes_nothing_and_the_worker_lives_on(cx: &mut TestAppContext) {
    let mut d = Doc::analysed(cx, "SELECT 1;", pg());
    d.svc.inject_worker_panic();
    d.edit(cx, 0..0, " ");
    cx.run_until_parked();
    assert_eq!(d.svc.worker_panics(), 1);
    assert!(d.svc.doc_snapshot(DOC, d.version()).is_none());
    // ## m4b-demofix-6 fix round 2 (R-DF-11): the preview of that version comes from the
    // same-frame copy (under its cap), which the worker's panic does not touch.
    assert!(d.preview(&caret(3), ExecAction::Execute1).is_some());
    // Highlighting keeps the previous analysis, rebased.
    assert!(!d.all_marks().is_empty());
    d.edit(cx, 0..0, " ");
    cx.run_until_parked();
    assert_eq!(
        d.svc.doc_snapshot(DOC, d.version()).unwrap().text(),
        "  SELECT 1;"
    );
}

// ## m4b-demofix-6 fix round 2 (R-DF-11); fix round 3 (M5)
/// A panic in the same-frame copy is contained too: no same-frame answer for that version,
/// the worker's analysis answers when it lands, and the copy stays off (no rebuild, no panic
/// per keystroke) until the document's SQL context changes or it is opened again.
#[gpui::test]
fn a_same_frame_panic_disables_the_copy_and_the_worker_answers(cx: &mut TestAppContext) {
    let mut d = Doc::analysed(cx, "SELECT 1;", pg());
    assert!(d.svc.preview_now(DOC));
    d.svc.inject_fast_panic();
    d.edit(cx, 0..0, " ");
    // Built on the first ask (lazily), which panics.
    assert!(d.preview(&caret(3), ExecAction::Execute1).is_none());
    assert_eq!(d.svc.fast_panics(), 1);
    assert!(!d.svc.preview_now(DOC), "no copy");
    cx.run_until_parked();
    assert_eq!(d.svc.worker_panics(), 0);
    assert!(
        d.preview(&caret(3), ExecAction::Execute1).is_some(),
        "the worker's answer"
    );
    d.edit(cx, 0..0, " ");
    assert!(!d.svc.preview_now(DOC), "still off");
    assert!(d.preview(&caret(4), ExecAction::Execute1).is_none());
    assert_eq!(d.svc.fast_panics(), 1, "no panic per keystroke");
    let (ctx, flavor) = mysql();
    cx.update(|cx| d.svc.set_sql_context(DOC, ctx, flavor, cx));
    assert!(d.svc.preview_now(DOC), "tried again under the new context");
    assert!(d.preview(&caret(4), ExecAction::Execute1).is_some());
}

/// Two documents have their own workers and answers.
#[gpui::test]
fn documents_are_analysed_apart(cx: &mut TestAppContext) {
    let d = Doc::analysed(cx, "SELECT 1;", pg());
    let other = DocId(8);
    let buf = hacivat_text::EditorModel::new("SELECT 2;", Default::default());
    let (ctx, flavor) = mysql();
    cx.update(|cx| d.svc.set_sql_context(other, ctx, flavor, cx));
    cx.update(|cx| d.svc.open(other, &buf.snapshot(), support::connected(), cx));
    cx.run_until_parked();
    assert_eq!(
        d.svc.doc_snapshot(DOC, d.version()).unwrap().text(),
        "SELECT 1;"
    );
    let s = d.svc.doc_snapshot(other, buf.snapshot().version).unwrap();
    assert_eq!((s.text(), s.ctx().id), ("SELECT 2;", DialectId::MySql));
}

/// The rope is read chunk by chunk as the lexer's input, without copying it.
#[test]
fn rope_chunks_read_the_buffer() {
    let mut text = String::new();
    for i in 0..4_000 {
        text.push_str(&format!("SELECT 'müşteri {i}';\n"));
    }
    let buf = TextBuffer::from_str(&text);
    let chunks = RopeChunks(buf);
    assert_eq!(chunks.len(), text.len());
    assert!(
        chunks.chunks().count() > 1,
        "a long rope has several chunks"
    );
    assert_eq!(chunks.chunks().collect::<String>(), text);
    let r = text.find("müşteri 3999").unwrap()..text.len();
    assert_eq!(chunks.slice(r.clone()), &text[r]);
    let rope = ropey::Rope::from_str(&text);
    assert_eq!(chunks.len(), rope.len_bytes());
    assert!(TextChunks::is_empty(&RopeChunks(TextBuffer::from_str(""))));
}

/// Through the real editor view: an edit hands the snapshot over, the analysis lands on the
/// foreground after the executor runs, and its repaint callback updates the view (outside the
/// view's own update: GPUI would refuse a re-entrant one).
#[gpui::test]
fn an_editor_view_gets_its_analysis_off_thread(cx: &mut TestAppContext) {
    let svc = SqlLanguageService::new();
    let (p, f) = pg();
    cx.update(|cx| svc.set_sql_context(DocId(3), p, f, cx));
    let service: Rc<dyn LanguageService> = svc.clone();
    let (editor, vcx) = cx.add_window_view(move |window, cx| {
        EditorView::new(
            DocId(3),
            "",
            EditorConfig::default(),
            service,
            Rc::new(|_: &gpui::App| "Console 1".into()),
            window,
            cx,
        )
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.run_until_parked();
    let before = svc.analyses();
    editor.update(vcx, |v, cx| v.set_text("SELECT 1;\nSELECT 2;", cx));
    assert_eq!(svc.analyses(), before, "nothing analysed inside the edit");
    vcx.run_until_parked();
    let version = editor.read_with(vcx, |v, _| v.snapshot().version);
    let s = svc
        .doc_snapshot(DocId(3), version)
        .expect("the analysis landed");
    assert_eq!(s.editor_split().statements().count(), 2);
    assert!(svc.analyses() > before);
}

// ## m3c-t34-editor (named exception, fix round 1 M9)
/// The comment tokens follow the console's dialect: MySQL needs the space after `--`.
#[gpui::test]
fn comment_tokens_follow_the_dialect(cx: &mut TestAppContext) {
    let d = Doc::open(cx, "SELECT 1;", None);
    assert_eq!(
        d.svc.comment_tokens(DOC),
        hacivat_ui_editor::CommentTokens::SQL
    );
    let (my, my_flavor) = mysql();
    cx.update(|cx| d.svc.set_sql_context(DOC, my, my_flavor, cx));
    assert_eq!(
        d.svc.comment_tokens(DOC),
        hacivat_ui_editor::CommentTokens::MYSQL
    );
    let (p, f) = pg();
    cx.update(|cx| d.svc.set_sql_context(DOC, p, f, cx));
    assert_eq!(
        d.svc.comment_tokens(DOC),
        hacivat_ui_editor::CommentTokens::SQL
    );
}

// ## m4b-demofix-3 fix round 1 (I2)
/// The preview epoch moves with every change of what Run would execute without a text change:
/// the SQL context (dialect), the remembered chooser kind and the run policy; setting the same
/// value again moves nothing.
#[gpui::test]
fn the_preview_epoch_follows_the_context_the_kind_and_the_policy(cx: &mut TestAppContext) {
    let d = Doc::open(cx, "SELECT 1;", None);
    let epoch = |d: &Doc| d.svc.preview_epoch(DOC);
    let (p, f) = pg();
    cx.update(|cx| d.svc.set_sql_context(DOC, p, f, cx));
    let e0 = epoch(&d);
    cx.update(|cx| d.svc.set_sql_context(DOC, p, f, cx));
    assert_eq!(epoch(&d), e0, "the same context");
    let (my, my_flavor) = mysql();
    cx.update(|cx| d.svc.set_sql_context(DOC, my, my_flavor, cx));
    let e1 = epoch(&d);
    assert_ne!(e1, e0, "a new dialect");
    let kind = Some(sql_split::exec_range::CandidateKind::Statement);
    cx.update(|cx| d.svc.set_remembered_kind(DOC, kind, cx));
    let e2 = epoch(&d);
    assert_ne!(e2, e1, "a new remembered kind");
    cx.update(|cx| d.svc.set_remembered_kind(DOC, kind, cx));
    assert_eq!(epoch(&d), e2);
    let policy = hacivat_sql_editor::RunPolicy {
        selection_as_one: true,
        ..Default::default()
    };
    cx.update(|cx| d.svc.set_run_policy(DOC, policy, cx));
    let e3 = epoch(&d);
    assert_ne!(e3, e2, "a new run policy");
    cx.update(|cx| d.svc.set_run_policy(DOC, policy, cx));
    assert_eq!(epoch(&d), e3);
}

// ## m5-t18: the worker's statement parses run on its parse pool (SQL-PARSE-04, R-M5-5,
// R-M5-25): never on the UI thread or a GPUI executor thread, always on a big stack, after the
// analysis the band and Run read. ## m5-t18-fr1 (I1): the passes run on the pool's own threads
// while the worker goes on, so the tests wait for a version's syntax to settle.

const SCRIPT: &str = "SELECT a FROM t;\nSELECT b FROM u WHERE x = 1;\nSELECT 1 + ;\n";

/// Runs the executor until `done`, letting the pool's threads work in between (at most a
/// minute). The worker looks for a pass's reply on a timer (fake time here), so the clock moves
/// on by one poll each round.
fn wait_for(cx: &mut TestAppContext, what: &str, mut done: impl FnMut() -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(2));
        cx.run_until_parked();
        if done() {
            return;
        }
        assert!(std::time::Instant::now() < until, "timed out: {what}");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Waits until `doc`'s syntax landed for the editor's version and its last pass ended.
fn settle_doc(cx: &mut TestAppContext, svc: &SqlLanguageService, doc: DocId) {
    wait_for(cx, "the syntax settles", || svc.syntax_settled(doc));
}

fn settle(cx: &mut TestAppContext, d: &Doc) {
    settle_doc(cx, &d.svc, DOC);
}

/// The parse passes the trace recorded: `(version, thread, big stack, statements parsed)`.
fn passes(d: &Doc) -> Vec<(u64, std::thread::ThreadId, bool, usize)> {
    d.svc
        .syntax_trace()
        .into_iter()
        .filter_map(|e| match e {
            SyntaxEvent::Pass {
                version,
                thread,
                big_stack,
                stats,
            } => Some((version, thread, big_stack, stats.parsed)),
            _ => None,
        })
        .collect()
}

/// Types into the script's statements, letting the worker run now and then, then lets the last
/// version's syntax settle.
fn type_into(d: &mut Doc, cx: &mut TestAppContext, n: usize) {
    for i in 0..n {
        let at = d.text().find(" FROM").unwrap_or(0);
        d.edit(cx, at..at, "x");
        if i % 3 == 0 {
            cx.run_until_parked();
        }
    }
    settle(cx, d);
}

/// GPUI's test executor runs the UI thread and the background executor on the test's thread:
/// every parse ran elsewhere (the pool), and the syntax landed.
#[gpui::test]
fn worker_never_parses_on_the_ui_thread(cx: &mut TestAppContext) {
    let mut d = Doc::open(cx, SCRIPT, Some(pg()));
    d.svc.trace_syntax();
    type_into(&mut d, cx, 10);
    let ui = std::thread::current().id();
    let passes = passes(&d);
    // ## m5-t36 (named exception): parses plus hits of the process's shared green cache (see
    // `worker_parses_only_on_a_big_stack`).
    let served: usize = d
        .svc
        .syntax_trace()
        .into_iter()
        .map(|e| match e {
            SyntaxEvent::Pass { stats, .. } => stats.parsed + stats.cache_hits,
            _ => 0,
        })
        .sum();
    assert!(served >= 3, "the worker parsed: {passes:?}");
    for (version, thread, _, _) in &passes {
        assert_ne!(*thread, ui, "version {version} parsed on the UI thread");
    }
    let s = d.svc.syntax_summary(DOC).expect("the syntax landed");
    assert_eq!(s.version, d.version());
    assert_eq!(s.items.len(), 3);
    assert!(s.items.iter().all(|i| i.parsed));
    assert!(!s.items[2].errors.is_empty(), "`SELECT 1 + ` has an error");
}

/// Every pass, in every dialect and through edits and a context change, ran on a big-stack
/// thread (R-M5-25).
#[gpui::test]
fn worker_parses_only_on_a_big_stack(cx: &mut TestAppContext) {
    for (ctx, flavor) in [pg(), mysql(), sqlite()] {
        let mut d = Doc::open(cx, SCRIPT, Some((ctx, flavor)));
        d.svc.trace_syntax();
        type_into(&mut d, cx, 6);
        let (other, other_flavor) = if ctx.id == DialectId::Postgres {
            mysql()
        } else {
            pg()
        };
        cx.update(|cx| d.svc.set_sql_context(DOC, other, other_flavor, cx));
        settle(cx, &d);
        let passes = passes(&d);
        assert!(passes.len() >= 2, "{passes:?}");
        // ## m5-t36 (named exception): the green cache is the process's analysis host's now
        // (one per app, R-M5-5), shared with every other test of this binary, so a statement
        // another test parsed is a cache hit here: the passes' work is parses plus hits.
        let served: usize = d
            .svc
            .syntax_trace()
            .into_iter()
            .map(|e| match e {
                SyntaxEvent::Pass { stats, .. } => stats.parsed + stats.cache_hits,
                _ => 0,
            })
            .sum();
        assert!(served >= 6, "{passes:?}");
        assert!(
            passes.iter().all(|p| p.2),
            "a pass ran off a big stack: {passes:?}"
        );
    }
}

/// The real path (`SqlLanguageService::open` → the worker on the background executor → the
/// parse pool) with 10,000 nested parentheses and 10,000 levels of `CASE` in function arguments
/// in subqueries: the parse reports `TooDeep` instead of overflowing a stack, the process lives,
/// L1 highlighting and Run's analysis still answer, and the worker goes on.
#[gpui::test]
fn deep_nesting_through_the_worker_path_does_not_overflow(cx: &mut TestAppContext) {
    let texts = [
        format!("SELECT {}1{};", "(".repeat(10_000), ")".repeat(10_000)),
        format!("SELECT {}1;", "(SELECT f(CASE WHEN ".repeat(10_000)),
    ];
    for text in texts {
        let mut d = Doc::open(cx, &text, Some(pg()));
        d.svc.trace_syntax();
        settle(cx, &d);
        let s = d.svc.syntax_summary(DOC).expect("the syntax landed");
        assert!(
            s.items
                .iter()
                .any(|i| i.parsed && i.errors.contains(&ParseErrorCode::TooDeep)),
            "a TooDeep item: {s:?}"
        );
        assert!(!d.all_marks().is_empty(), "L1 highlighting answers");
        assert!(d.svc.doc_snapshot(DOC, d.version()).is_some());
        // The worker goes on: an edit is analysed and parsed again.
        let end = d.text().len();
        d.edit(cx, end..end, "\nSELECT 2;");
        settle(cx, &d);
        let s = d.svc.syntax_summary(DOC).unwrap();
        assert_eq!(s.version, d.version());
        assert!(s.items.iter().all(|i| i.parsed));
        assert!(passes(&d).iter().all(|p| p.2));
        assert_eq!(d.svc.parse_panics(), 0);
    }
}

/// The worker publishes a version's analysis before it parses: in every version's trace the
/// analysis comes first; and a parse that fails takes neither the analysis nor the band with it
/// (over the same-frame cap the band reads only the worker's analysis).
#[gpui::test]
fn parsing_never_delays_the_preview_landing(cx: &mut TestAppContext) {
    let text = "SELECT 1;\nSELECT 2;\n".repeat(400);
    assert!(text.len() > hacivat_sql_editor::FAST_PREVIEW_CAP);
    let mut d = Doc::open(cx, &text, Some(pg()));
    d.svc.trace_syntax();
    // Each version settles, so each one is parsed (a pass a newer job overtakes may never run).
    settle(cx, &d);
    for _ in 0..5 {
        let at = d.text().find(" 2;").unwrap();
        d.edit(cx, at..at, "x");
        settle(cx, &d);
    }
    let events = d.svc.syntax_trace();
    let mut checked = 0;
    for (i, e) in events.iter().enumerate() {
        if let SyntaxEvent::Pass { version, .. } = e {
            let analysed = SyntaxEvent::Analysed { version: *version };
            assert!(
                events[..i].contains(&analysed),
                "version {version} was parsed before its analysis was published: {events:?}"
            );
            checked += 1;
        }
        if let SyntaxEvent::Published { version } = e {
            assert!(events[..i].contains(&SyntaxEvent::Analysed { version: *version }));
        }
    }
    assert!(checked >= 6, "{events:?}");
    // A parse pass that panics (contained): the analysis landed, the band answers, no syntax
    // is published for that version.
    let before = d.svc.syntax_summary(DOC).unwrap().version;
    d.svc.inject_parse_panic();
    d.edit(cx, 0..0, " ");
    wait_for(cx, "the injected panic", || d.svc.parse_panics() == 1);
    cx.run_until_parked();
    assert_eq!(d.svc.worker_panics(), 0);
    assert!(d.svc.doc_snapshot(DOC, d.version()).is_some());
    assert!(
        !d.svc.preview_now(DOC),
        "over the cap: the worker's analysis answers"
    );
    let p = d
        .preview(&caret(4), ExecAction::Execute1)
        .expect("the band answers");
    // The same answer as a service whose parse never failed, over the same text.
    let fresh = Doc::analysed(cx, &d.text(), pg());
    assert_eq!(Some(p), fresh.preview(&caret(4), ExecAction::Execute1));
    assert_eq!(d.svc.syntax_summary(DOC).unwrap().version, before);
    // The next edit parses again.
    d.edit(cx, 0..0, " ");
    settle(cx, &d);
    assert_eq!(d.svc.syntax_summary(DOC).unwrap().version, d.version());
}

// ## m5-t18-fr1 (I1)
/// Parse passes in flight never delay an analysis: with every pass held on the pool (more large
/// documents than the pool has threads, plus the edited one), each edit of another document is
/// analysed, landed and answered by the band, and no syntax lands; released, every document's
/// syntax settles. (A worker that waited on its pass would hold the test's thread here.)
#[gpui::test]
fn passes_in_flight_never_delay_another_documents_analysis(cx: &mut TestAppContext) {
    let svc = SqlLanguageService::new();
    svc.set_fast_budget(std::time::Duration::MAX);
    svc.hold_parse_passes(true);
    let big: String = (0..2_000)
        .map(|i| format!("SELECT {i} FROM t WHERE a = {i};\n"))
        .collect();
    let (ctx, flavor) = pg();
    let bigs: Vec<DocId> = (0..8).map(|n| DocId(100 + n)).collect();
    let models: Vec<EditorModel> = bigs
        .iter()
        .map(|_| EditorModel::new(&big, ModelConfig::default()))
        .collect();
    for (id, m) in bigs.iter().zip(&models) {
        cx.update(|cx| svc.set_sql_context(*id, ctx, flavor, cx));
        cx.update(|cx| svc.open(*id, &m.snapshot(), support::connected(), cx));
    }
    cx.run_until_parked();
    for (id, m) in bigs.iter().zip(&models) {
        assert!(svc.doc_snapshot(*id, m.snapshot().version).is_some());
        assert!(svc.syntax_summary(*id).is_none(), "every pass is held");
    }
    cx.update(|cx| svc.set_sql_context(DOC, ctx, flavor, cx));
    let mut d = Doc {
        model: EditorModel::new(&big, ModelConfig::default()),
        svc: svc.clone(),
    };
    let snap = d.snap();
    cx.update(|cx| svc.open(DOC, &snap, support::connected(), cx));
    cx.run_until_parked();
    for i in 0..5 {
        let analyses = svc.analyses();
        let at = d.text().find(" FROM").unwrap();
        d.edit(cx, at..at, "x");
        cx.run_until_parked();
        assert_eq!(svc.analyses(), analyses + 1, "edit {i} was analysed");
        assert!(svc.doc_snapshot(DOC, d.version()).is_some(), "edit {i}");
        assert!(!svc.preview_now(DOC), "over the cap: the worker's analysis");
        assert!(d.preview(&caret(3), ExecAction::Execute1).is_some());
        assert!(
            svc.syntax_summary(DOC).is_none(),
            "the passes are still held"
        );
    }
    svc.hold_parse_passes(false);
    for id in bigs.iter().copied().chain([DOC]) {
        settle_doc(cx, &svc, id);
        assert!(
            svc.syntax_summary(id)
                .unwrap()
                .items
                .iter()
                .all(|i| i.parsed)
        );
    }
}

// ## m5-ci-7
/// Every service parses on one pool (each console and each DDL view makes a service of its
/// own): two services with a document open each hold the same pool, so N consoles never start
/// N pools (the shots run's thread check, CI run 46845177202).
#[gpui::test]
fn every_service_parses_on_one_shared_pool(cx: &mut TestAppContext) {
    let a = Doc::analysed(cx, "SELECT 1;", pg());
    let b = Doc::analysed(cx, "SELECT 2;", sqlite());
    let pa = a.svc.parse_pool().expect("a's pool, started at its open");
    let pb = b.svc.parse_pool().expect("b's pool, started at its open");
    assert!(
        std::sync::Arc::ptr_eq(&pa, &pb),
        "one pool for both services"
    );
}

/// A document the editor shows in its reduced tier gets trees only for the viewport the editor
/// asks statements for (R-M5-16); a scroll parses the new viewport without analysing again, and
/// a landed syntax repaints nothing.
#[gpui::test]
fn a_reduced_tier_document_parses_only_the_viewport(cx: &mut TestAppContext) {
    let text: String = (0..300).map(|i| format!("SELECT {i};\n")).collect();
    let d = Doc::open(cx, &text, Some(pg()));
    let repaints = Rc::new(std::cell::Cell::new(0));
    let r = repaints.clone();
    d.svc
        .on_update(DOC, Rc::new(move |_: &mut gpui::App| r.set(r.get() + 1)));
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
    settle(cx, &d);
    let analyses = d.svc.analyses();
    let painted = repaints.get();
    let s = d.svc.syntax_summary(DOC).expect("a syntax landed");
    assert!(s.viewport_only);
    assert!(s.items.iter().all(|i| !i.parsed), "no viewport asked yet");
    let line = |i: usize| text.find(&format!("SELECT {i};")).unwrap();
    let parsed = |d: &Doc| -> Vec<usize> {
        let s = d.svc.syntax_summary(DOC).unwrap();
        s.items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.parsed)
            .map(|(n, _)| n)
            .collect()
    };
    // The gutter asks statements for its visible lines.
    let view = line(100)..line(103);
    d.svc.statements(DOC, d.version(), view.clone());
    wait_for(cx, "the viewport's trees", || parsed(&d).len() == 4);
    assert_eq!(parsed(&d), vec![100, 101, 102, 103]);
    // Scrolling: the new viewport, no new analysis, no repaint.
    d.svc.statements(DOC, d.version(), line(200)..line(201));
    wait_for(cx, "the new viewport's trees", || parsed(&d).len() == 6);
    assert_eq!(parsed(&d), vec![100, 101, 102, 103, 200, 201]);
    assert_eq!(d.svc.analyses(), analyses, "a scroll analyses nothing");
    assert_eq!(repaints.get(), painted, "a landed syntax repaints nothing");
    // Back to the full tier: everything is parsed.
    cx.update(|cx| d.svc.set_context(DOC, support::connected(), cx));
    wait_for(cx, "every tree", || parsed(&d).len() == 300);
    assert_eq!(d.svc.analyses(), analyses);
}

// ## m5-t28 (R-M5-25, R-M5-34; Task 18 carry)

/// The subquery oracle is computed in the worker's passes, on the pool, never on the UI thread:
/// through edits inside a subquery every pass ran off the UI thread on a big stack, no parse
/// ever ran on the UI thread (the parser's record of the last parse on this thread stays
/// empty), and once the map landed the preview, on the UI thread, offers the subquery: Run
/// (D-011's `Ask`) would open the chooser on the statement with the subquery as a choice.
#[gpui::test]
fn oracle_never_runs_on_the_ui_thread(cx: &mut TestAppContext) {
    assert_eq!(sql_parser::limits::last_parse_stack().entry, 0);
    let mut d = Doc::open(
        cx,
        "SELECT * FROM (SELECT 1 FROM t) s;\nSELECT 2;\n",
        Some(pg()),
    );
    d.svc.trace_syntax();
    for _ in 0..5 {
        let at = d.text().find(" FROM t").expect("the subquery");
        d.edit(cx, at..at, ", 2");
        cx.run_until_parked();
    }
    settle(cx, &d);
    let ui = std::thread::current().id();
    let passes = passes(&d);
    assert!(!passes.is_empty());
    for (version, thread, big_stack, _) in &passes {
        assert_ne!(*thread, ui, "version {version} parsed on the UI thread");
        assert!(big_stack, "version {version} parsed off a big stack");
    }
    let map = d.svc.subquery_map(DOC).expect("the subquery map landed");
    assert_eq!(map.len(), 1, "the one statement with a subquery");
    let at = d.text().find("2 FROM t").expect("the edited subquery");
    let p = d
        .preview(&caret(at), ExecAction::Execute1)
        .expect("an answer");
    assert_eq!(p.state, PreviewState::AskPreselected);
    assert_eq!(
        d.texts(&p),
        ["SELECT * FROM (SELECT 1, 2, 2, 2, 2, 2 FROM t) s"]
    );
    assert_eq!(
        p.choices, 3,
        "the subquery, the statement and the whole script"
    );
    // Outside the parentheses: no subquery to offer.
    let p = d
        .preview(&caret(2), ExecAction::Execute1)
        .expect("an answer");
    assert_eq!(p.choices, 2);
    assert_eq!(
        sql_parser::limits::last_parse_stack().entry,
        0,
        "a parse ran on the UI thread"
    );
}
