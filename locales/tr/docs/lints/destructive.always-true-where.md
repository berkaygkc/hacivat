# `destructive.always-true-where`: Her zaman doğru olan WHERE

| | |
|---|---|
| Grup | `destructive` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Sözdizimi |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

WHERE koşulu her satır için doğru olan bir `UPDATE` ya da `DELETE` (`1 = 1`, `TRUE`, `'a' = 'a'`, `NULL IS NULL`, `… OR 1 = 1`, tablonun hiçbir sütununu okumayan bir koşul). Güvenlik denetiminin verdiği gerekçeyle aynıdır (SQL-SAFE-07 `AlwaysTrue`).

## Örnekler

Bildirilir:

```sql
UPDATE customers SET city = 'x' WHERE 1 = 1;
DELETE FROM audit_log WHERE NULL IS NULL;
```

Bildirilmez:

```sql
UPDATE customers SET city = 'x' WHERE id = 1;
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore destructive.always-true-where` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start destructive.always-true-where` … `-- hacivat-ignore-end destructive.always-true-where` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
