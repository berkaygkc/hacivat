//! M5 Task 17: SQLite's rows of `statement_head` (P-3, M7's source edits): `CREATE [TEMP] VIEW`
//! and `CREATE [TEMP] TRIGGER … ON <table>` read without their bodies. SQLite has no functions,
//! procedures or `OR REPLACE`; anything but exactly one view or trigger is `None`.

#[path = "support/core.rs"]
mod core;

use core::big;
use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_ident::{Ident, QualifiedName};
use sql_parser::{StmtHead, statement_head};
use sql_syntax::StmtKind;

fn lite() -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, Some(ServerVersion::new(3, 54, 1)))
}

fn head(text: &str) -> Option<StmtHead> {
    let text = text.to_string();
    big(move || statement_head(&text, &lite()))
}

fn qn(parts: &[(&str, bool)]) -> QualifiedName {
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

#[test]
fn sqlite_statement_head_reads_view_and_trigger() {
    let h = head("CREATE TEMP VIEW IF NOT EXISTS main.v (a, b) AS SELECT 1, 2").unwrap();
    assert_eq!(
        h,
        StmtHead {
            kind: StmtKind::CreateView,
            or_replace: false,
            name: qn(&[("main", false), ("v", false)]),
            args: Vec::new(),
            returns: None,
            trigger_table: None,
        }
    );
    let h = head(
        "CREATE TRIGGER \"Audit Trg\" AFTER UPDATE OF a ON [Order Items] FOR EACH ROW \
         BEGIN INSERT INTO log VALUES (new.a); END;",
    )
    .unwrap();
    assert_eq!(
        h,
        StmtHead {
            kind: StmtKind::CreateTrigger,
            or_replace: false,
            name: qn(&[("Audit Trg", true)]),
            args: Vec::new(),
            returns: None,
            trigger_table: Some(qn(&[("Order Items", true)])),
        }
    );
    // Comments and line breaks inside the head, a schema-qualified trigger and table.
    let h = head(
        "-- the audit trigger\nCREATE TEMPORARY TRIGGER temp.tr /* x */ BEFORE DELETE\n\
         ON main.t BEGIN SELECT RAISE(IGNORE); END",
    )
    .unwrap();
    assert_eq!(h.kind, StmtKind::CreateTrigger);
    assert_eq!(h.name, qn(&[("temp", false), ("tr", false)]));
    assert_eq!(h.trigger_table, Some(qn(&[("main", false), ("t", false)])));
    // The body is not read: a body the grammar does not take still has its head.
    let h = head("CREATE VIEW v AS SELECT a IN t FROM u").unwrap();
    assert_eq!(h.name, qn(&[("v", false)]));
    let h = head("CREATE TRIGGER tr INSERT ON t BEGIN SELECT a IN t FROM u; END").unwrap();
    assert_eq!(h.trigger_table, Some(qn(&[("t", false)])));
    // `AFTER` falls back to a name where the trigger's name stands: a trigger named "AFTER"
    // with the default timing, as the server reads it.
    let h = head("CREATE TRIGGER AFTER INSERT ON t BEGIN SELECT 1; END").unwrap();
    assert_eq!(h.name, qn(&[("AFTER", false)]));
    assert_eq!(h.trigger_table, Some(qn(&[("t", false)])));
}

#[test]
fn anything_but_one_view_or_trigger_has_no_head() {
    for text in [
        "",
        "SELECT 1",
        "CREATE TABLE t (a)",
        "CREATE INDEX i ON t (a)",
        "CREATE VIRTUAL TABLE v USING m",
        "CREATE VIEW v AS SELECT 1; CREATE VIEW w AS SELECT 2",
        "CREATE VIEW v AS SELECT 1; DROP TABLE t",
        "CREATE OR REPLACE VIEW v AS SELECT 1",
        "CREATE MATERIALIZED VIEW v AS SELECT 1",
        "CREATE VIEW AS SELECT 1",
        "CREATE VIEW v SELECT 1",
        "CREATE VIEW v.w.x AS SELECT 1",
        "CREATE TRIGGER tr AFTER INSERT BEGIN SELECT 1; END",
        "CREATE TRIGGER tr AFTER ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER INSERT ON t BEGIN SELECT 1; END",
        "CREATE VIEW 'v' AS SELECT 1",
        "CREATE VIEW v AS SELECT 'unterminated",
    ] {
        assert_eq!(head(text), None, "{text}");
    }
}
