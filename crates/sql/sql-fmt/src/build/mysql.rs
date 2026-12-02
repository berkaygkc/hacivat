//! The MySQL/MariaDB builder rules (Task 30): where white space means something to the server
//! that no token shows, and the compound-statement blocks of stored programs (Task 16).
//!
//! - **Spacing kept as written** ([`spacing`]): a word and the `(` after it (without
//!   `IGNORE_SPACE`, `sum (x)` calls a stored function `sum` and `sum(x)` the built-in), a `.`
//!   and its neighbours (`t.select` is a column, `t. select` is not), an executable comment's
//!   edges (its body is spliced into the statement) and a `:` (a block label, `lbl:`). The first
//!   two are also what `verify::check` refuses to see changed, so they can never be the reason a
//!   statement is skipped.
//! - **Blocks** ([`is_block`], `Builder::block`): `BEGIN … END`, `IF`, `CASE`, `LOOP`, `WHILE`,
//!   `REPEAT` and their branches. Each `stmt;` of a block is on its own line, indented; a branch
//!   (`ELSEIF`, `ELSE`, `WHEN`) and the closing words (`END IF`, `UNTIL … END REPEAT`) start a
//!   line at the block's level. A `;` inside a block belongs to it (the T16 carry) and stays
//!   glued to its statement: no `;` is added or moved across a line.
//! - Keyword case: only words `verify::check` lets change case (reserved in every server line
//!   the context may mean, not next to a `.`); the parser's non-reserved keywords
//!   (`SHOW STATUS`, `ON DUPLICATE KEY`'s `DUPLICATE`) stay as typed (`core.rs`).

use sql_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken};

use super::core::{Builder, Sep, elems, is_word_token};
use crate::doc::DocId;

/// The spacing MySQL keeps as written (`original`), or `None` where the shared rules apply.
pub(crate) fn spacing(prev: &SyntaxToken, next: &SyntaxToken, original: Sep) -> Option<Sep> {
    let colon = |t: &SyntaxToken| t.kind() == K::OP && t.text() == ":";
    let kept = (next.kind() == K::L_PAREN && is_word_token(prev))
        || prev.kind() == K::DOT
        || next.kind() == K::DOT
        || prev.text().ends_with('.')
        || next.text().starts_with('.')
        || prev.kind() == K::EXECUTABLE_COMMENT
        || next.kind() == K::EXECUTABLE_COMMENT
        || colon(prev)
        || colon(next);
    kept.then_some(original)
}

/// Whether `k` is a block of a stored program (statements with their `;` as children).
pub(crate) fn is_block(k: K) -> bool {
    matches!(
        k,
        K::COMPOUND_STMT
            | K::IF_STMT
            | K::ELSE_IF_BRANCH
            | K::ELSE_BRANCH
            | K::CASE_STMT
            | K::CASE_STMT_WHEN
            | K::LOOP_STMT
            | K::WHILE_STMT
            | K::REPEAT_STMT
    )
}

fn is_branch(k: K) -> bool {
    matches!(k, K::ELSE_IF_BRANCH | K::ELSE_BRANCH | K::CASE_STMT_WHEN)
}

impl Builder<'_> {
    /// A block (module docs).
    pub(crate) fn block(&mut self, n: &SyntaxNode) -> DocId {
        let els = elems(n);
        let mut parts = Vec::new();
        let mut after_body = false;
        let mut i = 0;
        while i < els.len() {
            let e = &els[i];
            let stmt = i > 0
                && e.node().is_some()
                && !is_branch(e.kind())
                && els.get(i + 1).is_some_and(|x| x.is_tok(K::SEMICOLON));
            if stmt {
                let g = self.gap(&els[i - 1], e, Sep::HardLine);
                let d = self.el(e);
                let g2 = self.gap(e, &els[i + 1], Sep::Glue);
                let semi = self.el(&els[i + 1]);
                let inner = self.doc.concat([g, d, g2, semi]);
                parts.push(self.doc.indent(inner));
                after_body = true;
                i += 2;
                continue;
            }
            if i > 0 {
                let sep = if is_branch(e.kind()) || after_body {
                    Sep::HardLine
                } else {
                    Sep::Auto
                };
                parts.push(self.gap(&els[i - 1], e, sep));
            }
            // After a branch (`ELSE …`), the closing words start a line too.
            after_body = is_branch(e.kind());
            parts.push(self.el(e));
            i += 1;
        }
        self.doc.concat(parts)
    }
}
