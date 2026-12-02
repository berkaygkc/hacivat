// ## m5-t49-attach
//! SQLite attached databases in the catalog (M5 Task 49; PF-13, M4 R-W4-2): the user's
//! `ATTACH`es are listed as schemas of their own (attach order), each read read-only on a reader
//! of its own after a path check, followed through `DETACH` and a re-`ATTACH` without a
//! reconnect, resolved `temp` → `main` → attached in attach order, and never named in an error.
//! Real files through the bundled engine of the real driver; no Docker.
#![cfg(feature = "session")]
#![allow(
    clippy::result_large_err,
    reason = "the session's `Reply` and the seam's `IntroError` are other crates' types"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use hacivat_driver::{
    Driver, DriverConnect, DriverRegistry, Endpoint, EngineCatalog, InsecureAuth,
};
use hacivat_introspect::ddl_effects::{
    ExecutedStmt, SessionStateAtExec, Target, TxnState, plan_refresh_in,
};
use hacivat_introspect::engine::{EngineEvent, MetaSource};
use hacivat_introspect::filter::{CompiledFilter, FilterRole, parse_filter};
use hacivat_introspect::hub::{CacheMode, CatalogHub, HubSettings, ProfileCatalog, SessionLookup};
use hacivat_introspect::introspector::{IntroCaps, IntroError, Introspector};
use hacivat_introspect::pack::{DialectId, Mode};
use hacivat_introspect::refresh_coord::RefreshCoordinator;
use hacivat_introspect::sqlite::{SqliteIntrospector, USER_LIST_WAIT, attachable_file};
use hacivat_meta::merge::{MergePolicy, NamespaceResult, Trigger, base, merge};
use hacivat_meta::name::{FoldRule, IdentCtx, NamePart};
use hacivat_meta::search_path::SearchPath;
use hacivat_meta::snapshot::{Catalog, CatalogChange, ContainerKey, LoadState, ServerFacts};
use hacivat_meta::view::{Lookup, ModelView, SnapshotView, UnknownReason};
use hacivat_meta::{KindGroup, Level, Name, NamespaceSnapshot, NsKey, Watermark};
use hacivat_net::ssh::{KnownHosts, TunnelManager};
use hacivat_proto::{DbmsKind, Department, ProfileId};
use hacivat_secrets::{
    AuthProviderId, CredentialFiles, MemoryBackend, Retention, SecretBackend, SecretStore,
};
use hacivat_session::budget_for;
use hacivat_session::meta::{MetaConn, MetaConnSpec, MetaError};
use hacivat_session::pipeline::{ApprovedRoots, ConnectDeps, Interaction};
use hacivat_session::profile::{Profile, ProfileEndpoint};
use hacivat_session::session::{
    ClientId, ExecOrigin, Reply, Request, SessionHandle, SessionId, SessionKind, SessionManager,
    SessionSpec, TxOutcome,
};
use hacivat_settings::{LocalPaths, MetadataSettings, RefreshAfterDdl};
use sql_dialect::{ClientFlavor, DialectCtx};
use sql_safety::{ClassifyCtx, Expect, classify};
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------------------------
// Fixtures

fn pid() -> ProfileId {
    "6f1c2a4e-1d16-4a16-8a16-000000000049".parse().unwrap()
}

fn deps() -> ConnectDeps {
    let backend: Arc<dyn SecretBackend> = Arc::new(MemoryBackend::new());
    let known_hosts = KnownHosts::load(
        Vec::new(),
        PathBuf::from("/nonexistent/hacivat/known_hosts"),
    );
    let tunnels = TunnelManager::new(known_hosts.clone(), Default::default());
    ConnectDeps {
        drivers: Arc::new(hacivat_session::default_drivers()),
        catalog: EngineCatalog::embedded(),
        secrets: Arc::new(SecretStore::new(Some(backend))),
        files: CredentialFiles {
            pgpass: None,
            pg_service: None,
        },
        transport_wrap: None,
        extra_steps: Vec::new(),
        approved_roots: ApprovedRoots::for_user(),
        timeout_override: None,
        tunnels,
        known_hosts,
    }
}

fn profile_on(path: &Path) -> Profile {
    Profile {
        id: pid(),
        name: "lite".into(),
        engine: DbmsKind::Sqlite,
        endpoint: ProfileEndpoint::File {
            path: path.to_path_buf(),
            create_if_missing: false,
        },
        user: None,
        auth: AuthProviderId::None,
        retention: Retention::Never,
        ..Profile::default()
    }
}

/// Creates `dir/name` and runs `sql` on it through the real driver.
async fn file_with(dir: &Path, name: &str, sql: &str) -> PathBuf {
    let path = dir.join(name);
    let registry: DriverRegistry = hacivat_session::default_drivers();
    let driver: Arc<dyn Driver> = registry
        .resolve(DbmsKind::Sqlite)
        .expect("the SQLite driver");
    let mut conn = driver
        .connect(DriverConnect {
            endpoint: Endpoint::File {
                path: path.clone(),
                create_if_missing: true,
                read_only: false,
            },
            tls: None,
            user: None,
            password: None,
            database: None,
            application_name: "fixture".into(),
            read_only: false,
            options: Vec::new(),
            connect_timeout: Duration::from_secs(10),
            events: Arc::new(|_| {}),
            insecure_auth: InsecureAuth::default(),
        })
        .await
        .expect("the fixture file opens");
    if !sql.is_empty() {
        conn.batch(sql).await.expect("the fixture SQL runs");
    }
    conn.close().await;
    path
}

/// The engine's metadata source over one manager, counting what it hands out.
struct Readers {
    sm: Arc<SessionManager>,
    opened: AtomicUsize,
    released: AtomicUsize,
}

impl MetaSource for Readers {
    fn acquire<'a>(
        &'a self,
        database: Option<Name>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<MetaConn, MetaError>> {
        Box::pin(async move {
            let c = self
                .sm
                .meta_conn(
                    MetaConnSpec {
                        profile: pid(),
                        database: database.map(|d| d.to_string()),
                        statement_timeout: Duration::from_secs(60),
                    },
                    cancel,
                )
                .await?;
            self.opened.fetch_add(1, SeqCst);
            Ok(c)
        })
    }

    fn released(&self) {
        self.released.fetch_add(1, SeqCst);
    }
}

/// A file, its manager and the user's console session.
struct Lite {
    dir: tempfile::TempDir,
    profile: Profile,
    sm: Arc<SessionManager>,
    user: SessionHandle,
}

impl SessionLookup for Lite {
    fn sessions(&self, profile: ProfileId) -> Option<Arc<SessionManager>> {
        (profile == pid()).then(|| self.sm.clone())
    }
}

async fn lite(sql: &str) -> Lite {
    let dir = tempfile::tempdir().unwrap();
    let path = file_with(dir.path(), "main.db", sql).await;
    let profile = profile_on(&path);
    let sm = SessionManager::new(
        tokio::runtime::Handle::current(),
        Arc::new(profile.clone()),
        Arc::new(deps()),
        Arc::new(budget_for(&profile)),
    );
    let user = sm
        .open(
            SessionSpec {
                kind: SessionKind::Console(ClientId::DEFAULT),
                read_only: false,
                department: Department::Console,
            },
            Interaction::Headless,
        )
        .await
        .unwrap_or_else(|e| panic!("the session opens: {:?}", e.class));
    Lite {
        dir,
        profile,
        sm,
        user,
    }
}

async fn run(h: &SessionHandle, sql: &str) -> Reply {
    h.submit(Request::Exec {
        sql: sql.to_string(),
        opts: hacivat_driver::ExecOpts::default(),
        origin: ExecOrigin::User,
    })
    .reply
    .await
    .expect("the actor replies")
}

/// SQLite takes a file name in `ATTACH` as a string literal.
fn lit(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', "''"))
}

impl Lite {
    async fn sql(&self, sql: &str) {
        if let Err(e) = run(&self.user, sql).await {
            panic!("{sql}: {:?}", e.kind);
        }
    }

    async fn attach(&self, file: &Path, name: &str) {
        self.sql(&format!("ATTACH {} AS {name}", lit(file))).await;
    }

    /// A file of its own in the fixture folder.
    async fn file(&self, name: &str, sql: &str) -> PathBuf {
        file_with(self.dir.path(), name, sql).await
    }

    fn readers(&self) -> Arc<Readers> {
        Arc::new(Readers {
            sm: self.sm.clone(),
            opened: AtomicUsize::new(0),
            released: AtomicUsize::new(0),
        })
    }

    /// The separate `mode=ro` reader.
    async fn reader(&self) -> MetaConn {
        self.sm
            .meta_conn(
                MetaConnSpec {
                    profile: pid(),
                    database: None,
                    statement_timeout: Duration::from_secs(60),
                },
                &CancellationToken::new(),
            )
            .await
            .expect("a reader")
    }

    /// The user's own connection (the `temp` schema).
    async fn temp_conn(&self) -> MetaConn {
        self.sm
            .meta_conn(
                MetaConnSpec {
                    profile: pid(),
                    database: Some("temp".into()),
                    statement_timeout: Duration::from_secs(60),
                },
                &CancellationToken::new(),
            )
            .await
            .expect("the user's idle session")
    }

    /// The names the session's own schema probe reports (`PRAGMA database_list`, seq order).
    fn session_path(&self) -> Vec<String> {
        self.user
            .state()
            .borrow()
            .schema
            .as_ref()
            .map(|s| s.search_path.clone())
            .unwrap_or_default()
    }
}

fn all() -> &'static CompiledFilter {
    static ALL: std::sync::LazyLock<CompiledFilter> = std::sync::LazyLock::new(|| {
        parse_filter("", DialectId::Sqlite, FilterRole::Introspect).expect("the empty filter")
    });
    &ALL
}

fn schema(n: &str) -> NsKey {
    NsKey::schema([n])
}

async fn keys(i: &SqliteIntrospector, c: &mut MetaConn) -> Vec<NsKey> {
    i.list_namespaces(c)
        .await
        .expect("the schemas list")
        .into_iter()
        .map(|n| n.key)
        .collect()
}

async fn pass(
    i: &SqliteIntrospector,
    c: &mut MetaConn,
    ns: &NsKey,
    prev: Option<&NamespaceSnapshot>,
) -> Result<NamespaceResult, IntroError> {
    let mode = if prev.is_some() {
        Mode::Incremental
    } else {
        Mode::Full
    };
    i.introspect(
        c,
        ns,
        mode,
        Level::Structure,
        all(),
        prev,
        &CancellationToken::new(),
    )
    .await
}

fn merged(ns: &NsKey, prev: Option<&NamespaceSnapshot>, r: NamespaceResult) -> NamespaceSnapshot {
    let start = match prev {
        Some(p) => p.clone(),
        None => base(ns.clone(), DbmsKind::Sqlite, FoldRule::AsciiCaseless).expect("a base"),
    };
    let policy = MergePolicy {
        guard_min_objects: u32::MAX,
        ..MergePolicy::default()
    };
    merge(Some(&start), r, &policy)
        .expect("the merge runs")
        .next()
        .clone()
}

fn tables(ns: &NamespaceSnapshot) -> Vec<String> {
    let mut out: Vec<String> = ns.children(0).map(|(_, o)| o.name().to_string()).collect();
    out.sort();
    out
}

/// Bounds a wait: a listing must never hang on a busy user connection.
async fn bounded<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), f)
        .await
        .expect("finished in time")
}

// ---------------------------------------------------------------------------------------------
// Listing and reading

/// The user's `ATTACH`es are schemas of their own, in attach order, after `main` and `temp`,
/// although the reader the engine hands in never attached them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attached_schemas_of_the_user_connection_are_listed_in_attach_order() {
    let l = lite("CREATE TABLE t(a)").await;
    let zeta = l.file("zeta.db", "CREATE TABLE z(a)").await;
    let alpha = l.file("alpha.db", "CREATE TABLE y(a)").await;
    l.attach(&zeta, "zeta").await;
    l.attach(&alpha, "alpha").await;
    let readers = l.readers();
    let i = SqliteIntrospector::default().with_readers(readers.clone());
    let mut c = l.reader().await;
    assert_eq!(
        keys(&i, &mut c).await,
        vec![
            schema("main"),
            schema("temp"),
            schema("zeta"),
            schema("alpha")
        ]
    );
    assert_eq!(
        readers.opened.load(SeqCst),
        readers.released.load(SeqCst),
        "the user's connection is handed back"
    );
    // Without the engine's source there is no user connection to ask: as before (M4).
    assert_eq!(
        keys(&SqliteIntrospector::default(), &mut c).await,
        vec![schema("main"), schema("temp")]
    );
}

/// An attached schema loads at `Structure` on a reader of its own, which is closed after the
/// read; results keep the user's schema name; the files are never written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attached_schema_loads_read_only_on_a_reader_of_its_own() {
    let l = lite("CREATE TABLE t(a)").await;
    let arsiv = l
        .file(
            "arsiv.db",
            "CREATE TABLE orders(id INTEGER PRIMARY KEY, total REAL); CREATE VIEW big AS \
             SELECT * FROM orders WHERE total > 100",
        )
        .await;
    let before = std::fs::read(&arsiv).unwrap();
    l.attach(&arsiv, "arsiv").await;
    let readers = l.readers();
    let i = SqliteIntrospector::default().with_readers(readers.clone());
    let mut c = l.reader().await;
    keys(&i, &mut c).await;
    let ns = schema("arsiv");
    let r = pass(&i, &mut c, &ns, None)
        .await
        .expect("the attached schema reads");
    let s = merged(&ns, None, r);
    assert_eq!(s.key(), &ns, "the user's schema name, never the alias");
    assert_eq!(tables(&s), ["big", "orders"]);
    assert_eq!(s.lookup(KindGroup::Relations, "orders").len(), 1);
    assert_eq!(readers.opened.load(SeqCst), readers.released.load(SeqCst));
    // The reader handed in still lists only its own schemas: nothing was attached on it.
    assert_eq!(
        keys(&SqliteIntrospector::default(), &mut c).await,
        vec![schema("main"), schema("temp")]
    );
    drop(c);
    assert_eq!(std::fs::read(&arsiv).unwrap(), before, "never written");
}

/// `DETACH` drops the schema from the next listing and its read fails closed; a new `ATTACH`
/// under the same name reads the new file (its identity changed), with no reconnect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detach_and_reattach_follow_the_user_connection() {
    let l = lite("CREATE TABLE t(a)").await;
    let one = l.file("one.db", "CREATE TABLE first_t(a)").await;
    let two = l.file("two.db", "CREATE TABLE second_t(a)").await;
    l.attach(&one, "aux").await;
    let i = SqliteIntrospector::default().with_readers(l.readers());
    let mut c = l.reader().await;
    assert!(keys(&i, &mut c).await.contains(&schema("aux")));
    let ns = schema("aux");
    let first = merged(&ns, None, pass(&i, &mut c, &ns, None).await.unwrap());
    assert_eq!(tables(&first), ["first_t"]);

    l.sql("DETACH aux").await;
    assert_eq!(keys(&i, &mut c).await, vec![schema("main"), schema("temp")]);
    let gone = pass(&i, &mut c, &ns, Some(&first)).await;
    assert!(
        matches!(gone, Err(IntroError::Meta(MetaError::Unavailable))),
        "never an empty namespace: {gone:?}"
    );

    l.attach(&two, "aux").await;
    assert!(keys(&i, &mut c).await.contains(&schema("aux")));
    let r = pass(&i, &mut c, &ns, Some(&first)).await.unwrap();
    let second = merged(&ns, Some(&first), r);
    assert_eq!(tables(&second), ["second_t"], "the new file, read again");
}

/// A busy user connection (an open transaction) never holds a listing up: the last attachments
/// read are listed; with none read yet, `main` and `temp` only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_user_connection_keeps_the_last_known_attachments() {
    let l = lite("CREATE TABLE t(a)").await;
    // ## m5-ci-7: never `aux.db`: AUX is a DOS device name, so Windows creates no such file.
    let aux = l.file("extra.db", "CREATE TABLE x(a)").await;
    l.attach(&aux, "aux").await;
    let known = SqliteIntrospector::default().with_readers(l.readers());
    let mut c = l.reader().await;
    let with_aux = vec![schema("main"), schema("temp"), schema("aux")];
    assert_eq!(keys(&known, &mut c).await, with_aux);
    assert!(!known.attachments_stale());
    l.sql("BEGIN").await;
    let started = Instant::now();
    assert_eq!(bounded(keys(&known, &mut c)).await, with_aux);
    assert!(known.attachments_stale(), "kept, but marked stale");
    let fresh = SqliteIntrospector::default().with_readers(l.readers());
    assert_eq!(
        bounded(keys(&fresh, &mut c)).await,
        vec![schema("main"), schema("temp")]
    );
    assert!(fresh.attachments_stale());
    assert!(started.elapsed() < Duration::from_secs(10), "no long wait");
    l.sql("COMMIT").await;
    assert_eq!(keys(&fresh, &mut c).await, with_aux);
    assert!(!fresh.attachments_stale(), "read again: current");
}

/// A long statement on the user's connection holds a listing up for [`USER_LIST_WAIT`] at
/// most: the list read last is listed, stale.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_run_on_the_user_connection_holds_a_listing_up_two_seconds_at_most() {
    let l = lite("CREATE TABLE t(a)").await;
    // ## m5-ci-7: never `aux.db`: AUX is a DOS device name, so Windows creates no such file.
    let aux = l.file("extra.db", "CREATE TABLE x(a)").await;
    l.attach(&aux, "aux").await;
    let known = SqliteIntrospector::default().with_readers(l.readers());
    let mut c = l.reader().await;
    let with_aux = vec![schema("main"), schema("temp"), schema("aux")];
    assert_eq!(keys(&known, &mut c).await, with_aux);
    // Another connection holds the write lock: the user's INSERT waits the driver's 5 s busy
    // timeout, running all that time.
    let mut holder = raw(&l.dir.path().join("main.db")).await;
    holder
        .batch("BEGIN IMMEDIATE; INSERT INTO t VALUES (0)")
        .await
        .unwrap();
    let user = l.user.clone();
    let long = tokio::spawn(async move { run(&user, "INSERT INTO t VALUES (1)").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = Instant::now();
    assert_eq!(bounded(keys(&known, &mut c)).await, with_aux);
    let took = started.elapsed();
    assert!(
        took >= USER_LIST_WAIT - Duration::from_millis(100) && took < Duration::from_secs(4),
        "{took:?}"
    );
    assert!(known.attachments_stale());
    holder.batch("ROLLBACK").await.unwrap();
    holder.close().await;
    let _ = long.await;
}

/// SQLite `ATTACH` is not transactional: `BEGIN; ATTACH …; ROLLBACK` leaves it attached. The
/// refresh planned for the transaction's end lists it, after the rollback too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn begin_attach_rollback_keeps_the_attachment_listed() {
    let l = Arc::new(lite("CREATE TABLE t(a)").await);
    let (hub, pc, coord, _dir) = connected_hub(&l).await;
    let x = l.file("x.db", "CREATE TABLE xt(a)").await;
    l.sql("BEGIN").await;
    let attach = format!("ATTACH {} AS x", lit(&x));
    l.sql(&attach).await;
    submit_in_tx(&pc, &coord, &[&attach]).await;
    assert!(
        !listed(&pc, "x"),
        "the user's connection was busy: not read yet"
    );
    l.sql("ROLLBACK").await;
    assert!(
        user_schemas(&l).await.contains(&"x".to_string()),
        "SQLite kept it"
    );
    let _ = bounded(coord.tx_ended(S, TxOutcome::RolledBack)).await;
    wait_for("x listed after the rollback", || listed(&pc, "x")).await;
    bounded(hub.shutdown(pid())).await;
}

/// `BEGIN; DETACH …; ROLLBACK` leaves it detached: the end's refresh drops it from the list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn begin_detach_rollback_keeps_it_detached() {
    let l = Arc::new(lite("CREATE TABLE t(a)").await);
    let x = l.file("x.db", "CREATE TABLE xt(a)").await;
    l.attach(&x, "x").await;
    let (hub, pc, coord, _dir) = connected_hub(&l).await;
    wait_for("x listed", || listed(&pc, "x")).await;
    l.sql("BEGIN").await;
    l.sql("DETACH x").await;
    submit_in_tx(&pc, &coord, &["DETACH x"]).await;
    assert!(
        listed(&pc, "x"),
        "the user's connection was busy: the list read last"
    );
    l.sql("ROLLBACK").await;
    assert!(
        !user_schemas(&l).await.contains(&"x".to_string()),
        "SQLite kept it detached"
    );
    let _ = bounded(coord.tx_ended(S, TxOutcome::RolledBack)).await;
    wait_for("x gone after the rollback", || !listed(&pc, "x")).await;
    bounded(hub.shutdown(pid())).await;
}

/// `DETACH x; ATTACH 'other' AS x` inside a transaction (rolled back): the loaded `x` is read
/// again from the other file at the transaction's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detach_and_reattach_in_a_transaction_reads_the_other_file() {
    let l = Arc::new(lite("CREATE TABLE t(a)").await);
    let one = l.file("one.db", "CREATE TABLE first_t(a)").await;
    let two = l.file("two.db", "CREATE TABLE second_t(a)").await;
    l.attach(&one, "x").await;
    let (hub, pc, coord, _dir) = connected_hub(&l).await;
    wait_for("x listed", || listed(&pc, "x")).await;
    let _ = bounded(pc.handle.expand(schema("x"))).await;
    wait_for("x loaded", || tables_of(&pc, "x") == ["first_t"]).await;
    l.sql("BEGIN").await;
    l.sql("DETACH x").await;
    let attach = format!("ATTACH {} AS x", lit(&two));
    l.sql(&attach).await;
    submit_in_tx(&pc, &coord, &["DETACH x", &attach]).await;
    l.sql("ROLLBACK").await;
    let _ = bounded(coord.tx_ended(S, TxOutcome::RolledBack)).await;
    wait_for("x read from the other file", || {
        tables_of(&pc, "x") == ["second_t"]
    })
    .await;
    bounded(hub.shutdown(pid())).await;
}

/// Attached schemas are session-scoped (alg/02 edge 8): a `DETACH` announces no drop, the cache
/// never holds one, and a restart from the cache lists none and announces no drop after the
/// reconnect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attached_schemas_are_never_cached_nor_announced_dropped() {
    let l = Arc::new(lite("CREATE TABLE t(a)").await);
    let (hub, pc, _coord, dir) = connected_hub(&l).await;
    assert!(
        matches!(pc.cache, CacheMode::Persistent { .. }),
        "{:?}",
        pc.cache
    );
    let arsiv = l.file("arsiv.db", "CREATE TABLE orders(id)").await;
    l.attach(&arsiv, "arsiv").await;
    let _ = bounded(pc.handle.refresh(Target::ScopeRefresh, Trigger::Background)).await;
    let _ = bounded(pc.handle.expand(schema("arsiv"))).await;
    wait_for("arsiv loaded", || tables_of(&pc, "arsiv") == ["orders"]).await;
    let mut events = pc.handle.events();
    l.sql("DETACH arsiv").await;
    let _ = bounded(pc.handle.refresh(Target::ScopeRefresh, Trigger::Background)).await;
    wait_for("arsiv gone", || !listed(&pc, "arsiv")).await;
    assert_no_drop(&mut events);
    // Attached again and loaded when the profile's catalog is saved and closed.
    l.attach(&arsiv, "arsiv").await;
    let _ = bounded(pc.handle.refresh(Target::ScopeRefresh, Trigger::Background)).await;
    let _ = bounded(pc.handle.expand(schema("arsiv"))).await;
    wait_for("arsiv loaded again", || {
        tables_of(&pc, "arsiv") == ["orders"]
    })
    .await;
    wait_for("main loaded", || {
        pc.catalog
            .current()
            .namespaces
            .contains_key(&schema("main"))
    })
    .await;
    bounded(hub.shutdown(pid())).await;
    drop(hub);
    // The restart: a new connection has no attachment.
    l.sql("DETACH arsiv").await;
    let hub = new_hub(&l, &dir);
    let pc = bounded(hub.ensure(Arc::new(l.profile.clone())))
        .await
        .expect("a catalog");
    let cached = pc.catalog.current();
    assert!(
        cached.namespaces.contains_key(&schema("main")),
        "main is cached"
    );
    assert!(!listed(&pc, "arsiv"), "never shown from the cache");
    let mut events = pc.handle.events();
    let _ = bounded(pc.handle.on_connect()).await;
    wait_for("the schemas listed", || listed(&pc, "temp")).await;
    assert!(!listed(&pc, "arsiv"));
    assert_no_drop(&mut events);
    bounded(hub.shutdown(pid())).await;
}

/// An in-memory attached database exists on the user's connection only: it is listed (names
/// there are not "missing"), but no reader can open it, and none is opened for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_in_memory_attached_schema_is_listed_but_never_read() {
    let l = lite("CREATE TABLE t(a)").await;
    l.sql("ATTACH ':memory:' AS mem").await;
    l.sql("CREATE TABLE mem.m(a)").await;
    let readers = l.readers();
    let i = SqliteIntrospector::default().with_readers(readers.clone());
    let mut c = l.reader().await;
    assert!(keys(&i, &mut c).await.contains(&schema("mem")));
    let opened = readers.opened.load(SeqCst);
    let got = pass(&i, &mut c, &schema("mem"), None).await;
    assert!(
        matches!(got, Err(IntroError::Meta(MetaError::Unavailable))),
        "{got:?}"
    );
    assert!(
        readers.opened.load(SeqCst) <= opened + 1,
        "at most the user's connection to look the file up; no reader for it"
    );
    assert_eq!(readers.opened.load(SeqCst), readers.released.load(SeqCst));
}

// ---------------------------------------------------------------------------------------------
// The path check (B26) and what errors carry

/// What a reader never attaches: no file, a URI, a share, a relative path, a missing file, a
/// folder, a dangling link; a FIFO is refused without opening it (it would hang the reader).
#[test]
fn paths_a_reader_never_attaches() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real.db");
    std::fs::write(&real, b"").unwrap();
    assert!(attachable_file(&real), "a plain local file");
    for refused in [
        PathBuf::new(),
        PathBuf::from(":memory:"),
        PathBuf::from("relative.db"),
        PathBuf::from(format!("file:{}?mode=rw", real.display())),
        PathBuf::from("//server/share/x.db"),
        PathBuf::from(r"\\server\share\x.db"),
        PathBuf::from("~other/x.db"),
        dir.path().join("missing.db"),
        dir.path().to_path_buf(),
        PathBuf::from("/dev/null"),
        PathBuf::from("/dev/zero"),
    ] {
        assert!(!attachable_file(&refused), "{}", refused.display());
    }
    // ## m5-ci-7: a DOS device name names a device on Windows, refused by its name; no such
    // file exists here on any other OS.
    for device in ["aux.db", "CON.sqlite", "nul", "com1.db", "LPT2"] {
        assert!(!attachable_file(&dir.path().join(device)), "{device}");
    }
    #[cfg(unix)]
    {
        let dangling = dir.path().join("dangling.db");
        std::os::unix::fs::symlink(dir.path().join("nowhere.db"), &dangling).unwrap();
        assert!(!attachable_file(&dangling), "a dangling link");
        let dev = dir.path().join("dev.db");
        std::os::unix::fs::symlink("/dev/null", &dev).unwrap();
        assert!(!attachable_file(&dev), "a link into /dev");
        let link = dir.path().join("link.db");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(
            attachable_file(&link),
            "a link to a plain file is that file"
        );
        let fifo = dir.path().join("fifo.db");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if made.is_ok_and(|s| s.success()) {
            let started = Instant::now();
            assert!(!attachable_file(&fifo), "a FIFO");
            assert!(started.elapsed() < Duration::from_secs(5), "never opened");
        }
    }
}

/// A file that cannot be read any more (removed after the `ATTACH`; its header written over
/// with text) fails
/// closed, and no error names the file: the path is the user's data.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn errors_never_carry_the_attached_path() {
    let l = lite("CREATE TABLE t(a)").await;
    let secret_dir = l.dir.path().join("musteri-gizli");
    std::fs::create_dir(&secret_dir).unwrap();
    let gone = file_with(&secret_dir, "gone.db", "CREATE TABLE g(a)").await;
    let junk = file_with(&secret_dir, "junk.db", "CREATE TABLE j(a)").await;
    l.attach(&gone, "gone").await;
    l.attach(&junk, "junk").await;
    // ## m5-ci-7: Windows deletes no file a connection holds open (OS error 32; the user's
    // connection holds both), so a file gone under its `ATTACH` happens on Unix only; the junk
    // is written over the header in place (no truncation, no new file), on every OS.
    let broken: &[&str] = if cfg!(windows) {
        &["junk"]
    } else {
        std::fs::remove_file(&gone).unwrap();
        &["gone", "junk"]
    };
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).open(&junk).unwrap();
        f.write_all(b"plain text, not a database file at all.......")
            .unwrap();
    }
    let i = SqliteIntrospector::default().with_readers(l.readers());
    let mut c = l.reader().await;
    keys(&i, &mut c).await;
    for &name in broken {
        let got = pass(&i, &mut c, &schema(name), None).await;
        let text = format!("{got:?}");
        assert!(got.is_err(), "{name}: {text}");
        assert!(!text.contains("musteri-gizli"), "{name}: {text}");
    }
}

/// A file the reader may not open (mode 000) passes the path check, so the reader's own
/// `ATTACH` fails, with an engine message that names the path: the error that comes back is
/// `Unavailable`, without it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreadable_attached_file_fails_without_its_path() {
    use std::os::unix::fs::PermissionsExt;
    let l = lite("CREATE TABLE t(a)").await;
    let secret_dir = l.dir.path().join("kapali-dosya");
    std::fs::create_dir(&secret_dir).unwrap();
    let locked = file_with(&secret_dir, "locked.db", "CREATE TABLE k(a)").await;
    l.attach(&locked, "locked").await;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        attachable_file(&locked),
        "a regular file: the check passes it"
    );
    let i = SqliteIntrospector::default().with_readers(l.readers());
    let mut c = l.reader().await;
    keys(&i, &mut c).await;
    let got = pass(&i, &mut c, &schema("locked"), None).await;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
    let text = format!("{got:?}");
    assert!(
        matches!(got, Err(IntroError::Meta(MetaError::Unavailable))),
        "{text}"
    );
    assert!(!text.contains("kapali-dosya"), "{text}");
}

// ---------------------------------------------------------------------------------------------
// Resolution order and the refresh after `ATTACH`/`DETACH`

fn part(s: &str) -> Vec<NamePart> {
    s.split('.')
        .map(|p| NamePart {
            text: Arc::from(p),
            quoted: false,
        })
        .collect()
}

fn found_in(l: Lookup<hacivat_meta::snapshot::ObjHandle>) -> String {
    match l {
        Lookup::Found(h) => format!("{}.{}", h.ns.key().root_name(), h.obj().name()),
        other => panic!("expected Found, got {other:?}"),
    }
}

/// The session's schema probe follows `ATTACH`/`DETACH`, and the SQLite path built from it
/// resolves an unqualified name in `temp`, then `main`, then the attached schemas in attach
/// order; an attached schema not loaded yet makes a later miss `Unknown`, never `Missing`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unqualified_names_resolve_temp_then_main_then_attached_in_attach_order() {
    let l = lite("CREATE TABLE t(a); CREATE TABLE m(a)").await;
    let b = l.file("b.db", "CREATE TABLE x(a); CREATE TABLE m(a)").await;
    let a = l.file("a.db", "CREATE TABLE x(a); CREATE TABLE y(a)").await;
    l.sql("CREATE TEMP TABLE t(a)").await;
    l.attach(&b, "b_first").await;
    l.attach(&a, "a_second").await;
    assert_eq!(l.session_path(), ["main", "temp", "b_first", "a_second"]);

    let i = SqliteIntrospector::default().with_readers(l.readers());
    let mut c = l.reader().await;
    keys(&i, &mut c).await;
    let mut loaded = Vec::new();
    for n in ["main", "b_first"] {
        let ns = schema(n);
        loaded.push(merged(
            &ns,
            None,
            pass(&i, &mut c, &ns, None).await.unwrap(),
        ));
    }
    let mut tc = l.temp_conn().await;
    loaded.push(merged(
        &schema("temp"),
        None,
        pass(&i, &mut tc, &schema("temp"), None).await.unwrap(),
    ));
    drop(tc);
    let catalog = Catalog::new(Arc::new(ServerFacts::new(
        DbmsKind::Sqlite,
        IdentCtx::new(DialectId::Sqlite),
    )));
    let mut changes = vec![CatalogChange::SetState(
        ContainerKey::schema_list(None),
        LoadState::Loaded {
            level: Level::Names,
            at: std::time::SystemTime::now(),
            watermark: Watermark::None,
            stale: false,
        },
    )];
    for ns in loaded {
        changes.push(CatalogChange::SetState(
            ContainerKey::Namespace(ns.key().clone()),
            LoadState::Loaded {
                level: Level::Structure,
                at: std::time::SystemTime::now(),
                watermark: Watermark::None,
                stale: false,
            },
        ));
        changes.push(CatalogChange::Put(Arc::new(ns)));
    }
    // `a_second` is listed, not loaded yet.
    changes.push(CatalogChange::SetState(
        ContainerKey::Namespace(schema("a_second")),
        LoadState::NotLoaded,
    ));
    catalog.publisher().unwrap().publish(changes).unwrap();
    let names: Vec<Name> = l
        .session_path()
        .iter()
        .map(|s| Name::from(s.as_str()))
        .collect();
    let v = SnapshotView::new(catalog.current()).with_search_path(SearchPath::for_sqlite(&names));
    let order: Vec<String> = v
        .search_path()
        .entries_for(KindGroup::Relations)
        .map(|e| e.ns.as_ref().unwrap().root_name().to_string())
        .collect();
    assert_eq!(order, ["temp", "main", "b_first", "a_second"]);
    assert_eq!(
        found_in(v.lookup(&part("t"), KindGroup::Relations)),
        "temp.t"
    );
    assert_eq!(
        found_in(v.lookup(&part("m"), KindGroup::Relations)),
        "main.m"
    );
    assert_eq!(
        found_in(v.lookup(&part("x"), KindGroup::Relations)),
        "b_first.x"
    );
    assert!(
        matches!(
            v.lookup(&part("y"), KindGroup::Relations),
            Lookup::Unknown(UnknownReason::NotLoaded)
        ),
        "a_second is not loaded: unknown, never missing"
    );
    assert_eq!(
        found_in(v.lookup(&part("B_FIRST.m"), KindGroup::Relations)),
        "b_first.m"
    );

    l.sql("DETACH b_first").await;
    assert_eq!(l.session_path(), ["main", "temp", "a_second"]);
}

/// `ATTACH` and `DETACH` (kind `Other`) list the schemas again and check every loaded schema
/// (a name may now point at another file), at once: neither can run inside a transaction.
#[test]
fn attach_and_detach_list_the_schemas_again_and_check_every_loaded_one() {
    let state = SessionStateAtExec {
        current: schema("main"),
        search_path: vec![schema("main")],
    };
    for sql in [
        "ATTACH 'other.db' AS other",
        "ATTACH DATABASE 'x.db' AS x",
        "DETACH other",
        "DETACH DATABASE x",
    ] {
        let ctx = ClassifyCtx::new(
            DialectCtx::new(DialectId::Sqlite, None),
            ClientFlavor::None,
            Expect::Script,
        );
        let stmts: Vec<ExecutedStmt> = classify(sql, &ctx)
            .items
            .iter()
            .map(ExecutedStmt::from_report)
            .collect();
        let p = plan_refresh_in(
            &stmts,
            &state,
            TxnState::AutoCommit,
            &IntroCaps::planned(DbmsKind::Sqlite),
            None,
        );
        assert!(p.now.contains(&Target::ScopeRefresh), "{sql}: {p:?}");
        assert!(
            p.now.iter().any(|t| matches!(t, Target::Database(_))),
            "{sql}: {p:?}"
        );
        assert!(p.pending.is_empty(), "{sql}: {p:?}");
        assert!(p.at_end.is_empty(), "autocommit: {sql}: {p:?}");
        // In a transaction: not undone by a ROLLBACK, so now, and again at the end whatever
        // the outcome; nothing waits for COMMIT.
        let t = plan_refresh_in(
            &stmts,
            &state,
            TxnState::InTransaction,
            &IntroCaps::planned(DbmsKind::Sqlite),
            None,
        );
        assert!(t.now.contains(&Target::ScopeRefresh), "{sql}: {t:?}");
        assert!(t.at_end.contains(&Target::ScopeRefresh), "{sql}: {t:?}");
        assert!(
            t.at_end.iter().any(|t| matches!(t, Target::Database(_))),
            "{sql}: {t:?}"
        );
        assert!(t.pending.is_empty(), "{sql}: {t:?}");
    }
    // Other SQLite statements of kind `Other` (no session state) keep the R-M4-42 timing.
    let ctx = ClassifyCtx::new(
        DialectCtx::new(DialectId::Sqlite, None),
        ClientFlavor::None,
        Expect::Script,
    );
    let stmts: Vec<ExecutedStmt> = classify("REINDEX", &ctx)
        .items
        .iter()
        .map(ExecutedStmt::from_report)
        .collect();
    let t = plan_refresh_in(
        &stmts,
        &state,
        TxnState::InTransaction,
        &IntroCaps::planned(DbmsKind::Sqlite),
        None,
    );
    assert!(t.at_end.is_empty() && !t.pending.is_empty(), "{t:?}");
}

// ---------------------------------------------------------------------------------------------
// Through the hub (the product's metadata source)

const S: SessionId = SessionId(49);

/// A raw read-write connection to `path` (a fixture's own, outside the manager).
async fn raw(path: &Path) -> Box<dyn hacivat_driver::RawConn> {
    let registry: DriverRegistry = hacivat_session::default_drivers();
    let driver: Arc<dyn Driver> = registry.resolve(DbmsKind::Sqlite).expect("the driver");
    driver
        .connect(DriverConnect {
            endpoint: Endpoint::File {
                path: path.to_path_buf(),
                create_if_missing: false,
                read_only: false,
            },
            tls: None,
            user: None,
            password: None,
            database: None,
            application_name: "fixture".into(),
            read_only: false,
            options: Vec::new(),
            connect_timeout: Duration::from_secs(10),
            events: Arc::new(|_| {}),
            insecure_auth: InsecureAuth::default(),
        })
        .await
        .expect("the file opens")
}

/// The schema names the user's connection reports now.
async fn user_schemas(l: &Lite) -> Vec<String> {
    run(&l.user, "SELECT name FROM pragma_database_list")
        .await
        .unwrap_or_else(|e| panic!("{:?}", e.kind))
        .rows
        .into_iter()
        .filter_map(|r| r.into_iter().next().flatten())
        .collect()
}

fn new_hub(l: &Arc<Lite>, dir: &tempfile::TempDir) -> Arc<CatalogHub> {
    CatalogHub::new(
        l.clone(),
        HubSettings {
            paths: LocalPaths::under(dir.path()),
            metadata: MetadataSettings::default(),
        },
        Arc::new(SecretStore::new(None)),
        Arc::new(hacivat_meta::system::SystemCatalogs::empty()),
    )
}

/// A hub over `l`'s manager, connected and listed, with a refresh coordinator (`always`).
async fn connected_hub(
    l: &Arc<Lite>,
) -> (
    Arc<CatalogHub>,
    ProfileCatalog,
    RefreshCoordinator,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().unwrap();
    let hub = new_hub(l, &dir);
    let pc = bounded(hub.ensure(Arc::new(l.profile.clone())))
        .await
        .expect("a catalog");
    let _ = bounded(pc.handle.on_connect()).await;
    wait_for("main listed", || listed(&pc, "main")).await;
    let coord = RefreshCoordinator::new(
        pc.handle.clone(),
        DbmsKind::Sqlite,
        RefreshAfterDdl::Always,
        tokio::runtime::Handle::current(),
    );
    (hub, pc, coord, dir)
}

/// The plan of `sqls`, run in a transaction on `main`, as the coordinator makes it.
fn in_tx(pc: &ProfileCatalog, sqls: &[&str]) -> hacivat_introspect::ddl_effects::RefreshPlan {
    let ctx = ClassifyCtx::new(
        DialectCtx::new(DialectId::Sqlite, None),
        ClientFlavor::None,
        Expect::Script,
    );
    let stmts: Vec<ExecutedStmt> = sqls
        .iter()
        .flat_map(|sql| classify(sql, &ctx).items)
        .map(|r| ExecutedStmt::from_report(&r))
        .collect();
    let state = SessionStateAtExec {
        current: schema("main"),
        search_path: vec![schema("main")],
    };
    plan_refresh_in(
        &stmts,
        &state,
        TxnState::InTransaction,
        &IntroCaps::planned(DbmsKind::Sqlite),
        Some(&pc.catalog.current()),
    )
}

/// When the schema list was read last.
fn list_read_at(pc: &ProfileCatalog) -> Option<std::time::SystemTime> {
    match pc
        .catalog
        .current()
        .states
        .get(&ContainerKey::schema_list(None))
    {
        Some(LoadState::Loaded { at, .. }) => Some(*at),
        _ => None,
    }
}

/// Submits the in-transaction plan of `sqls` and waits until its `now` part listed the schemas
/// again (its ticket also waits for passes the open transaction holds up: not awaited).
async fn submit_in_tx(pc: &ProfileCatalog, coord: &RefreshCoordinator, sqls: &[&str]) {
    let before = list_read_at(pc);
    let plan = in_tx(pc, sqls);
    assert!(!plan.at_end.is_empty(), "{plan:?}");
    drop(coord.submit(S, plan));
    wait_for("the schemas listed again", || list_read_at(pc) != before).await;
}

fn listed(pc: &ProfileCatalog, n: &str) -> bool {
    let snap = pc.catalog.current();
    snap.namespaces.contains_key(&schema(n))
        || snap
            .states
            .contains_key(&ContainerKey::Namespace(schema(n)))
}

fn tables_of(pc: &ProfileCatalog, n: &str) -> Vec<String> {
    pc.catalog
        .current()
        .namespaces
        .get(&schema(n))
        .map(|ns| tables(ns))
        .unwrap_or_default()
}

fn assert_no_drop(events: &mut tokio::sync::broadcast::Receiver<EngineEvent>) {
    while let Ok(e) = events.try_recv() {
        assert!(
            !matches!(e, EngineEvent::NamespaceDropped { .. }),
            "no drop notice: {e:?}"
        );
    }
}

async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The hub's catalog follows an `ATTACH` made after connect and its `DETACH` through the scope
/// refresh the run plans, with no reconnect; the attached schema loads its tables.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_hub_follows_attach_and_detach_without_a_reconnect() {
    let l = Arc::new(lite("CREATE TABLE t(a)").await);
    let dir = tempfile::tempdir().unwrap();
    let hub = CatalogHub::new(
        l.clone(),
        HubSettings {
            paths: LocalPaths::under(dir.path()),
            metadata: MetadataSettings::default(),
        },
        Arc::new(SecretStore::new(None)),
        Arc::new(hacivat_meta::system::SystemCatalogs::empty()),
    );
    let pc = bounded(hub.ensure(Arc::new(l.profile.clone())))
        .await
        .expect("a catalog");
    let _ = bounded(pc.handle.on_connect()).await;
    let catalog = pc.catalog.clone();
    let listed = |n: &str| {
        let snap = catalog.current();
        snap.namespaces.contains_key(&schema(n))
            || snap
                .states
                .contains_key(&ContainerKey::Namespace(schema(n)))
    };
    wait_for("main", || listed("main")).await;
    assert!(!listed("arsiv"));

    let arsiv = l.file("arsiv.db", "CREATE TABLE orders(id)").await;
    l.attach(&arsiv, "arsiv").await;
    let _ = bounded(pc.handle.refresh(Target::ScopeRefresh, Trigger::Background)).await;
    wait_for("arsiv listed", || listed("arsiv")).await;
    let _ = bounded(pc.handle.expand(schema("arsiv"))).await;
    wait_for("arsiv loaded", || {
        catalog
            .current()
            .namespaces
            .get(&schema("arsiv"))
            .is_some_and(|ns| tables(ns) == ["orders"])
    })
    .await;

    l.sql("DETACH arsiv").await;
    let _ = bounded(pc.handle.refresh(Target::ScopeRefresh, Trigger::Background)).await;
    wait_for("arsiv gone", || !listed("arsiv")).await;
    assert!(listed("main"));
    bounded(hub.shutdown(pid())).await;
}
