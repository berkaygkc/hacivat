//! M5 Task 22: the salsa-free facade M8 calls (P-4): split, Strict parse on a big stack,
//! touched objects per statement; a statement it cannot read is unknown, never empty.

mod t22;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use sql_catalog::lookup::Lookup;
use sql_catalog::overlay::MemCatalog;
use sql_catalog::types::{
    ColumnInfo, FkEdge, FnSig, Name, RelInfo, RelRef, SchemaInfo, SettingInfo, TypeInfo,
};
use sql_catalog::{CatalogView, SearchPathEntry};
use sql_ident::key::{IdentCtx, IdentKey};
use sql_parser::pool::ParsePool;
use sql_resolve::{
    IncompleteWhy, PinnedSession, TouchedError, TouchedObjects, touched_objects,
    touched_objects_for_text,
};
use t22::{big, mysql, names, pg, pg_catalog, rel, session_of, stmts};

/// A catalog view that records, for every call, whether it ran on a big-stack thread.
struct Observed {
    inner: Arc<MemCatalog>,
    calls: AtomicUsize,
    small: Mutex<Vec<String>>,
}

impl Observed {
    fn note(&self, what: &str) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !sql_parser::pool::on_big_stack() {
            self.small
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(what.to_string());
        }
    }
}

impl CatalogView for Observed {
    fn generation(&self) -> u64 {
        self.inner.generation()
    }
    fn ident_ctx(&self) -> &IdentCtx {
        self.inner.ident_ctx()
    }
    fn schemas(&self) -> Lookup<Arc<[SchemaInfo]>> {
        self.note("schemas");
        self.inner.schemas()
    }
    fn relation(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<RelInfo> {
        self.note("relation");
        self.inner.relation(schema, name)
    }
    fn relations(&self, schema: &IdentKey) -> Lookup<Arc<[RelInfo]>> {
        self.note("relations");
        self.inner.relations(schema)
    }
    fn columns(&self, rel: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        self.note("columns");
        self.inner.columns(rel)
    }
    fn functions(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        self.note("functions");
        self.inner.functions(schema, name)
    }
    fn functions_in(&self, schema: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        self.inner.functions_in(schema)
    }
    fn types(&self, schema: &IdentKey) -> Lookup<Arc<[TypeInfo]>> {
        self.inner.types(schema)
    }
    fn foreign_keys(&self, rel: &RelRef) -> Lookup<Arc<[FkEdge]>> {
        self.inner.foreign_keys(rel)
    }
    fn virtual_fks(&self, rel: &RelRef) -> Arc<[FkEdge]> {
        self.inner.virtual_fks(rel)
    }
    fn databases(&self) -> Lookup<Arc<[Name]>> {
        self.inner.databases()
    }
    fn settings(&self) -> Lookup<Arc<[SettingInfo]>> {
        self.inner.settings()
    }
    fn row_estimate(&self, rel: &RelRef) -> Option<u64> {
        self.inner.row_estimate(rel)
    }
    fn search_path(&self) -> Lookup<Arc<[SearchPathEntry]>> {
        self.note("search_path");
        self.inner.search_path()
    }
}

/// Called from a plain test thread, the facade parses and walks on a big stack (the catalog
/// sees only big-stack calls), and answers what `touched_objects` answers per statement.
#[test]
fn facade_parses_on_the_pool_and_matches_touched_objects() {
    let cat = Observed {
        inner: pg_catalog(),
        calls: AtomicUsize::new(0),
        small: Mutex::new(Vec::new()),
    };
    assert!(!sql_parser::pool::on_big_stack());
    let pool = ParsePool::new(1);
    let pinned = session_of(&*cat.inner);
    // A table read runs no stored code (R-M5-74), so the second statement stays pinned.
    let text = "SELECT * FROM auth.users;\nSELECT u.pw, c.fmt FROM auth.users u, actor c";
    let got = touched_objects_for_text(text, &pg(), &pinned, Some(&cat), &pool).expect("an answer");
    assert!(
        cat.calls.load(Ordering::SeqCst) > 0,
        "the catalog was asked"
    );
    assert!(
        cat.small
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty(),
        "catalog calls off a big stack"
    );
    let inner = cat.inner.clone();
    let expected: Vec<TouchedObjects> = big(|| {
        let view: &dyn CatalogView = &*inner;
        let starts = [0u32, 26];
        stmts(text, &pg())
            .iter()
            .zip(starts)
            .map(|(s, at)| touched_objects(s, &pg(), &pinned, Some(view)).shifted(at.into()))
            .collect()
    });
    assert_eq!(got, expected);
    assert_eq!(names(got[0].reads()), ["auth.users"]);
    assert_eq!(
        got[1]
            .reads()
            .map(|o| o.resolved.clone())
            .collect::<Vec<_>>(),
        [
            Lookup::Found(rel("auth", "users")),
            Lookup::Found(rel("public", "actor"))
        ]
    );
    assert_eq!(names(got[1].calls()), ["fmt"]);
    assert!(got.iter().all(TouchedObjects::is_complete));
}

/// A statement Strict mode refuses is unknown (incomplete, no objects), never an empty
/// complete list, and the statements around it are still read.
#[test]
fn facade_unparseable_statement_is_unknown_not_empty() {
    let pool = ParsePool::new(1);
    let text = "SELECT * FROM a; SELEC pw FROM secret; SELECT * FROM b";
    let got = touched_objects_for_text(text, &pg(), &PinnedSession::unknown(), None, &pool)
        .expect("an answer");
    assert_eq!(got.len(), 3);
    assert!(!got[1].is_complete());
    assert!(got[1].objects.is_empty());
    assert_eq!(got[1].incomplete[0].why, IncompleteWhy::Unparsed);
    assert_eq!(names(got[0].reads()), ["a"]);
    // After a statement nobody read, later names do not resolve through the pinned session.
    assert_eq!(names(got[2].reads()), ["b"]);
    assert!(
        got[2]
            .incomplete
            .iter()
            .any(|i| i.why == IncompleteWhy::ContextChanged)
    );
}

/// The text's own `SET search_path`, `SET ROLE` or DDL never steers resolution: later
/// statements are unresolved and incomplete.
#[test]
fn facade_context_changes_unresolve_later_statements() {
    let cat = pg_catalog();
    let pool = ParsePool::new(1);
    let pinned = session_of(&*cat);
    for text in [
        "SET search_path TO auth; SELECT * FROM users",
        "SET ROLE admin; SELECT * FROM users",
        "CREATE TEMP TABLE users (pw text); SELECT * FROM users",
        "ROLLBACK; SELECT * FROM users",
        // A function's body may `SET search_path` (or anything else).
        "SELECT public.fmt(a) FROM actor a; SELECT * FROM users",
    ] {
        let got =
            touched_objects_for_text(text, &pg(), &pinned, Some(&*cat), &pool).expect("an answer");
        let last = got.last().expect("statements");
        let read = last.reads().next().expect("users is read");
        assert!(
            matches!(read.resolved, Lookup::Unknown(_)),
            "{text}: {read:?}"
        );
        assert!(!last.is_complete(), "{text}");
    }
    // Reads and BEGIN change nothing.
    let got = touched_objects_for_text(
        "BEGIN; SELECT 1; SELECT * FROM users",
        &pg(),
        &pinned,
        Some(&*cat),
        &pool,
    )
    .expect("an answer");
    assert_eq!(
        got[2].reads().next().expect("a read").resolved,
        Lookup::Found(rel("public", "users"))
    );
    assert!(got[2].is_complete());
}

/// A MySQL executable comment is text the server runs: the statement that holds it (or the
/// comment standing as a statement) is unknown, and so is every statement when one lies outside
/// all of them; the text never reads as complete.
#[test]
fn facade_executable_comments_are_unknown() {
    let pool = ParsePool::new(1);
    for (text, unknown) in [
        ("SELECT 1; /*!50000 DROP TABLE t */", vec![false, true]),
        ("SELECT 1 /*!50000 , (SELECT pw FROM secret) */", vec![true]),
        ("/*!50000 DROP TABLE t */ SELECT 1", vec![true]),
    ] {
        let got = touched_objects_for_text(text, &mysql(), &PinnedSession::unknown(), None, &pool)
            .expect("an answer");
        let got: Vec<bool> = got.iter().map(|t| !t.is_complete()).collect();
        assert_eq!(got, unknown, "{text}");
    }
    let got = touched_objects_for_text(
        "/*!50000 DELETE FROM t; */ SELECT 1",
        &mysql(),
        &PinnedSession::unknown(),
        None,
        &pool,
    )
    .expect("an answer");
    assert!(
        !got.is_empty() && got.iter().any(|t| !t.is_complete()),
        "{got:?}"
    );
}

/// Past the Strict size limit the facade refuses the text; on a big stack it runs inline.
#[test]
fn facade_limits_and_inline_runs() {
    let pool = ParsePool::new(1);
    let big_text = "SELECT 1;".repeat(200_000);
    assert_eq!(
        touched_objects_for_text(&big_text, &pg(), &PinnedSession::unknown(), None, &pool),
        Err(TouchedError::TooComplex)
    );
    let inline = big(|| {
        touched_objects_for_text(
            "DELETE FROM t",
            &pg(),
            &PinnedSession::unknown(),
            None,
            &pool,
        )
    })
    .expect("an answer");
    assert_eq!(names(inline[0].writes()), ["t"]);
    assert!(
        touched_objects_for_text("", &pg(), &PinnedSession::unknown(), None, &pool)
            .expect("an answer")
            .is_empty()
    );
}
