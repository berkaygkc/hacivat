# `correctness.insert-into-generated`: Üretilen sütuna değer

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Katalog: katalog anlık görüntüsü yokken kapalı |
| SQL lehçeleri | PostgreSQL, MySQL, MariaDB, SQLite |
| Düzeltme | Yok |

Bir `INSERT` sütun listesinde yer alan ve değerini sunucunun kendisinin hesapladığı bir sütun (üretilen bir sütun ya da `OVERRIDING` olmadan `GENERATED ALWAYS AS IDENTITY`); her satır ona `DEFAULT` vermiyorsa bildirilir.

## Örnekler

Bildirilir:

```sql
INSERT INTO order_items(order_id, line_no, line_total) VALUES (1, 1, 10);
```

Bildirilmez:

```sql
INSERT INTO order_items(order_id, line_no, line_total) VALUES (1, 1, DEFAULT);
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.insert-into-generated` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.insert-into-generated` … `-- hacivat-ignore-end correctness.insert-into-generated` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
