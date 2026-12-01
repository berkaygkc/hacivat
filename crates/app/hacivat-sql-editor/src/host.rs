// ## m5-t01b-seams
//! The analysis host (UI-EDIT-15; R-M5-5, R-M5-25; Task 36): the salsa writer thread on a
//! 16 MiB stack, the owner of the parse pool, and the `LanguageService` methods M5 adds
//! (completion, hover, diagnostics, format, fixes, status). Until Task 36 the service answers
//! them with the trait's fail-closed defaults.
