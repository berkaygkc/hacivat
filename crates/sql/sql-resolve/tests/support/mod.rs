//! M5 Task 21: shared helpers of the scope, resolution, dialect and shape tests. Every tree is
//! built and walked on a big-stack thread (R-M5-25).

#![allow(dead_code)]

use std::sync::Arc;

use sql_catalog::lookup::Lookup;
use sql_catalog::types::{Name, RelRef};
use sql_catalog::{CatalogView, MemCatalog, OverlayView};
use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_ident::Ident;
use sql_ident::key::{IdentCtx, IdentKey, NameClass, match_key};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_resolve::{
    CatalogLookup, LevelId, NameKind, PinnedSession, RelationLookup, Resolution, Resolved,
    ScopeTree, StmtContext, build_scopes, resolve_name,
};
use sql_syntax::ast::{AstNode, Stmt};
use sql_syntax::{NodeOrToken, SyntaxNode, SyntaxNodePtr, TextRange, TextSize};

/// Runs `f` on a big-stack thread and hands back its answer (panics pass through).
pub fn big<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    sql_text::stack::spawn_big_stack("t21".into(), f)
        .expect("a thread")
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}

/// The seed catalog of Task 5 (`sql-testkit/corpus/catalog/seed.json`, PostgreSQL 16).
pub fn seed() -> MemCatalog {
    let path = sql_testkit::lex::corpus_path("catalog/seed.json");
    let json = std::fs::read_to_string(&path).expect("the seed catalog");
    MemCatalog::from_json(&json).expect("a valid seed")
}

/// A catalog from inline JSON (`sql_catalog::fixture`'s format).
pub fn catalog(json: &str) -> MemCatalog {
    MemCatalog::from_json(json).expect("a valid catalog")
}

pub fn pg_at(major: u16) -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(major, 0, 0)))
}

pub fn pg() -> DialectCtx {
    pg_at(16)
}

pub fn mysql() -> DialectCtx {
    DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(8, 4, 0)))
}

pub fn sqlite() -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, None)
}

/// A context that knows nothing about the session (the view's search order is used).
pub fn plain_ctx() -> StmtContext {
    StmtContext::from_session(PinnedSession::unknown())
}

/// A key of `text` (unquoted) for `class` in `dialect`.
pub fn key(dialect: DialectId, text: &str, class: NameClass) -> IdentKey {
    match_key(dialect, &IdentCtx::new(dialect), text, false, class).expect("a pinned key")
}

pub fn rel(schema: &str, name: &str) -> RelRef {
    RelRef {
        schema: Name::from(schema),
        name: Name::from(name),
    }
}

pub fn column(schema: &str, table: &str, col: &str) -> Resolved {
    Resolved::Column {
        rel: rel(schema, table),
        column: Name::from(col),
    }
}

/// One statement, its scopes and the context they were built in.
pub struct Fx {
    pub text: String,
    pub d: DialectCtx,
    pub root: SyntaxNode,
    pub scopes: ScopeTree,
    pub ctx: StmtContext,
}

impl Fx {
    /// `text` parsed in `d` (Tolerant) with scopes over `view` in a plain context.
    pub fn new(d: DialectCtx, text: &str, view: &dyn CatalogView) -> Fx {
        Fx::with_ctx(d, text, view, plain_ctx())
    }

    /// As [`Fx::new`] in the context `ctx`.
    pub fn with_ctx(d: DialectCtx, text: &str, view: &dyn CatalogView, ctx: StmtContext) -> Fx {
        let look = CatalogLookup::new(view, &ctx);
        Fx::with_lookup(d, text, &look, ctx)
    }

    /// As [`Fx::new`] over an overlay (file-created objects report `FileDdl`).
    pub fn overlay(d: DialectCtx, text: &str, view: &OverlayView) -> Fx {
        let ctx = plain_ctx();
        let look = CatalogLookup::overlay(view, &ctx);
        Fx::with_lookup(d, text, &look, ctx)
    }

    /// As [`Fx::new`] through any lookup.
    pub fn with_lookup(
        d: DialectCtx,
        text: &str,
        look: &dyn RelationLookup,
        ctx: StmtContext,
    ) -> Fx {
        Fx::try_with_lookup(d, text, look, ctx).expect("a statement node")
    }

    /// As [`Fx::with_lookup`]; `None` when the text holds no statement.
    pub fn try_with_lookup(
        d: DialectCtx,
        text: &str,
        look: &dyn RelationLookup,
        ctx: StmtContext,
    ) -> Option<Fx> {
        let p = parse_statement(text, &d, ParseMode::Tolerant, Limits::EDITOR);
        let root = SyntaxNode::new_root(p.green);
        let stmt = root.first_child().and_then(Stmt::cast)?;
        let scopes = build_scopes(&stmt, &d, look);
        Some(Fx {
            text: text.to_string(),
            d,
            root,
            scopes,
            ctx,
        })
    }

    pub fn stmt(&self) -> Stmt {
        self.root
            .first_child()
            .and_then(Stmt::cast)
            .expect("a statement node")
    }

    /// The range of the `n`-th (0-based) occurrence of `needle`.
    pub fn range_nth(&self, needle: &str, n: usize) -> TextRange {
        let start = self
            .text
            .match_indices(needle)
            .nth(n)
            .unwrap_or_else(|| panic!("{needle:?} #{n} in {:?}", self.text))
            .0;
        TextRange::at(
            TextSize::from(start as u32),
            TextSize::from(needle.len() as u32),
        )
    }

    /// The node of the name that starts the `n`-th occurrence of `needle` (`"c.id)"`: the
    /// node of `c.id`; the rest of the needle only picks the occurrence).
    pub fn at_nth(&self, needle: &str, n: usize) -> SyntaxNodePtr {
        let range = self.range_nth(needle, n);
        let name_len = needle
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '"' | '`' | '$')))
            .map_or(needle.len(), |(i, _)| i);
        let range = if name_len == 0 {
            range
        } else {
            TextRange::at(range.start(), TextSize::from(name_len as u32))
        };
        let node = match self.root.covering_element(range) {
            NodeOrToken::Node(n) => n,
            NodeOrToken::Token(t) => t.parent().expect("a token's node"),
        };
        SyntaxNodePtr::new(&node)
    }

    pub fn at(&self, needle: &str) -> SyntaxNodePtr {
        self.at_nth(needle, 0)
    }

    pub fn path(&self, path: &str) -> Vec<Ident> {
        sql_ident::parse_qualified(self.d.id, path)
            .unwrap_or_else(|| panic!("{path:?} is a name"))
            .parts
            .to_vec()
    }

    pub fn resolve(&self, path: &str, kind: NameKind, at: &str) -> Lookup<Resolution> {
        resolve_name(&self.path(path), kind, self.at(at), &self.scopes, &self.ctx)
    }

    pub fn col(&self, path: &str, at: &str) -> Lookup<Resolution> {
        self.resolve(path, NameKind::Column, at)
    }

    pub fn col_nth(&self, path: &str, at: &str, n: usize) -> Lookup<Resolution> {
        resolve_name(
            &self.path(path),
            NameKind::Column,
            self.at_nth(at, n),
            &self.scopes,
            &self.ctx,
        )
    }

    pub fn rel(&self, path: &str, at: &str) -> Lookup<Resolution> {
        self.resolve(path, NameKind::Relation, at)
    }

    pub fn func(&self, path: &str, at: &str) -> Lookup<Resolution> {
        self.resolve(path, NameKind::Function, at)
    }

    /// The innermost level holding the first occurrence of `needle`.
    pub fn level_of(&self, needle: &str) -> LevelId {
        self.scopes
            .level_at(self.range_nth(needle, 0))
            .unwrap_or_else(|| panic!("a level holds {needle:?}"))
    }
}

/// The resolution of a `Found` answer.
#[track_caller]
pub fn found(r: Lookup<Resolution>) -> Resolution {
    match r {
        Lookup::Found(r) => r,
        other => panic!("expected Found, got {other:?}"),
    }
}

/// The target of a `Found` answer that is not ambiguous.
#[track_caller]
pub fn target(r: Lookup<Resolution>) -> Resolved {
    let r = found(r);
    assert!(
        r.ambiguous.is_empty(),
        "unexpected ambiguity {:?}",
        r.ambiguous
    );
    r.target
}

pub fn arc<T: CatalogView + 'static>(c: T) -> Arc<dyn CatalogView> {
    Arc::new(c)
}
