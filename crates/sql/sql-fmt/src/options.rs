//! Formatter options (Task 30 fills the rest; D-060: format-on-save is off by default, a
//! setting of the app).

/// How keywords are cased (FMT-03; never locale casing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeywordCase {
    Upper,
    Lower,
    /// Leave keywords as written.
    Preserve,
}

/// The formatter's options.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FormatOptions {
    pub keyword_case: KeywordCase,
    pub indent: u8,
    pub max_width: u16,
}

impl Default for FormatOptions {
    fn default() -> Self {
        FormatOptions {
            keyword_case: KeywordCase::Upper,
            indent: 2,
            max_width: 100,
        }
    }
}
