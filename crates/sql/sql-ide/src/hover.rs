//! Hover (Task 35).
//!
//! **Stub (Task 1a):** always `None`.

use sql_sema::{Analysis, Cancelled, FileId};
use sql_text::{TextRange, TextSize};

use crate::Msg;

/// What the hover card shows: the range it is about, a title and body lines as messages.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HoverInfo {
    pub range: TextRange,
    pub title: Msg,
    pub lines: Vec<Msg>,
}

/// The hover at `at` in `file`.
pub fn hover(a: &Analysis, file: FileId, at: TextSize) -> Result<Option<HoverInfo>, Cancelled> {
    let _ = (a, file, at);
    Ok(None)
}
