//! M5 Task 12b: the soft-wrap map (UI-EDIT-07 step 6, UI-EDIT-08 step 2; D-071): rows at word
//! boundaries by display width, the per-line estimates of the height map and their bound, and
//! the wrapped height map with folds.
#![allow(
    clippy::single_range_in_vec_init,
    reason = "hidden line ranges as data"
)]

use hacivat_text::display::{
    HeightMap, LineWrap, ScrollAnchor, WrapConfig, WrapMap, wrap_line, wrap_str,
};
use std::sync::Arc;

use hacivat_text::{ChangeSet, TextBuffer};
use unicode_segmentation::UnicodeSegmentation;

/// The text of each row of `w` over `text` (the row starts are offsets into it).
fn rows_of(text: &str, w: &LineWrap) -> Vec<String> {
    let starts = w.starts();
    (0..starts.len())
        .map(|k| {
            let end = starts.get(k + 1).copied().unwrap_or(text.len());
            text[starts[k]..end].to_string()
        })
        .collect()
}

/// Every offset of every line maps to a (row, column) and back to itself; the rows cover the
/// line in order, start on grapheme boundaries and never take more cells than the width (bar
/// one grapheme wider than a row, and the whitespace that hangs at a wrap point). The wrapped
/// height map maps every visual row to its line and back.
#[test]
fn wrap_map_round_trips_offsets() {
    let lines = [
        "SELECT customer_id, order_id, amount FROM orders WHERE amount >= 100",
        "    WHERE t.name = 'İstanbul' AND t.kısa_ad <> 'ŞĞÜ' OR t.x||t.y = 'çok uzun bir değer'",
        "SELECT '日本語のテキストと中文的文本' AS 名前, 한국어 FROM 表",
        "SELECT 'e\u{301}e\u{301}e\u{301}' AS combined, '👍🏽👍🏽👍🏽' AS emoji, '🇹🇷🇹🇷' AS flags",
        "\tSELECT\ta,\tb\tFROM\tt\tWHERE\ta\t=\t1",
        "x\u{202E}y\u{0}z SELECT abcdefghijklmnopqrstuvwxyz0123456789abcdefghij",
        "short",
        "",
    ];
    let text = lines.join("\n");
    let buf = TextBuffer::from_str(&text);
    for cols in [1u32, 2, 3, 7, 12, 20, 33] {
        let cfg = WrapConfig::new(cols, 4);
        for (l, line_text) in lines.iter().enumerate() {
            let lw = wrap_line(&buf, l as u32, &cfg);
            let range = buf.line_range(l, false);
            let starts = lw.starts();
            assert_eq!(starts[0], range.start, "cols {cols}, line {l}");
            assert!(
                starts.windows(2).all(|p| p[0] < p[1]),
                "cols {cols} line {l}"
            );
            assert!(starts.iter().all(|&s| s <= range.end));
            let bounds: Vec<usize> = line_text
                .grapheme_indices(true)
                .map(|(i, _)| range.start + i)
                .chain(std::iter::once(range.end))
                .collect();
            for &s in starts {
                assert!(
                    bounds.contains(&s),
                    "cols {cols}, line {l}: a row inside a cluster"
                );
            }
            for &off in &bounds {
                let (row, col) = lw.point_of(&buf, off);
                assert!(row < lw.rows(), "cols {cols} line {l} off {off}");
                assert_eq!(row, lw.row_of(off));
                let back = lw.offset_at(&buf, row, col);
                assert_eq!(back, off, "cols {cols}, line {l}: ({row}, {col})");
            }
            // No row is wider than the width but a lone wider grapheme, whitespace aside.
            for k in 0..lw.rows() {
                let r = lw.row_range(k);
                let row_text = buf.slice(r.clone()).into_owned();
                let kept = row_text.trim_end_matches([' ', '\t']);
                let width = lw.row_width(&buf, k);
                assert!(
                    width <= cols || kept.graphemes(true).count() <= 1,
                    "cols {cols}, line {l}, row {k} {row_text:?}: {width} cells"
                );
            }
        }
    }
    // The wrapped height map: every visual row maps to the line it belongs to, and back.
    let cfg = WrapConfig::new(12, 4);
    let mut map = WrapMap::build(&buf, cfg);
    for l in 0..buf.len_lines() as u32 {
        map.measure(l, wrap_line(&buf, l, &cfg).rows());
    }
    let hm = map.height_map(18.0, &[]);
    let total: u32 = (0..buf.len_lines() as u32)
        .map(|l| wrap_line(&buf, l, &cfg).rows())
        .sum();
    assert_eq!(hm.visible_rows(), total);
    for r in 0..total {
        let line = hm.line_of_row(r);
        let first = hm.row_of(line);
        assert!(
            first <= r && r < first + hm.rows_of(line),
            "row {r} → line {line}"
        );
        let a = ScrollAnchor::from_y(&hm, f64::from(r) * 18.0 + 4.0);
        assert_eq!(a.line, line);
        assert_eq!(u32::from(a.wrap_index), r - first);
        assert!((a.offset_in_row - 4.0).abs() < 1e-3);
        assert!((a.y(&hm) - (f64::from(r) * 18.0 + 4.0)).abs() < 1e-6);
    }
}

/// alg/25 UI-EDIT-07 test 4: at 20 columns the long SELECT breaks after `customer_id,` (the
/// space hangs on the first row, column 19 is the comma) and the continuation is indented by
/// one indent unit. alg/25's own sentence also says "and before `FROM`"; its 35-character
/// example cannot need that second break at 20 columns (the rest fits one row), so the longer
/// statement below shows it.
#[test]
fn ui_edit_07_test_4_breaks_after_the_comma() {
    let cfg = WrapConfig::new(20, 4);
    let text = "SELECT customer_id, order_id FROM t";
    let w = wrap_str(text, 0, &cfg);
    assert_eq!(
        rows_of(text, &w),
        ["SELECT customer_id, ", "order_id FROM t"]
    );
    assert_eq!(&text[..w.starts()[1]].trim_end(), &"SELECT customer_id,");
    assert_eq!(w.indent(), 4, "a hanging indent of one unit");

    let longer = "SELECT customer_id, order_id, amount FROM orders";
    let w = wrap_str(longer, 0, &cfg);
    assert_eq!(
        rows_of(longer, &w),
        ["SELECT customer_id, ", "order_id, amount ", "FROM orders"]
    );
    // An indented line hangs one unit past its own indentation, capped at 40 % of the width.
    let indented = "        SELECT customer_id, order_id";
    let w = wrap_str(indented, 0, &cfg);
    assert_eq!(w.indent(), 8, "8 + 4 capped at 40 % of 20");
    // A token longer than a row breaks at grapheme boundaries.
    let long = "SELECT 'çççççççççççççççççççççççççç'";
    let w = wrap_str(long, 0, &cfg);
    assert!(w.rows() >= 2);
    assert!(rows_of(long, &w).iter().all(|r| r.chars().count() <= 20));
}

/// UI-EDIT-08 step 2: the estimate of a line never laid out comes from its length (no shaping,
/// no scan of its text past its indentation) and is corrected on layout. alg/25 names no
/// number for its "bounded error"; Task 12b's bound (ADR 0007 `## m5-t12b`): for a line of
/// one-cell characters without tabs, the laid-out rows are at most `2 × estimate + 2` (every
/// two consecutive rows hold more than a continuation row's width). Scrolling through the whole
/// file lays every line out, after which the map's height is the laid-out height exactly; the
/// content in view never moves when a line above it is corrected (UI-EDIT-08 test 3).
#[test]
fn height_estimate_error_is_bounded() {
    let mut text = String::new();
    for i in 0..1_500 {
        match i % 6 {
            0 => text.push_str(&format!(
                "SELECT customer_id_{i}, order_id, amount, status, created_at, updated_at FROM orders_{i} o"
            )),
            1 => text.push_str(&format!(
                "    JOIN customers c ON c.id = o.customer_id AND c.region = 'İç Anadolu {i}' AND c.active"
            )),
            2 => text.push_str(&format!("WHERE o.amount >= {i};")),
            3 => text.push_str(&format!(
                "INSERT INTO t VALUES ('a_very_long_unbreakable_literal_value_number_{i}_xxxxxxxxxxxx')"
            )),
            4 => text.push_str(&format!(
                "        -- {i} Açıklama: bu satır yorum ve oldukça uzun bir cümle içeriyor, değil mi"
            )),
            _ => {}
        }
        text.push('\n');
    }
    let buf = TextBuffer::from_str(&text);
    let lines = buf.len_lines() as u32;
    let lh = 18.0;
    let cfg = WrapConfig::new(40, 4);
    let mut map = WrapMap::build(&buf, cfg);
    let laid: Vec<u32> = (0..lines)
        .map(|l| wrap_line(&buf, l, &cfg).rows())
        .collect();
    let mut est_total = 0u64;
    for l in 0..lines {
        let est = map.rows_of(l);
        assert!(est >= 1);
        assert!(
            laid[l as usize] <= 2 * est + 2,
            "line {l}: laid {} vs estimate {est}",
            laid[l as usize]
        );
        est_total += u64::from(est);
    }
    let laid_total: u64 = laid.iter().map(|&r| u64::from(r)).sum();
    assert!(laid_total <= 2 * est_total + 2 * u64::from(lines));
    assert_eq!(
        map.height_map(lh, &[]).total_height(),
        est_total as f64 * lh,
        "the map's height before layout is the estimate"
    );

    // Scroll the whole file, a 600 px view at a time, laying out what each frame shows.
    let view_h = 600.0;
    let mut anchor = ScrollAnchor::default();
    let mut frames = 0;
    loop {
        frames += 1;
        assert!(frames < 10_000);
        // A frame lays out from the anchor's row down and corrects what it laid out: the
        // anchor (a row) does not move, whatever the corrections.
        let mut y = -(f64::from(anchor.wrap_index) * lh + f64::from(anchor.offset_in_row));
        let mut l = anchor.line;
        let before = anchor;
        while l < lines && y < view_h {
            map.measure(l, laid[l as usize]);
            y += f64::from(laid[l as usize]) * lh;
            l += 1;
        }
        let hm = map.height_map(lh, &[]);
        let mut snapped = anchor;
        snapped.snap_visible(&hm);
        assert_eq!(snapped, before, "the content in view never moves");
        if l >= lines {
            break;
        }
        // The next view starts where this one ended.
        anchor = ScrollAnchor::from_y(&hm, anchor.y(&hm) + view_h);
    }
    let hm = map.height_map(lh, &[]);
    assert_eq!(
        hm.total_height(),
        laid_total as f64 * lh,
        "after the whole file is laid out the height is exact"
    );
    // UI-EDIT-08 test 3: a line above the view measured taller moves no content (the anchor is
    // a row, not a y), only the absolute y (the thumb).
    let mut map = WrapMap::build(&buf, cfg);
    let anchor = ScrollAnchor {
        line: 800,
        wrap_index: 0,
        offset_in_row: 0.0,
    };
    let y0 = anchor.y(&map.height_map(lh, &[]));
    map.measure(400, map.rows_of(400) + 2);
    let y1 = anchor.y(&map.height_map(lh, &[]));
    assert_eq!(
        y1 - y0,
        2.0 * lh,
        "the thumb moves; the anchor row stays the same"
    );
}

/// An edit re-estimates the lines it touched; lines elsewhere keep what layout measured and
/// shift with the text.
#[test]
fn an_edit_keeps_the_measured_rows_elsewhere() {
    let long = "SELECT aaaa, bbbb, cccc, dddd, eeee, ffff, gggg, hhhh, iiii FROM t";
    let text = format!("{long}\nshort\n{long}\nshort\n{long}");
    let old = TextBuffer::from_str(&text);
    let cfg = WrapConfig::new(20, 4);
    let mut map = WrapMap::build(&old, cfg);
    map.measure(4, 9);
    // Insert two lines at the start of line 1.
    let at = old.line_to_byte(1);
    let cs = ChangeSet::from_edits(old.len_bytes(), [(at..at, Arc::from("x\ny\n"))]).unwrap();
    let mut new = old.clone();
    cs.apply(&mut new);
    map.apply(&old, &new, &cs.desc());
    assert_eq!(map.rows_of(6), 9, "the measured line moved two lines down");
    assert_eq!(map.rows_of(1), 1);
    assert_eq!(map.rows_of(2), 1);
    assert_eq!(map.rows_of(0), WrapMap::estimate(&new, 0, &cfg));
    assert_eq!(map.lines(), new.len_lines() as u32);
    // A deletion over a measured line drops it; the line now there is estimated again.
    let r = new.line_range(5, true);
    let r = r.start..new.line_range(6, false).end;
    let cs = ChangeSet::from_edits(new.len_bytes(), [(r, Arc::from("z"))]).unwrap();
    let mut newer = new.clone();
    cs.apply(&mut newer);
    map.apply(&new, &newer, &cs.desc());
    assert_eq!(map.rows_of(5), 1);
    assert_eq!(map.lines(), newer.len_lines() as u32);
}

/// Fix round 1 (minor): a change of many edits (multi-cursor typing, past the old 64-edit
/// cut-over) re-estimates only the lines the edits touch; a measure between two edits is kept,
/// and the result is the fresh build's rows elsewhere.
#[test]
fn many_edits_keep_the_measures_between_them() {
    let long = "SELECT aaaa, bbbb, cccc, dddd, eeee, ffff, gggg, hhhh, iiii FROM t";
    let text: Vec<String> = (0..300)
        .map(|i| {
            if i % 3 == 0 {
                long.to_string()
            } else {
                format!("x{i}")
            }
        })
        .collect();
    let old = TextBuffer::from_str(&text.join("\n"));
    let cfg = WrapConfig::new(20, 4);
    let mut map = WrapMap::build(&old, cfg);
    // Line 150 is not edited (the edits go to the lines ≡ 1 mod 3): measured.
    let kept = 150u32;
    map.measure(kept, 9);
    // 100 edits: each line ≡ 1 (mod 3) grows long; line 1 also gets a line break.
    let edits: Vec<_> = (0..100u32)
        .map(|k| {
            let l = (3 * k + 1) as usize;
            let at = old.line_range(l, false).end;
            let ins = if k == 0 {
                format!(" {long}\nnew")
            } else {
                format!(" {long}")
            };
            (at..at, Arc::from(ins.as_str()))
        })
        .collect();
    let cs = ChangeSet::from_edits(old.len_bytes(), edits).unwrap();
    let mut new = old.clone();
    cs.apply(&mut new);
    map.apply(&old, &new, &cs.desc());
    let fresh = WrapMap::build(&new, cfg);
    assert_eq!(map.lines(), fresh.lines());
    for l in 0..new.len_lines() as u32 {
        if l == kept + 1 {
            assert_eq!(
                map.rows_of(l),
                9,
                "the measure moved one line down and was kept"
            );
        } else {
            assert_eq!(map.rows_of(l), fresh.rows_of(l), "line {l}");
        }
    }
}

/// The one-pass build estimates every line as the per-line estimate an edit uses does, over
/// LF, CRLF and lone CR breaks, indentation by spaces and tabs, and multi-byte text.
#[test]
fn the_build_agrees_with_the_per_line_estimate() {
    let long = "SELECT customer_id, order_id, amount, status FROM orders WHERE x = 1";
    let text = format!(
        "{long}\r\n\t\t{long}\r  {long}\n\nşğüİı{long}日本語のテキスト😀😀\r\n{}\n{long}",
        " ".repeat(90)
    );
    let buf = TextBuffer::from_str(&text);
    for cols in [1u32, 5, 12, 20, 40, 200] {
        let cfg = WrapConfig::new(cols, 4);
        let map = WrapMap::build(&buf, cfg);
        assert_eq!(map.lines(), buf.len_lines() as u32);
        for l in 0..buf.len_lines() as u32 {
            assert_eq!(
                map.rows_of(l),
                WrapMap::estimate(&buf, l, &cfg),
                "cols {cols}, line {l}"
            );
        }
    }
}

/// Folds hide whole logical lines, wrapped or not: a hidden tall line takes no row; the
/// header keeps its own rows.
#[test]
fn folds_hide_every_row_of_wrapped_lines() {
    let long = "SELECT aaaa, bbbb, cccc, dddd, eeee, ffff, gggg, hhhh, iiii FROM t";
    let text = format!("{long}\n{long}\n{long}\nshort");
    let buf = TextBuffer::from_str(&text);
    let cfg = WrapConfig::new(20, 4);
    let mut map = WrapMap::build(&buf, cfg);
    for l in 0..4 {
        map.measure(l, wrap_line(&buf, l, &cfg).rows());
    }
    let r = map.rows_of(0);
    assert!(r >= 3);
    let open = map.height_map(18.0, &[]);
    assert_eq!(open.visible_rows(), 3 * r + 1);
    let folded = map.height_map(18.0, &[1..3]);
    assert_eq!(folded.visible_rows(), r + 1);
    assert_eq!(folded.rows_of(1), 0);
    assert_eq!(folded.rows_of(2), 0);
    assert_eq!(folded.row_of(3), r);
    assert_eq!(folded.line_of_row(r), 3);
    assert_eq!(folded.line_of_row(r - 1), 0);
    assert_eq!(folded.y_of(3), f64::from(r) * 18.0);
    assert!(matches!(open, HeightMap::Wrapped { .. }));
}

/// The cost of wrap at tier 0's limit (4 MB, every line longer than the width): building the
/// map (on toggle, at a new width) stays a few milliseconds in release, and a keystroke's upkeep
/// (apply plus the height map) stays well under one. `HACIVAT_PERF=1`, release.
#[test]
#[ignore = "perf"]
fn wrap_upkeep_at_four_megabytes_stays_cheap() {
    use std::time::{Duration, Instant};
    if std::env::var_os("HACIVAT_PERF").is_none_or(|v| v != "1") {
        return;
    }
    let line = "SELECT customer_id, order_id, amount, status, created_at FROM orders WHERE x = 1\n";
    let mut text = String::with_capacity(4 << 20);
    while text.len() + line.len() <= 4 << 20 {
        text.push_str(line);
    }
    let mut buf = TextBuffer::from_str(&text);
    let cfg = WrapConfig::new(40, 4);
    let start = Instant::now();
    let mut map = WrapMap::build(&buf, cfg);
    let build = start.elapsed();
    let lines = buf.len_lines();
    // ## fix round 1: the apply and the height map apart, median and worst (the worst of 200
    // is the machine's load as much as the code's).
    let (mut applies, mut maps) = (Vec::new(), Vec::new());
    for k in 0..200 {
        let at = buf.line_to_byte(lines / 2 + k) + 7;
        let cs = ChangeSet::from_edits(buf.len_bytes(), [(at..at, Arc::from("x"))]).unwrap();
        let old = buf.clone();
        cs.apply(&mut buf);
        let start = Instant::now();
        map.apply(&old, &buf, &cs.desc());
        applies.push(start.elapsed());
        let start = Instant::now();
        let hm = map.height_map(18.0, &[]);
        maps.push(start.elapsed());
        assert!(hm.visible_rows() > lines as u32);
    }
    applies.sort();
    maps.sort();
    let total: Vec<Duration> = (0..200).map(|i| applies[i] + maps[i]).collect();
    let worst = applies[199] + maps[199];
    eprintln!(
        "HV-FACT m5-t12b wrap_build_4mb_ms={:.2} lines={lines} apply_p50_us={} apply_worst_us={} \
         height_map_p50_us={} height_map_worst_us={}",
        build.as_secs_f64() * 1e3,
        applies[100].as_micros(),
        applies[199].as_micros(),
        maps[100].as_micros(),
        maps[199].as_micros(),
    );
    assert!(
        total[100] < Duration::from_millis(1),
        "a keystroke's median upkeep {:?}",
        total[100]
    );
    assert!(build < Duration::from_millis(100), "build took {build:?}");
    assert!(
        worst < Duration::from_millis(5),
        "a keystroke's upkeep took {worst:?}"
    );
}
