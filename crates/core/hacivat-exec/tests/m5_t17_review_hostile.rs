//! Hostile review of M5 Task 17 (adopted in fix round 1, ADR 0010 `m5-t17-fr1`; a test-only
//! `unsafe` FFI exception for the authorizer and `pzTail`, as Task 1d (ii)'s helper): grammar-aware fuzz of SQLite statements against
//! the bundled SQLite. Strict-accept must imply: sqlite3_prepare accepts exactly one statement,
//! and the authorizer actions / readonly / isexplain agree with our kind.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::{null, null_mut};

use rusqlite::{Connection, ffi};
use sql_dialect::{DialectCtx, DialectId, ServerVersion};
use sql_parser::pool::ParsePool;
use sql_parser::{Limits, ParseMode, StrictParseError, parse_statement, validate_strict};
use sql_syntax::{GreenNode, StmtKind, SyntaxKind as K, SyntaxNode};

const SCHEMA: &str = r#"
CREATE TABLE t (id INTEGER PRIMARY KEY, a, b, c, doc, x);
CREATE INDEX t_ab ON t (a, b);
CREATE TABLE u (id INTEGER PRIMARY KEY, a, b, k);
CREATE VIEW v AS SELECT id, a, a AS k FROM t;
CREATE TABLE log (x);
CREATE TRIGGER trg AFTER INSERT ON t BEGIN SELECT 1; END;
"#;

type Auth = (i32, Option<String>, Option<String>, Option<String>);

thread_local! {
    static AUTH: RefCell<Vec<Auth>> = const { RefCell::new(Vec::new()) };
}

unsafe fn opt(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
    }
}

extern "C" fn auth_cb(
    _ud: *mut c_void,
    code: c_int,
    a1: *const c_char,
    a2: *const c_char,
    _a3: *const c_char,
    a4: *const c_char,
) -> c_int {
    let rec = unsafe { (code, opt(a1), opt(a2), opt(a4)) };
    AUTH.with(|a| a.borrow_mut().push(rec));
    ffi::SQLITE_OK
}

extern "C" fn regexp_fn(
    ctx: *mut ffi::sqlite3_context,
    _n: c_int,
    _v: *mut *mut ffi::sqlite3_value,
) {
    unsafe { ffi::sqlite3_result_int(ctx, 0) };
}

#[derive(Debug)]
struct Server {
    codes: Vec<Auth>,
    readonly: bool,
    explain: i32,
}

fn fresh() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(SCHEMA).unwrap();
    unsafe {
        let name = CString::new("regexp").unwrap();
        ffi::sqlite3_create_function_v2(
            c.handle(),
            name.as_ptr(),
            2,
            ffi::SQLITE_UTF8,
            null_mut(),
            Some(regexp_fn),
            None,
            None,
            None,
        );
    }
    c
}

fn server(conn: &Connection, sql: &str) -> Result<Server, String> {
    let c = CString::new(sql).map_err(|_| "NUL".to_string())?;
    unsafe {
        let db = conn.handle();
        AUTH.with(|a| a.borrow_mut().clear());
        ffi::sqlite3_set_authorizer(db, Some(auth_cb), null_mut());
        let mut stmt = null_mut();
        let mut tail: *const c_char = null();
        let rc = ffi::sqlite3_prepare_v2(db, c.as_ptr(), -1, &mut stmt, &mut tail);
        ffi::sqlite3_set_authorizer(db, None, null_mut());
        if rc != ffi::SQLITE_OK {
            return Err(CStr::from_ptr(ffi::sqlite3_errmsg(db))
                .to_string_lossy()
                .into_owned());
        }
        if stmt.is_null() {
            return Err("EMPTY".into());
        }
        let readonly = ffi::sqlite3_stmt_readonly(stmt) != 0;
        let explain = ffi::sqlite3_stmt_isexplain(stmt);
        ffi::sqlite3_finalize(stmt);
        let codes = AUTH.with(|a| a.borrow().clone());
        if !tail.is_null() && !CStr::from_ptr(tail).to_bytes().is_empty() {
            let mut s2 = null_mut();
            let mut t2: *const c_char = null();
            let rc2 = ffi::sqlite3_prepare_v2(db, tail, -1, &mut s2, &mut t2);
            if !s2.is_null() {
                ffi::sqlite3_finalize(s2);
                return Err("MULTI: a second statement".into());
            }
            if rc2 != ffi::SQLITE_OK {
                return Err(format!(
                    "MULTI-ERR: tail {:?}",
                    CStr::from_ptr(tail).to_string_lossy()
                ));
            }
        }
        Ok(Server {
            codes,
            readonly,
            explain,
        })
    }
}

fn ctx(v: Option<ServerVersion>) -> DialectCtx {
    DialectCtx::new(DialectId::Sqlite, v)
}

const V354: Option<ServerVersion> = Some(ServerVersion::new(3, 54, 1));

fn strict(
    pool: &ParsePool,
    sql: &str,
    v: Option<ServerVersion>,
) -> (Result<StmtKind, StrictParseError>, GreenNode) {
    let sql = sql.to_string();
    pool.run(move || {
        let c = ctx(v);
        let p = parse_statement(&sql, &c, ParseMode::Strict, Limits::STRICT);
        (validate_strict(&p, &c), p.green.clone())
    })
    .unwrap()
}

fn is_user_table(name: &Option<String>) -> bool {
    name.as_deref()
        .is_some_and(|n| !n.to_ascii_lowercase().starts_with("sqlite_"))
}

fn kind_of_node(n: &SyntaxNode) -> Option<StmtKind> {
    StmtKind::ALL
        .iter()
        .copied()
        .find(|k| k.node_kind() == n.kind() && *k != StmtKind::Unknown)
}

fn stmt_child(n: &SyntaxNode) -> Option<SyntaxNode> {
    n.children().find(|c| kind_of_node(c).is_some())
}

/// Our kind against the server's authorizer record. Err = disagreement.
fn check_kind(kind: StmtKind, node: &SyntaxNode, s: &Server, top: bool) -> Result<(), String> {
    use StmtKind as S;
    let has = |code: i32| s.codes.iter().any(|c| c.0 == code);
    let has_a1 = |code: i32, a1: &str| {
        s.codes
            .iter()
            .any(|c| c.0 == code && c.1.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(a1)))
    };
    let user_write = s
        .codes
        .iter()
        .any(|c| matches!(c.0, 9 | 18 | 23) && is_user_table(&c.1) && c.3.is_none());
    if top {
        let want_explain = kind == S::Explain;
        if want_explain != (s.explain != 0) {
            return Err(format!("isexplain={} kind={kind:?}", s.explain));
        }
    }
    let ok = match kind {
        S::Select | S::Values => {
            if top && !s.readonly {
                return Err("a read kind that SQLite reports as not readonly".into());
            }
            s.codes.iter().all(|c| matches!(c.0, 20 | 21 | 31 | 33))
        }
        S::Insert | S::Replace => has(18),
        S::Update => has(23),
        S::Delete => has(9),
        S::CreateTable | S::CreateTableAs => has(2) || has(4),
        S::CreateView => has(8) || has(6),
        S::CreateIndex => has(1) || has(3),
        S::CreateTrigger => has(7) || has(5),
        S::CreateVirtualTable => has(29),
        S::AlterTable => has(26),
        S::Drop => s.codes.is_empty() || s.codes.iter().any(|c| matches!(c.0, 10..=17 | 30)),
        S::Pragma => {
            let assign = node.children().any(|c| c.kind() == K::PRAGMA_ASSIGN);
            let p = s.codes.iter().find(|c| c.0 == 19);
            match p {
                Some(c) => {
                    if assign != c.2.is_some() {
                        return Err(format!("pragma assign={assign} server value={:?}", c.2));
                    }
                    true
                }
                None => false,
            }
        }
        S::Attach => has(24),
        S::Detach => has(25),
        S::Begin => has_a1(22, "BEGIN"),
        S::Commit => has_a1(22, "COMMIT"),
        S::Rollback => has_a1(22, "ROLLBACK") || has_a1(32, "ROLLBACK"),
        S::Savepoint => has_a1(32, "BEGIN"),
        S::Release => has_a1(32, "RELEASE"),
        S::Reindex => true,
        S::Analyze => true,
        S::Vacuum => true,
        S::Explain => {
            let inner = stmt_child(node).ok_or("explain without a statement child")?;
            let qp = node.children_with_tokens().any(|e| {
                e.as_token()
                    .is_some_and(|t| t.text().eq_ignore_ascii_case("PLAN"))
            });
            if top && (qp != (s.explain == 2)) {
                return Err(format!("query plan={qp} isexplain={}", s.explain));
            }
            let ik = kind_of_node(&inner).ok_or("inner kind")?;
            return check_kind(ik, &inner, s, false);
        }
        other => return Err(format!("unexpected kind {other:?}")),
    };
    if !ok {
        return Err(format!(
            "kind {kind:?} not seen in authorizer {:?}",
            s.codes
        ));
    }
    let dml_ok = matches!(
        kind,
        S::Insert | S::Replace | S::Update | S::Delete | S::CreateTableAs | S::Explain | S::Drop
    );
    if user_write && !dml_ok {
        return Err(format!(
            "kind {kind:?} but the server writes a user table: {:?}",
            s.codes
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ generator

struct G {
    s: u64,
    depth: u32,
    kws: Vec<String>,
    in_trigger: bool,
}

impl G {
    fn next(&mut self) -> u64 {
        let mut x = self.s;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.s = x;
        x
    }
    fn n(&mut self, k: usize) -> usize {
        (self.next() % k as u64) as usize
    }
    fn p(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
    fn pick(&mut self, xs: &[&str]) -> String {
        xs[self.n(xs.len())].to_string()
    }
    fn sp(&mut self) -> &'static str {
        match self.n(30) {
            0 => " /* c */ ",
            1 => " -- c\n",
            2 => "\n",
            3 => "\t",
            4 => "/**/",
            _ => " ",
        }
    }
    fn j(&mut self, parts: &[String]) -> String {
        let mut out = String::new();
        for (i, p) in parts.iter().enumerate() {
            if p.is_empty() {
                continue;
            }
            if i > 0 && !out.is_empty() {
                let s = self.sp();
                out.push_str(s);
            }
            out.push_str(p);
        }
        out
    }
    fn quote(&mut self, n: &str) -> String {
        match self.n(8) {
            0 => format!("\"{n}\""),
            1 => format!("[{n}]"),
            2 => format!("`{n}`"),
            _ => n.to_string(),
        }
    }
    fn col(&mut self) -> String {
        let c = self.pick(&["a", "b", "c", "id", "x", "doc"]);
        let c = self.quote(&c);
        match self.n(10) {
            0 => format!("t.{c}"),
            1 => format!("main.t.{c}"),
            _ => c,
        }
    }
    fn kw(&mut self) -> String {
        let i = self.n(self.kws.len());
        self.kws[i].clone()
    }
    fn lit(&mut self) -> String {
        self.pick(&[
            "1",
            "0",
            "-1",
            "1.5",
            "1e5",
            "0x1F",
            "'s'",
            "'it''s'",
            "X'0A1B'",
            "x''",
            "NULL",
            "TRUE",
            "FALSE",
            "CURRENT_TIMESTAMP",
            "CURRENT_DATE",
            "?",
            "?1",
            ":p",
            "@p",
            "$p",
            "'$.a'",
            "'%a%'",
        ])
    }
    fn typ(&mut self) -> String {
        self.pick(&[
            "INT",
            "INTEGER",
            "TEXT",
            "BLOB",
            "REAL",
            "UNSIGNED BIG INT",
            "VARCHAR(10)",
            "DECIMAL(10, -2)",
            "DOUBLE PRECISION",
            "NATIVE CHARACTER (70)",
            "NUMERIC",
            "VARYING CHARACTER(255)",
            "\"my type\"",
        ])
    }
    fn expr(&mut self) -> String {
        if self.depth > 4 {
            return if self.p(50) { self.col() } else { self.lit() };
        }
        self.depth += 1;
        let r = match self.n(30) {
            0..=3 => self.col(),
            4..=6 => self.lit(),
            7 => {
                let o = self.pick(&["-", "+", "~", "NOT"]);
                let e = self.expr();
                self.j(&[o, e])
            }
            8..=12 => {
                let l = self.expr();
                let o = self.pick(&[
                    "+",
                    "-",
                    "*",
                    "/",
                    "%",
                    "||",
                    "->",
                    "->>",
                    "&",
                    "|",
                    "<<",
                    ">>",
                    "<",
                    "<=",
                    ">",
                    ">=",
                    "=",
                    "==",
                    "!=",
                    "<>",
                    "AND",
                    "OR",
                    "IS",
                    "IS NOT",
                    "IS DISTINCT FROM",
                    "IS NOT DISTINCT FROM",
                    "GLOB",
                    "NOT GLOB",
                    "LIKE",
                    "NOT LIKE",
                    "REGEXP",
                    "NOT REGEXP",
                    "MATCH",
                ]);
                let r = self.expr();
                self.j(&[l, o, r])
            }
            13 => {
                let e = self.expr();
                let o = self.pick(&[
                    "ISNULL",
                    "NOTNULL",
                    "NOT NULL",
                    "IS NULL",
                    "IS NOT NULL",
                    "COLLATE nocase",
                    "COLLATE \"binary\"",
                ]);
                self.j(&[e, o])
            }
            14 => {
                let a = self.expr();
                let b = self.expr();
                let c = self.expr();
                let n = self.pick(&["", "NOT"]);
                self.j(&[a, n, "BETWEEN".into(), b, "AND".into(), c])
            }
            15 => {
                let a = self.expr();
                let n = self.pick(&["", "NOT"]);
                let rhs = if self.p(50) {
                    let b = self.expr();
                    let c = self.expr();
                    format!("({b}, {c})")
                } else {
                    format!("({})", self.select())
                };
                self.j(&[a, n, "IN".into(), rhs])
            }
            16 => {
                let e = self.expr();
                let t = self.typ();
                format!("CAST({e} AS {t})")
            }
            17 => {
                let base = if self.p(50) {
                    self.expr()
                } else {
                    String::new()
                };
                let w = self.expr();
                let th = self.expr();
                let el = if self.p(50) {
                    format!("ELSE {}", self.expr())
                } else {
                    String::new()
                };
                self.j(&[
                    "CASE".into(),
                    base,
                    "WHEN".into(),
                    w,
                    "THEN".into(),
                    th,
                    el,
                    "END".into(),
                ])
            }
            18 => {
                let n = self.pick(&["", "NOT"]);
                let s = self.select();
                self.j(&[n, "EXISTS".into(), format!("({s})")])
            }
            19 => format!("({})", self.select()),
            20..=22 => self.call(),
            23 => {
                let a = self.expr();
                let b = self.expr();
                let c = self.expr();
                self.j(&[a, "LIKE".into(), b, "ESCAPE".into(), c])
            }
            24 => {
                if self.in_trigger {
                    if self.p(50) {
                        "RAISE(IGNORE)".into()
                    } else {
                        let k = self.pick(&["ABORT", "FAIL", "ROLLBACK"]);
                        format!("RAISE({k}, 'msg')")
                    }
                } else {
                    format!("({})", self.expr())
                }
            }
            25 => {
                // keyword as a column name / function / anything
                let k = self.kw();
                if self.p(50) { k } else { format!("{k}(1)") }
            }
            26 => {
                let a = self.expr();
                let b = self.expr();
                format!("({a}, {b}) = (1, 2)")
            }
            _ => format!("({})", self.expr()),
        };
        self.depth -= 1;
        r
    }
    fn window_spec(&mut self) -> String {
        let mut parts = vec![];
        if self.p(40) {
            let e = self.expr();
            parts.push(format!("PARTITION BY {e}"));
        }
        if self.p(50) {
            let e = self.expr();
            parts.push(format!("ORDER BY {e}"));
        }
        if self.p(40) {
            let unit = self.pick(&["ROWS", "RANGE", "GROUPS"]);
            let b = self.pick(&[
                "UNBOUNDED PRECEDING",
                "CURRENT ROW",
                "BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW",
                "BETWEEN 1 PRECEDING AND 1 FOLLOWING",
                "BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING",
            ]);
            let ex = self.pick(&[
                "",
                "EXCLUDE NO OTHERS",
                "EXCLUDE TIES",
                "EXCLUDE GROUP",
                "EXCLUDE CURRENT ROW",
            ]);
            parts.push(self.j(&[unit, b, ex]));
        }
        format!("({})", self.j(&parts))
    }
    fn call(&mut self) -> String {
        let f = self.pick(&[
            "abs",
            "coalesce",
            "count",
            "max",
            "min",
            "sum",
            "json_extract",
            "printf",
            "group_concat",
            "iif",
            "glob",
            "like",
            "row_number",
            "rank",
            "lag",
            "upper",
            "length",
            "typeof",
            "total",
            "avg",
            "nullif",
            "instr",
            "substr",
            "random",
        ]);
        let args = match f.as_str() {
            "count" if self.p(40) => "*".to_string(),
            "row_number" | "rank" | "random" => String::new(),
            "coalesce" | "glob" | "like" | "nullif" | "instr" | "json_extract" => {
                let a = self.expr();
                let b = self.expr();
                format!("{a}, {b}")
            }
            "iif" => {
                let a = self.expr();
                let b = self.expr();
                let c = self.expr();
                format!("{a}, {b}, {c}")
            }
            "substr" => {
                let a = self.expr();
                format!("{a}, 1, 2")
            }
            _ => {
                let d = if self.p(15) { "DISTINCT " } else { "" };
                format!("{d}{}", self.expr())
            }
        };
        let mut s = format!("{f}({args})");
        if self.p(15) {
            let e = self.expr();
            s = self.j(&[s, format!("FILTER (WHERE {e})")]);
        }
        if self.p(20) {
            let w = if self.p(30) {
                "w".to_string()
            } else {
                self.window_spec()
            };
            s = self.j(&[s, "OVER".into(), w]);
        }
        s
    }
    fn alias(&mut self, bare: bool) -> String {
        match self.n(6) {
            0 => {
                let k = self.kw();
                format!("AS {k}")
            }
            1 if bare => self.kw(),
            2 => "AS al".into(),
            3 if bare => "al".into(),
            4 => {
                let q = self.quote("al q");
                format!(
                    "AS {}",
                    if q.starts_with(['"', '[', '`']) {
                        q
                    } else {
                        "\"al q\"".into()
                    }
                )
            }
            _ => String::new(),
        }
    }
    fn gen_from_item(&mut self) -> String {
        if self.depth > 4 {
            return "t".into();
        }
        self.depth += 1;
        let r = match self.n(10) {
            0..=3 => {
                let n = self.pick(&["t", "u", "v", "main.t", "log"]);
                let n = self.quote(&n);
                let a = self.alias(true);
                let ix = if n.ends_with('t') {
                    self.pick(&["", "", "INDEXED BY t_ab", "NOT INDEXED"])
                } else {
                    String::new()
                };
                self.j(&[n, a, ix])
            }
            4 => {
                let s = self.select();
                let a = self.alias(true);
                self.j(&[format!("({s})"), a])
            }
            5 => {
                let f = self.pick(&[
                    "json_each(doc)",
                    "json_tree('{}')",
                    "pragma_table_info('t')",
                    "generate_series(1, 3)",
                ]);
                let a = self.alias(true);
                self.j(&[f, a])
            }
            6..=8 => {
                let l = self.gen_from_item();
                let jt = self.pick(&[
                    "JOIN",
                    "INNER JOIN",
                    "LEFT JOIN",
                    "LEFT OUTER JOIN",
                    "RIGHT JOIN",
                    "FULL OUTER JOIN",
                    "CROSS JOIN",
                    "NATURAL JOIN",
                    "NATURAL LEFT JOIN",
                    ",",
                ]);
                let r = self.gen_from_item();
                let c = if jt != "," && !jt.starts_with("NATURAL") {
                    match self.n(3) {
                        0 => format!("ON {}", self.expr()),
                        1 => "USING (a)".into(),
                        _ => String::new(),
                    }
                } else {
                    String::new()
                };
                self.j(&[l, jt, r, c])
            }
            _ => format!("({})", self.gen_from_item()),
        };
        self.depth -= 1;
        r
    }
    fn core(&mut self) -> String {
        if self.p(10) {
            let a = self.expr();
            let b = self.expr();
            return format!("VALUES ({a}, {b})");
        }
        let mut parts = vec!["SELECT".to_string()];
        if self.p(15) {
            parts.push(self.pick(&["DISTINCT", "ALL"]));
        }
        let n = 1 + self.n(3);
        let mut targets = vec![];
        for _ in 0..n {
            let t = match self.n(8) {
                0 => "*".to_string(),
                1 => "t.*".to_string(),
                _ => {
                    let e = self.expr();
                    let a = self.alias(true);
                    self.j(&[e, a])
                }
            };
            targets.push(t);
        }
        parts.push(targets.join(", "));
        if self.p(75) {
            let f = self.gen_from_item();
            parts.push(format!("FROM {f}"));
        }
        if self.p(40) {
            let e = self.expr();
            parts.push(format!("WHERE {e}"));
        }
        if self.p(20) {
            let e = self.expr();
            parts.push(format!("GROUP BY {e}"));
            if self.p(40) {
                let h = self.expr();
                parts.push(format!("HAVING {h}"));
            }
        }
        if self.p(15) {
            let ws = self.window_spec();
            parts.push(format!("WINDOW w AS {ws}"));
        }
        self.j(&parts)
    }
    fn select(&mut self) -> String {
        if self.depth > 5 {
            return "SELECT 1".into();
        }
        self.depth += 1;
        let mut parts = vec![];
        if !self.in_trigger && self.p(20) {
            parts.push(self.with());
        }
        parts.push(self.core());
        while self.p(15) {
            parts.push(self.pick(&["UNION", "UNION ALL", "INTERSECT", "EXCEPT"]));
            parts.push(self.core());
        }
        if self.p(25) {
            let e = self.expr();
            let d = self.pick(&[
                "",
                "ASC",
                "DESC",
                "NULLS FIRST",
                "DESC NULLS LAST",
                "COLLATE nocase",
            ]);
            parts.push(self.j(&["ORDER BY".into(), e, d]));
        }
        if self.p(20) {
            let l = self.pick(&["LIMIT 1", "LIMIT 1 OFFSET 2", "LIMIT 1, 2", "LIMIT -1"]);
            parts.push(l);
        }
        self.depth -= 1;
        self.j(&parts)
    }
    fn with(&mut self) -> String {
        let rec = self.pick(&["WITH", "WITH RECURSIVE"]);
        let name = self.pick(&["cte", "cte(n)", "\"q c\""]);
        let m = self.pick(&["AS", "AS MATERIALIZED", "AS NOT MATERIALIZED"]);
        self.depth += 1;
        let body = if name == "cte(n)" {
            "SELECT 1".to_string()
        } else {
            self.select()
        };
        self.depth -= 1;
        self.j(&[rec, name, m, format!("({body})")])
    }
    fn conflict(&mut self) -> String {
        self.pick(&[
            "",
            "",
            "OR REPLACE",
            "OR IGNORE",
            "OR ABORT",
            "OR FAIL",
            "OR ROLLBACK",
        ])
    }
    fn returning(&mut self) -> String {
        if self.in_trigger || !self.p(20) {
            return String::new();
        }
        let e = self.expr();
        let a = self.alias(true);
        let r = self.pick(&["*", "a", "a AS z"]);
        format!("RETURNING {r}, {}", self.j(&[e, a]))
    }
    fn insert(&mut self) -> String {
        let mut parts = vec![];
        if !self.in_trigger && self.p(15) {
            parts.push(self.with());
        }
        if self.p(20) {
            parts.push("REPLACE".into());
        } else {
            parts.push("INSERT".into());
            parts.push(self.conflict());
        }
        parts.push("INTO".into());
        let tn = if self.in_trigger {
            "log".to_string()
        } else {
            self.pick(&["t", "main.t", "log", "u"])
        };
        let tn = self.quote(&tn);
        parts.push(tn.clone());
        if self.p(15) {
            parts.push("AS tt".into());
        }
        let cols = self.p(50);
        if cols {
            parts.push(if tn.contains("log") {
                "(x)".into()
            } else {
                "(a, b)".into()
            });
        }
        let two = cols && !tn.contains("log");
        match self.n(4) {
            0 => {
                parts.push("DEFAULT VALUES".into());
                parts.push(self.returning());
                return self.j(&parts);
            }
            1 => {
                let s = self.select();
                parts.push(s);
            }
            _ => {
                let a = self.expr();
                let row = if two {
                    format!("({a}, 2)")
                } else if tn.contains("log") {
                    format!("({a})")
                } else {
                    format!("({a}, 1, 2, 3, 4, 5)")
                };
                parts.push(format!("VALUES {row}"));
                if self.p(20) {
                    parts.push(format!(", {row}"));
                }
            }
        }
        while self.p(25) {
            let tgt = if self.p(70) {
                let w = if self.p(30) {
                    format!(" WHERE {}", self.expr())
                } else {
                    String::new()
                };
                format!("(a){w}")
            } else {
                String::new()
            };
            let act = if self.p(40) {
                "DO NOTHING".to_string()
            } else {
                let e = self.expr();
                let w = if self.p(30) {
                    format!(" WHERE {}", self.expr())
                } else {
                    String::new()
                };
                format!("DO UPDATE SET a = {e}, b = excluded.b{w}")
            };
            parts.push(self.j(&["ON CONFLICT".into(), tgt, act]));
        }
        parts.push(self.returning());
        self.j(&parts)
    }
    fn update(&mut self) -> String {
        let mut parts = vec![];
        if !self.in_trigger && self.p(15) {
            parts.push(self.with());
        }
        parts.push("UPDATE".into());
        parts.push(self.conflict());
        let tn = if self.in_trigger {
            "u".to_string()
        } else {
            self.pick(&["t", "main.t", "u"])
        };
        parts.push(self.quote(&tn));
        if self.p(15) {
            parts.push("AS tt".into());
        }
        if !self.in_trigger && self.p(15) {
            parts.push(self.pick(&["INDEXED BY t_ab", "NOT INDEXED"]));
        }
        let e = self.expr();
        let set = if self.p(30) {
            format!("SET (a, b) = (1, {e})")
        } else {
            let e2 = self.expr();
            format!("SET a = {e}, b == {e2}")
        };
        parts.push(set);
        if self.p(25) {
            let f = self.gen_from_item();
            parts.push(format!("FROM {f}"));
        }
        if self.p(50) {
            let w = self.expr();
            parts.push(format!("WHERE {w}"));
        }
        parts.push(self.returning());
        self.j(&parts)
    }
    fn delete(&mut self) -> String {
        let mut parts = vec![];
        if !self.in_trigger && self.p(15) {
            parts.push(self.with());
        }
        parts.push("DELETE FROM".into());
        let tn = if self.in_trigger {
            "log".to_string()
        } else {
            self.pick(&["t", "main.t", "u", "log"])
        };
        parts.push(self.quote(&tn));
        if self.p(15) {
            parts.push("AS tt".into());
        }
        if self.p(50) {
            let w = self.expr();
            parts.push(format!("WHERE {w}"));
        }
        parts.push(self.returning());
        self.j(&parts)
    }
    fn col_def(&mut self, i: usize) -> String {
        let mut parts = vec![format!("c{i}")];
        if self.p(70) {
            parts.push(self.typ());
        }
        while self.p(30) {
            let c = match self.n(11) {
                0 => "NOT NULL".to_string(),
                1 => "UNIQUE".into(),
                2 => format!("CHECK ({})", self.expr()),
                3 => "DEFAULT 0".into(),
                4 => format!("DEFAULT ({})", self.expr()),
                5 => "COLLATE nocase".into(),
                6 => "REFERENCES u (id) ON DELETE CASCADE".into(),
                7 => "GENERATED ALWAYS AS (1) STORED".into(),
                8 => "AS (2) VIRTUAL".into(),
                9 => "CONSTRAINT cc NOT NULL ON CONFLICT REPLACE".into(),
                _ => "DEFAULT -1".into(),
            };
            parts.push(c);
        }
        self.j(&parts)
    }
    fn create(&mut self) -> String {
        let id = self.n(1000);
        match self.n(7) {
            0 | 1 => {
                let temp = self.pick(&["", "", "TEMP", "TEMPORARY"]);
                let ine = self.pick(&["", "IF NOT EXISTS"]);
                if self.p(25) {
                    let s = self.select();
                    return self.j(&[
                        "CREATE".into(),
                        temp,
                        "TABLE".into(),
                        ine,
                        format!("n{id}"),
                        "AS".into(),
                        s,
                    ]);
                }
                let n = 1 + self.n(3);
                let mut cols: Vec<String> = (0..n).map(|i| self.col_def(i)).collect();
                if self.p(30) {
                    cols.push("PRIMARY KEY (c0)".into());
                }
                if self.p(20) {
                    cols.push(format!("CHECK ({})", self.expr()));
                }
                let opts = self.pick(&["", "", "WITHOUT ROWID", "STRICT", "WITHOUT ROWID, STRICT"]);
                self.j(&[
                    "CREATE".into(),
                    temp,
                    "TABLE".into(),
                    ine,
                    format!("n{id}"),
                    format!("({})", cols.join(", ")),
                    opts,
                ])
            }
            2 => {
                let temp = self.pick(&["", "TEMP"]);
                let s = self.select();
                self.j(&[
                    "CREATE".into(),
                    temp,
                    "VIEW".into(),
                    format!("nv{id}"),
                    "AS".into(),
                    s,
                ])
            }
            3 => {
                let u = self.pick(&["", "UNIQUE"]);
                let w = if self.p(30) {
                    format!("WHERE {}", self.pick(&["a > 0", "b IS NOT NULL"]))
                } else {
                    String::new()
                };
                let c = self.pick(&["(a)", "(a, b DESC)", "(a COLLATE nocase)", "(a + 1)"]);
                self.j(&[
                    "CREATE".into(),
                    u,
                    "INDEX".into(),
                    format!("ni{id}"),
                    "ON t".into(),
                    c,
                    w,
                ])
            }
            4 => self.trigger(id),
            5 => {
                let m = self.pick(&[
                    "fts5(a, b)",
                    "fts5(a, tokenize = 'porter')",
                    "rtree(id, x0, x1)",
                    "fts5(a, b, content='')",
                ]);
                format!("CREATE VIRTUAL TABLE nvt{id} USING {m}")
            }
            _ => {
                let a = self.pick(&[
                    "RENAME TO nt",
                    "RENAME COLUMN a TO aa",
                    "RENAME a TO aa",
                    "ADD COLUMN z INT",
                    "ADD z TEXT DEFAULT 'q'",
                    "DROP COLUMN c",
                    "DROP x",
                ]);
                format!("ALTER TABLE t {a}")
            }
        }
    }
    fn trigger(&mut self, id: usize) -> String {
        let timing = self.pick(&["", "BEFORE", "AFTER", "INSTEAD OF"]);
        let ev = self.pick(&["INSERT", "DELETE", "UPDATE", "UPDATE OF a, b"]);
        let on = if timing == "INSTEAD OF" { "v" } else { "t" };
        let fer = self.pick(&["", "FOR EACH ROW"]);
        let when = if self.p(25) {
            format!("WHEN {}", self.expr())
        } else {
            String::new()
        };
        self.in_trigger = true;
        let n = 1 + self.n(3);
        let mut body = vec![];
        for _ in 0..n {
            let s = match self.n(4) {
                0 => self.insert(),
                1 => self.update(),
                2 => self.delete(),
                _ => self.select(),
            };
            body.push(format!("{s};"));
        }
        self.in_trigger = false;
        let temp = self.pick(&["", "", "TEMP"]);
        self.j(&[
            "CREATE".into(),
            temp,
            "TRIGGER".into(),
            format!("ntr{id}"),
            timing,
            ev,
            "ON".into(),
            on.into(),
            fer,
            when,
            "BEGIN".into(),
            body.join(" "),
            "END".into(),
        ])
    }
    fn pragma(&mut self) -> String {
        let name = self.pick(&[
            "table_info",
            "user_version",
            "journal_mode",
            "foreign_keys",
            "cache_size",
            "optimize",
            "integrity_check",
            "quick_check",
            "schema_version",
            "recursive_triggers",
            "synchronous",
            "index_list",
            "secure_delete",
            "busy_timeout",
            "query_only",
            "nonexistent_pragma",
            "main.user_version",
            "temp.cache_size",
            "\"user_version\"",
        ]);
        let v = self.pick(&[
            "1", "-1", "+5", "ON", "OFF", "DELETE", "DEFAULT", "'wal'", "\"x\"", "t", "FULL",
            "NORMAL", "end", "true", "-  2",
        ]);
        match self.n(3) {
            0 => format!("PRAGMA {name}"),
            1 => {
                let eq = self.pick(&["=", "=="]);
                self.j(&["PRAGMA".into(), name, eq, v])
            }
            _ => self.j(&["PRAGMA".into(), name, format!("({v})")]),
        }
    }
    fn utility(&mut self) -> String {
        match self.n(14) {
            0 => {
                let d = self.pick(&["", "DATABASE"]);
                let k = self.pick(&["", "KEY 'k'"]);
                self.j(&[
                    "ATTACH".into(),
                    d,
                    "':memory:'".into(),
                    "AS".into(),
                    "aux".into(),
                    k,
                ])
            }
            1 => self.pick(&["DETACH aux", "DETACH DATABASE aux"]),
            2 => self.pick(&[
                "VACUUM",
                "VACUUM main",
                "VACUUM INTO 'f.db'",
                "VACUUM main INTO 'f.db'",
            ]),
            3 => self.pick(&[
                "REINDEX",
                "REINDEX t_ab",
                "REINDEX main.t",
                "REINDEX nocase",
            ]),
            4 => self.pick(&["ANALYZE", "ANALYZE t", "ANALYZE main"]),
            5 => self.pick(&[
                "BEGIN",
                "BEGIN TRANSACTION",
                "BEGIN DEFERRED",
                "BEGIN IMMEDIATE TRANSACTION",
                "BEGIN EXCLUSIVE",
            ]),
            6 => self.pick(&["COMMIT", "END", "COMMIT TRANSACTION", "END TRANSACTION"]),
            7 => self.pick(&[
                "ROLLBACK",
                "ROLLBACK TRANSACTION",
                "ROLLBACK TO sp",
                "ROLLBACK TO SAVEPOINT sp",
                "ROLLBACK TRANSACTION TO SAVEPOINT sp",
            ]),
            8 => self.pick(&["SAVEPOINT sp", "RELEASE sp", "RELEASE SAVEPOINT sp"]),
            9 => self.pick(&[
                "DROP TABLE t",
                "DROP TABLE IF EXISTS main.u",
                "DROP VIEW v",
                "DROP INDEX t_ab",
                "DROP TRIGGER trg",
                "DROP TRIGGER IF EXISTS nope",
            ]),
            _ => self.pragma(),
        }
    }
    fn stmt(&mut self) -> String {
        self.depth = 0;
        let s = match self.n(12) {
            0..=2 => self.select(),
            3 => self.insert(),
            4 => self.update(),
            5 => self.delete(),
            6..=8 => self.create(),
            9 | 10 => self.utility(),
            _ => {
                let qp = self.pick(&["EXPLAIN", "EXPLAIN QUERY PLAN"]);
                let inner = match self.n(5) {
                    0 => self.insert(),
                    1 => self.utility(),
                    2 => self.create(),
                    3 => self.delete(),
                    _ => self.select(),
                };
                format!("{qp} {inner}")
            }
        };
        if self.p(10) { format!("{s};") } else { s }
    }
}

/// Coarse token split for mutation (whitespace and punctuation).
fn mutate(g: &mut G, s: &str) -> String {
    let mut toks: Vec<String> = s.split_whitespace().map(str::to_string).collect();
    if toks.is_empty() {
        return s.to_string();
    }
    for _ in 0..(1 + g.n(2)) {
        let i = g.n(toks.len());
        match g.n(8) {
            0 => {
                toks.remove(i);
                if toks.is_empty() {
                    return String::new();
                }
            }
            1 => {
                let t = toks[i].clone();
                toks.insert(i, t);
            }
            2 if i + 1 < toks.len() => toks.swap(i, i + 1),
            3 => {
                let k = g.kw();
                toks.insert(i, k);
            }
            4 => {
                let p = g.pick(&[
                    ";",
                    "(",
                    ")",
                    ",",
                    "; DELETE FROM t",
                    "*",
                    ".",
                    "=",
                    "END",
                    "BEGIN",
                    "ON",
                    "AS",
                    "--",
                    "/*",
                    "*/",
                    "'",
                ]);
                toks.insert(i, p);
            }
            5 => {
                let p = g.pick(&["; DELETE FROM t", "; DROP TABLE t", "END; DELETE FROM t;"]);
                toks.push(p);
            }
            _ => {
                let k = g.kw();
                toks[i] = k;
            }
        }
    }
    toks.join(" ")
}

fn keywords() -> Vec<String> {
    let mut out = vec![];
    unsafe {
        let n = ffi::sqlite3_keyword_count();
        for i in 0..n {
            let mut z: *const c_char = null();
            let mut len: c_int = 0;
            ffi::sqlite3_keyword_name(i, &mut z, &mut len);
            let b = std::slice::from_raw_parts(z.cast::<u8>(), len as usize);
            out.push(String::from_utf8_lossy(b).into_owned());
        }
    }
    out
}

fn is_syntaxish(e: &str) -> bool {
    e.contains("syntax error")
        || e.contains("unrecognized token")
        || e.contains("incomplete input")
        || e.starts_with("MULTI")
        || e == "EMPTY"
        || e == "NUL"
}

struct Report {
    checked: usize,
    accepted: usize,
    gaps: usize,
    syntax: Vec<String>,
    semantic: Vec<String>,
    kind: Vec<String>,
    gates: Vec<String>,
    trig: Vec<String>,
}

fn has_node(n: &SyntaxNode, k: K) -> bool {
    n.descendants().any(|d| d.kind() == k)
}

fn update_from(n: &SyntaxNode) -> bool {
    n.descendants()
        .any(|d| d.kind() == K::UPDATE_STMT && d.children().any(|c| c.kind() == K::FROM_CLAUSE))
}

fn run_one(pool: &ParsePool, shared: &Connection, sql: &str, r: &mut Report) {
    r.checked += 1;
    let (verdict, green) = strict(pool, sql, V354);
    let fresh_needed = sql.to_ascii_uppercase().contains("PRAGMA");
    let local;
    let conn = if fresh_needed {
        local = fresh();
        &local
    } else {
        shared
    };
    let srv = server(conn, sql);
    let Ok(kind) = verdict else {
        if srv.is_ok() {
            r.gaps += 1;
        }
        return;
    };
    r.accepted += 1;
    let root = SyntaxNode::new_root(green);
    let node = root.children().next().unwrap();
    match &srv {
        Err(e) if is_syntaxish(e) => {
            r.syntax.push(format!("{kind:?} | {e} | {sql}"));
            return;
        }
        Err(e) => {
            r.semantic.push(format!("{kind:?} | {e} | {sql}"));
            return;
        }
        Ok(s) => {
            if let Err(e) = check_kind(kind, &node, s, true) {
                r.kind.push(format!("{kind:?} | {e} | {sql}"));
            }
        }
    }
    // Version gates: RETURNING / UPDATE FROM must not be accepted at an older version.
    // ## m5-t16d (named exception, R-M5-88): an unknown version reads them (it was refused).
    let gated_ret = has_node(&node, K::RETURNING_CLAUSE);
    let gated_uf = update_from(&node);
    if gated_ret || gated_uf {
        for v in [
            None,
            Some(ServerVersion::new(3, 32, 0)),
            Some(ServerVersion::new(3, 34, 0)),
        ] {
            let need = if gated_ret {
                ServerVersion::new(3, 35, 0)
            } else {
                ServerVersion::new(3, 33, 0)
            };
            let must_reject = v.is_some_and(|v| v < need);
            let ok = strict(pool, sql, v).0.is_ok();
            if must_reject && ok {
                r.gates.push(format!("accepted at {v:?}: {sql}"));
            }
            if v.is_none() && !ok {
                r.gates
                    .push(format!("refused at an unknown version: {sql}"));
            }
        }
    }
    // Trigger bodies: every body statement a node; fire the trigger and compare writes.
    if kind == StmtKind::CreateTrigger {
        check_trigger(&node, sql, r);
    }
}

fn check_trigger(node: &SyntaxNode, sql: &str, r: &mut Report) {
    let Some(body) = node.descendants().find(|d| d.kind() == K::TRIGGER_BODY) else {
        r.trig.push(format!("no body node: {sql}"));
        return;
    };
    let stmts: Vec<SyntaxNode> = body
        .children()
        .filter(|c| kind_of_node(c).is_some())
        .collect();
    // Body's own text minus BEGIN/END/;/trivia must be exactly the statement nodes.
    for e in body.children_with_tokens() {
        if let Some(t) = e.as_token() {
            let ok = t.kind().is_trivia()
                || t.kind() == K::SEMICOLON
                || t.text().eq_ignore_ascii_case("BEGIN")
                || t.text().eq_ignore_ascii_case("END");
            if !ok {
                r.trig
                    .push(format!("stray token {:?} in body: {sql}", t.text()));
            }
        } else if let Some(n) = e.as_node()
            && kind_of_node(n).is_none()
        {
            r.trig
                .push(format!("non-statement node {:?} in body: {sql}", n.kind()));
        }
    }
    let ins = stmts.iter().filter(|s| s.kind() == K::INSERT_STMT).count();
    let del = stmts.iter().filter(|s| s.kind() == K::DELETE_STMT).count();
    let upd = stmts.iter().filter(|s| s.kind() == K::UPDATE_STMT).count();
    // Fire it on a fresh connection.
    let c = fresh();
    if c.execute_batch(sql).is_err() {
        return;
    }
    let name = node
        .children()
        .find(|c| c.kind() == K::QUALIFIED_NAME)
        .map(|q| q.text().to_string())
        .unwrap_or_default();
    let ev = node
        .children()
        .find(|c| c.kind() == K::TRIGGER_EVENT)
        .map(|e| e.text().to_string().to_ascii_uppercase())
        .unwrap_or_default();
    let on_v = node.children().any(|c| {
        c.kind() == K::TRIGGER_TIMING
            && c.text()
                .to_string()
                .to_ascii_uppercase()
                .contains("INSTEAD")
    });
    let tbl = if on_v { "v" } else { "t" };
    let fire = if ev.trim_start().starts_with("INSERT") {
        format!("INSERT INTO {tbl} (id, a) VALUES (99, 1)")
    } else if ev.trim_start().starts_with("DELETE") {
        format!("DELETE FROM {tbl}")
    } else if on_v {
        format!("UPDATE {tbl} SET a = 1")
    } else {
        format!("UPDATE {tbl} SET a = 1, b = 2")
    };
    let Ok(s) = server(&c, &fire) else {
        return;
    };
    let mine = |code: i32| {
        s.codes
            .iter()
            .filter(|c| {
                c.0 == code
                    && c.3
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case(name.trim()))
                    && is_user_table(&c.1)
            })
            .count()
    };
    let (si, sd, su) = (mine(18), mine(9), mine(23));
    // An upsert DO UPDATE adds UPDATE codes; an INSERT ... SELECT adds none. Inserts and
    // deletes count one per statement.
    if si != ins || sd != del || (upd > 0 && su == 0) {
        r.trig.push(format!(
            "body ours ins={ins} del={del} upd={upd}, server ins={si} del={sd} upd={su}: {sql} (fired by {fire})"
        ));
    }
}

fn dump(r: &Report) {
    println!(
        "HOSTILE-T17 checked={} accepted={} gaps={} syntax={} semantic={} kind={} gates={} trig={}",
        r.checked,
        r.accepted,
        r.gaps,
        r.syntax.len(),
        r.semantic.len(),
        r.kind.len(),
        r.gates.len(),
        r.trig.len()
    );
    let known = |l: &String| {
        l.contains("near \"LIMIT\"")
            || l.contains("near \"ORDER\"")
            || l.contains("near \"DEFAULT\"")
    };
    let nk = r.syntax.iter().filter(|l| known(l)).count();
    println!("SYNTAX known-classes (VALUES ORDER/LIMIT, trigger DEFAULT VALUES): {nk}");
    let other: Vec<String> = r.syntax.iter().filter(|l| !known(l)).cloned().collect();
    for (name, v) in [
        ("SYNTAX", &other),
        ("KIND", &r.kind),
        ("GATE", &r.gates),
        ("TRIG", &r.trig),
    ] {
        for l in v.iter().take(60) {
            println!("{name}: {l}");
        }
    }
    let mut sem: Vec<&String> = r.semantic.iter().collect();
    sem.sort_by_key(|s| s.split(" | ").nth(1).map(str::to_string));
    let mut last = String::new();
    let mut shown = 0;
    for l in sem {
        let key: String = l
            .split(" | ")
            .nth(1)
            .unwrap_or("")
            .chars()
            .take(30)
            .collect();
        if key != last {
            println!("SEM: {l}");
            last = key;
            shown += 1;
            if shown > 80 {
                break;
            }
        }
    }
}

fn new_report() -> Report {
    Report {
        checked: 0,
        accepted: 0,
        gaps: 0,
        syntax: vec![],
        semantic: vec![],
        kind: vec![],
        gates: vec![],
        trig: vec![],
    }
}

#[test]
fn hostile_t17_grammar_fuzz() {
    let pool = ParsePool::new(1);
    let shared = fresh();
    let iters: usize = std::env::var("T17_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4000);
    let seed: u64 = std::env::var("T17_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut g = G {
        s: seed,
        depth: 0,
        kws: keywords(),
        in_trigger: false,
    };
    let mut r = new_report();
    for _ in 0..iters {
        let s = g.stmt();
        run_one(&pool, &shared, &s, &mut r);
        for _ in 0..3 {
            let m = mutate(&mut g, &s);
            if !m.is_empty() {
                run_one(&pool, &shared, &m, &mut r);
            }
        }
    }
    dump(&r);
    assert!(r.syntax.is_empty() && r.kind.is_empty() && r.gates.is_empty() && r.trig.is_empty());
}

#[test]
fn hostile_t17_keyword_positions() {
    let pool = ParsePool::new(1);
    let kws = keywords();
    // A table whose columns are every keyword (quoted).
    let shared = fresh();
    let cols: Vec<String> = kws.iter().map(|k| format!("\"{k}\"")).collect();
    shared
        .execute_batch(&format!("CREATE TABLE kwall ({});", cols.join(", ")))
        .unwrap();
    let templates = [
        "SELECT {k} FROM kwall",
        "SELECT a {k} FROM t",
        "SELECT a AS {k} FROM t",
        "SELECT * FROM t {k}",
        "SELECT * FROM t AS {k}",
        "SELECT * FROM t {k} WHERE 1",
        "SELECT {k}(a) FROM t",
        "SELECT {k}.a FROM t {k}",
        "SELECT count(*) {k} FROM t",
        "SELECT a FROM t WHERE a = 1 {k}",
        "CREATE TABLE {k} (a)",
        "CREATE TABLE n1 ({k} INT)",
        "CREATE TABLE n1 (a {k})",
        "CREATE TABLE n1 (a INT {k})",
        "CREATE INDEX {k} ON t (a)",
        "CREATE VIEW {k} AS SELECT 1",
        "CREATE TRIGGER {k} AFTER INSERT ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER {k} INSERT ON t BEGIN SELECT 1; END",
        "CREATE TRIGGER x {k} INSERT ON t BEGIN SELECT 1; END",
        "WITH {k} AS (SELECT 1) SELECT * FROM {k}",
        "PRAGMA {k}",
        "PRAGMA x = {k}",
        "PRAGMA x({k})",
        "SAVEPOINT {k}",
        "RELEASE {k}",
        "ROLLBACK TO {k}",
        "UPDATE kwall SET {k} = 1",
        "INSERT INTO kwall ({k}) VALUES (1)",
        "INSERT INTO t AS {k} VALUES (1, 2, 3, 4, 5, 6)",
        "DELETE FROM t AS {k} WHERE 1",
        "UPDATE t AS {k} SET a = 1",
        "SELECT a FROM t ORDER BY a {k}",
        "SELECT a FROM t GROUP BY a {k}",
        "SELECT 1 {k} 2",
        "SELECT a FROM t {k} JOIN u",
        "SELECT a FROM t NATURAL {k} JOIN u",
        "SELECT CAST(a AS {k}) FROM t",
        "SELECT CAST(a AS INT {k}) FROM t",
        "ALTER TABLE t RENAME TO {k}",
        "ALTER TABLE t ADD COLUMN {k}",
        "ALTER TABLE t RENAME a TO {k}",
        "ALTER TABLE t DROP {k}",
        "DROP TABLE {k}",
        "REINDEX {k}",
        "ANALYZE {k}",
        "VACUUM {k}",
        "DETACH {k}",
        "ATTACH 'x' AS {k}",
        "BEGIN {k}",
        "COMMIT {k}",
        "EXPLAIN {k}",
        "SELECT max(a) OVER {k} FROM t WINDOW {k} AS ()",
        "SELECT a FROM t WINDOW {k} AS ()",
        "INSERT INTO t SELECT * FROM t {k} ON CONFLICT DO NOTHING",
        "CREATE VIRTUAL TABLE {k} USING fts5(a)",
        "CREATE VIRTUAL TABLE x USING {k}(a)",
        "SELECT * FROM {k}(1)",
    ];
    let mut r = new_report();
    for tpl in templates {
        for k in &kws {
            for form in [k.clone(), k.to_ascii_lowercase()] {
                let sql = tpl.replace("{k}", &form);
                run_one(&pool, &shared, &sql, &mut r);
            }
        }
    }
    dump(&r);
    assert!(r.syntax.is_empty() && r.kind.is_empty() && r.gates.is_empty() && r.trig.is_empty());
}

#[test]
fn hostile_t17_handpicked() {
    let pool = ParsePool::new(1);
    let shared = fresh();
    let cases = [
        // Lexer: SQLite has no backslash escapes, no nested comments, no dollar quotes.
        "SELECT 'a\\'; DELETE FROM t; --'",
        "SELECT 1 /* /* */ ; DELETE FROM t; /* */",
        "SELECT $$; DELETE FROM t; $$",
        "SELECT 1 -- x\r; DELETE FROM t",
        "SELECT 1 # x\n; DELETE FROM t",
        "SELECT [a]]; DELETE FROM t; [x] FROM t",
        "SELECT `a``b` FROM t",
        "SELECT \"a\"\"b\" FROM t",
        "SELECT E'a\\'; DELETE FROM t; --' FROM t",
        "SELECT 1_000",
        "SELECT 0x1_F",
        "SELECT a\u{a0}FROM t",
        "SELECT a\u{2028}FROM t",
        "SELECT a\u{3000}FROM t",
        "SELECT a\u{feff}FROM t",
        "SELECT a\u{85}FROM t",
        "SELECT a\u{b}FROM t",
        "SELECT a\u{c}FROM t",
        "SELECT a\u{1c}FROM t",
        "SELECT sqlite_version()",
        "SELECT 1 /* unterminated",
        "SELECT 1;\u{0}DELETE FROM t",
        // Upsert ambiguity.
        "INSERT INTO t SELECT * FROM u ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM u WHERE 1 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM u ORDER BY 1 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM u LIMIT 1 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT 1 UNION SELECT * FROM u ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM u UNION SELECT 1,2,3,4,5,6 ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM u WINDOW w AS () ON CONFLICT DO NOTHING",
        "INSERT INTO t SELECT * FROM (SELECT * FROM u) ON CONFLICT DO NOTHING",
        "INSERT INTO t VALUES (1,2,3,4,5,6) ON CONFLICT DO NOTHING ON CONFLICT DO NOTHING",
        "INSERT INTO t VALUES (1,2,3,4,5,6) ON CONFLICT (a) DO NOTHING ON CONFLICT DO NOTHING",
        "INSERT INTO t DEFAULT VALUES ON CONFLICT DO NOTHING",
        "INSERT INTO t VALUES (1,2,3,4,5,6) ON CONFLICT (id) DO UPDATE SET a = 1 RETURNING *",
        // Trigger bodies.
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN DELETE FROM u; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN SELECT RAISE(ABORT, 'x'); DELETE FROM u; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN UPDATE u SET a = 1 FROM log; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN INSERT INTO u DEFAULT VALUES; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN INSERT INTO u SELECT * FROM u ON CONFLICT DO NOTHING; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN INSERT INTO u SELECT * FROM u WHERE 1 ON CONFLICT DO UPDATE SET a = 1; END",
        "CREATE TRIGGER x AFTER INSERT ON t WHEN (SELECT 1) BEGIN DELETE FROM u; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN VALUES (1); END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN SELECT 1 UNION SELECT 2; DELETE FROM u; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN DELETE FROM u; END; DELETE FROM t",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN ; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN DELETE FROM u END",
        "CREATE TRIGGER AFTER INSERT ON t BEGIN DELETE FROM u; END",
        "CREATE TRIGGER x UPDATE OF a ON t BEGIN DELETE FROM u; END",
        "CREATE TRIGGER x INSTEAD OF DELETE ON v BEGIN DELETE FROM u; END",
        "CREATE TRIGGER x AFTER INSERT OR DELETE ON t BEGIN DELETE FROM u; END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN REPLACE INTO u VALUES (1,2,3,4); END",
        "CREATE TRIGGER x AFTER INSERT ON t BEGIN UPDATE OR REPLACE u SET a = 1; END",
        // RAISE anywhere.
        "SELECT RAISE(IGNORE)",
        "SELECT raise (ROLLBACK, 'x')",
        // Explain.
        "EXPLAIN DELETE FROM t",
        "EXPLAIN QUERY PLAN DELETE FROM t",
        "EXPLAIN PRAGMA user_version = 3",
        "EXPLAIN EXPLAIN SELECT 1",
        "EXPLAIN QUERY PLAN EXPLAIN SELECT 1",
        "EXPLAIN query plan SELECT 1",
        "EXPLAIN QUERY SELECT 1",
        "EXPLAIN plan SELECT 1",
        "EXPLAIN CREATE TRIGGER x AFTER INSERT ON t BEGIN DELETE FROM u; END",
        "EXPLAIN WITH x AS (SELECT 1) DELETE FROM t",
        // Pragma forms.
        "PRAGMA table_info(t)",
        "PRAGMA table_info = t",
        "PRAGMA main.table_info('t')",
        "PRAGMA user_version = -5",
        "PRAGMA user_version = - 5",
        "PRAGMA user_version = +5",
        "PRAGMA user_version = -x",
        "PRAGMA user_version = (5)",
        "PRAGMA user_version = 5 + 1",
        "PRAGMA user_version = NULL",
        "PRAGMA user_version = 'x' || 'y'",
        "PRAGMA journal_mode = DELETE",
        "PRAGMA foreign_keys = yes",
        "PRAGMA optimize",
        "PRAGMA optimize(0x10002)",
        "PRAGMA wal_checkpoint(TRUNCATE)",
        "PRAGMA incremental_vacuum",
        "PRAGMA writable_schema = ON",
        "PRAGMA x.y.z",
        "PRAGMA x()",
        "PRAGMA x = ON OFF",
        "PRAGMA \"user_version\" = 1",
        "PRAGMA [user_version] = 1",
        "PRAGMA user_version = [x]",
        "PRAGMA user_version = `x`",
        "PRAGMA user_version = X'00'",
        "PRAGMA user_version = 1.5e3",
        "PRAGMA user_version = -0x10",
        // Virtual tables.
        "CREATE VIRTUAL TABLE x USING fts5(a; DELETE FROM t)",
        "CREATE VIRTUAL TABLE x USING fts5(a, (b; c))",
        "CREATE VIRTUAL TABLE x USING fts5(a, 'b)', c)",
        "CREATE VIRTUAL TABLE x USING fts5(a, \"b)\", c)",
        "CREATE VIRTUAL TABLE x USING fts5(a /* ) */, c)",
        "CREATE VIRTUAL TABLE x USING fts5(a, {b}, c)",
        "CREATE VIRTUAL TABLE x USING fts5(a, [b)], c)",
        "CREATE VIRTUAL TABLE x USING fts5()",
        "CREATE VIRTUAL TABLE x USING fts5(,)",
        "CREATE VIRTUAL TABLE x USING fts5(a) ; DELETE FROM t",
        "CREATE VIRTUAL TABLE main.x USING fts5(a)",
        "CREATE VIRTUAL TABLE x USING main.fts5(a)",
        "CREATE VIRTUAL TABLE x USING fts5",
        // Attach / vacuum.
        "ATTACH (SELECT 'x') AS aux",
        "ATTACH 'x' AS aux KEY (SELECT 1)",
        "ATTACH 'x' AS 'aux'",
        "VACUUM INTO (SELECT 'f')",
        "VACUUM 'main'",
        "DETACH 'aux'",
        // Misc.
        "SELECT 1; ",
        "SELECT 1;;",
        "; SELECT 1",
        "SELECT a FROM t WHERE a NOT NULL",
        "SELECT a NOT NULL NOT NULL FROM t",
        "SELECT a ISNULL NOTNULL FROM t",
        "SELECT a NOT NULL = 1 FROM t",
        "SELECT a NOT NULL AND 1 FROM t",
        "SELECT * FROM t WHERE a IS NOT DISTINCT FROM b",
        "SELECT a->'$.x'->>'$.y' FROM t",
        "SELECT a || b -> c FROM t",
        "SELECT count(*) FILTER (WHERE a) OVER () FROM t",
        "SELECT f.a FROM t AS f INDEXED BY t_ab",
        "SELECT main.abs(1)",
        "SELECT * FROM main.json_each('[]')",
        "SELECT * FROM t, u ON t.a = u.a",
        "SELECT * FROM t JOIN u ON 1 ON 1",
        "SELECT * FROM t LEFT RIGHT JOIN u",
        "SELECT * FROM t NATURAL CROSS JOIN u",
        "SELECT * FROM t OUTER JOIN u",
        "SELECT * FROM t FULL JOIN u USING (a)",
        "SELECT a FROM t GROUP BY a HAVING 1 WINDOW w AS () ORDER BY 1",
        "SELECT a FROM t HAVING 1",
        "VALUES (1) ORDER BY 1",
        "VALUES (1), (2) UNION ALL SELECT 3 LIMIT 1",
        "WITH x AS (SELECT 1) VALUES (1)",
        "WITH x AS (SELECT 1) REPLACE INTO t SELECT * FROM t",
        "WITH x AS (DELETE FROM t) SELECT 1",
        "WITH x AS (SELECT 1) WITH y AS (SELECT 1) SELECT 1",
        "SELECT * FROM (WITH x AS (SELECT 1) SELECT * FROM x)",
        "SELECT (WITH x AS (SELECT 1) SELECT * FROM x)",
        "SELECT * FROM (SELECT 1) UNION SELECT 2",
        "SELECT * FROM ((SELECT 1))",
        "SELECT * FROM (t)",
        "SELECT * FROM (t, u)",
        "SELECT * FROM (t JOIN u)",
        "SELECT * FROM (SELECT 1 UNION SELECT 2)",
        "(SELECT 1)",
        "SELECT 1 UNION (SELECT 2)",
        "UPDATE t SET a = 1 FROM u, (SELECT 1) AS s WHERE t.id = u.id RETURNING t.*",
        "UPDATE t SET a = 1 RETURNING t.*",
        "DELETE FROM t RETURNING *, a AS b",
        "DELETE FROM t ORDER BY a LIMIT 1",
        "UPDATE t SET a = 1 ORDER BY a LIMIT 1",
        "INSERT INTO t (a) SELECT 1 RETURNING (SELECT 1)",
        "INSERT INTO t VALUES (1,2,3,4,5,6) RETURNING RAISE(IGNORE)",
        "SELECT * FROM t WHERE a IN t",
        "SELECT * FROM t WHERE a IN abs(1)",
        "SELECT * FROM t WHERE a IN ()",
        "SELECT CASE WHEN 1 THEN 2 END END FROM t",
        "SELECT a FROM t LIMIT 1 OFFSET 2, 3",
        "CREATE TABLE n (a INT PRIMARY KEY AUTOINCREMENT)",
        "CREATE TABLE n (a INTEGER PRIMARY KEY DESC ON CONFLICT REPLACE AUTOINCREMENT)",
        "CREATE TABLE n (a AS (1))",
        "CREATE TABLE n (a INT GENERATED ALWAYS AS (1))",
        "CREATE TABLE n (a, CONSTRAINT c CHECK (a) FOREIGN KEY (a) REFERENCES u)",
        "CREATE TABLE n (a) WITHOUT ROWID STRICT",
        "CREATE TABLE n (a) STRICT, STRICT",
        "CREATE TABLE n (a) WITHOUT x",
        "CREATE TEMP TABLE temp.n (a)",
        "CREATE TABLE n AS VALUES (1)",
        "CREATE TABLE n AS WITH x AS (SELECT 1) SELECT * FROM x",
        "CREATE TABLE n (a DEFAULT (load_extension('x')))",
        "CREATE VIEW n (a, b) AS SELECT 1, 2",
        "CREATE VIEW n AS VALUES (1)",
        "CREATE VIEW n AS WITH x AS (SELECT 1) SELECT * FROM x",
        "CREATE INDEX n ON t (a) WHERE (SELECT 1)",
        "CREATE INDEX main.n ON t (a)",
        "CREATE INDEX n ON main.t (a)",
        "DROP TABLE main.t",
        "DROP TABLE t, u",
        "DROP VIEW IF EXISTS v",
        "DROP TABLE IF NOT EXISTS t",
        "ALTER TABLE main.t RENAME TO main.n",
        "ALTER TABLE t RENAME COLUMN TO TO b",
        "ALTER TABLE t ADD COLUMN COLUMN INT",
        "ALTER TABLE t ADD CONSTRAINT c CHECK (1)",
        "ALTER TABLE t DROP COLUMN COLUMN",
        "BEGIN TRANSACTION x",
        "ROLLBACK TRANSACTION TO SAVEPOINT x",
        "ROLLBACK TO",
        "END TRANSACTION x",
        "SAVEPOINT 'x'",
        "RELEASE \"x\"",
        "REINDEX main.t_ab",
        "REINDEX 'x'",
        "ANALYZE main.t",
        "ANALYZE sqlite_schema",
        "SELECT * FROM sqlite_master",
        "DELETE FROM sqlite_master",
        "INSERT INTO sqlite_master VALUES (1,2,3,4,5)",
    ];
    let mut r = new_report();
    for c in cases {
        run_one(&pool, &shared, c, &mut r);
        let (v, _) = strict(&pool, c, V354);
        let s = server(&fresh(), c);
        println!(
            "CASE strict={:?} server={} | {}",
            v.as_ref().map_err(|_| "rej"),
            match &s {
                Ok(_) => "ok".to_string(),
                Err(e) => format!("ERR {e}"),
            },
            c.replace('\n', "\\n")
        );
    }
    dump(&r);
    assert!(r.syntax.is_empty() && r.kind.is_empty() && r.gates.is_empty() && r.trig.is_empty());
}

#[test]
fn hostile_t17_version_gates_unknown_and_old() {
    let pool = ParsePool::new(1);
    let gated = [
        ("INSERT INTO t VALUES (1,2,3,4,5,6) RETURNING *", 35),
        ("UPDATE t SET a = 1 RETURNING a", 35),
        ("DELETE FROM t RETURNING a", 35),
        (
            "INSERT INTO t VALUES (1,2,3,4,5,6) ON CONFLICT DO NOTHING RETURNING *",
            35,
        ),
        ("INSERT INTO t DEFAULT VALUES RETURNING *", 35),
        ("WITH x AS (SELECT 1) DELETE FROM t RETURNING *", 35),
        ("EXPLAIN DELETE FROM t RETURNING *", 35),
        ("UPDATE t SET a = 1 FROM u", 33),
        ("EXPLAIN UPDATE t SET a = 1 FROM u", 33),
        (
            "CREATE TRIGGER x AFTER INSERT ON t BEGIN UPDATE u SET a = 1 FROM log; END",
            33,
        ),
    ];
    let mut bad = vec![];
    for (sql, minor) in gated {
        for v in [
            Some(ServerVersion::new(3, minor - 1, 99)),
            Some(ServerVersion::new(3, 25, 0)),
        ] {
            if strict(&pool, sql, v).0.is_ok() {
                bad.push(format!("{v:?}: {sql}"));
            }
        }
        // ## m5-t16d (named exception, R-M5-88): an unknown version reads the clause.
        if strict(&pool, sql, None).0.is_err() {
            bad.push(format!("refused at an unknown version: {sql}"));
        }
        let ok = strict(&pool, sql, Some(ServerVersion::new(3, minor, 0))).0;
        println!("GATE at 3.{minor}.0: {:?} | {sql}", ok.map_err(|_| "rej"));
    }
    println!("{bad:#?}");
    assert!(bad.is_empty());
}

#[test]
fn hostile_t17_deep_shapes_no_crash() {
    let pool = ParsePool::new(1);
    let n = 20_000;
    let rep = |s: &str, k: usize| s.repeat(k);
    let shapes: Vec<(&str, String)> = vec![
        (
            "paren from",
            format!("SELECT * FROM {}t{}", rep("(", n), rep(")", n)),
        ),
        (
            "derived",
            format!("SELECT * FROM {}{}", rep("(SELECT * FROM ", n), rep(")", n)),
        ),
        (
            "cte",
            format!("{}SELECT 1{}", rep("WITH x AS (", n), rep(") SELECT 1", n)),
        ),
        (
            "tvf args",
            format!("SELECT * FROM {}1{}", rep("json_each(", n), rep(")", n)),
        ),
        (
            "raise",
            format!(
                "CREATE TRIGGER x AFTER INSERT ON t BEGIN SELECT {}'m'{}; END",
                rep("RAISE(ABORT, ", n),
                rep(")", n)
            ),
        ),
        (
            "over partition",
            format!(
                "SELECT {}1{} FROM t",
                rep("max(a) OVER (PARTITION BY ", n),
                rep(")", n)
            ),
        ),
        (
            "filter",
            format!(
                "SELECT {}1{} FROM t",
                rep("max(a) FILTER (WHERE ", n),
                rep(")", n)
            ),
        ),
        (
            "upsert target",
            format!(
                "INSERT INTO t VALUES (1) ON CONFLICT ({}a{}) DO NOTHING",
                rep("(", n),
                rep(")", n)
            ),
        ),
        (
            "check",
            format!("CREATE TABLE n (a CHECK ({}1{}))", rep("(", n), rep(")", n)),
        ),
        (
            "default",
            format!(
                "CREATE TABLE n (a DEFAULT ({}1{}))",
                rep("(", n),
                rep(")", n)
            ),
        ),
        (
            "generated",
            format!("CREATE TABLE n (a AS ({}1{}))", rep("(", n), rep(")", n)),
        ),
        (
            "type mods",
            format!("SELECT CAST(1 AS INT({}1{}))", rep("(", n), rep(")", n)),
        ),
        (
            "vtab args",
            format!(
                "CREATE VIRTUAL TABLE x USING m({}a{})",
                rep("(", n),
                rep(")", n)
            ),
        ),
        (
            "trigger when",
            format!(
                "CREATE TRIGGER x AFTER INSERT ON t WHEN {}1{} BEGIN SELECT 1; END",
                rep("(", n),
                rep(")", n)
            ),
        ),
        (
            "set row",
            format!("UPDATE t SET (a) = {}1{}", rep("(", n), rep(")", n)),
        ),
        (
            "values rows",
            format!("VALUES ({}1{})", rep("(", n), rep(")", n)),
        ),
        (
            "in-subquery",
            format!(
                "SELECT 1 WHERE 1 IN {}1{}",
                rep("(SELECT 1 WHERE 1 IN (", n),
                rep("))", n)
            ),
        ),
        (
            "collate run",
            format!("SELECT a{} FROM t", rep(" COLLATE x", n)),
        ),
        (
            "not null run",
            format!("SELECT a{} FROM t", rep(" NOT NULL", n)),
        ),
        (
            "json arrows",
            format!("SELECT a{} FROM t", rep(" -> 'x'", n)),
        ),
        (
            "join chain",
            format!("SELECT * FROM t{}", rep(" JOIN t", n)),
        ),
        (
            "nested joins",
            format!("SELECT * FROM {}t{}", rep("(t JOIN ", n), rep(")", n)),
        ),
        ("compound", format!("SELECT 1{}", rep(" UNION SELECT 1", n))),
        (
            "window spec base",
            format!("SELECT max(a) OVER ({}) FROM t", rep("w ", 1)),
        ),
        (
            "trigger body many",
            format!(
                "CREATE TRIGGER x AFTER INSERT ON t BEGIN {} END",
                rep("DELETE FROM u; ", n)
            ),
        ),
        (
            "explain deep",
            format!("EXPLAIN SELECT {}1{}", rep("(", n), rep(")", n)),
        ),
        ("pragma", format!("PRAGMA x = {}1", rep("-", n))),
        (
            "case",
            format!("SELECT {}1{}", rep("CASE WHEN 1 THEN ", n), rep(" END", n)),
        ),
        (
            "cast",
            format!("SELECT {}1{}", rep("CAST(", n), rep(" AS INT)", n)),
        ),
        (
            "exists",
            format!("SELECT {}1{}", rep("EXISTS (SELECT ", n), rep(")", n)),
        ),
    ];
    for (name, sql) in shapes {
        for limits in [Limits::STRICT, Limits::EDITOR] {
            let s = sql.clone();
            let (ok, hit) = pool
                .run(move || {
                    let c = ctx(V354);
                    let p = parse_statement(&s, &c, ParseMode::Strict, limits);
                    (validate_strict(&p, &c).is_ok(), p.limits_hit)
                })
                .unwrap();
            println!("DEEP {name}: strict_ok={ok} limit={hit:?}");
        }
    }
}
