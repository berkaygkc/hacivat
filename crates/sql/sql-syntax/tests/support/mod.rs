//! Shared helpers of the `sql-syntax` integration tests (M5 Task 3).
//!
//! The rule reader below is deliberately independent of `xtask gen-syntax`: it reads the
//! `.ungram` text with plain string handling (no `ungrammar`), so a generator bug is not
//! mirrored by the test that checks it.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use rowan::{GreenNodeBuilder, Language};
use sql_syntax::{SqlLanguage, SyntaxKind, SyntaxNode};

/// The grammar directory.
pub fn grammar_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../sql-parser/grammar")
}

/// One rule of a grammar file.
#[derive(Debug, Clone)]
pub struct Rule {
    /// `SelectStmt`.
    pub name: String,
    /// The rule's body, comments stripped, on one line.
    pub body: String,
    /// The file it is defined in (`core.ungram`, …).
    pub file: String,
}

impl Rule {
    /// Whether the body is only an alternation of other rules (a typed enum, no node kind).
    pub fn is_enum(&self) -> bool {
        let alts: Vec<&str> = self.body.split('|').map(str::trim).collect();
        alts.len() > 1 && alts.iter().all(|a| is_rule_name(a))
    }

    /// `SELECT_STMT` for `SelectStmt`.
    pub fn kind_name(&self) -> String {
        upper_snake(&self.name)
    }
}

fn is_rule_name(a: &str) -> bool {
    a.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && a.chars().all(|c| c.is_ascii_alphanumeric())
        && a.chars().any(|c| c.is_ascii_lowercase())
}

/// `SELECT_STMT` for `SelectStmt`.
pub fn upper_snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if i > 0 && c.is_ascii_uppercase() {
            out.push('_');
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

/// Every `.ungram` file of the grammar directory, `core.ungram` first, then by name.
pub fn grammar_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(grammar_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "ungram"))
        .collect();
    files.sort_by_key(|p| (p.file_name() != Some("core.ungram".as_ref()), p.clone()));
    assert_eq!(
        files.first().and_then(|p| p.file_name()),
        Some("core.ungram".as_ref())
    );
    files
}

/// Every rule of every grammar file, in file order then definition order.
pub fn rules() -> Vec<Rule> {
    let mut out = Vec::new();
    for path in grammar_files() {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let src = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n");
        let mut rules: Vec<Rule> = Vec::new();
        for raw in src.lines() {
            let line = raw.split("//").next().unwrap_or("");
            let head = line.split_once('=').filter(|(n, _)| {
                !line.starts_with(char::is_whitespace)
                    && !n.trim().is_empty()
                    && n.trim().chars().all(|c| c.is_ascii_alphanumeric())
            });
            match head {
                Some((n, rest)) => rules.push(Rule {
                    name: n.trim().to_string(),
                    body: rest.trim().to_string(),
                    file: file.clone(),
                }),
                None => {
                    if let Some(last) = rules.last_mut() {
                        last.body.push(' ');
                        last.body.push_str(line.trim());
                    }
                }
            }
        }
        out.extend(rules);
    }
    out
}

/// The `SyntaxKind` whose `Debug` name is `name`.
pub fn kind_named(name: &str) -> Option<SyntaxKind> {
    SyntaxKind::ALL
        .iter()
        .copied()
        .find(|k| format!("{k:?}") == name)
}

/// A tree description: a node with children, or a token with its text.
pub enum T {
    N(SyntaxKind, Vec<T>),
    K(SyntaxKind, &'static str),
}

/// A node.
pub fn n(kind: SyntaxKind, children: Vec<T>) -> T {
    T::N(kind, children)
}

/// A token.
pub fn k(kind: SyntaxKind, text: &'static str) -> T {
    T::K(kind, text)
}

/// A keyword (a `WORD` token).
pub fn kw(text: &'static str) -> T {
    T::K(SyntaxKind::WORD, text)
}

/// A single space.
pub fn ws() -> T {
    T::K(SyntaxKind::WHITESPACE, " ")
}

fn push(b: &mut GreenNodeBuilder<'static>, t: &T) {
    match t {
        T::N(kind, children) => {
            b.start_node(SqlLanguage::kind_to_raw(*kind));
            for c in children {
                push(b, c);
            }
            b.finish_node();
        }
        T::K(kind, text) => b.token(SqlLanguage::kind_to_raw(*kind), text),
    }
}

/// The red tree of `t` (rooted at a node).
pub fn build(t: &T) -> SyntaxNode {
    let mut b = GreenNodeBuilder::new();
    push(&mut b, t);
    SyntaxNode::new_root(b.finish())
}
