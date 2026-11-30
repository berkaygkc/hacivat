//! The leading keywords of a statement, comments skipped (m4b-demofix-10 fix round 2, R2).
//!
//! What a transaction-control statement does is read from its first few keywords
//! (`ROLLBACK [WORK | TRANSACTION] TO [SAVEPOINT] s`, `COMMIT AND [NO] CHAIN`). Comments may sit
//! before and between them (`-- undo\nROLLBACK TO SAVEPOINT s`, `ROLLBACK/*x*/TO s`), and a word
//! inside a comment is never a keyword. The session's classifier and the fake driver's
//! transaction tracking read the same words through [`leading_words`], so they agree.
//!
//! - Line comments: `--` and `#` (MySQL's), to the end of the line.
//! - Block comments: `/* … */`, nested on PostgreSQL and SQLite's PostgreSQL-like reading
//!   (`nested`), the first `*/` ends one on MySQL. An unterminated comment ends the text.
//! - A word is a run of ASCII letters, folded to upper case; the first other character (a `;`,
//!   a quote, a digit) ends the words.

/// Up to `max` leading keywords of `sql`, upper-cased, with every comment before and between
/// them skipped. `nested`: block comments nest (PostgreSQL).
pub fn leading_words(sql: &str, max: usize, nested: bool) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = sql;
    while words.len() < max {
        rest = skip_space_and_comments(rest, nested);
        let len = rest
            .char_indices()
            .find(|(_, c)| !c.is_ascii_alphabetic())
            .map_or(rest.len(), |(i, _)| i);
        if len == 0 {
            break;
        }
        words.push(rest[..len].to_ascii_uppercase());
        rest = &rest[len..];
    }
    words
}

/// `text` after its leading white space and comments.
fn skip_space_and_comments(text: &str, nested: bool) -> &str {
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("--").or_else(|| rest.strip_prefix('#')) {
            rest = r.find('\n').map_or("", |i| &r[i + 1..]);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = after_block_comment(r, nested);
        } else {
            return rest;
        }
    }
}

/// The text after the block comment whose opening `/*` was just before `text` (`""` when it
/// never ends).
fn after_block_comment(text: &str, nested: bool) -> &str {
    let mut depth = 1usize;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        match (bytes[i], bytes[i + 1]) {
            (b'*', b'/') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return &text[i..];
                }
            }
            (b'/', b'*') if nested => {
                depth += 1;
                i += 2;
            }
            _ => i += 1,
        }
    }
    ""
}

/// Whether a statement whose leading keywords are `words` (from [`leading_words`]) ends the
/// transaction: `COMMIT`, `END`, or `ROLLBACK`/`ABORT` that is not `ROLLBACK [WORK |
/// TRANSACTION] TO` a savepoint.
pub fn ends_transaction_words(words: &[String]) -> bool {
    match words.first().map(String::as_str) {
        Some("COMMIT" | "END") => true,
        Some("ROLLBACK" | "ABORT") => !words
            .iter()
            .skip(1)
            .find(|w| *w != "WORK" && *w != "TRANSACTION")
            .is_some_and(|w| w == "TO"),
        _ => false,
    }
}

/// Whether a statement whose leading keywords are `words` chains the next transaction (`AND
/// CHAIN`, never `AND NO CHAIN`).
pub fn chains_words(words: &[String]) -> bool {
    words.windows(2).any(|w| w[0] == "AND" && w[1] == "CHAIN")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(sql: &str) -> Vec<String> {
        leading_words(sql, 6, true)
    }

    #[test]
    fn comments_before_and_between_the_keywords_are_skipped() {
        assert_eq!(words("  -- a\n /* b */ select 1"), ["SELECT"]);
        assert_eq!(
            words("-- undo\nROLLBACK TO SAVEPOINT s"),
            ["ROLLBACK", "TO", "SAVEPOINT", "S"]
        );
        assert_eq!(words("ROLLBACK/*x*/TO s"), ["ROLLBACK", "TO", "S"]);
        assert_eq!(
            words("ROLLBACK -- c\nAND CHAIN"),
            ["ROLLBACK", "AND", "CHAIN"]
        );
        assert_eq!(
            words("rollback # to\n and chain"),
            ["ROLLBACK", "AND", "CHAIN"]
        );
        assert_eq!(words("rollback;"), ["ROLLBACK"]);
        assert_eq!(words("(select 1)"), Vec::<String>::new());
        assert_eq!(words("-- only a comment"), Vec::<String>::new());
        assert_eq!(words("/* never ends"), Vec::<String>::new());
    }

    #[test]
    fn block_comments_nest_only_where_the_dialect_nests_them() {
        let sql = "ROLLBACK /* a /* b */ TO */ AND CHAIN";
        assert_eq!(
            leading_words(sql, 6, true),
            ["ROLLBACK", "AND", "CHAIN"],
            "PostgreSQL"
        );
        assert_eq!(
            leading_words(sql, 6, false),
            ["ROLLBACK", "TO"],
            "MySQL: the first */ ends it"
        );
    }

    #[test]
    fn ends_and_chains_read_the_words_not_the_comments() {
        let ends = |sql: &str| ends_transaction_words(&words(sql));
        let chains = |sql: &str| chains_words(&words(sql));
        assert!(ends("COMMIT"));
        assert!(ends("end transaction"));
        assert!(ends("ROLLBACK"));
        assert!(ends("abort"));
        assert!(!ends("ROLLBACK TO SAVEPOINT s"));
        assert!(!ends("rollback work to s"));
        assert!(!ends("ROLLBACK TRANSACTION TO SAVEPOINT s"));
        assert!(!ends("-- undo\nROLLBACK TO SAVEPOINT s"));
        assert!(!ends("ROLLBACK/*x*/TO s"));
        assert!(ends("-- back to start\nROLLBACK AND CHAIN"));
        assert!(ends("ROLLBACK -- to\n"));
        assert!(!ends("SELECT 1"));
        assert!(chains("-- back to start\nROLLBACK AND CHAIN"));
        assert!(chains("ROLLBACK -- c\nAND CHAIN"));
        assert!(chains("commit and chain"));
        assert!(!chains("COMMIT AND NO CHAIN"));
        assert!(!chains("ROLLBACK -- and chain\n"));
    }
}
