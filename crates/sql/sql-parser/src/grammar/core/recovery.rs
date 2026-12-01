//! The recovery sets (alg/11 PARSE-02 :128): where a rule that misses an element stops looking,
//! so the error is reported at the right token and the rest of the statement still parses.
//!
//! - statement level: the statement-start keywords, `;` and EOF;
//! - SELECT-clause level: `FROM WHERE GROUP HAVING WINDOW QUALIFY ORDER LIMIT OFFSET FETCH FOR
//!   UNION INTERSECT EXCEPT ) ;`;
//! - expression level: `, ) ] THEN ELSE END WHEN AS` and the clause level;
//! - list level: the separator and the closer;
//! - DDL column-definition level: `, )` and `CONSTRAINT PRIMARY UNIQUE CHECK FOREIGN REFERENCES`.
//!
//! Plus [`ALIAS_STOP`]: the words that are never a bare alias or a name where a clause may begin
//! (join keywords, `ON`, `USING`, `SET`, `RETURNING`, …), whatever the dialect's reservation.

use sql_dialect::kw;
use sql_syntax::SyntaxKind as K;

use crate::token_set::{KwSet, TokenSet};

/// Statement level: the heads every dialect's dispatch knows (alg/11 "statement-start
/// keywords").
pub const STATEMENT_KWS: KwSet = KwSet::new(&[
    kw::SELECT,
    kw::WITH,
    kw::VALUES,
    kw::TABLE,
    kw::INSERT,
    kw::REPLACE,
    kw::UPDATE,
    kw::DELETE,
    kw::MERGE,
    kw::CREATE,
    kw::ALTER,
    kw::DROP,
    kw::TRUNCATE,
    kw::GRANT,
    kw::REVOKE,
    kw::BEGIN,
    kw::START,
    kw::COMMIT,
    kw::ROLLBACK,
    kw::SAVEPOINT,
    kw::RELEASE,
    kw::SET,
    kw::SHOW,
    kw::EXPLAIN,
]);

/// Statement level, tokens.
pub const STATEMENT_TOKENS: TokenSet = TokenSet::new(&[K::SEMICOLON]);

/// SELECT-clause level.
pub const CLAUSE_KWS: KwSet = KwSet::new(&[
    kw::FROM,
    kw::WHERE,
    kw::GROUP,
    kw::HAVING,
    kw::WINDOW,
    kw::QUALIFY,
    kw::ORDER,
    kw::LIMIT,
    kw::OFFSET,
    kw::FETCH,
    kw::FOR,
    kw::UNION,
    kw::INTERSECT,
    kw::EXCEPT,
]);

/// SELECT-clause level, tokens.
pub const CLAUSE_TOKENS: TokenSet = TokenSet::new(&[K::R_PAREN, K::SEMICOLON]);

/// Expression level: the clause level and `THEN ELSE END WHEN AS`.
pub const EXPR_KWS: KwSet =
    CLAUSE_KWS.union(KwSet::new(&[kw::THEN, kw::ELSE, kw::END, kw::WHEN, kw::AS]));

/// Expression level, tokens.
pub const EXPR_TOKENS: TokenSet =
    CLAUSE_TOKENS.union(TokenSet::new(&[K::COMMA, K::R_PAREN, K::R_BRACK]));

/// List level (comma-separated, closed by `)`).
pub const LIST_TOKENS: TokenSet = TokenSet::new(&[K::COMMA, K::R_PAREN, K::SEMICOLON]);

/// DDL column-definition level: `, )` and the table-constraint heads (Tasks 14b, 16, 17).
pub const COLUMN_DEF_KWS: KwSet = KwSet::new(&[
    kw::CONSTRAINT,
    kw::PRIMARY,
    kw::UNIQUE,
    kw::CHECK,
    kw::FOREIGN,
    kw::REFERENCES,
]);

/// DDL column-definition level, tokens.
pub const COLUMN_DEF_TOKENS: TokenSet = TokenSet::new(&[K::COMMA, K::R_PAREN, K::SEMICOLON]);

/// Never a bare alias, and never read as a name where a clause, a join or an operator may
/// continue: whatever a dialect's keyword table says, these words keep their grammar meaning
/// (PostgreSQL does not reserve `LEFT` or `SET`, but `FROM a LEFT JOIN b` and `UPDATE t SET`
/// must not read them as aliases).
pub const ALIAS_STOP: KwSet = KwSet::new(&[
    kw::FROM,
    kw::WHERE,
    kw::GROUP,
    kw::HAVING,
    kw::WINDOW,
    kw::QUALIFY,
    kw::ORDER,
    kw::LIMIT,
    kw::OFFSET,
    kw::FETCH,
    kw::FOR,
    kw::UNION,
    kw::INTERSECT,
    kw::EXCEPT,
    kw::MINUS,
    kw::INTO,
    kw::ON,
    kw::USING,
    kw::JOIN,
    kw::INNER,
    kw::LEFT,
    kw::RIGHT,
    kw::FULL,
    kw::OUTER,
    kw::CROSS,
    kw::NATURAL,
    kw::STRAIGHT_JOIN,
    kw::SET,
    kw::VALUES,
    kw::RETURNING,
    kw::LOCK,
    kw::WITH,
    kw::AND,
    kw::OR,
    kw::NOT,
    kw::AS,
    kw::IS,
    kw::IN,
    kw::LIKE,
    kw::ILIKE,
    kw::BETWEEN,
    kw::WHEN,
    kw::THEN,
    kw::ELSE,
    kw::END,
    kw::ASC,
    kw::DESC,
    kw::NULLS,
    kw::COLLATE,
    kw::ESCAPE,
    kw::GLOB,
    kw::MATCH,
    kw::REGEXP,
    kw::RLIKE,
    kw::ISNULL,
    kw::NOTNULL,
    kw::XOR,
    kw::DIV,
    kw::MOD,
    kw::INDEXED,
    kw::PARTITION,
    kw::TABLESAMPLE,
    kw::USE,
    kw::FORCE,
    kw::IGNORE,
    kw::LATERAL,
    kw::DEFAULT,
    kw::OVER,
    kw::FILTER,
]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sets_hold_alg11s_members() {
        for k in [
            kw::FROM,
            kw::WHERE,
            kw::UNION,
            kw::EXCEPT,
            kw::FETCH,
            kw::FOR,
        ] {
            assert!(CLAUSE_KWS.contains(k) && EXPR_KWS.contains(k));
        }
        for k in [kw::THEN, kw::ELSE, kw::END, kw::WHEN, kw::AS] {
            assert!(EXPR_KWS.contains(k) && !CLAUSE_KWS.contains(k));
        }
        for t in [K::COMMA, K::R_PAREN, K::R_BRACK, K::SEMICOLON] {
            assert!(EXPR_TOKENS.contains(t));
        }
        assert!(LIST_TOKENS.contains(K::COMMA) && LIST_TOKENS.contains(K::R_PAREN));
        assert!(COLUMN_DEF_KWS.contains(kw::REFERENCES) && COLUMN_DEF_TOKENS.contains(K::COMMA));
        assert!(STATEMENT_KWS.contains(kw::SELECT) && STATEMENT_TOKENS.contains(K::SEMICOLON));
        // Every clause keyword is also an alias stop.
        for k in CLAUSE_KWS.iter() {
            assert!(ALIAS_STOP.contains(k), "{k:?}");
        }
    }
}
