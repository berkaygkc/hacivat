# `destructive.delete-without-where`: WHERE olmadan DELETE

| | |
|---|---|
| Grup | `destructive` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Sözdizimi |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

WHERE yan tümcesi olmayan bir `DELETE`: tablonun her satırını siler. Güvenlik denetiminin çalıştırmadan önce verdiği gerekçeyle aynıdır (SQL-SAFE-07 `NoWhere`); çalıştırmak yine onay ister.

## Örnekler

Bildirilir:

```sql
DELETE FROM audit_log;
WITH x AS (SELECT 1) DELETE FROM audit_log;
```

Bildirilmez:

```sql
DELETE FROM audit_log WHERE happened_at < now() - interval '1 year';
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore destructive.delete-without-where` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start destructive.delete-without-where` … `-- hacivat-ignore-end destructive.delete-without-where` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
