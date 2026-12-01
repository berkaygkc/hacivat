// ## m4b-t21-shots
//! M4b Task 21, cross-surface flows (`design/m4b-scripts`).
//!
//! - (a) A script tab on production, connected, with the T2 banner, the Run-as-script strip,
//!   the find bar and the "Changed on disk" bar open at 960 × 600 keeps the capsule, the
//!   hairline and the environment cell whole (the M3c narrow-toolbar rule), and the rows stack
//!   as the mock shows: notice, banner, strip, find bar, code.
//! - (b) Focus order (NOTES surface 9, R-T33-1): toolbar → the strip's Stop → the code; the
//!   strip sits outside the cached editor, so its Stop comes before the code area.
//! - (c) Focus order of the notices T21 shoots (NOTES surfaces 10 and 12): the encoding
//!   notice's buttons in order, then the code; the recovered tab's Save, then Discard….
//!
//! The rows' accessible text is covered beside each surface's machinery: the Scripts tree's
//! `a11y_description`s in `scripts_projection.rs`, the bars' buttons as Tab stops in
//! `scripts_tabs.rs`, the dialogs' focus traps in `scripts_attach.rs`, `scripts_secrets.rs` and
//! `scripts_tabs.rs`, and the chooser's environment words in `scripts_goto.rs`
//! (`the_chooser_names_each_rows_environment`).

mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, Consoles};
use hacivat_app::scripts::open::{install_service, open_script};
use hacivat_app::scripts::run_as_script;
use hacivat_app::scripts::tabs::{self, Load, Notice, ScriptDoc};
use hacivat_app::scripts::{DatabaseName, LibraryId, RelPath};
use hacivat_driver::ExecSummary;
use hacivat_driver::fake::{FakeDriver, FakeExec};
use hacivat_proto::{DbmsKind, EnvTag, ProfileId};
use hacivat_scripts::LogicalDb;
use hacivat_scripts::service::{LibraryService, ServiceOptions};
use hacivat_scripts::testing::FakeEventSource;
use hacivat_ui::capsule::{CapsuleModel, EnvKind};
use hacivat_ui::panes::TabId;
use hacivat_ui_editor::EditorView;
use support::*;

const PROD: &str = "10.0.0.1";

fn answer(prefix: &'static str, cells: &[Option<&str>]) -> FakeExec {
    FakeExec {
        prefix,
        result: Ok(ExecSummary {
            rows: vec![cells.iter().map(|c| c.map(str::to_string)).collect()],
            row_count: 1,
            ..ExecSummary::default()
        }),
        delay: Duration::ZERO,
        tx_after: None,
        panics: false,
    }
}

/// A PostgreSQL fake on database `db` (the session's probes, answered many times).
fn pg_fake(db: &'static str) -> FakeDriver {
    let exec = (0..64)
        .flat_map(|_| {
            [
                answer("SHOW standard_conforming_strings", &[Some("on")]),
                answer("SELECT pg_catalog.txid_current_if_assigned()", &[None]),
                answer(
                    "SELECT current_database()",
                    &[
                        Some(db),
                        Some("public"),
                        Some("public"),
                        Some("deploy"),
                        Some("public"),
                    ],
                ),
            ]
        })
        .collect();
    FakeDriver::new(DbmsKind::Postgres)
        .tracks_transactions()
        .exec(exec)
}

/// A script past the 20 MB the editor reads whole: its tab opens it as a T2 preview.
fn big_script() -> String {
    let line = "INSERT INTO orders (id, city, total) VALUES (1204, 'İzmir', 1234567);\n";
    let n = (21usize << 20) / line.len() + 1;
    format!("-- orders dump\n{}", line.repeat(n))
}

struct Rig {
    vcx: &'static mut VisualTestContext,
    service: Arc<LibraryService>,
    lib: LibraryId,
    _root: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.service.shutdown();
    }
}

/// A shell with orders-prod (production, connected over the fake) and a library bound to
/// `orders` holding `files`.
fn prod_rig(cx: &mut TestAppContext, files: &[(&str, Vec<u8>)]) -> (Rig, ProfileId) {
    prod_rig_in(cx, "en", files)
}

/// [`prod_rig`] in `lang` (fix round 2, m-a: the pseudo-locales too).
fn prod_rig_in(cx: &mut TestAppContext, lang: &str, files: &[(&str, Vec<u8>)]) -> (Rig, ProfileId) {
    let (vcx, _fakes) = shell_with_routes(
        cx,
        lang,
        vec![(DbmsKind::Postgres, PROD, pg_fake("orders"))],
    );
    in_window(vcx, |window, _| window.activate_window());
    let root = temp_root().join("orders");
    std::fs::create_dir_all(&root).unwrap();
    for (rel, bytes) in files {
        std::fs::write(root.join(rel), bytes).unwrap();
    }
    let root = std::fs::canonicalize(&root).unwrap();
    let paths = paths(vcx);
    let rt = vcx.cx.read(|cx| {
        cx.global::<hacivat_app::connections::ConnectionsModel>()
            .core_runtime()
            .handle()
    });
    let (_, watch) = FakeEventSource::new();
    let service = Arc::new(LibraryService::open_with(
        &paths,
        &rt,
        watch.sources(),
        ServiceOptions {
            home: None,
            ..ServiceOptions::default()
        },
    ));
    {
        let service = service.clone();
        vcx.cx.update(|cx| install_service(service, cx));
    }
    let lib = futures::executor::block_on(service.attach(
        root.clone(),
        Some(LogicalDb::parse("orders").unwrap()),
        false,
    ))
    .expect("the library attaches");
    let n = files.len();
    wait_until(vcx, "the library is listed", |_| {
        service
            .snapshot()
            .view(Some(EnvTag::Production))
            .library(lib)
            .is_some_and(|l| l.entries().len() >= n)
    });
    let mut p = test_profile("orders-prod", Some(EnvTag::Production), PROD);
    p.database = Some("orders".to_string());
    let prod = add_profile(vcx, p);
    connect(vcx, "orders-prod");
    wait_until(vcx, "connected", |vcx| {
        matches!(
            live(vcx, "orders-prod"),
            hacivat_session::LiveState::Connected(_)
        )
    });
    (
        Rig {
            vcx,
            service,
            lib,
            _root: root,
        },
        prod,
    )
}

impl Rig {
    /// Opens `rel` under `profile` (database `orders`); waits until its doc reaches `done`.
    fn open_until(&mut self, rel: &str, profile: ProfileId, done: fn(&Load) -> bool) -> TabId {
        let (lib, rel_path) = (self.lib, RelPath::parse(rel).unwrap());
        self.vcx.cx.update(|cx| {
            open_script(
                cx,
                lib,
                rel_path,
                Some(profile),
                Some(DatabaseName::new("orders")),
            );
        });
        let want = rel.to_string();
        wait_until(self.vcx, "the script tab", |vcx| {
            redraw_full(vcx);
            self::active_doc(vcx).is_some_and(|d| {
                vcx.cx.read(|cx| {
                    let d = d.read(cx);
                    done(d.load()) && d.spec(cx).is_some_and(|s| s.rel.as_str() == want)
                })
            })
        });
        let ws = workspace(self.vcx);
        self.vcx
            .cx
            .read(|cx| ws.read(cx).active_tab())
            .expect("a tab")
    }

    fn doc(&self, tab: TabId) -> Entity<ScriptDoc> {
        self.vcx
            .cx
            .read(|cx| tabs::doc_of_tab(tab, cx))
            .expect("a script doc")
    }

    fn console(&self, tab: TabId) -> ConsoleId {
        self.vcx
            .cx
            .read(|cx| Consoles::by_tab(cx, tab))
            .expect("the tab's console")
    }

    fn editor(&self, tab: TabId) -> Entity<EditorView> {
        let console = self.console(tab);
        self.vcx
            .cx
            .read(|cx| Consoles::get(cx, console).and_then(|s| s.editor.clone()))
            .expect("an editor")
    }

    /// Shows `notice` on `tab` and waits until it is drawn.
    fn notice(&self, tab: TabId, notice: Notice) {
        let doc = self.doc(tab);
        let want = notice.clone();
        self.vcx
            .cx
            .update(|cx| tabs::fixtures::show(tab, notice, cx));
        wait_until(self.vcx, "the notice", |vcx| {
            vcx.cx.read(|cx| doc.read(cx).notices().contains(&want))
        });
        redraw_full(self.vcx);
    }

    /// The strip of a run under way on `tab` (no run behind it: nothing is sent).
    fn strip(&self, tab: TabId) {
        let console = self.console(tab);
        self.vcx.cx.update(|cx| {
            run_as_script::fixtures::show_strip(
                console,
                "big.sql",
                21 << 20,
                hacivat_exec::ScriptProgress {
                    phase: hacivat_exec::ScriptPhase::Running,
                    bytes: 9 << 20,
                    units_seen: 1_204,
                    units_total: None,
                    units_run: 1_204,
                    units_failed: 0,
                    line: 48_213,
                },
                None,
                cx,
            );
        });
        wait_until(self.vcx, "the strip", |vcx| {
            vcx.cx.read(|cx| run_as_script::running(console, cx))
        });
        redraw_full(self.vcx);
    }
}

/// A debug selector built at run time.
fn selector(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

fn active_doc(vcx: &VisualTestContext) -> Option<Entity<ScriptDoc>> {
    let ws = workspace(vcx);
    let tab = vcx.cx.read(|cx| ws.read(cx).active_tab())?;
    vcx.cx.read(|cx| tabs::doc_of_tab(tab, cx))
}

fn ready(load: &Load) -> bool {
    *load == Load::Ready
}

fn needs_encoding(load: &Load) -> bool {
    matches!(load, Load::NeedsEncoding { .. })
}

/// (a) The plan's cross-surface case. The "Changed on disk" bar is forced by the fixture
/// (fix round 1, m2: a read-only preview has no edits, and a clean tab reloads in place): the
/// case is the room the rows leave, not how the bar is reached.
#[gpui::test]
fn a_production_script_tab_at_960_keeps_capsule_hairline_and_env_cell_whole(
    cx: &mut TestAppContext,
) {
    let (mut r, prod) = prod_rig(cx, &[("big.sql", big_script().into_bytes())]);
    let tab = r.open_until("big.sql", prod, ready);
    r.vcx
        .simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    r.notice(tab, Notice::Changed);
    r.strip(tab);
    let editor = r.editor(tab);
    in_window(r.vcx, |window, cx| {
        let f = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&f, cx);
        hacivat_ui::actions::ActionRegistry::run("editor.find", window, cx);
    });
    let console = r.console(tab);
    wait_until(r.vcx, "the find bar", |vcx| {
        vcx.cx
            .read(|cx| hacivat_app::console::find_bar::is_open(console, cx))
    });
    let frame = full_frame(r.vcx);
    // The capsule names the connection and its environment, and every capsule label is
    // whole (never ellipsized or cut) at 960.
    match capsule_model(r.vcx) {
        CapsuleModel::Connection { name, env, .. } => {
            assert_eq!(name.as_ref(), "orders-prod");
            assert_eq!(env, EnvKind::Production);
        }
        other => panic!("a connected capsule: {other:?}"),
    }
    let capsule: Vec<_> = frame
        .iter()
        .filter(|t| t.visible && t.path.contains("hacivat-ui/src/capsule.rs"))
        .collect();
    assert!(!capsule.is_empty(), "the capsule draws its words");
    assert!(
        capsule.iter().all(|t| !t.truncated && !t.clipped),
        "{capsule:?}"
    );
    // The status bar's environment cell, whole.
    let env: Vec<_> = frame
        .iter()
        .filter(|t| t.path.ends_with("#status-env-label"))
        .collect();
    assert!(
        env.iter()
            .any(|t| t.visible && !t.truncated && !t.clipped && t.painted_px > 0.0),
        "the environment cell: {env:?}"
    );
    // The hairline, and the toolbar's production mark.
    let decor = r.vcx.cx.read(|cx| {
        let id = r.doc(tab).read(cx).script_id();
        tabs::tab_decor(tab, id, cx)
    });
    assert!(decor.hairline, "the production hairline");
    assert!(
        r.vcx.debug_bounds("console-env-swatch").is_some(),
        "the toolbar's mark"
    );
    // Every row is there, none cut, stacked as the mock shows: notice, banner, strip, find
    // bar, code.
    let texts: Vec<&str> = frame.iter().map(|t| t.text.as_ref()).collect();
    assert!(texts.contains(&"big.sql changed on disk."), "{texts:?}");
    assert!(
        frame
            .iter()
            .filter(|t| t.visible)
            .all(|t| !t.clipped || t.source == hacivat_ui::text::TextSource::Data),
        "nothing but data is cut: {:?}",
        frame.iter().filter(|t| t.clipped).collect::<Vec<_>>()
    );
    let reload = r
        .vcx
        .debug_bounds(selector(&format!("button-script-reload-{}", tab.0)))
        .expect("the notice's Reload");
    let banner = r
        .vcx
        .debug_bounds("editor-t2-banner")
        .expect("the T2 banner");
    let stop = r.vcx.debug_bounds("button-script-run-stop").expect("Stop");
    let swatch = r.vcx.debug_bounds("console-env-swatch").expect("the mark");
    assert!(
        reload.bottom() <= banner.top(),
        "{reload:?} above {banner:?}"
    );
    assert!(
        banner.bottom() <= stop.top(),
        "the strip under the banner: {banner:?} {stop:?}"
    );
    assert!(swatch.bottom() <= reload.top(), "all under the toolbar");
    let code = r.vcx.debug_bounds("editor-column").expect("the code");
    assert!(stop.bottom() <= code.top(), "the code under the strip");
    // Fix round 1 (m1), fix round 2 (m-a): two whole lines of code show (`code_lines`).
    assert!(code_lines(&mut r, tab) >= 2, "two whole lines of code");
    #[cfg(feature = "scene-check")]
    {
        // The hairline is drawn: a 1 px red quad across the pane, under the tab strip.
        let red = r.vcx.update(|window, cx| {
            let red = gpui::Rgba::from(
                hacivat_ui_core::theme::Theme::get(cx)
                    .tokens
                    .colors
                    .red
                    .to_hsla(),
            );
            let scale = window.scale_factor();
            window
                .rendered_scene()
                .quads
                .iter()
                .filter(|q| {
                    q.background
                        .as_solid()
                        .is_some_and(|fill| gpui::Rgba::from(fill) == red)
                        && (q.bounds.size.height.0 / scale - 1.0).abs() < 0.01
                })
                .count()
        });
        assert!(red >= 1, "the 1 px production hairline is drawn");
    }
}

/// (b) NOTES surface 9 (toolbar → Stop → code). The strip is the console host's, under the
/// T2 banner and outside the cached editor: its Stop is the Tab stop right after the notice
/// above it (the code area takes Tab itself, so it is no stop), and the code starts under it;
/// the banner is drawn once. (Stop's focus home is
/// `scripts_run_as_script::stop_by_keyboard_presses_the_button_and_keeps_the_focus`.)
#[gpui::test]
fn the_strips_stop_is_a_tab_stop_above_the_code(cx: &mut TestAppContext) {
    let (mut r, prod) = prod_rig(cx, &[("big.sql", big_script().into_bytes())]);
    let tab = r.open_until("big.sql", prod, ready);
    r.strip(tab);
    let stop = handle_of(r.vcx, "button-script-run-stop");
    // A row above the strip: the notice's Keep mine (NOTES: toolbar → the notice's buttons →
    // the strip → the code).
    r.notice(tab, Notice::Changed);
    let keep = handle_of(r.vcx, selector(&format!("button-script-keep-{}", tab.0)));
    let order = tab_order(r.vcx);
    let at = |h: &gpui::FocusHandle| order.iter().position(|o| o == h);
    let (Some(s), Some(k)) = (at(&stop), at(&keep)) else {
        panic!("Stop and Keep mine are Tab stops: {order:?}");
    };
    assert_eq!(k + 1, s, "Tab from the notice's last button is Stop");
    let stop_at = r.vcx.debug_bounds("button-script-run-stop").expect("Stop");
    let banner = r
        .vcx
        .debug_bounds("editor-t2-banner")
        .expect("the T2 banner");
    let code_at = r.vcx.debug_bounds("editor-column").expect("the code");
    assert!(banner.bottom() <= stop_at.top(), "under the banner");
    assert!(
        stop_at.bottom() <= code_at.top(),
        "outside the editor, above the code"
    );
    // The banner is drawn once (the console host's, not also the editor's own).
    let banners = full_frame(r.vcx)
        .into_iter()
        .filter(|t| t.path.ends_with("#editor-t2-title"))
        .count();
    assert_eq!(banners, 1, "one T2 banner");
}

/// (c) NOTES surface 10: the encoding notice's four buttons are Tab stops in order, and it
/// stands in place of the tab's body (no toolbar, so no Run, until the text shows).
#[gpui::test]
fn the_encoding_notice_offers_its_encodings_in_order(cx: &mut TestAppContext) {
    let bytes = b"-- m\xfc\xfeteri raporu\nSELECT '\xddzmir';\n".to_vec();
    let (mut r, prod) = prod_rig(cx, &[("tr_rapor.sql", bytes)]);
    let tab = r.open_until("tr_rapor.sql", prod, needs_encoding);
    redraw_full(r.vcx);
    let texts: Vec<String> = full_frame(r.vcx)
        .into_iter()
        .map(|t| t.text.to_string())
        .collect();
    assert!(
        texts.iter().any(|t| t == "tr_rapor.sql isn't UTF-8 text."),
        "{texts:?}"
    );
    let n = tab.0 as usize * 8;
    let buttons: Vec<_> = (0..4)
        .map(|i| handle_of(r.vcx, selector(&format!("button-script-enc-{}", n + i))))
        .collect();
    let order = tab_order(r.vcx);
    let names = ["the first", "the second", "the third", "the fourth"];
    let stops: Vec<(&str, &gpui::FocusHandle)> = names.iter().copied().zip(&buttons).collect();
    assert_consecutive(&order, &stops);
    assert!(
        r.vcx.debug_bounds("button-console-run").is_none()
            && r.vcx.debug_bounds("button-console-run-as-script").is_none(),
        "no Run while the text is not shown"
    );
}

/// (c) NOTES surface 12: the recovered tab's notice: Save, then Discard….
#[gpui::test]
fn the_recovered_notice_offers_save_then_discard(cx: &mut TestAppContext) {
    let (mut r, prod) = prod_rig(cx, &[("a.sql", b"SELECT 1;\n".to_vec())]);
    let tab = r.open_until("a.sql", prod, ready);
    r.notice(
        tab,
        Notice::Recovered {
            at: std::time::UNIX_EPOCH + Duration::from_secs(1_795_259_100),
            unknown: false,
            secret: false,
        },
    );
    let save = handle_of(
        r.vcx,
        selector(&format!("button-script-rec-save-{}", tab.0)),
    );
    let discard = handle_of(
        r.vcx,
        selector(&format!("button-script-rec-discard-{}", tab.0)),
    );
    let order = tab_order(r.vcx);
    assert_consecutive(&order, &[("Save", &save), ("Discard…", &discard)]);
    // The date says when, with the time (DATETIME takes date and time styles only).
    let texts: Vec<String> = full_frame(r.vcx)
        .into_iter()
        .map(|t| t.text.to_string())
        .collect();
    let line = texts
        .iter()
        .find(|t| t.starts_with("Recovered unsaved changes from "))
        .unwrap_or_else(|| panic!("{texts:?}"));
    assert!(
        line.contains(':'),
        "the copy's time is shown, not only its day: {line}"
    );
}

// ## m4b-t21-shots fix round 2 (m-a)
/// How many whole lines of code the editor of `tab` shows in its last frame: rows from the
/// first painted one down to the text area's bottom or the console tile's, whichever is higher
/// (a column taller than its tile is cut at the tile's edge).
fn code_lines(r: &mut Rig, tab: TabId) -> usize {
    let editor = r.editor(tab);
    redraw_full(r.vcx);
    let tile = r
        .vcx
        .debug_bounds("console-tile")
        .expect("the console tile");
    r.vcx
        .cx
        .read(|cx| {
            editor.read(cx).last_layout().map(|l| {
                let rows = l.rows();
                let lh = f32::from(rows.line_height);
                let bottom = f32::from(rows.bounds.bottom()).min(f32::from(tile.bottom()));
                let room = bottom - f32::from(rows.first_y);
                (room / lh + 0.01).floor().max(0.0) as usize
            })
        })
        .unwrap_or(0)
}

/// The cross-surface rows at 960 × 600 in `lang`: two whole lines of code still show.
fn two_lines_at_960(cx: &mut TestAppContext, lang: &str) {
    let (mut r, prod) = prod_rig_in(cx, lang, &[("big.sql", big_script().into_bytes())]);
    let tab = r.open_until("big.sql", prod, ready);
    r.vcx
        .simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    r.notice(tab, Notice::Changed);
    r.strip(tab);
    let editor = r.editor(tab);
    in_window(r.vcx, |window, cx| {
        let f = gpui::Focusable::focus_handle(editor.read(cx), cx);
        window.focus(&f, cx);
        hacivat_ui::actions::ActionRegistry::run("editor.find", window, cx);
    });
    let console = r.console(tab);
    wait_until(r.vcx, "the find bar", |vcx| {
        vcx.cx
            .read(|cx| hacivat_app::console::find_bar::is_open(console, cx))
    });
    let n = code_lines(&mut r, tab);
    assert!(n >= 2, "{lang}: {n} whole lines of code at 960");
}

#[gpui::test]
fn two_whole_lines_of_code_at_960_in_english(cx: &mut TestAppContext) {
    two_lines_at_960(cx, "en");
}

#[gpui::test]
fn two_whole_lines_of_code_at_960_in_en_xa(cx: &mut TestAppContext) {
    two_lines_at_960(cx, "en-XA");
}

#[gpui::test]
fn two_whole_lines_of_code_at_960_in_tr_xt(cx: &mut TestAppContext) {
    two_lines_at_960(cx, "tr-XT");
}

// ## m4b-t21-shots fix round 2 (N-I1): the short form of a connection on a tab.
#[test]
fn a_connections_short_form_cuts_whole_clusters_after_nfc_and_escapes_each_part() {
    use hacivat_app::scripts::tabs::tab_conn_short;
    let a = "a".repeat(19);
    let b = "b".repeat(30);
    // A flag at either end, a skin-tone emoji, a ZWJ sequence: whole on their side.
    let s = tab_conn_short(&format!("{a}🇹🇷{b}")).unwrap();
    assert!(s.starts_with(&format!("{a}🇹🇷…")), "{s}");
    let s = tab_conn_short(&format!("{b}🇹🇷{}", "c".repeat(18))).unwrap();
    assert!(s.ends_with(&format!("…🇹🇷{}", "c".repeat(18))), "{s}");
    let s = tab_conn_short(&format!("{a}👍🏽{b}")).unwrap();
    assert!(s.starts_with(&format!("{a}👍🏽…")), "{s}");
    // A combining mark never lands on the "…".
    let s = tab_conn_short(&format!("{b}x\u{0307}{}", "c".repeat(18))).unwrap();
    assert!(!s.contains("…\u{0307}"), "{s:?}");
    // A ZWJ sequence is one cluster; its joiner is shown escaped, whole.
    let s = tab_conn_short(&format!("{a}👩\u{200d}💻{b}")).unwrap();
    assert!(s.contains("<U+200D>"), "{s}");
    assert!(!s.contains("<U+2…"), "{s}");
    // An escaped control at the cut: its token whole (a control is one cluster).
    let s = tab_conn_short(&format!("{a}\u{7}{b}")).unwrap();
    assert!(!s.contains("<U+0…") && !s.contains("<U…"), "{s}");
    // Turkish after NFC: a decomposed ş at the cut is one cluster and shows composed.
    let s = tab_conn_short(&format!("{a}s\u{0327}{b}")).unwrap();
    assert!(s.starts_with(&format!("{a}ş…")), "{s}");
    // 40 clusters or fewer: no short form.
    assert_eq!(tab_conn_short(&"x".repeat(40)), None);
    assert_eq!(tab_conn_short(&format!("{}ş", "x".repeat(39))), None);
}

// ## m4b-t22-pre (T21 r1, MUST); fix round 1 (T22-pre review I1–I3, ruling R-T22-1): inside a
// console tile during a Run as script, highest first: the toolbar and the trust signals; the
// strip with Stop; the title and button row of the most severe notice; the code's two lines;
// the other notices.

/// Where the notices show while a strip shows: from the toolbar's foot to the T2 banner's top
/// (the row under them).
fn notice_room(r: &mut Rig) -> (f32, f32) {
    redraw_full(r.vcx);
    let bar = r
        .vcx
        .debug_bounds("toolbar-console-toolbar")
        .expect("the toolbar");
    let banner = r
        .vcx
        .debug_bounds("editor-t2-banner")
        .expect("the T2 banner");
    (f32::from(bar.bottom()), f32::from(banner.top()))
}

/// The drawn record of a notice title: the one whose text is `title`, among the titles the
/// notices record at prepaint (`#script-notice-title…`).
fn title_record(r: &mut Rig, title: &str) -> hacivat_ui::text::RenderedText {
    let frame = full_frame(r.vcx);
    frame
        .iter()
        .find(|t| t.path.contains("#script-notice-title") && t.text.as_ref() == title)
        .cloned()
        .unwrap_or_else(|| {
            let titles: Vec<_> = frame
                .iter()
                .filter(|t| t.path.contains("#script-notice-title"))
                .collect();
            panic!("no notice title {title:?}: {titles:?}")
        })
}

/// The text of the first notice title drawn (the most severe notice's, under a strip).
fn first_title_text(r: &mut Rig) -> String {
    full_frame(r.vcx)
        .into_iter()
        .find(|t| t.path.contains("#script-notice-title"))
        .map(|t| t.text.to_string())
        .expect("a notice title")
}

/// `title` is drawn whole: visible, not clipped, not cut or hidden at a scroll fold.
#[track_caller]
fn assert_title_whole(r: &mut Rig, title: &str, when: &str) {
    let t = title_record(r, title);
    assert!(
        t.visible && !t.clipped && !t.folded,
        "{when}: the title {title:?} is not whole: {t:?}"
    );
}

/// Drags the seam between the editor tile and the results up to the tile's top plus `h` (a
/// shorter console tile: the results split dragged up).
fn console_tile_to(r: &mut Rig, h: f32) {
    let tile = r
        .vcx
        .debug_bounds("console-tile")
        .expect("the console tile");
    let x = tile.center().x;
    let from = gpui::point(x, tile.bottom() + gpui::px(0.5));
    let to = gpui::point(x, tile.top() + gpui::px(h));
    r.vcx
        .simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    r.vcx
        .simulate_mouse_move(to, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
    r.vcx
        .simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    r.vcx.run_until_parked();
    redraw_full(r.vcx);
    let now = r
        .vcx
        .debug_bounds("console-tile")
        .expect("the console tile");
    assert!(
        f32::from(now.size.height) < f32::from(tile.size.height) - 50.0,
        "the tile is shorter: {tile:?} → {now:?}"
    );
}

/// A big script's tab at 960 × 600 in `lang`: `notices` shown in that order, a strip, and the
/// find bar when `find`.
fn under_a_strip(
    cx: &mut TestAppContext,
    lang: &str,
    notices: &[Notice],
    find: bool,
) -> (Rig, TabId) {
    let (mut r, prod) = prod_rig_in(cx, lang, &[("big.sql", big_script().into_bytes())]);
    let tab = r.open_until("big.sql", prod, ready);
    r.vcx
        .simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    for n in notices {
        r.notice(tab, n.clone());
    }
    r.strip(tab);
    if find {
        let editor = r.editor(tab);
        in_window(r.vcx, |window, cx| {
            let f = gpui::Focusable::focus_handle(editor.read(cx), cx);
            window.focus(&f, cx);
            hacivat_ui::actions::ActionRegistry::run("editor.find", window, cx);
        });
        let console = r.console(tab);
        wait_until(r.vcx, "the find bar", |vcx| {
            vcx.cx
                .read(|cx| hacivat_app::console::find_bar::is_open(console, cx))
        });
    }
    redraw_full(r.vcx);
    (r, tab)
}

/// Tab onto each of the Deleted notice's buttons (Save, Close tab: the two stops before the
/// strip's Stop) shows it whole in the notices' room, the drawn `keep` title stays whole after
/// each Tab, and once the focus moves on to Stop it is whole too (the areas scroll back).
fn tab_through_the_deleted_notice(r: &mut Rig, tab: TabId, keep: &str, what: &str) {
    assert_title_whole(r, keep, what);
    let stop = handle_of(r.vcx, "button-script-run-stop");
    let order = tab_order(r.vcx);
    let at = order
        .iter()
        .position(|h| *h == stop)
        .expect("Stop is a Tab stop");
    assert!(
        at >= 3,
        "{what}: the toolbar and the notice's two buttons come first"
    );
    let buttons = [
        ("Save", format!("button-script-recreate-{}", tab.0), at - 2),
        (
            "Close tab",
            format!("button-script-close-{}", tab.0),
            at - 1,
        ),
    ];
    for (name, button, i) in buttons {
        in_window(r.vcx, |window, cx| window.focus(&order[i - 1], cx));
        redraw_full(r.vcx);
        press_key(r.vcx, "tab");
        assert_focus_on(r.vcx, name, &order[i]);
        // The scroll lands in the next frame.
        redraw_full(r.vcx);
        redraw_full(r.vcx);
        let (top, bottom) = notice_room(r);
        let b = r
            .vcx
            .debug_bounds(selector(&button))
            .unwrap_or_else(|| panic!("{what}: {name} is drawn"));
        assert!(
            f32::from(b.top()) >= top - 0.5 && f32::from(b.bottom()) <= bottom + 0.5,
            "{what}: Tab onto {name} shows it whole: {b:?} in {top}..{bottom}"
        );
        assert_title_whole(r, keep, &format!("{what}, after Tab onto {name}"));
    }
    // On to Stop: the focus leaves the notices.
    press_key(r.vcx, "tab");
    assert_focus_on(r.vcx, "Stop", &order[at]);
    redraw_full(r.vcx);
    redraw_full(r.vcx);
    assert_title_whole(r, keep, &format!("{what}, after Tab onto Stop"));
}

/// I2 at 960 × 600 (tr-XT, the longest copy), with a strip, the banner and the find bar: the
/// connection was deleted, then the file. The most severe title (the connection's) stays
/// whole through every Tab onto the Deleted notice's buttons, which scroll into view.
#[gpui::test]
fn a_deleted_notice_under_a_strip_keeps_its_title_and_reveals_its_buttons_at_960(
    cx: &mut TestAppContext,
) {
    let (mut r, tab) = under_a_strip(cx, "tr-XT", &[Notice::Removed, Notice::Deleted], true);
    let keep = first_title_text(&mut r);
    tab_through_the_deleted_notice(&mut r, tab, &keep, "960 × 600");
}

/// I2 in a tile where the notice sits at its floor (the results split dragged up): the floor
/// is the title and the button row, so Tab onto either button never scrolls the title away,
/// and leaving the notice leaves it whole.
#[gpui::test]
fn tab_onto_a_notice_at_its_floor_keeps_its_title(cx: &mut TestAppContext) {
    let (mut r, tab) = under_a_strip(cx, "en", &[Notice::Deleted], true);
    console_tile_to(&mut r, 230.0);
    let (top, bottom) = notice_room(&mut r);
    let card = r
        .vcx
        .debug_bounds("inline-notice")
        .expect("the notice's card");
    assert!(
        bottom - top < f32::from(card.size.height),
        "the notice is at its floor: {top}..{bottom} for {card:?}"
    );
    tab_through_the_deleted_notice(&mut r, tab, "big.sql was deleted on disk.", "a 230 px tile");
}

/// I3 at 960 × 600: "Recovered…" came first, then "Deleted on disk". Under a strip the most
/// severe notice comes first and keeps its floor: the Deleted title is whole.
#[gpui::test]
fn the_most_severe_notice_under_a_strip_keeps_its_title(cx: &mut TestAppContext) {
    let recovered = Notice::Recovered {
        at: std::time::UNIX_EPOCH + Duration::from_secs(1_795_259_100),
        unknown: false,
        secret: false,
    };
    let (mut r, _) = under_a_strip(cx, "en", &[recovered, Notice::Deleted], true);
    assert_title_whole(&mut r, "big.sql was deleted on disk.", "960 × 600");
    assert_eq!(
        first_title_text(&mut r),
        "big.sql was deleted on disk.",
        "the most severe notice first"
    );
}

/// I1 in a console tile at the seam's 120 px floor: the strip outranks the notice's floor, so
/// the strip and its Stop are drawn inside the tile, and the toolbar's run button is Stop for
/// the whole run (its first row never leaves the tile).
#[gpui::test]
fn a_short_tile_keeps_the_strip_and_stop(cx: &mut TestAppContext) {
    let (mut r, tab) = under_a_strip(cx, "en", &[Notice::Deleted], true);
    console_tile_to(&mut r, 120.0);
    redraw_full(r.vcx);
    redraw_full(r.vcx);
    let tile = r
        .vcx
        .debug_bounds("console-tile")
        .expect("the console tile");
    let inside = |b: gpui::Bounds<gpui::Pixels>| {
        b.top() >= tile.top() - gpui::px(0.5) && b.bottom() <= tile.bottom() + gpui::px(0.5)
    };
    let stop = r
        .vcx
        .debug_bounds("button-script-run-stop")
        .expect("the strip's Stop");
    assert!(inside(stop), "the strip's Stop {stop:?} inside {tile:?}");
    let run = r
        .vcx
        .debug_bounds("button-console-run")
        .expect("the toolbar's run button");
    assert!(inside(run), "the toolbar's Stop {run:?} inside {tile:?}");
    let stop_word = full_frame(r.vcx).into_iter().any(|t| {
        t.visible && t.path.ends_with("#button-label-console-run") && t.text.as_ref() == "Stop"
    });
    assert!(stop_word, "the toolbar's run button says Stop");
    // Tab onto the strip's Stop lands on a Stop drawn inside the tile.
    let handle = handle_of(r.vcx, "button-script-run-stop");
    in_window(r.vcx, |window, cx| window.blur(cx));
    in_window(r.vcx, |window, cx| window.focus(&handle, cx));
    redraw_full(r.vcx);
    let stop = r
        .vcx
        .debug_bounds("button-script-run-stop")
        .expect("the strip's Stop");
    assert!(inside(stop), "focused, Stop {stop:?} is inside {tile:?}");
    // The toolbar's Stop stops the run.
    let console = r.console(tab);
    let handle = handle_of(r.vcx, "button-console-run");
    assert_focus_on(r.vcx, "the toolbar's Stop", &handle);
    press_key(r.vcx, "enter");
    wait_until(r.vcx, "the run stops", |vcx| {
        vcx.cx
            .read(|cx| run_as_script::fixtures::stop_asked(console, cx))
    });
}

// ## m5-t00a (PF-1; T22-pre review ρ1, ρ2; ruling R-T22-3): while a Run-as-script strip shows,
// the results split's floor rises, so a console tile at the floor holds the toolbar, the
// strip with its Stop, the most severe notice's title and a focused notice button together.

/// The results split dragged up as far as it goes, then the focus on the Deleted notice's Save
/// (the Tab stop two before the strip's Stop): Save is whole in the notices' room and the
/// strip's Stop is inside the tile.
fn at_the_floor_save_and_stop_show(r: &mut Rig, tab: TabId, what: &str) {
    // The handles are learnt in the tall tile, where Stop is drawn whole.
    let stop = handle_of(r.vcx, "button-script-run-stop");
    let order = tab_order(r.vcx);
    let at = order
        .iter()
        .position(|h| *h == stop)
        .expect("Stop is a Tab stop");
    let save = order[at - 2].clone();
    in_window(r.vcx, |window, cx| window.blur(cx));
    console_tile_to(r, 10.0);
    redraw_full(r.vcx);
    in_window(r.vcx, |window, cx| window.focus(&save, cx));
    // The scroll lands in the next frame.
    redraw_full(r.vcx);
    redraw_full(r.vcx);
    redraw_full(r.vcx);
    let tile = r
        .vcx
        .debug_bounds("console-tile")
        .expect("the console tile");
    let (top, bottom) = notice_room(r);
    let save = r
        .vcx
        .debug_bounds(selector(&format!("button-script-recreate-{}", tab.0)))
        .unwrap_or_else(|| panic!("{what}: Save is drawn"));
    assert!(
        f32::from(save.top()) >= top - 0.5 && f32::from(save.bottom()) <= bottom + 0.5,
        "{what}: the focused Save {save:?} shows whole in the notices' room {top}..{bottom} \
         (tile {tile:?})"
    );
    let stop = r
        .vcx
        .debug_bounds("button-script-run-stop")
        .expect("the strip's Stop");
    assert!(
        stop.top() >= tile.top() - gpui::px(0.5) && stop.bottom() <= tile.bottom() + gpui::px(0.5),
        "{what}: the strip's Stop {stop:?} inside the tile {tile:?}"
    );
}

// One rig per test: a second shell opened in the same app after a rig whose strip shows never
// settles (two windows' rooms redraw each other without end; ADR 0007 `## m5-t00a`, an M9
// carry).

/// ρ1: a focused button of a less severe notice (the connection deleted, then the file), at the
/// results split's floor.
#[gpui::test]
fn split_floor_rises_while_a_run_as_script_strip_shows(cx: &mut TestAppContext) {
    let (mut r, tab) = under_a_strip(cx, "en", &[Notice::Removed, Notice::Deleted], true);
    at_the_floor_save_and_stop_show(&mut r, tab, "ρ1 en");
}

/// ρ2: a focused button of the most severe notice itself, at the results split's floor.
#[gpui::test]
fn split_floor_holds_a_focused_button_of_the_head_notice(cx: &mut TestAppContext) {
    let (mut r, tab) = under_a_strip(cx, "en", &[Notice::Deleted], true);
    at_the_floor_save_and_stop_show(&mut r, tab, "ρ2 en");
}

/// ρ1 in the longest pseudo-locale (the notices' titles and buttons are widest there).
#[cfg(feature = "pseudo")]
#[gpui::test]
fn split_floor_rises_under_a_strip_in_tr_xt(cx: &mut TestAppContext) {
    let (mut r, tab) = under_a_strip(cx, "tr-XT", &[Notice::Removed, Notice::Deleted], true);
    at_the_floor_save_and_stop_show(&mut r, tab, "ρ1 tr-XT");
}

// ## m5-t00a fix round 1 (I1, R-DF-8): where the strip's floor does not fit (three stacked
// panes in a 600 px window), a run starting changes nothing: no pane moves, the editor tile
// keeps its size, and the focus stays on the sibling pane it was in.
#[gpui::test]
fn a_strip_that_does_not_fit_moves_no_pane_and_no_focus(cx: &mut TestAppContext) {
    let (r, prod) = prod_rig(cx, &[("big.sql", big_script().into_bytes())]);
    let mut r = r;
    let tab = r.open_until("big.sql", prod, ready);
    // Three stacked panes, the script's on top: split in a tall window, then the window at
    // its 600 px minimum height.
    r.vcx
        .simulate_resize(gpui::size(gpui::px(960.0), gpui::px(900.0)));
    redraw_full(r.vcx);
    with_ws(r.vcx, |ws, window, cx| {
        ws.move_results_seam(400.0, window, cx)
    });
    redraw_full(r.vcx);
    assert!(run(r.vcx, "workspace.split_down"));
    redraw_full(r.vcx);
    assert!(run(r.vcx, "workspace.split_down"));
    redraw_full(r.vcx);
    r.vcx
        .simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    redraw_full(r.vcx);
    // The results split up as far as the panes allow: the tile holds the three panes at 120 px.
    with_ws(r.vcx, |ws, window, cx| {
        ws.move_results_seam(-1000.0, window, cx)
    });
    redraw_full(r.vcx);
    let panes = layout(r.vcx).0;
    assert_eq!(panes.panes.len(), 3, "three panes");
    let ids: Vec<_> = panes.leaves().iter().map(|p| p.0).collect();
    let bounds = |r: &mut Rig| -> Vec<gpui::Bounds<gpui::Pixels>> {
        ids.iter()
            .map(|id| {
                r.vcx
                    .debug_bounds(selector(&format!("pane-{id}")))
                    .unwrap_or_else(|| panic!("pane {id} is drawn"))
            })
            .collect()
    };
    let before = bounds(&mut r);
    let tile = r.vcx.debug_bounds("editor-tile").expect("the editor tile");
    let focus = focused(r.vcx).expect("a sibling pane has the focus");
    assert_ne!(
        layout(r.vcx).0.focused,
        panes.leaves()[0],
        "the focus is in a sibling of the script's pane"
    );
    r.strip(tab);
    redraw_full(r.vcx);
    redraw_full(r.vcx);
    assert_eq!(bounds(&mut r), before, "no pane moved");
    assert_eq!(
        r.vcx.debug_bounds("editor-tile"),
        Some(tile),
        "the editor tile kept its size"
    );
    assert_focus_on(r.vcx, "the sibling pane's focus", &focus);
}

// ## m5-t00a fix round 2 (m)
/// Two stacked panes at 960 × 600: one strip's floor fits (its pane grows to 240 px), and a
/// second strip in the other pane makes the floors not fit, so the layout drops back to the
/// strip-less one (both panes as before the first strip).
#[gpui::test]
fn a_second_strip_that_does_not_fit_drops_the_floors_back(cx: &mut TestAppContext) {
    let (r, prod) = prod_rig(cx, &[("big.sql", big_script().into_bytes())]);
    let mut r = r;
    let top = r.open_until("big.sql", prod, ready);
    r.vcx
        .simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
    redraw_full(r.vcx);
    assert!(run(r.vcx, "workspace.split_down"));
    redraw_full(r.vcx);
    let panes = layout(r.vcx).0;
    let leaves = panes.leaves();
    assert_eq!(leaves.len(), 2);
    let below = panes.panes[&leaves[1]].tabs[panes.panes[&leaves[1]].active];
    let heights = |r: &mut Rig| -> Vec<f32> {
        leaves
            .iter()
            .map(|id| {
                let b = r
                    .vcx
                    .debug_bounds(selector(&format!("pane-{}", id.0)))
                    .unwrap_or_else(|| panic!("pane {id:?} is drawn"));
                f32::from(b.size.height)
            })
            .collect()
    };
    let plain = heights(&mut r);
    r.strip(top);
    redraw_full(r.vcx);
    redraw_full(r.vcx);
    let one = heights(&mut r);
    assert!(
        one[0] >= 240.0 - 0.5,
        "one strip's floor fits: the top pane is {} px",
        one[0]
    );
    r.strip(below);
    redraw_full(r.vcx);
    redraw_full(r.vcx);
    assert_eq!(
        heights(&mut r),
        plain,
        "two floors do not fit: the plain layout"
    );
}
