# `correctness.set-op-column-count`: Küme işleminde sütun sayısı farklı

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `error` |
| Analiz düzeyi | Anlamsal |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

`UNION`, `INTERSECT` ya da `EXCEPT` ile birleşen ve ilk sorgudan farklı sayıda sütun döndüren bir sorgu; tüm genişlikler metinden biliniyorsa bildirilir.

## Örnekler

Bildirilir:

```sql
SELECT 1 UNION SELECT 2, 3;
```

Bildirilmez:

```sql
SELECT 1 UNION SELECT 2;
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.set-op-column-count` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.set-op-column-count` … `-- hacivat-ignore-end correctness.set-op-column-count` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
