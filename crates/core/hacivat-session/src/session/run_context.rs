// ## m3b-t24-exec-ui (new module, the T24 I1/I2 rulings)
//! The context Run classifies a session's statements in (plan amendment C2(b)/I1; Task 24):
//! its lexing-mode setting, its search path (MySQL/MariaDB: the current database) and the
//! server version, kept **per session** and answered by the session itself
//! ([`SessionHandle::classifier_context`](crate::session::SessionHandle::classifier_context)).
//!
//! - **One source, one parser.** A read-only session answers what its guard's classifier is
//!   told (`Core::classifier_context`, Task 18). A read-write session reads the same constant
//!   text T18 reads (`readonly::read_context_again`: PostgreSQL
//!   `current_setting('standard_conforming_strings')` and `current_setting('search_path')`,
//!   split by `schema::split_search_path`; MySQL/MariaDB `@@SESSION.sql_mode` and
//!   `DATABASE()`), a read that cannot fail inside an open transaction.
//! - **Never stale.** The question is queued like any request, so it is answered after every
//!   request sent before it, and every request that may have changed the context marks it
//!   stale before the next request is taken ([`changes_run_context`]): a run with any unit not
//!   proved a read, any user statement, any transaction command, a schema switch, a reset, a
//!   reconnect. A stale context is read again before it is answered.
//! - **Fail closed, never harmful.** In a failed PostgreSQL transaction, or while a suspended
//!   cursor holds the connection, nothing is read (a read there would fail, or release the
//!   cursor): the answer is an unknown context (`ClassifierContext::default()`), which the
//!   classifier reads under every mode, with unqualified builtins unknown. The read is
//!   Hacivat's own (`observe(false)`): it never counts as a statement of the user's
//!   transaction.

use std::sync::Arc;

use hacivat_driver::{ExecSummary, SemVerLoose, SessionSettings, TxStatus};
use hacivat_proto::DbmsKind;

use crate::session::actor::Core;
use crate::session::readonly::RoContextRead;
use crate::session::schema::{Family, family, split_search_path};
use crate::session::verdict::{ClassifierContext, UnitVerdict};
use crate::session::{Reply, Request};

/// A read-write session's context, as Run last read it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum RunContext {
    /// Read it again before answering (at connect, after a request that may have changed it).
    #[default]
    Stale,
    Known(SessionSettings),
}

/// Whether `request` may change the context Run classifies in: anything but Hacivat's own
/// reads, pings, cursor fetches and a run whose every unit is a proved read.
///
/// A function on the profile's `read_only_fn_allowlist` is a proved read (the classifier's
/// `Read` verdict), so a run of it never marks the context stale: the list is the user's
/// declaration that those functions only read (fix round 2, R1-m2).
pub(crate) fn changes_run_context(request: &Request) -> bool {
    match request {
        Request::Exec { origin, .. } => *origin == crate::session::ExecOrigin::User,
        Request::Run(spec) => spec.units.iter().any(|u| u.verdict != UnitVerdict::Read),
        Request::Tx(_) | Request::SwitchSchema(_) | Request::Reset => true,
        Request::Ping
        | Request::FetchMore { .. }
        | Request::FetchAll { .. }
        | Request::CloseCursor { .. }
        | Request::ReadContext => false,
        // ## m4-t05-meta (named exception): Hacivat's own read in its own transaction (I4-A).
        Request::MetaRead(_) => false,
        // ## m5-t47a-explain-envelope (named exception): rolled back (to its savepoint), its
        // session limits restored.
        Request::Explain(_) => false,
    }
}

impl Core {
    /// The session's context now (the module docs), as a [`Reply`] that [`decode`] reads.
    pub(crate) async fn answer_context(&mut self) -> Reply {
        let server_version = self
            .live
            .as_ref()
            .and_then(|live| live.server.version.clone());
        let unknown = ClassifierContext {
            server_version: server_version.clone(),
            ..ClassifierContext::default()
        };
        let busy = self.cursor.is_some() || self.tx.status == TxStatus::Failed;
        // Fix round 2 (R1-m3): on engines where the read inside an open transaction is not
        // proven to succeed (Redshift, Cockroach), nothing is read while one is open: the
        // answer is then unknown (fail-closed). PostgreSQL, Timescale and Yugabyte read.
        let unproven = matches!(self.kind, DbmsKind::Redshift | DbmsKind::Cockroach)
            && self.tx.status != TxStatus::Idle;
        let ctx = if self.read_only {
            if busy && self.ro_context == RoContextRead::Stale {
                unknown
            } else {
                self.classifier_context().await
            }
        } else {
            if self.run_context == RunContext::Stale
                && !busy
                && !unproven
                && let Some(read) = self.read_context_again().await
            {
                self.run_context = RunContext::Known(read);
            }
            match &self.run_context {
                RunContext::Known(read) => self.context_of(read, server_version),
                RunContext::Stale => unknown,
            }
        };
        Ok(encode(&ctx, self.context_generation))
    }

    // ## m3b-t26-prod-unlock (named exception: the T26 carry MUST 3)
    /// A read-write session's context read now, in the classifier's form ([`Core::context_of`]):
    /// what a production startup script is checked in (`startup_check`). Unknown (every mode,
    /// no search path) when the read fails.
    pub(crate) async fn read_write_context(&mut self) -> ClassifierContext {
        let server_version = self
            .live
            .as_ref()
            .and_then(|live| live.server.version.clone());
        match self.read_context_again().await {
            Some(read) => self.context_of(&read, server_version),
            None => ClassifierContext {
                server_version,
                ..ClassifierContext::default()
            },
        }
    }

    /// Marks the context stale (fix round 2): the next answer reads it again, and the
    /// generation moves, so a run classified under the old one is refused
    /// ([`run_moved`]).
    pub(crate) fn mark_context_stale(&mut self) {
        self.run_context = RunContext::Stale;
        self.context_generation = self.context_generation.wrapping_add(1);
    }

    /// A read-write session's context from what it read, in the classifier's form (the
    /// read-only guard's rules, `readonly.rs`, without its pin).
    fn context_of(
        &self,
        read: &SessionSettings,
        server_version: Option<SemVerLoose>,
    ) -> ClassifierContext {
        match family(self.kind) {
            Family::Postgres => ClassifierContext {
                lex_modes: read.lex_modes.clone(),
                search_path: read
                    .search_path
                    .as_deref()
                    .map(|s| split_search_path(s).into_iter().map(Arc::from).collect()),
                server_version,
            },
            Family::MySql => ClassifierContext {
                lex_modes: read.lex_modes.clone(),
                search_path: read.search_path.clone().map(|db| Arc::from(vec![db])),
                server_version,
            },
            Family::Sqlite | Family::Other => ClassifierContext {
                lex_modes: None,
                search_path: None,
                server_version,
            },
        }
    }
}

/// Whether `request` is a run classified under another context generation than the
/// session's now (fix round 2): the session refuses it, sending nothing.
pub(crate) fn run_moved(request: &Request, generation: u64) -> bool {
    matches!(request, Request::Run(spec) if spec.context_generation.is_some_and(|g| g != generation))
}

/// `ctx` as a reply: row 0 holds the mode setting, whether a search path is known, the
/// version (major, minor, patch, raw) and the context's generation; each later row one element
/// of the path.
fn encode(ctx: &ClassifierContext, generation: u64) -> ExecSummary {
    let v = ctx.server_version.as_ref();
    let mut rows = vec![vec![
        ctx.lex_modes.as_deref().map(str::to_string),
        ctx.search_path.as_ref().map(|_| "1".to_string()),
        v.map(|v| v.major.to_string()),
        v.map(|v| v.minor.to_string()),
        v.map(|v| v.patch.to_string()),
        v.map(|v| v.raw.clone()),
        Some(generation.to_string()),
    ]];
    for element in ctx.search_path.iter().flat_map(|p| p.iter()) {
        rows.push(vec![Some(element.to_string())]);
    }
    ExecSummary {
        row_count: rows.len() as u64,
        rows,
        ..ExecSummary::default()
    }
}

/// The generation an [`encode`]d reply holds (`None` when unreadable).
pub(crate) fn decode_generation(s: &ExecSummary) -> Option<u64> {
    s.rows.first()?.get(6).cloned().flatten()?.parse().ok()
}

/// The context an [`encode`]d reply holds; an unreadable one is unknown.
pub(crate) fn decode(s: &ExecSummary) -> ClassifierContext {
    let Some(head) = s.rows.first() else {
        return ClassifierContext::default();
    };
    let cell = |i: usize| head.get(i).cloned().flatten();
    let num = |i: usize| cell(i).and_then(|n| n.parse::<u32>().ok());
    let server_version = match (num(2), num(3), num(4), cell(5)) {
        (Some(major), Some(minor), Some(patch), Some(raw)) => Some(SemVerLoose {
            major,
            minor,
            patch,
            raw,
        }),
        _ => None,
    };
    let search_path = cell(1).map(|_| {
        s.rows[1..]
            .iter()
            .map(|r| Arc::from(r.first().cloned().flatten().unwrap_or_default()))
            .collect()
    });
    ClassifierContext {
        lex_modes: cell(0).map(Arc::from),
        search_path,
        server_version,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_context_round_trips_through_its_reply() {
        let ctx = ClassifierContext {
            lex_modes: Some(Arc::from("on")),
            search_path: Some(Arc::from(vec![Arc::from("$user"), Arc::from("public")])),
            server_version: Some(SemVerLoose {
                major: 16,
                minor: 4,
                patch: 0,
                raw: "16.4".into(),
            }),
        };
        assert_eq!(decode(&encode(&ctx, 7)), ctx);
        assert_eq!(decode_generation(&encode(&ctx, 7)), Some(7));
        let empty = ClassifierContext {
            search_path: Some(Arc::from(Vec::<Arc<str>>::new())),
            ..ClassifierContext::default()
        };
        assert_eq!(
            decode(&encode(&empty, 0)),
            empty,
            "an empty path stays known and empty"
        );
        assert_eq!(
            decode(&encode(&ClassifierContext::default(), 0)),
            ClassifierContext::default()
        );
        assert_eq!(
            decode(&ExecSummary::default()),
            ClassifierContext::default()
        );
        assert_eq!(decode_generation(&ExecSummary::default()), None);
    }
}
