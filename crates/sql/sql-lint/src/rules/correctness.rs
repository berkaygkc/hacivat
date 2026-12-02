//! Lint rules `correctness` 1-10 (Task 31; `alg/13` SQL-LINT-02 rows 1-10).
//!
//! Every rule reports only what is certain: a resolution that is `Unknown` (a schema not
//! loaded, a session whose search path is unknown, an earlier statement with unreadable
//! effects, a column list the catalog view does not describe fully) keeps it silent, and
//! "unknown X" comes only from a `Missing` lookup (SQL-LINT-01 step 3; R-M5-57: a parity row
//! that does not hold on a server does not fire there). The fixes are the closed forms of
//! [`crate::fix`] (R-M5-77), offered only where the facts behind them are certain.

use smallvec::{SmallVec, smallvec};
use sql_catalog::CatalogView;
use sql_catalog::lookup::Lookup;
use sql_catalog::types::{ColumnInfo, GeneratedKind, IdentityKind};
use sql_dialect::{DialectCtx, DialectId};
use sql_ident::Ident;
use sql_ident::key::{
    FoldRule, IdentCtx, NameClass, has_non_ascii_cased, match_key, pinned_column_eq,
};
use sql_resolve::{
    CatalogLookup, NameKind, PinnedSession, Resolution, Resolved, StmtContext, build_scopes,
    query_shape, resolve_name,
};
use sql_resolve::{QueryShape, SelectItemKind};
use sql_syntax::ast::{self, AstNode, QueryBody};
use sql_syntax::{DiagArg, Fix, Severity, SyntaxKind, SyntaxNode, SyntaxNodePtr, SyntaxToken};
use sql_text::TextRange;

use crate::config::LintConfig;
use crate::engine::{AnalysisLevel, FixSafety, LintCtx, Rule, RuleGroup, RuleMeta, Sink};
use crate::fix::{
    ADD_ALIAS, IS_NOT_NULL, IS_NULL, QUALIFY, free_alias, is_null_literal, padded_insert,
};

/// Rules 1-10, in SQL-LINT-02's order.
pub static RULES: &[&dyn Rule] = &[
    &UnknownRelation,
    &UnknownColumn,
    &AmbiguousColumn,
    &NullComparison,
    &InsertValuesCount,
    &NullIntoNotNull,
    &InsertIntoGenerated,
    &MissingGroupBy,
    &DerivedTableAlias,
    &SetOpColumnCount,
];

const fn meta(
    id: &'static str,
    level: AnalysisLevel,
    default_severity: Severity,
    fix: FixSafety,
) -> RuleMeta {
    RuleMeta {
        id,
        group: RuleGroup::Correctness,
        level,
        default_severity,
        fix,
        accepts_error_nodes: false,
    }
}

// ---------------------------------------------------------------------------------------------
// Shared readers.

fn ptr(n: &SyntaxNode) -> SyntaxNodePtr {
    SyntaxNodePtr::new(n)
}

/// The first non-trivia token of `n`.
fn first_token(n: &SyntaxNode) -> Option<SyntaxToken> {
    n.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| !t.kind().is_trivia())
}

/// A name token as one identifier part.
fn ident_of_token(d: DialectId, tok: &SyntaxToken) -> Option<Ident> {
    match tok.kind() {
        SyntaxKind::IDENT | SyntaxKind::WORD | SyntaxKind::QUOTED_IDENT => {
            let q = sql_ident::parse_qualified(d, tok.text())?;
            if q.parts.len() == 1 {
                q.parts.into_iter().next()
            } else {
                None
            }
        }
        _ => None,
    }
}

/// A written qualified name's parts; `None` when a part cannot be read.
fn path_of(d: DialectId, q: &ast::QualifiedName) -> Option<Vec<Ident>> {
    let parts: Option<Vec<Ident>> = q
        .parts()
        .map(|p| first_token(p.syntax()).and_then(|t| ident_of_token(d, &t)))
        .collect();
    parts.filter(|p| !p.is_empty())
}

/// The text of `n` without its leading and trailing trivia (`n`'s own range is that already
/// for every node the rules report).
fn sql(n: &SyntaxNode) -> DiagArg {
    DiagArg::Sql(n.text().to_string().trim().into())
}

fn trimmed_range(n: &SyntaxNode) -> TextRange {
    let toks: Vec<SyntaxToken> = n
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .collect();
    match (toks.first(), toks.last()) {
        (Some(a), Some(b)) => TextRange::new(a.text_range().start(), b.text_range().end()),
        _ => n.text_range(),
    }
}

/// The statement text the node belongs to (its parse's root).
fn root_text(n: &SyntaxNode) -> String {
    n.ancestors()
        .last()
        .map_or_else(String::new, |r| r.text().to_string())
}

fn is_pg(d: &DialectCtx) -> bool {
    d.id == DialectId::Postgres
}

fn mysql_like(d: DialectId) -> bool {
    matches!(d, DialectId::MySql | DialectId::MariaDb)
}

/// The catalog relation an `INSERT` writes, when certain.
fn insert_target(ins: &ast::InsertStmt, cx: &LintCtx<'_>) -> Option<sql_catalog::types::RelRef> {
    let q = ins.qualified_name()?;
    let path = path_of(cx.dialect.id, &q)?;
    match resolve_name(
        &path,
        NameKind::Relation,
        ptr(q.syntax()),
        cx.scopes,
        cx.context,
    ) {
        Lookup::Found(Resolution {
            target: Resolved::Relation(rel),
            ..
        }) => Some(rel),
        _ => None,
    }
}

/// The columns of the relation an `INSERT` writes, in ordinal order, when certain.
fn insert_columns(ins: &ast::InsertStmt, cx: &LintCtx<'_>) -> Option<Vec<ColumnInfo>> {
    let rel = insert_target(ins, cx)?;
    match cx.catalog?.columns(&rel) {
        Lookup::Found(cols) => {
            let mut cols = cols.to_vec();
            cols.sort_by_key(|c| c.ordinal);
            Some(cols)
        }
        _ => None,
    }
}

/// Whether the stored column name `stored` is the written `ident`: `Some(true)`/`Some(false)`
/// where the server's rule decides, `None` where it is not pinned (as `sql-resolve` probes).
fn column_is(d: DialectId, ctx: &IdentCtx, stored: &str, ident: &Ident) -> Option<bool> {
    let rule = FoldRule::for_names(d, ctx, NameClass::Column)?;
    if pinned_column_eq(d, ctx, stored, &ident.text) {
        return Some(true);
    }
    match match_key(d, ctx, &ident.text, ident.quoted, NameClass::Column) {
        Ok(k) if rule.matches(stored, k.as_str()) => Some(true),
        Ok(_)
            if mysql_like(d) && rule == FoldRule::AsciiCaseless && has_non_ascii_cased(stored) =>
        {
            None
        }
        Ok(_) => Some(false),
        Err(_) if mysql_like(d) && stored == &*ident.text => Some(true),
        Err(_) => None,
    }
}

/// The catalog column each name of an `INSERT`'s column list writes; `None` for a name that
/// matches no column or more than one, or that the server's rule leaves open.
fn listed_columns<'c>(
    list: &ast::ColumnList,
    cols: &'c [ColumnInfo],
    cx: &LintCtx<'_>,
) -> Vec<(SyntaxNode, Option<&'c ColumnInfo>)> {
    let d = cx.dialect.id;
    let ictx = cx.catalog.map(|c| c.ident_ctx());
    list.name_refs()
        .map(|n| {
            let col = (|| {
                let ident = ident_of_token(d, &first_token(n.syntax())?)?;
                let ictx = ictx?;
                let mut hit = None;
                for c in cols {
                    match column_is(d, ictx, &c.name, &ident)? {
                        true if hit.is_none() => hit = Some(c),
                        true => return None,
                        false => {}
                    }
                }
                hit
            })();
            (n.syntax().clone(), col)
        })
        .collect()
}

/// The source of an `INSERT`: its `VALUES` rows (each with its value nodes), or a plain
/// `SELECT`'s width (`None` when not known), or nothing to read.
enum Source {
    Values(Vec<(SyntaxNode, Vec<SyntaxNode>)>),
    Select(SyntaxNode, Option<usize>),
    Other,
}

fn insert_source(ins: &ast::InsertStmt) -> Source {
    for child in ins.syntax().children() {
        match child.kind() {
            SyntaxKind::VALUES_STMT => {
                let rows = ast::ValuesStmt::cast(child)
                    .map(|v| {
                        v.values_rows()
                            .map(|r| (r.syntax().clone(), row_values(&r)))
                            .collect()
                    })
                    .unwrap_or_default();
                return Source::Values(rows);
            }
            SyntaxKind::SELECT_STMT => {
                let width = ast::SelectStmt::cast(child.clone())
                    .and_then(|s| s.body())
                    .and_then(|b| body_width(&b));
                return Source::Select(child, width);
            }
            _ => {}
        }
    }
    Source::Other
}

/// The value nodes of one `VALUES` row, in order (a `DEFAULT` included).
fn row_values(row: &ast::ValuesRow) -> Vec<SyntaxNode> {
    row.syntax().children().collect()
}

/// The number of columns a query body yields, when the text alone says it: a select list
/// without `*`, a `VALUES` list whose rows agree, a parenthesised query, a set operation whose
/// operands agree.
fn body_width(b: &QueryBody) -> Option<usize> {
    match b {
        QueryBody::SelectCore(c) => {
            let targets: Vec<ast::Target> = c.target_list()?.targets().collect();
            if targets.is_empty()
                || targets
                    .iter()
                    .any(|t| t.star().is_some() || t.expr().is_none())
            {
                return None;
            }
            Some(targets.len())
        }
        QueryBody::ValuesStmt(v) => {
            let mut widths = v.values_rows().map(|r| row_values(&r).len());
            let first = widths.next()?;
            widths.all(|w| w == first).then_some(first)
        }
        QueryBody::ParenQuery(p) => body_width(&p.select_stmt()?.body()?),
        QueryBody::SetOperation(s) => {
            let mut widths = s.operands().map(|o| body_width(&o));
            let first = widths.next()??;
            widths.all(|w| w == Some(first)).then_some(first)
        }
        QueryBody::TableStmt(_) => None,
    }
}

/// The conflict words of an `INSERT` (`IGNORE`; SQLite's `OR …`; `REPLACE` as the verb).
fn conflict_words(ins: &ast::InsertStmt) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(t) = ins.ignore_kw() {
        out.push(t.text().to_owned());
    }
    if let Some(t) = ins.replace_kw() {
        out.push(t.text().to_owned());
    }
    if let Some(c) = ins.conflict_resolution() {
        out.extend(
            c.syntax()
                .descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .filter(|t| t.kind() == SyntaxKind::WORD)
                .map(|t| t.text().to_owned()),
        );
    }
    out
}

fn is_default(n: &SyntaxNode) -> bool {
    n.kind() == SyntaxKind::DEFAULT_EXPR
}

// ---------------------------------------------------------------------------------------------
// 1. correctness.unknown-relation

struct UnknownRelation;

static UNKNOWN_RELATION: RuleMeta = meta(
    "correctness.unknown-relation",
    AnalysisLevel::Catalog,
    Severity::Error,
    FixSafety::None,
);

impl Rule for UnknownRelation {
    fn meta(&self) -> &'static RuleMeta {
        &UNKNOWN_RELATION
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::TABLE_REF, SyntaxKind::INSERT_STMT]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let q = match node.kind() {
            SyntaxKind::TABLE_REF => {
                ast::TableRef::cast(node.clone()).and_then(|t| t.qualified_name())
            }
            _ => ast::InsertStmt::cast(node.clone()).and_then(|i| i.qualified_name()),
        };
        let Some(q) = q else { return };
        let Some(path) = path_of(cx.dialect.id, &q) else {
            return;
        };
        if let Lookup::Missing(_) = resolve_name(
            &path,
            NameKind::Relation,
            ptr(q.syntax()),
            cx.scopes,
            cx.context,
        ) {
            sink.report(
                trimmed_range(q.syntax()),
                smallvec![sql(q.syntax())],
                SmallVec::new(),
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 2. correctness.unknown-column

struct UnknownColumn;

static UNKNOWN_COLUMN: RuleMeta = meta(
    "correctness.unknown-column",
    AnalysisLevel::Catalog,
    Severity::Error,
    FixSafety::None,
);

impl Rule for UnknownColumn {
    fn meta(&self) -> &'static RuleMeta {
        &UNKNOWN_COLUMN
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::COLUMN_REF]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let Some(q) = ast::ColumnRef::cast(node.clone()).and_then(|c| c.qualified_name()) else {
            return;
        };
        let Some(path) = path_of(cx.dialect.id, &q) else {
            return;
        };
        // ## m5-t31-fr1 (I4): SQLite reads a `"…"` name it cannot resolve as a string (the
        // DQS fallback), so a missing double-quoted name is no error there.
        if cx.dialect.id == DialectId::Sqlite
            && q.parts()
                .any(|p| first_token(p.syntax()).is_some_and(|t| t.text().starts_with('"')))
        {
            return;
        }
        if let Lookup::Missing(_) =
            resolve_name(&path, NameKind::Column, ptr(node), cx.scopes, cx.context)
        {
            sink.report(trimmed_range(node), smallvec![sql(node)], SmallVec::new());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 3. correctness.ambiguous-column (fix: qualify)

struct AmbiguousColumn;

static AMBIGUOUS_COLUMN: RuleMeta = meta(
    "correctness.ambiguous-column",
    AnalysisLevel::Semantic,
    Severity::Error,
    FixSafety::Safe,
);

/// The names the FROM items around `col` are referenced by (aliases, or a table's last name
/// part), as written; nested queries are not searched.
fn qualifier_tokens(col: &SyntaxNode) -> Vec<SyntaxToken> {
    let Some(block) = col.ancestors().find(|a| {
        matches!(
            a.kind(),
            SyntaxKind::SELECT_CORE | SyntaxKind::UPDATE_STMT | SyntaxKind::DELETE_STMT
        )
    }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut walk = block.preorder();
    while let Some(ev) = walk.next() {
        let rowan::WalkEvent::Enter(n) = ev else {
            continue;
        };
        if n != block && n.kind() == SyntaxKind::SELECT_STMT {
            walk.skip_subtree();
            continue;
        }
        let alias = match n.kind() {
            SyntaxKind::TABLE_REF => {
                let t = ast::TableRef::cast(n.clone());
                match t.as_ref().and_then(|t| t.alias()) {
                    Some(a) => a.name().and_then(|nm| first_token(nm.syntax())),
                    None => t
                        .and_then(|t| t.qualified_name())
                        .and_then(|q| q.parts().last())
                        .and_then(|p| first_token(p.syntax())),
                }
            }
            SyntaxKind::SUBQUERY_REF => ast::SubqueryRef::cast(n.clone())
                .and_then(|s| s.alias())
                .and_then(|a| a.name())
                .and_then(|nm| first_token(nm.syntax())),
            SyntaxKind::FUNCTION_REF => n
                .children()
                .find_map(ast::Alias::cast)
                .and_then(|a| a.name())
                .and_then(|nm| first_token(nm.syntax())),
            _ => None,
        };
        if let Some(tok) = alias
            && !out.iter().any(|t: &SyntaxToken| t.text() == tok.text())
        {
            out.push(tok);
        }
    }
    out
}

/// The texts of [`qualifier_tokens`] (the fix forms read them back).
pub(crate) fn qualifier_names(col: &SyntaxNode) -> Vec<String> {
    qualifier_tokens(col)
        .iter()
        .map(|t| t.text().to_owned())
        .collect()
}

/// ## m5-t31-fr1 (M4): whether, over `cat`, the one-part column `col` (its name token `tok`) of
/// `stmt` is ambiguous and `qual.column` resolves certainly and alone to one of its candidates:
/// a qualifier fix proven again where it is applied, not taken from the producer.
pub(crate) fn qualifier_resolves(
    stmt: &ast::Stmt,
    col: &SyntaxNode,
    tok: &SyntaxToken,
    qual: &str,
    d: &DialectCtx,
    cat: &dyn CatalogView,
    context: Option<&StmtContext>,
) -> bool {
    let fallback;
    let ctx = match context {
        Some(c) => c,
        None => {
            fallback = StmtContext::from_session(PinnedSession::unknown());
            &fallback
        }
    };
    let scopes = build_scopes(stmt, d, &CatalogLookup::new(cat, ctx));
    let Some(col_id) = ident_of_token(d.id, tok) else {
        return false;
    };
    let Some(q) = sql_ident::parse_qualified(d.id, qual)
        .filter(|q| q.parts.len() == 1)
        .and_then(|q| q.parts.into_iter().next())
    else {
        return false;
    };
    let Lookup::Found(bare) = resolve_name(
        std::slice::from_ref(&col_id),
        NameKind::Column,
        ptr(col),
        &scopes,
        ctx,
    ) else {
        return false;
    };
    if bare.ambiguous.is_empty() {
        return false;
    }
    let Lookup::Found(r) = resolve_name(&[q, col_id], NameKind::Column, ptr(col), &scopes, ctx)
    else {
        return false;
    };
    r.ambiguous.is_empty() && (r.target == bare.target || bare.ambiguous.contains(&r.target))
}

impl Rule for AmbiguousColumn {
    fn meta(&self) -> &'static RuleMeta {
        &AMBIGUOUS_COLUMN
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::COLUMN_REF]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let d = cx.dialect.id;
        let Some(q) = ast::ColumnRef::cast(node.clone()).and_then(|c| c.qualified_name()) else {
            return;
        };
        let Some(path) = path_of(d, &q) else { return };
        let Lookup::Found(res) =
            resolve_name(&path, NameKind::Column, ptr(node), cx.scopes, cx.context)
        else {
            return;
        };
        if res.ambiguous.is_empty() {
            return;
        }
        let mut candidates = vec![res.target.clone()];
        candidates.extend(res.ambiguous.iter().cloned());
        // A fix per candidate, each a qualifier that resolves (certainly, alone) to it; offered
        // only when every candidate has one, so the user chooses among all of them.
        let mut fixes: SmallVec<[Fix; 1]> = SmallVec::new();
        if let [col] = path.as_slice() {
            let text = root_text(node);
            let at = trimmed_range(node).start();
            let mut by_candidate: Vec<Option<String>> = vec![None; candidates.len()];
            for tok in qualifier_tokens(node) {
                let Some(qual) = ident_of_token(d, &tok) else {
                    continue;
                };
                let qualified = [qual, col.clone()];
                if let Lookup::Found(r) = resolve_name(
                    &qualified,
                    NameKind::Column,
                    ptr(node),
                    cx.scopes,
                    cx.context,
                ) && r.ambiguous.is_empty()
                    && let Some(i) = candidates.iter().position(|c| *c == r.target)
                    && by_candidate[i].is_none()
                {
                    by_candidate[i] = Some(tok.text().to_owned());
                }
            }
            if by_candidate.iter().all(Option::is_some) {
                for qual in by_candidate.into_iter().flatten() {
                    fixes.push(Fix {
                        code: QUALIFY.into(),
                        edits: vec![padded_insert(&text, at, &format!("{qual}."))],
                    });
                }
            }
        }
        sink.report(
            trimmed_range(node),
            smallvec![sql(node), DiagArg::Int(candidates.len() as i64)],
            fixes,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// 4. correctness.null-comparison (fix: IS [NOT] NULL)

struct NullComparison;

static NULL_COMPARISON: RuleMeta = meta(
    "correctness.null-comparison",
    AnalysisLevel::Syntax,
    Severity::Warning,
    FixSafety::Safe,
);

/// The comparison operators the rule reads, and whether each means "not equal".
///
/// ## m5-t31-fr1 (C1): `==` is equality only in SQLite; in PostgreSQL it is a user operator (or
/// an error) and MySQL/MariaDB have none, so it is no comparison there.
pub(crate) fn comparison(op: &str, d: DialectId) -> Option<bool> {
    match op {
        "=" => Some(false),
        "==" if d == DialectId::Sqlite => Some(false),
        "<>" | "!=" => Some(true),
        _ => None,
    }
}

/// The next (or previous) non-trivia token.
fn code_neighbour(tok: &SyntaxToken, forward: bool) -> Option<SyntaxToken> {
    let mut t = if forward {
        tok.next_token()
    } else {
        tok.prev_token()
    };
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
}

/// ## m5-t31-fr1 (I2): MySQL/MariaDB only. Whether an operator whose meaning depends on the
/// session's `sql_mode` stands next to the comparison `first … null` (the token before its
/// first operand or after the `NULL`): `||` is `OR` by default but concatenation (binding
/// tighter than `=`) under `PIPES_AS_CONCAT`, `ANSI` or MariaDB's `ORACLE`, so the tree read
/// with the default modes may not be the server's.
pub(crate) fn mode_dependent_neighbour(
    first: &SyntaxNode,
    null: &SyntaxNode,
    d: DialectId,
) -> bool {
    if !mysql_like(d) {
        return false;
    }
    let dependent = |t: Option<SyntaxToken>| t.is_some_and(|t| t.text() == "||");
    let first_tok = first
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| !t.kind().is_trivia());
    let last_tok = null
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .last();
    dependent(first_tok.and_then(|t| code_neighbour(&t, false)))
        || dependent(last_tok.and_then(|t| code_neighbour(&t, true)))
}

/// The characters just before and after `tok` (padding a replacement without copying the
/// statement's text, ## m5-t31-fr1 M5).
fn chars_around(tok: &SyntaxToken) -> (Option<char>, Option<char>) {
    (
        tok.prev_token().and_then(|t| t.text().chars().next_back()),
        tok.next_token().and_then(|t| t.text().chars().next()),
    )
}

impl Rule for NullComparison {
    fn meta(&self) -> &'static RuleMeta {
        &NULL_COMPARISON
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::BIN_EXPR]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, cfg: &LintConfig, sink: &mut Sink) {
        let Some(bin) = ast::BinExpr::cast(node.clone()) else {
            return;
        };
        let operands: Vec<SyntaxNode> = bin.operands().map(|e| e.syntax().clone()).collect();
        let ops: Vec<ast::BinOp> = bin.operators().collect();
        if operands.len() != ops.len() + 1 {
            return;
        }
        for (i, op) in ops.iter().enumerate() {
            let Some(tok) = op.op_token() else { continue };
            if op
                .syntax()
                .children_with_tokens()
                .filter(|e| !e.kind().is_trivia())
                .count()
                != 1
            {
                continue;
            }
            let Some(negated) = comparison(tok.text(), cx.dialect.id) else {
                continue;
            };
            let (lhs, rhs) = (&operands[i], &operands[i + 1]);
            let right_null = is_null_literal(rhs);
            if !right_null && !(i == 0 && is_null_literal(lhs)) {
                continue;
            }
            let range = TextRange::new(
                trimmed_range(&operands[0]).start(),
                trimmed_range(rhs).end(),
            );
            let mut fixes: SmallVec<[Fix; 1]> = SmallVec::new();
            // I2: no fix where a mode-dependent operator may regroup the comparison, unless
            // the session's `sql_mode` is known (then the tree is the server's).
            let regroups =
                !cfg.sql_mode_known && mode_dependent_neighbour(&operands[0], rhs, cx.dialect.id);
            if right_null && !regroups {
                let (code, words) = if negated {
                    (IS_NOT_NULL, "IS NOT")
                } else {
                    (IS_NULL, "IS")
                };
                fixes.push(Fix {
                    code: code.into(),
                    edits: vec![crate::fix::padded_replace(
                        chars_around(&tok),
                        tok.text_range(),
                        words,
                    )],
                });
            }
            sink.report(range, smallvec![DiagArg::Sql(tok.text().into())], fixes);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 5. correctness.insert-values-count

struct InsertValuesCount;

static INSERT_VALUES_COUNT: RuleMeta = meta(
    "correctness.insert-values-count",
    AnalysisLevel::Catalog,
    Severity::Error,
    FixSafety::None,
);

impl Rule for InsertValuesCount {
    fn meta(&self) -> &'static RuleMeta {
        &INSERT_VALUES_COUNT
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::INSERT_STMT]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let Some(ins) = ast::InsertStmt::cast(node.clone()) else {
            return;
        };
        let d = cx.dialect.id;
        // What a row may hold: exactly the list's length, or (without a list) a bound the
        // catalog makes certain.
        enum Want {
            Exactly(usize),
            AtMost(usize),
        }
        let want = match ins.column_list() {
            Some(list) => Want::Exactly(list.name_refs().count()),
            None => {
                let Some(cols) = insert_columns(&ins, cx) else {
                    return;
                };
                match d {
                    // R-M5-57: the first N columns.
                    DialectId::Postgres => Want::AtMost(cols.len()),
                    // Invisible columns are not in the view: only "too many" is certain.
                    DialectId::MySql | DialectId::MariaDb => Want::AtMost(cols.len()),
                    DialectId::Sqlite if cols.iter().all(|c| c.generated.is_none()) => {
                        Want::Exactly(cols.len())
                    }
                    DialectId::Sqlite => Want::AtMost(cols.len()),
                    _ => return,
                }
            }
        };
        let wrong = |n: usize| match want {
            Want::Exactly(w) => n != w,
            Want::AtMost(w) => n > w,
        };
        let expected = match want {
            Want::Exactly(w) | Want::AtMost(w) => w as i64,
        };
        match insert_source(&ins) {
            Source::Values(rows) => {
                for (row, values) in rows {
                    if wrong(values.len()) {
                        sink.report(
                            trimmed_range(&row),
                            smallvec![DiagArg::Int(expected), DiagArg::Int(values.len() as i64)],
                            SmallVec::new(),
                        );
                    }
                }
            }
            Source::Select(sel, Some(width)) if wrong(width) => {
                sink.report(
                    trimmed_range(&sel),
                    smallvec![DiagArg::Int(expected), DiagArg::Int(width as i64)],
                    SmallVec::new(),
                );
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 6. correctness.null-into-not-null

struct NullIntoNotNull;

static NULL_INTO_NOT_NULL: RuleMeta = meta(
    "correctness.null-into-not-null",
    AnalysisLevel::Catalog,
    Severity::Warning,
    FixSafety::None,
);

/// Whether an explicit NULL into `c` is certainly refused: it is NOT NULL, and the server does
/// not turn the NULL into a value (MySQL/MariaDB `AUTO_INCREMENT` and `TIMESTAMP`, SQLite's
/// rowid alias).
fn refuses_null(d: DialectId, c: &ColumnInfo) -> bool {
    if c.nullable
        || matches!(
            c.identity,
            Some(IdentityKind::AutoIncrement | IdentityKind::RowidAlias)
        )
    {
        return false;
    }
    let ty = c.type_name.trim();
    match d {
        DialectId::MySql | DialectId::MariaDb => !ty
            .get(..9)
            .is_some_and(|p| p.eq_ignore_ascii_case("timestamp")),
        // A rowid alias takes NULL as "next rowid"; any other primary-key column of a rowid
        // table takes NULL unless declared NOT NULL, which the view may not tell apart.
        DialectId::Sqlite => !c.in_pk,
        _ => true,
    }
}

impl Rule for NullIntoNotNull {
    fn meta(&self) -> &'static RuleMeta {
        &NULL_INTO_NOT_NULL
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::INSERT_STMT]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, cfg: &LintConfig, sink: &mut Sink) {
        let Some(ins) = ast::InsertStmt::cast(node.clone()) else {
            return;
        };
        let d = cx.dialect.id;
        let Source::Values(rows) = insert_source(&ins) else {
            return;
        };
        // ## m5-t31-fr1 (I3): where the server does not refuse the row.
        let conflict = conflict_words(&ins);
        let has = |w: &str| conflict.iter().any(|c| c.eq_ignore_ascii_case(w));
        match d {
            // `INSERT IGNORE` turns the error into a warning; a multi-row insert outside strict
            // mode stores the implicit default.
            DialectId::MySql | DialectId::MariaDb => {
                if has("IGNORE") || (rows.len() > 1 && cfg.strict_mode != Some(true)) {
                    return;
                }
            }
            DialectId::Sqlite if has("IGNORE") => return,
            _ => {}
        }
        // SQLite `OR REPLACE` / `REPLACE INTO`: a NOT NULL column with a default takes it.
        let replaces_with_default = d == DialectId::Sqlite && has("REPLACE");
        let Some(cols) = insert_columns(&ins, cx) else {
            return;
        };
        let targets: Vec<Option<&ColumnInfo>> = match ins.column_list() {
            Some(list) => listed_columns(&list, &cols, cx)
                .into_iter()
                .map(|(_, c)| c)
                .collect(),
            // Positional: PostgreSQL's first N columns; SQLite's when no generated column can
            // shift them. MySQL/MariaDB's invisible columns are not in the view.
            None if d == DialectId::Postgres => cols.iter().map(Some).collect(),
            None if d == DialectId::Sqlite && cols.iter().all(|c| c.generated.is_none()) => {
                cols.iter().map(Some).collect()
            }
            None => return,
        };
        for (_, values) in rows {
            if values.len() > targets.len() {
                continue;
            }
            for (v, col) in values.iter().zip(&targets) {
                if let Some(c) = col
                    && is_null_literal(v)
                    && refuses_null(d, c)
                    && !(replaces_with_default && c.default_raw.is_some())
                {
                    sink.report(
                        trimmed_range(v),
                        smallvec![DiagArg::Sql(c.name.clone())],
                        SmallVec::new(),
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 7. correctness.insert-into-generated

struct InsertIntoGenerated;

static INSERT_INTO_GENERATED: RuleMeta = meta(
    "correctness.insert-into-generated",
    AnalysisLevel::Catalog,
    Severity::Warning,
    FixSafety::None,
);

impl Rule for InsertIntoGenerated {
    fn meta(&self) -> &'static RuleMeta {
        &INSERT_INTO_GENERATED
    }
    fn applies_to(&self, d: &DialectCtx) -> bool {
        matches!(
            d.id,
            DialectId::Postgres | DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite
        )
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::INSERT_STMT]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let Some(ins) = ast::InsertStmt::cast(node.clone()) else {
            return;
        };
        let Some(list) = ins.column_list() else {
            return;
        };
        let Some(cols) = insert_columns(&ins, cx) else {
            return;
        };
        let overriding = ins.overriding_clause().is_some();
        let source = insert_source(&ins);
        for (j, (name, col)) in listed_columns(&list, &cols, cx).into_iter().enumerate() {
            let Some(c) = col else { continue };
            let generated = matches!(
                c.generated,
                Some(GeneratedKind::Stored | GeneratedKind::Virtual)
            );
            let identity_always = c.identity == Some(IdentityKind::Always) && !overriding;
            if !generated && !identity_always {
                continue;
            }
            // `DEFAULT` in every row is allowed.
            let all_default = match &source {
                Source::Values(rows) => {
                    !rows.is_empty() && rows.iter().all(|(_, v)| v.get(j).is_some_and(is_default))
                }
                Source::Select(..) => false,
                Source::Other => true,
            };
            if !all_default {
                sink.report(
                    trimmed_range(&name),
                    smallvec![DiagArg::Sql(c.name.clone())],
                    SmallVec::new(),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 8. correctness.missing-group-by

struct MissingGroupBy;

static MISSING_GROUP_BY: RuleMeta = meta(
    "correctness.missing-group-by",
    AnalysisLevel::Semantic,
    Severity::Warning,
    FixSafety::None,
);

impl Rule for MissingGroupBy {
    fn meta(&self) -> &'static RuleMeta {
        &MISSING_GROUP_BY
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::SELECT_STMT]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, cfg: &LintConfig, sink: &mut Sink) {
        // MySQL and MariaDB allow it unless `ONLY_FULL_GROUP_BY` is known to be on.
        if mysql_like(cx.dialect.id) && cfg.only_full_group_by != Some(true) {
            return;
        }
        // SQLite defines bare columns beside aggregates: one switch turns the rule off there.
        if cx.dialect.id == DialectId::Sqlite && !cfg.missing_group_by_on_sqlite {
            return;
        }
        let Some(stmt) = ast::Stmt::cast(node.clone()) else {
            return;
        };
        let Some(core) = ast::SelectStmt::cast(node.clone()).and_then(|s| s.core()) else {
            return;
        };
        if core.group_by_clause().is_some() {
            return;
        }
        let Some(targets) = core.target_list().map(|t| t.targets().collect::<Vec<_>>()) else {
            return;
        };
        let QueryShape::Select { items, .. } = query_shape(&stmt, cx.scopes, cx.catalog) else {
            return;
        };
        if items.len() != targets.len()
            || !items.iter().any(|i| i.kind == SelectItemKind::Aggregate)
        {
            return;
        }
        for (item, target) in items.iter().zip(&targets) {
            if let SelectItemKind::ColumnRef(c) = &item.kind
                && let Some(e) = target.expr()
            {
                sink.report(
                    trimmed_range(e.syntax()),
                    smallvec![DiagArg::Sql(c.column.clone())],
                    SmallVec::new(),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 9. correctness.derived-table-alias (fix: add an alias)

struct DerivedTableAlias;

static DERIVED_TABLE_ALIAS: RuleMeta = meta(
    "correctness.derived-table-alias",
    AnalysisLevel::Syntax,
    Severity::Error,
    FixSafety::Safe,
);

impl Rule for DerivedTableAlias {
    fn meta(&self) -> &'static RuleMeta {
        &DERIVED_TABLE_ALIAS
    }
    fn applies_to(&self, d: &DialectCtx) -> bool {
        match d.id {
            DialectId::MySql | DialectId::MariaDb => true,
            // PostgreSQL 16 made the alias optional; an unknown version is not "before 16".
            _ if is_pg(d) => d.version.is_some_and(|v| v.major < 16),
            _ => false,
        }
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::SUBQUERY_REF]
    }
    fn check(&self, node: &SyntaxNode, cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let Some(sub) = ast::SubqueryRef::cast(node.clone()) else {
            return;
        };
        if sub.alias().is_some() {
            return;
        }
        let mut fixes: SmallVec<[Fix; 1]> = SmallVec::new();
        if let Some(r) = sub.r_paren_token()
            && let Some(root) = node.ancestors().last()
            && let Some(alias) = free_alias(&root, cx.dialect)
        {
            let text = root.text().to_string();
            fixes.push(Fix {
                code: ADD_ALIAS.into(),
                edits: vec![padded_insert(
                    &text,
                    r.text_range().end(),
                    &format!("AS {alias}"),
                )],
            });
        }
        sink.report(trimmed_range(node), SmallVec::new(), fixes);
    }
}

// ---------------------------------------------------------------------------------------------
// 10. correctness.set-op-column-count

struct SetOpColumnCount;

static SET_OP_COLUMN_COUNT: RuleMeta = meta(
    "correctness.set-op-column-count",
    AnalysisLevel::Semantic,
    Severity::Error,
    FixSafety::None,
);

impl Rule for SetOpColumnCount {
    fn meta(&self) -> &'static RuleMeta {
        &SET_OP_COLUMN_COUNT
    }
    fn subscribe(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::SET_OPERATION]
    }
    fn check(&self, node: &SyntaxNode, _cx: &LintCtx<'_>, _cfg: &LintConfig, sink: &mut Sink) {
        let Some(set) = ast::SetOperation::cast(node.clone()) else {
            return;
        };
        let operands: Vec<QueryBody> = set.operands().collect();
        let widths: Vec<Option<usize>> = operands.iter().map(body_width).collect();
        if widths.len() < 2 || widths.iter().any(Option::is_none) {
            return;
        }
        let first = widths[0].unwrap_or_default();
        for (o, w) in operands.iter().zip(&widths).skip(1) {
            let w = w.unwrap_or_default();
            if w != first {
                sink.report(
                    trimmed_range(o.syntax()),
                    smallvec![DiagArg::Int(first as i64), DiagArg::Int(w as i64)],
                    SmallVec::new(),
                );
            }
        }
    }
}
