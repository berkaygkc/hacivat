//! MySQL/MariaDB compound statements (M5 Task 16): the bodies of `CREATE PROCEDURE`,
//! `FUNCTION`, `TRIGGER` and `EVENT`, and MariaDB's top-level `BEGIN NOT ATOMIC … END`, as the
//! manuals' "Compound Statement Syntax" describes them (Inferred; Task 20 checks):
//!
//! - `[label:] BEGIN [NOT ATOMIC] [stmt; …] END [label]`, `IF … THEN … [ELSEIF …] [ELSE …] END
//!   IF`, `CASE [v] WHEN … THEN … [ELSE …] END CASE`, `[label:] LOOP … END LOOP`, `[label:]
//!   WHILE … DO … END WHILE`, `[label:] REPEAT … UNTIL … END REPEAT`, `LEAVE l`, `ITERATE l`,
//!   `RETURN e` (a function's only), `DECLARE` (variables, conditions, cursors, handlers, in that
//!   order and only at a block's start), `OPEN`, `FETCH … INTO`, `CLOSE`, `SIGNAL`, `RESIGNAL`,
//!   `GET DIAGNOSTICS`;
//! - **every inner statement is a child statement node** with its `;` after it (the classifier
//!   sees what a body does, Task 26): an ordinary statement is read by its own dispatch row's
//!   rule (`SELECT … INTO local_var` reads local variables there), the stored-program statements
//!   by this module; a handler's action is a statement node inside the `DECLARE … HANDLER`.
//!
//! What a stored program may not hold is an error (nested `CREATE PROCEDURE|FUNCTION|TRIGGER|
//! EVENT`, `USE`, `LOCK|UNLOCK TABLES`, `LOAD DATA`; in a function or a trigger, transaction
//! control and statements that commit implicitly), as the server's parser reports it. MariaDB's
//! `FOR` loops are not read (fail closed). Every block level goes through [`Parser::nest`].
//!
//! The statement text is one statement as `sql-split` cut it: the splitter tracks the blocks of a
//! stored program without a client `DELIMITER`, and under one it hands over the text without the
//! delimiter, so the inner `;`s are this module's.

use sql_dialect::kw;
use sql_syntax::{StmtKind, SyntaxKind as K};

use super::{STMT_TABLE, at_word, expect_name, is_mariadb, name, nth_name_ok, nth_word};
use crate::ParseErrorCode as E;
use crate::grammar::core::{at_op, expr_or_missing, finish_statement, missing_expr, nth_is_name};
use crate::grammar::find_row;
use crate::parser::{Parser, StoredProgram};

/// `ROUTINE_BODY { Stmt }`: a routine's body, read as a stored program of kind `sp`.
pub(crate) fn routine_body(p: &mut Parser<'_>, sp: StoredProgram) {
    let m = p.start();
    let saved = p.stored_program();
    p.set_stored_program(Some(sp));
    sp_body_statement(p);
    p.set_stored_program(saved);
    m.complete(p, K::ROUTINE_BODY);
}

/// The one statement a body holds (a routine's, a trigger's, an event's): a compound statement
/// or any other stored-program statement, as a statement node.
pub(crate) fn sp_body_statement(p: &mut Parser<'_>) {
    if p.at_eof() || p.at(K::SEMICOLON) {
        p.error(E::ExpectedKeyword);
        return;
    }
    // ## m5-t16-fr1: a body is one nesting level (`CREATE PROCEDURE p() CREATE PROCEDURE …`,
    // `ALTER EVENT e DO ALTER EVENT …` chain through it, so the depth guard bounds them).
    let _ = p.nest(|p| sp_statement(p, None));
}

/// The `BEGIN` row: `BEGIN [WORK]` (a transaction, `BEGIN_STMT`), or MariaDB's `BEGIN NOT
/// ATOMIC … END` (`COMPOUND_STMT`, kind `Compound`: procedural code outside a stored program).
pub(crate) fn begin_statement(p: &mut Parser<'_>) -> StmtKind {
    if super::oracle_mode_unsupported(p) {
        return StmtKind::Unknown;
    }
    if p.nth_at_kw(1, kw::NOT) && nth_word(p, 2, "ATOMIC") {
        if !is_mariadb(p) {
            p.error(E::UnsupportedFeature);
        }
        let saved = p.stored_program();
        p.set_stored_program(Some(StoredProgram::Anonymous));
        compound_children(p);
        p.set_stored_program(saved);
        finish_statement(p);
        return StmtKind::Compound;
    }
    p.bump(); // BEGIN
    p.eat_kw(kw::WORK);
    finish_statement(p);
    StmtKind::Begin
}

/// ## m5-t16c (C-M5-12): MariaDB's top-level compound statements besides an unlabelled `BEGIN
/// NOT ATOMIC` (the `BEGIN` row), at a statement's head where no dispatch row matched. The
/// editor's split (`sql-split`) keeps such a block whole; the parser used to read it only up to
/// its first `;` (an unknown head is skipped to the next `;`), so one block became two
/// statements (completion and folds saw the `END …` tail as a statement of its own):
///
/// - `lbl: BEGIN NOT ATOMIC … END [lbl]` is a `Compound`, as without its label;
/// - `[lbl:] LOOP | WHILE | REPEAT …`, `IF …`, `CASE …` and a labelled `BEGIN` without `NOT
///   ATOMIC` are read as one statement: their statement node inside an `UNKNOWN_STMT`, with
///   `NotModelled` at the head (no statement kind models them; Strict fails closed).
///
/// `None` (nothing read) anywhere else: MySQL (no top-level compound statements), MariaDB's
/// `sql_mode=ORACLE`, a nested statement, any other head.
pub(crate) fn top_level_block(p: &mut Parser<'_>) -> Option<StmtKind> {
    if !is_mariadb(p) || p.depth() > 0 || p.ctx().modes.mariadb_oracle_mode {
        return None;
    }
    let labelled = nth_is_name(p, 0) && p.nth(1) == K::OP && p.nth_text(1) == ":";
    let w = if labelled { 2 } else { 0 };
    let saved = p.stored_program();
    if labelled && nth_word(p, 2, "BEGIN") && p.nth_at_kw(3, kw::NOT) && nth_word(p, 4, "ATOMIC") {
        p.set_stored_program(Some(StoredProgram::Anonymous));
        compound_children(p);
        p.set_stored_program(saved);
        finish_statement(p);
        return Some(StmtKind::Compound);
    }
    let block = ["LOOP", "WHILE", "REPEAT"]
        .iter()
        .any(|b| nth_word(p, w, b))
        || (labelled && nth_word(p, 2, "BEGIN"))
        || (!labelled && (p.at_kw(kw::IF) || p.at_kw(kw::CASE)));
    if !block {
        return None;
    }
    p.error(E::NotModelled);
    p.set_stored_program(Some(StoredProgram::Anonymous));
    sp_statement(p, None);
    p.set_stored_program(saved);
    finish_statement(p);
    Some(StmtKind::Unknown)
}

/// The words that end a statement list (no statement starts with one).
fn at_list_end(p: &Parser<'_>) -> bool {
    p.at_eof()
        || p.at_kw(kw::END)
        || p.at_kw(kw::ELSE)
        || p.at_kw(kw::ELSEIF)
        || p.at_kw(kw::WHEN)
        || at_word(p, "UNTIL")
}

/// Where `DECLARE`s stand in a `BEGIN … END` block: variables and conditions, then cursors,
/// then handlers, then the other statements (the server's order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Declares {
    Vars,
    Cursors,
    Handlers,
    Statements,
}

/// `(Stmt ';')*` up to a list end; `min` statements at least. In a `BEGIN … END` block
/// (`block`), `DECLARE`s come first.
fn statement_list(p: &mut Parser<'_>, min: usize, block: bool) {
    let mut n = 0usize;
    let mut declares = if block {
        Declares::Vars
    } else {
        Declares::Statements
    };
    loop {
        if at_list_end(p) {
            break;
        }
        if p.at(K::SEMICOLON) {
            // An empty statement: the server's grammar has none in a block.
            p.err_and_bump(E::UnexpectedToken);
            continue;
        }
        let before = p.pos();
        sp_statement(p, Some(&mut declares));
        n += 1;
        if p.pos() == before {
            p.err_and_bump(E::UnexpectedToken);
        }
        if !p.eat(K::SEMICOLON) {
            if at_list_end(p) {
                // `stmt END`: the `;` is required.
                p.error(E::UnexpectedToken);
                break;
            }
            // Leftovers up to the next `;` (never past it).
            p.error(E::UnexpectedToken);
            let x = p.start();
            while !matches!(p.current(), K::EOF | K::SEMICOLON) {
                p.bump();
            }
            x.complete(p, K::ERROR);
            p.eat(K::SEMICOLON);
        }
    }
    if n < min {
        p.error(E::ExpectedKeyword);
    }
}

/// One stored-program statement as its statement node. `declares`: the block's `DECLARE`
/// position (`None`: not directly in a `BEGIN … END` block, where `DECLARE` is an error).
fn sp_statement(p: &mut Parser<'_>, declares: Option<&mut Declares>) {
    // `label:` before a block.
    let labelled = nth_is_name(p, 0) && p.nth(1) == K::OP && p.nth_text(1) == ":";
    let block_word = if labelled { 2 } else { 0 };
    let at_block = |p: &Parser<'_>, w: &str| nth_word(p, block_word, w);
    if at_block(p, "BEGIN") {
        mark_statement(declares);
        compound_statement(p);
    } else if at_block(p, "LOOP") || at_block(p, "WHILE") || at_block(p, "REPEAT") {
        mark_statement(declares);
        loop_statement(p);
    } else if labelled {
        // A label belongs to `BEGIN`, `LOOP`, `WHILE` or `REPEAT` only.
        p.error(E::UnexpectedToken);
        error_statement(p);
    } else if p.at_kw(kw::DECLARE) {
        declare_statement(p, declares);
    } else {
        mark_statement(declares);
        if p.at_kw(kw::IF) {
            if_statement(p);
        } else if p.at_kw(kw::CASE) {
            case_statement(p);
        } else if p.at_kw(kw::LEAVE) || p.at_kw(kw::ITERATE) {
            let kind = if p.at_kw(kw::LEAVE) {
                K::LEAVE_STMT
            } else {
                K::ITERATE_STMT
            };
            let m = p.start();
            p.bump();
            expect_name(p, K::NAME_REF);
            m.complete(p, kind);
        } else if p.at_kw(kw::RETURN) {
            let m = p.start();
            if p.stored_program() != Some(StoredProgram::Function) {
                // "RETURN is only allowed in a FUNCTION".
                p.error(E::UnexpectedToken);
            }
            p.bump();
            expr_or_missing(p);
            m.complete(p, K::RETURN_STMT);
        } else if p.at_kw(kw::OPEN) || p.at_kw(kw::CLOSE) {
            let kind = if p.at_kw(kw::OPEN) {
                K::OPEN_STMT
            } else {
                K::CLOSE_CURSOR_STMT
            };
            let m = p.start();
            p.bump();
            expect_name(p, K::NAME_REF);
            m.complete(p, kind);
        } else if p.at_kw(kw::FETCH) {
            fetch_statement(p);
        } else if p.at_kw(kw::SIGNAL) || p.at_kw(kw::RESIGNAL) {
            signal_statement(p);
        } else if p.at_kw(kw::GET)
            && (p.nth_at_kw(1, kw::DIAGNOSTICS)
                || ((p.nth_at_kw(1, kw::CURRENT) || nth_word(p, 1, "STACKED"))
                    && p.nth_at_kw(2, kw::DIAGNOSTICS)))
        {
            get_diagnostics(p);
        } else if p.at_kw(kw::FOR) {
            // MariaDB's `FOR … DO … END FOR` loops: not read (fail closed).
            p.error(E::NotModelled);
            error_statement(p);
        } else {
            child_statement(p);
        }
    }
}

/// Past the `DECLARE`s of a block.
fn mark_statement(declares: Option<&mut Declares>) {
    if let Some(d) = declares {
        *d = Declares::Statements;
    }
}

/// An `ERROR` node over the tokens up to the next `;` (a statement not read).
fn error_statement(p: &mut Parser<'_>) {
    let m = p.start();
    while !matches!(p.current(), K::EOF | K::SEMICOLON) {
        p.bump();
    }
    m.complete(p, K::ERROR);
}

/// The kinds a stored program may not hold: a routine, trigger or event created inside one,
/// `USE`, `LOCK|UNLOCK TABLES`, `LOAD DATA` (ER_SP_BADSTATEMENT, ER_SP_NO_RECURSIVE_CREATE).
const NEVER_IN_A_BODY: &[StmtKind] = &[
    StmtKind::CreateProcedure,
    StmtKind::CreateFunction,
    StmtKind::CreateTrigger,
    StmtKind::CreateEvent,
    StmtKind::Use,
    StmtKind::Lock,
    StmtKind::Unlock,
    StmtKind::LoadData,
    // ## m5-t20-fr2: `HANDLER` in any stored program (Task 20's differential: a procedure
    // holding `HANDLER t OPEN` answers ER_SP_BADSTATEMENT, 1314, on every MySQL and MariaDB
    // line, before its parse ends).
    StmtKind::Handler,
];

/// The kinds a function or a trigger may not hold: transaction control and the statements that
/// commit implicitly ("Explicit or implicit commit is not allowed in stored function or
/// trigger"), and dynamic SQL ("Dynamic SQL is not allowed in stored function or trigger").
const NEVER_IN_A_FUNCTION: &[StmtKind] = &[
    StmtKind::Begin,
    StmtKind::Commit,
    StmtKind::Rollback,
    StmtKind::Xa,
    StmtKind::CreateTable,
    StmtKind::CreateTableAs,
    StmtKind::CreateView,
    StmtKind::CreateIndex,
    StmtKind::CreateSchema,
    StmtKind::CreateSequence,
    StmtKind::CreateUser,
    StmtKind::CreateRole,
    StmtKind::AlterTable,
    StmtKind::AlterOther,
    StmtKind::AlterSequence,
    StmtKind::Rename,
    StmtKind::Drop,
    StmtKind::Truncate,
    StmtKind::Grant,
    StmtKind::GrantRole,
    StmtKind::Revoke,
    StmtKind::Prepare,
    StmtKind::Execute,
    StmtKind::Deallocate,
    // ## m5-t16-fr1: `ANALYZE TABLE` commits implicitly; `HANDLER` is refused in functions and
    // triggers (ER_SP_BADSTATEMENT; `m5-t20-fr2`: in every body, `NEVER_IN_A_BODY`).
    StmtKind::Analyze,
];

/// An ordinary statement inside a body, read by its own dispatch row's rule as a child statement
/// node (its kind checked against the row's); an unknown head or a kind a body may not hold is
/// an `ERROR` node with an error.
fn child_statement(p: &mut Parser<'_>) {
    let first = match p.current() {
        K::L_PAREN => "(",
        K::WORD => p.current_text(),
        _ => "",
    };
    let second = if p.nth(1) == K::WORD {
        p.nth_text(1)
    } else {
        ""
    };
    let row = find_row(&STMT_TABLE, first, second);
    // ## m5-t16-fr1: `FLUSH` and `RESET` (admin heads) are refused in functions and triggers.
    let flush_or_reset = first.eq_ignore_ascii_case("FLUSH") || first.eq_ignore_ascii_case("RESET");
    let m = p.start();
    let Some(row) = row else {
        p.error(E::UnexpectedToken);
        while !matches!(p.current(), K::EOF | K::SEMICOLON) {
            p.bump();
        }
        m.complete(p, K::ERROR);
        return;
    };
    let kind = (row.parse)(p);
    let function_like = matches!(
        p.stored_program(),
        Some(StoredProgram::Function | StoredProgram::Trigger)
    );
    if kind != StmtKind::Unknown
        && row.kinds.contains(&kind)
        && !NEVER_IN_A_BODY.contains(&kind)
        && !(function_like && NEVER_IN_A_FUNCTION.contains(&kind))
        && !(function_like && kind == StmtKind::Admin && flush_or_reset)
    {
        m.complete(p, kind.node_kind());
    } else {
        p.error(E::UnexpectedToken);
        m.complete(p, K::ERROR);
    }
}

/// `[label:] BEGIN [NOT ATOMIC] … END [label]` as a `COMPOUND_STMT` node.
fn compound_statement(p: &mut Parser<'_>) {
    let m = p.start();
    compound_children(p);
    m.complete(p, K::COMPOUND_STMT);
}

/// The children of a `COMPOUND_STMT` (the caller opens the node: the `BEGIN` row's statement or
/// [`compound_statement`]).
fn compound_children(p: &mut Parser<'_>) {
    let label = block_label(p);
    p.bump(); // BEGIN
    if p.at_kw(kw::NOT) && nth_word(p, 1, "ATOMIC") {
        // ## m5-t16c: MariaDB reads `BEGIN NOT ATOMIC` inside a stored program's body too
        // (`CREATE PROCEDURE p() BEGIN BEGIN NOT ATOMIC SELECT 1; END; END` on 10.6, 10.11 and
        // 11.4 in Task 20's differential, CI run 46968950308); MySQL has none.
        if !is_mariadb(p) {
            p.error(E::UnexpectedToken);
        }
        p.bump();
        p.bump();
    }
    let _ = p.nest(|p| statement_list(p, 0, true));
    end_of(p, None);
    end_label(p, label);
}

/// `BLOCK_LABEL { NAME ':' }` when one is here; answers the label's text.
fn block_label(p: &mut Parser<'_>) -> Option<String> {
    if !(nth_is_name(p, 0) && p.nth(1) == K::OP && p.nth_text(1) == ":") {
        return None;
    }
    let text = p.current_text().to_string();
    let m = p.start();
    name(p, K::NAME);
    p.bump(); // :
    m.complete(p, K::BLOCK_LABEL);
    Some(text)
}

/// `END` and the block's word (`END IF`, `END LOOP`, …; `None` for a `BEGIN` block).
fn end_of(p: &mut Parser<'_>, word: Option<&str>) {
    if !p.eat_kw(kw::END) {
        p.error(E::MissingEnd);
        return;
    }
    if let Some(w) = word {
        if at_word(p, w) {
            p.bump();
        } else {
            p.error(E::ExpectedKeyword);
        }
    }
}

/// The end label after a labelled block's `END …`: it must repeat the label (ASCII
/// case-insensitive; "End-label … without match"); without a label there is none.
fn end_label(p: &mut Parser<'_>, label: Option<String>) {
    if !nth_name_ok(p, 0) || p.at(K::SEMICOLON) {
        return;
    }
    let matches = label
        .as_deref()
        .is_some_and(|l| unquoted_eq(l, p.current_text()));
    if !matches {
        p.error(E::UnexpectedToken);
    }
    let n = p.start();
    crate::grammar::core::name_token(p, false);
    n.complete(p, K::NAME_REF);
}

/// Whether two label spellings name the same label (quotes dropped, ASCII case-insensitive).
fn unquoted_eq(a: &str, b: &str) -> bool {
    let strip = |s: &str| {
        s.strip_prefix('`')
            .and_then(|s| s.strip_suffix('`'))
            .unwrap_or(s)
            .to_string()
    };
    strip(a).eq_ignore_ascii_case(&strip(b))
}

/// `IF_STMT { 'IF' Expr 'THEN' (Stmt ';')+ ELSE_IF_BRANCH* ELSE_BRANCH? 'END' 'IF' }`.
fn if_statement(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // IF
    let _ = p.nest(|p| {
        expr_or_missing(p);
        p.expect_kw(kw::THEN);
        statement_list(p, 1, false);
        while p.at_kw(kw::ELSEIF) {
            let b = p.start();
            p.bump();
            expr_or_missing(p);
            p.expect_kw(kw::THEN);
            statement_list(p, 1, false);
            b.complete(p, K::ELSE_IF_BRANCH);
        }
        else_branch(p);
    });
    end_of(p, Some("IF"));
    m.complete(p, K::IF_STMT);
}

/// `ELSE_BRANCH { 'ELSE' (Stmt ';')+ }` when one is here.
fn else_branch(p: &mut Parser<'_>) {
    if p.at_kw(kw::ELSE) {
        let b = p.start();
        p.bump();
        statement_list(p, 1, false);
        b.complete(p, K::ELSE_BRANCH);
    }
}

/// `CASE_STMT { 'CASE' Expr? CASE_STMT_WHEN+ ELSE_BRANCH? 'END' 'CASE' }`.
fn case_statement(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // CASE
    let _ = p.nest(|p| {
        if !p.at_kw(kw::WHEN) {
            expr_or_missing(p);
        }
        if !p.at_kw(kw::WHEN) {
            p.error(E::ExpectedKeyword);
        }
        while p.at_kw(kw::WHEN) {
            let w = p.start();
            p.bump();
            expr_or_missing(p);
            p.expect_kw(kw::THEN);
            statement_list(p, 1, false);
            w.complete(p, K::CASE_STMT_WHEN);
        }
        else_branch(p);
    });
    end_of(p, Some("CASE"));
    m.complete(p, K::CASE_STMT);
}

/// `[label:] LOOP … END LOOP [label]`, `[label:] WHILE e DO … END WHILE [label]`, `[label:]
/// REPEAT … UNTIL e END REPEAT [label]`.
fn loop_statement(p: &mut Parser<'_>) {
    let m = p.start();
    let label = block_label(p);
    let (kind, word) = if p.at_kw(kw::LOOP) {
        (K::LOOP_STMT, "LOOP")
    } else if p.at_kw(kw::WHILE) {
        (K::WHILE_STMT, "WHILE")
    } else {
        (K::REPEAT_STMT, "REPEAT")
    };
    p.bump();
    let _ = p.nest(|p| match kind {
        K::WHILE_STMT => {
            expr_or_missing(p);
            p.expect_kw(kw::DO);
            statement_list(p, 1, false);
        }
        K::REPEAT_STMT => {
            statement_list(p, 1, false);
            if at_word(p, "UNTIL") {
                p.bump();
                expr_or_missing(p);
            } else {
                p.error(E::ExpectedKeyword);
            }
        }
        _ => statement_list(p, 1, false),
    });
    end_of(p, Some(word));
    end_label(p, label);
    m.complete(p, kind);
}

/// `DECLARE …`: a variable list, a condition, a cursor or a handler (`DECLARE_STMT`,
/// `DECLARE_HANDLER_STMT`), in the block's order.
fn declare_statement(p: &mut Parser<'_>, declares: Option<&mut Declares>) {
    let handler =
        (p.nth_at_kw(1, kw::CONTINUE) || p.nth_at_kw(1, kw::EXIT) || p.nth_at_kw(1, kw::UNDO))
            && p.nth_at_kw(2, kw::HANDLER);
    let cursor = !handler && p.nth_at_kw(2, kw::CURSOR);
    let this = if handler {
        Declares::Handlers
    } else if cursor {
        Declares::Cursors
    } else {
        Declares::Vars
    };
    match declares {
        Some(d) if *d <= this => *d = this,
        // After a later kind of declaration, or outside a block's start.
        _ => p.error(E::UnexpectedToken),
    }
    let m = p.start();
    p.bump(); // DECLARE
    if handler {
        if p.at_kw(kw::UNDO) {
            // `UNDO` handlers: "not supported" (ER_SP_UNDO_NOT_SUPPORTED).
            p.error(E::UnsupportedFeature);
        }
        p.bump(); // CONTINUE | EXIT | UNDO
        p.bump(); // HANDLER
        p.expect_kw(kw::FOR);
        loop {
            condition_value(p, true);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        // The handler's action: one statement node (a block, or any statement).
        if p.at_eof() || p.at(K::SEMICOLON) {
            p.error(E::ExpectedKeyword);
        } else {
            let _ = p.nest(|p| sp_statement(p, None));
        }
        m.complete(p, K::DECLARE_HANDLER_STMT);
        return;
    }
    expect_name(p, K::NAME);
    if cursor {
        p.bump(); // CURSOR
        if p.expect_kw(kw::FOR) {
            if p.at_kw(kw::SELECT) || p.at_kw(kw::WITH) || p.at(K::L_PAREN) {
                super::select::select_stmt_node(p);
            } else {
                p.error(E::ExpectedKeyword);
            }
        }
    } else if p.at_kw(kw::CONDITION) {
        p.bump();
        p.expect_kw(kw::FOR);
        condition_value(p, false);
    } else {
        while p.eat(K::COMMA) {
            expect_name(p, K::NAME);
        }
        super::ddl::data_type(p);
        if p.at_kw(kw::COLLATE) {
            let c = p.start();
            p.bump();
            if !super::expr::collation(p) {
                let q = p.start();
                q.complete(p, K::QUALIFIED_NAME);
            }
            c.complete(p, K::COLLATE_CONSTRAINT);
        }
        if p.at_kw(kw::DEFAULT) {
            p.bump();
            expr_or_missing(p);
        }
    }
    m.complete(p, K::DECLARE_STMT);
}

/// `CONDITION_VALUE`: `SQLSTATE [VALUE] 's'`, an error number, and (`handler`: a handler's
/// condition) a condition name, `SQLWARNING`, `NOT FOUND`, `SQLEXCEPTION`.
fn condition_value(p: &mut Parser<'_>, handler: bool) {
    let m = p.start();
    if p.at_kw(kw::SQLSTATE) {
        p.bump();
        p.eat_kw(kw::VALUE);
        p.expect(K::STRING, E::UnexpectedToken);
    } else if p.at(K::NUMBER) || (handler && (p.at_kw(kw::SQLWARNING) || p.at_kw(kw::SQLEXCEPTION)))
    {
        p.bump();
    } else if handler && p.at_kw(kw::NOT) && p.nth_at_kw(1, kw::FOUND) {
        p.bump();
        p.bump();
    } else if handler && nth_name_ok(p, 0) {
        name(p, K::NAME_REF);
    } else {
        p.error(E::ExpectedKeyword);
    }
    m.complete(p, K::CONDITION_VALUE);
}

/// `FETCH_CURSOR_STMT { 'FETCH' ('NEXT'? 'FROM')? NAME_REF 'INTO' NAME_REF (',' NAME_REF)* }`.
fn fetch_statement(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // FETCH
    // ## m5-t16c: MariaDB's `FETCH GROUP NEXT ROW` (a stored aggregate function's next row;
    // `CREATE AGGREGATE FUNCTION … LOOP FETCH GROUP NEXT ROW; …` reads on 10.6, 10.11 and 11.4 in
    // Task 20's differential, CI run 46968950308).
    if is_mariadb(p) && p.at_kw(kw::GROUP) && p.nth_at_kw(1, kw::NEXT) && p.nth_at_kw(2, kw::ROW) {
        // ## m5-t16c-fr1: a stored aggregate function's body only (`CREATE AGGREGATE FUNCTION`).
        if p.stored_program() != Some(StoredProgram::Function) || !p.aggregate_function() {
            p.error(E::UnexpectedToken);
        }
        p.bump();
        p.bump();
        p.bump();
        m.complete(p, K::FETCH_CURSOR_STMT);
        return;
    }
    if p.at_kw(kw::NEXT) {
        p.bump();
        p.expect_kw(kw::FROM);
    } else {
        p.eat_kw(kw::FROM);
    }
    expect_name(p, K::NAME_REF);
    if p.expect_kw(kw::INTO) {
        loop {
            expect_name(p, K::NAME_REF);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    m.complete(p, K::FETCH_CURSOR_STMT);
}

/// `SIGNAL_STMT { ('SIGNAL' | 'RESIGNAL') CONDITION_VALUE? ('SET' SIGNAL_ITEM (',' …)*)? }`: a
/// `SIGNAL` names its condition (`SQLSTATE` or a condition name).
fn signal_statement(p: &mut Parser<'_>) {
    let m = p.start();
    let resignal = p.at_kw(kw::RESIGNAL);
    p.bump();
    if p.at_kw(kw::SQLSTATE) || (nth_name_ok(p, 0) && !p.at_kw(kw::SET)) {
        let c = p.start();
        if p.at_kw(kw::SQLSTATE) {
            p.bump();
            p.eat_kw(kw::VALUE);
            p.expect(K::STRING, E::UnexpectedToken);
        } else {
            name(p, K::NAME_REF);
        }
        c.complete(p, K::CONDITION_VALUE);
    } else if !resignal {
        p.error(E::ExpectedKeyword);
    }
    if p.at_kw(kw::SET) {
        p.bump();
        loop {
            let i = p.start();
            expect_name(p, K::NAME);
            if at_op(p, "=") {
                p.bump();
            } else {
                p.error(E::UnexpectedToken);
            }
            // A simple value: a literal, a variable or a parameter.
            if crate::expr::expr_at(p, u8::MAX).is_none() {
                missing_expr(p);
            }
            i.complete(p, K::SIGNAL_ITEM);
            if !p.eat(K::COMMA) {
                break;
            }
        }
    }
    m.complete(p, K::SIGNAL_STMT);
}

/// `GET_DIAGNOSTICS_STMT { 'GET' ('CURRENT' | 'STACKED')? 'DIAGNOSTICS' ('CONDITION' Expr)?
/// DIAGNOSTICS_ITEM (',' DIAGNOSTICS_ITEM)* }`, each item `target = item_name`.
fn get_diagnostics(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(); // GET
    if p.at_kw(kw::CURRENT) || at_word(p, "STACKED") {
        p.bump();
    }
    p.bump(); // DIAGNOSTICS
    if p.at_kw(kw::CONDITION) {
        p.bump();
        if crate::expr::expr_at(p, u8::MAX).is_none() {
            missing_expr(p);
        }
    }
    loop {
        let i = p.start();
        if p.at(K::USER_VAR) {
            p.bump();
        } else {
            expect_name(p, K::NAME_REF);
        }
        if at_op(p, "=") {
            p.bump();
        } else {
            p.error(E::UnexpectedToken);
        }
        expect_name(p, K::NAME);
        i.complete(p, K::DIAGNOSTICS_ITEM);
        if !p.eat(K::COMMA) {
            break;
        }
    }
    m.complete(p, K::GET_DIAGNOSTICS_STMT);
}
