// ## m5-sec1 (ADR 0005 `## m5-sec1`)
//! The client character set the server lexes statements in.
//!
//! Hacivat sends every statement as UTF-8 and classifies it as UTF-8 text. MySQL and MariaDB
//! lex a statement in the session's `character_set_client`; under `gbk`, `big5`, `sjis`,
//! `cp932` or `gb18030` a byte of a UTF-8 character can be a lead byte that swallows the
//! backslash after it (`丁` is `E4 B8 81`, and `81 5C` is one `gbk` character), so a string
//! Hacivat reads as one literal ends early on the server, and what follows runs as SQL (a second
//! statement over a multi-statement `COM_QUERY`, or more of the same statement). `swe7` reads
//! even some ASCII bytes as letters. So:
//!
//! - **Pinned at connect.** Every connection's setup runs [`PIN_SQL`] first (`mysql_async` runs
//!   the setup after the handshake and again after `COM_RESET_CONNECTION`; the connection is
//!   unverified while a reset runs and until its replay succeeded): a server that ignores the
//!   handshake's character set (`character_set_client_handshake = OFF`, an `init_connect`)
//!   still lexes as Hacivat does.
//! - **Checked again before the next send after text that may have changed it.** A text the
//!   driver sends over `COM_QUERY` (a `SET`, Run as one, a statement the server cannot prepare,
//!   a `batch`) and that [`may_change`] (a byte outside ASCII, or one of the words a change
//!   needs) leaves the connection *unverified*; the next `execute`, `batch`
//!   or typed `query` first reads [`PROBE_SQL`], and a character set that does not lex as UTF-8
//!   ([`lexes_as_utf8`]) is pinned again with [`PIN_SQL`] before anything of its own is sent.
//!   A read the server refuses is answered by the pin too; a failed pin (or a broken
//!   connection) refuses the send (its error), and nothing of the statement goes out.
//! - **Why the words are enough.** Every text goes out while the session lexes as UTF-8, so the
//!   server reads exactly its bytes. A statement that changes `character_set_client` names it
//!   (`SET NAMES`, `SET CHARSET`, `SET CHARACTER SET`, `character_set_client`,
//!   `character_set_connection`, `collation_connection`) or runs one built elsewhere
//!   (`EXECUTE`, MariaDB's `EXECUTE IMMEDIATE`); keywords and variable names cannot be escaped
//!   in MySQL, and a variable name spelled with letters outside ASCII (which the server's
//!   accent- and case-insensitive name lookup may still match) is a byte outside ASCII. A
//!   routine restores the caller's `character_set_client` and `collation_connection` when it
//!   returns. A prepared statement (`COM_STMT_PREPARE`) is never a `SET` (the driver sends
//!   every `SET` as text), and `EXECUTE` and compound statements cannot be prepared
//!   (`ER_UNSUPPORTED_PS`, then text): the prepared route never marks for lexing.
//! - **Results.** A routine does **not** restore `character_set_results` (CI run 46876037379):
//!   its `SET NAMES` changes the set later results come in. So [`PROBE_SQL`] reads all three
//!   variables and pins unless every one is UTF-8; a `CALL` marks; and a result whose text
//!   columns come in another set (`decode::result_charset`) is kept as bytes, never read as
//!   UTF-8 text (`execute` refuses it), and marks (`typed.rs`, `exec.rs`). The definitions
//!   are always fresh: MariaDB's metadata cache is not asked for (`mysql_async` patch §8).
//! - **Why not after every statement.** The read is a statement: it resets `ROW_COUNT()`,
//!   `FOUND_ROWS()` and the diagnostics area, and it would take a one-shot `SET TRANSACTION`'s
//!   characteristics for its own autocommit transaction. Only text that may have changed the
//!   character set pays for it, at the next send.
//! - Hacivat's own constant reads (`SHOW WARNINGS`, the connect and server probes) neither check
//!   nor mark: they hold no string, quote or backslash a lead byte could swallow, and their
//!   answers are only displayed.

use mysql_async::Conn;
use mysql_async::prelude::Queryable;

/// Pins the client character set (also `character_set_connection` and
/// `character_set_results`) to UTF-8.
pub const PIN_SQL: &str = "SET NAMES utf8mb4";

/// Reads the character sets the server lexes the next statement in (`character_set_client`),
/// converts its literals to (`character_set_connection`) and sends results in
/// (`character_set_results`).
pub const PROBE_SQL: &str = "SELECT @@SESSION.character_set_client, \
     @@SESSION.character_set_connection, @@SESSION.character_set_results";

/// Whether the server lexes statements in client character set `name` exactly as Hacivat lexes
/// UTF-8 text: only the UTF-8 sets (`utf8mb4`, `utf8mb3` and its old name `utf8`), ASCII case
/// folded. Anything else, an unknown name included, is pinned again (fail closed).
pub fn lexes_as_utf8(name: &str) -> bool {
    ["utf8mb4", "utf8mb3", "utf8"]
        .iter()
        .any(|n| name.trim().eq_ignore_ascii_case(n))
}

/// The words (ASCII case folded) one of which every statement that changes the client
/// character set holds (the module docs).
const CHANGE_WORDS: [&str; 5] = ["NAMES", "CHARSET", "CHARACTER", "COLLATION", "EXECUTE"];

/// Whether `sql`, sent as text, may have changed the client character set: it holds a byte
/// outside ASCII or one of [`CHANGE_WORDS`] anywhere (strings and comments included: a
/// version-gated executable comment is code on some servers). [`PIN_SQL`] itself (the read-only
/// guard's and the metadata connections' setup send it too) leaves the connection as pinned.
pub fn may_change(sql: &str) -> bool {
    if sql.trim().eq_ignore_ascii_case(PIN_SQL) {
        return false;
    }
    !sql.is_ascii() || {
        let upper = sql.to_ascii_uppercase();
        CHANGE_WORDS.iter().any(|w| upper.contains(w))
    }
}

/// Before a send: when `unverified`, reads the client character set and pins it again unless
/// it lexes as UTF-8; the connection is verified after. Any failure is the send's error (the
/// caller maps it as its own statement's: a server error leaves the connection in step).
pub(crate) async fn ensure(
    conn: &mut Conn,
    unverified: &mut bool,
) -> Result<(), mysql_async::Error> {
    if !*unverified {
        return Ok(());
    }
    // A row, never a typed conversion (`from_row` panics on a value out of shape). A read the
    // server refuses is answered by the pin, which decides by itself; only a broken
    // connection's error ends the check here.
    let all_utf8 = match conn.query_first::<mysql_async::Row, _>(PROBE_SQL).await {
        // Every one of the three (a `NULL` `character_set_results` too: no conversion).
        Ok(Some(row)) => (0..3).all(|i| match row.as_ref(i) {
            Some(mysql_async::Value::Bytes(b)) => std::str::from_utf8(b).is_ok_and(lexes_as_utf8),
            _ => false,
        }),
        Ok(None) | Err(mysql_async::Error::Server(_)) => false,
        Err(e) => return Err(e),
    };
    if !all_utf8 {
        conn.query_drop(PIN_SQL).await?;
    }
    *unverified = false;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_utf8_sets_lex_as_utf8() {
        for ok in ["utf8mb4", "UTF8MB4", "utf8mb3", "utf8", " utf8mb4 "] {
            assert!(lexes_as_utf8(ok), "{ok}");
        }
        for unsafe_set in [
            "gbk", "big5", "sjis", "cp932", "gb18030", "latin1", "swe7", "ascii", "binary", "",
            "utf8mb4x", "utf16",
        ] {
            assert!(!lexes_as_utf8(unsafe_set), "{unsafe_set}");
        }
    }

    #[test]
    fn what_may_change_the_character_set() {
        for marks in [
            "SET NAMES gbk",
            "set names 'big5'",
            "SET CHARSET sjis",
            "SET CHARACTER SET cp932",
            "SET character_set_client = gbk",
            "SET @@session.Character_Set_Client = @saved",
            "SET collation_connection = gbk_bin",
            "/*!40101 SET NAMES gbk */",
            "SET @a = 1, NAMES gbk",
            "EXECUTE s",
            "EXECUTE IMMEDIATE @q",
            "BEGIN NOT ATOMIC SET NAMES gbk; END",
            // A variable name outside ASCII (`á`), or any other byte outside ASCII.
            "SET char\u{e1}cter_set_client = gbk",
            "SET @a = '\u{15f}'",
            "SELECT '\u{4e01}\\'; DROP TABLE t; -- '",
        ] {
            assert!(may_change(marks), "{marks}");
        }
        assert!(may_change("SET NAMES utf8mb4 COLLATE utf8mb4_bin"));
        assert!(may_change("SET NAMES utf8mb4; SET NAMES gbk"));
        for keeps in [
            PIN_SQL,
            " set names UTF8MB4 ",
            "SET @a = 1",
            "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            "SET SESSION TRANSACTION READ ONLY",
            "SET time_zone = '+00:00'",
            "SET sql_mode = 'ANSI_QUOTES'",
            "START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY",
            "ROLLBACK",
            "SAVEPOINT hv_cursor",
            "USE `hv`",
            "SELECT 1; SELECT 2",
            "CALL p()",
            "PREPARE s FROM @q",
        ] {
            assert!(!may_change(keeps), "{keeps}");
        }
    }
}
