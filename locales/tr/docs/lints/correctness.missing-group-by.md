# `correctness.missing-group-by`: GROUP BY listesinde eksik sütun

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Anlamsal |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

Bir toplama işlevi ve düz bir sütun içeren, GROUP BY olmayan bir seçim listesi.

## Örnekler

Bildirilir:

```sql
SELECT city, count(*) FROM customers;
```

Bildirilmez:

```sql
SELECT city, count(*) FROM customers GROUP BY city;
```

## Notlar

MySQL ve MariaDB'de yalnızca oturumun `sql_mode` değerinin `ONLY_FULL_GROUP_BY` içerdiği biliniyorsa bildirilir. SQLite bu tür sorguları kabul eder; orada kuralı bir ayar kapatır.

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.missing-group-by` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.missing-group-by` … `-- hacivat-ignore-end correctness.missing-group-by` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
