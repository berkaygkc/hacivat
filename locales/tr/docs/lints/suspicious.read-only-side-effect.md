# `suspicious.read-only-side-effect`: Salt okunur bağlantıda yan etki

| | |
|---|---|
| Grup | `suspicious` |
| Varsayılan önem | `error` |
| Analiz düzeyi | Sözdizimi (güvenlik sınıflandırıcısının okuması) |
| SQL lehçeleri | tümü |
| Düzeltme | Yok |

Güvenlik sınıflandırıcısının yalnızca okumaktan fazlasını yaptığını söylediği (yazan, şemayı değiştiren, bir yönetim komutu çalıştıran ya da etkileri okunamayan) bir ifade, salt okunur olarak işaretlenmiş bir bağlantıda. Çalıştırılması reddedilir; lint bunu siz yazarken söyler.

## Örnekler

Bildirilir:

```sql
-- on a read-only connection
UPDATE customers SET city = 'x' WHERE id = 1;
```

Bildirilmez:

```sql
-- on a read-only connection
SELECT * FROM customers;
```

## Notlar

Sınıflandırıcının kendi okumasını kullanır; bu yüzden yan etkili bir işlev çağıran bir `SELECT` de dahil olmak üzere, Çalıştır'ın reddettiği şeyle uyuşur.

## Kapatma

Kendi satırındaki `-- hacivat-ignore suspicious.read-only-side-effect` yorumu kuralı bir sonraki ifade için susturur (aynı satırda koddan sonra yazılırsa yalnızca o satırı); `-- hacivat-ignore-start suspicious.read-only-side-effect` … `-- hacivat-ignore-end suspicious.read-only-side-effect` bir aralığı susturur. Kuralın düzeyi (`off`, `info`, `warning`, `error`) bir ayardır; bir projenin `.hacivat/sql.toml` dosyası da bunu belirleyebilir.
