//! M5 Task 16: MySQL/MariaDB compound statements (the bodies of `CREATE PROCEDURE|FUNCTION|
//! TRIGGER|EVENT` and MariaDB's `BEGIN NOT ATOMIC`): every inner statement is a child statement
//! node (the classifier sees what a body does, Task 26), the `DELIMITER` interplay matches
//! `sql-split`, and the nesting stays within the parser stack (R-M5-25, R-M5-64, R-M5-65).
//! Goldens `tests/golden/mysql/compound/*.txt`; every verdict Inferred until Task 20.

#[path = "support/core.rs"]
mod core;
#[path = "support/mysql_stmt.rs"]
mod mysql_stmt;

use core::*;
use mysql_stmt::*;
use sql_dialect::ClientFlavor;
use sql_parser::limits::{STACK_BUDGET, last_parse_stack};
use sql_parser::mysql_hints::optimizer_hints;
use sql_parser::pool::{PARSER_STACK_BYTES, ParsePool};
use sql_parser::{LimitKind, Limits, ParseMode, parse_statement, validate_strict};
use sql_split::SplitMode;
use sql_syntax::{StmtKind as S, SyntaxKind as K, SyntaxNode};

/// The address of a local in the caller's frame (the stack grows down on every target).
#[inline(always)]
fn stack_here() -> usize {
    let x = 0u8;
    std::hint::black_box(&raw const x).addr()
}

#[test]
fn mysql_compound_goldens_match_their_trees() {
    check_goldens("compound", 10);
}

/// The statement kinds `Stmt` names that only a stored program holds, and the dispatched ones.
fn is_statement_node(k: K) -> bool {
    S::ALL.iter().any(|s| s.node_kind() == k)
        || matches!(
            k,
            K::IF_STMT
                | K::CASE_STMT
                | K::LOOP_STMT
                | K::WHILE_STMT
                | K::REPEAT_STMT
                | K::LEAVE_STMT
                | K::ITERATE_STMT
                | K::RETURN_STMT
                | K::DECLARE_STMT
                | K::DECLARE_HANDLER_STMT
                | K::OPEN_STMT
                | K::FETCH_CURSOR_STMT
                | K::CLOSE_CURSOR_STMT
                | K::SIGNAL_STMT
                | K::GET_DIAGNOSTICS_STMT
                | K::COMPOUND_STMT
        )
}

/// The plan's case: a procedure under a client `DELIMITER`, split by `sql-split` as the mysql
/// client would, is one statement whose body holds its statements inline as child nodes; the
/// same procedure without `DELIMITER` splits the same (the splitter tracks the blocks).
#[test]
fn procedure_body_under_delimiter_parses_inline() {
    let body = "CREATE PROCEDURE p(IN x INT)\nBEGIN\n  DECLARE n INT DEFAULT 0;\n  SELECT COUNT(*) INTO n FROM t WHERE a = x;\n  IF n > 0 THEN\n    UPDATE t SET b = b + 1 WHERE a = x;\n  END IF;\nEND";
    let with_delimiter = format!("DELIMITER //\n{body}//\nDELIMITER ;\nSELECT 1;\n");
    let without = format!("{body};\nSELECT 1;\n");
    for script in [with_delimiter, without] {
        let split = sql_split::split_from(
            &script,
            &mysql(),
            ClientFlavor::MySqlCli,
            SplitMode::Execution,
            &Default::default(),
        );
        let statements: Vec<&str> = split.statements().map(|s| &script[s.strict]).collect();
        assert_eq!(statements.len(), 2, "{script}: {statements:?}");
        let text = statements[0];
        assert!(text.ends_with("END"), "{text:?}");
        accepts(text, S::CreateProcedure);
        let n = stmt(text, mysql());
        let body = find(&n, K::ROUTINE_BODY).unwrap();
        let block = body.first_child().unwrap();
        assert_eq!(block.kind(), K::COMPOUND_STMT);
        let inner: Vec<K> = block.children().map(|c| c.kind()).collect();
        assert_eq!(inner, [K::DECLARE_STMT, K::SELECT_STMT, K::IF_STMT]);
        let if_stmt = block.children().nth(2).unwrap();
        assert!(if_stmt.children().any(|c| c.kind() == K::UPDATE_STMT));
        // `INTO n`: a local variable.
        let into = find(&block, K::INTO_VARS).unwrap();
        assert!(find(&into, K::NAME_REF).is_some());
    }
}

/// Every statement a body holds is a statement node, at every depth: no `INSERT`, `UPDATE`,
/// `DELETE`, `CALL`, `DROP`, … is a token run of another node.
#[test]
fn every_inner_statement_is_a_child_statement_node() {
    let text = "CREATE PROCEDURE p() BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN ROLLBACK; INSERT INTO err VALUES (1); END; IF 1 THEN CASE WHEN 2 THEN LOOP WHILE 3 DO REPEAT DELETE FROM a; UNTIL 1 END REPEAT; END WHILE; CALL q(); END LOOP; ELSE DROP TABLE b; END CASE; ELSEIF 4 THEN TRUNCATE c; ELSE LOCK TABLES d READ; END IF; END";
    let p = tolerant(text, mysql());
    // `LOCK TABLES` is not allowed in a body: the only error.
    assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
    let r = root(&p);
    let mut heads: Vec<String> = Vec::new();
    for n in r.descendants() {
        if matches!(
            n.kind(),
            K::INSERT_STMT
                | K::DELETE_STMT
                | K::CALL_STMT
                | K::DROP_STMT
                | K::TRUNCATE_STMT
                | K::ROLLBACK_STMT
        ) {
            heads.push(n.first_token().unwrap().text().to_ascii_uppercase());
        }
    }
    heads.sort();
    assert_eq!(
        heads,
        ["CALL", "DELETE", "DROP", "INSERT", "ROLLBACK", "TRUNCATE"]
    );
    // Every DML/DDL keyword token sits directly in its own statement node.
    for t in r.descendants_with_tokens().filter_map(|e| e.into_token()) {
        let w = t.text().to_ascii_uppercase();
        if ["INSERT", "DELETE", "CALL", "DROP", "TRUNCATE"].contains(&w.as_str()) {
            let parent = t.parent().unwrap();
            assert!(
                is_statement_node(parent.kind()),
                "{w} in {:?}",
                parent.kind()
            );
        }
    }
    // A body's statements and every block's are statement nodes with their `;` in the block.
    for block in r
        .descendants()
        .filter(|n| matches!(n.kind(), K::COMPOUND_STMT | K::IF_STMT | K::LOOP_STMT))
    {
        for c in block.children() {
            if c.kind() == K::ERROR {
                continue;
            }
            assert!(
                is_statement_node(c.kind())
                    || matches!(
                        c.kind(),
                        K::ELSE_IF_BRANCH | K::ELSE_BRANCH | K::BLOCK_LABEL | K::NAME_REF
                    )
                    || c.kind().is_category()
                    || matches!(c.kind(), K::LITERAL | K::BIN_EXPR | K::COLUMN_REF),
                "{:?} in {:?}",
                c.kind(),
                block.kind()
            );
        }
    }
}

/// Optimizer hints stay readable in DDL and bodies (`mysql_hints` works where MySQL allows
/// hints: the queries of `CREATE TABLE … SELECT`, `CREATE VIEW`, `INSERT … SELECT` and every
/// body statement).
#[test]
fn hints_stay_readable_in_ddl_and_bodies() {
    for (text, keyword) in [
        (
            "CREATE TABLE t AS SELECT /*+ SET_VAR(sort_buffer_size = 16M) */ * FROM u",
            "SELECT",
        ),
        (
            "CREATE VIEW v AS SELECT /*+ MAX_EXECUTION_TIME(1000) */ 1",
            "SELECT",
        ),
        (
            "CREATE PROCEDURE p() BEGIN UPDATE /*+ SET_VAR(foreign_key_checks = OFF) */ t SET a = 1; END",
            "UPDATE",
        ),
        (
            "CREATE TRIGGER tr AFTER INSERT ON t FOR EACH ROW DELETE /*+ NO_BNL() */ FROM u",
            "DELETE",
        ),
        (
            "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO INSERT /*+ SET_VAR(unique_checks = 0) */ INTO t VALUES (1)",
            "INSERT",
        ),
    ] {
        accepts_in(text, mysql(), kind_of(text));
        let r = root(&tolerant(text, mysql()));
        let hints = optimizer_hints(&r);
        assert_eq!(hints.len(), 1, "{text}");
        assert_eq!(
            hints[0]
                .keyword
                .as_ref()
                .map(|k| k.text().to_ascii_uppercase()),
            Some(keyword.to_string()),
            "{text}"
        );
    }
}

fn kind_of(text: &str) -> S {
    tolerant(text, mysql()).stmt_kinds[0]
}

/// The `DELIMITER` interplay: a client command never reaches the parser (the splitter takes it);
/// left in a statement it is not a statement (an error, Strict rejects); a second statement
/// after the body is never part of it.
#[test]
fn delimiter_text_never_passes_strict() {
    for text in [
        "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; END",
        "CREATE PROCEDURE p() BEGIN SELECT 1; END//",
        "CREATE PROCEDURE p() BEGIN DELIMITER ; END",
        "CREATE PROCEDURE p() BEGIN SELECT 1; END; SELECT 2",
        "CREATE PROCEDURE p() BEGIN SELECT 1; END$$",
    ] {
        // An unknown head (`DELIMITER`) is an `UNKNOWN_STMT` without an error: Strict rejects.
        let st = strict(text, mysql());
        assert!(validate_strict(&st, &mysql()).is_err(), "{text}");
        assert_lossless(&tolerant(text, mysql()), text);
    }
    // Under `DELIMITER $$`, two statements in one unit are two statements to the parser.
    let script = "DELIMITER $$\nSELECT 1; SELECT 2$$\n";
    let split = sql_split::split_from(
        script,
        &mysql(),
        ClientFlavor::MySqlCli,
        SplitMode::Editor,
        &Default::default(),
    );
    let s = split.statements().next().unwrap();
    let text = &script[s.strict];
    let st = strict(text, mysql());
    assert!(validate_strict(&st, &mysql()).is_err(), "{text}");
}

/// MariaDB's `BEGIN NOT ATOMIC … END` is `Compound`; on MySQL it is an error; a plain `BEGIN` is a
/// transaction (`Begin`), never a block.
#[test]
fn begin_is_a_transaction_or_a_mariadb_block() {
    accepts_in("BEGIN NOT ATOMIC SELECT 1; END", mariadb(), S::Compound);
    rejects_in("BEGIN NOT ATOMIC SELECT 1; END", mysql());
    accepts("BEGIN", S::Begin);
    accepts("BEGIN WORK", S::Begin);
    let p = tolerant("BEGIN; SELECT 1; END", mysql());
    assert_eq!(p.stmt_kinds[0], S::Begin);
    // `RETURN` belongs to a function only.
    rejects("BEGIN NOT ATOMIC RETURN 1; END");
    accepts(
        "CREATE FUNCTION f() RETURNS INT BEGIN RETURN 1; END",
        S::CreateFunction,
    );
}

/// Functions and triggers hold no transaction control, no statement that commits implicitly
/// and no dynamic SQL; no body holds a routine's creation, `USE`, `LOCK|UNLOCK TABLES` or
/// `LOAD DATA` (the server's parser refuses them).
#[test]
fn bodies_refuse_what_the_server_refuses() {
    for inner in [
        "COMMIT",
        "START TRANSACTION",
        "CREATE TABLE x (a INT)",
        "DROP TABLE x",
        "PREPARE s FROM 'x'",
        "TRUNCATE x",
    ] {
        rejects(&format!(
            "CREATE FUNCTION f() RETURNS INT BEGIN {inner}; RETURN 1; END"
        ));
        rejects(&format!(
            "CREATE TRIGGER g BEFORE INSERT ON t FOR EACH ROW BEGIN {inner}; END"
        ));
        accepts(
            &format!("CREATE PROCEDURE p() BEGIN {inner}; END"),
            S::CreateProcedure,
        );
    }
    for inner in [
        "USE db",
        "LOCK TABLES t READ",
        "UNLOCK TABLES",
        "LOAD DATA INFILE 'x' INTO TABLE t",
        "CREATE PROCEDURE q() SELECT 1",
        "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO SELECT 1",
    ] {
        rejects(&format!("CREATE PROCEDURE p() BEGIN {inner}; END"));
    }
}

/// A deterministic grammar-aware fuzz of stored-program bodies (a fixed-seed xorshift; no fuzz
/// runner): every text parses losslessly; whatever Strict accepts is one statement of its head's
/// kind with no `;` outside a block, no executable comment, and every statement word of the text
/// in a statement node of its own.
#[test]
fn fuzzed_bodies_keep_strict_honest() {
    const HEADS: &[&str] = &[
        "CREATE PROCEDURE p() ",
        "CREATE FUNCTION f() RETURNS INT ",
        "CREATE TRIGGER g BEFORE INSERT ON t FOR EACH ROW ",
        "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO ",
        "BEGIN NOT ATOMIC ",
    ];
    const PIECES: &[&str] = &[
        "BEGIN ",
        "END ",
        "END IF ",
        "END LOOP ",
        "END WHILE ",
        "END REPEAT ",
        "END CASE ",
        "IF 1 THEN ",
        "ELSEIF 2 THEN ",
        "ELSE ",
        "CASE WHEN 1 THEN ",
        "WHEN 2 THEN ",
        "LOOP ",
        "WHILE a DO ",
        "REPEAT ",
        "UNTIL a ",
        "l: ",
        "LEAVE l",
        "ITERATE l",
        "RETURN 1",
        "DECLARE a INT",
        "DECLARE c CURSOR FOR SELECT 1",
        "DECLARE CONTINUE HANDLER FOR NOT FOUND ",
        "OPEN c",
        "FETCH c INTO a",
        "CLOSE c",
        "SIGNAL SQLSTATE '45000'",
        "SELECT 1",
        "SELECT a INTO b FROM t",
        "INSERT INTO t VALUES (1)",
        "UPDATE t SET a = 1",
        "DELETE FROM t",
        "DROP TABLE t",
        "CALL p()",
        "SET a = 1",
        "COMMIT",
        "; ",
        "; ",
        "; ",
        "( ",
        ") ",
        "/*! DROP TABLE x */ ",
        "DELIMITER ",
        "lbl ",
        "x ",
    ];
    let mut seed: u64 = std::env::var("T16_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let iters: usize = std::env::var("T16_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3000);
    let mut accepted = 0usize;
    for _ in 0..iters {
        let mut text = HEADS[(next() % HEADS.len() as u64) as usize].to_string();
        let n = 1 + next() % 14;
        for _ in 0..n {
            text.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
        }
        if next() % 2 == 0 {
            text.push_str("; END");
        }
        let ctx = if next() % 2 == 0 { mysql() } else { mariadb() };
        let p = tolerant(&text, ctx);
        assert_lossless(&p, &text);
        let st = strict(&text, ctx);
        let Ok(kind) = validate_strict(&st, &ctx) else {
            continue;
        };
        accepted += 1;
        let r = root(&st);
        let stmts: Vec<SyntaxNode> = r.children().collect();
        assert_eq!(stmts.len(), 1, "{text}");
        assert_eq!(stmts[0].kind(), kind.node_kind(), "{text}");
        for t in r.descendants_with_tokens().filter_map(|e| e.into_token()) {
            assert_ne!(t.kind(), K::EXECUTABLE_COMMENT, "{text}");
            let parent = t.parent().unwrap();
            if t.kind() == K::SEMICOLON {
                assert!(
                    matches!(
                        parent.kind(),
                        K::COMPOUND_STMT
                            | K::IF_STMT
                            | K::ELSE_IF_BRANCH
                            | K::ELSE_BRANCH
                            | K::CASE_STMT_WHEN
                            | K::LOOP_STMT
                            | K::WHILE_STMT
                            | K::REPEAT_STMT
                    ) || (parent.parent().is_some_and(|g| g.kind() == K::SOURCE_FILE)
                        && parent.last_token().as_ref() == Some(&t))
                        // An empty statement after it: a token of the root.
                        || parent.kind() == K::SOURCE_FILE,
                    "{text}: `;` in {:?}",
                    parent.kind()
                );
            }
            let w = t.text().to_ascii_uppercase();
            if t.kind() == K::WORD
                && parent.kind() != K::TRIGGER_EVENT
                && ["INSERT", "UPDATE", "DELETE", "DROP", "CALL", "COMMIT"].contains(&w.as_str())
            {
                assert!(
                    is_statement_node(parent.kind()),
                    "{text}: {w} in {:?}",
                    parent.kind()
                );
            }
        }
    }
    println!("HV-FACT m5-t16 fuzzed_bodies={iters} strict_accepted={accepted}");
    assert!(accepted > iters / 200, "{accepted} accepted of {iters}");
}

// ---------------------------------------------------------------- stack (R-M5-25, R-M5-65)

struct Shape {
    name: &'static str,
    head: &'static str,
    open: &'static str,
    close: &'static str,
    tail: &'static str,
    nests: usize,
}

/// The heavy expression ladder of Task 15 (`OR XOR AND = BETWEEN LIKE | & << + * ^` in
/// subqueries).
const LADDER: &str =
    "(SELECT 1 FROM t WHERE a OR b XOR c AND d = e BETWEEN f AND g LIKE h | i & j << k + l * m ^ ";

fn shapes() -> Vec<Shape> {
    vec![
        Shape {
            name: "mysql-nested-begin",
            head: "CREATE PROCEDURE p() ",
            open: "BEGIN ",
            close: "; END",
            tail: "",
            nests: 1,
        },
        Shape {
            name: "mysql-nested-if",
            head: "CREATE PROCEDURE p() ",
            open: "IF a THEN ",
            close: "; END IF",
            tail: "",
            nests: 1,
        },
        Shape {
            name: "mysql-nested-labelled-loops",
            head: "CREATE PROCEDURE p() ",
            open: "l: WHILE a OR b DO REPEAT ",
            close: "; UNTIL c END REPEAT; END WHILE l",
            tail: "",
            nests: 2,
        },
        Shape {
            name: "mysql-nested-case-in-handlers",
            head: "CREATE PROCEDURE p() ",
            open: "BEGIN DECLARE EXIT HANDLER FOR SQLEXCEPTION CASE WHEN a THEN ",
            close: "; END CASE; END",
            tail: "",
            nests: 3,
        },
        Shape {
            name: "mysql-ladder-in-a-trigger-body",
            head: "CREATE TRIGGER g BEFORE INSERT ON t FOR EACH ROW SET NEW.a = ",
            open: LADDER,
            close: " LIMIT 1)",
            tail: "",
            nests: 3,
        },
        Shape {
            name: "mysql-ladder-in-a-view",
            head: "CREATE VIEW v AS SELECT ",
            open: LADDER,
            close: " LIMIT 1)",
            tail: "",
            nests: 3,
        },
        Shape {
            name: "mysql-ladder-in-a-check",
            head: "CREATE TABLE t (a INT CHECK (",
            open: LADDER,
            close: " LIMIT 1)",
            tail: "))",
            nests: 3,
        },
        Shape {
            name: "mysql-ladder-in-explain",
            head: "EXPLAIN SELECT ",
            open: LADDER,
            close: " LIMIT 1)",
            tail: "",
            nests: 3,
        },
    ]
}

/// The innermost statement of a nesting shape (a body's leaf).
fn shape_text(s: &Shape, units: usize) -> String {
    let leaf = if s.open.contains("SELECT") {
        "1"
    } else {
        "SELECT 1"
    };
    format!(
        "{}{}{leaf}{}{}",
        s.head,
        s.open.repeat(units),
        s.close.repeat(units),
        s.tail
    )
}

/// Half the units nested blocks, half the heavy ladder at the innermost statement: the block
/// frames and the expression frames on the stack at once.
fn mixed_text(units: usize) -> String {
    let blocks = units / 2;
    let ladders = (units - blocks) / 3;
    format!(
        "CREATE PROCEDURE p() {}SET @a = {}1{}{}",
        "IF a THEN ".repeat(blocks),
        LADDER.repeat(ladders),
        " LIMIT 1)".repeat(ladders),
        "; END IF".repeat(blocks)
    )
}

/// At exactly `Limits::EDITOR.max_depth` depth units a Task 16 shape uses at most half the
/// parser stack from the pool job's entry, leaves at least 512 KiB under the stack guard's
/// budget, never trips the stack guard, and two units more is `TooDeep` from the depth guard.
/// Debug and release; `HV-FACT m5-t16` lines.
#[test]
fn mysql_stmt_shapes_fit_half_the_parser_stack() {
    let pool = ParsePool::new(1);
    let max = Limits::EDITOR.max_depth as usize;
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let measure = |text: String| {
        pool.run(move || {
            let entry = stack_here();
            let p = parse_statement(&text, &mysql(), ParseMode::Tolerant, Limits::EDITOR);
            let used = last_parse_stack();
            assert!(used.entry <= entry);
            let aborted = root(&p).children().any(|c| c.kind() == K::ERROR);
            (p.limits_hit, aborted, entry - used.deepest, used.bytes())
        })
        .unwrap()
    };
    for s in shapes() {
        let units_at_max = max / s.nests;
        let (hit, aborted, from_job, at_max) = measure(shape_text(&s, units_at_max));
        let _ = hit;
        // The tree cap (`MAX_TREE_DEPTH`) may report `TooDeep` first for a shape with several
        // nodes a unit (Task 4b); the parse phase still reaches `max_depth`.
        assert!(!aborted, "{}: the stack guard stopped the parse", s.name);
        assert!(
            from_job <= PARSER_STACK_BYTES / 2,
            "{}: a max-depth parse used {from_job} bytes",
            s.name
        );
        assert!(
            at_max + (512 << 10) <= STACK_BUDGET,
            "{}: {at_max} bytes at max depth leave less than 512 KiB under {STACK_BUDGET}",
            s.name
        );
        let (hit, aborted, _, _) = measure(shape_text(&s, units_at_max + 2));
        assert_eq!(hit, Some(LimitKind::TooDeep), "{}", s.name);
        assert!(!aborted, "{}: the stack guard, not the depth guard", s.name);
        let (_, _, _, at_100) = measure(shape_text(&s, 100 / s.nests));
        let per_unit = (at_max - at_100) / (units_at_max - 100 / s.nests);
        println!(
            "HV-FACT m5-t16 {profile} {} nests_per_unit={} bytes_per_unit={per_unit} \
             bytes_at_max_depth={at_max} from_job={from_job}",
            s.name, s.nests
        );
    }
    let (_, aborted, from_job, at_max) = measure(mixed_text(max - 1));
    assert!(!aborted, "mixed: the stack guard stopped the parse");
    assert!(from_job <= PARSER_STACK_BYTES / 2);
    assert!(at_max + (512 << 10) <= STACK_BUDGET, "mixed: {at_max}");
    println!(
        "HV-FACT m5-t16 {profile} mysql-blocks-then-ladder bytes_at_max_depth={at_max} from_job={from_job}"
    );
}

/// 10,000 units of each shape: `TooDeep` from the depth guard (never the stack guard, never a
/// crash), lossless, and Strict rejects.
#[test]
fn deep_mysql_stmt_shapes_are_too_deep_not_a_crash() {
    for s in shapes() {
        let text = shape_text(&s, 10_000);
        let p = tolerant(&text, mysql());
        assert_eq!(p.limits_hit, Some(LimitKind::TooDeep), "{}", s.name);
        assert_lossless(&p, &text);
        assert!(
            !root(&p).children().any(|c| c.kind() == K::ERROR),
            "{}: the stack guard stopped the parse",
            s.name
        );
        let st = strict(&text, mysql());
        assert!(validate_strict(&st, &mysql()).is_err(), "{}", s.name);
    }
}
