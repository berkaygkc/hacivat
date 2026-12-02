//! M5 Task 16: MySQL's and MariaDB's rows of `statement_head` (P-3, M7's source edits): `CREATE
//! [OR REPLACE] [ALGORITHM = …] [DEFINER = …] [SQL SECURITY …] VIEW`, `PROCEDURE`/`FUNCTION`
//! (name, parameters with `IN`/`OUT`/`INOUT`, `RETURNS`), `TRIGGER … ON <table>`, read without
//! their bodies.

#[path = "support/core.rs"]
mod core;

use core::*;
use sql_ident::{Ident, QualifiedName};
use sql_parser::{ParamMode, StmtHead, statement_head};
use sql_syntax::StmtKind;

fn q(parts: &[(&str, bool)]) -> QualifiedName {
    QualifiedName {
        parts: parts
            .iter()
            .map(|(t, quoted)| Ident {
                text: (*t).into(),
                quoted: *quoted,
            })
            .collect(),
    }
}

fn head(text: &str, ctx: sql_dialect::DialectCtx) -> Option<StmtHead> {
    let t = text.to_string();
    big(move || statement_head(&t, &ctx))
}

#[test]
fn mysql_statement_head_reads_view_function_trigger() {
    // The plan's case.
    let text =
        "CREATE DEFINER=`a`@`%` TRIGGER tr BEFORE INSERT ON app.t FOR EACH ROW SET NEW.x = 1";
    let h = head(text, mysql()).unwrap();
    assert_eq!(h.kind, StmtKind::CreateTrigger);
    assert!(!h.or_replace);
    assert_eq!(h.name, q(&[("tr", false)]));
    assert_eq!(h.trigger_table, Some(q(&[("app", false), ("t", false)])));
    assert!(h.args.is_empty() && h.returns.is_none());

    let text = "CREATE OR REPLACE ALGORITHM = MERGE DEFINER = CURRENT_USER SQL SECURITY INVOKER VIEW `db`.v AS SELECT 1";
    let h = head(text, mysql()).unwrap();
    assert_eq!(h.kind, StmtKind::CreateView);
    assert!(h.or_replace);
    assert_eq!(h.name, q(&[("db", true), ("v", false)]));
    assert_eq!(h.trigger_table, None);

    let text = "CREATE DEFINER = 'u'@'%' FUNCTION app.f(a INT, b VARCHAR(10)) RETURNS DECIMAL(10, 2) DETERMINISTIC RETURN a";
    let h = head(text, mysql()).unwrap();
    assert_eq!(h.kind, StmtKind::CreateFunction);
    assert_eq!(h.name, q(&[("app", false), ("f", false)]));
    assert_eq!(h.args.len(), 2);
    assert_eq!(h.args[0].name.as_ref().unwrap().text.as_ref(), "a");
    assert_eq!(&text[h.args[0].type_text], "INT");
    assert_eq!(&text[h.args[1].type_text], "VARCHAR(10)");
    assert_eq!(h.args[0].mode, None);
    assert_eq!(&text[h.returns.unwrap()], "RETURNS DECIMAL(10, 2)");

    let text = "CREATE PROCEDURE p(IN a INT, OUT b TEXT, INOUT c BIGINT UNSIGNED, d INT) BEGIN END";
    let h = head(text, mariadb()).unwrap();
    assert_eq!(h.kind, StmtKind::CreateProcedure);
    let modes: Vec<Option<ParamMode>> = h.args.iter().map(|a| a.mode).collect();
    assert_eq!(
        modes,
        [
            Some(ParamMode::In),
            Some(ParamMode::Out),
            Some(ParamMode::InOut),
            None
        ]
    );
    assert_eq!(&text[h.args[2].type_text], "BIGINT UNSIGNED");
    let h = head("CREATE OR REPLACE PROCEDURE p() SELECT 1", mariadb()).unwrap();
    assert!(h.or_replace && h.args.is_empty());
}

/// An error inside the body does not hide the head; one before it, junk after the body, a second
/// statement, another kind or a lexer error does.
#[test]
fn mysql_head_is_none_unless_the_text_is_one_head() {
    // The body's error (`SELECT FROM`) is after the head.
    assert!(head("CREATE PROCEDURE p() BEGIN SELECT FROM; END", mysql()).is_some());
    assert!(head("CREATE VIEW v AS SELECT FROM", mysql()).is_some());
    for text in [
        "CREATE PROCEDURE p(IN) BEGIN END",
        "CREATE VIEW AS SELECT 1",
        "CREATE VIEW v AS SELECT 1; SELECT 2",
        "CREATE TABLE t (a INT)",
        "CREATE VIEW v AS SELECT 1 FROM t WITH CHECK OPTION extra",
        "CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW SET @a = 'x",
        "SELECT 1",
    ] {
        assert!(head(text, mysql()).is_none(), "{text}");
    }
}
