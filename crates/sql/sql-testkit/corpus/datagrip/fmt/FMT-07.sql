-- FX-FMT-01  formatter input (PostgreSQL)
select
    c.id,
    c.full_name as name,
    count(o.id) cnt
from customers c
left join orders o
    on o.customer_id = c.id and o.status in ('paid', 'shipped')
where c.is_active and (c.city = 'Ankara' or c.city is null)
group by c.id, c.full_name
having count(o.id) > 0
order by cnt desc, name
limit 10;

insert into order_items (order_id, line_no, sku, qty, unit_price)
values
    (1, 3, 'SKU-1', 1,  12.5),
    (1, 4, 'SKU-3', 10, 0),
    (3, 2, 'SKU-2', 1,  249.9);

create table t_fmt (
    id int primary key,
    name varchar(100) not null default 'x',
    created timestamptz default now(),
    constraint t_fmt_name_uk unique (name)
);

update products
set
    price = price * 1.1,
    title = title || ' (yeni)'
where sku in (select sku from order_items group by sku having sum(qty) > 3);

select
    case when price > 100 then 'high' when price > 10 then 'mid' else 'low' end as band,
    count(*)
from products
group by 1;
