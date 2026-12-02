//! ## m5-t19: libpg_query's statement summaries for the accept/reject and kind differential
//! (`sql-testkit`'s `differential::accept`, Task 19; R-M5-6, R-M5-10, E5), with no `pg_query`
//! type in them: the differential's crate may not name [`crate::tree`] (`BackendOutsideOwner`,
//! `xtask` `TREE_OWNERS`), so the walk over the protobuf tree happens here and only node names
//! and field values leave the crate.
//!
//! A [`StmtSummary`] holds exactly what `sql-safety`'s `tests/pg_query_oracle.rs` compares (M5
//! Tasks 13, 14a, 14b and 14b's fix round 1), computed the same way: the top-level node, the
//! discriminating field of the nodes libpg_query folds, the node names of every CTE body at
//! any depth, of the statements a utility statement holds, and of every statement node at any
//! depth. The mapping to Hacivat's `StmtKind`s is the differential's, never this crate's.
//!
//! Every call runs on the oracle's one parser thread behind the same guard as [`crate::tree`]
//! (NUL refused, 8 MiB cap, bracket depth); blocks the caller (never the UI thread).

use std::collections::BTreeMap;

use crate::error::PgError;
use crate::split;
use crate::tree::{over_a_limit, parse_tree, pb};

/// One statement of libpg_query's parse, by name only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StmtSummary {
    /// The top-level node's name (`SelectStmt`, `CreateStmt`, `TransactionStmt`, …).
    pub node: String,
    /// The discriminating field of a node libpg_query folds, as `field=Value` (`kind=
    /// TransStmtCommit`, `is_grant=false`, `is_vacuumcmd=true`, `objtype=ObjectMatview`,
    /// `is_procedure=true`, `kind=VarReset`); `None` for every other node.
    pub sub: Option<String>,
    /// The node name of every `CommonTableExpr.ctequery` at any depth, sorted.
    pub cte_bodies: Vec<String>,
    /// The node names of the statements the top-level statement holds: `ExplainStmt.query`,
    /// `PrepareStmt.query`, `CopyStmt.query`, `CreateTableAsStmt.query`, `ViewStmt.query`,
    /// `DeclareCursorStmt.query`, or `CreateSchemaStmt.schema_elts` in order.
    pub inner: Vec<String>,
    /// Every statement node at any depth (the top one included) by name, as a multiset,
    /// without `SelectStmt` (set operations and subqueries make those counts differ between
    /// trees), `ReturnStmt` (a routine's `RETURN e` body), `ReplicaIdentityStmt` (an `ALTER
    /// TABLE` subcommand's payload, ## m5-t14c) and, below another top-level node,
    /// `VariableSetStmt` (a routine's `SET` options).
    pub stmts: BTreeMap<String, usize>,
}

/// Why libpg_query gave no summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SummaryError {
    /// A syntax error: libpg_query rejects the text.
    Syntax(PgError),
    /// A limit, not a verdict ([`crate::tree::over_a_limit`]: the 8 MiB cap, the bracket
    /// guard, prost's decode depth) or the guard's other refusals (a NUL byte, the parser
    /// thread gone).
    Limit(PgError),
}

/// libpg_query's summary of every statement of `sql`, in order (none for a text of comments).
pub fn summarise(sql: &str) -> Result<Vec<StmtSummary>, SummaryError> {
    let tree = parse_tree(sql).map_err(|e| {
        let refused = [split::NUL_MESSAGE, split::THREAD_FAILED].contains(&e.message.as_str());
        if over_a_limit(&e) || refused {
            SummaryError::Limit(e)
        } else {
            SummaryError::Syntax(e)
        }
    })?;
    Ok(tree
        .stmts
        .iter()
        .filter_map(|raw| raw.stmt.as_deref())
        .map(summary_of)
        .collect())
}

/// A node's name: its `Node` variant, read from the derived `Debug` text.
fn name_of(node: &pb::Node) -> String {
    let text = format!("{:?}", node.node);
    let rest = text.strip_prefix("Some(").unwrap_or(&text);
    rest[..rest.find(['(', ' ']).unwrap_or(rest.len())].to_string()
}

fn summary_of(top: &pb::Node) -> StmtSummary {
    use pb::node::Node as N;
    let node = name_of(top);
    // The derived `Debug` prints every field, so every nested node appears as `node:
    // Some(<Variant>(`; the same reading as `pg_query_oracle.rs`.
    let text = format!("{top:?}");
    let mut cte_bodies: Vec<String> = text
        .match_indices("ctequery: Some(Node { node: Some(")
        .map(|(at, m)| {
            let rest = &text[at + m.len()..];
            rest[..rest.find('(').unwrap_or(0)].to_string()
        })
        .collect();
    cte_bodies.sort_unstable();
    let one = |q: &Option<Box<pb::Node>>| q.as_deref().map(name_of).into_iter().collect();
    let inner = match top.node.as_ref() {
        Some(N::ExplainStmt(e)) => one(&e.query),
        Some(N::PrepareStmt(s)) => one(&s.query),
        Some(N::CopyStmt(c)) => one(&c.query),
        Some(N::CreateTableAsStmt(c)) => one(&c.query),
        Some(N::ViewStmt(v)) => one(&v.query),
        Some(N::DeclareCursorStmt(d)) => one(&d.query),
        Some(N::CreateSchemaStmt(s)) => s.schema_elts.iter().map(name_of).collect(),
        _ => Vec::new(),
    };
    let mut stmts = BTreeMap::new();
    // The top node itself is the text's first `Some(<Variant>(`; nested ones are `node: Some(`.
    let top_and_nested = std::iter::once(node.as_str()).chain(
        text.match_indices("node: Some(")
            .map(|(at, m)| {
                let rest = &text[at + m.len()..];
                &rest[..rest.find('(').unwrap_or(0)]
            })
            .skip(1),
    );
    for nm in top_and_nested {
        let nested_set = nm == "VariableSetStmt" && node != "VariableSetStmt";
        // ## m5-t14c: `ReplicaIdentityStmt` is `ALTER TABLE … REPLICA IDENTITY`'s subcommand
        // payload, no statement.
        if nm.ends_with("Stmt")
            && !matches!(nm, "SelectStmt" | "ReturnStmt" | "ReplicaIdentityStmt")
            && !nested_set
        {
            *stmts.entry(nm.to_string()).or_insert(0) += 1;
        }
    }
    let sub = match top.node.as_ref() {
        Some(N::TransactionStmt(x)) => Some(format!(
            "kind={}",
            pb::TransactionStmtKind::try_from(x.kind)
                .map_or_else(|_| x.kind.to_string(), |k| format!("{k:?}"))
        )),
        Some(N::GrantStmt(x)) => Some(format!("is_grant={}", x.is_grant)),
        Some(N::GrantRoleStmt(x)) => Some(format!("is_grant={}", x.is_grant)),
        Some(N::VacuumStmt(x)) => Some(format!("is_vacuumcmd={}", x.is_vacuumcmd)),
        Some(N::CreateFunctionStmt(x)) => Some(format!("is_procedure={}", x.is_procedure)),
        Some(N::CreateTableAsStmt(x)) => Some(format!(
            "objtype={}",
            pb::ObjectType::try_from(x.objtype)
                .map_or_else(|_| x.objtype.to_string(), |k| format!("{k:?}"))
        )),
        Some(N::VariableSetStmt(x)) => Some(format!(
            "kind={}",
            pb::VariableSetKind::try_from(x.kind)
                .map_or_else(|_| x.kind.to_string(), |k| format!("{k:?}"))
        )),
        _ => None,
    };
    StmtSummary {
        node,
        sub,
        cte_bodies,
        inner,
        stmts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(sql: &str) -> StmtSummary {
        let mut v = summarise(sql).unwrap();
        assert_eq!(v.len(), 1, "{sql:?}: {v:?}");
        v.remove(0)
    }

    #[test]
    fn summaries_name_nodes_fields_and_nested_statements() {
        let s = one("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d");
        assert_eq!(s.node, "SelectStmt");
        assert_eq!(s.cte_bodies, ["DeleteStmt"]);
        assert_eq!(s.stmts, BTreeMap::from([("DeleteStmt".to_string(), 1)]));
        assert_eq!(s.sub, None);
        assert_eq!(one("COMMIT").sub.as_deref(), Some("kind=TransStmtCommit"));
        assert_eq!(
            one("ROLLBACK TO s").sub.as_deref(),
            Some("kind=TransStmtRollbackTo")
        );
        assert_eq!(
            one("REVOKE r FROM u").sub.as_deref(),
            Some("is_grant=false")
        );
        assert_eq!(one("ANALYZE t").sub.as_deref(), Some("is_vacuumcmd=false"));
        assert_eq!(
            one("CREATE MATERIALIZED VIEW m AS SELECT 1").sub.as_deref(),
            Some("objtype=ObjectMatview")
        );
        assert_eq!(one("RESET ALL").sub.as_deref(), Some("kind=VarResetAll"));
        let e = one("EXPLAIN ANALYZE INSERT INTO t VALUES (1)");
        assert_eq!(
            (e.node.as_str(), e.inner.as_slice()),
            ("ExplainStmt", &["InsertStmt".to_string()][..])
        );
        assert_eq!(
            e.stmts,
            BTreeMap::from([
                ("ExplainStmt".to_string(), 1),
                ("InsertStmt".to_string(), 1)
            ])
        );
        // A routine's SET option and RETURN body are not statements here.
        let f = one("CREATE FUNCTION f() RETURNS int SET a = 1 RETURN 1");
        assert_eq!(
            f.stmts,
            BTreeMap::from([("CreateFunctionStmt".to_string(), 1)])
        );
        assert_eq!(f.sub.as_deref(), Some("is_procedure=false"));
        assert_eq!(summarise("SELECT 1; SELECT 2").unwrap().len(), 2);
        assert_eq!(summarise("-- only").unwrap(), []);
    }

    #[test]
    fn syntax_errors_and_limits_are_told_apart() {
        assert!(matches!(summarise("SELEC 1"), Err(SummaryError::Syntax(_))));
        assert!(matches!(
            summarise("SELECT 'x"),
            Err(SummaryError::Syntax(_))
        ));
        assert!(matches!(
            summarise("SELECT :a"),
            Err(SummaryError::Syntax(_))
        ));
        let deep = format!("SELECT {}1{}", "(".repeat(300), ")".repeat(300));
        assert!(matches!(summarise(&deep), Err(SummaryError::Limit(_))));
        assert!(matches!(
            summarise("SELECT 1\0"),
            Err(SummaryError::Limit(_))
        ));
    }
}
