//! M5 Task 16d (R-M5-94): the plain reads the classifier switch (Task 26) would otherwise deny
//! (its pinned `switch_false_denials.tsv` read rows), read by the grammar with the trees the
//! classifier needs: a string alias is a name (`ALIAS`), an aggregate's `ORDER BY` is a node
//! whose expressions are walked, `x IN t` holds `t` as a `TABLE_REF`, `RETURNING` lists are
//! targets and `UPDATE … FROM` sources a `FROM_CLAUSE` beside the written target. Every form
//! here is one the servers read (Task 20's listings: CI run 46968950308 for MySQL 8.0.46/8.4.13
//! and MariaDB 10.6.28/10.11.19/11.4.13; the bundled SQLite 3.54.1); the near misses beside them
//! are forms the servers refuse (SQLite: checked on 3.54.1; MySQL/MariaDB: their grammar files
//! and manuals, Inferred).

#[path = "support/core.rs"]
mod core;
#[path = "support/mysql_stmt.rs"]
mod mysql_stmt;

use core::*;
use mysql_stmt::*;
use rowan::NodeOrToken;
use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_parser::ParseErrorCode as E;
use sql_syntax::{StmtKind as S, SyntaxKind as K, SyntaxNode, meets_requirements};

// ---------------------------------------------------------------- helpers

/// `KIND(child child …)` with tokens as their text (trivia left out): the exact shape.
fn tree(n: &SyntaxNode) -> String {
    let mut out = format!("{:?}(", n.kind());
    let mut first = true;
    for c in n.children_with_tokens() {
        if c.kind().is_trivia() {
            continue;
        }
        if !first {
            out.push(' ');
        }
        first = false;
        match c {
            NodeOrToken::Node(n) => out.push_str(&tree(&n)),
            NodeOrToken::Token(t) => out.push_str(t.text()),
        }
    }
    out.push(')');
    out
}

/// The shape of the first `k` node of `text`'s Strict tree.
fn shape_of(text: &str, ctx: DialectCtx, k: K) -> String {
    let p = strict(text, ctx);
    let r = root(&p);
    tree(&find(&r, k).unwrap_or_else(|| panic!("{text}: no {k:?}\n{}", dump(&r))))
}

fn lite_at(v: Option<ServerVersion>) -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, v)
}

fn v(major: u16, minor: u16, patch: u16) -> Option<ServerVersion> {
    Some(ServerVersion::new(major, minor, patch))
}

/// Accepted on SQLite as `kind` (the bundled version and an unknown one), every node meeting
/// its rule.
fn lite_accepts(text: &str, kind: S) {
    for ctx in [lite_at(v(3, 54, 1)), lite_at(None)] {
        accepts_in(text, ctx, kind);
        for n in root(&strict(text, ctx)).descendants() {
            assert!(meets_requirements(&n), "{text}: {:?}", n.kind());
        }
    }
}

fn lite_rejects(text: &str) {
    rejects_in(text, lite_at(v(3, 54, 1)));
    rejects_in(text, lite_at(None));
}

// ---------------------------------------------------------------- SQLite

/// `as ::= AS nm | ids` with `nm` and `ids` taking a `STRING`: `SELECT a AS 'x'`, `SELECT a
/// 'x'`, `FROM t 'x'`, `FROM t AS 'x'`, a `RETURNING` target's alias. The string is the
/// `ALIAS`'s own token (a name), never an expression.
#[test]
fn sqlite_string_aliases_are_names() {
    for text in [
        "SELECT a AS 'x' FROM t",
        "SELECT a 'x' FROM t",
        "SELECT 1 'alias'",
        "SELECT * FROM t 'x'",
        "SELECT * FROM t AS 'x'",
        "SELECT * FROM t AS 'x' JOIN u 'y' ON 1",
    ] {
        lite_accepts(text, S::Select);
    }
    assert_eq!(
        shape_of("SELECT a AS 'x' FROM t", lite_at(None), K::TARGET),
        "TARGET(COLUMN_REF(QUALIFIED_NAME(NAME_REF(a))) ALIAS(AS 'x'))"
    );
    assert_eq!(
        shape_of("SELECT a 'x' FROM t", lite_at(None), K::TARGET),
        "TARGET(COLUMN_REF(QUALIFIED_NAME(NAME_REF(a))) ALIAS('x'))"
    );
    assert_eq!(
        shape_of("SELECT * FROM t 'x'", lite_at(None), K::TABLE_REF),
        "TABLE_REF(QUALIFIED_NAME(NAME_REF(t)) ALIAS('x'))"
    );
    lite_accepts("INSERT INTO t VALUES (1, 2) RETURNING a 'x'", S::Insert);
    lite_accepts("DELETE FROM t RETURNING a AS 'x'", S::Delete);
    // Near misses (3.54.1: syntax errors): two strings, a number, a string after `AS` twice.
    for text in [
        "SELECT a 'x' 'y' FROM t",
        "SELECT a AS 'x' 'y' FROM t",
        "SELECT a AS 1 FROM t",
        "SELECT * FROM t 'x' 'y'",
    ] {
        lite_rejects(text);
    }
}

/// SQLite's tokenizer reads `OVER`, `FILTER` and `WINDOW` as keywords only in their places
/// (`OVER` after `)` before `(` or a name, `FILTER` after `)` before `(`, `WINDOW` before `name
/// AS`), and `END` falls back to a name: elsewhere each is a bare alias.
#[test]
fn sqlite_fallback_words_are_bare_aliases() {
    for text in [
        "SELECT a end FROM t",
        "SELECT * FROM t over",
        "SELECT * FROM t filter",
        "SELECT a FROM t window",
        "SELECT a window FROM t",
        "SELECT a over FROM t",
        "SELECT a filter FROM t",
        "SELECT * FROM t end",
    ] {
        lite_accepts(text, S::Select);
    }
    assert_eq!(
        shape_of("SELECT a end FROM t", lite_at(None), K::TARGET),
        "TARGET(COLUMN_REF(QUALIFIED_NAME(NAME_REF(a))) ALIAS(NAME(end)))"
    );
    assert_eq!(
        shape_of("SELECT * FROM t over", lite_at(None), K::TABLE_REF),
        "TABLE_REF(QUALIFIED_NAME(NAME_REF(t)) ALIAS(NAME(over)))"
    );
    // The keywords keep their places: a named window, a window call, a filter.
    lite_accepts(
        "SELECT sum(a) OVER w FROM t WINDOW w AS (ORDER BY a)",
        S::Select,
    );
    lite_accepts("SELECT count(*) FILTER (WHERE a > 0) FROM t", S::Select);
    assert!(
        find(
            &root(&strict(
                "SELECT a FROM t WINDOW w AS (ORDER BY a)",
                lite_at(None)
            )),
            K::WINDOW_CLAUSE
        )
        .is_some()
    );
    // Near misses: `over (` after a name is a syntax error (the alias, then a bracket).
    lite_rejects("SELECT * FROM t over (a)");
    lite_rejects("SELECT a over (ORDER BY a) FROM t");
}

/// 3.44's aggregate `ORDER BY` (`idj LP distinct exprlist ORDER BY sortlist RP`): an
/// `ORDER_BY_CLAUSE` inside the call's `ARG_LIST`, its sort expressions walked like any other
/// (a subquery there is a `SUBQUERY_EXPR`). A known older version is a version gate.
#[test]
fn sqlite_aggregate_order_by() {
    for text in [
        "SELECT group_concat(a ORDER BY b) FROM t",
        "SELECT string_agg(a, ',' ORDER BY b DESC) FROM t",
        "SELECT count(DISTINCT a ORDER BY a) FROM t",
        "SELECT group_concat(ALL a ORDER BY b NULLS LAST, a COLLATE nocase) FROM t",
        "SELECT group_concat(a ORDER BY b) FILTER (WHERE a > 0) FROM t",
        "SELECT group_concat(a ORDER BY (SELECT max(b) FROM u)) FROM t",
    ] {
        lite_accepts(text, S::Select);
    }
    assert_eq!(
        shape_of(
            "SELECT group_concat(a ORDER BY b DESC) FROM t",
            lite_at(None),
            K::CALL_EXPR
        ),
        "CALL_EXPR(QUALIFIED_NAME(NAME_REF(group_concat)) ARG_LIST(( \
         ARG(COLUMN_REF(QUALIFIED_NAME(NAME_REF(a)))) \
         ORDER_BY_CLAUSE(ORDER BY SORT_ITEM(COLUMN_REF(QUALIFIED_NAME(NAME_REF(b))) DESC)) )))"
    );
    let r = root(&strict(
        "SELECT group_concat(a ORDER BY (SELECT max(b) FROM u)) FROM t",
        lite_at(None),
    ));
    let order = find(&r, K::ORDER_BY_CLAUSE).unwrap();
    assert!(find(&order, K::SUBQUERY_EXPR).is_some());
    let inner = find(&order, K::SELECT_STMT).unwrap();
    assert_eq!(
        tree(&find(&inner, K::TABLE_REF).unwrap()),
        "TABLE_REF(QUALIFIED_NAME(NAME_REF(u)))"
    );
    // 3.44.0 on; 3.43 is a version gate at `ORDER`.
    accepts_in(
        "SELECT group_concat(a ORDER BY b) FROM t",
        lite_at(v(3, 44, 0)),
        S::Select,
    );
    let old = tolerant(
        "SELECT group_concat(a ORDER BY b) FROM t",
        lite_at(v(3, 43, 2)),
    );
    assert_eq!(codes(&old), [E::VersionGate]);
    rejects_in(
        "SELECT group_concat(a ORDER BY b) FROM t",
        lite_at(v(3, 43, 2)),
    );
    // Near misses (3.44+ syntax errors): an empty sort list, two, after a star; a window call
    // with an aggregate `ORDER BY` (refused here: the server's check comes after its parse).
    for text in [
        "SELECT group_concat(a ORDER BY) FROM t",
        "SELECT group_concat(a ORDER BY b ORDER BY c) FROM t",
        "SELECT count(* ORDER BY a) FROM t",
        "SELECT group_concat(a ORDER BY b) OVER () FROM t",
    ] {
        lite_rejects(text);
    }
}

/// `expr COLLATE ids`: the collation may be a string (`COLLATE 'nocase'`), the
/// `COLLATE_EXPR`'s own token.
#[test]
fn sqlite_string_collation() {
    lite_accepts("SELECT a COLLATE 'nocase' FROM t", S::Select);
    lite_accepts("SELECT a FROM t ORDER BY a COLLATE 'nocase'", S::Select);
    assert_eq!(
        shape_of(
            "SELECT a COLLATE 'nocase' FROM t",
            lite_at(None),
            K::COLLATE_EXPR
        ),
        "COLLATE_EXPR(COLUMN_REF(QUALIFIED_NAME(NAME_REF(a))) COLLATE 'nocase')"
    );
    for text in [
        "SELECT a COLLATE 1 FROM t",
        "SELECT a COLLATE x'00' FROM t",
        "SELECT a COLLATE FROM t",
    ] {
        lite_rejects(text);
    }
}

/// `expr [NOT] IN [schema.]table` and `IN [schema.]table_function(args)`: the operand is a
/// `TABLE_REF` (a relation the statement reads) or a `FUNCTION_REF`.
#[test]
fn sqlite_in_a_table() {
    for text in [
        "SELECT 1 WHERE 1 IN t",
        "SELECT * FROM t WHERE a IN log",
        "SELECT a FROM t WHERE a NOT IN main.u",
        "SELECT 1 IN json_each('[1]')",
        "SELECT 1 IN main.json_each('[1]')",
        "SELECT 1 IN t()",
        "SELECT 1 IN t AND 2 IN u",
        "SELECT 1 IN t AS x",
    ] {
        lite_accepts(text, S::Select);
    }
    assert_eq!(
        shape_of("SELECT 1 WHERE 1 IN t", lite_at(None), K::IN_EXPR),
        "IN_EXPR(LITERAL(1) IN TABLE_REF(QUALIFIED_NAME(NAME_REF(t))))"
    );
    assert_eq!(
        shape_of(
            "SELECT a FROM t WHERE a NOT IN main.u",
            lite_at(None),
            K::IN_EXPR
        ),
        "IN_EXPR(COLUMN_REF(QUALIFIED_NAME(NAME_REF(a))) NOT IN \
         TABLE_REF(QUALIFIED_NAME(NAME_REF(main) . NAME_REF(u))))"
    );
    assert_eq!(
        shape_of("SELECT 1 IN json_each('[1]')", lite_at(None), K::IN_EXPR),
        "IN_EXPR(LITERAL(1) IN FUNCTION_REF(CALL_EXPR(QUALIFIED_NAME(NAME_REF(json_each)) \
         ARG_LIST(( ARG(LITERAL('[1]')) )))))"
    );
    // Near misses: a three-part name (3.54.1: a syntax error); a string names a table there
    // on the server, not read here (fail closed).
    for text in ["SELECT 1 IN main.t.u", "SELECT 1 IN 'x'"] {
        lite_rejects(text);
    }
}

/// A comma is a join operator to SQLite's parser (`joinop ::= COMMA | JOIN`), so `ON` and
/// `USING` may follow the table after it: `JOIN_EXPR { lhs JOIN_TYPE { ',' } rhs constraint }`.
#[test]
fn sqlite_comma_join_with_a_constraint() {
    for text in [
        "SELECT * FROM t, u ON t.a = u.a",
        "SELECT * FROM t, u USING (a)",
        "SELECT * FROM t, u USING (a) WHERE 1",
        "SELECT * FROM t JOIN u, v ON t.a = v.a",
        "SELECT * FROM t, (SELECT 1 a) s USING (a)",
        "SELECT * FROM t, json_each('[1]') j ON 1",
        "SELECT * FROM t NATURAL JOIN u, v USING (a)",
    ] {
        lite_accepts(text, S::Select);
    }
    assert_eq!(
        shape_of(
            "SELECT * FROM t, u ON t.a = u.a",
            lite_at(None),
            K::FROM_CLAUSE
        ),
        "FROM_CLAUSE(FROM JOIN_EXPR(TABLE_REF(QUALIFIED_NAME(NAME_REF(t))) JOIN_TYPE(,) \
         TABLE_REF(QUALIFIED_NAME(NAME_REF(u))) ON_CONSTRAINT(ON BIN_EXPR(\
         COLUMN_REF(QUALIFIED_NAME(NAME_REF(t) . NAME_REF(a))) BIN_OP(=) \
         COLUMN_REF(QUALIFIED_NAME(NAME_REF(u) . NAME_REF(a)))))))"
    );
    assert_eq!(
        shape_of(
            "SELECT * FROM t, u, v USING (a)",
            lite_at(None),
            K::FROM_CLAUSE
        ),
        "FROM_CLAUSE(FROM TABLE_REF(QUALIFIED_NAME(NAME_REF(t))) , JOIN_EXPR(\
         TABLE_REF(QUALIFIED_NAME(NAME_REF(u))) JOIN_TYPE(,) TABLE_REF(QUALIFIED_NAME(NAME_REF(v))) \
         USING_CONSTRAINT(USING COLUMN_LIST(( NAME_REF(a) )))))"
    );
    // A plain comma list stays one.
    assert_eq!(
        shape_of("SELECT * FROM t, u", lite_at(None), K::FROM_CLAUSE),
        "FROM_CLAUSE(FROM TABLE_REF(QUALIFIED_NAME(NAME_REF(t))) , \
         TABLE_REF(QUALIFIED_NAME(NAME_REF(u))))"
    );
    // Near misses (3.54.1): a constraint without a join, two constraints.
    for text in [
        "SELECT * FROM t ON 1",
        "SELECT * FROM t USING (a)",
        "SELECT * FROM t, u ON t.a = u.a ON 1",
        "SELECT * FROM t, u ON 1 USING (a)",
        "SELECT * FROM (t, u) ON 1",
    ] {
        lite_rejects(text);
    }
}

/// R-M5-88: an unknown version reads `RETURNING` (3.35) and `UPDATE … FROM` (3.33); a known
/// older one stays a version gate. The kinds are the DML's own: the `RETURNING` list is a
/// `TARGET_LIST` of walked expressions, `UPDATE … FROM`'s sources a `FROM_CLAUSE` beside the
/// written target (`UPDATE_STMT`'s first `TABLE_REF`).
#[test]
fn sqlite_returning_and_update_from_read_on_an_unknown_version() {
    for (text, kind) in [
        ("INSERT INTO t DEFAULT VALUES RETURNING *", S::Insert),
        ("DELETE FROM t WHERE a = 1 RETURNING *", S::Delete),
        ("UPDATE t SET a = 1 FROM u", S::Update),
        (
            "UPDATE t SET a = u.b FROM u JOIN v ON v.a = u.a WHERE u.a = t.a RETURNING t.a, (SELECT 1 FROM w)",
            S::Update,
        ),
        ("REPLACE INTO t (a) VALUES (1) RETURNING a", S::Replace),
    ] {
        accepts_in(text, lite_at(None), kind);
        accepts_in(text, lite_at(v(3, 54, 1)), kind);
    }
    let r = root(&strict(
        "UPDATE t SET a = u.b FROM u JOIN v ON v.a = u.a WHERE u.a = t.a RETURNING t.a, (SELECT 1 FROM w)",
        lite_at(None),
    ));
    let upd = find(&r, K::UPDATE_STMT).unwrap();
    let target = upd.children().find(|c| c.kind() == K::TABLE_REF).unwrap();
    assert_eq!(tree(&target), "TABLE_REF(QUALIFIED_NAME(NAME_REF(t)))");
    let from = upd.children().find(|c| c.kind() == K::FROM_CLAUSE).unwrap();
    let sources: Vec<String> = find_all(&from, K::TABLE_REF).iter().map(compact).collect();
    assert_eq!(sources, ["u", "v"]);
    let ret = upd
        .children()
        .find(|c| c.kind() == K::RETURNING_CLAUSE)
        .unwrap();
    let list = ret.children().find(|c| c.kind() == K::TARGET_LIST).unwrap();
    assert_eq!(list.children().filter(|c| c.kind() == K::TARGET).count(), 2);
    assert_eq!(
        compact(&find(&find(&ret, K::SUBQUERY_EXPR).unwrap(), K::TABLE_REF).unwrap()),
        "w"
    );
    // Older known versions stay gates.
    rejects_in("DELETE FROM t RETURNING *", lite_at(v(3, 34, 1)));
    rejects_in("UPDATE t SET a = 1 FROM u", lite_at(v(3, 32, 3)));
    // `RETURNING t.*` is a syntax error on the server too.
    lite_rejects("INSERT INTO t VALUES (1, 2) RETURNING t.*");
}

// ---------------------------------------------------------------- MySQL and MariaDB

/// `collation_name: ident_or_text`: a plain string names the collation on both products
/// (`COLLATE_EXPR`'s own token).
#[test]
fn mysql_string_collation() {
    accepts("SELECT a COLLATE 'utf8mb4_bin' FROM t", S::Select);
    accepts("SELECT a COLLATE \"utf8mb4_bin\" FROM t", S::Select);
    assert_eq!(
        shape_of(
            "SELECT a COLLATE 'utf8mb4_bin' FROM t",
            mysql(),
            K::COLLATE_EXPR
        ),
        "COLLATE_EXPR(COLUMN_REF(QUALIFIED_NAME(NAME_REF(a))) COLLATE 'utf8mb4_bin')"
    );
    // Near misses: an `N'…'` or introduced string, a number, a hex string.
    for text in [
        "SELECT a COLLATE N'utf8mb4_bin' FROM t",
        "SELECT a COLLATE _utf8mb4'utf8mb4_bin' FROM t",
        "SELECT a COLLATE 1 FROM t",
        "SELECT a COLLATE X'00' FROM t",
    ] {
        rejects(text);
    }
}

/// MySQL's and MariaDB's right-nested joins: an inner or outer join's right operand is a join
/// when another join operator follows its table (the grammar shifts), so `t JOIN u JOIN v ON c1
/// ON c2` is `t JOIN (u JOIN v ON c1) ON c2`. Without a second condition the tree stays
/// left-deep (the servers re-associate a conditionless join to the left).
#[test]
fn mysql_right_nested_joins() {
    for text in [
        "SELECT * FROM t JOIN u JOIN v ON v.a = u.a ON u.a = t.a",
        "SELECT * FROM t LEFT JOIN u JOIN v ON v.a = u.a ON u.a = t.a",
        "SELECT * FROM a JOIN b JOIN c ON b.x = c.x ON a.x = b.x",
        "SELECT * FROM t JOIN u JOIN v JOIN w ON 1 ON 2 ON 3",
        "SELECT * FROM t JOIN u LEFT JOIN v ON 1 USING (a)",
        "SELECT * FROM t JOIN u JOIN v ON 1 JOIN w ON 2 ON 3 WHERE 1",
        "SELECT * FROM t CROSS JOIN u INNER JOIN v ON 1 ON 2",
        "SELECT * FROM t RIGHT JOIN u NATURAL JOIN v ON 1",
    ] {
        accepts(text, S::Select);
    }
    assert_eq!(
        shape_of(
            "SELECT * FROM t JOIN u JOIN v ON 1 ON 2",
            mysql(),
            K::FROM_CLAUSE
        ),
        "FROM_CLAUSE(FROM JOIN_EXPR(TABLE_REF(QUALIFIED_NAME(NAME_REF(t))) JOIN_TYPE(JOIN) \
         JOIN_EXPR(TABLE_REF(QUALIFIED_NAME(NAME_REF(u))) JOIN_TYPE(JOIN) \
         TABLE_REF(QUALIFIED_NAME(NAME_REF(v))) ON_CONSTRAINT(ON LITERAL(1))) \
         ON_CONSTRAINT(ON LITERAL(2))))"
    );
    // A conditionless outer join stays left-deep.
    assert_eq!(
        shape_of(
            "SELECT * FROM t JOIN u JOIN v ON 1",
            mysql(),
            K::FROM_CLAUSE
        ),
        "FROM_CLAUSE(FROM JOIN_EXPR(JOIN_EXPR(TABLE_REF(QUALIFIED_NAME(NAME_REF(t))) \
         JOIN_TYPE(JOIN) TABLE_REF(QUALIFIED_NAME(NAME_REF(u)))) JOIN_TYPE(JOIN) \
         TABLE_REF(QUALIFIED_NAME(NAME_REF(v))) ON_CONSTRAINT(ON LITERAL(1))))"
    );
    // Every relation is a `TABLE_REF` of the tree.
    let r = root(&strict(
        "SELECT * FROM t LEFT JOIN u JOIN v ON v.a = u.a ON u.a = t.a",
        mariadb(),
    ));
    let names: Vec<String> = find_all(&r, K::TABLE_REF).iter().map(compact).collect();
    assert_eq!(names, ["t", "u", "v"]);
    // Near misses: a third condition, an outer join without one, a natural join's right
    // operand is one table, a comma binds looser than a join.
    for text in [
        "SELECT * FROM t JOIN u JOIN v ON 1 ON 2 ON 3",
        "SELECT * FROM t LEFT JOIN u JOIN v ON 1",
        "SELECT * FROM t NATURAL JOIN u JOIN v ON 1 ON 2",
        "SELECT * FROM t, u JOIN v ON 1 ON 2",
    ] {
        rejects(text);
    }
    // Not read (fail closed): `STRAIGHT_JOIN`'s right operand nested (MariaDB's grammar takes a
    // table factor there), `USING` after a nested outer join's right operand (likewise).
    rejects("SELECT * FROM t STRAIGHT_JOIN u JOIN v ON 1 ON 2");
    rejects("SELECT * FROM t LEFT JOIN u JOIN v ON 1 USING (a)");
}

/// The ODBC escapes `{d '…'}`, `{t '…'}`, `{ts '…'}` (both products; `'{' ident expr '}'` in
/// their grammars): one `LITERAL` of the four tokens. Only the three date and time words with
/// one plain string are read (the servers take any word and expression: fail closed).
#[test]
fn mysql_odbc_escapes() {
    for text in [
        "SELECT {d '2020-01-01'}",
        "SELECT {t '12:00:00'}",
        "SELECT {ts '2020-01-01 00:00:00'}",
        "SELECT a FROM t WHERE b > {D '2020-01-01'}",
    ] {
        accepts(text, S::Select);
    }
    assert_eq!(
        shape_of("SELECT {d '2020-01-01'}", mysql(), K::TARGET),
        "TARGET(LITERAL({ d '2020-01-01' }))"
    );
    for text in [
        "SELECT {d '2020-01-01'",
        "SELECT {'2020-01-01'}",
        "SELECT {d}",
        "SELECT {}",
        "SELECT {x '1'}",
        "SELECT {d (SELECT 1)}",
    ] {
        rejects(text);
    }
}

/// `text_literal TEXT_STRING_literal`: plain strings after an introduced one continue it
/// (`_latin1'a' 'b'`): the `LITERAL` holds the `INTRODUCER` and the strings.
#[test]
fn mysql_introduced_string_continues() {
    for text in [
        "SELECT _latin1'a' 'b'",
        "SELECT _utf8mb4'a' 'b'",
        "SELECT _utf8mb4'a' 'b' \"c\"",
        "SELECT _utf8mb4'a' 'b' AS x",
    ] {
        accepts(text, S::Select);
    }
    assert_eq!(
        shape_of("SELECT _utf8mb4'a' 'b'", mysql(), K::TARGET),
        "TARGET(LITERAL(INTRODUCER(_utf8mb4 'a') 'b'))"
    );
    // Near misses: an `N'…'` or introduced string cannot continue one.
    for text in ["SELECT _utf8mb4'a' N'b'", "SELECT _utf8mb4'a' _utf8mb4'b'"] {
        rejects(text);
    }
}

/// MySQL 8.0.24's spatial cast types (`CAST(a AS POINT)`, …); MariaDB has none; `GEOMETRY` is
/// no cast type.
#[test]
fn mysql_spatial_casts() {
    for ty in [
        "POINT",
        "LINESTRING",
        "POLYGON",
        "MULTIPOINT",
        "MULTILINESTRING",
        "MULTIPOLYGON",
        "GEOMETRYCOLLECTION",
    ] {
        let text = format!("SELECT CAST(a AS {ty}) FROM t");
        accepts_in(&text, mysql(), S::Select);
        accepts_in(&text, my_at(8, 0, 24), S::Select);
        rejects_in(&text, my_at(8, 0, 23));
        rejects_in(&text, mariadb());
    }
    accepts_in("SELECT CAST(a AS POINT)", mysql(), S::Select);
    assert_eq!(
        shape_of("SELECT CAST(a AS POINT) FROM t", mysql(), K::TYPE_REF),
        "TYPE_REF(QUALIFIED_NAME(NAME_REF(POINT)))"
    );
    rejects_in("SELECT CAST(a AS GEOMETRY) FROM t", mysql());
    rejects_in("SELECT CAST(a AS POINT(1)) FROM t", mysql());
}

/// `SHOW PROFILES` and `SHOW PROFILE [type [, type] …] [FOR QUERY n] [LIMIT n [OFFSET m]]`
/// (both products): a `SHOW_STMT` of words, commas, the query number and the limit.
#[test]
fn show_profile() {
    for text in [
        "SHOW PROFILE",
        "SHOW PROFILES",
        "SHOW PROFILE CPU FOR QUERY 1",
        "SHOW PROFILE ALL",
        "SHOW PROFILE BLOCK IO, CONTEXT SWITCHES, PAGE FAULTS, CPU, IPC, MEMORY, SOURCE, SWAPS",
        "SHOW PROFILE FOR QUERY 2 LIMIT 1 OFFSET 2",
        "SHOW PROFILE CPU LIMIT 5",
    ] {
        accepts(text, S::Show);
    }
    assert_eq!(
        shape_of(
            "SHOW PROFILE CPU, BLOCK IO FOR QUERY 1",
            mysql(),
            K::SHOW_STMT
        ),
        "SHOW_STMT(SHOW PROFILE CPU , BLOCK IO FOR QUERY 1)"
    );
    for text in [
        "SHOW PROFILE FOR 1",
        "SHOW PROFILE CPU,",
        "SHOW PROFILE BLOCK",
        "SHOW PROFILE CPU CPU",
        "SHOW PROFILES FOR QUERY 1",
        "SHOW PROFILE FOR QUERY a",
    ] {
        rejects(text);
    }
}

/// MySQL's `VALUES ROW()` (the server refuses an empty row after its parse, 3942): an empty
/// `VALUES_ROW`; MariaDB has no `ROW` there.
#[test]
fn mysql_empty_values_row() {
    accepts_in("VALUES ROW()", mysql(), S::Values);
    accepts_in("VALUES ROW(), ROW(1)", mysql(), S::Values);
    assert_eq!(
        shape_of("VALUES ROW()", mysql(), K::VALUES_STMT),
        "VALUES_STMT(VALUES VALUES_ROW(ROW ( )))"
    );
    rejects_in("VALUES ROW()", mariadb());
    rejects_in("VALUES ROW(,)", mysql());
    rejects_in("VALUES ()", mysql());
}

/// MySQL's `JSON_TABLE` path is a `text_literal` (adjacent strings continue it), and a column
/// may be an `ENUM` (or `SET`) of strings; MariaDB reads neither.
#[test]
fn mysql_json_table_forms() {
    for text in [
        "SELECT * FROM JSON_TABLE('[1]', '$' '[*]' COLUMNS (v INT PATH '$')) AS jt",
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v ENUM('a', 'b') PATH '$')) AS jt",
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v SET('a', 'b') PATH '$')) AS jt",
    ] {
        accepts_in(text, mysql(), S::Select);
        rejects_in(text, mariadb());
    }
    // The column's path stays one string; the table path takes no introduced string.
    for text in [
        "SELECT * FROM JSON_TABLE('[1]', '$[*]' COLUMNS (v INT PATH '$' '[0]')) AS jt",
        "SELECT * FROM JSON_TABLE('[1]', '$' 1 COLUMNS (v INT PATH '$')) AS jt",
    ] {
        rejects_in(text, mysql());
    }
}

/// MariaDB reads `WITH ROLLUP` with an `ORDER BY` of the same query (it refuses it after its
/// parse, 1221); MySQL 8.0.12+ runs it.
#[test]
fn rollup_with_order_by() {
    accepts(
        "SELECT a FROM t WHERE a = 1 GROUP BY a WITH ROLLUP ORDER BY a",
        S::Select,
    );
}

/// MariaDB's `SHOW TABLE_STATISTICS` and `SHOW INDEX_STATISTICS` (the userstat tables), with
/// an optional `LIKE` or `WHERE`; MySQL has neither.
#[test]
fn mariadb_statistics_show_forms() {
    for text in [
        "SHOW TABLE_STATISTICS",
        "SHOW INDEX_STATISTICS",
        "SHOW TABLE_STATISTICS LIKE 't%'",
        "SHOW INDEX_STATISTICS WHERE table_name = 't'",
    ] {
        accepts_in(text, mariadb(), S::Show);
        rejects_in(text, mysql());
    }
    rejects_in("SHOW TABLE_STATISTICS FROM db", mariadb());
}

/// The `SHOW` reads Task 26's fix round 5 moved to its read side: MariaDB's `SHOW ALL SLAVES
/// STATUS`, `SHOW CLIENT_STATISTICS`, `SHOW USER_STATISTICS`, `SHOW EXPLAIN [FORMAT=JSON] FOR n`
/// and `SHOW ANALYZE [FORMAT=JSON] FOR n` (10.9+), and `FOR CHANNEL ch` after `SHOW REPLICA
/// STATUS` and `SHOW RELAYLOG EVENTS` (MySQL; MariaDB 10.7+).
#[test]
fn replication_and_session_show_forms() {
    for text in [
        "SHOW ALL SLAVES STATUS",
        "SHOW CLIENT_STATISTICS",
        "SHOW USER_STATISTICS LIKE 'u%'",
        "SHOW EXPLAIN FOR 1",
        "SHOW EXPLAIN FORMAT=JSON FOR 1",
        "SHOW ANALYZE FOR 12",
        "SHOW ANALYZE FORMAT = JSON FOR 12",
    ] {
        accepts_in(text, mariadb(), S::Show);
        accepts_in(text, maria_at(11, 4, 13), S::Show);
        rejects_in(text, mysql());
    }
    assert_eq!(
        shape_of("SHOW EXPLAIN FORMAT=JSON FOR 1", mariadb(), K::SHOW_STMT),
        "SHOW_STMT(SHOW EXPLAIN FORMAT = JSON FOR 1)"
    );
    // 10.9's forms on 10.6: version gates.
    rejects_in("SHOW ANALYZE FOR 1", maria_at(10, 6, 28));
    rejects_in("SHOW EXPLAIN FORMAT=JSON FOR 1", maria_at(10, 6, 28));
    accepts_in("SHOW EXPLAIN FOR 1", maria_at(10, 6, 28), S::Show);
    for text in [
        "SHOW REPLICA STATUS FOR CHANNEL 'c'",
        "SHOW REPLICA STATUS FOR CHANNEL c",
        "SHOW RELAYLOG EVENTS FOR CHANNEL 'c'",
        "SHOW RELAYLOG EVENTS IN 'log.000001' FROM 4 LIMIT 2 FOR CHANNEL 'c'",
    ] {
        accepts(text, S::Show);
        accepts_in(text, maria_at(10, 11, 19), S::Show);
        rejects_in(text, maria_at(10, 6, 28));
    }
    accepts_in(
        "SHOW REPLICA STATUS FOR CHANNEL 'c'",
        my_at(8, 0, 46),
        S::Show,
    );
    assert_eq!(
        shape_of(
            "SHOW RELAYLOG EVENTS LIMIT 2 FOR CHANNEL 'c'",
            mysql(),
            K::SHOW_STMT
        ),
        "SHOW_STMT(SHOW RELAYLOG EVENTS LIMIT_CLAUSE(LIMIT LITERAL(2)) FOR CHANNEL 'c')"
    );
    // Near misses: an expression for the connection, another format, no channel, `ALL`'s
    // other words.
    for text in [
        "SHOW EXPLAIN FOR 1 + 1",
        "SHOW EXPLAIN FORMAT=TREE FOR 1",
        "SHOW EXPLAIN",
        "SHOW REPLICA STATUS FOR CHANNEL",
        "SHOW ALL SLAVE STATUS",
    ] {
        rejects_in(text, mariadb());
    }
}

/// MariaDB's `ANALYZE [FORMAT=JSON] statement` runs the statement (Task 26's `docker_m3b_matrix`
/// ruling: gated exactly like the bare DML): the statement's own node and kind, the `ANALYZE` and
/// `FORMAT` words a leading `EXPLAIN_OPTIONS`. MySQL's `ANALYZE` is `ANALYZE TABLE` only.
#[test]
fn mariadb_analyze_statement() {
    for (text, kind) in [
        ("ANALYZE DELETE FROM t WHERE a > 0", S::Delete),
        ("ANALYZE FORMAT=JSON DELETE FROM t WHERE a > 0", S::Delete),
        ("ANALYZE UPDATE t SET a = 1 WHERE b = 2", S::Update),
        ("ANALYZE INSERT INTO t VALUES (1)", S::Insert),
        ("ANALYZE REPLACE INTO t VALUES (1)", S::Replace),
        ("ANALYZE SELECT * FROM t WHERE a > 0", S::Select),
        (
            "ANALYZE FORMAT = JSON SELECT a FROM t UNION SELECT b FROM u",
            S::Select,
        ),
        ("ANALYZE WITH x AS (SELECT 1) SELECT * FROM x", S::Select),
    ] {
        accepts_in(text, mariadb(), kind);
        accepts_in(text, maria_at(10, 6, 28), kind);
        rejects_in(text, mysql());
    }
    assert_eq!(
        shape_of(
            "ANALYZE FORMAT=JSON DELETE FROM t WHERE a > 0",
            mariadb(),
            K::DELETE_STMT
        ),
        "DELETE_STMT(EXPLAIN_OPTIONS(EXPLAIN_FLAG(ANALYZE) EXPLAIN_FLAG(FORMAT = NAME(JSON))) \
         DELETE FROM TABLE_REF(QUALIFIED_NAME(NAME_REF(t))) WHERE_CLAUSE(WHERE BIN_EXPR(\
         COLUMN_REF(QUALIFIED_NAME(NAME_REF(a))) BIN_OP(>) LITERAL(0))))"
    );
    // The inner statement is read like the bare one (a multi-table DELETE, a subquery).
    let r = root(&strict(
        "ANALYZE DELETE t FROM t JOIN u ON u.a = t.a WHERE t.b IN (SELECT c FROM v)",
        mariadb(),
    ));
    assert!(find(&r, K::DELETE_STMT).is_some() && find(&r, K::SUBQUERY_EXPR).is_some());
    // `ANALYZE TABLE` stays itself on both products.
    accepts("ANALYZE TABLE t", S::Analyze);
    accepts("ANALYZE NO_WRITE_TO_BINLOG TABLE t, u", S::Analyze);
    // Near misses: another format, no statement, a statement `ANALYZE` does not run, two
    // `ANALYZE`s, `EXPLAIN ANALYZE` (MySQL's spelling).
    for text in [
        "ANALYZE FORMAT=TREE DELETE FROM t",
        "ANALYZE FORMAT=JSON",
        "ANALYZE CREATE TABLE t (a INT)",
        "ANALYZE ANALYZE DELETE FROM t",
        "ANALYZE DROP TABLE t",
        "EXPLAIN ANALYZE DELETE FROM t",
    ] {
        rejects_in(text, mariadb());
    }
}

/// ## m5-t16d-fr1 (F1): a userstat `SHOW` form's `WHERE` holds no query (fail closed: the
/// second opinion reads none of these forms); a plain filter still reads.
#[test]
fn statistics_show_filters_hold_no_query() {
    for text in [
        "SHOW INDEX_STATISTICS WHERE a IN (SELECT b FROM mysql.user)",
        "SHOW TABLE_STATISTICS WHERE EXISTS (SELECT 1 FROM mysql.user)",
        "SHOW USER_STATISTICS WHERE a = (WITH x AS (SELECT 1) SELECT * FROM x)",
        "SHOW CLIENT_STATISTICS WHERE a IN (VALUES (1))",
    ] {
        rejects_in(text, mariadb());
    }
    accepts_in(
        "SHOW INDEX_STATISTICS WHERE table_name = 't' AND rows_read > 1",
        mariadb(),
        S::Show,
    );
}

/// ## m5-t16d-fr1 (F2): the join-chain simulation runs once per chain, so its cost grows
/// linearly: a 1,000-join chain without a condition steps over about four times the tokens a
/// 250-join chain does (the per-join scan of `## m5-t16d` grew it quadratically, capped at 512
/// tokens a join), and the chains stay accepted.
#[test]
fn join_chain_lookahead_is_linear() {
    fn scan(joins: usize) -> (u64, usize) {
        let mut text = String::from("SELECT * FROM t0");
        for i in 1..=joins {
            text.push_str(&format!(" JOIN t{i}"));
        }
        big(move || {
            let ctx = mysql();
            let p = sql_parser::parse_statement(
                &text,
                &ctx,
                sql_parser::ParseMode::Strict,
                sql_parser::Limits::STRICT,
            );
            assert_eq!(sql_parser::validate_strict(&p, &ctx), Ok(S::Select));
            let (_, tokens) = sql_parser::parser::last_parse_events();
            (sql_parser::parser::last_parse_join_scan(), tokens)
        })
    }
    let (small, small_tokens) = scan(250);
    let (large, large_tokens) = scan(1000);
    assert!(small > 0 && large > 0, "{small} {large}");
    assert!(
        large <= 4 * large_tokens as u64,
        "{large} over {large_tokens} tokens"
    );
    assert!(
        small <= 4 * small_tokens as u64,
        "{small} over {small_tokens} tokens"
    );
    // Linear: four times the joins, at most 4.5 times the scan (quadratic would be ~16).
    assert!(
        large * 2 <= small * 9,
        "250 joins: {small}; 1,000 joins: {large}"
    );
    // A nested form far along a long chain still reads.
    let mut text = String::from("SELECT * FROM t0");
    for i in 1..=300 {
        text.push_str(&format!(" JOIN t{i}"));
    }
    text.push_str(" JOIN u JOIN v ON 1 ON 2");
    accepts_in(&text, mysql(), S::Select);
}
