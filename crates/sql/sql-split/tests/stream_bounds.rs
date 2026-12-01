// ## m5-t00b-stream-bounds
//! M5 Task 0b (plan PF-10, the M4b T12 re-review's n4; ADR 0009 `m5-t00b`): "Run as script"
//! pass 1 with the session's lexing modes unknown reads the file once per mode combination
//! (2 readings on PostgreSQL, 4 on MySQL, 8 on MariaDB), each through its own eager splitter.
//! Each splitter alone holds at most `STREAM_HELD_MAX` bytes and `STREAM_HELD_ITEMS_MAX` items
//! before it refuses; eight of them multiplied pass 1's worst case by eight. The readings of
//! one pass now share that one bound ([`shared_caps`]): each refuses up front past its share.

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes};
use sql_split::stream::{
    STREAM_HELD_ITEMS_MAX, STREAM_HELD_MAX, StreamItem, StreamPolicy, StreamSplitter, shared_caps,
};

/// The eight MariaDB readings pass 1 runs with the modes unknown (`script_run::mode_variants`:
/// every combination of `ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES` and `ORACLE`).
fn mariadb_readings() -> Vec<DialectCtx> {
    let mut out = Vec::new();
    for ansi_quotes in [false, true] {
        for no_backslash_escapes in [false, true] {
            for mariadb_oracle_mode in [false, true] {
                out.push(DialectCtx {
                    modes: LexModes {
                        ansi_quotes,
                        no_backslash_escapes,
                        mariadb_oracle_mode,
                        ..LexModes::default()
                    },
                    ..DialectCtx::new(DialectId::MariaDb, None)
                });
            }
        }
    }
    out
}

/// A memory shape's line `i` (the T8 shapes; `comments-lf` was the worst at 287 MB RSS).
fn shape_line(name: &str, i: u64) -> String {
    match name {
        "comments-lf" => format!("-- comment {i}\n"),
        "one-line-4k" => format!("SELECT {i}, '{}'; ", "x".repeat(4_000)),
        "one-line-short" => format!("SELECT {i}; "),
        "open-insert" if i == 0 => "INSERT INTO t VALUES (0, 'a')".into(),
        "open-insert" => format!(", ({i}, '{}')", "a".repeat(100)),
        other => panic!("unknown shape {other}"),
    }
}

/// What feeding the readings gave: each reading's refusing items, and the most text the
/// readings held together after a chunk.
struct Fed {
    stops: Vec<Vec<StreamItem>>,
    peak_held: usize,
}

/// Feeds `total` bytes of `shape` to every splitter of `readings` in the runner's 64 KiB
/// chunks (each chunk to each reading in turn, as pass 1 does), until every reading stopped or
/// the text ends.
fn feed_all(mut readings: Vec<StreamSplitter>, shape: &str, total: usize) -> Fed {
    const CHUNK: usize = 64 << 10;
    let mut stops = vec![Vec::new(); readings.len()];
    let mut peak_held = 0;
    let mut pending = String::new();
    let (mut made, mut i) = (0usize, 0u64);
    loop {
        while pending.len() < CHUNK && made < total {
            let l = shape_line(shape, i);
            made += l.len();
            pending.push_str(&l);
            i += 1;
        }
        if pending.is_empty() || readings.iter().all(StreamSplitter::stopped) {
            break;
        }
        let rest = pending.split_off(CHUNK.min(pending.len()));
        for (s, stop) in readings.iter_mut().zip(&mut stops) {
            stop.extend(s.feed(&pending).into_iter().filter(StreamItem::refuses));
        }
        peak_held = peak_held.max(readings.iter().map(StreamSplitter::held_len).sum());
        pending = rest;
    }
    for (s, stop) in readings.into_iter().zip(&mut stops) {
        stop.extend(s.finish().into_iter().filter(StreamItem::refuses));
    }
    Fed { stops, peak_held }
}

fn eager(d: DialectCtx) -> StreamSplitter {
    StreamSplitter::with_policy(d, ClientFlavor::MySqlCli, StreamPolicy::Eager)
}

/// The measurement behind ADR 0009 `m5-t00b` (n4: "computed, not measured"): the eight MariaDB
/// readings over one T8 shape, at the single-reading caps (`HV_T00B_SHARED` unset: the M4b
/// pass 1) or sharing the one bound (`HV_T00B_SHARED=1`). Peak RSS comes from outside:
/// `/usr/bin/time -l <test binary> --ignored --exact mariadb_readings_rss`, `HV_T00B_SHAPE` the
/// shape (default `comments-lf`), `HV_T00B_READINGS` how many of the eight (default all).
#[test]
#[ignore = "perf"]
fn mariadb_readings_rss() {
    let shape = std::env::var("HV_T00B_SHAPE").unwrap_or_else(|_| "comments-lf".into());
    let shared = std::env::var_os("HV_T00B_SHARED").is_some();
    let mut readings = mariadb_readings();
    if let Some(k) = std::env::var("HV_T00B_READINGS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        readings.truncate(k.max(1));
    }
    let n = readings.len();
    let splitters = readings
        .into_iter()
        .map(|d| {
            if shared {
                eager(d).sharing(n)
            } else {
                eager(d)
            }
        })
        .collect();
    let fed = feed_all(splitters, &shape, STREAM_HELD_MAX + (2 << 20));
    let stopped = fed.stops.iter().filter(|s| !s.is_empty()).count();
    println!(
        "HV-FACT m5-t00b n4 shape={shape} readings={n} shared={shared} peak_held_sum={} stopped={stopped}",
        fed.peak_held
    );
}

/// n4: with the modes unknown, MariaDB's eight readings of the worst T8 shape (comment lines:
/// no anchor, all held) each refuse with `NoBoundary` once past their share of the one bound,
/// so together they hold about what one reading held, never eight times it.
#[test]
fn mariadb_worst_case_is_refused_up_front_above_the_bound() {
    let readings = mariadb_readings();
    let n = readings.len();
    assert_eq!(n, 8);
    let (bytes, items) = shared_caps(n);
    assert_eq!(
        (bytes, items),
        (STREAM_HELD_MAX / 8, STREAM_HELD_ITEMS_MAX / 8)
    );
    let splitters: Vec<StreamSplitter> =
        readings.into_iter().map(|d| eager(d).sharing(n)).collect();
    let fed = feed_all(splitters, "comments-lf", STREAM_HELD_MAX + (2 << 20));
    for (k, stop) in fed.stops.iter().enumerate() {
        assert_eq!(stop, &[StreamItem::NoBoundary { offset: 0 }], "reading {k}");
    }
    // Each reading's bound (its share, an eighth of it in anchor span and split interval, and
    // one chunk), eight of them: about one reading's single bound.
    let one = bytes + bytes / 8 + 16 + (64 << 10);
    assert!(
        fed.peak_held <= n * one,
        "held {} together (bound {})",
        fed.peak_held,
        n * one
    );
    assert!(fed.peak_held <= STREAM_HELD_MAX + STREAM_HELD_MAX / 8 + n * (64 << 10));

    // The item share: a line of short statements stops after an eighth of the item cap.
    let splitters: Vec<StreamSplitter> = mariadb_readings()
        .into_iter()
        .map(|d| eager(d).sharing(n))
        .collect();
    let fed = feed_all(splitters, "one-line-short", 2 << 20);
    for (k, stop) in fed.stops.iter().enumerate() {
        assert_eq!(stop, &[StreamItem::NoBoundary { offset: 0 }], "reading {k}");
    }
    // One reading keeps the single bound: the same short line runs (fewer than 65,536 items).
    let fed = feed_all(
        vec![eager(mariadb_readings()[0]).sharing(1)],
        "one-line-short",
        200 << 10,
    );
    assert_eq!(fed.stops, [Vec::<StreamItem>::new()]);
    assert_eq!(shared_caps(1), (STREAM_HELD_MAX, STREAM_HELD_ITEMS_MAX));
    assert_eq!(shared_caps(0), shared_caps(1));
}
// ## end m5-t00b-stream-bounds
