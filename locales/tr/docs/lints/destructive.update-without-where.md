# `destructive.update-without-where`: WHERE olmadan UPDATE

| | |
|---|---|
| Grup | `destructive` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Sözdizimi |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

WHERE yan tümcesi olmayan bir `UPDATE`: tablonun her satırını değiştirir. Güvenlik denetiminin çalıştırmadan önce verdiği gerekçeyle aynıdır (SQL-SAFE-07 `NoWhere`).

## Örnekler

Bildirilir:

```sql
UPDATE customers SET city = 'x';
```

Bildirilmez:

```sql
UPDATE customers SET city = 'x' WHERE id = 1;
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore destructive.update-without-where` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start destructive.update-without-where` … `-- hacivat-ignore-end destructive.update-without-where` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
