// ## m5-t01b-seams (R-M5-35)
//! Where a document's text comes from. The editor's `DocContext` stays generic (no origin); the
//! app hands `SqlLanguageService` this app-side origin when it opens a document (Task 36 wires
//! it): a console, or a file of a registered script library. Task 40 reads a library's
//! `.hacivat/sql.toml` for lint settings through it, read only and as untrusted data; Hacivat
//! never writes that file.

use hacivat_scripts::{LibraryId, RelPath};

/// Where a document's text comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DocOrigin {
    /// A console's own text (resolve mode Playground by default, D-055).
    Console,
    /// A script file: its library and its path inside it (resolve mode Script by default).
    LibraryFile { library: LibraryId, rel: RelPath },
}
