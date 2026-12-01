//! The relation lookup scopes are built with (Task 21): the catalog view through the overlays,
//! keyed by `IdentKey`.

use sql_catalog::lookup::Lookup;
use sql_catalog::types::RelInfo;
use sql_ident::key::IdentKey;

/// Finds a relation by schema (or the search path when `None`) and name.
pub trait RelationLookup {
    fn relation(&self, schema: Option<&IdentKey>, name: &IdentKey) -> Lookup<RelInfo>;
}
