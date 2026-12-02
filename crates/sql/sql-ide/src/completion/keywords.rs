//! Keyword completion (Task 33a; alg/12 SQL-COMPL-01 step 7).
//!
//! The expected keywords at the caret are what the Probe parse tested at the marker
//! ([`sql_parser::Parse::expected_at_marker`]), kept to the dialect's keywords, plus the
//! positions whose words the grammar reads without testing each (an expression's start words,
//! `ALTER TABLE`'s actions, PostgreSQL's `SHOW ALL`, the statement heads where the probe saw
//! none). The noisy keywords (`AND OR AS LIKE IN IS NOT`) are dropped unless a prefix is typed;
//! an alias or new-name position offers keywords only once a prefix is typed (A8); an opened
//! quote offers none (a quoted word is never a keyword).

use sql_dialect::{DialectCtx, DialectId, KeywordId, keyword_lookup};
use sql_parser::ExpectedSet;
use sql_syntax::{SyntaxKind, SyntaxToken};

use super::context::{Clause, CompletionContext, Role};

/// Keywords offered only once a prefix is typed (SQL-COMPL-01 step 7).
const NOISY: [&str; 7] = ["AND", "OR", "AS", "LIKE", "IN", "IS", "NOT"];

/// The words an expression may start with that the expression parser reads without a recorded
/// test (each is kept only where it is a keyword of the dialect).
const EXPRESSION_START: [&str; 15] = [
    "CASE",
    "CAST",
    "EXISTS",
    "NOT",
    "NULL",
    "TRUE",
    "FALSE",
    "INTERVAL",
    "ARRAY",
    "ROW",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DISTINCT",
];

/// `ALTER TABLE t ┃`: the actions (PostgreSQL's `ALTER TABLE` reference; MySQL's and SQLite's
/// statements' first words of an alteration).
const ALTER_TABLE_PG: [&str; 18] = [
    "ADD", "ALTER", "DROP", "RENAME", "OWNER", "SET", "ATTACH", "DETACH", "ENABLE", "DISABLE",
    "VALIDATE", "INHERIT", "NO", "CLUSTER", "RESET", "REPLICA", "OF", "NOT",
];
const ALTER_TABLE_MYSQL: [&str; 13] = [
    "ADD",
    "ALTER",
    "DROP",
    "RENAME",
    "CHANGE",
    "MODIFY",
    "CONVERT",
    "ENABLE",
    "DISABLE",
    "ORDER",
    "ALGORITHM",
    "LOCK",
    "FORCE",
];
const ALTER_TABLE_SQLITE: [&str; 3] = ["ADD", "DROP", "RENAME"];

/// After a complete operand in a condition (`WHERE a = 1 AN┃`): the operators the grammar
/// reads without a recorded test there (fix round 1). The noisy ones need a typed prefix.
const AFTER_OPERAND: [&str; 9] = [
    "AND", "OR", "IS", "IN", "NOT", "LIKE", "ILIKE", "BETWEEN", "COLLATE",
];

/// Statement heads where the probe recorded none (an empty document).
const STATEMENT_HEADS: [&str; 14] = [
    "SELECT", "INSERT", "UPDATE", "DELETE", "WITH", "CREATE", "ALTER", "DROP", "BEGIN", "COMMIT",
    "ROLLBACK", "SET", "EXPLAIN", "VALUES",
];

fn id(d: DialectId, word: &str) -> Option<KeywordId> {
    keyword_lookup(d, word).map(|e| e.id)
}

/// The expected keywords at the caret (module docs).
pub(crate) fn expected(
    d: &DialectCtx,
    probed: Option<&ExpectedSet>,
    ctx: &CompletionContext,
    marker: Option<&SyntaxToken>,
    prefix_typed: bool,
) -> Vec<KeywordId> {
    if ctx.quote.is_some() || !ctx.qualifier.is_empty() {
        return Vec::new();
    }
    let keyword_role = ctx.roles.contains(&Role::Keyword);
    let typed_only = matches!(ctx.role, Role::Alias | Role::NewName);
    if !(keyword_role || typed_only) || (typed_only && !prefix_typed) {
        return Vec::new();
    }
    let mut out: Vec<KeywordId> = Vec::new();
    fn push(out: &mut Vec<KeywordId>, k: KeywordId) {
        if !out.contains(&k) {
            out.push(k);
        }
    }
    if let Some(e) = probed {
        for k in &e.keywords {
            if keyword_lookup(d.id, sql_dialect::keyword_text(*k)).is_some() {
                push(&mut out, *k);
            }
        }
    }
    let parent = marker.and_then(|t| t.parent()).map(|p| p.kind());
    if ctx.roles.contains(&Role::Column)
        && matches!(ctx.columns, super::context::ColumnSource::Scope)
    {
        for w in EXPRESSION_START {
            if w == "DISTINCT" && ctx.clause != Clause::Select {
                continue;
            }
            if let Some(k) = id(d.id, w) {
                push(&mut out, k);
            }
        }
    }
    if marker.is_some_and(after_operand) {
        for w in AFTER_OPERAND {
            if let Some(k) = id(d.id, w) {
                push(&mut out, k);
            }
        }
    }
    if parent == Some(SyntaxKind::UNKNOWN_ALTER_ACTION) {
        let list: &[&str] = match d.id {
            DialectId::MySql | DialectId::MariaDb => &ALTER_TABLE_MYSQL,
            DialectId::Sqlite => &ALTER_TABLE_SQLITE,
            _ => &ALTER_TABLE_PG,
        };
        for w in list {
            if let Some(k) = id(d.id, w) {
                push(&mut out, k);
            }
        }
    }
    if parent == Some(SyntaxKind::SHOW_STMT)
        && super::context::is_pg(d.id)
        && let Some(k) = id(d.id, "ALL")
    {
        push(&mut out, k);
    }
    if ctx.statement_start && out.is_empty() {
        for w in STATEMENT_HEADS {
            if let Some(k) = id(d.id, w) {
                push(&mut out, k);
            }
        }
    }
    if !prefix_typed {
        out.retain(|k| !NOISY.contains(&sql_dialect::keyword_text(*k)));
    }
    out
}

/// Whether the marker follows a complete operand of a condition (`WHERE`, `HAVING`, `ON`,
/// `CASE WHEN`) without being part of it: the previous significant token ends an expression
/// node that does not hold the marker.
fn after_operand(marker: &SyntaxToken) -> bool {
    let mut t = marker.prev_token();
    while let Some(x) = &t {
        if !x.kind().is_trivia() {
            break;
        }
        t = x.prev_token();
    }
    let Some(prev) = t else {
        return false;
    };
    let expr = prev.parent_ancestors().find(|n| {
        matches!(
            n.kind(),
            SyntaxKind::COLUMN_REF
                | SyntaxKind::LITERAL
                | SyntaxKind::CALL_EXPR
                | SyntaxKind::PAREN_EXPR
                | SyntaxKind::BIN_EXPR
                | SyntaxKind::IS_EXPR
                | SyntaxKind::IN_EXPR
                | SyntaxKind::LIKE_EXPR
                | SyntaxKind::BETWEEN_EXPR
                | SyntaxKind::CAST_EXPR
                | SyntaxKind::EXISTS_EXPR
        )
    });
    let Some(expr) = expr else {
        return false;
    };
    if expr.text_range().end() != prev.text_range().end()
        || marker.parent_ancestors().any(|a| a == expr)
    {
        return false;
    }
    prev.parent_ancestors().any(|n| {
        matches!(
            n.kind(),
            SyntaxKind::WHERE_CLAUSE
                | SyntaxKind::HAVING_CLAUSE
                | SyntaxKind::ON_CONSTRAINT
                | SyntaxKind::CASE_WHEN
        )
    })
}

/// The SQLite `PRAGMA` names (SQLite documentation, "PRAGMA Statements"; the deprecated and
/// test-only ones left out).
pub(crate) const SQLITE_PRAGMAS: [&str; 56] = [
    "analysis_limit",
    "application_id",
    "auto_vacuum",
    "automatic_index",
    "busy_timeout",
    "cache_size",
    "cache_spill",
    "case_sensitive_like",
    "cell_size_check",
    "checkpoint_fullfsync",
    "collation_list",
    "compile_options",
    "data_version",
    "database_list",
    "defer_foreign_keys",
    "encoding",
    "foreign_key_check",
    "foreign_key_list",
    "foreign_keys",
    "freelist_count",
    "fullfsync",
    "function_list",
    "hard_heap_limit",
    "ignore_check_constraints",
    "incremental_vacuum",
    "index_info",
    "index_list",
    "index_xinfo",
    "integrity_check",
    "journal_mode",
    "journal_size_limit",
    "legacy_alter_table",
    "locking_mode",
    "max_page_count",
    "mmap_size",
    "module_list",
    "optimize",
    "page_count",
    "page_size",
    "pragma_list",
    "query_only",
    "quick_check",
    "read_uncommitted",
    "recursive_triggers",
    "reverse_unordered_selects",
    "secure_delete",
    "shrink_memory",
    "soft_heap_limit",
    "synchronous",
    "table_info",
    "table_list",
    "table_xinfo",
    "temp_store",
    "threads",
    "trusted_schema",
    "user_version",
];
