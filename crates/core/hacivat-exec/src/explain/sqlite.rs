//! SQLite `EXPLAIN QUERY PLAN` → [`PlanTree`] (`alg/20` HV-EXEC-13 step 3: the row-tree walker
//! over `id` / `parent` / `detail`).
//!
//! A row's `parent` is the `id` of an earlier row, or 0 for the top level. One top-level row is
//! the root; several get a `QUERY PLAN` root, as the `sqlite3` shell draws them. A row whose
//! parent is no earlier row is placed under the root ([`PlanWarning::OrphanRows`]), so the
//! tree never has a cycle. SQLite reports no estimates and no actuals.

use std::collections::HashMap;
use std::fmt::Write as _;

use sql_dialect::DialectId;

use super::model::{
    Builder, NodeId, ObjectName, PlanError, PlanFormat, PlanNode, PlanTree, PlanWarning,
};

/// One `EXPLAIN QUERY PLAN` row.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EqpRow {
    pub id: i64,
    pub parent: i64,
    pub detail: String,
}

impl EqpRow {
    pub fn new(id: i64, parent: i64, detail: &str) -> Self {
        EqpRow {
            id,
            parent,
            detail: detail.to_string(),
        }
    }
}

/// The root SQLite's shell draws over several top-level rows.
pub const EQP_ROOT: &str = "QUERY PLAN";

/// The rows as the Raw view shows them: `id|parent|detail`, one per line.
pub fn eqp_raw_text(rows: &[EqpRow]) -> String {
    let mut out = String::new();
    for r in rows {
        let _ = writeln!(out, "{}|{}|{}", r.id, r.parent, r.detail);
    }
    out
}

/// Reads SQLite's `EXPLAIN QUERY PLAN` rows.
pub fn normalize_sqlite_eqp(rows: &[EqpRow]) -> Result<PlanTree, PlanError> {
    if rows.is_empty() {
        return Err(PlanError::Empty);
    }
    let raw = eqp_raw_text(rows);
    super::model::check_size(&raw)?;
    // Children per parent id, rows in order; an unknown parent is the top level.
    let mut seen: HashMap<i64, usize> = HashMap::new();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    let mut top: Vec<usize> = Vec::new();
    let mut orphans = 0usize;
    for (i, r) in rows.iter().enumerate() {
        match seen.get(&r.parent) {
            Some(&p) if r.parent != 0 => kids[p].push(i),
            _ => {
                if r.parent != 0 {
                    orphans += 1;
                }
                top.push(i);
            }
        }
        // The first row with an id owns it.
        seen.entry(r.id).or_insert(i);
    }
    let mut b = Builder::new();
    let (root, firsts): (Option<NodeId>, Vec<usize>) = match top.as_slice() {
        [one] => (None, vec![*one]),
        many => (Some(b.push(None, PlanNode::new(EQP_ROOT))?), many.to_vec()),
    };
    let mut stack: Vec<(Option<NodeId>, usize)> =
        firsts.into_iter().rev().map(|i| (root, i)).collect();
    while let Some((parent, i)) = stack.pop() {
        let id = b.push(parent, node(&rows[i].detail))?;
        for k in kids[i].iter().rev() {
            stack.push((Some(id), *k));
        }
    }
    let mut tree = PlanTree::new(b.nodes, &raw, DialectId::Sqlite, PlanFormat::SqliteEqp);
    if orphans > 0 {
        tree.warnings.push(PlanWarning::OrphanRows(orphans));
    }
    Ok(tree)
}

/// A row's node: `SCAN t`, `SEARCH t USING [COVERING] INDEX i (…)` and the older `SCAN TABLE t`
/// name a table and an index; any other detail is the operation as written.
fn node(detail: &str) -> PlanNode {
    let words: Vec<&str> = detail.split_whitespace().collect();
    let mut n = PlanNode::new(detail);
    let Some(op @ ("SCAN" | "SEARCH")) = words.first().copied() else {
        return n;
    };
    let mut at = 1;
    if words.get(at) == Some(&"TABLE") {
        at += 1;
    }
    let Some(table) = words.get(at) else {
        return n;
    };
    n.op = op.into();
    let mut object = ObjectName::new(table);
    at += 1;
    if words.get(at) == Some(&"AS")
        && let Some(alias) = words.get(at + 1)
    {
        object.alias = Some((*alias).into());
        at += 2;
    }
    n.relation = Some(object);
    let rest = &words[at.min(words.len())..];
    if let Some(p) = rest.iter().position(|w| *w == "INDEX")
        && rest[..p].first() == Some(&"USING")
        && let Some(index) = rest.get(p + 1)
    {
        n.index = Some((*index).into());
    }
    if !rest.is_empty() {
        n.extra.push(("detail".into(), detail.into()));
    }
    n
}
