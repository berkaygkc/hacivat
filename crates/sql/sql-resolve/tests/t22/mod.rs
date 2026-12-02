//! Shared helpers of Task 22's tests (`effects`, `context`, `touched`, `facade`): fixtures,
//! statement reading on a big stack, and the context before a statement of a script.

#![allow(dead_code)]

use std::sync::Arc;

use sql_catalog::CatalogView;
use sql_catalog::lookup::Lookup;
use sql_catalog::overlay::MemCatalog;
use sql_catalog::types::RelRef;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{
    PinnedSession, ResolveMode, StmtContext, StmtEffects, TouchedObjects, fold_effects,
    overlay_view, stmt_effects_in, touched_objects,
};
use sql_split::splitter::{SplitStart, split_from};
use sql_split::{Item, SplitMode};
use sql_syntax::SyntaxNode;
use sql_syntax::ast::{AstNode, Stmt};

pub fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

pub fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, None)
}

pub fn mariadb() -> DialectCtx {
    DialectCtx::new(DialectId::MariaDb, None)
}

pub fn sqlite() -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, None)
}

/// Runs `f` on a big-stack thread (every parse and tree walk does, R-M5-25).
pub fn big<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    std::thread::scope(|s| {
        sql_text::stack::scoped_big_stack(s, "t22-test".into(), f)
            .expect("a big-stack thread")
            .join()
            .expect("the test body")
    })
}

/// The statements of `text` (Execution split), each parsed alone in Tolerant mode.
pub fn stmts(text: &str, d: &DialectCtx) -> Vec<Stmt> {
    let split = split_from(
        text,
        d,
        ClientFlavor::None,
        SplitMode::Execution,
        &SplitStart::default(),
    );
    split
        .items
        .iter()
        .filter_map(Item::statement)
        .map(|s| {
            let t = &text[usize::from(s.strict.start())..usize::from(s.strict.end())];
            let p = parse_statement(t, d, ParseMode::Tolerant, Limits::EDITOR);
            SyntaxNode::new_root(p.green)
                .first_child()
                .and_then(Stmt::cast)
                .expect("a statement node")
        })
        .collect()
}

/// The one statement of `text`.
pub fn stmt(text: &str, d: &DialectCtx) -> Stmt {
    let mut s = stmts(text, d);
    assert_eq!(s.len(), 1, "one statement: {text}");
    s.remove(0)
}

pub fn catalog(json: &str) -> Arc<MemCatalog> {
    Arc::new(MemCatalog::from_json(json).expect("a fixture catalog"))
}

/// A PostgreSQL catalog: `public.actor(id)`, a loaded `information_schema` without `actor`, an
/// unloaded `pg_catalog`, the search path `pg_catalog, public`, database `app`.
pub fn pg_catalog() -> Arc<MemCatalog> {
    catalog(
        r#"{ "dialect": "postgres", "encoding": "UTF8", "databases": ["app"],
             "search_path": [ { "schema": "pg_catalog", "must_exist": true }, "public" ],
             "schemas": [
               { "name": "pg_catalog", "system": true, "loaded": false },
               { "name": "information_schema", "system": true,
                 "relations": [ { "name": "tables", "kind": "view",
                                  "columns": [ { "name": "table_name", "type": "name" } ] } ] },
               { "name": "public",
                 "relations": [ { "name": "actor",
                                  "columns": [ { "name": "id", "type": "int" },
                                               { "name": "secret", "type": "text" } ] },
                                { "name": "users",
                                  "columns": [ { "name": "id", "type": "int" } ] } ],
                 "functions": [ { "name": "fmt", "args": [ { "type": "actor" } ],
                                  "returns": "text" } ] },
               { "name": "auth",
                 "relations": [ { "name": "users",
                                  "columns": [ { "name": "pw", "type": "text" } ] } ] }
             ] }"#,
    )
}

/// A MySQL catalog: database `app` (current) with `orders(id)`, database `other` with `t(x)`.
pub fn mysql_catalog() -> Arc<MemCatalog> {
    catalog(
        r#"{ "dialect": "mysql", "lower_case_table_names": 0,
             "search_path": [ "app" ],
             "schemas": [
               { "name": "app",
                 "relations": [ { "name": "orders",
                                  "columns": [ { "name": "id", "type": "int" } ] } ] },
               { "name": "other",
                 "relations": [ { "name": "t", "columns": [ { "name": "x", "type": "int" } ] } ] }
             ] }"#,
    )
}

/// A SQLite catalog: `main.t(a)`, the search order `temp, main`.
pub fn sqlite_catalog() -> Arc<MemCatalog> {
    catalog(
        r#"{ "dialect": "sqlite",
             "search_path": [ "temp", "main" ],
             "schemas": [
               { "name": "temp" },
               { "name": "main",
                 "relations": [ { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ] }
             ] }"#,
    )
}

/// The session a catalog reports.
pub fn session_of(cat: &dyn CatalogView) -> PinnedSession {
    PinnedSession {
        search_path: cat.search_path(),
        database: None,
    }
}

/// What the first relation the last statement of `text` reads resolves to, in the context its
/// earlier statements leave under `mode`, through the overlay of `cat` (must run on a big
/// stack).
pub fn last_read(
    text: &str,
    d: &DialectCtx,
    cat: &Arc<MemCatalog>,
    mode: ResolveMode,
) -> (Lookup<RelRef>, StmtContext) {
    let ss = stmts(text, d);
    let (last, before) = ss.split_last().expect("statements");
    let effects: Vec<Arc<StmtEffects>> = before
        .iter()
        .map(|s| Arc::new(stmt_effects_in(s, d, cat.ident_ctx())))
        .collect();
    let start = StmtContext::from_session(session_of(&**cat));
    let ctx = fold_effects(&start, &effects, mode);
    let base: Arc<dyn CatalogView> = cat.clone();
    let view = overlay_view(base, &ctx);
    let t: TouchedObjects = touched_objects(last, d, &ctx.session, Some(&view));
    let first = t
        .reads()
        .next()
        .map(|o| o.resolved.clone())
        .expect("a relation read");
    (first, ctx)
}

pub fn rel(schema: &str, name: &str) -> RelRef {
    RelRef {
        schema: Arc::from(schema),
        name: Arc::from(name),
    }
}

/// The written names (dotted) of `objs`.
pub fn names<'a>(objs: impl Iterator<Item = &'a sql_resolve::TouchedObject>) -> Vec<String> {
    objs.map(|o| {
        o.name
            .parts
            .iter()
            .map(|p| p.text.to_string())
            .collect::<Vec<_>>()
            .join(".")
    })
    .collect()
}
