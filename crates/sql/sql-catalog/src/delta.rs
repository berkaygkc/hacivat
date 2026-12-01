//! `DdlDelta`: what a script's DDL does to the catalog, statement by statement (SQL-SEM-02
//! apply; X-5). Unrelated to M4's `CatalogDelta` (`hacivat-meta/src/delta.rs`), which describes
//! a refreshed snapshot. Task 5 writes `apply`; Task 22 produces deltas from statement effects.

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
    pub columns: Vec<ColumnInfo>,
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
