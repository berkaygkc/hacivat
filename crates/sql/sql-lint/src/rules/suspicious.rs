//! Lint rules `suspicious` (Task 32; `alg/13` SQL-LINT-02 rows 17-19).
//!
//! - 17 `read-only-side-effect` (R-M5-84): on a connection whose profile is read-only
//!   (`LintConfig::connection_profile`), a statement the policy would refuse for a person, over
//!   the classifier's report: what Run refuses, said while typing.
//! - 18 `unused-cte`: a CTE no reference can reach; fix: remove it (Unsafe: the user's pick
//!   only, never applied by "fix all" or the fix loop).
//! - 19 `implicit-cross-join`: comma-joined FROM items that no `WHERE` conjunct connects. A
//!   "weak warning" in SQL-LINT-02: reported at `Info` (`Severity` has no weaker level).
//!
//! As every rule: only what is certain. A reference the resolver cannot place (`Unknown`) counts
//! as a use, and a predicate column it cannot place connects everything.

use smallvec::{SmallVec, smallvec};
use sql_catalog::lookup::Lookup;
use sql_dialect::DialectId;
use sql_resolve::{NameKind, Resolution, Resolved, ScopeTree, StmtContext, resolve_name};
use sql_safety::{Actor, CoarseClass, Profile, SafetyReport, decide};
use sql_syntax::ast::{self, AstNode, Expr, FromItem};
use sql_syntax::{DiagArg, Fix, Severity, SyntaxKind, SyntaxNode, SyntaxNodePtr, SyntaxToken};
use sql_text::{TextEdit, TextRange};

use crate::config::LintConfig;
use crate::engine::{AnalysisLevel, FixSafety, LintCtx, Rule, RuleGroup, RuleMeta, Sink};
use crate::fix::REMOVE_CTE;
use crate::rules::correctness_more::ident_of_token;

/// Rules 17-19, in SQL-LINT-02's order.
pub static RULES: &[&dyn Rule] = &[&ReadOnlySideEffect, &UnusedCte, &ImplicitCrossJoin];

const fn meta(
    id: &'static str,
    level: AnalysisLevel,
    default_severity: Severity,
    fix: FixSafety,
) -> RuleMeta {
    RuleMeta {
        id,
        group: RuleGroup::Suspicious,
        level,
        default_severity,
        fix,
        accepts_error_nodes: false,
    }
}

fn first_token(n: &SyntaxNode) -> Option<SyntaxToken> {
    n.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| !t.kind().is_trivia())
}

fn trimmed_range(n: &SyntaxNode) -> TextRange {
    let mut toks = n
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia());
    match toks.next() {
        Some(a) => {
            let end = toks.last().unwrap_or_else(|| a.clone()).text_range().end();
            TextRange::new(a.text_range().start(), end)
        }
        None => n.text_range(),
    }
}

/// The statement node (a child of the parse's root) holding `n`.
fn statement_of(n: &SyntaxNode) -> Option<SyntaxNode> {
    n.ancestors().find(|a| {
        a.parent()
            .is_some_and(|p| p.kind() == SyntaxKind::SOURCE_FILE)
    })
}

/// A name's text for a loose comparison: unquoted, ASCII lower case.
fn loose(d: DialectId, tok: &SyntaxToken) -> Option<String> {
    ident_of_token(d, tok).map(|i| i.text.to_ascii_lowercase())
}

/// ## m5-t32-fr1 (I1): whether two loose keys may name the same object on some server. Equal
/// keys may; so may keys of the same length whose every differing character pair holds a
/// non-ASCII character, since a server may fold those (MySQL's simple lower case with an unknown
/// `lower_case_table_names`, `İl` and `il`; PostgreSQL on a single-byte or unknown encoding).
/// Looser than any server's rule: "may not" is certain, "may" is not.
fn may_equal(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.is_ascii() && b.is_ascii() {
        return false;
    }
    a.chars().count() == b.chars().count()
        && a.chars()
            .zip(b.chars())
            .all(|(x, y)| x == y || !x.is_ascii() || !y.is_ascii())
}

fn is_name_token(t: &SyntaxToken) -> bool {
    matches!(
        t.kind(),
        SyntaxKind::IDENT | SyntaxKind::WORD | SyntaxKind::QUOTED_IDENT
    )
}

fn is_comment(k: SyntaxKind) -> bool {
    matches!(
        k,
        SyntaxKind::LINE_COMMENT
            | SyntaxKind::BLOCK_COMMENT
            | SyntaxKind::HINT_COMMENT
            | SyntaxKind::EXECUTABLE_COMMENT
    )
}

// ---------------------------------------------------------------------------------------------
// 17. suspicious.read-only-side-effect (R-M5-84)

struct ReadOnlySideEffect;

static READ_ONLY_SIDE_EFFECT: RuleMeta = meta(
    "suspicious.read-only-side-effect",
    AnalysisLevel::Syntax,
    Severity::Error,
    FixSafety::None,
);

/// The argument naming a coarse class (the message selects on it).
fn class_arg(c: CoarseClass) -> &'static str {
    match c {
        CoarseClass::Read => "read",
        CoarseClass::Session => "session",
        CoarseClass::Write => "write",
        CoarseClass::Ddl => "ddl",
        CoarseClass::Admin => "admin",
        CoarseClass::Unknown => "unknown",
    }
}

impl Rule for ReadOnlySideEffect {
    fn meta(&self) -> &'static RuleMeta {
        &READ_ONLY_SIDE_EFFECT
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[]
    }
    fn check(&self, _node: &SyntaxNode, _cx: &LintCtx<'_>, _cfg: &LintConfig, _sink: &mut Sink) {}
    fn uses_safety(&self) -> bool {
        true
    }
    /// The statement on a read-only connection, when the policy would not allow it for a
    /// person (what Run refuses: SQL-SAFE-04 over the classifier's report, the harmless-`SET`
    /// relaxation included). An unknown profile is silent.
    fn check_safety(
        &self,
        stmt: &SyntaxNode,
        report: &SafetyReport,
        _cx: &LintCtx<'_>,
        cfg: &LintConfig,
        sink: &mut Sink,
    ) {
        let Some(profile) = cfg
            .connection_profile
            .filter(|p| matches!(p, Profile::ReadOnly | Profile::ReadOnlyPlusExplain))
        else {
            return;
        };
        let decision = decide(report, profile, Actor::Human);
        if decision.allows() {
            return;
        }
        sink.report(
            trimmed_range(stmt),
            smallvec![DiagArg::Sql(class_arg(decision.class).into())],
            SmallVec::new(),
        );
    }
}

// ---------------------------------------------------------------------------------------------
// 18. suspicious.unused-cte (fix: remove, Unsafe)

struct UnusedCte;

static UNUSED_CTE: RuleMeta = meta(
    "suspicious.unused-cte",
    AnalysisLevel::Semantic,
    Severity::Warning,
    FixSafety::Unsafe,
);

/// The `QUALIFIED_NAME` of a one-part table reference whose name token is `tok`.
fn one_part_table_ref(tok: &SyntaxToken) -> Option<SyntaxNode> {
    let name_ref = tok.parent().filter(|p| p.kind() == SyntaxKind::NAME_REF)?;
    let q = name_ref
        .parent()
        .filter(|p| p.kind() == SyntaxKind::QUALIFIED_NAME)?;
    let one = q
        .children()
        .filter(|c| c.kind() == SyntaxKind::NAME_REF)
        .count()
        == 1;
    let table = q
        .parent()
        .is_some_and(|p| p.kind() == SyntaxKind::TABLE_REF);
    (one && table).then_some(q)
}

/// Whether the body is a query: a data-modifying CTE (PostgreSQL `WITH d AS (DELETE …)`) runs
/// whether or not it is referenced, so it is never "unused".
fn is_query_body(cte: &ast::CommonTableExpr) -> bool {
    cte.body().is_some_and(|b| {
        matches!(
            b.syntax().kind(),
            SyntaxKind::SELECT_STMT | SyntaxKind::VALUES_STMT | SyntaxKind::TABLE_STMT
        )
    })
}

/// Whether `cte` is certainly unreferenced in its statement: no name token outside the CTE
/// itself loosely spells its name, except one-part table references the resolver places, with
/// certainty, on something else (another CTE of that name, a catalog relation, or nothing). A
/// reference inside the CTE's own body (recursion) does not count.
pub(crate) fn cte_unused(
    cte: &ast::CommonTableExpr,
    scopes: &ScopeTree,
    ctx: &StmtContext,
    d: DialectId,
) -> bool {
    if !is_query_body(cte) {
        return false;
    }
    let Some(key) = cte
        .name()
        .and_then(|n| first_token(n.syntax()))
        .and_then(|t| loose(d, &t))
    else {
        return false;
    };
    let own = cte.syntax().text_range();
    let Some(stmt) = statement_of(cte.syntax()) else {
        return false;
    };
    for tok in stmt
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(is_name_token)
    {
        if own.contains_range(tok.text_range())
            || !loose(d, &tok).is_some_and(|t| may_equal(&t, &key))
        {
            continue;
        }
        // Another CTE's name (an inner `WITH` that shadows this one) defines, never uses.
        if tok
            .parent()
            .filter(|p| p.kind() == SyntaxKind::NAME)
            .and_then(|p| p.parent())
            .is_some_and(|p| p.kind() == SyntaxKind::COMMON_TABLE_EXPR)
        {
            continue;
        }
        let Some(q) = one_part_table_ref(&tok) else {
            // Some other name position that spells it (a qualifier, a column, `TABLE x`): maybe
            // a use.
            return false;
        };
        let Some(ident) = ident_of_token(d, &tok) else {
            return false;
        };
        match resolve_name(
            &[ident],
            NameKind::Relation,
            SyntaxNodePtr::new(&q),
            scopes,
            ctx,
        ) {
            Lookup::Found(Resolution {
                target: Resolved::Local { level, .. },
                ..
            }) if scopes
                .level_range(level)
                .is_none_or(|r| own.contains_range(r)) =>
            {
                return false;
            }
            Lookup::Found(_) | Lookup::Missing(_) => {}
            Lookup::Unknown(_) => return false,
        }
    }
    true
}

/// The text the "remove" fix deletes: the whole `WITH` clause (and the blanks after it) when
/// `cte` is its only CTE; else the CTE with the comma after it (and the blanks after that), or,
/// for the last CTE, the comma before it. `None` when a comment would go with it (the fix keeps
/// every comment, so it is not offered) or the shape is not one of these.
pub(crate) fn remove_span(cte: &ast::CommonTableExpr) -> Option<TextRange> {
    let with = cte.syntax().parent().and_then(ast::WithClause::cast)?;
    let ctes: Vec<ast::CommonTableExpr> = with.common_table_exprs().collect();
    let i = ctes.iter().position(|c| c.syntax() == cte.syntax())?;
    let own = trimmed_range(cte.syntax());
    let code = |t: Option<SyntaxToken>, forward: bool| {
        let mut t = t;
        while let Some(x) = t {
            if !x.kind().is_trivia() {
                return Some(x);
            }
            t = if forward {
                x.next_token()
            } else {
                x.prev_token()
            };
        }
        None
    };
    let last_of = |n: &SyntaxNode| {
        n.descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .filter(|t| !t.kind().is_trivia())
            .last()
    };
    let (core, extend) = if ctes.len() == 1 {
        (trimmed_range(with.syntax()), true)
    } else if i + 1 < ctes.len() {
        let comma = code(last_of(cte.syntax())?.next_token(), true)
            .filter(|t| t.kind() == SyntaxKind::COMMA)?;
        (TextRange::new(own.start(), comma.text_range().end()), true)
    } else {
        let comma = code(first_token(cte.syntax())?.prev_token(), false)
            .filter(|t| t.kind() == SyntaxKind::COMMA)?;
        (TextRange::new(comma.text_range().start(), own.end()), false)
    };
    let root = cte.syntax().ancestors().last()?;
    if root
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .any(|t| core.contains_range(t.text_range()) && is_comment(t.kind()))
    {
        return None;
    }
    let mut end = core.end();
    if extend {
        let mut t = root
            .token_at_offset(end)
            .right_biased()
            .filter(|t| t.text_range().start() == end);
        while let Some(x) = t
            && matches!(x.kind(), SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE)
        {
            end = x.text_range().end();
            t = x.next_token();
        }
    }
    Some(TextRange::new(core.start(), end))
}

impl Rule for UnusedCte {
    fn meta(&self) -> &'static RuleMeta {
        &UNUSED_CTE
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::COMMON_TABLE_EXPR]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let Some(cte) = ast::CommonTableExpr::cast(node.clone()) else {
            return;
        };
        let Some(name) = cte.name().and_then(|n| first_token(n.syntax())) else {
            return;
        };
        // A semantic rule: without scopes (an empty tree) it knows nothing.
        if cx.scopes.level_count() == 0 || !cte_unused(&cte, cx.scopes, cx.context, cx.dialect.id) {
            return;
        }
        let mut fixes: SmallVec<[Fix; 1]> = SmallVec::new();
        if let Some(span) = remove_span(&cte) {
            fixes.push(Fix {
                code: REMOVE_CTE.into(),
                edits: vec![TextEdit {
                    delete: span,
                    insert: String::new(),
                }],
            });
        }
        sink.report(
            name.text_range(),
            smallvec![DiagArg::Sql(name.text().into())],
            fixes,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// 19. suspicious.implicit-cross-join (weak warning: Info)

struct ImplicitCrossJoin;

static IMPLICIT_CROSS_JOIN: RuleMeta = meta(
    "suspicious.implicit-cross-join",
    AnalysisLevel::Semantic,
    Severity::Info,
    FixSafety::None,
);

/// One comma-joined FROM item: the names it is referenced by (loose), and the catalog
/// relations of its table references (to place an unqualified column).
struct Item {
    range: TextRange,
    names: Vec<String>,
    rels: Vec<sql_catalog::types::RelRef>,
}

/// The names and relations of `item` (a join's whole tree); `None` when the item may read the
/// others (`LATERAL`, a table function, `JSON_TABLE`, `XMLTABLE`): it is then not "cross".
fn item_of(item: &FromItem, cx: &LintCtx<'_>) -> Option<Item> {
    let d = cx.dialect.id;
    let mut out = Item {
        range: trimmed_range(item.syntax()),
        names: Vec::new(),
        rels: Vec::new(),
    };
    let alias_name = |a: Option<ast::Alias>| {
        a.and_then(|a| a.name())
            .and_then(|n| first_token(n.syntax()))
            .and_then(|t| loose(d, &t))
    };
    let mut walk = item.syntax().preorder();
    while let Some(ev) = walk.next() {
        let rowan::WalkEvent::Enter(n) = ev else {
            continue;
        };
        match n.kind() {
            // A derived table's own FROM items are not this level's.
            SyntaxKind::SELECT_STMT => walk.skip_subtree(),
            SyntaxKind::FUNCTION_REF | SyntaxKind::JSON_TABLE | SyntaxKind::XML_TABLE => {
                return None;
            }
            SyntaxKind::SUBQUERY_REF => {
                let s = ast::SubqueryRef::cast(n)?;
                if s.lateral_kw().is_some() {
                    return None;
                }
                out.names.extend(alias_name(s.alias()));
            }
            SyntaxKind::PAREN_FROM_ITEM => {
                out.names
                    .extend(alias_name(ast::ParenFromItem::cast(n)?.alias()));
            }
            SyntaxKind::TABLE_REF => {
                let t = ast::TableRef::cast(n)?;
                let q = t.qualified_name()?;
                let last = q.parts().last().and_then(|p| first_token(p.syntax()));
                out.names.extend(match t.alias() {
                    Some(a) => alias_name(Some(a)),
                    None => last.as_ref().and_then(|t| loose(d, t)),
                });
                let path: Option<Vec<sql_ident::Ident>> = q
                    .parts()
                    .map(|p| first_token(p.syntax()).and_then(|t| ident_of_token(d, &t)))
                    .collect();
                if let Some(path) = path
                    && let Lookup::Found(Resolution {
                        target: Resolved::Relation(rel),
                        ..
                    }) = resolve_name(
                        &path,
                        NameKind::Relation,
                        SyntaxNodePtr::new(q.syntax()),
                        cx.scopes,
                        cx.context,
                    )
                {
                    out.rels.push(rel);
                }
            }
            _ => {}
        }
    }
    Some(out)
}

/// The conjuncts of a `WHERE` predicate: the operands of a chain of `AND`s (through
/// parentheses), else the predicate itself.
fn conjuncts(e: Expr, out: &mut Vec<SyntaxNode>) {
    match &e {
        Expr::Bin(b) => {
            let ops: Vec<ast::BinOp> = b.operators().collect();
            if !ops.is_empty() && ops.iter().all(|o| o.and_kw().is_some()) {
                for operand in b.operands() {
                    conjuncts(operand, out);
                }
                return;
            }
        }
        Expr::Paren(p) => {
            if let Some(inner) = p.expr() {
                conjuncts(inner, out);
                return;
            }
        }
        _ => {}
    }
    out.push(e.syntax().clone());
}

/// The items a conjunct reads (indices), or `None` when one of its columns cannot be placed (it
/// may connect any of them).
///
/// ## m5-t32-fr1: a qualified column whose qualifier names none of the items is an outer
/// reference; it is returned as its loose `qualifier.column` key, so items tied to the same
/// outer value (a correlated subquery's `a.x = o.id AND b.y = o.id`) are connected through it.
/// A qualifier matches an item when the two may name the same object ([`may_equal`], I1).
fn touched(
    conjunct: &SyntaxNode,
    items: &[Item],
    cx: &LintCtx<'_>,
) -> Option<(Vec<usize>, Vec<String>)> {
    let d = cx.dialect.id;
    let mut out = Vec::new();
    let mut outer = Vec::new();
    for c in conjunct.descendants().filter_map(ast::ColumnRef::cast) {
        let q = c.qualified_name()?;
        let parts: Vec<SyntaxToken> = q.parts().filter_map(|p| first_token(p.syntax())).collect();
        if parts.len() >= 2 {
            // `q.col`: the items `q` may name, else an outer value.
            let qual = loose(d, &parts[parts.len() - 2])?;
            let named: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, it)| it.names.iter().any(|n| may_equal(n, &qual)))
                .map(|(i, _)| i)
                .collect();
            if named.is_empty() {
                let col = loose(d, &parts[parts.len() - 1])?;
                outer.push(format!("{qual}.{col}"));
            }
            out.extend(named);
            continue;
        }
        let ident = ident_of_token(d, parts.first()?)?;
        let Lookup::Found(Resolution {
            target: Resolved::Column { rel, .. },
            ambiguous,
            ..
        }) = resolve_name(
            &[ident],
            NameKind::Column,
            SyntaxNodePtr::new(c.syntax()),
            cx.scopes,
            cx.context,
        )
        else {
            return None;
        };
        let holders: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.rels.contains(&rel))
            .map(|(i, _)| i)
            .collect();
        if !ambiguous.is_empty() || holders.len() != 1 {
            return None;
        }
        out.extend(holders);
    }
    Some((out, outer))
}

fn find(parent: &mut [usize], i: usize) -> usize {
    let mut r = i;
    while parent[r] != r {
        r = parent[r];
    }
    parent[i] = r;
    r
}

impl Rule for ImplicitCrossJoin {
    fn meta(&self) -> &'static RuleMeta {
        &IMPLICIT_CROSS_JOIN
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::SELECT_CORE]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        // A semantic rule: without scopes (an empty tree) it knows nothing.
        if cx.scopes.level_count() == 0 {
            return;
        }
        let Some(core) = ast::SelectCore::cast(node.clone()) else {
            return;
        };
        let Some(from) = core.from_clause() else {
            return;
        };
        let raw: Vec<FromItem> = from.from_items().collect();
        if raw.len() < 2 {
            return;
        }
        let Some(items) = raw
            .iter()
            .map(|i| item_of(i, cx))
            .collect::<Option<Vec<Item>>>()
        else {
            return;
        };
        let mut parent: Vec<usize> = (0..items.len()).collect();
        // ## m5-t32-fr1: outer values, one node each after the items.
        let mut outer_keys: Vec<String> = Vec::new();
        if let Some(w) = core.where_clause().and_then(|w| w.expr()) {
            let mut parts = Vec::new();
            conjuncts(w, &mut parts);
            for part in &parts {
                let Some((mut reads, outer)) = touched(part, &items, cx) else {
                    // A column nobody can place may connect them all.
                    return;
                };
                for key in outer {
                    let at = match outer_keys.iter().position(|k| *k == key) {
                        Some(i) => i,
                        None => {
                            outer_keys.push(key);
                            parent.push(parent.len());
                            outer_keys.len() - 1
                        }
                    };
                    reads.push(items.len() + at);
                }
                if let Some((&first, rest)) = reads.split_first() {
                    for &j in rest {
                        let (a, b) = (find(&mut parent, first), find(&mut parent, j));
                        parent[b] = a;
                    }
                }
            }
        }
        // Every item outside the first one's component starts a cross join (reported once per
        // component, at its first item).
        let mut seen = vec![find(&mut parent, 0)];
        for i in 1..items.len() {
            let root = find(&mut parent, i);
            if seen.contains(&root) {
                continue;
            }
            seen.push(root);
            let text = raw[i].syntax().text().to_string();
            sink.report(
                items[i].range,
                smallvec![DiagArg::Sql(text.trim().into())],
                SmallVec::new(),
            );
        }
    }
}
