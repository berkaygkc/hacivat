//! M5 Task 15 hostile review: tests the implementer did not write.

#[path = "support/core.rs"]
mod core;

use core::*;
use sql_parser::mysql_hints::optimizer_hints;
use sql_parser::validate_strict;
use sql_syntax::StmtKind;

/// The hint reader treats `\` as an escape inside '…' and "…"; MySQL's hint scanner (Inferred:
/// sql_lex_hints, doubled quotes only) does not, and its hint parser keeps the hints before a
/// syntax error. Each body below hides a SET_VAR from `set_vars()` (Ok, empty) while the
/// server reads it. Fail closed: a SET_VAR or a HintError, never Ok([]).
#[test]
fn hint_reader_never_hides_a_set_var_behind_a_backslash() {
    for text in [
        "DELETE /*+ QB_NAME(\"\\\") SET_VAR(foreign_key_checks=OFF) QB_NAME(\\\"\") */ FROM parent",
        "DELETE /*+ QB_NAME('\\') SET_VAR(foreign_key_checks=OFF) QB_NAME(\\'') */ FROM parent",
        "INSERT /*+ BKA('\\') SET_VAR(unique_checks=0) BKA('\\'') */ INTO t VALUES (1)",
    ] {
        let ctx = mysql();
        let s = strict(text, ctx);
        let kind = validate_strict(&s, &ctx);
        let r = root(&tolerant(text, ctx));
        let hints = optimizer_hints(&r);
        assert_eq!(hints.len(), 1, "{text}");
        let got = hints[0].set_vars();
        assert!(
            kind.is_err() || got.is_err() || got.as_ref().is_ok_and(|v| !v.is_empty()),
            "Strict {kind:?}, set_vars {got:?}: a SET_VAR the server applies is hidden\n{text}"
        );
    }
}

/// Multi-table UPDATE with ORDER BY / LIMIT: the servers refuse it with ER_WRONG_USAGE after
/// the parse. ## m5-t16c (named exception; server evidence, Task 20's differential, CI run
/// 46968950308: MySQL answered 1146, MariaDB 1792 first, after reading the whole statement): the
/// grammar reads it, a partition list or an index hint before the second table changes nothing,
/// and it is an `Update` like any other.
#[test]
fn multi_table_update_with_limit_after_partition_or_index_hint_is_an_update() {
    for text in [
        "UPDATE t PARTITION (p0), u SET t.a = 1 LIMIT 1",
        "UPDATE t USE INDEX (i), u SET t.a = 1 ORDER BY t.a LIMIT 1",
        "UPDATE t x USE INDEX (i), u SET x.a = 1 LIMIT 1",
        "UPDATE t AS x FORCE INDEX (i) JOIN u ON x.a = u.a SET x.a = 1 LIMIT 1",
    ] {
        let s = strict(text, mysql());
        assert_eq!(
            validate_strict(&s, &mysql()),
            Ok(StmtKind::Update),
            "{text}"
        );
    }
}
