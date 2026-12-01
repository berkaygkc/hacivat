//! The objects a statement touches (Task 22; M8 A4 through the facade).
//!
//! **Stub (Task 1a):** an incomplete, empty list (`complete: false`): a caller that needs the
//! list denies.

use sql_catalog::CatalogView;
use sql_catalog::lookup::Lookup;
use sql_catalog::types::RelRef;
use sql_dialect::DialectCtx;
use sql_syntax::ast::Stmt;

use crate::context::PinnedSession;

/// How an object is touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TouchedAccess {
    Read,
    Write,
    Ddl,
    Call,
}

/// One touched object, resolved through the catalog when it can be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchedObject {
    pub access: TouchedAccess,
    pub relation: Lookup<RelRef>,
}

/// The objects one statement touches. `complete` is false when the list may miss some (an
/// unknown statement, dynamic SQL): callers then treat it as unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TouchedObjects {
    pub objects: Vec<TouchedObject>,
    pub complete: bool,
}

/// The objects `stmt` touches.
pub fn touched_objects(
    stmt: &Stmt,
    d: &DialectCtx,
    pinned: &PinnedSession,
    cat: Option<&dyn CatalogView>,
) -> TouchedObjects {
    let _ = (stmt, d, pinned, cat);
    TouchedObjects {
        objects: Vec::new(),
        complete: false,
    }
}
