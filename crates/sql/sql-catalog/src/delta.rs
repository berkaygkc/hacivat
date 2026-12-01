//! `DdlDelta`: what a script's DDL does to the catalog, statement by statement (SQL-SEM-02
//! apply; X-5). Unrelated to M4's `CatalogDelta` (`hacivat-meta/src/delta.rs`), which describes
//! a refreshed snapshot. [`crate::OverlayView::apply`] applies one (Task 5); Task 22 produces
//! them from statement effects.
//!
//! **What a producer writes** (Task 22 reads this):
//! - Keys are `match_key` keys of the name as written (`ObjRef`); a name whose key is
//!   `Err(ServerDependent)` is not a delta op but an [`CatOp::UnknownScope`] of its schema.
//! - `ObjRef::schema` is `None` for an unqualified name; the overlay places it by the search
//!   path in force ([`crate::OverlayView`] module docs), or makes the name unknown everywhere
//!   when it cannot.
//! - Column names in [`ColumnInfo`] are the server's stored names (PostgreSQL: folded); the
//!   overlay assigns ordinals.
//! - The overlay assumes every statement succeeded; a producer that cannot know the effect of
//!   one (an unmodelled statement, a rolled-back transaction) writes `UnknownScope`.

use sql_ident::Ident;
use sql_ident::key::IdentKey;

use crate::types::{ColumnInfo, Name};

/// The kind of a catalog object a delta names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ObjKind {
    Schema,
    Table,
    View,
    MaterializedView,
    Index,
    Sequence,
    Function,
    Procedure,
    Trigger,
    Type,
    Other,
}

/// An object by kind, schema (when written or implied) and name, keyed for lookups.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjRef {
    pub kind: ObjKind,
    pub schema: Option<IdentKey>,
    pub name: IdentKey,
}

/// What a `CREATE` defines: the object, its columns (relations), and whether it is temporary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjDef {
    pub obj: ObjRef,
    /// The name exactly as written (completion inserts it).
    pub spelling: Name,
    /// The columns of a relation, in order; `None` when they are not known (`CREATE TABLE … AS`
    /// over a relation whose columns are unknown, `LIKE`, a sequence) — never "no columns",
    /// which is `Some(vec![])` (Task 5: the field is an `Option`).
    pub columns: Option<Vec<ColumnInfo>>,
    pub temporary: bool,
}

/// One catalog change.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CatOp {
    Create(ObjDef),
    Drop {
        obj: ObjRef,
        if_exists: bool,
    },
    Rename {
        obj: ObjRef,
        new_name: Ident,
    },
    AlterAddColumn {
        rel: ObjRef,
        col: ColumnInfo,
    },
    AlterDropColumn {
        rel: ObjRef,
        col: Ident,
    },
    AlterColumnType {
        rel: ObjRef,
        col: Ident,
        /// The new type as written.
        type_text: Name,
    },
    /// `CREATE OR REPLACE`.
    Replace(ObjDef),
    Comment {
        obj: ObjRef,
        text: Option<Name>,
    },
    /// A statement whose catalog effect is not known (SEM-02 `UnknownScope`): lookups in
    /// `schema` (every schema when `None`) answer `Unknown` instead of `Missing` from here on.
    UnknownScope {
        schema: Option<IdentKey>,
    },
}

/// The ordered catalog changes of one statement (or a whole file prefix).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DdlDelta(pub Vec<CatOp>);

impl DdlDelta {
    /// The ops, in order.
    pub fn ops(&self) -> &[CatOp] {
        &self.0
    }

    /// Whether the delta changes nothing.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl ColumnInfo {
    /// A nullable column `name` of type `type_name` with nothing else known (a delta's column as
    /// a producer writes it; the overlay assigns the ordinal).
    pub fn named(name: &str, type_name: &str) -> ColumnInfo {
        ColumnInfo {
            name: Name::from(name),
            ordinal: 0,
            type_name: Name::from(type_name),
            nullable: true,
            default_raw: None,
            identity: None,
            generated: None,
            collation: None,
            comment: None,
            in_pk: false,
            in_fk: false,
        }
    }
}
