//! The `sqlparser` reading of a statement view, moved here from `backend/interim.rs` by Task 23
//! (C2: a move, not a rewrite; `git diff --color-moved=zebra`): the parser set-up ([`parse`],
//! [`sql_dialect_for`]), the MySQL DML token rewrite ([`mysql_dml_as_parsed`]), the token-class
//! agreement check ([`agreement`]), the statement tables ([`table_for`]) and the deep walk
//! ([`Walk`] and its `impl Visitor`). The interim orchestration calls them from here, and
//! `crate::second_opinion::opinion` (R-M5-7) reads a view with them. A private backend module:
//! no `sqlparser` type leaves it (R-M3-54).

use std::fmt::{self, Write as _};
use std::ops::ControlFlow;
use std::sync::{Arc, OnceLock};

use serde::Deserialize;
use smallvec::SmallVec;
use sql_dialect::DialectId;
use sql_ident::{Ident, QualifiedName, ident_eq};
use sql_lexer::{Lexed, TokenKind};
use sql_text::{LineCol, LineIndex, TextRange, TextSize};
use sqlparser::ast::{
    Expr, FunctionArguments, ObjectName, ObjectNamePart, Query, Select, SetExpr, Statement,
    TableFactor, TableObject, TableWithJoins, Value, Visit, Visitor,
};
use sqlparser::dialect::{Dialect, MySqlDialect, SQLiteDialect};
use sqlparser::parser::{Parser, ParserError, ParserOptions};
use sqlparser::tokenizer::{Location, Token, TokenWithSpan, Tokenizer};

use super::prescan::{self, Acc};
use crate::classify::ClassifyCtx;
use crate::destructive::{CmpOp, DestructiveKind, DestructiveReason, Predicate};
use crate::effects::{EffectSet, RiskFlags};
use crate::reason::ReasonCode;
use crate::report::{BackendVersion, ObjectKind, ObjectRef, StmtKind};
use crate::second_opinion::SecondOpinion;

/// The parser this backend runs (R-M3-54), recorded in `SafetyReport.backends`.
pub(crate) const SQLPARSER: BackendVersion = BackendVersion {
    name: "sqlparser",
    version: "0.64.0",
};

/// `sqlparser`'s recursion limit (R-M3-54).
pub(crate) const RECURSION_LIMIT: usize = 50;

pub(crate) fn sql_dialect_for(d: DialectId) -> &'static dyn Dialect {
    static MYSQL: MySqlDialect = MySqlDialect {};
    static SQLITE: SQLiteDialect = SQLiteDialect {};
    match d {
        DialectId::Sqlite => &SQLITE,
        _ => &MYSQL,
    }
}

/// Strict parse of a view's tokens: no trailing commas, `;` between statements, recursion
/// limit 50.
pub(crate) fn parse(
    tokens: Vec<TokenWithSpan>,
    dialect: &dyn Dialect,
) -> Result<Vec<Statement>, ParserError> {
    let options = ParserOptions::new()
        .with_trailing_commas(false)
        .with_unescape(false);
    Parser::new(dialect)
        .with_recursion_limit(RECURSION_LIMIT)
        .with_options(options)
        .with_tokens_with_locations(tokens)
        .parse_statements()
}

// ## m3b-t26-prod-unlock (named exception, T26 carry MUST 1; fix round 1: A-C2, A-M1)
/// The MySQL/MariaDB `UPDATE`/`DELETE` forms `sqlparser` reads wrongly or not at all, as forms it
/// reads right with the same targets (spans stay the original tokens'):
/// - **Modifiers.** `UPDATE [LOW_PRIORITY] [IGNORE]` and `DELETE [LOW_PRIORITY] [QUICK]
///   [IGNORE]`, also after a `WITH` clause (fix round 1, A-C2): `sqlparser` reads a lone modifier
///   as the *table* (`UPDATE LOW_PRIORITY orders` writes "LOW_PRIORITY", alias `orders`), so a
///   production confirmation would ask to type the modifier while `orders` changes. They change
///   locking and error handling, never which tables are written: they are read as white space.
/// - **The comma form of a multi-table `UPDATE`** (`UPDATE a, b SET …`), which it does not
///   parse: every top-level comma between the `UPDATE` and its first top-level `SET` becomes
///   `CROSS JOIN` (the comma is an inner join without a condition to the server; MySQL's
///   `table_references`).
///
/// The second value marks, in order, each top-level join between the `UPDATE` and its `SET`:
/// `true` for one this rewrite made from a comma, `false` for one the user wrote (fix round 1,
/// A-M1: only the commas are no missing `ON`); empty when no comma was rewritten.
pub(crate) fn mysql_dml_as_parsed(
    mut tokens: Vec<TokenWithSpan>,
) -> (Vec<TokenWithSpan>, Vec<bool>) {
    use sqlparser::keywords::Keyword;
    use sqlparser::tokenizer::Whitespace;
    let code = |t: &Token| !matches!(t, Token::Whitespace(_));
    let is_kw = |t: &Token, k: Keyword| matches!(t, Token::Word(w) if w.keyword == k && w.quote_style.is_none());
    let is_word = |t: &Token, word: &str| matches!(t, Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(word));
    let Some(first) = tokens.iter().position(|t| code(&t.token)) else {
        return (tokens, Vec::new());
    };
    // Fix round 1 (A-C2): after `WITH … AS (…)[, …]` the statement's own keyword is the first
    // top-level one (the common table expressions' bodies sit in parentheses).
    let start = if is_kw(&tokens[first].token, Keyword::WITH) {
        let mut depth = 0usize;
        let mut found = None;
        for (i, t) in tokens.iter().enumerate().skip(first + 1) {
            match &t.token {
                Token::LParen => depth += 1,
                Token::RParen => depth = depth.saturating_sub(1),
                Token::SemiColon if depth == 0 => break,
                tok if depth == 0
                    && [
                        Keyword::UPDATE,
                        Keyword::DELETE,
                        Keyword::SELECT,
                        Keyword::INSERT,
                        Keyword::REPLACE,
                        Keyword::TABLE,
                        Keyword::VALUES,
                    ]
                    .iter()
                    .any(|k| is_kw(tok, *k)) =>
                {
                    found = Some(i);
                    break;
                }
                _ => {}
            }
        }
        match found {
            Some(i) => i,
            None => return (tokens, Vec::new()),
        }
    } else {
        first
    };
    let update = is_kw(&tokens[start].token, Keyword::UPDATE);
    let modifiers: &[&str] = if update {
        &["LOW_PRIORITY", "IGNORE"]
    } else if is_kw(&tokens[start].token, Keyword::DELETE) {
        &["LOW_PRIORITY", "QUICK", "IGNORE"]
    } else {
        return (tokens, Vec::new());
    };
    // The modifiers right after the keyword, in any order MySQL accepts them, each once.
    let mut i = start + 1;
    loop {
        while i < tokens.len() && !code(&tokens[i].token) {
            i += 1;
        }
        if i < tokens.len() && modifiers.iter().any(|m| is_word(&tokens[i].token, m)) {
            tokens[i].token = Token::Whitespace(Whitespace::Space);
            i += 1;
        } else {
            break;
        }
    }
    if !update {
        return (tokens, Vec::new());
    }
    let mut depth = 0usize;
    let mut commas = Vec::new();
    let mut joins = Vec::new();
    let mut set = false;
    for (i, t) in tokens.iter().enumerate().skip(start + 1) {
        match &t.token {
            Token::LParen => depth += 1,
            Token::RParen => depth = depth.saturating_sub(1),
            Token::SemiColon if depth == 0 => break,
            Token::Comma if depth == 0 => {
                commas.push(i);
                joins.push(true);
            }
            tok if depth == 0 && is_kw(tok, Keyword::SET) => {
                set = true;
                break;
            }
            tok if depth == 0 && (is_word(tok, "JOIN") || is_word(tok, "STRAIGHT_JOIN")) => {
                joins.push(false);
            }
            _ => {}
        }
    }
    if !set || commas.is_empty() {
        return (tokens, Vec::new());
    }
    let mut out = Vec::with_capacity(tokens.len() + 3 * commas.len());
    for (i, t) in tokens.into_iter().enumerate() {
        if commas.contains(&i) {
            let span = t.span;
            for token in [
                Token::Whitespace(Whitespace::Space),
                Token::make_keyword("CROSS"),
                Token::Whitespace(Whitespace::Space),
                Token::make_keyword("JOIN"),
            ] {
                out.push(TokenWithSpan { token, span });
            }
        } else {
            out.push(t);
        }
    }
    (out, joins)
}

// ---------------------------------------------------------------------------------------------
// Token agreement

const UNSET: u8 = 0;
const TRIVIA: u8 = 1;
const CODE: u8 = 2;
const QUOTED: u8 = 3;

/// Marks `classes[a..b]` for one token: trivia, code, or quoted from its first quote byte on
/// (a prefix such as `x`, `N`, `_utf8mb4` or `@` stays code). Returns the quoted extent.
fn mark(classes: &mut [u8], text: &str, a: usize, b: usize, class: u8) -> Option<(usize, usize)> {
    let b = b.min(classes.len());
    if a >= b {
        return None;
    }
    if class != QUOTED {
        classes[a..b].fill(class);
        return None;
    }
    let q = text[a..b]
        .bytes()
        .position(|c| matches!(c, b'\'' | b'"' | b'`' | b'[' | b'$'))
        .map(|p| a + p);
    match q {
        Some(q) => {
            classes[a..q].fill(CODE);
            classes[q..b].fill(QUOTED);
            Some((q, b))
        }
        None => {
            classes[a..b].fill(CODE);
            None
        }
    }
}

fn our_class(k: TokenKind, text: &str) -> u8 {
    match k {
        TokenKind::Whitespace
        | TokenKind::Newline
        | TokenKind::LineComment
        | TokenKind::BlockComment
        | TokenKind::HintComment => TRIVIA,
        TokenKind::String
        | TokenKind::BitString
        | TokenKind::HexString
        | TokenKind::QuotedIdent
        | TokenKind::UnicodeQuotedIdent
        | TokenKind::DollarString => QUOTED,
        TokenKind::UserVar | TokenKind::SystemVar
            if text.bytes().any(|c| matches!(c, b'\'' | b'"' | b'`')) =>
        {
            QUOTED
        }
        _ => CODE,
    }
}

fn their_class(t: &Token) -> u8 {
    match t {
        Token::Whitespace(_) => TRIVIA,
        Token::Word(w) if w.quote_style.is_some() => QUOTED,
        Token::SingleQuotedString(_)
        | Token::DoubleQuotedString(_)
        | Token::TripleSingleQuotedString(_)
        | Token::TripleDoubleQuotedString(_)
        | Token::DollarQuotedString(_)
        | Token::SingleQuotedByteStringLiteral(_)
        | Token::DoubleQuotedByteStringLiteral(_)
        | Token::TripleSingleQuotedByteStringLiteral(_)
        | Token::TripleDoubleQuotedByteStringLiteral(_)
        | Token::SingleQuotedRawStringLiteral(_)
        | Token::DoubleQuotedRawStringLiteral(_)
        | Token::TripleSingleQuotedRawStringLiteral(_)
        | Token::TripleDoubleQuotedRawStringLiteral(_)
        | Token::NationalStringLiteral(_)
        | Token::QuoteDelimitedStringLiteral(_)
        | Token::NationalQuoteDelimitedStringLiteral(_)
        | Token::EscapedStringLiteral(_)
        | Token::UnicodeStringLiteral(_)
        | Token::HexStringLiteral(_) => QUOTED,
        _ => CODE,
    }
}

/// Whether our lexer and `sqlparser`'s tokenizer read `view` alike: the same class (trivia,
/// code, quoted) for every byte and the same extent for every quoted token. Code tokens may
/// split differently (`@v` vs `@` `v`): the parse reads its own; what may not differ is where a
/// string, identifier or comment starts and ends (the differential that hides code, `alg/13`
/// M3/M15).
pub(crate) fn agreement(
    view: &str,
    lexed: &Lexed,
    tokens: &[TokenWithSpan],
) -> Result<(), ReasonCode> {
    let n = view.len();
    // `sqlparser` counts only `\n` as a line break; `LineIndex` also counts a lone `\r`.
    let b = view.as_bytes();
    if (0..n).any(|i| b[i] == b'\r' && b.get(i + 1) != Some(&b'\n')) {
        return Err(ReasonCode::ParserDisagreement);
    }
    let mut ours = vec![UNSET; n];
    let mut ours_q = Vec::new();
    for i in 0..lexed.len() {
        let r = lexed.range(i);
        let (a, e) = (usize::from(r.start()), usize::from(r.end()));
        let class = our_class(lexed.kind(i), &view[a..e]);
        ours_q.extend(mark(&mut ours, view, a, e, class));
    }
    let index = LineIndex::new(view);
    let mut map = PosMap::new(view, &index);
    let mut theirs = vec![UNSET; n];
    let mut theirs_q = Vec::new();
    for tok in tokens {
        if tok.token == Token::EOF {
            continue;
        }
        let a = map
            .at(tok.span.start)
            .ok_or(ReasonCode::ParserDisagreement)?;
        let e = map.at(tok.span.end).ok_or(ReasonCode::ParserDisagreement)?;
        if e < a {
            return Err(ReasonCode::ParserDisagreement);
        }
        // `0x0A` is a hex literal without a quote: `mark` makes it code, as ours says.
        theirs_q.extend(mark(&mut theirs, view, a, e, their_class(&tok.token)));
    }
    if ours == theirs && ours_q == theirs_q {
        Ok(())
    } else {
        Err(ReasonCode::ParserDisagreement)
    }
}

/// Maps `sqlparser` locations (1-based line, 1-based character column) to byte offsets,
/// through the view's [`LineIndex`] for line starts. Linear over a forward sequence.
struct PosMap<'a> {
    text: &'a str,
    index: &'a LineIndex,
    line: u64,
    col: u64,
    byte: usize,
}

impl<'a> PosMap<'a> {
    fn new(text: &'a str, index: &'a LineIndex) -> Self {
        PosMap {
            text,
            index,
            line: 1,
            col: 1,
            byte: 0,
        }
    }

    fn at(&mut self, loc: Location) -> Option<usize> {
        if loc.line == 0 || loc.column == 0 {
            return None;
        }
        if loc.line != self.line || loc.column < self.col {
            let line = u32::try_from(loc.line - 1).ok()?;
            let start = self.index.offset(LineCol { line, col: 0 })?;
            self.line = loc.line;
            self.col = 1;
            self.byte = usize::from(start);
        }
        while self.col < loc.column {
            let c = self.text.get(self.byte..)?.chars().next()?;
            if c == '\n' {
                return None;
            }
            self.byte += c.len_utf8();
            self.col += 1;
        }
        Some(self.byte)
    }
}

// ---------------------------------------------------------------------------------------------
// The statement tables

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TableFile {
    version: u32,
    rows: Vec<RowFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RowFile {
    variant: String,
    kind: String,
    effects: Vec<String>,
    #[serde(default)]
    reasons: Vec<String>,
    #[serde(default)]
    flags: Vec<String>,
}

/// One statement table row, resolved.
#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub(crate) kind: StmtKind,
    pub(crate) effects: EffectSet,
    pub(crate) reasons: Vec<ReasonCode>,
    pub(crate) flags: RiskFlags,
}

pub(crate) type Table = Vec<(String, Row)>;

const MYSQL_TABLE: &str = include_str!("../../data/mysql/statements.toml");
const SQLITE_TABLE: &str = include_str!("../../data/sqlite/statements.toml");

fn kind_named(name: &str) -> Option<StmtKind> {
    use StmtKind as K;
    Some(match name {
        "Select" => K::Select,
        "Values" => K::Values,
        "Table" => K::Table,
        "Insert" => K::Insert,
        "Update" => K::Update,
        "Delete" => K::Delete,
        "Merge" => K::Merge,
        "Copy" => K::Copy,
        "Call" => K::Call,
        "Do" => K::Do,
        "Explain" => K::Explain { analyze: false },
        "CreateTable" => K::CreateTable,
        "CreateOther" => K::CreateOther,
        "Alter" => K::Alter,
        "Drop" => K::Drop,
        // ## m3c-p2-07 (fix round 2, M5)
        "DropOwned" => K::DropOwned,
        "Truncate" => K::Truncate,
        "Grant" => K::Grant,
        "Revoke" => K::Revoke,
        "Set" => K::Set,
        "Show" => K::Show,
        "Begin" => K::Begin,
        "Commit" => K::Commit,
        "Rollback" => K::Rollback,
        "Savepoint" => K::Savepoint,
        "Lock" => K::Lock,
        "Prepare" => K::Prepare,
        "Execute" => K::Execute,
        "Listen" => K::Listen,
        "Notify" => K::Notify,
        "Use" => K::Use,
        "Pragma" => K::Pragma,
        "Other" => K::Other,
        _ => return None,
    })
}

fn code_named(name: &str) -> Option<ReasonCode> {
    ReasonCode::ALL
        .into_iter()
        .find(|c| format!("{c:?}") == name)
}

/// Parses one statement table; an error names the first bad entry.
pub(crate) fn load_table(src: &str) -> Result<Table, String> {
    let file: TableFile = toml::from_str(src).map_err(|e| e.to_string())?;
    if file.version != 1 {
        return Err(format!("version {}", file.version));
    }
    let mut out = Vec::with_capacity(file.rows.len());
    for r in file.rows {
        let kind = kind_named(&r.kind).ok_or_else(|| format!("kind {}", r.kind))?;
        let mut effects = EffectSet::empty();
        for e in &r.effects {
            effects |= EffectSet::from_name(e).ok_or_else(|| format!("effect {e}"))?;
        }
        if effects.is_empty() {
            return Err(format!("{}: no effect", r.variant));
        }
        let mut flags = RiskFlags::empty();
        for f in &r.flags {
            flags |= RiskFlags::from_name(f).ok_or_else(|| format!("flag {f}"))?;
        }
        let reasons = r
            .reasons
            .iter()
            .map(|c| code_named(c).ok_or_else(|| format!("reason {c}")))
            .collect::<Result<Vec<_>, _>>()?;
        if out.iter().any(|(v, _): &(String, Row)| *v == r.variant) {
            return Err(format!("{} twice", r.variant));
        }
        out.push((
            r.variant,
            Row {
                kind,
                effects,
                reasons,
                flags,
            },
        ));
    }
    Ok(out)
}

/// The statement table for `d` (MySQL's serves MariaDB); `Err` when it does not load (every
/// statement is then `UNKNOWN`).
pub(crate) fn table_for(d: DialectId) -> Result<&'static Table, &'static str> {
    static MYSQL: OnceLock<Result<Table, String>> = OnceLock::new();
    static SQLITE: OnceLock<Result<Table, String>> = OnceLock::new();
    let cell = match d {
        DialectId::Sqlite => SQLITE.get_or_init(|| load_table(SQLITE_TABLE)),
        _ => MYSQL.get_or_init(|| load_table(MYSQL_TABLE)),
    };
    cell.as_ref().map_err(String::as_str)
}

// ## m3b-t15-gate (named exception, T15 fix round 1, I3)
/// The object kind a `DROP`'s `ObjectType` (by its variant name) names; anything else is
/// `Other`.
fn drop_object_kind(variant: &str) -> ObjectKind {
    match variant {
        "Table" | "ForeignTable" => ObjectKind::Table,
        "View" | "MaterializedView" => ObjectKind::View,
        "Schema" => ObjectKind::Schema,
        "Database" => ObjectKind::Database,
        "Role" | "User" | "Group" => ObjectKind::Role,
        "Sequence" => ObjectKind::Sequence,
        _ => ObjectKind::Other,
    }
}

/// The variant's name as `Debug` prints it (`Query`, `ShowVariable`, …), without formatting the
/// rest of the value.
fn variant_name<T: fmt::Debug>(v: &T) -> String {
    struct Head(String, bool);
    impl fmt::Write for Head {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            for c in s.chars() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    self.0.push(c);
                } else {
                    self.1 = true;
                    return Err(fmt::Error);
                }
            }
            Ok(())
        }
    }
    let mut h = Head(String::new(), false);
    let _ = write!(h, "{v:?}");
    h.0
}

// ---------------------------------------------------------------------------------------------
// The walk

pub(crate) struct Walk<'c, 'a> {
    ctx: &'c ClassifyCtx,
    range: Option<TextRange>,
    acc: &'a mut Acc,
    top: Option<StmtKind>,
    /// Inside a plain `EXPLAIN` (its inner statement does not run: no destructive pattern).
    plain_explain: u32,
    // ## m3b-t26-prod-unlock (named exception, T26 carry MUST 1)
    /// The view was the comma form of a multi-table `UPDATE`, read with `CROSS JOIN`s
    /// ([`mysql_dml_as_parsed`]): per top-level join of the `UPDATE`, in order, whether it is one
    /// of the user's commas (not a join that forgot its `ON`, as the comma form of a multi-table
    /// `DELETE` is not one either). Fix round 1 (A-M1): only those joins, never an explicit
    /// `CROSS JOIN` beside them.
    pub(crate) comma_joins: Vec<bool>,
    // ## m3c-p2-07 (fix round 3, controller ruling)
    /// The view and its line index: where each destructive target is written.
    pub(crate) view: Option<(&'a str, LineIndex)>,
}

impl<'c, 'a> Walk<'c, 'a> {
    pub(crate) fn new(ctx: &'c ClassifyCtx, range: Option<TextRange>, acc: &'a mut Acc) -> Self {
        Walk {
            ctx,
            range,
            acc,
            top: None,
            plain_explain: 0,
            comma_joins: Vec::new(),
            view: None,
        }
    }

    // ## m3c-p2-07 (fix round 3, controller ruling)
    /// Where `n` is written in the view: its first part's start to its last part's end, from
    /// `sqlparser`'s own spans for this occurrence (`None` when it gave none).
    fn name_range(&self, n: &ObjectName) -> Option<TextRange> {
        let (view, index) = self.view.as_ref()?;
        let idents =
            n.0.iter()
                .map(|p| match p {
                    ObjectNamePart::Identifier(i) => Some(i),
                    ObjectNamePart::Function(_) => None,
                })
                .collect::<Option<Vec<_>>>()?;
        let mut map = PosMap::new(view, index);
        let start = map.at(idents.first()?.span.start)?;
        let end = map.at(idents.last()?.span.end)?;
        let size = |b: usize| u32::try_from(b).ok().map(TextSize::from);
        (start < end).then_some(TextRange::new(size(start)?, size(end)?))
    }

    fn destructive(&mut self, kind: DestructiveKind, target: Option<&ObjectName>) {
        self.destructive_of(kind, target, ObjectKind::Table);
    }

    // ## m3b-t15-gate (named exception, T15 fix round 1, I3): a destructive target carries the
    // kind of object it names (`DROP DATABASE d` → `Database`), so the gate asks for the typed
    // name on MySQL and MariaDB as it does on PostgreSQL.
    fn destructive_of(
        &mut self,
        kind: DestructiveKind,
        target: Option<&ObjectName>,
        object: ObjectKind,
    ) {
        if self.plain_explain > 0 {
            return;
        }
        let Some(range) = self.range else {
            return;
        };
        // ## m3c-p2-07 (fix round 3): the target's own position, else the statement's.
        let range = target.and_then(|n| self.name_range(n)).unwrap_or(range);
        let target = target
            .and_then(qualified)
            .map(|name| ObjectRef { name, kind: object });
        self.acc.destructive.push(DestructiveReason {
            kind,
            range,
            target,
        });
    }

    fn write_target(&mut self, name: &ObjectName) {
        if let Some(name) = qualified(name) {
            self.acc.touched.writes.push(ObjectRef {
                name,
                kind: ObjectKind::Table,
            });
        }
    }

    fn call(&mut self, name: &ObjectName, arity: Option<u16>) {
        match qualified(name) {
            Some(q) => prescan::assess_call(&q, self.range, arity, self.ctx, false, self.acc),
            // A computed name (`IDENTIFIER(…)`): nothing is known.
            None => self.acc.doubt(ReasonCode::FnUnknown, self.range),
        }
    }

    fn statement(&mut self, s: &Statement) {
        let name = variant_name(s);
        let row = match table_for(self.ctx.dialect.id) {
            Ok(t) => t.iter().find(|(v, _)| *v == name).map(|(_, r)| r.clone()),
            Err(_) => None,
        };
        let Some(row) = row else {
            if self.top.is_none() {
                self.top = Some(StmtKind::Other);
                self.acc.kind = self.acc.kind.or(Some(StmtKind::Other));
            }
            self.acc.doubt(ReasonCode::EffectsUnknown, self.range);
            return;
        };
        let mut kind = row.kind;
        let mut effects = row.effects;
        let nested = self.top.is_some();
        match s {
            Statement::Insert(i) => {
                if let TableObject::TableName(n) = &i.table {
                    self.write_target(n);
                }
            }
            Statement::Update(u) => {
                // ## m3b-t26-prod-unlock (named exception, T26 carry MUST 1): every table a
                // `SET` target names is a target of the unbounded patterns and a write, so a
                // joined `UPDATE a JOIN b … SET b.y = 2` asks for `b` (the table that changes),
                // never the first table; more than one is several targets (the gate denies them
                // on production, as a multi-table `DELETE`).
                // Fix round 1 (A-C1, B-C1): through nested joins and aliases; a target that
                // can't be resolved to a table is a doubt (denied on production).
                let targets = match update_targets(u, self.ctx.dialect.id) {
                    Ok(t) => t,
                    Err(()) => {
                        self.acc.doubt(ReasonCode::TooComplex, self.range);
                        Vec::new()
                    }
                };
                let no_order = u.order_by.is_empty();
                let mut names = qualifier_names(std::slice::from_ref(&u.table));
                if let Some(
                    sqlparser::ast::UpdateTableFromKind::BeforeSet(f)
                    | sqlparser::ast::UpdateTableFromKind::AfterSet(f),
                ) = &u.from
                {
                    names.extend(qualifier_names(f));
                }
                if targets.is_empty() {
                    self.unbounded(u.selection.as_ref(), &u.limit, no_order, None, &names);
                }
                for t in &targets {
                    self.unbounded(u.selection.as_ref(), &u.limit, no_order, Some(t), &names);
                }
                let synthesized = std::mem::take(&mut self.comma_joins);
                if join_without_on(std::slice::from_ref(&u.table), &synthesized) {
                    self.joined_without_on(&targets);
                }
                for t in &targets {
                    self.write_target(t);
                }
            }
            Statement::Delete(d) => {
                let from = match &d.from {
                    sqlparser::ast::FromTable::WithFromKeyword(v)
                    | sqlparser::ast::FromTable::WithoutKeyword(v) => v.as_slice(),
                };
                // ## m3b-t28-matrix (named exception, T28 fix round 1 finding): a MySQL
                // multi-table `DELETE a, b FROM …` deletes from every listed table, so each one
                // is a target of its patterns: typing one name must never approve another (the
                // gate then denies the several targets on production).
                // `DELETE a, b FROM …` lists them before `FROM`; `DELETE FROM a, b USING …` (and
                // the single-table form) in `FROM`.
                // ## m3b-t26-prod-unlock (fix round 1, B-C1, A-C1): a listed name is resolved
                // through the relations' aliases (`DELETE x FROM t AS x` deletes from `t`) and
                // nested joins; the relations are `FROM`'s, or `USING`'s when the list is in
                // `FROM`. A name that resolves to no table is a doubt (denied on production).
                let (targets, relations) = match delete_targets(d, from, self.ctx.dialect.id) {
                    Ok(found) => found,
                    Err(relations) => {
                        self.acc.doubt(ReasonCode::TooComplex, self.range);
                        (Vec::new(), relations)
                    }
                };
                let mut names = qualifier_names(from);
                if let Some(using) = &d.using {
                    names.extend(qualifier_names(using));
                }
                if targets.is_empty() {
                    self.unbounded(
                        d.selection.as_ref(),
                        &d.limit,
                        d.order_by.is_empty(),
                        None,
                        &names,
                    );
                }
                for t in &targets {
                    self.unbounded(
                        d.selection.as_ref(),
                        &d.limit,
                        d.order_by.is_empty(),
                        Some(t),
                        &names,
                    );
                }
                if join_without_on(relations, &[]) {
                    self.joined_without_on(&targets);
                }
                for t in &targets {
                    self.write_target(t);
                }
            }
            Statement::Drop {
                object_type,
                cascade,
                names,
                ..
            } => {
                let variant = variant_name(object_type);
                if matches!(variant.as_str(), "User" | "Role") {
                    effects |= EffectSet::PRIVILEGE;
                }
                // ## m3b-t15-gate (named exception, T15 fix round 1, I3)
                let object = drop_object_kind(&variant);
                for n in names {
                    let kind = DestructiveKind::Drop { cascade: *cascade };
                    self.destructive_of(kind, Some(n), object);
                    self.write_target(n);
                }
            }
            Statement::DropFunction(_)
            | Statement::DropProcedure { .. }
            | Statement::DropTrigger(_) => {
                self.destructive(DestructiveKind::Drop { cascade: false }, None);
            }
            Statement::Truncate(t) => {
                for n in &t.table_names {
                    self.destructive(DestructiveKind::Truncate, Some(&n.name));
                    self.write_target(&n.name);
                }
            }
            Statement::AlterTable(a) => {
                for op in &a.operations {
                    let k = match variant_name(op).as_str() {
                        "DropColumn" => Some(DestructiveKind::DropColumn),
                        "DropConstraint" | "DropPrimaryKey" | "DropForeignKey" | "DropIndex" => {
                            Some(DestructiveKind::DropConstraint)
                        }
                        "ChangeColumn" | "ModifyColumn" => Some(DestructiveKind::AlterType),
                        "AlterColumn" if format!("{op:?}").contains("SetDataType") => {
                            Some(DestructiveKind::AlterType)
                        }
                        "DropPartitions" => Some(DestructiveKind::Drop { cascade: false }),
                        _ => None,
                    };
                    if let Some(k) = k {
                        self.destructive(k, Some(&a.name));
                    }
                }
                self.write_target(&a.name);
            }
            Statement::CreateTable(ct) => {
                if ct.temporary {
                    effects = EffectSet::DDL_TEMP | EffectSet::WRITE_TEMP;
                }
                if ct.query.is_some() {
                    effects |= if ct.temporary {
                        EffectSet::WRITE_TEMP
                    } else {
                        EffectSet::WRITE_DATA
                    };
                }
            }
            Statement::Explain {
                analyze, options, ..
            } => {
                let analyze = *analyze
                    || options.iter().flatten().any(|o| {
                        o.name.value.eq_ignore_ascii_case("ANALYZE")
                            || o.name.value.eq_ignore_ascii_case("ANALYSE")
                    });
                kind = StmtKind::Explain { analyze };
                if analyze {
                    self.acc.flags |= RiskFlags::EXPLAIN_ANALYZE;
                    self.acc
                        .reason(ReasonCode::ExplainAnalyze, self.range, None);
                } else {
                    self.plain_explain += 1;
                }
            }
            Statement::Call(f) => {
                // A procedure is never a builtin function (fix round 1, M1): its denial is
                // read from the deny list, and its body is always unknown.
                match qualified(&f.name) {
                    Some(q) => {
                        prescan::assess_call(&q, self.range, None, self.ctx, true, self.acc);
                        self.acc.doubt(ReasonCode::FnUnknown, self.range);
                        if let Some(r) = self.acc.reasons.last_mut() {
                            r.arg = Some(prescan::shown(&q));
                        }
                        self.acc.touched.calls.push(ObjectRef {
                            name: q,
                            kind: ObjectKind::Function,
                        });
                    }
                    None => self.acc.doubt(ReasonCode::FnUnknown, self.range),
                }
            }
            // `WITH … DELETE` is a DELETE (fix round 1, M5): the kind of a query whose body is
            // a data change is that change's.
            Statement::Query(q) => {
                if let SetExpr::Insert(inner)
                | SetExpr::Update(inner)
                | SetExpr::Delete(inner)
                | SetExpr::Merge(inner) = &*q.body
                    && let Ok(t) = table_for(self.ctx.dialect.id)
                    && let Some((_, r)) = t.iter().find(|(v, _)| *v == variant_name(inner))
                {
                    kind = r.kind;
                }
            }
            _ => {}
        }
        if nested
            && matches!(
                kind,
                StmtKind::Insert | StmtKind::Update | StmtKind::Delete | StmtKind::Merge
            )
            && self.top == Some(StmtKind::Select)
        {
            self.acc
                .reason(ReasonCode::DataModifyingCte, self.range, None);
        }
        if self.top.is_none() {
            self.top = Some(kind);
            if self.acc.kind.is_none() || self.acc.kind == Some(StmtKind::Set) {
                self.acc.kind = Some(kind);
            }
        }
        self.acc.effects |= effects;
        self.acc.flags |= row.flags;
        for code in row.reasons {
            if effects.contains(EffectSet::UNKNOWN) {
                self.acc.doubt(code, self.range);
            } else {
                self.acc.reason(code, self.range, None);
            }
        }
    }

    /// `UPDATE`/`DELETE` without a bounding `WHERE` (SAFE-07).
    /// ## m3b-t26-prod-unlock (fix round 2, A R1-m1): `names` are what a column of the
    /// statement's tables may be qualified with; a `WHERE` that reads none of their columns
    /// counts as keeping every row (fail closed).
    fn unbounded(
        &mut self,
        selection: Option<&Expr>,
        limit: &Option<Expr>,
        no_order: bool,
        target: Option<&ObjectName>,
        names: &[String],
    ) {
        let ansi = self.ctx.dialect.modes.ansi_quotes;
        match selection {
            None => self.destructive(DestructiveKind::NoWhere, target),
            Some(e)
                if always_true(e, ansi, self.ctx.dialect.modes.pipes_as_concat)
                    || !reads_statement_columns(e, names, ansi) =>
            {
                self.destructive(DestructiveKind::AlwaysTrue, target)
            }
            Some(_) => {}
        }
        if limit.is_some() && no_order {
            self.destructive(DestructiveKind::UpdateLimitNoOrder, target);
        }
    }

    // ## m3c-p2-07 (fix round 3, controller ruling)
    /// A join without a condition lets every row of each written table change: one pattern per
    /// target, at that target's own position (none: one pattern without a target).
    fn joined_without_on(&mut self, targets: &[ObjectName]) {
        if targets.is_empty() {
            self.destructive(DestructiveKind::JoinWithoutOn, None);
        }
        for t in targets {
            self.destructive(DestructiveKind::JoinWithoutOn, Some(t));
        }
    }
}

/// Whether an `UPDATE`/`DELETE` target list has a join without a condition (SAFE-07).
/// ## m3b-t26-prod-unlock (named exception; fix round 1, A-C1, A-M1): through nested joins;
/// `synthesized` marks the top-level joins the comma rewrite made (never a missing `ON`).
fn join_without_on(tables: &[TableWithJoins], synthesized: &[bool]) -> bool {
    tables.iter().any(|t| {
        let nested = |f: &TableFactor| match f {
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => join_without_on(std::slice::from_ref(table_with_joins), &[]),
            _ => false,
        };
        // The markers count the top-level joins; when they do not, none is skipped.
        let marked = synthesized.len() == t.joins.len();
        nested(&t.relation)
            || t.joins.iter().enumerate().any(|(i, j)| {
                let op = format!("{:?}", j.join_operator);
                let skipped = marked && synthesized[i] && op.starts_with("CrossJoin");
                nested(&j.relation)
                    || (!skipped && (op.starts_with("CrossJoin") || op.ends_with("(None)")))
            })
    })
}

impl Visitor for Walk<'_, '_> {
    type Break = ();

    fn pre_visit_statement(&mut self, s: &Statement) -> ControlFlow<()> {
        self.statement(s);
        ControlFlow::Continue(())
    }

    fn post_visit_statement(&mut self, s: &Statement) -> ControlFlow<()> {
        if let Statement::Explain {
            analyze, options, ..
        } = s
        {
            let analyze = *analyze
                || options.iter().flatten().any(|o| {
                    o.name.value.eq_ignore_ascii_case("ANALYZE")
                        || o.name.value.eq_ignore_ascii_case("ANALYSE")
                });
            if !analyze {
                self.plain_explain = self.plain_explain.saturating_sub(1);
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        if !q.locks.is_empty() {
            self.acc.effects |= EffectSet::LOCK_ROW;
            self.acc.reason(ReasonCode::LockingClause, self.range, None);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, s: &Select) -> ControlFlow<()> {
        if let Some(into) = &s.into {
            let vars = !into.targets.is_empty()
                && into.targets.iter().all(|t| match t {
                    Expr::Identifier(i) => i.value.starts_with('@'),
                    _ => false,
                });
            if vars {
                self.acc.effects |= EffectSet::SESSION_STATE;
                self.acc.reason(ReasonCode::SessionState, self.range, None);
            } else {
                self.acc.effects |= EffectSet::DDL | EffectSet::WRITE_DATA;
                self.acc.reason(ReasonCode::SchemaChange, self.range, None);
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        if let Expr::Function(f) = e {
            let arity = match &f.args {
                FunctionArguments::List(l) => u16::try_from(l.args.len()).ok(),
                FunctionArguments::None => Some(0),
                FunctionArguments::Subquery(_) => None,
            };
            self.call(&f.name, arity);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, t: &TableFactor) -> ControlFlow<()> {
        match t {
            TableFactor::Table {
                name,
                args: Some(args),
                ..
            } => self.call(name, u16::try_from(args.args.len()).ok()),
            TableFactor::Function { name, args, .. } => {
                self.call(name, u16::try_from(args.len()).ok())
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_relation(&mut self, n: &ObjectName) -> ControlFlow<()> {
        if let Some(name) = qualified(n) {
            self.acc.touched.reads.push(ObjectRef {
                name,
                kind: ObjectKind::Table,
            });
        }
        ControlFlow::Continue(())
    }
}

/// `n` as a [`QualifiedName`]; `None` for a computed part.
fn qualified(n: &ObjectName) -> Option<QualifiedName> {
    let mut parts: SmallVec<[Ident; 3]> = SmallVec::new();
    for p in &n.0 {
        match p {
            ObjectNamePart::Identifier(i) => parts.push(Ident {
                // ## m3c-p2-07 (fix round 4, S3): a doubled closing quote is one quote, as the
                // server reads it (the tokenizer runs with unescaping off).
                text: match i.quote_style {
                    Some(q @ ('"' | '`')) => {
                        Arc::from(i.value.replace(&format!("{q}{q}"), &q.to_string()))
                    }
                    _ => Arc::from(i.value.as_str()),
                },
                quoted: i.quote_style.is_some(),
            }),
            ObjectNamePart::Function(_) => return None,
        }
    }
    (!parts.is_empty()).then_some(QualifiedName { parts })
}

// ## m3b-t26-prod-unlock (named exception, T26 carry MUST 1; fix round 1: A-C1, B-C1)
/// A base table of a `table_references` list and its alias.
type Listed<'t> = (&'t ObjectName, Option<&'t sqlparser::ast::Ident>);

/// Every base table of `tables`, through parenthesised (nested) joins, with its alias.
fn base_tables<'t>(tables: &'t [TableWithJoins]) -> Vec<Listed<'t>> {
    fn factor<'t>(f: &'t TableFactor, out: &mut Vec<Listed<'t>>) {
        match f {
            TableFactor::Table { name, alias, .. } => {
                out.push((name, alias.as_ref().map(|a| &a.name)));
            }
            TableFactor::NestedJoin {
                table_with_joins, ..
            } => join(table_with_joins, out),
            _ => {}
        }
    }
    fn join<'t>(t: &'t TableWithJoins, out: &mut Vec<Listed<'t>>) {
        factor(&t.relation, out);
        for j in &t.joins {
            factor(&j.relation, out);
        }
    }
    let mut out = Vec::new();
    for t in tables {
        join(t, &mut out);
    }
    out
}

/// Each table of `listed` once, as the statement lists it.
fn unique_tables(listed: &[Listed<'_>]) -> Vec<ObjectName> {
    let mut out: Vec<ObjectName> = Vec::new();
    for (n, _) in listed {
        if !out.contains(n) {
            out.push((*n).clone());
        }
    }
    out
}

/// The base tables of `listed` that `reference` (a table reference, qualifier parts only)
/// names: an aliased relation by its alias only (MySQL names an aliased table by its alias),
/// an unaliased one by its name's last parts (`ident_eq`, so a reference that may name two
/// tables names both). Each table once.
fn resolve(reference: &[Ident], listed: &[Listed<'_>], d: DialectId) -> Vec<ObjectName> {
    let ident = |i: &sqlparser::ast::Ident| Ident {
        text: Arc::from(i.value.as_str()),
        quoted: i.quote_style.is_some(),
    };
    let mut out: Vec<ObjectName> = Vec::new();
    if reference.is_empty() {
        return out;
    }
    for (name, alias) in listed {
        let hit = match alias {
            Some(a) => reference.len() == 1 && ident_eq(d, &reference[0], &ident(a)),
            None => qualified(name).is_some_and(|n| {
                let k = reference.len().min(n.parts.len());
                k > 0
                    && reference.len() <= n.parts.len()
                    && reference[reference.len() - k..]
                        .iter()
                        .zip(&n.parts[n.parts.len() - k..])
                        .all(|(a, b)| ident_eq(d, a, b))
            }),
        };
        if hit && !out.contains(name) {
            out.push((*name).clone());
        }
    }
    out
}

/// The tables an `UPDATE` changes: the table of a single-table `UPDATE` (whatever its `SET`
/// says); in a joined (or comma) one, every table a `SET` target's qualifier names
/// ([`resolve`], through nested joins). An unqualified `SET` column makes every listed table a
/// target (several: denied on production). `Err` when a qualifier names no base table (fix
/// round 1: never a guess; the caller makes it a doubt).
fn update_targets(u: &sqlparser::ast::Update, d: DialectId) -> Result<Vec<ObjectName>, ()> {
    let listed = base_tables(std::slice::from_ref(&u.table));
    let all = unique_tables(&listed);
    let single = u.table.joins.is_empty() && matches!(u.table.relation, TableFactor::Table { .. });
    if single {
        return Ok(all);
    }
    let mut out: Vec<ObjectName> = Vec::new();
    let columns = u.assignments.iter().flat_map(|a| match &a.target {
        sqlparser::ast::AssignmentTarget::ColumnName(n) => vec![n],
        sqlparser::ast::AssignmentTarget::Tuple(ns) => ns.iter().collect(),
    });
    for column in columns {
        let Some(q) = qualified(column) else {
            return Err(());
        };
        if q.parts.len() < 2 {
            return Ok(all);
        }
        let found = resolve(&q.parts[..q.parts.len() - 1], &listed, d);
        if found.is_empty() {
            return Err(());
        }
        for t in found {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    Ok(if out.is_empty() { all } else { out })
}

/// The tables a `DELETE` deletes from, and the relations its joins sit in: the listed names of
/// a multi-table `DELETE` (`DELETE a, b FROM …`, or `DELETE FROM a, b USING …`) resolved through
/// the relations' aliases and nested joins ([`resolve`]); else every base table of `FROM`.
/// `Err(relations)` when a listed name resolves to no table.
fn delete_targets<'t>(
    del: &'t sqlparser::ast::Delete,
    from: &'t [TableWithJoins],
    d: DialectId,
) -> Result<(Vec<ObjectName>, &'t [TableWithJoins]), &'t [TableWithJoins]> {
    // The delete list and the relations it names.
    let (list, relations): (Vec<&ObjectName>, &[TableWithJoins]) = if !del.tables.is_empty() {
        (del.tables.iter().collect(), from)
    } else if let Some(using) = &del.using {
        let mut names = Vec::new();
        for t in from {
            match &t.relation {
                TableFactor::Table { name, .. } if t.joins.is_empty() => names.push(name),
                _ => return Err(using),
            }
        }
        (names, using)
    } else {
        return Ok((unique_tables(&base_tables(from)), from));
    };
    let listed = base_tables(relations);
    let mut out: Vec<ObjectName> = Vec::new();
    for name in list {
        let Some(q) = qualified(name) else {
            return Err(relations);
        };
        // `t.*` names the table `t`.
        let parts: Vec<Ident> = q
            .parts
            .iter()
            .filter(|p| !(p.text.as_ref() == "*" && !p.quoted))
            .cloned()
            .collect();
        let found = resolve(&parts, &listed, d);
        if found.is_empty() {
            return Err(relations);
        }
        for t in found {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    Ok((out, relations))
}

/// A `WHERE` that keeps every row (SAFE-07 `AlwaysTrue`, UNSAFE-06), by the shared rule
/// [`crate::destructive::always_true`] over this tree's [`Predicate`] (fix round 1, I2).
fn always_true(e: &Expr, ansi_quotes: bool, pipes_as_concat: bool) -> bool {
    crate::destructive::always_true(&predicate(e, ansi_quotes, pipes_as_concat))
}

/// `e` as a SAFE-07 [`Predicate`]: literals and the logic between them; a constant-only
/// expression the rule does not model is `Const`; anything that reads the row is `Row`.
///
/// ## m3b-t26-prod-unlock (named exception, fix round 1: review B, always-true WHERE): also
/// MySQL's `||` as `OR` (unless `PIPES_AS_CONCAT`), `XOR`, `x <=> x` and `x IS NULL OR x IS
/// NOT NULL` of one expression, `ISNULL`/`COALESCE`/`IFNULL` over constants, and `[NOT] EXISTS`
/// of a query that reads no table: a `WHERE` that keeps every row asks for the typed name.
fn predicate(e: &Expr, ansi: bool, pipes: bool) -> Predicate {
    use sqlparser::ast::{BinaryOperator as B, UnaryOperator as U};
    let b = |x: &Expr| Box::new(predicate(x, ansi, pipes));
    match e {
        Expr::Nested(inner) => predicate(inner, ansi, pipes),
        Expr::Value(v) => match &v.value {
            Value::Boolean(x) => Predicate::Bool(*x),
            Value::Null => Predicate::Null,
            Value::Number(n, _) => n.parse::<f64>().map_or(Predicate::Const, Predicate::Number),
            Value::SingleQuotedString(s) => Predicate::Text(s.clone()),
            // Under ANSI_QUOTES `"a"` is a column.
            Value::DoubleQuotedString(_) if ansi => Predicate::Row,
            Value::DoubleQuotedString(s) => Predicate::Text(s.clone()),
            _ => Predicate::Const,
        },
        // ## m3b-t26-prod-unlock (fix round 2, A R1-m1): MySQL's `||` (OR) binds looser than
        // every other operator, `sqlparser`'s (concat) tighter, so `x = 3 || 1`,
        // `NOT x = 3 || 1` and `x IS NULL || x IS NOT NULL` are an `OR` to the server
        // (`mysql_or_parts`); a parenthesised `||` is `Expr::Nested` and stays.
        _ if !pipes && let Some((first, rest)) = mysql_or_parts(e) => {
            or(&first, &rest, ansi, pipes)
        }
        Expr::UnaryOp { op: U::Not, expr } => Predicate::Not(b(expr)),
        Expr::BinaryOp { left, op, right } => {
            let cmp = |c| Predicate::Cmp(c, b(left), b(right));
            match op {
                B::And => Predicate::And(b(left), b(right)),
                B::Or => or(left, right, ansi, pipes),
                // MySQL and MariaDB read `||` as `OR` unless `PIPES_AS_CONCAT` is set (an
                // unknown mode set is read both ways, so the stricter reading always counts).
                B::StringConcat if !pipes => or(left, right, ansi, pipes),
                B::Xor => match (predicate(left, ansi, pipes), predicate(right, ansi, pipes)) {
                    (Predicate::Row, _) | (_, Predicate::Row) => Predicate::Row,
                    _ => Predicate::Const,
                },
                // Fix round 2 (A R1-m1): an expression compared with itself keeps every row
                // (`a = a`, `t.id = t.id`; a NULL row aside, which fails closed).
                B::Spaceship | B::Eq | B::GtEq | B::LtEq if self_compared(left, right) => {
                    Predicate::Bool(true)
                }
                B::Eq => cmp(CmpOp::Eq),
                B::NotEq => cmp(CmpOp::NotEq),
                B::Lt => cmp(CmpOp::Lt),
                B::LtEq => cmp(CmpOp::LtEq),
                B::Gt => cmp(CmpOp::Gt),
                B::GtEq => cmp(CmpOp::GtEq),
                B::Spaceship => cmp(CmpOp::NullSafeEq),
                _ => constness(e, ansi),
            }
        }
        Expr::IsNull(x) => Predicate::IsNull {
            expr: b(x),
            negated: false,
        },
        Expr::IsNotNull(x) => Predicate::IsNull {
            expr: b(x),
            negated: true,
        },
        Expr::Exists { subquery, negated } if reads_no_table(subquery) => {
            Predicate::Bool(!*negated)
        }
        Expr::Function(f) => function(f, ansi, pipes).unwrap_or_else(|| constness(e, ansi)),
        Expr::Like { expr, pattern, .. } | Expr::ILike { expr, pattern, .. }
            if self_compared(expr, pattern) =>
        {
            Predicate::Bool(true)
        }
        _ => constness(e, ansi),
    }
}

// ## m3b-t26-prod-unlock (fix round 2, A R1-m1)
/// The same expression on both sides (`id <=> id`, `t.id = t.id`), as written after the parser;
/// two literals are compared by value instead (`NULL = NULL` is not true).
fn self_compared(x: &Expr, y: &Expr) -> bool {
    let (x, y) = (strip(x), strip(y));
    !matches!(x, Expr::Value(_)) && x.to_string() == y.to_string()
}

// ## m3b-t26-prod-unlock (fix round 2, A R1-m1)
/// `e` as `first OR rest` under MySQL's precedence, when an unparenthesised `||` inside it is
/// MySQL's `OR`: `sqlparser` binds `||` tighter than every operator, MySQL looser than all but
/// `OR`. `a || b` itself, `x <op> (a || b)` → `(x <op> a) || b`, `(a || b) <op> x` →
/// `a || (b <op> x)`, `NOT (a || b)` → `(NOT a) || b`, `(a || b) IS [NOT] NULL` →
/// `a || (b IS [NOT] NULL)`; `None` when there is no such `||`.
fn mysql_or_parts(e: &Expr) -> Option<(Expr, Expr)> {
    use sqlparser::ast::{BinaryOperator as B, UnaryOperator as U};
    match e {
        Expr::BinaryOp {
            left,
            op: B::StringConcat,
            right,
        } => Some(((**left).clone(), (**right).clone())),
        Expr::BinaryOp { left, op, right } if !matches!(op, B::Or) => {
            if let Some((a, rest)) = mysql_or_parts(right) {
                let first = Expr::BinaryOp {
                    left: left.clone(),
                    op: op.clone(),
                    right: Box::new(a),
                };
                Some((first, rest))
            } else {
                let (first, b) = mysql_or_parts(left)?;
                let rest = Expr::BinaryOp {
                    left: Box::new(b),
                    op: op.clone(),
                    right: right.clone(),
                };
                Some((first, rest))
            }
        }
        Expr::UnaryOp { op: U::Not, expr } => {
            let (a, rest) = mysql_or_parts(expr)?;
            Some((
                Expr::UnaryOp {
                    op: U::Not,
                    expr: Box::new(a),
                },
                rest,
            ))
        }
        Expr::IsNull(x) => {
            let (first, b) = mysql_or_parts(x)?;
            Some((first, Expr::IsNull(Box::new(b))))
        }
        Expr::IsNotNull(x) => {
            let (first, b) = mysql_or_parts(x)?;
            Some((first, Expr::IsNotNull(Box::new(b))))
        }
        _ => None,
    }
}

// ## m3b-t26-prod-unlock (fix round 2, A R1-m1: the fail-closed rule)
/// Whether `e` may read a column of the statement's tables: an unqualified column anywhere (it
/// could be theirs, also inside a subquery), or one qualified by one of `names` (a table's
/// name or alias). A `WHERE` that reads none is constant for the statement: it keeps every
/// row or none, and counts as keeping every row.
fn reads_statement_columns(e: &Expr, names: &[String], ansi: bool) -> bool {
    struct Refs<'n> {
        names: &'n [String],
        ansi: bool,
    }
    impl Visitor for Refs<'_> {
        type Break = ();
        fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
            match e {
                Expr::Identifier(i) if i.quote_style.is_none() && i.value.starts_with('@') => {
                    ControlFlow::Continue(())
                }
                Expr::Identifier(_) => ControlFlow::Break(()),
                Expr::CompoundIdentifier(parts) if parts.len() >= 2 => {
                    let q = &parts[parts.len() - 2].value;
                    if self.names.iter().any(|n| n.eq_ignore_ascii_case(q)) {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                }
                _ => ControlFlow::Continue(()),
            }
        }
        fn pre_visit_value(&mut self, v: &sqlparser::ast::ValueWithSpan) -> ControlFlow<()> {
            // Under ANSI_QUOTES `"a"` is a column.
            if self.ansi && matches!(v.value, Value::DoubleQuotedString(_)) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    }
    e.visit(&mut Refs { names, ansi }).is_break()
}

/// The names a column of `tables` may be qualified with: each base table's name (its last
/// part) and alias, and each derived table's alias.
fn qualifier_names(tables: &[TableWithJoins]) -> Vec<String> {
    fn factor(f: &TableFactor, out: &mut Vec<String>) {
        match f {
            TableFactor::Table { name, alias, .. } => {
                if let Some(ObjectNamePart::Identifier(i)) = name.0.last() {
                    out.push(i.value.clone());
                }
                if let Some(a) = alias {
                    out.push(a.name.value.clone());
                }
            }
            TableFactor::NestedJoin {
                table_with_joins,
                alias,
            } => {
                join(table_with_joins, out);
                if let Some(a) = alias {
                    out.push(a.name.value.clone());
                }
            }
            TableFactor::Derived { alias: Some(a), .. } => out.push(a.name.value.clone()),
            _ => {}
        }
    }
    fn join(t: &TableWithJoins, out: &mut Vec<String>) {
        factor(&t.relation, out);
        for j in &t.joins {
            factor(&j.relation, out);
        }
    }
    let mut out = Vec::new();
    for t in tables {
        join(t, &mut out);
    }
    out
}

/// `left OR right`, true outright when the two sides are `x IS NULL` and `x IS NOT NULL` of
/// one expression.
fn or(left: &Expr, right: &Expr, ansi: bool, pipes: bool) -> Predicate {
    let null_test = |e: &Expr| match strip(e) {
        Expr::IsNull(x) => Some((strip(x).to_string(), false)),
        Expr::IsNotNull(x) => Some((strip(x).to_string(), true)),
        _ => None,
    };
    if let (Some((a, na)), Some((b, nb))) = (null_test(left), null_test(right))
        && a == b
        && na != nb
    {
        return Predicate::Bool(true);
    }
    // ## m3b-t26-prod-unlock (fix round 2, A R1-m1): `X OR NOT X` of one expression.
    let negation = |e: &Expr| match strip(e) {
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Not,
            expr,
        } => Some(strip(expr).to_string()),
        _ => None,
    };
    if negation(right).is_some_and(|x| x == strip(left).to_string())
        || negation(left).is_some_and(|x| x == strip(right).to_string())
    {
        return Predicate::Bool(true);
    }
    Predicate::Or(
        Box::new(predicate(left, ansi, pipes)),
        Box::new(predicate(right, ansi, pipes)),
    )
}

/// `e` without its parentheses.
fn strip(e: &Expr) -> &Expr {
    match e {
        Expr::Nested(inner) => strip(inner),
        other => other,
    }
}

/// Whether `q` is a plain `SELECT` with no `FROM` and no `WHERE` (it returns a row).
fn reads_no_table(q: &Query) -> bool {
    matches!(&*q.body, SetExpr::Select(s) if s.from.is_empty() && s.selection.is_none())
}

/// `ISNULL(x)`, `COALESCE(…)` and `IFNULL(…)` over their arguments' predicates; `None` for any
/// other call (then `constness` decides: a call reads the row).
fn function(f: &sqlparser::ast::Function, ansi: bool, pipes: bool) -> Option<Predicate> {
    let name = match f.name.0.as_slice() {
        [ObjectNamePart::Identifier(i)] if i.quote_style.is_none() => i.value.to_ascii_uppercase(),
        _ => return None,
    };
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    let mut args = Vec::new();
    for a in &list.args {
        match a {
            sqlparser::ast::FunctionArg::Unnamed(sqlparser::ast::FunctionArgExpr::Expr(e)) => {
                args.push(predicate(e, ansi, pipes));
            }
            _ => return None,
        }
    }
    match (name.as_str(), args.as_slice()) {
        ("ISNULL", [x]) => Some(Predicate::IsNull {
            expr: Box::new(x.clone()),
            negated: false,
        }),
        ("COALESCE" | "IFNULL", [_, ..]) => {
            // The first argument that is not a NULL literal decides; a row value leaves it open.
            for a in &args {
                match a {
                    Predicate::Null => continue,
                    Predicate::Row => return Some(Predicate::Row),
                    other => return Some(other.clone()),
                }
            }
            Some(Predicate::Null)
        }
        _ => None,
    }
}

/// `Const` when `e` reads nothing of the row (no column, call or subquery; a user variable
/// or a bound parameter is constant for the statement), else `Row`.
fn constness(e: &Expr, ansi: bool) -> Predicate {
    struct RowRef {
        ansi: bool,
    }
    impl Visitor for RowRef {
        type Break = ();
        fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
            match e {
                Expr::Identifier(i) if i.quote_style.is_none() && i.value.starts_with('@') => {
                    ControlFlow::Continue(())
                }
                Expr::Identifier(_)
                | Expr::CompoundIdentifier(_)
                | Expr::Function(_)
                | Expr::Subquery(_)
                | Expr::Exists { .. }
                | Expr::Wildcard(_)
                | Expr::QualifiedWildcard(..) => ControlFlow::Break(()),
                _ => ControlFlow::Continue(()),
            }
        }
        fn pre_visit_value(&mut self, v: &sqlparser::ast::ValueWithSpan) -> ControlFlow<()> {
            if self.ansi && matches!(v.value, Value::DoubleQuotedString(_)) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
        fn pre_visit_query(&mut self, _q: &Query) -> ControlFlow<()> {
            ControlFlow::Break(())
        }
    }
    match e.visit(&mut RowRef { ansi }) {
        ControlFlow::Continue(()) => Predicate::Const,
        ControlFlow::Break(()) => Predicate::Row,
    }
}

// ---------------------------------------------------------------------------------------------
// The second opinion (Task 23 step 3; R-M5-7)

/// `sqlparser`'s reading of one statement view: the public [`SecondOpinion`] and the evidence
/// the own backend unions with its own (destructive patterns, touched objects, catalog effects).
pub(crate) struct Reading {
    pub(crate) opinion: SecondOpinion,
    /// What the walk found; the opinion's effects, flags and reasons are this accumulator's.
    pub(crate) acc: Acc,
    /// `sqlparser` rejected the view with an ordinary parse error (not its recursion limit),
    /// so the narrow read grammars (P-M3b-35) may still read it, as the interim path does.
    pub(crate) narrowable: bool,
}

/// `sqlparser`'s reading of `view` (lexed by our lexer as `lexed`, under `ctx.dialect`), the
/// interim path's steps for one view without the pre-scan: tokenize (unescaping off), the
/// token-class agreement, the MySQL DML rewrite, the strict parse with the recursion limit,
/// the same statement count as our lexer's, the walk and the catalog effects. A parse that
/// fails is `UNKNOWN` with `ParseError` (`TooComplex` at the recursion limit); a dialect this
/// parser does not serve, or a view our lexer could not read, is never parsed.
pub(crate) fn read(view: &str, lexed: &Lexed, ctx: &ClassifyCtx) -> Reading {
    let d = ctx.dialect.id;
    let t = prescan::Toks::new(view, lexed);
    let whole = t.whole();
    let mut acc = Acc::default();
    let finish = |acc: Acc, parsed: bool, agreement: Result<(), ReasonCode>, narrowable| {
        let opinion = SecondOpinion {
            parsed,
            kind: if parsed { acc.kind } else { None },
            effects: acc.effects,
            flags: acc.flags,
            reasons: acc.reasons.iter().cloned().collect(),
            token_agreement: agreement,
        };
        Reading {
            opinion,
            acc,
            narrowable,
        }
    };
    if !matches!(d, DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite) {
        acc.doubt(ReasonCode::UnsupportedDialect, whole);
        return finish(acc, false, Err(ReasonCode::UnsupportedDialect), false);
    }
    if let Some(e) = lexed.errors().first() {
        acc.doubt(ReasonCode::LexError, Some(e.range));
        return finish(acc, false, Err(ReasonCode::LexError), false);
    }
    if t.len() == 0 {
        // Nothing to read (an inactive executable comment alone): no statement, no doubt.
        return finish(acc, false, Ok(()), false);
    }
    // ## m5-t26 (fix round 6): the statement bounds hold on every path to `sqlparser`, the
    // public `opinion` included (the backends checked them already): past one its recursion
    // can overflow the stack, so it never runs.
    if crate::classify::chains_exceed(view, lexed, d) {
        acc.doubt(ReasonCode::TooComplex, whole);
        return finish(acc, false, Err(ReasonCode::TooComplex), false);
    }
    let dialect = sql_dialect_for(d);
    let tokens = Tokenizer::new(dialect, view)
        .with_unescape(false)
        .tokenize_with_location();
    let agreed = match &tokens {
        Ok(tokens) => agreement(view, lexed, tokens),
        // Our lexer read the view without an error; a tokenizer that cannot disagrees.
        Err(_) => Err(ReasonCode::ParserDisagreement),
    };
    let ours = statements_in(&t);
    let mut comma_joins = Vec::new();
    let parsed = match tokens {
        Ok(tokens) => {
            let tokens = if d == DialectId::Sqlite {
                tokens
            } else {
                let (tokens, joins) = mysql_dml_as_parsed(tokens);
                comma_joins = joins;
                tokens
            };
            parse(tokens, dialect)
        }
        Err(e) => Err(ParserError::TokenizerError(e.to_string())),
    };
    match parsed {
        Ok(stmts) => {
            if stmts.len() != ours {
                acc.doubt(ReasonCode::ParserDisagreement, whole);
            }
            if stmts.len() > 1 || ours > 1 {
                acc.doubt(ReasonCode::MultiStatement, whole);
            }
            let mut walk = Walk::new(ctx, whole, &mut acc);
            walk.comma_joins = comma_joins;
            walk.view = Some((view, LineIndex::new(view)));
            for s in &stmts {
                let _ = s.visit(&mut walk);
            }
            for s in &stmts {
                acc.ddl
                    .extend(crate::backend::ddl_effects::interim::effects(s, d));
            }
            finish(acc, true, agreed, false)
        }
        Err(ParserError::RecursionLimitExceeded) => {
            acc.doubt(ReasonCode::TooComplex, whole);
            finish(acc, false, agreed, false)
        }
        Err(_) => {
            acc.doubt(ReasonCode::ParseError, whole);
            finish(acc, false, agreed, true)
        }
    }
}

/// Statements in a view by our lexer: segments between top-level `;` holding a token (the
/// interim path's count, which `sqlparser`'s must equal).
fn statements_in(t: &prescan::Toks<'_>) -> usize {
    let mut count = 0;
    let mut open = false;
    for j in 0..t.len() {
        if t.kind(j) == Some(TokenKind::Semicolon) {
            open = false;
        } else if !open {
            open = true;
            count += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use sql_dialect::DialectId;
    use sqlparser::dialect::MySqlDialect;
    use sqlparser::parser::Parser;

    use super::*;

    #[test]
    fn variant_names_stop_at_the_first_field() {
        let s = Parser::parse_sql(&MySqlDialect {}, "SHOW TABLES").unwrap();
        assert_eq!(variant_name(&s[0]), "ShowTables");
        let s = Parser::parse_sql(&MySqlDialect {}, "SELECT 1").unwrap();
        assert_eq!(variant_name(&s[0]), "Query");
    }

    /// Fix round 1 (M8): the walk reads `Debug` text in three places (variant names, join
    /// operators, `ALTER COLUMN … TYPE`). The pin is `=0.64.0`; this golden fails when a bump
    /// changes any of that text, so the matches are revisited instead of silently dropping
    /// `JoinWithoutOn` or `AlterType`.
    #[test]
    fn sqlparser_is_pinned_and_its_debug_text_is_the_walks() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Cargo.toml");
        let manifest = std::fs::read_to_string(root).unwrap();
        assert!(
            manifest.contains("sqlparser = { version = \"=0.64.0\""),
            "the workspace pins sqlparser =0.64.0"
        );
        assert_eq!(SQLPARSER.version, "0.64.0");
        let one = |sql: &str| Parser::parse_sql(&MySqlDialect {}, sql).unwrap().remove(0);
        let joins = |sql: &str| -> Vec<String> {
            let Statement::Query(q) = one(sql) else {
                panic!("{sql}")
            };
            let sqlparser::ast::SetExpr::Select(s) = &*q.body else {
                panic!("{sql}")
            };
            s.from[0]
                .joins
                .iter()
                .map(|j| format!("{:?}", j.join_operator))
                .collect()
        };
        assert_eq!(joins("SELECT * FROM a JOIN b"), ["Join(None)"]);
        assert_eq!(joins("SELECT * FROM a CROSS JOIN b"), ["CrossJoin(None)"]);
        assert!(joins("SELECT * FROM a JOIN b ON a.x = b.x")[0].starts_with("Join(On("));
        let Statement::AlterTable(a) = one("ALTER TABLE t ALTER COLUMN c SET DATA TYPE BIGINT")
        else {
            panic!("alter")
        };
        assert_eq!(variant_name(&a.operations[0]), "AlterColumn");
        assert!(format!("{:?}", a.operations[0]).contains("SetDataType"));
        for (sql, name) in [
            ("DELETE FROM t", "Delete"),
            ("UPDATE t SET a = 1", "Update"),
            ("SET time_zone = '+00:00'", "Set"),
            ("CALL p()", "Call"),
            ("EXPLAIN SELECT 1", "Explain"),
            ("DESCRIBE t", "ExplainTable"),
            ("ALTER TABLE t DROP COLUMN c", "AlterTable"),
        ] {
            assert_eq!(variant_name(&one(sql)), name, "{sql}");
        }
        let Statement::AlterTable(a) = one("ALTER TABLE t DROP COLUMN c, MODIFY d INT") else {
            panic!("alter")
        };
        let ops: Vec<String> = a.operations.iter().map(variant_name).collect();
        assert_eq!(ops, ["DropColumn", "ModifyColumn"]);
    }

    #[test]
    fn both_tables_load() {
        assert!(table_for(DialectId::MySql).is_ok());
        assert!(table_for(DialectId::Sqlite).is_ok());
        assert!(
            load_table(
                "version = 1\nrows = [{ variant = \"X\", kind = \"Nope\", effects = [\"READ\"] }]"
            )
            .is_err()
        );
        assert!(
            load_table("version = 1\nrows = [{ variant = \"X\", kind = \"Other\", effects = [] }]")
                .is_err()
        );
        assert!(load_table("version = 1\nrows = [{ variant = \"X\", kind = \"Other\", effects = [\"READ\"], reasons = [\"Nope\"] }]").is_err());
    }

    #[test]
    fn positions_map_by_character_column() {
        let text = "SELECT 'ş'\n  , ü";
        let index = LineIndex::new(text);
        let mut m = PosMap::new(text, &index);
        assert_eq!(m.at(Location { line: 1, column: 8 }), Some(7));
        assert_eq!(
            m.at(Location {
                line: 1,
                column: 11
            }),
            Some(11)
        );
        assert_eq!(m.at(Location { line: 2, column: 5 }), Some(16));
        assert_eq!(m.at(Location { line: 2, column: 6 }), Some(18));
    }
}
