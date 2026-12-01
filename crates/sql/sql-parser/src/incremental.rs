//! Per-statement incremental reparse and the shared green cache (SQL-PARSE-04 statement level,
//! R-M5-5; Task 18 fills `reparse_document`).
//!
//! One [`GreenCache`] per app serves both the worker's [`DocSyntax`] and salsa's `parse`
//! query, so a statement is parsed once. Its key (R-M5-44) is everything a parse's result
//! depends on: the dialect, the server version (grammar gates reach the patch level: MySQL
//! 8.0.19 row aliases, SQLite 3.35 `RETURNING`, PG 18 `OLD`/`NEW`), the lex modes, the parse
//! mode (a Probe marker included), the limits profile, and the XXH3-128 of the statement text
//! (the workspace's one XXH3, `twox-hash`). A cached entry is the whole [`Parse`]: its
//! `limits_hit` and `expected_at_marker` too, so a hit never answers less than a parse would.

use std::num::NonZeroUsize;
use std::sync::Mutex;

use sql_dialect::{DialectCtx, DialectId, LexModes, ServerVersion};
use sql_syntax::GreenNode;
use sql_text::TextRange;

use crate::{Limits, Parse, ParseMode, SyntaxError};

/// The green cache's capacity (Task 18: `lru` 2,048).
pub const GREEN_CACHE_ENTRIES: usize = 2048;

/// What a cached parse is keyed by. Two parses that could differ never share an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GreenKey {
    dialect: DialectId,
    version: Option<ServerVersion>,
    modes: LexModes,
    mode: ParseMode,
    limits: Limits,
    hash: u128,
}

impl GreenKey {
    /// The key of `text` parsed under `ctx` (dialect, version, lex modes) in `mode` with
    /// `limits`.
    pub fn new(ctx: &DialectCtx, mode: ParseMode, limits: Limits, text: &str) -> Self {
        GreenKey {
            dialect: ctx.id,
            version: ctx.version,
            modes: ctx.modes,
            mode,
            limits,
            hash: twox_hash::XxHash3_128::oneshot(text.as_bytes()),
        }
    }
}

/// One cached statement parse: the whole [`Parse`] (green tree, errors, limit hit, expected
/// set).
pub type CachedParse = Parse;

/// The app-wide, `Arc`-shared LRU of statement parses.
#[derive(Debug)]
pub struct GreenCache {
    inner: Mutex<lru::LruCache<GreenKey, CachedParse>>,
}

impl GreenCache {
    /// A cache of `capacity` entries (at least one).
    pub fn new(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN);
        GreenCache {
            inner: Mutex::new(lru::LruCache::new(cap)),
        }
    }

    /// The cached parse for `key`, if any (marks it most recently used).
    pub fn get(&self, key: &GreenKey) -> Option<CachedParse> {
        let mut c = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        c.get(key).cloned()
    }

    /// Stores `parse` under `key`.
    pub fn insert(&self, key: GreenKey, parse: CachedParse) {
        let mut c = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        c.put(key, parse);
    }
}

impl Default for GreenCache {
    fn default() -> Self {
        GreenCache::new(GREEN_CACHE_ENTRIES)
    }
}

/// One statement of a document's syntax: its range, and its tree once parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtSyntax {
    pub range: TextRange,
    pub green: Option<GreenNode>,
    pub errors: Vec<SyntaxError>,
}

/// A document's per-statement syntax, held by the M3 worker (Task 18). Empty until then.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocSyntax {
    pub items: Vec<StmtSyntax>,
}
