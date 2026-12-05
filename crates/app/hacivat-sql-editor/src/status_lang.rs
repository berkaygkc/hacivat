// ## m5-t01b-seams
//! The status bar's language segments (Task 41): resolve mode, reduction (R-M5-42) and
//! catalog freshness. Empty until Task 41: the status says nothing.
//!
//! ## m5-t41 (D-055, R-M5-16; design/m5-language surface 5)
//! What the status bar shows of a document's language service, decided here from the
//! service's [`LanguageStatus`] (Fluent ids only: the app renders them):
//! - **the mode** ("Playground" / "Script") is always shown for a SQL document, as a button that
//!   toggles the document's mode ([`SqlLanguageService::toggle_resolve_mode`]);
//! - **the reduction**: "Reduced mode" belongs to the editor's tier (the app's existing cell);
//!   "Reduced analysis" when only the service's large-file rule applies;
//! - **the catalog**: only while it is loading or after it failed (a read catalog says nothing).

use hacivat_ui_core::gpui_surface::App;
use hacivat_ui_editor::{CatalogFreshness, DocId, LanguageService as _, LanguageStatus, Reduction};
use sql_resolve::ResolveMode;

use crate::SqlLanguageService;

/// The mode segment's tooltip for each label (`hv-status-resolve-*`, FTL `## m5-t36-status`).
const MODE_TIPS: [(&str, &str); 2] = [
    (
        "hv-status-resolve-playground",
        "hv-status-resolve-playground-tip",
    ),
    ("hv-status-resolve-script", "hv-status-resolve-script-tip"),
];

/// The resolve-mode segment: its label and its tooltip, Fluent ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModeSegment {
    pub label: &'static str,
    pub tip: &'static str,
}

/// The catalog segment: shown only while the names are not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatalogSegment {
    /// The bound catalog has not published its first generation.
    Loading,
    /// The catalog went (its subscription closed, or it panicked).
    Failed,
}

/// What the status bar's language cells show for one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct LangSegments {
    pub mode: Option<ModeSegment>,
    /// "Reduced analysis": the service reduced only the analysis (the editor's tier is full).
    /// The tier's "Reduced mode" is the editor's own cell.
    pub reduced_analysis: bool,
    pub catalog: Option<CatalogSegment>,
}

/// The segments `status` asks for.
pub fn segments(status: LanguageStatus) -> LangSegments {
    let mode = status.mode.map(|label| ModeSegment {
        label,
        tip: MODE_TIPS
            .iter()
            .find(|(l, _)| *l == label)
            .map_or(label, |(_, tip)| tip),
    });
    let catalog = match status.catalog {
        CatalogFreshness::Loading => Some(CatalogSegment::Loading),
        CatalogFreshness::Failed => Some(CatalogSegment::Failed),
        CatalogFreshness::None | CatalogFreshness::Read { .. } => None,
    };
    LangSegments {
        mode,
        reduced_analysis: status.reduction == Reduction::ReducedAnalysis,
        catalog,
    }
}

/// The other resolve mode (what the toggle switches to).
pub fn other_mode(mode: ResolveMode) -> ResolveMode {
    match mode {
        ResolveMode::Playground => ResolveMode::Script,
        ResolveMode::Script => ResolveMode::Playground,
    }
}

impl SqlLanguageService {
    /// The status-bar toggle and `console.toggle_resolve_mode` (D-055): `doc` switches to the
    /// other mode, chosen for it alone (Settings' default no longer moves it), and its analysis
    /// is asked again at once. `None` (nothing changes) for a document that is not open.
    pub fn toggle_resolve_mode(&self, doc: DocId, cx: &mut App) -> Option<ResolveMode> {
        self.status(doc).mode?;
        let to = other_mode(self.resolve_mode(doc));
        self.set_resolve_mode(doc, Some(to), cx);
        Some(to)
    }

    /// The status bar's language segments for `doc` ([`segments`] of the service's status).
    pub fn lang_segments(&self, doc: DocId) -> LangSegments {
        segments(self.status(doc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(mode: Option<&'static str>, r: Reduction, c: CatalogFreshness) -> LanguageStatus {
        LanguageStatus {
            mode,
            reduction: r,
            catalog: c,
        }
    }

    #[test]
    fn each_mode_has_its_tip_and_a_read_catalog_says_nothing() {
        let s = segments(status(
            Some("hv-status-resolve-playground"),
            Reduction::Full,
            CatalogFreshness::Read { age_secs: 9 },
        ));
        assert_eq!(
            s,
            LangSegments {
                mode: Some(ModeSegment {
                    label: "hv-status-resolve-playground",
                    tip: "hv-status-resolve-playground-tip",
                }),
                reduced_analysis: false,
                catalog: None,
            }
        );
        let s = segments(status(
            Some("hv-status-resolve-script"),
            Reduction::ReducedAnalysis,
            CatalogFreshness::Loading,
        ));
        assert_eq!(s.mode.map(|m| m.tip), Some("hv-status-resolve-script-tip"));
        assert!(s.reduced_analysis);
        assert_eq!(s.catalog, Some(CatalogSegment::Loading));
        let s = segments(status(None, Reduction::Reduced, CatalogFreshness::Failed));
        assert_eq!(s.mode, None);
        assert!(
            !s.reduced_analysis,
            "the tier's Reduced mode is the editor's cell"
        );
        assert_eq!(s.catalog, Some(CatalogSegment::Failed));
        assert_eq!(segments(LanguageStatus::default()), LangSegments::default());
    }

    #[test]
    fn the_toggle_goes_to_the_other_mode() {
        assert_eq!(other_mode(ResolveMode::Playground), ResolveMode::Script);
        assert_eq!(other_mode(ResolveMode::Script), ResolveMode::Playground);
    }
}
