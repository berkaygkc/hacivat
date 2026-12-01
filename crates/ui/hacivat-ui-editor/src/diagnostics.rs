// ## m5-t01b-seams
//! Diagnostics (UI-EDIT-18 editor half): the generic diagnostic the service pushes and the
//! editor draws (squiggles, the gutter column, scrollbar marks; R-M5-41: each severity has its
//! hue and always a distinct shape too). No language concept: the message and code arrive
//! rendered.
//!
//! Task 1b: types only. Task 8 owns the field (`DiagnosticsField`, content anchors, the typing
//! deferral of R-M5-13) and its drawing; Task 39 wires the real service.

use std::ops::Range;

use hacivat_ui_core::gpui_surface::SharedString;
use smallvec::SmallVec;

/// How bad a diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    /// Hints draw no gutter glyph and no scrollbar mark.
    Hint,
    Info,
    Warning,
    Error,
}

/// Who found a diagnostic. The field replaces one source's set per push, so sources never
/// clear each other's marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DiagSource {
    /// The parser (syntax).
    Parse,
    /// Name resolution and other meaning checks.
    Semantic,
    /// The safety classifier.
    Safety,
    /// Lint rules.
    Lint,
    /// The server, after a run.
    Execution,
}

impl DiagSource {
    /// How many sources there are (the field keeps one set per source, indexed by
    /// `source as usize`).
    pub const COUNT: usize = 5;

    // ## m5-t01b fix round 1 (M5)
    /// Every source, in index order: `ALL[i] as usize == i` (`seams_m5` ties it to the variants).
    pub const ALL: [DiagSource; DiagSource::COUNT] = [
        DiagSource::Parse,
        DiagSource::Semantic,
        DiagSource::Safety,
        DiagSource::Lint,
        DiagSource::Execution,
    ];
}

/// A fix the service can apply (`LanguageService::apply_fix`); opaque to the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FixId(pub u64);

/// One diagnostic, as the service pushes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorDiagnostic {
    /// Bytes of the version it was computed for.
    pub range: Range<usize>,
    pub severity: Severity,
    pub source: DiagSource,
    /// Rendered by the service (machine text goes through Fluent in the app, spec §3.4).
    pub message: SharedString,
    /// A rule or error code, shown verbatim.
    pub code: Option<SharedString>,
    /// The fixes offered (only verified, safe ones are applied in one click).
    pub fixes: SmallVec<[FixId; 1]>,
    /// The text changed under it since it was found (an execution error edited since it ran):
    /// drawn dimmed.
    pub stale: bool,
}
