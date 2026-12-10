//! The dialect-parameterised Pratt expression parser (alg/11 SQL-PARSE-03; M5 Task 4b).
//!
//! [`pratt`] reads a prefix operator or a primary (`grammar::core::atom`), then loops over
//! the infix and postfix operators the dialect's table (`sql_dialect::prec`) names, under the
//! session's modes (MySQL `PIPES_AS_CONCAT`, `HIGH_NOT_PRECEDENCE`):
//!
//! - **Flat runs (R-M5-53).** Left-associative binary operators of one level are one
//!   `BIN_EXPR` whatever its length (`a + b - c + …`), built in a loop: the right operand of
//!   each is read at the next tighter binding power, so it recurses only into tighter levels
//!   (at most one frame per level, never one per operator). The postfix runs (`x::t::u`,
//!   `x COLLATE c COLLATE d`, `x ISNULL ISNULL`, `a[1][2]`, `(x).a.b`) are flat nodes too, and
//!   names are one flat `QUALIFIED_NAME`. So a long chain is one level of the tree, and only
//!   genuinely nested shapes count toward the tree-depth cap (`limits::MAX_TREE_DEPTH`).
//! - **Depth.** A prefix operator's operand and a right-associative operator's right operand
//!   are read one `Parser::nest` level deeper; so are the primaries that hold expressions
//!   (`grammar::core::atom`). Everything else is a loop or a recursion bounded by the number of
//!   precedence levels.
//! - **Special forms.** `[NOT] BETWEEN [SYMMETRIC] … AND …` (the `AND` is the form's own),
//!   `[NOT] IN (…)`, `[NOT] LIKE … [ESCAPE …]` and its kin, `IS [NOT] …`, `ISNULL`/`NOTNULL`,
//!   `COLLATE`, `::`, `[…]`, `AT TIME ZONE`, MySQL `INTERVAL … unit`, and the quantified
//!   comparisons (`= ANY (…)`).
//! - **Non-associative levels** (PostgreSQL comparisons, `BETWEEN`/`IN`/`LIKE`, `IS`): a second
//!   operator of the level after one whose last part is an expression is `NonAssocChain`
//!   (`a < b < c`; `a IN (1) IN (2)` is fine, as in gram.y).

use sql_dialect::kw;
use sql_dialect::prec::prec_table;
use sql_dialect::prec::{Assoc, Form, OTHER, OpMatch, PrecTable};
use sql_syntax::SyntaxKind as K;

use crate::ParseErrorCode as E;
use crate::grammar::core::atom;
use crate::grammar::core::{
    is_mysql, is_pg, is_sqlite, missing_expr, name_token, nth_is_name, qualified_name,
};
use crate::grammar::pg::expr as pg;
use crate::marker::CompletedMarker;
use crate::parser::Parser;
use crate::word_filter::WordFilter;

/// One expression, or `None` when none starts here (nothing consumed; the caller reports the
/// missing expression).
pub(crate) fn expr(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    pratt(p, 0, None)
}

/// Whether `word` is an operator word of the dialect (it never starts a name in an expression).
pub(crate) fn is_operator_word(p: &Parser<'_>, word: &str) -> bool {
    may_start_op(p, word)
        && prec_table(p.ctx().id).is_some_and(|t| t.names_operator_word(word, p.ctx().modes))
}

// ## m5-t43-perf (R-M5-93): every word after an operand (`AS`, `FROM`, `THEN`, `END`, …) asked
// the precedence table, which compares it with every spelling of every row. The first words of
// the table's own spellings (every row, every mode, every form) answer "no spelling starts with
// this word" first (`WordFilter`), so `PrecTable::{infix, prefix, names_operator_word}` are asked
// only when they might answer something else than `None` / `false`.

/// The filter of `d`'s table: the same table `prec_table(d)` answers.
fn op_words(d: sql_dialect::DialectId) -> Option<&'static WordFilter> {
    use sql_dialect::DialectId as D;
    use std::sync::OnceLock;
    static PG: OnceLock<Option<WordFilter>> = OnceLock::new();
    static MYSQL: OnceLock<Option<WordFilter>> = OnceLock::new();
    static SQLITE: OnceLock<Option<WordFilter>> = OnceLock::new();
    let cell = match d {
        D::Postgres | D::PgWire(_) => &PG,
        D::MySql | D::MariaDb => &MYSQL,
        D::Sqlite => &SQLITE,
        _ => return None,
    };
    cell.get_or_init(|| {
        prec_table(d).map(|t| {
            WordFilter::of(
                t.rows
                    .iter()
                    .flat_map(|r| &r.ops)
                    .map(|op| op.split(' ').next().unwrap_or(op)),
            )
        })
    })
    .as_ref()
}

/// Whether the dialect's table may spell an operator whose first word is `word` (`true` when
/// the dialect has no filter: ask the table).
fn may_start_op(p: &Parser<'_>, word: &str) -> bool {
    op_words(p.ctx().id).is_none_or(|f| f.may(word))
}

/// An operator found at the current token.
#[derive(Clone, Copy)]
struct Op<'t> {
    m: OpMatch<'t>,
    /// `NOT` came first (`NOT IN`, `NOT BETWEEN`, `NOT LIKE`): one more token.
    negated: bool,
}

impl Op<'_> {
    fn tokens(&self) -> usize {
        self.m.tokens + usize::from(self.negated)
    }
    fn form(&self) -> Form {
        self.m.row.form
    }
    fn rank(&self) -> u8 {
        self.m.row.rank()
    }
    fn bp(&self) -> u8 {
        self.m.row.bp()
    }
}

/// Whether an operator token's spelling is named by any row (prefix or infix): such a token is
/// never the "any other operator" (`<other>`) row's.
fn named_anywhere(t: &PrecTable, text: &str, p: &Parser<'_>) -> bool {
    t.rows(p.ctx().modes)
        .any(|r| r.ops.iter().any(|o| o != OTHER && o == text))
}

/// ## m5-t13: PostgreSQL spellings that are never an operator: `:` is no operator character,
/// and the server's lexer reads `:=`, `=>` (named arguments only) and `..` (## m5-t13-fr1,
/// review M1: no expression's) as tokens of their own.
fn pg_not_an_operator(p: &Parser<'_>, text: &str) -> bool {
    is_pg(p) && matches!(text, ":" | ":=" | "=>" | "..")
}

/// The infix or postfix operator at the current token, if the table has one.
fn peek_infix<'t>(p: &Parser<'_>, t: &'t PrecTable) -> Option<Op<'t>> {
    let modes = p.ctx().modes;
    let found = |m: OpMatch<'t>| Some(Op { m, negated: false });
    match p.current() {
        K::OP => {
            let text = p.current_text();
            if let Some(m) = t.infix(text, None, modes) {
                return found(m);
            }
            if named_anywhere(t, text, p) || pg_not_an_operator(p, text) {
                return None;
            }
            let row = t.other(false, modes)?;
            found(OpMatch { row, tokens: 1 })
        }
        // ## m5-t13: PostgreSQL's `OPERATOR(schema.op)` at the "any other operator" level.
        K::WORD if is_pg(p) && p.nth_kw(0) == Some(kw::OPERATOR) => {
            let tokens = pg::operator_name_len(p, 0)?;
            found(OpMatch {
                row: t.other(false, modes)?,
                tokens,
            })
        }
        K::L_BRACK => found(t.infix("[", None, modes)?),
        K::DOT => found(t.infix(".", None, modes)?),
        K::WORD => {
            let w1 = p.current_text();
            if p.nth_kw(0) == Some(kw::NOT) {
                // `NOT IN`, `NOT BETWEEN`, `NOT LIKE` and its kin.
                if p.nth(1) != K::WORD {
                    return None;
                }
                let w2 = p.nth_text(1);
                // ## m5-t17: SQLite's `x NOT NULL`, the postfix test of `x NOTNULL`'s row.
                if is_sqlite(p) && w2.eq_ignore_ascii_case("NULL") {
                    let m = t.infix("NOTNULL", None, modes)?;
                    return Some(Op { m, negated: true });
                }
                let w3 = (p.nth(2) == K::WORD).then(|| p.nth_text(2));
                let m = t.infix(w2, w3, modes)?;
                return matches!(m.row.form, Form::In | Form::Between | Form::Like)
                    .then_some(Op { m, negated: true });
            }
            if !may_start_op(p, w1) {
                return None;
            }
            let w2 = (p.nth(1) == K::WORD).then(|| p.nth_text(1));
            found(t.infix(w1, w2, modes)?)
        }
        _ => None,
    }
}

/// The prefix operator at the current token, if the table has one.
fn peek_prefix<'t>(p: &Parser<'_>, t: &'t PrecTable) -> Option<OpMatch<'t>> {
    let modes = p.ctx().modes;
    match p.current() {
        K::OP => {
            let text = p.current_text();
            if let Some(m) = t.prefix(text, None, modes) {
                return Some(m);
            }
            if named_anywhere(t, text, p) || pg_not_an_operator(p, text) {
                return None;
            }
            let row = t.other(true, modes)?;
            Some(OpMatch { row, tokens: 1 })
        }
        // ## m5-t13: PostgreSQL's prefix `OPERATOR(schema.op) x`.
        K::WORD if is_pg(p) && p.nth_kw(0) == Some(kw::OPERATOR) => {
            let tokens = pg::operator_name_len(p, 0)?;
            Some(OpMatch {
                row: t.other(true, modes)?,
                tokens,
            })
        }
        K::WORD => {
            if !may_start_op(p, p.current_text()) {
                return None;
            }
            let m = t.prefix(p.current_text(), None, modes)?;
            // MySQL `INTERVAL` needs an operand; `NOT` and `BINARY` too (a lone word is a name).
            let next = p.nth(1);
            (!matches!(next, K::EOF | K::SEMICOLON | K::COMMA | K::R_PAREN)).then_some(m)
        }
        _ => None,
    }
}

/// ## m5-t15: an expression whose operators bind at least as tight as `min_bp` (MySQL's
/// `bit_expr` operands: `POSITION(a IN b)`, `AGAINST (…)`, `FOR SYSTEM_TIME BETWEEN a AND b`).
pub(crate) fn expr_at(p: &mut Parser<'_>, min_bp: u8) -> Option<CompletedMarker> {
    pratt(p, min_bp, None)
}

/// ## m5-t13: the infix and postfix loop of [`pratt`] after an operand already read (a
/// parenthesised subquery that did not continue as a query, `((SELECT 1) + 1)`).
pub(crate) fn expr_bp_from(
    p: &mut Parser<'_>,
    lhs: CompletedMarker,
    min_bp: u8,
) -> Option<CompletedMarker> {
    pratt(p, min_bp, Some(lhs))
}

/// The Pratt parser proper, an expression whose operators bind at least as tight as `min_bp`
/// (## m5-t13: `expr_bp` before): a prefix operator or a primary (unless `lhs` was read
/// already), then the infix and postfix loop. One function, so a nested operand costs one frame a
/// precedence level (the recursion inside this file calls it directly; R-M5-64's measurement).
fn pratt(p: &mut Parser<'_>, min_bp: u8, lhs: Option<CompletedMarker>) -> Option<CompletedMarker> {
    let mut lhs = match lhs {
        Some(lhs) => lhs,
        None => operand(p)?,
    };
    let table = prec_table(p.ctx().id);
    let Some(t) = table else { return Some(lhs) };
    // The rank of the last non-associative operator whose last part was an expression, and
    // the rank of the last operator of this loop (MySQL's predicates never chain).
    let mut nonassoc: Option<u8> = None;
    let mut last_rank: Option<u8> = None;
    while let Some(op) = peek_infix(p, t) {
        if op.bp() < min_bp
            || op.form() == Form::Escape
            || (p.restricted() && restricted_out(p, op))
        {
            break;
        }
        if nonassoc == Some(op.rank())
            || (op.m.row.assoc == Assoc::None && last_rank == Some(op.rank()))
        {
            p.error(E::NonAssocChain);
        }
        let (node, ends_with_operand) = match op.form() {
            Form::Binary => (binary(p, t, lhs, op), true),
            Form::Between => (between(p, t, lhs, op), true),
            Form::In => (in_expr(p, lhs, op), false),
            Form::Like => (like(p, t, lhs, op), true),
            Form::Is => is_expr(p, lhs, op),
            Form::PostfixNull => (
                postfix_run(p, lhs, K::POSTFIX_EXPR, |p| {
                    p.at_kw(kw::ISNULL)
                        || p.at_kw(kw::NOTNULL)
                        || (is_sqlite(p) && p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::NULL))
                }),
                false,
            ),
            Form::Collate => (collate(p, lhs), false),
            Form::Cast => (cast(p, lhs), false),
            // ## m5-t13: PostgreSQL subscripts only a name, a parameter, a parenthesised
            // expression or subquery, or a field selection (`f(x)[1]` and `ARRAY[1][1]` are
            // errors; `(f(x))[1]` is not).
            Form::Subscript
                if is_pg(p)
                    && !matches!(
                        lhs.kind(),
                        K::COLUMN_REF
                            | K::PARAM_EXPR
                            | K::PAREN_EXPR
                            | K::SUBQUERY_EXPR
                            | K::FIELD_EXPR
                    ) =>
            {
                break;
            }
            Form::Subscript => (subscript(p, lhs), false),
            Form::AtTimeZone => {
                let local = p.nth_at_kw(1, kw::LOCAL);
                let tz = p.nth_at_kw(1, kw::TIME) && p.nth_at_kw(2, kw::ZONE);
                if !(local || tz) {
                    break; // `at` as an alias
                }
                (at_time_zone(p, lhs, op, local), !local)
            }
            Form::Field => {
                // ## m5-t14c: PostgreSQL selects a field after a subscript too (`a[1].f`).
                if !field_base(p, lhs.kind()) {
                    break;
                }
                (field(p, lhs), false)
            }
            Form::Prefix | Form::Interval | Form::Escape => break,
        };
        lhs = node;
        nonassoc = (op.m.row.assoc == Assoc::NonAssoc && ends_with_operand).then(|| op.rank());
        last_rank = Some(op.rank());
    }
    Some(lhs)
}

/// ## m5-t14c: whether a node of `kind` may take a field selection: a parenthesised expression,
/// or (PostgreSQL) a subscript (`a[1].f`). Its own frame, off [`pratt`]'s.
#[inline(never)]
fn field_base(p: &Parser<'_>, kind: K) -> bool {
    kind == K::PAREN_EXPR || (kind == K::INDEX_EXPR && is_pg(p))
}

/// A prefix operator with its operand, or a primary (its own function: its frame is off the
/// stack while the loop of [`pratt`] recurses into tighter levels; R-M5-64's measurement).
fn operand(p: &mut Parser<'_>) -> Option<CompletedMarker> {
    let table = prec_table(p.ctx().id);
    // ## m5-t13: a restricted expression (PostgreSQL's `b_expr`) has no prefix `NOT`.
    let prefix_op = table
        .and_then(|t| peek_prefix(p, t))
        .filter(|_| !(p.restricted() && p.current() == K::WORD));
    match prefix_op {
        Some(op) => Some(prefix(p, op)),
        // ## m5-t13: PostgreSQL's primaries directly.
        None if is_pg(p) => pg::primary(p),
        None => atom::primary(p),
    }
}

/// The operand of a prefix form or a right-associative operator: one nesting level deeper, at
/// binding power `bp`; a missing operand is an empty slot. A restricted expression's operand is
/// restricted too (## m5-t13).
fn nested_operand(p: &mut Parser<'_>, bp: u8) {
    let restricted = p.restricted();
    if let Some(None) = p.nest(|p| {
        p.set_restricted(restricted);
        pratt(p, bp, None)
    }) {
        missing_expr(p);
    }
}

/// ## m5-t13: whether a restricted expression (PostgreSQL's `b_expr`) stops before `op`: it has
/// arithmetic, comparison and other operators, `::`, subscripts, field selection and `IS [NOT]
/// DISTINCT FROM`, nothing else.
fn restricted_out(p: &Parser<'_>, op: Op<'_>) -> bool {
    match op.form() {
        Form::Binary => p.current() == K::WORD && !p.at_kw(kw::OPERATOR),
        Form::Is => {
            let not = usize::from(p.nth_kw(1) == Some(kw::NOT));
            p.nth_kw(1 + not) != Some(kw::DISTINCT)
        }
        Form::Cast | Form::Subscript | Form::Field => false,
        _ => true,
    }
}

/// ## m5-t13: an expression read restricted (PostgreSQL's `b_expr`: `POSITION(a IN b)`'s
/// operands, `BETWEEN`'s lower bound), at binding power `bp`.
pub(crate) fn restricted_expr_bp(p: &mut Parser<'_>, bp: u8) -> Option<CompletedMarker> {
    let saved = p.restricted();
    p.set_restricted(true);
    let e = pratt(p, bp, None);
    p.set_restricted(saved);
    e
}

/// `PREFIX_EXPR { op Expr }` or MySQL `INTERVAL_EXPR { 'INTERVAL' Expr INTERVAL_UNIT }`.
fn prefix(p: &mut Parser<'_>, op: OpMatch<'_>) -> CompletedMarker {
    let m = p.start();
    if is_pg(p) && p.at_kw(kw::OPERATOR) {
        pg::operator_name(p); // ## m5-t13
    } else {
        p.bump(); // the operator
    }
    if op.row.form == Form::Interval {
        // ## m5-t20-fr2: MySQL/MariaDB read `INTERVAL expr unit` only as `+`/`-`'s right
        // operand, `DATE_ADD`'s interval argument, before `+`, or in a window frame bound.
        let allowed = p.take_interval_ok();
        nested_operand(p, 0);
        // `INTERVAL_UNIT { 'ident' ('TO' 'ident')? }`: `DAY`, `HOUR_MINUTE`, …
        if p.at(K::WORD) {
            let u = p.start();
            name_token(p, false);
            if p.at_kw(kw::TO) && p.nth(1) == K::WORD {
                p.bump();
                name_token(p, false);
            }
            u.complete(p, K::INTERVAL_UNIT);
        } else {
            p.error(E::ExpectedIdentifier);
        }
        crate::grammar::mysql::expr::check_interval_place(p, allowed);
        return m.complete(p, K::INTERVAL_EXPR);
    }
    nested_operand(p, op.row.bp());
    m.complete(p, K::PREFIX_EXPR)
}

/// The operator's tokens as a `BIN_OP` node.
fn bin_op(p: &mut Parser<'_>, tokens: usize) {
    // ## m5-t15: MySQL/MariaDB checks at the operator (`:=` after a non-variable, `MEMBER OF`);
    // here, off the recursive `pratt` frame (R-M5-64).
    crate::grammar::mysql::expr::check_bin_op(p, tokens);
    let m = p.start();
    if is_pg(p) && p.at_kw(kw::OPERATOR) {
        // ## m5-t13: `BIN_OP { OPERATOR_NAME }`.
        pg::operator_name(p);
    } else {
        for _ in 0..tokens {
            p.bump();
        }
    }
    m.complete(p, K::BIN_OP);
}

/// A run of one level's binary operators as one flat `BIN_EXPR` (R-M5-53), or one right-
/// associative operator with its nested right operand, or a quantified comparison
/// (`QUANTIFIED_EXPR { lhs BIN_OP ('ANY' | 'ALL' | 'SOME') '(' (SELECT_STMT | Expr) ')' }`).
fn binary<'t>(
    p: &mut Parser<'_>,
    t: &'t PrecTable,
    lhs: CompletedMarker,
    mut op: Op<'t>,
) -> CompletedMarker {
    let m = lhs.precede(p);
    if !p.restricted() && atom::quantifier_ahead(p, op.tokens()) {
        bin_op(p, op.tokens());
        p.bump(); // ANY | ALL | SOME
        atom::quantified_operand(p);
        return m.complete(p, K::QUANTIFIED_EXPR);
    }
    let rank = op.rank();
    let assoc = op.m.row.assoc;
    loop {
        bin_op(p, op.tokens());
        if assoc == Assoc::Right {
            nested_operand(p, op.bp());
            break;
        }
        if pratt(p, op.bp() + 1, None).is_none() {
            missing_expr(p);
        }
        match peek_infix(p, t) {
            Some(next)
                if next.form() == Form::Binary
                    && next.rank() == rank
                    && !atom::quantifier_ahead(p, next.tokens()) =>
            {
                if matches!(assoc, Assoc::NonAssoc | Assoc::None) {
                    p.error(E::NonAssocChain);
                }
                op = next;
            }
            _ => break,
        }
    }
    m.complete(p, K::BIN_EXPR)
}

/// Bumps the form's keyword(s), `NOT` first when negated.
fn form_tokens(p: &mut Parser<'_>, op: Op<'_>) {
    for _ in 0..op.tokens() {
        p.bump();
    }
}

/// An operand of a special form: an expression of a tighter level than the form, or the empty
/// slot.
fn tighter_operand(p: &mut Parser<'_>, op: Op<'_>) {
    if pratt(p, op.bp() + 1, None).is_none() {
        missing_expr(p);
    }
}

/// The form's last right operand at the row's `operand_bp` (## m5-t04b-fr1): one nest deeper
/// when it may hold the form's own level again (MySQL's `BETWEEN … AND predicate`, a right
/// recursion), else a plain tighter expression. When the operand is read tighter than the next
/// level (MySQL's `LIKE simple_expr`), an operator between the two levels after it is an error:
/// the server's grammar has no place for it (`a LIKE b + c`).
fn last_operand(p: &mut Parser<'_>, t: &PrecTable, op: Op<'_>) {
    let bp = op.m.row.operand_bp();
    if bp <= op.bp() {
        nested_operand(p, bp);
        return;
    }
    if pratt(p, bp, None).is_none() {
        missing_expr(p);
    }
    if bp > op.bp() + 1
        && peek_infix(p, t).is_some_and(|next| next.bp() > op.bp() && next.form() != Form::Escape)
    {
        p.error(E::UnexpectedToken);
    }
}

/// `BETWEEN_EXPR { Expr 'NOT'? 'BETWEEN' 'SYMMETRIC'? Expr 'AND' Expr }`.
fn between(p: &mut Parser<'_>, t: &PrecTable, lhs: CompletedMarker, op: Op<'_>) -> CompletedMarker {
    let m = lhs.precede(p);
    form_tokens(p, op);
    if crate::grammar::core::is_pg(p) && p.at_kw(kw::SYMMETRIC) {
        p.bump();
    }
    if is_pg(p) {
        // ## m5-t13: PostgreSQL's lower bound is a `b_expr`.
        if restricted_expr_bp(p, op.bp() + 1).is_none() {
            missing_expr(p);
        }
    } else {
        tighter_operand(p, op);
    }
    if p.expect_kw(kw::AND) {
        last_operand(p, t, op);
    } else {
        missing_expr(p);
    }
    m.complete(p, K::BETWEEN_EXPR)
}

/// `IN_EXPR { Expr 'NOT'? 'IN' ('(' (Expr (',' Expr)*)? ')' | SUBQUERY_EXPR) }`.
fn in_expr(p: &mut Parser<'_>, lhs: CompletedMarker, op: Op<'_>) -> CompletedMarker {
    let m = lhs.precede(p);
    form_tokens(p, op);
    atom::in_list(p);
    m.complete(p, K::IN_EXPR)
}

/// `LIKE_EXPR { Expr 'NOT'? ('LIKE' | …) Expr ('ESCAPE' Expr)? }`.
fn like(p: &mut Parser<'_>, t: &PrecTable, lhs: CompletedMarker, op: Op<'_>) -> CompletedMarker {
    let m = lhs.precede(p);
    let similar = p.nth_kw(usize::from(op.negated)) == Some(kw::SIMILAR);
    // ## m5-t20-fr2: MySQL/MariaDB's `REGEXP`/`RLIKE` take no `ESCAPE` (1064 on every line of
    // Task 20's differential; only `LIKE` has one).
    let no_escape = crate::grammar::core::is_mysql(p)
        && !p
            .nth_text(usize::from(op.negated))
            .eq_ignore_ascii_case("LIKE");
    form_tokens(p, op);
    // ## m5-t13: PostgreSQL `LIKE|ILIKE ANY|ALL|SOME (array or subquery)` (not `SIMILAR TO`,
    // and without `ESCAPE`).
    if is_pg(p)
        && (p.at_kw(kw::ANY) || p.at_kw(kw::ALL) || p.at_kw(kw::SOME))
        && p.nth(1) == K::L_PAREN
    {
        if similar {
            p.error(E::UnexpectedToken);
        }
        p.bump(); // ANY | ALL | SOME
        pg::like_quantified_operand(p);
        return m.complete(p, K::LIKE_EXPR);
    }
    last_operand(p, t, op);
    if p.at_kw(kw::ESCAPE) {
        if no_escape {
            p.error(E::UnexpectedToken);
        }
        p.bump();
        last_operand(p, t, op);
    }
    m.complete(p, K::LIKE_EXPR)
}

/// `IS_EXPR { Expr 'IS' 'NOT'? ('NULL' | 'TRUE' | 'FALSE' | 'UNKNOWN' | 'DISTINCT' 'FROM' Expr
/// | Expr) }` (`IS expr` on SQLite only); answers whether it ends with an expression.
fn is_expr(p: &mut Parser<'_>, lhs: CompletedMarker, op: Op<'_>) -> (CompletedMarker, bool) {
    let m = lhs.precede(p);
    p.bump(); // IS
    p.eat_kw(kw::NOT);
    // ## m5-t14c: PostgreSQL's `IS [NOT] JSON …`, `DOCUMENT`, `[form] NORMALIZED`.
    if is_pg(p) && pg::special_is_tail(p) {
        return (m.complete(p, K::IS_EXPR), false);
    }
    let sqlite = is_sqlite(p);
    let k = p.nth_kw(0);
    // By spelling: SQLite's keyword table has no `TRUE`/`FALSE`.
    let word = p.current_text();
    let closed = p.current() == K::WORD
        && (["NULL", "TRUE", "FALSE"]
            .iter()
            .any(|w| word.eq_ignore_ascii_case(w))
            || (word.eq_ignore_ascii_case("UNKNOWN") && !sqlite));
    let ends_with_operand = if closed {
        p.bump();
        false
    } else if k == Some(kw::DISTINCT) && p.nth_at_kw(1, kw::FROM) {
        // ## m5-t15: neither MySQL nor MariaDB has `IS [NOT] DISTINCT FROM`.
        crate::grammar::mysql::expr::no_is_distinct(p);
        p.bump();
        p.bump();
        tighter_operand(p, op);
        true
    } else if sqlite {
        tighter_operand(p, op);
        true
    } else {
        p.expect_kw(kw::NULL);
        false
    };
    (m.complete(p, K::IS_EXPR), ends_with_operand)
}

/// A flat run of postfix keywords (`x ISNULL ISNULL`; ## m5-t17: SQLite's two-word `NOT NULL`
/// is one postfix).
fn postfix_run(
    p: &mut Parser<'_>,
    lhs: CompletedMarker,
    kind: K,
    at: fn(&Parser<'_>) -> bool,
) -> CompletedMarker {
    let m = lhs.precede(p);
    while at(p) {
        if p.at_kw(kw::NOT) {
            p.bump();
        }
        p.bump();
    }
    m.complete(p, kind)
}

/// `COLLATE_EXPR { Expr 'COLLATE' QUALIFIED_NAME ('COLLATE' QUALIFIED_NAME)* }`, flat.
fn collate(p: &mut Parser<'_>, lhs: CompletedMarker) -> CompletedMarker {
    let m = lhs.precede(p);
    while p.at_kw(kw::COLLATE) {
        p.bump();
        if nth_is_name(p, 0) && is_pg(p) {
            // ## m5-t13-fr1 (review M2): PostgreSQL's collation is an `any_name` (a `ColId`
            // first: `COLLATE all` is an error).
            crate::grammar::pg::names::qualified_name(p, crate::grammar::pg::names::Pos::ColId);
        } else if is_sqlite(p) {
            // ## m5-t17-fr1: SQLite's collation is one `id` (`expr COLLATE ID|STRING`): `a
            // COLLATE FROM t` is an error, never a collation named `FROM`. ## m5-t16d: a string
            // names it too (`COLLATE 'nocase'`), the `COLLATE_EXPR`'s own token.
            if p.at(K::STRING) {
                p.bump();
            } else if crate::grammar::sqlite::nth_is_id(p, 0) {
                let q = p.start();
                crate::grammar::sqlite::nm_node(p, K::NAME_REF);
                q.complete(p, K::QUALIFIED_NAME);
            } else {
                p.error(E::ExpectedIdentifier);
                break;
            }
        } else if is_mysql(p) {
            // ## m5-t15: MySQL's collation is one name (`a COLLATE FROM t` is an error, never a
            // collation named `FROM`). ## m5-t16d: `collation_name: ident_or_text` on both
            // products, so a plain `'…'`/`"…"` string names it too (`a COLLATE 'utf8mb4_bin'`
            // reads on every MySQL and MariaDB line of Task 20's differential, CI run
            // 46968950308), the `COLLATE_EXPR`'s own token; an `N'…'`, introduced or hex string
            // is no `TEXT_STRING_sys` (an error). A column's or `SET NAMES`'s `COLLATE 'x'` is
            // not read yet (its `COLLATE_CONSTRAINT` holds a name: fail closed).
            if crate::grammar::mysql::expr::plain_string(p, 0) {
                p.bump();
            } else if !crate::grammar::mysql::expr::collation(p) {
                break;
            }
        } else if nth_is_name(p, 0) {
            qualified_name(p, false);
        } else {
            p.error(E::ExpectedIdentifier);
            break;
        }
    }
    m.complete(p, K::COLLATE_EXPR)
}

/// `CAST_EXPR { Expr '::' TYPE_REF ('::' TYPE_REF)* }`, flat.
fn cast(p: &mut Parser<'_>, lhs: CompletedMarker) -> CompletedMarker {
    let m = lhs.precede(p);
    while p.at(K::OP) && p.current_text() == "::" {
        p.bump();
        atom::type_ref(p);
    }
    m.complete(p, K::CAST_EXPR)
}

/// `INDEX_EXPR { Expr ('[' Expr? (':' Expr?)? ']')+ }`, flat; each subscript one nesting level.
fn subscript(p: &mut Parser<'_>, lhs: CompletedMarker) -> CompletedMarker {
    let m = lhs.precede(p);
    while p.at(K::L_BRACK) {
        let _ = p.nest(|p| {
            p.bump(); // [
            let colon = |p: &Parser<'_>| p.at(K::OP) && p.current_text() == ":";
            if is_pg(p) {
                // ## m5-t13: `a[]` is an error; `a[1:b]` lexes `:b` as a psql variable, which
                // has no place in a slice (an error: write `a[1 : b]`).
                if p.at(K::R_BRACK) {
                    p.error(E::ExpectedExpression);
                }
                pg_psql_variable_in_slice(p);
            }
            if !colon(p) && !p.at(K::R_BRACK) {
                expr_or_nothing(p);
            }
            if is_pg(p) {
                pg_psql_variable_in_slice(p);
            }
            if colon(p) {
                p.bump();
                if !p.at(K::R_BRACK) {
                    expr_or_nothing(p);
                }
            }
            if !p.eat(K::R_BRACK) {
                p.error(E::UnexpectedToken);
            }
        });
    }
    m.complete(p, K::INDEX_EXPR)
}

/// ## m5-t13: a psql variable (`:b`) where a slice's `:` would be: an error over the token.
fn pg_psql_variable_in_slice(p: &mut Parser<'_>) {
    if p.at(K::NAMED_PARAM) && p.current_text().starts_with(':') {
        p.err_and_bump(E::UnexpectedToken);
    }
}

fn expr_or_nothing(p: &mut Parser<'_>) {
    if expr(p).is_none() {
        p.error(E::ExpectedExpression);
    }
}

/// `AT_TIME_ZONE_EXPR { Expr 'AT' ('TIME' 'ZONE' Expr | 'LOCAL') }`.
fn at_time_zone(
    p: &mut Parser<'_>,
    lhs: CompletedMarker,
    op: Op<'_>,
    local: bool,
) -> CompletedMarker {
    let m = lhs.precede(p);
    p.bump(); // AT
    if local {
        p.bump();
    } else {
        p.bump(); // TIME
        p.bump(); // ZONE
        tighter_operand(p, op);
    }
    m.complete(p, K::AT_TIME_ZONE_EXPR)
}

/// `FIELD_EXPR { PAREN_EXPR '.' (NAME_REF | STAR) ('.' (NAME_REF | STAR))* }`, flat.
fn field(p: &mut Parser<'_>, lhs: CompletedMarker) -> CompletedMarker {
    let m = lhs.precede(p);
    while p.at(K::DOT) {
        p.bump();
        // ## m5-t14c-fr2: PostgreSQL's label is an `attr_name` (`ColLabel`: no lexer look-ahead
        // token, `(t).format json`) and `*` ends the indirection (`check_indirection`: "improper
        // use of *", `(a).*[1]`, `a[1].*.b`).
        if is_pg(p) {
            pg::field_label_checks(p);
        }
        atom::field_part(p);
    }
    m.complete(p, K::FIELD_EXPR)
}

#[cfg(test)]
mod op_words_tests {
    use sql_dialect::prec::prec_table;
    use sql_dialect::{DialectId, LexModes};

    use super::op_words;

    /// ## m5-t43-perf: the filter never refuses a word some spelling starts with (any case, any
    /// mode), so the table's answers are unchanged; and it refuses the common words after an
    /// operand, so they skip the table.
    #[test]
    fn the_operator_word_filter_refuses_only_non_operator_words() {
        for d in [
            DialectId::Postgres,
            DialectId::MySql,
            DialectId::MariaDb,
            DialectId::Sqlite,
        ] {
            let t = prec_table(d).unwrap();
            let f = op_words(d).unwrap();
            for op in t.rows.iter().flat_map(|r| &r.ops) {
                let first = op.split(' ').next().unwrap();
                for w in [
                    first.to_string(),
                    first.to_ascii_lowercase(),
                    first.to_ascii_uppercase(),
                ] {
                    assert!(f.may(&w), "{d:?}: {op:?}");
                }
            }
            let modes = LexModes::default_for(d);
            let mut refused = 0;
            for w in ["FROM", "then", "End", "WHEN", "else", "where", "x", "c12"] {
                if !f.may(w) {
                    refused += 1;
                    // A refused word is no operator: the table says so too.
                    assert!(!t.names_operator_word(w, modes), "{d:?} {w}");
                    assert!(t.infix(w, None, modes).is_none(), "{d:?} {w}");
                    assert!(t.prefix(w, None, modes).is_none(), "{d:?} {w}");
                }
            }
            assert!(refused >= 5, "{d:?}: only {refused} refused");
        }
    }
}
