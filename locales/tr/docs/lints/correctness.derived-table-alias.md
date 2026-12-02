# `correctness.derived-table-alias`: Takma adsız türetilmiş tablo

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `error` |
| Analiz düzeyi | Sözdizimi |
| SQL lehçeleri | MySQL, MariaDB, 16 öncesi PostgreSQL |
| Düzeltme | Güvenli: `derived-table-alias.add-alias`, `AS t1` ekler (ifadenin kullanmadığı ilk `tN` adı). |

FROM içinde takma adı olmayan ve bu sunucuların reddettiği bir alt sorgu.

## Örnekler

Bildirilir:

```sql
SELECT * FROM (SELECT 1);
```

Bildirilmez:

```sql
SELECT * FROM (SELECT 1) AS t1;
```

## Notlar

PostgreSQL 16 takma adı isteğe bağlı yaptı; PostgreSQL sürümü bilinmiyorsa kural hiçbir şey söylemez.

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.derived-table-alias` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.derived-table-alias` … `-- hacivat-ignore-end correctness.derived-table-alias` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
