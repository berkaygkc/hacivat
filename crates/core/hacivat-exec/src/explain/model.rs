//! The normalized plan (`alg/20` HV-EXEC-13; Task 47a): one tree for every engine, with the
//! estimates and actuals a tree table, a diagram and a flame graph read, and the server's own
//! output kept verbatim beside it.
//!
//! Operation names (`Seq Scan`, `Table scan`, `SCAN`) are engine terms: never translated, never
//! re-cased. A plan that cannot be normalized is [`Plan::Raw`]: its text is shown as the server
//! sent it.
//!
//! A [`PlanTree`] is made only by this module's readers (fix round 1): its fields are private,
//! so every [`NodeId`] in it names one of its nodes, every node but the root has exactly one
//! parent, and there is no cycle.

use std::sync::Arc;

use sql_dialect::DialectId;

/// The largest plan output normalized (`alg/20` HV-EXEC-13 edge cases: "a JSON plan larger
/// than 50 MB"). Larger output is [`PlanError::TooLarge`] and is shown raw.
pub const MAX_PLAN_BYTES: usize = 50 << 20;

/// The most nodes a normalized plan holds; more is [`PlanError::TooManyNodes`] (shown raw).
pub const MAX_PLAN_NODES: usize = 200_000;

/// The estimate-vs-actual ratio flagged ([`PlanTree::estimate_off`]): ten times either way.
pub const ESTIMATE_OFF_RATIO: f64 = 10.0;

/// The largest time a node is credited with (ms); larger or infinite values are capped, and
/// negative or NaN ones count as 0, so no timing is ever NaN or infinite.
pub const MAX_NODE_MS: f64 = 1e15;

/// A node's index in its tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub(crate) u32);

impl NodeId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A detail's key (an engine term, untranslated: `Hash Cond`, `attached_condition`).
pub type Key = Arc<str>;
/// A detail's value, as the server wrote it.
pub type Value = Arc<str>;

/// The object a node reads.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjectName {
    pub schema: Option<Arc<str>>,
    pub name: Arc<str>,
    pub alias: Option<Arc<str>>,
}

impl ObjectName {
    pub fn new(name: &str) -> Self {
        ObjectName {
            schema: None,
            name: name.into(),
            alias: None,
        }
    }
}

/// The planner's cost estimate, in the engine's own units.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Cost {
    pub startup: Option<f64>,
    pub total: Option<f64>,
}

/// What a node did when the statement ran (`EXPLAIN ANALYZE`). Times and rows are per loop
/// where the engine reports them so ([`PlanTree::times_per_loop`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Actual {
    pub startup_ms: Option<f64>,
    pub total_ms: Option<f64>,
    pub rows: Option<f64>,
    pub loops: u64,
}

/// One operation of the plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanNode {
    pub(crate) op: Arc<str>,
    pub(crate) relation: Option<ObjectName>,
    pub(crate) index: Option<Arc<str>>,
    pub(crate) est_rows: Option<f64>,
    pub(crate) est_cost: Option<Cost>,
    pub(crate) actual: Option<Actual>,
    pub(crate) never_executed: bool,
    pub(crate) children: Vec<NodeId>,
    pub(crate) extra: Vec<(Key, Value)>,
}

impl PlanNode {
    /// A node named `op` with nothing else known.
    pub(crate) fn new(op: &str) -> Self {
        PlanNode {
            op: op.into(),
            relation: None,
            index: None,
            est_rows: None,
            est_cost: None,
            actual: None,
            never_executed: false,
            children: Vec::new(),
            extra: Vec::new(),
        }
    }

    /// The engine's name for the operation.
    pub fn op(&self) -> &str {
        &self.op
    }

    pub fn relation(&self) -> Option<&ObjectName> {
        self.relation.as_ref()
    }

    pub fn index(&self) -> Option<&str> {
        self.index.as_deref()
    }

    pub fn est_rows(&self) -> Option<f64> {
        self.est_rows
    }

    pub fn est_cost(&self) -> Option<Cost> {
        self.est_cost
    }

    /// `None` without `ANALYZE`, and for a node that never ran.
    pub fn actual(&self) -> Option<Actual> {
        self.actual
    }

    /// The statement ran (`ANALYZE`) but this node did not (`never executed`; drawn dimmed).
    pub fn never_executed(&self) -> bool {
        self.never_executed
    }

    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    /// Every other detail the server gave, in its order.
    pub fn extras(&self) -> &[(Key, Value)] {
        &self.extra
    }

    /// The detail named `key`.
    pub fn extra(&self, key: &str) -> Option<&str> {
        self.extra
            .iter()
            .find(|(k, _)| &**k == key)
            .map(|(_, v)| &**v)
    }
}

/// Which output a plan was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanFormat {
    /// PostgreSQL `EXPLAIN (FORMAT JSON)`.
    PgJson,
    /// MySQL `EXPLAIN FORMAT=JSON` (format version 1 `query_block`, or version 2 `inputs`).
    MySqlJson,
    /// MySQL `EXPLAIN ANALYZE` / `FORMAT=TREE`: indented `->` lines.
    MySqlTree,
    /// SQLite `EXPLAIN QUERY PLAN`: `id`, `parent`, `detail` rows.
    SqliteEqp,
    /// Shown verbatim only.
    Raw,
}

/// Something about the output that the tree does not show.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PlanWarning {
    /// The output held more than one plan; the first is shown.
    ExtraPlans(usize),
    /// SQLite rows whose `parent` names no earlier row: placed under the root.
    OrphanRows(usize),
    /// MySQL tree lines that were not `->` nodes: kept in the node above as `detail`.
    UnreadLines(usize),
    /// Details beyond the budget (twice the output's size) were left out; the raw view has
    /// them.
    DetailsTruncated,
}

/// Why a plan was not normalized.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PlanError {
    /// No output.
    Empty,
    /// Output over [`MAX_PLAN_BYTES`] (a cell over it: at least `MAX_PLAN_BYTES + 1`).
    TooLarge { bytes: usize },
    /// An answer of more rows than [`MAX_PLAN_NODES`] (fix round 4, M-d).
    TooManyRows { rows: u64 },
    /// JSON nested deeper than the reader's limit.
    TooDeep,
    /// More than [`MAX_PLAN_NODES`] nodes.
    TooManyNodes,
    /// More JSON values than the reader's budget (eight per plan node).
    TooManyValues,
    /// Not JSON (the byte offset where reading stopped).
    Malformed { offset: usize },
    /// Well-formed, but not a plan of the expected shape.
    NotAPlan,
}

/// One normalized plan: its nodes in pre-order from [`Self::root`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlanTree {
    pub(crate) nodes: Vec<PlanNode>,
    pub(crate) root: NodeId,
    pub(crate) raw: Arc<str>,
    pub(crate) dialect: DialectId,
    pub(crate) format: PlanFormat,
    pub(crate) times_per_loop: bool,
    pub(crate) summary: Vec<(Key, Value)>,
    pub(crate) warnings: Vec<PlanWarning>,
}

/// How a node's children's time combines (`alg/20` HV-EXEC-13 step 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombineKind {
    /// The children ran side by side (PostgreSQL `Gather`, `Gather Merge`): the longest.
    Parallel,
    /// The children ran one after another: the sum.
    Sequential,
}

/// A node's measured time (`alg/20` HV-EXEC-13 steps 5–6). Always finite and ≥ 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeTiming {
    /// The node's time over all its loops, its children's included.
    pub total_ms: f64,
    /// The node's own time: `total − combine(children)`, clamped at 0.
    pub self_ms: f64,
    /// The children took longer than the node (instrumentation overhead, timer granularity,
    /// per-loop rounding): `self_ms` was clamped.
    pub inconsistent: bool,
}

/// `x` as a time: NaN and negative are 0, anything above [`MAX_NODE_MS`] (∞ included) is
/// capped.
fn ms(x: f64) -> f64 {
    if x.is_nan() || x <= 0.0 {
        0.0
    } else {
        x.min(MAX_NODE_MS)
    }
}

impl PlanTree {
    pub fn nodes(&self) -> &[PlanNode] {
        &self.nodes
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The server's output, verbatim (the Raw view).
    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn dialect(&self) -> DialectId {
        self.dialect
    }

    pub fn format(&self) -> PlanFormat {
        self.format
    }

    /// Whether [`Actual`] times are per loop (PostgreSQL, MySQL): a node's total time is then
    /// its time × its loops (`alg/20` HV-EXEC-13 step 5).
    pub fn times_per_loop(&self) -> bool {
        self.times_per_loop
    }

    /// Plan-level details (`Planning Time`, `Execution Time`, `query_cost`, …).
    pub fn summary_items(&self) -> &[(Key, Value)] {
        &self.summary
    }

    pub fn warnings(&self) -> &[PlanWarning] {
        &self.warnings
    }

    /// The node `id` of this tree. Panics on an id of another tree that this one does not
    /// have ([`Self::get`] does not).
    pub fn node(&self, id: NodeId) -> &PlanNode {
        &self.nodes[id.index()]
    }

    pub fn get(&self, id: NodeId) -> Option<&PlanNode> {
        self.nodes.get(id.index())
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The plan-level detail named `key`.
    pub fn summary(&self, key: &str) -> Option<&str> {
        self.summary
            .iter()
            .find(|(k, _)| &**k == key)
            .map(|(_, v)| &**v)
    }

    /// Every node with its depth (the root is 0), parents before children, siblings in order.
    pub fn depth_first(&self) -> Vec<(NodeId, usize)> {
        let mut out = Vec::with_capacity(self.nodes.len());
        let mut stack = vec![(self.root, 0usize)];
        while let Some((id, depth)) = stack.pop() {
            out.push((id, depth));
            for c in self.node(id).children.iter().rev() {
                stack.push((*c, depth + 1));
            }
        }
        out
    }

    /// How `id`'s children's time combines: in parallel under PostgreSQL's `Gather` and
    /// `Gather Merge`, one after another everywhere else.
    pub fn combine_kind(&self, id: NodeId) -> CombineKind {
        let op = &*self.node(id).op;
        let parallel = matches!(self.dialect, DialectId::Postgres | DialectId::PgWire(_))
            && matches!(op, "Gather" | "Gather Merge");
        if parallel {
            CombineKind::Parallel
        } else {
            CombineKind::Sequential
        }
    }

    /// The measured time of every node (indexed like [`Self::nodes`]), or `None` when the plan
    /// carries no actual times. A node that never ran took 0 ms. Every value is finite and
    /// ≥ 0 ([`MAX_NODE_MS`]).
    pub fn timings(&self) -> Option<Vec<NodeTiming>> {
        let timed = self
            .nodes
            .iter()
            .any(|n| n.actual.is_some_and(|a| a.total_ms.is_some()));
        if !timed {
            return None;
        }
        let total = |n: &PlanNode| -> f64 {
            match n.actual {
                Some(Actual {
                    total_ms: Some(t),
                    loops,
                    ..
                }) if self.times_per_loop => ms(ms(t) * loops as f64),
                Some(Actual {
                    total_ms: Some(t), ..
                }) => ms(t),
                _ => 0.0,
            }
        };
        let mut out: Vec<NodeTiming> = self
            .nodes
            .iter()
            .map(|n| NodeTiming {
                total_ms: total(n),
                self_ms: 0.0,
                inconsistent: false,
            })
            .collect();
        for (i, n) in self.nodes.iter().enumerate() {
            let kids = n.children.iter().map(|c| out[c.index()].total_ms);
            // At most `MAX_PLAN_NODES` × `MAX_NODE_MS`: finite.
            let combined = match self.combine_kind(NodeId(i as u32)) {
                CombineKind::Parallel => kids.fold(0.0, f64::max),
                CombineKind::Sequential => kids.sum(),
            };
            let own = out[i].total_ms - combined;
            out[i].self_ms = ms(own);
            out[i].inconsistent = own < 0.0;
        }
        Some(out)
    }

    /// Whether `id`'s row estimate is off by [`ESTIMATE_OFF_RATIO`] or more either way from
    /// the rows it returned per loop (`alg/20` HV-EXEC-13 step 7). Needs both numbers.
    pub fn estimate_off(&self, id: NodeId) -> bool {
        let n = self.node(id);
        let (Some(est), Some(act)) = (n.est_rows, n.actual.and_then(|a| a.rows)) else {
            return false;
        };
        let (est, act) = (est.max(1.0), act.max(1.0));
        est / act >= ESTIMATE_OFF_RATIO || act / est >= ESTIMATE_OFF_RATIO
    }
}

/// Why a plan is shown raw.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RawWhy {
    /// The dialect has no normalizer (`alg/20` HV-EXEC-13: "Raw for every other dialect").
    NoNormalizer,
    /// The normalizer could not read the output.
    Failed(PlanError),
}

/// A plan shown verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct RawPlan {
    /// The output, verbatim (cut at [`MAX_PLAN_BYTES`] when it was larger).
    pub text: Arc<str>,
    pub dialect: DialectId,
    pub why: RawWhy,
}

/// What a plan view shows: the tree, or the server's text when there is none.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    Tree(PlanTree),
    Raw(RawPlan),
}

impl Plan {
    /// The server's output, verbatim, whichever view it is.
    pub fn raw(&self) -> &str {
        match self {
            Plan::Tree(t) => &t.raw,
            Plan::Raw(r) => &r.text,
        }
    }

    pub fn tree(&self) -> Option<&PlanTree> {
        match self {
            Plan::Tree(t) => Some(t),
            Plan::Raw(_) => None,
        }
    }
}

/// Builds a tree in pre-order (parents before children) under the node cap and the detail
/// budget (fix round 1, I1: details never total more than twice the output's size).
pub(crate) struct Builder {
    pub(crate) nodes: Vec<PlanNode>,
    summary: Vec<(Key, Value)>,
    warnings: Vec<PlanWarning>,
    budget: usize,
    truncated: bool,
}

impl Builder {
    /// A builder for output of `raw_len` bytes.
    pub(crate) fn new(raw_len: usize) -> Self {
        Builder {
            nodes: Vec::new(),
            summary: Vec::new(),
            warnings: Vec::new(),
            budget: raw_len.saturating_mul(2),
            truncated: false,
        }
    }

    /// Takes `len` bytes of the detail budget: `false` (and the plan is marked truncated) when
    /// they do not fit.
    fn take(&mut self, len: usize) -> bool {
        if len <= self.budget {
            self.budget -= len;
            true
        } else {
            self.truncated = true;
            false
        }
    }

    /// Adds detail `key: value` to `node` within the budget.
    pub(crate) fn detail(&mut self, node: &mut PlanNode, key: &str, value: String) {
        if self.take(key.len() + value.len()) {
            node.extra.push((key.into(), value.into()));
        }
    }

    /// [`Self::detail`] on a node already added.
    pub(crate) fn detail_at(&mut self, id: NodeId, key: &str, value: String) {
        if self.take(key.len() + value.len()) {
            self.nodes[id.index()]
                .extra
                .push((key.into(), value.into()));
        }
    }

    /// Adds plan-level detail `key: value` within the budget.
    pub(crate) fn summary(&mut self, key: &str, value: String) {
        if self.take(key.len() + value.len()) {
            self.summary.push((key.into(), value.into()));
        }
    }

    pub(crate) fn warn(&mut self, w: PlanWarning) {
        self.warnings.push(w);
    }

    /// Adds `node` under `parent` (none: the root) and answers its id.
    pub(crate) fn push(
        &mut self,
        parent: Option<NodeId>,
        node: PlanNode,
    ) -> Result<NodeId, PlanError> {
        if self.nodes.len() >= MAX_PLAN_NODES {
            return Err(PlanError::TooManyNodes);
        }
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(node);
        if let Some(p) = parent {
            self.nodes[p.index()].children.push(id);
        }
        Ok(id)
    }

    /// The tree read from `raw`.
    pub(crate) fn finish(
        mut self,
        raw: &str,
        dialect: DialectId,
        format: PlanFormat,
    ) -> Result<PlanTree, PlanError> {
        if self.nodes.is_empty() {
            return Err(PlanError::NotAPlan);
        }
        if self.truncated {
            self.warnings.push(PlanWarning::DetailsTruncated);
        }
        Ok(PlanTree {
            nodes: self.nodes,
            root: NodeId(0),
            raw: raw.into(),
            dialect,
            format,
            times_per_loop: matches!(format, PlanFormat::PgJson | PlanFormat::MySqlTree),
            summary: self.summary,
            warnings: self.warnings,
        })
    }
}

/// `raw` within the size limit and not blank.
pub(crate) fn check_size(raw: &str) -> Result<(), PlanError> {
    if raw.len() > MAX_PLAN_BYTES {
        return Err(PlanError::TooLarge { bytes: raw.len() });
    }
    if raw.trim().is_empty() {
        return Err(PlanError::Empty);
    }
    Ok(())
}
