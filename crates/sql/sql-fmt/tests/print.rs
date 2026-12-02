//! M5 Task 29: the Wadler/Leijen printer (SQL-FMT-01 step 6): bounded `fits`, groups, indent,
//! `IfBreak`, `Fill`, line suffixes flushed before newlines, trailing whitespace trimmed, the
//! file's dominant EOL, display-width alignment.

use sql_dialect::{DialectCtx, DialectId};
use sql_fmt::doc::{Doc, DocId};
use sql_fmt::print::{Eol, IndentStyle, PrintOptions, display_width, dominant_eol, print};
use unicode_width::UnicodeWidthStr;

fn opts(width: u16) -> PrintOptions {
    let mut o = PrintOptions::new(DialectCtx::new(DialectId::Postgres, None));
    o.width = width;
    o
}

/// `SELECT a, b FROM t WHERE x = 1 AND y = 2` as clause groups (alg/13 SQL-FMT-01 step 3).
fn select(d: &mut Doc) -> DocId {
    let clause = |d: &mut Doc, kw: &str, body: DocId| {
        let k = d.text(kw);
        let soft = d.line();
        let inner = d.concat([soft, body]);
        let ind = d.indent(inner);
        let c = d.concat([k, ind]);
        d.group(c)
    };
    let a = d.text("a");
    let comma = d.text(",");
    let l = d.line();
    let b = d.text("b");
    let list = d.concat([a, comma, l, b]);
    let sel = clause(d, "SELECT", list);
    let t = d.text("t");
    let from = clause(d, "FROM", t);
    let x = d.text("x = 1");
    let l2 = d.line();
    let and = d.text("AND");
    let sp = d.space();
    let y = d.text("y = 2");
    let cond = d.concat([x, l2, and, sp, y]);
    let wh = clause(d, "WHERE", cond);
    let l3 = d.line();
    let l4 = d.line();
    let stmt = d.concat([sel, l3, from, l4, wh]);
    d.group(stmt)
}

#[test]
fn a_statement_that_fits_stays_on_one_line() {
    let mut d = Doc::new();
    let root = select(&mut d);
    assert_eq!(
        print(&d, root, &opts(100)),
        "SELECT a, b FROM t WHERE x = 1 AND y = 2"
    );
}

#[test]
fn a_narrow_width_breaks_clause_per_line() {
    let mut d = Doc::new();
    let root = select(&mut d);
    assert_eq!(
        print(&d, root, &opts(21)),
        "SELECT a, b\nFROM t\nWHERE x = 1 AND y = 2"
    );
    assert_eq!(
        print(&d, root, &opts(12)),
        "SELECT a, b\nFROM t\nWHERE\n  x = 1\n  AND y = 2"
    );
}

#[test]
fn printer_is_deterministic_and_keeps_crlf() {
    let original = "select 1\r\nfrom t\r\nwhere a\n";
    assert_eq!(dominant_eol(original), Eol::CrLf);
    assert_eq!(dominant_eol("a\nb\r\nc\n"), Eol::Lf);
    assert_eq!(dominant_eol("one line"), Eol::Lf);
    let mut d = Doc::new();
    let root = select(&mut d);
    let mut o = opts(12);
    o.eol = dominant_eol(original);
    let first = print(&d, root, &o);
    assert_eq!(
        first,
        "SELECT a, b\r\nFROM t\r\nWHERE\r\n  x = 1\r\n  AND y = 2"
    );
    assert!(!first.replace("\r\n", "").contains('\n'));
    for _ in 0..10 {
        assert_eq!(print(&d, root, &o), first);
    }
    // A token with its own line break (a block comment, a string) is printed verbatim: its LF
    // stays an LF, since changing it would change the literal.
    let mut d = Doc::new();
    let c = d.text("/* a\n b */");
    let h = d.hard_line();
    let one = d.text("1");
    let root = d.concat([c, h, one]);
    assert_eq!(print(&d, root, &o), "/* a\n b */\r\n1");
}

#[test]
fn trailing_whitespace_is_trimmed() {
    let mut d = Doc::new();
    let a = d.text("a");
    let s1 = d.space();
    let s2 = d.space();
    let h = d.hard_line();
    let b = d.text("b");
    let s3 = d.space();
    let root = d.concat([a, s1, s2, h, b, s3]);
    assert_eq!(print(&d, root, &opts(100)), "a\nb");
    // Indentation of an empty line is not kept either.
    let mut d = Doc::new();
    let a = d.text("a");
    let h1 = d.hard_line();
    let h2 = d.hard_line();
    let b = d.text("b");
    let body = d.concat([h1, h2, b]);
    let ind = d.indent(body);
    let root = d.concat([a, ind]);
    assert_eq!(print(&d, root, &opts(100)), "a\n\n  b");
}

#[test]
fn line_suffix_is_flushed_before_the_newline() {
    // `SELECT a -- c` then `FROM t`: the trailing comment stays at the end of the `a` line
    // (alg/13 SQL-FMT-01 test case).
    let mut d = Doc::new();
    let sel = d.text("SELECT a");
    let sp = d.space();
    let c = d.text("-- c");
    let trailing = d.concat([sp, c]);
    let suffix = d.line_suffix(trailing);
    let bp = d.break_parent();
    let comma = d.text(",");
    let l = d.line();
    let from = d.text("FROM t");
    let body = d.concat([sel, comma, suffix, bp, l, from]);
    let root = d.group(body);
    assert_eq!(print(&d, root, &opts(100)), "SELECT a, -- c\nFROM t");
    // At the end of the doc the suffix is flushed too.
    let mut d = Doc::new();
    let a = d.text("a");
    let sp = d.space();
    let c = d.text("-- c");
    let suffix = d.line_suffix(c);
    let root = d.concat([a, sp, suffix]);
    assert_eq!(print(&d, root, &opts(100)), "a -- c");
}

#[test]
fn if_break_follows_its_group() {
    let mut d = Doc::new();
    let gid = d.group_id();
    let a = d.text("aaaa,");
    let l = d.soft_line();
    let b = d.text("bbbb");
    let body = d.concat([a, l, b]);
    let g = d.group_with_id(gid, body);
    let broken = d.text(" [broken]");
    let flat = d.text(" [flat]");
    let ib = d.if_break(broken, flat, Some(gid));
    let root = d.concat([g, ib]);
    assert_eq!(print(&d, root, &opts(100)), "aaaa,bbbb [flat]");
    assert_eq!(print(&d, root, &opts(6)), "aaaa,\nbbbb [broken]");
}

#[test]
fn fill_packs_items_per_line() {
    let mut d = Doc::new();
    let mut items = Vec::new();
    for i in 0..10 {
        if i > 0 {
            let comma = d.text(",");
            items.push(comma);
            let l = d.line();
            items.push(l);
        }
        let n = d.text(format!("{i}"));
        items.push(n);
    }
    // Fill alternates content and separators; the commas are glued to the content before.
    let mut parts = Vec::new();
    let mut i = 0;
    while i < items.len() {
        if i + 2 < items.len() {
            let pair = d.concat([items[i], items[i + 1]]);
            parts.push(pair);
            parts.push(items[i + 2]);
            i += 3;
        } else {
            parts.push(items[i]);
            i += 1;
        }
    }
    let fill = d.fill(parts);
    let open = d.text("IN (");
    let close = d.text(")");
    let root = d.concat([open, fill, close]);
    assert_eq!(
        print(&d, root, &opts(100)),
        "IN (0, 1, 2, 3, 4, 5, 6, 7, 8, 9)"
    );
    assert_eq!(
        print(&d, root, &opts(12)),
        "IN (0, 1, 2,\n3, 4, 5, 6,\n7, 8, 9)"
    );
}

#[test]
fn fits_is_bounded_by_the_remaining_width() {
    // A 100,000-item list prints in linear time: `fits` stops at the width.
    let mut d = Doc::new();
    let mut parts = Vec::new();
    for i in 0..100_000 {
        if i > 0 {
            let comma = d.text(",");
            parts.push(comma);
            let l = d.line();
            parts.push(l);
        }
        let n = d.text("x");
        parts.push(n);
    }
    let body = d.concat(parts);
    let root = d.group(body);
    let start = std::time::Instant::now();
    let out = print(&d, root, &opts(100));
    assert_eq!(out.lines().count(), 100_000);
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

#[test]
fn tab_indentation() {
    let mut d = Doc::new();
    let a = d.text("SELECT");
    let h = d.hard_line();
    let s = d.text("*");
    let body = d.concat([h, s]);
    let ind = d.indent(body);
    let root = d.concat([a, ind]);
    let mut o = opts(100);
    o.indent = IndentStyle::Tab;
    assert_eq!(print(&d, root, &o), "SELECT\n\t*");
    o.indent = IndentStyle::Spaces(4);
    assert_eq!(print(&d, root, &o), "SELECT\n    *");
}

#[test]
fn alignment_uses_display_width() {
    // Turkish letters are one column each, East Asian wide letters two, combining marks zero.
    assert_eq!(display_width("ğşıİçöü"), 7);
    assert_eq!(display_width("日本"), 4);
    assert_eq!(display_width("e\u{301}"), 1);
    let rows = [
        ("ğşıİçöü", "a"),
        ("日本", "b"),
        ("e\u{301}", "c"),
        ("x", "d"),
    ];
    let mut d = Doc::new();
    let g = d.align_group_id();
    let mut lines = Vec::new();
    for (r, (left, right)) in rows.iter().enumerate() {
        let row = u32::try_from(r).unwrap();
        if r > 0 {
            let h = d.hard_line();
            lines.push(h);
        }
        let l = d.text(*left);
        let c0 = d.align_cell(g, row, 0, l);
        let sp = d.space();
        let rt = d.text(*right);
        let c1 = d.align_cell(g, row, 1, rt);
        let line = d.concat([c0, sp, c1]);
        lines.push(line);
    }
    let body = d.concat(lines);
    let root = d.align_group(g, body);
    let out = print(&d, root, &opts(100));
    let cols: Vec<usize> = out
        .lines()
        .map(|l| {
            let at = l.rfind(' ').unwrap();
            UnicodeWidthStr::width(&l[..at])
        })
        .collect();
    assert_eq!(cols, [7, 7, 7, 7], "{out}");
    assert!(out.starts_with("ğşıİçöü a\n日本    b\n"), "{out:?}");
}

#[test]
fn alignment_is_capped_and_skips_broken_rows() {
    // A cell wider than `max_align_width` overflows without widening the column; a row with a
    // hard break is left unaligned; fewer than two rows left: no alignment.
    let mut d = Doc::new();
    let g = d.align_group_id();
    let long = "w".repeat(50);
    let mut lines = Vec::new();
    for (r, left) in ["ab", long.as_str(), "abcd"].iter().enumerate() {
        let row = u32::try_from(r).unwrap();
        if r > 0 {
            let h = d.hard_line();
            lines.push(h);
        }
        let l = d.text(*left);
        let c0 = d.align_cell(g, row, 0, l);
        let sp = d.space();
        let rt = d.text("=");
        let c1 = d.align_cell(g, row, 1, rt);
        let line = d.concat([c0, sp, c1]);
        lines.push(line);
    }
    let body = d.concat(lines);
    let root = d.align_group(g, body);
    let mut o = opts(200);
    o.max_align_width = 40;
    assert_eq!(print(&d, root, &o), format!("ab   =\n{long} =\nabcd ="));

    let mut d = Doc::new();
    let g = d.align_group_id();
    let a = d.text("a");
    let c0 = d.align_cell(g, 0, 0, a);
    let sp = d.space();
    let x = d.text("x");
    let c1 = d.align_cell(g, 0, 1, x);
    let h = d.hard_line();
    let bb = d.text("bbbb");
    let hb = d.hard_line();
    let tail = d.text("b");
    let broken_cell = d.concat([bb, hb, tail]);
    let c2 = d.align_cell(g, 1, 0, broken_cell);
    let sp2 = d.space();
    let y = d.text("y");
    let c3 = d.align_cell(g, 1, 1, y);
    let body = d.concat([c0, sp, c1, h, c2, sp2, c3]);
    let root = d.align_group(g, body);
    assert_eq!(print(&d, root, &opts(100)), "a x\nbbbb\nb y");
}
