//! The SQLite grammar (M5 Task 17; SQL-PARSE-02 SQLite, P3) and its statement dispatch table
//! (Task 1a's rows, each pointing at Task 17's rule).
//!
//! Grammar facts come from the SQLite documentation and from the parser rules of the bundled
//! SQLite (3.54.1, `libsqlite3-sys` 0.40's amalgamation; Inferred, alg/11 :193): [`select`]
//! (queries, window functions, `INDEXED BY`, `WITH`), [`expr`] (calls with `FILTER`/`OVER`,
//! `RAISE`, type names), [`dml`] (`INSERT`/`REPLACE`, upsert, `UPDATE … FROM`, `DELETE`,
//! `RETURNING`), [`ddl`] (tables, views, indexes, triggers with their statements as children,
//! virtual tables, `ALTER TABLE`, `DROP`), [`utility`] (`PRAGMA`, `ATTACH`/`DETACH`, `VACUUM`,
//! `REINDEX`, `ANALYZE`, transactions, `EXPLAIN`) and [`head`] (`statement_head`, P-3).
//!
//! **Version gates.** `RETURNING` needs 3.35, `UPDATE … FROM` 3.33 and an aggregate's `ORDER BY`
//! 3.44 ([`gate`]): an older known version is a `VersionGate` error at the clause's keyword (the
//! clause stays in the tree); an unknown version reads the clause (R-M5-88, ## m5-t16d: Task 17
//! marked it `classifier_unsupported`, so Strict refused every `RETURNING` and `UPDATE … FROM`
//! of a connection whose version was not known).

pub(crate) mod ddl;
pub(crate) mod dml;
pub(crate) mod expr;
pub(crate) mod head;
pub(crate) mod select;
pub(crate) mod utility;

use sql_dialect::ServerVersion;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::StmtEntry;
use crate::ParseErrorCode as E;
use crate::marker::CompletedMarker;
use crate::parser::Parser;

/// The SQLite keywords with no fallback to an identifier (Task 17, from the bundled parser's
/// `yyFallback` table: every keyword but the ones that fall back to `ID`; the join keywords
/// `CROSS FULL INNER LEFT NATURAL OUTER RIGHT` and `INDEXED` are names too, `nm ::=
/// ID|INDEXED|JOIN_KW`). Task 4b's inferred list held `INDEXED` and `ROLLBACK`; both are names
/// (ADR 0010 `m5-t17`). Task 20's differential checks the list against the server.
pub(crate) const RESERVED: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "AS",
    "AUTOINCREMENT",
    "BETWEEN",
    "CASE",
    "CHECK",
    "COLLATE",
    "COMMIT",
    "CONSTRAINT",
    "CREATE",
    "DEFAULT",
    "DEFERRABLE",
    "DELETE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "FOREIGN",
    "FROM",
    "GROUP",
    "HAVING",
    "IN",
    "INDEX",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "LIMIT",
    "NOT",
    "NOTHING",
    "NOTNULL",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "PRIMARY",
    "REFERENCES",
    "RETURNING",
    "SELECT",
    "SET",
    "TABLE",
    "THEN",
    "TO",
    "TRANSACTION",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
];

/// The join keywords (`JOIN_KW`): names (`nm`), never bare aliases or type names.
const JOIN_KW: &[&str] = &[
    "CROSS", "FULL", "INNER", "LEFT", "NATURAL", "OUTER", "RIGHT",
];

fn is_word_in(list: &[&str], w: &str) -> bool {
    list.iter().any(|x| x.eq_ignore_ascii_case(w))
}

/// Whether `w` is a reserved SQLite keyword.
pub(crate) fn reserved(w: &str) -> bool {
    is_word_in(RESERVED, w)
}

/// Whether the token `n` ahead is a SQLite name (`nm`): a quoted identifier, or a word that is
/// not reserved (a join keyword and `INDEXED` included).
pub(crate) fn nth_is_nm(p: &Parser<'_>, n: usize) -> bool {
    match p.nth(n) {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => !reserved(p.nth_text(n)),
        _ => false,
    }
}

/// Whether the token `n` ahead is an `id` (a bare alias, a type name word, a pragma value): a
/// quoted identifier or a non-reserved word that is neither a join keyword nor `INDEXED`.
pub(crate) fn nth_is_id(p: &Parser<'_>, n: usize) -> bool {
    match p.nth(n) {
        K::QUOTED_IDENT | K::UNICODE_QUOTED_IDENT => true,
        K::WORD => {
            let w = p.nth_text(n);
            !reserved(w) && !is_word_in(JOIN_KW, w) && !w.eq_ignore_ascii_case("INDEXED")
        }
        _ => false,
    }
}

/// Whether the token `n` ahead can name a window (`OVER name`, `WINDOW name AS`, a window's base
/// window): a name, but never `INDEXED` or `FILTER` (fix round 1: SQLite's tokenizer reads
/// `OVER`/`WINDOW` as keywords only before an `ID`-class token, which those two are not; the base
/// name follows the same rule here, fail closed).
pub(crate) fn nth_is_window_name(p: &Parser<'_>, n: usize) -> bool {
    nth_is_nm(p, n) && !nth_word(p, n, "INDEXED") && !nth_word(p, n, "FILTER")
}

/// Whether the current word is `w` (ASCII case-insensitive; SQLite's keyword table lacks some
/// structural words, `ROWID` and `STRICT` are not keywords at all).
pub(crate) fn at_word(p: &Parser<'_>, w: &str) -> bool {
    nth_word(p, 0, w)
}

pub(crate) fn nth_word(p: &Parser<'_>, n: usize, w: &str) -> bool {
    p.nth(n) == K::WORD && p.nth_text(n).eq_ignore_ascii_case(w)
}

/// `NAME`/`NAME_REF` over one SQLite name (the caller checked [`nth_is_nm`]): a word becomes
/// `IDENT`, a quoted identifier stays.
pub(crate) fn nm_node(p: &mut Parser<'_>, kind: K) -> CompletedMarker {
    let m = p.start();
    if p.current() == K::WORD {
        p.bump_remap(K::IDENT);
    } else {
        p.bump();
    }
    m.complete(p, kind)
}

/// A required SQLite name as a `kind` node, or `ExpectedIdentifier`.
pub(crate) fn expect_nm(p: &mut Parser<'_>, kind: K) -> bool {
    if nth_is_nm(p, 0) {
        nm_node(p, kind);
        true
    } else {
        p.error(E::ExpectedIdentifier);
        false
    }
}

/// `QUALIFIED_NAME { NAME_REF ('.' NAME_REF)? }`: `nm dbnm`, at most a schema and a name.
pub(crate) fn qualified_nm(p: &mut Parser<'_>) -> CompletedMarker {
    let m = p.start();
    nm_node(p, K::NAME_REF);
    if p.at(K::DOT) {
        p.bump();
        if nth_is_nm(p, 0) {
            nm_node(p, K::NAME_REF);
        } else {
            p.error(E::ExpectedIdentifier);
        }
    }
    let done = m.complete(p, K::QUALIFIED_NAME);
    if p.at(K::DOT) {
        // `a.b.c` is no SQLite object name.
        p.err_and_bump(E::UnexpectedToken);
    }
    done
}

/// A required `[schema.]name`, or `ExpectedIdentifier`.
pub(crate) fn expect_qualified_nm(p: &mut Parser<'_>) -> bool {
    if nth_is_nm(p, 0) {
        qualified_nm(p);
        true
    } else {
        p.error(E::ExpectedIdentifier);
        false
    }
}

/// Whether the server is at least `min` (an unknown version is not).
pub(crate) fn version_at_least(p: &Parser<'_>, min: ServerVersion) -> bool {
    p.ctx().version.is_some_and(|v| v >= min)
}

/// The version gate at the current token (the construct's first keyword): an older known
/// version is `VersionGate`; an unknown one reads the construct (R-M5-88, ## m5-t16d: the
/// servers without it answer a syntax error, so nothing runs; the classifier reads the clause as
/// it is).
pub(crate) fn gate(p: &mut Parser<'_>, min: ServerVersion) {
    match p.ctx().version {
        Some(v) if v < min => super::version_gate(p, sql_dialect::DialectId::Sqlite, min),
        _ => {}
    }
}

/// `RETURNING` (3.35).
pub(crate) const RETURNING_SINCE: ServerVersion = ServerVersion::new(3, 35, 0);
/// `UPDATE … FROM` (3.33).
pub(crate) const UPDATE_FROM_SINCE: ServerVersion = ServerVersion::new(3, 33, 0);
/// ## m5-t16d: an aggregate's `ORDER BY` (`group_concat(a ORDER BY b)`, 3.44).
pub(crate) const AGGREGATE_ORDER_BY_SINCE: ServerVersion = ServerVersion::new(3, 44, 0);

/// The SQLite statement dispatch table (Task 1a's rows; Task 17's rules).
pub(crate) static STMT_TABLE: [StmtEntry; 30] = [
    StmtEntry {
        first: "SELECT",
        second: None,
        kind: StmtKind::Select,
        kinds: &[StmtKind::Select],
        parse: select::select_statement,
    }, // T17
    StmtEntry {
        first: "WITH",
        second: None,
        kind: StmtKind::Select,
        kinds: &[
            StmtKind::Select,
            StmtKind::Insert,
            StmtKind::Replace,
            StmtKind::Update,
            StmtKind::Delete,
        ],
        parse: dml::with_statement,
    }, // T17
    StmtEntry {
        first: "VALUES",
        second: None,
        kind: StmtKind::Values,
        // ## m5-t17: `VALUES (1) UNION SELECT 2 ORDER BY 1` is a query (`ORDER BY` and `LIMIT`
        // only after a select core: `VALUES (1) ORDER BY 1` is an error).
        kinds: &[StmtKind::Values, StmtKind::Select],
        parse: select::values_statement,
    }, // T17
    StmtEntry {
        first: "INSERT",
        second: None,
        kind: StmtKind::Insert,
        kinds: &[StmtKind::Insert],
        parse: dml::insert_statement,
    }, // T17
    StmtEntry {
        first: "REPLACE",
        second: None,
        kind: StmtKind::Replace,
        kinds: &[StmtKind::Replace],
        parse: dml::insert_statement,
    }, // T17
    StmtEntry {
        first: "UPDATE",
        second: None,
        kind: StmtKind::Update,
        kinds: &[StmtKind::Update],
        parse: dml::update_statement,
    }, // T17
    StmtEntry {
        first: "DELETE",
        second: None,
        kind: StmtKind::Delete,
        kinds: &[StmtKind::Delete],
        parse: dml::delete_statement,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TABLE"),
        kind: StmtKind::CreateTable,
        kinds: &[StmtKind::CreateTable, StmtKind::CreateTableAs],
        parse: ddl::create_statement,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TEMP"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateView,
            StmtKind::CreateTrigger,
        ],
        parse: ddl::create_statement,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TEMPORARY"),
        kind: StmtKind::CreateTable,
        kinds: &[
            StmtKind::CreateTable,
            StmtKind::CreateTableAs,
            StmtKind::CreateView,
            StmtKind::CreateTrigger,
        ],
        parse: ddl::create_statement,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("VIEW"),
        kind: StmtKind::CreateView,
        kinds: &[StmtKind::CreateView],
        parse: ddl::create_statement,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("INDEX"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: ddl::create_statement,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("UNIQUE"),
        kind: StmtKind::CreateIndex,
        kinds: &[StmtKind::CreateIndex],
        parse: ddl::create_statement,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("TRIGGER"),
        kind: StmtKind::CreateTrigger,
        kinds: &[StmtKind::CreateTrigger],
        parse: ddl::create_statement,
    }, // T17
    StmtEntry {
        first: "CREATE",
        second: Some("VIRTUAL"),
        kind: StmtKind::CreateVirtualTable,
        kinds: &[StmtKind::CreateVirtualTable],
        parse: ddl::create_statement,
    }, // T17
    StmtEntry {
        first: "ALTER",
        second: Some("TABLE"),
        kind: StmtKind::AlterTable,
        kinds: &[StmtKind::AlterTable],
        parse: ddl::alter_table_statement,
    }, // T17
    StmtEntry {
        first: "DROP",
        second: None,
        kind: StmtKind::Drop,
        kinds: &[StmtKind::Drop],
        parse: ddl::drop_statement,
    }, // T17
    StmtEntry {
        first: "PRAGMA",
        second: None,
        kind: StmtKind::Pragma,
        kinds: &[StmtKind::Pragma],
        parse: utility::pragma_statement,
    }, // T17
    StmtEntry {
        first: "ATTACH",
        second: None,
        kind: StmtKind::Attach,
        kinds: &[StmtKind::Attach],
        parse: utility::attach_statement,
    }, // T17
    StmtEntry {
        first: "DETACH",
        second: None,
        kind: StmtKind::Detach,
        kinds: &[StmtKind::Detach],
        parse: utility::detach_statement,
    }, // T17
    StmtEntry {
        first: "VACUUM",
        second: None,
        kind: StmtKind::Vacuum,
        kinds: &[StmtKind::Vacuum],
        parse: utility::vacuum_statement,
    }, // T17
    StmtEntry {
        first: "REINDEX",
        second: None,
        kind: StmtKind::Reindex,
        kinds: &[StmtKind::Reindex],
        parse: utility::reindex_statement,
    }, // T17
    StmtEntry {
        first: "ANALYZE",
        second: None,
        kind: StmtKind::Analyze,
        kinds: &[StmtKind::Analyze],
        parse: utility::analyze_statement,
    }, // T17
    StmtEntry {
        first: "BEGIN",
        second: None,
        kind: StmtKind::Begin,
        kinds: &[StmtKind::Begin],
        parse: utility::begin_statement,
    }, // T17
    StmtEntry {
        first: "COMMIT",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: utility::commit_statement,
    }, // T17
    StmtEntry {
        first: "END",
        second: None,
        kind: StmtKind::Commit,
        kinds: &[StmtKind::Commit],
        parse: utility::commit_statement,
    }, // T17
    StmtEntry {
        first: "ROLLBACK",
        second: None,
        kind: StmtKind::Rollback,
        kinds: &[StmtKind::Rollback],
        parse: utility::rollback_statement,
    }, // T17
    StmtEntry {
        first: "SAVEPOINT",
        second: None,
        kind: StmtKind::Savepoint,
        kinds: &[StmtKind::Savepoint],
        parse: utility::savepoint_statement,
    }, // T17
    StmtEntry {
        first: "RELEASE",
        second: None,
        kind: StmtKind::Release,
        kinds: &[StmtKind::Release],
        parse: utility::release_statement,
    }, // T17
    StmtEntry {
        first: "EXPLAIN",
        second: None,
        kind: StmtKind::Explain,
        kinds: &[StmtKind::Explain],
        parse: utility::explain_statement,
    }, // T17
];
