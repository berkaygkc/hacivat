//! The workspace shell: joins the UI crates and the core crates (§5.1). Shell and globals in
//! Task 13, commands and menus in Task 16, the settings UI in Task 17.

#[cfg(feature = "bench")]
pub mod bench;
pub mod commands;
pub mod connections;
// ## m4-t01b-seams: the M4 explorer tree and the DDL view tab.
pub mod ddl_view;
pub mod explorer;
// ## m3a-t01b-seams
pub mod console;
pub mod exec_ui;
// ## m3b-t01b-seams: the history dialog (Task 27).
pub mod history;
pub mod l10n_global;
pub mod menus;
pub mod results;
// ## m4b-t01b-seams: the script workspace (M4b, L14).
pub mod scripts;
pub mod settings_ui;
pub mod shell;
pub mod theme_pref;

pub use shell::{AppState, SessionOverrides, Startup, start};

// ## m4b-demofix-6 fix round 4 (m6)
/// Installs the app's panic hooks; `main` calls it after every other hook is set (a later
/// hook would replace them): a panic the SQL analysis contains is reported by its place only,
/// never with the user's SQL (`hacivat_sql_editor::install_quiet_panic_hook`).
pub fn install_panic_hooks() {
    hacivat_sql_editor::install_quiet_panic_hook();
}

use hacivat_ui_core::gpui_surface::{App, Global, SharedString};

/// The pending first chord of a multi-key binding, shown in the status bar (`None` when idle).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PendingChord(pub Option<SharedString>);

impl Global for PendingChord {}

/// Installs the app's globals (the pending chord, the tab-content registry, the shell hooks,
/// the action registry and the toast queue), then runs every task's registration. Settings,
/// localization, theme and keymap come from [`start`], which calls this once per app.
pub fn init(cx: &mut App) {
    cx.set_global(PendingChord::default());
    shell::install_globals(cx);
    // registrations (append-only)
    commands::install(cx);
    settings_ui::install(cx);
    // ## m2a-t01-interfaces
    connections::install(cx);
    // ## m3a-t01b-seams
    console::install(cx);
    results::install(cx);
    exec_ui::install(cx);
    // ## m3b-t01b-seams
    history::install(cx);
    // ## m4-t01b-seams
    explorer::install(cx);
    ddl_view::install(cx);
    // ## m4b-t01b-seams
    scripts::install(cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn init_installs_an_idle_pending_chord(cx: &mut TestAppContext) {
        cx.update(|cx| {
            init(cx);
            menus::rebuild(cx);
            assert_eq!(cx.global::<PendingChord>(), &PendingChord(None));
            assert!(cx.has_global::<shell::TabContentRegistry>());
            assert!(cx.has_global::<shell::ShellHooks>());
        });
    }
}
