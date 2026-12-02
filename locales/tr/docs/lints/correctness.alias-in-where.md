# `correctness.alias-in-where`: WHERE içinde seçim takma adı

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `error` |
| Analiz düzeyi | Anlamsal |
| SQL lehçeleri | PostgreSQL, MySQL, MariaDB, SQL Server, Oracle (SQLite buna izin verir) |
| Düzeltme | Yok |

WHERE içinde geçen, aynı sorgunun seçim listesindeki bir takma ad olan ve tablolarının hiçbir sütunu olmayan bir ad. Sunucu WHERE yan tümcesini seçim listesinden önce okur; bu yüzden takma ad orada henüz yoktur.

## Örnekler

Bildirilir:

```sql
SELECT full_name AS n FROM customers WHERE n = 'Ada';
```

Bildirilmez:

```sql
SELECT full_name AS n FROM customers WHERE full_name = 'Ada';
SELECT full_name AS n FROM customers ORDER BY n;
```

## Notlar

Sorgudaki bir tabloda aynı adda bir sütun varsa WHERE o sütunu okur ve hiçbir şey bildirilmez. Tabloların sütunları bilinmiyorsa da hiçbir şey bildirilmez. MySQL ve MariaDB'de `_rowid` (tamsayı birincil anahtar) olabilecek bir ad asla bildirilmez.

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.alias-in-where` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.alias-in-where` … `-- hacivat-ignore-end correctness.alias-in-where` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
