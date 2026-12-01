//! The explorer: the profile list of M2a became the database explorer tree (NOTES surface 8,
//! Task 18; M4 Task 14, R-M4-18, design/m4-explorer surfaces 1, 2, 4).
//!
//! - **Filter.** A `TextInput` ("Filter objects") matched through `PreparedQuery` against each
//!   profile's name and host (M2a) and every loaded catalog name (Task 14, D-074): Contains,
//!   Turkish-tolerant while the toggle in the field is on (its default is on for a Turkish UI
//!   language or region). Matches reveal their ancestors; the match count sits in the field;
//!   "No objects match" with Clear filter when nothing does. More than
//!   [`SYNC_FILTER_NAMES`] names are matched off the UI thread, latest wins. Its
//!   `InputEvent::Cancelled` (Escape in the field) runs the shell's Escape hook (P16).
//! - **Tree** (`hacivat_ui::tree`, Task 8) over [`ExplorerModel`] (Task 14): the environment
//!   headers of M2a (labels: by `EnvTag::severity_rank`, then "No environment" last, R31; with
//!   a count) and the profile rows as roots, each with its catalog below (R-M4-18). A profile
//!   row keeps its M2a content: the engine glyph, the name (strong while connected), the
//!   environment mark, the read-only lock (red only on production), the SSH route and the
//!   plaintext lock-open flags, and the live mark and meta (✓ and latency, the run marker, ⚠,
//!   the unplug glyph after an idle disconnect; otherwise the engine).
//! - **Selection and keys.** The tree's focus registers the key context `Explorer` (R20, P4).
//!   Selecting any row selects its profile in [`ConnectionsModel`] (the sheet follows it); the
//!   profile commands (Enter, ⌘E, ⌘D, ⌘⇧C, ⌫, Shift-F10) act only while the keyboard's row is a
//!   profile root ([`is_visible`]): elsewhere their chords pass through to the tree (Enter
//!   opens or toggles, Shift-F10 asks for the row's menu). Focusing the tree with nothing
//!   selected selects the first profile. Right-click on a profile row opens the connection menu
//!   of that row (the event's key, never the selection); a double-click connects.
//! - **Empty state** (NOTES §8): the title, one sentence, New connection, Paste URL and a ghost
//!   Import pg_service.conf…
//!
//! Debug selectors: `explorer-list` (the tree's frame) and the tree's own (`hv-tree-name-<key>`,
//! `hv-tree-flag-<key>-<i>`, `hv-tree-mark-<key>`); [`shown_rows`] lists what the tree shows.

use std::collections::HashMap;
use std::panic::Location;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hacivat_l10n::{Count, NoArgs, Text, ids};
use hacivat_proto::{EnvTag, ProfileId};
use hacivat_session::LiveState;
use hacivat_session::profile::{Profile, ProfileEndpoint, TransportSpec};
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::button::{Button, ButtonKind};
use hacivat_ui::focus_home::{HomeSlot, focus_home};
use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::input::{InputEvent, TextInput};
use hacivat_ui::menu::MenuItemSpec;
use hacivat_ui::text::{Label, RenderedText, TextFn, TextRegistry, TextSource};
// ## xtb-t2-toolbar
use hacivat_ui::popover::Declare as _;
use hacivat_ui::toolbar::{ItemFn, Toolbar, ToolbarItem};
use hacivat_ui::tree::{
    ChildState, KeySet, MetaMark, RowFlag, TreeEvent, TreeKey, TreeModel, TreeRowData, TreeView,
};
use hacivat_ui_core::fonts::font_for;
use hacivat_ui_core::gpui_surface::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable,
    Global, Hsla, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Point,
    Render, SharedString, Styled, Subscription, Task, WeakEntity, Window, canvas, div, point, px,
};
use hacivat_ui_core::gpui_surface::{Role, RunCommand};
use hacivat_ui_core::theme::{Theme, TypeStyle};

use crate::commands::palette::search_opts;
use crate::commands::reasons;
use crate::connections::capsule::{engine_label, env_kind, is_unencrypted, latency_label};
use crate::connections::model::ConnectionsModel;
use crate::connections::session_toasts;
use crate::console::find_bar::{ToggleSpec, toggle_element};
use crate::explorer::adapter::{
    self, ContributedLoad, ContributedPlace, ExplorerCache, ExplorerInputs, ExplorerModel,
    FilterResult, NodeInfo, ProfileInput, SYNC_FILTER_NAMES, profile_key,
};
use crate::explorer::contrib::{ContributedChildren, contributors};
// ## m4b-t01b-seams
use crate::explorer::contrib::ExplorerContributor;
use crate::l10n_global::{L10nGlobal, is_turkic, text_fn, tr, tr_id, ui_language};
use crate::shell::Workspace;
use crate::shell::hooks::ShellHooks;
use crate::shell::hooks::{add_focus_context, remove_focus_context};
use crate::shell::keymap_state::shortcut_label;
use crate::shell::tiles::{self, panel_header, panel_title};

/// The key context of the connection rows (R20): pushed while the focused tree's cursor is on a
/// profile root (ruling R-W2-12b).
pub const EXPLORER_CONTEXT: &str = "Explorer";
/// The key context of the M4 object-level rows (F12, F5, ⌘←, ⌥⌘C, ⌥⌘F): pushed whenever the
/// tree has the focus, on every row (ruling R-W2-12b).
pub const EXPLORER_TREE_CONTEXT: &str = "ExplorerTree";

/// The explorer the shell built, for the focus commands.
struct ExplorerHandle(WeakEntity<ExplorerView>);

impl Global for ExplorerHandle {}

// ## m4-t14-explorer: the tree in place of the M2a list (R-M4-18).

/// What the model was last built from (a rebuild is skipped when nothing changed).
#[derive(Clone, PartialEq)]
struct Stamp {
    profiles: Vec<(usize, LiveState, bool)>,
    catalogs: u64,
    l10n: u64,
    contributors: u64,
    filter: Option<usize>,
    loads: usize,
    // ## m4-t20-levels (named exception): the profiles' user data (level pills).
    userdata: u64,
    // ## m4-t24-live (named exception): the live host's rows (progress, pending, levels).
    live: u64,
}

/// The explorer view (the `explorer` hook).
pub struct ExplorerView {
    filter: Entity<TextInput>,
    tree: Entity<TreeView<ExplorerModel>>,
    /// The filter's Turkish-tolerant toggle; `None` follows the default (D-074).
    tolerant: Option<bool>,
    tolerant_focus: FocusHandle,
    cache: Rc<ExplorerCache>,
    stamp: Option<Stamp>,
    generation: u64,
    /// The filter's result for the current query (`None`: no filter).
    result: Option<Arc<FilterResult>>,
    /// The expansion before the filter revealed its matches (restored when it clears).
    saved_expansion: Option<KeySet>,
    /// The newest filter job; a result of an older one is dropped (latest wins).
    filter_seq: u64,
    filter_task: Option<Task<()>>,
    /// The newest job's number, read by running jobs: an older job stops (fix round 1, I3).
    latest: Arc<AtomicU64>,
    /// The catalogs' change counter the filter last ran over (fix round 1, m10).
    catalogs_seen: u64,
    /// Whether the tree's focus carries the `Explorer` key context (cursor on a profile root).
    context_on: bool,
    /// The children of contributed nodes expanded so far.
    loads: HashMap<TreeKey, ContributedLoad>,
    // ## m4-t24-live (named exception): the expanded rows last noted for `workspace.json`.
    expanded_seen: KeySet,
    // ## m4-t33d-fr1 (ruling R-T33d-5): the explorer is a focus home; its primary is the tree.
    home: HomeSlot,
    // ## m4b-t01b-seams (named lines, R-M4b-34): the owner of every contributed node: the
    // contributor that listed it under a database (rebuilt with the model), and the owner of
    // the node a loaded child was listed under (kept with `loads`).
    owners: HashMap<TreeKey, Rc<dyn ExplorerContributor>>,
    load_owners: HashMap<TreeKey, Rc<dyn ExplorerContributor>>,
    // ## xtb-t1-commands: where the toolbar's `+▾` was drawn (the New menu opens under it).
    new_bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    // ## xtb-fr1 (m13): where the explorer's header was drawn (the New menu's fallback anchor).
    header_bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    _subscriptions: Vec<Subscription>,
}

/// The `explorer` hook: builds the view. The tree's focus carries `ExplorerTree` on every row
/// and `Explorer` (P4) while its cursor is on a profile root (rulings R-W2-12, R-W2-12b,
/// [`ExplorerView::on_tree_changed`]).
pub fn build(window: &mut Window, cx: &mut App) -> AnyView {
    let view = cx.new(|cx| ExplorerView::new(window, cx));
    cx.set_global(ExplorerHandle(view.downgrade()));
    let list = view.read(cx).list_focus(cx);
    add_focus_context(cx, list, EXPLORER_TREE_CONTEXT);
    view.update(cx, |v, cx| v.on_tree_changed(cx));
    view.into()
}

fn explorer(cx: &App) -> Option<Entity<ExplorerView>> {
    cx.try_global::<ExplorerHandle>()?.0.upgrade()
}

/// The explorer's tree (tests, Task 24).
pub fn tree(cx: &App) -> Option<Entity<TreeView<ExplorerModel>>> {
    Some(explorer(cx)?.read(cx).tree.clone())
}

/// Focuses the filter field (`explorer.focus_filter`).
pub fn focus_filter(window: &mut Window, cx: &mut App) {
    if let Some(view) = explorer(cx) {
        let handle = view.read(cx).filter_focus(cx);
        window.focus(&handle, cx);
    }
}

// ## xtb-t1-commands
/// Clears the filter (Locate, ruling R-EX-3): the field empties and the tree shows every row
/// again; the focus stays where it is.
pub fn clear_filter_for(_window: &mut Window, cx: &mut App) {
    if let Some(view) = explorer(cx) {
        view.update(cx, |v, cx| {
            if v.query(cx).is_empty() && v.result.is_none() {
                return;
            }
            v.filter.update(cx, |f, cx| {
                f.set_value("");
                cx.notify();
            });
            v.query_changed(cx);
        });
    }
}

// ## xtb-fr1 (m9)
/// Whether a filter job runs off the UI thread now (its result is not applied yet).
pub fn filter_pending(cx: &App) -> bool {
    explorer(cx).is_some_and(|v| v.read(cx).filter_task.is_some())
}

// ## xtb-fr1 (m7)
/// The profile that owns the tree's cursor row (`Some(None)`: the cursor is on a header or on
/// no row); `None` without an explorer view. The explorer's commands act on it only.
pub fn cursor_profile(cx: &App) -> Option<Option<ProfileId>> {
    Some(explorer(cx)?.read(cx).cursor_owner(cx).0)
}

/// The filter field's text (tests).
pub fn filter_text(cx: &App) -> String {
    explorer(cx).map_or_else(String::new, |v| {
        v.read(cx).filter.read(cx).value().to_string()
    })
}

/// Whether `id`'s root row is shown under the current filter (true without an explorer view).
///
/// ## m4-t14-explorer (fix round 1, ruling R-W2-12): the M2a meaning. The commands act on the
/// profile that owns the tree's cursor row ([`ConnectionsModel::selected`] follows it), from
/// the palette and the welcome page wherever the cursor is; the `Explorer` key context, and so
/// the Explorer keymap rows, exist only while the cursor is on a profile root.
pub fn is_visible(cx: &App, id: ProfileId) -> bool {
    match explorer(cx) {
        Some(view) => view.read(cx).visible_ids(cx).contains(&id),
        None => true,
    }
}

/// Focuses the tree (its `Explorer` bindings then apply).
pub fn focus_list(window: &mut Window, cx: &mut App) {
    if let Some(view) = explorer(cx) {
        let handle = view.read(cx).list_focus(cx);
        window.focus(&handle, cx);
    }
}

/// The search options of the filter: contains, Turkish-tolerant for Turkish users.
fn default_tolerant(cx: &App) -> bool {
    search_opts(cx).turkish_tolerant
}

/// A profile's host or file, as the filter and the sheet see it.
pub fn endpoint_text(p: &Profile) -> String {
    match &p.endpoint {
        ProfileEndpoint::Server { host, .. } => host.clone(),
        ProfileEndpoint::Socket { path, .. } | ProfileEndpoint::File { path, .. } => {
            path.display().to_string()
        }
    }
}

/// One row the tree shows (for tests and later tasks): its key, depth and row data.
#[derive(Debug, Clone)]
pub struct ShownRow {
    pub key: TreeKey,
    pub depth: u16,
    pub data: TreeRowData,
    /// The status text of a loading or failed child row (`None` for a node).
    pub status: Option<SharedString>,
}

/// The rows the tree shows, top down (as of its last flatten).
pub fn shown_rows(cx: &App) -> Vec<ShownRow> {
    let Some(tree) = tree(cx) else {
        return Vec::new();
    };
    let tree = tree.read(cx);
    let model = tree.model();
    tree.flat()
        .rows()
        .iter()
        .filter_map(|r| {
            use hacivat_ui::tree::flat::RowKind;
            match r.kind {
                RowKind::Node => Some(ShownRow {
                    key: r.key,
                    depth: r.depth,
                    data: model.row(r.key)?,
                    status: None,
                }),
                RowKind::Loading | RowKind::Failed => {
                    let label = match model.children(r.key) {
                        ChildState::Loading { label, .. } | ChildState::Failed { label, .. } => {
                            label
                        }
                        _ => return None,
                    };
                    Some(ShownRow {
                        key: r.key,
                        depth: r.depth,
                        data: TreeRowData::new(label.clone(), TextSource::Fluent),
                        status: Some(label),
                    })
                }
            }
        })
        .collect()
}

/// The profile root rows shown (in order), as `(profile, bounds of the row)`.
pub fn profile_rows(cx: &App) -> Vec<(ProfileId, Option<Bounds<Pixels>>)> {
    let Some(tree) = tree(cx) else {
        return Vec::new();
    };
    let tree = tree.read(cx);
    tree.flat()
        .rows()
        .iter()
        .filter_map(|r| {
            let id = tree.model().profile_root(r.key)?;
            Some((id, tree.row_bounds(r.key)))
        })
        .collect()
}

/// A wrapping paragraph recorded in the text registry like a label (`Label` draws one line),
/// so the pseudo-locale and test checks see it. `id` is appended to its path as `#id`.
#[track_caller]
pub(crate) fn paragraph(
    text: SharedString,
    style: TypeStyle,
    color: Hsla,
    id: &'static str,
) -> AnyElement {
    let at = Location::caller();
    let recorded = text.clone();
    // Recorded while painted (as `Label`), so the registry keeps paint order.
    let record = canvas(
        move |_, _, cx| {
            TextRegistry::record(cx, || RenderedText {
                text: recorded.clone(),
                source: TextSource::Fluent,
                size_px: style.size_px,
                painted_px: 0.0,
                clipped: false,
                truncated: false,
                // ## m2b-t24-shots
                visible: true,
                outside_card: false,
                folded: false,
                path: format!(
                    "{}:{}:{}#{id}",
                    at.file().replace('\\', "/"),
                    at.line(),
                    at.column()
                )
                .into(),
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0();
    div()
        .relative()
        .child(record)
        .w_full()
        .font(font_for(&style))
        .text_size(px(style.size_px))
        .line_height(px(style.line_height))
        .text_color(color)
        .child(text)
        .into_any_element()
}

/// The connection menu's items for `id` (spec "Connection row menu", modelled on DataGrip):
/// New ▸ (Query console, Connection…, Connection from URL…); Connect, Disconnect, Query
/// console, Refresh; Edit…, Duplicate, Copy as URL; Clear query history… (and a SQLite root's
/// Scripts items); Delete… (red, last). Every row is its command's (`reasons::command_item`):
/// disabled with its reason while it cannot run. They run on the selection.
// ## xtb-t3-submenu (named exception: the M2a menu's rows and order)
pub fn menu_items(cx: &App, id: ProfileId) -> Vec<MenuItemSpec> {
    use crate::commands::reasons::command_item;
    use crate::l10n_global::text_fn_id;
    let item = |label: TextFn, action: &'static str| command_item(label, action, cx);
    let mut items = vec![
        MenuItemSpec::submenu(
            text_fn_id("hv-menu-new"),
            vec![
                item(
                    text_fn_id("hv-menu-query-console"),
                    "console.new_for_selection",
                ),
                item(text_fn_id("hv-conn-menu-new-connection"), "connection.new"),
                item(
                    text_fn_id("hv-conn-menu-new-from-url"),
                    "connection.paste_url",
                ),
            ],
        ),
        MenuItemSpec::separator(),
        item(text_fn(ids::hv::CONN_MENU_CONNECT), "connection.connect"),
        item(
            text_fn(ids::hv::CONN_MENU_DISCONNECT),
            "connection.disconnect",
        ),
        item(
            text_fn_id("hv-menu-query-console"),
            "console.new_for_selection",
        ),
        item(text_fn_id("hv-conn-menu-refresh"), "explorer.refresh"),
        MenuItemSpec::separator(),
        item(text_fn(ids::hv::CONN_MENU_EDIT), "connection.edit"),
        item(text_fn(ids::hv::CONN_MENU_DUP), "connection.duplicate"),
        item(text_fn(ids::hv::CONN_MENU_COPY_URL), "connection.copy_url"),
        MenuItemSpec::separator(),
        // ## m4-t32-shots (named exception; PO R-W5-14 b)
        item(
            text_fn_id("hv-conn-menu-clear-history"),
            "connection.clear_history",
        ),
    ];
    // ## m4b-t01b-seams (named exception, R-M4b-34 (2), T2 ruling 17): a SQLite profile root is
    // its one database's node (R-M4b-32): the Scripts items come after the other items and a
    // separator, and the destructive Delete… stays last, in its own group. None from the stub.
    let sqlite = cx
        .try_global::<ConnectionsModel>()
        .and_then(|m| m.profiles().iter().find(|p| p.id == id).map(|p| p.engine))
        .is_some_and(|engine| {
            hacivat_meta::kind::database_level(engine) == hacivat_meta::kind::DbLevel::File
        });
    if sqlite {
        let scripts = crate::scripts::database_menu_items(&NodeInfo::Profile(id), cx);
        if !scripts.is_empty() {
            items.push(MenuItemSpec::separator());
            items.extend(scripts);
        }
    }
    // ## m2a-t21-shots: "Delete… in red" (NOTES §8).
    // ## xtb-t3-submenu: in its own group, last, on every root.
    items.push(MenuItemSpec::separator());
    items.push(item(text_fn(ids::hv::CONN_MENU_DELETE), "connection.delete").danger(true));
    items
}

// ## xtb-t1-commands
/// The New menu's rows (the toolbar's `+▾`): Connection…, Connection from URL…, Import
/// pg_service.conf…, each its command's row (disabled with the read-only store's reason).
pub fn new_menu_items(cx: &App) -> Vec<MenuItemSpec> {
    use crate::commands::reasons::command_item;
    vec![
        command_item(
            crate::l10n_global::text_fn_id("hv-explorer-new-connection"),
            "connection.new",
            cx,
        ),
        command_item(
            crate::l10n_global::text_fn_id("hv-explorer-new-from-url"),
            "connection.paste_url",
            cx,
        ),
        command_item(
            crate::l10n_global::text_fn_id("hv-explorer-new-import"),
            "connection.import_pg_service",
            cx,
        ),
    ]
}

/// Opens the New menu at `anchor`, or under the toolbar's `+▾` button (`connection.new_menu`).
// ## xtb-fr1 (m13): from the palette too: under this window's `+▾` when its explorer shows,
// else under the explorer's title, else below the title bar; never at the window's corner.
pub fn open_new_menu(anchor: Option<Point<Pixels>>, window: &mut Window, cx: &mut App) {
    let Some(ws) = window.root::<Workspace>().flatten() else {
        return;
    };
    let shown = ws.read(cx).layout().1.explorer_visible;
    let t = Theme::get(cx).tokens;
    let anchor = anchor
        .or_else(|| {
            shown
                .then(|| new_button_bounds(cx).map(|b| b.bottom_left()))
                .flatten()
        })
        .or_else(|| {
            shown
                .then(|| {
                    explorer(cx)?.read(cx).header_bounds.get().map(|b| {
                        point(
                            b.left() + px(t.spacing.md),
                            b.top() + px(t.spacing.panel_header_height),
                        )
                    })
                })
                .flatten()
        })
        .unwrap_or_else(|| {
            point(
                px(t.spacing.md),
                px(t.spacing.titlebar_height + t.spacing.xs),
            )
        });
    let items = new_menu_items(cx);
    ws.update(cx, |ws, cx| {
        ws.open_popup_menu(anchor, items, window, cx);
    });
}

/// Where the toolbar's `+▾` button was last drawn.
pub fn new_button_bounds(cx: &App) -> Option<Bounds<Pixels>> {
    explorer(cx)?.read(cx).new_bounds.get()
}

// ## xtb-t2-toolbar ------------------------------------------------------------------------------

/// One toolbar button: its element ID (and debug selector), the command it runs, its icon and
/// its Overflow Rule priority (the lowest leaves the row first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolButton {
    pub id: &'static str,
    pub command: &'static str,
    pub icon: IconName,
    pub priority: u8,
}

/// The toolbar's ID (its `ToolbarProbe::by_bar` key).
pub const TOOLBAR_ID: &str = "explorer-toolbar";
/// The space between the buttons. ## m4b-explorer-2 (R-EX-12): none: the 28 px hit areas
/// meet (their hover fills are rounded), and the groups are set apart instead.
const TOOLBAR_GAP_PX: f32 = 0.0;
// ## m4b-explorer-2 (R-EX-12)
/// The extra space after `+▾` (its own group, as the separator sets Locate's group apart).
pub const TOOLBAR_GROUP_GAP_PX: f32 = 4.0;
/// The separator follows this button (Refresh) and leaves the row after Locate.
const SEPARATOR_AFTER: usize = 4;
/// The separator's priority: never a menu row (it has no command).
const SEPARATOR_PRIORITY: u8 = 45;

/// The buttons, left to right (spec: "Order"); a separator sits after Refresh.
pub const TOOL_BUTTONS: [ToolButton; 8] = [
    ToolButton {
        id: "explorer-tb-new",
        command: "connection.new_menu",
        icon: IconName::Plus,
        priority: 90,
    },
    ToolButton {
        id: "explorer-tb-connect",
        command: "connection.connect",
        icon: IconName::Plug,
        priority: 80,
    },
    ToolButton {
        id: "explorer-tb-disconnect",
        command: "connection.disconnect",
        icon: IconName::Unplug,
        priority: 70,
    },
    ToolButton {
        id: "explorer-tb-console",
        command: "console.new_for_selection",
        icon: IconName::Terminal,
        priority: 60,
    },
    ToolButton {
        id: "explorer-tb-refresh",
        command: "explorer.refresh",
        icon: IconName::RefreshCw,
        priority: 50,
    },
    ToolButton {
        id: "explorer-tb-locate",
        command: "explorer.locate_active",
        icon: IconName::LocateFixed,
        priority: 40,
    },
    ToolButton {
        id: "explorer-tb-expand",
        command: "explorer.expand_all",
        icon: IconName::ChevronsUpDown,
        priority: 30,
    },
    ToolButton {
        id: "explorer-tb-collapse",
        command: "explorer.collapse_all",
        icon: IconName::ChevronsDownUp,
        priority: 20,
    },
];

/// One icon button: its command's tooltip, disabled (still with its tooltip, which then says
/// why) while the command is; never a Tab stop (ruling R-EX-6: the keyboard path is the
/// command), and named by the command's title.
fn tool_button(b: ToolButton, cx: &mut App) -> AnyElement {
    let enabled = reasons::is_enabled(b.command, cx);
    let tip = reasons::command_tip(b.command, cx);
    let command = b.command;
    let mut button = Button::new(b.id, tip.clone())
        // ## m4b-explorer-2 (R-EX-12): 28 px, a 16 px glyph in full ink, Connect green and
        // Disconnect red while enabled (`tool_tint`).
        .kind(ButtonKind::Tool)
        .icon(b.icon)
        .icon_only(true)
        .tab_stop(false)
        .a11y_name(reasons::command_title(b.command, cx))
        .disabled(!enabled)
        .on_click(move |_, window, cx| {
            ActionRegistry::run(command, window, cx);
        });
    if !enabled {
        button = button.disabled_tip(tip);
    }
    if let Some(ink) = tool_tint(b.command, cx) {
        button = button.tint(ink);
    }
    button.into_any_element()
}

// ## m4b-explorer-2 (R-EX-12)
/// The meaning colour of a toolbar glyph, as DataGrip colours a few (DESIGN.md: hue is
/// meaning): New in `blue` (the accent), Connect in `green` (success), Disconnect in `red`
/// (danger); every other glyph keeps the neutral `text` ink. Only while enabled (the button
/// drops it when disabled).
pub fn tool_tint(command: &str, cx: &App) -> Option<Hsla> {
    let c = &Theme::get(cx).tokens.colors;
    Some(
        match command {
            "connection.new_menu" => c.blue,
            "connection.connect" => c.green,
            "connection.disconnect" => c.red,
            _ => return None,
        }
        .to_hsla(),
    )
}

/// The `+▾` button: a plus and a small chevron (it opens the New menu under itself), drawn as
/// one control of the icon buttons' size; it records where it was drawn.
fn new_button(
    b: ToolButton,
    bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    cx: &mut App,
) -> AnyElement {
    use hacivat_ui::popover::{A11yNode, Declare as _, Tip};
    use hacivat_ui_core::gpui_surface::{Role, StatefulInteractiveElement as _};
    let theme = *Theme::get(cx);
    let t = theme.tokens;
    let c = &t.colors;
    let enabled = reasons::is_enabled(b.command, cx);
    let tip = reasons::command_tip(b.command, cx);
    let name = reasons::command_title(b.command, cx);
    // ## m4b-explorer-2 (R-EX-12): the tool buttons' look: a 16 px plus in `blue` and its
    // chevron in `text` while enabled; both at 38 % of `text` while disabled.
    let (ink, chevron_ink) = if enabled {
        (
            tool_tint(b.command, cx).unwrap_or_else(|| c.text.to_hsla()),
            c.text.to_hsla(),
        )
    } else {
        let off = c
            .text
            .to_hsla()
            .opacity(hacivat_ui::button::TOOL_DISABLED_ALPHA);
        (off, off)
    };
    let record = canvas(move |area, _, _| bounds.set(Some(area)), |_, _, _, _| {})
        .absolute()
        .top_0()
        .left_0()
        .size_full();
    let shown = tip.clone();
    let body = div()
        .id(b.id)
        .debug_selector(move || format!("button-{}", b.id))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .h(px(hacivat_ui::button::TOOL_BUTTON_PX))
        .pl(px(5.0))
        .pr(px(2.0))
        .rounded(px(t.radii.sm))
        .child(record)
        .child(Icon::new(b.icon).size(IconSize::Large).color(ink))
        .child(
            Icon::new(IconName::ChevronDown)
                .size(IconSize::Chrome)
                .color(chevron_ink),
        )
        .tooltip(move |_, cx| Tip::view(shown.clone(), cx));
    // ## m4b-explorer-2 (R-EX-12): its group's gap after it, inside its toolbar slot.
    let slot = div().flex_none().pr(px(TOOLBAR_GROUP_GAP_PX));
    if !enabled {
        return slot
            .child(
                A11yNode::new("explorer-tb-new-node", Role::Button, name, false, body)
                    .disabled(true)
                    .description(tip),
            )
            .into_any_element();
    }
    let command = b.command;
    let pressed = c.seam.to_hsla();
    slot.child(
        body.cursor_pointer()
            .hover(move |s| s.bg(theme.tokens.colors.hover.to_hsla()))
            .active(move |s| s.bg(pressed))
            .on_click(move |_, window, cx| {
                ActionRegistry::run(command, window, cx);
            })
            .declare(Role::Button, name, None),
    )
    .into_any_element()
}

/// Opens the connection menu of the selection at `anchor` (or under the selected row).
pub fn open_context_menu(anchor: Option<Point<Pixels>>, window: &mut Window, cx: &mut App) {
    let Some(id) = cx
        .try_global::<ConnectionsModel>()
        .and_then(|m| m.selected())
    else {
        return;
    };
    open_menu_for(id, anchor, window, cx);
}

/// Opens profile `id`'s connection menu at `anchor` (or under its row).
fn open_menu_for(id: ProfileId, anchor: Option<Point<Pixels>>, window: &mut Window, cx: &mut App) {
    let anchor = anchor
        .or_else(|| {
            let tree = tree(cx)?;
            Some(tree.read(cx).row_bounds(profile_key(id))?.bottom_left())
        })
        .unwrap_or_default();
    let items = menu_items(cx, id);
    let Some(ws) = window.root::<Workspace>().flatten() else {
        return;
    };
    ws.update(cx, |ws, cx| {
        ws.open_popup_menu(anchor, items, window, cx);
    });
}

/// What profile `p`'s root row shows besides its name (M2a content, mock root meta).
fn profile_input(p: &Arc<Profile>, cx: &App) -> ProfileInput {
    let m = cx.global::<ConnectionsModel>();
    let live = m.live(p.id);
    let production = p.environment == Some(EnvTag::Production);
    let mut flags = vec![RowFlag::Env(env_kind(p.environment))];
    let mut words: Vec<SharedString> = Vec::new();
    if let Some(tag) = p.environment {
        words.push(tr_id(
            cx,
            match tag {
                EnvTag::Production => "hv-conn-env-production",
                EnvTag::Staging => "hv-conn-env-staging",
                EnvTag::Test => "hv-conn-env-test",
                EnvTag::Dev => "hv-conn-env-dev",
                EnvTag::Local => "hv-conn-env-local",
            },
        ));
    }
    // Read-only: red only on production (DESIGN.md).
    if p.read_only {
        flags.push(RowFlag::Lock { production });
        words.push(tr(cx, ids::hv::CAPSULE_ACCESS_READ_ONLY, NoArgs));
    }
    if matches!(p.transport, TransportSpec::SshTunnel(_)) {
        let text = tr_id(cx, "hv-conn-section-ssh");
        words.push(text.clone());
        flags.push(RowFlag::Icon {
            icon: IconName::Route,
            text,
        });
    }
    let info = match &live {
        LiveState::Connected(info) => Some(info.clone()),
        _ => None,
    };
    if let Some(info) = &info
        && is_unencrypted(p, info)
    {
        let text = tr_id(cx, "hv-conn-enc-unencrypted");
        words.push(text.clone());
        flags.push(RowFlag::Icon {
            icon: IconName::LockOpen,
            text,
        });
    }
    // ## xtb-t4-marks (named exception): the engine word on the right is gone (the row's
    // engine mark says it; its tooltip names the engine and, connected, its version); the
    // engine joins the accessible description instead.
    words.insert(0, engine_label(p, None));
    let mut tooltip = None;
    let (mark, meta) = match &live {
        LiveState::Connected(info) => (Some(MetaMark::Ok), Some(latency_label(cx, info))),
        // ## m2b-t01-interfaces: a reconnect runs like a connect.
        LiveState::Connecting(_) | LiveState::Reconnecting { .. } => {
            (Some(MetaMark::Running), None)
        }
        LiveState::Failed(_) | LiveState::Lost { .. } => {
            (Some(MetaMark::Glyph(IconName::TriangleAlert)), None)
        }
        // ## m2b-t22-live: disconnected while idle (B18).
        LiveState::Disconnected if session_toasts::is_idle(cx, p.id) => {
            tooltip = Some(tr_id(cx, "hv-conn-idle-cap"));
            (Some(MetaMark::Glyph(IconName::Unplug)), None)
        }
        LiveState::Disconnected => (None, None),
    };
    // ## m4-t24-live (named exception): offline with a cached tree, "cached" (history glyph,
    // the date in the tooltip); an encrypted cache not opened yet, the key glyph (mock 3).
    let live_row = crate::explorer::live::row(p.id, cx);
    let (mut mark, mut meta) = (mark, meta);
    if info.is_none() && mark.is_none() {
        if let Some(at) = crate::explorer::live::cached_at(p.id, cx) {
            mark = Some(MetaMark::Glyph(IconName::History));
            meta = Some(tr_id(cx, "hv-explorer-cached-meta"));
            tooltip = Some(crate::explorer::live::text(
                cx,
                "hv-explorer-cached-tip",
                vec![("date", crate::explorer::live::when(at))],
            ));
        } else if live_row.as_ref().is_some_and(|r| r.locked) {
            mark = Some(MetaMark::Glyph(IconName::KeyRound));
            tooltip = Some(tr_id(cx, "hv-explorer-encrypted-tip"));
        }
    }
    let a11y = adapter::join_words(&words);
    ProfileInput {
        profile: p.clone(),
        connected: info.is_some(),
        mark,
        meta,
        flags,
        a11y,
        tooltip,
        catalog: adapter::catalog_of(p.id, cx),
        // ## m4-t20-levels (named exception): the level pills' data.
        userdata: crate::explorer::userdata::get(p.id, cx),
        // ## m4-t24-live (named exception)
        live: live_row,
        // ## xtb-t4-marks
        icon_tip: Some(crate::connections::capsule::engine_tip(
            cx,
            p,
            info.as_deref(),
        )),
        // ## xtb-fr2 (I3): the logo names the engine the tooltip names.
        engine: Some(crate::connections::capsule::shown_engine(
            p,
            info.as_deref(),
        )),
    }
}

/// Each contributed node's owner, by key.
// ## m4b-t01b-seams (R-M4b-34)
type Owners = HashMap<TreeKey, Rc<dyn ExplorerContributor>>;

/// The contributed nodes of every database a profile shows (R-M4-19).
// ## m4b-t01b-seams (named exception, R-M4b-34): with the contributor that listed each node.
fn contributed_places(profiles: &[ProfileInput], cx: &App) -> (Vec<ContributedPlace>, Owners) {
    let list = contributors(cx);
    let mut owners = Owners::new();
    if list.is_empty() {
        return (Vec::new(), owners);
    }
    let mut out = Vec::new();
    for p in profiles {
        let Some(cat) = p.catalog.as_ref().filter(|c| c.generation > 0) else {
            continue;
        };
        let mut dbs: Vec<String> = Vec::new();
        match hacivat_meta::kind::database_level(p.profile.engine) {
            hacivat_meta::kind::DbLevel::File => dbs.push("main".to_string()),
            level => {
                for k in cat
                    .namespaces
                    .keys()
                    .chain(cat.states.keys().filter_map(|c| match c {
                        hacivat_meta::snapshot::ContainerKey::Namespace(k) => Some(k),
                        _ => None,
                    }))
                {
                    let name = match (level, k.kind) {
                        (hacivat_meta::kind::DbLevel::Database, _) => k.path.first(),
                        (_, hacivat_meta::NsKind::Schema) => k.path.last(),
                        _ => None,
                    };
                    if let Some(n) = name
                        && !dbs.iter().any(|d| d == n.as_ref())
                    {
                        dbs.push(n.to_string());
                    }
                }
                if let Some(db) = &p.profile.database
                    && level == hacivat_meta::kind::DbLevel::Database
                    && !dbs.contains(db)
                {
                    dbs.push(db.clone());
                }
            }
        }
        for db in dbs {
            let mut nodes = Vec::new();
            for c in &list {
                for node in c.database_children(p.profile.id, &db, cx) {
                    // ## m4b-t01b-seams: a key two contributors list stays its first owner's.
                    owners.entry(node.key).or_insert_with(|| c.clone());
                    nodes.push(node);
                }
            }
            if !nodes.is_empty() {
                out.push(ContributedPlace {
                    profile: p.profile.id,
                    database: db,
                    nodes,
                });
            }
        }
    }
    (out, owners)
}

// ## m4b-t01b-seams (named lines, R-M4b-34)
/// The contributor that owns contributed node `key` (it listed it, or the node it is listed
/// under); `None` for any other key.
pub(crate) fn contributed_owner(key: TreeKey, cx: &App) -> Option<Rc<dyn ExplorerContributor>> {
    let view = explorer(cx)?;
    let v = view.read(cx);
    v.owners
        .get(&key)
        .or_else(|| v.load_owners.get(&key))
        .cloned()
}

fn contributors_generation(cx: &App) -> u64 {
    contributors(cx).iter().fold(0u64, |acc, c| {
        acc.wrapping_mul(31).wrapping_add(c.generation())
    })
}

impl ExplorerView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| TextInput::new(cx, text_fn(ids::hv::EXPLORER_FILTER_OBJECTS)));
        let tree = cx.new(|cx| {
            let mut t = TreeView::new(ExplorerModel::default(), cx);
            t.set_a11y_label(text_fn(ids::hv::EXPLORER_TREE_LABEL));
            t
        });
        let tolerant_focus = cx.focus_handle().tab_stop(true);
        let subscriptions = vec![
            cx.subscribe_in(
                &filter,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    // ## xtb-fr1 (I1): a filter edit ends a waiting Locate.
                    InputEvent::Changed => {
                        this.query_changed(cx);
                        crate::explorer::actions::cancel_locate(cx);
                    }
                    // ## fix round 1 (m8, mock surface 4): Escape clears the field; on an empty
                    // field it is the shell's Escape (P16: cancel a connect) and the focus
                    // returns to the tree.
                    InputEvent::Cancelled => {
                        if !this.filter.read(cx).value().is_empty() {
                            this.filter.update(cx, |f, cx| {
                                f.set_value("");
                                cx.notify();
                            });
                            this.query_changed(cx);
                            return;
                        }
                        let escape = cx.global::<ShellHooks>().escape.clone();
                        if let Some(escape) = escape {
                            escape(window, cx);
                        }
                        let handle = this.list_focus(cx);
                        window.focus(&handle, cx);
                    }
                    InputEvent::Submitted => {
                        let handle = this.list_focus(cx);
                        window.focus(&handle, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(&tree, window, |this, _, event: &TreeEvent, window, cx| {
                this.on_tree_event(event, window, cx)
            }),
            // Every move of the cursor (a header included, which emits no event).
            cx.observe(&tree, |this, _, cx| this.on_tree_changed(cx)),
            cx.observe_global::<ConnectionsModel>(|this, cx| {
                let names_moved = this.refresh(cx);
                this.sync_selection(cx);
                // ## fix round 1 (m1): an added or renamed profile is matched again.
                if names_moved && !this.query(cx).is_empty() {
                    this.query_changed(cx);
                }
                cx.notify();
            }),
            cx.observe_global::<adapter::ExplorerCatalogs>(|this, cx| {
                let renames = adapter::take_renames(cx);
                this.refresh(cx);
                if !renames.is_empty() {
                    this.apply_renames(&renames, cx);
                }
                // The filter's keys belong to the snapshots it ran over; a notification with
                // no new catalog (the rename drain's) runs nothing again (fix round 1, m10).
                let generation = adapter::catalogs_generation(cx);
                if this.result.is_some() && generation != this.catalogs_seen {
                    this.query_changed(cx);
                }
                cx.notify();
            }),
            // ## m4-t20-levels (named exception): a profile's user data was read or changed.
            cx.observe_global::<crate::explorer::userdata::UserData>(|this, cx| {
                this.refresh(cx);
                cx.notify();
            }),
            // ## m4-t24-live (named exception): progress, pending deletions, the database
            // rows' automatic levels, the locked roots.
            cx.observe_global::<crate::explorer::live::CatalogHost>(|this, cx| {
                this.refresh(cx);
                cx.notify();
            }),
            // ## m4b-t01b-seams (named exception, R-M4b-34 (3)): a contributor changed
            // (`contrib::contributors_changed`): its nodes are read again and drawn with no
            // other event.
            cx.observe_global::<crate::explorer::contrib::Contributors>(|this, cx| {
                this.refresh(cx);
                cx.notify();
            }),
        ];
        let mut view = ExplorerView {
            filter,
            tree,
            tolerant: None,
            tolerant_focus,
            cache: Rc::default(),
            stamp: None,
            generation: 0,
            result: None,
            saved_expansion: None,
            filter_seq: 0,
            filter_task: None,
            latest: Arc::default(),
            catalogs_seen: 0,
            context_on: false,
            loads: HashMap::new(),
            // ## m4-t24-live (named exception)
            expanded_seen: KeySet::default(),
            home: HomeSlot::new(),
            // ## m4b-t01b-seams
            owners: HashMap::new(),
            load_owners: HashMap::new(),
            // ## xtb-t1-commands
            new_bounds: Rc::default(),
            header_bounds: Rc::default(),
            _subscriptions: subscriptions,
        };
        view.refresh(cx);
        view.sync_fold(cx);
        view.sync_selection(cx);
        view
    }

    fn list_focus(&self, cx: &App) -> FocusHandle {
        self.tree.read(cx).focus_handle(cx)
    }

    fn filter_focus(&self, cx: &App) -> FocusHandle {
        self.filter.read(cx).focus_handle(cx)
    }

    fn query(&self, cx: &App) -> String {
        self.filter.read(cx).value().trim().to_string()
    }

    /// The filter's Turkish-tolerant toggle (D-074).
    fn tolerant(&self, cx: &App) -> bool {
        self.tolerant.unwrap_or_else(|| default_tolerant(cx))
    }

    /// The profile that owns the tree's cursor row, and whether the cursor is on its root.
    fn cursor_owner(&self, cx: &App) -> (Option<ProfileId>, bool) {
        let tree = self.tree.read(cx);
        let Some(cursor) = tree.cursor().filter(|k| tree.flat().index_of(*k).is_some()) else {
            return (None, false);
        };
        let model = tree.model();
        (
            model.profile_of(cursor),
            model.profile_root(cursor).is_some(),
        )
    }

    /// The tree changed (its cursor, its rows): ruling R-W2-12.
    /// - The `Explorer` key context is registered for the tree's focus only while the cursor
    ///   is on a profile root, so the Explorer keymap rows (Enter, ⌘E, ⌘D, ⌘⇧C, ⌫, Shift-F10)
    ///   act only there; on any other row their chords reach the tree.
    /// - [`ConnectionsModel::selected`] follows the profile that owns the cursor row, so the
    ///   sheet and the palette's and welcome page's connection commands name the same one.
    fn on_tree_changed(&mut self, cx: &mut Context<Self>) {
        // ## m4-t24-live (named exception): the expanded rows go to `workspace.json`.
        let (expanded, model) = {
            let t = self.tree.read(cx);
            (t.expanded().clone(), t.model().clone())
        };
        if expanded != self.expanded_seen {
            self.expanded_seen = expanded.clone();
            crate::explorer::live::note_expanded(&expanded, &model, cx);
        }
        let (owner, on_root) = self.cursor_owner(cx);
        if on_root != self.context_on {
            self.context_on = on_root;
            let handle = self.list_focus(cx);
            if on_root {
                add_focus_context(cx, handle, EXPLORER_CONTEXT);
            } else {
                remove_focus_context(cx, &handle, EXPLORER_CONTEXT);
            }
        }
        if let Some(owner) = owner
            && cx
                .try_global::<ConnectionsModel>()
                .is_some_and(|m| m.selected() != Some(owner))
        {
            ConnectionsModel::select(cx, Some(owner));
        }
    }

    // ---- the model --------------------------------------------------------------------------

    fn stamp(&self, cx: &App) -> Stamp {
        let profiles = cx
            .try_global::<ConnectionsModel>()
            .map(|m| {
                m.profiles()
                    .iter()
                    .map(|p| {
                        (
                            Arc::as_ptr(p) as usize,
                            m.live(p.id),
                            session_toasts::is_idle(cx, p.id),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        Stamp {
            profiles,
            catalogs: adapter::catalogs_generation(cx),
            l10n: cx
                .try_global::<L10nGlobal>()
                .map_or(0, |g| g.l10n.generation()),
            contributors: contributors_generation(cx),
            filter: self.result.as_ref().map(|r| Arc::as_ptr(r) as usize),
            loads: self.loads.len(),
            // ## m4-t20-levels (named exception)
            userdata: crate::explorer::userdata::generation(cx),
            // ## m4-t24-live (named exception)
            live: crate::explorer::live::generation(cx),
        }
    }

    /// Rebuilds the model when anything it shows changed. Answers whether a profile (its name
    /// or host) or the language changed: an active filter then runs again (fix round 1, m1).
    fn refresh(&mut self, cx: &mut Context<Self>) -> bool {
        // ## m4-t20-levels (named exception): each profile's user data is read once, on the
        // core runtime; the model is rebuilt when it lands.
        let ids: Vec<ProfileId> = cx
            .try_global::<ConnectionsModel>()
            .map(|m| m.profiles().iter().map(|p| p.id).collect())
            .unwrap_or_default();
        for id in ids {
            crate::explorer::userdata::ensure(id, cx);
        }
        let stamp = self.stamp(cx);
        if self.stamp.as_ref() == Some(&stamp) {
            return false;
        }
        let ptrs = |s: &Stamp| s.profiles.iter().map(|p| p.0).collect::<Vec<_>>();
        let names_moved = self
            .stamp
            .as_ref()
            .is_none_or(|s| ptrs(s) != ptrs(&stamp) || s.l10n != stamp.l10n);
        // ## m4b-t13-explorer (named exception, carries-w1 T13 m4): the nodes to ask again.
        let mut reload: Vec<TreeKey> = Vec::new();
        if self
            .stamp
            .as_ref()
            .is_some_and(|s| s.contributors != stamp.contributors)
        {
            // A contributor changed: its expanded nodes are asked again.
            reload = self.loads.keys().copied().collect();
            self.loads.clear();
            // ## m4b-t01b-seams: and their children's owners with them.
            self.load_owners.clear();
        }
        self.stamp = Some(self.stamp(cx));
        let profiles: Vec<ProfileInput> = cx
            .try_global::<ConnectionsModel>()
            .map(|m| m.profiles().to_vec())
            .unwrap_or_default()
            .iter()
            .map(|p| profile_input(p, cx))
            .collect();
        // ## m4b-t01b-seams (named exception, R-M4b-34): the owners come with the places.
        let (contributed, owners) = contributed_places(&profiles, cx);
        self.owners = owners;
        // ## m4b-t13-explorer (named exception, carries-w1 T13 m4): at once, in this rebuild, so
        // their rows never pass through "not loaded" (the cursor on a script row stays there
        // when its library changes, instead of moving up to the Scripts node).
        self.reload_contributed(&reload, &contributed, cx);
        let inputs = ExplorerInputs {
            contributed,
            profiles,
            l10n: cx.try_global::<L10nGlobal>().map(|g| g.l10n.clone()),
            lang: ui_language(cx).map(|l| l.to_string()).unwrap_or_default(),
            contributed_children: self.loads.clone(),
            filter: self.result.clone(),
        };
        self.generation += 1;
        let model = ExplorerModel::build(inputs, self.cache.clone(), self.generation);
        self.tree.update(cx, |t, cx| t.set_model(model, cx));
        names_moved
    }

    /// The tree's type-ahead fold follows the filter's toggle (R-M4-50).
    fn sync_fold(&mut self, cx: &mut Context<Self>) {
        let turkic = ui_language(cx).is_some_and(|l| is_turkic(&l));
        let fold = adapter::typeahead_fold(self.tolerant(cx), turkic);
        self.tree.update(cx, |t, _| t.set_typeahead_fold(fold));
    }

    /// The tree's cursor follows [`ConnectionsModel::selected`] when it names another profile
    /// (a cursor row below that profile keeps its place).
    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = cx
            .try_global::<ConnectionsModel>()
            .and_then(|m| m.selected())
        else {
            return;
        };
        let (owner, _) = self.cursor_owner(cx);
        if owner != Some(selected) {
            let key = profile_key(selected);
            self.tree.update(cx, |t, cx| t.select(key, cx));
        }
    }

    /// The profiles whose roots are shown, top down.
    fn visible_ids(&self, cx: &App) -> Vec<ProfileId> {
        let tree = self.tree.read(cx);
        let model = tree.model();
        model
            .roots()
            .iter()
            .filter_map(|k| model.profile_root(*k))
            .collect()
    }

    /// A selection the filter hides moves to the first visible profile, or is cleared when
    /// none is visible: the `Explorer` commands never act on a hidden row.
    fn keep_selection_visible(&mut self, cx: &mut Context<Self>) {
        let ids = self.visible_ids(cx);
        let selected = cx.global::<ConnectionsModel>().selected();
        let shown = selected.is_some_and(|s| {
            let tree = self.tree.read(cx);
            ids.contains(&s)
                && tree
                    .selection()
                    .iter()
                    .all(|k| tree.flat().index_of(*k).is_some())
        });
        if selected.is_some() && !shown {
            let first = ids.first().copied();
            ConnectionsModel::select(cx, first);
            if let Some(first) = first {
                let key = profile_key(first);
                self.tree.update(cx, |t, cx| t.select(key, cx));
            }
        }
    }

    // ---- tree events ------------------------------------------------------------------------

    fn on_tree_event(&mut self, event: &TreeEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            // The selected profile follows the cursor's owner (`on_tree_changed`); a selection
            // a collapse cleared leaves the cursor on an ancestor of the same profile.
            TreeEvent::SelectionChanged(_) => self.on_tree_changed(cx),
            TreeEvent::Activate(key) => self.activate(*key, window, cx),
            TreeEvent::ContextMenu(key, at) => {
                // The menu of the row the event names, never the selection's (carries-w2).
                let model = self.tree.read(cx).model().clone();
                if let Some(id) = model.profile_root(*key) {
                    ConnectionsModel::select(cx, Some(id));
                    let at = *at;
                    window.defer(cx, move |window, cx| {
                        open_menu_for(id, Some(at), window, cx)
                    });
                } else {
                    // ## m4-t24-live (named exception): every other node's menu (mock 5); a
                    // header's commands act on the header's own key (R-W1-5).
                    let (key, at) = (*key, *at);
                    window.defer(cx, move |window, cx| {
                        crate::explorer::actions::open_node_menu(key, at, window, cx)
                    });
                }
            }
            TreeEvent::Expand(key) => {
                self.load_contributed(*key, cx);
                // ## m4-t24-live (named exception): a namespace, an object's children or an
                // encrypted root loads (never a restored row, PO-Q15).
                let key = *key;
                cx.defer(move |cx| crate::explorer::live::on_expand(key, cx));
            }
            // ## m4-t20-levels (named exception): the level pill opens its list (mock 6).
            TreeEvent::Pill(key, at) => {
                let (key, at) = (*key, *at);
                window.defer(cx, move |window, cx| {
                    crate::explorer::level_pill::open_from_pill(key, at, window, cx)
                });
            }
            // ## m4-t24-live (named exception): Retry reads the row again (a user refresh);
            // "Add to scope" widens the profile's scope.
            TreeEvent::Retry(key) => {
                let key = *key;
                cx.defer(move |cx| crate::explorer::live::refresh_key(key, cx));
            }
            TreeEvent::RowAction(key) => {
                let key = *key;
                cx.defer(move |cx| crate::explorer::live::add_to_scope(key, cx));
            }
            TreeEvent::Collapse(_) => {}
        }
    }

    /// Enter or a double click: a profile connects and expands, or only toggles once it is
    /// connected or connecting (## xtb-t1-commands, `connection.open`: never a disconnect,
    /// never a console), a table or view opens its data (R-M4-13, the handler Task 24
    /// installs), a container toggles.
    fn activate(&mut self, key: TreeKey, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.tree.read(cx).model().clone();
        match model.info(key) {
            Some(NodeInfo::Profile(id)) => {
                ConnectionsModel::select(cx, Some(id));
                // Deferred: the action reads this view (the visible-row check), which is
                // leased to this listener until it returns.
                window.defer(cx, |window, cx| {
                    ActionRegistry::run("connection.open", window, cx);
                });
            }
            Some(NodeInfo::Object {
                profile,
                key: object,
            }) if matches!(
                object.kind,
                hacivat_meta::ObjectKind::Table
                    | hacivat_meta::ObjectKind::View
                    | hacivat_meta::ObjectKind::MaterializedView
                    | hacivat_meta::ObjectKind::ForeignTable
            ) =>
            {
                window.defer(cx, move |window, cx| {
                    crate::explorer::actions::open_data(profile, object, window, cx);
                });
            }
            Some(_) if model.children(key).expandable() => {
                self.tree.update(cx, |t, cx| {
                    let open = t.is_expanded(key);
                    t.set_expanded(key, !open, cx);
                });
            }
            // ## m4b-t01b-seams (named exception, R-M4b-34 (1)): a contributed node that does
            // not expand (a script file) is activated by its owner only. Deferred: the owner
            // may read this view, which is leased to this listener until it returns.
            Some(NodeInfo::Contributed { .. }) => {
                let owner = self
                    .owners
                    .get(&key)
                    .or_else(|| self.load_owners.get(&key))
                    .cloned();
                if let Some(owner) = owner {
                    window.defer(cx, move |window, cx| owner.activate(key, window, cx));
                }
            }
            Some(_) | None => {}
        }
    }

    // ## m4b-t13-explorer (named exception, carries-w1 T13 m4)
    /// Asks the owners of `keys` (contributed nodes loaded before a contributor changed) for
    /// their children again, parents before children, so a loaded subtree stays loaded. A key
    /// whose node is gone, or has no owner now, is left unloaded.
    fn reload_contributed(&mut self, keys: &[TreeKey], places: &[ContributedPlace], cx: &App) {
        let mut pending: Vec<TreeKey> = keys.to_vec();
        while !pending.is_empty() {
            let before = pending.len();
            let mut left = Vec::new();
            for key in pending {
                let node = places
                    .iter()
                    .flat_map(|p| p.nodes.iter())
                    .chain(self.loads.values().flat_map(|l| l.nodes.iter()))
                    .find(|n| n.key == key)
                    .cloned();
                let owner = self
                    .owners
                    .get(&key)
                    .or_else(|| self.load_owners.get(&key))
                    .cloned();
                let (Some(node), Some(owner)) = (node, owner) else {
                    left.push(key);
                    continue;
                };
                let ContributedChildren::Lazy(f) = &node.children else {
                    continue;
                };
                let state = f(cx);
                let nodes: Vec<_> = match &state {
                    ChildState::Loaded(kids) => kids
                        .iter()
                        .filter_map(|k| owner.child_node(*k, cx))
                        .collect(),
                    _ => Vec::new(),
                };
                for n in &nodes {
                    if !self.owners.contains_key(&n.key) {
                        self.load_owners
                            .entry(n.key)
                            .or_insert_with(|| owner.clone());
                    }
                }
                self.loads.insert(key, ContributedLoad { state, nodes });
            }
            if left.len() == before {
                break;
            }
            pending = left;
        }
    }
    // ## m4b-t13-explorer

    /// An expanded contributed node with lazy children asks its contributor (UI thread).
    fn load_contributed(&mut self, key: TreeKey, cx: &mut Context<Self>) {
        let model = self.tree.read(cx).model().clone();
        if !matches!(model.info(key), Some(NodeInfo::Contributed { .. }))
            || self.loads.contains_key(&key)
        {
            return;
        }
        let top = model
            .inputs()
            .contributed
            .iter()
            .flat_map(|p| p.nodes.iter())
            .chain(self.loads.values().flat_map(|l| l.nodes.iter()))
            .find(|n| n.key == key)
            .cloned();
        let Some(node) = top else {
            return;
        };
        // ## m4b-t01b-seams (named exception, R-M4b-34): only the node's owner describes its
        // children, and they belong to it (no other contributor is asked about a key).
        let Some(owner) = self
            .owners
            .get(&key)
            .or_else(|| self.load_owners.get(&key))
            .cloned()
        else {
            return;
        };
        let state = match &node.children {
            ContributedChildren::Lazy(f) => f(cx),
            ContributedChildren::Leaf => return,
        };
        let nodes: Vec<_> = match &state {
            ChildState::Loaded(keys) => keys
                .iter()
                .filter_map(|k| owner.child_node(*k, cx))
                .collect(),
            _ => Vec::new(),
        };
        // ## m4b-t13-explorer (named exception, T1b review m3): a key keeps its first owner. A
        // contributor's own listed node, or a child another contributor loaded first, is never
        // taken over by a later listing.
        for n in &nodes {
            if !self.owners.contains_key(&n.key) {
                self.load_owners
                    .entry(n.key)
                    .or_insert_with(|| owner.clone());
            }
        }
        self.loads.insert(key, ContributedLoad { state, nodes });
        self.refresh(cx);
        if self.result.is_some() {
            self.query_changed(cx);
        }
    }

    /// Applies rename hints to the tree's expansion (T10's `CatalogDelta::renamed`).
    fn apply_renames(&mut self, renames: &[(TreeKey, TreeKey)], cx: &mut Context<Self>) {
        self.tree.update(cx, |t, cx| {
            let mut keys = t.expanded().clone();
            let mut moved = false;
            for (from, to) in renames {
                if keys.remove(from) {
                    keys.insert(*to);
                    moved = true;
                }
            }
            if moved {
                t.set_expanded_keys(keys, cx);
            }
        });
        if let Some(saved) = self.saved_expansion.as_mut() {
            for (from, to) in renames {
                if saved.remove(from) {
                    saved.insert(*to);
                }
            }
        }
    }

    // ---- the filter -------------------------------------------------------------------------

    /// The query or the toggle changed: match again (latest wins).
    fn query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        self.filter_seq += 1;
        // A running job sees the new number and stops (fix round 1, I3).
        self.latest.store(self.filter_seq, Ordering::Relaxed);
        self.filter_task = None;
        self.catalogs_seen = adapter::catalogs_generation(cx);
        if query.is_empty() {
            if self.result.take().is_some() {
                self.refresh(cx);
                if let Some(saved) = self.saved_expansion.take() {
                    self.tree.update(cx, |t, cx| t.set_expanded_keys(saved, cx));
                }
            }
            self.keep_selection_visible(cx);
            cx.notify();
            return;
        }
        let job = self
            .tree
            .read(cx)
            .model()
            .filter_job(&query, self.tolerant(cx));
        if job.names() <= SYNC_FILTER_NAMES {
            let result = job.run();
            self.apply_filter(result, cx);
            return;
        }
        let seq = self.filter_seq;
        let job = job.with_cancel(self.latest.clone(), seq);
        let run = cx.background_spawn(async move { job.run_cancellable() });
        self.filter_task = Some(cx.spawn(async move |this, cx| {
            let Some(result) = run.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.filter_seq == seq {
                    // ## xtb-fr1 (m9): no job is pending any more.
                    this.filter_task = None;
                    this.apply_filter(result, cx);
                }
            });
        }));
    }

    fn apply_filter(&mut self, result: FilterResult, cx: &mut Context<Self>) {
        if self.saved_expansion.is_none() {
            self.saved_expansion = Some(self.tree.read(cx).expanded().clone());
        }
        let ancestors = result.ancestors.clone();
        self.result = Some(Arc::new(result));
        self.refresh(cx);
        // Matches reveal their ancestors.
        self.tree
            .update(cx, |t, cx| t.set_expanded_keys(ancestors, cx));
        self.keep_selection_visible(cx);
        cx.notify();
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |f, cx| {
            f.set_value("");
            cx.notify();
        });
        self.query_changed(cx);
        let handle = self.filter_focus(cx);
        window.focus(&handle, cx);
    }

    fn flip_tolerant(&mut self, cx: &mut Context<Self>) {
        self.tolerant = Some(!self.tolerant(cx));
        self.sync_fold(cx);
        if !self.query(cx).is_empty() {
            self.query_changed(cx);
        }
        cx.notify();
    }

    // ---- rendering --------------------------------------------------------------------------

    fn filter_row(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = theme.tokens;
        let c = &t.colors;
        let handle = self.filter_focus(cx).tab_stop(true);
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .mx(px(t.spacing.md))
            .mt(px(t.spacing.md))
            .mb(px(t.spacing.xs))
            .gap(px(t.spacing.sm))
            .child(
                Icon::new(IconName::Search)
                    .size(IconSize::Chrome)
                    .color(c.text_3.to_hsla()),
            )
            .child(
                // A tab stop for the field (the input's own handle is not one).
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .track_focus(&handle)
                    // ## fix round 1 (m8, mock surface 4): ↓ moves into the tree.
                    .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                        let m = e.keystroke.modifiers;
                        let plain = !(m.control || m.alt || m.shift || m.platform || m.function);
                        let composing = this.filter.read(cx).is_composing();
                        if e.keystroke.key == "down" && plain && !composing {
                            let handle = this.list_focus(cx);
                            window.focus(&handle, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(self.filter.clone()),
            );
        if let Some(result) = &self.result {
            row = row.child(
                div().flex_none().child(
                    Label::new(
                        tr(
                            cx,
                            ids::hv::EXPLORER_FILTER_COUNT,
                            ids::hv::HvExplorerFilterCount {
                                n: Count(result.count as u64),
                            },
                        ),
                        TextSource::Fluent,
                        t.type_ramp.mono_micro,
                        c.text_3.to_hsla(),
                    )
                    .id("explorer-filter-count"),
                ),
            );
        }
        // The Turkish-tolerant toggle (D-074; the find bar's, surface 4).
        let name = tr_id(cx, "hv-find-tolerant");
        let tip = tr_id(cx, "hv-find-tolerant-tip");
        let entity = cx.entity();
        row = row.child(toggle_element(
            ToggleSpec {
                id: "explorer-tolerant",
                node: ("explorer-tolerant-node", 0),
                icon: IconName::Languages,
                name,
                tip: tip.clone(),
                description: Some(tip),
                on: self.tolerant(cx),
                handle: self.tolerant_focus.clone(),
                // ## m5-t12a fix round 1 (named line): the toggle's new field.
                disabled: false,
            },
            window,
            move |_, cx| entity.update(cx, |v, cx| v.flip_tolerant(cx)),
            cx,
        ));
        // ## xtb-t2-toolbar: no `panel` slab of its own in the light theme (the row sits on
        // the explorer's `side`, as in dark; the field keeps its outline).
        row.into_any_element()
    }

    // ## xtb-t2-toolbar
    /// The toolbar row (spec): icon buttons that run their commands, each with the command's
    /// tooltip (its name and chord, or its name and why it is disabled); the rightmost move
    /// into ⋯ when the explorer is narrow.
    fn toolbar(&self, theme: &Theme, cx: &App) -> AnyElement {
        let t = theme.tokens;
        let mut bar = Toolbar::new(TOOLBAR_ID)
            .bare()
            .gap(TOOLBAR_GAP_PX)
            .height(t.spacing.panel_header_height);
        for (i, b) in TOOL_BUTTONS.iter().copied().enumerate() {
            if i == SEPARATOR_AFTER + 1 {
                let sep: ItemFn = Rc::new(|_, cx| {
                    let t = Theme::get(cx).tokens;
                    // ## m4b-explorer-2 (R-EX-12): visible (`seam-strong`, the glyphs'
                    // height), with a wider gap on each side (its groups set apart).
                    div()
                        .flex_none()
                        .px(px(t.spacing.sm))
                        .child(
                            div()
                                .debug_selector(|| "explorer-tb-separator".to_string())
                                .w(px(1.0))
                                .h(px(IconSize::Large.px()))
                                .bg(t.colors.seam_strong.to_hsla()),
                        )
                        .into_any_element()
                });
                // ## xtb-t5-shots: never a ⋯ row (an empty row there, before).
                bar = bar.item(
                    ToolbarItem::new(
                        SEPARATOR_PRIORITY,
                        sep,
                        Rc::new(|_: &App| SharedString::default()),
                    )
                    .decor(),
                );
            }
            let element: ItemFn = if b.command == "connection.new_menu" {
                let bounds = self.new_bounds.clone();
                Rc::new(move |_, cx| new_button(b, bounds.clone(), cx))
            } else {
                Rc::new(move |_, cx| tool_button(b, cx))
            };
            let label: TextFn = Rc::new(move |cx: &App| reasons::command_title(b.command, cx));
            let reason: TextFn = Rc::new(move |cx: &App| {
                reasons::disabled_reason(b.command, cx).unwrap_or_default()
            });
            bar = bar.item(
                ToolbarItem::new(b.priority, element, label)
                    .action(RunCommand {
                        id: b.command.into(),
                    })
                    .reason(Some(reason)),
            );
        }
        div()
            .id(TOOLBAR_ID)
            .flex_none()
            .w_full()
            .declare(Role::Toolbar, tr_id(cx, "hv-explorer-toolbar-label"), None)
            .child(bar)
            .into_any_element()
    }

    /// "Searches loaded names only…" under the field: when connections, databases or schemas
    /// have no loaded catalog, and when relations' columns are not loaded (fix round 1, I2:
    /// what the filter could not search is said, never shown as "no match").
    fn filter_hints(&self, theme: &Theme, cx: &App) -> Vec<AnyElement> {
        let Some(result) = self.result.as_ref() else {
            return Vec::new();
        };
        let t = theme.tokens;
        let c = &t.colors;
        let line = |text: SharedString, id: &'static str| {
            div()
                .flex()
                .flex_row()
                .flex_none()
                .gap(px(t.spacing.sm))
                .mx(px(t.spacing.md))
                .mb(px(t.spacing.xs))
                .child(
                    div().flex_none().pt(px(2.0)).child(
                        Icon::new(IconName::Info)
                            .size(IconSize::Chrome)
                            .color(c.text_2.to_hsla()),
                    ),
                )
                .child(paragraph(text, t.type_ramp.body_sm, c.text_2.to_hsla(), id))
                .into_any_element()
        };
        let mut out = Vec::new();
        if result.unsearched > 0 {
            out.push(line(
                tr(
                    cx,
                    ids::hv::EXPLORER_FILTER_NOT_LOADED,
                    ids::hv::HvExplorerFilterNotLoaded {
                        n: Count(result.unsearched as u64),
                    },
                ),
                "explorer-filter-not-loaded",
            ));
        }
        if result.unloaded > 0 {
            out.push(line(
                tr(
                    cx,
                    ids::hv::EXPLORER_FILTER_UNLOADED,
                    ids::hv::HvExplorerFilterUnloaded {
                        n: Count(result.unloaded as u64),
                    },
                ),
                "explorer-filter-unloaded",
            ));
        }
        // ## m4-t33b-carries (T14 carry, R-W2-13): the matches whose rows the filter did not
        // open (past `REVEAL_HITS`) are counted, never silently left closed.
        let more = result
            .count
            .saturating_sub(crate::explorer::adapter::REVEAL_HITS);
        if more > 0 {
            out.push(line(
                crate::explorer::live::text(
                    cx,
                    "hv-explorer-filter-more",
                    vec![("n", hacivat_l10n::ArgValue::Count(more as u64))],
                ),
                "explorer-filter-more",
            ));
        }
        out
    }

    // ## m4-t24-live (named exception)
    /// The offline strip: the history glyph and the cached date (mock 3).
    fn offline_line(&self, theme: &Theme, text: SharedString) -> AnyElement {
        let t = theme.tokens;
        let c = &t.colors;
        div()
            .flex()
            .flex_row()
            .flex_none()
            .gap(px(t.spacing.sm))
            .mx(px(t.spacing.md))
            .mb(px(t.spacing.xs))
            .child(
                div().flex_none().pt(px(2.0)).child(
                    Icon::new(IconName::History)
                        .size(IconSize::Chrome)
                        .color(c.text_2.to_hsla()),
                ),
            )
            .child(paragraph(
                text,
                t.type_ramp.body_sm,
                c.text_2.to_hsla(),
                "explorer-offline-note",
            ))
            .into_any_element()
    }

    fn empty(&self, theme: &Theme, cx: &mut App) -> AnyElement {
        let t = theme.tokens;
        let c = &t.colors;
        let button =
            |id: &'static str, label: SharedString, kind, action: &'static str, cx: &App| {
                let mut b = Button::new(id, label)
                    .kind(kind)
                    .on_click(move |_, window, cx| {
                        ActionRegistry::run(action, window, cx);
                    });
                if let Some(keys) = shortcut_label(cx, action) {
                    b = b.key_hint(keys.into());
                }
                b
            };
        let body = paragraph(
            tr(cx, ids::hv::EXPLORER_EMPTY_BODY, NoArgs),
            t.type_ramp.body_sm,
            c.text_2.to_hsla(),
            "explorer-empty-body",
        );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .justify_center()
            .px(px(t.spacing.s_3xl))
            .gap(px(t.spacing.lg))
            .child(
                Label::new(
                    tr(cx, ids::hv::EXPLORER_EMPTY, NoArgs),
                    TextSource::Fluent,
                    TypeStyle {
                        weight: 600,
                        ..t.type_ramp.body
                    },
                    c.text.to_hsla(),
                )
                .id("explorer-empty"),
            )
            .child(body)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(t.spacing.sm))
                    .child(button(
                        "explorer-new",
                        tr(cx, ids::hv::EXPLORER_NEW, NoArgs),
                        ButtonKind::Primary,
                        "connection.new",
                        cx,
                    ))
                    .child(button(
                        "explorer-paste",
                        tr(cx, ids::hv::EXPLORER_PASTE, NoArgs),
                        ButtonKind::Default,
                        "connection.paste_url",
                        cx,
                    ))
                    .child(button(
                        "explorer-import",
                        tr(cx, ids::hv::EXPLORER_IMPORT, NoArgs),
                        ButtonKind::Ghost,
                        "connection.import_pg_service",
                        cx,
                    )),
            )
            .into_any_element()
    }

    /// "No objects match" (surface 4): the query quoted, and Clear filter.
    fn no_match(&self, theme: &Theme, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = theme.tokens;
        let c = &t.colors;
        let entity = cx.entity();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .px(px(t.spacing.s_3xl))
            .pt(px(t.spacing.s_2xl))
            .gap(px(t.spacing.md))
            .child(
                Label::new(
                    tr(cx, ids::hv::EXPLORER_FILTER_NONE, NoArgs),
                    TextSource::Fluent,
                    TypeStyle {
                        weight: 600,
                        ..t.type_ramp.body
                    },
                    c.text.to_hsla(),
                )
                .id("explorer-filter-none"),
            )
            .child(paragraph(
                tr(
                    cx,
                    ids::hv::EXPLORER_FILTER_NONE_BODY,
                    ids::hv::HvExplorerFilterNoneBody {
                        query: Text(query.to_string()),
                    },
                ),
                t.type_ramp.body_sm,
                c.text_2.to_hsla(),
                "explorer-filter-none-body",
            ))
            .child(
                div().flex().flex_row().child(
                    Button::new(
                        "explorer-filter-clear",
                        tr(cx, ids::hv::EXPLORER_FILTER_CLEAR, NoArgs),
                    )
                    .kind(ButtonKind::Default)
                    .on_click(move |_, window, cx| {
                        entity.update(cx, |v, cx| v.clear_filter(window, cx));
                    }),
                ),
            )
            .into_any_element()
    }

    fn list(&self, theme: &Theme) -> AnyElement {
        let t = theme.tokens;
        div()
            .id("explorer-list")
            .debug_selector(|| "explorer-list".to_string())
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .pb(px(t.spacing.md))
            // ## m2a-t21-shots: the frame checks treat this clip as a scroll viewport.
            .child(hacivat_ui::text::scroll_viewport())
            .child(self.tree.clone())
            .into_any_element()
    }
}

impl Render for ExplorerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::get(cx);
        if cx.try_global::<ConnectionsModel>().is_none() {
            // P17: no model, the M1 explorer.
            return tiles::explorer(&theme, cx).into_any_element();
        }
        // A language switch or a contributor's change shows on the next frame.
        let stamp = self.stamp(cx);
        if self.stamp.as_ref() != Some(&stamp) {
            let relang = self.stamp.as_ref().is_some_and(|s| s.l10n != stamp.l10n);
            self.refresh(cx);
            if relang {
                self.sync_fold(cx);
            }
        }
        // The focused tree with nothing selected selects its first profile (after this
        // frame), so Enter and the other `Explorer` bindings have a target.
        if self.list_focus(cx).is_focused(window)
            && cx.global::<ConnectionsModel>().selected().is_none()
            && let Some(first) = self.visible_ids(cx).first().copied()
        {
            let tree = self.tree.downgrade();
            window.defer(cx, move |_, cx| {
                ConnectionsModel::select(cx, Some(first));
                if let Some(tree) = tree.upgrade() {
                    tree.update(cx, |t, cx| t.select(profile_key(first), cx));
                }
            });
        }
        let m = cx.global::<ConnectionsModel>();
        let empty = m.profiles().is_empty();
        let c = &theme.tokens.colors;
        let query = self.query(cx);
        let body = if empty {
            self.empty(&theme, cx)
        } else if self.result.as_ref().is_some_and(|r| r.nothing_matches()) {
            self.no_match(&theme, &query, cx)
        } else {
            self.list(&theme)
        };
        let filter_row = self.filter_row(&theme, window, cx);
        let hint = self.filter_hints(&theme, cx);
        // ## m4-t24-live (named exception): "Showing cached metadata from {date}" for the
        // selected profile while it is offline (mock 3).
        // ## m4b-demofix-7 (F23, R-DF-8): under the tree, not above it: it follows the
        // selected profile, so ↑/↓ across profiles added and removed it and the whole tree,
        // the focused row with it, moved a line under the eye.
        let offline =
            crate::explorer::live::offline_note(cx).map(|text| self.offline_line(&theme, text));
        // ## xtb-t2-toolbar: the toolbar row between the title and the filter; the header
        // (the three together) sits on `side`, light theme included.
        let header_bounds = self.header_bounds.clone();
        let header = div()
            .debug_selector(|| "explorer-header".to_string())
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            // ## xtb-fr1 (m13): where the header is (the New menu's fallback anchor).
            .child(
                canvas(move |b, _, _| header_bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(panel_header(&theme).child(panel_title(
                &theme,
                tr(cx, ids::hv::PANEL_EXPLORER, NoArgs),
                "panel-explorer-title",
            )))
            .child(self.toolbar(&theme, cx))
            .child(filter_row);
        let root = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(c.side.to_hsla())
            .child(header)
            .children(hint)
            .child(body)
            .children(offline);
        // ## m4-t33d-fr1 (ruling R-T33d-5)
        focus_home(&self.home, self.list_focus(cx), root).into_any_element()
    }
}

// ## m2a-t18-explorer: shots fixtures (R28, P19)

#[cfg(feature = "shots")]
pub use fixtures::*;

#[cfg(feature = "shots")]
mod fixtures {
    use std::sync::Arc;

    use hacivat_driver::Support;
    use hacivat_proto::{DbmsKind, EnvTag, ErrClass};
    use hacivat_session::LiveState;
    use hacivat_session::pipeline::{Progress, TrailStep};
    use hacivat_session::profile::{Profile, ProfileDraft, ProfileEndpoint};
    use hacivat_ui_core::gpui_surface::{App, Window};

    use crate::connections::capsule::sample_live_info;
    use crate::connections::error_view::sample_error;
    use crate::connections::model::ConnectionsModel;

    fn add(cx: &mut App, name: &str, engine: DbmsKind, env: Option<EnvTag>, read_only: bool) {
        let endpoint = if engine == DbmsKind::Sqlite {
            ProfileEndpoint::File {
                path: "/Users/demo/app.db".into(),
                create_if_missing: false,
            }
        } else {
            ProfileEndpoint::Server {
                host: format!("{name}.db.internal"),
                port: None,
            }
        };
        let profile = Profile {
            name: name.to_string(),
            engine,
            environment: env,
            read_only,
            endpoint,
            ..Profile::default()
        };
        ConnectionsModel::save(
            cx,
            ProfileDraft {
                is_new: true,
                ..ProfileDraft::edit(profile)
            },
        )
        .detach();
    }

    /// Shows `name` in `state` (the mirror's value; nothing connects).
    fn live(cx: &mut App, name: &str, state: LiveState) {
        let id = cx
            .global::<ConnectionsModel>()
            .profiles()
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.id);
        if let Some(id) = id {
            cx.global_mut::<ConnectionsModel>().set_live(id, state);
        }
    }

    /// The explorer with no connection (NOTES §8 empty state).
    pub fn empty_fixture(_window: &mut Window, _cx: &mut App) {}

    /// A list over every group, one row selected.
    pub fn list_fixture(window: &mut Window, cx: &mut App) {
        add(
            cx,
            "orders-prod",
            DbmsKind::Postgres,
            Some(EnvTag::Production),
            true,
        );
        add(cx, "billing", DbmsKind::MySql, Some(EnvTag::Staging), false);
        add(
            cx,
            "orders-test",
            DbmsKind::MariaDb,
            Some(EnvTag::Test),
            false,
        );
        add(cx, "scratch", DbmsKind::Postgres, Some(EnvTag::Dev), false);
        add(cx, "app.db", DbmsKind::Sqlite, Some(EnvTag::Local), false);
        add(cx, "legacy", DbmsKind::Postgres, None, false);
        // ## m2a-t21-shots: every live mark (NOTES §8): connected with latency (and the
        // plaintext flag), connecting (the run marker), failed (the alert).
        live(
            cx,
            "billing",
            LiveState::Connected(Arc::new(sample_live_info(false, false, Support::Supported))),
        );
        live(
            cx,
            "orders-test",
            LiveState::Connecting(Progress {
                trail: Vec::new(),
                current: Some(TrailStep::SignIn),
                started: std::time::Instant::now(),
            }),
        );
        live(
            cx,
            "scratch",
            LiveState::Failed(Arc::new(sample_error(
                ErrClass::NetworkRefused,
                TrailStep::Connect,
                None,
                "",
            ))),
        );
        let first = cx
            .global::<ConnectionsModel>()
            .profiles()
            .first()
            .map(|p| p.id);
        ConnectionsModel::select(cx, first);
        super::focus_list(window, cx);
    }

    /// The list with the connection menu open on the selection.
    pub fn menu_fixture(window: &mut Window, cx: &mut App) {
        list_fixture(window, cx);
        super::open_context_menu(None, window, cx);
    }
}
