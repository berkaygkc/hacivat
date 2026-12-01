// ## m5-t01b-seams
//! The catalog bridge (Task 36): `Catalog::subscribe()` to catalog-snapshot writes into the
//! analysis host (`Published`, `NamespaceReplaced`; a lagged receiver re-reads `current()`).
//! Empty until Task 36: the analysis sees no catalog, so every name is `Unknown`, never
//! guessed.
