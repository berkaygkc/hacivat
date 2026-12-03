// ## m5-t01b-seams
//! Local usage ranking (R-M5-15; Task 38 records, Task 36 hands the sink over): accepted
//! completions counted per connection profile, names and kinds only, never values.
//!
//! This crate never depends on `hacivat-exec` (check-deps `SqlEditorReachesExec`, T1a fix
//! round N6). It declares [`UsageSink`], shaped like `hacivat_exec::history::usage`'s
//! `record`/`top`/`clear` but over generic types; `hacivat-app` implements it over the history
//! store's `completion_usage` table and owns the rule "nothing when history is disabled or the
//! console is private" (D-061). The service holds [`NoUsage`] until the app hands its sink
//! (`SqlLanguageService::set_usage_sink`, Task 38): nothing is recorded and nothing ranks. ##
//! m5-t36: the service also keeps the per-document rule (`set_usage_recording`, off until the
//! app says so), because an entry names only a profile.

use std::sync::Arc;

use hacivat_ui_editor::ItemKind;

/// One accepted completion item.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsageEntry {
    /// The connection profile it was accepted under, as the app names it (opaque here).
    pub profile: Arc<str>,
    pub kind: ItemKind,
    /// The inserted name, byte-exact (never a value).
    pub name: Arc<str>,
}

/// How often a name was accepted, decayed (the store's 14-day half-life).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageScore {
    pub kind: ItemKind,
    pub name: Arc<str>,
    pub score: f64,
}

/// Where accepted completions are counted. Implemented by `hacivat-app` over the history
/// store; calls never block on I/O (an implementation queues to its writer).
pub trait UsageSink: 'static {
    /// Counts one accepted item. An implementation records nothing while history is disabled
    /// or the console is private.
    fn record(&self, entry: UsageEntry);
    /// The `limit` best-used names of `profile`, best first.
    fn top(&self, profile: &str, limit: usize) -> Vec<UsageScore>;
    /// Forgets the counts of `profile` (`None`: of every profile; Settings' "Clear").
    fn clear(&self, profile: Option<&str>);
}

/// The sink until the app hands its own: records nothing, ranks nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoUsage;

impl UsageSink for NoUsage {
    fn record(&self, entry: UsageEntry) {
        let _ = entry;
    }

    fn top(&self, profile: &str, limit: usize) -> Vec<UsageScore> {
        let _ = (profile, limit);
        Vec::new()
    }

    fn clear(&self, profile: Option<&str>) {
        let _ = profile;
    }
}
