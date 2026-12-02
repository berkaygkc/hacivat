//! M5 Task 14b: helpers for the PostgreSQL DDL, utility and statement-head tests (`pg_ddl.rs`,
//! `pg_utility.rs`, `pg_head.rs`): the golden files (`tests/golden/pg/{ddl,utility}/*.txt`: the
//! construct, the kind, an optional server version, the statement and its tree's text dump;
//! `HACIVAT_BLESS=1` rewrites the trees, which a reviewer then reads) and the accept/reject
//! checks. Uses `support/core.rs` (the including test declares it as `mod core`).
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_parser::validate_strict;
use sql_syntax::{StmtKind, SyntaxNode, meets_requirements};

use super::core::{assert_lossless, dump, pg, root, strict, tolerant};

/// PostgreSQL at a known major version.
pub fn pg_at(major: u16) -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, Some(ServerVersion::new(major, 0, 0)))
}

/// One golden: `-- construct: …`, `-- kind: …`, an optional `-- version: N`, the statement,
/// `----`, the tree dump.
pub struct Golden {
    pub path: PathBuf,
    pub construct: String,
    pub kind: String,
    pub version: Option<u16>,
    pub sql: String,
    pub tree: String,
}

impl Golden {
    pub fn ctx(&self) -> DialectCtx {
        match self.version {
            Some(v) => pg_at(v),
            None => pg(),
        }
    }
}

pub fn golden_dir(part: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/pg")
        .join(part)
}

/// Every golden of `tests/golden/pg/<part>`, sorted by file name.
pub fn goldens(part: &str) -> Vec<Golden> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(golden_dir(part))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            let (head, tree) = text
                .split_once("\n----\n")
                .unwrap_or_else(|| panic!("{}: no ---- line", path.display()));
            let mut lines = head.lines().peekable();
            let construct = lines
                .next()
                .and_then(|l| l.strip_prefix("-- construct: "))
                .unwrap_or_else(|| panic!("{}: no construct line", path.display()))
                .to_string();
            let kind = lines
                .next()
                .and_then(|l| l.strip_prefix("-- kind: "))
                .unwrap_or_else(|| panic!("{}: no kind line", path.display()))
                .to_string();
            let version = lines
                .peek()
                .and_then(|l| l.strip_prefix("-- version: "))
                .map(|v| v.parse::<u16>().unwrap());
            if version.is_some() {
                lines.next();
            }
            let sql = lines.collect::<Vec<_>>().join("\n");
            Golden {
                path,
                construct,
                kind,
                version,
                sql,
                tree: tree.to_string(),
            }
        })
        .collect()
}

/// Every golden of `part` is accepted as its kind and its tree is the recorded one (or, with
/// `HACIVAT_BLESS=1`, is rewritten); answers how many there are.
pub fn check_goldens(part: &str) -> usize {
    let bless = std::env::var("HACIVAT_BLESS").is_ok();
    let all = goldens(part);
    for g in &all {
        accepts_in(&g.sql, g.ctx(), kind_named(&g.kind));
        let tree = dump(&root(&tolerant(&g.sql, g.ctx())));
        if bless {
            let version = g
                .version
                .map(|v| format!("-- version: {v}\n"))
                .unwrap_or_default();
            let text = format!(
                "-- construct: {}\n-- kind: {}\n{version}{}\n----\n{tree}",
                g.construct, g.kind, g.sql
            );
            std::fs::write(&g.path, text).unwrap();
        } else {
            assert!(
                tree == g.tree,
                "{}: the tree changed (HACIVAT_BLESS=1 rewrites it)\n{tree}",
                g.path.display()
            );
        }
    }
    all.len()
}

/// Each construct of `wanted` has a golden in `part`.
pub fn every_construct_has_a_golden(part: &str, wanted: &[&str]) {
    let constructs: Vec<String> = goldens(part).into_iter().map(|g| g.construct).collect();
    for c in wanted {
        assert!(
            constructs.iter().any(|x| x == c),
            "no golden for {c}: {constructs:?}"
        );
    }
}

/// Clean in Tolerant mode, accepted by Strict as `kind`, every node meeting its rule.
pub fn accepts_in(text: &str, ctx: DialectCtx, kind: StmtKind) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        p.errors.is_empty() && p.classifier_unsupported.is_empty(),
        "{text}: {:?} {:?}\n{}",
        p.errors,
        p.classifier_unsupported,
        dump(&root(&p))
    );
    let s = strict(text, ctx);
    assert_eq!(
        validate_strict(&s, &ctx),
        Ok(kind),
        "{text}\n{}",
        dump(&root(&s))
    );
    for n in root(&s).descendants() {
        assert!(meets_requirements(&n), "{text}: {:?}", n.kind());
    }
}

pub fn accepts(text: &str, kind: StmtKind) {
    accepts_in(text, pg(), kind);
}

/// Tolerant reports an error or a classifier-unsupported range (lossless), and Strict rejects.
pub fn rejects_in(text: &str, ctx: DialectCtx) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        !p.errors.is_empty() || !p.classifier_unsupported.is_empty(),
        "{text}: no error\n{}",
        dump(&root(&p))
    );
    let s = strict(text, ctx);
    assert!(
        validate_strict(&s, &ctx).is_err(),
        "{text}: Strict accepted\n{}",
        dump(&root(&s))
    );
}

pub fn rejects(text: &str) {
    rejects_in(text, pg());
}

/// Strict rejects (Tolerant may read it without an error: an unknown statement).
pub fn strict_rejects(text: &str) {
    let ctx = pg();
    assert_lossless(&tolerant(text, ctx), text);
    let s = strict(text, ctx);
    assert!(
        validate_strict(&s, &ctx).is_err(),
        "{text}: Strict accepted\n{}",
        dump(&root(&s))
    );
}

pub fn kind_named(name: &str) -> StmtKind {
    *StmtKind::ALL
        .iter()
        .find(|k| format!("{k:?}") == name)
        .unwrap_or_else(|| panic!("no StmtKind {name}"))
}

/// The statement node of a one-statement Tolerant parse.
pub fn stmt(text: &str) -> SyntaxNode {
    root(&tolerant(text, pg())).first_child().unwrap()
}
