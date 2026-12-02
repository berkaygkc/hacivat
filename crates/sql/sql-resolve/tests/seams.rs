//! M5 Task 1a: the resolver seams fail closed (F31): `Unknown`, never `Missing` (only `Missing`
//! may produce a diagnostic). Task 21 replaced the resolution stubs (an empty tree and an
//! unloaded catalog stay `Unknown`); the effects and touched-objects stubs wait for Task 22.
//! Task 28 replaced the subquery oracle stub.

use std::sync::Arc;

use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::types::{ColumnInfo, RelRef};
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::Ident;
use sql_ident::key::IdentCtx;
use sql_parser::pool::ParsePool;
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{
    FnHit, LevelId, NameKind, NoCatalog, PinnedSession, QueryShape, RelHit, RelationLookup,
    ResolveMode, ScopeTree, SelfContained, StmtContext, StmtEffects, TouchedError, build_scopes,
    fold_effects, is_self_contained, query_shape, resolve_name, stmt_effects, touched_objects,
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

/// A lookup that is still loading everything: resolution must not turn it into `Found` or
/// `Missing`.
struct Loading(IdentCtx);
impl RelationLookup for Loading {
    fn ident_ctx(&self) -> &IdentCtx {
        &self.0
    }
    fn relation(&self, _: &[Ident]) -> Lookup<RelHit> {
        Lookup::Unknown(UnknownReason::Loading)
    }
    fn columns(&self, _: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        Lookup::Unknown(UnknownReason::Loading)
    }
    fn functions(&self, _: &[Ident]) -> Lookup<FnHit> {
        Lookup::Unknown(UnknownReason::Loading)
    }
}

// ## m5-t21: Task 21 replaced the resolver stubs; what stays fail-closed is an empty tree and a
// catalog that knows nothing.
#[test]
fn empty_scopes_and_unloaded_catalogs_answer_unknown_never_missing() {
    let s = stmt("SELECT a FROM t");
    let at = SyntaxNodePtr::new(s.syntax());
    let ctx = StmtContext::from_session(PinnedSession {
        search_path: Lookup::Found(Arc::from(Vec::new())),
        database: None,
    });
    let path = [Ident {
        text: Arc::from("t"),
        quoted: false,
    }];
    let empty = ScopeTree::default();
    assert_eq!(empty.level_count(), 0);
    assert_eq!(query_shape(&s, &empty, None), QueryShape::Unknown);
    assert_eq!(
        is_self_contained(LevelId(0), &empty),
        SelfContained::Unknown
    );
    let loading = build_scopes(&s, &pg(), &Loading(IdentCtx::new(DialectId::Postgres)));
    let nothing = build_scopes(&s, &pg(), &NoCatalog::new(DialectId::Postgres));
    for scopes in [&empty, &loading, &nothing] {
        for kind in [NameKind::Relation, NameKind::Column, NameKind::Function] {
            let r = resolve_name(&path, kind, at, scopes, &ctx);
            assert!(matches!(r, Lookup::Unknown(_)), "{kind:?}: {r:?}");
        }
    }
    // The tree reads the statement; only the catalog is unknown.
    let QueryShape::Select { range_vars, .. } = query_shape(&s, &nothing, None) else {
        panic!("one SELECT has a shape");
    };
    assert_eq!(range_vars.len(), 1);
    assert!(matches!(range_vars[0].relation, Lookup::Unknown(_)));
}

// ## m5-t22: the effects and touched-object stubs are replaced by Task 22's readings; what
// stays pinned here is their fail-closed side: an unread statement folds to an unknown context
// (Script), and an unparsed statement is an incomplete list, never an empty complete one.
#[test]
fn unread_effects_fold_unknown_and_unparsed_statements_are_incomplete() {
    let s = stmt("SELEC 1 FROM t");
    let e = stmt_effects(&s, &pg());
    assert!(e.unknown);
    let start = StmtContext::from_session(PinnedSession::unknown());
    let folded = fold_effects(&start, &[Arc::new(e)], ResolveMode::Script);
    assert!(folded.effects_unknown && folded.path_from_file);
    let unknown = StmtEffects::unknown();
    assert!(unknown.unknown && !unknown.leaves_context_unchanged());
    let t = touched_objects(&s, &pg(), &PinnedSession::unknown(), None);
    assert!(!t.is_complete());
    let pool = ParsePool::new(1);
    let r = touched_objects_for_text(
        "SELEC 1 FROM t",
        &pg(),
        &PinnedSession::unknown(),
        None,
        &pool,
    )
    .expect("an answer");
    assert!(r.len() == 1 && !r[0].is_complete() && r[0].objects.is_empty());
    let _: Option<TouchedError> = None;
}

// ## m5-t28: the stub (names nothing) is replaced by the oracle; `tests/subquery.rs` holds the
// rules. Outside the parentheses it names nothing; inside, the derived table without them.
#[test]
fn subquery_oracle_names_the_derived_table() {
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
    for (caret, want) in [
        (0u32, None),
        (14, None),
        (15, Some(15..23)),
        (23, Some(15..23)),
        (24, None),
    ] {
        assert_eq!(
            TreeSubqueryOracle
                .innermost_runnable_subquery(&snap, &stmt, caret.into())
                .map(|r| usize::from(r.start())..usize::from(r.end())),
            want,
            "{caret}"
        );
    }
}
