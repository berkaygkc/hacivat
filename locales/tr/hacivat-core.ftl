### Core texts shared with other binaries: database and error explanations.
### Append-only: each task adds a block headed `## <task slug>`.

## m2a-t10-errors

# Connect errors (HV-CONN-03). The five mock texts (auth.invalid, network.dns, tls.untrusted,
# config.unknown_database, server.unsupported_version) are NOTES.md's Turkish column; the rest
# are new. Every entry waits for the PO's review.

# Review: PO
error-conn-network-dns-title = { $host } bulunamadı.
# Review: PO
error-conn-network-dns-body = Bu Mac sunucu adını çözümleyemedi. Yazımı denetleyin; sunucu özel bir ağdaysa VPN'e bağlanın.

# Review: PO
error-conn-network-refused-title = { $host } sunucusu { $port } numaralı bağlantı noktasında bağlantıyı reddetti.
# Review: PO
error-conn-network-refused-body = Sunucuya ulaşılabiliyor, ama bu bağlantı noktasında bağlantıyı kabul eden bir şey yok. Bağlantı noktasını ve veritabanı sunucusunun çalışıp ağ bağlantılarını kabul ettiğini denetleyin.

# Review: PO
error-conn-network-timeout-title = { $host } zamanında yanıt vermedi.
# Review: PO
error-conn-network-timeout-body = Bağlantı denemesi zaman aşımına uğradı. Sunucu meşgul olabilir ya da bir güvenlik duvarı bağlantıyı düşürüyor olabilir. Yeniden deneyin ya da sunucu adını ve bağlantı noktasını denetleyin.

# Review: PO
error-conn-network-reset-title = { $host } bağlantıyı kapattı.
# Review: PO
error-conn-network-reset-body = Bağlantı, Hacivat oturum açamadan kesildi. Sunucu yeniden başlamış ya da bir güvenlik duvarı veya vekil sunucu bağlantıyı kapatmış olabilir. Yeniden deneyin.

# Review: PO
error-conn-network-unreachable-title = { $host } sunucusuna bu Mac'ten ulaşılamıyor.
# Review: PO
error-conn-network-unreachable-body = Sunucuya giden bir ağ yolu yok. Ağ bağlantınızı denetleyin; sunucu özel bir ağdaysa VPN'e bağlanın.

# Review: PO
error-conn-network-ipv6-unavailable-title = { $host } sunucusuna yalnızca IPv6 ile ulaşılabiliyor.
# Review: PO
error-conn-network-ipv6-unavailable-body = Sunucunun yalnızca IPv6 adresleri var ve bu ağ IPv6 taşımıyor. Başka bir ağ deneyin ya da varsa sunucunun IPv4 adresini kullanın.

# Review: PO
error-conn-tls-handshake-title = { $host } ile güvenli bağlantı kurulamadı.
# Review: PO
error-conn-tls-handshake-body = Hacivat ile sunucu şifreleme konusunda anlaşamadı. Bağlantının TLS ayarlarını denetleyin; nedeni teknik ayrıntılarda.

# Review: PO
error-conn-tls-untrusted-title = { $host }, bu Mac'in güvenmediği bir sertifika gönderdi.
# Review: PO
# m2b-t14-pipeline (named exception): back to the approved mock text (`err-tls-b`).
error-conn-tls-untrusted-body = Kendinden imzalı ya da şirketinizin kendi CA'sınca verilmiş olabilir. Güvenmeden önce inceleyin.

# Review: PO
error-conn-tls-hostname-title = { $host } sunucusunun sertifikası başka bir ad için verilmiş.
# Review: PO
error-conn-tls-hostname-body = Sunucunun sertifikası, Hacivat'ın bağlandığı adı kapsamıyor. Sertifikada yazan bir adla bağlanın; örneğin IP adresi ya da takma ad yerine sunucunun tam alan adıyla.

# Review: PO
error-conn-tls-protocol-title = { $host } ile güvenli bağlantı bir güvenlik denetiminden geçemedi.
# Review: PO
error-conn-tls-protocol-body = Sunucu, Hacivat'ın kabul etmediği bir TLS sürümü kullanıyor ya da doğrulanamayan şifreli veri gönderdi. Hacivat TLS 1.2 veya sonrasını gerektirir. Sunucu güncelse ağdaki bir şey bağlantıya müdahale ediyor olabilir.

# Review: PO
error-conn-tls-client-cert-required-title = { $host } bir istemci sertifikası istiyor.
# Review: PO
error-conn-tls-client-cert-required-body = Sunucu yalnızca kendi sertifikasını sunan bağlantıları kabul ediyor. İstemci sertifikasını ve anahtarını bağlantının TLS ayarlarına ekleyin.

# Review: PO
error-conn-tls-not-supported-by-server-title = { $host } şifreli bağlantı sunmuyor.
# Review: PO
error-conn-tls-not-supported-by-server-body = Bu bağlantı TLS gerektiriyor ama sunucu desteklemiyor. Sunucuda TLS'i açın ya da ağ özel ve güvenilirse bağlantının TLS kipini değiştirin.

# Review: PO
error-conn-auth-invalid-title = Sunucu { $user } kullanıcısının parolasını reddetti.
# Review: PO
error-conn-auth-invalid-body = Parola değişmiş ya da süresi dolmuş olabilir. Hesap kilitlenmesin diye Hacivat 3 denemeden sonra durur.

# Review: PO
error-conn-auth-expired-title = { $user } kullanıcısının parolasının süresi doldu.
# Review: PO
error-conn-auth-expired-body = Sunucu, bu hesap oturum açmadan önce yeni bir parola istiyor. Parolayı başka bir araçla değiştirin ya da veritabanı yöneticinize başvurun, sonra yeni parolayı buraya girin.

# Review: PO
error-conn-auth-locked-title = { $user } hesabı kilitli.
# Review: PO
error-conn-auth-locked-body = Sunucu bu hesabın oturum açmasına izin vermiyor; genellikle çok sayıda başarısız denemeden sonra ya da bir yönetici kilitlediği için. Kilidi açması için veritabanı yöneticinize başvurun.

# Review: PO
error-conn-auth-method-unsupported-title = Sunucu, { $user } kullanıcısından Hacivat'ın kullanamadığı bir yöntemle oturum açmasını istiyor.
# Review: PO
error-conn-auth-method-unsupported-body = Hesap, Hacivat'ın bu bağlantı üzerinden desteklemediği bir kimlik doğrulama yöntemi kullanıyor. Bazı yöntemler yalnızca şifreli bağlantıda çalışır: TLS'i açmayı deneyin ya da hesabın hangi yöntemi kullandığını veritabanı yöneticinize sorun.

# Review: PO
error-conn-authz-database-title = { $user } kullanıcısının { $db } veritabanını açma izni yok.
# Review: PO
error-conn-authz-database-body = Sunucu bu hesabın buradan bu veritabanına bağlanmasına izin vermiyor. Erişim için veritabanı yöneticinize başvurun ya da hesabın açabildiği bir veritabanı seçin.

# Review: PO
error-conn-config-invalid-title = { $engine ->
        [SQLite] { $file } bir SQLite veritabanı değil.
       *[other] { $name } bağlantısının ayarları kullanılamıyor.
    }
# Review: PO
error-conn-config-invalid-body = { $engine ->
        [SQLite] Dosya var ama bir veritabanına benzemiyor. Doğru dosyayı seçtiğinizi denetleyin; başka türde bir dosya ya da bozuk olabilir.
       *[other] Bağlantıdaki bir ayar olduğu gibi kullanılamıyor. Hangisi olduğu teknik ayrıntılarda yazıyor; düzeltmek için bağlantıyı düzenleyin.
    }

# Review: PO
error-conn-config-unknown-database-title = { $engine ->
        [SQLite] { $file } açılamadı.
        [MySQL] { $host } üzerinde { $db } adlı bir veritabanı yok ya da { $user } kullanıcısı ona erişemiyor.
        [MariaDB] { $host } üzerinde { $db } adlı bir veritabanı yok ya da { $user } kullanıcısı ona erişemiyor.
       *[other] { $host } üzerinde { $db } adlı bir veritabanı yok.
    }
# Review: PO
error-conn-config-unknown-database-body = { $engine ->
        [SQLite] Dosya taşınmış ya da silinmiş olabilir veya bu Mac bulunduğu klasörü okuyamıyor. Yolu denetleyin ya da dosyayı yeniden seçin.
       *[other] Oturum açıldı. { $user } kullanıcısının erişebildiği veritabanları:
    }

# Review: PO
error-conn-server-too-many-connections-title = { $host } sunucusunda boş bağlantı kalmadı.
# Review: PO
error-conn-server-too-many-connections-body = Sunucu bağlantı sınırına ulaştı. Biraz sonra yeniden deneyin ya da artık gerekmeyen bağlantıları kapatın.

# Review: PO
error-conn-server-starting-title = { $host } hâlâ başlatılıyor.
# Review: PO
error-conn-server-starting-body = Veritabanı sunucusu çalışıyor ama henüz bağlantılara hazır değil. Biraz sonra yeniden deneyin.

# Review: PO
error-conn-server-shutdown-title = { $host } kapanıyor.
# Review: PO
error-conn-server-shutdown-body = Veritabanı sunucusu duruyor ya da bir yönetici oturumu sonlandırdı. Sunucu yeniden açılınca tekrar bağlanın.

# Review: PO
error-conn-server-read-only-title = { $engine ->
        [SQLite] { $file } yalnızca okunabiliyor.
       *[other] { $host } yalnızca okumaya izin veriyor.
    }
# Review: PO
error-conn-server-read-only-body = { $engine ->
        [SQLite] Hacivat bu dosyaya ya da bulunduğu klasöre yazamıyor. Dosyanın izinlerini denetleyin ya da yazabileceğiniz bir kopyasını açın.
       *[other] Sunucu salt okunur kipte; örneğin bir kopya (replica) olduğu için. Değişiklik yapmak için birincil sunucuya bağlanın.
    }

# Review: PO
error-conn-server-unsupported-version-title = { $host }, Hacivat'ın desteklemediği { $engine } { $version } sürümünü çalıştırıyor.
# Review: PO
error-conn-server-unsupported-version-body = { $engine ->
        [MySQL] Hacivat MySQL 8.0 ve sonrasını destekler.
        [MariaDB] Hacivat MariaDB 10.6 ve sonrasını destekler.
       *[other] Hacivat PostgreSQL 14 ve sonrasını destekler.
    } Şema okuma ve güvenlik denetimleri daha yeni sistem kataloglarına dayanır.

# Review: PO
error-conn-cancelled-title = { $name } bağlantısı iptal edildi.
# Review: PO
error-conn-cancelled-body = Hiçbir şey değişmedi. Hazır olduğunuzda yeniden bağlanın.

# Review: PO
error-conn-internal-title = { $name } bağlantısı kurulurken bir sorun oluştu.
# Review: PO
error-conn-internal-body = Hacivat beklemediği bir hatayla karşılaştı. Sunucunun mesajı teknik ayrıntılarda; sorunu bildirirken bunları kopyalayın.

## m2b-t14-pipeline

# Connect errors that M2b reaches (Task 2 NOTES, Turkish column; ssh.host_key_unknown is new).
# Every entry waits for the PO's review.

# Review: PO
error-conn-tls-pin-changed-title = { $host }, sabitlenenden farklı bir sertifika gönderdi.
# Review: PO
error-conn-tls-pin-changed-body = Hacivat oturum açmadan önce durdu. Sabitlemeyi değiştirmeden önce yeni parmak izini sunucuyu yöneten kişiyle karşılaştırın.

# Review: PO
error-conn-ssh-host-key-unknown-title = Hacivat { $hop_host } sunucusunun anahtarını henüz tanımıyor.
# Review: PO
error-conn-ssh-host-key-unknown-body = Bu Mac bu SSH sunucusuna daha önce bağlanmadı ve bağlantı anahtarına güvenip güvenmeyeceğinizi sormadı. Anahtarı incelemek için yeniden deneyin ya da bağlantının sunucu anahtarı ayarını denetleyin.

# Review: PO
error-conn-ssh-host-key-changed-title = { $hop_host } sunucusunun anahtarı değişti.
# Review: PO
error-conn-ssh-host-key-changed-body = Hacivat oturum açmadan önce durdu. Güvenmeden önce yeni anahtarı inceleyin.

# Review: PO
error-conn-ssh-auth-title = { $hop_host }, SSH oturumunu reddetti.
# Review: PO
error-conn-ssh-auth-body = Hacivat bu bağlantının izin verdiği oturum açma yöntemlerini denedi. Açık anahtarınızın o sunucudaki ~/.ssh/authorized_keys dosyasında olduğunu denetleyin ya da başka bir oturum açma yöntemi seçin.

# Review: PO
error-conn-ssh-channel-open-title = { $hop_host } tünellere izin vermiyor (AllowTcpForwarding)
# Review: PO
error-conn-ssh-channel-open-body = { $hop_host } oturumu açıldı, ancak sunucu bağlantıyı { $host } adresine iletmeyi reddetti. Yöneticisinden TCP iletimine, PermitOpen ayarlıysa { $host } adresine de izin vermesini isteyin.

# Review: PO
error-conn-ssh-agent-unavailable-title = Hacivat ssh-agent'a ulaşamıyor.
# Review: PO
error-conn-ssh-agent-unavailable-body = Bu bağlantı { $hop_host } oturumunu ssh-agent'taki anahtarlarla açar, ancak Hacivat için SSH_AUTH_SOCK ayarlı değil. Ajanı başlatıp anahtarınızı ssh-add ile ekleyin ya da bağlantının SSH ayarlarında bir anahtar dosyası seçin.

# Review: PO
error-conn-ssh-host-key-revoked-title = { $hop_host }, iptal edilmiş olarak işaretli bir anahtar gönderdi.
# Review: PO
error-conn-ssh-host-key-revoked-body = Hacivat iptal edilmiş bir anahtarla asla bağlanmaz. Sunucunun güncel anahtarını yöneticisinden isteyin.

# Review: PO
error-conn-auth-insecure-method-title = Sunucu parolayı bu bağlantıda güvenli olmayan bir biçimde istedi.
# Review: PO
error-conn-auth-insecure-method-body-tls = Bağlantı şifreli, ancak sertifika doğrulanmadığı için Hacivat parolanın { $host } sunucusuna ulaşacağından emin olamıyor ve parolayı göndermedi. Sertifikayı inceleyip sabitleyin, sonra yeniden bağlanın.
# Review: PO
error-conn-auth-insecure-method-body-plain = Bağlantı şifreli değil; parola ağda başkalarının okuyabileceği ya da yeniden kullanabileceği bir biçimde taşınırdı. Hacivat parolayı göndermedi. Sunucuda TLS'i açın ya da bu ağda riski kabul ediyorsanız Şifreleme'yi Kapalı yapın.
# Review: PO
error-conn-auth-insecure-method-body = { error-conn-auth-insecure-method-body-plain }

## m3a-t15-sqlite-typed

# Review: PO
error-exec-sqlite-busy-hint = Bu veritabanı dosyası başka bir program tarafından kilitlenmiş. O program dosyayla işini bitirince ifadeyi yeniden çalıştırın.

## m3a-t23-exec

# Review: PO
exec-dur-ms = { $ms } ms
# Review: PO
exec-dur-s = { $s } sn
# Review: PO
exec-dur-min = { $min } dk
# Review: PO
exec-dur-min-s = { $min } dk { $s } sn
# Review: PO
exec-size-kb = { $n } KB
# Review: PO
exec-size-mb = { $n } MB
# Review: PO
exec-size-gb = { $n } GB
# Review: PO
exec-rows-retrieved = { $rows } satır alındı ({ $duration })
# Review: PO
exec-rows-retrieved-more = { $rows } satır alındı ({ $duration }); devamı var
# Review: PO
exec-rows-affected = { $rows } satır etkilendi ({ $duration })
# Review: PO
exec-completed = Tamamlandı ({ $duration })
# Review: PO
exec-tx-committed = Transaction commit edildi
# Review: PO
exec-tx-rolled-back = Transaction rollback edildi
# Review: PO
exec-summary = { $total } ifadeden { $executed } tanesi çalıştı, { $failed } tanesi başarısız oldu ({ $duration })
# Review: PO
exec-error = { $n }. ifade başarısız oldu
# Review: PO
exec-cancelled = { $duration } sonra iptal edildi
# Review: PO
exec-more-result-sets = { $skipped } sonuç kümesi daha okundu ve gösterilmedi; yalnızca ilki tutulur.
# Review: PO
exec-deny-read-only-input = Gönderilmedi: bu konsol salt okunur ve ifade veriyi ya da şemayı değiştirebilir.
# Review: PO
exec-deny-read-only-transaction = Gönderilmedi: salt okunur bir konsol transaction başlatamaz ya da bitiremez.
# Review: PO
exec-deny-read-only-protocol = Durduruldu: sunucu, salt okunur transaction'ın içinde bir yazma bildirdi.
# Review: PO
exec-deny-read-only-engine = Sunucu, transaction salt okunur olduğu için ifadeyi reddetti.
# Review: PO
exec-deny-read-only-function = Gönderilmedi: ifade, etkileri rollback ile geri alınamayan bir fonksiyon çağırıyor.
# Review: PO
exec-events-dropped = { $n } olay gösterilmedi
# Review: PO
exec-copy-unsupported = Gönderilmedi: COPY … FROM STDIN ve TO STDOUT, istemcinin veri aktarmasını gerektirir; konsollar bunu yapmaz.
# Review: PO
exec-not-started = Hiçbir şey çalışmadı.
# Review: PO
cursor-closed-session-needed = { $rows } satırdan sonra imleç kapandı: oturum başka bir ifade için gerekiyordu.
# Review: PO
cursor-closed-idle-timeout = { $rows } satırdan sonra imleç kapandı: { $duration } boyunca boşta kaldı.
# Review: PO
cursor-closed-tab-closed = { $rows } satırdan sonra imleç kapandı: sekmesi kapatıldı.
# Review: PO
cursor-closed-tx-ended = { $rows } satırdan sonra imleç kapandı: ait olduğu transaction sona erdi.
# Review: PO
cursor-closed-user-closed = { $rows } satırdan sonra imleç kapatıldı.
# Review: PO
cursor-closed-memory-limit = { $rows } satırdan sonra imleç kapandı: bellek sınırına ulaşıldı.
# Review: PO
cursor-closed-connection-lost = { $rows } satırdan sonra imleç kapandı: bağlantı koptu.
# Review: PO
cursor-closed-server-terminated = { $rows } satırdan sonra imleç kapandı: sunucu sorguyu bir hatayla durdurdu.
# Review: PO
cursor-closed-cancelled = { $rows } satırdan sonra imleç kapandı: getirme durduruldu.
# Review: PO
cursor-closed-enforcement-gap = { $rows } satırdan sonra imleç kapandı: salt okunur koruma oturumu kapattı.
# Review: PO
cursor-closed-rolled-back = Hacivat'ın transaction'ı rollback edildi.
# Review: PO
cursor-closed-session-needed-rolled-back = { $rows } satırdan sonra imleç kapandı: oturum başka bir ifade için gerekiyordu. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-idle-timeout-rolled-back = { $rows } satırdan sonra imleç kapandı: { $duration } boyunca boşta kaldı. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-tab-closed-rolled-back = { $rows } satırdan sonra imleç kapandı: sekmesi kapatıldı. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-tx-ended-rolled-back = { $rows } satırdan sonra imleç kapandı: ait olduğu transaction sona erdi. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-user-closed-rolled-back = { $rows } satırdan sonra imleç kapatıldı. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-memory-limit-rolled-back = { $rows } satırdan sonra imleç kapandı: bellek sınırına ulaşıldı. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-connection-lost-rolled-back = { $rows } satırdan sonra imleç kapandı: bağlantı koptu. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-server-terminated-rolled-back = { $rows } satırdan sonra imleç kapandı: sunucu sorguyu bir hatayla durdurdu. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-cancelled-rolled-back = { $rows } satırdan sonra imleç kapandı: getirme durduruldu. { cursor-closed-rolled-back }
# Review: PO
cursor-closed-enforcement-gap-rolled-back = { $rows } satırdan sonra imleç kapandı: salt okunur koruma oturumu kapattı. { cursor-closed-rolled-back }
# Review: PO
exec-error-server = Sunucu ifadeyi reddetti.
# Review: PO
exec-error-connection-lost = Bağlantı koptu.
# Review: PO
exec-error-connection-lost-unknown = İfade çalışırken bağlantı koptu. Etkili olmuş da olabilir, olmamış da.
# Review: PO
exec-error-cancelled = İfade iptal edildi.
# Review: PO
exec-error-tx-failed = Gönderilmedi: transaction başarısız oldu; sunucu artık yalnızca rollback kabul eder.
# Review: PO
exec-error-tx-in-progress = Gönderilmedi: zaten açık bir transaction var.
# Review: PO
exec-error-tx-unsupported = Gönderilmedi: bu bağlantı o transaction komutunu çalıştıramaz.
# Review: PO
exec-error-enforcement-gap = Salt okunur koruma hiçbir şeyin yazılmadığını doğrulayamadı; bu yüzden oturumu kapattı.
# Review: PO
exec-error-not-connected = Gönderilmedi: konsol bağlı değil.
# Review: PO
exec-error-internal = Hacivat ifadeyi bir iç hata yüzünden çalıştıramadı.
# Review: PO
exec-uncertain-exec-comment = Yürütülebilir bir yorumun (/*! … */) içinde ; var.
# Review: PO
exec-uncertain-unterminated = Yukarıdaki bir tırnak, yorum ya da parantez kapanmamış.
# Review: PO
exec-uncertain-unknown-block = İfadenin BEGIN … END blokları birbirini tutmuyor.
# Review: PO
exec-uncertain-delimiter = İfadenin içindeki bir ;, geçerli DELIMITER ile ifadeyi ikiye böler.
# Review: PO
exec-uncertain-missing-semicolon = İki ifade arasında bir ; eksik görünüyor.
# Review: PO
exec-uncertain-comment-end = Yürütülebilir bir yorumun ya da optimizer ipucunun nerede bittiği sunucuya bağlı.
# Review: PO
exec-uncertain-client-command = İfadenin içindeki bir istemci komutu yazıldığı gibi çalıştırılamaz.
# Review: PO
exec-uncertain-overlapping-units = İmleçlerden ya da seçimlerden ikisi bir ifadenin bir kısmını paylaşıyor; ifade iki kez çalışırdı.

## m3b-t04-safety

# Review: PO
safety-class-read = Veri okur
# Review: PO
safety-class-session = Oturumu değiştirir
# Review: PO
safety-class-write = Veriyi değiştirir
# Review: PO
safety-class-ddl = Şemayı değiştirir
# Review: PO
safety-class-admin = Yönetimsel ya da dış yan etkileri var
# Review: PO
safety-class-unknown = Etkileri belirlenemiyor

# Review: PO
safety-reason-not-implemented = Hacivat bu ifadeyi henüz denetleyemiyor.
# Review: PO
safety-reason-lex-error = İfadede Hacivat'ın okuyamadığı bir tırnak, yorum ya da karakter var.
# Review: PO
safety-reason-client-command = Metinde sunucunun çalıştıramayacağı bir istemci komutu var.
# Review: PO
safety-reason-template-variable = Metinde doldurulmamış bir şablon değişkeni var.
# Review: PO
safety-reason-no-statement = Çalıştırılacak bir ifade yok.
# Review: PO
safety-reason-multi-statement = Metinde birden fazla ifade var.
# Review: PO
safety-reason-ambiguous-boundary = İfadenin nerede bittiği belirsiz.
# Review: PO
safety-reason-parse-error = İfade ayrıştırılamadı.
# Review: PO
safety-reason-parser-disagreement = Hacivat'ın ifadeyi iki okuyuşu birbirini tutmuyor.
# Review: PO
safety-reason-too-complex = İfade denetlenemeyecek kadar büyük ya da iç içe.
# Review: PO
safety-reason-syntax-newer-than-agent = İfade, Hacivat'ın bu sürümünün bilmediği daha yeni bir söz dizimi kullanıyor.
# Review: PO
safety-reason-unsupported-dialect = Hacivat bu veritabanının ifadelerini henüz denetleyemiyor.
# Review: PO
safety-reason-fn-denylisted = { $name }, yan etkisi olan işlevler listesinde.
# Review: PO
safety-reason-fn-unknown = Hacivat { $name } işlevinin ne yaptığını bilmiyor.
# Review: PO
safety-reason-operator-unknown = Hacivat { $name } işlecinin ne yaptığını bilmiyor.
# Review: PO
safety-reason-cast-unknown = Hacivat { $name } türüne dönüştürmenin ne yaptığını bilmiyor.
# Review: PO
safety-reason-executable-comment = Yürütülebilir bir yorum (/*! … */), yorumun içine gizlenmiş kodu çalıştırır.
# Review: PO
safety-reason-lex-mode-change = İfade, sunucunun SQL metnini okuma biçimini değiştiriyor.
# Review: PO
safety-reason-privilege-change = İfade rolleri ya da yetkileri değiştiriyor.
# Review: PO
safety-reason-data-modifying-cte = Bir WITH bölümü veriyi değiştiriyor.
# Review: PO
safety-reason-locking-clause = İfade satırları kilitliyor.
# Review: PO
safety-reason-explain-analyze = EXPLAIN ANALYZE ifadeyi çalıştırır.
# Review: PO
safety-reason-dynamic-sql = İfade, metinden oluşturulan SQL'i çalıştırıyor.
# Review: PO
safety-reason-procedural-code = İfade yordamsal kod çalıştırıyor.
# Review: PO
safety-reason-txn-control = İfade transaction'ı denetliyor.
# Review: PO
safety-reason-session-state = İfade oturumun ayarlarını değiştiriyor.
# Review: PO
safety-reason-external-file = İfade sunucudaki dosyaları okuyor ya da yazıyor.
# Review: PO
safety-reason-external-network = İfade ağ üzerinden başka bir sunucuya erişiyor.
# Review: PO
safety-reason-process-exec = İfade sunucuda bir program çalıştırıyor.
# Review: PO
safety-reason-admin-control = İfade sunucuyu yönetiyor.
# Review: PO
safety-reason-xid-consume = İfade bir transaction kimliği (XID) tüketiyor.
# Review: PO
safety-reason-sequence-advance = İfade bir diziyi (sequence) ilerletiyor.
# Review: PO
safety-reason-write-temp = İfade geçici bir tabloya yazıyor.
# Review: PO
safety-reason-hint-exec-time = Bir optimizer ipucu süre sınırını kaldırıyor.
# Review: PO
safety-reason-hint-set-var = Bir optimizer ipucu bir ayarı değiştiriyor.
# Review: PO
safety-reason-routine-call = İfade, etkileri denetlenemeyen bir yordamı çağırıyor.
# Review: PO
safety-reason-set-not-allowlisted = Salt okunur bağlantıda yalnızca zararsız ayarlar değiştirilebilir; { $name } onlardan biri değil.
# Review: PO
safety-reason-write-data = İfade veriyi değiştiriyor.
# Review: PO
safety-reason-schema-change = İfade şemayı değiştiriyor.
# Review: PO
safety-reason-table-lock = İfade tabloları bütünüyle kilitliyor.
# Review: PO
safety-reason-advisory-lock = İfade bir danışma kilidi (advisory lock) alıyor.
# Review: PO
safety-reason-external-io = İfade veritabanının dışındaki dosyalara ya da ağa erişiyor.
# Review: PO
safety-reason-prepared-statement = İfade, daha sonra çalışacak başka bir ifade hazırlıyor.
# Review: PO
safety-reason-notify = İfade diğer oturumlara bir bildirim gönderiyor.
# Review: PO
safety-reason-effects-unknown = İfadenin ne yaptığı belirlenemiyor.
# Review: PO
safety-reason-destructive = İfade çok sayıda veriyi değiştirebilir ya da silebilir.
# Review: PO
safety-reason-privilege-grant = İfade yetki ya da rol veriyor veya geri alıyor.
# Review: PO
safety-reason-volatile-function = İfade, etkileri denetlenemeyen değişken (volatile) bir işlev çağırıyor.

# Review: PO
safety-destructive-no-where = { $table } için WHERE yok; bu yüzden her satır değişir.
# Review: PO
safety-destructive-always-true = { $table } üzerindeki WHERE koşulu her zaman doğru; bu yüzden her satır değişir.
# Review: PO
safety-destructive-join-without-on = Birleştirme { $table } satırlarını hiç sınırlamıyor; her satır değişebilir.
# Review: PO
safety-destructive-drop = { $table } kaldırılır.
# Review: PO
safety-destructive-drop-cascade = { $table } ve ona bağlı her şey kaldırılır.
# Review: PO
safety-destructive-truncate = { $table } içindeki bütün satırlar silinir.
# Review: PO
safety-destructive-truncate-cascade = { $table } içindeki ve ona başvuran her tablodaki bütün satırlar silinir (CASCADE).
# Review: PO
safety-destructive-drop-column = { $table } içindeki bir sütun, verisiyle birlikte kaldırılır.
# Review: PO
safety-destructive-drop-constraint = { $table } üzerindeki bir kısıt kaldırılır.
# Review: PO
safety-destructive-alter-type = { $table } içindeki bir sütunun türü değişir; veri yeniden yazılır.
# Review: PO
safety-destructive-merge-delete = MERGE, { $table } içinden satır siler.
# Review: PO
safety-destructive-update-limit-no-order = { $table } üzerinde ORDER BY olmadan UPDATE … LIMIT, satırları belirsiz bir sırayla değiştirir.

## m3b-t16-run

# Review: PO
exec-dur-seconds = { NUMBER($seconds, minimumFractionDigits: 2) } sn
# Review: PO
exec-notice-debug = Sunucu hata ayıklama iletisi
# Review: PO
exec-notice-log = Sunucu günlük iletisi
# Review: PO
exec-notice-info = Sunucu bilgi iletisi
# Review: PO
exec-notice-notice = Sunucu bildirimi
# Review: PO
exec-notice-warning = Sunucu uyarısı
# Review: PO
exec-notices-dropped = { $n } sunucu bildirimi daha gösterilmedi.
# Review: PO
exec-result-set-limit = İfade { $total } sonuç kümesi döndürdü; ilk { $limit } tanesi gösteriliyor.
# Review: PO
exec-skipped-by-user = İsteğiniz üzerine { $n } ifade atlandı.
# Review: PO
exec-retried = { $n }. ifade yeniden çalıştırılıyor
# Review: PO
cursor-closed-evicted = Bellek açmak için kapatıldı; { $rows } satır tutuldu.
# Review: PO
exec-run-as-one-closed-early = Durduruldu. { $n } ifade daha çalıştı; sonuçları gösterilmiyor.
# Review: PO
exec-run-as-one-closed-early-rest = Durduruldu. { $n } ifade daha çalıştı (sonuçları gösterilmiyor); geri kalanı çalışmadı.
# Review: PO
exec-run-as-one-rolled-back = PostgreSQL metni tek bir transaction olarak çalıştırdı; metin kendisi commit etmediyse, hatalı ifadeden önceki ifadeler de rollback edildi.
# Review: PO
exec-run-as-one-tx-failed = Transaction başarısız oldu: rollback edene kadar içinde başka bir şey çalışmaz.

## m3b-t15-gate

# Review: PO
exec-gate-stale-classification = Gönderilmedi: ifade, Hacivat denetledikten sonra değişti. Yeniden çalıştırın.
# Review: PO
exec-gate-not-classified = Gönderilmedi: Hacivat bu ifadeyi denetleyemedi.
# Review: PO
exec-gate-read-only = { $class ->
        [session] Gönderilmedi: bu bağlantı salt okunur ve ifade oturumun ayarlarını değiştiriyor.
        [tx] Gönderilmedi: bu bağlantı salt okunur ve ifade transaction'ı yönetiyor.
        [lock] Gönderilmedi: bu bağlantı salt okunur ve ifade veriyi kilitliyor.
        [routine] Gönderilmedi: bu bağlantı salt okunur ve çağrılan yordam veriyi değiştirebilir.
        [dml] Gönderilmedi: bu bağlantı salt okunur ve ifade veriyi değiştiriyor.
        [ddl] Gönderilmedi: bu bağlantı salt okunur ve ifade şemayı değiştiriyor.
        [admin] Gönderilmedi: bu bağlantı salt okunur ve ifade sunucuyu yönetiyor ya da veritabanının dışına erişiyor.
       *[other] Gönderilmedi: bu bağlantı salt okunur ve Hacivat ifadenin ne yaptığını anlayamıyor.
    }
# Review: PO
exec-gate-policy-denied = Gönderilmedi: Hacivat bu ifadeyi üretim bağlantısında çalıştırmaz.
# Review: PO
exec-gate-implicit-commit = Sunucu bu ifadeyi çalıştırmadan önce açık transaction'ınızı commit eder; önceki değişiklikleriniz de commit edilir.
# Review: PO
exec-gate-not-analysed = Hacivat bu ifadeyi çözümleyemedi ve ifade veriyi değiştirebilir. Çalıştırmadan önce denetleyin.
# Review: PO
exec-explain-analyze-not-undone = EXPLAIN ANALYZE ifadeyi çalıştırıp rollback eder; ancak rollback, dizi (sequence) ilerlemelerini, danışma kilitlerini, dblink ya da dosya ve ağ üzerinden yapılan değişiklikleri ve transaction desteklemeyen (MyISAM) tablolara yazılanları geri almaz.
# Review: PO
exec-explain-analyze-refused = Gönderilmedi: EXPLAIN ANALYZE, rollback'in geri alamayacağı bir ifadeyi çalıştırır.
# Review: PO
exec-unsafe-no-target = Gönderilmedi: ifade her satırı değiştirebilir ve Hacivat onaylamanızı isteyeceği tabloyu belirleyemiyor.
# Review: PO
exec-unsafe-several-targets = Gönderilmedi: bir ad tek bir yıkıcı hedefi onaylar; burada birden fazla var. Ayrı ayrı çalıştırın.

# Review: PO
exec-param-template-variable = Gönderilmedi: ifadede parametre olarak gönderilemeyen bir şablon değişkeni var.
# Review: PO
exec-param-question-mark-off = PostgreSQL'de ? burada bir işleçtir, parametre değildir. Ayarlar › Çalıştırma bölümünden parametre yapılabilir.
# Review: PO
exec-param-in-ddl = Gönderilmedi: şema değişikliklerinde parametreler kapalı. Ayarlar › Çalıştırma bölümünden açılabilir.
# Review: PO
exec-param-mixed-styles = Gönderilmedi: ifade farklı parametre biçimlerini karıştırıyor. Her ifadede tek bir biçim kullanın.
# Review: PO
exec-param-too-many-binds = Gönderilmedi: ifadede 65.535'ten fazla parametre var.
# Review: PO
exec-param-unbindable = Gönderilmedi: ifadede Hacivat'ın dolduramadığı bir parametre işareti var; sunucu ona bir değer alamaz.

## m3b-t19-confirm-tx

# İşlem içinde onay (HV-EXEC-04; D-014, R-M3-55, P-M3b-1). Çıktı günlüğü satırları ve
# oturumun onaylanan bir ifadeyi bitirdiği hataların başlıkları.

# Review: PO
exec-confirm-committed = Commit edildi: onaylanan ifadenin değişiklikleri kaydedildi.
# Review: PO
exec-confirm-undone = Geri alındı: onaylanan ifade rollback edildi; transaction'ınız hâlâ açık.
# Review: PO
exec-confirm-rolled-back = Rollback edildi: onaylanan ifadenin değişiklikleri atıldı.
# Review: PO
exec-confirm-rolled-back-deadline = Rollback edildi: zamanında yanıt gelmedi, bu yüzden onaylanan ifadenin değişiklikleri atıldı.
# Review: PO
exec-confirm-statement-failed = Onaylanan ifade başarısız oldu. Yalnızca o rollback edildi; transaction'ınız sağlam.
# Review: PO
exec-implicit-commit = Sunucu bu ifadeyi çalıştırmadan önce açık transaction'ınızı commit etti.
# Review: PO
exec-error-tx-implicit-commit = Gönderilmedi: bu ifade, bu çalıştırmada daha önceki bir ifadenin açtığı ve sizin onaylamadığınız transaction'ı commit ederdi. Tek başına çalıştırın.
# Review: PO
exec-confirm-already-committed = Zaten commit edildi: sunucu bu ifadeyi kendiliğinden commit etti, bu yüzden Hacivat önce soramadı. Çalıştırmanın geri kalanı gönderilmedi.
# Review: PO
exec-error-confirm-timed-out = Rollback edildi: zamanında yanıt gelmedi, ifade geri alındı ve çalıştırmanın geri kalanı gönderilmedi.
# Review: PO
exec-error-confirm-undone = İsteğiniz üzerine rollback edildi: ifadenin değişiklikleri atıldı.
# Review: PO
exec-error-tx-table-locks = Gönderilmedi: LOCK TABLES kilitleriniz tutuluyor ve bir transaction başlatmak onları bırakırdı. Önce UNLOCK TABLES çalıştırın.
# Review: PO
exec-tx-rolled-back-by-server = Sunucu transaction'ınızın tamamını rollback etti: transaction başladığından beri yapılan her değişiklik kayboldu.
# Review: PO
exec-tx-ended-by-statement = Transaction'ınız bu ifadeyle sona erdi. Önceki değişikliklerinizin commit edilip edilmediğini denetleyin.
# Review: PO
exec-explain-not-rolled-back = EXPLAIN ANALYZE bir transaction'ın dışında çalıştı, bu yüzden değişiklikleri rollback edilemedi. Çalıştırmanın geri kalanı gönderilmedi.

## m3b-t22-tx-ui

# Review: PO
exec-dur-lt-min = <1 dk
# Review: PO
exec-startup-script-skipped-read-only = Bağlantının başlangıç betiği çalıştırılmadı: bu oturum salt okunur.

## m3b-t18-safe06

# Review: PO
exec-deny-classifier = Gönderilmedi: bu konsol salt okunur ve Hacivat ifadenin yalnızca okuduğunu doğrulayamadı.

## m3b-t23-escalation

# Review: PO
exec-terminated = Oturum sunucuda sonlandırıldı; açık transaction'ı ({ $n } ifade) rollback edildi.
# Review: PO
exec-terminated-no-tx = Oturum sunucuda sonlandırıldı.
# Review: PO
exec-terminate-failed = Oturum sunucuda sonlandırılamadı.
# Review: PO
exec-disconnected = { $name } bağlantısı kesildi. İfade sunucuda hâlâ çalışıyor olabilir.
# Review: PO
exec-disconnected-local = { $name } bağlantısı kesildi. SQLite, bağlantı kapanınca ifadeyi durdurdu.
# Review: PO
exec-run-stopped = { $i }. ifadede durduruldu: Durdur'u seçtiniz.
# Review: PO
exec-run-rolled-back-continue = Transaction rollback edildi; { $i }. ifadeden devam ediliyor.

## m3b-t24-exec-ui

# Review: PO
exec-params-cancelled = Hiçbir şey gönderilmedi: parametre değerlerinden vazgeçtiniz.
# Review: PO
exec-param-modes-unknown = Gönderilmedi: Hacivat bu bağlantının ayarlarını okuyamadı ve ifadenin parametreleri bu ayarlara göre farklı okunuyor.
# Review: PO
exec-gate-run-as-one-refused = Gönderilmedi: bu ifade burada tek bir isteğin parçası olarak çalıştırılamaz. İfadelerini tek tek çalıştırın.
# Review: PO
exec-confirm-cancelled = Hiçbir şey gönderilmedi: { $n }. ifadede vazgeçtiniz.
# Review: PO
exec-confirm-skipped = { $n }. ifade atlandı: Atla'yı seçtiniz.
# Review: PO
exec-confirm-suppressed = Sorulmadan çalıştı: { $console } içinde bunun gibi ifadeler için bir daha sorulmamasını seçtiniz.
# Review: PO
exec-gate-run-refused = Gönderilmedi: bu çalıştırmanın { $n }. ifadesi reddedildi; bu yüzden çalıştırmanın hiçbir parçası gönderilmedi.
# Review: PO
exec-run-context-changed = Gönderilmedi: Çalıştır okuduğundan beri bu bağlantının ayarları değişti. Yeniden çalıştırın.
# Review: PO
exec-run-connection-changed = Gönderilmedi: çalıştırma hazırlanırken bağlantı değişti. Yeniden çalıştırın.
# Review: PO
exec-param-run-as-one = Gönderilmedi: tek parça çalıştırma parametre değeri alamaz. İfadeleri tek tek çalıştırın.
# Review: PO
exec-gate-run-as-one-read-only = Gönderilmedi: tek parça çalıştırma salt okunur bağlantıda kullanılamaz; koruma her seferinde tek bir ifadeyi denetler.

## m3b-t26-prod-unlock

# Review: PO
exec-run-context-unconfirmed = Gönderilmedi: Hacivat bu bağlantının ayarlarını zamanında doğrulayamadı. Yeniden çalıştırın.
# Review: PO
exec-confirm-not-undone = Geri alınmadı: tablo transaction desteklemiyor; ifadenin yaptığı değişiklikler kalıyor.
# Review: PO
exec-error-confirm-not-undone = Geri alınmadı: tablo transaction desteklemiyor; bu ifadenin yaptığı değişiklikler kalıyor.

## m3c-p2-07

# Review: PO
safety-destructive-drop-owned = { $role } rolünün bu veritabanında sahip olduğu her nesne kaldırılır. Rolün bu veritabanındaki ve veritabanları, tablespace'ler gibi paylaşılan nesnelerdeki yetkileri ile varsayılan yetkileri de geri alınır.
# Review: PO
safety-destructive-drop-owned-cascade = { $role } rolünün bu veritabanında sahip olduğu her nesne ve bu nesnelere bağlı her şey kaldırılır. Rolün bu veritabanındaki ve veritabanları, tablespace'ler gibi paylaşılan nesnelerdeki yetkileri ile varsayılan yetkileri de geri alınır.
# Review: PO
exec-drop-owned-several-targets = Gönderilmedi: rol adı tek bir DROP OWNED'ı onaylar; burada başka hedef de var. Tek başına çalıştırın.
# Review: PO
exec-drop-owned-no-target = Gönderilmedi: Hacivat bu DROP OWNED ifadesinin kimin nesnelerini kaldırdığını belirleyemiyor; bu yüzden rolün adını yazmanızı isteyemiyor.

## m4-t01a-model

# Review: PO
model-kind-root = { $count ->
        [one] sunucu
       *[other] sunucular
    }
# Review: PO
model-kind-database = { $count ->
        [one] veritabanı
       *[other] veritabanları
    }
# Review: PO
model-kind-schema = { $count ->
        [one] şema
       *[other] şemalar
    }
# Review: PO
model-kind-table = { $count ->
        [one] tablo
       *[other] tablolar
    }
# Review: PO
model-kind-view = { $count ->
        [one] görünüm
       *[other] görünümler
    }
# Review: PO
model-kind-materialized-view = { $count ->
        [one] somutlaştırılmış görünüm
       *[other] somutlaştırılmış görünümler
    }
# Review: PO
model-kind-foreign-table = { $count ->
        [one] dış tablo
       *[other] dış tablolar
    }
# Review: PO
model-kind-virtual-table = { $count ->
        [one] sanal tablo
       *[other] sanal tablolar
    }
# Review: PO
model-kind-column = { $count ->
        [one] sütun
       *[other] sütunlar
    }
# Review: PO
model-kind-index = { $count ->
        [one] indeks
       *[other] indeksler
    }
# Review: PO
model-kind-primary-key = { $count ->
        [one] birincil anahtar
       *[other] birincil anahtarlar
    }
# Review: PO
model-kind-unique-key = { $count ->
        [one] benzersiz anahtar
       *[other] benzersiz anahtarlar
    }
# Review: PO
model-kind-foreign-key = { $count ->
        [one] yabancı anahtar
       *[other] yabancı anahtarlar
    }
# Review: PO
model-kind-check = { $count ->
        [one] denetim kısıtı
       *[other] denetim kısıtları
    }
# Review: PO
model-kind-exclusion = { $count ->
        [one] dışlama kısıtı
       *[other] dışlama kısıtları
    }
# Review: PO
model-kind-default = { $count ->
        [one] varsayılan değer
       *[other] varsayılan değerler
    }
# Review: PO
model-kind-trigger = { $count ->
        [one] tetikleyici
       *[other] tetikleyiciler
    }
# Review: PO
model-kind-rule = { $count ->
        [one] kural
       *[other] kurallar
    }
# Review: PO
model-kind-policy = { $count ->
        [one] politika
       *[other] politikalar
    }
# Review: PO
model-kind-partition = { $count ->
        [one] bölüm
       *[other] bölümler
    }
# Review: PO
model-kind-subpartition = { $count ->
        [one] alt bölüm
       *[other] alt bölümler
    }
# Review: PO
model-kind-routine = { $count ->
        [one] fonksiyon
       *[other] fonksiyonlar
    }
# Review: PO
model-kind-procedure = { $count ->
        [one] prosedür
       *[other] prosedürler
    }
# Review: PO
model-kind-aggregate = { $count ->
        [one] toplama fonksiyonu
       *[other] toplama fonksiyonları
    }
# Review: PO
model-kind-argument = { $count ->
        [one] argüman
       *[other] argümanlar
    }
# Review: PO
model-kind-sequence = { $count ->
        [one] sekans
       *[other] sekanslar
    }
# Review: PO
model-kind-domain = { $count ->
        [one] alan türü
       *[other] alan türleri
    }
# Review: PO
model-kind-enum-type = { $count ->
        [one] enum türü
       *[other] enum türleri
    }
# Review: PO
model-kind-composite-type = { $count ->
        [one] bileşik tür
       *[other] bileşik türler
    }
# Review: PO
model-kind-range-type = { $count ->
        [one] aralık türü
       *[other] aralık türleri
    }
# Review: PO
model-kind-alias-type = { $count ->
        [one] takma ad türü
       *[other] takma ad türleri
    }
# Review: PO
model-kind-table-type = { $count ->
        [one] tablo türü
       *[other] tablo türleri
    }
# Review: PO
model-kind-synonym = { $count ->
        [one] eş ad
       *[other] eş adlar
    }
# Review: PO
model-kind-extension = { $count ->
        [one] eklenti
       *[other] eklentiler
    }
# Review: PO
model-kind-collation = { $count ->
        [one] sıralama kuralı
       *[other] sıralama kuralları
    }
# Review: PO
model-kind-operator = { $count ->
        [one] operatör
       *[other] operatörler
    }
# Review: PO
model-kind-operator-class = { $count ->
        [one] operatör sınıfı
       *[other] operatör sınıfları
    }
# Review: PO
model-kind-operator-family = { $count ->
        [one] operatör ailesi
       *[other] operatör aileleri
    }
# Review: PO
model-kind-cast = { $count ->
        [one] tür dönüşümü
       *[other] tür dönüşümleri
    }
# Review: PO
model-kind-language = { $count ->
        [one] dil
       *[other] diller
    }
# Review: PO
model-kind-access-method = { $count ->
        [one] erişim yöntemi
       *[other] erişim yöntemleri
    }
# Review: PO
model-kind-foreign-data-wrapper = { $count ->
        [one] dış veri sarmalayıcısı
       *[other] dış veri sarmalayıcıları
    }
# Review: PO
model-kind-foreign-server = { $count ->
        [one] dış sunucu
       *[other] dış sunucular
    }
# Review: PO
model-kind-user-mapping = { $count ->
        [one] kullanıcı eşlemesi
       *[other] kullanıcı eşlemeleri
    }
# Review: PO
model-kind-event-trigger = { $count ->
        [one] olay tetikleyicisi
       *[other] olay tetikleyicileri
    }
# Review: PO
model-kind-role = { $count ->
        [one] rol
       *[other] roller
    }
# Review: PO
model-kind-user = { $count ->
        [one] kullanıcı
       *[other] kullanıcılar
    }
# Review: PO
model-kind-login = { $count ->
        [one] giriş hesabı
       *[other] giriş hesapları
    }
# Review: PO
model-kind-tablespace = { $count ->
        [one] tablespace
       *[other] tablespace'ler
    }
# Review: PO
model-kind-event = { $count ->
        [one] zamanlanmış olay
       *[other] zamanlanmış olaylar
    }
# Review: PO
model-kind-virtual-table-module = { $count ->
        [one] sanal tablo modülü
       *[other] sanal tablo modülleri
    }
# Review: PO
model-kind-dictionary = { $count ->
        [one] sözlük
       *[other] sözlükler
    }
# Review: PO
model-kind-row-policy = { $count ->
        [one] satır politikası
       *[other] satır politikaları
    }
# Review: PO
model-kind-settings-profile = { $count ->
        [one] ayar profili
       *[other] ayar profilleri
    }
# Review: PO
model-kind-quota = { $count ->
        [one] kota
       *[other] kotalar
    }
# Review: PO
model-kind-projection = { $count ->
        [one] projeksiyon
       *[other] projeksiyonlar
    }
# Review: PO
model-kind-package = { $count ->
        [one] paket
       *[other] paketler
    }
# Review: PO
model-kind-package-body = { $count ->
        [one] paket gövdesi
       *[other] paket gövdeleri
    }
# Review: PO
model-kind-object-type = { $count ->
        [one] nesne türü
       *[other] nesne türleri
    }
# Review: PO
model-kind-db-link = { $count ->
        [one] veritabanı bağlantısı
       *[other] veritabanı bağlantıları
    }
# Review: PO
model-kind-collection = { $count ->
        [one] koleksiyon
       *[other] koleksiyonlar
    }
# Review: PO
model-kind-mongo-view = { $count ->
        [one] görünüm
       *[other] görünümler
    }
# Review: PO
model-kind-time-series = { $count ->
        [one] zaman serisi koleksiyonu
       *[other] zaman serisi koleksiyonları
    }
# Review: PO
model-kind-inferred-field = { $count ->
        [one] çıkarsanan alan
       *[other] çıkarsanan alanlar
    }
# Review: PO
model-kind-redis-database = { $count ->
        [one] veritabanı
       *[other] veritabanları
    }
# Review: PO
model-kind-redis-module = { $count ->
        [one] modül
       *[other] modüller
    }
# Review: PO
model-kind-unknown = { $count ->
        [one] türü bilinmeyen nesne
       *[other] türü bilinmeyen nesneler
    }
# Review: PO
model-kind-schema-mysql = { $count ->
        [one] veritabanı
       *[other] veritabanları
    }
# Review: PO
model-name-has-invisible-chars = Bu ad görünmeyen karakterler içeriyor.
# Review: PO
model-cache-rebuilt = { $reason ->
        [corrupt] Önbellekteki meta veriler bozulmuştu; temizlendi ve yeniden okunuyor.
        [server-changed] Bu bağlantı artık başka bir sunucuya ulaşıyor; önbellekteki meta veriler yeniden okunuyor.
        [wrong-key] Bu bağlantının önbellekteki meta verilerini koruyan anahtar değişti; önbellek temizlendi ve yeniden okunuyor.
       *[incompatible] Önbellekteki meta veriler farklı bir sürüm tarafından yazılmış; yeniden okunuyor.
    }
# Review: PO
model-cache-offline = { $date } tarihli önbellekteki meta veriler gösteriliyor
# Review: PO
model-cache-disabled-by-policy = Bu bağlantının meta verileri diskte önbelleğe alınmıyor.
# Review: PO
ddl-unsupported-kind = { $dbms } bu tür nesneler için DDL üretimini desteklemiyor ({ $kind }).
# m4-t25-ddl-view (named exception in m4-t01a-model's block): the NOTES surface 10 wording.
# Review: PO
ddl-warn-executable-comment = Bu metin MySQL çalıştırılabilir yorumları (/*! … */) içeriyor. MySQL bunların içindekini SQL olarak çalıştırır.
# Review: PO
ddl-sqlite-rebuild-notice = SQLite bunu yerinde değiştiremiyor; betik tabloyu yeniden oluşturup satırlarını kopyalar.
# Review: PO
ddl-sqlite-placement-forced = SQLite kısıtları tablonun içinde tutar; bu yüzden oraya yerleştirildiler.
# Review: PO
ddl-grants-not-loaded = Bu nesnenin yetkileri okunmadı; betikte GRANT ifadesi yok.
# Review: PO
ddl-grants-partial = Yalnızca bu oturumun görebildiği yetkiler dahil; başkaları da olabilir.
# Review: PO
ddl-policies-not-loaded = Satır düzeyi güvenlik politikaları henüz okunmuyor; betik bunları içermiyor.

## m4-t19-produce (named exception inside m4-t01a-model's DDL block)
# Review: PO
ddl-warn-unknown-type = { $type } türü yüklenen katalogda yok. Sunucunun bildirdiği biçimde yazıldı; betiği çalıştırmadan önce türün var olduğundan emin olun.
# Review: PO
ddl-warn-not-enforced = { $name } kısıtı sunucuda zorlanmıyor ve bu sürüm NOT ENFORCED yazamıyor; betik bu kısıtı içermiyor.
## m4-t01a-model
# Review: PO
ddl-opt-placement = Kısıtlar
# Review: PO
ddl-opt-placement-inside-column = Sütunun içinde
# Review: PO
ddl-opt-placement-inside-table = Tablonun içinde
# Review: PO
ddl-opt-placement-after-table = Tablodan sonra
# Review: PO
ddl-opt-qualify = Nitelendirme
# Review: PO
ddl-opt-qualify-auto = Otomatik
# Review: PO
ddl-opt-qualify-never = Hiçbir zaman
# Review: PO
ddl-opt-qualify-always = Her zaman
# Review: PO
ddl-opt-or-replace = OR REPLACE kullan
# Review: PO
ddl-opt-or-replace-tooltip = Veritabanının desteklediği yerlerde CREATE OR REPLACE yazar.
# Review: PO
ddl-opt-if-not-exists = IF NOT EXISTS kullan
# Review: PO
ddl-opt-if-not-exists-tooltip = Veritabanının desteklediği yerlerde IF NOT EXISTS yazar.
# Review: PO
ddl-opt-skip-grants = Yetkileri atla
# Review: PO
ddl-opt-skip-grants-tooltip = GRANT ifadelerini dışarıda bırakır.
# Review: PO
ddl-opt-skip-owner = Sahibi atla
# Review: PO
ddl-opt-skip-owner-tooltip = Sahiplik ifadelerini dışarıda bırakır.
# Review: PO
ddl-opt-skip-definer = DEFINER'ı atla
# Review: PO
ddl-opt-skip-definer-tooltip = MySQL ve MariaDB görünümleri, rutinleri, tetikleyicileri ve olaylarındaki DEFINER ifadesini dışarıda bırakır.
# Review: PO
ddl-opt-surrogate-names = Adsız kısıtları adlandır
# Review: PO
ddl-opt-surrogate-names-tooltip = Adsız kısıtlar için veritabanının ürettiği adları yazar.
# Review: PO
ddl-opt-server-definitions = Sunucunun verdiği tanımlar
# Review: PO
ddl-opt-server-definitions-tooltip = Üretilen DDL yerine veritabanının bildirdiği tanım metnini gösterir.
# Review: PO
ddl-cat-create = Oluştur
# Review: PO
ddl-cat-drop = Kaldır
# Review: PO
ddl-cat-truncate = Boşalt
# Review: PO
ddl-cat-server-definitions = Sunucunun verdiği tanımlar
# Review: PO
ddl-cat-alter = Değiştir

## m4-t01c-core

# Review: PO
intro-freshness-loaded-ago = { $ago } yüklendi
# Review: PO
intro-unknown-not-loaded = Bu nesne henüz okunmadı.
# Review: PO
intro-unknown-out-of-scope = Bu nesne bağlantının kapsamı dışında, bu yüzden okunmuyor.
# Review: PO
intro-missing-not-found = Yüklenen meta verilerde bu adda bir nesne yok.
# Review: PO
intro-hint-level-lowered = { $level ->
        [names] { $name } okunurken zaman aşımı iki kez yaşandı; artık yalnızca adları okunuyor.
       *[structure] { $name } okunurken zaman aşımı iki kez yaşandı; artık tanımları olmadan okunuyor.
    }
# Review: PO
intro-scope-all-databases-cost = { $count ->
        [one] { $count } veritabanını okumak onun için bir bağlantı daha açar. Okunsun mu?
       *[other] { $count } veritabanının hepsini okumak her biri için bir bağlantı daha açar. Hepsi okunsun mu?
    }
# Review: PO
intro-scope-syntax-error = Desende { $column }. karakterde bir hata var.
# Review: PO
intro-scope-err-unclosed-brace = Desende { $column }. karakterde bir hata var: bir süslü parantez kapatılmamış.
# Review: PO
intro-scope-err-bad-regex = Desende { $column }. karakterde bir hata var: düzenli ifade geçerli değil.
# Review: PO
intro-scope-current-unknown = Geçerli veritabanı ya da şema belirlenemedi, bu yüzden @ hiçbir şey seçmiyor.
# Review: PO
intro-filter-unknown-kind = { $item } bir nesne türü belirtmiyor.
# Review: PO
intro-filter-bad-regex = { $item } geçerli bir düzenli ifade değil.
# Review: PO
intro-filter-bad-glob = { $item } geçerli bir ad deseni değil.
# Review: PO
intro-full-reason = { $reason ->
        [no-watermark] Tamamen okundu: karşılaştırılacak önceki bir okuma yoktu.
        [restart] Tamamen okundu: sunucu son okumadan bu yana yeniden başladı.
        [identity] Tamamen okundu: bu bağlantı artık başka bir sunucuya ya da veritabanına ulaşıyor.
        [version] Tamamen okundu: sunucunun sürümü değişti.
        [standby] Tamamen okundu: sunucu bir yedek sunucu; orada yalnızca tam okuma güvenilir.
        [wraparound] Tamamen okundu: son okumadan bu yana çok fazla transaction çalıştı.
        [mass-change] Tamamen okundu: şemanın büyük bir bölümü değişti.
       *[schema-rename] Tamamen okundu: başka nesnelerin başvurduğu bir şemanın adı değişti.
    }
# Review: PO
intro-progress-tables-incremental = { $count ->
        [one] Değişen { $count } tablo okunuyor…
       *[other] Değişen { $count } tablo okunuyor…
    }
# Review: PO
intro-mass-drop-confirm = { $count ->
        [one] { $schema } içindeki { $count } nesne artık bu bağlantıya görünmüyor. Önbellekteki meta verilerden kaldırılsın mı?
       *[other] { $schema } içindeki { $count } nesne artık bu bağlantıya görünmüyor. Önbellekteki meta verilerden kaldırılsınlar mı?
    }
# Review: PO
intro-visibility-changed = { $schema } içindeki nesnelerin çoğu artık bu bağlantıya görünmüyor. Bağlantının yetkileri değişmiş olabilir.
# Review: PO
intro-stale-namespace-badge = güncel değil
# Review: PO
intro-stale-object = { $name } yüklendiğinden beri sunucuda değişti.
# Review: PO
intro-dropped-object = { $name } artık sunucuda yok.
# Review: PO
intro-object-broken = { $name } çözümlenemeyen bir sütuna başvuruyor.
# Review: PO
intro-pre-introspected-badge = Yerleşik katalog (sürüm { $version })
# Review: PO
intro-refresh-after-ddl-ask = { $count ->
        [one] Veritabanı gezgini değişen { $count } nesneyi gösterecek şekilde yenilensin mi?
       *[other] Veritabanı gezgini değişen { $count } nesneyi gösterecek şekilde yenilensin mi?
    }
# Review: PO
intro-refresh-broad-dynamic-sql = Betik, değişiklikleri önceden okunamayan SQL çalıştırdı; bu yüzden şemanın tamamı yenileniyor.
# Review: PO
intro-remote-filtered-notice = Bu listeyi sunucu süzdü: süzgeçle eşleşmeyen nesneler okunmadı.
# Review: PO
intro-name-server-dependent = Bu adın eşleşip eşleşmediği sunucunun ayarlarına bağlı.
# Review: PO
intro-catalog-race-retried = { $schema } içindeki bir nesne okunurken kaldırıldı; okuma yeniden denendi.

## m4-t20-scope

# Review: PO
intro-scope-warn-db-term-ignored = { NUMBER($column, useGrouping: "false") }. karakterdeki veritabanı kısmı yok sayılır: bu motorda şemaların üstünde veritabanı yoktur.
# Review: PO
intro-filter-warn-empty-item = { NUMBER($column, useGrouping: "false") }. karakterdeki boş kısım yok sayılır.

## m4-t24-live
# Review: PO
model-cache-write-failed = Disk dolu olduğu için önbellekteki üst veri kaydedilemedi. Gezgin çalışmaya devam eder; üst veri bir sonraki bağlantıda yeniden okunur.

## m4b-t12-script-run
# Review: PO
exec-script-uncertain = Dosyadaki hiçbir şey çalıştırılmadı: Hacivat { NUMBER($line, useGrouping: "false") }. satırdaki ifadenin nerede bittiğinden emin olamıyor.
# Review: PO
exec-script-too-long = Dosyadaki hiçbir şey çalıştırılmadı: { NUMBER($line, useGrouping: "false") }. satırdaki ifade 64 MiB'den uzun.
# Review: PO
exec-script-no-boundary = Dosyadaki hiçbir şey çalıştırılmadı: { NUMBER($line, useGrouping: "false") }. satırdan başlayan 64 MiB'lik metinde ifade sınırı yok. Dosyayı bölün ya da açıp Çalıştır'ı kullanın.
# Review: PO
exec-script-client-command = Dosyadaki hiçbir şey çalıştırılmadı: { NUMBER($line, useGrouping: "false") }. satırda Betik olarak çalıştır'ın çalıştırmadığı bir istemci komutu var.
# Review: PO
exec-script-params = Dosyadaki hiçbir şey çalıştırılmadı: { NUMBER($line, useGrouping: "false") }. satırdaki ifadede bir parametre var ve Betik olarak çalıştır değer sormaz.
# Review: PO
exec-script-copy = Dosyadaki hiçbir şey çalıştırılmadı: { NUMBER($line, useGrouping: "false") }. satırda COPY … FROM STDIN ya da TO STDOUT var; bu, istemcinin veri aktarmasını gerektirir.
# Review: PO
exec-script-file-changed-before = Dosyadaki hiçbir şey çalıştırılmadı: Hacivat okurken dosya diskte değişti.
# Review: PO
exec-script-decode-failed = Dosyadaki hiçbir şey çalıştırılmadı: dosya, kendi kodlamasında geçerli bir metin değil.
# Review: PO
exec-script-read-failed = Dosyadaki hiçbir şey çalıştırılmadı: dosya okunamadı.
# Review: PO
exec-script-modes-differ = Dosyadaki hiçbir şey çalıştırılmadı: bağlantının tırnak ve kaçış ayarları değişti. Yeniden çalıştırın.
# Review: PO
exec-script-cancelled-before = Durduruldu. Dosyadaki hiçbir şey çalıştırılmadı.
# Review: PO
exec-script-cancelled = Durduruldu. Durdurmadan önceki ifadeler çalıştı.
# Review: PO
exec-script-file-changed = Dosya diskte değiştiği için çalıştırma durdu. Değişiklikten önceki ifadeler çalıştı.
# Review: PO
exec-script-denied = { NUMBER($line, useGrouping: "false") }. satırda durduruldu: ifade gönderilmedi. Önceki ifadeler çalıştı.
# Review: PO
exec-script-confirm-cancelled = { NUMBER($line, useGrouping: "false") }. satırda durduruldu: siz iptal ettiniz. Önceki ifadeler çalıştı.
# Review: PO
exec-script-context-changed = { NUMBER($line, useGrouping: "false") }. satırda durduruldu: dosya çalışırken bağlantının ayarları değişti. Önceki ifadeler çalıştı.
# Review: PO
exec-script-context-unconfirmed = { NUMBER($line, useGrouping: "false") }. satırda durduruldu: Hacivat bağlantının ayarlarını okuyamadı, bu yüzden ifade gönderilmedi. Önceki ifadeler çalıştı.
# Review: PO
exec-script-not-sent = { NUMBER($line, useGrouping: "false") }. satırda durduruldu: bağlantı ifadeyi çalıştırmadı. Önceki ifadeler çalıştı.
# ## m4b-t12-script-run fix round 1
# Review: PO
exec-script-denied-before = Dosyadaki hiçbir şey çalıştırılmadı: { NUMBER($line, useGrouping: "false") }. satırdaki ifade gönderilmezdi.
# Review: PO
exec-script-connection-changed = { NUMBER($line, useGrouping: "false") }. satırda durduruldu: bağlantının ortamı ya da salt okunur ayarı değişti. Önceki ifadeler çalıştı.
# Review: PO
exec-script-reconnected = Bağlantı sıfırlandı; betik { NUMBER($n, useGrouping: "false") }. ifadeden sonra durdu. Sonrasında hiçbir şey gönderilmedi.
# Review: PO
exec-script-split-changed = { NUMBER($line, useGrouping: "false") }. satırda durduruldu: dosya ikinci okumada farklı çıktı. Önceki ifadeler çalıştı.
# Review: PO
exec-script-decode-failed-mid = Durduruldu: dosyanın geri kalanı kendi kodlamasında geçerli bir metin değil. Önceki ifadeler çalıştı.
# Review: PO
exec-script-read-failed-mid = Durduruldu: dosyanın geri kalanı okunamadı. Önceki ifadeler çalıştı.

## m4b-t18-run-as-script
# Review: PO
exec-script-no-boundary-items = Dosyadaki hiçbir şey çalıştırılmadı: satır sonu olmadan çok fazla ifade var ({ NUMBER($line, useGrouping: "false") }. satırda 65.536'dan fazla ifade). Dosyayı bölün ya da açıp Çalıştır'ı kullanın.
# Review: PO
exec-script-modes-unknown = Dosyadaki hiçbir şey çalıştırılmadı: Hacivat bağlantının tırnak ve kaçış ayarlarını okuyamadı ve dosya bu sunucunun olası ayarlarında farklı okunuyor.
# Review: PO
exec-script-database-check = Dosyadaki hiçbir şey çalıştırılmadı: bağlantı bu sekmenin veritabanında değil ya da Hacivat hangi veritabanında olduğunu denetleyemedi.
# Review: PO
exec-script-lost-track = Hacivat bağlantının durumunu izleyemedi; betik { NUMBER($n, useGrouping: "false") }. ifadeden sonra durdu. Sonrasında hiçbir şey gönderilmedi.

## demofix-1
# Review: PO
exec-script-quiet = { $n ->
        [one] { NUMBER($first, useGrouping: "false") }. ifade çalıştı: { $rows } satır etkilendi, listelenmedi.
       *[other] { NUMBER($first, useGrouping: "false") }–{ NUMBER($last, useGrouping: "false") }. ifadeler çalıştı: { $n } ifade, { $rows } satır etkilendi; tek tek listelenmedi.
    }

## m4b-demofix-10
# Review: PO
exec-error-tx-already-ended = Rollback edilmedi: o transaction zaten sona ermiş.

## m5-t00b-stream-bounds
# Review: PO
exec-script-modes-unknown-held = Dosyadaki hiçbir şey çalıştırılmadı: Hacivat bağlantının tırnak ve kaçış ayarlarını okuyamadı ve dosyada, bu sunucunun olası her ayarında denetlenemeyecek kadar uzun, ifade sınırı olmayan metin var (MariaDB'de 8 MiB, MySQL'de 16 MiB, PostgreSQL'de 32 MiB). Dosyayı bölün ya da açıp Çalıştır'ı kullanın.

## m5-t49-attach
# Review: PO
model-kind-schema-sqlite-attached = { $count ->
        [one] ekli veritabanı
       *[other] ekli veritabanları
    }

## m5-t32-lint
# Review: PO
lint-correctness-unknown-relation = { $name } adında bir tablo ya da görünüm yok.
    .title = Bilinmeyen tablo ya da görünüm
# Review: PO
lint-correctness-unknown-column = Burada { $name } adında bir sütun yok.
    .title = Bilinmeyen sütun
# Review: PO
lint-correctness-ambiguous-column = { $name } belirsiz: sorgudaki { $count } tabloda bu adda bir sütun var.
    .title = Belirsiz sütun
# Review: PO
lint-correctness-null-comparison = { $operator } NULL ile karşılaştırma hiçbir zaman doğru olmaz. IS NULL ya da IS NOT NULL kullanın.
    .title = NULL ile karşılaştırma
# Review: PO
lint-correctness-insert-values-count = Satırda { $expected } sütun için { $found } değer var.
    .title = Yanlış sayıda değer
# Review: PO
lint-correctness-null-into-not-null = { $column } sütunu NULL kabul etmez.
    .title = NOT NULL sütuna NULL
# Review: PO
lint-correctness-insert-into-generated = { $column } sütunu üretilen bir sütun: değerini sunucu hesaplar.
    .title = Üretilen sütuna değer
# Review: PO
lint-correctness-missing-group-by = { $column } ne bir toplama işlevinin içinde ne de GROUP BY listesinde.
    .title = GROUP BY listesinde eksik sütun
# Review: PO
lint-correctness-derived-table-alias = Bu türetilmiş tabloya bir takma ad gerekir.
    .title = Takma adsız türetilmiş tablo
# Review: PO
lint-correctness-set-op-column-count = Bu sorgu { $found } sütun döndürüyor, ilk sorgu ise { $expected } sütun döndürüyor.
    .title = Küme işleminde sütun sayısı farklı
# Review: PO
lint-correctness-alias-in-where = { $name } seçim listesindeki bir takma ad. WHERE seçim listesinden önce çalıştığı için bu adı kullanamaz.
    .title = WHERE içinde seçim takma adı
# Review: PO
lint-correctness-identifier-too-long = { $name } 63 bayttan uzun. PostgreSQL bu adı { $truncated } olarak kısaltır.
    .title = 63 bayttan uzun ad
# Review: PO
lint-destructive-delete-without-where = { $table } için DELETE komutunda WHERE yok; bu yüzden her satır silinir.
    .title = WHERE olmadan DELETE
# Review: PO
lint-destructive-update-without-where = { $table } için UPDATE komutunda WHERE yok; bu yüzden her satır değişir.
    .title = WHERE olmadan UPDATE
# Review: PO
lint-destructive-always-true-where = { $table } üzerindeki WHERE koşulu her zaman doğru; bu yüzden her satır değişir.
    .title = Her zaman doğru olan WHERE
# Review: PO
lint-destructive-join-without-on = Birleştirme { $table } satırlarını hiç sınırlamıyor; her satır değişebilir.
    .title = Hedefte koşulsuz birleştirme
# Review: PO
lint-suspicious-read-only-side-effect = { $class ->
        [session] Bu ifade oturumu değiştiriyor ve bağlantı salt okunur.
        [write] Bu ifade veriyi değiştiriyor ve bağlantı salt okunur.
        [ddl] Bu ifade şemayı değiştiriyor ve bağlantı salt okunur.
        [admin] Bu ifade bir yönetim komutu çalıştırıyor ve bağlantı salt okunur.
       *[other] Bu ifadenin yan etkileri olabilir ve bağlantı salt okunur.
    }
    .title = Salt okunur bağlantıda yan etki
# Review: PO
lint-suspicious-unused-cte = { $name } adlı CTE hiç kullanılmıyor.
    .title = Kullanılmayan CTE
# Review: PO
lint-suspicious-implicit-cross-join = WHERE içinde { $item } öğesini diğer tablolara bağlayan bir koşul yok; bu yüzden her satır diğer her satırla eşleşir.
    .title = Örtük çapraz birleştirme
# Review: PO
lint-style-identifier-needs-quoting = { $name } ayrılmış bir sözcük. Ad olarak kullanmak için tırnak içine alın.
    .title = Tırnak gerektiren ad
# Review: PO
lint-meta-unused-suppression = { $name } için yazılan bu hacivat-ignore yorumu hiçbir şeyi susturmuyor.
    .title = Kullanılmayan susturma
# Review: PO
lint-meta-unknown-rule = Bir hacivat-ignore yorumunda bilinmeyen lint kuralı: { $name }
    .title = Susturmada bilinmeyen kural
# Review: PO
lint-meta-rule-budget = { $rule } kuralı bu ifadede çok uzun sürdü ve atlandı.
    .title = Süre yüzünden atlanan kural
# Review: PO
lint-fix-null-comparison-is-null = IS NULL kullan
# Review: PO
lint-fix-null-comparison-is-not-null = IS NOT NULL kullan
# Review: PO
lint-fix-ambiguous-column-qualify = Sütunu tablo adıyla nitele
# Review: PO
lint-fix-derived-table-alias-add-alias = Takma ad ekle
# Review: PO
lint-fix-unused-cte-remove = CTE'yi kaldır
# Review: PO
lint-fix-identifier-needs-quoting-quote = Adı tırnak içine al

## m5-t35-language
# Review: PO
sql-parse-expected-expression = Burada bir ifade bekleniyor.
# Review: PO
sql-parse-expected-identifier = Burada bir ad bekleniyor.
# Review: PO
sql-parse-expected-keyword = Burada { $keyword } bekleniyor.
# Review: PO
sql-parse-unexpected-token = Bu burada beklenmiyor.
# Review: PO
sql-parse-missing-rparen = Kapanış parantezi eksik.
# Review: PO
sql-parse-missing-end = END eksik.
# Review: PO
sql-parse-missing-comma = Virgül eksik.
# Review: PO
sql-parse-trailing-comma = Listede bu virgülden sonra bir şey yok.
# Review: PO
sql-parse-reserved-word-as-identifier = { $name } ayrılmış bir sözcük. Ad olarak kullanmak için tırnak içine alın.
# Review: PO
sql-parse-string-continuation-needs-newline = Burada devam eden metin değerinden önce bir satır sonu gerekir.
# Review: PO
sql-parse-non-assoc-chain = Bu karşılaştırmalar zincirlenemez. AND ya da parantez kullanın.
# Review: PO
sql-parse-lex-error = { $problem ->
        [unterminated-string] Bu metin değeri hiç kapanmıyor.
        [unterminated-comment] Bu açıklama hiç kapanmıyor.
        [unterminated-dollar] Dolar tırnaklı bu metin hiç kapanmıyor.
        [unterminated-quoted-ident] Tırnak içindeki bu ad hiç kapanmıyor.
        [invalid-escape] Bu kaçış dizisi geçerli değil.
        [nul] Metinde bir NUL karakteri var.
        [unknown-character] Bu karakter burada geçerli SQL değil.
        [trailing-junk] Bu değerin ardından beklenmeyen karakterler geliyor.
        [operator-too-long] Bu işleç çok uzun.
        [invalid-literal] Bu sabit değer geçerli değil.
        [ambiguous-comment-end] Bu açıklamanın nerede bittiği belli değil.
       *[other] Bu metin SQL olarak okunamıyor.
    }
# Review: PO
sql-parse-unsupported-feature = Bu veritabanı ya da sunucu sürümü bunu desteklemiyor.
# Review: PO
sql-parse-parser-stuck = Hacivat ifadenin bu bölümünü okuyamadı, bu yüzden denetlenmiyor.
# Review: PO
sql-parse-too-deep = Bu ifade denetlenemeyecek kadar derin iç içe.
# Review: PO
sql-parse-too-many-tokens = Bu ifade denetlenemeyecek kadar uzun.
# Review: PO
sql-parse-too-large = Bu ifade denetlenemeyecek kadar büyük.
# Review: PO
sql-parse-unknown = Söz dizimi hatası.
# Review: PO
sql-parse-not-implemented = Hacivat bu tür ifadeleri henüz denetlemiyor.
# Review: PO
sql-parse-unknown-statement = { $word } bu veritabanının bildiği bir ifadeyi başlatmıyor.
# Review: PO
sql-parse-not-checked = Hacivat { $word } ifadelerini denetlemiyor.
# Review: PO
sql-parse-version-gate = Bunun için { $product } { $version } ya da daha yenisi gerekir.
# Review: PO
sql-parse-not-modelled = Hacivat ifadenin bu bölümünü denetlemiyor.
# Review: PO
sql-parse-not-fully-checked = Hacivat bu ifadenin tamamını okuyamadı, bu yüzden her denetim çalışmadı.
# Review: PO
sql-parse-pg-oracle = PostgreSQL ayrıştırıcısı: { $detail }
# Review: PO
sql-resolve-missing-relation = { $name } adında bir tablo ya da görünüm yok.
# Review: PO
sql-resolve-missing-column = Burada { $name } adında bir sütun yok.
# Review: PO
sql-resolve-missing-function = { $name } adında bir işlev yok.
# Review: PO
sql-resolve-missing-schema = { $name } adında bir şema yok.
# Review: PO
sql-resolve-missing-database = { $name } adında bir veritabanı yok.
# Review: PO
sql-resolve-missing-type = { $name } adında bir tür yok.
# Review: PO
sql-resolve-missing = { $name } adında bir şey yok.
# Review: PO
sql-hover-title-table = Tablo { $name }
# Review: PO
sql-hover-title-view = Görünüm { $name }
# Review: PO
sql-hover-title-materialized-view = Somutlaştırılmış görünüm { $name }
# Review: PO
sql-hover-title-foreign-table = Dış tablo { $name }
# Review: PO
sql-hover-title-partitioned-table = Bölümlenmiş tablo { $name }
# Review: PO
sql-hover-title-relation = Tablo ya da görünüm { $name }
# Review: PO
sql-hover-title-cte = CTE { $name }
# Review: PO
sql-hover-title-derived-table = Alt sorgu { $name }
# Review: PO
sql-hover-title-alias = Takma ad { $name }
# Review: PO
sql-hover-title-column = Sütun { $name }
# Review: PO
sql-hover-title-output-column = Sonuç sütunu { $name }
# Review: PO
sql-hover-title-row = Satırın tamamı { $name }
# Review: PO
sql-hover-title-function = İşlev { $name }
# Review: PO
sql-hover-title-aggregate = Toplama işlevi { $name }
# Review: PO
sql-hover-title-window-function = Pencere işlevi { $name }
# Review: PO
sql-hover-title-procedure = Yordam { $name }
# Review: PO
sql-hover-title-schema = Şema { $name }
# Review: PO
sql-hover-title-database = Veritabanı { $name }
# Review: PO
sql-hover-title-type = Tür { $name }
# Review: PO
sql-hover-missing-relation = { $name } adında bir tablo ya da görünüm yok.
# Review: PO
sql-hover-missing-column = Burada { $name } adında bir sütun yok.
# Review: PO
sql-hover-missing-function = { $name } adında bir işlev yok.
# Review: PO
sql-hover-missing-schema = { $name } adında bir şema yok.
# Review: PO
sql-hover-missing-database = { $name } adında bir veritabanı yok.
# Review: PO
sql-hover-missing-type = { $name } adında bir tür yok.
# Review: PO
sql-hover-missing-name = { $name } adında bir şey yok.
# Review: PO
sql-hover-unknown-relation = { $name } bir tablo ya da görünüme çözümlenemedi.
# Review: PO
sql-hover-unknown-column = { $name } bir sütuna çözümlenemedi.
# Review: PO
sql-hover-unknown-function = { $name } bir işleve çözümlenemedi.
# Review: PO
sql-hover-unknown-schema = { $name } bir şemaya çözümlenemedi.
# Review: PO
sql-hover-unknown-database = { $name } bir veritabanına çözümlenemedi.
# Review: PO
sql-hover-unknown-type = { $name } bir türe çözümlenemedi.
# Review: PO
sql-hover-unknown-name = { $name } çözümlenemedi.
# Review: PO
sql-hover-row-type = Tür
# Review: PO
sql-hover-row-null = Boş değer
# Review: PO
sql-hover-row-default = Varsayılan
# Review: PO
sql-hover-row-key = Anahtar
# Review: PO
sql-hover-row-collation = Harmanlama
# Review: PO
sql-hover-row-table = Tablo
# Review: PO
sql-hover-row-cte = CTE
# Review: PO
sql-hover-row-columns = Sütunlar
# Review: PO
sql-hover-row-estimate = Satırlar (tahmini)
# Review: PO
sql-hover-row-ambiguous = Bu sütunu içeren tablolar
# Review: PO
sql-hover-row-reason = Neden
# Review: PO
sql-hover-row-possible-call = Şu çağrı da olabilir
# Review: PO
sql-hover-reason-not-loaded = Hacivat kataloğun bu bölümünü henüz okumadı.
# Review: PO
sql-hover-reason-loading = Hacivat kataloğun bu bölümünü okuyor.
# Review: PO
sql-hover-reason-out-of-scope = Kataloğun bu bölümü bağlantının kapsamı dışında, bu yüzden okunmuyor.
# Review: PO
sql-hover-reason-failed = Kataloğun bu bölümü okunamadı.
# Review: PO
sql-hover-reason-server-dependent = Sunucunun bu adı nasıl eşleştirdiği ayarlarına bağlı ve Hacivat bu ayarları bilmiyor.
# Review: PO
sql-hover-layer-local = Bu ifadede tanımlı
# Review: PO
sql-hover-layer-statement = İfadenin bağlamından
# Review: PO
sql-hover-layer-session = Bu oturumun geçici bir nesnesi
# Review: PO
sql-hover-layer-file-ddl = Yukarıdaki dosya DDL'inden
# Review: PO
sql-hover-layer-snapshot = Katalogdan
# Review: PO
sql-hover-layer-builtin = Veritabanında yerleşik
# Review: PO
sql-hover-signatures = { $total } imzadan { $shown } tanesi
