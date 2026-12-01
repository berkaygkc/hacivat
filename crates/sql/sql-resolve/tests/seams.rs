//! M5 Task 1a: the resolver seams fail closed (F31) until Tasks 21 and 22: `Unknown`, never
//! `Missing` (only `Missing` may produce a diagnostic).

use std::sync::Arc;

use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::types::RelInfo;
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::Ident;
use sql_ident::key::IdentKey;
use sql_parser::pool::ParsePool;
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{
    LevelId, NameKind, PinnedSession, QueryShape, RelationLookup, ResolveMode, ScopeTree,
    SelfContained, StmtContext, StmtEffects, TouchedError, build_scopes, fold_effects,
    is_self_contained, query_shape, resolve_name, stmt_effects, touched_objects,
    touched_objects_for_text,
};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{SyntaxNode, SyntaxNodePtr};

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

fn stmt(text: &str) -> Stmt {
    let p = parse_statement(text, &pg(), ParseMode::Tolerant, Limits::EDITOR);
    // ## m5-t04a: the parse's root is the file; its one statement is the first child.
    let first = SyntaxNode::new_root(p.green).first_child();
    first.and_then(Stmt::cast).expect("a statement node")
}

/// A lookup that finds everything: the stubs must not consult it into a `Found`/`Missing`.
struct Everything;
impl RelationLookup for Everything {
    fn relation(&self, _: Option<&IdentKey>, _: &IdentKey) -> Lookup<RelInfo> {
        Lookup::Unknown(UnknownReason::Loading)
    }
}

#[test]
fn stub_query_shape_is_unknown() {
    let s = stmt("SELECT a, b FROM t");
    let scopes = build_scopes(&s, &pg(), &Everything);
    assert_eq!(scopes.level_count(), 0);
    assert_eq!(query_shape(&s, &scopes, None), QueryShape::Unknown);
}

#[test]
fn stub_resolution_is_unknown_never_missing() {
    let s = stmt("SELECT a FROM t");
    let scopes = ScopeTree::default();
    let at = SyntaxNodePtr::new(s.syntax());
    let ctx = StmtContext::from_session(PinnedSession {
        search_path: Lookup::Found(Arc::from(Vec::new())),
        database: None,
    });
    for kind in [NameKind::Relation, NameKind::Column, NameKind::Function] {
        let r = resolve_name(
            &[Ident {
                text: Arc::from("t"),
                quoted: false,
            }],
            kind,
            at,
            &scopes,
            &ctx,
        );
        assert_eq!(r, Lookup::Unknown(UnknownReason::NotLoaded), "{kind:?}");
    }
    assert_eq!(
        is_self_contained(LevelId(0), &scopes),
        SelfContained::Unknown
    );
}

#[test]
fn stub_effects_are_unknown_and_fold_to_an_unknown_context() {
    let s = stmt("SET search_path = app");
    let e = stmt_effects(&s, &pg());
    assert!(e.unknown);
    let start = StmtContext::from_session(PinnedSession::unknown());
    for mode in [ResolveMode::Playground, ResolveMode::Script] {
        let known = StmtEffects {
            delta: sql_catalog::DdlDelta::default(),
            unknown: false,
        };
        let before = [Arc::new(e.clone()), Arc::new(known)];
        let folded = fold_effects(&start, &before, mode);
        assert!(folded.effects_unknown, "{mode:?}");
    }
}

#[test]
fn stub_touched_facade_is_not_implemented() {
    let pool = ParsePool::new(1);
    let r = touched_objects_for_text(
        "DELETE FROM t; SELECT 1",
        &pg(),
        &PinnedSession::unknown(),
        None,
        &pool,
    );
    assert_eq!(r, Err(TouchedError::NotImplemented));
    let t = touched_objects(
        &stmt("DELETE FROM t"),
        &pg(),
        &PinnedSession::unknown(),
        None,
    );
    assert!(!t.complete && t.objects.is_empty());
}

#[test]
fn stub_subquery_oracle_names_nothing() {
    use sql_dialect::ClientFlavor;
    use sql_resolve::subquery::TreeSubqueryOracle;
    use sql_split::exec_range::SubqueryOracle;
    use sql_split::{Item, SqlDocument};

    let text = "SELECT * FROM (SELECT 1) s";
    let doc = SqlDocument::new(text.to_string(), pg(), ClientFlavor::None);
    let snap = doc.snapshot();
    let stmt = snap
        .editor_split()
        .items
        .iter()
        .find_map(|i| match i {
            Item::Statement(s) => Some(*s),
            _ => None,
        })
        .expect("one statement");
    for caret in [0u32, 15, 22] {
        assert_eq!(
            TreeSubqueryOracle.innermost_runnable_subquery(&snap, &stmt, caret.into()),
            None
        );
    }
}
