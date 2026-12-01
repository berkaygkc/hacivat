//! Precedence tables for the Pratt expression parser (SQL-PARSE-03; M5 Task 4b owns this
//! directory: [`pg`], [`mysql`], [`sqlite`] and `data/prec/*.toml`).
//!
//! Each dialect's table is a data file (`data/prec/<dialect>.toml`, read with `include_str!`),
//! one row per precedence level and form, highest precedence first (alg/11's numbering). The
//! parser (`sql_parser::expr`) asks a table for the row an operator spelling belongs to, in
//! prefix or infix position, under the session's [`LexModes`] (MySQL `PIPES_AS_CONCAT`,
//! `HIGH_NOT_PRECEDENCE` select rows with `when`/`unless`). A table that does not parse is
//! `None` (fail closed: the parser then reads no operator), and a test pins that every table
//! parses and that every row has a parser test (`sql-parser/tests/expr_prec.rs`).
//!
//! MariaDB uses MySQL's table; the PG-wire servers use PostgreSQL's; a dialect without a
//! grammar has none.

use std::sync::OnceLock;

use serde::Deserialize;

use crate::{DialectId, LexModes};

pub mod mysql;
pub mod pg;
pub mod sqlite;

/// The `ops` spelling of "any operator token no other row of the table names" (PostgreSQL's
/// "any other operator" level).
pub const OTHER: &str = "<other>";

/// How an operator groups with another of its own level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Assoc {
    Left,
    Right,
    /// `a < b < c` is an error (PostgreSQL comparison operators, `BETWEEN`, `LIKE`, `IS`): a
    /// second operator of the level after one whose last part is an expression.
    #[serde(rename = "nonassoc")]
    NonAssoc,
    /// Never two of the level in a row, whatever ends the first (MySQL's predicates: their left
    /// operand is a `bit_expr`, so `a IN (1) IN (2)` is an error; ## m5-t04b-fr1).
    None,
}

/// How the parser reads an operator (which node it builds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    /// `a op b`: a `BinExpr` (runs of one level flat, R-M5-53).
    Binary,
    /// `op a`: a `PrefixExpr`.
    Prefix,
    /// `a [NOT] BETWEEN [SYMMETRIC] b AND c` (the `AND` is the form's own).
    Between,
    /// `a [NOT] IN (list | subquery)`.
    In,
    /// `a [NOT] LIKE b [ESCAPE c]` and its kin (`ILIKE`, `SIMILAR TO`, `GLOB`, `MATCH`,
    /// `REGEXP`, `RLIKE`).
    Like,
    /// `a IS [NOT] NULL|TRUE|FALSE|UNKNOWN|DISTINCT FROM b` (SQLite also `IS [NOT] b`).
    Is,
    /// `a ISNULL`, `a NOTNULL`.
    PostfixNull,
    /// `a COLLATE c`.
    Collate,
    /// `a::t` (PostgreSQL).
    Cast,
    /// `a[i]`, `a[i:j]` (PostgreSQL).
    Subscript,
    /// `a AT TIME ZONE z`, `a AT LOCAL` (PostgreSQL).
    AtTimeZone,
    /// `INTERVAL expr unit` (MySQL): a prefix form.
    Interval,
    /// SQLite's `ESCAPE` level: read as part of a `Like`, never an operator of its own.
    Escape,
    /// `.`: name parts are one `QualifiedName`; `(x).f` is a `FieldExpr` (PostgreSQL).
    Field,
}

impl Form {
    /// Whether the form is read in prefix position.
    pub fn is_prefix(self) -> bool {
        matches!(self, Form::Prefix | Form::Interval)
    }
}

/// A session mode a row needs or excludes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    PipesAsConcat,
    HighNotPrecedence,
}

impl Mode {
    fn on(self, m: LexModes) -> bool {
        match self {
            Mode::PipesAsConcat => m.pipes_as_concat,
            Mode::HighNotPrecedence => m.high_not_precedence,
        }
    }
}

/// One row: every spelling of one level and form.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecRow {
    /// A stable id (`pg-07`); the parser's tests name rows by it.
    pub id: String,
    /// alg/11's level: 1 is the tightest; a half step sits between two rows.
    pub level: f32,
    /// Punctuation as the lexer spells it, keywords in upper case, `"A B"` for two words,
    /// [`OTHER`] for any operator token.
    pub ops: Vec<String>,
    pub form: Form,
    pub assoc: Assoc,
    #[serde(default)]
    pub when: Option<Mode>,
    #[serde(default)]
    pub unless: Option<Mode>,
    /// The level the form's (last) right operand is read at, when it is not the next tighter
    /// one (## m5-t04b-fr1): MySQL's `BETWEEN … AND predicate` (its own level, read one nest
    /// deeper) and `LIKE simple_expr` (4.5: no bit operator; a looser operator after it is an
    /// error).
    #[serde(default)]
    pub operand_level: Option<f32>,
    #[serde(default)]
    pub note: String,
}

impl PrecRow {
    /// Whether the row holds under `modes`.
    pub fn active(&self, modes: LexModes) -> bool {
        self.when.is_none_or(|m| m.on(modes)) && self.unless.is_none_or(|m| !m.on(modes))
    }

    /// The level in half steps (1 → 2, 4.5 → 9): equal ranks are one level.
    pub fn rank(&self) -> u8 {
        // Levels are small positive multiples of 0.5 (checked when the table loads).
        (self.level * 2.0).round() as u8
    }

    /// The binding power: higher binds tighter. Two ranks apart, so `bp + 1` (a
    /// left-associative operator's right operand) never reaches the next level.
    pub fn bp(&self) -> u8 {
        bp_of_level(self.level)
    }

    /// The binding power the form's (last) right operand is read at: `operand_level`'s, else
    /// one above the row's own (only tighter operators).
    pub fn operand_bp(&self) -> u8 {
        self.operand_level
            .map_or(self.bp().saturating_add(1), bp_of_level)
    }

    /// Whether the row names `w1` (and `w2`, for a two-word spelling), ASCII
    /// case-insensitively; answers the number of tokens the spelling takes (1 or 2).
    fn spells(&self, w1: &str, w2: Option<&str>) -> Option<usize> {
        self.ops.iter().find_map(|op| match op.split_once(' ') {
            Some((a, b)) => (a.eq_ignore_ascii_case(w1)
                && w2.is_some_and(|w| b.eq_ignore_ascii_case(w)))
            .then_some(2),
            None => (op != OTHER && op.eq_ignore_ascii_case(w1)).then_some(1),
        })
    }
}

/// The binding power of a level (1 is the tightest; half steps allowed).
pub fn bp_of_level(level: f32) -> u8 {
    // Levels are small positive multiples of 0.5 (checked when the table loads).
    let rank = (level * 2.0).round() as u8;
    200u8.saturating_sub(rank.saturating_mul(4))
}

/// One set-operation level (`UNION`, `INTERSECT`, `EXCEPT`): 1 is the tightest.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetOpRow {
    pub id: String,
    pub level: u8,
    pub ops: Vec<String>,
}

/// A dialect's precedence table (alg/11 PARSE-03).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecTable {
    pub dialect: String,
    #[serde(rename = "row")]
    pub rows: Vec<PrecRow>,
    #[serde(rename = "set_op")]
    pub set_ops: Vec<SetOpRow>,
}

/// An operator the table matched: its row and how many tokens it spans.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpMatch<'a> {
    pub row: &'a PrecRow,
    pub tokens: usize,
}

impl PrecTable {
    /// The table in `src`, or `None` when it does not parse or breaks a rule: ids unique,
    /// levels positive half steps in order, every row with a spelling, `<other>` alone in its
    /// row, prefix forms only in prefix rows.
    pub fn parse(src: &str) -> Option<PrecTable> {
        let t: PrecTable = toml::from_str(src).ok()?;
        let mut ids = std::collections::BTreeSet::new();
        let mut last = 0.0f32;
        for r in &t.rows {
            let half = r.level * 2.0;
            let ok = ids.insert(r.id.clone())
                && r.level >= 1.0
                && r.level <= 40.0
                && (half - half.round()).abs() < f32::EPSILON
                && r.level >= last
                && !r.ops.is_empty()
                && (!r.ops.iter().any(|o| o == OTHER) || r.ops.len() == 1)
                && r.operand_level.is_none_or(|l| {
                    let h = l * 2.0;
                    (1.0..=40.0).contains(&l) && (h - h.round()).abs() < f32::EPSILON
                });
            if !ok {
                return None;
            }
            last = r.level;
        }
        for s in &t.set_ops {
            if !ids.insert(s.id.clone()) || s.ops.is_empty() || s.level == 0 {
                return None;
            }
        }
        Some(t)
    }

    /// The active rows under `modes`.
    pub fn rows(&self, modes: LexModes) -> impl Iterator<Item = &PrecRow> {
        self.rows.iter().filter(move |r| r.active(modes))
    }

    /// The row of the operator spelled `w1` (and `w2`) in infix or postfix position.
    pub fn infix(&self, w1: &str, w2: Option<&str>, modes: LexModes) -> Option<OpMatch<'_>> {
        self.find(w1, w2, modes, false)
    }

    /// The row of the operator spelled `w1` (and `w2`) in prefix position.
    pub fn prefix(&self, w1: &str, w2: Option<&str>, modes: LexModes) -> Option<OpMatch<'_>> {
        self.find(w1, w2, modes, true)
    }

    /// The "any other operator" row of the position, if the table has one.
    pub fn other(&self, prefix: bool, modes: LexModes) -> Option<&PrecRow> {
        self.rows(modes)
            .find(|r| r.form.is_prefix() == prefix && r.ops.iter().any(|o| o == OTHER))
    }

    /// Whether any active row names `w` as an operator (prefix or infix): such a word is never
    /// read as a name where an expression starts.
    pub fn names_operator_word(&self, w: &str, modes: LexModes) -> bool {
        self.rows(modes).any(|r| {
            r.ops.iter().any(|o| {
                o.split(' ')
                    .next()
                    .is_some_and(|first| first != OTHER && first.eq_ignore_ascii_case(w))
            })
        })
    }

    fn find(
        &self,
        w1: &str,
        w2: Option<&str>,
        modes: LexModes,
        prefix: bool,
    ) -> Option<OpMatch<'_>> {
        // A two-word spelling wins over a one-word one.
        let mut best: Option<OpMatch<'_>> = None;
        for r in self.rows(modes).filter(|r| r.form.is_prefix() == prefix) {
            if let Some(tokens) = r.spells(w1, w2)
                && best.is_none_or(|b| tokens > b.tokens)
            {
                best = Some(OpMatch { row: r, tokens });
            }
        }
        best
    }

    /// The set-operation level of `word` (`UNION`, …), if the dialect has it: 1 is the tightest.
    pub fn set_op_level(&self, word: &str) -> Option<u8> {
        self.set_ops
            .iter()
            .find(|s| s.ops.iter().any(|o| o.eq_ignore_ascii_case(word)))
            .map(|s| s.level)
    }
}

fn load(cell: &'static OnceLock<Option<PrecTable>>, src: &str) -> Option<&'static PrecTable> {
    cell.get_or_init(|| PrecTable::parse(src)).as_ref()
}

/// The table of `d`, or `None` when it has none (a dialect without a grammar) or its data does
/// not parse (fail closed).
pub fn prec_table(d: DialectId) -> Option<&'static PrecTable> {
    match d {
        DialectId::Postgres | DialectId::PgWire(_) => pg::table(),
        DialectId::MySql | DialectId::MariaDb => mysql::table(),
        DialectId::Sqlite => sqlite::table(),
        DialectId::Generic | DialectId::SqlServer | DialectId::ClickHouse | DialectId::Oracle => {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modes(pipes: bool, high_not: bool) -> LexModes {
        LexModes {
            pipes_as_concat: pipes,
            high_not_precedence: high_not,
            ..LexModes::default()
        }
    }

    #[test]
    fn every_table_parses_and_ids_are_unique() {
        for (d, name) in [
            (DialectId::Postgres, "pg"),
            (DialectId::MySql, "mysql"),
            (DialectId::MariaDb, "mysql"),
            (DialectId::Sqlite, "sqlite"),
        ] {
            let t = prec_table(d).unwrap_or_else(|| panic!("{d:?}"));
            assert_eq!(t.dialect, name);
            assert!(!t.rows.is_empty() && !t.set_ops.is_empty());
        }
        assert!(prec_table(DialectId::SqlServer).is_none());
        assert!(prec_table(DialectId::Generic).is_none());
    }

    #[test]
    fn a_broken_table_is_none() {
        // Out of order, duplicate id, unknown field, empty ops, `<other>` beside a spelling.
        let row = |id: &str, level: &str, ops: &str| {
            format!(
                "[[row]]\nid = \"{id}\"\nlevel = {level}\nops = {ops}\nform = \"binary\"\nassoc = \"left\"\n"
            )
        };
        let head = "dialect = \"x\"\n[[set_op]]\nid = \"s\"\nlevel = 1\nops = [\"UNION\"]\n";
        let ok = format!(
            "{head}{}{}",
            row("a", "1", "[\"+\"]"),
            row("b", "2", "[\"*\"]")
        );
        assert!(PrecTable::parse(&ok).is_some());
        for bad in [
            format!(
                "{head}{}{}",
                row("a", "2", "[\"+\"]"),
                row("b", "1", "[\"*\"]")
            ),
            format!(
                "{head}{}{}",
                row("a", "1", "[\"+\"]"),
                row("a", "2", "[\"*\"]")
            ),
            format!("{head}{}", row("a", "1", "[]")),
            format!("{head}{}", row("a", "1.3", "[\"+\"]")),
            format!("{head}{}", row("a", "1", "[\"<other>\", \"+\"]")),
            format!("{head}{}extra = 1\n", row("a", "1", "[\"+\"]")),
        ] {
            assert!(PrecTable::parse(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn binding_powers_follow_levels_with_room_for_a_left_operand() {
        let t = pg::table().unwrap();
        let mut rows: Vec<&PrecRow> = t.rows.iter().collect();
        rows.sort_by(|a, b| a.level.total_cmp(&b.level));
        for w in rows.windows(2) {
            if w[0].rank() < w[1].rank() {
                assert!(w[0].bp() > w[1].bp() + 1, "{} {}", w[0].id, w[1].id);
            } else {
                assert_eq!(w[0].bp(), w[1].bp());
            }
        }
        // The MySQL half step sits strictly between its neighbours.
        let my = mysql::table().unwrap();
        let bp = |id: &str| my.rows.iter().find(|r| r.id == id).unwrap().bp();
        assert!(bp("my-04") > bp("my-04c") + 1 && bp("my-04c") > bp("my-05") + 1);
    }

    #[test]
    fn spellings_prefix_infix_and_two_words() {
        let pg = pg::table().unwrap();
        let m = LexModes::default();
        assert_eq!(pg.prefix("-", None, m).unwrap().row.id, "pg-04");
        assert_eq!(pg.infix("-", None, m).unwrap().row.id, "pg-09");
        assert_eq!(pg.infix("similar", Some("to"), m).unwrap().tokens, 2);
        assert!(pg.infix("similar", Some("x"), m).is_none());
        assert_eq!(pg.infix("and", None, m).unwrap().row.id, "pg-15");
        assert!(
            pg.infix("@>", None, m).is_none(),
            "<other> is not a spelling"
        );
        assert_eq!(pg.other(false, m).unwrap().id, "pg-10");
        assert_eq!(pg.other(true, m).unwrap().id, "pg-10p");
        assert!(pg.names_operator_word("between", m));
        assert!(!pg.names_operator_word("name", m));
        let lite = sqlite::table().unwrap();
        assert!(lite.other(false, m).is_none());
        assert_eq!(lite.set_op_level("intersect"), lite.set_op_level("UNION"));
        assert!(pg.set_op_level("INTERSECT") < pg.set_op_level("UNION"));
        assert_eq!(pg.set_op_level("MINUS"), None);
    }

    #[test]
    fn mysql_modes_switch_rows() {
        let my = mysql::table().unwrap();
        let id = |w: &str, prefix: bool, m: LexModes| {
            let r = if prefix {
                my.prefix(w, None, m)
            } else {
                my.infix(w, None, m)
            };
            r.unwrap().row.id.clone()
        };
        assert_eq!(id("||", false, modes(false, false)), "my-16p");
        assert_eq!(id("||", false, modes(true, false)), "my-04c");
        assert_eq!(id("NOT", true, modes(false, false)), "my-13");
        assert_eq!(id("NOT", true, modes(false, true)), "my-03n");
        assert_eq!(
            my.rows(modes(false, false))
                .filter(|r| r.ops.contains(&"||".to_string()))
                .count(),
            1
        );
    }
}
