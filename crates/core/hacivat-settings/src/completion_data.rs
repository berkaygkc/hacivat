// ## m5-t01c-core
//! The `[completion]` section of the per-profile data file `<config>/profiles/<uuid>.toml`
//! (R-M5-11, A-19): the rule-based virtual foreign keys that JOIN completion's tier 3 reads
//! (Task 34). It is data with no editor UI in v1; nothing in it leaves the machine (D-057).
//!
//! Read and written only through [`crate::profile_data::ProfileDataDoc`], the file's single
//! writer: [`update`] (or [`save`]) changes this section and leaves every other byte of the file
//! (M4's `[metadata]` included) as it was; inside the section, keys whose data did not change
//! keep their bytes and comments. Keys a newer build wrote, in the section or in a rule, are kept
//! as read and written back unchanged, so no build drops another's data (M4's write-back rule,
//! R-W5-12).
//!
//! ```toml
//! [completion]
//! [[completion.vfk_rules]]
//! column = "(.*)_id"
//! target = "$1s.id"
//! ```

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::paths::LocalPaths;
use crate::profile_data::{ProfileDataDoc, ProfileDataError};

/// The section's name in the profile data file.
pub const SECTION: &str = "completion";

/// The `[completion]` section (default: no rules).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CompletionData {
    /// The rules in the order the user wrote them (Task 34 tries them in this order).
    #[serde(default)]
    pub vfk_rules: Vec<VfkRule>,
    /// Every other key, as read.
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

/// One rule-based virtual foreign key: a column whose name matches `column` (a pattern over the
/// whole column name) refers to `target` (`table.column`, where `$1`… are the pattern's groups).
/// Task 34 owns the pattern syntax and checks it; this crate stores the text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VfkRule {
    pub column: String,
    pub target: String,
    /// Every other key of the rule, as read.
    #[serde(flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

impl VfkRule {
    pub fn new(column: impl Into<String>, target: impl Into<String>) -> Self {
        VfkRule {
            column: column.into(),
            target: target.into(),
            extra: BTreeMap::new(),
        }
    }
}

/// The section of `uuid`'s file; the default when the file or the section is missing.
pub fn load(paths: &LocalPaths, uuid: &str) -> Result<CompletionData, ProfileDataError> {
    let doc = ProfileDataDoc::load(paths, uuid)?;
    Ok(doc.section(SECTION)?.unwrap_or_default())
}

// ## m5-t01c fix round 1 (M5)
/// Read-modify-write of the section under the profile file's writer lock (the way to change
/// it): `change` sees the section as the file holds it now, so a save made since this process
/// last read the file is never lost. A section this build cannot read is
/// [`ProfileDataError::InvalidSection`] and the file is left alone. Unchanged keys keep their
/// formatting and comments. `change` runs under the writer lock and must not save any profile
/// data itself (it would deadlock; `ProfileDataDoc::update_section`).
pub fn update<R>(
    paths: &LocalPaths,
    uuid: &str,
    change: impl FnOnce(&mut CompletionData) -> R,
) -> Result<R, ProfileDataError> {
    let mut doc = ProfileDataDoc::load(paths, uuid)?;
    doc.update_section(SECTION, change)
}

/// Replaces the section in `uuid`'s file with `data` (the file's other sections are untouched;
/// inside the section, unchanged keys keep their formatting). Prefer [`update`].
///
/// **Never save a default after a failed load:** when [`load`] answered
/// [`ProfileDataError::InvalidSection`] (or any error), the section on disk may be a newer
/// build's or the user's hand edit; saving `CompletionData::default()` in its place destroys it.
pub fn save(paths: &LocalPaths, uuid: &str, data: &CompletionData) -> Result<(), ProfileDataError> {
    let mut doc = ProfileDataDoc::load(paths, uuid)?;
    doc.save_section_keeping_layout(SECTION, data)
}
