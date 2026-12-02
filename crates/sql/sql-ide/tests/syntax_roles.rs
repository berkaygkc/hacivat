//! M5 Task 24: L2 syntax roles from the own tree (UI-EDIT-11 step 2).

use sql_dialect::{DialectCtx, DialectId};
use sql_ide::{SyntaxRole, syntax_roles};
use sql_parser::{Limits, ParseMode, parse_statement};
use sql_text::{TextRange, TextSize};

fn ctx(d: DialectId) -> DialectCtx {
    DialectCtx::new(d, None)
}

/// The roles of `text` parsed under `d`, as `(token text, role)`.
fn roles(d: DialectId, text: &str) -> Vec<(String, SyntaxRole)> {
    let p = parse_statement(text, &ctx(d), ParseMode::Tolerant, Limits::EDITOR);
    let all = TextRange::up_to(TextSize::from(u32::try_from(text.len()).unwrap()));
    syntax_roles(&p, &ctx(d), all)
        .into_iter()
        .map(|(r, role)| {
            (
                text[usize::from(r.start())..usize::from(r.end())].to_owned(),
                role,
            )
        })
        .collect()
}

fn role_of(all: &[(String, SyntaxRole)], token: &str) -> Vec<SyntaxRole> {
    all.iter()
        .filter(|(t, _)| t == token)
        .map(|(_, r)| *r)
        .collect()
}

/// UI-EDIT-11 test 2: PostgreSQL's non-reserved `name`, `type`, `value` used as column names
/// are identifiers, not keywords; the keywords around them take no role (L1 stays).
#[test]
fn name_and_type_columns_are_identifiers_not_keywords() {
    let r = roles(
        DialectId::Postgres,
        "SELECT name, type, value FROM settings",
    );
    assert_eq!(
        r,
        [
            ("name".to_owned(), SyntaxRole::KeywordAsIdentifier),
            ("type".to_owned(), SyntaxRole::KeywordAsIdentifier),
            ("value".to_owned(), SyntaxRole::KeywordAsIdentifier),
            ("settings".to_owned(), SyntaxRole::Name),
        ]
    );
    // A column definition's name too; its type keeps a type role.
    let r = roles(DialectId::Postgres, "CREATE TABLE t (name text, type int)");
    assert_eq!(role_of(&r, "name"), [SyntaxRole::KeywordAsIdentifier]);
    assert_eq!(role_of(&r, "type"), [SyntaxRole::KeywordAsIdentifier]);
    assert_eq!(role_of(&r, "text"), [SyntaxRole::Type]);
    assert_eq!(role_of(&r, "int"), [SyntaxRole::Type]);
    assert!(role_of(&r, "CREATE").is_empty() && role_of(&r, "TABLE").is_empty());
    // A quoted name keeps its lexical class: no name role.
    let r = roles(DialectId::Postgres, "SELECT \"select\" FROM t");
    assert!(role_of(&r, "\"select\"").is_empty(), "{r:?}");
}

/// Type names after `::` and `CAST … AS`, spelled with names or with keywords; a type's
/// modifiers keep their own class.
#[test]
fn cast_target_is_a_type_role() {
    let r = roles(
        DialectId::Postgres,
        "SELECT CAST(a AS text), b::int, c::double precision, d::numeric(10, 2) FROM t",
    );
    assert_eq!(role_of(&r, "text"), [SyntaxRole::Type]);
    assert_eq!(role_of(&r, "int"), [SyntaxRole::Type]);
    assert_eq!(role_of(&r, "double"), [SyntaxRole::Type]);
    assert_eq!(role_of(&r, "precision"), [SyntaxRole::Type]);
    assert_eq!(role_of(&r, "numeric"), [SyntaxRole::Type]);
    assert!(role_of(&r, "10").is_empty() && role_of(&r, "2").is_empty());
    assert!(role_of(&r, "CAST").is_empty() && role_of(&r, "AS").is_empty());
    assert_eq!(role_of(&r, "a"), [SyntaxRole::Name]);
    let r = roles(DialectId::MySql, "SELECT CAST(a AS UNSIGNED) FROM t");
    assert_eq!(role_of(&r, "UNSIGNED"), [SyntaxRole::Type], "{r:?}");
}

/// Calls, CTE names, aliases and labels (UI-EDIT-11 step 2's list).
#[test]
fn calls_ctes_aliases_and_labels_get_their_roles() {
    let r = roles(
        DialectId::Postgres,
        "WITH totals AS (SELECT 1) SELECT count(*), s.f(1) AS x, left(a, 2) FROM totals AS u(v)",
    );
    assert_eq!(role_of(&r, "totals"), [SyntaxRole::Cte, SyntaxRole::Name]);
    assert_eq!(role_of(&r, "count"), [SyntaxRole::Function]);
    // The schema of a call is a name, the last part the function.
    assert_eq!(role_of(&r, "s"), [SyntaxRole::Name]);
    assert_eq!(role_of(&r, "f"), [SyntaxRole::Function]);
    assert_eq!(role_of(&r, "x"), [SyntaxRole::Alias]);
    assert_eq!(role_of(&r, "u"), [SyntaxRole::Alias]);
    assert_eq!(role_of(&r, "v"), [SyntaxRole::Alias]);
    // A name before `(` that is no call (L1's function guess) is a name.
    let r = roles(DialectId::Postgres, "INSERT INTO t(a) VALUES (1)");
    assert_eq!(role_of(&r, "t"), [SyntaxRole::Name]);
    let r = roles(
        DialectId::MySql,
        "CREATE PROCEDURE p()\nBEGIN\n  l1: LOOP\n    LEAVE l1;\n  END LOOP l1;\nEND",
    );
    assert_eq!(
        role_of(&r, "l1"),
        [SyntaxRole::Label, SyntaxRole::Label, SyntaxRole::Label]
    );
}

/// Every significant token of an `ERROR` node takes the error role, whatever else it is.
#[test]
fn error_nodes_take_the_error_role() {
    let r = roles(DialectId::Postgres, "SELECT a FROM t WHERE x = 1 ORDE name");
    assert_eq!(role_of(&r, "ORDE"), [SyntaxRole::Error]);
    assert_eq!(role_of(&r, "name"), [SyntaxRole::Error]);
    assert_eq!(role_of(&r, "a"), [SyntaxRole::Name]);
    // Only tokens touching the asked range.
    let text = "SELECT name, type FROM t";
    let p = parse_statement(
        text,
        &ctx(DialectId::Postgres),
        ParseMode::Tolerant,
        Limits::EDITOR,
    );
    let r = syntax_roles(
        &p,
        &ctx(DialectId::Postgres),
        TextRange::new(TextSize::from(13), TextSize::from(15)),
    );
    assert_eq!(
        r,
        [(
            TextRange::new(TextSize::from(13), TextSize::from(17)),
            SyntaxRole::KeywordAsIdentifier
        )]
    );
}
