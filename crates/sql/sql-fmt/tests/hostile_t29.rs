//! Hostile review probes (T29 review). Prints a verdict table; asserts nothing by default.

use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_fmt::verify::check;
use sql_fmt::{AllowedChanges, KeywordCase, normalize_keywords};
use sql_text::{TextRange, TextSize};

use AllowedChanges::{KeywordCaseOnly, WhitespaceOnly};

fn c(d: DialectId) -> DialectCtx {
    DialectCtx::new(d, None)
}

fn probe(label: &str, d: &DialectCtx, a: &str, b: &str, allowed: AllowedChanges) {
    let r = check(a, b, d, allowed);
    eprintln!(
        "{:<8} {:?} {:<44} {:?} -> {:?}  => {:?}",
        if r.is_ok() { "ACCEPT" } else { "refuse" },
        d.id,
        label,
        a,
        b,
        r
    );
}

#[test]
fn hostile_lexer_fidelity() {
    let my = c(DialectId::MySql);
    let pg = c(DialectId::Postgres);
    let lite = c(DialectId::Sqlite);
    let gn = c(DialectId::Generic);
    let w = WhitespaceOnly;
    // MySQL
    probe(
        "1abc ident vs 1 abc",
        &my,
        "SELECT 1abc FROM t",
        "SELECT 1 abc FROM t",
        w,
    );
    probe(
        "1 abc -> 1abc",
        &my,
        "SELECT 1 abc FROM t",
        "SELECT 1abc FROM t",
        w,
    );
    probe("N'x' vs N 'x'", &my, "SELECT N'x'", "SELECT N 'x'", w);
    probe("X'ab' vs X 'ab'", &my, "SELECT X'ab'", "SELECT X 'ab'", w);
    probe("b'01' vs b '01'", &my, "SELECT b'01'", "SELECT b '01'", w);
    probe(
        "0x1g ident",
        &my,
        "SELECT 0x1g FROM t",
        "SELECT 0x1 g FROM t",
        w,
    );
    probe(
        "0x1 g -> 0x1g",
        &my,
        "SELECT 0x1 g FROM t",
        "SELECT 0x1g FROM t",
        w,
    );
    probe(
        "1e1x ident",
        &my,
        "SELECT 1e1 x FROM t",
        "SELECT 1e1x FROM t",
        w,
    );
    probe("1. e1 -> 1.e1", &my, "SELECT 1. e1", "SELECT 1.e1", w);
    probe(
        "t.1e1 vs t .1e1",
        &my,
        "SELECT t.1e1 FROM t",
        "SELECT t .1e1 FROM t",
        w,
    );
    probe(
        "t.select -> t. select",
        &my,
        "SELECT t.select FROM t",
        "SELECT t. select FROM t",
        w,
    );
    probe(
        "t.select -> t\\n.select",
        &my,
        "SELECT t.select FROM t",
        "SELECT t\n.select FROM t",
        w,
    );
    probe("@a vs @ a", &my, "SELECT @a", "SELECT @ a", w);
    probe("@@x vs @@ x", &my, "SELECT @@x", "SELECT @@ x", w);
    probe("--x vs -- x", &my, "SELECT 1 --x\n", "SELECT 1 -- x\n", w);
    probe("-- at EOF trimmed", &my, "SELECT 1 -- ", "SELECT 1 --", w);
    probe("--\\t", &my, "SELECT 1 --\t\n,2", "SELECT 1 --\n,2", w);
    probe(
        "_utf8'x' vs _utf8 'x'",
        &my,
        "SELECT _utf8'x'",
        "SELECT _utf8 'x'",
        w,
    );
    probe("<=> split", &my, "SELECT 1 <=> 2", "SELECT 1 <= > 2", w);
    probe(
        "count (*) -> count(*)",
        &my,
        "SELECT count (*) FROM t",
        "SELECT count(*) FROM t",
        w,
    );
    probe(
        "`count` (x)",
        &my,
        "SELECT `count` (x)",
        "SELECT `count`(x)",
        w,
    );
    probe(
        "count/**/(x) -> count (x)",
        &my,
        "SELECT count/**/(x)",
        "SELECT count (x) /**/",
        w,
    );
    probe("/*! vs /* !", &my, "SELECT /*!1*/ 2", "SELECT /* !1*/ 2", w);
    probe("CRLF in string", &my, "SELECT 'a\r\nb'", "SELECT 'a\nb'", w);
    probe(
        "CRLF in block comment",
        &my,
        "SELECT /* a\r\nb */ 1",
        "SELECT /* a\nb */ 1",
        w,
    );
    probe(
        "CRLF in exec comment",
        &my,
        "SELECT /*!1\r\n*/ 2",
        "SELECT /*!1\n*/ 2",
        w,
    );
    probe(
        "comment moved into call gap",
        &my,
        "SELECT sum(x) /*c*/",
        "SELECT sum/*c*/(x)",
        w,
    );
    probe(
        "DELIMITER body",
        &my,
        "DELIMITER //\nSELECT 1//\nDELIMITER ;\n",
        "DELIMITER //\nSELECT 1 //\nDELIMITER ;\n",
        w,
    );
    probe("\\g glued", &my, "SELECT 1\\g\n", "SELECT 1 \\g\n", w);
    probe(
        "\\g moved to next line",
        &my,
        "SELECT 1 \\g\n",
        "SELECT 1\n\\g\n",
        w,
    );
    // MySQL keyword case
    let k = KeywordCaseOnly;
    probe(
        "rank table, version unknown",
        &my,
        "select * from rank",
        "select * from RANK",
        k,
    );
    let my57 = DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(5, 7, 0)));
    probe(
        "rank table, 5.7",
        &my57,
        "select * from rank",
        "select * from RANK",
        k,
    );
    probe(
        "label `select:`",
        &my,
        "select: loop leave select; end loop",
        "SELECT: loop leave select; end loop",
        k,
    );
    // Generic (unknown server, maybe MySQL)
    probe(
        "Generic action table",
        &gn,
        "select * from action",
        "select * from ACTION",
        k,
    );
    probe(
        "Generic key table",
        &gn,
        "select * from key",
        "select * from KEY",
        k,
    );
    probe(
        "Generic data table",
        &gn,
        "select * from data",
        "select * from DATA",
        k,
    );
    probe(
        "Generic status table",
        &gn,
        "select * from status",
        "select * from STATUS",
        k,
    );
    probe(
        "Generic user table",
        &gn,
        "select * from user",
        "select * from USER",
        k,
    );
    probe(
        "Generic count (x)",
        &gn,
        "SELECT count (x)",
        "SELECT count(x)",
        w,
    );
    // SQLite keeps the case of names (result column names, schema)
    probe(
        "SQLite alias Key",
        &lite,
        "SELECT 1 AS Key",
        "SELECT 1 AS KEY",
        k,
    );
    probe(
        "SQLite column Action",
        &lite,
        "CREATE TABLE t (Action INT)",
        "CREATE TABLE t (ACTION INT)",
        k,
    );
    probe(
        "SQLite bare alias",
        &lite,
        "SELECT a Key FROM t",
        "SELECT a KEY FROM t",
        k,
    );
    probe("SQLite [x]", &lite, "SELECT [a b]", "SELECT [a  b]", w);
    probe("SQLite 1abc", &lite, "SELECT 1 abc", "SELECT 1abc", w);
    // PostgreSQL
    probe("1. e1 -> 1.e1", &pg, "SELECT 1. e1", "SELECT 1.e1", w);
    probe("1 _000 -> 1_000", &pg, "SELECT 1 _000", "SELECT 1_000", w);
    probe("0 x1F -> 0x1F", &pg, "SELECT 0 x1F", "SELECT 0x1F", w);
    probe("1 e1 -> 1e1", &pg, "SELECT 1 e1", "SELECT 1e1", w);
    probe(
        "x || -1 -> ||-",
        &pg,
        "SELECT x || -1 FROM t",
        "SELECT x||-1 FROM t",
        w,
    );
    probe("2 @ -1 -> @-", &pg, "SELECT 2 @ -1", "SELECT 2 @-1", w);
    probe(
        "x != -1 -> !=-",
        &pg,
        "SELECT x != -1 FROM t",
        "SELECT x!=-1 FROM t",
        w,
    );
    probe("2 * -1 -> *-", &pg, "SELECT 2 * -1", "SELECT 2*-1", w);
    probe(
        "a < -1 -> <-",
        &pg,
        "SELECT a < -1 FROM t",
        "SELECT a<-1 FROM t",
        w,
    );
    probe(
        "j # - 'x' -> #-",
        &pg,
        "SELECT j # - 1 FROM t",
        "SELECT j #- 1 FROM t",
        w,
    );
    probe("$1 a -> $1a", &pg, "SELECT $1 a", "SELECT $1a", w);
    probe(
        "x $a$ -> x$a$",
        &pg,
        "SELECT 1 x $a$ b $a$",
        "SELECT 1 x$a$ b $a$",
        w,
    );
    probe("E'..' vs E '..'", &pg, "SELECT E'x'", "SELECT E 'x'", w);
    probe(
        "'a'\\r'b' continuation",
        &pg,
        "SELECT 'a'\r'b'",
        "SELECT 'a' 'b'",
        w,
    );
    probe(
        "B'01'\\n'1' -> B'01' '1'",
        &pg,
        "SELECT B'01'\n'1'",
        "SELECT B'01' '1'",
        w,
    );
    probe(
        "X'1F'\\n'2' -> same line",
        &pg,
        "SELECT X'1F'\n'2'",
        "SELECT X'1F' '2'",
        w,
    );
    probe(
        "E'a'\\n'b' -> same line",
        &pg,
        "SELECT E'a'\n'b'",
        "SELECT E'a' 'b'",
        w,
    );
    probe(
        "'a'--c\\n'b' (cont. via line comment)",
        &pg,
        "SELECT 'a' -- c\n'b'",
        "SELECT 'a' /* */ -- c\n'b'",
        w,
    );
    probe(
        "nested block comment",
        &pg,
        "SELECT /* /* */ */ 1",
        "SELECT /* /* */ 1 */",
        w,
    );
    probe(":var vs : var", &pg, "SELECT :foo", "SELECT : foo", w);
    probe("psql :'v'", &pg, "SELECT :'foo'", "SELECT : 'foo'", w);
    probe(
        "alias ignored by fingerprint",
        &pg,
        "SELECT a AS b FROM t",
        "SELECT a AS b FROM t",
        w,
    );
    // Deviation 2: libpg_query rejects both (same message); the rest must carry the proof.
    probe(
        "both rejected, op split",
        &pg,
        "SELECT x || -1 FROM t WHERE )",
        "SELECT x||-1 FROM t WHERE )",
        w,
    );
    probe(
        "both rejected, 1. e1",
        &pg,
        "SELECT 1. e1 FROM t WHERE )",
        "SELECT 1.e1 FROM t WHERE )",
        w,
    );
    probe(
        "both rejected, 1 _0",
        &pg,
        "SELECT 1 _0 FROM t WHERE )",
        "SELECT 1_0 FROM t WHERE )",
        w,
    );
    probe(
        "NUL in text, both guard-refused",
        &pg,
        "SELECT 'a\0b'",
        "SELECT  'a\0b'",
        w,
    );
    let crdb = c(DialectId::PgWire(sql_dialect::PgWireFlavor::Cockroach));
    probe(
        "CRDB UPSERT rejected by both",
        &crdb,
        "UPSERT INTO t VALUES (1 || -1)",
        "UPSERT INTO t VALUES (1||-1)",
        w,
    );
    probe(
        "CRDB t@idx",
        &crdb,
        "SELECT * FROM t@idx",
        "SELECT * FROM t @ idx",
        w,
    );
}

fn range(a: usize, b: usize) -> TextRange {
    TextRange::new(TextSize::from(a as u32), TextSize::from(b as u32))
}

fn apply(text: &str, edits: &[sql_text::TextEdit]) -> String {
    let mut t = text.to_string();
    for e in edits.iter().rev() {
        e.apply(&mut t).unwrap();
    }
    t
}

#[test]
fn hostile_normalizer() {
    let pg = c(DialectId::Postgres);
    let my = c(DialectId::MySql);
    let gn = c(DialectId::Generic);
    let up = KeywordCase::Upper;
    // A range inside a string literal.
    let text = "SELECT 'select a from b' FROM t";
    let s = text.find("select a").unwrap();
    let e = normalize_keywords(text, range(s, s + "select a from b".len()), up, &pg);
    eprintln!(
        "PG range inside a string: {:?} -> {:?}",
        text,
        apply(text, &e)
    );
    let e = normalize_keywords(text, range(s, s + "select a from b".len()), up, &my);
    eprintln!(
        "MySQL range inside a string: {:?} -> {:?}",
        text,
        apply(text, &e)
    );
    // A range inside a dollar-quoted body.
    let text = "CREATE FUNCTION f() RETURNS int AS $$ select 1 from t $$ LANGUAGE sql";
    let s = text.find("select 1").unwrap();
    let e = normalize_keywords(text, range(s, s + "select 1 from t".len()), up, &pg);
    eprintln!("PG range inside $$: -> {:?}", apply(text, &e));
    // Trailing blanks inside a multi-line string, range inside it.
    let text = "SELECT 'a   \nb'";
    let e = normalize_keywords(text, range(8, 14), up, &my);
    eprintln!(
        "MySQL trailing blanks inside string: {:?} -> {:?}",
        text,
        apply(text, &e)
    );
    // A range starting mid-token.
    let text = "SELECT xselect FROM t";
    let e = normalize_keywords(text, range(8, 14), up, &my);
    eprintln!("MySQL mid-word range: {:?} -> {:?}", text, apply(text, &e));
    // Generic recasing.
    for t in [
        "select * from action",
        "select * from key",
        "select * from user",
        "select * from status",
    ] {
        let e = normalize_keywords(t, range(0, t.len()), up, &gn);
        eprintln!("Generic: {:?} -> {:?}", t, apply(t, &e));
    }
    let t = "select * from rank";
    let e = normalize_keywords(t, range(0, t.len()), up, &my);
    eprintln!("MySQL unknown version: {:?} -> {:?}", t, apply(t, &e));
    let my57 = DialectCtx::new(DialectId::MySql, Some(ServerVersion::new(5, 7, 0)));
    let e = normalize_keywords(t, range(0, t.len()), up, &my57);
    eprintln!("MySQL 5.7: {:?} -> {:?}", t, apply(t, &e));
    // CRLF line ends: trailing blank before \r\n.
    let t = "select 1   \r\nfrom t";
    let e = normalize_keywords(t, range(0, t.len()), up, &my);
    eprintln!("CRLF trailing: {:?} -> {:?}", t, apply(t, &e));
    // Function name case before `(` in MySQL: `left(` is skipped; `left (`?
    let t = "select left (a, 1) from t";
    let e = normalize_keywords(t, range(0, t.len()), up, &my);
    eprintln!("MySQL left (: {:?} -> {:?}", t, apply(t, &e));
}

const HAZARDS: &[(DialectId, &[&str])] = &[
    (DialectId::Postgres, &["a", "b"]),
    (DialectId::Postgres, &["a", "$1"]),
    (DialectId::Postgres, &["a", "$$x$$"]),
    (DialectId::Postgres, &["1", "a"]),
    (DialectId::Postgres, &["e", "'x'"]),
    (DialectId::MySql, &["b", "'01'"]),
    (DialectId::MySql, &["'a'", "'b'"]),
    (DialectId::Postgres, &["\"a\"", "\"b\""]),
    (DialectId::MySql, &["`a`", "`b`"]),
    (DialectId::Postgres, &["1", "-", "-", "1"]),
    (DialectId::Postgres, &["a", "/", "*", "b"]),
    (DialectId::Postgres, &["a", "<", "=", "b"]),
    (DialectId::Postgres, &["a", "=", ">", "b"]),
    (DialectId::Postgres, &["a", "!", "=", "b"]),
    (DialectId::Postgres, &["a", ":", ":", "int"]),
    (DialectId::MySql, &["@", "a"]),
    (DialectId::Sqlite, &["?", "1"]),
    (DialectId::Postgres, &["a", "[", "1", ":", "b", "]"]),
    (DialectId::Postgres, &["1", ".5"]),
    (DialectId::Postgres, &["1", "."]),
    (DialectId::MySql, &["@a", ".", "b"]),
    (DialectId::Postgres, &[".", "1"]),
    (DialectId::Sqlite, &["5.", "_utf8"]),
    (DialectId::Postgres, &["5.", ".", "5"]),
    (DialectId::Sqlite, &["$a", "(", "1", ")"]),
    (DialectId::Postgres, &["u", "&", "'x'"]),
];

#[test]
fn hostile_needs_space_ablation() {
    use sql_fmt::print::NEEDS_SPACE;
    for (skip, rule) in NEEDS_SPACE.iter().enumerate() {
        let mut caught = Vec::new();
        for (d, tokens) in HAZARDS {
            let mut out = String::from("SELECT ");
            for (i, t) in tokens.iter().enumerate() {
                if i > 0 {
                    let p = tokens[i - 1];
                    let need = NEEDS_SPACE
                        .iter()
                        .enumerate()
                        .any(|(j, r)| j != skip && r.applies(p, t, *d));
                    if need {
                        out.push(' ');
                    }
                }
                out.push_str(t);
            }
            let spaced = format!("SELECT {}", tokens.join(" "));
            if check(&spaced, &out, &c(*d), WhitespaceOnly).is_err() {
                caught.push(format!("{d:?} {tokens:?}"));
            }
        }
        eprintln!(
            "rule {skip} {:?}: removal caught by {:?}",
            rule.name, caught
        );
    }
}

#[test]
fn hostile_both_rejected() {
    let pg = c(DialectId::Postgres);
    let w = WhitespaceOnly;
    // psql variables: libpg_query rejects both, the server gets the interpolated text.
    probe(
        "psql var, B'' join",
        &pg,
        "SELECT :v, B'01'\n'1'",
        "SELECT :v, B'01' '1'",
        w,
    );
    probe(
        "psql var, B'' split",
        &pg,
        "SELECT :v, B'01' '1'",
        "SELECT :v, B'01'\n'1'",
        w,
    );
    probe(
        "psql var, X'' split",
        &pg,
        "SELECT :v, X'1F' '2'",
        "SELECT :v, X'1F'\n'2'",
        w,
    );
    probe(
        "psql var, E'' split",
        &pg,
        "SELECT :v, E'a' 'b'",
        "SELECT :v, E'a'\n'b'",
        w,
    );
    probe(
        "psql var, U&'' split",
        &pg,
        "SELECT :v, U&'a' 'b'",
        "SELECT :v, U&'a'\n'b'",
        w,
    );
    probe(
        "psql var, '' split",
        &pg,
        "SELECT :v, 'a' 'b'",
        "SELECT :v, 'a'\n'b'",
        w,
    );
    probe(
        "psql :'v' then string",
        &pg,
        "SELECT :'v' 'b'",
        "SELECT :'v'\n'b'",
        w,
    );
    probe(
        "psql var, $$ split",
        &pg,
        "SELECT :v, $$a$$ 'b'",
        "SELECT :v, $$a$$\n'b'",
        w,
    );
    probe(
        "'a' 'b' -> newline (no var)",
        &pg,
        "SELECT 'a' 'b'",
        "SELECT 'a'\n'b'",
        w,
    );
    probe(
        "B'' split (no var)",
        &pg,
        "SELECT B'01' '1'",
        "SELECT B'01'\n'1'",
        w,
    );
    probe(
        "E'' split (no var)",
        &pg,
        "SELECT E'a' 'b'",
        "SELECT E'a'\n'b'",
        w,
    );
}

#[test]
fn hostile_comment_moves() {
    let my = c(DialectId::MySql);
    let pg = c(DialectId::Postgres);
    let w = WhitespaceOnly;
    probe(
        "comment becomes a hint",
        &my,
        "SELECT 1 /*+ BKA(t) */ FROM t",
        "SELECT /*+ BKA(t) */ 1 FROM t",
        w,
    );
    probe(
        "hint becomes a comment",
        &my,
        "SELECT /*+ BKA(t) */ 1 FROM t",
        "SELECT 1 /*+ BKA(t) */ FROM t",
        w,
    );
    probe(
        "block comment between strings",
        &pg,
        "SELECT 'a'\n/* c */ 'b'",
        "SELECT 'a' /* c */\n'b'",
        w,
    );
    probe(
        "comment trailing NBSP",
        &pg,
        "SELECT 1 -- c\u{a0}\n",
        "SELECT 1 -- c\n",
        w,
    );
    probe(
        "psql \\\\ separator",
        &pg,
        "\\set a 1 \\\\ SELECT 1",
        "\\set a 1\n\\\\ SELECT 1",
        w,
    );
    probe(
        "psql cmd arg trailing",
        &pg,
        "\\echo a  \nSELECT 1",
        "\\echo a\nSELECT 1",
        w,
    );
}
