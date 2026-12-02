# `correctness.unknown-relation`: Bilinmeyen tablo ya da görünüm

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `error` |
| Analiz düzeyi | Katalog: katalog anlık görüntüsü yokken kapalı |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

Kataloğun kesinlikle içermediği bir tablo, görünüm ya da `INSERT` hedefi. Ad, sunucunun arayacağı gibi aranır: ifadenin CTE'leri, oturumun arama yolu, aynı betiğin daha önce oluşturduğu tablolar, katalog anlık görüntüsü ve yerleşik nesneler. Bunlardan biri bilinmiyorsa (yüklenmemiş bir şema, henüz bilinmeyen bir arama yolu, etkileri okunamayan önceki bir ifade) kural hiçbir şey söylemez: yalnızca kesin olanı bildirir.

## Örnekler

Bildirilir:

```sql
SELECT * FROM nope_table;
```

Bildirilmez:

```sql
SELECT * FROM customers;
WITH x AS (SELECT 1) SELECT * FROM x;
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.unknown-relation` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.unknown-relation` … `-- hacivat-ignore-end correctness.unknown-relation` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
