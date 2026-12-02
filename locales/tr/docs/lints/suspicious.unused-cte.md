# `suspicious.unused-cte`: Kullanılmayan CTE

| | |
|---|---|
| Grup | `suspicious` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Anlamsal |
| SQL lehçeleri | tümü |
| Düzeltme | Güvensiz: `unused-cte.remove` CTE'yi (tek CTE ise bütün `WITH` yan tümcesini) siler. Yalnızca siz seçtiğinizde uygulanır, "tümünü düzelt" ile asla uygulanmaz. CTE bir yorum içeriyorsa sunulmaz. |

İfadede hiçbir yerin başvurmadığı bir CTE.

## Örnekler

Bildirilir:

```sql
WITH x AS (SELECT 1) SELECT 2;
```

Bildirilmez:

```sql
WITH x AS (SELECT 1) SELECT * FROM x;
```

## Notlar

Veri değiştiren bir CTE (PostgreSQL `WITH d AS (DELETE …)`) başvurulsa da başvurulmasa da çalışır; bu yüzden asla bildirilmez. CTE olabilecek bir ad (büyük-küçük harfi farklı bir yazım, çözümleyicinin yerleştiremediği bir başvuru) kullanım sayılır.

## Kapatma

Kendi satırındaki `-- hacivat-ignore suspicious.unused-cte` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start suspicious.unused-cte` … `-- hacivat-ignore-end suspicious.unused-cte` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
