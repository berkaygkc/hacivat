# `correctness.insert-values-count`: Yanlış sayıda değer

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `error` |
| Analiz düzeyi | Katalog: katalog anlık görüntüsü yokken kapalı |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

Yazdığı sütunlardan daha fazla ya da daha az değer içeren bir `INSERT` satırı (ya da `INSERT … SELECT`): listelenen sütunlar ya da liste yoksa tablonun sütunları.

## Örnekler

Bildirilir:

```sql
INSERT INTO warehouses(code, name) VALUES ('A');
```

Bildirilmez:

```sql
INSERT INTO warehouses(code, name) VALUES ('A', 'Main');
```

## Notlar

Sütun listesi yokken PostgreSQL, MySQL ve MariaDB daha az değeri kabul eder (ilk sütunlar yazılır); bu yüzden orada yalnızca fazla değer bildirilir.

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.insert-values-count` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.insert-values-count` … `-- hacivat-ignore-end correctness.insert-values-count` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
