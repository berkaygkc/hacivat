//! The shared green cache (R-M5-5, R-M5-44; Task 1a's seam, moved here by Task 18).
//!
//! One [`GreenCache`] per app serves both the worker's `DocSyntax` and salsa's `parse` query, so
//! a statement is parsed once. Its key is everything a parse's result depends on: the dialect,
//! the server version (grammar gates reach the patch level: MySQL 8.0.19 row aliases, SQLite
//! 3.35 `RETURNING`, PG 18 `OLD`/`NEW`), the lex modes, the parse mode, the limits profile, and
//! the XXH3-128 of the statement text (the workspace's one XXH3, `twox-hash`). A cached entry is
//! the whole [`Parse`]: its `limits_hit` and `expected_at_marker` too, so a hit never answers less
//! than a parse would; and it keeps its text, so a hash collision is a miss, never a wrong tree.
//!
//! **Probe-mode parses skip the cache** (Task 18, T1a carry N8): their key holds the completion
//! marker, so an entry would serve no later request and only evict useful ones. [`GreenCache::get`]
//! answers `None` and [`GreenCache::insert`] stores nothing for a Probe key.
//!
//! **Stacks (R-M5-54).** Dropping, hashing or comparing a deep green tree recurses; an entry the
//! LRU evicts is dropped inside [`GreenCache::insert`], so callers insert on a big-stack thread
//! (the parse pool), as they parse there anyway.

use std::num::NonZeroUsize;
use std::sync::Mutex;

use sql_dialect::DialectCtx;

use crate::{Limits, Parse, ParseMode};

/// The green cache's capacity (Task 18: `lru` 2,048).
pub const GREEN_CACHE_ENTRIES: usize = 2048;

/// What a cached parse is keyed by. Two parses that could differ never share an entry: the key
/// holds the whole `DialectCtx` (dialect, server version, lex modes; a mode added to `LexModes`
/// later, e.g. MySQL `IGNORE_SPACE` for Tasks 15/16, joins the key with no change here), the
/// parse mode, the limits, and the XXH3-128 of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GreenKey {
    ctx: DialectCtx,
    mode: ParseMode,
    limits: Limits,
    hash: u128,
}

impl GreenKey {
    /// The key of `text` parsed under `ctx` in `mode` with `limits`.
    pub fn new(ctx: &DialectCtx, mode: ParseMode, limits: Limits, text: &str) -> Self {
        Self::with_hash(
            ctx,
            mode,
            limits,
            twox_hash::XxHash3_128::oneshot(text.as_bytes()),
        )
    }

    /// A key with a given text hash: the tests' way to force a hash collision. Hidden: not an
    /// API.
    #[doc(hidden)]
    pub fn with_hash(ctx: &DialectCtx, mode: ParseMode, limits: Limits, hash: u128) -> Self {
        GreenKey {
            ctx: *ctx,
            mode,
            limits,
            hash,
        }
    }

    /// Whether the key is a Probe-mode parse's (never cached, N8).
    fn is_probe(&self) -> bool {
        matches!(self.mode, ParseMode::Probe { .. })
    }
}

/// One cached statement parse: the whole [`Parse`] (green tree, errors, limit hit, expected
/// set).
pub type CachedParse = Parse;

/// The app-wide, `Arc`-shared LRU of statement parses. Each entry keeps the text it parsed, and a
/// hit is served only when the asked text equals it byte for byte (length first): a 128-bit hash
/// collision can then never hand one statement another's tree (fix round 2, N2).
#[derive(Debug)]
pub struct GreenCache {
    inner: Mutex<lru::LruCache<GreenKey, (Box<str>, CachedParse)>>,
}

impl GreenCache {
    /// A cache of `capacity` entries (at least one).
    pub fn new(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN);
        GreenCache {
            inner: Mutex::new(lru::LruCache::new(cap)),
        }
    }

    /// The cached parse of `text` under `key`, if any and if the entry's text is `text` (marks it
    /// most recently used). Always `None` for a Probe-mode key (N8).
    pub fn get(&self, key: &GreenKey, text: &str) -> Option<CachedParse> {
        if key.is_probe() {
            return None;
        }
        let mut c = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (stored, parse) = c.get(key)?;
        (stored.len() == text.len() && stored.as_bytes() == text.as_bytes()).then(|| parse.clone())
    }

    /// Stores the parse of `text` under `key` (nothing for a Probe-mode key, N8). An evicted
    /// entry is dropped here, after the lock is released: call it on a big-stack thread.
    pub fn insert(&self, key: GreenKey, text: &str, parse: CachedParse) {
        if key.is_probe() {
            return;
        }
        let evicted = {
            let mut c = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            c.push(key, (Box::from(text), parse))
        };
        drop(evicted);
    }

    /// How many entries the cache holds.
    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Whether the cache holds no entry.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for GreenCache {
    fn default() -> Self {
        GreenCache::new(GREEN_CACHE_ENTRIES)
    }
}
