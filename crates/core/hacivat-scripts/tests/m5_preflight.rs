// ## m5-t00b-scripts
//! M5 Task 0b: the watcher residuals M4b's gate left for M5 (plan "Pre-flight (v3)" PF-7, PF-8,
//! PF-9; ADR 0009 `m5-t00b`):
//! - PF-7 (gatefix-1 r-fr2-1): an open file found gone, kept as a candidate by a rescan, settles
//!   while an ordinary (non-git) burst still holds, instead of at the burst's end;
//! - PF-8 (r-fr2-2): a tab's read stamp the watcher has not learned keeps the file open across
//!   two poll passes at the slowest pace;
//! - PF-9 (m-fr1-3): a generator's new-file hints cost at most one library scan per window, not
//!   one per tick.
//!
//! The reconciler runs on a real temp folder with an injected clock (no OS events, no sleeps).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use hacivat_scripts::watch::poll::MAX_POLL_INTERVAL;
use hacivat_scripts::watch::{DEBOUNCE, OPENED_TTL, RawHint, Reconciler, WatchEvent, WatchOpts};
use hacivat_scripts::{DiskStamp, LibraryId, LibraryRoot, RelPath};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn t0() -> Instant {
    static T0: OnceLock<Instant> = OnceLock::new();
    *T0.get_or_init(Instant::now)
}

fn rel(s: &str) -> RelPath {
    RelPath::parse(s).unwrap()
}

/// The settle and burst window.
const W: Duration = DEBOUNCE;

/// The burst rule's bound on an overflowed burst's rescan (`debounce::DEFAULT_MAX_WAIT`).
const MAX_WAIT: Duration = Duration::from_secs(2);

/// A library in a temp folder.
struct Lib {
    _dir: tempfile::TempDir,
    root: LibraryRoot,
}

impl Lib {
    fn new(files: &[(&str, &str)]) -> Lib {
        let dir = tempfile::tempdir().unwrap();
        let root = LibraryRoot {
            id: LibraryId::new(),
            path: dir.path().into(),
            canonical: dir.path().canonicalize().unwrap(),
        };
        let lib = Lib { _dir: dir, root };
        for (name, text) in files {
            lib.write(name, text);
        }
        lib
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.canonical.join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let p = self.path(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, text).unwrap();
    }

    fn hint(&self, name: &str) -> RawHint {
        RawHint::Path(self.path(name))
    }

    fn rec(&self) -> Reconciler {
        Reconciler::new(self.root.clone(), WatchOpts::default())
    }

    /// The stamp a tab reading `name` gets.
    fn read_stamp(&self, name: &str) -> DiskStamp {
        hacivat_scripts::fileio::read(
            &self.root,
            &rel(name),
            None,
            hacivat_scripts::fileio::ReadLimits::default(),
        )
        .unwrap()
        .stamp
    }
}

/// Sets `path`'s modification time `secs` seconds into the past.
fn age(path: &Path, secs: u64) {
    let f = fs::File::options().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

/// One tick of [`simulate`]: when, what it reported, and whether it scanned the library.
struct Ticked {
    at: Instant,
    events: Vec<WatchEvent>,
    scanned: bool,
}

/// Drives `r` from `start` to `end` in 10 ms steps, as the watcher's thread does: a tick
/// whenever `act` pushed hints or something is due. After every tick `next_due` must be later
/// than the tick (no busy loop).
fn simulate(
    r: &mut Reconciler,
    start: Instant,
    end: Instant,
    mut act: impl FnMut(&mut Reconciler, Instant) -> bool,
) -> Vec<Ticked> {
    let mut out = Vec::new();
    let mut now = start;
    while now <= end {
        let pushed = act(r, now);
        if pushed || r.next_due().is_some_and(|d| d <= now) {
            let events = r.tick(now);
            out.push(Ticked {
                at: now,
                events,
                scanned: r.last_tick().scanned,
            });
            let next = r.next_due();
            assert!(
                next.is_none_or(|d| d > now),
                "due again at or before {:?}: {next:?}",
                now - start
            );
        }
        now += ms(10);
    }
    out
}

/// When `event` was first reported.
fn reported(ticks: &[Ticked], event: &WatchEvent) -> Option<Instant> {
    ticks
        .iter()
        .find(|t| t.events.contains(event))
        .map(|t| t.at)
}

fn rescans(ticks: &[Ticked]) -> Vec<Instant> {
    ticks
        .iter()
        .filter(|t| t.events.contains(&WatchEvent::Rescan))
        .map(|t| t.at)
        .collect()
}

/// PF-7 (gatefix-1 r-fr2-1, the review's probe): a generator of 20 distinct `.sql` names every
/// 10 ms keeps an ordinary burst overflowed for 10 s; the open file is deleted 1 s in. The
/// review measured `Removed` at the burst's end + about 300 ms (9.3 s after the delete). The
/// burst's next rescan keeps the gone file as a candidate, and that candidate now settles while
/// the burst still holds: `Removed` comes within `max_wait` and two windows of the delete,
/// after a rescan (which learned any new name, so the service can still pair a move), and long
/// before the burst ends.
#[test]
fn gone_open_file_settles_during_a_non_git_burst() {
    let lib = Lib::new(&[("open.sql", "SELECT 1;")]);
    age(&lib.path("open.sql"), 3_600);
    fs::create_dir_all(lib.path("gen")).unwrap();
    let mut r = lib.rec();
    r.remember(&rel("open.sql"), &lib.read_stamp("open.sql"));
    let t = t0() + Duration::from_secs(1_000);
    let gone = t + Duration::from_secs(1);
    let burst_end = t + Duration::from_secs(10);
    let mut n = 0u64;
    let ticks = simulate(&mut r, t, burst_end + Duration::from_secs(2), |r, now| {
        let mut pushed = false;
        if now < burst_end {
            for _ in 0..20 {
                n += 1;
                r.push(lib.hint(&format!("gen/g{:04}.sql", n % 4_000)), now);
            }
            pushed = true;
        }
        if now == gone {
            fs::remove_file(lib.path("open.sql")).unwrap();
            r.push(lib.hint("open.sql"), now);
            pushed = true;
        }
        pushed
    });
    let removed = reported(&ticks, &WatchEvent::Removed(rel("open.sql"))).expect("the removal");
    let first_rescan_after = rescans(&ticks)
        .into_iter()
        .find(|t| *t >= gone)
        .expect("a rescan after the delete");
    println!(
        "HV-FACT m5-t00b gone_open_in_burst removed_after_delete_ms={} after_rescan_ms={} burst_ms=10000",
        (removed - gone).as_millis(),
        (removed - first_rescan_after).as_millis()
    );
    assert!(removed >= first_rescan_after, "removed before a rescan");
    assert!(
        removed - gone <= MAX_WAIT + 2 * W,
        "removed {:?} after the delete (the burst ran 9 s more)",
        removed - gone
    );
}

/// PF-8 (gatefix-1 r-fr2-2): on a polled library at its slowest pace a pass comes every
/// `MAX_POLL_INTERVAL`. A tab that read a stamp the watcher has not learned keeps the file open
/// past two such intervals (the TTL equalled one: the entry could go just before the pass that
/// learns the stamp); after `OPENED_TTL` it expires.
#[test]
fn opened_ttl_outlives_two_poll_intervals() {
    let lib = Lib::new(&[("a.sql", "AAAA")]);
    let mut r = lib.rec();
    let a = rel("a.sql");
    let new = rel("new.sql");
    // A stamp the watcher never learned (another length), and a file it does not list.
    let unseen = |len| DiskStamp {
        len,
        mtime: SystemTime::now(),
        hash: 7,
    };
    let before = SystemTime::now();
    r.remember(&a, &unseen(9));
    r.remember(&new, &unseen(3));
    let after = SystemTime::now();
    for at in [
        MAX_POLL_INTERVAL + Duration::from_secs(1),
        2 * MAX_POLL_INTERVAL - Duration::from_secs(1),
    ] {
        assert!(r.is_open_at(&a, before + at), "a.sql at {at:?}");
        assert!(r.is_open_at(&new, before + at), "new.sql at {at:?}");
    }
    assert!(OPENED_TTL >= 2 * MAX_POLL_INTERVAL);
    assert!(!r.is_open_at(&a, after + OPENED_TTL + Duration::from_secs(1)));
    assert!(!r.is_open_at(&new, after + OPENED_TTL + Duration::from_secs(1)));
}

/// PF-9 (gatefix-1 m-fr1-3): a generator writing a new `.sql` every 10 ms for 5 s (500 files;
/// the burst never overflows) made every tick scan the whole library (the review counted 197
/// scans in 14 s). Now a scan for new names runs at most once per window and covers every new
/// name since the last one: scans are at least a window apart, and still every file is reported
/// `Created`, none lost.
#[test]
fn generator_hints_do_not_rescan_every_tick() {
    let lib = Lib::new(&[("open.sql", "SELECT 1;")]);
    fs::create_dir_all(lib.path("gen")).unwrap();
    for i in 0..500 {
        lib.write(&format!("old/f{i:04}.sql"), "SELECT 1;");
    }
    let mut r = lib.rec();
    let t = t0() + Duration::from_secs(2_000);
    let end = t + Duration::from_secs(5);
    let mut n = 0;
    let ticks = simulate(&mut r, t, end + Duration::from_secs(4), |r, now| {
        if now >= end {
            return false;
        }
        let name = format!("gen/g{n:04}.sql");
        n += 1;
        lib.write(&name, "SELECT 1;");
        r.push(lib.hint(&name), now);
        true
    });
    let scans: Vec<Instant> = ticks.iter().filter(|t| t.scanned).map(|t| t.at).collect();
    let created = ticks
        .iter()
        .flat_map(|t| &t.events)
        .filter(|e| matches!(e, WatchEvent::Created(_)))
        .count();
    println!(
        "HV-FACT m5-t00b generator ticks={} scans={} created={created} files={n}",
        ticks.len(),
        scans.len()
    );
    for pair in scans.windows(2) {
        assert!(
            pair[1] - pair[0] >= W,
            "scans {:?} apart at {:?}",
            pair[1] - pair[0],
            pair[0] - t
        );
    }
    let span = (end + Duration::from_secs(4)) - t;
    let most = usize::try_from(span.as_millis() / W.as_millis()).unwrap() + 1;
    assert!(scans.len() <= most, "{} scans in {span:?}", scans.len());
    assert_eq!(created, n, "every new file is reported once");
}

/// PF-9's pacing keeps renames paired: an open file renamed right after a scan (the new name's
/// scan waits a window), with the watcher waking late so the old name's own look and the
/// waiting scan fall due in one tick. The look waits for the scan, which judges the vanished
/// name together with the new one: one `Renamed`, never `Removed` + `Created`.
#[test]
fn a_rename_still_pairs_when_its_look_and_the_paced_scan_meet() {
    let lib = Lib::new(&[("a.sql", "SELECT 'mine';")]);
    age(&lib.path("a.sql"), 3_600);
    let mut r = lib.rec();
    r.remember(&rel("a.sql"), &lib.read_stamp("a.sql"));
    let t = t0() + Duration::from_secs(3_000);
    // A new file: its scan runs at once (the first in a while).
    lib.write("x.sql", "SELECT 1;");
    r.push(lib.hint("x.sql"), t);
    let mut events = r.tick(t);
    assert!(r.last_tick().scanned);
    // The rename, 10 ms later: the new name's scan must wait a window.
    fs::rename(lib.path("a.sql"), lib.path("b.sql")).unwrap();
    r.push(lib.hint("a.sql"), t + ms(10));
    r.push(lib.hint("b.sql"), t + ms(10));
    events.extend(r.tick(t + ms(10)));
    assert!(!r.last_tick().scanned, "the new name's scan waits");
    // The watcher wakes late: the old name's look and the waiting scan are both due.
    let mut now = t + ms(10) + 2 * W;
    events.extend(r.tick(now));
    for _ in 0..16 {
        let Some(due) = r.next_due() else { break };
        now = due.max(now);
        events.extend(r.tick(now));
    }
    assert!(
        events.contains(&WatchEvent::Renamed {
            from: rel("a.sql"),
            to: rel("b.sql"),
        }),
        "{events:?}"
    );
    assert!(
        !events.contains(&WatchEvent::Removed(rel("a.sql"))),
        "{events:?}"
    );
}
// ## end m5-t00b-scripts
