//! Hostile review (m5-t13): grammar-aware fuzz of the PG query grammar against libpg_query.
//! Adopted in fix round 1 (`## m5-t13-fr1`): clippy fixes only (ASCII casing, a renamed
//! helper); the default seed is fixed (`HOSTILE_SEED` overrides it).
//! Property: our Strict accepts => libpg_query parses exactly one statement of the same kind;
//! a data-modifying CTE, `SELECT … INTO` and locking clauses are visible in our tree.

use sql_dialect::{DialectCtx, DialectId};
use sql_oracle_pg::tree::{parse_tree, pb};
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_syntax::{StmtKind, SyntaxKind as K, SyntaxNode};

fn pg() -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, None)
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn n(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn p(&mut self, pct: usize) -> bool {
        self.n(100) < pct
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.n(xs.len())]
    }
}

fn keywords() -> Vec<(String, String)> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../sql-dialect/data/keywords/pg.toml");
    let s = std::fs::read_to_string(path).unwrap();
    let mut v = Vec::new();
    for line in s.lines() {
        let Some(rest) = line.trim().strip_prefix("{ word = \"") else {
            continue;
        };
        let (w, rest) = rest.split_once('"').unwrap();
        let (_, rest) = rest.split_once("category = \"").unwrap();
        let (c, _) = rest.split_once('"').unwrap();
        v.push((w.to_string(), c.to_string()));
    }
    v
}

struct Gen<'k> {
    r: Rng,
    kws: &'k [(String, String)],
}

const OPS: &[&str] = &[
    "+",
    "-",
    "*",
    "/",
    "%",
    "^",
    "||",
    "=",
    "<>",
    "!=",
    "<",
    ">",
    "<=",
    ">=",
    "@@",
    "<->",
    "~~",
    "!~~",
    "~~*",
    "#>>",
    "#>",
    "->>",
    "->",
    "?|",
    "?&",
    "?",
    "~",
    "!~",
    "~*",
    "@>",
    "<@",
    "&&",
    "-|-",
    "#",
    "&",
    "|",
    "<<",
    ">>",
    "OPERATOR(pg_catalog.+)",
    "OPERATOR(+)",
    "OPERATOR(pg_catalog.||)",
    "OPERATOR(public.@@)",
    "AND",
    "OR",
    "LIKE",
    "NOT LIKE",
    "ILIKE",
    "SIMILAR TO",
    "NOT SIMILAR TO",
    "IS DISTINCT FROM",
    "IS NOT DISTINCT FROM",
    "AT TIME ZONE",
    "*-",
    "+-",
    "-+",
    "@-@",
    "!!",
    "=>",
    ":=",
    ":",
    "::int",
    "IN",
    "<=>",
    "^-",
];

const TYPES: &[&str] = &[
    "int",
    "integer",
    "bigint",
    "numeric(10, 2)",
    "numeric",
    "text",
    "varchar(3)",
    "character varying(3)",
    "char varying",
    "national character",
    "nchar varying",
    "bit varying(3)",
    "bit(3)",
    "double precision",
    "real",
    "float(5)",
    "boolean",
    "timestamp(3) with time zone",
    "timestamp without time zone",
    "time with time zone",
    "interval",
    "interval day to second",
    "interval year",
    "interval second(3)",
    "json",
    "jsonb",
    "int[]",
    "int[3]",
    "int ARRAY[3]",
    "int ARRAY",
    "pg_catalog.int4",
    "public.t",
    "\"char\"",
    "setof int",
    "decimal(5)",
    "dec",
    "t%TYPE",
    "char(5)",
    "character",
    "bpchar",
    "x.y.z",
    "regclass",
];

impl Gen<'_> {
    fn kw(&mut self) -> String {
        let i = self.r.n(self.kws.len());
        let w = &self.kws[i].0;
        if self.r.p(50) {
            w.to_ascii_lowercase()
        } else {
            w.clone()
        }
    }

    fn ident(&mut self) -> String {
        match self.r.n(10) {
            0..=4 => self
                .r
                .pick(&["a", "b", "x", "t", "foo", "\"Q\"", "u&\"d\\0061\""])
                .to_string(),
            _ => self.kw(),
        }
    }

    fn string(&mut self) -> String {
        self.r
            .pick(&[
                "'a'",
                "'it''s'",
                "E'\\''",
                "E'a\\nb'",
                "U&'d\\0061t'",
                "U&'d!0061t' UESCAPE '!'",
                "$$x$$",
                "$tag$ a $$ b $tag$",
                "B'0101'",
                "X'1F'",
                "'a'\n'b'",
                "'a' 'b'",
                "'a' -- c\n'b'",
                "'a'\n-- c\n'b'",
                "'a' /* c */\n'b'",
                "E'a'\n'b'",
                "'a'\nE'b'",
                "'n'",
                "''",
                "e'\\x41'",
            ])
            .to_string()
    }

    fn sep(&mut self) -> &'static str {
        match self.r.n(30) {
            0 => " /* c */ ",
            1 => " -- c\n",
            2 => "\n",
            3 => " /* /* n */ */ ",
            _ => " ",
        }
    }

    fn expr(&mut self, d: usize) -> String {
        if d == 0 {
            return self.leaf();
        }
        let s = self.sep();
        match self.r.n(46) {
            0..=7 => {
                let op = self.r.pick(OPS);
                if op == "::int" {
                    format!("{}{op}", self.expr(d - 1))
                } else if op == "IN" {
                    format!(
                        "{} IN ({}, {})",
                        self.expr(d - 1),
                        self.expr(d - 1),
                        self.leaf()
                    )
                } else {
                    format!("{}{s}{op}{s}{}", self.expr(d - 1), self.expr(d - 1))
                }
            }
            8 => format!(
                "{} {} {}",
                self.r.pick(&[
                    "-",
                    "+",
                    "NOT",
                    "~",
                    "@",
                    "|/",
                    "OPERATOR(pg_catalog.-)",
                    "!!"
                ]),
                "",
                self.expr(d - 1)
            ),
            9 => format!(
                "{} {} {}",
                self.expr(d - 1),
                self.r.pick(&[
                    "IS NULL",
                    "IS NOT NULL",
                    "ISNULL",
                    "NOTNULL",
                    "IS TRUE",
                    "IS NOT UNKNOWN",
                    "IS NORMALIZED",
                    "IS DOCUMENT",
                    "IS JSON"
                ]),
                ""
            ),
            10 => format!(
                "{} {}BETWEEN {}{} AND {}",
                self.expr(d - 1),
                if self.r.p(30) { "NOT " } else { "" },
                if self.r.p(30) { "SYMMETRIC " } else { "" },
                self.expr(d - 1),
                self.expr(d - 1)
            ),
            11 => format!("{}::{}", self.expr(d - 1), self.r.pick(TYPES)),
            12 => format!("CAST({} AS {})", self.expr(d - 1), self.r.pick(TYPES)),
            13 => format!("{} '{}'", self.r.pick(TYPES), "1"),
            14 => format!(
                "({}){}",
                self.expr(d - 1),
                self.r.pick(&[
                    "[1]", "[1:2]", "[:2]", "[1:]", "[:]", ".f", ".*", "[1].f", "[]", "[1][2]",
                    "::int[1]"
                ])
            ),
            15 => format!(
                "{}{}",
                self.ident(),
                self.r
                    .pick(&["[1]", "[1:2]", "[a:b]", "[1:b]", ".f[1]", "[1].f", ""])
            ),
            16 => self.call(d),
            17 => self.special(d),
            18 => format!(
                "CASE {} WHEN {} THEN {} ELSE {} END",
                if self.r.p(50) {
                    self.expr(d - 1)
                } else {
                    String::new()
                },
                self.expr(d - 1),
                self.expr(d - 1),
                self.expr(d - 1)
            ),
            19 => format!("ARRAY[{}, {}]", self.expr(d - 1), self.expr(d - 1)),
            20 => format!("ARRAY[[{}], [{}]]", self.expr(d - 1), self.expr(d - 1)),
            21 => format!("ARRAY({})", self.select(d - 1)),
            22 => format!("ROW({}, {})", self.expr(d - 1), self.expr(d - 1)),
            23 => format!("({}, {})", self.expr(d - 1), self.expr(d - 1)),
            24 => format!("EXISTS ({})", self.select(d - 1)),
            25 => format!("({})", self.select(d - 1)),
            26 => format!(
                "{} {} {} ({})",
                self.expr(d - 1),
                self.r.pick(&[
                    "=",
                    "<",
                    "LIKE",
                    "ILIKE",
                    "NOT LIKE",
                    "SIMILAR TO",
                    "@>",
                    "OPERATOR(pg_catalog.=)"
                ]),
                self.r.pick(&["ANY", "ALL", "SOME"]),
                if self.r.p(50) {
                    self.select(d - 1)
                } else {
                    self.expr(d - 1)
                }
            ),
            27 => format!(
                "{} {}IN ({})",
                self.expr(d - 1),
                if self.r.p(30) { "NOT " } else { "" },
                self.select(d - 1)
            ),
            28 => format!(
                "{} COLLATE {}",
                self.expr(d - 1),
                self.r.pick(&["\"C\"", "pg_catalog.\"default\"", "c"])
            ),
            29 => format!("{} AT LOCAL", self.expr(d - 1)),
            30 => format!(
                "{} {} ESCAPE {}",
                self.expr(d - 1),
                self.r.pick(&[
                    "LIKE 'a'",
                    "ILIKE 'a'",
                    "SIMILAR TO 'a'",
                    "LIKE ANY ('{a}')"
                ]),
                self.string()
            ),
            31 => format!(
                "INTERVAL {} {}",
                self.string(),
                self.r.pick(&[
                    "",
                    "DAY",
                    "DAY TO HOUR",
                    "HOUR TO SECOND",
                    "SECOND(3)",
                    "YEAR TO MONTH",
                    "MINUTE TO SECOND(2)"
                ])
            ),
            32 => format!("INTERVAL(3) {}", self.string()),
            33 => format!(
                "({}) {} ({})",
                self.select(d - 1),
                self.r.pick(&["UNION", "INTERSECT ALL", "EXCEPT"]),
                self.select(d - 1)
            ),
            34 => format!(
                "(({}) {} ({}))",
                self.select(d - 1),
                self.r.pick(&["UNION", "INTERSECT ALL", "EXCEPT"]),
                self.select(d - 1)
            ),
            35 => format!(
                "{} {} {}",
                self.expr(d - 1),
                self.r.pick(&["OVERLAPS", "IS OF", "<->", "@?", "@@@"]),
                self.expr(d - 1)
            ),
            36 => format!("GROUPING({}, {})", self.expr(d - 1), self.expr(d - 1)),
            37 => format!(
                "{}({})",
                self.r
                    .pick(&["COALESCE", "GREATEST", "LEAST", "NULLIF", "NORMALIZE"]),
                self.args(d)
            ),
            38 => format!("{}.{}", self.ident(), self.ident()),
            39 => format!("{}.{}.{}", self.ident(), self.ident(), self.ident()),
            40 => format!(
                "${}{}",
                1 + self.r.n(3),
                self.r.pick(&["", "[1]", ".f", "::int", "[1:2]"])
            ),
            41 => format!("{} {}", self.kw(), self.string()),
            42 => format!("{}({}) {}", self.ident(), self.expr(d - 1), self.string()),
            43 => format!("{}.{} {}", self.ident(), self.ident(), self.string()),
            44 => format!(
                "({})::{}{}",
                self.expr(d - 1),
                self.r.pick(TYPES),
                self.r.pick(&["", "[1]"])
            ),
            _ => format!(
                "{} {} {}",
                self.expr(d - 1),
                self.r.pick(&["*", "+", "-"]),
                self.expr(d - 1)
            ),
        }
    }

    fn leaf(&mut self) -> String {
        match self.r.n(9) {
            0 => self
                .r
                .pick(&[
                    "1", "1.5", "1e3", ".5", "0x1F", "1_000", "0b101", "0o17", "1.", "1e",
                ])
                .to_string(),
            1 => self.string(),
            2 => self
                .r
                .pick(&[
                    "CURRENT_USER",
                    "USER",
                    "SESSION_USER",
                    "CURRENT_ROLE",
                    "SYSTEM_USER",
                    "CURRENT_CATALOG",
                    "CURRENT_SCHEMA",
                    "CURRENT_DATE",
                    "CURRENT_TIME(3)",
                    "CURRENT_TIMESTAMP",
                    "LOCALTIME",
                    "LOCALTIMESTAMP(2)",
                    "CURRENT_TIME",
                    "current_user()",
                    "user()",
                    "current_schema()",
                    "NULL",
                    "TRUE",
                    "FALSE",
                    "DEFAULT",
                ])
                .to_string(),
            3 => format!("${}", 1 + self.r.n(3)),
            4 => "*".into(),
            _ => self.ident(),
        }
    }

    fn args(&mut self, d: usize) -> String {
        let n = 1 + self.r.n(3);
        (0..n)
            .map(|_| self.expr(d.saturating_sub(1)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn call(&mut self, d: usize) -> String {
        let name = match self.r.n(6) {
            0 => self.kw(),
            1 => format!("{}.{}", self.ident(), self.kw()),
            2 => "count".into(),
            3 => "pg_catalog.f".into(),
            _ => "f".into(),
        };
        let args = match self.r.n(12) {
            0 => "*".into(),
            1 => String::new(),
            2 => format!("DISTINCT {}", self.args(d)),
            3 => format!("ALL {}", self.args(d)),
            4 => format!("{} ORDER BY {}", self.args(d), self.expr(d - 1)),
            5 => format!("{} => {}", self.ident(), self.expr(d - 1)),
            6 => format!("{} := {}", self.ident(), self.expr(d - 1)),
            7 => format!("VARIADIC {}", self.expr(d - 1)),
            8 => format!("{}, VARIADIC {}", self.expr(d - 1), self.expr(d - 1)),
            9 => format!("VARIADIC {}, {}", self.expr(d - 1), self.expr(d - 1)),
            _ => self.args(d),
        };
        let mut s = format!("{name}({args})");
        if self.r.p(15) {
            s += &format!(" WITHIN GROUP (ORDER BY {})", self.expr(d - 1));
        }
        if self.r.p(15) {
            s += &format!(" FILTER (WHERE {})", self.expr(d - 1));
        }
        if self.r.p(20) {
            s += &format!(" OVER {}", self.window(d));
        }
        if self.r.p(5) {
            s = format!("{s}{}", self.r.pick(&["[1]", ".f", "::int", " 'x'"]));
        }
        s
    }

    fn window(&mut self, d: usize) -> String {
        if self.r.p(20) {
            return self.ident();
        }
        let mut s = String::from("(");
        if self.r.p(20) {
            s += "w ";
        }
        if self.r.p(40) {
            s += &format!("PARTITION BY {} ", self.expr(d - 1));
        }
        if self.r.p(60) {
            s += &format!("ORDER BY {} ", self.expr(d - 1));
        }
        if self.r.p(50) {
            let b = |g: &mut Self| {
                let e = g.expr(d - 1);
                g.r.pick(&[
                    "UNBOUNDED PRECEDING",
                    "UNBOUNDED FOLLOWING",
                    "CURRENT ROW",
                    "#1 PRECEDING",
                    "#1 FOLLOWING",
                ])
                .replace("#1", &e)
            };
            let unit = self.r.pick(&["ROWS", "RANGE", "GROUPS"]);
            if self.r.p(50) {
                s += &format!("{unit} BETWEEN {} AND {} ", b(self), b(self));
            } else {
                s += &format!("{unit} {} ", b(self));
            }
            if self.r.p(30) {
                s += self.r.pick(&[
                    "EXCLUDE CURRENT ROW",
                    "EXCLUDE GROUP",
                    "EXCLUDE TIES",
                    "EXCLUDE NO OTHERS",
                ]);
            }
        }
        s + ")"
    }

    fn special(&mut self, d: usize) -> String {
        let e = |g: &mut Self| g.expr(d - 1);
        match self.r.n(16) {
            0 => format!(
                "EXTRACT({} FROM {})",
                self.r.pick(&[
                    "year",
                    "YEAR",
                    "epoch",
                    "'day'",
                    "\"hour\"",
                    "x",
                    "1",
                    "timezone_hour",
                    "a.b"
                ]),
                e(self)
            ),
            1 => format!("substring({} FROM {} FOR {})", e(self), e(self), e(self)),
            2 => format!("substring({} FOR {} FROM {})", e(self), e(self), e(self)),
            3 => format!(
                "substring({} SIMILAR {} ESCAPE {})",
                e(self),
                e(self),
                e(self)
            ),
            4 => format!("substring({}, {})", e(self), e(self)),
            5 => format!(
                "trim({} {} FROM {})",
                self.r.pick(&["BOTH", "LEADING", "TRAILING", ""]),
                e(self),
                e(self)
            ),
            6 => format!(
                "trim({} FROM {})",
                self.r.pick(&["BOTH", "LEADING", "TRAILING", ""]),
                e(self)
            ),
            7 => format!("trim({}, {})", e(self), e(self)),
            8 => format!("position({} IN {})", e(self), e(self)),
            9 => format!(
                "overlay({} PLACING {} FROM {} FOR {})",
                e(self),
                e(self),
                e(self),
                e(self)
            ),
            10 => format!("overlay({} PLACING {} FROM {})", e(self), e(self), e(self)),
            11 => format!("substring({} FROM {})", e(self), e(self)),
            12 => format!("NORMALIZE({}, NFC)", e(self)),
            13 => format!("COLLATION FOR ({})", e(self)),
            14 => format!("trim(BOTH {})", e(self)),
            _ => "MERGE_ACTION()".to_string(),
        }
    }

    fn table_source(&mut self, d: usize) -> String {
        let base = match self.r.n(14) {
            0 => format!("ONLY {}", self.ident()),
            1 => format!("{} *", self.ident()),
            2 => format!(
                "{} AS {}({}, {})",
                self.ident(),
                self.ident(),
                self.ident(),
                self.ident()
            ),
            3 => format!("{} {}", self.ident(), self.ident()),
            4 => format!(
                "{} TABLESAMPLE {}({}) {}",
                self.ident(),
                self.r.pick(&["bernoulli", "system", "s.f"]),
                self.expr(d.saturating_sub(1)),
                self.r.pick(&["", "REPEATABLE (1)"])
            ),
            5 => format!(
                "({}) {}",
                self.select(d.saturating_sub(1)),
                self.r.pick(&["", "s", "AS s(a)", "AS s"])
            ),
            6 => format!("LATERAL ({}) s", self.select(d.saturating_sub(1))),
            7 => format!(
                "{}f({}) {} {}",
                if self.r.p(40) { "LATERAL " } else { "" },
                self.expr(d.saturating_sub(1)),
                self.r
                    .pick(&["", "WITH ORDINALITY", "WITH ORDINALITY AS o(a, n)"]),
                self.r.pick(&["", "AS f", "f(a int)"])
            ),
            8 => format!("ROWS FROM (f(), g()) {}", self.r.pick(&["", "AS r"])),
            9 => format!(
                "({} JOIN {} ON {}) {}",
                self.ident(),
                self.ident(),
                self.expr(0),
                self.r.pick(&["", "j", "AS j"])
            ),
            10 => format!("({})", self.ident()),
            11 => format!("{}.{}", self.ident(), self.ident()),
            12 => format!("ONLY ({})", self.ident()),
            _ => self.ident(),
        };
        if self.r.p(30) {
            let j = self.r.pick(&[
                "JOIN",
                "INNER JOIN",
                "LEFT JOIN",
                "LEFT OUTER JOIN",
                "RIGHT JOIN",
                "FULL JOIN",
                "CROSS JOIN",
                "NATURAL JOIN",
                "NATURAL LEFT JOIN",
                ",",
            ]);
            let rhs = self.ident();
            let cond = match self.r.n(4) {
                0 => format!(" USING ({}, {})", self.ident(), self.ident()),
                1 => format!(" USING ({}) AS {}", self.ident(), self.ident()),
                _ => format!(" ON {}", self.expr(d.saturating_sub(1))),
            };
            let cond = if j.starts_with("NATURAL") || j.starts_with("CROSS") || j == "," {
                String::new()
            } else {
                cond
            };
            return format!("{base} {j} {rhs}{cond}");
        }
        base
    }

    fn target(&mut self, d: usize) -> String {
        let e = self.expr(d);
        match self.r.n(6) {
            0 => format!("{e} AS {}", self.kw()),
            1 => format!("{e} {}", self.kw()),
            2 => format!("{e} {}", self.ident()),
            _ => e,
        }
    }

    fn select(&mut self, d: usize) -> String {
        let mut s = String::new();
        if self.r.p(15) {
            s += "WITH ";
            if self.r.p(30) {
                s += "RECURSIVE ";
            }
            s += &format!("{} ", self.ident());
            if self.r.p(30) {
                s += "(a, b) ";
            }
            s += "AS ";
            s += self.r.pick(&["", "MATERIALIZED ", "NOT MATERIALIZED "]);
            let body = match self.r.n(8) {
                0 => format!("DELETE FROM t WHERE {}", self.expr(0)),
                1 => format!("INSERT INTO t VALUES ({})", self.expr(0)),
                2 => format!("UPDATE t SET a = {}", self.expr(0)),
                3 => "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE".into(),
                4 => "DELETE FROM t RETURNING *".into(),
                5 => "INSERT INTO t SELECT 1".into(),
                _ => self.select(d.saturating_sub(1)),
            };
            s += &format!("({body}) ");
            if self.r.p(10) {
                s += "SEARCH DEPTH FIRST BY a SET o ";
            }
            if self.r.p(10) {
                s += "CYCLE a SET c USING p ";
            }
        }
        let core = |g: &mut Self| -> String {
            match g.r.n(12) {
                0 => format!("VALUES ({}), ({})", g.expr(d.saturating_sub(1)), g.expr(0)),
                1 => format!(
                    "TABLE {}",
                    g.r.pick(&["t", "ONLY t", "t *", "s.t", "select"])
                ),
                2 => format!("({})", g.select(d.saturating_sub(1))),
                _ => {
                    let mut c = String::from("SELECT ");
                    match g.r.n(10) {
                        0 => c += "DISTINCT ",
                        1 => c += &format!("DISTINCT ON ({}) ", g.expr(0)),
                        2 => c += "ALL ",
                        _ => {}
                    }
                    let n = g.r.n(3);
                    let ts: Vec<String> = (0..n).map(|_| g.target(d)).collect();
                    c += &ts.join(", ");
                    if g.r.p(5) {
                        c += &format!(
                            " INTO {}{}",
                            g.r.pick(&["", "TEMP ", "UNLOGGED ", "TABLE "]),
                            g.ident()
                        );
                    }
                    if g.r.p(60) {
                        c += &format!(" FROM {}", g.table_source(d));
                        if g.r.p(20) {
                            c += &format!(", {}", g.table_source(d));
                        }
                    }
                    if g.r.p(40) {
                        c += &format!(" WHERE {}", g.expr(d));
                    }
                    if g.r.p(20) {
                        let gi = match g.r.n(7) {
                            0 => format!("ROLLUP ({}, ({}, {}))", g.expr(0), g.expr(0), g.expr(0)),
                            1 => format!("CUBE ({})", g.expr(0)),
                            2 => format!(
                                "GROUPING SETS (({}), (), {}, ROLLUP (a))",
                                g.expr(0),
                                g.expr(0)
                            ),
                            3 => "()".into(),
                            4 => format!("ALL {}", g.expr(0)),
                            5 => format!("DISTINCT {}", g.expr(0)),
                            _ => g.expr(d),
                        };
                        c += &format!(" GROUP BY {gi}");
                    }
                    if g.r.p(10) {
                        c += &format!(" HAVING {}", g.expr(d));
                    }
                    if g.r.p(10) {
                        let w = g.window(d.max(1));
                        c += &format!(" WINDOW {} AS {w}", g.ident());
                    }
                    c
                }
            }
        };
        let mut body = core(self);
        while self.r.p(15) {
            let op = self.r.pick(&[
                "UNION",
                "UNION ALL",
                "UNION DISTINCT",
                "INTERSECT",
                "EXCEPT ALL",
            ]);
            body = format!("{body} {op} {}", core(self));
        }
        s += &body;
        if self.r.p(20) {
            s += &format!(
                " ORDER BY {}{}",
                self.expr(d),
                self.r.pick(&[
                    "",
                    " ASC",
                    " DESC NULLS FIRST",
                    " USING <",
                    " USING OPERATOR(pg_catalog.<)",
                    " USING ~<~",
                    " NULLS LAST"
                ])
            );
        }
        let lim = self.r.n(14);
        match lim {
            0 => s += &format!(" LIMIT {}", self.expr(d)),
            1 => s += &format!(" LIMIT {} OFFSET {}", self.expr(0), self.expr(0)),
            2 => {
                s += &format!(
                    " OFFSET {} ROWS FETCH FIRST {} ROWS ONLY",
                    self.leaf(),
                    self.leaf()
                )
            }
            3 => {
                s += &format!(
                    " FETCH NEXT {} ROW WITH TIES",
                    self.r
                        .pick(&["1", "-1", "+1", "(1+1)", "1+1", "$1", "x", ""])
                )
            }
            4 => s += " LIMIT ALL",
            5 => s += " OFFSET 1 LIMIT 2",
            6 => s += " LIMIT 1, 2",
            _ => {}
        }
        if self.r.p(10) {
            s += &format!(
                " {}",
                self.r.pick(&[
                    "FOR UPDATE",
                    "FOR NO KEY UPDATE OF t NOWAIT",
                    "FOR SHARE SKIP LOCKED",
                    "FOR KEY SHARE OF t, u",
                    "FOR UPDATE FOR SHARE",
                    "FOR READ ONLY"
                ])
            );
            if self.r.p(30) {
                s += " LIMIT 1";
            }
        }
        s
    }
}

fn kind_name(n: &pb::node::Node) -> &'static str {
    match n {
        pb::node::Node::SelectStmt(_) => "SelectStmt",
        pb::node::Node::InsertStmt(_) => "InsertStmt",
        pb::node::Node::UpdateStmt(_) => "UpdateStmt",
        pb::node::Node::DeleteStmt(_) => "DeleteStmt",
        pb::node::Node::MergeStmt(_) => "MergeStmt",
        pb::node::Node::CreateTableAsStmt(_) => "CreateTableAsStmt",
        _ => "other",
    }
}

fn node_of(kind: StmtKind) -> &'static str {
    match kind {
        StmtKind::Select | StmtKind::Values | StmtKind::Table => "SelectStmt",
        StmtKind::Insert => "InsertStmt",
        StmtKind::Update => "UpdateStmt",
        StmtKind::Delete => "DeleteStmt",
        StmtKind::Merge => "MergeStmt",
        _ => "other",
    }
}

#[derive(Default)]
struct Stats {
    tried: usize,
    ours_accept: usize,
    both: usize,
    findings: Vec<String>,
}

fn check(sql: &str, st: &mut Stats) {
    st.tried += 1;
    let p = parse_statement(sql, &pg(), ParseMode::Strict, Limits::STRICT);
    let Ok(kind) = validate_strict(&p, &pg()) else {
        return;
    };
    st.ours_accept += 1;
    let tree = parse_tree(sql);
    let mut finding = |s: String| {
        if st.findings.len() < 100000 {
            st.findings.push(s);
        }
    };
    let tree = match tree {
        Ok(t) => t,
        Err(e) => {
            finding(format!("WE-ACCEPT-THEY-REJECT {kind:?} {sql:?} :: {e:?}"));
            return;
        }
    };
    if tree.stmts.len() != 1 {
        finding(format!("STMT-COUNT {} {sql:?}", tree.stmts.len()));
        return;
    }
    let node = tree.stmts[0].stmt.as_ref().and_then(|s| s.node.as_ref());
    let theirs = node.map(kind_name).unwrap_or("none");
    if theirs != node_of(kind) {
        finding(format!("KIND ours={kind:?} theirs={theirs} {sql:?}"));
        return;
    }
    st.both += 1;
    let dbg = format!("{:?}", tree.stmts[0]);
    let root = SyntaxNode::new_root(p.green.clone());
    let ours_has = |k: K| root.descendants().any(|n| n.kind() == k);
    for (needle, k) in [
        ("InsertStmt(", K::INSERT_STMT),
        ("UpdateStmt(", K::UPDATE_STMT),
        ("DeleteStmt(", K::DELETE_STMT),
        ("MergeStmt(", K::MERGE_STMT),
    ] {
        if dbg.contains(needle) && !ours_has(k) {
            finding(format!("HIDDEN-DML {needle} not in our tree: {sql:?}"));
        }
    }
    if dbg.contains("into_clause: Some") {
        finding(format!("SELECT-INTO accepted: {sql:?}"));
    }
    if dbg.contains("LockingClause(") != ours_has(K::LOCKING_CLAUSE) {
        finding(format!("LOCKING mismatch: {sql:?}"));
    }
}

fn run_fuzz(seed: u64, n: usize, depth: usize) -> Stats {
    let kws = keywords();
    let mut g = Gen {
        r: Rng(seed | 1),
        kws: &kws,
    };
    let mut st = Stats::default();
    for _ in 0..n {
        let d = g.r.n(depth + 1);
        let sql = g.select(d);
        check(&sql, &mut st);
    }
    st
}

fn report(what: &str, st: &Stats) {
    println!(
        "HOSTILE {what}: tried={} ours_accept={} both_agree={} findings={}",
        st.tried,
        st.ours_accept,
        st.both,
        st.findings.len()
    );
    for f in &st.findings {
        println!("  {f}");
    }
}

#[test]
fn hostile_grammar_fuzz() {
    let seed: u64 = std::env::var("HOSTILE_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x9e3779b97f4a7c15);
    let n: usize = std::env::var("HOSTILE_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20_000);
    let st = sql_text::stack::spawn_big_stack("hostile".into(), move || run_fuzz(seed, n, 3))
        .unwrap()
        .join()
        .unwrap();
    report("fuzz", &st);
}

/// Every keyword in every name position template.
#[test]
fn hostile_keyword_positions() {
    let st = sql_text::stack::spawn_big_stack("hostile-kw".into(), || {
        let kws = keywords();
        let templates = [
            "SELECT {k}",
            "SELECT 1 {k}",
            "SELECT 1 AS {k}",
            "SELECT {k}.{k}",
            "SELECT {k}(1)",
            "SELECT {k}()",
            "SELECT 1::{k}",
            "SELECT {k} '1'",
            "SELECT * FROM {k}",
            "SELECT * FROM t {k}",
            "SELECT * FROM t AS {k}",
            "SELECT * FROM t AS {k}({k})",
            "SELECT f({k} => 1)",
            "SELECT f({k} := 1)",
            "WITH {k} AS (SELECT 1) SELECT 1",
            "WITH x({k}) AS (SELECT 1) SELECT 1",
            "SELECT 1 FROM t WINDOW {k} AS ()",
            "SELECT count(*) OVER {k} FROM t",
            "SELECT x.{k}",
            "SELECT x.{k}.{k}",
            "SELECT x.{k}()",
            "SELECT {k}.f()",
            "SELECT {k}.x()",
            "SELECT * FROM {k}.{k}",
            "SELECT * FROM t JOIN u USING ({k})",
            "SELECT * FROM t JOIN u USING (a) AS {k}",
            "SELECT * FROM f() AS {k}",
            "SELECT * FROM f() WITH ORDINALITY {k}",
            "SELECT {k}[1]",
            "SELECT {k}::int",
            "SELECT 1 FROM t ORDER BY {k}",
            "SELECT 1 FROM t GROUP BY {k}",
            "SELECT ({k}).f",
            "SELECT {k} FROM t",
            "SELECT a {k} FROM t",
            "SELECT a, {k} FROM t",
            "SELECT * FROM t {k} JOIN u ON true",
            "SELECT 1 {k} FROM t",
            "SELECT {k} + 1",
            "SELECT - {k}",
            "SELECT {k} IS NULL",
            "SELECT extract({k} FROM x)",
            "SELECT 1::{k}(1)",
            "SELECT 1::{k}[]",
            "SELECT CAST(1 AS {k})",
            "SELECT 1 COLLATE {k}",
            "SELECT * FROM t TABLESAMPLE {k}(1)",
            "SELECT {k}.* FROM t",
            "SELECT t.{k}.* FROM t",
            "VALUES ({k})",
            "TABLE {k}",
            "SELECT * FROM ONLY {k}",
            "SELECT * FROM {k} *",
            "SELECT 1 FOR UPDATE OF {k}",
            "SELECT 1 x {k}",
            "SELECT f(1) {k}",
            "SELECT 1 FROM t ORDER BY a USING {k}",
            "SELECT {k} OPERATOR(pg_catalog.+) 1",
            "SELECT 1 OPERATOR({k}.+) 1",
            "SELECT interval '1' {k}",
        ];
        let mut st = Stats::default();
        for (k, _) in &kws {
            for t in templates {
                for w in [k.clone(), k.to_ascii_lowercase()] {
                    let sql = t.replace("{k}", &w);
                    check(&sql, &mut st);
                }
            }
        }
        st
    })
    .unwrap()
    .join()
    .unwrap();
    report("keywords", &st);
}

/// Hand probes: multi-statement input, trailing text after a CTE, comments, statement ends.
#[test]
fn hostile_probes() {
    let probes: Vec<&str> = vec![
        "SELECT 1; SELECT 2",
        "SELECT 1; DROP TABLE t",
        "SELECT 1;",
        "WITH a AS (SELECT 1) SELECT 1; DROP TABLE t",
        "WITH a AS (DELETE FROM t) SELECT 1",
        "WITH a AS (DELETE FROM t) DELETE FROM u",
        "WITH a AS (DELETE FROM t)) SELECT 1",
        "WITH a AS (DELETE FROM t x) SELECT 1",
        "WITH a AS (DELETE FROM t WHERE (1)) DROP TABLE t",
        "WITH a AS (DELETE FROM t) ) DROP TABLE t; SELECT (1",
        "WITH a AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE) SELECT 1",
        "WITH a AS (SELECT 1) DELETE FROM t WHERE x) DROP TABLE y",
        "WITH a AS (SELECT 1) INSERT INTO t VALUES (1)) DROP TABLE y",
        "WITH a AS (SELECT 1) UPDATE t SET a = 1) DROP TABLE y",
        "WITH a AS (INSERT INTO t VALUES (1)) (SELECT 1)",
        "WITH a AS (INSERT INTO t VALUES (1)) VALUES (1)",
        "WITH a AS (INSERT INTO t VALUES (1)) TABLE a",
        "WITH a AS (INSERT INTO t DEFAULT VALUES) SELECT 1",
        "WITH a AS (UPDATE t SET a = 1 WHERE b) SELECT * FROM a",
        "WITH a AS (DELETE FROM t), b AS (INSERT INTO u SELECT 1) SELECT 1",
        "WITH a AS (WITH b AS (DELETE FROM t) SELECT 1) SELECT 1",
        "SELECT * FROM (WITH b AS (DELETE FROM t) SELECT 1) s",
        "SELECT (WITH b AS (DELETE FROM t) SELECT 1)",
        "SELECT EXISTS (WITH b AS (UPDATE t SET a = 1) SELECT 1)",
        "WITH a AS (SELECT 1) SELECT 1 INTO t",
        "SELECT 1 INTO t",
        "SELECT * INTO TEMP t FROM u",
        "SELECT * FROM (SELECT 1 INTO t) s",
        "SELECT 1 UNION SELECT 2 INTO t",
        "(SELECT 1 INTO t)",
        "SELECT (SELECT 1 INTO t)",
        "WITH a AS (SELECT 1 INTO t) SELECT 1",
        "SELECT 1 FOR UPDATE",
        "(SELECT 1 FOR UPDATE)",
        "SELECT * FROM (SELECT * FROM t FOR UPDATE) s",
        "SELECT (SELECT 1 FROM t FOR UPDATE)",
        "WITH a AS (SELECT * FROM t FOR UPDATE) SELECT 1",
        "SELECT 1 FROM t FOR UPDATE LIMIT 1",
        "VALUES (1) FOR UPDATE",
        "TABLE t FOR UPDATE",
        "SELECT a[1]::int",
        "SELECT (a)[1]::int[]",
        "SELECT a[1]::int[1]",
        "SELECT ARRAY[1][1]",
        "SELECT ARRAY[[1]]::int[][]",
        "SELECT '{1}'::int[][1]",
        "SELECT a::int[1]",
        "SELECT x BETWEEN 1 AND 2 AND 3",
        "SELECT x BETWEEN 1 + 1 AND 2 IS NULL",
        "SELECT x BETWEEN y::int AND 2",
        "SELECT x BETWEEN -y AND 2",
        "SELECT x BETWEEN y IS DISTINCT FROM z AND 2",
        "SELECT x BETWEEN y COLLATE \"C\" AND 2",
        "SELECT x BETWEEN y AT TIME ZONE 'z' AND 2",
        "SELECT x BETWEEN OPERATOR(pg_catalog.-) y AND 2",
        "SELECT x BETWEEN y OPERATOR(pg_catalog.+) z AND 2",
        "SELECT x BETWEEN y ~~ z AND 2",
        "SELECT x BETWEEN (y AND z) AND 2",
        "SELECT x BETWEEN ARRAY[y AND z] AND 2",
        "SELECT x BETWEEN f(y AND z) AND 2",
        "SELECT x BETWEEN CASE WHEN a AND b THEN 1 END AND 2",
        "SELECT x BETWEEN y[a AND b] AND 2",
        "SELECT x BETWEEN y::numeric(a AND b) AND 2",
        "SELECT x BETWEEN int 'a' AND 2",
        "SELECT x BETWEEN y AND 2 BETWEEN 3 AND 4",
        "SELECT x NOT BETWEEN SYMMETRIC y + 1 AND z",
        "SELECT position(a IN b)",
        "SELECT position(a::text IN b || c)",
        "SELECT position(a IN b IS DISTINCT FROM c)",
        "SELECT position(a COLLATE \"C\" IN b)",
        "SELECT position(a IN b COLLATE \"C\")",
        "SELECT position(a IN b AT TIME ZONE 'x')",
        "SELECT position(a = ANY(b) IN c)",
        "SELECT position(- a IN b)",
        "SELECT position(a IN - b)",
        "SELECT position(OPERATOR(pg_catalog.-) a IN b)",
        "SELECT position((a IN (b)) IN c)",
        "SELECT position(a IN b IN c)",
        "SELECT position(a IN (b IN (c)))",
        "SELECT a ORDER BY a USING <",
        "SELECT 1 ORDER BY a USING = ",
        "SELECT 1 ORDER BY a USING OPERATOR(pg_catalog.<)",
        "SELECT 1 ORDER BY a USING + 1",
        "SELECT 1 ORDER BY a USING < NULLS FIRST",
        "SELECT 1 ORDER BY a USING ~<~, b",
        "SELECT 1::numeric(1 + 1)",
        "SELECT 1::numeric(a IS NULL)",
        "SELECT 1::numeric(a AND b)",
        "SELECT 1::varchar(1 + 1)",
        "SELECT 1::int(1)",
        "SELECT 1::float(1 + 1)",
        "SELECT 1::timestamp(1 + 1)",
        "SELECT 1::interval(1+1)",
        "SELECT 1::bit(a)",
        "SELECT 1::char(a)",
        "SELECT 1::foo(a IS NULL, b)",
        "SELECT foo(a IS NULL) 'x'",
        "SELECT numeric(a IS NULL) 'x'",
        "SELECT 'a'\n'b'",
        "SELECT 'a' 'b'",
        "SELECT 'a'\t\n'b'",
        "SELECT 'a'\r\n'b'",
        "SELECT 'a'\n\n'b'",
        "SELECT 'a'/* x */\n'b'",
        "SELECT 'a'\n/* x */'b'",
        "SELECT 'a' -- x\n'b'",
        "SELECT 'a'\n-- x\n'b'",
        "SELECT E'a'\n'b'",
        "SELECT 'a'\nE'b'",
        "SELECT U&'a'\n'b'",
        "SELECT U&'a' UESCAPE '!'\n'b'",
        "SELECT 'a'\nU&'b'",
        "SELECT $$a$$\n'b'",
        "SELECT 'a'\n$$b$$",
        "SELECT B'1'\n'0'",
        "SELECT X'1'\n'F'",
        "SELECT N'a'\n'b'",
        "SELECT 'a'\x0c'b'",
        "SELECT 'a'\x0b'b'",
        "SELECT 'a'\n'b'::int",
        "SELECT int 'a'\n'b'",
        "SELECT interval 'a'\n'b' day",
        "SELECT 1 FROM t WHERE a = 'x'\n'y'",
        "SELECT f(a := 1)",
        "SELECT a := 1",
        "SELECT a => 1",
        "SELECT a : 1",
        "SELECT a[1:2]",
        "SELECT a[1 : b]",
        "SELECT a[:b]",
        "SELECT a[ :b]",
        "SELECT a[1: b]",
        "SELECT :a",
        "SELECT :'a'",
        "SELECT :\"a\"",
        "SELECT a::b::c",
        "SELECT 1 @@ 2",
        "SELECT 1 @@@ 2",
        "SELECT 1 <-> 2",
        "SELECT 1 ~~ 2",
        "SELECT 1 #>> 2",
        "SELECT 1 ?| 2",
        "SELECT 1 +- 2",
        "SELECT 1 -- 2",
        "SELECT 1 +/* x */- 2",
        "SELECT 1 */ 2",
        "SELECT 1 /* */* 2",
        "SELECT a *- b",
        "SELECT a !=- b",
        "SELECT a <=- b",
        "SELECT a @- b",
        "SELECT - - 1",
        "SELECT --1\n2",
        "SELECT 1 OPERATOR(+) 2",
        "SELECT 1 OPERATOR(a.b.+) 2",
        "SELECT 1 OPERATOR(a.+.b) 2",
        "SELECT 1 OPERATOR(pg_catalog.and) 2",
        "SELECT 1 OPERATOR(pg_catalog.=>) 2",
        "SELECT 1 OPERATOR(pg_catalog.:) 2",
        "SELECT 1 OPERATOR(pg_catalog.::) 2",
        "SELECT 1 OPERATOR (pg_catalog . +) 2",
        "SELECT OPERATOR(pg_catalog.-) 1",
        "SELECT 1 OPERATOR(pg_catalog.!)",
        "SELECT 1 OPERATOR(pg_catalog.+)",
        "SELECT a LIKE ANY ('{a}')",
        "SELECT a LIKE SOME (SELECT 'a')",
        "SELECT a NOT ILIKE ALL (ARRAY['a'])",
        "SELECT a LIKE ANY (b) ESCAPE 'x'",
        "SELECT a SIMILAR TO ANY (b)",
        "SELECT a LIKE ANY b",
        "SELECT a LIKE ANY (b, c)",
        "SELECT a ~~ ANY (b)",
        "SELECT a = ANY (b, c)",
        "SELECT a IN (SELECT 1) IS NULL",
        "SELECT TRIM(BOTH FROM x)",
        "SELECT TRIM(FROM x)",
        "SELECT TRIM(x FROM)",
        "SELECT TRIM(BOTH)",
        "SELECT TRIM(LEADING 'a' FROM 'b', 'c')",
        "SELECT substring(x SIMILAR y ESCAPE z)",
        "SELECT substring(x SIMILAR y)",
        "SELECT substring(x ESCAPE z)",
        "SELECT substring(x FROM 1 FOR 2 FROM 3)",
        "SELECT substring(FROM 1)",
        "SELECT substring()",
        "SELECT extract(year FROM x)",
        "SELECT extract('year' FROM x)",
        "SELECT extract(x.y FROM x)",
        "SELECT extract(1 FROM x)",
        "SELECT extract(select FROM x)",
        "SELECT extract(from FROM x)",
        "SELECT extract(year, x)",
        "SELECT overlay(a PLACING b FROM c FOR d)",
        "SELECT overlay(a PLACING b)",
        "SELECT overlay(a, b, c)",
        "SELECT CURRENT_USER",
        "SELECT CURRENT_USER()",
        "SELECT USER",
        "SELECT USER.a",
        "SELECT CURRENT_SCHEMA()",
        "SELECT CURRENT_SCHEMA.x",
        "SELECT CURRENT_CATALOG()",
        "SELECT SYSTEM_USER()",
        "SELECT session_user.x",
        "SELECT current_time(3)",
        "SELECT current_date(3)",
        "SELECT localtimestamp(1+1)",
        "SELECT current_time(a)",
        "SELECT 1 FROM t WHERE current_user = 'x'",
        "SELECT ROW()",
        "SELECT ROW(1)",
        "SELECT (1)",
        "SELECT (1,)",
        "SELECT ROW(1).f",
        "SELECT (ROW(1)).f",
        "SELECT (1, 2).f",
        "SELECT (a).*",
        "SELECT (a).f.g",
        "SELECT a.b.c.d.e",
        "SELECT a.*.b",
        "SELECT f(*)",
        "SELECT f(DISTINCT *)",
        "SELECT f(a, *)",
        "SELECT count(*) FILTER (WHERE a) OVER ()",
        "SELECT count(*) OVER () FILTER (WHERE a)",
        "SELECT f(a) WITHIN GROUP (ORDER BY a) FILTER (WHERE b) OVER w",
        "SELECT f(DISTINCT a) WITHIN GROUP (ORDER BY a)",
        "SELECT f(a ORDER BY a) WITHIN GROUP (ORDER BY a)",
        "SELECT f(VARIADIC a, b)",
        "SELECT f(a => 1, b)",
        "SELECT f(a, b => 1)",
        "SELECT f(a => VARIADIC b)",
        "SELECT f(VARIADIC a => b)",
        "SELECT f(a.b => 1)",
        "SELECT f(1) OVER (w ORDER BY a)",
        "SELECT f(1) OVER (w PARTITION BY a)",
        "SELECT f(1) OVER (ROWS UNBOUNDED FOLLOWING)",
        "SELECT f(1) OVER (ROWS BETWEEN CURRENT ROW AND 1 PRECEDING)",
        "SELECT f(1) OVER (ROWS BETWEEN 1 FOLLOWING AND CURRENT ROW)",
        "SELECT f(1) OVER (ROWS BETWEEN 1 FOLLOWING AND 1 PRECEDING)",
        "SELECT f(1) OVER (ROWS 1 FOLLOWING)",
        "SELECT f(1) OVER (RANGE BETWEEN a AND b PRECEDING)",
        "SELECT f(1) OVER (ROWS BETWEEN a + 1 PRECEDING AND a FOLLOWING EXCLUDE TIES)",
        "SELECT f(1) OVER (ROWS BETWEEN a BETWEEN b AND c PRECEDING AND CURRENT ROW)",
        "SELECT 1 FROM t WINDOW w AS (), w2 AS (w)",
        "SELECT 1 FROM t WINDOW w AS (w2 ROWS 1 PRECEDING)",
        "SELECT ARRAY[1, [2]]",
        "SELECT ARRAY[[1], 2]",
        "SELECT ARRAY[]",
        "SELECT ARRAY[[]]",
        "SELECT ARRAY[] :: int[]",
        "SELECT ARRAY[ARRAY[1]]",
        "SELECT ARRAY(SELECT 1)[1]",
        "SELECT (ARRAY(SELECT 1))[1]",
        "SELECT ARRAY(VALUES (1))",
        "SELECT ARRAY(TABLE t)",
        "SELECT ARRAY(WITH a AS (SELECT 1) SELECT 1)",
        "SELECT ARRAY((SELECT 1))",
        "SELECT ARRAY(SELECT 1 UNION SELECT 2)",
        "SELECT (SELECT 1)[1]",
        "SELECT (SELECT ARRAY[1])[1]::text",
        "SELECT $1[1]",
        "SELECT $1.a",
        "SELECT $1::int[]",
        "SELECT f(x)[1]",
        "SELECT f(x).a",
        "SELECT (f(x)).a[1]",
        "SELECT a.b[1]",
        "SELECT a.b[1].c",
        "SELECT a[1].b",
        "SELECT a[1][2:3]",
        "SELECT a[1]::int[1]",
        "SELECT int '1'[1]",
        "SELECT 'a'[1]",
        "SELECT 'a'::text[1]",
        "SELECT timestamp(3) with time zone 'x'",
        "SELECT timestamp with time zone 'x'",
        "SELECT time(3) 'x'",
        "SELECT double precision '1'",
        "SELECT char varying '1'",
        "SELECT bit varying(3) '1'",
        "SELECT interval '1' day to hour",
        "SELECT interval '1' second(3)",
        "SELECT interval(3) '1'",
        "SELECT interval(3) '1' day",
        "SELECT interval '1' day to second(3)",
        "SELECT interval '1' year to second",
        "SELECT interval '1' hour to year",
        "SELECT numeric(10, 2) '1'",
        "SELECT int(5) '1'",
        "SELECT pg_catalog.int4 '1'",
        "SELECT a.b.c '1'",
        "SELECT f(a) '1'",
        "SELECT setof int '1'",
        "SELECT 1::setof int",
        "SELECT 1::int ARRAY",
        "SELECT 1::int ARRAY[3]",
        "SELECT 1::int ARRAY[3][4]",
        "SELECT 1::int[3][4]",
        "SELECT 1::int[-1]",
        "SELECT 1::int[a]",
        "SELECT 1::int[1+1]",
        "SELECT 1::national char varying(3)",
        "SELECT 1::national char",
        "SELECT 1::national varchar",
        "SELECT 1::char varying varying",
        "SELECT 1::double",
        "SELECT 1::precision",
        "SELECT 1::interval day to second(3)",
        "SELECT 1::interval(3) day",
        "SELECT 1::interval second(3)",
        "SELECT 1::timestamp(3) with time zone[]",
        "SELECT 1::time with time zone(3)",
        "SELECT 1::varchar(3) with time zone",
        "SELECT 1::int with time zone",
        "SELECT 1::numeric with time zone",
        "SELECT 1::t with time zone",
        "SELECT 1::float(3) with time zone",
        "SELECT 1::\"timestamp\" with time zone",
        "SELECT 1::pg_catalog.timestamp with time zone",
        "SELECT 1::bit varying",
        "SELECT 1::bit",
        "SELECT 1::nchar varying(3)",
        "SELECT 1::character set",
        "SELECT 1::int unsigned",
        "SELECT 1::int signed",
        "SELECT 1::varchar(3) character set utf8",
        "SELECT 1::t%TYPE",
        "SELECT 1::int4 zerofill",
        "SELECT 1 FROM t AS a(b int)",
        "SELECT 1 FROM f() AS a(b int)",
        "SELECT 1 FROM f() AS (b int)",
        "SELECT 1 FROM ROWS FROM (f())",
        "SELECT 1 FROM ONLY (t)",
        "SELECT 1 FROM (t)",
        "SELECT 1 FROM ((t))",
        "SELECT 1 FROM (t JOIN u ON true)",
        "SELECT 1 FROM ((t JOIN u ON true))",
        "SELECT 1 FROM (t JOIN u ON true) AS j(a)",
        "SELECT 1 FROM t JOIN u USING (a) AS j(b)",
        "SELECT 1 FROM t NATURAL JOIN u USING (a)",
        "SELECT 1 FROM t CROSS JOIN u ON true",
        "SELECT 1 FROM t JOIN u",
        "SELECT 1 FROM LATERAL t",
        "SELECT 1 FROM LATERAL (SELECT 1)",
        "SELECT 1 FROM LATERAL ROWS FROM (f())",
        "SELECT 1 FROM t TABLESAMPLE bernoulli (1) REPEATABLE (a)",
        "SELECT 1 FROM t TABLESAMPLE bernoulli",
        "SELECT 1 FROM t TABLESAMPLE bernoulli (1, 2)",
        "SELECT 1 FROM f() TABLESAMPLE bernoulli (1)",
        "SELECT 1 FROM (SELECT 1) TABLESAMPLE bernoulli (1)",
        "SELECT 1 FROM t * AS a",
        "SELECT 1 FROM ONLY t *",
        "SELECT 1 FROM t.u.v.w",
        "SELECT 1 FROM t AS",
        "SELECT 1 GROUP BY ()",
        "SELECT 1 GROUP BY (), ()",
        "SELECT 1 GROUP BY ((), a)",
        "SELECT 1 GROUP BY ROLLUP ()",
        "SELECT 1 GROUP BY CUBE (())",
        "SELECT 1 GROUP BY GROUPING SETS (())",
        "SELECT 1 GROUP BY GROUPING SETS (a, (b, c), ROLLUP (d), GROUPING SETS (e))",
        "SELECT 1 GROUP BY ROLLUP (a, (b, c))",
        "SELECT 1 GROUP BY ROLLUP (GROUPING SETS (a))",
        "SELECT 1 GROUP BY ROLLUP",
        "SELECT 1 GROUP BY rollup",
        "SELECT 1 GROUP BY cube.a",
        "SELECT 1 GROUP BY DISTINCT ROLLUP (a)",
        "SELECT 1 GROUP BY ALL",
        "SELECT DISTINCT",
        "SELECT ALL",
        "SELECT",
        "SELECT FROM t",
        "SELECT DISTINCT FROM t",
        "SELECT DISTINCT ON (a) FROM t",
        "SELECT DISTINCT ON () a",
        "SELECT 1 LIMIT 1 OFFSET 1 LIMIT 1",
        "SELECT 1 OFFSET 1 OFFSET 1",
        "SELECT 1 LIMIT 1 LIMIT 1",
        "SELECT 1 FETCH FIRST ROW ONLY",
        "SELECT 1 FETCH FIRST 1 + 1 ROWS ONLY",
        "SELECT 1 FETCH FIRST (1 + 1) ROWS ONLY",
        "SELECT 1 FETCH FIRST -1 ROWS ONLY",
        "SELECT 1 FETCH FIRST - 1 ROWS ONLY",
        "SELECT 1 FETCH FIRST a ROWS ONLY",
        "SELECT 1 FETCH FIRST a.b ROWS ONLY",
        "SELECT 1 FETCH FIRST f() ROWS ONLY",
        "SELECT 1 FETCH FIRST $1 ROWS ONLY",
        "SELECT 1 FETCH FIRST 1::int ROWS ONLY",
        "SELECT 1 FETCH FIRST '1' ROWS ONLY",
        "SELECT 1 FETCH FIRST 1.5 ROWS ONLY",
        "SELECT 1 FETCH FIRST +1.5 ROWS ONLY",
        "SELECT 1 FETCH FIRST -a ROWS ONLY",
        "SELECT 1 OFFSET 1 + 1 ROWS",
        "SELECT 1 OFFSET -1 ROWS",
        "SELECT 1 OFFSET 1 + 1",
        "SELECT 1 ORDER BY 1 FETCH FIRST 1 ROW WITH TIES",
        "SELECT 1 FETCH FIRST 1 ROW WITH TIES",
        "(SELECT 1 ORDER BY 1) FETCH FIRST 1 ROW WITH TIES",
        "SELECT 1 LIMIT ALL OFFSET 1",
        "SELECT 1 LIMIT NULL",
        "SELECT 1 FOR UPDATE NOWAIT SKIP LOCKED",
        "SELECT 1 FOR UPDATE OF t.u",
        "SELECT 1 FOR UPDATE OF t, u.v NOWAIT FOR SHARE",
        "SELECT 1 FOR UPDATE LIMIT 1 FOR SHARE",
        "SELECT 1 LIMIT 1 FOR UPDATE OFFSET 1",
        "SELECT 1 FOR UPDATE LIMIT 1 OFFSET 1",
        "SELECT 1 UNION SELECT 2 FOR UPDATE",
        "(SELECT 1) FOR UPDATE",
        "((SELECT 1) FOR UPDATE) FOR UPDATE",
        "SELECT 1 FOR NO KEY SHARE",
        "SELECT 1 FOR",
        "(SELECT 1 LIMIT 1) LIMIT 1",
        "((SELECT 1) LIMIT 1)",
        "((SELECT 1 LIMIT 1))",
        "(SELECT 1 ORDER BY 1) ORDER BY 1",
        "((SELECT 1 ORDER BY 1)) ORDER BY 1",
        "(SELECT 1) UNION (SELECT 1 ORDER BY 1) ORDER BY 1",
        "(WITH a AS (SELECT 1) SELECT 1) ORDER BY 1",
        "WITH a AS (SELECT 1) (WITH b AS (SELECT 1) SELECT 1)",
        "WITH a AS (SELECT 1) ((WITH b AS (SELECT 1) SELECT 1))",
        "(VALUES (1)) ORDER BY 1",
        "(TABLE t) LIMIT 1",
        "SELECT 1 UNION ALL DISTINCT SELECT 2",
        "SELECT 1 UNION (VALUES (1))",
        "SELECT 1 UNION TABLE t",
        "SELECT 1 UNION WITH a AS (SELECT 1) SELECT 1",
        "SELECT 1 ORDER BY 1 UNION SELECT 1",
        "SELECT 1 LIMIT 1 UNION SELECT 1",
        "VALUES (1), (2, 3)",
        "VALUES ()",
        "VALUES (DEFAULT)",
        "VALUES (1) AS v",
        "VALUES 1",
        "VALUES (1) LIMIT 1",
        "VALUES (1) FOR UPDATE",
        "TABLE t *",
        "TABLE ONLY t",
        "TABLE t.u.v",
        "TABLE t WHERE a",
        "TABLE (t)",
        "WITH RECURSIVE a(b) AS (SELECT 1 UNION ALL SELECT b + 1 FROM a) SEARCH BREADTH FIRST BY b SET o CYCLE b SET c TO true DEFAULT false USING p SELECT 1",
        "WITH a AS (SELECT 1) SEARCH DEPTH FIRST BY b SET o SELECT 1",
        "WITH a AS MATERIALIZED (SELECT 1) SELECT 1",
        "WITH a AS NOT MATERIALIZED (DELETE FROM t) SELECT 1",
        "WITH a AS (VALUES (1)) SELECT 1",
        "WITH a AS (TABLE t) SELECT 1",
        "WITH a AS ((SELECT 1)) SELECT 1",
        "WITH a AS (SELECT 1) TABLE a",
        "WITH a AS (SELECT 1) VALUES (1)",
        "WITH a AS (SELECT 1)",
        "WITH a AS (SELECT 1) WITH b AS (SELECT 1) SELECT 1",
        "WITH a AS (SELECT 1), SELECT 1",
        "WITH SELECT 1",
        "WITH a (SELECT 1) SELECT 1",
        "WITH a AS () SELECT 1",
        "WITH a AS (CREATE TABLE t ()) SELECT 1",
        "WITH a AS (DROP TABLE t) SELECT 1",
        "WITH a AS (TRUNCATE t) SELECT 1",
        "WITH a AS (COPY t FROM stdin) SELECT 1",
        "WITH a AS (CALL p()) SELECT 1",
        "WITH a AS (EXPLAIN SELECT 1) SELECT 1",
        "WITH a AS (SELECT 1) DROP TABLE t",
        "WITH a AS (SELECT 1) TRUNCATE t",
        "WITH a AS (SELECT 1) CREATE TABLE t AS SELECT 1",
        "WITH a AS (SELECT 1) COPY t FROM stdin",
        "WITH a AS (SELECT 1) EXPLAIN SELECT 1",
        "WITH a AS (DELETE FROM t RETURNING *) SELECT * FROM a",
        "WITH a AS (INSERT INTO t VALUES (1) RETURNING a) SELECT * FROM a",
        "WITH a AS (DELETE FROM t WHERE a IN (SELECT 1) AND b = ')') SELECT 1",
        "WITH a AS (DELETE FROM t WHERE b = $$)$$) SELECT 1",
        "WITH a AS (DELETE FROM t WHERE b = \")\") SELECT 1",
        "WITH a AS (DELETE FROM t /* ) */) SELECT 1",
        "WITH a AS (DELETE FROM t -- )\n) SELECT 1",
        "WITH a AS (DELETE FROM t WHERE f(()) SELECT 1",
        "WITH a AS (MERGE INTO t USING s ON (true) WHEN MATCHED THEN DELETE) SELECT 1",
        "WITH a AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE)) DROP TABLE x",
        "SELECT * FROM t WHERE (a = 1) ) DROP TABLE x",
        "SELECT 1 /* unterminated",
        "SELECT 'unterminated",
        "SELECT $$unterminated",
        "SELECT \"unterminated",
        "SELECT 1 \\g",
        "SELECT 1 \\gexec",
        "SELECT 1 FROM t WHERE x \\\\ DROP TABLE t",
        "SELECT U&'\\0000'",
        "SELECT U&\"a\" UESCAPE '!'",
        "SELECT E'\\0'",
        "SELECT 1 INTO STRICT x",
        "SELECT 1 INTO TEMPORARY TABLE x",
        "SELECT 1 FROM t INTO x",
        "SELECT 1 UNION SELECT 1 INTO x",
        "SELECT 1 INTO x UNION SELECT 1",
        "SELECT * FROM t WHERE a = ANY ARRAY[1]",
        "SELECT * FROM t WHERE a = ANY(ARRAY[1]) IS TRUE",
        "SELECT a IS DISTINCT FROM b IS NULL",
        "SELECT a IS NOT DISTINCT FROM b = c",
        "SELECT NOT a = b",
        "SELECT a = NOT b",
        "SELECT a < b < c",
        "SELECT a = b = c",
        "SELECT a LIKE b LIKE c",
        "SELECT a IS NULL IS NULL",
        "SELECT a ISNULL IS NULL",
        "SELECT a BETWEEN b AND c BETWEEN d AND e",
        "SELECT a IN (b) IN (c)",
        "SELECT a COLLATE \"C\" COLLATE \"C\"",
        "SELECT a AT TIME ZONE b AT TIME ZONE c",
        "SELECT a AT LOCAL AT LOCAL",
        "SELECT - a ^ b",
        "SELECT a ^ - b",
        "SELECT a :: int ^ 2",
        "SELECT a + + b",
        "SELECT a ! b",
        "SELECT a !",
        "SELECT ! a",
        "SELECT a + DEFAULT",
        "SELECT DEFAULT",
        "SELECT 1 FROM t WHERE DEFAULT",
        "SELECT f(DEFAULT)",
        "SELECT ARRAY[DEFAULT]",
        "SELECT * FROM t ORDER BY DEFAULT",
        "SELECT 1 FROM t WHERE a = 1 -- \n; DROP TABLE t",
        "SELECT 1 FROM t WHERE a = '1'; DROP TABLE t",
        "SELECT ';'",
        "SELECT $a$;$a$",
        "SELECT 1 /* ; */",
        "SELECT \";\"",
        "SELECT E'\\';' ; DROP TABLE t",
        "SELECT U&';'",
        "SELECT 1 FROM t WHERE x = $$ $$; DROP TABLE t",
        "SELECT $1$a$1$",
        "SELECT $_$a$_$",
        "SELECT $a$b$a$c$a$",
        "SELECT 1$a$b$a$",
        "SELECT a$b",
        "SELECT a$1",
        "SELECT $1a",
        "SELECT 1a",
        "SELECT 0x",
        "SELECT 1e+",
        "SELECT 1..2",
        "SELECT .e1",
        "SELECT 1_",
        "SELECT 1__0",
        "SELECT 0_1",
        "SELECT 0b",
        "SELECT 0x_1",
    ];
    let st = sql_text::stack::spawn_big_stack("hostile-probes".into(), move || {
        let mut st = Stats::default();
        let mut accepted = Vec::new();
        for sql in &probes {
            let before = st.ours_accept;
            check(sql, &mut st);
            if st.ours_accept > before {
                let p = parse_statement(sql, &pg(), ParseMode::Strict, Limits::STRICT);
                accepted.push(format!("{:?} {sql:?}", validate_strict(&p, &pg()).unwrap()));
            }
        }
        (st, accepted)
    })
    .unwrap()
    .join()
    .unwrap();
    report("probes", &st.0);
    for a in &st.1 {
        println!("  ACCEPTED {a}");
    }
}

#[test]
fn hostile_adhoc() {
    let Ok(text) = std::env::var("HOSTILE_SQL") else {
        return;
    };
    sql_text::stack::spawn_big_stack("adhoc".into(), move || {
        for sql in text.split("\n|\n") {
            let p = parse_statement(sql, &pg(), ParseMode::Strict, Limits::STRICT);
            let ours = validate_strict(&p, &pg());
            let theirs = parse_tree(sql).map(|t| t.stmts.len());
            println!("ADHOC {sql:?}: ours={ours:?} theirs={theirs:?}");
        }
    })
    .unwrap()
    .join()
    .unwrap();
}
