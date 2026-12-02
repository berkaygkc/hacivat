// ## m3b-t01c-core-seams
//! What the history never keeps (Task 17): bind values (masked once in `prepare_units`),
//! secrets in statements (`PASSWORD '…'`, `IDENTIFIED BY …`), error messages past 4 KiB.
// ## m3b-t17-history
//!
//! The writer redacts every statement before it hashes, fingerprints, caps or stores it
//! (`alg/20` HV-EXEC-12 step 2). The scan knows no dialect (a record carries none), so it reads
//! the text twice, once with backslash escapes inside quotes (MySQL) and once without
//! (standard SQL), and masks the union of what either reading finds: a string the two readings
//! disagree about is masked whichever reading is right.
//!
//! - **The two readings' comments.** The MySQL reading takes `#` as a line comment, `--` only
//!   before whitespace, block comments that do not nest, and the bodies of executable comments
//!   (`/*!80000 … */`, `/*M!100000 … */`) as code. The standard reading takes `--`, and block
//!   comments that nest (PostgreSQL). So an apostrophe in `# Bob's` or in a nested
//!   `/* /* */ it's */` cannot hide the statement after it from both readings.
//! - **Secret keywords.** A word `PASSWORD`, `PASSWD`, `PWD`, `SECRET` or `IDENTIFIED`, or a
//!   word with such an `_`-separated part (`MASTER_PASSWORD`, `client_secret`), arms the rest
//!   of its statement (up to a `;`, or a psql meta-command): every quoted string after it
//!   (`'…'`, `"…"`, `$tag$…$tag$`) is masked. The value right after the keyword is masked even
//!   when it is a bare word (Oracle `IDENTIFIED BY tiger`): after `PASSWORD [=|(]`, after
//!   `IDENTIFIED [WITH plugin] BY|AS [PASSWORD|RANDOM]`, after `REPLACE`, and after
//!   `SET PASSWORD FOR <user> =`. A quoted name (`"password" '…'`, `` `passwd` = '…' ``) arms
//!   like the bare word. Keywords are compared through a fixed table, never locale casing:
//!   ASCII capitals, and `İ`/`ı` read as `I` (`İDENTİFİED`, `ıdentıfıed`).
//! - **Token and key names, SQLCipher keys, secret variables** (## m3b-po-redact, PO M3b-23;
//!   narrowed in fix round 1). Secret parts are also `BEARER`, a bare `TOKEN` or a `TOKEN`
//!   after `ACCESS`, `REFRESH`, `API`, `AUTH`, `BEARER`, `SESSION`, `ID`, `CLIENT`, … (never
//!   `token_type`, `token_count`), and a `KEY` after `API`, `ACCESS`, `SECRET`, `PRIVATE`,
//!   `ENCRYPTION`, `MASTER`, `SIGNING`, `AUTH`, `CLIENT`, `SERVICE`, `LICENSE`, `HMAC` or
//!   `SESSION` (`API_KEY`, `aws_access_key_id`; never a surrogate, table or public key such as
//!   `customer_key`, `idempotency_key`, `public_key`, `PRIMARY KEY`). A type name after a
//!   secret column in DDL (`api_key text`) is never its value. After a `PRAGMA` head (or
//!   `EXPLAIN [QUERY PLAN] PRAGMA`), the pragmas `key`, `rekey`, `hexkey`, `hexrekey` and
//!   `textkey` take a value (`PRAGMA main.key = '…'`); after an `ATTACH` head, so does `KEY`.
//!   A MySQL user variable that is a secret name or ends in `PW`, `PASS`, `PASSPHRASE`, `KEY`
//!   or `TOKEN` (`@pw`, `@db_pass`, `@key`; never `@pass_count` or a system variable `@@…`)
//!   takes a value after `=` or `:=`, and `SELECT '…' INTO @pw` masks the statement's strings
//!   before it.
//! - **Connection strings.** A quoted string with `password`, `passwd`, `pwd=` or `secret` in
//!   it (ASCII case-insensitive), or with a `name=value` pair, a JSON pair (`"access_token":
//!   "…"`, `"apiKey":"…"`) or a SQLite URI key (`?key=`, `&hexkey=`, `textkey=`) whose name is
//!   a secret name as above, or with `Bearer <credential>` (m3b-po fix round 1), or a URI with
//!   a password in its user part
//!   (`postgresql://u:pw@h`), is masked wherever it stands (`CREATE SUBSCRIPTION … CONNECTION`,
//!   `dblink_connect(…)`).
//! - **Comments.** A comment's body is read as code by the same rules (`-- password x`), and
//!   the `password=` values and URI passwords in it are masked in place; the rest of the
//!   comment stays.
//! - **Crypto functions and secret settings.** Every string argument of `crypt`,
//!   `pgp_sym_encrypt`/`pgp_sym_decrypt` (and `_bytea`), `pgp_pub_decrypt` (and `_bytea`),
//!   `encrypt`/`decrypt` (and `_iv`), `AES_ENCRYPT`/`AES_DECRYPT` and
//!   `DES_ENCRYPT`/`DES_DECRYPT` is masked; so is `set_config`'s value when its name has a
//!   secret part (`app.secret`).
//! - **psql meta-commands.** From a `\` outside quotes to the end of its line, the text becomes
//!   its `HvNorm1` form (Task 6): `\name` and one `?` for every argument
//!   (`\connect db u password=…` → `\connect ?`).
//!
//! - **The readings** (## m5-t48-redact, PF-11, R-M5-36). Production runs M3's two readings
//!   unchanged and then the same two again with Task 48's rules, and masks the union, so the
//!   M5 rules only ever add to what M3 masks (`hides_what_m3_hid`). The M5 readings:
//!   - take a Unicode space (U+0085, U+00A0, U+1680, U+2000–U+200B, U+2028, U+2029, U+202F,
//!     U+205F, U+3000, U+FEFF) as white space, so it separates a secret word from its value
//!     (`PASSWORD\u{a0}'…'`). M3's readings keep it inside the word, as PostgreSQL and MySQL
//!     do; a value glued to the next word by one is masked whole by them;
//!   - read a string again as code, its quote style unescaped, when it is a dynamic SQL body
//!     (the statement read `EXECUTE`, `EXEC` or `PREPARE`: `EXECUTE IMMEDIATE '…'`,
//!     `PREPARE s FROM '…'`), or when it mentions `EXECUTE`, `EXEC`, `PREPARE` (a `DO` or
//!     function body) or `IDENTIFIED`. If that reading masks anything, the whole string is
//!     masked and its values are the record's secrets;
//!   - take `Bearer` followed by a tab, a control byte or a Unicode space as a credential's
//!     prefix in a string or a comment;
//!   - take a name whose last part ends with a secret word glued to another (`dbpassword`,
//!     `sslpassword`, `smtp_dbpassword`, `clientsecret`, `newpwd`) as a secret name when it is
//!     assigned (`=`, `:=`, `TO`), quoted or not, and as a secret user variable (`@dbpassword`).
//!
//!   - (fix round 1) compare words with [`kw_fold`] (invisible characters dropped, fullwidth
//!     letters read as ASCII; a zero-width space inside a secret word joins it); read a
//!     `CREATE FUNCTION`/`PROCEDURE` or `DO` body as code; let a re-read body that ends on a
//!     secret word with no value (`'… PASSWORD ' || …`, `format('… %L', …)`) arm the statement
//!     around it; mask a body past [`MAX_DEPTH`] whole (fail closed); map an `INSERT`/`REPLACE`
//!     column list that names a secret onto the values in its position (`VALUES` rows, the
//!     `SELECT` list); read `[password]`, `PRAGMA "key"`, `` @`pw` ``, `name => value` and
//!     `name = f('…')` as value positions; read `Authorization: Basic` and a word joiner like
//!     `Bearer`'s separators; read a quoted body's pairs unescaped, and record an `E'…\'…'`
//!     value unescaped too.
//!   - (fix round 2) separate words at any default-ignorable character unless the join is a
//!     keyword the scan acts on; mask a comment body at [`MAX_DEPTH`] whole; read any
//!     `Authorization:`/`Proxy-Authorization:` scheme's credential and a header named like a
//!     secret (`X-Api-Key: …`); run the string readers on a string's folded copy too; take
//!     column positions past 64 and a bare word in a secret column's place.
//!
//!   A psql meta-command line is normalised with every CR inside it read as a space, so a
//!   lone CR no longer ends it early (`\connect\rpassword=…`). The error scrub masks every
//!   whole occurrence of a secret in the text itself before it renders the masks (with the M5
//!   readings, a Unicode space next to it is no word character). Every reader is linear in the
//!   text (fix round 1, I1/I2: a word ends at its first Unicode space in one pass; a pair or a
//!   `Bearer` value inside a value already taken is not read again).
//!
//! A masked string becomes `'***'`, a masked word `***`. The values found in value positions
//! (and the `password=` values inside connection strings and comments, and the string
//! arguments of the functions above) are the record's *secrets*: the writer also removes them
//! from the error message and the parameter text, since servers quote the failing statement in
//! their errors (MySQL 1064: `near 'BY '…''`). Masking errs towards too much: every string
//! after a secret word in its statement, the next non-keyword word after `PASSWORD`, and a
//! whole string or dollar body that mentions `password` or `secret`.
//!
//! # What redaction does not catch
//!
//! These are known limits (T17 review round 1; m3–m5 are on the PO list; m3's token, `*_KEY`,
//! `PRAGMA key` and `SET @pw` forms are caught since m3b-po). A secret written this way can
//! reach the history file:
//!
//! - **Other secret names** (m3, the rest): a name with none of the parts above
//!   (`OPTIONS (apikey '…')`, `my_token = '…'`, `SET @v = '…'` then `IDENTIFIED BY @v`), and a
//!   value set through a quoted user variable (`` SET @`pw` = '…' ``).
//! - **Short and partial echoes** (fix round 1): the error scrub skips secrets shorter than 4
//!   bytes and replaces only whole occurrences, so a 1–3 byte secret, or one the server glued
//!   to other word characters, stays in the error text.
//! - **URIs** (m4): a password with an unencoded `/`, `#`, `?`, `'` or whitespace ends the
//!   authority early (`postgresql://u:a/b@h`), and a scheme-less `user:password@host` is not
//!   read as a URI. `COPY … PROGRAM 'curl -u u:pw …'` and other shell command lines are kept.
//! - **Error echoes** (m5): the error scrub removes whole secret values only. A server echo cut
//!   short (MySQL's `near '%.80s'` keeps the first 80 characters) keeps the part it shows,
//!   and a string masked only because it follows a secret word, not in value position (the
//!   second of two adjacent strings, `PASSWORD 'a' 'b'`), is masked in the statement but not
//!   removed from the error.
//! - **Bind values** quoted back by the server (`invalid input syntax for type integer:
//!   "…"`): the store never sees the bound value; the run service scrubs it (Task 16).
//! - **Free text and other functions**: a secret in prose (`-- the pw is …`), in a function not
//!   listed above (`hmac(d, '…', 'sha256')`, user-defined functions), or built at run time
//!   (`EXECUTE 'ALTER ROLE r PASSWORD ' || quote_literal(v)`, the value from a column).
//! - **Depth**: code quoted in code, and comments, are read to three levels.
//! - **Dynamic SQL the lexer cannot see** (## m5-t48-redact; ADR 0009 `## m5-t48`): a body
//!   split over a concatenation is read piece by piece (a piece that ends on a secret word arms
//!   the statement, fix round 1, but the pieces after it are not values, so the save warning
//!   stays quiet); a string that runs SQL without the words above (`query_to_xml('…')`,
//!   `dblink_exec('…')`) unless the conninfo rules catch it; a body past the depth limit is
//!   masked whole, but no value in it is read for the error scrub.
//! - **Shapes that need a parser** (m5-t48 fix round 1): `sp_addlogin 'l', '…'`, `COPY …
//!   PROGRAM 'curl -u u:…'`, an unnamed key pair in `VALUES` (`'AKIA…', '…'`), a JSON name
//!   that is no secret name (`"pass"`) or is escaped (`"password"`), a URI password with
//!   an unencoded `/`. Glued token and key names (`apikey`, `authtoken`) are still m3's.

use std::ops::Range;

use sql_dialect::{DialectCtx, DialectId};
use sql_split::hv_norm1;

/// What a masked bare word becomes.
pub(crate) const MASK: &str = "***";
/// What a masked quoted string becomes.
const MASKED_STRING: &str = "'***'";

/// A redacted text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Redacted {
    pub text: String,
    /// Something was masked.
    pub changed: bool,
    /// The secret values found (for [`scrub`]).
    pub secrets: Vec<String>,
}

/// How deep the scan reads code quoted inside code for secret values
/// (`DO $$ … EXECUTE 'ALTER ROLE r PASSWORD ''…''' … $$`).
const MAX_DEPTH: u8 = 3;

/// Masks the secrets in `text` (the module docs).
pub(crate) fn redact(text: &str) -> Redacted {
    redact_at(text, 0, Readings::Full)
}

// ## m5-t48-redact
/// [`redact`] with only the given readings (the identity tests compare the M4b readings with
/// M3's redactor).
#[cfg(test)]
fn redact_with(text: &str, readings: Readings) -> Redacted {
    redact_at(text, 0, readings)
}

// ## m5-t48-redact
/// Which readings a scan runs (module docs, "The readings").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readings {
    /// M3's two readings alone (backslash escapes or not), as M4b shipped them. Only the
    /// identity tests run them alone.
    #[cfg_attr(not(test), allow(dead_code))]
    M4b,
    /// Production: M3's two readings and the two M5 readings (the same two with Task 48's
    /// rules). Their masks are a union, so the M5 readings only ever add to what M3 masks.
    Full,
}

impl Readings {
    /// Each reading's (backslash escapes, M5 rules).
    fn list(self) -> &'static [(bool, bool)] {
        match self {
            Readings::M4b => &[(false, false), (true, false)],
            Readings::Full => &[(false, false), (true, false), (false, true), (true, true)],
        }
    }
}
// ## m5-t48-redact

/// Every reading of `text` (module docs), their masks and secret values added to `masks` and
/// `secrets` with every range shifted by `offset`.
///
/// ## m5-t48-redact (fix round 1)
/// Answers whether a reading ended with its last statement armed by a secret word that no
/// value followed (`ALTER ROLE r PASSWORD `, `… api_key %L)`): a dynamic SQL body built by
/// concatenation or `format` then arms the statement around it ([`Scan::pending`]).
fn scan_into(
    text: &str,
    depth: u8,
    offset: usize,
    readings: Readings,
    masks: &mut Vec<Mask>,
    secrets: &mut Vec<String>,
) -> bool {
    let mut local = Vec::new();
    // ## m5-t48-redact: the M5 readings run after M3's two; the nested reads they share.
    let mut seen = std::collections::HashMap::new();
    let mut pending = false;
    for &reading in readings.list() {
        let mut scan = Scan::new(
            text, reading, readings, depth, &mut local, secrets, &mut seen,
        );
        scan.run();
        pending |= scan.pending();
    }
    masks.extend(local.into_iter().map(|m| Mask {
        range: m.range.start + offset..m.range.end + offset,
        kind: m.kind,
        role: m.role,
        depth: m.depth,
    }));
    pending
}

// ## m5-t48-redact (fix round 1, I1, I2)
#[cfg(test)]
thread_local! {
    /// The bytes the scan's loops examined (the linearity tests read it).
    static STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts `n` bytes examined by a scan loop; a no-op outside tests.
#[inline]
fn tick(n: usize) {
    #[cfg(test)]
    STEPS.with(|s| s.set(s.get() + n as u64));
    let _ = n;
}

/// The bytes examined since the last call, on this thread (tests only).
#[cfg(test)]
fn take_steps() -> u64 {
    STEPS.with(|s| s.replace(0))
}

fn redact_at(text: &str, depth: u8, readings: Readings) -> Redacted {
    redact_hiding(text, depth, readings, None)
}

/// [`redact_at`]; with the M5 readings and `hide` ([`scrub`]'s secrets), every whole
/// occurrence in `text` of one of `hide` or of the secrets found, of [`MIN_SCRUB`] bytes or
/// more, is masked too.
///
/// ## m5-t48-redact
/// Found in the text itself, not only in the redacted text: a mask that covers part of an
/// occurrence (the M5 readings mask more than M3's) would otherwise leave the rest of it,
/// which [`replace_whole`] no longer finds whole (`hides_what_m3_hid` found it).
fn redact_hiding(text: &str, depth: u8, readings: Readings, hide: Option<&[String]>) -> Redacted {
    redact_full(text, depth, readings, hide).0
}

// ## m5-t48-redact (fix round 1)
/// [`redact_at`], and whether the text ended pending ([`scan_into`]).
fn redact_pending(text: &str, depth: u8, readings: Readings) -> (Redacted, bool) {
    redact_full(text, depth, readings, None)
}

/// [`redact_hiding`], and whether the text ended pending ([`scan_into`]).
fn redact_full(
    text: &str,
    depth: u8,
    readings: Readings,
    hide: Option<&[String]>,
) -> (Redacted, bool) {
    let mut masks = Vec::new();
    let mut secrets = Vec::new();
    let pending = scan_into(text, depth, 0, readings, &mut masks, &mut secrets);
    secrets.retain(|s: &String| !s.trim().is_empty() && s != MASK);
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    // ## m5-t48-redact (fix round 2, M6): with the M5 readings, equal secrets are made
    // neighbours first, so `dedup` removes every duplicate (M3's order is kept for its readings).
    if readings == Readings::Full {
        secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    }
    secrets.dedup();
    // ## m5-t48-redact
    if let Some(hide) = hide.filter(|_| readings == Readings::Full) {
        for s in hide.iter().chain(&secrets) {
            if s.len() < MIN_SCRUB {
                continue;
            }
            for range in whole_occurrences(text, s, true) {
                masks.push(Mask {
                    range,
                    kind: Kind::Word,
                    role: Role::Value,
                    depth,
                });
            }
        }
    }
    if masks.is_empty() {
        return (
            Redacted {
                text: text.to_owned(),
                changed: false,
                secrets,
            },
            pending,
        );
    }
    masks.sort_by_key(|m| (m.range.start, std::cmp::Reverse(m.range.end)));
    let mut merged: Vec<Mask> = Vec::with_capacity(masks.len());
    for m in masks {
        match merged.last_mut() {
            Some(last) if m.range.start < last.range.end => {
                if m.range.end > last.range.end || m.kind != last.kind {
                    last.range.end = last.range.end.max(m.range.end);
                    if m.kind != last.kind {
                        last.kind = Kind::Mixed;
                    }
                }
            }
            _ => merged.push(m),
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for m in &merged {
        out.push_str(&text[at..m.range.start]);
        let piece = &text[m.range.clone()];
        match m.kind {
            // ## m5-t48-redact: a lone CR inside the line is a space for `HvNorm1`, whose lexer
            // would end the meta-command there and keep the rest as SQL (`\connect\rpassword=…`
            // became `\connect PASSWORD = …`).
            Kind::Meta if readings == Readings::Full => {
                out.push_str(&hv_norm1(&lone_crs_as_spaces(piece), &psql()).normalized);
            }
            Kind::Meta => out.push_str(&hv_norm1(piece, &psql()).normalized),
            Kind::Word => out.push_str(MASK),
            Kind::String => out.push_str(MASKED_STRING),
            Kind::Mixed if piece.starts_with(['\'', '"', '$']) => out.push_str(MASKED_STRING),
            Kind::Mixed => out.push_str(MASK),
        }
        at = m.range.end;
    }
    out.push_str(&text[at..]);
    (
        Redacted {
            text: out,
            changed: true,
            secrets,
        },
        pending,
    )
}

/// `text` (an error message, the parameter text) redacted, with every one of `secrets`
/// replaced by `***`. Answers whether anything changed.
///
/// ## m3b-po-redact (fix round 1, review I1): only whole occurrences are replaced (a secret
/// that starts or ends with a word character must not continue a longer word there), and
/// only secrets of at least [`MIN_SCRUB`] bytes, so `ERROR 1054 … at line 1` survives a
/// secret `1` and "integer" a secret `int`.
pub(crate) fn scrub(text: &str, secrets: &[String]) -> (String, bool) {
    scrub_with(text, secrets, Readings::Full)
}

// ## m5-t48-redact
/// [`scrub`] with only the given readings (the identity tests).
fn scrub_with(text: &str, secrets: &[String], readings: Readings) -> (String, bool) {
    let r = redact_hiding(text, 0, readings, Some(secrets));
    let mut out = r.text;
    let mut changed = r.changed;
    for s in secrets.iter().chain(&r.secrets) {
        if s.len() < MIN_SCRUB {
            continue;
        }
        // ## m5-t48-redact (fix round 1): with the M5 readings a Unicode space is no word
        // character next to a secret.
        if let Some(next) = replace_whole(&out, s, readings == Readings::Full) {
            out = next;
            changed = true;
        }
    }
    (out, changed)
}

// ## m3b-po-redact (fix round 1, I1)
/// The shortest secret [`scrub`] removes from other text.
const MIN_SCRUB: usize = 4;

// ## m3b-po-redact (fix round 1, I1)
/// `out` with every whole occurrence of `s` replaced by [`MASK`]; `None` when there is none.
fn replace_whole(out: &str, s: &str, m5: bool) -> Option<String> {
    // ## m5-t48-redact: the occurrences are found by `whole_occurrences` (same rules).
    let found = whole_occurrences(out, s, m5);
    if found.is_empty() {
        return None;
    }
    let mut res = String::with_capacity(out.len());
    let mut at = 0;
    for r in found {
        res.push_str(&out[at..r.start]);
        res.push_str(MASK);
        at = r.end;
    }
    res.push_str(&out[at..]);
    Some(res)
}

// ## m3b-po-redact (fix round 1, I1); ## m5-t48-redact: split out of `replace_whole`.
/// The whole occurrences of `s` in `out`, left to right, never overlapping: a secret that starts
/// or ends with a word character does not continue a longer word there.
///
/// ## m5-t48-redact (fix round 1)
/// With `m5`, a Unicode space ([`unicode_space_len`]) next to the occurrence is no word
/// character (`near 's3cret\u{a0}'`).
///
/// ## m5-ci-5
/// With `m5`, overlapping whole occurrences are found too and merged into one range: the
/// leftmost occurrence alone can start before the secret itself (`password=password=` read in
/// `password=password=password=` starts at the key), and the secret's tail then stayed after
/// it. They are found in one pass ([`all_occurrences`]), so the scrub stays linear.
fn whole_occurrences(out: &str, s: &str, m5: bool) -> Vec<Range<usize>> {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
    let (b, sb) = (out.as_bytes(), s.as_bytes());
    let mut found: Vec<Range<usize>> = Vec::new();
    let (Some(&first), Some(&last)) = (sb.first(), sb.last()) else {
        return found;
    };
    let whole = |i: usize, j: usize| {
        let open = i == 0
            || !word(first)
            || !word(b[i - 1])
            || (m5
                && ((i >= 2 && unicode_space_len(b, i - 2) == Some(2))
                    || (i >= 3 && unicode_space_len(b, i - 3) == Some(3))));
        let close =
            j == b.len() || !word(last) || !word(b[j]) || (m5 && unicode_space_len(b, j).is_some());
        tick(1);
        open && close
    };
    // ## m5-ci-5
    if m5 {
        for i in all_occurrences(b, sb) {
            let j = i + sb.len();
            if !whole(i, j) {
                continue;
            }
            match found.last_mut() {
                Some(prev) if i < prev.end => prev.end = j,
                _ => found.push(i..j),
            }
        }
        return found;
    }
    let mut from = 0;
    while let Some(p) = out[from..].find(s) {
        let i = from + p;
        let j = i + s.len();
        if whole(i, j) {
            found.push(i..j);
            from = j;
        } else {
            from = i + s.chars().next().map_or(1, char::len_utf8);
        }
    }
    found
}

// ## m5-ci-5
/// The start of every occurrence of `needle` (not empty) in `hay`, overlapping ones too, left to
/// right, in `O(hay + needle)` (Knuth–Morris–Pratt). On UTF-8 text a match of a UTF-8 needle
/// always starts and ends on character boundaries.
fn all_occurrences(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    // `border[k]`: the length of the longest proper border of `needle[..=k]`.
    let mut border = vec![0usize; needle.len()];
    let mut k = 0;
    for q in 1..needle.len() {
        while k > 0 && needle[q] != needle[k] {
            k = border[k - 1];
        }
        if needle[q] == needle[k] {
            k += 1;
        }
        border[q] = k;
    }
    let mut starts = Vec::new();
    let mut k = 0;
    for (e, &c) in hay.iter().enumerate() {
        while k > 0 && c != needle[k] {
            k = border[k - 1];
        }
        if c == needle[k] {
            k += 1;
        }
        if k == needle.len() {
            starts.push(e + 1 - k);
            k = border[k - 1];
        }
    }
    starts
}

fn psql() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    String,
    Word,
    Meta,
    Mixed,
}

#[derive(Debug, Clone)]
struct Mask {
    range: Range<usize>,
    kind: Kind,
    // ## m4b-t06-secrets (named exception, alg/28 C9): why the range is masked. Only
    // [`secret_spans`] reads it; `redact` and `scrub` ignore it.
    role: Role,
    // ## m4b-t06-secrets (fix round 1, I1): the depth of the scan that masked it (0: the text
    // itself; more: a comment body or code quoted in code). [`secret_spans`] reports a bare
    // word found at depth > 0 (comment prose) as `Armed`.
    depth: u8,
}

// ## m4b-t06-secrets (named exception, alg/28 C9)
/// Why a range is masked: a value position is a secret literal; another string of an armed
/// statement only shares its statement with one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// The value right after a secret keyword, a crypto function's string argument, a secret
    /// setting's value, or what `INTO @pw` assigns.
    Value,
    /// A `password=` value or a URI password inside a comment.
    Connection,
    /// A whole string masked because it looks like a connection string; its values are found
    /// by [`secret_spans`].
    Conninfo,
    /// A psql meta-command line; its `password=` values are found by [`secret_spans`].
    Meta,
    /// Another string of a statement a secret word armed.
    Armed,
    // ## m5-t48-redact
    /// A whole string masked because the code in it, read again, has a secret: a dynamic SQL
    /// body (`code`: after `EXECUTE`, `EXEC` or `PREPARE`, or a body that runs one), or a string
    /// that mentions `IDENTIFIED`. [`secret_spans`] reads it again for its values; in a `code`
    /// body a bare word in value position counts too.
    Dynamic { code: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok {
    /// Whitespace, and in the MySQL reading the `/*!80000` / `/*M!` opener and its `*/`.
    Space,
    /// A comment; `inner` is its body.
    Comment {
        inner: (usize, usize),
    },
    /// A quoted string (`'…'`, `"…"`) or a dollar body; `inner` is its content.
    String {
        inner: (usize, usize),
    },
    /// A backquoted identifier.
    Ident,
    Word,
    Number,
    /// `\` outside quotes to the end of the line.
    Meta,
    Semicolon,
    Punct(u8),
}

/// What the scan expects after a secret keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    Nothing,
    /// The value after `PASSWORD`-like words: `=` and `(` may come first; a keyword ends it.
    Value,
    /// The value after `IDENTIFIED … BY`, `AS` or `REPLACE`: any word but `PASSWORD`/`RANDOM`.
    StrictValue,
    /// After `IDENTIFIED`: `WITH plugin`, then `BY` or `AS`.
    Identified,
    /// After `IDENTIFIED WITH`: the plugin's name.
    Plugin,
    /// After `PASSWORD FOR`: the user, up to `=`.
    UserThenEq,
    // ## m5-t48-redact
    /// After a name that ends with a secret word glued to another (`dbpassword`,
    /// `sslpassword`): `=`, `:=` or `TO` makes what follows a value; anything else ends it.
    Assign,
}

/// A function whose string arguments carry secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallKind {
    /// Every string argument is a key or a password (`crypt`, `pgp_sym_encrypt`, …).
    Crypto,
    /// `set_config(name, value, local)`: the value, when the name names a secret.
    SetConfig,
}

#[derive(Debug, Clone, Copy)]
struct Call {
    kind: CallKind,
    /// Parentheses open inside the call (1 = its own argument list).
    depth: u32,
    /// The argument at depth 1 being read.
    arg: u32,
    /// `set_config`'s first argument names a secret.
    secret_key: bool,
    // ## m4b-t06-secrets (fix round 1, m2): the arguments (bit i = argument i, at depth 1)
    // that are the key or password; [`secret_spans`] reports only those as values.
    key_args: u8,
}

struct Scan<'a> {
    text: &'a str,
    bytes: &'a [u8],
    backslash: bool,
    depth: u8,
    at: usize,
    masks: &'a mut Vec<Mask>,
    secrets: &'a mut Vec<String>,
    armed: bool,
    identified: bool,
    expect: Expect,
    /// MySQL reading: executable comments (`/*!…`, `/*M!…`) open around the cursor.
    exec: u32,
    /// A secret-carrying function name was read; its `(` comes next.
    pending_call: Option<CallKind>,
    call: Option<Call>,
    // ## m3b-po-redact (PO M3b-23)
    /// The statement's first word (`PRAGMA`, `ATTACH`, …), once read.
    head: Option<Head>,
    // ## m3b-po-redact (fix round 1, m3)
    /// The statement read `INTO` (MySQL `SELECT … INTO @pw`).
    into: bool,
    /// The statement's strings so far, unmasked: a later `INTO @<secret>` masks them.
    strings: Vec<(Range<usize>, (usize, usize))>,
    // ## m4b-t06-secrets (named exception, C9)
    /// The word that set [`Expect::Value`] names the value itself (`PASSWORD`, `api_key`),
    /// not something about it (`password_hash`): [`secret_spans`] reports only the former.
    named: bool,
    // ## m4b-t06-secrets (fix round 1, m2)
    /// The key arguments of the call named last ([`Call::key_args`]).
    pending_key_args: u8,
    // ## m5-t48-redact
    /// This reading applies Task 48's rules (module docs, "The readings").
    m5: bool,
    /// The readings a nested scan (a comment body, code quoted in code) runs.
    readings: Readings,
    /// M5 readings: the statement read `EXECUTE`, `EXEC` or `PREPARE`, so its strings are
    /// dynamic SQL bodies.
    dynamic: bool,
    /// The nested reads a reading of this text already made, by range, with whether each
    /// ended pending ([`scan_into`]): the same range reads the same way in every reading, so
    /// with [`Readings::Full`] the next reading reuses it (four readings would read each
    /// comment sixteen times, and code quoted three deep 512 times).
    seen: &'a mut std::collections::HashMap<(usize, usize, Nested), bool>,
    // ## m5-t48-redact (fix round 1)
    /// The statement read a value (a `Value` mask) since a secret word last armed it.
    valued: bool,
    /// M5 readings: the statement was armed by a re-read body that ended pending; its masked
    /// strings are recorded as secrets too.
    dyn_armed: bool,
    /// M5 readings: `CREATE FUNCTION`/`PROCEDURE` or `DO` was read, so a string after `AS`
    /// (or the `DO` body) is code.
    routine: bool,
    /// M5 readings: an `INSERT`/`REPLACE` column list and the values matched to it.
    ins: Ins,
}

// ## m5-t48-redact (fix round 1, I3)
/// Where an `INSERT`/`REPLACE` (or `MERGE … INSERT`) statement is, for the M5 readings: a
/// column that names a secret (`password`, `api_key`, `dbpassword`) makes the value in its
/// position of each `VALUES` row, or of the `SELECT` list, a value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Ins {
    phase: InsPhase,
    /// Parentheses open inside the column list, a `VALUES` row or the `SELECT` list.
    depth: u32,
    /// The position being read (column, value).
    idx: u32,
    /// Bit i: column i names a secret. ## m5-t48-redact (fix round 2, I-A): it grows with the
    /// column list, so no position fails open (it was capped at 64).
    secret: Vec<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum InsPhase {
    #[default]
    Off,
    /// `INSERT`/`REPLACE` read: its column list's `(` may come.
    Table,
    /// Inside the column list.
    Cols,
    /// After the column list: `VALUES` or `SELECT` may come.
    AfterCols,
    /// Inside `VALUES` rows.
    Values,
    /// Inside the `SELECT` list.
    Select,
}

impl Ins {
    /// The position being read is a secret column's value.
    fn slot(&self) -> bool {
        match self.phase {
            InsPhase::Values => self.depth >= 1 && self.secret_at(self.idx),
            InsPhase::Select => self.secret_at(self.idx),
            _ => false,
        }
    }

    // ## m5-t48-redact (fix round 2, I-A)
    /// Column `idx` names a secret.
    fn secret_at(&self, idx: u32) -> bool {
        let i = idx as usize;
        self.secret
            .get(i / 64)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    /// Marks column `idx` as one that names a secret.
    fn mark(&mut self, idx: u32) {
        let i = idx as usize;
        if self.secret.len() <= i / 64 {
            self.secret.resize(i / 64 + 1, 0);
        }
        self.secret[i / 64] |= 1 << (i % 64);
    }
}

// ## m5-t48-redact
/// What a nested read ([`Scan::first_read`]) reads again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Nested {
    /// A comment body.
    Comment,
    /// A connection string's code, for its secret values.
    Conninfo,
    /// A dynamic SQL body ([`Scan::dynamic_body`]), unescaped with backslash escapes or not,
    /// and whether it is code ([`Role::Dynamic`]).
    Dynamic { backslash: bool, code: bool },
}

// ## m3b-po-redact (PO M3b-23)
/// What a statement's first word says about the words after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Head {
    /// `PRAGMA`: SQLCipher's `key`/`rekey`/`hexkey`/`hexrekey`/`textkey` take a key.
    Pragma,
    /// `ATTACH`: SQLCipher's `KEY '…'` is the attached database's key.
    Attach,
    Other,
}

impl<'a> Scan<'a> {
    /// `reading`: (backslash escapes, Task 48's rules).
    fn new(
        text: &'a str,
        (backslash, m5): (bool, bool),
        readings: Readings,
        depth: u8,
        masks: &'a mut Vec<Mask>,
        secrets: &'a mut Vec<String>,
        seen: &'a mut std::collections::HashMap<(usize, usize, Nested), bool>,
    ) -> Self {
        Scan {
            text,
            bytes: text.as_bytes(),
            backslash,
            depth,
            at: 0,
            masks,
            secrets,
            armed: false,
            identified: false,
            expect: Expect::Nothing,
            exec: 0,
            pending_call: None,
            call: None,
            head: None,
            into: false,
            strings: Vec::new(),
            named: false,
            pending_key_args: 0,
            m5,
            readings,
            dynamic: false,
            seen,
            valued: false,
            dyn_armed: false,
            routine: false,
            ins: Ins::default(),
        }
    }

    // ## m5-t48-redact
    /// The nested read `read` of `range`: run always with M3's readings alone (byte-identical
    /// to M3, duplicate secrets included), and once per range and kind with
    /// [`Readings::Full`], where a later reading gets the first one's answer (whether it ended
    /// pending).
    fn nested_read(
        &mut self,
        range: (usize, usize),
        what: Nested,
        read: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        let key = (range.0, range.1, what);
        if self.readings == Readings::Full
            && let Some(&pending) = self.seen.get(&key)
        {
            return pending;
        }
        let pending = read(self);
        if self.readings == Readings::Full {
            self.seen.insert(key, pending);
        }
        pending
    }

    fn run(&mut self) {
        while let Some((tok, range)) = self.next() {
            self.step(tok, range);
        }
    }

    // ## m5-t48-redact (fix round 1)
    /// The last statement read is armed by a secret word and no value followed it.
    fn pending(&self) -> bool {
        self.armed && !self.valued
    }

    fn reset(&mut self) {
        self.armed = false;
        self.identified = false;
        self.expect = Expect::Nothing;
        self.pending_call = None;
        self.call = None;
        self.head = None;
        self.into = false;
        self.strings.clear();
        // ## m5-t48-redact
        self.dynamic = false;
        self.valued = false;
        self.dyn_armed = false;
        self.routine = false;
        self.ins = Ins::default();
    }

    fn mask(&mut self, range: Range<usize>, kind: Kind, role: Role) {
        let depth = self.depth;
        // ## m5-t48-redact (fix round 1)
        if role == Role::Value {
            self.valued = true;
        }
        self.masks.push(Mask {
            range,
            kind,
            role,
            depth,
        });
    }

    fn secret(&mut self, s: &str) {
        self.secrets.push(s.to_owned());
    }

    fn step(&mut self, tok: Tok, range: Range<usize>) {
        let piece = &self.text[range.clone()];
        if !matches!(tok, Tok::Space | Tok::Comment { .. }) {
            self.track_call(tok);
            // ## m5-t48-redact (fix round 1, I3)
            if self.m5 && self.ins.phase != InsPhase::Off {
                self.track_insert(tok, piece);
            }
        }
        match tok {
            Tok::Space => {}
            Tok::Comment { inner } => self.comment(inner),
            Tok::Semicolon => self.reset(),
            Tok::Meta => {
                self.mask(range.clone(), Kind::Meta, Role::Meta);
                for v in key_values(piece) {
                    self.secret(v);
                }
                // `\set pw …`, `\c "conninfo"`: every argument of three or more characters.
                for arg in piece.split_whitespace().skip(1) {
                    let arg = arg.trim_matches(|c| c == '\'' || c == '"');
                    if arg.len() >= 3 {
                        self.secret(arg);
                    }
                }
                self.reset();
            }
            Tok::String { inner } => {
                let content = &self.text[inner.0..inner.1];
                // ## m5-t48-redact (fix round 1, I3): a secret column's position in a row.
                let slot = self.m5 && self.ins.slot();
                let value = matches!(self.expect, Expect::Value | Expect::StrictValue) || slot;
                // `"password" 'pw'` (a quoted option or column name): the name arms like the
                // bare keyword and stays as it is.
                if !value && self.bytes[range.start] == b'"' && is_secret_word(&self.kw(content)) {
                    self.armed = true;
                    self.valued = false;
                    self.expect = Expect::Value;
                    // ## m4b-t06-secrets (named exception, C9)
                    self.named = names_a_value(&self.kw(content));
                    return;
                }
                // ## m5-t48-redact: `"dbPassword" = '…'`, as the bare glued name.
                if self.m5
                    && !value
                    && self.bytes[range.start] == b'"'
                    && glued_secret_name(&self.kw(content))
                {
                    self.expect = Expect::Assign;
                    self.named = true;
                    return;
                }
                // ## m5-t48-redact (fix round 1): SQLite's `PRAGMA "key" = '…'`,
                // `PRAGMA main."rekey" = '…'`.
                if self.m5
                    && !value
                    && self.bytes[range.start] == b'"'
                    && self.head == Some(Head::Pragma)
                    && SQLCIPHER_PRAGMAS.contains(&self.kw(content).as_str())
                {
                    self.armed = true;
                    self.valued = false;
                    self.expect = Expect::Value;
                    self.named = true;
                    return;
                }
                // ## m4b-t06-secrets (named exception, C9)
                let value_role = if slot { Role::Value } else { self.value_role() };
                // ## m4b-t06-secrets (fix round 1, m2): a call's key argument, never its data,
                // options or a nested call's argument (`crypt('pw', gen_salt('bf'))`).
                let key_arg = self.call.is_some_and(|c| match c.kind {
                    CallKind::SetConfig => true,
                    CallKind::Crypto => c.depth == 1 && c.arg < 8 && c.key_args & (1 << c.arg) != 0,
                });
                // ## m5-t48-redact (fix round 1): the content with its quote style unescaped
                // (`E'…\'…'`, a body's `''…''`), when that differs.
                let unescaped = if self.m5 {
                    let has_escape = content.contains('\\')
                        || matches!(self.bytes[range.start], b'\'' | b'"')
                            && content
                                .as_bytes()
                                .windows(2)
                                .any(|w| w == [self.bytes[range.start]; 2]);
                    has_escape
                        .then(|| unescape(content.as_bytes(), self.bytes[range.start], true))
                        .flatten()
                        .map(|u| u.text)
                        .filter(|u| u != content)
                } else {
                    None
                };
                if value {
                    self.secret(content);
                    if let Some(u) = &unescaped {
                        self.secret(u);
                    }
                }
                let in_call = self.call_string(content);
                let mut conninfo = looks_like_conninfo(content, self.m5);
                // ## m5-t48-redact (fix round 1): a body's pairs read unescaped
                // (`AS '… api_key = ''…'' …'`).
                if let Some(u) = &unescaped
                    && looks_like_conninfo(u, true)
                {
                    conninfo = true;
                    let mut found: Vec<String> =
                        key_values(u).into_iter().map(str::to_owned).collect();
                    found.extend(string_secrets(u, true).into_iter().map(str::to_owned));
                    found.extend(uri_password(u).map(str::to_owned));
                    self.secrets.extend(found);
                }
                // ## m5-t48-redact (fix round 2, M3): the string readers on the content with
                // its invisible characters dropped and fullwidth letters read as ASCII
                // (`'pass\u{200b}word=…'`, `'Ｂｅａｒｅｒ …'`). The values are recorded as read
                // there; the save warning does not see them (a residual).
                if self.m5
                    && content.bytes().any(|c| c >= 0xc0)
                    && let Some(folded) = fold_text(content)
                    && looks_like_conninfo(&folded, true)
                {
                    conninfo = true;
                    let mut found: Vec<String> =
                        key_values(&folded).into_iter().map(str::to_owned).collect();
                    found.extend(string_secrets(&folded, true).into_iter().map(str::to_owned));
                    found.extend(uri_password(&folded).map(str::to_owned));
                    self.secrets.extend(found);
                }
                let mut pending = false;
                if conninfo {
                    for v in key_values(content) {
                        self.secret(v);
                    }
                    // ## m3b-po-redact (fix round 1, I2, m1, m3)
                    for v in string_secrets(content, self.m5) {
                        self.secret(v);
                    }
                    if let Some(pw) = uri_password(content) {
                        self.secret(pw);
                    }
                    // Code quoted in code: its own secret values, quotes unescaped.
                    // ## m5-t48-redact: once per range ([`Scan::nested_read`]).
                    if self.depth < MAX_DEPTH {
                        let read = self.nested_read(
                            (range.start, range.end),
                            Nested::Conninfo,
                            |s: &mut Self| {
                                // A dollar body is code as it stands; a quoted string doubles its
                                // quote.
                                let unquoted = match s.bytes[range.start] {
                                    b'\'' => content.replace("''", "'"),
                                    b'"' => content.replace("\"\"", "\""),
                                    _ => content.to_owned(),
                                };
                                let (inner, pending) =
                                    redact_pending(&unquoted, s.depth + 1, s.readings);
                                s.secrets.extend(inner.secrets);
                                pending
                            },
                        );
                        // ## m5-t48-redact (fix round 1): the M5 readings only.
                        pending |= self.m5 && read;
                    }
                }
                // ## m5-t48-redact
                if self.m5 {
                    pending |= self.dynamic_body(range.clone(), content);
                }
                // ## m5-t48-redact (fix round 1): a body that ends on a secret word with no
                // value (`EXECUTE 'ALTER ROLE r PASSWORD ' || quote_literal('…')`,
                // `format('… PASSWORD %L', …)`) arms the statement around it.
                if pending && !self.armed {
                    self.armed = true;
                    self.dyn_armed = true;
                }
                if self.armed || value || conninfo || in_call {
                    // ## m4b-t06-secrets (named exception, C9)
                    let role = if (in_call && key_arg) || (value && value_role == Role::Value) {
                        Role::Value
                    } else if conninfo {
                        Role::Conninfo
                    } else {
                        Role::Armed
                    };
                    // ## m5-t48-redact (fix round 1): what such a body arms is a value for the
                    // error scrub.
                    if self.dyn_armed && role == Role::Armed {
                        self.secret(content);
                    }
                    self.mask(range, Kind::String, role);
                } else {
                    // ## m3b-po-redact (fix round 1, m3)
                    self.strings.push((range, inner));
                }
                self.after_value();
            }
            Tok::Ident
                if !matches!(self.expect, Expect::Value | Expect::StrictValue)
                    && is_secret_word(&self.kw(piece.trim_matches('`'))) =>
            {
                // `` `password` = 'pw' ``: as the bare keyword.
                self.armed = true;
                self.valued = false;
                self.expect = Expect::Value;
                // ## m4b-t06-secrets (named exception, C9)
                self.named = names_a_value(&self.kw(piece.trim_matches('`')));
            }
            // ## m5-t48-redact (fix round 1): MySQL's quoted user variable, `` @`pw` := '…' ``.
            Tok::Ident
                if self.m5
                    && range.start >= 1
                    && self.bytes[range.start - 1] == b'@'
                    && (range.start < 2 || self.bytes[range.start - 2] != b'@')
                    && {
                        let upper = self.kw(piece.trim_matches('`'));
                        is_secret_variable(&upper) || glued_secret_name(&upper)
                    } =>
            {
                let upper = self.kw(piece.trim_matches('`'));
                self.secret_variable(&upper);
            }
            // ## m5-t48-redact: `` `dbpassword` = '…' ``, as the bare glued name.
            Tok::Ident
                if self.m5
                    && !matches!(self.expect, Expect::Value | Expect::StrictValue)
                    && glued_secret_name(&self.kw(piece.trim_matches('`'))) =>
            {
                self.expect = Expect::Assign;
                self.named = true;
            }
            Tok::Ident | Tok::Number => {
                // ## m5-t48-redact (fix round 1, I3): a bare value in a secret column's place.
                let slot = self.m5 && self.ins.slot();
                if slot || matches!(self.expect, Expect::Value | Expect::StrictValue) {
                    self.secret(piece);
                    let role = if slot { Role::Value } else { self.value_role() };
                    self.mask(range, Kind::Word, role);
                }
                self.after_value();
            }
            Tok::Punct(b) => match (self.expect, b) {
                (Expect::Value | Expect::StrictValue, b'=' | b'(') => {}
                // `U&'…'`: the `&` of the Unicode string prefix.
                (Expect::Value | Expect::StrictValue, b'&')
                    if matches!(self.bytes.get(range.end), Some(b'\'' | b'"')) => {}
                // ## m3b-po-redact (PO M3b-23): MySQL's `@pw := '…'`.
                (Expect::Value | Expect::StrictValue, b':')
                    if self.bytes.get(range.end) == Some(&b'=') => {}
                // ## m5-t48-redact (fix round 1): a bracketed name's `]` (`[password] = …`,
                // `PRAGMA [key] = …`) and a named argument's `=>` (`f(dbpassword => …)`).
                (Expect::Value | Expect::StrictValue | Expect::Assign, b']') if self.m5 => {}
                (Expect::Value | Expect::StrictValue, b'>')
                    if self.m5 && range.start >= 1 && self.bytes[range.start - 1] == b'=' => {}
                (Expect::UserThenEq, b'=') => self.expect = Expect::Value,
                // ## m5-t48-redact: `dbpassword = …`, `@x := …` style `:=`.
                (Expect::Assign, b'=') => {
                    self.armed = true;
                    self.valued = false;
                    self.expect = Expect::Value;
                }
                (Expect::Assign, b':') if self.bytes.get(range.end) == Some(&b'=') => {}
                (Expect::UserThenEq | Expect::Plugin, _) => {}
                _ => self.expect = Expect::Nothing,
            },
            Tok::Word => self.word(piece, range),
        }
    }

    // ## m5-t48-redact (fix round 1)
    /// `w` uppercased for keyword comparison: [`kw_upper`] in M3's readings, [`kw_fold`] (which
    /// also drops invisible characters and folds fullwidth letters) in the M5 readings.
    fn kw(&self, w: &str) -> String {
        if self.m5 { kw_fold(w) } else { kw_upper(w) }
    }

    // ## m5-t48-redact (fix round 1, I3)
    /// Follows an `INSERT`/`REPLACE` column list and the rows or `SELECT` list after it
    /// (punctuation and quoted names; [`Scan::word`] reads the words).
    fn track_insert(&mut self, tok: Tok, piece: &str) {
        if self.ins.phase == InsPhase::Cols
            && self.ins.depth == 1
            && matches!(tok, Tok::Ident | Tok::String { .. })
        {
            let name = piece.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'));
            self.insert_column(name);
            return;
        }
        let ins = &mut self.ins;
        match (ins.phase, tok) {
            (InsPhase::Table, Tok::Punct(b'(')) => {
                ins.phase = InsPhase::Cols;
                ins.depth = 1;
                ins.idx = 0;
            }
            (InsPhase::Cols, Tok::Punct(b'(')) => ins.depth += 1,
            (InsPhase::Cols, Tok::Punct(b')')) => {
                ins.depth = ins.depth.saturating_sub(1);
                if ins.depth == 0 {
                    ins.phase = InsPhase::AfterCols;
                }
            }
            (InsPhase::Cols, Tok::Punct(b',')) if ins.depth == 1 => ins.idx += 1,
            (InsPhase::Values | InsPhase::Select, Tok::Punct(b'(')) => {
                ins.depth += 1;
                if ins.phase == InsPhase::Values && ins.depth == 1 {
                    ins.idx = 0;
                }
            }
            (InsPhase::Values | InsPhase::Select, Tok::Punct(b')')) => {
                ins.depth = ins.depth.saturating_sub(1);
            }
            (InsPhase::Values, Tok::Punct(b',')) if ins.depth == 1 => ins.idx += 1,
            (InsPhase::Select, Tok::Punct(b',')) if ins.depth == 0 => ins.idx += 1,
            _ => {}
        }
    }

    // ## m5-t48-redact (fix round 1, I3)
    /// A name in an `INSERT` column list at the current position: one that names a secret's
    /// value (`password`, `api_key`, `dbpassword`) marks the position and arms the statement.
    fn insert_column(&mut self, name: &str) {
        let upper = self.kw(name);
        if names_a_value(&upper) {
            let idx = self.ins.idx;
            self.ins.mark(idx);
            self.armed = true;
            self.valued = false;
        }
    }

    /// Follows the argument list of a secret-carrying call (`crypt(…)`, `set_config(…)`).
    fn track_call(&mut self, tok: Tok) {
        if let Some(kind) = self.pending_call.take()
            && tok == Tok::Punct(b'(')
        {
            self.call = Some(Call {
                kind,
                depth: 0,
                arg: 0,
                secret_key: false,
                // ## m4b-t06-secrets (fix round 1, m2)
                key_args: self.pending_key_args,
            });
        }
        let Some(call) = self.call.as_mut() else {
            return;
        };
        match tok {
            Tok::Punct(b'(') => call.depth += 1,
            Tok::Punct(b')') => {
                call.depth = call.depth.saturating_sub(1);
                if call.depth == 0 {
                    self.call = None;
                }
            }
            Tok::Punct(b',') if call.depth == 1 => call.arg += 1,
            _ => {}
        }
    }

    /// A string inside a secret-carrying call: whether it is masked (and then a secret).
    fn call_string(&mut self, content: &str) -> bool {
        let Some(call) = self.call.as_mut() else {
            return false;
        };
        let hide = match call.kind {
            CallKind::Crypto => true,
            CallKind::SetConfig if call.depth == 1 && call.arg == 0 => {
                call.secret_key = names_a_secret(content);
                false
            }
            CallKind::SetConfig => call.depth == 1 && call.arg == 1 && call.secret_key,
        };
        if hide {
            self.secret(content);
        }
        hide
    }

    /// A comment's body is read as code (`-- password x`, `/* … IDENTIFIED BY … */`, the
    /// standard reading of `/*!… */`), and the `password=` values and URI passwords in it are
    /// masked in place. The comment does not change the statement around it.
    fn comment(&mut self, inner: (usize, usize)) {
        let text = self.text;
        let body = &text[inner.0..inner.1];
        // ## m5-t48-redact (fix round 2, M1): fail closed: in the M5 readings a comment body at
        // the depth limit, which is not read, is masked whole.
        if self.depth >= MAX_DEPTH && self.m5 && inner.1 > inner.0 {
            self.mask(inner.0..inner.1, Kind::Word, Role::Armed);
        }
        // ## m5-t48-redact: once per range ([`Scan::nested_read`]).
        if self.depth < MAX_DEPTH {
            self.nested_read(inner, Nested::Comment, |s: &mut Self| {
                scan_into(
                    body,
                    s.depth + 1,
                    inner.0,
                    s.readings,
                    &mut *s.masks,
                    &mut *s.secrets,
                );
                false
            });
        }
        let mut found: Vec<&str> = key_values(body);
        found.extend(uri_password(body));
        // ## m3b-po-redact (fix round 1, I2)
        found.extend(string_secrets(body, self.m5));
        for v in found {
            if v.is_empty() {
                continue;
            }
            let start = inner.0 + (v.as_ptr() as usize - body.as_ptr() as usize);
            self.mask(start..start + v.len(), Kind::Word, Role::Connection);
            self.secret(v);
        }
    }

    // ## m5-t48-redact
    /// M5 readings: a string that is code is read again, with its quotes unescaped (a doubled
    /// quote is one; in the backslash reading a backslash escapes the next character), by the
    /// same rules and readings, one level deeper (to [`MAX_DEPTH`]). A string is code when the
    /// statement read `EXECUTE`, `EXEC` or `PREPARE` (`EXECUTE IMMEDIATE '…'`, `PREPARE s FROM
    /// '…'`, `EXEC('…')`) or is a routine body (`CREATE FUNCTION … AS '…'`, `DO '…'`), or when
    /// it mentions `EXECUTE`, `EXEC` or `PREPARE` (a body that runs dynamic SQL) or
    /// `IDENTIFIED`. If that reading masks anything, the whole string is masked and its secret
    /// values are the record's.
    ///
    /// ## m5-t48-redact (fix round 1)
    /// Fails closed at the depth limit: a body that would be read again past [`MAX_DEPTH`] is
    /// masked whole. Answers whether the body ended pending ([`scan_into`]).
    fn dynamic_body(&mut self, range: Range<usize>, content: &str) -> bool {
        let code = match (self.dynamic || self.routine, mentions_code(content)) {
            (true, _) => true,
            (false, Some(code)) => code,
            (false, None) => return false,
        };
        if self.depth >= MAX_DEPTH {
            self.mask(range, Kind::String, Role::Dynamic { code });
            return false;
        }
        let quote = self.bytes[range.start];
        // Without a backslash in it, both M5 readings unescape the body alike: read it once.
        let backslash = self.backslash && content.contains('\\');
        let mut found = false;
        let pending = self.nested_read(
            (range.start, range.end),
            Nested::Dynamic { backslash, code },
            |s: &mut Self| {
                let Some(body) = unescape(content.as_bytes(), quote, backslash) else {
                    return false;
                };
                let mut masks = Vec::new();
                let pending = scan_into(
                    &body.text,
                    s.depth + 1,
                    0,
                    s.readings,
                    &mut masks,
                    &mut *s.secrets,
                );
                found = !masks.is_empty();
                pending
            },
        );
        // The first reading of this range masked it (a later one finds it read).
        if found {
            self.mask(range, Kind::String, Role::Dynamic { code });
        }
        pending
    }

    /// After a value: `IDENTIFIED BY 'x' REPLACE 'y'` keeps the `IDENTIFIED` chain alive.
    fn after_value(&mut self) {
        self.expect = match self.expect {
            Expect::Plugin => Expect::Identified,
            Expect::UserThenEq => Expect::UserThenEq,
            _ => Expect::Nothing,
        };
    }

    // ## m5-t48-redact (fix round 1): split out of `word` for `` @`pw` `` too.
    /// A MySQL user variable named like a secret (`@pw`, `@password`, `@api_key`; never a
    /// system variable `@@…`): what is assigned to it is the value, and the rest of the
    /// statement is armed.
    fn secret_variable(&mut self, upper: &str) {
        // ## m4b-t06-secrets (named exception, C9): `@pw`, `@db_pass`, `@api_key` name the
        // value; `@password_hash` does not.
        self.named = names_a_value(upper)
            || matches!(
                upper.rsplit('_').next(),
                Some("PW" | "PASS" | "PASSPHRASE" | "KEY" | "TOKEN")
            );
        let role = if self.named { Role::Value } else { Role::Armed };
        // ## m3b-po-redact (fix round 1, m3): `SELECT '…' INTO @pw`: the statement's strings
        // before it are the value.
        if self.into {
            let text = self.text;
            for (r, inner) in std::mem::take(&mut self.strings) {
                self.secret(&text[inner.0..inner.1]);
                self.mask(r, Kind::String, role);
            }
        }
        self.armed = true;
        self.valued = false;
        self.expect = Expect::Value;
    }

    fn word(&mut self, w: &str, range: Range<usize>) {
        // A string prefix (`E'…'`, `N'…'`, `_utf8mb4'…'`): the string is the value.
        // ## m5-t48-redact (fix round 1): [`Scan::kw`] folds more in the M5 readings.
        let upper = self.kw(w);
        // ## m3b-po-redact (PO M3b-23): the statement's first word; (fix round 1, m2) after
        // `EXPLAIN [QUERY PLAN]`.
        let first = self.head.is_none();
        if first && !matches!(upper.as_str(), "EXPLAIN" | "QUERY" | "PLAN") {
            self.head = Some(match upper.as_str() {
                "PRAGMA" => Head::Pragma,
                "ATTACH" => Head::Attach,
                _ => Head::Other,
            });
        }
        let next = self.bytes.get(range.end);
        let unicode = upper == "U"
            && next == Some(&b'&')
            && matches!(self.bytes.get(range.end + 1), Some(b'\'' | b'"'));
        if unicode
            || matches!(next, Some(b'\'' | b'"'))
                && (matches!(
                    upper.as_str(),
                    "E" | "N" | "B" | "X" | "U" | "R" | "BR" | "RB"
                ) || upper.starts_with('_'))
        {
            return;
        }
        if self.m5 {
            // ## m5-t48-redact: the statement's strings are dynamic SQL bodies from here on.
            if matches!(upper.as_str(), "EXECUTE" | "EXEC" | "PREPARE") {
                self.dynamic = true;
            }
            // ## m5-t48-redact (fix round 1): a routine's body (`CREATE FUNCTION … AS '…'`,
            // `DO '…'`) is code.
            if matches!(upper.as_str(), "FUNCTION" | "PROCEDURE") || (first && upper == "DO") {
                self.routine = true;
            }
            // ## m5-t48-redact (fix round 1, I3)
            self.insert_word(&upper, first);
            // ## m5-t48-redact (fix round 2, M8): a bare word in a secret column's place is
            // its value (never `NULL`, `DEFAULT`, a keyword or a function's name).
            if self.ins.slot()
                && !KEYWORDS.contains(&upper.as_str())
                && !matches!(upper.as_str(), "NULL" | "DEFAULT" | "TRUE" | "FALSE")
                && self.bytes.get(self.space_end(range.end)) != Some(&b'(')
            {
                self.secret(w);
                self.mask(range, Kind::Word, Role::Value);
                return;
            }
        }
        // `crypt(…)`, `set_config(…)`: their string arguments, not the name, are the secrets.
        if let Some(kind) = call_kind(&upper)
            && matches!(self.expect, Expect::Nothing | Expect::Value)
        {
            self.pending_call = Some(kind);
            self.expect = Expect::Nothing;
            // ## m4b-t06-secrets (fix round 1, m2)
            self.pending_key_args = crypto_key_args(&upper);
            return;
        }
        // ## m3b-po-redact (PO M3b-23): a MySQL user variable named like a secret.
        let user_var = range.start >= 1
            && self.bytes[range.start - 1] == b'@'
            && (range.start < 2 || self.bytes[range.start - 2] != b'@');
        // ## m5-t48-redact: `@dbpassword` too.
        if user_var && (is_secret_variable(&upper) || (self.m5 && glued_secret_name(&upper))) {
            self.secret_variable(&upper);
            return;
        }
        // ## m3b-po-redact (fix round 1, m3)
        if upper == "INTO" {
            self.into = true;
        }
        match self.expect {
            Expect::StrictValue => {
                if !matches!(upper.as_str(), "PASSWORD" | "RANDOM") {
                    self.secret(w);
                    self.mask(range, Kind::Word, Role::Value);
                    self.expect = Expect::Nothing;
                }
                return;
            }
            Expect::Plugin => {
                self.expect = Expect::Identified;
                return;
            }
            Expect::Identified => {
                self.expect = match upper.as_str() {
                    "BY" | "AS" => Expect::StrictValue,
                    "WITH" => Expect::Plugin,
                    _ => Expect::Nothing,
                };
                return;
            }
            Expect::UserThenEq => return,
            // ## m5-t48-redact: PostgreSQL's `SET name TO value`; any other word ends it.
            Expect::Assign => {
                self.expect = Expect::Nothing;
                if upper == "TO" {
                    self.armed = true;
                    self.valued = false;
                    self.expect = Expect::Value;
                    return;
                }
            }
            Expect::Value => {
                if upper == "FOR" {
                    self.expect = Expect::UserThenEq;
                    return;
                }
                // ## m3b-po-redact (fix round 1, I1): a column's type is no value.
                if !is_secret_word(&upper)
                    && !KEYWORDS.contains(&upper.as_str())
                    && !TYPE_WORDS.contains(&upper.as_str())
                {
                    // ## m5-t48-redact (fix round 1): M5 readings: a function call's
                    // arguments are the value (`dbpassword = CONCAT('…')`); M3's readings mask
                    // the name.
                    if self.m5 && self.bytes.get(self.space_end(range.end)) == Some(&b'(') {
                        return;
                    }
                    self.secret(w);
                    let role = self.value_role();
                    self.mask(range, Kind::Word, role);
                    self.expect = Expect::Nothing;
                    return;
                }
                self.expect = Expect::Nothing;
            }
            Expect::Nothing => {}
        }
        if upper == "IDENTIFIED" {
            self.armed = true;
            self.valued = false;
            self.identified = true;
            self.expect = Expect::Identified;
        } else if upper == "REPLACE" && self.identified {
            self.expect = Expect::StrictValue;
        } else if is_secret_word(&upper)
            // ## m3b-po-redact (PO M3b-23): SQLCipher's `PRAGMA [schema.]key = '…'` (and
            // `rekey`, `hexkey`, `hexrekey`, `textkey`) and `ATTACH … KEY '…'`.
            || (self.head == Some(Head::Pragma) && SQLCIPHER_PRAGMAS.contains(&upper.as_str()))
            || (self.head == Some(Head::Attach) && upper == "KEY")
        {
            self.armed = true;
            self.valued = false;
            self.expect = Expect::Value;
            // ## m4b-t06-secrets (named exception, C9): `PASSWORD`, `MASTER_PASSWORD`,
            // `api_key`, `PRAGMA key` name a value; `password_hash`, `passwd_changed` do not.
            self.named = names_a_value(&upper) || !is_secret_word(&upper);
        } else if self.m5 && glued_secret_name(&upper) {
            // ## m5-t48-redact: `dbpassword`, `sslpassword`: an assignment's value is a secret.
            self.expect = Expect::Assign;
            self.named = true;
        }
    }

    // ## m5-t48-redact (fix round 1, I3)
    /// The words of an `INSERT`/`REPLACE` statement ([`Ins`]): `INSERT` (anywhere: `MERGE …
    /// THEN INSERT`) and a leading `REPLACE` start it, a column name marks its position, and
    /// `VALUES` or `SELECT` after the column list starts the values.
    fn insert_word(&mut self, upper: &str, first: bool) {
        match self.ins.phase {
            _ if upper == "INSERT" || (first && upper == "REPLACE") => {
                self.ins = Ins {
                    phase: InsPhase::Table,
                    ..Ins::default()
                };
            }
            InsPhase::Off => {}
            InsPhase::Table => {
                if matches!(upper, "VALUES" | "VALUE" | "SELECT" | "SET" | "DEFAULT") {
                    self.ins.phase = InsPhase::Off;
                }
            }
            InsPhase::Cols if self.ins.depth == 1 => {
                if names_a_value(upper) {
                    let idx = self.ins.idx;
                    self.ins.mark(idx);
                    self.armed = true;
                    self.valued = false;
                }
            }
            InsPhase::Cols => {}
            InsPhase::AfterCols => match upper {
                "VALUES" | "VALUE" => {
                    self.ins.phase = InsPhase::Values;
                    self.ins.depth = 0;
                }
                "SELECT" => {
                    self.ins.phase = InsPhase::Select;
                    self.ins.depth = 0;
                    self.ins.idx = 0;
                }
                _ => {}
            },
            InsPhase::Values => {}
            InsPhase::Select => {
                if self.ins.depth == 0
                    && matches!(
                        upper,
                        "FROM" | "WHERE" | "UNION" | "EXCEPT" | "INTERSECT" | "ON" | "RETURNING"
                    )
                {
                    self.ins.phase = InsPhase::Off;
                }
            }
        }
    }
    // ## m4b-t06-secrets (named exception, C9)
    /// The role of a value read now: after `IDENTIFIED … BY` always a value, after a
    /// `PASSWORD`-like word only when the word names the value itself ([`names_a_value`]).
    fn value_role(&self) -> Role {
        if self.expect == Expect::StrictValue || self.named {
            Role::Value
        } else {
            Role::Armed
        }
    }

    /// The next token and its byte range.
    fn next(&mut self) -> Option<(Tok, Range<usize>)> {
        let b = self.bytes;
        let start = self.at;
        let c = *b.get(start)?;
        let tok = match c {
            b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c => {
                // ## m4b-t06-secrets (fix round 1, found by `redact_is_byte_identical_to_m3`):
                // `u8::is_ascii_whitespace` leaves out the vertical tab (0x0b), so a vertical
                // tab outside quotes made an empty token and the scan never ended (M3: the
                // history writer and the secret scan spun forever). It is skipped as the white
                // space this arm already takes it for; every other text scans as before.
                self.at = if self.m5 {
                    // ## m5-t48-redact
                    self.space_end(start)
                } else {
                    self.skip_while(start, |c| c.is_ascii_whitespace() || c == 0x0b)
                };
                Tok::Space
            }
            // `--`: in the MySQL reading only before whitespace or the end (`1--1` is
            // arithmetic there); `#` is a line comment in the MySQL reading only.
            b'-' if b.get(start + 1) == Some(&b'-')
                && (!self.backslash
                    || b.get(start + 2)
                        .is_none_or(|c| c.is_ascii_whitespace() || *c < 0x20)) =>
            {
                self.at = self.line_end(start);
                Tok::Comment {
                    inner: (start + 2, self.at),
                }
            }
            b'#' if self.backslash => {
                self.at = self.line_end(start);
                Tok::Comment {
                    inner: (start + 1, self.at),
                }
            }
            // MySQL reading: `/*!80000 … */` and `/*M!100000 … */` are code; only the opener
            // and the closer are skipped.
            b'/' if self.backslash
                && b.get(start + 1) == Some(&b'*')
                && (b.get(start + 2) == Some(&b'!')
                    || (b.get(start + 2) == Some(&b'M') && b.get(start + 3) == Some(&b'!'))) =>
            {
                let bang = if b[start + 2] == b'!' { 3 } else { 4 };
                self.at = self.skip_while(start + bang, |c| c.is_ascii_digit());
                self.exec += 1;
                Tok::Space
            }
            b'*' if self.backslash && self.exec > 0 && b.get(start + 1) == Some(&b'/') => {
                self.exec -= 1;
                self.at = start + 2;
                Tok::Space
            }
            b'/' if b.get(start + 1) == Some(&b'*') => {
                // MySQL block comments do not nest; standard (PostgreSQL) ones do.
                let (inner_end, end) = if self.backslash {
                    find(b, start + 2, b"*/").map_or((b.len(), b.len()), |e| (e, e + 2))
                } else {
                    self.nested_comment_end(start)
                };
                self.at = end;
                Tok::Comment {
                    inner: (start + 2, inner_end),
                }
            }
            b'\'' | b'"' => {
                let end = self.quoted(start, c);
                self.at = end;
                let close = usize::from(end > start + 1 && b[end - 1] == c && end - 1 > start);
                Tok::String {
                    inner: (start + 1, end - close),
                }
            }
            b'`' => {
                self.at = self.quoted(start, c);
                Tok::Ident
            }
            b'$' => match self.dollar_tag(start) {
                Some(tag_end) => {
                    let tag = &b[start..tag_end];
                    let (inner_end, end) = match find(b, tag_end, tag) {
                        Some(e) => (e, e + tag.len()),
                        None => (b.len(), b.len()),
                    };
                    self.at = end;
                    Tok::String {
                        inner: (tag_end, inner_end),
                    }
                }
                None => {
                    // `$1`: a parameter, read like a number.
                    self.at =
                        self.skip_while(start + 1, |c| c.is_ascii_alphanumeric() || c == b'_');
                    Tok::Number
                }
            },
            b'\\' => {
                self.at = self.line_end(start);
                Tok::Meta
            }
            b';' => {
                self.at = start + 1;
                Tok::Semicolon
            }
            c if c.is_ascii_digit() => {
                self.at = self.skip_while(start, |c| {
                    c.is_ascii_alphanumeric() || c == b'_' || c == b'.'
                });
                Tok::Number
            }
            // ## m5-t48-redact: M5 readings: a Unicode space (NBSP, U+2000–U+200B, U+3000, …)
            // separates words; M3's readings keep it inside the word.
            // ## m5-t48-redact (fix round 2, M2): and a default-ignorable character.
            _ if self.m5 && separator_len(b, start).is_some() => {
                self.at = self.space_end(start);
                Tok::Space
            }
            c if is_word_byte(c) => {
                self.at = if self.m5 {
                    // ## m5-t48-redact (fix round 1, I1): the word ends at its first Unicode
                    // space, found in the same pass (a scan to the end of the word and back
                    // was quadratic on `a\u{a0}a\u{a0}…`). It always holds its first byte
                    // (a separator is read by the arm above).
                    self.word_end_m5(start).max(start + 1)
                } else {
                    self.skip_while(start, |c| {
                        is_word_byte(c) || c.is_ascii_digit() || c == b'$'
                    })
                };
                Tok::Word
            }
            c => {
                // One character (a whole UTF-8 sequence for a non-ASCII one: those are words).
                self.at = start + 1;
                Tok::Punct(c)
            }
        };
        Some((tok, start..self.at))
    }

    fn skip_while(&self, mut i: usize, f: impl Fn(u8) -> bool) -> usize {
        let from = i;
        while i < self.bytes.len() && f(self.bytes[i]) {
            i += 1;
        }
        tick(i - from);
        i
    }

    // ## m5-t48-redact (fix round 1, I1; fix round 2, M2)
    /// The end of the word at `start` in the M5 readings: word bytes up to the first Unicode
    /// space or default-ignorable character ([`separator_len`]). A run of default-ignorable
    /// characters (U+200B, U+200D, U+00AD, U+2060, …) inside a word joins its halves only when
    /// the join is a keyword the scan acts on (`PASS\u{200b}WORD`, `IDENT\u{200d}IFIED`);
    /// anywhere else it separates, as a space does.
    fn word_end_m5(&self, start: usize) -> usize {
        let b = self.bytes;
        let run = |mut i: usize| {
            let from = i;
            while i < b.len()
                && (is_word_byte(b[i]) || b[i].is_ascii_digit() || b[i] == b'$')
                && separator_len(b, i).is_none()
            {
                i += 1;
            }
            tick(i - from);
            i
        };
        let mut end = run(start);
        loop {
            let mut z = end;
            while let Some(len) = ignorable_len(b, z) {
                z += len;
            }
            if z == end
                || !b.get(z).is_some_and(|&c| is_word_byte(c))
                || separator_len(b, z).is_some()
            {
                return end;
            }
            let joined_end = run(z);
            // Keywords are short: a longer join is no keyword (and stays linear).
            if joined_end - start > 64 {
                return end;
            }
            let joined = kw_fold(&self.text[start..joined_end]);
            if is_secret_word(&joined)
                || glued_secret_name(&joined)
                || JOINED_KEYWORDS.contains(&joined.as_str())
            {
                end = joined_end;
            } else {
                return end;
            }
        }
    }

    // ## m5-t48-redact
    /// The end of the run of white space at `i`: ASCII white space, the vertical tab and the
    /// Unicode spaces ([`unicode_space_len`]).
    fn space_end(&self, mut i: usize) -> usize {
        let b = self.bytes;
        while i < b.len() {
            if b[i].is_ascii_whitespace() || b[i] == 0x0b {
                i += 1;
            // ## m5-t48-redact (fix round 2, M2): default-ignorables too.
            } else if let Some(len) = separator_len(b, i) {
                i += len;
            } else {
                break;
            }
        }
        i
    }

    /// A nesting block comment opened at `start`: (end of its body, end past its `*/`); the
    /// end of the text for both when it never closes.
    fn nested_comment_end(&self, start: usize) -> (usize, usize) {
        let b = self.bytes;
        let mut depth = 1u32;
        let mut i = start + 2;
        while i + 1 < b.len() {
            match (b[i], b[i + 1]) {
                (b'/', b'*') => {
                    depth += 1;
                    i += 2;
                }
                (b'*', b'/') => {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        tick(i - start);
                        return (i - 2, i);
                    }
                }
                _ => i += 1,
            }
        }
        tick(b.len() - start);
        (b.len(), b.len())
    }

    fn line_end(&self, i: usize) -> usize {
        self.skip_while(i, |c| c != b'\n')
    }

    /// The end of the string opened by `q` at `start` (past its closing quote; the end of the
    /// text when it never closes). A doubled quote is one quote; a backslash escapes the next
    /// byte when this reading takes backslash escapes.
    fn quoted(&self, start: usize, q: u8) -> usize {
        let b = self.bytes;
        let mut i = start + 1;
        while i < b.len() {
            match b[i] {
                c if c == q => {
                    if b.get(i + 1) == Some(&q) {
                        i += 2;
                        continue;
                    }
                    tick(i + 1 - start);
                    return i + 1;
                }
                b'\\' if self.backslash && q != b'`' => i += 2,
                _ => i += 1,
            }
        }
        tick(b.len() - start);
        b.len()
    }

    /// `$$` or `$tag$` at `start`: the end of the opening tag.
    fn dollar_tag(&self, start: usize) -> Option<usize> {
        let b = self.bytes;
        let mut i = start + 1;
        if b.get(i).is_some_and(|c| c.is_ascii_digit()) {
            return None;
        }
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] >= 0x80) {
            i += 1;
        }
        (b.get(i) == Some(&b'$')).then_some(i + 1)
    }
}

/// A byte that starts or continues a word: ASCII letters, `_`, and every byte of a non-ASCII
/// character (identifiers may be Turkish).
fn is_word_byte(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

/// `w` uppercased for keyword comparison by a fixed table, never locale casing: ASCII letters
/// to their capitals, and the Turkish `İ` and `ı` to `I` (a Turkish keyboard types
/// `İDENTİFİED` with Caps Lock and `ıdentıfıed` without the dot).
fn kw_upper(w: &str) -> String {
    w.chars()
        .map(|c| match c {
            'İ' | 'ı' => 'I',
            c => c.to_ascii_uppercase(),
        })
        .collect()
}

// ## m5-t48-redact (fix round 1)
/// [`kw_upper`] for the M5 readings: also drops the invisible (default-ignorable) characters
/// a word can hide in (`PASS\u{200d}WORD`, a soft hyphen, a word joiner, a variation
/// selector) and reads the fullwidth forms of ASCII (`ＩＤＥＮＴＩＦＩＥＤ`) as ASCII. Still a
/// fixed table, never locale casing.
fn kw_fold(w: &str) -> String {
    w.chars()
        .filter(|&c| !is_default_ignorable(c))
        .map(|c| match c {
            'İ' | 'ı' => 'I',
            '\u{ff01}'..='\u{ff5e}' => {
                char::from_u32(u32::from(c) - 0xfee0).map_or(c, |a| a.to_ascii_uppercase())
            }
            c => c.to_ascii_uppercase(),
        })
        .collect()
}

// ## m5-t48-redact (fix round 2, M3)
/// `s` with its default-ignorable characters dropped and fullwidth ASCII read as ASCII (case
/// kept), or `None` when that changes nothing.
fn fold_text(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            c if is_default_ignorable(c) => {}
            '\u{ff01}'..='\u{ff5e}' => out.push(char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c)),
            c => out.push(c),
        }
    }
    tick(s.len());
    (out != s).then_some(out)
}

// ## m5-t48-redact (fix round 1)
/// Unicode's default-ignorable code points (DerivedCoreProperties `Default_Ignorable_Code_Point`,
/// the ranges a keyword can hide in): drawn as nothing.
fn is_default_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Functions whose string arguments are keys or passwords (`upper` from [`kw_upper`]).
const CRYPTO_FUNCTIONS: &[&str] = &[
    "AES_DECRYPT",
    "AES_ENCRYPT",
    "CRYPT",
    "DECRYPT",
    "DECRYPT_IV",
    "DES_DECRYPT",
    "DES_ENCRYPT",
    "ENCRYPT",
    "ENCRYPT_IV",
    "PGP_PUB_DECRYPT",
    "PGP_PUB_DECRYPT_BYTEA",
    "PGP_SYM_DECRYPT",
    "PGP_SYM_DECRYPT_BYTEA",
    "PGP_SYM_ENCRYPT",
    "PGP_SYM_ENCRYPT_BYTEA",
];

fn call_kind(upper: &str) -> Option<CallKind> {
    if CRYPTO_FUNCTIONS.contains(&upper) {
        Some(CallKind::Crypto)
    } else if upper == "SET_CONFIG" {
        Some(CallKind::SetConfig)
    } else {
        None
    }
}

/// A setting name naming a secret: one of its `.`/`_`-separated parts is a secret word
/// (`app.secret`, `myapp.db_password`).
fn names_a_secret(name: &str) -> bool {
    // ## m3b-po-redact (PO M3b-23; fix round 1, I1): token and key names too (`app.api_key`),
    // read in the whole name and in its last dotted segment (`app.token`).
    let upper = kw_upper(name);
    let all: Vec<&str> = upper.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let last = upper.rsplit('.').next().unwrap_or_default();
    let tail: Vec<&str> = last.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    secret_parts(&all) || secret_parts(&tail)
}

// ## m3b-po-redact (fix round 1, I1)
/// The parts before `KEY` that make a key a secret (`API_KEY`, `aws_access_key_id`). Never a
/// table, surrogate or public key (`customer_key`, `public_key`, `idempotency_key`).
const SECRET_KEY_KINDS: &[&str] = &[
    "API",
    "ACCESS",
    "SECRET",
    "PRIVATE",
    "ENCRYPTION",
    "MASTER",
    "SIGNING",
    "AUTH",
    "CLIENT",
    "SERVICE",
    "LICENSE",
    "HMAC",
    "SESSION",
];

// ## m3b-po-redact (fix round 1, I1)
/// The parts before `TOKEN` that make a token a secret (`access_token`, `refresh_token`); a
/// bare `token` is one too. Never `token_type`, `token_count`.
const SECRET_TOKEN_KINDS: &[&str] = &[
    "ACCESS", "REFRESH", "API", "AUTH", "BEARER", "SESSION", "ID", "CLIENT", "SECURITY", "SERVICE",
    "OAUTH", "JWT", "PERSONAL", "SECRET", "PRIVATE", "RESET",
];

// ## m3b-po-redact (PO M3b-23; fix round 1, I1)
/// Name parts (ASCII-uppercased) that name a secret: `PASSWORD`, `PASSWD`, `PWD`, `SECRET` or
/// `BEARER` anywhere; `TOKEN` alone or after a [`SECRET_TOKEN_KINDS`] part; `KEY` after a
/// [`SECRET_KEY_KINDS`] part.
fn secret_parts(parts: &[&str]) -> bool {
    parts.iter().enumerate().any(|(i, p)| {
        let before = i.checked_sub(1).map(|j| parts[j]);
        match *p {
            "PASSWORD" | "PASSWD" | "PWD" | "SECRET" | "BEARER" => true,
            "TOKEN" => parts.len() == 1 || before.is_some_and(|b| SECRET_TOKEN_KINDS.contains(&b)),
            "KEY" => before.is_some_and(|b| SECRET_KEY_KINDS.contains(&b)),
            _ => false,
        }
    })
}

// ## m3b-po-redact (PO M3b-23)
/// SQLCipher's pragmas that take a key (`upper` from [`kw_upper`]).
const SQLCIPHER_PRAGMAS: &[&str] = &["KEY", "REKEY", "HEXKEY", "HEXREKEY", "TEXTKEY"];

// ## m3b-po-redact (PO M3b-23; fix round 1, I1)
/// A user variable's name (`upper`, without its `@`) naming a secret: a secret word, or a last
/// part `PW`, `PASS`, `PASSPHRASE`, `KEY` or `TOKEN` (`@pw`, `@db_pass`, `@key`; never
/// `@pass_count`).
fn is_secret_variable(upper: &str) -> bool {
    is_secret_word(upper)
        || matches!(
            upper.rsplit('_').next(),
            Some("PW" | "PASS" | "PASSPHRASE" | "KEY" | "TOKEN")
        )
}

fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from > hay.len() || needle.is_empty() {
        return None;
    }
    let found = hay[from..].windows(needle.len()).position(|w| w == needle);
    tick(found.map_or(hay.len() - from, |p| p + needle.len()));
    found.map(|p| p + from)
}

/// A word naming a secret: `PASSWORD`, `PASSWD`, `PWD`, `SECRET`, or one with such an
/// `_`-separated part (`upper` is ASCII-uppercased).
fn is_secret_word(upper: &str) -> bool {
    // ## m3b-po-redact (PO M3b-23): token and key names too ([`secret_parts`]).
    let parts: Vec<&str> = upper.split('_').collect();
    secret_parts(&parts)
}

// ## m4b-t06-secrets (named exception, C9)
/// A secret word whose last `_`-separated part is the secret part (`PASSWORD`,
/// `MASTER_PASSWORD`, `client_secret`, `api_key`, `access_token`): what follows it is the value.
/// A word that only mentions one (`password_hash`, `passwd_changed`, `api_key_id`) is not.
fn names_a_value(upper: &str) -> bool {
    let parts: Vec<&str> = upper.split('_').collect();
    last_part_names_a_value(&parts)
}

// ## m4b-t06-secrets (fix round 1, I2)
/// [`names_a_value`] over a name's ASCII-uppercased parts: the last one, read as
/// [`secret_parts`] reads it, is the secret part.
fn last_part_names_a_value(parts: &[&str]) -> bool {
    let Some((&last, rest)) = parts.split_last() else {
        return false;
    };
    let before = rest.last().copied();
    // ## m4b-t06-secrets (fix round 2, I-fr1-1): a part that ends with the secret word names
    // the value too (`PGPASSWORD`, `sslpassword`, `dbpassword`); `PASSWORDHASH`,
    // `password_policy` and `password_file` do not end with one.
    if ["PASSWORD", "PASSWD", "PWD", "SECRET"]
        .iter()
        .any(|w| last.len() > w.len() && last.ends_with(w))
    {
        return true;
    }
    match last {
        "PASSWORD" | "PASSWD" | "PWD" | "SECRET" | "BEARER" => true,
        "TOKEN" => rest.is_empty() || before.is_some_and(|b| SECRET_TOKEN_KINDS.contains(&b)),
        "KEY" => before.is_some_and(|b| SECRET_KEY_KINDS.contains(&b)),
        _ => false,
    }
}

// ## m5-t48-redact (fix round 2, I-B)
/// The longest URI user part [`pair_names_a_value`] reads back for `scheme://user:`.
const URI_USER_CAP: usize = 256;

// ## m4b-t06-secrets (fix round 1, I2)
/// The value at byte `at` of `piece` (found inside a string or a meta-command line) is a
/// secret value: the name of its `name=value` or JSON pair names the value itself
/// (`password=`, `"apiKey":`, `aws_secret_access_key=`, a SQLite `?key=`), or it follows
/// `Bearer`, or it has no name at all (reported: fail towards a warning). A name that only
/// mentions a secret (`password_hash=`, `"password_changed_at":`) is not.
fn pair_names_a_value(piece: &str, at: usize) -> bool {
    let b = piece.as_bytes();
    let mut i = at;
    if i > 0 && matches!(b[i - 1], b'\'' | b'"') {
        i -= 1;
    }
    while i > 0 && b[i - 1] == b' ' {
        i -= 1;
    }
    if i >= 6 && piece.as_bytes()[i - 6..i].eq_ignore_ascii_case(b"bearer") {
        return true;
    }
    if i == 0 || !matches!(b[i - 1], b'=' | b':') {
        return true;
    }
    i -= 1;
    // A URI's userinfo password (`scheme://user:pw@`): the user is no pair name.
    // ## m5-t48-redact (fix round 2, I-B): the user part is read back no further than a
    // character no user part holds unencoded (`"`, `,`, `{`, `=`, `;`, `'`) or
    // `URI_USER_CAP` bytes, so a minified JSON chain (`"api_token":"x","api_token":…`) reads
    // in linear time.
    if b[i] == b':' {
        let mut k = i;
        while k > 0
            && i - k < URI_USER_CAP
            && !b[k - 1].is_ascii_whitespace()
            && !matches!(
                b[k - 1],
                b'/' | b'@' | b'"' | b',' | b'{' | b'=' | b';' | b'\''
            )
        {
            k -= 1;
        }
        tick(i - k + 1);
        if k >= 2 && &b[k - 2..k] == b"//" {
            return true;
        }
    }
    while i > 0 && b[i - 1] == b' ' {
        i -= 1;
    }
    if i > 0 && b[i - 1] == b'"' {
        i -= 1;
    }
    let end = i;
    while i > 0 && (b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'_' | b'-' | b'.')) {
        i -= 1;
    }
    tick(at - i + 1);
    let name = &piece[i..end];
    if name.is_empty() {
        return true;
    }
    if i > 0
        && matches!(b[i - 1], b'?' | b'&')
        && SQLCIPHER_PRAGMAS.contains(&kw_upper(name).as_str())
    {
        return true;
    }
    let parts = name_parts(name);
    let parts: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|p| !p.is_empty())
        .collect();
    last_part_names_a_value(&parts)
}

// ## m4b-t06-secrets (fix round 1, m2)
/// The key or password arguments of a crypto function (`upper` from [`kw_upper`]), bit i for
/// argument i: `crypt(password, salt)`, `pgp_pub_decrypt(msg, key, psw)`, and the key of every
/// other one (`pgp_sym_encrypt(data, psw)`, `encrypt(data, key, type)`, `AES_ENCRYPT(s, key)`).
fn crypto_key_args(upper: &str) -> u8 {
    match upper {
        "CRYPT" => 0b001,
        "PGP_PUB_DECRYPT" | "PGP_PUB_DECRYPT_BYTEA" => 0b110,
        _ => 0b010,
    }
}

/// A string that looks like it carries a credential (a connection string, a URI with a
/// password, a key=value list naming one).
fn looks_like_conninfo(s: &str, m5: bool) -> bool {
    let lower = s.to_ascii_lowercase();
    ["password", "passwd", "pwd=", "pwd =", "secret"]
        .iter()
        .any(|k| lower.contains(k))
        || uri_password(s).is_some()
        // ## m3b-po-redact (fix round 1, I1, I2, m1, m3); ## m5-t48-redact: `m5` adds `Bearer`
        // and a tab.
        || !string_secrets(s, m5).is_empty()
}

// ## m3b-po-redact (fix round 1, I1, I2, m1, m3)
/// The secret values inside a string: `name=value` pairs whose name is a secret name
/// ([`secret_parts`]; `access_token=`, `api_key =`) or a SQLite URI key (`?key=`, `&hexkey=`,
/// `textkey=`), JSON pairs whose name is one (`"access_token": "…"`, `"apiKey":"…"`), and the
/// credential after `Bearer ` (## m5-t48-redact: with `m5`, also after a tab, a control byte
/// or a Unicode space).
fn string_secrets(s: &str, m5: bool) -> Vec<&str> {
    let mut out = named_pairs(s);
    out.extend(json_pairs(s));
    out.extend(bearer_values(s));
    if m5 {
        out.extend(bearer_values_m5(s));
    }
    out
}

/// A name's parts, ASCII-uppercased: split at `_`, `-`, `.` and camelCase humps
/// (`apiKey` → `API`, `KEY`).
fn name_parts(name: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut prev_lower = false;
    for c in name.chars() {
        if matches!(c, '_' | '-' | '.') {
            parts.push(String::new());
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower {
            parts.push(String::new());
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        if let Some(p) = parts.last_mut() {
            p.push(c.to_ascii_uppercase());
        }
    }
    parts
}

fn secret_name(name: &str) -> bool {
    let parts = name_parts(name);
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    secret_parts(&refs)
}

/// The value at `i` in `s`: a quoted run, or a bare run up to white space or a delimiter.
fn value_at<'s>(s: &'s str, mut i: usize, stops: &[char]) -> Option<&'s str> {
    let b = s.as_bytes();
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    let (start, end) = match b.get(i) {
        Some(&q @ (b'\'' | b'"')) => {
            let mut e = i + 1;
            while e < b.len() && b[e] != q {
                e += if b[e] == b'\\' { 2 } else { 1 };
            }
            (i + 1, e.min(b.len()))
        }
        _ => {
            let e = s[i..]
                .find(|c: char| c.is_whitespace() || stops.contains(&c))
                .map_or(s.len(), |e| e + i);
            (i, e)
        }
    };
    // ## m5-t48-redact (fix round 1, I2)
    tick(end.saturating_sub(start) + 1);
    (end > start && s.is_char_boundary(start) && s.is_char_boundary(end)).then(|| &s[start..end])
}

// ## m5-t48-redact (fix round 1, I2)
/// [`value_at`] for the M5 readings: a bare value also ends at an ASCII control byte, a
/// Unicode space or a word joiner (U+2060), so a run of `Bearer\u{1}` pieces is read in
/// linear time.
fn value_at_m5<'s>(s: &'s str, i: usize, stops: &[char]) -> Option<&'s str> {
    let b = s.as_bytes();
    if matches!(b.get(i), Some(b'\'' | b'"')) {
        return value_at(s, i, stops);
    }
    let end = s
        .get(i..)?
        .char_indices()
        .find(|&(k, c)| {
            c.is_whitespace()
                || c.is_control()
                || stops.contains(&c)
                || unicode_space_len(b, i + k).is_some()
                || word_joiner_len(b, i + k).is_some()
        })
        .map_or(s.len(), |(k, _)| i + k);
    tick(end - i + 1);
    (end > i).then(|| &s[i..end])
}

// ## m5-t48-redact (fix round 1)
/// The length of a word joiner (U+2060) at byte `i` of `b`.
fn word_joiner_len(b: &[u8], i: usize) -> Option<usize> {
    matches!(b.get(i..i + 3), Some([0xe2, 0x81, 0xa0])).then_some(3)
}

// ## m5-t48-redact (fix round 2, M2)
/// The length of the default-ignorable character ([`is_default_ignorable`]) at byte `i` of
/// `b`, if one starts there (a continuation byte never does).
fn ignorable_len(b: &[u8], i: usize) -> Option<usize> {
    let lead = *b.get(i)?;
    if lead < 0xc0 {
        return None;
    }
    let len = match lead {
        0xf0.. => 4,
        0xe0.. => 3,
        _ => 2,
    };
    let c = std::str::from_utf8(b.get(i..i + len)?)
        .ok()?
        .chars()
        .next()?;
    is_default_ignorable(c).then_some(len)
}

// ## m5-t48-redact (fix round 2, M2)
/// What separates words in the M5 readings: a Unicode space ([`unicode_space_len`]) or a
/// default-ignorable character ([`ignorable_len`]).
fn separator_len(b: &[u8], i: usize) -> Option<usize> {
    unicode_space_len(b, i).or_else(|| ignorable_len(b, i))
}

// ## m5-t48-redact (fix round 2, M2)
/// Keywords a run of invisible characters may split and the M5 readings join again (besides
/// the secret words and glued secret names).
const JOINED_KEYWORDS: &[&str] = &[
    "IDENTIFIED",
    "EXECUTE",
    "EXEC",
    "IMMEDIATE",
    "PREPARE",
    "INSERT",
    "REPLACE",
    "VALUES",
    "PRAGMA",
    "ATTACH",
];

/// `name=value` pairs with a secret name, or SQLite URI keys after `?`/`&`.
fn named_pairs(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    // ## m5-t48-redact (fix round 1, I2): a pair whose bare value would start inside a value
    // already taken is skipped (that value is a suffix of the one taken:
    // `a_password=a_password=…` was quadratic; a quoted one is still read), and a name is read
    // back no further than the previous `=`.
    let mut consumed = 0;
    let mut prev = 0;
    for (eq, _) in s.match_indices('=') {
        let floor = prev;
        prev = eq + 1;
        let mut v0 = eq + 1;
        while v0 < b.len() && b[v0] == b' ' {
            v0 += 1;
        }
        if v0 < consumed && !matches!(b.get(v0), Some(b'\'' | b'"')) {
            continue;
        }
        let mut e = eq;
        while e > floor && b[e - 1] == b' ' {
            e -= 1;
        }
        let mut st = e;
        while st > floor && (b[st - 1].is_ascii_alphanumeric() || b[st - 1] == b'_') {
            st -= 1;
        }
        tick(v0 - st + 1);
        if st == e || b.get(eq + 1) == Some(&b'=') || (eq > 0 && b[eq - 1] == b'=') {
            continue;
        }
        let name = &s[st..e];
        let sqlite = st > 0
            && matches!(b[st - 1], b'?' | b'&')
            && matches!(
                kw_upper(name).as_str(),
                "KEY" | "HEXKEY" | "TEXTKEY" | "REKEY" | "HEXREKEY"
            );
        if !(sqlite || secret_name(name)) {
            continue;
        }
        if let Some(v) = value_at(s, eq + 1, &['\'', '"', ';', '&', ')', ',']) {
            consumed = consumed.max((v.as_ptr() as usize - s.as_ptr() as usize) + v.len());
            out.push(v);
        }
    }
    out
}

/// JSON pairs (`"name": "value"`, `"name": value`) with a secret name.
fn json_pairs(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(p) = s[i..].find('"') {
        let start = i + p + 1;
        let Some(q) = s[start..].find('"') else {
            break;
        };
        let end = start + q;
        i = end + 1;
        // ## m5-t48-redact (fix round 2, I-B)
        tick(p + q + 2);
        let name = &s[start..end];
        let mut j = end + 1;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let named = !name.is_empty()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'));
        if b.get(j) != Some(&b':') || !named || !secret_name(name) {
            continue;
        }
        j += 1;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if let Some(v) = value_at(s, j, &[',', '}', ']']) {
            out.push(v);
            // Past the value (and its closing quote): always a character boundary.
            i = (v.as_ptr() as usize - s.as_ptr() as usize) + v.len();
            if b.get(i) == Some(&b'"') {
                i += 1;
            }
        }
    }
    out
}

/// The credential after `Bearer ` (`Authorization: Bearer …`).
fn bearer_values(s: &str) -> Vec<&str> {
    let lower = s.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(p) = lower[from..].find("bearer ") {
        let at = from + p + "bearer ".len();
        from = at;
        out.extend(value_at(s, at, &['\'', '"', ',', ';']));
    }
    out
}

// ## m5-t48-redact
/// The credential after `Bearer` and a run of separators with a tab, a control byte, a
/// Unicode space or a word joiner in it (`Bearer\t…`; [`bearer_values`] reads the plain
/// space); (fix round 2, M4) the credential of any `Authorization: <scheme> <credential>`
/// header (`Basic`, `Digest`, `Token`, …; `Proxy-Authorization` too); and the value of a
/// header named like a secret (`X-Api-Key: …`, `X-Auth-Token: …`).
///
/// ## m5-t48-redact (fix round 1, I2)
/// The value ends at a control byte or a Unicode space too ([`value_at_m5`]), and the search
/// goes on after it, so a run of `bearer\u{1}` reads in linear time.
fn bearer_values_m5(s: &str) -> Vec<&str> {
    let lower = s.to_ascii_lowercase();
    let b = s.as_bytes();
    let mut out = Vec::new();
    let stops = ['\'', '"', ',', ';'];
    // The separators after a word: (where they end, how many, whether one is no plain space).
    let seps = |mut at: usize| {
        let (mut n, mut other) = (0, false);
        while at < b.len() {
            if b[at] == b' ' {
                at += 1;
            } else if b[at].is_ascii_control() {
                at += 1;
                other = true;
            } else if let Some(len) = unicode_space_len(b, at).or(word_joiner_len(b, at)) {
                at += len;
                other = true;
            } else {
                break;
            }
            n += 1;
        }
        tick(n);
        (at, n, other)
    };
    let mut from = 0;
    while let Some(p) = lower[from..].find("bearer") {
        tick(p + 1);
        let (at, n, other) = seps(from + p + "bearer".len());
        from = from + p + "bearer".len();
        if other && n > 0 {
            match value_at_m5(s, at, &stops) {
                Some(v) => {
                    from = (v.as_ptr() as usize - s.as_ptr() as usize) + v.len();
                    out.push(v);
                }
                None => from = from.max(at),
            }
        }
    }
    // ## m5-t48-redact (fix round 2, M4): `Authorization: <scheme> <credential>`.
    let quote_or_space = |c: u8| matches!(c, b'"' | b'\'' | b' ' | b'\t');
    let mut from = 0;
    while let Some(p) = lower[from..].find("authorization") {
        tick(p + 1);
        let mut at = from + p + "authorization".len();
        from = at;
        while at < b.len() && quote_or_space(b[at]) {
            at += 1;
        }
        if b.get(at) != Some(&b':') {
            continue;
        }
        at += 1;
        while at < b.len() && quote_or_space(b[at]) {
            at += 1;
        }
        let scheme = at;
        while at < b.len() && (b[at].is_ascii_alphanumeric() || matches!(b[at], b'-' | b'_')) {
            at += 1;
        }
        tick(at - from + 1);
        if at == scheme {
            continue;
        }
        let (cred, n, _) = seps(at);
        if n == 0 {
            from = at;
            continue;
        }
        match value_at_m5(s, cred, &stops) {
            Some(v) => {
                from = (v.as_ptr() as usize - s.as_ptr() as usize) + v.len();
                out.push(v);
            }
            None => from = cred,
        }
    }
    out.extend(header_values(s));
    out
}

// ## m5-t48-redact (fix round 2, M4)
/// The values of `Name: value` headers whose name names a secret's value
/// (`X-Api-Key: …`, `X-Auth-Token: …`, `api_key: …`; [`last_part_names_a_value`]). Never a
/// `::` cast or a URI scheme. A name is read back no further than the previous `:`, and a
/// value inside one already taken is skipped, so the reader is linear.
fn header_values(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let (mut prev, mut consumed) = (0, 0);
    for (colon, _) in s.match_indices(':') {
        let floor = prev;
        prev = colon + 1;
        if b.get(colon + 1) == Some(&b':') || (colon > 0 && b[colon - 1] == b':') {
            continue;
        }
        let mut st = colon;
        while st > floor && (b[st - 1].is_ascii_alphanumeric() || matches!(b[st - 1], b'-' | b'_'))
        {
            st -= 1;
        }
        let mut v = colon + 1;
        while v < b.len() && matches!(b[v], b' ' | b'\t') {
            v += 1;
        }
        tick(v - st + 1);
        if st == colon || v < consumed || matches!(b.get(v), Some(b'"' | b'\'')) {
            continue;
        }
        let parts = name_parts(&s[st..colon]);
        let parts: Vec<&str> = parts
            .iter()
            .map(String::as_str)
            .filter(|p| !p.is_empty())
            .collect();
        if !last_part_names_a_value(&parts) {
            continue;
        }
        if let Some(val) = value_at_m5(s, v, &['\'', '"', ',', ';']) {
            consumed = (val.as_ptr() as usize - s.as_ptr() as usize) + val.len();
            out.push(val);
        }
    }
    out
}

// ## m5-t48-redact
/// The length of the Unicode space that starts at byte `i` of `b`, if one does: U+0085,
/// U+00A0, U+1680, U+2000–U+200B, U+2028, U+2029, U+202F, U+205F, U+3000 and U+FEFF (the
/// spaces a copy from a web page or a chat carries; none is ASCII). Matched on the UTF-8
/// bytes, so `i` need not be a character boundary: a continuation byte never matches.
fn unicode_space_len(b: &[u8], i: usize) -> Option<usize> {
    match *b.get(i..)? {
        [0xc2, 0x85 | 0xa0, ..] => Some(2),
        [0xe1, 0x9a, 0x80, ..] => Some(3),
        [0xe2, 0x80, 0x80..=0x8b | 0xa8 | 0xa9 | 0xaf, ..] => Some(3),
        [0xe2, 0x81, 0x9f, ..] => Some(3),
        [0xe3, 0x80, 0x80, ..] => Some(3),
        [0xef, 0xbb, 0xbf, ..] => Some(3),
        _ => None,
    }
}

// ## m5-t48-redact
/// A name (`upper` from [`kw_upper`]) whose last `_` part ends with a secret word glued to
/// another (`DBPASSWORD`, `SSLPASSWORD`, `SMTP_DBPASSWORD`, `CLIENTSECRET`, `NEWPWD`): it names
/// the value ([`names_a_value`]), but no part is a secret word on its own, so M3's rules never
/// armed on it.
fn glued_secret_name(upper: &str) -> bool {
    names_a_value(upper) && !is_secret_word(upper)
}

// ## m5-t48-redact
/// Whether a string's content reads as code: `Some(true)` when it has the word `EXECUTE`,
/// `EXEC` or `PREPARE` (a body that runs dynamic SQL), `Some(false)` when it has `IDENTIFIED`
/// (a statement kept in a string), `None` otherwise. Words compare through [`kw_upper`].
fn mentions_code(content: &str) -> Option<bool> {
    let mut found = None;
    for w in content.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii())) {
        if !(4..=20).contains(&w.len()) {
            continue;
        }
        // ASCII words compare in place; only a word with `İ`/`ı` (or another non-ASCII letter)
        // goes through `kw_upper`.
        let is = |k: &str| {
            if w.is_ascii() {
                w.eq_ignore_ascii_case(k)
            } else {
                kw_upper(w) == k
            }
        };
        if is("EXECUTE") || is("EXEC") || is("PREPARE") {
            return Some(true);
        }
        if is("IDENTIFIED") {
            found = Some(false);
        }
    }
    found
}

// ## m5-t48-redact
/// A string's content with its quote style unescaped, and where each byte of it came from.
struct Unescaped {
    text: String,
    /// `starts[i]`/`ends[i]`: where byte `i` of `text` starts and ends in the content;
    /// `starts[text.len()]` is the content's length.
    starts: Vec<usize>,
    ends: Vec<usize>,
}

// ## m5-t48-redact
/// The content of a string opened by `quote`, unescaped: a doubled `'` or `"` is one, and with
/// `backslash` a backslash escapes the next ASCII byte (MySQL). A dollar body is code as it
/// stands. `None` when the result is not UTF-8 (it always is: only ASCII bytes are dropped).
fn unescape(content: &[u8], quote: u8, backslash: bool) -> Option<Unescaped> {
    let mut bytes = Vec::with_capacity(content.len());
    let mut starts = Vec::with_capacity(content.len() + 1);
    let mut ends = Vec::with_capacity(content.len());
    let mut i = 0;
    while i < content.len() {
        let c = content[i];
        let next = content.get(i + 1).copied();
        let (byte, width) = match next {
            Some(n) if matches!(quote, b'\'' | b'"') && c == quote && n == quote => (c, 2),
            Some(n) if backslash && quote != b'$' && c == b'\\' && n.is_ascii() => (n, 2),
            _ => (c, 1),
        };
        bytes.push(byte);
        starts.push(i);
        ends.push(i + width);
        i += width;
    }
    starts.push(content.len());
    Some(Unescaped {
        text: String::from_utf8(bytes).ok()?,
        starts,
        ends,
    })
}

// ## m5-t48-redact
/// A psql meta-command line with every CR inside it (a CR that does not end the line) read as
/// a space.
fn lone_crs_as_spaces(piece: &str) -> std::borrow::Cow<'_, str> {
    let body = piece.strip_suffix('\r').unwrap_or(piece);
    if !body.contains('\r') {
        return std::borrow::Cow::Borrowed(piece);
    }
    let mut out = body.replace('\r', " ");
    out.push_str(&piece[body.len()..]);
    std::borrow::Cow::Owned(out)
}

// ## m3b-po-redact (fix round 1, I1)
/// Type names: after a secret column name in DDL (`api_key text`), never its value.
const TYPE_WORDS: &[&str] = &[
    "BIGINT",
    "BIGSERIAL",
    "BINARY",
    "BIT",
    "BLOB",
    "BOOL",
    "BOOLEAN",
    "BYTEA",
    "CHAR",
    "CHARACTER",
    "CITEXT",
    "CLOB",
    "DATE",
    "DATETIME",
    "DECIMAL",
    "DOUBLE",
    "FLOAT",
    "INET",
    "INT",
    "INT2",
    "INT4",
    "INT8",
    "INTEGER",
    "JSON",
    "JSONB",
    "LONGBLOB",
    "LONGTEXT",
    "MEDIUMBLOB",
    "MEDIUMINT",
    "MEDIUMTEXT",
    "NCHAR",
    "NUMERIC",
    "NVARCHAR",
    "REAL",
    "SERIAL",
    "SMALLINT",
    "TEXT",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "TINYBLOB",
    "TINYINT",
    "TINYTEXT",
    "UUID",
    "VARBINARY",
    "VARCHAR",
];

/// The password of a URI's user part (`scheme://user:PASSWORD@host`).
fn uri_password(s: &str) -> Option<&str> {
    let mut rest = s;
    while let Some(p) = rest.find("://") {
        let auth_start = p + 3;
        let auth = &rest[auth_start..];
        let end = auth
            .find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace() || c == '\'')
            .unwrap_or(auth.len());
        // ## m5-t48-redact (fix round 2, I-B)
        tick(p + end + 1);
        let authority = &auth[..end];
        if let Some(at) = authority.rfind('@') {
            let user = &authority[..at];
            if let Some(colon) = user.find(':') {
                return Some(&user[colon + 1..]);
            }
        }
        rest = &rest[auth_start..];
    }
    None
}

/// The values of `password=`, `passwd=`, `pwd=` and `secret=` pairs in `s` (ASCII
/// case-insensitive keys, optional spaces around `=`, quoted or bare values).
fn key_values(s: &str) -> Vec<&str> {
    let lower = s.to_ascii_lowercase();
    let mut out = Vec::new();
    // ## m3b-po-redact (fix round 1, I1): token and key pairs are `named_pairs`' (allow-listed).
    for key in ["password", "passwd", "pwd", "secret"] {
        let mut from = 0;
        // ## m5-t48-redact (fix round 1, I2): a pair whose bare value would start inside a value
        // already taken is skipped (that value is a suffix of the one taken:
        // `password=password=…` was quadratic; a quoted one is still read).
        let mut consumed = 0;
        while let Some(p) = lower[from..].find(key) {
            let mut i = from + p + key.len();
            from = i;
            let b = s.as_bytes();
            while i < b.len() && b[i] == b' ' {
                i += 1;
            }
            if b.get(i) != Some(&b'=') {
                continue;
            }
            i += 1;
            while i < b.len() && b[i] == b' ' {
                i += 1;
            }
            if i < consumed && !matches!(b.get(i), Some(b'\'' | b'"')) {
                continue;
            }
            let (start, end) = match b.get(i) {
                Some(&q @ (b'\'' | b'"')) => {
                    let e = s[i + 1..].find(q as char).map_or(s.len(), |e| e + i + 1);
                    (i + 1, e)
                }
                _ => {
                    let e = s[i..]
                        .find(|c: char| {
                            c.is_whitespace() || matches!(c, '\'' | '"' | ';' | '&' | ')')
                        })
                        .map_or(s.len(), |e| e + i);
                    (i, e)
                }
            };
            tick(end.saturating_sub(start) + p + 1);
            if end > start {
                out.push(&s[start..end]);
                consumed = consumed.max(end);
            }
        }
    }
    out
}

/// Words that end the wait for a `PASSWORD` value: a column named `password` in a query is not
/// followed by a secret (`SELECT password FROM users`).
const KEYWORDS: &[&str] = &[
    "AND",
    "AS",
    "ASC",
    "BY",
    "CASE",
    "CROSS",
    "CURRENT",
    "DAY",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DISCARD",
    "ELSE",
    "ENCRYPTED",
    "END",
    "EXPIRE",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "HISTORY",
    "IN",
    "INNER",
    "INSERT",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "LOCK",
    "NEVER",
    "NOT",
    "NULL",
    "OLD",
    "ON",
    "OPTIONAL",
    "OR",
    "ORDER",
    "OUTER",
    "RANDOM",
    "REQUIRE",
    "RETAIN",
    "REUSE",
    "RIGHT",
    "SELECT",
    "SET",
    "THEN",
    "TO",
    "UNENCRYPTED",
    "UNION",
    "UNLOCK",
    "UPDATE",
    "USING",
    "VALID",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> String {
        redact(s).text
    }

    #[test]
    fn the_alg_20_case() {
        assert_eq!(
            r("ALTER ROLE app PASSWORD 'x'"),
            "ALTER ROLE app PASSWORD '***'"
        );
    }

    #[test]
    fn bare_values_are_masked() {
        assert_eq!(
            r("CREATE USER u IDENTIFIED BY tiger"),
            "CREATE USER u IDENTIFIED BY ***"
        );
        assert_eq!(
            r("ALTER USER u IDENTIFIED BY tiger REPLACE lion"),
            "ALTER USER u IDENTIFIED BY *** REPLACE ***"
        );
        assert_eq!(
            r("CREATE USER u IDENTIFIED BY RANDOM PASSWORD"),
            "CREATE USER u IDENTIFIED BY RANDOM PASSWORD"
        );
    }

    #[test]
    fn a_password_column_in_a_query_is_left_alone() {
        let q = "SELECT password FROM users WHERE id = 1";
        assert_eq!(r(q), q);
        assert!(!redact(q).changed);
    }

    #[test]
    fn psql_meta_commands_keep_only_their_name() {
        assert_eq!(r("\\connect db u password=x"), "\\connect ?");
        assert_eq!(
            r("SELECT 1;\n\\c host=h password=x\nSELECT 2"),
            "SELECT 1;\n\\c ?\nSELECT 2"
        );
        assert_eq!(r("\\password"), "\\password");
    }

    #[test]
    fn secrets_are_the_values() {
        let s = redact("SET PASSWORD FOR 'u'@'h' = 'pw1'").secrets;
        assert_eq!(s, ["pw1"]);
        let s = redact("SELECT dblink_connect('host=h password=pw2 user=u')").secrets;
        assert!(s.contains(&"pw2".to_owned()));
        let s = redact("SELECT f('postgresql://u:pw3@h/db')").secrets;
        assert!(s.contains(&"pw3".to_owned()));
    }

    // ## m3b-po-redact (PO M3b-23): token and `*_KEY` names, SQLCipher keys, secret user
    // variables. The secrets here are fixture values, asserted absent.
    #[test]
    fn token_and_key_names_sqlcipher_keys_and_user_variables_are_masked() {
        for (sql, want, secret) in [
            (
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (token 'hv_tk1')",
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (token '***')",
                "hv_tk1",
            ),
            (
                "SET app.api_token = 'hv_tk2'",
                "SET app.api_token = '***'",
                "hv_tk2",
            ),
            (
                "UPDATE cfg SET access_token = hv_tk3 WHERE id = 1",
                "UPDATE cfg SET access_token = *** WHERE id = 1",
                "hv_tk3",
            ),
            (
                "ALTER SERVER s OPTIONS (ADD api_key 'hv_k1')",
                "ALTER SERVER s OPTIONS (ADD api_key '***')",
                "hv_k1",
            ),
            (
                "UPDATE t SET PRIVATE_KEY = 'hv_k2'",
                "UPDATE t SET PRIVATE_KEY = '***'",
                "hv_k2",
            ),
            (
                "SELECT set_config('app.api_key', 'hv_k3', false)",
                "SELECT set_config('app.api_key', '***', false)",
                "hv_k3",
            ),
            (
                "SELECT dblink_connect('host=h access_token=hv_k4')",
                "SELECT dblink_connect('***')",
                "hv_k4",
            ),
            ("PRAGMA key = 'hv_k5'", "PRAGMA key = '***'", "hv_k5"),
            ("pragma KEY='hv_k6';", "pragma KEY='***';", "hv_k6"),
            ("PRAGMA rekey = \"hv_k7\"", "PRAGMA rekey = '***'", "hv_k7"),
            (
                "PRAGMA main.hexkey = \"x'2DD29CA851E7'\"",
                "PRAGMA main.hexkey = '***'",
                "2DD29CA851E7",
            ),
            ("PRAGMA key = x'0A1B2C'", "PRAGMA key = x'***'", "0A1B2C"),
            (
                "ATTACH DATABASE 'x.db' AS x KEY 'hv_k8'",
                "ATTACH DATABASE 'x.db' AS x KEY '***'",
                "hv_k8",
            ),
            ("SET @pw = 'hv_pw1'", "SET @pw = '***'", "hv_pw1"),
            ("SET @pw := 'hv_pw2'", "SET @pw := '***'", "hv_pw2"),
            (
                "SELECT @password := 'hv_pw3'",
                "SELECT @password := '***'",
                "hv_pw3",
            ),
            ("SET @db_pass = hv_pw4", "SET @db_pass = ***", "hv_pw4"),
            ("SET @Key = 'hv_pw5'", "SET @Key = '***'", "hv_pw5"),
            (
                "SET @tok = 0, @token = 'hv_pw6'",
                "SET @tok = 0, @token = '***'",
                "hv_pw6",
            ),
        ] {
            let r = redact(sql);
            assert_eq!(r.text, want, "{sql}");
            assert!(r.changed, "{sql}");
            assert!(!r.text.contains(secret), "{sql}");
            assert!(r.secrets.iter().any(|s| s.contains(secret)), "{sql}");
        }
        // The variable's value is a secret the error scrub removes.
        let s = redact("SET @pw = 'hv_pw7'; CREATE USER u IDENTIFIED BY @pw").secrets;
        let (out, _) = scrub("near 'hv_pw7' at line 1", &s);
        assert!(!out.contains("hv_pw7"), "{out}");
    }

    #[test]
    fn keys_tokens_and_variables_that_hold_no_secret_are_kept() {
        for q in [
            "SET FOREIGN_KEY_CHECKS = 0",
            "SET unique_key_checks = 1",
            "ALTER TABLE t ADD PRIMARY KEY (id)",
            "ALTER TABLE t ADD CONSTRAINT fk FOREIGN KEY (a) REFERENCES u (id)",
            "CREATE TABLE t (a int, KEY idx (a), b varchar(9) DEFAULT 'x')",
            "INSERT INTO t VALUES ('a') ON DUPLICATE KEY UPDATE b = 'x'",
            "SELECT primary_key, foreign_key FROM t WHERE x = 'y'",
            "SELECT * FROM keys WHERE k = 'v'",
            "PRAGMA foreign_keys = ON",
            "PRAGMA journal_mode = 'wal'",
            "PRAGMA table_info('t')",
            "ATTACH DATABASE 'x.db' AS x",
            "SET @n = 5",
            "SET @name = 'bob'",
            "SELECT @@max_connections, @@session.sql_mode",
            "SELECT 'token', 'api key'",
            "UPDATE t SET monkey = 'x', turnkey = 'y'",
        ] {
            let r = redact(q);
            assert_eq!(r.text, q);
            assert!(!r.changed, "{q}");
        }
    }

    #[test]
    fn scrub_removes_secrets_from_other_text() {
        // ## m3b-po-redact (fix round 1, I1): a scrubbed secret is at least 4 bytes.
        let s = redact("CREATE USER u IDENTIFIED BY 'pw4x'").secrets;
        let (out, changed) = scrub("near 'BY 'pw4x'' at line 1", &s);
        assert!(changed);
        assert!(!out.contains("pw4x"), "{out}");
    }

    // ## m3b-po-redact (fix round 1, review I1, I2, m1-m3)
    /// A masked value must be gone from the text and be one of the record's secrets.
    fn masks(sql: &str, secret: &str) {
        let r = redact(sql);
        assert!(r.changed, "{sql}");
        assert!(!r.text.contains(secret), "{sql} → {}", r.text);
        assert!(
            r.secrets.iter().any(|s| s.contains(secret)),
            "{sql}: secret recorded"
        );
    }

    #[test]
    fn json_pairs_sqlite_uri_keys_explain_pragma_into_and_bearer_are_masked() {
        for (sql, secret) in [
            // I2: JSON pairs with a secret name.
            (
                "INSERT INTO cfg VALUES ('{\"access_token\": \"ghp_Hv1qz\"}')",
                "ghp_Hv1qz",
            ),
            ("UPDATE integ SET cfg = '{\"api_key\":\"Hv2qz\"}'", "Hv2qz"),
            ("SELECT '{\"token\":\"Hv3qz\"}'::jsonb", "Hv3qz"),
            (
                "SELECT '{\"a\": 1, \"refresh_token\" : \"Hv4qz\"}'",
                "Hv4qz",
            ),
            ("SELECT '{\"client_secret\":\"Hv5qz\",\"x\":2}'", "Hv5qz"),
            ("SELECT '{\"private_key\": \"Hv6qz\"}'", "Hv6qz"),
            ("SELECT '{\"apiKey\": \"Hv7qz\"}'", "Hv7qz"),
            ("SELECT '{\"accessToken\":\"Hv8qz\"}'", "Hv8qz"),
            ("SELECT '{\"password\": \"Hv9qz\"}'", "Hv9qz"),
            // m1: SQLite URI keys.
            ("ATTACH DATABASE 'file:x.db?key=Hv10qz' AS x", "Hv10qz"),
            (
                "ATTACH DATABASE 'file:x.db?mode=ro&hexkey=Hv11qz' AS x",
                "Hv11qz",
            ),
            ("ATTACH 'file:x.db?textkey=Hv12qz' AS x", "Hv12qz"),
            // m2: EXPLAIN in front of PRAGMA.
            ("EXPLAIN PRAGMA key = 'Hv13qz'", "Hv13qz"),
            ("EXPLAIN QUERY PLAN PRAGMA rekey = 'Hv14qz'", "Hv14qz"),
            // m3: SELECT … INTO a secret variable, bearer names and headers.
            ("SELECT 'Hv15qz' INTO @pw", "Hv15qz"),
            ("SELECT 'a', 'Hv16qz' INTO @x, @api_key", "Hv16qz"),
            (
                "SELECT http_get('https://h', 'Authorization: Bearer Hv17qz')",
                "Hv17qz",
            ),
            ("UPDATE t SET bearer = 'Hv18qz'", "Hv18qz"),
            ("UPDATE t SET bearer_token = 'Hv19qz'", "Hv19qz"),
            // The allow-listed key and token names.
            ("UPDATE t SET aws_access_key_id = 'Hv20qz'", "Hv20qz"),
            ("UPDATE t SET encryption_key = 'Hv21qz'", "Hv21qz"),
            ("UPDATE t SET signing_key = 'Hv22qz'", "Hv22qz"),
            ("UPDATE t SET refresh_token = 'Hv23qz'", "Hv23qz"),
            ("UPDATE t SET auth_token = 'Hv24qz'", "Hv24qz"),
            (
                "SELECT f('https://h/x?access_token=Hv25qz&page=2')",
                "Hv25qz",
            ),
            ("SELECT set_config('app.token', 'Hv26qz', false)", "Hv26qz"),
        ] {
            masks(sql, secret);
        }
        // A column's type is never its value; the default after it is.
        assert_eq!(
            r("CREATE TABLE t (api_key text DEFAULT 'Hv27qz')"),
            "CREATE TABLE t (api_key text DEFAULT '***')"
        );
    }

    #[test]
    fn surrogate_keys_token_counts_and_column_types_are_kept() {
        for q in [
            "SELECT * FROM fact_sales WHERE customer_key = 42 AND region = 'EU'",
            "UPDATE dim_date SET date_key = 20240101 WHERE full_date = '2024-01-01'",
            "UPDATE t SET idempotency_key = 'abc-123'",
            "UPDATE t SET cache_key = 'user:42'",
            "UPDATE t SET object_key = 'a/b.png', row_key = 'r1'",
            "UPDATE t SET public_key = 'ssh-ed25519 AAAA'",
            "UPDATE t SET sort_key = 1, partition_key = 'p'",
            "UPDATE t SET token_type = 'refresh', token_count = 3",
            "SET @pass_count := 3",
            "SET @token_count = 3",
            "SELECT f('https://h/x?sort_key=name&page=2')",
            "SELECT '{\"token_type\": \"refresh\", \"count\": 2}'",
            "SELECT 'file:x.db?mode=ro'",
            "SELECT 'x' INTO @n",
            "CREATE TABLE t (customer_key int PRIMARY KEY, name text DEFAULT 'x')",
            "CREATE TABLE users (password varchar(64) NOT NULL)",
            "ALTER TABLE t ADD COLUMN api_key text",
            "EXPLAIN QUERY PLAN SELECT * FROM t WHERE k = 'v'",
        ] {
            let r = redact(q);
            assert_eq!(r.text, q);
            assert!(!r.changed, "{q}");
            assert!(r.secrets.is_empty(), "{q}: {:?}", r.secrets.len());
        }
    }

    #[test]
    fn scrub_replaces_whole_secrets_of_four_bytes_or_more_only() {
        let err =
            "ERROR 1054 (42S22) at line 1: Unknown column 'x' in 'field list'; integer syntax";
        let short: Vec<String> = ["1", "int", "x", "054"].map(String::from).to_vec();
        assert_eq!(scrub(err, &short), (err.to_owned(), false));
        let s = vec!["Hv77qz".to_owned()];
        let (out, changed) = scrub("near 'Hv77qz' and xHv77qzy at line 1", &s);
        assert!(changed);
        assert_eq!(out, "near '***' and xHv77qzy at line 1");
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(2_000))]
        /// Byte offsets never cut a character, whatever the text.
        #[test]
        fn redaction_never_panics(s in "\\PC{0,80}") {
            let _ = scrub(&s, &redact(&s).secrets);
        }

        /// SQL-shaped text with quotes, escapes, dollars, meta-commands and Turkish letters.
        #[test]
        fn sql_shaped_text_never_panics(
            s in "(PASSWORD|IDENTIFIED|BY|WITH|FOR|REPLACE|U&|E|\\$\\$|\\$t\\$|'|\"|`|\\\\|;|=|\\(|\\)|/\\*|\\*/|--|\n| |ş|İ|x|1|password=|://u:p@h){0,40}"
        ) {
            let r = redact(&s);
            let _ = scrub(&s, &r.secrets);
        }

        // ## m3b-po-redact (fix round 1): the pair, JSON, bearer and INTO readers.
        #[test]
        fn pair_and_json_text_never_panics(
            s in "('|\"|\\{|\\}|:|=|\\?|&|,|;| |\u{a0}|ş|İ|x|1|\\\\|token|api_key|accessToken|key|hexkey|Bearer |INTO|@pw|PRAGMA|EXPLAIN|file:){0,40}"
        ) {
            let r = redact(&s);
            let _ = scrub(&s, &r.secrets);
        }
    }
}

// ## m4b-t01a-seams
/// What a [`secret_spans`] range is (alg/28 C9): the redactor masks every quoted string of an
/// armed statement, but only a value position is a secret literal for the script workspace's
/// save warning (`WHERE password_hash = 'x'` must not warn). `hacivat_scripts::SpanKind`
/// mirrors it (the app maps `Value` → `Password`, `ConnectionValue` → `ConnectionString`,
/// `Armed` → `Other`; R-M4b-28).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretSpanKind {
    /// The value right after a secret keyword (`PASSWORD 'x'`, `IDENTIFIED BY tiger`).
    Value,
    /// A connection-string or URI password value (`password=…`, `scheme://user:pass@host`).
    ConnectionValue,
    /// Another string the redactor masks because a secret word armed its statement.
    Armed,
}

/// The byte ranges of `text` the history redactor would mask, each with its kind (the script
/// workspace's secret scanner takes them from the app, R-M4b-28).
///
/// ## m4b-t06-secrets (named exception: the body)
/// Built from `scan_into`'s masks, the very scan `redact` uses, so every range `redact` masks
/// lies inside a span (`secret_spans_cover_what_redact_masks`). A value position (alg/28 C9)
/// is `Value`; a comment's `password=` value or URI password is `ConnectionValue`; every other
/// mask is `Armed`. Inside an `Armed` connection string or psql meta-command line, its
/// `password=` values, secret `name=value` and JSON pairs, `Bearer` credentials and URI
/// password come back as `ConnectionValue` spans, and code quoted in code (a dollar body, a
/// string with doubled quotes) is read again to [`MAX_DEPTH`] for its quoted values. Sorted by
/// start, without duplicates; every range lies on character boundaries of `text`.
pub fn secret_spans(text: &str) -> Vec<(Range<usize>, SecretSpanKind)> {
    let mut out = Vec::new();
    spans_into(text, 0, false, &|r| r, &mut out);
    out.sort_by_key(|(r, k)| (r.start, std::cmp::Reverse(r.end), *k as u8));
    out.dedup();
    out
}
// ## m4b-t01a-seams

// ## m4b-t06-secrets
/// `secret_spans` of `text` read at `depth`, each range mapped into the outer text by `map`
/// (a range of `text` to a range of the outermost text).
///
/// ## m5-t48-redact
/// `code`: `text` is a dynamic SQL body ([`Role::Dynamic`]), so its own bare values count as
/// they do at the top (`EXECUTE IMMEDIATE 'CREATE USER u IDENTIFIED BY tiger'`); its comments
/// and the code quoted in it are still read as prose.
fn spans_into(
    text: &str,
    depth: u8,
    code: bool,
    map: &dyn Fn(Range<usize>) -> Range<usize>,
    out: &mut Vec<(Range<usize>, SecretSpanKind)>,
) {
    let mut masks = Vec::new();
    let mut secrets = Vec::new();
    scan_into(text, depth, 0, Readings::Full, &mut masks, &mut secrets);
    // ## m4b-t06-secrets (fix round 1, I1): what one reading masked inside a comment (`#` is
    // one in the MySQL reading only: `# password reset flow`).
    let in_comment: std::collections::HashSet<(usize, usize)> = masks
        .iter()
        .filter(|m| m.depth > depth)
        .map(|m| (m.range.start, m.range.end))
        .collect();
    // ## m4b-t06-secrets (fix round 2, n1): built only when a cross-reading downgrade asks.
    let glued: std::cell::OnceCell<GluedHashes> = std::cell::OnceCell::new();
    for m in masks {
        // ## m4b-t06-secrets (fix round 1, I1): code quoted in code, or a comment body (the
        // mask's own scan depth, in either reading), is read again; its bare words are too
        // often prose or names (`-- rotate the password monthly`, `EXECUTE 'GRANT … ' ||
        // password_col`): only quoted values count there.
        // ## m4b-t06-secrets (fix round 2, n1): not when that comment is a `#` glued to a name.
        // ## m5-t48-redact: not a dynamic SQL body's own scan (`code`).
        let nested = (depth > 0 && !code)
            || m.depth > depth
            || (in_comment.contains(&(m.range.start, m.range.end))
                && !glued
                    .get_or_init(|| GluedHashes::new(text))
                    .before(m.range.start));
        let piece = &text[m.range.clone()];
        let kind = match m.role {
            Role::Value if nested && !piece.starts_with(['\'', '"', '$']) => SecretSpanKind::Armed,
            Role::Value => SecretSpanKind::Value,
            // ## m4b-t06-secrets (fix round 1, I2): C9 inside comments too.
            Role::Connection if !pair_names_a_value(text, m.range.start) => SecretSpanKind::Armed,
            Role::Connection => SecretSpanKind::ConnectionValue,
            Role::Conninfo | Role::Meta | Role::Armed | Role::Dynamic { .. } => {
                SecretSpanKind::Armed
            }
        };
        out.push((map(m.range.clone()), kind));
        // ## m5-t48-redact: a dynamic SQL body is read again for its values.
        if let Role::Dynamic { code } = m.role {
            if depth < MAX_DEPTH {
                quoted_code(piece, m.range.start, depth + 1, code, true, map, out);
            }
            continue;
        }
        if !matches!(m.role, Role::Conninfo | Role::Meta) {
            continue;
        }
        let mut values: Vec<&str> = key_values(piece);
        values.extend(string_secrets(piece, true));
        values.extend(uri_password(piece));
        for v in values {
            if v.is_empty() {
                continue;
            }
            let at = v.as_ptr() as usize - piece.as_ptr() as usize;
            // ## m4b-t06-secrets (fix round 1, I2): only a pair whose name names the value.
            if !pair_names_a_value(piece, at) {
                continue;
            }
            let start = m.range.start + at;
            out.push((map(start..start + v.len()), SecretSpanKind::ConnectionValue));
        }
        if m.role == Role::Conninfo && depth < MAX_DEPTH {
            quoted_code(piece, m.range.start, depth + 1, false, false, map, out);
        }
    }
}

// ## m4b-t06-secrets (fix round 2, n1)
/// The first `#` on `at`'s line before `at` is glued to a name (`CREATE USER app#1 IDENTIFIED
/// BY tiger`, an Oracle name). MySQL does read it as a comment ("From a `#` character to the
/// end of the line", MySQL 8.4 Reference Manual §11.7; `#` is not among the unquoted
/// identifier characters `[0-9,a-z,A-Z$_]`, §11.2), so only the standard reading sees the
/// value; the warning trusts that reading here rather than stay quiet. One pass over the text,
/// then a binary search per question (linear on a 2 MiB line too).
struct GluedHashes {
    /// Per line: its start, and its first `#` when that `#` is glued to a name.
    lines: Vec<(usize, Option<usize>)>,
}

impl GluedHashes {
    fn new(text: &str) -> Self {
        let b = text.as_bytes();
        let mut lines = Vec::new();
        let mut start = 0;
        let mut first: Option<usize> = None;
        for (i, &c) in b.iter().enumerate() {
            if c == b'#' && first.is_none() {
                first = Some(i);
            }
            if c == b'\n' || i + 1 == b.len() {
                let glued = first.filter(|&h| {
                    h > start
                        && (b[h - 1].is_ascii_alphanumeric()
                            || matches!(b[h - 1], b'_' | b'$')
                            || b[h - 1] >= 0x80)
                });
                lines.push((start, glued));
                start = i + 1;
                first = None;
            }
        }
        GluedHashes { lines }
    }

    /// The first `#` on `at`'s line comes before `at` and is glued to a name.
    fn before(&self, at: usize) -> bool {
        let i = self.lines.partition_point(|&(s, _)| s <= at);
        i > 0 && self.lines[i - 1].1.is_some_and(|h| h < at)
    }
}

// ## m4b-t06-secrets
/// The spans of the code quoted in `piece` (a masked string token starting at `at` of the text
/// `map` maps from): a dollar body as it stands, or a `'…'`/`"…"` string with a doubled quote
/// (`EXECUTE 'ALTER ROLE r PASSWORD ''x'''`), read with each doubled quote as one.
///
/// ## m5-t48-redact
/// With `force` (a dynamic SQL body, [`Role::Dynamic`]) a quoted string is read even without a
/// doubled quote, and once more with backslash escapes when it has a backslash (MySQL
/// `PREPARE s FROM '… \'x\''`). With `code`, the body's own bare values count
/// ([`spans_into`]).
fn quoted_code(
    piece: &str,
    at: usize,
    depth: u8,
    code: bool,
    force: bool,
    map: &dyn Fn(Range<usize>) -> Range<usize>,
    out: &mut Vec<(Range<usize>, SecretSpanKind)>,
) {
    let b = piece.as_bytes();
    match b.first() {
        Some(b'$') => {
            // `$tag$ … $tag$`: the body between the tags (an unclosed body runs to the end).
            let Some(tag_len) = piece[1..].find('$').map(|p| p + 2) else {
                return;
            };
            let tag = &piece[..tag_len];
            let body_end = if piece.len() >= 2 * tag_len && piece.ends_with(tag) {
                piece.len() - tag_len
            } else {
                piece.len()
            };
            let body = &piece[tag_len..body_end];
            let base = at + tag_len;
            spans_into(
                body,
                depth,
                code,
                &|r| map(r.start + base..r.end + base),
                out,
            );
        }
        Some(&q @ (b'\'' | b'"')) => {
            let end = if b.len() >= 2 && b[b.len() - 1] == q {
                b.len() - 1
            } else {
                b.len()
            };
            let cb = &b[1..end];
            if !force && !cb.windows(2).any(|w| w == [q, q]) {
                return;
            }
            // ## m5-t48-redact: the backslash reading of a dynamic SQL body too.
            let backslash = force && cb.contains(&b'\\');
            for escapes in [false, true].into_iter().take(1 + usize::from(backslash)) {
                // `starts[i]`/`ends[i]`: where byte `i` of the unescaped text starts and ends in
                // the content (one byte into `piece`); an escape is two bytes for one (ASCII, so
                // the unescaped bytes stay UTF-8).
                let Some(u) = unescape(cb, q, escapes) else {
                    continue;
                };
                spans_into(
                    &u.text,
                    depth,
                    code,
                    &|r: Range<usize>| {
                        let start = at + 1 + u.starts[r.start];
                        let end = if r.end > r.start {
                            at + 1 + u.ends[r.end - 1]
                        } else {
                            start
                        };
                        map(start..end)
                    },
                    out,
                );
            }
        }
        _ => {}
    }
}
// ## m4b-t06-secrets

// ## m4b-t06-secrets
/// M3's redactor as it was before Task 6, the reference of `redact_is_byte_identical_to_m3`.
#[cfg(test)]
mod m3_base;

// ## m5-t48-redact
#[cfg(test)]
mod m5_t48_tests;
// ## m5-t48-redact (fix round 1): the reviewer's hostile corpus, as assertions.
#[cfg(test)]
mod m5_t48_fr1_tests;
#[cfg(test)]
mod m5_t48_fr2_tests;
#[cfg(test)]
mod m5_t48_hostile;

#[cfg(test)]
mod m4b_t06_tests {
    use super::*;
    use proptest::prelude::*;

    /// Every range `redact` masks lies inside one `secret_spans` range.
    fn covered(text: &str) -> Result<(), String> {
        let mut masks = Vec::new();
        let mut secrets = Vec::new();
        scan_into(text, 0, 0, Readings::Full, &mut masks, &mut secrets);
        let spans = secret_spans(text);
        for m in &masks {
            if !spans
                .iter()
                .any(|(r, _)| r.start <= m.range.start && m.range.end <= r.end)
            {
                return Err(format!("{text:?}: {:?} not in {spans:?}", m.range));
            }
        }
        Ok(())
    }

    #[test]
    fn value_and_armed_are_told_apart() {
        // C9: `password_hash = 'x'` is masked in history but is no value position.
        let t = "SELECT * FROM users WHERE password_hash = 'x'";
        assert_eq!(secret_spans(t), [(42..45, SecretSpanKind::Armed)]);
        let t = "ALTER ROLE app PASSWORD 'x'";
        assert_eq!(secret_spans(t), [(24..27, SecretSpanKind::Value)]);
        let t = "CREATE USER u IDENTIFIED BY tiger";
        assert_eq!(secret_spans(t), [(28..33, SecretSpanKind::Value)]);
        // A connection string: the whole string is masked; its password is the value.
        let t = "SELECT dblink_connect('host=h password=pw')";
        assert_eq!(
            secret_spans(t),
            [
                (22..42, SecretSpanKind::Armed),
                (39..41, SecretSpanKind::ConnectionValue)
            ]
        );
        assert!(secret_spans("SELECT 1").is_empty());
        // The word names the value (`MASTER_PASSWORD`, `@pw`) or only mentions one.
        let value = |t: &str| {
            secret_spans(t)
                .iter()
                .any(|(_, k)| *k == SecretSpanKind::Value)
        };
        for t in [
            "UPDATE users SET password = 's3cret'",
            "CHANGE MASTER TO MASTER_PASSWORD='s3cret'",
            "SELECT 's3cret' INTO @pw",
            "SET @db_pass = 's3cret'",
            "UPDATE t SET api_key = 's3cret'",
        ] {
            assert!(value(t), "{t}");
        }
        for t in [
            "SET @password_hash = 's3cret'",
            "SELECT 'x' INTO @password_hash",
            "UPDATE t SET api_key_id = 's3cret'",
            "UPDATE t SET passwd_changed = '2030-01-01'",
        ] {
            assert!(!value(t), "{t}");
            assert!(!secret_spans(t).is_empty(), "{t}: still masked in history");
        }
    }

    #[test]
    fn spans_cover_every_mask_of_the_corpus() {
        for t in [
            "ALTER ROLE app PASSWORD 's3cret'",
            "\\connect db u password=s3cret",
            "SELECT 'a\\'; ALTER ROLE r PASSWORD 's3cret'",
            "DO $$ BEGIN EXECUTE 'ALTER ROLE r PASSWORD ''s3cret'''; END $$",
            "-- password s3cret\nSELECT 1",
            "SELECT '' INTO @pw",
        ] {
            covered(t).unwrap();
        }
    }

    proptest! {
        #[test]
        fn spans_cover_every_mask(
            s in "(PASSWORD|IDENTIFIED|BY|WITH|FOR|REPLACE|U&|E|\\$\\$|\\$t\\$|'|''|\"|`|\\\\|;|=|\\(|\\)|/\\*|\\*/|--|\n| |ş|İ|x|1|password=|://u:p@h|pgp_sym_encrypt|INTO|@pw|PRAGMA|key){0,40}"
        ) {
            prop_assert!(covered(&s).is_ok(), "{}", covered(&s).unwrap_err());
            for (r, _) in secret_spans(&s) {
                prop_assert!(s.get(r.clone()).is_some(), "{s:?}: {r:?}");
            }
        }
    }

    // ## m4b-t06-secrets (fix round 1; controller ruling on deviation 1)
    /// `redact` and `scrub` give exactly what M3's redactor (`m3_base`, vendored for this
    /// test only) gives: the text, `changed`, the secrets and both scrubs.
    ///
    /// ## m5-t48-redact (named exception)
    /// Task 48 adds two readings, so the identity holds for M3's two readings alone
    /// (`Readings::M4b`, the ones production still runs first); production (`Readings::Full`)
    /// must then hide everything M3 hid ([`hides_what_m3_hid`]), on every text these tests
    /// generate.
    pub(super) fn same_as_m3(t: &str) -> Result<(), String> {
        let (new, old) = (redact_with(t, Readings::M4b), super::m3_base::redact(t));
        if (&new.text, new.changed) != (&old.text, old.changed) {
            return Err(format!("redact {t:?}: {:?} vs {:?}", new.text, old.text));
        }
        // ## m5-t48-redact (fix round 1, I2; named exception): the pair readers no longer
        // read a pair inside a value they took (`password=password=x`: M3 also kept `x`), so
        // the secrets may lose such an inner value, never one that stands on its own; the
        // scrubs are compared exactly whenever the secrets are M3's.
        let same_secrets = new.secrets == old.secrets;
        if !same_secrets {
            for s in &new.secrets {
                if !old.secrets.contains(s) {
                    return Err(format!("redact {t:?}: a new secret {s:?}"));
                }
            }
            for s in &old.secrets {
                if !new.secrets.iter().any(|n| n.contains(s.as_str())) {
                    return Err(format!("redact {t:?}: M3's secret {s:?} is lost"));
                }
            }
        }
        let given = ["s3cret".to_owned(), "tiger".to_owned()];
        for secrets in [&given[..], &[]] {
            let (ours, m3) = (
                scrub_with(t, secrets, Readings::M4b),
                super::m3_base::scrub(t, secrets),
            );
            if same_secrets {
                if ours != m3 {
                    return Err(format!("scrub {t:?}"));
                }
                continue;
            }
            // ## m5-t48-redact (fix round 2, M5): the lists differ, so the scrubs are compared
            // by what they hide: every secret of 4 bytes or more M3's scrub removed stays
            // removed, except an inner value (one inside another of M3's secrets, the
            // documented echo loss).
            for x in old.secrets.iter().chain(secrets) {
                let inner = old.secrets.iter().any(|o| o != x && o.contains(x.as_str()));
                if x.len() >= MIN_SCRUB
                    && !inner
                    && !m3.0.contains(x.as_str())
                    && ours.0.contains(x.as_str())
                {
                    return Err(format!("scrub {t:?}: {x:?} kept: {:?}", ours.0));
                }
            }
        }
        hides_what_m3_hid(t, &old, &given)
    }

    // ## m5-t48-redact
    /// Production redaction is never weaker than M3's on `t` (`old` is M3's redaction of it):
    /// it masks whenever M3 masks, keeps every secret M3 found, and no secret of 4 bytes or
    /// more (the scrub floor) that M3 removed from the text or from a scrubbed error comes
    /// back.
    fn hides_what_m3_hid(
        t: &str,
        old: &super::m3_base::Redacted,
        given: &[String],
    ) -> Result<(), String> {
        let new = redact(t);
        if old.changed && !new.changed {
            return Err(format!("{t:?}: M3 masked, M5 does not"));
        }
        for s in &old.secrets {
            // ## m5-t48-redact (fix round 1): or inside one of M5's (`same_as_m3`).
            if !new.secrets.iter().any(|n| n.contains(s.as_str())) {
                return Err(format!("{t:?}: M3's secret {s:?} is not M5's"));
            }
            if s.len() >= MIN_SCRUB
                && !old.text.contains(s.as_str())
                && new.text.contains(s.as_str())
            {
                return Err(format!(
                    "{t:?}: {s:?} hidden by M3, kept by M5: {:?}",
                    new.text
                ));
            }
        }
        let error = format!("ERROR near '{t}' at line 1");
        let (old_err, _) = super::m3_base::scrub(&error, &old.secrets);
        let (new_err, _) = scrub(&error, &new.secrets);
        for s in old.secrets.iter().chain(given) {
            if s.len() >= MIN_SCRUB
                && !old_err.contains(s.as_str())
                && new_err.contains(s.as_str())
                && !echo_loss(&error, s, &old.secrets, &new_err)
            {
                return Err(format!("{t:?}: the scrub keeps {s:?}: {new_err:?}"));
            }
        }
        Ok(())
    }

    // ## m5-ci-5
    /// Whether every occurrence of `s` that the scrubbed `new_err` keeps can be one the
    /// documented echo loss allows (`same_as_m3`, fix round 1, I2): `s` is an inner value of
    /// one of M3's secrets (`password=` in `password=password=`), which M5 no longer reads as
    /// a secret of its own, and the kept occurrences are no more than those of `s` in `error`
    /// that lie outside every occurrence of the secrets around it (overlapping ones
    /// included). An occurrence inside one of them is part of a secret's echo and must go: the
    /// proptest found the scrub keeping the tail of `password=password=` echoed in
    /// `password=password=password=` (CI, seed `4d2668f6…`), while the key `password=` of
    /// `password=\u{200b}password=password=` may stay.
    fn echo_loss(error: &str, s: &str, old_secrets: &[String], new_err: &str) -> bool {
        let outer: Vec<&String> = old_secrets
            .iter()
            .filter(|o| o.as_str() != s && o.contains(s))
            .collect();
        if outer.is_empty() {
            return false;
        }
        let mut covered = vec![false; error.len()];
        for o in outer {
            for i in all_occurrences(error.as_bytes(), o.as_bytes()) {
                covered[i..i + o.len()].fill(true);
            }
        }
        let free = error
            .match_indices(s)
            .filter(|(i, _)| !covered[*i..*i + s.len()].iter().any(|&c| c))
            .count();
        new_err.matches(s).count() <= free
    }

    // ## m4b-t06-secrets (fix round 2, n3)
    /// 20,000 SQL-ish texts from a fixed generator over statement pieces that reach the masked
    /// paths and every control byte but the vertical tab, plus non-ASCII spaces: `redact` and
    /// `scrub` equal M3's on each, and enough of them are masked that the test cannot go
    /// vacuous.
    #[test]
    fn redact_is_byte_identical_to_m3_with_control_bytes() {
        const PIECES: &[&str] = &[
            "ALTER ROLE r PASSWORD ",
            "CREATE USER u IDENTIFIED BY ",
            "IDENTIFIED WITH mysql_native_password BY ",
            "SET PASSWORD FOR 'u'@'%' = ",
            "SET @pw := ",
            " INTO @pw",
            "PRAGMA key = ",
            "ATTACH 'x.db' AS x KEY ",
            "SELECT pgp_sym_encrypt(d, ",
            "SELECT crypt(",
            "set_config('app.secret', ",
            "dblink_connect('host=h password=",
            "'postgresql://u:",
            "@h/db'",
            "'{\"apiKey\": \"",
            "Bearer ",
            "\\connect db u password=",
            "-- password ",
            "# password ",
            "/* PASSWORD ",
            " */",
            "/*!80000 ",
            "$$",
            "$t$",
            "E'",
            "U&'",
            "'",
            "''",
            "\"",
            "`",
            "\\",
            "(",
            ")",
            ",",
            ";",
            "=",
            "s3cret",
            "tiger",
            "password_hash = ",
            "\n",
            " ",
            "İ",
            "ş",
        ];
        let mut controls: Vec<String> = (0u8..0x20)
            .chain([0x7f])
            .filter(|&c| c != 0x0b)
            .map(|c| char::from(c).to_string())
            .collect();
        for c in ['\u{a0}', '\u{85}', '\u{2028}', '\u{3000}', '\u{feff}'] {
            controls.push(c.to_string());
        }
        // xorshift64*: fixed seed, so a failure names a reproducible case number.
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545_f491_4f6c_dd1d)
        };
        let (cases, mut masked) = (20_000, 0);
        for case in 0..cases {
            let len = (next() % 24) as usize;
            let mut t = String::new();
            for _ in 0..len {
                let r = next();
                if r % 4 == 0 {
                    t.push_str(&controls[(r / 4) as usize % controls.len()]);
                } else {
                    t.push_str(PIECES[(r / 4) as usize % PIECES.len()]);
                }
            }
            if let Err(e) = same_as_m3(&t) {
                panic!("case {case}: {e}");
            }
            if redact(&t).changed {
                masked += 1;
            }
        }
        // Measured: 15,204 of 20,000 masked; a generator that stopped reaching the masked paths
        // fails here.
        println!("HV-FACT t06 identity_cases={cases} masked={masked}");
        assert!(masked * 4 >= cases, "only {masked} of {cases} masked");
    }

    #[test]
    fn redact_is_byte_identical_to_m3_on_the_corpus() {
        let corpus = [
            "ALTER ROLE app PASSWORD 's3cret'",
            "CREATE USER 'u'@'%' IDENTIFIED WITH mysql_native_password BY 's3cret'",
            "ALTER USER u IDENTIFIED BY 'n3w' REPLACE 's3cret'",
            "SET PASSWORD FOR 'u'@'localhost' = PASSWORD('s3cret')",
            "SELECT pgp_sym_encrypt('Alice SSN', 's3cret', 'cipher-algo=aes256')",
            "SELECT crypt('s3cret', gen_salt('bf'))",
            "SELECT pgp_pub_decrypt(msg, dearmor('k'), 's3cret')",
            "SELECT set_config('app.secret', 's3cret', false)",
            "PRAGMA main.key = 's3cret'; ATTACH 'x.db' AS x KEY 's3cret'",
            "SELECT 's3cret' INTO @pw; SET @db_pass := 's3cret'",
            "-- remember to rotate the password monthly\nSELECT 1",
            "# password reset flow\n/* the password column holds bcrypt hashes */",
            "SELECT '{\"password_changed_at\": \"2024-01-01\", \"apiKey\": \"s3cret\"}'",
            "INSERT INTO cfg VALUES ('password_min_length=12'), ('password_hash=abc')",
            "SELECT dblink_connect('postgresql://u:s3cret@h/db?sslmode=require')",
            "DO $$ BEGIN EXECUTE 'ALTER ROLE r PASSWORD ''s3cret'''; END $$",
            "\\connect host=h password=s3cret\nSELECT 2",
            "SELECT 'Authorization: Bearer s3cret'",
            "CHANGE MASTER TO MASTER_PASSWORD='s3cret', MASTER_HOST='h'",
            "/*!80000 ALTER USER u IDENTIFIED BY 's3cret' */",
        ];
        for t in corpus {
            same_as_m3(t).unwrap();
        }
    }

    /// The vocabulary of the SQL-shaped inputs: no vertical tab (M3 never returned on one, see
    /// `a_vertical_tab_is_white_space`); other control bytes and non-ASCII spaces are in
    /// (## m4b-t06-secrets, fix round 2, n3).
    const VOCAB: &str = "PASSWORD|IDENTIFIED|BY|WITH|FOR|REPLACE|RANDOM|SET|INTO|@pw|@@x|:=|PRAGMA|ATTACH|KEY|key|EXPLAIN|crypt|pgp_sym_encrypt|gen_salt|set_config|'app\\.secret'|password_hash|api_key|U&|E|N|\\$\\$|\\$t\\$|'|''|\"|`|\\\\|;|,|=|\\(|\\)|/\\*|\\*/|/\\*!80000|--|#|\n| |\t|ş|İ|ı|x|1|s3cret|tiger|password=|pwd=|\"apiKey\":|Bearer |://u:p@h|\\{|\\}|\\x00|\\x01|\\x1f|\\x0c|\r|\\x7f|\\x{a0}|\\x{85}|\\x{3000}|\\x{feff}|pgp_pub_decrypt|AES_ENCRYPT|password_changed_at|sp_addlogin";

    // ## m4b-t06-secrets (p3)
    /// The identity proptests' case count: 4,000, or 20,000 with `HACIVAT_IDENTITY_FULL=1`
    /// (the nightly `build-test`). Read here because `with_cases` overrides `PROPTEST_CASES`.
    fn identity_cases() -> u32 {
        if std::env::var("HACIVAT_IDENTITY_FULL").as_deref() == Ok("1") {
            20_000
        } else {
            4_000
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(identity_cases()))]
        #[test]
        fn redact_is_byte_identical_to_m3(
            s in proptest::string::string_regex(&format!("({VOCAB}){{0,48}}")).unwrap()
        ) {
            prop_assert!(same_as_m3(&s).is_ok(), "{}", same_as_m3(&s).unwrap_err());
        }

        #[test]
        fn redact_is_byte_identical_to_m3_on_any_text(s in "\\PC{0,80}") {
            prop_assert!(same_as_m3(&s).is_ok(), "{}", same_as_m3(&s).unwrap_err());
        }

    }

    proptest! {
        // A hang guard: fewer cases suffice.
        #![proptest_config(ProptestConfig::with_cases(3_000))]
        /// The one change to `redact`: a vertical tab is white space. M3 never returned once a
        /// vertical tab started a token (every vertical tab outside quotes, in either reading,
        /// at any depth), so on every text M3 returns on, the change is never reached and the
        /// two tests above hold; on the others the scan now ends (this test hangs otherwise).
        #[test]
        fn a_vertical_tab_never_hangs_the_scan(
            s in proptest::string::string_regex(&format!("({VOCAB}|\u{b}){{0,40}}")).unwrap()
        ) {
            let r = redact(&s);
            let _ = scrub(&s, &r.secrets);
            for (range, _) in secret_spans(&s) {
                prop_assert!(s.get(range).is_some());
            }
        }
    }

    #[test]
    fn a_vertical_tab_is_white_space() {
        // M3 spun forever on these (`u8::is_ascii_whitespace` leaves out 0x0b).
        for (t, masked) in [
            ("SELECT\u{b}1", "SELECT\u{b}1"),
            (
                "ALTER ROLE r PASSWORD\u{b}'s3cret'",
                "ALTER ROLE r PASSWORD\u{b}'***'",
            ),
            (
                "SELECT crypt('app\u{b}secret', 'k')",
                "SELECT crypt('***', '***')",
            ),
        ] {
            assert_eq!(redact(t).text, masked, "{t:?}");
            let _ = secret_spans(t);
        }
    }

    #[test]
    fn comment_prose_is_never_a_value() {
        // I1: a bare word after a secret word in a comment is prose; a quoted value, a
        // `password=` value and a URI password in a comment still are values.
        for t in [
            "-- remember to rotate the password monthly",
            "-- password policy: at least twelve characters",
            "-- TODO change password later",
            "# password reset flow",
            "/* the password column holds bcrypt hashes */",
            "-- IDENTIFIED BY is MySQL syntax",
        ] {
            let s = secret_spans(t);
            assert!(
                s.iter().all(|(_, k)| *k == SecretSpanKind::Armed),
                "{t}: {s:?}"
            );
        }
        for t in [
            "/* CREATE USER a PASSWORD 's3cret' */ SELECT 1",
            "-- password=s3cret",
            "-- prod: postgresql://u:s3cret@db/orders",
        ] {
            let s = secret_spans(t);
            assert!(
                s.iter()
                    .any(|(r, k)| *k != SecretSpanKind::Armed && t[r.clone()].contains("s3cret")),
                "{t}: {s:?}"
            );
        }
    }

    #[test]
    fn pair_names_follow_c9_inside_strings() {
        // I2: a pair whose name only mentions a secret is no value; one that names it is.
        let reported = |t: &str| {
            secret_spans(t)
                .into_iter()
                .filter(|(_, k)| *k != SecretSpanKind::Armed)
                .map(|(r, _)| t[r].to_owned())
                .collect::<Vec<_>>()
        };
        for t in [
            "SELECT '{\"password_changed_at\": \"2024-01-01\"}'",
            "SELECT '{\"password_policy\": \"strict\"}'::jsonb",
            "INSERT INTO cfg VALUES ('password_min_length=12')",
            "INSERT INTO cfg VALUES ('password_hash=abc')",
            "-- password_min_length=12",
        ] {
            assert!(reported(t).is_empty(), "{t}: {:?}", reported(t));
        }
        for t in [
            "SELECT 'host=h password=s3cret'",
            "SELECT 'Server=h;Pwd=s3cret;'",
            "SELECT '{\"access_token\": \"s3cret\"}'",
            "SELECT '{\"apiKey\":\"s3cret\"}'",
            "SELECT 'aws_secret_access_key=s3cret'",
            "SELECT 'Authorization: Bearer s3cret'",
            "SELECT 'file:x.db?key=s3cret'",
            "SELECT 'redis://:s3cret@cache:6379'",
        ] {
            assert_eq!(reported(t), ["s3cret"], "{t}");
        }
    }

    #[test]
    fn only_a_crypto_key_argument_is_a_value() {
        // m2: the key or password position, never the data, the options or a nested call.
        let values = |t: &str| {
            secret_spans(t)
                .into_iter()
                .filter(|(_, k)| *k == SecretSpanKind::Value)
                .map(|(r, _)| t[r].to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            values("SELECT pgp_sym_encrypt('Alice SSN', 'k3y', 'cipher-algo=aes256')"),
            ["'k3y'"]
        );
        assert_eq!(values("SELECT crypt('newpw', gen_salt('bf'))"), ["'newpw'"]);
        assert_eq!(
            values("SELECT pgp_pub_decrypt(msg, 'k3y', 'psw')"),
            ["'k3y'", "'psw'"]
        );
        assert_eq!(values("SELECT AES_ENCRYPT('data', 'k3y')"), ["'k3y'"]);
        // Every argument stays masked in history.
        let t = "SELECT pgp_sym_encrypt('Alice SSN', 'k3y')";
        assert_eq!(redact(t).text, "SELECT pgp_sym_encrypt('***', '***')");
    }
}
// ## m4b-t06-secrets
