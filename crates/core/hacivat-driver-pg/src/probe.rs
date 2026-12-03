//! Detection and post-connect probes: version, replica, TLS, user, databases (HV-CONN-07).
//!
//! Probes use the simple-query protocol where they take no parameters, so they also work
//! through a transaction-pooling proxy that cannot keep prepared statements.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use hacivat_driver::{
    CancelHandle, ExecOpts, ExecSummary, ProbeWarning, RawConn, RawError, SemVerLoose, ServerInfo,
    TxStatus,
};
// ## m3a-t12-pg-typed
use hacivat_driver::{CloseHow, Closed, QueryEvent, QuerySpec, RawErrorKind, TypedCaps};
// ## m3b-t13-drivers (fix round 1; controller-approved named lines)
use hacivat_driver::CloseReport;
use hacivat_net::{TlsMode, TlsSummary, TlsVerified};
use hacivat_proto::DbmsKind;
use tokio::task::JoinHandle;
use tokio_postgres::{Client, SimpleQueryMessage};

use crate::cancel::PgCancel;
use crate::connect::pg_error;
use crate::exec::{Exec, Notices};
// ## m3a-t22-typed-readonly
use crate::exec::{drain_notices, restore_notices};
use crate::tls::LocalTls;
use crate::typed;
use crate::wire::WireState;

/// How long `close` waits for the server to see the `Terminate` before dropping the socket.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// The version of a PostgreSQL server (HV-DRV-01): the numbers from `server_version_num`
/// (`170011` is 17.11, `90624` is 9.6.24), else parsed loosely from `version`. `raw` is always
/// the `version()` text, so a pre-release (`17beta1`, `18devel`, `16rc1`) stays visible to
/// `support_status`, which reports it as not tested.
pub fn server_version(version_num: Option<&str>, version: &str) -> Option<SemVerLoose> {
    let num = version_num
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|n| *n >= 10_000);
    match num {
        Some(n) if n >= 100_000 => Some(SemVerLoose {
            major: n / 10_000,
            minor: n % 10_000,
            patch: 0,
            raw: version.to_string(),
        }),
        Some(n) => Some(SemVerLoose {
            major: n / 10_000,
            minor: n / 100 % 100,
            patch: n % 100,
            raw: version.to_string(),
        }),
        None => SemVerLoose::parse(version),
    }
}

/// How far the certificate was checked in `mode` (the fallback when the handshake recorded no
/// outcome).
fn verified_for(mode: Option<TlsMode>) -> TlsVerified {
    match mode {
        Some(TlsMode::Auto | TlsMode::VerifyFull) => TlsVerified::Full,
        Some(TlsMode::VerifyCa) => TlsVerified::CaOnly,
        Some(TlsMode::Require | TlsMode::Disable) | None => TlsVerified::No,
    }
}

/// The first row of a simple query, as text cells.
async fn first_row(client: &Client, sql: &str) -> Result<Option<Vec<Option<String>>>, RawError> {
    let messages = client.simple_query(sql).await.map_err(|e| pg_error(&e))?;
    Ok(messages.into_iter().find_map(|m| match m {
        SimpleQueryMessage::Row(row) => Some(
            (0..row.len())
                .map(|i| row.get(i).map(str::to_string))
                .collect(),
        ),
        _ => None,
    }))
}

/// The first cell of a simple query's first row.
async fn scalar(client: &Client, sql: &str) -> Result<Option<String>, RawError> {
    Ok(first_row(client, sql)
        .await?
        .and_then(|row| row.into_iter().next().flatten()))
}

async fn in_recovery(client: &Client) -> Result<Option<bool>, RawError> {
    Ok(scalar(client, "SELECT pg_is_in_recovery()")
        .await?
        .map(|v| v == "t"))
}

// ## m3b-t18-safe06 (named exception)
/// How long a read-only connect waits for its `search_path` read.
const SEARCH_PATH_READ_LIMIT: Duration = Duration::from_secs(5);

/// A live PostgreSQL connection (HV-CONN-01). The connection task runs on the core runtime
/// until [`RawConn::close`] or drop.
pub struct PgConn {
    client: Client,
    task: TaskGuard,
    /// The TLS mode, when this connection runs over TLS.
    tls_mode: Option<TlsMode>,
    /// What the handshake negotiated, when it ran.
    local_tls: Option<LocalTls>,
    // ## m2b-t10-pg
    /// What the wire observer records: PID, transaction status, command tags (Q11, Q12).
    wire: Arc<WireState>,
    /// Notice codes collected by the connection task (Q12).
    notices: Notices,
    cancel: Arc<PgCancel>,
    // ## m3a-t12-pg-typed
    /// The open typed query (Task 12).
    typed: Option<typed::Open>,
    // ## m3b-t13-drivers (fix round 1, I-1)
    /// What the last close of a Run as one did beyond its result (`take_close_report`).
    close_report: Option<CloseReport>,
    // ## m3b-t18-safe06 (named exception; plan amendment C2(b)/I1)
    /// What the connect read of the session's settings (`RawConn::session_settings`).
    settings: hacivat_driver::SessionSettings,
}

impl PgConn {
    pub(crate) fn new(
        client: Client,
        task: JoinHandle<()>,
        tls_mode: Option<TlsMode>,
        local_tls: Option<LocalTls>,
        wire: Arc<WireState>,
        notices: Notices,
        cancel: PgCancel,
    ) -> Self {
        PgConn {
            client,
            task: TaskGuard(Some(task)),
            tls_mode,
            local_tls,
            wire,
            notices,
            cancel: Arc::new(cancel),
            typed: None,
            close_report: None,
            // ## m3b-t18-safe06
            settings: hacivat_driver::SessionSettings::default(),
        }
    }

    // ## m3b-t18-safe06 (named exception; plan amendment C2(b)/I1)
    /// Records the connect's `standard_conforming_strings` from the startup `ParameterStatus`
    /// (no round trip).
    pub(crate) fn note_lex_modes(&mut self, scs: Option<Arc<str>>) {
        self.settings.lex_modes = scs;
    }

    /// Reads the `search_path` setting once, at the end of a read-only connect (after the
    /// pooler fallback's `SET`s): `pg_catalog` qualified, so no schema can shadow the read. A
    /// failed read, or one not answered within [`SEARCH_PATH_READ_LIMIT`] (a proxy that never
    /// answers), leaves it `None` (unknown: the guard's classifier then treats unqualified
    /// builtins as unknown); it never fails the connect.
    pub(crate) async fn read_search_path(&mut self) {
        let read = scalar(
            &self.client,
            "SELECT pg_catalog.current_setting('search_path')",
        );
        self.settings.search_path = tokio::time::timeout(SEARCH_PATH_READ_LIMIT, read)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .map(Arc::from);
    }

    // ## m3a-t12-pg-typed
    /// The typed path's view of the connection, and its open query.
    fn typed_parts(&mut self) -> (typed::Ctx<'_>, &mut Option<typed::Open>) {
        let PgConn {
            client,
            wire,
            notices,
            typed,
            cancel,
            close_report,
            ..
        } = self;
        (
            typed::Ctx {
                client,
                wire,
                notices,
                // ## m3b-t13-drivers (fix round 1, I-1)
                cancel,
                report: close_report,
            },
            typed,
        )
    }

    /// `Unsupported` while a typed query streams: a statement's answer would wait behind rows
    /// nobody reads (a suspended portal lets statements through, P5).
    fn statements_allowed(&self) -> Result<(), RawError> {
        if typed::allows_statements(&self.typed) {
            Ok(())
        } else {
            Err(RawError {
                kind: RawErrorKind::Unsupported,
                server: None,
            })
        }
    }

    // ## m3a-t22-typed-readonly
    /// The notice codes a suspended typed query raised so far, taken aside while a statement
    /// runs beside it (`restore_notices` puts them back); nothing without an open query.
    fn hold_query_notices(&self) -> Vec<String> {
        if self.typed.is_some() {
            drain_notices(&self.notices)
        } else {
            Vec::new()
        }
    }

    /// What the wire observer records, for the driver's own tests (`synced()`, the status).
    #[doc(hidden)]
    pub fn wire_state(&self) -> &WireState {
        &self.wire
    }

    /// A connection whose status could not be resynchronized is cut at once (fix round 1,
    /// I2): no later reply can be matched to the wrong request.
    fn drop_if_broken(&self) {
        if self.wire.is_broken()
            && let Some(task) = &self.task.0
        {
            task.abort();
        }
    }

    fn exec(&self) -> Exec<'_> {
        Exec {
            client: &self.client,
            wire: &self.wire,
            notices: &self.notices,
        }
    }

    /// The `tokio-postgres` client, for the driver's own tests.
    #[doc(hidden)]
    pub fn client(&self) -> &Client {
        &self.client
    }

    async fn server_info_inner(&self) -> Result<ServerInfo, RawError> {
        // Older forks may lack either; the version text is the one that must answer.
        let num = scalar(&self.client, "SHOW server_version_num")
            .await
            .ok()
            .flatten();
        let text = scalar(&self.client, "SELECT version()")
            .await?
            .unwrap_or_default();
        let is_replica = in_recovery(&self.client).await.ok().flatten();
        Ok(ServerInfo {
            kind: DbmsKind::Postgres,
            product: "PostgreSQL".into(),
            version: server_version(num.as_deref(), &text),
            raw_version: text,
            is_replica,
        })
    }

    async fn tls_summary_inner(&self) -> TlsSummary {
        // ## m3a-t12-pg-typed (fix round 1): while a typed query streams the server's answer
        // would wait behind rows nobody reads; the handshake's own facts answer instead.
        if !typed::allows_statements(&self.typed) {
            return self.tls_summary_from(Vec::new());
        }
        let row = first_row(
            &self.client,
            "SELECT ssl, version, cipher FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
        )
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
        self.tls_summary_from(row)
    }

    /// The TLS summary from `pg_stat_ssl`'s row (empty: this connection's handshake only).
    fn tls_summary_from(&self, row: Vec<Option<String>>) -> TlsSummary {
        let cell = |i: usize| row.get(i).cloned().flatten();
        let server_ssl = cell(0).is_some_and(|v| v == "t");
        let local = self.local_tls.as_ref();
        TlsSummary {
            // Our hop is what counts; a proxy in front of the server may terminate TLS.
            encrypted: local.is_some() || server_ssl,
            version: cell(1).or_else(|| local.and_then(|l| l.version.clone())),
            cipher: cell(2).or_else(|| local.and_then(|l| l.cipher.clone())),
            // The handshake's own outcome (a pin is `Pinned` in any mode), else the mode's.
            verified: if local.is_some() {
                self.wire
                    .outcome()
                    .unwrap_or_else(|| verified_for(self.tls_mode))
            } else {
                TlsVerified::No
            },
        }
    }
}

/// Aborts the connection task when the connection is dropped without `close` (a stuck
/// socket must not outlive its connection).
struct TaskGuard(Option<JoinHandle<()>>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

impl RawConn for PgConn {
    fn kind(&self) -> DbmsKind {
        DbmsKind::Postgres
    }

    fn server_info(&mut self) -> BoxFuture<'_, Result<ServerInfo, RawError>> {
        Box::pin(async move {
            // ## m3a-t12-pg-typed
            self.statements_allowed()?;
            self.server_info_inner().await
        })
    }

    fn ping(&mut self) -> BoxFuture<'_, Result<Duration, RawError>> {
        Box::pin(async move {
            // ## m3a-t12-pg-typed
            self.statements_allowed()?;
            let start = Instant::now();
            // The empty simple query: one round trip, no parse, no plan.
            self.client
                .batch_execute("")
                .await
                .map_err(|e| pg_error(&e))?;
            Ok(start.elapsed())
        })
    }

    fn tls_summary(&mut self) -> BoxFuture<'_, TlsSummary> {
        Box::pin(self.tls_summary_inner())
    }

    fn probe(&mut self) -> BoxFuture<'_, Vec<ProbeWarning>> {
        Box::pin(async move {
            // ## m3a-t12-pg-typed (fix round 1): no server query while a typed query streams.
            if !typed::allows_statements(&self.typed) {
                return vec![];
            }
            match in_recovery(&self.client).await {
                Ok(Some(true)) => vec![ProbeWarning::Replica],
                _ => vec![],
            }
        })
    }

    fn current_user(&mut self) -> BoxFuture<'_, Result<Option<String>, RawError>> {
        Box::pin(async move {
            // ## m3a-t12-pg-typed
            self.statements_allowed()?;
            scalar(&self.client, "SELECT current_user").await
        })
    }

    fn list_databases(&mut self, limit: usize) -> BoxFuture<'_, Result<Vec<String>, RawError>> {
        Box::pin(async move {
            // ## m3a-t12-pg-typed
            self.statements_allowed()?;
            let limit = i64::try_from(limit).unwrap_or(i64::MAX);
            let rows = self
                .client
                .query(
                    "SELECT datname FROM pg_database WHERE datallowconn AND \
                     has_database_privilege(datname,'CONNECT') ORDER BY 1 LIMIT $1",
                    &[&limit],
                )
                .await
                .map_err(|e| pg_error(&e))?;
            Ok(rows.iter().map(|r| r.get::<_, String>(0)).collect())
        })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let PgConn {
                client, mut task, ..
            } = *self;
            // Dropping the last client sends `Terminate`; the task then ends on its own.
            drop(client);
            if let Some(task) = task.0.take() {
                let abort = task.abort_handle();
                if tokio::time::timeout(CLOSE_GRACE, task).await.is_err() {
                    abort.abort();
                }
            }
        })
    }

    /// The `CancelRequest` over a fresh stream from the connection's factory, with its TLS
    /// settings (B23).
    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(self.cancel.clone())
    }

    // ## m2b-t10-pg

    fn execute<'a>(
        &'a mut self,
        sql: &'a str,
        opts: ExecOpts,
    ) -> BoxFuture<'a, Result<ExecSummary, RawError>> {
        Box::pin(async move {
            // ## m3a-t12-pg-typed
            self.statements_allowed()?;
            // ## m3a-t22-typed-readonly: beside a suspended query, its notices stay its own.
            let held = self.hold_query_notices();
            // ## m5-sec1: the server must read the text as Hacivat did.
            let r = match self.exec().pin_encoding(sql).await {
                Ok(()) => self.exec().execute(sql, opts).await,
                Err(e) => Err(e),
            };
            restore_notices(&self.notices, held);
            self.drop_if_broken();
            r
        })
    }

    fn batch<'a>(&'a mut self, sql: &'a str) -> BoxFuture<'a, Result<(), RawError>> {
        Box::pin(async move {
            // ## m3a-t12-pg-typed
            self.statements_allowed()?;
            // ## m3a-t22-typed-readonly
            let held = self.hold_query_notices();
            // ## m5-sec1
            let r = match self.exec().pin_encoding(sql).await {
                Ok(()) => self.exec().batch(sql).await,
                Err(e) => Err(e),
            };
            restore_notices(&self.notices, held);
            self.drop_if_broken();
            r
        })
    }

    fn tx_status(&self) -> TxStatus {
        self.wire.tx()
    }

    fn reset(&mut self) -> BoxFuture<'_, Result<(), RawError>> {
        Box::pin(async move {
            // ## m3a-t12-pg-typed: the reset's `CLOSE ALL` would end an open portal; the
            // session releases a cursor first.
            if self.typed.is_some() {
                return Err(RawError {
                    kind: RawErrorKind::Unsupported,
                    server: None,
                });
            }
            let r = self.exec().reset().await;
            self.drop_if_broken();
            r
        })
    }

    fn backend_id(&self) -> Option<u64> {
        self.wire
            .backend_pid()
            .and_then(|pid| u64::try_from(pid).ok())
    }

    // ## m3a-t12-pg-typed (the typed path: `crate::typed`)

    fn typed_caps(&self) -> TypedCaps {
        typed::CAPS
    }

    fn query<'a>(&'a mut self, spec: QuerySpec<'a>) -> BoxFuture<'a, Result<(), RawError>> {
        Box::pin(async move {
            let (cx, open) = self.typed_parts();
            let r = typed::query(cx, open, spec).await;
            self.drop_if_broken();
            r
        })
    }

    fn next_event(&mut self) -> BoxFuture<'_, Result<QueryEvent, RawError>> {
        Box::pin(async move {
            let (cx, open) = self.typed_parts();
            let r = typed::next_event(cx, open).await;
            self.drop_if_broken();
            r
        })
    }

    fn fetch_more(&mut self, rows: u32) -> BoxFuture<'_, Result<(), RawError>> {
        Box::pin(async move {
            let (cx, open) = self.typed_parts();
            let r = typed::fetch_more(cx, open, rows).await;
            self.drop_if_broken();
            r
        })
    }

    fn close_query(&mut self, how: CloseHow) -> BoxFuture<'_, Result<Closed, RawError>> {
        Box::pin(async move {
            let (cx, open) = self.typed_parts();
            let r = typed::close_query(cx, open, how).await;
            self.drop_if_broken();
            r
        })
    }

    // ## m3b-t13-drivers (fix round 1, I-1 and M-3)
    fn take_close_report(&mut self) -> Option<CloseReport> {
        self.close_report.take()
    }

    fn take_notices_dropped(&mut self) -> u32 {
        crate::exec::take_notices_dropped(&self.notices)
    }

    // ## m3b-t18-safe06 (named exception)
    fn session_settings(&self) -> hacivat_driver::SessionSettings {
        self.settings.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_follows_the_mode() {
        assert_eq!(verified_for(Some(TlsMode::VerifyFull)), TlsVerified::Full);
        assert_eq!(verified_for(Some(TlsMode::Auto)), TlsVerified::Full);
        assert_eq!(verified_for(Some(TlsMode::VerifyCa)), TlsVerified::CaOnly);
        assert_eq!(verified_for(Some(TlsMode::Require)), TlsVerified::No);
        assert_eq!(verified_for(None), TlsVerified::No);
    }
}
