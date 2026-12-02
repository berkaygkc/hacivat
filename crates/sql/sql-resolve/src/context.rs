//! The statement context resolution reads (Task 22): the search path, current database and
//! catalog deltas in force before a statement, and the resolve modes of D-055.

use std::sync::Arc;

use sql_catalog::lookup::{Lookup, UnknownReason};
use sql_catalog::types::Name;
use sql_catalog::{DdlDelta, SearchPathEntry};

/// D-055: how a file's own statements change what later ones see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolveMode {
    /// Consoles: each statement against the session's state only.
    Playground,
    /// Script files: earlier statements' DDL and `SET`/`USE` apply to later ones (L14).
    Script,
}

/// What the session was pinned to when the text is read (the console's or the MCP session's
/// state; M8 hands its own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedSession {
    /// The session's search order (`CatalogView::search_path` or the session's report).
    pub search_path: Lookup<Arc<[SearchPathEntry]>>,
    /// The current database (MySQL/MariaDB `DATABASE()`, PG `current_database()`).
    pub database: Option<Name>,
}

impl PinnedSession {
    /// A session about which nothing is known (every unqualified name is `Unknown`).
    pub fn unknown() -> Self {
        PinnedSession {
            search_path: Lookup::Unknown(UnknownReason::NotLoaded),
            database: None,
        }
    }
}

/// The context in force before one statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtContext {
    pub session: PinnedSession,
    /// The file's catalog changes before this statement (Script mode only).
    pub deltas: Vec<Arc<DdlDelta>>,
    /// A statement before this one had effects nobody could read: lookups answer `Unknown`.
    pub effects_unknown: bool,
    // ## m5-t22: placement of the file's deltas (`effects::overlay_view`).
    /// For each of `deltas`, the search path in force when it was made (`None`: the base
    /// view's), so an unqualified create lands where the server put it.
    pub delta_paths: Vec<Option<Lookup<Arc<[SearchPathEntry]>>>>,
    /// The file changed the search path (`SET search_path`, `USE`, `ATTACH`, an unknown
    /// effect): `session.search_path` is the file's answer, `Unknown` included, never to be
    /// replaced by the catalog view's.
    pub path_from_file: bool,
}

impl StmtContext {
    /// The context of a statement that sees only `session`.
    pub fn from_session(session: PinnedSession) -> Self {
        StmtContext {
            session,
            deltas: Vec::new(),
            effects_unknown: false,
            delta_paths: Vec::new(),
            path_from_file: false,
        }
    }

    /// A context about which nothing is known (fail closed).
    pub fn unknown() -> Self {
        StmtContext {
            session: PinnedSession::unknown(),
            deltas: Vec::new(),
            effects_unknown: true,
            delta_paths: Vec::new(),
            path_from_file: true,
        }
    }
}
