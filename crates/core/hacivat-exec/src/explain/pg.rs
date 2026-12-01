//! PostgreSQL `EXPLAIN (FORMAT JSON)` → [`PlanTree`] (`alg/20` HV-EXEC-13 step 3: the `Plan` /
//! `Plans` walker).
//!
//! The output is an array of one object per statement (`[{"Plan": {…}, "Planning Time": …}]`);
//! the first is read, and more are [`PlanWarning::ExtraPlans`]. A node's `Node Type`, relation,
//! index, estimates and actuals are read into the model; every other member is kept as a detail.
//! A node with `Actual Loops: 0` under `ANALYZE` never ran.

use sql_dialect::DialectId;

use super::json::{self, Json};
use super::model::{
    Actual, Builder, Cost, NodeId, ObjectName, PlanError, PlanFormat, PlanNode, PlanTree,
    PlanWarning, check_size,
};

/// The members read into the model (not repeated as details).
const READ: &[&str] = &[
    "Node Type",
    "Plans",
    "Relation Name",
    "Schema",
    "Alias",
    "Index Name",
    "Plan Rows",
    "Startup Cost",
    "Total Cost",
    "Actual Startup Time",
    "Actual Total Time",
    "Actual Rows",
    "Actual Loops",
];

/// Reads PostgreSQL's JSON plan output.
pub fn normalize_pg_json(raw: &str) -> Result<PlanTree, PlanError> {
    check_size(raw)?;
    let doc = json::parse(raw)?;
    let (first, more) = match &doc {
        Json::Arr(a) => (a.first().ok_or(PlanError::NotAPlan)?, a.len() - 1),
        obj @ Json::Obj(_) => (obj, 0),
        _ => return Err(PlanError::NotAPlan),
    };
    let plan = first.get("Plan").ok_or(PlanError::NotAPlan)?;
    let mut b = Builder::new();
    // Iterative: a plan's depth is the server's, not ours to recurse on.
    let mut stack: Vec<(Option<NodeId>, &Json)> = vec![(None, plan)];
    while let Some((parent, obj)) = stack.pop() {
        let id = b.push(parent, node(obj)?)?;
        if let Some(kids) = obj.get("Plans") {
            let kids = kids.as_arr().ok_or(PlanError::NotAPlan)?;
            // Pushed in reverse so they are visited, and numbered, in order.
            for k in kids.iter().rev() {
                stack.push((Some(id), k));
            }
        }
    }
    let mut tree = PlanTree::new(b.nodes, raw, DialectId::Postgres, PlanFormat::PgJson);
    let members = first.as_obj().ok_or(PlanError::NotAPlan)?;
    for (k, v) in members {
        if k != "Plan" {
            tree.summary.push((k.as_str().into(), v.render().into()));
        }
    }
    if more > 0 {
        tree.warnings.push(PlanWarning::ExtraPlans(more));
    }
    Ok(tree)
}

fn node(obj: &Json) -> Result<PlanNode, PlanError> {
    let members = obj.as_obj().ok_or(PlanError::NotAPlan)?;
    let op = obj
        .get("Node Type")
        .and_then(Json::as_str)
        .ok_or(PlanError::NotAPlan)?;
    let mut n = PlanNode::new(op);
    let text = |k: &str| obj.get(k).and_then(Json::as_str);
    let num = |k: &str| obj.get(k).and_then(Json::as_f64);
    n.relation = text("Relation Name").map(|name| ObjectName {
        schema: text("Schema").map(Into::into),
        name: name.into(),
        alias: text("Alias").filter(|a| *a != name).map(Into::into),
    });
    n.index = text("Index Name").map(Into::into);
    n.est_rows = num("Plan Rows");
    let cost = Cost {
        startup: num("Startup Cost"),
        total: num("Total Cost"),
    };
    n.est_cost = (cost.startup.is_some() || cost.total.is_some()).then_some(cost);
    if let Some(loops) = num("Actual Loops") {
        let loops = if loops >= 0.0 { loops as u64 } else { 0 };
        if loops == 0 {
            n.never_executed = true;
        } else {
            n.actual = Some(Actual {
                startup_ms: num("Actual Startup Time"),
                total_ms: num("Actual Total Time"),
                rows: num("Actual Rows"),
                loops,
            });
        }
    }
    for (k, v) in members {
        if !READ.contains(&k.as_str()) {
            n.extra.push((k.as_str().into(), v.render().into()));
        }
    }
    Ok(n)
}
