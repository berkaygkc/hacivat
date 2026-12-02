# `correctness.unknown-column`: Bilinmeyen sütun

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `error` |
| Analiz düzeyi | Katalog: katalog anlık görüntüsü yokken kapalı |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

Sorgudaki hiçbir tablonun sahip olmadığı bir sütun başvurusu; tüm tabloların sütunları biliniyorsa bildirilir.

## Örnekler

Bildirilir:

```sql
SELECT nope FROM customers;
```

Bildirilmez:

```sql
SELECT city FROM customers;
```

## Notlar

PostgreSQL'de nitelenmiş bir `c.nope`, öznitelik gösterimiyle bir işlev çağrısı (`nope(c)`) olabilir; bu yüzden bildirilmez. SQLite'ta sütun olmayan çift tırnaklı bir ad metin olarak okunur; o da bildirilmez.

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.unknown-column` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.unknown-column` … `-- hacivat-ignore-end correctness.unknown-column` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
