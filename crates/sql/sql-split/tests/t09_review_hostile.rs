//! Review-only hostile tests for M5 T9 (BOM after a client command).

use proptest::prelude::*;
use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_split::{Item, SplitMode, SplitStart, SqlDocument, StreamItem, StreamSplitter, split_from};
use sql_text::{TextEdit, TextRange, TextSize};

fn split(text: &str, id: DialectId, flavor: ClientFlavor) -> sql_split::Split {
    split_from(
        text,
        &DialectCtx::new(id, None),
        flavor,
        SplitMode::Execution,
        &SplitStart::default(),
    )
}

fn stmts(text: &str, id: DialectId, flavor: ClientFlavor) -> Vec<String> {
    let s = split(text, id, flavor);
    s.statements()
        .map(|st| text[st.strict].to_owned())
        .collect()
}

fn show(text: &str, id: DialectId, flavor: ClientFlavor) -> String {
    let s = split(text, id, flavor);
    let st: Vec<_> = s
        .statements()
        .map(|st| (&text[st.strict], st.confidence))
        .collect();
    let cl: Vec<_> = s.client.iter().map(|c| &text[c.range]).collect();
    format!("stmts={st:?} client={cl:?} amb={:?}", s.ambiguous)
}

// ---- deterministic: the rest of a command's line after a mid-line command end ----

#[test]
fn psql_inline_semicolon_rest_of_line_kept_before_bom_line() {
    let plain = "SELECT 1 \\; SELECT 2;\nSELECT 3;\n";
    let bom = "SELECT 1 \\; SELECT 2;\n\u{feff}SELECT 3;\n";
    eprintln!(
        "plain: {}",
        show(plain, DialectId::Postgres, ClientFlavor::Psql)
    );
    eprintln!(
        "bom:   {}",
        show(bom, DialectId::Postgres, ClientFlavor::Psql)
    );
    let s = stmts(bom, DialectId::Postgres, ClientFlavor::Psql);
    assert!(
        s.iter().any(|t| t.contains("SELECT 2")),
        "SELECT 2 dropped: {s:?}"
    );
}

#[test]
fn psql_separator_rest_of_line_kept_before_bom_line() {
    let text = "\\echo a \\\\ SELECT 2;\n\u{feff}SELECT 3;\n";
    eprintln!("{}", show(text, DialectId::Postgres, ClientFlavor::Psql));
    let s = stmts(text, DialectId::Postgres, ClientFlavor::Psql);
    assert!(
        s.iter().any(|t| t.contains("SELECT 2")),
        "SELECT 2 dropped: {s:?}"
    );
}

#[test]
fn psql_separator_open_comment_not_lost_across_bom_line() {
    // Whole-line reading: `/*` opens a comment that hides the DROP until `*/`.
    let text = "\\echo a \\\\ /*\n\u{feff}DROP TABLE t; */ SELECT 1;\n";
    eprintln!("{}", show(text, DialectId::Postgres, ClientFlavor::Psql));
    let s = stmts(text, DialectId::Postgres, ClientFlavor::Psql);
    assert!(
        !s.iter()
            .any(|t| t.trim_start_matches('\u{feff}').starts_with("DROP")),
        "commented-out DROP became a statement: {s:?}"
    );
}

#[test]
fn psql_separator_open_string_not_lost_across_bom_line() {
    let text = "\\echo a \\\\ SELECT '\n\u{feff}; DROP TABLE t; ';\n";
    eprintln!("{}", show(text, DialectId::Postgres, ClientFlavor::Psql));
    let s = stmts(text, DialectId::Postgres, ClientFlavor::Psql);
    assert!(
        !s.iter().any(|t| t.trim().starts_with("DROP")),
        "string body became a statement: {s:?}"
    );
}

#[test]
fn mysql_short_backslash_rest_of_line_kept_before_bom_line() {
    let text = "SELECT 1\\G SELECT /*\n\u{feff}; DROP TABLE t; */ 2;\n";
    eprintln!("{}", show(text, DialectId::MySql, ClientFlavor::MySqlCli));
    let s = stmts(text, DialectId::MySql, ClientFlavor::MySqlCli);
    assert!(
        !s.iter().any(|t| t.trim().starts_with("DROP")),
        "comment body became a statement: {s:?}"
    );
    assert!(s.iter().any(|t| t.contains("SELECT")), "{s:?}");
}

#[test]
fn bom_cases_report() {
    for (text, id, fl) in [
        (
            "DELIMITER $$\n\u{feff}\u{feff}SELECT 1$$\n",
            DialectId::MySql,
            ClientFlavor::MySqlCli,
        ),
        (
            "DELIMITER $$\n\u{feff}DELIMITER ;\nSELECT 1;\n",
            DialectId::MySql,
            ClientFlavor::MySqlCli,
        ),
        (
            "\\echo hi\n\u{feff}'abc\u{feff}';\n",
            DialectId::Postgres,
            ClientFlavor::Psql,
        ),
        (
            "\\echo hi\n\u{feff}-- c\nSELECT 1;\n",
            DialectId::Postgres,
            ClientFlavor::Psql,
        ),
        (
            "\\echo hi\n\u{feff}\\echo x\n\u{feff}SELECT 1;\n",
            DialectId::Postgres,
            ClientFlavor::Psql,
        ),
        (
            "SELECT 1;\n\u{feff}\\echo hi\nSELECT 2;\n",
            DialectId::Postgres,
            ClientFlavor::Psql,
        ),
        (
            ".mode csv\n\u{feff}SELECT 1;\n",
            DialectId::Sqlite,
            ClientFlavor::Sqlite3,
        ),
        (
            "\u{feff}.mode csv\n\u{feff}SELECT 1;\n",
            DialectId::Sqlite,
            ClientFlavor::Sqlite3,
        ),
        (
            "SELECT 1\n\\echo hi\n\u{feff}FROM t;\n",
            DialectId::Postgres,
            ClientFlavor::Psql,
        ),
        (
            "\\echo hi\r\n\u{feff}SELECT 1;\r\n",
            DialectId::Postgres,
            ClientFlavor::Psql,
        ),
    ] {
        eprintln!("{text:?}\n   -> {}", show(text, id, fl));
    }
}

// ---- property: whole == streamed == incremental ----

const PIECES: &[&str] = &[
    "SELECT 1;\n",
    "SELECT 1\n",
    "SELECT 1 \\; SELECT 2;\n",
    "SELECT 1 \\; SELECT '\n",
    "\\echo a \\\\ SELECT 3;\n",
    "\\echo a \\\\ /*\n",
    "\\echo a \\\\ $$\n",
    "SELECT 1\\G SELECT 2;\n",
    "SELECT 1\\G /*\n",
    "SELECT 1 \\g\n",
    "\\echo hi\n",
    "\\echo hi\r\n",
    "\\set x 'a\n",
    "DELIMITER $$\n",
    "DELIMITER ;\n",
    "SELECT 1$$\n",
    ".mode csv\n",
    "source f.sql\n",
    "*/\n",
    "'\n",
    "';\n",
    "$$;\n",
    "-- c\n",
    "\u{feff}",
    "\u{feff}",
    "\u{feff}SELECT 9;\n",
    "\u{feff}\\echo b\n",
    "\u{feff}DELIMITER //\n",
    "COPY t FROM STDIN;\n1\n\\.\n",
    "\n",
    ";",
];

fn doc() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(PIECES), 0..20).prop_map(|v| v.concat())
}

fn setups() -> impl Strategy<Value = (DialectId, ClientFlavor)> {
    prop::sample::select(vec![
        (DialectId::Postgres, ClientFlavor::Psql),
        (DialectId::MySql, ClientFlavor::MySqlCli),
        (DialectId::MariaDb, ClientFlavor::MySqlCli),
        (DialectId::Sqlite, ClientFlavor::Sqlite3),
    ])
}

fn expected(text: &str, ctx: &DialectCtx, flavor: ClientFlavor) -> Vec<StreamItem> {
    let split = split_from(
        text,
        ctx,
        flavor,
        SplitMode::Execution,
        &SplitStart::default(),
    );
    let mut out: Vec<(u64, u8, StreamItem)> = Vec::new();
    for c in &split.client {
        let offset = u64::from(u32::from(c.range.start()));
        out.push((
            offset,
            0,
            StreamItem::Client {
                text: text[c.range].to_owned(),
                offset,
                supported: c.supported,
            },
        ));
    }
    for item in &split.items {
        if let Item::Statement(s) = item {
            let offset = u64::from(u32::from(s.strict.start()));
            out.push((
                offset,
                1,
                StreamItem::Statement {
                    text: text[s.strict].to_owned(),
                    offset,
                    confidence: s.confidence,
                },
            ));
        }
    }
    for a in &split.ambiguous {
        let offset = u64::from(u32::from(a.at.start()));
        out.push((
            offset,
            2,
            StreamItem::Ambiguous {
                offset,
                reason: a.reason,
            },
        ));
    }
    out.sort_by_key(|(o, r, _)| (*o, *r));
    out.into_iter().map(|(_, _, it)| it).collect()
}

fn streamed(
    text: &str,
    ctx: DialectCtx,
    flavor: ClientFlavor,
    lens: &[usize],
    eager: bool,
) -> Vec<StreamItem> {
    let policy = if eager {
        sql_split::stream::StreamPolicy::Eager
    } else {
        sql_split::stream::StreamPolicy::Exact
    };
    let mut s = StreamSplitter::with_policy(ctx, flavor, policy);
    let mut out = Vec::new();
    let (mut at, mut k) = (0, 0);
    while at < text.len() {
        let mut end = (at + lens[k % lens.len()]).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        out.extend(s.feed(&text[at..end]));
        at = end;
        k += 1;
    }
    out.extend(s.finish());
    out
}

fn ts(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap())
}

fn floor(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

proptest! {
    #![proptest_config(ProptestConfig { cases: std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000), ..ProptestConfig::default() })]

    #[test]
    fn t09_whole_equals_streamed(
        text in doc(),
        lens in prop::collection::vec(prop_oneof![3 => 1usize..8, 2 => 1usize..64, 1 => 1usize..512], 1..6),
        (id, flavor) in setups(),
        eager in any::<bool>(),
    ) {
        let ctx = DialectCtx::new(id, None);
        let got = streamed(&text, ctx, flavor, &lens, eager);
        let want = expected(&text, &ctx, flavor);
        if eager && got.iter().any(StreamItem::refuses) && got != want {
            // Eager may refuse instead of matching (module contract); then it must refuse.
            return Ok(());
        }
        prop_assert_eq!(got, want, "text={:?}", text);
    }

    #[test]
    fn t09_incremental_equals_fresh(
        text in doc(),
        edits in prop::collection::vec((any::<prop::sample::Index>(), 0usize..6, prop::sample::select(PIECES)), 1..4),
        (id, flavor) in setups(),
    ) {
        let ctx = DialectCtx::new(id, None);
        let mut d = SqlDocument::new(text, ctx, flavor);
        for (pos, del, ins) in edits {
            let t = d.text();
            let a = floor(t, pos.index(t.len() + 1));
            let b = floor(t, (a + del).min(t.len()));
            d.apply(&[TextEdit { delete: TextRange::new(ts(a), ts(b)), insert: ins.to_owned() }]).unwrap();
            let fresh = SqlDocument::new(d.text().to_owned(), ctx, flavor);
            prop_assert_eq!(d.statements(), fresh.statements(), "text={:?}", d.text());
            let (x, y) = (d.snapshot(), fresh.snapshot());
            prop_assert_eq!(x.execution_split(), y.execution_split(), "text={:?}", d.text());
        }
    }
}

#[test]
fn split_start_at_command_line_end_same_with_or_without_bom() {
    for (plain, bom) in [
        (
            "\\echo don't\nSELECT 1;\n",
            "\\echo don't\n\u{feff}SELECT 1;\n",
        ),
        (
            "\\echo don't\r\nSELECT 1;\r\n",
            "\\echo don't\r\n\u{feff}SELECT 1;\r\n",
        ),
        (
            "\\echo a\n\\echo don't\nSELECT 1;\n",
            "\\echo a\n\\echo don't\n\u{feff}SELECT 1;\n",
        ),
    ] {
        let ctx = DialectCtx::new(DialectId::Postgres, None);
        let a = SqlDocument::new(plain.to_owned(), ctx, ClientFlavor::Psql).snapshot();
        let b = SqlDocument::new(bom.to_owned(), ctx, ClientFlavor::Psql).snapshot();
        let end = plain[..plain.find("SELECT").unwrap()]
            .rfind("don't")
            .unwrap()
            + 5;
        for x in end..plain.find("SELECT").unwrap() {
            let (sa, sb) = (a.split_start_at(ts(x)), b.split_start_at(ts(x)));
            eprintln!("{plain:?} at {x}: plain={sa:?} bom={sb:?}");
            assert_eq!(sa, sb, "split_start_at({x}) differs");
        }
    }
}
