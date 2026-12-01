//! Client-command arguments end at the end of their line (Task 9; ledger :274, :568): the
//! shipped EOL half (`splitter.rs` client-command arm, `client.rs::{line_end, delimiter_arg}`)
//! is pinned as regression tests, plus the BOM and stored-procedure cases.

use sql_dialect::{ClientFlavor, DialectCtx, DialectId};
use sql_split::{ClientKind, Split, SplitMode, SplitStart, split_from};

fn run(text: &str, id: DialectId, flavor: ClientFlavor) -> Split {
    split_from(
        text,
        &DialectCtx::new(id, None),
        flavor,
        SplitMode::Execution,
        &SplitStart::default(),
    )
}

fn stmts<'a>(text: &'a str, s: &Split) -> Vec<&'a str> {
    s.statements().map(|st| &text[st.strict]).collect()
}

#[test]
fn delimiter_argument_ends_at_eol() {
    let text = "DELIMITER $$\nSELECT 1$$";
    let s = run(text, DialectId::MySql, ClientFlavor::MySqlCli);
    assert_eq!(stmts(text, &s), ["SELECT 1"]);
    // The argument stops at the line end even when more text follows.
    let text = "DELIMITER $$ \nSELECT 1; SELECT 2$$\nSELECT 3$$\n";
    let s = run(text, DialectId::MySql, ClientFlavor::MySqlCli);
    assert_eq!(stmts(text, &s), ["SELECT 1; SELECT 2", "SELECT 3"]);
}

#[test]
fn sqlite_dot_command_argument_ends_at_eol() {
    let text = ".mode csv; SELECT 9\nSELECT 1;\nSELECT 2;";
    let s = run(text, DialectId::Sqlite, ClientFlavor::Sqlite3);
    assert_eq!(stmts(text, &s), ["SELECT 1", "SELECT 2"]);
    assert_eq!(s.client.len(), 1);
    assert_eq!(&text[s.client[0].range], ".mode csv; SELECT 9");
    assert_eq!(s.client[0].kind, ClientKind::Command);
}

#[test]
fn bom_after_client_command_is_trivia() {
    let text = "DELIMITER $$\n\u{feff}SELECT 1$$\n";
    let s = run(text, DialectId::MySql, ClientFlavor::MySqlCli);
    assert_eq!(stmts(text, &s), ["SELECT 1"]);
    // psql: the same after a backslash command.
    let text = "\\echo hi\n\u{feff}SELECT 1;\n";
    let s = run(text, DialectId::Postgres, ClientFlavor::Psql);
    assert_eq!(stmts(text, &s), ["SELECT 1"]);
}

#[test]
fn mysql_procedure_begin_end_under_delimiter_is_one_statement() {
    let text = "DELIMITER //\nCREATE PROCEDURE p()\nBEGIN\n  SELECT 1;\n  SELECT 2;\nEND//\nDELIMITER ;\nCALL p();\n";
    let s = run(text, DialectId::MySql, ClientFlavor::MySqlCli);
    assert_eq!(
        stmts(text, &s),
        [
            "CREATE PROCEDURE p()\nBEGIN\n  SELECT 1;\n  SELECT 2;\nEND",
            "CALL p()"
        ]
    );
}

#[test]
fn bom_path_keeps_the_rest_of_a_mid_line_command_line() {
    // psql `\;`: the rest of its line is SQL, and a `/*` there hides the next lines.
    let text = "SELECT 1 \\; SELECT 2;\n\u{feff}SELECT 3;\n";
    let s = run(text, DialectId::Postgres, ClientFlavor::Psql);
    assert!(stmts(text, &s).iter().any(|t| t.contains("SELECT 2")));
    for (text, id, fl) in [
        (
            "\\echo a \\\\ /*\n\u{feff}DROP TABLE t; */ SELECT 1;\n",
            DialectId::Postgres,
            ClientFlavor::Psql,
        ),
        (
            "\\echo a \\\\ SELECT '\n\u{feff}; DROP TABLE t; ';\n",
            DialectId::Postgres,
            ClientFlavor::Psql,
        ),
        (
            "SELECT 1\\G SELECT /*\n\u{feff}; DROP TABLE t; */ 2;\n",
            DialectId::MySql,
            ClientFlavor::MySqlCli,
        ),
    ] {
        let s = run(text, id, fl);
        assert!(
            !stmts(text, &s)
                .iter()
                .any(|t| t.trim_start_matches('\u{feff}').starts_with("DROP")),
            "{text:?}"
        );
    }
}

#[test]
fn consecutive_boms_and_a_bom_before_delimiter_are_trivia() {
    let text = "DELIMITER $$\n\u{feff}\u{feff}SELECT 1$$\n";
    let s = run(text, DialectId::MySql, ClientFlavor::MySqlCli);
    assert_eq!(stmts(text, &s), ["SELECT 1"]);
    let text = "DELIMITER $$\n\u{feff}DELIMITER ;\nSELECT 1;\n";
    let s = run(text, DialectId::MySql, ClientFlavor::MySqlCli);
    assert_eq!(stmts(text, &s), ["SELECT 1"]);
}
