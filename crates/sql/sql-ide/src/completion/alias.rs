//! Alias generation (Task 33b; alg/12 SQL-COMPL-03): short, unique, valid table aliases,
//! deterministically.
//!
//! [`generate_alias`] follows the steps as written:
//! 1. the custom alias table ([`CustomAliases`]), schema-qualified key first, then the bare
//!    name;
//! 2. else the name split into words: `snake_case`, `kebab-case`, spaces (a quoted
//!    `"Order Details"`), dots, `camelCase`/`PascalCase` boundaries and digit runs; a leading
//!    `tbl`/`t` word is dropped when more words follow;
//! 3. the first letter of each word, lowered with the Unicode **simple** lowercase
//!    ([`simple_lowercase`]: `İ` → `i`, `Ş` → `ş`; never Turkish tailoring, never Rust's full
//!    mapping, which turns `İ` into two code points);
//! 4. valid as a bare identifier of the dialect (the dialect's lexer reads it as one word; on
//!    PostgreSQL a non-ASCII letter only where the server encoding is known to be multibyte,
//!    R-M5-52, as `sql_ident::quote` rules), else `t`;
//! 6. equal to the relation's name (the server's key rule) → no alias (checked before the
//!    suffix, COMPL-14), unless the position requires one (a self-join: `t` → `t2`); a
//!    suffixed alias equal to the name tries the next number;
//! 5. a keyword of the dialect (any category), a word PostgreSQL would need quoted at an alias
//!    position (`set`), or a collision with a name in scope → the suffix `2`, `3`, … `499`, then
//!    no alias.
//!
//! **Collisions follow the server's rule** for table names and aliases (`NameClass::Table`,
//! SQL-RES-02): PostgreSQL's folded bytes, SQLite's ASCII-caseless compare, MySQL/MariaDB by
//! `lower_case_table_names`. Where the rule is not pinned (an unknown
//! `lower_case_table_names`, a non-ASCII cased letter under a caseless rule, a PostgreSQL server
//! encoding that is not known to be UTF-8) the names are treated as colliding whenever any
//! plausible server rule could compare them equal: the Unicode simple lowercase with the
//! Turkish `I`/`ı`/`İ`/`i` taken as one letter ([`collides`]). An alias never meets a name it
//! might clash with on the server.
//!
//! Rendering (`tbl a`, `tbl AS a`, where the position takes an alias) is `insert`'s.

use std::sync::Arc;

use sql_dialect::{DialectCtx, DialectId, keyword_lookup};
use sql_ident::Ident;
use sql_ident::key::{IdentCtx, NameClass, match_key};
use sql_ident::quote::{PgEncodingClass, Position, QuoteCtx, needs_quoting_at};
use sql_lexer::{LexState, TokenKind};

/// The custom alias table (`alg/12` SQL-COMPL-03 step 1): keys are a relation's name as the
/// catalog spells it, `schema.name` or the bare `name`; values are the aliases. Compared byte
/// for byte (the user wrote both).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct CustomAliases {
    entries: Vec<(Arc<str>, Arc<str>)>,
}

impl CustomAliases {
    /// Adds (or replaces) the alias of `key` (`schema.name` or `name`).
    pub fn insert(&mut self, key: &str, alias: &str) {
        match self.entries.iter_mut().find(|(k, _)| &**k == key) {
            Some(e) => e.1 = Arc::from(alias),
            None => self.entries.push((Arc::from(key), Arc::from(alias))),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The alias of `schema.name`, else of `name`.
    pub fn find(&self, schema: Option<&str>, name: &str) -> Option<&str> {
        let get = |k: &str| {
            self.entries
                .iter()
                .find(|(key, _)| &**key == k)
                .map(|(_, a)| &**a)
        };
        schema
            .and_then(|s| get(&format!("{s}.{name}")))
            .or_else(|| get(name))
    }
}

/// What an alias is generated for.
#[derive(Debug, Clone, Copy)]
pub struct AliasRequest<'a> {
    pub dialect: &'a DialectCtx,
    /// The server's identifier matching context (collisions, step 6).
    pub ident: &'a IdentCtx,
    /// The session's quoting facts (PostgreSQL's server encoding, step 4).
    pub quote: &'a QuoteCtx,
    /// The relation's schema (custom alias keys), as the catalog spells it.
    pub schema: Option<&'a str>,
    /// The relation's name, unqualified, exactly as the catalog spells it.
    pub name: &'a str,
    /// The names in scope an alias must not collide with: the statement's aliases, relations
    /// and CTEs (the relation's own name excluded: step 6 compares with it).
    pub taken: &'a [Ident],
    pub custom: &'a CustomAliases,
    // ## m5-t33b-fr1
    /// The position needs an alias (another item of the same FROM level already answers to the
    /// name): step 6's "equal to the name → none" gives way to a numeric suffix (`t` → `t2`).
    pub required: bool,
}

/// The highest numeric suffix tried (step 5).
const MAX_SUFFIX: u32 = 499;

/// The alias of the request's relation (module docs), or `None` (equal to the name, or no free
/// alias up to the last suffix).
pub fn generate_alias(r: &AliasRequest<'_>) -> Option<String> {
    let custom = r
        .custom
        .find(r.schema, r.name)
        .filter(|a| valid_word(r.dialect, r.quote, a));
    let cand = match custom {
        Some(a) => a.to_owned(),
        None => {
            let init = initials(r.name);
            if valid_word(r.dialect, r.quote, &init) {
                init
            } else {
                "t".to_owned()
            }
        }
    };
    let own = Ident {
        text: Arc::from(r.name),
        quoted: true,
    };
    let is_own = |s: &str| collides(r.dialect.id, r.ident, &bare(s), &own);
    // Step 6 before the suffix (COMPL-14: `t` for a table named `t` is no alias, not `t2`),
    // unless an alias is required.
    if is_own(&cand) && !r.required {
        return None;
    }
    let clashes = |s: &str| {
        keyword_lookup(r.dialect.id, s).is_some()
            || (is_pg_rule(r.dialect.id)
                && needs_quoting_at(r.dialect.id, s, Position::Alias, r.quote))
            || r.taken
                .iter()
                .any(|t| collides(r.dialect.id, r.ident, &bare(s), t))
    };
    // A suffixed alias equal to the name tries the next number (## m5-t33b-fr1).
    let free = |s: &str| !clashes(s) && !is_own(s);
    if free(&cand) {
        return Some(cand);
    }
    (2..=MAX_SUFFIX)
        .map(|n| format!("{cand}{n}"))
        .find(|s| free(s))
}

fn bare(s: &str) -> Ident {
    Ident {
        text: Arc::from(s),
        quoted: false,
    }
}

/// Steps 2-3: the lowered initials of the name's words.
fn initials(name: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for c in name.chars() {
        if matches!(c, '_' | '-' | ' ' | '.') {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev = None;
            continue;
        }
        let boundary = prev.is_some_and(|p| {
            (p.is_lowercase() && c.is_uppercase()) || (p.is_ascii_digit() != c.is_ascii_digit())
        });
        if boundary && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        cur.push(c);
        prev = Some(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    if words.len() > 1 && matches!(words[0].to_ascii_lowercase().as_str(), "tbl" | "t") {
        words.remove(0);
    }
    words
        .iter()
        .filter_map(|w| w.chars().next())
        .map(simple_lowercase)
        .collect()
}

/// The Unicode **simple** lowercase mapping of `c` (UnicodeData.txt field 13): one code point,
/// never locale-tailored. `İ` (U+0130) maps to `i`; `I` to `i` (never `ı`); `ı` stays.
///
/// For every character but one, Rust's `char::to_lowercase` (locale-independent: Rust has no
/// locale) yields exactly the simple mapping; the one exception is U+0130, whose full mapping
/// (SpecialCasing.txt, unconditional) is `i` + U+0307, so it is mapped here first. A full
/// mapping of more than one code point never reaches the result.
pub fn simple_lowercase(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    if c == '\u{0130}' {
        return 'i';
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "the Unicode simple lowercase of one character (SQL-COMPL-03 step 3): Rust's \
                  char mapping is locale-free and equals UnicodeData's simple mapping except for \
                  U+0130, handled above; a multi-code-point result is refused"
    )]
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

/// Step 4: `s` is a bare identifier of the dialect that names itself: the dialect's lexer reads
/// it as one word, and on PostgreSQL its non-ASCII letters stay bare only on a known multibyte
/// server encoding (the server folds high-bit letters by its locale otherwise, R-M5-52) and
/// no letter is upper case.
pub(crate) fn valid_word(d: &DialectCtx, q: &QuoteCtx, s: &str) -> bool {
    let Some(first) = s.chars().next() else {
        return false;
    };
    if first.is_ascii_digit() || s.contains('\0') {
        return false;
    }
    // MySQL 8.0.32 deprecates unquoted names that start with `$` (## m5-t33b-fr1).
    if first == '$' && matches!(d.id, DialectId::MySql | DialectId::MariaDb) {
        return false;
    }
    let Ok(profile) = sql_dialect::lex_profile(d) else {
        return false;
    };
    let lexed = sql_lexer::lex(s, profile, d.modes, &LexState::Initial);
    if lexed.len() != 1 || lexed.kind(0) != TokenKind::Word || !lexed.errors().is_empty() {
        return false;
    }
    if is_pg_rule(d.id) {
        let multibyte = q.pg_server_encoding == Some(PgEncodingClass::Multibyte);
        s.chars().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || c == '_'
                || c == '$'
                || (!c.is_ascii() && multibyte && c.is_alphabetic() && !c.is_uppercase())
        })
    } else if matches!(
        d.id,
        DialectId::MySql | DialectId::MariaDb | DialectId::Sqlite
    ) {
        true
    } else {
        // No verified rule for other dialects: plain ASCII words only.
        s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    }
}

/// PostgreSQL and the forks that run its identifier rule (as `sql_ident`'s).
fn is_pg_rule(d: DialectId) -> bool {
    use sql_dialect::PgWireFlavor;
    matches!(
        d,
        DialectId::Postgres | DialectId::PgWire(PgWireFlavor::Timescale | PgWireFlavor::Yugabyte)
    )
}

/// Whether the names `a` and `b` may name the same table or alias on the server (module docs):
/// the pinned key rule where both keys are pinned, else any plausible rule (the conservative
/// fold of [`loose_key`]).
pub fn collides(d: DialectId, ident: &IdentCtx, a: &Ident, b: &Ident) -> bool {
    match (
        match_key(d, ident, &a.text, a.quoted, NameClass::Table),
        match_key(d, ident, &b.text, b.quoted, NameClass::Table),
    ) {
        (Ok(ka), Ok(kb)) => ka == kb,
        _ => loose_key(&a.text) == loose_key(&b.text),
    }
}

/// A key under which two names that any plausible server rule compares equal are equal: the
/// Unicode simple lowercase, with the Turkish dotless `ı` taken as `i` (so `I`, `ı`, `İ` and `i`
/// are one letter).
fn loose_key(s: &str) -> String {
    s.chars()
        .map(|c| match simple_lowercase(c) {
            'ı' => 'i',
            l => l,
        })
        .collect()
}
