//! MySQL plans → [`PlanTree`] (`alg/20` HV-EXEC-13 step 3): `EXPLAIN FORMAT=JSON` (format
//! version 1, the `query_block` / `nested_loop` document; version 2, the `operation` / `inputs`
//! tree) and the indented `->` text of `EXPLAIN ANALYZE` and `EXPLAIN FORMAT=TREE`.
//!
//! Version 1 has no single node shape: a block holds a `table`, a `nested_loop` array of
//! tables, wrappers (`ordering_operation`, `grouping_operation`, `duplicates_removal`, …) and
//! subquery arrays. Every structural member becomes a node named by its key (a table: by its
//! `access_type`), in document order; every other member is a detail, `cost_info` flattened.
//!
//! Fix round 1: which objects are structural is decided once, bottom up, in one pass over the
//! document ([`Shapes`], I4); the walk is iterative (I3); an array element's scalar notes
//! (`dependent`, `cacheable`) go to its first node only, and every detail is within the
//! builder's budget (I1).

use std::collections::HashMap;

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
    let mut b = Builder::new(raw.len());
    if let Some(block) = doc.get("query_block") {
        let (shapes, _) = Shapes::of(&doc);
        v1(&mut b, &shapes, block)?;
        if let Some(c) = block
            .get("cost_info")
            .and_then(|c| c.get("query_cost"))
            .map(Json::render)
        {
            b.summary("query_cost", c);
        }
        b.finish(raw, DialectId::MySql, PlanFormat::MySqlJson)
    } else if doc.get("operation").is_some() {
        v2(&mut b, &doc)?;
        if let Some(q) = doc.get("query").and_then(Json::as_str) {
            b.summary("query", q.to_string());
        }
        let mut tree = b.finish(raw, DialectId::MySql, PlanFormat::MySqlJson)?;
        // Version 2's actual times are per loop, like the tree text's.
        tree.times_per_loop = true;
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

fn addr(v: &Json<'_>) -> usize {
    std::ptr::from_ref(v) as usize
}

/// Whether each object of a document is structural: it holds a container or a group at any
/// depth (MariaDB's `filesort` → `temporary_table` → `nested_loop`, `block-nl-join` → `table`).
/// Decided once per object, children before parents.
struct Shapes {
    structural: HashMap<usize, bool>,
}

impl Shapes {
    /// The shapes of `doc`'s objects, and how many values the pass visited (each once).
    fn of(doc: &Json<'_>) -> (Shapes, usize) {
        let mut s = Shapes {
            structural: HashMap::new(),
        };
        let mut visits = 0usize;
        let mut stack: Vec<(&Json<'_>, bool)> = vec![(doc, false)];
        while let Some((v, done)) = stack.pop() {
            match v {
                Json::Obj(m) if !done => {
                    visits += 1;
                    stack.push((v, true));
                    stack.extend(m.iter().map(|(_, c)| (c, false)));
                }
                Json::Arr(a) => {
                    visits += 1;
                    stack.extend(a.iter().map(|c| (c, false)));
                }
                Json::Obj(m) => {
                    let structural = m.iter().any(|(k, c)| s.is_container(k, c) || s.is_group(c));
                    s.structural.insert(addr(v), structural);
                }
                _ => visits += 1,
            }
        }
        (s, visits)
    }

    fn structural(&self, v: &Json<'_>) -> bool {
        self.structural.get(&addr(v)).copied().unwrap_or(false)
    }

    /// A member that is a node: a known container, or a structural object.
    fn is_container(&self, key: &str, v: &Json<'_>) -> bool {
        matches!(v, Json::Obj(_)) && (CONTAINERS.contains(&key) || self.structural(v))
    }

    /// An array holding nodes: `nested_loop`, `query_specifications`, `attached_subqueries`, …
    fn is_group(&self, v: &Json<'_>) -> bool {
        v.as_arr().is_some_and(|items| {
            items
                .iter()
                .any(|i| matches!(i, Json::Obj(_)) && self.structural(i))
        })
    }
}

/// How many values the structural pass over `doc` visits (I4's test).
#[cfg(test)]
pub(crate) fn shape_visits(doc: &Json<'_>) -> usize {
    Shapes::of(doc).1
}

/// A node still to add.
enum Work<'d, 'a> {
    /// The container `key: v` under `parent`, with the notes of its array element.
    Container {
        parent: Option<NodeId>,
        key: &'d str,
        v: &'d Json<'a>,
        notes: Vec<(&'d str, &'d Json<'a>)>,
    },
    /// A node `key` under `parent` whose children are the array's elements.
    Group {
        parent: NodeId,
        key: &'d str,
        v: &'d Json<'a>,
    },
}

/// Version 1, from the `query_block`, iteratively.
fn v1(b: &mut Builder, shapes: &Shapes, block: &Json<'_>) -> Result<(), PlanError> {
    let mut stack = vec![Work::Container {
        parent: None,
        key: "query_block",
        v: block,
        notes: Vec::new(),
    }];
    while let Some(work) = stack.pop() {
        let mut next: Vec<Work<'_, '_>> = Vec::new();
        match work {
            Work::Container {
                parent,
                key,
                v,
                notes,
            } => {
                let n = v1_node(b, shapes, key, v, &notes)?;
                let id = b.push(parent, n)?;
                for (k, val) in v.as_obj().unwrap_or_default() {
                    if shapes.is_container(k, val) {
                        next.push(Work::Container {
                            parent: Some(id),
                            key: k,
                            v: val,
                            notes: Vec::new(),
                        });
                    } else if shapes.is_group(val) {
                        next.push(Work::Group {
                            parent: id,
                            key: k,
                            v: val,
                        });
                    }
                }
            }
            Work::Group { parent, key, v } => {
                let g = b.push(Some(parent), PlanNode::new(key))?;
                for item in v.as_arr().unwrap_or_default() {
                    let Some(members) = item.as_obj() else {
                        continue;
                    };
                    let mut notes: Vec<(&str, &Json<'_>)> = members
                        .iter()
                        .filter(|(k, v)| !shapes.is_container(k, v) && !shapes.is_group(v))
                        .map(|(k, v)| (&**k, v))
                        .collect();
                    for (k, val) in members {
                        if shapes.is_container(k, val) {
                            next.push(Work::Container {
                                parent: Some(g),
                                key: k,
                                v: val,
                                // The element's notes go with its first node only.
                                notes: std::mem::take(&mut notes),
                            });
                        } else if shapes.is_group(val) {
                            next.push(Work::Group {
                                parent: g,
                                key: k,
                                v: val,
                            });
                        }
                    }
                }
            }
        }
        // Reversed, so they are visited, and numbered, in document order.
        stack.extend(next.into_iter().rev());
    }
    Ok(())
}

/// The version-1 node of container `key: v` (its details within the budget).
fn v1_node(
    b: &mut Builder,
    shapes: &Shapes,
    key: &str,
    v: &Json<'_>,
    notes: &[(&str, &Json<'_>)],
) -> Result<PlanNode, PlanError> {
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
        if shapes.is_container(k, val) || shapes.is_group(val) {
            continue;
        }
        match (&**k, val) {
            ("table_name" | "access_type" | "key" | "rows", _) if key == "table" => {}
            ("table_name", _) => {}
            ("cost_info", Json::Obj(costs)) => {
                for (ck, cv) in costs {
                    b.detail(&mut n, ck, cv.render());
                }
            }
            _ => b.detail(&mut n, k, val.render()),
        }
    }
    for (k, val) in notes {
        b.detail(&mut n, k, val.render());
    }
    Ok(n)
}

/// Version 2: `operation` nodes with `inputs`.
fn v2(b: &mut Builder, root: &Json<'_>) -> Result<(), PlanError> {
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
    let mut stack: Vec<(Option<NodeId>, &Json<'_>)> = vec![(None, root)];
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
        let mut kids: Vec<&Json<'_>> = Vec::new();
        for (k, val) in members {
            let nodes = val.as_arr().filter(|items| {
                !items.is_empty() && items.iter().all(|i| i.get("operation").is_some())
            });
            match nodes {
                Some(items) => kids.extend(items),
                None if READ.contains(&&**k) => {}
                None => b.detail(&mut n, k, val.render()),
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
    let mut b = Builder::new(raw.len());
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
            b.detail_at(last, "detail", body.trim().to_string());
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
    if unread > 0 {
        b.warn(PlanWarning::UnreadLines(unread));
    }
    b.finish(raw, DialectId::MySql, PlanFormat::MySqlTree)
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
