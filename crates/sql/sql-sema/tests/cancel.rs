//! M5 Task 25: snapshots and cancellation (Task 1d (i)'s handle model, R-M5-5): a write cancels
//! readers at their next query boundary, a snapshot moves to a parse-pool thread, a local cancel
//! stops one snapshot, and a panicking query poisons nothing.

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sql_catalog::lookup::Lookup;
use sql_catalog::types::{
    ColumnInfo, FkEdge, FnSig, Name, RelInfo, RelRef, SchemaInfo, SettingInfo, TypeInfo,
};
use sql_catalog::{CatalogView, MemCatalog, SearchPathEntry};
use sql_dialect::ClientFlavor;
use sql_ident::key::{IdentCtx, IdentKey};
use sql_parser::pool::{ParsePool, PoolError};
use sql_sema::{Cancelled, FileId, QueryEvent, SqlDb};
use support::*;

/// A long Script document: 20,000 statements, so a diagnostics pass is long.
fn long_script() -> String {
    (0..20_000)
        .map(|i| format!("SELECT id, email FROM customers WHERE id = {i};\n"))
        .collect()
}

#[test]
fn catalog_write_cancels_readers() {
    big(|| {
        let mut db = seeded(&long_script(), &script());
        db.trace_queries(true);
        let a = db.analysis();
        let (started, go) = mpsc::channel();
        let reader = sql_text::stack::spawn_big_stack("reader".into(), move || {
            started.send(()).expect("the test waits");
            let r = a.diagnostics(F, everything());
            // The snapshot is dropped as soon as the job ends (rule 1).
            drop(a);
            r
        })
        .expect("a thread");
        go.recv().expect("the reader started");
        // Let the pass run a little, then refresh the catalog (HIGH): the write sets the
        // cancellation flag and waits for the snapshot.
        let mut trace: Vec<QueryEvent> = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while diagnostics_ran(&trace) < 5 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            trace.extend(db.take_query_trace());
        }
        db.set_catalog(C, Arc::new(seed_at(2)));
        let r = reader
            .join()
            .expect("the reader returns, it does not panic");
        trace.extend(db.take_query_trace());
        assert_eq!(r, Err(Cancelled::PendingWrite));
        // The trace is in event order: no statement's diagnostics started after the flag (the
        // statement in flight was stopped at its next query boundary).
        let flag = trace
            .iter()
            .position(|e| *e == QueryEvent::CancelFlag)
            .expect("the write set the cancellation flag");
        let after = diagnostics_ran(&trace[flag..]);
        assert_eq!(after, 0, "{after} diagnostics ran after the flag");
        let ran = diagnostics_ran(&trace);
        assert!(
            (5..20_000).contains(&ran),
            "the pass ran {ran} statements, not all"
        );
        // The database answers the next snapshot.
        assert_eq!(db.analysis().statement_count(F), Ok(20_000));
    });
}

/// How many diagnostics bodies ran in `trace`.
fn diagnostics_ran(trace: &[QueryEvent]) -> usize {
    trace
        .iter()
        .filter(|e| {
            matches!(
                e,
                QueryEvent::Ran {
                    query: "diagnostics",
                    ..
                }
            )
        })
        .count()
}

#[test]
fn analysis_snapshot_moves_to_another_thread() {
    big(|| {
        let pool = ParsePool::new(1);
        let mut db = seeded("SELECT id, nope FROM customers;", &script());
        // The reader on a parse-pool thread; the writer here, on the host's thread.
        let a = db.analysis();
        let rev = a.revision();
        let d = pool
            .run(move || {
                assert!(sql_text::stack::on_big_stack());
                let d = a.diagnostics(F, everything());
                (a.revision(), d)
            })
            .expect("the pool runs it");
        assert_eq!(d.0, rev);
        assert_eq!(
            codes(&d.1.expect("not cancelled")),
            ["resolve.missing-column"]
        );
        // The job dropped its snapshot: the host writes without waiting.
        db.set_text(F, Arc::from("SELECT id FROM customers;"));
        let a = db.analysis();
        assert!(a.revision() > rev);
        let d = pool
            .run(move || a.diagnostics(F, everything()))
            .expect("ran");
        assert_eq!(d, Ok(Vec::new()));
        // A local cancel stops one snapshot only.
        let a = db.analysis();
        let cancel = a.cancel_handle();
        cancel.cancel();
        let r = pool
            .run(move || a.diagnostics(F, everything()))
            .expect("ran");
        assert_eq!(r, Err(Cancelled::Local));
        let a = db.analysis();
        assert_eq!(
            pool.run(move || a.diagnostics(F, everything()))
                .expect("ran"),
            Ok(Vec::new())
        );
    });
}

/// A catalog whose `relation` lookup of `boom` waits for the test, then panics.
struct Boom {
    inner: MemCatalog,
    entered: Mutex<Option<mpsc::Sender<()>>>,
    armed: AtomicBool,
}

impl CatalogView for Boom {
    fn generation(&self) -> u64 {
        self.inner.generation()
    }
    fn ident_ctx(&self) -> &IdentCtx {
        self.inner.ident_ctx()
    }
    fn schemas(&self) -> Lookup<Arc<[SchemaInfo]>> {
        self.inner.schemas()
    }
    fn relation(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<RelInfo> {
        if self.armed.load(Ordering::SeqCst) && name.as_str() == "boom" {
            if let Some(tx) = self.entered.lock().expect("lock").take() {
                let _ = tx.send(());
            }
            std::thread::sleep(Duration::from_millis(1500));
            panic!("a catalog bug while looking up boom");
        }
        self.inner.relation(schema, name)
    }
    fn relations(&self, schema: &IdentKey) -> Lookup<Arc<[RelInfo]>> {
        self.inner.relations(schema)
    }
    fn columns(&self, rel: &RelRef) -> Lookup<Arc<[ColumnInfo]>> {
        self.inner.columns(rel)
    }
    fn functions(&self, schema: &IdentKey, name: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        self.inner.functions(schema, name)
    }
    fn functions_in(&self, schema: &IdentKey) -> Lookup<Arc<[FnSig]>> {
        self.inner.functions_in(schema)
    }
    fn types(&self, schema: &IdentKey) -> Lookup<Arc<[TypeInfo]>> {
        self.inner.types(schema)
    }
    fn foreign_keys(&self, rel: &RelRef) -> Lookup<Arc<[FkEdge]>> {
        self.inner.foreign_keys(rel)
    }
    fn virtual_fks(&self, rel: &RelRef) -> Arc<[FkEdge]> {
        self.inner.virtual_fks(rel)
    }
    fn databases(&self) -> Lookup<Arc<[Name]>> {
        self.inner.databases()
    }
    fn settings(&self) -> Lookup<Arc<[SettingInfo]>> {
        self.inner.settings()
    }
    fn row_estimate(&self, rel: &RelRef) -> Option<u64> {
        self.inner.row_estimate(rel)
    }
    fn search_path(&self) -> Lookup<Arc<[SearchPathEntry]>> {
        self.inner.search_path()
    }
}

#[test]
fn query_panic_does_not_poison_other_readers() {
    big(|| {
        let (tx, entered) = mpsc::channel();
        let boom = Arc::new(Boom {
            inner: seed(),
            entered: Mutex::new(Some(tx)),
            armed: AtomicBool::new(true),
        });
        let mut db = SqlDb::new();
        db.set_catalog(C, boom.clone());
        db.open(
            FileId(1),
            Arc::from("SELECT x FROM boom;"),
            pg(),
            ClientFlavor::None,
            &script(),
        );
        db.open(
            FileId(2),
            Arc::from("SELECT nope FROM customers;"),
            pg(),
            ClientFlavor::None,
            &script(),
        );
        let pool = Arc::new(ParsePool::new(3));
        // Reader 1 runs the panicking query; reader 2 waits on the same query; reader 3 reads
        // another file meanwhile.
        let a1 = db.analysis();
        let p1 = pool.clone();
        let r1 =
            std::thread::spawn(move || p1.run(move || a1.diagnostics(FileId(1), everything())));
        entered.recv().expect("reader 1 is inside the lookup");
        let a2 = db.analysis();
        let p2 = pool.clone();
        let r2 =
            std::thread::spawn(move || p2.run(move || a2.diagnostics(FileId(1), everything())));
        let a3 = db.analysis();
        let r3 = pool.run(move || a3.diagnostics(FileId(2), everything()));
        assert_eq!(
            codes(&r3.expect("ran").expect("not cancelled")),
            ["resolve.missing-column"]
        );
        // The reader that ran the query gets its panic (the pool catches it); the one that
        // waited on it is cancelled with `PropagatedPanic`.
        assert_eq!(
            r1.join().expect("joined").map(|_| ()),
            Err(PoolError::JobPanicked)
        );
        assert_eq!(
            r2.join().expect("joined"),
            Ok(Err(Cancelled::PropagatedPanic))
        );
        // Nothing is poisoned: the same query runs again (no memo was stored for it; with the
        // catalog fixed it answers), other files answer, and the writer writes.
        boom.armed.store(false, Ordering::SeqCst);
        let a = db.analysis();
        let again = pool.run(move || {
            (
                a.diagnostics(FileId(1), everything()),
                a.diagnostics(FileId(2), everything()),
            )
        });
        let (one, two) = again.expect("ran");
        assert_eq!(codes(&one.expect("ok")), ["resolve.missing-relation"]);
        assert_eq!(codes(&two.expect("ok")), ["resolve.missing-column"]);
        db.set_text(FileId(1), Arc::from("SELECT nope FROM customers;"));
        let a = db.analysis();
        let fixed = pool.run(move || a.diagnostics(FileId(1), everything()));
        assert_eq!(
            codes(&fixed.expect("ran").expect("ok")),
            ["resolve.missing-column"]
        );
    });
}
