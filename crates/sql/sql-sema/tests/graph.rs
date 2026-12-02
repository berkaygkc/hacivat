//! M5 Task 25: the query graph's keys and inputs (alg/11 SEM-01): contexts are never shared
//! between files, `parse` reads the worker's green cache, Script and Playground fold as D-055
//! says, the catalog resolves `CREATE TABLE IF NOT EXISTS`, large files read no earlier
//! statement (R-M5-16), and closing a file drops it.

mod support;

use std::sync::Arc;

use sql_catalog::lookup::Lookup;
use sql_dialect::ClientFlavor;
use sql_parser::incremental::{DocSyntax, GreenCache, ParseScope, reparse_document};
use sql_parser::pool::DropOnPool;
use sql_resolve::{NameKind, ResolveMode, Resolved, resolve_name};
use sql_sema::{ConnId, FileConfig, FileId, SqlDb};
use sql_split::SqlDocument;
use sql_syntax::SyntaxNodePtr;
use sql_syntax::ast::{self, AstNode};
use support::*;

const MYSQL_APP: &str = r#"{ "dialect": "mysql", "lower_case_table_names": 0, "generation": 1,
  "search_path": [ { "schema": "app" } ],
  "schemas": [ { "name": "app", "relations": [
    { "name": "customers", "columns": [ { "name": "id", "type": "int", "pk": true } ] } ] } ] }"#;

#[test]
fn same_text_two_dialects_never_share_context() {
    big(|| {
        let text = "SELECT email FROM customers";
        let mut db = SqlDb::new();
        db.set_catalog(C, Arc::new(seed()));
        db.set_catalog(ConnId(2), Arc::new(catalog(MYSQL_APP)));
        let on = |c| FileConfig {
            connection: Some(c),
            mode: ResolveMode::Script,
            ..FileConfig::default()
        };
        db.open(FileId(1), Arc::from(text), pg(), ClientFlavor::None, &on(C));
        db.open(
            FileId(2),
            Arc::from(text),
            mysql(),
            ClientFlavor::None,
            &on(ConnId(2)),
        );
        // The same text, PostgreSQL against a catalog with a second connection to it.
        db.open(
            FileId(3),
            Arc::from(text),
            pg(),
            ClientFlavor::None,
            &on(ConnId(2)),
        );
        db.trace_queries(true);
        let a = db.analysis();
        let names = |f| a.names(FileId(f), 0).expect("not cancelled");
        let (pg_names, my_names, other) = (names(1), names(2), names(3));
        drop(a);
        // Two dialects: two statements, two parses.
        let t = db.take_query_trace();
        assert_eq!(ran(&t, "parse").len(), 2, "{:?}", ran(&t, "parse"));
        assert_eq!(ran(&t, "resolve").len(), 3, "one resolution per file");
        // PostgreSQL against the seed: `email` is a column of `customers`.
        assert!(matches!(
            &pg_names[0].resolution,
            Lookup::Found(r) if matches!(r.target, Resolved::Column { .. })
        ));
        // MySQL against `app`: `customers` has no `email`.
        assert!(
            matches!(my_names[0].resolution, Lookup::Missing(_)),
            "{my_names:?}"
        );
        // The PostgreSQL text again, against the MySQL connection's catalog: its own answer
        // (no PostgreSQL context leaks in).
        assert_ne!(other, pg_names);
        assert_eq!(pg_names[0].kind, NameKind::Column);
    });
}

#[test]
fn parse_reuses_the_workers_green_node() {
    big(|| {
        let text = "SELECT id FROM customers;\nSELECT email FROM customers WHERE id = 1;\n\
                    INSERT INTO orders (customer_id) VALUES (1);";
        let green = Arc::new(DropOnPool::without_pool(GreenCache::default()));
        // The worker's pass over the same document, with the shared cache.
        let doc = SqlDocument::new(text.to_string(), pg(), ClientFlavor::None);
        let mut syntax = DocSyntax::default();
        let stats = reparse_document(
            &mut syntax,
            &doc.snapshot(),
            &green,
            ParseScope::All,
            &|| false,
        );
        assert_eq!(stats.parsed, 3);
        let mut db = SqlDb::with_green_cache(green.clone());
        db.set_catalog(C, Arc::new(seed()));
        db.open(F, Arc::from(text), pg(), ClientFlavor::None, &script());
        let a = db.analysis();
        for (i, item) in syntax.items.iter().enumerate() {
            let p = a
                .parse(F, i as u32)
                .expect("not cancelled")
                .expect("a statement");
            assert_eq!(p.range, item.range);
            let ours: *const _ = &*p.parse.green;
            let theirs: *const _ = &**item.green.as_ref().expect("parsed");
            assert!(
                std::ptr::eq(ours, theirs),
                "statement {i} shares the green node"
            );
        }
        let _ = a.diagnostics(F, everything()).expect("not cancelled");
        drop(a);
        let n = db.parse_counts();
        assert_eq!(n.cache_hits, 3, "the shared cache hit counter rises");
        assert_eq!(n.parsed, 0, "no second parse");
    });
}

/// A script that moves the context in every way the fold reads: file DDL, transactions and a
/// rollback, savepoints, an in-file search path, an unreadable statement.
const MOVING: &str = "CREATE TABLE tmp_x (a int, b int);\n\
    CREATE TABLE IF NOT EXISTS tmp_y (y int);\n\
    BEGIN;\nCREATE TABLE tmp_r (r int);\nSELECT r FROM tmp_r;\nROLLBACK;\n\
    SELECT r, nope FROM tmp_r;\nSET search_path TO public;\nSAVEPOINT s1;\n\
    ALTER TABLE tmp_x ADD COLUMN c int;\n\
    WITH c AS (SELECT a FROM tmp_x) SELECT a, b, c.a, nope FROM c, tmp_x, customers;\n\
    SELECT y, c, nope FROM tmp_y, tmp_x;\nDO $$ BEGIN END $$;\nSELECT a, zzz FROM tmp_x;";

/// The one-pass contexts (`ScriptFold`, shared overlays) answer what folding each statement's
/// whole prefix with `fold_effects` and `overlay_view` answers.
#[test]
fn contexts_equal_the_whole_prefix_fold() {
    use sql_resolve::{PinnedSession, StmtContext, fold_effects, stmt_effects_in};
    big(|| {
        let seed: Arc<dyn sql_catalog::CatalogView> = Arc::new(seed());
        // The session's search path is the catalog's (so `SET search_path` is readable).
        let session = PinnedSession {
            search_path: seed.search_path(),
            database: None,
        };
        let mut db = seeded(MOVING, &script());
        db.set_session(C, session.clone());
        let a = db.analysis();
        let start = StmtContext::from_session(session);
        let mut effects = Vec::new();
        let n = a.statement_count(F).expect("ok") as u32;
        assert_eq!(n, 14);
        let read = |text: &str| {
            let p = sql_parser::parse_statement(
                text,
                &pg(),
                sql_parser::ParseMode::Tolerant,
                sql_parser::Limits::EDITOR,
            );
            let root = sql_syntax::SyntaxNode::new_root(p.green);
            let stmt = root
                .first_child()
                .and_then(ast::Stmt::cast)
                .expect("a statement");
            Arc::new(stmt_effects_in(&stmt, &pg(), seed.ident_ctx()))
        };
        for i in 0..n {
            let ctx = a.context_before(F, i).expect("ok").expect("a context");
            let expect = fold_effects(&start, &effects, ResolveMode::Script);
            assert_eq!(ctx, expect, "context before statement {i}");
            let p = a.parse(F, i).expect("ok").expect("a statement");
            let text = p.root().text().to_string();
            // Statement 1, `CREATE TABLE IF NOT EXISTS tmp_y`, is read with the catalog (no
            // `tmp_y` exists, so it creates it): its effects are the plain create's.
            effects.push(if i == 1 {
                read(&text.replace(" IF NOT EXISTS", ""))
            } else {
                read(&text)
            });
        }
        // Statement 1's catalog reading is a create: afterwards `tmp_y` resolves.
        let names = a.names(F, 11).expect("ok");
        let tmp_y = names
            .iter()
            .find(|n| n.kind == NameKind::Relation)
            .expect("tmp_y");
        assert!(
            matches!(&tmp_y.resolution, Lookup::Found(r) if r.layer == sql_resolve::SourceLayer::FileDdl),
            "{names:?}"
        );
    });
}

/// `resolve` reads only `effects_unknown` from the statement's context (the lookups are in the
/// scopes), and the scopes are built over the one-pass overlay with the context without its
/// deltas: every name resolves as with scopes built here from the full context and
/// `overlay_view`.
#[test]
fn resolve_reads_only_its_projection() {
    use sql_resolve::{CatalogLookup, build_scopes, overlay_view};
    big(|| {
        let db = seeded(MOVING, &script());
        let a = db.analysis();
        let seed: Arc<dyn sql_catalog::CatalogView> = Arc::new(seed());
        let mut checked = 0;
        for i in 0..a.statement_count(F).expect("not cancelled") as u32 {
            let p = a.parse(F, i).expect("ok").expect("a statement");
            let ctx = a.context_before(F, i).expect("ok").expect("a context");
            let view = overlay_view(seed.clone(), &ctx);
            let Some(stmt) = p.root().first_child().and_then(ast::Stmt::cast) else {
                continue;
            };
            let scopes = build_scopes(&stmt, &pg(), &CatalogLookup::overlay(&view, &ctx));
            assert_eq!(Some(Arc::new(scopes.clone())), a.scopes(F, i).expect("ok"));
            let names = a.names(F, i).expect("ok");
            let root = p.root();
            let positions: Vec<_> = root
                .descendants()
                .filter(|n| {
                    matches!(
                        n.kind(),
                        sql_syntax::SyntaxKind::COLUMN_REF
                            | sql_syntax::SyntaxKind::TABLE_REF
                            | sql_syntax::SyntaxKind::CALL_EXPR
                    )
                })
                .filter_map(|n| n.children().find_map(ast::QualifiedName::cast))
                .collect();
            assert_eq!(positions.len(), names.len());
            for (q, n) in positions.iter().zip(&names) {
                let Some(path) = sql_ident::parse_qualified(
                    sql_dialect::DialectId::Postgres,
                    &q.syntax().text().to_string(),
                ) else {
                    continue;
                };
                let full = resolve_name(
                    &path.parts,
                    n.kind,
                    SyntaxNodePtr::new(q.syntax()),
                    &scopes,
                    &ctx,
                );
                assert_eq!(full, n.resolution, "{}", q.syntax());
                checked += 1;
            }
        }
        assert!(checked >= 10, "{checked}");
    });
}

#[test]
fn script_and_playground_fold_as_d055_says() {
    big(|| {
        let text = "CREATE TABLE tmp_x (a int);\nSELECT a FROM tmp_x;";
        let mut db = seeded(text, &script());
        assert!(
            analyse(&db, F).is_empty(),
            "COMPL-49: Script sees the file's table"
        );
        db.set_config(F, &playground());
        let a = db.analysis();
        let n = a.names(F, 1).expect("ok");
        assert!(
            matches!(n[1].resolution, Lookup::Missing(_)),
            "COMPL-50: Playground does not: {n:?}"
        );
    });
}

#[test]
fn create_table_if_not_exists_is_read_with_the_catalog() {
    big(|| {
        // A missing table: the statement creates it.
        let db = seeded(
            "CREATE TABLE IF NOT EXISTS tmp_y (a int);\nSELECT a, nope FROM tmp_y;",
            &script(),
        );
        assert_eq!(codes(&analyse(&db, F)), ["resolve.missing-column"]);
        // An existing, schema-qualified table: nothing changes, the catalog's columns stand.
        let db = seeded(
            "CREATE TABLE IF NOT EXISTS public.customers (x int);\nSELECT email, x FROM customers;",
            &script(),
        );
        let d = analyse(&db, F);
        assert_eq!(codes(&d), ["resolve.missing-column"]);
        assert_eq!(d[0].args[0], sql_syntax::DiagArg::Sql(Arc::from("x")));
        // An existing table named without its schema: it may stand in a later schema of the
        // search path, so the reading stays unknown (no diagnostic either way).
        let db = seeded(
            "CREATE TABLE IF NOT EXISTS customers (x int);\nSELECT email, x FROM customers;",
            &script(),
        );
        assert!(analyse(&db, F).is_empty());
        // Without a catalog nothing is known.
        let mut db = SqlDb::new();
        db.open(
            F,
            Arc::from("CREATE TABLE IF NOT EXISTS tmp_y (a int);\nSELECT nope FROM tmp_y;"),
            pg(),
            ClientFlavor::None,
            &FileConfig {
                mode: ResolveMode::Script,
                ..FileConfig::default()
            },
        );
        assert!(analyse(&db, F).is_empty());
    });
}

#[test]
fn large_files_read_no_earlier_statement() {
    big(|| {
        let text =
            "CREATE TABLE tmp_x (a int);\nSELECT a, nope FROM tmp_x;\nSELECT nope FROM customers;";
        let mut db = seeded(text, &script());
        assert_eq!(analyse(&db, F).len(), 2, "the full tier reads the CREATE");
        let reduced = FileConfig {
            reduced_tier: true,
            ..script()
        };
        db.set_config(F, &reduced);
        let a = db.analysis();
        assert!(a.is_large(F).expect("ok"));
        // Statement 1 cannot know `tmp_x`, statement 2 cannot know whether an earlier one
        // changed `customers`: no certain miss in either.
        assert!(a.diagnostics(F, everything()).expect("ok").is_empty());
        let ctx = a.context_before(F, 2).expect("ok").expect("a context");
        assert!(ctx.effects_unknown);
    });
}

#[test]
fn closing_a_file_drops_its_inputs() {
    big(|| {
        let mut db = seeded("SELECT nope FROM customers;", &script());
        assert_eq!(analyse(&db, F).len(), 1);
        db.close(F);
        let a = db.analysis();
        assert_eq!(a.statement_count(F).expect("ok"), 0);
        assert_eq!(a.text(F).expect("ok"), None);
        drop(a);
        // Reopened, it is a new document.
        db.open(
            F,
            Arc::from("SELECT id FROM customers;"),
            pg(),
            ClientFlavor::None,
            &script(),
        );
        assert!(analyse(&db, F).is_empty());
    });
}

#[test]
fn a_file_waits_for_its_connections_catalog() {
    big(|| {
        let mut db = SqlDb::new();
        db.open(
            F,
            Arc::from("SELECT nope FROM customers;"),
            pg(),
            ClientFlavor::None,
            &script(),
        );
        assert!(analyse(&db, F).is_empty(), "no catalog: nothing is certain");
        db.set_catalog(C, Arc::new(seed()));
        assert_eq!(codes(&analyse(&db, F)), ["resolve.missing-column"]);
    });
}
