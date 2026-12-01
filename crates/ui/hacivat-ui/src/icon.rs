//! Lucide icons at the two design sizes (DESIGN.md Components: 12 px inside chrome and
//! controls, 14 px by default). The files are bundled by `hacivat_ui_core::assets`.

use std::cell::RefCell;

use hacivat_ui_core::gpui_surface::{
    AnyElement, Div, Hsla, IntoElement, ParentElement, Styled, div, px, svg,
};
use hacivat_ui_core::theme::{Color, Theme};

use crate::popover::lazy;

/// Declares [`IconName`], its bundled paths and [`IconName::ALL`] from one list, so an icon
/// cannot be added to one of them and missed by another (## m3b-t01b-seams fix round 2, M1).
macro_rules! icon_names {
    ($($(#[$meta:meta])* $name:ident => $path:literal,)*) => {
        /// The icons the chrome widgets draw.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum IconName {
            $($(#[$meta])* $name,)*
        }

        impl IconName {
            /// Every icon, in declaration order (the app's test loads each one's asset).
            pub const ALL: &'static [IconName] = &[$(IconName::$name,)*];

            /// The bundled asset path.
            pub fn path(self) -> &'static str {
                match self {
                    $(IconName::$name => $path,)*
                }
            }
        }
    };
}

icon_names! {
    ArrowLeftRight => "icons/lucide/arrow-left-right.svg",
    Check => "icons/lucide/check.svg",
    ChevronDown => "icons/lucide/chevron-down.svg",
    ChevronRight => "icons/lucide/chevron-right.svg",
    ChevronsUpDown => "icons/lucide/chevrons-up-down.svg",
    CircleCheck => "icons/lucide/circle-check.svg",
    Ellipsis => "icons/lucide/ellipsis.svg",
    FileCode => "icons/lucide/file-code-2.svg",
    GitCommit => "icons/lucide/git-commit-horizontal.svg",
    Info => "icons/lucide/info.svg",
    Languages => "icons/lucide/languages.svg",
    LayoutPanelLeft => "icons/lucide/layout-panel-left.svg",
    Lock => "icons/lucide/lock.svg",
    Menu => "icons/lucide/menu.svg",
    Minus => "icons/lucide/minus.svg",
    Moon => "icons/lucide/moon.svg",
    Plus => "icons/lucide/plus.svg",
    Search => "icons/lucide/search.svg",
    Square => "icons/lucide/square.svg",
    Sun => "icons/lucide/sun.svg",
    TriangleAlert => "icons/lucide/triangle-alert.svg",
    X => "icons/lucide/x.svg",
    // M2a connections (Task 1).
    Database => "icons/lucide/database.svg",
    LockOpen => "icons/lucide/lock-open.svg",
    RotateCw => "icons/lucide/rotate-cw.svg",
    Copy => "icons/lucide/copy.svg",
    ClipboardPaste => "icons/lucide/clipboard-paste.svg",
    Plug => "icons/lucide/plug.svg",
    Unplug => "icons/lucide/unplug.svg",
    Pencil => "icons/lucide/pencil.svg",
    Trash2 => "icons/lucide/trash-2.svg",
    ExternalLink => "icons/lucide/external-link.svg",
    Route => "icons/lucide/route.svg",
    CircleAlert => "icons/lucide/circle-alert.svg",
    CircleX => "icons/lucide/circle-x.svg",
    FolderOpen => "icons/lucide/folder-open.svg",
    Undo2 => "icons/lucide/undo-2.svg",
    FileKey => "icons/lucide/file-key.svg",
    // ## m2b-t24-shots: the M2b connection icons (T19 M6, T20 M1c).
    FileUp => "icons/lucide/file-up.svg",
    KeyRound => "icons/lucide/key-round.svg",
    ArrowRight => "icons/lucide/arrow-right.svg",
    Fingerprint => "icons/lucide/fingerprint.svg",
    // ## m3a-t01b-seams: the M3a query icons (design/m3a-query/NOTES.md "Icons"; Tasks 27, 28,
    // 30 draw them).
    ScrollText => "icons/lucide/scroll-text.svg",
    SkipForward => "icons/lucide/skip-forward.svg",
    ArrowDownToLine => "icons/lucide/arrow-down-to-line.svg",
    Eraser => "icons/lucide/eraser.svg",
    ClipboardX => "icons/lucide/clipboard-x.svg",
    Ban => "icons/lucide/ban.svg",
    CopyCheck => "icons/lucide/copy-check.svg",
    // ## m3a-t30-results-view: a result tab (NOTES surface 9) and "more result sets" (surface 11);
    // both SVGs were already bundled.
    Table2 => "icons/lucide/table-2.svg",
    Layers => "icons/lucide/layers.svg",
    // ## m3b-t01b-seams (P-M3b-37): Run (Task 41), pinned tabs and history rows, Count rows,
    // filter rows, sort and frozen columns. `Search` and `ChevronsUpDown` are above.
    Play => "icons/lucide/play.svg",
    Pin => "icons/lucide/pin.svg",
    Sigma => "icons/lucide/sigma.svg",
    Filter => "icons/lucide/filter.svg",
    ArrowUpDown => "icons/lucide/arrow-up-down.svg",
    Snowflake => "icons/lucide/snowflake.svg",
    // ## m3b-t01b-seams (controller ruling RC-4): the M3b mocks' icons.
    History => "icons/lucide/history.svg",
    Timer => "icons/lucide/timer.svg",
    Hourglass => "icons/lucide/hourglass.svg",
    Users => "icons/lucide/users.svg",
    EyeOff => "icons/lucide/eye-off.svg",
    OctagonX => "icons/lucide/octagon-x.svg",
    Clock => "icons/lucide/clock.svg",
    // ## m3c-t31-multi (controller ruling 8): the M3c icons (Tasks 33 and 36 draw them).
    ArrowUp => "icons/lucide/arrow-up.svg",
    CaseSensitive => "icons/lucide/case-sensitive.svg",
    WholeWord => "icons/lucide/whole-word.svg",
    Regex => "icons/lucide/regex.svg",
    // ## m3c-t36: the descending sort arrow (the SVG ships since M2; the variant is new).
    // ## m3c-t33-find (named exception): also the find bar's next match (already bundled).
    ArrowDown => "icons/lucide/arrow-down.svg",
    // ## m3c-t38 (named exception; NOTES M3c icons "reuses shipped glyphs"): the view switch
    // and the record toggle (the SVGs ship since M2; the variants are new).
    TableProperties => "icons/lucide/table-properties.svg",
    AlignLeft => "icons/lucide/align-left.svg",
    PanelRight => "icons/lucide/panel-right.svg",
    // ## m4-t01b-seams: the M4 explorer's object kinds, the Built-in group, the DDL view's
    // source caption and Open in console, and Refresh (design/m4-explorer/NOTES.md "New
    // primitives"; Tasks 14, 24, 25 and 27 draw them). Six SVGs already ship (`cylinder`, `eye`,
    // `list-tree`, `shield-check`, `square-function`, `list-ordered`); nine are new.
    Cylinder => "icons/lucide/cylinder.svg",
    FolderTree => "icons/lucide/folder-tree.svg",
    Eye => "icons/lucide/eye.svg",
    Columns3 => "icons/lucide/columns-3.svg",
    Link => "icons/lucide/link.svg",
    ListTree => "icons/lucide/list-tree.svg",
    ShieldCheck => "icons/lucide/shield-check.svg",
    Zap => "icons/lucide/zap.svg",
    SquareFunction => "icons/lucide/square-function.svg",
    ListOrdered => "icons/lucide/list-ordered.svg",
    Type => "icons/lucide/type.svg",
    Library => "icons/lucide/library.svg",
    Server => "icons/lucide/server.svg",
    Terminal => "icons/lucide/terminal.svg",
    RefreshCw => "icons/lucide/refresh-cw.svg",
    // ## m4b-t01b-seams: the M4b script workspace (design/m4b-scripts/NOTES.md "New primitives",
    // "For the controller" 1): a library or folder row, a Markdown note, a dataless file and the
    // changed-on-disk notice (Tasks 13, 14, 17 draw them). `folder` and `file-text` are new
    // SVGs; `download` and `file-diff` already ship.
    Folder => "icons/lucide/folder.svg",
    FileText => "icons/lucide/file-text.svg",
    Download => "icons/lucide/download.svg",
    FileDiff => "icons/lucide/file-diff.svg",
    // ## xtb-t2-toolbar: the explorer toolbar's Locate and Collapse all (new SVGs).
    LocateFixed => "icons/lucide/locate-fixed.svg",
    ChevronsDownUp => "icons/lucide/chevrons-down-up.svg",
    // ## m5-t12a (named exception): the find bar's replace row (NOTES M5 surface 6).
    Replace => "icons/lucide/replace.svg",
    ReplaceAll => "icons/lucide/replace-all.svg",
    CaseUpper => "icons/lucide/case-upper.svg",
    // ## xtb-t4-marks; ## xtb-logos (R-EX-10); ## m4b-explorer-2 (PO ruling R-EX-11): the
    // engines' official marks as single-colour silhouettes (Simple Icons' CC0 redraws,
    // `icons/engines/NOTICE.md`): a connection row's kind icon and the connection dialog's
    // engine selector. Drawn by [`Icon`] as crisp glyphs in the brand's official colour
    // ([`IconName::engine_mark`]).
    EnginePostgres => "icons/engines/postgresql.svg",
    EngineMySql => "icons/engines/mysql.svg",
    EngineMariaDb => "icons/engines/mariadb.svg",
    EngineSqlite => "icons/engines/sqlite.svg",
    /// The Hacivat mark (`icons/hacivat/hv-mark.svg`).
    HvMark => "icons/hacivat/hv-mark.svg",
}

// ## m4b-explorer-2 (PO ruling R-EX-11)
/// The least contrast (WCAG) an engine mark keeps against the theme's `side` to sit on it
/// bare; under it the mark sits on the neutral tile ([`IconName::engine_mark`]).
pub const MARK_MIN_CONTRAST: f32 = 3.0;

impl IconName {
    /// An engine's official mark (PO ruling R-EX-11): its single-colour silhouette, tinted with
    /// the brand's own colour (Simple Icons' `hex` for the slug, `icons/engines/NOTICE.md`),
    /// never a theme ink; `None` for every other icon. The colour is the brand's, so the mark
    /// is not recoloured: where it keeps less than [`MARK_MIN_CONTRAST`] against the theme's
    /// `side` (MariaDB's and SQLite's dark blues in the dark theme) it sits on a small light
    /// neutral tile instead of being lightened.
    pub fn engine_mark(self) -> Option<Color> {
        Some(Color(match self {
            IconName::EnginePostgres => 0x4169_E1FF,
            IconName::EngineMySql => 0x4479_A1FF,
            IconName::EngineMariaDb => 0x0035_45FF,
            IconName::EngineSqlite => 0x003B_57FF,
            _ => return None,
        }))
    }
}

/// WCAG 2 contrast of two opaque colours (1 to 21).
pub fn contrast(a: Color, b: Color) -> f32 {
    fn luminance(c: Color) -> f32 {
        let [r, g, b, _] = c.0.to_be_bytes();
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Whether engine mark `brand` sits on the neutral tile against `side` (it keeps less than
/// [`MARK_MIN_CONTRAST`] there).
pub fn mark_needs_tile(brand: Color, side: Color) -> bool {
    contrast(brand, side) < MARK_MIN_CONTRAST
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IconSize {
    /// 12 px: inside chrome and controls.
    Chrome,
    /// 16 px: the title-bar brand mark.
    Brand,
    // ## m4b-explorer-2 (R-EX-11, R-EX-12)
    /// 16 px: an engine mark on a connection row, an explorer toolbar glyph.
    Large,
    /// 14 px.
    #[default]
    Default,
}

impl IconSize {
    pub fn px(self) -> f32 {
        match self {
            IconSize::Chrome => 12.0,
            IconSize::Brand | IconSize::Large => 16.0,
            IconSize::Default => 14.0,
        }
    }
}

/// A Lucide icon. Its colour is `text_2` unless set (icons carry meaning only when coloured).
#[derive(Debug, Clone, Copy)]
pub struct Icon {
    name: IconName,
    size: IconSize,
    color: Option<Hsla>,
}

impl Icon {
    pub fn new(name: IconName) -> Self {
        Self {
            name,
            size: IconSize::Default,
            color: None,
        }
    }

    pub fn size(mut self, size: IconSize) -> Self {
        self.size = size;
        self
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    // ## demofix-1 (PO demo F3)
    /// The glyph leading a line of text whose line box is `line_height` px tall (an inline
    /// notice, an error line): its own square of whole pixels, pushed down by the whole pixels
    /// ([`lead_pad`]) that centre it on the text's first line. Whole-pixel offsets keep the
    /// glyph's box on the pixel grid the text is on, so GPUI's snap never moves it by a
    /// different amount than its row.
    pub fn leading(self, line_height: f32) -> Div {
        div()
            .flex_none()
            .pt(px(lead_pad(self.size, line_height)))
            .child(self)
    }
}

// ## demofix-1 (PO demo F3)
/// The whole-pixel top pad that centres a `size` glyph on a first line `line_height` px tall.
pub fn lead_pad(size: IconSize, line_height: f32) -> f32 {
    ((line_height - size.px()) / 2.0).max(0.0).round()
}

/// One icon a widget drew (recorded between [`icon_record`] and [`icon_take`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawnIcon {
    pub name: IconName,
    pub color: Hsla,
    pub size_px: f32,
    // ## xtb-fr2; ## m4b-explorer-2 (R-EX-11): an engine mark (drawn in its brand colour,
    // `color`), and whether it sat on the neutral tile.
    pub mark: bool,
    pub tile: bool,
}

thread_local! {
    static DRAWN: RefCell<Option<Vec<DrawnIcon>>> = const { RefCell::new(None) };
}

/// Starts (or restarts) recording every icon drawn on this thread. GPUI's test platform does
/// not rasterize SVGs, so tests assert on what the widgets asked for: the glyph and its ink.
pub fn icon_record() {
    DRAWN.with(|d| *d.borrow_mut() = Some(Vec::new()));
}

/// Stops recording and returns the icons drawn since [`icon_record`], in drawing order.
pub fn icon_take() -> Vec<DrawnIcon> {
    DRAWN.with(|d| d.borrow_mut().take().unwrap_or_default())
}

fn icon_note(icon: DrawnIcon) {
    DRAWN.with(|d| {
        if let Some(log) = d.borrow_mut().as_mut() {
            log.push(icon);
        }
    });
}

impl IntoElement for Icon {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        lazy(move |_, cx| {
            let color = self
                .color
                .unwrap_or_else(|| Theme::get(cx).tokens.colors.text_2.to_hsla());
            // ## m4b-explorer-2 (R-EX-11): an engine mark is a glyph like any other, drawn at
            // its exact pixel size (crisp, never a scaled bitmap), in its brand's colour; on the
            // neutral tile where that colour is too faint on the theme's `side`.
            let brand = self.name.engine_mark();
            let color = brand.map_or(color, Color::to_hsla);
            let tile = brand.is_some_and(|b| mark_needs_tile(b, Theme::get(cx).tokens.colors.side));
            icon_note(DrawnIcon {
                name: self.name,
                color,
                size_px: self.size.px(),
                mark: brand.is_some(),
                tile,
            });
            if tile {
                // The tile is ours: a light neutral square (3 px radius) around the unmodified
                // mark, 1 px in from its edges.
                let size = self.size.px();
                return div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .size(px(size))
                    .rounded(px(3.0))
                    .bg(hacivat_ui_core::theme::LIGHT.colors.panel.to_hsla())
                    .child(
                        svg()
                            .path(self.name.path())
                            .size(px(size - 2.0))
                            .flex_none()
                            .text_color(color),
                    )
                    .into_any_element();
            }
            svg()
                .path(self.name.path())
                .size(px(self.size.px()))
                .flex_none()
                .text_color(color)
                .into_any_element()
        })
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hacivat_ui_core::assets::BundledAssets;
    use hacivat_ui_core::gpui_surface::AssetSource;

    const ALL: [IconName; 52] = [
        IconName::ArrowLeftRight,
        IconName::Check,
        IconName::ChevronDown,
        IconName::ChevronRight,
        IconName::ChevronsUpDown,
        IconName::CircleCheck,
        IconName::Ellipsis,
        IconName::FileCode,
        IconName::GitCommit,
        IconName::Info,
        IconName::Languages,
        IconName::LayoutPanelLeft,
        IconName::Lock,
        IconName::Menu,
        IconName::Minus,
        IconName::Moon,
        IconName::Plus,
        IconName::Search,
        IconName::Square,
        IconName::Sun,
        IconName::TriangleAlert,
        IconName::X,
        IconName::Database,
        IconName::LockOpen,
        IconName::RotateCw,
        IconName::Copy,
        IconName::ClipboardPaste,
        IconName::Plug,
        IconName::Unplug,
        IconName::Pencil,
        IconName::Trash2,
        IconName::ExternalLink,
        IconName::Route,
        IconName::CircleAlert,
        IconName::CircleX,
        IconName::FolderOpen,
        IconName::Undo2,
        IconName::FileKey,
        // ## m2b-t24-shots
        IconName::FileUp,
        IconName::KeyRound,
        IconName::ArrowRight,
        IconName::Fingerprint,
        // ## m3a-t01b-seams
        IconName::ScrollText,
        IconName::SkipForward,
        IconName::ArrowDownToLine,
        IconName::Eraser,
        IconName::ClipboardX,
        IconName::Ban,
        IconName::CopyCheck,
        IconName::HvMark,
        // ## m3a-t30-results-view
        IconName::Table2,
        IconName::Layers,
    ];

    #[test]
    fn every_icon_is_a_bundled_asset() {
        for name in ALL {
            assert!(
                BundledAssets.load(name.path()).unwrap().is_some(),
                "{name:?} -> {}",
                name.path()
            );
        }
    }

    #[test]
    fn sizes_are_the_design_sizes() {
        assert_eq!(IconSize::Chrome.px(), 12.0);
        assert_eq!(IconSize::Default.px(), 14.0);
    }

    // ## demofix-1 (PO demo F3)
    #[test]
    fn a_leading_glyph_sits_on_whole_pixels_centred_on_the_first_line() {
        // body-sm (12.5 px, 16.88 px lines): the 14 px notice glyph 1 px down.
        assert_eq!(lead_pad(IconSize::Default, 16.88), 1.0);
        // caption (12 px, 16.2 px lines): the 12 px hint glyph 2 px down, as hint rows had it.
        assert_eq!(lead_pad(IconSize::Chrome, 16.2), 2.0);
        assert_eq!(lead_pad(IconSize::Brand, 12.0), 0.0, "never above the line");
        for (size, line) in [(IconSize::Default, 17.55), (IconSize::Chrome, 18.23)] {
            let pad = lead_pad(size, line);
            assert_eq!(pad, pad.round(), "{pad}");
        }
    }

    // ## m3b-t01b-seams (controller ruling RC-4)
    /// `IconName::ALL` comes from the same list as the enum (`icon_names!`): every variant once,
    /// in declaration order, so the app's asset test covers every icon.
    #[test]
    fn all_lists_every_icon_in_declaration_order() {
        for (i, n) in IconName::ALL.iter().enumerate() {
            assert_eq!(*n as usize, i, "{n:?}");
        }
        // ## m3c-t31-multi (named exception): four more (controller ruling 8).
        // ## m3c-t36 (named exception): and `ArrowDown`, the descending sort arrow.
        // ## m3c-t33-find (named exception): the find bar uses the same `ArrowDown` (one variant).
        // ## m3c-t38 (named exception): the view switch's two and the record toggle's.
        // ## m4-t01b-seams (named exception): the fifteen M4 icons.
        // ## m4b-t01b-seams (named exception): the four M4b icons.
        // ## xtb-t2-toolbar (named exception): the explorer toolbar's two.
        // ## xtb-t4-marks (named exception): the four engine marks.
        // ## m5-t12a (named exception): the replace row's three.
        assert_eq!(IconName::ALL.len(), 101);
    }

    // ## m4b-explorer-2 (R-EX-11)
    /// The four engine icons, and no other, are engine marks: each bundled under
    /// `icons/engines/`, single colour (its file's one `fill` is the brand colour it is tinted
    /// with).
    #[test]
    fn the_engine_icons_are_single_colour_marks_in_their_brand_colour() {
        let marks: Vec<IconName> = IconName::ALL
            .iter()
            .copied()
            .filter(|n| n.engine_mark().is_some())
            .collect();
        assert_eq!(
            marks,
            [
                IconName::EnginePostgres,
                IconName::EngineMySql,
                IconName::EngineMariaDb,
                IconName::EngineSqlite
            ]
        );
        for n in &marks {
            assert!(n.path().starts_with("icons/engines/"), "{n:?}");
            let svg = BundledAssets.load(n.path()).unwrap().unwrap();
            let text = std::str::from_utf8(&svg).unwrap();
            let [r, g, b, _] = n.engine_mark().unwrap().0.to_be_bytes();
            let fill = format!("fill=\"#{r:02X}{g:02X}{b:02X}\"");
            assert_eq!(text.matches("fill=").count(), 1, "{n:?}: one colour");
            assert!(text.contains(&fill), "{n:?}: {fill}");
        }
    }

    /// R-EX-11: a mark keeping 3:1 against `side` sits on it bare, else on the tile.
    /// PostgreSQL's and MySQL's blues clear 3:1 on the dark `side`, MariaDB's and SQLite's dark
    /// blues do not; every mark clears it on the light `side`.
    #[test]
    fn a_mark_sits_on_the_tile_only_where_it_is_too_faint() {
        use hacivat_ui_core::theme::{DARK, LIGHT};
        let tiled = |side: Color| -> Vec<IconName> {
            IconName::ALL
                .iter()
                .copied()
                .filter(|n| n.engine_mark().is_some_and(|b| mark_needs_tile(b, side)))
                .collect()
        };
        assert_eq!(
            tiled(DARK.colors.side),
            [IconName::EngineMariaDb, IconName::EngineSqlite]
        );
        assert!(tiled(LIGHT.colors.side).is_empty());
        for n in [IconName::EngineMariaDb, IconName::EngineSqlite] {
            let on_tile = contrast(n.engine_mark().unwrap(), LIGHT.colors.panel);
            assert!(on_tile >= 4.5, "{n:?} on the tile: {on_tile:.2}");
        }
        assert!((contrast(Color(0x0000_00FF), Color(0xFFFF_FFFF)) - 21.0).abs() < 1e-3);
    }
}
