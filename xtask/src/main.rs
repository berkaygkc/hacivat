mod bench_report;
mod check_deps;
mod gen_sql;
mod l10n;
mod shot_diff;
mod tokens;
mod update_key;
mod vf;
// ## m2a-t11-docker
mod docker;
// ## m3a-t03-sql-tables
mod gen_sql_tables;
// ## m3b-t01a-seams: exit-2 stubs until their tasks (P7).
mod bench_sql;
mod fetch_pg_regress;
mod gen_fn_catalog;
mod gen_pg_visitor;
// ## m4-t01a-model: the system-catalog snapshots (exit-2 stubs but an empty `check`; Task 23).
mod minicat;
// ## m4b-demofix-4 (F19): the dev `.app` around a built binary.
mod bundle_macos;
// ## m5-t01a-seams: exit-2 stubs until their tasks (Task 3 `gen-syntax`, Task 43 `bench-ide`).
mod bench_ide;
mod gen_syntax;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The cargo workspace root: the parent of this crate's manifest directory. Every xtask test
/// that reads repository files resolves paths from here (F20).
pub fn workspace_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().unwrap_or(manifest).to_path_buf()
}

// ## m3b-t01a-seams
/// A command whose task has not landed: says which task fills it and exits 2.
pub fn not_yet(command: &str, owner: &str) -> ExitCode {
    eprintln!("xtask {command}: not implemented yet ({owner} fills it)");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("bench-report") => bench_report::run(),
        Some("check-deps") => check_deps::run(),
        Some("gen-sql") => gen_sql::run(),
        Some("l10n") => l10n::run(),
        Some("tokens") => tokens::run(),
        Some("check-update-key") => update_key::run(),
        Some("vf") => vf::run(),
        Some("shot-diff") => shot_diff::run(),
        // ## m2a-t11-docker
        Some("docker") => docker::run(),
        // ## m3a-t03-sql-tables
        Some("gen-sql-tables") => gen_sql_tables::run(),
        // ## m3b-t01a-seams
        Some("gen-pg-visitor") => gen_pg_visitor::run(),
        Some("gen-fn-catalog") => gen_fn_catalog::run(),
        Some("bench-sql") => bench_sql::run(),
        Some("fetch-pg-regress") => fetch_pg_regress::run(),
        // ## m4-t01a-model
        Some("minicat") => minicat::run(),
        // ## m4b-demofix-4 (F19)
        Some("bundle-macos") => bundle_macos::run(),
        // ## m5-t01a-seams
        Some("gen-syntax") => gen_syntax::run(),
        Some("bench-ide") => bench_ide::run(),
        other => {
            eprintln!(
                "unknown xtask command: {other:?}\navailable: bench-report, check-deps, check-update-key, docker, gen-sql, l10n, shot-diff, tokens, vf"
            );
            // ## m3a-t03-sql-tables
            eprintln!("also available: gen-sql-tables");
            // ## m3b-t01a-seams
            eprintln!(
                "also available: bench-sql, fetch-pg-regress, gen-fn-catalog, gen-pg-visitor"
            );
            // ## m4-t01a-model
            eprintln!("also available: minicat");
            // ## m4b-demofix-4 (F19)
            eprintln!("also available: bundle-macos");
            // ## m5-t01a-seams
            eprintln!("also available: bench-ide, gen-syntax");
            ExitCode::from(2)
        }
    }
}
