//! Fuzz target `parse_mysql` (M5 Task 1a skeleton; nightly from Task 19, GC "Full test set"): the
//! own parser over MySQL and MariaDB text never panics and is lossless in every mode (alg/11 PARSE-02:
//! "always a lossless tree"), under the editor and the strict limits; whatever Strict accepts
//! has no error and hit no limit. The seeded PR form is `sql-parser`'s `lossless_props`
//! (feature `fuzz-props`, Task 4a).

#![no_main]

use libfuzzer_sys::fuzz_target;
use sql_dialect::{DialectCtx, DialectId};
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_syntax::{SyntaxNode, TextSize};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    for d in [
        DialectId::MySql,
        DialectId::MariaDb,
    ] {
        let ctx = DialectCtx::new(d, None);
        let marker = TextSize::try_from(text.len() / 2).unwrap_or_default();
        for (mode, limits) in [
            (ParseMode::Tolerant, Limits::EDITOR),
            (ParseMode::Probe { marker }, Limits::EDITOR),
            (ParseMode::Strict, Limits::STRICT),
        ] {
            let p = parse_statement(text, &ctx, mode, limits);
            let root = SyntaxNode::new_root(p.green.clone());
            assert_eq!(root.text().to_string(), text, "{d:?} {mode:?}: not lossless");
            if validate_strict(&p, &ctx).is_ok() {
                assert!(p.errors.is_empty(), "{d:?}: Strict accepted a tree with errors");
                assert!(p.limits_hit.is_none(), "{d:?}: Strict accepted a limit hit");
            }
        }
    }
});
