//! The function catalog in completion (Task 34; alg/12 SQL-COMPL-06 data, SQL-COMPL-04 step 6,
//! SQL-COMPL-05 step 3's `*` in `count(`).
//!
//! - **The curated core** is `sql-catalog`'s (`sql_catalog::builtin::curated`, from
//!   `data/functions/<dialect>.toml`, R-07). MySQL, MariaDB and SQLite built-ins come from it
//!   ([`builtins`]: the view's built-ins layer, merged with the snapshot's name-only rows by
//!   the overlay, which never overrides an introspected signature); PostgreSQL's come from
//!   `pg_catalog` (`pg_proc`), so while `pg_catalog` is not loaded they stay `Unknown` and the
//!   position is incomplete. An unqualified MySQL/MariaDB call is the built-in's (the manual's
//!   "Function Name Parsing and Resolution"), so a stored function of a built-in's name is not
//!   offered unqualified.
//! - **The call shape** ([`function_insert`]): `name()` with the caret inside, after the
//!   parentheses when the function takes no argument; `name() OVER ()` with the caret inside
//!   the window for a window-only function (a `Window` signature, or the curated flag); the
//!   bare name where the curated row says the parentheses are prohibited or optional and no
//!   argument is taken (`current_date`, MySQL `CURRENT_TIMESTAMP`).
//! - **`count(`** ([`star_candidate`]): in its first argument `*` is offered first: the
//!   column position's role (+100), the current level's columns (+60), and step 3's special
//!   `*` term (+50).

use std::sync::Arc;

use sql_catalog::builtin::{CuratedFn, Parens, curated_fn};
use sql_catalog::lookup::Lookup;
use sql_catalog::{FnKind, FnSig};
use sql_dialect::DialectId;
use sql_syntax::SyntaxKind;
use sql_text::TextSize;

use super::context::{Detected, Role, path_of};
use super::{Candidate, InsertText, ItemKind};
use crate::Msg;

/// The built-in routines an unqualified name may call (the view's built-ins layer):
/// `Found(rows)` for MySQL, MariaDB and SQLite, `Found([])` for PostgreSQL (its built-ins are
/// `pg_catalog`'s, listed by the search path), `Unknown` for a dialect without curated rows.
pub(crate) fn builtins(det: &Detected) -> Lookup<Arc<[FnSig]>> {
    match &det.view {
        Some(v) => v.builtins().all_functions(),
        None => Lookup::Unknown(sql_catalog::UnknownReason::NotLoaded),
    }
}

/// Whether `d`'s built-ins are `pg_catalog`'s (the curated PostgreSQL rows apply).
pub(crate) fn pg_like(d: DialectId) -> bool {
    matches!(
        d,
        DialectId::Postgres
            | DialectId::PgWire(
                sql_dialect::PgWireFlavor::Timescale | sql_dialect::PgWireFlavor::Yugabyte
            )
    )
}

/// The curated PostgreSQL built-ins as `pg_catalog` signatures, offered while `pg_catalog` is
/// not loaded (the list stays incomplete): a row's documented call forms, or one signature
/// whose arguments are not known.
pub(crate) fn pg_curated_sigs(d: DialectId) -> Vec<FnSig> {
    let schema: Arc<str> = Arc::from("pg_catalog");
    let mut out = Vec::new();
    for r in sql_catalog::builtin::curated(d) {
        if r.sigs.is_empty() {
            let mut s = FnSig::name_only(schema.clone(), r.name.clone(), r.kind);
            s.returns_set = r.returns_set;
            out.push(s);
        } else {
            out.extend(r.sigs.iter().map(|s| FnSig {
                schema: schema.clone(),
                ..s.clone()
            }));
        }
    }
    out
}

/// Whether the built-in `name` exists on the session's server: a curated row newer than a known
/// server version is not offered (SQLite's `concat`, 3.44); an unknown version offers it.
pub(crate) fn available(d: &sql_dialect::DialectCtx, name: &str) -> bool {
    match (curated(d.id, name).and_then(|r| r.since), d.version) {
        (Some(since), Some(v)) => v >= since,
        _ => true,
    }
}

/// The curated row of a function, when there is one.
pub(crate) fn curated(d: DialectId, name: &str) -> Option<&'static CuratedFn> {
    curated_fn(d, name)
}

/// The text a function item inserts (module docs): `rendered` is its name as written;
/// `builtin`: the routine is the dialect's built-in (only then do the curated rows apply, never
/// to a user routine of the same name, ## m5-t34-fr1).
pub(crate) fn function_insert(
    d: DialectId,
    sigs: &[&FnSig],
    rendered: &str,
    builtin: bool,
) -> InsertText {
    let name = sigs.first().map_or(rendered, |s| &*s.name);
    let row = if builtin { curated(d, name) } else { None };
    // Window-only: the curated flag for a built-in (PostgreSQL's `rank` is also a `WITHIN GROUP`
    // aggregate), else every overload a window function.
    let window_only = match row {
        Some(r) => r.window_only,
        None => !sigs.is_empty() && sigs.iter().all(|s| s.kind == FnKind::Window),
    };
    // No required argument known: every overload's arguments are optional or not known (I6:
    // PostgreSQL's `current_timestamp` while `pg_catalog` is not loaded).
    let no_required = sigs.iter().all(|s| {
        s.args
            .as_ref()
            .is_none_or(|a| a.iter().all(|x| x.has_default))
    });
    let parens = row.map_or(Parens::Required, |r| r.parens);
    if parens == Parens::Prohibited || (parens == Parens::Optional && no_required && !window_only) {
        // A special form written without parentheses is the keyword itself (PostgreSQL's
        // `current_date`): quoted it would name a column, so its own spelling is inserted.
        return InsertText {
            text: Arc::from(name),
            caret: None,
        };
    }
    let takes_none = sigs
        .iter()
        .all(|s| s.args.as_ref().is_some_and(Vec::is_empty))
        && !sigs.is_empty();
    if window_only {
        // The caret in the window (`row_number() OVER (┃)`), or in the call when it takes
        // arguments (`lag(┃) OVER ()`).
        let text = format!("{rendered}() OVER ()");
        let caret = if takes_none {
            TextSize::of(&text) - TextSize::from(1)
        } else {
            TextSize::of(rendered) + TextSize::from(1)
        };
        return InsertText {
            caret: Some(caret),
            text: Arc::from(text),
        };
    }
    let text = format!("{rendered}()");
    InsertText {
        caret: (!takes_none).then(|| TextSize::of(&text) - TextSize::from(1)),
        text: Arc::from(text),
    }
}

/// `*` in `count(`'s first argument (module docs).
pub(crate) fn star_candidate(det: &Detected, out: &mut Vec<Candidate>) {
    let ctx = &det.ctx;
    if !ctx.qualifier.is_empty() || ctx.quote.is_some() || ctx.role != Role::Column {
        return;
    }
    let Some(tok) = &det.marker else { return };
    // The marker is the whole first argument: COLUMN_REF → ARG (the first) → ARG_LIST → CALL.
    let Some(col) = tok
        .parent_ancestors()
        .find(|n| n.kind() == SyntaxKind::COLUMN_REF)
    else {
        return;
    };
    let Some(arg) = col.parent().filter(|n| n.kind() == SyntaxKind::ARG) else {
        return;
    };
    let Some(list) = arg.parent().filter(|n| n.kind() == SyntaxKind::ARG_LIST) else {
        return;
    };
    if list
        .children()
        .find(|n| n.kind() == SyntaxKind::ARG)
        .as_ref()
        != Some(&arg)
    {
        return;
    }
    let Some(call) = list.parent().filter(|n| n.kind() == SyntaxKind::CALL_EXPR) else {
        return;
    };
    // ## m5-t34-fr1 (I5): `count(DISTINCT *)` and `count(ALL *)` are not SQL.
    let quantified = list
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .any(|t| t.text().eq_ignore_ascii_case("DISTINCT") || t.text().eq_ignore_ascii_case("ALL"));
    if quantified {
        return;
    }
    let is_count = call
        .children()
        .find(|n| n.kind() == SyntaxKind::QUALIFIED_NAME)
        .map(|q| path_of(&q))
        .is_some_and(
            |p| matches!(p.as_slice(), [n] if !n.quoted && n.text.eq_ignore_ascii_case("count")),
        );
    if !is_count {
        return;
    }
    out.push(Candidate {
        label: Arc::from("*"),
        kind: ItemKind::Column,
        detail: Some(Msg {
            code: Arc::from("compl.detail.all-columns"),
            args: Default::default(),
        }),
        bonus: 100 + 60 + 50,
        insert: InsertText {
            text: Arc::from("*"),
            caret: None,
        },
        defer: None,
    });
}
