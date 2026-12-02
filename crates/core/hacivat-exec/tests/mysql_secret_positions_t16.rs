// ## m5-t16-secrets
//! M5 Task 16: the secret literal positions of MySQL/MariaDB account statements
//! (`sql_parser::mysql_readers::secret_literals`, every string of a `SECRET_VALUE` node) are
//! masked by the history redaction scan (`secret_spans`, the one scan `redact` uses): a tree
//! consumer and the history agree on where the secrets are. The scan stays the authority (it
//! knows no dialect); this pins that it covers every position the grammar marks.
//!
//! Fixture secrets are built from parts (R-C0-4).

use hacivat_exec::history::secret_spans;
use sql_dialect::{DialectCtx, DialectId};
use sql_parser::mysql_readers::secret_literals;
use sql_parser::{Limits, ParseMode, parse_statement, validate_strict};
use sql_syntax::SyntaxNode;

/// A fixture secret, built from parts (R-C0-4).
fn fx(tag: &str) -> String {
    ["Hv", tag, "q", "z"].concat()
}

#[test]
fn every_secret_literal_is_masked_by_the_history_scan() {
    let (a, b, c) = (fx("a"), fx("b"), fx("c"));
    let my = DialectCtx::new(DialectId::MySql, None);
    let maria = DialectCtx::new(DialectId::MariaDb, None);
    let cases: Vec<(String, DialectCtx, usize)> = vec![
        (format!("CREATE USER u IDENTIFIED BY '{a}'"), my, 1),
        (
            format!(
                "CREATE USER 'u'@'%' IDENTIFIED WITH caching_sha2_password BY '{a}', v IDENTIFIED BY '{b}'"
            ),
            my,
            2,
        ),
        (
            format!("CREATE USER u IDENTIFIED WITH mysql_native_password AS '*{a}'"),
            my,
            1,
        ),
        (
            format!("CREATE USER u IDENTIFIED BY PASSWORD '*{a}'"),
            maria,
            1,
        ),
        (
            format!("CREATE OR REPLACE USER u IDENTIFIED VIA ed25519 USING PASSWORD('{a}')"),
            maria,
            1,
        ),
        (
            format!("ALTER USER u IDENTIFIED BY '{a}' REPLACE '{b}' RETAIN CURRENT PASSWORD"),
            my,
            2,
        ),
        (
            format!("ALTER USER IF EXISTS u@localhost IDENTIFIED BY '{a}'"),
            maria,
            1,
        ),
        (format!("SET PASSWORD = '{a}'"), my, 1),
        (
            format!("SET PASSWORD FOR 'u'@'%' = '{a}' REPLACE '{b}'"),
            my,
            2,
        ),
        (format!("SET PASSWORD FOR u = PASSWORD('{a}')"), maria, 1),
        (
            format!("SET PASSWORD FOR u = OLD_PASSWORD('{c}')"),
            maria,
            1,
        ),
        (
            format!("GRANT SELECT ON db.* TO u IDENTIFIED BY '{a}', v IDENTIFIED BY '{b}'"),
            maria,
            2,
        ),
        // ## m5-t16-fr1 (I2): `:=`, and MariaDB's password change later in a `SET` list.
        (format!("SET PASSWORD := '{a}'"), my, 1),
        (format!("SET PASSWORD := PASSWORD('{a}')"), maria, 1),
        (format!("SET @x = 1, PASSWORD = PASSWORD('{a}')"), maria, 1),
        (format!("SET NAMES utf8, PASSWORD FOR u = '{b}'"), maria, 1),
    ];
    for (text, ctx, n) in cases {
        let p = parse_statement(&text, &ctx, ParseMode::Strict, Limits::STRICT);
        assert!(validate_strict(&p, &ctx).is_ok(), "{text}: {:?}", p.errors);
        let root = SyntaxNode::new_root(p.green.clone());
        let secrets = secret_literals(&root);
        assert_eq!(secrets.len(), n, "{text}");
        let spans = secret_spans(&text);
        for r in secrets {
            let (s, e) = (usize::from(r.start()), usize::from(r.end()));
            // The value inside the quotes must be masked (the quotes may be kept).
            let inner = (s + 1)..(e - 1);
            assert!(
                spans
                    .iter()
                    .any(|(span, _)| span.start <= inner.start && inner.end <= span.end),
                "{text}: {:?} not masked; spans {:?}",
                &text[s..e],
                spans
            );
        }
    }
}
