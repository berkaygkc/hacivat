//! M3c Task 38 (HV-GRID-12; NOTES surface 21): the Transposed view's axis swap. A
//! `TransposedSource` shows a table's rows as columns and its columns as rows: the first column
//! holds each column's name, then one column per row, in the order the table shows them (a
//! sort's or a filter's view map), titled by its row number. A grid over it marks itself
//! transposed (`GridView::set_transposed`): its name column stays frozen and it shows no sort
//! indicator (sorting by a row is not offered, alg/22). Needs `--features test-support`.
#![cfg(feature = "test-support")]
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Entity, SharedString, TestAppContext, VisualTestContext, size};
use hacivat_ui_core::theme::{Theme, ThemeMode};
use hacivat_ui_grid::model::{SortSpec, ViewMap};
use hacivat_ui_grid::testing::{FixtureSource, cell, grid_config, text_column};
use hacivat_ui_grid::{
    Align, CellKind, ColId, GridDataSource, GridView, ModelCell, ModelRow, TransposedSource,
};

/// Three columns `id`, `name`, `city` over `rows` rows of `r{row}c{col}`.
fn table(rows: u64) -> FixtureSource {
    FixtureSource::generated(3, rows, Some(rows), false, |r, c| {
        cell(format!("r{r}c{}", c.0), CellKind::Text, Align::Start)
    })
    .with_columns(vec![
        text_column(0, "id", 80.0),
        text_column(1, "name", 120.0),
        text_column(2, "city", 120.0),
    ])
}

fn mc(row: u64, col: u32) -> ModelCell {
    ModelCell {
        row: ModelRow(row),
        col: ColId(col),
    }
}

#[gpui::test]
fn rows_become_columns_in_the_order_shown(cx: &mut TestAppContext) {
    let inner: Rc<dyn GridDataSource> = Rc::new(table(4));
    // A sort shows model rows 2, 0, 3, 1; the `name` column is hidden.
    let map = ViewMap::permuted(Arc::from([2u64, 0, 3, 1]), 4, 4);
    let t = TransposedSource::new(
        inner,
        &map,
        &[ColId(0), ColId(2)],
        SharedString::from("Column"),
    );
    let names: Vec<String> = t.columns().iter().map(|c| c.name.to_string()).collect();
    assert_eq!(names, ["Column", "1", "2", "3", "4"]);
    assert_eq!(
        t.columns()[1].align,
        Align::End,
        "a row number is end-aligned"
    );
    let frame = cx.update(|cx| t.begin_frame(cx));
    let count = frame.row_count();
    assert_eq!(
        (count.loaded, count.more, count.exact_total),
        (2, false, Some(2)),
        "one row per shown column"
    );
    // The first column holds the names; the others the cells of the shown rows.
    assert_eq!(frame.cell(ModelRow(0), ColId(0)).text.as_ref(), "id");
    assert_eq!(frame.cell(ModelRow(1), ColId(0)).text.as_ref(), "city");
    assert_eq!(frame.cell(ModelRow(0), ColId(1)).text.as_ref(), "r2c0");
    assert_eq!(frame.cell(ModelRow(1), ColId(4)).text.as_ref(), "r1c2");
    // Past the table: a placeholder, never a panic.
    assert_eq!(
        frame.cell(ModelRow(5), ColId(1)).kind,
        CellKind::Placeholder
    );
    assert_eq!(
        frame.cell(ModelRow(0), ColId(9)).kind,
        CellKind::Placeholder
    );
}

#[gpui::test]
fn a_transposed_cell_maps_to_its_table_cell_and_back(_cx: &mut TestAppContext) {
    let inner: Rc<dyn GridDataSource> = Rc::new(table(4));
    let map = ViewMap::permuted(Arc::from([2u64, 0, 3, 1]), 4, 4);
    let t = TransposedSource::new(
        inner,
        &map,
        &[ColId(0), ColId(2)],
        SharedString::from("Column"),
    );
    assert_eq!(t.table_cell(mc(1, 3)), Some(mc(3, 2)));
    assert_eq!(t.table_cell(mc(0, 0)), None, "the name column is no cell");
    assert_eq!(t.table_cell(mc(7, 1)), None);
    assert_eq!(t.transposed_cell(mc(3, 2)), Some(mc(1, 3)));
    assert_eq!(
        t.transposed_cell(mc(3, 1)),
        None,
        "a hidden column is not shown"
    );
    assert_eq!(
        t.table_rows(),
        &[ModelRow(2), ModelRow(0), ModelRow(3), ModelRow(1)]
    );
    assert_eq!(t.table_cols(), &[ColId(0), ColId(2)]);
    // A filter shows its kept rows only.
    let inner: Rc<dyn GridDataSource> = Rc::new(table(4));
    let kept = ViewMap::filtered(Arc::from([1u64, 3]), 4);
    let t = TransposedSource::new(inner, &kept, &[ColId(1)], SharedString::from("Column"));
    assert_eq!(t.columns().len(), 3);
    assert_eq!(t.table_cell(mc(0, 2)), Some(mc(3, 1)));
}

fn open(
    cx: &mut TestAppContext,
    source: Rc<dyn GridDataSource>,
) -> (Entity<GridView>, &mut VisualTestContext) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let (view, vcx) = cx.add_window_view(|_, cx| {
        let mut config = grid_config("Result 1");
        config.transposed = true;
        GridView::new(source, config, cx)
    });
    vcx.simulate_resize(size(gpui::px(800.0), gpui::px(400.0)));
    vcx.update(|_, cx| view.update(cx, |v, _| v.set_paint_recording(true)));
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    (view, vcx)
}

#[gpui::test]
fn a_transposed_grid_keeps_its_name_column_frozen_and_shows_no_sort(cx: &mut TestAppContext) {
    let inner: Rc<dyn GridDataSource> = Rc::new(table(3));
    let t = TransposedSource::new(
        inner,
        &ViewMap::identity(3),
        &[ColId(0), ColId(1), ColId(2)],
        SharedString::from("Column"),
    );
    let (view, vcx) = open(cx, Rc::new(t));
    assert_eq!(view.read_with(vcx, |v, _| v.frozen()), 1);
    // Unfreezing leaves the names in place: the next frame freezes them again.
    vcx.update(|_, cx| view.update(cx, |v, cx| v.set_frozen(0, cx)));
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.frozen()), 1);
    // A sort's indicator never shows on a transposed grid.
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_sort(SortSpec::by(ColId(1), false), Vec::new(), cx)
        })
    });
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    assert!(view.read_with(vcx, |v, _| v.sort().is_empty()));
    assert!(view.read_with(vcx, |v, _| v.painted_sort_marks().is_empty()));
    // Painted: view row 1 (the `name` column) shows its name, then rows 0..3.
    let row1: Vec<(u32, String)> = view.read_with(vcx, |v, _| {
        let mut cells: Vec<(u32, String)> = v
            .painted_cells()
            .iter()
            .filter(|c| c.row == 1)
            .map(|c| (c.col.0, c.text.to_string()))
            .collect();
        cells.sort();
        cells
    });
    assert_eq!(
        row1,
        [
            (0, "name".to_string()),
            (1, "r0c1".to_string()),
            (2, "r1c1".to_string()),
            (3, "r2c1".to_string())
        ]
    );
}

#[gpui::test]
fn a_table_grid_is_left_alone(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let source: Rc<dyn GridDataSource> = Rc::new(table(3));
    let (view, vcx) =
        cx.add_window_view(|_, cx| GridView::new(source, grid_config("Result 1"), cx));
    vcx.simulate_resize(size(gpui::px(800.0), gpui::px(400.0)));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.frozen()), 0);
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_sort(SortSpec::by(ColId(1), false), Vec::new(), cx)
        })
    });
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    assert!(!view.read_with(vcx, |v, _| v.sort().is_empty()));
}

// ---- fix round 1 (I4) ----------------------------------------------------------------------------

/// A source whose screen-reader text differs from its painted text (as the app's adapter's).
struct Spoken(FixtureSource);

struct SpokenFrame(Rc<dyn hacivat_ui_grid::GridFrame>);

impl hacivat_ui_grid::GridFrame for SpokenFrame {
    fn generation(&self) -> (u64, u64) {
        self.0.generation()
    }
    fn row_count(&self) -> hacivat_ui_grid::RowCount {
        self.0.row_count()
    }
    fn cell(&self, row: ModelRow, col: ColId) -> hacivat_ui_grid::CellContent {
        self.0.cell(row, col)
    }
    fn a11y_cell(&self, row: ModelRow, col: ColId) -> hacivat_ui_grid::CellContent {
        let mut c = self.0.cell(row, col);
        c.text = SharedString::from(format!("spoken {}", c.text));
        c
    }
}

impl GridDataSource for Spoken {
    fn begin_frame(&self, cx: &gpui::App) -> Rc<dyn hacivat_ui_grid::GridFrame> {
        Rc::new(SpokenFrame(self.0.begin_frame(cx)))
    }
    fn columns(&self) -> Arc<[hacivat_ui_grid::ColumnSpec]> {
        self.0.columns()
    }
    fn caps(&self) -> hacivat_ui_grid::SourceCaps {
        self.0.caps()
    }
    fn ensure_rows(&self, upto: u64, cx: &mut gpui::App) {
        self.0.ensure_rows(upto, cx)
    }
}

/// A transposed cell is spoken as its table cell is (`GridFrame::a11y_cell` forwarded), the
/// name column as the column's name.
#[gpui::test]
fn a_transposed_cell_is_spoken_as_its_table_cell(cx: &mut TestAppContext) {
    let inner: Rc<dyn GridDataSource> = Rc::new(Spoken(table(3)));
    let t = TransposedSource::new(
        inner.clone(),
        &ViewMap::permuted(Arc::from([2u64, 0, 1]), 3, 3),
        &[ColId(0), ColId(2)],
        SharedString::from("Column"),
    );
    let (frame, table) = cx.update(|cx| (t.begin_frame(cx), inner.begin_frame(cx)));
    assert_eq!(
        frame.a11y_cell(ModelRow(1), ColId(1)),
        table.a11y_cell(ModelRow(2), ColId(2))
    );
    assert_eq!(
        frame.a11y_cell(ModelRow(1), ColId(1)).text.as_ref(),
        "spoken r2c2",
        "one table text, never the painted one"
    );
    assert_eq!(frame.a11y_cell(ModelRow(0), ColId(0)).text.as_ref(), "id");
    assert_eq!(
        frame.a11y_cell(ModelRow(9), ColId(1)).kind,
        CellKind::Placeholder
    );
}

/// A grid the host hides (another view shows in its place) builds no accessibility subtree and
/// says nothing, even with assistive technology attached; shown again, it builds.
#[gpui::test]
fn a_hidden_grid_has_no_accessibility_subtree_and_says_nothing(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::install(cx, ThemeMode::Dark));
    let source: Rc<dyn GridDataSource> = Rc::new(table(5));
    let (view, vcx) =
        cx.add_window_view(|_, cx| GridView::new(source, grid_config("Result 1"), cx));
    vcx.simulate_resize(size(gpui::px(800.0), gpui::px(400.0)));
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.assume_a11y_active(true, cx);
            v.set_a11y_hidden(true, cx);
        })
    });
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.a11y_builds()), 0);
    assert!(view.read_with(vcx, |v, _| v.a11y_nodes().is_empty()));
    vcx.update(|_, cx| view.update(cx, |v, cx| v.focus_cell(mc(3, 1), cx)));
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    vcx.executor()
        .advance_clock(std::time::Duration::from_secs(5));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.a11y_announcements()), 0);
    vcx.update(|_, cx| view.update(cx, |v, cx| v.set_a11y_hidden(false, cx)));
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    assert!(view.read_with(vcx, |v, _| v.a11y_builds()) > 0);
}

// ## m3c-shotfix F7: the name column's header is the app's word ("Column"), chrome: recorded as
// a Fluent header title, never as a column name (data); the row numbers stay data headers.
#[gpui::test]
fn the_name_column_is_headed_by_a_chrome_title_and_the_rows_by_data(cx: &mut TestAppContext) {
    use hacivat_ui::text::{TextRegistry, TextSource};
    let inner: Rc<dyn GridDataSource> = Rc::new(table(2));
    let t = TransposedSource::new(
        inner,
        &ViewMap::identity(2),
        &[ColId(0), ColId(1)],
        SharedString::from("Column"),
    );
    let (_view, vcx) = open(cx, Rc::new(t));
    vcx.update(|window, cx| {
        cx.set_global(TextRegistry {
            enabled: true,
            frame: Vec::new(),
        });
        hacivat_ui::frame::force_frame(window);
    });
    vcx.run_until_parked();
    let frame = vcx.read(|cx| cx.global::<TextRegistry>().frame.clone());
    let headed = |text: &str| {
        frame
            .iter()
            .find(|r| r.text.as_ref() == text && r.path.contains("#header"))
            .unwrap_or_else(|| panic!("{text} was drawn as a header: {frame:?}"))
            .clone()
    };
    let title = headed("Column");
    assert_eq!(title.source, TextSource::Fluent, "{title:?}");
    assert!(title.path.ends_with("#header-title"), "{title:?}");
    let row = headed("1");
    assert_eq!(row.source, TextSource::Catalog, "{row:?}");
    assert!(row.path.ends_with("#header"), "{row:?}");
    // ## fix round 1 (m6): for assistive technology it is the name column's header: a
    // `ColumnHeader` node named "Column" in the header row.
    let view = _view;
    vcx.update(|_, cx| view.update(cx, |v, cx| v.assume_a11y_active(true, cx)));
    vcx.update(|window, _| hacivat_ui::frame::force_frame(window));
    vcx.run_until_parked();
    let nodes = view.read_with(vcx, |v, _| v.a11y_nodes());
    let header = nodes
        .iter()
        .find(|r| r.is_header())
        .expect("the header row");
    let name_col = header
        .cells
        .iter()
        .find(|c| c.col == hacivat_ui_grid::ColId(0))
        .expect("the name column's header cell");
    assert_eq!(name_col.name.as_ref(), "Column");
    let node = name_col.node(header.index, true);
    assert_eq!(node.role(), gpui::accesskit::Role::ColumnHeader);
    assert_eq!(node.label(), Some("Column"));
}
