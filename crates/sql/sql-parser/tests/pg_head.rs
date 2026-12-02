//! M5 Task 14b: PostgreSQL's rows of `statement_head` (P-3, M7's source edits): `CREATE [OR
//! REPLACE] VIEW|FUNCTION|PROCEDURE|TRIGGER` read without the body.

#[path = "support/core.rs"]
mod core;

use core::*;
use sql_ident::{Ident, QualifiedName};
use sql_parser::{ParamMode, StmtHead, statement_head};
use sql_syntax::StmtKind;

/// `statement_head` on a big-stack thread (callers hop to the parse pool first).
fn head(text: &str) -> Option<StmtHead> {
    let text = text.to_string();
    big(move || statement_head(&text, &pg()))
}

fn qn(parts: &[(&str, bool)]) -> QualifiedName {
    QualifiedName {
        parts: parts
            .iter()
            .map(|(t, q)| Ident {
                text: (*t).into(),
                quoted: *q,
            })
            .collect(),
    }
}

fn slice(text: &str, r: sql_text::TextRange) -> &str {
    &text[usize::from(r.start())..usize::from(r.end())]
}

#[test]
fn pg_statement_head_reads_name_args_returns() {
    let text = "CREATE OR REPLACE FUNCTION app.f(a int, OUT b text) RETURNS SETOF t AS $$ SELECT 1 $$ LANGUAGE sql";
    let h = head(text).expect("a function head");
    assert_eq!(h.kind, StmtKind::CreateFunction);
    assert!(h.or_replace);
    assert_eq!(h.name, qn(&[("app", false), ("f", false)]));
    assert_eq!(h.args.len(), 2);
    assert_eq!(
        h.args[0].name,
        Some(Ident {
            text: "a".into(),
            quoted: false
        })
    );
    assert_eq!(slice(text, h.args[0].type_text), "int");
    assert_eq!(h.args[0].mode, None);
    assert_eq!(
        h.args[1].name,
        Some(Ident {
            text: "b".into(),
            quoted: false
        })
    );
    assert_eq!(slice(text, h.args[1].type_text), "text");
    assert_eq!(h.args[1].mode, Some(ParamMode::Out));
    assert_eq!(slice(text, h.returns.unwrap()), "RETURNS SETOF t");
    assert_eq!(h.trigger_table, None);

    // Unnamed, multi-word and array types, modes, defaults; a quoted name; a procedure.
    let text = "CREATE PROCEDURE \"My\".p(INOUT x double precision, VARIADIC int[], IN OUT y text DEFAULT 'a') LANGUAGE plpgsql AS $$ BEGIN END $$";
    let h = head(text).expect("a procedure head");
    assert_eq!(h.kind, StmtKind::CreateProcedure);
    assert!(!h.or_replace);
    assert_eq!(h.name, qn(&[("My", true), ("p", false)]));
    let types: Vec<&str> = h.args.iter().map(|a| slice(text, a.type_text)).collect();
    assert_eq!(types, ["double precision", "int[]", "text"]);
    let modes: Vec<_> = h.args.iter().map(|a| a.mode).collect();
    assert_eq!(
        modes,
        [
            Some(ParamMode::InOut),
            Some(ParamMode::Variadic),
            Some(ParamMode::InOut)
        ]
    );
    assert_eq!(h.args[1].name, None);
    assert_eq!(h.returns, None);

    // A view.
    let h = head("CREATE OR REPLACE TEMP VIEW s.v (a) AS SELECT 1").expect("a view head");
    assert_eq!(h.kind, StmtKind::CreateView);
    assert!(h.or_replace);
    assert_eq!(h.name, qn(&[("s", false), ("v", false)]));
    assert!(h.args.is_empty() && h.returns.is_none() && h.trigger_table.is_none());

    // An error in the body does not hide the head (M7 edits sources the grammar may not read):
    // a view whose query does not parse, a function with an option the tree has no place for.
    let h = head("CREATE VIEW v AS SELECT FROM WHERE").expect("the head before the body");
    assert_eq!(h.name, qn(&[("v", false)]));
    let h = head("CREATE FUNCTION f(a int) RETURNS int LANGUAGE sql TRANSFORM FOR TYPE int AS 'x'")
        .expect("the head before the options");
    assert_eq!(h.args.len(), 1);
    // An error in the head hides it.
    assert!(head("CREATE FUNCTION f(a t.c%TYPE) RETURNS int AS 'x'").is_none());
    assert!(head("CREATE FUNCTION f(a int RETURNS int AS 'x'").is_none());
}

#[test]
fn pg_trigger_head_has_its_table() {
    let h = head(
        "CREATE OR REPLACE TRIGGER audit AFTER INSERT OR UPDATE ON app.\"Orders\" FOR EACH ROW EXECUTE FUNCTION log()",
    )
    .expect("a trigger head");
    assert_eq!(h.kind, StmtKind::CreateTrigger);
    assert!(h.or_replace);
    assert_eq!(h.name, qn(&[("audit", false)]));
    assert_eq!(
        h.trigger_table,
        Some(qn(&[("app", false), ("Orders", true)]))
    );
    assert!(h.args.is_empty() && h.returns.is_none());
    // A constraint trigger reads its table, not the `FROM` table.
    let h = head(
        "CREATE CONSTRAINT TRIGGER c AFTER DELETE ON t FROM u DEFERRABLE FOR EACH ROW EXECUTE FUNCTION f()",
    )
    .expect("a constraint trigger head");
    assert_eq!(h.trigger_table, Some(qn(&[("t", false)])));
    // A trigger with no name has no head (the table is never taken for the name).
    assert!(head("CREATE TRIGGER 1 AFTER INSERT ON t EXECUTE FUNCTION f()").is_none());
}

#[test]
fn head_of_two_statements_is_none() {
    for text in [
        "CREATE VIEW v AS SELECT 1; CREATE VIEW w AS SELECT 2",
        "CREATE FUNCTION f() RETURNS int AS 'x' LANGUAGE sql; SELECT 1",
        "SELECT 1; CREATE VIEW v AS SELECT 1",
    ] {
        assert!(head(text).is_none(), "{text}");
    }
    // Not one of the four heads.
    for text in [
        "CREATE TABLE t (a int)",
        "CREATE MATERIALIZED VIEW m AS SELECT 1",
        "SELECT 1",
        "CREATE OR REPLACE RULE r AS ON INSERT TO t DO NOTHING",
        "",
    ] {
        assert!(head(text).is_none(), "{text}");
    }
    // ## m5-t14b-fr1: junk after the body without a `;` is not one statement; an error at the
    // body's first token (a view's `AS`) hides the head.
    for text in [
        "CREATE FUNCTION f() RETURNS int AS 'x' LANGUAGE sql DROP TABLE t",
        "CREATE TRIGGER g AFTER INSERT ON t EXECUTE FUNCTION f() CREATE VIEW v AS SELECT 1",
        "CREATE VIEW v AS SELECT 1 garbage garbage",
        "CREATE VIEW v (a, b AS SELECT 1",
    ] {
        assert!(head(text).is_none(), "{text}");
    }
    // One statement with its `;` and comments is still one.
    assert!(head("-- c\nCREATE VIEW v AS SELECT 1; -- d").is_some());
}
