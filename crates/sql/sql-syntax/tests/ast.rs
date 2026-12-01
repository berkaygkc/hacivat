//! M5 Task 3: the generated typed AST (rust-analyzer `ungrammar` style, P-01): every accessor
//! answers `Option` (or an iterator) so a tolerant tree with missing clauses reads safely.

mod support;

use sql_syntax::SyntaxKind as K;
use sql_syntax::ast::{
    AstNode, BinExpr, CreateTriggerStmt, Expr, FromItem, JoinExpr, QueryBody, SelectStmt,
    SetOperation, SourceFile, Stmt, WhereClause,
};
use sql_syntax::required_children;
use support::{T, build, k, kw, n, ws};

/// `SELECT 1` as the grammar shapes it: a statement over a bare core.
fn select_1(select: &'static str) -> T {
    n(
        K::SOURCE_FILE,
        vec![n(
            K::SELECT_STMT,
            vec![n(
                K::SELECT_CORE,
                vec![
                    kw(select),
                    ws(),
                    n(
                        K::TARGET_LIST,
                        vec![n(K::TARGET, vec![n(K::LITERAL, vec![k(K::NUMBER, "1")])])],
                    ),
                ],
            )],
        )],
    )
}

fn column(name: &'static str) -> T {
    n(
        K::COLUMN_REF,
        vec![n(
            K::QUALIFIED_NAME,
            vec![n(K::NAME_REF, vec![k(K::IDENT, name)])],
        )],
    )
}

fn qualified(name: &'static str) -> T {
    n(
        K::QUALIFIED_NAME,
        vec![n(K::NAME_REF, vec![k(K::IDENT, name)])],
    )
}

fn table_ref(name: &'static str) -> T {
    n(K::TABLE_REF, vec![qualified(name)])
}

#[test]
fn select_accessors_tolerate_missing_clauses() {
    let root = build(&select_1("SELECT"));
    let file = SourceFile::cast(root).unwrap();
    let stmts: Vec<Stmt> = file.stmts().collect();
    assert_eq!(stmts.len(), 1);
    assert_eq!(file.statements().count(), 1);
    let Stmt::Select(select) = &stmts[0] else {
        panic!("{:?}", stmts[0]);
    };
    // SelectStmt::from_clause() is None for "SELECT 1", and so is every other clause.
    assert!(select.from_clause().is_none());
    assert!(select.where_clause().is_none());
    assert!(select.with_clause().is_none());
    assert!(select.order_by_clause().is_none());
    assert!(select.limit_clause().is_none());
    assert!(select.offset_clause().is_none());
    assert!(select.fetch_clause().is_none());
    assert!(select.into_clause().is_none());
    assert_eq!(select.locking_clauses().count(), 0);
    let Some(QueryBody::SelectCore(core)) = select.body() else {
        panic!("{:?}", select.body());
    };
    assert_eq!(select.core().as_ref(), Some(&core));
    assert_eq!(core.select_kw().unwrap().text(), "SELECT");
    assert!(core.from_clause().is_none());
    assert!(core.where_clause().is_none());
    assert!(core.group_by_clause().is_none());
    assert!(core.having_clause().is_none());
    assert!(core.window_clause().is_none());
    assert!(core.distinct_clause().is_none());
    let targets: Vec<_> = core.target_list().unwrap().targets().collect();
    assert_eq!(targets.len(), 1);
    assert!(targets[0].alias().is_none());
    assert!(targets[0].star().is_none());
    let Some(Expr::Literal(lit)) = targets[0].expr() else {
        panic!("{:?}", targets[0].expr());
    };
    assert_eq!(lit.number_token().unwrap().text(), "1");
    assert!(lit.string_token().is_none());
    assert!(lit.null_kw().is_none());
    // The metadata agrees: a core needs nothing but its keyword; a statement needs its body.
    assert!(required_children(K::SELECT_CORE).is_empty());
    assert_eq!(required_children(K::SELECT_STMT), &[K::QUERY_BODY]);

    // Keywords match ASCII case-insensitively (the lexer keeps the user's spelling).
    let lower = SourceFile::cast(build(&select_1("select"))).unwrap();
    let Some(Stmt::Select(s)) = lower.stmts().next() else {
        panic!()
    };
    assert_eq!(s.core().unwrap().select_kw().unwrap().text(), "select");

    // A WHERE whose expression the tolerant parser never found.
    let w = WhereClause::cast(build(&n(K::WHERE_CLAUSE, vec![kw("WHERE")]))).unwrap();
    assert_eq!(w.where_kw().unwrap().text(), "WHERE");
    assert!(w.expr().is_none());
    // A token of another kind with the keyword's text is not the keyword.
    let w = WhereClause::cast(build(&n(K::WHERE_CLAUSE, vec![k(K::IDENT, "where")]))).unwrap();
    assert!(w.where_kw().is_none());
    // A cast to the wrong kind fails.
    assert!(SelectStmt::cast(build(&n(K::WHERE_CLAUSE, vec![]))).is_none());
    assert!(Stmt::cast(build(&n(K::WHERE_CLAUSE, vec![]))).is_none());
}

#[test]
fn labelled_children_are_read_by_position() {
    // ## m5-t04b (named exception, R-M5-53): `a + 1 - b`: BinExpr = Expr BinOp Expr (BinOp
    // Expr)*, a flat left-associative chain read with `operands()`/`operators()`.
    let bin = BinExpr::cast(build(&n(
        K::BIN_EXPR,
        vec![
            column("a"),
            ws(),
            n(K::BIN_OP, vec![k(K::OP, "+")]),
            ws(),
            n(K::LITERAL, vec![k(K::NUMBER, "1")]),
            ws(),
            n(K::BIN_OP, vec![k(K::OP, "-")]),
            ws(),
            column("b"),
        ],
    )))
    .unwrap();
    let operands: Vec<Expr> = bin.operands().collect();
    assert_eq!(operands.len(), 3);
    assert!(matches!(operands[0], Expr::ColumnRef(_)));
    assert!(matches!(operands[1], Expr::Literal(_)));
    assert!(matches!(operands[2], Expr::ColumnRef(_)));
    let ops: Vec<String> = bin
        .operators()
        .map(|o| o.op_token().unwrap().text().to_string())
        .collect();
    assert_eq!(ops, ["+", "-"]);

    // `t JOIN u`: JoinExpr = lhs:FromItem JoinType rhs:FromItem JoinConstraint?.
    let join = JoinExpr::cast(build(&n(
        K::JOIN_EXPR,
        vec![
            table_ref("t"),
            ws(),
            n(K::JOIN_TYPE, vec![kw("JOIN")]),
            ws(),
            table_ref("u"),
        ],
    )))
    .unwrap();
    let (Some(FromItem::TableRef(l)), Some(FromItem::TableRef(r))) = (join.lhs(), join.rhs())
    else {
        panic!("{:?} {:?}", join.lhs(), join.rhs());
    };
    assert_eq!(l.syntax().text().to_string(), "t");
    assert_eq!(r.syntax().text().to_string(), "u");
    assert!(join.join_constraint().is_none());

    // `SELECT 1 UNION ALL SELECT 2`: labelled keyword alternations.
    let core = |d: &'static str| {
        n(
            K::SELECT_CORE,
            vec![kw("SELECT"), ws(), n(K::LITERAL, vec![k(K::NUMBER, d)])],
        )
    };
    let set = SetOperation::cast(build(&n(
        K::SET_OPERATION,
        vec![
            core("1"),
            ws(),
            kw("UNION"),
            ws(),
            kw("all"),
            ws(),
            core("2"),
        ],
    )))
    .unwrap();
    // ## m5-t04b (named exception, R-M5-53): a flat chain of operands and operators.
    let ops = set.operators();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].op.text(), "UNION");
    assert_eq!(ops[0].quantifier.as_ref().unwrap().text(), "all");
    let bodies: Vec<QueryBody> = set.operands().collect();
    assert!(matches!(&bodies[0], QueryBody::SelectCore(c) if c.syntax().text() == "SELECT 1"));
    assert!(matches!(&bodies[1], QueryBody::SelectCore(c) if c.syntax().text() == "SELECT 2"));

    // `CREATE TRIGGER trg BEFORE INSERT ON t …`: `table:` is the second QualifiedName.
    let trg = CreateTriggerStmt::cast(build(&n(
        K::CREATE_TRIGGER_STMT,
        vec![
            kw("CREATE"),
            ws(),
            kw("TRIGGER"),
            ws(),
            qualified("trg"),
            ws(),
            n(K::TRIGGER_TIMING, vec![kw("BEFORE")]),
            ws(),
            n(K::TRIGGER_EVENT, vec![kw("INSERT")]),
            ws(),
            kw("ON"),
            ws(),
            qualified("t"),
        ],
    )))
    .unwrap();
    assert_eq!(trg.table().unwrap().syntax().text().to_string(), "t");
    assert_eq!(trg.qualified_names().count(), 2);
    assert_eq!(trg.trigger_events().count(), 1);
    assert!(trg.trigger_action().is_none());
}

#[test]
fn statement_enum_casts_every_core_statement() {
    for (kind, ok) in [
        (K::SELECT_STMT, true),
        (K::INSERT_STMT, true),
        (K::UNKNOWN_STMT, true),
        (K::CREATE_TABLE_STMT, true),
        (K::SELECT_CORE, false),
        (K::ERROR, false),
    ] {
        let node = build(&n(K::SOURCE_FILE, vec![n(kind, vec![])]))
            .first_child()
            .unwrap();
        assert_eq!(Stmt::can_cast(kind), ok, "{kind:?}");
        let cast = Stmt::cast(node.clone());
        assert_eq!(cast.is_some(), ok, "{kind:?}");
        if let Some(s) = cast {
            assert_eq!(s.syntax(), &node);
        }
    }
    assert!(matches!(
        Stmt::cast(build(&n(K::UNKNOWN_STMT, vec![]))),
        Some(Stmt::Unknown(_))
    ));
}
