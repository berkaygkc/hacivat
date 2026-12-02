//! M5 Task 21: `QueryShape` for M6 (P-1): range variables with their resolved relation, select
//! items as column reference / expression / aggregate / `*` with its expansion, output names;
//! `Unknown` for anything but one SELECT.

mod support;

use sql_catalog::lookup::{Lookup, MissingReason};
use sql_catalog::types::Name;
use sql_resolve::{ColumnRef, QueryShape, RangeVar, SelectItemKind, query_shape};
use support::{Fx, big, catalog, mysql, pg, rel, seed};

fn colref(range_var: usize, column: &str) -> ColumnRef {
    ColumnRef {
        range_var,
        column: Name::from(column),
    }
}

fn shape(fx: &Fx) -> QueryShape {
    query_shape(&fx.stmt(), &fx.scopes, None)
}

#[test]
fn query_shape_lists_range_variables_and_expands_star() {
    big(|| {
        let fx = Fx::new(
            pg(),
            "SELECT o.*, c.full_name FROM orders o JOIN customers c ON o.customer_id = c.id",
            &seed(),
        );
        let QueryShape::Select { range_vars, items } = shape(&fx) else {
            panic!("a SELECT has a shape");
        };
        assert_eq!(
            range_vars,
            vec![
                RangeVar {
                    alias: Some(Name::from("o")),
                    relation: Lookup::Found(rel("public", "orders")),
                },
                RangeVar {
                    alias: Some(Name::from("c")),
                    relation: Lookup::Found(rel("public", "customers")),
                },
            ]
        );
        assert_eq!(items.len(), 2);
        // `o.*` in ordinal order.
        assert_eq!(
            items[0].kind,
            SelectItemKind::Star {
                range_var: Some(0),
                expanded: Lookup::Found(vec![
                    colref(0, "id"),
                    colref(0, "customer_id"),
                    colref(0, "status"),
                    colref(0, "ordered_at"),
                    colref(0, "note"),
                ]),
            }
        );
        assert_eq!(items[0].output_name, None);
        assert_eq!(
            items[1].kind,
            SelectItemKind::ColumnRef(colref(1, "full_name"))
        );
        assert_eq!(items[1].output_name, Some(Name::from("full_name")));
        // An unqualified `*` covers both, left to right.
        let fx = Fx::new(pg(), "SELECT * FROM warehouses w, shipments", &seed());
        let QueryShape::Select { range_vars, items } = shape(&fx) else {
            panic!("a SELECT has a shape");
        };
        assert_eq!(range_vars[1].alias, None);
        assert_eq!(
            items[0].kind,
            SelectItemKind::Star {
                range_var: None,
                expanded: Lookup::Found(vec![
                    colref(0, "code"),
                    colref(0, "name"),
                    colref(1, "order_id"),
                    colref(1, "line_no"),
                ]),
            }
        );
        // USING merges columns: their order is the server's, so the expansion is not known.
        let fx = Fx::new(
            pg(),
            "SELECT * FROM customers c JOIN orders o USING (id)",
            &seed(),
        );
        let QueryShape::Select { items, .. } = shape(&fx) else {
            panic!("a SELECT has a shape");
        };
        assert!(matches!(
            items[0].kind,
            SelectItemKind::Star {
                range_var: None,
                expanded: Lookup::Unknown(_)
            }
        ));
        // A qualifier that names nothing: certain.
        let fx = Fx::new(pg(), "SELECT x.* FROM customers c", &seed());
        let QueryShape::Select { items, .. } = shape(&fx) else {
            panic!("a SELECT has a shape");
        };
        assert_eq!(
            items[0].kind,
            SelectItemKind::Star {
                range_var: None,
                expanded: Lookup::Missing(MissingReason::NotFound),
            }
        );
        // MySQL marks invisible columns the catalog view does not show: not known.
        let my = catalog(
            r#"{ "dialect": "mysql", "search_path": ["shop"], "schemas": [ { "name": "shop",
                 "relations": [ { "name": "t", "columns": [ { "name": "a", "type": "int" } ] } ] } ] }"#,
        );
        let fx = Fx::new(mysql(), "SELECT t.*, a FROM t", &my);
        let QueryShape::Select { items, .. } = shape(&fx) else {
            panic!("a SELECT has a shape");
        };
        assert!(matches!(
            items[0].kind,
            SelectItemKind::Star {
                range_var: Some(0),
                expanded: Lookup::Unknown(_)
            }
        ));
        assert_eq!(items[1].kind, SelectItemKind::ColumnRef(colref(0, "a")));
    });
}

#[test]
fn query_shape_marks_aggregates_and_expressions() {
    big(|| {
        let fx = Fx::new(
            pg(),
            "SELECT c.city, count(*) AS n, upper(c.email), c.id + 1, sum(c.id) OVER (), \
             (SELECT 1), w.k FROM customers c, (SELECT 1 AS k) w GROUP BY c.city, c.email, c.id",
            &seed(),
        );
        let QueryShape::Select { range_vars, items } = shape(&fx) else {
            panic!("a SELECT has a shape");
        };
        assert!(matches!(range_vars[1].relation, Lookup::Unknown(_)));
        let kinds: Vec<&SelectItemKind> = items.iter().map(|i| &i.kind).collect();
        assert_eq!(
            kinds,
            vec![
                &SelectItemKind::ColumnRef(colref(0, "city")),
                &SelectItemKind::Aggregate,
                &SelectItemKind::Expression,
                &SelectItemKind::Expression,
                // A window call is not an aggregate item.
                &SelectItemKind::Expression,
                &SelectItemKind::Expression,
                // A derived table's column is a column of its range variable.
                &SelectItemKind::ColumnRef(colref(1, "k")),
            ]
        );
        let names: Vec<Option<&str>> = items.iter().map(|i| i.output_name.as_deref()).collect();
        assert_eq!(
            names,
            vec![
                Some("city"),
                Some("n"),
                Some("upper"),
                None,
                Some("sum"),
                None,
                Some("k")
            ]
        );
        // An ambiguous column is no column reference of one range variable.
        let fx = Fx::new(pg(), "SELECT id FROM customers, orders", &seed());
        let QueryShape::Select { items, .. } = shape(&fx) else {
            panic!("a SELECT has a shape");
        };
        assert_eq!(items[0].kind, SelectItemKind::Expression);
    });
}

#[test]
fn query_shape_of_a_non_select_is_unknown() {
    big(|| {
        let cat = seed();
        for text in [
            "INSERT INTO customers (id) VALUES (1)",
            "UPDATE customers SET email = 'x'",
            "DELETE FROM customers",
            "SELECT id FROM customers UNION SELECT id FROM orders",
            "VALUES (1)",
            "TABLE customers",
            "SELECT id INTO newt FROM customers",
            "CREATE VIEW v AS SELECT id FROM customers",
        ] {
            let fx = Fx::new(pg(), text, &cat);
            assert_eq!(shape(&fx), QueryShape::Unknown, "{text}");
        }
        // Scopes of another statement give no shape.
        let a = Fx::new(pg(), "SELECT id FROM customers", &cat);
        let b = Fx::new(pg(), "SELECT email, id FROM customers c", &cat);
        assert_eq!(query_shape(&a.stmt(), &b.scopes, None), QueryShape::Unknown);
        assert_eq!(
            query_shape(&a.stmt(), &sql_resolve::ScopeTree::default(), None),
            QueryShape::Unknown
        );
    });
}
