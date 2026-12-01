//! The command palette glue (§8.13, spec C18): ranks the registered actions for the query
//! (`rank_commands`) and hosts Task 11's `Palette` as the workspace layer `palette`.

use std::sync::Arc;

use hacivat_l10n::{MatchKind, MatchMode, SearchOpts, build_key, find, turkish_tolerant_for};
use hacivat_ui::actions::ActionRegistry;
use hacivat_ui::palette::{Palette, PaletteEvent, PaletteItem};
use hacivat_ui_core::gpui_surface::{
    App, AppContext as _, Context, Entity, Focusable, Global, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, WeakEntity, Window, div,
    px,
};
use hacivat_ui_core::keymap::Keymap;
use hacivat_ui_core::theme::Theme;

// ## m4b-demofix-4 (F18)
use crate::console::commands::CommandTarget;
use crate::l10n_global::{L10nGlobal, text_fn};
use crate::shell::keymap_state::shortcut_label;
use crate::shell::{ActiveKeymap, Layer, Workspace};

/// The palette's layer ID.
pub const PALETTE_LAYER: &str = "palette";
/// The palette's key context (pushed on the context stack while it is open).
pub const PALETTE_CONTEXT: &str = "Palette";
/// How many recently run commands are remembered for ranking.
const RECENT_MAX: usize = 20;

/// One action as the palette searches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandEntry {
    pub id: &'static str,
    /// The title in the UI language (`l10n.t_dynamic(title_id)`).
    pub title: SharedString,
    /// The English title (`l10n.t_english(title_id)`), the second search layer.
    pub english_title: SharedString,
    /// The bound chord as the platform shows it.
    pub keys: Option<SharedString>,
}

/// Commands run from the palette, most recent first.
#[derive(Debug, Clone, Default)]
pub struct RecentCommands(pub Vec<String>);

impl Global for RecentCommands {}

/// Ranks `entries` for `query` (F14, C18):
/// 1. matches on the localized title,
/// 2. then matches on the English title only,
/// 3. then matches on the action ID only.
///
/// Within a layer the match kind decides first (ExactWord > Prefix > Substring > Fuzzy), then
/// recency (`recent` is most recent first), then the score inside the kind (an earlier match
/// scores higher), then registry order. So a recently run command leads every command matched
/// the same way, not only exact score ties. An empty query lists every entry, recent first.
/// Only localized-title matches are highlighted.
pub fn rank_commands(
    query: &str,
    entries: &[CommandEntry],
    recent: &[String],
    opts: &SearchOpts,
) -> Vec<PaletteItem> {
    struct Ranked {
        layer: u8,
        kind: u8,
        recency: usize,
        score: u32,
        order: usize,
        item: PaletteItem,
    }
    let mut ranked: Vec<Ranked> = entries
        .iter()
        .enumerate()
        .filter_map(|(order, e)| {
            let (layer, m) = if let Some(m) = find(&build_key(&e.title, opts), query, opts) {
                (0, m)
            } else if let Some(m) = find(&build_key(&e.english_title, opts), query, opts) {
                (1, m)
            } else {
                (2, find(&build_key(e.id, opts), query, opts)?)
            };
            let item = PaletteItem {
                id: SharedString::new_static(e.id),
                title: e.title.clone(),
                keys: e.keys.clone(),
                highlight: if layer == 0 { m.ranges } else { Vec::new() },
            };
            Some(Ranked {
                layer,
                kind: kind_rank(m.kind),
                recency: recent.iter().position(|r| r == e.id).unwrap_or(usize::MAX),
                score: m.score,
                order,
                item,
            })
        })
        .collect();
    ranked.sort_by(|a, b| {
        a.layer
            .cmp(&b.layer)
            .then(a.kind.cmp(&b.kind))
            .then(a.recency.cmp(&b.recency))
            .then(b.score.cmp(&a.score))
            .then(a.order.cmp(&b.order))
    });
    ranked.into_iter().map(|r| r.item).collect()
}

/// The match kinds best first.
fn kind_rank(kind: MatchKind) -> u8 {
    match kind {
        MatchKind::ExactWord => 0,
        MatchKind::Prefix => 1,
        MatchKind::Substring => 2,
        MatchKind::Fuzzy => 3,
    }
}

/// The enabled registered actions, titled in the UI language with their bound keys.
pub fn command_entries(cx: &App) -> Vec<CommandEntry> {
    command_entries_for(None, cx)
}

// ## m4b-demofix-4 (F18)
/// [`command_entries`] with the editor and find commands enabled for `target` (what the
/// palette was opened over; its focus is the palette field's while the palette is open).
pub fn command_entries_for(target: Option<&CommandTarget>, cx: &App) -> Vec<CommandEntry> {
    let enabled: Vec<&'static str> = crate::console::commands::with_command_target(target, || {
        cx.try_global::<ActionRegistry>()
            .map(|reg| {
                reg.all()
                    .iter()
                    .filter(|d| (d.enabled)(cx))
                    .map(|d| d.id)
                    .collect()
            })
            .unwrap_or_default()
    });
    let (Some(reg), Some(global)) = (
        cx.try_global::<ActionRegistry>(),
        cx.try_global::<L10nGlobal>(),
    ) else {
        return Vec::new();
    };
    reg.all()
        .iter()
        .filter(|d| enabled.contains(&d.id))
        // ## m3c-t40 fix round 1 (m6): Tab's grid commands keep their keys, not a palette row.
        .filter(|d| !hacivat_ui_grid::commands::hidden_in_palette(d.id))
        .map(|d| CommandEntry {
            id: d.id,
            // ## m4b-t13-explorer (named exception, carries-w1 T13 m9): titles that differ per
            // host (`hv-cmd-scripts-reveal`, `hv-cmd-scripts-trash`) select on `$os`; every
            // other title ignores the argument.
            title: global
                .l10n
                .t_dynamic(
                    d.title_id,
                    vec![(
                        "os",
                        hacivat_l10n::ArgValue::Text(crate::scripts::file_ops::host_os().into()),
                    )],
                )
                .into(),
            english_title: global.l10n.t_english(d.title_id).into(),
            keys: shortcut_label(cx, d.id).map(Into::into),
        })
        .collect()
}

/// The search options for the UI language: fuzzy, Turkish-tolerant for Turkish users (D-074).
pub fn search_opts(cx: &App) -> SearchOpts {
    let turkish_tolerant = cx.try_global::<L10nGlobal>().is_some_and(|g| {
        let rt = g.l10n.snapshot();
        let ui = rt
            .ui_chain
            .first()
            .map(ToString::to_string)
            .unwrap_or_default();
        turkish_tolerant_for(&ui, &rt.format.format_locale)
    });
    SearchOpts {
        turkish_tolerant,
        mode: MatchMode::Fuzzy,
    }
}

// ## m4b-demofix-4 (F18): `target`, what the palette was opened over.
fn ranked(query: &str, target: Option<&CommandTarget>, cx: &App) -> Vec<PaletteItem> {
    let recent = cx
        .try_global::<RecentCommands>()
        .map(|r| r.0.clone())
        .unwrap_or_default();
    rank_commands(
        query,
        &command_entries_for(target, cx),
        &recent,
        &search_opts(cx),
    )
}

/// The rows of `items` again, in the same order, with titles and keys in the current language
/// and keymap (a language switch keeps the query and the rows, F16).
// ## m4b-demofix-4 (F18): `target`, what the palette was opened over.
fn relabelled(
    items: &[PaletteItem],
    query: &str,
    target: Option<&CommandTarget>,
    cx: &App,
) -> Vec<PaletteItem> {
    let entries = command_entries_for(target, cx);
    let opts = search_opts(cx);
    items
        .iter()
        .filter_map(|item| {
            let e = entries.iter().find(|e| item.id == e.id)?;
            let highlight = find(&build_key(&e.title, &opts), query, &opts)
                .map(|m| m.ranges)
                .unwrap_or_default();
            Some(PaletteItem {
                id: item.id.clone(),
                title: e.title.clone(),
                keys: e.keys.clone(),
                highlight,
            })
        })
        .collect()
}

fn remember(cx: &mut App, id: &str) {
    let recent = &mut cx.default_global::<RecentCommands>().0;
    recent.retain(|r| r != id);
    recent.insert(0, id.to_string());
    recent.truncate(RECENT_MAX);
}

/// The open palette host (one per app in M1).
#[derive(Default)]
struct OpenPalette(Option<WeakEntity<PaletteHost>>);

impl Global for OpenPalette {}

/// The layer view around the `Palette`: places it under the title bar and keeps its rows in
/// the current language and keymap.
pub struct PaletteHost {
    palette: Entity<Palette>,
    // ## m3c-t41-chrome
    /// The editor that had the focus when the palette opened: its commands run in it.
    /// ## m4b-demofix-4 (F18 fix round 1): or the console find field that had it.
    target: CommandTarget,
    /// The localization generation and keymap the rows were built with.
    built_with: (u64, Option<Arc<Keymap>>),
    _subscription: Subscription,
}

fn signature(cx: &App) -> (u64, Option<Arc<Keymap>>) {
    (
        cx.try_global::<L10nGlobal>()
            .map_or(0, |g| g.l10n.generation()),
        cx.try_global::<ActiveKeymap>().map(|a| a.keymap.clone()),
    )
}

impl PaletteHost {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let palette =
            cx.new(|cx| Palette::new(cx, text_fn(hacivat_l10n::ids::hv::TITLEBAR_PALETTE)));
        // ## m3c-t41-chrome; m4b-demofix-4 (F18): read before the palette's field takes the
        // focus, and every listing reads the editor commands for it.
        let target = CommandTarget::capture(cx);
        let items = ranked("", Some(&target), cx);
        palette.update(cx, |p, _| p.set_items(items));
        let subscription = cx.subscribe_in(
            &palette,
            window,
            |this, palette, event: &PaletteEvent, window, cx| match event {
                PaletteEvent::QueryChanged(query) => {
                    // ## m4b-demofix-4 (F18)
                    let items = ranked(query, Some(&this.target), cx);
                    palette.update(cx, |p, cx| {
                        p.set_items(items);
                        cx.notify();
                    });
                }
                PaletteEvent::Confirmed(id) => {
                    // ## m3c-t41-chrome: an editor command runs in the editor the palette was
                    // opened over: its focus comes back first, and it is the focused editor
                    // again before the command is dispatched (the focus event itself arrives
                    // with the next frame).
                    // ## m4b-demofix-4 (F18 fix round 1): and it runs for the palette's target
                    // (the editor, or the find field), whatever the focus says by then.
                    let target = this.target.clone();
                    close_palette(window, cx);
                    remember(cx, id);
                    let id = id.clone();
                    window.defer(cx, move |window, cx| {
                        if let Some(editor) = target.editor() {
                            let handle = editor.read(cx).focus_handle(cx);
                            window.focus(&handle, cx);
                            cx.set_global(hacivat_ui_editor::FocusedEditor(Some(
                                editor.downgrade(),
                            )));
                        }
                        crate::console::commands::with_command_target(Some(&target), || {
                            ActionRegistry::run(&id, window, cx)
                        });
                    });
                }
                PaletteEvent::Dismissed => close_palette(window, cx),
            },
        );
        Self {
            palette,
            // ## m3c-t41-chrome
            target,
            built_with: signature(cx),
            _subscription: subscription,
        }
    }
}

impl Render for PaletteHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = signature(cx);
        if now != self.built_with {
            self.built_with = now;
            let p = self.palette.read(cx);
            // ## m4b-demofix-4 (F18)
            let items = relabelled(p.items(), &p.query(), Some(&self.target), cx);
            self.palette.update(cx, |p, _| p.set_items(items));
        }
        let t = Theme::get(cx).tokens;
        // The completion popup's list plus detail width (DESIGN.md), inside the window.
        let width = (t.spacing.completion_list_width + t.spacing.completion_detail_width)
            .min(f32::from(window.viewport_size().width) - 2.0 * t.spacing.lg);
        div()
            .absolute()
            .top(px(t.spacing.titlebar_height + t.spacing.sm))
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("palette-layer")
                    // ## m4b-demofix-9 fix round 1 (C1): a row over a pane is the palette's.
                    .occlude()
                    .w(px(width.max(0.0)))
                    .on_mouse_down_out(cx.listener(|_, _, window, cx| close_palette(window, cx)))
                    .child(self.palette.clone()),
            )
    }
}

/// The open palette view, if any.
pub fn open_palette_view(cx: &App) -> Option<Entity<Palette>> {
    let host = cx.try_global::<OpenPalette>()?.0.as_ref()?.upgrade()?;
    Some(host.read(cx).palette.clone())
}

/// `workspace.command_palette`: pushes the palette as layer `palette` (context `Palette`) with
/// every enabled action listed, and focuses its query. An open palette just takes the focus.
pub fn open_palette(window: &mut Window, cx: &mut App) {
    let Some(ws) = window.root::<Workspace>().flatten() else {
        return;
    };
    if ws.read(cx).layer_ids().contains(&PALETTE_LAYER) {
        if let Some(p) = open_palette_view(cx) {
            let focus = p.focus_handle(cx);
            window.focus(&focus, cx);
        }
        return;
    }
    let host = cx.new(|cx| PaletteHost::new(window, cx));
    let focus = host.read(cx).palette.focus_handle(cx);
    ws.update(cx, |ws, cx| {
        ws.push_layer(
            Layer {
                id: PALETTE_LAYER,
                context: PALETTE_CONTEXT,
                view: host.clone().into(),
                restore_focus: None,
                modal: false,
            },
            window,
            cx,
        );
    });
    window.focus(&focus, cx);
    cx.set_global(OpenPalette(Some(host.downgrade())));
}

/// Pops the palette when it is the topmost layer (focus goes back to where it was).
fn close_palette(window: &mut Window, cx: &mut App) {
    let Some(ws) = window.root::<Workspace>().flatten() else {
        return;
    };
    if ws.read(cx).layer_ids().last() == Some(&PALETTE_LAYER) {
        ws.update(cx, |ws, cx| ws.pop_layer(window, cx));
    }
}
