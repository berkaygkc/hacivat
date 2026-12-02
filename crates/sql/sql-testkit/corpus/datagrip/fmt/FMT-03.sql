-- FX-FMT-01  formatter input (PostgreSQL)
SELECT
    c.id,
    c.full_name AS name,
    count(o.id) cnt
FROM customers c
LEFT JOIN orders o
    ON o.customer_id = c.id AND o.status IN ('paid', 'shipped')
WHERE c.is_active AND (c.city = 'Ankara' OR c.city IS NULL)
GROUP BY c.id, c.full_name
HAVING count(o.id) > 0
ORDER BY cnt DESC, name
LIMIT 10;

INSERT INTO order_items (order_id, line_no, sku, qty, unit_price)
VALUES
    (1, 3, 'SKU-1', 1,  12.5),
    (1, 4, 'SKU-3', 10, 0),
    (3, 2, 'SKU-2', 1,  249.9);

CREATE TABLE t_fmt (
    id      int          PRIMARY KEY,
    name    varchar(100) NOT NULL DEFAULT 'x',
    created timestamptz  DEFAULT now(),
    CONSTRAINT t_fmt_name_uk UNIQUE (name)
);

UPDATE products
SET
    price = price * 1.1,
    title = title || ' (yeni)'
WHERE sku IN (SELECT sku FROM order_items GROUP BY sku HAVING sum(qty) > 3);

SELECT
    CASE WHEN price > 100 THEN 'high' WHEN price > 10 THEN 'mid' ELSE 'low' END AS band,
    count(*)
FROM products
GROUP BY 1;
