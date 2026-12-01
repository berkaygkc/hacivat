//! MySQL plans → [`PlanTree`] (`alg/20` HV-EXEC-13 step 3): `EXPLAIN FORMAT=JSON` (format
//! version 1, the `query_block` / `nested_loop` document; version 2, the `operation` / `inputs`
//! tree) and the indented `->` text of `EXPLAIN ANALYZE` and `EXPLAIN FORMAT=TREE`.
//!
//! Version 1 has no single node shape: a block holds a `table`, a `nested_loop` array of
//! tables, wrappers (`ordering_operation`, `grouping_operation`, `duplicates_removal`, …) and
//! subquery arrays. Every structural member becomes a node named by its key (a table: by its
//! `access_type`), in document order; every other member is a detail, `cost_info` flattened.

use sql_dialect::DialectId;

use super::json::{self, Json};
use super::model::{
    Actual, Builder, Cost, NodeId, ObjectName, PlanError, PlanFormat, PlanNode, PlanTree,
    PlanWarning, check_size,
};

/// Which MySQL output is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MySqlFormat {
    /// `EXPLAIN FORMAT=JSON`.
    Json,
    /// `EXPLAIN ANALYZE` / `EXPLAIN FORMAT=TREE`.
    Tree,
}

/// Reads a MySQL plan in `format`.
pub fn normalize_mysql(raw: &str, format: MySqlFormat) -> Result<PlanTree, PlanError> {
    check_size(raw)?;
    match format {
        MySqlFormat::Json => json_plan(raw),
        MySqlFormat::Tree => tree_plan(raw),
    }
}

// ---------------------------------------------------------------------------------------------
// FORMAT=JSON

fn json_plan(raw: &str) -> Result<PlanTree, PlanError> {
    let doc = json::parse(raw)?;
    let mut b = Builder::new();
    if let Some(block) = doc.get("query_block") {
        v1(&mut b, None, "query_block", block)?;
        let mut tree = PlanTree::new(b.nodes, raw, DialectId::MySql, PlanFormat::MySqlJson);
        if let Some(c) = block
            .get("cost_info")
            .and_then(|c| c.get("query_cost"))
            .map(Json::render)
        {
            tree.summary.push(("query_cost".into(), c.into()));
        }
        Ok(tree)
    } else if doc.get("operation").is_some() {
        v2(&mut b, &doc)?;
        let mut tree = PlanTree::new(b.nodes, raw, DialectId::MySql, PlanFormat::MySqlJson);
        // Version 2's actual times are per loop, like the tree text's.
        tree.times_per_loop = true;
        if let Some(q) = doc.get("query").and_then(Json::as_str) {
            tree.summary.push(("query".into(), q.into()));
        }
        Ok(tree)
    } else {
        Err(PlanError::NotAPlan)
    }
}

/// The members that are nodes of their own when their value is an object.
const CONTAINERS: &[&str] = &[
    "query_block",
    "table",
    "ordering_operation",
    "grouping_operation",
    "duplicates_removal",
    "buffer_result",
    "windowing",
    "union_result",
    "materialized_from_subquery",
];

/// A member that is a node: a known container, or an object holding one at any depth (MariaDB's
/// `filesort` → `temporary_table` → `nested_loop`, `block-nl-join` → `table`). The JSON reader
/// bounds the depth, so the recursion is bounded too.
fn is_container(key: &str, v: &Json) -> bool {
    let Some(members) = v.as_obj() else {
        return false;
    };
    CONTAINERS.contains(&key)
        || members
            .iter()
            .any(|(k, v)| is_container(k, v) || is_group(k, v))
}

/// An array holding nodes: `nested_loop`, `query_specifications`, `attached_subqueries`, …
fn is_group(_key: &str, v: &Json) -> bool {
    v.as_arr().is_some_and(|items| {
        items.iter().any(|i| {
            i.as_obj()
                .is_some_and(|m| m.iter().any(|(k, v)| is_container(k, v)))
        })
    })
}

/// Adds the version-1 node `key: v` under `parent`, then its structural members.
fn v1(b: &mut Builder, parent: Option<NodeId>, key: &str, v: &Json) -> Result<NodeId, PlanError> {
    let members = v.as_obj().ok_or(PlanError::NotAPlan)?;
    let text = |k: &str| v.get(k).and_then(Json::as_str);
    let cost = |k: &str| {
        v.get("cost_info")
            .and_then(|c| c.get(k))
            .and_then(Json::as_f64)
    };
    let mut n = match key {
        "table" => {
            let mut n = PlanNode::new(text("access_type").unwrap_or("table"));
            n.relation = text("table_name").map(ObjectName::new);
            n.index = text("key").map(Into::into);
            n.est_rows = v
                .get("rows_produced_per_join")
                .or_else(|| v.get("rows_examined_per_scan"))
                // MariaDB.
                .or_else(|| v.get("rows"))
                .and_then(Json::as_f64);
            n.est_cost = cost("prefix_cost").map(|t| Cost {
                startup: None,
                total: Some(t),
            });
            n
        }
        "query_block" => {
            let mut n = PlanNode::new(key);
            n.est_cost = cost("query_cost").map(|t| Cost {
                startup: None,
                total: Some(t),
            });
            n
        }
        _ => {
            let mut n = PlanNode::new(key);
            n.relation = text("table_name").map(ObjectName::new);
            n
        }
    };
    for (k, val) in members {
        if is_container(k, val) || is_group(k, val) {
            continue;
        }
        match (k.as_str(), val) {
            ("table_name" | "access_type" | "key" | "rows", _) if key == "table" => {}
            ("table_name", _) => {}
            ("cost_info", Json::Obj(costs)) => {
                for (ck, cv) in costs {
                    n.extra.push((ck.as_str().into(), cv.render().into()));
                }
            }
            _ => n.extra.push((k.as_str().into(), val.render().into())),
        }
    }
    let id = b.push(parent, n)?;
    for (k, val) in members {
        if is_container(k, val) {
            v1(b, Some(id), k, val)?;
        } else if is_group(k, val) {
            group(b, id, k, val)?;
        }
    }
    Ok(id)
}

/// A node `key` whose children are the array's elements. An element's scalar members
/// (`dependent`, `cacheable`) describe its structural members, so they go with them.
fn group(b: &mut Builder, parent: NodeId, key: &str, v: &Json) -> Result<(), PlanError> {
    let g = b.push(Some(parent), PlanNode::new(key))?;
    for item in v.as_arr().unwrap_or_default() {
        let Some(members) = item.as_obj() else {
            continue;
        };
        let notes: Vec<(&String, &Json)> = members
            .iter()
            .filter(|(k, v)| !is_container(k, v) && !is_group(k, v))
            .map(|(k, v)| (k, v))
            .collect();
        for (k, val) in members {
            if is_container(k, val) {
                let id = v1(b, Some(g), k, val)?;
                for (nk, nv) in &notes {
                    b.nodes[id.index()]
                        .extra
                        .push((nk.as_str().into(), nv.render().into()));
                }
            } else if is_group(k, val) {
                group(b, g, k, val)?;
            }
        }
    }
    Ok(())
}

/// Version 2: `operation` nodes with `inputs`.
fn v2(b: &mut Builder, root: &Json) -> Result<(), PlanError> {
    let mut stack: Vec<(Option<NodeId>, &Json)> = vec![(None, root)];
    while let Some((parent, v)) = stack.pop() {
        let members = v.as_obj().ok_or(PlanError::NotAPlan)?;
        let op = v
            .get("operation")
            .and_then(Json::as_str)
            .ok_or(PlanError::NotAPlan)?;
        let text = |k: &str| v.get(k).and_then(Json::as_str);
        let num = |k: &str| v.get(k).and_then(Json::as_f64);
        let mut n = PlanNode::new(op);
        n.relation = text("table_name").map(|name| ObjectName {
            schema: text("schema_name").map(Into::into),
            name: name.into(),
            alias: text("alias").filter(|a| *a != name).map(Into::into),
        });
        n.index = text("index_name").map(Into::into);
        n.est_rows = num("estimated_rows");
        let cost = Cost {
            startup: num("estimated_first_row_cost"),
            total: num("estimated_total_cost"),
        };
        n.est_cost = (cost.startup.is_some() || cost.total.is_some()).then_some(cost);
        match num("actual_loops") {
            Some(l) if l <= 0.0 => n.never_executed = true,
            Some(l) => {
                n.actual = Some(Actual {
                    startup_ms: num("actual_first_row_ms"),
                    total_ms: num("actual_last_row_ms"),
                    rows: num("actual_rows"),
                    loops: l as u64,
                })
            }
            None => {}
        }
        const READ: &[&str] = &[
            "operation",
            "table_name",
            "schema_name",
            "alias",
            "index_name",
            "estimated_rows",
            "estimated_first_row_cost",
            "estimated_total_cost",
            "actual_loops",
            "actual_first_row_ms",
            "actual_last_row_ms",
            "actual_rows",
        ];
        let mut kids: Vec<&Json> = Vec::new();
        for (k, val) in members {
            let nodes = val.as_arr().filter(|items| {
                !items.is_empty() && items.iter().all(|i| i.get("operation").is_some())
            });
            match nodes {
                Some(items) => kids.extend(items),
                None if READ.contains(&k.as_str()) => {}
                None => n.extra.push((k.as_str().into(), val.render().into())),
            }
        }
        let id = b.push(parent, n)?;
        for k in kids.into_iter().rev() {
            stack.push((Some(id), k));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The tree text

fn tree_plan(raw: &str) -> Result<PlanTree, PlanError> {
    let mut b = Builder::new();
    // (indentation, node) of the open ancestors.
    let mut open: Vec<(usize, NodeId)> = Vec::new();
    let mut unread = 0usize;
    for line in raw.lines() {
        let body = line.trim_start_matches(' ');
        let indent = line.len() - body.len();
        let Some(text) = body.strip_prefix("->") else {
            if body.trim().is_empty() {
                continue;
            }
            // Text that is not a node: kept in the node above.
            let Some(&(_, last)) = open.last() else {
                return Err(PlanError::NotAPlan);
            };
            unread += 1;
            let node = &mut b.nodes[last.index()];
            node.extra.push(("detail".into(), body.trim().into()));
            continue;
        };
        while open.last().is_some_and(|(i, _)| *i >= indent) {
            open.pop();
        }
        // A second top-level node (none expected) goes under the first.
        let parent = open.last().map(|(_, id)| *id).or_else(|| {
            (!b.nodes.is_empty()).then(|| {
                unread += 1;
                NodeId(0)
            })
        });
        let id = b.push(parent, tree_node(text.trim()))?;
        open.push((indent, id));
    }
    if b.nodes.is_empty() {
        return Err(PlanError::NotAPlan);
    }
    let mut tree = PlanTree::new(b.nodes, raw, DialectId::MySql, PlanFormat::MySqlTree);
    if unread > 0 {
        tree.warnings.push(PlanWarning::UnreadLines(unread));
    }
    Ok(tree)
}

/// One `->` line: `<label>  (cost=… rows=…) (actual time=a..b rows=… loops=…)`.
fn tree_node(text: &str) -> PlanNode {
    let mut label = text;
    let mut est: Option<&str> = None;
    let mut act: Option<&str> = None;
    let mut never = false;
    // The metric groups are the trailing parenthesised ones; a condition in the label stays.
    while let Some((before, group)) = trailing_group(label) {
        if group.starts_with("cost=") || group.starts_with("rows=") {
            est = Some(group);
        } else if group.starts_with("actual ") {
            act = Some(group);
        } else if group == "never executed" {
            never = true;
        } else {
            break;
        }
        label = before.trim_end();
    }
    let mut n = PlanNode::new(label);
    if let Some(e) = est {
        let mut cost = Cost::default();
        for (k, v) in pairs(e) {
            match k {
                "cost" => (cost.startup, cost.total) = range(v),
                "rows" => n.est_rows = num(v),
                _ => {}
            }
        }
        n.est_cost = (cost.startup.is_some() || cost.total.is_some()).then_some(cost);
    }
    if let Some(a) = act {
        let mut actual = Actual {
            startup_ms: None,
            total_ms: None,
            rows: None,
            loops: 1,
        };
        for (k, v) in pairs(a.trim_start_matches("actual ")) {
            match k {
                "time" => (actual.startup_ms, actual.total_ms) = range(v),
                "rows" => actual.rows = num(v),
                "loops" => actual.loops = v.parse().unwrap_or(1),
                _ => {}
            }
        }
        if actual.loops == 0 {
            never = true;
        } else {
            n.actual = Some(actual);
        }
    }
    n.never_executed = never;
    (n.relation, n.index) = object_of(label);
    n
}

/// The last `( … )` group of `s` when `s` ends with it: (the text before it, its contents).
fn trailing_group(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_end();
    if !s.ends_with(')') {
        return None;
    }
    let mut depth = 0usize;
    for (i, c) in s.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[..i], &s[i + 1..s.len() - 1]));
                }
            }
            _ => {}
        }
    }
    None
}

fn pairs(s: &str) -> impl Iterator<Item = (&str, &str)> {
    s.split_whitespace().filter_map(|p| p.split_once('='))
}

fn num(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// `a..b` (or one value, the total).
fn range(s: &str) -> (Option<f64>, Option<f64>) {
    match s.split_once("..") {
        Some((a, b)) => (num(a), num(b)),
        None => (None, num(s)),
    }
}

/// The table and index a label names: `… on <table> [using <index>] …`, before any condition.
fn object_of(label: &str) -> (Option<ObjectName>, Option<std::sync::Arc<str>>) {
    let head = label.split('(').next().unwrap_or_default();
    if head.contains(':') {
        // `Filter: …`, `Sort: …`: an expression, not an object.
        return (None, None);
    }
    let Some((_, rest)) = head.split_once(" on ") else {
        return (None, None);
    };
    let mut words = rest.split_whitespace();
    let Some(table) = words.next() else {
        return (None, None);
    };
    let index = match words.next() {
        Some("using") => words.next().map(Into::into),
        _ => None,
    };
    (Some(ObjectName::new(table)), index)
}
