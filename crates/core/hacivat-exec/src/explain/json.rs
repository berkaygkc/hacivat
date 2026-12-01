//! A bounded JSON reader for plan output (Task 47a).
//!
//! The M5 manifests are frozen (Task 1a writes every manifest change), and `hacivat-exec` has no
//! `serde_json` edge, so the PostgreSQL and MySQL JSON plans are read by this small reader. Plan
//! output is server text: the reader is strict (RFC 8259) and never panics, and it is bounded:
//!
//! - **Stack:** it is iterative (an explicit stack of open containers), and so is dropping a
//!   value, so no input depth can overflow the caller's stack. Nesting deeper than
//!   [`MAX_JSON_DEPTH`] is [`PlanError::TooDeep`].
//! - **Memory** (fix round 1, I2): at most [`MAX_JSON_VALUES`] values are read
//!   ([`PlanError::TooManyValues`] beyond), strings without escapes and numbers borrow the
//!   input, and the caller bounds the input ([`super::model::MAX_PLAN_BYTES`]).
//!
//! Object keys keep their order, and numbers keep their text, so a value shown in a plan's
//! details is the server's own spelling.

use std::borrow::Cow;

use super::model::{MAX_PLAN_NODES, PlanError};

/// The deepest nesting of arrays and objects read (a PostgreSQL plan level is two: the node and
/// its `Plans` array). Deeper text is [`PlanError::TooDeep`]: the plan is shown raw.
pub(crate) const MAX_JSON_DEPTH: usize = 512;

/// The most values (scalars and containers) one document may hold: eight per plan node.
pub(crate) const MAX_JSON_VALUES: usize = 8 * MAX_PLAN_NODES;

/// A JSON value borrowing the text it was read from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Json<'a> {
    Null,
    Bool(bool),
    /// A number, as written.
    Num(&'a str),
    /// A string; borrowed when it has no escape.
    Str(Cow<'a, str>),
    Arr(Vec<Json<'a>>),
    /// An object, its members in document order.
    Obj(Vec<(Cow<'a, str>, Json<'a>)>),
}

impl Drop for Json<'_> {
    /// Iterative: a deep value is dropped without recursion.
    fn drop(&mut self) {
        let mut stack: Vec<Json<'_>> = Vec::new();
        take_children(self, &mut stack);
        while let Some(mut v) = stack.pop() {
            take_children(&mut v, &mut stack);
            // `v` now has no children: its own drop does nothing more.
        }
    }
}

fn take_children<'a>(v: &mut Json<'a>, out: &mut Vec<Json<'a>>) {
    match v {
        Json::Arr(a) => out.append(a),
        Json::Obj(m) => out.extend(m.drain(..).map(|(_, v)| v)),
        _ => {}
    }
}

impl<'a> Json<'a> {
    /// The member `key` of an object (the first one, should the server repeat a key).
    pub(crate) fn get(&self, key: &str) -> Option<&Json<'a>> {
        match self {
            Json::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub(crate) fn as_obj(&self) -> Option<&[(Cow<'a, str>, Json<'a>)]> {
        match self {
            Json::Obj(m) => Some(m),
            _ => None,
        }
    }

    pub(crate) fn as_arr(&self) -> Option<&[Json<'a>]> {
        match self {
            Json::Arr(a) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    /// A finite number, from a JSON number or a string holding one (MySQL writes costs as
    /// strings: `"query_cost": "1.20"`).
    pub(crate) fn as_f64(&self) -> Option<f64> {
        let text = match self {
            Json::Num(n) => n,
            Json::Str(s) => s.trim(),
            _ => return None,
        };
        text.parse::<f64>().ok().filter(|v| v.is_finite())
    }

    /// The value as detail text: a string as is, a number as written, `true`/`false`/`null`,
    /// an array of scalars joined with `", "`, anything else as compact JSON.
    pub(crate) fn render(&self) -> String {
        match self {
            Json::Str(s) => s.to_string(),
            Json::Arr(a) if a.iter().all(Json::is_scalar) => {
                a.iter().map(Json::render).collect::<Vec<_>>().join(", ")
            }
            other => {
                let mut out = String::new();
                other.write_compact(&mut out);
                out
            }
        }
    }

    fn is_scalar(&self) -> bool {
        !matches!(self, Json::Arr(_) | Json::Obj(_))
    }

    /// Compact JSON, iteratively.
    fn write_compact(&self, out: &mut String) {
        enum Step<'v, 'a> {
            Value(&'v Json<'a>),
            Text(&'static str),
            Key(&'v str),
        }
        let mut todo = vec![Step::Value(self)];
        while let Some(step) = todo.pop() {
            match step {
                Step::Text(t) => out.push_str(t),
                Step::Key(k) => {
                    write_string(k, out);
                    out.push(':');
                }
                Step::Value(v) => match v {
                    Json::Null => out.push_str("null"),
                    Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                    Json::Num(n) => out.push_str(n),
                    Json::Str(s) => write_string(s, out),
                    Json::Arr(a) => {
                        out.push('[');
                        todo.push(Step::Text("]"));
                        for (i, item) in a.iter().enumerate().rev() {
                            todo.push(Step::Value(item));
                            if i > 0 {
                                todo.push(Step::Text(","));
                            }
                        }
                    }
                    Json::Obj(m) => {
                        out.push('{');
                        todo.push(Step::Text("}"));
                        for (i, (k, item)) in m.iter().enumerate().rev() {
                            todo.push(Step::Value(item));
                            todo.push(Step::Key(k));
                            if i > 0 {
                                todo.push(Step::Text(","));
                            }
                        }
                    }
                },
            }
        }
    }
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// An open container while reading.
enum Frame<'a> {
    Arr(Vec<Json<'a>>),
    /// The members so far and the key of the value being read.
    Obj(Vec<(Cow<'a, str>, Json<'a>)>, Cow<'a, str>),
}

/// Reads `text` as one JSON value (surrounding white space allowed, nothing else after it).
pub(crate) fn parse(text: &str) -> Result<Json<'_>, PlanError> {
    parse_counted(text).map(|(v, _)| v)
}

/// [`parse`], with the number of values read.
pub(crate) fn parse_counted(text: &str) -> Result<(Json<'_>, usize), PlanError> {
    let mut r = Reader {
        text,
        b: text.as_bytes(),
        at: 0,
        values: 0,
    };
    let mut stack: Vec<Frame<'_>> = Vec::new();
    r.ws();
    'value: loop {
        // Read one value; an opened non-empty container goes on the stack.
        r.count()?;
        let mut v = match r.peek() {
            Some(c @ (b'{' | b'[')) => {
                if stack.len() >= MAX_JSON_DEPTH {
                    return Err(PlanError::TooDeep);
                }
                r.at += 1;
                r.ws();
                if c == b'{' {
                    if r.peek() == Some(b'}') {
                        r.at += 1;
                        Json::Obj(Vec::new())
                    } else {
                        let key = r.key()?;
                        stack.push(Frame::Obj(Vec::new(), key));
                        continue 'value;
                    }
                } else if r.peek() == Some(b']') {
                    r.at += 1;
                    Json::Arr(Vec::new())
                } else {
                    stack.push(Frame::Arr(Vec::new()));
                    continue 'value;
                }
            }
            Some(b'"') => Json::Str(r.string()?),
            Some(b't') => r.word(b"true", Json::Bool(true))?,
            Some(b'f') => r.word(b"false", Json::Bool(false))?,
            Some(b'n') => r.word(b"null", Json::Null)?,
            Some(b'-' | b'0'..=b'9') => r.number()?,
            _ => return Err(r.malformed()),
        };
        // Hand the value to its container; close every container that ends here.
        loop {
            r.ws();
            match stack.last_mut() {
                None => {
                    if r.at != r.b.len() {
                        return Err(r.malformed());
                    }
                    return Ok((v, r.values));
                }
                Some(Frame::Arr(items)) => {
                    items.push(v);
                    match r.peek() {
                        Some(b',') => {
                            r.at += 1;
                            r.ws();
                            continue 'value;
                        }
                        Some(b']') => {
                            r.at += 1;
                            let Some(Frame::Arr(items)) = stack.pop() else {
                                return Err(r.malformed());
                            };
                            v = Json::Arr(items);
                        }
                        _ => return Err(r.malformed()),
                    }
                }
                Some(Frame::Obj(members, key)) => {
                    let k = std::mem::take(key);
                    members.push((k, v));
                    match r.peek() {
                        Some(b',') => {
                            r.at += 1;
                            r.ws();
                            *key = r.key()?;
                            continue 'value;
                        }
                        Some(b'}') => {
                            r.at += 1;
                            let Some(Frame::Obj(members, _)) = stack.pop() else {
                                return Err(r.malformed());
                            };
                            v = Json::Obj(members);
                        }
                        _ => return Err(r.malformed()),
                    }
                }
            }
        }
    }
}

struct Reader<'a> {
    text: &'a str,
    b: &'a [u8],
    at: usize,
    values: usize,
}

impl<'a> Reader<'a> {
    fn malformed(&self) -> PlanError {
        PlanError::Malformed { offset: self.at }
    }

    fn count(&mut self) -> Result<(), PlanError> {
        self.values += 1;
        if self.values > MAX_JSON_VALUES {
            Err(PlanError::TooManyValues)
        } else {
            Ok(())
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, c: u8) -> Result<(), PlanError> {
        if self.peek() == Some(c) {
            self.at += 1;
            Ok(())
        } else {
            Err(self.malformed())
        }
    }

    /// `"key"` `:`, and the white space after it.
    fn key(&mut self) -> Result<Cow<'a, str>, PlanError> {
        if self.peek() != Some(b'"') {
            return Err(self.malformed());
        }
        let k = self.string()?;
        self.ws();
        self.eat(b':')?;
        self.ws();
        Ok(k)
    }

    fn word(&mut self, w: &[u8], v: Json<'a>) -> Result<Json<'a>, PlanError> {
        if self.b[self.at..].starts_with(w) {
            self.at += w.len();
            Ok(v)
        } else {
            Err(self.malformed())
        }
    }

    fn number(&mut self) -> Result<Json<'a>, PlanError> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => self.digits(),
            _ => return Err(self.malformed()),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.malformed());
            }
            self.digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.malformed());
            }
            self.digits();
        }
        // ASCII bytes only: the slice is on character boundaries.
        let text = self
            .text
            .get(start..self.at)
            .ok_or_else(|| self.malformed())?;
        Ok(Json::Num(text))
    }

    fn digits(&mut self) {
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
    }

    fn hex4(&mut self) -> Result<u32, PlanError> {
        let end = self.at + 4;
        let digits = self.b.get(self.at..end).ok_or_else(|| self.malformed())?;
        let mut v = 0u32;
        for d in digits {
            let n = char::from(*d)
                .to_digit(16)
                .ok_or_else(|| self.malformed())?;
            v = v * 16 + n;
        }
        self.at = end;
        Ok(v)
    }

    /// A string: borrowed from the input unless it holds an escape.
    fn string(&mut self) -> Result<Cow<'a, str>, PlanError> {
        self.eat(b'"')?;
        let mut owned: Option<String> = None;
        loop {
            // The run of plain bytes up to the next quote, backslash or control byte. It stops
            // only at ASCII bytes, so it is on character boundaries.
            let run = self.at;
            while matches!(self.peek(), Some(c) if c != b'"' && c != b'\\' && c >= 0x20) {
                self.at += 1;
            }
            let plain = self
                .text
                .get(run..self.at)
                .ok_or_else(|| self.malformed())?;
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(match owned {
                        None => Cow::Borrowed(plain),
                        Some(mut s) => {
                            s.push_str(plain);
                            Cow::Owned(s)
                        }
                    });
                }
                Some(b'\\') => {
                    let out = owned.get_or_insert_with(String::new);
                    out.push_str(plain);
                    self.at += 1;
                    let e = self.peek().ok_or_else(|| self.malformed())?;
                    self.at += 1;
                    let c = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let c = if (0xD800..0xDC00).contains(&hi)
                                && self.b[self.at..].starts_with(b"\\u")
                            {
                                let back = self.at;
                                self.at += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00))
                                } else {
                                    // A lone high surrogate: replaced, and the next escape is
                                    // read on its own.
                                    self.at = back;
                                    None
                                }
                            } else {
                                char::from_u32(hi)
                            };
                            c.unwrap_or(char::REPLACEMENT_CHARACTER)
                        }
                        _ => return Err(self.malformed()),
                    };
                    if let Some(out) = owned.as_mut() {
                        out.push(c);
                    }
                }
                // A raw control byte, or the end of the text inside a string.
                _ => return Err(self.malformed()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_kind_of_value_and_keeps_key_order_and_number_text() {
        let v = parse(
            r#" {"b": [1, -2.50, 3e2], "a": "x\"y\u00e9\ud83d\ude00", "t": true, "n": null} "#,
        )
        .unwrap();
        let keys: Vec<&str> = v.as_obj().unwrap().iter().map(|(k, _)| &**k).collect();
        assert_eq!(keys, ["b", "a", "t", "n"]);
        assert_eq!(v.get("b").unwrap().render(), "1, -2.50, 3e2");
        assert_eq!(v.get("a").unwrap().as_str(), Some("x\"y\u{e9}\u{1F600}"));
        assert_eq!(v.get("t"), Some(&Json::Bool(true)));
        assert_eq!(Json::Str(" 1.20".into()).as_f64(), Some(1.2));
        assert_eq!(
            parse(r#"{"a":[1,{"b":"\n"}],"c":{}}"#).unwrap().render(),
            r#"{"a":[1,{"b":"\n"}],"c":{}}"#
        );
    }

    #[test]
    fn rejects_malformed_text_and_trailing_bytes() {
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\" 1}",
            "01",
            "1.",
            "-",
            "\"a",
            "\"\u{1}\"",
            "[1] x",
            "nul",
            "{\"a\":1,}",
            "\"\\x\"",
            "\"\\u12\"",
            "[",
            "[1",
            "{\"a\":",
            "{\"a\":1",
            "{1:2}",
            "[1 2]",
            "]",
            "{\"a\":1]",
            "[1}",
        ] {
            assert!(
                matches!(parse(bad), Err(PlanError::Malformed { .. })),
                "{bad:?}: {:?}",
                parse(bad)
            );
        }
    }

    #[test]
    fn nesting_past_the_limit_is_too_deep_not_a_stack_overflow() {
        let deep = "[".repeat(100_000);
        assert_eq!(parse(&deep), Err(PlanError::TooDeep));
        let ok = format!(
            "{}{}",
            "[".repeat(MAX_JSON_DEPTH),
            "]".repeat(MAX_JSON_DEPTH)
        );
        assert!(parse(&ok).is_ok());
        let over = format!(
            "{}{}",
            "[".repeat(MAX_JSON_DEPTH + 1),
            "]".repeat(MAX_JSON_DEPTH + 1)
        );
        assert_eq!(parse(&over), Err(PlanError::TooDeep));
    }

    #[test]
    fn reading_and_dropping_the_deepest_document_fits_a_small_stack() {
        let doc = format!("{}1{}", "{\"a\":[".repeat(255), "]}".repeat(255));
        let h = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                let v = parse(&doc).map(|v| v.render().len());
                v.is_ok()
            })
            .unwrap();
        assert!(h.join().unwrap());
    }

    #[test]
    fn a_lone_surrogate_is_replaced() {
        assert_eq!(
            parse(r#""\ud800\u0041""#).unwrap().as_str(),
            Some("\u{FFFD}A")
        );
    }

    /// I2: values are budgeted, and plain strings and numbers are not copied.
    #[test]
    fn values_are_budgeted_and_plain_text_is_borrowed() {
        let many = format!("[{}]", vec!["0"; MAX_JSON_VALUES].join(","));
        assert_eq!(parse(&many), Err(PlanError::TooManyValues));
        let fits = format!("[{}]", vec!["0"; MAX_JSON_VALUES - 1].join(","));
        assert_eq!(parse_counted(&fits).unwrap().1, MAX_JSON_VALUES);

        let v = parse(r#"{"plain": "abc", "esc": "a\nb", "n": 1.5}"#).unwrap();
        let m = v.as_obj().unwrap();
        assert!(matches!(m[0].0, Cow::Borrowed(_)), "keys borrow");
        assert!(matches!(m[0].1, Json::Str(Cow::Borrowed("abc"))));
        assert!(matches!(m[1].1, Json::Str(Cow::Owned(_))));
        assert_eq!(m[2].1, Json::Num("1.5"));
    }
}
