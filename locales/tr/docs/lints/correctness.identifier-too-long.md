# `correctness.identifier-too-long`: 63 bayttan uzun ad

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Sözdizimi |
| SQL lehçeleri | PostgreSQL |
| Düzeltme | Yok |

63 bayttan uzun bir ad. PostgreSQL yalnızca ilk 63 baytı sessizce tutar; bu yüzden aynı biçimde başlayan iki uzun ad aynı nesneyi adlandırabilir.

## Örnekler

Bildirilir:

```sql
SELECT 1 AS a_name_that_goes_on_and_on_well_past_the_sixty_three_byte_limit;
```

Bildirilmez:

```sql
SELECT 1 AS a_short_name;
```

## Notlar

Karakter değil bayt sayılır: `ş` gibi bir harf iki bayt tutar.

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.identifier-too-long` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.identifier-too-long` … `-- hacivat-ignore-end correctness.identifier-too-long` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
