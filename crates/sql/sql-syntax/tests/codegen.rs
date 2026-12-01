//! M5 Task 3: the checked-in `src/generated/**` is what `cargo xtask gen-syntax` writes from
//! the grammar files today (GC "Generated files": never hand-merged, CI fails when stale).
//!
//! This test compares each file's digest line with the grammar (fix round 1 M4: digest only).
//! The full regeneration and diff is `xtask`'s `the_checked_in_files_are_fresh` and CI's
//! `gen-syntax --check`; `a_fragment_node_makes_the_files_stale` and
//! `run_in_check_reports_a_stale_file` cover the probe.

mod support;

use std::path::{Path, PathBuf};

use support::grammar_files;

const GENERATED: [&str; 4] = ["kinds.rs", "nodes.rs", "visit.rs", "visit_list.rs"];

fn generated_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/generated")
}

fn read_lf(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n")
}

/// FNV-1a 64 over every grammar file, in the generator's order (`core.ungram` first), each as
/// `<file name>\n<text with LF line ends>\n`.
fn grammar_digest(files: &[(String, String)]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, text) in files {
        for b in name
            .bytes()
            .chain(std::iter::once(b'\n'))
            .chain(text.bytes())
            .chain(std::iter::once(b'\n'))
        {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("// grammar-digest: fnv1a-64:{h:016x}")
}

#[test]
fn generated_code_is_fresh() {
    let files: Vec<(String, String)> = grammar_files()
        .iter()
        .map(|f| {
            (
                f.file_name().unwrap().to_string_lossy().into_owned(),
                read_lf(f),
            )
        })
        .collect();
    let digest = grammar_digest(&files);
    for f in GENERATED {
        let text = read_lf(&generated_dir().join(f));
        assert_eq!(
            text.lines().next(),
            Some(digest.as_str()),
            "src/generated/{f} is stale: run `cargo xtask gen-syntax`"
        );
    }
    // A fragment added without regenerating changes the digest, so the check above fails.
    let mut with_fragment = files.clone();
    with_fragment.push((
        "pg_probe.ungram".to_string(),
        "ProbeOnlyStmt =\n  'PROBE' Expr\n".to_string(),
    ));
    assert_ne!(grammar_digest(&with_fragment), digest);
}
