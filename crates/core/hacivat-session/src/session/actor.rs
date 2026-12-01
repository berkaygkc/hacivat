//! The session actor (HV-SESS-01; Task 7): one Tokio task per connection that owns the
//! `LiveConnection`, runs requests one at a time from a FIFO queue, and publishes a `watch` of
//! [`SessionSnapshot`] (its generation bumps on every change) and a `broadcast` of
//! [`SessionEvent`].
//!
//! - While a request runs the actor still reads commands: new requests queue, a cancel climbs
//!   the ladder (`cancel`), a close waits for the request to end.
//! - A panic in the driver call is caught: the session becomes `Broken(Internal)`, its
//!   connection is discarded, and the panic message (never the SQL) is logged. Other sessions
//!   have their own tasks and are unaffected.
//! - A broken session is never reused: every later request is answered `NotConnected`.
//! - Spawning runs neither the environment plan nor a schema probe (Q27): connect already set
//!   the identity and read-only. The one exception is MySQL's `SET autocommit = 0` for a
//!   read-write session that starts Manual, so the server never autocommits under a Manual
//!   badge.
//! - A read-only session is always Auto (Q14) and runs every statement through
//!   `readonly::run_guarded`, which replays the environment plan after its reset (Q15).
//!
//! M2b Task 17 (`// ## m2b-t17-liveness` blocks):
//! - **Liveness** (HV-CONN-04, B18). A session spawned with a [`LivenessPolicy`] ticks its
//!   [`Supervisor`] on a 1 s `interval` (`MissedTickBehavior::Skip`) while it is idle. A `Ping`
//!   is `RawConn::ping` within `LivenessPolicy::ping_timeout`, still serving commands (a close
//!   aborts it); a `Suspect` ticks again at once; `Disconnect` closes the session gracefully
//!   (`Disconnected`); `IdleTransaction` emits `SessionEvent::IdleTransaction`. A user request
//!   (a user statement, a transaction command, a schema switch) is activity; pings, internal
//!   statements and resets are not.
//! - **Recovery** (HV-CONN-05, B19). When the connection is lost with a recovery case
//!   (`is_recovery_case`) and the session has `SessionHooks::reconnect`:
//!   - a loss is an I/O, protocol, timeout or TLS failure, or a server error that ends the
//!     connection (`server.shutdown`, `server.starting`, MySQL's server-gone codes; fix round
//!     2, I6);
//!   - with a transaction open by the last status seen before the loss (never the status a
//!     driver reports after it; fix rounds 2 and 3, C2 and R4), or the request in flight
//!     possibly opening one (a `BEGIN`, `START`, `XA` or `SET autocommit` in it, a user
//!     statement of a Manual session), or the user's own MySQL `autocommit = 0` in force (I8),
//!     nothing is replayed (fix round 1, C1): the session emits `SessionEvent::Lost` and breaks
//!     (the profile is `Lost`, with Retry);
//!   - otherwise (an idle session) it is not broken: it publishes `Connecting` (so it keeps
//!     its budget permit, T15 carry-in), notes what the loss took (`lost_state`), answers the
//!     request that was running (a user statement `ConnectionLost { outcome_unknown: true }`,
//!     never re-run; an internal idempotent one is re-queued once at the head) and the queued
//!     ones that never ran (`ConnectionLost { outcome_unknown: false }`; internal idempotent
//!     ones stay queued), and calls the reconnector once (it runs the backoff);
//!   - while it recovers, every request is answered `ConnectionLost { outcome_unknown: false
//!     }` at once (only internal idempotent reads wait), so nothing sent for the lost
//!     connection runs on the new one (C1), and a close ends the session at once;
//!   - on success the connection is replaced in place and the environment plan replayed
//!     (identity, read-only setup, last schema; MySQL's `autocommit = 0` when Manual), within
//!     the profile's connect timeout and still serving commands; a replay failure continues the
//!     same backoff (I1). Mode and isolation are kept, and the session emits
//!     `SessionEvent::Lost`, publishes `Idle`, then emits `SessionEvent::Reconnected`. A failed
//!     reconnect breaks the session with its class.
//! - The supervisor's idle disconnect emits `SessionEvent::IdleDisconnected` before the session
//!   publishes `Disconnected`.
//!
//! M3a Task 18 (`// ## m3a-t18-session-run` blocks; ADR 0004 `m3a-t18`):
//! - **Runs and cursors.** `handle` serves `Run` (`run.rs`) and the cursor requests
//!   (`cursor.rs`). The session holds at most one cursor (`Core::cursor`: a suspended typed
//!   query), and **releases it before any other request runs**, before it closes, and when
//!   its idle bound runs out (the third branch of the idle `select!`). A lost connection
//!   closes the cursor's result with its rows kept.
//! - **Chunk steps.** A streaming request yields after every chunk; the command branch then
//!   reads every command already sent, so a cancel is seen within one chunk.
//! - **Stop fetching.** A cancel of a typed request sets its stop signal instead of sending
//!   the server cancel (the `cancel` module docs).
//! - **Coalescing.** Fetches of one result queued one behind the other run as one
//!   (`Ctl::coalesce`); a command read ahead for that is held for its turn (`Ctl::held`).
//! - **Whose transaction.** `Core::observe` sets `TxState::owner`; Hacivat's own transaction
//!   around a cursor never refuses a close and is no idle transaction of the user's.
//!
//! Follow-up F1-b (`// ## m3a-f1-followups` blocks; ADR 0004 `m3a-f1`): a session started by a
//! profile's `SessionManager` reports to the profile's [`ProfileActivity`] whenever a user
//! request starts or work ends (activity, and whether it holds a user transaction or runs a
//! user request), and leaves it when its actor ends. The default session's tick reads it, so
//! its idle disconnect waits for the profile (`liveness` module docs).
//!
//! M3b Task 12 (`// ## m3b-t12-session-carries` blocks; ADR 0004 `m3b-t12`):
//! - **After connect** a session sends what connect did not set: PostgreSQL's time zone (C11)
//!   and, on a read-write session, the profile's startup script (C3), both from the
//!   environment plan (`EnvPlan::after_connect`); a reset or reconnect sends them again with
//!   the rest of the plan. A script that is refused (an uncertain boundary) or fails breaks the
//!   session with `config.invalid` (a lost connection with its own class): a session never
//!   runs without the environment its profile asks for, and the failure is never silent. Its
//!   text is never logged. A read-only session logs one notice instead
//!   (`exec-startup-script-skipped-read-only`).
//! - **C6:** in Manual mode, when MySQL reports `autocommit` on after a request, the session
//!   follows the server to Auto (`TxChanged`, one log line), and replays no `SET autocommit =
//!   0` from then on.
//! - **C7, R-M3-73:** a session the pool starts for a console runs its own supervisor
//!   (`LivenessRole::Console`): keep-alive and its own `IdleTransaction`, never a disconnect.
//! - **C10:** a MySQL session's side connections go through `cancel::WarmSide`.
//! - **Close and break** publish the final transaction state (`Idle`, no owner, mode and
//!   isolation kept) and no cursor, with `TxChanged` when that moved; a closing rollback of the
//!   user's transaction is logged (never the SQL).

use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::task::{Context, Poll};
use std::time::{Instant, SystemTime};

use futures::FutureExt as _;
use futures::future::BoxFuture;
use hacivat_driver::{
    CancelHandle, ExecOpts, ExecSummary, Phase, RawConn, RawError, RawErrorKind, ServerMessage,
    TxStatus, carries_secret, classify,
};
use hacivat_proto::{AccessLabel, DbmsKind, ErrClass};
use tokio::runtime::Handle;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::{JoinError, JoinHandle};

use crate::pipeline::{ConnectError, LiveConnection};
use crate::profile::Profile;
use crate::session::cancel::{
    CANCEL_WAIT, SIDE_PREWARM, SLOW_CANCEL, kill_query_sql, terminate_sql,
};
// ## m3b-t12-session-carries
use crate::session::cancel::WarmSide;
use crate::session::env::{
    EnvStep, SessionZone, StartupScriptRefused, build_env_plan_with, startup_statements,
};
use crate::session::liveness::LivenessRole;
// ## m3a-t18-session-run
use crate::session::cursor::{OpenCursor, StopSignal};
// ## m4-pgcancel (named exception)
use crate::session::cursor::cancel_may_still_land;
use crate::session::{RunSpec, TxOwner};
// ## m3b-t01c-core-seams
use crate::session::run_gate::RunGate;
use crate::session::verdict::StatementClassifier;
use hacivat_results::{CloseReason, ResultId};
// ## m2b-t17-liveness
use crate::session::liveness::{LivenessAction, LivenessPolicy, Supervisor};
// ## m3a-f1-followups
use crate::session::liveness::ProfileActivity;
use crate::session::readonly::guarded;
// ## m2b-t17-liveness
use crate::session::recovery::{
    LostState, Tracked, autocommit_set, connection_ending, is_recovery_case, lost_state,
    touches_tx, track_statement,
};
use crate::session::schema::{Family, SCHEMA_PROBE_MAX_ROWS, family, first_keyword};
// ## m3a-f1-followups
use crate::session::schema::context_probe_sql;
use crate::session::{
    CancelOutcome, CancelState, ClosePolicy, CloseRefused, Command, EnvPlan, Escalation, ExecError,
    ExecErrorKind, ExecOrigin, IsolationLevel, Reply, Request, SchemaCtx, SessionEvent,
    SessionHandle, SessionId, SessionSnapshot, SessionSpec, SessionState, TxCommand, TxError,
    TxMode, TxState, begin_sql, default_mode, needs_schema_reprobe, parse_schema_probe,
    schema_probe_sql, switch_schema_sql,
};

/// Opens the side connection a cancel or a kill needs (`Department::Cancel`). Task 15's
/// implementation connects with the session overlay (Q17).
pub trait SideConnector: Send + Sync {
    fn open_side(&self) -> BoxFuture<'static, Result<LiveConnection, ConnectError>>;

    // ## m3b-t12-session-carries (C10): a MySQL session's `cancel::WarmSide` keeps one side
    // connection warm; every other connector opens one per use. The defaults do nothing.
    /// A statement has run for `SIDE_PREWARM`, or a cursor is suspended: have one ready and
    /// keep it until [`rest`](Self::rest).
    fn warm(&self) {}
    /// Nothing needs it now: close the warm connection `SIDE_KEEP` from now, unless it is used
    /// or warmed again first.
    fn rest(&self) {}
    /// The session ends or lost its connection: close the warm connection now.
    fn drop_warm(&self) {}
    /// Whether this connector keeps one warm: a kill that may not be needed then takes it
    /// only when it kills (`cursor::SideSlot`, review m3), instead of opening one ahead.
    fn keeps_warm(&self) -> bool {
        false
    }
}

/// Reconnects a lost session (Task 17); `attempt` counts from 1.
///
/// The actor calls it once per loss with `attempt` 1, synchronously before it answers the
/// request that found the loss; the future runs the whole recovery (the backoff, B19) and
/// resolves with a new connection, or with the error that ended the recovery.
pub trait Reconnector: Send + Sync {
    fn reconnect(&self, attempt: u32) -> BoxFuture<'static, Result<LiveConnection, ConnectError>>;

    // ## m2b-t17-liveness (fix round 1, I1)
    /// The connection the last `reconnect` gave failed its environment replay with `class` (a
    /// recovery case) before the session could use it. The actor calls `reconnect` again right
    /// after: that call continues this loss's backoff and give-up clock instead of starting
    /// over. The default does nothing.
    fn replay_failed(&self, _class: ErrClass) {}
}

/// What an actor may call outside itself.
#[derive(Clone)]
pub struct SessionHooks {
    pub side: Arc<dyn SideConnector>,
    /// `None`: a lost session stays lost (Task 17 supplies it).
    pub reconnect: Option<Arc<dyn Reconnector>>,
}

impl fmt::Debug for SessionHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionHooks")
            .field("reconnect", &self.reconnect.is_some())
            .finish_non_exhaustive()
    }
}

/// The next session ID.
fn next_id() -> SessionId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    SessionId(NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
}

/// How many events a slow subscriber may lag behind.
const EVENT_CAPACITY: usize = 64;

/// First keywords of transaction control: Manual mode begins nothing before them, and they are
/// not counted as statements of the open transaction.
pub(crate) const TX_CONTROL: [&str; 6] = ["BEGIN", "START", "COMMIT", "END", "ROLLBACK", "ABORT"];

// ## m3b-t11-session-runs
/// Whether a statement whose first keyword is `keyword` may run in a failed transaction (the
/// advisory check; the server decides): `ROLLBACK`, and on PostgreSQL its synonym `ABORT`
/// (R-M3-74). MySQL and SQLite have no `ABORT` statement.
pub(crate) fn ends_failed_tx(kind: DbmsKind, keyword: &str) -> bool {
    keyword == "ROLLBACK" || (keyword == "ABORT" && family(kind) == Family::Postgres)
}

/// The most requests a session queues behind the running one (C9); the next is answered
/// `ExecErrorKind::QueueFull` without being queued.
pub const QUEUE_CAP: usize = 256;

/// Starts the actor of `live` on `rt` (the module docs). The session is read-only when `spec`
/// or `profile` says so.
pub fn spawn_session(
    rt: &Handle,
    spec: SessionSpec,
    profile: Arc<Profile>,
    live: LiveConnection,
    hooks: SessionHooks,
) -> SessionHandle {
    spawn_supervised(rt, spec, profile, live, hooks, None, None, None, None)
}

// ## m2b-t17-liveness
/// [`spawn_session`] with `liveness` ticking a [`Supervisor`] (the module docs); `None` never
/// ticks. `activity` (follow-up F1-b): the profile's shared activity the session reports to.
/// `classifier` (m3b-t01c, R-M3-83): the read-only guard's classifier (`Core::step0b`);
/// `None` keeps the M2b/M3a behaviour.
/// ## m3b-t12-session-carries: `liveness` names the supervisor's role (R-M3-73), and
/// `time_zone` is the settings' zone (C11, PostgreSQL only).
#[allow(
    clippy::too_many_arguments,
    reason = "crate-private; the pool and `spawn_session` call it"
)]
pub(crate) fn spawn_supervised(
    rt: &Handle,
    spec: SessionSpec,
    profile: Arc<Profile>,
    mut live: LiveConnection,
    hooks: SessionHooks,
    liveness: Option<(LivenessPolicy, LivenessRole)>,
    activity: Option<Arc<ProfileActivity>>,
    classifier: Option<Arc<dyn StatementClassifier>>,
    time_zone: Option<Arc<SessionZone>>,
) -> SessionHandle {
    let read_only = spec.read_only || profile.read_only;
    let kind = live.raw().kind();
    // ## m3b-t12-session-carries (C10): a MySQL session keeps one side connection warm.
    let hooks = if family(kind) == Family::MySql {
        SessionHooks {
            side: Arc::new(WarmSide::new(hooks.side.clone())),
            ..hooks
        }
    } else {
        hooks
    };
    let (initial_mode, initial_isolation) = if read_only {
        (TxMode::Auto, IsolationLevel::Default)
    } else {
        // ## m3b-t19-confirm-tx (C2): a profile's Smart mode starts as Smart (`smart.rs`); it
        // started as the safer Manual until Task 19.
        let mode = profile
            .tx_mode
            .unwrap_or_else(|| default_mode(profile.environment));
        (mode, profile.isolation.unwrap_or_default())
    };
    let mut tx = TxState {
        mode: initial_mode,
        isolation: initial_isolation,
        ..TxState::default()
    };
    tx.observe(live.raw().tx_status(), false);
    let server_autocommit = live.raw().autocommit();
    let snapshot = SessionSnapshot {
        state: SessionState::Idle,
        tx: tx.clone(),
        schema: None,
        cancel: CancelState::Idle,
        read_only,
        // Review M4: the label follows the session; a read-only session is never labelled
        // read-write, whatever the connect was asked for.
        access: if read_only && live.access == AccessLabel::ReadWrite {
            AccessLabel::ReadOnlyGuarded
        } else {
            live.access
        },
        generation: 0,
        // ## m3a-t01b-seams
        cursor: None,
    };
    let id = next_id();
    // ## m4-t05-meta (named exception, ruling R-W1-9): a joinable job session (R-M4-29).
    let meta_joinable = matches!(
        spec.kind,
        crate::session::SessionKind::Job(
            _,
            crate::session::JobKind::DdlApply | crate::session::JobKind::DriftCheck
        )
    );
    // ## m3b-t01c-core-seams (P-M3b-3): shared by the control side and the running request.
    let gate = Arc::new(RunGate::default());
    let (commands, receiver) = mpsc::unbounded_channel();
    let state = Arc::new(watch::Sender::new(snapshot));
    let events = broadcast::Sender::new(EVENT_CAPACITY);
    let handle = SessionHandle {
        id,
        kind: spec.kind,
        commands,
        state: state.subscribe(),
        events: events.clone(),
        next_seq: Arc::new(AtomicU64::new(1)),
    };
    // ## m3b-t18-safe06 (named exception): the `sql_mode` this session pins (R-M3-57).
    let observed_sql_mode = crate::session::readonly::observed_sql_mode(read_only, live.raw());
    // ## m3b-t26-prod-unlock (fix round 1, A-I1): the profile's live tag, for the startup check.
    let live_env = activity.clone();
    let core = Core {
        kind,
        profile,
        read_only,
        live: Some(live),
        tx,
        schema: None,
        // ## m4b-t14-tabs (named exception, fix round 2)
        kept_schema: None,
        initial_mode,
        initial_isolation,
        broken: None,
        last_class: None,
        tracked: Tracked::default(),
        lost: None,
        autocommit_off: false,
        server_autocommit,
        // ## m3a-t18-session-run
        cursor: None,
        holder: TxOwner::User,
        side: hooks.side.clone(),
        stop: Arc::new(StopSignal::default()),
        stray_kill: false,
        // ## m3b-t01c-core-seams
        classifier,
        // ## m3b-t18-safe06 (named exception): filled from the connect's own read (R-M3-57).
        observed_sql_mode,
        ro_context: crate::session::readonly::RoContextRead::Connect,
        // ## m3b-t24-exec-ui (named exception): read at the first Run.
        run_context: crate::session::run_context::RunContext::Stale,
        context_generation: 0,
        // ## m3b-t19-confirm-tx
        table_locks: false,
        gate: gate.clone(),
        request_seq: 0,
        // ## m3b-t11-session-runs (fix round 1)
        snapshot: state.clone(),
        events: events.clone(),
        published_tx: None,
        // ## m3b-t12-session-carries
        time_zone,
        // ## m3b-t26-prod-unlock (fix round 1, A-I1)
        live_env,
        // ## m4-t05-meta (named exception)
        meta_joinable,
    };
    let ctl = Ctl {
        id,
        state: state.clone(),
        events,
        commands: receiver,
        queue: VecDeque::new(),
        hooks,
        liveness: None,
        held: None,
        // ## m3a-f1-followups
        profile: activity.map(|activity| ProfileSlot { activity, id }),
        // ## m3b-t01c-core-seams
        gate,
    };
    rt.spawn(async move {
        let mut ctl = ctl;
        // On the runtime: an interval needs its timer.
        ctl.liveness = liveness.map(|(policy, role)| Liveness::new(policy, role));
        // The driver calls have their own guard (`run_one`); this one keeps a defect in the
        // actor itself from leaving a session that claims to be usable.
        if AssertUnwindSafe(run(core, ctl))
            .catch_unwind()
            .await
            .is_err()
        {
            tracing::error!(session = id.0, "the session actor panicked");
            state.send_modify(|s| {
                s.state = SessionState::Broken(ErrClass::Internal);
                s.generation = s.generation.wrapping_add(1);
            });
        }
    });
    handle
}

// ---------------------------------------------------------------------------------------------
// The connection side: what runs one request.

/// The connection and what the session knows about it; borrowed by the running request.
pub(crate) struct Core {
    pub(crate) kind: DbmsKind,
    pub(crate) profile: Arc<Profile>,
    pub(crate) read_only: bool,
    pub(crate) live: Option<LiveConnection>,
    pub(crate) tx: TxState,
    schema: Option<SchemaCtx>,
    // ## m4b-t14-tabs (named exception, fix round 2, I-fr1-1): the last schema read, kept for
    // the next replay's plan when the probe after a reconnect could not read the new
    // connection's (`schema` is then unknown, so a script tab's Run refuses; M3's `USE`
    // restore is unchanged).
    kept_schema: Option<SchemaCtx>,
    pub(crate) initial_mode: TxMode,
    pub(crate) initial_isolation: IsolationLevel,
    /// Set once the connection must not be used again.
    pub(crate) broken: Option<ErrClass>,
    /// The class of the last driver error.
    pub(crate) last_class: Option<ErrClass>,
    // ## m2b-t17-liveness
    /// What the user's statements did since the connection was made (B19).
    pub(crate) tracked: Tracked,
    /// What the last loss took, until the reconnect reports it.
    lost: Option<LostState>,
    /// MySQL: the user's own `SET autocommit = 0` was seen (fix round 3, I8), the fallback when
    /// the driver does not report the server's flag. An "off" is kept whatever the statement's
    /// outcome (a batch's `SET` applies even when a later statement fails; fix round 4, I9).
    pub(crate) autocommit_off: bool,
    /// MySQL: the server's `SERVER_STATUS_AUTOCOMMIT` as of the last round trip, when the
    /// driver reports it (fix round 4, R5): procedures, prepared statements, variables,
    /// `init_connect` and global defaults are all seen.
    // ## m3b-t19-confirm-tx (named exception: crate-visible for `confirm::tx_open_now`, which
    // reads the server's own flag first; fix round 1, C1).
    pub(crate) server_autocommit: Option<bool>,
    // ## m3a-t18-session-run
    /// The suspended query the session holds (a console cursor). No other request runs while
    /// it is open: `handle` releases it first.
    pub(crate) cursor: Option<OpenCursor>,
    /// Who an open transaction belongs to: the user, unless Hacivat opened it itself (around a
    /// cursor, or the read-only guard's).
    pub(crate) holder: TxOwner,
    /// Side connections for the kill a MySQL result needs to close early.
    pub(crate) side: Arc<dyn SideConnector>,
    /// "Stop fetching" for the request that runs (the cancel ladder sets it).
    pub(crate) stop: Arc<StopSignal>,
    /// MySQL: a `KILL QUERY` went out for the open (or just ended) statement and no 1317
    /// answered it yet (`cursor::absorb_kill`).
    pub(crate) stray_kill: bool,
    // ## m3b-t01c-core-seams
    /// The read-only guard's classifier (R-M3-83; `step0b`, Task 18); `None`: M2b/M3a's layers
    /// only.
    pub(crate) classifier: Option<Arc<dyn StatementClassifier>>,
    /// MySQL/MariaDB read-only sessions: the `sql_mode` read once after connect, pinned after
    /// every reset (P-M3b-33; Task 18 fills it).
    pub(crate) observed_sql_mode: Option<String>,
    // ## m3b-t18-safe06 (named exception: one field; plan amendment C2(b)/I1)
    /// Which session settings the read-only guard's classifier is told
    /// (`readonly::RoContextRead`): the connect's, or ones read again after a statement that
    /// may have changed them. A reconnect starts over from the new connection's.
    pub(crate) ro_context: crate::session::readonly::RoContextRead,
    // ## m3b-t24-exec-ui (named exception: the T24 I1 ruling)
    /// What Run classifies with on a read-write session (`run_context`): the context read
    /// again after any request that may have changed it.
    pub(crate) run_context: crate::session::run_context::RunContext,
    /// Moves with every stale-marking (fix round 2): a run classified under another
    /// generation is refused, sending nothing.
    pub(crate) context_generation: u64,
    // ## m3b-t19-confirm-tx (fix round 1, m5)
    /// MySQL/MariaDB: the user's `LOCK TABLES` locks may be held (`confirm::note_table_locks`);
    /// a `START TRANSACTION` of Hacivat's would release them, so none is sent meanwhile.
    pub(crate) table_locks: bool,
    /// Where a waiting run gets its out-of-band answers (P-M3b-3; Tasks 11 and 19 wait on it).
    pub(crate) gate: Arc<RunGate>,
    /// The sequence number of the request being handled (`run_one` sets it): a waiting run's
    /// question names it (`Pending::run_seq`).
    pub(crate) request_seq: u64,
    // ## m3b-t11-session-runs (fix round 1, review I1)
    /// The session's snapshot and events, so a run that waits for an answer publishes the
    /// transaction state the question is about (`Core::publish_tx`).
    snapshot: Arc<watch::Sender<SessionSnapshot>>,
    events: broadcast::Sender<SessionEvent>,
    /// The transaction state a request published while it ran (`run_one` compares its end
    /// with it, so `TxChanged` is not sent twice for one state).
    published_tx: Option<TxState>,
    // ## m3b-t12-session-carries
    /// The settings' time zone (C11; the plan sends it on PostgreSQL only), shared by the
    /// profile's sessions: one a server refused is sent by none (review m7).
    time_zone: Option<Arc<SessionZone>>,
    // ## m3b-t26-prod-unlock (named exception, fix round 1, A-I1)
    /// The profile's shared activity, read for its live environment tag (`startup_check`):
    /// a session opened before its profile was tagged production checks its script from then
    /// on. `None` (a session spawned outside a pool): its own profile's tag alone.
    pub(crate) live_env: Option<Arc<crate::session::liveness::ProfileActivity>>,
    // ## m4-t05-meta (named exception, ruling R-W1-9)
    /// The session is a `Job(DdlApply | DriftCheck)`: a metadata read may join its transaction
    /// (R-M4-29, `Request::MetaRead`).
    pub(crate) meta_joinable: bool,
}

fn not_connected() -> ExecError {
    ExecError::of(ExecErrorKind::NotConnected)
}

fn tx_error(e: TxError) -> ExecError {
    ExecError::of(ExecErrorKind::Tx(e))
}

impl Core {
    pub(crate) fn conn(&mut self) -> Result<&mut dyn RawConn, ExecError> {
        self.live
            .as_mut()
            .map(LiveConnection::raw)
            .ok_or_else(not_connected)
    }

    /// Reads the protocol's transaction status after a round trip. Nothing once the session is
    /// broken: a driver may report `Failed` for a connection it found closed, which says
    /// nothing about the transaction (Task 17 fix round 2, C2).
    pub(crate) fn observe(&mut self, statement: bool) {
        if self.broken.is_some() {
            return;
        }
        if let Some(live) = self.live.as_mut() {
            let status = live.raw().tx_status();
            let autocommit = live.raw().autocommit();
            self.tx.observe(status, statement);
            // ## m3a-t18-session-run: whose transaction it is.
            self.tx.owner = if status == TxStatus::Idle {
                TxOwner::None
            } else {
                self.holder
            };
            if autocommit.is_some() {
                self.server_autocommit = autocommit;
            }
        }
    }

    // ## m2b-t17-liveness (fix rounds 3 and 4, I8, I9, R5)
    /// Whether the user turned MySQL's `autocommit` off: then every statement runs in an
    /// implicit transaction, and a reconnect would silently turn it back on. The server's flag
    /// decides when the driver reports it, else the statements seen. Never in the app's own
    /// Manual mode, which sets it itself and replays it.
    fn users_autocommit_off(&self) -> bool {
        family(self.kind) == Family::MySql
            && self.tx.mode != TxMode::Manual
            && self.server_autocommit.map_or(self.autocommit_off, |on| !on)
    }

    // ## m3b-t11-session-runs (fix round 1, review I1)
    /// Publishes the transaction state while the request still runs (the snapshot stays
    /// `Busy`) and emits `SessionEvent::TxChanged` when it moved: a run that waits for an
    /// answer shows the transaction the question is about (the badge, the "Roll back and
    /// continue" count), and what that answer changed.
    pub(crate) fn publish_tx(&mut self) {
        let tx = self.tx.clone();
        let moved = self.snapshot.send_if_modified(|s| {
            if s.tx == tx {
                return false;
            }
            s.tx = tx.clone();
            s.generation = s.generation.wrapping_add(1);
            true
        });
        if moved {
            let _ = self.events.send(SessionEvent::TxChanged(tx.clone()));
        }
        self.published_tx = Some(tx);
    }

    /// The reply of a request without rows.
    pub(crate) fn summary(&self) -> ExecSummary {
        ExecSummary {
            tx: self.tx.status,
            ..ExecSummary::default()
        }
    }

    /// The session's current environment plan (its last schema included).
    pub(crate) fn env_plan(&self) -> EnvPlan {
        // ## m3b-t12-session-carries: with the settings' time zone (C11).
        let plan = build_env_plan_with(
            self.kind,
            &self.profile,
            self.read_only,
            // ## m4b-t14-tabs (named exception, fix round 2)
            self.schema.as_ref().or(self.kept_schema.as_ref()),
            self.time_zone.as_deref().and_then(SessionZone::usable),
        );
        // ## m3b-t18-safe06 (named exception): the observed `sql_mode` pinned (R-M3-57).
        self.pin_observed(plan)
    }

    /// Classifies a driver error; a lost connection breaks the session. `sent`: the statement
    /// may have reached the server.
    ///
    /// Task 17 fix round 2 (I6): a server error that ends the connection (`server.shutdown`,
    /// `server.starting`, `network.*` after connect; MySQL's server-gone codes) is a lost
    /// connection too, so the recovery starts on the request it answered, with the server's
    /// message kept.
    pub(crate) fn raw_error(&mut self, e: &RawError, sent: bool) -> ExecError {
        let class = classify(self.kind, Phase::PostConnect, e).class;
        self.last_class = Some(class);
        let kind = match &e.kind {
            RawErrorKind::Cancelled => ExecErrorKind::Cancelled,
            RawErrorKind::Db => match connection_ending(self.kind, e, class) {
                Some(lost) => {
                    self.last_class = Some(lost);
                    self.broken.get_or_insert(lost);
                    ExecErrorKind::ConnectionLost {
                        outcome_unknown: sent,
                    }
                }
                None => ExecErrorKind::Db,
            },
            RawErrorKind::Io(_)
            | RawErrorKind::Protocol
            | RawErrorKind::Timeout
            | RawErrorKind::Tls(_) => {
                self.broken.get_or_insert(class);
                ExecErrorKind::ConnectionLost {
                    outcome_unknown: sent,
                }
            }
            _ => ExecErrorKind::Internal,
        };
        ExecError {
            kind,
            server: e.server.clone(),
        }
    }

    /// Runs one trusted control statement.
    pub(crate) async fn control(&mut self, sql: &str) -> Result<(), ExecError> {
        let failed_before = self.tx.status == TxStatus::Failed;
        let ran = self.conn()?.batch(sql).await;
        // The error first: a lost connection's status is never read (C2).
        let ran = ran.map_err(|e| self.raw_error(&e, true));
        self.observe(false);
        // ## m4b-demofix-10 fix round 1 (I1)
        self.note_end_statement(sql, ran.is_ok(), failed_before);
        ran
    }

    // ## m4b-demofix-10 fix round 1 (I1)
    /// After `sql` ran (`ok`) and its status was observed: an end of transaction completed, so
    /// whatever it left open (`AND CHAIN`) is a new transaction. `failed_before`: the
    /// transaction was failed before `sql` (its end rolled it back, fix round 2, R1).
    pub(crate) fn note_end_statement(&mut self, sql: &str, ok: bool, failed_before: bool) {
        if ok && self.broken.is_none() && ends_transaction(sql, self.kind) {
            self.tx.ended_by_statement(failed_before);
        }
    }

    // ## m4b-demofix-10 fix round 1 (I3)
    /// Whether `TxCommand::RollbackFailed { serial }` names the session's transaction now: the
    /// user's, failed, under that serial.
    pub(crate) fn failed_rollback_applies(&self, serial: u64) -> bool {
        self.tx.serial == serial
            && self.tx.status == TxStatus::Failed
            && self.tx.owner == TxOwner::User
    }

    // ## m3b-t24-exec-ui (named exception: the T24 I1 ruling)
    /// [`Core::handle_request`], and the context Run classifies with: answered in the queue's
    /// order (`Request::ReadContext`), and marked stale by every request that may have changed
    /// it, before the next request is taken.
    async fn handle(&mut self, request: Request) -> Reply {
        if matches!(request, Request::ReadContext) {
            if self.live.is_none() {
                return Err(not_connected());
            }
            return self.answer_context().await;
        }
        // ## m4-t05-meta (named exception, ruling R-W1-9): a metadata read is checked and run
        // here, when it is taken: never the user-run path, never a stale context.
        if let Request::MetaRead(read) = &request {
            if self.live.is_none() {
                return Err(not_connected());
            }
            return self.meta_read(read).await;
        }
        // ## m5-t47a-explain-envelope (named exception): the explain envelope, likewise in
        // one step when it is taken.
        if let Request::Explain(envelope) = &request {
            if self.live.is_none() {
                return Err(not_connected());
            }
            return self.explain_envelope(envelope).await;
        }
        // Fix round 2: a run classified under a context generation that has moved since
        // (another console's request changed it in between) is refused, nothing sent.
        if crate::session::run_context::run_moved(&request, self.context_generation)
            && let Request::Run(spec) = &request
        {
            // Its observer hears the first unit refused, the rest skipped (as a run the queue
            // refused), so the log says why it never ran.
            let refused = ExecError::of(ExecErrorKind::ContextChanged);
            crate::session::run::report_refused(spec, &refused);
            return Err(refused);
        }
        // Fix round 2 (R1-m1): marked stale before the request runs, so a request that never
        // finishes (a panic, a deactivation) cannot leave a context it may have changed.
        if crate::session::run_context::changes_run_context(&request) {
            self.mark_context_stale();
        }
        self.handle_request(request).await
    }

    async fn handle_request(&mut self, request: Request) -> Reply {
        if self.live.is_none() {
            return Err(not_connected());
        }
        // ## m3a-t18-session-run: nothing runs on a connection a cursor holds. Every request
        // but the cursor's own releases it first (also in single-session mode, where every
        // client shares this session); a stop that came meanwhile ends the request here.
        if self.cursor.is_none() && !is_typed(&request) {
            return self.handle_plain(request).await;
        }
        let mut watch = self.watch(Some(self.stop.clone()));
        let w = &mut watch;
        let mut released = Ok(());
        // ## m4b-demofix-10 fix round 2 (m2): a keyed rollback of a transaction that is no
        // longer the failed one is refused before it releases the cursor.
        if let Request::Tx(TxCommand::RollbackFailed { serial }) = &request
            && !self.failed_rollback_applies(*serial)
        {
            return Err(tx_error(TxError::AlreadyEnded));
        }
        if self.cursor.is_some() && !is_cursor_request(&request) {
            released = self.release_cursor(self.release_reason(&request), w).await;
            if released.is_ok() && self.stop.is_requested() {
                released = Err(ExecError::of(ExecErrorKind::Cancelled));
            }
            // A cancel the release needed is settled; the request has its own.
            w.fired = false;
        }
        match request {
            // A run reports to its observer even when it cannot start.
            Request::Run(spec) => self.run(spec, released, w).await,
            Request::FetchMore { result, rows } => self.fetch_more(result, rows, w).await,
            Request::FetchAll { result } => self.fetch_all(result, w).await,
            Request::CloseCursor { result, reason } => self.close_cursor(result, reason, w).await,
            other => {
                released?;
                self.handle_plain(other).await
            }
        }
    }

    /// A request that is not a run or a cursor's, on a connection no cursor holds (M2b's
    /// requests, unchanged).
    async fn handle_plain(&mut self, request: Request) -> Reply {
        match request {
            Request::Exec { sql, opts, origin } => self.exec(&sql, opts, origin).await,
            Request::Tx(cmd) => self.tx_command(cmd).await,
            Request::SwitchSchema(name) => self.switch_schema(&name).await,
            Request::Ping => {
                let pinged = self.conn()?.ping().await;
                match pinged {
                    Ok(_) => Ok(self.summary()),
                    Err(e) => Err(self.raw_error(&e, false)),
                }
            }
            Request::Reset => {
                let reset = self.reset().await;
                // ## m2b-t17-liveness: a reset session starts with nothing to lose.
                if reset.is_ok() {
                    self.tracked = Tracked::default();
                    // `COM_RESET_CONNECTION` restores the session's `autocommit`.
                    self.autocommit_off = false;
                    // ## m3b-t19-confirm-tx: and releases table locks.
                    self.table_locks = false;
                }
                reset
            }
            // ## m3a-t01b-seams, m3a-t18-session-run: `handle` serves these (`run.rs`,
            // `cursor.rs`); reaching here is a defect, and fails closed.
            Request::Run(_)
            | Request::FetchMore { .. }
            | Request::FetchAll { .. }
            | Request::CloseCursor { .. } => Err(ExecError::of(ExecErrorKind::Internal)),
            // ## m3b-t24-exec-ui (named exception): `handle` answers it first.
            Request::ReadContext => Err(ExecError::of(ExecErrorKind::Internal)),
            // ## m4-t05-meta (named exception): `handle` answers it first.
            Request::MetaRead(_) => Err(ExecError::of(ExecErrorKind::Internal)),
            // ## m5-t47a-explain-envelope (named exception): `handle` answers it first.
            Request::Explain(_) => Err(ExecError::of(ExecErrorKind::Internal)),
        }
    }

    // ## m3a-t18-session-run
    /// Why `request` releases the open cursor: the end of the user transaction the cursor sits
    /// in (`TxEnded`), else the session being needed.
    fn release_reason(&self, request: &Request) -> CloseReason {
        let ends_tx = match request {
            Request::Tx(TxCommand::Commit | TxCommand::Rollback) => true,
            // ## m4b-demofix-10 fix round 2 (m2): only when it will run (it is refused, and
            // releases nothing, otherwise: `handle_request`).
            Request::Tx(TxCommand::RollbackFailed { serial }) => {
                self.failed_rollback_applies(*serial)
            }
            Request::Exec { sql, .. } => ends_transaction(sql, self.kind),
            Request::Run(RunSpec { units, .. }) => units
                .first()
                .is_some_and(|u| ends_transaction(&u.sql, self.kind)),
            _ => false,
        };
        let in_user_tx = self
            .cursor
            .as_ref()
            .is_some_and(|c| c.in_user_tx(self.tx.status, self.tx.owner));
        if ends_tx && in_user_tx {
            CloseReason::TxEnded
        } else {
            CloseReason::SessionNeeded
        }
    }

    async fn exec(&mut self, sql: &str, opts: ExecOpts, origin: ExecOrigin) -> Reply {
        let keyword = first_keyword(sql);
        // Advisory (first keyword only): the server refuses anyway.
        // ## m3b-t11-session-runs: `ABORT` is PostgreSQL's `ROLLBACK` (R-M3-74).
        if self.tx.status == TxStatus::Failed && !ends_failed_tx(self.kind, &keyword) {
            return Err(tx_error(TxError::FailedNeedsRollback));
        }
        let control = TX_CONTROL.contains(&keyword.as_str());
        // ## m4b-demofix-10 fix round 2 (R1)
        let failed_before = self.tx.status == TxStatus::Failed;
        // ## m3a-f1-followups (named exception, follow-up F1-c; ADR 0004 `m3a-f1`): Hacivat's
        // own SQL-context probe, by its exact constant text and internal origin, runs outside
        // the guard like the schema probe. A guard that cannot verify a server (an unanswered
        // canary) then leaves the console's context unknown instead of breaking the session at
        // every connect; user statements, and any other text, stay guarded.
        let context_probe = matches!(origin, ExecOrigin::Internal { .. })
            && context_probe_sql(self.kind) == Some(sql);
        let mut summary = if self.read_only && !context_probe {
            // ## m3b-t01c-core-seams (P-M3b-11): step 0b, the injected classifier, before the
            // guard; user statements only (internal ones are exempt, as today). A stub until
            // Task 18.
            if origin == ExecOrigin::User {
                self.step0b(sql).await?;
            }
            let replay = self.env_plan().replay();
            let kind = self.kind;
            let ran = guarded(self.conn()?, kind, sql, opts, &replay).await;
            // Task 18: a gap, a lost connection or a guard that could not finish discards the
            // connection; `run_one` closes it and reports the gap. Task 17 (C2): the discard
            // first, then `observe`, which reads no status once the session is broken (a
            // driver's status after a loss says nothing about the transaction).
            if let Some(class) = ran.discard {
                self.broken.get_or_insert(class);
            }
            self.observe(false);
            // ## m4b-demofix-10 fix round 1 (I1)
            self.note_end_statement(sql, ran.reply.is_ok(), failed_before);
            ran.reply?
        } else {
            // Hacivat's own statements never open the user's transaction (review M9).
            if origin == ExecOrigin::User
                && self.tx.mode == TxMode::Manual
                && self.tx.status == TxStatus::Idle
                && !control
            {
                for statement in self.manual_begin(&keyword) {
                    self.control(&statement).await?;
                }
            }
            // ## m3b-t19-confirm-tx (named exception, C2): a user statement of a Smart session
            // carries no verdict, so Smart opens the user's transaction before it (`smart.rs`;
            // fix round 1: never before a statement that cannot run inside one (m4), and never
            // over MySQL table locks (m5)).
            if origin == ExecOrigin::User
                && self.tx.mode == TxMode::Smart
                && !self.tx_open_now()
                && !control
                && !crate::session::smart::outside_tx_only(self.kind, sql)
            {
                if self.table_locks_block() {
                    return Err(tx_error(TxError::TableLocksHeld));
                }
                for statement in self.smart_begin(&keyword) {
                    self.control(&statement).await?;
                }
            }
            // ## m2b-t17-liveness (fix round 4, I9): a user's "autocommit off" counts whatever
            // happens next (it errs toward "off").
            if origin == ExecOrigin::User
                && family(self.kind) == Family::MySql
                && autocommit_set(sql) == Some(false)
            {
                self.autocommit_off = true;
            }
            let ran = self.conn()?.execute(sql, opts).await;
            let ran = ran.map_err(|e| self.raw_error(&e, true));
            self.observe(!control);
            // ## m4b-demofix-10 fix round 1 (I1)
            self.note_end_statement(sql, ran.is_ok(), failed_before);
            ran?
        };
        // ## m2b-t17-liveness: what a reconnect would lose (B19).
        if origin == ExecOrigin::User {
            // ## m3b-t19-confirm-tx (fix round 1, m5): the user's table locks.
            self.note_table_locks(sql, None);
            // ## m3b-t01c-core-seams (P-M3b-11): no verdict on this path.
            track_statement(&mut self.tracked, sql, None);
            if family(self.kind) == Family::MySql
                && let Some(on) = autocommit_set(sql)
            {
                self.autocommit_off = !on;
            }
        }
        if origin == ExecOrigin::User && needs_schema_reprobe(sql) {
            self.reprobe().await;
        }
        summary.tx = self.tx.status;
        Ok(summary)
    }

    /// What Manual mode sends before a statement while no transaction is open. MySQL needs
    /// nothing (`autocommit = 0` opens one); SQLite takes the write lock at once (`BEGIN
    /// IMMEDIATE`) unless the statement reads, by its first keyword.
    pub(crate) fn manual_begin(&self, keyword: &str) -> Vec<String> {
        match family(self.kind) {
            Family::MySql => Vec::new(),
            Family::Sqlite if !matches!(keyword, "SELECT" | "WITH") => {
                vec!["BEGIN IMMEDIATE".to_string()]
            }
            _ => begin_sql(self.kind, self.tx.isolation, false),
        }
    }

    /// Probes the schema context again (Q27); a failed probe keeps the last one.
    /// ## m3b-t18-safe06 (named exception, fix round 1 m3): true when the probe answered.
    pub(crate) async fn reprobe(&mut self) -> bool {
        let sql = schema_probe_sql(self.kind);
        if sql.is_empty() {
            return false;
        }
        let Ok(conn) = self.conn() else {
            return false;
        };
        // F3: the values path; the extended protocol only counts the probe's rows.
        let probed = conn
            .execute(sql, ExecOpts::values(SCHEMA_PROBE_MAX_ROWS))
            .await;
        match probed {
            Ok(answer) => {
                self.observe(false);
                let ctx = parse_schema_probe(self.kind, &answer);
                self.schema = (ctx != SchemaCtx::default()).then_some(ctx);
                // ## m4b-t14-tabs (named exception, fix round 2): what was read wins.
                self.kept_schema = None;
                true
            }
            Err(e) => {
                let e = self.raw_error(&e, false);
                self.observe(false);
                tracing::debug!(kind = ?e.kind, "the schema probe failed");
                false
            }
        }
    }

    async fn tx_command(&mut self, cmd: TxCommand) -> Reply {
        let mysql = family(self.kind) == Family::MySql;
        match cmd {
            TxCommand::SetMode(mode) => {
                if self.read_only {
                    // Q14: a read-only session is always Auto.
                    return if mode == TxMode::Auto {
                        Ok(self.summary())
                    } else {
                        Err(tx_error(TxError::Unsupported))
                    };
                }
                match mode {
                    TxMode::Manual => {
                        if self.tx.mode != TxMode::Manual && mysql {
                            self.control("SET autocommit = 0").await?;
                        }
                    }
                    // ## m3b-t19-confirm-tx (C2): Smart is accepted like Auto (`smart.rs`); it
                    // answered `NeedsClassifier` until Task 19.
                    TxMode::Auto | TxMode::Smart => {
                        if self.tx.status != TxStatus::Idle {
                            return Err(tx_error(TxError::InProgress));
                        }
                        if self.tx.mode == TxMode::Manual && mysql {
                            self.control("SET autocommit = 1").await?;
                            // Whatever the user had set is overridden now.
                            self.autocommit_off = false;
                        }
                    }
                }
                self.tx.mode = mode;
            }
            TxCommand::SetIsolation(level) => {
                if self.tx.status != TxStatus::Idle {
                    return Err(tx_error(TxError::InProgress));
                }
                self.tx.isolation = level;
            }
            TxCommand::Begin => {
                if self.read_only {
                    return Err(tx_error(TxError::Unsupported));
                }
                if self.tx.status != TxStatus::Idle {
                    return Err(tx_error(TxError::InProgress));
                }
                for statement in begin_sql(self.kind, self.tx.isolation, false) {
                    self.control(&statement).await?;
                }
            }
            // Q14: no manual transaction control on a read-only session (review M8).
            // ## m4b-demofix-10 fix round 2 (m3): the keyed rollback is guarded alike (a
            // read-only session holds no transaction of the user's anyway).
            TxCommand::Commit | TxCommand::Rollback | TxCommand::RollbackFailed { .. }
                if self.read_only =>
            {
                return Err(tx_error(TxError::Unsupported));
            }
            // ## m3a-t18-session-run (P16): a failed transaction takes only a rollback.
            // PostgreSQL answers a `COMMIT` there with a rollback, which the caller would
            // take for a commit.
            TxCommand::Commit if self.tx.status == TxStatus::Failed => {
                return Err(tx_error(TxError::FailedNeedsRollback));
            }
            TxCommand::Commit => {
                self.control("COMMIT").await?;
                self.reprobe().await;
            }
            TxCommand::Rollback => {
                self.control("ROLLBACK").await?;
                self.reprobe().await;
            }
            // ## m4b-demofix-10 fix round 1 (I3): only the failed transaction it was raised
            // for, checked now that the request is taken.
            TxCommand::RollbackFailed { serial } => {
                if !self.failed_rollback_applies(serial) {
                    return Err(tx_error(TxError::AlreadyEnded));
                }
                self.control("ROLLBACK").await?;
                self.reprobe().await;
            }
        }
        Ok(self.summary())
    }

    async fn switch_schema(&mut self, name: &str) -> Reply {
        if matches!(family(self.kind), Family::Sqlite | Family::Other) {
            return Err(tx_error(TxError::Unsupported));
        }
        let sql = switch_schema_sql(self.kind, name);
        if sql.is_empty() {
            // An empty name or a NUL: a caller's defect, never sent.
            return Err(ExecError::of(ExecErrorKind::Internal));
        }
        self.control(&sql).await?;
        // ## m3b-t18-safe06 (named exception, fix round 1 m3): a re-probe that did not read
        // the new schema leaves the read-only guard's context unknown for it.
        let probed = self.reprobe().await;
        let known = probed && self.schema.is_some();
        self.note_schema_switch(known);
        Ok(self.summary())
    }

    /// Closes the connection (its cleanup guards run); nothing when already closed.
    async fn close(&mut self) {
        // ## m3a-t18-session-run: a cursor does not outlive its connection; its rows stay.
        self.cursor_lost(CloseReason::ConnectionLost);
        // ## m3b-t12-session-carries (C10): nothing will need the warm side connection.
        self.side.drop_warm();
        if let Some(live) = self.live.take()
            && AssertUnwindSafe(live.close()).catch_unwind().await.is_err()
        {
            tracing::error!("closing a session's connection panicked");
        }
    }

    // ## m2b-t17-liveness

    /// Notes what the loss took: the transaction is gone, its mode and isolation stay (B19).
    /// `before` is the last status observed before the loss (fix rounds 2 and 3, C2 and R4): a
    /// driver's status after a loss says nothing about the transaction.
    fn note_loss(&mut self, before: TxStatus) {
        let tracked = Tracked {
            tx: before,
            ..self.tracked.clone()
        };
        self.lost = Some(lost_state(&tracked));
        self.tracked = Tracked::default();
        // ## m4b-demofix-10 fix round 2 (R1)
        self.tx = self
            .tx
            .successor(self.tx.mode, self.tx.isolation, before == TxStatus::Failed);
    }

    /// Puts a reconnect's connection in place of the lost one; its access label.
    fn install(&mut self, mut live: LiveConnection) -> AccessLabel {
        let access = if self.read_only && live.access == AccessLabel::ReadWrite {
            AccessLabel::ReadOnlyGuarded
        } else {
            live.access
        };
        let status = live.raw().tx_status();
        self.server_autocommit = live.raw().autocommit();
        self.autocommit_off = false;
        // ## m3b-t19-confirm-tx: a new connection holds no table locks.
        self.table_locks = false;
        // ## m3a-t18-session-run: a new connection has no transaction of Hacivat's, and no
        // kill is on its way to it.
        self.holder = TxOwner::User;
        self.stray_kill = false;
        // ## m3b-t18-safe06 (named exception): the new connection's own context read.
        self.ro_context = crate::session::readonly::RoContextRead::Connect;
        // ## m3b-t24-exec-ui (named exception): a new connection's context is read again.
        self.mark_context_stale();
        self.live = Some(live);
        self.broken = None;
        self.last_class = None;
        self.tx.observe(status, false);
        access
    }

    /// Replays the environment after a reconnect (B19): the plan (identity, read-only setup,
    /// the last schema), then MySQL's `autocommit = 0` for a Manual session.
    /// ## m3b-t12-session-carries (fix round 1, review I3d, m2): through `send_env`, so the
    /// script fails with `config.invalid` and is checked as at connect; `autocommit = 0` comes
    /// after the script, as at connect.
    async fn replay(&mut self) -> Result<(), ExecError> {
        let plan = self.env_plan();
        self.send_env(&plan, |_| true).await?;
        if !self.read_only && self.tx.mode == TxMode::Manual && family(self.kind) == Family::MySql {
            self.control("SET autocommit = 0").await?;
        }
        Ok(())
    }

    // ## m3b-t12-session-carries

    /// What connect did not set (C3, C11; the module docs), then a Manual MySQL session's
    /// `autocommit = 0` (after the script, as on a reconnect; fix round 1, review I3d): `Err`
    /// with the class that breaks the session. The script's text is never logged.
    async fn connect_steps(&mut self, session: SessionId) -> Result<(), ErrClass> {
        // ## m3b-t23-escalation (named exception, fix round 1, I4; carry T22 I4): a zone a
        // server refused before is not why this connect fails; `refuse` notes it again only
        // when this connect's own zone step is refused.
        self.forget_zone_refusal();
        if let Some(script) = self.profile.startup_script.as_deref() {
            if self.read_only {
                tracing::info!(
                    session = session.0,
                    notice = "exec-startup-script-skipped-read-only",
                    "a read-only session does not run the profile's startup script"
                );
            } else if startup_statements(self.kind, script) == Err(StartupScriptRefused) {
                tracing::warn!(
                    session = session.0,
                    "the profile's startup script has an uncertain statement boundary or a \
                     client command; none of it was sent and the session is closed"
                );
                return Err(ErrClass::ConfigInvalid);
            }
        }
        let plan = self.env_plan();
        let class = |core: &Core| {
            core.broken
                .or(core.last_class)
                .unwrap_or(ErrClass::Internal)
        };
        if self
            .send_env(&plan, |step| {
                matches!(step, EnvStep::TimeZone(_) | EnvStep::StartupScript(_))
            })
            .await
            .is_err()
        {
            tracing::warn!(
                session = session.0,
                class = class(self).id(),
                "the session environment failed after connect; the session is closed"
            );
            return Err(class(self));
        }
        if !self.read_only && self.tx.mode == TxMode::Manual && family(self.kind) == Family::MySql {
            self.control("SET autocommit = 0")
                .await
                .map_err(|_| class(self))?;
        }
        self.follow_autocommit(session);
        Ok(())
    }

    // ## m3b-t23-escalation (named exception, carry T22 I4)
    /// Forgets the profile's refused-zone note ([`SessionZone::clear_server_refusal`]).
    fn forget_zone_refusal(&self) {
        if let Some(zone) = &self.time_zone {
            zone.clear_server_refusal();
        }
    }

    /// Sends the steps of `plan` that `want` picks, in plan order (fix round 1, review I3).
    /// A time zone or startup-script step that fails sets `last_class` to `config.invalid`
    /// (a lost connection keeps its own class); a time zone the server refused is not sent by
    /// any session again, said once (review m7). After a script: a transaction it left open
    /// refuses the session (`config.invalid`, review I3c), and the schema is probed again, so
    /// the session shows where the server is (review I3a, I3b).
    pub(crate) async fn send_env(
        &mut self,
        plan: &EnvPlan,
        want: impl Fn(&EnvStep) -> bool,
    ) -> Result<(), ExecError> {
        let mut script_ran = false;
        for step in plan.steps.iter().filter(|step| want(step)) {
            // ## m3b-t26-prod-unlock (named exception, the T26 carry MUST 3): on a production
            // profile the script runs only harmless statements (`startup_check`); otherwise
            // none of it is sent and the session is refused (`config.invalid`), on connect,
            // reset and reconnect alike. The warning names the statement's number, never its
            // text.
            if let EnvStep::StartupScript(statements) = step
                && let Some(n) = self.refused_startup_statement(statements).await
            {
                tracing::warn!(
                    statement = n,
                    "statement {n} of the profile's startup script is not a harmless read or \
                     session setting, which a production connection requires; none of the \
                     script was sent and the session is closed"
                );
                self.last_class = Some(ErrClass::ConfigInvalid);
                return Err(ExecError::of(ExecErrorKind::Internal));
            }
            let config = matches!(step, EnvStep::TimeZone(_) | EnvStep::StartupScript(_));
            for statement in plan.step_statements(step) {
                if let Err(e) = self.control(&statement).await {
                    if config && self.broken.is_none() {
                        self.last_class = Some(ErrClass::ConfigInvalid);
                        if matches!(step, EnvStep::TimeZone(_))
                            && self.time_zone.as_ref().is_some_and(|z| z.refuse())
                        {
                            tracing::warn!(
                                setting = "ui.time_zone",
                                "the server refused the time zone setting; sessions keep the \
                                 server's zone from now on"
                            );
                        } else if matches!(step, EnvStep::StartupScript(_)) {
                            tracing::warn!(kind = ?e.kind, "the profile's startup script failed");
                        }
                    }
                    return Err(e);
                }
            }
            script_ran |= matches!(step, EnvStep::StartupScript(_));
        }
        if script_ran {
            if self.conn()?.tx_status() != TxStatus::Idle {
                tracing::warn!(
                    "the profile's startup script left a transaction open; the session is closed"
                );
                self.last_class = Some(ErrClass::ConfigInvalid);
                return Err(ExecError::of(ExecErrorKind::Internal));
            }
            self.reprobe().await;
        }
        Ok(())
    }

    /// C6: a Manual MySQL session whose server reports `autocommit` on (the user's `SET
    /// autocommit = 1`, a procedure) follows it to Auto, so the badge never claims a
    /// transaction the server will not keep; from then on nothing turns autocommit off again
    /// (a reset starts Auto too).
    fn follow_autocommit(&mut self, session: SessionId) {
        if self.read_only
            || self.tx.mode != TxMode::Manual
            || family(self.kind) != Family::MySql
            || self.server_autocommit != Some(true)
        {
            return;
        }
        self.tx.mode = TxMode::Auto;
        self.initial_mode = TxMode::Auto;
        tracing::info!(
            session = session.0,
            "the server turned autocommit on; the session follows it to Auto"
        );
    }

    /// The final transaction state of a session that closed or broke: nothing open, nobody's,
    /// its mode and isolation kept.
    fn end_tx(&mut self) -> TxState {
        // ## m4b-demofix-10 fix round 2 (R1)
        self.tx = self.tx.successor(
            self.tx.mode,
            self.tx.isolation,
            self.tx.status == TxStatus::Failed,
        );
        self.tx.clone()
    }
}

// ---------------------------------------------------------------------------------------------
// The control side: the queue, the snapshot, the events.

struct Queued {
    seq: u64,
    request: Request,
    reply: oneshot::Sender<Reply>,
    // ## m2b-t17-liveness
    /// Already re-queued once after a lost connection (B19: internal idempotent reads only).
    retried: bool,
    // ## m3a-t18-session-run
    /// The queued fetches this one took in (their rows are in `request`): each gets the same
    /// reply, and a cancel that names one of them stops the fetch.
    merged: Vec<(u64, oneshot::Sender<Reply>)>,
}

impl Queued {
    fn new(seq: u64, request: Request, reply: oneshot::Sender<Reply>) -> Queued {
        Queued {
            seq,
            request,
            reply,
            retried: false,
            merged: Vec::new(),
        }
    }
}

type CloseReply = oneshot::Sender<Result<(), CloseRefused>>;

/// What waits its turn: requests and closes, in the order they came (review M2: a close never
/// jumps ahead of a request queued before it).
// ## m3b-t01c-core-seams: `RunSpec::confirm_deadline` took `Request` past clippy's size
// threshold; a session queues a handful of jobs, so boxing each request buys nothing.
#[allow(
    clippy::large_enum_variant,
    reason = "a short per-session queue; boxing every request costs more than it saves"
)]
enum Job {
    Request(Queued),
    Close(ClosePolicy, CloseReply),
}

struct Ctl {
    id: SessionId,
    state: Arc<watch::Sender<SessionSnapshot>>,
    events: broadcast::Sender<SessionEvent>,
    commands: mpsc::UnboundedReceiver<Command>,
    queue: VecDeque<Job>,
    hooks: SessionHooks,
    // ## m2b-t17-liveness
    liveness: Option<Liveness>,
    // ## m3a-t18-session-run
    /// A command read ahead of its turn while queued fetches were gathered (`gather`): the
    /// next read takes it first, so commands keep their order.
    held: Option<Command>,
    // ## m3a-f1-followups
    /// The profile's shared activity, for a session its `SessionManager` started.
    profile: Option<ProfileSlot>,
    // ## m3b-t01c-core-seams
    /// The slot a waiting run reads its answers from (shared with `Core::gate`, P-M3b-3).
    gate: Arc<RunGate>,
}

// ## m3a-f1-followups
/// A session's place in its profile's [`ProfileActivity`]; it leaves when the actor ends,
/// however it ends.
struct ProfileSlot {
    activity: Arc<ProfileActivity>,
    id: SessionId,
}

impl Drop for ProfileSlot {
    fn drop(&mut self) {
        self.activity.leave(self.id);
    }
}

impl Ctl {
    // ## m3a-f1-followups
    /// A user request starts: activity, and the profile is held while it runs.
    fn profile_busy(&self) {
        if let Some(p) = &self.profile {
            p.activity.report(p.id, Some(clocks().0), true);
        }
    }

    // ## m3a-f1-followups
    /// Work ended: activity when it was a user request, and the profile is held while a user
    /// transaction stays open on a usable connection.
    fn profile_after(&self, core: &Core, activity: bool) {
        if let Some(p) = &self.profile {
            let held = core.live.is_some() && core.broken.is_none() && core.tx.user_open();
            p.activity.report(p.id, activity.then(|| clocks().0), held);
        }
    }
}

// ## m3a-t18-session-run
/// The next command: the one read ahead, else the channel's. `None` when every handle is gone.
async fn next_command(
    held: &mut Option<Command>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
) -> Option<Command> {
    match held.take() {
        Some(cmd) => Some(cmd),
        None => commands.recv().await,
    }
}

/// Whether `request` is a cursor's own (it never releases the open cursor: it acts on it, or
/// is a no-op when it names another result).
fn is_cursor_request(request: &Request) -> bool {
    matches!(
        request,
        Request::FetchMore { .. } | Request::FetchAll { .. } | Request::CloseCursor { .. }
    )
}

/// Whether `request` runs on the typed path, where a cancel means "stop fetching" (R-M3-16).
fn is_typed(request: &Request) -> bool {
    matches!(request, Request::Run(_)) || is_cursor_request(request)
        // ## m5-t47a-explain-envelope (named exception, fix round 4, M-b): a cancel sets the
        // stop only; the envelope fires the server cancel around its EXPLAIN alone.
        || matches!(request, Request::Explain(_))
}

/// Whether `sql` ends a transaction on `kind` (not a `ROLLBACK [WORK | TRANSACTION] TO
/// [SAVEPOINT]`).
// ## m4b-demofix-10 fix rounds 1 (I1) and 2 (R2): read from the leading keywords with every
// comment before and between them skipped (the fake driver reads them the same way).
pub(crate) fn ends_transaction(sql: &str, kind: DbmsKind) -> bool {
    let nested = family(kind) != Family::MySql;
    hacivat_driver::keywords::ends_transaction_words(&hacivat_driver::keywords::leading_words(
        sql, 4, nested,
    ))
}

/// The result a fetch request names.
fn fetch_target(request: &Request) -> Option<ResultId> {
    match request {
        Request::FetchMore { result, .. } | Request::FetchAll { result } => Some(*result),
        _ => None,
    }
}

// ## m2b-t17-liveness

/// A session's liveness: its supervisor and the interval that ticks it.
struct Liveness {
    sup: Supervisor,
    ticker: tokio::time::Interval,
}

impl Liveness {
    // ## m3b-t12-session-carries: with the supervisor's role (R-M3-73).
    fn new(policy: LivenessPolicy, role: LivenessRole) -> Liveness {
        let mut ticker = tokio::time::interval(policy.tick);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let (now, wall) = clocks();
        Liveness {
            sup: Supervisor::new(policy, now, wall).with_role(role),
            ticker,
        }
    }
}

/// Both clocks now. The monotonic one is Tokio's, so a paused test clock drives it.
fn clocks() -> (Instant, SystemTime) {
    (tokio::time::Instant::now().into_std(), SystemTime::now())
}

/// Whether `request` is the user's activity (B18): pings, internal statements and resets are
/// not. M3a: a run and fetching more are; closing a cursor is not (the idle bound sends it).
fn is_activity(request: &Request) -> bool {
    match request {
        Request::Exec { origin, .. } => *origin == ExecOrigin::User,
        Request::Tx(_) | Request::SwitchSchema(_) => true,
        // ## m3a-t01b-seams
        Request::Run(_) | Request::FetchMore { .. } | Request::FetchAll { .. } => true,
        Request::Ping | Request::Reset | Request::CloseCursor { .. } => false,
        // ## m3b-t24-exec-ui (named exception): Hacivat's own read.
        Request::ReadContext => false,
        // ## m4-t05-meta (named exception): Hacivat's own read.
        Request::MetaRead(_) => false,
        // ## m5-t47a-explain-envelope (named exception): the user asked for the plan.
        Request::Explain(_) => true,
    }
}

/// Whether `request` may run again after a reconnect (B19): an internal idempotent statement.
/// Never a run or a cursor command (fail closed: the cursor died with the connection).
fn is_retryable(request: &Request) -> bool {
    match request {
        Request::Exec { origin, .. } => *origin == ExecOrigin::Internal { idempotent: true },
        Request::Tx(_) | Request::SwitchSchema(_) | Request::Ping | Request::Reset => false,
        // ## m3a-t01b-seams
        Request::Run(_)
        | Request::FetchMore { .. }
        | Request::FetchAll { .. }
        | Request::CloseCursor { .. } => false,
        // ## m3b-t24-exec-ui (named exception): read again on the next request instead.
        Request::ReadContext => false,
        // ## m4-t05-meta (named exception): never replayed; the caller sees the loss.
        Request::MetaRead(_) => false,
        // ## m5-t47a-explain-envelope (named exception): never replayed (I-1).
        Request::Explain(_) => false,
    }
}

/// Waits for the next tick; never, without liveness.
async fn next_tick(liveness: &mut Option<Liveness>) {
    match liveness {
        Some(l) => {
            l.ticker.tick().await;
        }
        None => std::future::pending().await,
    }
}

/// How a request (or a ping) left the session.
enum Flow {
    Go,
    /// Every handle is gone, or the session closed.
    Stop,
    /// The connection was lost; the reconnect runs.
    Recover(BoxFuture<'static, Result<LiveConnection, ConnectError>>),
}

// ## m3b-t12-session-carries
/// Publishes a session's end (`state`: `Disconnected` or `Broken`): its final transaction
/// state, no cursor, no cancel; `TxChanged` when the transaction state moved.
fn publish_end(core: &mut Core, ctl: &Ctl, state: SessionState) {
    let tx = core.end_tx();
    let mut moved = false;
    ctl.state.send_modify(|s| {
        moved = s.tx != tx;
        s.state = state;
        s.cancel = CancelState::Idle;
        s.cursor = None;
        s.tx = tx.clone();
        s.generation = s.generation.wrapping_add(1);
    });
    if moved {
        ctl.emit(SessionEvent::TxChanged(tx));
    }
}

impl Ctl {
    /// Changes the snapshot and bumps its generation.
    fn publish(&self, f: impl FnOnce(&mut SessionSnapshot)) {
        self.state.send_modify(|s| {
            f(s);
            s.generation = s.generation.wrapping_add(1);
        });
    }

    fn emit(&self, event: SessionEvent) {
        // No subscriber is fine.
        let _ = self.events.send(event);
    }

    /// Answers every queued request with `kind`; queued closes keep their turn.
    fn drain(&mut self, kind: &ExecErrorKind) {
        for job in std::mem::take(&mut self.queue) {
            match job {
                Job::Request(q) => {
                    // ## m3b-t11-session-runs (ledger 318): a cancel tells a queued run's
                    // observer that its units were cancelled, not skipped.
                    if *kind == ExecErrorKind::Cancelled
                        && let Request::Run(spec) = &q.request
                    {
                        crate::session::run::report_cancelled_queued(spec);
                    }
                    let _ = q.reply.send(Err(ExecError::of(kind.clone())));
                }
                close @ Job::Close(..) => self.queue.push_back(close),
            }
        }
    }

    // ## m2b-t17-liveness
    /// The connection is lost while these wait: a request that never ran is answered
    /// `ConnectionLost { outcome_unknown: false }` (it never runs on the new connection, where
    /// the transaction it belonged to is gone), except an internal idempotent one, which waits
    /// for the reconnect. Queued closes keep their turn.
    fn drain_lost(&mut self) {
        for job in std::mem::take(&mut self.queue) {
            match job {
                Job::Request(q) if is_retryable(&q.request) => {
                    self.queue.push_back(Job::Request(q));
                }
                Job::Request(q) => {
                    let lost = ExecErrorKind::ConnectionLost {
                        outcome_unknown: false,
                    };
                    let _ = q.reply.send(Err(ExecError::of(lost)));
                }
                close @ Job::Close(..) => self.queue.push_back(close),
            }
        }
    }

    /// Work outside the idle loop ended: a user request was activity; anything else only moves
    /// the supervisor's clocks past the time it took.
    fn after_work(&mut self, activity: bool, tx: TxStatus) {
        if let Some(l) = self.liveness.as_mut() {
            let (now, wall) = clocks();
            if activity {
                let _ = l.sup.tick(now, wall, true, tx);
            } else {
                l.sup.resync(now, wall);
            }
        }
    }

    /// A command while no request runs.
    fn idle_command(&mut self, cmd: Command) {
        match cmd {
            // ## m3b-t11-session-runs (C9): at most `QUEUE_CAP` requests wait.
            Command::Submit {
                seq,
                request,
                reply,
            } => self.enqueue(Queued::new(seq, request, reply)),
            // Q18: only a running request can be cancelled.
            Command::Cancel { reply, .. } | Command::Escalate { reply, .. } => {
                let _ = reply.send(CancelOutcome::AlreadyFinished);
            }
            Command::Close { policy, reply } => self.queue.push_back(Job::Close(policy, reply)),
            // ## m3b-t01c-core-seams (P-M3b-3): answered at once, never queued.
            cmd @ (Command::Choose { .. } | Command::CommitDecision { .. }) => self.answer(cmd),
        }
    }

    // ## m3b-t11-session-runs
    /// Queues `job` behind the requests already waiting, unless [`QUEUE_CAP`] of them do (C9):
    /// then it is answered `QueueFull` and never runs. Queued closes do not count.
    fn enqueue(&mut self, job: Queued) {
        let waiting = self
            .queue
            .iter()
            .filter(|j| matches!(j, Job::Request(_)))
            .count();
        if waiting >= QUEUE_CAP {
            let full = ExecError::of(ExecErrorKind::QueueFull);
            // Fix round 1 (review m6): a refused run tells its observer too.
            if let Request::Run(spec) = &job.request {
                crate::session::run::report_refused(spec, &full);
            }
            let _ = job.reply.send(Err(full));
            return;
        }
        self.queue.push_back(Job::Request(job));
    }

    /// Whether a close waits in the queue (or was read ahead).
    fn close_queued(&self) -> bool {
        matches!(self.held, Some(Command::Close { .. }))
            || self.queue.iter().any(|j| matches!(j, Job::Close(..)))
    }

    // ## m3b-t01c-core-seams (P-M3b-3)
    /// Answers a `Choose` or `CommitDecision` through the run gate: `true` when the run it
    /// names waits for it. Never queued, so it never waits behind the request that asked.
    fn answer(&self, cmd: Command) {
        match cmd {
            Command::Choose {
                run_seq,
                question,
                choice,
                reply,
            } => {
                let _ = reply.send(self.gate.choose(run_seq, question, choice));
            }
            Command::CommitDecision {
                run_seq,
                unit,
                question,
                answer,
                reply,
            } => {
                let _ = reply.send(self.gate.commit(run_seq, unit, question, answer));
            }
            Command::Submit { .. }
            | Command::Cancel { .. }
            | Command::Escalate { .. }
            | Command::Close { .. } => {}
        }
    }

    // ## m3a-t18-session-run
    /// Moves the requests already sent into the queue, in order, up to the first command that
    /// is not a request (a cancel, a close): that one is held for the next read, so a cancel
    /// still finds its request running (Q18).
    fn gather(&mut self) {
        while self.held.is_none() {
            match self.commands.try_recv() {
                Ok(cmd @ Command::Submit { .. }) => self.idle_command(cmd),
                Ok(other) => self.held = Some(other),
                Err(_) => break,
            }
        }
    }

    /// Merges the fetches queued right behind `job` for the same result into it: two
    /// `FetchMore`s become one fetch of the sum (a `FetchAll` among them wins). Each merged
    /// request keeps its reply. A fetch behind any other request is left alone: that request
    /// releases the cursor first.
    fn coalesce(&mut self, job: &mut Queued) {
        let Some(result) = fetch_target(&job.request) else {
            return;
        };
        self.gather();
        while let Some(Job::Request(next)) = self.queue.front()
            && fetch_target(&next.request) == Some(result)
        {
            let Some(Job::Request(next)) = self.queue.pop_front() else {
                break;
            };
            job.request = match (&job.request, &next.request) {
                (Request::FetchMore { rows: a, .. }, Request::FetchMore { rows: b, .. }) => {
                    Request::FetchMore {
                        result,
                        rows: a.saturating_add(*b),
                    }
                }
                _ => Request::FetchAll { result },
            };
            job.merged.push((next.seq, next.reply));
            job.merged.extend(next.merged);
        }
    }

    /// Stops taking commands and answers everything still waiting: the session is closed.
    fn shut(&mut self) {
        self.commands.close();
        let mut held = self.held.take();
        while let Some(cmd) = held.take().or_else(|| self.commands.try_recv().ok()) {
            match cmd {
                Command::Submit { reply, .. } => {
                    let _ = reply.send(Err(not_connected()));
                }
                Command::Cancel { reply, .. } | Command::Escalate { reply, .. } => {
                    let _ = reply.send(CancelOutcome::Disconnected);
                }
                Command::Close { reply, .. } => {
                    let _ = reply.send(Ok(()));
                }
                // ## m3b-t01c-core-seams: no run waits any more.
                Command::Choose { reply, .. } | Command::CommitDecision { reply, .. } => {
                    let _ = reply.send(false);
                }
            }
        }
        for job in self.queue.drain(..) {
            match job {
                Job::Request(q) => {
                    let _ = q.reply.send(Err(not_connected()));
                }
                Job::Close(_, reply) => {
                    let _ = reply.send(Ok(()));
                }
            }
        }
    }
}

// ## m3b-t12-session-carries (fix round 1, review I2)
/// The steps after connect, as they ended: in time or not, then panicked or not.
type StepsEnded =
    Result<Result<Result<(), ErrClass>, Box<dyn Any + Send>>, tokio::time::error::Elapsed>;

/// How the steps after connect ended.
enum Started {
    Done(StepsEnded),
    Closed(CloseReply),
    Abandoned,
}

/// Sends what connect did not set (`Core::connect_steps`) like a reconnect's replay: bounded
/// by the profile's connect timeout, serving commands meanwhile (a close ends it at once; a
/// cancel finds nothing running; requests wait their turn), and `Busy` (request 0, which no
/// request has) while a time zone or a script runs. False when the actor is done (closed, or
/// every handle gone). A timeout fails closed: `config.invalid` when the time zone or a script
/// ran, else `network.timeout`.
async fn connect_steps(core: &mut Core, ctl: &mut Ctl) -> bool {
    let has_env = !core.env_plan().after_connect().is_empty();
    let manual_mysql =
        !core.read_only && core.tx.mode == TxMode::Manual && family(core.kind) == Family::MySql;
    if core.live.is_none() || !(has_env || manual_mysql || core.profile.startup_script.is_some()) {
        // ## m3b-t23-escalation (named exception, carry T22 I4): connected, nothing to send
        // (a refused zone is no longer sent): it is no longer why the profile is down.
        if core.live.is_some() {
            core.forget_zone_refusal();
        }
        return true;
    }
    let before = (core.tx.clone(), core.schema.clone());
    if has_env {
        let since = Instant::now();
        ctl.publish(|s| s.state = SessionState::Busy { req: 0, since });
    }
    let limit = std::time::Duration::from_secs(u64::from(core.profile.connect_timeout_s.max(1)));
    let id = ctl.id;
    let started = {
        let work = tokio::time::timeout(
            limit,
            AssertUnwindSafe(core.connect_steps(id)).catch_unwind(),
        );
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                done = &mut work => break Started::Done(done),
                cmd = next_command(&mut ctl.held, &mut ctl.commands) => match cmd {
                    None => break Started::Abandoned,
                    Some(Command::Close { reply, .. }) => break Started::Closed(reply),
                    Some(other) => ctl.idle_command(other),
                },
            }
        }
    };
    let class = match started {
        Started::Abandoned => {
            core.close().await;
            return false;
        }
        Started::Closed(reply) => {
            // Whatever ran is cut off with the connection.
            close_recovering(core, ctl, reply).await;
            return false;
        }
        Started::Done(Ok(Ok(Ok(())))) => None,
        Started::Done(Ok(Ok(Err(class)))) => Some(class),
        Started::Done(Ok(Err(_))) => {
            tracing::error!(session = ctl.id.0, "a driver call panicked after connect");
            Some(ErrClass::Internal)
        }
        Started::Done(Err(_)) => {
            tracing::warn!(
                session = ctl.id.0,
                "the session environment did not finish within the connect timeout; the \
                 session is closed"
            );
            Some(if has_env {
                ErrClass::ConfigInvalid
            } else {
                ErrClass::NetworkTimeout
            })
        }
    };
    if let Some(class) = class {
        break_now(core, ctl, class).await;
        return true;
    }
    // Review I3b: what the script did is what the session shows.
    if has_env {
        let (tx, schema) = (core.tx.clone(), core.schema.clone());
        ctl.publish(|s| {
            s.state = SessionState::Idle;
            s.tx = tx.clone();
            s.schema = schema.clone();
        });
        if tx != before.0 {
            ctl.emit(SessionEvent::TxChanged(tx));
        }
        if schema != before.1 {
            ctl.emit(SessionEvent::SchemaChanged(schema.unwrap_or_default()));
        }
    }
    true
}

/// Breaks the session now: closes the connection, answers the queued requests
/// `NotConnected` and publishes `Broken(class)`.
async fn break_now(core: &mut Core, ctl: &mut Ctl, class: ErrClass) {
    // ## m3b-t12-session-carries (fix round 1, review m6): a broken session ticks no more.
    ctl.liveness = None;
    core.broken = Some(class);
    core.close().await;
    ctl.drain(&ExecErrorKind::NotConnected);
    // ## m3b-t12-session-carries: the final transaction state with it.
    publish_end(core, ctl, SessionState::Broken(class));
}

async fn run(mut core: Core, mut ctl: Ctl) {
    // Mode enforcement, not the environment plan (Q27 clarification): a Manual MySQL session
    // must not autocommit. A driver panic here breaks the session like any other (review M5).
    // ## m3b-t12-session-carries: with the time zone and the startup script before it (C11,
    // C3), under the connect timeout and serving commands (fix round 1, review I2).
    if !connect_steps(&mut core, &mut ctl).await {
        return;
    }
    loop {
        match ctl.queue.pop_front() {
            Some(Job::Close(policy, reply)) => {
                if close(&mut core, &mut ctl, policy, reply).await {
                    return;
                }
                continue;
            }
            Some(Job::Request(mut job)) => {
                // ## m3a-t18-session-run: queued fetches of one result run as one.
                ctl.coalesce(&mut job);
                // ## m2b-t17-liveness
                let activity = is_activity(&job.request);
                // ## m3a-f1-followups
                if activity {
                    ctl.profile_busy();
                }
                let flow = run_one(&mut core, &mut ctl, job).await;
                if !follow(&mut core, &mut ctl, flow).await {
                    return;
                }
                ctl.after_work(activity, core.tx.status);
                // ## m3a-f1-followups
                ctl.profile_after(&core, activity);
                continue;
            }
            None => {}
        }
        // ## m2b-t17-liveness: commands first, so a request that comes with a tick runs.
        // ## m3a-t18-session-run: the third branch is the open cursor's idle bound (R-M3-20).
        let idle_at = core.cursor_deadline();
        tokio::select! {
            biased;
            cmd = next_command(&mut ctl.held, &mut ctl.commands) => match cmd {
                Some(cmd) => ctl.idle_command(cmd),
                // Every handle is gone.
                None => {
                    core.close().await;
                    return;
                }
            },
            () = sleep_opt(idle_at), if idle_at.is_some() => {
                let flow = release_idle(&mut core, &mut ctl).await;
                if !follow(&mut core, &mut ctl, flow).await {
                    return;
                }
                ctl.after_work(false, core.tx.status);
                // ## m3a-f1-followups
                ctl.profile_after(&core, false);
            }
            () = next_tick(&mut ctl.liveness), if ctl.liveness.is_some() => {
                let flow = on_tick(&mut core, &mut ctl).await;
                if !follow(&mut core, &mut ctl, flow).await {
                    return;
                }
                ctl.after_work(false, core.tx.status);
                // ## m3a-f1-followups
                ctl.profile_after(&core, false);
            }
        }
    }
}

// ## m2b-t17-liveness

/// Acts on how a request or a tick ended; false when the actor is done.
async fn follow(core: &mut Core, ctl: &mut Ctl, flow: Flow) -> bool {
    match flow {
        Flow::Go => true,
        Flow::Stop => false,
        Flow::Recover(reconnect) => recover(core, ctl, reconnect).await,
    }
}

/// One supervisor tick while the session is idle (the module docs).
async fn on_tick(core: &mut Core, ctl: &mut Ctl) -> Flow {
    if core.live.is_none() {
        // Broken: nothing to watch.
        return Flow::Go;
    }
    let Some(l) = ctl.liveness.as_mut() else {
        return Flow::Go;
    };
    let (now, wall) = clocks();
    // ## m3a-t18-session-run: Hacivat's own transaction around a cursor is not an idle
    // transaction of the user's (no warning for it, and it does not keep the session from
    // its idle disconnect; the close releases the cursor first).
    // ## m3b-t01c-core-seams (P-M3b-12): every owner of Hacivat's, Confirm included.
    let user_tx = if core.tx.owner.is_hacivats() {
        TxStatus::Idle
    } else {
        core.tx.status
    };
    // ## m3a-f1-followups: the profile's other sessions hold the idle disconnect off (F1-b).
    if let Some(p) = &ctl.profile {
        let (held, last) = p.activity.others(ctl.id);
        l.sup.note_profile(held, last);
    }
    let mut action = l.sup.tick(now, wall, false, user_tx);
    if action == Some(LivenessAction::Suspect) {
        // Q31: one check at once, never one per missed tick.
        tracing::debug!(
            session = ctl.id.0,
            "the clocks jumped; checking the connection"
        );
        action = l.sup.tick(now, wall, false, user_tx);
    }
    let minutes = l.sup.policy().idle_minutes();
    let timeout = l.sup.policy().ping_timeout();
    match action {
        None | Some(LivenessAction::Suspect) => Flow::Go,
        Some(LivenessAction::IdleTransaction) => {
            ctl.emit(SessionEvent::IdleTransaction { minutes });
            Flow::Go
        }
        Some(LivenessAction::Disconnect) => {
            tracing::debug!(session = ctl.id.0, "idle disconnect");
            // Before `Disconnected`: the owner tells it from any other close (review M2).
            ctl.emit(SessionEvent::IdleDisconnected);
            // Nothing is open (the supervisor never disconnects an open transaction).
            let (reply, _) = oneshot::channel();
            close(core, ctl, ClosePolicy::RollBack, reply).await;
            Flow::Stop
        }
        // ## m3a-t18-session-run: no ping while a cursor is suspended (MySQL and SQLite take
        // no command beside an open query; the cursor's idle bound ends it soon). The
        // supervisor asks again on its next tick.
        Some(LivenessAction::Ping) if core.cursor.is_some() => Flow::Go,
        Some(LivenessAction::Ping) => keepalive(core, ctl, timeout).await,
    }
}

// ## m3a-t18-session-run
/// The open cursor's idle bound ran out: releases it (`IdleTimeout`), as a request would, with
/// the driver calls guarded against a panic and a lost connection.
async fn release_idle(core: &mut Core, ctl: &mut Ctl) -> Flow {
    let tx_before = core.tx.clone();
    // The session is at work while it drains, kills and rolls back (on MySQL up to a few
    // seconds), and commands queue meanwhile: `Busy` with request 0, a number no request has
    // (they count from 1), so no cancel can name it.
    let since = Instant::now();
    ctl.publish(|s| s.state = SessionState::Busy { req: 0, since });
    let released = AssertUnwindSafe(core.release_unasked(CloseReason::IdleTimeout))
        .catch_unwind()
        .await;
    let flow = after_release(core, ctl, released).await;
    if core.tx != tx_before {
        ctl.emit(SessionEvent::TxChanged(core.tx.clone()));
    }
    // ## m3b-t12-session-carries (C10): the cursor is gone; the warm side may rest.
    core.side.rest();
    flow
}

/// Acts on a release outside a request: a gap is reported, a connection that can no longer be
/// used is closed (and recovered when the session may), else the snapshot follows.
async fn after_release(
    core: &mut Core,
    ctl: &mut Ctl,
    released: Result<Result<(), ExecError>, Box<dyn Any + Send>>,
) -> Flow {
    match released {
        Err(panic) => {
            tracing::error!(
                session = ctl.id.0,
                panic = %loggable(panic_text(panic.as_ref())),
                "a driver call panicked while a cursor was released; the session is broken"
            );
            core.broken = Some(ErrClass::Internal);
        }
        Ok(Err(ExecError {
            kind: ExecErrorKind::EnforcementGap(reason),
            ..
        })) => ctl.emit(SessionEvent::EnforcementGap(reason)),
        Ok(_) => {}
    }
    let Some(class) = core.broken else {
        let (tx, cursor) = (core.tx.clone(), core.cursor_badge());
        ctl.publish(|s| {
            s.state = SessionState::Idle;
            s.tx = tx;
            s.cursor = cursor;
        });
        return Flow::Go;
    };
    core.close().await;
    match begin_recovery(core, ctl, class, false) {
        Some(reconnect) => Flow::Recover(reconnect),
        None => {
            break_now(core, ctl, class).await;
            Flow::Go
        }
    }
}

/// How a keep-alive ping ended.
enum Pinged {
    Answered(Result<Result<std::time::Duration, RawError>, tokio::time::error::Elapsed>),
    /// A close came: it runs next, the ping is dropped.
    Aborted,
    Abandoned,
}

/// A keep-alive ping within `timeout`, serving commands meanwhile. A failure is a loss.
async fn keepalive(core: &mut Core, ctl: &mut Ctl, timeout: std::time::Duration) -> Flow {
    let pinged = {
        let Ok(conn) = core.conn() else {
            return Flow::Go;
        };
        let ping = tokio::time::timeout(timeout, conn.ping());
        tokio::pin!(ping);
        loop {
            tokio::select! {
                biased;
                answered = &mut ping => break Pinged::Answered(answered),
                cmd = next_command(&mut ctl.held, &mut ctl.commands) => match cmd {
                    None => break Pinged::Abandoned,
                    Some(Command::Close { policy, reply }) => {
                        ctl.queue.push_back(Job::Close(policy, reply));
                        break Pinged::Aborted;
                    }
                    Some(other) => ctl.idle_command(other),
                },
            }
        }
    };
    match pinged {
        Pinged::Abandoned => {
            core.close().await;
            Flow::Stop
        }
        Pinged::Aborted => Flow::Go,
        Pinged::Answered(Ok(Ok(_))) => {
            if let Some(l) = ctl.liveness.as_mut() {
                l.sup.note_ping(clocks().0);
            }
            Flow::Go
        }
        Pinged::Answered(answered) => {
            let class = match answered {
                Ok(Err(e)) => {
                    let _ = core.raw_error(&e, false);
                    core.broken
                        .or(core.last_class)
                        .unwrap_or(ErrClass::Internal)
                }
                _ => ErrClass::NetworkTimeout,
            };
            tracing::debug!(
                session = ctl.id.0,
                class = class.id(),
                "the keep-alive failed"
            );
            core.broken = Some(class);
            core.close().await;
            match begin_recovery(core, ctl, class, false) {
                Some(reconnect) => Flow::Recover(reconnect),
                None => {
                    break_now(core, ctl, class).await;
                    Flow::Go
                }
            }
        }
    }
}

/// Starts recovering from a loss of `class` (the module docs), when it is a recovery case, the
/// session has a reconnector and no close waits; `None` otherwise (the caller breaks the
/// session). The dead connection is already closed.
///
/// Fix round 1, C1: only an idle session reconnects. When the lost connection had a
/// transaction open (the last status observed before the loss, never one read after it; fix
/// rounds 2 and 3, C2 and R4), or the request in flight may have opened one (`tx_unknown`), or
/// the user's own MySQL `autocommit = 0` is in force (I8), nothing is replayed and nothing
/// runs on a new connection: the session tells what was lost (`SessionEvent::Lost`) and
/// returns `None`, so it breaks (`Lost` with Retry).
fn begin_recovery(
    core: &mut Core,
    ctl: &mut Ctl,
    class: ErrClass,
    tx_unknown: bool,
) -> Option<BoxFuture<'static, Result<LiveConnection, ConnectError>>> {
    // ## m3b-t12-session-carries (fix round 1, review C1): a session that cannot reconnect (a
    // console, an M2a default) and held a user transaction, or may have been opening one, or
    // ran under the user's own MySQL `autocommit = 0`, says so: its transaction is gone, and
    // never silently (its `SessionManager` relays it as `ConnectionEvent::SessionLost`).
    let Some(reconnector) = ctl.hooks.reconnect.clone() else {
        if core.tx.user_open() || tx_unknown || core.users_autocommit_off() {
            let before = core.tx.status;
            core.note_loss(before);
            let lost = core.lost.take().unwrap_or_default();
            tracing::debug!(
                session = ctl.id.0,
                class = class.id(),
                "the session ended with a user transaction open or possibly open"
            );
            ctl.emit(SessionEvent::Lost(LostState {
                open_tx: true,
                ..lost
            }));
        }
        return None;
    };
    let closing = ctl.queue.iter().any(|j| matches!(j, Job::Close(..)));
    if !is_recovery_case(class) || closing {
        return None;
    }
    // The last status observed before the loss (`observe` reads none after it; fix round 3,
    // R4): a transaction that just committed is not reported rolled back.
    let before = core.tx.status;
    core.note_loss(before);
    // I8: under the user's own `autocommit = 0` a transaction may be open whatever the status
    // says, and a reconnect would silently turn autocommit back on.
    let unknown = tx_unknown || core.users_autocommit_off();
    if unknown || core.lost.as_ref().is_some_and(|l| l.open_tx) {
        tracing::debug!(
            session = ctl.id.0,
            class = class.id(),
            "connection lost inside a transaction; not reconnecting"
        );
        let lost = core.lost.take().unwrap_or_default();
        ctl.emit(SessionEvent::Lost(LostState {
            open_tx: true,
            ..lost
        }));
        return None;
    }
    tracing::debug!(
        session = ctl.id.0,
        class = class.id(),
        "connection lost; reconnecting"
    );
    ctl.drain_lost();
    let tx = core.tx.clone();
    ctl.publish(|s| {
        s.state = SessionState::Connecting;
        s.cancel = CancelState::Idle;
        s.tx = tx;
        s.cursor = None;
    });
    // Synchronously, before the caller answers the request that found the loss: whoever sees
    // that answer already sees the reconnect under way.
    Some(reconnector.reconnect(1))
}

/// Whether `request`, lost in flight, may have opened a transaction (C1): a `BEGIN`, a
/// `START TRANSACTION` or a `SET autocommit` anywhere in it (fix round 2, R1), or any user
/// statement of a Manual session (it begins one first).
fn may_open_tx(request: &Request, mode: TxMode) -> bool {
    match request {
        Request::Tx(TxCommand::Begin) => true,
        Request::Exec {
            sql,
            origin: ExecOrigin::User,
            ..
        // ## m3b-t19-confirm-tx (named exception): Smart begins one first too (C2).
        } => mode != TxMode::Auto || touches_tx(sql),
        // ## m3a-t01b-seams (fail closed): a run may hold a user `BEGIN` unit, Hacivat's own
        // cursor transaction or a Manual session's `BEGIN`; a resumed cursor runs inside one.
        Request::Run(_) | Request::FetchMore { .. } | Request::FetchAll { .. } => true,
        _ => false,
    }
}

/// What the actor does with a command while it recovers.
enum Recovering {
    Go,
    Close(CloseReply),
    Abandoned,
}

/// A command while the session recovers (fix round 1, C1): nothing the user sends for the lost
/// connection ever runs on the new one, so every request is answered `ConnectionLost {
/// outcome_unknown: false }` (it never ran), except an internal idempotent read, which waits.
fn recovering_command(ctl: &mut Ctl, cmd: Option<Command>) -> Recovering {
    match cmd {
        None => Recovering::Abandoned,
        Some(Command::Close { reply, .. }) => Recovering::Close(reply),
        Some(Command::Submit {
            seq,
            request,
            reply,
        }) if is_retryable(&request) => {
            // ## m3b-t11-session-runs (C9)
            ctl.enqueue(Queued::new(seq, request, reply));
            Recovering::Go
        }
        Some(Command::Submit { reply, .. }) => {
            let lost = ExecErrorKind::ConnectionLost {
                outcome_unknown: false,
            };
            let _ = reply.send(Err(ExecError::of(lost)));
            Recovering::Go
        }
        Some(other) => {
            ctl.idle_command(other);
            Recovering::Go
        }
    }
}

/// Ends a recovery on a close: the session is `Disconnected`.
async fn close_recovering(core: &mut Core, ctl: &mut Ctl, reply: CloseReply) {
    core.close().await;
    ctl.shut();
    // ## m3b-t12-session-carries: the final transaction state with it.
    publish_end(core, ctl, SessionState::Disconnected);
    let _ = reply.send(Ok(()));
}

/// Waits for `reconnect`, then replays the environment, serving commands all along (the module
/// docs). The replay is part of the attempt (fix round 1, I1): it is bounded by the profile's
/// connect timeout, a close ends it at once, and a failure continues the same backoff and
/// give-up clock (`Reconnector::replay_failed`). False when the actor is done (closed, or
/// every handle gone).
async fn recover(
    core: &mut Core,
    ctl: &mut Ctl,
    mut reconnect: BoxFuture<'static, Result<LiveConnection, ConnectError>>,
) -> bool {
    let limit = std::time::Duration::from_secs(u64::from(core.profile.connect_timeout_s.max(1)));
    loop {
        let landed = loop {
            tokio::select! {
                biased;
                cmd = next_command(&mut ctl.held, &mut ctl.commands) => match recovering_command(ctl, cmd) {
                    Recovering::Go => {}
                    Recovering::Close(reply) => {
                        close_recovering(core, ctl, reply).await;
                        return false;
                    }
                    Recovering::Abandoned => return false,
                },
                landed = &mut reconnect => break landed,
            }
        };
        let live = match landed {
            Ok(live) => live,
            Err(e) => {
                tracing::debug!(
                    session = ctl.id.0,
                    class = e.class.id(),
                    "the reconnect ended"
                );
                break_now(core, ctl, e.class).await;
                return true;
            }
        };
        let access = core.install(live);
        let replayed = {
            // ## m4b-t14-tabs (named exception, R-T14-2, fix round 2 I-fr1-1): the new
            // connection's database is read again as the replay's last step, inside the same
            // bound and the same Close-serving loop (a reconnect may land on an edited
            // profile's database). A probe that hangs is a replay that timed out.
            let replay = tokio::time::timeout(limit, async {
                core.replay().await?;
                Ok::<bool, ExecError>(core.reprobe().await)
            });
            tokio::pin!(replay);
            loop {
                tokio::select! {
                    biased;
                    cmd = next_command(&mut ctl.held, &mut ctl.commands) => match recovering_command(ctl, cmd) {
                        Recovering::Go => {}
                        Recovering::Close(reply) => break Err(Some(reply)),
                        Recovering::Abandoned => break Err(None),
                    },
                    replayed = &mut replay => break Ok(replayed),
                }
            }
        };
        let failed = match replayed {
            Err(Some(reply)) => {
                close_recovering(core, ctl, reply).await;
                return false;
            }
            Err(None) => {
                core.close().await;
                return false;
            }
            // ## m4b-t14-tabs (named exception, fix round 2): a probe that read nothing on a
            // connection that still works leaves the database unknown; one that lost it is a
            // failed replay.
            Ok(Ok(Ok(probed))) => match core.broken {
                Some(class) => Some(class),
                None => {
                    if !probed && core.schema.is_some() {
                        core.kept_schema = core.schema.take();
                    }
                    None
                }
            },
            Ok(Ok(Err(e))) => {
                tracing::debug!(session = ctl.id.0, kind = ?e.kind, "the replay failed");
                Some(
                    core.broken
                        .or(core.last_class)
                        .unwrap_or(ErrClass::Internal),
                )
            }
            Ok(Err(_)) => {
                tracing::debug!(session = ctl.id.0, "the replay timed out");
                Some(ErrClass::NetworkTimeout)
            }
        };
        if let Some(class) = failed {
            // ## m4b-t14-tabs (named exception, fix round 2): until a probe reads it, the
            // database is unknown (the last one stays for the next replay's plan).
            if core.schema.is_some() {
                core.kept_schema = core.schema.take();
                ctl.publish(|s| s.schema = None);
            }
            core.close().await;
            if is_recovery_case(class)
                && let Some(reconnector) = ctl.hooks.reconnect.clone()
            {
                reconnector.replay_failed(class);
                reconnect = reconnector.reconnect(1);
                continue;
            }
            break_now(core, ctl, class).await;
            return true;
        }
        let lost = core.lost.take().unwrap_or_default();
        ctl.emit(SessionEvent::Lost(lost));
        let (tx, schema) = (core.tx.clone(), core.schema.clone());
        ctl.publish(|s| {
            s.state = SessionState::Idle;
            s.cancel = CancelState::Idle;
            s.tx = tx;
            s.schema = schema;
            s.access = access;
        });
        ctl.emit(SessionEvent::Reconnected);
        if let Some(l) = ctl.liveness.as_mut() {
            // A fresh connection: the next keep-alive is a full period away.
            l.sup.note_ping(clocks().0);
        }
        return true;
    }
}

/// Closes the session by `policy`; false when it refused (an open transaction).
async fn close(core: &mut Core, ctl: &mut Ctl, policy: ClosePolicy, reply: CloseReply) -> bool {
    // ## m3a-t18-session-run: Hacivat's own transaction around a cursor (or the guard's) is
    // not the user's, so it never refuses a close; a refused close leaves the cursor as it is.
    // ## m3b-t01c-core-seams (P-M3b-12): every owner of Hacivat's, Confirm included.
    let users = core.tx.status != TxStatus::Idle && !core.tx.owner.is_hacivats();
    if core.live.is_some() && users && policy == ClosePolicy::RefuseIfOpenTx {
        let _ = reply.send(Err(CloseRefused::OpenTransaction));
        return false;
    }
    if core.live.is_some() && core.cursor.is_some() {
        // The cursor goes first (its query closed, Hacivat's transaction ended), its rows stay.
        let released = AssertUnwindSafe(core.release_closing())
            .catch_unwind()
            .await;
        match released {
            Err(_) => {
                tracing::error!(session = ctl.id.0, "releasing a cursor at close panicked");
                core.broken = Some(ErrClass::Internal);
            }
            Ok(Err(ExecError {
                kind: ExecErrorKind::EnforcementGap(reason),
                ..
            })) => ctl.emit(SessionEvent::EnforcementGap(reason)),
            Ok(_) => {}
        }
    }
    if core.live.is_some() && core.broken.is_none() && core.tx.status != TxStatus::Idle {
        match policy {
            ClosePolicy::RefuseIfOpenTx => {
                let _ = reply.send(Err(CloseRefused::OpenTransaction));
                return false;
            }
            ClosePolicy::RollBack => {
                // ## m3b-t12-session-carries: never silent. The snapshot showed the open
                // transaction up to here; the end below publishes it gone.
                if core.tx.user_open() {
                    tracing::info!(
                        session = ctl.id.0,
                        statements = core.tx.statements,
                        "closing the session rolls back its open transaction"
                    );
                }
                if let Err(e) = core.control("ROLLBACK").await {
                    tracing::debug!(kind = ?e.kind, "the closing rollback failed");
                }
            }
        }
    }
    ctl.shut();
    core.close().await;
    // ## m3b-t12-session-carries: the final transaction state with it.
    publish_end(core, ctl, SessionState::Disconnected);
    let _ = reply.send(Ok(()));
    true
}

/// How a running request ended.
enum Ended {
    Done(Result<Reply, Box<dyn Any + Send>>),
    /// `escalate(Deactivate)`: the request was dropped; the escalation's reply.
    Deactivated(oneshot::Sender<CancelOutcome>),
    /// Every handle is gone.
    Abandoned,
}

/// Runs one request while serving commands: `Stop` when every handle is gone, `Recover` when
/// the connection was lost and the session reconnects (Task 17).
async fn run_one(core: &mut Core, ctl: &mut Ctl, job: Queued) -> Flow {
    let Queued {
        seq,
        request,
        reply,
        retried,
        merged,
    } = job;
    // ## m3a-t18-session-run: the fetches merged into this one get its reply.
    let answer = |merged: Vec<(u64, oneshot::Sender<Reply>)>, result: &Reply| {
        for (_, reply) in merged {
            let _ = reply.send(result.clone());
        }
    };
    let Some(live) = core.live.as_mut() else {
        answer(merged, &Err(not_connected()));
        let _ = reply.send(Err(not_connected()));
        return Flow::Go;
    };
    // ## m2b-t17-liveness: an internal idempotent read may run once more after a reconnect; a
    // request that may open a transaction leaves its state unknown if it is lost (C1).
    let retry = (!retried && is_retryable(&request)).then(|| request.clone());
    let tx_unknown = !core.read_only && may_open_tx(&request, core.tx.mode);
    // Driver calls, so guarded like the request itself (review M5).
    let probed = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let raw = live.raw();
        (raw.backend_id(), raw.cancel_handle())
    }));
    let Ok((backend, handle)) = probed else {
        tracing::error!(session = ctl.id.0, req = seq, "a driver call panicked");
        break_now(core, ctl, ErrClass::Internal).await;
        answer(merged, &Err(ExecError::of(ExecErrorKind::Internal)));
        let _ = reply.send(Err(ExecError::of(ExecErrorKind::Internal)));
        return Flow::Go;
    };
    let mut ladder = Ladder::new(seq, core.kind, backend, handle, ctl.hooks.side.clone());
    // ## m3a-t18-session-run: a cancel of a typed request means "stop fetching" (R-M3-16): the
    // ladder sets the request's stop signal and the request closes its query the engine's
    // way; the server cancel goes out only for a call that is overdue. Every other request
    // keeps the M2b rung (the signal is set too, so a stop that lands while the request still
    // releases an earlier cursor ends it before its own statement).
    core.stop.reset();
    ladder.stop = Some(core.stop.clone());
    ladder.typed = is_typed(&request);
    ladder.aliases = merged.iter().map(|(seq, _)| *seq).collect();
    let since = Instant::now();
    ctl.publish(|s| s.state = SessionState::Busy { req: seq, since });
    let (tx_before, schema_before) = (core.tx.clone(), core.schema.clone());
    // ## m3b-t01c-core-seams (P-M3b-3): a question of this request names its number; none
    // outlives it.
    core.request_seq = seq;
    core.gate.withdraw();
    // ## m3b-t11-session-runs: a close already queued behind this request answers its choices
    // `Stop` (R-M3-61).
    core.gate.set_closing(ctl.close_queued());
    core.published_tx = None;
    let mut prewarm_at =
        (family(core.kind) == Family::MySql).then(|| tokio::time::Instant::now() + SIDE_PREWARM);

    let ended = {
        let work = AssertUnwindSafe(core.handle(request)).catch_unwind();
        tokio::pin!(work);
        loop {
            let deadline = ladder.next_deadline();
            let prewarm = prewarm_at;
            tokio::select! {
                // The request first: it is polled (and its statement started) before any
                // command is read, so a cancel always finds it running.
                biased;
                done = &mut work => break Ended::Done(done),
                cmd = next_command(&mut ctl.held, &mut ctl.commands) => match cmd {
                    None => break Ended::Abandoned,
                    Some(cmd) => {
                        // ## m3a-t18-session-run: every command already sent is read in
                        // this turn (a stream gives the actor one turn per chunk, R-M3-16).
                        let mut next = Some(cmd);
                        let mut deactivated = None;
                        while let Some(cmd) = next {
                            deactivated = ladder.command(ctl, cmd);
                            if deactivated.is_some() {
                                break;
                            }
                            next = ctl.commands.try_recv().ok();
                        }
                        if let Some(reply) = deactivated {
                            break Ended::Deactivated(reply);
                        }
                    }
                },
                joined = join_slot(&mut ladder.mechanism), if ladder.mechanism.is_some() => {
                    // ## m3b-t23-escalation (named exception): with the server's text.
                    ladder.mechanism_done(ctl, joined);
                }
                () = sleep_opt(prewarm), if prewarm.is_some() => {
                    prewarm_at = None;
                    ladder.prewarm();
                }
                () = sleep_opt(deadline), if deadline.is_some() => ladder.tick(ctl),
            }
        }
    };

    // ## m3b-t01c-core-seams: a question the request left (a stop, a panic, a deactivate) is
    // answered `false` from now on.
    core.gate.withdraw();
    let mut deactivated = None;
    let mut result = match ended {
        Ended::Abandoned => {
            ladder.finish(CancelOutcome::Disconnected);
            core.close().await;
            return Flow::Stop;
        }
        Ended::Done(Ok(result)) => result,
        Ended::Done(Err(panic)) => {
            tracing::error!(
                session = ctl.id.0,
                req = seq,
                panic = %loggable(panic_text(panic.as_ref())),
                "a driver call panicked; the session is broken"
            );
            core.broken = Some(ErrClass::Internal);
            Err(ExecError::of(ExecErrorKind::Internal))
        }
        Ended::Deactivated(reply) => {
            deactivated = Some(reply);
            core.broken = Some(ErrClass::Cancelled);
            ctl.drain(&ExecErrorKind::Cancelled);
            Err(ExecError::of(ExecErrorKind::Cancelled))
        }
    };
    // The server's own cancel codes, once a cancel was asked for.
    if ladder.requested()
        && let Err(e) = &mut result
        && crate::session::cancel::is_cancel_code(core.kind, e)
    {
        e.kind = ExecErrorKind::Cancelled;
    }
    if core.broken.is_none() {
        // Q18, review C1: a cancel still in flight must land before the next request starts.
        // One that has not ended after the wait is aborted, but its kill may still reach the
        // server, so the connection is never used again.
        if !ladder.settle().await {
            tracing::warn!(
                session = ctl.id.0,
                req = seq,
                "a cancel did not end in time; the session is broken"
            );
            core.broken = Some(ErrClass::Cancelled);
        }
    } else {
        ladder.abort();
    }

    // Task 18: a gap breaks the session. Task 17 fix round 4 (I10): the event goes out before
    // the session publishes `Broken`, so an owner that stops at `Broken` has already got it.
    if let Err(ExecError {
        kind: ExecErrorKind::EnforcementGap(reason),
        ..
    }) = &result
    {
        ctl.emit(SessionEvent::EnforcementGap(*reason));
    }

    // ## m2b-t17-liveness: a lost connection the session recovers from (B19).
    let mut recovery = None;
    let mut reply = Some(reply);
    if let Some(class) = core.broken {
        core.close().await;
        recovery = begin_recovery(core, ctl, class, tx_unknown);
        if recovery.is_some()
            && let Some(request) = retry
            && matches!(
                &result,
                Err(e) if matches!(e.kind, ExecErrorKind::ConnectionLost { .. })
            )
            && let Some(reply) = reply.take()
        {
            // Once, at the head, after the reconnect (B19).
            ctl.queue.push_front(Job::Request(Queued {
                retried: true,
                ..Queued::new(seq, request, reply)
            }));
        }
    }
    // ## m3b-t12-session-carries (C6): a Manual MySQL session follows the server's autocommit.
    // `TxChanged` below carries the new mode.
    if recovery.is_none() && core.broken.is_none() {
        core.follow_autocommit(ctl.id);
    }
    // ## m3b-t12-session-carries (C10): a suspended cursor keeps the warm side connection;
    // otherwise it rests.
    if core.live.is_some() && core.cursor.is_some() {
        core.side.warm();
    } else {
        core.side.rest();
    }
    if recovery.is_some() {
        // `begin_recovery` published `Connecting`.
    } else if let Some(class) = core.broken {
        ctl.drain(&ExecErrorKind::NotConnected);
        // ## m3b-t12-session-carries: the transaction as the request left it goes out first
        // (`TxChanged` below compares against it), then the session's end.
        let (open, schema) = (core.tx.clone(), core.schema.clone());
        ctl.publish(|s| s.schema = schema);
        let shown_tx = core
            .published_tx
            .take()
            .unwrap_or_else(|| tx_before.clone());
        if open != shown_tx {
            ctl.emit(SessionEvent::TxChanged(open.clone()));
        }
        core.published_tx = Some(open);
        publish_end(core, ctl, SessionState::Broken(class));
        core.published_tx = Some(core.tx.clone());
    } else {
        // ## m3a-t18-session-run: the snapshot mirrors the open cursor.
        let cursor = core.cursor_badge();
        ctl.publish(|s| {
            s.state = SessionState::Idle;
            s.cancel = CancelState::Idle;
            s.tx = core.tx.clone();
            s.schema = core.schema.clone();
            s.cursor = cursor;
        });
    }
    // ## m3b-t11-session-runs (fix round 1): against what the request last published, if it
    // published while it ran.
    let shown_tx = core.published_tx.take().unwrap_or(tx_before);
    if core.tx != shown_tx {
        ctl.emit(SessionEvent::TxChanged(core.tx.clone()));
    }
    if core.schema != schema_before {
        ctl.emit(SessionEvent::SchemaChanged(
            core.schema.clone().unwrap_or_default(),
        ));
    }
    let outcome = match &result {
        Err(e) if e.kind == ExecErrorKind::Cancelled => CancelOutcome::Cancelled,
        // A rung was climbed and the request then failed: a terminate ends it with a lost
        // connection (review M1).
        Err(_) if ladder.requested() => CancelOutcome::Cancelled,
        _ => CancelOutcome::AlreadyFinished,
    };
    answer(merged, &result);
    if let Some(reply) = reply {
        let _ = reply.send(result);
    }
    ladder.finish(outcome);
    if let Some(reply) = deactivated {
        let _ = reply.send(CancelOutcome::Cancelled);
    }
    recovery.map_or(Flow::Go, Flow::Recover)
}

/// How much of a panic message is logged.
const PANIC_LOG_CHARS: usize = 200;

/// A panic message as logged: redacted when it looks like it carries a secret, and cut short,
/// since a driver's message may quote connection details (review M13).
fn loggable(text: &str) -> String {
    if carries_secret(text) {
        return "<redacted>".to_string();
    }
    text.chars().take(PANIC_LOG_CHARS).collect()
}

fn panic_text(p: &(dyn Any + Send)) -> &str {
    p.downcast_ref::<&'static str>()
        .copied()
        .or_else(|| p.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message")
}

/// A task that is aborted when its handle is dropped: a mechanism that is aborted takes the
/// tasks it waits for with it, so none of them is left detached (review C1).
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<T> Future for AbortOnDrop<T> {
    type Output = Result<T, JoinError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.get_mut().0).poll(cx)
    }
}

// ## m3b-t23-escalation (named exception)
/// What a cancel or kill in flight ends with: nothing, or its class and the server's own error
/// (when the statement that carried it answered one).
type Mechanism = Result<(), (ErrClass, Option<ServerMessage>)>;

/// A side statement's or a protocol cancel's error, classified, with the server's text.
fn side_failure(kind: DbmsKind, e: &RawError) -> (ErrClass, Option<ServerMessage>) {
    (
        classify(kind, Phase::PostConnect, e).class,
        e.server.clone(),
    )
}

/// Waits for the task in `slot`; never, when there is none.
async fn join_slot<T>(slot: &mut Option<JoinHandle<T>>) -> Result<T, JoinError> {
    match slot {
        Some(handle) => handle.await,
        None => std::future::pending().await,
    }
}

/// Sleeps until `at`; never, without one.
async fn sleep_opt(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

// ---------------------------------------------------------------------------------------------
// The cancel ladder of one running request (`cancel` module docs).

struct Ladder {
    seq: u64,
    kind: DbmsKind,
    backend: Option<u64>,
    handle: Option<Arc<dyn CancelHandle>>,
    side: Arc<dyn SideConnector>,
    rung: CancelState,
    /// When the first rung was asked for.
    since: Option<Instant>,
    cancel_sent: bool,
    slow_at: Option<tokio::time::Instant>,
    /// Callers waiting for the outcome, each until its deadline.
    waiters: Vec<(tokio::time::Instant, oneshot::Sender<CancelOutcome>)>,
    failed: Option<ErrClass>,
    /// The cancel or kill in flight.
    // ## m3b-t23-escalation (named exception): a failure carries the server's own error.
    mechanism: Option<JoinHandle<Mechanism>>,
    // ## m3a-t18-session-run
    /// The running request's stop signal: a cancel sets it.
    stop: Option<Arc<StopSignal>>,
    /// The request runs on the typed path: a cancel only asks it to stop fetching (the
    /// request sends the server cancel itself, for a call that is overdue; R-M3-16).
    typed: bool,
    /// The sequence numbers of the fetches merged into the request: a cancel that names one
    /// stops it too; any other number is stale (Q18).
    aliases: Vec<u64>,
    // ## m4-pgcancel (named exception, ruling I1: fail closed)
    /// A cancel or kill failed in a way that may still reach the server (it timed out,
    /// `cursor::cancel_may_still_land`): `settle` answers false, so the connection is never
    /// used again.
    unsettled: bool,
}

impl Ladder {
    fn new(
        seq: u64,
        kind: DbmsKind,
        backend: Option<u64>,
        handle: Option<Arc<dyn CancelHandle>>,
        side: Arc<dyn SideConnector>,
    ) -> Self {
        Ladder {
            seq,
            kind,
            backend,
            handle,
            side,
            rung: CancelState::Idle,
            since: None,
            cancel_sent: false,
            slow_at: None,
            waiters: Vec::new(),
            failed: None,
            mechanism: None,
            stop: None,
            typed: false,
            aliases: Vec::new(),
            // ## m4-pgcancel
            unsettled: false,
        }
    }

    // ## m3a-t18-session-run
    /// Whether a cancel naming `seq` means the running request.
    fn is_mine(&self, seq: u64) -> bool {
        seq == self.seq || self.aliases.contains(&seq)
    }

    fn requested(&self) -> bool {
        self.since.is_some()
    }

    /// A command while the request runs; `Some` (the reply) to deactivate.
    fn command(&mut self, ctl: &mut Ctl, cmd: Command) -> Option<oneshot::Sender<CancelOutcome>> {
        match cmd {
            Command::Cancel { seq, reply } if self.is_mine(seq) => {
                self.climb(ctl, None);
                // ## m3a-t18-session-run: the stop-fetching rung (the `cancel` module docs).
                if let Some(stop) = &self.stop {
                    stop.request();
                }
                if !self.typed {
                    self.send_cancel();
                }
                self.wait(reply);
            }
            Command::Escalate {
                seq,
                escalation: Escalation::Terminate,
                reply,
            } if self.is_mine(seq) => {
                self.climb(ctl, Some(CancelState::Terminating));
                // ## m3b-t23-escalation (named exception, fix round 1, I1): an earlier failure
                // (the cancel's) never answers the terminate; it reports its own outcome.
                self.failed = None;
                self.send_terminate();
                self.wait(reply);
            }
            Command::Escalate {
                seq,
                escalation: Escalation::Deactivate,
                reply,
            } if self.is_mine(seq) => {
                self.climb(ctl, Some(CancelState::Deactivating));
                return Some(reply);
            }
            // ## m3b-t01c-core-seams (P-M3b-3): the running request may be the run that waits
            // for this answer; it is answered now through the gate, never queued behind it.
            cmd @ (Command::Choose { .. } | Command::CommitDecision { .. }) => ctl.answer(cmd),
            // ## m3b-t11-session-runs: a close waits behind the request, and answers the
            // run's choice `Stop` (R-M3-61: any close of the console).
            close @ Command::Close { .. } => {
                ctl.idle_command(close);
                ctl.gate.close();
            }
            other => ctl.idle_command(other),
        }
        None
    }

    /// Moves to a rung. The first one drops the queue (B23) and starts the slow-cancel clock;
    /// `rung` replaces the state (`None`: a plain cancel never steps back from a higher rung).
    fn climb(&mut self, ctl: &mut Ctl, rung: Option<CancelState>) {
        let since = match self.since {
            Some(since) => since,
            None => {
                let now = Instant::now();
                self.since = Some(now);
                self.slow_at = Some(tokio::time::Instant::now() + SLOW_CANCEL);
                self.rung = CancelState::Cancelling { since: now };
                ctl.drain(&ExecErrorKind::Cancelled);
                now
            }
        };
        if let Some(rung) = rung {
            self.rung = rung;
        }
        let (req, cancel) = (self.seq, self.rung.clone());
        ctl.publish(|s| {
            s.state = SessionState::Cancelling { req, since };
            s.cancel = cancel;
        });
    }

    fn wait(&mut self, reply: oneshot::Sender<CancelOutcome>) {
        if let Some(class) = self.failed {
            let _ = reply.send(CancelOutcome::Failed(class));
            return;
        }
        self.waiters
            .push((tokio::time::Instant::now() + CANCEL_WAIT, reply));
    }

    /// Sends the cancel once: MySQL `KILL QUERY` on a side connection, else the connection's
    /// `CancelHandle`.
    fn send_cancel(&mut self) {
        if self.cancel_sent {
            return;
        }
        self.cancel_sent = true;
        if family(self.kind) == Family::MySql {
            let sql = self.backend.and_then(|id| kill_query_sql(self.kind, id));
            self.on_side(sql);
        } else if let Some(handle) = &self.handle {
            let kind = self.kind;
            let cancel = handle.cancel();
            self.spawn(async move { cancel.await.map_err(|e| side_failure(kind, &e)) });
        } else {
            self.fail(ErrClass::Internal);
        }
    }

    fn send_terminate(&mut self) {
        let sql = self.backend.and_then(|id| terminate_sql(self.kind, id));
        self.on_side(sql);
    }

    /// Runs `sql` on a side connection (## m3b-t12-session-carries: the warm one when the
    /// session keeps one, C10; else a new one), then closes it.
    fn on_side(&mut self, sql: Option<String>) {
        let Some(sql) = sql else {
            // No server connection ID, or an engine without the statement.
            self.fail(ErrClass::Internal);
            return;
        };
        let side = self.side.clone();
        let kind = self.kind;
        self.spawn(async move {
            let mut live = side.open_side().await.map_err(|e| (e.class, None))?;
            let ran = live.raw().batch(&sql).await;
            live.close().await;
            ran.map_err(|e| side_failure(kind, &e))
        });
    }

    /// Starts `f` after the mechanism already in flight, if any (one slot, in order).
    fn spawn(&mut self, f: impl Future<Output = Mechanism> + Send + 'static) {
        let before = self.mechanism.take().map(AbortOnDrop);
        self.mechanism = Some(tokio::spawn(async move {
            let first = match before {
                Some(task) => task.await.unwrap_or(Err((ErrClass::Internal, None))),
                None => Ok(()),
            };
            let second = f.await;
            first.and(second)
        }));
    }

    // ## m3b-t23-escalation (named exception): a failure is told with the server's text
    // (`SessionEvent::CancelFailed`) before its reply.
    fn mechanism_done(&mut self, ctl: &Ctl, joined: Result<Mechanism, JoinError>) {
        self.mechanism = None;
        let failed = match joined {
            Ok(Ok(())) => return,
            Ok(Err(failed)) => failed,
            Err(_) => (ErrClass::Internal, None),
        };
        let (class, server) = failed;
        // ## m4-pgcancel (named exception, ruling I1): a cancel that timed out may still land.
        self.unsettled |= cancel_may_still_land(class);
        ctl.emit(SessionEvent::CancelFailed {
            req: self.seq,
            server,
        });
        self.fail(class);
    }

    fn fail(&mut self, class: ErrClass) {
        tracing::debug!(class = class.id(), "the cancel failed");
        self.failed = Some(class);
        for (_, reply) in self.waiters.drain(..) {
            let _ = reply.send(CancelOutcome::Failed(class));
        }
    }

    fn next_deadline(&self) -> Option<tokio::time::Instant> {
        self.waiters
            .iter()
            .map(|(at, _)| *at)
            .chain(self.slow_at)
            .min()
    }

    /// Answers the callers whose wait ran out (`StillRunning`) and reports a slow cancel.
    fn tick(&mut self, ctl: &Ctl) {
        let now = tokio::time::Instant::now();
        let (due, waiting): (Vec<_>, Vec<_>) =
            self.waiters.drain(..).partition(|(at, _)| *at <= now);
        self.waiters = waiting;
        for (_, reply) in due {
            let _ = reply.send(CancelOutcome::StillRunning);
        }
        if self.slow_at.is_some_and(|at| at <= now) {
            self.slow_at = None;
            if let CancelState::Cancelling { since } = self.rung {
                self.rung = CancelState::SlowCancel { since };
                let rung = self.rung.clone();
                ctl.publish(|s| s.cancel = rung);
                ctl.emit(SessionEvent::SlowCancel { req: self.seq });
            }
        }
    }

    /// Pre-opens MySQL's side connection (Q37), unless a cancel already went out.
    /// ## m3b-t12-session-carries (C10): the session's `WarmSide` keeps it past the request,
    /// for a typed request's kills (`cursor::Canceller`) too.
    fn prewarm(&mut self) {
        if self.cancel_sent {
            return;
        }
        self.side.warm();
    }

    /// Waits up to [`CANCEL_WAIT`] for the cancel in flight. False when it did not end: it is
    /// then aborted (and awaited, so nothing more of it runs), but what it already sent may
    /// still land, so the caller must not reuse the connection (review C1).
    /// ## m4-pgcancel (named exception, ruling I1): false too when it ended, now or before, in
    /// a failure that may still land (`cursor::cancel_may_still_land`).
    async fn settle(&mut self) -> bool {
        let Some(mut task) = self.mechanism.take() else {
            return !self.unsettled;
        };
        if let Ok(joined) = tokio::time::timeout(CANCEL_WAIT, &mut task).await {
            if let Ok(Err((class, _))) = joined {
                self.unsettled |= cancel_may_still_land(class);
            }
            return !self.unsettled;
        }
        task.abort();
        let _ = task.await;
        false
    }

    /// Aborts the cancel in flight (the connection is closing anyway).
    fn abort(&mut self) {
        if let Some(task) = self.mechanism.take() {
            task.abort();
        }
    }

    /// Answers every waiting caller with `outcome`.
    fn finish(&mut self, outcome: CancelOutcome) {
        for (_, reply) in self.waiters.drain(..) {
            let _ = reply.send(outcome);
        }
    }
}
