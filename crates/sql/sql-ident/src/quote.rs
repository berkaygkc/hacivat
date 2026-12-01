//! Identifier quoting and string literals (alg/03 HV-DDL-07 "identifier quoting only through
//! `needs_quoting`/`quote`", R-M4-28, R-M4-37): one function for the model, DDL, `SHOW CREATE`
//! macros, M6's `valfmt::literal` and M8's tools.
//!
//! M4 Task 7 bodies (spike origin `da358e4`, moved here from `hacivat-ddl` as R-M4-28 asks).
//! Rules, ASCII only and never the process locale (INV-3):
//! - **PostgreSQL** (and the PG-wire dialects) follow the server's own `quote_identifier`
//!   (`ruleutils.c`): a name stays bare only when it is `[a-z_][a-z0-9_]*` and not a keyword
//!   other than an unreserved one. Upper case and every non-ASCII letter are quoted, so
//!   `MÜŞTERİ` is `"MÜŞTERİ"` (unquoted it would fold ASCII-only to `mÜŞterİ`).
//! - **MySQL / MariaDB** keep a name bare when it is `[A-Za-z][A-Za-z0-9_]*` and not a
//!   reserved word. A name starting with `_` is always quoted: MySQL's lexer reads a bare
//!   `_<charset>` (`_binary`, `_utf8mb4`, `_latin1`, …) as a charset introducer, never as a
//!   name. MariaDB's keyword table has no reserved flag, so every MariaDB keyword is
//!   quoted. The quote character is **always the backtick** (T1a review m2): backticks quote
//!   identifiers in every `sql_mode`, while `"` under a wrongly assumed `ANSI_QUOTES` would
//!   turn a name into a string literal. `QuoteCtx::ansi_quotes` is never trusted for that.
//! - **SQLite**: `[A-Za-z_][A-Za-z0-9_]*` and not a keyword.
//! - **Generic** (the ANSI dialect): always quoted with `"`; literals `'…'` with `'` doubled
//!   (the generic lexer has no backslash escapes).
//! - **Every other dialect** (SQL Server, ClickHouse, Oracle, and any later one) has no
//!   verified rule yet, so [`quote`] and [`string_literal`] answer
//!   [`QuoteError::NotImplemented`] (fail closed): ClickHouse reads `\` as an escape inside
//!   every quote kind, and SQL Server's `"` is an identifier quote only under
//!   `QUOTED_IDENTIFIER ON`, the same mode dependence carry m2 removed for MySQL.
//!
//! The quoting functions take no server version, so a word counts as a keyword when it is one
//! on **any** server line the keyword tables know (over-quoting is never wrong: a quoted
//! identifier names exactly itself). A bare name is never case-mapped; a quoted one doubles
//! its quote character. A NUL is refused everywhere: no dialect can quote it.
//!
//! ## m5-t06 (M5 Task 6, SQL-RES-02 step 3): quoting by position
//!
//! Completion inserts a name at a known [`Position`], and PostgreSQL's grammar takes more
//! words bare at some positions than [`needs_quoting`]'s one rule allows. [`needs_quoting_at`]
//! and [`quote_at`] drop quotes that [`needs_quoting`] adds where the grammar allows it, and
//! add some it leaves out where a position needs them (a bare label quotes every keyword;
//! `operator`, `cube` and `rollup` are quoted as function names):
//! - **PostgreSQL**, and the forks running its own parser (Timescale, Yugabyte YSQL; the same
//!   set as [`crate::key`]'s rule): `gram.y`'s keyword classes per position. A relation, a
//!   column and an alias are a `ColId` (unreserved and column-name keywords bare, except `set`
//!   as an alias: `UPDATE t set SET …` reads it as the `SET` clause); an unqualified function
//!   call a `type_function_name` (unreserved and type/function-name keywords bare, except
//!   `operator`, which starts `OPERATOR(schema.op)`, and `cube`/`rollup`, which are grouping
//!   sets in `GROUP BY`); a column label after `AS` a `ColLabel` (every keyword bare); a label
//!   without `AS` ([`Position::BareLabel`]) quotes every keyword (`SELECT interval '1' day`
//!   reads `day` as the interval's field). The test
//!   `sql-safety/tests/quote_position_pg.rs` checks every keyword of the table at every
//!   position against libpg_query (PG 18).
//! - **PostgreSQL non-ASCII letters**: a name whose non-ASCII characters are all letters that
//!   are neither upper nor title case (`müşteri`, `ılık`, `日本`) stays bare only when the
//!   server encoding is known to be multibyte ([`QuoteCtx::pg_server_encoding`],
//!   [`PgEncodingClass::Multibyte`]: UTF-8, `EUC_*`, `MULE_INTERNAL`), where the server lowers
//!   only `A`–`Z`. On a single-byte encoding (`SQL_ASCII`, `LATIN*`, `WIN*`, …) it lowers the
//!   bytes its locale calls upper case, and an unknown encoding may be one, so the name is
//!   quoted (R-M5-52). A non-ASCII upper or title case letter is always quoted.
//! - **Every other dialect** (CockroachDB, Redshift and the other forks, MySQL, MariaDB,
//!   SQLite, …): [`needs_quoting`] at every position. MySQL's reserved words are not bare at
//!   any of these positions (`AS select` is a syntax error too); MariaDB's and SQLite's tables
//!   carry no reserved flag, so every keyword stays quoted.
//! - **Everywhere**: a name holding a bidi control, an invisible character or a non-ASCII
//!   space ([`has_bidi_or_invisible`]) is always quoted, so its characters stay where a reader
//!   (and the UI's warning) can see them.

use sql_dialect::keywords::keyword_lookup_at;
use sql_dialect::{DialectId, KwCategory, ServerVersion};

use crate::key::{has_pg_rule, is_titlecase};

/// The session settings that change quoting, as the server reported them; `None` when they are
/// not known (yet). An unknown setting makes [`string_literal`] pick a form that is safe under
/// either value (T1a review m2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct QuoteCtx {
    /// MySQL / MariaDB `ANSI_QUOTES` in `sql_mode`. Carried for completeness and **never
    /// trusted**: identifiers are always backtick-quoted on MySQL and MariaDB, and string
    /// literals always use `'`, which reads the same in either mode.
    pub ansi_quotes: Option<bool>,
    /// MySQL / MariaDB `NO_BACKSLASH_ESCAPES` in `sql_mode`.
    pub no_backslash_escapes: Option<bool>,
    /// PostgreSQL `standard_conforming_strings`.
    pub standard_conforming_strings: Option<bool>,
    /// The class of PostgreSQL's `server_encoding` ([`PgEncodingClass::of`]); `None` when not
    /// known, which quotes every non-ASCII name (R-M5-52).
    pub pg_server_encoding: Option<PgEncodingClass>,
}

/// Whether a PostgreSQL server encoding stores a character in one byte or several: the
/// server folds unquoted high-bit letters (by its locale) only in a single-byte encoding
/// (`downcase_identifier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PgEncodingClass {
    /// `UTF8`, `EUC_CN`, `EUC_JP`, `EUC_JIS_2004`, `EUC_KR`, `EUC_TW`, `MULE_INTERNAL`: only
    /// `A`–`Z` fold.
    Multibyte,
    /// `SQL_ASCII`, `LATIN1`–`LATIN10`, `WIN866`, `WIN874`, `WIN1250`–`WIN1258`, `KOI8R`,
    /// `KOI8U`, `ISO_8859_5`–`ISO_8859_8`: high-bit letters the locale calls upper case fold.
    SingleByte,
}

impl PgEncodingClass {
    /// The class of a `server_encoding` name as PostgreSQL reports it (ASCII case ignored;
    /// `UTF-8` accepted for `UTF8`). `None` for a name that is not a server encoding.
    pub fn of(server_encoding: &str) -> Option<PgEncodingClass> {
        const MULTI: [&str; 8] = [
            "UTF8",
            "UTF-8",
            "EUC_CN",
            "EUC_JP",
            "EUC_JIS_2004",
            "EUC_KR",
            "EUC_TW",
            "MULE_INTERNAL",
        ];
        const SINGLE: [&str; 28] = [
            "SQL_ASCII",
            "LATIN1",
            "LATIN2",
            "LATIN3",
            "LATIN4",
            "LATIN5",
            "LATIN6",
            "LATIN7",
            "LATIN8",
            "LATIN9",
            "LATIN10",
            "WIN866",
            "WIN874",
            "WIN1250",
            "WIN1251",
            "WIN1252",
            "WIN1253",
            "WIN1254",
            "WIN1255",
            "WIN1256",
            "WIN1257",
            "WIN1258",
            "KOI8R",
            "KOI8U",
            "ISO_8859_5",
            "ISO_8859_6",
            "ISO_8859_7",
            "ISO_8859_8",
        ];
        let is = |names: &[&str]| {
            names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(server_encoding))
        };
        if is(&MULTI) {
            Some(PgEncodingClass::Multibyte)
        } else if is(&SINGLE) {
            Some(PgEncodingClass::SingleByte)
        } else {
            None
        }
    }
}

/// Why a name or literal cannot be rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuoteError {
    /// The text holds a NUL character, which no dialect can quote.
    Nul,
    /// The dialect has no verified quoting rule yet (SQL Server, ClickHouse, Oracle): no text
    /// is produced rather than one whose escaping might be wrong.
    NotImplemented,
}

fn is_pg(d: DialectId) -> bool {
    matches!(d, DialectId::Postgres | DialectId::PgWire(_))
}

fn is_mysql(d: DialectId) -> bool {
    matches!(d, DialectId::MySql | DialectId::MariaDb)
}

/// Whether `d` has a verified quoting rule; [`quote`] and [`string_literal`] refuse the others.
fn has_rule(d: DialectId) -> bool {
    is_pg(d) || is_mysql(d) || matches!(d, DialectId::Sqlite | DialectId::Generic)
}

/// The identifier quote character of `d`: the backtick on MySQL and MariaDB whatever
/// `ANSI_QUOTES` says, `"` everywhere else.
fn quote_char(d: DialectId) -> char {
    if is_mysql(d) { '`' } else { '"' }
}

/// The oldest server line of every keyword table: a row gated `until` a version holds there,
/// a row gated `since` one holds on the newest line (`None`). Every gate in the tables is
/// one-sided, so the two probes see every row.
const OLDEST: Option<ServerVersion> = Some(ServerVersion::new(0, 0, 0));

/// Whether `word` is a keyword that `d` will not take as a bare identifier on some server line.
fn reserved_somewhere(d: DialectId, word: &str) -> bool {
    [None, OLDEST].into_iter().any(|v| {
        keyword_lookup_at(d, v, word).is_some_and(|kw| match d {
            d if is_pg(d) => kw.category != KwCategory::Unreserved,
            DialectId::MySql => kw.category == KwCategory::Reserved,
            // MariaDB and SQLite report no reserved flag: every keyword is quoted.
            _ => true,
        })
    })
}

/// Whether `text` must be quoted to name itself exactly on `d`: a reserved word, upper case on
/// PostgreSQL, a character outside the dialect's bare identifier set (non-ASCII, a space, a
/// trailing space, a quote), a leading digit or an empty name. `ctx` changes nothing here: no
/// session setting makes a bare name safe that is otherwise quoted.
pub fn needs_quoting(d: DialectId, text: &str, ctx: &QuoteCtx) -> bool {
    let _ = ctx;
    let pg = is_pg(d);
    if !(pg || is_mysql(d) || d == DialectId::Sqlite) {
        return true;
    }
    let bytes = text.as_bytes();
    let Some(&first) = bytes.first() else {
        return true;
    };
    let start_ok = if pg {
        first.is_ascii_lowercase() || first == b'_'
    } else if is_mysql(d) {
        // `_<charset>` is a charset introducer to MySQL's lexer.
        first.is_ascii_alphabetic()
    } else {
        first.is_ascii_alphabetic() || first == b'_'
    };
    let rest_ok = bytes[1..].iter().all(|&b| {
        if pg {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'
        } else {
            b.is_ascii_alphanumeric() || b == b'_'
        }
    });
    !start_ok || !rest_ok || reserved_somewhere(d, text)
}

/// `text` as an identifier of `d`: bare when [`needs_quoting`] allows it, else inside the
/// dialect's quote character with that character doubled. A NUL is refused; a dialect without
/// a verified rule answers [`QuoteError::NotImplemented`].
pub fn quote(d: DialectId, text: &str, ctx: &QuoteCtx) -> Result<String, QuoteError> {
    if !has_rule(d) {
        return Err(QuoteError::NotImplemented);
    }
    if text.contains('\0') {
        return Err(QuoteError::Nul);
    }
    if !needs_quoting(d, text, ctx) {
        return Ok(text.to_owned());
    }
    Ok(quoted_form(d, text))
}

/// `text` inside `d`'s quote character with that character doubled.
fn quoted_form(d: DialectId, text: &str) -> String {
    let q = quote_char(d);
    let mut out = String::with_capacity(text.len() + 2);
    out.push(q);
    for c in text.chars() {
        if c == q {
            out.push(q);
        }
        out.push(c);
    }
    out.push(q);
    out
}

// ## m5-t06

/// Where completion inserts a name (SQL-RES-02 step 3): PostgreSQL takes different keyword
/// classes bare at each (module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Position {
    /// A table, view or other relation name (`FROM`, `INSERT INTO`, `UPDATE`, `CREATE TABLE`).
    Relation,
    /// A column name (select list, `WHERE`, `ORDER BY`, an `INSERT` or `USING` column list,
    /// `SET`, a column definition). Not an output name: see [`Position::ColumnLabel`] and
    /// [`Position::BareLabel`].
    Column,
    /// A table alias or a CTE name.
    Alias,
    /// A select-list output name **after `AS`** (PostgreSQL's `ColLabel`: every keyword is
    /// bare). Completion should insert `AS <label>` and use this position.
    ColumnLabel,
    /// A select-list output name right after its expression, **without `AS`**: every keyword
    /// of the dialect is quoted (`SELECT interval '1' day` reads `day` as the interval's
    /// field; `over`, `filter` and `char` continue the expression).
    BareLabel,
    /// An unqualified function name in a call.
    Function,
}

/// Words PostgreSQL's grammar reads as something else right where a bare name of `pos` goes,
/// although their keyword class allows them there (found by the libpg_query test
/// `sql-safety/tests/quote_position_pg.rs`).
fn pg_position_exception(text: &str, pos: Position) -> bool {
    match pos {
        // `OPERATOR(schema.op)`; `GROUP BY cube(a)` and `rollup(a)` are grouping sets.
        Position::Function => matches!(text, "operator" | "cube" | "rollup"),
        // `UPDATE t set SET a = 1`: the alias is read as the `SET` clause.
        Position::Alias => text == "set",
        _ => false,
    }
}

/// Whether `text` must be quoted to name itself exactly when inserted at `pos` on `d` (module
/// docs). It may be `false` where [`needs_quoting`] is `true` (a keyword the grammar takes
/// bare at `pos`, a lower-case non-ASCII name on a multibyte PostgreSQL server) and `true`
/// where [`needs_quoting`] is `false` (any keyword as a [`Position::BareLabel`], the position
/// exceptions of the module docs).
pub fn needs_quoting_at(d: DialectId, text: &str, pos: Position, ctx: &QuoteCtx) -> bool {
    if has_bidi_or_invisible(text) {
        return true;
    }
    if pos == Position::BareLabel && keyword_somewhere(d, text) {
        return true;
    }
    if !has_pg_rule(d) {
        return needs_quoting(d, text, ctx);
    }
    let multibyte = ctx.pg_server_encoding == Some(PgEncodingClass::Multibyte);
    let non_ascii_ok = |c: char| multibyte && pg_bare_non_ascii(c);
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return true;
    };
    let start_ok = first.is_ascii_lowercase() || first == '_' || non_ascii_ok(first);
    let rest_ok =
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || non_ascii_ok(c));
    if !start_ok || !rest_ok {
        return true;
    }
    [None, OLDEST]
        .into_iter()
        .any(|v| keyword_lookup_at(d, v, text).is_some_and(|kw| !pg_bare_keyword(kw.category, pos)))
        || pg_position_exception(text, pos)
}

/// Whether `word` is a keyword of `d` on some server line the tables know.
fn keyword_somewhere(d: DialectId, word: &str) -> bool {
    [None, OLDEST]
        .into_iter()
        .any(|v| keyword_lookup_at(d, v, word).is_some())
}

/// Whether a PostgreSQL keyword of `category` is a bare identifier at `pos` (`gram.y`:
/// `ColId`, `type_function_name`, `ColLabel`; a bare label takes no keyword here).
fn pg_bare_keyword(category: KwCategory, pos: Position) -> bool {
    match pos {
        Position::Relation | Position::Column | Position::Alias => {
            matches!(category, KwCategory::Unreserved | KwCategory::ColName)
        }
        Position::Function => matches!(category, KwCategory::Unreserved | KwCategory::TypeFuncName),
        Position::ColumnLabel => true,
        Position::BareLabel => false,
    }
}

/// A non-ASCII character PostgreSQL keeps as written in an unquoted name on a multibyte server
/// encoding (the caller checks the encoding): a letter (Unicode `Alphabetic`) that is neither
/// upper nor title case. Property tests only; nothing is case-mapped. Bidi and invisible
/// characters never get here.
fn pg_bare_non_ascii(c: char) -> bool {
    !c.is_ascii() && c.is_alphabetic() && !c.is_uppercase() && !is_titlecase(c)
}

/// `text` as an identifier of `d` inserted at `pos`: bare when [`needs_quoting_at`] allows
/// it, else quoted as [`quote`] does. A NUL ([`QuoteError::Nul`]) and a dialect without a
/// verified rule ([`QuoteError::NotImplemented`]) are refused, never rendered.
pub fn quote_at(
    d: DialectId,
    text: &str,
    pos: Position,
    ctx: &QuoteCtx,
) -> Result<String, QuoteError> {
    if !has_rule(d) {
        return Err(QuoteError::NotImplemented);
    }
    if text.contains('\0') {
        return Err(QuoteError::Nul);
    }
    if needs_quoting_at(d, text, pos, ctx) {
        Ok(quoted_form(d, text))
    } else {
        Ok(text.to_owned())
    }
}

/// Characters a reader cannot see, or cannot tell from an ASCII space:
/// - Unicode `Default_Ignorable_Code_Point` (DerivedCoreProperties.txt 16.0), which holds
///   every `Bidi_Control` character (U+061C, U+200E–U+200F, U+202A–U+202E, U+2066–U+2069)
///   and the Hangul fillers (letters);
/// - the non-ASCII spaces that look like U+0020 (`Zs` U+00A0, U+2000–U+200A, U+202F, U+205F,
///   U+3000) and the line and paragraph separators U+2028/U+2029.
const INVISIBLE: [(u32, u32); 20] = [
    (0x00A0, 0x00A0),
    (0x00AD, 0x00AD),
    (0x034F, 0x034F),
    (0x061C, 0x061C),
    (0x115F, 0x1160),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x2000, 0x200F),
    (0x2028, 0x202F),
    (0x205F, 0x205F),
    (0x2060, 0x206F),
    (0x3000, 0x3000),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFF8),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0000, 0xE0FFF),
];

/// Whether `text` holds a bidi control, an invisible character or a non-ASCII space (Trojan
/// Source class, alg/12 SQL-RES-02 step 3): such a name is always quoted, and the UI flags it.
pub fn has_bidi_or_invisible(text: &str) -> bool {
    !text.is_ascii()
        && text.chars().any(|c| {
            INVISIBLE
                .iter()
                .any(|&(a, b)| (a..=b).contains(&u32::from(c)))
        })
}
// ## m5-t06

/// The parts of a qualified name, outermost first, each through [`quote`], joined by `.`.
pub fn quote_qualified(d: DialectId, parts: &[&str], ctx: &QuoteCtx) -> Result<String, QuoteError> {
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        out.push_str(&quote(d, part, ctx)?);
    }
    Ok(out)
}

/// `'text'` with `'` doubled and, when `double_backslash`, `\` doubled.
fn single_quoted(text: &str, double_backslash: bool) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for c in text.chars() {
        match c {
            '\'' => out.push_str("''"),
            '\\' if double_backslash => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// A PostgreSQL dollar-quoted string: no escape is processed inside it whatever
/// `standard_conforming_strings` says. The tag is the first of `hv`, `hv1`, `hv2`, … such that
/// `$tag` does not occur in `text`, so the closing `$tag$` is the first one after the opening.
fn dollar_quoted(text: &str) -> String {
    let mut tag = String::from("hv");
    let mut n = 0u32;
    while text.contains(&format!("${tag}")) {
        n += 1;
        tag = format!("hv{n}");
    }
    format!("${tag}${text}${tag}$")
}

/// `text` as a string literal of `d` under `ctx`. Newlines, `--`, `/*` and every other
/// character stay as they are inside the quotes; a NUL is refused.
///
/// - PostgreSQL: `'…'` with `'` doubled. When the text holds a backslash and
///   `standard_conforming_strings` is not known to be on, a dollar-quoted string instead,
///   which reads the same in either mode (`E'…'` is never produced).
/// - MySQL / MariaDB: `'…'` with `'` doubled and `\` doubled unless `NO_BACKSLASH_ESCAPES` is
///   known to be on. Unknown is treated as off: doubling is exact under the server default
///   and, under `NO_BACKSLASH_ESCAPES`, keeps an extra backslash but can never end the literal
///   early.
/// - SQLite and Generic: `'…'` with `'` doubled.
/// - Every other dialect: [`QuoteError::NotImplemented`].
pub fn string_literal(d: DialectId, text: &str, ctx: &QuoteCtx) -> Result<String, QuoteError> {
    if !has_rule(d) {
        return Err(QuoteError::NotImplemented);
    }
    if text.contains('\0') {
        return Err(QuoteError::Nul);
    }
    if is_pg(d) {
        if text.contains('\\') && ctx.standard_conforming_strings != Some(true) {
            return Ok(dollar_quoted(text));
        }
        return Ok(single_quoted(text, false));
    }
    if is_mysql(d) {
        return Ok(single_quoted(text, ctx.no_backslash_escapes != Some(true)));
    }
    Ok(single_quoted(text, false))
}
