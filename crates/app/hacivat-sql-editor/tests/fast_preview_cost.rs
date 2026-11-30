//! ## m4b-demofix-6 fix round 2 (R-DF-11): what the same-frame Run preview costs on the UI
//! thread. Per keystroke: the document brought up to the new text by `SqlDocument::apply` (the
//! incremental relex and resplit), its snapshot, the execution split, and the preview at the
//! caret (`preview_of`, the rules Run uses). Ignored: run by hand to size the cap
//! (`hacivat_sql_editor::FAST_PREVIEW_CAP`); sql-lexer and sql-split build at -O2 in every
//! profile, so a dev build measures them as shipped.
//!
//! `cargo test -p hacivat-sql-editor --test fast_preview_cost -- --ignored --nocapture`

use std::time::{Duration, Instant};

use hacivat_sql_editor::preview_of;
use hacivat_ui_editor::{ExecAction, ExecAt};
use smallvec::smallvec;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_split::SqlDocument;
use sql_text::{TextEdit, TextRange, TextSize};

const BLOCK: &str = "SELECT ad, nufus\n  FROM sehir\n WHERE ad LIKE 'İ%'\n ORDER BY nufus DESC;\n\n-- the big ones\nUPDATE sehir SET nufus = nufus + 1 WHERE id = 42;\n\n";

fn size(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap())
}

fn percentile(v: &mut [Duration], p: f64) -> Duration {
    v.sort();
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i]
}

/// Types `line` key by key at `at` of a document of about `bytes`, timing each keystroke.
fn typing(bytes: usize, middle: bool) -> Vec<Duration> {
    let mut text = BLOCK.repeat(bytes / BLOCK.len() + 1);
    let mut at = if middle {
        let mut m = text.len() / 2;
        while !text[..m].ends_with('\n') {
            m -= 1;
        }
        m
    } else {
        text.len()
    };
    if middle {
        text.insert(at, '\n');
    }
    let ctx = DialectCtx::new(DialectId::Postgres, None);
    let mut doc = SqlDocument::new(text, ctx, ClientFlavor::Psql);
    let line = "select ad, nufus from sehir where ad like 'İ%';";
    let mut out = Vec::new();
    for _ in 0..4 {
        for ch in line.chars() {
            let s = ch.to_string();
            let start = Instant::now();
            doc.apply(&[TextEdit {
                delete: TextRange::new(size(at), size(at)),
                insert: s.clone(),
            }])
            .unwrap();
            at += s.len();
            let snap = doc.snapshot();
            let _ = snap.execution_split();
            let p = preview_of(
                &snap,
                &ExecAt::Carets(smallvec![at]),
                ExecAction::Execute1,
                true,
                None,
            );
            std::hint::black_box(p);
            out.push(start.elapsed());
        }
        // Back to where the line started (the next round types it again), untimed.
        let n = line.len();
        doc.apply(&[TextEdit {
            delete: TextRange::new(size(at - n), size(at)),
            insert: String::new(),
        }])
        .unwrap();
        at -= n;
    }
    out
}

#[test]
#[ignore = "a measurement: run by hand"]
fn same_frame_preview_cost() {
    for bytes in [1_000, 10_000, 16_384, 30_000, 100_000] {
        for middle in [false, true] {
            let mut v = typing(bytes, middle);
            let n = v.len();
            let (p50, p99, max) = (
                percentile(&mut v, 0.5),
                percentile(&mut v, 0.99),
                percentile(&mut v, 1.0),
            );
            println!(
                "{bytes:>7} B {}: n={n} p50={p50:?} p99={p99:?} max={max:?}",
                if middle { "middle" } else { "end   " }
            );
        }
    }
    let ctx = DialectCtx::new(DialectId::Postgres, None);
    for bytes in [1_000, 10_000, 16_384, 30_000, 100_000] {
        let text = BLOCK.repeat(bytes / BLOCK.len() + 1);
        let start = Instant::now();
        let doc = SqlDocument::new(text, ctx, ClientFlavor::Psql);
        let _ = doc.snapshot().execution_split();
        println!("{bytes:>7} B fresh build: {:?}", start.elapsed());
    }
}
