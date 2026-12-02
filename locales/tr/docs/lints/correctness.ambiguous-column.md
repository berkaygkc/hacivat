# `correctness.ambiguous-column`: Belirsiz sütun

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `error` |
| Analiz düzeyi | Anlamsal |
| SQL lehçeleri | tümü |
| Düzeltme | Güvenli: `ambiguous-column.qualify` sütunun önüne tablolardan birinin adını yazar. Sütuna sahip her tablo için bir düzeltme sunulur ve seçimi siz yaparsınız; "tümünü düzelt" sizin yerinize seçmez. |

Sorgudaki birden fazla tabloda bulunan, tablo adıyla nitelenmemiş bir sütun.

## Örnekler

Bildirilir:

```sql
SELECT id FROM customers JOIN orders ON orders.customer_id = customers.id;
```

Bildirilmez:

```sql
SELECT customers.id FROM customers JOIN orders ON orders.customer_id = customers.id;
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.ambiguous-column` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.ambiguous-column` … `-- hacivat-ignore-end correctness.ambiguous-column` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
