# `style.identifier-needs-quoting`: Tırnak gerektiren ad

| | |
|---|---|
| Grup | `style` |
| Varsayılan önem | `warning` |
| Analiz düzeyi | Sözdizimi (sözdizimi hatası olan ifadelerde de) |
| SQL lehçeleri | PostgreSQL, MySQL, MariaDB, SQLite |
| Düzeltme | Güvenli: `identifier-needs-quoting.quote` sözcüğü, sunucunun adı sakladığı biçimde tırnak içine alır (PostgreSQL ve SQLite'ta `"select"`, MySQL ve MariaDB'de ters tırnak; PostgreSQL çıplak sözcüğü önce küçük harfe çevirir). Düzeltme doğrulanır. |

Bir adın gelmesi gereken yerde tırnaksız yazılmış ayrılmış bir sözcük: sunucu bunu reddeder.

## Örnekler

Bildirilir:

```sql
CREATE TABLE "select"(id int);
SELECT * FROM select;
```

Bildirilmez:

```sql
SELECT * FROM "select";
```

## Kapatma

Kendi satırındaki `-- hacivat-ignore style.identifier-needs-quoting` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start style.identifier-needs-quoting` … `-- hacivat-ignore-end style.identifier-needs-quoting` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
