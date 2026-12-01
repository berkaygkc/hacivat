//! The workspace view: title bar, tiles, status bar, layers and toasts, laid out like harman
//! (DESIGN.md Layout). It owns the tile layout, the pane tree with its tabs, the capsule and the
//! layer stack, and saves the layout to `workspace.json` (debounced, on the background
//! executor) whenever it changes.

// ## m4b-demofix-5 (F21): the frame's recorded split and pane bounds.
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use hacivat_l10n::{NoArgs, Status, Text, ids};
use hacivat_settings::{LanguagePref, ThemePref, fsio, workspace_state};
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::capsule::{Capsule, CapsuleModel, EnvKind};
use hacivat_ui::dialog::{Dialog, DialogEvent, DialogSpec};
use hacivat_ui::focus_home::{self, HomeSlot};
use hacivat_ui::focus_scope::focus_scope;
use hacivat_ui::icon::{Icon, IconName, IconSize};
use hacivat_ui::menu::{MenuItemSpec, PopupMenu, PopupMenuEvent};
use hacivat_ui::panes::{
    Axis, MAX_RATIO, MIN_RATIO, PaneId, PaneNode, PaneTree, TabId, TabSpec, TabStrip,
};
// ## m4b-demofix-5 (F21, F22, R-DF-4)
use hacivat_ui::panes::{PANE_SEAM_PX, can_split};
// ## m4b-tabdrag-1
use hacivat_ui::panes::{DropEdge, StripGeometry, StripProbe};
use hacivat_ui::segmented::{SegmentContent, SegmentItem, Segmented};
use hacivat_ui::statusbar::{StatusBar, status_label};
use hacivat_ui::text::{Label, TextSource};
use hacivat_ui::titlebar::TitleBar;
use hacivat_ui::toast::{Toast, ToastKind, ToastQueue, ToastStack};
use hacivat_ui_core::gpui_surface::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, Decorations, Div, Entity, EntityId,
    EventEmitter, FocusHandle, Focusable, HitboxBehavior, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, Render, ResizeEdge, Role, SharedString, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, WindowHandle, anchored, canvas, div, point, px, relative, size,
};
use hacivat_ui_core::keymap::ContextStack;
use hacivat_ui_core::theme::{Theme, ThemeMode, popover_surface};
use hacivat_ui_core::window::{
    ChromeKind, WorkspaceWindowSpec, chrome_kind, open_workspace_window,
};
use serde::{Deserialize, Serialize};
// ## m4b-demofix-11 (F30)
use hacivat_ui_core::gpui_surface::{Keystroke, WeakFocusHandle};
// ## m3a-t34-status-follows (fix round 1)
use hacivat_ui_core::gpui_surface::Global;

use crate::PendingChord;
// ## m4b-keytrace (F30)
use crate::commands::key_trace::{self, ktrace};
use crate::l10n_global::{L10nGlobal, WINDOW_TITLE, switch_locale, tr, ui_language};
use crate::shell::hooks::{focused_contexts, hooks, key_capture};
// ## m3a-t01b-seams
use crate::shell::hooks::{CloseDecision, TabDecor, tab_close_decision};
use crate::shell::keymap_state::shortcut_label;
use crate::shell::layers::{DIALOG_CONTEXT, Layer, Layers, MENU_CONTEXT};
use crate::shell::persist::LatestWriter;
use crate::shell::tab_content::{DdlObjectId, TabContentRegistry, TabKind};
// ## m4b-tabdrag-1
// ## m4b-tabdrag-1 fix round 2 (m3): one `within` helper (also demofix-5's N-1, N-3).
use crate::shell::tab_drag::{self, DropTarget, PreviewGeometry, TabDrag, within};
use crate::shell::tabs::{CONSOLE_CONTEXT, context_of, title_of};
use crate::shell::tiles::TileBounds;
use crate::shell::tiles::{self, Seam, TileLayout};
use crate::shell::{AppState, update_settings};
use crate::theme_pref::{apply_theme, follow_appearance};
use hacivat_proto::ProfileId;
use hacivat_ui_core::gpui_surface::FluentBuilder as _;

/// The `workspace.json` format version this build writes and reads.
// ## m4b-t01b-seams (named line, R-M4b-29): version 2 adds the script tab kind. A version-1
// file loads unchanged (it has no script tabs); an older build sets a version-2 file aside
// (`workspace_state::load`, `*.newer-<ts>`).
pub const WORKSPACE_STATE_VERSION: u32 = 2;
// ## m4b-t01b-seams (R-M4b-29): the first version that saves script tabs.
const SCRIPT_TABS_SINCE: u64 = 2;
/// How long a layout change waits before it is saved; a later change restarts the wait.
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// The workspace's own key context, the bottom of every context stack.
pub const WORKSPACE_CONTEXT: &str = "Workspace";
/// The action the title bar's palette field runs (registered by Task 16).
const PALETTE_ACTION: &str = "workspace.command_palette";
/// The action the Windows/Linux app-menu button runs (registered by Task 16, F14).
const APP_MENU_ACTION: &str = "app.show_menu";
/// The key context of an anchored popover layer (`open_anchored`).
pub const POPOVER_CONTEXT: &str = "Popover";

/// The harman demo connection (`--vf-demo`): a production capsule. The name and engine are
/// connection data, not chrome text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoCapsule {
    pub name: SharedString,
    pub engine: SharedString,
}

impl DemoCapsule {
    /// The connection the approved harman mock shows.
    pub fn harman() -> Self {
        Self {
            name: "orders-prod".into(),
            engine: "PostgreSQL 16".into(),
        }
    }
}

/// A tab as `workspace.json` stores it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SavedKind {
    Console {
        n: u32,
        // ## m3a-t01b-seams: the console's connection (R-M3-37, P12). An M2b file has none;
        // an unbound console writes none, so its JSON is unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    Registered {
        name: String,
    },
    // ## m4b-t01b-seams (named lines, R-M4b-22, R-M4b-29): a script tab (version 2). The file
    // holds the binding itself; `interned` is the restored tab's handle, set by `restore`
    // (never saved).
    // ## m4b-t14-tabs (named exception, T1b m1): every field is read leniently (a value of
    // another type, or none, is `None`), so a bad entry closes its own tab, never the layout.
    Script {
        #[serde(default, deserialize_with = "crate::scripts::restore::lenient")]
        library: Option<String>,
        #[serde(default, deserialize_with = "crate::scripts::restore::lenient")]
        rel_path: Option<String>,
        #[serde(default, deserialize_with = "crate::scripts::restore::lenient")]
        profile: Option<String>,
        #[serde(default, deserialize_with = "crate::scripts::restore::lenient")]
        database: Option<String>,
        // ## m4b-t14-tabs fix round 1 (C2, R-T14-1): a SQLite tab's file, as it was at open
        // (its canonical path and `dev:ino`, with `:secs.nanos` of its birth time on Linux since
        // m4b-cifix-4); left out for every other tab.
        #[serde(
            default,
            deserialize_with = "crate::scripts::restore::lenient",
            skip_serializing_if = "Option::is_none"
        )]
        sqlite_path: Option<String>,
        #[serde(
            default,
            deserialize_with = "crate::scripts::restore::lenient",
            skip_serializing_if = "Option::is_none"
        )]
        sqlite_id: Option<String>,
        #[serde(skip)]
        interned: Option<crate::scripts::ScriptTabId>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedTab {
    id: TabId,
    #[serde(flatten)]
    kind: SavedKind,
}

/// The persisted part of the workspace (`"version"` is added by `workspace_state::save`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedState {
    tiles: TileLayout,
    panes: PaneTree,
    tabs: Vec<SavedTab>,
}

// ## m4b-demofix-5 (F21; fix round 1, M-1)
/// Each split's bounds and its first side's drawn length, by the split's path, as the last
/// frame laid them out.
type SplitGeometry = Rc<RefCell<HashMap<Vec<bool>, (Bounds<Pixels>, f32)>>>;

/// The workspace window's root view.
pub struct Workspace {
    tiles: TileLayout,
    panes: PaneTree,
    tabs: BTreeMap<TabId, TabKind>,
    /// Built views of registered tabs, by tab.
    tab_views: HashMap<TabId, AnyView>,
    /// The key context of each registered kind in use.
    kind_contexts: HashMap<&'static str, &'static str>,
    next_tab: u32,
    capsule: Option<DemoCapsule>,
    /// Views from the `explorer` and `connection_panel` hooks, built once (P17).
    explorer_view: Option<AnyView>,
    connection_panel_view: Option<AnyView>,
    // ## m3a-t01b-seams
    /// The `results_view` hook's tile, built once; `None` keeps the M1 tile.
    results_view: Option<AnyView>,
    layers: Layers,
    focus: FocusHandle,
    // ## m4-t33d-fr1 (ruling R-T33d-5, named exception): the focused pane's content is a focus
    // home; its primary (the content's own home, else its first Tab stop) is the active pane's
    // default, where a control outside every home hands the focus when it stops being drawn.
    pane_home: HomeSlot,
    // ## m4b-demofix-9 (PO demo F28): each pane's focus scope (`hacivat_ui::focus_scope`) and
    // the subscription that makes the pane the focused one when the keyboard focus enters it.
    pane_scopes: HashMap<PaneId, (FocusHandle, Subscription)>,
    // ## m4b-demofix-9 fix round 1 (I1, I2): the keyboard follows the pane focus. `seen_focused`
    // is the focused pane `layout_changed` last saw; `focus_by_user` says the change it is about
    // to see came from a press in the pane or the keyboard focus entering it (which leave the
    // focus where they put it); any other change (a command, the in-view check, a split, a
    // closed pane) asks the keyboard to go to the newly focused pane's default
    // (`keyboard_to`), which the next render takes (`keyboard_frame`, for that frame) and the
    // focused pane applies once the frame recorded its home (`keyboard_wait` until then: the
    // keyboard focus entering another pane meanwhile, as a closing palette hands it back, does
    // not take the pane focus back).
    seen_focused: PaneId,
    focus_by_user: bool,
    keyboard_to: Option<PaneId>,
    keyboard_frame: Option<(PaneId, Option<FocusHandle>)>,
    keyboard_wait: Rc<Cell<Option<PaneId>>>,
    // ## m4b-demofix-9 fix round 2 (I-B): the open layers' focus scope (`layers_scope`): the
    // keyboard is in a layer when it is inside it.
    layers_scope: FocusHandle,
    // ## m4b-demofix-5 (F21; fix round 1, I-1, M-3, M-4): the tile seam or pane divider being
    // dragged, with the pointer's offset from it at the press.
    drag: Option<Drag>,
    // ## m4b-demofix-5 (F21): each split's bounds and its first side's drawn length, and each
    // pane's bounds, as the last frame laid them out (the divider's drag, the keyboard's steps,
    // the split refusal and the focus's visibility measure with them).
    split_bounds: SplitGeometry,
    pane_bounds: Rc<RefCell<HashMap<PaneId, Bounds<Pixels>>>>,
    // ## m4b-demofix-5 fix round 2 (N-1, N-3): the editor tile's bounds as the last frame laid
    // it out, and whether a focus move into view is already on its way.
    tile_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    in_view_pending: Rc<Cell<bool>>,
    // ## m4b-demofix-5 fix round 1 (I-4): the size a split just gave its new (focused) pane,
    // until a frame measures it.
    predicted: Option<(PaneId, f32, f32)>,
    // ## m4b-demofix-5 pre-merge (M-1): where the drag's press was, until the pointer moves
    // [`DRAG_DEAD_ZONE_PX`] from it (a shaky click moves nothing).
    drag_press: Option<Point<Pixels>>,
    // ## m4b-tabdrag-1: each pane's strip geometry as the last frame laid it out (a tab drag's
    // hit test), and the preview a tab drag just left, fading out.
    strips: HashMap<PaneId, StripProbe>,
    drop_fade: Option<tab_drag::Preview>,
    // ## m4b-tabdrag-1 fix round 1 (I3): a tab just moved; the keyboard focus goes to its
    // content once a frame has drawn it (its pane's focus home).
    // ## m4b-tabdrag-1 fix round 2 (I-B): with the focus when it moved; taken by the next
    // render (`focus_frame` for that frame), applied or not.
    focus_moved: Option<(TabId, Option<FocusHandle>)>,
    focus_frame: Option<(TabId, Option<FocusHandle>)>,
    // ## m4b-demofix-11 (F30): the focus rests on this handle (`None`: on nothing), which the
    // last frame did not draw; if the next frame does not draw it either, the keyboard goes
    // home (`on_keyboard_lost`, `keyboard_lost_check`).
    keyboard_lost: Option<Option<WeakFocusHandle>>,
    state_path: Option<PathBuf>,
    /// Writes `workspace.json`; a pending state is flushed on quit and when the view goes.
    saver: LatestWriter<(PathBuf, serde_json::Value)>,
    save_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Opens the workspace window (restoring `workspace.json` from `AppState`'s paths) and focuses
/// it. `demo` shows the harman production capsule.
pub fn open_workspace(
    cx: &mut App,
    demo: Option<DemoCapsule>,
) -> anyhow::Result<WindowHandle<Workspace>> {
    let spec = WorkspaceWindowSpec {
        title: WINDOW_TITLE.into(),
        ..Default::default()
    };
    let handle = open_workspace_window(cx, spec, move |window, cx| {
        cx.new(|cx| Workspace::new(demo, window, cx))
    })?;
    handle.update(cx, |ws, window, cx| window.focus(&ws.focus, cx))?;
    Ok(handle)
}

impl Workspace {
    pub fn new(demo: Option<DemoCapsule>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state_path = cx
            .try_global::<AppState>()
            .map(|s| s.paths.workspace_json());
        let subscriptions = vec![
            cx.observe_global::<PendingChord>(|_, cx| cx.notify()),
            cx.observe_window_appearance(window, |_, window, cx| {
                follow_appearance(cx, window.appearance());
            }),
            // A layout change still waiting for its debounce is written before the app quits.
            cx.on_app_quit(|this, _| {
                this.saver.flush();
                async {}
            }),
        ];
        let mut subscriptions = subscriptions;
        // ... and before the window's view goes (the window closed).
        cx.on_release(|this, _| this.saver.flush()).detach();
        // ## m4b-demofix-5 (F21): a seam or divider drag ends when the window stops being the
        // active one (the release may land in another window, which this one never sees).
        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.end_drags(cx);
            }
        }));
        // ## m5-t00a (PF-1, ruling R-T22-3): a strip shown or closed moves its pane's floor.
        subscriptions.push(crate::scripts::run_as_script::observe_strips(
            cx,
            |_, cx| cx.notify(),
        ));
        // ## m4b-demofix-5 fix round 2 (N-2): a resized window gives the panes their room in
        // the tiles as drawn (`effective_tiles`), never in the saved ones.
        // ## m3a-t01b-seams (fix round 1): the platform's close asks the quit guard (D-014).
        window.on_window_should_close(cx, |window, cx| {
            crate::commands::request_window_close(window, cx) == CloseDecision::Proceed
        });
        // The hook views are built once; hooks are set before the workspace opens (P17).
        let slots = hooks(cx);
        let explorer_view = slots.explorer.map(|build| build(window, cx));
        let connection_panel_view = slots.connection_panel.map(|build| build(window, cx));
        let results_view = slots.results_view.map(|build| build(window, cx));
        let mut ws = Self {
            tiles: TileLayout::default(),
            panes: PaneTree::new(TabId(0)),
            tabs: BTreeMap::from([(
                TabId(0),
                TabKind::Console {
                    n: 1,
                    profile: None,
                },
            )]),
            tab_views: HashMap::new(),
            kind_contexts: HashMap::new(),
            next_tab: 1,
            capsule: demo,
            explorer_view,
            connection_panel_view,
            results_view,
            layers: Layers::default(),
            focus: cx.focus_handle(),
            pane_home: HomeSlot::new(),
            pane_scopes: HashMap::new(),
            seen_focused: PaneId(0),
            focus_by_user: false,
            keyboard_to: None,
            keyboard_frame: None,
            keyboard_wait: Rc::default(),
            layers_scope: cx.focus_handle(),
            drag: None,
            // ## m4b-demofix-5 (F21)
            split_bounds: Rc::default(),
            pane_bounds: Rc::default(),
            // ## m4b-demofix-5 fix round 2 (N-1, N-3)
            tile_bounds: Rc::default(),
            in_view_pending: Rc::default(),
            predicted: None,
            // ## m4b-demofix-5 pre-merge (M-1)
            drag_press: None,
            // ## m4b-tabdrag-1
            strips: HashMap::new(),
            drop_fade: None,
            focus_moved: None,
            focus_frame: None,
            // ## m4b-demofix-11 (F30)
            keyboard_lost: None,
            state_path,
            saver: LatestWriter::new(write_state),
            save_task: None,
            _subscriptions: subscriptions,
        };
        let t = Theme::get(cx).tokens;
        let size = window.viewport_size();
        let bounds = TileBounds {
            window: (f32::from(size.width), f32::from(size.height)),
            top: t.spacing.titlebar_height,
            bottom: t.spacing.statusbar_height,
        };
        // ## m4-t24-live (named lines): the explorer's expanded rows (`explorer.expanded`).
        if let Some(explorer) = ws.restore(bounds, cx) {
            let map = crate::explorer::live::parse_saved(&explorer);
            crate::explorer::live::set_restored(map, cx);
        }
        // ## m4b-demofix-9 fix round 1 (I2): the restored focus is no move.
        ws.seen_focused = ws.panes.focused;
        // ## m4-t33d-fr1 (ruling R-T33d-5, named exception): a focused control that stops being
        // drawn hands the focus to its surface's primary, else to the active pane's default
        // (none while a layer is open: the layer's own home serves it).
        // ## m5-t00a (PF-15; T33d re-review r3): none while a *modal* layer is open. A
        // non-modal layer (a menu, a popover) neither traps the keyboard nor dims the pane, so
        // a lost control outside it (a toast's button, a status-bar segment) goes to the pane's
        // default as with no layer, instead of keeping a dead focus; a lost control inside the
        // layer still goes to the layer's own home first.
        let recovery = focus_home::recover_lost_focus(ws.focus.clone(), window, cx, |ws, _, _| {
            if !ws.layers.has_modal() {
                ws.pane_default()
            } else {
                None
            }
        });
        ws._subscriptions.push(recovery);
        // ## m4b-demofix-11 (PO demo F30): the keyboard never rests outside the workspace. A
        // focus that no frame draws any more goes home once the focus-home recovery (above,
        // registered first) left it lost; and a key that comes while it is lost still reaches
        // the workspace's keymap, so Cmd+Q and every Workspace chord answer from anywhere.
        ws._subscriptions
            .push(cx.on_focus_lost(window, |ws, window, cx| {
                ws.on_keyboard_lost(window, cx);
            }));
        let me = window.window_handle();
        let weak = cx.weak_entity();
        ws._subscriptions
            .push(cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() != me {
                    // ## m4b-keytrace (F30)
                    ktrace!(
                        "intercept: {} in another window (not the workspace's)",
                        key_trace::key(&event.keystroke)
                    );
                    return;
                }
                if let Some(ws) = weak.upgrade() {
                    // ## m4b-keytrace (F30)
                    if key_trace::on() && !event.keystroke.is_modifier_key() {
                        let w = ws.read(cx);
                        ktrace!(
                            "intercept: {} focus={} focused ctx={:?} layers={:?}",
                            key_trace::key(&event.keystroke),
                            match window.focused(cx) {
                                None => "none (lost)",
                                Some(_) if w.focus.contains_focused(window, cx) =>
                                    "in the workspace",
                                Some(_) => "not drawn in the workspace (lost)",
                            },
                            w.context_stack(window, cx).0,
                            w.layer_ids()
                        );
                    }
                    Self::route_lost_key(&ws, &event.keystroke, window, cx);
                }
            }));
        // The cached trees of app start, now that the expanded rows are known (R-M4-15).
        crate::explorer::live::start(cx);
        ws._subscriptions
            .push(
                cx.observe_global::<crate::explorer::live::ExpandedState>(|this, cx| {
                    this.layout_changed(cx);
                }),
            );
        ws
    }

    // ---- persistence -------------------------------------------------------------------------

    /// Restores `workspace.json` when it is readable and consistent; otherwise keeps one
    /// `Console 1`. A file that parses as JSON but does not describe a valid workspace is set
    /// aside (`*.corrupt-<ts>`) before anything overwrites it.
    // ## m4-t24-live (named lines): answers the file's `explorer` part (the expanded rows),
    // when the file was restored.
    // ## m4b-t01b-seams (named exception, R-M4b-29): `cx` is mutable, so a restored script tab
    // gets its handle (`scripts::tabs::intern`) before the state is checked.
    fn restore(&mut self, bounds: TileBounds, cx: &mut App) -> Option<serde_json::Value> {
        let path = self.state_path.as_ref()?;
        let value = workspace_state::load(path, WORKSPACE_STATE_VERSION)?;
        let explorer = value.get("explorer").cloned();
        // ## m4b-t01b-seams (R-M4b-29): script tabs are read from version 2 on; a tab of that
        // kind in an older file, or one whose binding does not parse, closes like a tab of a
        // kind nobody registered.
        let scripts = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|v| v >= SCRIPT_TABS_SINCE);
        let saved = serde_json::from_value::<SavedState>(value).map(|mut saved| {
            if scripts {
                // ## m4b-t14-tabs (named exception, T1b m2): one tab per (file, connection).
                let mut dedup = crate::scripts::restore::Dedup::default();
                for tab in &mut saved.tabs {
                    intern_script_tab(&mut tab.kind, cx);
                    if let SavedKind::Script { interned, .. } = &mut tab.kind
                        && let Some(id) = *interned
                        && !dedup.first(id)
                    {
                        *interned = None;
                    }
                }
            }
            saved
        });
        let registry = cx.try_global::<TabContentRegistry>();
        let restored = saved.map_err(|e| e.to_string()).and_then(|saved| {
            validate(
                saved,
                |name| registry.and_then(|r| r.kind_named(name)),
                bounds,
            )
            .map_err(str::to_string)
        });
        let restored = match restored {
            Ok(restored) => restored,
            Err(reason) => {
                tracing::warn!(path = %path.display(), %reason, "workspace: state set aside");
                let _ = fsio::quarantine(path, "corrupt", SystemTime::now());
                return None;
            }
        };
        for kind in restored.tabs.values() {
            self.note_context(*kind, cx);
        }
        self.next_tab = restored.next_tab;
        self.tiles = restored.tiles;
        self.panes = restored.panes;
        self.tabs = restored.tabs;
        explorer
    }

    // ## m4b-t01b-seams (named exception, R-M4b-29): `cx` reads a script tab's binding.
    fn saved_state(&self, cx: &App) -> SavedState {
        // ## m4-t01b-seams (ruling R-W0-1, named exception): DDL view tabs are not saved; the
        // saved panes leave them out as if they were closed.
        let mut panes = self.panes.clone();
        for (id, kind) in &self.tabs {
            // ## m4b-t01b-seams: a script tab whose handle names nothing (never in practice)
            // is left out the same way, so the saved panes name only saved tabs.
            let unsaved = match kind {
                TabKind::DdlView { .. } => true,
                TabKind::Script { script } => crate::scripts::tabs::spec(*script, cx).is_none(),
                _ => false,
            };
            if unsaved {
                let holders: Vec<PaneId> = panes
                    .panes
                    .iter()
                    .filter(|(_, p)| p.tabs.contains(id))
                    .map(|(pane, _)| *pane)
                    .collect();
                for pane in holders {
                    panes.close_tab(pane, *id);
                }
            }
        }
        SavedState {
            tiles: self.tiles,
            panes,
            tabs: self
                .tabs
                .iter()
                .filter_map(|(id, kind)| {
                    Some(SavedTab {
                        id: *id,
                        kind: match kind {
                            TabKind::Console { n, profile } => SavedKind::Console {
                                n: *n,
                                profile: profile.map(|p| p.to_string()),
                            },
                            TabKind::Registered(name) => SavedKind::Registered {
                                name: (*name).to_string(),
                            },
                            TabKind::DdlView { .. } => return None,
                            // ## m4b-t01b-seams (R-M4b-22): the binding itself, never a handle.
                            TabKind::Script { script } => {
                                let tab = crate::scripts::tabs::spec(*script, cx)?;
                                // ## m4b-t14-tabs fix round 1 (C2)
                                let file = crate::scripts::tabs::sqlite_file(*script, cx);
                                SavedKind::Script {
                                    library: Some(tab.library.to_string()),
                                    rel_path: Some(tab.rel.as_str().to_string()),
                                    profile: tab.profile.map(|p| p.to_string()),
                                    database: tab.database.map(|d| d.as_str().to_string()),
                                    sqlite_id: file.as_ref().and_then(|f| f.id_text()),
                                    sqlite_path: file.map(|f| f.path),
                                    interned: None,
                                }
                            }
                        },
                    })
                })
                .collect(),
        }
    }

    // ## m3a-t34-status-follows (fix round 1, C1; named exception)
    /// Mirrors the focused pane's active tab into [`ActiveTab`] when it changed.
    fn mirror_active_tab(&self, cx: &mut App) {
        let now = ActiveTab(self.active_tab());
        if cx.try_global::<ActiveTab>() != Some(&now) {
            cx.set_global(now);
        }
    }

    /// Repaints and saves the layout after `SAVE_DEBOUNCE`; a later change restarts the wait.
    fn layout_changed(&mut self, cx: &mut Context<Self>) {
        // ## m4b-demofix-9 fix round 1 (I2): one rule for every tab kind, in the workspace.
        let focused = self.panes.focused;
        if focused != self.seen_focused {
            self.seen_focused = focused;
            if !self.focus_by_user {
                self.keyboard_to = Some(focused);
            }
        }
        self.focus_by_user = false;
        // ## m4b-tabdrag-1 fix round 1 (M6): a tab drag follows the layout under it.
        self.sync_tab_drag();
        // ## m3a-t34-status-follows (fix round 1, C1)
        self.mirror_active_tab(cx);
        cx.notify();
        let Some(path) = self.state_path.clone() else {
            return;
        };
        let Ok(mut value) = serde_json::to_value(self.saved_state(cx)) else {
            return;
        };
        // ## m4-t24-live (named line): the explorer's expanded rows.
        crate::explorer::live::add_saved(&mut value, cx);
        self.save_task = Some(self.saver.submit((path, value), Some(SAVE_DEBOUNCE), cx));
    }

    /// The pane tree and tile layout that `workspace.json` persists.
    pub fn layout(&self) -> (PaneTree, TileLayout) {
        (self.panes.clone(), self.tiles)
    }

    // ---- tabs --------------------------------------------------------------------------------

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    // ## m4-t33d-fr1 (ruling R-T33d-5, named exception)
    /// The active pane's default focus as the last frame found it: its content's home primary
    /// (a console's editor, a DDL view's code area), else its first Tab stop.
    pub fn pane_default(&self) -> Option<FocusHandle> {
        self.pane_home.primary()
    }

    /// The focused pane's active tab.
    pub fn active_tab(&self) -> Option<TabId> {
        let pane = self.panes.panes.get(&self.panes.focused)?;
        pane.tabs.get(pane.active).copied()
    }

    pub fn active_tab_kind(&self) -> Option<TabKind> {
        self.active_tab().and_then(|t| self.tabs.get(&t).copied())
    }

    /// Writes a pending `workspace.json` now (before a restart; quit and close do it themselves).
    pub fn flush_layout(&self) {
        self.saver.flush();
    }

    /// The title of `tab` in the current language.
    pub fn tab_title(&self, tab: TabId, cx: &App) -> SharedString {
        self.tabs
            .get(&tab)
            .map(|kind| title_of(*kind, cx))
            .unwrap_or_default()
    }

    /// A new tab ID for `kind`; `None` once the ID space is used up (never in practice: restore
    /// rejects a state whose IDs leave no room).
    fn fresh_tab(&mut self, kind: TabKind) -> Option<TabId> {
        let id = TabId(self.next_tab);
        self.next_tab = self.next_tab.checked_add(1)?;
        self.tabs.insert(id, kind);
        Some(id)
    }

    /// The next console number: one more than the highest open console.
    fn next_console(&self) -> u32 {
        self.tabs
            .values()
            .filter_map(|k| match k {
                TabKind::Console { n, .. } => Some(*n),
                // ## m4-t01b-seams (ruling R-W0-1, named exception)
                // ## m4b-t01b-seams (named exception): a script tab has no console number.
                TabKind::Registered(_) | TabKind::DdlView { .. } | TabKind::Script { .. } => None,
            })
            .max()
            .map_or(1, |n| n.saturating_add(1))
    }

    /// Adds `tab` to the focused pane and activates it. With no pane left (every tab closed),
    /// the tree starts over with this tab.
    fn add_to_focused(&mut self, tab: TabId) {
        let focused = self.panes.focused;
        match self.panes.panes.get_mut(&focused) {
            Some(pane) => {
                pane.tabs.push(tab);
                pane.active = pane.tabs.len() - 1;
            }
            None => self.panes = PaneTree::new(tab),
        }
    }

    /// Opens `Console <n>` in the focused pane, bound to the `console_binding` hook's profile
    /// (R-M3-37; unbound without the hook).
    pub fn new_console_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let profile = hooks(cx).console_binding.and_then(|binding| binding(cx));
        self.open_console_tab(profile, window, cx);
    }

    // ## m3a-t01b-seams

    /// Opens `Console <n>` bound to `profile` in the focused pane, active; its tab.
    pub fn open_console_tab(
        &mut self,
        profile: Option<ProfileId>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let n = self.next_console();
        let tab = self.fresh_tab(TabKind::Console { n, profile })?;
        self.add_to_focused(tab);
        self.layout_changed(cx);
        Some(tab)
    }

    /// Binds console `tab` to `profile` (the first connect binds the focused unbound console,
    /// R-M3-37); saved with the layout. Nothing for a tab that is not a console.
    pub fn set_console_profile(
        &mut self,
        tab: TabId,
        profile: Option<ProfileId>,
        cx: &mut Context<Self>,
    ) {
        if let Some(TabKind::Console { profile: bound, .. }) = self.tabs.get_mut(&tab) {
            *bound = profile;
            self.layout_changed(cx);
        }
    }

    /// The kind of `tab`, if it is open.
    pub fn tab_kind(&self, tab: TabId) -> Option<TabKind> {
        self.tabs.get(&tab).copied()
    }

    /// Closes `tab` without asking the close guard (the guard calls it after its prompt).
    pub fn force_close_tab(&mut self, tab: TabId, cx: &mut Context<Self>) {
        let pane = self
            .panes
            .panes
            .iter()
            .find(|(_, p)| p.tabs.contains(&tab))
            .map(|(pane, _)| *pane);
        match pane {
            Some(pane) => self.close_tab(pane, tab, cx),
            None => {
                self.tabs.remove(&tab);
                self.tab_views.remove(&tab);
                self.layout_changed(cx);
            }
        }
    }

    /// `workspace.close_tab`: asks the tab close guard first, outside this view's update (the
    /// guard may open a prompt on the workspace); `Defer` leaves the closing to the guard.
    pub fn request_close_active_tab(ws: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
        let Some(tab) = ws.read(cx).active_tab() else {
            return;
        };
        if tab_close_decision(tab, window, cx) == CloseDecision::Proceed {
            ws.update(cx, |ws, cx| ws.force_close_tab(tab, cx));
        }
    }

    // ## m3a-f5-demo (DEMO-1)
    /// Makes `tab` its pane's active tab and focuses that pane; `false` when it is not open.
    pub fn focus_tab(&mut self, tab: TabId, cx: &mut Context<Self>) -> bool {
        let found = self
            .panes
            .panes
            .iter()
            .find_map(|(pane, p)| Some((*pane, p.tabs.iter().position(|t| *t == tab)?)));
        let Some((pane, idx)) = found else {
            return false;
        };
        self.panes.activate(pane, idx);
        self.layout_changed(cx);
        true
    }

    pub fn activate_next_tab(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.panes.next_tab();
        self.layout_changed(cx);
    }

    pub fn activate_prev_tab(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.panes.prev_tab();
        self.layout_changed(cx);
    }

    /// Splits the focused pane along `axis`; the new pane opens a new console and takes the
    /// focus.
    pub fn split_focused(&mut self, axis: Axis, _window: &mut Window, cx: &mut Context<Self>) {
        // ## m4b-demofix-5 (F22, R-DF-4): refused where a half would be under 120 px.
        // Fix round 1 (I-4): measured on the focused pane's size, or the size a split just
        // gave it (a second split before a frame); `SplitRoom` without either.
        let size = self.focused_size();
        let allowed = match size {
            Some((w, h)) => can_split(along(axis, w, h)),
            None => split_allowed(axis, cx),
        };
        if !allowed {
            // Fix round 1 (M-5): a refusal is told.
            split_refused_notice(cx);
            return;
        }
        let n = self.next_console();
        // ## m3a-t01b-seams: bound like a new console tab (R-M3-37).
        let profile = hooks(cx).console_binding.and_then(|binding| binding(cx));
        let Some(tab) = self.fresh_tab(TabKind::Console { n, profile }) else {
            return;
        };
        if self.panes.panes.contains_key(&self.panes.focused) {
            let new = self.panes.split(self.panes.focused, axis, tab);
            // ## m4b-demofix-5 fix round 1 (I-4): the new half's size, until a frame measures
            // it (`PaneTree::split` starts even; the second side is the rest less the seam).
            if let Some((w, h)) = size {
                let half = |e: f32| e - PANE_SEAM_PX - 0.5 * e;
                let (w, h) = match axis {
                    Axis::Horizontal => (half(w), h),
                    Axis::Vertical => (w, half(h)),
                };
                self.predicted = Some((new, w, h));
                SplitRoom::update(cx, |room| {
                    room.right = can_split(w);
                    room.down = can_split(h);
                });
            }
        } else {
            self.panes = PaneTree::new(tab);
        }
        self.layout_changed(cx);
    }

    // ## m4b-demofix-5 fix round 1 (I-4)
    /// The focused pane's size: what a split just gave it, else as the last frame laid it out.
    fn focused_size(&self) -> Option<(f32, f32)> {
        let focused = self.panes.focused;
        if let Some((id, w, h)) = self.predicted
            && id == focused
        {
            return Some((w, h));
        }
        let bounds = self.pane_bounds.borrow().get(&focused).copied()?;
        Some((f32::from(bounds.size.width), f32::from(bounds.size.height)))
    }

    /// Moves the focus to the next pane in reading order, wrapping around.
    // ## m4b-demofix-5 fix round 2 (N-1): past the panes the last frame drew outside the
    // editor tile (a window too small for every pane at 120 px clips them), which could not
    // keep the focus.
    pub fn focus_next_pane(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let leaves = self.panes.leaves();
        if let Some(at) = leaves.iter().position(|p| *p == self.panes.focused) {
            let n = leaves.len();
            let next = (1..=n)
                .map(|step| leaves[(at + step) % n])
                .find(|pane| self.pane_in_view(*pane))
                .unwrap_or(leaves[(at + 1) % n]);
            self.panes.focused = next;
            self.layout_changed(cx);
        }
    }

    // ## m4b-demofix-9 (PO demo F28)
    /// Makes `pane` the focused pane (the pane-scoped commands and chords act on it), when it
    /// is one and is not already.
    /// The user's own move (a press in `pane`, the keyboard focus entering it): the keyboard
    /// focus stays where it is.
    /// Whether the focus moved.
    fn focus_pane(&mut self, pane: PaneId, cx: &mut Context<Self>) -> bool {
        if self.panes.focused != pane && self.panes.panes.contains_key(&pane) {
            self.panes.focused = pane;
            self.focus_by_user = true;
            // Fix round 2 (I-A): the user's move wins over a keyboard move still on its way.
            self.keyboard_to = None;
            self.keyboard_wait.set(None);
            self.layout_changed(cx);
            return true;
        }
        false
    }

    // ## m4b-demofix-9 fix round 1 (I2)
    /// The keyboard focus entered `pane`: it becomes the focused pane, unless the keyboard is
    /// on its way to another pane (a command just focused it; the palette closing hands the
    /// focus back to where it was opened first).
    /// Whether the focused pane changed.
    fn focus_entered_pane(&mut self, pane: PaneId, cx: &mut Context<Self>) -> bool {
        let going = self.keyboard_to.or(self.keyboard_wait.get());
        if going.is_some_and(|to| to != pane) {
            return false;
        }
        self.focus_pane(pane, cx)
    }

    // ## m4b-demofix-9 fix round 1 (I1)
    /// After a press that focused `pane` (the press's own listeners done): when it left the
    /// keyboard focus outside the pane (a press on the tab strip, a scrollbar track, an empty body) and
    /// opened no layer, the keyboard goes to the pane's default.
    fn after_press(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.keyboard_in_layer(window, cx) || self.panes.focused != pane {
            return;
        }
        let Some((scope, _)) = self.pane_scopes.get(&pane) else {
            return;
        };
        if scope.contains_focused(window, cx) {
            return;
        }
        self.keyboard_to = Some(pane);
        cx.notify();
    }

    // ## m4b-demofix-9 fix round 2 (I-B)
    /// Whether the keyboard is in a layer: a modal one is open, or the focus is inside an open
    /// layer (a palette, a popover, a name field that has it).
    fn keyboard_in_layer(&self, window: &Window, cx: &App) -> bool {
        self.layers.has_modal()
            || (!self.layers.is_empty() && self.layers_scope.contains_focused(window, cx))
    }

    // ## m4b-demofix-9 (PO demo F28)
    /// `pane`'s focus scope, made on its first frame with the subscription that focuses the
    /// pane when the keyboard focus enters it. Closed panes' scopes go.
    fn pane_scope(
        &mut self,
        pane: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        let live = &self.panes.panes;
        self.pane_scopes.retain(|id, _| live.contains_key(id));
        if let Some((handle, _)) = self.pane_scopes.get(&pane) {
            return handle.clone();
        }
        let handle = cx.focus_handle();
        let entered = cx.on_focus_in(&handle, window, move |this, window, cx| {
            // ## m4b-refresh-fix: a focus listener runs while the window draws (a notify is
            // dropped): a pane that became the focused one asks for the next frame.
            if this.focus_entered_pane(pane, cx) {
                hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
            }
        });
        self.pane_scopes.insert(pane, (handle.clone(), entered));
        handle
    }

    // ## m4b-demofix-5 fix round 2 (N-1, N-3)
    /// Whether the last frame drew `pane` whole inside the editor tile (`true` before a frame
    /// measured it).
    fn pane_in_view(&self, pane: PaneId) -> bool {
        match (self.tile_bounds.get(), self.pane_bounds.borrow().get(&pane)) {
            (Some(tile), Some(at)) => within(tile, *at),
            _ => true,
        }
    }

    // ## m4b-demofix-5 (F22; fix round 2, N-2)
    /// The tiles as this window draws them: the saved ones (what the user dragged), with the
    /// panes' room where the window holds it (the explorer narrower, the editor tile taller).
    /// Never saved: a window grown back draws the user's sizes again.
    // ## m5-t00a (PF-1, ruling R-T22-3): a pane showing a Run-as-script strip at its taller
    // floor, in the drawn layout only.
    fn effective_tiles(&self, window: &Window, cx: &App) -> TileLayout {
        let t = Theme::get(cx).tokens;
        let (_, size) = content_size(window);
        let mut l = self.tiles;
        keep_pane_room(
            &mut l,
            &self.panes,
            size,
            t.spacing.titlebar_height,
            t.spacing.statusbar_height,
            &self.pane_floors(&self.panes, window, cx),
        );
        l
    }

    // ## m5-t00a (PF-1)
    /// The panes of `panes` whose active tab is a console showing a Run-as-script strip, when
    /// their taller floors fit the window. Fix round 1 (I1, R-DF-8): when they do not (stacked
    /// panes in a short window), no pane is raised: the layout is exactly what it is without a
    /// strip, so a sibling is never pushed out of the tile and the focus never moves because a
    /// run started.
    fn pane_floors(&self, panes: &PaneTree, window: &Window, cx: &App) -> PaneFloors {
        let strips = PaneFloors(
            panes
                .panes
                .iter()
                .filter(|(_, p)| {
                    p.tabs
                        .get(p.active)
                        .and_then(|tab| crate::console::Consoles::by_tab(cx, *tab))
                        .is_some_and(|c| crate::scripts::run_as_script::strip(c, cx).is_some())
                })
                .map(|(id, _)| *id)
                .collect(),
        );
        if strips.0.is_empty() {
            return strips;
        }
        let t = Theme::get(cx).tokens;
        let (_, (_, height)) = content_size(window);
        let max_tall =
            height - t.spacing.titlebar_height - t.spacing.statusbar_height - tiles::MIN_TILE_PX;
        let tall = panes
            .root
            .min_extent_by(Axis::Vertical, &|p, along| strips.at(p, along));
        if tall <= max_tall {
            strips
        } else {
            PaneFloors::default()
        }
    }

    // ## xtb-t2-toolbar
    /// Sets the explorer's width (tests and shots: a narrow explorer), never under the 120 px
    /// tile floor.
    #[cfg(any(feature = "test-support", feature = "shots"))]
    pub fn set_explorer_width(&mut self, width: f32, cx: &mut Context<Self>) {
        set_seam_size(
            &mut self.tiles,
            Seam::Explorer,
            width.max(crate::shell::tiles::MIN_TILE_PX),
        );
        self.layout_changed(cx);
    }

    // ## demofix-1 fix round 1 (m5): the editor / results seam from the keyboard (palette
    // commands "Results: larger" and "Results: smaller"), as a drag of the seam would move it.
    /// Moves the editor / results seam by `delta` px (positive: the results get smaller).
    pub fn move_results_seam(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        let t = Theme::get(cx).tokens;
        let inset = match chrome_kind(window) {
            ChromeKind::LinuxClient => window.client_inset().map_or(0.0, f32::from),
            _ => 0.0,
        };
        let size = window.viewport_size();
        let window_px = (
            f32::from(size.width) - 2.0 * inset,
            f32::from(size.height) - 2.0 * inset,
        );
        let top = t.spacing.titlebar_height;
        // ## m4b-demofix-5 fix round 2 (N-2): from the seam as drawn.
        let drawn = self.effective_tiles(window, cx).editor_h;
        let saved = self.tiles.editor_h;
        let y = top + drawn + delta;
        self.tiles.drag(
            Seam::Editor,
            point(px(0.0), px(y)),
            window_px,
            top,
            t.spacing.statusbar_height,
        );
        // ## m4b-demofix-5 (F22)
        keep_seam_room(
            &mut self.tiles,
            Seam::Editor,
            &self.panes,
            window_px,
            top,
            t.spacing.statusbar_height,
        );
        // ## m4b-demofix-5 pre-merge (M-2): a step the panes' room absorbs (the seam is drawn
        // where it was) writes nothing.
        // ## m5-t00a fix round 1 (m): also a step a Run-as-script strip's floor absorbs (the
        // seam is drawn where it was).
        if self.tiles.editor_h == drawn || self.effective_tiles(window, cx).editor_h == drawn {
            self.tiles.editor_h = saved;
            return;
        }
        self.layout_changed(cx);
    }

    // ## m4b-demofix-5 (F21): the focused pane's split from the keyboard, as a drag of its
    // divider would move it. Fix round 1 (I-5): one command per direction ("Pane: wider /
    // narrower / taller / shorter"), each on the nearest split on its axis, so every divider
    // is reached (the column divider of `(A over B) | (C over D)` too).
    /// Grows the focused pane by `delta` px (negative: shrinks it) at the seam of its nearest
    /// split on `axis` (growing: else the next one out), each side keeping 120 px. Nothing
    /// without such a split.
    pub fn resize_focused_pane(&mut self, axis: Axis, delta: f32, cx: &mut Context<Self>) {
        // ## m4b-demofix-9 fix round 1 (M3): growing falls back to the next split out on the
        // axis when the nearest one's other side is at the floor; the splits inside it keep the
        // pane's neighbours as they are, so the pane takes the step. Shrinking moves the nearest
        // divider only. Fix round 2 (M-3): what a split could not move (its other side reached
        // the floor part way) is carried out to the next one, so a step is whole where the
        // panes have the room.
        let chain = self.panes.splits_on(self.panes.focused, axis);
        // Each split's length on the axis and its first side's, as drawn; updated as it moves.
        let mut sizes: Vec<Option<(f32, f32)>> = {
            let bounds = self.split_bounds.borrow();
            chain
                .iter()
                .map(|(path, _)| {
                    bounds.get(path).map(|(b, first)| {
                        (f32::from(along(axis, b.size.width, b.size.height)), *first)
                    })
                })
                .collect()
        };
        let levels = if delta > 0.0 {
            chain.len()
        } else {
            chain.len().min(1)
        };
        let mut trial = self.panes.clone();
        let mut left = delta.abs();
        let mut changed = false;
        for i in 0..levels {
            if left < 0.5 {
                break;
            }
            let (path, second) = &chain[i];
            let Some((extent, first)) = sizes[i] else {
                break;
            };
            let step = left.copysign(delta);
            // Fix round 1 (M-1): from the seam as it is drawn, so a step always moves it.
            let at = if *second { first - step } else { first + step };
            if !trial.drag_split(path, extent, at) {
                continue;
            }
            let now = match trial.node_at(path) {
                Some(PaneNode::Split { ratio, .. }) => ratio * extent,
                _ => first,
            };
            let moved = (now - first).abs();
            sizes[i] = Some((extent, now));
            // The splits inside this one, between it and the pane, grow by what it moved and
            // keep the pane's neighbours: the pane takes it all.
            for k in 0..i {
                let (inner, inner_second) = &chain[k];
                let Some((e, f)) = sizes[k] else {
                    continue;
                };
                let at = if *inner_second { f } else { f + moved };
                trial.drag_split(inner, e + moved, at);
                sizes[k] = Some((e + moved, at));
            }
            left -= moved;
            changed = true;
        }
        if changed {
            self.panes = trial;
            self.layout_changed(cx);
        }
    }

    /// Ends a seam or divider drag (the button was released, or the window went inactive).
    fn end_drags(&mut self, cx: &mut Context<Self>) {
        // ## m4b-demofix-5 pre-merge (M-1)
        self.drag_press = None;
        // ## m4b-tabdrag-1: a tab drag ended this way is cancelled (its tab stays put); its
        // preview goes at once.
        self.drop_fade = None;
        match self.drag.take() {
            // ## m4b-tabdrag-1 fix round 1 (M7): a tab press or a cancelled tab drag changes
            // no layout (a drop saves through `drop_tab`).
            Some(Drag::Tab(_)) => cx.notify(),
            Some(_) => self.layout_changed(cx),
            None => {}
        }
    }

    // ## m4b-tabdrag-1 fix round 1 (M6)
    /// The layout changed: a tab drag reads its tab's place again; a drag whose tab closed ends.
    fn sync_tab_drag(&mut self) {
        let Some(Drag::Tab(drag)) = self.drag.as_mut() else {
            return;
        };
        let keep = if drag.live {
            // ## m4b-tabdrag-1 fix round 2 (I-A): the plan is laid out again once a frame
            // measured the new layout (`drag_watch`).
            drag.basis.clear();
            drag.sync(&self.panes)
        } else {
            match self.panes.find_tab(drag.tab) {
                Some((from, at)) => {
                    (drag.from, drag.from_index) = (from, at);
                    true
                }
                None => false,
            }
        };
        if !keep {
            self.drag = None;
            self.drag_press = None;
            self.drop_fade = None;
        }
    }

    // ## m4b-tabdrag-1 fix round 1 (M2)
    /// A split just gave `pane` (focused) this size: the split commands measure with it until
    /// a frame does, as after "Split right".
    fn predict(&mut self, pane: PaneId, w: f32, h: f32, cx: &mut Context<Self>) {
        self.predicted = Some((pane, w, h));
        SplitRoom::update(cx, |room| {
            room.right = can_split(w);
            room.down = can_split(h);
        });
    }

    // ## m4b-tabdrag-1 fix round 1 (I1); fix round 2 (m6)
    /// The editor tile (window coordinates) this window would draw for `panes`: the tile the
    /// last frame measured, moved and resized by what `panes` changes in the tiles (the
    /// explorer giving way, the tile growing for stacked panes, [`keep_pane_room`]).
    fn editor_area(&self, panes: &PaneTree, window: &Window, cx: &App) -> Bounds<Pixels> {
        let then = self.derived_editor_area(panes, window, cx);
        let Some(tile) = self.tile_bounds.get() else {
            return then;
        };
        let now = self.derived_editor_area(&self.panes, window, cx);
        let dx = then.origin.x - now.origin.x;
        Bounds {
            origin: point(tile.origin.x + dx, tile.origin.y),
            size: size(
                tile.size.width - dx,
                tile.size.height + (then.size.height - now.size.height),
            ),
        }
    }

    /// The editor tile for `panes` as the tiles derive it (the window's inset, the title bar,
    /// the explorer's width), before a frame measured it.
    fn derived_editor_area(&self, panes: &PaneTree, window: &Window, cx: &App) -> Bounds<Pixels> {
        let t = Theme::get(cx).tokens;
        let (inset, content) = content_size(window);
        let mut l = self.tiles;
        keep_pane_room(
            &mut l,
            panes,
            content,
            t.spacing.titlebar_height,
            t.spacing.statusbar_height,
            // ## m5-t00a (PF-1); fix round 1 (m): the floors of the tree laid out (a drop's).
            &self.pane_floors(panes, window, cx),
        );
        let left = if l.explorer_visible {
            l.explorer_w + PANE_SEAM_PX
        } else {
            0.0
        };
        Bounds {
            origin: point(px(inset + left), px(inset + t.spacing.titlebar_height)),
            size: size(px(content.0 - left), px(l.editor_h)),
        }
    }

    /// What a drop of `tab` on `target` (a centre or an edge) would lay out: the pane tree with
    /// the drop applied (a source pane left empty closes), laid out in the editor tile drawn for
    /// it. An edge is refused (R-DF-4) where the target pane, once the tab left it or its own
    /// pane closed, has no room for two halves of 120 px on the split's axis, or where the
    /// split would not fit the tile. `None` for a strip, or a drop the tree refuses.
    fn drop_plan(
        &self,
        tab: TabId,
        target: DropTarget,
        window: &Window,
        cx: &App,
    ) -> Option<(DropTarget, PreviewGeometry)> {
        let mut tree = self.panes.clone();
        let new = match target {
            DropTarget::Center { pane } => {
                // ## m4b-tabdrag-1 fix round 2 (I-A): the tab's own pane is no centre target.
                if tree.find_tab(tab).is_none_or(|(from, _)| from == pane)
                    || !tree.move_tab(tab, pane, usize::MAX)
                {
                    return None;
                }
                None
            }
            DropTarget::Edge { pane, edge, .. } => Some(tree.split_with_tab(tab, pane, edge)?),
            DropTarget::Strip { .. } => return None,
        };
        let area = self.editor_area(&tree, window, cx);
        let rects = tree.layout_rects(f32::from(area.size.width), f32::from(area.size.height));
        let rect = |p: PaneId| {
            rects.get(&p).map(|&(x, y, w, h)| Bounds {
                origin: area.origin + point(px(x), px(y)),
                size: size(px(w), px(h)),
            })
        };
        match (target, new) {
            (DropTarget::Edge { pane, edge, .. }, Some(new)) => {
                let (new, kept) = (rect(new)?, rect(pane)?);
                // The room the target pane has once the tab left (its own pane closing, if
                // that was its last tab): split, both halves must keep 120 px, as "Split
                // right / down" asks of the focused pane (R-DF-4). The layout after the drop
                // would otherwise hold the halves at the floor by squeezing other panes.
                let mut left = self.panes.clone();
                if let Some((from, _)) = left.find_tab(tab) {
                    left.close_tab(from, tab);
                }
                let room = self.editor_area(&left, window, cx);
                let room = left
                    .layout_rects(f32::from(room.size.width), f32::from(room.size.height))
                    .get(&pane)
                    .map(|&(_, _, w, h)| along(edge.axis(), w, h));
                let allowed = room.is_some_and(can_split)
                    && [new, kept].into_iter().all(|b| tab_drag::within(area, b));
                // ## m4b-tabdrag-1 fix round 3: a refused edge changes no layout, so it is drawn
                // on the hovered half of the target pane as it is drawn now (a refused split's
                // halves lie partly outside the tile, which clips the preview).
                if !allowed {
                    let drawn = self.pane_bounds.borrow().get(&pane).copied();
                    if let (Some(b), Some(tile)) = (drawn, self.tile_bounds.get()) {
                        let half = match edge {
                            DropEdge::Left => Bounds {
                                origin: b.origin,
                                size: size(b.size.width / 2.0, b.size.height),
                            },
                            DropEdge::Right => Bounds {
                                origin: point(b.origin.x + b.size.width / 2.0, b.origin.y),
                                size: size(b.size.width / 2.0, b.size.height),
                            },
                            DropEdge::Top => Bounds {
                                origin: b.origin,
                                size: size(b.size.width, b.size.height / 2.0),
                            },
                            DropEdge::Bottom => Bounds {
                                origin: point(b.origin.x, b.origin.y + b.size.height / 2.0),
                                size: size(b.size.width, b.size.height / 2.0),
                            },
                        };
                        return Some((
                            DropTarget::Edge {
                                pane,
                                edge,
                                allowed: false,
                            },
                            PreviewGeometry {
                                area: tile,
                                new: half,
                                kept: None,
                            },
                        ));
                    }
                }
                Some((
                    DropTarget::Edge {
                        pane,
                        edge,
                        allowed,
                    },
                    PreviewGeometry {
                        area,
                        new,
                        kept: Some(kept),
                    },
                ))
            }
            _ => Some((
                target,
                PreviewGeometry {
                    area,
                    new: rect(target.pane())?,
                    kept: None,
                },
            )),
        }
    }

    // ## m4b-tabdrag-1 (R-TD-1..R-TD-7)

    /// The button was released: a tab drag drops its tab on its target (none, or a refused
    /// edge: it stays put); every drag ends.
    /// ## m4b-tabdrag-1 fix round 2 (I-A): a centre or an edge is planned again on the layout
    /// as it is now (never a stale refusal).
    /// ## m4b-tabdrag-1 fix round 3: released while the plan is older than the layout drawn
    /// (the replan after a layout change has not run yet), the drag is hit tested again at the
    /// release, so it drops on what is under the pointer now.
    fn release_drags(&mut self, at: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let stale = self.live_tab_drag().is_some_and(|d| {
            d.basis.is_empty()
                || d.basis != layout_basis(&self.pane_bounds.borrow(), self.tile_bounds.get())
        });
        if stale {
            self.tab_drag_move(at, window, cx);
        }
        let drop = self
            .live_tab_drag()
            .and_then(|drag| Some((drag.tab, drag.target?)));
        if let Some((tab, target)) = drop {
            let plan = match target {
                DropTarget::Strip { .. } => Some((target, None)),
                _ => self
                    .drop_plan(tab, target, window, cx)
                    .map(|(target, g)| (target, Some(g.new))),
            };
            if let Some((target, at)) = plan {
                self.drop_tab(tab, target, at, window, cx);
            }
        }
        self.end_drags(cx);
    }

    /// Drops `tab` on `target`: it lands there active and its pane gets the focus; a pane it
    /// leaves empty closes. The tab keeps its view, so its editor, history, session,
    /// transaction and results move with it (R-TD-8).
    /// `at`: where the preview drew the pane the tab lands in (until a frame measures it).
    fn drop_tab(
        &mut self,
        tab: TabId,
        target: DropTarget,
        at: Option<Bounds<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let moved = match target {
            DropTarget::Strip { pane, index } => self.panes.move_tab(tab, pane, index),
            DropTarget::Center { pane } => self.panes.move_tab(tab, pane, usize::MAX),
            DropTarget::Edge {
                pane,
                edge,
                allowed: true,
            } => self.panes.split_with_tab(tab, pane, edge).is_some(),
            DropTarget::Edge { allowed: false, .. } => false,
        };
        if !moved {
            return;
        }
        // ## m4b-tabdrag-1 fix round 1 (I3): the keyboard follows the moved tab.
        self.focus_moved = Some((tab, window.focused(cx)));
        // ## m4b-tabdrag-1 fix round 1 (M2): the split commands measure the focused pane as
        // the drop lays it out, until a frame does.
        if let Some(at) = at
            && !matches!(target, DropTarget::Strip { .. })
        {
            let focused = self.panes.focused;
            self.predict(
                focused,
                f32::from(at.size.width),
                f32::from(at.size.height),
                cx,
            );
        }
        self.layout_changed(cx);
    }

    /// A left press on `tab` in `pane`'s strip at `at`: a drag starts once the pointer leaves
    /// the dead zone (a click without moving still just activates the tab).
    fn press_tab(&mut self, pane: PaneId, tab: TabId, at: Point<Pixels>) {
        let Some(index) = self
            .panes
            .panes
            .get(&pane)
            .and_then(|p| p.tabs.iter().position(|t| *t == tab))
        else {
            return;
        };
        // Its width (the gaps') and the pointer's offset from its left edge, as last drawn.
        let size = self
            .strips
            .get(&pane)
            .and_then(|g| {
                g.borrow()
                    .tabs
                    .iter()
                    .find(|(t, _)| *t == tab)
                    .map(|(_, b)| (f32::from(b.size.width), f32::from(at.x - b.left())))
            })
            .unwrap_or((120.0, 60.0));
        self.drag_press = Some(at);
        self.drag = Some(Drag::Tab(Box::new(TabDrag::new(
            tab, pane, index, size, at,
        ))));
    }

    /// The pointer moved while a tab is dragged: the drag follows it to its target.
    fn tab_drag_move(&mut self, at: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let Some(Drag::Tab(mut drag)) = self.drag.take() else {
            return;
        };
        if self.panes.find_tab(drag.tab).is_none() {
            // The tab closed under the drag.
            self.drop_fade = None;
            cx.notify();
            return;
        }
        if !drag.live {
            drag.go_live();
        }
        drag.pointer = at;
        let header = Theme::get(cx).tokens.spacing.panel_header_height;
        let strips: HashMap<PaneId, StripGeometry> = self
            .strips
            .iter()
            .map(|(p, g)| (*p, g.borrow().clone()))
            .collect();
        let tabs = |p: PaneId| self.panes.panes.get(&p).map_or(0, |p| p.tabs.len());
        let target = {
            let panes = self.pane_bounds.borrow();
            let layout = tab_drag::Layout {
                panes: &panes,
                tile: self.tile_bounds.get(),
                strips: &strips,
                header,
            };
            tab_drag::hit_test(&drag, at, &layout, tabs)
        };
        // ## m4b-tabdrag-1 fix round 1 (I1): a centre or an edge is laid out with the drop
        // applied (its preview, and an edge's 120 px refusal).
        let plan = target.and_then(|t| self.drop_plan(drag.tab, t, window, cx));
        let target = plan.map_or(target, |(t, _)| Some(t));
        // ## m4b-tabdrag-1 fix round 2 (I-A): the layout this plan was made on.
        drag.basis = layout_basis(&self.pane_bounds.borrow(), self.tile_bounds.get());
        if let Some(old) = drag.retarget(target, plan.map(|(_, g)| g), tabs) {
            self.drop_fade = Some(old);
            let seq = old.seq;
            let wait = tab_drag::preview_duration(Theme::get(cx));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.drop_fade.is_some_and(|p| p.seq == seq) {
                        ws.drop_fade = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.drag = Some(Drag::Tab(drag));
        cx.notify();
    }

    /// Esc while a tab is dragged: the drag ends and the tab stays where it was (R-TD-7).
    /// Whether a drag was cancelled.
    fn cancel_tab_drag(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.tab_drag_live() {
            return false;
        }
        self.end_drags(cx);
        true
    }

    /// The tab drag in progress (past its dead zone).
    fn live_tab_drag(&self) -> Option<&TabDrag> {
        match &self.drag {
            Some(Drag::Tab(drag)) if drag.live => Some(drag),
            _ => None,
        }
    }

    /// Whether a tab is being dragged (test seam too).
    pub fn tab_drag_live(&self) -> bool {
        self.live_tab_drag().is_some()
    }

    /// Where the dragged tab would land if released now (test seam).
    pub fn tab_drop_target(&self) -> Option<DropTarget> {
        self.live_tab_drag().and_then(|d| d.target)
    }

    /// Shots fixture: `tab` dragged and held over `target` (an edge's `allowed` as the drop's
    /// layout decides it), the pointer where that target is drawn. Whether `tab` is open (it
    /// must be drawn once already).
    #[cfg(any(feature = "shots", feature = "test-support"))]
    pub fn show_tab_drag(
        &mut self,
        tab: TabId,
        target: DropTarget,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((from, _)) = self.panes.find_tab(tab) else {
            return false;
        };
        let bounds = self.pane_bounds.borrow().get(&target.pane()).copied();
        let Some(bounds) = bounds else {
            return false;
        };
        let header = Theme::get(cx).tokens.spacing.panel_header_height;
        let (left, top) = (bounds.left(), bounds.top());
        let (w, h) = (bounds.size.width, bounds.size.height);
        let (target, at) = match target {
            DropTarget::Strip { pane, index } => {
                let x = self.strips.get(&pane).and_then(|g| {
                    let g = g.borrow();
                    let tabs: Vec<_> = g.tabs.iter().filter(|(t, _)| *t != tab).collect();
                    tabs.get(index)
                        .map(|(_, b)| b.left())
                        .or_else(|| tabs.last().map(|(_, b)| b.right()))
                });
                (
                    target,
                    point(x.unwrap_or(left) + px(24.0), top + px(header / 2.0)),
                )
            }
            DropTarget::Center { .. } => (target, bounds.center()),
            DropTarget::Edge { pane, edge, .. } => {
                let share = |f: f32, e: Pixels| e * f;
                let body = h - px(header);
                let mid = point(left + share(0.5, w), top + px(header) + share(0.5, body));
                let at = match edge {
                    DropEdge::Left => point(left + share(0.08, w), mid.y),
                    DropEdge::Right => point(left + share(0.92, w), mid.y),
                    DropEdge::Top => point(mid.x, top + px(header) + share(0.08, body)),
                    DropEdge::Bottom => point(mid.x, top + px(header) + share(0.92, body)),
                };
                (
                    DropTarget::Edge {
                        pane,
                        edge,
                        allowed: true,
                    },
                    at,
                )
            }
        };
        let plan = self.drop_plan(tab, target, window, cx);
        let target = plan.map_or(target, |(t, _)| t);
        let start = self
            .strips
            .get(&from)
            .and_then(|g| {
                g.borrow()
                    .tabs
                    .iter()
                    .find(|(t, _)| *t == tab)
                    .map(|(_, b)| b.center())
            })
            .unwrap_or(at);
        self.press_tab(from, tab, start);
        self.drag_press = None;
        let tabs = |p: PaneId| self.panes.panes.get(&p).map_or(0, |p| p.tabs.len());
        let Some(Drag::Tab(drag)) = self.drag.as_mut() else {
            return false;
        };
        drag.go_live();
        drag.pointer = at;
        drag.retarget(Some(target), plan.map(|(_, g)| g), tabs);
        drag.basis = layout_basis(&self.pane_bounds.borrow(), self.tile_bounds.get());
        cx.notify();
        true
    }

    /// The title `tab` shows, and its source (the `tab_decor` hook's, else the kind's).
    fn tab_label(&self, tab: TabId, cx: &App) -> (SharedString, TextSource) {
        let decor = hooks(cx)
            .tab_decor
            .as_ref()
            .map(|decor| decor(tab, cx))
            .unwrap_or_default();
        match decor.title {
            Some(title) => (title, decor.title_source),
            None => (self.tab_title(tab, cx), TextSource::Fluent),
        }
    }

    /// "Move tab left / right": the focused pane's active tab one place along its strip.
    pub fn move_active_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.panes.shift_active_tab(forward) {
            self.layout_changed(cx);
        }
    }

    /// "Move tab to next pane": the focused pane's active tab joins the next pane in reading
    /// order (the panes in view, as "Focus next pane" goes), appended and active, with the
    /// focus. A pane it leaves empty closes.
    pub fn move_tab_to_next_pane(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let leaves = self.panes.leaves();
        let Some(at) = leaves.iter().position(|p| *p == self.panes.focused) else {
            return;
        };
        let n = leaves.len();
        // ## m4b-tabdrag-1 fix round 1 (M1): a pane the editor tile clips is skipped.
        let Some(next) = (1..n)
            .map(|step| leaves[(at + step) % n])
            .find(|pane| self.pane_in_view(*pane))
        else {
            return;
        };
        if self.panes.move_tab(tab, next, usize::MAX) {
            // ## m4b-tabdrag-1 fix round 1 (I3)
            self.focus_moved = Some((tab, window.focused(cx)));
            self.layout_changed(cx);
        }
    }

    /// "Move tab to new split right / down": the focused pane's active tab into a new split
    /// of that pane, refused at the 120 px floor (a toast says so) and for its only tab.
    pub fn move_tab_to_split(&mut self, axis: Axis, window: &Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let focused = self.panes.focused;
        if self
            .panes
            .panes
            .get(&focused)
            .is_none_or(|p| p.tabs.len() < 2)
        {
            return;
        }
        let size = self.focused_size();
        let allowed = match size {
            Some((w, h)) => can_split(along(axis, w, h)),
            None => split_allowed(axis, cx),
        };
        if !allowed {
            split_refused_notice(cx);
            return;
        }
        let edge = along(axis, DropEdge::Right, DropEdge::Bottom);
        let Some(new) = self.panes.split_with_tab(tab, focused, edge) else {
            return;
        };
        // ## m4b-tabdrag-1 fix round 1 (M2): the new half's size, as `split_focused` predicts.
        if let Some((w, h)) = size {
            let half = |e: f32| e - PANE_SEAM_PX - 0.5 * e;
            let (w, h) = match axis {
                Axis::Horizontal => (half(w), h),
                Axis::Vertical => (w, half(h)),
            };
            self.predict(new, w, h, cx);
        }
        // ## m4b-tabdrag-1 fix round 1 (I3)
        self.focus_moved = Some((tab, window.focused(cx)));
        self.layout_changed(cx);
    }

    // ## m4b-demofix-5 fix round 2 (N-2): a shown explorer leaves the panes their room in the
    // tiles as drawn (`effective_tiles`).
    pub fn toggle_explorer(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.tiles.explorer_visible = !self.tiles.explorer_visible;
        self.layout_changed(cx);
    }

    // ## m3c-t38 (named exception): the record inspector's visibility (`TileLayout`, saved).
    /// Opens or closes the record inspector of the results tile (HV-GRID-12).
    pub fn set_inspector_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.tiles.inspector_visible != visible {
            self.tiles.inspector_visible = visible;
            self.layout_changed(cx);
        }
    }

    /// Activates the tab of registered `kind`, or opens one in the focused pane. A kind nobody
    /// registered opens a tab that shows an empty state.
    pub fn open_registered_tab(
        &mut self,
        kind: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self
            .tabs
            .iter()
            .find(|(_, k)| **k == TabKind::Registered(kind))
            .map(|(id, _)| *id);
        if let Some(tab) = existing {
            let found =
                self.panes.panes.iter().find_map(|(pane, p)| {
                    p.tabs.iter().position(|t| *t == tab).map(|i| (*pane, i))
                });
            if let Some((pane, idx)) = found {
                self.panes.activate(pane, idx);
            }
        } else {
            let Some(tab) = self.fresh_tab(TabKind::Registered(kind)) else {
                return;
            };
            self.note_context(TabKind::Registered(kind), cx);
            self.build_view(tab, window, cx);
            self.add_to_focused(tab);
        }
        self.layout_changed(cx);
    }

    // ## m4-t01b-seams (ruling R-W0-1, named exception)
    /// Activates the DDL view tab of `object` of `profile`, or opens one in the focused pane:
    /// one tab per object. Returns the tab (`None` only when the tab IDs are used up).
    pub fn open_ddl_view_tab(
        &mut self,
        profile: ProfileId,
        object: DdlObjectId,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let kind = TabKind::DdlView { profile, object };
        let existing = self
            .tabs
            .iter()
            .find(|(_, k)| **k == kind)
            .map(|(id, _)| *id);
        let tab = match existing {
            Some(tab) => {
                let found = self.panes.panes.iter().find_map(|(pane, p)| {
                    p.tabs.iter().position(|t| *t == tab).map(|i| (*pane, i))
                });
                if let Some((pane, idx)) = found {
                    self.panes.activate(pane, idx);
                }
                tab
            }
            None => {
                let tab = self.fresh_tab(kind)?;
                self.add_to_focused(tab);
                tab
            }
        };
        self.layout_changed(cx);
        Some(tab)
    }

    // ## m4b-t01b-seams (named lines, R-M4b-4, R-M4b-29)
    /// Activates the script tab of `script` (the same library, file, connection and database),
    /// or opens one in the focused pane: one tab per (file, connection). Returns the tab
    /// (`None` only when the tab IDs are used up). Task 14's `open_script` is its caller.
    pub fn open_script_tab(
        &mut self,
        script: crate::scripts::ScriptTabId,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let kind = TabKind::Script { script };
        let existing = self
            .tabs
            .iter()
            .find(|(_, k)| **k == kind)
            .map(|(id, _)| *id);
        let tab = match existing {
            Some(tab) => {
                let found = self.panes.panes.iter().find_map(|(pane, p)| {
                    p.tabs.iter().position(|t| *t == tab).map(|i| (*pane, i))
                });
                if let Some((pane, idx)) = found {
                    self.panes.activate(pane, idx);
                }
                tab
            }
            None => {
                let tab = self.fresh_tab(kind)?;
                self.add_to_focused(tab);
                tab
            }
        };
        self.layout_changed(cx);
        Some(tab)
    }

    /// The view of DDL view `tab` from `crate::ddl_view`, built once.
    fn ddl_view_view(
        &mut self,
        tab: TabId,
        profile: ProfileId,
        object: DdlObjectId,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        if let Some(view) = self.tab_views.get(&tab) {
            return Some(view.clone());
        }
        let view = crate::ddl_view::tab_view(profile, object, window, cx)?;
        self.tab_views.insert(tab, view.clone());
        Some(view)
    }

    /// Builds the view of a registered tab once.
    fn build_view(&mut self, tab: TabId, window: &mut Window, cx: &mut App) -> Option<AnyView> {
        if let Some(view) = self.tab_views.get(&tab) {
            return Some(view.clone());
        }
        let TabKind::Registered(kind) = *self.tabs.get(&tab)? else {
            return None;
        };
        let build = cx
            .try_global::<TabContentRegistry>()?
            .get(kind)?
            .build
            .clone();
        let view = build(window, cx);
        self.tab_views.insert(tab, view.clone());
        Some(view)
    }

    fn activate_tab(&mut self, pane: PaneId, tab: TabId, cx: &mut Context<Self>) {
        if let Some(idx) = self
            .panes
            .panes
            .get(&pane)
            .and_then(|p| p.tabs.iter().position(|t| *t == tab))
        {
            // ## m3c-t41-chrome (named exception; ledger 331): a click on the tab that is
            // already active says "this one" again: the status bar and the capsule follow its
            // console again after an explorer pick (`ActiveTab` observers re-run).
            let again = self.active_tab() == Some(tab);
            let before = (
                self.panes.focused,
                self.panes.panes.get(&pane).map(|p| p.active),
            );
            self.panes.activate(pane, idx);
            // ## m4b-tabdrag-1 fix round 1 (M7): a click that changed nothing saves nothing.
            if before == (self.panes.focused, Some(idx)) {
                self.mirror_active_tab(cx);
                cx.notify();
            } else {
                self.layout_changed(cx);
            }
            if again {
                cx.set_global(ActiveTab(Some(tab)));
            }
        }
    }

    fn close_tab(&mut self, pane: PaneId, tab: TabId, cx: &mut Context<Self>) {
        self.panes.close_tab(pane, tab);
        self.tabs.remove(&tab);
        self.tab_views.remove(&tab);
        self.layout_changed(cx);
    }

    // ---- layers ------------------------------------------------------------------------------

    /// Pushes `layer` on top. Without its own `restore_focus` it records the focused element, so
    /// popping it gives the focus back.
    pub fn push_layer(&mut self, layer: Layer, window: &mut Window, cx: &mut Context<Self>) {
        self.push_layer_with(layer, None, window, cx);
    }

    fn push_layer_with(
        &mut self,
        mut layer: Layer,
        subscription: Option<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if layer.restore_focus.is_none() {
            layer.restore_focus = window.focused(cx);
        }
        // ## m4b-tabdrag-1 fix round 1 (I2): nothing drops under a modal layer (P47): a drag in
        // progress is cancelled. Fix round 2 (m1): any layer ends a tab drag (a palette, a
        // popup menu).
        match &self.drag {
            Some(Drag::Tab(_)) => self.end_drags(cx),
            Some(_) if layer.modal => self.end_drags(cx),
            _ => {}
        }
        let first_modal = layer.modal && !self.layers.has_modal();
        self.layers.push(layer, subscription);
        if first_modal {
            rebuild_menus_later(cx);
        }
        cx.notify();
    }

    /// Removes the topmost layer, gives the focus back and returns the layer's ID.
    pub fn pop_layer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<&'static str> {
        let layer = self.layers.pop()?;
        Some(self.closed(layer, window, cx))
    }

    /// Removes the layer showing `view` (wherever it is in the stack) and gives the focus back
    /// (`pub` since m2a-t17: a custom modal layer closes itself by its view).
    pub fn remove_layer(&mut self, view: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        // ## m3b-t21-confirm (named exception): a layer removed from under another (a prompt
        // that closed on its own timer or session event under another modal) leaves the focus
        // on the top layer; only the top layer gives the focus back.
        match self.layers.remove_view_in_stack(view) {
            Some((layer, true)) => {
                self.closed(layer, window, cx);
            }
            Some((layer, false)) => {
                if layer.modal && !self.layers.has_modal() {
                    rebuild_menus_later(cx);
                }
                cx.notify();
            }
            None => {}
        }
    }

    fn closed(
        &mut self,
        layer: Layer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> &'static str {
        match &layer.restore_focus {
            Some(handle) => window.focus(handle, cx),
            None => window.focus(&self.focus, cx),
        }
        if layer.modal && !self.layers.has_modal() {
            rebuild_menus_later(cx);
        }
        cx.notify();
        layer.id
    }

    /// The layer IDs, bottom to top.
    pub fn layer_ids(&self) -> Vec<&'static str> {
        self.layers.ids()
    }

    /// Opens a modal dialog as layer `dialog` (context `Dialog`); it closes on any of its events
    /// (a button or Escape). Subscribe to the returned dialog for which button was pressed.
    pub fn open_dialog(
        &mut self,
        spec: DialogSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Dialog> {
        let restore = window.focused(cx);
        let dialog = Dialog::new(spec, window, cx);
        let view = dialog.entity_id();
        let subscription = cx.subscribe_in(
            &dialog,
            window,
            move |this, dialog, _: &DialogEvent, window, cx| {
                // Removing the layer drops the last strong handle; keep the dialog alive until
                // this event has reached every subscriber (a caller's included).
                let keep = dialog.clone();
                this.remove_layer(view, window, cx);
                cx.defer(move |_| drop(keep));
            },
        );
        let layer = Layer {
            id: "dialog",
            context: DIALOG_CONTEXT,
            view: dialog.clone().into(),
            restore_focus: restore,
            modal: true,
        };
        self.push_layer_with(layer, Some(subscription), window, cx);
        dialog
    }

    /// Opens a popup menu at `anchor` as layer `menu` (context `Menu`). The chosen item's action
    /// runs through `ActionRegistry::run` after the menu closes.
    pub fn open_popup_menu(
        &mut self,
        anchor: Point<Pixels>,
        items: Vec<MenuItemSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<PopupMenu> {
        let restore = window.focused(cx);
        // ## m4b-demofix-4 (F18 fix round 1, I2): the menu takes the focus, and the focus it
        // gives back lands only with the next frame, after the chosen row ran: an editor (or
        // find field) row runs for what had the focus when the menu opened.
        let target = crate::console::commands::CommandTarget::capture(cx);
        let menu = PopupMenu::new(anchor, items, window, cx);
        let view = menu.entity_id();
        let subscription = cx.subscribe_in(
            &menu,
            window,
            move |this, menu, event: &PopupMenuEvent, window, cx| {
                // As in `open_dialog`: the caller's subscription still gets this event.
                let keep = menu.clone();
                this.remove_layer(view, window, cx);
                cx.defer(move |_| drop(keep));
                if let PopupMenuEvent::Chosen(action) = event {
                    let action = action.clone();
                    // ## m4b-demofix-4 (F18 fix round 1, I2)
                    let target = target.clone();
                    // Runs once this update is done, so an action may update the workspace.
                    window.defer(cx, move |window, cx| {
                        crate::console::commands::with_command_target(Some(&target), || {
                            ActionRegistry::run(&action, window, cx)
                        });
                    });
                }
            },
        );
        let layer = Layer {
            id: "menu",
            context: MENU_CONTEXT,
            view: menu.clone().into(),
            restore_focus: restore,
            modal: false,
        };
        self.push_layer_with(layer, Some(subscription), window, cx);
        menu
    }

    /// Opens `view` as a non-modal layer `id` (context `Popover`) with its top-left at `anchor`
    /// (window coordinates); a press outside it closes it.
    pub fn open_anchored(
        &mut self,
        id: &'static str,
        anchor: Point<Pixels>,
        view: AnyView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let restore = window.focused(cx);
        let host = cx.new(|_| AnchoredHost {
            anchor,
            view,
            // ## m4b-demofix-7 (F23, R-DF-8)
            hold: hacivat_ui::settle::AnchorHold::new(),
        });
        let host_id = host.entity_id();
        let subscription = cx.subscribe_in(
            &host,
            window,
            move |this, host, _: &AnchorDismissed, window, cx| {
                // As in `open_dialog`: the host lives until this event reached every subscriber.
                let keep = host.clone();
                this.remove_layer(host_id, window, cx);
                cx.defer(move |_| drop(keep));
            },
        );
        let layer = Layer {
            id,
            context: POPOVER_CONTEXT,
            view: host.into(),
            restore_focus: restore,
            modal: false,
        };
        self.push_layer_with(layer, Some(subscription), window, cx);
    }

    // ## m4b-demofix-7 fix round 1 (I1, R-DF-8)
    /// Settles the top modal layer, as its first key does (the shots harness reaches a settled
    /// dialog this way).
    pub fn settle_top_layer(&self) {
        self.layers.settle_top();
    }

    /// The top layer's context while a modal layer is open: the only context whose bindings
    /// resolve then, besides `app.quit` (P47).
    pub fn modal_context(&self) -> Option<&'static str> {
        self.layers.modal_context()
    }

    /// The active key contexts, innermost last: `Workspace`, the active tab's context, each
    /// layer's context from the bottom up, then each registered focus context whose handle is
    /// focused (`register_focus_context`).
    pub fn context_stack(&self, window: &Window, cx: &App) -> ContextStack {
        let mut stack = self.root_context_stack();
        stack.0.extend(focused_contexts(window, cx));
        stack
    }

    // ## m4b-demofix-11 (F30)
    /// The context stack without the focused contexts: a key the focus cannot route (the
    /// focused handle, if any, is drawn nowhere) resolves against it.
    fn root_context_stack(&self) -> ContextStack {
        let mut stack = vec![WORKSPACE_CONTEXT];
        stack.extend(self.active_tab_kind().and_then(|k| self.tab_context(k)));
        stack.extend(self.layers.contexts());
        ContextStack(stack)
    }

    fn tab_context(&self, kind: TabKind) -> Option<&'static str> {
        match kind {
            TabKind::Console { .. } => Some(CONSOLE_CONTEXT),
            TabKind::Registered(name) => self.kind_contexts.get(name).copied(),
            // ## m4-t01b-seams (ruling R-W0-1, named exception)
            TabKind::DdlView { .. } => Some(crate::ddl_view::DDL_VIEW_CONTEXT),
            // ## m4b-t01b-seams (named exception, R-M4b-37)
            TabKind::Script { .. } => Some(crate::scripts::SCRIPT_TAB_CONTEXT),
        }
    }

    /// Remembers the key context of registered `kind` (the context stack has no `App`).
    fn note_context(&mut self, kind: TabKind, cx: &App) {
        if let (TabKind::Registered(name), Some(context)) = (kind, context_of(kind, cx)) {
            self.kind_contexts.insert(name, context);
        }
    }

    // ---- capsule -----------------------------------------------------------------------------

    /// What the title-bar capsule shows, in the current language: the demo connection, else
    /// the `capsule` hook's model, else the M1 placeholder.
    pub fn capsule_model(&self, cx: &App) -> CapsuleModel {
        match &self.capsule {
            None => hooks(cx)
                .capsule
                .and_then(|model| model(cx))
                .unwrap_or_else(|| CapsuleModel::Placeholder {
                    label: tr(cx, ids::hv::CAPSULE_NO_CONNECTION, NoArgs),
                }),
            Some(demo) => CapsuleModel::Connection {
                env: EnvKind::Production,
                env_label: tr(cx, ids::hv::CAPSULE_ENV_PRODUCTION, NoArgs),
                name: demo.name.clone(),
                engine: demo.engine.clone(),
                access: tr(cx, ids::hv::CAPSULE_ACCESS_READ_ONLY, NoArgs),
                read_only: true,
                path: tr(cx, ids::hv::CAPSULE_PATH_DIRECT, NoArgs),
                direct: true,
                latency: None,
                unencrypted: None,
                unsupported: None,
            },
        }
    }
}

/// Emitted by an [`AnchoredHost`] when a press lands outside its view.
struct AnchorDismissed;

// ## m3a-t34-status-follows (fix round 1, C1; named exception)
/// The focused pane's active tab, mirrored for code that cannot read the workspace: the
/// status bar and the capsule are built while the workspace renders (Task 34 follows the
/// console of this tab). Set by `layout_changed` and at the start of every render.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActiveTab(pub Option<TabId>);

impl Global for ActiveTab {}

// ## m4b-demofix-5 (F21, F22, R-DF-4)
/// What the focused pane allows, for the commands' enabled checks (which read only the app):
/// `right` and `down` whether "Split right" and "Split down" leave both halves 120 px (as the
/// last frame laid the pane out, or as a split just made it), `in_row` / `in_column` whether a
/// split side by side / stacked holds it ("Pane: wider / narrower", "Pane: taller / shorter";
/// fix round 1, I-5). Without a frame yet, the splits are allowed.
// ## m4b-tabdrag-1: `tab_left` / `tab_right` whether the focused pane's active tab has a tab
// on that side ("Move tab left / right"), `other_pane` whether another pane is there ("Move tab
// to next pane"), `spare_tab` whether the focused pane has a tab besides its active one ("Move
// tab to new split right / down", with `right` / `down`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitRoom {
    pub right: bool,
    pub down: bool,
    pub in_row: bool,
    pub in_column: bool,
    pub tab_left: bool,
    pub tab_right: bool,
    pub other_pane: bool,
    pub spare_tab: bool,
}

impl Default for SplitRoom {
    fn default() -> Self {
        Self {
            right: true,
            down: true,
            in_row: false,
            in_column: false,
            tab_left: false,
            tab_right: false,
            other_pane: false,
            spare_tab: false,
        }
    }
}

impl Global for SplitRoom {}

impl SplitRoom {
    /// The room now.
    pub fn get(cx: &App) -> SplitRoom {
        cx.try_global::<SplitRoom>().copied().unwrap_or_default()
    }

    /// Changes the room; the macOS menus, which grey the split commands, follow a change of
    /// `right` or `down` once this update is done.
    fn update(cx: &mut App, f: impl FnOnce(&mut SplitRoom)) {
        let before = SplitRoom::get(cx);
        let mut now = before;
        f(&mut now);
        if now == before {
            return;
        }
        cx.set_global(now);
        // ## m4b-tabdrag-1: the Window menu's tab moves follow too.
        let menu = |r: &SplitRoom| {
            (
                r.right,
                r.down,
                r.tab_left,
                r.tab_right,
                r.other_pane,
                r.spare_tab,
            )
        };
        if menu(&now) != menu(&before) {
            rebuild_menus_later(cx);
        }
    }
}

/// Whether "Split right" (`Horizontal`) or "Split down" (`Vertical`) may run now (R-DF-4).
pub fn split_allowed(axis: Axis, cx: &App) -> bool {
    let room = SplitRoom::get(cx);
    match axis {
        Axis::Horizontal => room.right,
        Axis::Vertical => room.down,
    }
}

// ## m4b-demofix-5 (F22; fix round 1, I-2, I-3): a free function, so the load repair uses it.
/// After the tiles changed in a window `window` px large (the tiles `top` px down and `bottom`
/// px above its bottom edge): the explorer leaves the centre column room for the panes side by
/// side, and the editor tile keeps room for the panes stacked, where the window holds them
/// (else the view clips what does not fit).
// ## m5-t00a (PF-1, ruling R-T22-3): `floors`, each pane's own floor (a pane showing a
// Run-as-script strip is taller, [`PaneFloors`]).
fn keep_pane_room(
    tiles: &mut TileLayout,
    panes: &PaneTree,
    window: (f32, f32),
    top: f32,
    bottom: f32,
    floors: &PaneFloors,
) {
    let floor = |pane: PaneId, along: Axis| floors.at(pane, along);
    let wide = panes.root.min_extent_by(Axis::Horizontal, &floor);
    let tall = panes.root.min_extent_by(Axis::Vertical, &floor);
    if tiles.explorer_visible {
        let max = window.0 - PANE_SEAM_PX - wide;
        if max >= tiles::MIN_TILE_PX && tiles.explorer_w > max {
            tiles.explorer_w = max;
        }
    }
    let max_tall = window.1 - top - bottom - tiles::MIN_TILE_PX;
    if tall <= max_tall && tiles.editor_h < tall {
        tiles.editor_h = tall;
    }
}

// ## m4b-demofix-5 fix round 2 (N-2)
/// [`keep_pane_room`] for a drag of `seam` alone: only the dragged size takes the panes' room
/// (it is saved, as every drag is); the other sizes stay as the user left them.
fn keep_seam_room(
    tiles: &mut TileLayout,
    seam: Seam,
    panes: &PaneTree,
    window: (f32, f32),
    top: f32,
    bottom: f32,
) {
    let mut room = *tiles;
    // ## m5-t00a (PF-1): a drag saves only the plain floors; a strip's taller floor is the
    // drawn layout's alone (`effective_tiles`), so the user's size comes back with the strip.
    keep_pane_room(
        &mut room,
        panes,
        window,
        top,
        bottom,
        &PaneFloors::default(),
    );
    match seam {
        Seam::Explorer => tiles.explorer_w = room.explorer_w,
        Seam::Editor => tiles.editor_h = room.editor_h,
        Seam::Connection => {}
    }
}

/// The tiles of a restored layout as a window of `bounds` draws them ([`keep_pane_room`] on a
/// copy; the saved sizes are kept).
fn room_for_panes(tiles: TileLayout, panes: &PaneTree, bounds: TileBounds) -> TileLayout {
    let mut l = tiles;
    keep_pane_room(
        &mut l,
        panes,
        bounds.window,
        bounds.top,
        bounds.bottom,
        &PaneFloors::default(),
    );
    l
}

// ## m5-t00a (PF-1; T22-pre review ρ1, ρ2; ruling R-T22-3)
/// How tall a pane is at least while its active console shows a Run-as-script strip: its tab
/// strip, then a console tile that holds the toolbar, the strip with Stop, the most severe
/// notice's title and button row, a focused button of another notice, the T2 banner's title
/// and the code's two lines together (at the plain 120 px floor a focused notice button pushed
/// the strip's Stop out of the tile, or could not be drawn at all).
pub const STRIP_PANE_FLOOR_PX: f32 = 240.0;

// ## m5-t00a (PF-1)
/// The panes whose floor is raised this frame: those whose active console shows a
/// Run-as-script strip. Every other pane keeps [`hacivat_ui::panes::MIN_PANE_PX`].
#[derive(Debug, Clone, Default)]
struct PaneFloors(Vec<PaneId>);

impl PaneFloors {
    /// The floor of `pane` along `along`: [`STRIP_PANE_FLOOR_PX`] in height while it shows a
    /// strip.
    fn at(&self, pane: PaneId, along: Axis) -> f32 {
        if along == Axis::Vertical && self.0.contains(&pane) {
            STRIP_PANE_FLOOR_PX
        } else {
            hacivat_ui::panes::MIN_PANE_PX
        }
    }
}

// ## m4b-demofix-5 pre-merge (M-2)
/// The size tile `seam` sets.
fn seam_size(tiles: &TileLayout, seam: Seam) -> f32 {
    match seam {
        Seam::Explorer => tiles.explorer_w,
        Seam::Connection => tiles.conn_panel_h,
        Seam::Editor => tiles.editor_h,
    }
}

fn set_seam_size(tiles: &mut TileLayout, seam: Seam, size: f32) {
    match seam {
        Seam::Explorer => tiles.explorer_w = size,
        Seam::Connection => tiles.conn_panel_h = size,
        Seam::Editor => tiles.editor_h = size,
    }
}

// ## m4b-tabdrag-1 fix round 2 (I-A)
/// The panes' and the editor tile's bounds as one value, to tell whether the layout moved.
fn layout_basis(panes: &HashMap<PaneId, Bounds<Pixels>>, tile: Option<Bounds<Pixels>>) -> Vec<f32> {
    let mut ids: Vec<&PaneId> = panes.keys().collect();
    ids.sort();
    let rect = |b: &Bounds<Pixels>| {
        [
            f32::from(b.origin.x),
            f32::from(b.origin.y),
            f32::from(b.size.width),
            f32::from(b.size.height),
        ]
    };
    let mut out: Vec<f32> = ids
        .into_iter()
        .flat_map(|id| std::iter::once(id.0 as f32).chain(rect(&panes[id])))
        .collect();
    if let Some(tile) = tile {
        out.extend(rect(&tile));
    }
    out
}

// ## m4b-demofix-5 fix round 1 (I-1, I-3)
/// The Linux client-decoration inset and the window's content size inside it (logical px).
fn content_size(window: &Window) -> (f32, (f32, f32)) {
    let inset = match chrome_kind(window) {
        ChromeKind::LinuxClient => window.client_inset().map_or(0.0, f32::from),
        _ => 0.0,
    };
    let size = window.viewport_size();
    (
        inset,
        (
            f32::from(size.width) - 2.0 * inset,
            f32::from(size.height) - 2.0 * inset,
        ),
    )
}

// ## m4b-demofix-5 fix round 1 (M-5)
/// Says a split was refused at the 120 px floor (a toast).
pub fn split_refused_notice(cx: &mut App) {
    ToastQueue::push(
        cx,
        Toast::new(
            ToastKind::Info,
            Rc::new(|cx: &App| tr(cx, ids::hv::PANE_SPLIT_NO_ROOM, NoArgs)),
        ),
    );
}

// ## m4b-demofix-5 fix round 1 (I-1, M-3, M-4)
/// A seam or divider being dragged.
#[derive(Debug, Clone, PartialEq)]
enum Drag {
    /// A tile seam; `grab` is the pointer's offset from the seam at the press, on its axis.
    /// ## m4b-demofix-5 pre-merge (M-2): `saved` is the seam's saved size at the press and
    /// `drawn` its drawn size then; a drag back to `drawn` keeps `saved` (nothing moved).
    Tile {
        seam: Seam,
        grab: f32,
        saved: f32,
        drawn: f32,
    },
    /// The divider of the split at `path`, named by its first pane and axis (a drag whose split
    /// is no longer there ends); `grab` as for a tile seam.
    Pane {
        path: Vec<bool>,
        first: PaneId,
        axis: Axis,
        grab: f32,
    },
    // ## m4b-tabdrag-1: a tab pressed, and dragged once the pointer leaves the dead zone.
    Tab(Box<TabDrag>),
}

// ## m4b-demofix-5 pre-merge (M-1)
/// How far the pointer moves from a seam's or divider's press before the drag moves anything.
const DRAG_DEAD_ZONE_PX: f32 = 3.0;

/// `horizontal` for a split side by side, `vertical` for one stacked.
fn along<T>(axis: Axis, horizontal: T, vertical: T) -> T {
    match axis {
        Axis::Horizontal => horizontal,
        Axis::Vertical => vertical,
    }
}

// ## m4b-demofix-5 fix round 1 (M-4)
/// The pointer at `position` (window coordinates, `inset` inside the client decoration) on
/// `seam`'s axis, as `TileLayout::drag` reads it.
fn tile_axis_value(seam: Seam, position: Point<Pixels>, inset: f32) -> f32 {
    match seam {
        Seam::Explorer => f32::from(position.x) - inset,
        Seam::Connection | Seam::Editor => f32::from(position.y) - inset,
    }
}

/// The name of the split at `path` in debug selectors and hover groups: `pane-root`, else
/// `pane-` and a `0` (first side) or `1` (second) per step from the root.
pub fn split_seam_name(path: &[bool]) -> String {
    if path.is_empty() {
        return "pane-root".to_string();
    }
    let steps: String = path.iter().map(|&b| if b { '1' } else { '0' }).collect();
    format!("pane-{steps}")
}

/// Places a popover view at its anchor and reports a press outside it (`open_anchored`).
struct AnchoredHost {
    anchor: Point<Pixels>,
    view: AnyView,
    // ## m4b-demofix-7 (F23, R-DF-8)
    /// The place the window's snapping chose on the first frame, kept while it is open: content
    /// that grows (a value viewer's next cell, a longer sentence) never moves the popover up;
    /// it is cut at the window's bottom instead. A window resize places it again.
    hold: hacivat_ui::settle::AnchorHold,
}

impl EventEmitter<AnchorDismissed> for AnchoredHost {}

impl Render for AnchoredHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = div()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(AnchorDismissed)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // ## m4b-demofix-9 fix round 1 (C1): nothing under the popover sees the pointer
            // (a pane's press listener, the hover of what is under it).
            .occlude()
            .child(self.view.clone());
        div().size_full().child(
            anchored()
                .position(self.hold.position(self.anchor, window))
                .snap_to_window()
                .child(self.hold.place(surface, window)),
        )
    }
}

// ## m5-t00a fix round 1 (I3; PF-16, T33b review item 10)
/// One surface's Tab route: told a Tab step (`forward`, or Shift-Tab) that GPUI just took from
/// `before` (the drawn order), it may move the focus on to where its own order goes, and says
/// whether it did. `None`: the surface is gone (the route is dropped).
pub type TabRoute = Rc<dyn Fn(Option<&FocusHandle>, bool, &mut Window, &mut App) -> Option<bool>>;

/// The surfaces whose Tab order differs from their drawn order (the DDL view: its notice's
/// button comes before the options strip drawn above it). GPUI's tab groups cannot express it:
/// a group's stops sort after every stop outside it at the same depth, whatever the paint
/// order, which would move the whole view after the status bar.
#[derive(Default, Clone)]
pub struct TabRoutes(Vec<TabRoute>);

impl Global for TabRoutes {}

/// Adds a Tab route (a surface calls it once, at creation).
pub fn add_tab_route(cx: &mut App, route: TabRoute) {
    cx.default_global::<TabRoutes>().0.push(route);
}

/// Hands the Tab step GPUI just took from `before` to the routes; the first that moves the
/// focus ends it. Routes of surfaces that are gone are dropped.
fn route_tab(before: Option<&FocusHandle>, forward: bool, window: &mut Window, cx: &mut App) {
    let Some(routes) = cx.try_global::<TabRoutes>().cloned() else {
        return;
    };
    let mut gone = false;
    for route in &routes.0 {
        match route(before, forward, window, cx) {
            Some(true) => break,
            Some(false) => {}
            None => gone = true,
        }
    }
    if gone {
        // Each route answers `None` from then on: drop those, keep the live ones, those added
        // during the walk included (fix round 2: the current list, not the one walked).
        let current = cx.default_global::<TabRoutes>().0.clone();
        let live: Vec<TabRoute> = current
            .into_iter()
            .filter(|r| r(None, true, window, cx).is_some())
            .collect();
        cx.set_global(TabRoutes(live));
    }
}

/// The menus follow the first modal layer opening and the last one closing (P47: their items
/// turn inert, all but Quit). Rebuilt once this update is done, when the workspace is readable.
fn rebuild_menus_later(cx: &mut App) {
    cx.defer(crate::menus::rebuild);
}

/// Writes `workspace.json`; a failure keeps the previous file and the next change tries again.
fn write_state((path, value): &(PathBuf, serde_json::Value)) {
    if let Err(err) = workspace_state::save(path, WORKSPACE_STATE_VERSION, value) {
        tracing::warn!(path = %path.display(), %err, "workspace: saving the layout failed");
    }
}

// ## m4b-t01b-seams (R-M4b-22, R-M4b-29)
/// Gives a saved script tab its handle when its binding parses: a library ID, a valid path in
/// the library, and a profile that is a UUID (an unreadable profile restores the tab unbound,
/// as for a console; it is never bound to another connection). Anything else leaves it without
/// one, and it closes.
fn intern_script_tab(kind: &mut SavedKind, cx: &mut App) {
    let SavedKind::Script {
        library,
        rel_path,
        profile,
        database,
        sqlite_path,
        sqlite_id,
        interned,
    } = kind
    else {
        return;
    };
    // ## m4b-t14-tabs (named exception): the fields are optional (read leniently).
    let (Some(library), Some(Ok(rel))) = (
        library
            .as_deref()
            .and_then(crate::scripts::parse_library_id),
        rel_path.as_deref().map(crate::scripts::RelPath::parse),
    ) else {
        return;
    };
    let tab = crate::scripts::ScriptTab {
        library,
        rel,
        profile: profile.as_deref().and_then(|p| p.parse().ok()),
        database: database.as_deref().map(crate::scripts::DatabaseName::new),
    };
    let id = crate::scripts::tabs::intern(tab, cx);
    // ## m4b-t14-tabs fix round 2 (m-fr1-7): its first read waits for the library's listing.
    crate::scripts::tabs::mark_restored(id, cx);
    // ## m4b-t14-tabs fix round 1 (C2): the SQLite file it was opened on (Run compares it).
    if let Some(path) = sqlite_path.as_deref() {
        let file = crate::scripts::tabs::SqliteFile::parse(path, sqlite_id.as_deref());
        crate::scripts::tabs::set_sqlite_file(id, file, cx);
    }
    *interned = Some(id);
}

/// A restored workspace, consistent and within the window.
#[derive(Debug, Clone, PartialEq)]
struct Restored {
    tiles: TileLayout,
    panes: PaneTree,
    tabs: BTreeMap<TabId, TabKind>,
    next_tab: u32,
}

/// Checks a saved state and repairs what can be repaired:
///
/// - rejected (the caller sets the file aside): a pane tree whose leaves are not exactly its
///   panes, a tab listed twice or in two panes, a pane naming a tab the state does not
///   describe, or tab IDs that leave no room for another;
/// - repaired: tile sizes (finite, within `bounds`), split ratios, active indexes, a focused
///   pane that does not exist, and tabs of kinds nobody registered (closed).
fn validate(
    saved: SavedState,
    registered: impl Fn(&str) -> Option<&'static str>,
    bounds: TileBounds,
) -> Result<Restored, &'static str> {
    let SavedState {
        tiles,
        mut panes,
        tabs: saved_tabs,
    } = saved;
    let leaves = panes.leaves();
    let unique: BTreeSet<PaneId> = leaves.iter().copied().collect();
    if unique.len() != leaves.len() || unique != panes.panes.keys().copied().collect() {
        return Err("the pane tree does not match its panes");
    }
    let mut described: BTreeMap<TabId, Option<TabKind>> = BTreeMap::new();
    for tab in saved_tabs {
        let kind = match tab.kind {
            SavedKind::Console { n, profile } => Some(TabKind::Console {
                n,
                // An unreadable binding restores the console unbound.
                profile: profile.and_then(|p| p.parse().ok()),
            }),
            SavedKind::Registered { name } => registered(&name).map(TabKind::Registered),
            // ## m4b-t01b-seams (R-M4b-29): its handle, when `restore` gave it one.
            SavedKind::Script { interned, .. } => interned.map(|script| TabKind::Script { script }),
        };
        if described.insert(tab.id, kind).is_some() {
            return Err("a tab is listed twice");
        }
    }
    let mut seen = BTreeSet::new();
    for pane in panes.panes.values() {
        for tab in &pane.tabs {
            if !seen.insert(*tab) {
                return Err("a tab is in two places");
            }
            if !described.contains_key(tab) {
                return Err("a pane names an unknown tab");
            }
        }
    }
    let next_tab = match seen.last() {
        Some(max) => max.0.checked_add(1).ok_or("the tab IDs are used up")?,
        None => 0,
    };
    // Tabs nobody can show any more (an unregistered kind) close; their siblings move up.
    let orphans: Vec<(PaneId, TabId)> = panes
        .panes
        .iter()
        .flat_map(|(pane, p)| p.tabs.iter().map(move |t| (*pane, *t)))
        .filter(|(_, t)| described.get(t).is_some_and(Option::is_none))
        .collect();
    for (pane, tab) in orphans {
        panes.close_tab(pane, tab);
    }
    for pane in panes.panes.values_mut() {
        pane.active = pane.active.min(pane.tabs.len().saturating_sub(1));
    }
    repair_ratios(&mut panes.root);
    // ## m4b-demofix-5 (F22, R-DF-4): every pane at least 120 px where the editor area holds
    // it: the area is the centre column (the window less the explorer and its seam) by the
    // editor tile's height.
    let tiles = tiles.sanitized(bounds);
    // Fix round 1 (I-2): against the tiles as drawn, which leave the panes their room where
    // the window holds it (an editor tile too short for stacked panes is drawn taller).
    // Fix round 2 (N-2): the saved sizes themselves are kept (what the user dragged).
    let drawn = room_for_panes(tiles, &panes, bounds);
    let centre_w = bounds.window.0
        - if drawn.explorer_visible {
            drawn.explorer_w + PANE_SEAM_PX
        } else {
            0.0
        };
    panes.fit(centre_w, drawn.editor_h);
    if !panes.panes.contains_key(&panes.focused) {
        panes.focused = panes.leaves().first().copied().unwrap_or(PaneId(0));
    }
    let tabs: BTreeMap<TabId, TabKind> = described
        .into_iter()
        .filter_map(|(id, kind)| Some((id, kind?)))
        .filter(|(id, _)| panes.panes.values().any(|p| p.tabs.contains(id)))
        .collect();
    Ok(Restored {
        tiles,
        panes,
        tabs,
        next_tab,
    })
}

/// Clamps every split ratio into `[MIN_RATIO, MAX_RATIO]`; a non-finite one becomes even.
fn repair_ratios(node: &mut PaneNode) {
    if let PaneNode::Split { ratio, a, b, .. } = node {
        *ratio = if ratio.is_finite() {
            ratio.clamp(MIN_RATIO, MAX_RATIO)
        } else {
            0.5
        };
        repair_ratios(a);
        repair_ratios(b);
    }
}

// ---- rendering -------------------------------------------------------------------------------

impl Workspace {
    /// Escape pops the topmost layer; with no layer open it goes to the `escape` hook. Runs
    /// without borrowing the workspace, so the hook may update it.
    // ## m4b-demofix-11 (F30)
    /// The root's capture-phase key listener, also run for a key the focus cannot route
    /// (`lost`, [`Self::route_lost_key`]): Esc ends a tab drag, a key settles the top modal
    /// layer, then the keymap (the key-capture hook) may take the key. Whether it took it.
    fn capture_key(
        ws: &Entity<Workspace>,
        event: &KeyDownEvent,
        lost: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        // ## m4b-tabdrag-1 (R-TD-7): Esc cancels a tab drag before anything else sees it.
        if event.keystroke.key == "escape" && ws.update(cx, |ws, cx| ws.cancel_tab_drag(cx)) {
            ktrace!("capture: escape ended a tab drag");
            return true;
        }
        // ## m4b-demofix-7 fix round 1 (I1, R-DF-8): a key settles the top modal layer before
        // the keymap may take it (and stop it before the layer sees it).
        ws.read(cx).layers.settle_top();
        let Some(hook) = key_capture(cx) else {
            ktrace!("capture: no key-capture hook installed: the keymap never sees the key");
            return false;
        };
        let stack = if lost {
            ws.read(cx).root_context_stack()
        } else {
            ws.read(cx).context_stack(window, cx)
        };
        hook(event, &stack, window, cx)
    }

    // ## m4b-demofix-11 (F30)
    /// A key down in this window while the keyboard focus is on nothing the last frame drew
    /// inside the workspace: no focus at all, or a handle no frame draws any more (a closed or
    /// hidden tab's editor). GPUI then sends the key to the window's root node only, above the
    /// workspace's own listeners, so every Workspace chord (Cmd+Q, Cmd+K, Cmd+W ...) and Tab
    /// would be lost. The workspace runs its root listeners for it here instead, before GPUI
    /// dispatches it (a keystroke interceptor): the capture (the keymap), then Esc and Tab.
    fn route_lost_key(
        ws: &Entity<Workspace>,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut App,
    ) {
        if keystroke.is_modifier_key() || ws.read(cx).focus.contains_focused(window, cx) {
            return;
        }
        // Review M4: GPUI's debug inspector (debug builds) draws its own root, outside the
        // workspace; its keys are its own.
        if cfg!(debug_assertions) && window.is_inspector_picking(cx) {
            return;
        }
        let event = KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        };
        if Self::capture_key(ws, &event, true, window, cx) {
            ktrace!("intercept: lost focus: the keymap took the key; propagation stopped here");
            cx.stop_propagation();
            return;
        }
        ktrace!("intercept: lost focus: the keymap left the key (Esc and Tab handlers next)");
        Self::on_escape(ws, &event, window, cx);
    }

    // ## m4b-demofix-11 (F30)
    /// GPUI's focus lost: the frame just drawn shows nothing focused (the focused element is no
    /// longer drawn, or nothing has the focus). After the focus-home recovery had its turn,
    /// while no layer is open and the keyboard is still outside the workspace, it goes to the
    /// focused pane's default, else to the workspace root ([`Self::keyboard_home`]). A handle
    /// still alive (a program may have focused it before drawing it) gets one more frame
    /// (`keyboard_lost`, taken by the next render).
    fn on_keyboard_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.layers.is_empty() || self.focus.contains_focused(window, cx) {
            return;
        }
        match window.focused(cx) {
            None => self.keyboard_home(window, cx),
            Some(handle) => {
                self.keyboard_lost = Some(Some(handle.downgrade()));
                // A view notified while the frame is being drawn asks for no frame: the next
                // one is asked for once this draw is over.
                cx.defer_in(window, |_, _, cx| cx.notify());
            }
        }
    }

    // ## m4b-demofix-11 (F30)
    /// The second look at a lost focus (`keyboard_lost`, taken here): right after this frame,
    /// if the focus is still on that handle (or on nothing), this frame did not draw it inside
    /// the workspace either and no layer is open, the keyboard goes home. A program that
    /// focused a handle it draws in this frame keeps it; one that no frame draws is taken home
    /// (ADR 0001, m4b-demofix-11).
    fn keyboard_lost_check(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lost = self.keyboard_lost.take()?;
        let ws = cx.entity().downgrade();
        let check = canvas(
            move |_, window, cx| {
                let handle = window.window_handle();
                let (ws, lost) = (ws.clone(), lost.clone());
                cx.spawn(async move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let Some(ws) = ws.upgrade() else {
                            return;
                        };
                        // Still there, or gone with its view (a closed tab's editor).
                        let still = window.focused(cx).is_none_or(|f| {
                            lost.as_ref().and_then(WeakFocusHandle::upgrade).as_ref() == Some(&f)
                        });
                        let home = ws.read(cx);
                        if !still
                            || !home.layers.is_empty()
                            || home.focus.contains_focused(window, cx)
                        {
                            return;
                        }
                        ws.update(cx, |ws, cx| ws.keyboard_home(window, cx));
                    });
                })
                .detach();
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0();
        Some(check.into_any_element())
    }

    // ## m4b-demofix-11 (F30)
    /// Gives the keyboard to the focused pane's default when the last frame drew it, else to
    /// the workspace root (Role::Group, in the Workspace context).
    fn keyboard_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .pane_default()
            .filter(|p| *p != self.focus && self.focus.contains(p, window))
            .unwrap_or_else(|| self.focus.clone());
        window.focus(&target, cx);
        cx.notify();
        // ## m4b-refresh-fix: reached from a focus-lost listener, which runs while the window
        // draws (the notify is dropped there; outside a draw this costs no extra frame).
        hacivat_ui::frame::request_next_frame(window, cx.weak_entity());
    }

    fn on_escape(ws: &Entity<Workspace>, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
        if Self::on_tab(ws, event, window, cx) {
            return;
        }
        if event.keystroke.key != "escape" {
            return;
        }
        if !ws.read(cx).layers.is_empty() {
            ws.update(cx, |ws, cx| ws.pop_layer(window, cx));
            cx.stop_propagation();
            return;
        }
        if let Some(hook) = hooks(cx).escape
            && hook(window, cx)
        {
            cx.stop_propagation();
        }
    }

    // ## m2a-t18-explorer
    /// Tab and Shift-Tab that reach the workspace (no focused element consumed them, and no
    /// layer is open: a modal layer traps Tab itself) move the focus to the next or previous
    /// tab stop, for keyboard-only use (v1 criterion, M2a Task 18). Returns whether it moved.
    fn on_tab(
        ws: &Entity<Workspace>,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let stroke = &event.keystroke;
        let m = &stroke.modifiers;
        if stroke.key != "tab" || m.control || m.alt || m.platform || m.function {
            return false;
        }
        if !ws.read(cx).layers.is_empty() {
            return false;
        }
        // ## m5-t00a fix round 1 (I3): a surface whose Tab order differs from its drawn order
        // moves the step on ([`TabRoutes`]).
        let before = window.focused(cx);
        if m.shift {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        route_tab(before.as_ref(), !m.shift, window, cx);
        cx.stop_propagation();
        true
    }

    fn on_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // ## m4b-demofix-5 fix round 1 (I-1): window-level (`drag_listeners`), so a move over a
        // hitbox that blocks the pointer (an editor's scrollbar track) still moves the seam.
        let Some(drag) = self.drag.clone() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_drags(cx);
            return;
        }
        // ## m4b-demofix-5 pre-merge (M-1): a shaky click is not a drag.
        if let Some(press) = self.drag_press {
            let d = event.position - press;
            let (dx, dy) = (f32::from(d.x), f32::from(d.y));
            if dx.hypot(dy) < DRAG_DEAD_ZONE_PX {
                return;
            }
            self.drag_press = None;
        }
        match drag {
            // ## m4b-tabdrag-1: a tab.
            Drag::Tab(_) => self.tab_drag_move(event.position, window, cx),
            // ## m4b-demofix-5 (F21): a pane split's divider.
            Drag::Pane {
                path,
                first,
                axis,
                grab,
            } => {
                // Fix round 1 (M-3): the split it started on, or the drag ends.
                let same = matches!(
                    self.panes.node_at(&path),
                    Some(node @ PaneNode::Split { axis: on, .. })
                        if *on == axis && node.first_leaf() == first
                );
                if !same {
                    self.end_drags(cx);
                    return;
                }
                let Some((bounds, _)) = self.split_bounds.borrow().get(&path).copied() else {
                    return;
                };
                // Window coordinates, as the bounds are (no inset to take off).
                let extent = along(axis, bounds.size.width, bounds.size.height);
                let at = along(
                    axis,
                    event.position.x - bounds.origin.x,
                    event.position.y - bounds.origin.y,
                );
                if self
                    .panes
                    .drag_split(&path, f32::from(extent), f32::from(at) - grab)
                {
                    cx.notify();
                }
            }
            Drag::Tile {
                seam,
                grab,
                saved,
                drawn,
            } => {
                let t = Theme::get(cx).tokens;
                // Under Linux client decorations the content sits inside the resize inset.
                let (inset, window_px) = content_size(window);
                // Fix round 1 (M-4): the seam keeps its offset from the pointer at the press.
                let on = tile_axis_value(seam, event.position, inset) - grab;
                self.tiles.drag(
                    seam,
                    point(px(on), px(on)),
                    window_px,
                    t.spacing.titlebar_height,
                    t.spacing.statusbar_height,
                );
                // ## m4b-demofix-5 (F22; fix round 2, N-2: the dragged size alone)
                keep_seam_room(
                    &mut self.tiles,
                    seam,
                    &self.panes,
                    window_px,
                    t.spacing.titlebar_height,
                    t.spacing.statusbar_height,
                );
                // ## m4b-demofix-5 pre-merge (M-2): back where it was drawn at the press, the
                // seam keeps its saved size (the room it is drawn with is not saved).
                // ## m5-t00a fix round 1 (m): so does a move a Run-as-script strip's floor
                // absorbs (the drawn seam stays at the floor).
                if seam_size(&self.tiles, seam) == drawn
                    || seam_size(&self.effective_tiles(window, cx), seam) == drawn
                {
                    set_seam_size(&mut self.tiles, seam, saved);
                }
                cx.notify();
            }
        }
    }

    // ## m4b-demofix-5 fix round 1 (I-1, M-4)
    /// Starts dragging tile `seam` from a press at `position` (window coordinates).
    fn start_tile_drag(
        &mut self,
        seam: Seam,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let t = Theme::get(cx).tokens;
        let (inset, (_, height)) = content_size(window);
        // ## m4b-demofix-5 fix round 2 (N-2): where the seam is drawn.
        let l = &self.effective_tiles(window, cx);
        // Where the seam is, as `TileLayout::drag` reads the pointer.
        let at = match seam {
            Seam::Explorer => l.explorer_w,
            Seam::Connection => height - t.spacing.statusbar_height - l.conn_panel_h,
            Seam::Editor => t.spacing.titlebar_height + l.editor_h,
        };
        let grab = tile_axis_value(seam, position, inset) - at;
        // ## m4b-demofix-5 pre-merge (M-1, M-2)
        let (saved, drawn) = (seam_size(&self.tiles, seam), seam_size(l, seam));
        self.drag_press = Some(position);
        self.drag = Some(Drag::Tile {
            seam,
            grab,
            saved,
            drawn,
        });
        // demofix-1 (F7): the dragged seam is drawn highlighted.
        cx.notify();
    }

    // ## m4b-demofix-5 fix round 1 (I-1, M-3, M-4)
    /// Starts dragging the divider of the split at `path` from a press at `position`.
    fn start_pane_drag(
        &mut self,
        path: Vec<bool>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(node @ PaneNode::Split { axis, .. }) = self.panes.node_at(&path) else {
            return;
        };
        let (axis, first) = (*axis, node.first_leaf());
        let grab = match self.split_bounds.borrow().get(&path) {
            Some((bounds, drawn)) => {
                let start = along(axis, bounds.origin.x, bounds.origin.y);
                f32::from(along(axis, position.x, position.y) - start) - drawn
            }
            None => 0.0,
        };
        // ## m4b-demofix-5 pre-merge (M-1)
        self.drag_press = Some(position);
        self.drag = Some(Drag::Pane {
            path,
            first,
            axis,
            grab,
        });
        // The dragged divider is drawn highlighted.
        cx.notify();
    }

    /// The tile seam being dragged, if one is.
    fn tile_drag(&self) -> Option<Seam> {
        match &self.drag {
            Some(Drag::Tile { seam, .. }) => Some(*seam),
            _ => None,
        }
    }

    // ## m4b-demofix-5 fix round 1 (I-1): the drag follows the pointer anywhere in the window.
    /// Window-level move and release listeners, registered as this frame paints: they reach
    /// the drag whatever hitbox is under the pointer (the root's own listeners fire only while
    /// its hitbox is hovered, and an editor's scrollbar track blocks it), as the editor's thumb
    /// drag does.
    fn drag_listeners(cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let on_move = weak.clone();
                // ## m4b-demofix-5 fix round 2 (N-4): in the capture phase, before any element
                // could stop the event.
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let Some(ws) = on_move.upgrade() else {
                        return;
                    };
                    if ws.read(cx).drag.is_some() {
                        ws.update(cx, |ws, cx| ws.on_drag_move(ev, window, cx));
                    }
                });
                let on_up = weak.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                    if !phase.capture() || ev.button != MouseButton::Left {
                        return;
                    }
                    let Some(ws) = on_up.upgrade() else {
                        return;
                    };
                    // ## m4b-tabdrag-1: a tab drag drops its tab.
                    if ws.read(cx).drag.is_some() {
                        ws.update(cx, |ws, cx| ws.release_drags(ev.position, window, cx));
                    }
                });
            },
        )
        .absolute()
        .w(px(0.0))
        .h(px(0.0))
    }

    // ## m4b-demofix-5 fix round 1 (I-3)
    /// The focused pane no longer fits the editor tile (a window too small for every pane at
    /// 120 px clips the ones past its edge): the focus moves to the nearest pane in view, and
    /// a toast says so. ## m4b-demofix-5 fix round 2 (N-3): decided on the bounds as they are
    /// when the task runs; nothing when the focused pane is in view by then.
    fn focus_pane_in_view(&mut self, cx: &mut Context<Self>) {
        self.in_view_pending.set(false);
        let Some(tile) = self.tile_bounds.get() else {
            return;
        };
        let focused = self.panes.focused;
        let target = {
            let panes = self.pane_bounds.borrow();
            let Some(at) = panes.get(&focused).copied() else {
                return;
            };
            if within(tile, at) {
                return;
            }
            let centre = at.center();
            let distance = |b: &Bounds<Pixels>| {
                let d = b.center() - centre;
                f32::from(d.x).powi(2) + f32::from(d.y).powi(2)
            };
            panes
                .iter()
                .filter(|(id, b)| self.panes.panes.contains_key(*id) && within(tile, **b))
                .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
                .map(|(id, _)| *id)
        };
        let Some(target) = target else {
            return;
        };
        self.panes.focused = target;
        ToastQueue::push(
            cx,
            Toast::new(
                ToastKind::Info,
                Rc::new(|cx: &App| tr(cx, ids::hv::PANE_FOCUS_MOVED, NoArgs)),
            ),
        );
        self.layout_changed(cx);
    }

    // ## m4b-tabdrag-1 fix round 2 (I-A)
    /// While a tab is dragged: after the panes are laid out, a layout that moved since the
    /// drag's plan (a window resize, the explorer toggled, a pane closed) has the drag hit
    /// tested and planned again at the pointer, so its preview and its refusal are never stale.
    fn drag_watch(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let drag = self.live_tab_drag()?;
        let basis = drag.basis.clone();
        let (panes, tile) = (self.pane_bounds.clone(), self.tile_bounds.clone());
        let weak = cx.entity().downgrade();
        Some(
            canvas(
                move |_, window, cx| {
                    if layout_basis(&panes.borrow(), tile.get()) == basis {
                        return;
                    }
                    let handle = window.window_handle();
                    let weak = weak.clone();
                    cx.spawn(async move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            let _ = weak.update(cx, |ws, cx| ws.replan_tab_drag(window, cx));
                        });
                    })
                    .detach();
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0()
            .into_any_element(),
        )
    }

    /// The drag's hit test and plan again, at the pointer where it is.
    fn replan_tab_drag(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(at) = self.live_tab_drag().map(|d| d.pointer) else {
            return;
        };
        self.tab_drag_move(at, window, cx);
    }

    // ## m4b-tabdrag-1 (R-TD-4; fix round 1, I1)
    /// The skeleton previews of a tab drag, at the panes the drop would lay out (relative to
    /// the root, which sits inside the Linux client inset): the current one fading in, the one
    /// it replaced fading out.
    fn drop_previews(&self, window: &Window, theme: &Theme, cx: &App) -> Vec<AnyElement> {
        let Some(drag) = self.live_tab_drag() else {
            return Vec::new();
        };
        let (title, source) = self.tab_label(drag.tab, cx);
        let (inset, _) = content_size(window);
        let root = |b: Bounds<Pixels>| Bounds {
            origin: b.origin - point(px(inset), px(inset)),
            size: b.size,
        };
        [
            self.drop_fade.map(|p| (p, true)),
            // ## m4b-tabdrag-1 fix round 3: none while the plan waits for a frame of the new
            // layout (it would be drawn at the old one).
            drag.preview
                .filter(|_| !drag.basis.is_empty())
                .map(|p| (p, false)),
        ]
        .into_iter()
        .flatten()
        .map(|(p, fading)| {
            let geometry = PreviewGeometry {
                area: root(p.geometry.area),
                new: root(p.geometry.new),
                kept: p.geometry.kept.map(root),
            };
            tab_drag::preview(
                p.target,
                geometry,
                title.clone(),
                source,
                p.seq,
                fading,
                theme,
            )
        })
        .collect()
    }

    fn title_bar(&self, theme: &Theme, window: &Window, cx: &App) -> TitleBar {
        let chrome = chrome_kind(window);
        let keys: SharedString = shortcut_label(cx, PALETTE_ACTION)
            .unwrap_or_default()
            .into();
        // ## m2b-t22-live (fix round 1, M5): what the read-only access segment does.
        let mut capsule = Capsule::new(self.capsule_model(cx)).access_hint(tr(
            cx,
            ids::hv::CMD_CONNECTION_EXPLAIN_ACCESS,
            NoArgs,
        ));
        if let Some(on_segment) = hooks(cx).capsule_segment {
            capsule = capsule.on_segment(move |segment, anchor, window, cx| {
                on_segment(segment, anchor, window, cx)
            });
        }
        let modal = self.layers.has_modal();
        // ## m4-m3carry (U-6 c, P2-04): the collapsed field's tooltip and name, its words and
        // keys as the narrow Run button joins them (`hv-console-button-keys`).
        let placeholder = tr(cx, ids::hv::TITLEBAR_PALETTE, NoArgs);
        let palette_tip = if keys.is_empty() {
            placeholder.clone()
        } else {
            tr(
                cx,
                ids::hv::CONSOLE_BUTTON_KEYS,
                ids::hv::HvConsoleButtonKeys {
                    label: Text(placeholder.to_string()),
                    keys: Text(keys.to_string()),
                },
            )
        };
        let mut bar = TitleBar::new(chrome)
            .inert(modal)
            .brand(tr(cx, ids::cm::BRAND_HACIVAT_CAPS, NoArgs))
            .capsule(capsule)
            .palette_field(placeholder, keys, |_, window, cx| {
                ActionRegistry::run(PALETTE_ACTION, window, cx);
            })
            .palette_tip(palette_tip)
            .right(vec![
                language_switch(cx, modal),
                theme_switch(theme, cx, modal),
            ]);
        if matches!(chrome, ChromeKind::WindowsCaption | ChromeKind::LinuxClient) {
            bar = bar.app_menu(|_, window, cx| {
                ActionRegistry::run(APP_MENU_ACTION, window, cx);
            });
        }
        // ## m3a-t01b-seams (fix round 1): the client-drawn close asks the quit guard (D-014).
        bar = bar.on_close(|window, cx| {
            crate::commands::close_window(window, cx);
        });
        bar
    }

    fn status_bar(&self, theme: &Theme, cx: &App) -> StatusBar {
        let mut bar = StatusBar::new();
        match hooks(cx).status_left {
            Some(left) => {
                for segment in left(theme, cx) {
                    bar = bar.left(segment);
                }
            }
            None => {
                bar = bar.left(status_label(
                    theme,
                    tr(cx, ids::hv::STATUS_NO_CONNECTION, NoArgs),
                    TextSource::Fluent,
                ));
            }
        }
        if let Some(chord) = cx.try_global::<PendingChord>().and_then(|p| p.0.clone()) {
            let text = tr(
                cx,
                ids::hv::STATUS_PENDING_CHORD,
                ids::hv::HvStatusPendingChord {
                    chord: Text(chord.to_string()),
                },
            );
            bar = bar.left(status_label(theme, text, TextSource::Fluent));
        }
        bar.right(status_language(theme, cx))
    }

    fn tiles_row(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.tokens.colors;
        // ## m4b-demofix-5 fix round 2 (N-2): the tiles as drawn (the panes' room), never saved.
        let l = self.effective_tiles(window, cx);
        let explorer = match &self.explorer_view {
            Some(view) => view.clone().into_any_element(),
            None => tiles::explorer(theme, cx).into_any_element(),
        };
        let connection_panel = match &self.connection_panel_view {
            Some(view) => view.clone().into_any_element(),
            None => tiles::connection_panel(theme, cx).into_any_element(),
        };
        let left = l.explorer_visible.then(|| {
            div()
                .flex()
                .flex_col()
                .w(px(l.explorer_w))
                .h_full()
                .flex_none()
                .gap(px(1.0))
                .bg(c.seam.to_hsla())
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(explorer),
                )
                .child(
                    div()
                        .h(px(l.conn_panel_h))
                        .flex_none()
                        .overflow_hidden()
                        .child(connection_panel),
                )
        });
        let root = self.panes.root.clone();
        // ## m4b-demofix-5 (F21): each split's and pane's bounds are recorded anew as this frame
        // lays out.
        self.split_bounds.borrow_mut().clear();
        self.pane_bounds.borrow_mut().clear();
        self.predicted = None;
        // ## m4b-tabdrag-1: a closed pane's strip geometry goes.
        let live = &self.panes.panes;
        self.strips.retain(|p, _| live.contains_key(p));
        // ## m5-t00a (PF-1): each side of a split keeps its panes' floors, a strip's included.
        let floors = self.pane_floors(&self.panes, window, cx);
        let editor = self.pane_node(&root, &mut Vec::new(), &floors, theme, window, cx);
        // ## m4b-demofix-5 fix round 1 (I-3): after the panes are laid out, a focused pane the
        // editor tile clips hands the focus to the nearest pane in view (R-T22-2: the focus is
        // never out of sight).
        let in_view = {
            let panes = self.pane_bounds.clone();
            let tile_bounds = self.tile_bounds.clone();
            let pending = self.in_view_pending.clone();
            let focused = self.panes.focused;
            let weak = cx.entity().downgrade();
            canvas(
                move |tile, _, cx| {
                    tile_bounds.set(Some(tile));
                    let out = panes
                        .borrow()
                        .get(&focused)
                        .is_some_and(|at| !within(tile, *at));
                    // Fix round 2 (N-3): one task at a time; it decides on the bounds then.
                    if out && !pending.replace(true) {
                        let weak = weak.clone();
                        // A task, not `defer`: a frame drawn outside an update flushes no
                        // deferred effects until the next event.
                        cx.spawn(async move |cx| {
                            let _ = weak.update(cx, |ws, cx| ws.focus_pane_in_view(cx));
                        })
                        .detach();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        };
        let centre = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .gap(px(1.0))
            .bg(c.seam.to_hsla())
            .child(
                div()
                    // ## m4b-demofix-5 fix round 1 (I-3)
                    .debug_selector(|| "editor-tile".to_string())
                    .relative()
                    .h(px(l.editor_h))
                    .flex_none()
                    .overflow_hidden()
                    .child(editor)
                    .child(in_view),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    // ## m3a-t01b-seams: the `results_view` hook's tile, else the M1 one.
                    .child(match &self.results_view {
                        Some(view) => view.clone().into_any_element(),
                        None => tiles::results(theme, cx).into_any_element(),
                    }),
            );
        // ## demofix-1 (PO demo F7): visible grips, the dragged seam highlighted.
        let grabs: Vec<Div> = tiles::seam_grabs(&l, self.tile_drag(), theme)
            .into_iter()
            .map(|(seam, grab)| {
                grab.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        // ## m4b-demofix-5 fix round 1 (M-4): with the press's offset.
                        this.start_tile_drag(seam, ev.position, window, cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .collect();
        div()
            .relative()
            .flex()
            .flex_row()
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .gap(px(1.0))
            .bg(c.seam.to_hsla())
            .children(left)
            .child(centre)
            .children(grabs)
            .into_any_element()
    }

    // ## m4b-demofix-5 (F21, F22): `path` is the node's path from the root (each split's
    // divider is addressed by it).
    fn pane_node(
        &mut self,
        node: &PaneNode,
        path: &mut Vec<bool>,
        floors: &PaneFloors,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            PaneNode::Leaf(pane) => self.pane(*pane, theme, window, cx),
            PaneNode::Split { axis, ratio, a, b } => {
                path.push(false);
                let first = self.pane_node(a, path, floors, theme, window, cx);
                path.pop();
                path.push(true);
                let second = self.pane_node(b, path, floors, theme, window, cx);
                path.pop();
                // ## m4b-demofix-5 (F22, R-DF-4): each side is laid out at least as large as
                // the panes it holds need (120 px each); the first side gives way to the
                // second's floor, and what a too small area cannot hold is clipped. A ratio
                // that leaves both sides their floors lays out exactly as before.
                // ## m5-t00a (PF-1): a pane showing a Run-as-script strip at its taller floor.
                let floor = |pane: PaneId, along: Axis| floors.at(pane, along);
                let (min_a, min_b) = (
                    a.min_extent_by(*axis, &floor),
                    b.min_extent_by(*axis, &floor),
                );
                let axis_of = *axis;
                let sides = |basis: Div, rest: Div| -> (Div, Div) {
                    let basis = basis
                        .flex_basis(relative(*ratio))
                        .flex_grow_0()
                        .flex_shrink_1();
                    let rest = rest.flex_1();
                    match axis {
                        Axis::Horizontal => (
                            basis.h_full().min_w(px(min_a)),
                            rest.h_full().min_w(px(min_b)),
                        ),
                        Axis::Vertical => (
                            basis.w_full().min_h(px(min_a)),
                            rest.w_full().min_h(px(min_b)),
                        ),
                    }
                };
                let flex = |d: Div| match axis {
                    Axis::Horizontal => d.flex().flex_row(),
                    Axis::Vertical => d.flex().flex_col(),
                };
                let (sized, rest) = sides(div(), div());
                let divider = self.split_divider(*axis, path.clone(), theme, cx);
                // The divider's overlay repeats the two sides' layout (same sizes, same floors)
                // with the 1 px seam between them, so its band sits on the seam the sides
                // leave; it is drawn after both, so the band is above either pane, and only
                // the band takes the pointer.
                let (spacer, filler) = sides(div(), div());
                // Fix round 1 (I-1, M-1): the first side's drawn length (where the seam is).
                let drawn = self.split_bounds.clone();
                let drawn_key = path.clone();
                let spacer = spacer.relative().child(
                    canvas(
                        move |bounds, _, _| {
                            let length =
                                f32::from(along(axis_of, bounds.size.width, bounds.size.height));
                            if let Some(entry) = drawn.borrow_mut().get_mut(&drawn_key) {
                                entry.1 = length;
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                );
                let record = self.split_bounds.clone();
                let key = path.clone();
                let overlay = flex(div())
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                record.borrow_mut().insert(key, (bounds, 0.0));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(spacer)
                    .child(divider)
                    .child(filler);
                let name = split_seam_name(path);
                flex(div())
                    .debug_selector(move || format!("pane-split-{name}"))
                    .relative()
                    .size_full()
                    .gap(px(PANE_SEAM_PX))
                    .bg(theme.tokens.colors.seam.to_hsla())
                    .child(sized.overflow_hidden().child(first))
                    .child(rest.overflow_hidden().child(second))
                    .child(overlay)
                    .into_any_element()
            }
        }
    }

    // ## m4b-demofix-5 (F21): a pane split's divider, as the tile seams have (demofix-1 F7).
    /// The 1 px seam of the split at `path` with its grab band: [`tiles::SEAM_GRAB_PX`] wide,
    /// centred on the seam, the grip on its middle, the `blue` line while hovered or dragged,
    /// the resize cursor across the split's axis. A press starts the drag (it never moves the
    /// focus: the press goes no further).
    fn split_divider(
        &self,
        axis: Axis,
        path: Vec<bool>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let half = tiles::SEAM_GRAB_PX / 2.0;
        let start = PANE_SEAM_PX / 2.0 - half;
        let hot = matches!(&self.drag, Some(Drag::Pane { path: p, .. }) if *p == path);
        let band = div().absolute();
        let band = match axis {
            // Side by side: the seam runs top to bottom.
            Axis::Horizontal => band
                .top_0()
                .bottom_0()
                .left(px(start))
                .w(px(tiles::SEAM_GRAB_PX))
                .cursor_col_resize(),
            Axis::Vertical => band
                .left_0()
                .right_0()
                .top(px(start))
                .h(px(tiles::SEAM_GRAB_PX))
                .cursor_row_resize(),
        };
        let name: SharedString = split_seam_name(&path).into();
        let band = tiles::seam_band(band, name, axis == Axis::Horizontal, hot, theme)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    // ## m4b-demofix-5 fix round 1 (M-4): with the press's offset.
                    this.start_pane_drag(path.clone(), ev.position, cx);
                    cx.stop_propagation();
                }),
            );
        let holder = div().relative().flex_none();
        let holder = match axis {
            Axis::Horizontal => holder.w(px(PANE_SEAM_PX)).h_full(),
            Axis::Vertical => holder.h(px(PANE_SEAM_PX)).w_full(),
        };
        holder.child(band)
    }

    fn pane(
        &mut self,
        id: PaneId,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme.tokens;
        let c = &t.colors;
        let Some(pane) = self.panes.panes.get(&id).cloned() else {
            return div().into_any_element();
        };
        // ## m3a-t01b-seams: the `tab_decor` hook's title and mark (none: the kind's title).
        let decor_of = hooks(cx).tab_decor;
        let decor = |tab: TabId, cx: &App| {
            decor_of
                .as_ref()
                .map(|decor| decor(tab, cx))
                .unwrap_or_default()
        };
        let specs: Vec<TabSpec> = pane
            .tabs
            .iter()
            .map(|tab| {
                let TabDecor {
                    title,
                    title_source,
                    env,
                    title_parts,
                    ..
                } = decor(*tab, cx);
                let (title, title_source) = match title {
                    Some(title) => (title, title_source),
                    None => (self.tab_title(*tab, cx), TextSource::Fluent),
                };
                TabSpec {
                    id: *tab,
                    title,
                    title_source,
                    // ## m4b-t14-tabs (named exception): a script tab's unsaved edits.
                    dirty: crate::scripts::tabs::tab_dirty(*tab, cx),
                    env,
                    // ## m4b-t21-shots (named line; ruling (d))
                    parts: title_parts,
                }
            })
            .collect();
        let hairline = pane
            .tabs
            .get(pane.active)
            .is_some_and(|tab| decor(*tab, cx).hairline);
        let weak = cx.entity().downgrade();
        let on_close = weak.clone();
        // ## m4b-tabdrag-1: a press may start a tab drag; the drag in progress, as this strip
        // draws it; the strip's geometry for the drag's hit test.
        let on_press = weak.clone();
        let strip_drag = self.live_tab_drag().map(|d| {
            let (title, source) = self.tab_label(d.tab, cx);
            d.strip_drag(id, title, source)
        });
        let probe = self.strips.entry(id).or_default().clone();
        let strip = TabStrip::new(id, specs)
            .active(pane.active)
            .drag(strip_drag)
            .probe(probe)
            .on_press(move |pane, tab, at, _, cx| {
                let _ = on_press.update(cx, |w, _| w.press_tab(pane, tab, at));
            })
            .on_activate(move |pane, tab, _, cx| {
                let _ = weak.update(cx, |w, cx| w.activate_tab(pane, tab, cx));
            })
            .on_close(move |pane, tab, window, cx| {
                // ## m3a-t01b-seams: the close guard first, outside the workspace's update.
                if tab_close_decision(tab, window, cx) == CloseDecision::Proceed {
                    let _ = on_close.update(cx, |w, cx| w.close_tab(pane, tab, cx));
                }
            });
        let content = match pane.tabs.get(pane.active) {
            Some(tab) => self.tab_content(*tab, theme, window, cx),
            None => editor_empty(theme, cx),
        };
        // ## m4-t33d-fr1 (ruling R-T33d-5, named exception): the active pane's default.
        let focused = id == self.panes.focused;
        let content = if focused {
            focus_home::first_stop_home(&self.pane_home, content).into_any_element()
        } else {
            content
        };
        // ## m4b-demofix-5 (F22, R-DF-4): the focused pane's size as this frame lays it out
        // decides whether it can be split (both halves 120 px or more).
        // Fix round 1 (I-3, I-4): every pane's bounds are recorded.
        let record = self.pane_bounds.clone();
        let room = canvas(
            move |bounds, _, cx| {
                record.borrow_mut().insert(id, bounds);
                if focused {
                    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    SplitRoom::update(cx, |room| {
                        room.right = can_split(w);
                        room.down = can_split(h);
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        // ## m4b-demofix-9 (PO demo F28): a press anywhere in the pane focuses it (fix for the
        // pane commands acting on the pane opened last after a click into another pane's
        // editor). Also a press its content takes and stops (the editor's text, gutter and
        // scrollbar thumb stop theirs), so in the capture phase, before the content's
        // listeners; and one on an editor's scrollbar track, which blocks the pointer to what is
        // under it except for the wheel, so the pane's own hitbox is tested as the wheel's
        // would be. A layer over the pane, and a divider or tile seam band over its edge,
        // occlude it: a press there moves no pane focus.
        let ws = cx.entity().downgrade();
        let press = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let ws = ws.clone();
                window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                    if !phase.capture()
                        || !matches!(ev.button, MouseButton::Left | MouseButton::Right)
                        || !hitbox.should_handle_scroll(window)
                    {
                        return;
                    }
                    // Fix round 1 (C1, M1): not under a modal layer, and not while a seam,
                    // divider or tab is being dragged. Fix round 2 (I-B): a non-modal layer's
                    // surface (the palette, a popover, a popup menu, the chooser, a name field)
                    // occludes what is under it, so a press on it never gets here; a press
                    // beside it (another pane's scrollbar track) still focuses that pane.
                    let idle = ws.upgrade().is_some_and(|ws| {
                        let ws = ws.read(cx);
                        !ws.layers.has_modal() && ws.drag.is_none()
                    });
                    if !idle {
                        return;
                    }
                    let moved = ws.update(cx, |ws, cx| ws.focus_pane(id, cx));
                    // Fix round 1 (I1): only a press into another pane; one in the focused
                    // pane leaves the keyboard where it is (a click on a tab leaves it on the
                    // workspace, m4b-tabdrag-1 I3).
                    if !matches!(moved, Ok(true)) {
                        return;
                    }
                    let ws = ws.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = ws.update(cx, |ws, cx| ws.after_press(id, window, cx));
                    });
                });
            },
        )
        .absolute()
        .size_full();
        // ## m4b-tabdrag-1 fix round 1 (I3): a tab just moved here, active in the focused pane:
        // once this frame recorded its content's focus home, the keyboard goes there (a click on
        // a tab leaves it on the workspace).
        // ## m4b-tabdrag-1 fix round 2 (I-B): only in the frame right after the move (the render
        // took it), and only while the focus is still where it was at the move.
        let moved = self
            .focus_frame
            .clone()
            .filter(|(tab, _)| focused && pane.tabs.get(pane.active) == Some(tab));
        let focus_moved = moved.map(|(_, before)| {
            let slot = self.pane_home.clone();
            canvas(
                move |_, window, cx| {
                    let handle = window.window_handle();
                    let (slot, before) = (slot.clone(), before.clone());
                    cx.spawn(async move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            if window.focused(cx) != before {
                                return;
                            }
                            if let Some(primary) = slot.primary() {
                                window.focus(&primary, cx);
                            }
                        });
                    })
                    .detach();
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0()
        });
        // ## m4b-demofix-9 fix round 1 (I2): the pane just focused by a command, the in-view
        // check or a press that left the keyboard elsewhere: once this frame recorded its
        // content's focus home, the keyboard goes there (to the workspace when the pane has no
        // focusable content, so no pane keeps it), unless it moved meanwhile or is in the pane.
        let keyboard = self
            .keyboard_frame
            .clone()
            .filter(|(to, _)| focused && *to == id)
            .map(|(_, before)| {
                let slot = self.pane_home.clone();
                let wait = self.keyboard_wait.clone();
                let root = self.focus.clone();
                let scope = self.pane_scope(id, window, cx);
                let ws = cx.entity().downgrade();
                // Fix round 2 (I-A): the wait is set only where its task is made, which always
                // ends it.
                wait.set(Some(id));
                canvas(
                    move |_, window, cx| {
                        let handle = window.window_handle();
                        let (slot, wait, root, scope, before, ws) = (
                            slot.clone(),
                            wait.clone(),
                            root.clone(),
                            scope.clone(),
                            before.clone(),
                            ws.clone(),
                        );
                        cx.spawn(async move |cx| {
                            let _ = handle.update(cx, |_, window, cx| {
                                // Fix round 2 (M-1): superseded (the user's move cleared the
                                // wait, a newer move replaced it) or the pane is no longer the
                                // focused one: nothing.
                                if wait.get() != Some(id) {
                                    return;
                                }
                                wait.set(None);
                                let focused = ws
                                    .upgrade()
                                    .is_some_and(|ws| ws.read(cx).panes.focused == id);
                                if !focused
                                    || window.focused(cx) != before
                                    || scope.contains_focused(window, cx)
                                {
                                    return;
                                }
                                let target = slot.primary().unwrap_or(root);
                                window.focus(&target, cx);
                            });
                        })
                        .detach();
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_0()
            });
        let pane = div()
            // ## m4b-demofix-5 fix round 1 (I-3)
            .debug_selector(move || format!("pane-{}", id.0))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(c.panel.to_hsla())
            .child(room)
            .child(press)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .h(px(t.spacing.panel_header_height))
                    .flex_none()
                    .bg(c.head.to_hsla())
                    .child(strip),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(content),
            )
            // ## m4b-tabdrag-1 fix round 1 (I3): after the content, whose homes it reads.
            .children(focus_moved)
            .children(keyboard)
            // ## m3a-t01b-seams: the 1 px production hairline over the pane's top edge.
            .when(hairline, |pane| {
                pane.relative().child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(1.0))
                        .bg(c.red.to_hsla()),
                )
            });
        // ## m4b-demofix-9 (PO demo F28): the keyboard focus entering the pane (Tab, a layer
        // handing the focus back, a command) focuses it too.
        let scope = self.pane_scope(id, window, cx);
        focus_scope(&scope, pane).into_any_element()
    }

    fn tab_content(
        &mut self,
        tab: TabId,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.tabs.get(&tab).copied() {
            Some(TabKind::Registered(_)) => match self.build_view(tab, window, cx) {
                Some(view) => div().size_full().child(view).into_any_element(),
                None => editor_empty(theme, cx),
            },
            // ## m3a-t01b-seams: the `console_view` hook's view, built once per tab; its root
            // takes the content area as the M2 home does (no wrapper).
            Some(TabKind::Console { n, profile }) => {
                match self.console_view(tab, n, profile, window, cx) {
                    Some(view) => view.into_any_element(),
                    None => editor_empty(theme, cx),
                }
            }
            // ## m4-t01b-seams (ruling R-W0-1, named exception): the view `crate::ddl_view`
            // builds for the tab, once.
            Some(TabKind::DdlView { profile, object }) => {
                match self.ddl_view_view(tab, profile, object, window, cx) {
                    Some(view) => div().size_full().child(view).into_any_element(),
                    None => editor_empty(theme, cx),
                }
            }
            // ## m4b-t01b-seams (named exception, R-M4b-29), ## m4b-t14-tabs (named exception):
            // the script tab's console view, built once.
            Some(TabKind::Script { script }) => {
                if let Some(view) = self.tab_views.get(&tab) {
                    view.clone().into_any_element()
                } else {
                    let view = crate::console::view::build_script(tab, script, window, cx);
                    self.tab_views.insert(tab, view.clone());
                    view.into_any_element()
                }
            }
            None => editor_empty(theme, cx),
        }
    }

    // ## m3a-t01b-seams
    /// The view of console `tab` from the `console_view` hook, built once.
    fn console_view(
        &mut self,
        tab: TabId,
        n: u32,
        profile: Option<ProfileId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        if let Some(view) = self.tab_views.get(&tab) {
            return Some(view.clone());
        }
        let build = hooks(cx).console_view?;
        let view = build(tab, n, profile, window, cx);
        self.tab_views.insert(tab, view.clone());
        Some(view)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // ## m3a-t34-status-follows (fix round 1, C1): every path to a new active tab (a
        // restored layout included) is mirrored before the status bar and capsule are built.
        self.mirror_active_tab(cx);
        // ## m4b-demofix-5 (F21, F22): whether the focused pane is in a split; with no pane
        // (every tab closed) a split starts the tree over, so it is allowed.
        // Fix round 1 (I-5): on each axis.
        let focused = self.panes.focused;
        let in_row = self.panes.split_on(focused, Axis::Horizontal).is_some();
        let in_column = self.panes.split_on(focused, Axis::Vertical).is_some();
        let alone = !self.panes.panes.contains_key(&focused);
        // ## m4b-tabdrag-1: what the tab moves may do.
        let (tabs, active) = self
            .panes
            .panes
            .get(&focused)
            .map_or((0, 0), |p| (p.tabs.len(), p.active));
        // ## m4b-tabdrag-1 fix round 1 (M1): another pane in view.
        let other_pane = self
            .panes
            .leaves()
            .into_iter()
            .any(|p| p != focused && self.pane_in_view(p));
        SplitRoom::update(cx, |room| {
            room.in_row = in_row;
            room.in_column = in_column;
            room.tab_left = active > 0 && tabs > 1;
            room.tab_right = active + 1 < tabs;
            room.other_pane = other_pane;
            room.spare_tab = tabs > 1;
            if alone {
                (room.right, room.down) = (true, true);
            }
        });
        // ## m4b-t22-pre (named line, T21 r2): a closed pane's tab-strip width goes.
        hacivat_ui::panes::keep_strip_widths(window, self.panes.panes.keys().copied(), cx);
        let theme = *Theme::get(cx);
        let t = theme.tokens;
        let c = &t.colors;
        // The hook may run actions that update this view, so it runs without borrowing it.
        let weak = cx.entity().downgrade();
        let weak_escape = weak.clone();
        let capture = move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            if let Some(ws) = weak.upgrade()
                && Self::capture_key(&ws, event, false, window, cx)
            {
                // ## m4b-keytrace (F30)
                ktrace!("capture: the workspace root's capture listener stopped propagation");
                cx.stop_propagation();
            } else {
                ktrace!("capture: the keymap left the key to the focused element");
            }
        };
        let escape = move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            if let Some(ws) = weak_escape.upgrade() {
                Self::on_escape(&ws, event, window, cx);
            }
        };
        let title_bar = self.title_bar(&theme, window, cx);
        // ## m4b-tabdrag-1 fix round 2 (I-B): a moved tab's focus is this frame's to give (not
        // under a layer), then gone.
        let moved = self.focus_moved.take();
        self.focus_frame = moved.filter(|_| self.layers.is_empty());
        // ## m4b-demofix-9 fix round 1 (I2): the keyboard's way to the focused pane, likewise.
        // Fix round 2 (I-B): dropped only while the keyboard is in a layer (that layer gives
        // the focus back when it closes); (I-A) and only for the pane still focused.
        let to = self
            .keyboard_to
            .take()
            .filter(|to| *to == self.panes.focused && self.panes.panes.contains_key(to))
            .filter(|_| !self.keyboard_in_layer(window, cx));
        self.keyboard_frame = to.map(|pane| (pane, window.focused(cx)));
        // Fix round 2 (I-A, M-2): a wait no canvas can end any more (its pane closed or no
        // longer focused) goes. Otherwise a wait lasts from the render that made its canvas
        // until that canvas's task runs right after the frame: the focus events of that one
        // frame (a palette handing the focus back) cannot take the pane focus back, and
        // nothing else is held.
        // ## m4b-demofix-11 (F30, review M2): GPUI reports a focus lost only when the focus
        // leaves the drawn tree, not when it moves from one undrawn handle to another (a layer
        // handing it back to a closed tab's editor while another is focused nowhere). Every
        // render (a focus move re-renders) looks again: a focus the last frame did not draw
        // inside the workspace, with no layer open, gets the second look after this frame.
        if self.layers.is_empty() && !self.focus.contains_focused(window, cx) {
            self.keyboard_lost = Some(window.focused(cx).map(|f| f.downgrade()));
        }
        if let Some(waiting) = self.keyboard_wait.get()
            && (waiting != self.panes.focused || !self.panes.panes.contains_key(&waiting))
        {
            self.keyboard_wait.set(None);
        }
        let tiles = self.tiles_row(&theme, window, cx);
        self.focus_frame = None;
        self.keyboard_frame = None;
        let status_bar = self.status_bar(&theme, cx);
        let root = div()
            .id("workspace")
            .track_focus(&self.focus)
            // ## m4b-demofix-9 fix round 2 (M-4): the keyboard lands here when a pane it follows
            // has nothing to focus; named for assistive technology.
            .role(Role::Group)
            .aria_label(SharedString::from(WINDOW_TITLE))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(c.ground.to_hsla())
            .text_color(c.text.to_hsla())
            .capture_key_down(capture)
            .on_key_down(escape)
            // ## m4b-demofix-5 fix round 1 (I-1): the drags' window-level listeners.
            .child(Self::drag_listeners(cx))
            // ## m4b-demofix-11 (F30)
            .children(self.keyboard_lost_check(cx))
            // ## m4-t33d-fr1 (ruling R-T33d-5, named exception)
            .child(focus_home::frame_start())
            .child(title_bar)
            .child(tiles)
            .child(status_bar)
            // ## m4b-tabdrag-1 (R-TD-4; fix round 1, I1; fix round 2, m1): what a drop would
            // do, over the whole window (the drop may move every pane), below the layers; the
            // chip at the pointer; and the watch that plans again when the layout moved.
            .children(self.drop_previews(window, &theme, cx))
            .children(self.live_tab_drag().map(|d| {
                let (title, source) = self.tab_label(d.tab, cx);
                tab_drag::chip(d.pointer, title, source, &theme)
            }))
            .children(self.drag_watch(cx))
            // ## m4b-demofix-9 fix round 2 (I-B): the layers in one focus scope (no layout box
            // of its own: an absolute, full-size, non-interactive wrapper).
            .child(focus_scope(
                &self.layers_scope,
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .children(self.layers.elements(&theme, window)),
            ))
            .child(
                ToastStack::new()
                    .above(t.spacing.statusbar_height)
                    .inert(self.layers.has_modal()),
            );
        client_decorations(root.into_any_element(), window, &theme)
    }
}

/// The editor area of a console with no connection: the `editor_empty` hook's element, else
/// the M1 empty state. (## m3a-t01b-seams: `pub(crate)` for the console view stub.)
pub(crate) fn editor_empty(theme: &Theme, cx: &App) -> AnyElement {
    if let Some(element) = hooks(cx).editor_empty {
        return element(theme, cx);
    }
    tiles::empty_state(theme, tr(cx, ids::hv::EDITOR_EMPTY, NoArgs), "editor-empty")
        .into_any_element()
}

/// One language the switches offer.
struct LanguageChoice {
    tag: String,
    short_name: SharedString,
    native_name: SharedString,
    active: bool,
}

/// The stable and beta catalogs, the UI language's one marked active.
fn language_choices(cx: &App) -> Vec<LanguageChoice> {
    let Some(global) = cx.try_global::<L10nGlobal>() else {
        return Vec::new();
    };
    let ui = ui_language(cx);
    global
        .catalogs
        .locales()
        .iter()
        .filter(|l| l.status != Status::Experimental)
        .map(|l| LanguageChoice {
            tag: l.tag.to_string(),
            short_name: l.short_name.clone().into(),
            native_name: l.native_name.clone().into(),
            active: ui.as_ref().is_some_and(|u| u.language == l.tag.language),
        })
        .collect()
}

/// Switches the UI language to `tag` and saves it as `ui.language`.
pub(crate) fn set_language(cx: &mut App, tag: &str) {
    let settings = update_settings(cx, |s| s.ui.language = LanguagePref::Tag(tag.to_string()));
    switch_locale(cx, &settings).detach();
}

/// Applies `pref` and saves it as `ui.theme`.
pub(crate) fn set_theme(cx: &mut App, pref: ThemePref) {
    update_settings(cx, |s| s.ui.theme = pref);
    apply_theme(cx, pref);
}

/// The title bar's language control: a `Segmented` with one segment per catalog `short_name`
/// (11.5 px mono, DESIGN.md Segmented Controls). The names are catalog data, not messages, so the
/// segments are `Verbatim`; the tooltip and the accessible name of a segment is the language's
/// native name (the visible short name `TR` is announced as `Türkçe`). Focusable and keyboard-operable like every `Segmented`.
/// `inert` while a modal layer is open (the title bar ignores the pointer then).
fn language_switch(cx: &App, inert: bool) -> AnyElement {
    let mut group = Segmented::new("language-switch").mono(true).inert(inert);
    for choice in language_choices(cx) {
        let tag = choice.tag;
        group = group.item(SegmentItem {
            content: SegmentContent::Verbatim(choice.short_name),
            pressed: choice.active,
            a11y_name: Some(choice.native_name.clone()),
            tooltip: choice.native_name,
            on_click: Rc::new(move |_, _, cx| set_language(cx, &tag)),
        });
    }
    group.into_any_element()
}

/// The title bar's theme control: moon (dark) and sun (light).
fn theme_switch(theme: &Theme, cx: &App, inert: bool) -> AnyElement {
    let segment = |icon, pressed, tooltip, pref: ThemePref| SegmentItem {
        content: SegmentContent::Icon(icon),
        pressed,
        tooltip,
        a11y_name: None,
        on_click: Rc::new(move |_, _, cx| set_theme(cx, pref)),
    };
    Segmented::new("theme-switch")
        .inert(inert)
        .item(segment(
            IconName::Moon,
            theme.mode == ThemeMode::Dark,
            tr(cx, ids::hv::THEME_DARK, NoArgs),
            ThemePref::Dark,
        ))
        .item(segment(
            IconName::Sun,
            theme.mode == ThemeMode::Light,
            tr(cx, ids::hv::THEME_LIGHT, NoArgs),
            ThemePref::Light,
        ))
        .into_any_element()
}

/// The status bar's language toggle, `EN / TR` with the active language in bold; a click moves
/// to the next language.
fn status_language(theme: &Theme, cx: &App) -> AnyElement {
    let t = theme.tokens;
    let c = &t.colors;
    let choices = language_choices(cx);
    let next = choices
        .iter()
        .position(|l| l.active)
        .map_or(0, |i| (i + 1) % choices.len().max(1));
    let next_tag = choices.get(next).map(|l| l.tag.clone());
    let mut names = div().flex().flex_row().items_center();
    for (i, choice) in choices.into_iter().enumerate() {
        if i > 0 {
            names = names.child(
                div().mx(px(t.spacing.xs)).child(
                    Label::new(
                        "/",
                        TextSource::Data,
                        t.type_ramp.caption,
                        c.text_2.to_hsla(),
                    )
                    .id(("status-language-separator", i)),
                ),
            );
        }
        let mut style = t.type_ramp.caption;
        if choice.active {
            style.weight = 600;
        }
        let ink = if choice.active { c.text } else { c.text_2 };
        names = names.child(
            Label::new(choice.short_name, TextSource::Data, style, ink.to_hsla())
                .id(("status-language", i)),
        );
    }
    div()
        .id("status-language")
        .flex()
        .flex_row()
        .items_center()
        .gap(px(t.spacing.sm))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            if let Some(tag) = &next_tag {
                set_language(cx, tag);
            }
        })
        .child(
            Icon::new(IconName::Languages)
                .size(IconSize::Chrome)
                .color(c.text_2.to_hsla()),
        )
        .child(names)
        .into_any_element()
}

/// The invisible band around a Linux client-decorated window that resizes it.
const CSD_INSET_PX: f32 = 10.0;

/// Linux with client-side decorations (T8 carry-over): insets the window for its frame shadow,
/// draws the frame (a floating surface: radius, hairline, shadow) unless fully tiled, and adds
/// resize edges on the untiled sides. Elsewhere `root` is returned as is; the macOS title bar
/// drags through `start_window_move` in `TitleBar` itself.
fn client_decorations(root: AnyElement, window: &mut Window, theme: &Theme) -> AnyElement {
    if chrome_kind(window) != ChromeKind::LinuxClient {
        return root;
    }
    let Decorations::Client { tiling } = window.window_decorations() else {
        return root;
    };
    let inset = px(CSD_INSET_PX);
    window.set_client_inset(inset);
    let pad = |tiled: bool| if tiled { px(0.0) } else { inset };
    let all_tiled = tiling.top && tiling.bottom && tiling.left && tiling.right;
    let frame = if all_tiled {
        div().size_full().child(root)
    } else {
        popover_surface(theme)
            .size_full()
            .overflow_hidden()
            .child(root)
    };
    let edge = |edge: ResizeEdge| {
        div()
            .absolute()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            })
    };
    let mut edges: Vec<Div> = Vec::new();
    if !tiling.top {
        edges.push(
            edge(ResizeEdge::Top)
                .top_0()
                .left(inset)
                .right(inset)
                .h(inset)
                .cursor_ns_resize(),
        );
    }
    if !tiling.bottom {
        edges.push(
            edge(ResizeEdge::Bottom)
                .bottom_0()
                .left(inset)
                .right(inset)
                .h(inset)
                .cursor_ns_resize(),
        );
    }
    if !tiling.left {
        edges.push(
            edge(ResizeEdge::Left)
                .left_0()
                .top(inset)
                .bottom(inset)
                .w(inset)
                .cursor_ew_resize(),
        );
    }
    if !tiling.right {
        edges.push(
            edge(ResizeEdge::Right)
                .right_0()
                .top(inset)
                .bottom(inset)
                .w(inset)
                .cursor_ew_resize(),
        );
    }
    if !tiling.top && !tiling.left {
        edges.push(
            edge(ResizeEdge::TopLeft)
                .top_0()
                .left_0()
                .size(inset)
                .cursor_nwse_resize(),
        );
    }
    if !tiling.top && !tiling.right {
        edges.push(
            edge(ResizeEdge::TopRight)
                .top_0()
                .right_0()
                .size(inset)
                .cursor_nesw_resize(),
        );
    }
    if !tiling.bottom && !tiling.left {
        edges.push(
            edge(ResizeEdge::BottomLeft)
                .bottom_0()
                .left_0()
                .size(inset)
                .cursor_nesw_resize(),
        );
    }
    if !tiling.bottom && !tiling.right {
        edges.push(
            edge(ResizeEdge::BottomRight)
                .bottom_0()
                .right_0()
                .size(inset)
                .cursor_nwse_resize(),
        );
    }
    div()
        .relative()
        .size_full()
        .pt(pad(tiling.top))
        .pb(pad(tiling.bottom))
        .pl(pad(tiling.left))
        .pr(pad(tiling.right))
        .child(frame)
        .children(edges)
        .into_any_element()
}

#[cfg(test)]
mod validate_tests {
    use super::*;
    use hacivat_ui::panes::Pane;

    fn bounds() -> TileBounds {
        TileBounds {
            window: (1440.0, 900.0),
            top: 40.0,
            bottom: 24.0,
        }
    }

    fn console(id: u32, n: u32) -> SavedTab {
        SavedTab {
            id: TabId(id),
            kind: SavedKind::Console { n, profile: None },
        }
    }

    // ## m3a-t01b-seams

    /// A `workspace.json` as M2b wrote it: consoles without a binding (P12, P18).
    const M2B_WORKSPACE_JSON: &str = r#"{
        "tiles": {"explorer_w": 260.0, "conn_panel_h": 180.0, "editor_h": 420.0,
                  "inspector_w": 300.0, "explorer_visible": true},
        "panes": {"root": {"Leaf": 0}, "panes": {"0": {"tabs": [0, 1], "active": 1}},
                  "focused": 0},
        "tabs": [{"id": 0, "kind": "console", "n": 1},
                 {"id": 1, "kind": "registered", "name": "settings"}]
    }"#;

    fn first_console(s: &SavedState) -> &SavedKind {
        s.tabs
            .iter()
            .map(|t| &t.kind)
            .find(|k| matches!(k, SavedKind::Console { .. }))
            .expect("a console tab")
    }

    #[test]
    fn old_workspace_file_parses_with_the_new_console_field() {
        let s: SavedState = serde_json::from_str(M2B_WORKSPACE_JSON).unwrap();
        assert!(matches!(
            first_console(&s),
            SavedKind::Console {
                n: 1,
                profile: None
            }
        ));
    }

    #[test]
    fn a_console_binding_round_trips_and_an_unbound_one_writes_no_field() {
        let id: ProfileId = "6f1c2a4e-1d16-4a16-8a16-000000000016".parse().unwrap();
        let bound = SavedKind::Console {
            n: 2,
            profile: Some(id.to_string()),
        };
        let json = serde_json::to_string(&bound).unwrap();
        assert_eq!(serde_json::from_str::<SavedKind>(&json).unwrap(), bound);
        let unbound = serde_json::to_string(&SavedKind::Console {
            n: 1,
            profile: None,
        })
        .unwrap();
        assert!(!unbound.contains("profile"), "{unbound}");
        // A restored binding becomes the tab's; a garbled one restores the console unbound.
        let mut saved = two_panes();
        saved.tabs[0].kind = bound;
        saved.tabs[1].kind = SavedKind::Console {
            n: 3,
            profile: Some("not-a-uuid".into()),
        };
        let r = validate(saved, none, bounds()).unwrap();
        assert_eq!(
            r.tabs.get(&TabId(0)),
            Some(&TabKind::Console {
                n: 2,
                profile: Some(id)
            })
        );
        assert_eq!(
            r.tabs.get(&TabId(1)),
            Some(&TabKind::Console {
                n: 3,
                profile: None
            })
        );
    }

    fn two_panes() -> SavedState {
        let mut panes = PaneTree::new(TabId(0));
        panes.split(PaneId(0), Axis::Horizontal, TabId(1));
        SavedState {
            tiles: TileLayout::default(),
            panes,
            tabs: vec![console(0, 1), console(1, 2)],
        }
    }

    fn none(_: &str) -> Option<&'static str> {
        None
    }

    #[test]
    fn a_valid_state_is_kept() {
        let saved = two_panes();
        let r = validate(saved.clone(), none, bounds()).unwrap();
        assert_eq!(
            (r.panes, r.tiles, r.next_tab),
            (saved.panes, saved.tiles, 2)
        );
        assert_eq!(r.tabs.len(), 2);
    }

    #[test]
    fn tile_sizes_are_made_finite_and_fit_the_window() {
        let mut saved = two_panes();
        saved.tiles = TileLayout {
            explorer_w: f32::NAN,
            conn_panel_h: 1.0e9,
            editor_h: -5.0,
            inspector_w: f32::INFINITY,
            explorer_visible: true,
            // ## m3c-t38 (named exception): the new field.
            inspector_visible: false,
        };
        let t = validate(saved, none, bounds()).unwrap().tiles;
        assert_eq!(t.explorer_w, 276.0);
        assert_eq!(t.conn_panel_h, 900.0 - 40.0 - 24.0 - tiles::MIN_TILE_PX);
        assert_eq!(t.editor_h, tiles::MIN_TILE_PX);
        assert_eq!(t.inspector_w, 252.0);
    }

    #[test]
    fn a_missing_focused_pane_and_bad_indexes_are_repaired() {
        let mut saved = two_panes();
        saved.panes.focused = PaneId(9);
        saved.panes.panes.get_mut(&PaneId(0)).unwrap().active = 7;
        saved.panes.set_ratio(&[], 0.5);
        if let PaneNode::Split { ratio, .. } = &mut saved.panes.root {
            *ratio = f32::NAN;
        }
        let r = validate(saved, none, bounds()).unwrap();
        assert_eq!(r.panes.focused, PaneId(0));
        assert_eq!(r.panes.panes[&PaneId(0)].active, 0);
        assert!(matches!(r.panes.root, PaneNode::Split { ratio, .. } if ratio == 0.5));
    }

    #[test]
    fn inconsistent_states_are_rejected() {
        let mut extra_pane = two_panes();
        extra_pane.panes.panes.insert(
            PaneId(5),
            Pane {
                tabs: vec![],
                active: 0,
            },
        );
        assert!(validate(extra_pane, none, bounds()).is_err());

        let mut twice = two_panes();
        twice.tabs.push(console(1, 3));
        assert!(validate(twice, none, bounds()).is_err());

        let mut unknown = two_panes();
        unknown.tabs.pop();
        assert!(validate(unknown, none, bounds()).is_err());

        let mut exhausted = SavedState {
            tiles: TileLayout::default(),
            panes: PaneTree::new(TabId(u32::MAX)),
            tabs: vec![console(u32::MAX, 1)],
        };
        assert_eq!(
            validate(exhausted.clone(), none, bounds()),
            Err("the tab IDs are used up")
        );
        exhausted.panes = PaneTree::new(TabId(u32::MAX - 1));
        exhausted.tabs = vec![console(u32::MAX - 1, 1)];
        assert_eq!(
            validate(exhausted, none, bounds()).unwrap().next_tab,
            u32::MAX
        );
    }

    // ## m4b-demofix-5 (F22, R-DF-4)
    /// The panes' sides as the view lays a split `extent` px long out at `ratio`.
    fn sides(extent: f32, ratio: f32) -> (f32, f32) {
        (ratio * extent, extent - PANE_SEAM_PX - ratio * extent)
    }

    fn ratio_at(panes: &PaneTree, path: &[bool]) -> f32 {
        match panes.node_at(path) {
            Some(PaneNode::Split { ratio, .. }) => *ratio,
            other => panic!("no split at {path:?}: {other:?}"),
        }
    }

    /// A saved layout with panes under 120 px (an older build split them that far, F22) is
    /// repaired at load to the floor in the restored window, nested splits included; the
    /// centre column is the window less the explorer and its seam.
    #[test]
    fn an_over_narrow_saved_layout_is_repaired_to_120_px_panes() {
        use hacivat_ui::panes::MIN_PANE_PX;
        // pane 0 | (pane 1 | (pane 2 over pane 3)).
        let mut panes = PaneTree::new(TabId(0));
        let right = panes.split(PaneId(0), Axis::Horizontal, TabId(1));
        let inner = panes.split(right, Axis::Horizontal, TabId(2));
        panes.split(inner, Axis::Vertical, TabId(3));
        panes.set_ratio(&[], 0.9);
        panes.set_ratio(&[true], 0.9);
        panes.set_ratio(&[true, true], 0.1);
        let saved = SavedState {
            tiles: TileLayout::default(),
            panes,
            tabs: vec![console(0, 1), console(1, 2), console(2, 3), console(3, 4)],
        };
        let r = validate(saved, none, bounds()).unwrap();
        let centre = 1440.0 - 276.0 - 1.0;
        let (left, rest) = sides(centre, ratio_at(&r.panes, &[]));
        assert!(left >= MIN_PANE_PX, "{left}");
        assert!((rest - (2.0 * MIN_PANE_PX + 1.0)).abs() < 1e-2, "{rest}");
        let (mid, last) = sides(rest, ratio_at(&r.panes, &[true]));
        assert!((mid - MIN_PANE_PX).abs() < 1e-2, "{mid}");
        assert!((last - MIN_PANE_PX).abs() < 1e-2, "{last}");
        let (top, bottom) = sides(322.0, ratio_at(&r.panes, &[true, true]));
        assert!((top - MIN_PANE_PX).abs() < 1e-2, "{top}");
        assert!(bottom >= MIN_PANE_PX, "{bottom}");
        // A layout that fits is kept exactly, and (fix round 1, I-2) so is one the window
        // cannot hold at the floors, as the user left it (the view clips what does not fit).
        let mut fits = two_panes();
        fits.panes.set_ratio(&[], 0.37);
        let r = validate(fits.clone(), none, bounds()).unwrap();
        assert_eq!(r.panes, fits.panes);
        let mut tight = two_panes();
        tight.panes.set_ratio(&[], 0.3);
        tight.tiles.explorer_w = 560.0;
        let small = TileBounds {
            window: (300.0, 900.0),
            top: 40.0,
            bottom: 24.0,
        };
        let r = validate(tight, none, small).unwrap();
        assert_eq!(ratio_at(&r.panes, &[]), 0.3);
    }

    // ## m4b-demofix-5 fix round 1 (I-2)
    /// Four panes stacked in the default 322 px editor tile (an older build split them down to
    /// about 80 px, F22): at load the editor tile grows to hold them at the floor, and every
    /// pane is at least 120 px tall.
    #[test]
    fn stacked_panes_too_tall_for_the_editor_tile_are_repaired_at_load() {
        use hacivat_ui::panes::MIN_PANE_PX;
        let mut panes = PaneTree::new(TabId(0));
        let mut last = PaneId(0);
        for tab in 1..4 {
            last = panes.split(last, Axis::Vertical, TabId(tab));
        }
        let saved = SavedState {
            tiles: TileLayout::default(),
            panes,
            tabs: vec![console(0, 1), console(1, 2), console(2, 3), console(3, 4)],
        };
        assert_eq!(saved.tiles.editor_h, 322.0);
        let r = validate(saved, none, bounds()).unwrap();
        let floor = 4.0 * MIN_PANE_PX + 3.0 * PANE_SEAM_PX;
        // ## m4b-demofix-5 fix round 2 (N-2): drawn taller; the saved size is the user's.
        assert_eq!(r.tiles.editor_h, 322.0, "the saved size is kept");
        let drawn = room_for_panes(r.tiles, &r.panes, bounds());
        assert!(drawn.editor_h >= floor, "{}", drawn.editor_h);
        // Each pane down the chain: the first side of each split, then the last side.
        let mut extent = drawn.editor_h;
        let mut path = Vec::new();
        for _ in 0..3 {
            let (top, rest) = sides(extent, ratio_at(&r.panes, &path));
            assert!(top >= MIN_PANE_PX - 1e-2, "{path:?}: {top}");
            extent = rest;
            path.push(true);
        }
        assert!(extent >= MIN_PANE_PX - 1e-2, "the last pane: {extent}");
    }

    #[test]
    fn tabs_of_unregistered_kinds_are_closed() {
        let mut saved = two_panes();
        saved.tabs[1] = SavedTab {
            id: TabId(1),
            kind: SavedKind::Registered {
                name: "gone".to_string(),
            },
        };
        let r = validate(saved, none, bounds()).unwrap();
        assert_eq!(r.panes.panes.len(), 1);
        assert_eq!(r.tabs.keys().copied().collect::<Vec<_>>(), [TabId(0)]);
    }
}
