//! Throwaway hostile review probe (not for commit).
use hacivat_exec::history::secret_spans;

#[test]
fn hostile_redaction_of_unmarked_secrets() {
    for t in [
        "SET PASSWORD := 'Hvaqz'",
        "SET PASSWORD := PASSWORD('Hvaqz')",
        "SET @a = 1, PASSWORD = PASSWORD('Hvaqz')",
        "SET NAMES utf8, PASSWORD = 'Hvaqz'",
        "CREATE USER u IDENTIFIED BY 'Hvaqz' AND IDENTIFIED WITH authentication_ldap_sasl BY 'Hvbqz'",
        "CREATE USER u IDENTIFIED WITH authentication_webauthn INITIAL AUTHENTICATION IDENTIFIED BY 'Hvaqz'",
        "ALTER USER u ADD 2FACTOR IDENTIFIED WITH authentication_ldap_sasl BY 'Hvaqz'",
        "ALTER USER u MODIFY 2FACTOR IDENTIFIED BY 'Hvaqz'",
        "ALTER USER u IDENTIFIED BY 'Hvaqz' REPLACE 'Hvbqz'",
        "SET PASSWORD FOR u TO RANDOM REPLACE 'Hvbqz'",
        "ALTER USER u IDENTIFIED VIA ed25519 USING PASSWORD('Hvaqz') OR unix_socket USING 'Hvbqz'",
        "GRANT SELECT ON *.* TO u IDENTIFIED VIA ed25519 USING PASSWORD('Hvaqz')",
        "CHANGE REPLICATION SOURCE TO SOURCE_PASSWORD = 'Hvaqz'",
        "START GROUP_REPLICATION USER = 'u', PASSWORD = 'Hvaqz'",
        "CREATE SERVER s FOREIGN DATA WRAPPER mysql OPTIONS (USER 'u', PASSWORD 'Hvaqz')",
        "CLONE INSTANCE FROM u@h:3306 IDENTIFIED BY 'Hvaqz'",
        "PREPARE s FROM 'CREATE USER u IDENTIFIED BY ''Hvaqz'''",
        "CREATE PROCEDURE p() BEGIN SET PASSWORD := 'Hvaqz'; END",
    ] {
        let spans = secret_spans(t);
        let masked = |needle: &str| {
            let Some(i) = t.find(needle) else { return true };
            spans
                .iter()
                .any(|(r, _)| r.start <= i && i + needle.len() <= r.end)
        };
        println!(
            "[redact] {t}\n   a masked: {}  b masked: {}",
            masked("Hvaqz"),
            masked("Hvbqz")
        );
    }
}
