// ## m5-t41
//! Result-tab titles from the source table (M3a Deferred; datagrip/07 ALG-EXEC-04 step 2).
//!
//! A statement's result tab is titled, in this order: by the comment before it (M3b, the
//! unit's own title), else by **the one relation it reads** (`orders`), else `Result N`.
//!
//! - **The relation** is Task 22's touched objects of exactly the bytes Run sends
//!   (`sql_resolve::touched_objects_for_text`, ADR 0010 `## m5-t22` carry): one statement that
//!   writes nothing, defines nothing, is not an `EXPLAIN` of another and touches nothing outside
//!   the database, whose reads all name the same relation as written. The name is shown as
//!   written, its parts joined by `.` with their quotes undone (data, never re-cased). A join,
//!   a subquery over another table, a CTE that reads one, `SELECT 1` or any write keep
//!   `Result N`.
//! - **Off the UI thread:** the parse runs as one job on the analysis host's parse pool
//!   ([`source_titles`]), started beside the classification and awaited with it, so the title
//!   is known when the tab opens and never changes under the user. Without the app's host (no
//!   editor ever opened) there is no title from the source.

use std::future::Future;
use std::sync::Arc;

use sql_dialect::DialectCtx;
use sql_resolve::{PinnedSession, TouchedKind, TouchedObjects, touched_objects_for_text};

/// The title `touched` (the touched objects of one unit's text, one entry per statement) gives
/// its result tab: the one relation it reads, when it is a single statement that only reads
/// that relation (module docs). `None`: no title from the source.
pub fn single_read_relation(touched: &[TouchedObjects]) -> Option<Arc<str>> {
    let [t] = touched else {
        return None;
    };
    if t.explain_only || t.external || t.writes().next().is_some() || t.ddl().next().is_some() {
        return None;
    }
    let mut name = None;
    for read in t.reads() {
        if read.kind != TouchedKind::Relation {
            return None;
        }
        match name {
            None => name = Some(&read.name),
            Some(seen) if *seen == read.name => {}
            Some(_) => return None,
        }
    }
    let parts: Vec<&str> = name?.parts.iter().map(|p| &*p.text).collect();
    (!parts.is_empty() && parts.iter().all(|p| !p.is_empty())).then(|| Arc::from(parts.join(".")))
}

/// The source title of each of `texts` (the units' final texts, as classified), read in
/// `dialect` on the app's parse pool (module docs). Resolves to `None` for each text when there
/// is no host, the pool cannot take the job, or the job fails.
pub fn source_titles(
    texts: Vec<Arc<str>>,
    dialect: DialectCtx,
) -> impl Future<Output = Vec<Option<Arc<str>>>> + Send + 'static {
    let none = vec![None; texts.len()];
    let (tx, rx) = futures::channel::oneshot::channel();
    if let Some(host) = hacivat_sql_editor::AnalysisHost::current() {
        let pool = host.pool().clone();
        let on = pool.clone();
        let job = Box::new(move || {
            // Names resolve through nothing: the title is the name as written.
            let pinned = PinnedSession::unknown();
            let titles: Vec<Option<Arc<str>>> = texts
                .iter()
                .map(|text| {
                    touched_objects_for_text(text, &dialect, &pinned, None, &on)
                        .ok()
                        .and_then(|t| single_read_relation(&t))
                })
                .collect();
            let _ = tx.send(titles);
        });
        // A refused job drops the sender: no titles.
        let _ = pool.spawn(job);
    }
    async move { rx.await.unwrap_or(none) }
}
