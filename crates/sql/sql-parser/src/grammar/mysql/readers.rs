//! Readers over MySQL/MariaDB statement trees (M5 Task 16; `sql_parser::mysql_readers`): where
//! the secrets of a statement are, and what a `SHOW` statement shows.
//!
//! - [`secret_literals`]: the ranges of every string token inside a `SECRET_VALUE` node: the
//!   passwords, authentication strings and hashes of `CREATE USER`, `ALTER USER`, `SET PASSWORD`
//!   and MariaDB's `GRANT … IDENTIFIED BY` (`IDENTIFIED BY 'pw'`, `BY PASSWORD 'hash'`, `AS
//!   'hash'`, `USING 'auth'`, `PASSWORD('pw')`, `REPLACE 'current'`). History redaction
//!   (`hacivat-exec`'s text scan, M3/M5) masks each of them; a test there pins it. The scan stays
//!   the authority (it knows no dialect and reads statements the grammar does not); this reader
//!   is what a tree-based consumer uses.
//! - [`show_kind`]: the [`ShowKind`] of a `SHOW_STMT` (its leading `IDENT`s name the form).

use sql_syntax::{SyntaxKind as K, SyntaxNode};
use sql_text::TextRange;

pub use super::utility::ShowKind;

/// The ranges of the secret literals in `node`'s subtree (every string token of every
/// `SECRET_VALUE` node), in source order.
pub fn secret_literals(node: &SyntaxNode) -> Vec<TextRange> {
    node.descendants()
        .filter(|n| n.kind() == K::SECRET_VALUE)
        .flat_map(|n| {
            n.children_with_tokens()
                .filter_map(|e| e.into_token())
                .filter(|t| {
                    matches!(
                        t.kind(),
                        K::STRING | K::HEX_STRING | K::BIT_STRING | K::DOLLAR_STRING
                    )
                })
                .map(|t| t.text_range())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// What a MySQL/MariaDB `SHOW_STMT` shows, read from its leading words; `None` for another node
/// or a form the grammar does not list.
pub fn show_kind(node: &SyntaxNode) -> Option<ShowKind> {
    if node.kind() != K::SHOW_STMT {
        return None;
    }
    // ## m5-t16b: `SHOW COUNT(*) WARNINGS | ERRORS`: the word after the `SHOW_COUNT` node.
    if node.children().any(|c| c.kind() == K::SHOW_COUNT) {
        let last = node
            .children_with_tokens()
            .filter_map(|e| e.into_token())
            .filter(|t| t.kind() == K::IDENT)
            .last()?;
        return if last.text().eq_ignore_ascii_case("WARNINGS") {
            Some(ShowKind::WarningCount)
        } else if last.text().eq_ignore_ascii_case("ERRORS") {
            Some(ShowKind::ErrorCount)
        } else {
            None
        };
    }
    let words: Vec<String> = node
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .skip(1)
        .take_while(|t| t.kind() == K::IDENT)
        .map(|t| t.text().to_string())
        .collect();
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    super::utility::match_show_form(&refs).map(|(kind, _, _)| kind)
}
