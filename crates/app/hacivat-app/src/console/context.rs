//! ## xtb-t1-commands: the context a new query console opens in (the explorer's Query console,
//! spec "Query console: a new console on the selected connection, or on the selected database
//! or schema node's context"), and the context Locate looks for (a console's own).
//!
//! - **The context of a node.** A database row is its database; a schema row is its schema
//!   (PostgreSQL: the database and the schema; MySQL and MariaDB: the schema is the database);
//!   an object is its namespace's; SQLite has no level to switch, so its context is the
//!   profile alone. Any other row is its profile.
//! - **Opening.** A new console bound to the profile opens in the focused pane; a profile that
//!   is not connected connects; once the console's session is idle, one `SwitchSchema` moves it
//!   to the schema (PostgreSQL) or the database (MySQL, MariaDB). A request whose tab closed or
//!   whose session broke first is dropped.
//! - **Another PostgreSQL database.** A console's session is on the profile's database, so a
//!   database row (or a node below one) of another database cannot get its console: the command
//!   is disabled with its reason (ruling R-EX-2), as Open data refuses the same case.

use std::rc::Rc;

use hacivat_l10n::ArgValue;
use hacivat_meta::kind::{DbLevel, database_level};
use hacivat_meta::{NsKey, NsKind};
use hacivat_proto::{DbmsKind, ProfileId};
use hacivat_session::session::{Request, SessionState};
use hacivat_ui::actions::{ActionDef, ActionRegistry};
use hacivat_ui::panes::TabId;
use hacivat_ui_core::gpui_surface::{App, Global, SharedString, Window};

use crate::commands::reasons;
use crate::connections::ConnectionsModel;
use crate::console::registry::Consoles;
use crate::explorer::adapter::NodeInfo;
use crate::shell::{TabKind, Workspace};

/// Where a console works: its profile, and the database and schema it is on (`None`: the
/// session's default).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleContext {
    pub profile: ProfileId,
    pub database: Option<String>,
    pub schema: Option<String>,
}

impl ConsoleContext {
    /// The profile alone (its session's default database and schema).
    pub fn profile(profile: ProfileId) -> Self {
        ConsoleContext {
            profile,
            database: None,
            schema: None,
        }
    }
}

fn engine(profile: ProfileId, cx: &App) -> Option<DbmsKind> {
    Some(cx.try_global::<ConnectionsModel>()?.get(profile)?.engine)
}

/// The context of namespace `ns` of `profile` on `level`.
fn of_namespace(profile: ProfileId, ns: &NsKey, level: DbLevel) -> ConsoleContext {
    let name = |i: usize| ns.path.get(i).map(|n| n.to_string());
    match (level, ns.kind) {
        (DbLevel::File, _) => ConsoleContext::profile(profile),
        (DbLevel::Database, NsKind::Database) => ConsoleContext {
            profile,
            database: name(0),
            schema: None,
        },
        (DbLevel::Database, _) => ConsoleContext {
            profile,
            database: name(0),
            schema: ns.path.last().map(|n| n.to_string()),
        },
        (DbLevel::SchemaIsDatabase, _) => ConsoleContext {
            profile,
            database: ns.path.last().map(|n| n.to_string()),
            schema: None,
        },
    }
}

/// The context of explorer row `info` (`None` for an environment header).
pub fn context_of_node(info: &NodeInfo, cx: &App) -> Option<ConsoleContext> {
    let profile = match info {
        NodeInfo::Environment(_) => return None,
        NodeInfo::Profile(p)
        | NodeInfo::Database { profile: p, .. }
        | NodeInfo::Schema { profile: p, .. }
        | NodeInfo::BuiltIn { profile: p, .. }
        | NodeInfo::Group { profile: p, .. }
        | NodeInfo::Object { profile: p, .. }
        | NodeInfo::Contributed { profile: p } => *p,
    };
    let level = database_level(engine(profile, cx)?);
    Some(match info {
        NodeInfo::Database { name, .. } => {
            of_namespace(profile, &NsKey::database(name.clone()), level)
        }
        NodeInfo::Schema { ns, .. } => of_namespace(profile, ns, level),
        NodeInfo::Object { key, .. } => match crate::explorer::live::ns_of_object(profile, key, cx)
        {
            Some(ns) => of_namespace(profile, &ns, level),
            None => ConsoleContext::profile(profile),
        },
        NodeInfo::BuiltIn {
            database: Some(db), ..
        } => of_namespace(profile, &NsKey::database(db.clone()), level),
        _ => ConsoleContext::profile(profile),
    })
}

/// The context of the explorer's selection: the tree cursor's row, else the selected profile.
pub fn context_of_selection(cx: &App) -> Option<ConsoleContext> {
    if let Some(tree) = crate::connections::explorer::tree(cx) {
        let t = tree.read(cx);
        // ## xtb-fr1 (m7): a shown cursor row decides alone (a header: no connection).
        if let Some(key) = t.cursor().filter(|k| t.flat().index_of(*k).is_some()) {
            return t
                .model()
                .info(key)
                .and_then(|info| context_of_node(&info, cx));
        }
    }
    let m = cx.try_global::<ConnectionsModel>()?;
    let id = m
        .selected()
        .filter(|id| crate::connections::explorer::is_visible(cx, *id))?;
    m.get(id).map(|_| ConsoleContext::profile(id))
}

/// The context console tab `tab` (of `kind`) works in: its profile and its session's database
/// and schema (`None` for a tab that is no bound console).
pub fn context_of_tab(kind: TabKind, tab: TabId, cx: &App) -> Option<ConsoleContext> {
    let TabKind::Console {
        profile: Some(profile),
        ..
    } = kind
    else {
        return None;
    };
    let level = database_level(engine(profile, cx)?);
    let schema = Consoles::by_tab(cx, tab)
        .and_then(|id| Consoles::get(cx, id))
        .and_then(|s| s.session.as_ref())
        .and_then(|s| s.state().borrow().schema.clone());
    let own = cx
        .try_global::<ConnectionsModel>()
        .and_then(|m| m.get(profile))
        .and_then(|p| p.database.clone());
    let nonempty = |s: Option<String>| s.filter(|s| !s.is_empty());
    Some(match level {
        DbLevel::File => ConsoleContext::profile(profile),
        DbLevel::Database => ConsoleContext {
            profile,
            database: nonempty(schema.as_ref().and_then(|s| s.database.clone())).or(own),
            schema: nonempty(schema.and_then(|s| s.schema)),
        },
        DbLevel::SchemaIsDatabase => ConsoleContext {
            profile,
            database: nonempty(schema.and_then(|s| s.schema.or(s.database))).or(own),
            schema: None,
        },
    })
}

/// Why `ctx` cannot get a console (ruling R-EX-2): on PostgreSQL a console's session is on the
/// profile's database, so another database (or an unknown current one) is refused.
pub fn refusal(ctx: &ConsoleContext, cx: &App) -> Option<SharedString> {
    let db = ctx.database.as_deref()?;
    if database_level(engine(ctx.profile, cx)?) != DbLevel::Database {
        return None;
    }
    let current = crate::explorer::live::session_database(ctx.profile, cx).or_else(|| {
        cx.try_global::<ConnectionsModel>()
            .and_then(|m| m.get(ctx.profile))
            .and_then(|p| p.database.clone())
    });
    match current {
        Some(current) if current == db => None,
        Some(current) => Some(crate::explorer::live::text(
            cx,
            "hv-reason-console-other-db",
            vec![
                ("current", ArgValue::Text(current)),
                ("database", ArgValue::Text(db.to_string())),
            ],
        )),
        None => Some(crate::explorer::live::text(
            cx,
            "hv-reason-console-db-unknown",
            vec![("database", ArgValue::Text(db.to_string()))],
        )),
    }
}

/// What the new console switches to once idle: the schema on PostgreSQL, the database on
/// MySQL and MariaDB, nothing on SQLite.
fn switch_target(ctx: &ConsoleContext, cx: &App) -> Option<String> {
    match database_level(engine(ctx.profile, cx)?) {
        DbLevel::Database => ctx.schema.clone(),
        DbLevel::SchemaIsDatabase => ctx.database.clone(),
        DbLevel::File => None,
    }
}

/// Opens a new console in `ctx` (focused pane): connects the profile when it is not, and moves
/// the session to the context's schema or database once it is idle. `None` when it is refused
/// ([`refusal`]) or no workspace is open.
pub fn open_in_context(ctx: ConsoleContext, window: &mut Window, cx: &mut App) -> Option<TabId> {
    if refusal(&ctx, cx).is_some() {
        return None;
    }
    let ws = window.root::<Workspace>().flatten()?;
    let profile = ctx.profile;
    let tab = ws.update(cx, |ws, cx| ws.open_console_tab(Some(profile), window, cx))?;
    crate::connections::commands::connect(profile, cx);
    if let Some(target) = switch_target(&ctx, cx) {
        queue_schema(tab, profile, target, cx);
    }
    Some(tab)
}

// ---- the switch once idle ----------------------------------------------------------------------

/// One console waiting to switch its schema (or database).
struct Pending {
    tab: TabId,
    profile: ProfileId,
    name: String,
    /// The console was seen built (a later absence means its tab closed).
    seen: bool,
}

#[derive(Default)]
struct Switches {
    pending: Vec<Pending>,
    observing: bool,
}

impl Global for Switches {}

/// Queues one `SwitchSchema(name)` for console `tab` of `profile`, sent once its session is
/// idle. ## xtb-fr1 (m15): a stale one is dropped: its tab closed (before or after its console
/// was built), its session broke, or its profile is neither connected nor connecting (the
/// connect failed or was cancelled; a later connect never switches a console by surprise).
pub(crate) fn queue_schema(tab: TabId, profile: ProfileId, name: String, cx: &mut App) {
    let s = cx.default_global::<Switches>();
    s.pending.push(Pending {
        tab,
        profile,
        name,
        seen: false,
    });
    if !s.observing {
        s.observing = true;
        cx.observe_global::<Consoles>(try_switches).detach();
        cx.observe_global::<crate::exec_ui::ExecUi>(try_switches)
            .detach();
        cx.observe_global::<ConnectionsModel>(try_switches).detach();
        cx.observe_global::<crate::shell::workspace::ActiveTab>(try_switches)
            .detach();
    }
    try_switches(cx);
}

/// The switches still waiting (tests).
pub fn queued_switches(cx: &App) -> usize {
    cx.try_global::<Switches>().map_or(0, |s| s.pending.len())
}

/// Whether `tab` is open in a workspace window (`None` while none can be read).
fn tab_open(tab: TabId, cx: &App) -> Option<bool> {
    let mut read_any = false;
    for w in cx.windows() {
        let Some(ws) = w.downcast::<Workspace>() else {
            continue;
        };
        let Ok(ws) = ws.read(cx) else {
            continue;
        };
        read_any = true;
        if ws.tab_kind(tab).is_some() {
            return Some(true);
        }
    }
    read_any.then_some(false)
}

fn try_switches(cx: &mut App) {
    if cx
        .try_global::<Switches>()
        .is_none_or(|s| s.pending.is_empty())
    {
        return;
    }
    let pending = std::mem::take(&mut cx.global_mut::<Switches>().pending);
    let mut keep = Vec::new();
    for mut p in pending {
        if !crate::explorer::live::is_live(p.profile, cx) || tab_open(p.tab, cx) == Some(false) {
            continue;
        }
        let Some(state) = Consoles::by_tab(cx, p.tab).and_then(|id| Consoles::get(cx, id)) else {
            if !p.seen {
                keep.push(p);
            }
            continue;
        };
        p.seen = true;
        let Some(session) = state.session.clone() else {
            keep.push(p);
            continue;
        };
        let now = session.state().borrow().state.clone();
        match now {
            SessionState::Idle => {
                drop(session.submit(Request::SwitchSchema(p.name.clone())));
            }
            SessionState::Broken(_) => {}
            _ => keep.push(p),
        }
    }
    cx.global_mut::<Switches>().pending.extend(keep);
}

// ---- the command -------------------------------------------------------------------------------

/// `console.new_for_selection`: a new console in the explorer selection's context.
fn new_for_selection(window: &mut Window, cx: &mut App) {
    if let Some(ctx) = context_of_selection(cx) {
        open_in_context(ctx, window, cx);
    }
}

fn can_open(cx: &App) -> bool {
    cx.has_global::<ConnectionsModel>()
        && context_of_selection(cx).is_some_and(|ctx| refusal(&ctx, cx).is_none())
}

fn reason(cx: &App) -> Option<SharedString> {
    match context_of_selection(cx) {
        None => Some(reasons::fixed("hv-reason-select-connection", cx)),
        Some(ctx) => refusal(&ctx, cx),
    }
}

/// Registers `console.new_for_selection` (Workspace context: the palette and ⇧⌘L work from
/// anywhere; it acts on the explorer's selection).
pub fn register(cx: &mut App) {
    let reg = cx.default_global::<ActionRegistry>();
    let _ = reg.register(ActionDef {
        id: "console.new_for_selection",
        title_id: "hv-cmd-console-new-for-selection",
        context: "Workspace",
        run: Rc::new(new_for_selection),
        enabled: can_open,
    });
    reasons::register("console.new_for_selection", reason, cx);
}
