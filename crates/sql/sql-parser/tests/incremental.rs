//! Per-statement incremental reparse and the shared green cache (SQL-PARSE-04 statement level,
//! R-M5-5; Task 18): the alg/11 PARSE-04 cases, the cache rules (Probe keys skip it, N8) and the
//! large-file rule (R-M5-16). Every pass runs on a big-stack thread (R-M5-25).

#[path = "support/core.rs"]
mod core;

use std::sync::Arc;

use core::{big, mysql, pg};
use sql_dialect::{ClientFlavor, DialectCtx, DialectId, ServerVersion};
use sql_parser::incremental::{
    DocSyntax, GreenCache, GreenKey, LARGE_FILE_BYTES, LARGE_FILE_STATEMENTS, ParseScope,
    ReparseStats, reparse_document, viewport_only,
};
use sql_parser::pool::{DropOnPool, ParsePool, on_big_stack};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_split::{DocSnapshot, SqlDocument};
use sql_syntax::{GreenNode, SyntaxNode};
use sql_text::{TextEdit, TextRange, TextSize};

fn at(n: usize) -> TextSize {
    TextSize::from(u32::try_from(n).unwrap())
}

/// A document, its syntax and a cache, edited the way the M3 worker edits them: the document
/// takes the edit (`SqlDocument::apply`), then one reparse pass runs on a big stack.
struct Syn {
    doc: SqlDocument,
    syntax: Option<DocSyntax>,
    cache: Arc<GreenCache>,
}

impl Syn {
    fn new(text: &str, ctx: DialectCtx) -> Syn {
        Syn {
            doc: SqlDocument::new(text.to_owned(), ctx, ClientFlavor::Psql),
            syntax: Some(DocSyntax::default()),
            cache: Arc::new(GreenCache::default()),
        }
    }

    fn snap(&self) -> DocSnapshot {
        self.doc.snapshot()
    }

    /// One pass over the current text.
    fn pass(&mut self, scope: ParseScope) -> ReparseStats {
        self.pass_with(scope, false)
    }

    fn pass_with(&mut self, scope: ParseScope, cancelled: bool) -> ReparseStats {
        let mut syntax = self.syntax.take().unwrap();
        let (doc, cache) = (self.snap(), self.cache.clone());
        let (syntax, stats) = big(move || {
            let stats = reparse_document(&mut syntax, &doc, &cache, scope, &|| cancelled);
            (syntax, stats)
        });
        self.syntax = Some(syntax);
        stats
    }

    /// Replaces `r` with `insert`, then reparses every statement.
    fn edit(&mut self, r: std::ops::Range<usize>, insert: &str) -> ReparseStats {
        self.apply(r, insert);
        self.pass(ParseScope::All)
    }

    /// Replaces `r` with `insert` in the document only.
    fn apply(&mut self, r: std::ops::Range<usize>, insert: &str) {
        let edit = TextEdit {
            delete: TextRange::new(at(r.start), at(r.end)),
            insert: insert.to_owned(),
        };
        self.doc.apply(&[edit]).unwrap();
    }

    fn syntax(&self) -> &DocSyntax {
        self.syntax.as_ref().unwrap()
    }

    fn green(&self, i: usize) -> GreenNode {
        self.syntax().items[i].green.clone().expect("a tree")
    }

    /// The text of each item's tree, as parsed.
    fn tree_texts(&self) -> Vec<Option<String>> {
        self.syntax()
            .items
            .iter()
            .map(|it| {
                it.green
                    .as_ref()
                    .map(|g| SyntaxNode::new_root(g.clone()).text().to_string())
            })
            .collect()
    }

    /// Each statement's strict text.
    fn statement_texts(&self) -> Vec<String> {
        let snap = self.snap();
        snap.editor_split()
            .statements()
            .map(|s| snap.text()[usize::from(s.strict.start())..usize::from(s.strict.end())].into())
            .collect()
    }
}

fn same(a: &GreenNode, b: &GreenNode) -> bool {
    std::ptr::eq::<rowan::GreenNodeData>(&**a, &**b)
}

const THREE: &str = "SELECT a FROM t;\nSELECT b FROM u;\nSELECT 1 + ;\n";

#[test]
fn typing_inside_one_statement_reparses_one() {
    let mut s = Syn::new(THREE, pg());
    let first = s.pass(ParseScope::All);
    assert_eq!((first.parsed, first.kept, first.cache_hits), (3, 0, 0));
    let (g0, g2) = (s.green(0), s.green(2));
    // `SELECT b` → `SELECT bx`.
    let b = THREE.find("b FROM").unwrap() + 1;
    let stats = s.edit(b..b, "x");
    assert_eq!(
        stats,
        ReparseStats {
            kept: 2,
            parsed: 1,
            ..ReparseStats::default()
        }
    );
    assert!(same(&s.green(0), &g0), "the first statement kept its tree");
    assert!(same(&s.green(2), &g2), "the third statement kept its tree");
    assert_eq!(s.tree_texts()[1].as_deref(), Some("SELECT bx FROM u"));
}

#[test]
fn inserting_a_semicolon_splits_into_two() {
    let text = "SELECT a, b FROM t WHERE x = 1";
    let mut s = Syn::new(text, pg());
    assert_eq!(s.pass(ParseScope::All).parsed, 1);
    assert_eq!(s.syntax().items.len(), 1);
    let t = text.find(" WHERE").unwrap();
    let stats = s.edit(t..t, ";");
    assert_eq!((stats.parsed, stats.kept, stats.cache_hits), (2, 0, 0));
    assert_eq!(s.syntax().items.len(), 2);
    assert_eq!(
        s.tree_texts(),
        vec![
            Some("SELECT a, b FROM t".to_owned()),
            Some("WHERE x = 1".to_owned())
        ]
    );
    let ranges: Vec<TextRange> = s.syntax().items.iter().map(|i| i.range).collect();
    let snap = s.snap();
    let strict: Vec<TextRange> = snap.editor_split().statements().map(|s| s.strict).collect();
    assert_eq!(ranges, strict);
}

#[test]
fn deleting_a_semicolon_merges() {
    let text = "SELECT a + ; 1 FROM t";
    let mut s = Syn::new(text, pg());
    assert_eq!(s.pass(ParseScope::All).parsed, 2);
    assert_eq!(s.syntax().items.len(), 2);
    assert!(
        !s.syntax().items[0].errors.is_empty(),
        "`SELECT a +` misses an operand"
    );
    let semi = text.find(';').unwrap();
    let stats = s.edit(semi..semi + 1, "");
    assert_eq!((stats.parsed, stats.kept, stats.cache_hits), (1, 0, 0));
    assert_eq!(s.syntax().items.len(), 1);
    assert_eq!(
        s.tree_texts(),
        vec![Some("SELECT a +  1 FROM t".to_owned())]
    );
    // Error merge: the merged statement's errors are its own parse's (none).
    assert_eq!(s.syntax().items[0].errors, vec![]);
}

#[test]
fn inserting_a_line_above_moves_without_reparsing() {
    let mut s = Syn::new(THREE, pg());
    s.pass(ParseScope::All);
    let before: Vec<GreenNode> = (0..3).map(|i| s.green(i)).collect();
    let errors_before: Vec<_> = s.syntax().items[2].document_errors().collect();
    assert!(!errors_before.is_empty(), "`SELECT 1 + ` has an error");
    let stats = s.edit(0..0, "\n-- a comment\n");
    // The parse counter is unchanged: every statement moved, none was parsed or looked up.
    assert_eq!(
        stats,
        ReparseStats {
            kept: 3,
            ..ReparseStats::default()
        }
    );
    for (i, g) in before.iter().enumerate() {
        assert!(same(&s.green(i), g), "statement {i} kept its tree");
    }
    // Errors are relative to their statement: in the document they moved with it.
    let shift = at("\n-- a comment\n".len());
    let errors_after: Vec<_> = s.syntax().items[2].document_errors().collect();
    assert_eq!(errors_after.len(), errors_before.len());
    for (a, b) in errors_after.iter().zip(&errors_before) {
        assert_eq!(a.range, b.range + shift);
        assert_eq!(a.code, b.code);
    }
    assert_eq!(
        s.tree_texts(),
        s.statement_texts()
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>()
    );
}

#[test]
fn identical_statements_share_one_green_node() {
    let mut s = Syn::new("SELECT 1;\nSELECT 2;\nSELECT 1;\n", pg());
    let stats = s.pass(ParseScope::All);
    assert_eq!((stats.parsed, stats.cache_hits), (2, 1));
    assert!(same(&s.green(0), &s.green(2)), "one tree, two positions");
    assert!(!same(&s.green(0), &s.green(1)));
}

#[test]
fn undo_hits_the_cache() {
    let text = "SELECT a FROM t;\nSELECT b FROM u;\n";
    let mut s = Syn::new(text, pg());
    s.pass(ParseScope::All);
    let original = s.green(0);
    let a = text.find('a').unwrap() + 1;
    let typed = s.edit(a..a, "x");
    assert_eq!((typed.parsed, typed.kept), (1, 1));
    // Undo: the text is back, its tree comes from the cache, nothing is parsed.
    let undo = s.edit(a..a + 1, "");
    assert_eq!(
        undo,
        ReparseStats {
            kept: 1,
            cache_hits: 1,
            ..ReparseStats::default()
        }
    );
    assert!(same(&s.green(0), &original));
}

#[test]
fn tier_two_documents_parse_only_the_viewport() {
    // R-M5-16: the editor's reduced tier (D-071 tier 2, above 4 MiB), or a document past either
    // threshold, parses only the viewport.
    assert!(viewport_only(1_000, 40, true), "the editor's reduced tier");
    assert!(!viewport_only(1_000, 40, false));
    assert!(viewport_only(LARGE_FILE_BYTES + 1, 1, false));
    assert!(!viewport_only(LARGE_FILE_BYTES, 1, false));
    assert!(viewport_only(10, LARGE_FILE_STATEMENTS + 1, false));
    assert!(!viewport_only(10, LARGE_FILE_STATEMENTS, false));

    // More than 50,000 statements: only those touching the viewport get a tree.
    let n = LARGE_FILE_STATEMENTS + 1;
    let text: String = (0..n).map(|i| format!("SELECT {i};\n")).collect();
    let mut s = Syn::new(&text, pg());
    let snap = s.snap();
    let count = snap.editor_split().statements().count();
    assert_eq!(count, n);
    assert!(viewport_only(snap.text().len(), count, false));
    let line = |i: usize| text.find(&format!("SELECT {i};")).unwrap();
    // A viewport over statements 30_000..=30_002 (from the line start to the third's end).
    let view = TextRange::new(at(line(30_000)), at(line(30_002) + "SELECT 30002".len()));
    let stats = s.pass(ParseScope::Within(view));
    assert_eq!((stats.parsed, stats.unparsed), (3, n - 3));
    let parsed: Vec<usize> = s
        .syntax()
        .items
        .iter()
        .enumerate()
        .filter(|(_, it)| it.green.is_some())
        .map(|(i, _)| i)
        .collect();
    assert_eq!(parsed, vec![30_000, 30_001, 30_002]);
    // Scrolling: the new viewport is parsed, the old one's trees are kept.
    let view = TextRange::new(at(line(10)), at(line(10) + 3));
    let stats = s.pass(ParseScope::Within(view));
    assert_eq!((stats.parsed, stats.kept), (1, 3));
    // No viewport known yet: nothing is parsed or looked up, the trees stay.
    let stats = s.pass(ParseScope::Nothing);
    assert_eq!(
        (stats.parsed, stats.cache_hits, stats.kept, stats.unparsed),
        (0, 0, 4, n - 4)
    );
}

#[test]
fn a_cancelled_pass_parses_nothing_more() {
    let mut s = Syn::new(THREE, pg());
    let stats = s.pass_with(ParseScope::All, true);
    assert_eq!(
        stats,
        ReparseStats {
            unparsed: 3,
            cancelled: true,
            ..ReparseStats::default()
        }
    );
    assert!(s.syntax().items.iter().all(|i| i.green.is_none()));
    // Not cancelled, the next pass parses them.
    assert_eq!(s.pass(ParseScope::All).parsed, 3);
}

#[test]
fn a_new_context_parses_everything_again() {
    let mut s = Syn::new(THREE, pg());
    s.pass(ParseScope::All);
    // Same dialect and modes (so the same `StmtKey`s), another server version: a parse depends
    // on it (grammar gates), so no tree is kept.
    let v18 = DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(18, 0, 0)));
    s.doc = SqlDocument::new(THREE.to_owned(), v18, ClientFlavor::Psql);
    let stats = s.pass(ParseScope::All);
    assert_eq!((stats.kept, stats.parsed), (0, 3));
    s.doc = SqlDocument::new(THREE.to_owned(), mysql(), ClientFlavor::MySqlCli);
    let stats = s.pass(ParseScope::All);
    assert_eq!((stats.kept, stats.parsed), (0, 3));
    assert_eq!(s.syntax().ctx, Some(mysql()));
}

#[test]
fn probe_parses_skip_the_cache() {
    let cache = GreenCache::new(8);
    let ctx = pg();
    let probe = ParseMode::Probe { marker: at(7) };
    let p = parse_statement("SELECT ", &ctx, probe, Limits::EDITOR);
    let key = GreenKey::new(&ctx, probe, Limits::EDITOR, "SELECT ");
    cache.insert(key, "SELECT ", p);
    assert!(cache.is_empty(), "a Probe parse is never stored");
    assert_eq!(cache.get(&key, "SELECT "), None);
    let tolerant = GreenKey::new(&ctx, ParseMode::Tolerant, Limits::EDITOR, "SELECT ");
    let p = parse_statement("SELECT ", &ctx, ParseMode::Tolerant, Limits::EDITOR);
    cache.insert(tolerant, "SELECT ", p.clone());
    assert_eq!(cache.get(&tolerant, "SELECT "), Some(p));
}

/// A random edit sequence, with SQL context changes and passes over random viewports mixed with
/// whole passes (## m5-t18-fr1): after every pass each item follows the split, every tree and
/// its errors equal a fresh parse of the item's text under the current context, every
/// statement in scope has a tree, and a new context keeps no tree.
#[test]
fn incremental_equals_a_fresh_parse_after_random_edits() {
    const PIECES: &[&str] = &[
        "SELECT 1;",
        " ",
        "\n",
        ";",
        "(",
        ")",
        "a",
        "FROM t",
        "'",
        "--",
        "SELECT a FROM t;",
    ];
    let v18 = DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(18, 0, 0)));
    let contexts = [
        (pg(), ClientFlavor::Psql),
        (v18, ClientFlavor::Psql),
        (mysql(), ClientFlavor::MySqlCli),
    ];
    let mut s = Syn::new("SELECT a FROM t;\nSELECT 1;\n", pg());
    s.pass(ParseScope::All);
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    let mut current = 0;
    let mut switches = 0;
    for _ in 0..400 {
        let text = s.snap().text().to_owned();
        let a = next(text.len() + 1);
        let b = (a + next(6)).min(text.len());
        let insert = PIECES[next(PIECES.len())];
        s.apply(a..b, insert);
        let switched = next(20) == 0;
        if switched {
            current = (current + 1 + next(2)) % contexts.len();
            let (ctx, flavor) = contexts[current];
            s.doc = SqlDocument::new(s.snap().text().to_owned(), ctx, flavor);
            switches += 1;
        }
        let len = s.snap().text().len();
        let scope = if next(2) == 0 {
            ParseScope::All
        } else {
            let from = next(len + 1);
            let to = (from + next(40)).min(len);
            ParseScope::Within(TextRange::new(at(from), at(to)))
        };
        let stats = s.pass(scope);
        if switched {
            assert_eq!(stats.kept, 0, "a new context keeps no tree");
        }
        let (syntax, doc) = (s.syntax().clone(), s.snap());
        big(move || {
            let ctx = *doc.ctx();
            assert_eq!(syntax.ctx, Some(ctx));
            let strict: Vec<_> = doc.editor_split().statements().copied().collect();
            assert_eq!(syntax.items.len(), strict.len());
            for (it, st) in syntax.items.iter().zip(&strict) {
                assert_eq!((it.key, it.range), (st.key, st.strict));
                let r = st.strict;
                let src = &doc.text()[usize::from(r.start())..usize::from(r.end())];
                let in_scope = match scope {
                    ParseScope::All => true,
                    ParseScope::Within(v) => r.start() <= v.end() && v.start() <= r.end(),
                    ParseScope::Nothing => false,
                };
                assert!(!in_scope || it.green.is_some(), "{src:?} in {scope:?}");
                let Some(green) = &it.green else {
                    assert!(it.errors.is_empty() && it.source.is_none());
                    continue;
                };
                assert_eq!(it.source.as_deref(), Some(src));
                let fresh = parse_statement(src, &ctx, ParseMode::Tolerant, Limits::EDITOR);
                assert_eq!(green, &fresh.green, "{src:?}");
                assert_eq!(it.errors, fresh.errors, "{src:?}");
            }
        });
    }
    assert!(switches >= 5, "{switches} context changes");
}

/// A `StmtKey` collision (forced) keeps no tree: the bytes differ, so the statement is parsed
/// (## m5-t18-fr1, I4).
#[test]
fn a_key_collision_keeps_no_tree() {
    let mut s = Syn::new("SELECT 1;\n", pg());
    s.pass(ParseScope::All);
    s.apply(7..8, "2");
    // The previous tree under the new statement's key: a 128-bit collision.
    let key = s.snap().editor_split().statements().next().unwrap().key;
    s.syntax.as_mut().unwrap().items[0].key = key;
    let stats = s.pass(ParseScope::All);
    assert_eq!((stats.kept, stats.parsed), (0, 1));
    assert_eq!(s.tree_texts(), vec![Some("SELECT 2".to_owned())]);
}

/// R-M5-54: a value holding trees, dropped on a small stack, is dropped on a big one.
#[test]
fn values_dropped_off_a_big_stack_drop_on_the_pool() {
    struct Probe(std::sync::mpsc::Sender<bool>);
    impl Drop for Probe {
        fn drop(&mut self) {
            let _ = self.0.send(on_big_stack());
        }
    }
    let pool = Arc::new(ParsePool::new(1));
    let (tx, rx) = std::sync::mpsc::channel();
    assert!(!on_big_stack());
    drop(DropOnPool::new(Probe(tx.clone()), pool));
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true)
    );
    drop(DropOnPool::without_pool(Probe(tx.clone())));
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true)
    );
    // On a big stack already, in place.
    big(move || drop(DropOnPool::without_pool(Probe(tx))));
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true)
    );
}
