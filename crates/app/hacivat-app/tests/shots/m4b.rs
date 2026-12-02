// ## m4b-t11-editor
//! The M4b shots (`design/m4b-scripts`), each at 1280x800 and the 960x600 minimum, in every
//! locale and theme, after every M4 shot. Task 11's two states of surface 9: the T2 read-only
//! preview's banner, and the 20–100 MB paste question. Later M4b tasks add theirs below their
//! own block headers.
//!
//! How a state is reached: [`M4b::open`] saves a development profile (an M2a fake: nothing
//! connects); [`M4b::steps`] opens a console over the fixture text and puts the editor in the
//! state, each step waiting until the state is shown.
#![cfg_attr(not(unix), allow(dead_code, unused_imports, unused_variables))]

use hacivat_app::connections::ConnectionsModel;
use hacivat_app::console::view::fixtures as console_fixtures;
use hacivat_app::shell::Workspace;
use hacivat_proto::{DbmsKind, EnvTag, ProfileId};
use hacivat_session::profile::{Profile, ProfileDraft, ProfileEndpoint};
use hacivat_ui::dialog::DialogSize;
use hacivat_ui_core::gpui_surface::{App, Focusable as _, Role, Window};
use hacivat_ui_editor::large_file::preview_cut;
use hacivat_ui_editor::{PreviewSpec, Tier, TierLimits, clipboard};

use super::m3a::{Step, editor_in, step};

/// The profile the states open their console under.
const DEV: &str = "orders-dev";

/// One M4b state (a shot surface), named after its `design/m4b-scripts` surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum M4b {
    // 9 · Large files
    /// A 148 MB dump open as a T2 preview of its first 2.5 MB: the banner above the text.
    T2Preview,
    /// "Paste 42.6 MB?": the 420 px question, Cancel focused.
    PasteConfirm,
    // ## m4b-t13-explorer: surfaces 1, 2 and 11.
    // 1 · Scripts node
    /// The library under orders-prod: "shared", the `@production` folder with its red mark,
    /// the git badges (M and N amber, C ink, the folder dot), counts.
    ScriptsProd,
    /// The same library under orders-staging: no `@production`, its own count.
    ScriptsStaging,
    // 2 · Context menus
    /// A file row's menu (Open, Open under another connection… (## m4b-t15-goto: enabled,
    /// orders-prod also shows the file), Rename F2, Move to Trash, Reveal, Copy path, Copy
    /// relative path).
    ScriptsFileMenu,
    // 11 · Library diagnostics popover
    /// The problems row's popover: an unknown `@prod` folder, said in plain words.
    ScriptsDiagnostics,
    // ## m4b-t13-explorer fix round 1 (review m7)
    /// The name field over a file row, with a refused name and its reason under it.
    ScriptsNameField,
    /// A Scripts row's tooltip (count, "shared") over a tree with a link pointing outside.
    ScriptsTooltip,
    /// MySQL (under the non-default database `kampanya`) and SQLite (above `main`).
    ScriptsEngines,
    /// The "Moved to Trash" toast.
    ScriptsTrashed,
    // ## m4b-t13-explorer
    // ## m4b-t14-tabs: surfaces 5, 6, 6b and the Run refusal (`design/m4b-scripts`).
    /// Surface 5: one file open under orders-prod and under orders-staging, two tabs (N1: they
    /// collapse at 960 without overlapping), the staging one active.
    ScriptTabs,
    /// Surface 6: a dirty tab whose file changed on disk ("Changed on disk": Reload, Keep mine).
    ScriptChanged,
    /// Surface 6: "Deleted on disk" (Save, Close tab).
    ScriptDeleted,
    /// Surface 6: "No longer listed under this connection", with "Open under another
    /// connection…" disabled and its reason (N2).
    ScriptUnlisted,
    /// Surface 5: the MySQL Run refusal naming both databases.
    ScriptRunRefused,
    /// Surface 5: the connection the tab was opened under was deleted (unbound, runs nothing).
    ScriptRemoved,
    /// Surface 6b: "Save changes to …?" (Don't save · Save · Cancel focused).
    ScriptUnsaved,
    /// Surface 5, connected (fix round 1, minor 12): a script tab under the production
    /// connection, connected: the capsule, the hairline and the status segment follow it.
    ScriptConnectedProd,
    // ## m4b-t14-tabs
    // ## m4b-t15-goto: surface 7 (`design/m4b-scripts`).
    /// Go to script's results for the empty query: names, folders (the `@production` one with
    /// its mark), libraries.
    GotoResults,
    /// The chooser for a file three connections show, no tab active: dev active, production
    /// last and never preselected ("Production is never chosen for you.").
    GotoChooser,
    /// The chooser for a `@production` file: production only, no row active.
    GotoProdOnly,
    /// The chooser with a production tab active: production first, "current", and active.
    GotoFocusedProd,
    /// The chooser for a file no connection shows: "Open without a connection".
    GotoNoCandidate,
    // ## m4b-t15-goto
    // ## m4b-t16-attach: surfaces 3 and 4.
    /// Surface 3: a new library from orders-prod's database, name and aliases typed: the exact
    /// `.hacivat/workspace.toml` it writes, and where it will show.
    AttachNew,
    /// Surface 3: a folder with a teammate's `workspace.toml` (comments kept, read only).
    AttachFound,
    /// Surface 3: "Show a script library under orders_p", the share box ticked: the edited file
    /// with the added line on the selection tint.
    MapShare,
    /// Surface 4: Settings › Script libraries: a watched library with a local mapping and one
    /// checked every 2 seconds by choice.
    LibrarySettings,
    /// Surface 4: "Remove orders-scripts from Hacivat?" (Remove Default, Cancel focused).
    LibraryRemove,
    // ## m4b-t16-attach
    // ## m4b-t17-secrets-ui: surface 8.
    /// Surface 8: a script with three secret-like lines (password, connection URL, token) and an
    /// allow-marked one: the gutter's key glyphs, the connection URL line's tooltip open
    /// (a comment line: no gutter ▶ covers its key, fix round 1).
    SecretGutter,
    /// Surface 8: ⌘S on it in a git library: "3 lines in create_reader.sql look like secrets",
    /// the lines and kinds, the commit sentence and the hints; Cancel focused.
    SecretDialog,
    // ## m4b-t17-secrets-ui
    // ## m4b-t18-run-as-script: surface 9's Run as script (NOTES 9; the strip's states).
    /// A T2 preview with Run as script as the toolbar's one Primary (plain Run is absent).
    RunAsScriptReady,
    /// The strip while it runs: the amber marker, "Running as script", statements sent, the
    /// line, the bytes read of the file, the clock and Stop.
    RunAsScriptRunning,
    /// The strip after a statement failed: "Stopped at statement 1,205: ..." and Close.
    RunAsScriptFailed,
    /// The strip after Stop: "Stopped after 1,204 statements. ..." and Close.
    RunAsScriptCancelled,
    /// A statement's confirmation in a streamed run: Execute all and Skip all in open-ended
    /// words (T12 m4).
    RunAsScriptConfirm,
    // ## m4b-t18-run-as-script
    // ## m4b-t21-shots: surfaces 10 and 12, the rest of 5 and 6, and the cross-surface state.
    /// Surface 10: a file that is not UTF-8: "tr_rapor.sql isn't UTF-8 text." with its
    /// encodings in place of the text.
    ScriptEncoding,
    /// Surface 12: on launch, the recovered tab's notice (Save, Discard…) and the sticky
    /// "Recovered unsaved changes to 2 scripts" toast.
    ScriptRecovered,
    /// Surface 6: "Reload" asks first: "Discard your edits and reload orders_report.sql?"
    /// (Discard and reload Danger, isolated; Cancel focused).
    ScriptReloadAsk,
    /// Surface 5, controller ruling (d): a 47-character connection, two tabs; the connection
    /// part of a script tab's title never ellipsizes.
    ScriptLongConnection,
    /// The cross-surface state (plan Task 21): a script tab on production, connected, with the
    /// T2 banner, the Run-as-script strip, the find bar and the "Changed on disk" bar open at
    /// once; at 960 the capsule, the hairline and the environment cell stay whole (the M3c
    /// narrow-toolbar rule).
    CrossNarrowProd,
    // ## m4b-t21-shots
    // ## m4b-t22-pre fix round 1 (T22-pre review I3, m2; ruling R-T22-1)
    /// Two notices under a running strip on production: "Recovered unsaved changes" came first,
    /// then "Deleted on disk". The most severe notice comes first under a strip and keeps its
    /// title and buttons (check (s)); in arrival order its title was hidden at 960.
    RunNoticesSevere,
    // ## m4b-tabdrag-1 (R-TD-4): a tab held in a drag over each kind of target, the skeleton
    // preview settled.
    /// Along its own strip, to the front: the gap there holds the ghost tab, the others slid
    /// aside.
    TabDragStrip,
    /// Over the right edge of the other pane: that pane drawn split evenly, the new half the
    /// skeleton pane (a strip with the ghost tab, body bars), the kept half dimmed.
    TabDragEdge,
    /// Over the centre of the other pane: that pane outlined, the ghost tab at the end of its
    /// strip.
    TabDragCenter,
    /// Over the left edge of a pane too narrow to split (R-DF-4): the zone drawn refused.
    TabDragRefused,
    // ## xtb-t5-shots: the explorer toolbar, its overflow, the menus and the engine marks
    // (`docs/superpowers/specs/2026-12-01-explorer-toolbar-design.md`; `xtb` below).
    Xtb(xtb::Xtb),
}

/// Every M4b state, in shot order.
// ## m4b-t22-pre fix round 1 (named exception): its one state after Task 21's.
// ## m4b-t13-explorer: Task 13's four after Task 11's two.
// ## m4b-t13-explorer fix round 1 (review m7): and its four more.
// ## m4b-t14-tabs (named exception): Task 14's states after Task 11's.
// ## m4b-t15-goto (named exception): Task 15's five after them.
// ## m4b-t16-attach (named exception): Task 16's five after Task 14's.
// ## m4b-t17-secrets-ui (named exception): Task 17's two after Task 16's.
// ## m4b-t18-run-as-script (named exception): Task 18's five after Task 17's.
// ## m4b-t21-shots (named exception): Task 21's five after Task 18's.
// ## m4b-tabdrag-1 (named exception): its four after the T22-pre one.
// ## xtb-t5-shots (named exception): the explorer toolbar's eight after the tab drag's.
pub(super) const M4B_STATES: [M4b; 53] = [
    M4b::T2Preview,
    M4b::PasteConfirm,
    M4b::ScriptsProd,
    M4b::ScriptsStaging,
    M4b::ScriptsFileMenu,
    M4b::ScriptsDiagnostics,
    M4b::ScriptsNameField,
    M4b::ScriptsTooltip,
    M4b::ScriptsEngines,
    M4b::ScriptsTrashed,
    M4b::ScriptTabs,
    M4b::ScriptChanged,
    M4b::ScriptDeleted,
    M4b::ScriptUnlisted,
    M4b::ScriptRunRefused,
    M4b::ScriptRemoved,
    M4b::ScriptUnsaved,
    M4b::ScriptConnectedProd,
    // ## m4b-t15-goto
    M4b::GotoResults,
    M4b::GotoChooser,
    M4b::GotoProdOnly,
    M4b::GotoFocusedProd,
    M4b::GotoNoCandidate,
    // ## m4b-t16-attach
    M4b::AttachNew,
    M4b::AttachFound,
    M4b::MapShare,
    M4b::LibrarySettings,
    M4b::LibraryRemove,
    // ## m4b-t17-secrets-ui
    M4b::SecretGutter,
    M4b::SecretDialog,
    // ## m4b-t18-run-as-script
    M4b::RunAsScriptReady,
    M4b::RunAsScriptRunning,
    M4b::RunAsScriptFailed,
    M4b::RunAsScriptCancelled,
    M4b::RunAsScriptConfirm,
    // ## m4b-t21-shots
    M4b::ScriptEncoding,
    M4b::ScriptRecovered,
    M4b::ScriptReloadAsk,
    M4b::ScriptLongConnection,
    M4b::CrossNarrowProd,
    // ## m4b-t22-pre fix round 1
    M4b::RunNoticesSevere,
    // ## m4b-tabdrag-1
    M4b::TabDragStrip,
    M4b::TabDragEdge,
    M4b::TabDragCenter,
    M4b::TabDragRefused,
    // ## xtb-t5-shots
    M4b::Xtb(xtb::Xtb::Toolbar),
    M4b::Xtb(xtb::Xtb::ToolbarTip),
    M4b::Xtb(xtb::Xtb::ToolbarNarrow),
    M4b::Xtb(xtb::Xtb::ToolbarMin),
    M4b::Xtb(xtb::Xtb::ConnMenu),
    M4b::Xtb(xtb::Xtb::SchemaMenu),
    M4b::Xtb(xtb::Xtb::EngineMarks),
    M4b::Xtb(xtb::Xtb::DialogEngineMarks),
];

/// The preview's file: 148 MB (the mock's).
const T2_TOTAL: u64 = 148 << 20;
/// The paste the question is about (42.6 MB) and the document it would make (61.0 MB).
const PASTE_BYTES: u64 = 44_669_747;
const PASTE_TOTAL: u64 = 63_963_136;
/// The script the paste question is over.
const PASTED_INTO: &str =
    "-- müşteri raporu\nSELECT id, city, total\nFROM orders\nWHERE city = 'İzmir';\n";

impl M4b {
    pub(super) fn name(self) -> &'static str {
        match self {
            M4b::T2Preview => "m4b-editor-t2-preview",
            M4b::PasteConfirm => "m4b-editor-paste-confirm",
            // ## m4b-t13-explorer
            M4b::ScriptsProd => "m4b-scripts-tree-prod",
            M4b::ScriptsStaging => "m4b-scripts-tree-staging",
            M4b::ScriptsFileMenu => "m4b-scripts-file-menu",
            M4b::ScriptsDiagnostics => "m4b-scripts-diagnostics",
            // ## m4b-t13-explorer fix round 1
            M4b::ScriptsNameField => "m4b-scripts-name-field",
            M4b::ScriptsTooltip => "m4b-scripts-row-tooltip",
            M4b::ScriptsEngines => "m4b-scripts-mysql-sqlite",
            M4b::ScriptsTrashed => "m4b-scripts-trashed",
            // ## m4b-t14-tabs
            M4b::ScriptTabs => "m4b-script-tabs",
            M4b::ScriptChanged => "m4b-script-changed",
            M4b::ScriptDeleted => "m4b-script-deleted",
            M4b::ScriptUnlisted => "m4b-script-unlisted",
            M4b::ScriptRunRefused => "m4b-script-run-refused",
            M4b::ScriptRemoved => "m4b-script-removed",
            M4b::ScriptUnsaved => "m4b-script-unsaved",
            M4b::ScriptConnectedProd => "m4b-script-connected-prod",
            // ## m4b-t15-goto
            M4b::GotoResults => "m4b-goto-results",
            M4b::GotoChooser => "m4b-goto-chooser",
            M4b::GotoProdOnly => "m4b-goto-chooser-prod-only",
            M4b::GotoFocusedProd => "m4b-goto-chooser-prod-focused",
            M4b::GotoNoCandidate => "m4b-goto-chooser-no-candidate",
            // ## m4b-t16-attach
            M4b::AttachNew => "m4b-scripts-attach-new",
            M4b::AttachFound => "m4b-scripts-attach-found",
            M4b::MapShare => "m4b-scripts-map-share",
            M4b::LibrarySettings => "m4b-scripts-settings",
            M4b::LibraryRemove => "m4b-scripts-settings-remove",
            // ## m4b-t17-secrets-ui
            M4b::SecretGutter => "m4b-script-secret-gutter",
            M4b::SecretDialog => "m4b-script-secret-save",
            // ## m4b-t18-run-as-script
            M4b::RunAsScriptReady => "m4b-run-as-script-ready",
            M4b::RunAsScriptRunning => "m4b-run-as-script-running",
            M4b::RunAsScriptFailed => "m4b-run-as-script-failed",
            M4b::RunAsScriptCancelled => "m4b-run-as-script-cancelled",
            M4b::RunAsScriptConfirm => "m4b-run-as-script-confirm",
            // ## m4b-t21-shots
            M4b::ScriptEncoding => "m4b-script-encoding",
            M4b::ScriptRecovered => "m4b-script-recovered",
            M4b::ScriptReloadAsk => "m4b-script-reload-ask",
            M4b::ScriptLongConnection => "m4b-script-long-connection",
            M4b::CrossNarrowProd => "m4b-script-cross-prod",
            // ## m4b-t22-pre fix round 1
            M4b::RunNoticesSevere => "m4b-script-run-notices",
            // ## m4b-tabdrag-1
            M4b::TabDragStrip => "m4b-tabdrag-strip",
            M4b::TabDragEdge => "m4b-tabdrag-edge",
            M4b::TabDragCenter => "m4b-tabdrag-center",
            M4b::TabDragRefused => "m4b-tabdrag-refused",
            // ## xtb-t5-shots
            M4b::Xtb(s) => s.name(),
        }
    }

    /// Proof that the state is on screen (a label from this file, with this text).
    pub(super) fn marker(self) -> (&'static str, Option<&'static str>) {
        match self {
            M4b::T2Preview => ("#editor-t2-title", None),
            M4b::PasteConfirm => ("hacivat-ui/src/dialog.rs:", None),
            // ## m4b-t13-explorer
            M4b::ScriptsProd => (ROW, Some("drop_old.sql")),
            M4b::ScriptsStaging | M4b::ScriptsFileMenu => (ROW, Some("haftalık_rapor.sql")),
            M4b::ScriptsDiagnostics => ("hacivat-ui/src/explain.rs:", None),
            // ## m4b-t13-explorer fix round 1
            M4b::ScriptsNameField => ("hacivat-app/src/scripts/file_ops.rs:", None),
            M4b::ScriptsTooltip => ("hacivat-ui/src/popover.rs:", None),
            M4b::ScriptsEngines => (ROW, Some("kampanya_raporu.sql")),
            M4b::ScriptsTrashed => ("hacivat-ui/src/toast.rs:", None),
            // ## m4b-t14-tabs
            M4b::ScriptTabs | M4b::ScriptConnectedProd => ("#tab-title", None),
            M4b::ScriptUnsaved => ("hacivat-ui/src/dialog.rs:", None),
            M4b::ScriptChanged
            | M4b::ScriptDeleted
            | M4b::ScriptUnlisted
            | M4b::ScriptRunRefused
            | M4b::ScriptRemoved => ("hacivat-ui/src/notice.rs:", None),
            // ## m4b-t15-goto
            M4b::GotoResults => (GOTO, Some("daily_revenue.sql")),
            M4b::GotoChooser | M4b::GotoProdOnly | M4b::GotoFocusedProd => {
                (GOTO, Some("orders-prod"))
            }
            M4b::GotoNoCandidate => (GOTO, None),
            // ## m4b-t16-attach
            M4b::AttachNew | M4b::AttachFound => ("#scripts-attach-file-path", None),
            M4b::MapShare => ("#scripts-map-subtitle", None),
            M4b::LibrarySettings => ("#button-label-scripts-set-attach", None),
            M4b::LibraryRemove => ("hacivat-ui/src/dialog.rs:", None),
            // ## m4b-t17-secrets-ui
            M4b::SecretGutter => (t17::TIP, None),
            M4b::SecretDialog => ("hacivat-ui/src/dialog.rs:", None),
            // ## m4b-t18-run-as-script
            M4b::RunAsScriptReady => ("#button-label-console-run-as-script", None),
            M4b::RunAsScriptRunning => ("#script-run-state", None),
            M4b::RunAsScriptFailed | M4b::RunAsScriptCancelled => ("#script-run-end", None),
            M4b::RunAsScriptConfirm => ("#confirm-open-ended-scope", None),
            // ## m4b-t21-shots
            M4b::ScriptEncoding => ("hacivat-ui/src/notice.rs:", None),
            M4b::ScriptRecovered => ("hacivat-ui/src/toast.rs:", None),
            M4b::ScriptReloadAsk => ("hacivat-ui/src/dialog.rs:", None),
            M4b::ScriptLongConnection => ("#tab-title", None),
            M4b::CrossNarrowProd => ("#script-run-state", None),
            // ## m4b-t22-pre fix round 1
            M4b::RunNoticesSevere => ("#script-run-state", None),
            // ## m4b-tabdrag-1: the chip that follows the pointer.
            M4b::TabDragStrip | M4b::TabDragEdge | M4b::TabDragCenter | M4b::TabDragRefused => {
                ("#tab-drag-chip-title", None)
            }
            // ## xtb-t5-shots
            M4b::Xtb(s) => s.marker(),
        }
    }

    /// Labels (`#id`) that must be visible too.
    pub(super) fn also_shown(self) -> &'static [&'static str] {
        match self {
            M4b::T2Preview => &["#editor-t2-body"],
            M4b::PasteConfirm => &[],
            // ## m4b-t13-explorer
            M4b::ScriptsFileMenu => &["#menu-item-label"],
            M4b::ScriptsProd | M4b::ScriptsStaging | M4b::ScriptsDiagnostics => &[],
            M4b::ScriptsNameField
            | M4b::ScriptsTooltip
            | M4b::ScriptsEngines
            | M4b::ScriptsTrashed => &[],
            // ## m4b-t14-tabs
            M4b::ScriptChanged
            | M4b::ScriptDeleted
            | M4b::ScriptUnlisted
            | M4b::ScriptRunRefused
            | M4b::ScriptRemoved
            | M4b::ScriptTabs
            | M4b::ScriptConnectedProd
            | M4b::ScriptUnsaved => &[],
            // ## m4b-t15-goto
            M4b::GotoResults
            | M4b::GotoChooser
            | M4b::GotoProdOnly
            | M4b::GotoFocusedProd
            | M4b::GotoNoCandidate => &[],
            // ## m4b-t16-attach
            M4b::AttachNew => &["#scripts-attach-file-line-0"],
            M4b::AttachFound => &["#scripts-attach-found-head"],
            M4b::MapShare => &["#scripts-attach-file-line-0"],
            M4b::LibrarySettings | M4b::LibraryRemove => &[],
            // ## m4b-t17-secrets-ui
            M4b::SecretGutter => &[],
            M4b::SecretDialog => &["#scripts-secret-line-0", "#scripts-secret-git"],
            // ## m4b-t18-run-as-script
            M4b::RunAsScriptReady => &["#editor-t2-title"],
            M4b::RunAsScriptRunning => {
                &["#script-run-sent", "#script-run-line", "#script-run-read"]
            }
            M4b::RunAsScriptFailed | M4b::RunAsScriptCancelled | M4b::RunAsScriptConfirm => &[],
            // ## m4b-t21-shots
            M4b::ScriptEncoding | M4b::ScriptReloadAsk | M4b::ScriptLongConnection => &[],
            M4b::ScriptRecovered => &[],
            M4b::CrossNarrowProd => &["#editor-t2-title", "#script-run-sent"],
            // ## m4b-t22-pre fix round 1
            M4b::RunNoticesSevere => &["#editor-t2-title", "#script-run-sent"],
            // ## m4b-tabdrag-1: the ghost tab, in a strip's gap or the skeleton's strip.
            M4b::TabDragStrip | M4b::TabDragEdge | M4b::TabDragCenter => &["#tab-ghost-title"],
            M4b::TabDragRefused => &[],
            // ## xtb-t5-shots
            M4b::Xtb(_) => &[],
        }
    }

    /// Brings the state's fixtures on screen in a freshly started shell.
    pub(super) fn open(self, window: &mut Window, cx: &mut App) {
        // ## xtb-t5-shots
        if let M4b::Xtb(s) = self {
            return xtb::open(s, window, cx);
        }
        // ## m4b-t21-shots
        if self.is_t21() {
            return t21::open(self, window, cx);
        }
        // ## m4b-t17-secrets-ui
        if self.is_t17() {
            save(cx, pg(DEV, EnvTag::Dev));
            return;
        }
        // ## m4b-t16-attach
        if self.is_t16() {
            return t16::open(self, window, cx);
        }
        // ## m4b-t13-explorer
        if self == M4b::ScriptsEngines {
            return scripts::open_engines(window, cx);
        }
        if let Some(under) = self.scripts_under() {
            return scripts::open(self, under, window, cx);
        }
        save(cx, pg(DEV, EnvTag::Dev));
        // ## m4b-t14-tabs: the connections a script is open under.
        // ## m4b-t15-goto (named line): and the ones Go to script offers.
        // ## m4b-t18-run-as-script fix round 1 (named line): and Task 18's connected one.
        if self.is_script() || self.is_goto() || self.connects() {
            let mut prod = pg(PROD, EnvTag::Production);
            if self.connects() {
                // An IP literal: nothing resolves (the M3a fakes dial themselves).
                prod.endpoint = ProfileEndpoint::Server {
                    host: "10.0.4.12".into(),
                    port: None,
                };
                prod.user = Some("deploy".into());
                prod.auth = hacivat_secrets::AuthProviderId::None;
            }
            save(cx, prod);
            save(cx, pg(STAGING, EnvTag::Staging));
            let mut api = pg(API, EnvTag::Dev);
            api.engine = DbmsKind::MySql;
            api.database = Some("api".into());
            save(cx, api);
        }
    }

    // ## m4b-tabdrag-1
    /// A tab drag state.
    fn is_tabdrag(self) -> bool {
        matches!(
            self,
            M4b::TabDragStrip | M4b::TabDragEdge | M4b::TabDragCenter | M4b::TabDragRefused
        )
    }

    // ## m4b-t16-attach
    /// A Task 16 state (surfaces 3 and 4).
    fn is_t16(self) -> bool {
        matches!(
            self,
            M4b::AttachNew
                | M4b::AttachFound
                | M4b::MapShare
                | M4b::LibrarySettings
                | M4b::LibraryRemove
        )
    }

    // ## m4b-t17-secrets-ui
    /// A Task 17 state (surface 8).
    fn is_t17(self) -> bool {
        matches!(self, M4b::SecretGutter | M4b::SecretDialog)
    }

    // ## m4b-t14-tabs
    /// A state that connects for real (over the M3a fakes), so its capsule shows.
    pub(super) fn connects(self) -> bool {
        // ## m4b-t18-run-as-script fix round 1 (named exception; review m7): the running
        // strip on a connected production console.
        self == M4b::ScriptConnectedProd
            || self == M4b::RunAsScriptRunning
            // ## m4b-t21-shots (named line)
            || self == M4b::CrossNarrowProd
            // ## m4b-t22-pre fix round 1 (named line)
            || self == M4b::RunNoticesSevere
    }

    // ## m4b-t21-shots
    /// A Task 21 state.
    fn is_t21(self) -> bool {
        matches!(
            self,
            M4b::ScriptEncoding
                | M4b::ScriptRecovered
                | M4b::ScriptReloadAsk
                | M4b::ScriptLongConnection
                | M4b::CrossNarrowProd
                // ## m4b-t22-pre fix round 1 (named line)
                | M4b::RunNoticesSevere
        )
    }

    /// The trust signals a state must show whole (`trust_signals_must_be_drawn`): a script
    /// tab's connection on its tab (ruling (d): `#tab-title-conn`, never ellipsized or cut, in
    /// every locale), and a connected production console's environment cell.
    // ## m4b-t21-shots fix round 1 (I2): every script tab, connected or not.
    pub(super) fn required(self) -> &'static [&'static [&'static str]] {
        const ENV: &[&str] = &["#status-env-label"];
        const CONN: &[&str] = &["#tab-title-conn"];
        match (self.shows_script_tab(), self.connects()) {
            (true, true) => &[CONN, ENV],
            (true, false) => &[CONN],
            (false, true) => &[ENV],
            (false, false) => &[],
        }
    }

    // ## m4b-t21-shots fix round 1 (I2)
    /// A state whose window shows a script tab (its title, in two parts).
    fn shows_script_tab(self) -> bool {
        self.is_script() || self.is_t17() || self.is_t21() || self == M4b::GotoFocusedProd
    }

    /// A state whose capsule names a production connection (connected, or the active tab's):
    /// its name in the capsule is never ellipsized or cut either.
    pub(super) fn production_capsule(self) -> bool {
        self.connects() || self == M4b::GotoFocusedProd
    }

    /// A chooser state: every row's declared accessible name begins with its environment word.
    pub(super) fn is_chooser(self) -> bool {
        matches!(
            self,
            M4b::GotoChooser | M4b::GotoProdOnly | M4b::GotoFocusedProd
        )
    }

    /// A script tab state (Task 14).
    fn is_script(self) -> bool {
        matches!(
            self,
            M4b::ScriptTabs
                | M4b::ScriptChanged
                | M4b::ScriptDeleted
                | M4b::ScriptUnlisted
                | M4b::ScriptRunRefused
                | M4b::ScriptRemoved
                | M4b::ScriptUnsaved
                | M4b::ScriptConnectedProd
        )
    }

    // ## m4b-t15-goto
    /// A Go to script state (Task 15).
    fn is_goto(self) -> bool {
        matches!(
            self,
            M4b::GotoResults
                | M4b::GotoChooser
                | M4b::GotoProdOnly
                | M4b::GotoFocusedProd
                | M4b::GotoNoCandidate
        )
    }

    // ## m4b-t13-explorer
    /// The connection a Scripts state shows its library under.
    fn scripts_under(self) -> Option<&'static str> {
        match self {
            M4b::ScriptsProd | M4b::ScriptsDiagnostics | M4b::ScriptsTooltip => Some(scripts::PROD),
            M4b::ScriptsStaging
            | M4b::ScriptsFileMenu
            | M4b::ScriptsNameField
            | M4b::ScriptsTrashed => Some(scripts::STAGING),
            M4b::ScriptsEngines => Some(scripts::ENGINES),
            M4b::T2Preview | M4b::PasteConfirm => None,
            // ## m4b-t18-run-as-script
            M4b::RunAsScriptReady
            | M4b::RunAsScriptRunning
            | M4b::RunAsScriptFailed
            | M4b::RunAsScriptCancelled
            | M4b::RunAsScriptConfirm => None,
            // ## m4b-t21-shots
            M4b::ScriptEncoding
            | M4b::ScriptRecovered
            | M4b::ScriptReloadAsk
            | M4b::ScriptLongConnection
            | M4b::CrossNarrowProd
            | M4b::RunNoticesSevere => None,
            // ## m4b-tabdrag-1
            M4b::TabDragStrip | M4b::TabDragEdge | M4b::TabDragCenter | M4b::TabDragRefused => None,
            // ## xtb-t5-shots
            M4b::Xtb(_) => None,
            // ## m4b-t14-tabs
            M4b::ScriptTabs
            | M4b::ScriptChanged
            | M4b::ScriptDeleted
            | M4b::ScriptUnlisted
            | M4b::ScriptRunRefused
            | M4b::ScriptRemoved
            | M4b::ScriptUnsaved
            | M4b::ScriptConnectedProd => None,
            // ## m4b-t15-goto
            M4b::GotoResults
            | M4b::GotoChooser
            | M4b::GotoProdOnly
            | M4b::GotoFocusedProd
            | M4b::GotoNoCandidate => None,
            // ## m4b-t16-attach
            M4b::AttachNew
            | M4b::AttachFound
            | M4b::MapShare
            | M4b::LibrarySettings
            | M4b::LibraryRemove => None,
            // ## m4b-t17-secrets-ui
            M4b::SecretGutter | M4b::SecretDialog => None,
        }
    }

    /// The steps after [`M4b::open`].
    pub(super) fn steps(self) -> Vec<Step> {
        // ## xtb-t5-shots
        if let M4b::Xtb(s) = self {
            return xtb::steps(s);
        }
        // ## m4b-tabdrag-1
        if self.is_tabdrag() {
            return tabdrag::steps(self);
        }
        // ## m4b-t21-shots
        if self.is_t21() {
            return t21::steps(self);
        }
        // ## m4b-t17-secrets-ui
        if self.is_t17() {
            return t17::steps(self);
        }
        // ## m4b-t16-attach
        if self.is_t16() {
            return t16::steps(self);
        }
        // ## m4b-t13-explorer
        if self == M4b::ScriptsEngines {
            return scripts::engine_steps();
        }
        if let Some(under) = self.scripts_under() {
            return scripts::steps(self, under);
        }
        // ## m4b-t14-tabs
        if self.is_script() {
            return script_steps(self);
        }
        // ## m4b-t15-goto
        if self.is_goto() {
            return goto_steps(self);
        }
        // ## m4b-t18-run-as-script
        if let Some(steps) = run_as_script_steps(self) {
            return steps;
        }
        match self {
            M4b::T2Preview => vec![
                // The console over the file's first 2.5 MB (what the host reads for a preview).
                step(
                    |window, cx| {
                        let Some(id) = profile_named(cx, DEV) else {
                            return;
                        };
                        console_fixtures::open(id, &dump()[..shown()], window, cx);
                    },
                    |window, cx| {
                        editor_in(window, cx)
                            .is_some_and(|e| e.read(cx).snapshot().buffer.len_bytes() == shown())
                    },
                ),
                // Then the editor becomes its preview.
                step(
                    |window, cx| {
                        let Some(editor) = editor_in(window, cx) else {
                            return;
                        };
                        editor.update(cx, |e, cx| {
                            e.set_preview(
                                PreviewSpec {
                                    shown_bytes: shown() as u64,
                                    total_bytes: T2_TOTAL,
                                },
                                cx,
                            );
                        });
                        let focus = editor.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                    },
                    |window, cx| {
                        editor_in(window, cx)
                            .is_some_and(|e| e.read(cx).status().tier == Tier::Preview)
                    },
                ),
            ],
            // ## m4b-t11-editor (fix round 1, review m8): the question over the editor being
            // pasted into (a console over the dump's first lines, focused), as the mock shows.
            M4b::PasteConfirm => vec![
                step(
                    |window, cx| {
                        let Some(id) = profile_named(cx, DEV) else {
                            return;
                        };
                        console_fixtures::open(id, PASTED_INTO, window, cx);
                    },
                    |window, cx| {
                        editor_in(window, cx).is_some_and(|e| {
                            e.read(cx).snapshot().buffer.len_bytes() == PASTED_INTO.len()
                        })
                    },
                ),
                step(
                    |window, cx| {
                        if let Some(editor) = editor_in(window, cx) {
                            let focus = editor.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                        }
                        let Some(ws) = window.root::<Workspace>().flatten() else {
                            return;
                        };
                        let spec = clipboard::paste_confirm_dialog(PASTE_BYTES, PASTE_TOTAL);
                        assert_eq!(spec.size, DialogSize::Standard, "the 420 px card");
                        let dialog = ws.update(cx, |ws, cx| ws.open_dialog(spec, window, cx));
                        dialog.update(cx, |d, _| d.set_role(Role::AlertDialog));
                    },
                    |window, cx| {
                        window
                            .root::<Workspace>()
                            .flatten()
                            .is_some_and(|ws| ws.read(cx).layer_ids().contains(&"dialog"))
                    },
                ),
            ],
            // ## m4b-t13-explorer: reached above.
            M4b::ScriptsProd
            | M4b::ScriptsStaging
            | M4b::ScriptsFileMenu
            | M4b::ScriptsDiagnostics
            | M4b::ScriptsNameField
            | M4b::ScriptsTooltip
            | M4b::ScriptsEngines
            | M4b::ScriptsTrashed => Vec::new(),
            // ## m4b-t14-tabs: reached through `script_steps` above.
            M4b::ScriptTabs
            | M4b::ScriptChanged
            | M4b::ScriptDeleted
            | M4b::ScriptUnlisted
            | M4b::ScriptRunRefused
            | M4b::ScriptRemoved
            | M4b::ScriptUnsaved
            | M4b::ScriptConnectedProd => Vec::new(),
            // ## m4b-t15-goto: reached through `goto_steps` above.
            M4b::GotoResults
            | M4b::GotoChooser
            | M4b::GotoProdOnly
            | M4b::GotoFocusedProd
            | M4b::GotoNoCandidate => Vec::new(),
            // ## m4b-t16-attach: reached through `t16::steps` above.
            M4b::AttachNew
            | M4b::AttachFound
            | M4b::MapShare
            | M4b::LibrarySettings
            | M4b::LibraryRemove => Vec::new(),
            // ## m4b-t17-secrets-ui: reached through `t17::steps` above.
            M4b::SecretGutter | M4b::SecretDialog => Vec::new(),
            // ## m4b-t18-run-as-script: reached through `run_as_script_steps` above.
            M4b::RunAsScriptReady
            | M4b::RunAsScriptRunning
            | M4b::RunAsScriptFailed
            | M4b::RunAsScriptCancelled
            | M4b::RunAsScriptConfirm => Vec::new(),
            // ## m4b-t21-shots: reached through `t21::steps` above.
            M4b::ScriptEncoding
            | M4b::ScriptRecovered
            | M4b::ScriptReloadAsk
            | M4b::ScriptLongConnection
            | M4b::CrossNarrowProd
            | M4b::RunNoticesSevere => Vec::new(),
            // ## m4b-tabdrag-1: reached through `tabdrag::steps` above.
            M4b::TabDragStrip | M4b::TabDragEdge | M4b::TabDragCenter | M4b::TabDragRefused => {
                Vec::new()
            }
            // ## xtb-t5-shots: reached through `xtb::steps` above.
            M4b::Xtb(_) => Vec::new(),
        }
    }
}

// ## m4b-tabdrag-1 ---------------------------------------------------------------------------------

/// The tab drag states (R-TD-4): two panes of consoles bound to the development profile (not
/// connected; pane 0 holds one, the focused pane 1 three), or for the refused edge as many
/// panes side by side as the window splits into (the last one, focused, too narrow to split
/// again, with a second console); then the focused pane's last tab held over the state's target
/// until the preview settled. Each pane's console is bound (a fixture console), as a split pane
/// at the 120 px floor draws it whole (M3c narrow panes); the unbound console's M2 home is not
/// made for a split pane.
mod tabdrag {
    use std::cell::Cell;
    use std::rc::Rc;

    use hacivat_app::shell::Workspace;
    use hacivat_app::shell::tab_drag::DropTarget;
    use hacivat_ui::actions::ActionRegistry;
    use hacivat_ui::panes::{DropEdge, PaneId, TabId};
    use hacivat_ui_core::gpui_surface::{App, Window};

    use super::super::m3a::{Step, step};
    use super::{DEV, M4b, console_fixtures, profile_named};

    /// The text of every console of the states.
    const TEXT: &str = "SELECT city, sum(total)\nFROM orders\nGROUP BY city;\n";

    /// Replaces the focused pane's only tab (an unbound console) with a bound fixture console,
    /// and adds `more` more.
    fn bind_focused(more: usize, window: &mut Window, cx: &mut App) {
        let Some(dev) = profile_named(cx, DEV) else {
            return;
        };
        let Some((_, tabs)) = focused(window, cx) else {
            return;
        };
        for _ in 0..=more {
            console_fixtures::open(dev, TEXT, window, cx);
        }
        if let Some(ws) = window.root::<Workspace>().flatten() {
            for tab in tabs {
                ws.update(cx, |ws, cx| ws.force_close_tab(tab, cx));
            }
        }
    }

    /// The focused pane and its tabs.
    fn focused(window: &Window, cx: &App) -> Option<(PaneId, Vec<TabId>)> {
        let ws = window.root::<Workspace>().flatten()?;
        let (tree, _) = ws.read(cx).layout();
        let tabs = tree.panes.get(&tree.focused)?.tabs.clone();
        Some((tree.focused, tabs))
    }

    /// Ready after `n` polls (each moves the simulated clock 25 ms): the frames drawn by then
    /// measured the panes, and the gaps' and the preview's animations have landed.
    fn after_polls(n: u32) -> impl Fn(&mut Window, &mut App) -> bool + 'static {
        let polls = Rc::new(Cell::new(0u32));
        move |_, _| {
            polls.set(polls.get() + 1);
            polls.get() > n
        }
    }

    pub(super) fn steps(state: M4b) -> Vec<Step> {
        let refused = state == M4b::TabDragRefused;
        let want = if refused { 2 } else { 3 };
        let layout = step(
            move |window, cx| {
                bind_focused(0, window, cx);
                if refused {
                    // Split right while the focused pane has room for two 120 px halves.
                    for _ in 0..6 {
                        if !ActionRegistry::run("workspace.split_right", window, cx) {
                            break;
                        }
                        let last = focused(window, cx).is_some_and(|(pane, _)| {
                            !hacivat_app::shell::workspace::split_allowed(
                                hacivat_ui::panes::Axis::Horizontal,
                                cx,
                            ) || pane.0 >= 6
                        });
                        bind_focused(usize::from(last), window, cx);
                        if last {
                            break;
                        }
                    }
                } else {
                    ActionRegistry::run("workspace.split_right", window, cx);
                    bind_focused(2, window, cx);
                }
            },
            move |window, cx| focused(window, cx).is_some_and(|(_, tabs)| tabs.len() == want),
        );
        let measured = step(|_, _| {}, after_polls(2));
        let drag = step(
            move |window, cx| {
                let Some((pane, tabs)) = focused(window, cx) else {
                    return;
                };
                let Some(&tab) = tabs.last() else {
                    return;
                };
                let target = match state {
                    M4b::TabDragStrip => DropTarget::Strip { pane, index: 0 },
                    M4b::TabDragEdge => DropTarget::Edge {
                        pane: PaneId(0),
                        edge: DropEdge::Right,
                        allowed: true,
                    },
                    M4b::TabDragCenter => DropTarget::Center { pane: PaneId(0) },
                    _ => DropTarget::Edge {
                        pane,
                        edge: DropEdge::Left,
                        allowed: false,
                    },
                };
                if let Some(ws) = window.root::<Workspace>().flatten() {
                    let shown = ws.update(cx, |ws, cx| ws.show_tab_drag(tab, target, window, cx));
                    assert!(shown, "{state:?}: the drag is held");
                }
            },
            after_polls(12),
        );
        vec![layout, measured, drag]
    }
}

// ## m4b-t14-tabs ---------------------------------------------------------------------------------

/// The connections of the script states (surface 5).
const PROD: &str = "orders-prod";
const STAGING: &str = "orders-staging";
const API: &str = "api-dev";
/// The script the states open.
const REPORT: &str = "orders_report.sql";
const REPORT_TEXT: &str = "-- haftalık sipariş raporu\nSELECT city, sum(total)\nFROM orders\nWHERE city = 'İzmir'\nGROUP BY city;\n";

/// The shots' library: a folder beside the app's own (never inside them), attached to a
/// service whose watcher is a fake (nothing changes on disk during a shot).
#[derive(Clone, Copy)]
struct ShotLibrary(hacivat_scripts::LibraryId);

impl hacivat_ui_core::gpui_surface::Global for ShotLibrary {}

fn shot_library(cx: &mut App) -> Option<hacivat_scripts::LibraryId> {
    if let Some(lib) = cx.try_global::<ShotLibrary>() {
        return Some(lib.0);
    }
    let paths = cx.try_global::<hacivat_app::AppState>()?.paths.clone();
    let root = paths.config.parent()?.join("library");
    std::fs::create_dir_all(&root).ok()?;
    std::fs::write(root.join(REPORT), REPORT_TEXT).ok()?;
    std::fs::write(root.join("kampanya_özet.sql"), "SELECT 1;\n").ok()?;
    let root = std::fs::canonicalize(&root).ok()?;
    let handle = cx.global::<ConnectionsModel>().runtime();
    let (_, watch) = hacivat_scripts::testing::FakeEventSource::new();
    let service = std::sync::Arc::new(hacivat_scripts::service::LibraryService::open_with(
        &paths,
        &handle,
        watch.sources(),
        hacivat_scripts::service::ServiceOptions {
            home: None,
            ..Default::default()
        },
    ));
    hacivat_app::scripts::open::install_service(service.clone(), cx);
    let id = futures::executor::block_on(service.attach(
        root,
        Some(hacivat_scripts::LogicalDb::parse("orders").ok()?),
        false,
    ))
    .ok()?;
    cx.set_global(ShotLibrary(id));
    Some(id)
}

/// The active tab's script doc, once its file is shown.
fn ready_doc(
    window: &mut Window,
    cx: &App,
) -> Option<hacivat_ui_core::gpui_surface::Entity<hacivat_app::scripts::tabs::ScriptDoc>> {
    let tab = window
        .root::<Workspace>()
        .flatten()?
        .read(cx)
        .active_tab()?;
    let doc = hacivat_app::scripts::tabs::doc_of_tab(tab, cx)?;
    (*doc.read(cx).load() == hacivat_app::scripts::tabs::Load::Ready).then_some(doc)
}

/// Opens `file` under `profile` (`None`: unbound) once the library lists it, then waits for its
/// tab to show it.
fn open_step(file: &'static str, profile: Option<&'static str>, db: Option<&'static str>) -> Step {
    step(
        move |_, cx| {
            let Some(lib) = shot_library(cx) else {
                return;
            };
            let profile = profile.and_then(|name| profile_named(cx, name));
            hacivat_app::scripts::open::open_script(
                cx,
                lib,
                hacivat_scripts::RelPath::parse(file).expect("a path"),
                profile,
                db.map(hacivat_scripts::DatabaseName::new),
            );
        },
        move |window, cx| {
            ready_doc(window, cx)
                .is_some_and(|d| d.read(cx).spec(cx).is_some_and(|s| s.rel.as_str() == file))
        },
    )
}

/// Types into the active script tab (it becomes dirty).
fn edit_step() -> Step {
    step(
        |window, cx| {
            if let Some(editor) = editor_in(window, cx) {
                let text = format!("{REPORT_TEXT}-- bu hafta: İstanbul da\n");
                editor.update(cx, |e, cx| e.set_text(&text, cx));
                let focus = editor.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
        },
        |window, cx| ready_doc(window, cx).is_some_and(|d| d.read(cx).is_dirty(cx)),
    )
}

/// Shows `notice` on the active script tab.
fn notice_step(notice: hacivat_app::scripts::tabs::Notice) -> Step {
    let shown = notice.clone();
    step(
        move |window, cx| {
            let Some(tab) = window
                .root::<Workspace>()
                .flatten()
                .and_then(|ws| ws.read(cx).active_tab())
            else {
                return;
            };
            hacivat_app::scripts::tabs::fixtures::show(tab, notice.clone(), cx);
        },
        move |window, cx| {
            ready_doc(window, cx).is_some_and(|d| d.read(cx).notices().contains(&shown))
        },
    )
}

fn script_steps(state: M4b) -> Vec<Step> {
    use hacivat_app::scripts::tabs::{Notice, RunRefused, Unlisted};
    let mut steps = Vec::new();
    match state {
        M4b::ScriptTabs => {
            steps.push(open_step(REPORT, Some(PROD), Some("orders")));
            steps.push(open_step(REPORT, Some(STAGING), Some("orders")));
        }
        M4b::ScriptChanged => {
            steps.push(open_step(REPORT, Some(STAGING), Some("orders")));
            steps.push(edit_step());
            steps.push(notice_step(Notice::Changed));
        }
        M4b::ScriptDeleted => {
            steps.push(open_step(REPORT, Some(STAGING), Some("orders")));
            steps.push(notice_step(Notice::Deleted));
        }
        M4b::ScriptUnlisted => {
            steps.push(open_step(REPORT, Some(STAGING), Some("orders")));
            steps.push(notice_step(Notice::Unlisted(Unlisted::Env {
                folder: "@production".into(),
            })));
        }
        M4b::ScriptRunRefused => {
            steps.push(open_step("kampanya_özet.sql", Some(API), Some("kampanya")));
            steps.push(notice_step(Notice::RunRefused(RunRefused::Mysql {
                bound: "kampanya".into(),
                current: "api".into(),
            })));
        }
        M4b::ScriptRemoved => {
            steps.push(open_step(REPORT, None, None));
            steps.push(notice_step(Notice::Removed));
        }
        M4b::ScriptUnsaved => {
            steps.push(open_step(REPORT, Some(STAGING), Some("orders")));
            steps.push(edit_step());
            steps.push(step(
                |window, cx| {
                    hacivat_ui::actions::ActionRegistry::run("workspace.close_tab", window, cx);
                },
                |window, cx| {
                    window
                        .root::<Workspace>()
                        .flatten()
                        .is_some_and(|ws| ws.read(cx).layer_ids().contains(&"dialog"))
                },
            ));
        }
        M4b::ScriptConnectedProd => {
            steps.push(step(
                |_, cx| {
                    if let Some(id) = profile_named(cx, PROD) {
                        ConnectionsModel::connect(cx, id, None);
                    }
                },
                |_, cx| {
                    profile_named(cx, PROD).is_some_and(|id| {
                        matches!(
                            cx.global::<ConnectionsModel>().live(id),
                            hacivat_session::LiveState::Connected(_)
                        )
                    })
                },
            ));
            steps.push(open_step(REPORT, Some(PROD), Some("orders")));
        }
        M4b::T2Preview | M4b::PasteConfirm => {}
        // ## m4b-t18-run-as-script: `run_as_script_steps`.
        M4b::RunAsScriptReady
        | M4b::RunAsScriptRunning
        | M4b::RunAsScriptFailed
        | M4b::RunAsScriptCancelled
        | M4b::RunAsScriptConfirm => {}
        // ## m4b-t21-shots: `t21::steps`.
        M4b::ScriptEncoding
        | M4b::ScriptRecovered
        | M4b::ScriptReloadAsk
        | M4b::ScriptLongConnection
        | M4b::CrossNarrowProd
        | M4b::RunNoticesSevere => {}
        // ## m4b-tabdrag-1: `tabdrag::steps`.
        M4b::TabDragStrip | M4b::TabDragEdge | M4b::TabDragCenter | M4b::TabDragRefused => {}
        // ## xtb-t5-shots: `xtb::steps`.
        M4b::Xtb(_) => {}
        // Task 13's states: `scripts::steps`.
        M4b::ScriptsProd
        | M4b::ScriptsStaging
        | M4b::ScriptsFileMenu
        | M4b::ScriptsDiagnostics
        | M4b::ScriptsNameField
        | M4b::ScriptsTooltip
        | M4b::ScriptsEngines
        | M4b::ScriptsTrashed => {}
        // ## m4b-t15-goto: `goto_steps`.
        M4b::GotoResults
        | M4b::GotoChooser
        | M4b::GotoProdOnly
        | M4b::GotoFocusedProd
        | M4b::GotoNoCandidate => {}
        // ## m4b-t16-attach: Task 16's states (`t16::steps`).
        M4b::AttachNew
        | M4b::AttachFound
        | M4b::MapShare
        | M4b::LibrarySettings
        | M4b::LibraryRemove => {}
        // ## m4b-t17-secrets-ui: Task 17's states (`t17::steps`).
        M4b::SecretGutter | M4b::SecretDialog => {}
    }
    steps
}
// ## m4b-t14-tabs

// ## m4b-t15-goto ---------------------------------------------------------------------------------
/// Go to script's labels are drawn here.
const GOTO: &str = "hacivat-app/src/scripts/goto.rs";

/// The Go-to-script states' libraries: `orders` (bound to the database of orders-prod,
/// orders-staging and orders-dev) and `misc` (bound to no connection), on a service whose
/// watcher is a fake.
#[derive(Clone, Copy)]
struct GotoLibraries(hacivat_scripts::LibraryId);

impl hacivat_ui_core::gpui_surface::Global for GotoLibraries {}

fn goto_libraries(cx: &mut App) -> Option<hacivat_scripts::LibraryId> {
    if let Some(lib) = cx.try_global::<GotoLibraries>() {
        return Some(lib.0);
    }
    let paths = cx.try_global::<hacivat_app::AppState>()?.paths.clone();
    let base = paths.config.parent()?.to_path_buf();
    // Without a manifest a library binds its folder's name.
    let orders = base.join("goto").join("orders");
    for (rel, text) in [
        (REPORT, REPORT_TEXT),
        ("reports/daily_revenue.sql", "SELECT 1;\n"),
        ("reports/müşteri_segment.sql", "SELECT 2;\n"),
        ("@production/purge_old.sql", "SELECT 3;\n"),
    ] {
        let p = orders.join(rel);
        std::fs::create_dir_all(p.parent()?).ok()?;
        std::fs::write(p, text).ok()?;
    }
    let misc = base.join("goto").join("misc");
    std::fs::create_dir_all(&misc).ok()?;
    std::fs::write(misc.join("todo.sql"), "SELECT 4;\n").ok()?;
    let (orders, misc) = (
        std::fs::canonicalize(&orders).ok()?,
        std::fs::canonicalize(&misc).ok()?,
    );
    let handle = cx.global::<ConnectionsModel>().runtime();
    let (_, watch) = hacivat_scripts::testing::FakeEventSource::new();
    let service = std::sync::Arc::new(hacivat_scripts::service::LibraryService::open_with(
        &paths,
        &handle,
        watch.sources(),
        hacivat_scripts::service::ServiceOptions {
            home: None,
            ..Default::default()
        },
    ));
    hacivat_app::scripts::open::install_service(service.clone(), cx);
    let id = futures::executor::block_on(service.attach(
        orders,
        Some(hacivat_scripts::LogicalDb::parse("orders").ok()?),
        false,
    ))
    .ok()?;
    futures::executor::block_on(service.attach(
        misc,
        Some(hacivat_scripts::LogicalDb::parse("misc").ok()?),
        false,
    ))
    .ok()?;
    cx.set_global(GotoLibraries(id));
    Some(id)
}

/// The open Go-to-script layer's view.
fn goto_host(
    cx: &App,
) -> Option<hacivat_ui_core::gpui_surface::Entity<hacivat_app::scripts::goto::GotoHost>> {
    hacivat_app::scripts::goto::open_host(cx)
}

/// Go to script's result row that starts with `path`, picked (Enter on it).
fn goto_pick_step(path: &'static str) -> Step {
    step(
        move |window, cx| {
            let Some(host) = goto_host(cx) else {
                return;
            };
            let ix = host
                .read(cx)
                .result_rows()
                .iter()
                .position(|r| r.starts_with(path));
            if let Some(ix) = ix {
                host.update(cx, |h, cx| h.confirm_result(ix, window, cx));
            }
        },
        |_, cx| goto_host(cx).is_some_and(|h| h.read(cx).is_choosing()),
    )
}

fn goto_steps(state: M4b) -> Vec<Step> {
    let mut steps = vec![step(
        |_, cx| {
            goto_libraries(cx);
        },
        |_, cx| {
            hacivat_app::scripts::open::service(cx).is_some_and(|s| {
                let snap = s.snapshot();
                snap.libraries.len() == 2
                    && snap.libraries.iter().all(|l| {
                        snap.view(Some(EnvTag::Production))
                            .library(l.id)
                            .is_some_and(|v| v.file_count() > 0)
                    })
            })
        },
    )];
    if state == M4b::GotoFocusedProd {
        // The user works on production: its script tab is the active one.
        steps.push(step(
            |_, cx| {
                let Some(lib) = goto_libraries(cx) else {
                    return;
                };
                let prod = profile_named(cx, PROD);
                hacivat_app::scripts::open::open_script(
                    cx,
                    lib,
                    hacivat_scripts::RelPath::parse(REPORT).expect("a path"),
                    prod,
                    Some(hacivat_scripts::DatabaseName::new("orders")),
                );
            },
            |window, cx| ready_doc(window, cx).is_some(),
        ));
    }
    // ⇧⌘O, then the results of the empty query.
    steps.push(step(
        |window, cx| {
            hacivat_ui::actions::ActionRegistry::run("scripts.goto", window, cx);
        },
        |_, cx| goto_host(cx).is_some_and(|h| h.read(cx).result_rows().len() >= 5),
    ));
    match state {
        M4b::GotoChooser | M4b::GotoFocusedProd => {
            steps.push(goto_pick_step("reports/daily_revenue.sql"));
        }
        M4b::GotoProdOnly => steps.push(goto_pick_step("@production/purge_old.sql")),
        M4b::GotoNoCandidate => steps.push(goto_pick_step("todo.sql")),
        _ => {}
    }
    steps
}
// ## m4b-t15-goto
// ## m4b-t18-run-as-script ---------------------------------------------------------------------
/// The dump's file name in the strip.
const DUMP_FILE: &str = "orders_dump.sql";

/// The console the steps opened (the focused one).
fn shot_console(window: &Window, cx: &App) -> Option<hacivat_app::console::ConsoleId> {
    hacivat_app::console::view::focused_console(window, cx)
}

/// Task 18's states: a console over the dump's first 2.5 MB, made the pasted preview of the
/// dump (what "Paste as preview" opens; Run as script in its toolbar), then the strip or the
/// confirmation (`run_as_script::fixtures`: no run behind them, nothing is sent).
fn run_as_script_steps(state: M4b) -> Option<Vec<Step>> {
    use hacivat_app::scripts::run_as_script;
    use hacivat_exec::{ScriptPhase, ScriptProgress};
    let ended = match state {
        M4b::RunAsScriptReady | M4b::RunAsScriptConfirm => None,
        M4b::RunAsScriptRunning => Some(None),
        M4b::RunAsScriptFailed => Some(Some("failed")),
        M4b::RunAsScriptCancelled => Some(Some("cancelled")),
        _ => return None,
    };
    // ## m4b-t18-run-as-script fix round 1 (review m7): the running state is a connected
    // production console (its capsule, swatch and hairline with the strip).
    let on = if state == M4b::RunAsScriptRunning {
        PROD
    } else {
        DEV
    };
    let mut steps = Vec::new();
    if state == M4b::RunAsScriptRunning {
        steps.push(step(
            |_, cx| {
                if let Some(id) = profile_named(cx, PROD) {
                    ConnectionsModel::connect(cx, id, None);
                }
            },
            |_, cx| {
                profile_named(cx, PROD).is_some_and(|id| {
                    matches!(
                        cx.global::<ConnectionsModel>().live(id),
                        hacivat_session::LiveState::Connected(_)
                    )
                })
            },
        ));
    }
    steps.extend([
        step(
            move |window, cx| {
                let Some(id) = profile_named(cx, on) else {
                    return;
                };
                console_fixtures::open(id, &dump()[..shown()], window, cx);
            },
            |window, cx| {
                editor_in(window, cx)
                    .is_some_and(|e| e.read(cx).snapshot().buffer.len_bytes() == shown())
            },
        ),
        step(
            |window, cx| {
                let Some(editor) = editor_in(window, cx) else {
                    return;
                };
                let focus = editor.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                let Some(console) = shot_console(window, cx) else {
                    return;
                };
                run_as_script::fixtures::pasted_preview(console, dump(), cx);
                // The mock's 148 MB file.
                editor.update(cx, |e, cx| {
                    e.set_preview(
                        PreviewSpec {
                            shown_bytes: shown() as u64,
                            total_bytes: T2_TOTAL,
                        },
                        cx,
                    );
                });
            },
            |window, cx| {
                shot_console(window, cx).is_some_and(|c| run_as_script::offered(c, cx))
                    && editor_in(window, cx).is_some_and(|e| {
                        e.read(cx).preview().map(|p| p.total_bytes) == Some(T2_TOTAL)
                    })
            },
        ),
    ]);
    // ## m4b-t18-run-as-script fix round 1 (review m7): the confirmation over a running strip.
    let ended = if state == M4b::RunAsScriptConfirm {
        Some(None)
    } else {
        ended
    };
    if let Some(ended) = ended {
        steps.push(step(
            move |window, cx| {
                let Some(console) = shot_console(window, cx) else {
                    return;
                };
                let progress = ScriptProgress {
                    phase: ScriptPhase::Running,
                    bytes: 38 << 20,
                    units_seen: 1_204,
                    units_total: Some(153_600),
                    units_run: 1_204,
                    units_failed: 0,
                    line: 48_213,
                };
                run_as_script::fixtures::show_strip(
                    console, DUMP_FILE, T2_TOTAL, progress, ended, cx,
                );
            },
            |window, cx| {
                shot_console(window, cx).is_some_and(|c| run_as_script::strip(c, cx).is_some())
            },
        ));
    }
    if state == M4b::RunAsScriptConfirm {
        steps.push(step(
            |_, cx| {
                use std::sync::Arc;
                let q = hacivat_exec::ConfirmQuestion {
                    run: hacivat_session::session::RunId(1),
                    unit: 0,
                    index: 1_205,
                    total: 153_600,
                    sql_masked: Arc::from("DELETE FROM order_archive;"),
                    reasons: vec![hacivat_exec::GateReason {
                        fluent_id: "safety-destructive-no-where",
                        args: vec![("table", Arc::from("order_archive"))],
                    }],
                    type_to_confirm: None,
                    irreversible: false,
                    suppressible: false,
                    warn_only: false,
                    production: false,
                    connection: Arc::from(DEV),
                };
                let ctx = hacivat_app::exec_ui::confirm::ConfirmContext {
                    class: Some(hacivat_exec::GateClass::DmlUnsafe),
                    env: Some(EnvTag::Dev),
                    engine: Some("PostgreSQL 16".into()),
                    open_ended: true,
                    ..Default::default()
                };
                // The answer is dropped with the shot (a closed dialog answers Cancel).
                drop(hacivat_app::exec_ui::confirm::open_in(q, ctx, cx));
            },
            |_, cx| hacivat_app::exec_ui::confirm::confirm_open(cx),
        ));
    }
    Some(steps)
}
// ## m4b-t18-run-as-script

/// Where the preview of [`dump`] ends (UI-EDIT-23 step 1).
fn shown() -> usize {
    preview_cut(dump(), TierLimits::default().preview_bytes)
}

/// A SQL dump a little past the preview's 2.5 MB, Turkish data in it.
fn dump() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        let line = "INSERT INTO orders (id, city, total) VALUES (1204, 'İzmir', 1234567);\n";
        let n = usize::try_from(TierLimits::default().preview_bytes).unwrap_or(0) / line.len() + 8;
        format!("-- orders dump\n{}", line.repeat(n))
    })
}

fn pg(name: &str, env: EnvTag) -> Profile {
    Profile {
        name: name.to_string(),
        engine: DbmsKind::Postgres,
        environment: Some(env),
        database: Some("orders".into()),
        endpoint: ProfileEndpoint::Server {
            host: format!("{name}.db.internal"),
            port: None,
        },
        ..Profile::default()
    }
}

fn save(cx: &mut App, profile: Profile) -> ProfileId {
    let name = profile.name.clone();
    ConnectionsModel::save(
        cx,
        ProfileDraft {
            is_new: true,
            ..ProfileDraft::edit(profile)
        },
    )
    .detach();
    profile_named(cx, &name).expect("the profile is in the model")
}

fn profile_named(cx: &App, name: &str) -> Option<ProfileId> {
    cx.global::<ConnectionsModel>()
        .profiles()
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.id)
}

// ## m4b-t13-explorer
/// The tree rows' labels are drawn here.
const ROW: &str = "hacivat-ui/src/tree/view/row.rs";

/// Task 13's Scripts states: one library folder `orders` (a git repository: one file modified,
/// two new, one conflicted) bound to the database `orders` of orders-prod and orders-staging,
/// both with a cached catalog, read through a library service over fake event sources.
mod scripts {
    use std::path::Path;
    use std::sync::Arc;

    use hacivat_app::connections::explorer;
    use hacivat_app::explorer::adapter;
    use hacivat_app::scripts::{file_ops, projection};
    use hacivat_proto::{DbmsKind, EnvTag};
    use hacivat_scripts::service::{FolderTrash, LibraryService, ServiceOptions};
    use hacivat_scripts::testing::FakeHandle;
    use hacivat_scripts::{GitSummary, LibraryState};
    use hacivat_ui::actions::ActionRegistry;
    use hacivat_ui_core::gpui_surface::{App, Window};

    use super::super::m3a::{Step, step};
    use super::super::support::catalogs::{catalog, schema, table};
    use super::{M4b, pg, profile_named, save};

    pub(super) const PROD: &str = "orders-prod";
    pub(super) const STAGING: &str = "orders-staging";
    /// The MySQL and SQLite state's marker for `scripts_under`.
    pub(super) const ENGINES: &str = "api-dev";

    /// The git CLI on the fixture repository this file made (never in product code).
    fn git(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .args([
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().expect("a parent")).expect("the folder");
        std::fs::write(p, text).expect("the file");
    }

    /// The library folder: committed, then a file edited, two added, one in conflict.
    fn fixture(diagnostics: bool, outside: bool) -> std::path::PathBuf {
        // ## m4b-t21-shots fix round 1 (m10): inside the shot's root, a stable path.
        let dir = super::super::shot_folder("orders");
        std::fs::create_dir_all(&dir).expect("the library folder");
        for f in [
            "müşteri_segment.sql",
            "conflict.sql",
            "@production/drop_old.sql",
            "README.md",
        ] {
            write(&dir, f, "SELECT 1;\n");
        }
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "fixture"]);
        // A conflict on conflict.sql.
        git(&dir, &["checkout", "-q", "-b", "other"]);
        write(&dir, "conflict.sql", "SELECT 2;\n");
        git(&dir, &["commit", "-q", "-am", "theirs"]);
        git(&dir, &["checkout", "-q", "main"]);
        write(&dir, "conflict.sql", "SELECT 3;\n");
        git(&dir, &["commit", "-q", "-am", "ours"]);
        let _ = git(&dir, &["merge", "-q", "other"]);
        write(&dir, "müşteri_segment.sql", "SELECT 4;\n");
        write(&dir, "reports/haftalık_rapor.sql", "SELECT 5;\n");
        write(&dir, "orders_report.sql", "SELECT 6;\n");
        if diagnostics {
            write(&dir, "@prod/typo.sql", "SELECT 7;\n");
        }
        // ## m4b-t13-explorer fix round 1: a link pointing outside the library (listed dim).
        #[cfg(unix)]
        if outside {
            let away_dir = super::super::shot_folder("away");
            std::fs::create_dir_all(&away_dir).expect("the outside folder");
            let away = away_dir.join("secret.sql");
            std::fs::write(&away, "SELECT 8;\n").expect("the outside file");
            std::os::unix::fs::symlink(&away, dir.join("outside.sql")).expect("the link");
        }
        #[cfg(not(unix))]
        let _ = outside;
        std::fs::canonicalize(&dir).expect("canonical")
    }

    /// Saves both connections with their cached catalogs and starts the library service.
    pub(super) fn open(state: M4b, under: &'static str, window: &mut Window, cx: &mut App) {
        let diagnostics = state == M4b::ScriptsDiagnostics;
        let outside = state == M4b::ScriptsTooltip;
        let cat = catalog(
            DbmsKind::Postgres,
            vec![schema(
                DbmsKind::Postgres,
                &["orders", "public"],
                false,
                vec![table("orders", Some(16_400), &[("id", "bigint")])],
            )],
        );
        for (name, env) in [(PROD, EnvTag::Production), (STAGING, EnvTag::Staging)] {
            let id = save(cx, pg(name, env));
            adapter::set_catalog(id, Some(cat.clone()), None, cx);
        }
        let dir = fixture(diagnostics, outside);
        start_service(vec![dir], cx);
        let id = profile_named(cx, under);
        hacivat_app::connections::ConnectionsModel::select(cx, id);
        explorer::focus_list(window, cx);
    }

    /// Starts a library service over fake event sources (and a test trash, so Move to Trash
    /// never reaches the user's) and attaches `dirs`.
    fn start_service(dirs: Vec<std::path::PathBuf>, cx: &mut App) {
        let paths = cx.global::<hacivat_app::AppState>().paths.clone();
        let rt = cx
            .global::<hacivat_app::connections::ConnectionsModel>()
            .runtime();
        let trash = super::super::shot_folder("trash");
        std::fs::create_dir_all(&trash).expect("the trash folder");
        let svc = Arc::new(LibraryService::open_with(
            &paths,
            &rt,
            FakeHandle::default().sources(),
            ServiceOptions {
                git_debounce: std::time::Duration::from_millis(40),
                home: None,
                trasher: Arc::new(FolderTrash(trash)),
                ..ServiceOptions::default()
            },
        ));
        projection::set_service(svc.clone(), cx);
        cx.spawn(async move |_| {
            for dir in dirs {
                let _ = svc.attach(dir, None, false).await;
            }
        })
        .detach();
    }

    /// The library is listed with its repository status.
    fn listed(cx: &App) -> bool {
        projection::service(cx).is_some_and(|s| {
            let snap = s.snapshot();
            snap.libraries.first().is_some_and(|l| {
                snap.view(None).library(l.id).is_some_and(|v| {
                    v.library().state == LibraryState::Watching && v.git() == GitSummary::Ready
                })
            })
        })
    }

    fn key(cx: &App, label: &str) -> Option<hacivat_ui::tree::TreeKey> {
        explorer::shown_rows(cx)
            .into_iter()
            .find(|r| r.status.is_none() && super::super::strip(&r.data.label) == label)
            .map(|r| r.key)
    }

    /// The Scripts node under `under`'s `orders` (its label is localized: found by key).
    fn scripts_node(cx: &App, under: &str) -> Option<hacivat_ui::tree::TreeKey> {
        let id = profile_named(cx, under)?;
        let k = projection::key_for(id, "orders", None, None);
        explorer::shown_rows(cx)
            .into_iter()
            .any(|r| r.key == k)
            .then_some(k)
    }

    fn expand_key(
        find: impl Fn(&App) -> Option<hacivat_ui::tree::TreeKey> + 'static,
        then: impl Fn(&App) -> bool + 'static,
    ) -> Step {
        step(
            move |_, cx| {
                if let (Some(k), Some(tree)) = (find(cx), explorer::tree(cx)) {
                    tree.update(cx, |t, cx| t.set_expanded(k, true, cx));
                }
            },
            move |_, cx| then(cx),
        )
    }

    fn expand(label: &'static str, then: &'static str) -> Step {
        expand_key(move |cx| key(cx, label), move |cx| key(cx, then).is_some())
    }

    fn has_layer(window: &Window, cx: &App, id: &str) -> bool {
        window
            .root::<hacivat_app::shell::Workspace>()
            .flatten()
            .is_some_and(|ws| ws.read(cx).layer_ids().contains(&id))
    }

    pub(super) fn steps(state: M4b, under: &'static str) -> Vec<Step> {
        let mut out = vec![
            step(|_, _| {}, |_, cx| listed(cx)),
            expand(under, "orders"),
            expand_key(
                |cx| key(cx, "orders"),
                move |cx| scripts_node(cx, under).is_some(),
            ),
            expand_key(
                move |cx| scripts_node(cx, under),
                |cx| key(cx, "reports").is_some(),
            ),
            expand("reports", "haftalık_rapor.sql"),
        ];
        if under == PROD {
            out.push(expand("@production", "drop_old.sql"));
        }
        match state {
            M4b::ScriptsFileMenu => out.push(step(
                |window, cx| {
                    let Some(k) = key(cx, "orders_report.sql") else {
                        return;
                    };
                    let at = explorer::tree(cx)
                        .and_then(|t| t.read(cx).row_bounds(k))
                        .map(|b| b.bottom_left())
                        .unwrap_or_default();
                    hacivat_app::explorer::open_node_menu(k, at, window, cx);
                },
                |window, cx| has_layer(window, cx, "menu"),
            )),
            M4b::ScriptsDiagnostics => out.push(step(
                |window, cx| {
                    let Some(k) = explorer::shown_rows(cx)
                        .into_iter()
                        .find(|r| r.data.icon == Some(hacivat_ui::icon::IconName::CircleAlert))
                        .map(|r| r.key)
                    else {
                        return;
                    };
                    if let Some(tree) = explorer::tree(cx) {
                        tree.update(cx, |t, cx| t.select(k, cx));
                    }
                    let owner = hacivat_app::explorer::contrib::contributors(cx)
                        .into_iter()
                        .next();
                    if let Some(owner) = owner {
                        owner.activate(k, window, cx);
                    }
                },
                |window, cx| {
                    has_layer(
                        window,
                        cx,
                        hacivat_app::scripts::diagnostics::DIAGNOSTICS_LAYER,
                    )
                },
            )),
            // ## m4b-t13-explorer fix round 1 (review m7)
            M4b::ScriptsNameField => {
                out.push(step(
                    |window, cx| {
                        select(cx, "orders_report.sql");
                        ActionRegistry::run("scripts.rename", window, cx);
                    },
                    |window, cx| file_ops::open_field(window, cx).is_some(),
                ));
                out.push(step(
                    |window, cx| {
                        if let Some(f) = file_ops::open_field(window, cx) {
                            f.update(cx, |f, cx| f.type_for_tests("../orders_report.sql", cx));
                        }
                    },
                    |window, cx| {
                        file_ops::open_field(window, cx)
                            .is_some_and(|f| f.read(cx).error().is_some())
                    },
                ));
            }
            M4b::ScriptsTooltip => out.push(step(
                |window, cx| {
                    let Some(k) = scripts_node(cx, PROD) else {
                        return;
                    };
                    let Some(b) = explorer::tree(cx).and_then(|t| t.read(cx).row_bounds(k)) else {
                        return;
                    };
                    use gpui::InputEvent as _;
                    window.dispatch_event(
                        gpui::MouseMoveEvent {
                            // Over the row's icon: away from the name, whose own tooltip (a cut
                            // name's full text) would take the hover in a long locale.
                            position: gpui::point(b.left() + gpui::px(58.0), b.center().y),
                            pressed_button: None,
                            modifiers: gpui::Modifiers::none(),
                        }
                        .to_platform_input(),
                        cx,
                    );
                },
                |_, cx| {
                    cx.try_global::<hacivat_ui::text::TextRegistry>()
                        .is_some_and(|r| {
                            r.frame
                                .iter()
                                .any(|t| t.path.contains("hacivat-ui/src/popover.rs:"))
                        })
                },
            )),
            M4b::ScriptsTrashed => out.push(step(
                |window, cx| {
                    select(cx, "orders_report.sql");
                    ActionRegistry::run("scripts.trash", window, cx);
                },
                |_, cx| !hacivat_ui::toast::ToastQueue::visible_ids(cx).is_empty(),
            )),
            M4b::ScriptsProd
            | M4b::ScriptsStaging
            | M4b::ScriptsEngines
            | M4b::T2Preview
            | M4b::PasteConfirm => {}
            // ## m4b-t14-tabs: Task 14's states (`script_steps`).
            M4b::ScriptTabs
            | M4b::ScriptChanged
            | M4b::ScriptDeleted
            | M4b::ScriptUnlisted
            | M4b::ScriptRunRefused
            | M4b::ScriptRemoved
            | M4b::ScriptUnsaved
            | M4b::ScriptConnectedProd => {}
            // ## m4b-t15-goto: Task 15's states (`goto_steps`).
            M4b::GotoResults
            | M4b::GotoChooser
            | M4b::GotoProdOnly
            | M4b::GotoFocusedProd
            | M4b::GotoNoCandidate => {}
            // ## m4b-t16-attach: Task 16's states (`t16::steps`).
            M4b::AttachNew
            | M4b::AttachFound
            | M4b::MapShare
            | M4b::LibrarySettings
            | M4b::LibraryRemove => {}
            // ## m4b-t17-secrets-ui: Task 17's states (`t17::steps`).
            M4b::SecretGutter | M4b::SecretDialog => {}
            // ## m4b-t18-run-as-script: Task 18's states (`run_as_script_steps`).
            M4b::RunAsScriptReady
            | M4b::RunAsScriptRunning
            | M4b::RunAsScriptFailed
            | M4b::RunAsScriptCancelled
            | M4b::RunAsScriptConfirm => {}
            // ## m4b-t21-shots: Task 21's states (`t21::steps`).
            M4b::ScriptEncoding
            | M4b::ScriptRecovered
            | M4b::ScriptReloadAsk
            | M4b::ScriptLongConnection
            | M4b::CrossNarrowProd
            | M4b::RunNoticesSevere => {}
            // ## m4b-tabdrag-1: `tabdrag::steps`.
            M4b::TabDragStrip | M4b::TabDragEdge | M4b::TabDragCenter | M4b::TabDragRefused => {}
            // ## xtb-t5-shots: `xtb::steps`.
            M4b::Xtb(_) => {}
        }
        out
    }

    /// Puts the tree's cursor on the row labelled `label`.
    fn select(cx: &mut App, label: &str) {
        if let (Some(k), Some(tree)) = (key(cx, label), explorer::tree(cx)) {
            tree.update(cx, |t, cx| t.select(k, cx));
        }
    }

    /// MySQL `api-dev` (databases `api` and `kampanya`; a library bound to `kampanya`) and
    /// SQLite `local-file` (`/x/orders.db`; a library bound to `orders`).
    pub(super) fn open_engines(window: &mut Window, cx: &mut App) {
        let mut my = pg(ENGINES, EnvTag::Dev);
        my.engine = DbmsKind::MySql;
        my.database = Some("api".into());
        let my_id = save(cx, my);
        adapter::set_catalog(
            my_id,
            Some(catalog(
                DbmsKind::MySql,
                ["api", "kampanya"]
                    .iter()
                    .map(|db| {
                        schema(
                            DbmsKind::MySql,
                            &[db],
                            false,
                            vec![table("t", None, &[("id", "int")])],
                        )
                    })
                    .collect(),
            )),
            None,
            cx,
        );
        let mut lite = pg("local-file", EnvTag::Local);
        lite.engine = DbmsKind::Sqlite;
        lite.database = None;
        lite.endpoint = hacivat_session::profile::ProfileEndpoint::File {
            path: "/x/orders.db".into(),
            create_if_missing: false,
        };
        let lite_id = save(cx, lite);
        adapter::set_catalog(
            lite_id,
            Some(catalog(
                DbmsKind::Sqlite,
                vec![schema(
                    DbmsKind::Sqlite,
                    &["main"],
                    false,
                    vec![table("t", None, &[("id", "integer")])],
                )],
            )),
            None,
            cx,
        );
        let root = super::super::shot_folder("engines");
        std::fs::create_dir_all(&root).expect("the engines folder");
        let mut dirs = Vec::new();
        for (name, file) in [
            ("kampanya", "kampanya_raporu.sql"),
            ("orders", "günlük.sql"),
        ] {
            let dir = root.join(name);
            write(&dir, file, "SELECT 1;\n");
            dirs.push(std::fs::canonicalize(&dir).expect("canonical"));
        }
        start_service(dirs, cx);
        hacivat_app::connections::ConnectionsModel::select(cx, Some(my_id));
        explorer::focus_list(window, cx);
    }

    /// Both libraries listed.
    fn both_listed(cx: &App) -> bool {
        projection::service(cx).is_some_and(|s| {
            let snap = s.snapshot();
            snap.libraries.len() == 2
                && snap.libraries.iter().all(|l| {
                    snap.view(None).library(l.id).is_some_and(|v| {
                        v.library().state == LibraryState::Watching
                            && v.git() != GitSummary::Pending
                    })
                })
        })
    }

    /// The Scripts node of `profile`'s `database`, when shown.
    fn node_of(cx: &App, profile: &str, database: &str) -> Option<hacivat_ui::tree::TreeKey> {
        let id = profile_named(cx, profile)?;
        let k = projection::key_for(id, database, None, None);
        explorer::shown_rows(cx)
            .into_iter()
            .any(|r| r.key == k)
            .then_some(k)
    }

    pub(super) fn engine_steps() -> Vec<Step> {
        vec![
            step(|_, _| {}, |_, cx| both_listed(cx)),
            expand(ENGINES, "kampanya"),
            expand_key(
                |cx| key(cx, "kampanya"),
                |cx| node_of(cx, ENGINES, "kampanya").is_some(),
            ),
            expand_key(
                |cx| node_of(cx, ENGINES, "kampanya"),
                |cx| key(cx, "kampanya_raporu.sql").is_some(),
            ),
            expand_key(
                |cx| key(cx, "local-file"),
                |cx| node_of(cx, "local-file", "main").is_some(),
            ),
            expand_key(
                |cx| node_of(cx, "local-file", "main"),
                |cx| key(cx, "günlük.sql").is_some(),
            ),
        ]
    }
}
// ## m4b-t13-explorer

// ## m4b-t16-attach
/// Task 16's states (surfaces 3 and 4): orders-prod (production) and orders-p (development, on
/// the database `orders_p`), a library service over fake event sources, and fixture folders
/// beside the app's own.
mod t16 {
    use std::path::PathBuf;
    use std::sync::Arc;

    use hacivat_app::scripts::{attach_dialog, mapping, projection};
    use hacivat_app::settings_ui::{self, Section};
    use hacivat_proto::{EnvTag, ProfileId};
    use hacivat_scripts::service::{LibraryService, ServiceOptions};
    use hacivat_scripts::testing::FakeHandle;
    use hacivat_scripts::{DatabaseName, LibraryState, LocalMapping, WatchMode};
    use hacivat_ui_core::gpui_surface::{App, Window};

    use super::super::m3a::{Step, step};
    use super::{M4b, pg, profile_named, save};

    const PROD: &str = "orders-prod";
    const OTHER: &str = "orders-p";

    fn write(dir: &std::path::Path, rel: &str, text: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().expect("a parent")).expect("the folder");
        std::fs::write(p, text).expect("the file");
    }

    /// A fixture folder `name` holding a few scripts (and `manifest` when given).
    fn folder(name: &str, manifest: Option<&str>) -> PathBuf {
        // ## m4b-t21-shots fix round 1 (m10): inside the shot's root, a stable path.
        let dir = super::super::shot_folder(name);
        for f in [
            "daily.sql",
            "reports/haftalık_rapor.sql",
            "@production/purge.sql",
        ] {
            write(&dir, f, "SELECT 1;\n");
        }
        if let Some(m) = manifest {
            write(&dir, ".hacivat/workspace.toml", m);
        }
        std::fs::canonicalize(&dir).expect("canonical")
    }

    /// The team's file (surface 3, "Found").
    const TEAM: &str = "# The orders team's binding. Keep it in git.\nformat = 1\ndatabase = \"orders\"\naliases = [\"orders_main\"]\n";

    fn start_service(cx: &mut App) -> Arc<LibraryService> {
        let paths = cx.global::<hacivat_app::AppState>().paths.clone();
        let rt = cx
            .global::<hacivat_app::connections::ConnectionsModel>()
            .runtime();
        let svc = Arc::new(LibraryService::open_with(
            &paths,
            &rt,
            FakeHandle::default().sources(),
            ServiceOptions {
                home: None,
                ..ServiceOptions::default()
            },
        ));
        projection::set_service(svc.clone(), cx);
        svc
    }

    pub(super) fn open(state: M4b, _window: &mut Window, cx: &mut App) {
        save(cx, pg(PROD, EnvTag::Production));
        let mut other = pg(OTHER, EnvTag::Dev);
        other.database = Some("orders_p".into());
        save(cx, other);
        let svc = start_service(cx);
        let other = profile_named(cx, OTHER);
        match state {
            M4b::MapShare => {
                let dir = folder("orders-scripts", Some(TEAM));
                cx.spawn(async move |_| {
                    let _ = svc.attach(dir, None, false).await;
                })
                .detach();
            }
            M4b::LibrarySettings | M4b::LibraryRemove => {
                let first = folder("orders-scripts", Some(TEAM));
                let second = folder("billing", None);
                cx.spawn(async move |_| {
                    let Ok(id) = svc.attach(first, None, false).await else {
                        return;
                    };
                    if let Some(profile) = other {
                        let _ = svc
                            .map(
                                LocalMapping {
                                    profile,
                                    database: DatabaseName::new("orders_p"),
                                    library: id,
                                },
                                false,
                            )
                            .await;
                    }
                    if let Ok(b) = svc.attach(second, None, false).await {
                        let _ = svc.set_watch(b, WatchMode::Poll).await;
                    }
                })
                .detach();
            }
            _ => {}
        }
    }

    /// The service has read its registry and every library is up.
    fn ready(cx: &App, n: usize) -> bool {
        projection::service(cx).is_some_and(|s| {
            let snap = s.snapshot();
            snap.state == LibraryState::Watching
                && snap.libraries.len() == n
                && snap
                    .libraries
                    .iter()
                    .all(|l| matches!(l.state, LibraryState::Watching | LibraryState::Polling(_)))
        })
    }

    fn profile(cx: &App, name: &str) -> Option<ProfileId> {
        profile_named(cx, name)
    }

    pub(super) fn steps(state: M4b) -> Vec<Step> {
        match state {
            M4b::AttachNew => vec![
                step(|_, _| {}, |_, cx| ready(cx, 0)),
                step(
                    |window, cx| {
                        let Some(p) = profile(cx, PROD) else {
                            return;
                        };
                        let dir = folder("orders-scripts", None);
                        attach_dialog::open_at(
                            dir,
                            Some(attach_dialog::Origin {
                                profile: p,
                                database: "orders".into(),
                            }),
                            window,
                            cx,
                        );
                    },
                    |_, cx| attach_dialog::open_dialog(cx).is_some_and(|d| d.read(cx).is_ready()),
                ),
                step(
                    |_, cx| {
                        attach_dialog::fixtures::type_names("orders", "orders_main, sipariş", cx)
                    },
                    |_, cx| {
                        attach_dialog::open_dialog(cx).is_some_and(|d| d.read(cx).can_attach(cx))
                    },
                ),
            ],
            M4b::AttachFound => vec![
                step(|_, _| {}, |_, cx| ready(cx, 0)),
                step(
                    |window, cx| {
                        let dir = folder("team-scripts", Some(TEAM));
                        attach_dialog::open_at(dir, None, window, cx);
                    },
                    |_, cx| {
                        attach_dialog::open_dialog(cx)
                            .is_some_and(|d| d.read(cx).is_ready() && d.read(cx).found())
                    },
                ),
            ],
            M4b::MapShare => vec![
                step(|_, _| {}, |_, cx| ready(cx, 1)),
                step(
                    |window, cx| {
                        if let Some(p) = profile(cx, OTHER) {
                            mapping::open_for(p, "orders_p".into(), window, cx);
                        }
                    },
                    |_, cx| mapping::open_dialog(cx).is_some_and(|d| d.read(cx).is_ready()),
                ),
                step(
                    |_, cx| mapping::fixtures::tick_share(cx),
                    |_, cx| mapping::open_dialog(cx).is_some_and(|d| d.read(cx).shares_alias()),
                ),
            ],
            M4b::LibrarySettings | M4b::LibraryRemove => {
                let mut out = vec![
                    step(
                        |_, _| {},
                        |_, cx| {
                            ready(cx, 2)
                                && projection::service(cx).is_some_and(|s| {
                                    let snap = s.snapshot();
                                    !snap.mappings.is_empty()
                                        && snap.libraries.iter().any(|l| l.watch == WatchMode::Poll)
                                })
                        },
                    ),
                    step(
                        |window, cx| {
                            hacivat_ui::actions::ActionRegistry::run(
                                "workspace.open_settings",
                                window,
                                cx,
                            );
                            settings_ui::fixtures::show_section(Section::Scripts, cx);
                        },
                        |_, cx| {
                            settings_ui::fixtures::shown(cx)
                                .is_some_and(|(s, _)| s == Section::Scripts)
                        },
                    ),
                ];
                if state == M4b::LibraryRemove {
                    out.push(step(
                        |window, cx| settings_ui::scripts::fixtures::ask_remove(0, window, cx),
                        |window, cx| {
                            window
                                .root::<hacivat_app::shell::Workspace>()
                                .flatten()
                                .is_some_and(|ws| ws.read(cx).layer_ids().contains(&"dialog"))
                        },
                    ));
                }
                out
            }
            _ => Vec::new(),
        }
    }
}
// ## m4b-t16-attach

// ## m4b-t17-secrets-ui ---------------------------------------------------------------------------
/// Task 17's states (surface 8): a script with secret-like lines in a git library, under
/// orders-dev.
mod t17 {
    use super::*;
    use hacivat_app::scripts::secret_dialog;

    /// The tooltip's labels are drawn here.
    pub(super) const TIP: &str = "hacivat-ui-editor/src/line_marks.rs:";

    /// The script the states open (the mock's sample).
    const FILE: &str = "create_reader.sql";

    /// The mock's sample: a password (line 3), a connection URL with a password (5), a token
    /// (8, built from parts: R-C0-4), and an allow-marked line (9).
    fn text() -> String {
        let token = format!("gh{}{}", "p_", "0123456789abcdefghijABCDEFGHIJ012345");
        [
            "-- Rapor kullanıcısı",
            "",
            "CREATE ROLE app_reader LOGIN PASSWORD 'hv_test_pw';",
            "GRANT SELECT ON ALL TABLES IN SCHEMA public TO app_reader;",
            "-- dış sistem: postgresql://app_reader:hv_test_pw@pg-replica.example/orders",
            "ALTER ROLE app_reader SET search_path = public;",
            "",
            &format!("-- webhook: {token}"),
            "CREATE ROLE dev_tmp LOGIN PASSWORD 'dev'; -- hacivat:allow-secret",
            "",
        ]
        .join("\n")
    }

    /// The library folder (`shot_library`'s), made a repository with the script in it before
    /// the library is attached, so the service reads it once.
    fn prepare(cx: &App) -> Option<()> {
        let paths = cx.try_global::<hacivat_app::AppState>()?.paths.clone();
        let root = paths.config.parent()?.join("library");
        std::fs::create_dir_all(&root).ok()?;
        std::fs::write(root.join(FILE), text()).ok()?;
        if !root.join(".git").exists() {
            // A fixture repository this harness made (product code never runs the CLI).
            let ok = std::process::Command::new("git")
                .args(["-c", "core.hooksPath=/dev/null", "init", "-q", "-b", "main"])
                .current_dir(&root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .ok()?
                .status
                .success();
            ok.then_some(())?;
        }
        Some(())
    }

    pub(super) fn steps(state: M4b) -> Vec<Step> {
        let mut out = vec![
            step(
                |_, cx| {
                    let _ = prepare(cx);
                },
                |_, cx| cx.try_global::<hacivat_app::AppState>().is_some(),
            ),
            open_step(FILE, Some(DEV), Some("orders")),
            // The library's repository status is read (the commit sentence depends on it).
            step(
                |_, _| {},
                |_, cx| {
                    let Some(lib) = cx.try_global::<ShotLibrary>().map(|l| l.0) else {
                        return false;
                    };
                    hacivat_app::scripts::open::service(cx).is_some_and(|s| {
                        s.snapshot()
                            .view(Some(EnvTag::Dev))
                            .library(lib)
                            .is_some_and(|l| l.git() != hacivat_scripts::GitSummary::Pending)
                    })
                },
            ),
            // The scan of the text landed: three marked lines.
            step(
                |window, cx| {
                    if let Some(editor) = editor_in(window, cx) {
                        let focus = editor.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                    }
                },
                |window, cx| {
                    editor_in(window, cx)
                        .is_some_and(|e| e.read(cx).line_mark_lines() == vec![2, 4, 7])
                },
            ),
        ];
        match state {
            M4b::SecretGutter => out.push(hover_mark(4)),
            M4b::SecretDialog => out.push(step(
                |window, cx| {
                    hacivat_ui::actions::ActionRegistry::run("file.save", window, cx);
                },
                |window, cx| {
                    secret_dialog::open_warning(cx).is_some()
                        && window
                            .root::<Workspace>()
                            .flatten()
                            .is_some_and(|ws| ws.read(cx).layer_ids().contains(&"dialog"))
                },
            )),
            _ => {}
        }
        out
    }

    /// Moves the pointer over the mark slot of `line`'s row (x = 8..20 of the 58 px gutter)
    /// and waits for the mark's tooltip.
    fn hover_mark(line: u32) -> Step {
        use gpui::InputEvent as _;
        step(
            move |window, cx| {
                let Some(editor) = editor_in(window, cx) else {
                    return;
                };
                let Some((x, y)) = editor.read(cx).last_layout().map(|l| {
                    let rows = l.rows();
                    let lh = f32::from(rows.line_height);
                    let y =
                        f32::from(rows.first_y) + (line - rows.first_line) as f32 * lh + lh / 2.0;
                    // ## m5-t08-diagnostics (named exception): the gutter is 72 px (D-M5-T2-4).
                    (f32::from(rows.bounds.left()) - 72.0 + 14.0, y)
                }) else {
                    return;
                };
                window.dispatch_event(
                    gpui::MouseMoveEvent {
                        position: gpui::point(gpui::px(x), gpui::px(y)),
                        pressed_button: None,
                        modifiers: gpui::Modifiers::none(),
                    }
                    .to_platform_input(),
                    cx,
                );
            },
            |_, cx| {
                cx.try_global::<hacivat_ui::text::TextRegistry>()
                    .is_some_and(|r| r.frame.iter().any(|t| t.path.contains(TIP)))
            },
        )
    }
}
// ## m4b-t17-secrets-ui

// ## m4b-t21-shots --------------------------------------------------------------------------------
/// Task 21's states: surface 10 (encoding), surface 12 (recovery), the rest of surfaces 5 and
/// 6, and the cross-surface state, on the script tabs' library (`shot_library`).
mod t21 {
    use super::*;
    use hacivat_app::scripts::tabs::{Load, Notice};

    /// A Windows-1254 script (Turkish): `ı` and `ş` are single bytes, so it is not UTF-8.
    const ENC_FILE: &str = "tr_rapor.sql";
    /// The cross-surface state's dump: past the 20 MB the editor reads whole, so the tab opens
    /// it as a T2 preview.
    const BIG_FILE: &str = "orders_dump.sql";
    /// Controller ruling (d)'s fixture: a 47-character staging connection.
    const LONG: &str = "orders-reporting-replica-eu-west-1-read-staging";

    /// The library folder (`shot_library`'s), with this state's own files written before the
    /// library is attached (its watcher is a fake: nothing is read again later).
    fn library_dir(cx: &App) -> Option<std::path::PathBuf> {
        let paths = cx.try_global::<hacivat_app::AppState>()?.paths.clone();
        let root = paths.config.parent()?.join("library");
        std::fs::create_dir_all(&root).ok()?;
        Some(root)
    }

    pub(super) fn open(state: M4b, _window: &mut Window, cx: &mut App) {
        save(cx, pg(DEV, EnvTag::Dev));
        let mut prod = pg(PROD, EnvTag::Production);
        if state.connects() {
            // An IP literal: nothing resolves (the M3a fakes dial themselves).
            prod.endpoint = ProfileEndpoint::Server {
                host: "10.0.4.12".into(),
                port: None,
            };
            prod.user = Some("deploy".into());
            prod.auth = hacivat_secrets::AuthProviderId::None;
        }
        save(cx, prod);
        save(cx, pg(STAGING, EnvTag::Staging));
        if state == M4b::ScriptLongConnection {
            save(cx, pg(LONG, EnvTag::Staging));
        }
        let Some(dir) = library_dir(cx) else {
            return;
        };
        match state {
            M4b::ScriptEncoding => {
                // "-- müşteri raporu\nSELECT 'İzmir', 'ılık';\n" in Windows-1254.
                let bytes: &[u8] = b"-- m\xfc\xfeteri raporu\nSELECT '\xddzmir', '\xfdl\xfdk';\n";
                let _ = std::fs::write(dir.join(ENC_FILE), bytes);
            }
            M4b::CrossNarrowProd | M4b::RunNoticesSevere => {
                let line =
                    "INSERT INTO orders (id, city, total) VALUES (1204, 'İzmir', 1234567);\n";
                let n = (21usize << 20) / line.len() + 1;
                let _ = std::fs::write(
                    dir.join(BIG_FILE),
                    format!("-- orders dump\n{}", line.repeat(n)),
                );
            }
            _ => {}
        }
    }

    /// The active script tab's doc (whatever its load state).
    fn active_doc(
        window: &mut Window,
        cx: &App,
    ) -> Option<hacivat_ui_core::gpui_surface::Entity<hacivat_app::scripts::tabs::ScriptDoc>> {
        let tab = window
            .root::<Workspace>()
            .flatten()?
            .read(cx)
            .active_tab()?;
        hacivat_app::scripts::tabs::doc_of_tab(tab, cx)
    }

    /// The active script tab's console.
    fn active_console(window: &mut Window, cx: &App) -> Option<hacivat_app::console::ConsoleId> {
        active_doc(window, cx)?.read(cx).console()
    }

    /// Connects orders-prod (over the M3a fakes) and waits until it is connected.
    fn connect_prod() -> Step {
        step(
            |_, cx| {
                if let Some(id) = profile_named(cx, PROD) {
                    ConnectionsModel::connect(cx, id, None);
                }
            },
            |_, cx| {
                profile_named(cx, PROD).is_some_and(|id| {
                    matches!(
                        cx.global::<ConnectionsModel>().live(id),
                        hacivat_session::LiveState::Connected(_)
                    )
                })
            },
        )
    }

    pub(super) fn steps(state: M4b) -> Vec<Step> {
        let mut out = Vec::new();
        match state {
            M4b::ScriptEncoding => out.push(step(
                |_, cx| {
                    let Some(lib) = shot_library(cx) else {
                        return;
                    };
                    let staging = profile_named(cx, STAGING);
                    hacivat_app::scripts::open::open_script(
                        cx,
                        lib,
                        hacivat_scripts::RelPath::parse(ENC_FILE).expect("a path"),
                        staging,
                        Some(hacivat_scripts::DatabaseName::new("orders")),
                    );
                },
                |window, cx| {
                    active_doc(window, cx)
                        .is_some_and(|d| matches!(d.read(cx).load(), Load::NeedsEncoding { .. }))
                },
            )),
            M4b::ScriptRecovered => {
                out.push(open_step(REPORT, Some(STAGING), Some("orders")));
                out.push(edit_step());
                // A fixed instant for the copy's time: Nov 21 2026, 11:05 UTC (the mock's).
                let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_795_259_100);
                out.push(notice_step(Notice::Recovered {
                    at,
                    unknown: false,
                    secret: false,
                }));
                out.push(step(
                    |_, cx| {
                        hacivat_app::scripts::restore::fixtures::toast(
                            vec![
                                (REPORT.to_string(), Some(STAGING.to_string())),
                                ("haftalık_rapor.sql".to_string(), Some(PROD.to_string())),
                            ],
                            cx,
                        );
                    },
                    |_, cx| !hacivat_ui::toast::ToastQueue::visible_ids(cx).is_empty(),
                ));
            }
            M4b::ScriptReloadAsk => {
                out.push(open_step(REPORT, Some(STAGING), Some("orders")));
                out.push(edit_step());
                out.push(notice_step(Notice::Changed));
                out.push(step(
                    |window, cx| {
                        if let Some(doc) = ready_doc(window, cx) {
                            hacivat_app::scripts::disk_bars::fixtures::confirm_reload(
                                &doc, window, cx,
                            );
                        }
                    },
                    |window, cx| {
                        window
                            .root::<Workspace>()
                            .flatten()
                            .is_some_and(|ws| ws.read(cx).layer_ids().contains(&"dialog"))
                    },
                ));
            }
            M4b::ScriptLongConnection => {
                out.push(open_step(REPORT, Some(PROD), Some("orders")));
                out.push(open_step(REPORT, Some(LONG), Some("orders")));
            }
            M4b::CrossNarrowProd => {
                big_tab_running(&mut out);
                out.push(notice_step(Notice::Changed));
                // The find bar, over the editor that has the focus.
                out.push(step(
                    |window, cx| {
                        if let Some(editor) = editor_in(window, cx) {
                            let focus = editor.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                        }
                        hacivat_ui::actions::ActionRegistry::run("editor.find", window, cx);
                    },
                    |window, cx| {
                        active_console(window, cx)
                            .is_some_and(|c| hacivat_app::console::find_bar::is_open(c, cx))
                    },
                ));
            }
            // ## m4b-t22-pre fix round 1 (T22-pre review I3, m2)
            M4b::RunNoticesSevere => {
                big_tab_running(&mut out);
                let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_795_259_100);
                out.push(notice_step(Notice::Recovered {
                    at,
                    unknown: false,
                    secret: false,
                }));
                out.push(notice_step(Notice::Deleted));
            }
            _ => {}
        }
        out
    }

    /// Connects orders-prod, opens the dump as a T2 preview under it and shows the strip of a
    /// run under way (no run behind it: nothing is sent). ## m4b-t22-pre fix round 1: shared
    /// by the cross-surface state and the two-notice state.
    fn big_tab_running(out: &mut Vec<Step>) {
        out.push(connect_prod());
        out.push(step(
            |_, cx| {
                let Some(lib) = shot_library(cx) else {
                    return;
                };
                let prod = profile_named(cx, PROD);
                hacivat_app::scripts::open::open_script(
                    cx,
                    lib,
                    hacivat_scripts::RelPath::parse(BIG_FILE).expect("a path"),
                    prod,
                    Some(hacivat_scripts::DatabaseName::new("orders")),
                );
            },
            |window, cx| {
                ready_doc(window, cx)
                    .is_some_and(|d| d.read(cx).tier() == hacivat_scripts::SizeTier::Preview)
                    && editor_in(window, cx).is_some_and(|e| e.read(cx).preview().is_some())
            },
        ));
        // The strip of a run under way (no run behind it: nothing is sent).
        out.push(step(
            |window, cx| {
                let Some(console) = active_console(window, cx) else {
                    return;
                };
                let progress = hacivat_exec::ScriptProgress {
                    phase: hacivat_exec::ScriptPhase::Running,
                    bytes: 9 << 20,
                    units_seen: 1_204,
                    units_total: None,
                    units_run: 1_204,
                    units_failed: 0,
                    line: 48_213,
                };
                hacivat_app::scripts::run_as_script::fixtures::show_strip(
                    console,
                    BIG_FILE,
                    21 << 20,
                    progress,
                    None,
                    cx,
                );
            },
            |window, cx| {
                active_console(window, cx)
                    .is_some_and(|c| hacivat_app::scripts::run_as_script::running(c, cx))
            },
        ));
    }
}
// ## m4b-t21-shots

// ## xtb-t5-shots ---------------------------------------------------------------------------------
/// The explorer toolbar's states (`docs/superpowers/specs/2026-12-01-explorer-toolbar-design.md`):
/// the toolbar at the default width over a connected development profile, the disabled Connect
/// button's tooltip, the narrow (180 px) and minimum (120 px) explorer with ⋯ open, the
/// connection menu and a schema row's menu with New ▸ open, the engine marks on the rows (the
/// connected one's tooltip open), and the new-connection dialog's engine selector.
pub(super) mod xtb {
    use hacivat_app::connections::ConnectionsModel;
    use hacivat_app::connections::dialog::{DialogMode, open_connection_dialog};
    use hacivat_app::connections::explorer;
    use hacivat_app::explorer::adapter;
    use hacivat_app::shell::Workspace;
    use hacivat_meta::NsKey;
    use hacivat_proto::{DbmsKind, EnvTag};
    use hacivat_session::profile::ProfileEndpoint;
    use hacivat_ui_core::gpui_surface::{App, Bounds, Pixels, Window};

    use super::super::m3a::{Step, step};
    use super::super::support::catalogs::{catalog, schema, table};
    use super::{pg, profile_named, save};

    /// One state.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) enum Xtb {
        /// Default width; the connected development profile selected: Connect disabled,
        /// Disconnect enabled.
        Toolbar,
        /// The disabled Connect's tooltip open ("Connect: Already connected").
        ToolbarTip,
        /// The explorer at 200 px with ⋯ open: the buttons that left the row, lowest first.
        ToolbarNarrow,
        /// The explorer at 160 px with ⋯ open: most buttons moved, the disabled ones with their
        /// reasons. (At the 120 px floor the panels' own titles, which never ellipsize, are
        /// cut in the pseudo-locales: a narrower explorer than these chrome labels allow.)
        ToolbarMin,
        /// The connection menu with New ▸ open.
        ConnMenu,
        /// A schema row's menu with New ▸ Query console open.
        SchemaMenu,
        /// PostgreSQL, MySQL, MariaDB and SQLite rows, the connected one's engine tooltip open
        /// with its version.
        EngineMarks,
        /// The new-connection dialog's engine selector with the four marks.
        DialogEngineMarks,
    }

    /// The connected development profile (an IP literal: the M3a fakes dial themselves).
    const DEV: &str = "orders-dev";
    /// A disconnected profile with a cached catalog (the schema menu's).
    const CACHED: &str = "orders-prod";
    /// The label every menu row draws (`key_label`'s ID).
    const MENU_ROW: &str = "#menu-item-label";
    /// The narrow explorer's width.
    const NARROW_PX: f32 = 200.0;
    /// The narrowest explorer the shots show (the panel titles' room in the pseudo-locales).
    const MIN_PX: f32 = 160.0;

    impl Xtb {
        pub(in super::super) fn name(self) -> &'static str {
            match self {
                Xtb::Toolbar => "explorer-toolbar",
                Xtb::ToolbarTip => "explorer-toolbar-tip",
                Xtb::ToolbarNarrow => "explorer-toolbar-narrow",
                Xtb::ToolbarMin => "explorer-toolbar-min",
                Xtb::ConnMenu => "explorer-conn-menu",
                Xtb::SchemaMenu => "explorer-schema-menu",
                Xtb::EngineMarks => "explorer-engine-marks",
                Xtb::DialogEngineMarks => "dialog-engine-marks",
            }
        }

        pub(in super::super) fn marker(self) -> (&'static str, Option<&'static str>) {
            match self {
                Xtb::Toolbar => ("#panel-explorer-title", None),
                Xtb::ToolbarTip | Xtb::EngineMarks => ("hacivat-ui/src/popover.rs:", None),
                Xtb::ToolbarNarrow | Xtb::ToolbarMin | Xtb::ConnMenu | Xtb::SchemaMenu => {
                    (MENU_ROW, None)
                }
                Xtb::DialogEngineMarks => ("hacivat-app/src/connections/dialog/", None),
            }
        }

        /// Whether the state connects for real (over the M3a fakes): no production one.
        pub(in super::super) fn connects(self) -> bool {
            !matches!(self, Xtb::SchemaMenu | Xtb::DialogEngineMarks)
        }
    }

    /// Saves the state's profiles: the development one it connects, a production one with a
    /// cached catalog, and (for the marks) a MySQL, a MariaDB and a SQLite one.
    pub(in super::super) fn open(state: Xtb, window: &mut Window, cx: &mut App) {
        let mut dev = pg(DEV, EnvTag::Dev);
        dev.endpoint = ProfileEndpoint::Server {
            host: "10.0.4.12".into(),
            port: None,
        };
        dev.user = Some("deploy".into());
        dev.auth = hacivat_secrets::AuthProviderId::None;
        save(cx, dev);
        // Not in a narrow explorer: its PRODUCTION header would not fit the pseudo-locales.
        if !matches!(state, Xtb::ToolbarNarrow | Xtb::ToolbarMin) {
            save(cx, pg(CACHED, EnvTag::Production));
        }
        if matches!(state, Xtb::EngineMarks) {
            let mut my = pg("api-dev", EnvTag::Dev);
            my.engine = DbmsKind::MySql;
            my.database = Some("api".into());
            save(cx, my);
            let mut maria = pg("billing-test", EnvTag::Test);
            maria.engine = DbmsKind::MariaDb;
            maria.database = Some("billing".into());
            save(cx, maria);
            let mut lite = pg("app.db", EnvTag::Local);
            lite.engine = DbmsKind::Sqlite;
            lite.database = None;
            lite.endpoint = ProfileEndpoint::File {
                path: "/Users/demo/app.db".into(),
                create_if_missing: false,
            };
            save(cx, lite);
        }
        if state == Xtb::DialogEngineMarks {
            open_connection_dialog(DialogMode::New, window, cx);
        }
    }

    fn is_connected(cx: &App, name: &str) -> bool {
        profile_named(cx, name).is_some_and(|id| {
            matches!(
                cx.global::<ConnectionsModel>().manager().state(id),
                hacivat_session::LiveState::Connected(_)
            )
        })
    }

    /// Connects the development profile and selects its row (the tree focused).
    fn connect_dev() -> Vec<Step> {
        vec![
            step(
                |_, cx| {
                    if let Some(id) = profile_named(cx, DEV) {
                        ConnectionsModel::connect(cx, id, None);
                    }
                },
                |_, cx| is_connected(cx, DEV),
            ),
            step(
                |window, cx| {
                    if let Some(id) = profile_named(cx, DEV) {
                        ConnectionsModel::select(cx, Some(id));
                    }
                    explorer::focus_list(window, cx);
                },
                |_, cx| {
                    profile_named(cx, DEV).is_some_and(|id| {
                        cx.global::<ConnectionsModel>().selected() == Some(id)
                            && explorer::tree(cx).is_some_and(|t| {
                                t.read(cx).cursor() == Some(adapter::profile_key(id))
                            })
                    })
                },
            ),
        ]
    }

    /// Where the toolbar's `+▾` was drawn (window coordinates).
    fn new_bounds(window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        let _ = window;
        explorer::new_button_bounds(cx)
    }

    /// Moves the pointer to `at`.
    fn hover(at: gpui::Point<Pixels>, window: &mut Window, cx: &mut App) {
        use gpui::InputEvent as _;
        window.dispatch_event(
            gpui::MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: gpui::Modifiers::none(),
            }
            .to_platform_input(),
            cx,
        );
    }

    /// A left click at `at`.
    fn click(at: gpui::Point<Pixels>, window: &mut Window, cx: &mut App) {
        use gpui::InputEvent as _;
        hover(at, window, cx);
        window.dispatch_event(
            gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: at,
                modifiers: gpui::Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui::MouseUpEvent {
                button: gpui::MouseButton::Left,
                position: at,
                modifiers: gpui::Modifiers::none(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
    }

    /// How many menu rows the last frame drew.
    fn menu_rows(cx: &App) -> usize {
        cx.try_global::<hacivat_ui::text::TextRegistry>()
            .map_or(0, |r| {
                r.frame
                    .iter()
                    .filter(|t| t.path.ends_with(MENU_ROW))
                    .count()
            })
    }

    /// Whether the last frame drew a tooltip.
    fn tip_shown(cx: &App) -> bool {
        cx.try_global::<hacivat_ui::text::TextRegistry>()
            .is_some_and(|r| {
                r.frame
                    .iter()
                    .any(|t| t.path.contains("hacivat-ui/src/popover.rs:"))
            })
    }

    /// ↓, then → on the open menu's first row (New ▸): its submenu opens, so the frame draws
    /// more menu rows than before. ## m4b-explorer-2 (item 3): a menu opened without a key
    /// highlights nothing, so ↓ first.
    fn open_submenu() -> Step {
        let before = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let seen = before.clone();
        step(
            move |window, cx| {
                before.set(menu_rows(cx));
                for key in ["down", "right"] {
                    let key = gpui::Keystroke::parse(key).expect("a keystroke");
                    window.dispatch_keystroke(key, cx);
                }
            },
            // ## m5-t00a fix round 2 (m): and every key hint drawn has its text (a frame can
            // draw the submenu's rows before their hints are read: an empty `#menu-item-hint`).
            move |_, cx| menu_rows(cx) > seen.get() && !empty_hint(cx),
        )
    }

    // ## m5-t00a fix round 2 (m)
    /// Whether the last frame drew a menu item's key hint with no text.
    fn empty_hint(cx: &App) -> bool {
        cx.try_global::<hacivat_ui::text::TextRegistry>()
            .is_some_and(|r| {
                r.frame
                    .iter()
                    .any(|t| t.path.ends_with("#menu-item-hint") && t.text.trim().is_empty())
            })
    }

    /// The explorer at `width` px, then ⋯ clicked (it sits at the toolbar's right end).
    fn narrow_with_overflow(width: f32) -> Vec<Step> {
        vec![
            step(
                move |window, cx| {
                    if let Some(ws) = window.root::<Workspace>().flatten() {
                        ws.update(cx, |ws, cx| ws.set_explorer_width(width, cx));
                    }
                },
                |window, cx| new_bounds(window, cx).is_some(),
            ),
            step(
                move |window, cx| {
                    let Some(new) = new_bounds(window, cx) else {
                        return;
                    };
                    // The bar's 8 px padding left of New; ⋯ is 24 px wide, 8 px from the end.
                    let left = new.left() - gpui::px(8.0);
                    let at = gpui::point(left + gpui::px(width - 8.0 - 12.0), new.center().y);
                    click(at, window, cx);
                },
                |_, cx| menu_rows(cx) > 0,
            ),
        ]
    }

    pub(in super::super) fn steps(state: Xtb) -> Vec<Step> {
        let mut out = Vec::new();
        if state.connects() {
            out.extend(connect_dev());
        }
        match state {
            Xtb::Toolbar => {}
            Xtb::ToolbarTip => out.push(step(
                |window, cx| {
                    let Some(new) = new_bounds(window, cx) else {
                        return;
                    };
                    // Connect follows New ▾ (## m4b-explorer-2: its group's 4 px gap, then
                    // the 28 px tool button).
                    let at = gpui::point(
                        new.right()
                            + gpui::px(explorer::TOOLBAR_GROUP_GAP_PX)
                            + gpui::px(hacivat_ui::button::TOOL_BUTTON_PX / 2.0),
                        new.center().y,
                    );
                    hover(at, window, cx);
                },
                |_, cx| tip_shown(cx),
            )),
            Xtb::ToolbarNarrow => out.extend(narrow_with_overflow(NARROW_PX)),
            Xtb::ToolbarMin => out.extend(narrow_with_overflow(MIN_PX)),
            Xtb::ConnMenu => {
                out.push(step(
                    |window, cx| explorer::open_context_menu(None, window, cx),
                    |_, cx| menu_rows(cx) > 0,
                ));
                out.push(open_submenu());
            }
            Xtb::SchemaMenu => {
                out.push(step(
                    |window, cx| {
                        let Some(id) = profile_named(cx, CACHED) else {
                            return;
                        };
                        let cat = catalog(
                            DbmsKind::Postgres,
                            vec![
                                schema(
                                    DbmsKind::Postgres,
                                    &["orders", "public"],
                                    false,
                                    vec![
                                        table("orders", Some(16_400), &[("id", "bigint")]),
                                        table("customers", Some(16_410), &[("id", "bigint")]),
                                    ],
                                ),
                                schema(
                                    DbmsKind::Postgres,
                                    &["orders", "audit"],
                                    false,
                                    vec![table("log", Some(16_420), &[("id", "bigint")])],
                                ),
                            ],
                        );
                        adapter::set_catalog(id, Some(cat), None, cx);
                        let tree = explorer::tree(cx);
                        if let Some(tree) = tree {
                            let keys = [
                                adapter::profile_key(id),
                                adapter::database_key(id, "orders"),
                            ];
                            tree.update(cx, |t, cx| t.set_expanded_keys(keys, cx));
                        }
                        explorer::focus_list(window, cx);
                    },
                    |_, cx| {
                        profile_named(cx, CACHED).is_some_and(|id| {
                            let key =
                                adapter::namespace_key(id, &NsKey::schema(["orders", "public"]));
                            explorer::tree(cx).is_some_and(|t| t.read(cx).row_bounds(key).is_some())
                        })
                    },
                ));
                out.push(step(
                    |window, cx| {
                        let Some(id) = profile_named(cx, CACHED) else {
                            return;
                        };
                        let key = adapter::namespace_key(id, &NsKey::schema(["orders", "public"]));
                        let Some(b) = explorer::tree(cx).and_then(|t| t.read(cx).row_bounds(key))
                        else {
                            return;
                        };
                        hacivat_app::explorer::open_node_menu(
                            key,
                            gpui::point(b.left() + gpui::px(40.0), b.bottom()),
                            window,
                            cx,
                        );
                    },
                    |_, cx| menu_rows(cx) > 0,
                ));
                out.push(open_submenu());
            }
            Xtb::EngineMarks => out.push(step(
                |window, cx| {
                    let Some(id) = profile_named(cx, DEV) else {
                        return;
                    };
                    let Some(b) = explorer::tree(cx)
                        .and_then(|t| t.read(cx).row_bounds(adapter::profile_key(id)))
                    else {
                        return;
                    };
                    // Over the root's engine mark (after its chevron).
                    hover(
                        gpui::point(b.left() + gpui::px(30.0), b.center().y),
                        window,
                        cx,
                    );
                },
                |_, cx| tip_shown(cx),
            )),
            Xtb::DialogEngineMarks => {}
        }
        out
    }
}
// ## xtb-t5-shots
