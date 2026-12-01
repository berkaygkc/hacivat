//! `cargo xtask gen-syntax [--check]` (M5 Task 3): reads `crates/sql/sql-parser/grammar/*.ungram`
//! (the complete `core.ungram` and the per-dialect fragments) and writes
//! `crates/sql/sql-syntax/src/generated/{kinds,nodes,visit}.rs`; `--check` fails when they are
//! stale (the `gen-pg-visitor --check` precedent).
//!
//! ## m5-t01a-seams: Task 1a's skeleton reads and validates the grammar files with `ungrammar`,
//! then exits 2 (`not_yet`) until Task 3 writes the generator.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The grammar directory, relative to the workspace root.
pub const GRAMMAR_DIR: &str = "crates/sql/sql-parser/grammar";

/// Every `*.ungram` file of `dir`, sorted (`core.ungram` first).
pub fn grammar_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ungram"))
        .collect();
    files.sort_by_key(|p| (p.file_name() != Some("core.ungram".as_ref()), p.clone()));
    Ok(files)
}

/// Parses one grammar file; the error names the file.
pub fn read_grammar(path: &Path) -> Result<ungrammar::Grammar, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    text.parse::<ungrammar::Grammar>()
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub fn run() -> ExitCode {
    let dir = crate::workspace_root().join(GRAMMAR_DIR);
    let files = match grammar_files(&dir) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("gen-syntax: {}: {e}", dir.display());
            return ExitCode::FAILURE;
        }
    };
    for f in &files {
        if let Err(e) = read_grammar(f) {
            eprintln!("gen-syntax: {e}");
            return ExitCode::FAILURE;
        }
    }
    crate::not_yet("gen-syntax", "M5 Task 3")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The complete core grammar is valid ungrammar, and every rule it names is defined in it
    /// (the dialect fragments add new nodes only).
    #[test]
    fn core_ungram_parses_and_is_closed() {
        let dir = crate::workspace_root().join(GRAMMAR_DIR);
        let files = grammar_files(&dir).unwrap();
        assert_eq!(
            files.first().and_then(|p| p.file_name()),
            Some("core.ungram".as_ref())
        );
        let g = read_grammar(&files[0]).unwrap();
        let names: Vec<&str> = g.iter().map(|n| g[n].name.as_str()).collect();
        assert!(names.len() > 200, "{}", names.len());
        for must in ["SourceFile", "Stmt", "SelectStmt", "Expr", "UnknownStmt"] {
            assert!(names.contains(&must), "{must}");
        }
        // Every token literal is a keyword (upper-case word), punctuation or a generic token.
        let generic = ["op", "ident", "string", "number", "param", "var"];
        for t in g.tokens() {
            let s = g[t].name.as_str();
            let keyword = s
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit());
            let punct = ["(", ")", "[", "]", ",", ";", ".", "::"].contains(&s);
            assert!(keyword || punct || generic.contains(&s), "token {s:?}");
        }
    }
}
