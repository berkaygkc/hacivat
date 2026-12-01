//! M5 Task 3: the checked-in `src/generated/**` is what `cargo xtask gen-syntax` writes from
//! the grammar files today (GC "Generated files": never hand-merged, CI fails when stale).

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::grammar_files;

const GENERATED: [&str; 3] = ["kinds.rs", "nodes.rs", "visit.rs"];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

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
fn grammar_digest(files: &[PathBuf]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for f in files {
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        let text = read_lf(f);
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

/// A fresh, empty directory under Cargo's per-target temporary directory.
fn temp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sql-syntax-codegen-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs `cargo xtask gen-syntax --grammar <grammar> --out <out>` (the real generator, built by
/// the same cargo), and fails on a non-zero exit.
fn run_generator(grammar: &Path, out: &Path) {
    let status = Command::new(env!("CARGO"))
        .current_dir(workspace_root())
        .args(["run", "--locked", "--offline", "-q", "-p", "xtask", "--"])
        .arg("gen-syntax")
        .arg("--grammar")
        .arg(grammar)
        .arg("--out")
        .arg(out)
        .status()
        .expect("cargo runs");
    assert!(status.success(), "gen-syntax failed: {status}");
}

#[test]
fn generated_code_is_fresh() {
    // The cheap check first: each generated file names the digest of the grammar it was
    // generated from.
    let files = grammar_files();
    let digest = grammar_digest(&files);
    for f in GENERATED {
        let text = read_lf(&generated_dir().join(f));
        assert_eq!(
            text.lines().next(),
            Some(digest.as_str()),
            "src/generated/{f} is stale: run `cargo xtask gen-syntax`"
        );
    }

    // The generator itself, into a temporary directory, diffed with the checked-in files.
    let out = temp_dir("fresh");
    run_generator(&support::grammar_dir(), &out);
    for f in GENERATED {
        assert!(
            read_lf(&out.join(f)) == read_lf(&generated_dir().join(f)),
            "src/generated/{f} differs from the generator's output: run `cargo xtask gen-syntax`"
        );
    }

    // A node added in a dialect fragment without regenerating makes the files stale.
    let grammar = temp_dir("grammar");
    for f in &files {
        std::fs::copy(f, grammar.join(f.file_name().unwrap())).unwrap();
    }
    std::fs::write(
        grammar.join("pg_probe.ungram"),
        "// A fragment node.\nProbeOnlyStmt =\n  'PROBE' Expr\n",
    )
    .unwrap();
    let probe_out = temp_dir("probe");
    run_generator(&grammar, &probe_out);
    let kinds = read_lf(&probe_out.join("kinds.rs"));
    assert!(kinds.contains("PROBE_ONLY_STMT"));
    assert_ne!(kinds, read_lf(&generated_dir().join("kinds.rs")));
    assert_ne!(kinds.lines().next(), Some(digest.as_str()));
    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_dir_all(&grammar);
    let _ = std::fs::remove_dir_all(&probe_out);
}
