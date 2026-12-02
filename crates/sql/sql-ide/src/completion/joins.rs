//! JOIN and ON inference (Task 34; alg/12 SQL-COMPL-02, R-05, D-056).
//!
//! **After `JOIN`** ([`join_candidates`]): the items of the JOIN's left operand (a comma or
//! parentheses bound it; a CTE's name is never a catalog item), nearest first, each a catalog
//! relation `l`. For every relation `o` reachable from one:
//! - tier 1, a real foreign key in either direction (A-13: the catalog lists both ends'),
//!   every column pair of a composite key `AND`-joined in the key's column order;
//! - tier 2, a stored virtual foreign key (D-057), the same way;
//! - tier 3, a rule-based virtual foreign key (R-M5-11, the profile's `[completion]` rules,
//!   [`VfkRule`]): a column of one side whose name matches a rule names `table.column` of the
//!   other;
//! - tier 4, when `name_heuristics` is on: `<x>_id`, `<x>Id`, `id_<x>` ↔ a relation named `x`,
//!   `xs`, `xes` or (`x` ending in `y`) `x→ies`, whose one-column primary key is `id` or
//!   `<x>_id` (English plurals only; Turkish schemas use the rules); and equal column names
//!   where one side's one-column primary key is that column.
//!
//! The item is `o [alias] ON <cond>`: the alias by SQL-COMPL-03 when aliases are on, and always
//! when `o` is already in the statement (a self or second join); `<cond>` is
//! `l.col = o.col` (existing first, D-056) or `o.col = l.col` (`OperandOrder::NewFirst`).
//! Score (SQL-COMPL-05 step 3, A5, A9/R-M5-59): the relation position's role +100, the
//! relation's search-path terms, +10 when `o` is not yet in the statement, the tier (+150,
//! +120, +100, +90), −10 × the distance rank of `l` (0 for the nearest item). The plain
//! relation items stay (step 1g) and rank below.
//!
//! **After `ON`** ([`on_candidates`]), at the condition's start or after `AND`: the relation
//! just joined (`r`, the JOIN's right operand) against the items of its left operand (`L`,
//! nearest first; a later join's items are not seen: `testJoinConditionBeforeAnotherJoin`).
//! Tiers 1-3 as above; with `name_heuristics` tier 4 (equal names of compatible types, the key
//! patterns `r.<l>_id = l.id` and `l.<r>_id = r.id`) and tier 5 (+30, the two one-column
//! primary keys of compatible types). A condition already written is not offered again; a
//! written qualifier (`ON u.`) keeps the conditions on `u`, rendered with `u`'s side first and
//! without repeating `u.`. `USING (` is the column provider's (the names both sides have).
//! NATURAL and CROSS joins take no condition.
//!
//! **Bounded.** The reverse heuristics (tiers 3 and 4 from `o`'s columns) read the relations
//! of the search path: at most [`SCAN_RELATIONS`] relations and [`SCAN_COLUMNS`] columns, past
//! which the list is incomplete; the loops read the request's snapshot every 1,024 relations.
//! Nothing is offered from a lookup that is not `Found`; an `Unknown` one makes the list
//! incomplete.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use sql_catalog::lookup::Lookup;
use sql_catalog::types::{ColumnInfo, FkEdge, Name, RelRef};
use sql_catalog::{CatalogView, OverlayView, SearchPathEntry};
use sql_dialect::DialectId;
use sql_ident::key::{FoldRule, NameClass};
use sql_ident::quote::{Position, QuoteCtx, quote_at};
use sql_ident::{Ident, ident_eq};
use sql_resolve::{CatalogLookup, NamePart, RelationLookup};
use sql_sema::{Analysis, Cancelled, FileId};
use sql_syntax::{DiagArg, SyntaxKind, SyntaxNode, SyntaxToken};

use super::context::{Clause, Detected, Role, path_of};
use super::providers::plain_alias;
use super::{Candidate, InsertText, ItemKind};
use crate::Msg;

/// The order of a condition's operands (`completion.join_operand_order`, D-056).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OperandOrder {
    /// `existing.col = new.col` (the default).
    #[default]
    ExistingFirst,
    /// `new.col = existing.col`.
    NewFirst,
}

/// One rule-based virtual foreign key (R-M5-11; the profile's `[[completion.vfk_rules]]`,
/// `hacivat_settings::completion_data::VfkRule`, mapped by the app).
///
/// **The pattern syntax** (this task's, checked when used): `column` must match a column's
/// whole name; `(.*)` and `(.+)` are capturing groups, `.*`, `.+` and `.` match without
/// capturing, `\` escapes the next character, every other character is itself (ASCII letters
/// case-insensitively); at most four wildcards; a leading `^` and a trailing `$` are allowed
/// and change nothing. `target` is `table.column` (or `schema.table.column`) where `$1`…`$9`
/// are the groups. A rule that does not follow this is skipped.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VfkRule {
    pub column: Arc<str>,
    pub target: Arc<str>,
}

impl VfkRule {
    pub fn new(column: &str, target: &str) -> Self {
        VfkRule {
            column: Arc::from(column),
            target: Arc::from(target),
        }
    }
}

/// The JOIN settings (`completion.*`, Task 1c).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JoinSettings {
    pub operand_order: OperandOrder,
    /// `completion.name_heuristics` (tier 4; default on).
    pub name_heuristics: bool,
    /// Whether the joined relation gets an alias (`completion.aliases` is not `"off"`); one
    /// already in the statement always gets one.
    pub use_aliases: bool,
    /// The profile's rules, in the order the user wrote them.
    pub vfk_rules: Arc<[VfkRule]>,
}

impl Default for JoinSettings {
    fn default() -> Self {
        JoinSettings {
            operand_order: OperandOrder::ExistingFirst,
            name_heuristics: true,
            use_aliases: true,
            vfk_rules: Arc::from([]),
        }
    }
}

/// The most relations the reverse heuristics read.
pub const SCAN_RELATIONS: usize = 2_000;
/// The most columns the reverse heuristics read.
pub const SCAN_COLUMNS: usize = 40_000;

/// The most JOIN items rendered for one request (the best by tier, then distance).
pub const MAX_JOIN_ITEMS: usize = 200;

const TIER_BONUS: [i32; 5] = [150, 120, 100, 90, 30];

// --- the items ---------------------------------------------------------------------------------

/// An item of the FROM clause: how it is referenced (as written) and its catalog relation.
struct Item {
    /// The reference as written (the alias, else the name's last part), byte-exact.
    written: String,
    /// The same as a name part (qualifier comparison).
    part: NamePart,
    rel: RelRef,
    cols: Arc<[ColumnInfo]>,
    /// ## m5-t34-fr1 (I8): the columns by their comparison key, built once.
    keys: HashMap<String, usize>,
    /// The one-column primary key, if any.
    pk: Option<usize>,
}

impl Item {
    fn col(&self, rule: Option<FoldRule>, name: &str) -> Option<&ColumnInfo> {
        self.keys
            .get(fold_key(rule, name).as_ref())
            .map(|&i| &self.cols[i])
    }

    fn pk(&self) -> Option<&ColumnInfo> {
        self.pk.map(|i| &self.cols[i])
    }
}

/// A column name's comparison key under `rule` (ASCII-caseless where no rule is pinned, as
/// the servers compare column names); borrowed when folding changes nothing.
fn fold_key(rule: Option<FoldRule>, s: &str) -> Cow<'_, str> {
    match rule {
        Some(FoldRule::Exact) => Cow::Borrowed(s),
        _ if s.bytes().any(|b| b.is_ascii_uppercase()) => Cow::Owned(s.to_ascii_lowercase()),
        _ => Cow::Borrowed(s),
    }
}

struct Ctx<'a> {
    a: &'a Analysis,
    file: FileId,
    det: &'a Detected,
    view: &'a OverlayView,
    lookup: CatalogLookup<'a>,
    d: DialectId,
    cfg: &'a JoinSettings,
    qctx: QuoteCtx,
    incomplete: bool,
    rules: Vec<(Pattern, Arc<str>)>,
    /// The column-name rule, computed once.
    col_rule: Option<FoldRule>,
}

/// One inferred join: the item index in `L`, the other relation, the column pairs (`l`'s
/// column, the other's column) in key order, the tier (1-5).
#[derive(Clone)]
struct Pairing {
    l: usize,
    other: RelRef,
    pairs: Vec<(Name, Name)>,
    tier: u8,
}

fn msg(code: &str, args: &[&str]) -> Option<Msg> {
    Some(Msg {
        code: Arc::from(code),
        args: args.iter().map(|a| DiagArg::Sql(Arc::from(*a))).collect(),
    })
}

/// The JOIN clauses at a JOIN operand (module docs); `Ok(true)` when the list is incomplete.
pub(crate) fn join_candidates(
    a: &Analysis,
    file: FileId,
    det: &Detected,
    cfg: &JoinSettings,
    out: &mut Vec<Candidate>,
) -> Result<bool, Cancelled> {
    let ctx = &det.ctx;
    if !ctx.join_operand
        || ctx.role != Role::Relation
        || !ctx.qualifier.is_empty()
        || ctx.quote.is_some()
    {
        return Ok(false);
    }
    let Some(tok) = &det.marker else {
        return Ok(false);
    };
    let Some(view) = &det.view else {
        return Ok(false);
    };
    if det.stmt_ctx.effects_unknown {
        // The overlay lists nothing for certain after an unread effect.
        return Ok(true);
    }
    let Some(table_ref) = tok
        .parent_ancestors()
        .find(|n| n.kind() == SyntaxKind::TABLE_REF)
    else {
        return Ok(false);
    };
    let Some(join) = table_ref
        .parent()
        .filter(|p| p.kind() == SyntaxKind::JOIN_EXPR)
    else {
        return Ok(false);
    };
    if join_takes_no_condition(&join) {
        return Ok(false);
    }
    let operands: Vec<SyntaxNode> = join.children().filter(|n| is_operand(n.kind())).collect();
    let [left, right] = operands.as_slice() else {
        return Ok(false);
    };
    if *right != table_ref {
        return Ok(false);
    }
    let mut c = Ctx::new(a, file, det, view, cfg);
    let items = c.items_of(left);
    if items.is_empty() {
        return Ok(c.incomplete);
    }
    let mut found: Vec<Pairing> = Vec::new();
    for (i, l) in items.iter().enumerate() {
        c.key_pairings(i, l, &mut found);
        c.forward_rules(i, l, &mut found);
        if cfg.name_heuristics {
            c.forward_heuristics(i, l, &mut found);
        }
    }
    if cfg.name_heuristics || !c.rules.is_empty() {
        c.scan(&items, &mut found)?;
    }
    let mut found = best_per_join(found);
    // ## m5-t34-fr1 (I8): a catalog where every table has `id` makes a tier-4 pairing with each
    // of them; only the best `MAX_JOIN_ITEMS` (tier, a key pattern before an equal name,
    // nearest item, relation) are rendered.
    if found.len() > MAX_JOIN_ITEMS {
        let same_name = |p: &Pairing| p.tier == 4 && p.pairs.iter().all(|(a, b)| a == b);
        found.sort_by(|a, b| {
            (
                a.tier,
                same_name(a),
                a.l,
                &a.other.schema,
                &a.other.name,
                &a.pairs,
            )
                .cmp(&(
                    b.tier,
                    same_name(b),
                    b.l,
                    &b.other.schema,
                    &b.other.name,
                    &b.pairs,
                ))
        });
        found.truncate(MAX_JOIN_ITEMS);
        c.incomplete = true;
    }
    for p in &found {
        if let Some(cand) = c.join_item(&items, p) {
            out.push(cand);
        }
    }
    a.is_large(file)?;
    Ok(c.incomplete)
}

/// The ON conditions at a condition's start (module docs); `Ok(true)` when incomplete.
pub(crate) fn on_candidates(
    a: &Analysis,
    file: FileId,
    det: &Detected,
    cfg: &JoinSettings,
    out: &mut Vec<Candidate>,
) -> Result<bool, Cancelled> {
    let ctx = &det.ctx;
    if ctx.clause != Clause::On || ctx.qualifier.len() > 1 || ctx.quote.is_some() {
        return Ok(false);
    }
    let Some(tok) = &det.marker else {
        return Ok(false);
    };
    let Some(view) = &det.view else {
        return Ok(false);
    };
    if det.stmt_ctx.effects_unknown {
        return Ok(true);
    }
    if !at_condition_start(tok, ctx.qualifier.len()) {
        return Ok(false);
    }
    let Some(on) = tok
        .parent_ancestors()
        .find(|n| n.kind() == SyntaxKind::ON_CONSTRAINT)
    else {
        return Ok(false);
    };
    let Some(join) = on.parent().filter(|p| p.kind() == SyntaxKind::JOIN_EXPR) else {
        return Ok(false);
    };
    if join_takes_no_condition(&join) {
        return Ok(false);
    }
    let operands: Vec<SyntaxNode> = join.children().filter(|n| is_operand(n.kind())).collect();
    let [left, right] = operands.as_slice() else {
        return Ok(false);
    };
    if right.kind() != SyntaxKind::TABLE_REF {
        return Ok(false);
    }
    let mut c = Ctx::new(a, file, det, view, cfg);
    let Some(r) = c.item(right) else {
        return Ok(c.incomplete);
    };
    let items = c.items_of(left);
    let mut found: Vec<Pairing> = Vec::new();
    for (i, l) in items.iter().enumerate() {
        c.condition_pairings(i, l, &r, &mut found);
    }
    let found = best_per_join(found);
    let written = written_conditions(&on, tok);
    let qualifier = ctx.qualifier.first();
    for p in &found {
        let l = &items[p.l];
        let all_written = p.pairs.iter().all(|(lc, rc)| {
            let is = |w: &WrittenSide, item: &Item, col: &Name| {
                ident_eq(
                    c.d,
                    &w.1,
                    &Ident {
                        text: col.clone(),
                        quoted: true,
                    },
                ) && w.0.as_ref().is_none_or(|q| ident_eq(c.d, q, &item.part))
            };
            written
                .iter()
                .any(|(x, y)| (is(x, l, lc) && is(y, &r, rc)) || (is(x, &r, rc) && is(y, l, lc)))
        });
        if all_written {
            continue;
        }
        // The side written as the qualifier goes first, without its `u.`.
        let (first_is_l, drop_first) = match qualifier {
            Some(q) if ident_eq(c.d, q, &l.part) => (true, true),
            Some(q) if ident_eq(c.d, q, &r.part) => (false, true),
            Some(_) => continue,
            None => (cfg.operand_order == OperandOrder::ExistingFirst, false),
        };
        let mut conds = Vec::with_capacity(p.pairs.len());
        for (k, (lc, rc)) in p.pairs.iter().enumerate() {
            let (first, second) = if first_is_l {
                ((&l.written, lc), (&r.written, rc))
            } else {
                ((&r.written, rc), (&l.written, lc))
            };
            // The qualifier typed before the caret is not repeated (built from the parts: a
            // quoted alias may hold a dot).
            let x = if drop_first && k == 0 {
                c.col(first.1)
            } else {
                format!("{}.{}", first.0, c.col(first.1))
            };
            conds.push(format!("{x} = {}.{}", second.0, c.col(second.1)));
        }
        let text = conds.join(" AND ");
        let bonus = 100 + TIER_BONUS[usize::from(p.tier - 1)] - 10 * p.l as i32;
        out.push(Candidate {
            label: Arc::from(text.as_str()),
            kind: ItemKind::Join,
            detail: msg("compl.detail.join-condition", &[&l.rel.name, &r.rel.name]),
            bonus,
            insert: InsertText {
                text: Arc::from(text),
                caret: None,
            },
            defer: None,
        });
    }
    a.is_large(file)?;
    Ok(c.incomplete)
}

/// What makes two pairings the same join: the item, the other relation, the column pairs.
type JoinKey = (usize, Name, Name, Vec<(Name, Name)>);

/// Keeps, per (item, relation, pairs), the best tier; the order is deterministic.
fn best_per_join(found: Vec<Pairing>) -> Vec<Pairing> {
    let mut best: BTreeMap<JoinKey, Pairing> = BTreeMap::new();
    for p in found {
        let k = (
            p.l,
            p.other.schema.clone(),
            p.other.name.clone(),
            p.pairs.clone(),
        );
        match best.get(&k) {
            Some(b) if b.tier <= p.tier => {}
            _ => {
                best.insert(k, p);
            }
        }
    }
    best.into_values().collect()
}

fn is_operand(k: SyntaxKind) -> bool {
    !matches!(
        k,
        SyntaxKind::JOIN_TYPE | SyntaxKind::ON_CONSTRAINT | SyntaxKind::USING_CONSTRAINT
    )
}

/// `NATURAL` and `CROSS` joins (and `LATERAL` operands) take no condition.
fn join_takes_no_condition(join: &SyntaxNode) -> bool {
    join.children()
        .filter(|n| n.kind() == SyntaxKind::JOIN_TYPE)
        .flat_map(|n| {
            n.descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .collect::<Vec<_>>()
        })
        .any(|t| {
            let s = t.text();
            s.eq_ignore_ascii_case("NATURAL")
                || s.eq_ignore_ascii_case("CROSS")
                || s.eq_ignore_ascii_case("LATERAL")
        })
}

/// The `TABLE_REF`s of a FROM item (through joins and parentheses; never a subquery's).
fn table_refs(n: &SyntaxNode, out: &mut Vec<SyntaxNode>) {
    match n.kind() {
        SyntaxKind::TABLE_REF => out.push(n.clone()),
        SyntaxKind::JOIN_EXPR | SyntaxKind::PAREN_FROM_ITEM | SyntaxKind::FROM_CLAUSE => {
            for c in n.children() {
                table_refs(&c, out);
            }
        }
        _ => {}
    }
}

/// Whether the marker starts a condition (past a qualifier of `qualifier_parts` parts): right
/// after the ON clause's `ON`, a boolean `AND`, or the `(` of a parenthesised boolean of the
/// condition (## m5-t34-fr1 I3: never a call's arguments, an `IN` list, a row or a subquery).
fn at_condition_start(tok: &SyntaxToken, qualifier_parts: usize) -> bool {
    let mut skip = qualifier_parts * 2;
    let mut t = tok.prev_token();
    while let Some(x) = t {
        if !x.kind().is_trivia() {
            if skip > 0 {
                skip -= 1;
            } else {
                let s = x.text();
                let Some(parent) = x.parent() else {
                    return false;
                };
                return if s.eq_ignore_ascii_case("ON") {
                    parent.kind() == SyntaxKind::ON_CONSTRAINT
                } else if s.eq_ignore_ascii_case("AND") {
                    parent.kind() == SyntaxKind::BIN_OP
                        && parent.parent().is_some_and(|b| boolean_in_on(&b))
                } else if s == "(" {
                    parent.kind() == SyntaxKind::PAREN_EXPR && boolean_in_on(&parent)
                } else {
                    false
                };
            }
        }
        t = x.prev_token();
    }
    false
}

/// Whether `n` sits in the ON condition through parentheses and `AND`/`OR` only.
fn boolean_in_on(n: &SyntaxNode) -> bool {
    let mut cur = Some(n.clone());
    while let Some(x) = cur {
        match x.kind() {
            SyntaxKind::ON_CONSTRAINT => return true,
            SyntaxKind::PAREN_EXPR => {}
            SyntaxKind::BIN_EXPR => {
                let boolean = x
                    .children()
                    .find(|c| c.kind() == SyntaxKind::BIN_OP)
                    .is_some_and(|op| {
                        let t = op.text().to_string();
                        t.eq_ignore_ascii_case("AND") || t.eq_ignore_ascii_case("OR")
                    });
                if !boolean {
                    return false;
                }
            }
            _ => return false,
        }
        cur = x.parent();
    }
    false
}

/// One side of a written comparison: its qualifier (none for a bare column) and column, as
/// written (compared with `ident_eq`, the dialect's quoting and case rules).
type WrittenSide = (Option<NamePart>, NamePart);

/// The `a.x = b.y` (or bare `x = y`) comparisons already written in the ON condition
/// (outside the marker).
fn written_conditions(on: &SyntaxNode, marker: &SyntaxToken) -> Vec<(WrittenSide, WrittenSide)> {
    let mut out = Vec::new();
    for n in on.descendants() {
        if n.kind() != SyntaxKind::BIN_EXPR || n.text_range().contains_range(marker.text_range()) {
            continue;
        }
        let is_eq = n
            .children()
            .find(|c| c.kind() == SyntaxKind::BIN_OP)
            .is_some_and(|op| op.text() == "=");
        if !is_eq {
            continue;
        }
        let sides: Vec<WrittenSide> = n
            .children()
            .filter(|c| c.kind() == SyntaxKind::COLUMN_REF)
            .filter_map(|c| {
                let q = c
                    .children()
                    .find(|x| x.kind() == SyntaxKind::QUALIFIED_NAME)?;
                let mut p = path_of(&q);
                let col = p.pop()?;
                Some((p.pop(), col))
            })
            .collect();
        if let [x, y] = sides.as_slice() {
            out.push((x.clone(), y.clone()));
        }
    }
    out
}

/// The one-column primary key of a relation.
fn single_pk(cols: &[ColumnInfo]) -> Option<&ColumnInfo> {
    let mut pk = cols.iter().filter(|c| c.in_pk);
    match (pk.next(), pk.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    }
}

/// `<x>_id`, `<x>Id`, `id_<x>` → `x`.
fn id_stem(col: &str) -> Option<&str> {
    let n = col.len();
    if n > 3 && col.is_char_boundary(n - 3) && col[n - 3..].eq_ignore_ascii_case("_id") {
        return Some(&col[..n - 3]);
    }
    if n > 2 && col.ends_with("Id") && col[..n - 2].chars().last().is_some_and(char::is_lowercase) {
        return Some(&col[..n - 2]);
    }
    if n > 3 && col.is_char_boundary(3) && col[..3].eq_ignore_ascii_case("id_") {
        return Some(&col[3..]);
    }
    None
}

/// The relation names `x` may refer to (English plurals only, SQL-COMPL-02 i18n notes).
fn plurals(x: &str) -> Vec<String> {
    let mut v = vec![x.to_owned(), format!("{x}s"), format!("{x}es")];
    if let Some(stem) = x.strip_suffix('y').or_else(|| x.strip_suffix('Y')) {
        v.push(format!("{stem}ies"));
    }
    v
}

/// Whether `rel_name` is one of `x`'s names.
fn names_stem(rel_name: &str, x: &str) -> bool {
    // Allocation-free (the reverse scan calls it per column, ## m5-t34-fr1 I8).
    let r = rel_name.as_bytes();
    let s = x.as_bytes();
    let with = |suffix: &[u8]| {
        r.len() == s.len() + suffix.len()
            && r[..s.len()].eq_ignore_ascii_case(s)
            && r[s.len()..].eq_ignore_ascii_case(suffix)
    };
    if with(b"") || with(b"s") || with(b"es") {
        return true;
    }
    match s.split_last() {
        Some((last, stem)) if last.eq_ignore_ascii_case(&b'y') => {
            r.len() == stem.len() + 3
                && r[..stem.len()].eq_ignore_ascii_case(stem)
                && r[stem.len()..].eq_ignore_ascii_case(b"ies")
        }
        _ => false,
    }
}

/// Whether the primary key column `pk` is `id` or `<x>_id`.
fn pk_fits(pk: &str, x: &str) -> bool {
    pk.eq_ignore_ascii_case("id")
        || (pk.len() == x.len() + 3
            && pk.is_char_boundary(x.len())
            && pk[..x.len()].eq_ignore_ascii_case(x)
            && pk[x.len()..].eq_ignore_ascii_case("_id"))
}

/// Whether two declared types compare without a cast (equal names, or both integers).
fn compatible(a: &str, b: &str) -> bool {
    let norm = |t: &str| {
        let t = t.trim().to_ascii_lowercase();
        let base = t.split('(').next().unwrap_or("").trim().to_owned();
        match base.as_str() {
            "int" | "integer" | "int4" | "int8" | "int2" | "bigint" | "smallint" | "serial"
            | "bigserial" | "smallserial" | "tinyint" | "mediumint" => "integer".to_owned(),
            _ => base,
        }
    };
    norm(a) == norm(b)
}

impl<'a> Ctx<'a> {
    fn new(
        a: &'a Analysis,
        file: FileId,
        det: &'a Detected,
        view: &'a OverlayView,
        cfg: &'a JoinSettings,
    ) -> Self {
        let rules = cfg
            .vfk_rules
            .iter()
            .filter_map(|r| Some((Pattern::compile(&r.column)?, r.target.clone())))
            .collect();
        Ctx {
            a,
            file,
            det,
            view,
            lookup: CatalogLookup::overlay(view, &det.stmt_ctx),
            d: det.dialect.id,
            cfg,
            qctx: QuoteCtx::default(),
            incomplete: false,
            rules,
            col_rule: FoldRule::for_names(det.dialect.id, &det.ident_ctx(), NameClass::Column),
        }
    }

    fn col(&self, name: &str) -> String {
        quote_at(self.d, name, Position::Column, &self.qctx).unwrap_or_else(|_| name.to_owned())
    }

    fn columns(&mut self, rel: &RelRef) -> Option<Arc<[ColumnInfo]>> {
        match self.view.columns(rel) {
            Lookup::Found(c) => Some(c),
            Lookup::Unknown(_) => {
                self.incomplete = true;
                None
            }
            Lookup::Missing(_) => None,
        }
    }

    /// A `TABLE_REF` as an item: its reference as written and its catalog relation.
    fn item(&mut self, t: &SyntaxNode) -> Option<Item> {
        let qn = t
            .children()
            .find(|c| c.kind() == SyntaxKind::QUALIFIED_NAME)?;
        let path = path_of(&qn);
        if path.iter().any(|p| p.text.contains(super::context::MARKER)) {
            return None;
        }
        // ## m5-t34-fr1 (I2): a one-part name that a visible CTE takes is the CTE (CTEs resolve
        // first), never a catalog relation of the same name.
        if let ([name], Some(v)) = (path.as_slice(), &self.det.visible)
            && v.ctes.iter().any(|c| ident_eq(self.d, &c.name, name))
        {
            return None;
        }
        let alias_tok = t
            .children()
            .find(|c| c.kind() == SyntaxKind::ALIAS)
            .and_then(|al| al.children().find(|c| c.kind() == SyntaxKind::NAME))
            .and_then(|n| n.first_token());
        let (written, part) = match alias_tok {
            Some(tok) => (tok.text().to_owned(), super::context::token_part(&tok)),
            None => {
                let last = qn
                    .children()
                    .filter(|c| c.kind() == SyntaxKind::NAME_REF)
                    .last()?
                    .first_token()?;
                (last.text().to_owned(), super::context::token_part(&last))
            }
        };
        let rel = match self.lookup.relation(&path) {
            Lookup::Found(hit) => hit.info.name,
            Lookup::Unknown(_) => {
                self.incomplete = true;
                return None;
            }
            Lookup::Missing(_) => return None,
        };
        let cols = self.columns(&rel)?;
        let keys = cols
            .iter()
            .enumerate()
            .map(|(i, c)| (fold_key(self.col_rule, &c.name).into_owned(), i))
            .collect();
        let mut pks = cols.iter().enumerate().filter(|(_, c)| c.in_pk);
        let pk = match (pks.next(), pks.next()) {
            (Some((i, _)), None) => Some(i),
            _ => None,
        };
        Some(Item {
            written,
            part,
            rel,
            cols,
            keys,
            pk,
        })
    }

    /// The catalog items of a JOIN's left operand, nearest first (## m5-t34-fr1, I1: the
    /// operand bounds what the join sees: an item before a comma or outside the parentheses is
    /// not in it).
    fn items_of(&mut self, left: &SyntaxNode) -> Vec<Item> {
        let mut refs = Vec::new();
        table_refs(left, &mut refs);
        refs.iter().rev().filter_map(|t| self.item(t)).collect()
    }

    /// Tiers 1 and 2: `l`'s real and stored virtual foreign keys, both directions.
    fn key_pairings(&mut self, i: usize, l: &Item, out: &mut Vec<Pairing>) {
        match self.view.foreign_keys(&l.rel) {
            Lookup::Found(edges) => push_edges(i, &l.rel, &edges, 1, out),
            Lookup::Unknown(_) => self.incomplete = true,
            Lookup::Missing(_) => {}
        }
        let v = self.view.virtual_fks(&l.rel);
        push_edges(i, &l.rel, &v, 2, out);
    }

    /// A relation named by a rule's target or a heuristic, unqualified (or schema-qualified).
    fn relation_named(&mut self, path: &[&str]) -> Option<(RelRef, Arc<[ColumnInfo]>)> {
        let parts: Vec<Ident> = path
            .iter()
            .map(|p| Ident {
                text: Arc::from(*p),
                quoted: false,
            })
            .collect();
        let rel = match self.lookup.relation(&parts) {
            Lookup::Found(hit) => hit.info.name,
            Lookup::Unknown(_) => {
                self.incomplete = true;
                return None;
            }
            Lookup::Missing(_) => return None,
        };
        let cols = self.columns(&rel)?;
        Some((rel, cols))
    }

    /// The column of `cols` named `name` (the dialect's column rule; exact otherwise).
    fn find_col<'c>(&self, cols: &'c [ColumnInfo], name: &str) -> Option<&'c ColumnInfo> {
        let want = fold_key(self.col_rule, name);
        cols.iter()
            .find(|c| fold_key(self.col_rule, &c.name) == want)
    }

    fn ident(&self) -> sql_ident::key::IdentCtx {
        self.det.ident_ctx()
    }

    /// A rule's target for a matching column: `(relation path, column)`.
    fn rule_target(&self, col: &str) -> Vec<(Vec<String>, String)> {
        let mut v = Vec::new();
        for (pat, target) in &self.rules {
            let Some(groups) = pat.matches(col) else {
                continue;
            };
            let t = substitute(target, &groups);
            let mut parts: Vec<String> = t.split('.').map(str::to_owned).collect();
            if parts.len() < 2 || parts.iter().any(String::is_empty) {
                continue;
            }
            let column = parts.pop().unwrap_or_default();
            v.push((parts, column));
        }
        v
    }

    /// Tier 3 from `l`'s columns.
    fn forward_rules(&mut self, i: usize, l: &Item, out: &mut Vec<Pairing>) {
        if self.rules.is_empty() {
            return;
        }
        for c in l.cols.iter() {
            for (path, column) in self.rule_target(&c.name) {
                let path: Vec<&str> = path.iter().map(String::as_str).collect();
                let Some((rel, cols)) = self.relation_named(&path) else {
                    continue;
                };
                if let Some(oc) = self.find_col(&cols, &column) {
                    out.push(Pairing {
                        l: i,
                        other: rel,
                        pairs: vec![(c.name.clone(), oc.name.clone())],
                        tier: 3,
                    });
                }
            }
        }
    }

    /// Tier 4 from `l`'s `<x>_id` columns.
    fn forward_heuristics(&mut self, i: usize, l: &Item, out: &mut Vec<Pairing>) {
        for c in l.cols.iter() {
            let Some(x) = id_stem(&c.name) else { continue };
            for name in plurals(x) {
                let Some((rel, cols)) = self.relation_named(&[&name]) else {
                    continue;
                };
                if rel == l.rel {
                    continue;
                }
                if let Some(pk) = single_pk(&cols).filter(|pk| pk_fits(&pk.name, x)) {
                    out.push(Pairing {
                        l: i,
                        other: rel,
                        pairs: vec![(c.name.clone(), pk.name.clone())],
                        tier: 4,
                    });
                }
            }
        }
    }

    /// Tiers 3 and 4 from the other relations' columns: the relations of the search path,
    /// bounded (module docs).
    fn scan(&mut self, items: &[Item], out: &mut Vec<Pairing>) -> Result<(), Cancelled> {
        let path: Arc<[SearchPathEntry]> = match &self.det.stmt_ctx.session.search_path {
            Lookup::Found(p) => p.clone(),
            _ => match self.view.search_path() {
                Lookup::Found(p) => p,
                _ => {
                    self.incomplete = true;
                    return Ok(());
                }
            },
        };
        let mut relations = 0usize;
        let mut columns = 0usize;
        for e in path.iter() {
            let list = match self.view.relations(&e.schema) {
                Lookup::Found(l) => l,
                Lookup::Unknown(_) => {
                    self.incomplete = true;
                    continue;
                }
                Lookup::Missing(_) => continue,
            };
            for r in list.iter() {
                relations += 1;
                if relations.is_multiple_of(1024) {
                    self.a.is_large(self.file)?;
                }
                if relations > SCAN_RELATIONS || columns > SCAN_COLUMNS {
                    self.incomplete = true;
                    return Ok(());
                }
                let Some(cols) = self.columns(&r.name) else {
                    continue;
                };
                columns += cols.len();
                let o_pk = single_pk(&cols);
                for (i, l) in items.iter().enumerate() {
                    if r.name == l.rel {
                        continue;
                    }
                    self.reverse(i, l, &r.name, &cols, o_pk, out);
                }
            }
        }
        Ok(())
    }

    /// The pairings of `l` with `o` read from `o`'s columns (tiers 3 and 4).
    fn reverse(
        &mut self,
        i: usize,
        l: &Item,
        o: &RelRef,
        ocols: &[ColumnInfo],
        o_pk: Option<&ColumnInfo>,
        out: &mut Vec<Pairing>,
    ) {
        let l_pk = l.pk();
        for oc in ocols {
            // Tier 3: a rule on `o`'s column naming `l`.
            if !self.rules.is_empty() {
                for (path, column) in self.rule_target(&oc.name) {
                    let Some(table) = path.last() else { continue };
                    if !table.eq_ignore_ascii_case(&l.rel.name) {
                        continue;
                    }
                    if let Some(lc) = l.col(self.col_rule, &column) {
                        out.push(Pairing {
                            l: i,
                            other: o.clone(),
                            pairs: vec![(lc.name.clone(), oc.name.clone())],
                            tier: 3,
                        });
                    }
                }
            }
            if !self.cfg.name_heuristics {
                continue;
            }
            // Tier 4: `o.<x>_id` where `l` is named `x`, `xs`, … with its key `id`/`<x>_id`.
            if let Some(x) = id_stem(&oc.name)
                && names_stem(&l.rel.name, x)
                && let Some(pk) = l_pk.filter(|pk| pk_fits(&pk.name, x))
            {
                out.push(Pairing {
                    l: i,
                    other: o.clone(),
                    pairs: vec![(pk.name.clone(), oc.name.clone())],
                    tier: 4,
                });
            }
            // Tier 4: equal names where one side's one-column key is that column.
            if let Some(lc) = l.col(self.col_rule, &oc.name) {
                let l_key = l_pk.is_some_and(|pk| pk.name == lc.name);
                let o_key = o_pk.is_some_and(|pk| pk.name == oc.name);
                if l_key || o_key {
                    out.push(Pairing {
                        l: i,
                        other: o.clone(),
                        pairs: vec![(lc.name.clone(), oc.name.clone())],
                        tier: 4,
                    });
                }
            }
        }
    }

    /// The pairings of the just-joined `r` with `l` (after `ON`).
    fn condition_pairings(&mut self, i: usize, l: &Item, r: &Item, out: &mut Vec<Pairing>) {
        // Tiers 1 and 2: the edges of `l` whose other end is `r`.
        let mut edges = Vec::new();
        self.key_pairings(i, l, &mut edges);
        out.extend(edges.into_iter().filter(|p| p.other == r.rel));
        // Tier 3: rules either way.
        for lc in l.cols.iter() {
            for (path, column) in self.rule_target(&lc.name) {
                if path
                    .last()
                    .is_some_and(|t| t.eq_ignore_ascii_case(&r.rel.name))
                    && let Some(rc) = r.col(self.col_rule, &column)
                {
                    out.push(pairing(i, r, &lc.name, &rc.name, 3));
                }
            }
        }
        for rc in r.cols.iter() {
            for (path, column) in self.rule_target(&rc.name) {
                if path
                    .last()
                    .is_some_and(|t| t.eq_ignore_ascii_case(&l.rel.name))
                    && let Some(lc) = l.col(self.col_rule, &column)
                {
                    out.push(pairing(i, r, &lc.name, &rc.name, 3));
                }
            }
        }
        if !self.cfg.name_heuristics {
            return;
        }
        // Tier 4: equal names of compatible types; the key patterns.
        for lc in l.cols.iter() {
            if let Some(rc) = r.col(self.col_rule, &lc.name)
                && compatible(&lc.type_name, &rc.type_name)
            {
                out.push(pairing(i, r, &lc.name, &rc.name, 4));
            }
        }
        let lpk = l.pk();
        let rpk = r.pk();
        for rc in r.cols.iter() {
            if let Some(x) = id_stem(&rc.name)
                && names_stem(&l.rel.name, x)
                && let Some(pk) = lpk.filter(|pk| pk_fits(&pk.name, x))
            {
                out.push(pairing(i, r, &pk.name, &rc.name, 4));
            }
        }
        for lc in l.cols.iter() {
            if let Some(x) = id_stem(&lc.name)
                && names_stem(&r.rel.name, x)
                && let Some(pk) = rpk.filter(|pk| pk_fits(&pk.name, x))
            {
                out.push(pairing(i, r, &lc.name, &pk.name, 4));
            }
        }
        // Tier 5: the two one-column keys of compatible types.
        if let (Some(a), Some(b)) = (lpk, rpk)
            && compatible(&a.type_name, &b.type_name)
        {
            out.push(pairing(i, r, &a.name, &b.name, 5));
        }
    }

    /// The JOIN item of a pairing (module docs).
    fn join_item(&mut self, items: &[Item], p: &Pairing) -> Option<Candidate> {
        let l = &items[p.l];
        let det = self.det;
        let in_statement = det.mentioned.iter().any(|m| {
            ident_eq(
                self.d,
                m,
                &Ident {
                    text: p.other.name.clone(),
                    quoted: true,
                },
            )
        });
        let rel_text = self.relation_text(&p.other);
        let alias = if self.cfg.use_aliases || in_statement {
            self.alias_for(&p.other.name, in_statement)
        } else {
            None
        };
        let other_ref = alias.clone().unwrap_or_else(|| rel_text.clone());
        let conds: Vec<String> = p
            .pairs
            .iter()
            .map(|(lc, oc)| {
                let ls = format!("{}.{}", l.written, self.col(lc));
                let os = format!("{other_ref}.{}", self.col(oc));
                match self.cfg.operand_order {
                    OperandOrder::ExistingFirst => format!("{ls} = {os}"),
                    OperandOrder::NewFirst => format!("{os} = {ls}"),
                }
            })
            .collect();
        let head = match &alias {
            Some(a) => format!("{rel_text} {a}"),
            None => rel_text,
        };
        let text = format!("{head} ON {}", conds.join(" AND "));
        let mut bonus = 100 + self.schema_bonus(&p.other.schema);
        if !in_statement {
            bonus += 10;
        }
        bonus += TIER_BONUS[usize::from(p.tier - 1)] - 10 * p.l as i32;
        Some(Candidate {
            label: Arc::from(text.as_str()),
            kind: ItemKind::Join,
            detail: msg("compl.detail.join", &[&p.other.schema]),
            bonus,
            insert: InsertText {
                text: Arc::from(text),
                caret: None,
            },
            defer: None,
        })
    }

    /// The relation as inserted: qualified by its schema unless its bare name resolves to it.
    fn relation_text(&self, rel: &RelRef) -> String {
        let name = quote_at(self.d, &rel.name, Position::Relation, &self.qctx)
            .unwrap_or_else(|_| rel.name.to_string());
        let written = Ident {
            text: rel.name.clone(),
            quoted: name.starts_with(['"', '`', '[']),
        };
        let resolves =
            matches!(self.lookup.relation(&[written]), Lookup::Found(hit) if hit.info.name == *rel);
        if resolves {
            name
        } else {
            let schema = quote_at(self.d, &rel.schema, Position::Relation, &self.qctx)
                .unwrap_or_else(|_| rel.schema.to_string());
            format!("{schema}.{name}")
        }
    }

    /// The alias of the joined relation (SQL-COMPL-03 through the providers' `plain_alias`);
    /// `required`: the relation is in the statement already, so it gets one even where the
    /// generated alias would equal its name.
    fn alias_for(&self, name: &Name, required: bool) -> Option<String> {
        let own = Ident {
            text: name.clone(),
            quoted: true,
        };
        let mut taken: Vec<NamePart> = self.det.aliases_in_use.clone();
        taken.extend(self.det.mentioned.iter().cloned());
        if let Some(v) = &self.det.visible {
            taken.extend(v.ctes.iter().map(|c| c.name.clone()));
        }
        let others: Vec<NamePart> = taken
            .iter()
            .filter(|t| !ident_eq(self.d, t, &own))
            .cloned()
            .collect();
        if let Some(a) = plain_alias(name, self.d, &others) {
            return Some(a);
        }
        if !required {
            return None;
        }
        (2..=499).map(|n| format!("t{n}")).find(|s| {
            !taken.iter().any(|t| {
                ident_eq(
                    self.d,
                    t,
                    &Ident {
                        text: Arc::from(s.as_str()),
                        quoted: false,
                    },
                )
            })
        })
    }

    /// SQL-COMPL-05 step 3's schema terms (as the relation provider scores relations).
    fn schema_bonus(&self, schema: &Name) -> i32 {
        let mut b = 0;
        let path = match &self.det.stmt_ctx.session.search_path {
            Lookup::Found(p) => Some(p.clone()),
            _ => self.view.search_path().found(),
        };
        if let (Some(path), Some(rule)) = (
            path,
            FoldRule::for_names(self.d, &self.ident(), NameClass::Schema),
        ) {
            let key = rule.key(schema);
            if let Some(i) = path.iter().position(|e| e.schema == key) {
                b += if i == 0 { 15 } else { (10 - i as i32).max(0) };
            }
        }
        if schema.eq_ignore_ascii_case("public") {
            b += 2;
        }
        if [
            "pg_catalog",
            "information_schema",
            "pg_toast",
            "sys",
            "mysql",
            "performance_schema",
        ]
        .iter()
        .any(|s| s.eq_ignore_ascii_case(schema))
        {
            b -= 40;
        }
        b
    }
}

fn pairing(i: usize, r: &Item, lc: &Name, rc: &Name, tier: u8) -> Pairing {
    Pairing {
        l: i,
        other: r.rel.clone(),
        pairs: vec![(lc.clone(), rc.clone())],
        tier,
    }
}

/// The pairings of `edges` touching `rel` (both directions; a self key gives both).
fn push_edges(i: usize, rel: &RelRef, edges: &[FkEdge], tier: u8, out: &mut Vec<Pairing>) {
    for e in edges {
        if e.from == *rel {
            out.push(Pairing {
                l: i,
                other: e.to.clone(),
                pairs: e
                    .from_cols
                    .iter()
                    .cloned()
                    .zip(e.to_cols.iter().cloned())
                    .collect(),
                tier,
            });
        }
        if e.to == *rel {
            out.push(Pairing {
                l: i,
                other: e.from.clone(),
                pairs: e
                    .to_cols
                    .iter()
                    .cloned()
                    .zip(e.from_cols.iter().cloned())
                    .collect(),
                tier,
            });
        }
    }
}

// --- the rule patterns -------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Lit(char),
    /// One character.
    One,
    /// `min` or more characters; `capture`: a group.
    Many {
        min: usize,
        capture: bool,
    },
}

/// A compiled [`VfkRule`] column pattern (its doc has the syntax).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pattern {
    pieces: Vec<Piece>,
}

const MAX_WILDCARDS: usize = 4;
const MAX_NAME: usize = 256;

impl Pattern {
    fn compile(p: &str) -> Option<Pattern> {
        let p = p.strip_prefix('^').unwrap_or(p);
        let p = p.strip_suffix('$').unwrap_or(p);
        let mut pieces = Vec::new();
        let mut chars = p.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' => pieces.push(Piece::Lit(chars.next()?)),
                '(' => {
                    let body: String = [chars.next()?, chars.next()?, chars.next()?]
                        .iter()
                        .collect();
                    let min = match body.as_str() {
                        ".*)" => 0,
                        ".+)" => 1,
                        _ => return None,
                    };
                    pieces.push(Piece::Many { min, capture: true });
                }
                '.' => match chars.peek() {
                    Some('*') => {
                        chars.next();
                        pieces.push(Piece::Many {
                            min: 0,
                            capture: false,
                        });
                    }
                    Some('+') => {
                        chars.next();
                        pieces.push(Piece::Many {
                            min: 1,
                            capture: false,
                        });
                    }
                    _ => pieces.push(Piece::One),
                },
                ')' | '*' | '+' | '?' | '[' | ']' | '{' | '}' | '|' | '^' | '$' => return None,
                c => pieces.push(Piece::Lit(c)),
            }
        }
        let wild = pieces
            .iter()
            .filter(|p| matches!(p, Piece::Many { .. }))
            .count();
        (wild <= MAX_WILDCARDS && !pieces.is_empty()).then_some(Pattern { pieces })
    }

    /// The groups when `s` matches as a whole.
    fn matches(&self, s: &str) -> Option<Vec<String>> {
        let chars: Vec<char> = s.chars().collect();
        if chars.len() > MAX_NAME {
            return None;
        }
        let mut groups = Vec::new();
        self.go(0, &chars, 0, &mut groups).then_some(groups)
    }

    fn go(&self, pi: usize, s: &[char], si: usize, groups: &mut Vec<String>) -> bool {
        let Some(p) = self.pieces.get(pi) else {
            return si == s.len();
        };
        match p {
            Piece::Lit(c) => {
                si < s.len()
                    && (s[si] == *c || (c.is_ascii() && s[si].eq_ignore_ascii_case(c)))
                    && self.go(pi + 1, s, si + 1, groups)
            }
            Piece::One => si < s.len() && self.go(pi + 1, s, si + 1, groups),
            Piece::Many { min, capture } => {
                // Shortest first, so `(.*)_id` takes the longest stem only when it must.
                for end in (si + min)..=s.len() {
                    let mark = groups.len();
                    if *capture {
                        groups.push(s[si..end].iter().collect());
                    }
                    if self.go(pi + 1, s, end, groups) {
                        return true;
                    }
                    groups.truncate(mark);
                }
                false
            }
        }
    }
}

/// `target` with `$1`…`$9` replaced by the groups (a missing group by nothing).
fn substitute(target: &str, groups: &[String]) -> String {
    let mut out = String::with_capacity(target.len());
    let mut chars = target.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$'
            && let Some(d) = chars.peek().and_then(|d| d.to_digit(10))
            && d > 0
        {
            chars.next();
            if let Some(g) = groups.get(d as usize - 1) {
                out.push_str(g);
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_patterns_match_whole_names_with_groups() {
        let p = Pattern::compile("(.*)_id").unwrap();
        assert_eq!(p.matches("customer_id"), Some(vec!["customer".to_owned()]));
        assert_eq!(p.matches("CUSTOMER_ID"), Some(vec!["CUSTOMER".to_owned()]));
        assert_eq!(p.matches("customer_idx"), None);
        let p = Pattern::compile("^şehir_kodu$").unwrap();
        assert_eq!(p.matches("şehir_kodu"), Some(vec![]));
        assert_eq!(p.matches("şehir_kod"), None);
        let p = Pattern::compile("(.+)_(.+)_no").unwrap();
        assert_eq!(
            p.matches("a_b_c_no"),
            Some(vec!["a".to_owned(), "b_c".to_owned()])
        );
        assert!(Pattern::compile("a|b").is_none());
        assert!(Pattern::compile("(x)").is_none());
        assert!(Pattern::compile(".*.*.*.*.*").is_none());
        assert_eq!(
            substitute("$1ler.id", &["musteri".to_owned()]),
            "musteriler.id"
        );
        assert_eq!(substitute("$2.x", &["a".to_owned()]), ".x");
    }

    #[test]
    fn id_stems_and_plurals() {
        assert_eq!(id_stem("customer_id"), Some("customer"));
        assert_eq!(id_stem("customerId"), Some("customer"));
        assert_eq!(id_stem("id_customer"), Some("customer"));
        assert_eq!(id_stem("id"), None);
        assert_eq!(id_stem("ID"), None);
        assert!(names_stem("customers", "customer"));
        assert!(names_stem("boxes", "box"));
        assert!(names_stem("categories", "category"));
        assert!(names_stem("Customer", "customer"));
        assert!(!names_stem("orders", "customer"));
        assert!(pk_fits("id", "customer"));
        assert!(pk_fits("customer_id", "customer"));
        assert!(!pk_fits("code", "customer"));
    }
}
