//! The console registry (working since Task 1b): every console's state, by its ID and its tab,
//! and the focused one.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use hacivat_exec::SessionLog;
use hacivat_proto::ProfileId;
use hacivat_session::session::{ClientId, SessionHandle};
use hacivat_sql_editor::SqlLanguageService;
use hacivat_ui::panes::TabId;
use hacivat_ui_core::gpui_surface::{App, Entity, Global};
use hacivat_ui_editor::EditorView;
use sql_dialect::DialectCtx;

use crate::results::ConsoleResults;

/// A console's ID, unique in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConsoleId(pub u64);

/// One console: its tab and number, its binding and client, its session, editor and results,
/// its SQL context, its own output log, and the language service its editor was opened with
/// (Run reuses its analysis through `doc_snapshot`, R-M3-22; the console's dialect reaches it
/// through `set_sql_context`, R-M3-39).
#[derive(Debug, Clone)]
pub struct ConsoleState {
    pub id: ConsoleId,
    pub tab: TabId,
    pub n: u32,
    pub profile: Option<ProfileId>,
    pub client: ClientId,
    pub session: Option<SessionHandle>,
    pub editor: Option<Entity<EditorView>>,
    pub results: Option<Entity<ConsoleResults>>,
    pub sql: Option<DialectCtx>,
    pub log: Arc<SessionLog>,
    // ## m3a-t01b-seams (fix round 1)
    pub service: Option<Rc<SqlLanguageService>>,
}

// ## m4b-t01b-seams (named lines, plan Task 1b): where a console's text comes from.
/// Where a console's text comes from: a console of its own (M3, the default), or a script file
/// of a library, opened under the console's connection and `database` (R-M4b-4; `None`: the
/// profile's own database). A script console is never bound by a connect (R-M4b-30) and never
/// autosaves into the consoles folder (R-M4b-5); Task 14 fills both.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum ConsoleSource {
    #[default]
    Console,
    Script {
        library: crate::scripts::LibraryId,
        rel: crate::scripts::RelPath,
        database: Option<crate::scripts::DatabaseName>,
    },
}

/// Every console (a global).
#[derive(Debug, Default)]
pub struct Consoles {
    by_tab: HashMap<TabId, ConsoleId>,
    states: HashMap<ConsoleId, ConsoleState>,
    focused: Option<ConsoleId>,
    next: u64,
    // ## m4b-t01b-seams: each console's source beside its state, so every `ConsoleState`
    // literal (M3's restore included) stays a console of its own: a console with no entry is
    // `ConsoleSource::Console`.
    sources: HashMap<ConsoleId, ConsoleSource>,
}

impl Global for Consoles {}

impl Consoles {
    /// Registers `s` under a fresh ID (the registry assigns `s.id`), keyed by its tab; returns
    /// the ID. A console registered for a tab replaces the tab's earlier one.
    pub fn register(cx: &mut App, mut s: ConsoleState) -> ConsoleId {
        let c = cx.default_global::<Consoles>();
        c.next += 1;
        let id = ConsoleId(c.next);
        s.id = id;
        if let Some(old) = c.by_tab.insert(s.tab, id) {
            c.states.remove(&old);
            // ## m4b-t01b-seams
            c.sources.remove(&old);
        }
        c.states.insert(id, s);
        id
    }

    pub fn get(cx: &App, id: ConsoleId) -> Option<&ConsoleState> {
        cx.try_global::<Consoles>()?.states.get(&id)
    }

    /// Changes console `id`'s state (nothing when it is gone).
    pub fn update(cx: &mut App, id: ConsoleId, f: impl FnOnce(&mut ConsoleState)) {
        if let Some(s) = cx.default_global::<Consoles>().states.get_mut(&id) {
            f(s);
        }
    }

    /// The console of `tab`.
    pub fn by_tab(cx: &App, tab: TabId) -> Option<ConsoleId> {
        cx.try_global::<Consoles>()?.by_tab.get(&tab).copied()
    }

    /// Forgets console `id` (its tab closed).
    pub fn remove(cx: &mut App, id: ConsoleId) {
        let c = cx.default_global::<Consoles>();
        if let Some(s) = c.states.remove(&id) {
            c.by_tab.remove(&s.tab);
        }
        // ## m4b-t01b-seams
        c.sources.remove(&id);
        if c.focused == Some(id) {
            c.focused = None;
        }
        // ## m5-t40-lint-config (named line): its lint inputs go with it.
        crate::console::lint_wiring::detach(id, cx);
    }

    // ## m4b-t01b-seams (named lines, plan Task 1b)
    /// Where console `id`'s text comes from ([`ConsoleSource::Console`] unless set).
    pub fn source(cx: &App, id: ConsoleId) -> ConsoleSource {
        cx.try_global::<Consoles>()
            .and_then(|c| c.sources.get(&id).cloned())
            .unwrap_or_default()
    }

    /// Sets console `id`'s source (Task 14, right after it registers a script console);
    /// nothing for a console that is gone.
    pub fn set_source(cx: &mut App, id: ConsoleId, source: ConsoleSource) {
        let c = cx.default_global::<Consoles>();
        if !c.states.contains_key(&id) {
            return;
        }
        match source {
            ConsoleSource::Console => {
                c.sources.remove(&id);
            }
            script => {
                c.sources.insert(id, script);
            }
        }
    }

    /// The console the user last focused (`focused_console` prefers the focused editor).
    pub fn focused(cx: &App) -> Option<ConsoleId> {
        cx.try_global::<Consoles>()?.focused
    }

    pub fn set_focused(cx: &mut App, id: Option<ConsoleId>) {
        cx.default_global::<Consoles>().focused = id;
    }

    /// Every console's ID, in no particular order.
    pub fn ids(cx: &App) -> Vec<ConsoleId> {
        cx.try_global::<Consoles>()
            .map(|c| c.states.keys().copied().collect())
            .unwrap_or_default()
    }
}
