//! ## m5-sec1: client-encoding changes (ADR 0005 `## m5-sec1`).
//!
//! Hacivat lexes every statement as UTF-8. Under a client character set whose trail bytes
//! include `0x5C` (MySQL `gbk`, `big5`, `sjis`, `cp932`, `gb18030`; PostgreSQL `SJIS`, `BIG5`,
//! `GBK`, `UHC`, `GB18030`, `JOHAB`) the server swallows a backslash into the character before
//! it, so `SELECT '丁\'; DROP TABLE orders; -- '` is one string to Hacivat and a `SELECT`, a
//! `DROP` and a comment to the server. The drivers pin the client encoding (and put it back
//! before a send that could be read otherwise); the classifier's part, tested here:
//!
//! - every statement that names the client encoding (or the connection's character set or
//!   collation) is denied in every profile, in every form the grammar reads (`SET NAMES`,
//!   `SET CHARACTER SET`, `SET CHARSET`, the variables, `@@session.`/`@@` scopes, an entry of a
//!   `SET` list, an executable comment's body, PostgreSQL `SET client_encoding`/`SET NAMES`/
//!   `set_config`); a psql `\encoding` is pre-decided (a client command the server never runs);
//! - in a MySQL/MariaDB script sent as one (`Expect::Script`: one multi-statement `COM_QUERY`,
//!   which lexes each statement only when it reaches it), an item that may change the client
//!   character set in a way the classifier cannot read (`EXECUTE`, dynamic SQL, an unread
//!   `SET`) followed by any other item makes the boundaries after it unknown:
//!   `AmbiguousBoundary`, pre-decided. PostgreSQL parses a simple-query message whole, in the
//!   encoding it arrived in, so its scripts keep their items.

use sql_dialect::{ClientFlavor, DialectCtx, DialectId, LexModes};
use sql_safety::{
    Actor, ClassifyCtx, CoarseClass, Expect, Profile, ReasonCode, SafetyReport, Verdict, classify,
    decide,
};

const PROFILES: [Profile; 5] = [
    Profile::ReadOnly,
    Profile::ReadOnlyPlusExplain,
    Profile::ReadWriteDml,
    Profile::Ddl,
    Profile::Admin,
];

fn ctx(d: DialectId, expect: Expect) -> ClassifyCtx {
    let flavor = if matches!(d, DialectId::Postgres) {
        ClientFlavor::Psql
    } else {
        ClientFlavor::None
    };
    // The session's default modes, known (a read-write console's context read).
    ClassifyCtx::new(DialectCtx::new(d, None), flavor, expect)
        .with_known_modes(LexModes::default_for(d))
}

fn run(d: DialectId, sql: &str, expect: Expect) -> SafetyReport {
    classify(sql, &ctx(d, expect))
}

fn codes(r: &SafetyReport) -> Vec<ReasonCode> {
    r.items
        .iter()
        .flat_map(|i| i.reasons.iter().map(|x| x.code))
        .chain(r.pre_decision.iter().flatten().map(|x| x.code))
        .collect()
}

fn denied_everywhere(r: &SafetyReport) -> bool {
    PROFILES.iter().all(|p| {
        [Actor::Human, Actor::AiAgent, Actor::Automation]
            .iter()
            .all(|a| matches!(decide(r, *p, *a).verdict, Verdict::Deny(_)))
    })
}

const MYSQL_FAMILY: [DialectId; 2] = [DialectId::MySql, DialectId::MariaDb];

/// Every MySQL/MariaDB form that sets the client character set (or the connection's character
/// set or collation) is denied in every profile, for every actor.
#[test]
fn mysql_encoding_changes_are_denied_in_every_profile() {
    let forms = [
        "SET NAMES gbk",
        "SET NAMES 'big5'",
        "SET NAMES sjis COLLATE sjis_japanese_ci",
        "SET NAMES DEFAULT",
        "set names cp932",
        "SET CHARACTER SET gbk",
        "SET CHARSET gb18030",
        "SET character_set_client = gbk",
        "SET character_set_client = @saved_cs_client",
        "SET character_set_client = DEFAULT",
        "SET SESSION character_set_client = gbk",
        "SET LOCAL character_set_client = gbk",
        "SET @@session.character_set_client = gbk",
        "SET @@SESSION.CHARACTER_SET_CLIENT = 'gbk'",
        "SET @@character_set_client = big5",
        "SET @@local.character_set_client = sjis",
        "SET `character_set_client` = gbk",
        "SET @a = 1, character_set_client = gbk",
        "SET @a = 1, @@session.character_set_client = gbk",
        "SET @a = 1, NAMES gbk",
        "SET character_set_connection = gbk",
        "SET collation_connection = gbk_chinese_ci",
        // The server's variable lookup folds case and accents: a name with a letter outside
        // ASCII may still be `character_set_client`.
        "SET charácter_set_client = gbk",
        "SET @@session.CHARACTER_SET_CLİENT = gbk",
        "SET @a = 1, `charácter_set_client` = gbk",
    ];
    for d in MYSQL_FAMILY {
        for sql in forms {
            let r = run(d, sql, Expect::SingleStatement);
            assert!(denied_everywhere(&r), "{d:?}: `{sql}`: {:?}", codes(&r));
            assert_ne!(r.request_class, CoarseClass::Read, "{d:?}: `{sql}`");
        }
    }
}

/// An executable comment's body is read like the statement it holds: an encoding change in
/// one (a dump's `/*!40101 SET NAMES … */` form) is denied in every profile too, never a
/// harmless statement.
#[test]
fn mysql_encoding_change_in_an_executable_comment_is_denied() {
    for d in MYSQL_FAMILY {
        for sql in [
            "/*!40101 SET NAMES gbk */",
            "/*!SET NAMES gbk*/",
            "/*!40101 SET character_set_client = @saved_cs_client */",
            "/*M!100100 SET character_set_client = big5 */",
        ] {
            let r = run(d, sql, Expect::SingleStatement);
            assert!(
                denied_everywhere(&r) || r.pre_decision.is_some(),
                "{d:?}: `{sql}`: {:?}",
                codes(&r)
            );
            assert_ne!(r.request_class, CoarseClass::Read, "{d:?}: `{sql}`");
        }
    }
}

/// PostgreSQL: `SET client_encoding`, `SET NAMES` and `set_config('client_encoding', …)` are
/// denied in every profile; a `set_config` whose name is not a literal is never a read; a psql
/// `\encoding` is a client command (pre-decided, and the server never runs it).
#[test]
fn pg_encoding_changes_are_denied_in_every_profile() {
    for sql in [
        "SET client_encoding = 'SJIS'",
        "SET client_encoding TO 'BIG5'",
        "SET SESSION client_encoding = 'UHC'",
        "SET LOCAL client_encoding = 'GB18030'",
        "SET client_encoding = DEFAULT",
        "SET NAMES 'GBK'",
        "SELECT set_config('client_encoding', 'SJIS', false)",
        "SELECT pg_catalog.set_config('client_encoding', 'JOHAB', false)",
    ] {
        let r = run(DialectId::Postgres, sql, Expect::SingleStatement);
        assert!(denied_everywhere(&r), "`{sql}`: {:?}", codes(&r));
    }
    let r = run(
        DialectId::Postgres,
        "SELECT set_config(lower('CLIENT_ENCODING'), 'SJIS', false)",
        Expect::SingleStatement,
    );
    assert_ne!(r.request_class, CoarseClass::Read, "{:?}", codes(&r));
    assert!(
        !PROFILES
            .iter()
            .any(|p| decide(&r, *p, Actor::Human).allows()),
        "{:?}",
        codes(&r)
    );
    let r = run(DialectId::Postgres, "\\encoding SJIS", Expect::Script);
    assert!(
        codes(&r).contains(&ReasonCode::ClientCommand),
        "{:?}",
        codes(&r)
    );
    assert!(r.pre_decision.is_some());
}

/// The reviewer's texts: one string to Hacivat, so one `SELECT` that reads. The drivers make
/// sure the server reads them the same way (the client encoding pinned); the classifier itself
/// must keep reading them as written.
#[test]
fn the_attack_texts_read_as_one_statement() {
    for d in MYSQL_FAMILY {
        let r = run(d, "SELECT '丁\\'; DROP TABLE orders; -- '", Expect::Script);
        assert_eq!(r.items.len(), 1, "{d:?}: {:?}", codes(&r));
        assert_eq!(r.request_class, CoarseClass::Read, "{d:?}");
    }
    let r = run(
        DialectId::Postgres,
        "SELECT E'丁\\'; DELETE FROM actor; --'",
        Expect::Script,
    );
    assert_eq!(r.items.len(), 1, "{:?}", codes(&r));
    assert_eq!(r.request_class, CoarseClass::Read);
}

/// MySQL/MariaDB, a script sent as one: after an item that may change the client character
/// set in a way the classifier cannot read, where the later statements end is unknown.
#[test]
fn mysql_script_after_an_unreadable_charset_change_has_no_known_boundary() {
    for d in MYSQL_FAMILY {
        for sql in [
            "EXECUTE s; SELECT '丁\\'; DROP TABLE orders; -- '",
            "EXECUTE s USING @a; SELECT 1",
            "PREPARE s FROM @q; EXECUTE s; SELECT 1",
            "SET NAMES gbk; SELECT 1",
            "SET @a = 1, NAMES gbk; SELECT 1",
        ] {
            let r = run(d, sql, Expect::Script);
            assert!(
                codes(&r).contains(&ReasonCode::AmbiguousBoundary),
                "{d:?}: `{sql}`: {:?}",
                codes(&r)
            );
            assert!(r.pre_decision.is_some(), "{d:?}: `{sql}`");
            assert!(denied_everywhere(&r), "{d:?}: `{sql}`");
        }
    }
    // MariaDB's `EXECUTE IMMEDIATE` runs text built at run time.
    let r = run(
        DialectId::MariaDb,
        "EXECUTE IMMEDIATE @q; SELECT 1",
        Expect::Script,
    );
    assert!(
        codes(&r).contains(&ReasonCode::AmbiguousBoundary),
        "{:?}",
        codes(&r)
    );
}

/// What keeps its items: a change that is the last item (nothing after it is read in the
/// changed encoding), harmless `SET`s, routine calls (MySQL and MariaDB run a routine in its
/// creation character set and restore the caller's afterwards), one unit sent alone, and
/// PostgreSQL scripts (parsed whole, in the encoding they arrived in).
#[test]
fn what_keeps_its_items() {
    for d in MYSQL_FAMILY {
        for sql in [
            "SELECT 1; EXECUTE s",
            "SET @q = 'SET NAMES gbk'; SELECT 1",
            "CALL p(); SELECT 1",
            "SELECT 1; SELECT 2",
            "USE hv; SELECT 1",
        ] {
            let r = run(d, sql, Expect::Script);
            assert!(
                !codes(&r).contains(&ReasonCode::AmbiguousBoundary),
                "{d:?}: `{sql}`: {:?}",
                codes(&r)
            );
            assert_eq!(r.items.len(), 2, "{d:?}: `{sql}`");
        }
        let r = run(d, "EXECUTE s", Expect::SingleStatement);
        assert!(
            !codes(&r).contains(&ReasonCode::AmbiguousBoundary),
            "{d:?}: {:?}",
            codes(&r)
        );
    }
    let r = run(
        DialectId::Postgres,
        "EXECUTE s; SELECT E'丁\\'; DELETE FROM actor; --'",
        Expect::Script,
    );
    assert!(
        !codes(&r).contains(&ReasonCode::AmbiguousBoundary),
        "{:?}",
        codes(&r)
    );
    assert_eq!(r.items.len(), 2);
}
