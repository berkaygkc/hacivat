# `destructive.join-without-on`: Hedefte koşulsuz birleştirme

| | |
|---|---|
| Grup | `destructive` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Sözdizimi |
| SQL lehçeleri | PostgreSQL, MySQL, MariaDB (UPDATE ve DELETE birleştirme aldığında) |
| Düzeltme | Yok |

Koşulları, değiştirdiği tablonun satırlarını hiç sınırlamayan bir birleştirme üzerindeki `UPDATE` ya da `DELETE`; her satır değişebilir. Güvenlik denetiminin verdiği gerekçeyle aynıdır (SQL-SAFE-07 `JoinWithoutOn`).

## Örnekler

Bildirilir:

```sql
-- MySQL
DELETE o FROM orders o JOIN customers c;
```

Bildirilmez:

```sql
-- MySQL
DELETE o FROM orders o JOIN customers c ON c.id = o.customer_id WHERE c.is_active = 0;
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore destructive.join-without-on` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start destructive.join-without-on` … `-- hacivat-ignore-end destructive.join-without-on` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
