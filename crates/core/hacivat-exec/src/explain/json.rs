//! A bounded JSON reader for plan output (Task 47a).
//!
//! The M5 manifests are frozen (Task 1a writes every manifest change), and `hacivat-exec` has no
//! `serde_json` edge, so the PostgreSQL and MySQL JSON plans are read by this small reader. Plan
//! output is server text: the reader is strict (RFC 8259), never panics, and is bounded in depth
//! ([`MAX_JSON_DEPTH`]); the caller bounds the size ([`super::model::MAX_PLAN_BYTES`]). Object
//! keys keep their order, and numbers keep their text, so a value shown in a plan's details is
//! the server's own spelling.

use super::model::PlanError;

/// The deepest nesting of arrays and objects read (a PostgreSQL plan level is two: the node and
/// its `Plans` array). Deeper text is [`PlanError::TooDeep`]: the plan is shown raw.
pub(crate) const MAX_JSON_DEPTH: usize = 512;

/// A JSON value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    /// A number, as written.
    Num(Box<str>),
    Str(String),
    Arr(Vec<Json>),
    /// An object, its members in document order.
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// The member `key` of an object (the first one, should the server repeat a key).
    pub(crate) fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub(crate) fn as_obj(&self) -> Option<&[(String, Json)]> {
        match self {
            Json::Obj(m) => Some(m),
            _ => None,
        }
    }

    pub(crate) fn as_arr(&self) -> Option<&[Json]> {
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
            Json::Num(n) => &**n,
            Json::Str(s) => s.trim(),
            _ => return None,
        };
        text.parse::<f64>().ok().filter(|v| v.is_finite())
    }

    /// The value as detail text: a string as is, a number as written, `true`/`false`/`null`,
    /// an array of scalars joined with `", "`, anything else as compact JSON.
    pub(crate) fn render(&self) -> String {
        match self {
            Json::Str(s) => s.clone(),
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

    fn write_compact(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Num(n) => out.push_str(n),
            Json::Str(s) => write_string(s, out),
            Json::Arr(a) => {
                out.push('[');
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write_compact(out);
                }
                out.push(']');
            }
            Json::Obj(m) => {
                out.push('{');
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_string(k, out);
                    out.push(':');
                    v.write_compact(out);
                }
                out.push('}');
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

/// Reads `text` as one JSON value (surrounding white space allowed, nothing else after it).
pub(crate) fn parse(text: &str) -> Result<Json, PlanError> {
    let mut p = Reader {
        b: text.as_bytes(),
        at: 0,
    };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.at != p.b.len() {
        return Err(p.malformed());
    }
    Ok(v)
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn malformed(&self) -> PlanError {
        PlanError::Malformed { offset: self.at }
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

    fn word(&mut self, w: &[u8], v: Json) -> Result<Json, PlanError> {
        if self.b[self.at..].starts_with(w) {
            self.at += w.len();
            Ok(v)
        } else {
            Err(self.malformed())
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, PlanError> {
        match self.peek() {
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => self.string().map(Json::Str),
            Some(b't') => self.word(b"true", Json::Bool(true)),
            Some(b'f') => self.word(b"false", Json::Bool(false)),
            Some(b'n') => self.word(b"null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(self.malformed()),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, PlanError> {
        if depth > MAX_JSON_DEPTH {
            return Err(PlanError::TooDeep);
        }
        self.eat(b'{')?;
        let mut members = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(Json::Obj(members));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err(self.malformed());
            }
            let k = self.string()?;
            self.ws();
            self.eat(b':')?;
            self.ws();
            let v = self.value(depth)?;
            members.push((k, v));
            self.ws();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Json::Obj(members));
                }
                _ => return Err(self.malformed()),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, PlanError> {
        if depth > MAX_JSON_DEPTH {
            return Err(PlanError::TooDeep);
        }
        self.eat(b'[')?;
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            self.ws();
            items.push(self.value(depth)?);
            self.ws();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err(self.malformed()),
            }
        }
    }

    fn number(&mut self) -> Result<Json, PlanError> {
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
        // ASCII digits and signs only: always valid UTF-8.
        let text = std::str::from_utf8(&self.b[start..self.at]).map_err(|_| self.malformed())?;
        Ok(Json::Num(text.into()))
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

    fn string(&mut self) -> Result<String, PlanError> {
        self.eat(b'"')?;
        let mut out = String::new();
        loop {
            // Copy the run of plain bytes up to the next quote, backslash or control byte.
            let run = self.at;
            while matches!(self.peek(), Some(c) if c != b'"' && c != b'\\' && c >= 0x20) {
                self.at += 1;
            }
            // The input is a `&str` and the run stops only at ASCII bytes: a whole UTF-8 slice.
            out.push_str(std::str::from_utf8(&self.b[run..self.at]).map_err(|_| self.malformed())?);
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.at += 1;
                    let e = self.peek().ok_or_else(|| self.malformed())?;
                    self.at += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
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
                            out.push(c.unwrap_or(char::REPLACEMENT_CHARACTER));
                        }
                        _ => return Err(self.malformed()),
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
        let keys: Vec<&str> = v
            .as_obj()
            .unwrap()
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(keys, ["b", "a", "t", "n"]);
        assert_eq!(v.get("b").unwrap().render(), "1, -2.50, 3e2");
        assert_eq!(v.get("a").unwrap().as_str(), Some("x\"y\u{e9}\u{1F600}"));
        assert_eq!(v.get("t"), Some(&Json::Bool(true)));
        assert_eq!(Json::Str(" 1.20".into()).as_f64(), Some(1.2));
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
    }

    #[test]
    fn a_lone_surrogate_is_replaced() {
        assert_eq!(
            parse(r#""\ud800\u0041""#).unwrap().as_str(),
            Some("\u{FFFD}A")
        );
    }
}
