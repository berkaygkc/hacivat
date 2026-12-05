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
//!   written, its parts joined by `.` (data, never re-cased); ## m5-t41-fr1: a quoted part
//!   keeps its quotes in the dialect's quoting (`"a.b"` is one name, `a.b` two parts). A join,
//!   a subquery over another table, `SELECT 1` or any write keep `Result N`.
//! - **## m5-t41-fr1 ruling, CTEs and the like:** a CTE's own name is not a relation, so a
//!   query over a CTE is titled by the single table under it (`WITH x AS (SELECT * FROM
//!   orders) SELECT * FROM x` → `orders`); a UNION of one table, a scalar subquery over the
//!   same table and `TABLE orders` are titled by it too.
//! - **## m5-t41-fr1 (I1): only an exact name is a title.** The text goes through
//!   `hacivat_exec::data_title` (the comment titles' cleaner); a name it would change (a line
//!   break, a bidi control, an escape, a tab, more than `TITLE_MAX_GRAPHEMES` graphemes) gives
//!   no title, so nothing a table name holds reaches the tab strip.
//! - **Off the UI thread:** the parse runs as one job on the analysis host's parse pool
//!   ([`source_titles`]), started beside the classification. ## m5-t41-fr1 (I4): Run waits for
//!   it at most `orchestrator::TITLE_WAIT` (50 ms) after the classification, then sends without
//!   it; the title is known when the tab opens and never changes under the user. Without the
//!   app's host (no editor ever opened) there is no title from the source.

use std::future::Future;
use std::sync::Arc;

use sql_dialect::{DialectCtx, DialectId};
use sql_resolve::{PinnedSession, TouchedKind, TouchedObjects, touched_objects_for_text};

/// The title `touched` (the touched objects of one unit's text, one entry per statement) gives
/// its result tab: the one relation it reads, when it is a single statement that only reads
/// that relation (module docs), quoted parts in ANSI double quotes. `None`: no title from the
/// source.
pub fn single_read_relation(touched: &[TouchedObjects]) -> Option<Arc<str>> {
    single_read_relation_in(touched, DialectId::Postgres)
}

// ## m5-t41-fr1 (I1, minor "a.b")
/// [`single_read_relation`] with a quoted part written in `dialect`'s quotes (MySQL/MariaDB
/// backticks, else double quotes; an inner quote doubled), and only when the title is the name
/// exactly: a name whose text `hacivat_exec::data_title` would change (a line break, a bidi
/// control, an escape, a tab, more than its grapheme limit) gives no title.
pub fn single_read_relation_in(touched: &[TouchedObjects], dialect: DialectId) -> Option<Arc<str>> {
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
    let name = name?;
    if name.parts.is_empty() || name.parts.iter().any(|p| p.text.is_empty()) {
        return None;
    }
    let quote = match dialect {
        DialectId::MySql | DialectId::MariaDb => '`',
        _ => '"',
    };
    let shown: Vec<String> = name
        .parts
        .iter()
        .map(|p| {
            if p.quoted {
                let inner = p.text.replace(quote, &format!("{quote}{quote}"));
                format!("{quote}{inner}{quote}")
            } else {
                p.text.to_string()
            }
        })
        .collect();
    let raw = shown.join(".");
    let title = hacivat_exec::data_title(&raw)?;
    (*title == *raw).then_some(title)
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
                        .and_then(|t| single_read_relation_in(&t, dialect.id))
                })
                .collect();
            let _ = tx.send(titles);
        });
        // A refused job drops the sender: no titles.
        let _ = pool.spawn(job);
    }
    async move { rx.await.unwrap_or(none) }
}
