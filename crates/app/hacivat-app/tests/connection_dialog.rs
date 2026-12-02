//! The connection dialog (Task 17; NOTES surfaces 1 and 2): size and focus, the keyboard path,
//! paste in every field, the URL row, Copy as URL, per-engine fields, retention, validation,
//! save, edit and the inline fixes.
//!
//! Core work (validation, the keyring probe, profile writes) runs on the core runtime, so tests
//! that save wait for it with `wait_until`/`wait_task` (P22).

mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{ClipboardItem, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};
use hacivat_app::connections::ConnectionsModel;
use hacivat_app::connections::dialog::{
    ConnectionDialog, DialogMode, open_connection_dialog, open_dialog,
};
use hacivat_app::connections::fixes::FixAction;
use hacivat_app::connections::test_strip::{TestStripEvent, TestStripState};
use hacivat_driver::fake::FakeDriver;
use hacivat_net::TlsMode;
use hacivat_proto::{DbmsKind, EnvTag};
use hacivat_secrets::{
    MemoryBackend, Retention, SecretBackend, SecretError, SecretKey, SecretSlot, SecretString,
};
use hacivat_session::profile::{ProfileDraft, ProfileEndpoint};
use hacivat_ui::select::SelectEvent;
use hacivat_ui::text::TextSource;
use support::*;

// ---- opening ------------------------------------------------------------------------------------

/// A connections shell in `lang` with the New dialog open.
fn open_new(cx: &mut TestAppContext, lang: &str) -> &'static mut VisualTestContext {
    let vcx = shell_with_connections(cx, lang);
    open(vcx, DialogMode::New)
}

fn open(vcx: &'static mut VisualTestContext, mode: DialogMode) -> &'static mut VisualTestContext {
    in_window(vcx, |window, cx| open_connection_dialog(mode, window, cx));
    // The keyring probe runs on the core runtime (P36).
    settle(vcx, Duration::from_millis(20));
    vcx
}

/// A secret backend whose keyring is not usable (P36): the memory store, probing `false`.
struct NoKeyring(MemoryBackend);

impl SecretBackend for NoKeyring {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretError> {
        self.0.get(key)
    }
    fn put(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretError> {
        self.0.put(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.0.delete(key)
    }
    fn name(&self) -> &'static str {
        "no-keyring"
    }
    fn probe_available(&self) -> bool {
        false
    }
}

fn open_new_without_keyring(cx: &mut TestAppContext) -> &'static mut VisualTestContext {
    let vcx = shell_with_backend(cx, "en", None, Arc::new(NoKeyring(MemoryBackend::new())));
    let vcx = open(vcx, DialogMode::New);
    // The probe answer lands whenever the core's blocking pool gets to it (slower than the
    // fixed wait in `open` on Windows runners): wait for it, not for a fixed time.
    wait_until(vcx, "the keyring probe to land", |vcx| {
        remember_option_disabled(vcx, Retention::Forever)
    });
    vcx
}

/// A shell with a saved production profile `name` whose password is kept by `retention`, and
/// its Edit dialog open.
fn open_edit_saved(
    cx: &mut TestAppContext,
    name: &str,
    retention: Retention,
) -> &'static mut VisualTestContext {
    let vcx = shell_with_connections(cx, "en");
    let mut draft = ProfileDraft::new();
    draft.profile.name = name.to_string();
    draft.profile.environment = Some(EnvTag::Production);
    draft.profile.endpoint = ProfileEndpoint::Server {
        host: "db-prod.acme.io".to_string(),
        port: None,
    };
    draft.profile.retention = retention;
    draft.profile.user = Some("deploy".to_string());
    draft.profile.database = Some("orders".to_string());
    draft.password = Some(SecretString::from("hv_test_pw".to_string()));
    let id = draft.profile.id;
    let saved = vcx.cx.update(|cx| ConnectionsModel::save(cx, draft));
    wait_task(vcx, saved).expect("the profile saves");
    assert!(
        keyring_entry(vcx).is_some(),
        "the saved password is in the keyring"
    );
    open(vcx, DialogMode::Edit(id))
}

fn dialog(vcx: &VisualTestContext) -> Entity<ConnectionDialog> {
    in_window(vcx, |window, cx| open_dialog(window, cx)).expect("a connection dialog is open")
}

fn read<R>(vcx: &VisualTestContext, f: impl FnOnce(&ConnectionDialog, &gpui::App) -> R) -> R {
    let d = dialog(vcx);
    vcx.cx.read(|cx| f(d.read(cx), cx))
}

// ---- keys and fields ----------------------------------------------------------------------------

fn primary(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-{key}")
    } else {
        format!("ctrl-{key}")
    }
}

fn primary_shift(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-shift-{key}")
    } else {
        format!("ctrl-shift-{key}")
    }
}

fn keys(vcx: &mut VisualTestContext, k: &str) {
    vcx.simulate_keystrokes(k);
    frames(vcx);
}

// ## m4b-refresh-fix
/// Settles, then delivers the frames the dialog asked for (a scroll that follows the focus, a
/// reveal) as the platform does (`support::settle_frames`, never a forced refresh).
fn frames(vcx: &VisualTestContext) {
    vcx.run_until_parked();
    settle_frames(vcx, 8);
}

fn focus_field(vcx: &VisualTestContext, name: &str) {
    let input = read(vcx, |d, _| d.input(name)).unwrap_or_else(|| panic!("no field {name}"));
    let handle = vcx.cx.read(|cx| input.focus_handle(cx));
    in_window(vcx, |window, cx| window.focus(&handle, cx));
    frames(vcx);
}

fn type_into(vcx: &mut VisualTestContext, name: &str, text: &str) {
    focus_field(vcx, name);
    vcx.simulate_input(text);
    vcx.run_until_parked();
}

/// Replaces field `name`'s text by typing.
fn set_field(vcx: &mut VisualTestContext, name: &str, text: &str) {
    focus_field(vcx, name);
    keys(vcx, &primary("a"));
    vcx.simulate_input(text);
    vcx.run_until_parked();
}

fn fill(vcx: &mut VisualTestContext, pairs: &[(&str, &str)]) {
    for (name, text) in pairs {
        type_into(vcx, name, text);
    }
}

fn paste_into(vcx: &mut VisualTestContext, name: &str, text: &str) {
    focus_field(vcx, name);
    vcx.cx
        .write_to_clipboard(ClipboardItem::new_string(text.to_string()));
    keys(vcx, &primary("v"));
}

fn field(vcx: &VisualTestContext, name: &str) -> String {
    read(vcx, |d, cx| d.field_value(name, cx)).unwrap_or_else(|| panic!("no field {name}"))
}

fn password_value(vcx: &VisualTestContext) -> String {
    field(vcx, "password")
}

fn url_row(vcx: &VisualTestContext) -> String {
    field(vcx, "url")
}

fn tinted(vcx: &VisualTestContext, name: &str) -> bool {
    read(vcx, |d, _| d.is_tinted(name))
}

fn engine(vcx: &VisualTestContext) -> DbmsKind {
    read(vcx, |d, _| d.profile().engine)
}

fn env_pressed(vcx: &VisualTestContext) -> Option<EnvTag> {
    read(vcx, |d, _| d.profile().environment)
}

fn remember(vcx: &VisualTestContext) -> Retention {
    read(vcx, |d, _| d.profile().retention)
}

fn draft_tls_mode(vcx: &VisualTestContext) -> TlsMode {
    read(vcx, |d, _| d.profile().tls.mode)
}

/// Whether the TLS mode Select offers `mode` disabled: the option list the Select itself holds.
fn tls_option_disabled(vcx: &VisualTestContext, mode: TlsMode) -> bool {
    let at = [
        TlsMode::Auto,
        TlsMode::Require,
        TlsMode::VerifyCa,
        TlsMode::VerifyFull,
        TlsMode::Disable,
    ]
    .iter()
    .position(|m| *m == mode)
    .expect("a mode of the select");
    let select = read(vcx, |d, _| d.tls_select());
    vcx.cx.read(|cx| select.read(cx).options()[at].disabled)
}

/// Whether the Remember Select offers `retention` disabled (its own option list).
fn remember_option_disabled(vcx: &VisualTestContext, retention: Retention) -> bool {
    let at = Retention::ALL
        .iter()
        .position(|r| *r == retention)
        .expect("a retention");
    let select = read(vcx, |d, _| d.remember_select());
    vcx.cx.read(|cx| select.read(cx).options()[at].disabled)
}

fn focused_field(vcx: &VisualTestContext) -> String {
    let d = dialog(vcx);
    in_window(vcx, |window, cx| d.read(cx).focused_field(window, cx))
        .unwrap_or("<outside>")
        .to_string()
}

/// Focuses `start`, then presses Tab until the focus comes back to it (or 40 presses).
fn tab_walk(vcx: &mut VisualTestContext, start: &str) -> Vec<String> {
    focus_field(vcx, start);
    let mut seen = vec![focused_field(vcx)];
    for _ in 0..40 {
        keys(vcx, "tab");
        let now = focused_field(vcx);
        seen.push(now.clone());
        if now == start {
            break;
        }
    }
    seen
}

/// Clicks the center of the element with debug selector `selector`.
fn click_selector(vcx: &mut VisualTestContext, selector: &str) {
    vcx.run_until_parked();
    let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
    let bounds = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element `{selector}` drawn"));
    vcx.simulate_click(bounds.center(), Modifiers::none());
    frames(vcx);
}

// ## m4b-demofix-7 fix round 1 (I2): `support::scroll_form_body_to`, where a user scrolls.
fn scroll_into_view(vcx: &mut VisualTestContext, selector: &'static str) {
    scroll_form_body_to(vcx, selector);
}

/// Clicks the button with ID `id`.
fn click(vcx: &mut VisualTestContext, id: &str) {
    click_selector(vcx, &format!("button-{id}"));
}

fn choose_engine(vcx: &mut VisualTestContext, kind: DbmsKind) {
    let at = [
        DbmsKind::Postgres,
        DbmsKind::MySql,
        DbmsKind::MariaDb,
        DbmsKind::Sqlite,
    ]
    .iter()
    .position(|k| *k == kind)
    .expect("an engine of the form");
    click_selector(vcx, &format!("segmented-conn-engine-{at}"));
}

fn has_field(vcx: &mut VisualTestContext, name: &str) -> bool {
    vcx.run_until_parked();
    let selector: &'static str = Box::leak(format!("conn-field-{name}").into_boxed_str());
    vcx.debug_bounds(selector).is_some()
}

fn layer_width(vcx: &mut VisualTestContext) -> f32 {
    vcx.run_until_parked();
    f32::from(
        vcx.debug_bounds("form-dialog")
            .expect("the form dialog is drawn")
            .size
            .width,
    )
}

fn emit_strip_fix(vcx: &mut VisualTestContext, fix: FixAction) {
    let strip = read(vcx, |d, _| d.strip());
    in_window(vcx, |window, cx| {
        let _ = window;
        strip.update(cx, |_, cx| cx.emit(TestStripEvent::Fix(fix)));
    });
    vcx.run_until_parked();
}

fn set_remember(vcx: &mut VisualTestContext, retention: Retention) {
    let select = read(vcx, |d, _| d.remember_select());
    let at = Retention::ALL
        .iter()
        .position(|r| *r == retention)
        .expect("a retention");
    vcx.cx.update(|cx| {
        select.update(cx, |s, cx| {
            s.set_selected(at, cx);
            cx.emit(SelectEvent::Changed(at));
        })
    });
    vcx.run_until_parked();
}

// ---- what the frame shows -----------------------------------------------------------------------

/// The text of the label with ID `id`, if drawn.
fn label(vcx: &VisualTestContext, id: &str) -> Option<String> {
    let needle = format!("#{id}");
    registry_frame(vcx)
        .into_iter()
        .find(|r| r.path.ends_with(&needle))
        .map(|r| r.text.to_string())
}

fn dialog_title(vcx: &VisualTestContext) -> String {
    label(vcx, "conn-dialog-title").expect("the dialog title is drawn")
}

fn dialog_subtitle(vcx: &VisualTestContext) -> String {
    label(vcx, "conn-dialog-subtitle").expect("the dialog subtitle is drawn")
}

fn env_hint(vcx: &VisualTestContext) -> String {
    label(vcx, "env-hint").expect("an environment hint is drawn")
}

fn issue_under(vcx: &VisualTestContext, name: &str) -> Option<String> {
    label(vcx, &format!("issue-{name}"))
}

/// The inline notice's lines in order; a parameter row is its key, a space and the rest.
fn notice_lines(vcx: &VisualTestContext) -> Vec<String> {
    let texts: Vec<_> = registry_frame(vcx)
        .into_iter()
        .filter(|r| r.path.contains("hacivat-ui/src/notice.rs:"))
        .collect();
    let mut out = Vec::new();
    let mut it = texts.into_iter();
    while let Some(r) = it.next() {
        if r.source == TextSource::Data {
            let rest = it.next().map(|n| n.text.to_string()).unwrap_or_default();
            out.push(format!("{} {}", r.text, rest));
        } else {
            out.push(r.text.to_string());
        }
    }
    out
}

/// The line of `path`'s file (`…/checkbox.rs:141:21` gives 141).
fn line_of(path: &str) -> u32 {
    path.rsplit(':')
        .nth(1)
        .and_then(|l| l.parse().ok())
        .unwrap_or(0)
}

/// The checkbox labels drawn (without their sub-labels), in paint order.
fn checkbox_labels(vcx: &VisualTestContext) -> Vec<String> {
    let texts: Vec<_> = registry_frame(vcx)
        .into_iter()
        .filter(|r| r.path.contains("hacivat-ui/src/checkbox.rs:"))
        .collect();
    let first = texts.iter().map(|r| line_of(&r.path)).min().unwrap_or(0);
    texts
        .into_iter()
        .filter(|r| line_of(&r.path) == first)
        .map(|r| r.text.to_string())
        .collect()
}

/// The labels of the Authentication segments (the translated segment labels that are not
/// environment names).
fn auth_segments(vcx: &VisualTestContext) -> Vec<String> {
    let envs = ["local", "dev", "test", "staging", "production"];
    registry_frame(vcx)
        .into_iter()
        .filter(|r| r.path.contains("hacivat-ui/src/segmented.rs:"))
        .filter(|r| r.source == TextSource::Fluent && !envs.contains(&r.text.as_ref()))
        .map(|r| r.text.to_string())
        .collect()
}

fn clipboard(vcx: &VisualTestContext) -> String {
    vcx.cx
        .read_from_clipboard()
        .and_then(|c| c.text())
        .unwrap_or_default()
}

fn profile_names(vcx: &VisualTestContext) -> Vec<String> {
    vcx.cx.read(|cx| {
        cx.global::<ConnectionsModel>()
            .profiles()
            .iter()
            .map(|p| p.name.clone())
            .collect()
    })
}

/// The stored password of the first profile, straight from the backend.
fn keyring_entry(vcx: &VisualTestContext) -> Option<()> {
    let id = vcx.cx.read(|cx| {
        cx.global::<ConnectionsModel>()
            .profiles()
            .first()
            .map(|p| p.id)
            .expect("a saved profile")
    });
    let key = SecretKey {
        profile: id,
        slot: SecretSlot::DbPassword,
    };
    secret_backend(vcx)
        .get(&key)
        .expect("the backend answers")
        .map(|_| ())
}

/// Waits (real time, at most [`WAIT`]) until a save in flight is done: validation (which
/// loads the platform roots for TLS) and the profile write run on the core runtime.
fn wait(vcx: &VisualTestContext) {
    wait_until(vcx, "the save to finish", |vcx| {
        !in_window(vcx, |window, cx| {
            open_dialog(window, cx).is_some_and(|d| d.read(cx).is_saving())
        })
    });
    // ## m4b-refresh-fix: and the frames it asked for (an issue revealed), as the platform does.
    frames(vcx);
}

// ---- the brief's tests --------------------------------------------------------------------------

#[gpui::test]
fn new_dialog_is_640_and_focuses_host(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
    assert_eq!(layer_width(vcx), 640.0);
    assert_eq!(focused_field(vcx), "host");
}

#[gpui::test]
// ## m2b-t20-ssh: the mock's order now has the SSH disclosure between TLS and Advanced.
// ## m4-t20-scope (named exception): and the Schemas disclosure between SSH and Advanced (M4
// mock 7).
fn tab_order_matches_the_mock(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    assert_eq!(
        tab_walk(vcx, "url"),
        [
            "url",
            "engine",
            "name",
            "environment",
            "read-only",
            "host",
            "port",
            "database",
            "user",
            "auth",
            "password",
            "remember",
            "tls",
            "ssh",
            "scope",
            "advanced",
            "test",
            "cancel",
            "save",
            "save-connect",
            "url"
        ]
    );
}

#[gpui::test]
fn paste_url_into_host_fills_tints_and_explains(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    paste_into(
        vcx,
        "host",
        "postgres://deploy:s3cret@db-prod-us.acme.io:5433/orders?sslmode=verify-full&application_name=hv&foo=bar",
    );
    assert_eq!(field(vcx, "host"), "db-prod-us.acme.io");
    assert_eq!(field(vcx, "port"), "5433");
    assert!(tinted(vcx, "host"));
    assert_eq!(
        notice_lines(vcx),
        [
            "Filled from the pasted URL.",
            "The password was taken out of the URL. It goes to the Keychain when you save.",
            "sslmode=verify-full became Encryption: Verify full",
            "application_name=hv became Application name",
            "foo=bar isn't a connection option for PostgreSQL, so it was left out"
        ]
    );
    vcx.executor().advance_clock(Duration::from_millis(1840));
    vcx.run_until_parked();
    assert!(!tinted(vcx, "host"));
    click(vcx, "notice-undo");
    assert_eq!(field(vcx, "host"), "");
}

#[gpui::test]
fn paste_into_password_field_is_literal(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    paste_into(vcx, "password", "postgres://x@y/z");
    assert_eq!(password_value(vcx), "postgres://x@y/z");
    assert_eq!(field(vcx, "host"), "");
    assert!(notice_lines(vcx).is_empty());
}

#[gpui::test]
fn non_url_in_url_field_changes_nothing(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    paste_into(vcx, "url", "hello world");
    assert_eq!(
        notice_lines(vcx),
        [
            "Hacivat can't read this as a connection URL. Nothing was changed.",
            "It reads postgres://, mysql://, mariadb://, jdbc:… URLs, key=value strings and SQLite file paths."
        ]
    );
}

#[gpui::test]
fn other_engine_asks_before_switching(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    type_into(vcx, "host", "h");
    paste_into(vcx, "url", "mysql://root@m/db");
    assert_eq!(
        notice_lines(vcx)[0],
        "This is a MySQL URL, and the form is set to PostgreSQL."
    );
    assert_eq!(engine(vcx), DbmsKind::Postgres);
    click(vcx, "notice-switch");
    assert_eq!(
        (engine(vcx), field(vcx, "host")),
        (DbmsKind::MySql, "m".into())
    );
}

#[gpui::test]
fn untouched_form_switches_and_says_so(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    paste_into(vcx, "url", "mysql://root@m/db");
    assert_eq!(engine(vcx), DbmsKind::MySql);
    assert!(notice_lines(vcx).contains(&"Engine set to MySQL from the URL.".to_string()));
}

#[gpui::test]
fn url_row_mirrors_and_masks(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    fill(
        vcx,
        &[
            ("host", "db"),
            ("database", "app"),
            ("user", "u"),
            ("password", "pw"),
        ],
    );
    assert_eq!(url_row(vcx), "postgresql://u:****@db/app");
}

#[gpui::test]
fn copy_url_never_includes_password(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    fill(
        vcx,
        &[
            ("host", "db"),
            ("database", "app"),
            ("user", "u"),
            ("password", "pw"),
        ],
    );
    keys(vcx, &primary_shift("c"));
    assert_eq!(clipboard(vcx), "postgresql://u@db/app");
    // NOTES §2 (P31).
    assert_eq!(
        toast_texts(vcx),
        [
            "Copied as URL",
            "postgresql://u@db/app",
            "The password isn't included."
        ]
    );
}

#[gpui::test]
fn sqlite_swaps_server_for_file(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::Sqlite);
    assert!(has_field(vcx, "file") && !has_field(vcx, "host"));
    assert_eq!(
        checkbox_labels(vcx),
        [
            "Read-only",
            "Open the file read-only",
            "Create the file if it doesn't exist"
        ]
    );
}

#[gpui::test]
fn mysql_hides_pgpass(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::MySql);
    assert_eq!(
        auth_segments(vcx),
        ["Password", "Client certificate", "None"]
    );
}

// ## m2b-t19-tls: MySQL and MariaDB verify the chain since M2b (B10): M2a's P11 is gone.
#[gpui::test]
fn every_engine_offers_verify_ca(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    assert!(!tls_option_disabled(vcx, TlsMode::VerifyCa));
    choose_engine(vcx, DbmsKind::MySql);
    assert!(!tls_option_disabled(vcx, TlsMode::VerifyCa));
    choose_engine(vcx, DbmsKind::MariaDb);
    assert!(!tls_option_disabled(vcx, TlsMode::VerifyCa));
}

#[gpui::test]
fn escape_in_a_field_closes_the_dialog(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    // The focus is in Host (P16).
    type_into(vcx, "host", "h");
    keys(vcx, "escape");
    assert!(layer_ids(vcx).is_empty());
}

#[gpui::test]
fn inline_fix_reenter_clears_and_focuses_password(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    // P40.
    fill(vcx, &[("host", "db"), ("password", "pw")]);
    emit_strip_fix(vcx, FixAction::ReenterPassword);
    assert_eq!(password_value(vcx), "");
    assert_eq!(focused_field(vcx), "password");
    // ## m2b-t19-tls: no fix weakens the TLS mode any more (B6: "Encrypt without verifying"
    // is gone); the mode stays as typed.
    assert_eq!(draft_tls_mode(vcx), TlsMode::Auto);
}

#[gpui::test]
fn environment_hint_rules(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    type_into(vcx, "host", "db.acme.io");
    assert_eq!(
        env_hint(vcx),
        "Asked when you save, because this host isn't on this Mac."
    );
    set_field(vcx, "host", "127.0.0.1");
    assert_eq!(env_hint(vcx), "Set to local: the server runs on this Mac.");
    assert_eq!(env_pressed(vcx), Some(EnvTag::Local));
}

#[gpui::test]
fn remember_defaults_to_forever_and_disables_without_keyring(cx: &mut TestAppContext) {
    assert_eq!(remember(open_new(cx, "en")), Retention::Forever);
    let vcx = open_new_without_keyring(cx);
    assert!(remember_option_disabled(vcx, Retention::Forever));
    assert_eq!(remember(vcx), Retention::UntilRestart);
}

#[gpui::test]
fn validation_issues_block_save_inline(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    keys(vcx, &primary("s"));
    wait(vcx);
    assert_eq!(issue_under(vcx, "host"), Some("Enter a host.".into()));
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
}

#[gpui::test]
fn save_local_profile_without_prompt(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    fill(vcx, &[("host", "localhost"), ("database", "shop")]);
    keys(vcx, &primary("s"));
    wait(vcx);
    assert!(layer_ids(vcx).is_empty());
    assert_eq!(profile_names(vcx), ["shop-local"]);
    assert_eq!(toast_texts(vcx), ["Saved shop-local"]);
}

#[gpui::test]
fn remote_save_waits_for_an_environment(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    fill(vcx, &[("host", "db.acme.io")]);
    keys(vcx, &primary("s"));
    // The save is held on the production-tag prompt (T20), which waits for the user, so the
    // dialog stays "saving" on purpose: wait for the prompt layer instead of the save.
    wait_until(vcx, "the production-tag prompt", |vcx| {
        layer_ids(vcx).contains(&"production-prompt")
    });
    assert!(profile_names(vcx).is_empty());
    assert!(layer_ids(vcx).contains(&"connection-dialog"));
}

#[gpui::test]
fn edit_mode_titles_and_retention_change(cx: &mut TestAppContext) {
    let vcx = open_edit_saved(cx, "orders-prod", Retention::Forever);
    assert_eq!(dialog_title(vcx), "Edit orders-prod");
    assert_eq!(
        dialog_subtitle(vcx),
        "Saved · changes apply on the next connect"
    );
    set_remember(vcx, Retention::Never);
    keys(vcx, &primary("s"));
    wait(vcx);
    assert!(keyring_entry(vcx).is_none());
}

#[gpui::test]
fn language_switch_keeps_typed_values(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    type_into(vcx, "host", "db.acme.io");
    switch_to(vcx, "tr");
    vcx.run_until_parked();
    assert_eq!(field(vcx, "host"), "db.acme.io");
    assert_eq!(dialog_title(vcx), "Yeni bağlantı");
}

// ---- beyond the brief ---------------------------------------------------------------------------

#[gpui::test]
fn shift_tab_from_the_url_wraps_to_save_and_connect(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    focus_field(vcx, "url");
    keys(vcx, "shift-tab");
    assert_eq!(focused_field(vcx), "save-connect");
    keys(vcx, "tab");
    assert_eq!(focused_field(vcx), "url");
}

#[gpui::test]
fn a_picked_file_fills_its_field_and_joins_the_approved_roots(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    let path = std::path::PathBuf::from("/opt/certs/company-ca.pem");
    let d = dialog(vcx);
    in_window(vcx, |window, cx| {
        d.update(cx, |d, cx| {
            d.picked(
                hacivat_app::connections::dialog::form::Field::Ca,
                path.clone(),
                window,
                cx,
            )
        })
    });
    vcx.run_until_parked();
    assert_eq!(field(vcx, "ca"), "/opt/certs/company-ca.pem");
    assert_eq!(
        read(vcx, |d, _| d.profile().tls.ca_file.clone()),
        Some(path.clone())
    );
    let roots = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::dialog::DialogEnv>()
            .approved_roots
            .list()
    });
    assert!(roots.contains(&path));
}

#[gpui::test]
fn keep_engine_leaves_the_form_alone(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    type_into(vcx, "host", "h");
    paste_into(vcx, "url", "mysql://root@m/db");
    click(vcx, "notice-keep");
    assert!(notice_lines(vcx).is_empty());
    assert_eq!(
        (engine(vcx), field(vcx, "host")),
        (DbmsKind::Postgres, "h".into())
    );
}

#[gpui::test]
fn save_and_connect_saves_then_connects(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    fill(vcx, &[("host", "localhost"), ("database", "shop")]);
    keys(vcx, &primary("enter"));
    wait(vcx);
    assert!(layer_ids(vcx).is_empty());
    let (names, current, first) = vcx.cx.read(|cx| {
        let m = cx.global::<ConnectionsModel>();
        let names: Vec<String> = m.profiles().iter().map(|p| p.name.clone()).collect();
        (names, m.current(), m.profiles().first().map(|p| p.id))
    });
    assert_eq!(names, ["shop-local"]);
    assert_eq!(current, first, "the saved profile is the one connecting");
}

#[gpui::test]
fn a_read_only_store_explains_and_saves_nothing(cx: &mut TestAppContext) {
    let vcx = shell_with_connections_file(cx, "en", "version = 2\n");
    let vcx = open(vcx, DialogMode::New);
    let why = "Connections can't be saved now, because the connections file can't be written.";
    // Explained from the start, before any save.
    assert!(
        notice_lines(vcx).contains(&why.to_string()),
        "{:?}",
        notice_lines(vcx)
    );
    // The fields take no input.
    type_into(vcx, "host", "localhost");
    assert_eq!(field(vcx, "host"), "");
    assert!(read(vcx, |d, cx| d
        .input("host")
        .unwrap()
        .read(cx)
        .is_read_only()));
    // Save does nothing but keep the explanation.
    click(vcx, "conn-save");
    keys(vcx, &primary("s"));
    wait(vcx);
    assert!(profile_names(vcx).is_empty());
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
    assert!(notice_lines(vcx).contains(&why.to_string()));
}

#[gpui::test]
fn a_pasted_password_never_reaches_the_url_row_or_the_clipboard(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    paste_into(vcx, "host", "postgres://deploy:s3cret@db.acme.io/orders");
    assert_eq!(url_row(vcx), "postgresql://deploy:****@db.acme.io/orders");
    keys(vcx, &primary_shift("c"));
    assert_eq!(clipboard(vcx), "postgresql://deploy@db.acme.io/orders");
    let frame: Vec<String> = registry_frame(vcx)
        .into_iter()
        .map(|r| r.text.to_string())
        .collect();
    assert!(frame.iter().all(|t| !t.contains("s3cret")));
}

// ---- fix round 1 ---------------------------------------------------------------------------

/// The URL row with its port set to `port` (the row's own text, edited).
fn edit_row_port(vcx: &mut VisualTestContext, host: &str, port: &str) {
    let row = url_row(vcx);
    let edited = row.replacen(&format!("@{host}/"), &format!("@{host}:{port}/"), 1);
    assert_ne!(row, edited, "the row names {host}");
    set_field(vcx, "url", &edited);
    keys(vcx, "enter");
}

#[gpui::test]
fn editing_the_url_row_keeps_the_pasted_password(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    paste_into(vcx, "host", "postgres://deploy:s3cret@db.acme.io/orders");
    let before = password_value(vcx);
    assert!(!before.is_empty());
    edit_row_port(vcx, "db.acme.io", "6000");
    assert_eq!(field(vcx, "port"), "6000");
    // The row's `****` is never taken as a new password.
    assert_eq!(password_value(vcx), before);
    assert_ne!(password_value(vcx), "****");
}

#[gpui::test]
fn editing_the_url_row_in_edit_mode_keeps_the_stored_password(cx: &mut TestAppContext) {
    let vcx = open_edit_saved(cx, "orders-prod", Retention::Forever);
    assert!(url_row(vcx).contains(":****@"), "{}", url_row(vcx));
    edit_row_port(vcx, "db-prod.acme.io", "6000");
    assert_eq!(field(vcx, "port"), "6000");
    assert_eq!(password_value(vcx), "");
    keys(vcx, &primary("s"));
    wait(vcx);
    let id = vcx
        .cx
        .read(|cx| cx.global::<ConnectionsModel>().profiles()[0].id);
    let stored = secret_backend(vcx)
        .get(&SecretKey {
            profile: id,
            slot: SecretSlot::DbPassword,
        })
        .expect("the backend answers")
        .expect("the stored password is still there");
    use secrecy::ExposeSecret as _;
    assert_ne!(stored.expose_secret(), "****");
    assert_eq!(read_port(vcx), Some(6000));
}

fn read_port(vcx: &VisualTestContext) -> Option<u16> {
    vcx.cx.read(
        |cx| match &cx.global::<ConnectionsModel>().profiles()[0].endpoint {
            ProfileEndpoint::Server { port, .. } => *port,
            _ => None,
        },
    )
}

#[gpui::test]
fn machine_text_is_mono_and_secrets_and_placeholders_are_not(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    fill(vcx, &[("host", "db.acme.io"), ("password", "pw")]);
    vcx.run_until_parked();
    let family = |vcx: &VisualTestContext, name: &str| {
        read(vcx, |d, cx| {
            d.input(name).unwrap().read(cx).painted_family().to_string()
        })
    };
    assert_eq!(family(vcx, "host"), "Fragment Mono");
    // The URL row mirrors the host: mono too.
    assert_eq!(family(vcx, "url"), "Fragment Mono");
    assert_ne!(family(vcx, "password"), "Fragment Mono");
    // An empty field shows its placeholder in the sans face.
    assert_ne!(family(vcx, "database"), "Fragment Mono");
}

#[gpui::test]
fn a_url_pasted_into_an_extra_property_fills_the_form(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    click_selector(vcx, "disclosure-conn-advanced");
    // ## m4b-demofix-7 fix round 1 (I2): Advanced shows from its top; a user scrolls down to
    // its Add row.
    scroll_into_view(vcx, "button-conn-extra-add");
    click(vcx, "conn-extra-add");
    let key = read(vcx, |d, _| d.extra_keys())
        .pop()
        .expect("an extra row");
    let handle = vcx.cx.read(|cx| key.focus_handle(cx));
    in_window(vcx, |window, cx| window.focus(&handle, cx));
    vcx.cx.write_to_clipboard(ClipboardItem::new_string(
        "postgres://u@db.acme.io/shop".to_string(),
    ));
    keys(vcx, &primary("v"));
    assert_eq!(field(vcx, "host"), "db.acme.io");
    assert_eq!(field(vcx, "database"), "shop");
}

#[gpui::test]
fn sqlite_read_only_and_open_read_only_are_two_controls(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::Sqlite);
    click_selector(vcx, "checkbox-conn-sqlite-ro");
    let (guard, mode_ro) = read(vcx, |d, _| {
        let p = d.profile();
        (
            p.read_only,
            p.extra.contains(&("mode".to_string(), "ro".to_string())),
        )
    });
    assert_eq!((guard, mode_ro), (false, true));
    click_selector(vcx, "checkbox-conn-read-only");
    let (guard, extras) = read(vcx, |d, _| {
        (d.profile().read_only, d.profile().extra.clone())
    });
    assert!(guard);
    assert_eq!(extras, [("mode".to_string(), "ro".to_string())]);
    click_selector(vcx, "checkbox-conn-sqlite-ro");
    assert!(read(vcx, |d, _| d.profile().extra.is_empty()
        && d.profile().read_only));
}

#[gpui::test]
fn creating_a_file_opened_read_only_is_an_issue(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::Sqlite);
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("new.db");
    type_into(vcx, "file", &path.to_string_lossy());
    click_selector(vcx, "checkbox-conn-sqlite-create");
    click_selector(vcx, "checkbox-conn-sqlite-ro");
    keys(vcx, &primary("s"));
    wait(vcx);
    assert_eq!(
        issue_under(vcx, "file"),
        Some("A new file can't be opened read-only. Turn one of the two off.".into())
    );
    assert!(profile_names(vcx).is_empty());
}

// ## m4b-demofix-4 (F17)
/// PO demo F17: `~/…` in the File field is the home folder's file (the same expansion as the
/// SSH key field); a refused path says why under the field.
#[gpui::test]
fn a_sqlite_file_under_tilde_is_accepted_and_a_refused_one_says_why(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::Sqlite);
    type_into(vcx, "name", "demo");
    click_selector(vcx, "checkbox-conn-sqlite-create");
    let refusals = [
        (
            "db/hv-demo.sqlite",
            "Enter the full path to the file, or start it with ~/ for your home folder.",
        ),
        (
            "~someone/hv-demo.sqlite",
            "Hacivat only reads ~/ as your own home folder. Write the full path instead.",
        ),
        (
            "file:~/hv-demo.sqlite",
            "Enter the file's path here, not a file: URL. A URL goes in the URL field.",
        ),
        (
            "//server/share/hv-demo.sqlite",
            "Hacivat won't open a file on a network share. Choose a file on this computer.",
        ),
    ];
    for (typed, why) in refusals {
        set_field(vcx, "file", typed);
        keys(vcx, &primary("s"));
        wait(vcx);
        assert_eq!(issue_under(vcx, "file").as_deref(), Some(why), "{typed}");
        assert!(profile_names(vcx).is_empty(), "{typed}");
    }
    let dir = tempfile::tempdir().expect("temp dir");
    set_field(vcx, "file", &dir.path().to_string_lossy());
    keys(vcx, &primary("s"));
    wait(vcx);
    assert_eq!(
        issue_under(vcx, "file").as_deref(),
        Some("This is a folder. Choose a database file.")
    );
    // `~/…` (a file to create in the home folder; nothing is created by saving).
    if std::env::home_dir().is_some() {
        set_field(vcx, "file", "~/hv-demofix4-never-created.sqlite");
        keys(vcx, &primary("s"));
        wait(vcx);
        assert_eq!(issue_under(vcx, "file"), None);
        assert_eq!(profile_names(vcx), ["demo"]);
    }
}

// ## m4b-demofix-4 (F17 fix round 1, I1)
/// The form never looks at the file system to word a refusal: a refused path whose reason its
/// text does not tell (here a folder refused for the roots, as an imported profile's file
/// outside them is) shows the general sentence, frame after frame. Only Validate, off the UI
/// thread, tells a folder apart (`PathIsFolder`). Before the fix the render stat-ed the path
/// and said "This is a folder.", on every frame.
#[gpui::test]
fn the_form_words_a_refused_file_without_touching_the_file_system(cx: &mut TestAppContext) {
    use hacivat_session::pipeline::{IssueCode, ValidationIssue};
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::Sqlite);
    let dir = tempfile::tempdir().expect("temp dir");
    type_into(vcx, "file", &dir.path().to_string_lossy());
    let d = dialog(vcx);
    in_window(vcx, |_, cx| {
        d.update(cx, |d, cx| {
            d.show_issues_for_test(
                vec![ValidationIssue {
                    field: Some(hacivat_driver::url::FieldId::File),
                    code: IssueCode::PathRefused,
                }],
                cx,
            )
        })
    });
    for _ in 0..3 {
        in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
        vcx.run_until_parked();
        assert_eq!(
            issue_under(vcx, "file").as_deref(),
            Some("Hacivat won't open this path. Choose a local file.")
        );
    }
    // Validate's own verdict on the same folder.
    in_window(vcx, |_, cx| {
        d.update(cx, |d, cx| {
            d.show_issues_for_test(
                vec![ValidationIssue {
                    field: Some(hacivat_driver::url::FieldId::File),
                    code: IssueCode::PathIsFolder,
                }],
                cx,
            )
        })
    });
    vcx.run_until_parked();
    assert_eq!(
        issue_under(vcx, "file").as_deref(),
        Some("This is a folder. Choose a database file.")
    );
}

// ## m2b-t19-tls: the key passphrase field shows with the client certificate (B25).
#[gpui::test]
fn client_certificate_has_a_passphrase_field_and_a_pasted_one_is_kept(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    click_selector(vcx, "segmented-conn-auth-2");
    assert_eq!(
        read(vcx, |d, _| d.profile().auth),
        hacivat_secrets::AuthProviderId::ClientCert
    );
    assert!(has_field(vcx, "cert") && has_field(vcx, "key") && has_field(vcx, "key-pass"));
    // Leaving Client certificate drops its files.
    type_into(vcx, "cert", "/tmp/hv-client.crt");
    click_selector(vcx, "segmented-conn-auth-0");
    assert!(read(vcx, |d, _| d.profile().tls.client_cert.is_none()));
    assert_eq!(field(vcx, "cert"), "");
    // A pasted `sslpassword` is still kept as the TLS key passphrase (ruling B).
    paste_into(
        vcx,
        "host",
        "postgres://u@localhost/shop?sslpassword=hv_test_pw",
    );
    keys(vcx, &primary("s"));
    wait(vcx);
    let id = vcx
        .cx
        .read(|cx| cx.global::<ConnectionsModel>().profiles()[0].id);
    let kept = secret_backend(vcx)
        .get(&SecretKey {
            profile: id,
            slot: SecretSlot::TlsKeyPassphrase,
        })
        .expect("the backend answers");
    assert!(kept.is_some());
}

/// Every label drawn with ID `id`.
fn labels(vcx: &VisualTestContext, id: &str) -> Vec<String> {
    let needle = format!("#{id}");
    registry_frame(vcx)
        .into_iter()
        .filter(|r| r.path.ends_with(&needle))
        .map(|r| r.text.to_string())
        .collect()
}

/// Opens the Edit dialog of a saved profile changed by `change` first.
fn open_edit_with(
    cx: &mut TestAppContext,
    change: impl FnOnce(&mut hacivat_session::profile::Profile),
) -> &'static mut VisualTestContext {
    let vcx = shell_with_connections(cx, "en");
    let mut draft = ProfileDraft::new();
    draft.profile.name = "certs".to_string();
    draft.profile.environment = Some(EnvTag::Dev);
    draft.profile.endpoint = ProfileEndpoint::Server {
        host: "db.acme.io".to_string(),
        port: None,
    };
    change(&mut draft.profile);
    let id = draft.profile.id;
    let saved = vcx.cx.update(|cx| ConnectionsModel::save(cx, draft));
    wait_task(vcx, saved).expect("the profile saves");
    open(vcx, DialogMode::Edit(id))
}

#[gpui::test]
fn a_refused_certificate_path_shows_under_the_certificate(cx: &mut TestAppContext) {
    let vcx = open_edit_with(cx, |p| {
        p.auth = hacivat_secrets::AuthProviderId::ClientCert;
        p.origin = hacivat_proto::Origin::DeepLink;
        p.tls.client_cert = Some(hacivat_net::ClientCertPaths {
            cert: "/hv-outside-roots/client.crt".into(),
            key: "/hv-outside-roots/client.key".into(),
        });
    });
    keys(vcx, &primary("s"));
    wait(vcx);
    let refused = "Hacivat won't open this path. Choose a local file.";
    assert!(
        labels(vcx, "issue-cert").contains(&refused.to_string()),
        "{:?}",
        labels(vcx, "issue-cert")
    );
    assert!(!notice_lines(vcx).contains(&refused.to_string()));
}

#[gpui::test]
fn an_issue_of_a_hidden_field_goes_to_the_top(cx: &mut TestAppContext) {
    let vcx = open_edit_with(cx, |p| {
        p.tls.client_cert = Some(hacivat_net::ClientCertPaths {
            cert: "/hv-missing/client.crt".into(),
            key: "/hv-missing/client.key".into(),
        });
    });
    keys(vcx, &primary("s"));
    wait(vcx);
    assert!(labels(vcx, "issue-cert").is_empty());
    assert!(
        notice_lines(vcx).contains(&"The client certificate or its key can't be read.".to_string()),
        "{:?}",
        notice_lines(vcx)
    );
}

#[gpui::test]
fn a_lost_validation_is_a_failed_save(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    let d = dialog(vcx);
    in_window(vcx, |_, cx| d.update(cx, |d, cx| d.validation_lost(cx)));
    vcx.run_until_parked();
    assert!(!read(vcx, |d, _| d.is_saving()));
    assert!(
        notice_lines(vcx).contains(&"The connection couldn't be saved. Try again.".to_string())
    );
}

#[gpui::test]
fn closing_removes_the_dialog_layer_even_under_another_layer(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    let d = dialog(vcx);
    push_test_layer(vcx, "probe", "Test");
    assert_eq!(layer_ids(vcx), ["connection-dialog", "probe"]);
    vcx.cx.update(|cx| {
        d.update(cx, |_, cx| {
            cx.emit(hacivat_app::connections::dialog::ConnectionDialogEvent::Closed)
        })
    });
    vcx.run_until_parked();
    assert_eq!(layer_ids(vcx), ["probe"]);
}

#[gpui::test]
fn rebuilding_extra_rows_drops_their_subscriptions(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    // An option a pasted URL may set, so the paste builds a row.
    let url = "postgres://u@db.acme.io/shop?target_session_attrs=any";
    paste_into(vcx, "url", url);
    assert_eq!(extra_key_texts(vcx), ["target_session_attrs"]);
    let first = read(vcx, |d, _| d.subscription_count());
    for _ in 0..3 {
        paste_into(vcx, "url", url);
    }
    assert_eq!(read(vcx, |d, _| d.subscription_count()), first);
}

#[test]
fn a_pasted_text_never_shows_in_debug() {
    let mode = DialogMode::NewFromText("postgres://u:s3cret@h/db".to_string());
    let shown = format!("{mode:?}");
    assert!(!shown.contains("s3cret"), "{shown}");
    assert_eq!(shown, "NewFromText(<redacted>)");
}

// ## m2a-t21-shots

/// The stored TLS key passphrase of the first profile, straight from the backend.
fn stored_key_passphrase(vcx: &VisualTestContext) -> Option<SecretString> {
    let id = vcx
        .cx
        .read(|cx| cx.global::<ConnectionsModel>().profiles()[0].id);
    secret_backend(vcx)
        .get(&SecretKey {
            profile: id,
            slot: SecretSlot::TlsKeyPassphrase,
        })
        .expect("the backend answers")
}

#[gpui::test]
fn sslpassword_mask_in_the_url_row_never_replaces_the_stored_passphrase(cx: &mut TestAppContext) {
    use secrecy::ExposeSecret as _;
    let vcx = shell_with_connections(cx, "en");
    let mut draft = ProfileDraft::new();
    draft.profile.name = "certs".to_string();
    draft.profile.environment = Some(EnvTag::Dev);
    draft.profile.endpoint = ProfileEndpoint::Server {
        host: "db.acme.io".to_string(),
        port: None,
    };
    draft.profile.user = Some("deploy".to_string());
    draft.profile.database = Some("orders".to_string());
    draft.tls_key_passphrase = Some(SecretString::from("hv_test_pp".to_string()));
    let id = draft.profile.id;
    let saved = vcx.cx.update(|cx| ConnectionsModel::save(cx, draft));
    wait_task(vcx, saved).expect("the profile saves");
    assert!(
        stored_key_passphrase(vcx).is_some(),
        "the passphrase is stored"
    );
    let vcx = open(vcx, DialogMode::Edit(id));
    // The row as shown, edited to carry the Display mask as `sslpassword` and a new port.
    let row = url_row(vcx);
    let edited = row.replacen("@db.acme.io/", "@db.acme.io:6000/", 1);
    assert_ne!(row, edited, "the row names the host: {row}");
    let joiner = if edited.contains('?') { '&' } else { '?' };
    set_field(vcx, "url", &format!("{edited}{joiner}sslpassword=****"));
    keys(vcx, "enter");
    assert_eq!(field(vcx, "port"), "6000");
    keys(vcx, &primary("s"));
    wait(vcx);
    let stored = stored_key_passphrase(vcx).expect("the stored passphrase is still there");
    assert_ne!(stored.expose_secret(), "****");
    assert!(
        stored.expose_secret() == "hv_test_pp",
        "the stored passphrase was replaced"
    );
    assert_eq!(read_port(vcx), Some(6000));
}

#[gpui::test]
fn english_keeps_the_environment_segments(cx: &mut TestAppContext) {
    // English: every environment label fits the row, so the segmented control stays.
    let vcx = open_new(cx, "en");
    vcx.run_until_parked();
    assert!(!read(vcx, |d, _| d.environment_is_select()));
    assert!(vcx.debug_bounds("segmented-conn-env").is_some());
    assert!(vcx.debug_bounds("conn-env-select").is_none());
}

#[cfg(feature = "pseudo")]
#[gpui::test]
fn the_environment_select_sets_the_tag_like_the_segments(cx: &mut TestAppContext) {
    // The pseudo-locale's labels are some 40 % longer: the row takes a Select.
    let vcx = open_new(cx, "tr-XT");
    vcx.run_until_parked();
    assert!(read(vcx, |d, _| d.environment_is_select()));
    assert!(vcx.debug_bounds("conn-env-select").is_some());
    assert!(vcx.debug_bounds("segmented-conn-env").is_none());
    // "Choose…" while no tag is set; picking Staging (index 4) sets it.
    let select = read(vcx, |d, _| d.env_select());
    assert_eq!(vcx.cx.read(|cx| select.read(cx).selected()), 0);
    vcx.cx.update(|cx| {
        select.update(cx, |s, cx| {
            s.set_selected(4, cx);
            cx.emit(SelectEvent::Changed(4));
        })
    });
    vcx.run_until_parked();
    assert_eq!(env_pressed(vcx), Some(EnvTag::Staging));
}

#[cfg(feature = "pseudo")]
#[gpui::test]
fn the_environment_select_follows_the_automatic_local_tag(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "tr-XT");
    vcx.run_until_parked();
    assert!(read(vcx, |d, _| d.environment_is_select()));
    let select = read(vcx, |d, _| d.env_select());
    assert_eq!(vcx.cx.read(|cx| select.read(cx).selected()), 0, "Choose…");
    type_into(vcx, "host", "localhost");
    assert_eq!(env_pressed(vcx), Some(EnvTag::Local));
    // The Select shows "local" (option 1), and draws that option's label.
    assert_eq!(vcx.cx.read(|cx| select.read(cx).selected()), 1);
    let local = vcx
        .cx
        .read(|cx| (select.read(cx).options()[1].label)(cx).to_string());
    let drawn: Vec<String> = registry_frame(vcx)
        .into_iter()
        .filter(|r| r.path.contains("hacivat-ui/src/select.rs:"))
        .map(|r| r.text.to_string())
        .collect();
    assert!(drawn.contains(&local), "{local:?} in {drawn:?}");
    // Back to a remote host: no tag, "Choose…" again.
    set_field(vcx, "host", "10.0.4.7");
    assert_eq!(env_pressed(vcx), None);
    assert_eq!(vcx.cx.read(|cx| select.read(cx).selected()), 0);
}

#[gpui::test]
fn every_in_well_segmented_control_fits_its_row_in_a_long_locale(cx: &mut TestAppContext) {
    use hacivat_ui::segmented::SEGMENT_MIN_PX;
    let vcx = open_new(cx, "tr-XT");
    vcx.simulate_resize(gpui::size(gpui::px(1024.0), gpui::px(700.0)));
    vcx.run_until_parked();
    let card = vcx
        .debug_bounds("form-dialog")
        .expect("the form dialog is drawn");
    for (group, count) in [("conn-engine", 4), ("conn-auth", 4)] {
        let sel: &'static str = Box::leak(format!("segmented-{group}").into_boxed_str());
        let bounds = vcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("{group} drawn"));
        assert!(bounds.right() <= card.right(), "{group} runs past the card");
        for i in 0..count {
            let sel: &'static str = Box::leak(format!("segmented-{group}-{i}").into_boxed_str());
            let w = vcx.debug_bounds(sel).expect("segment drawn").size.width;
            assert!(w >= gpui::px(SEGMENT_MIN_PX - 0.5), "{group}-{i}: {w:?}");
        }
    }
}

// ## m2a-finalfix

/// Focuses `input` and types `text` into it.
fn type_into_input(
    vcx: &mut VisualTestContext,
    input: &Entity<hacivat_ui::input::TextInput>,
    text: &str,
) {
    let handle = vcx.cx.read(|cx| input.focus_handle(cx));
    in_window(vcx, |window, cx| window.focus(&handle, cx));
    vcx.run_until_parked();
    vcx.simulate_input(text);
    vcx.run_until_parked();
}

/// Adds an extra property row (Advanced must be open) and types `key`, then `value`, into it.
/// The window is made active first: GPUI reports a field losing the focus only in an active
/// window, and leaving a row is what settles it.
fn add_extra(vcx: &mut VisualTestContext, key: &str, value: &str) {
    in_window(vcx, |window, _| window.activate_window());
    vcx.run_until_parked();
    // ## m4b-demofix-7 fix round 1 (I2): a user scrolls down to the Add row.
    scroll_into_view(vcx, "button-conn-extra-add");
    click(vcx, "conn-extra-add");
    let k = read(vcx, |d, _| d.extra_keys())
        .pop()
        .expect("an extra row");
    let v = read(vcx, |d, _| d.extra_values())
        .pop()
        .expect("an extra row");
    type_into_input(vcx, &k, key);
    type_into_input(vcx, &v, value);
}

fn extra_key_texts(vcx: &VisualTestContext) -> Vec<String> {
    read(vcx, |d, cx| {
        d.extra_keys()
            .iter()
            .map(|k| k.read(cx).value().to_string())
            .collect()
    })
}

/// I1: a row whose key owns a slot moves into it when the row is left, so the password is
/// masked at once and kept like a typed one: in the keychain, never in the options or the
/// file. `sslpassword` goes to the TLS key passphrase.
#[gpui::test]
fn an_owner_key_extra_moves_into_its_secret_slot(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    fill(vcx, &[("host", "localhost"), ("database", "shop")]);
    click_selector(vcx, "disclosure-conn-advanced");
    add_extra(vcx, "PGPASSWORD", "hv_test_pw");
    // Still typing in the row: nothing moved, and nothing reached the options.
    assert!(read(vcx, |d, _| d.profile().extra.is_empty()));
    focus_field(vcx, "name");
    assert_eq!(password_value(vcx), "hv_test_pw");
    assert!(extra_key_texts(vcx).is_empty());
    add_extra(vcx, "sslpassword", "k3y-pass");
    focus_field(vcx, "name");
    assert!(extra_key_texts(vcx).is_empty());
    assert!(read(vcx, |d, _| d.profile().extra.is_empty()));
    keys(vcx, &primary("s"));
    wait(vcx);
    assert!(layer_ids(vcx).is_empty(), "saved");
    let text = std::fs::read_to_string(paths(vcx).connections_toml()).expect("the file");
    assert!(!text.contains("hv_test_pw") && !text.contains("k3y-pass"));
    assert!(!text.to_ascii_lowercase().contains("password"), "{text}");
    assert!(
        keyring_entry(vcx).is_some(),
        "the password is in the keychain"
    );
    let passphrase = stored_key_passphrase(vcx).expect("the passphrase is stored");
    use secrecy::ExposeSecret as _;
    assert!(
        passphrase.expose_secret() == "k3y-pass",
        "passphrase mismatch"
    );
}

/// I1: a password-like key that owns no slot (`db_password`) is refused: it never enters the
/// options, the form says why under Advanced, and the save is blocked until it is removed.
#[gpui::test]
fn a_password_like_extra_is_refused_and_blocks_the_save(cx: &mut TestAppContext) {
    use hacivat_session::pipeline::IssueCode;
    let vcx = open_new(cx, "en");
    fill(vcx, &[("host", "localhost"), ("database", "shop")]);
    click_selector(vcx, "disclosure-conn-advanced");
    add_extra(vcx, "db_password", "hv_test_pw");
    focus_field(vcx, "name");
    assert!(read(vcx, |d, _| d.profile().extra.is_empty()));
    assert!(read(vcx, |d, _| d.issues().iter().any(|i| i.code
        == IssueCode::OptionSecret {
            key: "db_password".into()
        })));
    let shown = issue_under(vcx, "app-name")
        .expect("the issue is shown under Advanced")
        .replace(['\u{2068}', '\u{2069}'], "");
    assert_eq!(
        shown,
        "The property db_password holds a password. Remove it and type the password in the Password field."
    );
    keys(vcx, &primary("s"));
    wait(vcx);
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
    assert!(profile_names(vcx).is_empty());
    // Removed: the issue goes and the save goes through, without the secret.
    click(vcx, "conn-extra-remove-0");
    assert!(read(vcx, |d, _| d.issues().is_empty()));
    focus_field(vcx, "name");
    keys(vcx, &primary("s"));
    wait(vcx);
    assert!(layer_ids(vcx).is_empty());
    let text = std::fs::read_to_string(paths(vcx).connections_toml()).expect("the file");
    assert!(!text.contains("hv_test_pw") && !text.contains("db_password"));
}

/// I2: a row with a typed setting goes to that setting when the row is left, so the form,
/// the fixes and the connect all see one value.
#[gpui::test]
fn a_typed_setting_in_the_extras_goes_to_its_field(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    click_selector(vcx, "disclosure-conn-advanced");
    add_extra(vcx, "sslmode", "disable");
    focus_field(vcx, "name");
    assert_eq!(draft_tls_mode(vcx), TlsMode::Disable);
    let select = read(vcx, |d, _| d.tls_select());
    let selected = vcx.cx.read(|cx| select.read(cx).selected());
    assert_eq!(selected, 4, "the TLS Select shows Disable");
    add_extra(vcx, "connect_timeout", "9");
    focus_field(vcx, "name");
    assert_eq!(field(vcx, "timeout"), "9");
    assert!(extra_key_texts(vcx).is_empty());
    assert!(read(vcx, |d, _| d.profile().extra.is_empty()));
    // A value no rule knows stays an extra and changes nothing.
    add_extra(vcx, "sslmode", "bogus");
    focus_field(vcx, "name");
    assert_eq!(extra_key_texts(vcx), ["sslmode"]);
    assert_eq!(draft_tls_mode(vcx), TlsMode::Disable);
}

/// I5: a pasted URL makes the profile an import (`Imported { source: Url }`), so DRV-05 and
/// the approved roots apply: a CA file the URL named outside them is refused, and the same
/// file picked in the dialog passes. Text typed into the URL row keeps the user's origin.
#[gpui::test]
fn a_pasted_url_is_an_import_and_a_picked_file_still_passes(cx: &mut TestAppContext) {
    use hacivat_proto::{ImportSource, Origin};
    let vcx = open_new(cx, "en");
    let dir = tempfile::tempdir().expect("temp dir");
    let ca = dir.path().join("ca.pem");
    std::fs::write(
        &ca,
        include_bytes!("../../../core/hacivat-session/tests/fixtures/test-ca.pem"),
    )
    .expect("the CA file");
    // Compare canonical paths: on Windows CI the temp dir is spelled with an 8.3 short name
    // (`RUNNER~1`) while home is not, and the approved-roots check canonicalises both.
    let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let outside_home =
        std::env::home_dir().is_none_or(|home| !canon(&ca).starts_with(canon(&home)));
    paste_into(
        vcx,
        "host",
        &format!(
            "postgres://deploy@localhost/shop?sslmode=verify-full&sslrootcert={}",
            ca.display()
        ),
    );
    assert_eq!(
        read(vcx, |d, _| d.profile().origin.clone()),
        Origin::Imported {
            source: ImportSource::Url
        }
    );
    assert_eq!(
        read(vcx, |d, _| d.profile().tls.ca_file.clone()),
        Some(ca.clone())
    );
    if outside_home {
        keys(vcx, &primary("s"));
        wait(vcx);
        assert_eq!(layer_ids(vcx), ["connection-dialog"]);
        // ## m4b-demofix-8 (F25): the refusal says why and names Choose…, which is tinted.
        assert_eq!(
            issue_under(vcx, "ca").as_deref(),
            Some(untrusted_with_choose("en"))
        );
        assert!(choose_hint_shown(vcx, "ca"));
    }
    let d = dialog(vcx);
    in_window(vcx, |window, cx| {
        d.update(cx, |d, cx| {
            d.picked(
                hacivat_app::connections::dialog::form::Field::Ca,
                ca.clone(),
                window,
                cx,
            )
        })
    });
    keys(vcx, &primary("s"));
    wait(vcx);
    assert!(layer_ids(vcx).is_empty(), "the picked file is approved");
    let origin = vcx
        .cx
        .read(|cx| cx.global::<ConnectionsModel>().profiles()[0].origin.clone());
    assert_eq!(
        origin,
        Origin::Imported {
            source: ImportSource::Url
        }
    );
}

/// I5: text the user types into the URL row is their own: the profile keeps its origin.
#[gpui::test]
fn the_url_rows_typed_text_keeps_the_users_origin(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    fill(
        vcx,
        &[("host", "db.acme.io"), ("user", "u"), ("database", "x")],
    );
    edit_row_port(vcx, "db.acme.io", "6000");
    assert_eq!(field(vcx, "port"), "6000");
    assert_eq!(
        read(vcx, |d, _| d.profile().origin.clone()),
        hacivat_proto::Origin::UserTyped
    );
}

// ## m2a-demo-extra

/// The PO demo's URL (step 2): `foo` is no PostgreSQL option, and a pasted URL is an import
/// (I5), so DRV-05 would refuse it. The notice says it was left out (still five lines), no
/// extra row is added, and Save and connect goes through (step 3).
#[gpui::test]
fn a_pasted_parameter_the_import_rule_refuses_is_left_out_and_said_so(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    paste_into(
        vcx,
        "host",
        "postgres://hv_test:hv_test_pw@localhost:54317/orders?sslmode=prefer&application_name=demo&foo=bar",
    );
    assert_eq!(
        notice_lines(vcx),
        [
            "Filled from the pasted URL.",
            "The password was taken out of the URL. It goes to the Keychain when you save.",
            "sslmode=prefer became Encryption: Auto",
            "application_name=demo became Application name",
            "foo=bar isn't a connection option for PostgreSQL, so it was left out"
        ]
    );
    assert!(extra_key_texts(vcx).is_empty());
    assert!(read(vcx, |d, _| d.profile().extra.is_empty()));
    keys(vcx, &primary("enter"));
    wait(vcx);
    assert!(layer_ids(vcx).is_empty(), "saved, no blocking issue");
    let (names, current, first, extra) = vcx.cx.read(|cx| {
        let m = cx.global::<ConnectionsModel>();
        let first = m.profiles().first().cloned().expect("a saved profile");
        (
            m.profiles()
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>(),
            m.current(),
            first.id,
            first.extra.clone(),
        )
    });
    assert_eq!(names.len(), 1);
    assert_eq!(
        current,
        Some(first),
        "the saved profile is the one connecting"
    );
    assert!(extra.is_empty(), "{extra:?}");
}

/// Text typed into the URL row keeps the user's origin, where any option is the user's own:
/// `foo` is kept as an extra property, as before.
#[gpui::test]
fn a_typed_url_keeps_an_unknown_parameter_as_an_extra(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    set_field(vcx, "url", "postgres://u@db.acme.io/shop?foo=bar");
    keys(vcx, "enter");
    assert!(
        notice_lines(vcx).contains(&"foo=bar kept as an extra property".to_string()),
        "{:?}",
        notice_lines(vcx)
    );
    assert_eq!(extra_key_texts(vcx), ["foo"]);
}

/// A refused property typed into an imported profile's extras is a blocking issue like any
/// other (the M2a pattern: the save stops, the issue shows under its field, the section
/// opens), never a save that fails at connect.
#[gpui::test]
fn a_refused_extra_of_an_imported_profile_blocks_the_save_inline(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    // ## m4-t20-scope (named exception): the Schemas section sits above Advanced, which the
    // paste notice then pushes below this window's fold; a taller window keeps the click on it.
    vcx.simulate_resize(gpui::size(gpui::px(1280.0), gpui::px(1000.0)));
    vcx.run_until_parked();
    paste_into(vcx, "host", "postgres://u@localhost/shop");
    click_selector(vcx, "disclosure-conn-advanced");
    add_extra(vcx, "foo", "bar");
    focus_field(vcx, "name");
    keys(vcx, &primary("enter"));
    wait(vcx);
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
    assert!(profile_names(vcx).is_empty());
    let shown = issue_under(vcx, "app-name")
        .expect("the issue is shown under Advanced")
        .replace(['\u{2068}', '\u{2069}'], "");
    assert_eq!(shown, "The property foo isn't allowed here.");
}

// ## m2a-dialog-retries ---------------------------------------------------------------------------

/// The server's answer to a wrong password (SQLSTATE 28P01).
fn rejected() -> hacivat_driver::RawError {
    hacivat_driver::RawError {
        kind: hacivat_driver::RawErrorKind::Db,
        server: Some(hacivat_driver::ServerMessage {
            sqlstate: Some("28P01".into()),
            vendor_code: None,
            severity: Some("FATAL".into()),
            text: "password authentication failed".into(),
            detail: None,
            hint: None,
            lang_hint: None,
            position: None,
        }),
    }
}

/// A New dialog in a shell whose PostgreSQL server is `server`, filled with a loopback
/// destination (an IP literal: no DNS query) and a password.
fn open_against(cx: &mut TestAppContext, server: FakeDriver) -> &'static mut VisualTestContext {
    let vcx = open(shell_with_fake(cx, "en", server), DialogMode::New);
    fill(
        vcx,
        &[
            ("host", "127.0.0.1"),
            ("user", "deploy"),
            ("password", "hv_test_pw"),
        ],
    );
    vcx
}

/// Clicks Test connection and waits until the server answered the new test.
fn test_and_wait(vcx: &mut VisualTestContext) {
    let before = fake(vcx).connect_calls();
    click(vcx, "conn-test");
    wait_until(vcx, "the test to finish", |vcx| {
        fake(vcx).connect_calls() > before
            && read(vcx, |d, cx| {
                matches!(d.strip().read(cx).state(), TestStripState::Done(_))
            })
    });
}

/// The inline error's fixes.
fn inline_fixes(vcx: &VisualTestContext) -> Vec<FixAction> {
    read(vcx, |d, cx| {
        d.strip()
            .read(cx)
            .error_view()
            .map(|v| {
                v.read(cx)
                    .fix_buttons(cx)
                    .into_iter()
                    .map(|b| b.action)
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// "Enter password again", then a new password, then Test.
fn reenter_and_test(vcx: &mut VisualTestContext, password: &str) {
    emit_strip_fix(vcx, FixAction::ReenterPassword);
    assert_eq!(password_value(vcx), "");
    assert_eq!(focused_field(vcx), "password");
    vcx.simulate_input(password);
    vcx.run_until_parked();
    test_and_wait(vcx);
}

fn rejections(vcx: &VisualTestContext) -> u8 {
    read(vcx, |d, _| d.rejections())
}

#[gpui::test]
fn rejected_tests_count_attempts_and_stop_at_three(cx: &mut TestAppContext) {
    let vcx = open_against(
        cx,
        FakeDriver::new(DbmsKind::Postgres).connect_result(Err(rejected())),
    );
    assert_eq!(label(vcx, "password-attempt"), None);

    test_and_wait(vcx);
    assert_eq!(rejections(vcx), 1);
    assert!(inline_fixes(vcx).contains(&FixAction::ReenterPassword));
    emit_strip_fix(vcx, FixAction::ReenterPassword);
    assert_eq!(password_value(vcx), "");
    assert_eq!(focused_field(vcx), "password");
    assert_eq!(
        label(vcx, "password-attempt").as_deref(),
        Some("Attempt 2 of 3")
    );

    vcx.simulate_input("x1");
    vcx.run_until_parked();
    test_and_wait(vcx);
    assert_eq!(rejections(vcx), 2);
    assert!(inline_fixes(vcx).contains(&FixAction::ReenterPassword));
    emit_strip_fix(vcx, FixAction::ReenterPassword);
    assert_eq!(
        label(vcx, "password-attempt").as_deref(),
        Some("Attempt 3 of 3")
    );

    vcx.simulate_input("x2");
    vcx.run_until_parked();
    test_and_wait(vcx);
    assert_eq!(rejections(vcx), 3);
    assert_eq!(fake(vcx).connect_calls(), 3);
    // Test (clicked, now disabled) keeps no stranded focus: Host, which the hint says to change.
    assert_eq!(focused_field(vcx), "host");

    // All 3 used: no re-entry; the reason is said inline and under the Password field.
    assert!(!inline_fixes(vcx).contains(&FixAction::ReenterPassword));
    assert!(
        label(vcx, "attempts-used").is_some_and(|t| t.starts_with("All 3 attempts are used")),
        "the inline error says the attempts are used up"
    );
    assert_eq!(label(vcx, "password-attempt"), None);
    assert!(
        label(vcx, "password-attempts-used")
            .is_some_and(|t| t.starts_with("No attempts left for this server")),
        "the Password field says why nothing is sent"
    );

    // Neither Test nor Save and connect sends another password, by click or by key: no new
    // test starts (the third one's report stays), nothing is saved or connected.
    let report = |vcx: &VisualTestContext| {
        read(vcx, |d, cx| match d.strip().read(cx).state() {
            TestStripState::Done(r) => Some(r.clone()),
            _ => None,
        })
        .expect("the third test's report")
    };
    let third = report(vcx);
    click(vcx, "conn-test");
    keys(vcx, &primary("t"));
    click(vcx, "conn-save-connect");
    keys(vcx, &primary("enter"));
    settle(vcx, Duration::from_millis(50));
    assert!(Arc::ptr_eq(&third, &report(vcx)), "no test was started");
    assert_eq!(fake(vcx).connect_calls(), 3);
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
    assert!(profile_names(vcx).is_empty());
    // Save alone still saves, and connects nothing.
    keys(vcx, &primary("s"));
    wait(vcx);
    assert!(layer_ids(vcx).is_empty());
    assert_eq!(profile_names(vcx).len(), 1);
    assert_eq!(fake(vcx).connect_calls(), 3);
}

#[gpui::test]
fn a_new_host_starts_a_new_count(cx: &mut TestAppContext) {
    let vcx = open_against(
        cx,
        FakeDriver::new(DbmsKind::Postgres).connect_result(Err(rejected())),
    );
    test_and_wait(vcx);
    reenter_and_test(vcx, "x1");
    reenter_and_test(vcx, "x2");
    assert!(read(vcx, |d, _| d.attempts_used_up()));

    set_field(vcx, "host", "127.0.0.2");
    assert_eq!(rejections(vcx), 0);
    assert_eq!(label(vcx, "password-attempts-used"), None);
    assert_eq!(label(vcx, "password-attempt"), None);
    // A new destination has a fresh budget: the test is sent, with no earlier rejections.
    test_and_wait(vcx);
    assert_eq!(fake(vcx).connect_calls(), 4);
    assert_eq!(rejections(vcx), 1);
    assert_eq!(
        label(vcx, "password-attempt").as_deref(),
        Some("Attempt 2 of 3")
    );
}

#[gpui::test]
fn a_successful_test_clears_the_count(cx: &mut TestAppContext) {
    let server = FakeDriver::new(DbmsKind::Postgres).script(vec![Err(rejected()), Err(rejected())]);
    let vcx = open_against(cx, server);
    test_and_wait(vcx);
    reenter_and_test(vcx, "x1");
    assert_eq!(rejections(vcx), 2);
    assert_eq!(
        label(vcx, "password-attempt").as_deref(),
        Some("Attempt 3 of 3")
    );

    // The third password works: the count starts again.
    reenter_and_test(vcx, "hv_test_pw");
    assert_eq!(rejections(vcx), 0);
    assert_eq!(label(vcx, "password-attempt"), None);
    assert!(inline_fixes(vcx).is_empty());
    assert!(
        registry_frame(vcx)
            .iter()
            .all(|r| !r.text.contains("hv_test_pw")),
        "no password is drawn"
    );
}

// ## m2a-modal-shortcuts -------------------------------------------------------------------------

/// What a macOS menu item and its key equivalent deliver: `RunCommand { id }` (F1).
fn menu_command(vcx: &mut VisualTestContext, id: &'static str) {
    let window = gpui::VisualContext::window_handle(vcx);
    vcx.cx.dispatch_action(
        window,
        hacivat_ui_core::gpui_surface::RunCommand { id: id.into() },
    );
    vcx.run_until_parked();
}

/// What a global command would change: the layers, the tabs and the active one, the explorer,
/// the theme and the focused field.
type ShellState = (
    Vec<&'static str>,
    usize,
    Option<hacivat_app::shell::TabKind>,
    bool,
    hacivat_ui_core::theme::ThemeMode,
    String,
);

fn shell_state(vcx: &VisualTestContext) -> ShellState {
    let ws = workspace(vcx);
    let kind = vcx.cx.read(|cx| ws.read(cx).active_tab_kind());
    let mode = vcx
        .cx
        .read(|cx| hacivat_ui_core::theme::Theme::get(cx).mode);
    (
        layer_ids(vcx),
        tab_count(vcx),
        kind,
        layout(vcx).1.explorer_visible,
        mode,
        focused_field(vcx),
    )
}

/// P47 (demo step 13): while the connection dialog is open, the global commands do nothing,
/// whether they come from a key or from the menu bar (a menu item or its macOS key equivalent);
/// once the dialog is closed, ⌘, opens the settings again.
#[gpui::test]
fn global_commands_do_nothing_while_the_dialog_is_open(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    type_into(vcx, "name", "orders");
    let before = shell_state(vcx);
    assert_eq!(before.0, ["connection-dialog"]);
    for key in [",", "k", "n"] {
        keys(vcx, &primary(key));
        assert_eq!(shell_state(vcx), before, "{key}");
    }
    for id in [
        "workspace.open_settings",
        "workspace.command_palette",
        "connection.new",
        "workspace.toggle_explorer",
        "explorer.focus_filter",
        "workspace.new_console_tab",
        "workspace.toggle_theme",
        "app.about",
    ] {
        menu_command(vcx, id);
        assert_eq!(shell_state(vcx), before, "{id}");
    }
    assert_eq!(field(vcx, "name"), "orders");

    // Closed (Esc from the field), the same commands run again: the key, then the menu items.
    keys(vcx, "escape");
    assert!(layer_ids(vcx).is_empty());
    keys(vcx, &primary(","));
    let ws = workspace(vcx);
    let settings = Some(hacivat_app::shell::TabKind::Registered("settings"));
    assert_eq!(vcx.cx.read(|cx| ws.read(cx).active_tab_kind()), settings);
    let tabs = tab_count(vcx);
    menu_command(vcx, "workspace.new_console_tab");
    assert_eq!(tab_count(vcx), tabs + 1);
    menu_command(vcx, "connection.new");
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
}

/// The clipboard chords stay with the dialog's own fields under the modal layer: P47 holds back
/// only the global commands.
#[gpui::test]
fn clipboard_chords_work_in_a_dialog_field(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    type_into(vcx, "name", "orders");
    keys(vcx, &format!("{} {}", primary("a"), primary("c")));
    assert_eq!(
        vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("orders")
    );
    keys(vcx, &format!("right {}", primary("v")));
    assert_eq!(field(vcx, "name"), "ordersorders");
    keys(vcx, &format!("{} {}", primary("a"), primary("x")));
    assert_eq!(field(vcx, "name"), "");
    assert_eq!(
        vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("ordersorders")
    );
    focus_field(vcx, "database");
    keys(vcx, &primary("v"));
    assert_eq!(field(vcx, "database"), "ordersorders");
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
}

/// `app.quit` still runs while the dialog is open (P47), from the menu and from its key.
#[gpui::test]
fn quit_still_runs_while_the_dialog_is_open(cx: &mut TestAppContext) {
    use hacivat_ui::actions::ActionRegistry;
    use std::cell::Cell;
    use std::rc::Rc;
    let vcx = open_new(cx, "en");
    // The same registry, with an `app.quit` that counts instead of quitting (the first
    // definition of an ID wins).
    let quits = Rc::new(Cell::new(0));
    let hits = quits.clone();
    vcx.cx.update(|cx| {
        let old = cx.global::<ActionRegistry>().clone();
        let mut quit = old
            .get("app.quit")
            .cloned()
            .expect("app.quit is registered");
        quit.run = Rc::new(move |_, _| hits.set(hits.get() + 1));
        let mut reg = ActionRegistry::default();
        reg.register(quit).expect("a fresh registry");
        for def in old.all() {
            let _ = reg.register(def.clone());
        }
        cx.set_global(reg);
    });
    menu_command(vcx, "app.quit");
    assert_eq!(quits.get(), 1);
    // Windows binds no quit chord (Alt-F4 closes the window).
    if !cfg!(target_os = "windows") {
        keys(vcx, &primary("q"));
        assert_eq!(quits.get(), 2);
    }
    assert_eq!(layer_ids(vcx), ["connection-dialog"]);
}

/// One macOS menu-bar item: its name, whether it is marked disabled, whether macOS enables it
/// (the menu validation asks `App::is_action_available`), whether it still shows a key
/// equivalent, and whether it is Quit.
#[cfg(target_os = "macos")]
type MenuBarItem = (String, bool, bool, bool, bool);

#[cfg(target_os = "macos")]
fn menu_bar(vcx: &VisualTestContext) -> Vec<MenuBarItem> {
    let quit = hacivat_ui_core::gpui_surface::RunCommand {
        id: "app.quit".into(),
    };
    vcx.cx.update(|cx| {
        let menus = cx.get_menus().expect("the menu bar is set");
        let mut items = Vec::new();
        for menu in menus {
            for item in menu.items {
                if let gpui::OwnedMenuItem::Action {
                    name,
                    action,
                    disabled,
                    ..
                } = item
                {
                    let available = cx.is_action_available(action.as_ref());
                    let keyed = cx
                        .key_bindings()
                        .borrow()
                        .bindings_for_action(action.as_ref())
                        .next()
                        .is_some();
                    let is_quit = action.partial_eq(&quit);
                    items.push((name, disabled, available, keyed, is_quit));
                }
            }
        }
        items
    })
}

/// The menu bar mirrors the keys (P47): while the dialog is open every item but Quit is greyed
/// and keeps its key equivalent; once the dialog is closed every item is live again.
#[cfg(target_os = "macos")]
#[gpui::test]
fn the_menu_bar_greys_all_but_quit_while_the_dialog_is_open(cx: &mut TestAppContext) {
    let vcx = shell_with_connections(cx, "en");
    let closed = menu_bar(vcx);
    assert!(closed.iter().all(|i| i.2), "{closed:?}");
    let vcx = open(vcx, DialogMode::New);
    let opened = menu_bar(vcx);
    let names = |bar: &[MenuBarItem]| -> Vec<String> { bar.iter().map(|i| i.0.clone()).collect() };
    assert_eq!(names(&opened), names(&closed));
    assert_eq!(opened.iter().filter(|i| i.4).count(), 1, "{opened:?}");
    for (name, disabled, available, _, quit) in &opened {
        assert_eq!(*available, *quit, "{name}");
        assert_eq!(*disabled, !*quit, "{name}");
    }
    // A greyed item keeps its key equivalent (Open settings keeps ⌘,).
    let keyed = |bar: &[MenuBarItem]| -> Vec<bool> { bar.iter().map(|i| i.3).collect() };
    assert_eq!(keyed(&opened), keyed(&closed));
    assert!(keyed(&opened).iter().filter(|k| **k).count() > 1);
    keys(vcx, "escape");
    assert!(layer_ids(vcx).is_empty());
    assert_eq!(menu_bar(vcx), closed);
}

// ## m4b-demofix-8 (F25) ---------------------------------------------------------------------

/// The F25 sentence under a field with a Choose… button, per language.
fn untrusted_with_choose(lang: &str) -> &'static str {
    match lang {
        "tr" => {
            "Bu bağlantı yapıştırıldı ya da içe aktarıldı; bu yüzden Hacivat yalnız ana \
             klasörünüzdeki dosyaları ya da Seç… ile seçtiğiniz dosyaları açar."
        }
        _ => {
            "This connection was pasted or imported, so Hacivat opens only files in your home \
             folder or files you pick with Choose…"
        }
    }
}

fn choose_hint_shown(vcx: &mut VisualTestContext, name: &str) -> bool {
    vcx.run_until_parked();
    let selector: &'static str = Box::leak(format!("conn-choose-hint-{name}").into_boxed_str());
    vcx.debug_bounds(selector).is_some()
}

/// PO demo F25: a `file:` URL pasted into the File field fills the form as an import (B26), and
/// its file outside the approved folders is refused. The sentence says why and names Choose…,
/// whose button sits on the tint; a file picked with Choose… joins the roots and saves. EN and
/// TR. ## m4b-demofix-13 (F32): the sentence shows from the paste on; Validate keeps it.
#[cfg(unix)]
#[gpui::test]
fn a_pasted_file_outside_the_approved_folders_says_why_and_points_at_choose(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("temp dir");
    if std::env::home_dir().is_some_and(|home| {
        let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or(p.to_path_buf());
        canon(dir.path()).starts_with(canon(&home))
    }) {
        // The temporary folder is an approved root here: nothing to refuse.
        return;
    }
    for lang in ["en", "tr"] {
        let file = dir.path().join(format!("hv-f25-{lang}.sqlite"));
        std::fs::write(&file, b"").expect("the file");
        let vcx = open_new(cx, lang);
        choose_engine(vcx, DbmsKind::Sqlite);
        type_into(vcx, "name", "demo");
        paste_into(vcx, "file", &format!("file://{}", file.display()));
        vcx.run_until_parked();
        assert!(
            matches!(
                read(vcx, |d, _| d.profile().origin.clone()),
                hacivat_proto::Origin::Imported { .. }
            ),
            "{lang}: a paste is an import"
        );
        // ## m4b-demofix-13 (F32, R-DF-13): the sentence and the marked Choose… show as soon
        // as the path is in the field, before Validate.
        assert_eq!(
            issue_under(vcx, "file").as_deref(),
            Some(untrusted_with_choose(lang)),
            "{lang}: before Save"
        );
        assert!(choose_hint_shown(vcx, "file"), "{lang}: before Save");
        keys(vcx, &primary("s"));
        wait(vcx);
        assert_eq!(
            issue_under(vcx, "file").as_deref(),
            Some(untrusted_with_choose(lang)),
            "{lang}"
        );
        assert!(choose_hint_shown(vcx, "file"), "{lang}: Choose… is tinted");
        assert!(profile_names(vcx).is_empty(), "{lang}");
        // Choose… picks the same file: approved, it saves.
        let d = dialog(vcx);
        in_window(vcx, |window, cx| {
            d.update(cx, |d, cx| {
                d.picked(
                    hacivat_app::connections::dialog::form::Field::File,
                    file.clone(),
                    window,
                    cx,
                )
            })
        });
        keys(vcx, &primary("s"));
        wait(vcx);
        assert_eq!(issue_under(vcx, "file"), None, "{lang}");
        assert!(!choose_hint_shown(vcx, "file"), "{lang}");
        assert_eq!(profile_names(vcx).len(), 1, "{lang}");
    }
}

/// F25: the same cause under a TLS file names Choose… and tints its button; a share keeps
/// its own sentence (no folder approval opens it) and no tint; a deep link's file keeps the
/// general sentence (it was neither pasted nor imported). EN and TR.
#[gpui::test]
fn a_refused_tls_file_says_why(cx: &mut TestAppContext) {
    use hacivat_proto::{ImportSource, Origin};
    let share = if cfg!(windows) {
        r"\\server\share\client.crt"
    } else {
        "//server/share/client.crt"
    };
    let cases = [
        (
            Origin::Imported {
                source: ImportSource::Url,
            },
            "/hv-outside-roots/client.crt",
            true,
        ),
        (
            Origin::Imported {
                source: ImportSource::Url,
            },
            share,
            false,
        ),
        (Origin::DeepLink, "/hv-outside-roots/client.crt", false),
    ];
    for lang in ["en", "tr"] {
        for (origin, cert, hinted) in &cases {
            let vcx = shell_with_connections(cx, lang);
            let mut draft = ProfileDraft::new();
            draft.profile.name = "certs".to_string();
            draft.profile.environment = Some(EnvTag::Dev);
            draft.profile.endpoint = ProfileEndpoint::Server {
                host: "db.acme.io".to_string(),
                port: None,
            };
            draft.profile.auth = hacivat_secrets::AuthProviderId::ClientCert;
            draft.profile.origin = origin.clone();
            draft.profile.tls.client_cert = Some(hacivat_net::ClientCertPaths {
                cert: (*cert).into(),
                key: "/hv-outside-roots/client.key".into(),
            });
            let id = draft.profile.id;
            let saved = vcx.cx.update(|cx| ConnectionsModel::save(cx, draft));
            wait_task(vcx, saved).expect("the profile saves");
            let vcx = open(vcx, DialogMode::Edit(id));
            keys(vcx, &primary("s"));
            wait(vcx);
            let expected = match (lang, *hinted, origin) {
                (_, true, _) => untrusted_with_choose(lang).to_string(),
                ("tr", false, Origin::DeepLink) => {
                    "Hacivat bu yolu açmaz. Yerel bir dosya seçin.".to_string()
                }
                ("tr", false, _) => "Hacivat ağ paylaşımındaki bir dosyayı açmaz. Bu \
                                     bilgisayardaki bir dosyayı seçin."
                    .to_string(),
                (_, false, Origin::DeepLink) => {
                    "Hacivat won't open this path. Choose a local file.".to_string()
                }
                (_, false, _) => {
                    "Hacivat won't open a file on a network share. Choose a file on this \
                     computer."
                        .to_string()
                }
            };
            assert!(
                labels(vcx, "issue-cert").contains(&expected),
                "{lang} {origin:?} {cert}: {:?}",
                labels(vcx, "issue-cert")
            );
            assert_eq!(
                choose_hint_shown(vcx, "cert"),
                *hinted,
                "{lang} {origin:?} {cert}"
            );
        }
    }
}

// ## m4b-demofix-8 (F25 fix round 1, m4; fix round 2, m-4, m-5)
/// A new SQLite database of a pasted connection outside the approved folders, through a real
/// save: Validate finds nothing at the path, so the sentence says to put it in the home folder
/// or pick an existing file (Choose… only opens files).
#[cfg(unix)]
#[gpui::test]
fn a_new_pasted_database_outside_the_approved_folders_is_told_where_to_go(cx: &mut TestAppContext) {
    for (lang, want) in [
        (
            "en",
            "This connection was pasted or imported, so Hacivat creates its database only in \
             your home folder. Enter a path in your home folder, or pick an existing file with \
             Choose…",
        ),
        (
            "tr",
            "Bu bağlantı yapıştırıldı ya da içe aktarıldı; bu yüzden Hacivat veritabanını yalnız \
             ana klasörünüzde oluşturur. Ana klasörünüzün içinde bir yol girin ya da Seç… ile var \
             olan bir dosyayı seçin.",
        ),
    ] {
        let vcx = open_new(cx, lang);
        choose_engine(vcx, DbmsKind::Sqlite);
        type_into(vcx, "name", "demo");
        paste_into(vcx, "file", "file:///hv-f25-never/new.sqlite");
        vcx.run_until_parked();
        let create = |vcx: &VisualTestContext| {
            read(vcx, |d, _| {
                matches!(
                    d.profile().endpoint,
                    ProfileEndpoint::File {
                        create_if_missing: true,
                        ..
                    }
                )
            })
        };
        if !create(vcx) {
            click_selector(vcx, "checkbox-conn-sqlite-create");
        }
        assert!(create(vcx), "{lang}");
        // ## m4b-demofix-13 (F32, R-DF-13): before Save, from the create option.
        assert_eq!(
            issue_under(vcx, "file").as_deref(),
            Some(want),
            "{lang}: before Save"
        );
        assert!(choose_hint_shown(vcx, "file"), "{lang}: before Save");
        keys(vcx, &primary("s"));
        wait(vcx);
        assert_eq!(issue_under(vcx, "file").as_deref(), Some(want), "{lang}");
        assert!(choose_hint_shown(vcx, "file"), "{lang}");
        let verdicts = read(vcx, |d, _| d.path_verdicts().to_vec());
        assert!(
            verdicts.iter().any(|v| v.outside && v.missing),
            "{lang}: {verdicts:?}"
        );
    }
}

// ## m4b-demofix-8 (F25 fix round 1, m2)
/// Validate's canonical verdict (the last save's) decides which TLS file the refusal is about,
/// so the sentence and the tinted Choose… never point at a file Validate let through (a prefix
/// compare would have named the certificate here).
#[gpui::test]
fn the_canonical_verdict_names_the_refused_tls_file(cx: &mut TestAppContext) {
    use hacivat_session::pipeline::{IssueCode, ValidationIssue};
    let cert = std::path::PathBuf::from("/hv-outside-a/client.crt");
    let key = std::path::PathBuf::from("/hv-outside-b/client.key");
    let (c, k) = (cert.clone(), key.clone());
    let vcx = open_edit_with(cx, move |p| {
        p.auth = hacivat_secrets::AuthProviderId::ClientCert;
        p.origin = hacivat_proto::Origin::Imported {
            source: hacivat_proto::ImportSource::Url,
        };
        p.tls.client_cert = Some(hacivat_net::ClientCertPaths { cert: c, key: k });
    });
    let verdict =
        |path: std::path::PathBuf, outside: bool| hacivat_session::pipeline::PathVerdict {
            path,
            outside,
            missing: false,
        };
    let d = dialog(vcx);
    in_window(vcx, |_, cx| {
        d.update(cx, |d, cx| {
            d.set_verdicts_for_test(vec![verdict(cert, false), verdict(key, true)], cx);
            d.show_issues_for_test(
                vec![ValidationIssue {
                    field: None,
                    code: IssueCode::PathRefused,
                }],
                cx,
            )
        })
    });
    vcx.run_until_parked();
    assert!(
        labels(vcx, "issue-cert").is_empty(),
        "{:?}",
        labels(vcx, "issue-cert")
    );
    assert_eq!(labels(vcx, "issue-key"), [untrusted_with_choose("en")]);
    assert!(choose_hint_shown(vcx, "key"));
    assert!(!choose_hint_shown(vcx, "cert"));
}

// ## m4b-demofix-8 (F25 fix round 2, m-1, m-5)
/// The verdicts are each dialog's own: a dialog opened in another window starts with none and
/// leaves the first one's alone, and a dialog opened again after closing starts with none.
#[gpui::test]
fn verdicts_belong_to_their_dialog(cx: &mut TestAppContext) {
    let first = open_edit_with(cx, |p| {
        p.auth = hacivat_secrets::AuthProviderId::ClientCert;
        p.origin = hacivat_proto::Origin::Imported {
            source: hacivat_proto::ImportSource::Url,
        };
        p.tls.client_cert = Some(hacivat_net::ClientCertPaths {
            cert: "/hv-outside-a/client.crt".into(),
            key: "/hv-outside-b/client.key".into(),
        });
    });
    keys(first, &primary("s"));
    wait(first);
    let verdicts = |vcx: &VisualTestContext| read(vcx, |d, _| d.path_verdicts().len());
    assert_eq!(verdicts(first), 2);
    assert_eq!(labels(first, "issue-cert"), [untrusted_with_choose("en")]);
    // Another window, another dialog: it starts with none, the first keeps its own.
    let second = open_new(cx, "en");
    assert_eq!(verdicts(second), 0);
    in_window(first, |window, _| hacivat_ui::frame::force_frame(window));
    first.run_until_parked();
    assert_eq!(verdicts(first), 2);
    assert_eq!(labels(first, "issue-cert"), [untrusted_with_choose("en")]);
    // Closed and opened again: none.
    keys(second, "escape");
    second.run_until_parked();
    let second = open(second, DialogMode::New);
    assert_eq!(verdicts(second), 0);
    assert_eq!(verdicts(first), 2);
}

// ---- ## m4b-demofix-13 (PO demo F32, R-DF-13): the refusal from the paste on -------------

// ## m4b-ci-fix-2
/// `rest` under the root of the file system, as a full path on this OS and outside the home
/// folder and every approved root: `/rest` on Unix, `C:/rest` on Windows (where `/rest` names
/// no drive, so it is a relative path, and the relative-path sentence answers it instead).
fn outside(rest: &str) -> String {
    if cfg!(windows) {
        format!("C:/{rest}")
    } else {
        format!("/{rest}")
    }
}

/// The `file:` URL of [`outside`]`(rest)` (`file:///C:/rest` on Windows).
fn outside_url(rest: &str) -> String {
    format!("file:///{}", outside(rest).trim_start_matches('/'))
}

/// The F25 sentence for a new database outside the approved folders, per language.
fn untrusted_new(lang: &str) -> &'static str {
    match lang {
        "tr" => {
            "Bu bağlantı yapıştırıldı ya da içe aktarıldı; bu yüzden Hacivat veritabanını yalnız \
             ana klasörünüzde oluşturur. Ana klasörünüzün içinde bir yol girin ya da Seç… ile var \
             olan bir dosyayı seçin."
        }
        _ => {
            "This connection was pasted or imported, so Hacivat creates its database only in \
             your home folder. Enter a path in your home folder, or pick an existing file with \
             Choose…"
        }
    }
}

/// The issue sentence under `field` wraps inside its column and the dialog: drawn whole
/// (nothing clipped, nothing past the card), no line wider than its box, the box inside the
/// dialog card. Returns how many lines it took.
fn issue_wraps_inside(vcx: &mut VisualTestContext, field: &str, what: &str) -> usize {
    let id: &'static str = Box::leak(format!("issue-{field}").into_boxed_str());
    let needle = format!("#{id}");
    let frame = registry_frame(vcx);
    let drawn: Vec<_> = frame.iter().filter(|r| r.path.ends_with(&needle)).collect();
    assert_eq!(drawn.len(), 1, "{what}: one sentence under {field}");
    let r = drawn[0];
    assert!(
        r.visible && !r.clipped && !r.truncated,
        "{what}: drawn whole: {r:?}"
    );
    assert!(!r.outside_card, "{what}: inside the card: {r:?}");
    let column = bounds_of(vcx, id);
    let card = bounds_of(vcx, "form-dialog");
    assert!(
        r.painted_px <= f32::from(column.size.width) + 0.5,
        "{what}: its widest line ({} px) fits its column {column:?}",
        r.painted_px
    );
    assert!(
        column.left() >= card.left() && column.right() <= card.right(),
        "{what}: the sentence's box {column:?} lies inside the dialog {card:?}"
    );
    let line = vcx.cx.read(|cx| {
        hacivat_ui_core::theme::Theme::get(cx)
            .tokens
            .type_ramp
            .caption
            .line_height
    });
    (f32::from(column.size.height) / line).round() as usize
}

/// F32 / R-DF-13: a `file:` URL pasted into the File field of a new SQLite connection: the
/// untrusted-path sentence and the marked Choose… show at once, from the dialog's own check (no
/// Save yet). With "Create the file if missing" the "-new" sentence; the long Turkish one wraps
/// in the field column at the default window and at the 960 x 600 minimum. The Still Focus
/// Rule: the sentence appears under the field, so the File field, the dialog's top and the
/// footer stay put and the focus stays in the field. EN and TR.
#[gpui::test]
fn a_pasted_file_outside_the_roots_is_refused_from_the_paste_on(cx: &mut TestAppContext) {
    for lang in ["en", "tr"] {
        for (w, h) in [(1280.0, 800.0), (960.0, 600.0)] {
            let what = format!("{lang} {w}x{h}");
            let vcx = open_new(cx, lang);
            vcx.simulate_resize(gpui::size(gpui::px(w), gpui::px(h)));
            choose_engine(vcx, DbmsKind::Sqlite);
            type_into(vcx, "name", "demo");
            assert_eq!(issue_under(vcx, "file"), None, "{what}: an empty field");
            paste_into(vcx, "file", &outside_url("hv-f32-outside/x.sqlite"));
            vcx.run_until_parked();
            assert_eq!(
                field(vcx, "file"),
                outside("hv-f32-outside/x.sqlite"),
                "{what}"
            );
            assert_eq!(
                issue_under(vcx, "file").as_deref(),
                Some(untrusted_with_choose(lang)),
                "{what}: no Save yet"
            );
            assert!(choose_hint_shown(vcx, "file"), "{what}: Choose… is marked");
            issue_wraps_inside(vcx, "file", &what);
            // The Still Focus Rule: emptied, the field holds no path and no sentence; the
            // sentence that comes back with the first typed root (`/`; `C:/` on Windows) shows
            // under the field, so the field, the dialog's top and the footer stay put.
            keys(vcx, &primary("a"));
            keys(vcx, "backspace");
            assert_eq!(issue_under(vcx, "file"), None, "{what}: an emptied field");
            let field_before = bounds_of(vcx, "conn-field-file");
            let card_before = bounds_of(vcx, "form-dialog");
            vcx.simulate_input(&outside(""));
            vcx.run_until_parked();
            assert_eq!(
                issue_under(vcx, "file").as_deref(),
                Some(untrusted_with_choose(lang)),
                "{what}: typed"
            );
            assert_eq!(focused_field(vcx), "file", "{what}");
            assert_eq!(bounds_of(vcx, "conn-field-file"), field_before, "{what}");
            let card = bounds_of(vcx, "form-dialog");
            assert_eq!(
                card.top(),
                card_before.top(),
                "{what}: the dialog's top stays"
            );
            let footer = bounds_of(vcx, "form-dialog-footer");
            assert!(
                footer.bottom() <= card.bottom() && card.bottom() <= gpui::px(h),
                "{what}: the footer shows: {footer:?} in {card:?}"
            );
            set_field(vcx, "file", &outside("hv-f32-outside/x.sqlite"));
            // Create the file if missing: the "-new" sentence, wrapped.
            click_selector(vcx, "checkbox-conn-sqlite-create");
            assert_eq!(
                issue_under(vcx, "file").as_deref(),
                Some(untrusted_new(lang)),
                "{what}: a new database"
            );
            assert!(choose_hint_shown(vcx, "file"), "{what}");
            let lines = issue_wraps_inside(vcx, "file", &format!("{what} new"));
            assert!(
                lines >= 2,
                "{what}: the long sentence wraps ({lines} lines)"
            );
            // Typing on in the field: the sentence stays, the field stays put.
            focus_field(vcx, "file");
            let field_at = bounds_of(vcx, "conn-field-file");
            vcx.simulate_input("x");
            vcx.run_until_parked();
            assert_eq!(
                field(vcx, "file"),
                outside("hv-f32-outside/x.sqlitex"),
                "{what}"
            );
            assert_eq!(
                issue_under(vcx, "file").as_deref(),
                Some(untrusted_new(lang)),
                "{what}: while typing"
            );
            assert_eq!(bounds_of(vcx, "conn-field-file"), field_at, "{what}");
            assert_eq!(focused_field(vcx), "file", "{what}");
            // Save: Validate's canonical verdict keeps it (nothing at the path: new).
            keys(vcx, &primary("s"));
            wait(vcx);
            assert_eq!(
                issue_under(vcx, "file").as_deref(),
                Some(untrusted_new(lang)),
                "{what}: after Save"
            );
            assert_eq!(labels(vcx, "issue-file").len(), 1, "{what}: one sentence");
            assert!(choose_hint_shown(vcx, "file"), "{what}: after Save");
            assert!(profile_names(vcx).is_empty(), "{what}");
            keys(vcx, "escape");
            vcx.run_until_parked();
        }
    }
}

/// Whether `inner` lies wholly inside `outer`.
fn within(inner: gpui::Bounds<gpui::Pixels>, outer: gpui::Bounds<gpui::Pixels>) -> bool {
    inner.top() >= outer.top()
        && inner.bottom() <= outer.bottom()
        && inner.left() >= outer.left()
        && inner.right() <= outer.right()
}

/// F32 follow-up, ruling R-DF-13a (and R-DF-8, the Still Focus Rule): the "Filled from the
/// pasted URL" notice shows under the field the paste went into (File, Host), at once and with
/// Undo in view; nothing above the focused field moves, so its bounds, the dialog's top and
/// the footer stay put. A paste into the URL row still puts the notice under the row, which
/// stays put too. At 1280 x 800 and the 960 x 600 minimum.
#[gpui::test]
fn the_paste_notice_shows_under_the_pasted_field(cx: &mut TestAppContext) {
    let file_url = outside_url("hv-f32-outside/x.sqlite");
    for (w, h) in [(1280.0, 800.0), (960.0, 600.0)] {
        for (name, text) in [
            ("file", file_url.as_str()),
            ("host", "postgres://deploy@db.acme.io:5432/orders"),
            ("url", "postgres://deploy@db.acme.io:5432/orders"),
        ] {
            let what = format!("{name} {w}x{h}");
            let vcx = open_new(cx, "en");
            vcx.simulate_resize(gpui::size(gpui::px(w), gpui::px(h)));
            if name == "file" {
                choose_engine(vcx, DbmsKind::Sqlite);
            }
            type_into(vcx, "name", "demo");
            focus_field(vcx, name);
            let selector: &'static str = Box::leak(format!("conn-field-{name}").into_boxed_str());
            let field_before = bounds_of(vcx, selector);
            let card_before = bounds_of(vcx, "form-dialog");
            paste_into(vcx, name, text);
            vcx.run_until_parked();
            assert_eq!(focused_field(vcx), name, "{what}");
            let field_after = bounds_of(vcx, selector);
            assert_eq!(field_after, field_before, "{what}: the field stays");
            let card = bounds_of(vcx, "form-dialog");
            assert_eq!(
                card.top(),
                card_before.top(),
                "{what}: the dialog's top stays"
            );
            let footer = bounds_of(vcx, "form-dialog-footer");
            assert!(
                footer.bottom() <= card.bottom() && card.bottom() <= gpui::px(h),
                "{what}: the footer shows: {footer:?} in {card:?}"
            );
            // The notice under the field, in view at once, Undo with it.
            let body = bounds_of(vcx, "form-dialog-body");
            let notice = bounds_of(vcx, "inline-notice");
            assert!(
                notice.top() >= field_after.bottom(),
                "{what}: under the field: {notice:?} under {field_after:?}"
            );
            assert!(
                within(notice, body),
                "{what}: in view: {notice:?} in {body:?}"
            );
            let undo = bounds_of(vcx, "button-notice-undo");
            assert!(
                within(undo, body),
                "{what}: Undo in view: {undo:?} in {body:?}"
            );
            click(vcx, "notice-undo");
            assert!(
                vcx.debug_bounds("inline-notice").is_none(),
                "{what}: Undo went"
            );
            keys(vcx, "escape");
            vcx.run_until_parked();
        }
    }
}

/// Whether the inline notice is wholly in the form body, with its Undo.
fn notice_and_undo_in_view(vcx: &mut VisualTestContext, what: &str) -> gpui::Bounds<gpui::Pixels> {
    let body = bounds_of(vcx, "form-dialog-body");
    let notice = bounds_of(vcx, "inline-notice");
    assert!(
        within(notice, body),
        "{what}: in view: {notice:?} in {body:?}"
    );
    let undo = bounds_of(vcx, "button-notice-undo");
    assert!(
        within(undo, body),
        "{what}: Undo in view: {undo:?} in {body:?}"
    );
    notice
}

/// Pastes `text` into the focused field (whatever it is), as ⌘V does.
fn paste_here(vcx: &mut VisualTestContext, text: &str) {
    vcx.cx
        .write_to_clipboard(ClipboardItem::new_string(text.to_string()));
    keys(vcx, &primary("v"));
    vcx.run_until_parked();
}

/// R-DF-13b (review I2): a paste into the SSH section shows its notice under the SSH host row,
/// in view with Undo, at both window sizes.
#[gpui::test]
fn a_paste_into_the_ssh_section_shows_its_notice_there(cx: &mut TestAppContext) {
    use hacivat_app::connections::dialog::ssh::section_state;
    for (w, h) in [(1280.0, 800.0), (960.0, 600.0)] {
        let what = format!("{w}x{h}");
        let vcx = open_new(cx, "en");
        vcx.simulate_resize(gpui::size(gpui::px(w), gpui::px(h)));
        type_into(vcx, "name", "demo");
        scroll_into_view(vcx, "disclosure-conn-ssh");
        click_selector(vcx, "disclosure-conn-ssh");
        scroll_into_view(vcx, "checkbox-ssh-use");
        click_selector(vcx, "checkbox-ssh-use");
        let input = in_window(vcx, |window, cx| section_state(window, cx))
            .and_then(|s| vcx.cx.read(|cx| s.read(cx).input("ssh-host")))
            .expect("the SSH host field");
        let handle = vcx.cx.read(|cx| input.focus_handle(cx));
        in_window(vcx, |window, cx| window.focus(&handle, cx));
        vcx.run_until_parked();
        paste_here(vcx, "postgres://deploy@db.acme.io:5432/orders");
        assert_eq!(
            field(vcx, "host"),
            "db.acme.io",
            "{what}: the form is filled"
        );
        let host = bounds_of(vcx, "ssh-field-ssh-host");
        let notice = notice_and_undo_in_view(vcx, &what);
        assert!(
            notice.top() >= host.bottom(),
            "{what}: under the SSH host row: {notice:?} under {host:?}"
        );
        assert!(
            notice.top() > bounds_of(vcx, "disclosure-conn-ssh").bottom(),
            "{what}: inside the SSH section"
        );
        click(vcx, "notice-undo");
        assert_eq!(field(vcx, "host"), "", "{what}: undone");
        keys(vcx, "escape");
        vcx.run_until_parked();
    }
}

/// R-DF-13b (review I2): a paste into an extra option row shows its notice under the extra
/// options, in view with Undo, at both window sizes.
#[gpui::test]
fn a_paste_into_an_extra_option_shows_its_notice_there(cx: &mut TestAppContext) {
    for (w, h) in [(1280.0, 800.0), (960.0, 600.0)] {
        let what = format!("{w}x{h}");
        let vcx = open_new(cx, "en");
        vcx.simulate_resize(gpui::size(gpui::px(w), gpui::px(h)));
        type_into(vcx, "name", "demo");
        scroll_into_view(vcx, "disclosure-conn-advanced");
        click_selector(vcx, "disclosure-conn-advanced");
        scroll_into_view(vcx, "button-conn-extra-add");
        click_selector(vcx, "button-conn-extra-add");
        paste_here(vcx, "postgres://deploy@db.acme.io:5432/orders");
        assert_eq!(
            field(vcx, "host"),
            "db.acme.io",
            "{what}: the form is filled"
        );
        let notice = notice_and_undo_in_view(vcx, &what);
        let add = bounds_of(vcx, "button-conn-extra-add");
        assert!(
            notice.top() >= add.bottom(),
            "{what}: under the extra options: {notice:?} under {add:?}"
        );
        click(vcx, "notice-undo");
        assert_eq!(field(vcx, "host"), "", "{what}: undone");
        keys(vcx, "escape");
        vcx.run_until_parked();
    }
}

/// R-DF-13b (review I1): after a paste into the File field, ticking "Create the file if
/// missing" and then pressing Save (a mouse down and a mouse up apart, as a hand does) saves:
/// nothing under the pointer moves between the two.
#[cfg(unix)]
#[gpui::test]
fn ticking_create_after_a_file_paste_then_save_saves(cx: &mut TestAppContext) {
    let Some(home) = std::env::home_dir() else {
        return;
    };
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::Sqlite);
    type_into(vcx, "name", "demo");
    let path = home.join("hv-df13-i1-never-created.sqlite");
    assert!(!path.exists());
    paste_into(vcx, "file", &format!("file://{}", path.display()));
    vcx.run_until_parked();
    assert_eq!(issue_under(vcx, "file"), None, "in the home folder");
    click_selector(vcx, "checkbox-conn-sqlite-create");
    let save = bounds_of(vcx, "button-conn-save");
    vcx.simulate_mouse_down(save.center(), gpui::MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(
        bounds_of(vcx, "button-conn-save"),
        save,
        "Save stays under the pointer"
    );
    vcx.simulate_mouse_up(save.center(), gpui::MouseButton::Left, Modifiers::none());
    wait(vcx);
    assert_eq!(profile_names(vcx), ["demo"]);
    assert!(!path.exists(), "saving creates nothing");
}

/// R-DF-13b (review I3): ⌘S with the Name blank (and no file to suggest one from) while the
/// File field holds the focus, at the 960 x 600 minimum with the Name row scrolled away: the
/// body brings "Enter a name." into view (the least scroll that shows it).
#[gpui::test]
fn a_reported_issue_is_brought_into_view(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    vcx.simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    choose_engine(vcx, DbmsKind::Sqlite);
    scroll_into_view(vcx, "disclosure-conn-scope");
    click_selector(vcx, "disclosure-conn-scope");
    // The user scrolls to the form's end, then back to the (empty) File field: the Name row
    // is above the body's top.
    for _ in 0..10 {
        let body = bounds_of(vcx, "form-dialog-body");
        vcx.simulate_event(gpui::ScrollEvent {
            position: body.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-200.0))),
            ..Default::default()
        });
        vcx.run_until_parked();
    }
    focus_field(vcx, "file");
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    let body = bounds_of(vcx, "form-dialog-body");
    assert!(
        bounds_of(vcx, "conn-field-name").top() < body.top(),
        "the Name row is scrolled away first"
    );
    assert_eq!(focused_field(vcx), "file");
    keys(vcx, &primary("s"));
    wait(vcx);
    assert_eq!(issue_under(vcx, "name").as_deref(), Some("Enter a name."));
    let body = bounds_of(vcx, "form-dialog-body");
    let issue = bounds_of(vcx, "issue-name");
    assert!(within(issue, body), "in view: {issue:?} in {body:?}");
    assert!(profile_names(vcx).is_empty());
}

/// Review M3: a path whose text names a folder inside the approved roots but that is a link
/// out of them: the dialog's own check (no file system call) shows no sentence; Save's
/// canonical verdict refuses it, the sentence shows with Choose… marked, and nothing is
/// saved. A `..` is taken out by the text: `<root>/../x` is outside.
#[cfg(unix)]
#[gpui::test]
fn a_link_out_of_the_roots_is_refused_by_the_canonical_verdict(cx: &mut TestAppContext) {
    use hacivat_app::connections::dialog::DialogEnv;
    let root = tempfile::tempdir().expect("root");
    let outside = tempfile::tempdir().expect("outside");
    let canon = |p: &std::path::Path| std::fs::canonicalize(p).expect("canonical");
    let (root_c, outside_c) = (canon(root.path()), canon(outside.path()));
    let target = outside_c.join("x.sqlite");
    std::fs::write(&target, b"").expect("the file");
    let link = root_c.join("link.sqlite");
    std::os::unix::fs::symlink(&target, &link).expect("the link");
    let vcx = open_new(cx, "en");
    vcx.cx
        .update(|cx| cx.global::<DialogEnv>().approved_roots.add(root_c.clone()));
    choose_engine(vcx, DbmsKind::Sqlite);
    type_into(vcx, "name", "demo");
    // `..` out of the root, by the text: the sentence at once.
    paste_into(
        vcx,
        "file",
        &format!("file://{}/../elsewhere.sqlite", root_c.display()),
    );
    vcx.run_until_parked();
    assert_eq!(
        issue_under(vcx, "file").as_deref(),
        Some(untrusted_with_choose("en")),
        "`..` leaves the root"
    );
    // The link: inside by its text, so no sentence before Save.
    set_field(vcx, "file", &link.to_string_lossy());
    assert_eq!(issue_under(vcx, "file"), None, "inside by the text");
    assert!(!choose_hint_shown(vcx, "file"));
    keys(vcx, &primary("s"));
    wait(vcx);
    assert_eq!(
        issue_under(vcx, "file").as_deref(),
        Some(untrusted_with_choose("en")),
        "Validate follows the link out"
    );
    assert!(choose_hint_shown(vcx, "file"));
    assert!(profile_names(vcx).is_empty());
}

/// Review M4: a folded encryption section whose CA file is refused says so in its summary.
#[gpui::test]
fn a_folded_tls_section_says_its_ca_file_is_refused(cx: &mut TestAppContext) {
    let vcx = open_edit_with(cx, |p| {
        p.origin = hacivat_proto::Origin::Imported {
            source: hacivat_proto::ImportSource::Url,
        };
        p.tls.ca_file = Some("/hv-outside-roots/ca.pem".into());
    });
    let drawn = texts_drawn_by(vcx, "hacivat-ui/src/disclosure.rs");
    assert!(
        drawn
            .iter()
            .any(|t| t.ends_with("· its CA file won't open")),
        "{drawn:?}"
    );
}

/// F32 / R-DF-13: the canonical verdict wins where the two checks disagree: a path Validate let
/// through at the last save (as through a link into an approved folder) shows no live sentence
/// though the prefix compare would refuse it; another path is the dialog's own check again.
#[gpui::test]
fn the_canonical_verdict_wins_over_the_live_check(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::Sqlite);
    type_into(vcx, "name", "demo");
    paste_into(vcx, "file", &outside_url("hv-f32-link/x.sqlite"));
    vcx.run_until_parked();
    assert_eq!(
        issue_under(vcx, "file").as_deref(),
        Some(untrusted_with_choose("en"))
    );
    let d = dialog(vcx);
    in_window(vcx, |_, cx| {
        d.update(cx, |d, cx| {
            d.set_verdicts_for_test(
                vec![hacivat_session::pipeline::PathVerdict {
                    path: outside("hv-f32-link/x.sqlite").into(),
                    outside: false,
                    missing: false,
                }],
                cx,
            )
        })
    });
    vcx.run_until_parked();
    assert_eq!(issue_under(vcx, "file"), None);
    assert!(!choose_hint_shown(vcx, "file"));
    set_field(vcx, "file", &outside("hv-f32-other/x.sqlite"));
    assert_eq!(
        issue_under(vcx, "file").as_deref(),
        Some(untrusted_with_choose("en"))
    );
}

/// F32 / R-DF-13: a path the user typed into a new connection is theirs: no sentence, no mark,
/// whatever folder it is in. EN and TR.
#[gpui::test]
fn a_typed_file_outside_the_roots_shows_no_sentence(cx: &mut TestAppContext) {
    for lang in ["en", "tr"] {
        let vcx = open_new(cx, lang);
        choose_engine(vcx, DbmsKind::Sqlite);
        type_into(vcx, "file", &outside("hv-f32-outside/x.sqlite"));
        assert!(matches!(
            read(vcx, |d, _| d.profile().origin.clone()),
            hacivat_proto::Origin::UserTyped
        ));
        assert_eq!(issue_under(vcx, "file"), None, "{lang}");
        assert!(!choose_hint_shown(vcx, "file"), "{lang}");
        click_selector(vcx, "checkbox-conn-sqlite-create");
        assert_eq!(issue_under(vcx, "file"), None, "{lang}");
        keys(vcx, "escape");
        vcx.run_until_parked();
    }
}

/// F32: the marked Choose… is painted in the app's own paint path, in both themes: a
/// blue-tint-strong fill the size of the button and a blue outline (the F25 `blue-tint` fill
/// behind a plain button did not read). An unmarked Choose… paints neither.
#[cfg(feature = "scene-check")]
#[gpui::test]
fn the_marked_choose_button_paints_its_accent(cx: &mut TestAppContext) {
    use hacivat_ui_core::named_rules::{painted_quads, same_color};
    use hacivat_ui_core::theme::{Theme, ThemeMode};
    let vcx = open_new(cx, "en");
    choose_engine(vcx, DbmsKind::Sqlite);
    type_into(vcx, "name", "demo");
    // (fill, outline) painted over the Choose… button's own bounds.
    let accent = |vcx: &mut VisualTestContext| {
        in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
        vcx.run_until_parked();
        let button = bounds_of(vcx, "button-conn-choose-file");
        in_window(vcx, |window, cx| {
            let c = Theme::get(cx).tokens.colors;
            let near = |a: gpui::Pixels, b: gpui::Pixels| (f32::from(a) - f32::from(b)).abs() < 1.0;
            let at: Vec<_> = painted_quads(window)
                .into_iter()
                .filter(|(b, _, _)| {
                    near(b.left(), button.left())
                        && near(b.top(), button.top())
                        && near(b.size.width, button.size.width)
                        && near(b.size.height, button.size.height)
                })
                .collect();
            let fill = at.iter().any(|(_, bg, _)| {
                bg.is_some_and(|bg| same_color(bg, c.blue_tint_strong.to_hsla()))
            });
            let outline = at
                .iter()
                .any(|(_, _, border)| same_color(*border, c.blue.to_hsla()));
            (fill, outline)
        })
    };
    assert_eq!(accent(vcx), (false, false), "no mark before a refusal");
    paste_into(vcx, "file", &outside_url("hv-f32-outside/x.sqlite"));
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        vcx.cx.update(|cx| cx.set_global(Theme::new(mode)));
        assert_eq!(
            accent(vcx),
            (true, true),
            "{mode:?}: the accent fill and outline"
        );
    }
}

// ---- ## m4b-demofix-7 fix round 1 (I1, I2, M4): a settled connection dialog ---------------

/// A shell whose PostgreSQL server is `server`, a saved profile on a loopback destination with
/// a password, and its Edit dialog open: nothing typed yet, so the dialog has not settled.
fn open_edit_against(
    cx: &mut TestAppContext,
    server: FakeDriver,
) -> &'static mut VisualTestContext {
    let vcx = shell_with_fake(cx, "en", server);
    let mut draft = ProfileDraft::new();
    draft.profile.name = "loopback".to_string();
    draft.profile.environment = Some(EnvTag::Dev);
    draft.profile.endpoint = ProfileEndpoint::Server {
        host: "127.0.0.1".to_string(),
        port: None,
    };
    draft.profile.user = Some("deploy".to_string());
    draft.password = Some(SecretString::from("hv_test_pw".to_string()));
    let id = draft.profile.id;
    let saved = vcx.cx.update(|cx| ConnectionsModel::save(cx, draft));
    wait_task(vcx, saved).expect("the profile saves");
    open(vcx, DialogMode::Edit(id))
}

fn bounds_of(vcx: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
    vcx.run_until_parked();
    vcx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element `{selector}` drawn"))
}

/// Runs the test from its chord (the first key in the dialog) and waits for its answer.
fn test_by_chord(vcx: &mut VisualTestContext) {
    let before = fake(vcx).connect_calls();
    keys(vcx, &primary("t"));
    wait_until(vcx, "the test to finish", |vcx| {
        fake(vcx).connect_calls() > before
            && read(vcx, |d, cx| {
                matches!(d.strip().read(cx).state(), TestStripState::Done(_))
            })
    });
    vcx.run_until_parked();
}

/// I1: a chord the keymap takes (Test) as the first key settles the dialog: the failed test
/// that grows the card under it leaves its top where it was.
#[gpui::test]
fn a_chord_as_the_first_key_settles_the_dialog(cx: &mut TestAppContext) {
    let vcx = open_edit_against(
        cx,
        FakeDriver::new(DbmsKind::Postgres).connect_result(Err(rejected())),
    );
    vcx.simulate_resize(gpui::size(gpui::px(1280.0), gpui::px(800.0)));
    let before = bounds_of(vcx, "form-dialog");
    test_by_chord(vcx);
    let after = bounds_of(vcx, "form-dialog");
    assert!(
        after.size.height > before.size.height,
        "the strip grew the card"
    );
    assert_eq!(after.origin.y, before.origin.y, "the top stays");
}

/// I2: at the 960 x 600 minimum, a failed test with its technical details open never pushes
/// the footer (Test, Cancel, Save) out of the window: the strip scrolls, and the details just
/// opened are brought into view in it.
#[gpui::test]
fn a_failed_test_with_its_details_open_keeps_the_footer_in_the_window(cx: &mut TestAppContext) {
    let vcx = open_edit_against(
        cx,
        FakeDriver::new(DbmsKind::Postgres).connect_result(Err(rejected())),
    );
    vcx.simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    // Fix round 2: the focus is in a field low in the form while the strip grows.
    focus_field(vcx, "password");
    test_by_chord(vcx);
    let view =
        read(vcx, |d, cx| d.strip().read(cx).error_view().cloned()).expect("the failure's view");
    vcx.cx
        .update(|cx| view.update(cx, |v, cx| v.set_tech_open(true, cx)));
    vcx.run_until_parked();
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    let card = bounds_of(vcx, "form-dialog");
    let footer = bounds_of(vcx, "form-dialog-footer");
    assert!(card.bottom() <= gpui::px(600.0), "{card:?}");
    assert!(footer.bottom() <= card.bottom(), "{footer:?} in {card:?}");
    let strip = bounds_of(vcx, "form-dialog-strip");
    let tech = bounds_of(vcx, "tech-box");
    assert!(
        tech.top() >= strip.top() && tech.top() < strip.bottom(),
        "the details show in the strip: {tech:?} in {strip:?}"
    );
    // ## m4b-demofix-7 fix round 2 (M2): the body keeps its least height, and the field that
    // holds the focus is followed into view as the body shrank.
    assert_eq!(focused_field(vcx), "password");
    let body = bounds_of(vcx, "form-dialog-body");
    assert!(
        body.size.height >= gpui::px(hacivat_ui::dialog::FORM_BODY_MIN_PX),
        "{body:?}"
    );
    let field = bounds_of(vcx, "conn-field-password");
    assert!(
        field.top() >= body.top() && field.bottom() <= body.bottom(),
        "the focused field shows: {field:?} in {body:?}"
    );
}

/// I2: a section opened with the pointer (the press settles the dialog, R-DF-8a) is brought
/// into view by the least scroll of the body.
#[gpui::test]
fn an_opened_section_is_brought_into_view(cx: &mut TestAppContext) {
    let vcx = open_edit_against(cx, FakeDriver::new(DbmsKind::Postgres));
    vcx.simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    vcx.run_until_parked();
    // The row itself: a user scrolls to it.
    scroll_into_view(vcx, "disclosure-conn-advanced");
    click_selector(vcx, "disclosure-conn-advanced");
    in_window(vcx, |window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    let body = bounds_of(vcx, "form-dialog-body");
    let row = bounds_of(vcx, "disclosure-conn-advanced");
    let content = bounds_of(vcx, "disclosure-content");
    assert!(
        row.top() >= body.top(),
        "the section's row shows: {row:?} in {body:?}"
    );
    assert!(
        content.bottom() <= body.bottom() || row.top() <= body.top() + gpui::px(9.0),
        "the section shows whole, or from its top: {content:?} in {body:?}"
    );
}

/// M4: an edit turns the save problem into a past result (dimmed, the same words): the notice
/// keeps its height, so the fields under it do not move.
#[gpui::test]
fn a_stale_save_problem_keeps_its_height(cx: &mut TestAppContext) {
    let vcx = open_new(cx, "en");
    let d = dialog(vcx);
    in_window(vcx, |_, cx| d.update(cx, |d, cx| d.validation_lost(cx)));
    vcx.run_until_parked();
    let before = bounds_of(vcx, "inline-notice");
    type_into(vcx, "name", "x");
    let after = bounds_of(vcx, "inline-notice");
    assert_eq!(after, before);
    assert!(
        texts_drawn_by(vcx, "hacivat-ui/src/notice.rs")
            .contains(&"The connection couldn't be saved. Try again.".to_string()),
        "the same words, dimmed"
    );
}

// ## xtb-t4-marks: the engine selector draws each engine's own mark before its name (data).
#[gpui::test]
fn engine_selector_draws_each_engine_mark_with_its_name(cx: &mut TestAppContext) {
    use hacivat_ui::icon::{IconName, icon_record, icon_take};
    let vcx = open_new(cx, "en");
    enable_registry(vcx);
    icon_record();
    redraw_full(vcx);
    let drawn: Vec<IconName> = icon_take().into_iter().map(|d| d.name).collect();
    for m in [
        IconName::EnginePostgres,
        IconName::EngineMySql,
        IconName::EngineMariaDb,
        IconName::EngineSqlite,
    ] {
        assert!(drawn.contains(&m), "{m:?} in {drawn:?}");
    }
    let frame = registry_frame(vcx);
    assert!(
        frame
            .iter()
            .any(|r| &*r.text == "PostgreSQL" && r.source == TextSource::Data),
        "the engine's name is data"
    );
}
