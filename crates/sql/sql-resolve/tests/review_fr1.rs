//! M5 Task 22 fix round 1: the hostile review's findings (C1–C5 critical, I1–I5, minors), each
//! pinned by a test that failed before its fix.

mod t22;

use sql_catalog::CatalogView;
use sql_catalog::lookup::Lookup;
use sql_dialect::DialectCtx;
use sql_parser::pool::ParsePool;
use sql_resolve::{
    IncompleteWhy, PinnedSession, TouchedAccess, TouchedError, TouchedKind, TouchedObjects,
    stmt_effects, touched_objects, touched_objects_for_text,
};
use t22::{big, mysql, mysql_catalog, names, pg, pg_catalog, session_of, stmt};

fn touched(text: &str, d: DialectCtx) -> TouchedObjects {
    big(move || touched_objects(&stmt(text, &d), &d, &PinnedSession::unknown(), None))
}

fn facade_pg(text: &str) -> Vec<TouchedObjects> {
    let cat = pg_catalog();
    let pool = ParsePool::new(1);
    let view: &dyn CatalogView = &*cat;
    touched_objects_for_text(text, &pg(), &session_of(view), Some(view), &pool).expect("an answer")
}

fn facade_mysql(text: &str) -> Vec<TouchedObjects> {
    let cat = mysql_catalog();
    let pool = ParsePool::new(1);
    let view: &dyn CatalogView = &*cat;
    touched_objects_for_text(text, &mysql(), &session_of(view), Some(view), &pool)
        .expect("an answer")
}

/// C1: a SET/RESET target nobody can read (`U&"…"`) may be `search_path` or `role`: the effects
/// are unknown, the statement incomplete, and later statements unresolved.
#[test]
fn c1_unreadable_setting_names_are_unknown() {
    for text in [
        "SET U&\"search_p\\0061th\" = evil",
        "SET U&\"r\\006fle\" = bob",
        "RESET U&\"search_p\\0061th\"",
    ] {
        let e = big(|| stmt_effects(&stmt(text, &pg()), &pg()));
        assert!(e.unknown, "{text}: {e:?}");
        assert!(!touched(text, pg()).is_complete(), "{text}");
        let got = facade_pg(&format!("{text}; SELECT * FROM actor"));
        let last = got.last().expect("entries");
        assert!(!last.is_complete(), "{text}");
        assert!(matches!(
            last.reads().next().expect("a read").resolved,
            Lookup::Unknown(_)
        ));
    }
}

/// C2: a client-encoding change re-lexes the rest of the text (a gbk/SJIS 0x5C trailing byte):
/// the effects are unknown and every later statement is unresolved and incomplete.
#[test]
fn c2_client_encoding_changes_are_context_changes() {
    for (text, d) in [
        ("SET NAMES gbk", mysql()),
        ("SET CHARACTER SET gbk", mysql()),
        ("SET CHARSET gbk", mysql()),
        ("SET character_set_client = gbk", mysql()),
        ("SET @@character_set_client = gbk", mysql()),
        ("SET @@session.character_set_client = gbk", mysql()),
        ("SET client_encoding = 'SJIS'", pg()),
        ("SET client_encoding TO 'SJIS'", pg()),
        ("RESET client_encoding", pg()),
        ("SET NAMES 'SJIS'", pg()),
        ("SELECT set_config('client_encoding', 'SJIS', false)", pg()),
    ] {
        let e = big(|| stmt_effects(&stmt(text, &d), &d));
        assert!(e.unknown, "{text}: {e:?}");
    }
    let got = facade_mysql("SET NAMES gbk; SELECT '丁\\'; DROP TABLE orders; -- '");
    assert!(got.len() >= 2);
    assert!(got[1..].iter().all(|t| !t.is_complete()), "{got:?}");
    let got = facade_pg("SET client_encoding = 'SJIS'; SELECT * FROM actor");
    assert!(!got[1].is_complete());
}

/// C3: MySQL's `DELETE FROM a USING orders AS a, …` deletes from `orders` (through the alias);
/// a target that names no reference is incomplete.
#[test]
fn c3_mysql_delete_targets_resolve_through_aliases() {
    let t = touched("DELETE FROM a USING orders AS a, other.t AS b", mysql());
    assert_eq!(names(t.writes()), ["orders"], "{t:?}");
    assert!(t.is_complete(), "{t:?}");
    let t = touched(
        "DELETE FROM a, b USING orders AS a JOIN other.t AS b",
        mysql(),
    );
    assert_eq!(names(t.writes()), ["orders", "other.t"], "{t:?}");
    let t = touched("DELETE FROM nope USING orders AS a", mysql());
    assert!(!t.is_complete(), "{t:?}");
    let t = touched("DELETE t FROM orders AS t2 JOIN other.t", mysql());
    assert!(!names(t.writes()).contains(&"t".to_string()), "{t:?}");
    assert!(t.is_complete(), "{t:?}");
    let t = touched("DELETE zz FROM orders AS t2", mysql());
    assert!(!t.is_complete(), "{t:?}");
    // PostgreSQL's `DELETE FROM a USING b`: `a` is the table itself.
    let t = touched("DELETE FROM a USING b", pg());
    assert_eq!(names(t.writes()), ["a"]);
}

/// C4: a name nobody can read in a field access, a sample method, a column list, a `*`
/// qualifier or an operator's schema makes the list incomplete, never silently shorter.
#[test]
fn c4_unreadable_names_are_never_skipped() {
    for text in [
        "SELECT (a).U&\"\\0066mt\" FROM actor a",
        "SELECT * FROM actor TABLESAMPLE U&\"\\0062ernoulli\"(1)",
        "INSERT INTO actor (U&\"\\0069d\") VALUES (1)",
        "SELECT U&\"\\0061\".* FROM actor a",
        "SELECT 1 OPERATOR(U&\"\\0070ublic\".+) 2",
    ] {
        let t = touched(text, pg());
        assert!(!t.is_complete(), "{text}: {t:?}");
    }
}

/// C5: MySQL privilege levels: `db.*` is that schema; `*.*` and `*` are incomplete, never a
/// complete empty list.
#[test]
fn c5_mysql_privilege_levels() {
    for text in [
        "GRANT ALL ON *.* TO bob",
        "REVOKE ALL ON *.* FROM bob",
        "GRANT ALL ON * TO bob",
    ] {
        let t = touched(text, mysql());
        assert!(!t.is_complete(), "{text}: {t:?}");
    }
    let t = touched("GRANT ALL ON app.* TO bob", mysql());
    assert!(names(t.ddl()).contains(&"app".to_string()), "{t:?}");
}

fn whys(t: &TouchedObjects) -> Vec<IncompleteWhy> {
    t.incomplete.iter().map(|i| i.why).collect()
}

fn touched_cat(text: &str, d: DialectCtx) -> TouchedObjects {
    let cat = if d.id == sql_dialect::DialectId::Postgres {
        pg_catalog()
    } else {
        mysql_catalog()
    };
    big(move || {
        let view: &dyn CatalogView = &*cat;
        touched_objects(&stmt(text, &d), &d, &session_of(view), Some(view))
    })
}

/// I1: `FOR UPDATE|SHARE` without `OF` locks every table of its level, derived tables and
/// `LATERAL` subqueries included, and every operand of a set operation; with `OF x`, only `x`.
#[test]
fn i1_locking_clauses_cover_their_level() {
    let t = touched("SELECT * FROM (SELECT * FROM actor) s FOR UPDATE", pg());
    assert_eq!(names(t.writes()), ["actor"]);
    let t = touched(
        "SELECT * FROM actor a, LATERAL (SELECT * FROM users) s FOR UPDATE",
        pg(),
    );
    assert_eq!(names(t.writes()), ["actor", "users"]);
    let t = touched(
        "SELECT * FROM actor a JOIN users u ON true FOR UPDATE OF a",
        pg(),
    );
    assert_eq!(
        (names(t.writes()), names(t.reads())),
        (vec!["actor".into()], vec!["users".into()])
    );
    let t = touched(
        "SELECT * FROM orders UNION SELECT * FROM other.t FOR UPDATE",
        mysql(),
    );
    assert_eq!(names(t.writes()), ["orders", "other.t"]);
    // A scalar subquery is not covered.
    let t = touched(
        "SELECT (SELECT 1 FROM users LIMIT 1) FROM actor FOR UPDATE",
        pg(),
    );
    assert_eq!(
        (names(t.writes()), names(t.reads())),
        (vec!["actor".into()], vec!["users".into()])
    );
}

/// I2 (R-M5-74, amended in fix round 2): after a statement that may run stored code (a write, a
/// view or unknown relation read, a call), later names are unresolved and incomplete, qualified
/// ones included.
#[test]
fn i2_stored_code_unpins_later_names() {
    for text in [
        "INSERT INTO actor VALUES (1); SELECT * FROM users, auth.users",
        "SELECT * FROM nope; SELECT * FROM users, auth.users",
        "SELECT pg_sleep(0); SELECT * FROM users, auth.users",
    ] {
        let got = facade_pg(text);
        let last = got.last().expect("entries");
        let resolved: Vec<_> = last.reads().map(|o| o.resolved.clone()).collect();
        assert!(
            matches!(resolved[0], Lookup::Unknown(_)),
            "{text}: {resolved:?}"
        );
        // fix round 2 (R-M5-74 amended): qualified names do not resolve either.
        assert!(
            matches!(resolved[1], Lookup::Unknown(_)),
            "{text}: {resolved:?}"
        );
        assert!(
            whys(last).contains(&IncompleteWhy::ContextChanged),
            "{text}"
        );
    }
    // A table read runs nothing.
    let got = facade_pg("SELECT * FROM actor; SELECT * FROM users");
    assert!(got[1].is_complete(), "{got:?}");
}

/// I3: a type that is not a listed built-in is an object (`Use`) and must resolve.
#[test]
fn i3_types_are_objects() {
    let t = touched_cat(
        "SELECT CAST(1 AS public.mytype), 'x'::varchar, 1::integer",
        pg(),
    );
    let types: Vec<_> = t
        .objects
        .iter()
        .filter(|o| o.access == TouchedAccess::Use)
        .collect();
    assert_eq!(types.len(), 1, "{t:?}");
    assert!(whys(&t).contains(&IncompleteWhy::UnresolvedType));
    let t = touched_cat("SELECT 'new'::order_status", pg());
    assert!(
        t.is_complete() || whys(&t) == [IncompleteWhy::UnresolvedType],
        "{t:?}"
    );
    let t = touched_cat("CREATE TABLE z (a mytype, b int)", pg());
    assert!(whys(&t).contains(&IncompleteWhy::UnresolvedType), "{t:?}");
    let t = touched_cat("SELECT 1::bigint, 'x'::varchar(3), now()::timestamp", pg());
    assert!(
        t.objects.iter().all(|o| o.access != TouchedAccess::Use),
        "{t:?}"
    );
    // MySQL types are the server's own.
    let t = touched("SELECT CAST(1 AS CHAR)", mysql());
    assert!(t.is_complete(), "{t:?}");
}

/// I4: sequence functions touch their sequence; a non-literal one, and `lastval()`, are
/// incomplete.
#[test]
fn i4_sequence_functions() {
    let t = touched("SELECT nextval('auth.users_seq'), currval('s2')", pg());
    let seq: Vec<(String, TouchedAccess)> = t
        .objects
        .iter()
        .filter(|o| o.kind == TouchedKind::Sequence)
        .map(|o| {
            (
                o.name
                    .parts
                    .iter()
                    .map(|p| p.text.to_string())
                    .collect::<Vec<_>>()
                    .join("."),
                o.access,
            )
        })
        .collect();
    assert_eq!(
        seq,
        [
            ("auth.users_seq".to_string(), TouchedAccess::Write),
            ("s2".to_string(), TouchedAccess::Read)
        ]
    );
    let t = touched("SELECT setval('s'::regclass, 1)", pg());
    assert!(
        t.objects
            .iter()
            .any(|o| o.kind == TouchedKind::Sequence && o.access == TouchedAccess::Write)
    );
    for text in ["SELECT nextval(x) FROM t", "SELECT lastval()"] {
        let t = touched(text, pg());
        assert!(
            whys(&t).contains(&IncompleteWhy::UnknownSequence),
            "{text}: {t:?}"
        );
    }
    let t = touched(
        "SELECT NEXTVAL(s), LASTVAL(s2)",
        sql_dialect::DialectCtx::new(sql_dialect::DialectId::MariaDb, None),
    );
    let seq: Vec<TouchedAccess> = t
        .objects
        .iter()
        .filter(|o| o.kind == TouchedKind::Sequence)
        .map(|o| o.access)
        .collect();
    assert_eq!(seq, [TouchedAccess::Write, TouchedAccess::Read], "{t:?}");
}

/// I5: account and role statements are incomplete (`Principal`).
#[test]
fn i5_principals() {
    for (text, d) in [
        ("GRANT r1 TO bob", mysql()),
        ("GRANT r1 TO bob", pg()),
        ("REVOKE r1 FROM bob", pg()),
        ("CREATE USER bob", mysql()),
        ("ALTER USER root IDENTIFIED BY 'x'", mysql()),
        ("DROP USER bob", mysql()),
        ("SET PASSWORD FOR root = 'x'", mysql()),
        ("RENAME USER a TO b", mysql()),
        ("CREATE ROLE r", mysql()),
    ] {
        let t = touched(text, d);
        assert!(!t.is_complete(), "{text}: {t:?}");
    }
    let t = touched("GRANT SELECT ON orders TO bob", mysql());
    assert!(t.is_complete(), "{t:?}");
}

/// Minors: `GRANT … ON t` is a table; `NOTIFY`/`LISTEN`/`UNLISTEN` are side effects.
#[test]
fn minors() {
    let t = touched("GRANT SELECT ON orders TO bob", mysql());
    assert_eq!(
        t.ddl().map(|o| o.kind).collect::<Vec<_>>(),
        [TouchedKind::Relation]
    );
    for text in ["NOTIFY ch, 'x'", "LISTEN ch", "UNLISTEN *"] {
        assert!(
            whys(&touched(text, pg())).contains(&IncompleteWhy::SideEffect),
            "{text}"
        );
    }
}

/// The facade's error and limit paths: a job that panics is `PoolFailed`; a statement past
/// Strict's limits is `TooComplex`, the others still read.
#[test]
fn facade_pool_failure_and_limits() {
    struct Panics(std::sync::Arc<sql_catalog::overlay::MemCatalog>);
    impl CatalogView for Panics {
        fn generation(&self) -> u64 {
            0
        }
        fn ident_ctx(&self) -> &sql_ident::key::IdentCtx {
            self.0.ident_ctx()
        }
        fn schemas(&self) -> Lookup<std::sync::Arc<[sql_catalog::types::SchemaInfo]>> {
            panic!("a catalog failure")
        }
        fn relation(
            &self,
            _: &sql_ident::key::IdentKey,
            _: &sql_ident::key::IdentKey,
        ) -> Lookup<sql_catalog::types::RelInfo> {
            panic!("a catalog failure")
        }
        fn relations(
            &self,
            _: &sql_ident::key::IdentKey,
        ) -> Lookup<std::sync::Arc<[sql_catalog::types::RelInfo]>> {
            panic!("a catalog failure")
        }
        fn columns(
            &self,
            _: &sql_catalog::types::RelRef,
        ) -> Lookup<std::sync::Arc<[sql_catalog::types::ColumnInfo]>> {
            panic!("a catalog failure")
        }
        fn functions(
            &self,
            _: &sql_ident::key::IdentKey,
            _: &sql_ident::key::IdentKey,
        ) -> Lookup<std::sync::Arc<[sql_catalog::types::FnSig]>> {
            panic!("a catalog failure")
        }
        fn functions_in(
            &self,
            _: &sql_ident::key::IdentKey,
        ) -> Lookup<std::sync::Arc<[sql_catalog::types::FnSig]>> {
            panic!("a catalog failure")
        }
        fn types(
            &self,
            _: &sql_ident::key::IdentKey,
        ) -> Lookup<std::sync::Arc<[sql_catalog::types::TypeInfo]>> {
            panic!("a catalog failure")
        }
        fn foreign_keys(
            &self,
            _: &sql_catalog::types::RelRef,
        ) -> Lookup<std::sync::Arc<[sql_catalog::types::FkEdge]>> {
            panic!("a catalog failure")
        }
        fn virtual_fks(
            &self,
            _: &sql_catalog::types::RelRef,
        ) -> std::sync::Arc<[sql_catalog::types::FkEdge]> {
            panic!("a catalog failure")
        }
        fn databases(&self) -> Lookup<std::sync::Arc<[sql_catalog::types::Name]>> {
            panic!("a catalog failure")
        }
        fn settings(&self) -> Lookup<std::sync::Arc<[sql_catalog::types::SettingInfo]>> {
            panic!("a catalog failure")
        }
        fn row_estimate(&self, _: &sql_catalog::types::RelRef) -> Option<u64> {
            None
        }
        fn search_path(&self) -> Lookup<std::sync::Arc<[sql_catalog::SearchPathEntry]>> {
            panic!("a catalog failure")
        }
    }
    let pool = ParsePool::new(1);
    let cat = Panics(pg_catalog());
    assert_eq!(
        touched_objects_for_text(
            "SELECT * FROM actor",
            &pg(),
            &PinnedSession::unknown(),
            Some(&cat),
            &pool
        ),
        Err(TouchedError::PoolFailed)
    );
    let deep = format!("SELECT {}1{}", "(".repeat(400), ")".repeat(400));
    let text = format!("SELECT * FROM a; {deep}; SELECT * FROM b");
    let got = touched_objects_for_text(&text, &pg(), &PinnedSession::unknown(), None, &pool)
        .expect("an answer");
    assert_eq!(got.len(), 3);
    assert_eq!(got[1].incomplete[0].why, IncompleteWhy::TooComplex);
    assert!(got[0].is_complete());
}
