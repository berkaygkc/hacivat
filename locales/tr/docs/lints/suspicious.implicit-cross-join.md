# `suspicious.implicit-cross-join`: Örtük çapraz birleştirme

| | |
|---|---|
| Grup | `suspicious` |
| Varsayılan önem | `info` (zayıf uyarı) |
| Analiz düzeyi | Anlamsal |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

FROM içinde virgülle birleştirilmiş ve hiçbir WHERE koşulunun bağlamadığı tablolar; birinin her satırı diğerinin her satırıyla eşleşir. Zayıf bir uyarıdır: çapraz birleştirme bazen istenen şeydir; bunu belirtmek için `CROSS JOIN` yazın.

## Örnekler

Bildirilir:

```sql
SELECT * FROM customers, orders;
```

Bildirilmez:

```sql
SELECT * FROM customers c, orders o WHERE o.customer_id = c.id;
SELECT * FROM customers CROSS JOIN orders;
```

## Notlar

Çözümleyicinin yerleştiremediği bir sütun her şeyi bağlayabilir; bu durumda hiçbir şey bildirilmez. `LATERAL` alt sorgular ve tablo işlevleri asla bildirilmez.

## Kapatma

Kendi satırındaki `-- hacivat-ignore suspicious.implicit-cross-join` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start suspicious.implicit-cross-join` … `-- hacivat-ignore-end suspicious.implicit-cross-join` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
