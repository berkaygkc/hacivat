//! MySQL/MariaDB optimizer hints read from a tree (M5 Task 15; the T4b review's carry M3 for
//! Task 26). A hint comment `/*+ … */` is trivia (`HINT_COMMENT`): the grammar never reads it,
//! and the tree keeps it where it stands. Right after a statement's or query block's keyword
//! (`SELECT`, `INSERT`, `REPLACE`, `UPDATE`, `DELETE`; whitespace only between) it is in the
//! same node as that keyword, directly after it, which is where the server reads hints (the
//! MySQL manual, "Optimizer Hints": "following the SELECT, UPDATE, INSERT, REPLACE, and DELETE
//! keyword"; MariaDB reads them from 12.0, older servers ignore them).
//!
//! Some hints change what a statement does, not only how it runs: `SET_VAR(foreign_key_checks =
//! OFF)`, `SET_VAR(unique_checks = OFF)`, `SET_VAR(sql_mode = …)` on a DML statement.
//! [`optimizer_hints`] lists every hint comment under a node with the keyword it follows;
//! [`OptimizerHint::set_vars`] reads its `SET_VAR` assignments. The reader fails closed: a body
//! it cannot scan (unbalanced parentheses or quotes, a character no hint has, an unterminated
//! comment) is an error, never an empty list. A classifier should treat a `SET_VAR` anywhere in
//! a statement as effective, attached or not (Task 26 decides).

use sql_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// The keywords a hint follows.
pub const HINT_KEYWORDS: [&str; 5] = ["SELECT", "INSERT", "REPLACE", "UPDATE", "DELETE"];

/// One `/*+ … */` comment in a tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptimizerHint {
    /// The `HINT_COMMENT` token.
    pub token: SyntaxToken,
    /// The keyword it follows (one of [`HINT_KEYWORDS`], a `WORD` token in the same node with
    /// only whitespace and line breaks between), or `None`: a hint anywhere else, which the
    /// server does not read as a hint.
    pub keyword: Option<SyntaxToken>,
}

/// One hint of a comment: `NAME` or `NAME(args)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintItem {
    /// The hint's name, ASCII upper-case (`SET_VAR`, `MAX_EXECUTION_TIME`, `NO_INDEX`, …).
    pub name: String,
    /// The text between its parentheses, as written (`None` without parentheses).
    pub args: Option<String>,
}

/// One `SET_VAR(variable = value)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetVar {
    /// The system variable, ASCII lower-case (`foreign_key_checks`).
    pub variable: String,
    /// The value as written, trimmed (`OFF`, `0`, `'STRICT_ALL_TABLES'`).
    pub value: String,
}

/// Why a hint comment's body could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintError {
    /// The comment has no closing `*/`.
    Unterminated,
    /// The body has something no hint has at this byte of the body (an unbalanced parenthesis
    /// or quote, a stray character, a `SET_VAR` that is not one `name = value`).
    Unreadable { at: usize },
}

/// Every optimizer hint comment in `node`'s subtree, in text order.
pub fn optimizer_hints(node: &SyntaxNode) -> Vec<OptimizerHint> {
    node.descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| t.kind() == SyntaxKind::HINT_COMMENT)
        .map(|token| {
            let keyword = keyword_before(&token);
            OptimizerHint { token, keyword }
        })
        .collect()
}

/// The hint keyword `token` directly follows in its node, if any.
fn keyword_before(token: &SyntaxToken) -> Option<SyntaxToken> {
    let mut prev = token.prev_sibling_or_token();
    while let Some(NodeOrToken::Token(t)) = &prev {
        match t.kind() {
            SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE => prev = t.prev_sibling_or_token(),
            SyntaxKind::WORD
                if HINT_KEYWORDS
                    .iter()
                    .any(|k| t.text().eq_ignore_ascii_case(k)) =>
            {
                return Some(t.clone());
            }
            _ => return None,
        }
    }
    None
}

impl OptimizerHint {
    /// The comment's body (between `/*+` and `*/`).
    pub fn body(&self) -> Result<&str, HintError> {
        body_of(self.token.text())
    }

    /// The hints of the body, in order.
    pub fn items(&self) -> Result<Vec<HintItem>, HintError> {
        items_of(self.body()?)
    }

    /// The body's `SET_VAR` assignments, in order (each `SET_VAR` holds exactly one).
    pub fn set_vars(&self) -> Result<Vec<SetVar>, HintError> {
        let mut out = Vec::new();
        for item in self.items()? {
            if item.name != "SET_VAR" {
                continue;
            }
            let args = item
                .args
                .as_deref()
                .ok_or(HintError::Unreadable { at: 0 })?;
            out.push(set_var(args)?);
        }
        Ok(out)
    }
}

fn body_of(text: &str) -> Result<&str, HintError> {
    let inner = text
        .strip_prefix("/*+")
        .ok_or(HintError::Unreadable { at: 0 })?;
    inner.strip_suffix("*/").ok_or(HintError::Unterminated)
}

/// Splits a hint body into items: `name [ '(' balanced args ')' ]`, separated by whitespace or
/// commas. Quotes (`'…'`, `"…"`, `` `…` ``; a doubled quote is one character, as MySQL's hint
/// scanner reads them) hide parentheses.
///
/// ## m5-t15-fr1 (review I1): a body holding a backslash anywhere is `Unreadable`. MySQL's hint
/// scanner escapes only a doubled quote, never a backslash, while the string lexers do; a reader
/// that took either convention could see a quote end where the server does not and hide a
/// `SET_VAR` (`QB_NAME("\") SET_VAR(…) QB_NAME(\"")`). Without a backslash the two readings
/// agree, so refusing it removes the question (fail closed).
fn items_of(body: &str) -> Result<Vec<HintItem>, HintError> {
    if let Some(at) = body.find('\\') {
        return Err(HintError::Unreadable { at });
    }
    let b = body.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    loop {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',') {
            i += 1;
        }
        if i == b.len() {
            return Ok(out);
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
            i += 1;
        }
        if i == start || b[start].is_ascii_digit() {
            return Err(HintError::Unreadable { at: start });
        }
        let name = body[start..i].to_ascii_uppercase();
        let mut j = i;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let args = if j < b.len() && b[j] == b'(' {
            let close = matching_paren(b, j)?;
            i = close + 1;
            Some(body[j + 1..close].to_string())
        } else {
            None
        };
        out.push(HintItem { name, args });
    }
}

/// The index of the `)` that closes the `(` at `open`.
fn matching_paren(b: &[u8], open: usize) -> Result<usize, HintError> {
    let mut depth = 0usize;
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            q @ (b'\'' | b'"' | b'`') => i = closing_quote(b, i, q)?,
            _ => {}
        }
        i += 1;
    }
    Err(HintError::Unreadable { at: open })
}

/// The index of the quote that closes the one at `open` (a doubled quote is one character; no
/// backslash escape: a body with a backslash never reaches here, ## m5-t15-fr1).
fn closing_quote(b: &[u8], open: usize, q: u8) -> Result<usize, HintError> {
    let mut i = open + 1;
    while i < b.len() {
        if b[i] == b'\\' {
            return Err(HintError::Unreadable { at: i });
        }
        if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                i += 2;
                continue;
            }
            return Ok(i);
        }
        i += 1;
    }
    Err(HintError::Unreadable { at: open })
}

/// `variable = value` (one assignment; a top-level comma is an error).
fn set_var(args: &str) -> Result<SetVar, HintError> {
    let b = args.as_bytes();
    let mut eq = None;
    let mut i = 0;
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            q @ (b'\'' | b'"' | b'`') => i = closing_quote(b, i, q)?,
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'=' if eq.is_none() && depth == 0 => eq = Some(i),
            b',' if depth == 0 => return Err(HintError::Unreadable { at: i }),
            _ => {}
        }
        i += 1;
    }
    let eq = eq.ok_or(HintError::Unreadable { at: 0 })?;
    let variable = args[..eq].trim();
    let value = args[eq + 1..].trim();
    let ident = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'.')
    };
    if !ident(variable) || value.is_empty() {
        return Err(HintError::Unreadable { at: 0 });
    }
    Ok(SetVar {
        variable: variable.to_ascii_lowercase(),
        value: value.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_split_into_items_and_set_vars() {
        let items = items_of(" SET_VAR(sql_mode = 'A,B(') NO_INDEX(t1 i) , BKA ").unwrap();
        assert_eq!(
            items,
            [
                HintItem {
                    name: "SET_VAR".into(),
                    args: Some("sql_mode = 'A,B('".into())
                },
                HintItem {
                    name: "NO_INDEX".into(),
                    args: Some("t1 i".into())
                },
                HintItem {
                    name: "BKA".into(),
                    args: None
                },
            ]
        );
        assert_eq!(
            set_var("sql_mode = 'A,B('").unwrap(),
            SetVar {
                variable: "sql_mode".into(),
                value: "'A,B('".into()
            }
        );
        assert!(set_var("a = 1, b = 2").is_err());
        assert!(set_var("a").is_err());
        assert!(items_of("SET_VAR(a = 1").is_err());
        assert!(items_of("SET_VAR(a = 'x)").is_err());
        assert!(items_of("; DROP").is_err());
        assert_eq!(body_of("/*+ x"), Err(HintError::Unterminated));
    }
}
