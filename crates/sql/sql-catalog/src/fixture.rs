//! The seed schema of `datagrip/13` §3.1 as a [`MemCatalog`] (Task 5): customers, orders,
//! order_items, products, warehouses, visits, audit_log, the composite and self FKs, an
//! identity, an enum, and the Turkish/quoting names (`şehir`, `"MixedCase"`, `"select"`,
//! `in_stock`, `"Order Details"`, `şube_kayıtları`). Written by Hacivat from the corpus text;
//! the JSON is `crates/sql/sql-testkit/corpus/catalog/seed.json`.
//!
//! **Stub (Task 1a):** [`MemCatalog::from_json`] refuses every input with `NotImplemented`.

use crate::overlay::MemCatalog;

/// Why a fixture could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FixtureError {
    /// Task 5 has not written the loader.
    NotImplemented,
    /// The JSON does not match the fixture schema (the parser's message, verbatim).
    Invalid(String),
}

impl MemCatalog {
    /// The catalog `json` describes.
    pub fn from_json(json: &str) -> Result<MemCatalog, FixtureError> {
        let _ = json;
        Err(FixtureError::NotImplemented)
    }
}
