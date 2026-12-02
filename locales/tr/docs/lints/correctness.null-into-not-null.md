# `correctness.null-into-not-null`: NOT NULL sütuna NULL

| | |
|---|---|
| Grup | `correctness` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Katalog: katalog anlık görüntüsü yokken kapalı |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

NOT NULL olarak tanımlanmış bir sütun için `VALUES` içinde yazılmış ve sunucunun satırı reddedeceği bir `NULL` değeri.

## Örnekler

Bildirilir:

```sql
INSERT INTO customers(email, full_name) VALUES (NULL, 'Ada');
```

Bildirilmez:

```sql
INSERT INTO customers(email, full_name) VALUES ('ada@example.com', 'Ada');
```

## Notlar

Sunucunun NULL değerini bir değere çevirdiği ya da satırı tuttuğu durumlarda bildirilmez: MySQL ve MariaDB'de `AUTO_INCREMENT` ve `TIMESTAMP` sütunları, `INSERT IGNORE`, katı kip dışındaki çok satırlı eklemeler; SQLite'ta rowid takma adları, birincil anahtar sütunları, `INSERT OR IGNORE` ve varsayılan değeri olan bir sütuna `OR REPLACE`.

## Kapatma

Kendi satırındaki `-- hacivat-ignore correctness.null-into-not-null` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start correctness.null-into-not-null` … `-- hacivat-ignore-end correctness.null-into-not-null` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
