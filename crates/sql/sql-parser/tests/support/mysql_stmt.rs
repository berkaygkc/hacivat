//! Helpers for Task 16's MySQL/MariaDB statement tests (`mysql_ddl.rs`, `mysql_utility.rs`,
//! `mysql_compound.rs`, `mysql_head.rs`): contexts, accept/reject checks, the golden runner
//! (`tests/golden/mysql/{ddl,utility,compound}/*.txt`) and the probe runner
//! (`tests/golden/mysql/stmt_probes.txt`). Every verdict is Inferred from the MySQL 8.0/8.4
//! Reference Manual and the MariaDB Knowledge Base until Task 20's server differential.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use rowan::WalkEvent;
use sql_dialect::{DialectCtx, DialectId, LexModes, ServerVersion};
use sql_parser::validate_strict;
use sql_syntax::{NodeOrToken, StmtKind, SyntaxKind as K, SyntaxNode};

use super::core::*;

pub fn my_at(major: u16, minor: u16, patch: u16) -> DialectCtx {
    DialectCtx::new(
        DialectId::MySql,
        Some(ServerVersion::new(major, minor, patch)),
    )
}

pub fn maria_at(major: u16, minor: u16, patch: u16) -> DialectCtx {
    DialectCtx::new(
        DialectId::MariaDb,
        Some(ServerVersion::new(major, minor, patch)),
    )
}

pub fn with_modes(ctx: DialectCtx, f: impl FnOnce(&mut LexModes)) -> DialectCtx {
    let mut modes = ctx.modes;
    f(&mut modes);
    DialectCtx { modes, ..ctx }
}

/// The statement node of a one-statement parse.
pub fn stmt(text: &str, ctx: DialectCtx) -> SyntaxNode {
    root(&tolerant(text, ctx)).first_child().unwrap()
}

/// Clean in Tolerant mode, accepted by Strict as `kind`.
pub fn accepts_in(text: &str, ctx: DialectCtx, kind: StmtKind) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        p.errors.is_empty() && p.classifier_unsupported.is_empty(),
        "{:?} {text}: {:?} {:?}\n{}",
        ctx.id,
        p.errors,
        p.classifier_unsupported,
        dump(&root(&p))
    );
    let s = strict(text, ctx);
    assert_eq!(
        validate_strict(&s, &ctx),
        Ok(kind),
        "{:?} {text}\n{}",
        ctx.id,
        dump(&root(&s))
    );
}

/// Accepted on MySQL and MariaDB (unknown versions).
pub fn accepts(text: &str, kind: StmtKind) {
    accepts_in(text, mysql(), kind);
    accepts_in(text, mariadb(), kind);
}

/// Tolerant reports an error or a classifier-unsupported range (lossless), and Strict rejects.
pub fn rejects_in(text: &str, ctx: DialectCtx) {
    let p = tolerant(text, ctx);
    assert_lossless(&p, text);
    assert!(
        !p.errors.is_empty() || !p.classifier_unsupported.is_empty(),
        "{:?} {text}: no error\n{}",
        ctx.id,
        dump(&root(&p))
    );
    let s = strict(text, ctx);
    assert!(
        validate_strict(&s, &ctx).is_err(),
        "{:?} {text}: Strict accepted\n{}",
        ctx.id,
        dump(&root(&s))
    );
}

pub fn rejects(text: &str) {
    rejects_in(text, mysql());
    rejects_in(text, mariadb());
}

pub fn kind_named(name: &str) -> StmtKind {
    *StmtKind::ALL
        .iter()
        .find(|k| format!("{k:?}") == name)
        .unwrap_or_else(|| panic!("no StmtKind {name}"))
}

/// The tree dump of the goldens: `dump`'s, plus hint comments.
pub fn golden_dump(n: &SyntaxNode) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for e in n.preorder_with_tokens() {
        match e {
            WalkEvent::Enter(NodeOrToken::Node(n)) => {
                out.push_str(&format!("{}{:?}\n", "  ".repeat(depth), n.kind()));
                depth += 1;
            }
            WalkEvent::Enter(NodeOrToken::Token(t)) => {
                if !t.kind().is_trivia() || t.kind() == K::HINT_COMMENT {
                    out.push_str(&format!(
                        "{}{:?} {:?}\n",
                        "  ".repeat(depth),
                        t.kind(),
                        t.text()
                    ));
                }
            }
            WalkEvent::Leave(NodeOrToken::Node(_)) => depth -= 1,
            WalkEvent::Leave(NodeOrToken::Token(_)) => {}
        }
    }
    out
}

/// One golden: `-- construct: …`, `-- kind: …`, an optional `-- dialect: mariadb`, an optional
/// `-- version: M.m.p`, the statement, `----`, the tree dump.
pub struct Golden {
    pub path: PathBuf,
    pub construct: String,
    pub kind: String,
    pub mariadb: bool,
    pub version: Option<ServerVersion>,
    pub sql: String,
    pub tree: String,
}

impl Golden {
    pub fn ctx(&self) -> DialectCtx {
        let id = if self.mariadb {
            DialectId::MariaDb
        } else {
            DialectId::MySql
        };
        DialectCtx::new(id, self.version)
    }
}

pub fn golden_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/mysql")
}

/// The goldens of `dir` (`ddl`, `utility`, `compound`).
pub fn goldens(dir: &str) -> Vec<Golden> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for e in std::fs::read_dir(golden_root().join(dir)).unwrap() {
        let path = e.unwrap().path();
        if path.extension().is_some_and(|x| x == "txt") {
            paths.push(path);
        }
    }
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path)
                .unwrap()
                .replace("\r\n", "\n");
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
            let mariadb = lines.peek().is_some_and(|l| *l == "-- dialect: mariadb");
            if mariadb {
                lines.next();
            }
            let version = lines
                .peek()
                .and_then(|l| l.strip_prefix("-- version: "))
                .map(|v| {
                    let n: Vec<u16> = v.split('.').map(|x| x.parse().unwrap()).collect();
                    ServerVersion::new(n[0], n[1], n[2])
                });
            if version.is_some() {
                lines.next();
            }
            let sql = lines.collect::<Vec<_>>().join("\n");
            Golden {
                path,
                construct,
                kind,
                mariadb,
                version,
                sql,
                tree: tree.to_string(),
            }
        })
        .collect()
}

/// Every golden of `dir` is accepted as its kind and its tree is the recorded one
/// (`HACIVAT_BLESS=1` rewrites the trees, which a reviewer then reads). Answers the goldens.
pub fn check_goldens(dir: &str, min: usize) -> Vec<Golden> {
    let bless = std::env::var("HACIVAT_BLESS").is_ok();
    let all = goldens(dir);
    assert!(all.len() >= min, "{dir}: {} goldens", all.len());
    for g in &all {
        accepts_in(&g.sql, g.ctx(), kind_named(&g.kind));
        let tree = golden_dump(&root(&tolerant(&g.sql, g.ctx())));
        if bless {
            let dialect = if g.mariadb {
                "-- dialect: mariadb\n"
            } else {
                ""
            };
            let version = g
                .version
                .map(|v| format!("-- version: {}.{}.{}\n", v.major, v.minor, v.patch))
                .unwrap_or_default();
            let text = format!(
                "-- construct: {}\n-- kind: {}\n{dialect}{version}{}\n----\n{tree}",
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
    all
}

/// One probe line of `stmt_probes.txt`: `<verdict>\t<dialect>\t<statement>` (`\n` in the
/// statement is a line break).
pub fn probes() -> Vec<(String, String, String)> {
    let text = std::fs::read_to_string(golden_root().join("stmt_probes.txt")).unwrap();
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (Some(v), Some(d), Some(s)) = (parts.next(), parts.next(), parts.next()) else {
                panic!("{line}");
            };
            (v.to_string(), d.to_string(), s.replace("\\n", "\n"))
        })
        .collect()
}

/// The contexts a probe's dialect column names.
pub fn probe_ctxs(dialect: &str) -> Vec<DialectCtx> {
    match dialect {
        "mysql" => vec![mysql()],
        "mariadb" => vec![mariadb()],
        "both" => vec![mysql(), mariadb()],
        "mysql8.4" => vec![my_at(8, 4, 0)],
        // ## m5-t20-fr2: MySQL 8.0 (the forms 8.4 removed).
        "mysql8.0" => vec![my_at(8, 0, 40)],
        "mariadb11.4" => vec![maria_at(11, 4, 0)],
        other => panic!("{other}"),
    }
}
