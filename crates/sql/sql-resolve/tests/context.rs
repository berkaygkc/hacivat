//! M5 Task 22: resolve modes (SQL-RES-04, D-055). Playground resolves every statement against
//! the session alone; Script folds the file's earlier effects (DDL, `SET search_path`, `USE`,
//! `ATTACH`) into the context of later ones.

mod t22;

use std::sync::Arc;

use sql_catalog::CatalogView;
use sql_catalog::lookup::{Lookup, MissingReason};
use sql_catalog::overlay::probe_column;
use sql_ident::Ident;
use sql_resolve::{
    PinnedSession, ResolveMode, StmtContext, StmtEffects, fold_effects, overlay_view,
    stmt_effects_in, touched_objects,
};
use t22::{
    big, last_read, mysql, mysql_catalog, pg, pg_catalog, rel, sqlite, sqlite_catalog, stmts,
};

fn ident(s: &str) -> Ident {
    Ident {
        text: Arc::from(s),
        quoted: false,
    }
}

/// COMPL-49's shape: in Script mode a table the file created is `Found`, with its columns.
#[test]
fn script_mode_sees_file_ddl() {
    let cat = pg_catalog();
    let (table, column) = big(|| {
        let d = pg();
        let ss = stmts("CREATE TABLE tmp_x(a int); SELECT a FROM tmp_x", &d);
        let effects = vec![Arc::new(stmt_effects_in(&ss[0], &d, cat.ident_ctx()))];
        let start = StmtContext::from_session(t22::session_of(&*cat));
        let ctx = fold_effects(&start, &effects, ResolveMode::Script);
        let base: Arc<dyn CatalogView> = cat.clone();
        let view = overlay_view(base, &ctx);
        let t = touched_objects(&ss[1], &d, &ctx.session, Some(&view));
        let table = t.reads().next().expect("tmp_x is read").resolved.clone();
        let column = match &table {
            Lookup::Found(r) => probe_column(&view, r, &ident("a")).map(|c| c.name),
            _ => Lookup::Missing(MissingReason::NotFound),
        };
        (table, column)
    });
    assert_eq!(table, Lookup::Found(rel("public", "tmp_x")));
    assert_eq!(column, Lookup::Found(Arc::from("a")));
}

/// COMPL-50: Playground ignores the file's DDL: the table is what the catalog says (`Missing`).
#[test]
fn playground_ignores_file_ddl() {
    let cat = pg_catalog();
    let (table, ctx) = big(|| {
        last_read(
            "CREATE TABLE tmp_x(a int); SELECT a FROM tmp_x",
            &pg(),
            &cat,
            ResolveMode::Playground,
        )
    });
    assert_eq!(table, Lookup::Missing(MissingReason::NotFound));
    assert!(ctx.deltas.is_empty() && !ctx.effects_unknown);
}

/// alg/12 RES-04's DataGrip case: `SET search_path TO information_schema` moves `actor` out of
/// reach in Script mode only.
#[test]
fn set_search_path_differs_by_mode() {
    let cat = pg_catalog();
    let text = "SET search_path TO information_schema; SELECT * FROM actor";
    let (play, script) = big(|| {
        (
            last_read(text, &pg(), &cat, ResolveMode::Playground).0,
            last_read(text, &pg(), &cat, ResolveMode::Script).0,
        )
    });
    assert_eq!(play, Lookup::Found(rel("public", "actor")));
    assert_eq!(script, Lookup::Missing(MissingReason::NotFound));
}

/// An unqualified create lands under the search path in force when it ran, not the last one.
#[test]
fn creates_are_placed_under_the_path_in_force() {
    let cat = pg_catalog();
    let (found, other) = big(|| {
        let text = "SET search_path TO information_schema; CREATE TABLE z (a int); \
                    SET search_path TO public; SELECT * FROM information_schema.z";
        let found = last_read(text, &pg(), &cat, ResolveMode::Script).0;
        let text2 = "SET search_path TO information_schema; CREATE TABLE z (a int); \
                     SET search_path TO public; SELECT * FROM public.z";
        (found, last_read(text2, &pg(), &cat, ResolveMode::Script).0)
    });
    assert_eq!(found, Lookup::Found(rel("information_schema", "z")));
    assert_eq!(other, Lookup::Missing(MissingReason::NotFound));
}

/// `SET search_path` rolls back with its transaction; `SET LOCAL` ends with it. With no `BEGIN`
/// in the file (fix round 1), `SET LOCAL` and a `SAVEPOINT`'s `ROLLBACK TO` depend on whether
/// the session has a transaction open: unknown.
#[test]
fn pg_settings_follow_the_transaction() {
    let cat = pg_catalog();
    let cases = big(|| {
        [
            "BEGIN; SET search_path TO information_schema; ROLLBACK; SELECT * FROM actor",
            "BEGIN; SET LOCAL search_path TO information_schema; COMMIT; SELECT * FROM actor",
            "SET LOCAL search_path TO information_schema; SELECT * FROM actor",
            "BEGIN; SET LOCAL search_path TO information_schema; SELECT * FROM actor",
            "BEGIN; SET search_path TO information_schema; COMMIT; SELECT * FROM actor",
            "SAVEPOINT s; SET search_path TO information_schema; ROLLBACK TO s; \
             SELECT * FROM actor",
            "BEGIN; SAVEPOINT s; SET search_path TO information_schema; ROLLBACK TO s; \
             SELECT * FROM actor",
        ]
        .map(|t| last_read(t, &pg(), &cat, ResolveMode::Script).0)
    });
    let found = Lookup::Found(rel("public", "actor"));
    let missing = Lookup::Missing(MissingReason::NotFound);
    let unknown = Lookup::Unknown(sql_catalog::lookup::UnknownReason::NotLoaded);
    assert_eq!(
        cases,
        [
            found.clone(),
            found.clone(),
            unknown.clone(),
            missing.clone(),
            missing,
            unknown,
            found
        ]
    );
}

/// Statements that move `$user` or set the path in a way nobody reads make later unqualified
/// names `Unknown`, never `Missing` nor the old schema's `Found`.
#[test]
fn unreadable_path_changes_make_names_unknown() {
    let cat = pg_catalog();
    let cases = big(|| {
        [
            "SET ROLE other; SELECT * FROM actor",
            "SET role = other; SELECT * FROM actor",
            "SET SESSION AUTHORIZATION other; SELECT * FROM actor",
            "RESET ROLE; SELECT * FROM actor",
            "RESET search_path; SELECT * FROM actor",
            "SET search_path TO DEFAULT; SELECT * FROM actor",
            "SET search_path TO \"$user\", public; SELECT * FROM actor",
            "SELECT set_config('search_path', 'information_schema', false); SELECT * FROM actor",
            "SELECT pg_catalog.SET_CONFIG('search_path', 'x', false); SELECT * FROM actor",
            "DO $$ BEGIN PERFORM 1; END $$; SELECT * FROM actor",
        ]
        .map(|t| (t, last_read(t, &pg(), &cat, ResolveMode::Script)))
    });
    for (text, (resolved, ctx)) in cases {
        assert!(
            matches!(resolved, Lookup::Unknown(_)),
            "{text}: {resolved:?}"
        );
        assert!(
            !matches!(ctx.session.search_path, Lookup::Found(_)),
            "{text}"
        );
        assert!(ctx.path_from_file, "{text}");
    }
}

/// `SET SCHEMA 'x'` and a string list (`'a, "B"'`) are read as the server reads them.
#[test]
fn pg_search_path_values_are_read_like_the_server() {
    let cat = pg_catalog();
    let cases = big(|| {
        [
            "SET SCHEMA 'information_schema'; SELECT * FROM actor",
            "SET search_path = 'information_schema, \"x\"'; SELECT * FROM actor",
            "SET search_path TO information_schema, public; SELECT * FROM actor",
        ]
        .map(|t| last_read(t, &pg(), &cat, ResolveMode::Script).0)
    });
    let missing = Lookup::Missing(MissingReason::NotFound);
    assert_eq!(
        cases,
        [
            missing.clone(),
            missing,
            Lookup::Found(rel("public", "actor"))
        ]
    );
}

/// MySQL/MariaDB `USE db` moves unqualified names to that database.
#[test]
fn mysql_use_moves_the_current_database() {
    let cat = mysql_catalog();
    let (moved, stays, ctx) = big(|| {
        let (moved, ctx) = last_read(
            "USE other; SELECT * FROM t",
            &mysql(),
            &cat,
            ResolveMode::Script,
        );
        let stays = last_read("SELECT * FROM t", &mysql(), &cat, ResolveMode::Script).0;
        (moved, stays, ctx)
    });
    assert_eq!(moved, Lookup::Found(rel("other", "t")));
    assert_eq!(stays, Lookup::Missing(MissingReason::NotFound));
    assert_eq!(ctx.session.database.as_deref(), Some("other"));
}

/// SQLite `ATTACH … AS aux`: the attached schema's objects are not known (`Unknown`, never
/// `Missing`); `DETACH` removes it from the search order.
#[test]
fn sqlite_attach_is_unknown_not_missing() {
    let cat = sqlite_catalog();
    let (attached, ctx) = big(|| {
        last_read(
            "ATTACH 'x.db' AS aux; SELECT * FROM aux.t",
            &sqlite(),
            &cat,
            ResolveMode::Script,
        )
    });
    assert!(matches!(attached, Lookup::Unknown(_)), "{attached:?}");
    let Lookup::Found(path) = &ctx.session.search_path else {
        panic!("a known path: {:?}", ctx.session.search_path)
    };
    assert_eq!(
        path.iter().map(|e| e.schema.as_str()).collect::<Vec<_>>(),
        ["temp", "main", "aux"]
    );
}

/// A Playground fold is the start context, whatever the file did.
#[test]
fn playground_fold_is_the_start() {
    let start = StmtContext::from_session(PinnedSession::unknown());
    let effects = vec![Arc::new(StmtEffects::unknown())];
    assert_eq!(
        fold_effects(&start, &effects, ResolveMode::Playground),
        start
    );
    let folded = fold_effects(&start, &effects, ResolveMode::Script);
    assert!(folded.effects_unknown && folded.path_from_file);
}
