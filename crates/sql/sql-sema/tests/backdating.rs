//! M5 Task 25: early cutoff (alg/11 SEM-01 test cases, asserted through the query trace: salsa's
//! own `WillExecute` / `DidValidateMemoizedValue` events and the bodies that ran, by key).

mod support;

use std::sync::Arc;

use sql_sema::FileId;
use sql_syntax::ast::AstNode;
use support::*;

/// The per-statement analysis queries: an edit of one statement runs each of them for that
/// statement only. (`split`, `split_shape`, `stmt_at`, `script_effects` and the
/// context projections are the cheap projections that run to find out what changed.)
const PER_STATEMENT: [&str; 7] = [
    "parse",
    "ast_shape",
    "stmt_effects",
    "scopes",
    "resolve",
    "diagnostics",
    "lint",
];

#[test]
fn edit_in_statement_50_of_100_reruns_only_it() {
    big(|| {
        let mut stmts: Vec<String> = (0..100)
            .map(|i| format!("SELECT id, email FROM customers WHERE id = {i};"))
            .collect();
        let mut db = seeded(&join(&stmts), &script());
        analyse(&db, F);
        db.trace_queries(true);
        // A longer statement: every later statement moves.
        stmts[50] = "SELECT id, full_name, city FROM customers WHERE id = 50;".into();
        db.set_text(F, Arc::from(join(&stmts)));
        let d = analyse(&db, F);
        let t = db.take_query_trace();
        assert!(d.is_empty(), "{d:?}");
        for q in PER_STATEMENT {
            let keys = ran(&t, q);
            assert_eq!(keys.len(), 1, "{q} ran for {keys:?}");
            assert!(
                keys[0] == at(50) || keys[0].contains("full_name, city"),
                "{q} ran for {keys:?}"
            );
            assert_eq!(executed(&t, q), 1, "salsa executed {q} once");
        }
        // The other 99 statements' results were checked, not computed.
        assert!(
            validated(&t, "resolve") >= 99,
            "{}",
            validated(&t, "resolve")
        );
        assert!(validated(&t, "diagnostics") >= 99);
        // The effects list was read again once and was equal, so no context was folded again.
        assert_eq!(ran(&t, "script_effects").len(), 1);
        assert!(ran(&t, "contexts").is_empty(), "{:?}", ran(&t, "contexts"));
    });
}

#[test]
fn adding_a_column_in_script_mode_reruns_dependents_only() {
    big(|| {
        let mut stmts = vec!["CREATE TABLE tmp_x (a int);".to_string()];
        for i in 0..20 {
            stmts.push(if i % 2 == 0 {
                format!("SELECT a FROM tmp_x WHERE a > {i};")
            } else {
                format!("SELECT email FROM customers WHERE id = {i};")
            });
        }
        stmts.push("SELECT b FROM tmp_x;".into());
        let last = stmts.len() as u32 - 1;
        let mut db = seeded(&join(&stmts), &script());
        let before = analyse(&db, F);
        assert_eq!(codes(&before), ["resolve.missing-column"], "{before:?}");
        db.trace_queries(true);
        stmts[0] = "CREATE TABLE tmp_x (a int, b int);".into();
        db.set_text(F, Arc::from(join(&stmts)));
        let after = analyse(&db, F);
        let t = db.take_query_trace();
        assert!(after.is_empty(), "{after:?}");
        let mut expect: Vec<String> = vec![at(0)];
        expect.extend((1..=20u32).filter(|i| i % 2 == 1).map(at));
        expect.push(at(last));
        let mut got = ran(&t, "resolve");
        got.sort();
        expect.sort();
        assert_eq!(
            got, expect,
            "resolve ran for the edited statement and its dependents"
        );
        // Every later statement's scopes were built again (its context changed) and backdated
        // where the lookups answered the same.
        assert_eq!(ran(&t, "scopes").len(), stmts.len());
    });
}

#[test]
fn comment_edit_does_not_rerun_resolve() {
    big(|| {
        let mut stmts: Vec<String> = (0..6)
            .map(|i| format!("SELECT id, email FROM customers WHERE id = {i};"))
            .collect();
        stmts[3] = "SELECT id /* a note */, email\n  FROM customers WHERE nope = 3;".into();
        let mut db = seeded(&join(&stmts), &script());
        assert_eq!(codes(&analyse(&db, F)), ["resolve.missing-column"]);
        db.trace_queries(true);
        // A comment and the indentation change; the shape does not.
        stmts[3] =
            "SELECT id /* a much longer note */, email\n        FROM customers WHERE nope = 3;"
                .into();
        let text = join(&stmts);
        db.set_text(F, Arc::from(text.as_str()));
        let d = analyse(&db, F);
        let t = db.take_query_trace();
        assert_eq!(ran(&t, "parse").len(), 1, "the new text is parsed");
        assert!(ran(&t, "resolve").is_empty(), "{:?}", ran(&t, "resolve"));
        assert!(ran(&t, "scopes").is_empty());
        assert_eq!(executed(&t, "resolve"), 0);
        assert!(validated(&t, "resolve") >= 1);
        // The positions follow the new text: the miss is reported where `nope` now stands.
        assert_eq!(codes(&d), ["resolve.missing-column"]);
        let at_nope = text.find("nope").expect("the name");
        assert_eq!(usize::from(d[0].range.start()), at_nope);
        assert_eq!(usize::from(d[0].range.end()), at_nope + 4);
        let a = db.analysis();
        let names = a.names(F, 3).expect("not cancelled");
        let id = names.first().expect("names");
        let at_id = text.find("SELECT id /*").expect("stmt") + 7;
        assert_eq!(usize::from(id.range.start()), at_id);
        // The scopes readers get are over the current tree: resolving its names with them
        // answers what `resolve` answered over the canonical tree.
        let scopes = a.scopes(F, 3).expect("ok").expect("scopes");
        let ctx = a.context_before(F, 3).expect("ok").expect("a context");
        let p = a.parse(F, 3).expect("ok").expect("a statement");
        let refs: Vec<_> = p
            .root()
            .descendants()
            .filter(|n| n.kind() == sql_syntax::SyntaxKind::COLUMN_REF)
            .filter_map(|n| n.children().find_map(sql_syntax::ast::QualifiedName::cast))
            .collect();
        assert_eq!(refs.len(), 3);
        for q in &refs {
            let path = sql_ident::parse_qualified(
                sql_dialect::DialectId::Postgres,
                &q.syntax().text().to_string(),
            )
            .expect("a name");
            let r = sql_resolve::resolve_name(
                &path.parts,
                sql_resolve::NameKind::Column,
                sql_syntax::SyntaxNodePtr::new(q.syntax()),
                &scopes,
                &ctx,
            );
            let at = q.syntax().text_range() + p.range.start();
            let n = names.iter().find(|n| n.range == at).expect("the same name");
            assert_eq!(r, n.resolution, "{}", q.syntax());
            assert!(
                !matches!(r, sql_catalog::lookup::Lookup::Unknown(_)),
                "{r:?}"
            );
        }
    });
}

#[test]
fn unchanged_catalog_refresh_backdates_resolve() {
    big(|| {
        let stmts: Vec<String> = (0..10)
            .map(|i| format!("SELECT id, email, nope FROM customers WHERE id = {i};"))
            .collect();
        let mut db = seeded(&join(&stmts), &script());
        let before = analyse(&db, F);
        assert_eq!(before.len(), 10);
        // The same snapshot again (same generation): nothing is written.
        let rev = db.revision();
        db.trace_queries(true);
        db.set_catalog(C, Arc::new(seed()));
        assert_eq!(db.revision(), rev);
        assert!(db.take_query_trace().is_empty());
        // A refresh with a new generation and the same content: the lookups run again and
        // answer the same, so resolution and diagnostics backdate.
        db.set_catalog(C, Arc::new(seed_at(2)));
        assert_eq!(db.revision(), rev + 1);
        let after = analyse(&db, F);
        let t = db.take_query_trace();
        assert_eq!(after, before);
        assert_eq!(ran(&t, "scopes").len(), 10, "every lookup ran again");
        assert!(ran(&t, "resolve").is_empty(), "{:?}", ran(&t, "resolve"));
        assert!(ran(&t, "diagnostics").is_empty());
        assert!(
            ran(&t, "parse").is_empty(),
            "a catalog refresh never reparses"
        );
        assert!(validated(&t, "resolve") >= 10);
        // A refresh that adds the missing column reruns exactly the statements that name it.
        let mut json = seed_json().replacen("\"generation\": 1", "\"generation\": 3", 1);
        json = json.replacen(
            "{ \"name\": \"city\", \"type\": \"text\" },",
            "{ \"name\": \"city\", \"type\": \"text\" }, { \"name\": \"nope\", \"type\": \"text\" },",
            1,
        );
        db.set_catalog(C, Arc::new(catalog(&json)));
        let fixed = analyse(&db, F);
        let t = db.take_query_trace();
        assert!(fixed.is_empty(), "{fixed:?}");
        assert_eq!(ran(&t, "resolve").len(), 10);
        let _ = FileId(0);
    });
}

// ## m5-t43-perf: the split's side cache (the file's last `SqlDocument`, the change applied)
// answers what a split of the new text does. After every edit of a random sequence (inserts,
// deletes and replacements, across statement boundaries, inside strings, comments and dollar
// quotes, with multi-byte letters) the segments, the statements (range and text) and the
// diagnostics equal those of a fresh database opened with the same text; a dialect switch and
// a close and reopen in between start over.
mod split_cache {
    use super::*;
    use proptest::prelude::*;
    use sql_dialect::ClientFlavor;
    use sql_sema::{Segment, SqlDb};
    use sql_text::TextRange;

    const PIECES: [&str; 15] = [
        "SELECT id FROM customers;",
        " ",
        "\n",
        ";",
        "'it''s ğüşiöç'",
        "-- note ş\n",
        "/* block ;",
        "*/",
        "$$ body; $$",
        "$tag$",
        "INSERT INTO orders (id) VALUES (1);",
        "DELIMITER //\n",
        "//",
        "\\g",
        "Ünvan",
    ];

    type View = (Vec<Segment>, Vec<(TextRange, String)>, Vec<String>);

    fn view(db: &SqlDb, file: FileId) -> View {
        let a = db.analysis();
        let text = a.text(file).unwrap().unwrap();
        let stmts = a
            .statement_ranges(file)
            .unwrap()
            .into_iter()
            .map(|r| (r, text[usize::from(r.start())..usize::from(r.end())].to_owned()))
            .collect();
        (
            a.segments(file).unwrap(),
            stmts,
            codes(&a.diagnostics(file, everything()).unwrap()),
        )
    }

    fn fresh(text: &str, ctx: sql_dialect::DialectCtx) -> View {
        let mut db = SqlDb::new();
        db.set_catalog(C, Arc::new(seed()));
        db.open(F, Arc::from(text), ctx, ClientFlavor::None, &script());
        view(&db, F)
    }

    /// An edit: where (a fraction of the text, snapped to a character), how much to delete
    /// (characters) and which pieces to insert.
    fn edits() -> impl Strategy<Value = Vec<(f64, usize, Vec<usize>)>> {
        prop::collection::vec(
            (
                0.0..=1.0f64,
                0usize..30,
                prop::collection::vec(0..PIECES.len(), 0..3),
            ),
            1..12,
        )
    }

    fn edited(text: &str, (at, del, ins): &(f64, usize, Vec<usize>)) -> String {
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let i = ((chars.len() as f64) * at) as usize;
        let start = chars.get(i).map_or(text.len(), |c| c.0);
        let end = chars.get(i + del).map_or(text.len(), |c| c.0);
        let mut out = String::from(&text[..start]);
        for p in ins {
            out.push_str(PIECES[*p]);
        }
        out.push_str(&text[end..]);
        out
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn the_cached_split_answers_what_a_fresh_split_does(
            start in prop::collection::vec(0..PIECES.len(), 0..40),
            steps in edits(),
            switch_at in 0usize..12,
        ) {
            let start: String = start.iter().map(|p| PIECES[*p]).collect();
            big(move || {
                let mut db = SqlDb::new();
                db.set_catalog(C, Arc::new(seed()));
                let mut ctx = pg();
                db.open(F, Arc::from(start.as_str()), ctx, ClientFlavor::None, &script());
                let _ = view(&db, F);
                let mut text = start;
                for (n, step) in steps.iter().enumerate() {
                    text = edited(&text, step);
                    if n == switch_at {
                        ctx = mysql();
                        db.set_dialect(F, ctx, ClientFlavor::None);
                    }
                    if n == switch_at + 3 {
                        db.close(F);
                        db.open(F, Arc::from(text.as_str()), ctx, ClientFlavor::None, &script());
                    }
                    db.set_text(F, Arc::from(text.as_str()));
                    assert_eq!(view(&db, F), fresh(&text, ctx), "after step {n}: {text:?}");
                }
            });
        }
    }

    #[test]
    fn the_change_is_one_edit_between_the_common_ends() {
        big(|| {
            // Typing, deleting and replacing inside a multi-byte letter's neighbourhood.
            let mut db = SqlDb::new();
            db.set_catalog(C, Arc::new(seed()));
            let texts = [
                "SELECT 'ğ'; SELECT 2;",
                "SELECT 'ğş'; SELECT 2;",
                "SELECT 'ş'; SELECT 2;",
                "SELECT 'ş'; SELECT 2; SELECT 3;",
                "",
                "SELECT 1",
                "SELECT 1",
                "SELECT 11",
            ];
            db.open(F, Arc::from(texts[0]), pg(), ClientFlavor::None, &script());
            for t in texts {
                db.set_text(F, Arc::from(t));
                assert_eq!(view(&db, F), fresh(t, pg()), "{t:?}");
            }
        });
    }
}
