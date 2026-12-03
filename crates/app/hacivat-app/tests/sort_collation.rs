//! M5 Task 41 (T36 R1 carry, P-7, M4-3; ADR 0007 `## m5-t41`): the grid's local sort compares a
//! text column by the collation the console's catalog declares for the column its result names
//! as its origin (PostgreSQL `tr-x-icu`, MySQL `utf8mb4_tr_0900_ai_ci`), and keeps M3's
//! code-point fallback with the "collation unknown" tooltip otherwise.
//!
//! The consoles are registered straight into the registry over result-store fixtures
//! (R-M3-15), as in `results_sort.rs`; the catalog is the explorer's (`adapter::set_catalog`).

#![cfg_attr(not(unix), allow(dead_code, unused_imports, unused_variables))]

mod support;

use std::sync::Arc;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use hacivat_app::console::{ConsoleId, ConsoleState, Consoles};
use hacivat_app::explorer::adapter;
use hacivat_app::results::ConsoleResults;
use hacivat_app::results::sort;
use hacivat_app::results::view::hosts;
use hacivat_exec::{ResultTab, SessionLog, TabKey};
use hacivat_meta::namespace::Subtree;
use hacivat_meta::props::{ColumnProps, ColumnRare, Props, TableProps};
use hacivat_meta::{CatalogSnapshot, Obj, ObjectKind, ServerId};
use hacivat_proto::{DbmsKind, ProfileId};
use hacivat_results::{
    CloseReason, Completeness, FetchControl, FetchPolicy, ResultId, ResultSource, ResultStore,
    StoreSource,
};
use hacivat_session::session::{ClientId, RunId, UnitId};
use hacivat_ui_grid::model::SortSpec;
use hacivat_ui_grid::{ColId, GridView};
use hacivat_values::valfmt::compare::CollationUse;
use hacivat_values::{ColumnMeta, LogicalType, NativeType, OriginHint, ResultSchema, Value};
use support::catalogs::{catalog, schema as ns_schema};
use support::*;

// ---- fixtures -------------------------------------------------------------------------------

/// The `cities` table's server id.
const CITIES_OID: u32 = 16_400;

/// The rows, in model order: 0 izmir, 1 ılık, 2 istek, 3 ırmak.
const CITIES: [&str; 4] = ["izmir", "ılık", "istek", "ırmak"];

fn text_column(name: &str, native: NativeType, origin: Option<OriginHint>) -> ColumnMeta {
    ColumnMeta {
        name: name.into(),
        logical: LogicalType::Text {
            max_chars: None,
            fixed: false,
        },
        native,
        origin,
    }
}

fn pg_text() -> NativeType {
    NativeType::Pg {
        oid: 25,
        typmod: -1,
        name: "text".into(),
    }
}

/// One text column `city`, on PostgreSQL, from `origin`.
fn pg_schema(origin: Option<OriginHint>) -> Arc<ResultSchema> {
    Arc::new(ResultSchema {
        columns: Arc::from([text_column("city", pg_text(), origin)]),
    })
}

/// `cities.city` of `cities` (OID 16400), attribute 2.
fn pg_origin() -> OriginHint {
    OriginHint::Pg {
        table_oid: CITIES_OID,
        attnum: 2,
    }
}

/// Table `cities` (server id `oid`): `id`, then `city` declared with `collation` (none: the
/// database's default).
fn cities(oid: Option<u32>, collation: Option<&str>) -> Subtree {
    let mut root = Obj::new(ObjectKind::Table, "cities")
        .with_props(Props::Table(Arc::new(TableProps::default())));
    if let Some(oid) = oid {
        root = root.with_server_id(ServerId::Oid(oid));
    }
    let mut t = Subtree::with_capacity(root, 3);
    for (ordinal, name, collation) in [(1, "id", None), (2, "city", collation)] {
        let rare = collation.map(|c: &str| {
            Arc::new(ColumnRare {
                collation: Some(Arc::from(c)),
                ..ColumnRare::default()
            })
        });
        t.add(
            t.root(),
            Obj::new(ObjectKind::Column, name).with_props(Props::Column(Arc::new(ColumnProps {
                ordinal,
                raw_type: Arc::from("text"),
                nullable: true,
                rare,
                ..ColumnProps::default()
            }))),
        );
    }
    t
}

/// A PostgreSQL catalog with `app.public.cities` declaring `collation` for `city`.
fn pg_catalog(collation: Option<&str>) -> Arc<CatalogSnapshot> {
    catalog(
        DbmsKind::Postgres,
        vec![ns_schema(
            DbmsKind::Postgres,
            &["app", "public"],
            false,
            vec![cities(Some(CITIES_OID), collation)],
        )],
    )
}

struct NoControl;

impl FetchControl for NoControl {
    fn fetch_more(&self, _: ResultId, _: u64) {}
    fn close(&self, _: ResultId, _: CloseReason) {}
    fn fetch_all(&self, _: ResultId) {}
}

fn store(schema: Arc<ResultSchema>) -> Arc<ResultStore> {
    let rows = CITIES
        .iter()
        .map(|c| vec![Value::Text((*c).into())])
        .collect();
    ResultStore::from_rows(schema, rows, Completeness::Complete)
}

fn tab(store: Arc<ResultStore>) -> ResultTab {
    let source: Arc<dyn ResultSource> =
        StoreSource::new(store, Arc::new(NoControl), FetchPolicy::default());
    ResultTab {
        key: TabKey {
            console: 1,
            unit_ordinal: 1,
            result_ordinal: 0,
        },
        title: "".into(),
        unit: UnitId {
            run: RunId(1),
            ordinal: 1,
        },
        source,
    }
}

/// A shell whose focused pane shows a console of a PostgreSQL profile with empty results.
struct Tile {
    vcx: &'static mut VisualTestContext,
    profile: ProfileId,
    console: ConsoleId,
    results: Entity<ConsoleResults>,
}

fn tile(cx: &mut TestAppContext) -> Tile {
    let vcx = shell_with_connections(cx, "en");
    let profile = add_profile(vcx, test_profile("cities-dev", None, "10.0.0.5"));
    let ws = workspace(vcx);
    let (console, results) = in_window(vcx, |window, cx| {
        let tab = ws
            .update(cx, |ws, cx| ws.open_console_tab(Some(profile), window, cx))
            .expect("a console tab opens");
        let log = SessionLog::new();
        let results = cx.new(|_| ConsoleResults::new(log.clone()));
        let console = Consoles::register(
            cx,
            ConsoleState {
                id: ConsoleId(0),
                tab,
                n: 1,
                profile: Some(profile),
                client: ClientId::DEFAULT,
                session: None,
                editor: None,
                results: Some(results.clone()),
                sql: None,
                log,
                service: None,
            },
        );
        (console, results)
    });
    enable_registry(vcx);
    vcx.run_until_parked();
    Tile {
        vcx,
        profile,
        console,
        results,
    }
}

impl Tile {
    fn set_catalog(&self, cat: Arc<CatalogSnapshot>) {
        let profile = self.profile;
        self.vcx
            .cx
            .update(|cx| adapter::set_catalog(profile, Some(cat), None, cx));
        self.vcx.run_until_parked();
    }

    fn show(&self, store: Arc<ResultStore>) -> Entity<GridView> {
        in_window(self.vcx, |_, cx| {
            self.results.update(cx, |r, cx| {
                r.apply(&[tab(store)], cx);
                r.set_active(hacivat_app::results::ActiveResult::Tab(0), cx);
            })
        });
        redraw_full(self.vcx);
        self.vcx
            .cx
            .read(|cx| {
                hosts(cx)
                    .into_iter()
                    .find_map(|h| h.read(cx).grid_of(self.console, 0, cx))
            })
            .expect("the tab's grid was shown")
    }

    /// Sorts `grid` by its first column, ascending, and waits for the order.
    fn sort(&self, grid: &Entity<GridView>) {
        in_window(self.vcx, |_, cx| {
            grid.update(cx, |g, cx| {
                g.request_sort(SortSpec::by(ColId(0), false), cx)
            })
        });
        wait_until(self.vcx, "the sorted order", |vcx| {
            vcx.cx
                .read(|cx| !grid.read(cx).painted_sort_marks().is_empty())
        });
        redraw_full(self.vcx);
    }

    /// The model rows the grid shows, top to bottom, as their city names.
    fn shown(&self, grid: &Entity<GridView>) -> Vec<&'static str> {
        let map = self.vcx.cx.read(|cx| grid.read(cx).view_map().clone());
        (0..map.len())
            .map(|v| {
                let m = map.view_to_model(hacivat_ui_grid::ViewRow(v)).unwrap().0;
                CITIES[m as usize]
            })
            .collect()
    }

    fn tips(&self, grid: &Entity<GridView>) -> Vec<String> {
        self.vcx.cx.read(|cx| {
            grid.read(cx)
                .sort_tips()
                .iter()
                .map(|f| plain(&f(cx)))
                .collect()
        })
    }
}

/// `text` without the Unicode isolation marks Fluent puts around its arguments.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect()
}

// ---- the plan's tests ---------------------------------------------------------------------

/// A column the catalog declares `tr-x-icu` sorts in Turkish order (`ı` before `i`), and its
/// header tooltip names the collation.
#[gpui::test]
fn turkish_collation_column_sorts_ilik_irmak_istek_izmir(cx: &mut TestAppContext) {
    let t = tile(cx);
    t.set_catalog(pg_catalog(Some("tr-x-icu")));
    let grid = t.show(store(pg_schema(Some(pg_origin()))));
    t.sort(&grid);
    assert_eq!(t.shown(&grid), ["ılık", "ırmak", "istek", "izmir"]);
    let tips = t.tips(&grid);
    assert_eq!(tips.len(), 1);
    assert!(
        tips[0].contains("tr-x-icu"),
        "the tooltip names the collation: {tips:?}"
    );
    stop_core_runtime_test(cx);
}

/// Without a collation the catalog declares for the column (no catalog, no origin, a default
/// collation, an unknown OID), the M3 fallback stands: code point order and "not known here".
#[gpui::test]
fn unknown_collation_keeps_the_m3_fallback(cx: &mut TestAppContext) {
    let code_point = ["istek", "izmir", "ılık", "ırmak"];
    let unknown = "Sort level 1, ascending. The column's collation is not known here, so text compares by code point.";
    let t = tile(cx);
    // No catalog yet.
    let grid = t.show(store(pg_schema(Some(pg_origin()))));
    t.sort(&grid);
    assert_eq!(t.shown(&grid), code_point);
    assert_eq!(t.tips(&grid), [unknown]);
    // A catalog whose column declares none (the database's default).
    t.set_catalog(pg_catalog(None));
    let grid = t.show(store(pg_schema(Some(pg_origin()))));
    t.sort(&grid);
    assert_eq!(t.shown(&grid), code_point);
    assert_eq!(t.tips(&grid), [unknown]);
    // A declared collation, but the result names no origin, or another table.
    t.set_catalog(pg_catalog(Some("tr-x-icu")));
    let grid = t.show(store(pg_schema(None)));
    t.sort(&grid);
    assert_eq!(t.shown(&grid), code_point);
    assert_eq!(t.tips(&grid), [unknown]);
    let grid = t.show(store(pg_schema(Some(OriginHint::Pg {
        table_oid: CITIES_OID + 1,
        attnum: 2,
    }))));
    t.sort(&grid);
    assert_eq!(t.shown(&grid), code_point);
    assert_eq!(t.tips(&grid), [unknown]);
    stop_core_runtime_test(cx);
}

// ---- the lookup -----------------------------------------------------------------------------

/// The lookup itself, per engine: PostgreSQL by OID and attribute number (once: an OID two
/// databases share is unknown), MySQL and SQLite by schema, table and column as the server
/// names them; the MySQL Turkish collation maps to an ICU collator.
#[test]
fn the_catalog_collation_follows_the_origin() {
    let pg = pg_catalog(Some("tr-x-icu"));
    let col = |origin| text_column("city", pg_text(), Some(origin));
    assert_eq!(
        sort::catalog_collation(&col(pg_origin()), &pg).as_deref(),
        Some("tr-x-icu")
    );
    // Attribute 1 (`id`) declares none; attribute 0 and a negative one are system columns.
    for attnum in [1, 0, -1] {
        let origin = OriginHint::Pg {
            table_oid: CITIES_OID,
            attnum,
        };
        assert_eq!(sort::catalog_collation(&col(origin), &pg), None, "{attnum}");
    }
    // The same OID in two databases: which one is not known.
    let twice = catalog(
        DbmsKind::Postgres,
        vec![
            ns_schema(
                DbmsKind::Postgres,
                &["app", "public"],
                false,
                vec![cities(Some(CITIES_OID), Some("tr-x-icu"))],
            ),
            ns_schema(
                DbmsKind::Postgres,
                &["other", "public"],
                false,
                vec![cities(Some(CITIES_OID), Some("C"))],
            ),
        ],
    );
    assert_eq!(sort::catalog_collation(&col(pg_origin()), &twice), None);

    let mysql = catalog(
        DbmsKind::MySql,
        vec![ns_schema(
            DbmsKind::MySql,
            &["shop"],
            false,
            vec![cities(None, Some("utf8mb4_tr_0900_ai_ci"))],
        )],
    );
    let my = |schema: &str, table: &str, column: &str| {
        text_column(
            "city",
            NativeType::Unknown,
            Some(OriginHint::MySql {
                schema: schema.into(),
                table: table.into(),
                column: column.into(),
            }),
        )
    };
    assert_eq!(
        sort::catalog_collation(&my("shop", "cities", "city"), &mysql).as_deref(),
        Some("utf8mb4_tr_0900_ai_ci")
    );
    for (s, t, c) in [
        ("shop", "cities", "id"),
        ("shop", "towns", "city"),
        ("other", "cities", "city"),
        ("", "", ""),
    ] {
        assert_eq!(
            sort::catalog_collation(&my(s, t, c), &mysql),
            None,
            "{s}.{t}.{c}"
        );
    }
    // The MySQL key compares by an ICU collator, Turkish order.
    let schema = Arc::new(ResultSchema {
        columns: Arc::from([my("shop", "cities", "city")]),
    });
    let snapshot = store(schema).snapshot();
    let keys = sort::job_keys_in(
        &snapshot,
        &SortSpec::by(ColId(0), false),
        DbmsKind::MySql,
        Some(&mysql),
    );
    assert_eq!(
        keys[0].collation(),
        &CollationUse::Mapped {
            name: Arc::from("utf8mb4_tr_0900_ai_ci")
        }
    );
    let order = sort::sort_rows(&snapshot, &keys, &|| false).expect("not cancelled");
    let shown: Vec<&str> = order.iter().map(|m| CITIES[*m as usize]).collect();
    assert_eq!(shown, ["ılık", "ırmak", "istek", "izmir"]);

    let sqlite = catalog(
        DbmsKind::Sqlite,
        vec![ns_schema(
            DbmsKind::Sqlite,
            &["main"],
            false,
            vec![cities(None, Some("NOCASE"))],
        )],
    );
    let lite = text_column(
        "city",
        NativeType::Unknown,
        Some(OriginHint::Sqlite {
            database: "main".into(),
            table: "cities".into(),
            column: "city".into(),
        }),
    );
    assert_eq!(
        sort::catalog_collation(&lite, &sqlite).as_deref(),
        Some("NOCASE")
    );
}
