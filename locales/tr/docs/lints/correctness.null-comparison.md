# `correctness.null-comparison`: NULL ile karşılaştırma

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Sözdizimi |
| SQL lehçeleri | tümü |
| Düzeltme | Güvenli: `null-comparison.is-null`, `= NULL` ifadesini `IS NULL` yapar; `null-comparison.is-not-null`, `<> NULL` ve `!= NULL` ifadelerini `IS NOT NULL` yapar. Düzeltme doğrulanır: düzeltilmiş ifade özgün ifadeden yalnızca bu sözcükle ayrılır. |

`x = NULL` ve `x <> NULL` hiçbir zaman doğru olmaz (sonuçları NULL'dur); bu yüzden bunları içeren bir WHERE koşulu hiçbir satırı tutmaz. `==` yalnızca SQLite'ta sayılır; orada `=` anlamına gelir.

## Örnekler

Bildirilir:

```sql
SELECT a FROM t WHERE b = NULL;
```

Bildirilmez:

```sql
SELECT a FROM t WHERE b IS NULL;
SELECT a FROM t WHERE b <=> NULL;
```

## Notlar

MySQL ve MariaDB'de, anlamı `sql_mode` ayarına bağlı olan `||` işlecinin yanında düzeltme yalnızca oturumun `sql_mode` değeri bilindiğinde sunulur.

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.null-comparison` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.null-comparison` … `-- hacivat-ignore-end correctness.null-comparison` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
