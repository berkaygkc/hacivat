//! M5 Task 22 fix round 2: the re-review's findings (R1, R2 critical; I-a; the minor), each
//! pinned by a test that failed before its fix, and R-M5-74 as amended: after a statement that
//! is incomplete or may run stored code, nothing later in the text resolves.

mod t22;

use sql_catalog::CatalogView;
use sql_catalog::lookup::Lookup;
use sql_dialect::DialectCtx;
use sql_parser::pool::ParsePool;
use sql_resolve::{
    IncompleteWhy, PinnedSession, TouchedAccess, TouchedObjects, stmt_effects, touched_objects,
    touched_objects_for_text,
};
use t22::{big, catalog, mysql, mysql_catalog, pg, pg_catalog, rel, session_of, stmt};

fn facade(text: &str, d: DialectCtx) -> Vec<TouchedObjects> {
    let cat = if d.id == sql_dialect::DialectId::Postgres {
        pg_catalog()
    } else {
        mysql_catalog()
    };
    let pool = ParsePool::new(1);
    let view: &dyn CatalogView = &*cat;
    touched_objects_for_text(text, &d, &session_of(view), Some(view), &pool).expect("an answer")
}

/// The entries after the first are all incomplete (the attack text after a context change).
fn rest_unknown(text: &str, d: DialectCtx) {
    let got = facade(text, d);
    assert!(got.len() >= 2, "{text}: {got:?}");
    for (i, t) in got.iter().enumerate().skip(1) {
        assert!(!t.is_complete(), "{text}: entry {i} complete: {t:?}");
    }
}

/// R1: an unreadable call name may be `set_config('client_encoding', …)`; an incomplete
/// statement ends the pinning; `FETCH`/`MOVE` run a cursor's unknown query.
#[test]
fn r1_unreadable_calls_and_incomplete_statements_unpin_the_rest() {
    rest_unknown(
        "SELECT U&\"set_c\\006fnfig\"('client_encoding','SJIS',false); \
         SELECT E'\\u0081\\'; DELETE FROM public.actor; --'",
        pg(),
    );
    let e = big(|| {
        stmt_effects(
            &stmt(
                "SELECT U&\"set_c\\006fnfig\"('client_encoding','SJIS',false)",
                &pg(),
            ),
            &pg(),
        )
    });
    assert!(e.unknown, "{e:?}");
    for text in ["FETCH ALL FROM c", "MOVE NEXT IN c", "FETCH c"] {
        let e = big(|| stmt_effects(&stmt(text, &pg()), &pg()));
        assert!(e.unknown, "{text}: {e:?}");
        rest_unknown(&format!("{text}; SELECT * FROM public.users"), pg());
    }
}

/// R2: a write to `pg_settings` sets a setting; a call (any function may `SET client_encoding`)
/// ends the pinning, qualified names included.
#[test]
fn r2_stored_code_and_pg_settings_unpin_the_rest() {
    for text in [
        "UPDATE pg_settings SET setting = 'SJIS' WHERE name = 'client_encoding'",
        "UPDATE pg_catalog.pg_settings SET setting = 'evil' WHERE name = 'search_path'",
    ] {
        let e = big(|| stmt_effects(&stmt(text, &pg()), &pg()));
        assert!(e.unknown, "{text}: {e:?}");
    }
    rest_unknown(
        "UPDATE pg_settings SET setting = 'SJIS' WHERE name = 'client_encoding'; \
         SELECT E'\\'; DELETE FROM public.actor; --'",
        pg(),
    );
    rest_unknown(
        "SELECT public.fmt(null); SELECT E'\\'; DELETE FROM public.actor; --'",
        pg(),
    );
    rest_unknown(
        "SELECT app.f(); SELECT '丁\\'; DROP TABLE app.orders; -- '",
        mysql(),
    );
    rest_unknown(
        "INSERT INTO public.actor VALUES (1); SELECT * FROM public.users",
        pg(),
    );
    // A plain table read runs nothing: the next statement stays pinned.
    let got = facade("SELECT * FROM actor; SELECT * FROM public.users", pg());
    assert!(got[1].is_complete(), "{got:?}");
    assert_eq!(
        got[1].reads().next().expect("a read").resolved,
        Lookup::Found(rel("public", "users"))
    );
}

/// I-a: only grammar keyword types (always `pg_catalog`) and `pg_catalog.`-qualified names are
/// exempt; a plain name such as `text` resolves through the pinned path (an earlier schema can
/// shadow it).
#[test]
fn i_a_plain_type_names_resolve_through_the_path() {
    let cat = catalog(
        r#"{ "dialect": "postgres", "encoding": "UTF8",
             "search_path": [ "public", { "schema": "pg_catalog", "must_exist": true } ],
             "schemas": [
               { "name": "pg_catalog", "system": true,
                 "types": [ { "name": "text", "kind": "base" },
                            { "name": "date", "kind": "base" } ] },
               { "name": "public",
                 "types": [ { "name": "text", "kind": "domain", "base": "varchar" } ] }
             ] }"#,
    );
    let uses = |text: &str| {
        let cat = cat.clone();
        big(move || {
            let view: &dyn CatalogView = &*cat;
            let t = touched_objects(&stmt(text, &pg()), &pg(), &session_of(view), Some(view));
            let uses: Vec<Lookup<sql_catalog::types::RelRef>> = t
                .objects
                .iter()
                .filter(|o| o.access == TouchedAccess::Use)
                .map(|o| o.resolved.clone())
                .collect();
            (uses, t.is_complete())
        })
    };
    assert_eq!(
        uses("SELECT 'x'::text"),
        (vec![Lookup::Found(rel("public", "text"))], true)
    );
    assert_eq!(
        uses("SELECT '2020-01-01'::date"),
        (vec![Lookup::Found(rel("pg_catalog", "date"))], true)
    );
    for text in [
        "SELECT 'x'::pg_catalog.text",
        "SELECT 1::int, 2::integer, 3::bigint, 'x'::varchar(3), 1::double precision",
        "SELECT true::boolean, 1.5::numeric(3, 1), 'x'::character varying(2)",
    ] {
        assert_eq!(uses(text), (vec![], true), "{text}");
    }
    // A quoted keyword is a plain name.
    let (u, _) = uses("SELECT 1::\"int\"");
    assert_eq!(u.len(), 1);
    // Through the seed's unloaded `pg_catalog`, a plain built-in name is not known.
    let t = big(|| {
        let cat = pg_catalog();
        let view: &dyn CatalogView = &*cat;
        touched_objects(
            &stmt("SELECT 'x'::text", &pg()),
            &pg(),
            &session_of(view),
            Some(view),
        )
    });
    assert!(
        t.incomplete
            .iter()
            .any(|i| i.why == IncompleteWhy::UnresolvedType),
        "{t:?}"
    );
}

/// Minor: PostgreSQL `SET NAMES` and MySQL `SET CHARACTER SET DEFAULT` fail Strict today; they
/// stay context changes whatever the grammar later reads.
#[test]
fn encoding_forms_strict_refuses_stay_context_changes() {
    for (text, d) in [
        ("SET NAMES 'SJIS'", pg()),
        ("SET NAMES DEFAULT", pg()),
        ("SET CHARACTER SET DEFAULT", mysql()),
    ] {
        let e = big(|| stmt_effects(&stmt(text, &d), &d));
        assert!(e.unknown, "{text}: {e:?}");
        rest_unknown(&format!("{text}; SELECT 1"), d);
    }
    let _ = PinnedSession::unknown();
}
