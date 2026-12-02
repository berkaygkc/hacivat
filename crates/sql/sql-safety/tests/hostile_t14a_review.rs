//! Throwaway hostile review test (M5 Task 14a). Not for commit.
//!
//! ## m5-t14b: adopted by Task 14b as the T14a review asked (rustfmt and two clippy fixes:
//! a collapsed `if let`, `.to_string()` for `.repeat(1)`; nothing else changed).

use sql_dialect::{DialectCtx, DialectId, PgWireFlavor, ServerVersion};
use sql_oracle_pg::tree::parse_tree;
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_syntax::{StmtKind, SyntaxKind as K, SyntaxNode};

struct R(u64);
impl R {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn n(&mut self, k: usize) -> usize {
        (self.next() % k as u64) as usize
    }
    fn p(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.n(xs.len())]
    }
}

fn rel(r: &mut R) -> String {
    r.pick(&[
        "t",
        "u",
        "v",
        "s.t",
        "public.u",
        "\"T\"",
        "\"t\"",
        "set",
        "current",
        "source",
        "target",
        "matched",
        "conflict",
        "nothing",
        "overriding",
        "old",
        "new",
        "\"old\"",
        "w1",
        "value",
        "by",
    ])
    .to_string()
}

fn atom(r: &mut R) -> String {
    r.pick(&[
        "1",
        "a",
        "b",
        "t.a",
        "x.a",
        "excluded.a",
        "old.a",
        "new.a",
        "(old).a",
        "\"old\".a",
        "OLD.a",
        "old",
        "new",
        "$1",
        "'x'",
        "true",
        "NULL",
        "s.a",
        "current",
        "f(old)",
    ])
    .to_string()
}

fn expr(r: &mut R, d: u32) -> String {
    if d == 0 || r.p(45) {
        return atom(r);
    }
    match r.n(14) {
        0 => format!("{} + {}", expr(r, d - 1), expr(r, d - 1)),
        1 => format!("{} AND {}", expr(r, d - 1), expr(r, d - 1)),
        2 => format!("({})", expr(r, d - 1)),
        3 => format!("({})", query(r, d - 1)),
        4 => format!("EXISTS ({})", query(r, d - 1)),
        5 => format!("ARRAY({})", query(r, d - 1)),
        6 => format!("{} IN ({})", expr(r, d - 1), query(r, d - 1)),
        7 => format!("f({})", expr(r, d - 1)),
        8 => format!("CASE WHEN {} THEN {} END", expr(r, d - 1), expr(r, d - 1)),
        9 => format!("{}::text", expr(r, d - 1)),
        10 => format!("ROW({}, {})", expr(r, d - 1), expr(r, d - 1)),
        // A writing CTE in an expression subquery (PG's analysis rejects it).
        11 => format!("(WITH w AS ({}) SELECT 1)", dml(r, d - 1)),
        12 => format!("{} IS DISTINCT FROM {}", expr(r, d - 1), expr(r, d - 1)),
        _ => format!("{} COLLATE \"C\"", expr(r, d - 1)),
    }
}

fn with_prefix(r: &mut R, d: u32) -> String {
    let mut s = String::from("WITH ");
    if r.p(15) {
        s.push_str("RECURSIVE ");
    }
    let n = 1 + r.n(2);
    for i in 0..n {
        if i > 0 {
            s.push_str(", ");
        }
        let mat = r.pick(&["", "MATERIALIZED ", "NOT MATERIALIZED "]);
        let body = if d > 0 && r.p(55) {
            dml(r, d - 1)
        } else {
            query(r, d.saturating_sub(1))
        };
        s.push_str(&format!("c{i} AS {mat}({body})"));
    }
    s.push(' ');
    s
}

fn from_item(r: &mut R, d: u32) -> String {
    if d == 0 {
        return rel(r);
    }
    match r.n(6) {
        0 | 1 => rel(r),
        2 => format!("({}) s", query(r, d - 1)),
        3 => format!("LATERAL ({}) s", query(r, d - 1)),
        4 => format!("{} JOIN {} ON {}", rel(r), rel(r), expr(r, d - 1)),
        _ => format!("{} AS q", rel(r)),
    }
}

fn query(r: &mut R, d: u32) -> String {
    let mut s = String::new();
    if d > 0 && r.p(30) {
        s.push_str(&with_prefix(r, d));
    }
    let core = match r.n(6) {
        0 => format!("VALUES ({}), ({})", expr(r, d), expr(r, d)),
        1 => format!("TABLE {}", rel(r)),
        2 if d > 0 => format!("({})", query(r, d - 1)),
        _ => {
            let mut c = format!("SELECT {}", expr(r, d));
            if r.p(60) {
                c.push_str(&format!(" FROM {}", from_item(r, d)));
            }
            if r.p(40) {
                c.push_str(&format!(" WHERE {}", expr(r, d)));
            }
            c
        }
    };
    s.push_str(&core);
    if d > 0 && r.p(20) {
        s.push_str(&format!(
            " {} {}",
            r.pick(&["UNION", "UNION ALL", "EXCEPT", "INTERSECT"]),
            query(r, d - 1)
        ));
    }
    if r.p(15) {
        s.push_str(r.pick(&[
            " FOR UPDATE",
            " FOR SHARE OF t NOWAIT",
            " FOR NO KEY UPDATE SKIP LOCKED",
            " FOR KEY SHARE",
        ]));
    }
    s
}

fn set_items(r: &mut R, d: u32) -> String {
    let n = 1 + r.n(2);
    let mut v = Vec::new();
    for _ in 0..n {
        v.push(match r.n(9) {
            0 => format!("a = {}", expr(r, d)),
            1 => "a = DEFAULT".into(),
            2 => format!("(a, b) = ({})", query(r, d)),
            3 => format!("(a, b) = ROW({}, DEFAULT)", expr(r, d)),
            4 => format!("(a, b) = ({}, DEFAULT)", expr(r, d)),
            5 => format!("a.f = {}", expr(r, d)),
            6 => format!("(a) = ({})", expr(r, d)),
            7 => "(a, b) = (SELECT 1, 2 FOR UPDATE)".into(),
            _ => format!("b = {}", expr(r, d)),
        });
    }
    v.join(", ")
}

fn returning(r: &mut R, d: u32) -> String {
    if r.p(40) {
        return String::new();
    }
    let with = if r.p(15) {
        "WITH (OLD AS o, NEW AS n) "
    } else {
        ""
    };
    let list = match r.n(8) {
        0 => "*".to_string(),
        1 => format!("{}, t.b AS c", expr(r, d)),
        2 => "old.*, new.*".into(),
        3 => "(SELECT old.a)".into(),
        4 => "o.a, n.*".into(),
        5 => "merge_action(), *".into(),
        6 => format!("({}) AS z", query(r, d)),
        _ => "old/**/./**/a".into(),
    };
    format!(" RETURNING {with}{list}")
}

fn where_(r: &mut R, d: u32) -> String {
    match r.n(4) {
        0 => String::new(),
        1 => " WHERE CURRENT OF cur".into(),
        2 => " WHERE current OF".into(),
        _ => format!(" WHERE {}", expr(r, d)),
    }
}

fn alias(r: &mut R) -> String {
    r.pick(&[
        "", " x", " AS x", " AS set", " set", " AS old", " old", " AS new",
    ])
    .to_string()
}

fn dml(r: &mut R, d: u32) -> String {
    let mut s = String::new();
    if r.p(25) {
        s.push_str(&with_prefix(r, d));
    }
    let body = match r.n(4) {
        0 => {
            let mut x = format!("INSERT INTO {}", rel(r));
            if r.p(30) {
                x.push_str(r.pick(&[" AS x", " AS old", " AS new"]));
            }
            let cols = r.p(40);
            if cols {
                x.push_str(" (a, b)");
            }
            if r.p(20) {
                x.push_str(r.pick(&[" OVERRIDING SYSTEM VALUE", " OVERRIDING USER VALUE"]));
            }
            let src = match r.n(9) {
                0 => format!(" VALUES ({}, DEFAULT), ({}, 2)", expr(r, d), expr(r, d)),
                1 => format!(" VALUES ({}) UNION SELECT 1", expr(r, d)),
                2 => format!(" {}", query(r, d)),
                3 => format!(" ({})", query(r, d)),
                4 => " DEFAULT VALUES".into(),
                5 => " SELECT * FROM u FOR UPDATE".into(),
                6 => format!(" TABLE {}", rel(r)),
                7 if d > 0 => format!(" WITH w AS ({}) SELECT * FROM w", dml(r, d - 1)),
                _ => " VALUES (1) ORDER BY 1".into(),
            };
            x.push_str(&src);
            if r.p(45) {
                let target = r.pick(&[
                    "",
                    " (a)",
                    " (a, (lower(b)) COLLATE \"C\", lower(c) COLLATE \"POSIX\")",
                    " ((a + 1))",
                    " (a COLLATE \"C\")",
                    " (a) WHERE b > 0",
                    " ON CONSTRAINT k",
                    " (lower(a) COLLATE \"C\" text_pattern_ops)",
                    " (f(a) OVER w)",
                    " ((SELECT 1))",
                    " (a.b)",
                ]);
                let action = if r.p(40) {
                    "DO NOTHING".to_string()
                } else {
                    let w = if r.p(30) {
                        format!(" WHERE {}", expr(r, d))
                    } else {
                        String::new()
                    };
                    format!("DO UPDATE SET {}{w}", set_items(r, d))
                };
                x.push_str(&format!(" ON CONFLICT{target} {action}"));
            }
            x.push_str(&returning(r, d));
            x
        }
        1 => {
            let only = r.pick(&["", "ONLY "]);
            let star = if r.p(20) { " *" } else { "" };
            let mut x = format!(
                "UPDATE {only}{}{star}{} SET {}",
                rel(r),
                alias(r),
                set_items(r, d)
            );
            if r.p(35) {
                x.push_str(&format!(" FROM {}", from_item(r, d)));
            }
            x.push_str(&where_(r, d));
            x.push_str(&returning(r, d));
            x
        }
        2 => {
            let only = r.pick(&["", "ONLY "]);
            let star = if r.p(20) { " *" } else { "" };
            let mut x = format!("DELETE FROM {only}{}{star}{}", rel(r), alias(r));
            if r.p(35) {
                x.push_str(&format!(" USING {}", from_item(r, d)));
            }
            x.push_str(&where_(r, d));
            x.push_str(&returning(r, d));
            x
        }
        _ => {
            let only = r.pick(&["", "ONLY "]);
            let mut x = format!(
                "MERGE INTO {only}{}{} USING {} ON {}",
                rel(r),
                alias(r),
                from_item(r, d),
                expr(r, d)
            );
            let n = 1 + r.n(3);
            for _ in 0..n {
                let head = r.pick(&[
                    "WHEN MATCHED",
                    "WHEN NOT MATCHED",
                    "WHEN NOT MATCHED BY TARGET",
                    "WHEN NOT MATCHED BY SOURCE",
                    "WHEN MATCHED BY SOURCE",
                ]);
                let cond = if r.p(40) {
                    format!(" AND {}", expr(r, d))
                } else {
                    String::new()
                };
                let action = match r.n(8) {
                    0 => "DELETE".to_string(),
                    1 => "DO NOTHING".into(),
                    2 => format!("UPDATE SET {}", set_items(r, d)),
                    3 => format!("INSERT VALUES ({}, DEFAULT)", expr(r, d)),
                    4 => format!(
                        "INSERT (a, b) OVERRIDING USER VALUE VALUES ({}, 1)",
                        expr(r, d)
                    ),
                    5 => "INSERT DEFAULT VALUES".into(),
                    6 => "INSERT (a) SELECT 1".into(),
                    _ => "INSERT (a) VALUES ((SELECT 1))".into(),
                };
                x.push_str(&format!(" {head}{cond} THEN {action}"));
            }
            x.push_str(&returning(r, d));
            x
        }
    };
    s.push_str(&body);
    s
}

/// Random separators (comments, newlines) and keyword case, outside quotes.
fn mangle(r: &mut R, s: &str) -> String {
    let mut out = String::new();
    let mut in_q: Option<char> = None;
    for ch in s.chars() {
        match in_q {
            Some(q) => {
                out.push(ch);
                if ch == q {
                    in_q = None;
                }
            }
            None => {
                if ch == '\'' || ch == '"' {
                    in_q = Some(ch);
                    out.push(ch);
                } else if ch == ' ' {
                    out.push_str(r.pick(&[
                        " ",
                        " ",
                        " ",
                        "  ",
                        "\n",
                        "\t",
                        "/* c */",
                        " /* a /* b */ c */ ",
                        "--x\n",
                    ]));
                } else if ch.is_ascii_alphabetic() && r.p(20) {
                    if ch.is_ascii_lowercase() {
                        out.push(ch.to_ascii_uppercase());
                    } else {
                        out.push(ch.to_ascii_lowercase());
                    }
                } else {
                    out.push(ch);
                }
            }
        }
    }
    out
}

fn name_of(tok: &str) -> String {
    if let Some(q) = tok.strip_prefix('"') {
        q.trim_end_matches('"').replace("\"\"", "\"")
    } else if tok.starts_with("U&") || tok.starts_with("u&") {
        "?".into()
    } else {
        tok.to_ascii_lowercase()
    }
}

fn kind_name(k: K) -> Option<&'static str> {
    Some(match k {
        K::INSERT_STMT => "InsertStmt",
        K::UPDATE_STMT => "UpdateStmt",
        K::DELETE_STMT => "DeleteStmt",
        K::MERGE_STMT => "MergeStmt",
        _ => return None,
    })
}

/// The target relation name of a DML node of our tree.
fn our_target(n: &SyntaxNode) -> String {
    for c in n.children() {
        let q = match c.kind() {
            K::QUALIFIED_NAME => Some(c.clone()),
            K::TABLE_REF => c.children().find(|x| x.kind() == K::QUALIFIED_NAME),
            _ => None,
        };
        if let Some(q) = q {
            let last = q.children().filter(|x| x.kind() == K::NAME_REF).last();
            return last
                .and_then(|nr| {
                    nr.children_with_tokens()
                        .filter_map(|t| t.into_token())
                        .find(|t| !t.kind().is_trivia())
                        .map(|t| name_of(t.text()))
                })
                .unwrap_or_else(|| "<none>".into());
        }
    }
    "<none>".into()
}

struct Ours {
    kind: StmtKind,
    dml: Vec<(&'static str, String)>,
    /// DML nodes PG's analysis rejects (not the root, not a CTE body of the root's WITH).
    nested_dml: Vec<String>,
    /// `old`/`new` first parts in a RETURNING list (unknown version must flag).
    old_new_in_returning: bool,
    gate_violations: Vec<&'static str>,
}

fn ours(sql: &str, ctx: DialectCtx) -> Option<Ours> {
    let p = parse_statement(sql, &ctx, ParseMode::Strict, Limits::STRICT);
    let kind = validate_strict(&p, &ctx).ok()?;
    let root = SyntaxNode::new_root(p.green.clone());
    let stmt = root.children().next()?;
    let mut dml = Vec::new();
    let mut nested = Vec::new();
    let mut gates = Vec::new();
    let mut old_new = false;
    let v = ctx.version.map(|v| v.major);
    for n in root.descendants() {
        if let Some(k) = kind_name(n.kind()) {
            dml.push((k, our_target(&n)));
            let top = n == stmt
                || (n.parent().is_some_and(|c| c.kind() == K::COMMON_TABLE_EXPR)
                    && n.parent().and_then(|c| c.parent()).is_some_and(|w| {
                        w.kind() == K::WITH_CLAUSE && w.parent().as_ref() == Some(&stmt)
                    }));
            if !top {
                nested.push(format!("{k} in {:?}", n.parent().map(|p| p.kind())));
            }
            if n.kind() == K::MERGE_STMT {
                if v.is_some_and(|v| v < 15) {
                    gates.push("MERGE<15");
                }
                if v.is_some_and(|v| v < 17) {
                    if n != stmt {
                        gates.push("MERGE body<17");
                    }
                    if n.children().any(|c| c.kind() == K::RETURNING_CLAUSE) {
                        gates.push("MERGE RETURNING<17");
                    }
                    for w in n.children().filter(|c| c.kind() == K::MERGE_WHEN) {
                        if w.children_with_tokens()
                            .filter_map(|t| t.into_token())
                            .any(|t| t.text().eq_ignore_ascii_case("BY"))
                        {
                            gates.push("BY SOURCE/TARGET<17");
                        }
                    }
                }
            }
        }
        if n.kind() == K::RETURNING_WITH && v.is_some_and(|v| v < 18) {
            gates.push("RETURNING WITH<18");
        }
        if n.kind() == K::QUALIFIED_NAME
            && n.ancestors().any(|a| a.kind() == K::RETURNING_CLAUSE)
            && let Some(first) = n
                .children()
                .find(|x| x.kind() == K::NAME_REF)
                .and_then(|nr| {
                    nr.children_with_tokens()
                        .filter_map(|t| t.into_token())
                        .find(|t| !t.kind().is_trivia())
                })
        {
            let nm = name_of(first.text());
            if nm == "old" || nm == "new" {
                old_new = true;
            }
        }
    }
    dml.sort();
    Some(Ours {
        kind,
        dml,
        nested_dml: nested,
        old_new_in_returning: old_new,
        gate_violations: gates,
    })
}

fn theirs(sql: &str) -> Option<(&'static str, Vec<(&'static str, String)>)> {
    let tree = parse_tree(sql).ok()?;
    let text = format!("{tree:?}");
    let first = text.find("stmt: Some(Node { node: Some(")?;
    let rest = &text[first + "stmt: Some(Node { node: Some(".len()..];
    let top = match &rest[..rest.find('(')?] {
        "SelectStmt" => "SelectStmt",
        "InsertStmt" => "InsertStmt",
        "UpdateStmt" => "UpdateStmt",
        "DeleteStmt" => "DeleteStmt",
        "MergeStmt" => "MergeStmt",
        _ => "other",
    };
    let mut dml = Vec::new();
    for k in ["InsertStmt", "UpdateStmt", "DeleteStmt", "MergeStmt"] {
        let pat = format!("{k}({k} {{");
        for (at, m) in text.match_indices(&pat) {
            let after = &text[at + m.len()..];
            let rn = after.find("relname: \"").map(|i| {
                let s = &after[i + 10..];
                s[..s.find('"').unwrap()].to_string()
            });
            dml.push((k, rn.unwrap_or_else(|| "<none>".into())));
        }
    }
    dml.sort();
    Some((top, dml))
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

fn pg(v: Option<u16>) -> DialectCtx {
    DialectCtx::new(DialectId::Postgres, v.map(|m| ServerVersion::new(m, 0, 0)))
}

fn top(r: &mut R, d: u32) -> String {
    match r.n(4) {
        0 => query(r, d),
        1 => format!("{}SELECT * FROM c0", with_prefix(r, d)),
        _ => dml(r, d),
    }
}

#[test]
fn hostile_dml_fuzz_vs_libpg_query() {
    let n: usize = std::env::var("HOSTILE_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(6000);
    let seed: u64 = std::env::var("HOSTILE_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x14a);
    let texts: Vec<String> = {
        let mut r = R(seed);
        (0..n)
            .map(|_| {
                let t = top(&mut r, 3);
                if r.p(50) { mangle(&mut r, &t) } else { t }
            })
            .collect()
    };
    // Our side on a big stack.
    let results = sql_text::stack::spawn_big_stack("hostile".into(), move || {
        let mut out = Vec::new();
        for t in texts {
            let mut per = Vec::new();
            for v in [None, Some(14), Some(15), Some(17), Some(18)] {
                per.push((v, ours(&t, pg(v))));
            }
            let wire = DialectCtx::new(DialectId::PgWire(PgWireFlavor::Other), None);
            let w = ours(&t, wire);
            out.push((t, per, w.map(|o| o.old_new_in_returning)));
        }
        out
    })
    .unwrap()
    .join()
    .unwrap();

    let mut findings: Vec<String> = Vec::new();
    let mut accepted = [0usize; 5];
    let mut dml_seen = 0usize;
    for (t, per, wire) in &results {
        if wire == &Some(true) {
            findings.push(format!("PG-wire accepts old/new in RETURNING: {t:?}"));
        }
        for (i, (v, o)) in per.iter().enumerate() {
            let Some(o) = o else { continue };
            accepted[i] += 1;
            if !o.gate_violations.is_empty() {
                findings.push(format!("gate {:?} at {v:?}: {t:?}", o.gate_violations));
            }
            if v.is_none() && o.old_new_in_returning {
                findings.push(format!(
                    "unknown version accepts old/new in RETURNING: {t:?}"
                ));
            }
            if !o.nested_dml.is_empty() && o.kind != StmtKind::Insert {
                findings.push(format!(
                    "nested DML accepted ({:?}, top {:?}) at {v:?}: {t:?}",
                    o.nested_dml, o.kind
                ));
            }
            // libpg_query is PG 18: compare at unknown and 18.
            if v.is_none() || *v == Some(18) {
                dml_seen += o.dml.len();
                match theirs(t) {
                    None => findings.push(format!(
                        "libpg_query rejects, Strict accepts at {v:?}: {t:?}"
                    )),
                    Some((k, d)) => {
                        if k != node_of(o.kind) {
                            findings.push(format!("kind {:?} vs {k} at {v:?}: {t:?}", o.kind));
                        }
                        if d != o.dml {
                            findings.push(format!("dml {:?} vs {d:?} at {v:?}: {t:?}", o.dml));
                        }
                    }
                }
            }
        }
    }
    println!("HOSTILE n={n} accepted(None,14,15,17,18)={accepted:?} dml_nodes={dml_seen}");
    findings.sort();
    findings.dedup();
    for f in findings.iter().take(60) {
        println!("FINDING {f}");
    }
    assert!(findings.is_empty(), "{} findings", findings.len());
}

/// Targeted probes: print our verdict at unknown/17/18 and libpg_query's.
#[test]
fn hostile_targeted() {
    let cases: Vec<&'static str> = vec![
        "INSERT INTO t WITH d AS (DELETE FROM u RETURNING *) SELECT * FROM d",
        "(WITH d AS (DELETE FROM u RETURNING *) SELECT * FROM d)",
        "SELECT * FROM t WHERE EXISTS (WITH d AS (DELETE FROM u RETURNING *) SELECT 1)",
        "WITH a AS (WITH b AS (DELETE FROM u RETURNING *) SELECT * FROM b) SELECT * FROM a",
        "WITH a AS (INSERT INTO t WITH b AS (DELETE FROM u RETURNING *) SELECT * FROM b RETURNING *) SELECT * FROM a",
        "WITH a AS (WITH b AS (SELECT 1) DELETE FROM u RETURNING *) SELECT * FROM a",
        "SELECT 1 UNION (WITH d AS (DELETE FROM u RETURNING *) SELECT 1)",
        "WITH d AS (DELETE FROM u RETURNING *) SELECT 1 UNION SELECT 2",
        "VALUES ((WITH d AS (DELETE FROM u RETURNING *) SELECT 1))",
        "UPDATE t SET a = 1 FROM old WHERE old.id = t.id RETURNING old.a",
        "UPDATE t AS old SET a = 1 RETURNING old.a",
        "DELETE FROM t old RETURNING old.a",
        "UPDATE t SET a = 1 RETURNING (old).a",
        "UPDATE t SET a = 1 RETURNING row_to_json(new)",
        "UPDATE t SET a = 1 RETURNING old/**/.a",
        "UPDATE t SET a = 1 RETURNING U&\"old\".a",
        "UPDATE t SET a = 1 RETURNING \"OLD\".a",
        "UPDATE t SET a = 1 RETURNING (SELECT x FROM new)",
        "UPDATE t SET a = 1 RETURNING EXISTS (SELECT 1 FROM u WHERE u.a = old.a)",
        "UPDATE t SET a = 1 RETURNING ARRAY[old.a]",
        "UPDATE t SET a = 1 RETURNING old.a::int",
        "UPDATE t SET a = 1 RETURNING a COLLATE old",
        "UPDATE t SET a = 1 RETURNING CASE WHEN old.a THEN 1 END",
        "UPDATE t SET a = 1 RETURNING old . a",
        "UPDATE t SET a = 1 RETURNING (old.*)",
        "UPDATE t SET a = 1 RETURNING f(VARIADIC old.a)",
        "UPDATE t SET a = 1 RETURNING old[1]",
        "UPDATE t SET a = 1 RETURNING (new).*",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE RETURNING merge_action(), old.*",
        "WITH x AS (UPDATE t SET a = 1 RETURNING old.a) SELECT * FROM x",
        "INSERT INTO t VALUES (1) RETURNING new.a",
        "INSERT INTO old VALUES (1) RETURNING old.a",
        "INSERT INTO t AS old VALUES (1) ON CONFLICT (a) DO UPDATE SET b = old.b RETURNING old.b",
        "UPDATE t SET a = 1 WHERE current OF cur",
        "DELETE FROM t WHERE CURRENT OF \"cur\"",
        "DELETE FROM t WHERE CURRENT OF cur RETURNING *",
        "UPDATE t set SET a = 1",
        "UPDATE t SET SET = 1",
        "UPDATE t AS set SET a = 1",
        "DELETE FROM t USING USING",
        "DELETE FROM t using WHERE a",
        "INSERT INTO t (a) OVERRIDING SYSTEM VALUE DEFAULT VALUES",
        "INSERT INTO t OVERRIDING USER VALUE VALUES (1)",
        "INSERT INTO t (VALUES (1))",
        "INSERT INTO t (TABLE u)",
        "INSERT INTO t ((SELECT 1))",
        "INSERT INTO t (WITH x AS (SELECT 1) SELECT * FROM x)",
        "INSERT INTO t (a) (SELECT 1)",
        "INSERT INTO t VALUES (1) FOR UPDATE",
        "INSERT INTO t SELECT 1 FOR UPDATE",
        "INSERT INTO t VALUES (1) ON CONFLICT (a) DO NOTHING ON CONFLICT DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a COLLATE \"C\" COLLATE \"POSIX\") DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT ((a) COLLATE \"C\") DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (t.a) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (s.f(a)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (count(*)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (f(a ORDER BY b)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (f(DISTINCT a)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (coalesce(a, b)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (CAST(a AS int)) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (current_date) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a, ) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT (a) WHERE (SELECT true) DO NOTHING",
        "INSERT INTO t VALUES (1) ON CONFLICT DO UPDATE SET (a, b) = (SELECT 1, 2) RETURNING *",
        "INSERT INTO t VALUES (1) ON CONFLICT DO UPDATE SET (a, b) = ROW(1, 2)",
        "INSERT INTO t VALUES (1) ON CONFLICT DO UPDATE SET (a) = ROW(1)",
        "INSERT INTO t VALUES (1) ON CONFLICT DO UPDATE SET (a, b) = (DEFAULT, 1)",
        "INSERT INTO t VALUES (1) ON CONFLICT DO UPDATE SET (a, b) = DEFAULT",
        "UPDATE t SET (a, b) = (SELECT 1, 2 FROM u FOR UPDATE)",
        "UPDATE t SET (a, b) = (SELECT 1 UNION SELECT 2)",
        "UPDATE t SET (a) = (SELECT 1)",
        "UPDATE t SET (a) = 1",
        "UPDATE t SET (a, b) = ((SELECT 1, 2))",
        "UPDATE t SET a.b.c = 1",
        "UPDATE t SET \"a\".b = 1",
        "UPDATE ONLY t * SET a = 1",
        "UPDATE ONLY (t) SET a = 1",
        "UPDATE t * AS x SET a = 1",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED BY SOURCE THEN INSERT VALUES (1)",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED BY TARGET THEN DELETE",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN INSERT DEFAULT VALUES",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN INSERT (a) OVERRIDING SYSTEM VALUE DEFAULT VALUES",
        "MERGE INTO t USING (WITH d AS (DELETE FROM u RETURNING *) SELECT * FROM d) s ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t USING s ON EXISTS (WITH d AS (DELETE FROM u RETURNING *) SELECT 1) WHEN MATCHED THEN DELETE",
        "MERGE INTO t USING s ON true WHEN MATCHED AND (SELECT true) THEN UPDATE SET a = (SELECT 1)",
        "WITH m AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE RETURNING *) SELECT * FROM m",
        "WITH m AS (MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE) SELECT 1",
        "WITH c AS (SELECT 1) MERGE INTO t USING c ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t * USING s ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t USING s ON true",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE WHEN MATCHED THEN DELETE",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN INSERT VALUES (DEFAULT)",
        "MERGE INTO t USING s ON true WHEN NOT MATCHED THEN INSERT (a) VALUES ()",
        "MERGE INTO t AS merge USING s ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t when USING s ON true WHEN MATCHED THEN DELETE",
        "MERGE INTO t USING s AS when ON true WHEN MATCHED THEN DELETE",
        "INSERT INTO t AS returning VALUES (1)",
        "DELETE FROM t AS returning",
        "DELETE FROM t returning RETURNING *",
        "UPDATE t returning SET a = 1",
        "INSERT INTO t VALUES (1) RETURNING",
        "INSERT INTO t VALUES (1) RETURNING *, ",
        "INSERT INTO t DEFAULT VALUES ON CONFLICT DO NOTHING",
        "INSERT INTO t DEFAULT VALUES RETURNING *",
    ];
    let res = sql_text::stack::spawn_big_stack("targeted".into(), move || {
        cases
            .into_iter()
            .map(|c| {
                let a = ours(c, pg(None)).map(|o| (o.kind, o.nested_dml.len()));
                let b = ours(c, pg(Some(17))).map(|o| (o.kind, o.nested_dml.len()));
                let d = ours(c, pg(Some(18))).map(|o| (o.kind, o.nested_dml.len()));
                (c, a, b, d)
            })
            .collect::<Vec<_>>()
    })
    .unwrap()
    .join()
    .unwrap();
    for (c, a, b, d) in res {
        let t = theirs(c).map(|x| x.0);
        println!("CASE {c:?}\n   unknown={a:?} 17={b:?} 18={d:?} libpg={t:?}");
    }
}

#[test]
fn hostile_deep_dml_shapes() {
    let n = 10_000;
    let shapes: Vec<(&str, String)> = vec![
        (
            "insert-source-with",
            format!("{}SELECT 1", "INSERT INTO t WITH a AS (".repeat(n)),
        ),
        (
            "update-multi-set",
            format!(
                "UPDATE t SET {}1",
                "(a) = (SELECT 1 FROM t WHERE EXISTS (UPDATE".to_string() + &"(a) = (".repeat(n)
            ),
        ),
        (
            "delete-using-paren",
            format!("DELETE FROM t USING {}u", "(".repeat(n)),
        ),
        (
            "insert-paren-source",
            format!("INSERT INTO t {}SELECT 1", "(".repeat(n)),
        ),
        (
            "returning-paren",
            format!("UPDATE t SET a = 1 RETURNING {}1", "(".repeat(n)),
        ),
        (
            "conflict-where",
            format!(
                "INSERT INTO t VALUES (1) ON CONFLICT (a) WHERE {}1",
                "(".repeat(n)
            ),
        ),
        (
            "conflict-calls",
            format!("INSERT INTO t VALUES (1) ON CONFLICT ({}a", "f(".repeat(n)),
        ),
        (
            "merge-using-paren",
            format!("MERGE INTO t USING {}s", "(".repeat(n)),
        ),
        (
            "merge-when-chain",
            format!(
                "MERGE INTO t USING s ON true {}",
                "WHEN MATCHED AND (".repeat(n)
            ),
        ),
        (
            "cte-dml-chain",
            format!(
                "{}SELECT 1",
                "WITH a AS (DELETE FROM t WHERE EXISTS (".repeat(n)
            ),
        ),
        (
            "values-row-cte",
            format!("WITH a AS (INSERT INTO t VALUES {}1", "(".repeat(n)),
        ),
    ];
    for (what, text) in shapes {
        for v in [None, Some(18)] {
            let t = text.clone();
            let ok = sql_text::stack::spawn_big_stack("deep".into(), move || {
                let p = parse_statement(&t, &pg(v), ParseMode::Tolerant, Limits::EDITOR);
                let lim = format!("{:?}", p.limits_hit);
                let s = parse_statement(&t, &pg(v), ParseMode::Strict, Limits::STRICT);
                (lim, validate_strict(&s, &pg(v)).is_ok())
            })
            .unwrap()
            .join()
            .unwrap();
            println!(
                "DEEP {what} {v:?}: tolerant limits_hit={} strict_ok={}",
                ok.0, ok.1
            );
            assert!(!ok.1, "{what}");
        }
    }
}
