// ## m5-t38-completion
//! A console's language binding (Task 38; ADR 0010 `## m5-t38`, UI-EDIT-15 step 5, UI-EDIT-16,
//! R-M5-15): what the console's `SqlLanguageService` resolves names against and how completion
//! writes and ranks them.
//!
//! - **The connection** (`set_connection`): the profile's catalog while the explorer's
//!   [`CatalogHost`](crate::explorer::live) holds it open (the hub's `ProfileCatalog`: its
//!   catalog, the engine's load hooks, the session's search path). The binding follows the
//!   catalog (a reopened catalog is a new one) and the session's schema facts (a `SET
//!   search_path`, a `USE`); a binding whose subscription closed (`CatalogFreshness::Failed`) is
//!   made again, which gives it a fresh connection id (ADR 0010 `## m5-t36-fr1`). Without an
//!   open catalog the console is unbound: every catalog name is `Unknown`, never guessed.
//! - **A catalog publish** the explorer applied asks the service to refresh (`refresh`: the
//!   host drains its bridges now, then the diagnostics are asked again).
//! - **Settings**: `[completion]` through `hacivat_sql_editor::completion_config`, again on
//!   every change.
//! - **Usage** (R-M5-15, D-061): accepted items are counted only while history is on and the
//!   profile records history (`set_usage_recording`; there is no private console yet). The sink
//!   ([`AppUsage`]) writes through the history store's writer on the core runtime and answers
//!   `top` from a cache it refreshes there, so nothing on the UI thread waits on the file.
//!
//! Everything is recomputed by [`sync`], which sends only what changed. It runs when the console
//! opens its editor, when the explorer's catalogs, the consoles' registry, the settings or the
//! connections change, and when the console's session reports new schema facts.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hacivat_exec::history::HistoryStore;
use hacivat_exec::history::usage::{self, UsageItem, UsageKind};
use hacivat_meta::Name;
use hacivat_meta::search_path::SearchPath;
use hacivat_meta::snapshot::Catalog;
use hacivat_proto::{DbmsKind, ProfileId};
use hacivat_session::profile::Profile;
use hacivat_session::session::{SchemaCtx, SessionId};
use hacivat_sql_editor::{CatalogSource, ConnectionBinding, UsageEntry, UsageScore, UsageSink};
use hacivat_ui_core::gpui_surface::{App, Global, Task};
use hacivat_ui_editor::{CatalogFreshness, ItemKind, LanguageService as _};
use tokio::runtime::Handle;

use crate::connections::ConnectionsModel;
use crate::console::{ConsoleId, Consoles};
use crate::explorer::live;
use crate::shell::AppState;

/// How long a profile's cached `top` answers before it is asked again in the background.
const TOP_FRESH: Duration = Duration::from_secs(30);

/// What one console's service was last told.
#[derive(Default)]
struct Bound {
    /// The binding sent: the catalog (by identity) and the search path; `None`: unbound.
    sent: Option<(usize, SearchPath)>,
    /// The catalog generation the explorer had applied when the binding was last refreshed.
    applied: u64,
    /// A failed binding was made again for this catalog at this applied generation: once per
    /// pair, so a catalog that fails every time is not bound on every sync.
    rebound: Option<(usize, u64)>,
    // ## m5-t38-fr1 (test hook)
    /// How often a publish asked the service to refresh.
    refreshes: u64,
    /// The `[completion]` settings sent.
    config: Option<sql_ide::CompletionConfig>,
    /// The session followed, and its watcher.
    session: Option<SessionId>,
    _watcher: Option<Task<()>>,
}

/// Every console's binding, and the app's usage sink (a global).
#[derive(Default)]
struct Bindings {
    by_console: HashMap<ConsoleId, Bound>,
    usage: Option<Rc<AppUsage>>,
    installed: bool,
}

impl Global for Bindings {}

/// Installs the observers that keep every console's binding current. Idempotent.
pub(crate) fn install(cx: &mut App) {
    if cx.default_global::<Bindings>().installed {
        return;
    }
    cx.global_mut::<Bindings>().installed = true;
    cx.observe_global::<live::CatalogHost>(sync_all).detach();
    cx.observe_global::<Consoles>(sync_all).detach();
    cx.observe_global::<AppState>(sync_all).detach();
    cx.observe_global::<ConnectionsModel>(sync_all).detach();
}

/// Binds console `console`'s service now (its editor just opened) and hands it the app's usage
/// sink.
pub(crate) fn attach(console: ConsoleId, cx: &mut App) {
    install(cx);
    if let Some(state) = Consoles::get(cx, console)
        && let (Some(service), Some(editor)) = (state.service.clone(), state.editor.clone())
    {
        service.set_usage_sink(usage_sink(cx));
        // ## m5-t38-fr1 (M3): a closed catalog subscription binds again at once.
        let doc = editor.read(cx).doc();
        service.on_catalog_failed(doc, Rc::new(move |cx: &mut App| sync(console, cx)));
    }
    sync(console, cx);
}

/// [`sync`] for every console; forgets the consoles that went.
fn sync_all(cx: &mut App) {
    let ids = Consoles::ids(cx);
    if let Some(b) = cx.try_global::<Bindings>()
        && b.by_console.keys().any(|c| !ids.contains(c))
    {
        cx.global_mut::<Bindings>()
            .by_console
            .retain(|c, _| ids.contains(c));
    }
    refresh_usage(cx);
    for id in ids {
        if cx
            .try_global::<Bindings>()
            .is_some_and(|b| b.by_console.contains_key(&id))
        {
            sync(id, cx);
        }
    }
}

/// Brings console `console`'s service up to date (module docs), sending only what changed.
pub(crate) fn sync(console: ConsoleId, cx: &mut App) {
    let Some(state) = Consoles::get(cx, console) else {
        return;
    };
    let (Some(service), Some(editor)) = (state.service.clone(), state.editor.clone()) else {
        return;
    };
    let session = state.session.clone();
    let doc = editor.read(cx).doc();
    let profile = state
        .profile
        .and_then(|p| cx.try_global::<ConnectionsModel>()?.get(p));
    let settings = cx.try_global::<AppState>().map(|s| s.settings.clone());
    let mut bound = cx
        .default_global::<Bindings>()
        .by_console
        .remove(&console)
        .unwrap_or_default();

    // Settings.
    if let Some(s) = &settings {
        let config = hacivat_sql_editor::completion_config(&s.completion);
        if bound.config.as_ref() != Some(&config) {
            service.set_completion_config(config.clone());
            bound.config = Some(config);
        }
    }
    // Usage recording (R-M5-15, D-061; no console is private yet).
    // ## m5-t38-fr1 (nit): fails closed without the app's settings.
    let history_on = settings.as_ref().is_some_and(|s| s.history.enabled);
    let record = history_on && profile.as_ref().is_some_and(|p| p.record_history);
    service.set_usage_recording(doc, record);

    // The session's schema facts follow (a `SET search_path`, a `USE`).
    let schema = session
        .as_ref()
        .and_then(|s| s.state().borrow().schema.clone());
    let session_id = session.as_ref().map(|s| s.id());
    if bound.session != session_id {
        bound.session = session_id;
        bound._watcher = session.map(|s| {
            let mut states = s.state();
            cx.spawn(async move |cx| {
                let mut last = states.borrow_and_update().schema.clone();
                while states.changed().await.is_ok() {
                    let now = states.borrow_and_update().schema.clone();
                    if now != last {
                        last = now;
                        cx.update(|cx| sync(console, cx));
                    }
                }
            })
        });
    }

    // The connection.
    let want = profile.as_ref().and_then(|p| {
        let (catalog, handle) = live::profile_catalog(p.id, cx)?;
        Some((p.clone(), catalog, handle))
    });
    match want {
        Some((p, catalog, handle)) => {
            let path = search_path(&p, schema.as_ref());
            let key = (Arc::as_ptr(&catalog) as usize, path.clone());
            let applied = live::applied(p.id, cx);
            let failed = service.status(doc).catalog == CatalogFreshness::Failed
                && bound.rebound != Some((key.0, applied));
            if failed {
                bound.rebound = Some((key.0, applied));
            }
            if bound.sent.as_ref() != Some(&key) || failed {
                let binding = ConnectionBinding {
                    profile: Arc::from(p.id.to_string()),
                    source: CatalogSource::Live {
                        catalog,
                        hooks: Some(Arc::new(handle.lookup_hooks())),
                        search_path: Some(path),
                    },
                    session: None,
                };
                service.set_connection(doc, Some(binding), cx);
                bound.sent = Some(key);
                bound.applied = applied;
            } else {
                // UI-EDIT-15 step 5: a publish the explorer applied asks again at once.
                if applied != bound.applied {
                    bound.applied = applied;
                    bound.refreshes += 1;
                    service.refresh(doc, cx);
                }
            }
        }
        None => {
            if bound.sent.take().is_some() {
                service.set_connection(doc, None, cx);
            }
        }
    }
    cx.default_global::<Bindings>()
        .by_console
        .insert(console, bound);
}

/// The search path a console's names resolve along: the session's (its database, its
/// `search_path` setting, its user) or, before the session reported them, the profile's
/// database with an unknown setting (so `pg_catalog` resolves and every other unqualified name
/// is `Unknown`, never a guess).
fn search_path(profile: &Profile, schema: Option<&SchemaCtx>) -> SearchPath {
    let database = schema
        .and_then(|s| s.database.clone())
        .or_else(|| profile.database.clone());
    match profile.engine {
        DbmsKind::Postgres => match database {
            Some(db) => {
                let setting: Vec<Name> = schema
                    .map(|s| {
                        s.search_path_setting
                            .iter()
                            .map(|e| Name::from(e.as_str()))
                            .collect()
                    })
                    .unwrap_or_default();
                let user = schema.and_then(|s| s.user.as_deref()).map(Name::from);
                SearchPath::for_pg(&Name::from(db.as_str()), &setting, user.as_ref(), None)
            }
            None => SearchPath::default(),
        },
        DbmsKind::MySql | DbmsKind::MariaDb => {
            SearchPath::for_mysql(database.map(|d| Name::from(d.as_str())).as_ref())
        }
        DbmsKind::Sqlite => {
            let attached: Vec<Name> = schema
                .map(|s| {
                    s.search_path
                        .iter()
                        .map(|e| Name::from(e.as_str()))
                        .collect()
                })
                .unwrap_or_default();
            SearchPath::for_sqlite(&attached)
        }
        _ => SearchPath::default(),
    }
}

// ---- usage (R-M5-15) ------------------------------------------------------------------------

/// What the sink reads of the app, kept current by [`refresh_usage`].
#[derive(Default)]
struct UsageState {
    store: Option<Arc<HistoryStore>>,
    runtime: Option<Handle>,
    /// `completion.usage_ranking`.
    ranking: bool,
    /// `top` per profile: the answer, when it was read, whether a read runs.
    cache: HashMap<ProfileId, (Option<Instant>, Vec<UsageScore>, bool)>,
    // ## m5-t38-fr1 (I4)
    /// Moves on every record and clear: a `top` read started before is not cached.
    generation: u64,
}

/// The app's usage sink: the history store's `completion_usage` table (R-M5-15). Every call
/// returns at once: writes and reads run on the core runtime, `top` answers the cache.
#[derive(Default)]
pub struct AppUsage {
    state: Arc<Mutex<UsageState>>,
}

impl AppUsage {
    fn with<R>(&self, f: impl FnOnce(&mut UsageState) -> R) -> R {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    // ## m5-t38-fr1 (I4)
    /// Forgets the cached ranking of `profile` (`None`: of every profile) and every read in
    /// flight, before the rows are deleted: "Clear completion history" and profile deletion
    /// (`history::clear::clear_completion_usage`) and [`UsageSink::clear`] come through here.
    pub fn forget(&self, profile: Option<ProfileId>) {
        self.with(|s| {
            s.generation += 1;
            match profile {
                Some(id) => {
                    s.cache.remove(&id);
                }
                None => s.cache.clear(),
            }
        });
    }

    /// Test hook: how many profiles have a cached ranking.
    #[doc(hidden)]
    pub fn cached_profiles(&self) -> usize {
        self.with(|s| s.cache.values().filter(|e| e.0.is_some()).count())
    }

    // ## m5-t38-fr2 (N1, test hook)
    /// Whether the sink writes to a history store now.
    #[doc(hidden)]
    pub fn has_store(&self) -> bool {
        self.with(|s| s.store.is_some())
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The kind a use is stored as.
fn usage_kind(k: ItemKind) -> Option<UsageKind> {
    Some(match k {
        ItemKind::Keyword => UsageKind::Keyword,
        ItemKind::Namespace => UsageKind::Schema,
        ItemKind::Record => UsageKind::Table,
        ItemKind::Field => UsageKind::Column,
        ItemKind::Function => UsageKind::Function,
        ItemKind::Variable => UsageKind::Alias,
        ItemKind::Snippet | ItemKind::Text => return None,
    })
}

/// The editor's kind of a stored use.
fn item_kind(k: UsageKind) -> ItemKind {
    match k {
        UsageKind::Keyword => ItemKind::Keyword,
        UsageKind::Schema | UsageKind::Database => ItemKind::Namespace,
        UsageKind::Table | UsageKind::View => ItemKind::Record,
        UsageKind::Column => ItemKind::Field,
        UsageKind::Function | UsageKind::Procedure => ItemKind::Function,
        UsageKind::Alias | UsageKind::Cte | UsageKind::Variable | UsageKind::Parameter => {
            ItemKind::Variable
        }
        UsageKind::Type => ItemKind::Text,
        UsageKind::Join => ItemKind::Snippet,
    }
}

impl UsageSink for AppUsage {
    fn record(&self, entry: UsageEntry) {
        let Ok(profile) = entry.profile.parse::<ProfileId>() else {
            return;
        };
        let Some(kind) = usage_kind(entry.kind) else {
            return;
        };
        let (store, runtime) = self.with(|s| {
            // The next `top` reads again (the store's writer orders the two), and a read in
            // flight is not cached (## m5-t38-fr1, I4).
            s.generation += 1;
            if let Some(e) = s.cache.get_mut(&profile) {
                e.0 = None;
            }
            (s.store.clone(), s.runtime.clone())
        });
        let (Some(store), Some(rt)) = (store, runtime) else {
            return;
        };
        let meta = hacivat_exec::HistoryMeta {
            profile,
            console: 0,
            private: false,
            origin: hacivat_exec::HistoryOrigin::Console,
        };
        let item = UsageItem {
            kind,
            name: entry.name,
        };
        let work = usage::record(&store, &meta, item, now_ms());
        rt.spawn(async move {
            let _ = work.await;
        });
    }

    fn top(&self, profile: &str, limit: usize) -> Vec<UsageScore> {
        let Ok(id) = profile.parse::<ProfileId>() else {
            return Vec::new();
        };
        let (cached, read) = self.with(|s| {
            if !s.ranking || s.store.is_none() || s.runtime.is_none() {
                return (Vec::new(), None);
            }
            let e = s.cache.entry(id).or_insert((None, Vec::new(), false));
            let stale = e.0.is_none_or(|at| at.elapsed() >= TOP_FRESH);
            let read = (stale && !e.2).then(|| {
                e.2 = true;
                (s.store.clone(), s.runtime.clone(), s.generation)
            });
            (e.1.clone(), read)
        });
        if let Some((Some(store), Some(rt), generation)) = read {
            let state = self.state.clone();
            let n = u32::try_from(limit).unwrap_or(u32::MAX);
            let work = usage::top(&store, id, None, n, now_ms());
            rt.spawn(async move {
                let got = work.await;
                let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
                let current = s.generation == generation;
                let e = s.cache.entry(id).or_insert((None, Vec::new(), false));
                e.2 = false;
                // ## m5-t38-fr1 (I4): a record or a clear came after the read started.
                if current && let Ok(scores) = got {
                    e.0 = Some(Instant::now());
                    e.1 = scores
                        .into_iter()
                        .map(|u| UsageScore {
                            kind: item_kind(u.item.kind),
                            name: u.item.name,
                            score: u.score,
                        })
                        .collect();
                }
            });
        }
        cached.into_iter().take(limit).collect()
    }

    fn clear(&self, profile: Option<&str>) {
        let id = profile.and_then(|p| p.parse::<ProfileId>().ok());
        // ## m5-t38-fr1 (nit): a profile that names none clears nothing, not every profile.
        if profile.is_some() && id.is_none() {
            return;
        }
        self.forget(id);
        let (store, runtime) = self.with(|s| (s.store.clone(), s.runtime.clone()));
        if let (Some(store), Some(rt)) = (store, runtime) {
            let work = usage::clear(&store, id);
            rt.spawn(async move {
                let _ = work.await;
            });
        }
    }
}

/// The app's one usage sink.
fn usage_sink(cx: &mut App) -> Rc<AppUsage> {
    if let Some(u) = cx.try_global::<Bindings>().and_then(|b| b.usage.clone()) {
        return u;
    }
    let u = Rc::new(AppUsage::default());
    cx.default_global::<Bindings>().usage = Some(u.clone());
    refresh_usage(cx);
    u
}

/// The sink follows the history store (opened only while history is on), the core runtime and
/// `completion.usage_ranking`. ## m5-t38-fr1 (I3): `history::set_store` calls it too, so a store
/// that opens after a console attached is used.
pub(crate) fn refresh_usage(cx: &mut App) {
    let Some(u) = cx.try_global::<Bindings>().and_then(|b| b.usage.clone()) else {
        return;
    };
    let store = crate::history::store(cx);
    let runtime = cx.try_global::<ConnectionsModel>().map(|m| m.runtime());
    let ranking = cx
        .try_global::<AppState>()
        .is_none_or(|s| s.settings.completion.usage_ranking);
    u.with(|s| {
        let same_store = match (&s.store, &store) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same_store || s.ranking != ranking {
            s.cache.clear();
        }
        s.store = store;
        s.runtime = runtime;
        s.ranking = ranking;
    });
}

// ## m5-t38-fr1 (I4)
/// The app's usage sink, once a console attached.
pub fn app_usage(cx: &App) -> Option<Rc<AppUsage>> {
    cx.try_global::<Bindings>()?.usage.clone()
}

/// Test hook: how often a publish the explorer applied asked `console`'s service to refresh.
#[doc(hidden)]
pub fn refreshes(console: ConsoleId, cx: &App) -> u64 {
    cx.try_global::<Bindings>()
        .and_then(|b| b.by_console.get(&console))
        .map_or(0, |b| b.refreshes)
}

/// Test hook: the catalog `console`'s service was last bound to (its identity), if any.
#[doc(hidden)]
pub fn bound_catalog(console: ConsoleId, cx: &App) -> Option<usize> {
    cx.try_global::<Bindings>()?
        .by_console
        .get(&console)?
        .sent
        .as_ref()
        .map(|(c, _)| *c)
}

/// The identity [`bound_catalog`] answers for `catalog`.
#[doc(hidden)]
pub fn catalog_identity(catalog: &Arc<Catalog>) -> usize {
    Arc::as_ptr(catalog) as usize
}
