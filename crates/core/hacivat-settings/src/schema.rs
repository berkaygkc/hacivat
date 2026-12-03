//! The `settings.toml` data model (`version = 1`).
//!
//! TOML keys: `version`, `ui.language`, `ui.regional_format`, `ui.time_zone`, `ui.theme`,
//! `ui.text_rendering`, `keymap.preset`; since M3a (Task 1b, R-M3-44) `editor.tab_size`,
//! `editor.insert_spaces`, `editor.copy_line_without_selection`, `editor.caret_blink`; since M3b
//! (Task 1c, P-M3b-9) `exec.confirm_unsafe_where`, `exec.error_policy_ask`,
//! `results.max_value_bytes`, `history.enabled`, `grid.raw_display`; since M4 (Task 1c)
//! `metadata.refresh_after_ddl`, `metadata.validate_interval_min`,
//! `metadata.cache_mb_per_profile`, `metadata.cache_mb_total`; since M5 (Task 1c)
//! `editor.soft_wrap`, `editor.resolve_mode.{console,file}`, the `[completion]` keys (with
//! `completion.qualify.{database,schema,table}`), the `[format]` keys and `lint.rules.<rule id>`;
//! since M5 Task 42 `completion.suggest_scope`, `completion.custom_aliases` and
//! `lint.missing_group_by_on_sqlite`.
//! Values: `"system"`,
//! `"dark"`, `"light"`, `"crisp"`, `"standard"`, `"hacivat"`, `"datagrip"`, or a BCP-47 tag or IANA zone. Reading and writing
//! (with per-key validation) land in Task 7.

/// The current settings format version.
pub const SETTINGS_VERSION: u32 = 1;

/// The whole settings file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Settings {
    pub version: u32,
    pub ui: UiSettings,
    pub keymap: KeymapSettings,
    /// `[editor]` (## m3a-t01b-seams; its Settings-UI rows are M3b, R-M3-44).
    pub editor: EditorSettings,
    // ## m3b-t01c-core-seams (P-M3b-9): hand-loaded like `[editor]`; Settings-UI rows in
    // Task 42.
    /// `[exec]`.
    pub exec: ExecSettings,
    /// `[results]`.
    pub results: ResultsSettings,
    /// `[history]`.
    pub history: HistorySettings,
    /// `[grid]`.
    pub grid: GridSettings,
    // ## m4-t01c-core: hand-loaded like `[exec]`; Settings-UI rows in Task 27.
    /// `[metadata]`.
    pub metadata: MetadataSettings,
    // ## m5-t01c-core: hand-loaded like `[metadata]`; Settings-UI rows in Task 42.
    /// `[completion]`.
    pub completion: CompletionSettings,
    /// `[format]`.
    pub format: FormatSettings,
    /// `[lint]`.
    pub lint: LintSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            ui: UiSettings::default(),
            keymap: KeymapSettings::default(),
            editor: EditorSettings::default(),
            // ## m3b-t01c-core-seams
            exec: ExecSettings::default(),
            results: ResultsSettings::default(),
            history: HistorySettings::default(),
            grid: GridSettings::default(),
            // ## m4-t01c-core
            metadata: MetadataSettings::default(),
            // ## m5-t01c-core
            completion: CompletionSettings::default(),
            format: FormatSettings::default(),
            lint: LintSettings::default(),
        }
    }
}

/// The `[ui]` table.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct UiSettings {
    /// `ui.language`: the UI language.
    pub language: LanguagePref,
    /// `ui.regional_format`: the locale for numbers, dates and times (list conjunctions follow
    /// the UI language, m2b-t22-live ruling).
    pub regional_format: LanguagePref,
    /// `ui.time_zone`.
    pub time_zone: TimeZonePref,
    /// `ui.theme`.
    pub theme: ThemePref,
    /// `ui.text_rendering` (applies after restart, R11).
    pub text_rendering: TextRenderingPref,
}

/// `"system"` or a BCP-47 tag such as `"tr"` or `"en-GB"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum LanguagePref {
    #[default]
    System,
    Tag(String),
}

/// `"system"` or an IANA zone such as `"Europe/Istanbul"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum TimeZonePref {
    #[default]
    System,
    Iana(String),
}

/// `"dark"`, `"light"` or `"system"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ThemePref {
    #[default]
    Dark,
    Light,
    System,
}

/// `"crisp"` or `"standard"` (L12).
///
/// ## m4b-demofix-4 (R-DF-5): `"standard"` is the default (PO decision 2026-11-28). A file
/// without the key (every install that never chose) now runs Standard; the key is written
/// only when it differs from the default, so a stored `"crisp"` is always a choice and stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextRenderingPref {
    Crisp,
    #[default]
    Standard,
}

/// The `[keymap]` table.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct KeymapSettings {
    /// `keymap.preset`.
    pub preset: KeymapPreset,
}

/// `"hacivat"` or `"datagrip"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum KeymapPreset {
    #[default]
    Hacivat,
    Datagrip,
}

// ## m3a-t01b-seams

/// The `[editor]` table (R-M3-44): read by the console editor (Task 32); edited by hand in
/// M3a, its Settings-UI rows are M3b.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EditorSettings {
    /// `editor.tab_size`: columns per tab stop, 1 to 16 (default 4).
    pub tab_size: TabSize,
    /// `editor.insert_spaces`: Tab inserts spaces (default `true`).
    pub insert_spaces: bool,
    /// `editor.copy_line_without_selection`: Copy and Cut take the caret's line when nothing
    /// is selected (default `true`).
    pub copy_line_without_selection: bool,
    /// `editor.caret_blink`.
    pub caret_blink: CaretBlinkPref,
    // ## m3c-t33-find (named exception): the find bar's remembered Turkish-tolerant toggle.
    /// `editor.find_turkish_tolerant`: `"auto"` (on when the UI language or the regional
    /// format is Turkish, D-074), or the user's last choice in the find bar.
    pub find_turkish_tolerant: FindTolerancePref,
    // ## m5-t01c-core
    /// `editor.soft_wrap`: long lines wrap at the window edge (D-071; default `false`; off in
    /// large-file tier 1 and above whatever this says, R-M5-16).
    pub soft_wrap: bool,
    /// `editor.resolve_mode.{console,file}`: how a new document resolves names (D-055).
    pub resolve_mode: ResolveModeSettings,
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            tab_size: TabSize::default(),
            insert_spaces: true,
            copy_line_without_selection: true,
            caret_blink: CaretBlinkPref::default(),
            // ## m3c-t33-find
            find_turkish_tolerant: FindTolerancePref::default(),
            // ## m5-t01c-core
            soft_wrap: false,
            resolve_mode: ResolveModeSettings::default(),
        }
    }
}

/// A tab size, 1 to 16 columns (default 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabSize(u8);

impl TabSize {
    pub const MIN: u8 = 1;
    pub const MAX: u8 = 16;

    /// `n` when it is 1 to 16.
    pub fn new(n: u8) -> Option<Self> {
        (Self::MIN..=Self::MAX).contains(&n).then_some(Self(n))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

impl Default for TabSize {
    fn default() -> Self {
        Self(4)
    }
}

/// `"system"` (the platform's blink; static under reduced motion) or `"off"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CaretBlinkPref {
    #[default]
    System,
    Off,
}

// ## m3c-t33-find
/// `"auto"`, `"on"` or `"off"`: the find bar's Turkish-tolerant toggle (D-074, R-M3-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FindTolerancePref {
    /// On when the UI language or the regional format is Turkish.
    #[default]
    Auto,
    On,
    Off,
}

// ## m3b-t01c-core-seams (P-M3b-9)

/// The `[exec]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExecSettings {
    /// `exec.confirm_unsafe_where`: off production, a `DmlUnsafe` statement asks first
    /// (R-M3-55; default `true`, PO question Q1).
    pub confirm_unsafe_where: bool,
    /// `exec.error_policy_ask`: a multi-unit run asks after a failure (R-M3-61; default
    /// `true`); `false` stops at the first failure.
    pub error_policy_ask: bool,
}

impl Default for ExecSettings {
    fn default() -> Self {
        Self {
            confirm_unsafe_where: true,
            error_policy_ask: true,
        }
    }
}

/// The most bytes a console keeps of one value (`results.max_value_bytes`, R-M3-82): 64 KiB
/// to 64 MiB, default 1 MiB. A value outside the range is clamped to it, with a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ValueLimit(u32);

impl ValueLimit {
    pub const MIN: u32 = 64 << 10;
    pub const MAX: u32 = 64 << 20;
    pub const DEFAULT: u32 = 1 << 20;

    /// `n` when it is in range.
    pub fn new(n: u32) -> Option<Self> {
        (Self::MIN..=Self::MAX).contains(&n).then_some(Self(n))
    }

    /// `n` clamped to the range.
    pub fn clamped(n: i64) -> Self {
        Self(n.clamp(i64::from(Self::MIN), i64::from(Self::MAX)) as u32)
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

impl Default for ValueLimit {
    fn default() -> Self {
        Self(Self::DEFAULT)
    }
}

/// The `[results]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ResultsSettings {
    /// `results.max_value_bytes`: the console's cell cap (`FetchPolicy::cell_cap`).
    pub max_value_bytes: ValueLimit,
}

/// The `[history]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HistorySettings {
    /// `history.enabled`: statements go to the query history (D-061; default `true`).
    pub enabled: bool,
}

impl Default for HistorySettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// The `[grid]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct GridSettings {
    /// `grid.raw_display`: numbers as the server sent them (default `false`: L3's formatted
    /// numbers).
    pub raw_display: bool,
}

// ## m4-t01c-core

/// `metadata.refresh_after_ddl` (HV-INTRO-12): what happens after a script the user runs
/// changed the catalog. `"always"` (default, R-M4-20 / PO-Q6), `"ask"` or `"never"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RefreshAfterDdl {
    #[default]
    Always,
    Ask,
    Never,
}

/// `metadata.validate_interval_min` (HV-INTRO-15): the background check of loaded namespaces.
/// `"auto"` (default, R-M4-20: every 10 minutes for profiles tagged `local` or `dev`, off
/// otherwise), or a TOML integer `0` (off), `5`, `10` or `30` minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ValidateInterval {
    #[default]
    Auto,
    Off,
    Minutes(ValidateMinutes),
}

/// The intervals the setting offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValidateMinutes {
    Five,
    Ten,
    Thirty,
}

impl ValidateMinutes {
    pub fn get(self) -> u32 {
        match self {
            Self::Five => 5,
            Self::Ten => 10,
            Self::Thirty => 30,
        }
    }
}

impl ValidateInterval {
    /// The interval for `n` minutes: `0` is off; `5`, `10`, `30`; anything else is `None`.
    pub fn from_minutes(n: i64) -> Option<Self> {
        match n {
            0 => Some(Self::Off),
            5 => Some(Self::Minutes(ValidateMinutes::Five)),
            10 => Some(Self::Minutes(ValidateMinutes::Ten)),
            30 => Some(Self::Minutes(ValidateMinutes::Thirty)),
            _ => None,
        }
    }
}

/// A cache size in MiB (`metadata.cache_mb_per_profile`, `metadata.cache_mb_total`): a TOML
/// integer from 1 to 1,048,576 (1 TiB).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CacheMb(u32);

impl CacheMb {
    pub const MIN: u32 = 1;
    pub const MAX: u32 = 1 << 20;

    /// `n` MiB when it is in range.
    pub fn new(n: u32) -> Option<Self> {
        (Self::MIN..=Self::MAX).contains(&n).then_some(Self(n))
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

/// The `[metadata]` table (R-M4-20, R-M4-25).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MetadataSettings {
    /// `metadata.refresh_after_ddl`.
    pub refresh_after_ddl: RefreshAfterDdl,
    /// `metadata.validate_interval_min`.
    pub validate_interval_min: ValidateInterval,
    /// `metadata.cache_mb_per_profile` (default 512).
    pub cache_mb_per_profile: CacheMb,
    /// `metadata.cache_mb_total` (default 4096).
    pub cache_mb_total: CacheMb,
}

/// The per-profile default (512 MiB). `metadata.cache_mb_total` has its own (4096 MiB): its
/// readers and writers pass that one explicitly.
impl Default for CacheMb {
    fn default() -> Self {
        Self(MetadataSettings::DEFAULT_CACHE_MB_PER_PROFILE)
    }
}

impl MetadataSettings {
    pub const DEFAULT_CACHE_MB_PER_PROFILE: u32 = 512;
    pub const DEFAULT_CACHE_MB_TOTAL: u32 = 4096;
}

impl Default for MetadataSettings {
    fn default() -> Self {
        Self {
            refresh_after_ddl: RefreshAfterDdl::default(),
            validate_interval_min: ValidateInterval::default(),
            cache_mb_per_profile: CacheMb(Self::DEFAULT_CACHE_MB_PER_PROFILE),
            cache_mb_total: CacheMb(Self::DEFAULT_CACHE_MB_TOTAL),
        }
    }
}

// ## m5-t01c-core

/// `editor.resolve_mode.*` (D-055): `"playground"` resolves every statement against the
/// session alone; `"script"` also folds the effects of the statements above it in the file
/// (`sql_resolve::ResolveMode`; the status-bar button toggles it per document, Task 41).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolveModeSetting {
    Playground,
    Script,
}

/// The `[editor.resolve_mode]` table: the mode a new document starts in, by its origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResolveModeSettings {
    /// `editor.resolve_mode.console` (default `"playground"`).
    pub console: ResolveModeSetting,
    /// `editor.resolve_mode.file` (default `"script"`).
    pub file: ResolveModeSetting,
}

impl Default for ResolveModeSettings {
    fn default() -> Self {
        Self {
            console: ResolveModeSetting::Playground,
            file: ResolveModeSetting::Script,
        }
    }
}

/// `completion.aliases` (R-M5-24; `alg/12` SQL-COMPL-03 modes): a relation completed in
/// `FROM`/`JOIN` gets no alias (`"off"`), a plain one (`"plain"`, default: `customers c`) or one
/// with `AS` (`"with_as"`). A JOIN item for a relation already in scope always carries one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AliasMode {
    Off,
    #[default]
    Plain,
    WithAs,
}

/// `completion.qualify.*` (SQL-COMPL-04): when an inserted name carries its qualifier:
/// `"always"`, `"on_collisions"` (default: only when the bare name would resolve to another
/// object) or `"never"` (a name that would resolve elsewhere bare is still qualified: an
/// insertion never runs differently from what was picked).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum QualifyPolicy {
    Always,
    #[default]
    OnCollisions,
    Never,
}

/// The `[completion.qualify]` table: one policy per level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct QualifySettings {
    /// `completion.qualify.database`.
    pub database: QualifyPolicy,
    /// `completion.qualify.schema`.
    pub schema: QualifyPolicy,
    /// `completion.qualify.table` (a column qualified by its table or alias).
    pub table: QualifyPolicy,
}

/// `completion.keyword_case`: keywords inserted as the user typed the prefix (`"as_typed"`,
/// default), `"upper"` or `"lower"` (ASCII only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CompletionKeywordCase {
    #[default]
    AsTyped,
    Upper,
    Lower,
}

/// `completion.join_operand_order` (D-056): `ON existing.col = new.col` (`"existing_first"`,
/// default) or `ON new.col = existing.col` (`"new_first"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum JoinOperandOrder {
    #[default]
    ExistingFirst,
    NewFirst,
}

// ## m5-t42 (named exception: the append-only key list, ADR 0010 `## m5-t33b` carry, R-M5-55)

/// `completion.suggest_scope` (SQL-COMPL-04 step 2's "suggestion scope"): an unqualified
/// relation position lists the relations of the search path (`"search_path"`, default) or of
/// every schema the catalog lists (`"all_schemas"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SuggestScope {
    #[default]
    SearchPath,
    AllSchemas,
}

/// A `completion.custom_aliases` key: the relation's name as the catalog spells it, `name` or
/// `schema.name` (`alg/12` SQL-COMPL-03 step 1). 1 to [`AliasTable::MAX_BYTES`] bytes, no
/// control or format character, no `=` or `,` (the Settings field's separators), no blank at
/// either end, no empty dotted part.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AliasTable(String);

impl AliasTable {
    pub const MAX_BYTES: usize = 128;

    /// `text` when it is a valid key.
    ///
    /// ## m5-t42 fix round 1 (M6): no format character (Unicode `Cf`: bidi controls such as
    /// U+202E, zero-width joiners), which would make the key read differently from what it
    /// matches, and no empty dotted part (`.`, `.a`, `a..b`, `a.`).
    pub fn new(text: &str) -> Option<Self> {
        let ok = !text.is_empty()
            && text.len() <= Self::MAX_BYTES
            && text.trim() == text
            && !text.chars().any(|c| {
                c.is_control() || is_format_char(c) || is_invisible_char(c) || c == '=' || c == ','
            })
            && text.split('.').all(|part| !part.is_empty());
        ok.then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// ## m5-t42 fix round 1 (M6)
/// Whether `c` is a Unicode format character (General Category `Cf`, Unicode 15.1): soft
/// hyphen, bidi embeddings, overrides and isolates, zero-width characters, the BOM, tags. The
/// crate has no Unicode-category table, so the ranges are listed here.
pub fn is_format_char(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

// ## m5-t42 fix round 2 (M9)
/// Whether `c` is one of the default-ignorable characters outside `Cf` that draw nothing
/// (U+034F combining grapheme joiner, the variation selectors U+FE00–FE0F, the Hangul fillers
/// U+115F, U+1160, U+3164, U+FFA0, and U+2800 braille blank): a name holding one reads like
/// one without it.
pub fn is_invisible_char(c: char) -> bool {
    matches!(
        u32::from(c),
        0x034F | 0xFE00..=0xFE0F | 0x115F | 0x1160 | 0x3164 | 0xFFA0 | 0x2800
    )
}

/// A `completion.custom_aliases` value: one bare word, 1 to [`AliasWord::MAX_BYTES`] bytes, a
/// letter or `_` first, then letters, digits, `_` or `$`. Whether the dialect reads it as one
/// word (and whether it is a keyword or taken) is checked again where it is inserted
/// (`sql_ide::completion::alias`): a word that fails there is not used.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AliasWord(String);

impl AliasWord {
    pub const MAX_BYTES: usize = 64;

    /// `text` when it is a valid alias. ## m5-t42 fix round 2 (M9): never an invisible letter
    /// (the Hangul fillers are letters to Unicode).
    pub fn new(text: &str) -> Option<Self> {
        let mut chars = text.chars();
        let first = chars.next()?;
        let ok = text.len() <= Self::MAX_BYTES
            && (first.is_alphabetic() || first == '_')
            && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
            && !text.chars().any(is_invisible_char);
        ok.then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `completion.custom_aliases`: the user's own aliases (`customers = "cu"`), at most
/// [`CustomAliases::MAX_ENTRIES`], each key once. In the file an inline table
/// (`custom_aliases = { customers = "cu", "sales.orders" = "so" }`) or a `[completion.custom_aliases]`
/// table; an entry this build cannot read is left out with a diagnostic and stays in the file
/// until the user changes the setting.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CustomAliases(std::collections::BTreeMap<AliasTable, AliasWord>);

/// Why the Settings field's text is not a list of aliases ([`CustomAliases::parse`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomAliasError {
    /// The pair (as typed, trimmed) is not `table = alias`, or one side is not valid.
    Pair(String),
    /// More than [`CustomAliases::MAX_ENTRIES`] pairs.
    TooMany,
}

impl CustomAliases {
    pub const MAX_ENTRIES: usize = 200;

    /// Adds (or replaces) `table`'s alias; `false` (nothing added) when the table is full.
    pub fn insert(&mut self, table: AliasTable, alias: AliasWord) -> bool {
        if self.0.len() >= Self::MAX_ENTRIES && !self.0.contains_key(&table) {
            return false;
        }
        self.0.insert(table, alias);
        true
    }

    /// The alias of exactly `table` (`name` or `schema.name`).
    pub fn get(&self, table: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k.as_str() == table)
            .map(|(_, a)| a.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, a)| (k.as_str(), a.as_str()))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The Settings field's text: `table = alias` pairs separated by commas (blanks around
    /// either side and empty pairs ignored). A later pair for the same table wins.
    pub fn parse(text: &str) -> Result<Self, CustomAliasError> {
        let mut out = CustomAliases::default();
        for pair in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let bad = || CustomAliasError::Pair(pair.to_owned());
            let (table, alias) = pair.split_once('=').ok_or_else(bad)?;
            let table = AliasTable::new(table.trim()).ok_or_else(bad)?;
            let alias = AliasWord::new(alias.trim()).ok_or_else(bad)?;
            if !out.insert(table, alias) {
                return Err(CustomAliasError::TooMany);
            }
        }
        Ok(out)
    }

    /// The Settings field's text for these aliases (what [`CustomAliases::parse`] reads back).
    pub fn to_text(&self) -> String {
        self.iter()
            .map(|(t, a)| format!("{t} = {a}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The `[completion]` table (SQL-COMPL-01..05; Settings-UI rows in Task 42). The virtual-FK
/// rules are per profile, in `profiles/<uuid>.toml` (`crate::completion_data`, R-M5-11).
///
/// ## m5-t42: no longer `Copy` (`custom_aliases` is a map).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CompletionSettings {
    /// `completion.auto_popup`: the list opens while typing (default `true`).
    pub auto_popup: bool,
    /// `completion.after_relation_keyword`: the list opens after `FROM`/`JOIN` + space (D-071;
    /// default `true`).
    pub after_relation_keyword: bool,
    /// `completion.aliases`.
    pub aliases: AliasMode,
    /// `completion.qualify.*`.
    pub qualify: QualifySettings,
    /// `completion.keyword_case`.
    pub keyword_case: CompletionKeywordCase,
    /// `completion.join_operand_order`.
    pub join_operand_order: JoinOperandOrder,
    /// `completion.name_heuristics`: JOIN tier 4, `<x>_id` ↔ `x`/`xs` (default `true`).
    pub name_heuristics: bool,
    /// `completion.usage_ranking`: accepted items rank higher, counted locally per connection
    /// (R-M5-15; default `true`; nothing is counted while history is off or the console is
    /// private).
    pub usage_ranking: bool,
    // ## m5-t42 (named exception: the append-only key list)
    /// `completion.suggest_scope`.
    pub suggest_scope: SuggestScope,
    /// `completion.custom_aliases`.
    pub custom_aliases: CustomAliases,
}

impl Default for CompletionSettings {
    fn default() -> Self {
        Self {
            auto_popup: true,
            after_relation_keyword: true,
            aliases: AliasMode::default(),
            qualify: QualifySettings::default(),
            keyword_case: CompletionKeywordCase::default(),
            join_operand_order: JoinOperandOrder::default(),
            name_heuristics: true,
            usage_ranking: true,
            // ## m5-t42
            suggest_scope: SuggestScope::default(),
            custom_aliases: CustomAliases::default(),
        }
    }
}

/// `format.preset` (R-M5-19): `"default"`, `"compact"` or `"aligned"`. Every `[format]` option
/// the user did not set comes from the preset (Task 30 owns the presets' values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FormatPreset {
    #[default]
    Default,
    Compact,
    Aligned,
}

/// `format.indent`: a TOML integer `2` or `4` (spaces), or the string `"tab"`. A width outside
/// those cannot be built ([`FormatIndent::spaces`]; m5-t01c fix round 1, M4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormatIndent {
    Spaces(IndentSpaces),
    Tab,
}

impl FormatIndent {
    /// `n` spaces, when `n` is one of [`IndentSpaces::ALLOWED`].
    pub fn spaces(n: u8) -> Option<Self> {
        IndentSpaces::new(n).map(Self::Spaces)
    }
}

/// A space indent of an allowed width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IndentSpaces(u8);

impl IndentSpaces {
    pub const ALLOWED: [u8; 2] = [2, 4];

    /// `n` when it is one of [`IndentSpaces::ALLOWED`].
    pub fn new(n: u8) -> Option<Self> {
        Self::ALLOWED.contains(&n).then_some(Self(n))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

/// `format.line_width`: [`LineWidth::MIN`] to [`LineWidth::MAX`] columns (m5-t01c fix round 1,
/// M4: a width outside cannot be built).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LineWidth(u16);

impl LineWidth {
    pub const MIN: u16 = 20;
    pub const MAX: u16 = 1000;

    /// `w` when it is in range.
    pub fn new(w: u16) -> Option<Self> {
        (Self::MIN..=Self::MAX).contains(&w).then_some(Self(w))
    }

    pub fn get(self) -> u16 {
        self.0
    }
}

/// `format.blank_lines_between_statements`: 1 or 2 (m5-t01c fix round 1, M4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlankLines(u8);

impl BlankLines {
    pub const MIN: u8 = 1;
    pub const MAX: u8 = 2;

    /// `n` when it is in range.
    pub fn new(n: u8) -> Option<Self> {
        (Self::MIN..=Self::MAX).contains(&n).then_some(Self(n))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

/// A letter-case option of the formatter: `"upper"`, `"lower"` or `"preserve"` (ASCII only,
/// SQL-LEX-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaseStyle {
    Upper,
    Lower,
    Preserve,
}

/// `format.identifier_case`: identifiers are never re-cased in v1, so `"preserve"` is the only
/// value (a later build that re-cases adds variants).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentifierCase {
    Preserve,
}

/// `format.comma`: `"trailing"` (`a,`) or `"leading"` (`, a`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommaStyle {
    Trailing,
    Leading,
}

/// `format.logical_operator`: a broken `AND`/`OR` chain puts the operator at the start of the
/// line (`"before"`) or at the end (`"after"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogicalOperatorStyle {
    Before,
    After,
}

/// The `[format]` table (SQL-FMT-01's `FormatOptions`, `alg/13` :617). `None` is "the preset's
/// value": an option is in the file only when the user chose it.
///
/// The options are append-only (ADR 0010 `## m5-t01c`): Task 30 adds the ones its builders need
/// as new `Option` fields with their `read_format`/`write_m5_keys` lines, without a named
/// exception; an option is never renamed or removed.
///
/// ## m5-t30 (doc only; R-M5-70) What formatting changes: white space, line breaks and the
/// ASCII case of keywords, nothing else. MySQL, MariaDB and SQLite name an unaliased select
/// expression after its text (`SELECT a+1` returns a column named `a+1`, `SELECT a + 1` one
/// named `a + 1`), so there a reformat can rename such a result column; the formatter settings'
/// help says so (Task 42) and suggests an alias (`SELECT a + 1 AS total`). Task 30 needs no new
/// option: `sql_fmt::FormatOptions` maps these fields one to one (`literal_case` unset follows
/// `keyword_case`), plus the presets' layout rule (`ClauseBreak`), which is no setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FormatSettings {
    /// `format.preset`.
    pub preset: FormatPreset,
    /// `format.on_save`: a file document is formatted when it is saved (D-060; default
    /// `false`).
    pub on_save: bool,
    /// `format.line_width`: a TOML integer, [`LineWidth::MIN`] to [`LineWidth::MAX`].
    pub line_width: Option<LineWidth>,
    /// `format.indent`.
    pub indent: Option<FormatIndent>,
    /// `format.keyword_case`.
    pub keyword_case: Option<CaseStyle>,
    /// `format.type_case`: built-in type names.
    pub type_case: Option<CaseStyle>,
    /// `format.function_case`: built-in function names.
    pub function_case: Option<CaseStyle>,
    /// `format.literal_case`: `NULL`, `TRUE`, `FALSE`.
    pub literal_case: Option<CaseStyle>,
    /// `format.identifier_case`: `"preserve"` only (v1).
    pub identifier_case: Option<IdentifierCase>,
    /// `format.comma`.
    pub comma: Option<CommaStyle>,
    /// `format.logical_operator`.
    pub logical_operator: Option<LogicalOperatorStyle>,
    /// `format.align_aliases`.
    pub align_aliases: Option<bool>,
    /// `format.align_column_defs`.
    pub align_column_defs: Option<bool>,
    /// `format.align_assignments`.
    pub align_assignments: Option<bool>,
    /// `format.values_matrix`: `INSERT … VALUES` rows aligned as a matrix (never above 1,000
    /// rows).
    pub values_matrix: Option<bool>,
    /// `format.blank_lines_between_statements`: a TOML integer, 1 or 2.
    pub blank_lines_between_statements: Option<BlankLines>,
    /// `format.semicolon_newline`: the `;` on a line of its own.
    pub semicolon_newline: Option<bool>,
    /// `format.final_newline`: a formatted file ends with a newline.
    pub final_newline: Option<bool>,
}

/// `lint.rules.<rule id>`: `"default"` (the rule's own severity), `"off"`, `"error"`,
/// `"warning"`, `"weak_warning"` or `"info"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LintLevel {
    #[default]
    Default,
    Off,
    Error,
    Warning,
    WeakWarning,
    Info,
}

/// The rule ids `lint.rules` accepts: SQL-LINT-02's v1 rules (`alg/13`, rows 1–20), which
/// Tasks 31 and 32 implement under these ids. A row for any other id is ignored with a
/// `settings-invalid-value` diagnostic and stays in the file.
pub const LINT_RULE_IDS: &[&str] = &[
    "correctness.unknown-relation",
    "correctness.unknown-column",
    "correctness.ambiguous-column",
    "correctness.null-comparison",
    "correctness.insert-values-count",
    "correctness.null-into-not-null",
    "correctness.insert-into-generated",
    "correctness.missing-group-by",
    "correctness.derived-table-alias",
    "correctness.set-op-column-count",
    "correctness.alias-in-where",
    "correctness.identifier-too-long",
    "destructive.delete-without-where",
    "destructive.update-without-where",
    "destructive.always-true-where",
    "destructive.join-without-on",
    "suspicious.read-only-side-effect",
    "suspicious.unused-cte",
    "suspicious.implicit-cross-join",
    "style.identifier-needs-quoting",
];

/// The `[lint]` table. `rules` holds the rows the user set; a rule that is absent is
/// [`LintLevel::Default`]. In the file a row is `lint.rules.<rule id>`: a dotted key under
/// `[lint.rules]` (`correctness.null-comparison = "off"`) or one quoted key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LintSettings {
    pub rules: std::collections::BTreeMap<String, LintLevel>,
    // ## m5-t42 (named exception: the append-only key list; ADR 0010 `## m5-t31` R-M5-80)
    /// `lint.missing_group_by_on_sqlite`: `correctness.missing-group-by` also reports a bare
    /// column beside an aggregate on SQLite, which runs such a query (default `true`; a PO
    /// question, R-M5-80).
    pub missing_group_by_on_sqlite: bool,
}

impl Default for LintSettings {
    fn default() -> Self {
        Self {
            rules: std::collections::BTreeMap::new(),
            missing_group_by_on_sqlite: true,
        }
    }
}

impl LintSettings {
    /// The level the user set for `rule`, or [`LintLevel::Default`].
    pub fn level(&self, rule: &str) -> LintLevel {
        self.rules.get(rule).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let s = Settings::default();
        assert_eq!(
            (s.version, s.ui.theme, s.ui.text_rendering, s.keymap.preset),
            (
                1,
                ThemePref::Dark,
                // ## m4b-demofix-4 (R-DF-5; named exception)
                TextRenderingPref::Standard,
                KeymapPreset::Hacivat
            )
        );
        assert_eq!(
            (s.ui.language, s.ui.regional_format, s.ui.time_zone),
            (
                LanguagePref::System,
                LanguagePref::System,
                TimeZonePref::System
            )
        );
    }

    // ## m3a-t01b-seams
    #[test]
    fn editor_defaults_match_the_editor_config() {
        let e = Settings::default().editor;
        assert_eq!(e.tab_size.get(), 4);
        assert!(e.insert_spaces && e.copy_line_without_selection);
        assert_eq!(e.caret_blink, CaretBlinkPref::System);
        assert_eq!(TabSize::new(0), None);
        assert_eq!(TabSize::new(17), None);
        assert_eq!(TabSize::new(16).map(TabSize::get), Some(16));
    }

    // ## m4-t01c-core
    #[test]
    fn metadata_defaults_match_the_rulings() {
        let m = Settings::default().metadata;
        assert_eq!(m.refresh_after_ddl, RefreshAfterDdl::Always);
        assert_eq!(m.validate_interval_min, ValidateInterval::Auto);
        assert_eq!(m.cache_mb_per_profile.get(), 512);
        assert_eq!(m.cache_mb_total.get(), 4096);
        assert_eq!(
            ValidateInterval::from_minutes(0),
            Some(ValidateInterval::Off)
        );
        assert_eq!(
            ValidateInterval::from_minutes(30),
            Some(ValidateInterval::Minutes(ValidateMinutes::Thirty))
        );
        assert_eq!(ValidateInterval::from_minutes(15), None);
        assert_eq!(CacheMb::new(0), None);
        assert_eq!(CacheMb::new((1 << 20) + 1), None);
    }
}
