//! Throwaway hostile review test (M5 Task 14b): depth/size of DDL & utility shapes. Not for commit.
#[path = "support/core.rs"]
mod core;

use core::*;
use sql_parser::{Limits, ParseMode, validate_strict};
use std::time::Instant;

fn nest(open: &str, inner: &str, close: &str, n: usize) -> String {
    format!("{}{}{}", open.repeat(n), inner, close.repeat(n))
}

#[test]
fn rv14b_depth_shapes() {
    let n = 10_000;
    let shapes: Vec<(&str, String)> = vec![
        (
            "set-value-parens",
            format!("SET a = {}", nest("(", "1", ")", n)),
        ),
        (
            "explain-opt-value",
            format!("EXPLAIN (analyze {}) SELECT 1", nest("(", "1", ")", n)),
        ),
        (
            "explain-paren-query",
            format!("EXPLAIN {}", nest("(", "SELECT 1", ")", n)),
        ),
        (
            "copy-paren-query",
            format!("COPY {} TO STDOUT", nest("(", "SELECT 1", ")", n)),
        ),
        (
            "prepare-paren-query",
            format!("PREPARE p AS {}", nest("(", "SELECT 1", ")", n)),
        ),
        (
            "ctas-paren-query",
            format!("CREATE TABLE x AS {}", nest("(", "SELECT 1", ")", n)),
        ),
        (
            "view-paren-query",
            format!("CREATE VIEW v AS {}", nest("(", "SELECT 1", ")", n)),
        ),
        (
            "cursor-paren-query",
            format!("DECLARE c CURSOR FOR {}", nest("(", "SELECT 1", ")", n)),
        ),
        (
            "copy-where",
            format!("COPY t FROM STDIN WHERE {}", nest("(", "a", ")", n)),
        ),
        (
            "copy-option-value",
            format!("COPY t TO STDOUT (format {})", nest("(", "1", ")", n)),
        ),
        (
            "vacuum-option",
            format!("VACUUM (a {}) t", nest("(", "1", ")", n)),
        ),
        ("call-args", format!("CALL p({})", nest("(", "1", ")", n))),
        (
            "execute-args",
            format!("EXECUTE p({})", nest("(", "1", ")", n)),
        ),
        (
            "policy-check",
            format!(
                "CREATE POLICY p ON t WITH CHECK ({})",
                nest("(", "true", ")", n)
            ),
        ),
        (
            "domain-default",
            format!("CREATE DOMAIN d int DEFAULT {}", nest("(", "1", ")", n)),
        ),
        (
            "alter-set-default",
            format!(
                "ALTER TABLE t ALTER a SET DEFAULT {}",
                nest("(", "1", ")", n)
            ),
        ),
        (
            "alter-using",
            format!(
                "ALTER TABLE t ALTER a TYPE int USING {}",
                nest("(", "1", ")", n)
            ),
        ),
        (
            "function-return",
            format!(
                "CREATE FUNCTION f() RETURNS int RETURN {}",
                nest("(", "1", ")", n)
            ),
        ),
        (
            "type-array",
            format!("CREATE TABLE t (a int{})", "[]".repeat(n)),
        ),
        (
            "param-type-array",
            format!(
                "CREATE FUNCTION f(a int{}) RETURNS int AS 'x'",
                "[]".repeat(n)
            ),
        ),
        (
            "composite-array",
            format!("CREATE TYPE c AS (a int{})", "[]".repeat(n)),
        ),
        (
            "partition-key",
            format!(
                "CREATE TABLE t (a int) PARTITION BY RANGE ({})",
                nest("(", "a", ")", n)
            ),
        ),
        (
            "schema-view-cte",
            format!(
                "CREATE SCHEMA s CREATE VIEW v AS {}",
                nest("WITH a AS (", "SELECT 1", ") SELECT 1", n)
            ),
        ),
        (
            "explain-ctas-cte",
            format!(
                "EXPLAIN ANALYZE CREATE TABLE x AS {}",
                nest("WITH a AS (", "SELECT 1", ") SELECT 1", n)
            ),
        ),
        (
            "trigger-args",
            format!(
                "CREATE TRIGGER tr AFTER INSERT ON t EXECUTE FUNCTION f({})",
                vec!["'x'"; n].join(", ")
            ),
        ),
        (
            "set-list",
            format!("SET search_path TO {}", vec!["a"; n].join(", ")),
        ),
        (
            "grant-many",
            format!("GRANT SELECT ON {} TO u", vec!["t"; n].join(", ")),
        ),
        (
            "alter-many",
            format!("ALTER TABLE t {}", vec!["ADD a int"; n].join(", ")),
        ),
        (
            "schema-many",
            format!(
                "CREATE SCHEMA s {}",
                vec!["CREATE TABLE t (a int)"; n].join(" ")
            ),
        ),
        (
            "create-table-many",
            format!(
                "CREATE TABLE t ({})",
                vec!["a int NOT NULL CHECK (a > 0)"; n].join(", ")
            ),
        ),
        ("lock-many", format!("LOCK {}", vec!["t"; n].join(", "))),
        (
            "trigger-when",
            format!(
                "CREATE TRIGGER tr AFTER INSERT ON t FOR EACH ROW WHEN ({}) EXECUTE FUNCTION f()",
                nest("(", "true", ")", n)
            ),
        ),
        (
            "index-elem",
            format!("CREATE INDEX ON t ({})", nest("(", "a", ")", n)),
        ),
        (
            "param-default",
            format!(
                "CREATE FUNCTION f(a int DEFAULT {}) RETURNS int AS 'x'",
                nest("(", "1", ")", n)
            ),
        ),
        (
            "comment-on-col",
            format!("COMMENT ON COLUMN {} IS 'x'", vec!["a"; n].join(".")),
        ),
        (
            "qualified-long",
            format!("DROP TABLE {}", vec!["a"; n].join(".")),
        ),
    ];
    for (name, sql) in shapes {
        let s2 = sql.clone();
        let t0 = Instant::now();
        let (tol_limits, tol_errs) = big(move || {
            let p = sql_parser::parse_statement(&s2, &pg(), ParseMode::Tolerant, Limits::EDITOR);
            (format!("{:?}", p.limits_hit), p.errors.len())
        });
        let t1 = t0.elapsed();
        let s3 = sql.clone();
        let (strict_ok, strict_limits) = big(move || {
            let p = sql_parser::parse_statement(&s3, &pg(), ParseMode::Strict, Limits::STRICT);
            (
                validate_strict(&p, &pg()).is_ok(),
                format!("{:?}", p.limits_hit),
            )
        });
        eprintln!(
            "D {name:<22} len={:<7} tol_limits={tol_limits} tol_errs={tol_errs} strict_ok={strict_ok} strict_limits={strict_limits} t={:?}",
            sql.len(),
            t1
        );
    }
}
