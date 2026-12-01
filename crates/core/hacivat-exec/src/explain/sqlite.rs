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
    Builder, MAX_PLAN_BYTES, MAX_PLAN_NODES, NodeId, ObjectName, PlanError, PlanFormat, PlanNode,
    PlanTree, PlanWarning,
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
    let mut out = String::with_capacity(eqp_raw_len(rows));
    for r in rows {
        let _ = writeln!(out, "{}|{}|{}", r.id, r.parent, r.detail);
    }
    out
}

/// The length of [`eqp_raw_text`] at most (two 20-digit ids, two bars, a newline), without
/// building it.
pub(crate) fn eqp_raw_len(rows: &[EqpRow]) -> usize {
    rows.iter().fold(0usize, |n, r| {
        n.saturating_add(r.detail.len()).saturating_add(43)
    })
}

/// Reads SQLite's `EXPLAIN QUERY PLAN` rows.
pub fn normalize_sqlite_eqp(rows: &[EqpRow]) -> Result<PlanTree, PlanError> {
    if rows.is_empty() {
        return Err(PlanError::Empty);
    }
    // Sizes first, before anything is allocated (fix round 1).
    if rows.len() > MAX_PLAN_NODES {
        return Err(PlanError::TooManyNodes);
    }
    let bound = eqp_raw_len(rows);
    if bound > MAX_PLAN_BYTES {
        return Err(PlanError::TooLarge { bytes: bound });
    }
    let raw = eqp_raw_text(rows);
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
    let mut b = Builder::new(raw.len());
    let (root, firsts): (Option<NodeId>, Vec<usize>) = match top.as_slice() {
        [one] => (None, vec![*one]),
        many => (Some(b.push(None, PlanNode::new(EQP_ROOT))?), many.to_vec()),
    };
    let mut stack: Vec<(Option<NodeId>, usize)> =
        firsts.into_iter().rev().map(|i| (root, i)).collect();
    while let Some((parent, i)) = stack.pop() {
        let n = node(&mut b, &rows[i].detail);
        let id = b.push(parent, n)?;
        for k in kids[i].iter().rev() {
            stack.push((Some(id), *k));
        }
    }
    if orphans > 0 {
        b.warn(PlanWarning::OrphanRows(orphans));
    }
    b.finish(&raw, DialectId::Sqlite, PlanFormat::SqliteEqp)
}

/// A row's node: `SCAN t`, `SEARCH t USING [COVERING] INDEX i (…)` and the older `SCAN TABLE t`
/// name a table and an index; any other detail is the operation as written.
fn node(b: &mut Builder, detail: &str) -> PlanNode {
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
        b.detail(&mut n, "detail", detail.to_string());
    }
    n
}
