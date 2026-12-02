//! Throwaway hostile review test (M5 Task 14b): statement heads. Not for commit.
#[path = "support/core.rs"]
mod core;

use core::*;
use sql_parser::{StmtHead, statement_head};

fn head(text: &str) -> Option<StmtHead> {
    let text = text.to_string();
    big(move || statement_head(&text, &pg()))
}

fn slice(text: &str, r: sql_text::TextRange) -> &str {
    &text[usize::from(r.start())..usize::from(r.end())]
}

fn show(text: &str) {
    match head(text) {
        None => eprintln!("H None :: {text:?}"),
        Some(h) => {
            let args: Vec<String> = h
                .args
                .iter()
                .map(|a| {
                    format!(
                        "{:?}/{:?}/[{}]",
                        a.name.as_ref().map(|n| (&n.text, n.quoted)),
                        a.mode,
                        slice(text, a.type_text)
                    )
                })
                .collect();
            eprintln!(
                "H {:?} or_replace={} name={:?} args={:?} returns={:?} table={:?} :: {text:?}",
                h.kind,
                h.or_replace,
                h.name
                    .parts
                    .iter()
                    .map(|p| (&p.text, p.quoted))
                    .collect::<Vec<_>>(),
                args,
                h.returns.map(|r| slice(text, r)),
                h.trigger_table.as_ref().map(|t| t
                    .parts
                    .iter()
                    .map(|p| p.text.to_string())
                    .collect::<Vec<_>>()),
            );
        }
    }
}

#[test]
fn rv14b_heads() {
    for t in [
        "CREATE VIEW v AS SELECT 1; DROP TABLE t",
        "CREATE VIEW v AS SELEC 1; DROP TABLE t",
        "CREATE VIEW v AS SELECT (1; DROP TABLE t",
        "CREATE VIEW v AS SELECT 1 -- c\n; DROP TABLE t",
        "CREATE FUNCTION f() RETURNS int AS 'x' LANGUAGE sql DROP TABLE t",
        "CREATE FUNCTION f() RETURNS int AS $$ x $$ ; SELECT 1",
        "CREATE FUNCTION f() RETURNS int AS 'x' LANGUAGE sql; ",
        "CREATE FUNCTION f() RETURNS int AS 'x' ;;",
        "CREATE TRIGGER tr AFTER INSERT ON t EXECUTE FUNCTION f(); CREATE VIEW v AS SELECT 1",
        "CREATE TRIGGER tr AFTER INSERT ON t EXECUTE FUNCTION f() CREATE VIEW v AS SELECT 1",
        "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; END",
        "CREATE /*a*/ OR /*b*/ REPLACE FUNCTION /*c*/ \"s\" /*d*/ . /*e*/ \"f;g\" ( /*p*/ a /*q*/ int /*r*/ , OUT \"B\" text /*s*/ ) /*t*/ RETURNS /*u*/ SETOF t /*v*/ AS $$x$$",
        "CREATE FUNCTION f(a int DEFAULT 1, b text = 'x') RETURNS int AS 'x'",
        "CREATE FUNCTION f(int, text) RETURNS int AS 'x'",
        "CREATE FUNCTION f(a IN int, b OUT text) AS 'x'",
        "CREATE FUNCTION f(name text, value int, data int) RETURNS int AS 'x'",
        "CREATE FUNCTION f(\"a b\" int) RETURNS TABLE (a int, b text) AS 'x'",
        "CREATE FUNCTION f(a double precision, b character varying(3), c timestamp with time zone, d int[]) RETURNS int AS 'x'",
        "CREATE FUNCTION f(a int) RETURNS int -- c\n AS 'x'",
        "CREATE FUNCTION f(a int) RETURNS int\n/* c */LANGUAGE sql AS 'x'",
        "CREATE FUNCTION f(a int /* c */) RETURNS int AS 'x'",
        "CREATE VIEW data AS SELECT 1",
        "CREATE VIEW \"select\" AS SELECT 1",
        "CREATE FUNCTION name() RETURNS int AS 'x'",
        "CREATE PROCEDURE value(a int) AS 'x'",
        "CREATE TRIGGER value AFTER INSERT ON data EXECUTE FUNCTION f()",
        "CREATE TRIGGER tr BEFORE UPDATE OF a, b ON t FOR EACH ROW EXECUTE FUNCTION f()",
        "CREATE TRIGGER tr BEFORE UPDATE OF a, b OR DELETE ON s.\"T\" FOR EACH ROW EXECUTE FUNCTION f()",
        "CREATE CONSTRAINT TRIGGER tr AFTER UPDATE ON t FROM u NOT DEFERRABLE FOR EACH ROW EXECUTE FUNCTION f()",
        "CREATE TRIGGER tr AFTER INSERT ON t REFERENCING NEW TABLE AS n FOR EACH STATEMENT EXECUTE FUNCTION f()",
        "CREATE OR REPLACE RECURSIVE VIEW v (a) AS SELECT 1",
        "CREATE VIEW v (a, b AS SELECT 1",
        "CREATE VIEW U&\"\\0061\" AS SELECT 1",
        "CREATE VIEW a.b.c AS SELECT 1",
        "CREATE VIEW v AS SELECT 1 garbage garbage",
        "EXPLAIN CREATE VIEW v AS SELECT 1",
        "CREATE SCHEMA s CREATE VIEW v AS SELECT 1",
        "CREATE FUNCTION f(VARIADIC a int[]) RETURNS int AS 'x'",
        "CREATE FUNCTION f(IN OUT a int) RETURNS int AS 'x'",
        "CREATE FUNCTION f(a IN OUT int) RETURNS int AS 'x'",
        "CREATE FUNCTION f(INOUT int) RETURNS int AS 'x'",
        "CREATE FUNCTION f(out int) RETURNS int AS 'x'",
        "CREATE FUNCTION f(inout) RETURNS int AS 'x'",
        "CREATE FUNCTION f(a in) RETURNS int AS 'x'",
        "CREATE FUNCTION f() RETURNS SETOF int LANGUAGE sql AS 'x' RETURNS int",
        "\u{feff}CREATE VIEW v AS SELECT 1",
        "  /* lead */ CREATE VIEW v AS SELECT 1",
    ] {
        show(t);
    }
}
